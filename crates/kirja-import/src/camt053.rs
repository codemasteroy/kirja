use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use chrono::NaiveDate;
use kirja_core::{
    canonical_reference_keys, looks_like_payment_reference, match_reference_to_open_invoice,
    normalize_eur, Invoice, InvoicePaymentMatch, MatchConfidence, OutgoingPayment, PayrollPayables,
    PayrollPaymentMatch, PayrollPaymentOutcome, PossibleDuplicate, Side, StatementRow, VatCode,
    VoucherDraft, VoucherLineDraft, MAX_EUR_AMOUNT,
};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::ImportError;

/// Credit (`CRDT`, incoming money) or Debit (`DBIT`, outgoing money) indicator in ISO 20022 CAMT.053.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CamtDirection {
    Crdt,
    Dbit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtBalance {
    pub code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub direction: CamtDirection,
    pub date: Option<NaiveDate>,
}

/// A single booked bank transaction (`<Ntry>`) parsed from an ISO 20022 CAMT.053 statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtEntry {
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: String,
    pub direction: CamtDirection,
    pub status: Option<String>,
    pub booking_date: Option<NaiveDate>,
    pub value_date: Option<NaiveDate>,
    pub entry_reference: Option<String>,
    pub counterparty_name: Option<String>,
    pub counterparty_iban: Option<String>,
    /// Structured Finnish reference number (*viitenumero* or ISO `RF` creditor reference).
    pub reference_number: Option<String>,
    /// Unstructured remittance message (`<Ustrd>`).
    pub remittance_info: Option<String>,
}

/// Parsed ISO 20022 `CAMT.053` bank statement (`camt.053.001.02` through `camt.053.001.08`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtStatement {
    pub message_id: Option<String>,
    pub statement_id: Option<String>,
    pub account_iban: Option<String>,
    pub account_owner: Option<String>,
    pub currency: Option<String>,
    pub opening_balance: Option<CamtBalance>,
    pub closing_balance: Option<CamtBalance>,
    pub entries: Vec<CamtEntry>,
}

/// Optional rule to auto-classify CAMT.053 entries into specific contra accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtMappingRule {
    /// Case-insensitive substring matched against counterparty name, reference, or remittance info.
    pub keyword: String,
    pub contra_account: String,
}

/// A double-entry voucher draft produced from a CAMT.053 transaction alongside any matched open invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtReconciledDraft {
    pub draft: VoucherDraft,
    pub matched_invoice: Option<InvoicePaymentMatch>,
    /// Open payroll liabilities that this outgoing payment settles.
    #[serde(default)]
    pub matched_payroll: Option<PayrollPaymentMatch>,
    /// The committed voucher that may already have booked this transaction.
    #[serde(default)]
    pub possible_duplicate: Option<PossibleDuplicate>,
    /// The transaction as it is on the statement, for finding duplicates again when booking.
    #[serde(skip)]
    pub statement_row: Option<StatementRow>,
    /// A keyword rule chose the contra account, even if it is the default one.
    #[serde(skip)]
    pub is_account_from_rule: bool,
}

/// Match outgoing payments in `drafts` to open payroll liabilities. A match replaces the contra
/// account lines, and one payment can be split over several liability accounts. An account set by a
/// keyword rule is kept unless the match debits it. A payment that may already be booked is left
/// alone, so that it can't take the match of a new one. Returns the number of matches.
pub fn match_camt_drafts_with_payroll(
    drafts: &mut [CamtReconciledDraft],
    bank_account: &str,
    payables: &mut PayrollPayables,
) -> usize {
    let bank_account = bank_account.trim();
    // The draft builder ends an outgoing payment with one credit to the bank account.
    let outgoing: Vec<(usize, Decimal)> = drafts
        .iter()
        .enumerate()
        .filter(|(_, d)| d.matched_invoice.is_none() && d.possible_duplicate.is_none())
        .filter_map(|(i, d)| match d.draft.lines.as_slice() {
            [contra, bank]
                // An incoming payment whose contra account is the bank account itself
                if contra.account_code != bank_account
                    && bank.side == Side::Credit && bank.account_code == bank_account => {
                Some((i, bank.amount))
            }
            _ => None,
        })
        .collect();
    let payments: Vec<_> = outgoing
        .iter()
        .map(|&(i, amount)| {
            let account = drafts[i]
                .draft
                .lines
                .first()
                .map(|l| l.account_code.as_str());
            OutgoingPayment {
                date: drafts[i].draft.entry_date,
                amount,
                fallback_account: account,
                is_account_chosen: drafts[i].is_account_from_rule,
            }
        })
        .collect();
    let outcomes = payables.match_payments(&payments);
    let mut matches = 0;
    for ((i, amount), outcome) in outgoing.into_iter().zip(outcomes) {
        let PayrollPaymentOutcome::Matched(m) = outcome else {
            continue;
        };
        let Ok(mut lines) = m.debit_lines(amount) else {
            continue;
        };
        lines.push(VoucherLineDraft::credit(bank_account, amount));
        let item = &mut drafts[i];
        item.draft.lines = lines;
        item.draft.description = m.payment_description();
        item.matched_payroll = Some(m);
        matches += 1;
    }
    matches
}

/// A statement entry that is not turned into a voucher draft, with the reason why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtSkippedEntry {
    /// Zero-based position of the entry in [`CamtStatement::entries`].
    pub index: usize,
    pub entry_reference: Option<String>,
    pub reason: String,
}

impl CamtEntry {
    /// Why this entry must not be booked as a EUR voucher, or `None` when it is bookable.
    pub fn skip_reason(&self) -> Option<String> {
        if let Some(ref st) = self.status {
            if !st.eq_ignore_ascii_case("BOOK") {
                return Some(format!("entry status is '{st}', not BOOK"));
            }
        }
        // The ledger is EUR-only: booking a foreign-currency amount 1:1 as EUR would silently
        // misstate the bank account.
        if !self.currency.trim().eq_ignore_ascii_case("EUR") {
            return Some(format!(
                "entry currency '{}' is not EUR",
                self.currency.trim()
            ));
        }
        if self.amount <= Decimal::ZERO {
            return Some("entry amount is not positive".into());
        }
        if normalize_eur(self.amount).is_err() {
            return Some(format!(
                "entry amount {} is not a valid EUR amount (max 2 decimals, max {MAX_EUR_AMOUNT})",
                self.amount
            ));
        }
        if self.booking_date.or(self.value_date).is_none() {
            return Some("entry has no booking or value date".into());
        }
        None
    }
}

impl CamtEntry {
    /// Reference of the voucher: the payment reference, or else the bank's own one. If that one could
    /// be taken for a payment reference, it says what it is, so that a later statement can tell.
    fn voucher_reference(&self) -> Option<String> {
        self.reference_number.clone().or_else(|| {
            let own = self.entry_reference.as_deref()?;
            Some(if looks_like_payment_reference(own) {
                format!("Arkistointitunnus {own}")
            } else {
                own.to_string()
            })
        })
    }

    /// Description of the voucher: the other party and the message.
    fn voucher_description(&self) -> String {
        let counterparty = self
            .counterparty_name
            .as_deref()
            .unwrap_or("Pankkitapahtuma");
        match self.remittance_info.as_deref() {
            None | Some("") => counterparty.to_string(),
            Some(msg) => format!("{counterparty} — {msg}"),
        }
    }
}

impl CamtStatement {
    /// Entries that the voucher-draft builders leave out, with a human-readable reason each.
    pub fn skipped_entries(&self) -> Vec<CamtSkippedEntry> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                entry.skip_reason().map(|reason| CamtSkippedEntry {
                    index,
                    entry_reference: entry.entry_reference.clone(),
                    reason,
                })
            })
            .collect()
    }

    /// The entries that the voucher-draft builders book, in the same order, for finding the ones
    /// that are already in the ledger.
    pub fn statement_rows(&self, bank_account: &str) -> Vec<StatementRow> {
        self.entries
            .iter()
            .filter(|e| e.skip_reason().is_none())
            .filter_map(|e| {
                let amount = normalize_eur(e.amount).ok()?;
                Some(StatementRow {
                    bank_account: bank_account.trim().to_string(),
                    date: e.booking_date.or(e.value_date)?,
                    amount: match e.direction {
                        CamtDirection::Crdt => amount,
                        CamtDirection::Dbit => -amount,
                    },
                    reference: e.voucher_reference(),
                    is_archive_reference: e.reference_number.is_none(),
                    text: e.voucher_description(),
                })
            })
            .collect()
    }

    /// Convert booked `CAMT.053` entries into balanced double-entry `VoucherDraft`s against `bank_account`.
    pub fn to_voucher_drafts(
        &self,
        fiscal_year_id: &str,
        series_code: &str,
        bank_account: &str,
        default_contra_account: &str,
        rules: &[CamtMappingRule],
    ) -> Vec<VoucherDraft> {
        let bank_account = bank_account.trim();
        let mut drafts = Vec::new();
        for entry in &self.entries {
            // Skip pending/info-only entries if status is explicitly non-BOOK
            if entry.skip_reason().is_some() {
                continue;
            }
            let Some(entry_date) = entry.booking_date.or(entry.value_date) else {
                continue;
            };
            let Ok(amount) = normalize_eur(entry.amount) else {
                continue;
            };

            let counterparty = entry
                .counterparty_name
                .as_deref()
                .unwrap_or("Pankkitapahtuma");
            let msg = entry.remittance_info.as_deref().unwrap_or("");
            let desc = entry.voucher_description();

            let haystack = format!(
                "{} {} {}",
                counterparty,
                entry.reference_number.as_deref().unwrap_or(""),
                msg
            )
            .to_ascii_lowercase();

            let contra = rules
                .iter()
                .find(|r| haystack.contains(&r.keyword.to_ascii_lowercase()))
                .map(|r| r.contra_account.as_str())
                .unwrap_or(default_contra_account);

            let lines = match entry.direction {
                // Incoming money: Debit bank, Credit contra
                CamtDirection::Crdt => vec![
                    VoucherLineDraft::debit(bank_account, amount),
                    VoucherLineDraft::credit(contra, amount),
                ],
                // Outgoing money: Debit contra, Credit bank
                CamtDirection::Dbit => vec![
                    VoucherLineDraft::debit(contra, amount),
                    VoucherLineDraft::credit(bank_account, amount),
                ],
            };

            drafts.push(VoucherDraft {
                fiscal_year_id: fiscal_year_id.to_string(),
                series_code: series_code.to_string(),
                entry_date,
                description: desc,
                reference: entry.voucher_reference(),
                corrects_voucher_id: None,
                lines,
            });
        }
        drafts
    }

    /// Convert booked `CAMT.053` entries into balanced double-entry vouchers while automatically
    /// matching incoming (`CRDT`) payment references against open (`Issued`) sales invoices.
    ///
    /// - Exact reference + amount match: builds the invoice's exact settlement voucher (`D bank / C 1701`
    ///   for accrual invoices, or full VAT-split sales voucher for cash-basis invoices) and marks
    ///   `matched_invoice` with `MatchConfidence::Exact`.
    /// - Reference match with amount mismatch: routes to `receivable_account_code` (if accrual-booked)
    ///   and attaches `MatchConfidence::ReferenceAmountMismatch` so callers do not silently close it.
    ///
    /// `duplicates` are the ones found for [`Self::statement_rows`].
    #[allow(clippy::too_many_arguments)]
    pub fn to_voucher_drafts_with_invoices(
        &self,
        fiscal_year_id: &str,
        series_code: &str,
        bank_account: &str,
        default_contra_account: &str,
        rules: &[CamtMappingRule],
        open_invoices: &[Invoice],
        vat_codes: &HashMap<String, VatCode>,
        default_vat_payable_account: &str,
        duplicates: Vec<PossibleDuplicate>,
    ) -> Vec<CamtReconciledDraft> {
        let bank_account = bank_account.trim();
        let mut out = Vec::new();
        let mut consumed_invoices: HashSet<String> = HashSet::new();
        let mut invoices_by_key: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, inv) in open_invoices.iter().enumerate() {
            for key in canonical_reference_keys(&inv.reference_number) {
                invoices_by_key.entry(key).or_default().push(idx);
            }
        }

        let rows = self.statement_rows(bank_account);
        let mut duplicate_of: HashMap<usize, PossibleDuplicate> =
            duplicates.into_iter().map(|d| (d.index, d)).collect();
        // A payment that may already be booked must not take the invoice of a new one.
        let (new, booked): (Vec<_>, Vec<_>) = self
            .entries
            .iter()
            .filter(|e| e.skip_reason().is_none())
            .enumerate()
            .partition(|(i, _)| !duplicate_of.contains_key(i));

        for (index, entry) in new.into_iter().chain(booked) {
            let Some(entry_date) = entry.booking_date.or(entry.value_date) else {
                continue;
            };
            let Ok(amount) = normalize_eur(entry.amount) else {
                continue;
            };

            let counterparty = entry
                .counterparty_name
                .as_deref()
                .unwrap_or("Pankkitapahtuma");
            let msg = entry.remittance_info.as_deref().unwrap_or("");
            let desc = entry.voucher_description();

            if entry.direction == CamtDirection::Crdt {
                if let Some(ref ref_no) = entry.reference_number {
                    let mut candidate_indices: Vec<usize> = Vec::new();
                    for key in canonical_reference_keys(ref_no) {
                        if let Some(indices) = invoices_by_key.get(&key) {
                            candidate_indices.extend_from_slice(indices);
                        }
                    }
                    candidate_indices.sort_unstable();
                    candidate_indices.dedup();
                    let remaining: Vec<Invoice> = candidate_indices
                        .into_iter()
                        .filter_map(|i| {
                            let inv = &open_invoices[i];
                            (!consumed_invoices.contains(&inv.id)).then(|| inv.clone())
                        })
                        .collect();
                    if let Some(m) = match_reference_to_open_invoice(ref_no, amount, &remaining) {
                        if m.confidence == MatchConfidence::Exact {
                            if let Some(inv) = open_invoices.iter().find(|i| i.id == m.invoice_id) {
                                let pay_draft = inv.build_payment_voucher_draft(
                                    fiscal_year_id,
                                    entry_date,
                                    bank_account,
                                    vat_codes,
                                    default_vat_payable_account,
                                    series_code,
                                );
                                // The sale is already on the bank account. Without the match the
                                // payment would be booked as new income, so keep it: the ledger
                                // then refuses it and tells the user what to do.
                                let pay_draft = match pay_draft {
                                    Err(_) if inv.check_payment_account(bank_account).is_err() => {
                                        Some(VoucherDraft {
                                            fiscal_year_id: fiscal_year_id.to_string(),
                                            series_code: series_code.to_string(),
                                            entry_date,
                                            description: format!(
                                                "Maksusuoritus {} — {}",
                                                inv.display_title(),
                                                inv.buyer_name
                                            ),
                                            reference: Some(inv.reference_number.clone()),
                                            corrects_voucher_id: None,
                                            lines: vec![
                                                VoucherLineDraft::debit(bank_account, amount),
                                                VoucherLineDraft::credit(bank_account, amount),
                                            ],
                                        })
                                    }
                                    other => other.ok(),
                                };
                                if let Some(pay_draft) = pay_draft {
                                    consumed_invoices.insert(inv.id.clone());
                                    out.push((
                                        index,
                                        CamtReconciledDraft {
                                            draft: pay_draft,
                                            matched_invoice: Some(m),
                                            matched_payroll: None,
                                            possible_duplicate: None,
                                            statement_row: None,
                                            is_account_from_rule: false,
                                        },
                                    ));
                                    continue;
                                }
                            }
                        } else {
                            // Partial or overpayment: keep normal bank entry, route accrual to receivable account
                            let contra = if m.is_accrual_booked {
                                m.receivable_account_code.as_str()
                            } else {
                                default_contra_account
                            };
                            out.push((
                                index,
                                CamtReconciledDraft {
                                    draft: VoucherDraft {
                                        fiscal_year_id: fiscal_year_id.to_string(),
                                        series_code: series_code.to_string(),
                                        entry_date,
                                        description: format!(
                                            "Osasuoritus/erotus Lasku #{} — {}",
                                            m.invoice_number, m.buyer_name
                                        ),
                                        reference: Some(ref_no.clone()),
                                        corrects_voucher_id: None,
                                        lines: vec![
                                            VoucherLineDraft::debit(bank_account, amount),
                                            VoucherLineDraft::credit(contra, amount),
                                        ],
                                    },
                                    matched_invoice: Some(m),
                                    matched_payroll: None,
                                    possible_duplicate: None,
                                    statement_row: None,
                                    is_account_from_rule: false,
                                },
                            ));
                            continue;
                        }
                    }
                }
            }

            let haystack = format!(
                "{} {} {}",
                counterparty,
                entry.reference_number.as_deref().unwrap_or(""),
                msg
            )
            .to_ascii_lowercase();

            let rule_contra = rules
                .iter()
                .find(|r| haystack.contains(&r.keyword.to_ascii_lowercase()))
                .map(|r| r.contra_account.as_str());
            let contra = rule_contra.unwrap_or(default_contra_account);

            let lines = match entry.direction {
                CamtDirection::Crdt => vec![
                    VoucherLineDraft::debit(bank_account, amount),
                    VoucherLineDraft::credit(contra, amount),
                ],
                CamtDirection::Dbit => vec![
                    VoucherLineDraft::debit(contra, amount),
                    VoucherLineDraft::credit(bank_account, amount),
                ],
            };

            out.push((
                index,
                CamtReconciledDraft {
                    draft: VoucherDraft {
                        fiscal_year_id: fiscal_year_id.to_string(),
                        series_code: series_code.to_string(),
                        entry_date,
                        description: desc,
                        reference: entry.voucher_reference(),
                        corrects_voucher_id: None,
                        lines,
                    },
                    matched_invoice: None,
                    matched_payroll: None,
                    possible_duplicate: None,
                    statement_row: None,
                    is_account_from_rule: rule_contra.is_some(),
                },
            ));
        }

        out.sort_by_key(|(index, _)| *index);
        out.into_iter()
            .zip(rows)
            .map(|((index, mut item), row)| {
                item.possible_duplicate = duplicate_of.remove(&index);
                item.statement_row = Some(row);
                item
            })
            .collect()
    }
}

const MAX_XML_DEPTH: usize = 128;
const MAX_TEXT_BUF_BYTES: usize = 1024 * 1024;

/// Parse an ISO 20022 `CAMT.053` XML bank statement from UTF-8 bytes or string.
pub fn parse_camt053(xml: &str) -> Result<CamtStatement, ImportError> {
    let mut reader = Reader::from_str(xml);
    let mut xml_version = XmlVersion::Implicit1_0;

    let mut path: Vec<String> = Vec::new();
    let mut stmt = CamtStatement {
        message_id: None,
        statement_id: None,
        account_iban: None,
        account_owner: None,
        currency: None,
        opening_balance: None,
        closing_balance: None,
        entries: Vec::new(),
    };

    let mut cur_bal: Option<TempBalance> = None;
    let mut cur_entry: Option<TempEntry> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Decl(decl)) => {
                if let Ok(version) = decl.xml_version() {
                    xml_version = version;
                }
            }
            Ok(Event::Start(e)) => {
                text_buf.clear();
                if path.len() >= MAX_XML_DEPTH {
                    return Err(ImportError::CamtXml(format!(
                        "maximum XML element depth ({MAX_XML_DEPTH}) exceeded"
                    )));
                }
                let name = local_name(e.name().as_ref());
                path.push(name.clone());

                if name == "Bal" && has_ancestor(&path, "Stmt") && !has_ancestor(&path, "Ntry") {
                    cur_bal = Some(TempBalance::default());
                } else if name == "Ntry" && has_ancestor(&path, "Stmt") {
                    cur_entry = Some(TempEntry::default());
                } else if name == "Amt" && ends_with(&path, &["Ntry", "Amt"]) {
                    // Extract the entry-level Ccy="EUR" attribute (not nested TxDtls amounts)
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "Ccy" {
                            if let Ok(val) = attr.normalized_value(xml_version) {
                                if let Some(ref mut entry) = cur_entry {
                                    if entry.currency.is_none() {
                                        entry.currency = Some(val.into_owned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                let chunk = e.xml_content(xml_version);
                if text_buf.len().saturating_add(chunk.len()) > MAX_TEXT_BUF_BYTES {
                    return Err(ImportError::CamtXml(
                        "XML text node exceeds maximum allowed length".into(),
                    ));
                }
                text_buf.push_str(&chunk);
            }
            Ok(Event::CData(e)) => {
                let chunk = e.xml_content(xml_version);
                if text_buf.len().saturating_add(chunk.len()) > MAX_TEXT_BUF_BYTES {
                    return Err(ImportError::CamtXml(
                        "XML CDATA node exceeds maximum allowed length".into(),
                    ));
                }
                text_buf.push_str(&chunk);
            }
            Ok(Event::GeneralRef(e)) => {
                let resolved = if let Some(ch) = e
                    .resolve_char_ref()
                    .map_err(|err| ImportError::CamtXml(err.to_string()))?
                {
                    ch
                } else {
                    match e.xml_content(xml_version).as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => {
                            return Err(ImportError::CamtXml(format!(
                                "unknown XML entity reference: &{other};"
                            )));
                        }
                    }
                };
                if text_buf.len().saturating_add(resolved.len_utf8()) > MAX_TEXT_BUF_BYTES {
                    return Err(ImportError::CamtXml(
                        "XML text node exceeds maximum allowed length".into(),
                    ));
                }
                text_buf.push(resolved);
            }
            Ok(Event::End(e)) => {
                let text = text_buf.trim().to_string();
                text_buf.clear();
                if !text.is_empty() {
                    // Header & statement metadata
                    if ends_with(&path, &["GrpHdr", "MsgId"]) && stmt.message_id.is_none() {
                        stmt.message_id = Some(text);
                    } else if ends_with(&path, &["Stmt", "Id"]) && stmt.statement_id.is_none() {
                        stmt.statement_id = Some(text);
                    } else if ends_with(&path, &["Stmt", "Acct", "Id", "IBAN"]) {
                        // All entries are booked against one bank account, so a file that
                        // bundles statements of different accounts must be split first.
                        if stmt
                            .account_iban
                            .as_deref()
                            .is_some_and(|prev| !prev.eq_ignore_ascii_case(&text))
                        {
                            return Err(ImportError::CamtXml(
                                "file contains statements for more than one account (IBAN); import each account separately".into(),
                            ));
                        }
                        stmt.account_iban = Some(text);
                    } else if ends_with(&path, &["Stmt", "Acct", "Ccy"]) {
                        stmt.currency = Some(text);
                    } else if ends_with(&path, &["Stmt", "Acct", "Ownr", "Nm"]) {
                        stmt.account_owner = Some(text);
                    } else if let Some(ref mut bal) = cur_bal {
                        if ends_with(&path, &["Tp", "CdOrPrtry", "Cd"]) {
                            bal.code = Some(text);
                        } else if ends_with(&path, &["Bal", "Amt"]) {
                            bal.amount = Some(parse_decimal(&text)?);
                        } else if ends_with(&path, &["Bal", "CdtDbtInd"]) {
                            bal.direction = parse_direction(&text);
                        } else if ends_with(&path, &["Bal", "Dt", "Dt"])
                            || ends_with(&path, &["Bal", "Dt", "DtTm"])
                        {
                            bal.date = Some(parse_iso_date(&text)?);
                        }
                    } else if let Some(ref mut entry) = cur_entry {
                        if ends_with(&path, &["Ntry", "Amt"]) {
                            entry.amount = Some(parse_decimal(&text)?);
                        } else if ends_with(&path, &["Ntry", "CdtDbtInd"]) {
                            entry.direction = parse_direction(&text);
                        } else if ends_with(&path, &["Ntry", "Sts"])
                            || ends_with(&path, &["Ntry", "Sts", "Cd"])
                        {
                            entry.status = Some(text);
                        } else if ends_with(&path, &["BookgDt", "Dt"])
                            || ends_with(&path, &["BookgDt", "DtTm"])
                        {
                            entry.booking_date = Some(parse_iso_date(&text)?);
                        } else if ends_with(&path, &["ValDt", "Dt"])
                            || ends_with(&path, &["ValDt", "DtTm"])
                        {
                            entry.value_date = Some(parse_iso_date(&text)?);
                        } else if ends_with(&path, &["Ntry", "AcctSvcrRef"])
                            || ends_with(&path, &["Ntry", "NtryRef"])
                        {
                            if entry.entry_reference.is_none() {
                                entry.entry_reference = Some(text);
                            }
                        } else if ends_with(&path, &["RltdPties", "Dbtr", "Nm"])
                            || ends_with(&path, &["RltdPties", "Dbtr", "Pty", "Nm"])
                        {
                            entry.debtor_name = Some(text);
                        } else if ends_with(&path, &["RltdPties", "Cdtr", "Nm"])
                            || ends_with(&path, &["RltdPties", "Cdtr", "Pty", "Nm"])
                        {
                            entry.creditor_name = Some(text);
                        } else if ends_with(&path, &["RltdPties", "DbtrAcct", "Id", "IBAN"]) {
                            entry.debtor_iban = Some(text);
                        } else if ends_with(&path, &["RltdPties", "CdtrAcct", "Id", "IBAN"]) {
                            entry.creditor_iban = Some(text);
                        } else if ends_with(&path, &["CdtrRefInf", "Ref"]) {
                            entry.reference_number = Some(text);
                        } else if ends_with(&path, &["RmtInf", "Ustrd"]) {
                            entry.remittance_parts.push(text);
                        }
                    }
                }

                let name = local_name(e.name().as_ref());
                if name == "Bal" {
                    if let Some(b) = cur_bal.take() {
                        if let (Some(code), Some(amount), Some(direction)) =
                            (b.code, b.amount, b.direction)
                        {
                            let balance = CamtBalance {
                                code: code.clone(),
                                amount,
                                direction,
                                date: b.date,
                            };
                            if code == "OPBD" || code == "PRCD" {
                                stmt.opening_balance = Some(balance);
                            } else if code == "CLBD" {
                                stmt.closing_balance = Some(balance);
                            }
                        }
                    }
                } else if name == "Ntry" {
                    if let Some(en) = cur_entry.take() {
                        if let (Some(amount), Some(direction)) = (en.amount, en.direction) {
                            let (cp_name, cp_iban) = match direction {
                                // Incoming money: counterparty is the Debtor (payer)
                                CamtDirection::Crdt => (
                                    en.debtor_name.or(en.creditor_name),
                                    en.debtor_iban.or(en.creditor_iban),
                                ),
                                // Outgoing money: counterparty is the Creditor (payee)
                                CamtDirection::Dbit => (
                                    en.creditor_name.or(en.debtor_name),
                                    en.creditor_iban.or(en.debtor_iban),
                                ),
                            };
                            let remittance_info = if en.remittance_parts.is_empty() {
                                None
                            } else {
                                Some(en.remittance_parts.join(" "))
                            };
                            stmt.entries.push(CamtEntry {
                                amount,
                                currency: en
                                    .currency
                                    .or_else(|| stmt.currency.clone())
                                    .unwrap_or_else(|| "EUR".into()),
                                direction,
                                status: en.status,
                                booking_date: en.booking_date,
                                value_date: en.value_date,
                                entry_reference: en.entry_reference,
                                counterparty_name: cp_name,
                                counterparty_iban: cp_iban,
                                reference_number: en.reference_number,
                                remittance_info,
                            });
                        }
                    }
                }
                path.pop();
            }
            Ok(Event::Eof) => {
                if let Some(open) = path.last() {
                    return Err(ImportError::CamtXml(format!(
                        "XML document is truncated: <{open}> is never closed"
                    )));
                }
                break;
            }
            Err(err) => return Err(ImportError::CamtXml(err.to_string())),
            _ => {}
        }
    }

    if stmt.statement_id.is_none() && stmt.entries.is_empty() {
        return Err(ImportError::CamtXml(
            "XML document does not contain a valid CAMT.053 <Stmt> block".into(),
        ));
    }

    Ok(stmt)
}

#[derive(Default)]
struct TempBalance {
    code: Option<String>,
    amount: Option<Decimal>,
    direction: Option<CamtDirection>,
    date: Option<NaiveDate>,
}

#[derive(Default)]
struct TempEntry {
    amount: Option<Decimal>,
    currency: Option<String>,
    direction: Option<CamtDirection>,
    status: Option<String>,
    booking_date: Option<NaiveDate>,
    value_date: Option<NaiveDate>,
    entry_reference: Option<String>,
    debtor_name: Option<String>,
    creditor_name: Option<String>,
    debtor_iban: Option<String>,
    creditor_iban: Option<String>,
    reference_number: Option<String>,
    remittance_parts: Vec<String>,
}

fn local_name(raw: &str) -> String {
    match raw.rsplit_once(':') {
        Some((_, local)) => local.to_string(),
        None => raw.to_string(),
    }
}

fn has_ancestor(path: &[String], tag: &str) -> bool {
    path.iter().any(|p| p == tag)
}

fn ends_with(path: &[String], suffix: &[&str]) -> bool {
    if path.len() < suffix.len() {
        return false;
    }
    path[path.len() - suffix.len()..]
        .iter()
        .zip(suffix.iter())
        .all(|(a, b)| a == b)
}

fn parse_direction(s: &str) -> Option<CamtDirection> {
    match s.trim().to_ascii_uppercase().as_str() {
        "CRDT" => Some(CamtDirection::Crdt),
        "DBIT" => Some(CamtDirection::Dbit),
        _ => None,
    }
}

fn parse_decimal(s: &str) -> Result<Decimal, ImportError> {
    let trimmed = s.trim();
    // ISO 20022 amounts are plain decimals. `Decimal::from_str` would also accept scientific
    // notation (`1e28`) and digit separators (`1_000`).
    let digits = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(ImportError::InvalidDecimal(s.to_string()));
    }
    Decimal::from_str(trimmed).map_err(|_| ImportError::InvalidDecimal(s.to_string()))
}

fn parse_iso_date(s: &str) -> Result<NaiveDate, ImportError> {
    let date_part = s.trim().get(0..10).unwrap_or(s.trim());
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d")
        .map_err(|_| ImportError::InvalidDate(s.to_string()))
}
