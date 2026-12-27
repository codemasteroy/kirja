//! Drives the commands over Tauri's IPC, as the page does.

use super::*;
use serde_json::{json, Value};
use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};

fn call(
    window: &tauri::WebviewWindow<tauri::test::MockRuntime>,
    cmd: &str,
    args: Value,
) -> Result<Value, Value> {
    get_ipc_response(
        window,
        tauri::webview::InvokeRequest {
            cmd: cmd.into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: if cfg!(any(windows, target_os = "android")) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .unwrap(),
            body: args.into(),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|b| b.deserialize().unwrap())
}

#[test]
fn a_receipt_goes_from_the_page_to_a_package() {
    let dir = tempfile::tempdir().unwrap();
    let app = builder(mock_builder())
        .manage(AppState::new(Store::open(dir.path()).unwrap()))
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();

    assert_eq!(
        call(&window, "app_version", json!({})).unwrap(),
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        call(&window, "native_camera", json!({})).unwrap(),
        cfg!(target_os = "android")
    );
    assert_eq!(
        call(&window, "pending_camera_photos", json!({})).unwrap(),
        json!({ "capturing": false, "ids": [] })
    );
    for cmd in ["camera_photo_content", "discard_camera_photo"] {
        assert!(call(&window, cmd, json!({ "id": "../draft/id" })).is_err());
    }
    let args = json!({ "id": "../draft/id", "content": "" });
    assert!(call(&window, "attach_camera_photo", args).is_err());
    assert!(call(&window, "take_photo", json!({})).is_err());

    let content = STANDARD.encode(b"\xFF\xD8\xFF\xE0 photo");
    let args = json!({ "filename": "kuitti.jpg", "content": content });
    let receipts = call(&window, "add_draft_receipt", args).unwrap();
    assert_eq!(receipts[0]["mime_type"], "image/jpeg");
    let id = receipts[0]["id"].clone();
    assert_eq!(
        call(&window, "draft_receipt_content", json!({ "id": id })).unwrap(),
        content
    );

    // This computer has no text recognition, so there is nothing to suggest.
    let args = json!({ "id": id, "utcOffsetMinutes": 120 });
    let reading = call(&window, "read_draft_receipt", args).unwrap();
    assert_eq!(reading, json!({ "date": null, "amount": null, "text": "" }));
    let args = json!({ "text": "K-Market" });
    let description = call(&window, "suggest_description", args).unwrap();
    assert_eq!(description, Value::Null);

    let details = json!({ "date": "", "amount": "12,5", "description": "Kahvi", "note": "" });
    let args = json!({ "details": details });
    call(&window, "save_draft_details", args).unwrap();
    let saved = call(&window, "draft_details", json!({})).unwrap();
    for field in ["date", "amount", "description", "note"] {
        assert_eq!(saved[field], details[field]);
    }
    assert_eq!(saved["is_trip"], false);
    let save = |offset: i32| {
        let args = json!({ "details": details, "utcOffsetMinutes": offset });
        call(&window, "save_package", args)
    };
    assert!(save(i32::MAX).is_err());
    let id = save(120).unwrap();

    let list = call(&window, "packages", json!({})).unwrap();
    assert_eq!(list["packages"][0]["id"], id);
    assert_eq!(list["packages"][0]["amount"], "12,50");
    assert_eq!(list["packages"][0]["shared"], false);
    let captured_at = list["packages"][0]["captured_at"].as_str().unwrap();
    assert!(captured_at.ends_with("+02:00"));

    // The package is opened, changed and saved again. Not while a copy may be leaving the phone.
    let is_editing = || call(&window, "is_editing", json!({})).unwrap();
    assert_eq!(list["packages"][0]["editable"], true);
    let sharing = |on: bool| app.state::<AppState>().sharing.store(on, Ordering::Release);
    sharing(true);
    assert!(call(&window, "edit_package", json!({ "id": id })).is_err());
    sharing(false);
    assert_eq!(is_editing(), false);
    call(&window, "edit_package", json!({ "id": id })).unwrap();
    assert_eq!(is_editing(), true);
    let opened = call(&window, "draft_details", json!({})).unwrap();
    assert_eq!(opened["amount"], "12,50");
    let receipts = call(&window, "draft_receipts", json!({})).unwrap();
    let args = json!({ "id": receipts[0]["id"] });
    assert_eq!(
        call(&window, "draft_receipt_content", args).unwrap(),
        content
    );
    assert!(call(&window, "share_packages", json!({ "ids": [id] })).is_err());
    assert!(call(&window, "delete_package", json!({ "id": id })).is_err());
    call(&window, "cancel_edit", json!({})).unwrap();
    assert_eq!(is_editing(), false);
    call(&window, "edit_package", json!({ "id": id })).unwrap();
    assert_eq!(save(120).unwrap(), id);
    let list = call(&window, "packages", json!({})).unwrap();
    assert_eq!(list["packages"].as_array().unwrap().len(), 1);
    assert_eq!(list["packages"][0]["captured_at"], captured_at);
    // Sharing fails on a computer. A phone may have sent a copy before an error, so the package
    // can't be changed any more.
    assert!(call(&window, "share_packages", json!({ "ids": [id] })).is_err());
    let list = call(&window, "packages", json!({})).unwrap();
    assert_eq!(list["packages"][0]["shared"], false);
    assert_eq!(list["packages"][0]["editable"], false);

    // An id is a UUID, never a path.
    assert!(call(&window, "delete_package", json!({ "id": "../x" })).is_err());
    call(&window, "delete_package", json!({ "id": id })).unwrap();
}

#[test]
fn rejects_oversized_receipt_base64_and_draft_details_and_cleans_exported_copy() {
    let dir = tempfile::tempdir().unwrap();
    let app = builder(mock_builder())
        .manage(AppState::new(Store::open(dir.path()).unwrap()))
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();

    assert_eq!(
        call(&window, "app_version", json!({})).unwrap(),
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        call(&window, "native_camera", json!({})).unwrap(),
        cfg!(target_os = "android")
    );
    assert_eq!(
        call(&window, "pending_camera_photos", json!({})).unwrap(),
        json!({ "capturing": false, "ids": [] })
    );
    for cmd in ["camera_photo_content", "discard_camera_photo"] {
        assert!(call(&window, cmd, json!({ "id": "../draft/id" })).is_err());
    }
    let args = json!({ "id": "../draft/id", "content": "" });
    assert!(call(&window, "attach_camera_photo", args).is_err());
    assert!(call(&window, "take_photo", json!({})).is_err());

    // Base64 payload exceeding MAX_RECEIPT_BASE64_BYTES is rejected before decoding.
    let huge_b64 = "A".repeat(MAX_RECEIPT_BASE64_BYTES + 4);
    assert!(call(
        &window,
        "add_draft_receipt",
        json!({ "filename": "huge.pdf", "content": huge_b64 })
    )
    .is_err());

    // Draft details exceeding 64 KiB are rejected.
    let huge_details = json!({
        "date": "",
        "amount": "",
        "description": "",
        "note": "x".repeat(70_000)
    });
    assert!(call(
        &window,
        "save_draft_details",
        json!({ "details": huge_details })
    )
    .is_err());

    // Deleting a package also removes any stale exported copy in the share cache dir.
    let content = STANDARD.encode(b"\xFF\xD8\xFF\xE0 photo");
    call(
        &window,
        "add_draft_receipt",
        json!({ "filename": "kuitti.jpg", "content": content }),
    )
    .unwrap();
    let details = json!({ "date": "", "amount": "5,00", "description": "Testi", "note": "" });
    let id = call(
        &window,
        "save_package",
        json!({ "details": details, "utcOffsetMinutes": 120 }),
    )
    .unwrap();
    let id_str = id.as_str().unwrap();

    let share_dir = app.path().app_cache_dir().unwrap().join("share");
    let uuid = Uuid::parse_str(id_str).unwrap();
    let first_attempt = share_dir.join(Uuid::new_v4().to_string());
    let exported = app
        .state::<AppState>()
        .store
        .lock()
        .unwrap()
        .export_packages(&[uuid], &first_attempt)
        .unwrap();
    assert_eq!(exported.len(), 1);
    assert!(exported[0].exists());

    // A failed re-share (on desktop mock runtime, share_files returns Err) cleans up only its
    // own attempt directory and leaves the earlier export intact.
    assert!(call(&window, "share_packages", json!({ "ids": [id_str] })).is_err());
    assert!(
        exported[0].exists(),
        "failed re-share must not delete an earlier share attempt's export"
    );

    // Deleting the package cleans up all attempt exports and prunes the now-empty attempt dir.
    call(&window, "delete_package", json!({ "id": id_str })).unwrap();
    assert!(!exported[0].exists());
    assert!(!first_attempt.exists());
}

#[test]
fn a_trip_goes_from_the_page_to_a_package() {
    let dir = tempfile::tempdir().unwrap();
    let app = builder(mock_builder())
        .manage(AppState::new(Store::open(dir.path()).unwrap()))
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let mut times = json!({
        "startDate": "2026-03-03", "startTime": "08:00", "endDate": "2026-03-04", "endTime": "12:05"
    });
    assert_eq!(
        call(&window, "travel_days", times.clone()).unwrap(),
        json!([
            ["2026-03-03T08:00:00", "2026-03-04T08:00:00"],
            ["2026-03-04T08:00:00", "2026-03-04T12:05:00"]
        ])
    );
    times["endTime"] = "".into();
    assert_eq!(
        call(&window, "travel_days", times).unwrap_err(),
        "Matkan loppu: kellonaika puuttuu."
    );

    let details = json!({
        "date": "", "amount": "", "description": "", "note": "", "is_trip": true,
        "trip": {
            "traveller": "Testi Matkaaja", "purpose": "Asiakastapaaminen",
            "destination": "Tampere", "route": "", "transport": "Oma auto",
            "start_date": "2026-03-03", "start_time": "08:00",
            "end_date": "2026-03-04", "end_time": "12:05",
            "kilometres": "120,5", "passengers": "", "per_diem": true, "free_meals": ["1"],
            "costs": [{ "description": "Hotelli", "amount": "113,50" }]
        },
        "meals_by_day": { "2026-03-03": "1" }
    });
    call(&window, "save_draft_details", json!({ "details": details })).unwrap();
    let saved = call(&window, "draft_details", json!({})).unwrap();
    assert_eq!(saved, details);
    let args = json!({ "details": details, "utcOffsetMinutes": 120 });
    call(&window, "save_package", args).unwrap();
    let package = &call(&window, "packages", json!({})).unwrap()["packages"][0];
    assert_eq!(package["description"], "Matka: Tampere");
    assert_eq!(package["receipt_count"], 0);
}

/// A misspelled command or argument fails only when the user taps the button.
#[test]
fn the_page_calls_only_registered_commands() {
    let js = include_str!("../ui/app.js");
    let called: std::collections::BTreeSet<_> = js
        .split("invoke(\"")
        .skip(1)
        .map(|s| s.split('"').next().unwrap())
        .collect();
    let registered = include_str!("lib.rs")
        .split_once("generate_handler![")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    assert_eq!(called, registered);
}

/// Stores and Android compare versions, and Tauri does not read the workspace version.
#[test]
fn the_app_has_the_workspace_version() {
    let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(conf["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn pending_photos_wait_while_the_camera_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let app = builder(mock_builder())
        .manage(AppState::new(Store::open(dir.path()).unwrap()))
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    app.state::<AppState>()
        .capturing
        .store(true, Ordering::Release);
    assert_eq!(
        call(&window, "pending_camera_photos", json!({})).unwrap(),
        json!({ "capturing": true, "ids": [] })
    );
}
