//! Opening balances of a fiscal year compared with the closing balances they were taken from.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::NaiveDate;
use kirja_core::{
    shorten, Account, AccountType, DomainError, FiscalYear, PeriodLock, PeriodStatus, Side,
    StagedVoucher, StagedVoucherInput, StagedVoucherStatus, VoucherLineDraft,
    MAX_VOUCHER_DESCRIPTION_CHARS,
};
use rusqlite::Connection;
use rust_decimal::Decimal;
use serde::Serialize;

use crate::store::{
    begin_immediate, cancelled_vouchers, find_retained_earnings_account,
    insert_staged_voucher_in_tx, normalize_staged_input, parse_dec_col,
};
use crate::{LedgerStore, StorageError};

/// Start of the description of the opening voucher that [`LedgerStore::open_new_fiscal_year`]
/// books, before the name of the earlier year and `)`.
pub(crate) const OPENING_DESCRIPTION: &str = "Tilinavaus (loppusaldot kaudelta ";
/// Start of the description of a draft that books an [`OpeningDifference`]. The user can edit it, so
/// it identifies nothing.
const DIFFERENCE_DESCRIPTION: &str = "Tilinavauksen oikaisu (loppusaldot kaudelta ";
/// Start of the description of an opening line that holds the earlier year's profit or loss.
pub(crate) const RESULT_LINE_DESCRIPTION: &str = "Edellisen tilikauden ";
/// Source of a draft that books an [`OpeningDifference`]. It can't be set or removed by editing a
/// draft, and the draft stays in the ledger when it is booked, so this also tells which vouchers
/// are such corrections.
pub(crate) const DIFFERENCE_SOURCE: &str = "tilinavaus";

/// Description of the opening voucher with the balances of `from`. If another of `years` has the
/// same name, the dates tell which one it is.
pub(crate) fn opening_description(from: &FiscalYear, years: &[FiscalYear]) -> String {
    let text = if years.iter().any(|y| y.id != from.id && y.name == from.name) {
        dated_description(from)
    } else {
        format!("{OPENING_DESCRIPTION}{})", from.name)
    };
    // The name can be longer than the description of a new voucher.
    shorten(&text, MAX_VOUCHER_DESCRIPTION_CHARS)
}

fn dated_description(from: &FiscalYear) -> String {
    format!(
        "{OPENING_DESCRIPTION}{}, {}–{})",
        from.name,
        from.start_date.format("%-d.%-m.%Y"),
        from.end_date.format("%-d.%-m.%Y")
    )
}

/// Credits minus debits of a fiscal year, as they are carried forward: each balance sheet account
/// has its own balance, and income and expenses are one result.
#[derive(Debug, Default)]
pub(crate) struct ClosingBalances {
    pub accounts: BTreeMap<String, Decimal>,
    pub result: Decimal,
}

impl ClosingBalances {
    pub fn add(
        &mut self,
        types: &HashMap<&str, AccountType>,
        account: &str,
        side: Side,
        amount: Decimal,
    ) -> Result<(), StorageError> {
        let Some(account_type) = types.get(account) else {
            return Ok(());
        };
        let balance = if account_type.is_income_statement() {
            &mut self.result
        } else {
            self.accounts.entry(account.to_string()).or_default()
        };
        add_signed(balance, side, amount)
    }

    /// The balances with the result added to `result_account`, without zeros.
    fn with_result_on(&self, result_account: &str) -> Result<Balances, StorageError> {
        let mut balances = self.accounts.clone();
        let own = balances.entry(result_account.to_string()).or_default();
        *own = checked(own.checked_add(self.result))?;
        balances.retain(|_, b| !b.is_zero());
        Ok(balances)
    }
}

type Balances = BTreeMap<String, Decimal>;

fn checked(sum: Option<Decimal>) -> Result<Decimal, StorageError> {
    sum.ok_or_else(|| DomainError::ArithmeticOverflow.into())
}

fn add_signed(balance: &mut Decimal, side: Side, amount: Decimal) -> Result<(), StorageError> {
    *balance = checked(match side {
        Side::Credit => balance.checked_add(amount),
        Side::Debit => balance.checked_sub(amount),
    })?;
    Ok(())
}

/// `a - b` for every account, without zeros.
fn subtract(a: &Balances, b: &Balances) -> Result<Balances, StorageError> {
    let mut difference = a.clone();
    for (account, amount) in b {
        let d = difference.entry(account.clone()).or_default();
        *d = checked(d.checked_sub(*amount))?;
    }
    difference.retain(|_, d| !d.is_zero());
    Ok(difference)
}

/// An account whose opening balance is no longer the earlier year's closing balance. Amounts are
/// positive on the account's normal side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpeningDifferenceRow {
    /// Empty for the earlier year's result when no account for it is known.
    pub account_code: String,
    pub account_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub closing: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub opened: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub difference: Decimal,
}

/// A fiscal year whose opening balances no longer match the year they were carried forward from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpeningDifference {
    /// `None` if it can't be told which of several years with the same name it is.
    pub from_fiscal_year_id: Option<String>,
    pub from_fiscal_year_name: String,
    pub to_fiscal_year_id: String,
    pub to_fiscal_year_name: String,
    pub opening_voucher_id: String,
    pub rows: Vec<OpeningDifferenceRow>,
    /// The date for a voucher that books the difference: the first open day of the new year.
    pub fix_date: Option<NaiveDate>,
    /// Why the difference can't be booked in the new year and what to do instead, in Finnish.
    pub obstacle: Option<String>,
    /// A pending draft that corrects the opening voucher.
    pub pending_draft_id: Option<String>,
    #[serde(skip)]
    lines: Vec<VoucherLineDraft>,
}

struct YearVoucher {
    id: String,
    /// The order in which the vouchers were booked.
    rowid: i64,
    entry_date: String,
    corrects: Option<String>,
    lines: Vec<(String, Side, Decimal)>,
    /// The account of the line that holds the earlier year's result, if one says so.
    result_account: Option<String>,
}

fn year_vouchers(conn: &Connection, year_id: &str) -> Result<Vec<YearVoucher>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT v.rowid, v.id, v.entry_date, v.corrects_voucher_id,
                l.account_code, l.side, l.amount, l.description
         FROM vouchers v JOIN voucher_lines l ON l.voucher_id = v.id
         WHERE v.fiscal_year_id = ?1 ORDER BY v.rowid, l.line_no",
    )?;
    let mut rows = stmt.query([year_id])?;
    let mut vouchers: Vec<YearVoucher> = Vec::new();
    while let Some(r) = rows.next()? {
        let rowid = r.get(0)?;
        if vouchers.last().is_none_or(|v| v.rowid != rowid) {
            vouchers.push(YearVoucher {
                rowid,
                id: r.get(1)?,
                entry_date: r.get(2)?,
                corrects: r.get(3)?,
                lines: Vec::new(),
                result_account: None,
            });
        }
        let side: String = r.get(5)?;
        let side = Side::parse(&side)
            .ok_or_else(|| StorageError::CorruptedData(format!("invalid line side: {side}")))?;
        let amount = parse_dec_col(&r.get::<_, String>(6)?, "voucher_lines.amount")?;
        let account: String = r.get(4)?;
        let description: Option<String> = r.get(7)?;
        if let Some(v) = vouchers.last_mut() {
            if v.result_account.is_none()
                && description.is_some_and(|d| d.starts_with(RESULT_LINE_DESCRIPTION))
            {
                v.result_account = Some(account.clone());
            }
            v.lines.push((account, side, amount));
        }
    }
    Ok(vouchers)
}

/// The opening voucher of each year that kirja booked from an earlier year's balances, by the id
/// of the year. Imported opening vouchers don't tell which year they are from.
fn opening_vouchers(
    conn: &Connection,
    years: &[FiscalYear],
) -> Result<HashMap<String, (String, String)>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT fiscal_year_id, entry_date, id, description FROM vouchers
         WHERE corrects_voucher_id IS NULL AND substr(description, 1, length(?1)) = ?1
         ORDER BY rowid",
    )?;
    let mut rows = stmt.query([OPENING_DESCRIPTION])?;
    let mut found = HashMap::new();
    while let Some(r) = rows.next()? {
        let year_id: String = r.get(0)?;
        let date: String = r.get(1)?;
        let is_first_day = years
            .iter()
            .any(|y| y.id == year_id && y.start_date.to_string() == date);
        if is_first_day {
            found.entry(year_id).or_insert((r.get(2)?, r.get(3)?));
        }
    }
    Ok(found)
}

fn first_open_day(year: &FiscalYear, periods: &[PeriodLock]) -> Option<NaiveDate> {
    if year.status != PeriodStatus::Open {
        return None;
    }
    let locked: Vec<_> = periods
        .iter()
        .filter(|p| p.status == PeriodStatus::Locked)
        .collect();
    locked
        .iter()
        .filter_map(|p| p.end_date.succ_opt())
        .chain([year.start_date])
        .filter(|d| year.start_date <= *d && *d <= year.end_date)
        .filter(|d| {
            !locked
                .iter()
                .any(|p| p.start_date <= *d && *d <= p.end_date)
        })
        .min()
}

/// What to do about a difference between `from` and `to` when `to` has no open day.
fn locked_year_advice(from: &FiscalYear, to: &FiscalYear) -> String {
    let reason = if to.status == PeriodStatus::Locked {
        format!("Tilikausi '{}' on lukittu", to.name)
    } else {
        format!("Tilikauden '{}' kaikki päivät on lukittu", to.name)
    };
    format!(
        "{reason}, joten erotusta ei voi kirjata sille. Peru myöhässä kirjattu tosite \
         tilikaudella '{}' ja kirjaa se avoimelle tilikaudelle.",
        from.name
    )
}

fn add_all(balances: &mut Balances, added: &Balances) -> Result<(), StorageError> {
    for (account, amount) in added {
        let balance = balances.entry(account.clone()).or_default();
        *balance = checked(balance.checked_add(*amount))?;
    }
    Ok(())
}

/// What the year that `opening` opened should have opened with, and what it has.
struct Comparison {
    /// The account for a result that the opening voucher does not name, so that its line is described.
    unnamed_result_account: Option<String>,
    closing: Balances,
    opened: Balances,
}

/// Credits minus debits of each account, without zeros.
fn net_of<'a>(
    lines: impl Iterator<Item = (&'a str, Side, Decimal)>,
) -> Result<Balances, StorageError> {
    let mut net = Balances::new();
    for (account, side, amount) in lines {
        add_signed(net.entry(account.to_string()).or_default(), side, amount)?;
    }
    net.retain(|_, b| !b.is_zero());
    Ok(net)
}

/// Compare the vouchers `from` of the earlier year with the opening entries among `to`.
///
/// Besides the opening voucher, these are opening entries if they only have balance sheet accounts
/// and have not been reversed:
/// - corrections of the opening voucher on the first day, or in `corrections`, which are the
///   vouchers booked from the drafts of [`LedgerStore::draft_opening_difference`]
/// - other vouchers on the first day that booked exactly the difference there was at the time,
///   because that is how the difference had to be corrected before kirja noticed it. What has been
///   reversed since still counted then.
#[allow(clippy::too_many_arguments)]
fn compare(
    from: &[YearVoucher],
    to: &[YearVoucher],
    opening_id: &str,
    first_day: &str,
    accounts: &[Account],
    types: &HashMap<&str, AccountType>,
    cancelled: &HashSet<String>,
    corrections: &HashSet<String>,
) -> Result<Comparison, StorageError> {
    let is_correction = |v: &YearVoucher| {
        v.corrects.as_deref() == Some(opening_id)
            && (v.entry_date == first_day || corrections.contains(&v.id))
    };
    let is_candidate = |v: &YearVoucher| {
        v.id == opening_id
            || ((is_correction(v) || (v.corrects.is_none() && v.entry_date == first_day))
                && v.lines.iter().all(|(account, _, _)| {
                    types
                        .get(account.as_str())
                        .is_some_and(AccountType::is_balance_sheet)
                }))
    };

    // The user may have chosen the account when the year was opened, so look there first. Texts of
    // other vouchers don't count: anyone can edit those before they are booked.
    let named_account = to
        .iter()
        .find(|v| v.id == opening_id && is_candidate(v))
        .and_then(|v| v.result_account.clone());
    let is_result_named = named_account.is_some();
    let result_account =
        named_account.or_else(|| find_retained_earnings_account(accounts).map(|a| a.code.clone()));
    let result_key = result_account.clone().unwrap_or_default();

    let mut closing = ClosingBalances::default();
    // The opening balances as they were at the time, and the entries that made them.
    let mut opened_then = Balances::new();
    let mut entries: HashMap<&str, Balances> = HashMap::new();
    let mut earlier = from.iter().peekable();
    for v in to {
        while let Some(e) = earlier.next_if(|e| e.rowid < v.rowid) {
            for (account, side, amount) in &e.lines {
                closing.add(types, account, *side, *amount)?;
            }
        }
        let net = net_of(v.lines.iter().map(|(a, s, d)| (a.as_str(), *s, *d)))?;
        let reverses_entry = v
            .corrects
            .as_deref()
            .and_then(|id| entries.get(id))
            .is_some_and(|entry| {
                entry.len() == net.len() && entry.iter().all(|(a, b)| net.get(a) == Some(&-*b))
            });
        let is_opening_entry = reverses_entry
            || (is_candidate(v)
                && (v.id == opening_id
                    || is_correction(v)
                    || (!net.is_empty()
                        && subtract(&closing.with_result_on(&result_key)?, &opened_then)? == net)));
        if is_opening_entry {
            add_all(&mut opened_then, &net)?;
            entries.insert(&v.id, net);
        }
    }
    // A reversal can also be in a later year.
    let mut opened = Balances::new();
    for (_, net) in entries.iter().filter(|(id, _)| !cancelled.contains(**id)) {
        add_all(&mut opened, net)?;
    }
    for e in earlier {
        for (account, side, amount) in &e.lines {
            closing.add(types, account, *side, *amount)?;
        }
    }
    Ok(Comparison {
        unnamed_result_account: result_account
            .filter(|_| !is_result_named && !closing.result.is_zero()),
        closing: closing.with_result_on(&result_key)?,
        opened,
    })
}

impl LedgerStore {
    /// Fiscal years whose opening balances no longer match the closing balances of the year they
    /// were carried forward from, because that year was changed afterwards. Oldest first.
    ///
    /// Only opening vouchers that kirja booked itself are compared: a year opened without
    /// balances, or imported with its own opening voucher, is not expected to match. Neither is a
    /// year whose opening voucher has been reversed. Two locked years are left out, because
    /// neither can be corrected.
    pub fn opening_differences(&self) -> Result<Vec<OpeningDifference>, StorageError> {
        let conn = self.connection();
        // `kirja check` also calls this for a ledger that other commands refuse to open.
        crate::store::reject_unexpected_schema_objects(conn)?;
        let years = self.list_fiscal_years()?;
        let openings = opening_vouchers(conn, &years)?;
        if openings.is_empty() {
            return Ok(Vec::new());
        }
        let accounts = self.list_accounts()?;
        let types: HashMap<&str, AccountType> = accounts
            .iter()
            .map(|a| (a.code.as_str(), a.account_type))
            .collect();
        let cancelled = cancelled_vouchers(conn)?;
        let corrections = self.difference_vouchers()?;

        let mut found = Vec::new();
        for to in &years {
            let Some((opening_id, description)) = openings.get(&to.id) else {
                continue;
            };
            if cancelled.contains(opening_id) {
                continue;
            }
            let is_text = |text: String| {
                *description == text
                    || *description == shorten(&text, MAX_VOUCHER_DESCRIPTION_CHARS)
            };
            let sources: Vec<&FiscalYear> = years
                .iter()
                .rev()
                .filter(|y| {
                    y.start_date < to.start_date
                        && (is_text(format!("{OPENING_DESCRIPTION}{})", y.name))
                            || is_text(dated_description(y)))
                })
                .collect();
            if sources.is_empty()
                || (to.status == PeriodStatus::Locked
                    && sources.iter().all(|y| y.status == PeriodStatus::Locked))
            {
                continue;
            }
            let to_vouchers = year_vouchers(conn, &to.id)?;
            let first_day = to.start_date.to_string();
            let compare = |from: &[YearVoucher], to: &[YearVoucher]| {
                compare(
                    from,
                    to,
                    opening_id,
                    &first_day,
                    &accounts,
                    &types,
                    &cancelled,
                    &corrections,
                )
            };

            let mut matching = Vec::new();
            for &year in &sources {
                let vouchers = year_vouchers(conn, &year.id)?;
                // Openings booked by older versions don't tell years with the same name apart. The
                // right one had the balances of the opening voucher when that was booked.
                if sources.len() > 1 {
                    let Some(at) = to_vouchers.iter().position(|v| v.id == *opening_id) else {
                        continue;
                    };
                    let before = vouchers.partition_point(|v| v.rowid < to_vouchers[at].rowid);
                    let then = compare(&vouchers[..before], &to_vouchers[at..=at])?;
                    if then.closing != then.opened {
                        continue;
                    }
                }
                matching.push((year, vouchers));
            }
            if to.status == PeriodStatus::Locked
                && matching
                    .iter()
                    .all(|(y, _)| y.status == PeriodStatus::Locked)
            {
                continue;
            }
            if matching.len() > 1 {
                // Never guess: a correction from the wrong year would be a wrong entry.
                for (year, vouchers) in &matching {
                    let result = compare(vouchers, &to_vouchers)?;
                    if result.closing != result.opened {
                        found.push(self.unknown_source(year, to, opening_id)?);
                        break;
                    }
                }
                continue;
            }
            let Some((from, from_vouchers)) = matching.pop() else {
                continue;
            };
            let result = compare(&from_vouchers, &to_vouchers)?;
            let difference = subtract(&result.closing, &result.opened)?;
            if !difference.is_empty() {
                found.push(
                    self.describe_difference(from, to, opening_id, &accounts, result, difference)?,
                );
            }
        }
        Ok(found)
    }

    /// The difference of a year opened from one of several years with the name and balances of
    /// `from`.
    fn unknown_source(
        &self,
        from: &FiscalYear,
        to: &FiscalYear,
        opening_id: &str,
    ) -> Result<OpeningDifference, StorageError> {
        let advice = match first_open_day(to, &self.list_vat_periods(&to.id)?) {
            Some(day) => format!(
                "Vertaa saldoja itse ja kirjaa erotus tilikaudelle '{}' päivälle {}.{}",
                to.name,
                day.format("%-d.%-m.%Y"),
                // Only a voucher on the first day is taken for an opening entry.
                if day == to.start_date {
                    ""
                } else {
                    " Tilikauden ensimmäinen päivä on lukittu, joten tämä ilmoitus ei poistu."
                }
            ),
            None => locked_year_advice(from, to),
        };
        Ok(OpeningDifference {
            from_fiscal_year_id: None,
            from_fiscal_year_name: from.name.clone(),
            to_fiscal_year_id: to.id.clone(),
            to_fiscal_year_name: to.name.clone(),
            opening_voucher_id: opening_id.to_string(),
            rows: Vec::new(),
            fix_date: None,
            obstacle: Some(format!(
                "Aiempia tilikausia nimeltä '{}' on useita, eikä tilinavauksesta näe, miltä niistä \
                 saldot siirrettiin. Siksi erotusta ei voi laskea eikä luonnosta tehdä. {advice}",
                from.name
            )),
            pending_draft_id: self
                .pending_difference_draft(&to.id, opening_id)?
                .map(|d| d.id),
            lines: Vec::new(),
        })
    }

    /// Ids of the vouchers booked from the drafts of [`Self::draft_opening_difference`].
    pub(crate) fn difference_vouchers(&self) -> Result<HashSet<String>, StorageError> {
        if !self.has_table("staged_vouchers")? {
            return Ok(HashSet::new());
        }
        let mut stmt = self.connection().prepare(
            "SELECT committed_voucher_id FROM staged_vouchers
             WHERE source = ?1 AND committed_voucher_id IS NOT NULL",
        )?;
        let ids = stmt
            .query_map([DIFFERENCE_SOURCE], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// Refuse a draft of [`Self::draft_opening_difference`] that no longer books exactly the
    /// difference there is: the earlier year has changed, the difference has been booked in another
    /// way, or the draft's accounts, amounts or VAT codes were edited. Its date and texts, and how
    /// the amounts are split into lines, are up to the user. Other drafts always pass.
    pub(crate) fn check_difference_draft(&self, draft: &StagedVoucher) -> Result<(), StorageError> {
        if draft.source.as_deref() != Some(DIFFERENCE_SOURCE) {
            return Ok(());
        }
        let current = self
            .opening_differences()?
            .into_iter()
            .find(|d| d.to_fiscal_year_id == draft.fiscal_year_id)
            .ok_or(StorageError::OpeningDifferenceGone)?;
        if let Some(obstacle) = current.obstacle {
            return Err(StorageError::OpeningDifferenceBlocked(obstacle));
        }
        // A voucher with other accounts would not count as an opening entry once booked.
        let accounts = self.list_accounts()?;
        let is_on_balance_sheet = |code: &str| {
            accounts
                .iter()
                .any(|a| a.code == code && a.account_type.is_balance_sheet())
        };
        if !draft
            .lines
            .iter()
            .all(|l| is_on_balance_sheet(&l.account_code))
        {
            return Err(StorageError::OpeningDifferenceIncomeAccount);
        }
        let drafted = net_of(
            draft
                .lines
                .iter()
                .map(|l| (l.account_code.as_str(), l.side, l.amount)),
        )?;
        let expected = net_of(
            current
                .lines
                .iter()
                .map(|l| (l.account_code.as_str(), l.side, l.amount)),
        )?;
        let is_current = draft.corrects_voucher_id.as_ref() == Some(&current.opening_voucher_id)
            && drafted == expected
            && draft
                .lines
                .iter()
                .all(|l| l.vat_code.is_none() && l.vat_rate.is_none() && l.vat_amount.is_none());
        if is_current {
            Ok(())
        } else {
            Err(StorageError::OpeningDifferenceChanged)
        }
    }

    fn describe_difference(
        &self,
        from: &FiscalYear,
        to: &FiscalYear,
        opening_id: &str,
        accounts: &[Account],
        result: Comparison,
        difference: Balances,
    ) -> Result<OpeningDifference, StorageError> {
        let mut rows = Vec::with_capacity(difference.len());
        let mut lines = Vec::with_capacity(difference.len());
        for (code, amount) in &difference {
            let account = accounts.iter().find(|a| a.code == *code);
            let is_debit = account.is_some_and(|a| a.account_type.normal_side() == Side::Debit);
            let shown = |d: Decimal| {
                // Minus zero would be shown as -0,00.
                let mut d = if is_debit && !d.is_zero() { -d } else { d };
                d.rescale(2);
                d
            };
            let balance = |b: &Balances| shown(b.get(code).copied().unwrap_or_default());
            rows.push(OpeningDifferenceRow {
                account_code: code.clone(),
                account_name: account
                    .map_or("Edellisen tilikauden tulos", |a| a.name.as_str())
                    .to_string(),
                closing: balance(&result.closing),
                opened: balance(&result.opened),
                difference: shown(*amount),
            });
            let line = if amount.is_sign_negative() {
                VoucherLineDraft::debit(code, amount.abs())
            } else {
                VoucherLineDraft::credit(code, *amount)
            };
            lines.push(if result.unnamed_result_account.as_ref() == Some(code) {
                line.with_description(format!("{RESULT_LINE_DESCRIPTION}tulos"))
            } else {
                line
            });
        }

        let open_day = first_open_day(to, &self.list_vat_periods(&to.id)?);
        let obstacle = if difference.contains_key("") {
            Some(
                "Tilikartassa ei ole tiliä, jolle edellisen tilikauden tulos siirretään. Lisää \
                 oman pääoman tili, esimerkiksi 'Edellisten tilikausien voitto (tappio)'."
                    .to_string(),
            )
        } else if open_day.is_none() {
            Some(locked_year_advice(from, to))
        } else {
            None
        };
        Ok(OpeningDifference {
            from_fiscal_year_id: Some(from.id.clone()),
            from_fiscal_year_name: from.name.clone(),
            to_fiscal_year_id: to.id.clone(),
            to_fiscal_year_name: to.name.clone(),
            opening_voucher_id: opening_id.to_string(),
            rows,
            fix_date: open_day.filter(|_| obstacle.is_none()),
            obstacle,
            pending_draft_id: self
                .pending_difference_draft(&to.id, opening_id)?
                .map(|d| d.id),
            lines,
        })
    }

    fn pending_difference_draft(
        &self,
        year_id: &str,
        opening_id: &str,
    ) -> Result<Option<StagedVoucher>, StorageError> {
        if !self.has_table("staged_vouchers")? {
            return Ok(None);
        }
        Ok(self
            .list_staged_vouchers(Some(year_id), Some(StagedVoucherStatus::Pending))?
            .into_iter()
            .find(|d| {
                d.corrects_voucher_id.as_deref() == Some(opening_id)
                    && d.source.as_deref() == Some(DIFFERENCE_SOURCE)
            }))
    }

    /// Make a draft that books the opening difference of a fiscal year, for the user to approve.
    /// A pending draft made earlier is updated instead, so that approving both can't book the
    /// difference twice.
    pub fn draft_opening_difference(
        &mut self,
        fiscal_year_id: &str,
    ) -> Result<StagedVoucher, StorageError> {
        // Everything is read under the write lock, so that another process can't make the same
        // draft in between.
        let series_code = self.default_series("TP")?;
        let tx = begin_immediate(self.connection())?;
        let difference = self
            .opening_differences()?
            .into_iter()
            .find(|d| d.to_fiscal_year_id == fiscal_year_id)
            .ok_or(StorageError::NoOpeningDifference)?;
        let Some(entry_date) = difference.fix_date else {
            return Err(StorageError::OpeningDifferenceBlocked(
                difference.obstacle.unwrap_or_default(),
            ));
        };
        self.ensure_voucher_series(&series_code, "Tilinpäätöstosite")?;
        let from = shorten(&difference.from_fiscal_year_name, 500);
        let input = StagedVoucherInput {
            fiscal_year_id: fiscal_year_id.to_string(),
            series_code,
            entry_date,
            description: format!("{DIFFERENCE_DESCRIPTION}{from})"),
            reference: None,
            corrects_voucher_id: Some(difference.opening_voucher_id.clone()),
            source: Some(DIFFERENCE_SOURCE.into()),
            notes: Some(format!(
                "Tilikauden {from} saldot ovat muuttuneet tilinavauksen jälkeen. Tämä tosite \
                 kirjaa erotuksen."
            )),
            lines: difference.lines,
        };
        match self.pending_difference_draft(fiscal_year_id, &difference.opening_voucher_id)? {
            Some(d) => {
                tx.commit()?;
                self.update_staged_voucher_if_unchanged(&d.id, input, Some(d.updated_at))
            }
            None => {
                let draft = insert_staged_voucher_in_tx(&tx, normalize_staged_input(self, input)?)?;
                tx.commit()?;
                Ok(draft)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InitLedgerParams, OpenNewFiscalYearParams, RetainedEarningsAccount};
    use kirja_core::{TemplateKind, Voucher, VoucherDraft};
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn day(s: &str) -> NaiveDate {
        NaiveDate::from_str(s).unwrap()
    }

    fn ledger() -> (LedgerStore, String) {
        let store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Avaus Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: day("2026-01-01"),
            fiscal_year_end: day("2026-12-31"),
        })
        .unwrap();
        let year = store.list_fiscal_years().unwrap()[0].id.clone();
        (store, year)
    }

    /// Book `amount` from the account `credit` to the account `debit`.
    fn book(
        store: &mut LedgerStore,
        year: &str,
        date: &str,
        debit: &str,
        credit: &str,
        amount: &str,
    ) -> Voucher {
        let series_code = store.default_series("MU").unwrap();
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: year.into(),
                series_code,
                entry_date: day(date),
                description: "Tosite".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit(debit, dec(amount)),
                    VoucherLineDraft::credit(credit, dec(amount)),
                ],
            })
            .unwrap()
    }

    /// Open the calendar year `name`, with the balances of the year `from`.
    fn open(store: &mut LedgerStore, name: &str, from: Option<&str>) -> (String, Option<Voucher>) {
        let params = OpenNewFiscalYearParams {
            name: name.into(),
            start_date: day(&format!("{name}-01-01")),
            end_date: day(&format!("{name}-12-31")),
            carry_forward_from_fy_id: from.map(Into::into),
            retained_earnings_account: RetainedEarningsAccount::Automatic,
        };
        // Some tests need the gaps and skipped years that older versions allowed.
        let opened = store.open_fiscal_year(params, true).unwrap();
        (opened.fiscal_year.id, opened.opening_voucher)
    }

    /// A ledger with sales of 1 000 in 2026 and the balances carried forward to 2027.
    fn carried() -> (LedgerStore, String, String, Voucher) {
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "3000", "1000");
        let (y27, opening) = open(&mut store, "2027", Some(&y26));
        (store, y26, y27, opening.unwrap())
    }

    /// Account, closing balance, opening balance and difference of every row.
    fn rows(d: &OpeningDifference) -> Vec<(String, String, String, String)> {
        d.rows
            .iter()
            .map(|r| {
                (
                    r.account_code.clone(),
                    r.closing.to_string(),
                    r.opened.to_string(),
                    r.difference.to_string(),
                )
            })
            .collect()
    }

    fn row(a: &str, closing: &str, opened: &str, d: &str) -> (String, String, String, String) {
        (a.into(), closing.into(), opened.into(), d.into())
    }

    fn approve_fix(store: &mut LedgerStore, year: &str) -> Voucher {
        let draft = store.draft_opening_difference(year).unwrap();
        store.commit_staged_voucher(&draft.id).unwrap()
    }

    #[test]
    fn later_changes_are_found_and_corrected_by_an_approved_draft() {
        let (mut store, y26, y27, opening) = carried();
        assert_eq!(store.opening_differences().unwrap(), []);
        assert!(matches!(
            store.draft_opening_difference(&y27),
            Err(StorageError::NoOpeningDifference)
        ));

        // A change within income and expenses does not change any balance.
        book(&mut store, &y26, "2026-12-31", "8790", "3000", "5");
        assert_eq!(store.opening_differences().unwrap(), []);

        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100.50");
        let found = store.opening_differences().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].fix_date, Some(day("2027-01-01")));
        assert_eq!(found[0].obstacle, None);
        assert_eq!(
            rows(&found[0]),
            [
                row("2280", "899.50", "1000.00", "-100.50"),
                row("2960", "100.50", "0.00", "100.50"),
            ]
        );

        // Nothing is booked before the draft is approved, and asking again updates the draft.
        let draft = store.draft_opening_difference(&y27).unwrap();
        assert_eq!(store.list_vouchers(&y27, None, None).unwrap().len(), 1);
        book(&mut store, &y26, "2026-12-31", "1910", "3000", "10");
        let updated = store.draft_opening_difference(&y27).unwrap();
        assert_eq!(updated.id, draft.id);
        assert_eq!(
            store.opening_differences().unwrap()[0].pending_draft_id,
            Some(draft.id.clone())
        );
        let fix = store.commit_staged_voucher(&draft.id).unwrap();
        assert_eq!(fix.entry_date, day("2027-01-01"));
        assert_eq!(fix.corrects_voucher_id.as_ref(), Some(&opening.id));
        assert!(fix.lines.iter().all(|l| l.vat_code.is_none()));
        assert_eq!(store.opening_differences().unwrap(), []);

        // Only the change after the correction is left.
        book(&mut store, &y26, "2026-12-31", "1910", "3000", "7");
        assert_eq!(
            rows(&store.opening_differences().unwrap()[0]),
            [
                row("1910", "1017.00", "1010.00", "7.00"),
                row("2280", "916.50", "909.50", "7.00"),
            ]
        );
        approve_fix(&mut store, &y27);

        // An account without an opening balance shows 0.00 also on the debit side.
        book(&mut store, &y26, "2026-12-31", "1701", "3000", "9");
        assert_eq!(
            rows(&store.opening_differences().unwrap()[0])[0],
            row("1701", "9.00", "0.00", "9.00")
        );
        approve_fix(&mut store, &y27);
        assert_eq!(store.opening_differences().unwrap(), []);

        // Reversing a correction brings its difference back.
        store
            .reverse_voucher(&fix.id, day("2027-02-01"), None, None)
            .unwrap();
        assert_eq!(store.opening_differences().unwrap()[0].rows.len(), 3);
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn a_correction_booked_by_hand_counts_but_other_vouchers_do_not() {
        let (mut store, y26, y27, _) = carried();
        book(&mut store, &y27, "2027-01-01", "1901", "1910", "50");
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        // On the first day too, but not the difference.
        book(&mut store, &y27, "2027-01-01", "2280", "2960", "30");
        assert_eq!(store.opening_differences().unwrap().len(), 1);
        book(&mut store, &y27, "2027-01-01", "2280", "2960", "100");
        assert_eq!(store.opening_differences().unwrap(), []);

        book(&mut store, &y26, "2026-12-31", "8790", "2960", "1");
        assert_eq!(
            rows(&store.opening_differences().unwrap()[0])[1],
            row("2960", "101.00", "100.00", "1.00")
        );
    }

    #[test]
    fn a_correction_by_hand_counts_also_when_an_earlier_one_is_reversed_later() {
        let (mut store, y26, y27, _) = carried();
        book(&mut store, &y26, "2026-12-30", "8790", "2960", "100");
        let first = book(&mut store, &y27, "2027-01-01", "2280", "2960", "100");
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "50");
        book(&mut store, &y27, "2027-01-01", "2280", "2960", "50");
        assert_eq!(store.opening_differences().unwrap(), []);
        let reversal = store
            .reverse_voucher(&first.id, day("2027-02-01"), None, None)
            .unwrap();
        assert_eq!(
            rows(&store.opening_differences().unwrap()[0])[1],
            row("2960", "150.00", "50.00", "100.00")
        );
        // Reversing the reversal brings the correction back.
        store
            .reverse_voucher(&reversal.id, day("2027-02-02"), None, None)
            .unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);
    }

    fn edit(store: &mut LedgerStore, id: &str, change: impl FnOnce(&mut StagedVoucherInput)) {
        let d = store.get_staged_voucher(id).unwrap();
        let lines = d.to_voucher_draft().lines;
        let mut input = StagedVoucherInput {
            fiscal_year_id: d.fiscal_year_id,
            series_code: d.series_code,
            entry_date: d.entry_date,
            description: d.description,
            reference: d.reference,
            corrects_voucher_id: d.corrects_voucher_id,
            source: d.source,
            notes: d.notes,
            lines,
        };
        change(&mut input);
        store.update_staged_voucher(id, input).unwrap();
    }

    #[test]
    fn a_draft_is_booked_only_if_it_is_still_the_difference() {
        let (mut store, y26, y27, _) = carried();
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        let draft = store.draft_opening_difference(&y27).unwrap();
        let refused = |s: &mut LedgerStore, expected: &str| {
            let before = s.list_vouchers(&y27, None, None).unwrap().len();
            let shown = s.get_staged_voucher(&draft.id).unwrap();
            let seen: Vec<_> = s
                .list_staged_vouchers(Some(&y27), Some(StagedVoucherStatus::Pending))
                .unwrap()
                .into_iter()
                .map(|d| (d.id, d.updated_at))
                .collect();
            for err in [
                s.validate_staged_voucher(&shown).unwrap_err(),
                s.commit_staged_voucher(&draft.id).unwrap_err(),
                s.commit_pending_staged_vouchers(&y27, &seen).unwrap_err(),
            ] {
                assert!(err.to_string().contains(expected), "{err}");
            }
            assert_eq!(s.list_vouchers(&y27, None, None).unwrap().len(), before);
        };

        // The old year changes.
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "1");
        refused(&mut store, "Tee luonnos uudelleen");
        assert_eq!(store.draft_opening_difference(&y27).unwrap().id, draft.id);
        // The amounts, accounts, VAT codes or the corrected voucher are edited.
        edit(&mut store, &draft.id, |i| {
            i.lines.iter_mut().for_each(|l| l.amount = dec("5"));
        });
        refused(&mut store, "Tee luonnos uudelleen");
        store.draft_opening_difference(&y27).unwrap();
        edit(&mut store, &draft.id, |i| {
            i.lines[0].vat_code = Some("OSTO24".into());
        });
        refused(&mut store, "Tee luonnos uudelleen");
        store.draft_opening_difference(&y27).unwrap();
        edit(&mut store, &draft.id, |i| i.corrects_voucher_id = None);
        refused(&mut store, "Tee luonnos uudelleen");
        edit(&mut store, &draft.id, |i| {
            i.corrects_voucher_id = draft.corrects_voucher_id.clone();
        });
        // The difference is booked by hand.
        let by_hand = book(&mut store, &y27, "2027-01-01", "2280", "2960", "101");
        refused(&mut store, "Poista luonnos");
        store
            .reverse_voucher(&by_hand.id, day("2027-01-02"), None, None)
            .unwrap();

        // Lines on income and expenses would keep the voucher from being counted, even if they
        // cancel each other.
        edit(&mut store, &draft.id, |i| {
            i.lines.push(VoucherLineDraft::debit("3000", dec("1")));
            i.lines.push(VoucherLineDraft::credit("3000", dec("1")));
        });
        refused(&mut store, "vain taseen tileille");
        store.draft_opening_difference(&y27).unwrap();

        // The date, the texts and the split into lines are up to the user.
        edit(&mut store, &draft.id, |i| {
            i.entry_date = day("2027-03-01");
            i.description = "Omin sanoin".into();
            i.lines[0].amount = dec("100");
            i.lines.push(VoucherLineDraft::debit("2280", dec("1")));
        });
        store.commit_staged_voucher(&draft.id).unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);
    }

    #[test]
    fn a_renamed_correction_is_still_one() {
        let (mut store, y26, y27, opening) = carried();
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        store
            .lock_vat_period(&y27, day("2027-01-01"), day("2027-01-31"))
            .unwrap();
        let draft = store.draft_opening_difference(&y27).unwrap();
        edit(&mut store, &draft.id, |i| {
            i.description = "Siirtovelan korjaus".into();
            i.source = Some("desktop".into());
        });
        assert_eq!(store.draft_opening_difference(&y27).unwrap().id, draft.id);
        assert_eq!(store.list_staged_vouchers(None, None).unwrap().len(), 1);
        edit(&mut store, &draft.id, |i| {
            i.description = "Siirtovelan korjaus".into();
        });
        store.commit_staged_voucher(&draft.id).unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);

        // A partial correction made by hand after the first day is not an opening entry, whatever
        // it is called, and its draft can't pretend to be one.
        let mut input = StagedVoucherInput {
            fiscal_year_id: y27.clone(),
            series_code: "MU".into(),
            entry_date: day("2027-02-02"),
            description: format!("{DIFFERENCE_DESCRIPTION}2026)"),
            reference: None,
            corrects_voucher_id: Some(opening.id),
            source: Some(DIFFERENCE_SOURCE.into()),
            notes: None,
            lines: vec![
                VoucherLineDraft::debit("2280", dec("3")),
                VoucherLineDraft::credit("2960", dec("3")),
            ],
        };
        assert!(matches!(
            store.create_staged_voucher(input.clone()),
            Err(StorageError::ReservedDraftSource(_))
        ));
        input.source = None;
        let own = store.create_staged_voucher(input).unwrap();
        store.commit_staged_voucher(&own.id).unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);
    }

    #[test]
    fn two_programs_make_one_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let (store, _) = ledger();
        store
            .connection()
            .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        let mut store = LedgerStore::open(&path).unwrap();
        let y26 = store.list_fiscal_years().unwrap()[0].id.clone();
        book(&mut store, &y26, "2026-06-01", "1910", "3000", "1000");
        let (y27, _) = open(&mut store, "2027", Some(&y26));
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");

        let start = std::sync::Barrier::new(4);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    let mut other = LedgerStore::open(&path).unwrap();
                    start.wait();
                    // An update can be refused because another one was just made.
                    let _ = other.draft_opening_difference(&y27);
                });
            }
        });
        assert_eq!(store.list_staged_vouchers(None, None).unwrap().len(), 1);
    }

    #[test]
    fn years_without_a_kirja_opening_voucher_are_not_compared() {
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "3000", "1000");
        let (y27, opening) = open(&mut store, "2027", None);
        assert!(opening.is_none());
        // An imported opening voucher
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: y27.clone(),
                series_code: "MU".into(),
                entry_date: day("2027-01-01"),
                description: "Tilikauden avaus (Demo)".into(),
                reference: Some("TLK-AVAUS".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("7")),
                    VoucherLineDraft::credit("2280", dec("7")),
                ],
            })
            .unwrap();
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        assert_eq!(store.opening_differences().unwrap(), []);

        // A year whose opening voucher was reversed is opened by hand.
        let (mut store, y26, _, opening) = carried();
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        store
            .reverse_voucher(&opening.id, day("2027-01-01"), None, None)
            .unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);
    }

    #[test]
    fn a_change_moves_on_one_year_at_a_time_over_gaps_and_series() {
        let (mut store, y26, y27, _) = carried();
        store
            .connection()
            .execute("UPDATE organization SET single_series_code = NULL", [])
            .unwrap();
        // 2028 is missing.
        let (y29, _) = open(&mut store, "2029", Some(&y27));
        let years = |s: &LedgerStore| -> Vec<String> {
            s.opening_differences()
                .unwrap()
                .into_iter()
                .map(|d| d.to_fiscal_year_name)
                .collect()
        };
        assert!(years(&store).is_empty());
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        assert_eq!(years(&store), ["2027"]);
        assert_eq!(approve_fix(&mut store, &y27).series_code, "TP");
        assert_eq!(years(&store), ["2029"]);
        approve_fix(&mut store, &y29);
        assert!(years(&store).is_empty());
    }

    #[test]
    fn years_with_the_same_name_are_told_apart_by_their_balances() {
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "3000", "1000");
        let same_name = store
            .create_fiscal_year("2026", day("2027-01-01"), day("2027-12-31"))
            .unwrap();
        book(&mut store, &same_name.id, "2027-06-01", "1910", "3000", "5");
        open(&mut store, "2028", Some(&y26));
        assert_eq!(store.opening_differences().unwrap(), []);
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        let found = store.opening_differences().unwrap();
        assert_eq!(found[0].from_fiscal_year_id.as_ref(), Some(&y26));
        assert_eq!(found[0].rows.len(), 2);
    }

    #[test]
    fn years_with_the_same_name_and_balances_are_told_apart_by_their_dates() {
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "3000", "1000");
        let same_name = store
            .create_fiscal_year("2026", day("2027-01-01"), day("2027-12-31"))
            .unwrap();
        book(
            &mut store,
            &same_name.id,
            "2027-06-01",
            "1910",
            "3000",
            "1000",
        );
        let (_, opening) = open(&mut store, "2028", Some(&y26));
        assert_eq!(
            opening.unwrap().description,
            "Tilinavaus (loppusaldot kaudelta 2026, 1.1.2026–31.12.2026)"
        );
        book(&mut store, &same_name.id, "2027-12-31", "8790", "2960", "7");
        assert_eq!(store.opening_differences().unwrap(), []);
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        let found = store.opening_differences().unwrap();
        assert_eq!(found[0].from_fiscal_year_id.as_ref(), Some(&y26));
    }

    #[test]
    fn a_source_year_that_cannot_be_told_is_not_guessed() {
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "3000", "1000");
        // The opening as older versions described it: the other year gets its name afterwards.
        let other = store
            .create_fiscal_year("Muu", day("2027-01-01"), day("2027-12-31"))
            .unwrap();
        book(&mut store, &other.id, "2027-06-01", "1910", "3000", "1000");
        let (y28, _) = open(&mut store, "2028", Some(&y26));
        store
            .connection()
            .execute(
                "UPDATE fiscal_years SET name = '2026' WHERE name = 'Muu'",
                [],
            )
            .unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);

        for (year, date) in [(&other.id, "2027-12-31"), (&y26, "2026-12-31")] {
            book(&mut store, year, date, "8790", "2960", "100");
            let found = store.opening_differences().unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].from_fiscal_year_id, None);
            assert_eq!((found[0].rows.len(), found[0].fix_date), (0, None));
            let obstacle = found[0].obstacle.as_ref().unwrap();
            assert!(obstacle.contains("on useita"));
            assert!(obstacle.ends_with("kirjaa erotus tilikaudelle '2028' päivälle 1.1.2028."));
            assert!(matches!(
                store.draft_opening_difference(&y28),
                Err(StorageError::OpeningDifferenceBlocked(_))
            ));
        }

        // The advice is something that can be done in spite of locks.
        let advice = |s: &LedgerStore| {
            s.opening_differences().unwrap()[0]
                .obstacle
                .clone()
                .unwrap()
        };
        store
            .lock_vat_period(&y28, day("2028-01-01"), day("2028-01-31"))
            .unwrap();
        let text = advice(&store);
        assert!(
            text.contains("päivälle 1.2.2028. Tilikauden ensimmäinen"),
            "{text}"
        );
        store.lock_fiscal_year(&y28).unwrap();
        let text = advice(&store);
        assert!(text.contains("Tilikausi '2028' on lukittu"), "{text}");
        assert!(text.contains("kirjaa se avoimelle tilikaudelle"), "{text}");
        assert!(!text.contains("päivälle"), "{text}");
    }

    #[test]
    fn locks_move_the_correction_or_explain_why_there_is_none() {
        let (mut store, y26, y27, _) = carried();
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        store
            .lock_vat_period(&y27, day("2027-01-01"), day("2027-01-31"))
            .unwrap();
        store
            .lock_vat_period(&y27, day("2027-02-01"), day("2027-02-28"))
            .unwrap();
        assert_eq!(approve_fix(&mut store, &y27).entry_date, day("2027-03-01"));
        assert_eq!(store.opening_differences().unwrap(), []);

        book(&mut store, &y26, "2026-12-31", "8790", "2960", "1");
        store
            .lock_vat_period(&y27, day("2027-03-01"), day("2027-12-31"))
            .unwrap();
        let blocked = |s: &mut LedgerStore, reason: &str| {
            let d = s.opening_differences().unwrap().remove(0);
            assert_eq!(d.fix_date, None);
            assert!(d.obstacle.unwrap().contains(reason));
            assert!(matches!(
                s.draft_opening_difference(&y27),
                Err(StorageError::OpeningDifferenceBlocked(_))
            ));
        };
        blocked(&mut store, "kaikki päivät on lukittu");
        store.lock_fiscal_year(&y27).unwrap();
        blocked(&mut store, "'2027' on lukittu");
        // Then neither year can be corrected.
        store.lock_fiscal_year(&y26).unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);
    }

    #[test]
    fn the_result_goes_to_the_account_chosen_when_the_year_was_opened() {
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "3000", "1000");
        let mut account = store.get_account("2280").unwrap().unwrap();
        account.code = "2299".into();
        account.name = "Oma tulostili".into();
        store.create_account(&account).unwrap();
        store
            .open_new_fiscal_year(OpenNewFiscalYearParams {
                name: "2027".into(),
                start_date: day("2027-01-01"),
                end_date: day("2027-12-31"),
                carry_forward_from_fy_id: Some(y26.clone()),
                retained_earnings_account: RetainedEarningsAccount::Chosen {
                    code: "2299".into(),
                    seen_name: None,
                },
            })
            .unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        let found = store.opening_differences().unwrap();
        assert_eq!(found[0].rows[0].account_code, "2299");
    }

    #[test]
    fn only_the_opening_voucher_names_the_account_of_the_result() {
        // The user can write anything on the lines of a correction before it is booked.
        let (mut store, y26, y27, _) = carried();
        book(&mut store, &y26, "2026-12-31", "8790", "1910", "100");
        let draft = store.draft_opening_difference(&y27).unwrap();
        edit(&mut store, &draft.id, |i| {
            let bank = i.lines.iter_mut().find(|l| l.account_code == "1910");
            bank.unwrap().description = Some("Edellisen tilikauden maksu".into());
        });
        store.commit_staged_voucher(&draft.id).unwrap();
        assert_eq!(store.opening_differences().unwrap(), []);

        // There was no result to name when this year was opened, so the chart of accounts decides.
        // If it gets a better account after the correction, the result is asked to be moved there.
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "2960", "1000");
        let set_active = |s: &LedgerStore, code: &str, active: bool| {
            let sql = "UPDATE accounts SET is_active = ?2 WHERE code = ?1";
            s.connection()
                .execute(sql, rusqlite::params![code, active])
                .unwrap();
        };
        let mut own = store.get_account("2280").unwrap().unwrap();
        own.code = "2299".into();
        own.name = "Edellisten tilikausien tulos".into();
        store.create_account(&own).unwrap();
        set_active(&store, "2280", false);
        let (y27, opening) = open(&mut store, "2027", Some(&y26));
        assert_eq!(opening.unwrap().lines.len(), 2);
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        approve_fix(&mut store, &y27);
        assert_eq!(store.opening_differences().unwrap(), []);
        set_active(&store, "2280", true);
        let codes: Vec<_> = store.opening_differences().unwrap()[0]
            .rows
            .iter()
            .map(|r| r.account_code.clone())
            .collect();
        assert_eq!(codes, ["2280", "2299"]);
        approve_fix(&mut store, &y27);
        assert_eq!(store.opening_differences().unwrap(), []);
    }

    #[test]
    fn a_result_without_an_account_is_reported_until_there_is_one() {
        let (mut store, y26) = ledger();
        book(&mut store, &y26, "2026-06-01", "1910", "2960", "1000");
        let (y27, _) = open(&mut store, "2027", Some(&y26));
        store
            .connection()
            .execute(
                "UPDATE accounts SET is_active = 0 WHERE account_type = 'equity'",
                [],
            )
            .unwrap();
        book(&mut store, &y26, "2026-12-31", "8790", "2960", "100");
        let d = store.opening_differences().unwrap().remove(0);
        assert_eq!(d.rows[0].account_name, "Edellisen tilikauden tulos");
        assert!(d.obstacle.unwrap().contains("Lisää oman pääoman tili"));

        store
            .connection()
            .execute("UPDATE accounts SET is_active = 1 WHERE code = '2280'", [])
            .unwrap();
        let fix = approve_fix(&mut store, &y27);
        assert_eq!(
            fix.lines[0].description.as_deref(),
            Some("Edellisen tilikauden tulos")
        );
        assert_eq!(store.opening_differences().unwrap(), []);
    }

    #[test]
    fn the_correction_is_not_a_new_payroll_liability_or_payment() {
        use kirja_core::{OutgoingPayment, PayrollPaymentOutcome::Matched};
        let pay = |s: &LedgerStore| {
            s.payroll_payables()
                .unwrap()
                .match_payments(&[OutgoingPayment {
                    date: day("2027-01-12"),
                    amount: dec("100"),
                    fallback_account: None,
                    is_account_chosen: false,
                }])
                .remove(0)
        };
        let (mut store, y26, y27, _) = carried();
        let salary = book(&mut store, &y26, "2026-12-15", "5000", "2921", "100");
        assert!(matches!(pay(&store), Matched(_)));
        let draft = store.draft_opening_difference(&y27).unwrap();
        edit(&mut store, &draft.id, |i| i.description = "Palkat".into());
        store.commit_staged_voucher(&draft.id).unwrap();
        assert!(matches!(pay(&store), Matched(_)));

        // Cancelling the salary makes a correction that debits the liability.
        store
            .reverse_voucher(&salary.id, day("2026-12-31"), None, None)
            .unwrap();
        approve_fix(&mut store, &y27);
        book(&mut store, &y26, "2026-12-16", "5000", "2921", "100");
        assert!(matches!(pay(&store), Matched(_)));
    }
}
