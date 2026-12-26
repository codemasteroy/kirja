use chrono::NaiveDate;
use rust_decimal::Decimal;
use thiserror::Error;

/// Domain-level validation and accounting invariant errors.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    #[error("voucher description cannot be empty")]
    EmptyDescription,

    #[error("voucher series code cannot be empty or invalid: '{0}'")]
    InvalidSeriesCode(String),

    #[error("voucher must contain 0 lines (memo/placeholder) or at least 2 lines, got {0}")]
    InsufficientLines(usize),

    #[error("line {line_no} has non-positive amount {amount}; all line amounts must be > 0")]
    NonPositiveAmount { line_no: usize, amount: Decimal },

    #[error("voucher is unbalanced: debit {total_debit} EUR != credit {total_credit} EUR (diff {difference} EUR)")]
    UnbalancedVoucher {
        total_debit: Decimal,
        total_credit: Decimal,
        difference: Decimal,
    },

    #[error("unknown account code '{0}'")]
    UnknownAccount(String),

    #[error("account '{0}' is a structural heading and cannot receive postings")]
    HeadingAccountNotPostable(String),

    #[error("account '{0}' is inactive and cannot receive postings")]
    InactiveAccount(String),

    #[error("unknown VAT code '{0}'")]
    UnknownVatCode(String),

    #[error("VAT code '{0}' is inactive and cannot be used on new postings")]
    InactiveVatCode(String),

    #[error("monetary arithmetic overflow")]
    ArithmeticOverflow,

    #[error("fiscal year '{fiscal_year_id}' is locked and cannot accept new vouchers")]
    ClosedFiscalYear { fiscal_year_id: String },

    #[error("entry date {entry_date} falls outside fiscal year range {start_date}..={end_date}")]
    DateOutsideFiscalYear {
        entry_date: NaiveDate,
        start_date: NaiveDate,
        end_date: NaiveDate,
    },

    #[error(
        "entry date {entry_date} falls inside locked VAT period {period_start}..={period_end}"
    )]
    DateInLockedVatPeriod {
        entry_date: NaiveDate,
        period_start: NaiveDate,
        period_end: NaiveDate,
    },

    #[error("invalid date range: start {start_date} is after end {end_date}")]
    InvalidDateRange {
        start_date: NaiveDate,
        end_date: NaiveDate,
    },

    #[error("fiscal year {start_date}..={end_date} is longer than 18 months, the maximum in the Accounting Act (KPL 1:4); it can end on {latest_end} at the latest")]
    FiscalYearTooLong {
        start_date: NaiveDate,
        end_date: NaiveDate,
        latest_end: NaiveDate,
    },

    #[error("invalid monetary amount '{0}'")]
    InvalidMoney(String),

    #[error("monetary amount {0} has more than 2 decimal places")]
    ExcessivePrecision(Decimal),

    #[error("monetary amount {0} is outside the supported range (max 999999999999.99)")]
    AmountOutOfRange(Decimal),

    #[error(
        "unsupported receipt MIME type '{0}'; allowed: application/pdf, image/jpeg, image/png"
    )]
    UnsupportedReceiptMimeType(String),

    #[error(
        "receipt '{filename}' content does not match expected type '{expected_mime}' (invalid magic bytes)"
    )]
    InvalidReceiptContent {
        filename: String,
        expected_mime: String,
    },

    #[error("receipt '{filename}' is too large ({byte_size} bytes; max {max_bytes} bytes)")]
    ReceiptTooLarge {
        filename: String,
        byte_size: usize,
        max_bytes: usize,
    },

    #[error("account code '{0}' is invalid; use 1-16 ASCII letters, digits, '-' or '_'")]
    InvalidAccountCode(String),

    #[error("account name cannot be empty")]
    EmptyAccountName,

    #[error("account '{0}' already exists")]
    DuplicateAccountCode(String),

    #[error("account '{0}' cannot be its own parent")]
    SelfParentAccount(String),

    #[error("heading account '{0}' cannot have a default VAT code")]
    HeadingAccountDefaultVat(String),

    #[error("report group '{report_group}' is incompatible with account type '{account_type}'")]
    IncompatibleReportGroup {
        account_type: String,
        report_group: String,
    },

    #[error("invalid Finnish reference number '{0}'")]
    InvalidFinnishReference(String),

    #[error("invalid ISO 11649 RF creditor reference '{0}'")]
    InvalidRfReference(String),

    #[error("invalid Finnish IBAN '{0}' (expected 'FI' + 16 digits with valid Mod-97 checksum)")]
    InvalidFinnishIban(String),

    #[error("cannot build Finnish virtual barcode: {0}")]
    InvalidVirtualBarcode(String),

    #[error("cannot encode Code 128C barcode: {0}")]
    InvalidBarcodeData(String),

    #[error("palkkamaksun täsmäytys: {0}")]
    InvalidPayrollMatch(String),

    #[error("ALV-tunnus '{0}' ei ala tunnetulla maatunnuksella. Kirjoita se maatunnuksen kanssa, esim. FI12345671.")]
    UnknownVatIdCountry(String),

    #[error("ALV-tunnus '{vat_id}' ei ole oikeaa muotoa. Oikea muoto: {expected}.")]
    InvalidVatId { vat_id: String, expected: String },

    #[error("ALV-tunnuksen '{0}' tarkistusnumero on väärä. Suomalaisessa ALV-tunnuksessa on FI ja Y-tunnuksen numerot, esim. FI12345671.")]
    VatIdCheckDigit(String),

    #[error("Y-tunnus '{0}' ei ole oikeaa muotoa. Oikea muoto on seitsemän numeroa, väliviiva ja tarkistusnumero, esim. 1234567-1.")]
    InvalidBusinessId(String),

    #[error("Y-tunnuksen '{0}' tarkistusnumero on väärä. Tarkista numerot.")]
    BusinessIdCheckDigit(String),

    #[error("BIC-koodi '{0}' ei kelpaa. Siinä on 8 tai 11 merkkiä ja maatunnus, esim. NDEAFIHH.")]
    InvalidBic(String),

    #[error("Viivästyskorko '{0}' ei kelpaa. Kirjoita korko prosentteina väliltä 0–100, esim. 10 tai 10,5. Jos jätät sen tyhjäksi, laskussa lukee, että viivästyskorko on korkolain mukainen.")]
    InvalidLateInterest(String),

    #[error("invoice validation failed: {0}")]
    InvalidInvoice(String),
}
