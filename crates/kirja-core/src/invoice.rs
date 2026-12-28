use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{
    check_contact_texts, check_invoice_lines, compute_vat_from_net, find_country, normalize_eur,
    round_eur, shorten, vat_code_for_rate, AccountType, DomainError, Organization, Side, VatCode,
    VatDirection, VatReason, VoucherDraft, VoucherLineDraft, MAX_CONTACT_TEXT_CHARS,
    MAX_INVOICE_LINE_CHARS, MAX_INVOICE_UNIT_CHARS, MAX_VOUCHER_DESCRIPTION_CHARS,
};

/// Reference number format supported on Finnish invoices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceFormat {
    /// Domestic Finnish reference number (*kotimainen viitenumero*, 7-3-1 weighted check digit).
    #[default]
    Finnish,
    /// International ISO 11649 creditor reference (*RF-viite*, Mod-97 check digits).
    Rf,
}

impl ReferenceFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Finnish => "finnish",
            Self::Rf => "rf",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "finnish" | "fi" | "kotimainen" | "domestic" | "v4" => Some(Self::Finnish),
            "rf" | "iso" | "iso11649" | "sepa" | "v5" => Some(Self::Rf),
            _ => None,
        }
    }
}

/// Lifecycle state of an invoice (*lasku*).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceStatus {
    /// Mutable draft; can be edited or deleted freely before finalizing.
    #[default]
    Draft,
    /// Finalized / sent invoice; immutable lines and amounts.
    Issued,
    /// Finalized invoice marked as paid.
    Paid,
    /// Finalized invoice reversed by a credit note (*hyvityslasku*).
    Credited,
}

impl InvoiceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Issued => "issued",
            Self::Paid => "paid",
            Self::Credited => "credited",
        }
    }

    /// The name of the status in the desktop app.
    pub fn fi_label(&self) -> &'static str {
        match self {
            Self::Draft => "Luonnos",
            Self::Issued => "Lähetetty",
            Self::Paid => "Maksettu",
            Self::Credited => "Hyvitetty",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "draft" | "luonnos" => Some(Self::Draft),
            "issued" | "sent" | "lahetetty" | "lähetetty" => Some(Self::Issued),
            "paid" | "maksettu" => Some(Self::Paid),
            "credited" | "hyvitetty" => Some(Self::Credited),
            _ => None,
        }
    }
}

/// Display language for generated invoice PDFs and the SEPA Credit Transfer slip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceLanguage {
    /// Finnish (*Suomi* — `LASKU` / `TILISIIRTO`).
    #[default]
    Fi,
    /// English (`INVOICE` / `CREDIT TRANSFER`).
    En,
    /// Swedish (*Svenska* — `FAKTURA` / `GIRERING`).
    Sv,
}

impl InvoiceLanguage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fi => "fi",
            Self::En => "en",
            Self::Sv => "sv",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "fi" | "fin" | "finnish" | "suomi" => Some(Self::Fi),
            "en" | "eng" | "english" | "englanti" => Some(Self::En),
            "sv" | "swe" | "swedish" | "svenska" | "ruotsi" => Some(Self::Sv),
            _ => None,
        }
    }
}

/// Document type: standard sales invoice (*lasku*) or credit note (*hyvityslasku*).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceKind {
    #[default]
    Invoice,
    CreditNote,
}

impl InvoiceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Invoice => "invoice",
            Self::CreditNote => "credit_note",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "invoice" | "lasku" | "sales" => Some(Self::Invoice),
            "credit_note" | "credit" | "hyvityslasku" => Some(Self::CreditNote),
            _ => None,
        }
    }
}

/// How finalizing an invoice interacts with the statutory double-entry ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceBookingMode {
    /// Finalize invoice and save PDF only (typical for cash-basis *maksuperuste* bookkeeping).
    None,
    /// Finalize invoice and create a pending `MY` staging draft with the PDF attached for review.
    #[default]
    StageVoucher,
    /// Finalize invoice, embed the PDF in the SHA-256 receipt vault, and commit an immutable `MY` voucher.
    CommitVoucher,
}

impl InvoiceBookingMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "pdf" | "pdf_only" | "cash" => Some(Self::None),
            "stage" | "stage_voucher" | "draft" => Some(Self::StageVoucher),
            "commit" | "commit_voucher" | "direct" => Some(Self::CommitVoucher),
            _ => None,
        }
    }
}

// =============================================================================
// Finnish Reference Numbers (Kotimainen viitenumero & ISO 11649 RF)
// =============================================================================

/// Compute a Finnish domestic reference number (*kotimainen viitenumero*) from a numeric base.
///
/// The base must contain 3..=19 ASCII digits and must not be all zeros (leading zeros are stripped
/// unless stripping would leave fewer than 3 digits). Appends the 7-3-1 weighted Mod-10 check digit.
pub fn compute_finnish_reference(base: &str) -> Result<String, DomainError> {
    let digits: String = base.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DomainError::InvalidFinnishReference(base.to_string()));
    }
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Err(DomainError::InvalidFinnishReference(base.to_string()));
    }
    let normalized = if trimmed.len() >= 3 {
        trimmed.to_string()
    } else if digits.len() >= 3 {
        digits
    } else {
        return Err(DomainError::InvalidFinnishReference(base.to_string()));
    };
    if normalized.len() > 19 {
        return Err(DomainError::InvalidFinnishReference(base.to_string()));
    }

    let check = finnish_ref_check_digit(&normalized);
    Ok(format!("{normalized}{check}"))
}

fn finnish_ref_check_digit(base_digits: &str) -> u8 {
    const WEIGHTS: [u32; 3] = [7, 3, 1];
    let sum: u32 = base_digits
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| u32::from(b - b'0') * WEIGHTS[i % 3])
        .sum();
    ((10 - (sum % 10)) % 10) as u8
}

/// Strip spaces and validate a Finnish domestic reference number (4..=20 digits + valid 7-3-1 check digit).
pub fn normalize_finnish_reference(raw: &str) -> Result<String, DomainError> {
    let digits: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() < 4
        || digits.len() > 20
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || digits.bytes().all(|b| b == b'0')
    {
        return Err(DomainError::InvalidFinnishReference(raw.to_string()));
    }
    let (base, last) = digits.split_at(digits.len() - 1);
    let expected = finnish_ref_check_digit(base);
    let actual = last.as_bytes()[0] - b'0';
    if actual != expected {
        return Err(DomainError::InvalidFinnishReference(raw.to_string()));
    }
    // Strip leading zeros while keeping at least 4 digits
    let trimmed = digits.trim_start_matches('0');
    if trimmed.len() >= 4 {
        Ok(trimmed.to_string())
    } else {
        Ok(digits)
    }
}

/// Validate a Finnish domestic reference number.
pub fn validate_finnish_reference(raw: &str) -> bool {
    normalize_finnish_reference(raw).is_ok()
}

/// Format a Finnish domestic reference number in traditional right-aligned groups of 5 digits
/// (e.g. `"1234561"` -> `"12 34561"`).
pub fn format_finnish_reference(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let mut rev_grouped = String::with_capacity(digits.len() + digits.len() / 5);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 5 == 0 {
            rev_grouped.push(' ');
        }
        rev_grouped.push(ch);
    }
    rev_grouped.chars().rev().collect()
}

/// Streaming ISO 7064 Mod 97-10 remainder for an uppercase alphanumeric string (`A=10..Z=35`).
fn iso7064_mod97(alnum: &str) -> Option<u32> {
    let mut rem: u32 = 0;
    for b in alnum.bytes() {
        if b.is_ascii_digit() {
            rem = (rem * 10 + u32::from(b - b'0')) % 97;
        } else if b.is_ascii_uppercase() {
            let val = u32::from(b - b'A') + 10;
            rem = (rem * 100 + val) % 97;
        } else {
            return None;
        }
    }
    Some(rem)
}

/// Compute an ISO 11649 `RF` creditor reference from a base string (1..=21 ASCII alphanumeric chars).
pub fn compute_rf_reference(base: &str) -> Result<String, DomainError> {
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty()
        || cleaned.len() > 21
        || !cleaned.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(DomainError::InvalidRfReference(base.to_string()));
    }
    let rearranged = format!("{cleaned}RF00");
    let rem = iso7064_mod97(&rearranged)
        .ok_or_else(|| DomainError::InvalidRfReference(base.to_string()))?;
    let check = 98 - rem;
    Ok(format!("RF{check:02}{cleaned}"))
}

/// Convert a numeric base into a Finnish domestic reference number first, then wrap it in an ISO 11649 `RF` reference
/// (standard Finnish banking practice so both domestic and SEPA systems verify the same reference).
pub fn finnish_to_rf_reference(base: &str) -> Result<String, DomainError> {
    let fi_ref = compute_finnish_reference(base)?;
    compute_rf_reference(&fi_ref)
}

/// Strip spaces, uppercase, and validate an ISO 11649 `RF` creditor reference.
pub fn normalize_rf_reference(raw: &str) -> Result<String, DomainError> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() < 5
        || cleaned.len() > 25
        || !cleaned.starts_with("RF")
        || !cleaned.as_bytes()[2..4].iter().all(|b| b.is_ascii_digit())
        || !cleaned.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(DomainError::InvalidRfReference(raw.to_string()));
    }
    let rearranged = format!("{}{}", &cleaned[4..], &cleaned[0..4]);
    let rem = iso7064_mod97(&rearranged)
        .ok_or_else(|| DomainError::InvalidRfReference(raw.to_string()))?;
    if rem != 1 {
        return Err(DomainError::InvalidRfReference(raw.to_string()));
    }
    Ok(cleaned)
}

/// Validate an ISO 11649 `RF` creditor reference.
pub fn validate_rf_reference(raw: &str) -> bool {
    normalize_rf_reference(raw).is_ok()
}

/// Format an `RF` creditor reference in left-aligned groups of 4 characters (e.g. `RF18 5390 0754 7034`).
pub fn format_rf_reference(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    group_left(&cleaned, 4)
}

fn group_left(s: &str, group_size: usize) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / group_size);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && idx % group_size == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// The largest invoice number that can be given to a new invoice: 15 digits, for example a date and
/// time. It leaves room for the next numbers and fits in every reference format.
pub const MAX_INVOICE_NUMBER: i64 = 999_999_999_999_999;

/// Refuse a number that can't be given to an invoice. Earlier versions had no upper limit, so a
/// saved invoice can have a larger one.
pub fn check_invoice_number(number: i64) -> Result<(), DomainError> {
    if number < 1 {
        return Err(DomainError::InvalidInvoice(
            "Laskun numeron on oltava vähintään 1.".into(),
        ));
    }
    if number > MAX_INVOICE_NUMBER {
        return Err(DomainError::InvalidInvoice(format!(
            "Laskun numero voi olla enintään {MAX_INVOICE_NUMBER}."
        )));
    }
    Ok(())
}

/// Generate a valid reference number from an invoice number in the requested format.
///
/// Invoice numbers below 100 are offset by `+ 1000` (or left-padded if >= 100) so the domestic base
/// always satisfies the 3-digit minimum required by Finnish banks.
pub fn generate_invoice_reference(
    invoice_number: i64,
    format: ReferenceFormat,
) -> Result<String, DomainError> {
    if invoice_number <= 0 {
        return Err(DomainError::InvalidInvoice(
            "Laskun numeron on oltava vähintään 1.".into(),
        ));
    }
    let base = if invoice_number < 100 {
        format!("{}", 1000 + invoice_number)
    } else {
        invoice_number.to_string()
    };
    match format {
        ReferenceFormat::Finnish => compute_finnish_reference(&base),
        ReferenceFormat::Rf => finnish_to_rf_reference(&base),
    }
}

/// Normalize and validate a reference number according to its format (auto-detecting `RF` prefix if needed).
pub fn normalize_reference(raw: &str, format: ReferenceFormat) -> Result<String, DomainError> {
    match format {
        ReferenceFormat::Finnish => normalize_finnish_reference(raw),
        ReferenceFormat::Rf => normalize_rf_reference(raw),
    }
}

/// Format either a Finnish domestic or ISO `RF` reference for human readability.
pub fn format_reference_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.to_ascii_uppercase().starts_with("RF") {
        format_rf_reference(trimmed)
    } else {
        format_finnish_reference(trimmed)
    }
}

// =============================================================================
// Finnish IBAN & VAT ID Helpers
// =============================================================================

/// Strip spaces, uppercase, and validate a Finnish IBAN (`FI` + 16 digits with ISO 7064 Mod-97 check).
pub fn normalize_finnish_iban(raw: &str) -> Result<String, DomainError> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() != 18
        || !cleaned.starts_with("FI")
        || !cleaned.as_bytes()[2..].iter().all(|b| b.is_ascii_digit())
    {
        return Err(DomainError::InvalidFinnishIban(shown_input(raw)));
    }
    let rearranged = format!("{}{}", &cleaned[4..], &cleaned[0..4]);
    let rem = iso7064_mod97(&rearranged)
        .ok_or_else(|| DomainError::InvalidFinnishIban(shown_input(raw)))?;
    if rem != 1 {
        return Err(DomainError::InvalidFinnishIban(shown_input(raw)));
    }
    Ok(cleaned)
}

/// Validate a Finnish IBAN.
pub fn validate_finnish_iban(raw: &str) -> bool {
    normalize_finnish_iban(raw).is_ok()
}

/// Format an IBAN in groups of 4 characters (e.g. `FI21 1234 5600 0007 85`).
pub fn format_iban(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    group_left(&cleaned, 4)
}

/// The start of a text typed by the user, for an error message.
fn shown_input(raw: &str) -> String {
    raw.trim().chars().take(40).collect()
}

/// Whether 8 digits are a Finnish business ID: the last one is the check digit of the others.
fn business_id_check_digit_ok(digits: &str) -> bool {
    let digits: Vec<u32> = digits.chars().filter_map(|c| c.to_digit(10)).collect();
    let [number @ .., check] = digits.as_slice() else {
        return false;
    };
    let sum: u32 = number
        .iter()
        .zip([7, 9, 10, 5, 8, 4, 2])
        .map(|(digit, weight)| digit * weight)
        .sum();
    // A remainder of 1 would need the check digit 10, so such numbers are not in use.
    number.len() == 7
        && match sum % 11 {
            0 => *check == 0,
            1 => false,
            rest => *check == 11 - rest,
        }
}

/// Normalize a Finnish business ID (*Y-tunnus*) to the form `1234567-1` and check its check digit.
///
/// IDs of old companies are often written with 6 digits, so the leading zero is added. The hyphen
/// may be missing from an ID of 8 digits.
pub fn normalize_business_id(raw: &str) -> Result<String, DomainError> {
    let id: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let invalid = || DomainError::InvalidBusinessId(shown_input(raw));
    if !id.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return Err(invalid());
    }
    let (number, check) = match id.split_once('-') {
        Some(parts) => parts,
        None if id.len() == 8 => id.split_at(7),
        None => return Err(invalid()),
    };
    if !matches!(number.len(), 6 | 7) || check.len() != 1 || check == "-" {
        return Err(invalid());
    }
    if !business_id_check_digit_ok(&format!("{number:0>7}{check}")) {
        return Err(DomainError::BusinessIdCheckDigit(shown_input(raw)));
    }
    Ok(format!("{number:0>7}-{check}"))
}

/// Normalize a BIC (ISO 9362) to capital letters without spaces, and check its format: 8 or 11
/// characters with a country code as the fifth and sixth. Whether the bank exists is not checked.
pub fn normalize_bic(raw: &str) -> Result<String, DomainError> {
    let bic: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let valid = matches!(bic.len(), 8 | 11)
        && bic
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        // Kosovo has a code in BICs but not in ISO 3166.
        && (&bic[4..6] == "XK" || find_country(&bic[4..6]).is_some_and(|c| c.code == &bic[4..6]));
    if valid {
        Ok(bic)
    } else {
        Err(DomainError::InvalidBic(shown_input(raw)))
    }
}

/// Whether the business ID of a buyer must be a Finnish one: the country is Finland or missing,
/// and there is no foreign VAT number. Foreign business IDs have no common format.
pub fn buyer_has_finnish_business_id(country: Option<&str>, vat_id: Option<&str>) -> bool {
    let given = |text: Option<&'_ str>| {
        text.map(|t| t.trim().to_uppercase())
            .filter(|t| !t.is_empty())
    };
    given(country).is_none_or(|c| find_country(&c).is_some_and(|c| c.code == "FI"))
        && given(vat_id).is_none_or(|id| id.starts_with("FI"))
}

/// What is wrong with the business ID of a buyer, if it should be a Finnish one.
pub fn buyer_business_id_issue(
    business_id: Option<&str>,
    country: Option<&str>,
    vat_id: Option<&str>,
) -> Option<DomainError> {
    let id = business_id.filter(|id| !id.trim().is_empty())?;
    if !buyer_has_finnish_business_id(country, vat_id) {
        return None;
    }
    normalize_business_id(id).err()
}

impl Contact {
    /// What is wrong with the saved business ID, which a version before 0.17 did not check.
    pub fn business_id_issue(&self) -> Option<DomainError> {
        buyer_business_id_issue(
            self.business_id.as_deref(),
            Some(&self.country),
            self.vat_id.as_deref(),
        )
    }
}

impl Organization {
    /// What is wrong with the seller details printed on invoices. A version before 0.17 saved
    /// them unchecked.
    pub fn seller_issues(&self) -> Vec<DomainError> {
        fn issue<T>(
            value: Option<&str>,
            check: impl Fn(&str) -> Result<T, DomainError>,
        ) -> Option<DomainError> {
            check(value.filter(|v| !v.trim().is_empty())?).err()
        }
        [
            issue(self.business_id.as_deref(), normalize_business_id),
            issue(self.bic.as_deref(), normalize_bic),
            // Not printed if the seller is not registered for VAT.
            issue(
                self.vat_id.as_deref().filter(|_| self.vat_registered),
                normalize_vat_id,
            ),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Everything that is wrong in the billing details, including the default for new invoices.
    pub fn billing_issues(&self) -> Vec<DomainError> {
        let mut issues = self.seller_issues();
        issues.extend(
            self.default_late_interest_pct
                .as_deref()
                .and_then(|rate| parse_late_interest(rate).err()),
        );
        issues
    }
}

/// Derive a Finnish EU VAT ID (`FI12345671`) from a standard Finnish Business ID (*Y-tunnus*, e.g. `1234567-1`).
pub fn derive_fi_vat_id(business_id: &str) -> Option<String> {
    let digits: String = business_id.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 8 {
        Some(format!("FI{digits}"))
    } else {
        None
    }
}

/// VAT number formats in the EU by prefix: `9` is a digit, `A` a letter, `X` either, and anything
/// else stands for itself. Greece uses `EL` and Northern Ireland `XI`.
const EU_VAT_FORMATS: &[(&str, &[&str])] = &[
    ("AT", &["U99999999"]),
    ("BE", &["0999999999", "1999999999"]),
    ("BG", &["999999999", "9999999999"]),
    ("CY", &["99999999A"]),
    ("CZ", &["99999999", "999999999", "9999999999"]),
    ("DE", &["999999999"]),
    ("DK", &["99999999"]),
    ("EE", &["999999999"]),
    ("EL", &["999999999"]),
    ("ES", &["A99999999", "99999999A", "A9999999A"]),
    ("FI", &["99999999"]),
    ("FR", &["XX999999999"]),
    ("HR", &["99999999999"]),
    ("HU", &["99999999"]),
    (
        "IE",
        &["9999999A", "9999999AA", "9A99999A", "9+99999A", "9*99999A"],
    ),
    ("IT", &["99999999999"]),
    ("LT", &["999999999", "999999999999"]),
    ("LU", &["99999999"]),
    ("LV", &["99999999999"]),
    ("MT", &["99999999"]),
    ("NL", &["999999999B99"]),
    ("PL", &["9999999999"]),
    ("PT", &["999999999"]),
    (
        "RO",
        &[
            "99",
            "999",
            "9999",
            "99999",
            "999999",
            "9999999",
            "99999999",
            "999999999",
            "9999999999",
        ],
    ),
    ("SE", &["999999999999"]),
    ("SI", &["99999999"]),
    ("SK", &["9999999999"]),
    ("XI", &["999999999", "999999999999", "GD999", "HA999"]),
];

/// Stored in `late_interest_pct` of a finalized invoice that says that the late payment interest
/// follows the Interest Act (*korkolaki 633/1982*). Accepted as input, too.
pub const STATUTORY_LATE_INTEREST: &str = "statutory";

/// Parse a late payment interest typed by the user, e.g. `10`, `10,5` or `10.5 %`.
///
/// `None` means the statutory interest: nothing was typed, or [`STATUTORY_LATE_INTEREST`]. Zero is
/// a rate like any other: the invoice says 0 %, so no interest is charged.
pub fn parse_late_interest(raw: &str) -> Result<Option<Decimal>, DomainError> {
    let text = raw.trim();
    if text.is_empty() || text == STATUTORY_LATE_INTEREST {
        return Ok(None);
    }
    let number = text.strip_suffix('%').unwrap_or(text).trim_end();
    let (whole, decimals) = number.split_once([',', '.']).unwrap_or((number, "0"));
    let digits =
        |s: &str, max: usize| (1..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    Some(())
        .filter(|()| digits(whole, 3) && digits(decimals, 2))
        .and_then(|()| number.replace(',', ".").parse::<Decimal>().ok())
        .filter(|rate| *rate <= Decimal::ONE_HUNDRED)
        .map(Some)
        .ok_or_else(|| DomainError::InvalidLateInterest(text.chars().take(40).collect()))
}

/// What an invoice says about late payment interest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LateInterest<'a> {
    /// The interest follows the Interest Act.
    Statutory,
    /// A percentage as it was stored, without the percent sign.
    Rate(&'a str),
}

/// Normalize a VAT number (*ALV-tunnus*) to capital letters without separators, and check its
/// format. The Greek ISO code `GR` becomes the VAT prefix `EL`.
///
/// Numbers of EU countries and Northern Ireland are checked by country. For others, only the
/// country code and length are. A Finnish number is a business ID, so its check digit is checked,
/// too. Nothing is asked from VIES, so the number may still be invalid.
pub fn normalize_vat_id(raw: &str) -> Result<String, DomainError> {
    let mut id: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '.'))
        .flat_map(char::to_uppercase)
        .collect();
    let shown = || raw.trim().chars().take(30).collect::<String>();
    if id.starts_with("GR") {
        id.replace_range(..2, "EL");
    }
    let unknown = || DomainError::UnknownVatIdCountry(shown());
    let (prefix, number) = id.split_at_checked(2).ok_or_else(unknown)?;
    let matches = |format: &str| {
        format.len() == number.len()
            && format.bytes().zip(number.bytes()).all(|(f, c)| match f {
                b'9' => c.is_ascii_digit(),
                b'A' => c.is_ascii_uppercase(),
                b'X' => c.is_ascii_digit() || c.is_ascii_uppercase(),
                _ => f == c,
            })
    };
    let (valid, expected) = match EU_VAT_FORMATS.iter().find(|(p, _)| *p == prefix) {
        Some((_, formats)) => {
            let shown: Vec<String> = match formats {
                [first, .., last] if prefix == "RO" => {
                    vec![format!("RO{first}–RO{last}")]
                }
                _ => formats.iter().map(|f| format!("{prefix}{f}")).collect(),
            };
            (
                formats.iter().any(|f| matches(f)),
                format!(
                    "{} (9 = numero, A = kirjain, X = numero tai kirjain)",
                    shown.join(" tai ")
                ),
            )
        }
        None if find_country(prefix).is_some_and(|c| c.code == prefix) => (
            (2..=15).contains(&number.len()) && number.bytes().all(|c| c.is_ascii_alphanumeric()),
            format!("{prefix} ja 2–15 numeroa tai kirjainta"),
        ),
        None => return Err(unknown()),
    };
    if !valid {
        return Err(DomainError::InvalidVatId {
            vat_id: shown(),
            expected,
        });
    }
    if prefix == "FI" && !business_id_check_digit_ok(number) {
        return Err(DomainError::VatIdCheckDigit(shown()));
    }
    Ok(id)
}

/// Why an invoice with a [`VatReason`] can't be finalized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuyerVatIdIssue {
    NoVatId,
    /// The number is not from another EU country. Northern Ireland (`XI`) counts as one for goods,
    /// but services sold there are sales outside the EU.
    VatIdNotFromOtherEuCountry,
    /// The country of the buyer is missing or Finland.
    BuyerCountry,
    /// A domestic sale needs the Finnish business ID or VAT number of the buyer.
    NotFinnish,
}

/// Auto-detect the Finnish bank display name from a BIC/SWIFT code and/or Finnish IBAN.
///
/// BIC is checked first (more specific within shared IBAN groups such as `4xx`),
/// falling back to the Finance Finland (Finanssiala ry) IBAN bank group prefix.
pub fn detect_finnish_bank_name(iban: Option<&str>, bic: Option<&str>) -> Option<&'static str> {
    if let Some(raw_bic) = bic {
        let cleaned: String = raw_bic
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if let Some(prefix6) = cleaned.get(..6) {
            let by_bic = match prefix6 {
                "HELSFI" => Some("Aktia Bank"),
                "NDEAFI" => Some("Nordea"),
                "OKOYFI" => Some("OP"),
                "DABAFI" => Some("Danske Bank"),
                "SBANFI" => Some("S-Pankki"),
                "AABAFI" => Some("Ålandsbanken"),
                "HANDFI" => Some("Handelsbanken"),
                "POPFFI" => Some("POP Pankki"),
                "ITELFI" => Some("Säästöpankki"),
                "OMSPFI" => Some("OmaSp"),
                "ESSEFI" => Some("SEB"),
                "DNBAFI" => Some("DNB Bank"),
                "CITIFI" => Some("Citibank"),
                "HOLVFI" => Some("Holvi"),
                "SWEDFI" => Some("Swedbank"),
                "BIGBFI" => Some("Bigbank"),
                "ALPCFI" => Some("Alisa Pankki"),
                _ => None,
            };
            if by_bic.is_some() {
                return by_bic;
            }
        }
    }

    if let Some(raw_iban) = iban {
        let cleaned: String = raw_iban
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if cleaned.starts_with("FI") {
            if let Some(bban) = cleaned.get(4..).filter(|b| b.len() >= 3) {
                if bban.starts_with("405") || bban.starts_with("497") {
                    return Some("Aktia Bank");
                }
                if bban.starts_with("713") {
                    return Some("Citibank");
                }
                if bban.starts_with("715") {
                    return Some("Säästöpankki");
                }
                if bban.starts_with("799") {
                    return Some("Holvi");
                }
                if bban.starts_with("47") {
                    return Some("POP Pankki");
                }
                if bban.starts_with("31") {
                    return Some("Handelsbanken");
                }
                if bban.starts_with("33") {
                    return Some("SEB");
                }
                if bban.starts_with("34") {
                    return Some("Danske Bank");
                }
                if bban.starts_with("36") || bban.starts_with("39") {
                    return Some("S-Pankki");
                }
                if bban.starts_with("37") {
                    return Some("DNB Bank");
                }
                if bban.starts_with("38") {
                    return Some("Swedbank");
                }
                if bban.starts_with('1') || bban.starts_with('2') {
                    return Some("Nordea");
                }
                if bban.starts_with('4') {
                    return Some("Säästöpankki");
                }
                if bban.starts_with('5') {
                    return Some("OP");
                }
                if bban.starts_with('6') {
                    return Some("Ålandsbanken");
                }
                if bban.starts_with('8') {
                    return Some("Danske Bank");
                }
            }
        }
    }

    None
}

/// Resolve the seller bank display name: explicit organization override takes precedence,
/// otherwise falls back to [`detect_finnish_bank_name`].
pub fn resolve_bank_name(
    override_name: Option<&str>,
    iban: Option<&str>,
    bic: Option<&str>,
) -> Option<String> {
    if let Some(name) = override_name.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(name.to_string());
    }
    detect_finnish_bank_name(iban, bic).map(ToString::to_string)
}

// =============================================================================
// Finnish Virtual Barcode (Virtuaaliviivakoodi — Finance Finland / FKL v4 & v5)
// =============================================================================

fn format_barcode_amount(amount: Decimal) -> Result<(String, String), DomainError> {
    let rounded = round_eur(amount);
    if rounded.is_sign_negative() {
        return Err(DomainError::InvalidVirtualBarcode(
            "summa on negatiivinen.".into(),
        ));
    }
    let max_supported = Decimal::new(99_999_999, 2); // 999 999.99 EUR
    if rounded > max_supported {
        // Per FKL Bank Bar Code Guide, amounts exceeding 999 999.99 EUR are encoded as zeros.
        return Ok(("000000".into(), "00".into()));
    }
    let scaled = rounded * Decimal::from(100);
    let total_cents: u64 = scaled
        .trunc()
        .to_string()
        .parse()
        .map_err(|_| DomainError::InvalidVirtualBarcode("summa ei kelpaa.".into()))?;
    let euros = total_cents / 100;
    let cents = total_cents % 100;
    Ok((format!("{euros:06}"), format!("{cents:02}")))
}

fn format_barcode_due_date(due_date: Option<NaiveDate>) -> String {
    match due_date {
        Some(d) => format!(
            "{:02}{:02}{:02}",
            d.year().rem_euclid(100),
            d.month(),
            d.day()
        ),
        None => "000000".into(),
    }
}

/// Build a 54-digit Finnish **Version 4** virtual barcode (*virtuaaliviivakoodi*) for a domestic
/// Finnish reference number.
///
/// Layout (54 digits): `4` + 16-digit IBAN numeric + 6-digit euros + 2-digit cents + `000` +
/// 20-digit zero-padded reference + 6-digit `YYMMDD` due date.
pub fn build_virtual_barcode_v4(
    iban: &str,
    amount: Decimal,
    finnish_reference: &str,
    due_date: Option<NaiveDate>,
) -> Result<String, DomainError> {
    let norm_iban = normalize_finnish_iban(iban)?;
    let norm_ref = normalize_finnish_reference(finnish_reference)?;
    let (euros, cents) = format_barcode_amount(amount)?;
    let date_part = format_barcode_due_date(due_date);

    let code = format!(
        "4{}{}{}000{:0>20}{}",
        &norm_iban[2..],
        euros,
        cents,
        norm_ref,
        date_part
    );
    debug_assert_eq!(code.len(), 54);
    Ok(code)
}

/// Build a 54-digit Finnish **Version 5** virtual barcode (*virtuaaliviivakoodi*) for a numeric
/// ISO 11649 `RF` creditor reference.
///
/// Layout (54 digits): `5` + 16-digit IBAN numeric + 6-digit euros + 2-digit cents +
/// 2-digit RF check digits + 21-digit zero-padded numeric RF reference + 6-digit `YYMMDD` due date.
pub fn build_virtual_barcode_v5(
    iban: &str,
    amount: Decimal,
    rf_reference: &str,
    due_date: Option<NaiveDate>,
) -> Result<String, DomainError> {
    let norm_iban = normalize_finnish_iban(iban)?;
    let norm_rf = normalize_rf_reference(rf_reference)?;
    let rf_check = &norm_rf[2..4];
    let rf_body = &norm_rf[4..];
    if !rf_body.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DomainError::InvalidVirtualBarcode(
            "RF-viitteessä saa olla vain numeroita RF-tunnuksen jälkeen.".into(),
        ));
    }
    if rf_body.len() > 21 {
        return Err(DomainError::InvalidVirtualBarcode(
            "RF-viitteessä on yli 21 numeroa.".into(),
        ));
    }
    let (euros, cents) = format_barcode_amount(amount)?;
    let date_part = format_barcode_due_date(due_date);

    let code = format!(
        "5{}{}{}{}{:0>21}{}",
        &norm_iban[2..],
        euros,
        cents,
        rf_check,
        rf_body,
        date_part
    );
    debug_assert_eq!(code.len(), 54);
    Ok(code)
}

/// Build the appropriate 54-digit Finnish virtual barcode (v4 for domestic reference, v5 for numeric RF).
pub fn build_virtual_barcode(
    iban: &str,
    amount: Decimal,
    reference: &str,
    due_date: Option<NaiveDate>,
) -> Result<String, DomainError> {
    let trimmed = reference.trim();
    if trimmed.to_ascii_uppercase().starts_with("RF") {
        build_virtual_barcode_v5(iban, amount, trimmed, due_date)
    } else {
        build_virtual_barcode_v4(iban, amount, trimmed, due_date)
    }
}

// =============================================================================
// EPC SEPA Credit Transfer QR Payload (EPC069-12 Version 002)
// =============================================================================

/// Build an **EPC069-12 v002** SEPA Credit Transfer QR Code payload string (LF-delimited, UTF-8).
///
/// - Converts Finnish domestic reference numbers (*kotimainen viitenumero*) automatically to their
///   equivalent ISO 11649 `RF` creditor reference for structured remittance Line 10 so both Finnish
///   and European banking apps recognize the exact reference number.
/// - Omits Line 8 (`EUR...`) when `amount` is zero.
/// - Validates the EPC069-12 331-byte maximum payload size (QR Code EC Level M, max Version 13).
pub fn build_epc_sepa_qr_payload(
    beneficiary_name: &str,
    iban: &str,
    bic: Option<&str>,
    amount: Decimal,
    reference: Option<&str>,
    unstructured_remittance: Option<&str>,
) -> Result<String, DomainError> {
    let name = sanitize_epc_text(beneficiary_name, 70);
    if name.is_empty() {
        return Err(DomainError::InvalidInvoice(
            "QR-koodia ei voi tehdä, koska saajan nimi puuttuu.".into(),
        ));
    }

    let norm_iban = normalize_finnish_iban(iban)?;

    let bic_clean: String = bic
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if !bic_clean.is_empty()
        && (!(bic_clean.len() == 8 || bic_clean.len() == 11)
            || !bic_clean.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err(DomainError::InvalidInvoice(format!(
            "QR-koodia ei voi tehdä, koska BIC-koodi '{bic_clean}' ei kelpaa."
        )));
    }

    let rounded = round_eur(amount);
    if rounded.is_sign_negative() {
        return Err(DomainError::InvalidInvoice(
            "QR-koodia ei voi tehdä, koska summa on negatiivinen.".into(),
        ));
    }
    let max_epc = Decimal::new(99_999_999_999, 2); // 999 999 999.99 EUR
    if rounded > max_epc {
        return Err(DomainError::InvalidInvoice(
            "QR-koodia ei voi tehdä, koska summa on yli 999 999 999,99 €.".into(),
        ));
    }
    let amount_line = if rounded.is_zero() {
        String::new()
    } else {
        let mut s = rounded;
        s.rescale(2);
        format!("EUR{s}")
    };

    // Line 10 (Structured ISO 11649 RF) and Line 11 (Unstructured) are mutually exclusive per EPC069-12.
    let mut structured_ref = String::new();
    let mut unstructured = String::new();

    if let Some(raw_ref) = reference.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(rf) = normalize_rf_reference(raw_ref) {
            structured_ref = rf;
        } else if let Ok(fi) = normalize_finnish_reference(raw_ref) {
            if let Ok(rf) = compute_rf_reference(&fi) {
                structured_ref = rf;
            }
        } else {
            unstructured = sanitize_epc_text(raw_ref, 140);
        }
    }
    if structured_ref.is_empty() && unstructured.is_empty() {
        if let Some(msg) = unstructured_remittance
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            unstructured = sanitize_epc_text(msg, 140);
        }
    }

    let mut lines = vec![
        "BCD".to_string(), // 1. Service Tag
        "002".to_string(), // 2. Version (002 allows optional BIC within EEA)
        "1".to_string(),   // 3. Character set (1 = UTF-8)
        "SCT".to_string(), // 4. Identification
        bic_clean,         // 5. BIC (optional in v002)
        name,              // 6. Beneficiary name (max 70 chars)
        norm_iban,         // 7. Beneficiary IBAN
        amount_line,       // 8. Amount (EURxx.yy)
        String::new(),     // 9. Purpose (empty)
        structured_ref,    // 10. Structured Creditor Reference (ISO 11649 RF)
        unstructured,      // 11. Unstructured Remittance Information
    ];

    // Per EPC069-12, omit trailing empty lines
    while lines.len() > 7 && lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }

    let payload = lines.join("\n");
    if payload.len() > 331 {
        return Err(DomainError::InvalidInvoice(format!(
            "QR-koodia ei voi tehdä, koska siihen tulisi {} tavua (enintään 331).",
            payload.len()
        )));
    }
    Ok(payload)
}

// =============================================================================
// ISO/IEC 15417 Code 128 Set C Barcode Encoder (for 54-digit Finnish Barcodes)
// =============================================================================

/// Exact ISO/IEC 15417 Code 128 module width patterns for symbols `0..=105` (6 modules: B S B S B S, sum = 11).
const CODE128_PATTERNS: [&[u8; 6]; 106] = [
    b"212222", b"222122", b"222221", b"121223", b"121322", b"131222", b"122213", b"122312",
    b"132212", b"221213", b"221312", b"231212", b"112232", b"122132", b"122231", b"113222",
    b"123122", b"123221", b"223211", b"221132", b"221231", b"213212", b"223112", b"312131",
    b"311222", b"321122", b"321221", b"312212", b"322112", b"322211", b"212123", b"212321",
    b"232121", b"111323", b"131123", b"131321", b"112313", b"132113", b"132311", b"211313",
    b"231113", b"231311", b"112133", b"112331", b"132131", b"113123", b"113321", b"133121",
    b"313121", b"211331", b"231131", b"213113", b"213311", b"213131", b"311123", b"311321",
    b"331121", b"312113", b"312311", b"332111", b"314111", b"221411", b"431111", b"111224",
    b"111422", b"121124", b"121421", b"141122", b"141221", b"112214", b"112412", b"122114",
    b"122411", b"142112", b"142211", b"241211", b"221114", b"413111", b"241112", b"134111",
    b"111242", b"121142", b"121241", b"114212", b"124112", b"124211", b"411212", b"421112",
    b"421211", b"212141", b"214121", b"412121", b"111143", b"111341", b"131141", b"114113",
    b"114311", b"411113", b"411311", b"113141", b"114131", b"311141", b"411131", b"211412",
    b"211214", b"211232",
];

/// Code 128 Stop pattern (symbol 106: B S B S B S B, sum = 13 modules).
const CODE128_STOP_PATTERN: &[u8; 7] = b"2331112";
const CODE128_START_C: u32 = 105;

/// A single black vertical bar in a Code 128 barcode, measured in integer module units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarcodeBar {
    /// Horizontal offset from the left edge of the quiet zone (in modules).
    pub x_modules: u32,
    /// Width of the black bar (in modules, `1..=4`).
    pub width_modules: u32,
}

/// Encoded ISO/IEC 15417 Code 128 Set C vector barcode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Code128Barcode {
    pub data: String,
    pub quiet_zone_modules: u32,
    pub total_modules: u32,
    pub bars: Vec<BarcodeBar>,
}

/// Maximum digit length accepted by [`encode_code128c`] (Finnish virtual barcodes are 54 digits).
const MAX_CODE128C_DIGITS: usize = 128;

fn sanitize_epc_text(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter_map(|c| match c {
            '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}' => Some(' '),
            c if c.is_control() => None,
            other => Some(other),
        })
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

fn xml_escape_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => {}
            other => out.push(other),
        }
    }
    out
}

impl Code128Barcode {
    /// Render a crisp, scalable vector SVG (100% pure black bars on white background) suitable for
    /// desktop preview or embedding.
    pub fn to_svg(&self, height_px: u32) -> String {
        let mut svg = String::with_capacity(self.bars.len() * 44 + 200);
        let safe_data = xml_escape_attr(&self.data);
        let _ = write!(
            svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}" preserveAspectRatio="none" role="img" aria-label="Virtuaaliviivakoodi {}">"##,
            self.total_modules, height_px, safe_data
        );
        let _ = write!(
            svg,
            r##"<rect x="0" y="0" width="{}" height="{}" fill="#ffffff"/>"##,
            self.total_modules, height_px
        );
        for bar in &self.bars {
            let _ = write!(
                svg,
                r##"<rect x="{}" y="0" width="{}" height="{}" fill="#000000"/>"##,
                bar.x_modules, bar.width_modules, height_px
            );
        }
        svg.push_str("</svg>");
        svg
    }
}

/// Encode an even-length string of ASCII digits (such as a 54-digit Finnish virtual barcode)
/// using ISO/IEC 15417 **Code 128 Set C** with 10-module quiet zones on both sides.
pub fn encode_code128c(digits: &str) -> Result<Code128Barcode, DomainError> {
    let bytes = digits.as_bytes();
    if bytes.is_empty()
        || bytes.len() > MAX_CODE128C_DIGITS
        || (bytes.len() & 1) != 0
        || !bytes.iter().all(u8::is_ascii_digit)
    {
        return Err(DomainError::InvalidBarcodeData(format!(
            "siinä on oltava parillinen määrä numeroita, enintään {MAX_CODE128C_DIGITS}."
        )));
    }

    let pair_count = bytes.len() / 2;
    let mut symbols: Vec<usize> = Vec::with_capacity(pair_count + 2);
    symbols.push(CODE128_START_C as usize);

    let mut weighted_sum: u32 = CODE128_START_C % 103;
    for idx in 0..pair_count {
        let val = u32::from(bytes[idx * 2] - b'0') * 10 + u32::from(bytes[idx * 2 + 1] - b'0');
        symbols.push(val as usize);
        let weight = (((idx as u32) + 1) % 103) * (val % 103);
        weighted_sum = (weighted_sum + weight) % 103;
    }
    let check_symbol = weighted_sum as usize;
    symbols.push(check_symbol);

    let quiet_zone = 10u32;
    let mut x = quiet_zone;
    let mut bars = Vec::with_capacity(symbols.len() * 3 + 4);

    for sym in symbols {
        let pat = CODE128_PATTERNS[sym];
        for (i, &w_byte) in pat.iter().enumerate() {
            let w = u32::from(w_byte - b'0');
            if i % 2 == 0 {
                bars.push(BarcodeBar {
                    x_modules: x,
                    width_modules: w,
                });
            }
            x += w;
        }
    }

    // Stop symbol (7 runs: B S B S B S B)
    for (i, &w_byte) in CODE128_STOP_PATTERN.iter().enumerate() {
        let w = u32::from(w_byte - b'0');
        if i % 2 == 0 {
            bars.push(BarcodeBar {
                x_modules: x,
                width_modules: w,
            });
        }
        x += w;
    }

    let total_modules = x + quiet_zone;
    Ok(Code128Barcode {
        data: digits.to_string(),
        quiet_zone_modules: quiet_zone,
        total_modules,
        bars,
    })
}

// =============================================================================
// Contacts & Invoices Domain Models
// =============================================================================

/// Input payload for creating or updating a saved customer/contact (*asiakas*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactInput {
    pub name: String,
    pub business_id: Option<String>,
    pub street_address: Option<String>,
    pub postal_code: Option<String>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub reference_note: Option<String>,
    pub payment_terms_days: Option<i64>,
    /// Optional buyer e-invoice address (*Verkkolaskuosoite* / OVT-tunnus / IBAN) for Finvoice 3.0.
    #[serde(default)]
    pub einvoice_address: Option<String>,
    /// Optional buyer e-invoice operator / intermediator code (*Välittäjätunnus* / BIC) for Finvoice 3.0.
    #[serde(default)]
    pub einvoice_operator: Option<String>,
    /// VAT number, see [`normalize_vat_id`].
    #[serde(default)]
    pub vat_id: Option<String>,
}

impl ContactInput {
    pub fn check_lengths(&self) -> Result<(), DomainError> {
        check_contact_texts([
            ("Asiakkaan nimi", Some(self.name.as_str())),
            ("Y-tunnus", self.business_id.as_deref()),
            ("Katuosoite", self.street_address.as_deref()),
            ("Postinumero", self.postal_code.as_deref()),
            ("Postitoimipaikka", self.city.as_deref()),
            ("Maa", self.country.as_deref()),
            ("Sähköposti", self.email.as_deref()),
            ("Puhelin", self.phone.as_deref()),
            ("Viitetieto", self.reference_note.as_deref()),
            ("Verkkolaskuosoite", self.einvoice_address.as_deref()),
            ("Välittäjätunnus", self.einvoice_operator.as_deref()),
            ("ALV-tunniste", self.vat_id.as_deref()),
        ])
    }
}

/// Saved customer/buyer record stored in the `.kirja` ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub business_id: Option<String>,
    pub street_address: Option<String>,
    pub postal_code: Option<String>,
    pub city: Option<String>,
    /// ISO 3166-1 code, or a name saved by a version before 0.17. See [`find_country`].
    pub country: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub reference_note: Option<String>,
    pub payment_terms_days: Option<i64>,
    #[serde(default)]
    pub einvoice_address: Option<String>,
    #[serde(default)]
    pub einvoice_operator: Option<String>,
    #[serde(default)]
    pub vat_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input line item for creating or updating a draft invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLineInput {
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price_net: Decimal,
    pub vat_code: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub vat_rate: Decimal,
    pub account_code: String,
}

/// Persisted invoice line item with exact `Decimal` EUR calculations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLine {
    pub id: String,
    pub line_no: i64,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price_net: Decimal,
    pub vat_code: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub vat_rate: Decimal,
    pub account_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_net: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_vat: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_gross: Decimal,
    /// The buyer is liable for the VAT, see [`VatReason::is_reverse_charge`].
    #[serde(default)]
    pub reverse_charge: bool,
    /// Follows the VAT code and account while the invoice is a draft, see
    /// [`VatReason::of_zero_rated_sale`], and is stored when the invoice is finalized.
    #[serde(default)]
    pub vat_reason: Option<VatReason>,
}

impl InvoiceLine {
    pub fn set_vat_reason(&mut self, reason: Option<VatReason>) {
        self.vat_reason = reason;
        self.reverse_charge = reason.is_some_and(VatReason::is_reverse_charge);
    }
}

/// Whether 0 % sales on this account are services to businesses in other EU countries, for which
/// the buyer is liable for the VAT. `ALV0` can't tell that, because exports, EU goods sales and
/// exempt sales use it too, and the account number 3300 can be another account in an imported chart.
pub fn is_eu_service_sales_account(account_type: AccountType, name: &str) -> bool {
    let name = name.to_lowercase();
    // Not inside another word, such as `museu-palvelut`.
    let begins_a_word = |at: usize| !name[..at].ends_with(char::is_alphanumeric);
    account_type == AccountType::Revenue
        && name
            .match_indices("eu-palvelu")
            .any(|(at, _)| begins_a_word(at))
}

impl InvoiceLineInput {
    /// Compute canonical exact `Decimal` `(line_net, line_vat, line_gross)` for this line item.
    pub fn compute_amounts(&self) -> Result<(Decimal, Decimal, Decimal), DomainError> {
        if self.description.trim().is_empty() {
            return Err(DomainError::InvalidInvoice(
                "Laskurivin kuvaus puuttuu.".into(),
            ));
        }
        if self.quantity <= Decimal::ZERO {
            return Err(DomainError::InvalidInvoice(format!(
                "Rivin '{}' määrän on oltava suurempi kuin nolla.",
                self.description
            )));
        }
        if self.unit_price_net < Decimal::ZERO {
            return Err(DomainError::InvalidInvoice(format!(
                "Rivin '{}' yksikköhinta ei voi olla negatiivinen.",
                self.description
            )));
        }
        if self.vat_rate < Decimal::ZERO || self.vat_rate > Decimal::from(100) {
            return Err(DomainError::InvalidInvoice(format!(
                "Rivin '{}' ALV-kanta {} ei kelpaa. Sen on oltava 0–100 %.",
                self.description, self.vat_rate
            )));
        }
        if self.account_code.trim().is_empty() {
            return Err(DomainError::InvalidInvoice(format!(
                "Rivin '{}' myyntitili puuttuu.",
                self.description
            )));
        }
        let raw_net = self
            .quantity
            .checked_mul(self.unit_price_net)
            .ok_or(DomainError::ArithmeticOverflow)?;
        let line_net = normalize_eur(round_eur(raw_net))?;
        let line_vat = normalize_eur(compute_vat_from_net(line_net, self.vat_rate))?;
        let line_gross = line_net
            .checked_add(line_vat)
            .ok_or(DomainError::ArithmeticOverflow)?;
        let line_gross = normalize_eur(round_eur(line_gross))?;
        Ok((line_net, line_vat, line_gross))
    }
}

/// Input payload for creating or updating a mutable draft invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceInput {
    pub fiscal_year_id: String,
    /// Optional explicit invoice number; automatically assigned sequentially when `None`.
    pub invoice_number: Option<i64>,
    #[serde(default)]
    pub kind: InvoiceKind,
    #[serde(default)]
    pub language: InvoiceLanguage,
    pub credits_invoice_id: Option<String>,
    pub contact_id: Option<String>,
    pub buyer_name: String,
    pub buyer_business_id: Option<String>,
    /// VAT number, see [`normalize_vat_id`].
    #[serde(default)]
    pub buyer_vat_id: Option<String>,
    pub buyer_address: Option<String>,
    pub buyer_postal_code: Option<String>,
    pub buyer_city: Option<String>,
    /// ISO 3166-1 code, or a name saved by a version before 0.17. See [`find_country`].
    pub buyer_country: Option<String>,
    pub buyer_email: Option<String>,
    pub issue_date: NaiveDate,
    pub due_date: NaiveDate,
    pub delivery_date: Option<NaiveDate>,
    pub payment_terms_days: i64,
    /// Percentage, or `None` for the statutory interest. See [`parse_late_interest`].
    pub late_interest_pct: Option<String>,
    pub our_reference: Option<String>,
    pub your_reference: Option<String>,
    #[serde(default)]
    pub reference_format: ReferenceFormat,
    /// Optional explicit reference number; generated automatically from `invoice_number` when `None`.
    pub reference_number: Option<String>,
    /// Receivable or bank account debited when booking the sales voucher (e.g. `"1701"` or `"1910"`).
    pub receivable_account_code: String,
    pub notes: Option<String>,
    pub lines: Vec<InvoiceLineInput>,
}

impl InvoiceInput {
    /// `credited_lines` is the number of lines of the invoice that this credits.
    pub fn check_size(&self, credited_lines: usize) -> Result<(), DomainError> {
        check_contact_texts([
            ("Ostajan nimi", Some(self.buyer_name.as_str())),
            ("Y-tunnus", self.buyer_business_id.as_deref()),
            ("ALV-tunniste", self.buyer_vat_id.as_deref()),
            ("Katuosoite", self.buyer_address.as_deref()),
            ("Postinumero", self.buyer_postal_code.as_deref()),
            ("Postitoimipaikka", self.buyer_city.as_deref()),
            ("Maa", self.buyer_country.as_deref()),
            ("Sähköposti", self.buyer_email.as_deref()),
            ("Viivästyskorko", self.late_interest_pct.as_deref()),
            ("Viitteemme", self.our_reference.as_deref()),
            ("Viitteenne", self.your_reference.as_deref()),
            ("Viitenumero", self.reference_number.as_deref()),
        ])?;
        let lines = self.lines.iter();
        check_invoice_lines(
            lines.map(|l| (l.description.as_str(), l.unit.as_str())),
            self.notes.as_deref(),
            credited_lines,
        )
    }
}

/// VAT summary row grouped by rate (for Finnish *ALV-erittely* on invoices).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceVatBreakdown {
    #[serde(with = "rust_decimal::serde::str")]
    pub vat_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub vat_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_amount: Decimal,
}

/// What the finalized credit notes of an invoice have credited at one VAT rate, and what is left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceCreditRate {
    #[serde(with = "rust_decimal::serde::str")]
    pub vat_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credited_net: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credited_vat: Decimal,
    /// Never negative, also when an old ledger has credited too much.
    #[serde(with = "rust_decimal::serde::str")]
    pub left_net: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub left_vat: Decimal,
}

/// How much of an invoice its finalized credit notes have credited, and what is left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceCredits {
    #[serde(with = "rust_decimal::serde::str")]
    pub credited_gross: Decimal,
    /// Never negative, also when an old ledger has credited too much.
    #[serde(with = "rust_decimal::serde::str")]
    pub left_gross: Decimal,
    pub by_rate: Vec<InvoiceCreditRate>,
}

/// Why a credit note does not fit in what is left of its invoice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreditExcess {
    /// The total is larger than [`InvoiceCredits::left_gross`].
    Total,
    /// The total fits, but the net amount or VAT at one rate does not.
    Rate {
        credit: InvoiceVatBreakdown,
        left_net: Decimal,
        left_vat: Decimal,
    },
}

impl InvoiceCredits {
    /// `candidates` may be any invoices: only finalized credit notes of `original` are counted.
    pub fn new<'a>(
        original: &Invoice,
        candidates: impl IntoIterator<Item = &'a Invoice>,
    ) -> Result<Self, DomainError> {
        let add = |sum: &mut Decimal, amount: Decimal| {
            *sum = sum
                .checked_add(amount)
                .ok_or(DomainError::ArithmeticOverflow)?;
            Ok::<(), DomainError>(())
        };
        let left = |invoiced: Decimal, credited: Decimal| {
            invoiced
                .checked_sub(credited)
                .map(|left| canon_eur(left.max(Decimal::ZERO)))
                .ok_or(DomainError::ArithmeticOverflow)
        };

        let mut credited_gross = Decimal::ZERO;
        // VAT rate -> invoiced net and VAT, credited net and VAT
        let mut rates: BTreeMap<Decimal, [Decimal; 4]> = BTreeMap::new();
        for row in original.vat_breakdown()? {
            rates.insert(
                row.vat_rate,
                [row.net_amount, row.vat_amount, Decimal::ZERO, Decimal::ZERO],
            );
        }
        for note in candidates {
            if note.kind != InvoiceKind::CreditNote
                || note.status == InvoiceStatus::Draft
                || note.credits_invoice_id.as_deref() != Some(original.id.as_str())
            {
                continue;
            }
            add(&mut credited_gross, note.total_gross)?;
            for row in note.vat_breakdown()? {
                let sums = rates.entry(row.vat_rate).or_default();
                add(&mut sums[2], row.net_amount)?;
                add(&mut sums[3], row.vat_amount)?;
            }
        }
        Ok(Self {
            credited_gross: canon_eur(credited_gross),
            left_gross: left(original.total_gross, credited_gross)?,
            by_rate: rates
                .into_iter()
                .map(|(vat_rate, [net, vat, credited_net, credited_vat])| {
                    Ok(InvoiceCreditRate {
                        vat_rate,
                        credited_net: canon_eur(credited_net),
                        credited_vat: canon_eur(credited_vat),
                        left_net: left(net, credited_net)?,
                        left_vat: left(vat, credited_vat)?,
                    })
                })
                .collect::<Result<_, DomainError>>()?,
        })
    }

    /// Nothing is left to credit. A cent of VAT that rounding left over in an old ledger, after all
    /// of the net amount was credited, can't be credited any more and doesn't count.
    pub fn is_fully_credited(&self) -> bool {
        self.left_gross.is_zero() || self.by_rate.iter().all(|r| r.left_net.is_zero())
    }

    /// Fit the VAT of a draft credit note to what is left of the invoice's VAT.
    ///
    /// VAT is rounded on every line, so the parts of an invoice can have a few cents more or less
    /// VAT than the whole. A credit note never gets more VAT than is left at the rate, and one that
    /// credits all that is left of the net amount gets all of the VAT that is left. The credit notes
    /// then add up to exactly the invoice. A rate whose net amount doesn't fit is not changed.
    pub fn fit(&self, credit_note: &mut Invoice) -> Result<(), DomainError> {
        for credit in credit_note.vat_breakdown()? {
            let Some(left) = self.by_rate.iter().find(|r| r.vat_rate == credit.vat_rate) else {
                continue;
            };
            if credit.net_amount.is_zero() || credit.net_amount > left.left_net {
                continue;
            }
            let target = if credit.net_amount == left.left_net {
                left.left_vat
            } else {
                credit.vat_amount.min(left.left_vat)
            };
            let mut lines: Vec<&mut InvoiceLine> = credit_note
                .lines
                .iter_mut()
                .filter(|l| l.vat_rate == credit.vat_rate && !l.line_net.is_zero())
                .collect();
            lines.sort_by_key(|l| std::cmp::Reverse(l.line_net));
            // A rise goes to the largest line. A cut goes on to the next one when VAT runs out.
            let mut change = target.saturating_sub(credit.vat_amount);
            for line in lines {
                if change.is_zero() {
                    break;
                }
                let part = change.max(-line.line_vat);
                line.line_vat = canon_eur(line.line_vat.saturating_add(part));
                line.line_gross = canon_eur(line.line_net.saturating_add(line.line_vat));
                change = change.saturating_sub(part);
            }
        }
        let mut total_vat = Decimal::ZERO;
        for line in &credit_note.lines {
            total_vat = total_vat
                .checked_add(line.line_vat)
                .ok_or(DomainError::ArithmeticOverflow)?;
        }
        credit_note.total_gross = canon_eur(
            credit_note
                .subtotal_net
                .checked_add(total_vat)
                .ok_or(DomainError::ArithmeticOverflow)?,
        );
        credit_note.total_vat = canon_eur(total_vat);
        Ok(())
    }

    /// Check a credit note that is not yet counted in `self`. `None` means that it fits: neither
    /// its total nor its net amount or VAT at any rate is more than what is left.
    pub fn excess(&self, credit_note: &Invoice) -> Result<Option<CreditExcess>, DomainError> {
        if credit_note.total_gross > self.left_gross {
            return Ok(Some(CreditExcess::Total));
        }
        for credit in credit_note.vat_breakdown()? {
            let (left_net, left_vat) = self
                .by_rate
                .iter()
                .find(|r| r.vat_rate == credit.vat_rate)
                .map_or((Decimal::ZERO, Decimal::ZERO), |r| (r.left_net, r.left_vat));
            if credit.net_amount > left_net || credit.vat_amount > left_vat {
                return Ok(Some(CreditExcess::Rate {
                    credit,
                    left_net,
                    left_vat,
                }));
            }
        }
        Ok(None)
    }
}

/// A recorded payment of an invoice. Payments are never removed: a full reversal of the voucher
/// only cancels its payment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoicePayment {
    pub paid_at: NaiveDate,
    /// `None` if the invoice was marked paid without booking anything.
    pub voucher_id: Option<String>,
    pub is_cancelled: bool,
    /// What came to the bank. Known only if the invoice has partial payments, because otherwise a
    /// recorded payment has paid all that was open.
    #[serde(skip)]
    pub amount: Option<Decimal>,
    /// When the voucher was saved. Known when `amount` is.
    #[serde(skip)]
    pub booked_at: Option<DateTime<Utc>>,
}

impl InvoicePayment {
    /// The ledger has this payment: it has a voucher that is not cancelled.
    pub fn is_booked(&self) -> bool {
        !self.is_cancelled && self.voucher_id.is_some()
    }
}

/// How the description of a bank statement voucher starts when the payment has the reference of an
/// invoice but another amount. The number of the invoice follows. Used since version 0.3, and also to
/// find such payments in the ledger, so it must not be changed.
pub const PARTIAL_PAYMENT_PREFIX: &str = "Osasuoritus/erotus Lasku #";

/// A payment in the ledger that has the reference of the invoice but was not recorded as its
/// payment, such as a partial payment from a bank statement. Derived from the vouchers, not stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoicePartialPayment {
    pub paid_at: NaiveDate,
    pub voucher_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub is_cancelled: bool,
    /// How much a later correction took off the amount without cancelling the whole payment.
    #[serde(skip)]
    pub reduced_by: Decimal,
    /// What the voucher posted against the bank account.
    #[serde(skip)]
    pub contra_lines: Vec<VoucherLineDraft>,
}

impl InvoicePartialPayment {
    /// What the payment has lost of its amount since it was booked.
    fn lost(&self) -> Decimal {
        if self.is_cancelled {
            self.amount
        } else {
            self.reduced_by
        }
    }
}

/// Persisted Finnish sales invoice or credit note (*lasku* / *hyvityslasku*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invoice {
    pub id: String,
    pub fiscal_year_id: String,
    pub invoice_number: i64,
    /// For a finalized invoice, see [`Invoice::derive_status`].
    pub status: InvoiceStatus,
    pub kind: InvoiceKind,
    #[serde(default)]
    pub language: InvoiceLanguage,
    pub credits_invoice_id: Option<String>,
    pub contact_id: Option<String>,
    pub buyer_name: String,
    pub buyer_business_id: Option<String>,
    /// VAT number, see [`normalize_vat_id`].
    #[serde(default)]
    pub buyer_vat_id: Option<String>,
    pub buyer_address: Option<String>,
    pub buyer_postal_code: Option<String>,
    pub buyer_city: Option<String>,
    /// ISO 3166-1 code, or a name saved by a version before 0.17. See [`find_country`].
    pub buyer_country: Option<String>,
    pub buyer_email: Option<String>,
    pub issue_date: NaiveDate,
    pub due_date: NaiveDate,
    pub delivery_date: Option<NaiveDate>,
    pub payment_terms_days: i64,
    /// As stored. Use [`Invoice::late_interest`] for what the invoice says.
    pub late_interest_pct: Option<String>,
    pub our_reference: Option<String>,
    pub your_reference: Option<String>,
    pub reference_format: ReferenceFormat,
    pub reference_number: String,
    pub virtual_barcode: Option<String>,
    pub receivable_account_code: String,
    pub notes: Option<String>,
    pub voucher_id: Option<String>,
    pub staged_voucher_id: Option<String>,
    pub receipt_id: Option<String>,
    /// The voucher of the payment in force, like `paid_at`. Both are empty when all payments have
    /// been cancelled.
    #[serde(default)]
    pub payment_voucher_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal_net: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_vat: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross: Decimal,
    /// Total of the finalized credit notes of this invoice. Derived, not stored.
    #[serde(with = "rust_decimal::serde::str", default)]
    pub credited_gross: Decimal,
    /// What the customer still owes on this invoice: zero unless it is `Issued`. Derived, not stored.
    #[serde(with = "rust_decimal::serde::str", default)]
    pub open_gross: Decimal,
    /// The finalized credit notes of this invoice, from any fiscal year.
    #[serde(skip)]
    pub credit_notes: Vec<Invoice>,
    /// For a credit note in `credit_notes`: its voucher is fully reversed, so the ledger no longer
    /// has the credit. Derived, not stored.
    #[serde(skip)]
    pub is_voucher_reversed: bool,
    /// All recorded payments, oldest first, also the cancelled ones.
    #[serde(default)]
    pub payments: Vec<InvoicePayment>,
    /// Oldest first, also the cancelled ones.
    #[serde(default)]
    pub partial_payments: Vec<InvoicePartialPayment>,
    /// Total of `partial_payments` in force. Derived, not stored.
    #[serde(with = "rust_decimal::serde::str", default)]
    pub partially_paid_gross: Decimal,
    /// The ledger has a recorded payment besides others that already paid the invoice.
    /// Derived, not stored.
    #[serde(default)]
    pub is_paid_twice: bool,
    pub issued_at: Option<DateTime<Utc>>,
    pub paid_at: Option<NaiveDate>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub lines: Vec<InvoiceLine>,
}

impl Invoice {
    /// The same limits as in [`InvoiceInput::check_size`], for a draft that an earlier version saved.
    pub fn check_size(&self, credited_lines: usize) -> Result<(), DomainError> {
        check_contact_texts([
            ("Ostajan nimi", Some(self.buyer_name.as_str())),
            ("Y-tunnus", self.buyer_business_id.as_deref()),
            ("ALV-tunniste", self.buyer_vat_id.as_deref()),
            ("Katuosoite", self.buyer_address.as_deref()),
            ("Postinumero", self.buyer_postal_code.as_deref()),
            ("Postitoimipaikka", self.buyer_city.as_deref()),
            ("Maa", self.buyer_country.as_deref()),
            ("Sähköposti", self.buyer_email.as_deref()),
            ("Viitteemme", self.our_reference.as_deref()),
            ("Viitteenne", self.your_reference.as_deref()),
        ])?;
        let lines = self.lines.iter();
        check_invoice_lines(
            lines.map(|l| (l.description.as_str(), l.unit.as_str())),
            self.notes.as_deref(),
            credited_lines,
        )
    }

    /// Derive the status and the open amount from the stored row, `payments`, `partial_payments` and
    /// the finalized credit notes of this invoice. This is the only place that decides what is open.
    ///
    /// A credit note counts from the moment it is finalized, whether or not it is booked and
    /// whatever its date is, just like a payment does. The stored status can't be trusted alone:
    /// versions before 0.17 stored `Credited` also after a partial credit, and that can't be undone.
    /// `Paid` stays stored when the payment is cancelled by reversing its voucher.
    pub fn derive_status(&mut self, notes: Vec<Invoice>) -> Result<(), DomainError> {
        self.credit_notes = notes;
        self.credited_gross = canon_eur(Decimal::ZERO);
        self.open_gross = self.credited_gross;
        self.partially_paid_gross = self.credited_gross;
        self.is_paid_twice = false;
        if self.kind != InvoiceKind::Invoice || self.status == InvoiceStatus::Draft {
            return Ok(());
        }
        for p in self.partial_payments.iter().filter(|p| !p.is_cancelled) {
            self.partially_paid_gross = self
                .partially_paid_gross
                .checked_add(p.amount)
                .ok_or(DomainError::ArithmeticOverflow)?;
        }
        self.is_paid_twice = self.has_extra_payment();
        let mut is_paid = if self.payments.is_empty() {
            self.status == InvoiceStatus::Paid || self.paid_at.is_some()
        } else {
            let in_force = self.payments.iter().rev().find(|p| !p.is_cancelled);
            self.paid_at = in_force.map(|p| p.paid_at);
            self.payment_voucher_id = in_force.and_then(|p| p.voucher_id.clone());
            in_force.is_some()
        };
        let mut left = canon_eur(self.total_gross.max(Decimal::ZERO));
        let mut is_fully_credited = self.status == InvoiceStatus::Credited;
        if !self.credit_notes.is_empty() {
            let credits = InvoiceCredits::new(self, &self.credit_notes)?;
            self.credited_gross = credits.credited_gross;
            left = credits.left_gross;
            is_fully_credited = credits.is_fully_credited();
        }
        if is_paid {
            left = self.reopened_gross(left)?;
            is_paid = left.is_zero();
            if !is_paid {
                self.paid_at = None;
                self.payment_voucher_id = None;
            }
        } else if self.partially_paid_gross > Decimal::ZERO {
            left = canon_eur(
                left.checked_sub(self.partially_paid_gross)
                    .ok_or(DomainError::ArithmeticOverflow)?
                    .max(Decimal::ZERO),
            );
            is_paid = left.is_zero();
            let in_force = self.partial_payments.iter().filter(|p| !p.is_cancelled);
            // A bank statement can have the newest payment first.
            if let Some(last) = in_force.max_by_key(|p| p.paid_at) {
                if is_paid {
                    self.paid_at = Some(last.paid_at);
                    self.payment_voucher_id = Some(last.voucher_id.clone());
                }
            }
        }
        self.status = if is_fully_credited {
            InvoiceStatus::Credited
        } else if is_paid {
            InvoiceStatus::Paid
        } else {
            InvoiceStatus::Issued
        };
        if self.status == InvoiceStatus::Issued {
            self.open_gross = left;
        }
        Ok(())
    }

    /// What is open again after a payment of the rest, because partial payments before it have been
    /// cancelled or corrected to a smaller amount. `left` is the total less credit notes.
    fn reopened_gross(&self, left: Decimal) -> Result<Decimal, DomainError> {
        let nothing = canon_eur(Decimal::ZERO);
        let cancelled = self.lost_parts()?;
        if cancelled.is_zero() {
            return Ok(nothing);
        }
        let mut open = left
            .checked_sub(self.partially_paid_gross)
            .ok_or(DomainError::ArithmeticOverflow)?;
        for p in self.payments.iter().filter(|p| !p.is_cancelled) {
            // Marked paid without a voucher: the user has decided that nothing is owed.
            let Some(amount) = p.amount else {
                return Ok(nothing);
            };
            open = open
                .checked_sub(amount)
                .ok_or(DomainError::ArithmeticOverflow)?;
        }
        Ok(canon_eur(open.min(cancelled).max(Decimal::ZERO)))
    }

    /// What corrections have taken off the partial payments.
    fn lost_parts(&self) -> Result<Decimal, DomainError> {
        self.partial_payments
            .iter()
            .try_fold(Decimal::ZERO, |sum, p| {
                sum.checked_add(p.lost())
                    .ok_or(DomainError::ArithmeticOverflow)
            })
    }

    /// See [`Self::is_paid_twice`].
    fn has_extra_payment(&self) -> bool {
        let booked = || self.payments.iter().filter(|p| p.is_booked());
        let has_lost_part = self.partial_payments.iter().any(|p| !p.lost().is_zero());
        let total = booked().try_fold(self.partially_paid_gross, |sum, p| {
            sum.checked_add(p.amount?)
        });
        // A payment is of what the credit notes before it left.
        let paid_until = booked().filter_map(|p| p.booked_at).max();
        let credited = self
            .credit_notes
            .iter()
            .filter(|n| paid_until.is_some_and(|paid| n.issued_at.is_some_and(|at| at <= paid)))
            .try_fold(Decimal::ZERO, |sum, n| sum.checked_add(n.total_gross));
        let owed = credited.and_then(|credited| self.total_gross.checked_sub(credited));
        let is_too_much = total.zip(owed).is_none_or(|(total, owed)| total > owed);
        match booked().count() {
            0 => false,
            // Versions before 0.23.3 did not take the partial payments off a payment.
            1 => !self.partially_paid_gross.is_zero() && total.is_some() && is_too_much,
            _ => is_too_much || !has_lost_part,
        }
    }

    /// The last partial payment, if the parts have paid the invoice but have not booked all that
    /// [`Self::build_payment_voucher_draft`] would have: the sale and VAT of an unbooked invoice, or
    /// an unbooked credit note of a booked one.
    pub fn incomplete_partial_payment(&self) -> Option<&InvoicePartialPayment> {
        if self.status != InvoiceStatus::Paid || self.is_rest_paid() {
            return None;
        }
        let parts = self.partial_payments.iter().rev();
        let mut parts = parts.filter(|p| !p.is_cancelled && p.amount > Decimal::ZERO);
        if self.is_accrual_booked() {
            let mut notes = self.credit_notes.iter();
            let is_missing = |n: &Invoice| n.total_gross > Decimal::ZERO && !n.is_booked_credit();
            // If they paid more than was left, recording the last one again would lose the rest of it.
            let owed = self.total_gross.checked_sub(self.credited_gross);
            let is_exact = owed.is_some_and(|owed| self.partially_paid_gross <= owed);
            return parts.next().filter(|_| is_exact && notes.any(is_missing));
        }
        parts.find(|p| {
            let mut credits = p.contra_lines.iter().filter(|l| l.side == Side::Credit);
            // The user booked the sale by hand.
            if credits.any(|l| l.account_code == self.receivable_account_code) {
                return false;
            }
            let mut credits = p.contra_lines.iter().filter(|l| l.side == Side::Credit);
            let has_sale =
                credits.any(|l| self.lines.iter().any(|i| i.account_code == l.account_code));
            let has_vat = p.contra_lines.iter().any(|l| l.vat_code.is_some());
            !has_sale || (!has_vat && !self.total_vat.is_zero())
        })
    }

    /// A recorded payment is in force. If the invoice is still open, partial payments before it have
    /// been cancelled, see [`Self::reopened_gross`].
    fn is_rest_paid(&self) -> bool {
        self.payments.iter().any(|p| !p.is_cancelled)
    }

    /// Total of the booked payments in force whose amount is known, see [`InvoicePayment::amount`].
    pub fn booked_payment_total(&self) -> Result<Decimal, DomainError> {
        let mut booked = self.payments.iter().filter(|p| p.is_booked());
        booked.try_fold(Decimal::ZERO, |sum, p| {
            sum.checked_add(p.amount.unwrap_or_default())
                .ok_or(DomainError::ArithmeticOverflow)
        })
    }

    /// How many recorded payments in force are booked.
    pub fn booked_payment_count(&self) -> usize {
        self.payments.iter().filter(|p| p.is_booked()).count()
    }

    /// The amount for a payment code made now: what is open, or the total before finalizing.
    pub fn payment_code_amount(&self) -> Decimal {
        if self.status == InvoiceStatus::Issued {
            self.open_gross
        } else {
            self.total_gross
        }
    }

    /// Human-readable display title (e.g. `"Lasku #1001"` or `"Hyvityslasku #1002"`).
    pub fn display_title(&self) -> String {
        match self.kind {
            InvoiceKind::Invoice => format!("Lasku #{}", self.invoice_number),
            InvoiceKind::CreditNote => format!("Hyvityslasku #{}", self.invoice_number),
        }
    }

    /// Suggested canonical filename for exporting or attaching the generated invoice PDF.
    pub fn pdf_filename(&self) -> String {
        match self.kind {
            InvoiceKind::Invoice => format!("lasku-{}.pdf", self.invoice_number),
            InvoiceKind::CreditNote => format!("hyvityslasku-{}.pdf", self.invoice_number),
        }
    }

    /// Formatted reference number ready for display on PDFs and UI.
    pub fn formatted_reference(&self) -> String {
        format_reference_display(&self.reference_number)
    }

    /// Group invoice line amounts by VAT rate for Finnish statutory *ALV-erittely*.
    pub fn vat_breakdown(&self) -> Result<Vec<InvoiceVatBreakdown>, DomainError> {
        let rows = self.vat_breakdown_by(|line| line.vat_rate.normalize())?;
        Ok(rows.into_iter().map(|(_, row)| row).collect())
    }

    /// Like [`Self::vat_breakdown`], but with a row for each value of `key`, in its order. Lines
    /// with the same key must have the same VAT rate.
    pub fn vat_breakdown_by<K: Ord>(
        &self,
        key: impl Fn(&InvoiceLine) -> K,
    ) -> Result<Vec<(K, InvoiceVatBreakdown)>, DomainError> {
        let mut groups: BTreeMap<K, InvoiceVatBreakdown> = BTreeMap::new();
        for line in &self.lines {
            let row = groups
                .entry(key(line))
                .or_insert_with(|| InvoiceVatBreakdown {
                    vat_rate: line.vat_rate.normalize(),
                    net_amount: Decimal::ZERO,
                    vat_amount: Decimal::ZERO,
                    gross_amount: Decimal::ZERO,
                });
            for (sum, amount) in [
                (&mut row.net_amount, line.line_net),
                (&mut row.vat_amount, line.line_vat),
                (&mut row.gross_amount, line.line_gross),
            ] {
                *sum = sum
                    .checked_add(amount)
                    .ok_or(DomainError::ArithmeticOverflow)?;
            }
        }
        for row in groups.values_mut() {
            row.net_amount = round_eur(row.net_amount);
            row.vat_amount = round_eur(row.vat_amount);
            row.gross_amount = round_eur(row.gross_amount);
        }
        Ok(groups.into_iter().collect())
    }

    pub fn has_reverse_charge(&self) -> bool {
        self.lines.iter().any(|l| l.reverse_charge)
    }

    /// The reasons for 0 % VAT that the invoice must state, each once.
    pub fn vat_reasons(&self) -> BTreeSet<VatReason> {
        self.lines.iter().filter_map(|l| l.vat_reason).collect()
    }

    /// What the buyer's details still need before the invoice can be finalized, and the reason that
    /// needs it.
    pub fn buyer_vat_id_issue(&self) -> Option<(VatReason, BuyerVatIdIssue)> {
        self.vat_reasons().into_iter().find_map(|reason| {
            let issue = match reason {
                VatReason::EuService | VatReason::EuGoods => self.eu_buyer_issue(reason)?,
                VatReason::Construction | VatReason::ScrapMetal => {
                    self.domestic_buyer_issue(reason)?
                }
            };
            Some((reason, issue))
        })
    }

    fn eu_buyer_issue(&self, reason: VatReason) -> Option<BuyerVatIdIssue> {
        let Some(vat_id) = self.buyer_vat_id.as_deref() else {
            return Some(BuyerVatIdIssue::NoVatId);
        };
        let other_eu = normalize_vat_id(vat_id).is_ok_and(|id| {
            !id.starts_with("FI")
                && (reason == VatReason::EuGoods || !id.starts_with("XI"))
                && EU_VAT_FORMATS.iter().any(|(p, _)| id.starts_with(p))
        });
        if !other_eu {
            return Some(BuyerVatIdIssue::VatIdNotFromOtherEuCountry);
        }
        match self.buyer_country.as_deref().map(str::trim) {
            None | Some("") => Some(BuyerVatIdIssue::BuyerCountry),
            Some(c) if find_country(c).is_some_and(|c| c.code == "FI") => {
                Some(BuyerVatIdIssue::BuyerCountry)
            }
            Some(_) => None,
        }
    }

    /// In domestic trade the business ID is the VAT number (vero.fi, guide 48625, 5.1). The buyer of
    /// construction services can also be a foreign business that isn't registered in Finland
    /// (same guide, 4), but the buyer of scrap metal always is (guide 48512, 4).
    fn domestic_buyer_issue(&self, reason: VatReason) -> Option<BuyerVatIdIssue> {
        let (country, vat_id) = (self.buyer_country.as_deref(), self.buyer_vat_id.as_deref());
        let vat_id_fits = vat_id.is_some_and(|id| {
            normalize_vat_id(id)
                .is_ok_and(|id| reason == VatReason::Construction || id.starts_with("FI"))
        });
        let business_id_fits = buyer_has_finnish_business_id(country, vat_id)
            && self
                .buyer_business_id
                .as_deref()
                .is_some_and(|id| normalize_business_id(id).is_ok());
        if vat_id_fits || business_id_fits {
            None
        } else if vat_id.is_some() {
            Some(BuyerVatIdIssue::NotFinnish)
        } else {
            Some(BuyerVatIdIssue::NoVatId)
        }
    }

    /// Build a balanced double-entry `MY` sales voucher (or reversing credit-note voucher) from this invoice.
    ///
    /// - Standard invoice: Debit `receivable_account_code` (`total_gross`), Credit each revenue account
    ///   (`line_net`, tagged with `vat_code`/`vat_rate`/`vat_amount`), and Credit the VAT payable
    ///   account (`2939` or the `vat_code`'s `vat_account_code`) for aggregated positive VAT.
    /// - Credit note: sides are flipped cleanly (Credit `receivable_account_code`, Debit revenue & VAT).
    pub fn build_sales_voucher_draft(
        &self,
        vat_codes: &HashMap<String, VatCode>,
        default_vat_payable_account: &str,
        series_code: &str,
    ) -> Result<VoucherDraft, DomainError> {
        if self.total_gross <= Decimal::ZERO {
            return Err(DomainError::InvalidInvoice(
                "Laskusta ei voi tehdä myyntitositetta, koska sen summa on 0 €.".into(),
            ));
        }

        let is_credit_note = self.kind == InvoiceKind::CreditNote;
        let mut lines = Vec::new();

        // 1. Receivable / bank line for total gross
        // An invoice can have longer texts than a voucher.
        let voucher_text = |text: &str| shorten(text, MAX_VOUCHER_DESCRIPTION_CHARS);
        let rec_desc = voucher_text(&format!("{} — {}", self.display_title(), self.buyer_name));
        let receivable_line = if is_credit_note {
            VoucherLineDraft::credit(&self.receivable_account_code, self.total_gross)
                .with_description(&rec_desc)
        } else {
            VoucherLineDraft::debit(&self.receivable_account_code, self.total_gross)
                .with_description(&rec_desc)
        };
        lines.push(receivable_line);

        // 2. Revenue lines + aggregate VAT per VAT payable account
        let mut vat_by_account: BTreeMap<String, Decimal> = BTreeMap::new();
        for item in &self.lines {
            if item.line_net <= Decimal::ZERO {
                continue;
            }
            let mut rev_line = if is_credit_note {
                VoucherLineDraft::debit(&item.account_code, item.line_net)
            } else {
                VoucherLineDraft::credit(&item.account_code, item.line_net)
            }
            .with_description(voucher_text(&item.description));

            if let Some(ref vc) = item.vat_code {
                // A credit note reduces reported sales VAT, so its VAT amount is negative.
                let line_vat = if is_credit_note {
                    -item.line_vat
                } else {
                    item.line_vat
                };
                rev_line = rev_line.with_vat(vc.clone(), item.vat_rate, line_vat);
            }
            lines.push(rev_line);

            if item.line_vat > Decimal::ZERO {
                let vat_acc = item
                    .vat_code
                    .as_deref()
                    .and_then(|code| vat_codes.get(code))
                    .and_then(|v| v.vat_account_code.clone())
                    .unwrap_or_else(|| default_vat_payable_account.to_string());
                let vat_sum = vat_by_account.entry(vat_acc).or_insert(Decimal::ZERO);
                *vat_sum = vat_sum
                    .checked_add(item.line_vat)
                    .ok_or(DomainError::ArithmeticOverflow)?;
            }
        }

        // 3. Aggregated VAT liability lines
        for (vat_acc, vat_sum) in vat_by_account {
            let rounded_vat = round_eur(vat_sum);
            if rounded_vat > Decimal::ZERO {
                let vat_desc = format!("ALV — {}", self.display_title());
                let vat_line = if is_credit_note {
                    VoucherLineDraft::debit(vat_acc, rounded_vat).with_description(vat_desc)
                } else {
                    VoucherLineDraft::credit(vat_acc, rounded_vat).with_description(vat_desc)
                };
                lines.push(vat_line);
            }
        }

        if lines.len() < 2 {
            return Err(DomainError::InvalidInvoice(
                "Laskusta ei voi tehdä myyntitositetta, koska siinä ei ole kirjattavia rivejä."
                    .into(),
            ));
        }

        Ok(VoucherDraft {
            fiscal_year_id: self.fiscal_year_id.clone(),
            series_code: series_code.to_string(),
            entry_date: self.issue_date,
            description: rec_desc,
            reference: Some(self.reference_number.clone()),
            corrects_voucher_id: None,
            lines,
        })
    }

    /// The invoice lines without what the credit notes have credited. A credited amount is taken
    /// from the line it resembles most, but always at the same VAT rate.
    fn lines_left_to_credit(&self) -> Vec<InvoiceLineInput> {
        let mut left: Vec<Decimal> = self.lines.iter().map(|l| l.line_net).collect();
        let mut credited: Vec<(&InvoiceLine, Decimal)> = self
            .credit_notes
            .iter()
            .flat_map(|n| &n.lines)
            .map(|l| (l, l.line_net))
            .collect();
        // The credit note has a long text shortened.
        let is_same_text = |line: &str, credit: &str| {
            line == credit || shorten(line, MAX_INVOICE_LINE_CHARS) == credit
        };
        for pass in 0..3 {
            for (credit, amount) in &mut credited {
                for (line, left) in self.lines.iter().zip(&mut left) {
                    let same_posting = line.account_code == credit.account_code
                        && line.vat_code == credit.vat_code;
                    if line.vat_rate == credit.vat_rate
                        && (pass > 1 || same_posting)
                        && (pass > 0 || is_same_text(&line.description, &credit.description))
                    {
                        // A damaged file may have negative amounts.
                        let part = (*left).min(*amount).max(Decimal::ZERO);
                        *left -= part;
                        *amount -= part;
                    }
                }
            }
        }
        self.lines
            .iter()
            .zip(left)
            .filter(|(_, left)| self.credit_notes.is_empty() || !left.is_zero())
            .map(|(l, left)| {
                let (quantity, unit_price_net) = if left == l.line_net {
                    (l.quantity, l.unit_price_net)
                } else {
                    // Fewer pieces at the same price if that is exact, else one piece.
                    left.checked_div(l.unit_price_net)
                        .map(|q| q.round_dp(l.quantity.normalize().scale()))
                        .filter(|q| {
                            q.checked_mul(l.unit_price_net)
                                .is_some_and(|net| round_eur(net) == left)
                        })
                        .map_or((Decimal::ONE, left), |q| (q, l.unit_price_net))
                };
                InvoiceLineInput {
                    description: shorten(&l.description, MAX_INVOICE_LINE_CHARS),
                    quantity,
                    unit: shorten(&l.unit, MAX_INVOICE_UNIT_CHARS),
                    unit_price_net,
                    vat_code: l.vat_code.clone(),
                    vat_rate: l.vat_rate,
                    account_code: l.account_code.clone(),
                }
            })
            .collect()
    }

    /// What the invoice says about late payment interest.
    ///
    /// An empty rate in a draft means the statutory interest, and finalizing writes that down as
    /// [`STATUTORY_LATE_INTEREST`]. A finalized invoice without a rate is from a version before
    /// 0.17, which printed nothing, so nothing is said about it now either.
    pub fn late_interest(&self) -> Option<LateInterest<'_>> {
        let stored = self.late_interest_pct.as_deref().unwrap_or("").trim();
        let statutory = stored == STATUTORY_LATE_INTEREST
            || (stored.is_empty() && self.status == InvoiceStatus::Draft);
        if statutory {
            (self.kind == InvoiceKind::Invoice).then_some(LateInterest::Statutory)
        } else {
            let rate = stored.trim_end_matches('%').trim_end();
            (!rate.is_empty()).then_some(LateInterest::Rate(rate))
        }
    }

    /// Build a draft [`InvoiceInput`] for a credit note (*hyvityslasku*) of all that is left to
    /// credit of this invoice.
    pub fn build_credit_note_input(
        &self,
        issue_date: NaiveDate,
        notes: Option<String>,
    ) -> InvoiceInput {
        let default_note = format!(
            "Hyvitys laskulle #{} (alkuperäinen viite {}).",
            self.invoice_number,
            self.formatted_reference()
        );
        // Longer in an invoice of an earlier version, which must be possible to credit.
        let text = |t: &Option<String>| t.as_deref().map(|t| shorten(t, MAX_CONTACT_TEXT_CHARS));
        InvoiceInput {
            fiscal_year_id: self.fiscal_year_id.clone(),
            invoice_number: None,
            kind: InvoiceKind::CreditNote,
            language: self.language,
            credits_invoice_id: Some(self.id.clone()),
            contact_id: self.contact_id.clone(),
            buyer_name: shorten(&self.buyer_name, MAX_CONTACT_TEXT_CHARS),
            buyer_business_id: text(&self.buyer_business_id),
            buyer_vat_id: self.buyer_vat_id.clone(),
            buyer_address: text(&self.buyer_address),
            buyer_postal_code: text(&self.buyer_postal_code),
            buyer_city: text(&self.buyer_city),
            buyer_country: text(&self.buyer_country),
            buyer_email: text(&self.buyer_email),
            issue_date,
            due_date: issue_date,
            delivery_date: self.delivery_date,
            payment_terms_days: 0,
            late_interest_pct: None,
            our_reference: text(&self.our_reference),
            your_reference: text(&self.your_reference),
            reference_format: self.reference_format,
            reference_number: None,
            receivable_account_code: self.receivable_account_code.clone(),
            notes: Some(notes.unwrap_or(default_note)),
            lines: self.lines_left_to_credit(),
        }
    }

    /// What happens to a finalized invoice or credit note when its voucher draft has been deleted.
    pub fn unbooked_note(&self) -> String {
        let number = self.invoice_number;
        match self.kind {
            InvoiceKind::Invoice => format!(
                "invoice #{number} has no voucher now. Its sale is booked when the payment is recorded."
            ),
            InvoiceKind::CreditNote => format!(
                "credit note #{number} has no voucher now. It is booked only if a payment of its invoice is still recorded. Otherwise book it by hand."
            ),
        }
    }

    /// Returns `true` when this invoice already created an accrual sales voucher (committed or staged).
    pub fn is_accrual_booked(&self) -> bool {
        self.voucher_id.is_some() || self.staged_voucher_id.is_some()
    }

    /// This is a credit note whose voucher is in the ledger or waits as a draft. One whose voucher
    /// has been fully reversed is like one that was never booked.
    pub fn is_booked_credit(&self) -> bool {
        self.is_accrual_booked() && !self.is_voucher_reversed
    }

    /// A credit note of this invoice has been booked or waits as a voucher draft.
    pub fn has_booked_credit(&self) -> bool {
        self.credit_notes
            .iter()
            .any(|n| n.is_booked_credit() && n.total_gross > Decimal::ZERO)
    }

    /// What the postings of a payment depend on, besides the open amount: whether the sale and each
    /// credit note have been booked, and on what accounts partial payments of an unbooked sale are. If this changes, a payment voucher made earlier is wrong.
    pub fn payment_basis(&self) -> String {
        let sale = if self.is_accrual_booked() {
            "booked"
        } else {
            "unbooked"
        };
        let mut notes: Vec<String> = self
            .credit_notes
            .iter()
            .filter(|n| n.total_gross > Decimal::ZERO)
            .map(|n| format!(";{}={}", n.id, n.is_booked_credit()))
            .collect();
        notes.extend(
            self.partial_payments
                .iter()
                .map(|p| format!(";{}={}", p.voucher_id, !p.is_cancelled)),
        );
        for p in self.partial_payments.iter().filter(|p| !p.is_cancelled) {
            notes.extend(p.contra_lines.iter().map(|l| {
                let vat = l.vat_code.as_deref().unwrap_or_default();
                let (account, side, amount) = (&l.account_code, l.side.as_str(), l.amount);
                format!(";{} {account} {side} {amount} {vat}", p.voucher_id)
            }));
        }
        let in_force = self.payments.iter().filter(|p| !p.is_cancelled);
        notes.extend(in_force.map(|p| {
            let voucher = p.voucher_id.as_deref().unwrap_or_default();
            format!(";rest paid={voucher}")
        }));
        notes.sort_unstable();
        format!("{sale}:{}{}", self.receivable_account_code, notes.concat())
    }

    /// Whether one contra account and one VAT rate are enough to book the payment. If not, only
    /// [`Self::build_payment_voucher_draft`] gives the right postings.
    pub fn payment_fits_one_row(&self) -> bool {
        let mut notes = self
            .credit_notes
            .iter()
            .filter(|n| n.total_gross > Decimal::ZERO);
        if self.is_accrual_booked() {
            return notes.all(|n| {
                n.is_booked_credit() && n.receivable_account_code == self.receivable_account_code
            });
        }
        if self.has_booked_credit() || !self.partial_payments.is_empty() {
            return false;
        }
        let mut sales = self
            .lines
            .iter()
            .chain(notes.flat_map(|n| &n.lines))
            .filter(|l| l.line_net > Decimal::ZERO)
            .map(|l| (&l.account_code, l.vat_rate, &l.vat_code));
        let Some(first) = sales.next() else {
            return false;
        };
        sales.all(|s| s == first)
    }

    /// Refuse a payment to the account that the sale of a booked invoice was already booked to: the
    /// money is there, so the payment has nothing to book.
    pub fn check_payment_account(&self, bank_account: &str) -> Result<(), DomainError> {
        if self.is_accrual_booked() && self.receivable_account_code == bank_account {
            return Err(DomainError::InvalidInvoice(format!(
                "Laskun #{} myynti on jo kirjattu tilille {bank_account}, joten maksua ei voi kirjata samalle tilille. Mitään ei kirjattu. Merkitse lasku maksetuksi ilman maksutositetta.",
                self.invoice_number
            )));
        }
        Ok(())
    }

    /// Build a balanced double-entry bank settlement voucher (`PA`) recording the payment of
    /// `open_gross`, what is left of this invoice after its credit notes and partial payments.
    ///
    /// - **Accrual-booked invoice** (`voucher_id` or `staged_voucher_id` present). `bank_account` must not
    ///   be its `receivable_account_code`, see [`Self::check_payment_account`]:
    ///   Debits `bank_account` (`1910`) and credits `receivable_account_code` (`1701` *Myyntisaamiset*)
    ///   for `open_gross`, settling the receivable with zero double-counting of revenue or VAT.
    ///   Credit notes that are not booked are booked here: their revenue and VAT are debited, and
    ///   the receivable is credited with them too, so that nothing is left on it.
    /// - **Cash-basis (unbooked) invoice**:
    ///   Recognizes revenue and VAT on `paid_at` directly against `bank_account` (`Debit bank_account`,
    ///   `Credit revenue accounts` with VAT tags, `Credit VAT payable`). Credit notes that are not
    ///   booked either are deducted from revenue and VAT. A booked one has already done that against
    ///   its receivable account, which is cleared here. What partial payments have booked is deducted
    ///   too.
    pub fn build_payment_voucher_draft(
        &self,
        fiscal_year_id: &str,
        paid_at: NaiveDate,
        bank_account: &str,
        vat_codes: &HashMap<String, VatCode>,
        default_vat_payable_account: &str,
        series_code: &str,
    ) -> Result<VoucherDraft, DomainError> {
        if self.kind != InvoiceKind::Invoice {
            return Err(DomainError::InvalidInvoice(
                "Hyvityslaskulle ei voi kirjata maksua.".into(),
            ));
        }
        if self.open_gross <= Decimal::ZERO {
            return Err(DomainError::InvalidInvoice(
                "Laskulla ei ole avointa summaa, joten sille ei voi kirjata maksua.".into(),
            ));
        }

        let bank = bank_account.trim();
        if bank.is_empty() {
            return Err(DomainError::InvalidInvoice(
                "Pankkitilin tilinumero puuttuu.".into(),
            ));
        }

        self.check_payment_account(bank)?;
        let desc = shorten(
            &format!(
                "Maksusuoritus {} — {}",
                self.display_title(),
                self.buyer_name
            ),
            MAX_VOUCHER_DESCRIPTION_CHARS,
        );
        if self.is_accrual_booked() {
            let mut receivable = self.open_gross;
            let mut credited = Vec::new();
            // An earlier payment that is in force has already booked the credit notes before it.
            let in_force = self.payments.iter().filter(|p| !p.is_cancelled);
            let paid_until = in_force.filter_map(|p| p.booked_at).max();
            for note in &self.credit_notes {
                if paid_until.is_some_and(|paid| note.issued_at.is_none_or(|at| at <= paid)) {
                    continue;
                }
                let is_settled = note.is_booked_credit()
                    && note.receivable_account_code == self.receivable_account_code;
                if note.total_gross <= Decimal::ZERO || is_settled {
                    continue;
                }
                receivable = receivable
                    .checked_add(note.total_gross)
                    .ok_or(DomainError::ArithmeticOverflow)?;
                credited.extend(note.credit_lines(
                    vat_codes,
                    default_vat_payable_account,
                    series_code,
                )?);
            }
            let mut lines = vec![
                VoucherLineDraft::debit(bank, self.open_gross).with_description(desc.clone()),
                VoucherLineDraft::credit(&self.receivable_account_code, receivable)
                    .with_description(desc.clone()),
            ];
            lines.extend(credited);
            return Ok(VoucherDraft {
                fiscal_year_id: fiscal_year_id.to_string(),
                series_code: series_code.to_string(),
                entry_date: paid_at,
                description: desc,
                reference: Some(self.reference_number.clone()),
                corrects_voucher_id: None,
                lines,
            });
        }

        if self.is_rest_paid() {
            // The whole sale has been booked, less the partial payments that were cancelled later.
            // Those tell the accounts, if they are what is open.
            let parts = || self.partial_payments.iter().filter(|p| p.is_cancelled);
            let is_reduced = |p: &InvoicePartialPayment| !p.reduced_by.is_zero();
            let reopened: Vec<&InvoicePartialPayment> =
                if self.partial_payments.iter().any(is_reduced) {
                    // The accounts of the correction are not looked at.
                    Vec::new()
                } else if self.lost_parts()? == self.open_gross {
                    parts().collect()
                } else {
                    let same = || parts().filter(|p| p.amount == self.open_gross);
                    let accounts = |p: &InvoicePartialPayment| -> Vec<_> {
                        let lines = p.contra_lines.iter();
                        lines
                            .map(|l| (l.account_code.clone(), l.side, l.amount, l.vat_code.clone()))
                            .collect()
                    };
                    // Of several, it doesn't matter which one if they have the same postings.
                    let last = same().next_back();
                    let is_clear = last.is_some_and(|l| same().all(|p| accounts(p) == accounts(l)));
                    last.filter(|_| is_clear).into_iter().collect()
                };
            if reopened.is_empty() {
                return Err(DomainError::InvalidInvoice(
                    "Laskun osasuorituksia on peruttu tai korjattu, eikä avoinna olevan osan tilejä voi päätellä. Kirjaa maksu tositteella ja merkitse lasku sitten maksetuksi ilman tositetta."
                        .into(),
                ));
            }
            let mut lines =
                vec![VoucherLineDraft::debit(bank, self.open_gross).with_description(desc.clone())];
            lines.extend(reopened.iter().flat_map(|p| p.contra_lines.clone()));
            return Ok(VoucherDraft {
                fiscal_year_id: fiscal_year_id.to_string(),
                series_code: series_code.to_string(),
                entry_date: paid_at,
                description: desc,
                reference: Some(self.reference_number.clone()),
                corrects_voucher_id: None,
                lines,
            });
        }

        // Cash-basis: recognize sales + VAT directly against the bank account on payment date
        // An earlier version may have finalized an invoice with VAT but no VAT code. Its sales are
        // reported from this voucher, unless a credit note has already been booked without the code.
        let can_add_codes = !self.credit_notes.iter().any(|n| {
            n.is_booked_credit()
                && n.lines
                    .iter()
                    .any(|l| l.vat_code.is_none() && !l.line_vat.is_zero())
        });
        let with_codes = |inv: &Invoice| {
            let mut inv = inv.clone();
            if !can_add_codes {
                return inv;
            }
            for line in &mut inv.lines {
                // The code may be no longer in use since the invoice was made.
                let is_usable = |c: &String| vat_codes.get(c).is_none_or(|v| v.is_active);
                if line.vat_code.as_ref().is_some_and(is_usable) {
                    continue;
                }
                let code = vat_code_for_rate(
                    vat_codes.values(),
                    VatDirection::Sales,
                    line.vat_rate,
                    paid_at,
                );
                if let Ok(Some(code)) = code {
                    line.vat_code = Some(code.code.clone());
                }
            }
            inv
        };
        let mut cash_invoice = with_codes(self);
        cash_invoice.fiscal_year_id = fiscal_year_id.to_string();
        cash_invoice.issue_date = paid_at;
        cash_invoice.receivable_account_code = bank.to_string();
        let mut draft = cash_invoice.build_sales_voucher_draft(
            vat_codes,
            default_vat_payable_account,
            series_code,
        )?;
        // The first line debits the bank with the invoice total.
        draft.lines[0].amount = self.open_gross;
        for note in &self.credit_notes {
            if note.total_gross <= Decimal::ZERO {
                continue;
            }
            draft.lines.extend(with_codes(note).credit_lines(
                vat_codes,
                default_vat_payable_account,
                series_code,
            )?);
        }
        // The partial payments have booked their part of the sale, or put it on another account.
        for p in self.partial_payments.iter().filter(|p| !p.is_cancelled) {
            draft
                .lines
                .extend(p.contra_lines.iter().cloned().map(|mut l| {
                    l.side = match l.side {
                        Side::Debit => Side::Credit,
                        Side::Credit => Side::Debit,
                    };
                    l.vat_amount = l.vat_amount.map(|vat| -vat);
                    l
                }));
        }
        draft.description = desc;
        Ok(draft)
    }

    /// The debit lines that take this credit note into account in a payment of its invoice: the
    /// receivable account if it has been booked there, otherwise its revenue and VAT.
    fn credit_lines(
        &self,
        vat_codes: &HashMap<String, VatCode>,
        default_vat_payable_account: &str,
        series_code: &str,
    ) -> Result<Vec<VoucherLineDraft>, DomainError> {
        if self.is_booked_credit() {
            return Ok(vec![VoucherLineDraft::debit(
                &self.receivable_account_code,
                self.total_gross,
            )
            .with_description(self.display_title())]);
        }
        let mut credit =
            self.build_sales_voucher_draft(vat_codes, default_vat_payable_account, series_code)?;
        // The first line credits the receivable.
        Ok(credit.lines.split_off(1))
    }
}

// =============================================================================
// Phase 2: Open Receivables (Myyntireskontra) & Reference Matching
// =============================================================================

/// Extract canonical normalized lookup keys from a Finnish domestic or ISO 11649 `RF` reference.
///
/// Handles spaces, leading zero padding (e.g. 20-digit bank CSV/CAMT references like
/// `"00000000000001234561"`), and cross-matches domestic Finnish references with their `RF`
/// wrappers (e.g. `"1234561"` <-> `"RF341234561"`).
pub fn canonical_reference_keys(raw: &str) -> Vec<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty() {
        return Vec::new();
    }

    let mut keys = Vec::with_capacity(3);
    let mut push_unique = |k: String| {
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    };

    if cleaned.starts_with("RF") && cleaned.len() >= 5 {
        push_unique(cleaned.clone());
        if let (Some(check), Some(body)) = (cleaned.get(2..4), cleaned.get(4..)) {
            if check.bytes().all(|b| b.is_ascii_digit())
                && !body.is_empty()
                && body.bytes().all(|b| b.is_ascii_digit())
            {
                let trimmed = body.trim_start_matches('0');
                if trimmed.len() >= 4 {
                    push_unique(trimmed.to_string());
                } else if body.len() >= 4 {
                    push_unique(body.to_string());
                }
            }
        }
    } else if cleaned.bytes().all(|b| b.is_ascii_digit()) {
        let trimmed = cleaned.trim_start_matches('0');
        let canonical_digits = if trimmed.len() >= 4 {
            trimmed.to_string()
        } else {
            cleaned.clone()
        };
        push_unique(canonical_digits.clone());
        if validate_finnish_reference(&canonical_digits) {
            if let Ok(rf) = compute_rf_reference(&canonical_digits) {
                push_unique(rf);
            }
        }
    } else {
        push_unique(cleaned);
    }

    keys
}

/// Returns `true` when two reference strings refer to the same Finnish/RF payment reference
/// (ignoring spaces, 20-digit leading zero padding, and domestic vs. `RF` wrapping).
pub fn references_match(a: &str, b: &str) -> bool {
    let ka = canonical_reference_keys(a);
    if ka.is_empty() {
        return false;
    }
    let kb = canonical_reference_keys(b);
    ka.iter().any(|x| kb.contains(x))
}

/// Confidence level when matching an incoming bank transaction against an open sales invoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchConfidence {
    /// Reference number matches AND incoming EUR amount equals what is open on the invoice exactly.
    Exact,
    /// Reference number matches, but the incoming EUR amount differs (partial payment or overpayment).
    ReferenceAmountMismatch,
}

/// Result of matching an incoming bank payment reference against an open (`Issued`) sales invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoicePaymentMatch {
    pub invoice_id: String,
    pub invoice_number: i64,
    pub buyer_name: String,
    pub invoice_reference: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoice_total_gross: Decimal,
    /// What was open before the payment: the total less credit notes and partial payments.
    #[serde(with = "rust_decimal::serde::str")]
    pub invoice_open_gross: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub payment_amount: Decimal,
    /// The payment less [`Self::invoice_open_gross`].
    #[serde(with = "rust_decimal::serde::str")]
    pub amount_difference: Decimal,
    pub receivable_account_code: String,
    pub is_accrual_booked: bool,
    /// [`Invoice::payment_basis`] when the payment was matched.
    #[serde(default)]
    pub payment_basis: String,
    pub confidence: MatchConfidence,
}

/// Match an incoming bank credit reference & amount against open (`Issued`, non-credit-note) invoices.
pub fn match_reference_to_open_invoice(
    reference: &str,
    payment_amount: Decimal,
    invoices: &[Invoice],
) -> Option<InvoicePaymentMatch> {
    if reference.trim().is_empty() || payment_amount <= Decimal::ZERO {
        return None;
    }
    let pay_eur = round_eur(payment_amount);
    let mut partial_fallback: Option<InvoicePaymentMatch> = None;

    for inv in invoices {
        if inv.status != InvoiceStatus::Issued || inv.kind != InvoiceKind::Invoice {
            continue;
        }
        if !references_match(reference, &inv.reference_number) {
            continue;
        }
        let open_eur = round_eur(inv.open_gross);
        let diff = round_eur(pay_eur.saturating_sub(open_eur));
        let confidence = if diff.is_zero() {
            MatchConfidence::Exact
        } else {
            MatchConfidence::ReferenceAmountMismatch
        };
        let m = InvoicePaymentMatch {
            invoice_id: inv.id.clone(),
            invoice_number: inv.invoice_number,
            buyer_name: inv.buyer_name.clone(),
            invoice_reference: inv.reference_number.clone(),
            invoice_total_gross: round_eur(inv.total_gross),
            invoice_open_gross: open_eur,
            payment_amount: pay_eur,
            amount_difference: diff,
            receivable_account_code: inv.receivable_account_code.clone(),
            is_accrual_booked: inv.is_accrual_booked(),
            payment_basis: inv.payment_basis(),
            confidence,
        };
        if confidence == MatchConfidence::Exact {
            return Some(m);
        }
        if partial_fallback.is_none() {
            partial_fallback = Some(m);
        }
    }

    partial_fallback
}

/// Single open receivable (*avoin myyntisaaminen*) with overdue aging calculation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenReceivableItem {
    pub invoice_id: String,
    pub invoice_number: i64,
    pub buyer_name: String,
    pub issue_date: NaiveDate,
    pub due_date: NaiveDate,
    pub reference_number: String,
    pub formatted_reference: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross: Decimal,
    /// Credited by finalized credit notes.
    #[serde(with = "rust_decimal::serde::str")]
    pub credited_gross: Decimal,
    /// Partial payments in the ledger.
    #[serde(with = "rust_decimal::serde::str")]
    pub partially_paid_gross: Decimal,
    /// What is still owed. The totals and aging of the summary add up these.
    #[serde(with = "rust_decimal::serde::str")]
    pub open_gross: Decimal,
    pub days_overdue: i64,
    pub is_overdue: bool,
    pub is_accrual_booked: bool,
}

/// Standard Finnish accounts receivable aging buckets (*Myyntisaamisten ikäjakauma*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivablesAging {
    #[serde(with = "rust_decimal::serde::str")]
    pub not_due: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub overdue_1_30: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub overdue_31_60: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub overdue_61_plus: Decimal,
}

/// Accounts receivable ledger summary (*Myyntireskontra*) as of a given date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivablesSummary {
    pub as_of: NaiveDate,
    pub draft_count: usize,
    pub open_count: usize,
    pub overdue_count: usize,
    pub paid_count: usize,
    pub credited_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_open_gross: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_overdue_gross: Decimal,
    /// Totals of the paid invoices less their credit notes.
    #[serde(with = "rust_decimal::serde::str")]
    pub total_paid_gross: Decimal,
    pub aging: ReceivablesAging,
    pub open_items: Vec<OpenReceivableItem>,
    /// Open invoices of other fiscal years, which a summary limited to one year leaves out of
    /// everything above. Zero if nothing owed is missing.
    pub excluded_open_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_open_gross: Decimal,
}

/// Round to EUR cents and rescale to canonical 2 decimal places (`"376.50"`, `"0.00"`).
fn canon_eur(amount: Decimal) -> Decimal {
    let mut r = round_eur(amount);
    r.rescale(2);
    r
}

/// Compute exact `Decimal` open receivables & aging (*Myyntireskontra*) from a list of invoices.
///
/// `as_of` only decides what is overdue. Payments and credit notes finalized so far count whatever
/// their date is.
pub fn compute_receivables_summary(
    invoices: &[Invoice],
    as_of: NaiveDate,
) -> Result<ReceivablesSummary, DomainError> {
    let mut draft_count = 0usize;
    let mut open_count = 0usize;
    let mut overdue_count = 0usize;
    let mut paid_count = 0usize;
    let mut credited_count = 0usize;

    let mut total_open_gross = Decimal::ZERO;
    let mut total_overdue_gross = Decimal::ZERO;
    let mut total_paid_gross = Decimal::ZERO;

    let mut not_due = Decimal::ZERO;
    let mut overdue_1_30 = Decimal::ZERO;
    let mut overdue_31_60 = Decimal::ZERO;
    let mut overdue_61_plus = Decimal::ZERO;
    let mut open_items = Vec::new();

    for inv in invoices {
        if inv.kind != InvoiceKind::Invoice {
            continue;
        }
        match inv.status {
            InvoiceStatus::Draft => draft_count += 1,
            InvoiceStatus::Paid => {
                paid_count += 1;
                total_paid_gross = total_paid_gross
                    .checked_add(
                        inv.total_gross
                            .saturating_sub(inv.credited_gross)
                            .max(Decimal::ZERO),
                    )
                    .ok_or(DomainError::ArithmeticOverflow)?;
            }
            InvoiceStatus::Credited => credited_count += 1,
            InvoiceStatus::Issued => {
                open_count += 1;
                total_open_gross = total_open_gross
                    .checked_add(inv.open_gross)
                    .ok_or(DomainError::ArithmeticOverflow)?;
                let days_overdue = (as_of - inv.due_date).num_days().max(0);
                let is_overdue = days_overdue > 0;
                if is_overdue {
                    overdue_count += 1;
                    total_overdue_gross = total_overdue_gross
                        .checked_add(inv.open_gross)
                        .ok_or(DomainError::ArithmeticOverflow)?;
                    if days_overdue <= 30 {
                        overdue_1_30 = overdue_1_30
                            .checked_add(inv.open_gross)
                            .ok_or(DomainError::ArithmeticOverflow)?;
                    } else if days_overdue <= 60 {
                        overdue_31_60 = overdue_31_60
                            .checked_add(inv.open_gross)
                            .ok_or(DomainError::ArithmeticOverflow)?;
                    } else {
                        overdue_61_plus = overdue_61_plus
                            .checked_add(inv.open_gross)
                            .ok_or(DomainError::ArithmeticOverflow)?;
                    }
                } else {
                    not_due = not_due
                        .checked_add(inv.open_gross)
                        .ok_or(DomainError::ArithmeticOverflow)?;
                }
                open_items.push(OpenReceivableItem {
                    invoice_id: inv.id.clone(),
                    invoice_number: inv.invoice_number,
                    buyer_name: inv.buyer_name.clone(),
                    issue_date: inv.issue_date,
                    due_date: inv.due_date,
                    reference_number: inv.reference_number.clone(),
                    formatted_reference: inv.formatted_reference(),
                    total_gross: canon_eur(inv.total_gross),
                    credited_gross: canon_eur(inv.credited_gross),
                    partially_paid_gross: canon_eur(inv.partially_paid_gross),
                    open_gross: canon_eur(inv.open_gross),
                    days_overdue,
                    is_overdue,
                    is_accrual_booked: inv.is_accrual_booked(),
                });
            }
        }
    }

    // Oldest due date first (most urgent overdue receivables at the top)
    open_items.sort_by_key(|item| (item.due_date, item.invoice_number));

    Ok(ReceivablesSummary {
        as_of,
        draft_count,
        open_count,
        overdue_count,
        paid_count,
        credited_count,
        total_open_gross: canon_eur(total_open_gross),
        total_overdue_gross: canon_eur(total_overdue_gross),
        total_paid_gross: canon_eur(total_paid_gross),
        aging: ReceivablesAging {
            not_due: canon_eur(not_due),
            overdue_1_30: canon_eur(overdue_1_30),
            overdue_31_60: canon_eur(overdue_31_60),
            overdue_61_plus: canon_eur(overdue_61_plus),
        },
        open_items,
        excluded_open_count: 0,
        excluded_open_gross: canon_eur(Decimal::ZERO),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn finnish_reference_number_generation_validation_and_formatting() {
        // Known Finnish 7-3-1 test vectors
        assert_eq!(compute_finnish_reference("123").unwrap(), "1232");
        assert_eq!(compute_finnish_reference("1000").unwrap(), "10003");
        assert_eq!(compute_finnish_reference("123456").unwrap(), "1234561");
        assert_eq!(compute_finnish_reference("1001").unwrap(), "10016");

        assert!(validate_finnish_reference("1232"));
        assert!(validate_finnish_reference("12 34561"));
        assert!(!validate_finnish_reference("1233")); // bad check digit
        assert!(!validate_finnish_reference("0000")); // all zeros
        assert!(!validate_finnish_reference("123")); // too short (< 4)

        assert_eq!(format_finnish_reference("1234561"), "12 34561");
        assert_eq!(format_finnish_reference("10003"), "10003");
        assert_eq!(format_finnish_reference("12345678901"), "1 23456 78901");
    }

    #[test]
    fn iso_11649_rf_reference_generation_and_validation() {
        // Official ISO 11649 example
        assert_eq!(
            compute_rf_reference("539007547034").unwrap(),
            "RF18539007547034"
        );
        assert!(validate_rf_reference("RF18 5390 0754 7034"));
        assert!(!validate_rf_reference("RF19 5390 0754 7034"));
        assert_eq!(
            format_rf_reference("RF18539007547034"),
            "RF18 5390 0754 7034"
        );

        // Finnish base -> domestic ref -> RF ref
        let rf = finnish_to_rf_reference("123456").unwrap();
        assert!(rf.ends_with("1234561"));
        assert!(validate_rf_reference(&rf));
    }

    #[test]
    fn finnish_iban_and_vat_id_validation() {
        // Official Finance Finland (FKL) example IBANs
        assert_eq!(
            normalize_finnish_iban("FI21 1234 5600 0007 85").unwrap(),
            "FI2112345600000785"
        );
        assert!(validate_finnish_iban("FI49 5000 9420 0287 30"));
        assert!(!validate_finnish_iban("FI22 1234 5600 0007 85")); // bad checksum
        assert!(!validate_finnish_iban("DE89 3704 0044 0532 0130 00")); // not FI

        assert_eq!(format_iban("FI2112345600000785"), "FI21 1234 5600 0007 85");
        assert_eq!(derive_fi_vat_id("1234567-1").as_deref(), Some("FI12345671"));
    }

    #[test]
    fn finnish_virtual_barcode_v4_and_v5_exact_54_digits() {
        // Version 4 (domestic Finnish reference)
        let due = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();
        let v4 = build_virtual_barcode_v4(
            "FI21 1234 5600 0007 85",
            dec("1255.50"),
            "12 34561",
            Some(due),
        )
        .unwrap();
        assert_eq!(v4.len(), 54);
        assert_eq!(v4, "421123456000007850012555000000000000000001234561260630");

        // Version 5 (ISO 11649 RF numeric reference)
        let v5 = build_virtual_barcode_v5(
            "FI21 1234 5600 0007 85",
            dec("482.00"),
            "RF18 5390 0754 7034",
            Some(due),
        )
        .unwrap();
        assert_eq!(v5.len(), 54);
        assert_eq!(v5, "521123456000007850004820018000000000539007547034260630");

        // Unified dispatcher detects v4 vs v5 automatically
        assert_eq!(
            build_virtual_barcode("FI2112345600000785", dec("1255.50"), "1234561", Some(due))
                .unwrap(),
            v4
        );
        assert_eq!(
            build_virtual_barcode(
                "FI2112345600000785",
                dec("482.00"),
                "RF18539007547034",
                Some(due)
            )
            .unwrap(),
            v5
        );
    }

    #[test]
    fn code128_table_satisfies_iso15417_invariants_and_encodes_54_digits() {
        // Verify every single one of the 106 patterns is unique, sums to 11, and has even bar parity
        let mut seen = HashSet::new();
        for (sym, pat) in CODE128_PATTERNS.iter().enumerate() {
            assert!(
                seen.insert(*pat),
                "duplicate Code 128 pattern at symbol {sym}"
            );
            let widths: Vec<u32> = pat.iter().map(|b| u32::from(b - b'0')).collect();
            assert!(
                widths.iter().all(|&w| (1..=4).contains(&w)),
                "invalid width in symbol {sym}"
            );
            assert_eq!(widths.iter().sum::<u32>(), 11, "sum != 11 in symbol {sym}");
            let bar_sum = widths[0] + widths[2] + widths[4];
            assert_eq!(bar_sum % 2, 0, "odd bar parity in symbol {sym}");
        }
        let stop_sum: u32 = CODE128_STOP_PATTERN
            .iter()
            .map(|b| u32::from(b - b'0'))
            .sum();
        assert_eq!(stop_sum, 13);

        // Encode a 54-digit Finnish virtual barcode:
        // 10 (left quiet) + 11 (Start C) + 27*11 (data) + 11 (check) + 13 (Stop) + 10 (right quiet) = 352 modules
        let bc = encode_code128c("421123456000007850012555000000000000000001234561260630").unwrap();
        assert_eq!(bc.total_modules, 352);
        // 1 Start + 27 Data + 1 Check = 29 symbols * 3 bars + 4 bars in Stop = 91 bars
        assert_eq!(bc.bars.len(), 91);
        let svg = bc.to_svg(60);
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("viewBox=\"0 0 352 60\""));
        assert!(svg.ends_with("</svg>"));
    }

    #[test]
    fn invoice_line_calculations_and_sales_voucher_zero_sum() {
        let line1 = InvoiceLineInput {
            description: "Konsultointi".into(),
            quantity: dec("10"),
            unit: "h".into(),
            unit_price_net: dec("100.00"),
            vat_code: Some("ALV255".into()),
            vat_rate: dec("25.5"),
            account_code: "3000".into(),
        };
        let (net, vat, gross) = line1.compute_amounts().unwrap();
        assert_eq!(net, dec("1000.00"));
        assert_eq!(vat, dec("255.00"));
        assert_eq!(gross, dec("1255.00"));

        let inv = Invoice {
            id: "inv-1".into(),
            fiscal_year_id: "fy-2026".into(),
            invoice_number: 1001,
            status: InvoiceStatus::Issued,
            kind: InvoiceKind::Invoice,
            language: InvoiceLanguage::Fi,
            credits_invoice_id: None,
            contact_id: None,
            buyer_name: "Asiakas Oy".into(),
            buyer_business_id: Some("2345678-0".into()),
            buyer_vat_id: None,
            buyer_address: Some("Esimerkkikatu 1".into()),
            buyer_postal_code: Some("00100".into()),
            buyer_city: Some("Helsinki".into()),
            buyer_country: Some("Suomi".into()),
            buyer_email: None,
            issue_date: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            due_date: NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
            delivery_date: None,
            payment_terms_days: 14,
            late_interest_pct: Some("11.5".into()),
            our_reference: None,
            your_reference: None,
            reference_format: ReferenceFormat::Finnish,
            reference_number: "10016".into(),
            virtual_barcode: None,
            receivable_account_code: "1701".into(),
            notes: None,
            voucher_id: None,
            staged_voucher_id: None,
            receipt_id: None,
            payment_voucher_id: None,
            subtotal_net: net,
            total_vat: vat,
            total_gross: gross,
            credited_gross: Decimal::ZERO,
            partial_payments: Vec::new(),
            partially_paid_gross: Decimal::ZERO,
            is_paid_twice: false,
            open_gross: gross,
            credit_notes: Vec::new(),
            is_voucher_reversed: false,
            payments: Vec::new(),
            issued_at: Some(Utc::now()),
            paid_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            lines: vec![InvoiceLine {
                id: "il-1".into(),
                line_no: 1,
                description: line1.description,
                quantity: line1.quantity,
                unit: line1.unit,
                unit_price_net: line1.unit_price_net,
                vat_code: line1.vat_code,
                vat_rate: line1.vat_rate,
                account_code: line1.account_code,
                line_net: net,
                line_vat: vat,
                line_gross: gross,
                reverse_charge: false,
                vat_reason: None,
            }],
        };

        let mut vat_codes = HashMap::new();
        vat_codes.insert(
            "ALV255".into(),
            VatCode {
                code: "ALV255".into(),
                description: "Kotimaan myynti 25,5 %".into(),
                rate: dec("25.5"),
                direction: crate::VatDirection::Sales,
                vat_account_code: Some("2939".into()),
                is_active: true,
            },
        );

        let voucher = inv
            .build_sales_voucher_draft(&vat_codes, "2939", "MY")
            .unwrap();
        assert_eq!(voucher.lines.len(), 3);
        let debit: Decimal = voucher
            .lines
            .iter()
            .filter(|l| l.side == crate::Side::Debit)
            .map(|l| l.amount)
            .sum();
        let credit: Decimal = voucher
            .lines
            .iter()
            .filter(|l| l.side == crate::Side::Credit)
            .map(|l| l.amount)
            .sum();
        assert_eq!(debit, dec("1255.00"));
        assert_eq!(credit, dec("1255.00"));
    }

    #[test]
    fn reference_matching_handles_zero_padding_spaces_and_rf_cross_match() {
        assert!(references_match("12 34561", "00000000000001234561"));
        assert!(references_match("1234561", "RF34 1234 561"));
        assert!(references_match("RF341234561", "00000000000001234561"));
        assert!(!references_match("1234561", "10016"));
    }

    #[test]
    fn receivables_aging_and_payment_settlement_vouchers_work_for_accrual_and_cash_basis() {
        let mut vat_codes = HashMap::new();
        vat_codes.insert(
            "ALV255".into(),
            VatCode {
                code: "ALV255".into(),
                description: "Kotimaan myynti 25,5 %".into(),
                rate: dec("25.5"),
                direction: crate::VatDirection::Sales,
                vat_account_code: Some("2939".into()),
                is_active: true,
            },
        );

        let make_inv = |id: &str,
                        num: i64,
                        ref_no: &str,
                        due: (i32, u32, u32),
                        net: &str,
                        vat: &str,
                        gross: &str,
                        status: InvoiceStatus,
                        booked: bool| {
            Invoice {
                id: id.into(),
                fiscal_year_id: "fy-2026".into(),
                invoice_number: num,
                status,
                kind: InvoiceKind::Invoice,
                language: InvoiceLanguage::Fi,
                credits_invoice_id: None,
                contact_id: None,
                buyer_name: format!("Asiakas {num}"),
                buyer_business_id: None,
                buyer_vat_id: None,
                buyer_address: None,
                buyer_postal_code: None,
                buyer_city: None,
                buyer_country: None,
                buyer_email: None,
                issue_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                due_date: NaiveDate::from_ymd_opt(due.0, due.1, due.2).unwrap(),
                delivery_date: None,
                payment_terms_days: 14,
                late_interest_pct: None,
                our_reference: None,
                your_reference: None,
                reference_format: ReferenceFormat::Finnish,
                reference_number: ref_no.into(),
                virtual_barcode: None,
                receivable_account_code: "1701".into(),
                notes: None,
                voucher_id: if booked { Some("v-sale".into()) } else { None },
                staged_voucher_id: None,
                receipt_id: None,
                payment_voucher_id: None,
                subtotal_net: dec(net),
                total_vat: dec(vat),
                total_gross: dec(gross),
                credited_gross: Decimal::ZERO,
                partial_payments: Vec::new(),
                partially_paid_gross: Decimal::ZERO,
                is_paid_twice: false,
                open_gross: dec(gross),
                credit_notes: Vec::new(),
                is_voucher_reversed: false,
                payments: Vec::new(),
                issued_at: Some(Utc::now()),
                paid_at: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                lines: vec![InvoiceLine {
                    id: format!("il-{num}"),
                    line_no: 1,
                    description: "Palvelu".into(),
                    quantity: dec("1"),
                    unit: "kpl".into(),
                    unit_price_net: dec(net),
                    vat_code: Some("ALV255".into()),
                    vat_rate: dec("25.5"),
                    account_code: "3000".into(),
                    line_net: dec(net),
                    line_vat: dec(vat),
                    line_gross: dec(gross),
                    reverse_charge: false,
                    vat_reason: None,
                }],
            }
        };

        let inv_not_due = make_inv(
            "inv-1",
            1001,
            "10016",
            (2026, 6, 15),
            "100.00",
            "25.50",
            "125.50",
            InvoiceStatus::Issued,
            true,
        );
        let inv_overdue_15 = make_inv(
            "inv-2",
            1002,
            "10029",
            (2026, 5, 16),
            "200.00",
            "51.00",
            "251.00",
            InvoiceStatus::Issued,
            false,
        );
        let inv_overdue_70 = make_inv(
            "inv-3",
            1003,
            "10032",
            (2026, 3, 20),
            "400.00",
            "102.00",
            "502.00",
            InvoiceStatus::Issued,
            true,
        );
        let inv_paid = make_inv(
            "inv-4",
            1004,
            "10045",
            (2026, 4, 10),
            "100.00",
            "25.50",
            "125.50",
            InvoiceStatus::Paid,
            true,
        );

        let all = vec![
            inv_not_due.clone(),
            inv_overdue_15.clone(),
            inv_overdue_70,
            inv_paid,
        ];
        let as_of = NaiveDate::from_ymd_opt(2026, 5, 31).unwrap();
        let summary = compute_receivables_summary(&all, as_of).unwrap();

        assert_eq!(summary.open_count, 3);
        assert_eq!(summary.overdue_count, 2);
        assert_eq!(summary.paid_count, 1);
        assert_eq!(summary.total_open_gross, dec("878.50"));
        assert_eq!(summary.total_overdue_gross, dec("753.00"));
        assert_eq!(summary.aging.not_due, dec("125.50"));
        assert_eq!(summary.aging.overdue_1_30, dec("251.00"));
        assert_eq!(summary.aging.overdue_61_plus, dec("502.00"));
        // Most overdue first
        assert_eq!(summary.open_items[0].invoice_number, 1003);

        // Reference matching (zero-padded exact & partial mismatch)
        let exact = match_reference_to_open_invoice("00000000000000010016", dec("125.50"), &all)
            .expect("exact match");
        assert_eq!(exact.confidence, MatchConfidence::Exact);
        assert_eq!(exact.invoice_number, 1001);

        let partial =
            match_reference_to_open_invoice("10016", dec("100.00"), &all).expect("partial match");
        assert_eq!(partial.confidence, MatchConfidence::ReferenceAmountMismatch);
        assert_eq!(partial.amount_difference, dec("-25.50"));

        // Accrual payment voucher: Debit 1910 / Credit 1701 (2 lines, no VAT double-booking)
        let accrual_pay = inv_not_due
            .build_payment_voucher_draft("fy-2026", as_of, "1910", &vat_codes, "2939", "PA")
            .unwrap();
        assert_eq!(accrual_pay.lines.len(), 2);
        assert_eq!(accrual_pay.lines[0].account_code, "1910");
        assert_eq!(accrual_pay.lines[1].account_code, "1701");

        // Cash-basis payment voucher: Debit 1910 / Credit 3000 (with ALV255) + Credit 2939
        let cash_pay = inv_overdue_15
            .build_payment_voucher_draft("fy-2026", as_of, "1910", &vat_codes, "2939", "PA")
            .unwrap();
        assert_eq!(cash_pay.lines.len(), 3);
        assert_eq!(cash_pay.lines[0].account_code, "1910");
        assert_eq!(cash_pay.lines[1].account_code, "3000");
        assert_eq!(cash_pay.lines[2].account_code, "2939");
    }

    #[test]
    fn builds_epc_sepa_qr_payload_converting_finnish_ref_to_rf() {
        let payload = build_epc_sepa_qr_payload(
            "Koodipaja Oy",
            "FI21 1234 5600 0007 85",
            Some("NDEAFIHH"),
            dec("125.5"),
            Some("1234561"),
            None,
        )
        .expect("valid EPC QR");
        let lines: Vec<&str> = payload.split('\n').collect();
        assert_eq!(lines[0], "BCD");
        assert_eq!(lines[1], "002");
        assert_eq!(lines[2], "1");
        assert_eq!(lines[3], "SCT");
        assert_eq!(lines[4], "NDEAFIHH");
        assert_eq!(lines[5], "Koodipaja Oy");
        assert_eq!(lines[6], "FI2112345600000785");
        assert_eq!(lines[7], "EUR125.50");
        assert_eq!(lines[8], "");
        // 1234561 (already has Finnish check digit 1) -> compute_rf_reference("1234561")
        assert_eq!(lines[9], compute_rf_reference("1234561").unwrap());
        assert!(lines[9].ends_with("1234561"));
        assert!(references_match("1234561", lines[9]));
        assert_eq!(lines.len(), 10);

        // Also supports direct RF reference and omitted BIC
        let rf_payload = build_epc_sepa_qr_payload(
            "Koodipaja Oy",
            "FI2112345600000785",
            None,
            dec("50.00"),
            Some("RF18 5390 0754 7034"),
            None,
        )
        .unwrap();
        assert!(rf_payload.contains("\nEUR50.00\n\nRF18539007547034"));

        // Rejects negative amounts
        assert!(build_epc_sepa_qr_payload(
            "Koodipaja Oy",
            "FI2112345600000785",
            None,
            dec("-10.00"),
            Some("1234561"),
            None,
        )
        .is_err());
    }

    #[test]
    fn detects_finnish_bank_names_and_parses_invoice_languages() {
        // Aktia via BIC and via IBAN 405x
        assert_eq!(
            detect_finnish_bank_name(Some("FI08 4055 0011 5443 80"), Some("HELSFIHH")),
            Some("Aktia Bank")
        );
        assert_eq!(
            detect_finnish_bank_name(Some("FI08 4055 0011 5443 80"), None),
            Some("Aktia Bank")
        );
        assert_eq!(
            detect_finnish_bank_name(Some("FI21 1234 5600 0007 85"), None),
            Some("Nordea")
        );
        assert_eq!(
            detect_finnish_bank_name(Some("FI42 5000 1510 0000 23"), None),
            Some("OP")
        );
        assert_eq!(
            detect_finnish_bank_name(Some("FI49 8000 1300 0000 01"), None),
            Some("Danske Bank")
        );
        assert_eq!(
            detect_finnish_bank_name(None, Some("SBANFIHH")),
            Some("S-Pankki")
        );
        assert_eq!(
            detect_finnish_bank_name(None, Some("AABAFI22")),
            Some("Ålandsbanken")
        );
        // Explicit override wins over auto-detection
        assert_eq!(
            resolve_bank_name(
                Some("Aktia Bank Abp"),
                Some("FI08 4055 0011 5443 80"),
                Some("HELSFIHH")
            )
            .as_deref(),
            Some("Aktia Bank Abp")
        );
        // Blank override falls back to auto-detection
        assert_eq!(
            resolve_bank_name(Some("   "), Some("FI08 4055 0011 5443 80"), None).as_deref(),
            Some("Aktia Bank")
        );

        assert_eq!(InvoiceLanguage::parse("fi"), Some(InvoiceLanguage::Fi));
        assert_eq!(InvoiceLanguage::parse("English"), Some(InvoiceLanguage::En));
        assert_eq!(InvoiceLanguage::parse("svenska"), Some(InvoiceLanguage::Sv));
        assert_eq!(InvoiceLanguage::parse("de"), None);
    }

    #[test]
    fn handles_non_ascii_bank_detection_and_reference_keys_without_panicking() {
        assert_eq!(
            detect_finnish_bank_name(Some("FI21äöå"), Some("ÄÖÅFIHH")),
            None
        );
        assert_eq!(detect_finnish_bank_name(Some("FI2ä"), None), None);
        assert!(
            canonical_reference_keys("RF1ä").is_empty()
                || canonical_reference_keys("RF1ä").len() == 1
        );
        assert!(!canonical_reference_keys("RFä1234").is_empty());
        assert!(!canonical_reference_keys("RF18ä").is_empty());
    }

    #[test]
    fn epc_qr_rejects_bad_bic_length_and_sanitizes_control_and_unicode_line_separators() {
        // 9-char BIC is neither 8 nor 11 and must be rejected.
        assert!(build_epc_sepa_qr_payload(
            "Koodipaja Oy",
            "FI2112345600000785",
            Some("NDEAFIHHX"),
            dec("10.00"),
            Some("1234561"),
            None,
        )
        .is_err());
        assert!(build_epc_sepa_qr_payload(
            "Koodipaja Oy",
            "FI2112345600000785",
            Some("NDEAFIH"),
            dec("10.00"),
            Some("1234561"),
            None,
        )
        .is_err());

        // Control chars and Unicode line separators (NEL/LS/PS) cannot forge extra QR lines.
        let payload = build_epc_sepa_qr_payload(
            "Koodipaja\u{0085}Oy\u{2028}EVIL\u{2029}\x07",
            "FI2112345600000785",
            Some("NDEAFIHH"),
            dec("10.00"),
            None,
            Some("Maksu\u{2028}rivi2\r\nEUR0.01"),
        )
        .expect("sanitized EPC QR");
        let lines: Vec<&str> = payload.split('\n').collect();
        assert_eq!(lines.len(), 11);
        assert!(!lines[5].contains('\u{0085}'));
        assert!(!lines[5].contains('\u{2028}'));
        assert!(!lines[5].contains('\u{2029}'));
        assert!(!lines[5].contains('\x07'));
        assert!(!lines[10].contains('\u{2028}'));
    }

    #[test]
    fn code128c_rejects_excessive_digit_lengths_and_escapes_svg_attributes() {
        let too_long = "12".repeat(65); // 130 digits > MAX_CODE128C_DIGITS (128)
        assert!(encode_code128c(&too_long).is_err());

        let valid = encode_code128c("123456").unwrap();
        let svg = valid.to_svg(40);
        assert!(svg.contains("aria-label=\"Virtuaaliviivakoodi 123456\""));
        assert!(svg.starts_with("<svg "));

        let tampered = Code128Barcode {
            data: "12\"><script>&".into(),
            ..valid
        };
        let escaped_svg = tampered.to_svg(40);
        assert!(escaped_svg
            .contains("aria-label=\"Virtuaaliviivakoodi 12&quot;&gt;&lt;script&gt;&amp;\""));
        assert!(!escaped_svg.contains("<script>"));
    }

    #[test]
    fn invoice_line_and_summary_enforce_eur_bounds_without_overflow_panics() {
        let huge_line = InvoiceLineInput {
            description: "Huge".into(),
            quantity: dec("1000000000"),
            unit: "kpl".into(),
            unit_price_net: dec("1000000"),
            vat_code: Some("ALV255".into()),
            vat_rate: dec("25.5"),
            account_code: "3000".into(),
        };
        assert!(huge_line.compute_amounts().is_err());

        let today = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let extreme_inv = Invoice {
            id: "inv-extreme".into(),
            fiscal_year_id: "fy-1".into(),
            invoice_number: 1,
            status: InvoiceStatus::Issued,
            kind: InvoiceKind::Invoice,
            language: InvoiceLanguage::Fi,
            credits_invoice_id: None,
            contact_id: None,
            buyer_name: "Test".into(),
            buyer_business_id: None,
            buyer_vat_id: None,
            buyer_address: None,
            buyer_postal_code: None,
            buyer_city: None,
            buyer_country: None,
            buyer_email: None,
            issue_date: today,
            due_date: today,
            delivery_date: None,
            payment_terms_days: 14,
            late_interest_pct: None,
            our_reference: None,
            your_reference: None,
            reference_format: ReferenceFormat::Finnish,
            reference_number: "10016".into(),
            virtual_barcode: None,
            receivable_account_code: "1701".into(),
            notes: None,
            voucher_id: None,
            staged_voucher_id: None,
            receipt_id: None,
            payment_voucher_id: None,
            subtotal_net: Decimal::MAX,
            total_vat: Decimal::ZERO,
            total_gross: Decimal::MAX,
            credited_gross: Decimal::ZERO,
            partial_payments: Vec::new(),
            partially_paid_gross: Decimal::ZERO,
            is_paid_twice: false,
            open_gross: Decimal::MAX,
            credit_notes: Vec::new(),
            is_voucher_reversed: false,
            payments: Vec::new(),
            issued_at: None,
            paid_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            lines: vec![
                InvoiceLine {
                    id: "l1".into(),
                    line_no: 1,
                    description: "A".into(),
                    quantity: Decimal::ONE,
                    unit: "kpl".into(),
                    unit_price_net: Decimal::MAX,
                    vat_code: Some("ALV255".into()),
                    vat_rate: dec("25.5"),
                    account_code: "3000".into(),
                    line_net: Decimal::MAX,
                    line_vat: Decimal::MAX,
                    line_gross: Decimal::MAX,
                    reverse_charge: false,
                    vat_reason: None,
                },
                InvoiceLine {
                    id: "l2".into(),
                    line_no: 2,
                    description: "B".into(),
                    quantity: Decimal::ONE,
                    unit: "kpl".into(),
                    unit_price_net: Decimal::MAX,
                    vat_code: Some("ALV255".into()),
                    vat_rate: dec("25.5"),
                    account_code: "3000".into(),
                    line_net: Decimal::MAX,
                    line_vat: Decimal::MAX,
                    line_gross: Decimal::MAX,
                    reverse_charge: false,
                    vat_reason: None,
                },
            ],
        };
        assert!(matches!(
            extreme_inv.vat_breakdown(),
            Err(DomainError::ArithmeticOverflow)
        ));
        assert!(matches!(
            compute_receivables_summary(&[extreme_inv.clone(), extreme_inv.clone()], today),
            Err(DomainError::ArithmeticOverflow)
        ));
        assert!(matches!(
            extreme_inv.build_sales_voucher_draft(&HashMap::new(), "2939", "MY"),
            Err(DomainError::ArithmeticOverflow)
        ));

        // Damaged credit notes give an error or a draft, never a panic.
        for (net, vat) in [
            (Decimal::MIN, Decimal::MAX),
            (Decimal::MAX, Decimal::MIN),
            (dec("-1.00"), dec("1.00")),
        ] {
            let mut invoice = extreme_inv.clone();
            invoice.lines.truncate(1);
            let mut note = invoice.clone();
            note.kind = InvoiceKind::CreditNote;
            note.credits_invoice_id = Some(invoice.id.clone());
            note.lines[0].line_net = net;
            note.lines[0].line_vat = vat;
            note.subtotal_net = net;
            for amount in [Decimal::MAX, Decimal::MIN, dec("5.00")] {
                invoice.lines[0].line_net = amount;
                invoice.lines[0].line_vat = amount;
                let _ = invoice.derive_status(vec![note.clone()]);
                let _ = invoice.build_credit_note_input(today, None);
                if let Ok(credits) = InvoiceCredits::new(&invoice, &[]) {
                    let _ = credits.fit(&mut note.clone());
                }
            }
        }

        // Valid per-invoice amounts whose aggregate exceeds MAX_EUR_AMOUNT still sum accurately.
        let mut large_valid = extreme_inv;
        large_valid.subtotal_net = dec("900000000000.00");
        large_valid.total_gross = dec("900000000000.00");
        large_valid.open_gross = large_valid.total_gross;
        let sum = compute_receivables_summary(&[large_valid.clone(), large_valid], today).unwrap();
        assert_eq!(sum.total_open_gross, dec("1800000000000.00"));
    }

    #[test]
    fn business_id_format_and_check_digit() {
        for (raw, expected) in [
            ("1234567-1", "1234567-1"),
            (" 1234567 - 1 ", "1234567-1"),
            ("12345671", "1234567-1"),
            // Remainder 0.
            ("2345678-0", "2345678-0"),
            // Written without the leading zero.
            ("123456-2", "0123456-2"),
            ("0123456-2", "0123456-2"),
        ] {
            assert_eq!(normalize_business_id(raw).unwrap(), expected, "{raw}");
        }
        // The remainder of 1111111 is 1, so it has no check digit.
        for raw in [
            "1234567-8",
            "2345678-9",
            "12345678",
            "1111111-1",
            "1111111-0",
        ] {
            assert_eq!(
                normalize_business_id(raw),
                Err(DomainError::BusinessIdCheckDigit(raw.into()))
            );
        }
        let long = "1".repeat(10_000);
        for raw in [
            "",
            "-",
            "foo",
            "1234567",
            "1234567-",
            "1234567--",
            "-1234567",
            "12345-6",
            "1234567-11",
            "12345678-1",
            "123-4567-1",
            "FI12345671",
            "１234567-1",
            "€",
            &long,
        ] {
            assert!(
                matches!(
                    normalize_business_id(raw),
                    Err(DomainError::InvalidBusinessId(_))
                ),
                "{raw}"
            );
        }
    }

    #[test]
    fn bic_format() {
        for (raw, expected) in [
            ("ndeafihh", "NDEAFIHH"),
            ("NDEA FI HH XXX", "NDEAFIHHXXX"),
            ("OKOYFIHH", "OKOYFIHH"),
            ("NCBVXKPR", "NCBVXKPR"),
        ] {
            assert_eq!(normalize_bic(raw).unwrap(), expected);
        }
        for raw in [
            "",
            "??",
            "NDEAFIH",
            "NDEAFIHHX",
            "NDEAZZHH",
            "NDEA12HH",
            "NDEAFIH-",
            "NDEAFIÄÄ",
            "€€€",
        ] {
            assert!(
                matches!(normalize_bic(raw), Err(DomainError::InvalidBic(_))),
                "{raw}"
            );
        }
    }

    #[test]
    fn only_finnish_buyers_need_a_finnish_business_id() {
        for (country, vat_id, finnish) in [
            (Some("FI"), None, true),
            (Some("suomi"), Some("FI12345671"), true),
            (None, None, true),
            (Some(" "), Some(""), true),
            (None, Some("SE556677889901"), false),
            // Customers saved without a country get Finland.
            (Some("FI"), Some("SE556677889901"), false),
            (Some("SE"), None, false),
            (Some("Atlantis"), None, false),
        ] {
            assert_eq!(
                buyer_has_finnish_business_id(country, vat_id),
                finnish,
                "{country:?} {vat_id:?}"
            );
            assert_eq!(
                buyer_business_id_issue(Some("foo"), country, vat_id).is_some(),
                finnish
            );
        }
        assert_eq!(buyer_business_id_issue(None, None, None), None);
        assert_eq!(buyer_business_id_issue(Some(" "), None, None), None);
    }

    #[test]
    fn finnish_vat_id_has_the_check_digit_of_the_business_id() {
        assert_eq!(
            normalize_vat_id("FI1234567-8"),
            Err(DomainError::VatIdCheckDigit("FI1234567-8".into()))
        );
    }

    #[test]
    fn vat_id_formats() {
        for (raw, expected) in [
            ("se 5566778899-01", "SE556677889901"),
            ("DE 123 456 789", "DE123456789"),
            ("ATU12345678", "ATU12345678"),
            ("BE 0123.456.789", "BE0123456789"),
            ("nl123456789b01", "NL123456789B01"),
            ("ESX1234567X", "ESX1234567X"),
            ("FRXX123456789", "FRXX123456789"),
            ("IE1234567FA", "IE1234567FA"),
            ("RO12", "RO12"),
            ("EL123456789", "EL123456789"),
            ("GR123456789", "EL123456789"),
            ("XI123456789", "XI123456789"),
            ("FI12345671", "FI12345671"),
            ("CHE-123.456.789 MWST", "CHE123456789MWST"),
            ("NO123456789MVA", "NO123456789MVA"),
        ] {
            assert_eq!(normalize_vat_id(raw).unwrap(), expected, "{raw}");
        }
        for raw in [
            "SE5566778899",
            "DE12345678",
            "AT12345678",
            "ES123456789",
            "RO1",
            "RO12345678901",
            "XI1234",
            "DE12345678Ä",
            "NO",
        ] {
            assert!(
                matches!(normalize_vat_id(raw), Err(DomainError::InvalidVatId { .. })),
                "{raw}"
            );
        }
        for raw in ["", "1234567-1", "XX123456789", "Ä", "ÄÖ123456", "€€€€", "S"] {
            assert!(
                matches!(
                    normalize_vat_id(raw),
                    Err(DomainError::UnknownVatIdCountry(_))
                ),
                "{raw}"
            );
        }
        let long = normalize_vat_id(&"SE9".repeat(100_000)).unwrap_err();
        assert!(long.to_string().len() < 200);
        let all: Vec<&str> = crate::COUNTRIES
            .iter()
            .filter(|c| c.is_eu())
            .map(|c| if c.code == "GR" { "EL" } else { c.code })
            .chain(["XI"])
            .collect();
        assert_eq!(all.len(), EU_VAT_FORMATS.len());
        assert!(all
            .iter()
            .all(|p| EU_VAT_FORMATS.iter().any(|(q, _)| p == q)));
    }

    #[test]
    fn late_interest_is_a_percentage_or_statutory() {
        for raw in ["", "  ", "statutory"] {
            assert_eq!(parse_late_interest(raw).unwrap(), None, "{raw:?}");
        }
        for (raw, rate) in [
            ("0", "0"),
            (" 10 ", "10"),
            ("11,5", "11.5"),
            ("11.50 %", "11.50"),
            ("100%", "100"),
        ] {
            let parsed = parse_late_interest(raw).unwrap().unwrap();
            assert_eq!(parsed.to_string(), rate, "{raw:?}");
        }
        for raw in [
            "abc",
            "-1",
            "+1",
            "100,01",
            "1000",
            "1e1",
            "1_0",
            "1.234",
            "1,2,3",
            ",5",
            "5,",
            "%",
            "10 %%",
            "korkolain mukainen",
        ] {
            assert!(
                matches!(
                    parse_late_interest(raw),
                    Err(DomainError::InvalidLateInterest(_))
                ),
                "{raw:?}"
            );
        }
        // The message doesn't repeat a whole pasted text.
        let long = parse_late_interest(&"ä".repeat(5000)).unwrap_err();
        assert!(long.to_string().len() < 400);
    }
}
