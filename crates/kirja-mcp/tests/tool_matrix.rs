//! Calls every MCP tool once in each permission mode.
//!
//! For each mode the rule is: a tool that `tools/list` shows must work with valid
//! arguments, and a tool that it hides must be refused. This keeps the advertised list
//! and the dispatcher's permission checks from drifting apart, and makes sure a new tool
//! cannot be added without being classified here.

mod common;

use std::collections::BTreeSet;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use common::{call, text, tool_names, Fixture, Mode};
use kirja_storage::LedgerStore;
use serde_json::{json, Value};

const PDF: &[u8] = b"%PDF-1.4\n% kirja test receipt\n%%EOF\n";

/// The smallest valid PNG, one pixel.
const PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

const CSV: &str = "P\u{e4}iv\u{e4}ys;Summa EUR;Osapuoli;Lis\u{e4}tieto;Viitenro\n\
10.02.2026;+1 255,00;Asiakas Oy;Konsultointi helmikuu;RF18539007547034\n\
14.02.2026;-251,00;Pilvipalvelu Oy;Palvelinmaksu;998877\n";

const CAMT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02">
  <BkToCstmrStmt>
    <Stmt>
      <Id>STMT-2026-01</Id>
      <Acct><Id><IBAN>FI2112345600000785</IBAN></Id><Ccy>EUR</Ccy></Acct>
      <Ntry>
        <Amt Ccy="EUR">49.90</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <Sts>BOOK</Sts>
        <BookgDt><Dt>2026-01-22</Dt></BookgDt>
        <NtryDtls><TxDtls>
          <RltdPties><Cdtr><Nm>Elisa Oyj</Nm></Cdtr></RltdPties>
          <RmtInf><Ustrd>Puhelinlasku</Ustrd></RmtInf>
        </TxDtls></NtryDtls>
      </Ntry>
    </Stmt>
  </BkToCstmrStmt>
</Document>"#;

fn lines(amount: &str) -> Value {
    json!([
        { "account_code": "4000", "side": "debit", "amount": amount },
        { "account_code": "1910", "side": "credit", "amount": amount }
    ])
}

fn ok(result: &Value, what: &str) -> Value {
    assert_eq!(result["isError"], false, "{what} failed: {}", text(result));
    result["structuredContent"].clone()
}

fn id_at(value: &Value, path: &[&str]) -> String {
    let mut cur = value;
    for key in path {
        cur = &cur[*key];
    }
    cur.as_str()
        .unwrap_or_else(|| panic!("no string at {path:?} in {value}"))
        .to_string()
}

fn report_template(name: &str) -> Value {
    json!({ "name": name, "rows": [
        { "name": "Ostot", "source": "accounts", "items": "4000-4999", "turn_sign": true },
        { "name": "Vero", "source": "vat", "items": "OSTO255" },
        { "name": "Yhteensä", "source": "rows", "items": "1-2" }
    ]})
}

/// Ids of records the matrix operates on. Each destructive tool gets its own record so
/// the order of calls does not matter.
struct Seed {
    voucher_id: String,
    fiscal_year_id: String,
    staged_id: String,
    staged_to_delete: String,
    staged_to_commit: String,
    staged_receipt_id: String,
    photo_id: String,
    contact_id: String,
    template_id: String,
    invoice_id: String,
    invoice_to_delete: String,
}

fn seed(fx: &Fixture) -> Seed {
    {
        let mut store = LedgerStore::open(&fx.ledger).unwrap();
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                iban: Some("FI21 1234 5600 0007 85".into()),
                bic: Some("NDEAFIHH".into()),
                street_address: Some("Esimerkkikatu 10".into()),
                postal_code: Some("00100".into()),
                city: Some("Helsinki".into()),
                einvoice_address: Some("003712345678".into()),
                einvoice_operator: Some("003721291126".into()),
                ..Default::default()
            })
            .unwrap();
    }
    std::fs::write(fx.allowed.join("tiliote.csv"), CSV).unwrap();
    std::fs::write(fx.allowed.join("tiliote.xml"), CAMT).unwrap();
    std::fs::write(fx.allowed.join("kuitti.pdf"), PDF).unwrap();

    let mut s = fx.server(Mode::DirectCommit);
    let committed = ok(
        &call(
            &mut s,
            "commit_voucher",
            json!({ "entry_date": "2026-02-01", "description": "Seed", "lines": lines("10.00") }),
        ),
        "seed commit_voucher",
    );
    let voucher_id = id_at(&committed, &["voucher", "id"]);
    let fiscal_year_id = id_at(&committed, &["voucher", "fiscal_year_id"]);

    let mut staged = |desc: &str| {
        let r = ok(
            &call(
                &mut s,
                "create_staged_voucher",
                json!({
                    "entry_date": "2026-02-02",
                    "description": desc,
                    "lines": lines("20.00"),
                    "receipts": [{ "filename": "kuitti.pdf", "content_base64": B64.encode(PDF) }]
                }),
            ),
            "seed create_staged_voucher",
        );
        (
            id_at(&r, &["staged_voucher", "id"]),
            id_at(&r["receipts"][0], &["id"]),
        )
    };
    let (staged_id, _) = staged("Staged A");
    let (staged_to_delete, _) = staged("Staged B");
    let (staged_to_commit, _) = staged("Staged C");
    let (_, staged_receipt_id) = staged("Staged D");

    let photo = ok(
        &call(
            &mut s,
            "attach_staged_receipt",
            json!({
                "staged_voucher_id": staged_id,
                "filename": "kuitti.png",
                "content_base64": PNG_BASE64
            }),
        ),
        "seed attach_staged_receipt",
    );
    let photo_id = id_at(&photo, &["id"]);

    let contact = ok(
        &call(
            &mut s,
            "create_contact",
            json!({
                "name": "Asiakas Oy",
                "einvoice_address": "003723456789",
                "einvoice_operator": "003723327487"
            }),
        ),
        "seed create_contact",
    );
    let contact_id = id_at(&contact, &["id"]);
    let template = ok(
        &call(&mut s, "save_report_template", report_template("Kulut")),
        "seed save_report_template",
    );
    let template_id = id_at(&template, &["template", "id"]);

    let mut invoice = || {
        let r = ok(
            &call(
                &mut s,
                "create_invoice_draft",
                json!({
                    "contact_id": contact_id,
                    "issue_date": "2026-05-01",
                    "due_date": "2026-05-15",
                    "lines": [{
                        "description": "Konsultointi",
                        "quantity": "2",
                        "unit": "h",
                        "unit_price_net": "100.00",
                        "vat_code": "ALV255"
                    }]
                }),
            ),
            "seed create_invoice_draft",
        );
        id_at(&r, &["invoice", "id"])
    };
    let invoice_id = invoice();
    let invoice_to_delete = invoice();

    Seed {
        voucher_id,
        fiscal_year_id,
        staged_id,
        staged_to_delete,
        staged_to_commit,
        staged_receipt_id,
        photo_id,
        contact_id,
        template_id,
        invoice_id,
        invoice_to_delete,
    }
}

/// Every tool with valid arguments, in an order where dependent calls come after the
/// call they depend on (`finalize_invoice` before `record_invoice_payment`).
fn calls(fx: &Fixture, seed: &Seed) -> Vec<(&'static str, Value)> {
    let path = |name: &str| fx.allowed.join(name).display().to_string();
    vec![
        ("get_ledger_overview", json!({})),
        ("list_accounts", json!({ "search": "pankki" })),
        ("list_vat_codes", json!({})),
        ("list_vouchers", json!({ "limit": 10 })),
        ("get_voucher", json!({ "voucher_id": seed.voucher_id })),
        (
            "get_report",
            json!({ "report_type": "tase", "format": "json" }),
        ),
        ("list_report_templates", json!({})),
        (
            "run_report_template",
            json!({ "template": seed.template_id, "start_date": "2026-02-01" }),
        ),
        ("check_integrity", json!({})),
        (
            "compute_vat",
            json!({ "amount": "125.50", "vat_rate": "25.5", "mode": "from_gross" }),
        ),
        (
            "validate_voucher",
            json!({ "entry_date": "2026-03-01", "description": "Check", "lines": lines("5.00") }),
        ),
        ("list_staged_vouchers", json!({ "status": "all" })),
        (
            "get_staged_voucher",
            json!({ "staged_voucher_id": seed.staged_id }),
        ),
        ("get_receipt", json!({ "receipt_id": seed.photo_id })),
        ("compute_finnish_reference", json!({ "base": "123456" })),
        ("list_contacts", json!({})),
        ("list_invoices", json!({})),
        ("get_invoice", json!({ "invoice_id": seed.invoice_id })),
        ("get_receivables_summary", json!({ "as_of": "2026-12-31" })),
        (
            "inspect_csv_statement",
            json!({ "csv_path": path("tiliote.csv") }),
        ),
        (
            "preview_csv_statement",
            json!({
                "csv_path": path("tiliote.csv"),
                "date_col": "Päiväys",
                "amount_col": "Summa EUR",
                "counterparty_col": "Osapuoli",
                "desc_col": "Lisätieto",
                "ref_col": "Viitenro"
            }),
        ),
        (
            "preview_camt053",
            json!({ "xml_path": path("tiliote.xml") }),
        ),
        (
            "create_staged_voucher",
            json!({ "entry_date": "2026-03-02", "description": "New draft", "lines": lines("7.00") }),
        ),
        (
            "update_staged_voucher",
            json!({ "staged_voucher_id": seed.staged_id, "notes": "Updated by the matrix test" }),
        ),
        (
            "delete_staged_voucher",
            json!({ "staged_voucher_id": seed.staged_to_delete }),
        ),
        (
            "attach_staged_receipt",
            json!({
                "staged_voucher_id": seed.staged_id,
                "filename": "toinen.pdf",
                "content_base64": B64.encode(PDF)
            }),
        ),
        (
            "delete_staged_receipt",
            json!({ "staged_receipt_id": seed.staged_receipt_id }),
        ),
        ("create_contact", json!({ "name": "Toinen Oy" })),
        (
            "update_contact",
            json!({ "contact_id": seed.contact_id, "city": "Tampere" }),
        ),
        ("save_report_template", report_template("Toinen")),
        (
            "create_invoice_draft",
            json!({
                "buyer_name": "Kolmas Oy",
                "lines": [{ "description": "Työ", "quantity": "1", "unit_price_net": "50.00", "vat_code": "ALV255" }]
            }),
        ),
        (
            "delete_invoice_draft",
            json!({ "invoice_id": seed.invoice_to_delete }),
        ),
        (
            "export_report_pdf",
            json!({ "report_type": "tase", "output_path": path("tase.pdf") }),
        ),
        (
            "export_report_template",
            json!({ "template": "Kulut", "output_path": path("oma.csv") }),
        ),
        (
            "export_invoice_pdf",
            json!({ "invoice_id": seed.invoice_id, "output_path": path("lasku.pdf") }),
        ),
        (
            "export_invoice_finvoice",
            json!({ "invoice_id": seed.invoice_id, "output_path": path("lasku.xml") }),
        ),
        (
            "finalize_invoice",
            json!({ "invoice_id": seed.invoice_id, "booking_mode": "commit" }),
        ),
        (
            "record_invoice_payment",
            json!({ "invoice_id": seed.invoice_id, "paid_at": "2026-05-10", "create_voucher": true }),
        ),
        (
            "commit_staged_voucher",
            json!({ "staged_voucher_id": seed.staged_to_commit }),
        ),
        (
            "commit_voucher",
            json!({ "entry_date": "2026-03-03", "description": "Direct", "lines": lines("3.00") }),
        ),
        (
            "reverse_voucher",
            json!({ "voucher_id": seed.voucher_id, "reversal_date": "2026-03-04" }),
        ),
        ("set_voucher_series_mode", json!({ "mode": "single" })),
        (
            "attach_receipt",
            json!({
                "voucher_id": seed.voucher_id,
                "filename": "kuitti.pdf",
                "content_base64": B64.encode(PDF)
            }),
        ),
        // `fiscal_year_id` is accepted by many tools; make sure a real one works too.
        (
            "list_vouchers",
            json!({ "fiscal_year_id": seed.fiscal_year_id }),
        ),
    ]
}

/// Words that show a refusal came from the permission layer, not from bad arguments.
const REFUSAL_MARKERS: [&str; 4] = [
    "--read-only",
    "--allow-direct-commit",
    "--allow-dir",
    "read-only",
];

#[test]
fn every_tool_works_when_listed_and_is_refused_when_hidden() {
    for mode in Mode::ALL {
        let fx = Fixture::new();
        let seed = seed(&fx);
        let mut server = fx.server(mode);
        let listed: BTreeSet<String> = tool_names(&mut server).into_iter().collect();

        for (name, args) in calls(&fx, &seed) {
            let result = call(&mut server, name, args);
            let msg = text(&result);
            if listed.contains(name) {
                assert_eq!(
                    result["isError"],
                    false,
                    "[{}] listed tool {name} failed: {msg}",
                    mode.slug()
                );
            } else {
                assert_eq!(
                    result["isError"],
                    true,
                    "[{}] hidden tool {name} was allowed to run",
                    mode.slug()
                );
                assert!(
                    REFUSAL_MARKERS.iter().any(|m| msg.contains(m)),
                    "[{}] hidden tool {name} failed, but not with a permission error: {msg}",
                    mode.slug()
                );
            }
        }

        // The ledger must stay consistent whatever the mode allowed.
        let integrity = call(&mut server, "check_integrity", json!({}));
        assert_eq!(
            integrity["structuredContent"]["ok"],
            true,
            "[{}] integrity check failed after the matrix: {}",
            mode.slug(),
            text(&integrity)
        );
    }
}

#[test]
fn matrix_covers_every_tool_the_server_can_list() {
    let fx = Fixture::new();
    let seed = seed(&fx);
    let covered: BTreeSet<&str> = calls(&fx, &seed).iter().map(|(n, _)| *n).collect();
    let mut server = fx.server(Mode::DirectCommit);
    for name in tool_names(&mut server) {
        assert!(
            covered.contains(name.as_str()),
            "tool '{name}' is not covered by tool_matrix.rs: add a call with valid arguments"
        );
    }
}

#[test]
fn unknown_tool_is_a_tool_error_not_a_crash() {
    let fx = Fixture::new();
    for mode in Mode::ALL {
        let mut server = fx.server(mode);
        let r = call(&mut server, "drop_all_tables", json!({}));
        assert_eq!(r["isError"], true);
        assert!(text(&r).contains("unknown tool"));
    }
}

#[test]
fn statement_previews_mark_what_may_already_be_booked() {
    let fx = Fixture::new();
    std::fs::write(
        fx.allowed.join("a.csv"),
        "Pvm;Summa;Saaja\n12.02.2026;-9,90;Elisa Oyj\n13.02.2026;-9,90;Elisa Oyj\n",
    )
    .unwrap();
    std::fs::write(
        fx.allowed.join("a.xml"),
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Ntry><Amt Ccy="EUR">9.90</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-02-12</Dt></BookgDt></Ntry></Stmt></BkToCstmrStmt></Document>"#,
    )
    .unwrap();
    call(
        &mut fx.server(Mode::DirectCommit),
        "commit_voucher",
        json!({ "entry_date": "2026-02-12", "description": "Puhelin", "lines": [
            { "account_code": "4000", "side": "debit", "amount": "9.90" },
            { "account_code": "1910", "side": "credit", "amount": "9.90" }
        ]}),
    );
    let mut server = fx.server(Mode::StagingAllowDir);
    let path = |name: &str| fx.allowed.join(name).display().to_string();
    let res = call(
        &mut server,
        "preview_csv_statement",
        json!({ "csv_path": path("a.csv") }),
    );
    let csv = &res["structuredContent"];
    assert_eq!(csv["possible_duplicate_count"], 1, "{}", text(&res));
    assert_eq!(
        csv["events"][0]["possible_duplicate"]["voucher_description"],
        "Puhelin"
    );
    assert!(csv["events"][1]["possible_duplicate"].is_null());
    // Another seller than that of the voucher
    assert!(csv["events"][1]["history_voucher"].is_null());
    assert_eq!(csv["open_account_count"], 1);
    std::fs::write(
        fx.allowed.join("b.csv"),
        "Pvm;Summa;Saaja\n13.03.2026;-19,90;Puhelin\n",
    )
    .unwrap();
    let res = call(
        &mut server,
        "preview_csv_statement",
        json!({ "csv_path": path("b.csv") }),
    );
    let csv = &res["structuredContent"];
    assert_eq!(csv["events"][0]["history_voucher"]["voucher"], "MU-0001");
    assert_eq!(csv["events"][0]["target_account"], "4000");
    assert_eq!(csv["history_suggestion_count"], 1);
    let res = call(
        &mut server,
        "preview_csv_statement",
        json!({ "csv_path": path("a.csv"), "vat_rate": "25" }),
    );
    assert_eq!(res["isError"], true);
    assert!(
        text(&res).contains("Verokannalle 25 % ei ole ALV-koodia"),
        "{}",
        text(&res)
    );
    let res = call(
        &mut server,
        "preview_camt053",
        json!({ "xml_path": path("a.xml") }),
    );
    let camt = &res["structuredContent"];
    assert_eq!(camt["possible_duplicate_count"], 1, "{}", text(&res));
    assert!(camt["reconciled_entries"][0]["possible_duplicate"].is_object());
    assert_eq!(camt["blocked_count"], 0);
    assert!(camt["reconciled_entries"][0]["blocked"].is_null());

    // An account that is not in the ledger
    let res = call(
        &mut server,
        "preview_camt053",
        json!({ "xml_path": path("a.xml"), "default_contra": "9999" }),
    );
    let camt = &res["structuredContent"];
    assert_eq!(camt["blocked_count"], 1, "{}", text(&res));
    let reason = camt["reconciled_entries"][0]["blocked"].as_str().unwrap();
    assert!(reason.contains("9999"), "{reason}");
    assert!(camt["reconciled_entries"][0]["draft"].is_null());
    assert_eq!(camt["suggested_drafts"], json!([]));
    assert_eq!(camt["suggested_draft_count"], 0);
    let res = call(
        &mut server,
        "preview_csv_statement",
        json!({ "csv_path": path("a.csv"), "debit_account": "9999" }),
    );
    let csv = &res["structuredContent"];
    assert_eq!(csv["events"][0]["blocked"], reason, "{}", text(&res));

    // An entry belongs to the fiscal year of its date, also when a later one is open.
    let day = |year, month, day| chrono::NaiveDate::from_ymd_opt(year, month, day).unwrap();
    LedgerStore::open(&fx.ledger)
        .unwrap()
        .create_fiscal_year("Tilikausi 2027", day(2027, 1, 1), day(2027, 12, 31))
        .unwrap();
    for (tool, args) in [
        ("preview_camt053", json!({ "xml_path": path("a.xml") })),
        (
            "preview_csv_statement",
            json!({ "csv_path": path("a.csv") }),
        ),
    ] {
        let res = call(&mut server, tool, args);
        assert_eq!(
            res["structuredContent"]["blocked_count"],
            0,
            "{}",
            text(&res)
        );
    }
}

#[test]
fn a_blank_account_is_refused_and_not_replaced_by_the_default() {
    let fx = Fixture::new();
    let seed = seed(&fx);
    let calls = calls(&fx, &seed);
    let mut server = fx.server(Mode::DirectCommit);
    for (tool, keys) in [
        ("record_invoice_payment", &["bank_account"][..]),
        ("create_invoice_draft", &["receivable_account_code"]),
        ("preview_camt053", &["bank_account", "default_contra"]),
        (
            "preview_csv_statement",
            &[
                "bank_account",
                "credit_account",
                "debit_account",
                "vat_debit_account",
                "vat_credit_account",
            ],
        ),
    ] {
        let (_, args) = calls.iter().find(|(name, _)| *name == tool).unwrap();
        for key in keys {
            let mut args = args.clone();
            args[*key] = json!(" ");
            let res = call(&mut server, tool, args);
            assert_eq!(res["isError"], true, "{tool} {key}");
            let expected = format!("'{key}' is empty");
            assert!(text(&res).contains(&expected), "{}", text(&res));
        }
    }
    let (_, args) = calls
        .iter()
        .find(|(name, _)| *name == "create_invoice_draft")
        .unwrap();
    let mut args = args.clone();
    args["lines"][0]["account_code"] = json!("");
    let res = call(&mut server, "create_invoice_draft", args);
    assert!(
        text(&res).contains("'account_code' is empty"),
        "{}",
        text(&res)
    );
}

#[test]
fn an_impossible_period_is_refused_and_not_answered_with_nothing() {
    let fx = Fixture::new();
    seed(&fx);
    let mut server = fx.server(Mode::StagingAllowDir);
    let pdf = fx.allowed.join("raportti.pdf").display().to_string();
    let mut list = |tool: &str, start: &str, end: &str| {
        let mut args = json!({ "start_date": start, "end_date": end });
        if tool != "list_vouchers" {
            args["report_type"] = json!("paivakirja");
        }
        if tool == "export_report_pdf" {
            args["output_path"] = json!(pdf);
        }
        call(&mut server, tool, args)
    };
    for tool in ["list_vouchers", "get_report", "export_report_pdf"] {
        for (start, end, reason) in [
            ("2026-12-31", "2026-01-01", "Alkupäivä 31.12.2026 on"),
            ("2025-01-01", "2025-12-31", "Päivä 1.1.2025 ei ole"),
            ("2026-12-01", "2027-01-31", "Päivä 31.1.2027 ei ole"),
        ] {
            let res = list(tool, start, end);
            assert_eq!(res["isError"], true, "{tool}");
            assert!(text(&res).contains(reason), "{tool}: {}", text(&res));
        }
    }
    let res = list("list_vouchers", "2026-02-01", "2026-02-01");
    assert_eq!(
        ok(&res, "list_vouchers")["vouchers"][0]["voucher"]["entry_date"],
        "2026-02-01"
    );
}

#[test]
fn a_saved_template_is_calculated_replaced_and_exported() {
    let fx = Fixture::new();
    let seed = seed(&fx);
    let mut server = fx.server(Mode::StagingAllowDir);
    let args = json!({
        "template": "Kulut",
        "start_date": "2026-02-01",
        "end_date": "2026-02-28",
        "compare_start_date": "2026-03-01",
        "compare_end_date": "2026-03-31"
    });
    let report = ok(&call(&mut server, "run_report_template", args), "run");
    assert_eq!(report["rows"][2]["amount"], "10.00");
    assert_eq!(report["rows"][2]["compare_amount"], "0");

    let mut changed = report_template("Ostot");
    changed["template_id"] = json!(seed.template_id);
    changed["rows"][0]["items"] = json!("4000, 9999");
    ok(
        &call(&mut server, "save_report_template", changed),
        "replace",
    );
    let listed = ok(
        &call(&mut server, "list_report_templates", json!({})),
        "list",
    );
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["templates"][0]["name"], "Ostot");
    for name in ["oma.pdf", "oma.csv"] {
        let path = fx.allowed.join(name);
        let args = json!({ "template": seed.template_id, "output_path": path });
        let result = ok(
            &call(&mut server, "export_report_template", args.clone()),
            name,
        );
        assert!(result["notes"][0].as_str().unwrap().contains("9999"));
        assert!(std::fs::metadata(&path).unwrap().len() > 50);
        let again = call(&mut server, "export_report_template", args);
        assert!(
            text(&again).contains("refusing to overwrite"),
            "{}",
            text(&again)
        );
    }
}

#[test]
fn statement_previews_come_in_parts_with_the_counts_of_the_whole_file() {
    let fx = Fixture::new();
    let mut csv = String::from("Pvm;Summa;Nimi\n");
    let mut xml = String::from("<Document><BkToCstmrStmt><Stmt><Id>1</Id>");
    for i in 0..250 {
        // Every fifth can't be booked.
        let (amount, status) = if i % 5 == 0 {
            ("", "PDNG")
        } else {
            ("-1,00", "BOOK")
        };
        csv.push_str(&format!("01.03.2026;{amount};Nimi {i}\n"));
        xml.push_str(&format!(
            r#"<Ntry><Amt Ccy="EUR">1.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>{status}</Sts><BookgDt><Dt>2026-03-01</Dt></BookgDt><NtryRef>r{i}</NtryRef></Ntry>"#
        ));
    }
    xml.push_str("</Stmt></BkToCstmrStmt></Document>");
    let csv_path = fx.allowed.join("a.csv");
    let xml_path = fx.allowed.join("a.xml");
    std::fs::write(&csv_path, csv).unwrap();
    std::fs::write(&xml_path, xml).unwrap();
    let mut server = fx.server(Mode::StagingAllowDir);
    let mut preview = |tool: &str, page: Value| {
        let mut args = page;
        match tool {
            "preview_camt053" => args["xml_path"] = json!(xml_path),
            _ => args["csv_path"] = json!(csv_path),
        }
        let res = call(&mut server, tool, args);
        assert_eq!(res["isError"], false, "{}", text(&res));
        res["structuredContent"].clone()
    };
    let len = |v: &Value| v.as_array().unwrap().len();

    let first = preview("preview_csv_statement", json!({}));
    assert_eq!(
        (&first["event_count"], &first["skipped_row_count"]),
        (&json!(200), &json!(50))
    );
    assert_eq!(
        (len(&first["events"]), len(&first["skipped_rows"])),
        (100, 50)
    );
    let last = preview(
        "preview_csv_statement",
        json!({ "offset": 190, "limit": 500 }),
    );
    assert_eq!(
        (&last["event_count"], &last["returned"]),
        (&json!(200), &json!(10))
    );
    assert_eq!((len(&last["events"]), len(&last["skipped_rows"])), (10, 0));
    assert_eq!(last["events"][9]["description"], "Nimi 249");
    let none = preview("preview_csv_statement", json!({ "offset": i64::MAX }));
    assert_eq!(
        (&none["event_count"], len(&none["events"])),
        (&json!(200), 0)
    );

    let mut entries = 0;
    let mut drafts = 0;
    let mut skipped = 0;
    for offset in [0, 100, 200] {
        let page = preview("preview_camt053", json!({ "offset": offset }));
        assert_eq!(page["entry_count"], 250);
        assert_eq!(page["suggested_draft_count"], 200);
        assert_eq!(page["skipped_entry_count"], 50);
        assert_eq!(page["returned"], len(&page["statement"]["entries"]));
        assert_eq!(
            page["statement"]["entries"][0]["entry_reference"],
            format!("r{offset}")
        );
        assert_eq!(page["skipped_entries"][0]["index"], offset);
        assert_eq!(
            len(&page["reconciled_entries"]),
            len(&page["suggested_drafts"])
        );
        entries += len(&page["statement"]["entries"]);
        drafts += len(&page["suggested_drafts"]);
        skipped += len(&page["skipped_entries"]);
    }
    assert_eq!((entries, drafts, skipped), (250, 200, 50));
}
