use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use chrono::NaiveDate;
use clap::{Parser, Subcommand, ValueEnum};
use kirja_core::{
    compute_vat_from_net, format_fi_eur, parse_eur, PeriodStatus, ReceiptMimeType, Side,
    TemplateKind, VoucherDraft, VoucherLineDraft,
};
use kirja_import::{parse_camt053, parse_tlk_bytes, CamtMappingRule};
use kirja_reports::{
    build_alv_laskelma, generate_report_json, generate_report_pdf, generate_report_text, ReportKind,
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
}

impl From<CliTemplate> for TemplateKind {
    fn from(value: CliTemplate) -> Self {
        match value {
            CliTemplate::Liikekirjuri => TemplateKind::Liikekirjuri,
            CliTemplate::Yhdistys => TemplateKind::Yhdistys,
            CliTemplate::AsuntoOy => TemplateKind::AsuntoOy,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ReportFormat {
    Text,
    Json,
    Pdf,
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

    /// Create, reverse, or list immutable vouchers (tositteet)
    Voucher {
        #[command(subcommand)]
        action: VoucherCommands,
    },

    /// List the chart of accounts (tilikartta)
    Accounts {
        file: PathBuf,
        /// Include structural headings
        #[arg(long)]
        all: bool,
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

                let v = store.commit_voucher(VoucherDraft {
                    fiscal_year_id: fy_id,
                    series_code: series,
                    entry_date: date,
                    description: desc,
                    reference,
                    corrects_voucher_id: None,
                    lines: parsed_lines,
                })?;

                for rpath in receipts {
                    attach_receipt_file(&mut store, &v.id, &rpath)?;
                }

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
        },

        Commands::Accounts { file, all } => {
            let store = LedgerStore::open(&file)?;
            for acc in store.list_accounts()? {
                if !all && acc.is_heading {
                    continue;
                }
                let kind = if acc.is_heading {
                    "HEADING"
                } else {
                    acc.account_type.as_str()
                };
                println!(
                    "{:<8} {:<10} {:<44} {}",
                    acc.code,
                    kind,
                    acc.name,
                    acc.default_vat_code.as_deref().unwrap_or("")
                );
            }
        }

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

fn attach_receipt_file(
    store: &mut LedgerStore,
    voucher_id: &str,
    path: &Path,
) -> Result<kirja_core::ReceiptMeta> {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("invalid receipt filename '{}'", path.display()))?;
    let mime = ReceiptMimeType::from_filename(filename)?;
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read receipt '{}'", path.display()))?;
    Ok(store.store_and_attach_receipt(voucher_id, filename, mime, &bytes)?)
}
