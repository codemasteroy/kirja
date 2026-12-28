use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use kirja_core::{
    is_eu_service_sales_account, Account, AccountType, FiscalYear, Organization, PeriodLock,
    PeriodStatus, ReportGroup, Side, VatChecker, VatCode, VatDirection, VatReturnGroup, Voucher,
};
use kirja_storage::LedgerStore;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::ReportError;

/// Supported Finnish statutory report types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportKind {
    Paivakirja,
    Paakirja,
    Tuloslaskelma,
    Tase,
    AlvLaskelma,
}

impl ReportKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "paivakirja" | "päiväkirja" | "journal" => Some(Self::Paivakirja),
            "paakirja" | "pääkirja" | "ledger" => Some(Self::Paakirja),
            "tuloslaskelma" | "income" | "pnl" => Some(Self::Tuloslaskelma),
            "tase" | "balance" | "bs" => Some(Self::Tase),
            "alv" | "alv-laskelma" | "vat" => Some(Self::AlvLaskelma),
            _ => None,
        }
    }

    pub fn fi_title(&self) -> &'static str {
        match self {
            Self::Paivakirja => "PÄIVÄKIRJA",
            Self::Paakirja => "PÄÄKIRJA",
            Self::Tuloslaskelma => "TULOSLASKELMA",
            Self::Tase => "TASE",
            Self::AlvLaskelma => "ALV-LASKELMA",
        }
    }
}

/// Common header metadata included on every statutory report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportHeader {
    pub title: String,
    pub organization_name: String,
    pub business_id: Option<String>,
    pub domicile: Option<String>,
    pub fiscal_year_name: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub currency: String,
}

// =========================================================================
// 1. Päiväkirja (General Journal)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalLineRow {
    pub account_code: String,
    pub account_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit: Decimal,
    pub vat_code: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalVoucherRow {
    pub voucher_id: String,
    pub display_number: String,
    pub entry_date: NaiveDate,
    pub description: String,
    pub reference: Option<String>,
    pub corrects_voucher_id: Option<String>,
    pub lines: Vec<JournalLineRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaivakirjaReport {
    pub header: ReportHeader,
    pub vouchers: Vec<JournalVoucherRow>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit: Decimal,
}

// =========================================================================
// 2. Pääkirja (General Ledger)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntryRow {
    pub entry_date: NaiveDate,
    pub voucher_number: String,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub running_balance: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerAccountSection {
    pub account_code: String,
    pub account_name: String,
    pub account_type: AccountType,
    /// The balance from the start of the fiscal year to the day before the period.
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_balance: Decimal,
    pub entries: Vec<LedgerEntryRow>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub closing_balance: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaakirjaReport {
    pub header: ReportHeader,
    pub accounts: Vec<LedgerAccountSection>,
}

// =========================================================================
// 3. Tuloslaskelma (Income Statement)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatementAccountLine {
    pub account_code: String,
    pub account_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatementSection {
    pub label: String,
    pub lines: Vec<StatementAccountLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuloslaskelmaReport {
    pub header: ReportHeader,
    pub operating_sections: Vec<StatementSection>,
    #[serde(with = "rust_decimal::serde::str")]
    pub operating_profit: Decimal,
    pub financial_section: StatementSection,
    #[serde(with = "rust_decimal::serde::str")]
    pub profit_before_taxes: Decimal,
    pub tax_section: StatementSection,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_profit: Decimal,
}

// =========================================================================
// 4. Tase (Balance Sheet)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaseReport {
    pub header: ReportHeader,
    pub asset_sections: Vec<StatementSection>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    pub equity_and_liability_sections: Vec<StatementSection>,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_period_profit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_equity_and_liabilities: Decimal,
    pub is_balanced: bool,
}

// =========================================================================
// 5. ALV-laskelma (VAT Return Summary)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VatSummaryRow {
    pub vat_code: String,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    pub direction: VatDirection,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_base: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub vat_amount: Decimal,
}

/// A field of the VAT return in OmaVero, in the order OmaVero has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VatReturnField {
    DomesticSalesVat,
    EuGoodsPurchasesVat,
    EuServicePurchasesVat,
    /// Not in OmaVero: the user has to divide it between the two above.
    UnspecifiedEuPurchasesVat,
    ImportsVat,
    ConstructionAndScrapPurchasesVat,
    DeductibleVat,
    NetVat,
    ZeroRatedSales,
    EuGoodsSales,
    EuServiceSales,
    EuGoodsPurchases,
    EuServicePurchases,
    /// Not in OmaVero: the user has to divide it between the two above.
    UnspecifiedEuPurchases,
    Imports,
    ConstructionAndScrapSales,
    ConstructionAndScrapPurchases,
}

impl VatReturnField {
    fn label(self) -> &'static str {
        match self {
            Self::DomesticSalesVat => "Vero kotimaan myynnistä",
            Self::EuGoodsPurchasesVat => "Vero tavaraostoista muista EU-maista",
            Self::EuServicePurchasesVat => "Vero palveluostoista muista EU-maista",
            Self::UnspecifiedEuPurchasesVat => "Vero EU-ostoista ilman erittelyä (jaa itse)",
            Self::ImportsVat => "Vero tavaroiden maahantuonneista EU:n ulkopuolelta",
            Self::ConstructionAndScrapPurchasesVat => {
                "Vero rakentamispalvelun ja metalliromun ostoista"
            }
            Self::DeductibleVat => "Verokauden vähennettävä vero",
            Self::NetVat => "Maksettava vero (+) / Palautukseen oikeuttava vero (-)",
            Self::ZeroRatedSales => "0-verokannan alainen liikevaihto",
            Self::EuGoodsSales => "Tavaroiden myynnit muihin EU-maihin",
            Self::EuServiceSales => "Palvelujen myynnit muihin EU-maihin",
            Self::EuGoodsPurchases => "Tavaraostot muista EU-maista",
            Self::EuServicePurchases => "Palveluostot muista EU-maista",
            Self::UnspecifiedEuPurchases => "EU-ostot ilman erittelyä (jaa itse)",
            Self::Imports => "Tavaroiden maahantuonnit EU:n ulkopuolelta",
            Self::ConstructionAndScrapSales => "Rakentamispalvelun ja metalliromun myynnit",
            Self::ConstructionAndScrapPurchases => "Rakentamispalvelun ja metalliromun ostot",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VatReturnRow {
    pub field: VatReturnField,
    pub label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlvLaskelmaReport {
    pub header: ReportHeader,
    pub rows: Vec<VatSummaryRow>,
    /// The amounts to enter in OmaVero. Fields without any entries are left out.
    pub vat_return: Vec<VatReturnRow>,
    /// What the user has to check or divide before filing.
    pub notes: Vec<String>,
    /// Includes the tax on services bought from outside the EU, which OmaVero wants there.
    #[serde(with = "rust_decimal::serde::str")]
    pub total_sales_vat: Decimal,
    /// The tax on purchases from other EU countries, imports, and construction services and scrap
    /// metal bought with reverse charge.
    #[serde(with = "rust_decimal::serde::str")]
    pub total_reverse_charge_vat: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_deductible_vat: Decimal,
    /// Positive = payable to Vero (*Maksettava vero*); Negative = refundable (*Palautukseen oikeuttava vero*).
    #[serde(with = "rust_decimal::serde::str")]
    pub net_vat_payable: Decimal,
}

// =========================================================================
// Builders
// =========================================================================

struct ReportContext {
    org: Organization,
    fy: FiscalYear,
    p_start: NaiveDate,
    p_end: NaiveDate,
    accounts: HashMap<String, Account>,
    vouchers: Vec<Voucher>,
}

fn load_context(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<ReportContext, ReportError> {
    let org = store.organization()?;
    let fy = store.get_fiscal_year(fiscal_year_id)?;
    let (p_start, p_end) = fy.report_period(start_date, end_date)?;
    let accounts: HashMap<String, Account> = store
        .list_accounts()?
        .into_iter()
        .map(|a| (a.code.clone(), a))
        .collect();
    let vouchers = store.list_vouchers(fiscal_year_id, Some(p_start), Some(p_end))?;
    Ok(ReportContext {
        org,
        fy,
        p_start,
        p_end,
        accounts,
        vouchers,
    })
}

pub(crate) fn make_header(
    title: &str,
    org: &Organization,
    fy: &FiscalYear,
    period_start: NaiveDate,
    period_end: NaiveDate,
) -> ReportHeader {
    ReportHeader {
        title: title.to_string(),
        organization_name: org.name.clone(),
        business_id: org.business_id.clone(),
        domicile: org.domicile.clone(),
        fiscal_year_name: fy.name.clone(),
        period_start,
        period_end,
        currency: org.currency.clone(),
    }
}

fn checked_add(a: Decimal, b: Decimal) -> Result<Decimal, ReportError> {
    a.checked_add(b).ok_or(ReportError::ArithmeticOverflow)
}

fn checked_sub(a: Decimal, b: Decimal) -> Result<Decimal, ReportError> {
    a.checked_sub(b).ok_or(ReportError::ArithmeticOverflow)
}

/// So that JSON has a zero as "0.00" like the other amounts.
fn two_decimals(mut amount: Decimal) -> Decimal {
    amount.rescale(2);
    amount
}

pub fn build_paivakirja(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<PaivakirjaReport, ReportError> {
    let ReportContext {
        org,
        fy,
        p_start,
        p_end,
        accounts,
        vouchers,
    } = load_context(store, fiscal_year_id, start_date, end_date)?;

    let mut total_debit = Decimal::ZERO;
    let mut total_credit = Decimal::ZERO;
    let mut rows = Vec::with_capacity(vouchers.len());

    for v in &vouchers {
        let mut line_rows = Vec::with_capacity(v.lines.len());
        for l in &v.lines {
            let acc_name = accounts
                .get(&l.account_code)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Tuntematon tili".into());
            let (debit, credit) = match l.side {
                Side::Debit => {
                    total_debit = checked_add(total_debit, l.amount)?;
                    (l.amount, Decimal::ZERO)
                }
                Side::Credit => {
                    total_credit = checked_add(total_credit, l.amount)?;
                    (Decimal::ZERO, l.amount)
                }
            };
            line_rows.push(JournalLineRow {
                account_code: l.account_code.clone(),
                account_name: acc_name,
                debit,
                credit,
                vat_code: l.vat_code.clone(),
                description: l.description.clone(),
            });
        }
        rows.push(JournalVoucherRow {
            voucher_id: v.id.clone(),
            display_number: v.display_number(),
            entry_date: v.entry_date,
            description: v.description.clone(),
            reference: v.reference.clone(),
            corrects_voucher_id: v.corrects_voucher_id.clone(),
            lines: line_rows,
        });
    }

    Ok(PaivakirjaReport {
        header: make_header(ReportKind::Paivakirja.fi_title(), &org, &fy, p_start, p_end),
        vouchers: rows,
        total_debit,
        total_credit,
    })
}

pub fn build_paakirja(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<PaakirjaReport, ReportError> {
    // Both reads see the same ledger, also while another program is saving.
    let (context, before) = store.read_snapshot(|| {
        let context = load_context(store, fiscal_year_id, start_date, end_date)?;
        // The balances before the period, like in the account view and the balance sheet: only of
        // this fiscal year, because its opening voucher has the balances of the earlier ones.
        let day_before = context.p_start.pred_opt();
        let before = match day_before.filter(|day| *day >= context.fy.start_date) {
            Some(day) => store.list_vouchers(fiscal_year_id, None, Some(day))?,
            None => Vec::new(),
        };
        Ok::<_, ReportError>((context, before))
    })?;
    let ReportContext {
        org,
        fy,
        p_start,
        p_end,
        accounts,
        vouchers,
    } = context;
    let opening = compute_account_credit_minus_debit(&before)?;

    // Group entries by account_code in sorted code order
    let mut grouped: BTreeMap<String, Vec<(&Voucher, &kirja_core::VoucherLine)>> = BTreeMap::new();
    for (code, balance) in &opening {
        if !balance.is_zero() {
            grouped.entry(code.clone()).or_default();
        }
    }
    for v in &vouchers {
        for l in &v.lines {
            grouped
                .entry(l.account_code.clone())
                .or_default()
                .push((v, l));
        }
    }

    let mut sections = Vec::with_capacity(grouped.len());
    for (code, postings) in grouped {
        let acc = accounts.get(&code);
        let acc_name = acc
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "Tuntematon tili".into());
        let acc_type = acc.map(|a| a.account_type).unwrap_or(AccountType::Expense);

        let credit_minus_debit = opening.get(&code).copied().unwrap_or_default();
        let opening_balance = match acc_type.normal_side() {
            Side::Debit => checked_sub(Decimal::ZERO, credit_minus_debit)?,
            Side::Credit => credit_minus_debit,
        };
        let mut running = opening_balance;
        let mut total_debit = Decimal::ZERO;
        let mut total_credit = Decimal::ZERO;
        let mut entries = Vec::with_capacity(postings.len());

        for (v, l) in postings {
            let (debit, credit) = match l.side {
                Side::Debit => (l.amount, Decimal::ZERO),
                Side::Credit => (Decimal::ZERO, l.amount),
            };
            total_debit = checked_add(total_debit, debit)?;
            total_credit = checked_add(total_credit, credit)?;
            // Signed running balance in account's normal direction:
            // Debit-normal (Asset, Expense): +Debit -Credit
            // Credit-normal (Liability, Equity, Revenue): +Credit -Debit
            let delta = match acc_type.normal_side() {
                Side::Debit => checked_sub(debit, credit)?,
                Side::Credit => checked_sub(credit, debit)?,
            };
            running = checked_add(running, delta)?;

            entries.push(LedgerEntryRow {
                entry_date: v.entry_date,
                voucher_number: v.display_number(),
                description: l
                    .description
                    .clone()
                    .unwrap_or_else(|| v.description.clone()),
                debit: two_decimals(debit),
                credit: two_decimals(credit),
                running_balance: two_decimals(running),
            });
        }

        sections.push(LedgerAccountSection {
            account_code: code,
            account_name: acc_name,
            account_type: acc_type,
            opening_balance: two_decimals(opening_balance),
            entries,
            total_debit: two_decimals(total_debit),
            total_credit: two_decimals(total_credit),
            closing_balance: two_decimals(running),
        });
    }

    Ok(PaakirjaReport {
        header: make_header(ReportKind::Paakirja.fi_title(), &org, &fy, p_start, p_end),
        accounts: sections,
    })
}

/// Compute net credit-minus-debit per account for the given vouchers.
fn compute_account_credit_minus_debit(
    vouchers: &[Voucher],
) -> Result<BTreeMap<String, Decimal>, ReportError> {
    let mut map: BTreeMap<String, Decimal> = BTreeMap::new();
    for v in vouchers {
        for l in &v.lines {
            let entry = map.entry(l.account_code.clone()).or_insert(Decimal::ZERO);
            *entry = match l.side {
                Side::Credit => checked_add(*entry, l.amount)?,
                Side::Debit => checked_sub(*entry, l.amount)?,
            };
        }
    }
    Ok(map)
}

pub fn build_tuloslaskelma(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<TuloslaskelmaReport, ReportError> {
    let ReportContext {
        org,
        fy,
        p_start,
        p_end,
        accounts,
        vouchers,
    } = load_context(store, fiscal_year_id, start_date, end_date)?;

    // On an Income Statement, credit > debit is income (+), debit > credit is expense (-).
    let net_c_minus_d = compute_account_credit_minus_debit(&vouchers)?;

    let build_section = |group: ReportGroup| -> Result<StatementSection, ReportError> {
        let mut lines = Vec::new();
        let mut subtotal = Decimal::ZERO;
        for (code, amount) in &net_c_minus_d {
            if amount.is_zero() {
                continue;
            }
            if let Some(acc) = accounts.get(code) {
                if acc.account_type.is_income_statement() && acc.report_group == group {
                    lines.push(StatementAccountLine {
                        account_code: acc.code.clone(),
                        account_name: acc.name.clone(),
                        amount: *amount,
                    });
                    subtotal = checked_add(subtotal, *amount)?;
                }
            }
        }
        Ok(StatementSection {
            label: group.fi_label().to_string(),
            lines,
            subtotal,
        })
    };

    let operating_groups = [
        ReportGroup::Revenue,
        ReportGroup::OtherOperatingIncome,
        ReportGroup::MaterialsAndServices,
        ReportGroup::PersonnelExpenses,
        ReportGroup::Depreciation,
        ReportGroup::OtherOperatingExpenses,
    ];

    let operating_sections: Vec<StatementSection> = operating_groups
        .into_iter()
        .map(&build_section)
        .collect::<Result<_, _>>()?;
    let mut operating_profit = Decimal::ZERO;
    for s in &operating_sections {
        operating_profit = checked_add(operating_profit, s.subtotal)?;
    }

    let financial_section = build_section(ReportGroup::FinancialIncomeAndExpenses)?;
    let profit_before_taxes = checked_add(operating_profit, financial_section.subtotal)?;

    let tax_section = build_section(ReportGroup::IncomeTaxes)?;
    let net_profit = checked_add(profit_before_taxes, tax_section.subtotal)?;

    Ok(TuloslaskelmaReport {
        header: make_header(
            ReportKind::Tuloslaskelma.fi_title(),
            &org,
            &fy,
            p_start,
            p_end,
        ),
        operating_sections,
        operating_profit,
        financial_section,
        profit_before_taxes,
        tax_section,
        net_profit,
    })
}

pub fn build_tase(
    store: &LedgerStore,
    fiscal_year_id: &str,
    as_of_date: Option<NaiveDate>,
) -> Result<TaseReport, ReportError> {
    let ReportContext {
        org,
        fy,
        p_start,
        p_end,
        accounts,
        vouchers,
    } = load_context(store, fiscal_year_id, None, as_of_date)?;

    let net_c_minus_d = compute_account_credit_minus_debit(&vouchers)?;

    // Current period profit/loss = sum of (credit - debit) across all Revenue & Expense accounts
    let mut current_period_profit = Decimal::ZERO;
    for (code, amount) in &net_c_minus_d {
        if let Some(acc) = accounts.get(code) {
            if acc.account_type.is_income_statement() {
                current_period_profit = checked_add(current_period_profit, *amount)?;
            }
        }
    }

    // Assets (Vastaavaa): debit - credit = -(credit - debit)
    let asset_groups = [
        ReportGroup::FixedAssets,
        ReportGroup::Inventory,
        ReportGroup::Receivables,
        ReportGroup::CashAndBank,
    ];
    let mut asset_sections = Vec::new();
    let mut total_assets = Decimal::ZERO;
    for group in asset_groups {
        let mut lines = Vec::new();
        let mut subtotal = Decimal::ZERO;
        for (code, c_minus_d) in &net_c_minus_d {
            if c_minus_d.is_zero() {
                continue;
            }
            if let Some(acc) = accounts.get(code) {
                if acc.account_type == AccountType::Asset && acc.report_group == group {
                    let asset_bal = -(*c_minus_d);
                    lines.push(StatementAccountLine {
                        account_code: acc.code.clone(),
                        account_name: acc.name.clone(),
                        amount: asset_bal,
                    });
                    subtotal = checked_add(subtotal, asset_bal)?;
                }
            }
        }
        total_assets = checked_add(total_assets, subtotal)?;
        asset_sections.push(StatementSection {
            label: group.fi_label().to_string(),
            lines,
            subtotal,
        });
    }

    // Equity & Liabilities (Vastattavaa): credit - debit
    let eq_liab_groups = [
        ReportGroup::Equity,
        ReportGroup::Appropriations,
        ReportGroup::LongTermLiabilities,
        ReportGroup::ShortTermLiabilities,
    ];
    let mut equity_and_liability_sections = Vec::new();
    let mut total_equity_and_liabilities = Decimal::ZERO;
    for group in eq_liab_groups {
        let mut lines = Vec::new();
        let mut subtotal = Decimal::ZERO;
        for (code, c_minus_d) in &net_c_minus_d {
            if c_minus_d.is_zero() {
                continue;
            }
            if let Some(acc) = accounts.get(code) {
                if matches!(
                    acc.account_type,
                    AccountType::Equity | AccountType::Liability
                ) && acc.report_group == group
                {
                    lines.push(StatementAccountLine {
                        account_code: acc.code.clone(),
                        account_name: acc.name.clone(),
                        amount: *c_minus_d,
                    });
                    subtotal = checked_add(subtotal, *c_minus_d)?;
                }
            }
        }
        // Include current period profit/loss under Oma pääoma (Equity)
        if group == ReportGroup::Equity && !current_period_profit.is_zero() {
            lines.push(StatementAccountLine {
                account_code: "TULOS".into(),
                account_name: "Tilikauden voitto (tappio)".into(),
                amount: current_period_profit,
            });
            subtotal = checked_add(subtotal, current_period_profit)?;
        }
        total_equity_and_liabilities = checked_add(total_equity_and_liabilities, subtotal)?;
        equity_and_liability_sections.push(StatementSection {
            label: group.fi_label().to_string(),
            lines,
            subtotal,
        });
    }

    let is_balanced = total_assets == total_equity_and_liabilities;

    Ok(TaseReport {
        header: make_header(ReportKind::Tase.fi_title(), &org, &fy, p_start, p_end),
        asset_sections,
        total_assets,
        equity_and_liability_sections,
        current_period_profit,
        total_equity_and_liabilities,
        is_balanced,
    })
}

/// Irreversibly lock a VAT period with the VAT to pay in its report. The report is made and the
/// period locked in one transaction. `expected` is the VAT to pay that the user was shown: nothing
/// is locked if it is no longer right.
pub fn lock_vat_period(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    expected: Option<Decimal>,
) -> Result<PeriodLock, ReportError> {
    store.lock_vat_period_with(fiscal_year_id, start_date, end_date, |store| {
        let alv = build_alv_laskelma(store, fiscal_year_id, Some(start_date), Some(end_date))?;
        let now = alv.net_vat_payable;
        match expected {
            Some(expected) if expected != now => {
                Err(ReportError::VatPayableChanged { expected, now })
            }
            _ => Ok(Some(now)),
        }
    })
}

pub fn build_alv_laskelma(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<AlvLaskelmaReport, ReportError> {
    let ReportContext {
        org,
        fy,
        p_start,
        p_end,
        accounts,
        vouchers,
    } = load_context(store, fiscal_year_id, start_date, end_date)?;

    let vat_codes: HashMap<String, VatCode> = store
        .list_vat_codes()?
        .into_iter()
        .map(|v| (v.code.clone(), v))
        .collect();

    // Aggregate (tax_base, vat_amount) per vat_code
    let mut agg: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    // The part of `ALV0` that is EU services by its account.
    let mut eu_services_by_account = Decimal::ZERO;

    for v in &vouchers {
        for l in &v.lines {
            let Some(ref code) = l.vat_code else {
                continue;
            };
            let Some(vc) = vat_codes.get(code) else {
                continue;
            };
            let entry = agg
                .entry(code.clone())
                .or_insert((Decimal::ZERO, Decimal::ZERO));

            // Base and VAT both take their sign from the posting side, see `reported_vat`.
            let signed_base = vc.direction.signed_amount(l.side, l.amount);
            let signed_vat = kirja_core::reported_vat(vc, l.into());

            if VatReturnGroup::of(vc) == VatReturnGroup::ZeroRatedSales {
                let is_eu_account = accounts
                    .get(&l.account_code)
                    .is_some_and(|a| is_eu_service_sales_account(a.account_type, &a.name));
                if is_eu_account {
                    eu_services_by_account = checked_add(eu_services_by_account, signed_base)?;
                }
            }

            entry.0 = checked_add(entry.0, signed_base)?;
            entry.1 = checked_add(entry.1, signed_vat)?;
        }
    }

    let checker = VatChecker::new(accounts.into_values(), vat_codes.values().cloned());
    // A correction can add or remove a deduction, which depends on all vouchers of its chain. Those
    // can have other dates.
    let mut all_vouchers = Vec::new();
    if vouchers.iter().any(|v| v.corrects_voucher_id.is_some()) {
        for fy in store.list_fiscal_years()? {
            all_vouchers.extend(store.list_vouchers(&fy.id, None, None)?);
        }
        store.sort_by_booking_order(&mut all_vouchers)?;
    }
    let deductions = checker.reverse_charge_deductions(if all_vouchers.is_empty() {
        &vouchers
    } else {
        &all_vouchers
    });
    let mut deducted_reverse_charge = Decimal::ZERO;
    for v in &vouchers {
        if let Some(change) = deductions.get(v.id.as_str()) {
            deducted_reverse_charge = checked_add(deducted_reverse_charge, *change)?;
        }
    }
    let mut not_deducted = -deducted_reverse_charge;

    let mut rows = Vec::new();
    let mut total_sales_vat = Decimal::ZERO;
    let mut total_reverse_charge_vat = Decimal::ZERO;
    let mut total_deductible_vat = deducted_reverse_charge;

    // By field, and by rate where OmaVero wants the rates apart, the highest first.
    let mut fields: BTreeMap<(VatReturnField, Reverse<Option<Decimal>>), Decimal> = BTreeMap::new();
    let mut unspecified_codes = Vec::new();
    let mut has_zero_rated_sales = false;

    for (code, (base, vat)) in agg {
        if let Some(vc) = vat_codes.get(&code) {
            let group = VatReturnGroup::of(vc);
            let mut add = |field, rate: Option<Decimal>, amount| {
                let sum = fields.entry((field, Reverse(rate))).or_default();
                *sum = checked_add(*sum, amount)?;
                Ok::<_, ReportError>(())
            };
            use VatReturnField as Field;
            match group {
                VatReturnGroup::DomesticSales | VatReturnGroup::NonEuServicePurchases => {
                    add(Field::DomesticSalesVat, Some(vc.rate.normalize()), vat)?;
                }
                VatReturnGroup::EuServicePurchases => {
                    add(Field::EuServicePurchasesVat, None, vat)?;
                    add(Field::EuServicePurchases, None, base)?;
                }
                VatReturnGroup::EuGoodsPurchases => {
                    add(Field::EuGoodsPurchasesVat, None, vat)?;
                    add(Field::EuGoodsPurchases, None, base)?;
                }
                VatReturnGroup::UnspecifiedEuPurchases => {
                    add(Field::UnspecifiedEuPurchasesVat, None, vat)?;
                    add(Field::UnspecifiedEuPurchases, None, base)?;
                    unspecified_codes.push(code.clone());
                }
                VatReturnGroup::Imports => {
                    // The tax field stays empty for a tax-exempt import, but its base is reported.
                    if !(vc.rate.is_zero() && vat.is_zero()) {
                        add(Field::ImportsVat, None, vat)?;
                    }
                    add(Field::Imports, None, base)?;
                }
                VatReturnGroup::ConstructionAndScrapPurchases => {
                    add(Field::ConstructionAndScrapPurchasesVat, None, vat)?;
                    add(Field::ConstructionAndScrapPurchases, None, base)?;
                }
                VatReturnGroup::ConstructionAndScrapSales => {
                    add(Field::ConstructionAndScrapSales, None, base)?
                }
                VatReturnGroup::ZeroRatedSales => {
                    let other = checked_sub(base, eu_services_by_account)?;
                    has_zero_rated_sales |= !other.is_zero();
                    add(Field::ZeroRatedSales, None, other)?;
                    if !eu_services_by_account.is_zero() {
                        add(Field::EuServiceSales, None, eu_services_by_account)?;
                    }
                }
                VatReturnGroup::EuServiceSales => add(Field::EuServiceSales, None, base)?,
                VatReturnGroup::EuGoodsSales => add(Field::EuGoodsSales, None, base)?,
                VatReturnGroup::Deductible | VatReturnGroup::NotReported => {}
            }
            match vc.direction {
                VatDirection::Sales => total_sales_vat = checked_add(total_sales_vat, vat)?,
                VatDirection::Purchase => {
                    total_deductible_vat = checked_add(total_deductible_vat, vat)?
                }
                VatDirection::ReverseCharge => {
                    // The deduction comes from what is posted, see `deductions`.
                    if group == VatReturnGroup::NonEuServicePurchases {
                        total_sales_vat = checked_add(total_sales_vat, vat)?;
                    } else {
                        total_reverse_charge_vat = checked_add(total_reverse_charge_vat, vat)?;
                    }
                    not_deducted = checked_add(not_deducted, vat)?;
                }
                VatDirection::Exempt => {}
            }
            rows.push(VatSummaryRow {
                vat_code: vc.code.clone(),
                description: vc.description.clone(),
                rate: vc.rate,
                direction: vc.direction,
                tax_base: base,
                vat_amount: vat,
            });
        }
    }

    let net_vat_payable = checked_sub(
        checked_add(total_sales_vat, total_reverse_charge_vat)?,
        total_deductible_vat,
    )?;
    fields.insert(
        (VatReturnField::DeductibleVat, Reverse(None)),
        total_deductible_vat,
    );
    fields.insert((VatReturnField::NetVat, Reverse(None)), net_vat_payable);
    let vat_return = fields
        .into_iter()
        .map(|((field, Reverse(rate)), amount)| VatReturnRow {
            field,
            label: match rate {
                Some(rate) => {
                    let rate = rate.to_string().replace('.', ",");
                    format!("{} {rate} %", field.label())
                }
                None => field.label().to_string(),
            },
            amount,
        })
        .collect();

    let mut notes = Vec::new();
    if !unspecified_codes.is_empty() {
        notes.push(format!(
            "Koodi {} ei erottele palveluita ja tavaroita. Jaa sen vero ja ostot tositteiden perusteella OmaVeron palvelu- ja tavaraostojen kenttiin. EU:n ulkopuolelta ostettujen palvelujen vero kuuluu kotimaan myynnin veroon, eikä ostoja ilmoiteta.",
            unspecified_codes.join(", ")
        ));
    }
    if has_zero_rated_sales {
        notes.push(format!(
            "Jos koodilla ALV0 on tavaroiden tai palvelujen myyntiä yrityksille muihin EU-maihin, siirrä se OmaVerossa omaan kenttäänsä. Uusille myynneille on koodit {} ja {}.",
            kirja_core::EU_GOODS_SALES_CODE,
            kirja_core::EU_SERVICE_SALES_CODE
        ));
    }

    if not_deducted > Decimal::ZERO {
        notes.push(format!(
            "Käännetyn verovelvollisuuden verosta {} € ei ole mukana vähennettävässä verossa, koska tositteilla sitä ei ole kirjattu vähennettäväksi. Jos veron saa vähentää, lisää vähennys korjaustositteella.",
            kirja_core::format_fi_eur(not_deducted)
        ));
    }
    // What was filed for a locked period may differ from what kirja now calculates.
    let locked_with = store
        .list_vat_periods(fiscal_year_id)?
        .into_iter()
        .find(|p| {
            p.status == PeriodStatus::Locked && p.start_date == p_start && p.end_date == p_end
        })
        .and_then(|p| p.net_vat_payable)
        .filter(|saved| *saved != net_vat_payable);
    if let Some(saved) = locked_with {
        notes.push(format!(
            "Kun kausi lukittiin, maksettava vero oli {} €. Nyt laskelmassa on {} €. Vertaa laskelmaa OmaVerossa ilmoitettuihin lukuihin.",
            kirja_core::format_fi_eur(saved),
            kirja_core::format_fi_eur(net_vat_payable)
        ));
    }

    Ok(AlvLaskelmaReport {
        header: make_header(
            ReportKind::AlvLaskelma.fi_title(),
            &org,
            &fy,
            p_start,
            p_end,
        ),
        rows,
        vat_return,
        notes,
        total_sales_vat,
        total_reverse_charge_vat,
        total_deductible_vat,
        net_vat_payable,
    })
}
