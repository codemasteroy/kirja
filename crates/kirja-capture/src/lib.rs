//! Receipt packages (`.kuitti`): receipts captured on a phone, on their way to kirja.
//!
//! A package holds one purchase: 1–[`MAX_RECEIPTS`] receipt files plus the optional date,
//! amount and texts the user typed. Or it holds the facts of one work trip, with or without
//! receipts. It never contains postings, travel rates or allowances. Importing one creates a
//! mutable draft that a person completes and approves. `docs/CAPTURE_FORMAT.md` specifies
//! the bytes.
//!
//! Packages are untrusted input: [`Capture::decode`] applies every limit, and
//! [`Capture::encode`] applies the same ones, so a package kirja writes can always be read.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime};
use kirja_core::travel::is_unsafe_char;
use kirja_core::{
    format_fi_eur, parse_eur, split_gross_to_net_and_vat, vat_code_on_date, Account, AccountType,
    DomainError, ReceiptMimeType, Side, SimplePosting, StagedVoucher, StagedVoucherInput,
    TravelClaim, TravelCost, VatCode, Voucher, VoucherHistory, VoucherLine,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use thiserror::Error;
use uuid::Uuid;

/// File extension without the dot.
pub const FILE_EXTENSION: &str = "kuitti";
pub const MAGIC: &[u8; 8] = b"KIRJACAP";
/// Purchases stay in version 1, so that an older kirja can still import them.
pub const PURCHASE_VERSION: u8 = 1;
/// Adds `trip`, which an older kirja must not ignore.
pub const TRIP_VERSION: u8 = 2;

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
pub const DEFAULT_DESCRIPTION: &str = "Kuitti puhelimesta";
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
        "trip" => "matka",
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

fn is_unsafe_filename_char(c: char) -> bool {
    is_unsafe_char(c) || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn clean_filename(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' => '_',
            c if is_unsafe_filename_char(c) => '_',
            c => c,
        })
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

/// One captured purchase or work trip.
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
    /// The facts of a work trip. They replace `date`, `amount` and `description`, and
    /// `receipts` may then be empty.
    pub trip: Option<TravelClaim>,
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
    /// Read as a [`TripHeader`] in version 2 only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trip: Option<serde_json::Value>,
    receipts: Vec<ReceiptHeader>,
}

/// Local times without an offset: a travel day follows the clock of the traveller.
const TRIP_TIME_FORMAT: &str = "%Y-%m-%dT%H:%M";

#[derive(Serialize, Deserialize)]
struct TripHeader {
    traveller: String,
    purpose: String,
    destination: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route: Option<String>,
    transport: String,
    start: String,
    end: String,
    /// Canonical `"120.5"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kilometres: Option<String>,
    #[serde(default)]
    passengers: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    free_meals: Option<Vec<u32>>,
    #[serde(default)]
    costs: Vec<TripCostHeader>,
}

#[derive(Serialize, Deserialize)]
struct TripCostHeader {
    description: String,
    amount: String,
}

impl From<&TravelClaim> for TripHeader {
    fn from(trip: &TravelClaim) -> Self {
        let time = |t: NaiveDateTime| t.format(TRIP_TIME_FORMAT).to_string();
        Self {
            traveller: trip.traveller.clone(),
            purpose: trip.purpose.clone(),
            destination: trip.destination.clone(),
            route: trip.route.clone(),
            transport: trip.transport.clone(),
            start: time(trip.start),
            end: time(trip.end),
            kilometres: (!trip.kilometres.is_zero())
                .then(|| trip.kilometres.normalize().to_string()),
            passengers: trip.passengers,
            free_meals: trip.free_meals.clone(),
            costs: trip
                .costs
                .iter()
                .map(|c| TripCostHeader {
                    description: c.description.clone(),
                    amount: canonical_amount(c.amount),
                })
                .collect(),
        }
    }
}

impl TripHeader {
    /// Only the notation is checked here: [`Capture::check`] checks the values.
    fn parse(self) -> Result<TravelClaim, CaptureError> {
        let invalid = |reason| CaptureError::InvalidField {
            field: "trip",
            reason,
        };
        let time = |raw: &str| {
            NaiveDateTime::parse_from_str(raw, TRIP_TIME_FORMAT)
                .ok()
                .filter(|t| t.format(TRIP_TIME_FORMAT).to_string() == raw)
                .ok_or(invalid("ajan on oltava muotoa 2026-03-31T08:30"))
        };
        Ok(TravelClaim {
            start: time(&self.start)?,
            end: time(&self.end)?,
            traveller: self.traveller,
            purpose: self.purpose,
            destination: self.destination,
            route: self.route,
            transport: self.transport,
            kilometres: match self.kilometres {
                None => Decimal::ZERO,
                Some(raw) => parse_eur(&raw)
                    .ok()
                    .map(|km| km.normalize())
                    .filter(|km| km.to_string() == raw)
                    .ok_or(invalid("kilometrien on oltava muotoa 120.5"))?,
            },
            passengers: self.passengers,
            free_meals: self.free_meals,
            costs: self
                .costs
                .into_iter()
                .map(|c| {
                    Ok(TravelCost {
                        amount: parse_amount(&c.amount)?,
                        description: c.description,
                    })
                })
                .collect::<Result<_, CaptureError>>()?,
        })
    }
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
            trip: self
                .trip
                .as_ref()
                .map(|t| serde_json::to_value(TripHeader::from(t)))
                .transpose()?,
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
        out.push(match self.trip {
            None => PURCHASE_VERSION,
            Some(_) => TRIP_VERSION,
        });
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
        if !matches!(version, PURCHASE_VERSION | TRIP_VERSION) {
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
        let trip = match header.trip {
            Some(trip) if version == TRIP_VERSION => {
                Some(serde_json::from_value::<TripHeader>(trip)?.parse()?)
            }
            None if version == TRIP_VERSION => {
                return Err(CaptureError::Damaged("matkan tiedot puuttuvat"))
            }
            _ => None,
        };
        check_receipt_count(header.receipts.len(), trip.is_some())?;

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
            trip,
            receipts,
        };
        capture.check()?;
        Ok(capture)
    }

    fn check(&self) -> Result<(), CaptureError> {
        check_receipt_count(self.receipts.len(), self.trip.is_some())?;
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
        if let Some(trip) = &self.trip {
            trip.check()?;
            if self.date.is_some() || self.amount.is_some() || self.description.is_some() {
                return Err(CaptureError::InvalidField {
                    field: "trip",
                    reason: "samassa paketissa on myös ostoksen tietoja",
                });
            }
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

    /// Date for the draft: the last day of the trip, or the one on the receipt, else the day it
    /// was captured.
    pub fn entry_date(&self) -> NaiveDate {
        self.trip
            .as_ref()
            .map(TravelClaim::last_day)
            .or(self.date)
            .unwrap_or_else(|| self.captured_at.date_naive())
    }

    /// The draft this package becomes. It has no posting lines: the package only says what the
    /// user typed on the phone, and accounts and VAT are for the bookkeeper to decide. For a trip,
    /// `kirja-reports` adds the lines and the PDF.
    pub fn to_staged_input(&self, fiscal_year_id: &str, series_code: &str) -> StagedVoucherInput {
        let non_empty = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let note = non_empty(&self.note);
        let mut notes = Vec::new();
        if let Some(trip) = &self.trip {
            notes.push(trip.summary());
        } else if let Some(amount) = self.amount {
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
            description: (self.trip.as_ref().map(TravelClaim::title))
                .or_else(|| non_empty(&self.description))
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
    #[serde(with = "rust_decimal::serde::str_option")]
    pub vat_rate: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub vat_amount: Option<Decimal>,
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

/// Suggests lines for phone receipts that have none, from earlier vouchers.
pub struct LineSuggester<'a> {
    history: VoucherHistory<'a>,
    vat_codes: &'a [VatCode],
}

impl<'a> LineSuggester<'a> {
    pub fn new(vouchers: &'a [Voucher], accounts: &[Account], vat_codes: &'a [VatCode]) -> Self {
        let results: HashSet<&str> = accounts
            .iter()
            .filter(|a| matches!(a.account_type, AccountType::Revenue | AccountType::Expense))
            .map(|a| a.code.as_str())
            .collect();
        Self {
            // The side with a single line is the total, such as the payment. A receipt is for a
            // purchase, so refunds and sales, which credit an expense or income, don't fit.
            history: VoucherHistory::new(vouchers, accounts, |v| {
                (line_count(v, Side::Debit) == 1 || line_count(v, Side::Credit) == 1)
                    && !(v.lines.iter()).any(|l| {
                        l.side == Side::Credit && results.contains(l.account_code.as_str())
                    })
            }),
            vat_codes,
        }
    }

    /// Whether `draft` is a phone receipt without lines.
    pub fn is_for(draft: &StagedVoucher) -> bool {
        draft.source.as_deref() == Some(DRAFT_SOURCE) && draft.lines.is_empty()
    }

    /// Lines to start from when `draft` is opened for editing.
    ///
    /// The latest voucher with the same description, or else from the same seller, gives the
    /// accounts and VAT codes. VAT is split from the total if that voucher has one VAT rate.
    /// Otherwise there is an empty debit line and a credit line with the total: a receipt is
    /// nearly always a payment. The debit is left open, as VAT may have to be split from it.
    pub fn suggest(&self, draft: &StagedVoucher) -> Vec<SuggestedLine> {
        if !Self::is_for(draft) {
            return Vec::new();
        }
        if let Some(lines) = self.suggest_like(draft, &draft.description) {
            return lines;
        }
        let total = draft.notes.as_deref().and_then(total_from_notes);
        if total.is_none() {
            return Vec::new();
        }
        [(Side::Debit, None), (Side::Credit, total)]
            .map(|(side, amount)| SuggestedLine {
                account_code: String::new(),
                side,
                amount,
                vat_code: None,
                vat_rate: None,
                vat_amount: None,
            })
            .into()
    }

    /// The lines of the latest voucher of the seller that `text` names, with the total of `draft`.
    /// For a text that is not in the draft, such as one read from the photo.
    pub fn suggest_like(&self, draft: &StagedVoucher, text: &str) -> Option<Vec<SuggestedLine>> {
        if !Self::is_for(draft) {
            return None;
        }
        let total = draft.notes.as_deref().and_then(total_from_notes);
        let voucher = self.history.find(text)?;
        Some(self.lines_like(voucher, total, draft.entry_date))
    }

    fn lines_like(
        &self,
        voucher: &Voucher,
        total: Option<Decimal>,
        date: NaiveDate,
    ) -> Vec<SuggestedLine> {
        if let Some(lines) = total.and_then(|t| self.lines_with_vat(voucher, t, date)) {
            return lines;
        }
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
                    .as_deref()
                    .and_then(|c| vat_code_on_date(self.vat_codes, c, date))
                    .map(|c| c.code.clone()),
                vat_rate: None,
                vat_amount: None,
            })
            .collect()
    }

    /// The lines of a purchase with one VAT rate, with their amounts.
    fn lines_with_vat(
        &self,
        voucher: &Voucher,
        total: Decimal,
        date: NaiveDate,
    ) -> Option<Vec<SuggestedLine>> {
        let posting = SimplePosting::of(voucher, Side::Credit)?;
        let vat_line = posting.vat?;
        let code = posting.vat_code_on(self.vat_codes, date).ok()??;
        let (net, vat) = split_total(total, code.rate)?;
        let line = |l: &VoucherLine, amount| SuggestedLine {
            account_code: l.account_code.clone(),
            side: l.side,
            amount: Some(amount),
            vat_code: None,
            vat_rate: None,
            vat_amount: None,
        };
        Some(vec![
            SuggestedLine {
                vat_code: Some(code.code.clone()),
                vat_rate: Some(code.rate),
                // It can differ by a cent from the VAT computed from the net amount.
                vat_amount: Some(vat),
                ..line(posting.contra, net)
            },
            line(vat_line, vat),
            line(posting.payment, total),
        ])
    }
}

/// The net amount and VAT in `total`, both with two decimals, or `None` if it is too small for VAT.
fn split_total(total: Decimal, rate: Decimal) -> Option<(Decimal, Decimal)> {
    let (mut net, mut vat) = split_gross_to_net_and_vat(total, rate);
    net.rescale(2);
    vat.rescale(2);
    (net > Decimal::ZERO && vat > Decimal::ZERO).then_some((net, vat))
}

/// The lines of a purchase to `account` for a phone receipt, with the VAT code and VAT account if
/// there is VAT. The user chooses how it was paid, so that account is empty.
pub fn purchase_lines(
    draft: &StagedVoucher,
    account: &str,
    vat: Option<(&VatCode, &str)>,
) -> Vec<SuggestedLine> {
    let total = draft.notes.as_deref().and_then(total_from_notes);
    let line = |account: &str, side, amount| SuggestedLine {
        account_code: account.to_string(),
        side,
        amount,
        vat_code: None,
        vat_rate: None,
        vat_amount: None,
    };
    let payment = line("", Side::Credit, total);
    let Some((code, vat_account)) = vat else {
        return vec![line(account, Side::Debit, total), payment];
    };
    let split = total.and_then(|t| split_total(t, code.rate));
    if total.is_some() && split.is_none() {
        return vec![line(account, Side::Debit, total), payment];
    }
    let (net, vat) = split.unzip();
    vec![
        SuggestedLine {
            vat_code: Some(code.code.clone()),
            vat_rate: Some(code.rate),
            vat_amount: vat,
            ..line(account, Side::Debit, net)
        },
        line(vat_account, Side::Debit, vat),
        payment,
    ]
}

fn line_count(voucher: &Voucher, side: Side) -> usize {
    voucher.lines.iter().filter(|l| l.side == side).count()
}

fn check_receipt_count(count: usize, is_trip: bool) -> Result<(), CaptureError> {
    if count > MAX_RECEIPTS || (count == 0 && !is_trip) {
        return Err(CaptureError::ReceiptCount(count));
    }
    Ok(())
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
            trip: None,
            receipts: vec![
                CapturedReceipt::new("kuitti.jpg", JPEG.to_vec()).unwrap(),
                CapturedReceipt::new("takuu.pdf", PDF.to_vec()).unwrap(),
            ],
        }
    }

    fn trip_sample() -> Capture {
        let time = |t: &str| NaiveDateTime::parse_from_str(t, TRIP_TIME_FORMAT).unwrap();
        Capture {
            date: None,
            amount: None,
            description: None,
            trip: Some(TravelClaim {
                traveller: "Testi Matkaaja".into(),
                purpose: "Asiakastapaaminen".into(),
                destination: "Esimerkkikatu 1, Tampere".into(),
                route: Some("Helsinki–Tampere–Helsinki".into()),
                transport: "Oma auto".into(),
                start: time("2026-03-03T08:00"),
                end: time("2026-03-04T12:05"),
                kilometres: Decimal::from_str("120.5").unwrap(),
                passengers: 1,
                free_meals: Some(vec![2, 0]),
                costs: vec![TravelCost {
                    description: "Hotelli".into(),
                    amount: Decimal::from_str("113.50").unwrap(),
                }],
            }),
            ..sample()
        }
    }

    /// A package with an arbitrary header, as an attacker could write it.
    fn package(header: &serde_json::Value, content: &[u8]) -> Vec<u8> {
        versioned(PURCHASE_VERSION, header, content)
    }

    fn versioned(version: u8, header: &serde_json::Value, content: &[u8]) -> Vec<u8> {
        let header = header.to_string();
        let mut out = MAGIC.to_vec();
        out.push(version);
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
        for (c, version) in [(sample(), PURCHASE_VERSION), (trip_sample(), TRIP_VERSION)] {
            let bytes = c.encode().unwrap();
            assert_eq!(bytes[MAGIC.len()], version);
            assert_eq!(Capture::decode(&bytes).unwrap(), c);
        }
        // Only what a trip needs, and no receipts.
        let mut short = trip_sample();
        short.receipts.clear();
        short.note = None;
        let trip = short.trip.as_mut().unwrap();
        trip.route = None;
        trip.kilometres = Decimal::ZERO;
        trip.passengers = 0;
        trip.free_meals = None;
        assert_eq!(Capture::decode(&short.encode().unwrap()).unwrap(), short);
    }

    #[test]
    fn a_trip_draft_has_the_last_day_and_every_fact() {
        let d = trip_sample().to_staged_input("fy", "MU");
        assert_eq!(d.entry_date, NaiveDate::from_ymd_opt(2026, 3, 4).unwrap());
        assert_eq!(
            d.description,
            "Matkalasku 3.3.2026–4.3.2026, Testi Matkaaja, Esimerkkikatu 1, Tampere"
        );
        let notes = d.notes.unwrap();
        for fact in [
            "Matka päättyi: 4.3.2026 klo 12.05",
            "120,5 km",
            "matkavuorokausina: 2, 0",
            "Kulu: Hotelli 113,50 €",
            "Projekti Ä",
        ] {
            assert!(notes.contains(fact), "{notes}");
        }
    }

    fn trip_header() -> serde_json::Value {
        serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000007",
            "captured_at": "2026-03-05T00:30:00+02:00",
            "receipts": [],
            "trip": {
                "traveller": "Testi Matkaaja",
                "purpose": "Asiakastapaaminen",
                "destination": "Tampere",
                "transport": "Oma auto",
                "start": "2026-03-03T08:00",
                "end": "2026-03-04T12:05",
                "kilometres": "120.5",
                "free_meals": [0, 0],
                "costs": [{ "description": "Hotelli", "amount": "113.50" }]
            }
        })
    }

    #[test]
    fn a_trip_is_read_only_from_version_2() {
        let trip = trip_header();
        assert!(Capture::decode(&versioned(TRIP_VERSION, &trip, &[])).is_ok());
        // Unknown in version 1, so it is ignored, and then the receipts are missing.
        assert!(matches!(
            Capture::decode(&package(&trip, &[])),
            Err(CaptureError::ReceiptCount(0))
        ));
        let mut purchase = header();
        purchase["trip"] = "x".into();
        assert_eq!(
            Capture::decode(&package(&purchase, PDF)).unwrap().trip,
            None
        );
        // A version 2 package without a trip.
        assert!(matches!(
            Capture::decode(&versioned(TRIP_VERSION, &header(), PDF)),
            Err(CaptureError::Damaged(_))
        ));
        // Rates and allowances are not part of the format, so they change nothing.
        let mut with_rate = trip_header();
        with_rate["trip"]["rate"] = "99.00".into();
        assert_eq!(
            Capture::decode(&versioned(TRIP_VERSION, &with_rate, &[])).unwrap(),
            Capture::decode(&versioned(TRIP_VERSION, &trip, &[])).unwrap()
        );
    }

    #[test]
    fn refuses_bad_trip_values_without_repeating_them() {
        let long = |n: usize| serde_json::Value::from("ä".repeat(n));
        let cost = serde_json::json!({ "description": "x", "amount": "1.00" });
        for (field, value) in [
            ("traveller", "".into()),
            ("traveller", long(101)),
            ("purpose", long(201)),
            ("destination", "a\u{1b}[31m".into()),
            ("route", "a\u{202E}b".into()),
            ("transport", serde_json::Value::Null),
            ("start", "2026-03-04T12:05".into()),
            ("start", "2026-3-3T8:00".into()),
            ("start", "2026-03-03T08:00:00".into()),
            ("start", "2025-01-01T08:00".into()),
            ("end", "+262142-12-31T23:59".into()),
            ("end", "9999-12-31T23:59".into()),
            ("end", "\u{1b}[31m".into()),
            ("kilometres", serde_json::json!(120.5)),
            ("kilometres", "120,5".into()),
            ("kilometres", "120.50".into()),
            ("kilometres", "120.55".into()),
            ("kilometres", "-1".into()),
            ("kilometres", "10000.1".into()),
            ("kilometres", "9".repeat(5000).into()),
            ("passengers", 9.into()),
            ("passengers", (-1).into()),
            ("passengers", u64::MAX.into()),
            ("free_meals", serde_json::json!([0])),
            ("free_meals", serde_json::json!([0, 10])),
            ("free_meals", vec![0; 20_000].into()),
            ("costs", vec![cost; 31].into()),
            (
                "costs",
                serde_json::json!([{ "description": "", "amount": "1.00" }]),
            ),
            (
                "costs",
                serde_json::json!([{ "description": "x", "amount": "0.00" }]),
            ),
            (
                "costs",
                serde_json::json!([{ "description": "x", "amount": "1.5" }]),
            ),
        ] {
            let mut h = trip_header();
            h["trip"][field] = value.clone();
            let error = Capture::decode(&versioned(TRIP_VERSION, &h, &[]))
                .expect_err(&format!("accepted {field}={value}"))
                .to_string();
            assert!(!error.chars().any(is_unsafe_char), "{error}");
        }
        for (field, value) in [
            ("date", "2026-03-04"),
            ("amount", "1.00"),
            ("description", "x"),
        ] {
            let mut h = trip_header();
            h[field] = value.into();
            assert!(Capture::decode(&versioned(TRIP_VERSION, &h, &[])).is_err());
        }
        // Nothing to claim.
        let mut h = trip_header();
        for field in ["kilometres", "free_meals", "costs"] {
            h["trip"].as_object_mut().unwrap().remove(field);
        }
        assert!(Capture::decode(&versioned(TRIP_VERSION, &h, &[])).is_err());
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
    fn a_chosen_account_gives_the_lines_of_a_purchase() {
        use Side::{Credit, Debit};
        let mut draft = stored(sample().to_staged_input("fy", "MU"));
        let code = VatCode {
            code: "OSTO255".into(),
            description: String::new(),
            rate: Decimal::new(255, 1),
            direction: VatDirection::Purchase,
            vat_account_code: Some("1763".into()),
            is_active: true,
        };
        let some = |s: &str| Some(s.to_string());
        let vat = Some((&code, "1763"));
        let lines = purchase_lines(&draft, "4000", vat);
        assert_eq!(
            brief(&lines),
            [
                ("4000", Debit, some("983.67")),
                ("1763", Debit, some("250.83")),
                ("", Credit, some("1234.50"))
            ]
        );
        assert_eq!(lines[0].vat_code.as_deref(), Some("OSTO255"));
        assert_eq!(lines[0].vat_amount, lines[1].amount);
        let whole = [("4000", Debit, some("0.01")), ("", Credit, some("0.01"))];
        draft.notes = Some("Kuitin summa: 0,01 €".into());
        assert_eq!(brief(&purchase_lines(&draft, "4000", vat)), whole);
        assert_eq!(brief(&purchase_lines(&draft, "4000", None)), whole);
        draft.notes = None;
        let open = purchase_lines(&draft, "4000", vat);
        assert_eq!(
            brief(&open),
            [
                ("4000", Debit, None),
                ("1763", Debit, None),
                ("", Credit, None)
            ]
        );
    }

    #[test]
    fn vat_is_split_from_the_total_like_in_an_earlier_voucher() {
        use Side::{Credit, Debit};
        let mut c = sample();
        c.description = Some("Kahvila - lounas".into());
        let draft = stored(c.to_staged_input("fy", "MU"));
        let accounts = ["1763", "1910", "4000"].map(account);
        let posted = [
            ("4000", Debit, "100"),
            ("1763", Debit, "25.50"),
            ("1910", Credit, "125.50"),
        ];
        // Another description of the same seller
        let mut v = voucher(1, "Kahvila Oy", &posted);
        v.lines[0].vat_code = Some("NEW".into());
        v.lines[0].vat_rate = Some(Decimal::new(255, 1));
        v.lines[0].vat_amount = Some(Decimal::new(2550, 2));
        let lines = suggest_lines(&draft, std::slice::from_ref(&v), &accounts);
        let some = |s: &str| Some(s.to_string());
        assert_eq!(
            brief(&lines),
            [
                ("4000", Debit, some("983.67")),
                ("1763", Debit, some("250.83")),
                ("1910", Credit, some("1234.50"))
            ]
        );
        assert_eq!(lines[0].vat_code.as_deref(), Some("NEW"));
        assert_eq!(lines[0].vat_amount, lines[1].amount);

        // The other debit line isn't the VAT, so the total can't be divided.
        v.lines[1].amount = Decimal::from(30);
        let lines = suggest_lines(&draft, &[v], &accounts);
        assert_eq!(
            brief(&lines),
            [
                ("4000", Debit, None),
                ("1763", Debit, None),
                ("1910", Credit, some("1234.50"))
            ]
        );
    }

    #[test]
    fn a_refund_or_an_unnamed_receipt_is_not_a_model_for_a_purchase() {
        use Side::{Credit, Debit};
        let mut accounts = ["1910", "4000"].map(account);
        accounts[1].account_type = AccountType::Expense;
        let mut c = sample();
        c.description = Some("Elisa".into());
        let draft = stored(c.to_staged_input("fy", "MU"));
        let bought = voucher(1, "Elisa", &[("4000", Debit, "5"), ("1910", Credit, "5")]);
        let refund = voucher(
            2,
            "Elisa — Hyvitys",
            &[("1910", Debit, "5"), ("4000", Credit, "5")],
        );
        let lines = suggest_lines(&draft, &[bought.clone(), refund.clone()], &accounts);
        assert_eq!(lines[0].account_code, "4000");
        assert_eq!(lines[0].side, Debit);
        let lines = suggest_lines(&draft, &[refund], &accounts);
        assert_eq!(lines[0].account_code, "");

        c.description = None;
        let draft = stored(c.to_staged_input("fy", "MU"));
        let mut unnamed = bought;
        unnamed.description = draft.description.clone();
        let lines = suggest_lines(&draft, &[unnamed], &accounts);
        assert_eq!(lines[0].account_code, "");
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
        let trip = trip_sample().encode().unwrap();
        for end in 0..trip.len() {
            assert!(Capture::decode(&trip[..end]).is_err(), "cut at {end}");
        }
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
        newer[MAGIC.len()] = 3;
        assert!(matches!(
            Capture::decode(&newer),
            Err(CaptureError::UnsupportedVersion(3))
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
        huge.push(PURCHASE_VERSION);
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
            ("a\u{2028}b.jpg", "a_b.jpg"),
        ] {
            let r = CapturedReceipt::new(raw, JPEG.to_vec()).unwrap();
            assert_eq!(r.filename(), want, "{raw:?}");
        }
        let long = CapturedReceipt::new(&format!("{}.jpg", "ä".repeat(400)), JPEG.to_vec());
        assert!(long.unwrap().filename().ends_with("ä.jpg"));
        assert!(CapturedReceipt::new("x.pdf", b"<html>".to_vec()).is_err());
    }
}
