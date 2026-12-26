//! Matching of outgoing bank payments to the payroll vouchers (*palkkatosite*) they settle.
//!
//! Open payroll liabilities are derived from the committed vouchers alone. A payroll voucher is an
//! ordinary voucher, and typed, corrected and reversed ones all work without extra bookkeeping.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{Days, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{
    format_fi_eur, Account, AccountType, DomainError, ReportGroup, Side, Voucher, VoucherLineDraft,
};

/// A salary is often debited a few days before the payment date that the voucher carries.
const PAYMENT_EARLY_DAYS: u64 = 7;
/// Taxes are due the next month and pension insurance up to about two months later.
const PAYMENT_LATE_DAYS: u64 = 92;
/// One payment settles at most this many lines, e.g. withheld tax + health insurance.
const MAX_COMBINED_LINES: usize = 3;
/// With more lines than this, sums of several lines are not searched for.
const MAX_COMBINABLE_LINES: usize = 20;
/// Limit for the lines looked at when settling, and again when matching. A real ledger stays far
/// below it; a hostile file gets no matches instead of freezing the app.
const MAX_WORK: usize = 50_000_000;
/// Salaries are paid one by one, so they are never combined with other lines.
const NET_PAY_LABEL: &str = "Nettopalkka";

fn payroll_error(message: impl Into<String>) -> DomainError {
    DomainError::InvalidPayrollMatch(message.into())
}

fn add(a: Decimal, b: Decimal) -> Result<Decimal, DomainError> {
    a.checked_add(b).ok_or(DomainError::ArithmeticOverflow)
}

/// One liability line that a bank payment settles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollSettlementLine {
    pub account_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub description: Option<String>,
}

/// The payroll voucher lines that exactly equal an outgoing bank payment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollPaymentMatch {
    pub voucher_id: String,
    pub voucher_number: String,
    pub lines: Vec<PayrollSettlementLine>,
}

impl PayrollPaymentMatch {
    /// The voucher's debit lines, or an error unless they add up to `payment`.
    pub fn debit_lines(&self, payment: Decimal) -> Result<Vec<VoucherLineDraft>, DomainError> {
        let mut total = Decimal::ZERO;
        for l in &self.lines {
            total = add(total, l.amount)?;
        }
        if self.lines.is_empty() || total != payment {
            return Err(payroll_error(format!(
                "tositteen {} palkkavelat ({} €) eivät vastaa maksua ({} €)",
                self.voucher_number,
                format_fi_eur(total),
                format_fi_eur(payment)
            )));
        }
        Ok(self
            .lines
            .iter()
            .map(|l| VoucherLineDraft {
                description: l.description.clone(),
                ..VoucherLineDraft::debit(&l.account_code, l.amount)
            })
            .collect())
    }

    /// Voucher description, e.g. `Ennakonpidätys + Sairausvakuutusmaksu (tosite MU-0012)`.
    pub fn payment_description(&self) -> String {
        let parts: Vec<&str> = self
            .lines
            .iter()
            .map(|l| l.description.as_deref().unwrap_or("Palkkavelan maksu"))
            .collect();
        format!("{} (tosite {})", parts.join(" + "), self.voucher_number)
    }

    /// Note shown to the user, e.g. `Täsmäytetty: palkkatosite MU-0012 → tilit 2921 + 2922`.
    pub fn note(&self) -> String {
        let codes: Vec<&str> = self.lines.iter().map(|l| l.account_code.as_str()).collect();
        format!(
            "Täsmäytetty: palkkatosite {} → {} {}",
            self.voucher_number,
            if codes.len() == 1 { "tili" } else { "tilit" },
            codes.join(" + ")
        )
    }
}

/// An outgoing bank payment to look up with [`PayrollPayables::match_payments`].
#[derive(Debug, Clone, Copy)]
pub struct OutgoingPayment<'a> {
    pub date: NaiveDate,
    pub amount: Decimal,
    /// Account debited when no payroll voucher matches.
    pub fallback_account: Option<&'a str>,
    /// The user chose the account, e.g. with a keyword rule: only a match that debits it fits.
    pub is_account_chosen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayrollPaymentOutcome {
    NoMatch,
    /// Several different postings would fit, so the user must choose.
    Ambiguous,
    Matched(PayrollPaymentMatch),
}

#[derive(Debug, Clone)]
struct OpenLine {
    account: String,
    description: Option<String>,
    amount: Decimal,
    /// Less than `amount` once a payment that equals no single line has consumed part of it.
    remaining: Decimal,
}

impl OpenLine {
    fn is_open(&self) -> bool {
        self.remaining == self.amount
    }

    fn is_combinable(&self) -> bool {
        self.is_open()
            && !self
                .description
                .as_deref()
                .is_some_and(|d| d.starts_with(NET_PAY_LABEL))
    }
}

#[derive(Debug, Clone)]
struct CreditVoucher {
    id: String,
    number: String,
    date: NaiveDate,
    is_payroll: bool,
    lines: Vec<OpenLine>,
}

impl CreditVoucher {
    /// Settle one open line for each `(account, amount)`, or change nothing and return `false`.
    /// Like in matching, a salary is not combined with other lines.
    fn take(&mut self, wanted: &[(&str, Decimal)]) -> bool {
        // Also bounds the search for vouchers with very many lines
        if wanted.is_empty() || wanted.len() > MAX_COMBINED_LINES {
            return false;
        }
        let mut picked: Vec<usize> = Vec::new();
        for (account, amount) in wanted {
            let Some(li) = self.lines.iter().enumerate().position(|(li, l)| {
                (l.is_combinable() || (wanted.len() == 1 && l.is_open()))
                    && !picked.contains(&li)
                    && l.account == *account
                    && l.amount == *amount
            }) else {
                return false;
            };
            picked.push(li);
        }
        for li in picked {
            self.lines[li].remaining = Decimal::ZERO;
        }
        true
    }
}

#[derive(Debug, Clone, Default)]
struct AccountCredits {
    by_amount: HashMap<Decimal, VecDeque<(usize, usize)>>,
    /// Oldest first.
    all: VecDeque<(usize, usize)>,
}

/// Payroll liabilities that no payment has settled yet.
///
/// A payroll voucher is one that debits a personnel expense and credits a liability. A debit on
/// the same liability account settles the oldest credit of the same amount.
#[derive(Debug, Clone, Default)]
pub struct PayrollPayables {
    /// Every voucher that credits the liability accounts of payroll vouchers, sorted by date.
    vouchers: Vec<CreditVoucher>,
    /// Indices of the payroll vouchers in `vouchers`, so by date as well.
    payroll: Vec<usize>,
    /// The credits of `vouchers` by account.
    credits: HashMap<String, AccountCredits>,
    /// What is left of [`MAX_WORK`].
    work: usize,
}

fn days_after(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_add_days(Days::new(days)).unwrap_or(date)
}

fn days_before(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_sub_days(Days::new(days)).unwrap_or(date)
}

/// Whether `v` fully reverses `original`, see [`lines_reverse`].
pub fn is_full_reversal(v: &Voucher, original: &Voucher) -> bool {
    fn key(v: &Voucher) -> impl Iterator<Item = (&str, Side, Decimal)> {
        v.lines
            .iter()
            .map(|l| (l.account_code.as_str(), l.side, l.amount))
    }
    lines_reverse(key(v), key(original))
}

/// Whether `lines` cancel what `original` does to the balance of every account. A line is its
/// account, side and amount.
///
/// Lines may be split or merged: 100 can be reversed as 60 and 40. If `original` leaves every
/// balance as it was, for example by moving an amount within one account, there is no balance to
/// compare. Then `lines` must be its lines with the sides swapped, in any order. Nothing reverses a
/// voucher without lines.
pub fn lines_reverse<'a>(
    lines: impl Iterator<Item = (&'a str, Side, Decimal)>,
    original: impl Iterator<Item = (&'a str, Side, Decimal)>,
) -> bool {
    let mut lines: Vec<_> = lines
        .map(|(account, side, amount)| (account, side.opposite(), amount))
        .collect();
    let mut original: Vec<_> = original.collect();
    if original.is_empty() {
        return false;
    }
    match (net_by_account(&lines), net_by_account(&original)) {
        (Some(reversed), Some(net)) if !net.is_empty() => reversed == net,
        _ => {
            let key = |l: &(&'a str, Side, Decimal)| (l.0, l.1 == Side::Debit, l.2);
            lines.sort_by_key(key);
            original.sort_by_key(key);
            lines == original
        }
    }
}

/// Debits minus credits of each account, without the accounts where they are equal. `None` if a sum
/// is too large, which only a damaged file can have.
fn net_by_account<'a>(lines: &[(&'a str, Side, Decimal)]) -> Option<HashMap<&'a str, Decimal>> {
    let mut net: HashMap<&str, Decimal> = HashMap::new();
    for (account, side, amount) in lines {
        let sum = net.entry(account).or_default();
        *sum = match side {
            Side::Debit => sum.checked_add(*amount)?,
            Side::Credit => sum.checked_sub(*amount)?,
        };
    }
    net.retain(|_, sum| !sum.is_zero());
    Some(net)
}

/// Ids of vouchers that cancel each other out, so that a reversed payment reopens the liability.
fn reversed_pairs(vouchers: &[Voucher]) -> HashSet<&str> {
    let by_id: HashMap<&str, &Voucher> = vouchers.iter().map(|v| (v.id.as_str(), v)).collect();
    let mut corrections: Vec<&Voucher> = vouchers
        .iter()
        .filter(|v| v.corrects_voucher_id.is_some())
        .collect();
    // Newest first: reversing a reversal brings the original back.
    corrections.sort_by(|a, b| {
        (b.committed_at, b.voucher_number).cmp(&(a.committed_at, a.voucher_number))
    });
    let mut cancelled = HashSet::new();
    for v in corrections {
        let Some(original) = v
            .corrects_voucher_id
            .as_deref()
            .and_then(|id| by_id.get(id))
        else {
            continue;
        };
        if v.id != original.id
            && !cancelled.contains(v.id.as_str())
            && !cancelled.contains(original.id.as_str())
            && is_full_reversal(v, original)
        {
            cancelled.insert(v.id.as_str());
            cancelled.insert(original.id.as_str());
        }
    }
    cancelled
}

/// Indices of 2 or 3 lines that add up to `target`, one entry per combination, or `None` if there
/// are too many lines to search.
fn combinations(lines: &[(usize, Decimal)], target: Decimal) -> Option<Vec<Vec<usize>>> {
    fn search(
        lines: &[(usize, Decimal)],
        rest: Decimal,
        picked: &mut Vec<usize>,
        out: &mut Vec<Vec<usize>>,
    ) {
        for (i, (idx, amount)) in lines.iter().enumerate() {
            if *amount > rest {
                continue;
            }
            picked.push(*idx);
            if *amount == rest {
                if picked.len() > 1 {
                    out.push(picked.clone());
                }
            } else if picked.len() < MAX_COMBINED_LINES {
                search(&lines[i + 1..], rest - amount, picked, out);
            }
            picked.pop();
        }
    }
    let smaller: Vec<_> = lines.iter().copied().filter(|l| l.1 < target).collect();
    if smaller.len() > MAX_COMBINABLE_LINES {
        return None;
    }
    let mut out = Vec::new();
    search(&smaller, target, &mut Vec::new(), &mut out);
    Some(out)
}

impl PayrollPayables {
    /// `vouchers` are the committed vouchers of every fiscal year: December's taxes are paid in
    /// January.
    pub fn new(vouchers: &[Voucher], accounts: &[Account]) -> Self {
        let accounts: HashMap<&str, &Account> =
            accounts.iter().map(|a| (a.code.as_str(), a)).collect();
        let is_liability = |code: &str| {
            accounts
                .get(code)
                .is_some_and(|a| a.account_type == AccountType::Liability && a.is_active)
        };
        let is_payroll = |v: &Voucher| {
            v.lines.iter().any(|l| {
                l.side == Side::Debit
                    && accounts
                        .get(l.account_code.as_str())
                        .is_some_and(|a| a.report_group == ReportGroup::PersonnelExpenses)
            })
        };

        let cancelled = reversed_pairs(vouchers);
        let mut live: Vec<&Voucher> = vouchers
            .iter()
            .filter(|v| !cancelled.contains(v.id.as_str()))
            .collect();
        live.sort_by_key(|v| (v.entry_date, v.committed_at, v.voucher_number));

        let payroll_accounts: HashSet<&str> = live
            .iter()
            .filter(|v| is_payroll(v))
            .flat_map(|v| &v.lines)
            .filter(|l| l.side == Side::Credit && is_liability(&l.account_code))
            .map(|l| l.account_code.as_str())
            .collect();

        let mut payables = Self {
            work: MAX_WORK,
            ..Self::default()
        };
        for v in &live {
            let lines: Vec<OpenLine> = v
                .lines
                .iter()
                .filter(|l| {
                    l.side == Side::Credit
                        && l.amount > Decimal::ZERO
                        && payroll_accounts.contains(l.account_code.as_str())
                })
                .map(|l| OpenLine {
                    account: l.account_code.clone(),
                    description: l.description.clone(),
                    amount: l.amount,
                    remaining: l.amount,
                })
                .collect();
            if !lines.is_empty() {
                payables.vouchers.push(CreditVoucher {
                    id: v.id.clone(),
                    number: v.display_number(),
                    date: v.entry_date,
                    is_payroll: is_payroll(v),
                    lines,
                });
            }
        }

        payables.index();
        let mut credits: HashMap<String, AccountCredits> = HashMap::new();
        for (vi, v) in payables.vouchers.iter().enumerate() {
            for (li, l) in v.lines.iter().enumerate() {
                let entry = credits.entry(l.account.clone()).or_default();
                entry.all.push_back((vi, li));
                entry
                    .by_amount
                    .entry(l.amount)
                    .or_default()
                    .push_back((vi, li));
            }
        }
        payables.credits = credits;
        for v in &live {
            let debits: Vec<(&str, Decimal)> = v
                .lines
                .iter()
                .filter(|l| l.side == Side::Debit)
                .map(|l| (l.account_code.as_str(), l.amount))
                .collect();
            payables.settle_debits(v.entry_date, &debits);
        }
        if payables.work == 0 {
            // Some payments were not taken into account, so nothing can be offered safely.
            payables.vouchers.clear();
            payables.credits.clear();
            payables.index();
        }
        payables.work = MAX_WORK;
        payables
    }

    fn index(&mut self) {
        self.payroll = (0..self.vouchers.len())
            .filter(|&vi| self.vouchers[vi].is_payroll)
            .collect();
    }

    /// Count the work of looking at voucher `vi`. Returns `false` once the limit is reached.
    fn spend(&mut self, vi: usize) -> bool {
        let lines = self.vouchers[vi].lines.len();
        // Small vouchers are also searched for combinations of three.
        let combinations = lines.min(MAX_COMBINABLE_LINES).pow(3) / 6;
        self.work = self.work.saturating_sub(1 + lines + combinations);
        self.work > 0
    }

    /// Apply the debits of a payment, committed or in the statement being matched. The lines of one
    /// payroll voucher that equal all the debits come first, the way [`Self::match_payments`]
    /// chooses them.
    pub fn settle_debits(&mut self, date: NaiveDate, debits: &[(&str, Decimal)]) {
        if debits.iter().all(|(a, _)| self.credits.contains_key(*a))
            && self.take_oldest(date, debits).is_some()
        {
            return;
        }
        for &(account, amount) in debits {
            // A damaged file can hold negative amounts, which would add to a credit and overflow
            if amount > Decimal::ZERO {
                self.settle(date, account, amount);
            }
        }
    }

    /// Apply one debit to the credits of the same account.
    fn settle(&mut self, date: NaiveDate, account: &str, amount: Decimal) {
        if let Some(mut credits) = self.credits.remove(account) {
            self.settle_credits(&mut credits, date, account, amount);
            self.credits.insert(account.to_string(), credits);
        }
    }

    fn settle_credits(
        &mut self,
        credits: &mut AccountCredits,
        date: NaiveDate,
        account: &str,
        amount: Decimal,
    ) {
        let latest = days_after(date, PAYMENT_EARLY_DAYS);
        if let Some(same) = credits.by_amount.get_mut(&amount) {
            while let Some(&(vi, li)) = same.front() {
                if !self.vouchers[vi].lines[li].is_open() {
                    same.pop_front();
                    continue;
                }
                if self.vouchers[vi].date <= latest {
                    self.vouchers[vi].lines[li].remaining = Decimal::ZERO;
                    same.pop_front();
                    return;
                }
                break;
            }
        }
        // One debit for several lines, e.g. withheld tax + health insurance on one tax account.
        for pi in self.window(date) {
            let vi = self.payroll[pi];
            if !self.spend(vi) {
                return;
            }
            let v = &self.vouchers[vi];
            let open: Vec<(usize, Decimal)> = v
                .lines
                .iter()
                .enumerate()
                .filter(|(_, l)| l.account == account && l.is_combinable())
                .map(|(li, l)| (li, l.amount))
                .collect();
            if let Some(combo) = combinations(&open, amount)
                .unwrap_or_default()
                .into_iter()
                .next()
            {
                for li in combo {
                    self.vouchers[vi].lines[li].remaining = Decimal::ZERO;
                }
                return;
            }
        }
        // Any other amount consumes the oldest credits. A partly paid line is no longer offered.
        let mut rest = amount;
        while let Some(&(vi, li)) = credits.all.front() {
            let voucher_date = self.vouchers[vi].date;
            let line = &mut self.vouchers[vi].lines[li];
            if line.remaining.is_zero() {
                credits.all.pop_front();
                continue;
            }
            if rest.is_zero() || voucher_date > latest {
                break;
            }
            let used = rest.min(line.remaining);
            line.remaining -= used;
            rest -= used;
        }
    }

    /// Positions in `self.payroll` of the vouchers that a payment on `date` can settle.
    fn window(&self, date: NaiveDate) -> std::ops::Range<usize> {
        let earliest = days_before(date, PAYMENT_LATE_DAYS);
        let latest = days_after(date, PAYMENT_EARLY_DAYS);
        let date_of = |vi: &usize| self.vouchers[*vi].date;
        self.payroll.partition_point(|vi| date_of(vi) < earliest)
            ..self.payroll.partition_point(|vi| date_of(vi) <= latest)
    }

    /// Match outgoing payments to open payroll liabilities. The outcomes are in the order of
    /// `payments`, and no liability is used twice.
    pub fn match_payments(&mut self, payments: &[OutgoingPayment]) -> Vec<PayrollPaymentOutcome> {
        // Bank files often list the newest payment first.
        let mut order: Vec<usize> = (0..payments.len()).collect();
        order.sort_by_key(|&i| payments[i].date);
        let mut out = vec![PayrollPaymentOutcome::NoMatch; payments.len()];
        for i in order {
            let p = &payments[i];
            let chosen = p.fallback_account.filter(|_| p.is_account_chosen);
            out[i] = self.match_payment(p.date, p.amount, chosen);
            let is_matched = matches!(out[i], PayrollPaymentOutcome::Matched(_));
            // A payment that matched nothing can still pay part of a payroll liability
            if let Some(account) = p.fallback_account {
                if !is_matched {
                    self.settle_debits(p.date, &[(account, p.amount)]);
                }
            }
        }
        out
    }

    fn match_payment(
        &mut self,
        date: NaiveDate,
        amount: Decimal,
        chosen_account: Option<&str>,
    ) -> PayrollPaymentOutcome {
        let mut found: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut all_searched = true;
        for pi in self.window(date) {
            let vi = self.payroll[pi];
            if !self.spend(vi) {
                return PayrollPaymentOutcome::NoMatch;
            }
            for (li, l) in self.vouchers[vi].lines.iter().enumerate() {
                if l.is_open() && l.amount == amount {
                    found.push((vi, vec![li]));
                }
            }
        }
        for pi in self.window(date) {
            let vi = self.payroll[pi];
            let open: Vec<(usize, Decimal)> = self.vouchers[vi]
                .lines
                .iter()
                .enumerate()
                .filter(|(_, l)| l.is_combinable())
                .map(|(li, l)| (li, l.amount))
                .collect();
            match combinations(&open, amount) {
                Some(c) => found.extend(c.into_iter().map(|c| (vi, c))),
                None => all_searched = false,
            }
        }

        if let Some(account) = chosen_account {
            found.retain(|(vi, lis)| {
                lis.iter()
                    .any(|&li| self.vouchers[*vi].lines[li].account == account)
            });
        }

        // Candidates that post the same amounts to the same accounts are interchangeable, such as
        // the same salary in two months: the oldest is settled first.
        let postings = |(vi, lis): &(usize, Vec<usize>)| {
            let mut p: Vec<(&str, Decimal)> = lis
                .iter()
                .map(|&li| {
                    let l = &self.vouchers[*vi].lines[li];
                    (l.account.as_str(), l.amount)
                })
                .collect();
            p.sort();
            p
        };
        let Some(first) = found.first() else {
            return PayrollPaymentOutcome::NoMatch;
        };
        let expected = postings(first);
        // Without a full search, another posting could fit as well
        if !all_searched || found.iter().any(|c| postings(c) != expected) {
            return PayrollPaymentOutcome::Ambiguous;
        }

        let (vi, lis) = first.clone();
        let voucher = &mut self.vouchers[vi];
        let lines = lis
            .into_iter()
            .map(|li| {
                let l = &mut voucher.lines[li];
                l.remaining = Decimal::ZERO;
                PayrollSettlementLine {
                    account_code: l.account.clone(),
                    amount: l.amount,
                    description: l.description.clone(),
                }
            })
            .collect();
        PayrollPaymentOutcome::Matched(PayrollPaymentMatch {
            voucher_id: voucher.id.clone(),
            voucher_number: voucher.number.clone(),
            lines,
        })
    }

    /// Settle a match made earlier with a payment on `date`. Returns `false` if its lines are no
    /// longer the oldest open ones with the same postings: the payment was booked after the preview,
    /// an older payroll voucher was added, or the voucher is too far from `date` to be matched.
    pub fn take(&mut self, m: &PayrollPaymentMatch, date: NaiveDate) -> bool {
        let wanted: Vec<(&str, Decimal)> = m
            .lines
            .iter()
            .map(|l| (l.account_code.as_str(), l.amount))
            .collect();
        // Once booked, the payment is seen only as debits, which settle the oldest voucher
        self.take_oldest(date, &wanted)
            .is_some_and(|vi| self.vouchers[vi].id == m.voucher_id)
    }

    /// Settle the lines of the oldest payroll voucher that equal all of `wanted`.
    fn take_oldest(&mut self, date: NaiveDate, wanted: &[(&str, Decimal)]) -> Option<usize> {
        for pi in self.window(date) {
            let vi = self.payroll[pi];
            if !self.spend(vi) {
                return None;
            }
            if self.vouchers[vi].take(wanted) {
                return Some(vi);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VoucherLine;
    use chrono::{DateTime, TimeZone, Utc};
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn day(s: &str) -> NaiveDate {
        NaiveDate::from_str(s).unwrap()
    }

    fn pay(date: &str, amount: Decimal) -> OutgoingPayment<'static> {
        OutgoingPayment {
            date: day(date),
            amount,
            fallback_account: None,
            is_account_chosen: false,
        }
    }

    fn account(code: &str, name: &str, kind: AccountType, group: ReportGroup) -> Account {
        Account {
            code: code.into(),
            name: name.into(),
            account_type: kind,
            parent_code: None,
            is_heading: false,
            default_vat_code: None,
            report_group: group,
            is_active: true,
        }
    }

    fn chart() -> Vec<Account> {
        use AccountType::*;
        use ReportGroup::*;
        vec![
            account("1910", "Pankkitili", Asset, CashAndBank),
            account(
                "2921",
                "Ennakonpidätysvelka",
                Liability,
                ShortTermLiabilities,
            ),
            account(
                "2922",
                "Sairausvakuutusmaksuvelka",
                Liability,
                ShortTermLiabilities,
            ),
            account(
                "2939",
                "Arvonlisäverovelka",
                Liability,
                ShortTermLiabilities,
            ),
            account("2960", "Siirtovelat", Liability, ShortTermLiabilities),
            account("5000", "Palkat ja palkkiot", Expense, PersonnelExpenses),
            account(
                "6130",
                "Eläkevakuutusmaksut (TyEL / YEL)",
                Expense,
                PersonnelExpenses,
            ),
            account("6300", "Muut henkilösivukulut", Expense, PersonnelExpenses),
        ]
    }

    /// Gross 3000.00, withheld tax 600.00, health insurance 56.10, pension 740.00 (employee
    /// 214.50), unemployment insurance 17.70, net pay 2167.80.
    fn payroll_lines(health_account: &str) -> Vec<VoucherLineDraft> {
        vec![
            VoucherLineDraft::debit("5000", dec("3000.00")),
            VoucherLineDraft::debit("6300", dec("56.10")),
            VoucherLineDraft::debit("6130", dec("525.50")),
            VoucherLineDraft::credit("2921", dec("600.00")),
            VoucherLineDraft::credit(health_account, dec("56.10")),
            VoucherLineDraft::credit("2960", dec("740.00")),
            VoucherLineDraft::credit("2960", dec("17.70")),
            VoucherLineDraft::credit("2960", dec("2167.80")),
        ]
    }

    fn at(n: u32) -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000 + i64::from(n), 0).unwrap()
    }

    fn voucher(n: u32, date: &str, lines: Vec<VoucherLineDraft>) -> Voucher {
        Voucher {
            id: format!("v{n}"),
            fiscal_year_id: "fy".into(),
            series_code: "MU".into(),
            voucher_number: n.into(),
            entry_date: day(date),
            description: "x".into(),
            reference: None,
            corrects_voucher_id: None,
            committed_at: at(n),
            lines: lines
                .into_iter()
                .enumerate()
                .map(|(i, l)| VoucherLine {
                    id: format!("v{n}-{i}"),
                    line_no: i as u32 + 1,
                    account_code: l.account_code,
                    side: l.side,
                    amount: l.amount,
                    description: l.description,
                    vat_code: None,
                    vat_rate: None,
                    vat_amount: None,
                })
                .collect(),
        }
    }

    fn payroll(n: u32, date: &str) -> Voucher {
        voucher(n, date, payroll_lines("2922"))
    }

    fn payment(n: u32, date: &str, debits: &[(&str, &str)]) -> Voucher {
        let mut lines: Vec<_> = debits
            .iter()
            .map(|(a, amt)| VoucherLineDraft::debit(*a, dec(amt)))
            .collect();
        let total = lines.iter().map(|l| l.amount).sum();
        lines.push(VoucherLineDraft::credit("1910", total));
        voucher(n, date, lines)
    }

    fn reversal(n: u32, original: &Voucher) -> Voucher {
        let draft = original.build_reversal_draft(original.entry_date, "MU", None);
        Voucher {
            corrects_voucher_id: draft.corrects_voucher_id,
            ..voucher(n, &original.entry_date.to_string(), draft.lines)
        }
    }

    fn outcome(vouchers: &[Voucher], date: &str, amount: &str) -> PayrollPaymentOutcome {
        PayrollPayables::new(vouchers, &chart())
            .match_payments(&[pay(date, dec(amount))])
            .remove(0)
    }

    fn matched(vouchers: &[Voucher], date: &str, amount: &str) -> Option<(String, Vec<String>)> {
        match outcome(vouchers, date, amount) {
            PayrollPaymentOutcome::Matched(m) => Some((
                m.voucher_id,
                m.lines
                    .into_iter()
                    .map(|l| format!("{} {}", l.account_code, l.amount))
                    .collect(),
            )),
            _ => None,
        }
    }

    #[test]
    fn payments_match_net_pay_tax_and_pension() {
        let v = [payroll(1, "2026-12-15")];
        let expect = |date, amount, lines: &[&str]| {
            assert_eq!(
                matched(&v, date, amount),
                Some(("v1".into(), lines.iter().map(|s| s.to_string()).collect()))
            );
        };
        expect("2026-12-14", "2167.80", &["2960 2167.80"]);
        // Paid in the next fiscal year
        expect("2027-01-12", "656.10", &["2921 600.00", "2922 56.10"]);
        expect("2027-01-20", "740.00", &["2960 740.00"]);
        assert_eq!(matched(&v, "2027-01-12", "656.11"), None);
        assert_eq!(matched(&v, "2026-12-01", "2167.80"), None);
        assert_eq!(matched(&v, "2027-06-01", "2167.80"), None);
    }

    #[test]
    fn settled_liabilities_are_not_matched_again() {
        let paid = [
            payroll(1, "2026-01-15"),
            payment(2, "2026-01-15", &[("2960", "2167.80")]),
            payment(3, "2026-02-12", &[("2921", "600.00"), ("2922", "56.10")]),
        ];
        assert_eq!(matched(&paid, "2026-02-12", "2167.80"), None);
        assert_eq!(matched(&paid, "2026-02-12", "656.10"), None);
        assert!(matched(&paid, "2026-02-12", "740.00").is_some());
    }

    #[test]
    fn same_amounts_settle_the_oldest_month_and_only_once_per_statement() {
        let v = [payroll(1, "2026-01-15"), payroll(2, "2026-02-13")];
        let mut p = PayrollPayables::new(&v, &chart());
        // Newest first, as in many bank files
        let net = dec("2167.80");
        let out = p.match_payments(&[
            pay("2026-03-01", net),
            pay("2026-02-13", net),
            pay("2026-01-15", net),
        ]);
        let ids: Vec<_> = out
            .iter()
            .map(|o| match o {
                PayrollPaymentOutcome::Matched(m) => m.voucher_id.as_str(),
                _ => "-",
            })
            .collect();
        assert_eq!(ids, ["-", "v2", "v1"]);
    }

    #[test]
    fn different_postings_for_the_same_amount_are_ambiguous() {
        let v = voucher(
            1,
            "2026-01-15",
            vec![
                VoucherLineDraft::debit("5000", dec("200")),
                VoucherLineDraft::credit("2921", dec("100")),
                VoucherLineDraft::credit("2960", dec("100")),
            ],
        );
        assert_eq!(
            outcome(&[v], "2026-01-15", "100"),
            PayrollPaymentOutcome::Ambiguous
        );
    }

    #[test]
    fn a_line_and_a_combination_of_the_same_amount_are_ambiguous() {
        let v = voucher(
            1,
            "2026-01-15",
            vec![
                VoucherLineDraft::debit("5000", dec("1200")),
                VoucherLineDraft::credit("2960", dec("600")),
                VoucherLineDraft::credit("2921", dec("500")),
                VoucherLineDraft::credit("2922", dec("100")),
            ],
        );
        assert_eq!(
            outcome(&[v], "2026-01-15", "600"),
            PayrollPaymentOutcome::Ambiguous
        );
    }

    #[test]
    fn inactive_accounts_are_not_matched() {
        let mut chart = chart();
        for a in &mut chart {
            a.is_active = a.code != "2922";
        }
        let out = PayrollPayables::new(&[payroll(1, "2026-01-15")], &chart)
            .match_payments(&[pay("2026-02-12", dec("656.10"))]);
        assert_eq!(out, [PayrollPaymentOutcome::NoMatch]);
    }

    #[test]
    fn a_booked_tax_payment_settles_the_voucher_it_was_matched_to() {
        // Same withheld tax in both months, but January's taxes are still unpaid.
        let mut january = payroll(1, "2026-01-15");
        january.lines[4].amount = dec("50.00");
        january.lines[1].amount = dec("50.00");
        let v = [
            january,
            payroll(2, "2026-02-13"),
            payment(3, "2026-03-12", &[("2921", "600.00"), ("2922", "56.10")]),
        ];
        assert_eq!(matched(&v, "2026-03-12", "656.10"), None);
        assert!(matched(&v, "2026-03-12", "650.00").is_some());
    }

    #[test]
    fn hostile_ledgers_get_no_matches_instead_of_endless_work() {
        // Every payment misses every line, so each one would search all the vouchers.
        let mut v: Vec<Voucher> = (0..3_000).map(|n| payroll(n, "2026-01-15")).collect();
        v.extend((3_000..6_000).map(|n| payment(n, "2026-01-15", &[("2921", "0.01")])));
        let mut p = PayrollPayables::new(&v, &chart());
        let payments = vec![pay("2026-01-15", dec("0.01")); 100_000];
        assert!(p
            .match_payments(&payments)
            .iter()
            .all(|o| *o == PayrollPaymentOutcome::NoMatch));

        let mut p = PayrollPayables::new(&v[..1], &chart());
        p.work = 0;
        assert_eq!(
            p.match_payments(&[pay("2026-01-15", dec("2167.80"))]),
            [PayrollPaymentOutcome::NoMatch]
        );
    }

    #[test]
    fn reversals_cancel_payroll_and_reopen_payments() {
        let p = payroll(1, "2026-01-15");
        let undone = reversal(2, &p);
        assert_eq!(matched(&[p.clone(), undone], "2026-01-15", "2167.80"), None);

        let pay = payment(2, "2026-01-15", &[("2960", "2167.80")]);
        let undone = reversal(3, &pay);
        let again = reversal(4, &undone);
        let mut v = vec![p, pay, undone];
        assert!(matched(&v, "2026-01-16", "2167.80").is_some());
        v.push(again);
        assert_eq!(matched(&v, "2026-01-16", "2167.80"), None);
    }

    #[test]
    fn a_reversal_with_split_or_merged_lines_is_a_full_one() {
        use Side::{Credit as C, Debit as D};
        let reverses = |lines: &[(&str, Side, &str)], original: &[(&str, Side, &str)]| {
            let parse = |l: &[(&str, Side, &str)]| -> Vec<(String, Side, Decimal)> {
                l.iter()
                    .map(|(a, s, amount)| (a.to_string(), *s, dec(amount)))
                    .collect()
            };
            let (lines, original) = (parse(lines), parse(original));
            lines_reverse(
                lines.iter().map(|(a, s, d)| (a.as_str(), *s, *d)),
                original.iter().map(|(a, s, d)| (a.as_str(), *s, *d)),
            )
        };
        let v = [("4000", D, "100.00"), ("1910", C, "100.00")];
        let split = [
            ("1910", D, "60.00"),
            ("4000", C, "100"),
            ("1910", D, "40.00"),
        ];
        assert!(reverses(&split, &v));
        assert!(reverses(&v, &split));
        // Partial, too much, to another account, or the same way round.
        assert!(!reverses(&split[..1], &v));
        assert!(!reverses(&[("1910", D, "60"), ("4000", C, "60")], &v));
        assert!(!reverses(&[("1910", D, "101"), ("4000", C, "101")], &v));
        assert!(!reverses(&[("1910", D, "100"), ("4001", C, "100")], &v));
        assert!(!reverses(&v, &v));
        // Reversed and booked again right in the same voucher.
        assert!(!reverses(
            &[
                ("1910", D, "100"),
                ("4000", C, "100"),
                ("4100", D, "100"),
                ("1910", C, "100"),
            ],
            &v
        ));

        // The same account on both sides counts as its net amount.
        let both = [
            ("4000", D, "100"),
            ("4000", C, "20"),
            ("1910", C, "80"),
            ("2939", D, "5"),
            ("2939", C, "5"),
        ];
        assert!(reverses(&[("1910", D, "80"), ("4000", C, "80")], &both));

        // Nothing to compare by balance: only the same lines swapped.
        let moved = [("4000", D, "10"), ("4000", C, "10")];
        assert!(reverses(&moved, &moved));
        assert!(!reverses(&[("4000", D, "7"), ("4000", C, "7")], &moved));
        assert!(!reverses(&[], &moved));
        assert!(!reverses(&[], &v));
        assert!(!reverses(&[], &[]));
        assert!(!reverses(&v, &[]));

        // Too large for a sum: no panic, and the lines are compared as they are.
        let max = Decimal::MAX.to_string();
        let huge = [("4000", D, &*max), ("4000", D, &*max), ("1910", C, "1")];
        assert!(!reverses(&v, &huge));
        assert!(reverses(
            &[("1910", D, "1"), ("4000", C, &*max), ("4000", C, &*max)],
            &huge
        ));
    }

    #[test]
    fn a_payment_reversed_in_parts_reopens_the_liability() {
        let p = payroll(1, "2026-01-15");
        let pay = payment(2, "2026-01-15", &[("2960", "2167.80")]);
        let mut undone = reversal(3, &pay);
        let mut part = undone.lines[0].clone();
        part.amount = dec("0.80");
        undone.lines[0].amount -= part.amount;
        undone.lines.push(part);
        assert!(matched(&[p, pay, undone], "2026-01-16", "2167.80").is_some());
    }

    #[test]
    fn partial_and_combined_debits_close_lines() {
        // Part of the net pay was paid by hand: the line is no longer an exact match.
        let v = [
            payroll(1, "2026-01-15"),
            payment(2, "2026-01-15", &[("2960", "1000.00")]),
        ];
        assert_eq!(matched(&v, "2026-01-16", "740.00"), None);
        assert!(matched(&v, "2026-01-16", "656.10").is_some());

        // Both tax lines on one account, paid with one debit.
        let v = [
            voucher(1, "2026-01-15", payroll_lines("2921")),
            payment(2, "2026-02-12", &[("2921", "656.10")]),
        ];
        assert_eq!(matched(&v, "2026-02-12", "656.10"), None);
    }

    #[test]
    fn a_stale_match_cannot_be_taken_twice() {
        let mut p = PayrollPayables::new(&[payroll(1, "2026-01-15")], &chart());
        let mut fresh = p.clone();
        let PayrollPaymentOutcome::Matched(m) = p
            .match_payments(&[pay("2026-02-12", dec("656.10"))])
            .remove(0)
        else {
            panic!("no match");
        };
        let date = day("2026-02-12");
        assert!(!p.take(&m, date));
        // Outside the matching window
        assert!(!fresh.take(&m, day("2026-01-01")));
        assert!(!fresh.take(&m, day("2026-06-01")));
        assert!(fresh.take(&m, date));
        assert!(!fresh.take(&m, date));
        assert_eq!(m.debit_lines(dec("656.10")).unwrap().len(), 2);
        assert!(m.debit_lines(dec("656.11")).is_err());
    }

    #[test]
    fn negative_debits_in_a_damaged_file_are_ignored() {
        let max = Decimal::MAX;
        let v = [
            voucher(
                1,
                "2026-01-15",
                vec![
                    VoucherLineDraft::debit("5000", max),
                    VoucherLineDraft::credit("2960", max),
                ],
            ),
            voucher(
                2,
                "2026-01-16",
                vec![
                    VoucherLineDraft::debit("2960", -max),
                    VoucherLineDraft::credit("1910", -max),
                ],
            ),
        ];
        assert_eq!(matched(&v, "2026-01-17", "10.00"), None);
    }

    #[test]
    fn a_match_needs_a_full_search_for_alternatives() {
        let lines = |extra: usize, amount: &str| {
            let mut l = vec![
                VoucherLineDraft::debit("5000", dec("1.00")),
                VoucherLineDraft::credit("2921", dec("100.00")),
                VoucherLineDraft::credit("2922", dec("40.00")),
                VoucherLineDraft::credit("2960", dec("60.00")),
            ];
            l.extend((0..extra).map(|_| VoucherLineDraft::credit("2960", dec(amount))));
            [voucher(1, "2026-01-15", l)]
        };
        let ambiguous = PayrollPaymentOutcome::Ambiguous;
        // Larger lines cannot be part of the sum, however many there are
        assert_eq!(
            outcome(&lines(30, "1000.00"), "2026-01-16", "100.00"),
            ambiguous
        );
        // Too many smaller lines to rule out another posting
        assert_eq!(
            outcome(&lines(30, "7.00"), "2026-01-16", "100.00"),
            ambiguous
        );
    }

    #[test]
    fn an_unmatched_part_payment_closes_the_line_for_the_same_statement() {
        let part = |account| OutgoingPayment {
            fallback_account: Some(account),
            ..pay("2026-02-10", dec("50.00"))
        };
        let tax = pay("2026-02-12", dec("600.00"));
        let mut p = PayrollPayables::new(&[payroll(1, "2026-01-15")], &chart());
        let mut other = p.clone();
        assert_eq!(
            p.match_payments(&[tax, part("2921")]),
            [
                PayrollPaymentOutcome::NoMatch,
                PayrollPaymentOutcome::NoMatch
            ]
        );
        assert!(matches!(
            other.match_payments(&[tax, part("4000")])[0],
            PayrollPaymentOutcome::Matched(_)
        ));
    }

    #[test]
    fn a_chosen_account_is_kept_unless_the_match_debits_it() {
        let chosen = |account| OutgoingPayment {
            fallback_account: Some(account),
            is_account_chosen: true,
            ..pay("2026-02-12", dec("656.10"))
        };
        let p = PayrollPayables::new(&[payroll(1, "2026-01-15")], &chart());
        assert_eq!(
            p.clone().match_payments(&[chosen("4000")]),
            [PayrollPaymentOutcome::NoMatch]
        );
        // The tax payment is still split
        let out = p.clone().match_payments(&[chosen("2921")]);
        assert!(matches!(&out[0], PayrollPaymentOutcome::Matched(m) if m.lines.len() == 2));
    }

    #[test]
    fn unmatched_payments_settle_like_committed_ones() {
        let to = |account, date, amount| OutgoingPayment {
            fallback_account: Some(account),
            ..pay(date, dec(amount))
        };
        // The part payment belongs to the older debt of another kind
        let other_debt = voucher(
            1,
            "2026-01-02",
            vec![
                VoucherLineDraft::debit("1910", dec("900.00")),
                VoucherLineDraft::credit("2921", dec("900.00")),
            ],
        );
        let mut p = PayrollPayables::new(&[other_debt, payroll(2, "2026-01-15")], &chart());
        let out = p.match_payments(&[
            to("2921", "2026-02-10", "50.00"),
            to("2990", "2026-02-12", "600.00"),
        ]);
        assert!(matches!(out[1], PayrollPaymentOutcome::Matched(_)));

        // An exact payroll line comes before older debt, so the second payment is unambiguous
        let lines = |extra: &[&str]| {
            let mut l = vec![VoucherLineDraft::debit("5000", dec("1.00"))];
            l.extend(
                extra
                    .iter()
                    .map(|a| VoucherLineDraft::credit(*a, dec("100.00"))),
            );
            l
        };
        let mut old = lines(&["2921"]);
        old[0].account_code = "1910".into();
        let v = [
            voucher(1, "2026-01-02", old),
            voucher(2, "2026-01-15", lines(&["2921", "2960"])),
        ];
        let out = PayrollPayables::new(&v, &chart()).match_payments(&[
            to("2921", "2026-02-10", "100.00"),
            to("2990", "2026-02-12", "100.00"),
        ]);
        assert_eq!(out[0], PayrollPaymentOutcome::Ambiguous);
        let PayrollPaymentOutcome::Matched(m) = &out[1] else {
            panic!("no match");
        };
        assert_eq!(m.lines[0].account_code, "2960");

        // An ambiguous payment to 2921 is taken as 40.00 + 60.00, so 40.00 is no longer open
        let lines = vec![
            VoucherLineDraft::debit("5000", dec("400.00")),
            VoucherLineDraft::credit("2921", dec("200.00")),
            VoucherLineDraft::credit("2921", dec("40.00")),
            VoucherLineDraft::credit("2921", dec("60.00")),
            VoucherLineDraft::credit("2960", dec("100.00")),
        ];
        let mut p = PayrollPayables::new(&[voucher(1, "2026-01-15", lines)], &chart());
        assert_eq!(
            p.match_payments(&[
                to("2921", "2026-02-10", "100.00"),
                to("2990", "2026-02-12", "40.00"),
            ]),
            [
                PayrollPaymentOutcome::Ambiguous,
                PayrollPaymentOutcome::NoMatch
            ]
        );
    }
}
