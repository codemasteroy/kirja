use std::collections::HashSet;

use chrono::NaiveDate;
use encoding_rs::WINDOWS_1252;
use kirja_core::{
    from_cents, is_valid_account_code, one_line, shorten, Account, AccountType, FiscalYear,
    ReportGroup, Side, VoucherDraft, VoucherLineDraft, MAX_EUR_AMOUNT,
    MAX_VOUCHER_DESCRIPTION_CHARS,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::ImportError;

/// Reference of the opening voucher, which has no document number. Documents get `TLK-<number>`.
/// `kirja-storage` recognises repeated imports by exactly these references, because the user can
/// edit the description before the import.
pub const TLK_OPENING_REFERENCE: &str = "TLK-AVAUS";

/// Parsed legacy Tappio `.tlk` fiscal year file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkLedger {
    pub identity: String,
    pub version: Option<String>,
    pub title: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub accounts: Vec<TlkAccount>,
    pub documents: Vec<TlkDocument>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Ordering strategy when converting Tappio `.tlk` documents into sequential `kirja` vouchers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlkSortOrder {
    /// Sort chronologically by `(date ASC, original_number ASC)` so assigned `kirja`
    /// voucher numbers (`MU-0001..N`) are strictly sequential in chronological views and
    /// statutory *Päiväkirja* reports.
    #[default]
    Chronological,
    /// Sort by original Tappio document number (`original_number ASC`) to mirror Tappio's
    /// own numbering order 1:1.
    OriginalNumber,
}

impl TlkSortOrder {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chronological" | "date" | "aikajarjestys" | "aikajärjestys" => {
                Some(Self::Chronological)
            }
            "original_number" | "original-number" | "number" | "tlk" | "numerojarjestys"
            | "numerojärjestys" => Some(Self::OriginalNumber),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Chronological => "chronological",
            Self::OriginalNumber => "original_number",
        }
    }
}

/// A Tappio `.tlk` document that could not be converted into a double-entry ledger voucher
/// (e.g., an empty memo/separator event or a zero-euro voided placeholder).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkSkippedDocument {
    pub original_number: u64,
    pub date: NaiveDate,
    pub description: String,
    pub line_count: usize,
    pub nonzero_line_count: usize,
    pub reason: String,
}

fn default_true() -> bool {
    true
}

/// Options controlling how Tappio `.tlk` documents are ordered and assigned to voucher series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkImportOptions {
    #[serde(default)]
    pub sort_order: TlkSortOrder,
    /// When `true` (default), opening balances (inline account balances, event 0, or
    /// `start_date` events containing `"alkusaldo"`) are assigned to series `"TP"`.
    /// When `false`, all imported vouchers use the single target series for unified numbering.
    #[serde(default = "default_true")]
    pub separate_opening_series: bool,
}

impl Default for TlkImportOptions {
    fn default() -> Self {
        Self {
            sort_order: TlkSortOrder::Chronological,
            separate_opening_series: true,
        }
    }
}

/// Result of converting a [`TlkLedger`] into ordered [`VoucherDraft`]s with full diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlkDraftPlan {
    pub drafts: Vec<VoucherDraft>,
    pub total_documents: usize,
    pub skipped: Vec<TlkSkippedDocument>,
    pub warnings: Vec<String>,
    pub sort_order: TlkSortOrder,
}

/// Validation status of a single Tappio `.tlk` event in the pre-import review table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlkReviewStatus {
    /// Balanced double-entry event ready to commit directly to the immutable ledger.
    Ready,
    /// Cannot be committed as-is (e.g., empty, zero-euro, 1-line, unbalanced, or invalid date/account);
    /// can be edited inline, staged into `F8 Luonnokset`, or explicitly skipped.
    NeedsAttention,
}

/// Action chosen for a Tappio `.tlk` review row during import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlkReviewAction {
    /// Commit directly to the immutable statutory ledger.
    Commit,
    /// Stage as a mutable pending draft in `F8 Luonnokset` for later completion/review.
    StageDraft,
    /// Explicitly skip this event during import.
    Skip,
}

/// Single editable event row for the Tappio `.tlk` pre-import review table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkReviewItem {
    pub row_id: usize,
    pub original_number: Option<u64>,
    pub reference: Option<String>,
    pub series_code: String,
    pub entry_date: NaiveDate,
    pub description: String,
    pub lines: Vec<TlkEntryLine>,
    pub raw_line_count: usize,
    pub zero_line_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit: Decimal,
    pub status: TlkReviewStatus,
    pub issue: Option<String>,
    pub action: TlkReviewAction,
}

/// Complete pre-import review plan containing EVERY event in a Tappio `.tlk` file (zero silent drops).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkReviewPlan {
    pub title: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub sort_order: TlkSortOrder,
    pub separate_opening_series: bool,
    pub accounts_count: usize,
    pub accounts: Vec<TlkAccount>,
    pub total_documents: usize,
    pub ready_count: usize,
    pub needs_attention_count: usize,
    pub items: Vec<TlkReviewItem>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkAccount {
    pub code: String,
    pub name: String,
    pub account_type: AccountType,
    pub report_group: ReportGroup,
    pub parent_code: Option<String>,
    pub is_heading: bool,
    /// Opening balance in exact EUR (positive = Debit, negative = Credit).
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_balance: Decimal,
    pub vat_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkDocument {
    pub original_number: u64,
    pub date: NaiveDate,
    pub description: String,
    pub lines: Vec<TlkEntryLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlkEntryLine {
    pub account_code: String,
    pub side: Side,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub description: Option<String>,
}

impl TlkLedger {
    /// Convert parsed Tappio accounts into `kirja-core` `Account` records (pre-order: parents first).
    pub fn to_kirja_accounts(&self) -> Vec<Account> {
        self.accounts
            .iter()
            .map(|a| Account {
                code: a.code.clone(),
                name: a.name.clone(),
                account_type: a.account_type,
                parent_code: a.parent_code.clone(),
                is_heading: a.is_heading,
                default_vat_code: a.vat_code.clone(),
                report_group: a.report_group,
                is_active: true,
            })
            .collect()
    }

    /// Convert parsed Tappio documents (plus optional account-level opening balance voucher) into
    /// ordered `VoucherDraft`s in default chronological order.
    pub fn to_voucher_drafts(&self, fiscal_year_id: &str, series_code: &str) -> Vec<VoucherDraft> {
        self.plan_voucher_drafts(fiscal_year_id, series_code, TlkImportOptions::default())
            .drafts
    }

    /// Convert parsed Tappio documents into ordered `VoucherDraft`s and capture full diagnostics
    /// (skipped events and parser warnings) so nothing is ever silently dropped.
    pub fn plan_voucher_drafts(
        &self,
        fiscal_year_id: &str,
        series_code: &str,
        options: TlkImportOptions,
    ) -> TlkDraftPlan {
        let mut drafts = Vec::new();
        let mut skipped = Vec::new();
        let mut warnings = self.warnings.clone();
        let opening_series = if options.separate_opening_series {
            "TP"
        } else {
            series_code
        };

        // If any accounts carry non-zero inline opening balances, emit an opening balance voucher.
        let opening_lines: Vec<VoucherLineDraft> = self
            .accounts
            .iter()
            .filter(|a| !a.is_heading && !a.opening_balance.is_zero())
            .map(|a| {
                if a.opening_balance.is_sign_positive() {
                    VoucherLineDraft::debit(&a.code, a.opening_balance)
                } else {
                    VoucherLineDraft::credit(&a.code, a.opening_balance.abs())
                }
            })
            .collect();

        if opening_lines.len() >= 2 {
            drafts.push(VoucherDraft {
                fiscal_year_id: fiscal_year_id.to_string(),
                series_code: opening_series.to_string(),
                entry_date: self.start_date,
                description: format!("Tilikauden avaus ({})", self.title),
                reference: Some(TLK_OPENING_REFERENCE.into()),
                corrects_voucher_id: None,
                lines: opening_lines,
            });
        } else if opening_lines.len() == 1 {
            warnings.push(format!(
                "Tilin {} alkusaldo ({:.2} €) ohitettiin, koska vain yhdellä tilillä oli alkusaldo.",
                opening_lines[0].account_code, opening_lines[0].amount
            ));
        }

        let mut indexed_docs: Vec<(usize, &TlkDocument)> =
            self.documents.iter().enumerate().collect();
        match options.sort_order {
            TlkSortOrder::Chronological => {
                indexed_docs.sort_by_key(|(idx, doc)| (doc.date, doc.original_number, *idx));
            }
            TlkSortOrder::OriginalNumber => {
                indexed_docs.sort_by_key(|(idx, doc)| (doc.original_number, *idx));
            }
        }

        for (_, doc) in indexed_docs {
            let lines: Vec<VoucherLineDraft> = doc
                .lines
                .iter()
                .filter(|l| l.amount > Decimal::ZERO)
                .map(|l| VoucherLineDraft {
                    account_code: l.account_code.clone(),
                    side: l.side,
                    amount: l.amount,
                    description: l.description.clone(),
                    vat_code: None,
                    vat_rate: None,
                    vat_amount: None,
                })
                .collect();

            if lines.len() == 1 {
                skipped.push(TlkSkippedDocument {
                    original_number: doc.original_number,
                    date: doc.date,
                    description: if doc.description.trim().is_empty() {
                        format!("Tappio tosite #{}", doc.original_number)
                    } else {
                        doc.description.clone()
                    },
                    line_count: doc.lines.len(),
                    nonzero_line_count: lines.len(),
                    reason: "Vain 1 nollasta poikkeava vientirivi (kahdenkertainen kirjanpito vaatii vähintään 2)".to_string(),
                });
                continue;
            }

            // In Tappio, event 0 (or an "alkusaldo" event on fiscal year start_date) is opening balances.
            let target_series = if options.separate_opening_series
                && (doc.original_number == 0
                    || (doc.date == self.start_date
                        && doc.description.to_ascii_lowercase().contains("alkusaldo")))
            {
                "TP"
            } else {
                series_code
            };

            drafts.push(VoucherDraft {
                fiscal_year_id: fiscal_year_id.to_string(),
                series_code: target_series.to_string(),
                entry_date: doc.date,
                description: if doc.description.trim().is_empty() {
                    format!("Tappio tosite #{}", doc.original_number)
                } else {
                    doc.description.clone()
                },
                reference: Some(format!("TLK-{}", doc.original_number)),
                corrects_voucher_id: None,
                lines,
            });
        }

        TlkDraftPlan {
            drafts,
            total_documents: self.documents.len(),
            skipped,
            warnings,
            sort_order: options.sort_order,
        }
    }

    /// Build a complete, non-lossy pre-import review plan containing every event from the `.tlk`
    /// file (including empty, zero-euro, single-line, unbalanced, or out-of-range events) so the
    /// user can inspect, edit, stage into `F8 Luonnokset`, or explicitly skip items before import.
    pub fn build_review_plan(&self, series_code: &str, options: TlkImportOptions) -> TlkReviewPlan {
        use std::collections::HashMap;

        let account_map: HashMap<&str, &TlkAccount> =
            self.accounts.iter().map(|a| (a.code.as_str(), a)).collect();
        let opening_series = if options.separate_opening_series {
            "TP"
        } else {
            series_code
        };

        let mut items = Vec::with_capacity(self.documents.len() + 1);
        let mut next_row_id = 1usize;

        let evaluate_item = |lines: &[TlkEntryLine],
                             entry_date: NaiveDate,
                             start_date: NaiveDate,
                             end_date: NaiveDate|
         -> (Decimal, Decimal, TlkReviewStatus, Option<String>) {
            let mut total_debit = Decimal::ZERO;
            let mut total_credit = Decimal::ZERO;
            for l in lines {
                match l.side {
                    Side::Debit => total_debit += l.amount,
                    Side::Credit => total_credit += l.amount,
                }
            }

            if lines.len() == 1 {
                return (
                    total_debit,
                    total_credit,
                    TlkReviewStatus::NeedsAttention,
                    Some("Vain 1 nollasta poikkeava vientirivi (kahdenkertainen kirjanpito vaatii vähintään 2)".to_string()),
                );
            }
            if !lines.is_empty() && (total_debit != total_credit || total_debit <= Decimal::ZERO) {
                let diff = (total_debit - total_credit).abs();
                return (
                    total_debit,
                    total_credit,
                    TlkReviewStatus::NeedsAttention,
                    Some(format!(
                        "Epätasapainossa: Debet {total_debit:.2} € ≠ Kredit {total_credit:.2} € (erotus {diff:.2} €)"
                    )),
                );
            }
            if entry_date < start_date || entry_date > end_date {
                return (
                    total_debit,
                    total_credit,
                    TlkReviewStatus::NeedsAttention,
                    Some(format!(
                        "Päivämäärä {entry_date} on tilikauden {start_date}–{end_date} ulkopuolella"
                    )),
                );
            }
            for l in lines {
                match account_map.get(l.account_code.as_str()) {
                    None => {
                        return (
                            total_debit,
                            total_credit,
                            TlkReviewStatus::NeedsAttention,
                            Some(format!("Tuntematon tili: {}", l.account_code)),
                        );
                    }
                    Some(acc) if acc.is_heading => {
                        return (
                            total_debit,
                            total_credit,
                            TlkReviewStatus::NeedsAttention,
                            Some(format!("Otsikkotiliä ei voi kirjata: {}", l.account_code)),
                        );
                    }
                    Some(_) => {}
                }
            }
            (total_debit, total_credit, TlkReviewStatus::Ready, None)
        };

        // Optional inline account opening balances
        let opening_lines: Vec<TlkEntryLine> = self
            .accounts
            .iter()
            .filter(|a| !a.is_heading && !a.opening_balance.is_zero())
            .map(|a| TlkEntryLine {
                account_code: a.code.clone(),
                side: if a.opening_balance.is_sign_positive() {
                    Side::Debit
                } else {
                    Side::Credit
                },
                amount: a.opening_balance.abs(),
                description: None,
            })
            .collect();

        if !opening_lines.is_empty() {
            let raw_len = opening_lines.len();
            let (total_debit, total_credit, status, issue) = evaluate_item(
                &opening_lines,
                self.start_date,
                self.start_date,
                self.end_date,
            );
            let action = match status {
                TlkReviewStatus::Ready => TlkReviewAction::Commit,
                TlkReviewStatus::NeedsAttention => TlkReviewAction::StageDraft,
            };
            items.push(TlkReviewItem {
                row_id: next_row_id,
                original_number: None,
                reference: Some(TLK_OPENING_REFERENCE.into()),
                series_code: opening_series.to_string(),
                entry_date: self.start_date,
                description: format!("Tilikauden avaus ({})", self.title),
                lines: opening_lines,
                raw_line_count: raw_len,
                zero_line_count: 0,
                total_debit,
                total_credit,
                status,
                issue,
                action,
            });
            next_row_id += 1;
        }

        let mut indexed_docs: Vec<(usize, &TlkDocument)> =
            self.documents.iter().enumerate().collect();
        match options.sort_order {
            TlkSortOrder::Chronological => {
                indexed_docs.sort_by_key(|(idx, doc)| (doc.date, doc.original_number, *idx));
            }
            TlkSortOrder::OriginalNumber => {
                indexed_docs.sort_by_key(|(idx, doc)| (doc.original_number, *idx));
            }
        }

        for (_, doc) in indexed_docs {
            let positive_lines: Vec<TlkEntryLine> = doc
                .lines
                .iter()
                .filter(|l| l.amount > Decimal::ZERO)
                .cloned()
                .collect();
            let raw_line_count = doc.lines.len();
            let zero_line_count = raw_line_count.saturating_sub(positive_lines.len());

            let (total_debit, total_credit, status, issue) =
                evaluate_item(&positive_lines, doc.date, self.start_date, self.end_date);
            let action = match status {
                TlkReviewStatus::Ready => TlkReviewAction::Commit,
                TlkReviewStatus::NeedsAttention => TlkReviewAction::StageDraft,
            };
            let target_series = if options.separate_opening_series
                && (doc.original_number == 0
                    || (doc.date == self.start_date
                        && doc.description.to_ascii_lowercase().contains("alkusaldo")))
            {
                "TP"
            } else {
                series_code
            };
            let description = if doc.description.trim().is_empty() {
                format!("Tappio tosite #{}", doc.original_number)
            } else {
                doc.description.clone()
            };

            items.push(TlkReviewItem {
                row_id: next_row_id,
                original_number: Some(doc.original_number),
                reference: Some(format!("TLK-{}", doc.original_number)),
                series_code: target_series.to_string(),
                entry_date: doc.date,
                description,
                lines: positive_lines,
                raw_line_count,
                zero_line_count,
                total_debit,
                total_credit,
                status,
                issue,
                action,
            });
            next_row_id += 1;
        }

        let ready_count = items
            .iter()
            .filter(|i| i.status == TlkReviewStatus::Ready)
            .count();
        let needs_attention_count = items.len().saturating_sub(ready_count);

        TlkReviewPlan {
            title: self.title.clone(),
            start_date: self.start_date,
            end_date: self.end_date,
            sort_order: options.sort_order,
            separate_opening_series: options.separate_opening_series,
            accounts_count: self.accounts.len(),
            accounts: self.accounts.clone(),
            total_documents: self.documents.len(),
            ready_count,
            needs_attention_count,
            items,
            warnings: self.warnings.clone(),
        }
    }
}

/// Decode legacy Tappio `.tlk` bytes using `encoding_rs::WINDOWS_1252`
/// (preserving UTF-8 automatically if a UTF-8 BOM or valid multi-byte UTF-8 is present).
pub fn decode_tlk_bytes(bytes: &[u8]) -> String {
    if let Some(stripped) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(stripped).into_owned();
    }
    if bytes.iter().any(|&b| b >= 0x80) {
        if let Ok(utf8) = std::str::from_utf8(bytes) {
            return utf8.to_string();
        }
    }
    let (cow, _, _) = WINDOWS_1252.decode(bytes);
    cow.into_owned()
}

/// Parse a legacy Tappio `.tlk` file from raw bytes (Windows-1252 or UTF-8).
pub fn parse_tlk_bytes(bytes: &[u8]) -> Result<TlkLedger, ImportError> {
    let text = decode_tlk_bytes(bytes);
    parse_tlk_str(&text)
}

/// Parse a decoded Tappio `.tlk` S-expression string.
pub fn parse_tlk_str(input: &str) -> Result<TlkLedger, ImportError> {
    let mut parser = SexpParser::new(input);
    let root = parser.parse_one()?;
    parse_tlk_root(&root)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sexp {
    Int(i64),
    Symbol(String),
    Str(String),
    List(Vec<Sexp>),
}

impl Sexp {
    fn as_str(&self) -> Option<&str> {
        match self {
            Sexp::Str(s) | Sexp::Symbol(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Sexp::Int(n) => Some(*n),
            Sexp::Symbol(s) | Sexp::Str(s) => s.parse::<i64>().ok(),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[Sexp]> {
        match self {
            Sexp::List(items) => Some(items.as_slice()),
            _ => None,
        }
    }
}

const MAX_SEXP_DEPTH: usize = 128;
/// Upper bound on parsed S-expression nodes. A 25 MiB file of two-byte tokens would otherwise
/// expand into hundreds of megabytes of `Sexp` values.
const MAX_SEXP_NODES: usize = 2_000_000;
/// Upper bound on chart-of-accounts entries accepted from one `.tlk` file.
const MAX_TLK_ACCOUNTS: usize = 20_000;
/// Of the fiscal year and the accounts.
const MAX_TLK_NAME_CHARS: usize = 500;
const MAX_ACCOUNT_TREE_DEPTH: usize = 128;

struct SexpParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
    nodes: usize,
}

impl<'a> SexpParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            depth: 0,
            nodes: 0,
        }
    }

    fn skip_ws_and_comments(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if b == b';' {
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn parse_one(&mut self) -> Result<Sexp, ImportError> {
        self.skip_ws_and_comments();
        if self.pos >= self.bytes.len() {
            return Err(ImportError::TlkSyntax {
                offset: self.pos,
                message: "tiedoston loppu puuttuu".into(),
            });
        }
        self.nodes += 1;
        if self.nodes > MAX_SEXP_NODES {
            return Err(ImportError::TlkSyntax {
                offset: self.pos,
                message: format!("tiedostossa on yli {MAX_SEXP_NODES} kohtaa"),
            });
        }
        match self.bytes[self.pos] {
            b'(' => self.parse_list(),
            b'"' => self.parse_string(),
            b')' => Err(ImportError::TlkSyntax {
                offset: self.pos,
                message: "ylimääräinen ')'".into(),
            }),
            _ => self.parse_atom(),
        }
    }

    fn parse_list(&mut self) -> Result<Sexp, ImportError> {
        let start = self.pos;
        if self.depth >= MAX_SEXP_DEPTH {
            return Err(ImportError::TlkSyntax {
                offset: start,
                message: format!("tiedostossa on yli {MAX_SEXP_DEPTH} sisäkkäistä tasoa"),
            });
        }
        self.depth += 1;
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.pos >= self.bytes.len() {
                self.depth -= 1;
                return Err(ImportError::TlkSyntax {
                    offset: start,
                    message: "')' puuttuu".into(),
                });
            }
            if self.bytes[self.pos] == b')' {
                self.pos += 1;
                self.depth -= 1;
                return Ok(Sexp::List(items));
            }
            match self.parse_one() {
                Ok(item) => items.push(item),
                Err(err) => {
                    self.depth -= 1;
                    return Err(err);
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<Sexp, ImportError> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let ch = self.src[self.pos..].chars().next().unwrap();
            self.pos += ch.len_utf8();
            match ch {
                '"' => return Ok(Sexp::Str(out)),
                '\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(ImportError::TlkSyntax {
                            offset: start,
                            message: "kenoviivan jälkeen puuttuu merkki".into(),
                        });
                    }
                    let esc = self.src[self.pos..].chars().next().unwrap();
                    self.pos += esc.len_utf8();
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        Err(ImportError::TlkSyntax {
            offset: start,
            message: "tekstin lopusta puuttuu lainausmerkki".into(),
        })
    }

    fn parse_atom(&mut self) -> Result<Sexp, ImportError> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b'(' || b == b')' || b == b'"' || b == b';' {
                break;
            }
            self.pos += 1;
        }
        let token = &self.src[start..self.pos];
        if let Ok(n) = token.parse::<i64>() {
            Ok(Sexp::Int(n))
        } else {
            Ok(Sexp::Symbol(token.to_string()))
        }
    }
}

fn parse_tlk_root(root: &Sexp) -> Result<TlkLedger, ImportError> {
    let items = root.as_list().ok_or_else(|| {
        ImportError::TlkStructure("tiedosto ei ole Tappio-tiedosto (.tlk)".into())
    })?;

    if items.first().and_then(Sexp::as_str) == Some("fiscal-year") {
        return parse_fiscal_year_node("Tappio".into(), None, items);
    }

    let mut identity = String::from("Tappio");
    let mut version = None;
    let mut finances_node: Option<&Sexp> = None;

    let mut i = 0;
    while i + 1 < items.len() {
        if let Some(key) = items[i].as_str() {
            match key {
                "identity" => {
                    if let Some(v) = items[i + 1].as_str() {
                        identity = v.to_string();
                    }
                }
                "version" => {
                    if let Some(v) = items[i + 1].as_str() {
                        version = Some(v.to_string());
                    }
                }
                "finances" => {
                    finances_node = Some(&items[i + 1]);
                }
                _ => {}
            }
            i += 2;
        } else {
            i += 1;
        }
    }

    let fy_list = finances_node
        .and_then(Sexp::as_list)
        .ok_or_else(|| ImportError::TlkStructure("tilikausi puuttuu".into()))?;

    parse_fiscal_year_node(identity, version, fy_list)
}

/// Refuse an account that could not be added to a ledger by hand either. Only dots are allowed too,
/// because old books can have codes such as `19.10`.
fn check_account(code: &str, name: &str) -> Result<(), ImportError> {
    if !is_valid_account_code(&code.replace('.', "-")) {
        return Err(ImportError::TlkStructure(format!(
            "tilinumero '{}' ei kelpaa. Siinä voi olla 1–16 kirjainta (a–z), numeroa, väliviivaa, alaviivaa tai pistettä",
            shorten(&one_line(code), 40)
        )));
    }
    check_name("tilin nimi", name)
}

fn check_name(what: &str, name: &str) -> Result<(), ImportError> {
    if name.chars().nth(MAX_TLK_NAME_CHARS).is_some() {
        return Err(ImportError::TlkStructure(format!(
            "{what} '{}' on yli {MAX_TLK_NAME_CHARS} merkkiä pitkä",
            shorten(&one_line(name), 40)
        )));
    }
    Ok(())
}

/// Cut the texts of a document that are too long for a voucher. Returns whether any was.
fn shorten_texts(doc: &mut TlkDocument) -> bool {
    let mut is_cut = false;
    let line_texts = doc.lines.iter_mut().filter_map(|l| l.description.as_mut());
    for text in std::iter::once(&mut doc.description).chain(line_texts) {
        let short = shorten(text.trim(), MAX_VOUCHER_DESCRIPTION_CHARS);
        if short != text.trim() {
            *text = short;
            is_cut = true;
        }
    }
    is_cut
}

fn parse_fiscal_year_node(
    identity: String,
    version: Option<String>,
    fy: &[Sexp],
) -> Result<TlkLedger, ImportError> {
    if fy.len() < 6 || fy[0].as_str() != Some("fiscal-year") {
        return Err(ImportError::TlkStructure(
            "tilikaudelta puuttuu nimi, päivät, tilikartta tai päiväkirja".into(),
        ));
    }

    let title = fy[1]
        .as_str()
        .ok_or_else(|| ImportError::TlkStructure("tilikauden nimi puuttuu".into()))?
        .to_string();
    check_name("tilikauden nimi", &title)?;
    let start_date = parse_sexp_date(&fy[2])?;
    let end_date = parse_sexp_date(&fy[3])?;

    let accounts_raw = fy[4]
        .as_list()
        .ok_or_else(|| ImportError::TlkStructure("tilikartta puuttuu".into()))?;
    let journal_raw = fy[5]
        .as_list()
        .ok_or_else(|| ImportError::TlkStructure("päiväkirja puuttuu".into()))?;

    let mut accounts = Vec::new();
    let mut heading_counter = 1u32;

    let mut seen_codes: HashSet<String> = HashSet::new();
    let mut visited_account_nodes: usize = 0;

    if accounts_raw.first().and_then(Sexp::as_str) == Some("account-map") {
        // Real Tappio format: (account-map (account -1 "Vastaavaa" (...)) (account -1 "Vastattavaa" (...)) (account -1 "TULOS" (...)))
        for branch in &accounts_raw[1..] {
            parse_tappio_account_tree(
                branch,
                None,
                TreeContext::default(),
                &mut heading_counter,
                &mut accounts,
                &mut seen_codes,
                &mut visited_account_nodes,
                0,
            )?;
        }
    } else {
        // Flat / legacy simplified format: ((title 0 "...") (asset "1910" "Pankkitili") ...)
        for node in accounts_raw {
            visited_account_nodes += 1;
            if visited_account_nodes > MAX_TLK_ACCOUNTS * 4 {
                return Err(ImportError::TlkStructure(format!(
                    "tilikartassa on yli {} kohtaa",
                    MAX_TLK_ACCOUNTS * 4
                )));
            }
            if let Some(acc) = parse_flat_account_node(node, &mut heading_counter)? {
                check_account(&acc.code, &acc.name)?;
                if !seen_codes.contains(&acc.code) {
                    if accounts.len() >= MAX_TLK_ACCOUNTS {
                        return Err(ImportError::TlkStructure(format!(
                            "tilikartassa on yli {MAX_TLK_ACCOUNTS} tiliä"
                        )));
                    }
                    seen_codes.insert(acc.code.clone());
                    accounts.push(acc);
                }
            }
        }
    }

    let mut documents = Vec::new();
    let mut warnings = Vec::new();
    if FiscalYear::check_length(start_date, end_date).is_err() {
        warnings.push(format!(
            "Tilikausi {}–{} on yli 18 kuukautta, joka on kirjanpitolain enimmäispituus. Se tuodaan sellaisenaan.",
            start_date.format("%-d.%-m.%Y"),
            end_date.format("%-d.%-m.%Y")
        ));
    }
    let mut fallback_doc_no = 1u64;
    for (idx, node) in journal_raw.iter().enumerate() {
        if let Some(mut doc) = parse_document_node(node, &mut fallback_doc_no)? {
            if shorten_texts(&mut doc) {
                warnings.push(format!(
                    "Tositteen #{} selite lyhennettiin, koska siinä oli yli {MAX_VOUCHER_DESCRIPTION_CHARS} merkkiä.",
                    doc.original_number
                ));
            }
            documents.push(doc);
        } else if let Some(list) = node.as_list() {
            let tag = list
                .first()
                .and_then(Sexp::as_str)
                .unwrap_or("<tuntematon>");
            warnings.push(format!(
                "Päiväkirjalohkon kohde #{} ('{}') ei ole tunnettu tapahtumatyyppi ja ohitettiin.",
                idx + 1,
                tag
            ));
        }
    }

    Ok(TlkLedger {
        identity,
        version,
        title,
        start_date,
        end_date,
        accounts,
        documents,
        warnings,
    })
}

/// Inherited accounting classification while recursively walking Tappio's `(account-map ...)` tree.
#[derive(Debug, Clone, Copy)]
struct TreeContext {
    account_type: AccountType,
    report_group: ReportGroup,
}

impl Default for TreeContext {
    fn default() -> Self {
        Self {
            account_type: AccountType::Asset,
            report_group: ReportGroup::CashAndBank,
        }
    }
}

impl TreeContext {
    fn refine_from_label(self, label: &str) -> Self {
        let low = label.to_ascii_lowercase();
        let low = low.as_str();

        // Top-level balance sheet & income statement roots
        if low == "vastaavaa" {
            return Self {
                account_type: AccountType::Asset,
                report_group: ReportGroup::FixedAssets,
            };
        }
        if low == "vastattavaa" {
            return Self {
                account_type: AccountType::Liability,
                report_group: ReportGroup::ShortTermLiabilities,
            };
        }
        if low == "tulos" || low.contains("tuloslaskelma") {
            return Self {
                account_type: AccountType::Expense,
                report_group: ReportGroup::OtherOperatingExpenses,
            };
        }

        // Assets sub-sections
        if self.account_type == AccountType::Asset
            && (low.contains("pysyvät vastaavat")
                || low.contains("aineettomat")
                || low.contains("aineelliset")
                || low.contains("sijoitukset"))
        {
            return Self {
                account_type: AccountType::Asset,
                report_group: ReportGroup::FixedAssets,
            };
        }
        if low.contains("vaihto-omaisuus") {
            return Self {
                account_type: AccountType::Asset,
                report_group: ReportGroup::Inventory,
            };
        }
        if low.contains("rahat ja pankki") {
            return Self {
                account_type: AccountType::Asset,
                report_group: ReportGroup::CashAndBank,
            };
        }
        if low.contains("saamiset") && self.account_type == AccountType::Asset {
            return Self {
                account_type: AccountType::Asset,
                report_group: ReportGroup::Receivables,
            };
        }

        // Equity & Liabilities sub-sections
        if low.contains("oma pääoma") || low.contains("tilikauden voitto") {
            return Self {
                account_type: AccountType::Equity,
                report_group: ReportGroup::Equity,
            };
        }
        if low.contains("tilinpäätössiirtojen kertymä") || low.contains("pakolliset varaukset")
        {
            return Self {
                account_type: AccountType::Liability,
                report_group: ReportGroup::Appropriations,
            };
        }
        if low.contains("vieras pääoma") {
            return Self {
                account_type: AccountType::Liability,
                report_group: ReportGroup::ShortTermLiabilities,
            };
        }
        if low.contains("pitkäaikaine") && self.account_type == AccountType::Liability {
            return Self {
                account_type: AccountType::Liability,
                report_group: ReportGroup::LongTermLiabilities,
            };
        }
        if low.contains("lyhytaikaine") && self.account_type == AccountType::Liability {
            return Self {
                account_type: AccountType::Liability,
                report_group: ReportGroup::ShortTermLiabilities,
            };
        }

        // Income statement sub-sections
        if low.contains("myyntituotot")
            || low.contains("liikevaihto")
            || low.contains("varsinaisen toiminnan tuotot")
        {
            return Self {
                account_type: AccountType::Revenue,
                report_group: ReportGroup::Revenue,
            };
        }
        if low.contains("muut tuotot")
            || low.contains("satunnaiset tuotot")
            || low.contains("varainhankinta")
            || low.contains("avustukset")
        {
            return Self {
                account_type: AccountType::Revenue,
                report_group: ReportGroup::OtherOperatingIncome,
            };
        }
        if low.contains("materiaalit ja palvelut") || low.contains("aineet, tarvikkeet") {
            return Self {
                account_type: AccountType::Expense,
                report_group: ReportGroup::MaterialsAndServices,
            };
        }
        if low.contains("henkilöstökulut") || low.contains("palkat ja palkkiot") {
            return Self {
                account_type: AccountType::Expense,
                report_group: ReportGroup::PersonnelExpenses,
            };
        }
        if low.contains("poistot") {
            return Self {
                account_type: AccountType::Expense,
                report_group: ReportGroup::Depreciation,
            };
        }
        if low.contains("liiketoiminnan muut kulut")
            || low.contains("satunnaiset kulut")
            || low.contains("tilinpäätössiirrot")
        {
            return Self {
                account_type: AccountType::Expense,
                report_group: ReportGroup::OtherOperatingExpenses,
            };
        }
        if low.contains("rahoitustuotot ja -kulut") {
            return Self {
                account_type: AccountType::Expense,
                report_group: ReportGroup::FinancialIncomeAndExpenses,
            };
        }
        if self.report_group == ReportGroup::FinancialIncomeAndExpenses {
            if low.contains("tuotot") || low.contains("tuotto") {
                return Self {
                    account_type: AccountType::Revenue,
                    report_group: ReportGroup::FinancialIncomeAndExpenses,
                };
            }
            if low.contains("kulut") || low.contains("kulu") || low.contains("arvonalentumi") {
                return Self {
                    account_type: AccountType::Expense,
                    report_group: ReportGroup::FinancialIncomeAndExpenses,
                };
            }
        }
        if low.contains("tuloverot") || low.contains("välittömät verot") {
            return Self {
                account_type: AccountType::Expense,
                report_group: ReportGroup::IncomeTaxes,
            };
        }

        self
    }
}

/// Recursively parse authentic Tappio `(account <int> "<name>" (<children...>) [(vat ...)])` nodes.
#[allow(clippy::too_many_arguments)]
fn parse_tappio_account_tree(
    node: &Sexp,
    parent_code: Option<&str>,
    ctx: TreeContext,
    heading_counter: &mut u32,
    out: &mut Vec<TlkAccount>,
    seen_codes: &mut HashSet<String>,
    visited_nodes: &mut usize,
    depth: usize,
) -> Result<(), ImportError> {
    if depth >= MAX_ACCOUNT_TREE_DEPTH {
        return Err(ImportError::TlkStructure(format!(
            "tilikartassa on yli {MAX_ACCOUNT_TREE_DEPTH} sisäkkäistä tasoa"
        )));
    }
    *visited_nodes += 1;
    if *visited_nodes > MAX_TLK_ACCOUNTS * 4 {
        return Err(ImportError::TlkStructure(format!(
            "tilikartassa on yli {} kohtaa",
            MAX_TLK_ACCOUNTS * 4
        )));
    }
    let Some(list) = node.as_list() else {
        return Ok(());
    };
    if list.first().and_then(Sexp::as_str) != Some("account") || list.len() < 3 {
        return Ok(());
    }

    let acc_num = list[1].as_int();
    let name = list[2]
        .as_str()
        .ok_or_else(|| ImportError::TlkStructure("tilikartassa on tili ilman nimeä".into()))?
        .to_string();

    let refined_ctx = ctx.refine_from_label(&name);

    let (code, is_heading) = match acc_num {
        Some(n) if n < 0 => {
            let hcode = format!("TLK-H{:03}", *heading_counter);
            *heading_counter += 1;
            (hcode, true)
        }
        Some(n) => (n.to_string(), false),
        None => {
            let s = list[1].as_str().unwrap_or("").trim().to_string();
            if s.is_empty() {
                let hcode = format!("TLK-H{:03}", *heading_counter);
                *heading_counter += 1;
                (hcode, true)
            } else {
                (s, false)
            }
        }
    };

    let mut children_slice: &[Sexp] = &[];
    let mut vat_code: Option<String> = None;
    let mut opening_balance = Decimal::ZERO;

    for extra in &list[3..] {
        if let Some(sub) = extra.as_list() {
            match sub.first().and_then(Sexp::as_str) {
                Some("vat") => {
                    vat_code = parse_tappio_vat_tag(sub, refined_ctx.account_type);
                }
                Some("money") => {
                    opening_balance = parse_sexp_money(extra)?;
                }
                _ => {
                    // Children list: `()` or `((account ...) ...)`
                    children_slice = sub;
                }
            }
        }
    }

    check_account(&code, &name)?;
    // Avoid duplicate codes if a `.tlk` file defines the same number twice (O(1) via HashSet)
    if !seen_codes.contains(&code) {
        if out.len() >= MAX_TLK_ACCOUNTS {
            return Err(ImportError::TlkStructure(format!(
                "tilikartassa on yli {MAX_TLK_ACCOUNTS} tiliä"
            )));
        }
        seen_codes.insert(code.clone());
        out.push(TlkAccount {
            code: code.clone(),
            name,
            account_type: refined_ctx.account_type,
            report_group: refined_ctx.report_group,
            parent_code: parent_code.map(str::to_string),
            is_heading,
            opening_balance,
            vat_code,
        });
    }

    for child in children_slice {
        parse_tappio_account_tree(
            child,
            Some(&code),
            refined_ctx,
            heading_counter,
            out,
            seen_codes,
            visited_nodes,
            depth + 1,
        )?;
    }

    Ok(())
}

/// Parse Tappio VAT tags such as:
/// - `(vat sales 2400)` -> `Some("ALV24")`
/// - `(vat sales 2550)` -> `Some("ALV255")`
/// - `(vat sales 1350)` -> `Some("ALV135")`
/// - `(vat sales 1400)` -> `Some("ALV14")`
/// - `(vat sales 1000)` -> `Some("ALV10")`
/// - `(vat sales 0)` -> `Some("ALV0")`
/// - `(vat purchase 2400)` -> `Some("OSTO24")`
/// - `(vat debit)` / `(vat credit 2400)` / `(vat payments)` -> `None` (VAT balance sheet account)
fn parse_tappio_vat_tag(sub: &[Sexp], account_type: AccountType) -> Option<String> {
    if sub.len() < 2 {
        return None;
    }
    match sub[1].as_str() {
        Some("sales") => {
            let bps = sub.get(2).and_then(Sexp::as_int)?;
            map_basis_points_to_vat_code(bps, true)
        }
        Some("purchase") => {
            let bps = sub.get(2).and_then(Sexp::as_int)?;
            map_basis_points_to_vat_code(bps, false)
        }
        Some("debit" | "credit" | "payments") => None,
        // Simplified format `(vat 14)` or `(vat 25.5)` (where sub[1] may be Sexp::Int or Symbol)
        _ => map_simple_vat_rate(&sub[1], account_type),
    }
}

fn map_basis_points_to_vat_code(bps: i64, is_sales: bool) -> Option<String> {
    match (is_sales, bps) {
        (true, 2550) => Some("ALV255".into()),
        (true, 2400) => Some("ALV24".into()),
        (true, 1350) => Some("ALV135".into()),
        (true, 1400) => Some("ALV14".into()),
        (true, 1000) => Some("ALV10".into()),
        (_, 0) => Some("ALV0".into()),
        (false, 2550) => Some("OSTO255".into()),
        (false, 2400) => Some("OSTO24".into()),
        (false, 1350) => Some("OSTO135".into()),
        (false, 1400) => Some("OSTO14".into()),
        (false, 1000) => Some("OSTO10".into()),
        _ => None,
    }
}

fn map_simple_vat_rate(node: &Sexp, ty: AccountType) -> Option<String> {
    let raw = match node {
        Sexp::Int(n) => n.to_string(),
        Sexp::Symbol(s) | Sexp::Str(s) => s.replace(',', "."),
        _ => return None,
    };
    let is_sales = ty == AccountType::Revenue;
    match raw.as_str() {
        "25.5" | "255" | "2550" => Some(if is_sales { "ALV255" } else { "OSTO255" }.into()),
        "24" | "24.0" | "2400" => Some(if is_sales { "ALV24" } else { "OSTO24" }.into()),
        "13.5" | "135" | "1350" => Some(if is_sales { "ALV135" } else { "OSTO135" }.into()),
        "14" | "14.0" | "1400" => Some(if is_sales { "ALV14" } else { "OSTO14" }.into()),
        "10" | "10.0" | "1000" => Some(if is_sales { "ALV10" } else { "OSTO10" }.into()),
        "0" | "0.0" => Some("ALV0".into()),
        _ => None,
    }
}

fn parse_flat_account_node(
    node: &Sexp,
    heading_counter: &mut u32,
) -> Result<Option<TlkAccount>, ImportError> {
    let Some(list) = node.as_list() else {
        return Ok(None);
    };
    let Some(tag) = list.first().and_then(Sexp::as_str) else {
        return Ok(None);
    };

    if matches!(tag, "title" | "heading" | "group" | "header") {
        let name = list
            .iter()
            .rev()
            .find_map(|x| match x {
                Sexp::Str(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "Otsikko".into());
        let code = format!("TLK-H{:03}", *heading_counter);
        *heading_counter += 1;
        return Ok(Some(TlkAccount {
            code,
            name,
            account_type: AccountType::Asset,
            report_group: ReportGroup::FixedAssets,
            parent_code: None,
            is_heading: true,
            opening_balance: Decimal::ZERO,
            vat_code: None,
        }));
    }

    let (account_type, rest) = if tag == "account" && list.len() >= 4 {
        let ty_str = list[1].as_str().unwrap_or("asset");
        (parse_tlk_account_type(ty_str), &list[2..])
    } else if let Some(ty) = try_parse_tlk_account_type(tag) {
        (ty, &list[1..])
    } else {
        return Ok(None);
    };

    if rest.len() < 2 {
        return Err(ImportError::TlkStructure(format!(
            "tilikartan kohdasta '{tag}' puuttuu tilinumero tai nimi"
        )));
    }

    let code = match &rest[0] {
        Sexp::Int(n) => n.to_string(),
        Sexp::Str(s) | Sexp::Symbol(s) => s.trim().to_string(),
        _ => {
            return Err(ImportError::TlkStructure(
                "tilikartassa on virheellinen tilinumero".into(),
            ))
        }
    };
    let name = rest[1]
        .as_str()
        .ok_or_else(|| ImportError::TlkStructure(format!("tililtä {code} puuttuu nimi")))?
        .to_string();

    let mut opening_balance = Decimal::ZERO;
    let mut vat_code = None;
    for extra in &rest[2..] {
        if let Some(sub) = extra.as_list() {
            match sub.first().and_then(Sexp::as_str) {
                Some("money") => opening_balance = parse_sexp_money(extra)?,
                Some("vat") => vat_code = parse_tappio_vat_tag(sub, account_type),
                _ => {}
            }
        }
    }

    Ok(Some(TlkAccount {
        report_group: infer_report_group(&code, account_type),
        code,
        name,
        account_type,
        parent_code: None,
        is_heading: false,
        opening_balance,
        vat_code,
    }))
}

fn try_parse_tlk_account_type(s: &str) -> Option<AccountType> {
    match s.to_ascii_lowercase().as_str() {
        "asset" | "assets" | "vastaavaa" => Some(AccountType::Asset),
        "liability" | "liabilities" | "vastattavaa" | "debt" => Some(AccountType::Liability),
        "equity" | "capital" | "oma-paaoma" => Some(AccountType::Equity),
        "income" | "revenue" | "profit" | "tuotto" => Some(AccountType::Revenue),
        "expense" | "expenses" | "cost" | "loss" | "kulu" => Some(AccountType::Expense),
        _ => None,
    }
}

fn parse_tlk_account_type(s: &str) -> AccountType {
    try_parse_tlk_account_type(s).unwrap_or(AccountType::Expense)
}

fn bad_date() -> ImportError {
    ImportError::TlkStructure("tiedostossa on virheellinen päivä".into())
}

fn parse_sexp_date(node: &Sexp) -> Result<NaiveDate, ImportError> {
    let list = node.as_list().ok_or_else(bad_date)?;
    if list.len() != 4 || list[0].as_str() != Some("date") {
        return Err(bad_date());
    }
    // Checked conversions: an `as` cast would silently wrap e.g. year 4294969322 to 2026.
    let y = list[1]
        .as_int()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| (1900..=2200).contains(v))
        .ok_or_else(bad_date)?;
    let m = list[2]
        .as_int()
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(bad_date)?;
    let d = list[3]
        .as_int()
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(bad_date)?;
    NaiveDate::from_ymd_opt(y, m, d).ok_or_else(bad_date)
}

fn bad_amount() -> ImportError {
    ImportError::TlkStructure("tiedostossa on virheellinen summa".into())
}

fn parse_sexp_money(node: &Sexp) -> Result<Decimal, ImportError> {
    let list = node.as_list().ok_or_else(bad_amount)?;
    if list.len() != 2 || list[0].as_str() != Some("money") {
        return Err(bad_amount());
    }
    let cents = list[1].as_int().ok_or_else(bad_amount)?;
    let amount = from_cents(cents);
    if amount.abs() > MAX_EUR_AMOUNT {
        return Err(ImportError::TlkStructure(format!(
            "summa {amount} on liian suuri"
        )));
    }
    Ok(amount)
}

fn parse_document_node(
    node: &Sexp,
    fallback_no: &mut u64,
) -> Result<Option<TlkDocument>, ImportError> {
    let Some(list) = node.as_list() else {
        return Ok(None);
    };
    let Some(tag) = list.first().and_then(Sexp::as_str) else {
        return Ok(None);
    };
    if !matches!(tag, "document" | "voucher" | "event" | "receipt" | "tosite") {
        return Ok(None);
    }

    let mut original_number: Option<u64> = None;
    let mut date: Option<NaiveDate> = None;
    let mut description = String::new();
    let mut lines = Vec::new();

    for item in &list[1..] {
        match item {
            Sexp::Int(n) if original_number.is_none() && *n >= 0 => {
                original_number = Some(*n as u64);
            }
            Sexp::Str(s) if description.is_empty() => {
                description = s.clone();
            }
            Sexp::List(sub) => match sub.first().and_then(Sexp::as_str) {
                Some("date") => {
                    date = Some(parse_sexp_date(item)?);
                }
                Some("entry" | "posting" | "line" | "vienti") => {
                    lines.push(parse_tagged_entry_line(sub)?);
                }
                // Nested list of entries:
                // - Authentic Tappio: `((1931 (money 14)) (8100 (money -14)))`
                // - Tagged list: `((entry "1910" (money 5000)) ...)`
                _ => {
                    for maybe_entry in sub {
                        if let Some(el) = maybe_entry.as_list() {
                            if matches!(
                                el.first().and_then(Sexp::as_str),
                                Some("entry" | "posting" | "line" | "vienti")
                            ) {
                                lines.push(parse_tagged_entry_line(el)?);
                            } else if is_tappio_money_pair(el) {
                                lines.push(parse_tappio_money_pair(el)?);
                            }
                        }
                    }
                }
            },
            _ => {}
        }
    }

    let doc_no = original_number.unwrap_or_else(|| {
        let n = *fallback_no;
        *fallback_no += 1;
        n
    });
    let date = date
        .ok_or_else(|| ImportError::TlkStructure(format!("tositteelta #{doc_no} puuttuu päivä")))?;

    Ok(Some(TlkDocument {
        original_number: doc_no,
        date,
        description,
        lines,
    }))
}

/// Checks whether a list is an authentic Tappio posting pair: `(<account_code> (money <cents>))`.
fn is_tappio_money_pair(el: &[Sexp]) -> bool {
    el.len() >= 2
        && el[1]
            .as_list()
            .and_then(|m| m.first())
            .and_then(Sexp::as_str)
            == Some("money")
}

fn parse_tappio_money_pair(el: &[Sexp]) -> Result<TlkEntryLine, ImportError> {
    let account_code = match &el[0] {
        Sexp::Int(n) => n.to_string(),
        Sexp::Str(s) | Sexp::Symbol(s) => s.trim().to_string(),
        _ => {
            return Err(ImportError::TlkStructure(
                "tositteen viennissä on virheellinen tilinumero".into(),
            ))
        }
    };
    let signed_amount = parse_sexp_money(&el[1])?;
    let (side, amount) = if signed_amount.is_sign_negative() {
        (Side::Credit, signed_amount.abs())
    } else {
        (Side::Debit, signed_amount)
    };
    let description = el.get(2).and_then(Sexp::as_str).map(str::to_string);
    Ok(TlkEntryLine {
        account_code,
        side,
        amount,
        description,
    })
}

fn parse_tagged_entry_line(sub: &[Sexp]) -> Result<TlkEntryLine, ImportError> {
    if sub.len() < 3 {
        return Err(ImportError::TlkStructure(
            "viennistä puuttuu tilinumero tai summa".into(),
        ));
    }
    let account_code = match &sub[1] {
        Sexp::Int(n) => n.to_string(),
        Sexp::Str(s) | Sexp::Symbol(s) => s.trim().to_string(),
        _ => {
            return Err(ImportError::TlkStructure(
                "viennissä on virheellinen tilinumero".into(),
            ))
        }
    };
    let signed_amount = parse_sexp_money(&sub[2])?;
    let (side, amount) = if signed_amount.is_sign_negative() {
        (Side::Credit, signed_amount.abs())
    } else {
        (Side::Debit, signed_amount)
    };
    let description = sub.get(3).and_then(Sexp::as_str).map(str::to_string);
    Ok(TlkEntryLine {
        account_code,
        side,
        amount,
        description,
    })
}

fn infer_report_group(code: &str, ty: AccountType) -> ReportGroup {
    let prefix = code.chars().take(2).collect::<String>();
    match (ty, prefix.as_str()) {
        (AccountType::Asset, "10" | "11" | "12" | "13" | "14") => ReportGroup::FixedAssets,
        (AccountType::Asset, "15") => ReportGroup::Inventory,
        (AccountType::Asset, "16" | "17" | "18") => ReportGroup::Receivables,
        (AccountType::Asset, "19") => ReportGroup::CashAndBank,
        (AccountType::Equity, _) => ReportGroup::Equity,
        (AccountType::Liability, "25" | "26" | "27") => ReportGroup::LongTermLiabilities,
        (AccountType::Liability, _) => ReportGroup::ShortTermLiabilities,
        (AccountType::Revenue, "34" | "38" | "39") => ReportGroup::OtherOperatingIncome,
        (AccountType::Revenue, "80" | "81" | "90" | "91" | "92") => {
            ReportGroup::FinancialIncomeAndExpenses
        }
        (AccountType::Revenue, _) => ReportGroup::Revenue,
        (
            AccountType::Expense,
            "40" | "41" | "42" | "43" | "44" | "45" | "46" | "47" | "48" | "49",
        ) => ReportGroup::MaterialsAndServices,
        (
            AccountType::Expense,
            "50" | "51" | "52" | "53" | "54" | "55" | "56" | "57" | "58" | "59" | "60" | "61"
            | "62" | "63" | "64" | "65" | "66" | "67",
        ) => ReportGroup::PersonnelExpenses,
        (AccountType::Expense, "68" | "69") => ReportGroup::Depreciation,
        (AccountType::Expense, "80" | "81" | "82" | "83" | "84" | "95") => {
            ReportGroup::FinancialIncomeAndExpenses
        }
        (AccountType::Expense, "94" | "99") => ReportGroup::IncomeTaxes,
        (AccountType::Expense, _) => ReportGroup::OtherOperatingExpenses,
        (AccountType::Asset, _) => ReportGroup::CashAndBank,
    }
}
