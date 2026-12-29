//! Phone app that photographs receipts, records the facts of work trips and shares them to kirja as
//! `.kuitti` packages.
//!
//! It knows nothing about accounts, ledgers or travel allowances and never uses the network: packages leave the
//! phone only through the system share sheet.

mod camera;
mod reading;
mod store;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use kirja_core::{TravelClaimInput, MAX_RECEIPT_BYTES};
use reading::Reading;
use serde::Serialize;
use store::{Details, DraftReceipt, Packages, Store};
use tauri::{AppHandle, Manager, Runtime, State};
use uuid::Uuid;

const MAX_RECEIPT_BASE64_BYTES: usize = MAX_RECEIPT_BYTES.div_ceil(3) * 4 + 4;

#[derive(Serialize)]
struct PendingCameraPhotos {
    capturing: bool,
    ids: Vec<String>,
}

#[derive(Serialize)]
struct AttachedPhoto {
    /// `None` if the photo was already attached.
    added: Option<u64>,
    receipts: Vec<DraftReceipt>,
}

struct AppState {
    store: Mutex<Store>,
    sharing: AtomicBool,
    capturing: AtomicBool,
}

impl AppState {
    fn new(store: Store) -> Self {
        Self {
            store: Mutex::new(store),
            sharing: AtomicBool::new(false),
            capturing: AtomicBool::new(false),
        }
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct InFlightGuard<'a>(&'a AtomicBool);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

// `async` keeps the commands off the main thread, which draws the UI.

#[tauri::command(async)]
fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// On Android, camera capture runs natively through the share plugin so URI grants, EXIF
/// orientation, and Activity/process recreation on OEMs like Samsung never lose the photo.
#[tauri::command(async)]
fn native_camera() -> bool {
    cfg!(target_os = "android")
}

/// Launch the native Android camera app. Returns `true` if a photo was captured and
/// waits to be attached, and `false` if the user cancelled.
#[tauri::command(async)]
fn take_photo<R: Runtime>(app: AppHandle<R>, state: State<AppState>) -> Result<bool, String> {
    if state
        .capturing
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("Kamera on jo auki.".to_string());
    }
    let _guard = InFlightGuard(&state.capturing);

    tauri_plugin_kirja_share::take_photo(&app).map_err(|e| {
        if e.contains("no camera app") {
            "Kamerasovellusta ei löytynyt.".to_string()
        } else {
            format!("Kameran avaaminen ei onnistunut: {e}")
        }
    })
}

/// The camera photos that have not been attached yet, including ones left behind when Android
/// closed the app. While the camera is open or copying a fallback result, only that is told:
/// its photo may still be written.
#[tauri::command(async)]
fn pending_camera_photos<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
) -> Result<PendingCameraPhotos, String> {
    let capturing =
        state.capturing.load(Ordering::Acquire) || tauri_plugin_kirja_share::is_camera_busy(&app);
    let ids = if capturing || !cfg!(target_os = "android") {
        Vec::new()
    } else {
        camera::pending(&state.store(), &camera_dir(&app)?)?
    };
    Ok(PendingCameraPhotos { capturing, ids })
}

/// A pending photo as Base64 JPEG, for the page to redraw. A failure leaves the photo in place.
#[tauri::command(async)]
fn camera_photo_content<R: Runtime>(app: AppHandle<R>, id: String) -> Result<String, String> {
    let path = camera::capture_file(&camera_dir(&app)?, &id)?;
    tauri_plugin_kirja_share::prepare_camera_photo(&app, &path)
        .map_err(|_| "Kuvan käsittely ei onnistunut.".to_string())
}

/// Store a redrawn camera photo as a receipt and delete the original.
#[tauri::command(async)]
fn attach_camera_photo<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    id: String,
    content: String,
) -> Result<AttachedPhoto, String> {
    let content = decode_receipt(content)?;
    let dir = camera_dir(&app)?;
    let store = state.store();
    let added = camera::attach(&store, &dir, &id, content)?;
    Ok(AttachedPhoto {
        added,
        receipts: store.draft_receipts()?,
    })
}

/// Delete a pending photo that could not be attached. Only when the user has confirmed it.
#[tauri::command(async)]
fn discard_camera_photo<R: Runtime>(app: AppHandle<R>, id: String) -> Result<(), String> {
    camera::discard(&camera_dir(&app)?, &id)
}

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

/// The start and end of each travel day of a trip. The user tells the free meals for each day.
#[tauri::command(async)]
fn travel_days(
    start_date: String,
    start_time: String,
    end_date: String,
    end_time: String,
) -> Result<Vec<(NaiveDateTime, NaiveDateTime)>, String> {
    let times = TravelClaimInput {
        start_date,
        start_time,
        end_date,
        end_time,
        ..TravelClaimInput::default()
    };
    Ok(times.parse().map_err(|e| e.to_string())?.days())
}

fn decode_receipt(content: String) -> Result<Vec<u8>, String> {
    if content.len() > MAX_RECEIPT_BASE64_BYTES {
        return Err("Tiedosto on liian suuri (enintään 25 Mt).".to_string());
    }
    STANDARD
        .decode(content)
        .map_err(|_| "Tiedoston lukeminen ei onnistunut.".to_string())
}

/// `content` is Base64: Android passes command arguments as JSON, where raw bytes would become
/// an array of numbers.
#[tauri::command(async)]
fn add_draft_receipt<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    filename: String,
    content: String,
) -> Result<Vec<DraftReceipt>, String> {
    let content = decode_receipt(content)?;
    let store = state.store();
    store.add_draft_receipt(&filename, content)?;
    // Remove the unstripped Android camera original immediately once the stripped receipt is saved.
    remove_camera_files(&app);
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
    if let Ok(dir) = camera_dir(&app) {
        camera::reconcile_attached(&store, &dir);
    }
    store.remove_draft_receipt(id)?;
    remove_camera_files(&app);
    store.draft_receipts()
}

/// Suggest the total and date of a photographed receipt.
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

/// Suggest a description from the text of a receipt. Separate from reading the photo, because the
/// phone's model can take several seconds and many phones have none.
#[tauri::command(async)]
fn suggest_description<R: Runtime>(
    app: AppHandle<R>,
    text: String,
) -> Result<Option<String>, String> {
    let raw = tauri_plugin_kirja_share::suggest_description(&app, &text)?;
    Ok(raw.as_deref().and_then(reading::sanitize_description))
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
    let store = state.store();
    if let Ok(dir) = camera_dir(&app) {
        camera::reconcile_attached(&store, &dir);
    }
    let id = store.save_package(&details, now)?;
    remove_camera_files(&app);
    Ok(id)
}

/// Whether the form shows a finished package opened with `edit_package`.
#[tauri::command(async)]
fn is_editing(state: State<AppState>) -> Result<bool, String> {
    state.store().is_editing()
}

#[tauri::command(async)]
fn edit_package<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    id: Uuid,
) -> Result<(), String> {
    let store = state.store();
    // The old version may be leaving the phone right now.
    if state.sharing.load(Ordering::Acquire) {
        return Err("Jakaminen on jo käynnissä.".to_string());
    }
    if state.capturing.load(Ordering::Acquire) {
        return Err("Kamera on jo auki.".to_string());
    }
    camera::refuse_waiting(&store, &camera_dir(&app)?)?;
    store.edit_package(id)
}

/// Close the opened package without saving. Only when the user has confirmed it.
#[tauri::command(async)]
fn cancel_edit<R: Runtime>(app: AppHandle<R>, state: State<AppState>) -> Result<(), String> {
    let store = state.store();
    if let Ok(dir) = camera_dir(&app) {
        camera::reconcile_attached(&store, &dir);
    }
    store.cancel_edit()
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
    if state
        .sharing
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("Jakaminen on jo käynnissä.".to_string());
    }
    let _guard = InFlightGuard(&state.sharing);

    let dir = share_dir(&app)?;
    store::remove_old_exports(&dir);
    // Isolate each share attempt in its own subdirectory so cancelling or failing a re-share
    // never removes the backing file of an earlier successful share (e.g. a queued mail attachment).
    let attempt_dir = dir.join(Uuid::new_v4().to_string());
    let exported = {
        let store = state.store();
        store
            .export_packages(&ids, &attempt_dir)
            .and_then(|files| Ok((files, store.note_sharing(&ids)?)))
    };
    let (files, noted) = match exported {
        Ok(exported) => exported,
        Err(e) => {
            let _ = fs::remove_dir_all(&attempt_dir);
            return Err(e);
        }
    };
    let result = tauri_plugin_kirja_share::share_files(&app, &files)
        .map_err(|e| format!("Jakaminen ei onnistunut: {e}"));
    match result {
        Ok(true) => {
            let (marked, rating_turn) = {
                let store = state.store();
                (store.mark_shared(&ids), store.count_share())
            };
            marked?;
            if let Some(turn) = rating_turn {
                // On its own thread: the answer takes seconds, and Android may never answer if it
                // is closing the app. Without one, the next share asks again.
                std::thread::spawn(move || {
                    if tauri_plugin_kirja_share::request_review(&app) {
                        app.state::<AppState>().store().rating_asked(turn);
                    }
                });
            }
            Ok(true)
        }
        Ok(false) => {
            let _ = fs::remove_dir_all(&attempt_dir);
            state.store().forget_sharing(&noted);
            Ok(false)
        }
        // The note stays: the chosen app may have got the files before the error.
        Err(e) => {
            let _ = fs::remove_dir_all(&attempt_dir);
            Err(e)
        }
    }
}

#[tauri::command(async)]
fn delete_package<R: Runtime>(
    app: AppHandle<R>,
    state: State<AppState>,
    id: Uuid,
) -> Result<(), String> {
    state.store().delete_package(id)?;
    if let Ok(dir) = share_dir(&app) {
        store::remove_exported_package(&dir, id);
    }
    Ok(())
}

fn share_dir<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let cache = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    Ok(cache.join("share"))
}

/// `filesDir/camera` on Android, the same as in `SharePlugin.kt`.
fn camera_dir<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(data.join("files").join("camera"))
}

/// On Android the WebView camera leaves full-size photos, with their location, in the app's own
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
        app_version,
        native_camera,
        take_photo,
        pending_camera_photos,
        camera_photo_content,
        attach_camera_photo,
        discard_camera_photo,
        draft_receipts,
        draft_details,
        save_draft_details,
        travel_days,
        add_draft_receipt,
        draft_receipt_content,
        remove_draft_receipt,
        read_draft_receipt,
        suggest_description,
        save_package,
        is_editing,
        edit_package,
        cancel_edit,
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
            let data_dir = app.path().app_data_dir()?;
            let store = Store::open(&data_dir)?;
            tauri_plugin_kirja_share::protect_data_dir(app.handle(), &data_dir)?;
            if let Ok(dir) = camera_dir(app.handle()) {
                camera::tidy(&store, &dir);
            }
            app.manage(AppState::new(store));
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
