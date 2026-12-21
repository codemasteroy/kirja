//! Desktop commands driven through Tauri's IPC layer with the mock runtime.
//!
//! The requests use the same camelCase argument names that `ui/app.js` sends, so these
//! tests catch frontend/backend drift as well as ledger and path-approval regressions.

use std::path::Path;

use serde_json::{json, Value};
use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindow};

use super::{approve_read_path, approve_write_path, command_handler, AppState};

const APP_JS: &str = include_str!("../ui/app.js");

struct Harness {
    _app: tauri::App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
}

impl Harness {
    fn new() -> Self {
        let app = mock_builder()
            .manage(AppState::default())
            .invoke_handler(command_handler())
            .build(mock_context(noop_assets()))
            .expect("build mock app");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");
        Self { _app: app, webview }
    }

    fn invoke(&self, cmd: &str, body: Value) -> Result<Value, Value> {
        let url = if cfg!(windows) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        };
        tauri::test::get_ipc_response(
            &self.webview,
            InvokeRequest {
                cmd: cmd.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: url.parse().unwrap(),
                body: tauri::ipc::InvokeBody::Json(body),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .map(|b| b.deserialize::<Value>().unwrap())
    }

    #[track_caller]
    fn ok(&self, cmd: &str, body: Value) -> Value {
        self.invoke(cmd, body)
            .unwrap_or_else(|e| panic!("{cmd} failed: {e}"))
    }

    #[track_caller]
    fn err(&self, cmd: &str, body: Value) -> String {
        match self.invoke(cmd, body) {
            Ok(v) => panic!("{cmd} should have failed, returned {v}"),
            Err(e) => e
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| e.to_string()),
        }
    }

    /// What the native file dialogs do when the user picks a file.
    fn approve_read(&self, path: &Path) {
        approve_read_path(&self.webview.state::<AppState>(), path);
    }

    fn approve_write(&self, path: &Path) {
        approve_write_path(&self.webview.state::<AppState>(), path, None);
    }

    /// Create a ledger the way the "new ledger" dialog does and return its fiscal year id.
    fn create_ledger(&self, path: &Path) -> String {
        self.approve_write(path);
        let snap = self.ok(
            "create_ledger",
            json!({ "req": {
                "path": path.display().to_string(),
                "org_name": "IPC Testi Oy",
                "business_id": "1234567-8",
                "domicile": "Helsinki",
                "template": "liikekirjuri",
                "fy_name": "Tilikausi 2026",
                "fy_start": "2026-01-01",
                "fy_end": "2026-12-31"
            }}),
        );
        snap["active_fiscal_year_id"]
            .as_str()
            .expect("snapshot has an active fiscal year")
            .to_string()
    }
}

fn draft(fy: &str, date: &str, desc: &str, amount: &str) -> Value {
    json!({
        "fiscal_year_id": fy,
        "series_code": "MU",
        "entry_date": date,
        "description": desc,
        "reference": null,
        "corrects_voucher_id": null,
        "lines": [
            { "account_code": "4000", "side": "debit", "amount": amount,
              "description": null, "vat_code": null, "vat_rate": null, "vat_amount": null },
            { "account_code": "1910", "side": "credit", "amount": amount,
              "description": null, "vat_code": null, "vat_rate": null, "vat_amount": null }
        ]
    })
}

fn voucher_count(h: &Harness) -> usize {
    h.ok("get_ledger_snapshot", json!({}))["vouchers"]
        .as_array()
        .map(Vec::len)
        .expect("snapshot lists vouchers")
}

// ---------------------------------------------------------------------------
// UI ↔ backend contract
// ---------------------------------------------------------------------------

/// One `invoke("cmd", { ... })` call in app.js and the top-level keys of its argument
/// object. `keys` is `None` when the arguments are not an object literal.
#[derive(Debug)]
struct UiCall {
    cmd: String,
    keys: Option<Vec<String>>,
    line: usize,
}

fn ui_invoke_calls() -> Vec<UiCall> {
    let mut calls = Vec::new();
    let mut rest = APP_JS;
    let mut offset = 0;
    while let Some(pos) = rest.find("invoke(\"") {
        let start = pos + "invoke(\"".len();
        let tail = &rest[start..];
        let Some(end) = tail.find('"') else { break };
        let cmd = tail[..end].to_string();
        let line = APP_JS[..offset + start].matches('\n').count() + 1;
        let after = tail[end + 1..].trim_start();
        let keys = if let Some(args) = after.strip_prefix(',') {
            let args = args.trim_start();
            args.strip_prefix('{').map(top_level_keys)
        } else {
            Some(Vec::new()) // `invoke("cmd")` sends no arguments
        };
        calls.push(UiCall { cmd, keys, line });
        offset += start + end;
        rest = &APP_JS[offset..];
    }
    calls
}

/// Top-level property names of a JS object literal whose opening `{` was just consumed.
/// Handles `key: value`, shorthand `key,` and nested braces/brackets/strings.
fn top_level_keys(src: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut depth = 0usize;
    let mut token = String::new();
    let mut expecting_key = true;
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' | '`' => {
                // Skip string literals.
                while let Some(n) = chars.next() {
                    if n == '\\' {
                        chars.next();
                    } else if n == c {
                        break;
                    }
                }
            }
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' if depth > 0 => depth -= 1,
            '}' => {
                if expecting_key && !token.is_empty() {
                    keys.push(std::mem::take(&mut token));
                }
                break;
            }
            ':' if depth == 0 && expecting_key => {
                keys.push(std::mem::take(&mut token));
                expecting_key = false;
            }
            ',' if depth == 0 => {
                if expecting_key && !token.is_empty() {
                    keys.push(std::mem::take(&mut token));
                }
                token.clear();
                expecting_key = true;
            }
            c if depth == 0 && expecting_key && (c.is_alphanumeric() || c == '_' || c == '$') => {
                token.push(c)
            }
            _ => {}
        }
    }
    keys
}

#[test]
fn js_key_parser_handles_nested_and_shorthand_properties() {
    let keys = top_level_keys(
        r#" draftId: id, input: { a: 1, b: [1, { c: 2 }] }, receiptPaths, note: "x, y: z" });"#,
    );
    assert_eq!(keys, ["draftId", "input", "receiptPaths", "note"]);
}

#[test]
fn every_ui_invoke_targets_a_registered_command_with_its_required_arguments() {
    let calls = ui_invoke_calls();
    assert!(
        calls.len() > 50,
        "found only {} invoke calls in app.js",
        calls.len()
    );
    let h = Harness::new();
    let mut problems = Vec::new();

    for call in &calls {
        // Null for every key the UI sends: Tauri checks for missing keys before it checks
        // types, so a required argument the UI forgets shows up as "missing required key"
        // while the command body never runs. Dialog commands get no keys at all, so they
        // fail on a missing `title` instead of opening a dialog.
        let dialog = matches!(
            call.cmd.as_str(),
            "pick_open_file" | "pick_save_file" | "pick_directory" | "ask_confirm"
        );
        let body = match (&call.keys, dialog) {
            (Some(keys), false) => {
                Value::Object(keys.iter().map(|k| (k.clone(), Value::Null)).collect())
            }
            _ => json!({}),
        };
        let err = match h.invoke(&call.cmd, body) {
            Ok(_) => continue,
            Err(e) => e.to_string(),
        };
        if err.contains("not found") || err.contains("unknown command") {
            problems.push(format!(
                "app.js:{} invokes unregistered '{}'",
                call.line, call.cmd
            ));
        } else if err.contains("missing required key") && !dialog && call.keys.is_some() {
            problems.push(format!("app.js:{} {}: {err}", call.line, call.cmd));
        } else if dialog && !err.contains("missing required key") {
            problems.push(format!(
                "app.js:{} {}: unexpected {err}",
                call.line, call.cmd
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "UI/backend drift:\n{}",
        problems.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Ledger behaviour through IPC
// ---------------------------------------------------------------------------

#[test]
fn voucher_draft_and_reversal_lifecycle_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));

    let v = h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-01", "Toimistotarvikkeet", "12.40"), "receiptPaths": [] }),
    );
    assert_eq!(v["voucher_number"], 1);

    let staged = h.ok(
        "save_staged_voucher",
        json!({
            "draftId": null,
            "input": {
                "fiscal_year_id": fy, "series_code": "MU", "entry_date": "2026-02-02",
                "description": "Luonnos", "reference": null, "corrects_voucher_id": null,
                "source": "desktop", "notes": null,
                "lines": draft(&fy, "2026-02-02", "x", "5.00")["lines"]
            },
            "receiptPaths": []
        }),
    );
    let staged_id = staged["id"].as_str().unwrap().to_string();
    let committed = h.ok(
        "commit_staged_voucher",
        json!({ "stagedVoucherId": staged_id }),
    );
    assert_eq!(committed["voucher_number"], 2);

    // A committed draft cannot be committed or deleted again.
    h.err(
        "commit_staged_voucher",
        json!({ "stagedVoucherId": staged_id }),
    );

    let reversal = h.ok(
        "reverse_voucher",
        json!({ "voucherId": v["id"], "reversalDate": "2026-02-03", "customDescription": null }),
    );
    assert_eq!(reversal["voucher_number"], 3);
    assert_eq!(reversal["corrects_voucher_id"], v["id"]);

    assert_eq!(voucher_count(&h), 3);
    let integrity = h.ok("check_integrity", json!({}));
    assert_eq!(integrity["ok"], true, "{integrity}");
}

#[test]
fn unbalanced_and_out_of_period_vouchers_are_rejected_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));

    let mut unbalanced = draft(&fy, "2026-02-01", "Väärin", "10.00");
    unbalanced["lines"][1]["amount"] = json!("9.99");
    h.err(
        "commit_voucher",
        json!({ "draft": unbalanced, "receiptPaths": [] }),
    );

    let mut single = draft(&fy, "2026-02-01", "Yksi rivi", "10.00");
    single["lines"].as_array_mut().unwrap().pop();
    h.err(
        "commit_voucher",
        json!({ "draft": single, "receiptPaths": [] }),
    );

    // Floats are not accepted for amounts, even from the UI.
    let mut float = draft(&fy, "2026-02-01", "Float", "10.00");
    float["lines"][0]["amount"] = json!(10.0);
    float["lines"][1]["amount"] = json!(10.0);
    h.err(
        "commit_voucher",
        json!({ "draft": float, "receiptPaths": [] }),
    );

    h.err(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2027-01-01", "Ensi vuonna", "10.00"), "receiptPaths": [] }),
    );

    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-01-10", "Tammikuu", "10.00"), "receiptPaths": [] }),
    );
    h.ok(
        "lock_vat_period",
        json!({ "fiscalYearId": fy, "startDate": "2026-01-01", "endDate": "2026-01-31" }),
    );
    h.err(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-01-20", "Lukittu", "10.00"), "receiptPaths": [] }),
    );

    h.ok("lock_fiscal_year", json!({ "fiscalYearId": fy }));
    h.err(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-06-01", "Suljettu", "10.00"), "receiptPaths": [] }),
    );

    assert_eq!(voucher_count(&h), 1);
}

#[test]
fn file_commands_require_a_path_picked_in_a_native_dialog() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();

    // Creating a ledger at a path the save dialog did not return is refused.
    let sneaky = dir.path().join("sneaky.kirja");
    let e = h.err(
        "create_ledger",
        json!({ "req": {
            "path": sneaky.display().to_string(), "org_name": "X", "business_id": null,
            "domicile": null, "template": "liikekirjuri", "fy_name": "FY",
            "fy_start": "2026-01-01", "fy_end": "2026-12-31"
        }}),
    );
    assert!(e.contains("Selaa"), "{e}");
    assert!(!sneaky.exists());

    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));

    // Reading files the user did not pick.
    let csv = dir.path().join("tiliote.csv");
    std::fs::write(&csv, "Päiväys;Summa\n01.02.2026;1,00\n").unwrap();
    let csv_s = csv.display().to_string();
    h.err(
        "inspect_csv_statement",
        json!({ "csvPath": csv_s, "delimiter": null, "hasHeader": null }),
    );
    h.err(
        "open_ledger",
        json!({ "path": dir.path().join("muu.kirja").display().to_string() }),
    );
    h.err(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-01", "Kuitti", "1.00"), "receiptPaths": [csv_s] }),
    );
    assert_eq!(
        voucher_count(&h),
        0,
        "voucher committed with an unapproved receipt path"
    );

    // ... works once the dialog approved it.
    h.approve_read(&csv);
    h.ok(
        "inspect_csv_statement",
        json!({ "csvPath": csv_s, "delimiter": null, "hasHeader": null }),
    );

    // Writing files the user did not pick.
    let out = dir.path().join("tase.pdf");
    let export = json!({
        "fiscalYearId": fy, "reportType": "tase", "startDate": null, "endDate": null,
        "outputPath": out.display().to_string()
    });
    h.err("export_report_pdf", export.clone());
    assert!(!out.exists());
    h.approve_write(&out);
    h.ok("export_report_pdf", export);
    assert!(std::fs::read(&out).unwrap().starts_with(b"%PDF-"));
}

#[test]
fn commands_without_an_open_ledger_fail_cleanly() {
    let h = Harness::new();
    for (cmd, body) in [
        ("get_ledger_snapshot", json!({})),
        ("check_integrity", json!({})),
        ("commit_all_staged_vouchers", json!({ "visibleIds": null })),
        ("delete_staged_voucher", json!({ "stagedVoucherId": "x" })),
    ] {
        let e = h.err(cmd, body);
        assert!(!e.is_empty(), "{cmd}: empty error");
    }
    assert!(h.ok("take_pending_open_path", json!({})).is_null());
    assert_eq!(
        h.ok("get_app_info", json!({}))["version"],
        env!("CARGO_PKG_VERSION")
    );
}

// ---------------------------------------------------------------------------
// Fixture for the Playwright UI tests (src-tauri/ui-tests)
// ---------------------------------------------------------------------------

/// Placeholder ids, paths and times so the fixture is the same on every run.
fn normalize_fixture(value: &mut Value, ids: &mut Vec<String>, real_path: &str) {
    match value {
        Value::String(s) => *s = normalize_str(s, ids, real_path),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|v| normalize_fixture(v, ids, real_path)),
        Value::Object(map) => {
            // Some maps are keyed by id (voucher_receipts, staged_voucher_receipts).
            let entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
            for (k, mut v) in entries {
                normalize_fixture(&mut v, ids, real_path);
                map.insert(normalize_str(&k, ids, real_path), v);
            }
        }
        _ => {}
    }
}

fn normalize_str(s: &str, ids: &mut Vec<String>, real_path: &str) -> String {
    if chrono::DateTime::parse_from_rfc3339(s).is_ok()
        || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").is_ok()
    {
        return "2026-03-01T09:00:00Z".to_string();
    }
    let mut out = s.replace(real_path, "/demo/Demo Oy.kirja");
    // Replace every UUID inside the string (ids look like `fy-<uuid>`), numbered in order
    // of first appearance.
    let mut i = 0;
    while i + 36 <= out.len() {
        let window = out.get(i..i + 36);
        match window {
            Some(w) if is_uuid(w) => {
                let w = w.to_string();
                let n = ids.iter().position(|x| *x == w).unwrap_or_else(|| {
                    ids.push(w.clone());
                    ids.len() - 1
                });
                out.replace_range(i..i + 36, &format!("00000000-0000-4000-8000-{:012}", n + 1));
                i += 36;
            }
            _ => i += 1,
        }
    }
    out
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A small demo ledger built through the same commands the UI uses. Descriptions include
/// markup so the UI tests can check that ledger text is escaped, not rendered.
fn demo_snapshot() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("demo.kirja");
    let h = Harness::new();
    let fy = h.create_ledger(&path);

    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-01-15", "Toimistotarvikkeet", "12.40"), "receiptPaths": [] }),
    );
    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-03", "<img src=x onerror=\"window.__xss=1\">Pilvipalvelu", "251.00"), "receiptPaths": [] }),
    );
    h.ok(
        "save_staged_voucher",
        json!({
            "draftId": null,
            "input": {
                "fiscal_year_id": fy, "series_code": "MU", "entry_date": "2026-02-20",
                "description": "MCP-luonnos: <script>window.__xss=2</script>puhelinlasku",
                "reference": null, "corrects_voucher_id": null,
                "source": "mcp", "notes": "Ehdotettu tili 4000 <b>bold</b>",
                "lines": draft(&fy, "2026-02-20", "x", "49.90")["lines"]
            },
            "receiptPaths": []
        }),
    );
    let mut snap = h.ok("get_ledger_snapshot", json!({}));
    let real = crate::normalize_dialog_path(&path).display().to_string();
    normalize_fixture(&mut snap, &mut Vec::new(), &real);
    snap
}

#[test]
fn ui_test_fixture_matches_the_backend_snapshot() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui-tests/fixtures/snapshot.json");
    let actual = format!(
        "{}\n",
        serde_json::to_string_pretty(&demo_snapshot()).unwrap()
    );
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
        std::fs::write(&fixture, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&fixture)
        .expect("missing ui-tests/fixtures/snapshot.json")
        .replace("\r\n", "\n");
    assert!(
        expected == actual,
        "The UI test fixture no longer matches what get_ledger_snapshot returns.\n\
         Run `UPDATE_SNAPSHOTS=1 cargo test -p kirja-desktop ui_test_fixture` and review the diff."
    );
}
