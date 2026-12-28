//! Untrusted MCP arguments: wrong types, huge values, path tricks and invalid bookkeeping
//! input must come back as tool errors. They must never panic, and never get past the
//! double-entry, fiscal-period or `--allow-dir` checks.

mod common;

use std::panic::{catch_unwind, AssertUnwindSafe};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use common::{call, rpc, text, Fixture, Mode};
use serde_json::{json, Value};

fn committed_count(server: &mut kirja_mcp::McpServer) -> usize {
    let r = call(server, "list_vouchers", json!({ "limit": 1000 }));
    let sc = &r["structuredContent"];
    sc["vouchers"]
        .as_array()
        .or_else(|| sc.as_array())
        .map(Vec::len)
        .unwrap_or_else(|| panic!("unexpected list_vouchers shape: {sc}"))
}

fn assert_integrity(server: &mut kirja_mcp::McpServer) {
    let r = call(server, "check_integrity", json!({}));
    assert_eq!(
        r["structuredContent"]["ok"],
        true,
        "integrity: {}",
        text(&r)
    );
}

/// Values that are wrong for almost every parameter.
fn junk_values() -> Vec<(&'static str, Value)> {
    vec![
        ("null", Value::Null),
        ("bool", json!(true)),
        ("float", json!(1.0e308)),
        ("negative int", json!(-9_223_372_036_854_775_807i64)),
        ("empty string", json!("")),
        ("1 MiB string", json!("A".repeat(1024 * 1024))),
        ("nul and rtl", json!("a\u{0}b\u{202e}c")),
        ("sql", json!("'; DROP TABLE vouchers; --")),
        ("not a date", json!("2026-02-30")),
        ("huge decimal", json!("99999999999999999999999999999.999")),
        ("array", json!([1, [2, [3, [4]]]])),
        ("object", json!({ "nested": { "deeper": [null] } })),
        ("traversal", json!("../../../../etc/passwd")),
    ]
}

#[test]
fn junk_in_every_parameter_of_every_tool_never_panics() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let tools = rpc(&mut server, "tools/list", json!({}))["result"]["tools"].clone();

    for tool in tools.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let props: Vec<String> = tool["inputSchema"]["properties"]
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();

        // Whole-argument junk.
        let mut cases: Vec<(String, Value)> = vec![
            ("no arguments".into(), Value::Null),
            ("array arguments".into(), json!([])),
            ("string arguments".into(), json!("x")),
            ("empty object".into(), json!({})),
        ];
        // One bad parameter at a time, and every parameter bad at once.
        for (label, junk) in junk_values() {
            for prop in &props {
                cases.push((
                    format!("{prop}={label}"),
                    json!({ prop.as_str(): junk.clone() }),
                ));
            }
            let all: serde_json::Map<String, Value> =
                props.iter().map(|p| (p.clone(), junk.clone())).collect();
            cases.push((format!("all={label}"), Value::Object(all)));
        }

        for (label, args) in cases {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                server.handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": args }
                }))
            }));
            let resp = outcome.unwrap_or_else(|_| panic!("{name} panicked on {label}"));
            let resp = resp.unwrap_or_else(|| panic!("{name} gave no response on {label}"));
            assert!(
                resp.get("result").is_some() || resp.get("error").is_some(),
                "{name} on {label}: malformed response {resp}"
            );
        }
    }
    assert_integrity(&mut server);
}

#[test]
fn malformed_json_rpc_messages_get_errors_not_panics() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::Staging);
    // Requests with an id that are malformed must get a JSON-RPC error for that id.
    let bad_requests = [
        json!({ "jsonrpc": "2.0", "id": 1 }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": 42 }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "no/such/method" }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call" }),
        json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": 7 } }),
        json!({ "jsonrpc": "2.0", "id": 6, "method": "resources/read", "params": { "uri": "file:///etc/passwd" } }),
    ];
    for msg in bad_requests {
        let resp = server
            .handle_message(msg.clone())
            .unwrap_or_else(|| panic!("{msg}: no response to a request with an id"));
        assert!(
            resp.get("error").is_some(),
            "{msg}: expected an error, got {resp}"
        );
        assert!(
            resp.get("result").is_none(),
            "{msg}: error response also has a result: {resp}"
        );
        assert_eq!(resp["id"], msg["id"], "{msg}: error for the wrong id");
    }

    // An unusual but valid id is echoed back unchanged.
    let weird_id = json!({ "weird": true });
    let resp = server
        .handle_message(json!({ "jsonrpc": "2.0", "id": weird_id, "method": "ping" }))
        .expect("ping must be answered");
    assert_eq!(resp["id"], weird_id);
    assert_eq!(resp["result"], json!({}));

    // An object that is neither a request nor a notification.
    for msg in [json!({}), json!({ "jsonrpc": "2.0", "method": 5 })] {
        let resp = server.handle_message(msg.clone()).unwrap();
        assert_eq!(resp["error"]["code"], -32600, "{msg}: {resp}");
        assert_eq!(resp["id"], Value::Null, "{msg}: {resp}");
    }

    // Messages that are not objects, and batches with no messages or too many, are refused as a whole.
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    for msg in [
        json!([]),
        Value::Array(vec![ping.clone(); 51]),
        json!("ping"),
        json!(42),
        Value::Null,
    ] {
        let resp = server
            .handle_message(msg.clone())
            .unwrap_or_else(|| panic!("{msg}: no response"));
        assert_eq!(resp["error"]["code"], -32600, "{msg}: {resp}");
        assert_eq!(resp["id"], Value::Null, "{msg}: {resp}");
    }

    // Each request of a batch is answered, and the notifications are not.
    let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let resp = server
        .handle_message(json!([ping, note, [ping], 5]))
        .unwrap();
    let resp = resp.as_array().unwrap();
    assert_eq!(resp.len(), 3, "{resp:?}");
    assert_eq!(resp[0]["result"], json!({}));
    assert!(resp[1..].iter().all(|r| r["error"]["code"] == -32600));
    assert!(server.handle_message(json!([note])).is_none());

    // Notifications (no id) must not be answered, even for unknown methods.
    assert!(server
        .handle_message(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .is_none());
    assert!(server
        .handle_message(json!({ "jsonrpc": "2.0", "method": "tools/call", "params": { "name": "commit_voucher" } }))
        .is_none());
}

#[test]
fn invalid_bookkeeping_is_rejected_and_nothing_is_committed() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let before = committed_count(&mut server);

    let line = |account: &str, side: &str, amount: Value| json!({ "account_code": account, "side": side, "amount": amount });
    let bad: Vec<(&str, Value, Value)> = vec![
        (
            "unbalanced",
            json!("2026-03-01"),
            json!([
                line("4000", "debit", json!("10.00")),
                line("1910", "credit", json!("9.99"))
            ]),
        ),
        (
            "single line",
            json!("2026-03-01"),
            json!([line("4000", "debit", json!("10.00"))]),
        ),
        (
            "negative amounts",
            json!("2026-03-01"),
            json!([
                line("4000", "debit", json!("-10.00")),
                line("1910", "credit", json!("-10.00"))
            ]),
        ),
        (
            "zero amounts",
            json!("2026-03-01"),
            json!([
                line("4000", "debit", json!("0.00")),
                line("1910", "credit", json!("0.00"))
            ]),
        ),
        (
            "float amounts",
            json!("2026-03-01"),
            json!([
                line("4000", "debit", json!(10.1)),
                line("1910", "credit", json!(10.1))
            ]),
        ),
        (
            "unknown account",
            json!("2026-03-01"),
            json!([
                line("0000", "debit", json!("10.00")),
                line("1910", "credit", json!("10.00"))
            ]),
        ),
        (
            "bad side",
            json!("2026-03-01"),
            json!([
                line("4000", "left", json!("10.00")),
                line("1910", "right", json!("10.00"))
            ]),
        ),
        (
            "outside fiscal year",
            json!("2025-12-31"),
            json!([
                line("4000", "debit", json!("10.00")),
                line("1910", "credit", json!("10.00"))
            ]),
        ),
        (
            "too many decimals",
            json!("2026-03-01"),
            json!([
                line("4000", "debit", json!("10.001")),
                line("1910", "credit", json!("10.001"))
            ]),
        ),
    ];

    for (label, date, lines) in bad {
        let args = json!({ "entry_date": date, "description": label, "lines": lines });
        for tool in [
            "validate_voucher",
            "commit_voucher",
            "create_staged_voucher",
        ] {
            let r = call(&mut server, tool, args.clone());
            // Validation tools may answer with a report saying `valid: false` instead
            // of an error; committing must fail outright.
            let sc = &r["structuredContent"];
            let reported_invalid = sc["valid"] == false || sc["validation"]["valid"] == false;
            let rejected = r["isError"] == true || (tool != "commit_voucher" && reported_invalid);
            assert!(rejected, "{tool} accepted {label}: {}", text(&r));
        }
    }

    assert_eq!(
        committed_count(&mut server),
        before,
        "a bad voucher was committed"
    );
    assert_integrity(&mut server);
}

#[test]
fn file_paths_outside_allow_dir_are_refused() {
    let fx = Fixture::new();
    // A readable file next to (not inside) the allowed directory.
    let secret = fx.dir.path().join("secret.csv");
    std::fs::write(&secret, "Päiväys;Summa\n01.01.2026;1,00\n").unwrap();
    std::fs::write(
        fx.allowed.join("ok.csv"),
        "Päiväys;Summa\n01.01.2026;1,00\n",
    )
    .unwrap();

    let mut sneaky = vec![
        secret.display().to_string(),
        fx.allowed.join("../secret.csv").display().to_string(),
        fx.allowed
            .join("sub/../../secret.csv")
            .display()
            .to_string(),
        "/etc/passwd".to_string(),
    ];
    #[cfg(unix)]
    {
        let link = fx.allowed.join("link.csv");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        sneaky.push(link.display().to_string());
    }

    let mut server = fx.server(Mode::DirectCommit);
    // Control: the allowed file works, so refusals below are about the path.
    let ok = call(
        &mut server,
        "inspect_csv_statement",
        json!({ "csv_path": fx.allowed.join("ok.csv").display().to_string() }),
    );
    assert_eq!(ok["isError"], false, "{}", text(&ok));

    for path in &sneaky {
        for (tool, key) in [
            ("inspect_csv_statement", "csv_path"),
            ("preview_csv_statement", "csv_path"),
            ("preview_camt053", "xml_path"),
        ] {
            let r = call(&mut server, tool, json!({ key: path }));
            assert_eq!(r["isError"], true, "{tool} read {path}");
        }
        let r = call(
            &mut server,
            "export_report_pdf",
            json!({ "report_type": "tase", "output_path": path.replace("secret.csv", "out.pdf") }),
        );
        assert_eq!(r["isError"], true, "export_report_pdf wrote near {path}");
    }
    assert!(!fx.dir.path().join("out.pdf").exists());

    // Without --allow-dir no path is readable, not even inside the directory.
    let mut staging = fx.server(Mode::Staging);
    let r = call(
        &mut staging,
        "inspect_csv_statement",
        json!({ "csv_path": fx.allowed.join("ok.csv").display().to_string() }),
    );
    assert_eq!(r["isError"], true);
}

#[test]
fn inline_receipts_are_checked_for_type_size_and_name() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::Staging);
    let draft = call(
        &mut server,
        "create_staged_voucher",
        json!({
            "entry_date": "2026-03-01",
            "description": "Kuitti",
            "lines": [
                { "account_code": "4000", "side": "debit", "amount": "5.00" },
                { "account_code": "1910", "side": "credit", "amount": "5.00" }
            ]
        }),
    );
    let id = draft["structuredContent"]["staged_voucher"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let attach = |server: &mut kirja_mcp::McpServer, filename: &str, b64: String| {
        call(
            server,
            "attach_staged_receipt",
            json!({ "staged_voucher_id": id, "filename": filename, "content_base64": b64 }),
        )
    };

    // Not a PDF/JPEG/PNG, whatever the extension says.
    let r = attach(
        &mut server,
        "kuitti.pdf",
        B64.encode(b"#!/bin/sh\nrm -rf /\n"),
    );
    assert_eq!(r["isError"], true, "accepted a shell script as a PDF");
    // Not base64.
    let r = attach(&mut server, "kuitti.pdf", "!!!not base64!!!".into());
    assert_eq!(r["isError"], true);
    // Over the 25 MiB receipt limit (checked before decoding everything).
    let r = attach(&mut server, "iso.pdf", "A".repeat(36 * 1024 * 1024));
    assert_eq!(r["isError"], true, "accepted an oversized receipt");

    // A path-like filename is stored as a plain name, never as a path.
    let r = attach(
        &mut server,
        "../../../evil.pdf",
        B64.encode(b"%PDF-1.4\n%%EOF\n"),
    );
    if r["isError"] == false {
        let stored = r["structuredContent"]["filename"].as_str().unwrap();
        assert!(
            !stored.contains('/') && !stored.contains('\\') && !stored.contains(".."),
            "filename kept path parts: {stored}"
        );
    }
    assert!(!fx.dir.path().join("evil.pdf").exists());
}

#[test]
fn invoice_terms_and_mixed_receipt_limits_leave_ledger_unchanged() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::Staging);

    let invoice_count = |s: &mut kirja_mcp::McpServer| -> usize {
        let r = call(s, "list_invoices", json!({}));
        r["structuredContent"]["invoices"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0)
    };
    let draft_count = |s: &mut kirja_mcp::McpServer| -> usize {
        let r = call(s, "list_staged_vouchers", json!({}));
        r["structuredContent"]["staged_vouchers"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0)
    };

    let invoices_before = invoice_count(&mut server);
    for bad_terms in [i64::MAX, -1, 366] {
        let r = call(
            &mut server,
            "create_invoice_draft",
            json!({
                "buyer_name": "Asiakas Oy",
                "issue_date": "2026-04-01",
                "payment_terms_days": bad_terms,
                "lines": [{
                    "description": "Palvelu",
                    "quantity": "1",
                    "unit_price_net": "100.00",
                    "vat_rate": "25.5",
                    "account_code": "3000"
                }]
            }),
        );
        assert_eq!(r["isError"], true, "terms={bad_terms}: {}", text(&r));
    }
    let rate = "9".repeat(28);
    for (vat, expected) in [
        (json!({ "vat_rate": "25" }), "Verokannalle 25 % ei ole"),
        (
            json!({ "vat_rate": "-25.5" }),
            "Verokannalle -25,5 % ei ole",
        ),
        (json!({ "vat_rate": rate }), "ei ole ALV-koodia"),
        (
            json!({ "vat_rate": "10", "vat_code": "ALV255" }),
            "verokanta on 25,5 %, ei 10 %",
        ),
    ] {
        let mut line = json!({ "description": "Palvelu", "unit_price_net": "100.00" });
        line.as_object_mut()
            .unwrap()
            .extend(vat.as_object().unwrap().clone());
        let r = call(
            &mut server,
            "create_invoice_draft",
            json!({ "buyer_name": "Asiakas Oy", "issue_date": "2026-04-01", "lines": [line] }),
        );
        assert_eq!(r["isError"], true, "{vat}");
        assert!(text(&r).contains(expected), "{}", text(&r));
    }
    for bad_vat_id in ["SE".repeat(100_000), "ÄÖ€\u{0}123".into(), "SE-- ..".into()] {
        let r = call(
            &mut server,
            "create_invoice_draft",
            json!({
                "buyer_name": "Asiakas Oy",
                "buyer_vat_id": bad_vat_id,
                "issue_date": "2026-04-01",
                "lines": [{ "description": "Palvelu", "unit_price_net": "100.00", "vat_code": "ALV255" }]
            }),
        );
        assert_eq!(r["isError"], true, "{}", text(&r));
        assert!(text(&r).len() < 500);
    }
    assert_eq!(invoice_count(&mut server), invoices_before);

    // Mixed receipt_paths + inline receipts exceeding the 50 MiB aggregate cap and > 20 count cap.
    let mut allowed_server = fx.server(Mode::DirectCommit);
    let drafts_before = draft_count(&mut allowed_server);

    // 20 MiB valid PDF on disk + two 16 MiB inline valid PDFs = 52 MiB > 50 MiB aggregate limit.
    let mut disk_pdf = b"%PDF-1.4\n".to_vec();
    disk_pdf.resize(20 * 1024 * 1024, b' ');
    let disk_path = fx.allowed.join("big.pdf");
    std::fs::write(&disk_path, &disk_pdf).unwrap();

    let mut inline_pdf = b"%PDF-1.4\n".to_vec();
    inline_pdf.resize(16 * 1024 * 1024, b' ');
    let inline_b64 = B64.encode(&inline_pdf);

    let r = call(
        &mut allowed_server,
        "create_staged_voucher",
        json!({
            "entry_date": "2026-03-01",
            "description": "Mixed aggregate limit",
            "lines": [
                { "account_code": "4000", "side": "debit", "amount": "10.00" },
                { "account_code": "1910", "side": "credit", "amount": "10.00" }
            ],
            "receipt_paths": [disk_path.display().to_string()],
            "receipts": [
                { "filename": "a.pdf", "content_base64": inline_b64 },
                { "filename": "b.pdf", "content_base64": inline_b64 }
            ]
        }),
    );
    assert_eq!(r["isError"], true, "mixed 52 MiB accepted: {}", text(&r));

    // > 20 receipts mixed across paths and inline must also be rejected by the count guard
    // (using a small disk receipt so total bytes stay well below the 50 MiB aggregate cap).
    let small_pdf = b"%PDF-1.4\n%%EOF\n";
    let small_path = fx.allowed.join("small.pdf");
    std::fs::write(&small_path, small_pdf).unwrap();
    let small_b64 = B64.encode(small_pdf);
    let inline_many: Vec<Value> = (0..11)
        .map(|i| json!({ "filename": format!("r{i}.pdf"), "content_base64": small_b64 }))
        .collect();
    let path_many: Vec<String> = (0..10).map(|_| small_path.display().to_string()).collect();
    let r = call(
        &mut allowed_server,
        "create_staged_voucher",
        json!({
            "entry_date": "2026-03-01",
            "description": "Mixed count limit",
            "lines": [
                { "account_code": "4000", "side": "debit", "amount": "10.00" },
                { "account_code": "1910", "side": "credit", "amount": "10.00" }
            ],
            "receipt_paths": path_many,
            "receipts": inline_many
        }),
    );
    assert_eq!(
        r["isError"],
        true,
        "21 mixed receipts accepted: {}",
        text(&r)
    );
    assert!(
        text(&r).contains("too many receipts"),
        "expected combined count rejection, got: {}",
        text(&r)
    );
    assert_eq!(draft_count(&mut allowed_server), drafts_before);
    assert_integrity(&mut allowed_server);
}

/// Every argument that has a type in the tool's schema, as (path, schema).
fn typed_arguments(schema: &Value, path: &str) -> Vec<(String, Value)> {
    let mut found = Vec::new();
    for (key, prop) in schema["properties"].as_object().into_iter().flatten() {
        let path = format!("{path}{key}");
        found.push((path.clone(), prop.clone()));
        if prop["type"] == "array" {
            found.extend(typed_arguments(&prop["items"], &format!("{path}[0].")));
        }
    }
    found
}

/// `lines[0].amount` = value, as arguments.
fn arguments_with(path: &str, value: Value) -> Value {
    match path.split_once("[0].") {
        Some((list, rest)) => json!({ list: [arguments_with(rest, value)] }),
        None => json!({ path: value }),
    }
}

#[test]
fn a_value_of_the_wrong_type_is_an_error_in_every_argument_of_every_tool() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let tools = rpc(&mut server, "tools/list", json!({}))["result"]["tools"].clone();
    let mut checked = 0;
    for tool in tools.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        for (path, schema) in typed_arguments(&tool["inputSchema"], "") {
            let wrong = match schema["type"].as_str().unwrap() {
                "integer" => vec![
                    json!("14 pv"),
                    json!(""),
                    json!(1.5),
                    json!(true),
                    json!([]),
                ],
                "boolean" => vec![json!("kyllä"), json!(""), json!(0), json!({})],
                "string" => vec![json!(10), json!(25.5), json!(false), json!(["x"])],
                "array" => vec![json!("x"), json!({}), json!(1)],
                other => panic!("{name}: no test for the type {other}"),
            };
            for value in wrong {
                let r = call(&mut server, name, arguments_with(&path, value.clone()));
                assert_eq!(r["isError"], true, "{name} accepted {path}={value}");
                assert!(
                    text(&r).starts_with(&format!("'{path}' must be ")),
                    "{name} {path}={value}: {}",
                    text(&r)
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 300, "{checked}");
    for args in [json!([]), json!("x")] {
        let r = call(&mut server, "list_vouchers", args);
        assert_eq!(
            text(&r).split(',').next(),
            Some("'arguments' must be an object")
        );
    }
    assert_integrity(&mut server);
}

/// The objects in a tool's input schema, with their paths as in [`typed_arguments`].
fn objects(schema: &Value, path: &str) -> Vec<String> {
    let mut found = vec![path.to_string()];
    for (name, field) in schema["properties"].as_object().into_iter().flatten() {
        if field["items"]["type"] == "object" {
            found.extend(objects(&field["items"], &format!("{path}{name}[0].")));
        }
    }
    found
}

#[test]
fn an_unknown_argument_name_is_an_error_in_every_tool() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let tools = rpc(&mut server, "tools/list", json!({}))["result"]["tools"].clone();
    let mut nested = 0;
    for tool in tools.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        for path in objects(&tool["inputSchema"], "") {
            nested += usize::from(!path.is_empty());
            // Also `null` is a mistake, because the name can't have been meant.
            for value in [json!("x"), Value::Null] {
                let r = call(
                    &mut server,
                    name,
                    arguments_with(&format!("{path}tuntematon"), value),
                );
                assert_eq!(r["isError"], true, "{name} accepted {path}tuntematon");
                assert!(
                    text(&r).starts_with("unknown argument \"tuntematon\""),
                    "{name} {path}: {}",
                    text(&r)
                );
            }
        }
    }
    assert!(nested >= 6, "{nested}");

    let r = call(
        &mut server,
        "create_invoice_draft",
        json!({ "payment_term_days": 30, "lines": [] }),
    );
    assert!(text(&r).contains("payment_terms_days"), "{}", text(&r));
    let r = call(
        &mut server,
        "create_staged_voucher",
        json!({ "lines": [{ "account": "1910" }] }),
    );
    assert!(
        text(&r).starts_with("unknown argument \"account\" in 'lines[0]'; known arguments: "),
        "{}",
        text(&r)
    );
    // Named in the descriptions, but available only with --allow-dir.
    let mut no_dir = fx.server(Mode::Staging);
    for (tool, argument) in [
        ("create_staged_voucher", "receipt_paths"),
        ("update_staged_voucher", "receipt_paths"),
        ("attach_staged_receipt", "file_path"),
    ] {
        let r = call(&mut no_dir, tool, json!({ argument: null }));
        assert!(
            text(&r).starts_with(&format!("'{argument}' needs the server option --allow-dir")),
            "{}",
            text(&r)
        );
    }
    let long = "ä".repeat(100_000);
    let r = call(&mut server, "list_vouchers", json!({ long: 1 }));
    assert!(text(&r).len() < 1_000, "{}", text(&r).len());
    assert_integrity(&mut server);
}

#[test]
fn numbers_and_booleans_sent_as_text_are_used() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::Staging);
    let r = call(
        &mut server,
        "create_contact",
        json!({ "name": "Asiakas Oy", "payment_terms_days": "30" }),
    );
    let contact = r["structuredContent"].clone();
    assert_eq!(contact["payment_terms_days"], 30, "{}", text(&r));

    // Given terms go before those of the contact, and `null` means that none were given.
    for (terms, expected) in [
        (json!("0"), 0),
        (json!(" 7 "), 7),
        (json!(14), 14),
        (Value::Null, 30),
    ] {
        let r = call(
            &mut server,
            "create_invoice_draft",
            json!({
                "contact_id": contact["id"],
                "issue_date": "2026-04-01",
                "payment_terms_days": terms,
                "lines": [{ "description": "Palvelu", "unit_price_net": "100.00", "vat_code": "ALV255" }]
            }),
        );
        let invoice = &r["structuredContent"]["invoice"];
        assert_eq!(invoice["payment_terms_days"], expected, "{}", text(&r));
    }

    let mut update = |terms: Value| {
        let args = json!({ "contact_id": contact["id"], "payment_terms_days": terms });
        call(&mut server, "update_contact", args)
    };
    let r = update(json!("0"));
    assert_eq!(r["structuredContent"]["payment_terms_days"], 0);
    assert_eq!(update(json!("viikko"))["isError"], true);
    assert_eq!(update(json!("366"))["isError"], true);
    let r = update(Value::Null);
    assert_eq!(r["isError"], false, "{}", text(&r));
    assert_eq!(
        r["structuredContent"].get("payment_terms_days"),
        Some(&Value::Null)
    );

    let all = call(
        &mut server,
        "list_accounts",
        json!({ "include_headings": "true" }),
    );
    let postable = call(
        &mut server,
        "list_accounts",
        json!({ "include_headings": "False" }),
    );
    let count = |r: &Value| r["structuredContent"]["count"].as_u64().unwrap();
    assert!(count(&all) > count(&postable));

    let r = call(&mut server, "list_vouchers", json!({ "limit": -1 }));
    assert_eq!(text(&r), "'limit' must be at least 1 (got -1)");
}

#[test]
fn hostile_report_templates_are_refused() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::StagingAllowDir);
    let row = |source: &str, items: &str| json!({ "name": "A", "source": source, "items": items });
    let many = vec![row("accounts", "3000"); 201];
    for (id, rows, reason) in [
        (None, json!([]), "ei ole yhtään riviä"),
        (None, json!(many), "liikaa rivejä"),
        (None, json!([row("rows", "1")]), "vain sitä ylempiä"),
        (
            None,
            json!([row("rows", "2"), row("rows", "1")]),
            "vain sitä ylempiä",
        ),
        (None, json!([row("sql", "x")]), "invalid 'rows'"),
        (
            None,
            json!([row("accounts", &"1".repeat(1_000_000))]),
            "liian pitkä",
        ),
        (Some(""), json!([row("accounts", "3000")]), "ei löydy"),
        (Some("rt-x"), json!([row("accounts", "3000")]), "ei löydy"),
    ] {
        let mut args = json!({ "name": "Oma", "rows": rows });
        if let Some(id) = id {
            args["template_id"] = json!(id);
        }
        let result = call(&mut server, "save_report_template", args);
        assert_eq!(result["isError"], true);
        assert!(
            text(&result).contains(reason),
            "{reason}: {}",
            text(&result)
        );
    }
    let listed = call(&mut server, "list_report_templates", json!({}));
    assert_eq!(listed["structuredContent"]["count"], 0);
    assert_integrity(&mut server);
}

#[test]
fn receipt_content_that_is_not_base64_is_refused() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    for content in ["ééé", "äääää", "dataé", "data:é", "€", "data:;base64,ä"] {
        let receipt = json!({ "filename": "a.pdf", "content_base64": content });
        let mut args = json!({
            "entry_date": "2026-03-01", "description": "Kuitti", "receipts": [receipt],
            "lines": [
                { "account_code": "4000", "side": "debit", "amount": "5.00" },
                { "account_code": "1910", "side": "credit", "amount": "5.00" }
            ]
        });
        for tool in ["create_staged_voucher", "commit_voucher"] {
            let r = call(&mut server, tool, args.clone());
            assert_eq!(r["isError"], true, "{tool} {content}");
        }
        args = receipt;
        for (tool, key) in [
            ("attach_staged_receipt", "staged_voucher_id"),
            ("attach_receipt", "voucher_id"),
        ] {
            let mut args = args.clone();
            args[key] = json!("x");
            assert_eq!(call(&mut server, tool, args)["isError"], true, "{tool}");
        }
    }
    assert_eq!(committed_count(&mut server), 0);
}

#[test]
fn ledgers_are_not_read_as_statements_under_any_name() {
    let fx = Fixture::new();
    std::fs::copy(&fx.ledger, fx.allowed.join("other.kirja")).unwrap();
    std::fs::copy(&fx.ledger, fx.allowed.join("other.csv")).unwrap();
    std::fs::hard_link(&fx.ledger, fx.allowed.join("same.csv")).unwrap();
    let mut log = vec![0x37, 0x7F, 0x06, 0x82];
    log.extend(b";a;b\n");
    std::fs::write(fx.allowed.join("log.csv"), log).unwrap();
    let mut server = fx.server(Mode::StagingAllowDir);
    for name in ["other.kirja", "other.csv", "same.csv", "log.csv"] {
        let path = fx.allowed.join(name).display().to_string();
        for (tool, key) in [
            ("inspect_csv_statement", "csv_path"),
            ("preview_csv_statement", "csv_path"),
            ("preview_camt053", "xml_path"),
            ("attach_staged_receipt", "file_path"),
        ] {
            let mut args = json!({ key: path });
            if key == "file_path" {
                args["staged_voucher_id"] = json!("x");
            }
            let r = call(&mut server, tool, args);
            assert_eq!(r["isError"], true, "{tool} {name}");
            assert!(
                text(&r).contains("access denied"),
                "{tool} {name}: {}",
                text(&r)
            );
        }
    }
}

#[test]
fn receipt_names_are_checked_on_both_routes() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let pdf = b"%PDF-1.4\n%%EOF\n";
    let voucher = json!({
        "entry_date": "2026-03-01", "description": "Kuitti",
        "lines": [
            { "account_code": "4000", "side": "debit", "amount": "5.00" },
            { "account_code": "1910", "side": "credit", "amount": "5.00" }
        ]
    });
    let r = call(&mut server, "create_staged_voucher", voucher);
    let id = r["structuredContent"]["staged_voucher"]["id"].clone();
    let mut names = vec!["lasku\u{202e}fdp.exe.pdf"];
    if cfg!(unix) {
        names.push("a\nb.pdf");
    }
    for name in names {
        let path = fx.allowed.join(name);
        std::fs::write(&path, pdf).unwrap();
        for args in [
            json!({ "staged_voucher_id": id, "file_path": path.display().to_string() }),
            json!({ "staged_voucher_id": id, "filename": name, "content_base64": B64.encode(pdf) }),
        ] {
            let r = call(&mut server, "attach_staged_receipt", args);
            assert_eq!(r["isError"], true, "{name:?}");
        }
    }
}

#[test]
fn a_long_csv_header_can_be_given_back_as_a_column() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let header = "D".repeat(300);
    let path = fx.allowed.join("tiliote.csv");
    let csv = format!("Pvm;Summa;Viesti;{header}\n01.03.2026;-5,00;a;b\n");
    std::fs::write(&path, csv).unwrap();
    let path = path.display().to_string();
    let r = call(
        &mut server,
        "inspect_csv_statement",
        json!({ "csv_path": path }),
    );
    let shown = r["structuredContent"]["headers"][3].clone();
    assert_eq!(shown.as_str().unwrap().chars().count(), 200, "{r}");
    for column in [shown, json!(header)] {
        let r = call(
            &mut server,
            "preview_csv_statement",
            json!({ "csv_path": path, "desc_col": column }),
        );
        assert_ne!(r["isError"], true, "{r}");
        assert_eq!(
            r["structuredContent"]["events"][0]["description"], "b",
            "{r}"
        );
    }
}

#[test]
fn voucher_texts_and_lines_have_limits() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let long = "a".repeat(30_000);
    let args = |field: &str, lines: usize| {
        let line = |side: &str| json!({ "account_code": "1910", "side": side, "amount": "1.00" });
        let mut args = json!({
            "entry_date": "2026-03-01", "description": "Tosite",
            "lines": (0..lines).map(|i| line(["debit", "credit"][i % 2])).collect::<Vec<_>>()
        });
        match field {
            "" => {}
            "line" => args["lines"][0]["description"] = json!(long),
            field => args[field] = json!(long),
        }
        args
    };
    for (field, lines) in [
        ("description", 2),
        ("reference", 2),
        ("line", 2),
        ("", 20_000),
    ] {
        for tool in ["commit_voucher", "create_staged_voucher"] {
            let r = call(&mut server, tool, args(field, lines));
            assert_eq!(r["isError"], true, "{tool} {field}");
        }
    }
    let r = call(&mut server, "create_staged_voucher", args("notes", 2));
    assert_eq!(r["isError"], true);
    let r = call(&mut server, "list_staged_vouchers", json!({}));
    assert_eq!(r["structuredContent"]["staged_vouchers"], json!([]));
    assert_eq!(committed_count(&mut server), 0);
    assert_integrity(&mut server);
}

#[test]
fn a_vat_rate_outside_0_to_100_is_refused() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    let voucher = |rate: &str| {
        json!({ "entry_date": "2026-02-01", "description": "Myynti", "lines": [
            { "account_code": "1910", "side": "debit", "amount": "125.50" },
            { "account_code": "3000", "side": "credit", "amount": "125.50",
              "vat_code": "ALV255", "vat_rate": rate }
        ]})
    };
    for rate in ["1000", "-25.5", "100.01"] {
        for tool in ["commit_voucher", "create_staged_voucher"] {
            let r = call(&mut server, tool, voucher(rate));
            assert_eq!(r["isError"], true, "{tool} {rate}: {r}");
            let message = text(&r);
            assert!(
                message.contains("vat_rate must be between 0 and 100"),
                "{tool} {rate}: {message}"
            );
        }
    }
    assert_eq!(committed_count(&mut server), 0);
    let r = call(&mut server, "commit_voucher", voucher("25,5"));
    assert_ne!(r["isError"], true, "{r}");
}
