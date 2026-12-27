//! Offline **Finvoice 3.0** XML generator (Finance Finland / Finanssiala ry *verkkolasku*).
//!
//! Produces deterministic, UTF-8, exact-`Decimal` Finvoice 3.0 XML files suitable for uploading
//! to Finnish e-invoicing operators (Maventa, Apix, Pagero, Basware, OP, Nordea, etc.) without
//! any SaaS dependency or floating-point arithmetic.
//!
//! The files follow the official schema `Finvoice3.0.xsd`. It has no licence that would allow a
//! copy here, so its order, lengths and required elements are repeated in the tests. After a
//! change, also validate files with the schema from <https://file.finanssiala.fi/finvoice/>.
//!
//! The receiver of an e-invoice is never guessed. `0037` and a business ID identify a company, but
//! its e-invoice address can be another one, and nothing tells which operator it uses.

use std::fmt::{self, Write as _};

use kirja_core::{
    derive_fi_vat_id, find_country, normalize_finnish_iban, Contact, Invoice, InvoiceKind,
    InvoiceLine, LateInterest, Organization, ReferenceFormat, VatReason, EU_GOODS_SALES_CODE,
    EU_SERVICE_SALES_CODE,
};
use rust_decimal::Decimal;

use crate::typst_engine::{
    late_interest_percent, missing_vat_reason_texts, statutory_interest_text, vat_reason_text,
    InvoiceLabels,
};
use crate::ReportError;

/// Not allowed in XML 1.0, or a control character that has no place in an invoice.
fn is_illegal(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\r' | '\t')) || matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// Escape XML text and attribute content strictly.
fn xml_esc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip XML 1.0 illegal control characters while keeping whitespace
            c if is_illegal(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Format an exact `Decimal` with Finnish comma decimal separator to 2 decimal places (`125,50`),
/// as mandated by the Finvoice 3.0 `monetaryAmount` XSD type.
fn fmt_finvoice_amount(val: Decimal) -> String {
    let mut scaled =
        val.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
    scaled.rescale(2);
    scaled.to_string().replace('.', ",")
}

/// Format an exact `Decimal` quantity or rate with comma decimal separator (`10` or `25,50`).
fn fmt_finvoice_decimal(val: Decimal, min_dp: u32) -> String {
    let mut norm = val.normalize();
    if norm.scale() < min_dp {
        norm.rescale(min_dp);
    }
    norm.to_string().replace('.', ",")
}

/// A quantity or unit price with at least `min_dp` and at most `max_dp` decimals, or `None` if it is
/// longer than the schema allows.
fn fmt_limited(val: Decimal, min_dp: u32, max_dp: u32, max_len: usize) -> Option<String> {
    let rounded =
        val.round_dp_with_strategy(max_dp, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
    let text = fmt_finvoice_decimal(rounded, min_dp);
    (rounded == val && text.len() <= max_len).then_some(text)
}

/// A VAT rate, which can have at most 3 decimals. A rounded one would not give the VAT amount.
fn fmt_vat_rate(rate: Decimal) -> Result<String, ReportError> {
    fmt_limited(rate, 2, 3, 7)
        .ok_or_else(|| ReportError::FinvoiceVatRate(fmt_finvoice_decimal(rate, 0)))
}

/// The text without illegal characters, or `None` if nothing is left.
fn clean(raw: Option<&str>) -> Option<String> {
    let text: String = raw?.chars().filter(|c| !is_illegal(*c)).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Split into parts of at most `max` characters, after a space where possible. Nothing is lost.
fn split_text(text: &str, max: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some((limit, _)) = rest.char_indices().nth(max) {
        let end = rest[..limit]
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(limit, |(at, c)| at + c.len_utf8());
        let (part, tail) = rest.split_at(end);
        parts.push(part.to_string());
        rest = tail;
    }
    if !rest.is_empty() {
        parts.push(rest.to_string());
    }
    parts
}

/// Rows of a name or street address: 2 to `max` characters each. The schema counts the space that
/// fills up a single character.
fn rows(text: &str, max: usize) -> Vec<String> {
    let text = clean(Some(text)).unwrap_or_else(|| "-".into());
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    split_text(&text, max)
        .iter()
        .map(|row| format!("{:<2}", row.trim()))
        .collect()
}

/// The text as one row of at most `max` characters. If it is cut, all of it goes to `extra`, which
/// becomes free text on the invoice.
fn one_row(text: &str, max: usize, extra: &mut Vec<String>) -> String {
    let mut all = rows(text, max);
    if all.len() > 1 {
        extra.push(text.to_string());
    }
    all.swap_remove(0)
}

/// Like [`one_row`], for data that is useless when cut, such as a phone number.
fn whole(text: Option<&str>, max: usize, extra: &mut Vec<String>) -> Option<String> {
    let text = clean(text)?;
    if text.chars().count() <= max {
        return Some(text);
    }
    extra.push(text);
    None
}

/// An e-invoice address or operator code: the user's own value without spaces.
fn routing(raw: Option<&str>) -> Option<String> {
    let code: String = clean(raw)?.chars().filter(|c| !c.is_whitespace()).collect();
    (2..=35).contains(&code.chars().count()).then_some(code)
}

const ADDRESS: &str = "verkkolaskuosoite (2–35 merkkiä)";
const OPERATOR: &str = "välittäjätunnus (2–35 merkkiä)";

/// The saved customer whose e-invoice address is used.
#[derive(Debug, Clone)]
pub enum FinvoiceBuyer {
    Contact(Box<Contact>),
    /// No saved customer is the buyer of the invoice.
    NotSaved,
    /// Several are, with different e-invoice addresses.
    Ambiguous,
}

/// `Some(true)` if both have the same ID, `None` if either has none.
fn same_id(a: Option<&str>, b: Option<&str>) -> Option<bool> {
    let key = |id: Option<&str>| -> Option<String> {
        let key: String = id?
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_uppercase)
            .collect();
        (!key.is_empty()).then_some(key)
    };
    Some(key(a)? == key(b)?)
}

fn has_address(invoice: &Invoice) -> bool {
    [
        &invoice.buyer_address,
        &invoice.buyer_postal_code,
        &invoice.buyer_city,
    ]
    .into_iter()
    .any(|part| clean(part.as_deref()).is_some())
}

/// The code of a country, or its text if it is not recognized. One that is missing is guessed from
/// the VAT number, and without one it is Finland.
fn country_or_guess(country: Option<&str>, vat_id: Option<&str>) -> String {
    let given = country.map(str::trim).filter(|c| !c.is_empty());
    let prefix = vat_id.and_then(|id| id.trim().get(..2));
    let text = match (given, prefix) {
        (Some(country), _) => country,
        (None, Some("EL")) => "GR",
        (None, Some("XI")) => "GB",
        (None, Some(prefix)) => prefix,
        (None, None) => "FI",
    };
    find_country(text).map_or_else(|| text.to_lowercase(), |c| c.code.to_string())
}

impl FinvoiceBuyer {
    /// Find the buyer among the saved customers. The buyer of a finalized invoice can't be changed,
    /// so a customer that was saved afterwards, or saved again after deleting, is found by its ID,
    /// or by name, address and country if the ID is missing. A name alone is not enough. A linked
    /// customer is not used if the invoice was made out to someone else. One that is not linked and
    /// has the same business ID is not used either if its VAT number, or its country when a VAT
    /// number is missing, is another one.
    pub fn find(invoice: &Invoice, contacts: &[Contact]) -> Self {
        let same_text = |a: Option<&str>, b: Option<&str>| {
            let key = |t: Option<&str>| t.unwrap_or("").trim().to_lowercase();
            key(a) == key(b)
        };
        let by_id = |c: &Contact| {
            same_id(
                invoice.buyer_business_id.as_deref(),
                c.business_id.as_deref(),
            )
            .or_else(|| same_id(invoice.buyer_vat_id.as_deref(), c.vat_id.as_deref()))
        };
        let same_name = |c: &Contact| same_text(Some(&invoice.buyer_name), Some(&c.name));
        let same_address = |c: &Contact| {
            same_text(
                invoice.buyer_address.as_deref(),
                c.street_address.as_deref(),
            ) && same_text(
                invoice.buyer_postal_code.as_deref(),
                c.postal_code.as_deref(),
            ) && same_text(invoice.buyer_city.as_deref(), c.city.as_deref())
        };
        let linked = contacts.iter().find(|c| {
            invoice.contact_id.as_deref() == Some(c.id.as_str())
                && by_id(c).unwrap_or_else(|| {
                    same_name(c) || (invoice.buyer_address.is_some() && same_address(c))
                })
        });
        if let Some(contact) = linked {
            return Self::Contact(Box::new(contact.clone()));
        }
        let buyer_country = country_or_guess(
            invoice.buyer_country.as_deref(),
            invoice.buyer_vat_id.as_deref(),
        );
        let same_country =
            |c: &Contact| buyer_country == country_or_guess(Some(&c.country), c.vat_id.as_deref());
        let is_buyer = |c: &Contact| {
            let business_id = same_id(
                invoice.buyer_business_id.as_deref(),
                c.business_id.as_deref(),
            );
            let vat_id = same_id(invoice.buyer_vat_id.as_deref(), c.vat_id.as_deref());
            match (business_id, vat_id) {
                (Some(false), _) | (_, Some(false)) => false,
                (_, Some(true)) => true,
                // The same business ID in another country is another company.
                (Some(true), None) => same_country(c),
                (None, None) => {
                    has_address(invoice) && same_name(c) && same_address(c) && same_country(c)
                }
            }
        };
        let found: Vec<&Contact> = contacts.iter().filter(|c| is_buyer(c)).collect();
        let route = |c: &Contact| {
            Some((
                routing(c.einvoice_address.as_deref())?,
                routing(c.einvoice_operator.as_deref())?,
            ))
        };
        let complete: Vec<&Contact> = found
            .iter()
            .copied()
            .filter(|c| route(c).is_some())
            .collect();
        match (complete.first(), found.first()) {
            (Some(first), _) if complete.iter().any(|c| route(c) != route(first)) => {
                Self::Ambiguous
            }
            (Some(contact), _) | (None, Some(contact)) => {
                Self::Contact(Box::new((*contact).clone()))
            }
            (None, None) => Self::NotSaved,
        }
    }
}

/// Why no Finvoice file was made: what the user must add, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinvoiceMissing {
    /// Missing from the billing details of the organization.
    pub seller: Vec<&'static str>,
    /// Missing from the saved customer, as a sentence.
    pub buyer: Option<String>,
}

impl fmt::Display for FinvoiceMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Finvoice-tiedostoa ei tehty, koska siitä puuttuisi tietoja."
        )?;
        if !self.seller.is_empty() {
            write!(
                f,
                "\nLisää omiin laskutustietoihin (Laskutus → Laskutustiedot): {}.",
                self.seller.join(", ")
            )?;
        }
        if let Some(buyer) = &self.buyer {
            write!(
                f,
                "\n{buyer} Kysy verkkolaskutiedot asiakkaalta tai hae ne osoitteesta verkkolaskuosoite.fi."
            )?;
        }
        Ok(())
    }
}

fn buyer_missing(invoice: &Invoice, buyer: &FinvoiceBuyer) -> Option<String> {
    let name = &invoice.buyer_name;
    match buyer {
        FinvoiceBuyer::Contact(contact) => {
            let missing: Vec<&str> = [
                (ADDRESS, &contact.einvoice_address),
                (OPERATOR, &contact.einvoice_operator),
            ]
            .into_iter()
            .filter(|(_, value)| routing(value.as_deref()).is_none())
            .map(|(label, _)| label)
            .collect();
            (!missing.is_empty()).then(|| {
                format!(
                    "Lisää asiakkaan ”{}” tietoihin (Laskutus → Asiakkaat): {}.",
                    contact.name,
                    missing.join(", ")
                )
            })
        }
        FinvoiceBuyer::NotSaved
            if invoice.buyer_business_id.is_none()
                && invoice.buyer_vat_id.is_none()
                && !has_address(invoice) =>
        {
            Some(format!(
                "Laskulla ei ole ostajan ”{name}” Y-tunnusta, ALV-tunnusta eikä osoitetta, joten asiakasta ei voi tunnistaa varmasti pelkästä nimestä. Valitse asiakas laskulle tai lisää laskulle tunnus tai osoite. Viimeistellyn laskun voit lähettää PDF-tiedostona, tai hyvitä se ja tee uusi."
            ))
        }
        FinvoiceBuyer::NotSaved => {
            let same = match (&invoice.buyer_business_id, &invoice.buyer_vat_id) {
                (Some(id), _) => format!("Y-tunnuksella {id}"),
                (None, Some(id)) => format!("ALV-tunnuksella {id}"),
                (None, None) => "nimellä ja osoitteella kuin laskulla".into(),
            };
            let country = country_or_guess(
                invoice.buyer_country.as_deref(),
                invoice.buyer_vat_id.as_deref(),
            );
            let country = find_country(&country)
                .map_or_else(String::new, |c| format!(" (maa: {})", c.name_fi));
            Some(format!(
                "Tallenna ”{name}” asiakkaaksi (Laskutus → Asiakkaat) samalla {same}{country} ja lisää: {ADDRESS}, {OPERATOR}."
            ))
        }
        FinvoiceBuyer::Ambiguous => Some(format!(
            "Ostajaa ”{name}” vastaa usea tallennettu asiakas (Laskutus → Asiakkaat), joilla on eri verkkolaskutiedot. Jätä verkkolaskutiedot vain oikealle."
        )),
    }
}

/// Map an invoice line to the EN 16931 / Finvoice 3.0 UNCL5305 VAT category code.
fn finvoice_vat_category(line: &InvoiceLine) -> &'static str {
    if line.vat_rate > Decimal::ZERO {
        // The invoice has VAT, so the buyer isn't liable for it, whatever the code is called.
        return "S"; // Standard rate
    }
    if let Some(reason) = line.vat_reason {
        return if reason.is_reverse_charge() {
            "AE" // Reverse charge
        } else {
            "K" // Goods sold to another EU country
        };
    }
    // Lines of earlier versions can lack the reason. Only whole codes count: a code of the user's
    // own, such as `NEUVONTA0`, can have any letters in it.
    match line.vat_code.as_deref().map(str::trim) {
        // Before 0.18, a 0 % line could have the reverse charge code of purchases.
        Some(EU_SERVICE_SALES_CODE | "EU-OSTO255") => "AE",
        Some(EU_GOODS_SALES_CODE) => "K",
        Some("VEROTON") => "E", // Exempt from tax
        _ => "Z",               // Zero-rated goods/services
    }
}

/// Map a common Finnish invoice unit label to a UN/ECE Recommendation 20 unit code.
fn finvoice_unit_code(unit: &str) -> &'static str {
    match unit.trim().to_ascii_lowercase().as_str() {
        "h" | "t" | "tunti" | "tuntia" | "hr" | "hrs" => "HUR",
        "pv" | "pvä" | "päivä" | "day" | "days" => "DAY",
        "kk" | "kuukausi" | "mon" | "month" => "MON",
        "kg" => "KGM",
        "g" => "GRM",
        "m" => "MTR",
        "km" => "KMT",
        "m2" | "m²" => "MTK",
        "l" | "ltr" => "LTR",
        _ => "C62", // Piece / unit (kpl)
    }
}

/// Finland in the language of the invoice.
fn finland(invoice: &Invoice) -> &'static str {
    find_country("FI").map_or("Suomi", |c| c.name(invoice.language))
}

/// The ISO code and name of the buyer's country, for `CountryCode` and `CountryName`.
///
/// A country that is not recognized has no code, and one that is missing is Finland only if the
/// buyer's VAT number doesn't say otherwise.
fn buyer_country(invoice: &Invoice) -> (Option<&'static str>, Option<String>) {
    let text = invoice
        .buyer_country
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match text {
        Some(text) => match find_country(text) {
            Some(c) => (Some(c.code), Some(c.name(invoice.language).to_string())),
            None => (None, Some(text.to_string())),
        },
        None if invoice
            .buyer_vat_id
            .as_deref()
            .is_some_and(|id| !id.starts_with("FI")) =>
        {
            (None, None)
        }
        None => (Some("FI"), Some(finland(invoice).into())),
    }
}

/// Generate an offline **Finvoice 3.0** XML string for a Finnish sales invoice or credit note.
///
/// Uses `org` for seller party & bank details, `invoice` for invoice header, lines, VAT summary,
/// and reference number, and `buyer` for the e-invoice address and operator of the buyer.
/// `original` is the invoice that a credit note credits.
///
/// Fails with [`ReportError::FinvoiceMissing`] if the file could not be sent: when the seller's
/// address, account or e-invoice details, or the buyer's e-invoice details are missing.
pub fn generate_finvoice_xml(
    org: &Organization,
    invoice: &Invoice,
    buyer: &FinvoiceBuyer,
    original: Option<&Invoice>,
) -> Result<String, ReportError> {
    let is_credit = invoice.kind == InvoiceKind::CreditNote;
    let sign = |v: Decimal| -> Decimal {
        if is_credit && !v.is_zero() {
            -v
        } else {
            v
        }
    };

    let (buyer_country_code, buyer_country_name) = buyer_country(invoice);
    let no_spaces = |value: &Option<String>| -> String {
        value
            .iter()
            .flat_map(|v| v.chars())
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase()
    };
    let iban_electronic = org
        .iban
        .as_deref()
        .and_then(|s| normalize_finnish_iban(s).ok());
    let bic_electronic = no_spaces(&org.bic);
    let has_bic = matches!(bic_electronic.len(), 8 | 11)
        && bic_electronic.bytes().all(|b| b.is_ascii_alphanumeric());
    let seller_street = clean(org.street_address.as_deref());
    let seller_postal_code = clean(org.postal_code.as_deref());
    let seller_city = clean(org.city.as_deref().or(org.domicile.as_deref()));
    let from_identifier = routing(org.einvoice_address.as_deref());
    let from_intermediator = routing(org.einvoice_operator.as_deref());
    let mut missing = FinvoiceMissing {
        seller: Vec::new(),
        buyer: buyer_missing(invoice, buyer),
    };
    // The bank code is recommended in Finland and required in invoices to other countries.
    let needs_bic = !bic_electronic.is_empty() || buyer_country_code != Some("FI");
    for (is_missing, label) in [
        (seller_street.is_none(), "katuosoite"),
        (seller_postal_code.is_none(), "postinumero"),
        (seller_city.is_none(), "postitoimipaikka"),
        (iban_electronic.is_none(), "IBAN-tilinumero"),
        (needs_bic && !has_bic, "BIC (8 tai 11 merkkiä)"),
        (from_identifier.is_none(), ADDRESS),
        (from_intermediator.is_none(), OPERATOR),
    ] {
        if is_missing {
            missing.seller.push(label);
        }
    }
    let to = match buyer {
        FinvoiceBuyer::Contact(contact) => (
            routing(contact.einvoice_address.as_deref()),
            routing(contact.einvoice_operator.as_deref()),
        ),
        _ => (None, None),
    };
    let (
        Some(seller_street),
        Some(seller_postal_code),
        Some(seller_city),
        Some(iban_electronic),
        Some(from_identifier),
        Some(from_intermediator),
        (Some(to_identifier), Some(to_intermediator)),
    ) = (
        seller_street,
        seller_postal_code,
        seller_city,
        iban_electronic,
        from_identifier,
        from_intermediator,
        to,
    )
    else {
        return Err(ReportError::FinvoiceMissing(missing));
    };
    if !missing.seller.is_empty() {
        return Err(ReportError::FinvoiceMissing(missing));
    }
    // What doesn't fit into its own element. Written as free text, so that nothing is lost.
    let mut extra = Vec::new();

    let seller_vat_id = if org.vat_registered {
        org.vat_id
            .clone()
            .or_else(|| org.business_id.as_deref().and_then(derive_fi_vat_id))
    } else {
        None
    };

    let inv_type_code = if is_credit { "INV02" } else { "INV01" };
    let labels = InvoiceLabels::for_lang(invoice.language);
    let inv_type_text = labels.title(invoice.kind);
    let issue_ymd = invoice.issue_date.format("%Y%m%d").to_string();
    let due_ymd = invoice.due_date.format("%Y%m%d").to_string();
    let msg_timestamp = invoice
        .updated_at
        .format("%Y-%m-%dT%H:%M:%S+00:00")
        .to_string();
    let msg_id = format!("KIRJA-INV-{}-{}", invoice.invoice_number, issue_ymd);

    let ref_scheme = match invoice.reference_format {
        ReferenceFormat::Finnish => "SPY",
        ReferenceFormat::Rf => "ISO",
    };
    let clean_ref: String = invoice
        .reference_number
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();

    let mut xml = String::with_capacity(4096);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<Finvoice Version=\"3.0\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"Finvoice3.0.xsd\">\n");

    // 1. MessageTransmissionDetails
    let _ = writeln!(xml, "  <MessageTransmissionDetails>");
    let _ = writeln!(xml, "    <MessageSenderDetails>");
    let _ = writeln!(
        xml,
        "      <FromIdentifier>{}</FromIdentifier>",
        xml_esc(&from_identifier)
    );
    let _ = writeln!(
        xml,
        "      <FromIntermediator>{}</FromIntermediator>",
        xml_esc(&from_intermediator)
    );
    let _ = writeln!(xml, "    </MessageSenderDetails>");
    let _ = writeln!(xml, "    <MessageReceiverDetails>");
    let _ = writeln!(
        xml,
        "      <ToIdentifier>{}</ToIdentifier>",
        xml_esc(&to_identifier)
    );
    let _ = writeln!(
        xml,
        "      <ToIntermediator>{}</ToIntermediator>",
        xml_esc(&to_intermediator)
    );
    let _ = writeln!(xml, "    </MessageReceiverDetails>");
    let _ = writeln!(xml, "    <MessageDetails>");
    let _ = writeln!(
        xml,
        "      <MessageIdentifier>{}</MessageIdentifier>",
        xml_esc(&msg_id)
    );
    let _ = writeln!(
        xml,
        "      <MessageTimeStamp>{}</MessageTimeStamp>",
        xml_esc(&msg_timestamp)
    );
    let _ = writeln!(xml, "    </MessageDetails>");
    let _ = writeln!(xml, "  </MessageTransmissionDetails>");

    // 2. SellerPartyDetails
    let _ = writeln!(xml, "  <SellerPartyDetails>");
    if let Some(ref bid) = whole(org.business_id.as_deref(), 35, &mut extra) {
        let _ = writeln!(
            xml,
            "    <SellerPartyIdentifier>{}</SellerPartyIdentifier>",
            xml_esc(bid)
        );
    }
    for name in rows(&org.name, 70) {
        let _ = writeln!(
            xml,
            "    <SellerOrganisationName>{}</SellerOrganisationName>",
            xml_esc(&name)
        );
    }
    if let Some(ref vat) = whole(seller_vat_id.as_deref(), 35, &mut extra) {
        let _ = writeln!(
            xml,
            "    <SellerOrganisationTaxCode>{}</SellerOrganisationTaxCode>",
            xml_esc(vat)
        );
    }
    let _ = writeln!(xml, "    <SellerPostalAddressDetails>");
    let street = rows(&seller_street, 35);
    if street.len() > 3 {
        extra.push(seller_street);
    }
    for row in street.iter().take(3) {
        let _ = writeln!(
            xml,
            "      <SellerStreetName>{}</SellerStreetName>",
            xml_esc(row)
        );
    }
    let _ = writeln!(
        xml,
        "      <SellerTownName>{}</SellerTownName>",
        xml_esc(&one_row(&seller_city, 35, &mut extra))
    );
    let _ = writeln!(
        xml,
        "      <SellerPostCodeIdentifier>{}</SellerPostCodeIdentifier>",
        xml_esc(&one_row(&seller_postal_code, 35, &mut extra))
    );
    let _ = writeln!(xml, "      <CountryCode>FI</CountryCode>");
    let _ = writeln!(xml, "      <CountryName>{}</CountryName>", finland(invoice));
    let _ = writeln!(xml, "    </SellerPostalAddressDetails>");
    let _ = writeln!(xml, "  </SellerPartyDetails>");

    // 3. SellerCommunicationDetails and SellerInformationDetails
    let phone = whole(org.phone.as_deref(), 35, &mut extra);
    let email = whole(org.email.as_deref(), 70, &mut extra);
    if phone.is_some() || email.is_some() {
        let _ = writeln!(xml, "  <SellerCommunicationDetails>");
        if let Some(phone) = phone {
            let _ = writeln!(
                xml,
                "    <SellerPhoneNumberIdentifier>{}</SellerPhoneNumberIdentifier>",
                xml_esc(&phone)
            );
        }
        if let Some(email) = email {
            let _ = writeln!(
                xml,
                "    <SellerEmailaddressIdentifier>{}</SellerEmailaddressIdentifier>",
                xml_esc(&email)
            );
        }
        let _ = writeln!(xml, "  </SellerCommunicationDetails>");
    }
    // Needs both the account and the bank. The account is always in the EpiDetails too.
    if has_bic {
        let _ = writeln!(xml, "  <SellerInformationDetails>");
        let _ = writeln!(xml, "    <SellerAccountDetails>");
        let _ = writeln!(
            xml,
            "      <SellerAccountID IdentificationSchemeName=\"IBAN\">{}</SellerAccountID>",
            xml_esc(&iban_electronic)
        );
        let _ = writeln!(
            xml,
            "      <SellerBic IdentificationSchemeName=\"BIC\">{}</SellerBic>",
            xml_esc(&bic_electronic)
        );
        let _ = writeln!(xml, "    </SellerAccountDetails>");
        let _ = writeln!(xml, "  </SellerInformationDetails>");
    }

    // 4. BuyerPartyDetails
    let _ = writeln!(xml, "  <BuyerPartyDetails>");
    if let Some(ref bid) = whole(invoice.buyer_business_id.as_deref(), 35, &mut extra) {
        let _ = writeln!(
            xml,
            "    <BuyerPartyIdentifier>{}</BuyerPartyIdentifier>",
            xml_esc(bid)
        );
    }
    for name in rows(&invoice.buyer_name, 70) {
        let _ = writeln!(
            xml,
            "    <BuyerOrganisationName>{}</BuyerOrganisationName>",
            xml_esc(&name)
        );
    }
    if let Some(ref vat_id) = invoice.buyer_vat_id {
        let _ = writeln!(
            xml,
            "    <BuyerOrganisationTaxCode>{}</BuyerOrganisationTaxCode>",
            xml_esc(vat_id)
        );
    }
    let buyer_street = clean(invoice.buyer_address.as_deref());
    let buyer_postal_code = clean(invoice.buyer_postal_code.as_deref());
    let buyer_city = clean(invoice.buyer_city.as_deref());
    if let (Some(street), Some(postal_code), Some(city)) =
        (&buyer_street, &buyer_postal_code, &buyer_city)
    {
        let _ = writeln!(xml, "    <BuyerPostalAddressDetails>");
        let street_rows = rows(street, 35);
        if street_rows.len() > 3 {
            extra.push(street.clone());
        }
        for row in street_rows.iter().take(3) {
            let _ = writeln!(
                xml,
                "      <BuyerStreetName>{}</BuyerStreetName>",
                xml_esc(row)
            );
        }
        let _ = writeln!(
            xml,
            "      <BuyerTownName>{}</BuyerTownName>",
            xml_esc(&one_row(city, 35, &mut extra))
        );
        let _ = writeln!(
            xml,
            "      <BuyerPostCodeIdentifier>{}</BuyerPostCodeIdentifier>",
            xml_esc(&one_row(postal_code, 35, &mut extra))
        );
        if let Some(code) = buyer_country_code {
            let _ = writeln!(xml, "      <CountryCode>{code}</CountryCode>");
        }
        if let Some(name) = clean(buyer_country_name.as_deref()) {
            let _ = writeln!(
                xml,
                "      <CountryName>{}</CountryName>",
                xml_esc(&one_row(&name, 35, &mut extra))
            );
        }
        let _ = writeln!(xml, "    </BuyerPostalAddressDetails>");
    } else {
        // The schema has no partial address, and that of a finalized invoice can't be completed.
        let country = buyer_country_name.filter(|_| buyer_country_code != Some("FI"));
        let known: Vec<String> = [buyer_street, buyer_postal_code, buyer_city, country]
            .into_iter()
            .flatten()
            .collect();
        if !known.is_empty() {
            extra.push(format!("{}, {}", invoice.buyer_name, known.join(", ")));
        }
    }
    let _ = writeln!(xml, "  </BuyerPartyDetails>");

    if let Some(date) = invoice.delivery_date {
        let _ = writeln!(xml, "  <DeliveryDetails>");
        let _ = writeln!(
            xml,
            "    <DeliveryDate Format=\"CCYYMMDD\">{}</DeliveryDate>",
            date.format("%Y%m%d")
        );
        let _ = writeln!(xml, "  </DeliveryDetails>");
    }

    // 5. InvoiceDetails
    let _ = writeln!(xml, "  <InvoiceDetails>");
    let _ = writeln!(
        xml,
        "    <InvoiceTypeCode CodeListAgencyIdentifier=\"SPY\">{inv_type_code}</InvoiceTypeCode>"
    );
    let _ = writeln!(
        xml,
        "    <InvoiceTypeText>{inv_type_text}</InvoiceTypeText>"
    );
    let _ = writeln!(xml, "    <OriginCode>Original</OriginCode>");
    let _ = writeln!(
        xml,
        "    <InvoiceNumber>{}</InvoiceNumber>",
        invoice.invoice_number
    );
    let _ = writeln!(
        xml,
        "    <InvoiceDate Format=\"CCYYMMDD\">{issue_ymd}</InvoiceDate>"
    );
    if let Some(original) = original {
        let _ = writeln!(
            xml,
            "    <OriginalInvoiceNumber>{}</OriginalInvoiceNumber>",
            original.invoice_number
        );
        let _ = writeln!(
            xml,
            "    <OriginalInvoiceDate Format=\"CCYYMMDD\">{}</OriginalInvoiceDate>",
            original.issue_date.format("%Y%m%d")
        );
    }
    if let Some(ref our_ref) = whole(invoice.our_reference.as_deref(), 70, &mut extra) {
        let _ = writeln!(
            xml,
            "    <SellerReferenceIdentifier>{}</SellerReferenceIdentifier>",
            xml_esc(our_ref)
        );
    }
    if let Some(ref your_ref) = whole(invoice.your_reference.as_deref(), 70, &mut extra) {
        let _ = writeln!(
            xml,
            "    <BuyerReferenceIdentifier>{}</BuyerReferenceIdentifier>",
            xml_esc(your_ref)
        );
    }
    let _ = writeln!(
        xml,
        "    <InvoiceTotalVatExcludedAmount AmountCurrencyIdentifier=\"EUR\">{}</InvoiceTotalVatExcludedAmount>",
        fmt_finvoice_amount(sign(invoice.subtotal_net))
    );
    let _ = writeln!(
        xml,
        "    <InvoiceTotalVatAmount AmountCurrencyIdentifier=\"EUR\">{}</InvoiceTotalVatAmount>",
        fmt_finvoice_amount(sign(invoice.total_vat))
    );
    let _ = writeln!(
        xml,
        "    <InvoiceTotalVatIncludedAmount AmountCurrencyIdentifier=\"EUR\">{}</InvoiceTotalVatIncludedAmount>",
        fmt_finvoice_amount(sign(invoice.total_gross))
    );

    // VAT specification by rate, category and reason: reverse charge is separate from other 0 % sales
    let vat_rows = invoice
        .vat_breakdown_by(|line| {
            let category = finvoice_vat_category(line);
            // Lines of earlier versions can have the category without a stored reason.
            let reason = line
                .vat_reason
                .or((category == "AE").then_some(VatReason::EuService));
            (line.vat_rate.normalize(), category, reason)
        })
        .map_err(|_| ReportError::ArithmeticOverflow)?;
    for ((_, cat, reason), row) in vat_rows {
        let _ = writeln!(xml, "    <VatSpecificationDetails>");
        let _ = writeln!(
            xml,
            "      <VatBaseAmount AmountCurrencyIdentifier=\"EUR\">{}</VatBaseAmount>",
            fmt_finvoice_amount(sign(row.net_amount))
        );
        let _ = writeln!(
            xml,
            "      <VatRatePercent>{}</VatRatePercent>",
            fmt_vat_rate(row.vat_rate)?
        );
        let _ = writeln!(xml, "      <VatCode>{cat}</VatCode>");
        let _ = writeln!(
            xml,
            "      <VatRateAmount AmountCurrencyIdentifier=\"EUR\">{}</VatRateAmount>",
            fmt_finvoice_amount(sign(row.vat_amount))
        );
        if let Some(reason) = reason {
            let _ = writeln!(
                xml,
                "      <VatFreeText>{}</VatFreeText>",
                xml_esc(vat_reason_text(reason, invoice.language))
            );
        }
        let _ = writeln!(xml, "    </VatSpecificationDetails>");
    }
    for text in missing_vat_reason_texts(org, invoice) {
        let _ = writeln!(
            xml,
            "    <InvoiceFreeText>{}</InvoiceFreeText>",
            xml_esc(text)
        );
    }

    extra.extend(clean(invoice.notes.as_deref()));
    extra.extend(clean(org.invoice_footer.as_deref()));
    for part in extra.iter().flat_map(|text| split_text(text, 512)) {
        let _ = writeln!(
            xml,
            "    <InvoiceFreeText>{}</InvoiceFreeText>",
            xml_esc(&part)
        );
    }

    let _ = writeln!(xml, "    <PaymentTermsDetails>");
    let _ = writeln!(
        xml,
        "      <PaymentTermsFreeText>{}</PaymentTermsFreeText>",
        labels.payment_terms(invoice.payment_terms_days)
    );
    let _ = writeln!(
        xml,
        "      <InvoiceDueDate Format=\"CCYYMMDD\">{due_ymd}</InvoiceDueDate>"
    );
    if let Some(late) = invoice.late_interest() {
        let (text, percent) = match late {
            LateInterest::Statutory => (statutory_interest_text(invoice.language).into(), None),
            LateInterest::Rate(rate) => (
                labels.late_interest_text(&late_interest_percent(rate, invoice.language)),
                // An earlier version accepted any text, so only a number is also written as one.
                rate.replace(',', ".").parse::<Decimal>().ok(),
            ),
        };
        let _ = writeln!(xml, "      <PaymentOverDueFineDetails>");
        for row in rows(&text, 70).iter().take(3) {
            let _ = writeln!(
                xml,
                "        <PaymentOverDueFineFreeText>{}</PaymentOverDueFineFreeText>",
                xml_esc(row)
            );
        }
        if let Some(percent) = percent
            .filter(|p| !p.is_sign_negative() && *p < Decimal::from(1000))
            .and_then(|p| fmt_limited(p, 0, 3, 7))
        {
            let _ = writeln!(
                xml,
                "        <PaymentOverDueFinePercent>{percent}</PaymentOverDueFinePercent>"
            );
        }
        let _ = writeln!(xml, "      </PaymentOverDueFineDetails>");
    }
    let _ = writeln!(xml, "    </PaymentTermsDetails>");
    let _ = writeln!(xml, "  </InvoiceDetails>");

    // 6. InvoiceRow items
    for line in &invoice.lines {
        let unit_code = finvoice_unit_code(&line.unit);
        let cat = finvoice_vat_category(line);
        let _ = writeln!(xml, "  <InvoiceRow>");
        let mut row_texts = Vec::new();
        let _ = writeln!(
            xml,
            "    <ArticleName>{}</ArticleName>",
            xml_esc(&one_row(&line.description, 100, &mut row_texts))
        );
        let quantity = fmt_limited(sign(line.quantity), 0, 28, 14);
        let unit_price = fmt_limited(line.unit_price_net, 2, 5, 21);
        if let (Some(quantity), Some(unit_price)) = (quantity, unit_price) {
            let _ = writeln!(
                xml,
                "    <InvoicedQuantity QuantityUnitCode=\"{unit_code}\">{quantity}</InvoicedQuantity>"
            );
            let _ = writeln!(
                xml,
                "    <UnitPriceAmount AmountCurrencyIdentifier=\"EUR\">{unit_price}</UnitPriceAmount>"
            );
        } else {
            // Too many digits for the schema. A rounded value would not give the amount of the row.
            row_texts.push(format!(
                "{} {} × {} EUR",
                fmt_finvoice_decimal(sign(line.quantity), 0),
                line.unit,
                fmt_finvoice_decimal(line.unit_price_net, 2)
            ));
        }
        let _ = writeln!(
            xml,
            "    <RowPositionIdentifier>{}</RowPositionIdentifier>",
            line.line_no
        );
        for part in row_texts.iter().flat_map(|text| split_text(text, 512)) {
            let _ = writeln!(xml, "    <RowFreeText>{}</RowFreeText>", xml_esc(&part));
        }
        let _ = writeln!(
            xml,
            "    <RowVatRatePercent>{}</RowVatRatePercent>",
            fmt_vat_rate(line.vat_rate)?
        );
        let _ = writeln!(xml, "    <RowVatCode>{cat}</RowVatCode>");
        let _ = writeln!(
            xml,
            "    <RowVatAmount AmountCurrencyIdentifier=\"EUR\">{}</RowVatAmount>",
            fmt_finvoice_amount(sign(line.line_vat))
        );
        let _ = writeln!(
            xml,
            "    <RowVatExcludedAmount AmountCurrencyIdentifier=\"EUR\">{}</RowVatExcludedAmount>",
            fmt_finvoice_amount(sign(line.line_net))
        );
        let _ = writeln!(
            xml,
            "    <RowAmount AmountCurrencyIdentifier=\"EUR\">{}</RowAmount>",
            fmt_finvoice_amount(sign(line.line_gross))
        );
        let _ = writeln!(xml, "  </InvoiceRow>");
    }

    // 7. EpiDetails (Electronic Payment Instruction)
    let _ = writeln!(xml, "  <EpiDetails>");
    let _ = writeln!(xml, "    <EpiIdentificationDetails>");
    let _ = writeln!(
        xml,
        "      <EpiDate Format=\"CCYYMMDD\">{issue_ymd}</EpiDate>"
    );
    let _ = writeln!(
        xml,
        "      <EpiReference>{}</EpiReference>",
        xml_esc(&clean_ref)
    );
    let _ = writeln!(xml, "    </EpiIdentificationDetails>");
    let _ = writeln!(xml, "    <EpiPartyDetails>");
    let _ = writeln!(xml, "      <EpiBfiPartyDetails>");
    if has_bic {
        let _ = writeln!(
            xml,
            "        <EpiBfiIdentifier IdentificationSchemeName=\"BIC\">{}</EpiBfiIdentifier>",
            xml_esc(&bic_electronic)
        );
    }
    let _ = writeln!(xml, "      </EpiBfiPartyDetails>");
    let _ = writeln!(xml, "      <EpiBeneficiaryPartyDetails>");
    // The full name is in SellerOrganisationName. A single character is too short here.
    if let Some(name) = rows(&org.name, 35).first().filter(|n| !n.ends_with(' ')) {
        let _ = writeln!(
            xml,
            "        <EpiNameAddressDetails>{}</EpiNameAddressDetails>",
            xml_esc(name)
        );
    }
    let _ = writeln!(
        xml,
        "        <EpiAccountID IdentificationSchemeName=\"IBAN\">{}</EpiAccountID>",
        xml_esc(&iban_electronic)
    );
    let _ = writeln!(xml, "      </EpiBeneficiaryPartyDetails>");
    let _ = writeln!(xml, "    </EpiPartyDetails>");
    let _ = writeln!(xml, "    <EpiPaymentInstructionDetails>");
    let _ = writeln!(
        xml,
        "      <EpiRemittanceInfoIdentifier IdentificationSchemeName=\"{ref_scheme}\">{}</EpiRemittanceInfoIdentifier>",
        xml_esc(&clean_ref)
    );
    let _ = writeln!(
        xml,
        "      <EpiInstructedAmount AmountCurrencyIdentifier=\"EUR\">{}</EpiInstructedAmount>",
        fmt_finvoice_amount(sign(invoice.total_gross))
    );
    let _ = writeln!(xml, "      <EpiCharge ChargeOption=\"SHA\"/>");
    let _ = writeln!(
        xml,
        "      <EpiDateOptionDate Format=\"CCYYMMDD\">{due_ymd}</EpiDateOptionDate>"
    );
    let _ = writeln!(xml, "    </EpiPaymentInstructionDetails>");
    let _ = writeln!(xml, "  </EpiDetails>");

    xml.push_str("</Finvoice>\n");
    Ok(xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vat_category_follows_the_rate_and_not_the_name_of_the_code() {
        let category = |code: &str, rate: i64, vat_reason: Option<VatReason>| {
            let mut line = InvoiceLine {
                id: "il-1".into(),
                line_no: 1,
                description: "Työ".into(),
                quantity: Decimal::ONE,
                unit: "h".into(),
                unit_price_net: Decimal::ONE,
                vat_code: Some(code.into()),
                vat_rate: Decimal::new(rate, 1),
                account_code: "3000".into(),
                line_net: Decimal::ONE,
                line_vat: Decimal::ZERO,
                line_gross: Decimal::ONE,
                reverse_charge: false,
                vat_reason: None,
            };
            line.set_vat_reason(vat_reason);
            finvoice_vat_category(&line)
        };
        // An invoice from an earlier version, or its credit note: the buyer was charged VAT.
        assert_eq!(category("EU-OSTO255", 255, None), "S");
        assert_eq!(category("ALV255", 255, None), "S");
        // The stored reason decides, whatever the code is.
        for code in ["ALV0", "EU-PALV0", "OMA0"] {
            assert_eq!(category(code, 0, Some(VatReason::EuService)), "AE");
        }
        assert_eq!(category("RAK0", 0, Some(VatReason::Construction)), "AE");
        assert_eq!(category("ROMU0", 0, Some(VatReason::ScrapMetal)), "AE");
        assert_eq!(category("EU-TAV0", 0, Some(VatReason::EuGoods)), "K");
        // Invoices of earlier versions without a stored reason.
        assert_eq!(category("EU-PALV0", 0, None), "AE");
        assert_eq!(category("EU-OSTO255", 0, None), "AE");
        assert_eq!(category("EU-TAV0", 0, None), "K");
        assert_eq!(category("ALV0", 0, None), "Z");
        assert_eq!(category("VEROTON", 0, None), "E");
        // Codes of the user's own (#196).
        for code in ["NEUVONTA0", "MUSEUM0", "MARCO0"] {
            assert_eq!(category(code, 0, None), "Z");
        }
    }
}
