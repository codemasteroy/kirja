use chrono::{DateTime, Datelike, Months, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{shorten, DomainError, MAX_VOUCHER_DESCRIPTION_CHARS, MAX_VOUCHER_REFERENCE_CHARS};

/// Supported built-in Finnish chart-of-accounts templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplateKind {
    /// Commercial company / sole proprietor (*Liikekirjuri* — Oy / Tmi).
    Liikekirjuri,
    /// Finnish registered association (*Yhdistys ry*).
    Yhdistys,
    /// Finnish housing company (*Asunto-osakeyhtiö*).
    AsuntoOy,
    /// Private home / property rental (*Vuokraustoiminta* — yksityinen vuokranantaja).
    Vuokraustoiminta,
    /// Imported or custom chart of accounts.
    Custom,
}

impl TemplateKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Liikekirjuri => "liikekirjuri",
            Self::Yhdistys => "yhdistys",
            Self::AsuntoOy => "asunto-oy",
            Self::Vuokraustoiminta => "vuokraustoiminta",
            Self::Custom => "custom",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "liikekirjuri" | "oy" | "tmi" => Some(Self::Liikekirjuri),
            "yhdistys" | "ry" => Some(Self::Yhdistys),
            "asunto-oy" | "asunto_oy" | "asuntooy" | "asoy" => Some(Self::AsuntoOy),
            "vuokraustoiminta" | "vuokraus" | "vuokra" | "rental" | "landlord" => {
                Some(Self::Vuokraustoiminta)
            }
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// Organization metadata stored inside a single `.kirja` ledger file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Organization {
    pub name: String,
    /// Finnish Business ID (*Y-tunnus*), e.g. `1234567-1`. Optional for unregistered associations.
    pub business_id: Option<String>,
    /// Municipality of domicile (*Kotipaikka*).
    pub domicile: Option<String>,
    pub template_kind: TemplateKind,
    /// Reporting currency, always `"EUR"` for Finnish statutory bookkeeping.
    pub currency: String,
    pub created_at: DateTime<Utc>,
    /// Seller street address (*Lähiosoite*) for invoices.
    #[serde(default)]
    pub street_address: Option<String>,
    /// Seller postal code (*Postinumero*), e.g. `00100`.
    #[serde(default)]
    pub postal_code: Option<String>,
    /// Seller postal city (*Postitoimipaikka*). Falls back to `domicile` when omitted.
    #[serde(default)]
    pub city: Option<String>,
    /// Seller Finnish IBAN (*Tilino*), e.g. `FI21 1234 5600 0007 85`.
    #[serde(default)]
    pub iban: Option<String>,
    /// Seller BIC / SWIFT code, e.g. `NDEAFIHH`.
    #[serde(default)]
    pub bic: Option<String>,
    /// Optional explicit seller bank name printed on the SEPA Credit Transfer slip (e.g. `Aktia Bank`).
    /// When omitted, automatically detected from Finnish BIC/IBAN when recognized.
    #[serde(default)]
    pub bank_name: Option<String>,
    /// Finnish/EU VAT ID (*ALV-tunnus*), e.g. `FI12345671`.
    #[serde(default)]
    pub vat_id: Option<String>,
    /// Whether the organization is VAT-registered (*ALV-rekisterissä*).
    #[serde(default = "default_vat_registered")]
    pub vat_registered: bool,
    /// Seller contact email printed on invoices.
    #[serde(default)]
    pub email: Option<String>,
    /// Seller contact phone printed on invoices.
    #[serde(default)]
    pub phone: Option<String>,
    /// Default invoice payment terms in days (*Maksuehto*), e.g. `14`.
    #[serde(default = "default_payment_terms_days")]
    pub default_payment_terms_days: i64,
    /// Default late payment interest percentage (*Viivästyskorko %*) of new invoices, e.g.
    /// `"10"`. `None` means the statutory interest; see [`crate::parse_late_interest`].
    #[serde(default)]
    pub default_late_interest_pct: Option<String>,
    /// Optional default footer note printed on invoices.
    #[serde(default)]
    pub invoice_footer: Option<String>,
    /// Optional Finnish e-invoice address (*Verkkolaskuosoite* / OVT-tunnus / IBAN) for Finvoice 3.0.
    #[serde(default)]
    pub einvoice_address: Option<String>,
    /// Optional Finnish e-invoice operator / intermediator code (*Välittäjätunnus* / BIC) for Finvoice 3.0.
    #[serde(default)]
    pub einvoice_operator: Option<String>,
    /// Ledger-wide single voucher series (*yksi tositesarja*). When set, every newly committed
    /// or staged voucher must use this series (a different explicit series is rejected with an
    /// error; omitted series default to it), giving one gapless voucher-number sequence per
    /// fiscal year. New ledgers default to `MU`; `None` means multi-series (*tositelajit*).
    /// Existing vouchers are never renumbered.
    #[serde(default)]
    pub single_series_code: Option<String>,
}

fn default_vat_registered() -> bool {
    true
}

fn default_payment_terms_days() -> i64 {
    14
}

/// Editable organization profile and seller billing details used for Finnish invoices.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OrganizationBillingUpdate {
    pub name: Option<String>,
    pub business_id: Option<String>,
    pub domicile: Option<String>,
    pub street_address: Option<String>,
    pub postal_code: Option<String>,
    pub city: Option<String>,
    pub iban: Option<String>,
    pub bic: Option<String>,
    pub bank_name: Option<String>,
    pub vat_id: Option<String>,
    pub vat_registered: Option<bool>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub default_payment_terms_days: Option<i64>,
    pub default_late_interest_pct: Option<String>,
    pub invoice_footer: Option<String>,
    pub einvoice_address: Option<String>,
    pub einvoice_operator: Option<String>,
    /// `Some("MU")` enables ledger-wide single-series mode with that series code;
    /// `Some("")` disables it (back to multi-series); `None` leaves it unchanged.
    pub single_series_code: Option<String>,
}

/// Fundamental double-entry account class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountType {
    /// *Vastaavaa* (Assets) — debit-normal.
    Asset,
    /// *Vieras pääoma* (Liabilities) — credit-normal.
    Liability,
    /// *Oma pääoma* (Equity) — credit-normal.
    Equity,
    /// *Tuotot* (Revenue / Income) — credit-normal.
    Revenue,
    /// *Kulut* (Expenses) — debit-normal.
    Expense,
}

impl AccountType {
    /// Normal balance side of the account type.
    pub fn normal_side(&self) -> Side {
        match self {
            Self::Asset | Self::Expense => Side::Debit,
            Self::Liability | Self::Equity | Self::Revenue => Side::Credit,
        }
    }

    pub fn is_balance_sheet(&self) -> bool {
        matches!(self, Self::Asset | Self::Liability | Self::Equity)
    }

    pub fn is_income_statement(&self) -> bool {
        matches!(self, Self::Revenue | Self::Expense)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Asset => "asset",
            Self::Liability => "liability",
            Self::Equity => "equity",
            Self::Revenue => "revenue",
            Self::Expense => "expense",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "asset" | "assets" | "vastaavaa" => Some(Self::Asset),
            "liability" | "liabilities" | "vieras_paaoma" | "velat" => Some(Self::Liability),
            "equity" | "oma_paaoma" => Some(Self::Equity),
            "revenue" | "income" | "tuotot" => Some(Self::Revenue),
            "expense" | "expenses" | "kulut" => Some(Self::Expense),
            _ => None,
        }
    }
}

/// Statutory Finnish financial statement grouping (*Kirjanpitoasetus 1339/1997*).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportGroup {
    // --- Tase: Vastaavaa (Assets) ---
    FixedAssets,
    Inventory,
    Receivables,
    CashAndBank,

    // --- Tase: Vastattavaa (Equity & Liabilities) ---
    Equity,
    Appropriations,
    LongTermLiabilities,
    ShortTermLiabilities,

    // --- Tuloslaskelma (Income Statement) ---
    Revenue,
    OtherOperatingIncome,
    MaterialsAndServices,
    PersonnelExpenses,
    Depreciation,
    OtherOperatingExpenses,
    FinancialIncomeAndExpenses,
    IncomeTaxes,
}

impl ReportGroup {
    pub fn fi_label(&self) -> &'static str {
        match self {
            Self::FixedAssets => "Pysyvät vastaavat",
            Self::Inventory => "Vaihto-omaisuus",
            Self::Receivables => "Saamiset",
            Self::CashAndBank => "Rahat ja pankkisaamiset",
            Self::Equity => "Oma pääoma",
            Self::Appropriations => "Tilinpäätössiirtojen kertymä ja varaukset",
            Self::LongTermLiabilities => "Pitkäaikainen vieras pääoma",
            Self::ShortTermLiabilities => "Lyhytaikainen vieras pääoma",
            Self::Revenue => "Liikevaihto / Varsinaisen toiminnan tuotot",
            Self::OtherOperatingIncome => "Liiketoiminnan muut tuotot",
            Self::MaterialsAndServices => "Materiaalit ja palvelut",
            Self::PersonnelExpenses => "Henkilöstökulut",
            Self::Depreciation => "Poistot ja arvonalentumiset",
            Self::OtherOperatingExpenses => "Liiketoiminnan muut kulut",
            Self::FinancialIncomeAndExpenses => "Rahoitustuotot ja -kulut",
            Self::IncomeTaxes => "Tuloverot",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FixedAssets => "fixed_assets",
            Self::Inventory => "inventory",
            Self::Receivables => "receivables",
            Self::CashAndBank => "cash_and_bank",
            Self::Equity => "equity",
            Self::Appropriations => "appropriations",
            Self::LongTermLiabilities => "long_term_liabilities",
            Self::ShortTermLiabilities => "short_term_liabilities",
            Self::Revenue => "revenue",
            Self::OtherOperatingIncome => "other_operating_income",
            Self::MaterialsAndServices => "materials_and_services",
            Self::PersonnelExpenses => "personnel_expenses",
            Self::Depreciation => "depreciation",
            Self::OtherOperatingExpenses => "other_operating_expenses",
            Self::FinancialIncomeAndExpenses => "financial_income_and_expenses",
            Self::IncomeTaxes => "income_taxes",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "fixed_assets" => Some(Self::FixedAssets),
            "inventory" => Some(Self::Inventory),
            "receivables" => Some(Self::Receivables),
            "cash_and_bank" => Some(Self::CashAndBank),
            "equity" => Some(Self::Equity),
            "appropriations" => Some(Self::Appropriations),
            "long_term_liabilities" => Some(Self::LongTermLiabilities),
            "short_term_liabilities" => Some(Self::ShortTermLiabilities),
            "revenue" => Some(Self::Revenue),
            "other_operating_income" => Some(Self::OtherOperatingIncome),
            "materials_and_services" => Some(Self::MaterialsAndServices),
            "personnel_expenses" => Some(Self::PersonnelExpenses),
            "depreciation" => Some(Self::Depreciation),
            "other_operating_expenses" => Some(Self::OtherOperatingExpenses),
            "financial_income_and_expenses" => Some(Self::FinancialIncomeAndExpenses),
            "income_taxes" => Some(Self::IncomeTaxes),
            _ => None,
        }
    }

    pub fn default_for(account_type: AccountType) -> Self {
        match account_type {
            AccountType::Asset => Self::CashAndBank,
            AccountType::Liability => Self::ShortTermLiabilities,
            AccountType::Equity => Self::Equity,
            AccountType::Revenue => Self::Revenue,
            AccountType::Expense => Self::OtherOperatingExpenses,
        }
    }

    /// Valid statutory report groups for a given fundamental account type.
    pub fn allowed_for_account_type(account_type: AccountType) -> &'static [Self] {
        match account_type {
            AccountType::Asset => &[
                Self::FixedAssets,
                Self::Inventory,
                Self::Receivables,
                Self::CashAndBank,
            ],
            AccountType::Equity => &[Self::Equity, Self::Appropriations],
            AccountType::Liability => &[
                Self::LongTermLiabilities,
                Self::ShortTermLiabilities,
                Self::Appropriations,
            ],
            AccountType::Revenue => &[
                Self::Revenue,
                Self::OtherOperatingIncome,
                Self::FinancialIncomeAndExpenses,
            ],
            AccountType::Expense => &[
                Self::MaterialsAndServices,
                Self::PersonnelExpenses,
                Self::Depreciation,
                Self::OtherOperatingExpenses,
                Self::FinancialIncomeAndExpenses,
                Self::IncomeTaxes,
            ],
        }
    }

    pub fn is_compatible_with(&self, account_type: AccountType) -> bool {
        Self::allowed_for_account_type(account_type).contains(self)
    }
}

/// Account entry in the chart of accounts (*tilikartta*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub code: String,
    pub name: String,
    pub account_type: AccountType,
    pub parent_code: Option<String>,
    /// Structural heading used only for report hierarchy; cannot receive postings.
    pub is_heading: bool,
    pub default_vat_code: Option<String>,
    pub report_group: ReportGroup,
    pub is_active: bool,
}

/// Direction of a VAT treatment (*ALV-käsittely*).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VatDirection {
    /// Domestic sales VAT (*Kotimaan myynnin ALV*).
    Sales,
    /// Deductible domestic purchase VAT (*Vähennettävä ostojen ALV*).
    Purchase,
    /// EU / construction reverse charge (*Käännetty verovelvollisuus*).
    ReverseCharge,
    /// Zero-rated or tax-exempt (*Veroton / 0 %*).
    Exempt,
}

impl VatDirection {
    /// Whether a sales invoice can use the code. Reverse charge codes are for purchases on which
    /// the buyer pays the VAT, and the VAT report counts them there.
    pub fn is_for_sales(&self) -> bool {
        matches!(self, Self::Sales | Self::Exempt)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sales => "sales",
            Self::Purchase => "purchase",
            Self::ReverseCharge => "reverse_charge",
            Self::Exempt => "exempt",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sales" => Some(Self::Sales),
            "purchase" => Some(Self::Purchase),
            "reverse_charge" => Some(Self::ReverseCharge),
            "exempt" => Some(Self::Exempt),
            _ => None,
        }
    }

    /// Posting side on which a base line increases this VAT treatment's reported amounts.
    pub fn normal_side(&self) -> Side {
        match self {
            Self::Sales | Self::Exempt => Side::Credit,
            Self::Purchase | Self::ReverseCharge => Side::Debit,
        }
    }

    /// Sign an amount for VAT reporting: positive on [`Self::normal_side`], negative on the
    /// opposite side (credit notes, refunds, and reversals). The sign of `amount` is ignored.
    pub fn signed_amount(&self, side: Side, amount: Decimal) -> Decimal {
        if side == self.normal_side() {
            amount.abs()
        } else {
            -amount.abs()
        }
    }
}

/// Finnish VAT rate & reporting classification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VatCode {
    pub code: String,
    pub description: String,
    /// Tax rate in percentage points (e.g., `25.5`, `13.5`, `10`, `0`).
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    pub direction: VatDirection,
    /// Optional VAT payable/receivable ledger account (e.g., `2939` or `1763`).
    pub vat_account_code: Option<String>,
    pub is_active: bool,
}

/// Lock state of a financial year or VAT period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodStatus {
    Open,
    Locked,
}

impl PeriodStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Locked => "locked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "locked" | "closed" => Some(Self::Locked),
            _ => None,
        }
    }
}

/// Financial period (*Tilikausi*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiscalYear {
    pub id: String,
    pub name: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub status: PeriodStatus,
    pub locked_at: Option<DateTime<Utc>>,
}

impl FiscalYear {
    /// The longest fiscal year the Accounting Act allows (*KPL 1:4 §*).
    pub const MAX_MONTHS: u32 = 18;

    /// Last day a fiscal year starting on `start_date` can end on: the day before the same day of
    /// the month 18 months later, or the last day of that month if it has no such day.
    pub fn latest_end(start_date: NaiveDate) -> NaiveDate {
        match start_date.checked_add_months(Months::new(Self::MAX_MONTHS)) {
            Some(day) if day.day() == start_date.day() => day.pred_opt().unwrap_or(day),
            Some(month_end) => month_end,
            None => NaiveDate::MAX,
        }
    }

    /// Refuse a new fiscal year longer than 18 months. Existing ledgers and imported old books may
    /// have longer ones, so this is only for creating a year.
    pub fn check_length(start_date: NaiveDate, end_date: NaiveDate) -> Result<(), DomainError> {
        let latest_end = Self::latest_end(start_date);
        if end_date > latest_end {
            return Err(DomainError::FiscalYearTooLong {
                start_date,
                end_date,
                latest_end,
            });
        }
        Ok(())
    }

    /// The first and last day of a report on this year. A date left out is that of the year. Refused
    /// if the period is not within the year or ends before it starts, because the report would be
    /// empty and look like there was nothing to report.
    pub fn report_period(
        &self,
        start_date: Option<NaiveDate>,
        end_date: Option<NaiveDate>,
    ) -> Result<(NaiveDate, NaiveDate), DomainError> {
        let year = self.start_date..=self.end_date;
        for entry_date in start_date.into_iter().chain(end_date) {
            if !year.contains(&entry_date) {
                return Err(DomainError::DateOutsideFiscalYear {
                    entry_date,
                    start_date: self.start_date,
                    end_date: self.end_date,
                });
            }
        }
        let start_date = start_date.unwrap_or(self.start_date);
        let end_date = end_date.unwrap_or(self.end_date);
        if start_date > end_date {
            return Err(DomainError::InvalidDateRange {
                start_date,
                end_date,
            });
        }
        Ok((start_date, end_date))
    }
}

/// Period lock for a VAT reporting period (*ALV-verokausi*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodLock {
    pub id: String,
    pub fiscal_year_id: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub status: PeriodStatus,
    pub locked_at: Option<DateTime<Utc>>,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub net_vat_payable: Option<Decimal>,
}

/// Voucher series (*Tositelaji*), e.g., `MU` (Muistiotosite), `MY` (Myynti), `OS` (Osto), `PA` (Pankki).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoucherSeries {
    pub code: String,
    pub name: String,
}

/// Double-entry posting side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Debit,
    Credit,
}

impl Side {
    pub fn opposite(&self) -> Self {
        match self {
            Self::Debit => Self::Credit,
            Self::Credit => Self::Debit,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Debit => "debit",
            Self::Credit => "credit",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "d" | "dr" | "debit" | "debet" => Some(Self::Debit),
            "c" | "cr" | "credit" | "kredit" => Some(Self::Credit),
            _ => None,
        }
    }
}

/// Unvalidated posting line input before committing a voucher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoucherLineDraft {
    pub account_code: String,
    pub side: Side,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub description: Option<String>,
    pub vat_code: Option<String>,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub vat_rate: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub vat_amount: Option<Decimal>,
}

impl VoucherLineDraft {
    pub fn debit(account_code: impl Into<String>, amount: Decimal) -> Self {
        Self {
            account_code: account_code.into(),
            side: Side::Debit,
            amount,
            description: None,
            vat_code: None,
            vat_rate: None,
            vat_amount: None,
        }
    }

    pub fn credit(account_code: impl Into<String>, amount: Decimal) -> Self {
        Self {
            account_code: account_code.into(),
            side: Side::Credit,
            amount,
            description: None,
            vat_code: None,
            vat_rate: None,
            vat_amount: None,
        }
    }

    pub fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub fn with_vat(
        mut self,
        vat_code: impl Into<String>,
        vat_rate: Decimal,
        vat_amount: Decimal,
    ) -> Self {
        self.vat_code = Some(vat_code.into());
        self.vat_rate = Some(vat_rate);
        self.vat_amount = Some(vat_amount);
        self
    }
}

/// Unvalidated voucher draft (*tositeluonnos*) prior to invariant enforcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoucherDraft {
    pub fiscal_year_id: String,
    pub series_code: String,
    pub entry_date: NaiveDate,
    pub description: String,
    pub reference: Option<String>,
    /// Set when this voucher reverses or corrects a previously committed voucher (*korjaustosite*).
    pub corrects_voucher_id: Option<String>,
    pub lines: Vec<VoucherLineDraft>,
}

/// Committed, immutable posting line (*vientirivi*).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoucherLine {
    pub id: String,
    pub line_no: u32,
    pub account_code: String,
    pub side: Side,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub description: Option<String>,
    pub vat_code: Option<String>,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub vat_rate: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub vat_amount: Option<Decimal>,
}

/// Committed, immutable voucher (*tosite*) satisfying all Kirjanpitolaki invariants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voucher {
    pub id: String,
    pub fiscal_year_id: String,
    pub series_code: String,
    /// Gapless, strictly monotonic number within `(fiscal_year_id, series_code)`.
    pub voucher_number: u64,
    pub entry_date: NaiveDate,
    pub description: String,
    pub reference: Option<String>,
    pub corrects_voucher_id: Option<String>,
    pub committed_at: DateTime<Utc>,
    pub lines: Vec<VoucherLine>,
}

impl Voucher {
    /// Human-readable display code, e.g. `MU-0001`.
    pub fn display_number(&self) -> String {
        format!("{}-{:04}", self.series_code, self.voucher_number)
    }

    pub fn checked_total_debit(&self) -> Option<Decimal> {
        self.lines
            .iter()
            .filter(|l| l.side == Side::Debit)
            .try_fold(Decimal::ZERO, |acc, l| acc.checked_add(l.amount))
    }

    pub fn checked_total_credit(&self) -> Option<Decimal> {
        self.lines
            .iter()
            .filter(|l| l.side == Side::Credit)
            .try_fold(Decimal::ZERO, |acc, l| acc.checked_add(l.amount))
    }

    pub fn total_debit(&self) -> Decimal {
        self.lines
            .iter()
            .filter(|l| l.side == Side::Debit)
            .map(|l| l.amount)
            .fold(Decimal::ZERO, |acc, x| acc.saturating_add(x))
    }

    pub fn total_credit(&self) -> Decimal {
        self.lines
            .iter()
            .filter(|l| l.side == Side::Credit)
            .map(|l| l.amount)
            .fold(Decimal::ZERO, |acc, x| acc.saturating_add(x))
    }

    /// Build a reversing *korjaustosite* draft that exactly negates every posting line of this voucher
    /// while referencing `corrects_voucher_id = Some(self.id)`.
    pub fn build_reversal_draft(
        &self,
        reversal_date: NaiveDate,
        series_code: impl Into<String>,
        custom_description: Option<String>,
    ) -> VoucherDraft {
        // The texts can be longer than those of a new voucher may be.
        let description = custom_description.unwrap_or_else(|| {
            let text = format!(
                "Korjaustosite (peruutus): {} — {}",
                self.display_number(),
                self.description
            );
            shorten(&text, MAX_VOUCHER_DESCRIPTION_CHARS)
        });
        let lines = self
            .lines
            .iter()
            .map(|line| VoucherLineDraft {
                account_code: line.account_code.clone(),
                side: line.side.opposite(),
                amount: line.amount,
                description: (line.description.as_deref())
                    .map(|d| shorten(d, MAX_VOUCHER_DESCRIPTION_CHARS)),
                vat_code: line.vat_code.clone(),
                vat_rate: line.vat_rate,
                vat_amount: line.vat_amount.map(|v| -v),
            })
            .collect();

        VoucherDraft {
            fiscal_year_id: self.fiscal_year_id.clone(),
            series_code: series_code.into(),
            entry_date: reversal_date,
            description,
            reference: (self.reference.as_deref()).map(|r| shorten(r, MAX_VOUCHER_REFERENCE_CHARS)),
            corrects_voucher_id: Some(self.id.clone()),
            lines,
        }
    }
}

/// Maximum allowed size for a single embedded receipt attachment (25 MiB).
pub const MAX_RECEIPT_BYTES: usize = 25 * 1024 * 1024;

/// Allowed MIME types for source receipts stored in the `.kirja` receipt vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReceiptMimeType {
    Pdf,
    Jpeg,
    Png,
}

impl ReceiptMimeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
        }
    }

    pub fn from_mime(mime: &str) -> Result<Self, DomainError> {
        match mime.trim().to_ascii_lowercase().as_str() {
            "application/pdf" => Ok(Self::Pdf),
            "image/jpeg" | "image/jpg" => Ok(Self::Jpeg),
            "image/png" => Ok(Self::Png),
            other => Err(DomainError::UnsupportedReceiptMimeType(other.to_string())),
        }
    }

    pub fn from_filename(filename: &str) -> Result<Self, DomainError> {
        let lower = filename.to_ascii_lowercase();
        if lower.ends_with(".pdf") {
            Ok(Self::Pdf)
        } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            Ok(Self::Jpeg)
        } else if lower.ends_with(".png") {
            Ok(Self::Png)
        } else {
            Err(DomainError::UnsupportedReceiptMimeType(
                filename.to_string(),
            ))
        }
    }

    /// Validate receipt byte size and file magic-byte header against the expected MIME type.
    pub fn validate_content(&self, filename: &str, bytes: &[u8]) -> Result<(), DomainError> {
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(DomainError::ReceiptTooLarge {
                filename: filename.to_string(),
                byte_size: bytes.len(),
                max_bytes: MAX_RECEIPT_BYTES,
            });
        }
        let valid_magic = match self {
            Self::Pdf => bytes.starts_with(b"%PDF-"),
            Self::Jpeg => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
            Self::Png => bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
        };
        if !valid_magic {
            return Err(DomainError::InvalidReceiptContent {
                filename: filename.to_string(),
                expected_mime: self.as_str().to_string(),
            });
        }
        Ok(())
    }
}

/// Receipt metadata stored inside `.kirja` (without loading full binary content).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptMeta {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub sha256_hex: String,
    pub byte_size: u64,
    pub uploaded_at: DateTime<Utc>,
}

/// Full receipt attachment including raw bytes verified by SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub meta: ReceiptMeta,
    pub content: Vec<u8>,
}

/// Result of running a full integrity audit (`kirja check`) on a `.kirja` ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrityCheckReport {
    pub ok: bool,
    pub vouchers_checked: usize,
    pub receipts_checked: usize,
    pub triggers_verified: usize,
    pub issues: Vec<IntegrityIssue>,
    /// What the user should look at, although the ledger is intact. They don't affect `ok`.
    #[serde(default)]
    pub warnings: Vec<IntegrityIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrityIssue {
    pub check: String,
    pub message: String,
}

/// Lifecycle state of a mutable staging voucher draft (*tositeluonnos*).
///
/// Staging drafts live outside the immutable statutory ledger until explicitly approved and
/// committed into `vouchers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedVoucherStatus {
    Pending,
    Committed,
}

impl StagedVoucherStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Committed => "committed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" | "draft" => Some(Self::Pending),
            "committed" | "posted" => Some(Self::Committed),
            _ => None,
        }
    }
}

/// Input payload for creating or updating a mutable staging voucher draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedVoucherInput {
    pub fiscal_year_id: String,
    pub series_code: String,
    pub entry_date: NaiveDate,
    pub description: String,
    pub reference: Option<String>,
    pub corrects_voucher_id: Option<String>,
    /// Origin label for human review (e.g. `"mcp"`, `"cli"`, `"desktop"`, `"csv"`).
    pub source: Option<String>,
    /// Optional categorization notes or rationale for the human bookkeeper.
    pub notes: Option<String>,
    pub lines: Vec<VoucherLineDraft>,
}

/// Persisted mutable staging voucher draft awaiting human review before immutable commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedVoucher {
    pub id: String,
    pub fiscal_year_id: String,
    pub series_code: String,
    pub entry_date: NaiveDate,
    pub description: String,
    pub reference: Option<String>,
    pub corrects_voucher_id: Option<String>,
    pub source: Option<String>,
    pub notes: Option<String>,
    pub status: StagedVoucherStatus,
    pub committed_voucher_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub lines: Vec<VoucherLine>,
}

impl StagedVoucher {
    pub fn total_debit(&self) -> Decimal {
        self.lines
            .iter()
            .filter(|l| l.side == Side::Debit)
            .map(|l| l.amount)
            .fold(Decimal::ZERO, |acc, x| acc.saturating_add(x))
    }

    pub fn total_credit(&self) -> Decimal {
        self.lines
            .iter()
            .filter(|l| l.side == Side::Credit)
            .map(|l| l.amount)
            .fold(Decimal::ZERO, |acc, x| acc.saturating_add(x))
    }

    pub fn is_balanced(&self) -> bool {
        if self.lines.is_empty() {
            return true;
        }
        let debit = self.total_debit();
        debit > Decimal::ZERO && debit == self.total_credit() && self.lines.len() >= 2
    }

    /// Convert this staging draft into a [`VoucherDraft`] ready for full Kirjanpitolaki validation.
    pub fn to_voucher_draft(&self) -> VoucherDraft {
        VoucherDraft {
            fiscal_year_id: self.fiscal_year_id.clone(),
            series_code: self.series_code.clone(),
            entry_date: self.entry_date,
            description: self.description.clone(),
            reference: self.reference.clone(),
            corrects_voucher_id: self.corrects_voucher_id.clone(),
            lines: self
                .lines
                .iter()
                .map(|l| VoucherLineDraft {
                    account_code: l.account_code.clone(),
                    side: l.side,
                    amount: l.amount,
                    description: l.description.clone(),
                    vat_code: l.vat_code.clone(),
                    vat_rate: l.vat_rate,
                    vat_amount: l.vat_amount,
                })
                .collect(),
        }
    }
}

/// Receipt metadata attached to a mutable staging voucher draft (prior to immutable commit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedReceiptMeta {
    pub id: String,
    pub staged_voucher_id: String,
    pub filename: String,
    pub mime_type: String,
    pub sha256_hex: String,
    pub byte_size: u64,
    pub attached_at: DateTime<Utc>,
}

/// Full receipt attachment on a mutable staging voucher draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedReceipt {
    pub meta: StagedReceiptMeta,
    pub content: Vec<u8>,
}
