use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use std::str::FromStr;

use chrono::{DateTime, Local, NaiveDate, Utc};
use kirja_capture::{Capture, LineSuggester, SuggestedLine, MAX_PACKAGE_BYTES};
use kirja_core::{
    build_epc_sepa_qr_payload, build_virtual_barcode, encode_code128c, encode_qr_matrix,
    format_reference_display, generate_invoice_reference, normalize_reference, parse_eur,
    vat_of_line, Account, AccountType, Contact, ContactInput, FiscalYear, IntegrityCheckReport,
    Invoice, InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLanguage, InvoiceLineInput,
    Organization, OrganizationBillingUpdate, PayrollPaymentMatch, PeriodLock, PeriodStatus,
    PossibleDuplicate, ReceiptMeta, ReceiptMimeType, ReceivablesSummary, ReferenceFormat,
    ReportGroup, ReportTemplate, Side, StagedReceiptMeta, StagedVoucher, StagedVoucherInput,
    StagedVoucherStatus, TemplateKind, TravelCalculation, TravelClaimInput, VatCode, VatLine,
    Voucher, VoucherDraft, VoucherLineDraft, VoucherSeries, MAX_RECEIPT_BYTES,
};
use kirja_import::{
    annotate_csv_events_with_open_invoices, annotate_csv_events_with_payroll, check_csv_vat_rates,
    csv_statement_rows, inspect_csv_bytes, mark_csv_duplicates, parse_camt053, parse_csv_amount,
    parse_csv_statement_bytes, parse_delimiter_spec, parse_tlk_bytes,
    suggest_accounts_from_history, CamtDirection, CamtMappingRule, CsvColumnMapping,
    CsvImportDefaults, CsvInspection, CsvSkippedRow, CsvStagingEvent, TlkImportOptions,
    TlkReviewAction, TlkReviewPlan, TlkSkippedDocument, TlkSortOrder, TLK_OPENING_REFERENCE,
};
use kirja_reports::{
    build_own_report, create_travel_claim_draft, finalize_seen_invoice_with_pdf,
    generate_audit_package_zip, generate_invoice_finvoice_xml, generate_invoice_pdf,
    generate_report_json, generate_report_pdf, generate_report_text, generate_voucher_pdf,
    generate_vouchers_csv, import_capture, render_own_report_csv, render_own_report_pdf,
    render_own_report_text, suggest_travel_accounts, AuditPackageSummary, OwnReport,
    OwnReportPeriod, ReportError, ReportKind, TravelAccounts, TravelBooking,
};
use kirja_storage::{
    compute_sha256_hex, find_retained_earnings_account, ledger_file_exists, parse_report_template,
    report_template_json, CaptureImportOutcome, DraftVersionChange, DuplicateAction,
    DuplicateChoice, InitLedgerParams, LedgerStore, OpenNewFiscalYearParams, OpeningDifference,
    RepeatedTappioImport, ReportTemplateInfo, RetainedEarningsAccount, ReversalDateSuggestion,
    ReversalInvoiceChange, StatementOutcome, StatementVoucher, StorageError, TappioImportOutcome,
    TappioYearImport, MAX_TEMPLATE_BYTES,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

mod local_model;
mod update_check;

const MAX_IMPORT_BYTES: usize = 25 * 1024 * 1024;

pub struct AppState {
    pub active_path: Mutex<Option<PathBuf>>,
    pub active_fy_id: Mutex<Option<String>>,
    /// Paths explicitly selected by the user via native open-file dialogs (`pick_open_file`,
    /// `pick_open_files`).
    pub approved_read_paths: Mutex<HashSet<PathBuf>>,
    /// Paths explicitly selected by the user via native save-file dialogs (`pick_save_file`).
    pub approved_write_paths: Mutex<HashSet<PathBuf>>,
    /// File-open requests handed over by the operating system (double-click / "Open with" / CLI),
    /// waiting for the UI to collect them with `take_pending_open_request`. Each request keeps any
    /// `.kuitti` receipt packages paired with the `.kirja` ledger named alongside them.
    pub pending_open_requests: Mutex<VecDeque<OsOpenRequest>>,
    /// Where `check_for_update` reads the latest version. Tests point it at a local server.
    pub update_url: String,
    pub local_model: Arc<local_model::LocalModel>,
}

/// Tells the UI that `pending_open_requests` was updated while the app was already running.
const OPEN_REQUESTED_EVENT: &str = "kirja-open-requested";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OsOpenRequest {
    pub ledger: Option<PathBuf>,
    pub captures: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingOpenRequest {
    pub ledger: Option<String>,
    pub captures: Vec<String>,
}

/// Partition paths handed over by the operating system into the first `.kirja` ledger and any
/// `.kuitti` receipt packages.
///
/// Anything else is ignored: opening an arbitrary path as a ledger switches SQLite to WAL mode,
/// and unrelated files must not be approved for reading.
fn collect_os_open_paths(paths: impl IntoIterator<Item = PathBuf>) -> OsOpenRequest {
    let mut req = OsOpenRequest::default();
    for path in paths {
        // Resolve links first, so that the extension checked is that of the real file.
        let Ok(canon) = std::fs::canonicalize(path) else {
            continue;
        };
        let p = kirja_mcp::plain_path(&canon);
        // The UI gets paths as text, so a name that is not valid Unicode could not be
        // matched against the approved paths again.
        if p.to_str().is_none() || !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension() else {
            continue;
        };
        if ext.eq_ignore_ascii_case("kirja") {
            if req.ledger.is_none() {
                req.ledger = Some(p);
            }
        } else if ext.eq_ignore_ascii_case("kuitti") && !req.captures.contains(&p) {
            req.captures.push(p);
        }
    }
    req
}

/// A command-line argument as a path. Some Linux file managers pass `file://` URIs, not paths.
fn arg_to_path(arg: std::ffi::OsString) -> PathBuf {
    arg_to_path_in(arg, None)
}

fn arg_to_path_in(arg: std::ffi::OsString, base_dir: Option<&Path>) -> PathBuf {
    if let Some(url) = arg
        .to_str()
        .filter(|a| a.starts_with("file:"))
        .and_then(|a| tauri::Url::parse(a).ok())
        .and_then(|u| u.to_file_path().ok())
    {
        return url;
    }
    let path = PathBuf::from(arg);
    if let Some(base) = base_dir.filter(|b| !b.as_os_str().is_empty()) {
        if path.is_relative() {
            return base.join(path);
        }
    }
    path
}

fn focus_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Queue a ledger and/or receipt packages chosen by the user in the operating system's file
/// manager. That choice is as explicit as the native file dialog, so the paths are approved for
/// reading. Returns `true` when at least one supported file was queued.
fn queue_os_open<R: Runtime>(app: &AppHandle<R>, paths: impl IntoIterator<Item = PathBuf>) -> bool {
    let req = collect_os_open_paths(paths);
    if req.ledger.is_none() && req.captures.is_empty() {
        return false;
    }
    let state = app.state::<AppState>();
    if let Some(ref path) = req.ledger {
        approve_read_path(&state, path);
    }
    for path in &req.captures {
        approve_read_path(&state, path);
    }
    if let Ok(mut guard) = state.pending_open_requests.lock() {
        // Consecutive capture-only opens merge into one batch; requests naming a ledger stay
        // distinct so their captures never attach to a different ledger.
        if req.ledger.is_none() {
            if let Some(back) = guard.back_mut().filter(|r| r.ledger.is_none()) {
                for path in req.captures {
                    if !back.captures.contains(&path) {
                        back.captures.push(path);
                    }
                }
            } else {
                guard.push_back(req);
            }
        } else {
            guard.push_back(req);
        }
    }
    focus_main_window(app);
    // Lost if the UI has not loaded yet; it also checks the queue once on startup.
    let _ = app.emit(OPEN_REQUESTED_EVENT, ());
    true
}

fn normalize_dialog_path(path: &Path) -> PathBuf {
    kirja_mcp::canonical_plain_path(path)
}

fn approve_read_path(state: &State<'_, AppState>, path: &Path) {
    if let Ok(mut guard) = state.approved_read_paths.lock() {
        guard.insert(path.to_path_buf());
        guard.insert(normalize_dialog_path(path));
    }
}

fn approve_write_path(state: &State<'_, AppState>, path: &Path, extensions: Option<&[String]>) {
    if let Ok(mut guard) = state.approved_write_paths.lock() {
        guard.insert(path.to_path_buf());
        if let Some(exts) = extensions {
            let s = path.to_string_lossy();
            for ext in exts {
                let suffix = format!(".{ext}");
                if !s.ends_with(&suffix) {
                    guard.insert(PathBuf::from(format!("{s}{suffix}")));
                }
            }
        }
    }
}

/// A panic while the state was locked.
const STATE_LOST: &str = "Sovelluksessa tapahtui virhe. Käynnistä kirja uudelleen.";

fn require_approved_read_path(state: &State<'_, AppState>, raw: &str) -> Result<PathBuf, String> {
    let pb = PathBuf::from(raw);
    let norm = normalize_dialog_path(&pb);
    let guard = state
        .approved_read_paths
        .lock()
        .map_err(|_| STATE_LOST.to_string())?;
    if !guard.contains(&pb) && !guard.contains(&norm) {
        return Err(
            "Tiedostopolku täytyy valita sovelluksen Selaa…-tiedostovalitsimella.".to_string(),
        );
    }
    Ok(norm)
}

fn require_approved_write_path(state: &State<'_, AppState>, raw: &str) -> Result<PathBuf, String> {
    let pb = PathBuf::from(raw);
    let guard = state
        .approved_write_paths
        .lock()
        .map_err(|_| STATE_LOST.to_string())?;
    if !guard.contains(&pb) {
        return Err(
            "Tallennuspolku täytyy valita sovelluksen Selaa…-tallennusvalitsimella.".to_string(),
        );
    }
    Ok(pb)
}

fn read_bounded_file(path: &Path, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("{label} metatietojen luku epäonnistui: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{label} polku ei ole tavallinen tiedosto."));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "{label} ylittää enimmäiskoon ({} > {} tavua).",
            meta.len(),
            max_bytes
        ));
    }
    let file = File::open(path).map_err(|e| format!("{label} avaus epäonnistui: {e}"))?;
    let mut bytes = Vec::with_capacity(meta.len().min(max_bytes as u64) as usize);
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{label} luku epäonnistui: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "{label} ylitti enimmäiskoon ({max_bytes} tavua) lukemisen aikana."
        ));
    }
    Ok(bytes)
}

#[derive(Debug, Serialize)]
pub struct StagedVoucherSnapshotItem {
    pub draft: StagedVoucher,
    pub total_debit: String,
    pub total_credit: String,
    pub is_balanced: bool,
    pub validation_error: Option<String>,
    /// What the entry form starts from when a phone receipt has no lines yet.
    pub suggested_lines: Vec<SuggestedLine>,
    /// The invoices that approving the draft opens again or makes paid again.
    pub invoice_changes: Vec<ReversalInvoiceChange>,
    /// What to tell the user about the VAT before the draft is approved.
    pub vat_warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountActivitySummary {
    pub entry_count: usize,
    pub total_debit: String,
    pub total_credit: String,
    pub balance: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountLedgerEntry {
    pub voucher_id: String,
    pub voucher_number: String,
    pub entry_date: NaiveDate,
    pub voucher_description: String,
    pub line_description: Option<String>,
    pub reference: Option<String>,
    pub vat_code: Option<String>,
    pub debit: String,
    pub credit: String,
    pub running_balance: String,
    pub receipt_count: usize,
    pub is_correction: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountLedgerResponse {
    pub account: Account,
    pub fiscal_year_id: String,
    pub fiscal_year_name: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub opening_balance: String,
    pub total_debit: String,
    pub total_credit: String,
    pub closing_balance: String,
    pub entries: Vec<AccountLedgerEntry>,
}

#[derive(Debug, Serialize)]
pub struct LedgerSnapshot {
    pub file_path: String,
    pub active_fiscal_year_id: Option<String>,
    pub organization: Organization,
    pub fiscal_years: Vec<FiscalYear>,
    pub accounts: Vec<Account>,
    /// Of the active fiscal year.
    pub account_summaries: BTreeMap<String, AccountActivitySummary>,
    /// Accounts with vouchers in any fiscal year.
    pub accounts_with_vouchers: Vec<String>,
    pub vat_codes: Vec<VatCode>,
    pub voucher_series: Vec<VoucherSeries>,
    pub vouchers: Vec<Voucher>,
    pub voucher_receipts: BTreeMap<String, Vec<ReceiptMeta>>,
    pub staged_vouchers: Vec<StagedVoucherSnapshotItem>,
    pub staged_voucher_receipts: BTreeMap<String, Vec<StagedReceiptMeta>>,
    pub vat_periods: Vec<PeriodLock>,
    pub contacts: Vec<Contact>,
    pub invoices: Vec<Invoice>,
    pub receivables: ReceivablesSummary,
    pub next_invoice_number: i64,
    pub default_receivable_account: Option<String>,
    pub default_sales_account: Option<String>,
    pub default_bank_account: Option<String>,
    pub default_retained_earnings_account: Option<String>,
    /// Years whose opening balances no longer match the year before, over the whole ledger.
    pub opening_differences: Vec<OpeningDifference>,
    /// What is wrong in billing details that an earlier version saved unchecked.
    pub billing_issues: Vec<String>,
    /// What is wrong in the business IDs of saved customers, by customer id.
    pub contact_issues: BTreeMap<String, String>,
    /// What to tell the user before an invoice draft is finalized, by invoice id.
    pub invoice_vat_warnings: BTreeMap<String, Vec<String>>,
    /// The fiscal year of the delivery date, by the id of each invoice draft whose sales voucher can be
    /// booked there, see [`LedgerStore::delivery_booking_year`].
    pub invoice_delivery_years: BTreeMap<String, String>,
    pub report_templates: Vec<ReportTemplateInfo>,
}

#[derive(Debug, Deserialize)]
pub struct StartFiscalYearRequest {
    pub name: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub carry_forward_from_fy_id: Option<String>,
    pub retained_earnings_account: Option<String>,
    /// The name shown for the account when it was chosen.
    pub retained_earnings_account_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StartFiscalYearResponse {
    pub snapshot: LedgerSnapshot,
    pub opening_voucher: Option<Voucher>,
    pub retained_earnings_account: Option<Account>,
}

#[derive(Debug, Deserialize)]
pub struct CreateLedgerRequest {
    pub path: String,
    pub org_name: String,
    pub business_id: Option<String>,
    pub domicile: Option<String>,
    pub template: String,
    pub fy_name: String,
    pub fy_start: NaiveDate,
    pub fy_end: NaiveDate,
}

#[derive(Debug, Serialize)]
pub struct ImportTlkSummary {
    pub target_path: String,
    pub title: String,
    pub sort_order: TlkSortOrder,
    pub separate_opening_series: bool,
    pub accounts_imported: usize,
    pub documents_in_file: usize,
    pub vouchers_committed: usize,
    pub vouchers_staged: usize,
    pub vouchers_by_series: BTreeMap<String, usize>,
    pub documents_skipped: usize,
    pub skipped_documents: Vec<TlkSkippedDocument>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct TlkReviewLineInput {
    pub account_code: String,
    pub side: Side,
    pub amount: String,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TlkReviewCommitItem {
    pub original_number: Option<u64>,
    pub reference: Option<String>,
    pub series_code: String,
    pub entry_date: NaiveDate,
    pub description: String,
    pub action: TlkReviewAction,
    pub issue: Option<String>,
    pub lines: Vec<TlkReviewLineInput>,
}

#[derive(Debug, Deserialize)]
pub struct CommitTlkReviewRequest {
    pub tlk_path: String,
    pub target_kirja_path: Option<String>,
    pub sort_order: Option<TlkSortOrder>,
    pub separate_opening_series: Option<bool>,
    pub items: Vec<TlkReviewCommitItem>,
    /// The `repeat` of an earlier response, sent back once the user has confirmed it.
    pub repeat_approval: Option<TlkRepeat>,
}

/// An earlier Tappio import in the target, and exactly which import the user is asked about.
/// The approval is void if the ledger, anything booked or drafted in it, or the file changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TlkRepeat {
    pub target_path: String,
    pub tlk_sha256: String,
    pub ledger_state: String,
    /// Vouchers and drafts from the earlier import.
    pub earlier_imports: u64,
}

/// Exactly one of the fields is set.
#[derive(Debug, Serialize)]
pub struct CommitTlkReviewResponse {
    pub summary: Option<ImportTlkSummary>,
    /// Nothing was imported: the user must confirm a repeated import first.
    pub repeat: Option<TlkRepeat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CamtPreviewRequest {
    pub xml_path: String,
    pub bank_account: String,
    pub default_contra: String,
    #[serde(default)]
    pub rules: Vec<CamtMappingRule>,
}

#[derive(Debug, Serialize)]
pub struct CamtPreviewResponse {
    #[serde(flatten)]
    pub preview: StatementPreview,
    /// Identifies the file and the postings of this preview, to be sent back when they are booked.
    pub plan_sha256: String,
}

/// The CAMT.053 file that the events of a request were previewed from.
#[derive(Debug, Deserialize)]
pub struct PreviewedCamtFile {
    pub request: CamtPreviewRequest,
    pub plan_sha256: String,
}

#[derive(Debug, Deserialize)]
pub struct CsvPreviewRequest {
    pub csv_path: String,
    /// The ledger's default series if missing.
    #[serde(default)]
    pub series_code: Option<String>,
    pub mapping: CsvColumnMapping,
    pub bank_account: String,
    pub credit_account: String,
    pub debit_account: String,
    pub vat_debit_account: String,
    pub vat_credit_account: String,
    pub default_vat_rate: String,
    #[serde(default)]
    pub rules: Vec<CamtMappingRule>,
}

#[derive(Debug, Serialize)]
pub struct CsvPreviewResponse {
    pub encoding: String,
    pub delimiter: char,
    #[serde(flatten)]
    pub preview: StatementPreview,
}

/// The transactions of a CSV or CAMT.053 statement, for the user to review and edit.
#[derive(Debug, Serialize)]
pub struct StatementPreview {
    pub events: Vec<CsvStagingEvent>,
    pub skipped_rows: Vec<CsvSkippedRow>,
    pub matched_invoice_count: usize,
    pub matched_payroll_count: usize,
    pub possible_duplicate_count: usize,
    /// New transactions with an account from an earlier voucher.
    pub history_suggestion_count: usize,
    /// New transactions that nothing chose an account for.
    pub open_account_count: usize,
    /// The events before [`suggest_accounts_from_history`].
    #[serde(skip)]
    matched_events: Vec<CsvStagingEvent>,
}

#[derive(Debug, Deserialize)]
pub struct CsvCommitEventInput {
    pub row_number: usize,
    pub transaction_label: String,
    pub direction: CamtDirection,
    pub entry_date: NaiveDate,
    pub gross_amount: String,
    pub vat_rate: String,
    pub vat_code: Option<String>,
    pub source_account: String,
    pub target_account: String,
    pub vat_account: Option<String>,
    pub description: String,
    pub reference: Option<String>,
    #[serde(default)]
    pub matched_invoice_id: Option<String>,
    /// From the preview, sent back unchanged.
    #[serde(default)]
    pub matched_invoice_basis: Option<String>,
    /// From the preview, if the user has not chosen other postings for the row.
    #[serde(default)]
    pub matched_invoice_lines: Option<Vec<VoucherLineDraft>>,
    #[serde(default)]
    pub partial_invoice_id: Option<String>,
    /// The preview's match, sent back unchanged.
    #[serde(default)]
    pub matched_payroll: Option<PayrollPaymentMatch>,
    /// The text of the statement row, from the preview.
    #[serde(default)]
    pub statement_text: Option<String>,
    /// Lines edited by the user. They replace the accounts and VAT rate above.
    #[serde(default)]
    pub lines: Option<Vec<CsvLineInput>>,
}

#[derive(Debug, Deserialize)]
pub struct CsvLineInput {
    pub account_code: String,
    pub side: Side,
    pub amount: String,
    pub description: Option<String>,
    pub vat_code: Option<String>,
    /// The VAT rate and amount are from `get_csv_event_lines`, sent back unchanged.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub vat_rate: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub vat_amount: Option<Decimal>,
}

#[derive(Debug, Deserialize)]
pub struct CommitCsvEventsRequest {
    /// The ledger's default series if missing.
    #[serde(default)]
    pub series_code: Option<String>,
    pub events: Vec<CsvCommitEventInput>,
    /// Missing for a CSV statement.
    #[serde(default)]
    pub camt: Option<PreviewedCamtFile>,
    /// The bank account the statement was previewed for.
    #[serde(default)]
    pub bank_account: Option<String>,
    /// The marks of the preview, or the answer to `possible_duplicates` of an earlier response.
    pub duplicate_choice: ConfirmedDuplicateChoice,
}

/// What the user decided about the transactions that may already be booked. With `Ask`, nothing yet:
/// they have only seen the marks of the preview.
#[derive(Debug, Clone, Deserialize)]
pub struct ConfirmedDuplicateChoice {
    /// The ledger of the preview or the question.
    pub ledger_path: String,
    pub action: DuplicateAction,
    /// The transactions the user was shown, sent back as they were. `index` is the place
    /// among the events of the request, and rows whose date, amount, bank account or reference was edited
    /// after the preview are left out: the mark was not about them.
    pub seen: Vec<PossibleDuplicate>,
    /// The places of the events that were marked in the preview, also those edited since.
    #[serde(default)]
    pub left_out: Vec<usize>,
}

/// Opens the active ledger for booking a statement. It must still be the one of the preview or the
/// question.
fn open_for_statement(
    state: &State<'_, AppState>,
    choice: ConfirmedDuplicateChoice,
) -> Result<(LedgerStore, DuplicateChoice), String> {
    let store = open_confirmed(state, &choice.ledger_path, "Yhtään tapahtumaa ei kirjattu")?;
    let choice = DuplicateChoice {
        action: choice.action,
        seen: choice.seen,
        left_out: choice.left_out,
    };
    Ok((store, choice))
}

/// A marked row was left out of the matching with invoices and payroll, so when its mark is gone, its
/// accounts may be wrong.
const DUPLICATES_GONE: &str = "Kirjanpito muuttui: tapahtuma, joka näytti jo kirjatulta, ei enää \
     näytä siltä. Yhtään tapahtumaa ei kirjattu. Esikatsele tiliote uudelleen.";

const SKIPPED_WAS_MATCHED: &str = "Tapahtuma, joka nyt näyttää jo kirjatulta, oli mukana, kun \
     maksut täsmäytettiin laskuihin ja palkkoihin. Jos se jätetään pois, muiden tilit voivat olla \
     väärin. Yhtään tapahtumaa ei kirjattu. Esikatsele tiliote uudelleen tai poista rivi itse.";

/// Says which entry of a statement can't be booked. `entry` names it by its index.
fn statement_error(err: StorageError, entry: impl Fn(usize) -> String) -> String {
    match err {
        StorageError::BatchVoucherValidation { index, source, .. } => {
            let reason = source.to_string();
            format!(
                "{}: {}. Yhtään tapahtumaa ei kirjattu.",
                entry(index.saturating_sub(1)),
                reason.trim_end_matches('.')
            )
        }
        e => e.to_string(),
    }
}

#[derive(Debug, Serialize)]
pub struct CommitCsvEventsResponse {
    /// If there are any, nothing was booked: the user must first decide what to do with them.
    pub possible_duplicates: Vec<PossibleDuplicate>,
    pub duplicates_skipped: usize,
    pub vouchers_committed: usize,
    pub invoices_reconciled: usize,
    pub first_voucher: Option<String>,
    pub last_voucher: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ReportPreviewResponse {
    pub kind: ReportKind,
    pub text: String,
    pub json: serde_json::Value,
}

#[derive(Debug, Serialize)]
pub struct PdfExportResponse {
    pub output_path: String,
    pub byte_size: usize,
}

#[derive(Debug, Serialize)]
pub struct AuditPackageExportResponse {
    pub output_path: String,
    pub summary: AuditPackageSummary,
}

#[derive(Debug, Serialize)]
pub struct ReceiptPreviewResponse {
    pub meta: ReceiptMeta,
}

#[derive(Debug, Serialize)]
pub struct StagedReceiptPreviewResponse {
    pub meta: StagedReceiptMeta,
}

#[derive(Debug, Serialize)]
pub struct ReceiptExportResponse {
    pub output_path: String,
    pub filename: String,
    pub byte_size: usize,
    pub sha256_hex: String,
}

fn open_active(state: &State<'_, AppState>) -> Result<(PathBuf, LedgerStore), String> {
    let guard = state
        .active_path
        .lock()
        .map_err(|_| STATE_LOST.to_string())?;
    let Some(ref path) = *guard else {
        return Err(
            "Ei avointa .kirja-tiedostoa. Luo uusi tai avaa olemassa oleva kirjanpito.".into(),
        );
    };
    let store = LedgerStore::open(path).map_err(|e| e.to_string())?;
    Ok((path.clone(), store))
}

/// Opens the active ledger for a change the user made or confirmed in `ledger_path`, the ledger on
/// screen. A copy of it, with the same ids, can be opened from the OS meanwhile, and must not be
/// changed. `not_done` tells what was left undone.
fn open_confirmed(
    state: &State<'_, AppState>,
    ledger_path: &str,
    not_done: &str,
) -> Result<LedgerStore, String> {
    let (path, store) = open_active(state)?;
    if path.display().to_string() != ledger_path {
        return Err(format!("Kirjanpito vaihtui. {not_done}, yritä uudelleen."));
    }
    Ok(store)
}

fn checked_add_dec(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_add(b)
        .ok_or_else(|| "Aritmeettinen ylivuoto tiliotteiden laskennassa.".to_string())
}

fn checked_sub_dec(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_sub(b)
        .ok_or_else(|| "Aritmeettinen ylivuoto tiliotteiden laskennassa.".to_string())
}

fn normal_balance_delta(account_type: AccountType, side: Side, amount: Decimal) -> Decimal {
    if account_type.normal_side() == side {
        amount
    } else {
        -amount
    }
}

fn compute_account_summaries(
    accounts: &[Account],
    vouchers: &[Voucher],
) -> Result<BTreeMap<String, AccountActivitySummary>, String> {
    let type_by_code: HashMap<&str, AccountType> = accounts
        .iter()
        .map(|a| (a.code.as_str(), a.account_type))
        .collect();

    let mut acc_totals: BTreeMap<String, (usize, Decimal, Decimal, Decimal)> = BTreeMap::new();
    for v in vouchers {
        for l in &v.lines {
            let acc_type = type_by_code
                .get(l.account_code.as_str())
                .copied()
                .unwrap_or(AccountType::Expense);
            let entry = acc_totals.entry(l.account_code.clone()).or_insert((
                0,
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
            ));
            entry.0 += 1;
            match l.side {
                Side::Debit => entry.1 = checked_add_dec(entry.1, l.amount)?,
                Side::Credit => entry.2 = checked_add_dec(entry.2, l.amount)?,
            }
            let delta = normal_balance_delta(acc_type, l.side, l.amount);
            entry.3 = checked_add_dec(entry.3, delta)?;
        }
    }

    Ok(acc_totals
        .into_iter()
        .map(|(code, (count, debit, credit, balance))| {
            (
                code,
                AccountActivitySummary {
                    entry_count: count,
                    total_debit: format!("{debit:.2}"),
                    total_credit: format!("{credit:.2}"),
                    balance: format!("{balance:.2}"),
                },
            )
        })
        .collect())
}

fn build_account_ledger(
    store: &LedgerStore,
    fiscal_year_id: &str,
    account_code: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<AccountLedgerResponse, String> {
    let fy = store
        .get_fiscal_year(fiscal_year_id)
        .map_err(|e| e.to_string())?;
    let account = store
        .list_accounts()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|a| a.code == account_code)
        .ok_or_else(|| format!("Tiliä '{account_code}' ei löytynyt tilikartasta."))?;

    if account.is_heading {
        return Err(format!(
            "Tili '{}' ({}) on otsikkotili eikä sisällä kirjauksia.",
            account.code, account.name
        ));
    }

    let (p_start, p_end) = fy
        .report_period(start_date, end_date)
        .map_err(|e| e.to_string())?;

    let vouchers = store
        .list_vouchers(fiscal_year_id, None, Some(p_end))
        .map_err(|e| e.to_string())?;
    let receipts_map = store
        .list_fiscal_year_receipts(fiscal_year_id)
        .map_err(|e| e.to_string())?;

    let mut opening_balance = Decimal::ZERO;
    let mut running_balance = Decimal::ZERO;
    let mut total_debit = Decimal::ZERO;
    let mut total_credit = Decimal::ZERO;
    let mut entries = Vec::new();

    for v in &vouchers {
        for l in &v.lines {
            if l.account_code != account.code {
                continue;
            }
            let (debit, credit) = match l.side {
                Side::Debit => (l.amount, Decimal::ZERO),
                Side::Credit => (Decimal::ZERO, l.amount),
            };
            let delta = match account.account_type.normal_side() {
                Side::Debit => checked_sub_dec(debit, credit)?,
                Side::Credit => checked_sub_dec(credit, debit)?,
            };

            if v.entry_date < p_start {
                opening_balance = checked_add_dec(opening_balance, delta)?;
                running_balance = checked_add_dec(running_balance, delta)?;
                continue;
            }

            total_debit = checked_add_dec(total_debit, debit)?;
            total_credit = checked_add_dec(total_credit, credit)?;
            running_balance = checked_add_dec(running_balance, delta)?;

            let receipt_count = receipts_map.get(&v.id).map(Vec::len).unwrap_or(0);
            entries.push(AccountLedgerEntry {
                voucher_id: v.id.clone(),
                voucher_number: v.display_number(),
                entry_date: v.entry_date,
                voucher_description: v.description.clone(),
                line_description: l.description.clone(),
                reference: v.reference.clone(),
                vat_code: l.vat_code.clone(),
                debit: format!("{debit:.2}"),
                credit: format!("{credit:.2}"),
                running_balance: format!("{running_balance:.2}"),
                receipt_count,
                is_correction: v.corrects_voucher_id.is_some(),
            });
        }
    }

    Ok(AccountLedgerResponse {
        account,
        fiscal_year_id: fy.id,
        fiscal_year_name: fy.name,
        start_date: p_start,
        end_date: p_end,
        opening_balance: format!("{opening_balance:.2}"),
        total_debit: format!("{total_debit:.2}"),
        total_credit: format!("{total_credit:.2}"),
        closing_balance: format!("{running_balance:.2}"),
        entries,
    })
}

fn build_snapshot(
    path: &Path,
    store: &LedgerStore,
    preferred_fy_id: Option<&str>,
) -> Result<LedgerSnapshot, String> {
    let organization = store.organization().map_err(|e| e.to_string())?;
    let fiscal_years = store.list_fiscal_years().map_err(|e| e.to_string())?;
    let accounts = store.list_accounts().map_err(|e| e.to_string())?;
    let vat_codes = store.list_vat_codes().map_err(|e| e.to_string())?;
    let voucher_series = store.list_voucher_series().map_err(|e| e.to_string())?;

    let selected_fy = preferred_fy_id
        .and_then(|id| fiscal_years.iter().find(|f| f.id == id))
        .or_else(|| {
            fiscal_years
                .iter()
                .rev()
                .find(|f| f.status == PeriodStatus::Open)
        })
        .or_else(|| fiscal_years.last());

    let (
        active_fiscal_year_id,
        vouchers,
        voucher_receipts,
        staged_vouchers,
        staged_voucher_receipts,
        vat_periods,
    ) = if let Some(fy) = selected_fy {
        let pending_drafts = store
            .list_staged_vouchers(Some(&fy.id), Some(StagedVoucherStatus::Pending))
            .map_err(|e| e.to_string())?;
        let vouchers = store
            .list_vouchers(&fy.id, None, None)
            .map_err(|e| e.to_string())?;
        // The previous year too, so that suggestions don't start from nothing every January.
        let earlier = if pending_drafts.iter().any(LineSuggester::is_for) {
            store
                .list_recent_vouchers(fy.start_date)
                .map_err(|e| e.to_string())?
        } else {
            Vec::new()
        };
        let suggester = LineSuggester::new(&earlier, &accounts, &vat_codes);
        let staged_items: Vec<StagedVoucherSnapshotItem> = pending_drafts
            .into_iter()
            .map(|draft| -> Result<_, StorageError> {
                let total_debit = format!("{:.2}", draft.total_debit());
                let total_credit = format!("{:.2}", draft.total_credit());
                let is_balanced = draft.is_balanced();
                let validation_error =
                    store
                        .validate_staged_voucher(&draft)
                        .err()
                        .map(|e| match e {
                            StorageError::CaptureDraftWithoutLines(_) => {
                                "lisää tiliöinnit ennen hyväksymistä".to_string()
                            }
                            e => e.to_string(),
                        });
                Ok(StagedVoucherSnapshotItem {
                    suggested_lines: suggester.suggest(&draft),
                    invoice_changes: store.invoices_changed_by_draft(&draft)?,
                    vat_warnings: texts(store.staged_vat_warnings(&draft)?),
                    draft,
                    total_debit,
                    total_credit,
                    is_balanced,
                    validation_error,
                })
            })
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        (
            Some(fy.id.clone()),
            vouchers,
            store
                .list_fiscal_year_receipts(&fy.id)
                .map_err(|e| e.to_string())?,
            staged_items,
            store
                .list_fiscal_year_staged_receipts(&fy.id)
                .map_err(|e| e.to_string())?,
            store.list_vat_periods(&fy.id).map_err(|e| e.to_string())?,
        )
    } else {
        (
            None,
            vec![],
            BTreeMap::new(),
            vec![],
            BTreeMap::new(),
            vec![],
        )
    };

    let account_summaries = compute_account_summaries(&accounts, &vouchers)?;
    let accounts_with_vouchers = store.accounts_with_vouchers().map_err(|e| e.to_string())?;
    let contacts = store.list_contacts().map_err(|e| e.to_string())?;
    let invoices = store
        .list_current_invoices(active_fiscal_year_id.as_deref())
        .map_err(|e| e.to_string())?;
    let receivables = kirja_core::compute_receivables_summary(&invoices, Local::now().date_naive())
        .map_err(|e| e.to_string())?;
    let next_invoice_number = store.next_invoice_number().unwrap_or(1001);
    let default_receivable_account = store.default_receivable_account().ok();
    let default_sales_account = store.default_sales_account().ok();
    let default_bank_account = store.default_bank_account().ok();
    // From the same read as `accounts`, so the dialog always finds it in its list.
    let default_retained_earnings_account =
        find_retained_earnings_account(&accounts).map(|a| a.code.clone());

    // Damaged data in another year must not keep the ledger from opening; the integrity check
    // reports it.
    let opening_differences = store.opening_differences().unwrap_or_default();

    let billing_issues = organization
        .billing_issues()
        .iter()
        .map(ToString::to_string)
        .collect();
    let contact_issues = contacts
        .iter()
        .filter_map(|c| Some((c.id.clone(), c.business_id_issue()?.to_string())))
        .collect();

    let invoice_vat_warnings = invoices
        .iter()
        .filter(|i| i.status == kirja_core::InvoiceStatus::Draft)
        .map(|i| (i.id.clone(), texts(kirja_core::invoice_vat_warnings(i))))
        .filter(|(_, warnings)| !warnings.is_empty())
        .collect();
    let mut invoice_delivery_years = BTreeMap::new();
    for invoice in &invoices {
        // Damaged data in the earlier year must not keep the ledger from opening.
        if let Ok(Some(year)) = store.delivery_booking_year(invoice) {
            invoice_delivery_years.insert(invoice.id.clone(), year.id);
        }
    }

    Ok(LedgerSnapshot {
        file_path: path.display().to_string(),
        active_fiscal_year_id,
        organization,
        fiscal_years,
        accounts,
        account_summaries,
        accounts_with_vouchers,
        vat_codes,
        voucher_series,
        vouchers,
        voucher_receipts,
        staged_vouchers,
        staged_voucher_receipts,
        vat_periods,
        contacts,
        report_templates: store.list_report_templates().map_err(|e| e.to_string())?,
        invoices,
        receivables,
        next_invoice_number,
        default_receivable_account,
        default_sales_account,
        default_bank_account,
        default_retained_earnings_account,
        opening_differences,
        billing_issues,
        contact_issues,
        invoice_vat_warnings,
        invoice_delivery_years,
    })
}

fn current_fy_id(state: &State<'_, AppState>) -> Option<String> {
    state.active_fy_id.lock().ok().and_then(|g| g.clone())
}

fn set_current_fy_id(state: &State<'_, AppState>, fy_id: Option<String>) {
    if let Ok(mut guard) = state.active_fy_id.lock() {
        *guard = fy_id;
    }
}

#[tauri::command]
fn create_ledger(
    state: State<'_, AppState>,
    req: CreateLedgerRequest,
) -> Result<LedgerSnapshot, String> {
    let template = TemplateKind::parse(&req.template)
        .ok_or_else(|| format!("Tuntematon tilikarttamalli: {}", req.template))?;
    let path = require_approved_write_path(&state, &req.path)?;
    let store = LedgerStore::create(
        &path,
        InitLedgerParams {
            org_name: req.org_name,
            business_id: req.business_id.filter(|s| !s.trim().is_empty()),
            domicile: req.domicile.filter(|s| !s.trim().is_empty()),
            template,
            fiscal_year_name: req.fy_name,
            fiscal_year_start: req.fy_start,
            fiscal_year_end: req.fy_end,
        },
    )
    .map_err(|e| e.to_string())?;

    approve_read_path(&state, &path);
    // Same form as `open_ledger`, so that the UI recognizes the ledger when it is opened again.
    let path = normalize_dialog_path(&path);
    {
        let mut guard = state
            .active_path
            .lock()
            .map_err(|_| STATE_LOST.to_string())?;
        *guard = Some(path.clone());
    }
    let snap = build_snapshot(&path, &store, None)?;
    set_current_fy_id(&state, snap.active_fiscal_year_id.clone());
    Ok(snap)
}

#[tauri::command]
fn open_ledger(state: State<'_, AppState>, path: String) -> Result<LedgerSnapshot, String> {
    let pb = require_approved_read_path(&state, &path)?;
    let store = LedgerStore::open(&pb).map_err(|e| e.to_string())?;
    // Switch the active ledger only once the new one has loaded, so that a failed open leaves
    // the backend on the ledger the UI still shows.
    let snap = build_snapshot(&pb, &store, None)?;
    {
        let mut guard = state
            .active_path
            .lock()
            .map_err(|_| STATE_LOST.to_string())?;
        *guard = Some(pb);
    }
    set_current_fy_id(&state, snap.active_fiscal_year_id.clone());
    Ok(snap)
}

/// Next file-open request from the operating system, if any. Each request is returned once,
/// keeping any `.kuitti` receipt packages paired with the `.kirja` ledger named alongside them.
#[tauri::command]
fn take_pending_open_request(state: State<'_, AppState>) -> Option<PendingOpenRequest> {
    let req = state.pending_open_requests.lock().ok()?.pop_front()?;
    Some(PendingOpenRequest {
        ledger: req.ledger.map(|p| p.display().to_string()),
        captures: req
            .captures
            .into_iter()
            .map(|p| p.display().to_string())
            .collect(),
    })
}

#[tauri::command]
fn get_ledger_snapshot(state: State<'_, AppState>) -> Result<LedgerSnapshot, String> {
    let (path, store) = open_active(&state)?;
    let preferred = current_fy_id(&state);
    let snap = build_snapshot(&path, &store, preferred.as_deref())?;
    set_current_fy_id(&state, snap.active_fiscal_year_id.clone());
    Ok(snap)
}

#[tauri::command]
fn select_fiscal_year(
    state: State<'_, AppState>,
    ledger_path: String,
    fiscal_year_id: String,
) -> Result<LedgerSnapshot, String> {
    let store = open_confirmed(&state, &ledger_path, "Tilikautta ei vaihdettu")?;
    let path = PathBuf::from(ledger_path);
    store
        .get_fiscal_year(&fiscal_year_id)
        .map_err(|e| e.to_string())?;
    set_current_fy_id(&state, Some(fiscal_year_id.clone()));
    build_snapshot(&path, &store, Some(&fiscal_year_id))
}

#[tauri::command]
fn start_new_fiscal_year(
    state: State<'_, AppState>,
    ledger_path: String,
    req: StartFiscalYearRequest,
) -> Result<StartFiscalYearResponse, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Tilikautta ei avattu")?;
    let opened = store
        .open_new_fiscal_year(OpenNewFiscalYearParams {
            name: req.name,
            start_date: req.start_date,
            end_date: req.end_date,
            carry_forward_from_fy_id: req.carry_forward_from_fy_id,
            // The dialog preselects the suggested account, so without one the user has not chosen.
            retained_earnings_account: match req.retained_earnings_account {
                Some(code) if !code.trim().is_empty() => RetainedEarningsAccount::Chosen {
                    code,
                    seen_name: req.retained_earnings_account_name,
                },
                _ => RetainedEarningsAccount::Ask,
            },
        })
        .map_err(|e| match e {
            StorageError::NoRetainedEarningsAccount => {
                "Valitse Voitto/tappio -tili, jolle edellisen tilikauden tulos kirjataan.".into()
            }
            StorageError::RetainedEarningsNotEquity(code) => {
                format!("Tili {code} ei ole oman pääoman tili. Tilikautta ei avattu. Valitse toinen Voitto/tappio -tili.")
            }
            StorageError::RetainedEarningsRenamed(code) => {
                format!("Tilin {code} nimi on muuttunut. Tilikautta ei avattu. Avaa ikkuna uudelleen ja tarkista Voitto/tappio -tili.")
            }
            e => e.to_string(),
        })?;

    let new_id = opened.fiscal_year.id.clone();
    set_current_fy_id(&state, Some(new_id.clone()));
    let snapshot = build_snapshot(Path::new(&ledger_path), &store, Some(&new_id))?;
    Ok(StartFiscalYearResponse {
        snapshot,
        opening_voucher: opened.opening_voucher,
        retained_earnings_account: opened.retained_earnings_account,
    })
}

fn read_receipt_input(
    state: &State<'_, AppState>,
    file_path: &str,
) -> Result<(String, ReceiptMimeType, Vec<u8>), String> {
    let pb = require_approved_read_path(state, file_path)?;
    let filename = pb
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("Virheellinen tiedostonimi: {file_path}"))?
        .to_string();
    let mime = ReceiptMimeType::from_filename(&filename).map_err(|e| e.to_string())?;
    let bytes = read_bounded_file(&pb, MAX_RECEIPT_BYTES, &format!("Kuitin '{filename}'"))?;
    mime.validate_content(&filename, &bytes)
        .map_err(|e| e.to_string())?;
    Ok((filename, mime, bytes))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReceiptProtocolTarget {
    Committed(String),
    Staged(String),
}

fn percent_decode_utf8(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(());
            }
            let hi = (bytes[i + 1] as char).to_digit(16).ok_or(())?;
            let lo = (bytes[i + 2] as char).to_digit(16).ok_or(())?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn parse_receipt_protocol_path(raw_path: &str) -> Result<ReceiptProtocolTarget, ()> {
    let trimmed = raw_path.strip_prefix('/').unwrap_or(raw_path);
    let decoded = percent_decode_utf8(trimmed)?;
    let (kind, id) = decoded.split_once('/').ok_or(())?;
    if id.is_empty() || id.contains('\0') {
        return Err(());
    }
    match kind {
        "committed" => Ok(ReceiptProtocolTarget::Committed(id.to_string())),
        "staged" => Ok(ReceiptProtocolTarget::Staged(id.to_string())),
        _ => Err(()),
    }
}

fn sanitize_disposition_filename(filename: &str) -> String {
    let cleaned: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "receipt".to_string()
    } else {
        trimmed.to_string()
    }
}

fn receipt_protocol_error_response(
    status: tauri::http::StatusCode,
    message: &str,
) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(status)
        .header(
            tauri::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        )
        .header(tauri::http::header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(message.as_bytes().to_vec())
        .expect("valid error HTTP response")
}

fn build_receipt_protocol_response(
    method: &tauri::http::Method,
    raw_path: &str,
    active_path: Option<&Path>,
) -> tauri::http::Response<Vec<u8>> {
    let is_head = if method == tauri::http::Method::GET {
        false
    } else if method == tauri::http::Method::HEAD {
        true
    } else {
        return receipt_protocol_error_response(
            tauri::http::StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
        );
    };

    let Ok(target) = parse_receipt_protocol_path(raw_path) else {
        return receipt_protocol_error_response(
            tauri::http::StatusCode::BAD_REQUEST,
            "Invalid receipt preview path",
        );
    };

    let Some(path) = active_path else {
        return receipt_protocol_error_response(
            tauri::http::StatusCode::NOT_FOUND,
            "No active ledger",
        );
    };

    let store = match LedgerStore::open_read_only(path) {
        Ok(store) => store,
        Err(StorageError::LedgerFileNotFound(_)) => {
            return receipt_protocol_error_response(
                tauri::http::StatusCode::NOT_FOUND,
                "Ledger not found",
            );
        }
        Err(_) => {
            return receipt_protocol_error_response(
                tauri::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to open ledger",
            );
        }
    };

    let loaded = match target {
        ReceiptProtocolTarget::Committed(id) => store
            .get_receipt(&id)
            .map(|r| (r.meta.filename, r.meta.mime_type, r.content)),
        ReceiptProtocolTarget::Staged(id) => store
            .get_staged_receipt(&id)
            .map(|r| (r.meta.filename, r.meta.mime_type, r.content)),
    };

    let (filename, mime_type, content) = match loaded {
        Ok(v) => v,
        Err(StorageError::NotFound(_)) => {
            return receipt_protocol_error_response(
                tauri::http::StatusCode::NOT_FOUND,
                "Receipt not found",
            );
        }
        Err(_) => {
            return receipt_protocol_error_response(
                tauri::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Receipt integrity check failed",
            );
        }
    };

    let safe_name = sanitize_disposition_filename(&filename);
    let content_len = content.len().to_string();
    let body = if is_head { Vec::new() } else { content };

    tauri::http::Response::builder()
        .status(tauri::http::StatusCode::OK)
        .header(tauri::http::header::CONTENT_TYPE, mime_type.as_str())
        .header(tauri::http::header::CONTENT_LENGTH, content_len)
        .header(
            tauri::http::header::CONTENT_DISPOSITION,
            format!("inline; filename=\"{safe_name}\""),
        )
        .header(tauri::http::header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header(
            "Content-Security-Policy",
            "frame-ancestors 'self' tauri://localhost http://tauri.localhost https://tauri.localhost",
        )
        .body(body)
        .expect("valid receipt HTTP response")
}

fn texts(warnings: Vec<impl ToString>) -> Vec<String> {
    warnings.iter().map(ToString::to_string).collect()
}

/// What to ask the user about before `draft` is booked. Nothing is refused because of these.
/// `draft_id` is the stored draft that is being edited.
#[tauri::command]
fn check_voucher_vat(
    state: State<'_, AppState>,
    ledger_path: String,
    draft: VoucherDraft,
    draft_id: Option<String>,
) -> Result<Vec<String>, String> {
    let store = open_confirmed(&state, &ledger_path, "Tositetta ei kirjattu")?;
    store
        .vat_warnings(&draft, draft_id.as_deref())
        .map(texts)
        .map_err(|e| e.to_string())
}

/// A posting line of the voucher form, with the amounts as the user typed them.
#[derive(Debug, Deserialize)]
pub struct EntryLineInput {
    pub account_code: String,
    pub side: Side,
    pub amount: String,
    pub vat_code: Option<String>,
    pub vat_amount: Option<String>,
}

impl EntryLineInput {
    /// The amount if it is complete. The user may still be typing it.
    fn parsed_amount(&self) -> Option<Decimal> {
        parse_eur(&self.amount).ok().filter(|a| *a > Decimal::ZERO)
    }

    /// `None` if the line has no usable amount.
    fn vat_line(&self) -> Result<Option<VatLine<'_>>, String> {
        let Some(amount) = self.parsed_amount() else {
            return Ok(None);
        };
        Ok(Some(VatLine {
            account_code: self.account_code.trim(),
            side: self.side,
            amount,
            vat_code: self.vat_code.as_deref(),
            vat_amount: self
                .vat_amount
                .as_deref()
                .map(parse_eur)
                .transpose()
                .map_err(|e| e.to_string())?,
        }))
    }
}

#[derive(Debug, Serialize)]
pub struct EntryLineVat {
    pub vat_code: Option<String>,
    pub vat_rate: Option<String>,
    pub vat_amount: Option<String>,
}

/// The VAT of a line in the voucher form: its code, rate and amount. With `use_default_code` the
/// code is the default of the account, as on `entry_date`.
#[tauri::command]
fn entry_line_vat(
    state: State<'_, AppState>,
    ledger_path: String,
    line: EntryLineInput,
    use_default_code: bool,
    entry_date: Option<NaiveDate>,
) -> Result<EntryLineVat, String> {
    let store = open_confirmed(&state, &ledger_path, "ALV:a ei laskettu")?;
    let code = if use_default_code {
        let date = entry_date.unwrap_or_else(|| Local::now().date_naive());
        store.suggested_vat_code(line.account_code.trim(), date)
    } else {
        store.list_vat_codes().map(|codes| {
            codes
                .into_iter()
                .find(|v| Some(&v.code) == line.vat_code.as_ref())
        })
    }
    .map_err(|e| e.to_string())?;
    let vat_amount = code
        .as_ref()
        .zip(line.parsed_amount())
        .map(|(code, amount)| format!("{:.2}", vat_of_line(code, line.side, amount)));
    Ok(EntryLineVat {
        vat_rate: code.as_ref().map(|v| v.rate.to_string()),
        vat_amount,
        vat_code: code.map(|v| v.code),
    })
}

#[derive(Debug, Serialize)]
pub struct EntryVatLine {
    pub account_code: String,
    pub side: Side,
    pub amount: String,
}

#[derive(Debug, Serialize)]
pub struct EntryVatPosting {
    pub amount: String,
    pub vat_amount: String,
    pub vat_lines: Vec<EntryVatLine>,
}

/// The VAT account lines for `line` of the voucher form. If `includes_vat`, the VAT is taken out of
/// its amount.
#[tauri::command]
fn post_entry_line_vat(
    state: State<'_, AppState>,
    ledger_path: String,
    line: EntryLineInput,
    other_lines: Vec<EntryLineInput>,
    includes_vat: bool,
) -> Result<EntryVatPosting, String> {
    let store = open_confirmed(&state, &ledger_path, "ALV-riviä ei lisätty")?;
    let vat_line = line
        .vat_line()?
        .ok_or("Kirjoita ensin riville summa, esim. 125,50.")?;
    let mut others = Vec::with_capacity(other_lines.len());
    for other in &other_lines {
        others.extend(other.vat_line()?);
    }
    let posting = store
        .post_vat(vat_line, &others, includes_vat)
        .map_err(|e| e.to_string())?;
    Ok(EntryVatPosting {
        amount: format!("{:.2}", posting.net),
        vat_amount: format!("{:.2}", posting.vat_amount),
        vat_lines: posting
            .vat_lines
            .into_iter()
            .map(|l| EntryVatLine {
                account_code: l.account_code,
                side: l.side,
                amount: format!("{:.2}", l.amount),
            })
            .collect(),
    })
}

#[tauri::command]
fn commit_voucher(
    state: State<'_, AppState>,
    ledger_path: String,
    draft: VoucherDraft,
    receipt_paths: Option<Vec<String>>,
) -> Result<Voucher, String> {
    // Validate & read any attached receipts before committing the voucher atomically
    let mut prepared_receipts = Vec::new();
    for path in receipt_paths.unwrap_or_default() {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            prepared_receipts.push(read_receipt_input(&state, trimmed)?);
        }
    }

    let mut store = open_confirmed(&state, &ledger_path, "Tositetta ei kirjattu")?;
    let (voucher, _metas) = store
        .commit_voucher_with_receipts(draft, &prepared_receipts)
        .map_err(|e| e.to_string())?;
    Ok(voucher)
}

/// `draft_version` is the draft's `updated_at` when it was opened for editing.
#[tauri::command]
fn save_staged_voucher(
    state: State<'_, AppState>,
    ledger_path: String,
    draft_id: Option<String>,
    draft_version: Option<DateTime<Utc>>,
    input: StagedVoucherInput,
    receipt_paths: Option<Vec<String>>,
) -> Result<StagedVoucher, String> {
    let mut prepared_receipts = Vec::new();
    for path in receipt_paths.unwrap_or_default() {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            prepared_receipts.push(read_receipt_input(&state, trimmed)?);
        }
    }

    let mut store = open_confirmed(&state, &ledger_path, "Luonnosta ei tallennettu")?;
    // The receipts go in the same transaction, so that the returned draft can be approved: it has
    // nothing the user has not seen.
    match draft_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => store
            .update_staged_voucher_with_receipts(id, input, draft_version, &prepared_receipts)
            .map_err(|e| match e {
                StorageError::StagedVoucherChanged(_) => "Luonnosta on muutettu muualla sen jälkeen, kun avasit sen. Mitään ei tallennettu. Avaa luonnos uudelleen (F8), niin näet muutokset.".into(),
                StorageError::ImportedDraftYear(_) => "Tappiosta tuotua luonnosta ei voi siirtää toiselle tilikaudelle. Vaihda takaisin luonnoksen tilikauteen, tai poista luonnos ja kirjaa tapahtuma uudelleen oikealle tilikaudelle.".into(),
                e => e.to_string(),
            }),
        None => store
            .create_staged_voucher_with_receipts(input, &prepared_receipts)
            .map_err(|e| e.to_string()),
    }
}

/// The accounts to offer in the travel claim form.
#[tauri::command]
fn travel_claim_accounts(
    state: State<'_, AppState>,
    ledger_path: String,
) -> Result<TravelAccounts, String> {
    let store = open_confirmed(&state, &ledger_path, "Matkalaskua ei avattu")?;
    suggest_travel_accounts(&store).map_err(|e| e.to_string())
}

/// The allowances of a travel claim that the user is still typing.
#[tauri::command]
fn calculate_travel_claim(claim: TravelClaimInput) -> Result<TravelCalculation, String> {
    claim
        .parse()
        .and_then(|claim| claim.calculate())
        .map_err(|e| e.to_string())
}

#[derive(Debug, Deserialize)]
pub struct TravelBookingInput {
    pub allowance_account: String,
    pub cost_account: String,
    pub payable_account: String,
    /// For each cost of the claim.
    pub cost_vat_codes: Vec<Option<String>>,
}

/// Create a voucher draft for a travel claim, with its PDF and the receipts attached.
#[tauri::command]
fn save_travel_claim(
    state: State<'_, AppState>,
    ledger_path: String,
    claim: TravelClaimInput,
    booking: TravelBookingInput,
    receipt_paths: Vec<String>,
) -> Result<StagedVoucher, String> {
    let claim = claim.parse().map_err(|e| e.to_string())?;
    let receipts = receipt_paths
        .iter()
        .map(|path| read_receipt_input(&state, path))
        .collect::<Result<Vec<_>, _>>()?;
    let mut store = open_confirmed(&state, &ledger_path, "Matkalaskua ei tallennettu")?;
    let booking = TravelBooking {
        allowance_account: booking.allowance_account,
        cost_account: booking.cost_account,
        payable_account: booking.payable_account,
        cost_vat_codes: booking.cost_vat_codes,
    };
    create_travel_claim_draft(&mut store, &claim, &booking, receipts).map_err(|e| e.to_string())
}

#[tauri::command]
fn commit_staged_voucher(
    state: State<'_, AppState>,
    ledger_path: String,
    staged_voucher_id: String,
    draft_version: DateTime<Utc>,
) -> Result<ApprovedDraft, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Luonnosta ei kirjattu")?;
    let (voucher, invoice_changes) = store
        .commit_staged_voucher_with_changes(&staged_voucher_id, Some(draft_version))
        .map_err(approval_error)?;
    Ok(ApprovedDraft {
        voucher,
        invoice_changes,
    })
}

#[derive(Debug, Serialize)]
pub struct ApprovedDraft {
    #[serde(flatten)]
    pub voucher: Voucher,
    /// The invoices that the voucher opened again or made paid again.
    pub invoice_changes: Vec<ReversalInvoiceChange>,
}

fn approval_error(err: StorageError) -> String {
    match err {
        StorageError::StagedVoucherChanged(_) => {
            "Luonnosta on muutettu muualla, eikä sitä kirjattu. Tarkista se ja hyväksy uudelleen."
                .into()
        }
        e => e.to_string(),
    }
}

/// A draft as the user saw it when approving it.
#[derive(Debug, Deserialize)]
pub struct SeenDraft {
    pub id: String,
    pub updated_at: DateTime<Utc>,
}

/// A draft that bulk approval did not book.
#[derive(Debug, Serialize)]
pub struct RefusedDraft {
    pub entry_date: NaiveDate,
    pub description: String,
    pub error: String,
}

#[derive(Debug, Default, Serialize)]
pub struct BulkCommitResult {
    pub committed: Vec<Voucher>,
    pub refused: Vec<RefusedDraft>,
    /// The invoices that the vouchers opened again or made paid again, with their final status.
    pub invoice_changes: Vec<ReversalInvoiceChange>,
}

/// Book the `approved` drafts. Each draft is booked or refused on its own. One can become invalid here although it was fine on
/// screen, for example when an earlier draft reverses the same voucher.
fn commit_staged_vouchers_in_store(
    store: &mut LedgerStore,
    target_fy_id: &str,
    approved: &[SeenDraft],
) -> Result<BulkCommitResult, String> {
    let pending = store
        .list_staged_vouchers(Some(target_fy_id), Some(StagedVoucherStatus::Pending))
        .map_err(|e| e.to_string())?;

    let seen_versions: HashMap<&str, DateTime<Utc>> = approved
        .iter()
        .map(|d| (d.id.as_str(), d.updated_at))
        .collect();
    let mut result = BulkCommitResult::default();
    for draft in pending {
        let Some(seen) = seen_versions.get(draft.id.as_str()) else {
            continue;
        };
        match store.commit_staged_voucher_with_changes(&draft.id, Some(*seen)) {
            Ok((voucher, invoices)) => {
                result.committed.push(voucher);
                ReversalInvoiceChange::merge(&mut result.invoice_changes, invoices);
            }
            Err(e) => result.refused.push(RefusedDraft {
                entry_date: draft.entry_date,
                description: draft.description,
                error: approval_error(e),
            }),
        }
    }
    Ok(result)
}

#[tauri::command]
fn commit_all_staged_vouchers(
    state: State<'_, AppState>,
    ledger_path: String,
    drafts: Vec<SeenDraft>,
) -> Result<BulkCommitResult, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Luonnoksia ei kirjattu")?;
    let preferred_fy = current_fy_id(&state);
    let fys = store.list_fiscal_years().map_err(|e| e.to_string())?;
    let target_fy_id = preferred_fy
        .filter(|id| fys.iter().any(|f| f.id == *id))
        .or_else(|| {
            fys.iter()
                .rev()
                .find(|f| f.status == PeriodStatus::Open)
                .map(|f| f.id.clone())
        })
        .ok_or_else(|| "Ei aktiivista tilikautta.".to_string())?;

    commit_staged_vouchers_in_store(&mut store, &target_fy_id, &drafts)
}

/// `ledger_path` is the ledger where the user saw the difference.
#[tauri::command]
fn draft_opening_difference(
    state: State<'_, AppState>,
    ledger_path: String,
    fiscal_year_id: String,
) -> Result<StagedVoucher, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Luonnosta ei tehty")?;
    store
        .draft_opening_difference(&fiscal_year_id)
        .map_err(|e| e.to_string())
}

/// `ledger_path` is the ledger where the user confirmed the deletion.
#[tauri::command]
fn delete_staged_voucher(
    state: State<'_, AppState>,
    ledger_path: String,
    staged_voucher_id: String,
    draft_version: DateTime<Utc>,
) -> Result<(), String> {
    let mut store = open_confirmed(&state, &ledger_path, "Luonnosta ei poistettu")?;
    store
        .delete_staged_voucher_if_unchanged(&staged_voucher_id, Some(draft_version))
        .map(|_| ())
        .map_err(|e| match e {
            StorageError::StagedVoucherChanged(_) => {
                "Luonnosta on muutettu muualla, eikä sitä poistettu. Tarkista se ennen poistamista."
                    .into()
            }
            e => e.to_string(),
        })
}

#[derive(Debug, Serialize)]
pub struct AttachedReceipt {
    #[serde(flatten)]
    pub meta: StagedReceiptMeta,
    pub draft_version: DraftVersionChange,
}

#[tauri::command]
fn attach_staged_receipt_file(
    state: State<'_, AppState>,
    ledger_path: String,
    staged_voucher_id: String,
    file_path: String,
) -> Result<AttachedReceipt, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Kuittia ei liitetty")?;
    let (filename, mime, bytes) = read_receipt_input(&state, &file_path)?;
    store
        .attach_staged_receipt_versioned(&staged_voucher_id, &filename, mime, &bytes)
        .map(|(meta, draft_version)| AttachedReceipt {
            meta,
            draft_version,
        })
        .map_err(|e| e.to_string())
}

#[derive(Debug, Serialize)]
pub struct CaptureImportFailure {
    /// The path as the UI sent it, so that it can offer to try again.
    pub path: String,
    pub filename: String,
    pub error: String,
}

#[derive(Debug, Default, Serialize)]
pub struct CaptureImportSummary {
    pub imported: usize,
    pub already_imported: usize,
    /// Names of fiscal years, other than the one on screen, that received drafts.
    pub other_fiscal_years: Vec<String>,
    pub failures: Vec<CaptureImportFailure>,
}

fn read_capture(state: &State<'_, AppState>, raw: &str) -> Result<Capture, String> {
    let pb = require_approved_read_path(state, raw)?;
    let bytes = read_bounded_file(&pb, MAX_PACKAGE_BYTES, "Kuittipaketin")?;
    Capture::decode(&bytes).map_err(|e| e.to_string())
}

/// Import receipt packages (`.kuitti`) as drafts. Each package succeeds or fails on its own.
///
/// `ledger_path` is the ledger on screen when the user started. Another one can be opened from
/// the OS while the file dialog is up, and must not receive these receipts.
#[tauri::command]
fn import_captures(
    state: State<'_, AppState>,
    ledger_path: String,
    paths: Vec<String>,
) -> Result<CaptureImportSummary, String> {
    let (path, mut store) = open_active(&state)?;
    if path.display().to_string() != ledger_path {
        return Err(
            "Kirjanpito vaihtui kesken tuonnin. Kuittipaketteja ei tuotu, yritä uudelleen.".into(),
        );
    }
    let active_fy = current_fy_id(&state);
    let mut summary = CaptureImportSummary::default();
    for path in &paths {
        let outcome = read_capture(&state, path)
            .and_then(|capture| import_capture(&mut store, &capture).map_err(|e| e.to_string()));
        match outcome {
            Ok(CaptureImportOutcome::Imported(draft)) => {
                summary.imported += 1;
                if active_fy.as_deref() != Some(draft.fiscal_year_id.as_str()) {
                    // Looked up now: the year may have been created during the import.
                    let name = store
                        .get_fiscal_year(&draft.fiscal_year_id)
                        .map_or(draft.fiscal_year_id, |f| f.name);
                    if !summary.other_fiscal_years.contains(&name) {
                        summary.other_fiscal_years.push(name);
                    }
                }
            }
            Ok(CaptureImportOutcome::AlreadyImported { .. }) => summary.already_imported += 1,
            Err(error) => summary.failures.push(CaptureImportFailure {
                path: path.clone(),
                filename: Path::new(path)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                error,
            }),
        }
    }
    Ok(summary)
}

/// `ledger_path` is the ledger where the user confirmed the deletion.
#[tauri::command]
fn delete_staged_receipt(
    state: State<'_, AppState>,
    ledger_path: String,
    staged_receipt_id: String,
) -> Result<DraftVersionChange, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Kuittia ei poistettu")?;
    store
        .delete_staged_receipt(&staged_receipt_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_staged_receipt_preview(
    state: State<'_, AppState>,
    staged_receipt_id: String,
) -> Result<StagedReceiptPreviewResponse, String> {
    let (_path, store) = open_active(&state)?;
    let receipt = store
        .get_staged_receipt(&staged_receipt_id)
        .map_err(|e| e.to_string())?;
    Ok(StagedReceiptPreviewResponse { meta: receipt.meta })
}

#[tauri::command]
fn get_mcp_config(
    state: State<'_, AppState>,
    read_only: bool,
    allow_direct_commit: bool,
    use_desktop_binary: bool,
    allowed_dirs: Option<Vec<String>>,
) -> Result<String, String> {
    let (path, _store) = open_active(&state)?;
    let abs_path = std::fs::canonicalize(&path).unwrap_or(path);
    let command = if use_desktop_binary {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(String::from))
            .unwrap_or_else(|| "kirja-desktop".to_string())
    } else {
        "kirja".to_string()
    };
    let canon_dirs: Vec<PathBuf> = allowed_dirs
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let p = PathBuf::from(&s);
            std::fs::canonicalize(&p).unwrap_or(p)
        })
        .collect();
    let cfg = kirja_mcp::build_client_config_json(
        &command,
        &abs_path,
        read_only,
        allow_direct_commit,
        &canon_dirs,
    );
    serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())
}

#[tauri::command]
fn suggest_reversal_date(
    state: State<'_, AppState>,
    voucher_id: String,
) -> Result<ReversalDateSuggestion, String> {
    let (_path, store) = open_active(&state)?;
    store
        .suggest_reversal_date(&voucher_id)
        .map_err(|e| e.to_string())
}

/// `ledger_path` is the ledger where the user confirmed the reversal.
#[tauri::command]
fn reverse_voucher(
    state: State<'_, AppState>,
    ledger_path: String,
    voucher_id: String,
    reversal_date: NaiveDate,
    custom_description: Option<String>,
) -> Result<Voucher, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Korjaustositetta ei kirjattu")?;
    reverse_voucher_in_store(&mut store, &voucher_id, reversal_date, custom_description)
}

fn reverse_voucher_in_store(
    store: &mut LedgerStore,
    voucher_id: &str,
    reversal_date: NaiveDate,
    custom_description: Option<String>,
) -> Result<Voucher, String> {
    // No explicit series: the ledger's single series, or `KO` in multi-series mode.
    store
        .reverse_voucher(voucher_id, reversal_date, None, custom_description)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn attach_receipt_file(
    state: State<'_, AppState>,
    ledger_path: String,
    voucher_id: String,
    file_path: String,
) -> Result<ReceiptMeta, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Kuittia ei liitetty")?;
    let (filename, mime, bytes) = read_receipt_input(&state, &file_path)?;
    store
        .store_and_attach_receipt(&voucher_id, &filename, mime, &bytes)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_voucher_receipts(
    state: State<'_, AppState>,
    voucher_id: String,
) -> Result<Vec<ReceiptMeta>, String> {
    let (_path, store) = open_active(&state)?;
    store
        .list_voucher_receipts(&voucher_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_receipt_preview(
    state: State<'_, AppState>,
    receipt_id: String,
) -> Result<ReceiptPreviewResponse, String> {
    let (_path, store) = open_active(&state)?;
    let receipt = store.get_receipt(&receipt_id).map_err(|e| e.to_string())?;
    Ok(ReceiptPreviewResponse { meta: receipt.meta })
}

#[tauri::command]
fn export_receipt_file(
    state: State<'_, AppState>,
    receipt_id: String,
    output_path: String,
) -> Result<ReceiptExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let (_path, store) = open_active(&state)?;
    let receipt = store.get_receipt(&receipt_id).map_err(|e| e.to_string())?;
    std::fs::write(&dest, &receipt.content).map_err(|e| {
        format!(
            "Kuitin tallennus polkuun '{}' epäonnistui: {e}",
            dest.display()
        )
    })?;
    Ok(ReceiptExportResponse {
        output_path: dest.display().to_string(),
        filename: receipt.meta.filename,
        byte_size: receipt.content.len(),
        sha256_hex: receipt.meta.sha256_hex,
    })
}

#[tauri::command]
fn preview_tlk_file(
    state: State<'_, AppState>,
    tlk_path: String,
    sort_order: Option<TlkSortOrder>,
    separate_opening_series: Option<bool>,
) -> Result<TlkReviewPlan, String> {
    let tlk_pb = require_approved_read_path(&state, &tlk_path)?;
    let bytes = read_bounded_file(&tlk_pb, MAX_IMPORT_BYTES, "TLK-tiedoston")?;
    let tlk = parse_tlk_bytes(&bytes).map_err(|e| e.to_string())?;
    // Use the open ledger's single series (when configured); otherwise the classic MU/TP split.
    let ledger_series = open_active(&state)
        .ok()
        .and_then(|(_, store)| store.single_series_code().ok().flatten());
    let options = TlkImportOptions {
        sort_order: sort_order.unwrap_or_default(),
        separate_opening_series: separate_opening_series.unwrap_or(true) && ledger_series.is_none(),
    };
    Ok(tlk.build_review_plan(ledger_series.as_deref().unwrap_or("MU"), options))
}

/// Make the ledger a Tappio file is imported into the open one.
fn activate_tlk_target(state: &State<'_, AppState>, path: &Path) -> Result<(), String> {
    approve_read_path(state, path);
    let mut guard = state
        .active_path
        .lock()
        .map_err(|_| STATE_LOST.to_string())?;
    *guard = Some(path.to_path_buf());
    Ok(())
}

#[tauri::command]
fn commit_tlk_review(
    state: State<'_, AppState>,
    req: CommitTlkReviewRequest,
) -> Result<CommitTlkReviewResponse, String> {
    let tlk_pb = require_approved_read_path(&state, &req.tlk_path)?;
    let bytes = read_bounded_file(&tlk_pb, MAX_IMPORT_BYTES, "TLK-tiedoston")?;
    let tlk = parse_tlk_bytes(&bytes).map_err(|e| e.to_string())?;
    const CHANGED: &str = "Kirjanpito tai Tappio-tiedosto muuttui vahvistuksen aikana. Mitään ei tuotu. Tarkista tapahtumat ja yritä uudelleen.";

    // A new ledger appears only if the import succeeds. It is declared before the store, so the
    // store is closed first.
    let (provisional, target_pb, mut store) = if let Some(target) = req.target_kirja_path {
        let pb = require_approved_write_path(&state, &target)?;
        let (provisional, store) = if ledger_file_exists(&pb) {
            (None, LedgerStore::open(&pb).map_err(|e| e.to_string())?)
        } else if req.repeat_approval.is_some() {
            // The ledger the user was asked about is gone: do not create another in its place.
            return Err(CHANGED.into());
        } else {
            let (provisional, store) = LedgerStore::create_provisional(
                &pb,
                InitLedgerParams {
                    org_name: tlk.title.clone(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Custom,
                    fiscal_year_name: tlk.title.clone(),
                    fiscal_year_start: tlk.start_date,
                    fiscal_year_end: tlk.end_date,
                },
            )
            .map_err(|e| e.to_string())?;
            (Some(provisional), store)
        };
        (provisional, pb, store)
    } else {
        let (path, store) = open_active(&state)?;
        (None, path, store)
    };

    let target_path = target_pb.display().to_string();
    let tlk_sha256 = compute_sha256_hex(&bytes);
    let approved = req.repeat_approval.is_some();
    let repeated = match req.repeat_approval {
        None => RepeatedTappioImport::Refuse,
        Some(a) if a.target_path == target_path && a.tlk_sha256 == tlk_sha256 => {
            RepeatedTappioImport::AllowAfter {
                ledger_state: a.ledger_state,
            }
        }
        Some(_) => return Err(CHANGED.into()),
    };

    let mut commit_drafts: Vec<VoucherDraft> = Vec::new();
    let mut stage_inputs: Vec<StagedVoucherInput> = Vec::new();
    let mut skipped_documents: Vec<TlkSkippedDocument> = Vec::new();

    for item in req.items {
        let ref_label = item
            .reference
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| match item.original_number {
                Some(n) => format!("TLK-{n}"),
                None => TLK_OPENING_REFERENCE.into(),
            });
        let desc = if item.description.trim().is_empty() {
            match item.original_number {
                Some(n) => format!("Tappio tosite #{n}"),
                None => format!("Tilikauden avaus ({})", tlk.title),
            }
        } else {
            item.description.trim().to_string()
        };
        let series = if item.series_code.trim().is_empty() {
            "MU".to_string()
        } else {
            item.series_code.trim().to_ascii_uppercase()
        };

        match item.action {
            TlkReviewAction::Commit => {
                let mut lines = Vec::with_capacity(item.lines.len());
                for (l_idx, l) in item.lines.iter().enumerate() {
                    let amt = parse_eur(&l.amount).map_err(|e| {
                        format!(
                            "Virheellinen summa rivillä {} ({}): {e}",
                            l_idx + 1,
                            ref_label
                        )
                    })?;
                    if amt <= Decimal::ZERO {
                        continue;
                    }
                    lines.push(VoucherLineDraft {
                        account_code: l.account_code.trim().to_string(),
                        side: l.side,
                        amount: amt,
                        description: l
                            .description
                            .as_ref()
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty()),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                    });
                }
                commit_drafts.push(VoucherDraft {
                    fiscal_year_id: String::new(),
                    series_code: series,
                    entry_date: item.entry_date,
                    description: desc,
                    reference: Some(ref_label),
                    corrects_voucher_id: None,
                    lines,
                });
            }
            TlkReviewAction::StageDraft => {
                let mut lines = Vec::new();
                for (l_idx, l) in item.lines.iter().enumerate() {
                    // A draft can be unfinished.
                    if l.amount.trim().is_empty() {
                        continue;
                    }
                    let amt = parse_eur(&l.amount).map_err(|e| {
                        format!(
                            "Virheellinen summa rivillä {} ({}): {e}",
                            l_idx + 1,
                            ref_label
                        )
                    })?;
                    if amt > Decimal::ZERO {
                        lines.push(VoucherLineDraft {
                            account_code: l.account_code.trim().to_string(),
                            side: l.side,
                            amount: amt,
                            description: l
                                .description
                                .as_ref()
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty()),
                            vat_code: None,
                            vat_rate: None,
                            vat_amount: None,
                        });
                    }
                }
                let note = match &item.issue {
                    Some(iss) => format!("Tappio {ref_label}: {iss}"),
                    None => format!("Tappio {ref_label} — siirretty luonnoksiin tarkistettavaksi"),
                };
                stage_inputs.push(StagedVoucherInput {
                    fiscal_year_id: String::new(),
                    series_code: series,
                    entry_date: item.entry_date,
                    description: desc,
                    reference: Some(ref_label),
                    corrects_voucher_id: None,
                    source: Some("tappio-tlk".into()),
                    notes: Some(note),
                    lines,
                });
            }
            TlkReviewAction::Skip => {
                let nonzero = item
                    .lines
                    .iter()
                    .filter(|l| parse_eur(&l.amount).is_ok_and(|a| a > Decimal::ZERO))
                    .count();
                skipped_documents.push(TlkSkippedDocument {
                    original_number: item.original_number.unwrap_or(0),
                    date: item.entry_date,
                    description: desc,
                    line_count: item.lines.len(),
                    nonzero_line_count: nonzero,
                    reason: item
                        .issue
                        .unwrap_or_else(|| "Ohitettu tarkistustaulukossa".into()),
                });
            }
        }
    }

    let accounts = tlk.to_kirja_accounts();
    let accounts_imported = accounts.len();
    let import = TappioYearImport {
        name: tlk.title.clone(),
        start_date: tlk.start_date,
        end_date: tlk.end_date,
        accounts,
        vouchers: commit_drafts,
        drafts: stage_inputs,
    };
    let (fy, committed_vouchers, staged) = match store
        .import_tappio_year(import, repeated)
        .map_err(|e| e.to_string())?
    {
        TappioImportOutcome::Imported {
            fiscal_year,
            vouchers,
            drafts,
        } => (fiscal_year, vouchers, drafts),
        TappioImportOutcome::Refused(Some(earlier)) if !approved => {
            return Ok(CommitTlkReviewResponse {
                summary: None,
                repeat: Some(TlkRepeat {
                    target_path,
                    tlk_sha256,
                    ledger_state: earlier.ledger_state,
                    earlier_imports: earlier.count,
                }),
            });
        }
        TappioImportOutcome::Refused(_) => return Err(CHANGED.into()),
    };

    if let Some(provisional) = provisional {
        provisional.publish(store).map_err(|e| e.to_string())?;
    }
    // Only now, so that a refused or failed import does not switch the open ledger.
    activate_tlk_target(&state, &target_pb)?;
    set_current_fy_id(&state, Some(fy.id.clone()));

    let mut vouchers_by_series: BTreeMap<String, usize> = BTreeMap::new();
    for v in &committed_vouchers {
        *vouchers_by_series.entry(v.series_code.clone()).or_insert(0) += 1;
    }

    Ok(CommitTlkReviewResponse {
        repeat: None,
        summary: Some(ImportTlkSummary {
            target_path,
            title: tlk.title,
            sort_order: req.sort_order.unwrap_or_default(),
            separate_opening_series: req.separate_opening_series.unwrap_or(true),
            accounts_imported,
            documents_in_file: tlk.documents.len(),
            vouchers_committed: committed_vouchers.len(),
            vouchers_staged: staged.len(),
            vouchers_by_series,
            documents_skipped: skipped_documents.len(),
            skipped_documents,
            warnings: tlk.warnings,
        }),
    })
}

#[tauri::command]
fn import_tlk_file(
    state: State<'_, AppState>,
    tlk_path: String,
    target_kirja_path: Option<String>,
    sort_order: Option<TlkSortOrder>,
    separate_opening_series: Option<bool>,
) -> Result<ImportTlkSummary, String> {
    let tlk_pb = require_approved_read_path(&state, &tlk_path)?;
    let bytes = read_bounded_file(&tlk_pb, MAX_IMPORT_BYTES, "TLK-tiedoston")?;
    let tlk = parse_tlk_bytes(&bytes).map_err(|e| e.to_string())?;

    // A new ledger appears only if the import succeeds. It is declared before the store, so the
    // store is closed first.
    let (provisional, target_pb, mut store) = if let Some(target) = target_kirja_path {
        let pb = require_approved_write_path(&state, &target)?;
        let (provisional, store) = if ledger_file_exists(&pb) {
            (None, LedgerStore::open(&pb).map_err(|e| e.to_string())?)
        } else {
            let (provisional, store) = LedgerStore::create_provisional(
                &pb,
                InitLedgerParams {
                    org_name: tlk.title.clone(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Custom,
                    fiscal_year_name: tlk.title.clone(),
                    fiscal_year_start: tlk.start_date,
                    fiscal_year_end: tlk.end_date,
                },
            )
            .map_err(|e| e.to_string())?;
            (Some(provisional), store)
        };
        (provisional, pb, store)
    } else {
        let (path, store) = open_active(&state)?;
        (None, path, store)
    };

    // A single-series ledger keeps every imported voucher (including opening balances) in its series.
    let ledger_series = store.single_series_code().map_err(|e| e.to_string())?;
    let options = TlkImportOptions {
        sort_order: sort_order.unwrap_or_default(),
        separate_opening_series: separate_opening_series.unwrap_or(true) && ledger_series.is_none(),
    };
    let plan = tlk.plan_voucher_drafts("", ledger_series.as_deref().unwrap_or("MU"), options);
    let accounts = tlk.to_kirja_accounts();
    let accounts_imported = accounts.len();
    let import = TappioYearImport {
        name: tlk.title.clone(),
        start_date: tlk.start_date,
        end_date: tlk.end_date,
        accounts,
        vouchers: plan.drafts,
        drafts: Vec::new(),
    };
    // No way to confirm a repeated import here: `commit_tlk_review` asks the user.
    let (fy, committed_vouchers) =
        match store
            .import_tappio_year(import, RepeatedTappioImport::Refuse)
            .map_err(|e| e.to_string())?
        {
            TappioImportOutcome::Imported {
                fiscal_year,
                vouchers,
                ..
            } => (fiscal_year, vouchers),
            TappioImportOutcome::Refused(_) => return Err(
                "Tilikaudella on jo tositteita tai luonnoksia, jotka on tuotu Tappiosta tai voivat olla tilinavaus. Mitään ei tuotu."
                    .into(),
            ),
        };
    if let Some(provisional) = provisional {
        provisional.publish(store).map_err(|e| e.to_string())?;
    }
    // Only now, so that a refused or failed import does not switch the open ledger.
    activate_tlk_target(&state, &target_pb)?;
    set_current_fy_id(&state, Some(fy.id.clone()));

    let mut vouchers_by_series: BTreeMap<String, usize> = BTreeMap::new();
    for v in &committed_vouchers {
        *vouchers_by_series.entry(v.series_code.clone()).or_insert(0) += 1;
    }

    Ok(ImportTlkSummary {
        target_path: target_pb.display().to_string(),
        title: tlk.title,
        sort_order: plan.sort_order,
        separate_opening_series: options.separate_opening_series,
        accounts_imported,
        documents_in_file: plan.total_documents,
        vouchers_committed: committed_vouchers.len(),
        vouchers_staged: 0,
        vouchers_by_series,
        documents_skipped: plan.skipped.len(),
        skipped_documents: plan.skipped,
        warnings: plan.warnings,
    })
}

#[tauri::command]
fn preview_camt_statement(
    state: State<'_, AppState>,
    req: CamtPreviewRequest,
) -> Result<CamtPreviewResponse, String> {
    let (_path, store) = open_active(&state)?;
    let xml = read_camt_file(&state, &req.xml_path)?;
    preview_camt(&store, &xml, &req)
}

fn read_camt_file(state: &State<'_, AppState>, xml_path: &str) -> Result<String, String> {
    let xml_pb = require_approved_read_path(state, xml_path)?;
    let raw = read_bounded_file(&xml_pb, MAX_IMPORT_BYTES, "CAMT.053-tiedoston")?;
    String::from_utf8(raw)
        .map_err(|e| format!("CAMT.053-tiedosto ei ole kelvollista UTF-8:aa: {e}"))
}

fn preview_camt(
    store: &LedgerStore,
    xml: &str,
    req: &CamtPreviewRequest,
) -> Result<CamtPreviewResponse, String> {
    let stmt = parse_camt053(xml).map_err(|e| e.to_string())?;
    let events = stmt.to_staging_events(&req.bank_account, &req.default_contra, &req.rules);
    let skipped_rows = stmt
        .skipped_entries()
        .into_iter()
        .map(|s| CsvSkippedRow {
            row_number: s.index + 1,
            reason: s.reason,
            raw_preview: s.entry_reference.unwrap_or_default(),
        })
        .collect();
    let preview = preview_statement(store, events, skipped_rows, &req.bank_account, None)?;
    // Everything that the ledger and the settings have added to the file. The marks of possible
    // duplicates and of rows that can't be booked have their own checks. Accounts suggested from
    // earlier vouchers are only a start for the user, so another voucher booked meanwhile doesn't
    // make the preview old.
    let mut plan = preview.matched_events.clone();
    for ev in &mut plan {
        ev.possible_duplicate = None;
        ev.blocked = None;
    }
    let plan = serde_json::to_vec(&(compute_sha256_hex(xml.as_bytes()), plan))
        .map_err(|e| e.to_string())?;
    Ok(CamtPreviewResponse {
        preview,
        plan_sha256: compute_sha256_hex(&plan),
    })
}

/// Match `events` with the ledger, and mark the ones that can't be booked.
fn preview_statement(
    store: &LedgerStore,
    mut events: Vec<CsvStagingEvent>,
    skipped_rows: Vec<CsvSkippedRow>,
    bank_account: &str,
    series_code: Option<&str>,
) -> Result<StatementPreview, String> {
    let mut find = || {
        let vat_codes = store.list_vat_codes()?;
        let duplicates = store.possible_duplicates(&csv_statement_rows(&events, bank_account))?;
        let possible_duplicate_count = duplicates.len();
        mark_csv_duplicates(&mut events, duplicates);
        let matched_invoice_count = annotate_csv_events_with_open_invoices(
            &mut events,
            &store.list_open_invoices(None)?,
            &vat_codes,
            &store
                .default_vat_payable_account()
                .unwrap_or_else(|_| "2939".to_string()),
        );
        let matched_payroll_count =
            annotate_csv_events_with_payroll(&mut events, &mut store.payroll_payables()?);
        let matched_events = events.clone();
        let latest_date = events.iter().map(|ev| ev.entry_date).max();
        let history = suggest_accounts_from_history(
            &mut events,
            &store.list_recent_vouchers(latest_date.unwrap_or_default())?,
            &store.list_accounts()?,
            &vat_codes,
            bank_account,
        );
        let series = match series_code {
            Some(series) => series.to_string(),
            None => store.default_series("PA")?,
        };
        let items: Vec<_> = events
            .iter()
            .map(|ev| {
                let fy_id = store.fiscal_year_for_entry(ev.entry_date, None)?;
                Ok(ev.to_statement_voucher(&fy_id, &series, &vat_codes, bank_account))
            })
            .collect::<Result<_, StorageError>>()?;
        for (ev, issue) in events.iter_mut().zip(store.statement_issues(&items)?) {
            ev.blocked = issue;
        }
        Ok((
            matched_invoice_count,
            matched_payroll_count,
            possible_duplicate_count,
            history,
            matched_events,
        ))
    };
    let (
        matched_invoice_count,
        matched_payroll_count,
        possible_duplicate_count,
        history,
        matched_events,
    ) = find().map_err(|e: StorageError| e.to_string())?;
    Ok(StatementPreview {
        events,
        skipped_rows,
        matched_invoice_count,
        matched_payroll_count,
        possible_duplicate_count,
        history_suggestion_count: history.suggested,
        open_account_count: history.open,
        matched_events,
    })
}

/// Refuse to book a CAMT.053 statement if its file, or what it was matched with, has changed since
/// the preview. The rows themselves can differ from the file: the user may edit and remove them.
fn check_camt_preview(
    store: &LedgerStore,
    xml: &str,
    previewed: &PreviewedCamtFile,
) -> Result<(), String> {
    let now = preview_camt(store, xml, &previewed.request)?;
    if now.plan_sha256 != previewed.plan_sha256 {
        return Err(
            "Tiliote tai sen täsmäytys laskuihin tai palkkavelkoihin on muuttunut esikatselun \
             jälkeen. Yhtään tapahtumaa ei kirjattu. Esikatsele tiliote uudelleen."
                .into(),
        );
    }
    Ok(())
}

/// How many of the rows with an invoice to settle were booked.
fn count_reconciled(has_invoice: &[bool], skipped: &[PossibleDuplicate]) -> usize {
    let all = has_invoice.iter().filter(|i| **i).count();
    all - skipped.iter().filter(|d| has_invoice[d.index]).count()
}

#[tauri::command]
fn inspect_csv_statement(
    state: State<'_, AppState>,
    csv_path: String,
    delimiter: Option<String>,
    has_header: Option<bool>,
) -> Result<CsvInspection, String> {
    let csv_pb = require_approved_read_path(&state, &csv_path)?;
    let bytes = read_bounded_file(&csv_pb, MAX_IMPORT_BYTES, "CSV-tiedoston")?;
    let delim = delimiter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_delimiter_spec)
        .transpose()
        .map_err(|e| e.to_string())?;
    inspect_csv_bytes(&bytes, delim, has_header.unwrap_or(true)).map_err(|e| e.to_string())
}

#[tauri::command]
fn preview_csv_statement(
    state: State<'_, AppState>,
    req: CsvPreviewRequest,
) -> Result<CsvPreviewResponse, String> {
    let csv_pb = require_approved_read_path(&state, &req.csv_path)?;
    let bytes = read_bounded_file(&csv_pb, MAX_IMPORT_BYTES, "CSV-tiedoston")?;
    let default_vat_rate = if req.default_vat_rate.trim().is_empty() {
        rust_decimal::Decimal::ZERO
    } else {
        parse_eur(&req.default_vat_rate)
            .map_err(|e| format!("Virheellinen ALV-prosentti '{}': {e}", req.default_vat_rate))?
            .normalize()
    };
    let stmt = parse_csv_statement_bytes(&bytes, &req.mapping).map_err(|e| e.to_string())?;
    let bank_account = req.bank_account.clone();
    let defaults = CsvImportDefaults {
        bank_account: req.bank_account,
        credit_account: req.credit_account,
        debit_account: req.debit_account,
        vat_debit_account: req.vat_debit_account,
        vat_credit_account: req.vat_credit_account,
        default_vat_rate,
        rules: req.rules,
    };
    let events = stmt.to_staging_events(&defaults);
    let (_path, store) = open_active(&state)?;
    let vat_codes = store.list_vat_codes().map_err(|e| e.to_string())?;
    check_csv_vat_rates(&events, &vat_codes).map_err(|e| e.to_string())?;
    Ok(CsvPreviewResponse {
        encoding: stmt.encoding,
        delimiter: stmt.delimiter,
        preview: preview_statement(
            &store,
            events,
            stmt.skipped_rows,
            &bank_account,
            req.series_code.as_deref(),
        )?,
    })
}

fn csv_event_voucher(
    ev: &CsvCommitEventInput,
    fiscal_year_id: &str,
    series_code: &str,
    vat_codes: &[VatCode],
    bank_account: &str,
) -> Result<StatementVoucher, String> {
    let gross_amount = parse_csv_amount(&ev.gross_amount).map_err(|_| {
        format!(
            "Rivi {}: virheellinen summa '{}'",
            ev.row_number, ev.gross_amount
        )
    })?;
    let vat_rate = if ev.vat_rate.trim().is_empty() {
        rust_decimal::Decimal::ZERO
    } else {
        parse_eur(&ev.vat_rate)
            .map_err(|_| {
                format!(
                    "Rivi {}: virheellinen ALV-% '{}'",
                    ev.row_number, ev.vat_rate
                )
            })?
            .normalize()
    };
    let staging = CsvStagingEvent {
        row_number: ev.row_number,
        transaction_label: ev.transaction_label.clone(),
        direction: ev.direction,
        entry_date: ev.entry_date,
        gross_amount,
        vat_rate,
        vat_code: ev.vat_code.clone(),
        source_account: ev.source_account.clone(),
        target_account: ev.target_account.clone(),
        vat_account: ev.vat_account.clone(),
        description: ev.description.clone(),
        reference: ev.reference.clone(),
        matched_invoice_id: ev.matched_invoice_id.clone(),
        matched_invoice_basis: ev.matched_invoice_basis.clone(),
        matched_invoice_lines: ev.matched_invoice_lines.clone(),
        needs_invoice_lines: false,
        partial_invoice_id: ev.partial_invoice_id.clone(),
        matched_invoice_number: None,
        matched_invoice_buyer: None,
        matched_invoice_confidence: None,
        same_payment_as: None,
        matched_payroll: ev.matched_payroll.clone(),
        match_note: None,
        statement_text: ev
            .statement_text
            .clone()
            .unwrap_or_else(|| ev.description.clone()),
        possible_duplicate: None,
        history_voucher: None,
        may_pay_booked_invoice: false,
        blocked: None,
        is_account_from_rule: false,
        is_archive_reference: false,
        is_text_only_type: false,
        invoice_match: None,
    };
    let Some(ref inputs) = ev.lines else {
        return staging
            .to_statement_voucher(fiscal_year_id, series_code, vat_codes, bank_account)
            .map_err(|e| e.to_string());
    };
    let non_empty = |s: &Option<String>| {
        s.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let lines = inputs
        .iter()
        .enumerate()
        .map(|(idx, l)| {
            let amount = parse_eur(&l.amount).map_err(|_| {
                format!(
                    "Rivi {}, vientirivi {}: virheellinen summa '{}'",
                    ev.row_number,
                    idx + 1,
                    l.amount
                )
            })?;
            Ok(VoucherLineDraft {
                account_code: l.account_code.trim().to_string(),
                side: l.side,
                amount,
                description: non_empty(&l.description),
                vat_code: non_empty(&l.vat_code),
                vat_rate: l.vat_rate,
                vat_amount: l.vat_amount,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    staging
        .to_voucher_draft_with_lines(fiscal_year_id, series_code, lines, vat_codes)
        .map(|draft| staging.statement_voucher(draft, bank_account))
        .map_err(|e| e.to_string())
}

/// The lines a CSV event would be booked with, as the starting point for editing them.
#[tauri::command]
fn get_csv_event_lines(
    state: State<'_, AppState>,
    event: CsvCommitEventInput,
) -> Result<Vec<VoucherLineDraft>, String> {
    let (_path, store) = open_active(&state)?;
    let vat_codes = store.list_vat_codes().map_err(|e| e.to_string())?;
    // The fiscal year and series do not affect the lines
    Ok(csv_event_voucher(&event, "", "", &vat_codes, "")?
        .draft
        .lines)
}

/// Like `check_voucher_vat`, for CSV events.
#[tauri::command]
fn check_csv_events_vat(
    state: State<'_, AppState>,
    events: Vec<CsvCommitEventInput>,
) -> Result<Vec<String>, String> {
    let (_path, store) = open_active(&state)?;
    let vat_codes = store.list_vat_codes().map_err(|e| e.to_string())?;
    let mut rows = Vec::with_capacity(events.len());
    for ev in events {
        let draft = csv_event_voucher(&ev, "", "", &vat_codes, "")?.draft;
        rows.push((ev.row_number, draft, ev.matched_invoice_id));
    }
    store
        .statement_vat_warnings(rows)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn commit_csv_events(
    state: State<'_, AppState>,
    req: CommitCsvEventsRequest,
) -> Result<CommitCsvEventsResponse, String> {
    if req.events.is_empty() {
        return Err("Ei kirjattavia tapahtumia.".into());
    }
    let (mut store, choice) = open_for_statement(&state, req.duplicate_choice.clone())?;
    let mut checked_version = None;
    if let Some(previewed) = &req.camt {
        let xml = read_camt_file(&state, &previewed.request.xml_path)?;
        checked_version = Some(store.data_version().map_err(|e| e.to_string())?);
        check_camt_preview(&store, &xml, previewed)?;
    }
    commit_events_into_store(&mut store, &req, &choice, checked_version)
}

fn commit_events_into_store(
    store: &mut LedgerStore,
    req: &CommitCsvEventsRequest,
    choice: &DuplicateChoice,
    checked_version: Option<i64>,
) -> Result<CommitCsvEventsResponse, String> {
    let series = match &req.series_code {
        Some(series) => series.clone(),
        None => store.default_series("PA").map_err(|e| e.to_string())?,
    };
    let vat_codes = store.list_vat_codes().map_err(|e| e.to_string())?;
    let bank_account = req.bank_account.as_deref().unwrap_or_default().trim();

    let items = req
        .events
        .iter()
        .map(|ev| {
            let fy_id = store
                .fiscal_year_for_entry(ev.entry_date, None)
                .map_err(|e| e.to_string())?;
            csv_event_voucher(ev, &fy_id, &series, &vat_codes, bank_account)
        })
        .collect::<Result<Vec<_>, _>>()?;

    let invoice_rows: Vec<bool> = items
        .iter()
        .map(|i| i.invoice.as_ref().is_some_and(|inv| !inv.is_partial))
        .collect();
    let outcome = store
        .commit_statement_vouchers_if_unchanged(items, choice, checked_version)
        .map_err(|e| {
            statement_error(e, |i| {
                let row = req.events.get(i).map_or(i + 1, |ev| ev.row_number);
                format!("Rivi {row}")
            })
        })?;
    Ok(match outcome {
        StatementOutcome::PossibleDuplicates(found) => CommitCsvEventsResponse {
            possible_duplicates: found,
            duplicates_skipped: 0,
            vouchers_committed: 0,
            invoices_reconciled: 0,
            first_voucher: None,
            last_voucher: None,
        },
        StatementOutcome::DuplicatesGone => return Err(DUPLICATES_GONE.into()),
        StatementOutcome::SkippedWasMatched => return Err(SKIPPED_WAS_MATCHED.into()),
        StatementOutcome::Committed { vouchers, skipped } => {
            // Each fiscal year has its own numbers, so vouchers of two years make no range.
            let years: std::collections::HashSet<&str> =
                vouchers.iter().map(|v| v.fiscal_year_id.as_str()).collect();
            let range = if years.len() == 1 { &vouchers[..] } else { &[] };
            CommitCsvEventsResponse {
                possible_duplicates: Vec::new(),
                duplicates_skipped: skipped.len(),
                vouchers_committed: vouchers.len(),
                invoices_reconciled: count_reconciled(&invoice_rows, &skipped),
                first_voucher: range.first().map(|v| v.display_number()),
                last_voucher: range.last().map(|v| v.display_number()),
            }
        }
    })
}

#[tauri::command]
fn check_integrity(state: State<'_, AppState>) -> Result<IntegrityCheckReport, String> {
    let (_path, store) = open_active(&state)?;
    store.verify_integrity().map_err(|e| e.to_string())
}

/// `ledger_path` is the ledger where the user confirmed the lock.
#[tauri::command]
fn lock_fiscal_year(
    state: State<'_, AppState>,
    ledger_path: String,
    fiscal_year_id: String,
) -> Result<FiscalYear, String> {
    let store = open_confirmed(&state, &ledger_path, "Tilikautta ei lukittu")?;
    store
        .lock_fiscal_year(&fiscal_year_id)
        .map_err(|e| e.to_string())
}

/// `ledger_path` is the ledger where the user confirmed the lock, and `expected_vat_payable` the VAT
/// to pay in the question.
#[tauri::command]
fn lock_vat_period(
    state: State<'_, AppState>,
    ledger_path: String,
    fiscal_year_id: String,
    start_date: NaiveDate,
    end_date: NaiveDate,
    expected_vat_payable: String,
) -> Result<PeriodLock, String> {
    let expected = parse_eur(&expected_vat_payable).map_err(|e| e.to_string())?;
    let store = open_confirmed(&state, &ledger_path, "ALV-kautta ei lukittu")?;
    kirja_reports::lock_vat_period(
        &store,
        &fiscal_year_id,
        start_date,
        end_date,
        Some(expected),
    )
    .map_err(|e| e.to_string())
}

#[derive(Debug, Deserialize)]
struct AccountUpsertRequest {
    code: String,
    name: String,
    account_type: String,
    report_group: Option<String>,
    parent_code: Option<String>,
    default_vat_code: Option<String>,
    is_heading: bool,
    is_active: bool,
}

fn parse_account_upsert_request(req: AccountUpsertRequest) -> Result<Account, String> {
    let account_type = AccountType::parse(&req.account_type)
        .ok_or_else(|| format!("Tuntematon tilityyppi: {}", req.account_type))?;
    let report_group = match req
        .report_group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(rg) => {
            ReportGroup::parse(rg).ok_or_else(|| format!("Tuntematon raporttiryhmä: {rg}"))?
        }
        None => ReportGroup::default_for(account_type),
    };
    Ok(Account {
        code: req.code,
        name: req.name,
        account_type,
        parent_code: req
            .parent_code
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        is_heading: req.is_heading,
        default_vat_code: req
            .default_vat_code
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        report_group,
        is_active: req.is_active,
    })
}

#[tauri::command]
fn create_account(
    state: State<'_, AppState>,
    ledger_path: String,
    req: AccountUpsertRequest,
) -> Result<LedgerSnapshot, String> {
    let store = open_confirmed(&state, &ledger_path, "Tiliä ei lisätty")?;
    let account = parse_account_upsert_request(req)?;
    store.create_account(&account).map_err(|e| e.to_string())?;
    let preferred = current_fy_id(&state);
    build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())
}

#[tauri::command]
fn update_account(
    state: State<'_, AppState>,
    ledger_path: String,
    req: AccountUpsertRequest,
) -> Result<LedgerSnapshot, String> {
    let store = open_confirmed(&state, &ledger_path, "Tiliä ei muutettu")?;
    let account = parse_account_upsert_request(req)?;
    store.update_account(&account).map_err(|e| e.to_string())?;
    let preferred = current_fy_id(&state);
    build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())
}

#[tauri::command]
fn get_account_ledger(
    state: State<'_, AppState>,
    fiscal_year_id: String,
    account_code: String,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<AccountLedgerResponse, String> {
    let (_path, store) = open_active(&state)?;
    build_account_ledger(&store, &fiscal_year_id, &account_code, start_date, end_date)
}

#[tauri::command]
fn preview_report(
    state: State<'_, AppState>,
    fiscal_year_id: String,
    report_type: String,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<ReportPreviewResponse, String> {
    let kind = ReportKind::parse(&report_type)
        .ok_or_else(|| format!("Tuntematon raporttityyppi: {report_type}"))?;
    let (_path, store) = open_active(&state)?;
    let text = generate_report_text(&store, &fiscal_year_id, kind, start_date, end_date)
        .map_err(|e| e.to_string())?;
    let json_str = generate_report_json(&store, &fiscal_year_id, kind, start_date, end_date)
        .map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&json_str).map_err(|e| e.to_string())?;
    Ok(ReportPreviewResponse { kind, text, json })
}

#[tauri::command]
fn export_report_pdf(
    state: State<'_, AppState>,
    fiscal_year_id: String,
    report_type: String,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let kind = ReportKind::parse(&report_type)
        .ok_or_else(|| format!("Tuntematon raporttityyppi: {report_type}"))?;
    let (_path, store) = open_active(&state)?;
    let pdf = generate_report_pdf(&store, &fiscal_year_id, kind, start_date, end_date)
        .map_err(|e| e.to_string())?;
    std::fs::write(&dest, &pdf).map_err(|e| format!("PDF:n tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: pdf.len(),
    })
}

#[tauri::command]
fn export_report_file(
    state: State<'_, AppState>,
    fiscal_year_id: String,
    report_type: String,
    format: String,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let kind = ReportKind::parse(&report_type)
        .ok_or_else(|| format!("Tuntematon raporttityyppi: {report_type}"))?;
    let (_path, store) = open_active(&state)?;
    let bytes: Vec<u8> = match format.to_ascii_lowercase().as_str() {
        "pdf" => generate_report_pdf(&store, &fiscal_year_id, kind, start_date, end_date)
            .map_err(|e| e.to_string())?,
        "json" => generate_report_json(&store, &fiscal_year_id, kind, start_date, end_date)
            .map_err(|e| e.to_string())?
            .into_bytes(),
        "txt" | "text" => generate_report_text(&store, &fiscal_year_id, kind, start_date, end_date)
            .map_err(|e| e.to_string())?
            .into_bytes(),
        "csv" => {
            if kind != ReportKind::Paivakirja {
                return Err("CSV-vienti on tuettu Päiväkirja-tositteille.".into());
            }
            generate_vouchers_csv(&store, &fiscal_year_id, start_date, end_date)
                .map_err(|e| e.to_string())?
                .into_bytes()
        }
        other => return Err(format!("Tuntematon vientimuoto: {other}")),
    };
    std::fs::write(&dest, &bytes).map_err(|e| format!("Tiedoston tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: bytes.len(),
    })
}

/// The dates of an own report. The comparison period is optional.
#[derive(Debug, Deserialize)]
pub struct TemplateReportRequest {
    pub template_id: String,
    pub fiscal_year_id: String,
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub compare_start_date: Option<NaiveDate>,
    pub compare_end_date: Option<NaiveDate>,
}

fn make_template_report(
    store: &LedgerStore,
    req: &TemplateReportRequest,
) -> Result<OwnReport, String> {
    let (_, template) = store
        .get_report_template(&req.template_id)
        .map_err(|e| e.to_string())?;
    let period = OwnReportPeriod {
        fiscal_year_id: &req.fiscal_year_id,
        start: req.start_date,
        end: req.end_date,
        compare_start: req.compare_start_date,
        compare_end: req.compare_end_date,
    };
    build_own_report(store, &template, period).map_err(|e| e.to_string())
}

#[tauri::command]
fn preview_template_report(
    state: State<'_, AppState>,
    req: TemplateReportRequest,
) -> Result<String, String> {
    let (_path, store) = open_active(&state)?;
    make_template_report(&store, &req).map(|report| render_own_report_text(&report))
}

#[tauri::command]
fn export_template_report(
    state: State<'_, AppState>,
    ledger_path: String,
    req: TemplateReportRequest,
    format: String,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let store = open_confirmed(&state, &ledger_path, "Raporttia ei tallennettu")?;
    let report = make_template_report(&store, &req)?;
    let bytes = match format.as_str() {
        "pdf" => render_own_report_pdf(&report).map_err(|e| e.to_string())?,
        "csv" => render_own_report_csv(&report).into_bytes(),
        "txt" => render_own_report_text(&report).into_bytes(),
        "json" => serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
        other => return Err(format!("Tuntematon vientimuoto: {other}")),
    };
    std::fs::write(&dest, &bytes).map_err(|e| format!("Tiedoston tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: bytes.len(),
    })
}

#[tauri::command]
fn get_report_template(
    state: State<'_, AppState>,
    template_id: String,
) -> Result<ReportTemplate, String> {
    let (_path, store) = open_active(&state)?;
    let (_, template) = store
        .get_report_template(&template_id)
        .map_err(|e| e.to_string())?;
    Ok(template.template().clone())
}

/// Saves a new template, or replaces the one with `template_id`.
#[tauri::command]
fn save_report_template(
    state: State<'_, AppState>,
    ledger_path: String,
    template_id: Option<String>,
    template: ReportTemplate,
) -> Result<ReportTemplateInfo, String> {
    let template = template.checked().map_err(|e| e.to_string())?;
    let store = open_confirmed(&state, &ledger_path, "Raporttipohjaa ei tallennettu")?;
    store
        .save_report_template(template_id.as_deref(), &template)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_report_template(
    state: State<'_, AppState>,
    ledger_path: String,
    template_id: String,
) -> Result<(), String> {
    open_confirmed(&state, &ledger_path, "Raporttipohjaa ei poistettu")?
        .delete_report_template(&template_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn import_report_template(
    state: State<'_, AppState>,
    ledger_path: String,
    path: String,
) -> Result<ReportTemplateInfo, String> {
    let source = require_approved_read_path(&state, &path)?;
    let bytes = read_bounded_file(&source, MAX_TEMPLATE_BYTES, "Raporttipohjan")?;
    let template = parse_report_template(&bytes).map_err(|e| e.to_string())?;
    open_confirmed(&state, &ledger_path, "Raporttipohjaa ei tuotu")?
        .save_report_template(None, &template)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn export_report_template(
    state: State<'_, AppState>,
    ledger_path: String,
    template_id: String,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let store = open_confirmed(&state, &ledger_path, "Raporttipohjaa ei tallennettu")?;
    let json = store
        .get_report_template(&template_id)
        .and_then(|(_, template)| report_template_json(&template))
        .map_err(|e| e.to_string())?;
    std::fs::write(&dest, &json).map_err(|e| format!("Tiedoston tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: json.len(),
    })
}

#[tauri::command]
fn export_voucher_pdf(
    state: State<'_, AppState>,
    voucher_id: String,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let (_path, store) = open_active(&state)?;
    let pdf = generate_voucher_pdf(&store, &voucher_id).map_err(|e| e.to_string())?;
    std::fs::write(&dest, &pdf).map_err(|e| format!("Tosite-PDF:n tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: pdf.len(),
    })
}

#[tauri::command]
fn export_vouchers_csv(
    state: State<'_, AppState>,
    fiscal_year_id: String,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let (_path, store) = open_active(&state)?;
    let csv = generate_vouchers_csv(&store, &fiscal_year_id, start_date, end_date)
        .map_err(|e| e.to_string())?;
    let bytes = csv.into_bytes();
    std::fs::write(&dest, &bytes)
        .map_err(|e| format!("CSV-tiedoston tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: bytes.len(),
    })
}

#[tauri::command]
fn export_audit_package_zip(
    state: State<'_, AppState>,
    fiscal_year_id: String,
    output_path: String,
) -> Result<AuditPackageExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let (_path, store) = open_active(&state)?;
    let (zip_bytes, summary) =
        generate_audit_package_zip(&store, &fiscal_year_id).map_err(|e| e.to_string())?;
    std::fs::write(&dest, &zip_bytes)
        .map_err(|e| format!("Tilintarkastuspaketin tallennus epäonnistui: {e}"))?;
    Ok(AuditPackageExportResponse {
        output_path: dest.display().to_string(),
        summary,
    })
}

#[tauri::command]
async fn pick_open_file<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    title: String,
    filter_name: Option<String>,
    extensions: Option<Vec<String>>,
) -> Result<Option<String>, String> {
    let picked_path = tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app.dialog().file().set_title(&title);
        if let (Some(name), Some(exts)) = (filter_name, extensions) {
            if !exts.is_empty() {
                let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
                builder = builder.add_filter(&name, &ext_refs);
            }
        }
        let picked = builder.blocking_pick_file();
        match picked {
            Some(fp) => fp
                .into_path()
                .map(Some)
                .map_err(|e| format!("Tiedostopolun luku epäonnistui: {e}")),
            None => Ok(None),
        }
    })
    .await
    .map_err(|e| format!("Dialogivirhe: {e}"))??;

    if let Some(ref pb) = picked_path {
        approve_read_path(&state, pb);
    }
    Ok(picked_path.map(|p| p.display().to_string()))
}

/// Like [`pick_open_file`], for several files at once. Empty when cancelled.
#[tauri::command]
async fn pick_open_files<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    title: String,
    filter_name: String,
    extensions: Vec<String>,
) -> Result<Vec<String>, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let ext_refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
        app.dialog()
            .file()
            .set_title(&title)
            .add_filter(&filter_name, &ext_refs)
            .blocking_pick_files()
            .unwrap_or_default()
            .into_iter()
            .map(|fp| {
                fp.into_path()
                    .map_err(|e| format!("Tiedostopolun luku epäonnistui: {e}"))
            })
            .collect::<Result<Vec<PathBuf>, String>>()
    })
    .await
    .map_err(|e| format!("Dialogivirhe: {e}"))??;

    for pb in &picked {
        approve_read_path(&state, pb);
    }
    Ok(picked.iter().map(|p| p.display().to_string()).collect())
}

#[tauri::command]
async fn pick_save_file<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    title: String,
    default_name: Option<String>,
    filter_name: Option<String>,
    extensions: Option<Vec<String>>,
) -> Result<Option<String>, String> {
    let exts_for_approve = extensions.clone();
    let picked_path = tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app.dialog().file().set_title(&title);
        if let Some(ref name) = default_name {
            builder = builder.set_file_name(name);
        }
        if let (Some(name), Some(exts)) = (filter_name, extensions) {
            if !exts.is_empty() {
                let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
                builder = builder.add_filter(&name, &ext_refs);
            }
        }
        let picked = builder.blocking_save_file();
        match picked {
            Some(fp) => fp
                .into_path()
                .map(Some)
                .map_err(|e| format!("Tallennuspolun luku epäonnistui: {e}")),
            None => Ok(None),
        }
    })
    .await
    .map_err(|e| format!("Dialogivirhe: {e}"))??;

    if let Some(ref pb) = picked_path {
        approve_write_path(&state, pb, exts_for_approve.as_deref());
    }
    Ok(picked_path.map(|p| p.display().to_string()))
}

#[tauri::command]
async fn pick_directory<R: Runtime>(
    app: AppHandle<R>,
    title: String,
) -> Result<Option<String>, String> {
    let picked_path = tauri::async_runtime::spawn_blocking(move || {
        let picked = app.dialog().file().set_title(&title).blocking_pick_folder();
        match picked {
            Some(fp) => fp
                .into_path()
                .map(Some)
                .map_err(|e| format!("Kansiopolun luku epäonnistui: {e}")),
            None => Ok(None),
        }
    })
    .await
    .map_err(|e| format!("Dialogivirhe: {e}"))??;

    Ok(picked_path.map(|p| p.display().to_string()))
}

#[tauri::command]
async fn ask_confirm<R: Runtime>(
    app: AppHandle<R>,
    title: String,
    message: String,
    confirm_label: String,
) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .message(&message)
            .title(&title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                confirm_label,
                "Peruuta".into(),
            ))
            .blocking_show()
    })
    .await
    .map_err(|e| format!("Dialogivirhe: {e}"))
}

const EMBEDDED_CHANGELOG: &str = include_str!("../../CHANGELOG.md");

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReleaseSectionDto {
    pub heading: String,
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReleaseEntryDto {
    pub version: String,
    pub date: Option<String>,
    pub sections: Vec<ReleaseSectionDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppInfoDto {
    pub version: String,
    pub schema_version: i64,
    pub license: String,
    pub repository: String,
    pub releases: Vec<ReleaseEntryDto>,
}

fn parse_changelog(markdown: &str) -> Vec<ReleaseEntryDto> {
    let mut releases: Vec<ReleaseEntryDto> = Vec::new();
    let mut current_release: Option<ReleaseEntryDto> = None;
    let mut current_section: Option<ReleaseSectionDto> = None;

    let flush_section = |release: &mut Option<ReleaseEntryDto>,
                         section: &mut Option<ReleaseSectionDto>| {
        if let Some(sec) = section.take() {
            if !sec.items.is_empty() {
                if let Some(rel) = release.as_mut() {
                    rel.sections.push(sec);
                }
            }
        }
    };

    let flush_release = |releases: &mut Vec<ReleaseEntryDto>,
                         release: &mut Option<ReleaseEntryDto>,
                         section: &mut Option<ReleaseSectionDto>| {
        flush_section(release, section);
        if let Some(rel) = release.take() {
            if !rel.sections.is_empty() {
                releases.push(rel);
            }
        }
    };

    for raw_line in markdown.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("## ") {
            flush_release(&mut releases, &mut current_release, &mut current_section);
            let rest = rest.trim();
            let (version_raw, date) = match rest.split_once(" - ") {
                Some((v, d)) => {
                    let d = d.trim();
                    (v.trim(), (!d.is_empty()).then(|| d.to_string()))
                }
                None => (rest, None),
            };
            let version = version_raw
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_string();
            if !version.is_empty() {
                current_release = Some(ReleaseEntryDto {
                    version,
                    date,
                    sections: Vec::new(),
                });
            }
        } else if let Some(heading) = line.strip_prefix("### ") {
            if current_release.is_some() {
                flush_section(&mut current_release, &mut current_section);
                let heading = heading.trim().to_string();
                if !heading.is_empty() {
                    current_section = Some(ReleaseSectionDto {
                        heading,
                        items: Vec::new(),
                    });
                }
            }
        } else if let Some(item) = line.strip_prefix("- ") {
            if current_release.is_some() {
                let item = item.trim();
                if !item.is_empty() {
                    if current_section.is_none() {
                        current_section = Some(ReleaseSectionDto {
                            heading: "Muutokset".into(),
                            items: Vec::new(),
                        });
                    }
                    if let Some(sec) = current_section.as_mut() {
                        sec.items.push(item.to_string());
                    }
                }
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            if let Some(sec) = current_section.as_mut() {
                if let Some(last) = sec.items.last_mut() {
                    last.push(' ');
                    last.push_str(line);
                }
            }
        }
    }

    flush_release(&mut releases, &mut current_release, &mut current_section);
    releases
}

#[tauri::command]
fn get_app_info() -> AppInfoDto {
    AppInfoDto {
        version: env!("CARGO_PKG_VERSION").to_string(),
        schema_version: kirja_storage::migrations::LATEST_SCHEMA_VERSION,
        license: env!("CARGO_PKG_LICENSE").to_string(),
        repository: "https://github.com/codemasteroy/kirja".to_string(),
        releases: parse_changelog(EMBEDDED_CHANGELOG),
    }
}

/// Reads the latest released version for the update notice. Sends nothing about the ledger.
#[tauri::command]
async fn check_for_update(
    state: State<'_, AppState>,
) -> Result<update_check::UpdateInfoDto, String> {
    let url = state.update_url.clone();
    tauri::async_runtime::spawn_blocking(move || {
        update_check::check(&url, env!("CARGO_PKG_VERSION"))
    })
    .await
    .map_err(|e| format!("Päivitystarkistus epäonnistui: {e}"))?
}

/// Opens https://kirjanpito.work/lataa in the default browser. Takes no URL from the UI.
#[tauri::command]
fn open_download_page() -> Result<(), String> {
    update_check::open_download_page()
}

/// Opens https://ai.google.dev/gemma/terms in the default browser. Takes no URL from the UI.
#[tauri::command]
fn open_gemma_terms() -> Result<(), String> {
    update_check::open_gemma_terms()
}

#[tauri::command]
fn set_window_theme<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    theme: Option<String>,
) -> Result<(), String> {
    let target = match theme.as_deref() {
        Some("light") => Some(tauri::Theme::Light),
        Some("dark") => Some(tauri::Theme::Dark),
        None | Some("system") | Some("") => None,
        Some(other) => return Err(format!("Tuntematon teema: '{other}'")),
    };
    window
        .set_theme(target)
        .map_err(|e| format!("Ikkunan teeman vaihto epäonnistui: {e}"))
}

#[derive(Debug, Deserialize)]
pub struct InvoiceLineDto {
    pub description: String,
    pub quantity: String,
    pub unit: String,
    pub unit_price_net: String,
    pub vat_code: Option<String>,
    pub vat_rate: String,
    pub account_code: String,
}

#[derive(Debug, Deserialize)]
pub struct SaveInvoiceDraftRequest {
    pub invoice_id: Option<String>,
    /// The draft's `updated_at` when it was opened for editing.
    pub draft_version: Option<DateTime<Utc>>,
    pub fiscal_year_id: String,
    pub invoice_number: Option<i64>,
    pub kind: Option<String>,
    pub language: Option<String>,
    pub credits_invoice_id: Option<String>,
    pub contact_id: Option<String>,
    pub buyer_name: String,
    pub buyer_business_id: Option<String>,
    pub buyer_vat_id: Option<String>,
    pub buyer_address: Option<String>,
    pub buyer_postal_code: Option<String>,
    pub buyer_city: Option<String>,
    pub buyer_country: Option<String>,
    pub buyer_email: Option<String>,
    pub issue_date: NaiveDate,
    pub due_date: NaiveDate,
    pub delivery_date: Option<NaiveDate>,
    pub payment_terms_days: i64,
    pub late_interest_pct: Option<String>,
    pub our_reference: Option<String>,
    pub your_reference: Option<String>,
    pub reference_format: String,
    pub reference_number: Option<String>,
    pub receivable_account_code: String,
    pub notes: Option<String>,
    pub lines: Vec<InvoiceLineDto>,
}

#[derive(Debug, Serialize)]
pub struct SaveInvoiceDraftResponse {
    pub invoice: Invoice,
    pub snapshot: LedgerSnapshot,
}

#[derive(Debug, Serialize)]
pub struct FinalizeInvoiceResponse {
    pub invoice: Invoice,
    pub voucher_number: Option<String>,
    pub staged_voucher_id: Option<String>,
    pub snapshot: LedgerSnapshot,
}

#[derive(Debug, Deserialize)]
pub struct PreviewPaymentCodesRequest {
    pub invoice_number: i64,
    pub reference_format: String,
    pub custom_reference: Option<String>,
    pub total_gross: String,
    pub due_date: Option<NaiveDate>,
    pub kind: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PreviewPaymentCodesResponse {
    pub reference_number: String,
    pub formatted_reference: String,
    pub virtual_barcode: Option<String>,
    pub barcode_svg: Option<String>,
    pub epc_qr_payload: Option<String>,
    pub epc_qr_svg: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CountryDto {
    pub code: &'static str,
    pub name: &'static str,
    pub is_eu: bool,
}

/// Countries for the customer and invoice forms, with their Finnish names.
#[tauri::command]
fn list_countries() -> Vec<CountryDto> {
    kirja_core::COUNTRIES
        .iter()
        .map(|c| CountryDto {
            code: c.code,
            name: c.name_fi,
            is_eu: c.is_eu(),
        })
        .collect()
}

#[tauri::command]
fn update_organization_billing(
    state: State<'_, AppState>,
    ledger_path: String,
    update: OrganizationBillingUpdate,
) -> Result<LedgerSnapshot, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Laskutustietoja ei tallennettu")?;
    store
        .update_organization(&update)
        .map_err(|e| e.to_string())?;
    let preferred = current_fy_id(&state);
    build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())
}

#[tauri::command]
fn save_contact(
    state: State<'_, AppState>,
    ledger_path: String,
    id: Option<String>,
    input: ContactInput,
) -> Result<LedgerSnapshot, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Asiakasta ei tallennettu")?;
    match id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(existing_id) => {
            store
                .update_contact(existing_id, &input)
                .map_err(|e| e.to_string())?;
        }
        None => {
            store.create_contact(&input).map_err(|e| e.to_string())?;
        }
    }
    let preferred = current_fy_id(&state);
    build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())
}

/// `ledger_path` is the ledger where the user confirmed the deletion.
#[tauri::command]
fn delete_contact(
    state: State<'_, AppState>,
    ledger_path: String,
    contact_id: String,
) -> Result<(), String> {
    let mut store = open_confirmed(&state, &ledger_path, "Asiakasta ei poistettu")?;
    store.delete_contact(&contact_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn save_invoice_draft(
    state: State<'_, AppState>,
    ledger_path: String,
    req: SaveInvoiceDraftRequest,
) -> Result<SaveInvoiceDraftResponse, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Laskuluonnosta ei tallennettu")?;
    let kind = match req.kind.as_deref() {
        Some(raw) => {
            InvoiceKind::parse(raw).ok_or_else(|| format!("Tuntematon laskutyyppi: {raw}"))?
        }
        None => InvoiceKind::Invoice,
    };
    let language = match req.language.as_deref() {
        Some(raw) => {
            InvoiceLanguage::parse(raw).ok_or_else(|| format!("Tuntematon laskun kieli: {raw}"))?
        }
        None => InvoiceLanguage::Fi,
    };
    let reference_format = ReferenceFormat::parse(&req.reference_format)
        .ok_or_else(|| format!("Tuntematon viitemuoto: {}", req.reference_format))?;

    let mut lines = Vec::with_capacity(req.lines.len());
    for (idx, l) in req.lines.into_iter().enumerate() {
        let qty = Decimal::from_str(&l.quantity.trim().replace(',', "."))
            .map_err(|_| format!("Rivin {} määrä '{}' on virheellinen.", idx + 1, l.quantity))?;
        let unit_price_net = parse_eur(&l.unit_price_net).map_err(|_| {
            format!(
                "Rivin {} à-hinta '{}' on virheellinen.",
                idx + 1,
                l.unit_price_net
            )
        })?;
        let vat_rate = Decimal::from_str(&l.vat_rate.trim().replace(',', "."))
            .map_err(|_| format!("Rivin {} ALV-% '{}' on virheellinen.", idx + 1, l.vat_rate))?;
        lines.push(InvoiceLineInput {
            description: l.description,
            quantity: qty,
            unit: l.unit,
            unit_price_net,
            vat_code: l.vat_code.filter(|s| !s.trim().is_empty()),
            vat_rate,
            account_code: l.account_code,
        });
    }

    // The list also has drafts of other years, so the year comes from the date and not from the
    // view: an invoice dated outside its year could not be booked.
    let fiscal_year_id = store
        .fiscal_year_on(req.issue_date, &req.fiscal_year_id)
        .map_err(|e| e.to_string())?;
    let input = InvoiceInput {
        fiscal_year_id,
        invoice_number: req.invoice_number,
        kind,
        language,
        credits_invoice_id: req.credits_invoice_id,
        contact_id: req.contact_id,
        buyer_name: req.buyer_name,
        buyer_business_id: req.buyer_business_id,
        buyer_vat_id: req.buyer_vat_id,
        buyer_address: req.buyer_address,
        buyer_postal_code: req.buyer_postal_code,
        buyer_city: req.buyer_city,
        buyer_country: req.buyer_country,
        buyer_email: req.buyer_email,
        issue_date: req.issue_date,
        due_date: req.due_date,
        delivery_date: req.delivery_date,
        payment_terms_days: req.payment_terms_days,
        late_interest_pct: req.late_interest_pct,
        our_reference: req.our_reference,
        your_reference: req.your_reference,
        reference_format,
        reference_number: req.reference_number,
        receivable_account_code: req.receivable_account_code,
        notes: req.notes,
        lines,
    };

    let invoice = match req
        .invoice_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => store
            .update_invoice_if_unchanged(id, &input, req.draft_version)
            .map_err(|e| match e {
                StorageError::InvoiceDraftChanged(n) => format!(
                    "Laskuluonnosta #{n} on muutettu muualla sen jälkeen, kun avasit sen. Mitään ei tallennettu. Avaa luonnos uudelleen, niin näet muutokset."
                ),
                e => e.to_string(),
            })?,
        None => store.create_invoice(&input).map_err(|e| e.to_string())?,
    };
    let preferred = current_fy_id(&state);
    let snapshot = build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())?;
    Ok(SaveInvoiceDraftResponse { invoice, snapshot })
}

/// `ledger_path` is the ledger where the user confirmed the deletion.
#[tauri::command]
fn delete_invoice_draft(
    state: State<'_, AppState>,
    ledger_path: String,
    invoice_id: String,
    draft_version: DateTime<Utc>,
) -> Result<(), String> {
    let mut store = open_confirmed(&state, &ledger_path, "Laskuluonnosta ei poistettu")?;
    store
        .delete_invoice_if_unchanged(&invoice_id, Some(draft_version))
        .map_err(|e| match e {
            StorageError::InvoiceDraftChanged(n) => format!(
                "Laskuluonnosta #{n} on muutettu muualla, eikä sitä poistettu. Tarkista se ennen poistamista."
            ),
            e => e.to_string(),
        })
}

/// `invoice` is the draft as the user saw it. It is only compared with the one in the ledger.
/// `by_delivery_date` is the user's choice to date the sales voucher by the delivery date.
#[tauri::command]
fn finalize_invoice_cmd(
    state: State<'_, AppState>,
    ledger_path: String,
    invoice: Invoice,
    booking_mode: String,
    by_delivery_date: bool,
) -> Result<FinalizeInvoiceResponse, String> {
    let mode = InvoiceBookingMode::parse(&booking_mode)
        .ok_or_else(|| format!("Tuntematon kirjaustapa: {booking_mode}"))?;
    let mut store = open_confirmed(&state, &ledger_path, "Laskua ei viimeistelty")?;
    let (fin, _pdf) =
        finalize_seen_invoice_with_pdf(&mut store, &invoice, mode, by_delivery_date).map_err(|e| match e {
            ReportError::Storage(StorageError::InvoiceDraftChanged(n)) => format!(
                "Laskuluonnos #{n} on muuttunut, eikä sitä viimeistelty. Sulje ikkuna, tarkista luonnos ja viimeistele se uudelleen."
            ),
            e => e.to_string(),
        })?;
    let preferred = current_fy_id(&state);
    let snapshot = build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())?;
    Ok(FinalizeInvoiceResponse {
        invoice: fin.invoice,
        voucher_number: fin.voucher.map(|v| v.display_number()),
        staged_voucher_id: fin.staged_voucher.map(|s| s.id),
        snapshot,
    })
}

#[derive(Debug, Serialize)]
pub struct RecordPaymentResponse {
    pub invoice: Invoice,
    pub payment_voucher_number: Option<String>,
    pub snapshot: LedgerSnapshot,
}

#[tauri::command]
fn mark_invoice_paid_cmd(
    state: State<'_, AppState>,
    ledger_path: String,
    invoice_id: String,
    paid_at: NaiveDate,
) -> Result<LedgerSnapshot, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Laskua ei merkitty maksetuksi")?;
    store
        .mark_invoice_paid(&invoice_id, paid_at)
        .map_err(|e| e.to_string())?;
    let preferred = current_fy_id(&state);
    build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())
}

/// `expected_open` is the open amount that the user was shown.
#[tauri::command]
fn record_invoice_payment_cmd(
    state: State<'_, AppState>,
    ledger_path: String,
    invoice_id: String,
    paid_at: NaiveDate,
    bank_account: Option<String>,
    create_voucher: bool,
    expected_open: String,
) -> Result<RecordPaymentResponse, String> {
    let expected_open = parse_eur(&expected_open).map_err(|e| e.to_string())?;
    let mut store = open_confirmed(&state, &ledger_path, "Maksua ei kirjattu")?;
    let settled = store
        .record_invoice_payment(
            &invoice_id,
            paid_at,
            bank_account.as_deref(),
            create_voucher,
            Some(expected_open),
        )
        .map_err(|e| e.to_string())?;
    let preferred = current_fy_id(&state);
    let snapshot = build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())?;
    Ok(RecordPaymentResponse {
        invoice: settled.invoice,
        payment_voucher_number: settled.payment_voucher.map(|v| v.display_number()),
        snapshot,
    })
}

#[tauri::command]
fn create_credit_note_cmd(
    state: State<'_, AppState>,
    ledger_path: String,
    invoice_id: String,
    issue_date: NaiveDate,
    notes: Option<String>,
) -> Result<SaveInvoiceDraftResponse, String> {
    let mut store = open_confirmed(&state, &ledger_path, "Hyvityslaskua ei luotu")?;
    let invoice = store
        .create_credit_note_draft(&invoice_id, issue_date, notes)
        .map_err(|e| e.to_string())?;
    let preferred = current_fy_id(&state);
    let snapshot = build_snapshot(Path::new(&ledger_path), &store, preferred.as_deref())?;
    Ok(SaveInvoiceDraftResponse { invoice, snapshot })
}

#[tauri::command]
fn export_invoice_pdf_cmd(
    state: State<'_, AppState>,
    invoice_id: String,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let (_path, store) = open_active(&state)?;
    let pdf = generate_invoice_pdf(&store, &invoice_id).map_err(|e| e.to_string())?;
    std::fs::write(&dest, &pdf).map_err(|e| format!("PDF-tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: pdf.len(),
    })
}

/// Fails with what the user must add before the invoice can be exported, so that the app can say
/// it before asking for a file name.
#[tauri::command]
fn check_invoice_finvoice_cmd(
    state: State<'_, AppState>,
    invoice_id: String,
) -> Result<(), String> {
    let (_path, store) = open_active(&state)?;
    generate_invoice_finvoice_xml(&store, &invoice_id)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn export_invoice_finvoice_cmd(
    state: State<'_, AppState>,
    invoice_id: String,
    output_path: String,
) -> Result<PdfExportResponse, String> {
    let dest = require_approved_write_path(&state, &output_path)?;
    let (_path, store) = open_active(&state)?;
    let xml = generate_invoice_finvoice_xml(&store, &invoice_id).map_err(|e| e.to_string())?;
    std::fs::write(&dest, xml.as_bytes())
        .map_err(|e| format!("Finvoice XML -tallennus epäonnistui: {e}"))?;
    Ok(PdfExportResponse {
        output_path: dest.display().to_string(),
        byte_size: xml.len(),
    })
}

#[tauri::command]
fn preview_invoice_payment_codes(
    state: State<'_, AppState>,
    req: PreviewPaymentCodesRequest,
) -> Result<PreviewPaymentCodesResponse, String> {
    let (_path, store) = open_active(&state)?;
    let org = store.organization().map_err(|e| e.to_string())?;
    let fmt = ReferenceFormat::parse(&req.reference_format).unwrap_or(ReferenceFormat::Finnish);
    let reference_number = match req
        .custom_reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => normalize_reference(custom, fmt).map_err(|e| e.to_string())?,
        None => {
            generate_invoice_reference(req.invoice_number.max(1), fmt).map_err(|e| e.to_string())?
        }
    };
    let formatted_reference = format_reference_display(&reference_number);

    let is_credit = req
        .kind
        .as_deref()
        .and_then(InvoiceKind::parse)
        .unwrap_or(InvoiceKind::Invoice)
        == InvoiceKind::CreditNote;

    if is_credit {
        return Ok(PreviewPaymentCodesResponse {
            reference_number,
            formatted_reference,
            virtual_barcode: None,
            barcode_svg: None,
            epc_qr_payload: None,
            epc_qr_svg: None,
            warning: Some("Hyvityslaskulle ei muodosteta maksuviivakoodia tai QR-koodia.".into()),
        });
    }

    let gross = parse_eur(&req.total_gross).unwrap_or(Decimal::ZERO);
    let Some(ref iban) = org.iban else {
        return Ok(PreviewPaymentCodesResponse {
            reference_number,
            formatted_reference,
            virtual_barcode: None,
            barcode_svg: None,
            epc_qr_payload: None,
            epc_qr_svg: None,
            warning: Some(
                "Lisää yrityksen IBAN-tilinumero laskutustiedoista virtuaaliviivakoodia ja EPC SEPA QR -koodia varten."
                    .into(),
            ),
        });
    };

    if gross <= Decimal::ZERO {
        return Ok(PreviewPaymentCodesResponse {
            reference_number,
            formatted_reference,
            virtual_barcode: None,
            barcode_svg: None,
            epc_qr_payload: None,
            epc_qr_svg: None,
            warning: None,
        });
    }

    let epc_qr_payload = build_epc_sepa_qr_payload(
        &org.name,
        iban,
        org.bic.as_deref(),
        gross,
        Some(&reference_number),
        None,
    )
    .ok();
    let epc_qr_svg = epc_qr_payload
        .as_deref()
        .and_then(|p| encode_qr_matrix(p.as_bytes()).ok())
        .map(|qr| qr.to_svg(2));

    match build_virtual_barcode(iban, gross, &reference_number, req.due_date) {
        Ok(vbc) => {
            let svg = encode_code128c(&vbc).ok().map(|b| b.to_svg(56));
            Ok(PreviewPaymentCodesResponse {
                reference_number,
                formatted_reference,
                virtual_barcode: Some(vbc),
                barcode_svg: svg,
                epc_qr_payload,
                epc_qr_svg,
                warning: None,
            })
        }
        Err(e) => Ok(PreviewPaymentCodesResponse {
            reference_number,
            formatted_reference,
            virtual_barcode: None,
            barcode_svg: None,
            epc_qr_payload,
            epc_qr_svg,
            warning: Some(e.to_string()),
        }),
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            active_path: Mutex::new(None),
            active_fy_id: Mutex::new(None),
            approved_read_paths: Mutex::new(HashSet::new()),
            approved_write_paths: Mutex::new(HashSet::new()),
            pending_open_requests: Mutex::new(VecDeque::new()),
            update_url: update_check::UPDATE_URL.to_string(),
            local_model: Arc::default(),
        }
    }
}

/// Every command the UI can `invoke`. Shared by `run` and the IPC tests, which drive it
/// through Tauri's mock runtime.
fn command_handler<R: Runtime>() -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        pick_open_file,
        pick_open_files,
        pick_save_file,
        pick_directory,
        ask_confirm,
        get_app_info,
        list_countries,
        check_for_update,
        open_download_page,
        open_gemma_terms,
        local_model::get_model_status,
        local_model::choose_model,
        local_model::download_model,
        local_model::cancel_model_download,
        local_model::delete_model,
        local_model::suggest_purchase_account,
        local_model::suggest_receipt_lines,
        set_window_theme,
        create_ledger,
        open_ledger,
        take_pending_open_request,
        get_ledger_snapshot,
        select_fiscal_year,
        start_new_fiscal_year,
        check_voucher_vat,
        entry_line_vat,
        post_entry_line_vat,
        check_csv_events_vat,
        commit_voucher,
        save_staged_voucher,
        travel_claim_accounts,
        calculate_travel_claim,
        save_travel_claim,
        commit_staged_voucher,
        commit_all_staged_vouchers,
        draft_opening_difference,
        delete_staged_voucher,
        attach_staged_receipt_file,
        import_captures,
        delete_staged_receipt,
        get_staged_receipt_preview,
        get_mcp_config,
        suggest_reversal_date,
        reverse_voucher,
        attach_receipt_file,
        list_voucher_receipts,
        get_receipt_preview,
        export_receipt_file,
        preview_tlk_file,
        commit_tlk_review,
        import_tlk_file,
        preview_camt_statement,
        inspect_csv_statement,
        preview_csv_statement,
        get_csv_event_lines,
        commit_csv_events,
        check_integrity,
        lock_fiscal_year,
        lock_vat_period,
        create_account,
        update_account,
        get_account_ledger,
        preview_report,
        export_report_pdf,
        export_report_file,
        preview_template_report,
        export_template_report,
        get_report_template,
        save_report_template,
        delete_report_template,
        import_report_template,
        export_report_template,
        export_voucher_pdf,
        export_vouchers_csv,
        export_audit_package_zip,
        update_organization_billing,
        save_contact,
        delete_contact,
        save_invoice_draft,
        delete_invoice_draft,
        finalize_invoice_cmd,
        mark_invoice_paid_cmd,
        record_invoice_payment_cmd,
        create_credit_note_cmd,
        export_invoice_pdf_cmd,
        check_invoice_finvoice_cmd,
        export_invoice_finvoice_cmd,
        preview_invoice_payment_codes,
    ]
}

pub fn run() {
    let builder = tauri::Builder::default();
    // Hand files opened on Windows/Linux while kirja is already running to this instance.
    // Never on macOS, see Cargo.toml.
    #[cfg(not(target_os = "macos"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
        let cwd_path = PathBuf::from(&cwd);
        let paths = argv
            .into_iter()
            .skip(1)
            .map(|arg| arg_to_path_in(arg.into(), Some(&cwd_path)));
        if !queue_os_open(app, paths) {
            focus_main_window(app);
        }
    }));
    builder
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .invoke_handler(command_handler())
        .setup(|app| {
            // Windows and Linux pass a double-clicked file as an argument to a new process.
            let args = std::env::args_os().skip(1).map(arg_to_path);
            queue_os_open(app.handle(), args);
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("kirja-receipt", |ctx, request, responder| {
            if ctx.webview_label() != "main" {
                responder.respond(receipt_protocol_error_response(
                    tauri::http::StatusCode::FORBIDDEN,
                    "Forbidden",
                ));
                return;
            }
            let active_path = ctx
                .app_handle()
                .state::<AppState>()
                .active_path
                .lock()
                .ok()
                .and_then(|guard| guard.clone());
            let method = request.method().clone();
            let raw_path = request.uri().path().to_string();
            tauri::async_runtime::spawn_blocking(move || {
                let response =
                    build_receipt_protocol_response(&method, &raw_path, active_path.as_deref());
                responder.respond(response);
            });
        })
        .build(tauri::generate_context!())
        .expect("error while running kirja desktop application")
        .run(|_app, _event| {
            // macOS sends double-clicked files to the running app as an event instead.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = _event {
                queue_os_open(_app, urls.iter().filter_map(|u| u.to_file_path().ok()));
            }
        });
}

#[cfg(test)]
mod ipc_tests;

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use chrono::NaiveDate;
    use kirja_core::{
        ReceiptMimeType, Side, StagedVoucherInput, StagedVoucherStatus, TemplateKind, VoucherDraft,
        VoucherLineDraft,
    };
    use kirja_storage::{InitLedgerParams, LedgerStore};
    use rust_decimal::Decimal;
    use tempfile::tempdir;

    use super::{
        arg_to_path, arg_to_path_in, build_account_ledger, build_receipt_protocol_response,
        collect_os_open_paths, commit_events_into_store, commit_staged_vouchers_in_store,
        compute_account_summaries, parse_receipt_protocol_path, preview_camt,
        reverse_voucher_in_store, sanitize_disposition_filename, CamtPreviewRequest,
        DuplicateAction, DuplicateChoice, OsOpenRequest, ReceiptProtocolTarget, SeenDraft,
    };

    fn make_test_store() -> (LedgerStore, String) {
        let store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Testi Oy".to_string(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Tilikausi 2026".to_string(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        })
        .expect("in-memory ledger");
        let mut store = store;
        // Tests exercise multi-series (tositelaji) behaviour; new ledgers default to a single series.
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                single_series_code: Some(String::new()),
                ..Default::default()
            })
            .unwrap();
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
        (store, fy_id)
    }

    fn stage_sample(store: &mut LedgerStore, fy_id: &str, desc: &str, balanced: bool) -> String {
        let credit_amt = if balanced {
            Decimal::new(1000, 2)
        } else {
            Decimal::new(500, 2)
        };
        let input = StagedVoucherInput {
            fiscal_year_id: fy_id.to_string(),
            series_code: "PA".to_string(),
            entry_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
            description: desc.to_string(),
            reference: None,
            corrects_voucher_id: None,
            source: Some("test".to_string()),
            notes: None,
            lines: vec![
                VoucherLineDraft {
                    account_code: "8790".to_string(),
                    side: Side::Debit,
                    amount: Decimal::new(1000, 2),
                    vat_code: None,
                    vat_rate: None,
                    vat_amount: None,
                    description: None,
                },
                VoucherLineDraft {
                    account_code: "1910".to_string(),
                    side: Side::Credit,
                    amount: credit_amt,
                    vat_code: None,
                    vat_rate: None,
                    vat_amount: None,
                    description: None,
                },
            ],
        };
        store.create_staged_voucher(input).unwrap().id
    }

    const CAMT_SAMPLE: &str = r#"<?xml version="1.0"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Acct><Id><IBAN>FI2112345600000785</IBAN></Id></Acct>
<Ntry><Amt Ccy="EUR">29.90</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-02-07</Dt></BookgDt></Ntry></Stmt></BkToCstmrStmt></Document>"#;

    /// Corrections and CAMT.053 imports must follow the ledger's series mode: new ledgers use a
    /// single `MU` series and reject the multi-series defaults `KO` and `PA`.
    #[test]
    fn reversal_and_camt_import_follow_ledger_series_mode() {
        for (single_series, expected_camt, expected_reversal) in
            [("MU", "MU-0001", "MU-0002"), ("", "PA-0001", "KO-0001")]
        {
            let (mut store, fy_id) = make_test_store();
            store
                .update_organization(&kirja_core::OrganizationBillingUpdate {
                    single_series_code: Some(single_series.to_string()),
                    ..Default::default()
                })
                .unwrap();

            let request = CamtPreviewRequest {
                xml_path: String::new(),
                bank_account: "1910".into(),
                default_contra: "2990".into(),
                rules: Vec::new(),
            };
            let preview = preview_camt(&store, CAMT_SAMPLE, &request).unwrap();
            let request = serde_json::from_value(serde_json::json!({
                "bank_account": "1910", "events": preview.preview.events,
                "duplicate_choice": { "ledger_path": "", "action": "ask", "seen": [] }
            }))
            .unwrap();
            let choice = DuplicateChoice {
                action: DuplicateAction::Ask,
                seen: Vec::new(),
                left_out: Vec::new(),
            };
            let summary = commit_events_into_store(&mut store, &request, &choice, None)
                .expect("CAMT.053 import");
            assert_eq!(summary.vouchers_committed, 1);
            let imported = store.list_vouchers(&fy_id, None, None).unwrap().remove(0);
            assert_eq!(imported.display_number(), expected_camt);

            let reversal = reverse_voucher_in_store(
                &mut store,
                &imported.id,
                NaiveDate::from_ymd_opt(2026, 2, 8).unwrap(),
                None,
            )
            .expect("correcting voucher");
            assert_eq!(reversal.display_number(), expected_reversal);
            assert_eq!(
                reversal.corrects_voucher_id.as_deref(),
                Some(imported.id.as_str())
            );
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn os_open_accepts_only_existing_ledger_and_capture_files() {
        let dir = tempdir().unwrap();
        let ledger = dir.path().join("Yritys Ä 2026.KIRJA");
        let ledger2 = dir.path().join("toinen.kirja");
        let capture1 = dir.path().join("kuitti-1.kuitti");
        let capture2 = dir.path().join("Kuitti 2.KUITTI");
        let other_db = dir.path().join("muu.sqlite");
        let folder = dir.path().join("kansio.kirja");
        let kuitti_folder = dir.path().join("kansio.kuitti");
        std::fs::write(&ledger, b"x").unwrap();
        std::fs::write(&ledger2, b"x").unwrap();
        std::fs::write(&capture1, b"x").unwrap();
        std::fs::write(&capture2, b"x").unwrap();
        std::fs::write(&other_db, b"x").unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(&kuitti_folder).unwrap();
        let missing_ledger = dir.path().join("puuttuu.kirja");
        let missing_capture = dir.path().join("puuttuu.kuitti");

        assert_eq!(
            collect_os_open_paths([
                "--flag".into(),
                other_db.clone(),
                folder.clone(),
                kuitti_folder.clone(),
                missing_ledger.clone(),
                missing_capture.clone(),
                capture1.clone(),
                ledger.clone(),
                ledger2.clone(),
                capture1.clone(),
                capture2.clone(),
            ]),
            OsOpenRequest {
                ledger: Some(kirja_mcp::canonical_plain_path(&ledger)),
                captures: vec![
                    kirja_mcp::canonical_plain_path(&capture1),
                    kirja_mcp::canonical_plain_path(&capture2),
                ],
            }
        );
        assert_eq!(
            collect_os_open_paths([
                "mcp".into(),
                other_db,
                folder,
                kuitti_folder,
                missing_ledger,
                missing_capture,
            ]),
            OsOpenRequest::default()
        );

        #[cfg(unix)]
        {
            let link_ledger = dir.path().join("linkki.kirja");
            let link_capture = dir.path().join("linkki.kuitti");
            std::os::unix::fs::symlink(dir.path().join("muu.sqlite"), &link_ledger).unwrap();
            std::os::unix::fs::symlink(dir.path().join("muu.sqlite"), &link_capture).unwrap();
            assert_eq!(
                collect_os_open_paths([link_ledger, link_capture]),
                OsOpenRequest::default()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn os_open_arguments_may_be_file_uris_or_relative_to_cwd() {
        let dir = tempdir().unwrap();
        let ledger = dir.path().join("Yritys Ä.kirja");
        std::fs::write(&ledger, b"x").unwrap();
        let uri = tauri::Url::from_file_path(&ledger).unwrap().to_string();
        assert!(uri.contains("%20"));

        assert_eq!(arg_to_path(uri.clone().into()), ledger);
        assert_eq!(arg_to_path(ledger.clone().into_os_string()), ledger);
        assert_eq!(
            arg_to_path("--flag".into()),
            std::path::PathBuf::from("--flag")
        );
        assert_eq!(
            arg_to_path_in("Yritys Ä.kirja".into(), Some(dir.path())),
            ledger
        );
        assert_eq!(arg_to_path_in(uri.into(), Some(dir.path())), ledger);
    }

    #[test]
    fn parses_receipt_protocol_paths_encoded_and_raw() {
        assert_eq!(
            parse_receipt_protocol_path("/committed%2Fr-1234"),
            Ok(ReceiptProtocolTarget::Committed("r-1234".to_string()))
        );
        assert_eq!(
            parse_receipt_protocol_path("/staged/sr-5678"),
            Ok(ReceiptProtocolTarget::Staged("sr-5678".to_string()))
        );
        assert!(parse_receipt_protocol_path("/committed/").is_err());
        assert!(parse_receipt_protocol_path("/unknown/r-1234").is_err());
        assert!(parse_receipt_protocol_path("/committed%ZZr-1").is_err());
        assert!(parse_receipt_protocol_path("/committed%2Fbad%00id").is_err());
    }

    #[test]
    fn sanitizes_content_disposition_filenames() {
        assert_eq!(
            sanitize_disposition_filename("sN3C9M-invoice-2026-524.pdf"),
            "sN3C9M-invoice-2026-524.pdf"
        );
        assert_eq!(
            sanitize_disposition_filename("Sähkö\"lasku\r\n2026.pdf"),
            "S_hk__lasku__2026.pdf"
        );
        assert_eq!(sanitize_disposition_filename("..."), "receipt");
    }

    #[test]
    fn receipt_protocol_serves_committed_and_staged_receipts_and_rejects_invalid_requests() {
        let dir = tempdir().expect("tempdir");
        let ledger_path = dir.path().join("preview.kirja");
        let mut store = LedgerStore::create(
            &ledger_path,
            InitLedgerParams {
                org_name: "Testi Oy".to_string(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "Tilikausi 2026".to_string(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .expect("create ledger");
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                single_series_code: Some(String::new()),
                ..Default::default()
            })
            .unwrap();
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();

        let pdf_bytes = b"%PDF-1.4\n%test\n%%EOF\n";
        let voucher = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "OS".to_string(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                description: "Ostolasku".to_string(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft {
                        account_code: "4000".to_string(),
                        side: Side::Debit,
                        amount: Decimal::new(1000, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                    VoucherLineDraft {
                        account_code: "1910".to_string(),
                        side: Side::Credit,
                        amount: Decimal::new(1000, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                ],
            })
            .expect("commit voucher");
        let committed_meta = store
            .store_and_attach_receipt(
                &voucher.id,
                "Sähkölasku.pdf",
                ReceiptMimeType::Pdf,
                pdf_bytes,
            )
            .expect("attach committed receipt");

        let staged_id = stage_sample(&mut store, &fy_id, "Luonnos", true);
        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
        let staged_meta = store
            .attach_staged_receipt(&staged_id, "kuitti.png", ReceiptMimeType::Png, png_bytes)
            .expect("attach staged receipt");

        // Committed PDF via percent-encoded path (matches Tauri convertFileSrc)
        let resp = build_receipt_protocol_response(
            &tauri::http::Method::GET,
            &format!("/committed%2F{}", committed_meta.id),
            Some(&ledger_path),
        );
        assert_eq!(resp.status(), tauri::http::StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(tauri::http::header::CONTENT_TYPE)
                .unwrap(),
            "application/pdf"
        );
        assert_eq!(
            resp.headers()
                .get(tauri::http::header::CONTENT_DISPOSITION)
                .unwrap(),
            "inline; filename=\"S_hk_lasku.pdf\""
        );
        assert_eq!(
            resp.headers().get("X-Content-Type-Options").unwrap(),
            "nosniff"
        );
        assert_eq!(resp.body().as_slice(), pdf_bytes);

        // HEAD returns headers + Content-Length with empty body
        let head_resp = build_receipt_protocol_response(
            &tauri::http::Method::HEAD,
            &format!("/committed/{}", committed_meta.id),
            Some(&ledger_path),
        );
        assert_eq!(head_resp.status(), tauri::http::StatusCode::OK);
        assert_eq!(
            head_resp
                .headers()
                .get(tauri::http::header::CONTENT_LENGTH)
                .unwrap(),
            &pdf_bytes.len().to_string()
        );
        assert!(head_resp.body().is_empty());

        // Staged PNG
        let staged_resp = build_receipt_protocol_response(
            &tauri::http::Method::GET,
            &format!("/staged%2F{}", staged_meta.id),
            Some(&ledger_path),
        );
        assert_eq!(staged_resp.status(), tauri::http::StatusCode::OK);
        assert_eq!(
            staged_resp
                .headers()
                .get(tauri::http::header::CONTENT_TYPE)
                .unwrap(),
            "image/png"
        );
        assert_eq!(staged_resp.body().as_slice(), png_bytes);

        // Error cases
        assert_eq!(
            build_receipt_protocol_response(
                &tauri::http::Method::POST,
                &format!("/committed/{}", committed_meta.id),
                Some(&ledger_path),
            )
            .status(),
            tauri::http::StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            build_receipt_protocol_response(
                &tauri::http::Method::GET,
                "/committed/nonexistent",
                Some(&ledger_path),
            )
            .status(),
            tauri::http::StatusCode::NOT_FOUND
        );
        assert_eq!(
            build_receipt_protocol_response(&tauri::http::Method::GET, "/committed/any", None,)
                .status(),
            tauri::http::StatusCode::NOT_FOUND
        );
        assert_eq!(
            build_receipt_protocol_response(
                &tauri::http::Method::GET,
                "/invalid",
                Some(&ledger_path),
            )
            .status(),
            tauri::http::StatusCode::BAD_REQUEST
        );
    }

    fn seen(store: &LedgerStore, ids: &[&str]) -> Vec<SeenDraft> {
        ids.iter()
            .map(|id| SeenDraft {
                id: id.to_string(),
                updated_at: store.get_staged_voucher(id).unwrap().updated_at,
            })
            .collect()
    }

    #[test]
    fn commit_staged_vouchers_respects_visible_id_filter_and_leaves_unseen_drafts_pending() {
        let (mut store, fy_id) = make_test_store();
        let visible_valid = stage_sample(&mut store, &fy_id, "Visible valid", true);
        let visible_invalid = stage_sample(&mut store, &fy_id, "Visible invalid", false);
        let unseen_new = stage_sample(&mut store, &fy_id, "Arrived after UI render", true);

        let approved = seen(&store, &[&visible_valid, &visible_invalid]);
        let result = commit_staged_vouchers_in_store(&mut store, &fy_id, &approved).unwrap();

        assert_eq!(result.committed.len(), 1);
        assert_eq!(result.committed[0].description, "Visible valid");
        assert_eq!(result.refused.len(), 1);
        assert_eq!(result.refused[0].description, "Visible invalid");
        assert!(!result.refused[0].error.is_empty());

        let still_pending = store
            .list_staged_vouchers(Some(&fy_id), Some(StagedVoucherStatus::Pending))
            .unwrap();
        let pending_ids: HashSet<String> = still_pending.into_iter().map(|d| d.id).collect();
        assert!(pending_ids.contains(&visible_invalid));
        assert!(pending_ids.contains(&unseen_new));
        assert!(!pending_ids.contains(&visible_valid));
    }

    #[test]
    fn a_draft_changed_after_the_user_saw_it_is_not_booked() {
        let (mut store, fy_id) = make_test_store();
        let changed = stage_sample(&mut store, &fy_id, "Changed", true);
        let same = stage_sample(&mut store, &fy_id, "Same", true);
        let approved = seen(&store, &[&changed, &same]);
        let d = store.get_staged_voucher(&changed).unwrap();
        let lines = d.to_voucher_draft().lines;
        store
            .update_staged_voucher(
                &changed,
                StagedVoucherInput {
                    fiscal_year_id: d.fiscal_year_id,
                    series_code: d.series_code,
                    entry_date: d.entry_date,
                    description: "Someone else's text".into(),
                    reference: None,
                    corrects_voucher_id: None,
                    source: None,
                    notes: None,
                    lines,
                },
            )
            .unwrap();
        let result = commit_staged_vouchers_in_store(&mut store, &fy_id, &approved).unwrap();
        assert_eq!(result.committed.len(), 1);
        assert_eq!(result.committed[0].description, "Same");
        assert!(result.refused[0].error.contains("muutettu muualla"));
    }

    #[test]
    fn account_summaries_and_ledger_compute_exact_decimal_balances_and_date_ranges() {
        let (mut store, fy_id) = make_test_store();

        // Jan 10: Sales invoice paid to bank (1910 +125.50 debit, 3000 +100.00 credit, 2939 +25.50 credit)
        let v1 = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MY".to_string(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(),
                description: "Konsultointi tammikuu".to_string(),
                reference: Some("1001".to_string()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft {
                        account_code: "1910".to_string(),
                        side: Side::Debit,
                        amount: Decimal::new(12550, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                    VoucherLineDraft {
                        account_code: "3000".to_string(),
                        side: Side::Credit,
                        amount: Decimal::new(10000, 2),
                        vat_code: Some("ALV255".to_string()),
                        vat_rate: Some(Decimal::new(255, 1)),
                        vat_amount: Some(Decimal::new(2550, 2)),
                        description: Some("Myynti 25,5 %".to_string()),
                    },
                    VoucherLineDraft {
                        account_code: "2939".to_string(),
                        side: Side::Credit,
                        amount: Decimal::new(2550, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                ],
            })
            .unwrap();

        // Feb 05: Expense paid from bank (8790 +40.00 debit, 1910 -40.00 credit)
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "PA".to_string(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 5).unwrap(),
                description: "Pankkipalvelumaksu".to_string(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft {
                        account_code: "8790".to_string(),
                        side: Side::Debit,
                        amount: Decimal::new(4000, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                    VoucherLineDraft {
                        account_code: "1910".to_string(),
                        side: Side::Credit,
                        amount: Decimal::new(4000, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                ],
            })
            .unwrap();

        // Mar 12: Another bank deposit (1910 +15.25 debit, 3000 +15.25 credit)
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MY".to_string(),
                entry_date: NaiveDate::from_ymd_opt(2026, 3, 12).unwrap(),
                description: "Pienmyynti maaliskuu".to_string(),
                reference: None,
                corrects_voucher_id: Some(v1.id.clone()),
                lines: vec![
                    VoucherLineDraft {
                        account_code: "1910".to_string(),
                        side: Side::Debit,
                        amount: Decimal::new(1525, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                    VoucherLineDraft {
                        account_code: "3000".to_string(),
                        side: Side::Credit,
                        amount: Decimal::new(1525, 2),
                        vat_code: None,
                        vat_rate: None,
                        vat_amount: None,
                        description: None,
                    },
                ],
            })
            .unwrap();

        // Verify per-account summaries
        let accounts = store.list_accounts().unwrap();
        let vouchers = store.list_vouchers(&fy_id, None, None).unwrap();
        let summaries = compute_account_summaries(&accounts, &vouchers).unwrap();

        let bank = summaries.get("1910").expect("bank summary");
        assert_eq!(bank.entry_count, 3);
        assert_eq!(bank.total_debit, "140.75");
        assert_eq!(bank.total_credit, "40.00");
        assert_eq!(bank.balance, "100.75");

        // Credit-normal revenue account should have positive balance when credited
        let sales = summaries.get("3000").expect("sales summary");
        assert_eq!(sales.entry_count, 2);
        assert_eq!(sales.total_debit, "0.00");
        assert_eq!(sales.total_credit, "115.25");
        assert_eq!(sales.balance, "115.25");

        // Verify full-year ledger for 1910
        let full = build_account_ledger(&store, &fy_id, "1910", None, None).unwrap();
        assert_eq!(full.opening_balance, "0.00");
        assert_eq!(full.total_debit, "140.75");
        assert_eq!(full.total_credit, "40.00");
        assert_eq!(full.closing_balance, "100.75");
        assert_eq!(full.entries.len(), 3);
        assert_eq!(full.entries[0].running_balance, "125.50");
        assert_eq!(full.entries[1].running_balance, "85.50");
        assert_eq!(full.entries[2].running_balance, "100.75");
        assert!(full.entries[2].is_correction);

        // Verify sub-period date range carries forward prior fiscal-year opening balance
        let feb_only = build_account_ledger(
            &store,
            &fy_id,
            "1910",
            NaiveDate::from_ymd_opt(2026, 2, 1),
            NaiveDate::from_ymd_opt(2026, 2, 28),
        )
        .unwrap();
        assert_eq!(feb_only.opening_balance, "125.50");
        assert_eq!(feb_only.total_debit, "0.00");
        assert_eq!(feb_only.total_credit, "40.00");
        assert_eq!(feb_only.closing_balance, "85.50");
        assert_eq!(feb_only.entries.len(), 1);
        assert_eq!(feb_only.entries[0].running_balance, "85.50");

        // Verify heading account, unknown account, and wrong date ranges are rejected
        assert!(build_account_ledger(&store, &fy_id, "1000", None, None).is_err());
        assert!(build_account_ledger(&store, &fy_id, "9999", None, None).is_err());
        assert!(build_account_ledger(
            &store,
            &fy_id,
            "1910",
            NaiveDate::from_ymd_opt(2026, 5, 1),
            NaiveDate::from_ymd_opt(2026, 4, 1),
        )
        .is_err());
        let next_year = NaiveDate::from_ymd_opt(2027, 1, 1);
        assert!(build_account_ledger(&store, &fy_id, "1910", None, next_year).is_err());
    }

    #[test]
    fn parses_embedded_changelog_and_app_info() {
        let info = super::get_app_info();
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert!(info.schema_version >= 3);
        assert!(
            info.releases.len() >= 7,
            "expected historical releases in CHANGELOG.md"
        );
        assert!(
            info.releases.iter().any(|r| r.version == info.version),
            "CHANGELOG.md should contain an entry for current package version {}",
            info.version
        );
        for rel in &info.releases {
            assert!(!rel.sections.is_empty());
            for sec in &rel.sections {
                assert!(!sec.items.is_empty());
            }
        }
    }
}
