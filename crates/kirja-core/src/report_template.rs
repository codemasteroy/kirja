//! The user's own reports: templates of rows, and what each row adds up to.
//!
//! A template can come from someone else, in a file or inside a `.kirja` file. [`checked`] refuses
//! one that is too large or wrong, and only a [`CheckedTemplate`] can be calculated.
//!
//! [`checked`]: ReportTemplate::checked

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{reported_vat, Account, AccountType, DomainError, Side, VatCode, Voucher};

pub const MAX_TEMPLATE_ROWS: usize = 200;
const MAX_NAME_CHARS: usize = 100;
const MAX_ITEMS_CHARS: usize = 500;

/// What a row adds up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowSource {
    /// Account numbers and ranges, such as `3000-3999, 4100`.
    Accounts,
    /// The net amounts of VAT codes, such as `ALV255, ALV135`.
    VatNet,
    /// The VAT of VAT codes.
    Vat,
    /// Rows above this one by their numbers, such as `1-3, 5`.
    Rows,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportTemplateRow {
    pub name: String,
    pub source: RowSource,
    /// What is added up, separated with commas. What it means depends on `source`.
    pub items: String,
    /// Shows the amount with the opposite sign. Sums use the amount as it is shown.
    #[serde(default)]
    pub turn_sign: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportTemplate {
    pub name: String,
    pub rows: Vec<ReportTemplateRow>,
}

/// A template that has passed [`ReportTemplate::checked`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedTemplate {
    template: ReportTemplate,
    /// For each row of `RowSource::Rows`, the indexes of the rows that it adds up. They are all
    /// smaller than its own, so there are no cycles.
    sums: Vec<BTreeSet<usize>>,
}

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidReportTemplate(message.into())
}

fn clean_text(text: &str, max: usize, what: &str) -> Result<String, DomainError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(invalid(format!("{what} puuttuu.")));
    }
    if text.chars().count() > max {
        return Err(invalid(format!(
            "{what} on liian pitkä (enintään {max} merkkiä)."
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{what}: poista rivinvaihdot ja muut ohjausmerkit."
        )));
    }
    Ok(text.to_string())
}

/// The items as [`ReportTemplate::checked`] writes them.
fn items(list: &str) -> impl Iterator<Item = &str> {
    list.split(", ")
}

/// The items as a user types them, such as `3000 – 3999,4100`.
fn clean_items(list: &str) -> String {
    let ranges: Vec<&str> = list.split(['-', '–']).map(str::trim).collect();
    ranges
        .join("-")
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|item| !item.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `1-3` as its two ends.
fn number_range(item: &str) -> Option<(u64, u64)> {
    let (from, to) = item.split_once('-')?;
    Some((number(from)?, number(to)?))
}

fn number(text: &str) -> Option<u64> {
    // `parse` would also take a plus sign.
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())?
}

impl ReportTemplate {
    /// Checks the limits and what the rows refer to inside the template. Whether the accounts and
    /// VAT codes exist depends on the ledger, see [`CheckedTemplate::notes`].
    pub fn checked(self) -> Result<CheckedTemplate, DomainError> {
        let name = clean_text(&self.name, MAX_NAME_CHARS, "Raporttipohjan nimi")?;
        if self.rows.is_empty() {
            return Err(invalid("Raporttipohjassa ei ole yhtään riviä."));
        }
        if self.rows.len() > MAX_TEMPLATE_ROWS {
            return Err(invalid(format!(
                "Raporttipohjassa on liikaa rivejä (enintään {MAX_TEMPLATE_ROWS})."
            )));
        }
        let mut rows = Vec::with_capacity(self.rows.len());
        let mut sums = Vec::with_capacity(self.rows.len());
        for (index, row) in self.rows.into_iter().enumerate() {
            let line = index + 1;
            let name = clean_text(&row.name, MAX_NAME_CHARS, &format!("Rivin {line} nimi"))?;
            let what = match row.source {
                RowSource::Accounts => "tilit",
                RowSource::VatNet | RowSource::Vat => "ALV-koodit",
                RowSource::Rows => "laskettavat rivit",
            };
            let what = format!("Rivin {line} kohta {what}");
            let list = clean_items(&clean_text(&row.items, MAX_ITEMS_CHARS, &what)?);
            // Empty if there were only commas, and longer than typed if they had no spaces.
            let list = clean_text(&list, MAX_ITEMS_CHARS, &what)?;
            let mut sum = BTreeSet::new();
            if row.source == RowSource::Rows {
                for item in items(&list) {
                    let (from, to) = number_range(item)
                        .or_else(|| number(item).map(|n| (n, n)))
                        .filter(|(from, to)| *from >= 1 && from <= to)
                        .ok_or_else(|| {
                            invalid(format!(
                                "Rivin {line} summa '{item}' ei kelpaa. Kirjoita rivien numerot, esim. 1-3, 5."
                            ))
                        })?;
                    if to >= line as u64 {
                        return Err(invalid(format!(
                            "Rivi {line} voi laskea yhteen vain sitä ylempiä rivejä."
                        )));
                    }
                    sum.extend((from as usize - 1)..to as usize);
                }
            }
            sums.push(sum);
            rows.push(ReportTemplateRow {
                name,
                source: row.source,
                items: list,
                turn_sign: row.turn_sign,
            });
        }
        Ok(CheckedTemplate {
            template: ReportTemplate { name, rows },
            sums,
        })
    }
}

/// What is booked by account and by VAT code, with the signs of the statutory reports.
#[derive(Debug, Default)]
pub struct ReportTotals {
    accounts: BTreeMap<String, Decimal>,
    /// Net amount and VAT.
    vat_codes: BTreeMap<String, (Decimal, Decimal)>,
}

impl ReportTotals {
    /// `vouchers` are those of one fiscal year from its first day to the last day of the period,
    /// which begins on `start`.
    ///
    /// The amounts are the same as in the *tuloslaskelma*, the *tase* and the *ALV-laskelma* of the
    /// period: an income or expense account has what is booked in the period, and an account of the
    /// balance sheet its balance on the last day.
    pub fn new(
        vouchers: &[Voucher],
        start: NaiveDate,
        accounts: &[Account],
        vat_codes: &[VatCode],
    ) -> Result<Self, DomainError> {
        let types: HashMap<&str, AccountType> = accounts
            .iter()
            .map(|a| (a.code.as_str(), a.account_type))
            .collect();
        let vat_codes: HashMap<&str, &VatCode> =
            vat_codes.iter().map(|v| (v.code.as_str(), v)).collect();
        let mut totals = Self::default();
        for voucher in vouchers {
            let in_period = voucher.entry_date >= start;
            for line in &voucher.lines {
                let account_type = types.get(line.account_code.as_str());
                let is_balance = account_type.is_some_and(|t| !t.is_income_statement());
                if in_period || is_balance {
                    let positive = match account_type {
                        Some(AccountType::Asset) => Side::Debit,
                        _ => Side::Credit,
                    };
                    let amount = if line.side == positive {
                        line.amount
                    } else {
                        -line.amount
                    };
                    let sum = totals
                        .accounts
                        .entry(line.account_code.clone())
                        .or_default();
                    *sum = add(*sum, amount)?;
                }
                let vat_code = line.vat_code.as_deref().and_then(|c| vat_codes.get(c));
                if let Some(vat_code) = vat_code.filter(|_| in_period) {
                    let sums = totals.vat_codes.entry(vat_code.code.clone()).or_default();
                    let net = vat_code.direction.signed_amount(line.side, line.amount);
                    sums.0 = add(sums.0, net)?;
                    sums.1 = add(sums.1, reported_vat(vat_code, line.into()))?;
                }
            }
        }
        Ok(totals)
    }
}

fn add(a: Decimal, b: Decimal) -> Result<Decimal, DomainError> {
    a.checked_add(b).ok_or(DomainError::ArithmeticOverflow)
}

/// The numbers of all accounts, and their numeric value for ranges.
type Chart<'a> = BTreeMap<&'a str, Option<u64>>;

fn chart(accounts: &[Account]) -> Chart<'_> {
    accounts
        .iter()
        .map(|a| (a.code.as_str(), number(&a.code)))
        .collect()
}

/// The accounts that one row adds up, each once, and the items that no account has.
fn accounts_of_row<'a>(list: &'a str, chart: &Chart<'a>) -> (BTreeSet<&'a str>, Vec<&'a str>) {
    let mut accounts = BTreeSet::new();
    let mut missing = Vec::new();
    for item in items(list) {
        // An account number can have a hyphen too, so a whole number of the chart comes first.
        if chart.contains_key(item) {
            accounts.insert(item);
            continue;
        }
        let range = number_range(item).map(|(from, to)| {
            chart
                .iter()
                .filter(move |(_, n)| n.is_some_and(|n| from <= n && n <= to))
                .map(|(code, _)| *code)
        });
        let mut found = range.into_iter().flatten().peekable();
        if found.peek().is_none() {
            missing.push(item);
        }
        accounts.extend(found);
    }
    (accounts, missing)
}

impl CheckedTemplate {
    pub fn template(&self) -> &ReportTemplate {
        &self.template
    }

    /// The amount of each row.
    pub fn amounts(
        &self,
        totals: &ReportTotals,
        accounts: &[Account],
    ) -> Result<Vec<Decimal>, DomainError> {
        let chart = chart(accounts);
        let mut amounts: Vec<Decimal> = Vec::with_capacity(self.template.rows.len());
        for (row, sum) in self.template.rows.iter().zip(&self.sums) {
            let mut amount = Decimal::ZERO;
            match row.source {
                RowSource::Accounts => {
                    for code in accounts_of_row(&row.items, &chart).0 {
                        if let Some(total) = totals.accounts.get(code) {
                            amount = add(amount, *total)?;
                        }
                    }
                }
                RowSource::VatNet | RowSource::Vat => {
                    let codes: BTreeSet<&str> = items(&row.items).collect();
                    for (net, vat) in codes.iter().filter_map(|c| totals.vat_codes.get(*c)) {
                        let part = if row.source == RowSource::Vat {
                            vat
                        } else {
                            net
                        };
                        amount = add(amount, *part)?;
                    }
                }
                RowSource::Rows => {
                    for index in sum {
                        amount = add(amount, amounts[*index])?;
                    }
                }
            }
            amounts.push(if row.turn_sign && !amount.is_zero() {
                -amount
            } else {
                amount
            });
        }
        Ok(amounts)
    }

    /// What the user may have to correct in the template: accounts and VAT codes that don't exist,
    /// accounts on several rows, and accounts with bookings that are on no row.
    ///
    /// The last ones are only income and expense accounts, and only if the template has some.
    /// Otherwise a report with the bank account would always list the rest of the balance sheet.
    pub fn notes(
        &self,
        totals: &[&ReportTotals],
        accounts: &[Account],
        vat_codes: &[VatCode],
    ) -> Vec<String> {
        let chart = chart(accounts);
        let mut notes = Vec::new();
        let mut rows_of_account: BTreeMap<&str, usize> = BTreeMap::new();
        for row in &self.template.rows {
            let missing: Vec<&str> = match row.source {
                RowSource::Accounts => {
                    let (found, missing) = accounts_of_row(&row.items, &chart);
                    for code in found {
                        *rows_of_account.entry(code).or_default() += 1;
                    }
                    missing
                }
                RowSource::VatNet | RowSource::Vat => items(&row.items)
                    .filter(|item| vat_codes.iter().all(|v| v.code != *item))
                    .collect(),
                RowSource::Rows => Vec::new(),
            };
            if !missing.is_empty() {
                let what = if row.source == RowSource::Accounts {
                    "tilejä ei ole tilikartassa"
                } else {
                    "ALV-koodeja ei ole"
                };
                let missing = missing.join(", ");
                notes.push(format!("Rivi '{}': näitä {what}: {missing}.", row.name));
            }
        }

        let postable = || accounts.iter().filter(|a| !a.is_heading);
        let is_income = |a: &Account| a.account_type.is_income_statement();
        let has_income =
            postable().any(|a| is_income(a) && rows_of_account.contains_key(a.code.as_str()));
        let on_several: Vec<&str> = postable()
            .map(|a| a.code.as_str())
            .filter(|code| rows_of_account.get(code).is_some_and(|rows| *rows > 1))
            .collect();
        let on_none: Vec<&str> = postable()
            .filter(|a| has_income && is_income(a))
            .map(|a| a.code.as_str())
            .filter(|code| !rows_of_account.contains_key(code))
            .filter(|code| totals.iter().any(|t| t.accounts.contains_key(*code)))
            .collect();
        if !on_several.is_empty() {
            let codes = on_several.join(", ");
            notes.push(format!("Nämä tilit ovat usealla rivillä: {codes}."));
        }
        if !on_none.is_empty() {
            let codes = on_none.join(", ");
            notes.push(format!(
                "Näillä tileillä on kirjauksia, mutta ne eivät ole millään rivillä: {codes}."
            ));
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ReportGroup, VatDirection, VoucherLine};

    fn row(name: &str, source: RowSource, items: &str) -> ReportTemplateRow {
        ReportTemplateRow {
            name: name.into(),
            source,
            items: items.into(),
            turn_sign: false,
        }
    }

    fn template(rows: Vec<ReportTemplateRow>) -> ReportTemplate {
        ReportTemplate {
            name: "Oma".into(),
            rows,
        }
    }

    fn account(code: &str, account_type: AccountType) -> Account {
        Account {
            code: code.into(),
            name: format!("Tili {code}"),
            account_type,
            parent_code: None,
            is_heading: false,
            default_vat_code: None,
            report_group: ReportGroup::default_for(account_type),
            is_active: true,
        }
    }

    fn accounts() -> Vec<Account> {
        vec![
            account("1910", AccountType::Asset),
            account("2939", AccountType::Liability),
            account("3000", AccountType::Revenue),
            account("3100", AccountType::Revenue),
            account("4000", AccountType::Expense),
            account("40-1", AccountType::Expense),
        ]
    }

    fn vat_codes() -> Vec<VatCode> {
        vec![VatCode {
            code: "ALV255".into(),
            description: String::new(),
            rate: Decimal::new(255, 1),
            direction: VatDirection::Sales,
            vat_account_code: Some("2939".into()),
            is_active: true,
        }]
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    /// Account, side, cents, and the VAT code with its cents.
    type Line<'a> = (&'a str, Side, i64, Option<(&'a str, i64)>);

    fn voucher(date: &str, lines: &[Line]) -> Voucher {
        let lines = lines.iter().map(|(code, side, cents, vat)| VoucherLine {
            id: String::new(),
            line_no: 1,
            account_code: (*code).into(),
            side: *side,
            amount: Decimal::new(*cents, 2),
            description: None,
            vat_code: vat.map(|(code, _)| code.into()),
            vat_rate: None,
            vat_amount: vat.map(|(_, cents)| Decimal::new(cents, 2)),
        });
        Voucher {
            id: String::new(),
            fiscal_year_id: "fy".into(),
            series_code: "MU".into(),
            voucher_number: 1,
            entry_date: day(date),
            description: String::new(),
            reference: None,
            corrects_voucher_id: None,
            committed_at: Default::default(),
            lines: lines.collect(),
        }
    }

    fn totals(start: &str) -> ReportTotals {
        use Side::{Credit, Debit};
        let vouchers = [
            voucher(
                "2026-01-15",
                &[
                    ("1910", Debit, 12_550, None),
                    ("3000", Credit, 10_000, Some(("ALV255", 2_550))),
                    ("2939", Credit, 2_550, None),
                ],
            ),
            voucher(
                "2026-02-15",
                &[("4000", Debit, 4_000, None), ("1910", Credit, 4_000, None)],
            ),
        ];
        ReportTotals::new(&vouchers, day(start), &accounts(), &vat_codes()).unwrap()
    }

    fn amounts(template: ReportTemplate, start: &str) -> Vec<String> {
        let amounts = template
            .checked()
            .unwrap()
            .amounts(&totals(start), &accounts());
        amounts.unwrap().iter().map(Decimal::to_string).collect()
    }

    #[test]
    fn rows_add_up_accounts_vat_codes_and_other_rows() {
        use RowSource::{Accounts, Rows, Vat, VatNet};
        let mut costs = row("Kulut", Accounts, "4000");
        costs.turn_sign = true;
        let report = template(vec![
            // The ranges overlap, but an account is added up once.
            row("Myynti", Accounts, "3000 – 3999,3000;3000-3000"),
            costs,
            row("Summa", Rows, "1 - 2"),
            row("Pankki", Accounts, "1910"),
            row("ALV-velka", Accounts, "2939"),
            row("Verollinen myynti", VatNet, "ALV255"),
            row("Vero", Vat, "ALV255"),
        ]);
        let year = [
            "100.00", "40.00", "140.00", "85.50", "25.50", "100.00", "25.50",
        ];
        assert_eq!(amounts(report.clone(), "2026-01-01"), year);
        // Income, costs and VAT of the period, but the balances of its last day
        let february = ["0", "40.00", "40.00", "85.50", "25.50", "0", "0"];
        assert_eq!(amounts(report, "2026-02-01"), february);
    }

    #[test]
    fn an_account_number_with_a_hyphen_is_not_a_range() {
        let report = template(vec![row("Tili", RowSource::Accounts, "40-1")]);
        let checked = report.checked().unwrap();
        assert!(checked.notes(&[], &accounts(), &[]).is_empty());
    }

    #[test]
    fn a_template_that_is_too_large_or_wrong_is_refused() {
        use RowSource::{Accounts, Rows};
        let sale = || row("Myynti", Accounts, "3000");
        for (rows, reason) in [
            (vec![], "ei ole yhtään riviä"),
            (vec![sale(); MAX_TEMPLATE_ROWS + 1], "liikaa rivejä"),
            (vec![row("", Accounts, "3000")], "Rivin 1 nimi puuttuu"),
            (vec![row("Myynti", Accounts, " , ")], "kohta tilit puuttuu"),
            (vec![row(&"a".repeat(101), Accounts, "3000")], "liian pitkä"),
            (
                vec![row("a", Accounts, &"3000,".repeat(101))],
                "liian pitkä",
            ),
            // Saved with a space after each comma, so it could not be saved again.
            (vec![row("a", Accounts, &"3000,".repeat(99))], "liian pitkä"),
            (vec![row("a\nb", Accounts, "3000")], "ohjausmerkit"),
            // A row can't be in its own sum, neither directly nor through another row.
            (vec![sale(), row("Summa", Rows, "2")], "vain sitä ylempiä"),
            (
                vec![row("A", Rows, "2"), row("B", Rows, "1")],
                "vain sitä ylempiä",
            ),
            (vec![sale(), row("Summa", Rows, "0-1")], "ei kelpaa"),
            (vec![sale(), row("Summa", Rows, "x")], "ei kelpaa"),
            (vec![sale(), row("Summa", Rows, "+1")], "ei kelpaa"),
            (vec![sale(), row("Summa", Rows, "2-1")], "ei kelpaa"),
            (
                vec![sale(), row("Summa", Rows, "1-18446744073709551615")],
                "vain sitä ylempiä",
            ),
            (
                vec![sale(), row("Summa", Rows, "99999999999999999999999")],
                "ei kelpaa",
            ),
        ] {
            let error = template(rows).checked().unwrap_err().to_string();
            assert!(error.contains(reason), "{reason}: {error}");
        }
    }

    #[test]
    fn sums_that_double_on_every_row_overflow_without_a_panic() {
        let mut rows = vec![row("Myynti", RowSource::Accounts, "3000")];
        for line in 1..MAX_TEMPLATE_ROWS {
            rows.push(row("Summa", RowSource::Rows, &format!("1-{line}")));
        }
        let result = template(rows)
            .checked()
            .unwrap()
            .amounts(&totals("2026-01-01"), &accounts());
        assert_eq!(result, Err(DomainError::ArithmeticOverflow));
    }

    #[test]
    fn notes_tell_what_is_missing_on_several_rows_or_on_none() {
        use RowSource::{Accounts, Vat};
        let notes = |rows| {
            let totals = totals("2026-01-01");
            let checked = template(rows).checked().unwrap();
            checked.notes(&[&totals], &accounts(), &vat_codes())
        };
        assert_eq!(
            notes(vec![
                row("Myynti", Accounts, "3000-3999, 9999, 8000-8999"),
                row("Muu myynti", Accounts, "3100"),
                row("Vero", Vat, "ALV255, ALV24"),
            ]),
            [
                "Rivi 'Myynti': näitä tilejä ei ole tilikartassa: 9999, 8000-8999.",
                "Rivi 'Vero': näitä ALV-koodeja ei ole: ALV24.",
                "Nämä tilit ovat usealla rivillä: 3100.",
                // Not the accounts of the balance sheet, which the template has none of
                "Näillä tileillä on kirjauksia, mutta ne eivät ole millään rivillä: 4000.",
            ]
        );
        assert!(notes(vec![row("Tulos", Accounts, "3000-4999")]).is_empty());
        // One account of the balance sheet does not call for the others.
        let one_balance_account = vec![
            row("Tulos", Accounts, "3000-4999"),
            row("Pankki", Accounts, "1910"),
        ];
        assert!(notes(one_balance_account).is_empty());
    }
}
