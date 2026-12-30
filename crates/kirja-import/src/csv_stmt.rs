use std::collections::HashMap;
use std::str::FromStr;

use chrono::NaiveDate;
use encoding_rs::WINDOWS_1252;
use kirja_core::{
    canonical_reference_keys, compute_vat_from_net, format_fi_eur, match_reference_to_open_invoice,
    normalize_eur, one_line, search_key, shorten, split_gross_to_net_and_vat, vat_code_for_rate,
    Account, AccountType, Invoice, InvoicePaymentMatch, InvoiceToPay, MatchConfidence,
    OutgoingPayment, PayrollPayables, PayrollPaymentMatch, PayrollPaymentOutcome,
    PossibleDuplicate, Side, SimplePosting, StatementRow, StatementVoucher, VatCode, VatDirection,
    Voucher, VoucherDraft, VoucherHistory, VoucherLineDraft, MAX_VOUCHER_DESCRIPTION_CHARS,
    MAX_VOUCHER_REFERENCE_CHARS, PARTIAL_PAYMENT_PREFIX,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{CamtDirection, CamtMappingRule, ImportError};

/// Summary returned when inspecting a bank statement CSV file before mapping/importing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvInspection {
    /// Auto-detected (or explicitly chosen) column delimiter (`';'`, `','`, or `'\t'`).
    pub delimiter: char,
    /// Detected character encoding (`"UTF-8"` or `"Windows-1252"`).
    pub encoding: String,
    /// Whether the first non-empty row was treated as column headers.
    pub has_header: bool,
    /// Column headers (or synthetic `"Sarake 1"`, `"Sarake 2"`, ... when `has_header == false`).
    pub headers: Vec<String>,
    /// Up to 5 sample data rows for visual confirmation of column mapping.
    pub sample_rows: Vec<Vec<String>>,
    /// Total number of data rows (excluding the header row when `has_header == true`).
    pub total_rows: usize,
    /// Best-effort auto-detected column mapping for Finnish and international bank CSVs.
    pub suggested_mapping: CsvColumnMapping,
}

/// User-configurable column mapping for importing any bank's CSV statement format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvColumnMapping {
    /// Column index (0-based) containing the booking/entry date (required).
    pub date_column: usize,
    /// Column index containing a signed monetary amount (positive = incoming, negative = outgoing).
    pub amount_column: Option<usize>,
    /// Optional column index containing outgoing (debit) amounts when split into two columns.
    pub debit_column: Option<usize>,
    /// Optional column index containing incoming (credit) amounts when split into two columns.
    pub credit_column: Option<usize>,
    /// Optional column index containing direction indicator (`CRDT`/`DBIT`, `Pano`/`Otto`, `+`/`-`).
    pub direction_column: Option<usize>,
    /// Optional column index containing counterparty name (*Saaja/Maksaja*).
    pub counterparty_column: Option<usize>,
    /// Optional column index containing message / description (*Viesti* / *Selite*).
    pub description_column: Option<usize>,
    /// Optional column index containing transaction type (*Tapahtumalaji* / *Selitys*).
    pub transaction_type_column: Option<usize>,
    /// Optional column index containing payment reference (*Viite* / *Viitenumero*).
    pub reference_column: Option<usize>,
    /// Whether the first non-empty row is a header row.
    pub has_header: bool,
    /// Explicit delimiter override; `None` auto-detects `';'`, `','`, or `'\t'`.
    pub delimiter: Option<char>,
}

impl Default for CsvColumnMapping {
    fn default() -> Self {
        Self {
            date_column: 0,
            amount_column: Some(1),
            debit_column: None,
            credit_column: None,
            direction_column: None,
            counterparty_column: None,
            description_column: None,
            transaction_type_column: None,
            reference_column: None,
            has_header: true,
            delimiter: None,
        }
    }
}

/// A single transaction parsed from a bank statement CSV row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvEntry {
    /// 1-based row number in the CSV file (counting the header row as row 1 when present).
    pub row_number: usize,
    pub entry_date: NaiveDate,
    /// Strictly positive absolute monetary amount in EUR.
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    /// `Crdt` = incoming money (positive), `Dbit` = outgoing money (negative).
    pub direction: CamtDirection,
    pub counterparty_name: Option<String>,
    pub description: Option<String>,
    pub transaction_type: Option<String>,
    pub reference_number: Option<String>,
}

/// Information about a CSV data row that could not be converted into a transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvSkippedRow {
    pub row_number: usize,
    pub reason: String,
    pub raw_preview: String,
}

/// Parsed CSV bank statement with valid entries and transparently reported skipped rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvStatement {
    pub delimiter: char,
    pub encoding: String,
    pub headers: Vec<String>,
    pub entries: Vec<CsvEntry>,
    pub skipped_rows: Vec<CsvSkippedRow>,
}

/// Default account and VAT settings used to stage CSV transactions for review
/// (inspired by Tappio's `import-statement` workflow).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvImportDefaults {
    /// Bank account code in the chart of accounts (e.g. `"1910"`).
    pub bank_account: String,
    /// Default contra account for incoming (positive / credit) transactions (e.g. `"3000"` or `"2990"`).
    pub credit_account: String,
    /// Default contra account for outgoing (negative / debit) transactions (e.g. `"4000"` or `"2990"`).
    pub debit_account: String,
    /// Purchase VAT receivable account code (e.g. `"1763"`).
    pub vat_debit_account: String,
    /// Sales VAT payable account code (e.g. `"2939"`).
    pub vat_credit_account: String,
    /// Default VAT percentage applied to staged transactions (e.g. `"0"` or `"25.5"`).
    #[serde(with = "rust_decimal::serde::str")]
    pub default_vat_rate: Decimal,
    /// Optional keyword-to-contra-account auto-classification rules.
    #[serde(default)]
    pub rules: Vec<CamtMappingRule>,
}

impl Default for CsvImportDefaults {
    fn default() -> Self {
        Self {
            bank_account: "1910".into(),
            credit_account: "2990".into(),
            debit_account: "2990".into(),
            vat_debit_account: "1763".into(),
            vat_credit_account: "2939".into(),
            default_vat_rate: Decimal::ZERO,
            rules: Vec::new(),
        }
    }
}

/// The voucher that [`suggest_accounts_from_history`] took an account from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryVoucher {
    /// Such as `MU-0012`.
    pub voucher: String,
    pub entry_date: NaiveDate,
    pub description: String,
}

/// An editable staged bank transaction of a CSV or CAMT.053 statement, ready for user review before
/// committing as an immutable voucher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvStagingEvent {
    /// Row of the CSV file, or number of the CAMT.053 entry, counted from 1.
    pub row_number: usize,
    /// Display summary of the original bank transaction (e.g. `"TILISIIRTO · Elisa Oyj"`).
    pub transaction_label: String,
    /// `Crdt` = incoming money, `Dbit` = outgoing money.
    pub direction: CamtDirection,
    pub entry_date: NaiveDate,
    /// Gross (VAT-inclusive) EUR amount (> 0).
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_amount: Decimal,
    /// VAT percentage (e.g. `0`, `10`, `14`, `24`, `25.5`).
    #[serde(with = "rust_decimal::serde::str")]
    pub vat_rate: Decimal,
    /// Optional explicit VAT code (e.g. `"ALV255"`, `"OSTO255"`); inferred from `(direction, vat_rate)` when `None`.
    pub vat_code: Option<String>,
    /// Credit account (*Lähdetili*): bank account for outgoing payments, revenue/contra for incoming payments.
    pub source_account: String,
    /// Debit account (*Kohdetili*): expense/contra for outgoing payments, bank account for incoming payments.
    pub target_account: String,
    /// Optional VAT ledger account (*ALV-tili*, e.g. `"1763"` or `"2939"`), required when `vat_rate > 0`.
    pub vat_account: Option<String>,
    /// Voucher description (*Selite*).
    pub description: String,
    /// Optional payment reference (*Viite*).
    pub reference: Option<String>,
    /// Populated when an incoming credit row exactly matches an open (`Issued`) sales invoice.
    #[serde(default)]
    pub matched_invoice_id: Option<String>,
    /// [`Invoice::payment_basis`] when the invoice was matched.
    #[serde(default)]
    pub matched_invoice_basis: Option<String>,
    /// The lines that invoicing would book the payment with. They replace the accounts and VAT rate
    /// of the row, unless the user changes those.
    #[serde(default)]
    pub matched_invoice_lines: Option<Vec<VoucherLineDraft>>,
    /// The row's own accounts and VAT rate can't express `matched_invoice_lines`, for example because
    /// the invoice has several VAT rates. Without the lines the row doesn't pay the invoice.
    #[serde(default)]
    pub needs_invoice_lines: bool,
    /// The booked invoice whose reference the row has, if the amount differs. The row pays its
    /// receivable and leaves the invoice open.
    #[serde(default)]
    pub partial_invoice_id: Option<String>,
    /// Matched invoice number for UI/CLI display.
    #[serde(default)]
    pub matched_invoice_number: Option<i64>,
    /// Matched invoice buyer name for UI/CLI display.
    #[serde(default)]
    pub matched_invoice_buyer: Option<String>,
    /// Confidence of reference match (`exact` vs. `reference_amount_mismatch`).
    #[serde(default)]
    pub matched_invoice_confidence: Option<MatchConfidence>,
    /// `row_number` of the row that got the invoice which this row pays too, with the same reference
    /// and amount. If that row is left out, the invoice is for this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_payment_as: Option<usize>,
    /// Open payroll liabilities that this outgoing payment settles.
    #[serde(default)]
    pub matched_payroll: Option<PayrollPaymentMatch>,
    /// Human-readable Finnish match status note.
    #[serde(default)]
    pub match_note: Option<String>,
    /// Payer or payee and message on the statement. A match changes `description` but not this.
    #[serde(default)]
    pub statement_text: String,
    /// The committed voucher that may already have booked this transaction.
    #[serde(default)]
    pub possible_duplicate: Option<PossibleDuplicate>,
    /// The earlier voucher that the contra account and VAT were taken from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_voucher: Option<HistoryVoucher>,
    /// The latest voucher of the seller is an invoice booked to a liability, so this payment may be
    /// for it. Its cost must not be booked again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub may_pay_booked_invoice: bool,
    /// Why the row can't be booked as it is, if it can't.
    #[serde(default)]
    pub blocked: Option<String>,
    /// A keyword rule chose the contra account, even if it is the default one.
    #[serde(skip)]
    pub is_account_from_rule: bool,
    /// The statement has no payer, payee or message, so `statement_text` is only the type of the
    /// transaction.
    #[serde(skip)]
    pub is_text_only_type: bool,
    /// `reference` is the bank's own archive number and not a payment reference.
    #[serde(skip)]
    pub is_archive_reference: bool,
    /// The open invoice whose reference the row has, also if the amount differs.
    #[serde(skip)]
    pub invoice_match: Option<InvoicePaymentMatch>,
}

impl CsvStatement {
    /// Convert parsed CSV entries into editable `CsvStagingEvent` rows using `defaults`.
    pub fn to_staging_events(&self, defaults: &CsvImportDefaults) -> Vec<CsvStagingEvent> {
        self.entries
            .iter()
            .map(|entry| {
                let counterparty = entry
                    .counterparty_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let tx_type = entry
                    .transaction_type
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let msg = entry
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let transaction_label = match (tx_type, counterparty) {
                    (Some(t), Some(c)) if !t.eq_ignore_ascii_case(c) => format!("{t} · {c}"),
                    (Some(t), _) => t.to_string(),
                    (None, Some(c)) => c.to_string(),
                    (None, None) => match entry.direction {
                        CamtDirection::Crdt => "Saapuva maksu".into(),
                        CamtDirection::Dbit => "Lähtevä maksu".into(),
                    },
                };

                let description = match (counterparty, msg) {
                    (Some(c), Some(m)) if !c.eq_ignore_ascii_case(m) => format!("{c} — {m}"),
                    (Some(c), _) => c.to_string(),
                    (None, Some(m)) => m.to_string(),
                    (None, None) => tx_type.unwrap_or("Pankkitapahtuma").to_string(),
                };

                let haystack = format!(
                    "{} {} {} {}",
                    counterparty.unwrap_or(""),
                    msg.unwrap_or(""),
                    tx_type.unwrap_or(""),
                    entry.reference_number.as_deref().unwrap_or("")
                );
                defaults.staging_event(StagedTransaction {
                    row_number: entry.row_number,
                    transaction_label,
                    direction: entry.direction,
                    entry_date: entry.entry_date,
                    amount: entry.amount,
                    text: description,
                    reference: entry.reference_number.clone(),
                    is_archive_reference: false,
                    is_text_only_type: counterparty.is_none() && msg.is_none(),
                    searched_text: haystack,
                })
            })
            .collect()
    }
}

/// A bank transaction of any statement format, before it has accounts.
pub(crate) struct StagedTransaction {
    pub row_number: usize,
    pub transaction_label: String,
    pub direction: CamtDirection,
    pub entry_date: NaiveDate,
    pub amount: Decimal,
    pub text: String,
    pub reference: Option<String>,
    pub is_archive_reference: bool,
    pub is_text_only_type: bool,
    /// Where the keywords of the rules are looked for.
    pub searched_text: String,
}

impl CsvImportDefaults {
    pub(crate) fn staging_event(&self, tx: StagedTransaction) -> CsvStagingEvent {
        let searched_text = search_key(&tx.searched_text);
        let rule_contra = self
            .rules
            .iter()
            .find(|r| {
                let kw = search_key(r.keyword.trim());
                !kw.is_empty() && searched_text.contains(&kw)
            })
            .map(|r| r.contra_account.clone());
        let is_account_from_rule = rule_contra.is_some();
        let bank_account = self.bank_account.trim().to_string();
        let (source_account, target_account, vat_account) = match tx.direction {
            // Incoming money: Credit revenue/contra (source), Debit bank (target)
            CamtDirection::Crdt => (
                rule_contra.unwrap_or_else(|| self.credit_account.clone()),
                bank_account,
                &self.vat_credit_account,
            ),
            // Outgoing money: Credit bank (source), Debit expense/contra (target)
            CamtDirection::Dbit => (
                bank_account,
                rule_contra.unwrap_or_else(|| self.debit_account.clone()),
                &self.vat_debit_account,
            ),
        };
        // The other party and the message together can be too long.
        let text = shorten(&tx.text, MAX_VOUCHER_DESCRIPTION_CHARS);
        CsvStagingEvent {
            row_number: tx.row_number,
            transaction_label: tx.transaction_label,
            direction: tx.direction,
            entry_date: tx.entry_date,
            gross_amount: tx.amount,
            vat_rate: self.default_vat_rate,
            vat_code: None,
            source_account,
            target_account,
            vat_account: (self.default_vat_rate > Decimal::ZERO).then(|| vat_account.clone()),
            statement_text: text.clone(),
            description: text,
            reference: tx
                .reference
                .map(|r| shorten(&r, MAX_VOUCHER_REFERENCE_CHARS)),
            matched_invoice_id: None,
            matched_invoice_basis: None,
            matched_invoice_lines: None,
            needs_invoice_lines: false,
            partial_invoice_id: None,
            matched_invoice_number: None,
            matched_invoice_buyer: None,
            matched_invoice_confidence: None,
            same_payment_as: None,
            matched_payroll: None,
            match_note: None,
            possible_duplicate: None,
            history_voucher: None,
            may_pay_booked_invoice: false,
            blocked: None,
            is_account_from_rule,
            is_archive_reference: tx.is_archive_reference,
            is_text_only_type: tx.is_text_only_type,
            invoice_match: None,
        }
    }
}

/// The bank transactions of `events`, in the same order, for finding the ones that are already in
/// the ledger. Call this before matching invoices or payroll.
pub fn csv_statement_rows(events: &[CsvStagingEvent], bank_account: &str) -> Vec<StatementRow> {
    events
        .iter()
        .map(|ev| StatementRow {
            bank_account: bank_account.trim().to_string(),
            date: ev.entry_date,
            amount: match ev.direction {
                CamtDirection::Crdt => ev.gross_amount,
                CamtDirection::Dbit => -ev.gross_amount,
            },
            reference: ev.reference.clone(),
            is_archive_reference: ev.is_archive_reference,
            text: ev.statement_text.clone(),
        })
        .collect()
}

/// Mark the events that may already be booked: the duplicates found for [`csv_statement_rows`].
/// Do this before matching, so that they don't take the invoice or payroll match of a new payment.
pub fn mark_csv_duplicates(events: &mut [CsvStagingEvent], duplicates: Vec<PossibleDuplicate>) {
    for d in duplicates {
        if let Some(ev) = events.get_mut(d.index) {
            ev.possible_duplicate = Some(d);
        }
    }
}

/// Annotate incoming (`Crdt`) CSV or CAMT.053 staging events by matching payment references against open
/// (`Issued`) sales invoices.
///
/// On an exact reference + amount match, `matched_invoice_lines` gets the postings that invoicing
/// makes for the payment, and `matched_invoice_id` is set so committing closes the invoice. If only
/// the amount differs, an accrual-booked invoice routes `source_account` to its receivable account.
/// Returns the number of exact invoice matches found.
pub fn annotate_csv_events_with_open_invoices(
    events: &mut [CsvStagingEvent],
    open_invoices: &[Invoice],
    vat_codes: &[VatCode],
    default_vat_payable_account: &str,
) -> usize {
    let vat_codes: HashMap<String, VatCode> = vat_codes
        .iter()
        .map(|v| (v.code.clone(), v.clone()))
        .collect();
    let mut invoices_by_key: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, inv) in open_invoices.iter().enumerate() {
        for key in canonical_reference_keys(&inv.reference_number) {
            invoices_by_key.entry(key).or_default().push(idx);
        }
    }

    // The invoices that are already matched, with the row.
    let mut consumed: HashMap<String, usize> = HashMap::new();
    let mut exact_matches = 0usize;

    // A payment that may already be booked must not take the invoice of a new one.
    let (new, booked): (Vec<_>, Vec<_>) = events
        .iter_mut()
        .partition(|ev| ev.possible_duplicate.is_none());
    for ev in new.into_iter().chain(booked) {
        if ev.direction != CamtDirection::Crdt || ev.is_archive_reference {
            continue;
        }
        let Some(ref ref_no) = ev.reference else {
            continue;
        };
        let mut candidate_indices: Vec<usize> = Vec::new();
        for key in canonical_reference_keys(ref_no) {
            if let Some(indices) = invoices_by_key.get(&key) {
                candidate_indices.extend_from_slice(indices);
            }
        }
        if candidate_indices.is_empty() {
            continue;
        }
        candidate_indices.sort_unstable();
        candidate_indices.dedup();
        let (matched, remaining): (Vec<Invoice>, Vec<Invoice>) = candidate_indices
            .into_iter()
            .map(|i| open_invoices[i].clone())
            .partition(|inv| consumed.contains_key(&inv.id));
        if remaining.is_empty() {
            ev.same_payment_as = match_reference_to_open_invoice(ref_no, ev.gross_amount, &matched)
                .filter(|m| m.confidence == MatchConfidence::Exact)
                .and_then(|m| consumed.get(&m.invoice_id).copied());
            continue;
        }

        let Some(m) = match_reference_to_open_invoice(ref_no, ev.gross_amount, &remaining) else {
            continue;
        };

        ev.matched_invoice_number = Some(m.invoice_number);
        ev.matched_invoice_buyer = Some(m.buyer_name.clone());
        ev.matched_invoice_confidence = Some(m.confidence);
        if m.is_accrual_booked {
            ev.source_account = m.receivable_account_code.clone();
            ev.vat_rate = Decimal::ZERO;
            ev.vat_code = None;
            ev.vat_account = None;
        }

        match m.confidence {
            MatchConfidence::Exact => {
                let Some(inv) = remaining.iter().find(|i| i.id == m.invoice_id) else {
                    continue;
                };
                consumed.insert(m.invoice_id.clone(), ev.row_number);
                exact_matches += 1;
                ev.matched_invoice_id = Some(m.invoice_id.clone());
                ev.matched_invoice_basis = Some(m.payment_basis.clone());
                ev.needs_invoice_lines = !inv.payment_fits_one_row();
                if !m.is_accrual_booked {
                    // The row's own fields, for when the user changes some of them.
                    let sale = inv.lines.iter().find(|l| l.line_net > Decimal::ZERO);
                    match sale.filter(|_| !ev.needs_invoice_lines) {
                        Some(line) => {
                            ev.source_account = line.account_code.clone();
                            ev.vat_rate = line.vat_rate;
                            ev.vat_code = line.vat_code.clone();
                        }
                        None => {
                            ev.vat_rate = Decimal::ZERO;
                            ev.vat_code = None;
                            ev.vat_account = None;
                        }
                    }
                }
                ev.description = shorten(
                    &format!("Maksusuoritus {} — {}", inv.display_title(), inv.buyer_name),
                    MAX_VOUCHER_DESCRIPTION_CHARS,
                );
                ev.reference = Some(inv.reference_number.clone());
                let payment = inv.build_payment_voucher_draft(
                    "",
                    ev.entry_date,
                    &ev.target_account,
                    &vat_codes,
                    default_vat_payable_account,
                    "",
                );
                match payment {
                    Ok(payment) => {
                        let mut lines = payment.lines;
                        for line in &mut lines {
                            line.amount.rescale(2);
                        }
                        ev.matched_invoice_lines = Some(lines);
                    }
                    // The sale is already on the bank account. Keep the match: without it the
                    // payment would be booked as new income. The ledger refuses it and tells the
                    // user what to do.
                    Err(_) if inv.check_payment_account(&ev.target_account).is_err() => {}
                    // No lines: the row can't be booked.
                    Err(_) => ev.matched_invoice_lines = Some(Vec::new()),
                }
                ev.match_note = Some(if m.is_accrual_booked {
                    format!(
                        "Täsmäytetty: Lasku #{} ({}) → tili {}",
                        m.invoice_number, m.buyer_name, m.receivable_account_code
                    )
                } else {
                    format!(
                        "Täsmäytetty (maksuperuste): Lasku #{} ({})",
                        m.invoice_number, m.buyer_name
                    )
                });
            }
            MatchConfidence::ReferenceAmountMismatch => {
                ev.partial_invoice_id = m.is_accrual_booked.then(|| m.invoice_id.clone());
                let sign = if m.amount_difference.is_sign_positive() {
                    "+"
                } else {
                    ""
                };
                ev.description = shorten(
                    &format!(
                        "{PARTIAL_PAYMENT_PREFIX}{} — {}",
                        m.invoice_number, m.buyer_name
                    ),
                    MAX_VOUCHER_DESCRIPTION_CHARS,
                );
                ev.match_note = Some(format!(
                    "Viite täsmää laskuun #{} ({}), mutta summa eroaa ({}{} €)",
                    m.invoice_number,
                    m.buyer_name,
                    sign,
                    format_fi_eur(m.amount_difference)
                ));
            }
        }
        ev.invoice_match = Some(m);
    }

    exact_matches
}

/// Match outgoing (`Dbit`) staging events to open payroll liabilities. A match overrides
/// the default account, and one payment can be split over several liability accounts. An account set
/// by a keyword rule is kept unless the match debits it.
/// Events with VAT are purchases and are never matched, and neither are payments that may already be
/// booked.
/// Returns the number of matches.
pub fn annotate_csv_events_with_payroll(
    events: &mut [CsvStagingEvent],
    payables: &mut PayrollPayables,
) -> usize {
    let outgoing: Vec<usize> = (0..events.len())
        .filter(|&i| {
            let ev = &events[i];
            ev.direction == CamtDirection::Dbit
                && ev.vat_rate.is_zero()
                && ev.possible_duplicate.is_none()
        })
        .collect();
    let payments: Vec<_> = outgoing
        .iter()
        .map(|&i| OutgoingPayment {
            date: events[i].entry_date,
            amount: events[i].gross_amount,
            fallback_account: Some(events[i].target_account.trim()),
            is_account_chosen: events[i].is_account_from_rule,
        })
        .collect();
    let outcomes = payables.match_payments(&payments);
    let mut matches = 0;
    for (i, outcome) in outgoing.into_iter().zip(outcomes) {
        let ev = &mut events[i];
        match outcome {
            PayrollPaymentOutcome::NoMatch => {}
            PayrollPaymentOutcome::Ambiguous => {
                ev.match_note = Some(PAYROLL_AMBIGUOUS_NOTE.into());
            }
            PayrollPaymentOutcome::Matched(m) => {
                if let Some(first) = m.lines.first() {
                    ev.target_account = first.account_code.clone();
                }
                ev.vat_rate = Decimal::ZERO;
                ev.vat_code = None;
                ev.vat_account = None;
                ev.description = shorten(&m.payment_description(), MAX_VOUCHER_DESCRIPTION_CHARS);
                ev.match_note = Some(m.note());
                ev.matched_payroll = Some(m);
                matches += 1;
            }
        }
    }
    matches
}

/// *Selvittelytili*, for transactions that are yet to be classified.
const UNCLASSIFIED_ACCOUNT: &str = "2990";

/// How many new transactions got an account from [`suggest_accounts_from_history`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistorySuggestions {
    pub suggested: usize,
    /// Those without an account, or on [`UNCLASSIFIED_ACCOUNT`]: the user has to choose it.
    pub open: usize,
}

/// Take the contra account and VAT of each row from the latest of `vouchers` that books a payment
/// of the same seller or buyer, in the same direction, on `bank_account`. Call this last: rows with
/// an account from a keyword rule, an invoice or payroll are left as they are.
///
/// Payments that may already be booked get a suggestion but are not counted.
pub fn suggest_accounts_from_history(
    events: &mut [CsvStagingEvent],
    vouchers: &[Voucher],
    accounts: &[Account],
    vat_codes: &[VatCode],
    bank_account: &str,
) -> HistorySuggestions {
    let bank_account = bank_account.trim();
    // An earlier invoice booked to a liability has no bank account. Its cost must not be booked
    // again when it is paid.
    let paid_on = |side| {
        VoucherHistory::new(vouchers, accounts, move |v| {
            SimplePosting::of(v, side).is_some_and(|p| {
                p.payment.account_code == bank_account && p.contra.account_code != bank_account
            })
        })
    };
    let (outgoing, incoming) = (paid_on(Side::Credit), paid_on(Side::Debit));
    let all = VoucherHistory::new(vouchers, accounts, |v| !v.lines.is_empty());
    let is_liability = |code: &str| {
        (accounts.iter()).any(|a| a.code == code && a.account_type == AccountType::Liability)
    };
    let mut found = HistorySuggestions::default();
    for ev in events {
        let has_account = ev.is_account_from_rule
            || ev.matched_invoice_confidence.is_some()
            || ev.same_payment_as.is_some()
            || ev.matched_payroll.is_some()
            // Several payroll liabilities fit.
            || ev.match_note.is_some();
        if has_account {
            continue;
        }
        let (history, side) = match ev.direction {
            CamtDirection::Dbit => (&outgoing, Side::Credit),
            CamtDirection::Crdt => (&incoming, Side::Debit),
        };
        // If the latest voucher of the seller isn't paid from the bank, this row may be its payment.
        // An earlier purchase is then a wrong model, but an earlier payment of the same liability
        // is a good one.
        let may_pay_invoice = |v: &Voucher| {
            all.latest_of_party(&ev.statement_text).is_some_and(|last| {
                let on = |account: &str| last.lines.iter().any(|l| l.account_code == account);
                let pays_it = SimplePosting::of(v, side).is_some_and(|p| {
                    last.lines
                        .iter()
                        .any(|l| l.side == side && l.account_code == p.contra.account_code)
                });
                !on(bank_account) && !pays_it
            })
        };
        let earlier = history
            .find(&ev.statement_text)
            .filter(|_| !ev.is_text_only_type)
            .filter(|v| !may_pay_invoice(v));
        ev.may_pay_booked_invoice = ev.direction == CamtDirection::Dbit
            && all.latest_of_party(&ev.statement_text).is_some_and(|last| {
                (last.lines.iter()).any(|l| l.side == Side::Credit && is_liability(&l.account_code))
            });
        if let Some(v) = earlier {
            ev.book_like(v, side, vat_codes);
        }
        if ev.possible_duplicate.is_none() {
            let contra = match ev.direction {
                CamtDirection::Crdt => ev.source_account.trim(),
                CamtDirection::Dbit => ev.target_account.trim(),
            };
            if contra.is_empty() || contra == UNCLASSIFIED_ACCOUNT {
                found.open += 1;
            } else if ev.history_voucher.is_some() {
                found.suggested += 1;
            }
        }
    }
    found
}

const PAYROLL_AMBIGUOUS_NOTE: &str =
    "Summa sopii useaan avoimeen palkkavelkaan. Valitse tili itse.";

impl CsvStagingEvent {
    /// Take the contra account and VAT from `voucher`, unless they can't be used on the date of the
    /// row or are those the row already has.
    fn book_like(&mut self, voucher: &Voucher, payment_side: Side, vat_codes: &[VatCode]) {
        let Some(posting) = SimplePosting::of(voucher, payment_side) else {
            return;
        };
        let Ok(vat_code) = posting.vat_code_on(vat_codes, self.entry_date) else {
            return;
        };
        let contra = match self.direction {
            CamtDirection::Crdt => &mut self.source_account,
            CamtDirection::Dbit => &mut self.target_account,
        };
        let vat_rate = vat_code.map(|v| v.rate.normalize()).unwrap_or_default();
        if contra.trim() == posting.contra.account_code && self.vat_rate == vat_rate {
            return;
        }
        contra.clone_from(&posting.contra.account_code);
        self.vat_rate = vat_rate;
        self.vat_code = vat_code.map(|v| v.code.clone());
        self.vat_account = posting.vat.map(|l| l.account_code.clone());
        self.history_voucher = Some(HistoryVoucher {
            voucher: voucher.display_number(),
            entry_date: voucher.entry_date,
            description: voucher.description.clone(),
        });
    }

    /// The VAT code of `rate` for the direction of the payment, or `None` for 0 %.
    fn vat_code_of_rate<'a>(
        &self,
        rate: Decimal,
        vat_codes: &'a [VatCode],
    ) -> Result<Option<&'a VatCode>, ImportError> {
        let direction = match self.direction {
            CamtDirection::Crdt => VatDirection::Sales,
            CamtDirection::Dbit => VatDirection::Purchase,
        };
        vat_code_for_rate(vat_codes, direction, rate, self.entry_date).map_err(|source| {
            ImportError::CsvVatRate {
                row: self.row_number,
                source,
            }
        })
    }

    fn row_error(&self, message: impl Into<String>) -> ImportError {
        ImportError::CsvRow {
            row: self.row_number,
            message: message.into(),
        }
    }

    /// Convert this reviewed staging event into a balanced double-entry `VoucherDraft`.
    ///
    /// When `vat_rate > 0`, splits `gross_amount` into exact `(net, vat)` using
    /// `kirja_core::split_gross_to_net_and_vat` (`MidpointAwayFromZero`) so `net + vat == gross_amount`,
    /// tags the net line with the matching `VatCode` from `vat_codes`, and posts the VAT portion to
    /// `vat_account`. A rate without a matching code is refused.
    pub fn to_voucher_draft(
        &self,
        fiscal_year_id: &str,
        series_code: &str,
        vat_codes: &[VatCode],
    ) -> Result<VoucherDraft, ImportError> {
        let gross = normalize_eur(self.gross_amount)
            .map_err(|_| ImportError::InvalidDecimal(self.gross_amount.to_string()))?;
        if gross <= Decimal::ZERO {
            return Err(self.row_error(format!(
                "Summa on {gross}. Sen on oltava suurempi kuin nolla."
            )));
        }
        if self.vat_rate < Decimal::ZERO {
            return Err(self.row_error("ALV-prosentti ei voi olla negatiivinen."));
        }

        let source = self.source_account.trim();
        let target = self.target_account.trim();
        if let Some(ref lines) = self.matched_invoice_lines {
            // The first line debits the bank account with the payment.
            let is_payment = self.direction == CamtDirection::Crdt
                && lines.len() > 1
                && lines.first().is_some_and(|l| {
                    l.side == Side::Debit && l.account_code == target && l.amount == gross
                });
            if !is_payment {
                return Err(self.row_error("Laskun maksun viennit eivät vastaa riviä."));
            }
            return self.voucher_with_lines(fiscal_year_id, series_code, lines.clone());
        }

        // The code of a matched invoice may have another rate, if an earlier version made it, or be
        // no longer in use.
        let explicit_code = self.vat_code.as_deref().map(str::trim).and_then(|code| {
            vat_codes.iter().find(|v| {
                v.is_active && v.code.eq_ignore_ascii_case(code) && v.rate == self.vat_rate
            })
        });
        let vat_code = match explicit_code {
            Some(code) => Some(code),
            None => self.vat_code_of_rate(self.vat_rate, vat_codes)?,
        };

        if source.is_empty() || target.is_empty() {
            return Err(self.row_error("Lähdetili tai kohdetili puuttuu."));
        }

        let lines = if let Some(ref m) = self.matched_payroll {
            if self.direction != CamtDirection::Dbit || !self.vat_rate.is_zero() {
                return Err(
                    self.row_error("Palkkamaksun on oltava tililtä lähtevä maksu ilman ALV:tä.")
                );
            }
            let mut lines = m
                .debit_lines(gross)
                .map_err(|e| self.row_error(e.to_string()))?;
            lines.push(VoucherLineDraft::credit(source, gross));
            lines
        } else if let Some(vc) = vat_code.filter(|vc| !vc.rate.is_zero()) {
            let (net, vat) = split_gross_to_net_and_vat(gross, self.vat_rate);
            if vat <= Decimal::ZERO || net <= Decimal::ZERO {
                vec![
                    VoucherLineDraft::debit(target, gross),
                    VoucherLineDraft::credit(source, gross),
                ]
            } else {
                let vat_acct = self
                    .vat_account
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(vc.vat_account_code.as_deref())
                    .ok_or_else(|| {
                        self.row_error("ALV-tili puuttuu. Valitse se, tai aseta ALV-prosentiksi 0.")
                    })?;

                let apply_vat_meta = |line: VoucherLineDraft| -> VoucherLineDraft {
                    let signed_vat = vc.direction.signed_amount(line.side, vat);
                    line.with_vat(vc.code.clone(), vc.rate, signed_vat)
                };

                match self.direction {
                    // Incoming payment (Sale): Debit bank (target) gross, Credit revenue (source) net + Credit VAT payable
                    CamtDirection::Crdt => vec![
                        VoucherLineDraft::debit(target, gross),
                        apply_vat_meta(VoucherLineDraft::credit(source, net)),
                        VoucherLineDraft::credit(vat_acct, vat),
                    ],
                    // Outgoing payment (Purchase): Debit expense (target) net + Debit VAT receivable, Credit bank (source) gross
                    CamtDirection::Dbit => vec![
                        apply_vat_meta(VoucherLineDraft::debit(target, net)),
                        VoucherLineDraft::debit(vat_acct, vat),
                        VoucherLineDraft::credit(source, gross),
                    ],
                }
            }
        } else {
            // A sale without VAT may still have a code, such as `ALV0`, for the VAT report.
            let contra = |line: VoucherLineDraft| match vat_code {
                Some(vc) => line.with_vat(vc.code.clone(), vc.rate, Decimal::ZERO),
                None => line,
            };
            let debit = VoucherLineDraft::debit(target, gross);
            let credit = VoucherLineDraft::credit(source, gross);
            match self.direction {
                CamtDirection::Crdt => vec![debit, contra(credit)],
                CamtDirection::Dbit => vec![contra(debit), credit],
            }
        };

        self.voucher_with_lines(fiscal_year_id, series_code, lines)
    }

    /// The voucher of this row and what it settles. `bank_account` is the account the statement is
    /// imported to.
    pub fn to_statement_voucher(
        &self,
        fiscal_year_id: &str,
        series_code: &str,
        vat_codes: &[VatCode],
        bank_account: &str,
    ) -> Result<StatementVoucher, ImportError> {
        let draft = self.to_voucher_draft(fiscal_year_id, series_code, vat_codes)?;
        Ok(self.statement_voucher(draft, bank_account))
    }

    /// `draft` with what this row settles.
    pub fn statement_voucher(&self, draft: VoucherDraft, bank_account: &str) -> StatementVoucher {
        let bank_row = StatementRow::from_draft(
            &draft,
            bank_account,
            self.direction == CamtDirection::Crdt,
            &self.statement_text,
        );
        let is_partial = self.matched_invoice_id.is_none();
        let invoice_id = self
            .matched_invoice_id
            .as_ref()
            .or(self.partial_invoice_id.as_ref());
        StatementVoucher {
            draft,
            // Without a basis the postings can't be checked, so they are refused as changed.
            invoice: invoice_id.map(|id| InvoiceToPay {
                id: id.clone(),
                basis: self.matched_invoice_basis.clone().unwrap_or_default(),
                is_partial,
            }),
            payroll: self.matched_payroll.clone(),
            bank_row,
        }
    }

    /// Build the voucher from lines the user has edited instead of the event's accounts and VAT
    /// rate. The VAT rate of a line comes from its VAT code. A line with only a rate gets the
    /// matching code, or is refused.
    pub fn to_voucher_draft_with_lines(
        &self,
        fiscal_year_id: &str,
        series_code: &str,
        mut lines: Vec<VoucherLineDraft>,
        vat_codes: &[VatCode],
    ) -> Result<VoucherDraft, ImportError> {
        if self.matched_payroll.is_some() {
            return Err(self
                .row_error("Rivi on täsmäytetty palkkoihin, joten sen vientejä ei voi muuttaa."));
        }
        for line in &mut lines {
            let kept_vat = line.vat_amount.take();
            let kept_rate = line.vat_rate.take().filter(|r| *r > Decimal::ZERO);
            let vat_code = match line.vat_code {
                Some(ref code) => Some(
                    vat_codes
                        .iter()
                        .find(|v| v.code == *code)
                        .ok_or_else(|| self.row_error(format!("ALV-koodia '{code}' ei ole.")))?,
                ),
                None => self.vat_code_of_rate(kept_rate.unwrap_or_default(), vat_codes)?,
            };
            let Some(vc) = vat_code else {
                continue;
            };
            line.vat_code = Some(vc.code.clone());
            let computed = compute_vat_from_net(line.amount, vc.rate);
            // VAT split from the gross amount can differ by a cent from VAT computed from the
            // net amount. Keep it, so that it still equals the VAT account's line.
            let vat = kept_vat
                .map(|v| v.abs())
                .filter(|v| {
                    v.checked_sub(computed)
                        .is_some_and(|d| d.abs() <= Decimal::new(1, 2))
                })
                .unwrap_or(computed);
            line.vat_rate = Some(vc.rate);
            line.vat_amount = Some(vc.direction.signed_amount(line.side, vat));
        }
        self.voucher_with_lines(fiscal_year_id, series_code, lines)
    }

    fn voucher_with_lines(
        &self,
        fiscal_year_id: &str,
        series_code: &str,
        lines: Vec<VoucherLineDraft>,
    ) -> Result<VoucherDraft, ImportError> {
        let desc = self.description.trim();
        if desc.is_empty() {
            return Err(self.row_error("Selite puuttuu."));
        }
        Ok(VoucherDraft {
            fiscal_year_id: fiscal_year_id.to_string(),
            series_code: series_code.to_string(),
            entry_date: self.entry_date,
            description: desc.to_string(),
            reference: self
                .reference
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            corrects_voucher_id: None,
            lines,
        })
    }
}

/// Decode raw CSV bytes as UTF-8 (stripping BOM if present) or fall back to Windows-1252.
pub fn decode_csv_bytes(bytes: &[u8]) -> (String, &'static str) {
    let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(utf8) = std::str::from_utf8(stripped) {
        (utf8.to_string(), "UTF-8")
    } else {
        let (decoded, _, _) = WINDOWS_1252.decode(bytes);
        (decoded.into_owned(), "Windows-1252")
    }
}

/// Inspect a raw CSV byte buffer to detect encoding, delimiter, headers, sample rows, and suggested column mapping.
pub fn inspect_csv_bytes(
    bytes: &[u8],
    delimiter_override: Option<char>,
    has_header: bool,
) -> Result<CsvInspection, ImportError> {
    let (text, encoding) = decode_csv_bytes(bytes);
    inspect_csv_str(&text, encoding, delimiter_override, has_header)
}

/// Inspect a decoded CSV string.
pub fn inspect_csv_str(
    text: &str,
    encoding: &str,
    delimiter_override: Option<char>,
    has_header: bool,
) -> Result<CsvInspection, ImportError> {
    let delimiter = delimiter_override.unwrap_or_else(|| detect_delimiter(text));
    let records = parse_csv_records(text, delimiter)?;
    if records.is_empty() {
        return Err(ImportError::Csv(
            "CSV-tiedosto on tyhjä. Valitse toinen tiedosto.".into(),
        ));
    }

    let (headers, data_rows): (Vec<String>, &[Vec<String>]) = if has_header {
        let hdrs = records[0]
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let t = h.trim();
                if t.is_empty() {
                    format!("Sarake {}", i + 1)
                } else {
                    t.to_string()
                }
            })
            .collect();
        (hdrs, &records[1..])
    } else {
        let max_cols = records.iter().map(Vec::len).max().unwrap_or(0);
        let hdrs = (0..max_cols).map(|i| format!("Sarake {}", i + 1)).collect();
        (hdrs, &records[..])
    };

    let sample_rows: Vec<Vec<String>> = data_rows.iter().take(5).cloned().collect();
    let suggested_mapping = suggest_column_mapping(&headers, &sample_rows, has_header, delimiter);

    Ok(CsvInspection {
        delimiter,
        encoding: encoding.to_string(),
        has_header,
        headers,
        sample_rows,
        total_rows: data_rows.len(),
        suggested_mapping,
    })
}

/// Parse a CSV bank statement from raw bytes using the provided column mapping.
pub fn parse_csv_statement_bytes(
    bytes: &[u8],
    mapping: &CsvColumnMapping,
) -> Result<CsvStatement, ImportError> {
    let (text, encoding) = decode_csv_bytes(bytes);
    parse_csv_statement_str(&text, encoding, mapping)
}

/// Parse a CSV bank statement from decoded text using the provided column mapping.
pub fn parse_csv_statement_str(
    text: &str,
    encoding: &str,
    mapping: &CsvColumnMapping,
) -> Result<CsvStatement, ImportError> {
    if mapping.amount_column.is_none()
        && mapping.debit_column.is_none()
        && mapping.credit_column.is_none()
    {
        return Err(ImportError::Csv(
            "Summan sarake puuttuu. Valitse se, tai valitse debet- ja kredit-sarakkeet.".into(),
        ));
    }

    let delimiter = mapping.delimiter.unwrap_or_else(|| detect_delimiter(text));
    let records = parse_csv_records(text, delimiter)?;
    if records.is_empty() {
        return Err(ImportError::Csv(
            "CSV-tiedosto on tyhjä. Valitse toinen tiedosto.".into(),
        ));
    }

    let (headers, data_start_idx): (Vec<String>, usize) = if mapping.has_header {
        let hdrs = records[0]
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let t = h.trim();
                if t.is_empty() {
                    format!("Sarake {}", i + 1)
                } else {
                    t.to_string()
                }
            })
            .collect();
        (hdrs, 1)
    } else {
        let max_cols = records.iter().map(Vec::len).max().unwrap_or(0);
        let hdrs = (0..max_cols).map(|i| format!("Sarake {}", i + 1)).collect();
        (hdrs, 0)
    };

    let mut entries = Vec::new();
    let mut skipped_rows = Vec::new();

    for (idx, row) in records[data_start_idx..].iter().enumerate() {
        let row_number = data_start_idx + idx + 1;
        let raw_preview = row
            .iter()
            .take(5)
            .map(|s| s.trim())
            .collect::<Vec<_>>()
            .join(" | ");

        let date_raw = get_cell(row, mapping.date_column);
        if date_raw.is_empty() {
            skipped_rows.push(CsvSkippedRow {
                row_number,
                reason: "päivä puuttuu".into(),
                raw_preview,
            });
            continue;
        }
        let entry_date = match parse_csv_date(date_raw) {
            Ok(d) => d,
            Err(_) => {
                skipped_rows.push(CsvSkippedRow {
                    row_number,
                    reason: format!("päivä '{date_raw}' ei kelpaa"),
                    raw_preview,
                });
                continue;
            }
        };

        let parsed_amt = extract_amount_and_direction(row, mapping);
        let (amount, direction) = match parsed_amt {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                skipped_rows.push(CsvSkippedRow {
                    row_number,
                    reason: "summa puuttuu tai on nolla".into(),
                    raw_preview,
                });
                continue;
            }
            Err(err) => {
                skipped_rows.push(CsvSkippedRow {
                    row_number,
                    reason: skipped_amount_reason(&err),
                    raw_preview,
                });
                continue;
            }
        };

        let counterparty_name = mapping
            .counterparty_column
            .and_then(|c| non_empty_cell(row, c));
        let description = mapping
            .description_column
            .and_then(|c| non_empty_cell(row, c));
        let transaction_type = mapping
            .transaction_type_column
            .and_then(|c| non_empty_cell(row, c));
        let reference_number = mapping
            .reference_column
            .and_then(|c| non_empty_cell(row, c));

        entries.push(CsvEntry {
            row_number,
            entry_date,
            amount,
            direction,
            counterparty_name,
            description,
            transaction_type,
            reference_number,
        });
    }
    // Both have texts of the row.
    for skipped in &mut skipped_rows {
        for text in [&mut skipped.reason, &mut skipped.raw_preview] {
            *text = shorten(&one_line(text), 300);
        }
    }

    Ok(CsvStatement {
        delimiter,
        encoding: encoding.to_string(),
        headers,
        entries,
        skipped_rows,
    })
}

/// Resolve a user-supplied column specification (either exact header name, 0-based index,
/// or unambiguous case-insensitive substring) into a 0-based column index.
pub fn resolve_column_spec(headers: &[String], spec: &str) -> Result<usize, ImportError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(ImportError::Csv("Sarakkeen nimi puuttuu.".into()));
    }

    // 1. 0-based column index. First, so that it means the same column also when headers are numbers.
    let index = trimmed.parse::<usize>().ok();
    if let Some(idx) = index.filter(|&i| i < headers.len()) {
        return Ok(idx);
    }

    // 2. Exact case-insensitive header match
    if let Some((idx, _)) = headers
        .iter()
        .enumerate()
        .find(|(_, h)| h.trim().eq_ignore_ascii_case(trimmed))
    {
        return Ok(idx);
    }

    if let Some(idx) = index {
        return Err(ImportError::Csv(format!(
            "Saraketta {idx} ei ole. Tiedostossa on {} saraketta, ja numerointi alkaa nollasta.",
            headers.len()
        )));
    }

    // 3. Unambiguous case-insensitive substring match
    let needle = trimmed.to_lowercase();
    let matches: Vec<usize> = headers
        .iter()
        .enumerate()
        .filter(|(_, h)| h.to_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect();

    if matches.len() == 1 {
        return Ok(matches[0]);
    }

    let available = headers
        .iter()
        .enumerate()
        .map(|(i, h)| format!("{i}:'{h}'"))
        .collect::<Vec<_>>()
        .join(", ");
    if matches.len() > 1 {
        return Err(ImportError::Csv(format!(
            "Nimi '{trimmed}' sopii useaan sarakkeeseen. Tiedoston sarakkeet: {available}."
        )));
    }
    Err(ImportError::Csv(format!(
        "Saraketta '{trimmed}' ei ole. Tiedoston sarakkeet: {available}."
    )))
}

/// Parse a flexible CSV delimiter specification (`";"`, `","`, `"tab"`, `"\t"`).
pub fn parse_delimiter_spec(raw: &str) -> Result<char, ImportError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        ";" | "semicolon" => Ok(';'),
        "," | "comma" => Ok(','),
        "\t" | "\\t" | "tab" => Ok('\t'),
        other => Err(ImportError::Csv(format!(
            "Erotinmerkki '{other}' ei kelpaa. Mahdollisia ovat puolipiste (;), pilkku (,) ja sarkain (tab)."
        ))),
    }
}

/// Parse a Finnish or international date string into `NaiveDate`.
///
/// Supports `YYYY-MM-DD`, `YYYY/MM/DD`, `YYYY.MM.DD`, `DD.MM.YYYY`, `D.M.YYYY`,
/// `DD/MM/YYYY`, `DD-MM-YYYY`, `YYYYMMDD`, and ISO timestamps (`YYYY-MM-DDTHH:MM:SS`).
pub fn parse_csv_date(raw: &str) -> Result<NaiveDate, ImportError> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err(ImportError::InvalidDate(raw.to_string()));
    }

    // Strip optional timestamp suffix (`2026-01-15T10:00:00` or `2026-01-15 10:00:00`)
    let token = trimmed.split(['T', ' ']).next().unwrap_or(trimmed).trim();

    // Compact YYYYMMDD
    if token.len() == 8 && token.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(d) = NaiveDate::parse_from_str(token, "%Y%m%d") {
            return Ok(d);
        }
    }

    // Delimited dates ('.', '-', '/')
    for sep in ['.', '-', '/'] {
        let parts: Vec<&str> = token.split(sep).collect();
        if parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        {
            if parts[0].len() == 4 {
                // YYYY-MM-DD / YYYY/MM/DD / YYYY.MM.DD
                if let (Ok(y), Ok(m), Ok(d)) = (
                    parts[0].parse::<i32>(),
                    parts[1].parse::<u32>(),
                    parts[2].parse::<u32>(),
                ) {
                    if let Some(date) = NaiveDate::from_ymd_opt(y, m, d) {
                        return Ok(date);
                    }
                }
            } else if parts[2].len() == 4 {
                // DD.MM.YYYY / D.M.YYYY / DD/MM/YYYY / DD-MM-YYYY
                if let (Ok(d), Ok(m), Ok(y)) = (
                    parts[0].parse::<u32>(),
                    parts[1].parse::<u32>(),
                    parts[2].parse::<i32>(),
                ) {
                    if let Some(date) = NaiveDate::from_ymd_opt(y, m, d) {
                        return Ok(date);
                    }
                }
            }
        }
    }

    Err(ImportError::InvalidDate(raw.to_string()))
}

/// Parse a monetary amount string from a bank CSV into an exact signed `Decimal` (2 decimal places).
///
/// Accepts Finnish decimal comma (`-1 234,56`, `+49,90`, `1.234,56`), dot decimal (`-123.45`,
/// `1,234.56`), currency suffixes (`€`, `EUR`), Unicode minus (`−`), and accounting parentheses `(45.00)`.
pub fn parse_csv_amount(raw: &str) -> Result<Decimal, ImportError> {
    let mut s = raw.trim().trim_matches('"').trim().to_string();
    if s.is_empty() {
        return Err(ImportError::InvalidDecimal(raw.to_string()));
    }

    // Strip currency markers
    for suffix in ["EUR", "eur", "€"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
        if let Some(stripped) = s.strip_prefix(suffix) {
            s = stripped.trim().to_string();
        }
    }

    // Accounting parentheses `(123.45)` -> negative
    let mut negative = false;
    if s.starts_with('(') && s.ends_with(')') && s.len() > 2 {
        negative = true;
        s = s[1..s.len() - 1].trim().to_string();
    }

    // All spaces are the same thousands separator
    s = s.replace(['\t', '\u{00A0}', '\u{202F}'], " ");

    // Normalize Unicode minus / en-dash
    s = s.replace(['\u{2212}', '\u{2013}'], "-");

    if let Some(rest) = s.strip_prefix('+') {
        s = rest.trim().to_string();
    } else if let Some(rest) = s.strip_prefix('-') {
        negative = !negative;
        s = rest.trim().to_string();
    } else if let Some(rest) = s.strip_suffix('-') {
        // Some legacy exports put trailing minus: `123,45-`
        negative = !negative;
        s = rest.trim().to_string();
    }

    if s.is_empty() {
        return Err(ImportError::InvalidDecimal(raw.to_string()));
    }

    let canonical =
        without_grouping(&s).ok_or_else(|| ImportError::InvalidDecimal(raw.to_string()))?;

    let signed_str = if negative {
        format!("-{canonical}")
    } else {
        canonical
    };

    let parsed =
        Decimal::from_str(&signed_str).map_err(|_| ImportError::InvalidDecimal(raw.to_string()))?;
    // More than two decimals is never a valid EUR amount. Rejecting it (instead of dropping
    // trailing zeros) also refuses an ambiguous thousands separator such as `1,500` / `1.500`,
    // which would otherwise be booked as 1,50 EUR.
    if parsed.scale() > 2 {
        return Err(ImportError::InvalidDecimal(raw.to_string()));
    }
    normalize_eur(parsed).map_err(|_| ImportError::InvalidDecimal(raw.to_string()))
}

/// An unsigned amount with `.` as the decimal separator and without thousands separators. `None` if
/// it has other than digits and separators, or if the thousands separators are not all the same or
/// don't make groups of three. So `12,34,56` is not taken for 123456.
fn without_grouping(s: &str) -> Option<String> {
    // The last comma or point is the decimal separator, unless there are several of them.
    let decimal = s
        .rfind([',', '.'])
        .filter(|&at| s.matches(&s[at..=at]).count() == 1);
    let (whole, cents) = match decimal {
        Some(at) => (&s[..at], Some(&s[at + 1..])),
        None => (s, None),
    };
    let separator = whole.chars().find(|c| !c.is_ascii_digit());
    let groups: Vec<&str> = match separator {
        Some(c @ (' ' | ',' | '.')) => whole.split(c).collect(),
        Some(_) => return None,
        None => vec![whole],
    };
    let is_grouped = groups.len() == 1
        || (1..=3).contains(&groups[0].len()) && groups[1..].iter().all(|g| g.len() == 3);
    let is_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !is_grouped || !groups.iter().chain(&cents).all(|part| is_digits(part)) {
        return None;
    }
    let whole = groups.concat();
    Some(match cents {
        Some(cents) => format!("{whole}.{cents}"),
        None => whole,
    })
}

/// Without a full stop, because the reasons are shown in a list.
fn skipped_amount_reason(err: &ImportError) -> String {
    match err {
        ImportError::InvalidDecimal(raw) => format!("summa '{raw}' ei kelpaa"),
        e => e.to_string(),
    }
}

fn extract_amount_and_direction(
    row: &[String],
    mapping: &CsvColumnMapping,
) -> Result<Option<(Decimal, CamtDirection)>, ImportError> {
    if let Some(amt_col) = mapping.amount_column {
        let raw = get_cell(row, amt_col);
        if raw.is_empty() {
            return Ok(None);
        }
        let val = parse_csv_amount(raw)?;
        if val.is_zero() {
            return Ok(None);
        }
        let dir = if let Some(dir_col) = mapping.direction_column {
            let dir_raw = get_cell(row, dir_col);
            parse_csv_direction(dir_raw).unwrap_or(if val.is_sign_negative() {
                CamtDirection::Dbit
            } else {
                CamtDirection::Crdt
            })
        } else if val.is_sign_negative() {
            CamtDirection::Dbit
        } else {
            CamtDirection::Crdt
        };
        return Ok(Some((val.abs(), dir)));
    }

    let amount_in = |column: Option<usize>| {
        let raw = column.map(|c| get_cell(row, c)).filter(|c| !c.is_empty());
        raw.map(parse_csv_amount).transpose()
    };
    let debit_val = amount_in(mapping.debit_column)?;
    let credit_val = amount_in(mapping.credit_column)?;

    match (debit_val, credit_val) {
        (Some(d), None) if !d.is_zero() => Ok(Some((d.abs(), CamtDirection::Dbit))),
        (None, Some(c)) if !c.is_zero() => Ok(Some((c.abs(), CamtDirection::Crdt))),
        (Some(d), Some(c)) => {
            if !d.is_zero() && c.is_zero() {
                Ok(Some((d.abs(), CamtDirection::Dbit)))
            } else if !c.is_zero() && d.is_zero() {
                Ok(Some((c.abs(), CamtDirection::Crdt)))
            } else if d.is_zero() && c.is_zero() {
                Ok(None)
            } else {
                let net = c.abs() - d.abs();
                if net.is_zero() {
                    Ok(None)
                } else if net.is_sign_negative() {
                    Ok(Some((net.abs(), CamtDirection::Dbit)))
                } else {
                    Ok(Some((net, CamtDirection::Crdt)))
                }
            }
        }
        _ => Ok(None),
    }
}

fn parse_csv_direction(raw: &str) -> Option<CamtDirection> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "crdt" | "credit" | "kredit" | "pano" | "in" | "incoming" | "+" | "c" => {
            Some(CamtDirection::Crdt)
        }
        "dbit" | "debit" | "debet" | "otto" | "out" | "outgoing" | "-" | "d" => {
            Some(CamtDirection::Dbit)
        }
        _ => None,
    }
}

/// Refuse the staged VAT rates that have no VAT code. For a preview, before invoices and payroll are
/// matched: those change the rates.
pub fn check_csv_vat_rates(
    events: &[CsvStagingEvent],
    vat_codes: &[VatCode],
) -> Result<(), ImportError> {
    events
        .iter()
        .try_for_each(|ev| ev.vat_code_of_rate(ev.vat_rate, vat_codes).map(|_| ()))
}

fn get_cell(row: &[String], col: usize) -> &str {
    row.get(col).map(|s| s.trim()).unwrap_or("")
}

fn non_empty_cell(row: &[String], col: usize) -> Option<String> {
    statement_text(get_cell(row, col))
}

/// Text of a statement as a voucher can have it: on one line, and cut if it is too long, because a
/// row must not be left out for its text. `None` if there is none.
pub(crate) fn statement_text(raw: &str) -> Option<String> {
    let text = one_line(raw);
    let text = text.trim();
    (!text.is_empty()).then(|| shorten(text, MAX_VOUCHER_DESCRIPTION_CHARS))
}

/// A code, date or amount of a statement. Characters that a text could not have become `�`, so that the
/// value is refused and not read as another one, or as missing.
pub(crate) fn statement_value(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let line = one_line(raw);
    let value: String = raw
        .chars()
        .zip(line.chars())
        .map(|(c, shown)| if c == shown { c } else { '\u{FFFD}' })
        .collect();
    (!value.is_empty()).then(|| shorten(&value, 200))
}

/// Detect the most likely CSV delimiter (`';'`, `','`, or `'\t'`) across the first few lines.
pub fn detect_delimiter(text: &str) -> char {
    let sample_lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(10)
        .collect();
    if sample_lines.is_empty() {
        return ';';
    }

    let candidates = [';', ',', '\t'];
    let mut best_delim = ';';
    let mut best_score: i64 = -1;

    for &delim in &candidates {
        let counts: Vec<usize> = sample_lines
            .iter()
            .map(|line| count_unquoted_occurrences(line, delim))
            .collect();
        let first = counts[0];
        if first == 0 {
            continue;
        }
        let consistent = counts.iter().filter(|&&c| c == first).count();
        // Strongly prefer delimiters that give identical non-zero column counts across lines
        let score = (consistent as i64) * 1000 + (first as i64);
        if score > best_score {
            best_score = score;
            best_delim = delim;
        }
    }

    best_delim
}

fn count_unquoted_occurrences(line: &str, delim: char) -> usize {
    let mut in_quotes = false;
    let mut count = 0usize;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if ch == delim && !in_quotes {
            count += 1;
        }
    }
    count
}

/// Upper bound on cells in one CSV row. Real bank exports have a few dozen columns; without a
/// cap a file made only of delimiters expands to millions of heap-allocated cells and headers.
const MAX_CSV_COLUMNS: usize = 1024;
/// Upper bound on rows in one CSV statement file.
const MAX_CSV_ROWS: usize = 500_000;
/// Upper bound on total cells across an entire CSV statement file to prevent heap amplification.
const MAX_CSV_CELLS: usize = 2_000_000;

/// Parse RFC 4180 CSV text into rows of string cells.
pub fn parse_csv_records(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, ImportError> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut total_cells: usize = 0;
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && !field_started {
            in_quotes = true;
            field_started = true;
        } else if ch == delimiter {
            if current_row.len() >= MAX_CSV_COLUMNS {
                return Err(ImportError::Csv(format!(
                    "CSV-tiedoston rivillä on yli {MAX_CSV_COLUMNS} saraketta. Tarkista erotinmerkki."
                )));
            }
            total_cells += 1;
            if total_cells > MAX_CSV_CELLS {
                return Err(ImportError::Csv(format!(
                    "CSV-tiedosto on liian suuri (yli {MAX_CSV_CELLS} solua). Jaa se osiin."
                )));
            }
            current_row.push(std::mem::take(&mut field));
            field_started = false;
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if field_started || !current_row.is_empty() {
                total_cells += 1;
                if total_cells > MAX_CSV_CELLS {
                    return Err(ImportError::Csv(format!(
                        "CSV-tiedosto on liian suuri (yli {MAX_CSV_CELLS} solua). Jaa se osiin."
                    )));
                }
                current_row.push(std::mem::take(&mut field));
                if current_row.iter().any(|c| !c.trim().is_empty()) {
                    if rows.len() >= MAX_CSV_ROWS {
                        return Err(ImportError::Csv(format!(
                            "CSV-tiedostossa on yli {MAX_CSV_ROWS} riviä. Jaa se osiin."
                        )));
                    }
                    rows.push(std::mem::take(&mut current_row));
                } else {
                    current_row.clear();
                }
                field_started = false;
            }
        } else {
            if !ch.is_whitespace() || field_started {
                field_started = true;
            }
            field.push(ch);
        }
    }

    if in_quotes {
        return Err(ImportError::Csv(
            "CSV-tiedoston lopusta puuttuu lainausmerkki. Lataa tiedosto pankista uudelleen."
                .into(),
        ));
    }

    if field_started || !current_row.is_empty() {
        total_cells += 1;
        if total_cells > MAX_CSV_CELLS {
            return Err(ImportError::Csv(format!(
                "CSV-tiedosto on liian suuri (yli {MAX_CSV_CELLS} solua). Jaa se osiin."
            )));
        }
        current_row.push(field);
        if current_row.iter().any(|c| !c.trim().is_empty()) {
            if rows.len() >= MAX_CSV_ROWS {
                return Err(ImportError::Csv(format!(
                    "CSV-tiedostossa on yli {MAX_CSV_ROWS} riviä. Jaa se osiin."
                )));
            }
            rows.push(current_row);
        }
    }

    Ok(rows)
}

fn suggest_column_mapping(
    headers: &[String],
    sample_rows: &[Vec<String>],
    has_header: bool,
    delimiter: char,
) -> CsvColumnMapping {
    let lower_headers: Vec<String> = headers.iter().map(|h| h.trim().to_lowercase()).collect();

    let mut used: Vec<usize> = Vec::new();

    let find_by_keywords = |keywords: &[&str], excluded: &[usize]| -> Option<usize> {
        // Pass 1: exact match
        for &kw in keywords {
            if let Some((idx, _)) = lower_headers
                .iter()
                .enumerate()
                .find(|(i, h)| !excluded.contains(i) && h.as_str() == kw)
            {
                return Some(idx);
            }
        }
        // Pass 2: substring match
        for &kw in keywords {
            if let Some((idx, _)) = lower_headers
                .iter()
                .enumerate()
                .find(|(i, h)| !excluded.contains(i) && h.contains(kw))
            {
                return Some(idx);
            }
        }
        None
    };

    // 1. Date column
    let date_col = find_by_keywords(
        &[
            "kirjauspäivä",
            "kirjauspvm",
            "kirjauspäivämäärä",
            "booking date",
            "booking_date",
            "tapahtumapäivä",
            "maksupäivä",
            "arvopäivä",
            "päivämäärä",
            "päiväys",
            "pvm",
            "completed date",
            "transaction date",
            "value date",
            "date",
        ],
        &used,
    )
    .or_else(|| {
        // Fallback: inspect sample rows for a column that parses cleanly as a date
        (0..headers.len()).find(|&col| {
            !sample_rows.is_empty()
                && sample_rows.iter().all(|r| {
                    !get_cell(r, col).is_empty() && parse_csv_date(get_cell(r, col)).is_ok()
                })
        })
    })
    .unwrap_or(0);
    used.push(date_col);

    // 2. Amount column (single signed column preferred; else separate Debit/Credit)
    let amount_col = find_by_keywords(
        &[
            "määrä euroa",
            "määrä eur",
            "summa eur",
            "määrä",
            "summa",
            "amount eur",
            "amount",
            "rahamäärä",
            "tapahtuman määrä",
        ],
        &used,
    );
    if let Some(c) = amount_col {
        used.push(c);
    }

    let (debit_col, credit_col) = if amount_col.is_none() {
        let d = find_by_keywords(
            &[
                "debet",
                "debit",
                "otto",
                "veloitettu",
                "paid out",
                "withdrawal",
                "outgoing",
            ],
            &used,
        );
        if let Some(c) = d {
            used.push(c);
        }
        let cr = find_by_keywords(
            &[
                "kredit",
                "credit",
                "pano",
                "hyvitetty",
                "paid in",
                "deposit",
                "incoming",
            ],
            &used,
        );
        if let Some(c) = cr {
            used.push(c);
        }
        (d, cr)
    } else {
        (None, None)
    };

    // Fallback numeric column detection if neither single amount nor debit/credit matched by header
    let final_amount_col = if amount_col.is_none() && debit_col.is_none() && credit_col.is_none() {
        let detected = (0..headers.len()).find(|&col| {
            if used.contains(&col) {
                return false;
            }
            let h = &lower_headers[col];
            if h.contains("saldo")
                || h.contains("balance")
                || h.contains("viite")
                || h.contains("ref")
            {
                return false;
            }
            !sample_rows.is_empty()
                && sample_rows.iter().any(|r| {
                    !get_cell(r, col).is_empty() && parse_csv_amount(get_cell(r, col)).is_ok()
                })
                && sample_rows.iter().all(|r| {
                    get_cell(r, col).is_empty() || parse_csv_amount(get_cell(r, col)).is_ok()
                })
        });
        if let Some(c) = detected {
            used.push(c);
        }
        detected
    } else {
        amount_col
    };

    // 3. Optional direction column
    let direction_col = find_by_keywords(
        &["suunta", "direction", "cdtdbtind", "crdt/dbit", "otto/pano"],
        &used,
    );
    if let Some(c) = direction_col {
        used.push(c);
    }

    // 4. Counterparty column
    let counterparty_col = find_by_keywords(
        &[
            "saaja/maksaja",
            "saaja / maksaja",
            "saajan nimi",
            "maksajan nimi",
            "maksunsaaja",
            "vastapuoli",
            "saaja",
            "maksaja",
            "nimi",
            "counterparty",
            "payee",
            "payer",
            "merchant",
            "beneficiary",
            "name",
        ],
        &used,
    );
    if let Some(c) = counterparty_col {
        used.push(c);
    }

    // 5. Description / message column
    let description_col = find_by_keywords(
        &[
            "viesti",
            "selite",
            "otsikko",
            "kuvaus",
            "lisätiedot",
            "description",
            "message",
            "remittance",
            "details",
            "memo",
            "narrative",
        ],
        &used,
    );
    if let Some(c) = description_col {
        used.push(c);
    }

    // 6. Transaction type column (OP's "Selitys", S-Pankki's "Tapahtumalaji", Nordea's "Tapahtuma")
    let tx_type_col = find_by_keywords(
        &[
            "tapahtumalaji",
            "selitys",
            "tapahtuma",
            "laji",
            "transaction type",
            "type",
            "category",
        ],
        &used,
    );
    if let Some(c) = tx_type_col {
        used.push(c);
    }

    // 7. Reference column
    let reference_col = find_by_keywords(
        &[
            "viitenumero",
            "viite",
            "maksajan viite",
            "reference",
            "ref",
            "arkistointitunnus",
        ],
        &used,
    );

    CsvColumnMapping {
        date_column: date_col,
        amount_column: final_amount_col,
        debit_column: debit_col,
        credit_column: credit_col,
        direction_column: direction_col,
        counterparty_column: counterparty_col,
        description_column: description_col,
        transaction_type_column: tx_type_col,
        reference_column: reference_col,
        has_header,
        delimiter: Some(delimiter),
    }
}
