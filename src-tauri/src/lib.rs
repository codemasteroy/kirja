use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::NaiveDate;
use kirja_core::{
    parse_eur, Account, FiscalYear, IntegrityCheckReport, Organization, PeriodLock, PeriodStatus,
    ReceiptMeta, ReceiptMimeType, StagedReceiptMeta, StagedVoucher, StagedVoucherInput,
    StagedVoucherStatus, TemplateKind, ValidationContext, VatCode, Voucher, VoucherDraft,
    VoucherSeries, MAX_RECEIPT_BYTES,
};
use kirja_import::{
    inspect_csv_bytes, parse_camt053, parse_csv_amount, parse_csv_statement_bytes,
    parse_delimiter_spec, parse_tlk_bytes, CamtDirection, CamtMappingRule, CamtStatement,
    CsvColumnMapping, CsvImportDefaults, CsvInspection, CsvSkippedRow, CsvStagingEvent,
};
use kirja_reports::{
    build_alv_laskelma, generate_audit_package_zip, generate_report_json, generate_report_pdf,
    generate_report_text, generate_voucher_pdf, generate_vouchers_csv, AuditPackageSummary,
    ReportKind,
};
use kirja_storage::{InitLedgerParams, LedgerStore, OpenNewFiscalYearParams};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const MAX_IMPORT_BYTES: usize = 25 * 1024 * 1024;

pub struct AppState {
    pub active_path: Mutex<Option<PathBuf>>,
    pub active_fy_id: Mutex<Option<String>>,
    /// Paths explicitly selected by the user via native open-file dialogs (`pick_open_file`).
    pub approved_read_paths: Mutex<HashSet<PathBuf>>,
    /// Paths explicitly selected by the user via native save-file dialogs (`pick_save_file`).
    pub approved_write_paths: Mutex<HashSet<PathBuf>>,
}

fn normalize_dialog_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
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

fn require_approved_read_path(state: &State<'_, AppState>, raw: &str) -> Result<PathBuf, String> {
    let pb = PathBuf::from(raw);
    let norm = normalize_dialog_path(&pb);
    let guard = state
        .approved_read_paths
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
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
        .map_err(|_| "state lock poisoned".to_string())?;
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
}

#[derive(Debug, Serialize)]
pub struct LedgerSnapshot {
    pub file_path: String,
    pub active_fiscal_year_id: Option<String>,
    pub organization: Organization,
    pub fiscal_years: Vec<FiscalYear>,
    pub accounts: Vec<Account>,
    pub vat_codes: Vec<VatCode>,
    pub voucher_series: Vec<VoucherSeries>,
    pub vouchers: Vec<Voucher>,
    pub voucher_receipts: BTreeMap<String, Vec<ReceiptMeta>>,
    pub staged_vouchers: Vec<StagedVoucherSnapshotItem>,
    pub staged_voucher_receipts: BTreeMap<String, Vec<StagedReceiptMeta>>,
    pub vat_periods: Vec<PeriodLock>,
}

#[derive(Debug, Deserialize)]
pub struct StartFiscalYearRequest {
    pub name: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub carry_forward_from_fy_id: Option<String>,
    pub retained_earnings_account: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StartFiscalYearResponse {
    pub snapshot: LedgerSnapshot,
    pub opening_voucher: Option<Voucher>,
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
    pub accounts_imported: usize,
    pub vouchers_committed: usize,
}

#[derive(Debug, Serialize)]
pub struct CamtPreviewSummary {
    pub statement: CamtStatement,
    pub vouchers_committed: usize,
}

#[derive(Debug, Deserialize)]
pub struct CsvPreviewRequest {
    pub csv_path: String,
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
    pub events: Vec<CsvStagingEvent>,
    pub skipped_rows: Vec<CsvSkippedRow>,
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
}

#[derive(Debug, Deserialize)]
pub struct CommitCsvEventsRequest {
    pub fiscal_year_id: String,
    pub series_code: String,
    pub events: Vec<CsvCommitEventInput>,
}

#[derive(Debug, Serialize)]
pub struct CommitCsvEventsResponse {
    pub vouchers_committed: usize,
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
    pub data_base64: String,
}

#[derive(Debug, Serialize)]
pub struct StagedReceiptPreviewResponse {
    pub meta: StagedReceiptMeta,
    pub data_base64: String,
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
        .map_err(|_| "state lock poisoned".to_string())?;
    let Some(ref path) = *guard else {
        return Err(
            "Ei avointa .kirja-tiedostoa. Luo uusi tai avaa olemassa oleva kirjanpito.".into(),
        );
    };
    let store = LedgerStore::open(path).map_err(|e| e.to_string())?;
    Ok((path.clone(), store))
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
        let staged_items: Vec<StagedVoucherSnapshotItem> = pending_drafts
            .into_iter()
            .map(|draft| {
                let total_debit = format!("{:.2}", draft.total_debit());
                let total_credit = format!("{:.2}", draft.total_credit());
                let is_balanced = draft.is_balanced();
                let validation_error = store
                    .validate_voucher_draft(&draft.to_voucher_draft())
                    .err()
                    .map(|e| e.to_string());
                StagedVoucherSnapshotItem {
                    draft,
                    total_debit,
                    total_credit,
                    is_balanced,
                    validation_error,
                }
            })
            .collect();
        (
            Some(fy.id.clone()),
            store
                .list_vouchers(&fy.id, None, None)
                .map_err(|e| e.to_string())?,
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

    Ok(LedgerSnapshot {
        file_path: path.display().to_string(),
        active_fiscal_year_id,
        organization,
        fiscal_years,
        accounts,
        vat_codes,
        voucher_series,
        vouchers,
        voucher_receipts,
        staged_vouchers,
        staged_voucher_receipts,
        vat_periods,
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
    {
        let mut guard = state
            .active_path
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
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
    {
        let mut guard = state
            .active_path
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        *guard = Some(pb.clone());
    }
    let snap = build_snapshot(&pb, &store, None)?;
    set_current_fy_id(&state, snap.active_fiscal_year_id.clone());
    Ok(snap)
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
    fiscal_year_id: String,
) -> Result<LedgerSnapshot, String> {
    let (path, store) = open_active(&state)?;
    store
        .get_fiscal_year(&fiscal_year_id)
        .map_err(|e| e.to_string())?;
    set_current_fy_id(&state, Some(fiscal_year_id.clone()));
    build_snapshot(&path, &store, Some(&fiscal_year_id))
}

#[tauri::command]
fn start_new_fiscal_year(
    state: State<'_, AppState>,
    req: StartFiscalYearRequest,
) -> Result<StartFiscalYearResponse, String> {
    let (path, mut store) = open_active(&state)?;
    let opened = store
        .open_new_fiscal_year(OpenNewFiscalYearParams {
            name: req.name,
            start_date: req.start_date,
            end_date: req.end_date,
            carry_forward_from_fy_id: req.carry_forward_from_fy_id,
            retained_earnings_account: req.retained_earnings_account,
        })
        .map_err(|e| e.to_string())?;

    let new_id = opened.fiscal_year.id.clone();
    set_current_fy_id(&state, Some(new_id.clone()));
    let snapshot = build_snapshot(&path, &store, Some(&new_id))?;
    Ok(StartFiscalYearResponse {
        snapshot,
        opening_voucher: opened.opening_voucher,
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

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[tauri::command]
fn commit_voucher(
    state: State<'_, AppState>,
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

    let (_path, mut store) = open_active(&state)?;
    let (voucher, _metas) = store
        .commit_voucher_with_receipts(draft, &prepared_receipts)
        .map_err(|e| e.to_string())?;
    Ok(voucher)
}

#[tauri::command]
fn save_staged_voucher(
    state: State<'_, AppState>,
    draft_id: Option<String>,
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

    let (_path, mut store) = open_active(&state)?;
    let saved = match draft_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => store
            .update_staged_voucher(id, input)
            .map_err(|e| e.to_string())?,
        None => store
            .create_staged_voucher(input)
            .map_err(|e| e.to_string())?,
    };

    for (filename, mime, bytes) in prepared_receipts {
        store
            .attach_staged_receipt(&saved.id, &filename, mime, &bytes)
            .map_err(|e| e.to_string())?;
    }
    Ok(saved)
}

#[tauri::command]
fn commit_staged_voucher(
    state: State<'_, AppState>,
    staged_voucher_id: String,
) -> Result<Voucher, String> {
    let (_path, mut store) = open_active(&state)?;
    store
        .commit_staged_voucher(&staged_voucher_id)
        .map_err(|e| e.to_string())
}

fn commit_staged_vouchers_in_store(
    store: &mut LedgerStore,
    target_fy_id: &str,
    only_ids: Option<&HashSet<String>>,
) -> Result<Vec<Voucher>, String> {
    let pending = store
        .list_staged_vouchers(Some(target_fy_id), Some(StagedVoucherStatus::Pending))
        .map_err(|e| e.to_string())?;

    let mut committed = Vec::new();
    for draft in pending {
        if let Some(allowed) = only_ids {
            if !allowed.contains(&draft.id) {
                continue;
            }
        }
        if store
            .validate_voucher_draft(&draft.to_voucher_draft())
            .is_ok()
        {
            let v = store
                .commit_staged_voucher(&draft.id)
                .map_err(|e| e.to_string())?;
            committed.push(v);
        }
    }
    Ok(committed)
}

#[tauri::command]
fn commit_all_staged_vouchers(
    state: State<'_, AppState>,
    staged_voucher_ids: Option<Vec<String>>,
) -> Result<Vec<Voucher>, String> {
    let (_path, mut store) = open_active(&state)?;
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

    let allowed_ids = staged_voucher_ids.map(|ids| ids.into_iter().collect::<HashSet<_>>());
    commit_staged_vouchers_in_store(&mut store, &target_fy_id, allowed_ids.as_ref())
}

#[tauri::command]
fn delete_staged_voucher(
    state: State<'_, AppState>,
    staged_voucher_id: String,
) -> Result<(), String> {
    let (_path, mut store) = open_active(&state)?;
    store
        .delete_staged_voucher(&staged_voucher_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn attach_staged_receipt_file(
    state: State<'_, AppState>,
    staged_voucher_id: String,
    file_path: String,
) -> Result<StagedReceiptMeta, String> {
    let (_path, mut store) = open_active(&state)?;
    let (filename, mime, bytes) = read_receipt_input(&state, &file_path)?;
    store
        .attach_staged_receipt(&staged_voucher_id, &filename, mime, &bytes)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_staged_receipt(
    state: State<'_, AppState>,
    staged_receipt_id: String,
) -> Result<(), String> {
    let (_path, mut store) = open_active(&state)?;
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
    Ok(StagedReceiptPreviewResponse {
        data_base64: encode_base64(&receipt.content),
        meta: receipt.meta,
    })
}

#[tauri::command]
fn get_mcp_config(
    state: State<'_, AppState>,
    read_only: bool,
    allow_direct_commit: bool,
    use_desktop_binary: bool,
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
    let cfg = kirja_mcp::build_client_config_json(
        &command,
        &abs_path,
        read_only,
        allow_direct_commit,
        &[],
    );
    serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())
}

#[tauri::command]
fn reverse_voucher(
    state: State<'_, AppState>,
    voucher_id: String,
    reversal_date: NaiveDate,
    custom_description: Option<String>,
) -> Result<Voucher, String> {
    let (_path, mut store) = open_active(&state)?;
    store
        .reverse_voucher(&voucher_id, reversal_date, Some("KO"), custom_description)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn attach_receipt_file(
    state: State<'_, AppState>,
    voucher_id: String,
    file_path: String,
) -> Result<ReceiptMeta, String> {
    let (_path, mut store) = open_active(&state)?;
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
    Ok(ReceiptPreviewResponse {
        data_base64: encode_base64(&receipt.content),
        meta: receipt.meta,
    })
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
fn import_tlk_file(
    state: State<'_, AppState>,
    tlk_path: String,
    target_kirja_path: Option<String>,
) -> Result<ImportTlkSummary, String> {
    let tlk_pb = require_approved_read_path(&state, &tlk_path)?;
    let bytes = read_bounded_file(&tlk_pb, MAX_IMPORT_BYTES, "TLK-tiedoston")?;
    let tlk = parse_tlk_bytes(&bytes).map_err(|e| e.to_string())?;

    let (target_pb, mut store) = if let Some(target) = target_kirja_path {
        let pb = require_approved_write_path(&state, &target)?;
        let store = if pb.exists() {
            LedgerStore::open(&pb).map_err(|e| e.to_string())?
        } else {
            LedgerStore::create(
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
            .map_err(|e| e.to_string())?
        };
        approve_read_path(&state, &pb);
        {
            let mut guard = state
                .active_path
                .lock()
                .map_err(|_| "state lock poisoned".to_string())?;
            *guard = Some(pb.clone());
        }
        (pb, store)
    } else {
        open_active(&state)?
    };

    let accounts = tlk.to_kirja_accounts();
    for acc in &accounts {
        store.upsert_account(acc).map_err(|e| e.to_string())?;
    }

    let fy = store
        .list_fiscal_years()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|f| f.start_date <= tlk.start_date && f.end_date >= tlk.end_date)
        .map(Ok)
        .unwrap_or_else(|| store.create_fiscal_year(&tlk.title, tlk.start_date, tlk.end_date))
        .map_err(|e| e.to_string())?;

    let drafts = tlk.to_voucher_drafts(&fy.id, "MU");
    let mut committed = 0usize;
    for d in drafts {
        store.commit_voucher(d).map_err(|e| e.to_string())?;
        committed += 1;
    }

    Ok(ImportTlkSummary {
        target_path: target_pb.display().to_string(),
        title: tlk.title,
        accounts_imported: accounts.len(),
        vouchers_committed: committed,
    })
}

#[tauri::command]
fn import_camt_file(
    state: State<'_, AppState>,
    xml_path: String,
    fiscal_year_id: String,
    bank_account: String,
    default_contra: String,
    rules: Vec<CamtMappingRule>,
    commit: bool,
) -> Result<CamtPreviewSummary, String> {
    let (_path, mut store) = open_active(&state)?;
    let xml_pb = require_approved_read_path(&state, &xml_path)?;
    let raw = read_bounded_file(&xml_pb, MAX_IMPORT_BYTES, "CAMT.053-tiedoston")?;
    let xml = String::from_utf8(raw)
        .map_err(|e| format!("CAMT.053-tiedosto ei ole kelvollista UTF-8:aa: {e}"))?;
    let stmt = parse_camt053(&xml).map_err(|e| e.to_string())?;

    let mut vouchers_committed = 0usize;
    if commit {
        let drafts = stmt.to_voucher_drafts(
            &fiscal_year_id,
            "PA",
            &bank_account,
            &default_contra,
            &rules,
        );
        for d in drafts {
            store.commit_voucher(d).map_err(|e| e.to_string())?;
            vouchers_committed += 1;
        }
    }

    Ok(CamtPreviewSummary {
        statement: stmt,
        vouchers_committed,
    })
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
    };
    let stmt = parse_csv_statement_bytes(&bytes, &req.mapping).map_err(|e| e.to_string())?;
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
    Ok(CsvPreviewResponse {
        encoding: stmt.encoding,
        delimiter: stmt.delimiter,
        events,
        skipped_rows: stmt.skipped_rows,
    })
}

#[tauri::command]
fn commit_csv_events(
    state: State<'_, AppState>,
    req: CommitCsvEventsRequest,
) -> Result<CommitCsvEventsResponse, String> {
    if req.events.is_empty() {
        return Err("Ei kirjattavia tapahtumia.".into());
    }
    let (_path, mut store) = open_active(&state)?;
    let vat_codes = store.list_vat_codes().map_err(|e| e.to_string())?;

    let mut drafts = Vec::with_capacity(req.events.len());
    for ev in &req.events {
        let gross_amount = parse_csv_amount(&ev.gross_amount).map_err(|_| {
            format!(
                "Rivi {}: virheellinen summa '{}'",
                ev.row_number, ev.gross_amount
            )
        })?;
        let vat_rate = if ev.vat_rate.trim().is_empty() {
            rust_decimal::Decimal::ZERO
        } else {
            parse_eur(&ev.vat_rate).map_err(|_| {
                format!(
                    "Rivi {}: virheellinen ALV-% '{}'",
                    ev.row_number, ev.vat_rate
                )
            })?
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
        };
        let draft = staging
            .to_voucher_draft(&req.fiscal_year_id, &req.series_code, &vat_codes)
            .map_err(|e| e.to_string())?;
        drafts.push((ev.row_number, draft));
    }

    // Validate every voucher before committing any so no partial batch is written
    let fy = store
        .get_fiscal_year(&req.fiscal_year_id)
        .map_err(|e| e.to_string())?;
    let accounts: std::collections::HashMap<_, _> = store
        .list_accounts()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|a| (a.code.clone(), a))
        .collect();
    let vat_map: std::collections::HashMap<_, _> =
        vat_codes.into_iter().map(|v| (v.code.clone(), v)).collect();
    let vat_periods = store
        .list_vat_periods(&req.fiscal_year_id)
        .map_err(|e| e.to_string())?;
    let ctx = ValidationContext {
        fiscal_year: &fy,
        accounts: &accounts,
        vat_codes: &vat_map,
        vat_periods: &vat_periods,
    };

    for (row_no, draft) in &drafts {
        draft
            .clone()
            .validate(&ctx)
            .map_err(|e| format!("Rivi {row_no}: {e}"))?;
    }

    let mut first_voucher = None;
    let mut last_voucher = None;
    let mut committed = 0usize;
    for (_row_no, draft) in drafts {
        let v = store.commit_voucher(draft).map_err(|e| e.to_string())?;
        let num = v.display_number();
        if first_voucher.is_none() {
            first_voucher = Some(num.clone());
        }
        last_voucher = Some(num);
        committed += 1;
    }

    Ok(CommitCsvEventsResponse {
        vouchers_committed: committed,
        first_voucher,
        last_voucher,
    })
}

#[tauri::command]
fn check_integrity(state: State<'_, AppState>) -> Result<IntegrityCheckReport, String> {
    let (_path, store) = open_active(&state)?;
    store.verify_integrity().map_err(|e| e.to_string())
}

#[tauri::command]
fn lock_fiscal_year(
    state: State<'_, AppState>,
    fiscal_year_id: String,
) -> Result<FiscalYear, String> {
    let (_path, store) = open_active(&state)?;
    store
        .lock_fiscal_year(&fiscal_year_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn lock_vat_period(
    state: State<'_, AppState>,
    fiscal_year_id: String,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> Result<PeriodLock, String> {
    let (_path, store) = open_active(&state)?;
    let alv = build_alv_laskelma(&store, &fiscal_year_id, Some(start_date), Some(end_date))
        .map_err(|e| e.to_string())?;
    store
        .lock_vat_period(
            &fiscal_year_id,
            start_date,
            end_date,
            Some(alv.net_vat_payable),
        )
        .map_err(|e| e.to_string())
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
async fn pick_open_file(
    app: AppHandle,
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

#[tauri::command]
async fn pick_save_file(
    app: AppHandle,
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
async fn ask_confirm(app: AppHandle, title: String, message: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .message(&message)
            .title(&title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Lukitse pysyvästi".into(),
                "Peruuta".into(),
            ))
            .blocking_show()
    })
    .await
    .map_err(|e| format!("Dialogivirhe: {e}"))
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            active_path: Mutex::new(None),
            active_fy_id: Mutex::new(None),
            approved_read_paths: Mutex::new(HashSet::new()),
            approved_write_paths: Mutex::new(HashSet::new()),
        })
        .invoke_handler(tauri::generate_handler![
            pick_open_file,
            pick_save_file,
            ask_confirm,
            create_ledger,
            open_ledger,
            get_ledger_snapshot,
            select_fiscal_year,
            start_new_fiscal_year,
            commit_voucher,
            save_staged_voucher,
            commit_staged_voucher,
            commit_all_staged_vouchers,
            delete_staged_voucher,
            attach_staged_receipt_file,
            delete_staged_receipt,
            get_staged_receipt_preview,
            get_mcp_config,
            reverse_voucher,
            attach_receipt_file,
            list_voucher_receipts,
            get_receipt_preview,
            export_receipt_file,
            import_tlk_file,
            import_camt_file,
            inspect_csv_statement,
            preview_csv_statement,
            commit_csv_events,
            check_integrity,
            lock_fiscal_year,
            lock_vat_period,
            preview_report,
            export_report_pdf,
            export_report_file,
            export_voucher_pdf,
            export_vouchers_csv,
            export_audit_package_zip,
        ])
        .run(tauri::generate_context!())
        .expect("error while running kirja desktop application");
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use chrono::NaiveDate;
    use kirja_core::{
        Side, StagedVoucherInput, StagedVoucherStatus, TemplateKind, VoucherLineDraft,
    };
    use kirja_storage::{InitLedgerParams, LedgerStore};
    use rust_decimal::Decimal;

    use super::{commit_staged_vouchers_in_store, encode_base64};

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

    #[test]
    fn encodes_rfc4648_base64_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn commit_staged_vouchers_respects_visible_id_filter_and_leaves_unseen_drafts_pending() {
        let (mut store, fy_id) = make_test_store();
        let visible_valid = stage_sample(&mut store, &fy_id, "Visible valid", true);
        let visible_invalid = stage_sample(&mut store, &fy_id, "Visible invalid", false);
        let unseen_new = stage_sample(&mut store, &fy_id, "Arrived after UI render", true);

        let allowed: HashSet<String> = [visible_valid.clone(), visible_invalid.clone()]
            .into_iter()
            .collect();
        let committed =
            commit_staged_vouchers_in_store(&mut store, &fy_id, Some(&allowed)).unwrap();

        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].description, "Visible valid");

        let still_pending = store
            .list_staged_vouchers(Some(&fy_id), Some(StagedVoucherStatus::Pending))
            .unwrap();
        let pending_ids: HashSet<String> = still_pending.into_iter().map(|d| d.id).collect();
        assert!(pending_ids.contains(&visible_invalid));
        assert!(pending_ids.contains(&unseen_new));
        assert!(!pending_ids.contains(&visible_valid));
    }

    #[test]
    fn commit_staged_vouchers_without_filter_commits_all_valid_pending() {
        let (mut store, fy_id) = make_test_store();
        stage_sample(&mut store, &fy_id, "Draft 1", true);
        stage_sample(&mut store, &fy_id, "Draft 2", true);
        stage_sample(&mut store, &fy_id, "Draft invalid", false);

        let committed = commit_staged_vouchers_in_store(&mut store, &fy_id, None).unwrap();
        assert_eq!(committed.len(), 2);

        let remaining = store
            .list_staged_vouchers(Some(&fy_id), Some(StagedVoucherStatus::Pending))
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].description, "Draft invalid");
    }
}
