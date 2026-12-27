//! Finds bank statement transactions that look like they are already in the ledger, for example
//! because the same statement, or one with an overlapping period, has been imported before.
//!
//! A voucher does not say which statement row it was made from, so this compares what survives
//! normal edits of an imported row: the bank account, date, direction and amount. The contra
//! accounts, VAT and description are often edited, so they never rule a match out. Two different
//! payment references do, because they are two different payments.
//!
//! The result is a guess that the user can overrule, never a fact.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{
    canonical_reference_keys, validate_finnish_reference, validate_rf_reference,
    PayrollPaymentMatch, Side, VoucherDraft,
};

/// The invoice that a bank statement entry pays, as it was when the postings were made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoiceToPay {
    pub id: String,
    /// [`crate::Invoice::payment_basis`]. Nothing is written if it is another one now.
    pub basis: String,
    /// The payment has the reference of the invoice but another amount, so the invoice stays open.
    /// `basis` is not used.
    pub is_partial: bool,
}

/// A voucher made from one bank statement entry, and what the payment settles.
#[derive(Debug, Clone)]
pub struct StatementVoucher {
    pub draft: VoucherDraft,
    /// Open sales invoice to mark as paid, or to pay partially.
    pub invoice: Option<InvoiceToPay>,
    /// Open payroll liabilities that `draft` debits.
    pub payroll: Option<PayrollPaymentMatch>,
    /// The bank transaction to look for among the committed vouchers.
    pub bank_row: Option<StatementRow>,
}

/// A bank transaction of a statement that is about to be booked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementRow {
    /// Account code of the bank account in the ledger.
    pub bank_account: String,
    pub date: NaiveDate,
    /// Positive for incoming and negative for outgoing money.
    pub amount: Decimal,
    pub reference: Option<String>,
    /// `reference` is the bank's own archive number, even if it happens to look like a payment
    /// reference. The number can differ between two exports of the same transaction.
    pub is_archive_reference: bool,
    /// Payer or payee and message, as on the statement.
    pub text: String,
}

impl StatementRow {
    /// The bank transaction that `draft` books. `bank_account` is the account the statement was
    /// imported to. If the user has moved the row to another account, that one is used instead.
    /// `None` if the voucher moves no money.
    pub fn from_draft(
        draft: &VoucherDraft,
        bank_account: &str,
        is_incoming: bool,
        text: &str,
    ) -> Option<Self> {
        let bank_account = bank_account.trim();
        let net = |account: &str| {
            draft
                .lines
                .iter()
                .filter(|l| l.account_code == account)
                .try_fold(Decimal::ZERO, |sum, l| match l.side {
                    Side::Debit => sum.checked_add(l.amount),
                    Side::Credit => sum.checked_sub(l.amount),
                })
                .filter(|n| !n.is_zero())
        };
        let money_side = if is_incoming {
            Side::Debit
        } else {
            Side::Credit
        };
        let (account, amount) = net(bank_account).map(|n| (bank_account, n)).or_else(|| {
            draft
                .lines
                .iter()
                .filter(|l| l.side == money_side)
                .find_map(|l| Some((l.account_code.as_str(), net(&l.account_code)?)))
        })?;
        Some(Self {
            bank_account: account.to_string(),
            date: draft.entry_date,
            amount,
            reference: draft.reference.clone(),
            is_archive_reference: false,
            text: text.to_string(),
        })
    }
}

/// What a committed voucher changes on one bank account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookedTransaction {
    pub voucher_id: String,
    /// Voucher number and date, for the user.
    pub voucher: String,
    pub bank_account: String,
    pub date: NaiveDate,
    /// Positive for incoming and negative for outgoing money.
    pub amount: Decimal,
    pub reference: Option<String>,
    /// `reference` is known to be a payment reference. Otherwise one that only looks like it may be
    /// the bank's archive number: a voucher does not say which one it got.
    pub is_payment_reference_known: bool,
    pub description: String,
}

impl BookedTransaction {
    /// Creditor references (`RF...`) are never archive numbers.
    fn may_be_archive_reference(&self) -> bool {
        !self.is_payment_reference_known
            && self
                .reference
                .as_deref()
                .is_some_and(|r| validate_finnish_reference(r) && !validate_rf_reference(r))
    }
}

/// A statement row that may already have been booked with a committed voucher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PossibleDuplicate {
    /// Zero-based position of the row among the rows that were compared.
    pub index: usize,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub text: String,
    pub voucher_id: String,
    /// Voucher number and date, such as `MU-0004 (5.2.2026)`.
    pub voucher: String,
    pub voucher_description: String,
}

impl StatementRow {
    fn has_payment_reference(&self) -> bool {
        !self.is_archive_reference && is_payment_reference(&self.reference)
    }
}

/// Vouchers that one key can still pair with a row, split by whether they have a payment reference.
#[derive(Default)]
struct Candidates {
    without_reference: VecDeque<usize>,
    with_reference: VecDeque<usize>,
}

fn normalized_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether `raw` is a payment reference and not, say, a bank's own archive number, which can differ
/// between two exports of the same transaction.
fn is_payment_reference(raw: &Option<String>) -> bool {
    raw.as_deref().is_some_and(looks_like_payment_reference)
}

/// Whether the check digits of `raw` are those of a Finnish or RF payment reference.
pub fn looks_like_payment_reference(raw: &str) -> bool {
    validate_finnish_reference(raw) || validate_rf_reference(raw)
}

/// Leading zeros never tell two references apart, but invoice matching keeps them in short ones.
fn reference_keys(raw: &Option<String>) -> Vec<String> {
    let mut keys = raw
        .as_deref()
        .map(canonical_reference_keys)
        .unwrap_or_default();
    for key in &mut keys {
        let digits = key.trim_start_matches('0');
        if !digits.is_empty() && key.bytes().all(|b| b.is_ascii_digit()) {
            *key = digits.to_string();
        }
    }
    keys
}

/// Pair `rows` with `booked` transactions on the same bank account, date and amount, each voucher
/// with at most one row. So if a statement has two identical payments and one is booked, only one
/// is a possible duplicate. Rows are paired by reference first, then by text, then in order.
/// Two different payment references are never paired, but a voucher's number that may be an archive
/// number is, if the text is the same. The result is in row order.
pub fn find_possible_duplicates(
    rows: &[StatementRow],
    booked: &[BookedTransaction],
) -> Vec<PossibleDuplicate> {
    type Key<'a> = (&'a str, NaiveDate, Decimal);
    let mut rows_by_key: HashMap<Key<'_>, Vec<usize>> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        rows_by_key
            .entry((r.bank_account.as_str(), r.date, r.amount))
            .or_default()
            .push(i);
    }
    let mut booked_by_key: HashMap<Key<'_>, Vec<usize>> = HashMap::new();
    for (i, b) in booked.iter().enumerate() {
        let key = (b.bank_account.as_str(), b.date, b.amount);
        if rows_by_key.contains_key(&key) {
            booked_by_key.entry(key).or_default().push(i);
        }
    }

    let mut found = Vec::new();
    for (key, vouchers) in booked_by_key {
        for (row, voucher) in pair(&rows_by_key[&key], &vouchers, rows, booked) {
            let (r, b) = (&rows[row], &booked[voucher]);
            found.push(PossibleDuplicate {
                index: row,
                date: r.date,
                amount: r.amount,
                text: r.text.clone(),
                voucher_id: b.voucher_id.clone(),
                voucher: b.voucher.clone(),
                voucher_description: b.description.clone(),
            });
        }
    }
    found.sort_by_key(|d| d.index);
    found
}

/// Pair rows and vouchers whose account, date and amount are the same. Takes linear time, because a
/// statement file can have any number of identical rows.
fn pair(
    row_ids: &[usize],
    voucher_ids: &[usize],
    rows: &[StatementRow],
    booked: &[BookedTransaction],
) -> Vec<(usize, usize)> {
    let mut by_reference: HashMap<String, VecDeque<usize>> = HashMap::new();
    let mut by_text: HashMap<String, Candidates> = HashMap::new();
    let mut all = Candidates::default();
    let mut unclear_by_text: HashMap<String, VecDeque<usize>> = HashMap::new();
    // Rows that can have any voucher take the unclear ones last.
    let (unclear, clear): (Vec<usize>, Vec<usize>) = voucher_ids
        .iter()
        .partition(|&&v| booked[v].may_be_archive_reference());
    for &v in &unclear {
        unclear_by_text
            .entry(normalized_text(&booked[v].description))
            .or_default()
            .push_back(v);
    }
    for v in clear.into_iter().chain(unclear) {
        let b = &booked[v];
        for key in reference_keys(&b.reference) {
            by_reference.entry(key).or_default().push_back(v);
        }
        let text = by_text.entry(normalized_text(&b.description)).or_default();
        if is_payment_reference(&b.reference) {
            text.with_reference.push_back(v);
            all.with_reference.push_back(v);
        } else {
            text.without_reference.push_back(v);
            all.without_reference.push_back(v);
        }
    }

    let mut used: HashSet<usize> = HashSet::new();
    let mut take = |queue: &mut VecDeque<usize>| {
        while let Some(v) = queue.pop_front() {
            if used.insert(v) {
                return Some(v);
            }
        }
        None
    };
    let mut pairs = Vec::new();
    let mut left = Vec::new();
    for &row in row_ids {
        let voucher = reference_keys(&rows[row].reference)
            .iter()
            .find_map(|key| take(by_reference.get_mut(key)?));
        match voucher {
            Some(v) => pairs.push((row, v)),
            None => left.push(row),
        }
    }

    // A row with a payment reference can't be a voucher with another one. So another row leaves it
    // a voucher without one, if taking that would make the number of pairs smaller.
    let taken: HashSet<usize> = pairs.iter().map(|&(_, v)| v).collect();
    let (mut with_reference, mut without_reference) = (0, 0);
    for &v in voucher_ids.iter().filter(|v| !taken.contains(v)) {
        if is_payment_reference(&booked[v].reference) {
            with_reference += 1;
        } else {
            without_reference += 1;
        }
    }
    let mut strict_rows = left
        .iter()
        .filter(|&&row| rows[row].has_payment_reference())
        .count();
    let mut other_rows = left.len() - strict_rows;
    let mut take_compatible = |row: usize, candidates: &mut Candidates| {
        if rows[row].has_payment_reference() {
            let v = take(&mut candidates.without_reference)?;
            strict_rows -= 1;
            without_reference -= 1;
            return Some(v);
        }
        if let Some(v) = take(&mut candidates.with_reference) {
            other_rows -= 1;
            with_reference -= 1;
            return Some(v);
        }
        let most_pairs = |others: usize, without: usize| {
            let strict = strict_rows.min(without);
            strict + others.min(with_reference + without - strict)
        };
        if without_reference == 0
            || 1 + most_pairs(other_rows - 1, without_reference - 1)
                < most_pairs(other_rows, without_reference)
        {
            return None;
        }
        let v = take(&mut candidates.without_reference)?;
        other_rows -= 1;
        without_reference -= 1;
        Some(v)
    };
    let mut unpaired = Vec::new();
    for row in left {
        let voucher = by_text
            .get_mut(&normalized_text(&rows[row].text))
            .and_then(|c| take_compatible(row, c));
        match voucher {
            Some(v) => pairs.push((row, v)),
            None => unpaired.push(row),
        }
    }
    unpaired.retain(|&row| match take_compatible(row, &mut all) {
        Some(v) => {
            pairs.push((row, v));
            false
        }
        None => true,
    });
    // Better to ask about the same payment than to book it again.
    for row in unpaired {
        let voucher = unclear_by_text
            .get_mut(&normalized_text(&rows[row].text))
            .and_then(&mut take);
        if let Some(v) = voucher {
            pairs.push((row, v));
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VoucherLineDraft;
    use std::str::FromStr;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::from_str(s).unwrap()
    }

    fn row(amount: &str, reference: Option<&str>, text: &str) -> StatementRow {
        StatementRow {
            bank_account: "1910".into(),
            date: day("2026-02-05"),
            amount: Decimal::from_str(amount).unwrap(),
            reference: reference.map(Into::into),
            is_archive_reference: false,
            text: text.into(),
        }
    }

    fn booked(id: &str, amount: &str, reference: Option<&str>, text: &str) -> BookedTransaction {
        let r = row(amount, reference, text);
        BookedTransaction {
            voucher_id: id.into(),
            voucher: id.to_uppercase(),
            bank_account: r.bank_account,
            date: r.date,
            amount: r.amount,
            reference: r.reference,
            is_payment_reference_known: true,
            description: r.text,
        }
    }

    fn pairs(rows: &[StatementRow], booked: &[BookedTransaction]) -> Vec<(usize, String)> {
        find_possible_duplicates(rows, booked)
            .into_iter()
            .map(|d| (d.index, d.voucher_id))
            .collect()
    }

    #[test]
    fn account_date_direction_and_amount_must_match_but_text_need_not() {
        let b = [booked("a", "-9.90", None, "Puhelin")];
        assert_eq!(pairs(&[row("-9.9", None, "Elisa Oyj")], &b).len(), 1);
        assert_eq!(pairs(&[row("9.90", None, "Puhelin")], &b), []);
        assert_eq!(pairs(&[row("-9.91", None, "Puhelin")], &b), []);
        let mut other = row("-9.90", None, "Puhelin");
        other.date = day("2026-02-06");
        assert_eq!(pairs(&[other.clone()], &b), []);
        other.date = b[0].date;
        other.bank_account = "1920".into();
        assert_eq!(pairs(&[other], &b), []);
    }

    #[test]
    fn a_voucher_marks_one_row_and_the_best_one() {
        // Two identical payments, one of them booked
        let twice = [row("-5", None, "Kahvi"), row("-5", None, "Kahvi")];
        let one = [booked("a", "-5", None, "Kahvi")];
        assert_eq!(pairs(&twice, &one), [(0, "a".into())]);
        let two = [one[0].clone(), booked("b", "-5", None, "Kahvi")];
        assert_eq!(pairs(&twice, &two).len(), 2);

        // The same amount to two payees
        let rows = [row("-5", None, "DNA"), row("-5", None, "Elisa  OYJ")];
        assert_eq!(
            pairs(&rows, &[booked("a", "-5", None, "Elisa Oyj")]),
            [(1, "a".into())]
        );
        // The reference decides before the text
        let rows = [
            row("5", None, "Asiakas"),
            row("5", Some("RF341234561"), "Toinen"),
        ];
        let by_ref = [booked("a", "5", Some("00000001234561"), "Asiakas")];
        assert_eq!(pairs(&rows, &by_ref), [(1, "a".into())]);
    }

    #[test]
    fn different_payment_references_are_different_payments() {
        let b = [booked("a", "5", Some("1234561"), "Asiakas")];
        assert_eq!(pairs(&[row("5", Some("13"), "Asiakas")], &b).len(), 1);
        assert_eq!(pairs(&[row("5", Some("20240015"), "Asiakas")], &b), []);
        // A bank's archive number, or no reference, says nothing
        for reference in [Some("2602051234ABCD"), None] {
            assert_eq!(pairs(&[row("5", reference, "Asiakas")], &b).len(), 1);
        }
        // Leading zeros don't matter, not in a short reference either.
        let short = [booked("a", "5", Some("0013"), "Asiakas")];
        for same in ["000013", "0013", "00 0013"] {
            assert_eq!(pairs(&[row("5", Some(same), "Muu")], &short).len(), 1);
        }
        assert_eq!(pairs(&[row("5", Some("0026"), "Asiakas")], &short), []);
        // Each row gets a voucher it can be paired with
        let b = [b[0].clone(), booked("b", "5", None, "Muu")];
        let rows = [row("5", None, "x"), row("5", Some("20240015"), "y")];
        assert_eq!(pairs(&rows, &b), [(0, "a".into()), (1, "b".into())]);
    }

    #[test]
    fn an_archive_number_that_looks_like_a_payment_reference_says_nothing() {
        let b = [booked("a", "5", Some("1234561"), "Asiakas")];
        let mut r = row("5", Some("20240015"), "Asiakas");
        r.is_archive_reference = true;
        assert_eq!(pairs(&[r.clone()], &b).len(), 1);
        // The same number still decides before the text.
        r.reference = Some("1234561".into());
        let rows = [row("5", None, "Asiakas"), r];
        assert_eq!(pairs(&rows, &b), [(1, "a".into())]);
    }

    #[test]
    fn a_booked_number_that_may_be_an_archive_number_is_told_by_the_text() {
        let mut b = [booked("a", "5", Some("20240015"), "Asiakas")];
        let r = [row("5", Some("1234561"), "asiakas")];
        assert_eq!(pairs(&r, &b), []);
        b[0].is_payment_reference_known = false;
        assert_eq!(pairs(&r, &b).len(), 1);
        assert_eq!(pairs(&[row("5", Some("1234561"), "Toinen")], &b), []);
        // Each voucher still counts once, and the reference decides first.
        let rows = [r[0].clone(), row("5", Some("20240015"), "Asiakas")];
        assert_eq!(pairs(&rows, &b), [(1, "a".into())]);
        // Rows that can have any voucher leave it to the one that can't.
        let two = [b[0].clone(), booked("b", "5", Some("0026"), "Muu")];
        let rows = [row("5", None, "x"), r[0].clone()];
        assert_eq!(pairs(&rows, &two), [(0, "b".into()), (1, "a".into())]);
        b[0].reference = Some("RF341234561".into());
        assert_eq!(pairs(&[row("5", Some("20240015"), "Asiakas")], &b), []);
    }

    #[test]
    fn a_row_does_not_take_by_text_the_only_voucher_another_row_can_have() {
        let b = [
            booked("a", "5", Some("1234561"), "Vanha"),
            booked("b", "5", None, "Asiakas"),
        ];
        let rows = [row("5", None, "Asiakas"), row("5", Some("20240015"), "Muu")];
        assert_eq!(pairs(&rows, &b), [(0, "a".into()), (1, "b".into())]);
        // The text decides when only one of them can have a voucher anyway.
        assert_eq!(pairs(&rows, &b[1..]), [(0, "b".into())]);
    }

    #[test]
    fn many_identical_rows_are_paired_quickly() {
        let rows = vec![row("-1", None, "x"); 50_000];
        let b: Vec<_> = (0..49_999)
            .map(|i| booked(&i.to_string(), "-1", None, "y"))
            .collect();
        assert_eq!(pairs(&rows, &b).len(), 49_999);
    }

    #[test]
    fn a_draft_gives_the_amount_on_the_bank_account() {
        let dec = |s: &str| Decimal::from_str(s).unwrap();
        let mut draft = VoucherDraft {
            fiscal_year_id: "fy".into(),
            series_code: "MU".into(),
            entry_date: day("2026-02-05"),
            description: "Muokattu".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("4000", dec("8")),
                VoucherLineDraft::debit("1763", dec("2")),
                VoucherLineDraft::credit("1910", dec("7")),
                VoucherLineDraft::credit("1910", dec("3")),
            ],
        };
        let r = StatementRow::from_draft(&draft, "1910", false, "Kauppa").unwrap();
        assert_eq!((r.amount, r.text.as_str()), (dec("-10"), "Kauppa"));
        // Moved to another bank account by the user
        draft.lines = vec![
            VoucherLineDraft::debit("4000", dec("10")),
            VoucherLineDraft::credit("1920", dec("10")),
        ];
        let r = StatementRow::from_draft(&draft, "1910", false, "Kauppa").unwrap();
        assert_eq!((r.amount, r.bank_account.as_str()), (dec("-10"), "1920"));
    }
}
