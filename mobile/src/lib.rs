//! Phone app that photographs receipts and shares them to kirja as `.kuitti` packages.
//!
//! It knows nothing about accounts or ledgers and never uses the network: packages leave the
//! phone only through the system share sheet.

mod reading;
mod store;

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, FixedOffset, Utc};
use reading::Reading;
use store::{Details, DraftReceipt, Packages, Store};
use tauri::{AppHandle, Manager, Runtime, State};
use uuid::Uuid;

struct AppState(Mutex<Store>);

impl AppState {
    fn store(&self) -> MutexGuard<'_, Store> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

// `async` keeps the commands off the main thread, which draws the UI.

#[tauri::command(async)]
fn draft_receipts(state: State<AppState>) -> Result<Vec<DraftReceipt>, String> {
    state.store().draft_receipts()
}

#[tauri::command(async)]
fn draft_details(state: State<AppState>) -> Result<Details, String> {
    state.store().draft_details()
}

#[tauri::command(async)]
fn save_draft_details(state: State<AppState>, details: Details) -> Result<(), String> {
    state.store().save_draft_details(&details)
}

/// `content` is Base64: Android passes command arguments as JSON, where raw bytes would become
/// an array of numbers.
#[tauri::command(async)]
fn add_draft_receipt(
    state: State<AppState>,
    filename: String,
    content: String,
) -> Result<Vec<DraftReceipt>, String> {
    let content = STANDARD
        .decode(content)
        .map_err(|_| "Tiedoston lukeminen ei onnistunut.".to_string())?;
    let store = state.store();
    store.add_draft_receipt(&filename, content)?;
    store.draft_receipts()
}

#[tauri::command(async)]
fn draft_receipt_content(state: State<AppState>, id: u64) -> Result<String, String> {
    Ok(STANDARD.encode(state.store().draft_receipt_content(id)?))
}

#[tauri::command(async)]
fn remove_draft_receipt<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    id: u64,
) -> Result<Vec<DraftReceipt>, String> {
    let store = state.store();
    store.remove_draft_receipt(id)?;
    remove_camera_files(&app);
    store.draft_receipts()
}

/// Suggest the total and the date of a photographed receipt.
#[tauri::command(async)]
fn read_draft_receipt<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    id: u64,
    utc_offset_minutes: i32,
) -> Result<Reading, String> {
    let today = local_time(utc_offset_minutes)?.date_naive();
    let path = state.store().draft_file(id)?;
    let pieces = tauri_plugin_kirja_share::read_text(&app, &path)?;
    Ok(reading::read(&pieces, today))
}

/// The page gives the UTC offset, since it knows the phone's time zone on every platform.
fn local_time(utc_offset_minutes: i32) -> Result<DateTime<FixedOffset>, String> {
    let offset = utc_offset_minutes
        .checked_mul(60)
        .and_then(FixedOffset::east_opt)
        .ok_or("Puhelimen aikavyöhyke ei kelpaa.")?;
    Ok(Utc::now().with_timezone(&offset))
}

#[tauri::command(async)]
fn save_package<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    details: Details,
    utc_offset_minutes: i32,
) -> Result<Uuid, String> {
    let now = local_time(utc_offset_minutes)?;
    let id = state.store().save_package(&details, now)?;
    remove_camera_files(&app);
    Ok(id)
}

#[tauri::command(async)]
fn packages(state: State<AppState>) -> Result<Packages, String> {
    state.store().packages()
}

/// `false` if the user closed the share sheet without choosing anything.
#[tauri::command(async)]
fn share_packages<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    ids: Vec<Uuid>,
) -> Result<bool, String> {
    let files = state.store().export_packages(&ids, &share_dir(&app)?)?;
    let completed = tauri_plugin_kirja_share::share_files(&app, &files)
        .map_err(|e| format!("Jakaminen ei onnistunut: {e}"))?;
    if completed {
        state.store().mark_shared(&ids)?;
    }
    Ok(completed)
}

#[tauri::command(async)]
fn delete_package(state: State<AppState>, id: Uuid) -> Result<(), String> {
    state.store().delete_package(id)
}

fn share_dir<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let cache = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    Ok(cache.join("share"))
}

/// On Android the camera leaves each full-size photo, with its location, in the app's own
/// pictures directory. The receipts are stored separately, so these can go.
fn remove_camera_files<R: Runtime>(app: &AppHandle<R>) {
    if !cfg!(target_os = "android") {
        return;
    }
    let Ok(entries) = app.path().picture_dir().and_then(|d| Ok(fs::read_dir(d)?)) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with("JPEG_") && name.ends_with(".jpg") {
            let _ = fs::remove_file(path);
        }
    }
}

fn builder<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.invoke_handler(tauri::generate_handler![
        draft_receipts,
        draft_details,
        save_draft_details,
        add_draft_receipt,
        draft_receipt_content,
        remove_draft_receipt,
        read_draft_receipt,
        save_package,
        packages,
        share_packages,
        delete_package,
    ])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    builder(tauri::Builder::default())
        .plugin(tauri_plugin_kirja_share::init())
        .setup(|app| {
            let store = Store::open(&app.path().app_data_dir()?)?;
            app.manage(AppState(Mutex::new(store)));
            remove_camera_files(app.handle());
            if let Ok(dir) = share_dir(app.handle()) {
                store::remove_old_exports(&dir);
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the kirja phone app");
}

#[cfg(test)]
mod ipc_tests;
