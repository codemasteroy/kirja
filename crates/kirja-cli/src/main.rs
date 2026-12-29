use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use std::str::FromStr;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Datelike, Duration, Local, NaiveDate, SecondsFormat};
use clap::{Args, Parser, Subcommand, ValueEnum};
use kirja_capture::{Capture, MAX_PACKAGE_BYTES};
use kirja_core::{
    build_epc_sepa_qr_payload, build_virtual_barcode, compute_finnish_reference,
    compute_vat_from_net, finnish_to_rf_reference, format_fi_eur, format_finnish_reference,
    format_rf_reference, parse_eur, Account, AccountType, ContactInput, FiscalYear,
    InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLanguage, InvoiceLineInput,
    InvoiceStatus, LateInterest, MatchConfidence, OrganizationBillingUpdate, PeriodStatus,
    PossibleDuplicate, ReceiptMimeType, ReferenceFormat, ReportGroup, Side, StagedVoucher,
    StagedVoucherInput, StagedVoucherStatus, TemplateKind, VatReason, Voucher, VoucherDraft,
    VoucherLineDraft,
};
use kirja_import::{
    annotate_csv_events_with_open_invoices, annotate_csv_events_with_payroll, check_csv_vat_rates,
    csv_statement_rows, inspect_csv_bytes, mark_csv_duplicates, parse_camt053,
    parse_csv_statement_bytes, parse_delimiter_spec, parse_tlk_bytes, resolve_column_spec,
    CamtMappingRule, CsvColumnMapping, CsvImportDefaults, CsvStagingEvent, TlkImportOptions,
    TlkReviewStatus, TlkSortOrder,
};
use kirja_mcp::{build_client_config_json, run_pdf_page_helper, run_stdio_server, McpServerConfig};
use kirja_reports::{
    build_own_report, finalize_seen_invoice_with_pdf, generate_audit_package_zip,
    generate_invoice_finvoice_xml, generate_invoice_pdf, generate_report_json, generate_report_pdf,
    generate_report_text, generate_voucher_pdf, generate_vouchers_csv, import_capture,
    lock_vat_period, render_own_report_csv, render_own_report_pdf, render_own_report_text,
    OwnReportPeriod, ReportError, ReportKind,
};
use kirja_storage::{
    ledger_file_exists, parse_report_template, report_template_json, CaptureImportOutcome,
    DuplicateAction, DuplicateChoice, InitLedgerParams, LedgerStore, OpenNewFiscalYearParams,
    OpeningDifference, RepeatedTappioImport, RetainedEarningsAccount, ReversalInvoiceChange,
    StatementOutcome, StatementVoucher, StorageError, TappioImportOutcome, TappioYearImport,
    MAX_TEMPLATE_BYTES,
};
use rust_decimal::Decimal;

// Everything that is printed goes through `terminal_safe`: a ledger or a statement from someone else
// can have control characters in any text. These replace the macros of the standard library.
macro_rules! print {
    ($($arg:tt)*) => { std::print!("{}", terminal_safe(&format!($($arg)*))) };
}
macro_rules! println {
    ($($arg:tt)*) => { std::println!("{}", terminal_safe(&format!($($arg)*))) };
}
macro_rules! eprintln {
    ($($arg:tt)*) => { std::eprintln!("{}", terminal_safe(&format!($($arg)*))) };
}

/// Print a report. A file or another program gets it unchanged, as with `--output`.
fn print_report(report: &str) -> Result<()> {
    let mut stdout = std::io::stdout();
    if stdout.is_terminal() {
        print!("{report}");
    } else {
        stdout.write_all(report.as_bytes())?;
    }
    Ok(stdout.flush()?)
}

/// Maximum size accepted when reading local import files (TLK, CAMT.053, CSV) in the CLI (25 MiB).
const MAX_IMPORT_FILE_BYTES: usize = 25 * 1024 * 1024;
/// Maximum number of receipts attached in a single `kirja draft add` command (matches MCP).
const MAX_RECEIPTS_PER_COMMAND: usize = 20;
/// Maximum combined receipt bytes buffered in a single `kirja draft add` command (50 MiB, matches MCP).
const MAX_TOTAL_RECEIPT_BYTES_PER_COMMAND: usize = 50 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(
    name = "kirja",
    version,
    about = "Open-source, local-first Finnish double-entry bookkeeping CLI (Kirjanpitolaki 1336/1997)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliTlkSortOrder {
    /// Sort chronologically by (date, Tappio number) so voucher numbers stay sequential in date order
    Chronological,
    /// Preserve original Tappio document number order
    OriginalNumber,
}

impl From<CliTlkSortOrder> for TlkSortOrder {
    fn from(value: CliTlkSortOrder) -> Self {
        match value {
            CliTlkSortOrder::Chronological => TlkSortOrder::Chronological,
            CliTlkSortOrder::OriginalNumber => TlkSortOrder::OriginalNumber,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliTemplate {
    Liikekirjuri,
    Yhdistys,
    AsuntoOy,
    Vuokraustoiminta,
}

impl From<CliTemplate> for TemplateKind {
    fn from(value: CliTemplate) -> Self {
        match value {
            CliTemplate::Liikekirjuri => TemplateKind::Liikekirjuri,
            CliTemplate::Yhdistys => TemplateKind::Yhdistys,
            CliTemplate::AsuntoOy => TemplateKind::AsuntoOy,
            CliTemplate::Vuokraustoiminta => TemplateKind::Vuokraustoiminta,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ReportFormat {
    Text,
    Json,
    Pdf,
    Csv,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Initialize a new self-contained .kirja accounting file
    Init {
        /// Path to the new .kirja file
        file: PathBuf,
        /// Organization name
        #[arg(long)]
        org: String,
        /// Finnish Business ID (Y-tunnus), e.g. 1234567-1
        #[arg(long)]
        business_id: Option<String>,
        /// Domicile (Kotipaikka), e.g. Helsinki
        #[arg(long)]
        domicile: Option<String>,
        /// Finnish chart-of-accounts template
        #[arg(long, value_enum, default_value_t = CliTemplate::Liikekirjuri)]
        template: CliTemplate,
        /// Fiscal year display name [default: "Tilikausi" and the start year]
        #[arg(long)]
        fy_name: Option<String>,
        /// Fiscal year start date (YYYY-MM-DD) [default: 1 January of the end year, or of the current year]
        #[arg(long)]
        fy_start: Option<NaiveDate>,
        /// Fiscal year end date (YYYY-MM-DD) [default: 31 December of the start year]
        #[arg(long)]
        fy_end: Option<NaiveDate>,
        /// Allow several voucher series (tositelajit) instead of the default single ledger-wide series
        #[arg(long)]
        multi_series: bool,
    },

    /// Import a legacy Windows-1252 Tappio .tlk file
    ImportTlk {
        /// Target .kirja file path
        file: PathBuf,
        /// Source legacy .tlk file path
        #[arg(long)]
        input: PathBuf,
        /// Create the target .kirja file automatically from .tlk metadata
        #[arg(long)]
        create: bool,
        /// Voucher series code assigned to imported documents (default: the ledger's single series, else MU)
        #[arg(long)]
        series: Option<String>,
        /// Ordering of imported Tappio documents before assigning voucher numbers
        #[arg(long, value_enum, default_value_t = CliTlkSortOrder::Chronological)]
        sort_by: CliTlkSortOrder,
        /// Put all imported vouchers (including opening balances) into a single series instead of separating opening balances into TP. Always so in a ledger with a single series
        #[arg(long)]
        single_series: bool,
        /// Preview all parsed Tappio events (including any flagged for attention) without modifying the ledger
        #[arg(long)]
        preview: bool,
        /// Stage non-committable events (single-line, unbalanced, out-of-range) into F8 Luonnokset instead of skipping them
        #[arg(long)]
        stage_invalid: bool,
        /// Import even if the fiscal year already has vouchers from a Tappio import (books them again)
        #[arg(long)]
        force: bool,
    },

    /// Parse and optionally commit an ISO 20022 CAMT.053 XML bank statement
    ImportCamt {
        /// Target .kirja file path
        file: PathBuf,
        /// Source CAMT.053 XML file path
        #[arg(long)]
        input: PathBuf,
        /// Fiscal year ID (defaults to the fiscal year of each transaction)
        #[arg(long)]
        fy: Option<String>,
        /// Bank account code in the chart of accounts
        #[arg(long, default_value = "1910")]
        bank_account: String,
        /// Default contra/suspense account when no mapping rule matches
        #[arg(long, default_value = "2990")]
        default_contra: String,
        /// Voucher series code (default: the ledger's single series, else PA)
        #[arg(long)]
        series: Option<String>,
        /// Mapping rule in `keyword=account_code` format (repeatable)
        #[arg(long = "rule")]
        rules: Vec<String>,
        /// Commit parsed vouchers to the ledger (omit for dry-run preview)
        #[arg(long)]
        commit: bool,
        #[command(flatten)]
        duplicates: DuplicateArgs,
    },

    /// Inspect, preview, or commit a configurable CSV bank statement
    ImportCsv(Box<ImportCsvArgs>),

    /// Create, reverse, or list immutable vouchers (tositteet)
    Voucher {
        #[command(subcommand)]
        action: VoucherCommands,
    },

    /// Manage mutable staging voucher drafts (tositeluonnokset) prior to immutable commit
    Draft {
        #[command(subcommand)]
        action: DraftCommands,
    },

    /// Start a local stdio Model Context Protocol (MCP) server for AI assistants
    Mcp {
        /// Path to the .kirja accounting file
        file: PathBuf,
        /// Strict read-only mode (disables staging draft creation/edits and PDF export; opens SQLite read-only)
        #[arg(long)]
        read_only: bool,
        /// Opt-in: allow direct immutable commits, reversals, and receipt attachments
        #[arg(long)]
        allow_direct_commit: bool,
        /// Opt-in: permit MCP file tools (CSV/CAMT preview, receipts, PDF export) within this directory (repeatable)
        #[arg(long = "allow-dir")]
        allow_dirs: Vec<PathBuf>,
        /// Print a ready-to-paste mcpServers JSON config snippet and exit
        #[arg(long)]
        print_config: bool,
    },

    /// List the chart of accounts (tilikartta)
    Accounts {
        file: PathBuf,
        /// Include structural headings
        #[arg(long)]
        all: bool,
    },

    /// Add, update, or list accounts in the chart of accounts (tilikartta)
    Account {
        #[command(subcommand)]
        action: AccountCommands,
    },

    /// Manage SHA-256 verified receipt attachments inside .kirja
    Receipt {
        #[command(subcommand)]
        action: ReceiptCommands,
    },

    /// Show or update organization profile & seller billing details (IBAN, BIC, address, VAT ID)
    Org {
        #[command(subcommand)]
        action: OrgCommands,
    },

    /// Manage saved customer contacts (asiakkaat) for invoicing
    Contact {
        #[command(subcommand)]
        action: ContactCommands,
    },

    /// Create, finalize, export PDF, mark paid, or credit Finnish invoices with virtual barcode & reference number
    Invoice {
        #[command(subcommand)]
        action: InvoiceCommands,
    },

    /// Offline calculator for Finnish reference numbers (viitenumero), ISO 11649 RF, 54-digit virtual barcodes, and EPC SEPA QR payloads
    Ref {
        /// Numeric base (e.g. 1001 or 123456)
        base: String,
        /// Generate ISO 11649 RF creditor reference (v5 virtual barcode)
        #[arg(long)]
        rf: bool,
        /// Optional Finnish IBAN (e.g. FI2112345600000785) to compute the 54-digit virtual barcode
        #[arg(long)]
        iban: Option<String>,
        /// Optional EUR amount (e.g. 125.50) for virtual barcode / EPC SEPA QR
        #[arg(long)]
        amount: Option<String>,
        /// Optional due date (YYYY-MM-DD) for virtual barcode
        #[arg(long)]
        due: Option<NaiveDate>,
        /// Optional beneficiary name to also emit an EPC069-12 v002 SEPA QR payload
        #[arg(long)]
        epc_name: Option<String>,
        /// Optional BIC/SWIFT code (e.g. NDEAFIHH) for EPC SEPA QR payload
        #[arg(long)]
        bic: Option<String>,
    },

    /// Start a new fiscal year (tilikausi), optionally carrying forward closing balances (tilinavaus)
    NewPeriod {
        file: PathBuf,
        /// New fiscal year display name (e.g. "Tilikausi 2026")
        #[arg(long)]
        name: String,
        /// Start date (YYYY-MM-DD)
        #[arg(long)]
        start: NaiveDate,
        /// End date (YYYY-MM-DD)
        #[arg(long)]
        end: NaiveDate,
        /// Source fiscal year ID to carry forward closing balances from (defaults to latest existing period)
        #[arg(long)]
        from_fy: Option<String>,
        /// Equity account code for prior-year profit/loss (defaults to a known retained earnings account, such as 2280; required if there is none)
        #[arg(long)]
        retained_earnings: Option<String>,
        /// Create an empty period without carrying forward closing balances
        #[arg(long)]
        no_carry_forward: bool,
    },

    /// Irreversibly lock a fiscal year (tilikausi)
    LockPeriod {
        file: PathBuf,
        /// Fiscal year ID. Required when several fiscal years are open
        #[arg(long)]
        fy: Option<String>,
    },

    /// Irreversibly lock a VAT reporting period (ALV-verokausi)
    LockVat {
        file: PathBuf,
        /// Fiscal year ID (defaults to the fiscal year of --start)
        #[arg(long)]
        fy: Option<String>,
        #[arg(long)]
        start: NaiveDate,
        #[arg(long)]
        end: NaiveDate,
    },

    /// Verify Kirjanpitolaki invariants, triggers, zero-sum balances, gapless numbering, and SHA-256 receipts
    Check {
        file: PathBuf,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Generate statutory Finnish reports (Päiväkirja, Pääkirja, Tuloslaskelma, Tase, ALV-laskelma)
    /// or a report of your own from a template
    Report {
        file: PathBuf,
        /// Report type: paivakirja, paakirja, tuloslaskelma, tase, alv
        #[arg(
            long = "type",
            required_unless_present = "template",
            conflicts_with = "template"
        )]
        report_type: Option<String>,
        /// Template of a report of your own, by its name or ID (see `kirja report-template`)
        #[arg(long)]
        template: Option<String>,
        /// Output format: text, json, offline embedded Typst pdf, or csv (paivakirja and templates)
        #[arg(long, value_enum, default_value_t = ReportFormat::Text)]
        format: ReportFormat,
        /// Output file path (required for pdf, optional for text/json)
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Fiscal year ID (defaults to latest open fiscal year, or the latest one if none is open)
        #[arg(long)]
        fy: Option<String>,
        /// Inclusive period start date (YYYY-MM-DD)
        #[arg(long)]
        start: Option<NaiveDate>,
        /// Inclusive period end date (YYYY-MM-DD)
        #[arg(long)]
        end: Option<NaiveDate>,
        /// First day of a comparison period, in any fiscal year (defaults to the start of the year of
        /// --compare-end). Only with --template
        #[arg(long, requires = "template")]
        compare_start: Option<NaiveDate>,
        /// Last day of a comparison period (defaults to the end of the year of --compare-start). Only
        /// with --template
        #[arg(long, requires = "template")]
        compare_end: Option<NaiveDate>,
    },

    /// Manage templates of your own reports, which `kirja report --template` makes
    ReportTemplate {
        #[command(subcommand)]
        action: ReportTemplateCommands,
    },

    /// Export a complete fiscal-year audit package ZIP (5 PDFs, CSV/JSON data, integrity report, & SHA-256 receipts)
    ExportAudit {
        file: PathBuf,
        /// Output ZIP archive path
        #[arg(long, short)]
        output: PathBuf,
        /// Fiscal year ID (defaults to latest open fiscal year, or the latest one if none is open)
        #[arg(long)]
        fy: Option<String>,
    },
}

#[derive(Debug, Args)]
struct ImportCsvArgs {
    /// Target .kirja file path
    file: PathBuf,
    /// Source CSV bank statement file path
    #[arg(long)]
    input: PathBuf,
    /// Inspect detected delimiter, encoding, headers, and sample rows without importing
    #[arg(long)]
    inspect: bool,
    /// Column delimiter override (';', ',', or 'tab'; auto-detected when omitted)
    #[arg(long)]
    delimiter: Option<String>,
    /// Treat the first row as data instead of column headers
    #[arg(long)]
    no_header: bool,
    /// Date column (header name or 0-based index; auto-detected when omitted)
    #[arg(long)]
    date_col: Option<String>,
    /// Signed amount column (header name or 0-based index; positive=incoming, negative=outgoing)
    #[arg(long)]
    amount_col: Option<String>,
    /// Separate outgoing/debit amount column (header name or 0-based index)
    #[arg(long)]
    debit_col: Option<String>,
    /// Separate incoming/credit amount column (header name or 0-based index)
    #[arg(long)]
    credit_col: Option<String>,
    /// Direction column (header name or 0-based index, e.g. CRDT/DBIT or Pano/Otto)
    #[arg(long)]
    direction_col: Option<String>,
    /// Counterparty column (header name or 0-based index, e.g. Saaja/Maksaja)
    #[arg(long)]
    counterparty_col: Option<String>,
    /// Description / message column (header name or 0-based index, e.g. Viesti)
    #[arg(long)]
    desc_col: Option<String>,
    /// Transaction type column (header name or 0-based index, e.g. Selitys / Tapahtumalaji)
    #[arg(long)]
    type_col: Option<String>,
    /// Reference number column (header name or 0-based index, e.g. Viite)
    #[arg(long)]
    ref_col: Option<String>,
    /// Fiscal year ID (defaults to the fiscal year of each transaction)
    #[arg(long)]
    fy: Option<String>,
    /// Voucher series code (default: the ledger's single series, else PA)
    #[arg(long)]
    series: Option<String>,
    /// Bank account code in the chart of accounts
    #[arg(long, default_value = "1910")]
    bank_account: String,
    /// Default contra account for incoming (positive) transactions (Kredit)
    #[arg(long, default_value = "2990")]
    credit_account: String,
    /// Default contra account for outgoing (negative) transactions (Debet)
    #[arg(long, default_value = "2990")]
    debit_account: String,
    /// Purchase VAT receivable account code (ALV-saamiset)
    #[arg(long, default_value = "1763")]
    vat_debit_account: String,
    /// Sales VAT payable account code (ALV-velka)
    #[arg(long, default_value = "2939")]
    vat_credit_account: String,
    /// Default VAT percentage applied to transactions (e.g. 0, 10, 13.5, 25.5). A rate without a VAT code is refused
    #[arg(long, default_value = "0")]
    vat_rate: String,
    /// Mapping rule in `keyword=account_code` format (repeatable)
    #[arg(long = "rule")]
    rules: Vec<String>,
    /// Commit parsed vouchers to the ledger (omit for dry-run preview)
    #[arg(long)]
    commit: bool,
    /// With --commit, commit without asking even if the VAT looks wrong. Scripts are never asked: the
    /// warnings go to stderr and the command goes on
    #[arg(long, short)]
    yes: bool,
    #[command(flatten)]
    duplicates: DuplicateArgs,
}

/// What to do with bank transactions that may already be booked. Without either flag, nothing is
/// committed if there are any.
#[derive(Debug, Args)]
struct DuplicateArgs {
    /// With --commit, leave out transactions that may already be booked and commit the rest
    #[arg(long, conflicts_with = "force")]
    skip_duplicates: bool,
    /// With --commit, also commit transactions that may already be booked (books them again)
    #[arg(long)]
    force: bool,
}

impl DuplicateArgs {
    /// The choice holds only for `seen`, the ones found before the payments were matched. If one
    /// has been booked since, its match must go to another payment.
    fn choice(&self, seen: Vec<PossibleDuplicate>) -> DuplicateChoice {
        let action = if self.skip_duplicates {
            DuplicateAction::Skip
        } else if self.force {
            DuplicateAction::Book
        } else {
            DuplicateAction::Ask
        };
        DuplicateChoice {
            action,
            left_out: seen.iter().map(|d| d.index).collect(),
            seen,
        }
    }
}

#[derive(Debug, Subcommand)]
enum VoucherCommands {
    /// Commit a new balanced voucher
    Add {
        file: PathBuf,
        #[arg(long)]
        date: NaiveDate,
        /// Voucher series (default: the ledger's single series, else MU)
        #[arg(long)]
        series: Option<String>,
        #[arg(long)]
        desc: String,
        #[arg(long = "ref")]
        reference: Option<String>,
        /// Fiscal year ID (defaults to the fiscal year of --date)
        #[arg(long)]
        fy: Option<String>,
        /// Posting line in `ACCOUNT:D|C:AMOUNT[:VAT_CODE[:VAT_AMOUNT]]` format (repeatable)
        #[arg(long = "line", required = true)]
        lines: Vec<String>,
        /// Optional receipt files (PDF/JPEG/PNG) to store & attach
        #[arg(long = "receipt")]
        receipts: Vec<PathBuf>,
        /// Commit without asking even if the VAT looks wrong. Scripts are never asked: the warnings
        /// go to stderr and the command goes on
        #[arg(long, short)]
        yes: bool,
    },

    /// Create an explicit reversing voucher (korjaustosite) referencing an existing voucher
    Reverse {
        file: PathBuf,
        /// Voucher ID, its start as `voucher list` shows it, or the voucher number, e.g. MU-0004
        #[arg(long)]
        id: String,
        #[arg(long)]
        date: NaiveDate,
        /// Series for the correcting voucher (default: the ledger's single series, else KO)
        #[arg(long)]
        series: Option<String>,
        #[arg(long)]
        desc: Option<String>,
    },

    /// List committed vouchers
    List {
        file: PathBuf,
        /// Fiscal year ID (defaults to latest open fiscal year, or the latest one if none is open)
        #[arg(long)]
        fy: Option<String>,
    },

    /// Export a single committed voucher (*tosite*) as an offline Typst PDF
    Pdf {
        file: PathBuf,
        /// Voucher ID, its start as `voucher list` shows it, or the voucher number, e.g. MU-0004
        #[arg(long)]
        id: String,
        #[arg(long, short)]
        output: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum DraftCommands {
    /// Save a new mutable staging voucher draft (tositeluonnos)
    Add {
        file: PathBuf,
        #[arg(long)]
        date: NaiveDate,
        /// Voucher series (default: the ledger's single series, else MU)
        #[arg(long)]
        series: Option<String>,
        #[arg(long)]
        desc: String,
        #[arg(long = "ref")]
        reference: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long, default_value = "cli")]
        source: String,
        /// Fiscal year ID (defaults to the fiscal year of --date)
        #[arg(long)]
        fy: Option<String>,
        /// Posting line in `ACCOUNT:D|C:AMOUNT[:VAT_CODE[:VAT_AMOUNT]]` format (repeatable)
        #[arg(long = "line", required = true)]
        lines: Vec<String>,
        /// Optional receipt files (PDF/JPEG/PNG) to attach to the staging draft
        #[arg(long = "receipt")]
        receipts: Vec<PathBuf>,
    },

    /// Import receipt packages (.kuitti) from the phone as drafts. Only trips get posting lines
    ImportCapture {
        file: PathBuf,
        /// Receipt packages; ones already imported are skipped
        #[arg(required = true)]
        packages: Vec<PathBuf>,
    },

    /// List staging voucher drafts (defaults to pending drafts)
    List {
        file: PathBuf,
        #[arg(long)]
        fy: Option<String>,
        /// Include already-committed drafts
        #[arg(long)]
        all: bool,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show details and live validation status of a single staging draft
    Show {
        file: PathBuf,
        #[arg(long)]
        id: String,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Approve and atomically commit a pending staging draft (or all pending drafts) into the immutable ledger
    Commit {
        file: PathBuf,
        #[arg(long, required_unless_present = "all")]
        id: Option<String>,
        /// Commit all pending drafts in the selected fiscal year; if one is refused, none is committed
        #[arg(long, conflicts_with = "id")]
        all: bool,
        /// Fiscal year ID for --all. Required when several fiscal years are open
        #[arg(long)]
        fy: Option<String>,
        /// Commit without asking even if the VAT looks wrong. Scripts are never asked: the warnings
        /// go to stderr and the command goes on
        #[arg(long, short)]
        yes: bool,
    },

    /// Discard and delete a pending staging draft
    Delete {
        file: PathBuf,
        #[arg(long)]
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum AccountCommands {
    /// List accounts in the chart of accounts (tilikartta)
    List {
        file: PathBuf,
        /// Include structural headings
        #[arg(long)]
        all: bool,
    },

    /// Add a new account to the chart of accounts
    Add {
        file: PathBuf,
        /// Account code (e.g. "4020")
        #[arg(long)]
        code: String,
        /// Account name (e.g. "Hoitovastike - Asunto B")
        #[arg(long)]
        name: String,
        /// Account type: asset, liability, equity, revenue, or expense
        #[arg(long = "type")]
        account_type: String,
        /// Optional report group (defaults to standard group for the account type)
        #[arg(long)]
        group: Option<String>,
        /// Optional parent heading account code (e.g. "4000H")
        #[arg(long)]
        parent: Option<String>,
        /// Optional default VAT code (e.g. "VEROTON", "ALV255", "OSTO255")
        #[arg(long)]
        vat: Option<String>,
        /// Create as a non-postable structural heading
        #[arg(long)]
        heading: bool,
        /// Create as inactive
        #[arg(long)]
        inactive: bool,
    },

    /// Update an existing account in the chart of accounts
    Update {
        file: PathBuf,
        /// Existing account code to update
        #[arg(long)]
        code: String,
        /// New account name
        #[arg(long)]
        name: Option<String>,
        /// New account type (only allowed if the account has no committed vouchers)
        #[arg(long = "type")]
        account_type: Option<String>,
        /// New report group (only allowed if the account has no committed vouchers)
        #[arg(long)]
        group: Option<String>,
        /// New parent account code
        #[arg(long)]
        parent: Option<String>,
        /// Clear parent account code
        #[arg(long)]
        clear_parent: bool,
        /// New default VAT code
        #[arg(long)]
        vat: Option<String>,
        /// Clear default VAT code
        #[arg(long)]
        clear_vat: bool,
        /// Set structural heading flag (true/false; only allowed if unused)
        #[arg(long)]
        heading: Option<bool>,
        /// Set active flag (true/false)
        #[arg(long)]
        active: Option<bool>,
    },
}

#[derive(Debug, Subcommand)]
enum ReceiptCommands {
    /// Store a receipt (PDF/JPEG/PNG) in the SHA-256 vault and attach it to a voucher
    Attach {
        file: PathBuf,
        /// Voucher ID, its start as `voucher list` shows it, or the voucher number, e.g. MU-0004
        #[arg(long)]
        voucher: String,
        #[arg(long)]
        input: PathBuf,
    },
    /// List receipts attached to a voucher
    List {
        file: PathBuf,
        /// Voucher ID, its start as `voucher list` shows it, or the voucher number, e.g. MU-0004
        #[arg(long)]
        voucher: String,
    },
    /// Export a SHA-256 verified receipt from .kirja back to disk
    Export {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        output: PathBuf,
    },
}

#[derive(Debug, Args)]
struct OrgUpdateArgs {
    file: PathBuf,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    business_id: Option<String>,
    #[arg(long)]
    domicile: Option<String>,
    #[arg(long)]
    street: Option<String>,
    #[arg(long)]
    postal_code: Option<String>,
    #[arg(long)]
    city: Option<String>,
    #[arg(long)]
    iban: Option<String>,
    #[arg(long)]
    bic: Option<String>,
    /// Optional bank display name on the SEPA Credit Transfer slip (auto-detected from BIC/IBAN when omitted)
    #[arg(long)]
    bank_name: Option<String>,
    #[arg(long)]
    vat_id: Option<String>,
    #[arg(long)]
    vat_registered: Option<bool>,
    #[arg(long)]
    email: Option<String>,
    #[arg(long)]
    phone: Option<String>,
    #[arg(long)]
    payment_terms: Option<i64>,
    /// Late payment interest of new invoices in percent. Empty ("") = the invoice says that the
    /// interest follows the Interest Act; 0 = none is charged
    #[arg(long)]
    late_interest: Option<String>,
    #[arg(long)]
    invoice_footer: Option<String>,
    /// Seller Finnish e-invoice address (Verkkolaskuosoite / OVT-tunnus) for Finvoice 3.0
    #[arg(long)]
    einvoice_address: Option<String>,
    /// Seller e-invoice operator / intermediator code (Välittäjätunnus / BIC) for Finvoice 3.0
    #[arg(long)]
    einvoice_operator: Option<String>,
    /// Use one ledger-wide voucher series (e.g. `MU`) for all new vouchers instead of separate
    /// tositelajit. Existing vouchers are never renumbered.
    #[arg(long, value_name = "CODE", conflicts_with = "multi_series")]
    single_series: Option<String>,
    /// Return to multi-series mode (each voucher keeps the series chosen by its creator)
    #[arg(long)]
    multi_series: bool,
}

#[derive(Debug, Subcommand)]
enum OrgCommands {
    /// Display organization metadata and seller billing profile
    Show {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Update organization profile and seller billing details (address, IBAN, BIC, VAT ID)
    Update(Box<OrgUpdateArgs>),
}

#[derive(Debug, Args)]
struct ContactAddArgs {
    file: PathBuf,
    #[arg(long)]
    name: String,
    #[arg(long)]
    business_id: Option<String>,
    /// VAT number with its country code, e.g. SE556677889901. Only the format is checked, not VIES
    #[arg(long)]
    vat_id: Option<String>,
    #[arg(long)]
    street: Option<String>,
    #[arg(long)]
    postal_code: Option<String>,
    #[arg(long)]
    city: Option<String>,
    /// Country as an ISO code (e.g. SE) or a name, default Finland
    #[arg(long)]
    country: Option<String>,
    #[arg(long)]
    email: Option<String>,
    #[arg(long)]
    phone: Option<String>,
    #[arg(long)]
    reference_note: Option<String>,
    #[arg(long)]
    payment_terms: Option<i64>,
    /// Buyer e-invoice address (Verkkolaskuosoite / OVT-tunnus) for Finvoice 3.0
    #[arg(long)]
    einvoice_address: Option<String>,
    /// Buyer e-invoice operator / intermediator code (Välittäjätunnus / BIC) for Finvoice 3.0
    #[arg(long)]
    einvoice_operator: Option<String>,
}

#[derive(Debug, Args)]
struct ContactUpdateArgs {
    file: PathBuf,
    /// Saved contact ID to edit (e.g. cust-...)
    #[arg(long)]
    id: String,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    business_id: Option<String>,
    /// VAT number with its country code, e.g. SE556677889901. Only the format is checked, not VIES
    #[arg(long)]
    vat_id: Option<String>,
    #[arg(long)]
    street: Option<String>,
    #[arg(long)]
    postal_code: Option<String>,
    #[arg(long)]
    city: Option<String>,
    /// Country as an ISO code (e.g. SE) or a name
    #[arg(long)]
    country: Option<String>,
    #[arg(long)]
    email: Option<String>,
    #[arg(long)]
    phone: Option<String>,
    #[arg(long)]
    reference_note: Option<String>,
    #[arg(long)]
    payment_terms: Option<i64>,
    #[arg(long)]
    einvoice_address: Option<String>,
    #[arg(long)]
    einvoice_operator: Option<String>,
}

#[derive(Debug, Subcommand)]
enum ContactCommands {
    /// List saved customer contacts
    List {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Add a saved customer contact
    Add(Box<ContactAddArgs>),
    /// Edit an existing saved customer contact in place (unspecified fields are preserved)
    Update(Box<ContactUpdateArgs>),
    /// Delete a saved customer contact
    Delete {
        file: PathBuf,
        #[arg(long)]
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum ReportTemplateCommands {
    /// List saved report templates
    List { file: PathBuf },
    /// Save a template file in the ledger. Refused if there already is a template with its name
    Import {
        file: PathBuf,
        /// Template file (.json), exported from the app or another ledger or written by hand
        #[arg(long)]
        input: PathBuf,
    },
    /// Write a template to a file, for editing or another ledger
    Export {
        file: PathBuf,
        /// Name or ID of the template
        #[arg(long)]
        template: String,
        #[arg(long, short)]
        output: PathBuf,
    },
    /// Delete a saved report template
    Delete {
        file: PathBuf,
        /// Name or ID of the template
        #[arg(long)]
        template: String,
    },
}

#[derive(Debug, Args)]
struct InvoiceCreateArgs {
    file: PathBuf,
    /// Fiscal year ID (defaults to the fiscal year of the issue date)
    #[arg(long)]
    fy: Option<String>,
    /// Optional saved contact ID (populates buyer details automatically)
    #[arg(long)]
    contact: Option<String>,
    /// Buyer name (required unless --contact is given)
    #[arg(long)]
    buyer: Option<String>,
    #[arg(long)]
    buyer_id: Option<String>,
    /// Buyer VAT number with its country code, e.g. SE556677889901. Needed before finalizing sales
    /// of services or goods to businesses in other EU countries. Only the format is checked, not VIES
    #[arg(long)]
    buyer_vat_id: Option<String>,
    #[arg(long)]
    buyer_address: Option<String>,
    #[arg(long)]
    buyer_postal_code: Option<String>,
    #[arg(long)]
    buyer_city: Option<String>,
    /// Buyer country as an ISO code (e.g. SE) or a name
    #[arg(long)]
    buyer_country: Option<String>,
    #[arg(long)]
    buyer_email: Option<String>,
    /// Issue date (YYYY-MM-DD, defaults to today)
    #[arg(long)]
    date: Option<NaiveDate>,
    /// Due date (YYYY-MM-DD, defaults to date + payment terms)
    #[arg(long)]
    due: Option<NaiveDate>,
    /// Delivery or completion date (YYYY-MM-DD, defaults to the issue date)
    #[arg(long)]
    delivery_date: Option<NaiveDate>,
    /// Payment terms in days (defaults to organization default, e.g. 14)
    #[arg(long)]
    terms: Option<i64>,
    /// Late payment interest in percent (defaults to organization default). "statutory" = the
    /// invoice says that the interest follows the Interest Act; 0 = none is charged. Consumers
    /// can't be charged more than the statutory rate, and their invoice should state the rate
    #[arg(long)]
    late_interest: Option<String>,
    /// Reference format: finnish (default, v4 barcode) or rf (ISO 11649, v5 barcode)
    #[arg(long, default_value = "finnish")]
    ref_format: String,
    /// Invoice PDF & SEPA Credit Transfer slip language: fi (default), en, or sv
    #[arg(long, default_value = "fi")]
    language: String,
    /// Optional explicit reference number (auto-generated when omitted)
    #[arg(long = "ref")]
    reference: Option<String>,
    /// Optional explicit invoice number (sequential when omitted)
    #[arg(long)]
    number: Option<i64>,
    /// Receivable/bank account code (defaults to 1701 or 1910)
    #[arg(long)]
    receivable: Option<String>,
    #[arg(long)]
    our_ref: Option<String>,
    #[arg(long)]
    your_ref: Option<String>,
    #[arg(long)]
    notes: Option<String>,
    /// Invoice line item in `DESCRIPTION|QTY|UNIT|UNIT_PRICE_NET[|VAT_CODE[|ACCOUNT]]` format (repeatable).
    /// At 0 % a VAT registered seller has to give a code, such as ALV0, EU-PALV0, EU-TAV0, RAK0,
    /// ROMU0 or VEROTON
    #[arg(long = "line", required = true)]
    lines: Vec<String>,
}

#[derive(Debug, Subcommand)]
enum InvoiceCommands {
    /// List invoices (optionally filtered by fiscal year or status)
    List {
        file: PathBuf,
        /// Only invoices of this fiscal year (default: all years)
        #[arg(long)]
        fy: Option<String>,
        /// Filter by status: draft, issued, paid, credited
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show detailed invoice information including reference number & 54-digit virtual barcode
    Show {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Create a new mutable draft invoice (laskuluonnos)
    Create(Box<InvoiceCreateArgs>),
    /// Finalize a draft invoice (draft -> issued), render offline PDF with barcode, and optionally stage/commit MY voucher
    Finalize {
        file: PathBuf,
        #[arg(long)]
        id: String,
        /// Bookkeeping mode: stage (default), commit, or none (PDF only)
        #[arg(long, default_value = "stage")]
        booking: String,
        /// Date the sales voucher by the delivery date instead of the invoice date. Only if the
        /// delivery is in an earlier fiscal year and that year and its VAT period are open. Not for
        /// cash-basis VAT
        #[arg(long)]
        by_delivery_date: bool,
        /// Optional path to write the rendered offline Typst PDF
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Finalize without asking even if the VAT looks wrong. Scripts are never asked: the warnings
        /// go to stderr and the command goes on
        #[arg(long, short)]
        yes: bool,
    },
    /// Export an invoice or credit note as an offline Typst PDF with Finnish barcode & EPC SEPA QR code
    Pdf {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long, short)]
        output: PathBuf,
    },
    /// Export an invoice or credit note as an offline Finvoice 3.0 XML e-invoice file
    ///
    /// Needs the address, IBAN, e-invoice address and operator of the organization, and the
    /// e-invoice address and operator of the saved customer. Nothing is written if any is missing.
    Finvoice {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long, short)]
        output: PathBuf,
    },
    /// Mark an issued invoice as paid (without creating a payment voucher; see `pay` to also book PA voucher)
    MarkPaid {
        file: PathBuf,
        #[arg(long)]
        id: String,
        /// Payment date (YYYY-MM-DD, defaults to today)
        #[arg(long)]
        date: Option<NaiveDate>,
    },
    /// Record customer payment on an issued invoice and commit the balanced PA bank settlement voucher
    Pay {
        file: PathBuf,
        #[arg(long)]
        id: String,
        /// Payment date (YYYY-MM-DD, defaults to today)
        #[arg(long)]
        date: Option<NaiveDate>,
        /// Bank account code (defaults to 1910)
        #[arg(long)]
        bank_account: Option<String>,
        /// Only mark the invoice paid without creating a PA ledger voucher
        #[arg(long)]
        no_voucher: bool,
    },
    /// Show open accounts receivable (Myyntireskontra) with overdue aging buckets
    Receivables {
        file: PathBuf,
        /// Only invoices of this fiscal year (default: everything owed, from all years)
        #[arg(long)]
        fy: Option<String>,
        /// Reference date for overdue calculation (YYYY-MM-DD, defaults to today)
        #[arg(long)]
        as_of: Option<NaiveDate>,
        #[arg(long)]
        json: bool,
    },
    /// Create a draft credit note (hyvityslasku) reversing an issued or paid invoice
    Credit {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        date: Option<NaiveDate>,
        #[arg(long)]
        notes: Option<String>,
    },
    /// Delete a draft invoice (finalized invoices cannot be deleted)
    Delete {
        file: PathBuf,
        #[arg(long)]
        id: String,
    },
}

fn main() -> ExitCode {
    if run_pdf_page_helper() {
        return ExitCode::SUCCESS;
    }
    match run_cli(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:?}");
            ExitCode::FAILURE
        }
    }
}

fn import_tappio_year(
    store: &mut LedgerStore,
    import: TappioYearImport,
    force: bool,
) -> Result<(FiscalYear, Vec<Voucher>, Vec<StagedVoucher>)> {
    let repeated = if force {
        RepeatedTappioImport::Allow
    } else {
        RepeatedTappioImport::Refuse
    };
    match store.import_tappio_year(import, repeated)? {
        TappioImportOutcome::Imported {
            fiscal_year,
            vouchers,
            drafts,
        } => {
            warn_if_carried_forward(store, &vouchers);
            Ok((fiscal_year, vouchers, drafts))
        }
        TappioImportOutcome::Refused(earlier) => {
            let (name, count) = earlier
                .map(|e| (e.fiscal_year_name, e.count))
                .unwrap_or_default();
            bail!(
                "fiscal year '{name}' already has {count} voucher(s) or draft(s) that are from a Tappio import or may be its opening balances; importing the same file again would book them twice, and committed vouchers cannot be deleted. Nothing was imported. Use --force to import anyway"
            )
        }
    }
}

/// Fills in what `kirja init` was not given: the calendar year of the given dates, or of `today`.
fn first_fiscal_year(
    name: Option<String>,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    today: NaiveDate,
) -> Result<(String, NaiveDate, NaiveDate)> {
    let year = start.or(end).unwrap_or(today).year();
    let day = |month, day| {
        NaiveDate::from_ymd_opt(year, month, day)
            .with_context(|| format!("Invalid fiscal year {year}"))
    };
    let start = start.map_or_else(|| day(1, 1), Ok)?;
    let end = end.map_or_else(|| day(12, 31), Ok)?;
    let name = name.unwrap_or_else(|| format!("Tilikausi {year}"));
    Ok((name, start, end))
}

/// Name the invalid billing details that an earlier version saved.
fn warn_billing_issues(org: &kirja_core::Organization) {
    for issue in org.billing_issues() {
        eprintln!("Note: {issue}");
    }
}

fn run_cli(cli: Cli) -> Result<()> {
    match cli.command {
        Commands::Init {
            file,
            org,
            business_id,
            domicile,
            template,
            fy_name,
            fy_start,
            fy_end,
            multi_series,
        } => {
            let (fy_name, fy_start, fy_end) =
                first_fiscal_year(fy_name, fy_start, fy_end, Local::now().date_naive())?;
            let mut store = LedgerStore::create(
                &file,
                InitLedgerParams {
                    org_name: org,
                    business_id,
                    domicile,
                    template: template.into(),
                    fiscal_year_name: fy_name,
                    fiscal_year_start: fy_start,
                    fiscal_year_end: fy_end,
                },
            )?;
            if multi_series {
                store.update_organization(&OrganizationBillingUpdate {
                    single_series_code: Some(String::new()),
                    ..Default::default()
                })?;
            }
            let fy = &store.list_fiscal_years()?[0];
            let acc_count = store.list_accounts()?.len();
            println!(
                "Initialized '{}' ({} accounts, fiscal year '{}' [{}..={}])",
                file.display(),
                acc_count,
                printable(&fy.name),
                fy.start_date,
                fy.end_date
            );
        }

        Commands::ImportTlk {
            file,
            input,
            create,
            series,
            sort_by,
            single_series,
            preview,
            stage_invalid,
            force,
        } => {
            let bytes = read_bounded_file(&input, MAX_IMPORT_FILE_BYTES, "TLK file")?;
            let tlk = parse_tlk_bytes(&bytes)?;
            // A ledger configured for one series never splits opening balances into `TP`.
            // (`--create` ledgers are single-series by default.)
            let ledger_single_code: Option<String> = if create {
                Some("MU".to_string())
            } else {
                LedgerStore::open(&file)
                    .ok()
                    .and_then(|s| s.single_series_code().ok().flatten())
            };
            let series = series
                .or_else(|| ledger_single_code.clone())
                .unwrap_or_else(|| "MU".to_string());
            let options = TlkImportOptions {
                sort_order: sort_by.into(),
                separate_opening_series: !(single_series || ledger_single_code.is_some()),
            };

            if preview {
                let review = tlk.build_review_plan(&series, options);
                println!(
                    "Tappio .tlk preview '{}' ({}..={}): {} accounts, {} documents ({} ready, {} need attention, order: {})",
                    printable(&review.title),
                    review.start_date,
                    review.end_date,
                    review.accounts_count,
                    review.total_documents,
                    review.ready_count,
                    review.needs_attention_count,
                    review.sort_order.as_str()
                );
                for w in &review.warnings {
                    eprintln!("  warning: {}", printable(w));
                }
                for item in &review.items {
                    let tag = item.reference.as_deref().unwrap_or("AVAUS");
                    let status = match item.status {
                        TlkReviewStatus::Ready => "READY",
                        TlkReviewStatus::NeedsAttention => "CHECK",
                    };
                    let note = item
                        .issue
                        .as_deref()
                        .map(|s| format!(" — {}", printable(s)))
                        .unwrap_or_default();
                    println!(
                        "  [{status}] {series_code:<2} {tag:<9} {date} | D {debit:>10.2} / K {credit:>10.2} | {desc}{note}",
                        series_code = item.series_code,
                        date = item.entry_date,
                        debit = item.total_debit,
                        credit = item.total_credit,
                        desc = printable(&item.description)
                    );
                }
                return Ok(());
            }

            // A new ledger appears only if the import succeeds. It is declared before the store, so
            // the store is closed first.
            let (provisional, mut store) = if create && !ledger_file_exists(&file) {
                let (provisional, store) = LedgerStore::create_provisional(
                    &file,
                    InitLedgerParams {
                        org_name: tlk.title.clone(),
                        business_id: None,
                        domicile: None,
                        template: TemplateKind::Custom,
                        fiscal_year_name: tlk.title.clone(),
                        fiscal_year_start: tlk.start_date,
                        fiscal_year_end: tlk.end_date,
                    },
                )?;
                (Some(provisional), store)
            } else {
                (None, LedgerStore::open(&file)?)
            };

            let accounts = tlk.to_kirja_accounts();
            let accounts_count = accounts.len();
            let mut import = TappioYearImport {
                name: tlk.title.clone(),
                start_date: tlk.start_date,
                end_date: tlk.end_date,
                accounts,
                vouchers: Vec::new(),
                drafts: Vec::new(),
            };

            if stage_invalid {
                let review = tlk.build_review_plan(&series, options);
                for item in review.items {
                    let lines: Vec<VoucherLineDraft> = item
                        .lines
                        .into_iter()
                        .map(|l| VoucherLineDraft {
                            account_code: l.account_code,
                            side: l.side,
                            amount: l.amount,
                            description: l.description,
                            vat_code: None,
                            vat_rate: None,
                            vat_amount: None,
                        })
                        .collect();
                    match item.status {
                        TlkReviewStatus::Ready => {
                            import.vouchers.push(VoucherDraft {
                                fiscal_year_id: String::new(),
                                series_code: item.series_code,
                                entry_date: item.entry_date,
                                description: item.description,
                                reference: item.reference,
                                corrects_voucher_id: None,
                                lines,
                            });
                        }
                        TlkReviewStatus::NeedsAttention => {
                            let note = match (&item.reference, &item.issue) {
                                (Some(r), Some(iss)) => format!("Tappio {r}: {iss}"),
                                (None, Some(iss)) => format!("Tappio-tuonti: {iss}"),
                                _ => "Tappio-tuonti — tarkistettava luonnos".into(),
                            };
                            import.drafts.push(StagedVoucherInput {
                                fiscal_year_id: String::new(),
                                series_code: item.series_code,
                                entry_date: item.entry_date,
                                description: item.description,
                                reference: item.reference,
                                corrects_voucher_id: None,
                                source: Some("tappio-tlk".into()),
                                notes: Some(note),
                                lines,
                            });
                        }
                    }
                }
                let (fy, committed, staged) = import_tappio_year(&mut store, import, force)?;
                if let Some(provisional) = provisional {
                    provisional.publish(store)?;
                }
                let mut by_series: std::collections::BTreeMap<String, usize> =
                    std::collections::BTreeMap::new();
                for v in &committed {
                    *by_series.entry(v.series_code.clone()).or_insert(0) += 1;
                }
                let series_summary: Vec<String> =
                    by_series.iter().map(|(s, n)| format!("{s}: {n}")).collect();
                println!(
                    "Imported Tappio .tlk '{}' -> '{}' ({} accounts upserted, {} committed [{}], {} staged to drafts, 0 skipped, order: {}) into fiscal year '{}'",
                    input.display(),
                    file.display(),
                    accounts_count,
                    committed.len(),
                    series_summary.join(", "),
                    staged.len(),
                    review.sort_order.as_str(),
                    printable(&fy.name)
                );
                for w in &review.warnings {
                    eprintln!("  warning: {}", printable(w));
                }
                return Ok(());
            }

            let plan = tlk.plan_voucher_drafts("", &series, options);
            import.vouchers = plan.drafts;
            let (fy, committed, _) = import_tappio_year(&mut store, import, force)?;
            if let Some(provisional) = provisional {
                provisional.publish(store)?;
            }

            let mut by_series: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for v in &committed {
                *by_series.entry(v.series_code.clone()).or_insert(0) += 1;
            }
            let series_summary: Vec<String> =
                by_series.iter().map(|(s, n)| format!("{s}: {n}")).collect();

            println!(
                "Imported Tappio .tlk '{}' -> '{}' ({} accounts upserted, {}/{} documents committed [{}], {} skipped, order: {}) into fiscal year '{}'",
                input.display(),
                file.display(),
                accounts_count,
                committed.len(),
                plan.total_documents,
                series_summary.join(", "),
                plan.skipped.len(),
                plan.sort_order.as_str(),
                printable(&fy.name)
            );
            for w in &plan.warnings {
                eprintln!("  warning: {}", printable(w));
            }
            if !plan.skipped.is_empty() {
                eprintln!("Skipped {} Tappio document(s):", plan.skipped.len());
                for s in &plan.skipped {
                    eprintln!(
                        "  - TLK-{} ({}) \"{}\" [{} lines, {} non-zero]: {}",
                        s.original_number,
                        s.date,
                        printable(&s.description),
                        s.line_count,
                        s.nonzero_line_count,
                        printable(&s.reason)
                    );
                }
            }
        }

        Commands::ImportCamt {
            file,
            input,
            fy,
            bank_account,
            default_contra,
            series,
            rules,
            commit,
            duplicates,
        } => {
            let raw = read_bounded_file(&input, MAX_IMPORT_FILE_BYTES, "CAMT.053 file")?;
            let xml = String::from_utf8(raw).with_context(|| {
                format!("CAMT.053 file '{}' is not valid UTF-8", input.display())
            })?;
            let stmt = parse_camt053(&xml)?;
            let mut store = LedgerStore::open(&file)?;
            let fy = known_fy(&store, fy.as_deref())?;
            let series = match series {
                Some(s) => s,
                None => store.default_series("PA")?,
            };

            let parsed_rules: Vec<CamtMappingRule> = rules
                .iter()
                .map(|r| {
                    let (kw, acc) = r
                        .split_once('=')
                        .ok_or_else(|| anyhow!("invalid rule '{r}', expected keyword=account"))?;
                    Ok(CamtMappingRule {
                        keyword: kw.trim().to_string(),
                        contra_account: acc.trim().to_string(),
                    })
                })
                .collect::<Result<_>>()?;

            let mut events = stmt.to_staging_events(&bank_account, &default_contra, &parsed_rules);
            let matches = match_statement(&store, &mut events, &bank_account)?;
            let vouchers = statement_vouchers(&store, &mut events, fy, &series, &bank_account)?;

            println!(
                "CAMT.053 Statement {} | IBAN: {} | {} booked entries -> {} vouchers ({} open invoice matches, {} payroll matches, {} possibly already booked)",
                printable(stmt.statement_id.as_deref().unwrap_or("-")),
                printable(stmt.account_iban.as_deref().unwrap_or("-")),
                stmt.entries.len(),
                events.len(),
                matches.invoices,
                matches.payroll,
                matches.duplicates.len()
            );

            for skipped in stmt.skipped_entries() {
                println!(
                    "  Skipped entry #{}{}: {}",
                    skipped.index + 1,
                    skipped
                        .entry_reference
                        .as_deref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default(),
                    printable(&skipped.reason)
                );
            }

            if commit {
                let entry = |ev: &CsvStagingEvent| {
                    format!("statement entry {} ({})", ev.row_number, ev.entry_date)
                };
                commit_statement(
                    &mut store,
                    vouchers,
                    &events,
                    duplicates.choice(matches.duplicates),
                    entry,
                )?;
            } else {
                for (ev, voucher) in events.iter().zip(&vouchers) {
                    let sum = format_fi_eur(ev.gross_amount);
                    let blocked_tag = blocked_tag(ev);
                    let Some(StatementVoucher { draft: d, .. }) = voucher else {
                        println!(
                            "  [DRY-RUN] {} | {} | {sum} €{blocked_tag}",
                            ev.entry_date,
                            printable(&ev.description)
                        );
                        continue;
                    };
                    let match_tag = match ev.invoice_match.as_ref() {
                        Some(m) if m.confidence == MatchConfidence::Exact => {
                            format!(
                                " [MATCH Lasku #{} ({})]",
                                m.invoice_number,
                                printable(&m.buyer_name)
                            )
                        }
                        Some(m) => format!(
                            " [REF MATCH Lasku #{} AMOUNT DIFF {} €]",
                            m.invoice_number,
                            format_fi_eur(m.amount_difference)
                        ),
                        None => ev
                            .matched_payroll
                            .as_ref()
                            .map(|m| format!(" [{}]", m.note()))
                            .unwrap_or_default(),
                    };
                    let duplicate_tag = duplicate_tag(ev.possible_duplicate.as_ref());
                    println!(
                        "  [DRY-RUN] {} | {} | {sum} € | D:{} / C:{}{}{duplicate_tag}{blocked_tag}",
                        d.entry_date,
                        printable(&d.description),
                        d.lines
                            .first()
                            .map(|l| l.account_code.as_str())
                            .unwrap_or("-"),
                        d.lines
                            .iter()
                            .find(|l| l.side == Side::Credit)
                            .map(|l| l.account_code.as_str())
                            .unwrap_or("-"),
                        match_tag
                    );
                }
                print_next_step(&events, &file);
            }
        }

        Commands::ImportCsv(args) => {
            let ImportCsvArgs {
                file,
                input,
                inspect,
                delimiter,
                no_header,
                date_col,
                amount_col,
                debit_col,
                credit_col,
                direction_col,
                counterparty_col,
                desc_col,
                type_col,
                ref_col,
                fy,
                series,
                bank_account,
                credit_account,
                debit_account,
                vat_debit_account,
                vat_credit_account,
                vat_rate,
                rules,
                commit,
                yes,
                duplicates,
            } = *args;
            let bytes = read_bounded_file(&input, MAX_IMPORT_FILE_BYTES, "CSV file")?;
            let delim_override = delimiter.as_deref().map(parse_delimiter_spec).transpose()?;
            let has_header = !no_header;
            let info = inspect_csv_bytes(&bytes, delim_override, has_header)?;

            if inspect {
                let delim_label = match info.delimiter {
                    '\t' => "TAB (\\t)".to_string(),
                    c => format!("'{c}'"),
                };
                println!(
                    "CSV Inspection: '{}' | encoding={} | delimiter={} | rows={}",
                    input.display(),
                    info.encoding,
                    delim_label,
                    info.total_rows
                );
                println!("Headers:");
                for (i, h) in info.headers.iter().enumerate() {
                    let sample = info
                        .sample_rows
                        .first()
                        .and_then(|r| r.get(i))
                        .map(|s| s.trim())
                        .unwrap_or("");
                    println!("  [{i}] {h:<28} (sample: {sample})");
                }
                println!(
                    "Suggested mapping: {}",
                    csv_mapping_flags(&info.suggested_mapping)
                );
                return Ok(());
            }

            let mut mapping = info.suggested_mapping.clone();
            if let Some(ref s) = date_col {
                mapping.date_column = resolve_column_spec(&info.headers, s)?;
            }
            if let Some(ref s) = amount_col {
                mapping.amount_column = Some(resolve_column_spec(&info.headers, s)?);
                mapping.debit_column = None;
                mapping.credit_column = None;
            }
            if debit_col.is_some() || credit_col.is_some() {
                if amount_col.is_none() {
                    mapping.amount_column = None;
                }
                if let Some(ref s) = debit_col {
                    mapping.debit_column = Some(resolve_column_spec(&info.headers, s)?);
                }
                if let Some(ref s) = credit_col {
                    mapping.credit_column = Some(resolve_column_spec(&info.headers, s)?);
                }
            }
            if let Some(ref s) = direction_col {
                mapping.direction_column = Some(resolve_column_spec(&info.headers, s)?);
            }
            if let Some(ref s) = counterparty_col {
                mapping.counterparty_column = Some(resolve_column_spec(&info.headers, s)?);
            }
            if let Some(ref s) = desc_col {
                mapping.description_column = Some(resolve_column_spec(&info.headers, s)?);
            }
            if let Some(ref s) = type_col {
                mapping.transaction_type_column = Some(resolve_column_spec(&info.headers, s)?);
            }
            if let Some(ref s) = ref_col {
                mapping.reference_column = Some(resolve_column_spec(&info.headers, s)?);
            }

            let default_vat_rate = parse_eur(&vat_rate)
                .with_context(|| format!("invalid --vat-rate '{vat_rate}'"))?
                .normalize();
            let parsed_rules: Vec<CamtMappingRule> = rules
                .iter()
                .map(|r| {
                    let (kw, acc) = r
                        .split_once('=')
                        .ok_or_else(|| anyhow!("invalid rule '{r}', expected keyword=account"))?;
                    Ok(CamtMappingRule {
                        keyword: kw.trim().to_string(),
                        contra_account: acc.trim().to_string(),
                    })
                })
                .collect::<Result<_>>()?;

            let stmt = parse_csv_statement_bytes(&bytes, &mapping)?;
            let defaults = CsvImportDefaults {
                bank_account: bank_account.clone(),
                credit_account,
                debit_account,
                vat_debit_account,
                vat_credit_account,
                default_vat_rate,
                rules: parsed_rules,
            };
            let mut events = stmt.to_staging_events(&defaults);

            let mut store = LedgerStore::open(&file)?;
            let fy = known_fy(&store, fy.as_deref())?;
            let series = match series {
                Some(s) => s,
                None => store.default_series("PA")?,
            };
            let vat_codes = store.list_vat_codes()?;
            check_csv_vat_rates(&events, &vat_codes)?;
            let matches = match_statement(&store, &mut events, &bank_account)?;
            let vouchers = statement_vouchers(&store, &mut events, fy, &series, &bank_account)?;

            println!(
                "CSV Statement '{}' ({}, delim='{}') | {} parsed entries ({} skipped) -> {} vouchers ({} open invoice matches, {} payroll matches, {} possibly already booked)",
                input.display(),
                stmt.encoding,
                if stmt.delimiter == '\t' {
                    "\\t".to_string()
                } else {
                    stmt.delimiter.to_string()
                },
                stmt.entries.len(),
                stmt.skipped_rows.len(),
                vouchers.len(),
                matches.invoices,
                matches.payroll,
                matches.duplicates.len()
            );

            for sk in &stmt.skipped_rows {
                println!(
                    "  [SKIPPED row {}] {} ({})",
                    sk.row_number,
                    printable(&sk.reason),
                    printable(&sk.raw_preview)
                );
            }

            let vat_warnings = store.statement_vat_warnings(
                events.iter().zip(&vouchers).filter_map(|(ev, v)| {
                    let draft = v.as_ref()?.draft.clone();
                    Some((ev.row_number, draft, ev.matched_invoice_id.clone()))
                }),
            )?;
            if commit {
                let choice = duplicates.choice(matches.duplicates);
                let entry = |ev: &CsvStagingEvent| format!("CSV row {}", ev.row_number);
                // Before the question about VAT
                check_not_blocked(&vouchers, &events, choice.action, entry)?;
                confirm_vat_warnings(&vat_warnings, yes, COMMIT_ANYWAY)?;
                commit_statement(&mut store, vouchers, &events, choice, entry)?;
            } else {
                for (ev, voucher) in events.iter().zip(&vouchers) {
                    let match_tag = ev
                        .match_note
                        .as_deref()
                        .map(|n| format!(" [{n}]"))
                        .unwrap_or_default();
                    let duplicate_tag = duplicate_tag(ev.possible_duplicate.as_ref());
                    let blocked_tag = blocked_tag(ev);
                    let start = format!(
                        "  [DRY-RUN] {} | {} | {} €",
                        ev.entry_date,
                        printable(&ev.description),
                        format_fi_eur(ev.gross_amount)
                    );
                    if ev.needs_invoice_lines {
                        let lines = voucher.as_ref().map_or(&[][..], |v| &v.draft.lines);
                        println!(
                            "{start} | {} vientiä{match_tag}{duplicate_tag}{blocked_tag}",
                            lines.len()
                        );
                        for l in lines {
                            println!("      {}", describe_line(l));
                        }
                        continue;
                    }
                    println!(
                        "{start} | ALV {}% | Lähde(C):{} -> Kohde(D):{}{}{}{duplicate_tag}{blocked_tag}",
                        ev.vat_rate,
                        ev.source_account,
                        ev.target_account,
                        ev.vat_account
                            .as_deref()
                            .map(|a| format!(" (ALV-tili:{a})"))
                            .unwrap_or_default(),
                        match_tag
                    );
                }
                print_vat_warnings(&vat_warnings);
                print_next_step(&events, &file);
            }
        }

        Commands::Voucher { action } => match action {
            VoucherCommands::Add {
                file,
                date,
                series,
                desc,
                reference,
                fy,
                lines,
                receipts,
                yes,
            } => {
                let mut store = LedgerStore::open(&file)?;
                let fy_id = store.fiscal_year_for_entry(date, known_fy(&store, fy.as_deref())?)?;
                let vat_codes: std::collections::HashMap<_, _> = store
                    .list_vat_codes()?
                    .into_iter()
                    .map(|v| (v.code.clone(), v))
                    .collect();

                let mut parsed_lines = Vec::with_capacity(lines.len());
                for raw in &lines {
                    parsed_lines.push(parse_line_spec(raw, &vat_codes)?);
                }

                if receipts.len() > MAX_RECEIPTS_PER_COMMAND {
                    bail!(
                        "too many receipts ({}); maximum allowed per command is {MAX_RECEIPTS_PER_COMMAND}",
                        receipts.len()
                    );
                }
                let mut total_receipt_bytes = 0usize;
                let mut prepared_receipts = Vec::with_capacity(receipts.len());
                for rpath in &receipts {
                    let item = read_receipt_for_cli(rpath)?;
                    total_receipt_bytes = total_receipt_bytes.saturating_add(item.2.len());
                    if total_receipt_bytes > MAX_TOTAL_RECEIPT_BYTES_PER_COMMAND {
                        bail!(
                            "receipts exceed the combined size limit ({MAX_TOTAL_RECEIPT_BYTES_PER_COMMAND} bytes)"
                        );
                    }
                    prepared_receipts.push(item);
                }

                let series = match series {
                    Some(s) => s,
                    None => store.default_series("MU")?,
                };
                let draft = VoucherDraft {
                    fiscal_year_id: fy_id,
                    series_code: series,
                    entry_date: date,
                    description: desc,
                    reference,
                    corrects_voucher_id: None,
                    lines: parsed_lines,
                };
                let vat_warnings = store.vat_warnings(&draft, None)?;
                if !vat_warnings.is_empty() {
                    // Don't ask about a voucher that is refused anyway.
                    store.validate_voucher_draft(&draft)?;
                    confirm_vat_warnings(&vat_warnings, yes, COMMIT_ANYWAY)?;
                }
                let (v, _) = store.commit_voucher_with_receipts(draft, &prepared_receipts)?;

                println!(
                    "Committed voucher {} (id={}) on {} — {} €",
                    v.display_number(),
                    v.id,
                    v.entry_date,
                    format_fi_eur(v.total_debit())
                );
                warn_if_carried_forward(&store, &[v]);
            }

            VoucherCommands::Reverse {
                file,
                id,
                date,
                series,
                desc,
            } => {
                let mut store = LedgerStore::open(&file)?;
                let id = store.find_voucher_id(&id)?;
                let (rev, invoices) =
                    store.reverse_voucher_with_changes(&id, date, series.as_deref(), desc)?;
                println!(
                    "Committed correcting voucher {} (id={}) reversing {} on {}",
                    rev.display_number(),
                    rev.id,
                    id,
                    rev.entry_date
                );
                print_invoice_changes(&invoices);
                warn_if_carried_forward(&store, &[rev]);
            }

            VoucherCommands::List { file, fy } => {
                let store = LedgerStore::open(&file)?;
                let fy_id = resolve_fy_id(&store, fy.as_deref())?;
                let vouchers = store.list_vouchers(&fy_id, None, None)?;
                println!(
                    "{:<10} {:<10} {:<14} {:<38} {:>12}",
                    "Tosite", "Pvm", "ID", "Selite", "Summa €"
                );
                for v in vouchers {
                    let short_id: String = v.id.chars().take(12).collect();
                    println!(
                        "{:<10} {:<10} {:<14} {:<38} {:>12}",
                        v.display_number(),
                        v.entry_date,
                        short_id,
                        printable(&v.description),
                        format_fi_eur(v.total_debit())
                    );
                }
            }

            VoucherCommands::Pdf { file, id, output } => {
                let store = LedgerStore::open(&file)?;
                let id = store.find_voucher_id(&id)?;
                let pdf = generate_voucher_pdf(&store, &id)?;
                write_export_file(&file, &output, &pdf, false)?;
                println!(
                    "Wrote single-voucher PDF ({} bytes) for {} to '{}'",
                    pdf.len(),
                    id,
                    output.display()
                );
            }
        },

        Commands::Accounts { file, all } => {
            print_accounts_table(&file, all)?;
        }

        Commands::Account { action } => match action {
            AccountCommands::List { file, all } => {
                print_accounts_table(&file, all)?;
            }
            AccountCommands::Add {
                file,
                code,
                name,
                account_type,
                group,
                parent,
                vat,
                heading,
                inactive,
            } => {
                let store = LedgerStore::open(&file)?;
                let parsed_type = AccountType::parse(&account_type).ok_or_else(|| {
                    anyhow!(
                        "invalid account type '{account_type}'; expected asset, liability, equity, revenue, or expense"
                    )
                })?;
                let parsed_group = match group {
                    Some(g) => ReportGroup::parse(&g).ok_or_else(|| {
                        anyhow!(
                            "invalid report group '{g}'; valid groups for {} are: {}",
                            parsed_type.as_str(),
                            ReportGroup::allowed_for_account_type(parsed_type)
                                .iter()
                                .map(ReportGroup::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?,
                    None => ReportGroup::default_for(parsed_type),
                };
                let created = store.create_account(&Account {
                    code,
                    name,
                    account_type: parsed_type,
                    parent_code: parent,
                    is_heading: heading,
                    default_vat_code: vat,
                    report_group: parsed_group,
                    is_active: !inactive,
                })?;
                println!(
                    "Created account {} — {} ({}, group={}, vat={})",
                    created.code,
                    printable(&created.name),
                    if created.is_heading {
                        "HEADING"
                    } else {
                        created.account_type.as_str()
                    },
                    created.report_group.as_str(),
                    created.default_vat_code.as_deref().unwrap_or("none")
                );
            }
            AccountCommands::Update {
                file,
                code,
                name,
                account_type,
                group,
                parent,
                clear_parent,
                vat,
                clear_vat,
                heading,
                active,
            } => {
                let store = LedgerStore::open(&file)?;
                let existing = store
                    .get_account(code.trim())?
                    .ok_or_else(|| kirja_core::DomainError::UnknownAccount(code.clone()))?;
                let next_type = match account_type {
                    Some(t) => AccountType::parse(&t).ok_or_else(|| {
                        anyhow!(
                            "invalid account type '{t}'; expected asset, liability, equity, revenue, or expense"
                        )
                    })?,
                    None => existing.account_type,
                };
                let next_group = match group {
                    Some(g) => ReportGroup::parse(&g)
                        .ok_or_else(|| anyhow!("invalid report group '{g}'"))?,
                    None => {
                        if next_type != existing.account_type
                            && !existing.report_group.is_compatible_with(next_type)
                        {
                            ReportGroup::default_for(next_type)
                        } else {
                            existing.report_group
                        }
                    }
                };
                let next_parent = if clear_parent {
                    None
                } else {
                    parent.or(existing.parent_code)
                };
                let next_vat = if clear_vat {
                    None
                } else {
                    vat.or(existing.default_vat_code)
                };
                let updated = store.update_account(&Account {
                    code: existing.code,
                    name: name.unwrap_or(existing.name),
                    account_type: next_type,
                    parent_code: next_parent,
                    is_heading: heading.unwrap_or(existing.is_heading),
                    default_vat_code: next_vat,
                    report_group: next_group,
                    is_active: active.unwrap_or(existing.is_active),
                })?;
                println!(
                    "Updated account {} — {} ({}, group={}, active={})",
                    updated.code,
                    printable(&updated.name),
                    if updated.is_heading {
                        "HEADING"
                    } else {
                        updated.account_type.as_str()
                    },
                    updated.report_group.as_str(),
                    updated.is_active
                );
            }
        },

        Commands::Receipt { action } => match action {
            ReceiptCommands::Attach {
                file,
                voucher,
                input,
            } => {
                let mut store = LedgerStore::open(&file)?;
                let voucher = store.find_voucher_id(&voucher)?;
                let meta = attach_receipt_file(&mut store, &voucher, &input)?;
                println!(
                    "Attached receipt '{}' (id={}, sha256={}, {} bytes) to voucher {}",
                    printable(&meta.filename),
                    meta.id,
                    meta.sha256_hex,
                    meta.byte_size,
                    voucher
                );
            }
            ReceiptCommands::List { file, voucher } => {
                let store = LedgerStore::open(&file)?;
                let voucher = store.find_voucher_id(&voucher)?;
                for r in store.list_voucher_receipts(&voucher)? {
                    println!(
                        "{} | {} ({}, {} bytes) | sha256:{}",
                        r.id,
                        printable(&r.filename),
                        r.mime_type,
                        r.byte_size,
                        r.sha256_hex
                    );
                }
            }
            ReceiptCommands::Export { file, id, output } => {
                let store = LedgerStore::open(&file)?;
                let receipt = store.get_receipt(&id)?;
                write_export_file(&file, &output, &receipt.content, true)?;
                println!(
                    "Exported receipt '{}' ({}, {} bytes, sha256:{}) to {}",
                    printable(&receipt.meta.filename),
                    receipt.meta.mime_type,
                    receipt.content.len(),
                    receipt.meta.sha256_hex,
                    output.display()
                );
            }
        },

        Commands::NewPeriod {
            file,
            name,
            start,
            end,
            from_fy,
            retained_earnings,
            no_carry_forward,
        } => {
            let mut store = LedgerStore::open(&file)?;
            known_fy(&store, from_fy.as_deref())?;
            let carry_from = if no_carry_forward {
                None
            } else if from_fy.is_some() {
                from_fy
            } else {
                store.fiscal_year_before(start)?.map(|f| f.id)
            };

            let opened = store
                .open_new_fiscal_year(OpenNewFiscalYearParams {
                    name,
                    start_date: start,
                    end_date: end,
                    carry_forward_from_fy_id: carry_from,
                    retained_earnings_account: match retained_earnings {
                        Some(code) => RetainedEarningsAccount::Chosen {
                            code,
                            seen_name: None,
                        },
                        None => RetainedEarningsAccount::Automatic,
                    },
                })
                .map_err(|e| match e {
                    StorageError::NoRetainedEarningsAccount => {
                        anyhow::anyhow!("{e} with --retained-earnings <CODE>")
                    }
                    e => e.into(),
                })?;

            if let Some(ref ov) = opened.opening_voucher {
                println!(
                    "Started new fiscal year '{}' (id={}, {}..={}) with opening voucher {} ({} €).",
                    printable(&opened.fiscal_year.name),
                    opened.fiscal_year.id,
                    opened.fiscal_year.start_date,
                    opened.fiscal_year.end_date,
                    ov.display_number(),
                    format_fi_eur(ov.total_debit())
                );
            } else {
                println!(
                    "Started new fiscal year '{}' (id={}, {}..={}) with no opening balances.",
                    printable(&opened.fiscal_year.name),
                    opened.fiscal_year.id,
                    opened.fiscal_year.start_date,
                    opened.fiscal_year.end_date
                );
            }
            if let Some(acc) = &opened.retained_earnings_account {
                println!(
                    "Booked the previous year's result to account {} {}.",
                    acc.code,
                    printable(&acc.name)
                );
            }
        }

        Commands::LockPeriod { file, fy } => {
            let store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id_for_good(&store, fy.as_deref())?;
            let locked = store.lock_fiscal_year(&fy_id)?;
            println!(
                "Locked fiscal year '{}' ({}) at {}",
                printable(&locked.name),
                locked.id,
                locked
                    .locked_at
                    .map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true))
                    .unwrap_or_default()
            );
        }

        Commands::LockVat {
            file,
            fy,
            start,
            end,
        } => {
            let store = LedgerStore::open(&file)?;
            let fy_id = store.fiscal_year_for_entry(start, known_fy(&store, fy.as_deref())?)?;
            let lock = lock_vat_period(&store, &fy_id, start, end, None)?;
            println!(
                "Locked VAT period {}..={} (id={}), net VAT payable: {} €",
                lock.start_date,
                lock.end_date,
                lock.id,
                format_fi_eur(lock.net_vat_payable.unwrap_or_default())
            );
        }

        Commands::Check { file, json } => {
            let store = LedgerStore::open_for_check(&file)?;
            let report = store.verify_integrity()?;
            // Damaged data is the integrity check's to report.
            let differences = store.opening_differences().unwrap_or_default();
            if json {
                let mut value = serde_json::to_value(&report)?;
                value["opening_differences"] = serde_json::to_value(&differences)?;
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if report.ok {
                println!(
                    "OK: '{}' passed all Kirjanpitolaki integrity checks ({} vouchers, {} receipts, {} triggers verified).",
                    file.display(),
                    report.vouchers_checked,
                    report.receipts_checked,
                    report.triggers_verified
                );
            } else {
                eprintln!("INTEGRITY CHECK FAILED for '{}':", file.display());
                for issue in &report.issues {
                    eprintln!("  [{}] {}", issue.check, printable(&issue.message));
                }
            }
            if !json {
                for w in &report.warnings {
                    println!("NOTE: {}", printable(&w.message));
                }
                for d in &differences {
                    print_opening_difference(d);
                }
            }
            if !report.ok {
                bail!(
                    "integrity verification failed with {} issue(s)",
                    report.issues.len()
                );
            }
        }

        Commands::Report {
            file,
            report_type,
            template,
            format,
            output,
            fy,
            start,
            end,
            compare_start,
            compare_end,
        } => {
            if let Some(template) = template {
                let store = LedgerStore::open(&file)?;
                let period = OwnReportPeriod {
                    fiscal_year_id: &resolve_fy_id(&store, fy.as_deref())?,
                    start,
                    end,
                    compare_start,
                    compare_end,
                };
                return write_own_report(&file, &store, &template, period, format, output);
            }
            let report_type = report_type.unwrap_or_default();
            let kind = ReportKind::parse(&report_type).ok_or_else(|| {
                anyhow!(
                    "unknown report type '{report_type}'; expected paivakirja, paakirja, tuloslaskelma, tase, or alv"
                )
            })?;
            let store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id(&store, fy.as_deref())?;

            match format {
                ReportFormat::Pdf => {
                    let out_path = output.ok_or_else(|| {
                        anyhow!("--output <FILE.pdf> is required when --format pdf is used")
                    })?;
                    let pdf_bytes = generate_report_pdf(&store, &fy_id, kind, start, end)?;
                    write_export_file(&file, &out_path, &pdf_bytes, false)?;
                    println!(
                        "Wrote {} PDF ({} bytes) to '{}'",
                        kind.fi_title(),
                        pdf_bytes.len(),
                        out_path.display()
                    );
                }
                ReportFormat::Text => {
                    let txt = generate_report_text(&store, &fy_id, kind, start, end)?;
                    if let Some(out_path) = output {
                        write_export_file(&file, &out_path, txt.as_bytes(), false)?;
                        println!(
                            "Wrote {} report to '{}'",
                            kind.fi_title(),
                            out_path.display()
                        );
                    } else {
                        print_report(&txt)?;
                    }
                }
                ReportFormat::Json => {
                    let js = generate_report_json(&store, &fy_id, kind, start, end)?;
                    if let Some(out_path) = output {
                        write_export_file(&file, &out_path, js.as_bytes(), false)?;
                        println!("Wrote {} JSON to '{}'", kind.fi_title(), out_path.display());
                    } else {
                        println!("{js}");
                    }
                }
                ReportFormat::Csv => {
                    if kind != ReportKind::Paivakirja {
                        bail!("--format csv is supported for --type paivakirja");
                    }
                    let csv = generate_vouchers_csv(&store, &fy_id, start, end)?;
                    if let Some(out_path) = output {
                        write_export_file(&file, &out_path, csv.as_bytes(), false)?;
                        println!("Wrote {} CSV to '{}'", kind.fi_title(), out_path.display());
                    } else {
                        print_report(&csv)?;
                    }
                }
            }
        }

        Commands::ReportTemplate { action } => match action {
            ReportTemplateCommands::List { file } => {
                let templates = LedgerStore::open(&file)?.list_report_templates()?;
                if templates.is_empty() {
                    println!("No saved report templates.");
                }
                for t in templates {
                    println!("{}  {}", t.id, printable(&t.name));
                }
            }
            ReportTemplateCommands::Import { file, input } => {
                let bytes = read_bounded_file(&input, MAX_TEMPLATE_BYTES, "template file")?;
                let template = parse_report_template(&bytes)?;
                let saved = LedgerStore::open(&file)?.save_report_template(None, &template)?;
                println!(
                    "Saved report template '{}' (id={}).",
                    printable(&saved.name),
                    saved.id
                );
            }
            ReportTemplateCommands::Export {
                file,
                template,
                output,
            } => {
                let (_, template) = LedgerStore::open(&file)?.get_report_template(&template)?;
                let json = report_template_json(&template)?;
                write_export_file(&file, &output, json.as_bytes(), false)?;
                let name = &template.template().name;
                println!(
                    "Wrote report template '{}' to '{}'",
                    printable(name),
                    output.display()
                );
            }
            ReportTemplateCommands::Delete { file, template } => {
                let store = LedgerStore::open(&file)?;
                // Found from the list, so that a damaged template can be deleted too
                let templates = store.list_report_templates()?;
                let found = templates
                    .iter()
                    .find(|t| t.id == template)
                    .or_else(|| templates.iter().find(|t| t.name == template));
                store.delete_report_template(found.map_or(&template, |t| &t.id))?;
                println!("Deleted report template '{template}'.");
            }
        },

        Commands::ExportAudit { file, output, fy } => {
            let store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id(&store, fy.as_deref())?;
            let (zip_bytes, summary) = generate_audit_package_zip(&store, &fy_id)?;
            write_export_file(&file, &output, &zip_bytes, true)?;
            println!(
                "Wrote audit package '{}' ({} bytes: {} reports, {} vouchers, {} receipts, integrity={}) to '{}'",
                summary.fiscal_year_name,
                summary.byte_size,
                summary.report_count,
                summary.voucher_count,
                summary.receipt_count,
                if summary.integrity_ok { "OK" } else { "FAILED" },
                output.display()
            );
        }

        Commands::Draft { action } => match action {
            DraftCommands::Add {
                file,
                date,
                series,
                desc,
                reference,
                notes,
                source,
                fy,
                lines,
                receipts,
            } => {
                let mut store = LedgerStore::open(&file)?;
                let fy_id = store.fiscal_year_for_entry(date, known_fy(&store, fy.as_deref())?)?;
                let vat_map: std::collections::HashMap<_, _> = store
                    .list_vat_codes()?
                    .into_iter()
                    .map(|v| (v.code.clone(), v))
                    .collect();

                let mut parsed_lines = Vec::with_capacity(lines.len());
                for raw in &lines {
                    parsed_lines.push(parse_line_spec(raw, &vat_map)?);
                }

                if receipts.len() > MAX_RECEIPTS_PER_COMMAND {
                    bail!(
                        "too many receipts ({}); maximum allowed per command is {MAX_RECEIPTS_PER_COMMAND}",
                        receipts.len()
                    );
                }
                let mut total_receipt_bytes = 0usize;
                let mut prepared_receipts = Vec::with_capacity(receipts.len());
                for rpath in &receipts {
                    let item = read_receipt_for_cli(rpath)?;
                    total_receipt_bytes = total_receipt_bytes.saturating_add(item.2.len());
                    if total_receipt_bytes > MAX_TOTAL_RECEIPT_BYTES_PER_COMMAND {
                        bail!(
                            "receipts exceed the combined size limit ({MAX_TOTAL_RECEIPT_BYTES_PER_COMMAND} bytes)"
                        );
                    }
                    prepared_receipts.push(item);
                }

                let series = match series {
                    Some(s) => s,
                    None => store.default_series("MU")?,
                };
                let input = StagedVoucherInput {
                    fiscal_year_id: fy_id,
                    series_code: series,
                    entry_date: date,
                    description: desc,
                    reference,
                    corrects_voucher_id: None,
                    source: Some(source),
                    notes,
                    lines: parsed_lines,
                };
                let draft = store.create_staged_voucher_with_receipts(input, &prepared_receipts)?;
                for meta in store.list_staged_voucher_receipts(&draft.id)? {
                    println!(
                        "  Attached staged receipt '{}' (SHA-256: {})",
                        printable(&meta.filename),
                        meta.sha256_hex
                    );
                }

                let validation_status = match store.validate_staged_voucher(&draft) {
                    Ok(()) => "READY".to_string(),
                    Err(e) => format!("NEEDS REVIEW ({e})"),
                };
                println!(
                    "Saved staging draft {} [{}] ({}) {} — Debet {} € / Kredit {} € [{}]",
                    draft.id,
                    draft.series_code,
                    draft.entry_date,
                    printable(&draft.description),
                    format_fi_eur(draft.total_debit()),
                    format_fi_eur(draft.total_credit()),
                    validation_status
                );
                print_vat_warnings(&store.staged_vat_warnings(&draft)?);
            }

            DraftCommands::ImportCapture { file, packages } => {
                let mut store = LedgerStore::open(&file)?;
                let mut failed = 0usize;
                for path in &packages {
                    let outcome = read_capture_for_cli(path)
                        .and_then(|capture| Ok(import_capture(&mut store, &capture)?));
                    match outcome {
                        Ok(CaptureImportOutcome::Imported(d)) => println!(
                            "Imported '{}' -> {} ({}) {}",
                            path.display(),
                            d.id,
                            d.entry_date,
                            printable(&d.description)
                        ),
                        Ok(CaptureImportOutcome::AlreadyImported { staged_voucher_id }) => {
                            println!(
                                "Skipped '{}': already imported as {staged_voucher_id}",
                                path.display()
                            )
                        }
                        Err(e) => {
                            failed += 1;
                            eprintln!("Failed '{}': {e:#}", path.display());
                        }
                    }
                }
                if failed > 0 {
                    bail!("{failed} of {} receipt packages failed", packages.len());
                }
            }

            DraftCommands::List {
                file,
                fy,
                all,
                json,
            } => {
                let store = LedgerStore::open(&file)?;
                let status = if all {
                    None
                } else {
                    Some(StagedVoucherStatus::Pending)
                };
                let drafts =
                    store.list_staged_vouchers(known_fy(&store, fy.as_deref())?, status)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&drafts)?);
                } else if drafts.is_empty() {
                    println!("No staging drafts found.");
                } else {
                    for d in &drafts {
                        let receipts = store.list_staged_voucher_receipts(&d.id)?;
                        let status_tag = match d.status {
                            StagedVoucherStatus::Committed => format!(
                                "COMMITTED -> {}",
                                d.committed_voucher_id.as_deref().unwrap_or("-")
                            ),
                            StagedVoucherStatus::Pending => {
                                match store.validate_staged_voucher(d) {
                                    Ok(()) if !store.staged_vat_warnings(d)?.is_empty() => {
                                        "PENDING (READY, CHECK VAT)".to_string()
                                    }
                                    Ok(()) => "PENDING (READY)".to_string(),
                                    Err(e) => format!("PENDING (INVALID: {e})"),
                                }
                            }
                        };
                        let src = printable(d.source.as_deref().unwrap_or("-"));
                        println!(
                            "{} | {} | {} | {} | D: {} € / C: {} € | src={} | receipts={} | {}",
                            d.id,
                            d.entry_date,
                            d.series_code,
                            printable(&d.description),
                            format_fi_eur(d.total_debit()),
                            format_fi_eur(d.total_credit()),
                            src,
                            receipts.len(),
                            status_tag
                        );
                    }
                }
            }

            DraftCommands::Show { file, id, json } => {
                let store = LedgerStore::open(&file)?;
                let draft = store.get_staged_voucher(&id)?;
                let receipts = store.list_staged_voucher_receipts(&draft.id)?;
                let validation = match draft.status {
                    StagedVoucherStatus::Committed => Ok(()),
                    StagedVoucherStatus::Pending => store.validate_staged_voucher(&draft),
                };
                let vat_warnings: Vec<String> = match draft.status {
                    StagedVoucherStatus::Committed => Vec::new(),
                    StagedVoucherStatus::Pending => store
                        .staged_vat_warnings(&draft)?
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                };
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "staged_voucher": draft,
                            "receipts": receipts,
                            "valid": validation.is_ok(),
                            "validation_error": validation.err().map(|e| e.to_string()),
                            "vat_warnings": vat_warnings,
                        }))?
                    );
                } else {
                    println!(
                        "Draft {} ({}, status={})",
                        draft.id,
                        draft.series_code,
                        draft.status.as_str()
                    );
                    println!("  Date:        {}", draft.entry_date);
                    println!("  Description: {}", printable(&draft.description));
                    if let Some(ref r) = draft.reference {
                        println!("  Reference:   {}", printable(r));
                    }
                    if let Some(ref s) = draft.source {
                        println!("  Source:      {}", printable(s));
                    }
                    if let Some(ref n) = draft.notes {
                        println!("  Notes:       {}", n.replace('\n', "\n               "));
                    }
                    println!("  Lines:");
                    for l in &draft.lines {
                        println!(
                            "    #{:<2} {:<6} {:<6} {:>12} €  {}{}",
                            l.line_no,
                            l.account_code,
                            l.side.as_str(),
                            format_fi_eur(l.amount),
                            l.vat_code.as_deref().unwrap_or(""),
                            l.description
                                .as_deref()
                                .map(|d| format!(" — {}", printable(d)))
                                .unwrap_or_default()
                        );
                    }
                    if !receipts.is_empty() {
                        println!("  Staged receipts:");
                        for r in &receipts {
                            println!(
                                "    {} ({}, {} bytes, SHA-256: {})",
                                printable(&r.filename),
                                r.mime_type,
                                r.byte_size,
                                r.sha256_hex
                            );
                        }
                    }
                    match validation {
                        Ok(()) => println!("  Validation:  OK (ready to commit)"),
                        Err(e) => println!("  Validation:  FAILED ({e})"),
                    }
                    for warning in &vat_warnings {
                        println!("  Check VAT:   {warning}");
                    }
                }
            }

            DraftCommands::Commit {
                file,
                id,
                all,
                fy,
                yes,
            } => {
                let mut store = LedgerStore::open(&file)?;
                known_fy(&store, fy.as_deref())?;
                if all {
                    let fy_id = resolve_fy_id_for_good(&store, fy.as_deref())?;
                    let drafts = store
                        .list_staged_vouchers(Some(&fy_id), Some(StagedVoucherStatus::Pending))?;
                    let mut vat_warnings = Vec::new();
                    for d in &drafts {
                        for w in store.staged_vat_warnings(d)? {
                            vat_warnings.push(format!(
                                "{} ({}): {w}",
                                printable(&d.description),
                                d.entry_date
                            ));
                        }
                    }
                    confirm_vat_warnings(&vat_warnings, yes, COMMIT_ANYWAY)?;
                    // Another program can have changed the drafts meanwhile.
                    let seen: Vec<_> = drafts.into_iter().map(|d| (d.id, d.updated_at)).collect();
                    let result = store
                        .commit_pending_staged_vouchers(&fy_id, &seen)
                        .context("no drafts were committed")?;
                    if result.committed.is_empty() && result.skipped.is_empty() {
                        println!("No pending staging drafts to commit.");
                    }
                    for id in result.skipped {
                        println!("Skipped {id}: phone receipt without posting lines");
                    }
                    for (id, v) in &result.committed {
                        println!(
                            "Committed draft {id} -> {} ({}) {} — {} €",
                            v.display_number(),
                            v.entry_date,
                            printable(&v.description),
                            format_fi_eur(v.total_debit())
                        );
                    }
                    print_invoice_changes(&result.invoices);
                    let vouchers: Vec<Voucher> =
                        result.committed.into_iter().map(|(_, v)| v).collect();
                    warn_if_carried_forward(&store, &vouchers);
                } else {
                    let draft_id = id.ok_or_else(|| anyhow!("--id or --all is required"))?;
                    let draft = store.get_staged_voucher(&draft_id)?;
                    let vat_warnings = store.staged_vat_warnings(&draft)?;
                    if draft.status == StagedVoucherStatus::Pending && !vat_warnings.is_empty() {
                        store.validate_staged_voucher(&draft)?;
                        confirm_vat_warnings(&vat_warnings, yes, COMMIT_ANYWAY)?;
                    }
                    let (v, invoices) = store
                        .commit_staged_voucher_with_changes(&draft_id, Some(draft.updated_at))?;
                    println!(
                        "Committed draft {} -> {} ({}) {} — {} € (id: {})",
                        draft_id,
                        v.display_number(),
                        v.entry_date,
                        printable(&v.description),
                        format_fi_eur(v.total_debit()),
                        v.id
                    );
                    print_invoice_changes(&invoices);
                    warn_if_carried_forward(&store, &[v]);
                }
            }

            DraftCommands::Delete { file, id } => {
                let mut store = LedgerStore::open(&file)?;
                let invoice = store.delete_staged_voucher(&id)?;
                println!("Deleted pending staging draft '{id}'.");
                if let Some(inv) = invoice {
                    eprintln!("Note: {}", inv.unbooked_note());
                }
            }
        },

        Commands::Mcp {
            file,
            read_only,
            allow_direct_commit,
            allow_dirs,
            print_config,
        } => {
            if print_config {
                let abs_path = std::fs::canonicalize(&file).unwrap_or(file);
                let canon_dirs: Vec<PathBuf> = allow_dirs
                    .into_iter()
                    .map(|d| std::fs::canonicalize(&d).unwrap_or(d))
                    .collect();
                let exe = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.to_str().map(String::from))
                    .unwrap_or_else(|| "kirja".to_string());
                let cfg = build_client_config_json(
                    &exe,
                    &abs_path,
                    read_only,
                    allow_direct_commit,
                    &canon_dirs,
                );
                println!("{}", serde_json::to_string_pretty(&cfg)?);
            } else {
                run_stdio_server(McpServerConfig {
                    ledger_path: file,
                    read_only,
                    allow_direct_commit,
                    allowed_dirs: allow_dirs,
                })?;
            }
        }

        Commands::Org { action } => match action {
            OrgCommands::Show { file, json } => {
                let store = LedgerStore::open(&file)?;
                let org = store.organization()?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&org)?);
                } else {
                    println!("Organization: {}", printable(&org.name));
                    if let Some(ref y) = org.business_id {
                        println!("Y-tunnus:     {y}");
                    }
                    if let Some(ref v) = org.vat_id {
                        println!("ALV-tunnus:   {v}");
                    }
                    println!(
                        "ALV-rek.:     {}",
                        if org.vat_registered { "Kyllä" } else { "Ei" }
                    );
                    if let Some(ref s) = org.street_address {
                        println!("Address:      {s}");
                    }
                    if org.postal_code.is_some() || org.city.is_some() || org.domicile.is_some() {
                        println!(
                            "City:         {} {}",
                            org.postal_code.as_deref().unwrap_or(""),
                            org.city
                                .as_deref()
                                .or(org.domicile.as_deref())
                                .unwrap_or("")
                        );
                    }
                    println!(
                        "IBAN:         {}",
                        org.iban.as_deref().unwrap_or("(not set)")
                    );
                    if let Some(ref bic) = org.bic {
                        println!("BIC:          {bic}");
                    }
                    println!(
                        "Voucher series: {}",
                        match org.single_series_code.as_deref() {
                            Some(code) => format!("single ({code})"),
                            None => "multiple (tositelajit)".to_string(),
                        }
                    );
                    println!("Terms:        {} days", org.default_payment_terms_days);
                    match org.default_late_interest_pct {
                        Some(ref li) => println!("Late int.:    {li} %"),
                        None => println!("Late int.:    statutory (Interest Act)"),
                    }
                    if let Some(ref ea) = org.einvoice_address {
                        println!("E-invoice:    {ea}");
                    }
                    if let Some(ref eo) = org.einvoice_operator {
                        println!("Operator:     {eo}");
                    }
                    warn_billing_issues(&org);
                }
            }
            OrgCommands::Update(args) => {
                let OrgUpdateArgs {
                    file,
                    name,
                    business_id,
                    domicile,
                    street,
                    postal_code,
                    city,
                    iban,
                    bic,
                    bank_name,
                    vat_id,
                    vat_registered,
                    email,
                    phone,
                    payment_terms,
                    late_interest,
                    invoice_footer,
                    einvoice_address,
                    einvoice_operator,
                    single_series,
                    multi_series,
                } = *args;
                let mut store = LedgerStore::open(&file)?;
                let updated = store.update_organization(&OrganizationBillingUpdate {
                    name,
                    business_id,
                    domicile,
                    street_address: street,
                    postal_code,
                    city,
                    iban,
                    bic,
                    bank_name,
                    vat_id,
                    vat_registered,
                    email,
                    phone,
                    default_payment_terms_days: payment_terms,
                    default_late_interest_pct: late_interest,
                    invoice_footer,
                    einvoice_address,
                    einvoice_operator,
                    single_series_code: if multi_series {
                        Some(String::new())
                    } else {
                        single_series
                    },
                })?;
                println!(
                    "Updated organization '{}' (IBAN: {}, terms: {} d)",
                    printable(&updated.name),
                    updated.iban.as_deref().unwrap_or("—"),
                    updated.default_payment_terms_days
                );
                warn_billing_issues(&updated);
            }
        },

        Commands::Contact { action } => match action {
            ContactCommands::List { file, json } => {
                let store = LedgerStore::open(&file)?;
                let contacts = store.list_contacts()?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&contacts)?);
                } else if contacts.is_empty() {
                    println!("No saved contacts.");
                } else {
                    for c in contacts {
                        println!(
                            "{}  {:<28} {:<12} {}",
                            c.id,
                            printable(&c.name),
                            printable(c.business_id.as_deref().unwrap_or("—")),
                            printable(c.city.as_deref().unwrap_or(""))
                        );
                    }
                }
            }
            ContactCommands::Add(args) => {
                let ContactAddArgs {
                    file,
                    name,
                    business_id,
                    vat_id,
                    street,
                    postal_code,
                    city,
                    country,
                    email,
                    phone,
                    reference_note,
                    payment_terms,
                    einvoice_address,
                    einvoice_operator,
                } = *args;
                let mut store = LedgerStore::open(&file)?;
                let c = store.create_contact(&ContactInput {
                    name,
                    business_id,
                    street_address: street,
                    postal_code,
                    city,
                    country,
                    email,
                    phone,
                    reference_note,
                    payment_terms_days: payment_terms,
                    einvoice_address,
                    einvoice_operator,
                    vat_id,
                })?;
                println!("Created contact '{}' [id={}]", printable(&c.name), c.id);
            }
            ContactCommands::Update(args) => {
                let ContactUpdateArgs {
                    file,
                    id,
                    name,
                    business_id,
                    vat_id,
                    street,
                    postal_code,
                    city,
                    country,
                    email,
                    phone,
                    reference_note,
                    payment_terms,
                    einvoice_address,
                    einvoice_operator,
                } = *args;
                let mut store = LedgerStore::open(&file)?;
                let existing = store.get_contact(&id)?;
                let c = store.update_contact(
                    &id,
                    &ContactInput {
                        name: name.unwrap_or(existing.name),
                        business_id: business_id.or(existing.business_id),
                        street_address: street.or(existing.street_address),
                        postal_code: postal_code.or(existing.postal_code),
                        city: city.or(existing.city),
                        country: country.or(Some(existing.country)),
                        email: email.or(existing.email),
                        phone: phone.or(existing.phone),
                        reference_note: reference_note.or(existing.reference_note),
                        payment_terms_days: payment_terms.or(existing.payment_terms_days),
                        einvoice_address: einvoice_address.or(existing.einvoice_address),
                        einvoice_operator: einvoice_operator.or(existing.einvoice_operator),
                        vat_id: vat_id.or(existing.vat_id),
                    },
                )?;
                println!("Updated contact '{}' [id={}]", printable(&c.name), c.id);
                if let Some(issue) = c.business_id_issue() {
                    eprintln!("Note: {issue}");
                }
            }
            ContactCommands::Delete { file, id } => {
                let mut store = LedgerStore::open(&file)?;
                store.delete_contact(&id)?;
                println!("Deleted contact '{id}'.");
            }
        },

        Commands::Invoice { action } => match action {
            InvoiceCommands::List {
                file,
                fy,
                status,
                json,
            } => {
                let store = LedgerStore::open(&file)?;
                let st = match status.as_deref() {
                    Some(raw) => Some(InvoiceStatus::parse(raw).ok_or_else(|| {
                        anyhow!("unknown invoice status '{raw}'; use draft|issued|paid|credited")
                    })?),
                    None => None,
                };
                let invoices = store.list_invoices(known_fy(&store, fy.as_deref())?, st)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&invoices)?);
                } else if invoices.is_empty() {
                    println!("No invoices found.");
                } else {
                    for inv in invoices {
                        println!(
                            "#{:<5} [{:<8}] {} -> {}  {:<24} {:>11} EUR{}  ref={}  [id={}]",
                            inv.invoice_number,
                            inv.status.as_str(),
                            inv.issue_date,
                            inv.due_date,
                            printable(&inv.buyer_name),
                            format_fi_eur(inv.total_gross),
                            invoice_tags(&inv),
                            inv.formatted_reference(),
                            inv.id
                        );
                    }
                }
            }

            InvoiceCommands::Show { file, id, json } => {
                let store = LedgerStore::open(&file)?;
                let inv = store.get_invoice(&id)?;
                let org = store.organization()?;
                let epc_qr = if inv.kind != InvoiceKind::CreditNote
                    && inv.payment_code_amount() > Decimal::ZERO
                {
                    org.iban.as_deref().and_then(|iban| {
                        build_epc_sepa_qr_payload(
                            &org.name,
                            iban,
                            org.bic.as_deref(),
                            inv.payment_code_amount(),
                            Some(&inv.reference_number),
                            None,
                        )
                        .ok()
                    })
                } else {
                    None
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&inv)?);
                } else {
                    println!("{} [{}]", inv.display_title(), inv.status.as_str());
                    println!("ID:         {}", inv.id);
                    println!("Buyer:      {}", printable(&inv.buyer_name));
                    if let Some(ref vat_id) = inv.buyer_vat_id {
                        println!("Buyer VAT:  {}", printable(vat_id));
                    }
                    if let Some(ref country) = inv.buyer_country {
                        println!("Country:    {}", printable(country));
                    }
                    println!(
                        "Dates:      {} -> {} ({} d)",
                        inv.issue_date, inv.due_date, inv.payment_terms_days
                    );
                    if let Some(date) = inv.delivery_date {
                        println!("Delivery:   {date}");
                    }
                    match inv.late_interest() {
                        Some(LateInterest::Statutory) => {
                            println!("Late int.:  statutory (Interest Act)");
                        }
                        Some(LateInterest::Rate(rate)) => println!("Late int.:  {rate} %"),
                        None => {}
                    }
                    println!("Reference:  {}", inv.formatted_reference());
                    if let Some(ref bc) = inv.virtual_barcode {
                        println!("Barcode:    {}", printable(bc));
                    }
                    if let Some(ref qr) = epc_qr {
                        println!("EPC QR:     {}", qr.replace('\n', " | "));
                    }
                    println!(
                        "Totals:     net {} EUR + VAT {} EUR = {} EUR",
                        format_fi_eur(inv.subtotal_net),
                        format_fi_eur(inv.total_vat),
                        format_fi_eur(inv.total_gross)
                    );
                    if !inv.credited_gross.is_zero() {
                        println!(
                            "Credited:   {} EUR, open {} EUR",
                            format_fi_eur(inv.credited_gross),
                            format_fi_eur(inv.open_gross)
                        );
                    }
                    if !inv.partially_paid_gross.is_zero() {
                        println!(
                            "Part paid:  {} EUR, open {} EUR",
                            format_fi_eur(inv.partially_paid_gross),
                            format_fi_eur(inv.open_gross)
                        );
                    }
                    for l in &inv.lines {
                        println!(
                            "  {}. {} | {} {} x {} EUR (ALV {}%) = {} EUR [{}]{}",
                            l.line_no,
                            printable(&l.description),
                            l.quantity,
                            printable(&l.unit),
                            format_fi_eur(l.unit_price_net),
                            l.vat_rate,
                            format_fi_eur(l.line_gross),
                            l.account_code,
                            match l.vat_reason {
                                Some(VatReason::EuService) => " reverse charge",
                                Some(VatReason::EuGoods) => " intra-Community supply",
                                Some(VatReason::Construction) => {
                                    " reverse charge (construction)"
                                }
                                Some(VatReason::ScrapMetal) => " reverse charge (scrap metal)",
                                None => "",
                            }
                        );
                    }
                }
            }

            InvoiceCommands::Create(args) => {
                let InvoiceCreateArgs {
                    file,
                    fy,
                    contact,
                    buyer,
                    buyer_id,
                    buyer_vat_id,
                    buyer_address,
                    buyer_postal_code,
                    buyer_city,
                    buyer_country,
                    buyer_email,
                    date,
                    due,
                    delivery_date,
                    terms,
                    late_interest,
                    ref_format,
                    language,
                    reference,
                    number,
                    receivable,
                    our_ref,
                    your_ref,
                    notes,
                    lines,
                } = *args;
                let mut store = LedgerStore::open(&file)?;
                let issue_date = date.unwrap_or_else(|| Local::now().date_naive());
                let fy_id =
                    store.fiscal_year_for_entry(issue_date, known_fy(&store, fy.as_deref())?)?;
                let org = store.organization()?;
                let loaded_contact = match contact.as_deref() {
                    Some(cid) => Some(store.get_contact(cid)?),
                    None => None,
                };

                let buyer_name = buyer
                    .or_else(|| loaded_contact.as_ref().map(|c| c.name.clone()))
                    .ok_or_else(|| anyhow!("specify --buyer <NAME> or --contact <ID>"))?;

                let payment_terms_days = terms
                    .or_else(|| loaded_contact.as_ref().and_then(|c| c.payment_terms_days))
                    .unwrap_or(org.default_payment_terms_days);
                if !(0..=365).contains(&payment_terms_days) {
                    bail!("Maksuehdon on oltava 0–365 päivää.");
                }
                let due_date = match due {
                    Some(d) => d,
                    None => Duration::try_days(payment_terms_days)
                        .and_then(|d| issue_date.checked_add_signed(d))
                        .ok_or_else(|| {
                            anyhow!(
                                "payment terms ({payment_terms_days} days) out of range for date {issue_date}"
                            )
                        })?,
                };
                let parsed_ref_format = ReferenceFormat::parse(&ref_format).ok_or_else(|| {
                    anyhow!("invalid --ref-format '{ref_format}'; use finnish or rf")
                })?;
                let parsed_language = InvoiceLanguage::parse(&language)
                    .ok_or_else(|| anyhow!("invalid --language '{language}'; use fi, en, or sv"))?;

                let vat_codes: std::collections::HashMap<String, kirja_core::VatCode> = store
                    .list_vat_codes()?
                    .into_iter()
                    .map(|v| (v.code.clone(), v))
                    .collect();
                let default_sales_acc = store.default_sales_account()?;
                let receivable_account_code = match receivable {
                    Some(code) => code,
                    None => store.default_receivable_account()?,
                };

                let mut parsed_lines = Vec::with_capacity(lines.len());
                for raw in &lines {
                    parsed_lines.push(parse_invoice_line_arg(
                        raw,
                        &vat_codes,
                        &default_sales_acc,
                        org.vat_registered,
                    )?);
                }

                let inv = store.create_invoice(&InvoiceInput {
                    fiscal_year_id: fy_id,
                    invoice_number: number,
                    kind: InvoiceKind::Invoice,
                    language: parsed_language,
                    credits_invoice_id: None,
                    contact_id: loaded_contact.as_ref().map(|c| c.id.clone()),
                    buyer_name,
                    buyer_business_id: buyer_id
                        .or_else(|| loaded_contact.as_ref().and_then(|c| c.business_id.clone())),
                    buyer_vat_id: buyer_vat_id
                        .or_else(|| loaded_contact.as_ref().and_then(|c| c.vat_id.clone())),
                    buyer_address: buyer_address.or_else(|| {
                        loaded_contact
                            .as_ref()
                            .and_then(|c| c.street_address.clone())
                    }),
                    buyer_postal_code: buyer_postal_code
                        .or_else(|| loaded_contact.as_ref().and_then(|c| c.postal_code.clone())),
                    buyer_city: buyer_city
                        .or_else(|| loaded_contact.as_ref().and_then(|c| c.city.clone())),
                    buyer_country: buyer_country
                        .or_else(|| loaded_contact.as_ref().map(|c| c.country.clone())),
                    buyer_email: buyer_email
                        .or_else(|| loaded_contact.as_ref().and_then(|c| c.email.clone())),
                    issue_date,
                    due_date,
                    delivery_date: Some(delivery_date.unwrap_or(issue_date)),
                    payment_terms_days,
                    late_interest_pct: late_interest.or(org.default_late_interest_pct),
                    our_reference: our_ref,
                    your_reference: your_ref.or_else(|| {
                        loaded_contact
                            .as_ref()
                            .and_then(|c| c.reference_note.clone())
                    }),
                    reference_format: parsed_ref_format,
                    reference_number: reference,
                    receivable_account_code,
                    notes,
                    lines: parsed_lines,
                })?;
                println!(
                    "Created draft {} for {} — total {} EUR, ref {} [id={}]",
                    inv.display_title(),
                    printable(&inv.buyer_name),
                    format_fi_eur(inv.total_gross),
                    inv.formatted_reference(),
                    inv.id
                );
                if let Some(note) = store.delivery_year_note(&inv)? {
                    eprintln!("Note: {note}");
                }
                print_vat_warnings(&kirja_core::invoice_vat_warnings(&inv));
                if let Some(ref bc) = inv.virtual_barcode {
                    println!("Virtual barcode: {bc}");
                }
            }

            InvoiceCommands::Finalize {
                file,
                id,
                booking,
                by_delivery_date,
                output,
                yes,
            } => {
                let mode = InvoiceBookingMode::parse(&booking).ok_or_else(|| {
                    anyhow!("invalid --booking '{booking}'; use stage, commit, or none")
                })?;
                if let Some(ref out_path) = output {
                    validate_export_destination(&file, out_path)?;
                }
                let mut store = LedgerStore::open(&file)?;
                let draft = store.get_invoice(&id)?;
                if !by_delivery_date {
                    if let Some(note) = store.delivery_year_note(&draft)? {
                        eprintln!("Note: {note}");
                    }
                    if mode != InvoiceBookingMode::None
                        && store.delivery_booking_year(&draft)?.is_some()
                    {
                        eprintln!("Note: with --by-delivery-date the sales voucher is dated by the delivery date. Not for cash-basis VAT.");
                    }
                }
                confirm_vat_warnings(
                    &kirja_core::invoice_vat_warnings(&draft),
                    yes,
                    "Finalize anyway? A finalized invoice cannot be edited.",
                )?;
                let (fin, pdf_bytes) =
                    finalize_seen_invoice_with_pdf(&mut store, &draft, mode, by_delivery_date)?;
                if let Some(out_path) = output {
                    write_export_file(&file, &out_path, &pdf_bytes, false)?;
                    println!(
                        "Wrote invoice PDF ({} bytes) -> {}",
                        pdf_bytes.len(),
                        out_path.display()
                    );
                }
                println!(
                    "Finalized {} (ref {}, total {} EUR)",
                    fin.invoice.display_title(),
                    fin.invoice.formatted_reference(),
                    format_fi_eur(fin.invoice.total_gross)
                );
                if let Some(ref v) = fin.voucher {
                    println!("Committed voucher {} [id={}]", v.display_number(), v.id);
                    warn_if_carried_forward(&store, std::slice::from_ref(v));
                } else if let Some(ref sv) = fin.staged_voucher {
                    println!(
                        "Created pending staging draft ({}) [id={}]",
                        sv.series_code, sv.id
                    );
                } else if mode != InvoiceBookingMode::None {
                    println!("No voucher: the sale of the credited invoice is not in the ledger.");
                }
            }

            InvoiceCommands::Pdf { file, id, output } => {
                let store = LedgerStore::open(&file)?;
                let pdf = generate_invoice_pdf(&store, &id)?;
                write_export_file(&file, &output, &pdf, false)?;
                println!(
                    "Wrote offline invoice PDF ({} bytes) -> {}",
                    pdf.len(),
                    output.display()
                );
            }

            InvoiceCommands::Finvoice { file, id, output } => {
                let store = LedgerStore::open(&file)?;
                let xml = generate_invoice_finvoice_xml(&store, &id).map_err(finvoice_hint)?;
                write_export_file(&file, &output, xml.as_bytes(), false)?;
                println!(
                    "Wrote offline Finvoice 3.0 XML ({} bytes) -> {}",
                    xml.len(),
                    output.display()
                );
            }

            InvoiceCommands::MarkPaid { file, id, date } => {
                let mut store = LedgerStore::open(&file)?;
                let paid_at = date.unwrap_or_else(|| Local::now().date_naive());
                let inv = store.mark_invoice_paid(&id, paid_at)?;
                println!("Marked {} paid on {}.", inv.display_title(), paid_at);
            }

            InvoiceCommands::Pay {
                file,
                id,
                date,
                bank_account,
                no_voucher,
            } => {
                let mut store = LedgerStore::open(&file)?;
                let paid_at = date.unwrap_or_else(|| Local::now().date_naive());
                let settled = store.record_invoice_payment(
                    &id,
                    paid_at,
                    bank_account.as_deref(),
                    !no_voucher,
                    None,
                )?;
                println!(
                    "Settled {} ({} €) on {}.",
                    settled.invoice.display_title(),
                    format_fi_eur(settled.paid_amount),
                    paid_at
                );
                if let Some(ref v) = settled.payment_voucher {
                    println!(
                        "Committed settlement voucher {} [id={}]",
                        v.display_number(),
                        v.id
                    );
                    warn_if_carried_forward(&store, std::slice::from_ref(v));
                }
            }

            InvoiceCommands::Receivables {
                file,
                fy,
                as_of,
                json,
            } => {
                let store = LedgerStore::open(&file)?;
                let date = as_of.unwrap_or_else(|| Local::now().date_naive());
                let summary = store.receivables_summary(known_fy(&store, fy.as_deref())?, date)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&summary)?);
                } else {
                    println!("Myyntireskontra (as of {}):", summary.as_of);
                    println!(
                        "  Open:    {} invoices  ({} EUR)",
                        summary.open_count,
                        format_fi_eur(summary.total_open_gross)
                    );
                    println!(
                        "  Overdue: {} invoices  ({} EUR)",
                        summary.overdue_count,
                        format_fi_eur(summary.total_overdue_gross)
                    );
                    println!(
                        "  Aging:   Not due {} € | 1-30d {} € | 31-60d {} € | 61+d {} €",
                        format_fi_eur(summary.aging.not_due),
                        format_fi_eur(summary.aging.overdue_1_30),
                        format_fi_eur(summary.aging.overdue_31_60),
                        format_fi_eur(summary.aging.overdue_61_plus)
                    );
                    for item in &summary.open_items {
                        let status_tag = if item.is_overdue {
                            format!("OVERDUE {}d", item.days_overdue)
                        } else {
                            "OPEN".to_string()
                        };
                        println!(
                            "  #{:<5} [{:<11}] due {}  {:<24} {:>10} €  ref={} [id={}]",
                            item.invoice_number,
                            status_tag,
                            item.due_date,
                            printable(&item.buyer_name),
                            format_fi_eur(item.open_gross),
                            item.formatted_reference,
                            item.invoice_id
                        );
                    }
                    if summary.excluded_open_count > 0 {
                        println!(
                            "  Not included: {} open invoices of other fiscal years ({} EUR). Leave out --fy to include them.",
                            summary.excluded_open_count,
                            format_fi_eur(summary.excluded_open_gross)
                        );
                    }
                }
            }

            InvoiceCommands::Credit {
                file,
                id,
                date,
                notes,
            } => {
                let mut store = LedgerStore::open(&file)?;
                let issue_date = match date {
                    Some(date) => date,
                    // An invoice can have a later date.
                    None => Local::now()
                        .date_naive()
                        .max(store.get_invoice(&id)?.issue_date),
                };
                let existing = store
                    .list_invoices(None, Some(InvoiceStatus::Draft))?
                    .into_iter()
                    .find(|i| {
                        i.kind == InvoiceKind::CreditNote
                            && i.credits_invoice_id.as_deref() == Some(id.as_str())
                    });
                let cn = store.create_credit_note_draft(&id, issue_date, notes)?;
                if let Some(other) = existing {
                    eprintln!(
                        "Note: the invoice already has a draft {} [id={}]. Its credit notes cannot exceed its total.",
                        other.display_title(),
                        other.id
                    );
                }
                println!(
                    "Created draft {} reversing '{}' [id={}]",
                    cn.display_title(),
                    id,
                    cn.id
                );
            }

            InvoiceCommands::Delete { file, id } => {
                let mut store = LedgerStore::open(&file)?;
                store.delete_invoice(&id)?;
                println!("Deleted draft invoice '{id}'.");
            }
        },

        Commands::Ref {
            base,
            rf,
            iban,
            amount,
            due,
            epc_name,
            bic,
        } => {
            let fi_ref = compute_finnish_reference(&base)?;
            let rf_ref = finnish_to_rf_reference(&base)?;
            println!("Finnish ref:     {}", format_finnish_reference(&fi_ref));
            println!("ISO 11649 RF:    {}", format_rf_reference(&rf_ref));
            if let (Some(iban_raw), Some(amt_raw)) = (iban.as_deref(), amount.as_deref()) {
                let eur = parse_eur(amt_raw)?;
                let active_ref = if rf { &rf_ref } else { &fi_ref };
                let bc = build_virtual_barcode(iban_raw, eur, active_ref, due)?;
                println!("Virtual barcode: {bc} (v{})", if rf { 5 } else { 4 });
                if let Some(name) = epc_name.as_deref() {
                    let qr = build_epc_sepa_qr_payload(
                        name,
                        iban_raw,
                        bic.as_deref(),
                        eur,
                        Some(active_ref),
                        None,
                    )?;
                    println!("EPC SEPA QR:\n{qr}");
                }
            }
        }
    }
    Ok(())
}

/// `text` with the characters escaped that could change what the terminal shows: control characters
/// other than line breaks and tabs, and those that turn the direction of text. The escapes are also
/// valid in JSON.
fn terminal_safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let is_unsafe = (c.is_control() && c != '\n' && c != '\t')
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        if is_unsafe {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// Text of a ledger or an imported file, on one line so that it can't look like a line of kirja's
/// own. Other control characters are escaped when it is printed.
fn printable(text: &str) -> String {
    text.replace(['\r', '\n', '\t', '\u{2028}', '\u{2029}'], " ")
}

/// The column options of `import-csv` that choose the same columns as `mapping`.
fn csv_mapping_flags(mapping: &CsvColumnMapping) -> String {
    let columns = [
        ("--date-col", Some(mapping.date_column)),
        ("--amount-col", mapping.amount_column),
        ("--debit-col", mapping.debit_column),
        ("--credit-col", mapping.credit_column),
        ("--direction-col", mapping.direction_column),
        ("--counterparty-col", mapping.counterparty_column),
        ("--desc-col", mapping.description_column),
        ("--type-col", mapping.transaction_type_column),
        ("--ref-col", mapping.reference_column),
    ];
    let flags: Vec<String> = columns
        .iter()
        .filter_map(|(flag, column)| Some(format!("{flag} {}", (*column)?)))
        .collect();
    flags.join(" ")
}

/// Marks a transaction of a dry run that may already be booked.
fn duplicate_tag(duplicate: Option<&PossibleDuplicate>) -> String {
    duplicate
        .map(|d| format!(" [MAHDOLLISESTI JO KIRJATTU: {}]", d.voucher))
        .unwrap_or_default()
}

fn describe_duplicate(d: &PossibleDuplicate) -> String {
    format!(
        "  {} | {} | {} € -> {} {}",
        d.date,
        printable(&d.text),
        format_fi_eur(d.amount),
        d.voucher,
        printable(&d.voucher_description)
    )
}

/// The invoices that a committed voucher opened again or made paid again.
fn print_invoice_changes(changes: &[ReversalInvoiceChange]) {
    for change in changes {
        let status = match change.status {
            InvoiceStatus::Issued => "open",
            other => other.as_str(),
        };
        println!("Invoice #{} is {status} again.", change.invoice_number);
    }
}

/// What the transactions of a bank statement were matched with.
struct StatementMatches {
    duplicates: Vec<PossibleDuplicate>,
    invoices: usize,
    payroll: usize,
}

/// Mark the events that may already be booked, and match the others with open invoices and payroll.
fn match_statement(
    store: &LedgerStore,
    events: &mut [CsvStagingEvent],
    bank_account: &str,
) -> Result<StatementMatches> {
    if bank_account.trim().is_empty() {
        return Err(StorageError::BankAccountMissing.into());
    }
    let duplicates = store.possible_duplicates(&csv_statement_rows(events, bank_account))?;
    mark_csv_duplicates(events, duplicates.clone());
    let invoices = annotate_csv_events_with_open_invoices(
        events,
        &store.list_open_invoices(None)?,
        &store.list_vat_codes()?,
        &store
            .default_vat_payable_account()
            .unwrap_or_else(|_| "2939".to_string()),
    );
    let payroll = annotate_csv_events_with_payroll(events, &mut store.payroll_payables()?);
    Ok(StatementMatches {
        duplicates,
        invoices,
        payroll,
    })
}

/// The vouchers of `events`, in the same order, each in the fiscal year of its own date if none is
/// `chosen`. The events that can't be booked are marked.
fn statement_vouchers(
    store: &LedgerStore,
    events: &mut [CsvStagingEvent],
    chosen: Option<&str>,
    series: &str,
    bank_account: &str,
) -> Result<Vec<Option<StatementVoucher>>> {
    let vat_codes = store.list_vat_codes()?;
    let items: Vec<_> = events
        .iter()
        .map(|ev| {
            let fy_id = match chosen {
                Some(id) => id.to_string(),
                None => store.fiscal_year_for_entry(ev.entry_date, None)?,
            };
            Ok(ev.to_statement_voucher(&fy_id, series, &vat_codes, bank_account))
        })
        .collect::<Result<_>>()?;
    for (ev, issue) in events.iter_mut().zip(store.statement_issues(&items)?) {
        ev.blocked = issue;
    }
    Ok(items.into_iter().map(Result::ok).collect())
}

/// Marks a transaction of a dry run that can't be booked.
fn blocked_tag(ev: &CsvStagingEvent) -> String {
    ev.blocked
        .as_ref()
        .map(|reason| format!(" [CANNOT BE BOOKED: {}]", printable(reason)))
        .unwrap_or_default()
}

fn print_next_step(events: &[CsvStagingEvent], file: &Path) {
    let is_new = |ev: &&CsvStagingEvent| ev.possible_duplicate.is_none();
    let blocked = events
        .iter()
        .filter(is_new)
        .filter(|ev| ev.blocked.is_some());
    match blocked.count() {
        0 => println!(
            "Re-run with --commit to write these vouchers to '{}'.",
            file.display()
        ),
        n => println!(
            "{n} transaction(s) cannot be booked. --commit writes all or nothing, so fix them first."
        ),
    }
}

fn describe_line(line: &VoucherLineDraft) -> String {
    let side = match line.side {
        Side::Debit => "D",
        Side::Credit => "C",
    };
    let vat_code = line
        .vat_code
        .as_deref()
        .map(|code| format!(" ({code})"))
        .unwrap_or_default();
    format!(
        "{side}:{} {} €{vat_code}",
        line.account_code,
        format_fi_eur(line.amount)
    )
}

/// Refuse the statement if some of `events` can't be booked, and list them.
fn check_not_blocked(
    items: &[Option<StatementVoucher>],
    events: &[CsvStagingEvent],
    action: DuplicateAction,
    entry: impl Fn(&CsvStagingEvent) -> String,
) -> Result<()> {
    // One that may already be booked can still be left out, unless there is no voucher to compare.
    let blocked: Vec<String> = events
        .iter()
        .zip(items)
        .filter(|(ev, item)| {
            let may_be_left_out = ev.possible_duplicate.is_some()
                && action != DuplicateAction::Book
                && item.is_some();
            !may_be_left_out
        })
        .filter_map(|(ev, _)| Some(format!("  {}: {}", entry(ev), ev.blocked.as_ref()?)))
        .collect();
    if !blocked.is_empty() {
        bail!(
            "{} transaction(s) cannot be booked. Nothing was committed:\n{}",
            blocked.len(),
            blocked.join("\n")
        );
    }
    Ok(())
}

/// Book the vouchers of a bank statement, all or none. `items` are those of `events`, and `entry`
/// names one of them.
fn commit_statement(
    store: &mut LedgerStore,
    items: Vec<Option<StatementVoucher>>,
    events: &[CsvStagingEvent],
    choice: DuplicateChoice,
    entry: impl Fn(&CsvStagingEvent) -> String,
) -> Result<()> {
    check_not_blocked(&items, events, choice.action, &entry)?;
    let items = items.into_iter().flatten().collect();
    let outcome = store
        .commit_statement_vouchers(items, &choice)
        .map_err(|e| match e {
            StorageError::BatchVoucherValidation { index, source, .. } => anyhow!(
                "{} is not bookable; nothing was committed: {source}",
                entry(&events[index - 1])
            ),
            e => e.into(),
        })?;
    let (vouchers, skipped) = match outcome {
        StatementOutcome::Committed { vouchers, skipped } => (vouchers, skipped),
        StatementOutcome::PossibleDuplicates(found) if choice.action == DuplicateAction::Ask => {
            let list: Vec<String> = found.iter().map(describe_duplicate).collect();
            bail!(
                "{} transaction(s) may already be booked, and committed vouchers cannot be deleted. Nothing was committed. Use --skip-duplicates to commit only the others, or --force to commit all of them:\n{}",
                found.len(),
                list.join("\n")
            )
        }
        StatementOutcome::PossibleDuplicates(_)
        | StatementOutcome::DuplicatesGone
        | StatementOutcome::SkippedWasMatched => bail!(
            "The ledger changed while the statement was being read, so other transactions may already be booked now. Nothing was committed. Run the command again."
        ),
    };
    for d in &skipped {
        println!(
            "  Skipped, may already be booked:{}",
            &describe_duplicate(d)[1..]
        );
    }
    let skipped_ids: std::collections::HashSet<usize> = skipped.iter().map(|d| d.index).collect();
    let booked_invoices = events
        .iter()
        .enumerate()
        .filter(|(i, _)| !skipped_ids.contains(i))
        .map(|(_, ev)| {
            ev.matched_invoice_id
                .as_ref()
                .and(ev.matched_invoice_number)
        });
    for (v, invoice) in vouchers.iter().zip(booked_invoices) {
        let tag = invoice
            .map(|n| format!(" [RECONCILED Lasku #{n}]"))
            .unwrap_or_default();
        println!(
            "  Committed {} ({}) {} — {} €{tag}",
            v.display_number(),
            v.entry_date,
            printable(&v.description),
            format_fi_eur(v.total_debit())
        );
    }
    if !skipped.is_empty() {
        println!(
            "Committed {} voucher(s), skipped {} transaction(s) that may already be booked.",
            vouchers.len(),
            skipped.len()
        );
    }
    warn_if_carried_forward(store, &vouchers);
    Ok(())
}

const COMMIT_ANYWAY: &str = "Commit anyway? A committed voucher cannot be edited.";

fn print_vat_warnings(warnings: &[impl std::fmt::Display]) {
    for warning in warnings {
        eprintln!("Check VAT: {warning}");
    }
}

/// Show the warnings and ask whether to commit anyway, if there is someone to ask. Returns whether
/// the user was asked.
fn confirm_vat_warnings(
    warnings: &[impl std::fmt::Display],
    yes: bool,
    question: &str,
) -> Result<bool> {
    print_vat_warnings(warnings);
    let has_user = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if warnings.is_empty() || yes || !has_user {
        return Ok(false);
    }
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "k" | "kyllä"
    ) {
        bail!("nothing was changed");
    }
    Ok(true)
}

/// Not an integrity error: the books of both years are sound, but the later one opened with other
/// balances than the earlier one now ends with.
fn print_opening_difference(d: &OpeningDifference) {
    if d.from_fiscal_year_id.is_some() {
        println!(
            "NOTE: the opening balances of '{}' differ from the closing balances of '{}':",
            printable(&d.to_fiscal_year_name),
            printable(&d.from_fiscal_year_name)
        );
    } else {
        println!(
            "NOTE: the opening balances of '{}' may differ from the closing balances of '{}':",
            printable(&d.to_fiscal_year_name),
            printable(&d.from_fiscal_year_name)
        );
    }
    for r in &d.rows {
        println!(
            "  {} {}: closing {} € / opened {} € / difference {} €",
            r.account_code,
            r.account_name,
            format_fi_eur(r.closing),
            format_fi_eur(r.opened),
            format_fi_eur(r.difference)
        );
    }
    match (&d.obstacle, d.fix_date) {
        (Some(obstacle), _) => println!("  {obstacle}"),
        (None, Some(date)) => println!(
            "  Tarkistus (F7) in the desktop app makes a draft that books the difference on {date}."
        ),
        (None, None) => {}
    }
}

/// Tell the user if a year they booked in has been carried forward and no longer matches.
fn warn_if_carried_forward(store: &LedgerStore, booked: &[Voucher]) {
    for d in store.opening_differences().unwrap_or_default() {
        let Some(from) = &d.from_fiscal_year_id else {
            eprintln!(
                "Note: the opening balances of '{}' may no longer match '{}'. Run `kirja check` to see why.",
                printable(&d.to_fiscal_year_name), printable(&d.from_fiscal_year_name)
            );
            continue;
        };
        if booked.iter().any(|v| v.fiscal_year_id == *from) {
            eprintln!(
                "Note: the balances of '{}' were already carried forward to '{}', which no longer matches. Run `kirja check` to see the difference.",
                printable(&d.from_fiscal_year_name), printable(&d.to_fiscal_year_name)
            );
        }
    }
}

/// The fiscal year ID that the user gave, if any. An unknown one is refused with a list of the years,
/// because a filter by it would only show an empty list.
fn known_fy<'a>(store: &LedgerStore, explicit: Option<&'a str>) -> Result<Option<&'a str>> {
    if let Some(id) = explicit {
        let years = store.list_fiscal_years()?;
        if !years.iter().any(|f| f.id == id) {
            bail!(
                "unknown fiscal year '{id}'. The ledger has these, with the ID first:\n{}",
                fy_lines(&years)
            );
        }
    }
    Ok(explicit)
}

/// One line for each fiscal year, with the ID that `--fy` takes.
fn fy_lines(years: &[FiscalYear]) -> String {
    let lines: Vec<String> = years
        .iter()
        .map(|f| {
            format!(
                "  {}  {} ({}..={})",
                f.id,
                printable(&f.name),
                f.start_date,
                f.end_date
            )
        })
        .collect();
    lines.join("\n")
}

fn resolve_fy_id(store: &LedgerStore, explicit: Option<&str>) -> Result<String> {
    if let Some(id) = known_fy(store, explicit)? {
        return Ok(id.to_string());
    }
    let fys = store.list_fiscal_years()?;
    // Prefer the latest Open fiscal year; fall back to the latest fiscal year overall.
    fys.iter()
        .rev()
        .find(|f| f.status == PeriodStatus::Open)
        .or_else(|| fys.last())
        .map(|f| f.id.clone())
        .ok_or_else(|| anyhow!("ledger contains no fiscal years"))
}

/// The fiscal year for a command that can't be undone and has no date to choose the year from. It is
/// never guessed when several years are open.
fn resolve_fy_id_for_good(store: &LedgerStore, explicit: Option<&str>) -> Result<String> {
    if explicit.is_none() {
        let mut open = store.list_fiscal_years()?;
        open.retain(|f| f.status == PeriodStatus::Open);
        if open.len() > 1 {
            bail!(
                "several fiscal years are open and this can't be undone, so choose one with --fy <ID>. Nothing was changed:\n{}",
                fy_lines(&open)
            );
        }
    }
    resolve_fy_id(store, explicit)
}

/// Make a report from a template of the user's own. What to check in the template is a part of the
/// text and JSON, and goes to stderr with the others.
fn write_own_report(
    ledger_path: &Path,
    store: &LedgerStore,
    template: &str,
    period: OwnReportPeriod<'_>,
    format: ReportFormat,
    output: Option<PathBuf>,
) -> Result<()> {
    if matches!(format, ReportFormat::Pdf) && output.is_none() {
        bail!("--output <FILE.pdf> is required when --format pdf is used");
    }
    let (_, template) = store.get_report_template(template)?;
    let report = build_own_report(store, &template, period)?;
    let bytes = match format {
        ReportFormat::Pdf => render_own_report_pdf(&report)?,
        ReportFormat::Text => render_own_report_text(&report).into_bytes(),
        ReportFormat::Json => (serde_json::to_string_pretty(&report)? + "\n").into_bytes(),
        ReportFormat::Csv => render_own_report_csv(&report).into_bytes(),
    };
    if matches!(format, ReportFormat::Pdf | ReportFormat::Csv) {
        for note in &report.notes {
            eprintln!("NOTE: {note}");
        }
    }
    match output {
        Some(output) => {
            write_export_file(ledger_path, &output, &bytes, false)?;
            println!("Wrote '{}' to '{}'", report.header.title, output.display());
            Ok(())
        }
        None => print_report(&String::from_utf8(bytes)?),
    }
}

fn parse_line_spec(
    raw: &str,
    vat_codes: &std::collections::HashMap<String, kirja_core::VatCode>,
) -> Result<VoucherLineDraft> {
    // Format: ACCOUNT:D|C:AMOUNT[:VAT_CODE[:VAT_AMOUNT]]
    let parts: Vec<&str> = raw.split(':').collect();
    if parts.len() < 3 || parts.len() > 5 {
        bail!("invalid --line '{raw}'; expected ACCOUNT:D|C:AMOUNT[:VAT_CODE[:VAT_AMOUNT]]");
    }
    let account_code = parts[0].trim().to_string();
    let side = Side::parse(parts[1])
        .ok_or_else(|| anyhow!("invalid side '{}' in --line '{raw}'; use D or C", parts[1]))?;
    let amount = parse_eur(parts[2])?;

    let mut line = VoucherLineDraft {
        account_code,
        side,
        amount,
        description: None,
        vat_code: None,
        vat_rate: None,
        vat_amount: None,
    };

    if let Some(vc_raw) = parts.get(3).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let vc = vat_codes
            .get(vc_raw)
            .ok_or_else(|| anyhow!("unknown VAT code '{vc_raw}'"))?;
        let vat_amt = if let Some(va_raw) = parts.get(4).map(|s| s.trim()).filter(|s| !s.is_empty())
        {
            parse_eur(va_raw)?
        } else {
            vc.direction
                .signed_amount(side, compute_vat_from_net(amount, vc.rate))
        };
        line = line.with_vat(vc.code.clone(), vc.rate, vat_amt);
    }

    Ok(line)
}

/// Adds the commands for what is missing to an error that names the views of the desktop app.
fn finvoice_hint(e: ReportError) -> anyhow::Error {
    let ReportError::FinvoiceMissing(missing) = &e else {
        return e.into();
    };
    let mut hint = String::new();
    if !missing.seller.is_empty() {
        hint += "\nOmat tiedot: kirja org update <FILE> --street, --postal-code, --city, --iban, --bic, --einvoice-address, --einvoice-operator";
    }
    if missing.buyer.is_some() {
        hint += "\nAsiakas: kirja contact update <FILE> --id <ID> (tai contact add) --einvoice-address, --einvoice-operator";
    }
    anyhow!("{e}{hint}")
}

/// What the credit notes of an invoice have credited, what is still open and whether its payment
/// is booked more than once, for a list row.
fn invoice_tags(inv: &kirja_core::Invoice) -> String {
    let credited = match (inv.credited_gross.is_zero(), inv.status) {
        (_, InvoiceStatus::Issued)
            if inv.kind == InvoiceKind::Invoice && inv.open_gross != inv.total_gross =>
        {
            format!(" (open {} EUR)", format_fi_eur(inv.open_gross))
        }
        (true, _) | (_, InvoiceStatus::Issued) => String::new(),
        (false, _) => format!(" (credited {} EUR)", format_fi_eur(inv.credited_gross)),
    };
    if inv.is_paid_twice {
        let parts = inv.partial_payments.iter().filter(|p| !p.is_cancelled);
        let count = inv.booked_payment_count() + parts.count();
        format!("{credited} (paid {count} times)")
    } else {
        credited
    }
}

fn parse_invoice_line_arg(
    raw: &str,
    vat_codes: &std::collections::HashMap<String, kirja_core::VatCode>,
    default_sales_acc: &str,
    vat_registered: bool,
) -> Result<InvoiceLineInput> {
    // Format: DESCRIPTION|QTY|UNIT|UNIT_PRICE_NET[|VAT_CODE[|ACCOUNT]]
    let parts: Vec<&str> = raw.split('|').collect();
    if parts.len() < 4 || parts.len() > 6 {
        bail!(
            "invalid --line '{raw}'; expected DESCRIPTION|QTY|UNIT|UNIT_PRICE_NET[|VAT_CODE[|ACCOUNT]]"
        );
    }
    let description = parts[0].trim().to_string();
    let qty_clean = parts[1].trim().replace(',', ".");
    let quantity = Decimal::from_str(&qty_clean)
        .map_err(|_| anyhow!("invalid quantity '{}' in --line '{raw}'", parts[1]))?;
    let unit = parts[2].trim().to_string();
    let unit_price_net = parse_eur(parts[3])?;

    let (vat_code, vat_rate) = match parts.get(4).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(vc_raw) => {
            if let Some(vc) = vat_codes.get(vc_raw) {
                (Some(vc.code.clone()), vc.rate)
            } else {
                let rate_clean = vc_raw.trim_end_matches('%').trim().replace(',', ".");
                let parsed_rate = Decimal::from_str(&rate_clean).map_err(|_| {
                    anyhow!("unknown VAT code or rate '{vc_raw}' in --line '{raw}'")
                })?;
                (None, parsed_rate)
            }
        }
        None => {
            if vat_registered && vat_codes.contains_key("ALV255") {
                (Some("ALV255".to_string()), vat_codes["ALV255"].rate)
            } else if !vat_registered && vat_codes.contains_key("VEROTON") {
                (Some("VEROTON".to_string()), Decimal::ZERO)
            } else {
                (None, Decimal::ZERO)
            }
        }
    };

    let account_code = parts
        .get(5)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_sales_acc)
        .to_string();

    Ok(InvoiceLineInput {
        description,
        quantity,
        unit,
        unit_price_net,
        vat_code,
        vat_rate,
        account_code,
    })
}

fn read_bounded_file(path: &Path, max_bytes: usize, label: &str) -> Result<Vec<u8>> {
    // Check before opening so named pipes/FIFOs do not block indefinitely.
    let meta = std::fs::metadata(path)
        .with_context(|| format!("failed to stat {label} '{}'", path.display()))?;
    if !meta.is_file() {
        bail!("{label} '{}' is not a regular file", path.display());
    }
    if meta.len() > max_bytes as u64 {
        bail!(
            "{label} '{}' exceeds maximum allowed size ({} bytes > {} bytes)",
            path.display(),
            meta.len(),
            max_bytes
        );
    }
    let file = std::fs::File::open(path)
        .with_context(|| format!("failed to open {label} '{}'", path.display()))?;
    let mut bytes = Vec::with_capacity(meta.len().min(max_bytes as u64) as usize);
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {label} '{}'", path.display()))?;
    if bytes.len() > max_bytes {
        bail!(
            "{label} '{}' exceeded maximum allowed size ({max_bytes} bytes) while reading",
            path.display()
        );
    }
    Ok(bytes)
}

fn is_same_as_ledger(ledger_path: &Path, candidate: &Path) -> bool {
    let Ok(canon_ledger) = std::fs::canonicalize(ledger_path) else {
        return false;
    };
    let resolved_candidate = std::fs::canonicalize(candidate).ok().or_else(|| {
        let parent = candidate.parent()?;
        let parent_dir = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let canon_parent = std::fs::canonicalize(parent_dir).ok()?;
        Some(canon_parent.join(candidate.file_name()?))
    });
    let Some(cand) = resolved_candidate else {
        return false;
    };
    if cand == canon_ledger {
        return true;
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = canon_ledger.clone().into_os_string();
        sidecar.push(suffix);
        if cand == Path::new(&sidecar) {
            return true;
        }
    }
    false
}

fn validate_export_destination(ledger_path: &Path, output: &Path) -> Result<()> {
    if is_same_as_ledger(ledger_path, output) {
        bail!(
            "refusing to overwrite the active .kirja ledger file '{}'",
            output.display()
        );
    }
    if let Ok(meta) = std::fs::symlink_metadata(output) {
        if meta.file_type().is_symlink() {
            bail!(
                "refusing to write export through symbolic link '{}'",
                output.display()
            );
        }
        if meta.is_dir() {
            bail!("export path '{}' is a directory", output.display());
        }
    }
    Ok(())
}

fn write_export_file(
    ledger_path: &Path,
    output: &Path,
    bytes: &[u8],
    restricted: bool,
) -> Result<()> {
    let _ = restricted;
    validate_export_destination(ledger_path, output)?;
    #[cfg(unix)]
    let existing_mode: Option<u32> = std::fs::symlink_metadata(output)
        .ok()
        .filter(|meta| meta.file_type().is_file())
        .map(|meta| {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o777
        });
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut tmp_path = None;
    let mut tmp_file = None;
    for attempt in 0u32..32 {
        let candidate = parent.join(format!(".kirja-export-{pid}-{nanos}-{attempt}.tmp"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if restricted || existing_mode.is_some() {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(f) => {
                tmp_path = Some(candidate);
                tmp_file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "failed to create temporary export file in '{}'",
                        parent.display()
                    )
                });
            }
        }
    }
    let (tmp_path, mut tmp_file) = match (tmp_path, tmp_file) {
        (Some(p), Some(f)) => (p, f),
        _ => bail!(
            "failed to allocate temporary export file in '{}'",
            parent.display()
        ),
    };
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if restricted {
                tmp_file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            } else if let Some(mode) = existing_mode {
                tmp_file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            }
        }
        tmp_file.write_all(bytes)?;
        tmp_file.sync_all()?;
        drop(tmp_file);
        if let Ok(meta) = std::fs::symlink_metadata(output) {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "destination became a symbolic link",
                ));
            }
        }
        std::fs::rename(&tmp_path, output)?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e).with_context(|| format!("failed to write '{}'", output.display()));
    }
    Ok(())
}

fn read_capture_for_cli(path: &Path) -> Result<Capture> {
    // Checked before opening: opening a named pipe would block.
    if !std::fs::metadata(path)
        .context("failed to read the file")?
        .is_file()
    {
        bail!("not a regular file");
    }
    // One byte over the limit is enough for `decode` to refuse the file as too large.
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_PACKAGE_BYTES as u64 + 1).read_to_end(&mut bytes))
        .context("failed to read the file")?;
    Ok(Capture::decode(&bytes)?)
}

fn read_receipt_for_cli(path: &Path) -> Result<(String, ReceiptMimeType, Vec<u8>)> {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("invalid receipt filename '{}'", path.display()))?
        .to_string();
    let mime = ReceiptMimeType::from_filename(&filename)?;
    let bytes = read_bounded_file(path, kirja_core::MAX_RECEIPT_BYTES, "receipt")?;
    mime.validate_content(&filename, &bytes)?;
    Ok((filename, mime, bytes))
}

fn attach_receipt_file(
    store: &mut LedgerStore,
    voucher_id: &str,
    path: &Path,
) -> Result<kirja_core::ReceiptMeta> {
    let (filename, mime, bytes) = read_receipt_for_cli(path)?;
    Ok(store.store_and_attach_receipt(voucher_id, &filename, mime, &bytes)?)
}

fn print_accounts_table(file: &Path, all: bool) -> Result<()> {
    let store = LedgerStore::open(file)?;
    for acc in store.list_accounts()? {
        if !all && acc.is_heading {
            continue;
        }
        let kind = if acc.is_heading {
            "HEADING"
        } else {
            acc.account_type.as_str()
        };
        let status = if acc.is_active { "" } else { " [INACTIVE]" };
        println!(
            "{:<8} {:<10} {:<44} {}{}",
            acc.code,
            kind,
            printable(&acc.name),
            acc.default_vat_code.as_deref().unwrap_or(""),
            status
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn a_statement_matched_with_a_mark_that_is_gone_is_not_booked() {
        let mut store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Testi Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: day("2026-01-01"),
            fiscal_year_end: day("2026-12-31"),
        })
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let amount = rust_decimal::Decimal::from(5);
        let draft = VoucherDraft {
            fiscal_year_id: fy.clone(),
            series_code: "MU".into(),
            entry_date: day("2026-02-12"),
            description: "Kahvila".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("4000", amount),
                VoucherLineDraft::credit("1910", amount),
            ],
        };
        let row = kirja_core::StatementRow::from_draft(&draft, "1910", false, "Kahvila").unwrap();
        let booked = store.commit_voucher(draft.clone()).unwrap();
        let found = store
            .possible_duplicates(std::slice::from_ref(&row))
            .unwrap();
        assert_eq!(found.len(), 1);
        // Another program reverses the voucher after the statement was matched.
        store
            .reverse_voucher(&booked.id, day("2026-02-12"), None, None)
            .unwrap();
        for (skip_duplicates, force) in [(false, false), (true, false), (false, true)] {
            let flags = DuplicateArgs {
                skip_duplicates,
                force,
            };
            let item = StatementVoucher {
                draft: draft.clone(),
                invoice: None,
                payroll: None,
                bank_row: Some(row.clone()),
            };
            let choice = flags.choice(found.clone());
            let err =
                commit_statement(&mut store, vec![Some(item)], &[], choice, |_| String::new());
            let err = err.unwrap_err().to_string();
            assert!(err.contains("Run the command again"), "{err}");
        }
        assert_eq!(store.list_vouchers(&fy, None, None).unwrap().len(), 2);
    }

    #[test]
    fn init_defaults_to_the_calendar_year_of_today() {
        for (today, year) in [("2026-12-31", 2026), ("2027-01-01", 2027)] {
            assert_eq!(
                first_fiscal_year(None, None, None, day(today)).unwrap(),
                (
                    format!("Tilikausi {year}"),
                    day(&format!("{year}-01-01")),
                    day(&format!("{year}-12-31"))
                )
            );
        }
    }

    #[test]
    fn init_fills_in_the_year_of_the_given_dates() {
        let today = day("2027-01-01");
        let year_2025 = (
            "Tilikausi 2025".to_string(),
            day("2025-01-01"),
            day("2025-12-31"),
        );
        for (start, end) in [
            (Some("2025-01-01"), None),
            (None, Some("2025-12-31")),
            (Some("2025-01-01"), Some("2025-12-31")),
        ] {
            assert_eq!(
                first_fiscal_year(None, start.map(day), end.map(day), today).unwrap(),
                year_2025
            );
        }
        let (name, start, end) = first_fiscal_year(
            Some("1. tilikausi".to_string()),
            Some(day("2026-07-01")),
            Some(day("2027-06-30")),
            today,
        )
        .unwrap();
        assert_eq!(
            (name.as_str(), start, end),
            ("1. tilikausi", day("2026-07-01"), day("2027-06-30"))
        );
    }
}
