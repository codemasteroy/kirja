//! Share sheet, text recognition and rating dialog for the kirja phone app. Called from Rust only; it has no commands for the page.

use std::path::PathBuf;
use tauri::{
    plugin::{Builder, TauriPlugin},
    AppHandle, Runtime,
};

#[cfg(target_os = "ios")]
tauri::ios_plugin_binding!(init_plugin_kirja_share);

#[cfg(mobile)]
struct Share<R: Runtime>(tauri::plugin::PluginHandle<R>);

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("kirja-share")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            let handle = _api.register_android_plugin("work.kirjanpito.share", "SharePlugin")?;
            #[cfg(target_os = "ios")]
            let handle = _api.register_ios_plugin(init_plugin_kirja_share)?;
            #[cfg(mobile)]
            tauri::Manager::manage(_app, Share(handle));
            Ok(())
        })
        .build()
}

/// A piece of text found in a photo, with the middle of its left and right ends in pixels from
/// the top left.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextPiece {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub end_x: i32,
    pub end_y: i32,
    pub height: i32,
}

/// Read the text in a photo, on the phone itself. Blocks, so never call it on the main thread.
/// On desktop builds nothing is found.
#[cfg(mobile)]
pub fn read_text<R: Runtime>(
    app: &AppHandle<R>,
    path: &std::path::Path,
) -> Result<Vec<TextPiece>, String> {
    #[derive(serde::Serialize)]
    struct Args<'a> {
        path: &'a std::path::Path,
    }
    #[derive(serde::Deserialize)]
    struct Response {
        pieces: Vec<TextPiece>,
    }
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("readText", Args { path })
        .map(|r| r.pieces)
        .map_err(|e| e.to_string())
}

#[cfg(not(mobile))]
pub fn read_text<R: Runtime>(
    _app: &AppHandle<R>,
    _path: &std::path::Path,
) -> Result<Vec<TextPiece>, String> {
    Ok(Vec::new())
}

/// Suggest a short Finnish bookkeeping description (*selite*) from recognized receipt text using
/// the phone's OS-native on-device model. Returns `Ok(None)` when unavailable or uncertain.
/// Blocks, so never call it on the main thread.
#[cfg(mobile)]
pub fn suggest_description<R: Runtime>(
    app: &AppHandle<R>,
    text: &str,
) -> Result<Option<String>, String> {
    #[derive(serde::Serialize)]
    struct Args<'a> {
        text: &'a str,
    }
    #[derive(serde::Deserialize)]
    struct Response {
        description: Option<String>,
    }
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("suggestDescription", Args { text })
        .map(|r| r.description)
        .map_err(|e| e.to_string())
}

#[cfg(not(mobile))]
pub fn suggest_description<R: Runtime>(
    _app: &AppHandle<R>,
    _text: &str,
) -> Result<Option<String>, String> {
    Ok(None)
}

/// Exclude the app's private data directory from iCloud Backup and mark it with
/// `NSFileProtectionCompleteUnlessOpen` on iOS. No-op on other platforms.
#[cfg(target_os = "ios")]
pub fn protect_data_dir<R: Runtime>(
    app: &AppHandle<R>,
    dir: &std::path::Path,
) -> Result<(), String> {
    #[derive(serde::Serialize)]
    struct Args<'a> {
        path: &'a std::path::Path,
    }
    #[derive(serde::Deserialize)]
    struct Response {}
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("protectDataDir", Args { path: dir })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "ios"))]
pub fn protect_data_dir<R: Runtime>(
    _app: &AppHandle<R>,
    _dir: &std::path::Path,
) -> Result<(), String> {
    Ok(())
}

/// Show the share sheet for `files` and wait until it closes. `false` if the user cancelled.
/// Blocks, so never call it on the main thread. On Android the files must be under the
/// cache directory, the only place the app's `FileProvider` serves.
#[cfg(mobile)]
pub fn share_files<R: Runtime>(app: &AppHandle<R>, files: &[PathBuf]) -> Result<bool, String> {
    #[derive(serde::Serialize)]
    struct Args<'a> {
        paths: &'a [PathBuf],
    }
    #[derive(serde::Deserialize)]
    struct Response {
        completed: bool,
    }
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("share", Args { paths: files })
        .map(|r| r.completed)
        .map_err(|e| e.to_string())
}

#[cfg(desktop)]
pub fn share_files<R: Runtime>(_app: &AppHandle<R>, _files: &[PathBuf]) -> Result<bool, String> {
    Err("the share sheet exists only on phones".to_string())
}

/// Ask Google Play or iOS to show its own rating dialog in a moment. `false` if they were not
/// asked, because the user was already doing something else or Google Play did not answer.
/// They decide whether the dialog appears and never tell, so `true` does not mean it did.
/// Blocks for seconds, so never call it on the main thread.
#[cfg(mobile)]
pub fn request_review<R: Runtime>(app: &AppHandle<R>) -> bool {
    #[derive(serde::Serialize)]
    struct Empty {}
    #[derive(serde::Deserialize)]
    struct Response {
        asked: bool,
    }
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("requestReview", Empty {})
        .map(|r| r.asked)
        .unwrap_or(false)
}

#[cfg(not(mobile))]
pub fn request_review<R: Runtime>(_app: &AppHandle<R>) -> bool {
    false
}

/// Launch the Android system camera app to capture a receipt photo into the app's private
/// `files/camera` directory.
/// Returns `Ok(true)` if a photo was captured, `Ok(false)` if the user cancelled.
/// Blocks, so never call it on the main thread.
#[cfg(target_os = "android")]
pub fn take_photo<R: Runtime>(app: &AppHandle<R>) -> Result<bool, String> {
    #[derive(serde::Serialize)]
    struct Empty {}
    #[derive(serde::Deserialize)]
    struct Response {
        captured: bool,
    }
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("takePhoto", Empty {})
        .map(|r| r.captured)
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "android"))]
pub fn take_photo<R: Runtime>(_app: &AppHandle<R>) -> Result<bool, String> {
    Err("native camera capture is only used on Android".to_string())
}

/// Whether the native Android camera is open or finishing a fallback result copy.
#[cfg(target_os = "android")]
pub fn is_camera_busy<R: Runtime>(app: &AppHandle<R>) -> bool {
    #[derive(serde::Serialize)]
    struct Empty {}
    #[derive(serde::Deserialize)]
    struct Response {
        busy: bool,
    }
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("isCameraBusy", Empty {})
        .map(|r| r.busy)
        .unwrap_or(false)
}

#[cfg(not(target_os = "android"))]
pub fn is_camera_busy<R: Runtime>(_app: &AppHandle<R>) -> bool {
    false
}

/// Decode a captured Android camera photo upright and downscaled to `<= 2600` px as Base64 JPEG.
/// Blocks, so never call it on the main thread.
#[cfg(target_os = "android")]
pub fn prepare_camera_photo<R: Runtime>(
    app: &AppHandle<R>,
    path: &std::path::Path,
) -> Result<String, String> {
    #[derive(serde::Serialize)]
    struct Args<'a> {
        path: &'a std::path::Path,
    }
    #[derive(serde::Deserialize)]
    struct Response {
        content: String,
    }
    tauri::Manager::state::<Share<R>>(app)
        .0
        .run_mobile_plugin::<Response>("prepareCameraPhoto", Args { path })
        .map(|r| r.content)
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "android"))]
pub fn prepare_camera_photo<R: Runtime>(
    _app: &AppHandle<R>,
    _path: &std::path::Path,
) -> Result<String, String> {
    Err("native camera capture is only used on Android".to_string())
}
