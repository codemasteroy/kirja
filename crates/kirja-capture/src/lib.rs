//! Receipt packages (`.kuitti`): receipts captured on a phone, on their way to kirja.
//!
//! A package holds one purchase: 1–[`MAX_RECEIPTS`] receipt files plus the optional date,
//! amount and texts the user typed. It never contains postings. Importing one creates a
//! mutable draft that a person completes and approves. `docs/CAPTURE_FORMAT.md` specifies
//! the bytes.
//!
//! Packages are untrusted input: [`Capture::decode`] applies every limit, and
//! [`Capture::encode`] applies the same ones, so a package kirja writes can always be read.

use chrono::{DateTime, FixedOffset, NaiveDate};
use kirja_core::{
    format_fi_eur, parse_eur, Account, DomainError, ReceiptMimeType, Side, StagedVoucher,
    StagedVoucherInput, VatCode, Voucher,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use thiserror::Error;
use uuid::Uuid;

/// File extension without the dot.
pub const FILE_EXTENSION: &str = "kuitti";
pub const MAGIC: &[u8; 8] = b"KIRJACAP";
pub const FORMAT_VERSION: u8 = 1;

/// Receipt files in one package.
pub const MAX_RECEIPTS: usize = 10;
/// Receipt content in one package. Each file is also limited to `MAX_RECEIPT_BYTES`.
pub const MAX_TOTAL_RECEIPT_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
pub const MAX_DESCRIPTION_CHARS: usize = 200;
pub const MAX_NOTE_CHARS: usize = 2_000;
const MAX_FILENAME_BYTES: usize = 200;
const PREFIX_BYTES: usize = MAGIC.len() + 1 + 4;
/// Largest valid package. Refuse bigger files before reading them.
pub const MAX_PACKAGE_BYTES: usize = PREFIX_BYTES + MAX_HEADER_BYTES + MAX_TOTAL_RECEIPT_BYTES;

/// `StagedVoucher::source` of drafts created from packages.
pub const DRAFT_SOURCE: &str = "mobile";
const DEFAULT_DESCRIPTION: &str = "Kuitti puhelimesta";
const TOTAL_PREFIX: &str = "Kuitin summa: ";
const TOTAL_SUFFIX: &str = " €";
const TOTAL_MISSING: &str = "Kuitin summa puuttuu";

#[derive(Debug, Error)]
/// Shown to the user as they are, so the texts are in Finnish.
pub enum CaptureError {
    #[error("Tiedosto ei ole kirjan kuittipaketti (.kuitti). Valitse toinen tiedosto.")]
    NotACapture,
    #[error(
        "Kuittipaketti on tehty uudemmalla versiolla ({0}). Päivitä kirja ja yritä uudelleen."
    )]
    UnsupportedVersion(u8),
    #[error("Kuittipaketti on vioittunut: {0}. Lähetä se puhelimesta uudelleen.")]
    Damaged(&'static str),
    #[error("Kuittipaketti on vioittunut. Lähetä se puhelimesta uudelleen. Tekninen syy: {0}")]
    Header(String),
    #[error("Kuittipaketin {} ei kelpaa: {reason}.", field_name(.field))]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },
    #[error("Kuittipaketissa voi olla 1–{MAX_RECEIPTS} kuittia. Nyt niitä on {0}.")]
    ReceiptCount(usize),
    #[error("Kuittipaketti on liian suuri. Lähetä kuitit useammassa osassa.")]
    TooLarge,
    #[error("Kuitti '{0}' on muuttunut matkalla. Lähetä kuittipaketti puhelimesta uudelleen.")]
    ChecksumMismatch(String),
    #[error(transparent)]
    Receipt(#[from] DomainError),
}

/// The Finnish name of a field in [`CaptureError::InvalidField`].
fn field_name(field: &str) -> &str {
    match field {
        "receipt filename" => "kuitin tiedostonimi",
        "receipt type" => "kuitin tyyppi",
        "captured_at" => "kuvausaika",
        "amount" => "summa",
        "description" => "selite",
        "note" => "muistiinpano",
        other => other,
    }
}

impl From<serde_json::Error> for CaptureError {
    fn from(e: serde_json::Error) -> Self {
        // The parser quotes the input, which may hold terminal escapes.
        Self::Header(e.to_string().replace(is_unsafe_char, "?"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedReceipt {
    filename: String,
    mime_type: ReceiptMimeType,
    content: Vec<u8>,
}

impl CapturedReceipt {
    /// Wrap a file from the camera or share sheet. The type comes from the content, and the
    /// name is cleaned up rather than refused, since the user cannot fix it.
    pub fn new(raw_filename: &str, content: Vec<u8>) -> Result<Self, CaptureError> {
        let mime_type = [
            ReceiptMimeType::Pdf,
            ReceiptMimeType::Jpeg,
            ReceiptMimeType::Png,
        ]
        .into_iter()
        .find(|m| has_magic(*m, &content))
        .ok_or_else(|| DomainError::UnsupportedReceiptMimeType(clean_filename(raw_filename)))?;

        let mut filename = clean_filename(raw_filename);
        if ReceiptMimeType::from_filename(&filename).ok() != Some(mime_type) {
            filename.push_str(match mime_type {
                ReceiptMimeType::Pdf => ".pdf",
                ReceiptMimeType::Jpeg => ".jpg",
                ReceiptMimeType::Png => ".png",
            });
        }
        let receipt = Self {
            filename,
            mime_type,
            content,
        };
        receipt.check()?;
        Ok(receipt)
    }

    pub fn filename(&self) -> &str {
        &self.filename
    }

    pub fn mime_type(&self) -> ReceiptMimeType {
        self.mime_type
    }

    pub fn content(&self) -> &[u8] {
        &self.content
    }

    fn check(&self) -> Result<(), CaptureError> {
        let name = self.filename.as_str();
        let invalid = |reason| CaptureError::InvalidField {
            field: "receipt filename",
            reason,
        };
        if name.is_empty() || name != name.trim() || name.starts_with('.') {
            return Err(invalid(
                "nimi puuttuu, tai siinä on ylimääräisiä merkkejä alussa tai lopussa",
            ));
        }
        if name.len() > MAX_FILENAME_BYTES {
            return Err(invalid("se on liian pitkä"));
        }
        if name.chars().any(is_unsafe_filename_char) {
            return Err(invalid("siinä on kiellettyjä merkkejä"));
        }
        if ReceiptMimeType::from_filename(name).ok() != Some(self.mime_type) {
            return Err(invalid("pääte ei vastaa tiedoston tyyppiä"));
        }
        self.mime_type.validate_content(name, &self.content)?;
        Ok(())
    }
}

fn has_magic(mime: ReceiptMimeType, content: &[u8]) -> bool {
    // Only the first bytes, so that an oversized file is reported as too large, not unknown.
    mime.validate_content("", &content[..content.len().min(16)])
        .is_ok()
}

/// Control characters, and the bidirectional overrides that can disguise text.
fn is_unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn is_unsafe_filename_char(c: char) -> bool {
    is_unsafe_char(c) || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn clean_filename(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| if is_unsafe_filename_char(c) { '_' } else { c })
        .collect();
    let name = replaced
        .trim()
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    // Shorten the stem and keep the extension. Leaves room to add one.
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 5 => (s, Some(e)),
        _ => (name, None),
    };
    let mut end = stem.len().min(MAX_FILENAME_BYTES - 16);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = match stem[..end].trim_end() {
        "" => "kuitti",
        s => s,
    };
    match ext {
        Some(e) => format!("{stem}.{e}").trim_end().to_string(),
        None => stem.to_string(),
    }
}

/// One captured purchase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    /// Chosen once on the phone. Importing the same id again does nothing, so sending a
    /// package twice is safe.
    pub id: Uuid,
    /// With the phone's UTC offset, so the local date is right around midnight.
    pub captured_at: DateTime<FixedOffset>,
    /// Date on the receipt, if the user gave one.
    pub date: Option<NaiveDate>,
    /// Total on the receipt including VAT, if the user gave one.
    pub amount: Option<Decimal>,
    pub description: Option<String>,
    pub note: Option<String>,
    pub receipts: Vec<CapturedReceipt>,
}

/// Unknown fields are ignored, so optional ones can be added without a new version.
#[derive(Serialize, Deserialize)]
struct Header {
    id: Uuid,
    captured_at: DateTime<FixedOffset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    date: Option<NaiveDate>,
    /// Canonical `"12.50"`. A string, so no parser can turn it into a float.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    amount: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    receipts: Vec<ReceiptHeader>,
}

#[derive(Serialize, Deserialize)]
struct ReceiptHeader {
    filename: String,
    mime_type: String,
    byte_size: u64,
    sha256: String,
}

impl Capture {
    pub fn encode(&self) -> Result<Vec<u8>, CaptureError> {
        self.check()?;
        let header = serde_json::to_vec(&Header {
            id: self.id,
            captured_at: self.captured_at,
            date: self.date,
            amount: self.amount.map(canonical_amount),
            description: self.description.clone(),
            note: self.note.clone(),
            receipts: self
                .receipts
                .iter()
                .map(|r| ReceiptHeader {
                    filename: r.filename.clone(),
                    mime_type: r.mime_type.as_str().to_string(),
                    byte_size: r.content.len() as u64,
                    sha256: sha256_hex(&r.content),
                })
                .collect(),
        })?;
        if header.len() > MAX_HEADER_BYTES {
            return Err(CaptureError::TooLarge);
        }
        let content_len: usize = self.receipts.iter().map(|r| r.content.len()).sum();
        let mut out = Vec::with_capacity(PREFIX_BYTES + header.len() + content_len);
        out.extend_from_slice(MAGIC);
        out.push(FORMAT_VERSION);
        out.extend_from_slice(&(header.len() as u32).to_be_bytes());
        out.extend_from_slice(&header);
        for r in &self.receipts {
            out.extend_from_slice(&r.content);
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CaptureError> {
        let rest = bytes
            .strip_prefix(MAGIC.as_slice())
            .ok_or(CaptureError::NotACapture)?;
        let (&version, rest) = rest
            .split_first()
            .ok_or(CaptureError::Damaged("tiedoston loppu puuttuu"))?;
        if version != FORMAT_VERSION {
            return Err(CaptureError::UnsupportedVersion(version));
        }
        if bytes.len() > MAX_PACKAGE_BYTES {
            return Err(CaptureError::TooLarge);
        }
        let (len, rest) = rest
            .split_first_chunk::<4>()
            .ok_or(CaptureError::Damaged("tiedoston loppu puuttuu"))?;
        let header_len = u32::from_be_bytes(*len) as usize;
        if header_len > MAX_HEADER_BYTES {
            return Err(CaptureError::TooLarge);
        }
        let (header, mut content) = rest
            .split_at_checked(header_len)
            .ok_or(CaptureError::Damaged("tiedoston loppu puuttuu"))?;
        let header: Header = serde_json::from_slice(header)?;
        if header.receipts.is_empty() || header.receipts.len() > MAX_RECEIPTS {
            return Err(CaptureError::ReceiptCount(header.receipts.len()));
        }

        let mut receipts = Vec::with_capacity(header.receipts.len());
        for r in header.receipts {
            let size = usize::try_from(r.byte_size).map_err(|_| CaptureError::TooLarge)?;
            let (own, rest) = content
                .split_at_checked(size)
                .ok_or(CaptureError::Damaged("tiedoston loppu puuttuu"))?;
            content = rest;
            let receipt = CapturedReceipt {
                // Not `?`: that error repeats the raw text, which may hold terminal escapes.
                mime_type: ReceiptMimeType::from_mime(&r.mime_type).map_err(|_| {
                    CaptureError::InvalidField {
                        field: "receipt type",
                        reason: "vain PDF, JPEG ja PNG käyvät",
                    }
                })?,
                filename: r.filename,
                content: own.to_vec(),
            };
            // Before the checksum, whose error message repeats the filename.
            receipt.check()?;
            if sha256_hex(own) != r.sha256 {
                return Err(CaptureError::ChecksumMismatch(receipt.filename));
            }
            receipts.push(receipt);
        }
        if !content.is_empty() {
            return Err(CaptureError::Damaged(
                "tiedoston lopussa on ylimääräistä tietoa",
            ));
        }

        let capture = Self {
            id: header.id,
            captured_at: header.captured_at,
            date: header.date,
            amount: header.amount.as_deref().map(parse_amount).transpose()?,
            description: header.description,
            note: header.note,
            receipts,
        };
        capture.check()?;
        Ok(capture)
    }

    fn check(&self) -> Result<(), CaptureError> {
        if self.receipts.is_empty() || self.receipts.len() > MAX_RECEIPTS {
            return Err(CaptureError::ReceiptCount(self.receipts.len()));
        }
        let mut total = 0usize;
        for r in &self.receipts {
            r.check()?;
            total = total.saturating_add(r.content.len());
        }
        if total > MAX_TOTAL_RECEIPT_BYTES {
            return Err(CaptureError::TooLarge);
        }
        // RFC 3339 has no seconds in offsets, so the time would change on the way.
        if self.captured_at.offset().local_minus_utc() % 60 != 0 {
            return Err(CaptureError::InvalidField {
                field: "captured_at",
                reason: "aikavyöhykkeen on oltava tasaminuutteja",
            });
        }
        if let Some(amount) = self.amount {
            check_amount(amount)?;
        }
        check_text(
            "description",
            self.description.as_deref(),
            MAX_DESCRIPTION_CHARS,
            false,
        )?;
        check_text("note", self.note.as_deref(), MAX_NOTE_CHARS, true)
    }

    /// Date for the draft: the one on the receipt, else the day it was captured.
    pub fn entry_date(&self) -> NaiveDate {
        self.date.unwrap_or_else(|| self.captured_at.date_naive())
    }

    /// The draft this package becomes. It has no posting lines: the package only says what the
    /// user typed on the phone, and accounts and VAT are for the bookkeeper to decide.
    pub fn to_staged_input(&self, fiscal_year_id: &str, series_code: &str) -> StagedVoucherInput {
        let non_empty = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let note = non_empty(&self.note);
        let mut notes = Vec::new();
        if let Some(amount) = self.amount {
            notes.push(format!(
                "{TOTAL_PREFIX}{}{TOTAL_SUFFIX}",
                format_fi_eur(amount)
            ));
        } else if note.as_deref().and_then(total_from_notes).is_some() {
            // The sender's own text must not be read back as the package's total.
            notes.push(TOTAL_MISSING.to_string());
        }
        notes.extend(note);
        StagedVoucherInput {
            fiscal_year_id: fiscal_year_id.to_string(),
            series_code: series_code.to_string(),
            entry_date: self.entry_date(),
            description: non_empty(&self.description)
                .unwrap_or_else(|| DEFAULT_DESCRIPTION.to_string()),
            reference: None,
            corrects_voucher_id: None,
            source: Some(DRAFT_SOURCE.to_string()),
            notes: (!notes.is_empty()).then(|| notes.join("\n")),
            lines: Vec::new(),
        }
    }
}

/// A posting line the entry form offers for a receipt draft that has none yet. Never stored
/// as such: the user completes and saves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SuggestedLine {
    /// Empty when the user has to choose the account.
    pub account_code: String,
    pub side: Side,
    /// Missing when the total has to be divided between several lines.
    #[serde(with = "rust_decimal::serde::str_option")]
    pub amount: Option<Decimal>,
    pub vat_code: Option<String>,
}

/// The receipt's total that [`Capture::to_staged_input`] wrote on the first line of the notes.
fn total_from_notes(notes: &str) -> Option<Decimal> {
    let shown = notes
        .lines()
        .next()?
        .strip_prefix(TOTAL_PREFIX)?
        .strip_suffix(TOTAL_SUFFIX)?;
    let amount = parse_eur(shown).ok()?;
    (amount > Decimal::ZERO && format_fi_eur(amount) == shown).then_some(amount)
}

/// Suggests lines for phone receipts that have none, from the vouchers of the fiscal year.
pub struct LineSuggester<'a> {
    /// The latest suitable voucher for each description.
    earlier: HashMap<String, &'a Voucher>,
    active_vat_codes: HashSet<&'a str>,
}

impl<'a> LineSuggester<'a> {
    pub fn new(vouchers: &'a [Voucher], accounts: &[Account], vat_codes: &'a [VatCode]) -> Self {
        let corrected: HashSet<&str> = vouchers
            .iter()
            .filter_map(|v| v.corrects_voucher_id.as_deref())
            .collect();
        let usable: HashSet<&str> = accounts
            .iter()
            .filter(|a| a.is_active && !a.is_heading)
            .map(|a| a.code.as_str())
            .collect();
        // Voucher numbers only order vouchers within one series.
        let order = |v: &Voucher| (v.entry_date, v.committed_at, v.voucher_number);
        let mut earlier: HashMap<String, &Voucher> = HashMap::new();
        for v in vouchers {
            if v.corrects_voucher_id.is_some()
                || corrected.contains(v.id.as_str())
                // The side with a single line is the total, such as the payment.
                || (line_count(v, Side::Debit) != 1 && line_count(v, Side::Credit) != 1)
                || !v.lines.iter().all(|l| usable.contains(l.account_code.as_str()))
            {
                continue;
            }
            let latest = earlier.entry(description_key(&v.description)).or_insert(v);
            if order(v) > order(latest) {
                *latest = v;
            }
        }
        Self {
            earlier,
            active_vat_codes: vat_codes
                .iter()
                .filter(|c| c.is_active)
                .map(|c| c.code.as_str())
                .collect(),
        }
    }

    /// Lines to start from when `draft` is opened for editing.
    ///
    /// The latest voucher with the same description gives the accounts and VAT codes.
    /// Otherwise there is an empty debit line and a credit line with the total: a receipt is
    /// nearly always a payment. The debit is left open, as VAT may have to be split from it.
    pub fn suggest(&self, draft: &StagedVoucher) -> Vec<SuggestedLine> {
        if draft.source.as_deref() != Some(DRAFT_SOURCE) || !draft.lines.is_empty() {
            return Vec::new();
        }
        let total = draft.notes.as_deref().and_then(total_from_notes);
        let key = description_key(&draft.description);
        if key != description_key(DEFAULT_DESCRIPTION) {
            if let Some(v) = self.earlier.get(&key) {
                return self.lines_like(v, total);
            }
        }
        if total.is_none() {
            return Vec::new();
        }
        [(Side::Debit, None), (Side::Credit, total)]
            .map(|(side, amount)| SuggestedLine {
                account_code: String::new(),
                side,
                amount,
                vat_code: None,
            })
            .into()
    }

    fn lines_like(&self, voucher: &Voucher, total: Option<Decimal>) -> Vec<SuggestedLine> {
        voucher
            .lines
            .iter()
            .map(|l| SuggestedLine {
                account_code: l.account_code.clone(),
                side: l.side,
                // The amount of a line with a VAT code excludes VAT, but the total includes it.
                amount: total.filter(|_| l.vat_code.is_none() && line_count(voucher, l.side) == 1),
                vat_code: l
                    .vat_code
                    .clone()
                    .filter(|c| self.active_vat_codes.contains(c.as_str())),
            })
            .collect()
    }
}

fn line_count(voucher: &Voucher, side: Side) -> usize {
    voucher.lines.iter().filter(|l| l.side == side).count()
}

fn description_key(description: &str) -> String {
    description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn check_text(
    field: &'static str,
    text: Option<&str>,
    max_chars: usize,
    multiline: bool,
) -> Result<(), CaptureError> {
    let Some(text) = text else { return Ok(()) };
    if text.chars().count() > max_chars {
        return Err(CaptureError::InvalidField {
            field,
            reason: "se on liian pitkä",
        });
    }
    if text
        .chars()
        .any(|c| is_unsafe_char(c) && !(multiline && c == '\n'))
    {
        return Err(CaptureError::InvalidField {
            field,
            reason: "siinä on kiellettyjä merkkejä",
        });
    }
    Ok(())
}

fn check_amount(amount: Decimal) -> Result<(), CaptureError> {
    if kirja_core::normalize_eur(amount)? <= Decimal::ZERO {
        return Err(CaptureError::InvalidField {
            field: "amount",
            reason: "sen on oltava suurempi kuin nolla",
        });
    }
    Ok(())
}

fn canonical_amount(amount: Decimal) -> String {
    format!("{amount:.2}")
}

fn parse_amount(raw: &str) -> Result<Decimal, CaptureError> {
    let invalid = CaptureError::InvalidField {
        field: "amount",
        reason: "sen on oltava muotoa 12.50",
    };
    match parse_eur(raw) {
        Ok(amount) if canonical_amount(amount) == raw => Ok(amount),
        _ => Err(invalid),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use kirja_core::{AccountType, ReportGroup, StagedVoucherStatus, VatDirection, VoucherLine};
    use std::str::FromStr;

    const PDF: &[u8] = b"%PDF-1.4\n%%EOF\n";
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

    fn sample() -> Capture {
        Capture {
            id: Uuid::from_u128(7),
            captured_at: DateTime::parse_from_rfc3339("2026-03-01T00:30:00+02:00").unwrap(),
            date: None,
            amount: Some(Decimal::from_str("1234.50").unwrap()),
            description: Some("Työkaluja".into()),
            note: Some("Projekti Ä\nToinen rivi".into()),
            receipts: vec![
                CapturedReceipt::new("kuitti.jpg", JPEG.to_vec()).unwrap(),
                CapturedReceipt::new("takuu.pdf", PDF.to_vec()).unwrap(),
            ],
        }
    }

    /// A package with an arbitrary header, as an attacker could write it.
    fn package(header: &serde_json::Value, content: &[u8]) -> Vec<u8> {
        let header = header.to_string();
        let mut out = MAGIC.to_vec();
        out.push(FORMAT_VERSION);
        out.extend_from_slice(&(header.len() as u32).to_be_bytes());
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(content);
        out
    }

    fn header() -> serde_json::Value {
        serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000007",
            "captured_at": "2026-03-01T00:30:00+02:00",
            "receipts": [{
                "filename": "a.pdf", "mime_type": "application/pdf",
                "byte_size": PDF.len(), "sha256": sha256_hex(PDF)
            }]
        })
    }

    #[test]
    fn round_trips_every_field() {
        let c = sample();
        assert_eq!(Capture::decode(&c.encode().unwrap()).unwrap(), c);
    }

    #[test]
    fn draft_uses_the_phones_local_date_and_has_no_postings() {
        let mut c = sample();
        let d = c.to_staged_input("fy", "MU");
        // 00:30 in Helsinki is still the previous day in UTC.
        assert_eq!(d.entry_date, NaiveDate::from_ymd_opt(2026, 3, 1).unwrap());
        assert_eq!(
            d.notes.as_deref(),
            Some("Kuitin summa: 1 234,50 €\nProjekti Ä\nToinen rivi")
        );
        assert_eq!(d.source.as_deref(), Some(DRAFT_SOURCE));
        assert!(d.lines.is_empty());

        c.date = NaiveDate::from_ymd_opt(2026, 2, 27);
        c.amount = None;
        c.note = None;
        c.description = Some("  ".into());
        let d = c.to_staged_input("fy", "MU");
        assert_eq!(Some(d.entry_date), c.date);
        assert_eq!(d.notes, None);
        assert_eq!(d.description, DEFAULT_DESCRIPTION);
    }

    fn stored(input: StagedVoucherInput) -> StagedVoucher {
        StagedVoucher {
            id: "d".into(),
            fiscal_year_id: input.fiscal_year_id,
            series_code: input.series_code,
            entry_date: input.entry_date,
            description: input.description,
            reference: None,
            corrects_voucher_id: None,
            source: input.source,
            notes: input.notes,
            status: StagedVoucherStatus::Pending,
            committed_voucher_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            lines: vec![],
        }
    }

    fn account(code: &str) -> Account {
        Account {
            code: code.into(),
            name: code.into(),
            account_type: AccountType::Asset,
            parent_code: None,
            is_heading: false,
            is_active: true,
            default_vat_code: None,
            report_group: ReportGroup::CashAndBank,
        }
    }

    fn voucher(no: u64, description: &str, lines: &[(&str, Side, &str)]) -> Voucher {
        Voucher {
            id: format!("v{no}"),
            fiscal_year_id: "fy".into(),
            series_code: "MU".into(),
            voucher_number: no,
            entry_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            description: description.into(),
            reference: None,
            corrects_voucher_id: None,
            committed_at: Utc::now(),
            lines: lines
                .iter()
                .zip(1..)
                .map(|((code, side, amount), line_no)| VoucherLine {
                    id: format!("v{no}-{line_no}"),
                    line_no,
                    account_code: (*code).into(),
                    side: *side,
                    amount: Decimal::from_str(amount).unwrap(),
                    description: None,
                    vat_code: None,
                    vat_rate: None,
                    vat_amount: None,
                })
                .collect(),
        }
    }

    fn suggest_lines(
        draft: &StagedVoucher,
        vouchers: &[Voucher],
        accounts: &[Account],
    ) -> Vec<SuggestedLine> {
        let vat_code = |code: &str, is_active| VatCode {
            code: code.into(),
            description: code.into(),
            rate: Decimal::new(255, 1),
            direction: VatDirection::Purchase,
            vat_account_code: None,
            is_active,
        };
        let vat_codes = [vat_code("NEW", true), vat_code("OLD", false)];
        LineSuggester::new(vouchers, accounts, &vat_codes).suggest(draft)
    }

    fn brief(lines: &[SuggestedLine]) -> Vec<(&str, Side, Option<String>)> {
        lines
            .iter()
            .map(|l| {
                (
                    l.account_code.as_str(),
                    l.side,
                    l.amount.map(|a| a.to_string()),
                )
            })
            .collect()
    }

    #[test]
    fn suggested_lines_carry_the_receipt_total() {
        use Side::{Credit, Debit};
        let total = || Some("1234.50".to_string());
        let mut c = sample();
        c.description = Some("Kahvila  Ääni".into());
        let mut draft = stored(c.to_staged_input("fy", "MU"));
        let accounts = ["1910", "2939", "4000", "4100"].map(account);
        let blank = [("", Debit, None), ("", Credit, total())];
        assert_eq!(brief(&suggest_lines(&draft, &[], &accounts)), blank);

        // The latest voucher with the same description, not a reversed one or another shop's.
        let plain = voucher(
            1,
            "kahvila ääni",
            &[("4000", Debit, "5"), ("1910", Credit, "5")],
        );
        let split = voucher(
            2,
            "Kahvila Ääni",
            &[
                ("4100", Debit, "10"),
                ("2939", Debit, "2"),
                ("1910", Credit, "12"),
            ],
        );
        let other = voucher(3, "Kahvila", &[("4100", Debit, "5"), ("1910", Credit, "5")]);
        let mut reversal = voucher(
            4,
            "Kahvila Ääni",
            &[("1910", Debit, "12"), ("4100", Credit, "12")],
        );
        reversal.corrects_voucher_id = Some("v2".into());
        let mut all = vec![plain, split, other];
        assert_eq!(
            brief(&suggest_lines(&draft, &all, &accounts)),
            [
                ("4100", Debit, None),
                ("2939", Debit, None),
                ("1910", Credit, total())
            ]
        );
        all.push(reversal);
        let same = [("4000", Debit, total()), ("1910", Credit, total())];
        assert_eq!(brief(&suggest_lines(&draft, &all, &accounts)), same);
        // An account that can no longer be used.
        assert_eq!(brief(&suggest_lines(&draft, &all, &accounts[..2])), blank);

        // Without a total the accounts still help, and without either there is nothing.
        draft.notes = Some("Kuitin summa: paljon €".into());
        assert_eq!(
            brief(&suggest_lines(&draft, &all, &accounts)),
            [("4000", Debit, None), ("1910", Credit, None)]
        );
        assert!(suggest_lines(&draft, &[], &accounts).is_empty());

        // Only for receipts from the phone.
        draft.notes = Some("Kuitin summa: 5,00 €".into());
        draft.source = Some("mcp".into());
        assert!(suggest_lines(&draft, &all, &accounts).is_empty());
    }

    #[test]
    fn suggested_lines_with_vat_leave_the_amount_open() {
        use Side::{Credit, Debit};
        let mut c = sample();
        c.description = Some("Kahvila".into());
        let draft = stored(c.to_staged_input("fy", "MU"));
        let accounts = ["1910", "4000"].map(account);
        let mut v = voucher(1, "Kahvila", &[("4000", Debit, "5"), ("1910", Credit, "5")]);
        for (code, kept) in [("NEW", Some("NEW")), ("OLD", None)] {
            v.lines[0].vat_code = Some(code.into());
            let lines = suggest_lines(&draft, std::slice::from_ref(&v), &accounts);
            assert_eq!(
                brief(&lines),
                [
                    ("4000", Debit, None),
                    ("1910", Credit, Some("1234.50".into()))
                ]
            );
            assert_eq!(lines[0].vat_code.as_deref(), kept);
        }
    }

    #[test]
    fn latest_voucher_is_chosen_across_series() {
        use Side::{Credit, Debit};
        let mut c = sample();
        c.description = Some("Kahvila".into());
        let draft = stored(c.to_staged_input("fy", "MU"));
        let accounts = ["1910", "4000", "4100"].map(account);
        let earlier = voucher(9, "Kahvila", &[("4000", Debit, "5"), ("1910", Credit, "5")]);
        let mut later = voucher(2, "Kahvila", &[("4100", Debit, "5"), ("1910", Credit, "5")]);
        later.series_code = "OL".into();
        later.committed_at = earlier.committed_at + chrono::Duration::seconds(1);
        for all in [
            [earlier.clone(), later.clone()],
            [later.clone(), earlier.clone()],
        ] {
            assert_eq!(
                suggest_lines(&draft, &all, &accounts)[0].account_code,
                "4100"
            );
        }
    }

    #[test]
    fn note_is_not_read_as_the_total() {
        let mut c = sample();
        c.note = Some(" Kuitin summa: 5,00 €\nx".into());
        let total = |c: &Capture| total_from_notes(&c.to_staged_input("fy", "MU").notes.unwrap());
        assert_eq!(total(&c), c.amount);
        c.amount = None;
        assert_eq!(total(&c), None);
        assert!(c
            .to_staged_input("fy", "MU")
            .notes
            .unwrap()
            .ends_with("Kuitin summa: 5,00 €\nx"));
    }

    #[test]
    fn total_is_read_back_only_as_it_was_written() {
        for amount in ["0.01", "12.50", "1234567.89"] {
            let amount = Decimal::from_str(amount).unwrap();
            let notes = format!("{TOTAL_PREFIX}{}{TOTAL_SUFFIX}\nx", format_fi_eur(amount));
            assert_eq!(total_from_notes(&notes), Some(amount), "{notes}");
        }
        for notes in [
            "",
            "Kuitin summa: ",
            "Kuitin summa: 0,00 €",
            "Kuitin summa: -5,00 €",
            "Kuitin summa: 5 €",
            "x\nKuitin summa: 5,00 €",
        ] {
            assert_eq!(total_from_notes(notes), None, "{notes}");
        }
    }

    #[test]
    fn every_truncation_and_any_changed_receipt_byte_is_refused() {
        let bytes = sample().encode().unwrap();
        for end in 0..bytes.len() {
            assert!(Capture::decode(&bytes[..end]).is_err(), "cut at {end}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(matches!(
            Capture::decode(&longer),
            Err(CaptureError::Damaged(_))
        ));
        let mut changed = bytes;
        *changed.last_mut().unwrap() ^= 1;
        assert!(matches!(
            Capture::decode(&changed),
            Err(CaptureError::ChecksumMismatch(_))
        ));
    }

    #[test]
    fn refuses_other_files_and_newer_versions() {
        assert!(matches!(
            Capture::decode(PDF),
            Err(CaptureError::NotACapture)
        ));
        let mut newer = sample().encode().unwrap();
        newer[MAGIC.len()] = 2;
        assert!(matches!(
            Capture::decode(&newer),
            Err(CaptureError::UnsupportedVersion(2))
        ));
    }

    #[test]
    fn refuses_bad_header_values_but_ignores_unknown_fields() {
        let mut ok = header();
        ok["future_field"] = serde_json::json!({ "x": 1 });
        ok["amount"] = "0.01".into();
        Capture::decode(&package(&ok, PDF)).unwrap();

        for (field, value) in [
            ("amount", serde_json::json!(12.5)),
            ("amount", "12,50".into()),
            ("amount", "12.5".into()),
            ("amount", "0.00".into()),
            ("amount", "-1.00".into()),
            ("amount", "1e9".into()),
            ("amount", "1000000000000.00".into()),
            ("amount", "9".repeat(5000).into()),
            ("description", "a\nb".into()),
            ("description", "a\u{202E}b".into()),
            ("description", "ä".repeat(MAX_DESCRIPTION_CHARS + 1).into()),
            ("note", "a\u{0}b".into()),
            ("note", "ä".repeat(MAX_NOTE_CHARS + 1).into()),
            ("date", "2026-02-30".into()),
            ("id", "../x".into()),
            ("receipts", serde_json::json!([])),
        ] {
            let mut h = header();
            h[field] = value.clone();
            assert!(
                Capture::decode(&package(&h, PDF)).is_err(),
                "accepted {field}={value}"
            );
        }
        for (field, value) in [
            ("filename", serde_json::json!("../a.pdf")),
            ("filename", "a\\b.pdf".into()),
            ("filename", ".pdf".into()),
            ("filename", "a.jpg".into()),
            ("filename", "a\u{202E}fdp.pdf".into()),
            ("mime_type", "text/html".into()),
            ("mime_type", "image/png".into()),
            ("byte_size", u64::MAX.into()),
            ("byte_size", 0.into()),
        ] {
            let mut h = header();
            h["receipts"][0][field] = value.clone();
            assert!(
                Capture::decode(&package(&h, PDF)).is_err(),
                "accepted {field}={value}"
            );
        }
        let mut h = header();
        h["receipts"] = vec![h["receipts"][0].clone(); MAX_RECEIPTS + 1].into();
        assert!(matches!(
            Capture::decode(&package(&h, &PDF.repeat(MAX_RECEIPTS + 1))),
            Err(CaptureError::ReceiptCount(_))
        ));
        // A header length beyond the limit is refused before anything is parsed.
        let mut huge = MAGIC.to_vec();
        huge.push(FORMAT_VERSION);
        huge.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(
            Capture::decode(&huge),
            Err(CaptureError::TooLarge)
        ));
    }

    #[test]
    fn errors_never_repeat_control_characters_from_the_package() {
        let evil = "\u{1b}]0;x\u{7}";
        let mut packages = Vec::new();
        for field in ["id", "captured_at", "date", "amount", "description", "note"] {
            let mut h = header();
            h[field] = evil.into();
            packages.push((field, h));
        }
        for field in ["filename", "mime_type", "byte_size"] {
            let mut h = header();
            h["receipts"][0][field] = evil.into();
            packages.push((field, h));
        }
        for (field, h) in packages {
            let err = Capture::decode(&package(&h, PDF)).unwrap_err().to_string();
            assert!(!err.chars().any(is_unsafe_char), "{field}: {err:?}");
        }
    }

    #[test]
    fn encode_refuses_what_decode_would_refuse() {
        let mut c = sample();
        c.amount = Some(Decimal::from_str("1.005").unwrap());
        assert!(c.encode().is_err());
        let mut c = sample();
        c.captured_at = c
            .captured_at
            .with_timezone(&FixedOffset::east_opt(61).unwrap());
        assert!(c.encode().is_err());
        let mut c = sample();
        c.receipts.clear();
        assert!(c.encode().is_err());
    }

    #[test]
    fn cleans_up_shared_filenames_and_detects_the_type() {
        for (raw, want) in [
            ("IMG 1.JPG", "IMG 1.JPG"),
            ("../../etc/x.jpg", "_.._etc_x.jpg"),
            ("lasku.pdf", "lasku.pdf.jpg"),
            ("", "kuitti.jpg"),
            (" .jpg", "jpg.jpg"),
            (". .jpg", "jpg.jpg"),
            ("...   .pdf", "pdf.jpg"),
            (" . . ", "kuitti.jpg"),
            ("a\u{202E}gpj.exe", "a_gpj.exe.jpg"),
        ] {
            let r = CapturedReceipt::new(raw, JPEG.to_vec()).unwrap();
            assert_eq!(r.filename(), want, "{raw:?}");
        }
        let long = CapturedReceipt::new(&format!("{}.jpg", "ä".repeat(400)), JPEG.to_vec());
        assert!(long.unwrap().filename().ends_with("ä.jpg"));
        assert!(CapturedReceipt::new("x.pdf", b"<html>".to_vec()).is_err());
    }
}
