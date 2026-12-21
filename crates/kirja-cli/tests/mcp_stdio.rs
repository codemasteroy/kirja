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
