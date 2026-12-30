//! The `kirja mcp` server over real stdio pipes: framing, malformed input and startup errors.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn kirja() -> Command {
    Command::new(env!("CARGO_BIN_EXE_kirja"))
}

fn init_ledger(dir: &Path) -> PathBuf {
    let db = dir.join("mcp.kirja");
    let out = kirja()
        .args([
            "init",
            db.to_str().unwrap(),
            "--org",
            "Stdio Oy",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    db
}

/// Feed raw bytes to `kirja mcp <db> [extra]`, close stdin, and return
/// (responses, stderr, exit success).
fn session(db: &Path, extra: &[&str], input: &[u8]) -> (Vec<Value>, String, bool) {
    let mut child = kirja()
        .arg("mcp")
        .arg(db)
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kirja mcp");
    {
        let mut stdin = child.stdin.take().unwrap();
        // The server may stop reading early; a broken pipe here is not a test failure.
        let _ = stdin.write_all(input);
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(out.stdout).expect("server wrote non-UTF-8 to stdout");
    let responses = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad JSON line {l:?}: {e}")))
        .collect();
    (
        responses,
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.success(),
    )
}

fn line(v: Value) -> Vec<u8> {
    let mut b = serde_json::to_vec(&v).unwrap();
    b.push(b'\n');
    b
}

#[test]
fn one_response_per_request_with_matching_ids_and_none_for_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());

    let mut input = Vec::new();
    input.extend(line(
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    ));
    input.extend(line(
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    ));
    input.extend(b"\n   \n\r\n");
    input.extend(line(
        json!({ "jsonrpc": "2.0", "id": "kaksi", "method": "tools/list" }),
    ));
    input.extend(line(
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {} }),
    ));
    input.extend(line(json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" })));
    input.extend(line(json!({ "jsonrpc": "2.0", "id": 4, "method": "nope" })));

    let (resp, stderr, ok) = session(&db, &[], &input);
    assert!(ok, "server exited with an error: {stderr}");
    let ids: Vec<Value> = resp.iter().map(|r| r["id"].clone()).collect();
    assert_eq!(ids, vec![json!(1), json!("kaksi"), json!(3), json!(4)]);
    assert_eq!(resp[3]["error"]["code"], -32601);
    for r in &resp {
        assert_eq!(r["jsonrpc"], "2.0");
    }
}

#[test]
fn malformed_lines_get_parse_errors_and_the_server_keeps_going() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());

    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let mut input = Vec::new();
    input.extend(b"{ this is not json\n");
    input.extend(b"\xff\xfe\x00 not utf-8\n");
    input.extend(deep.as_bytes());
    input.push(b'\n');
    input.extend(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"");
    input.push(b'\n');
    input.extend(line(
        json!({ "jsonrpc": "2.0", "id": 99, "method": "ping" }),
    ));

    let (resp, stderr, ok) = session(&db, &[], &input);
    assert!(ok, "server died on malformed input: {stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(resp.len(), 5, "expected 4 errors and 1 pong: {resp:?}");
    for r in &resp[..4] {
        let code = r["error"]["code"].as_i64().unwrap();
        assert!(code == -32700 || code == -32600, "unexpected error {r}");
    }
    assert_eq!(resp[4]["id"], 99);
    assert_eq!(resp[4]["result"], json!({}));
}

#[test]
fn read_only_flag_holds_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let before = std::fs::read(&db).unwrap();

    let call = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "create_staged_voucher", "arguments": {
            "entry_date": "2026-02-01", "description": "Ei saa",
            "lines": [
                { "account_code": "4000", "side": "debit", "amount": "1.00" },
                { "account_code": "1910", "side": "credit", "amount": "1.00" }
            ]
        }}
    });
    let (resp, stderr, ok) = session(&db, &["--read-only"], &line(call));
    assert!(ok, "{stderr}");
    assert_eq!(resp[0]["result"]["isError"], true);
    assert!(resp[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("--read-only"));
    assert_eq!(
        std::fs::read(&db).unwrap(),
        before,
        "read-only server changed the file"
    );
}

#[test]
fn startup_fails_loudly_on_a_bad_ledger_path() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("puuttuu.kirja");
    let garbage = dir.path().join("roskaa.kirja");
    std::fs::write(&garbage, b"not sqlite").unwrap();

    for db in [&missing, &garbage] {
        let (resp, stderr, ok) = session(
            db,
            &[],
            &line(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
        );
        assert!(!ok, "server started on {}", db.display());
        assert!(resp.is_empty(), "server answered without a ledger");
        assert!(stderr.contains("failed to open"), "{stderr}");
        assert!(!stderr.contains("panicked"), "{stderr}");
    }
    assert!(
        !missing.exists(),
        "kirja mcp created a ledger that did not exist"
    );
}

#[test]
fn a_ledger_of_a_newer_version_can_only_be_checked() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    kirja_storage::LedgerStore::open(&db)
        .unwrap()
        .connection()
        .execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (9999, '2030-01-01')",
            [],
        )
        .unwrap();
    let before = std::fs::read(&db).unwrap();
    let call = |name: &str, arguments: Value| {
        line(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
    };
    for mode in [&[][..], &["--read-only"], &["--allow-direct-commit"]] {
        let input = [
            call("check_integrity", json!({})),
            call("get_ledger_overview", json!({})),
            call("list_accounts", json!({})),
            call("create_contact", json!({ "name": "Asiakas Oy" })),
        ]
        .concat();
        let (resp, stderr, ok) = session(&db, mode, &input);
        assert!(ok, "{mode:?}: {stderr}");
        assert!(stderr.contains("uudemmalla"), "{stderr}");
        assert_eq!(resp.len(), 4);
        assert_ne!(resp[0]["result"]["isError"], true, "{}", resp[0]);
        for refused in &resp[1..] {
            assert_eq!(refused["result"]["isError"], true, "{refused}");
        }
        for refused in &resp[1..3] {
            assert!(refused.to_string().contains("uudemmalla"), "{refused}");
        }
    }
    assert!(std::fs::read(&db).unwrap() == before, "the ledger changed");
}

/// Two time zones 26 hours apart never have the same date, so with the UTC date at least one of
/// them would be wrong. On Windows the time zone can't be set for one process.
#[cfg(unix)]
#[test]
fn today_is_the_local_date_in_the_cli_and_over_mcp() {
    use chrono::{Duration, NaiveDate, Utc};

    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let db = db.to_str().unwrap();
    // The sign of a POSIX zone is the opposite of the usual one.
    for (zone, hours) in [("EAST-14", 14), ("WEST+12", -12)] {
        let local_date = || (Utc::now() + Duration::hours(hours)).date_naive();
        let run = |args: &[&str], input: &[u8]| -> Value {
            let mut child = kirja()
                .args(args)
                .env("TZ", zone)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap()
        };
        let before = local_date();
        let cli = run(&["invoice", "receivables", db, "--json"], b"");
        let request = line(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "get_receivables_summary", "arguments": {} } }));
        let mcp = run(&["mcp", db], &request);
        // Midnight may pass during the test.
        let expected = [before, local_date()];
        for as_of in [&cli["as_of"], &mcp["result"]["structuredContent"]["as_of"]] {
            let as_of: NaiveDate = as_of.as_str().unwrap().parse().unwrap();
            assert!(expected.contains(&as_of), "{zone}: {as_of}");
        }
    }
}

#[test]
fn a_batch_gets_one_line_with_all_answers() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let ping = json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" });
    let mut input = line(json!([ping, ping]));
    input.extend(line(ping));
    let (resp, stderr, ok) = session(&db, &[], &input);
    assert!(ok, "{stderr}");
    assert_eq!(resp.len(), 2, "{resp:?}");
    assert_eq!(resp[0].as_array().map(Vec::len), Some(2), "{resp:?}");
    assert_eq!(resp[1]["id"], 3);
}

/// A ledger in a folder without write permission. SQLite can't read it there, because it needs its
/// `-shm` file, and `immutable=1` would leave out what is only in a `-wal` file.
#[cfg(unix)]
#[test]
fn a_write_protected_folder_is_named_as_the_reason() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("arkisto");
    std::fs::create_dir(&folder).unwrap();
    let db = init_ledger(&folder);
    let protect = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    protect(0o555);
    // Root can write anywhere.
    if std::fs::write(folder.join("koe"), b"").is_ok() {
        return;
    }
    let before = std::fs::read(&db).unwrap();
    let path = db.to_str().unwrap();
    let mut texts = Vec::new();
    for args in [
        vec!["check", path],
        vec!["report", path, "--type", "tase"],
        vec!["voucher", "list", path],
        vec!["mcp", path, "--read-only"],
    ] {
        let out = kirja().args(&args).stdin(Stdio::null()).output().unwrap();
        let ok = out.status.success();
        texts.push((
            args[0],
            ok,
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    protect(0o755);
    for (command, ok, text) in texts {
        assert!(!ok, "{command}");
        assert!(text.contains("kirjoitussuojattu"), "{command}: {text}");
        assert!(text.contains("-wal"), "{command}: {text}");
    }
    assert_eq!(std::fs::read(&db).unwrap(), before);
}

/// A PDF with one page of 300 × 400 points that has `drawing`.
fn pdf(stream: &str, drawing: &[u8]) -> Vec<u8> {
    let mut pdf = format!(
        "%PDF-1.4\n\
         1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
         2 0 obj <</Type/Pages/Count 1/Kids[3 0 R]>> endobj\n\
         3 0 obj <</Type/Page/Parent 2 0 R/MediaBox[0 0 300 400]/Contents 4 0 R>> endobj\n\
         4 0 obj <<{stream}/Length {}>> stream\n",
        drawing.len()
    )
    .into_bytes();
    pdf.extend(drawing);
    pdf.extend(b"\nendstream endobj\ntrailer <</Root 1 0 R>>\n%%EOF\n");
    pdf
}

#[test]
fn a_pdf_receipt_is_drawn_and_one_that_crashes_the_helper_is_only_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let good = dir.path().join("hyva.pdf");
    std::fs::write(&good, pdf("", b"1 0 0 rg 0 0 300 400 re f")).unwrap();
    // Each filter makes 128 bytes of two, over 1 GB in total, so the helper ends at its memory limit.
    let bomb = dir.path().join("pommi.pdf");
    let filters = "/Filter[/RunLengthDecode/RunLengthDecode]";
    let packed = [&b"\x81".repeat(400_000)[..], b"\x80"].concat();
    std::fs::write(&bomb, pdf(filters, &packed)).unwrap();

    let call = |name: &str, arguments: Value| {
        line(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments } }))
    };
    let draft = call(
        "create_staged_voucher",
        json!({ "entry_date": "2026-02-01", "description": "Kuitit", "lines": [],
            "receipt_paths": [&good, &bomb] }),
    );
    let allow = ["--allow-dir", dir.path().to_str().unwrap()];
    let (created, stderr, _) = session(&db, &allow, &draft);
    let receipts = &created[0]["result"]["structuredContent"]["receipts"];
    let id = |n: usize| {
        receipts[n]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{created:?} {stderr}"))
    };

    let input = [
        call("get_receipt", json!({ "receipt_id": id(1) })),
        call("get_receipt", json!({ "receipt_id": id(0) })),
        call("get_receipt", json!({ "receipt_id": id(0), "page": 2 })),
    ]
    .concat();
    let (resp, stderr, ok) = session(&db, &["--read-only"], &input);
    assert!(ok, "{stderr}");
    let text = |n: usize| resp[n]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(resp[0]["result"]["isError"], true);
    assert!(text(0).contains("too complex"), "{}", text(0));
    assert_eq!(resp[1]["result"]["isError"], false, "{}", text(1));
    let meta: Value = serde_json::from_str(text(1)).unwrap();
    assert_eq!((&meta["page"], &meta["pages"]), (&json!(1), &json!(1)));
    let image = &resp[1]["result"]["content"][1];
    assert_eq!(image["mimeType"], "image/jpeg");
    assert!(image["data"].as_str().unwrap().starts_with("/9j/"));
    assert!(text(2).contains("no page 2; it has 1"), "{}", text(2));
}

#[test]
fn a_pdf_that_unpacks_to_too_much_memory_ends_the_helper() {
    // Each pair of bytes becomes 128 zeros, over 2 GB in total.
    let bomb = pdf("/Filter/RunLengthDecode", &b"\x81\0".repeat(17_000_000));
    let mut helper = kirja()
        .args(["mcp-pdf-page", "1", "0", "0", "100", "100"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    helper.stdin.take().unwrap().write_all(&bomb).unwrap();
    let out = helper.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
}
