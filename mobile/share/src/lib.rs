//! Share sheet for the kirja phone app. Called from Rust only; it has no commands for the page.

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
