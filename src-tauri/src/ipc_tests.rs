//! Desktop commands driven through Tauri's IPC layer with the mock runtime.
//!
//! The requests use the same camelCase argument names that `ui/app.js` sends, so these
//! tests catch frontend/backend drift as well as ledger and path-approval regressions.

use std::path::Path;

use serde_json::{json, Value};
use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindow};

use super::{approve_read_path, approve_write_path, command_handler, queue_os_open, AppState};

const APP_JS: &str = include_str!("../ui/app.js");

struct Harness {
    _app: tauri::App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
}

impl Harness {
    fn new() -> Self {
        Self::with_state(AppState::default())
    }

    fn with_state(state: AppState) -> Self {
        let app = mock_builder()
            .manage(state)
            .invoke_handler(command_handler())
            .build(mock_context(noop_assets()))
            .expect("build mock app");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");
        Self { _app: app, webview }
    }

    /// Commands that change the ledger want the one on screen. Tests that don't care about it
    /// leave `ledgerPath` out and get the open one.
    fn invoke(&self, cmd: &str, mut body: Value) -> Result<Value, Value> {
        let has_arguments = body.as_object().is_some_and(|args| !args.is_empty());
        if has_arguments && body.get("ledgerPath").is_none() {
            let state = self.webview.state::<AppState>();
            let open = state.active_path.lock().unwrap().clone();
            body["ledgerPath"] = json!(open.unwrap_or_default().display().to_string());
        }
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
                "business_id": "1234567-1",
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

/// The arguments for finalizing the invoice draft `id` as it is on screen now.
fn finalization(h: &Harness, id: &Value) -> Value {
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    let mut invoices = snapshot["invoices"].as_array().unwrap().iter();
    let invoice = invoices.find(|i| i["id"] == *id).expect("listed invoice");
    json!({ "invoice": invoice, "bookingMode": "commit", "byDeliveryDate": false })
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

/// One `invoke(...)` call in app.js: the command(s) it can target and the top-level keys of
/// its argument object.
#[derive(Debug)]
struct UiCall {
    cmds: Vec<String>,
    keys: Vec<String>,
    line: usize,
}

/// Every `invoke(` call in app.js. Supported forms are `invoke("cmd")`,
/// `invoke("cmd", { ... })` and `invoke(cond ? "a" : "b", { ... })`; anything else fails the
/// test, so that no call escapes the contract check. The wrapper that forwards to
/// `window.__TAURI__.core.invoke(cmd, args)` is the one known exception.
fn ui_invoke_calls() -> Result<Vec<UiCall>, String> {
    let mut calls = Vec::new();
    let mut search_from = 0;
    while let Some(pos) = APP_JS[search_from..].find("invoke(") {
        let at = search_from + pos;
        search_from = at + "invoke(".len();
        let line = APP_JS[..at].matches('\n').count() + 1;
        let before = &APP_JS[..at];
        if before.ends_with("core.") {
            continue; // the wrapper itself
        }
        if before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$') {
            continue; // another identifier ending in "invoke", e.g. `doInvoke(`
        }
        let rest = &APP_JS[search_from..];
        // The command expression runs up to the first top-level `,` or `)`.
        let end = rest
            .find([',', ')'])
            .ok_or_else(|| format!("app.js:{line}: unterminated invoke call"))?;
        let cmd_expr = rest[..end].trim();
        let cmds = command_names(cmd_expr).ok_or_else(|| {
            format!("app.js:{line}: unsupported invoke target `{cmd_expr}`; use a string literal")
        })?;
        let after = &rest[end..];
        let keys = if after.starts_with(')') {
            Vec::new()
        } else {
            let args = after[1..].trim_start();
            let obj = args.strip_prefix('{').ok_or_else(|| {
                format!("app.js:{line}: invoke arguments must be an object literal")
            })?;
            top_level_keys(obj)
        };
        calls.push(UiCall { cmds, keys, line });
    }
    Ok(calls)
}

/// `"cmd"` or `cond ? "a" : "b"`.
fn command_names(expr: &str) -> Option<Vec<String>> {
    let literal = |s: &str| {
        let s = s.trim();
        let inner = s.strip_prefix('"')?.strip_suffix('"')?;
        inner
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            .then(|| inner.to_string())
    };
    if let Some(name) = literal(expr) {
        return Some(vec![name]);
    }
    let (_, branches) = expr.split_once('?')?;
    let (a, b) = branches.split_once(':')?;
    Some(vec![literal(a)?, literal(b)?])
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

/// What the UI sends when it books previewed CSV events for the first time: their marks.
fn unasked(h: &Harness, events: &Value) -> Value {
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let seen: Vec<Value> = events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["possible_duplicate"].clone())
        .filter(Value::is_object)
        .collect();
    let left_out: Vec<&Value> = seen.iter().map(|d| &d["index"]).collect();
    json!({ "ledger_path": ledger, "action": "ask", "seen": seen, "left_out": left_out })
}

/// Arguments for approving `draft` as it was when it was read.
fn approval(h: &Harness, draft: &Value) -> Value {
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    json!({ "ledgerPath": ledger, "stagedVoucherId": draft["id"], "draftVersion": draft["updated_at"] })
}

/// Arguments for approving every draft there is now.
fn ready_drafts(h: &Harness) -> Value {
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let drafts: Vec<Value> = snap["staged_vouchers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| json!({ "id": i["draft"]["id"], "updated_at": i["draft"]["updated_at"] }))
        .collect();
    json!({ "ledgerPath": snap["file_path"], "drafts": drafts })
}

#[test]
fn js_key_parser_handles_nested_and_shorthand_properties() {
    let keys = top_level_keys(
        r#" draftId: id, input: { a: 1, b: [1, { c: 2 }] }, receiptPaths, note: "x, y: z" });"#,
    );
    assert_eq!(keys, ["draftId", "input", "receiptPaths", "note"]);
    assert_eq!(
        command_names(r#""check_integrity""#).unwrap(),
        ["check_integrity"]
    );
    assert_eq!(
        command_names(r#"isEdit ? "update_account" : "create_account""#).unwrap(),
        ["update_account", "create_account"]
    );
    assert!(command_names("cmd").is_none());
    assert!(command_names("`get_${x}`").is_none());
}

/// A desktop command's IPC arguments, read from its Rust signature in lib.rs.
#[derive(Debug)]
struct CommandSig {
    /// camelCase names, as Tauri expects them from JS (its default `rename_all`).
    required: Vec<String>,
    optional: Vec<String>,
}

const LIB_RS: &str = include_str!("lib.rs");
/// Commands outside lib.rs, named by their module in `generate_handler![...]`.
const LOCAL_MODEL_RS: &str = include_str!("local_model.rs");

fn snake_to_camel(s: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in s.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Split on commas that are not inside `<>`, `()` or `[]`.
fn split_top_level(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (i, c) in src.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&src[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&src[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

/// Signatures of every `#[tauri::command]`, by command name.
fn command_signatures() -> std::collections::BTreeMap<String, CommandSig> {
    let mut sigs = std::collections::BTreeMap::new();
    let commands = |source: &'static str| source.split("#[tauri::command]").skip(1);
    for chunk in commands(LIB_RS).chain(commands(LOCAL_MODEL_RS)) {
        let fn_at = chunk.find("fn ").expect("command without fn");
        let after_fn = &chunk[fn_at + 3..];
        let name_end = after_fn.find(['<', '(']).unwrap();
        let name = after_fn[..name_end].trim().to_string();
        let open = after_fn.find('(').unwrap();
        let mut depth = 0;
        let mut close = open;
        for (i, c) in after_fn[open..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = open + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let mut sig = CommandSig {
            required: Vec::new(),
            optional: Vec::new(),
        };
        for param in split_top_level(&after_fn[open + 1..close]) {
            let (pname, ty) = param.split_once(':').expect("typed parameter");
            let ty = ty.trim();
            let injected = [
                "State<",
                "AppHandle",
                "tauri::WebviewWindow",
                "WebviewWindow",
                "tauri::Window",
            ];
            if injected.iter().any(|p| ty.starts_with(p)) {
                continue; // supplied by Tauri, not by the UI
            }
            let key = snake_to_camel(pname.trim().trim_start_matches("mut "));
            if ty.starts_with("Option<") {
                sig.optional.push(key);
            } else {
                sig.required.push(key);
            }
        }
        sigs.insert(name, sig);
    }
    sigs
}

/// Command names inside `generate_handler![...]` in `command_handler`.
fn handler_command_names() -> Vec<String> {
    let start =
        LIB_RS.find("tauri::generate_handler![").unwrap() + "tauri::generate_handler![".len();
    let end = start + LIB_RS[start..].find(']').unwrap();
    split_top_level(&LIB_RS[start..end])
        .into_iter()
        .map(|path| path.rsplit("::").next().unwrap_or(path).to_string())
        .collect()
}

#[test]
fn every_ui_invoke_targets_a_registered_command_with_its_required_arguments() {
    let calls = ui_invoke_calls().unwrap_or_else(|e| panic!("{e}"));
    assert!(
        calls.len() > 50,
        "found only {} invoke calls in app.js",
        calls.len()
    );
    let sigs = command_signatures();
    let registered = handler_command_names();
    let mut problems = Vec::new();

    for call in &calls {
        for cmd in &call.cmds {
            let at = format!("app.js:{} {cmd}", call.line);
            if !registered.contains(cmd) {
                problems.push(format!(
                    "{at}: command is not registered in command_handler"
                ));
                continue;
            }
            let Some(sig) = sigs.get(cmd) else {
                problems.push(format!("{at}: no #[tauri::command] fn found in lib.rs"));
                continue;
            };
            for key in &sig.required {
                if !call.keys.contains(key) {
                    problems.push(format!("{at}: missing required argument `{key}`"));
                }
            }
            for key in &call.keys {
                if !sig.required.contains(key) && !sig.optional.contains(key) {
                    problems.push(format!(
                        "{at}: sends `{key}`, which the command does not take"
                    ));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "UI/backend drift:\n{}",
        problems.join("\n")
    );
}

#[test]
fn parsed_command_list_matches_the_real_invoke_handler() {
    // The static check above reads lib.rs as text; make sure that reading agrees with what
    // Tauri actually registered. An empty body makes commands with a required argument fail
    // before their body runs, so only those are probed.
    let sigs = command_signatures();
    let names = handler_command_names();
    assert!(
        names.len() > 50,
        "parsed only {} handler names",
        names.len()
    );
    let h = Harness::new();
    for name in &names {
        let sig = sigs
            .get(name)
            .unwrap_or_else(|| panic!("{name}: no #[tauri::command] fn"));
        let Some(first) = sig.required.first() else {
            continue;
        };
        let err = h.err(name, json!({}));
        assert!(
            err.contains("missing required key") && err.contains(first.as_str()),
            "{name}: expected a missing `{first}` error, got {err}"
        );
    }
    let err = h.err("definitely_not_a_command", json!({}));
    assert!(err.contains("not found"), "{err}");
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

    // A form opened before someone else's change does not overwrite it.
    let edit = |description: &str, version: &Value| {
        json!({
            "draftId": staged_id,
            "draftVersion": version,
            "input": {
                "fiscal_year_id": fy, "series_code": "MU", "entry_date": "2026-02-02",
                "description": description, "reference": null, "corrects_voucher_id": null,
                "source": "desktop", "notes": null, "lines": staged["lines"]
            },
            "receiptPaths": []
        })
    };
    let opened = h.ok("get_ledger_snapshot", json!({}))["staged_vouchers"][0]["draft"].clone();
    let changed = h.ok(
        "save_staged_voucher",
        edit("Muutettu", &opened["updated_at"]),
    );
    h.err(
        "save_staged_voucher",
        edit("Vanhentunut", &opened["updated_at"]),
    );
    let now = h.ok("get_ledger_snapshot", json!({}))["staged_vouchers"][0]["draft"].clone();
    assert_eq!(now["description"], "Muutettu");
    assert_eq!(now["lines"], changed["lines"]);
    h.ok(
        "save_staged_voucher",
        edit("Luonnos", &changed["updated_at"]),
    );
    // A draft is booked only as the user saw it.
    let err = h.err("commit_staged_voucher", approval(&h, &changed));
    assert!(err.contains("muutettu muualla"), "{err}");
    let mut deletion = approval(&h, &changed);
    let err = h.err("delete_staged_voucher", deletion.clone());
    assert!(err.contains("eikä sitä poistettu"), "{err}");
    let now = h.ok("get_ledger_snapshot", json!({}))["staged_vouchers"][0]["draft"].clone();
    deletion["draftVersion"] = now["updated_at"].clone();
    deletion["ledgerPath"] = json!("/muu/kopio.kirja");
    let err = h.err("commit_staged_voucher", deletion);
    assert!(err.contains("Kirjanpito vaihtui"), "{err}");
    let committed = h.ok("commit_staged_voucher", approval(&h, &now));
    assert_eq!(committed["voucher_number"], 2);

    // A committed draft cannot be committed or deleted again.
    h.err("commit_staged_voucher", approval(&h, &now));

    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    // Another ledger was opened after the user confirmed.
    let err = h.err(
        "reverse_voucher",
        json!({ "ledgerPath": "/muu/kopio.kirja", "voucherId": v["id"], "reversalDate": "2026-02-03", "customDescription": null }),
    );
    assert!(err.contains("Kirjanpito vaihtui"), "{err}");
    assert_eq!(voucher_count(&h), 2);
    let reversal = h.ok(
        "reverse_voucher",
        json!({ "ledgerPath": ledger, "voucherId": v["id"], "reversalDate": "2026-02-03", "customDescription": null }),
    );
    assert_eq!(reversal["voucher_number"], 3);
    assert_eq!(reversal["corrects_voucher_id"], v["id"]);
    let err = h.err(
        "reverse_voucher",
        json!({ "ledgerPath": ledger, "voucherId": v["id"], "reversalDate": "2026-02-03", "customDescription": null }),
    );
    assert!(
        err.contains("MU-0001 (1.2.2026) on jo peruttu korjaustositteella MU-0003 (3.2.2026)"),
        "{err}"
    );

    assert_eq!(voucher_count(&h), 3);
    let integrity = h.ok("check_integrity", json!({}));
    assert_eq!(integrity["ok"], true, "{integrity}");
}

#[test]
fn late_interest_is_set_per_invoice_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(
        snapshot["organization"]["default_late_interest_pct"],
        Value::Null
    );
    let draft = |rate: Value| {
        json!({ "req": {
            "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
            "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
            "late_interest_pct": rate,
            "reference_format": "fi", "receivable_account_code": "1701",
            "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                "vat_code": "ALV0", "vat_rate": "0", "account_code": "3000"
            }]
        } })
    };
    for (typed, saved, finalized) in [
        (json!("10,5"), json!("10.5"), json!("10.5")),
        (json!("0"), json!("0"), json!("0")),
        (Value::Null, Value::Null, json!("statutory")),
    ] {
        let res = h.ok("save_invoice_draft", draft(typed));
        assert_eq!(res["invoice"]["late_interest_pct"], saved);
        let res = h.ok(
            "finalize_invoice_cmd",
            finalization(&h, &res["invoice"]["id"]),
        );
        assert_eq!(res["invoice"]["late_interest_pct"], finalized);
    }
    let err = h.err("save_invoice_draft", draft(json!("abc")));
    assert!(err.starts_with("Viivästyskorko 'abc' ei kelpaa."), "{err}");
    let mut late = draft(Value::Null);
    late["req"]["due_date"] = json!("2020-01-01");
    let err = h.err("save_invoice_draft", late);
    assert!(err.starts_with("Eräpäivä 1.1.2020 on ennen"), "{err}");
}

#[test]
fn second_credit_note_of_an_invoice_is_refused_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let saved = h.ok(
        "save_invoice_draft",
        json!({ "req": {
            "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
            "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
            "reference_format": "fi", "receivable_account_code": "1701",
            "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                "vat_code": "ALV0", "vat_rate": "0", "account_code": "3000"
            }]
        } }),
    );
    let finalize = |id: &Value| finalization(&h, id);
    let id = &saved["invoice"]["id"];
    h.ok("finalize_invoice_cmd", finalize(id));
    let credit = || {
        h.ok(
            "create_credit_note_cmd",
            json!({ "invoiceId": id, "issueDate": "2026-02-02", "notes": null }),
        )["invoice"]["id"]
            .clone()
    };
    let (first, second) = (credit(), credit());
    h.ok("finalize_invoice_cmd", finalize(&first));
    let before = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(
        h.err("finalize_invoice_cmd", finalize(&second)),
        "Lasku #1001 on jo hyvitetty kokonaan. Poista tämä hyvityslaskun luonnos."
    );
    assert_eq!(h.ok("get_ledger_snapshot", json!({})), before);
}

/// The account dialog locks what the database refuses to change, in whichever year the vouchers are.
#[test]
fn accounts_with_vouchers_in_another_year_are_in_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-01", "Osto", "5.00") }),
    );
    let snapshot = h.ok(
        "start_new_fiscal_year",
        json!({ "req": { "name": "2027", "start_date": "2027-01-01", "end_date": "2027-12-31" } }),
    )["snapshot"]
        .clone();
    assert_ne!(snapshot["active_fiscal_year_id"], json!(fy));
    assert_eq!(snapshot["vouchers"], json!([]));
    assert_eq!(snapshot["accounts_with_vouchers"], json!(["1910", "4000"]));

    let mut accounts = snapshot["accounts"].as_array().unwrap().iter();
    let mut account = accounts.find(|a| a["code"] == "4000").unwrap().clone();
    account["name"] = json!("Uusi nimi");
    h.ok("update_account", json!({ "req": account }));
    account["report_group"] = json!("other_operating_expenses");
    let err = h.err("update_account", json!({ "req": account }));
    assert!(err.contains("cannot be reclassified"), "{err}");
}

/// A copy of a ledger has the same ids, so only the path tells that another one was opened.
#[test]
fn nothing_is_changed_in_a_ledger_that_is_not_on_screen_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let receipt = dir.path().join("kuitti.pdf");
    std::fs::write(&receipt, b"%PDF-1.4").unwrap();
    h.approve_read(&receipt);
    let mut input = draft(&fy, "2026-02-02", "Luonnos", "5.00");
    input["source"] = json!("desktop");
    input["notes"] = Value::Null;
    let staged = h.ok("save_staged_voucher", json!({ "input": input }));
    let voucher = h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-01", "Tosite", "5.00") }),
    );
    let invoice = || {
        json!({
            "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
            "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
            "reference_format": "fi", "receivable_account_code": "1701",
            "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                "vat_code": "ALV0", "vat_rate": "0", "account_code": "3000"
            }]
        })
    };
    let save = || h.ok("save_invoice_draft", json!({ "req": invoice() }))["invoice"]["id"].clone();
    let (issued, unfinished) = (save(), save());
    h.ok("finalize_invoice_cmd", finalization(&h, &issued));
    let account = json!({
        "code": "4001", "name": "Uusi", "account_type": "expense", "is_heading": false,
        "is_active": true
    });
    let before = h.ok("get_ledger_snapshot", json!({}));
    let changes = [
        (
            "commit_voucher",
            json!({ "draft": draft(&fy, "2026-02-03", "Uusi", "1.00") }),
        ),
        ("save_staged_voucher", json!({ "input": input })),
        (
            "attach_staged_receipt_file",
            json!({ "stagedVoucherId": staged["id"], "filePath": receipt }),
        ),
        (
            "attach_receipt_file",
            json!({ "voucherId": voucher["id"], "filePath": receipt }),
        ),
        (
            "start_new_fiscal_year",
            json!({ "req": { "name": "2027", "start_date": "2027-01-01", "end_date": "2027-12-31" } }),
        ),
        ("create_account", json!({ "req": account })),
        ("update_account", json!({ "req": account })),
        (
            "update_organization_billing",
            json!({ "update": { "name": "Uusi Oy" } }),
        ),
        ("save_contact", json!({ "input": { "name": "Uusi Oy" } })),
        ("save_invoice_draft", json!({ "req": invoice() })),
        ("finalize_invoice_cmd", finalization(&h, &unfinished)),
        (
            "mark_invoice_paid_cmd",
            json!({ "invoiceId": issued, "paidAt": "2026-02-10" }),
        ),
        (
            "record_invoice_payment_cmd",
            json!({ "invoiceId": issued, "paidAt": "2026-02-10", "createVoucher": true,
                    "expectedOpen": "10.00" }),
        ),
        (
            "create_credit_note_cmd",
            json!({ "invoiceId": issued, "issueDate": "2026-02-10" }),
        ),
    ];
    for (command, mut args) in changes {
        args["ledgerPath"] = json!("/muu/kopio.kirja");
        let err = h.err(command, args);
        assert!(err.starts_with("Kirjanpito vaihtui. "), "{command}: {err}");
    }
    assert_eq!(h.ok("get_ledger_snapshot", json!({})), before);
}

#[test]
fn an_invoice_draft_changed_elsewhere_is_not_finalized_saved_or_deleted_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ipc.kirja");
    let h = Harness::new();
    let fy = h.create_ledger(&path);
    let save = |id: Value, version: Value, price: &str| {
        json!({ "req": {
            "invoice_id": id, "draft_version": version,
            "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
            "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
            "reference_format": "fi", "receivable_account_code": "1701",
            "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": price,
                "vat_code": "ALV0", "vat_rate": "0", "account_code": "3000"
            }]
        } })
    };
    let seen = h.ok(
        "save_invoice_draft",
        save(Value::Null, Value::Null, "10.00"),
    )["invoice"]
        .clone();
    let (id, version) = (seen["id"].clone(), seen["updated_at"].clone());
    let shown = finalization(&h, &id);
    let changed = h.ok(
        "save_invoice_draft",
        save(id.clone(), version.clone(), "9000.00"),
    );
    let before = h.ok("get_ledger_snapshot", json!({}));

    let err = h.err("finalize_invoice_cmd", shown);
    assert!(
        err.contains("on muuttunut, eikä sitä viimeistelty"),
        "{err}"
    );
    let err = h.err(
        "save_invoice_draft",
        save(id.clone(), version.clone(), "10.00"),
    );
    assert!(err.contains("Mitään ei tallennettu"), "{err}");
    let err = h.err(
        "delete_invoice_draft",
        json!({ "invoiceId": id, "draftVersion": version }),
    );
    assert!(err.contains("eikä sitä poistettu"), "{err}");
    assert_eq!(h.ok("get_ledger_snapshot", json!({})), before);

    // What the user sees now can be finalized.
    assert_eq!(changed["invoice"]["total_gross"], "9000.00");
    let done = h.ok("finalize_invoice_cmd", finalization(&h, &id));
    assert_eq!(done["invoice"]["total_gross"], "9000.00");
}

#[test]
fn finvoice_export_says_what_is_missing_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("ipc.kirja");
    let h = Harness::new();
    let fy = h.create_ledger(&ledger);
    let saved = h.ok(
        "save_invoice_draft",
        json!({ "req": {
            "fiscal_year_id": fy, "buyer_name": "Asiakas Oy", "buyer_business_id": "2345678-0",
            "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
            "reference_format": "fi", "receivable_account_code": "1701",
            "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                "vat_code": "ALV0", "vat_rate": "0", "account_code": "3000"
            }]
        } }),
    );
    let id = &saved["invoice"]["id"];
    let xml = dir.path().join("lasku.xml");
    h.approve_write(&xml);
    let check = json!({ "invoiceId": id });
    let export = json!({ "invoiceId": id, "outputPath": xml.display().to_string() });
    let error = h.err("check_invoice_finvoice_cmd", check.clone());
    assert!(error.contains("Laskutustiedot") && error.contains("Asiakkaat"));
    assert_eq!(h.err("export_invoice_finvoice_cmd", export.clone()), error);
    assert!(!xml.exists());

    let mut store = kirja_storage::LedgerStore::open(&ledger).unwrap();
    store
        .update_organization(&kirja_core::OrganizationBillingUpdate {
            street_address: Some("Esimerkkikatu 10".into()),
            postal_code: Some("00100".into()),
            iban: Some("FI21 1234 5600 0007 85".into()),
            einvoice_address: Some("003712345678".into()),
            einvoice_operator: Some("003721291126".into()),
            ..Default::default()
        })
        .unwrap();
    let customer = json!({
        "name": "Asiakas Oy", "business_id": "2345678-0",
        "einvoice_address": "003723456789", "einvoice_operator": "NDEAFIHH"
    });
    store
        .create_contact(&serde_json::from_value(customer).unwrap())
        .unwrap();
    h.ok("check_invoice_finvoice_cmd", check);
    h.ok("export_invoice_finvoice_cmd", export);
    assert!(std::fs::read_to_string(&xml)
        .unwrap()
        .contains("<ToIntermediator>NDEAFIHH</ToIntermediator>"));
}

#[test]
fn rest_of_a_partly_credited_invoice_is_paid_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let save = |invoice_id: Value, kind: &str, credits: Value, price: &str| {
        h.ok(
            "save_invoice_draft",
            json!({ "req": {
                "invoice_id": invoice_id, "kind": kind, "credits_invoice_id": credits,
                "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
                "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
                "reference_format": "fi", "receivable_account_code": "1701",
                "lines": [{
                    "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": price,
                    "vat_code": "ALV255", "vat_rate": "25.5", "account_code": "3000"
                }]
            } }),
        )["invoice"]["id"]
            .clone()
    };
    let finalize = |id: &Value| h.ok("finalize_invoice_cmd", finalization(&h, id));
    let id = save(Value::Null, "invoice", Value::Null, "300.00");
    finalize(&id);
    let note = h.ok(
        "create_credit_note_cmd",
        json!({ "invoiceId": id, "issueDate": "2026-02-02", "notes": null }),
    )["invoice"]["id"]
        .clone();
    save(note.clone(), "credit_note", id.clone(), "50.00");
    let snapshot = finalize(&note)["snapshot"].clone();
    let invoice = snapshot["invoices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap();
    assert_eq!(invoice["status"], "issued");
    assert_eq!(invoice["open_gross"], "313.75");
    assert_eq!(invoice["credited_gross"], "62.75");
    assert_eq!(snapshot["receivables"]["total_open_gross"], "313.75");

    let pay = |expected: &str| {
        json!({
            "invoiceId": id, "paidAt": "2026-02-10", "bankAccount": "1910", "createVoucher": true,
            "expectedOpen": expected
        })
    };
    assert!(h
        .err("record_invoice_payment_cmd", pay("376.50"))
        .contains("on avoinna 313,75 €"));
    let paid = h.ok("record_invoice_payment_cmd", pay("313.75"));
    assert_eq!(paid["invoice"]["status"], "paid");
    let vouchers = paid["snapshot"]["vouchers"].as_array().unwrap();
    let payment = vouchers
        .iter()
        .find(|v| v["lines"][0]["amount"] == "313.75")
        .unwrap();

    // A draft that reverses the payment says that the invoice opens again, a partial one does not.
    let mut reversal = draft(&fy, "2026-02-11", "Peruutus", "313.75");
    reversal["corrects_voucher_id"] = payment["id"].clone();
    reversal["lines"][0]["account_code"] = json!("1701");
    let mut partial = reversal.clone();
    partial["lines"][0]["amount"] = json!("13.75");
    partial["lines"][1]["amount"] = json!("13.75");
    for (input, changes) in [
        (
            reversal,
            json!([{ "invoice_number": 1001, "status": "issued" }]),
        ),
        (partial, json!([])),
    ] {
        let saved = h.ok("save_staged_voucher", json!({ "input": input }));
        let snapshot = h.ok("get_ledger_snapshot", json!({}));
        let mut items = snapshot["staged_vouchers"].as_array().unwrap().iter();
        let item = items.find(|i| i["draft"]["id"] == saved["id"]).unwrap();
        assert_eq!(item["invoice_changes"], changes, "{item}");
        // Approval tells what really happened to the invoice.
        let approved = h.ok("commit_staged_voucher", approval(&h, &item["draft"]));
        assert_eq!(approved["invoice_changes"], changes, "{approved}");
        assert!(approved["voucher_number"].is_u64());
    }

    // Bulk approval tells it too, once per invoice.
    let snapshot = h.ok("record_invoice_payment_cmd", pay("313.75"))["snapshot"].clone();
    let vouchers = snapshot["vouchers"].as_array().unwrap();
    let last = vouchers
        .iter()
        .max_by_key(|v| v["voucher_number"].as_u64())
        .unwrap();
    let mut reversal = draft(&fy, "2026-02-12", "Peruutus", "313.75");
    reversal["corrects_voucher_id"] = last["id"].clone();
    reversal["lines"][0]["account_code"] = json!("1701");
    let saved = h.ok("save_staged_voucher", json!({ "input": reversal }));
    let result = h.ok(
        "commit_all_staged_vouchers",
        json!({
            "ledgerPath": snapshot["file_path"],
            "drafts": [{ "id": saved["id"], "updated_at": saved["updated_at"] }]
        }),
    );
    assert_eq!(result["committed"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["invoice_changes"],
        json!([{ "invoice_number": 1001, "status": "issued" }])
    );
}

#[test]
fn csv_payments_of_invoices_are_booked_with_the_lines_of_invoicing_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let path = dir.path().join("ipc.kirja");
    let fy = h.create_ledger(&path);
    let line = |rate: &str| {
        let code = (rate == "0").then_some("ALV0");
        json!({
            "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "100.00",
            "vat_code": code, "vat_rate": rate, "account_code": "3000"
        })
    };
    let issue = |lines: Value| {
        let saved = h.ok(
            "save_invoice_draft",
            json!({ "req": {
                "invoice_id": null, "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
                "kind": "invoice", "credits_invoice_id": null, "issue_date": "2026-02-01",
                "due_date": "2026-02-15", "payment_terms_days": 14, "reference_format": "fi",
                "receivable_account_code": "1701", "lines": lines
            } }),
        );
        let mut args = finalization(&h, &saved["invoice"]["id"]);
        args["bookingMode"] = json!("none");
        h.ok("finalize_invoice_cmd", args)["invoice"].clone()
    };
    let mixed = issue(json!([line("25.5"), line("0")]));
    let plain = issue(json!([line("25.5")]));
    let rows = format!(
        "10.02.2026;225,50;Asiakas;{}\n11.02.2026;125,50;Asiakas;{}\n",
        mixed["reference_number"].as_str().unwrap(),
        plain["reference_number"].as_str().unwrap()
    );
    let preview = preview_csv(&h, &dir.path().join("tili.csv"), &rows);
    assert_eq!(preview["matched_invoice_count"], 2);
    let events = preview["events"].clone();
    assert_eq!(events[0]["needs_invoice_lines"], true);
    assert_eq!(events[1]["needs_invoice_lines"], false);
    assert_eq!(events[1]["vat_code"], "ALV255");
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let commit = |events: Value| {
        json!({ "req": {
            "series_code": "MU", "bank_account": "1910", "events": events,
            "duplicate_choice": { "ledger_path": ledger, "action": "ask", "seen": [] }
        }})
    };
    // The user can look at the lines before booking.
    let lines = h.ok("get_csv_event_lines", json!({ "event": events[0] }));
    assert_eq!(lines, events[0]["matched_invoice_lines"]);
    let posted: Vec<_> = lines
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["account_code"].clone(),
                l["amount"].clone(),
                l["vat_code"].clone(),
            )
        })
        .collect();
    assert_eq!(
        posted,
        [
            (json!("1910"), json!("225.50"), Value::Null),
            (json!("3000"), json!("100.00"), json!("ALV255")),
            (json!("3000"), json!("100.00"), json!("ALV0")),
            (json!("2939"), json!("25.50"), Value::Null),
        ]
    );
    // The lines are only for the payment they were made for.
    let mut wrong = events[0].clone();
    wrong["gross_amount"] = json!("225.51");
    let err = h.err("commit_csv_events", commit(json!([wrong])));
    assert!(
        err.ends_with("Laskun maksun viennit eivät vastaa riviä."),
        "{err}"
    );

    // An invoice match without the state it was made with can't be checked.
    let mut unchecked = events[1].clone();
    unchecked["matched_invoice_basis"] = Value::Null;
    let err = h.err("commit_csv_events", commit(json!([events[0], unchecked])));
    assert!(err.contains("on muuttunut"), "{err}");
    assert_eq!(voucher_count(&h), 0);

    let booked = h.ok("commit_csv_events", commit(events.clone()));
    assert_eq!(booked["invoices_reconciled"], 2);
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    let balance = |account: &str| snapshot["account_summaries"][account]["balance"].clone();
    assert_eq!(balance("1910"), "351.00");
    assert_eq!(balance("2939"), "51.00");

    // The VAT code of an invoice has been taken out of use. The payment gets the one in use, from
    // both formats and also when the user looks at the lines.
    let retired = issue(json!([line("25.5")]));
    kirja_storage::LedgerStore::open(&path)
        .unwrap()
        .connection()
        .execute_batch(
            "INSERT INTO vat_codes SELECT 'UUSI255', description, rate, direction, vat_account_code, 1
                 FROM vat_codes WHERE code = 'ALV255';
             UPDATE vat_codes SET is_active = 0 WHERE code = 'ALV255';",
        )
        .unwrap();
    let reference = retired["reference_number"].as_str().unwrap();
    let rows = format!("12.02.2026;125,50;Asiakas;{reference}\n");
    let csv = preview_csv(&h, &dir.path().join("tili2.csv"), &rows);
    let xml = dir.path().join("tili.xml");
    std::fs::write(
        &xml,
        format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Ntry><Amt Ccy="EUR">125.50</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts>BOOK</Sts><BookgDt><Dt>2026-02-12</Dt></BookgDt>
<NtryDtls><TxDtls><RmtInf><Strd><CdtrRefInf><Ref>{reference}</Ref></CdtrRefInf></Strd></RmtInf></TxDtls></NtryDtls></Ntry>
</Stmt></BkToCstmrStmt></Document>"#
        ),
    )
    .unwrap();
    h.approve_read(&xml);
    let camt = h.ok(
        "preview_camt_statement",
        json!({ "req": camt_request(&xml) }),
    );
    for preview in [&csv, &camt] {
        let event = &preview["events"][0];
        assert_eq!(event["blocked"], Value::Null);
        assert_eq!(event["matched_invoice_lines"][1]["vat_code"], "UUSI255");
    }
    let booked = h.ok("commit_csv_events", commit(csv["events"].clone()));
    assert_eq!(booked["invoices_reconciled"], 1);
}

#[test]
fn open_invoices_of_the_previous_year_are_shown_paid_and_credited_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let path = dir.path().join("ipc.kirja");
    let old = h.create_ledger(&path);
    let save = |fy: &Value, id: &Value, date: &str, credits: &Value| {
        let kind = if credits.is_null() {
            "invoice"
        } else {
            "credit_note"
        };
        h.ok(
            "save_invoice_draft",
            json!({ "req": {
                "invoice_id": id, "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
                "kind": kind, "credits_invoice_id": credits, "issue_date": date, "due_date": date, "payment_terms_days": 0,
                "reference_format": "fi", "receivable_account_code": "1701",
                "lines": [{
                    "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                    "vat_code": "ALV0", "vat_rate": "0", "account_code": "3000"
                }]
            } }),
        )["invoice"]
            .clone()
    };
    let finalize = |id: &Value| h.ok("finalize_invoice_cmd", finalization(&h, id));
    let ids: Vec<Value> = (0..2)
        .map(|_| {
            let id = save(&json!(old), &Value::Null, "2026-12-15", &Value::Null)["id"].clone();
            finalize(&id);
            id
        })
        .collect();
    let new = {
        let store = kirja_storage::LedgerStore::open(&path).unwrap();
        let id = store
            .create_fiscal_year(
                "2027",
                "2027-01-01".parse().unwrap(),
                "2027-12-31".parse().unwrap(),
            )
            .unwrap()
            .id;
        store.lock_fiscal_year(&old).unwrap();
        json!(id)
    };
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let select = |fy: &Value| {
        h.ok(
            "select_fiscal_year",
            json!({ "ledgerPath": ledger, "fiscalYearId": fy }),
        )
    };
    for year in [&json!(old), &new] {
        let snapshot = select(year);
        assert_eq!(snapshot["active_fiscal_year_id"], *year);
        assert_eq!(snapshot["invoices"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot["receivables"]["open_count"], 2);
        assert_eq!(snapshot["receivables"]["total_open_gross"], "20.00");
    }

    let paid = h.ok(
        "record_invoice_payment_cmd",
        json!({
            "invoiceId": ids[0], "paidAt": "2027-01-10", "bankAccount": "1910",
            "createVoucher": true, "expectedOpen": "10.00"
        }),
    );
    let after = &paid["snapshot"];
    assert_eq!(after["vouchers"].as_array().unwrap().len(), 1);
    assert_eq!(after["receivables"]["total_open_gross"], "10.00");
    // Paid in another year's list: neither shown nor counted here.
    assert_eq!(after["receivables"]["paid_count"], 0);
    assert_eq!(after["invoices"].as_array().unwrap().len(), 1);

    // The credit note belongs to its own year, whichever year is active while it is edited.
    select(&json!(old));
    let note = h.ok(
        "create_credit_note_cmd",
        json!({ "invoiceId": ids[1], "issueDate": "2027-01-10", "notes": null }),
    );
    assert_eq!(note["invoice"]["fiscal_year_id"], new);
    let shown = note["snapshot"]["invoices"].as_array().unwrap();
    assert!(shown.iter().any(|i| i["id"] == note["invoice"]["id"]));
    let edited = save(&json!(old), &note["invoice"]["id"], "2027-01-11", &ids[1]);
    assert_eq!(edited["fiscal_year_id"], new);
    // An edited date can also move a draft to another year.
    let moved = save(&json!(old), &note["invoice"]["id"], "2026-12-20", &ids[1]);
    assert_eq!(moved["fiscal_year_id"], json!(old));
    for draft in [&edited, &moved] {
        assert_eq!(draft["kind"], "credit_note");
        assert_eq!(draft["credits_invoice_id"], ids[1]);
    }
}

#[test]
fn drafts_and_contacts_are_deleted_only_in_the_confirmed_ledger_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let receipt = dir.path().join("kuitti.pdf");
    std::fs::write(&receipt, b"%PDF-1.4").unwrap();
    h.approve_read(&receipt);
    let mut input = draft(&fy, "2026-02-02", "Luonnos", "5.00");
    input["source"] = json!("desktop");
    input["notes"] = Value::Null;
    let staged = h.ok(
        "save_staged_voucher",
        json!({ "draftId": null, "input": input, "receiptPaths": [receipt] }),
    );
    let saved = h.ok(
        "save_invoice_draft",
        json!({ "req": {
            "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
            "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
            "reference_format": "fi", "receivable_account_code": "1701",
            "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                "vat_code": "ALV0", "vat_rate": "0", "account_code": "3000"
            }]
        } }),
    );
    let contact = h.ok(
        "save_contact",
        json!({ "id": null, "input": { "name": "Asiakas Oy" } }),
    )["contacts"][0]["id"]
        .clone();
    assert!(contact.is_string());
    let snapshot = || h.ok("get_ledger_snapshot", json!({}));
    let before = snapshot();
    let receipts = |snap: &Value| {
        snap["staged_voucher_receipts"][staged["id"].as_str().unwrap()]
            .as_array()
            .map_or(0, Vec::len)
    };
    assert_eq!(receipts(&before), 1);
    let receipt_id = &before["staged_voucher_receipts"][staged["id"].as_str().unwrap()][0]["id"];

    let deletions = |ledger: &Value| {
        [
            (
                "delete_staged_receipt",
                json!({ "ledgerPath": ledger, "stagedReceiptId": receipt_id }),
            ),
            (
                "delete_staged_voucher",
                json!({ "ledgerPath": ledger, "stagedVoucherId": staged["id"],
                        "draftVersion": staged["updated_at"] }),
            ),
            (
                "delete_invoice_draft",
                json!({ "ledgerPath": ledger, "invoiceId": saved["invoice"]["id"],
                        "draftVersion": saved["invoice"]["updated_at"] }),
            ),
            (
                "delete_contact",
                json!({ "ledgerPath": ledger, "contactId": contact }),
            ),
        ]
    };
    // Another ledger was opened after the user confirmed: nothing is deleted.
    for (command, args) in deletions(&json!("/muu/kopio.kirja")) {
        let err = h.err(command, args);
        assert!(err.contains("Kirjanpito vaihtui"), "{err}");
    }
    assert_eq!(snapshot(), before);

    let mut version = staged["updated_at"].clone();
    for (command, mut args) in deletions(&before["file_path"]) {
        if command == "delete_staged_voucher" {
            // The draft was confirmed with its receipt.
            let err = h.err(command, args.clone());
            assert!(err.contains("Luonnosta on muutettu muualla"), "{err}");
            args["draftVersion"] = version.clone();
        }
        let result = h.ok(command, args);
        if command == "delete_staged_receipt" {
            assert_eq!(result["before"], version);
            version = result["after"].clone();
        }
    }
    let after = snapshot();
    assert_eq!(receipts(&after), 0);
    assert_eq!(after["staged_vouchers"], json!([]));
    assert_eq!(after["invoices"], json!([]));
    assert_eq!(after["contacts"], json!([]));
}

#[test]
fn a_voucher_in_a_locked_fiscal_year_is_reversed_in_the_next_one_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let v = h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-01-31", "Tarvikkeet", "12.40"), "receiptPaths": [] }),
    );
    let suggest = || h.ok("suggest_reversal_date", json!({ "voucherId": v["id"] }));
    assert_eq!(
        suggest(),
        json!({ "date": "2026-01-31", "reason": null, "invoices": [] })
    );

    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let vat_lock = |ledger: &Value| json!({ "ledgerPath": ledger, "fiscalYearId": fy, "startDate": "2026-01-01", "endDate": "2026-01-31", "expectedVatPayable": "0.00" });
    let fy_lock = |ledger: &Value| json!({ "ledgerPath": ledger, "fiscalYearId": fy });
    // Another ledger was opened after the user confirmed: nothing is locked.
    let other = json!("/muu/kopio.kirja");
    for (command, args) in [
        ("lock_vat_period", vat_lock(&other)),
        ("lock_fiscal_year", fy_lock(&other)),
    ] {
        let err = h.err(command, args);
        assert!(err.contains("Kirjanpito vaihtui"), "{err}");
    }
    assert_eq!(suggest()["date"], "2026-01-31");

    let mut outdated = vat_lock(&ledger);
    outdated["expectedVatPayable"] = json!("-2.52");
    let err = h.err("lock_vat_period", outdated);
    assert!(err.contains("Kautta ei lukittu"), "{err}");
    h.ok("lock_vat_period", vat_lock(&ledger));
    assert_eq!(suggest()["date"], "2026-02-01");
    h.ok("lock_fiscal_year", fy_lock(&ledger));
    assert_eq!(suggest()["date"], Value::Null);

    h.ok(
        "start_new_fiscal_year",
        json!({ "req": {
            "name": "Tilikausi 2027", "start_date": "2027-01-01", "end_date": "2027-12-31",
            "carry_forward_from_fy_id": null, "retained_earnings_account": null,
            "retained_earnings_account_name": null
        } }),
    );
    assert_eq!(suggest()["date"], "2027-01-01");
    let reverse = |date: &str| json!({ "ledgerPath": ledger, "voucherId": v["id"], "reversalDate": date, "customDescription": null });
    let err = h.err("reverse_voucher", reverse("2026-01-31"));
    assert!(err.contains("on lukitulla tilikaudella"), "{err}");
    let rev = h.ok("reverse_voucher", reverse("2027-01-01"));
    assert_ne!(rev["fiscal_year_id"], fy);
    assert_eq!(rev["voucher_number"], 1);
    assert_eq!(rev["corrects_voucher_id"], v["id"]);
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
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    h.ok(
        "lock_vat_period",
        json!({
            "ledgerPath": ledger, "fiscalYearId": fy, "startDate": "2026-01-01",
            "endDate": "2026-01-31", "expectedVatPayable": "0.00"
        }),
    );
    h.err(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-01-20", "Lukittu", "10.00"), "receiptPaths": [] }),
    );

    h.ok(
        "lock_fiscal_year",
        json!({ "ledgerPath": ledger, "fiscalYearId": fy }),
    );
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
fn own_reports_are_saved_made_and_moved_to_another_ledger_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-01", "Ostos", "12.40") }),
    );
    let template = json!({ "name": "Kuukausi", "rows": [
        { "name": "Ostot", "source": "accounts", "items": "4000 - 4999, 9999", "turn_sign": true },
        { "name": "Summa", "source": "rows", "items": "1", "turn_sign": false }
    ]});
    let mut bad = template.clone();
    bad["rows"][1]["items"] = json!("2");
    let e = h.err("save_report_template", json!({ "template": bad }));
    assert!(e.contains("vain sitä ylempiä"), "{e}");
    let saved = h.ok("save_report_template", json!({ "template": template }));
    let id = &saved["id"];
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snapshot["report_templates"], json!([saved]));
    let mut stored = template.clone();
    stored["rows"][0]["items"] = json!("4000-4999, 9999");
    let get = || h.ok("get_report_template", json!({ "templateId": id }));
    assert_eq!(get(), stored);

    let request = json!({
        "template_id": id, "fiscal_year_id": fy,
        "start_date": "2026-02-01", "end_date": "2026-02-28",
        "compare_start_date": "2026-01-01", "compare_end_date": "2026-01-31"
    });
    let text = h.ok("preview_template_report", json!({ "req": request }));
    let text = text.as_str().unwrap();
    assert!(text.contains("12,40") && text.contains("Huom!"), "{text}");
    for (format, start) in [
        ("pdf", "%PDF-"),
        ("csv", "\u{FEFF}Erä;"),
        ("txt", "=="),
        ("json", "{"),
    ] {
        let out = dir.path().join(format!("oma.{format}"));
        let args = json!({ "req": request, "format": format, "outputPath": out });
        h.err("export_template_report", args.clone());
        assert!(!out.exists());
        h.approve_write(&out);
        h.ok("export_template_report", args);
        assert!(std::fs::read(&out).unwrap().starts_with(start.as_bytes()));
    }

    let file = dir.path().join("pohja.json");
    let export = json!({ "templateId": id, "outputPath": file });
    h.err("export_report_template", export.clone());
    h.approve_write(&file);
    h.ok("export_report_template", export);

    // Another ledger was opened after the user chose the action: nothing is changed.
    let other = "/muu/kopio.kirja";
    let unsaved = dir.path().join("vaihtui");
    let mut renamed = template.clone();
    renamed["name"] = json!("Uusi nimi");
    h.approve_read(&file);
    for (command, args) in [
        (
            "save_report_template",
            json!({ "ledgerPath": other, "templateId": id, "template": renamed }),
        ),
        (
            "save_report_template",
            json!({ "ledgerPath": other, "template": renamed }),
        ),
        (
            "delete_report_template",
            json!({ "ledgerPath": other, "templateId": id }),
        ),
        (
            "import_report_template",
            json!({ "ledgerPath": other, "path": file }),
        ),
        (
            "export_template_report",
            json!({ "ledgerPath": other, "req": request, "format": "csv", "outputPath": unsaved }),
        ),
        (
            "export_report_template",
            json!({ "ledgerPath": other, "templateId": id, "outputPath": unsaved }),
        ),
    ] {
        h.approve_write(&unsaved);
        let e = h.err(command, args);
        assert!(e.contains("Kirjanpito vaihtui"), "{command}: {e}");
    }
    assert!(!unsaved.exists());
    assert_eq!(h.ok("get_ledger_snapshot", json!({})), snapshot);
    let e = h.err("import_report_template", json!({ "path": file }));
    assert!(e.contains("on jo olemassa"), "{e}");
    h.ok("delete_report_template", json!({ "templateId": id }));
    h.err("preview_template_report", json!({ "req": request }));

    h.create_ledger(&dir.path().join("toinen.kirja"));
    // The same file without the approval that the dialog gives.
    let unapproved = dir.path().join("muu.json");
    std::fs::copy(&file, &unapproved).unwrap();
    h.err("import_report_template", json!({ "path": unapproved }));
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snapshot["report_templates"], json!([]));
    let imported = h.ok("import_report_template", json!({ "path": file }));
    assert_eq!(imported["name"], "Kuukausi");
}

#[test]
fn receipt_packages_become_drafts_that_need_postings_before_approval() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    h.create_ledger(&dir.path().join("ipc.kirja"));

    let write = |name: &str, date: &str| {
        let capture = kirja_capture::Capture {
            id: uuid::Uuid::new_v4(),
            captured_at: chrono::DateTime::parse_from_rfc3339(&format!("{date}T12:00:00+02:00"))
                .unwrap(),
            date: None,
            amount: Some(rust_decimal::Decimal::new(3260, 2)),
            description: Some("Työkaluja".into()),
            note: None,
            trip: None,
            receipts: vec![
                kirja_capture::CapturedReceipt::new("a.pdf", b"%PDF-1.4".to_vec()).unwrap(),
            ],
        };
        let path = dir.path().join(name);
        std::fs::write(&path, capture.encode().unwrap()).unwrap();
        path
    };
    let good = write("a.kuitti", "2026-03-01");
    let wrong_year = write("b.kuitti", "2031-03-01");
    let damaged = dir.path().join("c.kuitti");
    std::fs::write(&damaged, b"KIRJACAP").unwrap();
    let paths = json!([good, wrong_year, damaged]);
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let body = json!({ "ledgerPath": ledger, "paths": paths });

    // Nothing is read before the dialog approved it.
    let res = h.ok("import_captures", body.clone());
    assert_eq!(res["imported"], 0);
    assert_eq!(res["failures"].as_array().unwrap().len(), 3);

    for p in [&good, &wrong_year, &damaged] {
        h.approve_read(p);
    }
    // Another ledger was opened while the file dialog was up.
    h.err(
        "import_captures",
        json!({ "ledgerPath": "/muu/kirjanpito.kirja", "paths": paths }),
    );
    let res = h.ok("import_captures", body.clone());
    assert_eq!(res["imported"], 1, "{res}");
    assert_eq!(res["failures"][0]["filename"], "b.kuitti");
    // The UI tries again with the same path.
    assert_eq!(res["failures"][0]["path"], json!(wrong_year));
    assert!(res["failures"][0]["error"]
        .as_str()
        .unwrap()
        .contains("1.3.2031"));
    assert_eq!(res["failures"][1]["filename"], "c.kuitti");
    assert_eq!(h.ok("import_captures", body)["already_imported"], 1);

    // A year another process has opened since: the draft lands there, and the user is told.
    let mut store = kirja_storage::LedgerStore::open(ledger.as_str().unwrap()).unwrap();
    let date = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
    store
        .open_new_fiscal_year(kirja_storage::OpenNewFiscalYearParams {
            name: "Tilikausi 2027".into(),
            start_date: date(2027, 1, 1),
            end_date: date(2027, 12, 31),
            carry_forward_from_fy_id: None,
            retained_earnings_account: kirja_storage::RetainedEarningsAccount::Automatic,
        })
        .unwrap();
    drop(store);
    let next_year = write("d.kuitti", "2027-01-02");
    h.approve_read(&next_year);
    let res = h.ok(
        "import_captures",
        json!({ "ledgerPath": ledger, "paths": [next_year] }),
    );
    assert_eq!(res["imported"], 1, "{res}");
    assert_eq!(res["other_fiscal_years"], json!(["Tilikausi 2027"]));

    // "Approve all ready" must not book the unfinished draft as an empty voucher.
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let item = &snap["staged_vouchers"][0];
    assert!(item["validation_error"]
        .as_str()
        .unwrap()
        .contains("tiliöinnit"));
    // Editing starts from the receipt's total.
    let suggested = &item["suggested_lines"];
    assert_eq!(suggested[0]["side"], "debit");
    assert_eq!(suggested[0]["amount"], Value::Null);
    assert_eq!(suggested[1]["side"], "credit");
    assert_eq!(suggested[1]["amount"], "32.60");
    let res = h.ok("commit_all_staged_vouchers", ready_drafts(&h));
    assert_eq!(res["committed"], json!([]));
    assert_eq!(res["refused"].as_array().unwrap().len(), 1);
    h.err("commit_staged_voucher", approval(&h, &item["draft"]));
    assert_eq!(voucher_count(&h), 0);
}

#[test]
fn an_opening_difference_becomes_a_draft_and_is_gone_once_approved() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let path = dir.path().join("avaus.kirja");
    let old = h.create_ledger(&path);
    let commit = |d: Value| h.ok("commit_voucher", json!({ "draft": d, "receiptPaths": [] }));
    commit(draft(&old, "2026-03-01", "Osto", "100.00"));
    let res = h.ok(
        "start_new_fiscal_year",
        json!({ "req": {
            "name": "Tilikausi 2027", "start_date": "2027-01-01", "end_date": "2027-12-31",
            "carry_forward_from_fy_id": old, "retained_earnings_account": "2280",
            "retained_earnings_account_name": null
        }}),
    );
    assert_eq!(res["snapshot"]["opening_differences"], json!([]));
    let new = res["snapshot"]["active_fiscal_year_id"].clone();
    let mut late = draft(&old, "2026-12-31", "Myöhässä", "25.50");
    late["lines"][0]["vat_code"] = json!("OSTO24");
    commit(late);

    let snap = h.ok("get_ledger_snapshot", json!({}));
    let difference = &snap["opening_differences"][0];
    assert_eq!(difference["rows"][0]["account_code"], "1910");
    assert_eq!(difference["rows"][0]["difference"], "-25.50");
    assert_eq!(difference["fix_date"], "2027-01-01");

    let err = h.err(
        "draft_opening_difference",
        json!({ "ledgerPath": "/muu.kirja", "fiscalYearId": new }),
    );
    assert!(err.contains("Luonnosta ei tehty"), "{err}");
    // A copy opened meanwhile has the same years, so its selection must not change.
    let err = h.err(
        "select_fiscal_year",
        json!({ "ledgerPath": "/muu.kirja", "fiscalYearId": old }),
    );
    assert!(err.contains("Tilikautta ei vaihdettu"), "{err}");
    let snap = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snap["active_fiscal_year_id"], new);
    h.ok(
        "select_fiscal_year",
        json!({ "ledgerPath": snap["file_path"], "fiscalYearId": new }),
    );
    let made = h.ok(
        "draft_opening_difference",
        json!({ "ledgerPath": snap["file_path"], "fiscalYearId": new }),
    );
    let snap = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snap["staged_vouchers"][0]["validation_error"], Value::Null);
    assert_eq!(
        snap["opening_differences"][0]["pending_draft_id"],
        made["id"]
    );
    h.ok("commit_staged_voucher", approval(&h, &made));
    let snap = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snap["opening_differences"], json!([]));

    // The correction is not a purchase, although the voucher behind it is.
    let vat_rows = |year: &Value| {
        let report = h.ok(
            "preview_report",
            json!({ "fiscalYearId": year, "reportType": "alv", "startDate": null, "endDate": null }),
        );
        report["json"]["rows"].as_array().unwrap().len()
    };
    assert_eq!(vat_rows(&json!(old)), 1);
    assert_eq!(vat_rows(&new), 0);
}

#[test]
fn repeated_tappio_import_changes_nothing_until_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let tlk = dir.path().join("a.tlk");
    std::fs::write(
        &tlk,
        r#"(identity "Tappio" version "versio 0.22" finances
 (fiscal-year "Esimerkki Oy 2025" (date 2025 1 1) (date 2025 12 31)
  ((asset "1910" "Bank") (equity "2001" "Share capital"))
  ((document 1 (date 2025 3 3) "Share capital" (entry "1910" (money 250000)) (entry "2001" (money -250000))))))"#,
    )
    .unwrap();
    let h = Harness::new();
    let target = dir.path().join("tuotu.kirja");
    h.approve_read(&tlk);
    h.approve_write(&target);
    let mut req = json!({
        "tlk_path": tlk, "target_kirja_path": target,
        "sort_order": null, "separate_opening_series": null,
        "items": [{
            "original_number": 1, "reference": "TLK-1", "series_code": "MU",
            "entry_date": "2025-03-03", "description": "Share capital",
            "action": "commit", "issue": null,
            "lines": [
                { "account_code": "1910", "side": "debit", "amount": "2500.00", "description": null },
                { "account_code": "2001", "side": "credit", "amount": "2500.00", "description": null }
            ]
        }]
    });
    // A failed import does not leave its new ledger file behind.
    for amount in ["1.00", "x"] {
        let mut bad = req.clone();
        bad["items"][0]["lines"][0]["amount"] = json!(amount);
        h.err("commit_tlk_review", json!({ "req": bad }));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    // Not saved as a draft without the line either.
    let mut draft = req.clone();
    draft["items"][0]["action"] = json!("stage_draft");
    draft["items"][0]["lines"][0]["amount"] = json!("25 00,00");
    let err = h.err("commit_tlk_review", json!({ "req": draft }));
    assert!(err.contains("Virheellinen summa rivillä 1"), "{err}");
    let res = h.ok("commit_tlk_review", json!({ "req": req }));
    assert_eq!(res["summary"]["vouchers_committed"], 1, "{res}");
    assert_eq!(voucher_count(&h), 1);

    // Refused while another ledger is open: that one stays open.
    let other = dir.path().join("muu.kirja");
    h.create_ledger(&other);
    let res = h.ok("commit_tlk_review", json!({ "req": req }));
    assert_eq!(res["summary"], Value::Null);
    let repeat = res["repeat"].clone();
    assert_eq!(repeat["earlier_imports"], 1);
    let import = json!({
        "tlkPath": tlk, "targetKirjaPath": target,
        "sortOrder": null, "separateOpeningSeries": null
    });
    assert!(h.err("import_tlk_file", import).contains("Mitään ei tuotu"));
    // The same when the import is approved, but its vouchers cannot be booked.
    req["repeat_approval"] = repeat.clone();
    let mut unbalanced = req.clone();
    unbalanced["items"][0]["lines"][0]["amount"] = json!("1.00");
    h.err("commit_tlk_review", json!({ "req": unbalanced }));
    let open = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(open["organization"]["name"], "IPC Testi Oy");

    // The approval covers one ledger and one version of the file, not whatever is there now.
    let refused = |req: &Value| {
        let err = h.err("commit_tlk_review", json!({ "req": req }));
        assert!(err.contains("muuttui vahvistuksen aikana"), "{err}");
    };
    let mut other_ledger = req.clone();
    other_ledger["target_kirja_path"] = Value::Null;
    refused(&other_ledger);
    let original = std::fs::read(&tlk).unwrap();
    std::fs::write(&tlk, [&original[..], b"\n"].concat()).unwrap();
    refused(&req);
    std::fs::write(&tlk, original).unwrap();
    // The ledger was moved away: no new one is created in its place.
    let moved = dir.path().join("siirretty.kirja");
    std::fs::rename(&target, &moved).unwrap();
    refused(&req);
    assert!(!target.exists());
    std::fs::rename(&moved, &target).unwrap();
    assert_eq!(voucher_count(&h), 0);

    let res = h.ok("commit_tlk_review", json!({ "req": req }));
    assert_eq!(res["summary"]["vouchers_committed"], 1, "{res}");
    assert_eq!(res["repeat"], Value::Null);
    assert_eq!(voucher_count(&h), 2);
    // Used once: there are more earlier vouchers now than the user was told about.
    refused(&req);
    assert_eq!(voucher_count(&h), 2);
}

#[test]
fn edited_opening_voucher_still_counts_as_a_tappio_import() {
    let dir = tempfile::tempdir().unwrap();
    let tlk = dir.path().join("a.tlk");
    std::fs::write(
        &tlk,
        r#"(identity "Tappio" version "versio 0.22" finances
 (fiscal-year "Esimerkki Oy 2025" (date 2025 1 1) (date 2025 12 31)
  ((asset "1910" "Bank" (money 250000)) (equity "2001" "Share capital" (money -250000)))
  ()))"#,
    )
    .unwrap();
    let h = Harness::new();
    let target = dir.path().join("tuotu.kirja");
    h.approve_read(&tlk);
    h.approve_write(&target);
    let plan = h.ok(
        "preview_tlk_file",
        json!({ "tlkPath": tlk, "sortOrder": null, "separateOpeningSeries": false }),
    );
    let mut items = plan["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1, "{plan}");
    items[0]["description"] = json!("Alkusaldot");
    let body = json!({ "req": {
        "tlk_path": tlk, "target_kirja_path": target,
        "sort_order": null, "separate_opening_series": false, "items": items
    }});
    let res = h.ok("commit_tlk_review", body.clone());
    assert_eq!(res["summary"]["vouchers_committed"], 1, "{res}");
    let res = h.ok("commit_tlk_review", body);
    assert_eq!(res["repeat"]["earlier_imports"], 1, "{res}");
    assert_eq!(voucher_count(&h), 1);
}

#[test]
fn fiscal_years_over_18_months_are_refused_in_finnish() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let long = dir.path().join("pitka.kirja");
    h.approve_write(&long);
    let mut req = json!({ "req": {
        "path": long, "org_name": "Esimerkki Oy", "business_id": null, "domicile": null,
        "template": "liikekirjuri", "fy_name": "Ensimmäinen",
        "fy_start": "2026-07-01", "fy_end": "2028-01-01"
    }});
    let err = h.err("create_ledger", req.clone());
    assert!(
        err.contains("enintään 18 kuukautta") && err.contains("31.12.2027"),
        "{err}"
    );
    assert!(!long.exists());
    req["req"]["fy_end"] = json!("2027-12-31");
    h.ok("create_ledger", req);

    let start = |end: &str| {
        json!({ "req": {
            "name": "Toinen", "start_date": "2028-01-01", "end_date": end,
            "carry_forward_from_fy_id": null, "retained_earnings_account": null
        }})
    };
    let err = h.err("start_new_fiscal_year", start("2029-07-01"));
    assert!(err.contains("viimeistään 30.6.2029"), "{err}");
    h.ok("start_new_fiscal_year", start("2029-06-30"));
}

#[test]
fn new_fiscal_year_needs_a_result_account_only_when_there_is_a_result() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let path = dir.path().join("a.kirja");
    let fy = h.create_ledger(&path);
    let store = kirja_storage::LedgerStore::open(&path).unwrap();
    for mut acc in store.list_accounts().unwrap() {
        if acc.account_type == kirja_core::AccountType::Equity {
            acc.is_active = false;
            store.upsert_account(&acc).unwrap();
        }
    }
    drop(store);
    let start = |from: &Value, year: i32| {
        json!({ "req": {
            "name": year.to_string(),
            "start_date": format!("{year}-01-01"), "end_date": format!("{year}-12-31"),
            "carry_forward_from_fy_id": from, "retained_earnings_account": null
        }})
    };
    // A loan: balances to carry, but no result.
    let mut loan = draft(&fy, "2026-03-01", "Laina", "100.00");
    loan["lines"][0]["account_code"] = json!("1910");
    loan["lines"][1]["account_code"] = json!("2990");
    h.ok("commit_voucher", json!({ "draft": loan }));
    let res = h.ok("start_new_fiscal_year", start(&json!(fy), 2027));
    // A new ledger has one series, also for the opening voucher.
    assert_eq!(res["opening_voucher"]["series_code"], "MU", "{res}");
    assert_eq!(res["opening_voucher"]["voucher_number"], 1, "{res}");
    assert_eq!(res["retained_earnings_account"], Value::Null);

    // The next year gets its balances from 2027.
    let store = kirja_storage::LedgerStore::open(&path).unwrap();
    let mut years = store.list_fiscal_years().unwrap();
    years.retain(|y| y.name == "2027");
    let fy = years.remove(0).id;
    drop(store);
    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2027-04-01", "Kulu", "10.00") }),
    );
    let err = h.err("start_new_fiscal_year", start(&json!(fy), 2028));
    assert!(err.contains("Voitto/tappio -tili"), "{err}");
    // Also when a suitable account has appeared since the user opened the dialog.
    let store = kirja_storage::LedgerStore::open(&path).unwrap();
    let set_active = |code: &str, active: bool| {
        let mut acc = store.get_account(code).unwrap().unwrap();
        acc.is_active = active;
        store.upsert_account(&acc).unwrap();
    };
    set_active("2280", true);
    let err = h.err("start_new_fiscal_year", start(&json!(fy), 2028));
    assert!(err.contains("Voitto/tappio -tili"), "{err}");
    set_active("2280", false);
    // An account that is not equity (any more) is refused, and no year is left behind.
    let mut loan_account = start(&json!(fy), 2028);
    loan_account["req"]["retained_earnings_account"] = json!("2990");
    let err = h.err("start_new_fiscal_year", loan_account);
    assert!(err.contains("2990 ei ole oman pääoman tili"), "{err}");
    let mut renamed = start(&json!(fy), 2028);
    let store = kirja_storage::LedgerStore::open(&path).unwrap();
    let mut acc = store.get_account("2001").unwrap().unwrap();
    acc.is_active = true;
    store.upsert_account(&acc).unwrap();
    renamed["req"]["retained_earnings_account"] = json!("2001");
    renamed["req"]["retained_earnings_account_name"] = json!("Voittovarat");
    let err = h.err("start_new_fiscal_year", renamed);
    assert!(err.contains("nimi on muuttunut"), "{err}");
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snapshot["fiscal_years"].as_array().unwrap().len(), 2);
}

fn payroll_voucher(fy: &str) -> Value {
    let mut d = draft(fy, "2026-01-15", "Palkat 1/2026", "1");
    let line = |code: &str, side: &str, amount: &str| {
        json!({ "account_code": code, "side": side, "amount": amount, "description": null,
                "vat_code": null, "vat_rate": null, "vat_amount": null })
    };
    d["lines"] = json!([
        line("5000", "debit", "2000.00"),
        line("6300", "debit", "38.20"),
        line("2921", "credit", "400.00"),
        line("2922", "credit", "38.20"),
        line("2960", "credit", "160.00"),
        line("2960", "credit", "1440.00")
    ]);
    d
}

fn preview_payroll_csv(h: &Harness, dir: &Path) -> Value {
    preview_payroll_csv_with(h, dir, "0", json!([]))
}

fn preview_payroll_csv_with(h: &Harness, dir: &Path, vat_rate: &str, rules: Value) -> Value {
    let request = payroll_csv_request(h, dir, vat_rate, rules);
    h.ok("preview_csv_statement", request)
}

fn payroll_csv_request(h: &Harness, dir: &Path, vat_rate: &str, rules: Value) -> Value {
    let csv = dir.join("tiliote.csv");
    std::fs::write(
        &csv,
        "Pvm;Summa;Saaja\n12.02.2026;-438,20;Verohallinto\n15.01.2026;-1440,00;Testi\n20.01.2026;-9,90;Kauppa\n",
    )
    .unwrap();
    h.approve_read(&csv);
    let path = csv.display().to_string();
    let info = h.ok(
        "inspect_csv_statement",
        json!({ "csvPath": path, "delimiter": null, "hasHeader": true }),
    );
    json!({ "req": {
            "csv_path": path, "mapping": info["suggested_mapping"], "bank_account": " 1910 ",
            "credit_account": "2990", "debit_account": "2990", "vat_debit_account": "1763",
            "vat_credit_account": "2939", "default_vat_rate": vat_rate, "rules": rules
    }})
}

#[test]
fn csv_preview_refuses_a_default_vat_rate_without_a_code() {
    let h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    h.create_ledger(&dir.path().join("alv.kirja"));
    let request = payroll_csv_request(&h, dir.path(), "25", json!([]));
    let err = h.err("preview_csv_statement", request);
    assert!(err.contains("Verokannalle 25 % ei ole ALV-koodia"), "{err}");
}

#[test]
fn csv_payments_settle_a_typed_payroll_voucher_once() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("palkat.kirja"));
    h.ok(
        "commit_voucher",
        json!({ "draft": payroll_voucher(&fy), "receiptPaths": [] }),
    );

    // Rows with VAT are purchases
    let with_vat = preview_payroll_csv_with(&h, dir.path(), "25.5", json!([]));
    assert_eq!(with_vat["matched_payroll_count"], 0);
    assert_eq!(with_vat["events"][0]["vat_rate"], "25.5");

    // An account from a keyword rule is kept, also when it is the default one
    let rules = json!([{ "keyword": "verohallinto", "contra_account": "2990" }]);
    let by_rule = preview_payroll_csv_with(&h, dir.path(), "0", rules);
    assert_eq!(by_rule["matched_payroll_count"], 1);
    assert_eq!(by_rule["events"][0]["target_account"], "2990");

    let preview = preview_payroll_csv(&h, dir.path());
    assert_eq!(preview["matched_payroll_count"], 2);
    let events = preview["events"].clone();
    let commit = json!({ "req": { "series_code": "MU", "events": events,
        "duplicate_choice": unasked(&h, &events) } });

    // Lines that do not add up to the payment are refused before anything is booked.
    let mut wrong = commit.clone();
    wrong["req"]["events"][0]["gross_amount"] = json!("438.21");
    h.err("commit_csv_events", wrong);
    assert_eq!(voucher_count(&h), 1);

    h.ok("commit_csv_events", commit.clone());
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let tax = snap["vouchers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["entry_date"] == "2026-02-12")
        .unwrap();
    let lines: Vec<_> = tax["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            [&l["account_code"], &l["side"], &l["amount"]].map(|v| v.as_str().unwrap().to_string())
        })
        .collect();
    assert_eq!(
        lines,
        [
            ["2921", "debit", "400.00"],
            ["2922", "debit", "38.20"],
            ["1910", "credit", "438.20"]
        ]
    );

    // The old preview is stale, and a new one finds nothing left to settle.
    let found = h.ok("commit_csv_events", commit.clone())["possible_duplicates"].clone();
    assert_eq!(found.as_array().unwrap().len(), 3);
    let mut again = commit;
    again["req"]["duplicate_choice"] =
        json!({ "ledger_path": snap["file_path"], "action": "book", "seen": found });
    assert!(h.err("commit_csv_events", again).contains("jo maksettu"));
    assert_eq!(voucher_count(&h), 4);
    assert_eq!(
        preview_payroll_csv(&h, dir.path())["matched_payroll_count"],
        0
    );
}

fn preview_csv(h: &Harness, csv: &Path, rows: &str) -> Value {
    std::fs::write(csv, format!("Pvm;Summa;Saaja;Viite\n{rows}")).unwrap();
    h.approve_read(csv);
    let path = csv.display().to_string();
    let info = h.ok(
        "inspect_csv_statement",
        json!({ "csvPath": path, "delimiter": null, "hasHeader": true }),
    );
    h.ok(
        "preview_csv_statement",
        json!({ "req": {
            "csv_path": path, "mapping": info["suggested_mapping"], "bank_account": "1910",
            "credit_account": "2990", "debit_account": "2990", "vat_debit_account": "1763",
            "vat_credit_account": "2939", "default_vat_rate": "0", "rules": []
        }}),
    )
}

#[test]
fn csv_import_messages_are_in_finnish() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    let csv = dir.path().join("tiliote.csv");
    let preview = preview_csv(
        &h,
        &csv,
        "31.12.2031;-10,00;Kauppa;\n;-5,00;Kauppa;\n32.1.2026;-5,00;Kauppa;\n\
         1.2.2026;0;Kauppa;\n1.2.2026;5,001;Kauppa;\n",
    );
    let reasons: Vec<_> = preview["skipped_rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["reason"].as_str().unwrap())
        .collect();
    assert_eq!(
        reasons,
        [
            "päivä puuttuu",
            "päivä '32.1.2026' ei kelpaa",
            "summa puuttuu tai on nolla",
            "summa '5,001' ei kelpaa"
        ]
    );

    let mut events = preview["events"].clone();
    let commit = |events: &Value| {
        json!({ "req": { "fiscal_year_id": fy, "series_code": "MU", "events": events,
                         "duplicate_choice": unasked(&h, events) } })
    };
    let err = h.err("commit_csv_events", commit(&events));
    assert!(
        err.starts_with("Rivi 2: Päivä 31.12.2031 ei ole tilikaudella "),
        "{err}"
    );
    assert!(
        err.ends_with("2026. Yhtään tapahtumaa ei kirjattu."),
        "{err}"
    );
    events[0]["description"] = json!(" ");
    let err = h.err("commit_csv_events", commit(&events));
    assert_eq!(err, "Rivi 2: Selite puuttuu.");
}

#[test]
fn csv_rows_that_look_booked_need_a_choice() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    h.create_ledger(&dir.path().join("a.kirja"));
    let csv = dir.path().join("tiliote.csv");
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let commit = |events: &Value, choice: Value| {
        let choice = if choice.is_null() {
            unasked(&h, events)
        } else {
            choice
        };
        h.ok(
            "commit_csv_events",
            json!({ "req": {
                "series_code": "MU", "bank_account": "1910",
                "events": events, "duplicate_choice": choice
            }}),
        )
    };
    let january = "10.01.2026;-20,00;Kahvila;\n20.01.2026;100,00;Asiakas;1234561\n";
    let first = preview_csv(&h, &csv, january);
    assert_eq!(first["possible_duplicate_count"], 0);
    // Edit what users edit: the account, the description, and the lines of the second row.
    let mut events = first["events"].clone();
    events[0]["target_account"] = json!("4000");
    events[0]["description"] = json!("Edustus");
    events[1]["source_account"] = json!("3000 + 2939");
    events[1]["target_account"] = json!("1910 + 6300");
    events[1]["lines"] = json!([
        { "account_code": "1910", "side": "debit", "amount": "100,00" },
        { "account_code": "3000", "side": "credit", "amount": "79,68" },
        { "account_code": "2939", "side": "credit", "amount": "20,32" }
    ]);
    let res = commit(&events, Value::Null);
    assert_eq!(res["vouchers_committed"], 2);
    // The same edited rows are recognized without the preview too.
    let res = commit(&events, Value::Null);
    assert_eq!(res["possible_duplicates"].as_array().unwrap().len(), 2);

    // January and February: the January rows are marked, and nothing is booked without a choice.
    let both = format!("{january}03.02.2026;-20,00;Kahvila;\n");
    let preview = preview_csv(&h, &csv, &both);
    assert_eq!(preview["possible_duplicate_count"], 2);
    assert_eq!(
        preview["events"][0]["possible_duplicate"]["voucher"],
        "MU-0001 (10.1.2026)"
    );
    assert_eq!(
        preview["events"][0]["possible_duplicate"]["voucher_description"],
        "Edustus"
    );
    assert!(preview["events"][2]["possible_duplicate"].is_null());
    let res = commit(&preview["events"], Value::Null);
    let seen = res["possible_duplicates"].clone();
    assert_eq!(seen.as_array().unwrap().len(), 2);
    assert_eq!(res["vouchers_committed"], 0);
    assert_eq!(voucher_count(&h), 2);

    // The preview had marked the first two.
    let choice = |action: &str, seen: &Value| json!({ "ledger_path": ledger, "action": action, "seen": seen, "left_out": [0, 1] });
    // The user was asked about another ledger.
    let mut other = choice("skip", &seen);
    other["ledger_path"] = json!("/muu/kopio.kirja");
    let e = h.err(
        "commit_csv_events",
        json!({ "req": { "series_code": "MU", "events": preview["events"], "duplicate_choice": other }}),
    );
    assert!(e.contains("Kirjanpito vaihtui"), "{e}");

    let res = commit(&preview["events"], choice("skip", &seen));
    assert_eq!(res["vouchers_committed"], 1);
    assert_eq!(res["duplicates_skipped"], 2);
    assert_eq!(voucher_count(&h), 3);

    // The marked vouchers are reversed after the question: the rows left out are not booked.
    let req = |events: &Value, choice: Value| json!({ "req": { "series_code": "MU", "bank_account": "1910", "events": events, "duplicate_choice": choice }});
    let coffee = preview_csv(&h, &csv, "05.04.2026;-3,00;Kahvila;\n")["events"].clone();
    assert_eq!(commit(&coffee, Value::Null)["vouchers_committed"], 1);
    let asked = commit(&coffee, Value::Null)["possible_duplicates"].clone();
    h.ok(
        "reverse_voucher",
        json!({ "ledgerPath": ledger, "voucherId": asked[0]["voucher_id"],
                "reversalDate": "2026-04-05", "customDescription": null }),
    );
    let e = h.err("commit_csv_events", req(&coffee, choice("skip", &asked)));
    assert!(e.contains("Yhtään tapahtumaa ei kirjattu"), "{e}");
    let booked_so_far = voucher_count(&h);

    // February was not among the ones the user saw, so the old choice does not cover it.
    let res = commit(&preview["events"], choice("book", &seen));
    assert_eq!(res["possible_duplicates"].as_array().unwrap().len(), 3);
    assert_eq!(voucher_count(&h), booked_so_far);
    let res = commit(
        &preview["events"],
        choice("book", &res["possible_duplicates"]),
    );
    assert_eq!(res["vouchers_committed"], 3);
    assert_eq!(voucher_count(&h), booked_so_far + 3);
}

/// A payment is booked, a payroll voucher makes it matchable, and the payment is reversed after the
/// preview marked it. Returns the ids of the fiscal year and the payment.
fn payment_before_payroll(h: &Harness, ledger: &Path) -> (String, Value) {
    let fy = h.create_ledger(ledger);
    let mut paid = draft(&fy, "2026-02-12", "Verohallinto", "438.20");
    paid["lines"] = json!([
        { "account_code": "2990", "side": "debit", "amount": "438.20",
          "description": null, "vat_code": null, "vat_rate": null, "vat_amount": null },
        { "account_code": "1910", "side": "credit", "amount": "438.20",
          "description": null, "vat_code": null, "vat_rate": null, "vat_amount": null }
    ]);
    let paid = h.ok(
        "commit_voucher",
        json!({ "draft": paid, "receiptPaths": [] }),
    );
    h.ok(
        "commit_voucher",
        json!({ "draft": payroll_voucher(&fy), "receiptPaths": [] }),
    );
    (fy, paid["id"].clone())
}

fn reverse(h: &Harness, voucher: &Value) {
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    h.ok(
        "reverse_voucher",
        json!({ "ledgerPath": ledger, "voucherId": voucher,
                "reversalDate": "2026-02-13", "customDescription": null }),
    );
}

#[test]
fn a_mark_that_is_gone_before_the_first_csv_booking_needs_a_new_preview() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let (_, paid) = payment_before_payroll(&h, &dir.path().join("a.kirja"));
    let csv = dir.path().join("tiliote.csv");
    let preview = || {
        let rows = "12.02.2026;-438,20;Verohallinto;\n13.02.2026;-5,00;Kahvila;\n";
        preview_csv(&h, &csv, rows)["events"].clone()
    };
    let req = |events: &Value, choice: Value| {
        json!({ "req": { "series_code": "MU", "bank_account": "1910",
                         "events": events, "duplicate_choice": choice }})
    };
    let events = preview();
    assert!(events[0]["possible_duplicate"].is_object());
    assert!(events[0]["matched_payroll"].is_null());
    let asked = h.ok("commit_csv_events", req(&events, unasked(&h, &events)));
    assert_eq!(asked["possible_duplicates"].as_array().unwrap().len(), 1);

    reverse(&h, &paid);
    for action in ["ask", "skip", "book"] {
        let mut choice = unasked(&h, &events);
        choice["action"] = json!(action);
        let e = h.err("commit_csv_events", req(&events, choice));
        assert!(e.contains("Esikatsele tiliote uudelleen"), "{e}");
    }
    // The marks can't be left out of the request.
    let mut without = req(&events, Value::Null);
    without["req"]
        .as_object_mut()
        .unwrap()
        .remove("duplicate_choice");
    h.err("commit_csv_events", without);
    assert_eq!(voucher_count(&h), 3);

    // The new preview settles the payroll liability.
    let events = preview();
    assert!(events[0]["matched_payroll"].is_object());
    let res = h.ok("commit_csv_events", req(&events, unasked(&h, &events)));
    assert_eq!(res["vouchers_committed"], 2);
}

fn camt_request(xml: &Path) -> Value {
    json!({ "xml_path": xml.display().to_string(), "bank_account": "1910",
            "default_contra": "2990", "rules": [] })
}

fn camt_booking(h: &Harness, request: &Value, preview: &Value, events: &Value) -> Value {
    let ledger = &h.ok("get_ledger_snapshot", json!({}))["file_path"];
    json!({ "req": {
        "bank_account": "1910", "events": events,
        "duplicate_choice": { "ledger_path": ledger, "action": "ask", "seen": [] },
        "camt": { "request": request, "plan_sha256": preview["plan_sha256"] }
    }})
}

#[test]
fn a_mark_that_is_gone_before_the_first_camt_booking_needs_a_new_preview() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let (fy, paid) = payment_before_payroll(&h, &dir.path().join("a.kirja"));
    let other = h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-13", "Kahvila", "5.00"), "receiptPaths": [] }),
    );
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    // The second payment has nothing to be matched to, so only its mark tells of the reversal.
    for (amount, date, voucher) in [
        ("438.20", "2026-02-12", &paid),
        ("5.00", "2026-02-13", &other["id"]),
    ] {
        let xml = dir.path().join(format!("{date}.xml"));
        std::fs::write(
            &xml,
            format!(
                r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Ntry><Amt Ccy="EUR">{amount}</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>{date}</Dt></BookgDt></Ntry></Stmt></BkToCstmrStmt></Document>"#
            ),
        )
        .unwrap();
        h.approve_read(&xml);
        let request = camt_request(&xml);
        let preview = h.ok("preview_camt_statement", json!({ "req": request }));
        let mark = &preview["events"][0]["possible_duplicate"];
        assert!(mark.is_object(), "{preview}");
        let seen = json!([mark]);
        reverse(&h, voucher);
        let before = voucher_count(&h);
        for action in ["ask", "skip", "book"] {
            let mut body = camt_booking(&h, &request, &preview, &preview["events"]);
            body["req"]["duplicate_choice"] =
                json!({ "ledger_path": ledger, "action": action, "seen": seen, "left_out": [0] });
            let e = h.err("commit_csv_events", body);
            assert!(e.contains("Esikatsele tiliote uudelleen"), "{e}");
        }
        assert_eq!(voucher_count(&h), before);
    }
}

#[test]
fn receipts_are_part_of_the_draft_the_user_approves_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let pdf = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, format!("%PDF-1.4 {name}")).unwrap();
        h.approve_read(&path);
        path.display().to_string()
    };
    let save = |id: &Value, version: &Value, receipts: Vec<String>| {
        json!({
            "draftId": id, "draftVersion": version, "receiptPaths": receipts,
            "input": {
                "fiscal_year_id": fy, "series_code": "MU", "entry_date": "2026-02-02",
                "description": "Luonnos", "reference": null, "corrects_voucher_id": null,
                "source": "desktop", "notes": null,
                "lines": draft(&fy, "2026-02-02", "x", "5.00")["lines"]
            }
        })
    };
    let shown = || h.ok("get_ledger_snapshot", json!({}))["staged_vouchers"][0]["draft"].clone();
    let saved = h.ok(
        "save_staged_voucher",
        save(&Value::Null, &Value::Null, vec![pdf("a.pdf")]),
    );
    assert_eq!(saved["updated_at"], shown()["updated_at"]);
    // The next save accepts the version of the last one, which attached receipts.
    let saved = h.ok(
        "save_staged_voucher",
        save(
            &saved["id"],
            &saved["updated_at"],
            vec![pdf("b.pdf"), pdf("c.pdf")],
        ),
    );
    assert_eq!(saved["updated_at"], shown()["updated_at"]);

    let attached = h.ok(
        "attach_staged_receipt_file",
        json!({ "stagedVoucherId": saved["id"], "filePath": pdf("d.pdf") }),
    );
    assert_eq!(attached["filename"], "d.pdf");
    assert_eq!(attached["draft_version"]["before"], saved["updated_at"]);
    assert_eq!(attached["draft_version"]["after"], shown()["updated_at"]);
    // Whoever has not seen the receipt can't approve or delete the draft.
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    h.err("commit_staged_voucher", approval(&h, &saved));
    h.err("delete_staged_voucher", approval(&h, &saved));
    let bulk = h.ok(
        "commit_all_staged_vouchers",
        json!({ "ledgerPath": ledger,
                "drafts": [{ "id": saved["id"], "updated_at": saved["updated_at"] }] }),
    );
    assert_eq!(bulk["refused"].as_array().unwrap().len(), 1);

    let seen = shown();
    let removed = h.ok(
        "delete_staged_receipt",
        json!({ "ledgerPath": ledger, "stagedReceiptId": attached["id"] }),
    );
    assert_eq!(removed["before"], seen["updated_at"]);
    h.err("commit_staged_voucher", approval(&h, &seen));
    let mut current = seen;
    current["updated_at"] = removed["after"].clone();
    h.ok("commit_staged_voucher", approval(&h, &current));
    assert_eq!(voucher_count(&h), 1);
}

#[test]
fn a_booked_payment_does_not_take_the_payroll_match_of_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    let csv = dir.path().join("tiliote.csv");
    let rows = "10.02.2026;-438,20;Verohallinto;\n12.02.2026;-438,20;Verohallinto;\n";
    // The first payment is booked before the payroll voucher.
    let mut events = preview_csv(&h, &csv, rows)["events"].clone();
    events.as_array_mut().unwrap().truncate(1);
    h.ok(
        "commit_csv_events",
        json!({ "req": { "series_code": "MU", "events": events,
                         "duplicate_choice": unasked(&h, &events) }}),
    );
    h.ok(
        "commit_voucher",
        json!({ "draft": payroll_voucher(&fy), "receiptPaths": [] }),
    );
    let preview = preview_csv(&h, &csv, rows);
    assert!(preview["events"][0]["possible_duplicate"].is_object());
    assert!(preview["events"][0]["matched_payroll"].is_null());
    assert!(preview["events"][1]["matched_payroll"].is_object());
}

#[test]
fn skipping_a_payment_that_was_booked_after_the_preview_needs_a_new_preview() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    let csv = dir.path().join("tiliote.csv");
    h.ok(
        "commit_voucher",
        json!({ "draft": payroll_voucher(&fy), "receiptPaths": [] }),
    );
    let rows = "12.02.2026;-438,20;Verohallinto;\n13.02.2026;-438,20;Verohallinto;\n";
    let events = preview_csv(&h, &csv, rows)["events"].clone();
    assert!(events[0]["matched_payroll"].is_object(), "{events}");
    assert!(events[1]["matched_payroll"].is_null());
    let req = |events: &Value, choice: &Value| {
        json!({ "req": { "series_code": "MU", "bank_account": "1910",
                         "events": events, "duplicate_choice": choice }})
    };

    // Another program books the matched payment to another account.
    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-12", "Verot", "438.20"), "receiptPaths": [] }),
    );
    let mut choice = unasked(&h, &events);
    let asked = h.ok("commit_csv_events", req(&events, &choice));
    assert_eq!(asked["possible_duplicates"].as_array().unwrap().len(), 1);
    choice["seen"] = asked["possible_duplicates"].clone();
    choice["action"] = json!("skip");
    let e = h.err("commit_csv_events", req(&events, &choice));
    assert!(e.contains("Esikatsele tiliote uudelleen"), "{e}");
    assert_eq!(voucher_count(&h), 2);

    // The new preview gives the match to the payment that is left.
    let events = preview_csv(&h, &csv, rows)["events"].clone();
    assert!(events[1]["matched_payroll"].is_object());
    let mut choice = unasked(&h, &events);
    choice["action"] = json!("skip");
    let res = h.ok("commit_csv_events", req(&events, &choice));
    assert_eq!(res["vouchers_committed"], 1);
}

#[test]
fn csv_event_lines_can_be_edited_before_booking() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("palkat.kirja"));
    h.ok(
        "commit_voucher",
        json!({ "draft": payroll_voucher(&fy), "receiptPaths": [] }),
    );
    let events = preview_payroll_csv(&h, dir.path())["events"].clone();
    let lines_of = |event: &Value| h.ok("get_csv_event_lines", json!({ "event": event }));
    let commit = |event: &Value| {
        json!({ "req": { "series_code": "MU", "events": [event],
                         "duplicate_choice": unasked(&h, &json!([event])) } })
    };

    // The editor starts from the lines that would be booked, also for a payroll payment.
    let payroll = lines_of(&events[0]);
    assert_eq!(payroll[1]["account_code"], "2922");
    assert_eq!(payroll[2]["amount"], "438.20");

    // 9.90 is split into 7.89 + 2.01 of VAT. 2.01 is also 25.5 % of 7.89.
    let mut event = events[2].clone();
    event["vat_rate"] = json!("25.5");
    event["vat_account"] = json!("1763");
    let mut lines = lines_of(&event);
    assert_eq!(lines[0]["amount"], "7.89");
    assert_eq!(lines[0]["vat_amount"], "2.01");
    let vat_code = lines[0]["vat_code"].clone();
    assert!(vat_code.is_string());

    // A rate without a VAT code is refused, also on an edited line, with the purchase codes.
    let refused = "Rivi 4: Verokannalle 25 % ei ole ALV-koodia. Mahdolliset verokannat: \
                   25,5 % (OSTO255), 13,5 % (OSTO135), 10 % (OSTO10), 0 %.";
    let mut uncoded = event.clone();
    uncoded["vat_rate"] = json!("25");
    assert_eq!(
        h.err("get_csv_event_lines", json!({ "event": uncoded })),
        refused
    );
    let vouchers = voucher_count(&h);
    assert_eq!(h.err("commit_csv_events", commit(&uncoded)), refused);
    uncoded["lines"] = lines.clone();
    uncoded["lines"][0]["vat_code"] = Value::Null;
    uncoded["lines"][0]["vat_rate"] = json!("25");
    assert_eq!(h.err("commit_csv_events", commit(&uncoded)), refused);
    assert_eq!(voucher_count(&h), vouchers);
    // With only a valid rate, the line gets its code.
    uncoded["lines"][0]["vat_rate"] = json!("25.5");
    assert_eq!(lines_of(&uncoded)[0]["vat_code"], vat_code);

    // Move part of the purchase to another account, without VAT.
    lines[0]["amount"] = json!("4,00");
    lines[1]["amount"] = json!("1,02");
    lines.as_array_mut().unwrap().push(json!({
        "account_code": "6300", "side": "debit", "amount": "4,80", "description": "Muu", "vat_code": null
    }));
    event["lines"] = lines;
    let before = voucher_count(&h);
    assert!(h.err("commit_csv_events", commit(&event)).contains("Rivi "));
    event["lines"][3]["amount"] = json!("x");
    assert!(h
        .err("commit_csv_events", commit(&event))
        .contains("vientirivi 4"));
    event["lines"][3]["amount"] = json!("4,88");
    let mut with_match = event.clone();
    with_match["matched_payroll"] = events[0]["matched_payroll"].clone();
    h.err("commit_csv_events", commit(&with_match));
    assert_eq!(voucher_count(&h), before);

    h.ok("commit_csv_events", commit(&event));
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let booked = snap["vouchers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["entry_date"] == "2026-01-20")
        .unwrap();
    assert_eq!(booked["lines"].as_array().unwrap().len(), 4);
    assert_eq!(booked["lines"][0]["amount"], "4.00");
    assert_eq!(booked["lines"][0]["vat_code"], vat_code);
    // Computed again from the edited amount
    assert_eq!(booked["lines"][0]["vat_amount"], "1.02");
    assert_eq!(booked["lines"][3]["amount"], "4.88");
    assert_eq!(booked["lines"][3]["description"], "Muu");
}

#[test]
fn camt_payment_is_split_over_the_payroll_liabilities() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("palkat.kirja"));
    h.ok(
        "commit_voucher",
        json!({ "draft": payroll_voucher(&fy), "receiptPaths": [] }),
    );
    let xml = dir.path().join("tiliote.xml");
    std::fs::write(
        &xml,
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Acct><Id><IBAN>FI2112345600000785</IBAN></Id></Acct>
<Ntry><Amt Ccy="EUR">438.20</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-02-12</Dt></BookgDt></Ntry></Stmt></BkToCstmrStmt></Document>"#,
    )
    .unwrap();
    h.approve_read(&xml);
    let mut request = camt_request(&xml);
    request["bank_account"] = json!(" 1910 ");
    let preview = || h.ok("preview_camt_statement", json!({ "req": request }));
    // An account from a keyword rule is not replaced, unless the match debits it
    for (account, matches) in [("4000", 0), ("2990", 0), ("2921", 1)] {
        let mut by_rule = request.clone();
        by_rule["rules"] = json!([{ "keyword": "pankkitapahtuma", "contra_account": account }]);
        let res = h.ok("preview_camt_statement", json!({ "req": by_rule }));
        assert_eq!(res["matched_payroll_count"], matches);
    }
    let first = preview();
    assert_eq!(voucher_count(&h), 1);
    let booking = |shown: &Value| camt_booking(&h, &request, shown, &shown["events"]);
    let refused = |body: Value| {
        let before = voucher_count(&h);
        let e = h.err("commit_csv_events", body);
        assert!(e.contains("Esikatsele tiliote uudelleen"), "{e}");
        assert_eq!(voucher_count(&h), before);
    };
    // The postings are no longer those of the preview
    let mut stale = booking(&first);
    stale["req"]["camt"]["plan_sha256"] = json!("0".repeat(64));
    refused(stale);
    // A file that wasn't chosen in the dialog is not read
    let mut other = booking(&first);
    other["req"]["camt"]["request"]["xml_path"] = json!("/etc/hostname");
    h.err("commit_csv_events", other);
    let res = h.ok("commit_csv_events", booking(&first));
    assert_eq!(res["vouchers_committed"], 1);
    assert_eq!(res["first_voucher"], "MU-0002");
    let snap = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snap["account_summaries"]["2921"]["balance"], "0.00");
    assert_eq!(snap["account_summaries"]["2922"]["balance"], "0.00");
    // The liability has been settled since that preview, so it is not booked to 2990 instead
    refused(booking(&first));

    // A new preview marks the payment, and booking it again needs a choice.
    let marked = preview();
    assert_eq!(marked["matched_payroll_count"], 0);
    let seen = json!([marked["events"][0]["possible_duplicate"]]);
    assert_eq!(seen[0]["voucher"], "MU-0002 (12.2.2026)");
    let res = h.ok("commit_csv_events", booking(&marked));
    assert_eq!(res["possible_duplicates"], seen);
    assert_eq!(res["vouchers_committed"], 0);
    let choose = |action: &str| {
        let mut body = booking(&marked);
        body["req"]["duplicate_choice"] = json!({ "ledger_path": snap["file_path"], "action": action, "seen": seen, "left_out": [0] });
        body
    };
    // The choice holds only for the statement it was asked about, and the file has a new entry.
    let original = std::fs::read_to_string(&xml).unwrap();
    let entry = r#"<Ntry><Amt Ccy="EUR">7.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-02-13</Dt></BookgDt></Ntry></Stmt>"#;
    std::fs::write(&xml, original.replace("</Stmt>", entry)).unwrap();
    refused(choose("skip"));
    std::fs::write(&xml, original).unwrap();
    let res = h.ok("commit_csv_events", choose("skip"));
    assert_eq!(res["vouchers_committed"], 0);
    assert_eq!(res["duplicates_skipped"], 1);
    assert_eq!(res["possible_duplicates"], json!([]));
    assert_eq!(voucher_count(&h), 2);
    let res = h.ok("commit_csv_events", choose("book"));
    assert_eq!(res["vouchers_committed"], 1);
    assert_eq!(voucher_count(&h), 3);
}

#[test]
fn statement_rows_go_to_the_fiscal_year_of_their_date() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let first = h.create_ledger(&dir.path().join("a.kirja"));
    let opened = h.ok(
        "start_new_fiscal_year",
        json!({ "req": {
            "name": "Tilikausi 2027", "start_date": "2027-01-01", "end_date": "2027-12-31",
            "carry_forward_from_fy_id": null, "opening_series_code": null
        } }),
    );
    let years = opened["snapshot"]["fiscal_years"].as_array().unwrap();
    let second = years.iter().find(|y| y["id"] != first).unwrap()["id"].clone();
    let xml = dir.path().join("tiliote.xml");
    let entry = |day: &str| {
        format!(
            r#"<Ntry><Amt Ccy="EUR">5.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts><BookgDt><Dt>{day}</Dt></BookgDt></Ntry>"#
        )
    };
    std::fs::write(
        &xml,
        format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>{}{}</Stmt></BkToCstmrStmt></Document>"#,
            entry("2026-12-30"),
            entry("2027-01-02")
        ),
    )
    .unwrap();
    h.approve_read(&xml);
    let request = camt_request(&xml);
    let csv = "31.12.2026;-6,00;Kauppa;\n03.01.2027;-6,00;Kauppa;\n";
    let csv = preview_csv(&h, &dir.path().join("tiliote.csv"), csv)["events"].clone();
    let camt = h.ok("preview_camt_statement", json!({ "req": request }));
    for body in [
        camt_booking(&h, &request, &camt, &camt["events"]),
        json!({ "req": { "series_code": "MU", "bank_account": "1910", "events": csv,
                         "duplicate_choice": unasked(&h, &csv) }}),
    ] {
        let events = &body["req"]["events"];
        assert!(
            events[0]["blocked"].is_null() && events[1]["blocked"].is_null(),
            "{events}"
        );
        let res = h.ok("commit_csv_events", body);
        assert_eq!(res["vouchers_committed"], 2);
        // Each year has its own numbers, so there is no range to show.
        assert!(res["first_voucher"].is_null(), "{res}");
    }
    let count = |id: &Value| {
        let snap = h.ok("select_fiscal_year", json!({ "fiscalYearId": id }));
        snap["vouchers"].as_array().unwrap().len()
    };
    assert_eq!((count(&json!(first)), count(&second)), (2, 2));

    // A row of a locked year is marked, and nothing of the statement is booked.
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    h.ok(
        "lock_fiscal_year",
        json!({ "ledgerPath": ledger, "fiscalYearId": first }),
    );
    let rows = "29.12.2026;-7,00;Kauppa;\n04.01.2027;-7,00;Kauppa;\n01.02.2028;-7,00;Kauppa;\n";
    let events = preview_csv(&h, &dir.path().join("tiliote.csv"), rows)["events"].clone();
    assert!(
        events[0]["blocked"].as_str().unwrap().contains("lukittu"),
        "{events}"
    );
    assert!(events[1]["blocked"].is_null(), "{events}");
    assert!(events[2]["blocked"].is_string(), "{events}");
    let body = |events: &Value| {
        json!({ "req": { "series_code": "MU", "bank_account": "1910", "events": events,
                         "duplicate_choice": unasked(&h, events) }})
    };
    h.err("commit_csv_events", body(&events));
    assert_eq!(count(&second), 2);
    h.ok("commit_csv_events", body(&json!([events[1]])));
}

#[test]
fn a_partial_payment_of_a_reversed_sale_is_marked_and_refused() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    let saved = h.ok(
        "save_invoice_draft",
        json!({ "req": {
            "invoice_id": null, "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
            "kind": "invoice", "credits_invoice_id": null, "issue_date": "2026-02-01",
            "due_date": "2026-02-15", "payment_terms_days": 14, "reference_format": "fi",
            "receivable_account_code": "1701", "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "100.00",
                "vat_code": "ALV255", "vat_rate": "25.5", "account_code": "3000"
            }]
        } }),
    );
    let mut args = finalization(&h, &saved["invoice"]["id"]);
    args["bookingMode"] = json!("commit");
    let sale = h.ok("finalize_invoice_cmd", args);
    let reference = sale["invoice"]["reference_number"].as_str().unwrap();
    let csv = dir.path().join("tiliote.csv");
    let preview = |date: &str| {
        let rows = format!("{date};50,00;Asiakas;{reference}\n");
        preview_csv(&h, &csv, &rows)["events"].clone()
    };
    let commit = |events: &Value| {
        json!({ "req": { "series_code": "MU", "bank_account": "1910",
                         "events": events, "duplicate_choice": unasked(&h, events) }})
    };
    // Part of the payment is booked against the receivable, and the invoice stays open.
    let events = preview("10.02.2026");
    assert!(events[0]["blocked"].is_null(), "{events}");
    let res = h.ok("commit_csv_events", commit(&events));
    assert_eq!(res["vouchers_committed"], 1);
    assert_eq!(res["invoices_reconciled"], 0);

    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    h.ok(
        "reverse_voucher",
        json!({ "ledgerPath": ledger, "voucherId": sale["invoice"]["voucher_id"],
                "reversalDate": "2026-02-20", "customDescription": null }),
    );
    let mut events = preview("21.02.2026");
    let reason = events[0]["blocked"].as_str().unwrap().to_string();
    assert!(reason.contains("on peruttu"), "{reason}");
    let before = voucher_count(&h);
    let e = h.err("commit_csv_events", commit(&events));
    assert!(e.contains(&reason), "{e}");
    assert_eq!(voucher_count(&h), before);
    // Another account is the user's own choice.
    events[0]["source_account"] = json!("2990");
    h.ok("commit_csv_events", commit(&events));
}

#[test]
fn a_preview_marks_the_rows_that_booking_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    h.ok(
        "lock_vat_period",
        json!({ "ledgerPath": ledger, "fiscalYearId": fy, "startDate": "2026-01-01",
                "endDate": "2026-01-31", "expectedVatPayable": "0.00" }),
    );
    let rows = "10.02.2026;-5,00;Kahvila;\n31.12.2025;-6,00;Kauppa;\n10.01.2026;-7,00;Kioski;\n";
    let preview = preview_csv(&h, &dir.path().join("tiliote.csv"), rows);
    let events = preview["events"].as_array().unwrap();
    assert!(events[0]["blocked"].is_null(), "{preview}");
    let commit = |events: &Value| {
        json!({ "req": { "series_code": "MU", "bank_account": "1910",
                         "events": events, "duplicate_choice": unasked(&h, events) }})
    };
    // Booking refuses the same rows for the same reason, also if only one of them is there.
    for event in &events[1..] {
        let reason = event["blocked"].as_str().unwrap();
        let e = h.err("commit_csv_events", commit(&json!([events[0], event])));
        assert!(e.contains(reason), "{e} / {reason}");
    }
    assert_eq!(voucher_count(&h), 0);
    h.ok("commit_csv_events", commit(&json!([events[0]])));

    let xml = dir.path().join("tiliote.xml");
    std::fs::write(
        &xml,
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Ntry><Amt Ccy="EUR">8.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-02-12</Dt></BookgDt></Ntry></Stmt></BkToCstmrStmt></Document>"#,
    )
    .unwrap();
    h.approve_read(&xml);
    let mut request = camt_request(&xml);
    request["default_contra"] = json!("9999");
    let preview = h.ok("preview_camt_statement", json!({ "req": request }));
    let reason = preview["events"][0]["blocked"].as_str().unwrap();
    assert!(reason.contains("9999"), "{reason}");
    // The user can choose an account instead. The preview is still that of the file.
    let mut event = preview["events"][0].clone();
    event["target_account"] = json!("4000");
    h.ok(
        "commit_csv_events",
        camt_booking(&h, &request, &preview, &json!([event])),
    );
}

#[test]
fn rows_of_a_camt_statement_can_be_edited_and_removed_before_booking() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    h.create_ledger(&dir.path().join("a.kirja"));
    let xml = dir.path().join("tiliote.xml");
    let entry = |amount: &str, currency: &str, day: &str| {
        format!(
            r#"<Ntry><Amt Ccy="{currency}">{amount}</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-02-{day}</Dt></BookgDt></Ntry>"#
        )
    };
    std::fs::write(
        &xml,
        format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
{}{}{}</Stmt></BkToCstmrStmt></Document>"#,
            entry("10.00", "EUR", "10"),
            entry("20.00", "EUR", "11"),
            entry("30.00", "USD", "12"),
        ),
    )
    .unwrap();
    let request = camt_request(&xml);
    h.err("preview_camt_statement", json!({ "req": request }));
    h.approve_read(&xml);
    let preview = h.ok("preview_camt_statement", json!({ "req": request }));
    let events = preview["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["target_account"], "2990");
    assert_eq!(preview["skipped_rows"][0]["row_number"], 3);
    let mut edited = events[1].clone();
    edited["target_account"] = json!("4000");
    edited["description"] = json!("Tarvikkeita");
    let res = h.ok(
        "commit_csv_events",
        camt_booking(&h, &request, &preview, &json!([edited])),
    );
    assert_eq!(res["vouchers_committed"], 1);
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let booked = &snap["vouchers"][0];
    assert_eq!(booked["description"], "Tarvikkeita");
    assert_eq!(booked["lines"][0]["account_code"], "4000");
    assert_eq!(booked["lines"][0]["amount"], "20.00");
}

#[test]
fn bulk_approval_reports_a_draft_refused_after_others_were_booked() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let v = h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-02-01", "Tarvikkeet", "12.40"), "receiptPaths": [] }),
    );
    let mut lines = v["lines"].clone();
    for l in lines.as_array_mut().unwrap() {
        l["side"] = json!(if l["side"] == "debit" {
            "credit"
        } else {
            "debit"
        });
    }
    let stage = |date: &str, corrects: &Value| {
        h.ok(
            "save_staged_voucher",
            json!({
                "draftId": null,
                "input": {
                    "fiscal_year_id": fy, "series_code": "MU", "entry_date": date,
                    "description": format!("Luonnos {date}"), "reference": null,
                    "corrects_voucher_id": corrects, "source": "mcp", "notes": null, "lines": lines
                },
                "receiptPaths": []
            }),
        );
    };
    stage("2026-02-02", &v["id"]);
    stage("2026-02-03", &v["id"]);
    stage("2026-02-04", &Value::Null);

    let res = h.ok("commit_all_staged_vouchers", ready_drafts(&h));
    assert_eq!(res["committed"].as_array().unwrap().len(), 2);
    assert_eq!(res["refused"].as_array().unwrap().len(), 1);
    assert_eq!(res["refused"][0]["entry_date"], "2026-02-03");
    let error = res["refused"][0]["error"].as_str().unwrap();
    assert!(error.contains("on jo peruttu"), "{error}");
    assert_eq!(voucher_count(&h), 3);
}

#[test]
fn vat_warnings_are_given_before_booking_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let mut d = draft(&fy, "2026-02-01", "Ostos", "100.00");
    d["lines"][0]["vat_code"] = json!("OSTO255");
    d["lines"][0]["vat_rate"] = json!("25.5");
    d["lines"][0]["vat_amount"] = json!("25.50");
    let body = json!({ "ledgerPath": ledger, "draft": d, "draftId": null });
    let expected = json!([
        "Vähennettävä ALV on ALV-koodien mukaan 25,50 €, mutta ALV-tileille on kirjattu 0,00 €."
    ]);
    assert_eq!(h.ok("check_voucher_vat", body.clone()), expected);
    let err = h.err(
        "check_voucher_vat",
        json!({ "ledgerPath": "/muu/kopio.kirja", "draft": d, "draftId": null }),
    );
    assert!(err.contains("Kirjanpito vaihtui"), "{err}");

    let mut input = d.clone();
    input["source"] = json!("mcp");
    input["notes"] = Value::Null;
    h.ok(
        "save_staged_voucher",
        json!({ "ledgerPath": ledger, "draftId": null, "draftVersion": null, "input": input,
                "receiptPaths": [] }),
    );
    let item = h.ok("get_ledger_snapshot", json!({}))["staged_vouchers"][0].clone();
    assert_eq!(item["vat_warnings"], expected);
    assert_eq!(item["validation_error"], Value::Null);

    let mut body = body;
    body["receiptPaths"] = json!([]);
    h.ok("commit_voucher", body);
    let report = h.ok("check_integrity", json!({}));
    assert_eq!(report["ok"], true);
    assert_eq!(report["warnings"].as_array().unwrap().len(), 1);

    let event = |lines: Value| {
        json!({
            "row_number": 3, "transaction_label": "Tilisiirto", "direction": "DBIT",
            "entry_date": "2026-02-05", "gross_amount": "125,50", "vat_rate": "25,5",
            "vat_code": null, "source_account": "1910", "target_account": "4000",
            "vat_account": "1763", "description": "Ostos", "reference": null,
            "matched_invoice_id": null, "lines": lines
        })
    };
    let edited = json!([
        { "account_code": "4000", "side": "debit", "amount": "125,50", "vat_code": "OSTO255" },
        { "account_code": "1910", "side": "credit", "amount": "125,50" }
    ]);
    let events = json!({ "events": [event(Value::Null), event(edited)] });
    assert_eq!(
        h.ok("check_csv_events_vat", events),
        json!(["Rivi 3: Vähennettävä ALV on ALV-koodien mukaan 32,00 €, mutta ALV-tileille on kirjattu 0,00 €."])
    );
    let mut old_rate = event(Value::Null);
    old_rate["vat_rate"] = json!("24");
    let warnings = h.ok("check_csv_events_vat", json!({ "events": [old_rate] }));
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .contains("24 % ei ollut voimassa 5.2.2026"),
        "{warnings}"
    );
}

#[test]
fn the_voucher_form_gets_vat_codes_amounts_and_lines_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let line = |account: &str, side: &str, amount: &str, code: Value| {
        json!({ "account_code": account, "side": side, "amount": amount, "vat_code": code,
                "vat_amount": null })
    };
    let vat = |line: Value, use_default: bool, date: Value| {
        let res = h.ok(
            "entry_line_vat",
            json!({ "ledgerPath": ledger, "line": line, "useDefaultCode": use_default,
                    "entryDate": date }),
        );
        json!([res["vat_code"], res["vat_rate"], res["vat_amount"]])
    };
    let null = Value::Null;
    let day = json!("2026-02-01");
    // The default code of the account, with the rate of the date.
    assert_eq!(
        vat(
            line("7800", "debit", "1 000,00", null.clone()),
            true,
            day.clone()
        ),
        json!(["OSTO135", "13.5", "135.00"])
    );
    assert_eq!(
        vat(
            line("7800", "debit", "", null.clone()),
            true,
            json!("2025-02-01")
        ),
        json!(["OSTO14", "14.0", null])
    );
    for account in ["1910", "7000H", "99999", "", "' OR 1=1"] {
        assert_eq!(
            vat(
                line(account, "debit", "10", null.clone()),
                true,
                day.clone()
            ),
            json!([null, null, null]),
            "{account}"
        );
    }
    // The code the user chose, also while the amount is not finished.
    assert_eq!(
        vat(
            line("4000", "credit", "100", json!("OSTO255")),
            false,
            null.clone()
        ),
        json!(["OSTO255", "25.5", "-25.50"])
    );
    assert_eq!(
        vat(
            line("4000", "debit", "1,2,", json!("OSTO255")),
            false,
            null.clone()
        ),
        json!(["OSTO255", "25.5", null])
    );

    let post = |line: &Value, others: Value, includes_vat: bool| {
        json!({ "ledgerPath": ledger, "line": line, "otherLines": others,
                "includesVat": includes_vat })
    };
    let gross = line("4000", "debit", "125,50", json!("OSTO255"));
    let bank = line("1910", "credit", "125,50", null.clone());
    let unfinished = line("", "credit", "", null.clone());
    let res = h.ok(
        "post_entry_line_vat",
        post(&gross, json!([bank, unfinished]), true),
    );
    assert_eq!(
        res,
        json!({ "amount": "100.00", "vat_amount": "25.50",
                "vat_lines": [{ "account_code": "1763", "side": "debit", "amount": "25.50" }] })
    );
    // Booked like that, there is nothing to warn about.
    let mut d = draft(&fy, "2026-02-01", "Ostos", "125.50");
    d["lines"][0]["amount"] = res["amount"].clone();
    d["lines"][0]["vat_code"] = json!("OSTO255");
    d["lines"][0]["vat_amount"] = res["vat_amount"].clone();
    let mut vat_line = d["lines"][1].clone();
    for key in ["account_code", "side", "amount"] {
        vat_line[key] = res["vat_lines"][0][key].clone();
    }
    d["lines"].as_array_mut().unwrap().push(vat_line);
    assert_eq!(
        h.ok(
            "check_voucher_vat",
            json!({ "ledgerPath": ledger, "draft": d, "draftId": null })
        ),
        json!([])
    );

    let net = line("4000", "debit", "100", json!("OSTO255"));
    let posted = line("1763", "debit", "25,50", null.clone());
    for (line, others, expected) in [
        (&net, json!([posted]), "on jo kirjattu"),
        (&bank, json!([]), "ALV-koodia"),
        (&unfinished, json!([]), "Kirjoita ensin riville summa"),
    ] {
        let err = h.err("post_entry_line_vat", post(line, others, false));
        assert!(err.contains(expected), "{err}");
    }
    let mut other_ledger = post(&net, json!([]), false);
    other_ledger["ledgerPath"] = json!("/muu/kopio.kirja");
    let err = h.err("post_entry_line_vat", other_ledger);
    assert!(err.contains("Kirjanpito vaihtui"), "{err}");

    // A VAT account that can't be used is refused before the line is added.
    let mut account = h.ok("get_ledger_snapshot", json!({}))["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["code"] == "1763")
        .unwrap()
        .clone();
    account["is_active"] = json!(false);
    let store = kirja_storage::LedgerStore::open(ledger.as_str().unwrap()).unwrap();
    store
        .update_account(&serde_json::from_value(account).unwrap())
        .unwrap();
    let err = h.err("post_entry_line_vat", post(&net, json!([]), false));
    assert!(err.contains("1763"), "{err}");
    // Outside VAT nothing is suggested.
    store
        .connection()
        .execute("UPDATE organization SET vat_registered = 0", [])
        .unwrap();
    assert_eq!(
        vat(line("7800", "debit", "10", null.clone()), true, day),
        json!([null, null, null])
    );
}

#[test]
fn a_sale_of_the_ended_year_is_booked_by_its_delivery_date_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    h.ok(
        "start_new_fiscal_year",
        json!({ "req": { "name": "2027", "start_date": "2027-01-01", "end_date": "2027-12-31" } }),
    );
    let next = h.ok("get_ledger_snapshot", json!({}))["active_fiscal_year_id"].clone();
    assert_ne!(next, json!(fy));
    let saved = h.ok(
        "save_invoice_draft",
        json!({ "req": {
            "fiscal_year_id": next, "buyer_name": "Asiakas Oy",
            "issue_date": "2027-01-10", "due_date": "2027-01-24", "payment_terms_days": 14,
            "delivery_date": "2026-12-20",
            "reference_format": "fi", "receivable_account_code": "1701",
            "lines": [{
                "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "100.00",
                "vat_code": "ALV255", "vat_rate": "25.5", "account_code": "3000"
            }]
        } }),
    );
    let id = &saved["invoice"]["id"];
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    let id_text = id.as_str().unwrap();
    assert_eq!(snapshot["invoice_delivery_years"], json!({ id_text: fy }));

    let mut request = finalization(&h, id);
    request["byDeliveryDate"] = json!(true);
    let done = h.ok("finalize_invoice_cmd", request);
    assert_eq!(done["snapshot"]["invoice_delivery_years"], json!({}));
    let ledger = kirja_storage::LedgerStore::open(dir.path().join("ipc.kirja")).unwrap();
    let voucher = done["invoice"]["voucher_id"].as_str().unwrap();
    let voucher = ledger.get_voucher(voucher).unwrap();
    assert_eq!(voucher.entry_date.to_string(), "2026-12-20");
}

#[test]
fn the_vat_rate_of_an_invoice_is_checked_against_its_delivery_date_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let save = |delivery: Value| {
        h.ok(
            "save_invoice_draft",
            json!({ "req": {
                "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
                "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
                "delivery_date": delivery,
                "reference_format": "fi", "receivable_account_code": "1701",
                "lines": [{
                    "description": "Ateria", "quantity": "1", "unit": "kpl",
                    "unit_price_net": "100.00", "vat_code": "ALV14", "vat_rate": "14",
                    "account_code": "3000"
                }]
            } }),
        );
    };
    save(json!("2025-12-20"));
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snapshot["invoice_vat_warnings"], json!({}));
    let late = snapshot["invoices"][0]["id"].clone();
    save(json!("2026-02-01"));
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    let warnings = snapshot["invoice_vat_warnings"].as_object().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(!warnings.contains_key(late.as_str().unwrap()));

    // Editing the voucher draft of the late invoice in F2 still uses its delivery date.
    let mut request = finalization(&h, &late);
    request["bookingMode"] = json!("stage");
    h.ok("finalize_invoice_cmd", request);
    let snapshot = h.ok("get_ledger_snapshot", json!({}));
    let item = &snapshot["staged_vouchers"][0];
    assert_eq!(item["vat_warnings"], json!([]));
    let check = |id: Value| {
        let body =
            json!({ "ledgerPath": snapshot["file_path"], "draft": item["draft"], "draftId": id });
        h.ok("check_voucher_vat", body).as_array().unwrap().len()
    };
    assert_eq!(check(item["draft"]["id"].clone()), 0);
    assert_eq!(check(Value::Null), 1);
}

#[test]
fn commands_without_an_open_ledger_fail_cleanly() {
    let h = Harness::new();
    for (cmd, body) in [
        ("get_ledger_snapshot", json!({})),
        ("check_integrity", json!({})),
        (
            "commit_all_staged_vouchers",
            json!({ "ledgerPath": "x", "drafts": [] }),
        ),
        (
            "delete_staged_voucher",
            json!({ "ledgerPath": "x", "stagedVoucherId": "x",
                    "draftVersion": "2026-01-01T00:00:00Z" }),
        ),
    ] {
        let e = h.err(cmd, body);
        assert!(!e.is_empty(), "{cmd}: empty error");
    }
    assert!(h.ok("take_pending_open_request", json!({})).is_null());
    assert_eq!(
        h.ok("get_app_info", json!({}))["version"],
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn invoice_with_a_purchase_vat_code_is_refused_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    for code in ["OSTO255", "EU-OSTO255"] {
        let error = h.err(
            "save_invoice_draft",
            json!({ "req": {
                "fiscal_year_id": fy, "buyer_name": "Asiakas Oy",
                "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
                "reference_format": "fi", "receivable_account_code": "1701",
                "lines": [{
                    "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                    "vat_code": code, "vat_rate": "25.5", "account_code": "3000"
                }]
            } }),
        );
        assert_eq!(
            error,
            format!("Rivin 1 ALV-koodi {code} on ostoille. Valitse myynnin ALV-koodi.")
        );
    }
}

#[test]
fn eu_service_invoice_needs_the_buyers_country_and_vat_id() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let countries = h.ok("list_countries", json!({}));
    assert_eq!(countries.as_array().unwrap().len(), 249);
    assert!(countries
        .as_array()
        .unwrap()
        .contains(&json!({ "code": "SE", "name": "Ruotsi", "is_eu": true })));

    let fy = h.create_ledger(&dir.path().join("ipc.kirja"));
    let save = |id: &Value, country: &str, vat_id: Value| {
        h.ok(
            "save_invoice_draft",
            json!({ "req": {
                "invoice_id": id, "fiscal_year_id": fy, "buyer_name": "Kund AB",
                "buyer_country": country, "buyer_vat_id": vat_id,
                "issue_date": "2026-02-01", "due_date": "2026-02-15", "payment_terms_days": 14,
                "reference_format": "fi", "receivable_account_code": "1701",
                "lines": [{
                    "description": "Työ", "quantity": "1", "unit": "kpl", "unit_price_net": "10.00",
                    "vat_code": "ALV0", "vat_rate": "0", "account_code": "3300"
                }]
            } }),
        )["invoice"]
            .clone()
    };
    let finalize = |id: &Value| h.invoke("finalize_invoice_cmd", finalization(&h, id));
    let id = save(&Value::Null, "FI", Value::Null)["id"].clone();
    let error = finalize(&id).unwrap_err();
    assert!(
        error.as_str().unwrap().contains("ostajan ALV-tunnus"),
        "{error}"
    );
    let invoice = save(&id, "SE", json!("SE 556677889901"));
    assert_eq!(invoice["buyer_vat_id"], "SE556677889901");
    assert_eq!(finalize(&id).unwrap()["invoice"]["status"], "issued");
}

#[test]
fn os_opened_captures_are_queued_approved_and_imported() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_a = dir.path().join("os-open-a.kirja");
    let ledger_b = dir.path().join("os-open-b.kirja");
    let h = Harness::new();
    h.create_ledger(&ledger_a);
    std::fs::write(&ledger_b, b"placeholder").unwrap();

    let make_capture = |name: &str| {
        let capture = kirja_capture::Capture {
            id: uuid::Uuid::new_v4(),
            captured_at: "2026-03-01T10:00:00+02:00".parse().unwrap(),
            date: Some(chrono::NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()),
            amount: Some(rust_decimal::Decimal::new(1500, 2)),
            description: Some("Lounas".into()),
            note: None,
            trip: None,
            receipts: vec![
                kirja_capture::CapturedReceipt::new("kuitti.pdf", b"%PDF-1.4".to_vec()).unwrap(),
            ],
        };
        let p = dir.path().join(name);
        std::fs::write(&p, capture.encode().unwrap()).unwrap();
        p
    };
    let kuitti_a = make_capture("a.kuitti");
    let kuitti_b = make_capture("b.kuitti");
    let kuitti_c = make_capture("c.kuitti");
    let kuitti_d = make_capture("d.kuitti");
    let ignored = dir.path().join("muu.txt");
    std::fs::write(&ignored, b"ignore").unwrap();

    // Two overlapping requests with distinct ledgers stay strictly paired in FIFO order.
    assert!(queue_os_open(
        h._app.handle(),
        [
            ignored,
            kuitti_a.clone(),
            ledger_a.clone(),
            kuitti_a.clone()
        ]
    ));
    assert!(queue_os_open(
        h._app.handle(),
        [ledger_b.clone(), kuitti_b.clone()]
    ));
    // Consecutive capture-only requests merge cleanly into one batch.
    assert!(queue_os_open(h._app.handle(), [kuitti_c.clone()]));
    assert!(queue_os_open(
        h._app.handle(),
        [kuitti_c.clone(), kuitti_d.clone()]
    ));

    let canon = |p: &Path| kirja_mcp::canonical_plain_path(p).display().to_string();

    assert_eq!(
        h.ok("take_pending_open_request", json!({})),
        json!({
            "ledger": canon(&ledger_a),
            "captures": [canon(&kuitti_a)],
        })
    );
    assert_eq!(
        h.ok("take_pending_open_request", json!({})),
        json!({
            "ledger": canon(&ledger_b),
            "captures": [canon(&kuitti_b)],
        })
    );
    assert_eq!(
        h.ok("take_pending_open_request", json!({})),
        json!({
            "ledger": Value::Null,
            "captures": [canon(&kuitti_c), canon(&kuitti_d)],
        })
    );
    assert!(h.ok("take_pending_open_request", json!({})).is_null());

    // All OS-opened .kuitti paths were approved for reading and import cleanly.
    let active = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let res = h.ok(
        "import_captures",
        json!({ "ledgerPath": active, "paths": [canon(&kuitti_a), canon(&kuitti_c)] }),
    );
    assert_eq!(res["imported"], 2, "{res}");
    assert_eq!(res["failures"], json!([]));
}

#[test]
fn update_check_reports_a_newer_release_and_opens_only_fixed_pages() {
    use crate::update_check::{test_server::serve, OPENED_URLS};

    let url = serve(
        200,
        r#"{"version":"99.1.0","published_at":"2026-12-22T08:00:00Z","security":true}"#,
    );
    let h = Harness::with_state(AppState {
        update_url: url,
        ..AppState::default()
    });
    let info = h.ok("check_for_update", json!({}));
    assert_eq!(info["update_available"], true);
    assert_eq!(info["latest_version"], "99.1.0");
    assert_eq!(info["current_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["published_at"], "2026-12-22");
    assert_eq!(info["security"], true);

    // A server error is reported, not a panic.
    let h = Harness::with_state(AppState {
        update_url: serve(503, "{}"),
        ..AppState::default()
    });
    assert!(!h.err("check_for_update", json!({})).is_empty());

    // The UI cannot choose the page: extra arguments are ignored.
    // Other tests may open the same pages at the same time.
    for (command, page) in [
        ("open_download_page", "https://kirjanpito.work/lataa"),
        ("open_gemma_terms", "https://ai.google.dev/gemma/terms"),
    ] {
        let count = || {
            let opened = OPENED_URLS.lock().unwrap();
            assert!(!opened.iter().any(|u| u.contains("example.invalid")));
            opened.iter().filter(|u| *u == page).count()
        };
        let before = count();
        h.ok(command, json!({ "url": "https://example.invalid/" }));
        assert!(count() > before, "{command} did not open {page}");
    }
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
    h.ok(
        "save_report_template",
        json!({ "template": { "name": "<b>Kuukausi</b>", "rows": [
            { "name": "Ostot", "source": "accounts", "items": "4000-4999", "turn_sign": true }
        ]}}),
    );
    let mut snap = h.ok("get_ledger_snapshot", json!({}));
    // The backend computes receivables as of today's date.
    snap["receivables"]["as_of"] = json!("2026-03-01");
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

// ---------------------------------------------------------------------------
// Backend for the website screenshots (src-tauri/ui-tests/screenshots)
// ---------------------------------------------------------------------------

/// Serves the real desktop commands over HTTP on 127.0.0.1 for the screenshot script, with
/// the demo ledger from `ui-tests/screenshots/demo-ledger.mjs` open. Runs until stdin closes,
/// and answers only requests with the caller's token. Only for `npm run screenshots`, never
/// part of the normal test run:
///
/// ```sh
/// KIRJA_SCREENSHOT_DIR=/path/to/demo KIRJA_SCREENSHOT_TOKEN=secret cargo test -p kirja-desktop --lib screenshot_backend -- --ignored --nocapture
/// ```
///
/// Paths in the demo folder are shown in the app as [`SCREENSHOT_HOME`], and the test binary
/// as an installed app, so the screenshots do not show where they were taken.
#[test]
#[ignore = "serves the screenshot backend until stdin closes; run by ui-tests/screenshots"]
fn screenshot_backend() {
    use std::io::{BufRead, BufReader, Read, Write};

    let Some(dir) = std::env::var_os("KIRJA_SCREENSHOT_DIR") else {
        eprintln!("KIRJA_SCREENSHOT_DIR is not set");
        return;
    };
    let dir = std::fs::canonicalize(dir).expect("KIRJA_SCREENSHOT_DIR exists");
    let token = std::env::var("KIRJA_SCREENSHOT_TOKEN").expect("KIRJA_SCREENSHOT_TOKEN is set");
    assert!(!token.is_empty(), "KIRJA_SCREENSHOT_TOKEN is empty");
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    });
    let real_dir = dir.display().to_string();
    let real_exe = std::env::current_exe().unwrap().display().to_string();
    let to_display = |s: String| {
        s.replace(&real_exe, SCREENSHOT_EXE)
            .replace(&real_dir, SCREENSHOT_HOME)
    };
    let to_real = |s: String| s.replace(SCREENSHOT_HOME, &real_dir);

    let h = Harness::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    println!(
        "KIRJA_SCREENSHOT_BACKEND=http://{}",
        listener.local_addr().unwrap()
    );
    std::io::stdout().flush().unwrap();

    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut reader = BufReader::new(&mut stream);
        let mut len = 0usize;
        let mut authorized = false;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap_or(0);
            }
            if let Some((name, value)) = line.split_once(':') {
                authorized |=
                    name.eq_ignore_ascii_case("x-kirja-token") && value.trim() == token.as_str();
            }
        }
        if !authorized {
            let _ = write!(
                stream,
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            continue;
        }
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).is_err() {
            continue;
        }
        let req: Value = serde_json::from_str(&to_real(String::from_utf8_lossy(&body).into()))
            .unwrap_or(Value::Null);
        let cmd = req["cmd"].as_str().unwrap_or_default();
        let args = req["args"].clone();
        let reply = match cmd {
            // What the native dialogs do when the user picks a file.
            "__approve" => {
                let path = Path::new(args["path"].as_str().unwrap_or_default());
                // Only files directly in the demo folder, and no links out of it.
                if path.parent() != Some(dir.as_path())
                    || path.file_name().is_none()
                    || path.is_symlink()
                {
                    eprintln!("screenshot backend: refused {}", path.display());
                } else if args["write"].as_bool().unwrap_or(false) {
                    h.approve_write(path);
                } else {
                    h.approve_read(path);
                }
                json!({ "ok": null })
            }
            _ => match h.invoke(cmd, args) {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "err": e }),
            },
        };
        let out = to_display(reply.to_string());
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
            out.len()
        );
    }
}

const SCREENSHOT_HOME: &str = "/Users/matti/Documents/kirjanpito";
const SCREENSHOT_EXE: &str = "/Applications/kirja.app/Contents/MacOS/kirja-desktop";

fn travel_claim() -> Value {
    json!({
        "traveller": "Testi Matkaaja", "purpose": "Asiakastapaaminen",
        "destination": "Esimerkkikatu 1, Tampere", "route": "", "transport": "Oma auto",
        "start_date": "2026-03-03", "start_time": "8.00",
        "end_date": "2026-03-04", "end_time": "12.00",
        "kilometres": "120,5", "passengers": "1",
        "per_diem": true, "free_meals": ["2", ""],
        "costs": [{ "description": "Hotelli", "amount": "113,50" }]
    })
}

#[test]
fn a_travel_claim_becomes_a_draft_with_its_pdf_and_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    h.create_ledger(&dir.path().join("ipc.kirja"));
    let accounts = h.ok(
        "travel_claim_accounts",
        json!({ "ledgerPath": h.ok("get_ledger_snapshot", json!({}))["file_path"] }),
    );
    assert_eq!(
        accounts,
        json!({ "allowances": "7810", "costs": "7800", "payable": "2960" })
    );

    let calculation = h.ok("calculate_travel_claim", json!({ "claim": travel_claim() }));
    assert_eq!(calculation["car"]["amount"], "66.28");
    assert_eq!(calculation["passengers"]["amount"], "4.82");
    assert_eq!(calculation["days"][0]["kind"], "full");
    assert_eq!(calculation["days"][0]["is_halved"], true);
    assert_eq!(calculation["days"][1]["amount"], "25.00");
    assert_eq!(calculation["total"], "236.60");
    let mut unfinished = travel_claim();
    unfinished["end_time"] = "".into();
    assert_eq!(
        h.err("calculate_travel_claim", json!({ "claim": unfinished })),
        "Matkan loppu: kellonaika puuttuu."
    );

    let receipt = dir.path().join("hotelli.pdf");
    std::fs::write(&receipt, b"%PDF-1.4").unwrap();
    let body = json!({
        "claim": travel_claim(),
        "booking": {
            "allowance_account": "7810", "cost_account": "7800", "payable_account": "2960",
            "cost_vat_codes": ["OSTO135"]
        },
        "receiptPaths": [receipt]
    });
    // The file must come from the dialog, and nothing is saved without it.
    h.err("save_travel_claim", body.clone());
    h.approve_read(&receipt);
    let mut other = body.clone();
    other["ledgerPath"] = "/muu/kirjanpito.kirja".into();
    h.err("save_travel_claim", other);
    let snap = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snap["staged_vouchers"], json!([]));

    let draft = h.ok("save_travel_claim", body);
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let item = &snap["staged_vouchers"][0];
    assert_eq!(item["draft"]["id"], draft["id"]);
    assert_eq!(item["validation_error"], Value::Null);
    assert_eq!(item["vat_warnings"], json!([]));
    assert_eq!(item["total_credit"], "236.60");
    let receipts = &snap["staged_voucher_receipts"][draft["id"].as_str().unwrap()];
    let mut names: Vec<&str> = receipts
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["filename"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["hotelli.pdf", "matkalasku-2026-03-03.pdf"]);
    h.ok("commit_staged_voucher", approval(&h, &item["draft"]));
    assert_eq!(voucher_count(&h), 1);
}

#[test]
fn a_trip_from_the_phone_becomes_a_travel_claim_draft() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    h.create_ledger(&dir.path().join("ipc.kirja"));
    let trip: kirja_core::TravelClaimInput = serde_json::from_value(travel_claim()).unwrap();
    let capture = kirja_capture::Capture {
        id: uuid::Uuid::new_v4(),
        captured_at: chrono::DateTime::parse_from_rfc3339("2026-03-05T12:00:00+02:00").unwrap(),
        date: None,
        amount: None,
        description: None,
        note: None,
        trip: Some(trip.parse().unwrap()),
        receipts: vec![],
    };
    let path = dir.path().join("matka.kuitti");
    std::fs::write(&path, capture.encode().unwrap()).unwrap();
    h.approve_read(&path);
    let ledger = h.ok("get_ledger_snapshot", json!({}))["file_path"].clone();
    let body = json!({ "ledgerPath": ledger, "paths": [path] });
    assert_eq!(h.ok("import_captures", body.clone())["imported"], 1);
    assert_eq!(h.ok("import_captures", body)["already_imported"], 1);

    let snap = h.ok("get_ledger_snapshot", json!({}));
    let drafts = snap["staged_vouchers"].as_array().unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0]["validation_error"], Value::Null);
    assert_eq!(drafts[0]["total_credit"], "236.60");
    let draft = &drafts[0]["draft"];
    let description = draft["description"].as_str().unwrap();
    assert!(description.starts_with("Matkalasku 3.3.2026"));
    let receipts = &snap["staged_voucher_receipts"][draft["id"].as_str().unwrap()];
    assert_eq!(receipts.as_array().unwrap().len(), 1);
    assert_eq!(receipts[0]["filename"], "matkalasku-2026-03-03.pdf");
}

#[test]
fn bank_rows_get_the_account_and_vat_of_an_earlier_voucher() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    let commit = |d: Value| h.ok("commit_voucher", json!({ "draft": d, "receiptPaths": [] }));
    let mut phone = draft(&fy, "2026-01-10", "Elisa Oyj — Lasku 1", "100.00");
    let line = |account: &str, side: &str, amount: &str| {
        json!({ "account_code": account, "side": side, "amount": amount, "description": null,
                "vat_code": null, "vat_rate": null, "vat_amount": null })
    };
    phone["lines"][0]["vat_code"] = json!("OSTO255");
    phone["lines"][0]["vat_rate"] = json!("25.5");
    phone["lines"][0]["vat_amount"] = json!("25.50");
    phone["lines"][1]["amount"] = json!("125.50");
    let lines = phone["lines"].as_array_mut().unwrap();
    lines.insert(1, line("1763", "debit", "25.50"));
    commit(phone);
    commit(draft(&fy, "2026-01-11", "Kahvila", "3.00"));
    // An unpaid invoice: the cost must not be booked again when it is paid.
    let mut unpaid = draft(&fy, "2026-01-12", "Siivous Oy", "50.00");
    unpaid["lines"][1]["account_code"] = json!("2939");
    commit(unpaid);
    // The same seller was first paid directly and then invoiced.
    commit(draft(&fy, "2026-01-05", "Vuokra Oy", "50.00"));
    let mut unpaid = draft(&fy, "2026-01-31", "Vuokra Oy", "50.00");
    unpaid["lines"][1]["account_code"] = json!("2939");
    commit(unpaid);
    // A mistake that has been corrected
    let wrong = commit(draft(&fy, "2026-01-13", "Kirjakauppa", "8.00"));
    let mut fix = draft(&fy, "2026-01-13", "Korjaus", "8.00");
    fix["corrects_voucher_id"] = wrong["id"].clone();
    fix["lines"][0]["side"] = json!("credit");
    fix["lines"][1]["side"] = json!("debit");
    commit(fix);

    let csv = dir.path().join("tiliote.csv");
    let rows = "10.02.2026;-12,55;ELISA OYJ;\n11.02.2026;-4,00;Kahvila;\n\
                12.02.2026;-50,00;Siivous Oy;\n13.02.2026;-9,00;Kirjakauppa;\n\
                14.02.2026;5,00;Kahvila;\n15.02.2026;-7,00;Uusi Oy;\n\
                16.02.2026;-50,00;Vuokra Oy;\n";
    let preview = preview_csv(&h, &csv, rows);
    let events = &preview["events"];
    assert_eq!(events[0]["target_account"], "4000", "{preview}");
    assert_eq!(events[0]["source_account"], "1910");
    assert_eq!(events[0]["vat_rate"], "25.5");
    assert_eq!(events[0]["vat_code"], "OSTO255");
    assert_eq!(events[0]["vat_account"], "1763");
    assert_eq!(events[0]["history_voucher"]["voucher"], "MU-0001");
    assert_eq!(events[1]["target_account"], "4000");
    assert_eq!(events[1]["vat_rate"], "0");
    for i in 2..7 {
        assert!(events[i]["history_voucher"].is_null(), "{}", events[i]);
        let contra = if i == 4 {
            "source_account"
        } else {
            "target_account"
        };
        assert_eq!(events[i][contra], "2990");
        // The model is not asked about these.
        let may_pay_invoice = [2, 6].contains(&i);
        let is_marked = events[i]["may_pay_booked_invoice"] == json!(true);
        assert_eq!(is_marked, may_pay_invoice, "{}", events[i]);
    }
    assert!(events[0]["may_pay_booked_invoice"].is_null());
    assert_eq!(preview["history_suggestion_count"], 2);
    assert_eq!(preview["open_account_count"], 5);

    // Previewing books nothing, and the suggestion is booked as shown.
    assert_eq!(voucher_count(&h), 7);
    let first = json!([events[0]]);
    h.ok(
        "commit_csv_events",
        json!({ "req": { "series_code": "MU", "events": first,
                         "duplicate_choice": unasked(&h, &first) } }),
    );
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let booked = snap["vouchers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["entry_date"] == "2026-02-10")
        .unwrap();
    let amounts: Vec<_> = booked["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (&l["account_code"], &l["amount"]))
        .collect();
    assert_eq!(
        json!(amounts),
        json!([["4000", "10.00"], ["1763", "2.55"], ["1910", "12.55"]])
    );
}

#[test]
fn a_new_suggestion_does_not_make_a_camt_preview_old() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    let xml = dir.path().join("tiliote.xml");
    std::fs::write(
        &xml,
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Ntry><Amt Ccy="EUR">4.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-02-12</Dt></BookgDt><NtryDtls><TxDtls><RltdPties><Cdtr><Nm>Kahvila</Nm></Cdtr></RltdPties></TxDtls></NtryDtls></Ntry></Stmt></BkToCstmrStmt></Document>"#,
    )
    .unwrap();
    h.approve_read(&xml);
    let request = camt_request(&xml);
    let preview = || h.ok("preview_camt_statement", json!({ "req": request }));
    let shown = preview();
    assert_eq!(shown["events"][0]["target_account"], "2990");
    let earlier = draft(&fy, "2026-01-11", "Kahvila", "3.00");
    h.ok(
        "commit_voucher",
        json!({ "draft": earlier, "receiptPaths": [] }),
    );
    assert_eq!(preview()["events"][0]["target_account"], "4000");
    let res = h.ok(
        "commit_csv_events",
        camt_booking(&h, &request, &shown, &shown["events"]),
    );
    assert_eq!(res["vouchers_committed"], 1);
}

/// A helper program that starts, and then gives `answers` one at a time.
#[cfg(unix)]
fn local_model(
    dir: &Path,
    answers: &[Value],
    large_needs: u64,
) -> std::sync::Arc<super::local_model::LocalModel> {
    use kirja_suggest::download::{Model, ModelFile};
    use std::os::unix::fs::PermissionsExt;
    let says: String = answers
        .iter()
        .map(|a| format!("read -r line; echo '{a}'\n"))
        .collect();
    let helper = dir.join("helper.sh");
    std::fs::write(
        &helper,
        format!("#!/bin/sh\nread -r line; echo '\"Ready\"'\n{says}read -r line\n"),
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let file = |name| ModelFile {
        name,
        url: "http://127.0.0.1:9/none",
        bytes: 5,
        sha256: "",
    };
    std::sync::Arc::new(super::local_model::LocalModel::for_test(
        dir.join("models"),
        helper,
        [
            Model {
                id: "large",
                file: file("model"),
                min_confidence: 900,
                min_memory_bytes: large_needs,
            },
            Model {
                id: "small",
                file: file("small"),
                min_confidence: 950,
                min_memory_bytes: 0,
            },
        ],
        [file("photos"), file("photos2")],
    ))
}

#[cfg(unix)]
fn install(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("models").join(name), "12345").unwrap();
}

#[test]
fn the_model_is_not_offered_without_its_helper() {
    let h = Harness::new();
    let status = h.ok("get_model_status", json!({}));
    assert_eq!(status["is_available"], false);
    let error = h.err("download_model", json!({}));
    assert!(error.contains("apuohjelma"), "{error}");
}

#[cfg(unix)]
#[test]
fn the_model_suggests_only_accounts_it_is_sure_about() {
    let dir = tempfile::tempdir().unwrap();
    let choice = |account: &str, confidence: u16| json!({ "Choice": { "choice": account, "confidence": confidence } });
    let answers = [
        choice("7800", 960),
        choice("7800", 899),
        choice("7800", 960),
        json!({ "Error": "x" }),
    ];
    let h = Harness::with_state(AppState {
        local_model: local_model(dir.path(), &answers, 0),
        ..Default::default()
    });
    let ledger = dir.path().join("a.kirja");
    h.create_ledger(&ledger);
    let ask = |text: &str| json!({ "text": text, "entryDate": "2026-02-12" });
    let suggest = |text: &str| h.ok("suggest_purchase_account", ask(text));

    let status = h.ok("get_model_status", json!({}));
    assert_eq!(status["is_available"], true);
    assert_eq!(status["is_installed"], false);
    assert_eq!(status["bytes"], 15);
    let error = h.err("suggest_purchase_account", ask("VR"));
    assert!(error.contains("ei ole ladattu"), "{error}");

    // The model of kirja 0.29 isn't used, but it can be deleted, also when only partly downloaded.
    for (old, is_model) in [
        ("gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf", true),
        ("gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf.part", true),
        ("mmproj-gemma-4-E2B-it-Q8_0.gguf", false),
    ] {
        install(dir.path(), old);
        let status = h.ok("get_model_status", json!({}));
        assert_eq!(status["is_installed"], false);
        assert_eq!(status["has_old_model"], is_model);
        assert_eq!(status["has_files"], true);
        h.ok("delete_model", json!({}));
        assert!(!dir.path().join("models").join(old).exists());
    }
    // An unfinished download
    install(dir.path(), "photos.part");
    let status = h.ok("get_model_status", json!({}));
    assert_eq!(status["has_files"], true);
    assert_eq!(status["is_partly_downloaded"], true);
    assert_eq!(status["downloaded_bytes"], 5);
    h.ok("delete_model", json!({}));
    assert_eq!(h.ok("get_model_status", json!({}))["has_files"], false);

    install(dir.path(), "model");
    let status = h.ok("get_model_status", json!({}));
    assert_eq!(status["is_installed"], true);
    assert_eq!(status["reads_photos"], false);
    // It names no seller, so the model isn't asked.
    assert_eq!(suggest("Korttiosto"), Value::Null);
    assert_eq!(
        suggest("VR — Junalippu"),
        json!({ "account_code": "7800", "vat_rate": "13.5", "vat_code": "OSTO135", "vat_account": "1763" })
    );
    assert_eq!(suggest("Jokin"), Value::Null);
    // Outside VAT nothing is deducted.
    kirja_storage::LedgerStore::open(&ledger)
        .unwrap()
        .connection()
        .execute("UPDATE organization SET vat_registered = 0", [])
        .unwrap();
    assert_eq!(
        suggest("VR"),
        json!({ "account_code": "7800", "vat_rate": "0", "vat_code": null, "vat_account": null })
    );
    h.err("suggest_purchase_account", ask("Virhe"));
    let mut other = ask("VR");
    other["ledgerPath"] = json!("/muu.kirja");
    let error = h.err("suggest_purchase_account", other);
    assert!(error.contains("Kirjanpito vaihtui"), "{error}");

    h.ok("delete_model", json!({}));
    assert_eq!(h.ok("get_model_status", json!({}))["is_installed"], false);
    assert!(!dir.path().join("models/model").exists());
    assert_eq!(voucher_count(&h), 0);
}

#[cfg(unix)]
#[test]
fn the_progress_of_a_download_is_right_from_the_start_and_between_files() {
    use super::local_model::Downloading;
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let local = local_model(dir.path(), &[], 0);
    let h = Harness::with_state(AppState {
        local_model: local.clone(),
        ..Default::default()
    });
    let downloaded = || {
        let status = h.ok("get_model_status", json!({}));
        assert_eq!(status["is_downloading"], true);
        status["downloaded_bytes"].as_u64().unwrap()
    };
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("model.part"), "1234").unwrap();
    std::fs::write(models.join("photos.part"), "12").unwrap();
    let downloading = Downloading::start(local.clone(), &models).unwrap();
    assert_eq!(downloaded(), 6);
    // The first file is ready, and the second one hasn't started.
    std::fs::remove_file(models.join("model.part")).unwrap();
    install(dir.path(), "model");
    assert_eq!(downloaded(), 7);
    drop(downloading);

    h.ok("delete_model", json!({}));
    let _downloading = Downloading::start(local, &models).unwrap();
    assert_eq!(downloaded(), 0);
}

#[cfg(unix)]
#[test]
fn the_user_can_choose_the_small_model() {
    let dir = tempfile::tempdir().unwrap();
    let choice =
        |confidence: u16| json!({ "Choice": { "choice": "7800", "confidence": confidence } });
    let h = Harness::with_state(AppState {
        local_model: local_model(dir.path(), &[choice(949), choice(950)], 0),
        ..Default::default()
    });
    h.create_ledger(&dir.path().join("a.kirja"));
    let status = || h.ok("get_model_status", json!({}));
    let choose = |model: &str| h.ok("choose_model", json!({ "model": model }));
    assert_eq!(status()["models"], json!(["large", "small"]));
    assert_eq!(status()["model"], "large");
    install(dir.path(), "model");
    // Left from something that went wrong: a part of an installed file, and a part that is too large
    install(dir.path(), "model.part");
    assert_eq!(status()["downloaded_bytes"], 5);
    assert_eq!(status()["is_partly_downloaded"], false);
    std::fs::write(dir.path().join("models/photos.part"), "1234567").unwrap();
    assert_eq!(status()["downloaded_bytes"], 10);
    assert_eq!(status()["bytes"], 15);
    for part in ["model.part", "photos.part"] {
        std::fs::remove_file(dir.path().join("models").join(part)).unwrap();
    }

    choose("small");
    assert_eq!(status()["model"], "small");
    assert_eq!(status()["is_installed"], false);
    for file in ["small", "photos", "photos2"] {
        install(dir.path(), file);
    }
    assert_eq!(status()["reads_photos"], true);
    assert_eq!(status()["is_installed"], true);
    // It must be surer than the large one.
    let suggest = || {
        let args = json!({ "text": "VR", "entryDate": "2026-02-12" });
        h.ok("suggest_purchase_account", args)
    };
    assert_eq!(suggest(), Value::Null);
    // A new choice ends the running model, so the answers start from the first one.
    choose("large");
    choose("small");
    assert_eq!(suggest(), Value::Null);
    assert_eq!(suggest()["account_code"], "7800");

    // Another model needs what reads photos, so an unfinished part of it isn't offered for deleting.
    h.ok("delete_model", json!({}));
    install(dir.path(), "photos.part");
    assert_eq!(status()["has_files"], false);
    std::fs::remove_file(dir.path().join("models/photos.part")).unwrap();
    install(dir.path(), "small");

    // Only the chosen one is deleted.
    h.ok("delete_model", json!({}));
    assert_eq!(status()["is_installed"], false);
    choose("large");
    assert_eq!(status()["is_installed"], true);
    assert_eq!(status()["reads_photos"], true);
    h.ok("delete_model", json!({}));
    assert_eq!(status()["has_files"], false);
    assert!(!dir.path().join("models/photos").exists());
    install(dir.path(), "photos2");
    assert_eq!(status()["has_files"], true);
    h.ok("delete_model", json!({}));
    assert!(!dir.path().join("models/photos2").exists());
    let error = h.err("choose_model", json!({ "model": "../x" }));
    assert!(error.contains("ei voi käyttää"), "{error}");
}

#[cfg(unix)]
#[test]
fn only_the_small_model_is_offered_with_little_memory() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::with_state(AppState {
        local_model: local_model(dir.path(), &[], u64::MAX),
        ..Default::default()
    });
    // Chosen when the computer had more memory
    install(dir.path(), "model");
    std::fs::write(dir.path().join("models/chosen-model.txt"), "large").unwrap();
    let status = h.ok("get_model_status", json!({}));
    assert_eq!(status["models"], json!(["small"]));
    assert_eq!(status["model"], "small");
    assert_eq!(status["is_installed"], false);
    assert_eq!(status["unsuitable_reason"], Value::Null);
    h.err("choose_model", json!({ "model": "large" }));
    // It can't be chosen, but it can be deleted.
    assert_eq!(status["has_files"], true);
    h.ok("delete_model", json!({}));
    assert!(!dir.path().join("models/model").exists());
}

#[cfg(unix)]
#[test]
fn the_model_reads_a_receipt_and_earlier_vouchers_come_first() {
    let dir = tempfile::tempdir().unwrap();
    let answers = [
        json!({ "Text": "VR\\nJunalippu 113,50" }),
        json!({ "Choice": { "choice": "7800", "confidence": 990 } }),
        json!({ "Text": "Kahvila\\nLounas 3,00" }),
        json!({ "Text": "12,50" }),
    ];
    let h = Harness::with_state(AppState {
        local_model: local_model(dir.path(), &answers, 0),
        ..Default::default()
    });
    let fy = h.create_ledger(&dir.path().join("a.kirja"));
    install(dir.path(), "model");

    let captured_at = chrono::DateTime::parse_from_rfc3339("2026-03-01T12:00:00+02:00").unwrap();
    let jpeg = b"\xff\xd8\xff\xe0kuva".to_vec();
    let capture = kirja_capture::Capture {
        id: uuid::Uuid::new_v4(),
        captured_at,
        date: None,
        amount: Some("113.50".parse().unwrap()),
        description: None,
        note: None,
        trip: None,
        receipts: vec![kirja_capture::CapturedReceipt::new("kuitti.jpg", jpeg).unwrap()],
    };
    let path = dir.path().join("a.kuitti");
    std::fs::write(&path, capture.encode().unwrap()).unwrap();
    h.approve_read(&path);
    h.ok("import_captures", json!({ "paths": [path] }));
    let snap = h.ok("get_ledger_snapshot", json!({}));
    let id = snap["staged_vouchers"][0]["draft"]["id"].clone();
    let ask = |description: &str| json!({ "draftId": id, "description": description, "entryDate": "2026-03-01" });

    let error = h.err("suggest_receipt_lines", ask("Kuitti puhelimesta"));
    assert!(error.contains("kuvien luku"), "{error}");
    install(dir.path(), "photos");
    install(dir.path(), "photos2");
    let res = h.ok("suggest_receipt_lines", ask("Lasku 4711"));
    assert_eq!(res["description"], "VR — Junalippu — Lasku 4711");
    assert_eq!(res["chosen_account"], "7800");
    let amounts: Vec<_> = (res["lines"].as_array().unwrap().iter())
        .map(|l| {
            (
                l["account_code"].as_str().unwrap(),
                l["amount"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        amounts,
        [("7800", "100.00"), ("1763", "13.50"), ("", "113.50")]
    );

    h.ok(
        "commit_voucher",
        json!({ "draft": draft(&fy, "2026-01-11", "Kahvila", "3.00"), "receiptPaths": [] }),
    );
    let res = h.ok("suggest_receipt_lines", ask(""));
    assert_eq!(res["description"], "Kahvila — Lounas");
    assert_eq!(res["chosen_account"], Value::Null);
    assert_eq!(res["lines"][0]["account_code"], "4000");
    assert_eq!(res["lines"][1]["account_code"], "1910");
    // An earlier voucher doesn't need the model.
    let res = h.ok("suggest_receipt_lines", ask("Kahvila Oy"));
    assert_eq!(res["description"], Value::Null);
    assert_eq!(res["lines"][0]["account_code"], "4000");
    // Nothing readable in the photo
    let res = h.ok("suggest_receipt_lines", ask(""));
    assert_eq!(
        res,
        json!({ "description": null, "lines": [], "chosen_account": null })
    );
    // The draft is as it was.
    let snap = h.ok("get_ledger_snapshot", json!({}));
    assert_eq!(snap["staged_vouchers"][0]["draft"]["lines"], json!([]));
}
