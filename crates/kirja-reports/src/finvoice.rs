//! Offline **Finvoice 3.0** XML generator (Finance Finland / Finanssiala ry *verkkolasku*).
//!
//! Produces deterministic, UTF-8, exact-`Decimal` Finvoice 3.0 XML files suitable for uploading
//! to Finnish e-invoicing operators (Maventa, Apix, Pagero, Basware, OP, Nordea, etc.) without
//! any SaaS dependency or floating-point arithmetic.

use std::fmt::Write as _;

use kirja_core::{
    derive_fi_vat_id, find_country, normalize_finnish_iban, Contact, Invoice, InvoiceKind,
    InvoiceLine, Organization, ReferenceFormat,
};
use rust_decimal::Decimal;

use crate::typst_engine::reverse_charge_text;
use crate::ReportError;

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
            c if c.is_control() && c != '\n' && c != '\r' && c != '\t' => {}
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

/// Derive a Finnish OVT identifier (`0037` + 8 business-ID digits) from a Y-tunnus (`1234567-8`).
fn derive_ovt_from_business_id(bid: &str) -> Option<String> {
    let digits: String = bid.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 8 {
        Some(format!("0037{digits}"))
    } else {
        None
    }
}

/// Map an invoice line to the EN 16931 / Finvoice 3.0 UNCL5305 VAT category code.
fn finvoice_vat_category(line: &InvoiceLine) -> &'static str {
    if line.reverse_charge {
        return "AE";
    }
    if let Some(code) = line.vat_code.as_deref() {
        let up = code.trim().to_ascii_uppercase();
        if up.contains("EU") || up.contains("RC") || up.contains("KAANNETTY") {
            return "AE"; // Reverse charge
        }
        if up == "VEROTON" {
            return "E"; // Exempt from tax
        }
        if up == "ALV0" {
            return "Z"; // Zero-rated goods/services
        }
    }
    if line.vat_rate > Decimal::ZERO {
        "S" // Standard rate
    } else {
        "Z"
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
            Some(c) => (Some(c.code), Some(c.name_fi.to_string())),
            None => (None, Some(text.to_string())),
        },
        None if invoice
            .buyer_vat_id
            .as_deref()
            .is_some_and(|id| !id.starts_with("FI")) =>
        {
            (None, None)
        }
        None => (Some("FI"), Some("Suomi".into())),
    }
}

/// Generate an offline **Finvoice 3.0** XML string for a Finnish sales invoice or credit note.
///
/// Uses `org` for seller party & bank details, `invoice` for invoice header, lines, VAT summary,
/// and reference number, and optional `buyer_contact` for buyer e-invoice routing identifiers
/// (`einvoice_address` / `einvoice_operator`).
pub fn generate_finvoice_xml(
    org: &Organization,
    invoice: &Invoice,
    buyer_contact: Option<&Contact>,
) -> Result<String, ReportError> {
    let is_credit = invoice.kind == InvoiceKind::CreditNote;
    let sign = |v: Decimal| -> Decimal {
        if is_credit {
            -v
        } else {
            v
        }
    };

    let iban_electronic = org
        .iban
        .as_deref()
        .and_then(|s| normalize_finnish_iban(s).ok())
        .unwrap_or_default();
    let bic_electronic = org
        .bic
        .as_deref()
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_ascii_uppercase()
        })
        .unwrap_or_default();

    let seller_vat_id = if org.vat_registered {
        org.vat_id
            .clone()
            .or_else(|| org.business_id.as_deref().and_then(derive_fi_vat_id))
    } else {
        None
    };

    let from_identifier = org
        .einvoice_address
        .clone()
        .or_else(|| {
            org.business_id
                .as_deref()
                .and_then(derive_ovt_from_business_id)
        })
        .or_else(|| (!iban_electronic.is_empty()).then(|| iban_electronic.clone()))
        .unwrap_or_else(|| "003700000000".into());
    let from_intermediator = org
        .einvoice_operator
        .clone()
        .or_else(|| (!bic_electronic.is_empty()).then(|| bic_electronic.clone()))
        .unwrap_or_else(|| "NDEAFIHH".into());

    let (buyer_country_code, buyer_country_name) = buyer_country(invoice);
    let to_identifier = buyer_contact
        .and_then(|c| c.einvoice_address.clone())
        .or_else(|| {
            // A foreign number of 8 digits would become the address of a Finnish company.
            invoice
                .buyer_business_id
                .as_deref()
                .filter(|_| buyer_country_code == Some("FI"))
                .and_then(derive_ovt_from_business_id)
        })
        .unwrap_or_else(|| "003700000000".into());
    let to_intermediator = buyer_contact
        .and_then(|c| c.einvoice_operator.clone())
        .unwrap_or_else(|| "003721291126".into());

    let seller_city = org
        .city
        .as_deref()
        .or(org.domicile.as_deref())
        .unwrap_or("");

    let inv_type_code = if is_credit { "INV02" } else { "INV01" };
    let inv_type_text = if is_credit { "HYVITYSLASKU" } else { "LASKU" };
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
        "      <FromIdentifier SchemeID=\"0037\">{}</FromIdentifier>",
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
        "      <ToIdentifier SchemeID=\"0037\">{}</ToIdentifier>",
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
    let _ = writeln!(
        xml,
        "      <ImplementationCode>FINVOICE3.0</ImplementationCode>"
    );
    let _ = writeln!(xml, "    </MessageDetails>");
    let _ = writeln!(xml, "  </MessageTransmissionDetails>");

    // 2. SellerPartyDetails
    let _ = writeln!(xml, "  <SellerPartyDetails>");
    if let Some(ref bid) = org.business_id {
        let _ = writeln!(
            xml,
            "    <SellerPartyIdentifier>{}</SellerPartyIdentifier>",
            xml_esc(bid)
        );
    }
    let _ = writeln!(
        xml,
        "    <SellerOrganisationName>{}</SellerOrganisationName>",
        xml_esc(&org.name)
    );
    if let Some(ref vat) = seller_vat_id {
        let _ = writeln!(
            xml,
            "    <SellerOrganisationTaxCode>{}</SellerOrganisationTaxCode>",
            xml_esc(vat)
        );
    }
    let _ = writeln!(xml, "    <SellerPostalAddressDetails>");
    let _ = writeln!(
        xml,
        "      <SellerStreetName>{}</SellerStreetName>",
        xml_esc(org.street_address.as_deref().unwrap_or(""))
    );
    let _ = writeln!(
        xml,
        "      <SellerTownName>{}</SellerTownName>",
        xml_esc(seller_city)
    );
    let _ = writeln!(
        xml,
        "      <SellerPostCodeIdentifier>{}</SellerPostCodeIdentifier>",
        xml_esc(org.postal_code.as_deref().unwrap_or(""))
    );
    let _ = writeln!(xml, "      <CountryCode>FI</CountryCode>");
    let _ = writeln!(xml, "      <CountryName>Suomi</CountryName>");
    let _ = writeln!(xml, "    </SellerPostalAddressDetails>");
    let _ = writeln!(xml, "  </SellerPartyDetails>");

    // 3. SellerInformationDetails
    let _ = writeln!(xml, "  <SellerInformationDetails>");
    if let Some(ref phone) = org.phone {
        let _ = writeln!(
            xml,
            "    <SellerPhoneNumberIdentifier>{}</SellerPhoneNumberIdentifier>",
            xml_esc(phone)
        );
    }
    if let Some(ref email) = org.email {
        let _ = writeln!(
            xml,
            "    <SellerEmailaddressIdentifier>{}</SellerEmailaddressIdentifier>",
            xml_esc(email)
        );
    }
    if !iban_electronic.is_empty() {
        let _ = writeln!(xml, "    <SellerAccountDetails>");
        let _ = writeln!(
            xml,
            "      <SellerAccountID IdentificationSchemeName=\"IBAN\">{}</SellerAccountID>",
            xml_esc(&iban_electronic)
        );
        if !bic_electronic.is_empty() {
            let _ = writeln!(
                xml,
                "      <SellerBic IdentificationSchemeName=\"BIC\">{}</SellerBic>",
                xml_esc(&bic_electronic)
            );
        }
        let _ = writeln!(xml, "    </SellerAccountDetails>");
    }
    let _ = writeln!(xml, "  </SellerInformationDetails>");

    // 4. BuyerPartyDetails
    let _ = writeln!(xml, "  <BuyerPartyDetails>");
    if let Some(ref bid) = invoice.buyer_business_id {
        let _ = writeln!(
            xml,
            "    <BuyerPartyIdentifier>{}</BuyerPartyIdentifier>",
            xml_esc(bid)
        );
    }
    let _ = writeln!(
        xml,
        "    <BuyerOrganisationName>{}</BuyerOrganisationName>",
        xml_esc(&invoice.buyer_name)
    );
    if let Some(ref vat_id) = invoice.buyer_vat_id {
        let _ = writeln!(
            xml,
            "    <BuyerOrganisationTaxCode>{}</BuyerOrganisationTaxCode>",
            xml_esc(vat_id)
        );
    }
    let _ = writeln!(xml, "    <BuyerPostalAddressDetails>");
    let _ = writeln!(
        xml,
        "      <BuyerStreetName>{}</BuyerStreetName>",
        xml_esc(invoice.buyer_address.as_deref().unwrap_or(""))
    );
    let _ = writeln!(
        xml,
        "      <BuyerTownName>{}</BuyerTownName>",
        xml_esc(invoice.buyer_city.as_deref().unwrap_or(""))
    );
    let _ = writeln!(
        xml,
        "      <BuyerPostCodeIdentifier>{}</BuyerPostCodeIdentifier>",
        xml_esc(invoice.buyer_postal_code.as_deref().unwrap_or(""))
    );
    if let Some(code) = buyer_country_code {
        let _ = writeln!(xml, "      <CountryCode>{code}</CountryCode>");
    }
    if let Some(name) = buyer_country_name {
        // The schema allows 35 characters.
        let name: String = name.chars().take(35).collect();
        let _ = writeln!(xml, "      <CountryName>{}</CountryName>", xml_esc(&name));
    }
    let _ = writeln!(xml, "    </BuyerPostalAddressDetails>");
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
    if let Some(ref our_ref) = invoice.our_reference {
        let _ = writeln!(
            xml,
            "    <SellerReferenceIdentifier>{}</SellerReferenceIdentifier>",
            xml_esc(our_ref)
        );
    }
    if let Some(ref your_ref) = invoice.your_reference {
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

    // VAT specification by rate and category: reverse charge is separate from other 0 % sales
    let vat_rows = invoice
        .vat_breakdown_by(|line| (line.vat_rate.normalize(), finvoice_vat_category(line)))
        .map_err(|_| ReportError::ArithmeticOverflow)?;
    let reverse_charge = reverse_charge_text(invoice.language);
    for ((_, cat), row) in vat_rows {
        let _ = writeln!(xml, "    <VatSpecificationDetails>");
        let _ = writeln!(
            xml,
            "      <VatBaseAmount AmountCurrencyIdentifier=\"EUR\">{}</VatBaseAmount>",
            fmt_finvoice_amount(sign(row.net_amount))
        );
        let _ = writeln!(
            xml,
            "      <VatRatePercent>{}</VatRatePercent>",
            fmt_finvoice_decimal(row.vat_rate, 2)
        );
        let _ = writeln!(xml, "      <VatCode>{cat}</VatCode>");
        let _ = writeln!(
            xml,
            "      <VatRateAmount AmountCurrencyIdentifier=\"EUR\">{}</VatRateAmount>",
            fmt_finvoice_amount(sign(row.vat_amount))
        );
        if cat == "AE" {
            let _ = writeln!(xml, "      <VatFreeText>{reverse_charge}</VatFreeText>");
        }
        let _ = writeln!(xml, "    </VatSpecificationDetails>");
    }
    if invoice.has_reverse_charge() {
        let _ = writeln!(
            xml,
            "    <InvoiceFreeText>{reverse_charge}</InvoiceFreeText>"
        );
    }

    if let Some(ref notes) = invoice.notes {
        if !notes.trim().is_empty() {
            let _ = writeln!(
                xml,
                "    <InvoiceFreeText>{}</InvoiceFreeText>",
                xml_esc(notes)
            );
        }
    }
    if let Some(ref footer) = org.invoice_footer {
        if !footer.trim().is_empty() {
            let _ = writeln!(
                xml,
                "    <InvoiceFreeText>{}</InvoiceFreeText>",
                xml_esc(footer)
            );
        }
    }

    let _ = writeln!(xml, "    <PaymentTermsDetails>");
    let _ = writeln!(
        xml,
        "      <PaymentTermsFreeText>{} pv netto</PaymentTermsFreeText>",
        invoice.payment_terms_days
    );
    let _ = writeln!(
        xml,
        "      <InvoiceDueDate Format=\"CCYYMMDD\">{due_ymd}</InvoiceDueDate>"
    );
    if let Some(ref late) = invoice.late_interest_pct {
        let late_comma = late.trim().replace('.', ",");
        if !late_comma.is_empty() {
            let _ = writeln!(xml, "      <PaymentOverDueFineDetails>");
            let _ = writeln!(
                xml,
                "        <PaymentOverDueFineFreeText>Viivästyskorko {} %</PaymentOverDueFineFreeText>",
                xml_esc(&late_comma)
            );
            let _ = writeln!(
                xml,
                "        <PaymentOverDueFinePercent>{}</PaymentOverDueFinePercent>",
                xml_esc(&late_comma)
            );
            let _ = writeln!(xml, "      </PaymentOverDueFineDetails>");
        }
    }
    let _ = writeln!(xml, "    </PaymentTermsDetails>");
    let _ = writeln!(xml, "  </InvoiceDetails>");

    // 6. InvoiceRow items
    for line in &invoice.lines {
        let unit_code = finvoice_unit_code(&line.unit);
        let cat = finvoice_vat_category(line);
        let _ = writeln!(xml, "  <InvoiceRow>");
        let _ = writeln!(
            xml,
            "    <ArticleName>{}</ArticleName>",
            xml_esc(&line.description)
        );
        let _ = writeln!(
            xml,
            "    <InvoicedQuantity QuantityUnitCode=\"{unit_code}\">{}</InvoicedQuantity>",
            fmt_finvoice_decimal(sign(line.quantity), 0)
        );
        let _ = writeln!(
            xml,
            "    <UnitPriceAmount AmountCurrencyIdentifier=\"EUR\">{}</UnitPriceAmount>",
            fmt_finvoice_amount(line.unit_price_net)
        );
        let _ = writeln!(
            xml,
            "    <RowPositionIdentifier>{}</RowPositionIdentifier>",
            line.line_no
        );
        let _ = writeln!(
            xml,
            "    <RowVatRatePercent>{}</RowVatRatePercent>",
            fmt_finvoice_decimal(line.vat_rate, 2)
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
    let _ = writeln!(
        xml,
        "        <EpiBfiIdentifier IdentificationSchemeName=\"BIC\">{}</EpiBfiIdentifier>",
        xml_esc(&bic_electronic)
    );
    let _ = writeln!(xml, "      </EpiBfiPartyDetails>");
    let _ = writeln!(xml, "      <EpiBeneficiaryPartyDetails>");
    let _ = writeln!(
        xml,
        "        <EpiNameAddressDetails>{}</EpiNameAddressDetails>",
        xml_esc(&org.name)
    );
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
