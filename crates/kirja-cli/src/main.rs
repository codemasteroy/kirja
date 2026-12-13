use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand, ValueEnum};
use kirja_core::{
    compute_vat_from_net, format_fi_eur, parse_eur, Account, AccountType, PeriodStatus,
    ReceiptMimeType, ReportGroup, Side, StagedVoucherInput, StagedVoucherStatus, TemplateKind,
    ValidationContext, VoucherDraft, VoucherLineDraft,
};
use kirja_import::{
    inspect_csv_bytes, parse_camt053, parse_csv_statement_bytes, parse_delimiter_spec,
    parse_tlk_bytes, resolve_column_spec, CamtMappingRule, CsvImportDefaults,
};
use kirja_mcp::{build_client_config_json, run_stdio_server, McpServerConfig};
use kirja_reports::{
    build_alv_laskelma, generate_audit_package_zip, generate_report_json, generate_report_pdf,
    generate_report_text, generate_voucher_pdf, generate_vouchers_csv, ReportKind,
};
use kirja_storage::{InitLedgerParams, LedgerStore, OpenNewFiscalYearParams};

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
        /// Finnish Business ID (Y-tunnus), e.g. 1234567-8
        #[arg(long)]
        business_id: Option<String>,
        /// Domicile (Kotipaikka), e.g. Helsinki
        #[arg(long)]
        domicile: Option<String>,
        /// Finnish chart-of-accounts template
        #[arg(long, value_enum, default_value_t = CliTemplate::Liikekirjuri)]
        template: CliTemplate,
        /// Fiscal year display name
        #[arg(long, default_value = "Tilikausi 2026")]
        fy_name: String,
        /// Fiscal year start date (YYYY-MM-DD)
        #[arg(long, default_value = "2026-01-01")]
        fy_start: NaiveDate,
        /// Fiscal year end date (YYYY-MM-DD)
        #[arg(long, default_value = "2026-12-31")]
        fy_end: NaiveDate,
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
        /// Voucher series code assigned to imported documents
        #[arg(long, default_value = "MU")]
        series: String,
    },

    /// Parse and optionally commit an ISO 20022 CAMT.053 XML bank statement
    ImportCamt {
        /// Target .kirja file path
        file: PathBuf,
        /// Source CAMT.053 XML file path
        #[arg(long)]
        input: PathBuf,
        /// Target fiscal year ID (defaults to first open fiscal year)
        #[arg(long)]
        fy: Option<String>,
        /// Bank account code in the chart of accounts
        #[arg(long, default_value = "1910")]
        bank_account: String,
        /// Default contra/suspense account when no mapping rule matches
        #[arg(long, default_value = "2990")]
        default_contra: String,
        /// Voucher series code
        #[arg(long, default_value = "PA")]
        series: String,
        /// Mapping rule in `keyword=account_code` format (repeatable)
        #[arg(long = "rule")]
        rules: Vec<String>,
        /// Commit parsed vouchers to the ledger (omit for dry-run preview)
        #[arg(long)]
        commit: bool,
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
        /// Equity account code for prior-year profit/loss (defaults to 2280 / 2250 / 2010)
        #[arg(long)]
        retained_earnings: Option<String>,
        /// Create an empty period without carrying forward closing balances
        #[arg(long)]
        no_carry_forward: bool,
    },

    /// Irreversibly lock a fiscal year (tilikausi)
    LockPeriod {
        file: PathBuf,
        #[arg(long)]
        fy: Option<String>,
    },

    /// Irreversibly lock a VAT reporting period (ALV-verokausi)
    LockVat {
        file: PathBuf,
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
    Report {
        file: PathBuf,
        /// Report type: paivakirja, paakirja, tuloslaskelma, tase, alv
        #[arg(long = "type")]
        report_type: String,
        /// Output format: text, json, or offline embedded Typst pdf
        #[arg(long, value_enum, default_value_t = ReportFormat::Text)]
        format: ReportFormat,
        /// Output file path (required for pdf, optional for text/json)
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Fiscal year ID (defaults to first fiscal year)
        #[arg(long)]
        fy: Option<String>,
        /// Inclusive period start date (YYYY-MM-DD)
        #[arg(long)]
        start: Option<NaiveDate>,
        /// Inclusive period end date (YYYY-MM-DD)
        #[arg(long)]
        end: Option<NaiveDate>,
    },

    /// Export a complete fiscal-year audit package ZIP (5 PDFs, CSV/JSON data, integrity report, & SHA-256 receipts)
    ExportAudit {
        file: PathBuf,
        /// Output ZIP archive path
        #[arg(long, short)]
        output: PathBuf,
        /// Fiscal year ID (defaults to latest open fiscal year)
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
    /// Target fiscal year ID (defaults to latest open fiscal year)
    #[arg(long)]
    fy: Option<String>,
    /// Voucher series code
    #[arg(long, default_value = "PA")]
    series: String,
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
    /// Default VAT percentage applied to transactions (e.g. 0, 10, 14, 24, 25.5)
    #[arg(long, default_value = "0")]
    vat_rate: String,
    /// Mapping rule in `keyword=account_code` format (repeatable)
    #[arg(long = "rule")]
    rules: Vec<String>,
    /// Commit parsed vouchers to the ledger (omit for dry-run preview)
    #[arg(long)]
    commit: bool,
}

#[derive(Debug, Subcommand)]
enum VoucherCommands {
    /// Commit a new balanced voucher
    Add {
        file: PathBuf,
        #[arg(long)]
        date: NaiveDate,
        #[arg(long, default_value = "MU")]
        series: String,
        #[arg(long)]
        desc: String,
        #[arg(long = "ref")]
        reference: Option<String>,
        #[arg(long)]
        fy: Option<String>,
        /// Posting line in `ACCOUNT:D|C:AMOUNT[:VAT_CODE[:VAT_AMOUNT]]` format (repeatable)
        #[arg(long = "line", required = true)]
        lines: Vec<String>,
        /// Optional receipt files (PDF/JPEG/PNG) to store & attach
        #[arg(long = "receipt")]
        receipts: Vec<PathBuf>,
    },

    /// Create an explicit reversing voucher (korjaustosite) referencing an existing voucher
    Reverse {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        date: NaiveDate,
        #[arg(long, default_value = "KO")]
        series: String,
        #[arg(long)]
        desc: Option<String>,
    },

    /// List committed vouchers
    List {
        file: PathBuf,
        #[arg(long)]
        fy: Option<String>,
    },

    /// Export a single committed voucher (*tosite*) as an offline Typst PDF
    Pdf {
        file: PathBuf,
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
        #[arg(long, default_value = "MU")]
        series: String,
        #[arg(long)]
        desc: String,
        #[arg(long = "ref")]
        reference: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long, default_value = "cli")]
        source: String,
        #[arg(long)]
        fy: Option<String>,
        /// Posting line in `ACCOUNT:D|C:AMOUNT[:VAT_CODE[:VAT_AMOUNT]]` format (repeatable)
        #[arg(long = "line", required = true)]
        lines: Vec<String>,
        /// Optional receipt files (PDF/JPEG/PNG) to attach to the staging draft
        #[arg(long = "receipt")]
        receipts: Vec<PathBuf>,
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
        /// Commit all pending drafts in the selected fiscal year
        #[arg(long, conflicts_with = "id")]
        all: bool,
        #[arg(long)]
        fy: Option<String>,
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
        #[arg(long)]
        voucher: String,
        #[arg(long)]
        input: PathBuf,
    },
    /// List receipts attached to a voucher
    List {
        file: PathBuf,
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

fn main() -> Result<()> {
    let cli = Cli::parse();
    run_cli(cli)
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
        } => {
            let store = LedgerStore::create(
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
            let fy = &store.list_fiscal_years()?[0];
            let acc_count = store.list_accounts()?.len();
            println!(
                "Initialized '{}' ({} accounts, fiscal year '{}' [{}..={}])",
                file.display(),
                acc_count,
                fy.name,
                fy.start_date,
                fy.end_date
            );
        }

        Commands::ImportTlk {
            file,
            input,
            create,
            series,
        } => {
            let bytes = std::fs::read(&input)
                .with_context(|| format!("failed to read TLK file '{}'", input.display()))?;
            let tlk = parse_tlk_bytes(&bytes)?;

            let mut store = if create && !file.exists() {
                LedgerStore::create(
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
                )?
            } else {
                LedgerStore::open(&file)?
            };

            let accounts = tlk.to_kirja_accounts();
            for acc in &accounts {
                store.upsert_account(acc)?;
            }

            let fy = store
                .list_fiscal_years()?
                .into_iter()
                .find(|f| f.start_date <= tlk.start_date && f.end_date >= tlk.end_date)
                .map(Ok)
                .unwrap_or_else(|| {
                    store.create_fiscal_year(&tlk.title, tlk.start_date, tlk.end_date)
                })?;

            let drafts = tlk.to_voucher_drafts(&fy.id, &series);
            let mut committed = 0usize;
            for draft in drafts {
                store.commit_voucher(draft)?;
                committed += 1;
            }
            println!(
                "Imported Tappio .tlk '{}' -> '{}' ({} accounts upserted, {} vouchers committed into fiscal year '{}')",
                input.display(),
                file.display(),
                accounts.len(),
                committed,
                fy.name
            );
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
        } => {
            let xml = std::fs::read_to_string(&input)
                .with_context(|| format!("failed to read CAMT.053 file '{}'", input.display()))?;
            let stmt = parse_camt053(&xml)?;
            let mut store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id(&store, fy.as_deref())?;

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

            let drafts = stmt.to_voucher_drafts(
                &fy_id,
                &series,
                &bank_account,
                &default_contra,
                &parsed_rules,
            );

            println!(
                "CAMT.053 Statement {:?} | IBAN: {:?} | {} booked entries -> {} vouchers",
                stmt.statement_id,
                stmt.account_iban,
                stmt.entries.len(),
                drafts.len()
            );

            if commit {
                for draft in drafts {
                    let v = store.commit_voucher(draft)?;
                    println!(
                        "  Committed {} ({}) {} — {} €",
                        v.display_number(),
                        v.entry_date,
                        v.description,
                        format_fi_eur(v.total_debit())
                    );
                }
            } else {
                for d in &drafts {
                    let sum: rust_decimal::Decimal = d
                        .lines
                        .iter()
                        .filter(|l| l.side == Side::Debit)
                        .map(|l| l.amount)
                        .sum();
                    println!(
                        "  [DRY-RUN] {} | {} | {} € | D:{} / C:{}",
                        d.entry_date,
                        d.description,
                        format_fi_eur(sum),
                        d.lines[0].account_code,
                        d.lines[1].account_code
                    );
                }
                println!(
                    "Re-run with --commit to write these vouchers to '{}'.",
                    file.display()
                );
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
            } = *args;
            let bytes = std::fs::read(&input)
                .with_context(|| format!("failed to read CSV file '{}'", input.display()))?;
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
                println!("Suggested mapping: {:?}", info.suggested_mapping);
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

            let default_vat_rate =
                parse_eur(&vat_rate).with_context(|| format!("invalid --vat-rate '{vat_rate}'"))?;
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
                bank_account,
                credit_account,
                debit_account,
                vat_debit_account,
                vat_credit_account,
                default_vat_rate,
                rules: parsed_rules,
            };
            let events = stmt.to_staging_events(&defaults);

            let mut store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id(&store, fy.as_deref())?;
            let vat_codes = store.list_vat_codes()?;

            let mut drafts = Vec::with_capacity(events.len());
            for ev in &events {
                drafts.push(ev.to_voucher_draft(&fy_id, &series, &vat_codes)?);
            }

            println!(
                "CSV Statement '{}' ({}, delim='{}') | {} parsed entries ({} skipped) -> {} vouchers",
                input.display(),
                stmt.encoding,
                if stmt.delimiter == '\t' {
                    "\\t".to_string()
                } else {
                    stmt.delimiter.to_string()
                },
                stmt.entries.len(),
                stmt.skipped_rows.len(),
                drafts.len()
            );

            for sk in &stmt.skipped_rows {
                println!(
                    "  [SKIPPED row {}] {} ({})",
                    sk.row_number, sk.reason, sk.raw_preview
                );
            }

            if commit {
                // Pre-validate every voucher before committing any so no partial batch is written
                let fy_obj = store.get_fiscal_year(&fy_id)?;
                let accounts: std::collections::HashMap<_, _> = store
                    .list_accounts()?
                    .into_iter()
                    .map(|a| (a.code.clone(), a))
                    .collect();
                let vat_map: std::collections::HashMap<_, _> = vat_codes
                    .iter()
                    .cloned()
                    .map(|v| (v.code.clone(), v))
                    .collect();
                let vat_periods = store.list_vat_periods(&fy_id)?;
                let ctx = ValidationContext {
                    fiscal_year: &fy_obj,
                    accounts: &accounts,
                    vat_codes: &vat_map,
                    vat_periods: &vat_periods,
                };
                for (i, d) in drafts.iter().enumerate() {
                    d.clone().validate(&ctx).with_context(|| {
                        format!("validation failed for CSV row {}", events[i].row_number)
                    })?;
                }

                for draft in drafts {
                    let v = store.commit_voucher(draft)?;
                    println!(
                        "  Committed {} ({}) {} — {} €",
                        v.display_number(),
                        v.entry_date,
                        v.description,
                        format_fi_eur(v.total_debit())
                    );
                }
            } else {
                for (ev, d) in events.iter().zip(drafts.iter()) {
                    let sum: rust_decimal::Decimal = d
                        .lines
                        .iter()
                        .filter(|l| l.side == Side::Debit)
                        .map(|l| l.amount)
                        .sum();
                    println!(
                        "  [DRY-RUN] {} | {} | {} € | ALV {}% | Lähde(C):{} -> Kohde(D):{}{}",
                        ev.entry_date,
                        ev.description,
                        format_fi_eur(sum),
                        ev.vat_rate,
                        ev.source_account,
                        ev.target_account,
                        ev.vat_account
                            .as_deref()
                            .map(|a| format!(" (ALV-tili:{a})"))
                            .unwrap_or_default()
                    );
                }
                println!(
                    "Re-run with --commit to write these vouchers to '{}'.",
                    file.display()
                );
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
            } => {
                let mut store = LedgerStore::open(&file)?;
                let fy_id = resolve_fy_id(&store, fy.as_deref())?;
                let vat_codes: std::collections::HashMap<_, _> = store
                    .list_vat_codes()?
                    .into_iter()
                    .map(|v| (v.code.clone(), v))
                    .collect();

                let mut parsed_lines = Vec::with_capacity(lines.len());
                for raw in &lines {
                    parsed_lines.push(parse_line_spec(raw, &vat_codes)?);
                }

                let mut prepared_receipts = Vec::with_capacity(receipts.len());
                for rpath in &receipts {
                    prepared_receipts.push(read_receipt_for_cli(rpath)?);
                }

                let (v, _) = store.commit_voucher_with_receipts(
                    VoucherDraft {
                        fiscal_year_id: fy_id,
                        series_code: series,
                        entry_date: date,
                        description: desc,
                        reference,
                        corrects_voucher_id: None,
                        lines: parsed_lines,
                    },
                    &prepared_receipts,
                )?;

                println!(
                    "Committed voucher {} (id={}) on {} — {} €",
                    v.display_number(),
                    v.id,
                    v.entry_date,
                    format_fi_eur(v.total_debit())
                );
            }

            VoucherCommands::Reverse {
                file,
                id,
                date,
                series,
                desc,
            } => {
                let mut store = LedgerStore::open(&file)?;
                let rev = store.reverse_voucher(&id, date, Some(&series), desc)?;
                println!(
                    "Committed correcting voucher {} (id={}) reversing {} on {}",
                    rev.display_number(),
                    rev.id,
                    id,
                    rev.entry_date
                );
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
                    println!(
                        "{:<10} {:<10} {:<14} {:<38} {:>12}",
                        v.display_number(),
                        v.entry_date,
                        &v.id[..v.id.len().min(12)],
                        v.description,
                        format_fi_eur(v.total_debit())
                    );
                }
            }

            VoucherCommands::Pdf { file, id, output } => {
                let store = LedgerStore::open(&file)?;
                let pdf = generate_voucher_pdf(&store, &id)?;
                std::fs::write(&output, &pdf)?;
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
                    created.name,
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
                    .ok_or_else(|| anyhow!("unknown account code '{code}'"))?;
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
                    updated.name,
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
                let meta = attach_receipt_file(&mut store, &voucher, &input)?;
                println!(
                    "Attached receipt '{}' (id={}, sha256={}, {} bytes) to voucher {}",
                    meta.filename, meta.id, meta.sha256_hex, meta.byte_size, voucher
                );
            }
            ReceiptCommands::List { file, voucher } => {
                let store = LedgerStore::open(&file)?;
                for r in store.list_voucher_receipts(&voucher)? {
                    println!(
                        "{} | {} ({}, {} bytes) | sha256:{}",
                        r.id, r.filename, r.mime_type, r.byte_size, r.sha256_hex
                    );
                }
            }
            ReceiptCommands::Export { file, id, output } => {
                let store = LedgerStore::open(&file)?;
                let receipt = store.get_receipt(&id)?;
                std::fs::write(&output, &receipt.content).with_context(|| {
                    format!("failed to write receipt to '{}'", output.display())
                })?;
                println!(
                    "Exported receipt '{}' ({}, {} bytes, sha256:{}) to {}",
                    receipt.meta.filename,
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
            let carry_from = if no_carry_forward {
                None
            } else if from_fy.is_some() {
                from_fy
            } else {
                store.list_fiscal_years()?.last().map(|f| f.id.clone())
            };

            let opened = store.open_new_fiscal_year(OpenNewFiscalYearParams {
                name,
                start_date: start,
                end_date: end,
                carry_forward_from_fy_id: carry_from,
                retained_earnings_account: retained_earnings,
            })?;

            if let Some(ref ov) = opened.opening_voucher {
                println!(
                    "Started new fiscal year '{}' (id={}, {}..={}) with opening voucher {} ({} €).",
                    opened.fiscal_year.name,
                    opened.fiscal_year.id,
                    opened.fiscal_year.start_date,
                    opened.fiscal_year.end_date,
                    ov.display_number(),
                    format_fi_eur(ov.total_debit())
                );
            } else {
                println!(
                    "Started new fiscal year '{}' (id={}, {}..={}) with no opening balances.",
                    opened.fiscal_year.name,
                    opened.fiscal_year.id,
                    opened.fiscal_year.start_date,
                    opened.fiscal_year.end_date
                );
            }
        }

        Commands::LockPeriod { file, fy } => {
            let store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id(&store, fy.as_deref())?;
            let locked = store.lock_fiscal_year(&fy_id)?;
            println!(
                "Locked fiscal year '{}' ({}) at {:?}",
                locked.name, locked.id, locked.locked_at
            );
        }

        Commands::LockVat {
            file,
            fy,
            start,
            end,
        } => {
            let store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id(&store, fy.as_deref())?;
            let alv = build_alv_laskelma(&store, &fy_id, Some(start), Some(end))?;
            let lock = store.lock_vat_period(&fy_id, start, end, Some(alv.net_vat_payable))?;
            println!(
                "Locked VAT period {}..={} (id={}), net VAT payable: {} €",
                lock.start_date,
                lock.end_date,
                lock.id,
                format_fi_eur(alv.net_vat_payable)
            );
        }

        Commands::Check { file, json } => {
            let store = LedgerStore::open(&file)?;
            let report = store.verify_integrity()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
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
                    eprintln!("  [{}] {}", issue.check, issue.message);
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
            format,
            output,
            fy,
            start,
            end,
        } => {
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
                    std::fs::write(&out_path, &pdf_bytes)?;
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
                        std::fs::write(&out_path, &txt)?;
                        println!(
                            "Wrote {} report to '{}'",
                            kind.fi_title(),
                            out_path.display()
                        );
                    } else {
                        print!("{txt}");
                    }
                }
                ReportFormat::Json => {
                    let js = generate_report_json(&store, &fy_id, kind, start, end)?;
                    if let Some(out_path) = output {
                        std::fs::write(&out_path, &js)?;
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
                        std::fs::write(&out_path, &csv)?;
                        println!("Wrote {} CSV to '{}'", kind.fi_title(), out_path.display());
                    } else {
                        print!("{csv}");
                    }
                }
            }
        }

        Commands::ExportAudit { file, output, fy } => {
            let store = LedgerStore::open(&file)?;
            let fy_id = resolve_fy_id(&store, fy.as_deref())?;
            let (zip_bytes, summary) = generate_audit_package_zip(&store, &fy_id)?;
            std::fs::write(&output, &zip_bytes)?;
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
                let fy_id = resolve_fy_id(&store, fy.as_deref())?;
                let vat_map: std::collections::HashMap<_, _> = store
                    .list_vat_codes()?
                    .into_iter()
                    .map(|v| (v.code.clone(), v))
                    .collect();

                let mut parsed_lines = Vec::with_capacity(lines.len());
                for raw in &lines {
                    parsed_lines.push(parse_line_spec(raw, &vat_map)?);
                }

                let draft = store.create_staged_voucher(StagedVoucherInput {
                    fiscal_year_id: fy_id,
                    series_code: series,
                    entry_date: date,
                    description: desc,
                    reference,
                    corrects_voucher_id: None,
                    source: Some(source),
                    notes,
                    lines: parsed_lines,
                })?;

                for rpath in &receipts {
                    let filename = rpath
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or_else(|| anyhow!("invalid receipt filename '{}'", rpath.display()))?;
                    let mime = ReceiptMimeType::from_filename(filename)?;
                    let bytes = std::fs::read(rpath)
                        .with_context(|| format!("failed to read receipt '{}'", rpath.display()))?;
                    let meta = store.attach_staged_receipt(&draft.id, filename, mime, &bytes)?;
                    println!(
                        "  Attached staged receipt '{}' (SHA-256: {})",
                        meta.filename, meta.sha256_hex
                    );
                }

                let validation_status =
                    match store.validate_voucher_draft(&draft.to_voucher_draft()) {
                        Ok(()) => "READY".to_string(),
                        Err(e) => format!("NEEDS REVIEW ({e})"),
                    };
                println!(
                    "Saved staging draft {} [{}] ({}) {} — Debet {} € / Kredit {} € [{}]",
                    draft.id,
                    draft.series_code,
                    draft.entry_date,
                    draft.description,
                    format_fi_eur(draft.total_debit()),
                    format_fi_eur(draft.total_credit()),
                    validation_status
                );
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
                let drafts = store.list_staged_vouchers(fy.as_deref(), status)?;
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
                                match store.validate_voucher_draft(&d.to_voucher_draft()) {
                                    Ok(()) => "PENDING (READY)".to_string(),
                                    Err(e) => format!("PENDING (INVALID: {e})"),
                                }
                            }
                        };
                        let src = d.source.as_deref().unwrap_or("-");
                        println!(
                            "{} | {} | {} | {} | D: {} € / C: {} € | src={} | receipts={} | {}",
                            d.id,
                            d.entry_date,
                            d.series_code,
                            d.description,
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
                    StagedVoucherStatus::Pending => {
                        store.validate_voucher_draft(&draft.to_voucher_draft())
                    }
                };
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "staged_voucher": draft,
                            "receipts": receipts,
                            "valid": validation.is_ok(),
                            "validation_error": validation.err().map(|e| e.to_string()),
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
                    println!("  Description: {}", draft.description);
                    if let Some(ref r) = draft.reference {
                        println!("  Reference:   {r}");
                    }
                    if let Some(ref s) = draft.source {
                        println!("  Source:      {s}");
                    }
                    if let Some(ref n) = draft.notes {
                        println!("  Notes:       {n}");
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
                                .map(|d| format!(" — {d}"))
                                .unwrap_or_default()
                        );
                    }
                    if !receipts.is_empty() {
                        println!("  Staged receipts:");
                        for r in &receipts {
                            println!(
                                "    {} ({}, {} bytes, SHA-256: {})",
                                r.filename, r.mime_type, r.byte_size, r.sha256_hex
                            );
                        }
                    }
                    match validation {
                        Ok(()) => println!("  Validation:  OK (ready to commit)"),
                        Err(e) => println!("  Validation:  FAILED ({e})"),
                    }
                }
            }

            DraftCommands::Commit { file, id, all, fy } => {
                let mut store = LedgerStore::open(&file)?;
                if all {
                    let fy_id = resolve_fy_id(&store, fy.as_deref())?;
                    let pending = store
                        .list_staged_vouchers(Some(&fy_id), Some(StagedVoucherStatus::Pending))?;
                    if pending.is_empty() {
                        println!("No pending staging drafts to commit.");
                    } else {
                        for d in pending {
                            let v = store.commit_staged_voucher(&d.id)?;
                            println!(
                                "Committed draft {} -> {} ({}) {} — {} €",
                                d.id,
                                v.display_number(),
                                v.entry_date,
                                v.description,
                                format_fi_eur(v.total_debit())
                            );
                        }
                    }
                } else {
                    let draft_id = id.ok_or_else(|| anyhow!("--id or --all is required"))?;
                    let v = store.commit_staged_voucher(&draft_id)?;
                    println!(
                        "Committed draft {} -> {} ({}) {} — {} € (id: {})",
                        draft_id,
                        v.display_number(),
                        v.entry_date,
                        v.description,
                        format_fi_eur(v.total_debit()),
                        v.id
                    );
                }
            }

            DraftCommands::Delete { file, id } => {
                let mut store = LedgerStore::open(&file)?;
                store.delete_staged_voucher(&id)?;
                println!("Deleted pending staging draft '{id}'.");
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
    }
    Ok(())
}

fn resolve_fy_id(store: &LedgerStore, explicit: Option<&str>) -> Result<String> {
    if let Some(id) = explicit {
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
            compute_vat_from_net(amount, vc.rate)
        };
        line = line.with_vat(vc.code.clone(), vc.rate, vat_amt);
    }

    Ok(line)
}

fn read_receipt_for_cli(path: &Path) -> Result<(String, ReceiptMimeType, Vec<u8>)> {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("invalid receipt filename '{}'", path.display()))?
        .to_string();
    let mime = ReceiptMimeType::from_filename(&filename)?;
    let meta = std::fs::metadata(path)
        .with_context(|| format!("failed to stat receipt '{}'", path.display()))?;
    if !meta.is_file() {
        bail!("receipt path '{}' is not a regular file", path.display());
    }
    if meta.len() > kirja_core::MAX_RECEIPT_BYTES as u64 {
        bail!(
            "receipt '{}' is too large ({} bytes; max {} bytes)",
            path.display(),
            meta.len(),
            kirja_core::MAX_RECEIPT_BYTES
        );
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read receipt '{}'", path.display()))?;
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
            acc.name,
            acc.default_vat_code.as_deref().unwrap_or(""),
            status
        );
    }
    Ok(())
}
