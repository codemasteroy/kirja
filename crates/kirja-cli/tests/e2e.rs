use std::process::Command;

use encoding_rs::WINDOWS_1252;

fn kirja_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_kirja"))
}

#[test]
fn cli_full_end_to_end_lifecycle_and_typst_pdfs() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("koodipaja.kirja");

    // 1. Initialize .kirja ledger
    let out = kirja_bin()
        .args([
            "init",
            db.to_str().unwrap(),
            "--multi-series",
            "--org",
            "Koodipaja Oy",
            "--business-id",
            "2345678-0",
            "--domicile",
            "Helsinki",
            "--template",
            "liikekirjuri",
            "--fy-name",
            "Tilikausi 2026",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Attach a PDF receipt while committing a balanced VAT sales voucher
    let receipt_path = dir.path().join("lasku-001.pdf");
    let receipt_bytes = b"%PDF-1.4\n% E2E receipt\n%%EOF\n";
    std::fs::write(&receipt_path, receipt_bytes).unwrap();

    let out = kirja_bin()
        .args([
            "voucher",
            "add",
            db.to_str().unwrap(),
            "--date",
            "2026-01-15",
            "--series",
            "MY",
            "--desc",
            "Konsultointilasku #1",
            "--ref",
            "RF18539007547034",
            "--line",
            "1910:D:125.50",
            "--line",
            "3000:C:100.00:ALV255:25.50",
            "--line",
            "2939:C:25.50",
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "voucher add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2b. List and export the attached receipt back to disk with SHA-256 verification
    let add_stdout = String::from_utf8_lossy(&out.stdout);
    let voucher_id = add_stdout
        .lines()
        .find_map(|line| {
            let start = line.find("id=")? + 3;
            let rest = &line[start..];
            let end = rest.find(')')?;
            Some(rest[..end].to_string())
        })
        .expect("expected voucher id in voucher add output");

    let list_receipts_out = kirja_bin()
        .args([
            "receipt",
            "list",
            db.to_str().unwrap(),
            "--voucher",
            &voucher_id,
        ])
        .output()
        .unwrap();
    assert!(list_receipts_out.status.success());
    let receipts_stdout = String::from_utf8_lossy(&list_receipts_out.stdout);
    let receipt_id = receipts_stdout
        .lines()
        .next()
        .and_then(|line| line.split('|').next())
        .map(str::trim)
        .expect("expected receipt id in receipt list output");
    assert!(receipts_stdout.contains("lasku-001.pdf"));

    let exported_receipt_path = dir.path().join("exported-lasku-001.pdf");
    let export_out = kirja_bin()
        .args([
            "receipt",
            "export",
            db.to_str().unwrap(),
            "--id",
            receipt_id,
            "--output",
            exported_receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        export_out.status.success(),
        "receipt export failed: {}",
        String::from_utf8_lossy(&export_out.stderr)
    );
    assert_eq!(
        std::fs::read(&exported_receipt_path).unwrap(),
        receipt_bytes
    );

    // 3. Reject unbalanced voucher
    let out = kirja_bin()
        .args([
            "voucher",
            "add",
            db.to_str().unwrap(),
            "--date",
            "2026-01-16",
            "--series",
            "MU",
            "--desc",
            "Epätasapainoinen tosite",
            "--line",
            "1910:D:100.00",
            "--line",
            "3000:C:90.00",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "unbalanced voucher must be rejected");

    // 4. Import CAMT.053 bank statement XML and commit
    let camt_path = dir.path().join("tiliote.xml");
    std::fs::write(
        &camt_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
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
</Document>"#,
    )
    .unwrap();

    let out = kirja_bin()
        .args([
            "import-camt",
            db.to_str().unwrap(),
            "--input",
            camt_path.to_str().unwrap(),
            "--rule",
            "elisa=8560",
            "--commit",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "import-camt failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 5. Lock January VAT period
    let out = kirja_bin()
        .args([
            "lock-vat",
            db.to_str().unwrap(),
            "--start",
            "2026-01-01",
            "--end",
            "2026-01-31",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "lock-vat failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 6. Verify Kirjanpitolaki integrity audit
    let out = kirja_bin()
        .args(["check", db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("OK:"));

    // 7. Generate offline embedded Typst PDFs for all 5 statutory reports
    for rep in ["paivakirja", "paakirja", "tuloslaskelma", "tase", "alv"] {
        let pdf_path = dir.path().join(format!("{rep}.pdf"));
        let out = kirja_bin()
            .args([
                "report",
                db.to_str().unwrap(),
                "--type",
                rep,
                "--format",
                "pdf",
                "--output",
                pdf_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "report {rep} pdf failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bytes = std::fs::read(&pdf_path).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "{rep} not valid PDF");
    }

    // 7b. Export single-voucher PDF, journal CSV, and complete audit package ZIP
    let voucher_pdf_path = dir.path().join("tosite-MY-0001.pdf");
    let out = kirja_bin()
        .args([
            "voucher",
            "pdf",
            db.to_str().unwrap(),
            "--id",
            &voucher_id,
            "--output",
            voucher_pdf_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "voucher pdf failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(std::fs::read(&voucher_pdf_path)
        .unwrap()
        .starts_with(b"%PDF-"));

    let journal_csv_path = dir.path().join("paivakirja.csv");
    let out = kirja_bin()
        .args([
            "report",
            db.to_str().unwrap(),
            "--type",
            "paivakirja",
            "--format",
            "csv",
            "--output",
            journal_csv_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "report paivakirja csv failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let csv_text = std::fs::read_to_string(&journal_csv_path).unwrap();
    assert!(csv_text.contains("MY-0001"));
    assert!(csv_text.contains("125,50"));

    let audit_zip_path = dir.path().join("tilintarkastus-2026.zip");
    let out = kirja_bin()
        .args([
            "export-audit",
            db.to_str().unwrap(),
            "--output",
            audit_zip_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "export-audit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let zip_bytes = std::fs::read(&audit_zip_path).unwrap();
    assert!(zip_bytes.starts_with(b"PK\x03\x04"));
    assert!(String::from_utf8_lossy(&zip_bytes).contains("lasku-001.pdf"));

    // 8. Import legacy Windows-1252 Tappio .tlk into a new .kirja file via --create
    let tlk_path = dir.path().join("legacy.tlk");
    let tlk_src = r#"(identity "Tappio" version "versio 0.22" finances
      (fiscal-year "Yhdistys ry 2025" (date 2025 1 1) (date 2025 12 31)
        ((asset "1910" "Pankkitili") (income "3500" "Jäsenmaksut"))
        ((document 1 (date 2025 5 1) "Kevään jäsenmaksut"
          (entry "1910" (money 12000))
          (entry "3500" (money -12000))))))"#;
    let (win1252, _, _) = WINDOWS_1252.encode(tlk_src);
    std::fs::write(&tlk_path, &*win1252).unwrap();

    let imported_db = dir.path().join("imported.kirja");
    let out = kirja_bin()
        .args([
            "import-tlk",
            imported_db.to_str().unwrap(),
            "--input",
            tlk_path.to_str().unwrap(),
            "--create",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "import-tlk failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = kirja_bin()
        .args(["check", imported_db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
fn cli_import_csv_inspect_custom_headers_vat_and_integrity() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("csv-test.kirja");

    // 1. Initialize ledger
    let out = kirja_bin()
        .args([
            "init",
            db.to_str().unwrap(),
            "--multi-series",
            "--org",
            "CSV Testi Oy",
            "--template",
            "liikekirjuri",
            "--fy-name",
            "Tilikausi 2026",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Write a non-standard bank CSV with custom Finnish headers
    let csv_path = dir.path().join("tiliote.csv");
    let csv_src = concat!(
        "Päiväys;Summa EUR;Osapuoli;Lisätieto;Viitenro\n",
        "10.02.2026;+1 255,00;Asiakas Oy;Konsultointi helmikuu;RF18539007547034\n",
        "14.02.2026;-251,00;Pilvipalvelu Oy;Palvelinmaksu;998877\n",
    );
    std::fs::write(&csv_path, csv_src).unwrap();

    // 3. Inspect headers
    let out = kirja_bin()
        .args([
            "import-csv",
            db.to_str().unwrap(),
            "--input",
            csv_path.to_str().unwrap(),
            "--inspect",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let inspect_out = String::from_utf8_lossy(&out.stdout);
    assert!(inspect_out.contains("Päiväys"));
    assert!(inspect_out.contains("Osapuoli"));

    // 4. Commit with explicit header selection and 25.5% VAT split
    let out = kirja_bin()
        .args([
            "import-csv",
            db.to_str().unwrap(),
            "--input",
            csv_path.to_str().unwrap(),
            "--date-col",
            "Päiväys",
            "--amount-col",
            "Summa EUR",
            "--counterparty-col",
            "Osapuoli",
            "--desc-col",
            "Lisätieto",
            "--ref-col",
            "Viitenro",
            "--credit-account",
            "3000",
            "--debit-account",
            "7750",
            "--vat-rate",
            "25.5",
            "--commit",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "import-csv commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let commit_out = String::from_utf8_lossy(&out.stdout);
    assert!(commit_out.contains("Committed PA-0001"));
    assert!(commit_out.contains("Committed PA-0002"));

    // 5. Verify Kirjanpitolaki integrity and ALV-laskelma report
    let out = kirja_bin()
        .args(["check", db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = kirja_bin()
        .args([
            "report",
            db.to_str().unwrap(),
            "--type",
            "alv",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "alv report failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let alv_json = String::from_utf8_lossy(&out.stdout);
    assert!(
        alv_json.contains("\"total_sales_vat\": \"255.00\""),
        "unexpected alv json: {alv_json}"
    );
    assert!(
        alv_json.contains("\"total_deductible_vat\": \"51.00\""),
        "unexpected alv json: {alv_json}"
    );
    assert!(
        alv_json.contains("\"net_vat_payable\": \"204.00\""),
        "unexpected alv json: {alv_json}"
    );
}

#[test]
fn cli_draft_commands_and_mcp_stdio_roundtrip() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mcp_e2e.kirja");

    // 1. Init ledger
    let out = kirja_bin()
        .args([
            "init",
            db.to_str().unwrap(),
            "--multi-series",
            "--org",
            "MCP E2E Oy",
            "--business-id",
            "9876543-0",
            "--template",
            "liikekirjuri",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());

    // 2. Spawn `kirja mcp <file>` over real stdio pipes, initialize, create a staging draft, and query overview
    let mut child = kirja_bin()
        .args(["mcp", db.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kirja mcp");

    {
        let stdin = child.stdin.as_mut().unwrap();
        let reqs = [
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2024-11-05" }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "create_staged_voucher",
                    "arguments": {
                        "series_code": "MY",
                        "entry_date": "2026-02-01",
                        "description": "MCP-luonnos #1",
                        "notes": "Ehdotettu tili 3000",
                        "lines": [
                            { "account_code": "1910", "side": "debit", "amount": "125.50" },
                            { "account_code": "3000", "side": "credit", "amount": "100.00", "vat_code": "ALV255" },
                            { "account_code": "2939", "side": "credit", "amount": "25.50" }
                        ]
                    }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "get_ledger_overview",
                    "arguments": {}
                }
            }),
        ];
        for req in &reqs {
            writeln!(stdin, "{}", serde_json::to_string(req).unwrap()).unwrap();
        }
    }

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "kirja mcp exited non-zero: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(
        lines.len(),
        3,
        "expected 3 JSON-RPC responses, got: {stdout}"
    );

    let r1: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(r1["result"]["serverInfo"]["name"], "kirja");

    let r2: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(r2["result"]["isError"], false);
    let draft_id = r2["result"]["structuredContent"]["staged_voucher"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let r3: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(r3["result"]["structuredContent"]["total_pending_drafts"], 1);

    // 3. Human reviews and commits the MCP-created draft via `kirja draft list` & `kirja draft commit`
    let list_out = kirja_bin()
        .args(["draft", "list", db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_str = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_str.contains("MCP-luonnos #1"));
    assert!(list_str.contains("src=mcp"));

    let commit_out = kirja_bin()
        .args(["draft", "commit", db.to_str().unwrap(), "--id", &draft_id])
        .output()
        .unwrap();
    assert!(
        commit_out.status.success(),
        "draft commit failed: {}",
        String::from_utf8_lossy(&commit_out.stderr)
    );
    assert!(String::from_utf8_lossy(&commit_out.stdout).contains("MY-0001"));

    // 4. Verify `kirja mcp --print-config` outputs valid mcpServers JSON
    let cfg_out = kirja_bin()
        .args(["mcp", db.to_str().unwrap(), "--print-config"])
        .output()
        .unwrap();
    assert!(cfg_out.status.success());
    let cfg_json: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&cfg_out.stdout)).unwrap();
    assert!(cfg_json["mcpServers"]["kirja"]["args"].is_array());

    // 5. Final integrity check passes
    let check_out = kirja_bin()
        .args(["check", db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(check_out.status.success());
}

#[test]
fn cli_rental_template_and_account_add_update_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("vuokra-asunto.kirja");

    // 1. Initialize a personal rental ledger using the Vuokraustoiminta template (no Y-tunnus)
    let init_out = kirja_bin()
        .args([
            "init",
            db.to_str().unwrap(),
            "--multi-series",
            "--org",
            "Oma vuokra-asunto",
            "--domicile",
            "Tampere",
            "--template",
            "vuokraustoiminta",
            "--fy-name",
            "Verovuosi 2026",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap();
    assert!(
        init_out.status.success(),
        "init vuokraustoiminta failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    // 2. Add a custom rental expense account
    let add_acc_out = kirja_bin()
        .args([
            "account",
            "add",
            db.to_str().unwrap(),
            "--code",
            "4150",
            "--name",
            "Laajakaista ja kaapeli-TV",
            "--type",
            "expense",
            "--parent",
            "4000H",
            "--vat",
            "VEROTON",
        ])
        .output()
        .unwrap();
    assert!(
        add_acc_out.status.success(),
        "account add failed: {}",
        String::from_utf8_lossy(&add_acc_out.stderr)
    );
    assert!(String::from_utf8_lossy(&add_acc_out.stdout).contains("Created account 4150"));

    // 3. Update the custom account name
    let upd_acc_out = kirja_bin()
        .args([
            "account",
            "update",
            db.to_str().unwrap(),
            "--code",
            "4150",
            "--name",
            "Taloyhtiölaajakaista",
        ])
        .output()
        .unwrap();
    assert!(
        upd_acc_out.status.success(),
        "account update failed: {}",
        String::from_utf8_lossy(&upd_acc_out.stderr)
    );

    // A heading with accounts under it stays a heading
    let heading_out = kirja_bin()
        .args(["account", "update", db.to_str().unwrap()])
        .args(["--code", "3000H", "--heading", "false"])
        .output()
        .unwrap();
    assert!(!heading_out.status.success());
    let err = String::from_utf8_lossy(&heading_out.stderr);
    assert!(err.contains("Otsikon '3000H' alla on tilejä"), "{err}");

    // 4. Record monthly rent income and expenses (maintenance + custom account)
    let rent_out = kirja_bin()
        .args([
            "voucher",
            "add",
            db.to_str().unwrap(),
            "--date",
            "2026-01-05",
            "--series",
            "PA",
            "--desc",
            "Tammikuun vuokra",
            "--line",
            "1910:D:950.00",
            "--line",
            "3000:C:950.00:VEROTON:0.00",
        ])
        .output()
        .unwrap();
    assert!(
        rent_out.status.success(),
        "rent voucher failed: {}",
        String::from_utf8_lossy(&rent_out.stderr)
    );

    let exp_out = kirja_bin()
        .args([
            "voucher",
            "add",
            db.to_str().unwrap(),
            "--date",
            "2026-01-10",
            "--series",
            "PA",
            "--desc",
            "Hoitovastike ja laajakaista",
            "--line",
            "4000:D:220.00:VEROTON:0.00",
            "--line",
            "4150:D:15.00:VEROTON:0.00",
            "--line",
            "1910:C:235.00",
        ])
        .output()
        .unwrap();
    assert!(
        exp_out.status.success(),
        "expense voucher failed: {}",
        String::from_utf8_lossy(&exp_out.stderr)
    );

    // 5. Verify income statement & full integrity audit
    let rep_out = kirja_bin()
        .args([
            "report",
            db.to_str().unwrap(),
            "--type",
            "tuloslaskelma",
            "--format",
            "text",
        ])
        .output()
        .unwrap();
    assert!(rep_out.status.success());
    let rep_text = String::from_utf8_lossy(&rep_out.stdout);
    assert!(rep_text.contains("950,00"));
    assert!(rep_text.contains("Taloyhtiölaajakaista"));
    assert!(rep_text.contains("715,00"));

    let check_out = kirja_bin()
        .args(["check", db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(check_out.status.success());
}

#[test]
fn e2e_invoice_barcode_reference_pdf_and_ledger_commit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("invoicing.kirja");

    // 1. Offline reference & virtual barcode calculator
    let ref_out = kirja_bin()
        .args([
            "ref",
            "123456",
            "--iban",
            "FI21 1234 5600 0007 85",
            "--amount",
            "1255.50",
            "--due",
            "2026-06-30",
        ])
        .output()
        .unwrap();
    assert!(
        ref_out.status.success(),
        "ref failed: {}",
        String::from_utf8_lossy(&ref_out.stderr)
    );
    let ref_stdout = String::from_utf8_lossy(&ref_out.stdout);
    assert!(ref_stdout.contains("12 34561"));
    assert!(ref_stdout.contains("421123456000007850012555000000000000000001234561260630"));

    // 2. Init ledger + configure seller IBAN/address
    let init_out = kirja_bin()
        .args([
            "init",
            db.to_str().unwrap(),
            "--org",
            "Laskutus Oy",
            "--business-id",
            "1234567-1",
            "--domicile",
            "Helsinki",
            "--template",
            "liikekirjuri",
            "--fy-name",
            "Tilikausi 2026",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap();
    assert!(init_out.status.success());

    let org_out = kirja_bin()
        .args([
            "org",
            "update",
            db.to_str().unwrap(),
            "--iban",
            "FI21 1234 5600 0007 85",
            "--bic",
            "NDEAFIHH",
            "--street",
            "Esimerkkikatu 10",
            "--postal-code",
            "00100",
            "--city",
            "Helsinki",
        ])
        .output()
        .unwrap();
    assert!(
        org_out.status.success(),
        "org update failed: {}",
        String::from_utf8_lossy(&org_out.stderr)
    );

    // 3. Create draft invoice
    let create_out = kirja_bin()
        .args([
            "invoice",
            "create",
            db.to_str().unwrap(),
            "--buyer",
            "Asiakas Oy",
            "--buyer-id",
            "2345678-0",
            "--date",
            "2026-05-01",
            "--due",
            "2026-05-15",
            "--line",
            "Konsultointi|10|h|100.00|ALV255|3000",
        ])
        .output()
        .unwrap();
    assert!(
        create_out.status.success(),
        "invoice create failed: {}",
        String::from_utf8_lossy(&create_out.stderr)
    );
    let create_stdout = String::from_utf8_lossy(&create_out.stdout);
    assert!(create_stdout.contains("10016"));
    assert!(create_stdout.contains("1 255,00"));
    let inv_id = create_stdout
        .split("[id=")
        .nth(1)
        .and_then(|s| s.split(']').next())
        .expect("invoice id in output")
        .to_string();

    // The delivery date is the invoice date unless given, and one in another year is noted.
    let show = |id: &str| {
        let out = kirja_bin()
            .args(["invoice", "show", db.to_str().unwrap(), "--id", id])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    assert!(show(&inv_id).contains("Delivery:   2026-05-01"));
    assert!(show(&inv_id).contains("Late int.:  statutory (Interest Act)"));
    let late = kirja_bin()
        .args([
            "invoice",
            "create",
            db.to_str().unwrap(),
            "--buyer",
            "Asiakas Oy",
            "--date",
            "2026-01-05",
            "--delivery-date",
            "2025-12-15",
            "--late-interest",
            "10,5",
            "--line",
            "Konsultointi|1|h|100.00|ALV255|3000",
        ])
        .output()
        .unwrap();
    assert!(late.status.success());
    assert!(String::from_utf8_lossy(&late.stderr).contains("Note: the delivery date 2025-12-15"));
    let late_out = String::from_utf8_lossy(&late.stdout);
    let late_id = late_out.split("[id=").nth(1).unwrap();
    let late_shown = show(late_id.split(']').next().unwrap());
    assert!(late_shown.contains("Delivery:   2025-12-15"));
    assert!(late_shown.contains("Late int.:  10.5 %"));
    // The ledger has no open year for the delivery date.
    let refused = kirja_bin()
        .args(["invoice", "finalize", db.to_str().unwrap(), "--id"])
        .args([late_id.split(']').next().unwrap(), "--by-delivery-date"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("ei voi päivätä toimituspäivälle"));

    // 4. Finalize invoice -> commit MY voucher + export offline PDF with barcode
    let pdf_path = dir.path().join("lasku-1001.pdf");
    let fin_out = kirja_bin()
        .args([
            "invoice",
            "finalize",
            db.to_str().unwrap(),
            "--id",
            &inv_id,
            "--booking",
            "commit",
            "--output",
            pdf_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        fin_out.status.success(),
        "invoice finalize failed: {}",
        String::from_utf8_lossy(&fin_out.stderr)
    );
    let pdf_bytes = std::fs::read(&pdf_path).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert!(pdf_bytes.len() > 3000);

    // 5. Mark paid & check full Kirjanpitolaki integrity
    let paid_out = kirja_bin()
        .args([
            "invoice",
            "mark-paid",
            db.to_str().unwrap(),
            "--id",
            &inv_id,
            "--date",
            "2026-05-10",
        ])
        .output()
        .unwrap();
    assert!(paid_out.status.success());

    let check_out = kirja_bin()
        .args(["check", db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        check_out.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
}

#[test]
fn e2e_phase2_receivables_and_bank_csv_camt_auto_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("reconcile.kirja");

    assert!(kirja_bin()
        .args([
            "init",
            db.to_str().unwrap(),
            "--org",
            "Täsmäytys Oy",
            "--business-id",
            "1234567-1",
            "--template",
            "liikekirjuri",
            "--fy-name",
            "Tilikausi 2026",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap()
        .status
        .success());

    // Create & finalize two accrual invoices (#1001 ref 10016, #1002 ref 10029)
    let mut inv_ids = Vec::new();
    for (buyer, date, due, price) in [
        ("CSV Asiakas Oy", "2026-04-01", "2026-04-15", "100.00"),
        ("CAMT Asiakas Oy", "2026-04-02", "2026-04-16", "200.00"),
    ] {
        let out = kirja_bin()
            .args([
                "invoice",
                "create",
                db.to_str().unwrap(),
                "--buyer",
                buyer,
                "--date",
                date,
                "--due",
                due,
                "--line",
                &format!("Palvelu|1|kpl|{price}|ALV255|3000"),
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        let id = stdout
            .split("[id=")
            .nth(1)
            .and_then(|s| s.split(']').next())
            .unwrap()
            .to_string();
        let fin = kirja_bin()
            .args([
                "invoice",
                "finalize",
                db.to_str().unwrap(),
                "--id",
                &id,
                "--booking",
                "commit",
            ])
            .output()
            .unwrap();
        assert!(fin.status.success());
        inv_ids.push(id);
    }

    // Receivables as of 2026-05-01 -> 2 open, 2 overdue, 376.50 EUR
    let rec_out = kirja_bin()
        .args([
            "invoice",
            "receivables",
            db.to_str().unwrap(),
            "--as-of",
            "2026-05-01",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(rec_out.status.success());
    let rec_json: serde_json::Value = serde_json::from_slice(&rec_out.stdout).unwrap();
    assert_eq!(rec_json["open_count"], 2);
    assert_eq!(rec_json["overdue_count"], 2);
    assert_eq!(rec_json["total_open_gross"], "376.50");

    // Import CSV statement paying #1001 with 20-digit zero-padded reference
    let csv_path = dir.path().join("bank.csv");
    std::fs::write(
        &csv_path,
        "Kirjauspäivä;Määrä EUROA;Saaja/Maksaja;Viite;Viesti\n\
         14.04.2026;125,50;CSV Asiakas Oy;00000000000000010016;Maksu\n",
    )
    .unwrap();
    let csv_out = kirja_bin()
        .args([
            "import-csv",
            db.to_str().unwrap(),
            "--input",
            csv_path.to_str().unwrap(),
            "--vat-rate",
            "25.5",
            "--commit",
        ])
        .output()
        .unwrap();
    assert!(
        csv_out.status.success(),
        "import-csv failed: {}",
        String::from_utf8_lossy(&csv_out.stderr)
    );
    assert!(String::from_utf8_lossy(&csv_out.stdout).contains("RECONCILED Lasku #1001"));

    // Import CAMT.053 XML paying #1002 with RF-wrapped reference
    let rf_1002 = kirja_core::compute_rf_reference("10029").unwrap();
    let camt_path = dir.path().join("bank.xml");
    std::fs::write(
        &camt_path,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02">
  <BkToCstmrStmt><Stmt>
    <Ntry>
      <Amt Ccy="EUR">251.00</Amt>
      <CdtDbtInd>CRDT</CdtDbtInd>
      <Sts>BOOK</Sts>
      <BookgDt><Dt>2026-04-16</Dt></BookgDt>
      <NtryDtls><TxDtls>
        <RltdPties><Dbtr><Nm>CAMT Asiakas Oy</Nm></Dbtr></RltdPties>
        <RmtInf><Strd><CdtrRefInf><Ref>{rf_1002}</Ref></CdtrRefInf></Strd></RmtInf>
      </TxDtls></NtryDtls>
    </Ntry>
  </Stmt></BkToCstmrStmt>
</Document>"#
        ),
    )
    .unwrap();
    let camt_out = kirja_bin()
        .args([
            "import-camt",
            db.to_str().unwrap(),
            "--input",
            camt_path.to_str().unwrap(),
            "--commit",
        ])
        .output()
        .unwrap();
    assert!(
        camt_out.status.success(),
        "import-camt failed: {}",
        String::from_utf8_lossy(&camt_out.stderr)
    );
    assert!(String::from_utf8_lossy(&camt_out.stdout).contains("RECONCILED Lasku #1002"));

    // Receivables should now be 0 open, 2 paid, and balance sheet / integrity 100% clean!
    let rec_after = kirja_bin()
        .args([
            "invoice",
            "receivables",
            db.to_str().unwrap(),
            "--as-of",
            "2026-05-01",
            "--json",
        ])
        .output()
        .unwrap();
    let rec_after_json: serde_json::Value = serde_json::from_slice(&rec_after.stdout).unwrap();
    assert_eq!(rec_after_json["open_count"], 0);
    assert_eq!(rec_after_json["paid_count"], 2);
    assert_eq!(rec_after_json["total_paid_gross"], "376.50");

    assert!(kirja_bin()
        .args(["check", db.to_str().unwrap()])
        .output()
        .unwrap()
        .status
        .success());
}

#[test]
fn e2e_phase3_contact_update_finvoice_xml_and_epc_sepa_qr() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("phase3.kirja");

    assert!(kirja_bin()
        .args([
            "init",
            db.to_str().unwrap(),
            "--org",
            "Koodipaja Oy",
            "--business-id",
            "1234567-1",
            "--domicile",
            "Helsinki",
            "--template",
            "liikekirjuri",
            "--fy-name",
            "Tilikausi 2026",
            "--fy-start",
            "2026-01-01",
            "--fy-end",
            "2026-12-31",
        ])
        .output()
        .unwrap()
        .status
        .success());

    // 1. Update seller billing profile including Finvoice 3.0 e-invoice routing
    assert!(kirja_bin()
        .args([
            "org",
            "update",
            db.to_str().unwrap(),
            "--iban",
            "FI21 1234 5600 0007 85",
            "--bic",
            "NDEAFIHH",
            "--street",
            "Esimerkkikatu 10",
            "--postal-code",
            "00100",
            "--city",
            "Helsinki",
            "--einvoice-address",
            "003712345678",
            "--einvoice-operator",
            "003721291126",
        ])
        .output()
        .unwrap()
        .status
        .success());

    // 2. Add customer contact, then edit it in place with `contact update`
    let add_out = kirja_bin()
        .args([
            "contact",
            "add",
            db.to_str().unwrap(),
            "--name",
            "Asiakas Oy",
            "--business-id",
            "2345678-0",
            "--street",
            "Vanha tie 1",
            "--postal-code",
            "00100",
            "--city",
            "Helsinki",
            "--email",
            "vanha@asiakas.fi",
            "--payment-terms",
            "14",
        ])
        .output()
        .unwrap();
    assert!(add_out.status.success());
    let add_stdout = String::from_utf8_lossy(&add_out.stdout);
    let contact_id = add_stdout
        .split("[id=")
        .nth(1)
        .and_then(|s| s.split(']').next())
        .expect("contact id in output")
        .to_string();

    let upd_out = kirja_bin()
        .args([
            "contact",
            "update",
            db.to_str().unwrap(),
            "--id",
            &contact_id,
            "--street",
            "Uusikatu 42",
            "--email",
            "ostolaskut@asiakas.fi",
            "--payment-terms",
            "21",
            "--einvoice-address",
            "003723456789",
            "--einvoice-operator",
            "003723327487",
        ])
        .output()
        .unwrap();
    assert!(
        upd_out.status.success(),
        "contact update failed: {}",
        String::from_utf8_lossy(&upd_out.stderr)
    );

    let list_out = kirja_bin()
        .args(["contact", "list", db.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    let contacts: serde_json::Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(contacts.as_array().unwrap().len(), 1);
    assert_eq!(contacts[0]["name"], "Asiakas Oy"); // preserved
    assert_eq!(contacts[0]["street_address"], "Uusikatu 42"); // updated
    assert_eq!(contacts[0]["payment_terms_days"], 21); // updated
    assert_eq!(contacts[0]["einvoice_address"], "003723456789");
    assert_eq!(contacts[0]["einvoice_operator"], "003723327487");

    // 3. Create invoice referencing edited contact, export Finvoice 3.0 XML & check EPC SEPA QR
    let inv_out = kirja_bin()
        .args([
            "invoice",
            "create",
            db.to_str().unwrap(),
            "--contact",
            &contact_id,
            "--date",
            "2026-05-01",
            "--line",
            "Ohjelmistokehitys|10|h|100.00|ALV255|3000",
        ])
        .output()
        .unwrap();
    assert!(inv_out.status.success());
    let inv_stdout = String::from_utf8_lossy(&inv_out.stdout);
    let inv_id = inv_stdout
        .split("[id=")
        .nth(1)
        .and_then(|s| s.split(']').next())
        .expect("invoice id")
        .to_string();

    let xml_path = dir.path().join("lasku-1001.xml");
    // The e-invoice address is never made up: without it nothing is written.
    let set_operator = |operator: &str| {
        let args = ["contact", "update", db.to_str().unwrap(), "--id"];
        assert!(kirja_bin()
            .args(args)
            .args([&contact_id, "--einvoice-operator", operator])
            .output()
            .unwrap()
            .status
            .success());
    };
    set_operator("");
    let refused = kirja_bin()
        .args(["invoice", "finvoice", db.to_str().unwrap(), "--id", &inv_id])
        .args(["--output", xml_path.to_str().unwrap()])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success());
    assert!(error.contains("”Asiakas Oy”") && error.contains("välittäjätunnus"));
    assert!(error.contains("kirja contact update") && !error.contains("kirja org update"));
    assert!(!xml_path.exists());
    set_operator("003723327487");

    let finvoice_out = kirja_bin()
        .args([
            "invoice",
            "finvoice",
            db.to_str().unwrap(),
            "--id",
            &inv_id,
            "--output",
            xml_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        finvoice_out.status.success(),
        "finvoice export failed: {}",
        String::from_utf8_lossy(&finvoice_out.stderr)
    );
    let xml = std::fs::read_to_string(&xml_path).unwrap();
    assert!(xml.contains("<Finvoice Version=\"3.0\""));
    assert!(xml.contains("<FromIdentifier>003712345678</FromIdentifier>"));
    assert!(xml.contains("<ToIdentifier>003723456789</ToIdentifier>"));
    assert!(xml.contains("<ToIntermediator>003723327487</ToIntermediator>"));
    assert!(xml.contains("<BuyerStreetName>Uusikatu 42</BuyerStreetName>"));
    assert!(xml.contains("<InvoiceTotalVatIncludedAmount AmountCurrencyIdentifier=\"EUR\">1255,00</InvoiceTotalVatIncludedAmount>"));

    // 4. Verify `kirja ref --epc-name` offline EPC SEPA QR payload output
    let ref_out = kirja_bin()
        .args([
            "ref",
            "1001",
            "--iban",
            "FI2112345600000785",
            "--amount",
            "1255.00",
            "--due",
            "2026-05-22",
            "--epc-name",
            "Koodipaja Oy",
            "--bic",
            "NDEAFIHH",
        ])
        .output()
        .unwrap();
    assert!(ref_out.status.success());
    let ref_stdout = String::from_utf8_lossy(&ref_out.stdout);
    assert!(ref_stdout.contains("EPC SEPA QR:"));
    assert!(ref_stdout
        .contains("BCD\n002\n1\nSCT\nNDEAFIHH\nKoodipaja Oy\nFI2112345600000785\nEUR1255.00"));
}

#[test]
fn voucher_add_signs_default_vat_amount_by_posting_side() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("hyvitys.kirja");
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let db_s = db.to_str().unwrap();
    run(&[
        "init",
        "--multi-series",
        "--org",
        "Hyvitys Oy",
        "--fy-start",
        "2026-01-01",
        "--fy-end",
        "2026-12-31",
        db_s,
    ]);
    for (base_side, bank_side) in [("D", "C"), ("C", "D")] {
        run(&[
            "voucher",
            "add",
            db_s,
            "--date",
            "2026-03-05",
            "--series",
            "OS",
            "--desc",
            "Ruokaostos",
            "--line",
            &format!("4010:{base_side}:100.00:OSTO135"),
            "--line",
            &format!("1763:{base_side}:13.50"),
            "--line",
            &format!("1910:{bank_side}:113.50"),
        ]);
    }

    let store = kirja_storage::LedgerStore::open(&db).unwrap();
    let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
    let vat: Vec<String> = store
        .list_vouchers(&fy_id, None, None)
        .unwrap()
        .iter()
        .map(|v| format!("{:.2}", v.lines[0].vat_amount.unwrap()))
        .collect();
    assert_eq!(vat, ["13.50", "-13.50"]);
}

#[test]
fn cli_new_ledgers_use_single_series_and_reject_other_series() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("single.kirja");
    let f = db.to_str().unwrap();

    assert!(kirja_bin()
        .args([
            "init",
            f,
            "--org",
            "Yksi Sarja Oy",
            "--template",
            "liikekirjuri",
            "--fy-start",
            "2026-01-01"
        ])
        .output()
        .unwrap()
        .status
        .success());

    let show = kirja_bin().args(["org", "show", f]).output().unwrap();
    assert!(String::from_utf8_lossy(&show.stdout).contains("single (MU)"));

    let add = |series: Option<&str>| {
        let mut args = vec![
            "voucher",
            "add",
            f,
            "--date",
            "2026-03-01",
            "--desc",
            "Testi",
            "--line",
            "1910:D:10.00",
            "--line",
            "3000:C:10.00:VEROTON:0.00",
        ];
        if let Some(s) = series {
            args.extend(["--series", s]);
        }
        kirja_bin().args(args).output().unwrap()
    };
    let rejected = add(Some("PA"));
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("vain tositesarja 'MU'"));
    let ok = add(None);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(String::from_utf8_lossy(&ok.stdout).contains("MU-0001"));

    // Switching to multi-series restores explicit series choice.
    assert!(kirja_bin()
        .args(["org", "update", f, "--multi-series"])
        .output()
        .unwrap()
        .status
        .success());
    assert!(add(Some("PA")).status.success());
}

#[test]
fn cli_imports_receipt_packages_as_drafts_and_never_books_them_empty() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("kuitit.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, _, err) = run(&[
        "init",
        db,
        "--org",
        "Testi Oy",
        "--template",
        "liikekirjuri",
        "--fy-name",
        "2026",
        "--fy-start",
        "2026-01-01",
        "--fy-end",
        "2026-12-31",
    ]);
    assert!(ok, "{err}");

    let capture = kirja_capture::Capture {
        id: uuid::Uuid::new_v4(),
        captured_at: chrono::DateTime::parse_from_rfc3339("2026-03-01T12:00:00+02:00").unwrap(),
        date: None,
        amount: None,
        description: Some("Työkaluja".into()),
        note: None,
        trip: None,
        receipts: vec![kirja_capture::CapturedReceipt::new("a.pdf", b"%PDF-1.4".to_vec()).unwrap()],
    };
    let good = dir.path().join("a.kuitti");
    std::fs::write(&good, capture.encode().unwrap()).unwrap();
    let good = good.to_str().unwrap();
    let bad = dir.path().join("b.kuitti");
    std::fs::write(&bad, b"not a package").unwrap();

    // One bad file does not stop the others, but the command reports failure.
    let (ok, out, err) = run(&["draft", "import-capture", db, bad.to_str().unwrap(), good]);
    assert!(!ok);
    assert!(
        out.contains("Imported") && out.contains("Työkaluja"),
        "{out}"
    );
    assert!(err.contains("ei ole kirjan kuittipaketti"), "{err}");

    let (ok, out, _) = run(&["draft", "import-capture", db, good]);
    assert!(ok && out.contains("already imported"), "{out}");

    let (ok, out, err) = run(&["draft", "commit", db, "--all"]);
    assert!(ok && out.contains("Skipped"), "{out}{err}");
    let (_, out, _) = run(&["draft", "list", db]);
    assert!(
        out.contains("receipts=1") && out.contains("INVALID"),
        "{out}"
    );

    // A trip gets its lines and its PDF.
    let trip = kirja_core::TravelClaimInput {
        traveller: "Testi Matkaaja".into(),
        purpose: "Asiakastapaaminen".into(),
        destination: "Tampere".into(),
        transport: "Oma auto".into(),
        start_date: "2026-03-03".into(),
        start_time: "8".into(),
        end_date: "2026-03-03".into(),
        end_time: "16".into(),
        kilometres: "100".into(),
        ..Default::default()
    };
    let capture = kirja_capture::Capture {
        id: uuid::Uuid::new_v4(),
        description: None,
        trip: Some(trip.parse().unwrap()),
        receipts: vec![],
        ..capture
    };
    let path = dir.path().join("matka.kuitti");
    std::fs::write(&path, capture.encode().unwrap()).unwrap();
    let (ok, out, err) = run(&["draft", "import-capture", db, path.to_str().unwrap()]);
    assert!(ok && out.contains("Matkalasku 3.3.2026"), "{out}{err}");
    let (_, out, _) = run(&["draft", "list", db]);
    let line = out.lines().find(|l| l.contains("Matkalasku")).unwrap();
    assert!(
        line.contains("receipts=1") && !line.contains("INVALID"),
        "{out}"
    );
}

#[test]
fn cli_refuses_overlapping_fiscal_years() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let tlk = |name: &str, start: &str, end: &str, account: &str| {
        let path = dir.path().join(name);
        std::fs::write(
            &path,
            format!(
                r#"(identity "Tappio" version "versio 0.22" finances
 (fiscal-year "{name}" (date {start}) (date {end})
  ((asset "{account}" "Bank") (equity "2001" "Share capital"))
  ((document 1 (date {start}) "Share capital" (entry "{account}" (money 250000)) (entry "2001" (money -250000))))))"#
            ),
        )
        .unwrap();
        path.to_str().unwrap().to_string()
    };

    let first = tlk("Vuosi 2025", "2025 1 1", "2025 12 31", "1910");
    let (ok, _, err) = run(&["import-tlk", db, "--input", &first, "--create"]);
    assert!(ok, "{err}");
    let new_period = |name: &str, start: &str, end: &str| {
        run(&[
            "new-period",
            db,
            "--name",
            name,
            "--start",
            start,
            "--end",
            end,
        ])
    };
    let (ok, _, err) = new_period("Vuosi 2026", "2026-01-01", "2026-12-31");
    assert!(ok, "{err}");
    for (start, end) in [("2026-01-01", "2026-12-31"), ("2026-06-01", "2027-05-31")] {
        let (ok, _, err) = new_period("Toinen", start, end);
        assert!(!ok);
        assert!(err.contains("'Vuosi 2026'"), "{err}");
    }

    // An import that would need an overlapping year leaves the chart of accounts alone too.
    let overlap = tlk("Vuosi 2026-27", "2026 7 1", "2027 6 30", "1999");
    let (ok, _, err) = run(&["import-tlk", db, "--input", &overlap]);
    assert!(!ok);
    assert!(err.contains("'Vuosi 2026'"), "{err}");
    let (ok, accounts, _) = run(&["account", "list", db]);
    assert!(ok);
    assert!(accounts.contains("1910") && !accounts.contains("1999"));

    let (ok, _, err) = run(&["check", db]);
    assert!(ok, "{err}");
}

#[test]
fn cli_refuses_new_fiscal_years_over_18_months_but_imports_old_ones() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    let db = path("a.kirja");
    let init = |end: &str| {
        run(&[
            "init",
            &db,
            "--org",
            "Esimerkki Oy",
            "--fy-start",
            "2026-07-01",
            "--fy-end",
            end,
        ])
    };
    let (ok, _, err) = init("2028-01-01");
    assert!(!ok && err.contains("31.12.2027"), "{err}");
    assert!(!std::path::Path::new(&db).exists());
    let (ok, _, err) = init("2027-12-31");
    assert!(ok, "{err}");
    let new_period = |end: &str| {
        run(&[
            "new-period",
            &db,
            "--name",
            "Toinen",
            "--start",
            "2028-01-01",
            "--end",
            end,
        ])
    };
    let (ok, _, err) = new_period("2029-07-01");
    assert!(!ok && err.contains("enintään 18 kuukautta"), "{err}");
    let (ok, _, err) = new_period("2029-06-30");
    assert!(ok, "{err}");

    let tlk = path("old.tlk");
    std::fs::write(
        &tlk,
        r#"(identity "Tappio" version "versio 0.22" finances
 (fiscal-year "Vanha" (date 2020 1 1) (date 2021 12 31)
  ((asset "1910" "Bank") (equity "2001" "Share capital"))
  ((document 1 (date 2021 11 1) "Share capital" (entry "1910" (money 250000)) (entry "2001" (money -250000))))))"#,
    )
    .unwrap();
    let old = path("old.kirja");
    let (ok, _, err) = run(&["import-tlk", &old, "--input", &tlk, "--create"]);
    assert!(
        ok && err.contains("1.1.2020–31.12.2021 on yli 18 kuukautta"),
        "{err}"
    );
    let year = run(&["import-tlk", &db, "--input", &tlk]);
    assert!(year.0, "{}", year.2);
    for file in [&db, &old] {
        let (ok, _, err) = run(&["check", file]);
        assert!(ok, "{err}");
    }
}

#[test]
fn cli_new_period_asks_for_the_retained_earnings_account() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("b.kirja");
    let db = db.to_str().unwrap();
    let tlk = dir.path().join("example.tlk");
    std::fs::write(
        &tlk,
        r#"(identity "Tappio" version "versio 0.22" finances
 (fiscal-year "Esimerkki Oy 2025" (date 2025 1 1) (date 2025 12 31)
  ((asset "1910" "Bank") (equity "2001" "Share capital") (income "3000" "Sales"))
  ((document 1 (date 2025 3 3) "Share capital" (entry "1910" (money 250000)) (entry "2001" (money -250000)))
   (document 2 (date 2025 4 14) "Invoice 1" (entry "1910" (money 100000)) (entry "3000" (money -100000))))))"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, _, err) = run(&[
        "import-tlk",
        db,
        "--input",
        tlk.to_str().unwrap(),
        "--create",
    ]);
    assert!(ok, "{err}");

    let mut args = vec!["new-period", db, "--name", "2026"];
    args.extend(["--start", "2026-01-01", "--end", "2026-12-31"]);
    let (ok, _, err) = run(&args);
    assert!(!ok);
    assert!(err.contains("--retained-earnings"), "{err}");

    // The refused command left no year behind, so the same dates still work.
    args.extend(["--retained-earnings", "2001"]);
    let (ok, out, err) = run(&args);
    assert!(ok, "{err}");
    assert!(out.contains("2001 Share capital"), "{out}");
}

#[test]
fn cli_failed_tlk_import_leaves_no_new_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let tlk = dir.path().join("a.tlk");
    // The fiscal year ends before it starts.
    std::fs::write(
        &tlk,
        r#"(identity "Tappio" version "versio 0.22" finances
 (fiscal-year "Esimerkki Oy 2025" (date 2025 12 31) (date 2025 1 1)
  ((asset "1910" "Bank") (equity "2001" "Share capital"))
  ()))"#,
    )
    .unwrap();
    let db = dir.path().join("a.kirja");
    let out = kirja_bin()
        .args(["import-tlk", db.to_str().unwrap(), "--input"])
        .args([tlk.to_str().unwrap(), "--create"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!db.exists());
}

#[test]
fn cli_repeated_tlk_import_needs_force() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, balance: &str, docs: &str| {
        let path = dir.path().join(name);
        std::fs::write(
            &path,
            format!(
                r#"(identity "Tappio" version "versio 0.22" finances
 (fiscal-year "Esimerkki Oy 2025" (date 2025 1 1) (date 2025 12 31)
  ((asset "1910" "Bank"{balance}) (equity "2001" "Share capital"{minus}))
  ({docs})))"#,
                balance = if balance.is_empty() {
                    String::new()
                } else {
                    format!(" (money {balance})")
                },
                minus = if balance.is_empty() {
                    String::new()
                } else {
                    format!(" (money -{balance})")
                },
            ),
        )
        .unwrap();
        path.to_str().unwrap().to_string()
    };
    let doc = |n: u32| {
        format!(
            r#"(document {n} (date 2025 3 3) "Invoice" (entry "1910" (money 100000)) (entry "2001" (money -100000)))"#
        )
    };
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let ledger = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
    let count = |db: &str| run(&["voucher", "list", db]).1.matches("MU-0").count();

    let first = write("a.tlk", "", &doc(1));
    // The same year saved again in Tappio with one more document: another file, same vouchers.
    let resaved = write("b.tlk", "", &format!("{} {}", doc(1), doc(2)));
    let db = ledger("a.kirja");
    let (ok, _, err) = run(&["import-tlk", &db, "--input", &first, "--create"]);
    assert!(ok, "{err}");
    for file in [&first, &resaved] {
        for extra in ["--create", "--stage-invalid"] {
            let (ok, _, err) = run(&["import-tlk", &db, "--input", file, extra]);
            assert!(!ok);
            assert!(err.contains("--force"), "{err}");
        }
    }
    assert_eq!(count(&db), 1);
    let (ok, _, err) = run(&["import-tlk", &db, "--input", &first, "--force"]);
    assert!(ok, "{err}");
    assert_eq!(count(&db), 2);

    // A file with only opening balances has no document numbers to recognise.
    let opening = write("c.tlk", "250000", "");
    let db = ledger("c.kirja");
    let (ok, _, err) = run(&["import-tlk", &db, "--input", &opening, "--create"]);
    assert!(ok, "{err}");
    assert_eq!(count(&db), 1);
    let (ok, _, err) = run(&["import-tlk", &db, "--input", &opening]);
    assert!(!ok, "{err}");

    // Drafts waiting for review count as well.
    let unbalanced = write(
        "d.tlk",
        "",
        r#"(document 7 (date 2025 3 3) "Kesken" (entry "1910" (money 100)))"#,
    );
    let db = ledger("d.kirja");
    let args = ["import-tlk", &db, "--input", &unbalanced, "--stage-invalid"];
    let (ok, _, err) = run(&[&args[..], &["--create"]].concat());
    assert!(ok, "{err}");
    let (ok, _, err) = run(&args);
    assert!(!ok);
    assert!(err.contains("--force"), "{err}");
}

#[test]
fn cli_reverses_a_voucher_of_a_locked_fiscal_year_in_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lukittu.kirja");
    let f = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr),
        )
    };
    let ok = |args: &[&str]| {
        let (success, text) = run(args);
        assert!(success, "{args:?}: {text}");
        text
    };
    ok(&[
        "init",
        f,
        "--org",
        "Esimerkki Oy",
        "--fy-name",
        "2026",
        "--fy-start",
        "2026-01-01",
        "--fy-end",
        "2026-12-31",
    ]);
    let added = ok(&[
        "voucher",
        "add",
        f,
        "--date",
        "2026-01-31",
        "--desc",
        "Tarvikkeet",
        "--line",
        "4000:D:10.00",
        "--line",
        "1910:C:10.00",
    ]);
    let id = added
        .split("id=")
        .nth(1)
        .unwrap()
        .split([')', ',', ']', ' '])
        .next()
        .unwrap();
    ok(&["lock-period", f]);
    ok(&[
        "new-period",
        f,
        "--name",
        "2027",
        "--start",
        "2027-01-01",
        "--end",
        "2027-12-31",
    ]);

    let (success, text) = run(&["voucher", "reverse", f, "--id", id, "--date", "2026-01-31"]);
    assert!(!success);
    assert!(text.contains("on lukitulla tilikaudella 2026"), "{text}");
    // MU-0001 of 2027 is the opening voucher.
    let text = ok(&["voucher", "reverse", f, "--id", id, "--date", "2027-01-01"]);
    assert!(text.contains("correcting voucher MU-0002"), "{text}");
    assert!(ok(&["voucher", "list", f]).contains("Korjaustosite"));

    // `draft commit --all` books nothing when a later draft is refused.
    for date in ["2027-03-01", "2027-01-15"] {
        ok(&[
            "draft",
            "add",
            f,
            "--date",
            date,
            "--desc",
            "Luonnos",
            "--line",
            "4000:D:5.00",
            "--line",
            "1910:C:5.00",
        ]);
    }
    ok(&[
        "lock-vat",
        f,
        "--start",
        "2027-03-01",
        "--end",
        "2027-03-31",
    ]);
    let (success, text) = run(&["draft", "commit", f, "--all"]);
    assert!(
        !success && text.contains("no drafts were committed"),
        "{text}"
    );
    assert!(!ok(&["voucher", "list", f]).contains("Luonnos"));
    ok(&["check", f]);
}

#[test]
fn cli_reports_opening_balances_that_no_longer_match() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{args:?}: {err}");
        (String::from_utf8_lossy(&out.stdout).into_owned(), err)
    };
    let buy = |fy: &str, date: &str| {
        let years = kirja_storage::LedgerStore::open(db)
            .unwrap()
            .list_fiscal_years()
            .unwrap();
        let fy = &years.iter().find(|y| y.name == fy).unwrap().id;
        run(&[
            "voucher",
            "add",
            db,
            "--fy",
            fy,
            "--date",
            date,
            "--desc",
            "Osto",
            "--line",
            "4000:D:10.00",
            "--line",
            "1910:C:10.00",
        ])
        .1
    };
    run(&[
        "init",
        db,
        "--org",
        "Testi Oy",
        "--fy-name",
        "2026",
        "--fy-start",
        "2026-01-01",
        "--fy-end",
        "2026-12-31",
    ]);
    assert_eq!(buy("2026", "2026-05-01"), "");
    run(&[
        "new-period",
        db,
        "--name",
        "2027",
        "--start",
        "2027-01-01",
        "--end",
        "2027-12-31",
    ]);
    assert_eq!(buy("2027", "2027-05-01"), "");
    assert!(!run(&["check", db]).0.contains("NOTE"));

    assert!(buy("2026", "2026-12-31").contains("already carried forward to '2027'"));
    // A difference is not an integrity error.
    let (out, _) = run(&["check", db]);
    assert!(out.starts_with("OK:"), "{out}");
    assert!(
        out.contains("closing -20,00 € / opened -10,00 € / difference -10,00 €"),
        "{out}"
    );
    let (json, _) = run(&["check", db, "--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(
        json["opening_differences"][0]["rows"][0]["difference"],
        "-10.00"
    );

    // Finalizing and settling an invoice book vouchers too.
    let years = kirja_storage::LedgerStore::open(db)
        .unwrap()
        .list_fiscal_years()
        .unwrap();
    let y26 = &years.iter().find(|y| y.name == "2026").unwrap().id;
    let (out, _) = run(&[
        "invoice",
        "create",
        db,
        "--fy",
        y26,
        "--buyer",
        "Asiakas Oy",
        "--date",
        "2026-12-01",
        "--due",
        "2026-12-15",
        "--line",
        "Työ|1|h|100.00|ALV255|3000",
    ]);
    let id = out.split("[id=").nth(1).unwrap().split(']').next().unwrap();
    for args in [
        &["finalize", db, "--id", id, "--booking", "commit"][..],
        &["pay", db, "--id", id, "--date", "2026-12-31"],
    ] {
        let (_, err) = run(&[&["invoice"], args].concat());
        assert!(err.contains("already carried forward to '2027'"), "{err}");
    }
}

#[test]
fn a_statement_is_not_booked_twice_without_a_flag() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let vouchers = || {
        let (ok, out, _) = run(&["check", db]);
        assert!(ok, "{out}");
        let (_, out, _) = run(&["voucher", "list", db]);
        out.matches("MU-").count()
    };
    let (ok, _, err) = run(&["init", db, "--org", "Testi Oy", "--fy-start", "2026-01-01"]);
    assert!(ok, "{err}");

    let csv = dir.path().join("tiliote.csv");
    let csv_path = csv.to_str().unwrap();
    let january = "Pvm;Summa;Saaja\n10.01.2026;-20,00;Kahvila\n20.01.2026;100,00;Asiakas\n";
    std::fs::write(&csv, january).unwrap();
    let import = |flags: &[&str]| {
        let mut args = vec!["import-csv", db, "--input", csv_path];
        args.extend_from_slice(flags);
        run(&args)
    };
    assert!(import(&["--commit"]).0);
    assert_eq!(vouchers(), 2);

    std::fs::write(&csv, format!("{january}03.02.2026;-20,00;Kahvila\n")).unwrap();
    let (ok, out, _) = import(&[]);
    assert!(ok);
    assert!(out.contains("2 possibly already booked"), "{out}");
    assert!(
        out.contains("[MAHDOLLISESTI JO KIRJATTU: MU-0001 (10.1.2026)]"),
        "{out}"
    );
    let (ok, _, err) = import(&["--commit"]);
    assert!(!ok);
    assert!(
        err.contains("2 transaction(s) may already be booked"),
        "{err}"
    );
    assert!(err.contains("--skip-duplicates"), "{err}");
    assert_eq!(vouchers(), 2);
    assert!(!import(&["--commit", "--skip-duplicates", "--force"]).0);

    let (ok, out, err) = import(&["--commit", "--skip-duplicates"]);
    assert!(ok, "{err}");
    assert!(out.contains("Committed MU-0003 (2026-02-03)"), "{out}");
    assert!(out.contains("skipped 2 transaction(s)"), "{out}");
    assert_eq!(vouchers(), 3);
    // Nothing new is not an error.
    assert!(import(&["--commit", "--skip-duplicates"]).0);
    assert_eq!(vouchers(), 3);
    assert!(import(&["--commit", "--force"]).0);
    assert_eq!(vouchers(), 6);

    // The same transaction in a CAMT.053 statement of the bank
    let xml = dir.path().join("tiliote.xml");
    std::fs::write(
        &xml,
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>
<Ntry><NtryRef>7</NtryRef><Amt Ccy="EUR">9.90</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-03-02</Dt></BookgDt></Ntry></Stmt></BkToCstmrStmt></Document>"#,
    )
    .unwrap();
    let xml = xml.to_str().unwrap();
    let import = |flags: &[&str]| {
        let mut args = vec!["import-camt", db, "--input", xml];
        args.extend_from_slice(flags);
        run(&args)
    };
    assert!(import(&["--commit"]).0);
    assert_eq!(vouchers(), 7);
    assert!(import(&[])
        .1
        .contains("[MAHDOLLISESTI JO KIRJATTU: MU-0007 (2.3.2026)]"));
    let (ok, _, err) = import(&["--commit"]);
    assert!(!ok && err.contains("may already be booked"), "{err}");
    assert!(import(&["--commit", "--skip-duplicates"]).0);
    assert_eq!(vouchers(), 7);
    assert!(import(&["--commit", "--force"]).0);
    assert_eq!(vouchers(), 8);
}

#[test]
fn cli_reopens_an_invoice_when_its_payment_is_reversed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lasku.kirja");
    let f = db.to_str().unwrap();
    let ok = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "{args:?}: {text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        text
    };
    let id_of = |text: &str| {
        let rest = &text[text.rfind("id=").unwrap() + 3..];
        rest[..rest.find([')', ']']).unwrap()].to_string()
    };
    ok(&[
        "init",
        f,
        "--org",
        "Esimerkki Oy",
        "--fy-name",
        "2026",
        "--fy-start",
        "2026-01-01",
        "--fy-end",
        "2026-12-31",
    ]);
    let created = ok(&[
        "invoice",
        "create",
        f,
        "--buyer",
        "Asiakas Oy",
        "--date",
        "2026-02-01",
        "--line",
        "Työ|1|kpl|100.00",
    ]);
    let invoice = id_of(&created);
    ok(&[
        "invoice",
        "finalize",
        f,
        "--id",
        &invoice,
        "--booking",
        "commit",
    ]);
    let pay = |date: &str| {
        id_of(&ok(&[
            "invoice",
            "pay",
            f,
            "--id",
            &invoice,
            "--date",
            date,
            "--bank-account",
            "1910",
        ]))
    };
    let payment = pay("2026-02-10");
    let reversed = ok(&[
        "voucher",
        "reverse",
        f,
        "--id",
        &payment,
        "--date",
        "2026-02-11",
    ]);
    assert!(
        reversed.contains("Invoice #1001 is open again."),
        "{reversed}"
    );
    assert!(ok(&["invoice", "list", f, "--status", "issued"]).contains("Asiakas Oy"));
    assert!(ok(&["invoice", "receivables", f]).contains("Asiakas Oy"));
    let other = kirja_storage::LedgerStore::open(&db)
        .unwrap()
        .create_fiscal_year(
            "2027",
            "2027-01-01".parse().unwrap(),
            "2027-12-31".parse().unwrap(),
        )
        .unwrap();
    let other_year = ok(&["invoice", "receivables", f, "--fy", &other.id]);
    assert!(
        other_year.contains("Not included: 1 open invoices of other fiscal years"),
        "{other_year}"
    );
    pay("2026-02-12");
    let json: serde_json::Value =
        serde_json::from_str(&ok(&["invoice", "show", f, "--id", &invoice, "--json"])).unwrap();
    assert_eq!(json["status"], "paid");
    assert_eq!(json["paid_at"], "2026-02-12");
    assert_eq!(json["payments"].as_array().unwrap().len(), 2);
    assert_eq!(json["payments"][0]["is_cancelled"], true);
}

#[test]
fn eu_service_invoice_needs_vat_id_and_gets_reverse_charge() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("eu.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let id_of = |text: &str| {
        let (_, rest) = text.split_once("[id=").expect("id in output");
        rest.split_once(']').unwrap().0.to_string()
    };
    #[rustfmt::skip]
    let (ok, _, err) = run(&[
        "init", "--org", "Esimerkki Oy", "--fy-start", "2026-01-01", "--fy-end", "2026-12-31", db,
    ]);
    assert!(ok, "{err}");
    let (ok, _, err) = run(&[
        "contact", "add", db, "--name", "Kund AB", "--vat-id", "SE12",
    ]);
    assert!(!ok && err.contains("ALV-tunnus 'SE12'"), "{err}");
    let (ok, contact, err) = run(&[
        "contact",
        "add",
        db,
        "--name",
        "Kund AB",
        "--country",
        "Sweden",
    ]);
    assert!(ok, "{err}");
    let contact = id_of(&contact);
    #[rustfmt::skip]
    let create = [
        "invoice", "create", db, "--contact", &contact, "--date", "2026-05-01",
        "--line", "Konsultointi|1|h|100.00|ALV0|3300",
    ];
    let (_, first, _) = run(&create);
    let (ok, _, err) = run(&["invoice", "finalize", db, "--id", &id_of(&first)]);
    assert!(!ok && err.contains("ostajan ALV-tunnus"), "{err}");

    let (ok, _, err) = run(&[
        "contact",
        "update",
        db,
        "--id",
        &contact,
        "--vat-id",
        "SE5566778899-01",
    ]);
    assert!(ok, "{err}");
    let (_, second, _) = run(&create);
    let second = id_of(&second);
    let (ok, _, err) = run(&["invoice", "finalize", db, "--id", &second]);
    assert!(ok, "{err}");
    let (_, shown, _) = run(&["invoice", "show", db, "--id", &second]);
    assert!(shown.contains("Buyer VAT:  SE556677889901"), "{shown}");
    assert!(shown.contains("Country:    SE"), "{shown}");
    assert!(shown.contains("reverse charge"), "{shown}");
}

#[test]
fn invoice_create_refuses_a_purchase_vat_code() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("b.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| kirja_bin().args(args).output().unwrap();
    #[rustfmt::skip]
    let out = run(&[
        "init", "--org", "Esimerkki Oy", "--fy-start", "2026-01-01", "--fy-end", "2026-12-31", db,
    ]);
    assert!(out.status.success());
    #[rustfmt::skip]
    let out = run(&[
        "invoice", "create", db, "--buyer", "Bee", "--date", "2026-02-01",
        "--line", "x|1|h|100|OSTO255|3000",
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && err.contains("Rivin 1 ALV-koodi OSTO255 on ostoille"),
        "{err}"
    );
}

#[test]
fn invalid_business_details_are_refused_and_old_ones_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("tiedot.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        (out.status.success(), text(&out.stdout), text(&out.stderr))
    };
    let init = |id: &str| {
        let years = ["--fy-start", "2026-01-01", "--fy-end", "2026-12-31"];
        let org = ["init", db, "--org", "Esimerkki Oy", "--business-id", id];
        run(&[&org[..], &years[..]].concat())
    };
    let (ok, _, err) = init("foo");
    assert!(!ok && err.contains("Y-tunnus 'foo'"), "{err}");
    assert!(!std::path::Path::new(db).exists());
    let (ok, _, err) = init("1234567-1");
    assert!(ok, "{err}");

    for (flag, value, message) in [
        ("--late-interest", "abc", "Viivästyskorko 'abc'"),
        ("--bic", "??", "BIC-koodi '??'"),
        ("--iban", "foo", "IBAN-tilinumero 'foo' ei kelpaa."),
        ("--business-id", "1234567-8", "Y-tunnuksen '1234567-8'"),
        ("--vat-id", "xx", "ALV-tunnus 'xx'"),
    ] {
        let (ok, _, err) = run(&["org", "update", db, flag, value]);
        assert!(!ok && err.contains(message), "{err}");
        // Only the message for the user, once.
        assert!(!err.contains("validation"), "{err}");
        assert_eq!(err.matches(message).count(), 1, "{err}");
    }
    let add = ["contact", "add", db, "--name", "Asiakas", "--business-id"];
    let (ok, _, err) = run(&[&add[..], &["foo"]].concat());
    assert!(!ok && err.contains("Y-tunnus 'foo'"), "{err}");
    let (ok, _, err) = run(&[&add[..], &["HRB 123", "--country", "DE"]].concat());
    assert!(ok, "{err}");

    // As version 0.16 saved it.
    let store = kirja_storage::LedgerStore::open(db).unwrap();
    store
        .connection()
        .execute("UPDATE organization SET bic = '??'", [])
        .unwrap();
    drop(store);
    // 0 days is a value like any other, and gives the invoice date as the due date.
    let (ok, _, err) = run(&["org", "update", db, "--payment-terms", "0"]);
    assert!(ok && err.contains("Note: BIC-koodi '??'"), "{err}");
    let (ok, out, err) = run(&["org", "show", db]);
    assert!(
        ok && out.contains("0 days") && err.contains("'??'"),
        "{err}"
    );
    let (ok, _, err) = run(&[
        "invoice",
        "create",
        db,
        "--buyer",
        "Asiakas",
        "--date",
        "2026-03-31",
        "--line",
        "Työ|1|h|100",
    ]);
    assert!(ok, "{err}");
    let (_, out, _) = run(&["invoice", "list", db, "--json"]);
    let invoices: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(invoices[0]["due_date"], "2026-03-31");
    let id = invoices[0]["id"].as_str().unwrap();
    let (ok, _, err) = run(&["invoice", "finalize", db, "--id", id]);
    assert!(
        !ok && err.contains("'??'") && err.contains("Laskutustiedot"),
        "{err}"
    );
}

#[test]
fn import_csv_refuses_a_vat_rate_without_a_code() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("z.kirja");
    let db = db.to_str().unwrap();
    let csv = dir.path().join("a.csv");
    let csv = csv.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    };
    #[rustfmt::skip]
    let init = run(&[
        "init", "--org", "Esimerkki Oy", "--fy-start", "2026-01-01", "--fy-end", "2026-12-31", db,
    ]);
    assert!(init.0, "{}", init.1);
    std::fs::write(
        csv,
        "Pvm;Summa;Saaja\n02.02.2026;125,50;Bee\n03.02.2026;-12,55;Kauppa\n",
    )
    .unwrap();
    let import = |rate: &str, commit: &[&str]| {
        #[rustfmt::skip]
        let args = [
            "import-csv", db, "--input", csv, "--credit-account", "3000", "--debit-account", "4000",
            "--vat-rate", rate,
        ];
        run(&[&args[..], commit].concat())
    };
    for rate in ["25", "77"] {
        for commit in [&[][..], &["--commit"]] {
            let (ok, text) = import(rate, commit);
            let expected = format!("Rivi 2: Verokannalle {rate} % ei ole ALV-koodia. Mahdolliset verokannat: 25,5 % (ALV255), 13,5 % (ALV135), 10 % (ALV10), 0 %.");
            assert!(!ok && text.contains(&expected), "{text}");
        }
    }
    let store = kirja_storage::LedgerStore::open(db).unwrap();
    let fy = store.list_fiscal_years().unwrap()[0].id.clone();
    assert!(store.list_vouchers(&fy, None, None).unwrap().is_empty());
    drop(store);
    let (ok, text) = import("25,5", &["--commit"]);
    assert!(ok, "{text}");
    let (ok, text) = run(&["report", db, "--type", "alv"]);
    assert!(
        ok && text.contains("25,50") && text.contains("2,55"),
        "{text}"
    );
}

#[test]
fn invoice_vat_given_as_a_rate_is_in_the_vat_report() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    };
    #[rustfmt::skip]
    let init = run(&[
        "init", "--org", "Esimerkki Oy", "--fy-start", "2026-01-01", "--fy-end", "2026-12-31", db,
    ]);
    assert!(init.0, "{}", init.1);
    let create = |rate: &str| {
        let line = format!("Työ|1|h|100|{rate}|3000");
        #[rustfmt::skip]
        let args = ["invoice", "create", db, "--buyer", "Bee", "--date", "2026-02-01", "--line", &line];
        run(&args)
    };
    let (ok, text) = create("25");
    assert!(!ok && text.contains("Rivi 1: Verokannalle 25 %"), "{text}");
    let (ok, text) = create("25,5 %");
    assert!(ok, "{text}");
    let id = text
        .split("[id=")
        .nth(1)
        .unwrap()
        .split(']')
        .next()
        .unwrap();
    let (ok, text) = run(&["invoice", "finalize", db, "--id", id, "--booking", "commit"]);
    assert!(ok, "{text}");
    let (ok, text) = run(&["report", db, "--type", "alv"]);
    assert!(
        ok && text.contains("ALV255") && text.contains("25,50"),
        "{text}"
    );
}

#[test]
fn cli_warns_about_vat_before_booking_but_never_asks_a_script() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = kirja_bin().args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{args:?}: {err}");
        (String::from_utf8_lossy(&out.stdout).into_owned(), err)
    };
    run(&["init", db, "--org", "A Oy", "--fy-start", "2026-01-01"]);
    let add = |command: &str, vat: &str| {
        let line = format!("3000:C:100.00:ALV255{vat}");
        run(&[
            command,
            "add",
            db,
            "--date",
            "2026-01-15",
            "--desc",
            "Myynti",
            "--line",
            "1910:D:125.50",
            "--line",
            &line,
            "--line",
            "2939:C:25.50",
        ])
    };
    let (out, err) = add("voucher", "");
    assert!(out.contains("Committed voucher MU-0001"), "{out}");
    assert_eq!(err, "");
    assert!(!run(&["check", db]).0.contains("NOTE"));

    let (out, err) = add("voucher", ":99.00");
    assert!(out.contains("Committed voucher MU-0002"), "{out}");
    assert!(
        err.contains("Check VAT: Vientirivi 2, tili 3000: ALV on 99,00 €"),
        "{err}"
    );
    assert!(!err.contains("[y/N]"), "{err}");

    let (_, err) = add("draft", ":99.00");
    assert!(err.contains("Check VAT: "), "{err}");
    let (out, _) = run(&["draft", "list", db, "--json"]);
    let drafts: serde_json::Value = serde_json::from_str(&out).unwrap();
    let id = drafts[0]["id"].as_str().unwrap();
    assert!(run(&["draft", "list", db]).0.contains("CHECK VAT"));
    assert!(run(&["draft", "show", db, "--id", id])
        .0
        .contains("Check VAT:"));
    let (out, _) = run(&["draft", "show", db, "--id", id, "--json"]);
    let shown: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(shown["valid"], true);
    assert_eq!(shown["vat_warnings"].as_array().unwrap().len(), 2);
    let (out, err) = run(&["draft", "commit", db, "--id", id]);
    assert!(
        out.contains("MU-0003") && err.contains("Check VAT: "),
        "{out}{err}"
    );
    add("draft", ":99.00");
    let (out, err) = run(&["draft", "commit", db, "--all", "--yes"]);
    assert!(
        out.contains("MU-0004") && err.contains("Check VAT: Myynti (2026-01-15)"),
        "{out}{err}"
    );

    // The ledger is intact, so the check succeeds.
    let (out, _) = run(&["check", db]);
    assert!(out.starts_with("OK"), "{out}");
    assert!(
        out.contains("1/2026. Tarkista tositteet: MU-0002, MU-0003, MU-0004."),
        "{out}"
    );
    let (out, _) = run(&["check", db, "--json"]);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["warnings"][0]["check"], "vat_report");

    // A rate of last year.
    let (_, err) = run(&[
        "voucher",
        "add",
        db,
        "--date",
        "2026-02-01",
        "--desc",
        "Ateria",
        "--line",
        "4000:D:100.00:OSTO14",
        "--line",
        "1763:D:14.00",
        "--line",
        "1910:C:114.00",
    ]);
    assert!(
        err.contains("ALV-kanta 14 % ei ollut voimassa 1.2.2026"),
        "{err}"
    );
    let csv = dir.path().join("t.csv");
    std::fs::write(&csv, "Päivä;Summa;Saaja\n05.02.2026;-114,00;Ravintola\n").unwrap();
    let import = [
        "import-csv",
        db,
        "--input",
        csv.to_str().unwrap(),
        "--vat-rate",
        "14",
        "--debit-account",
        "4000",
    ];
    let warning = "Check VAT: Rivi 2: ALV-kanta 14 %";
    let (out, err) = run(&import);
    assert!(
        out.contains("DRY-RUN") && err.contains(warning),
        "{out}{err}"
    );
    let (_, err) = run(&[&import[..], &["--commit"]].concat());
    assert!(err.contains(warning), "{err}");
    assert!(run(&["voucher", "list", db]).0.contains("MU-0006"));

    let invoice = |delivery: &str| {
        let (out, err) = run(&[
            "invoice",
            "create",
            db,
            "--buyer",
            "Asiakas Oy",
            "--date",
            "2026-02-01",
            "--delivery-date",
            delivery,
            "--line",
            "Ateria|1|kpl|100.00|ALV14|3000",
        ]);
        let id = out
            .split("[id=")
            .nth(1)
            .unwrap()
            .split(']')
            .next()
            .unwrap()
            .to_string();
        let finalized = run(&["invoice", "finalize", db, "--id", &id, "--booking", "none"]);
        assert!(finalized.0.contains("Finalized"), "{}", finalized.0);
        assert_eq!(err.contains("Check VAT"), finalized.1.contains("Check VAT"));
        err.contains("Check VAT")
    };
    assert!(!invoice("2025-12-20"));
    assert!(invoice("2026-02-01"));
}

#[test]
fn invoice_create_asks_for_the_vat_code_of_a_0_percent_line() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("zero.kirja");
    let db = db.to_str().unwrap();
    let run = |args: &[&str]| kirja_bin().args(args).output().unwrap();
    #[rustfmt::skip]
    let out = run(&[
        "init", "--org", "Esimerkki Oy", "--fy-start", "2026-01-01", "--fy-end", "2026-12-31", db,
    ]);
    assert!(out.status.success());
    let create = |line: &str| {
        #[rustfmt::skip]
        let out = run(&[
            "invoice", "create", db, "--buyer", "Bee", "--date", "2026-02-01", "--line", line,
        ]);
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, err) = create("x|1|h|100|0");
    assert!(
        !ok && err.contains("Rivi 1: 0 %:n myynnille on valittava ALV-koodi")
            && err.contains("EU-TAV0"),
        "{err}"
    );
    assert!(create("x|1|h|100|EU-TAV0").0);

    let out = run(&["org", "update", db, "--vat-registered", "false"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (ok, err) = create("x|1|h|100|0");
    assert!(ok, "{err}");
}

/// Runs `kirja` on one ledger with the fiscal years 2026 and 2027, both open.
struct TwoYears {
    _dir: tempfile::TempDir,
    db: String,
}

impl TwoYears {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("two.kirja").to_str().unwrap().to_string();
        let ledger = Self { _dir: dir, db };
        #[rustfmt::skip]
        ledger.ok(&["init"], &[
            "--org", "Esimerkki Oy", "--fy-name", "Vuosi 2026", "--fy-start", "2026-01-01", "--fy-end", "2026-12-31",
        ]);
        #[rustfmt::skip]
        ledger.ok(&["new-period"], &[
            "--name", "Vuosi 2027", "--start", "2027-01-01", "--end", "2027-12-31",
        ]);
        ledger
    }

    /// The outcome and everything that was printed.
    fn run(&self, command: &[&str], args: &[&str]) -> (bool, String) {
        let args = [command, &[self.db.as_str()], args].concat();
        let out = kirja_bin().args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr),
        )
    }

    fn ok(&self, command: &[&str], args: &[&str]) -> String {
        let (success, text) = self.run(command, args);
        assert!(success, "{command:?} {args:?}: {text}");
        text
    }

    fn store(&self) -> kirja_storage::LedgerStore {
        kirja_storage::LedgerStore::open(&self.db).unwrap()
    }

    /// 2026 and 2027.
    fn years(&self) -> [kirja_core::FiscalYear; 2] {
        self.store()
            .list_fiscal_years()
            .unwrap()
            .try_into()
            .unwrap()
    }

    /// `voucher add` or `draft add`.
    fn add(&self, command: &str, args: &[&str]) -> (bool, String) {
        #[rustfmt::skip]
        let lines = ["--desc", "Kahvi", "--line", "4000:D:10.00", "--line", "1910:C:10.00"];
        self.run(&[command, "add"], &[args, &lines].concat())
    }
}

fn is_open(fy: &kirja_core::FiscalYear) -> bool {
    fy.status == kirja_core::PeriodStatus::Open
}

#[test]
fn permanent_commands_ask_which_of_several_open_fiscal_years_is_meant() {
    let ledger = TwoYears::new();
    let [first, second] = ledger.years();
    for date in ["2026-12-30", "2027-01-02"] {
        let year = if date < "2027" { &first.id } else { &second.id };
        let (ok, text) = ledger.add("draft", &["--date", date, "--fy", year]);
        assert!(ok, "{text}");
    }
    for (command, args) in [
        (&["lock-period"][..], &[][..]),
        (&["draft", "commit"][..], &["--all"][..]),
    ] {
        let (ok, text) = ledger.run(command, args);
        assert!(!ok && text.contains("--fy <ID>"), "{text}");
        for fy in [&first, &second] {
            assert!(text.contains(&fy.id) && text.contains(&fy.name), "{text}");
        }
    }
    assert!(ledger.years().iter().all(is_open));
    let text = ledger.ok(&["draft", "commit"], &["--all", "--fy", &first.id]);
    assert!(
        text.contains("2026-12-30") && !text.contains("2027"),
        "{text}"
    );

    ledger.ok(&["lock-period"], &["--fy", &first.id]);
    assert_eq!(ledger.years().map(|fy| is_open(&fy)), [false, true]);
    // Only one open year is left, so it is the one that is meant.
    ledger.ok(&["draft", "commit"], &["--all"]);
    ledger.ok(&["lock-period"], &[]);
    assert_eq!(ledger.years().map(|fy| is_open(&fy)), [false, false]);
}

#[test]
fn commands_choose_the_fiscal_year_from_the_date() {
    let ledger = TwoYears::new();
    let [first, second] = ledger.years().map(|fy| fy.id);
    let invoice = |args: &[&str]| {
        let line = ["--buyer", "Bee", "--line", "x|1|h|100|ALV255"];
        ledger.run(&["invoice", "create"], &[args, &line].concat())
    };
    for (date, year, other) in [
        ("2026-12-30", &first, &second),
        ("2027-01-02", &second, &first),
    ] {
        for chosen in [&[][..], &["--fy", year][..]] {
            let args = [&["--date", date][..], chosen].concat();
            for (ok, text) in [
                ledger.add("voucher", &args),
                ledger.add("draft", &args),
                invoice(&args),
            ] {
                assert!(ok && !text.contains("NEEDS REVIEW"), "{text}");
            }
        }
        // The chosen year is never replaced by another one.
        let args = ["--date", date, "--fy", other];
        for (ok, text) in [
            ledger.add("voucher", &args),
            ledger.add("draft", &args),
            invoice(&args),
            ledger.run(
                &["lock-vat"],
                &["--start", date, "--end", date, "--fy", other],
            ),
        ] {
            assert!(!ok && text.contains("ei ole tilikaudella"), "{text}");
        }
    }
    // A date in no fiscal year: a voucher is refused, and a draft waits for the year.
    let args = ["--date", "2028-01-02"];
    assert!(!ledger.add("voucher", &args).0);
    let (ok, text) = ledger.add("draft", &args);
    assert!(ok && text.contains("NEEDS REVIEW"), "{text}");

    let january = ["--start", "2026-01-01", "--end", "2026-01-31"];
    ledger.ok(&["lock-vat"], &january);
    let store = ledger.store();
    for (year, vouchers, drafts, vat_locks) in [(&first, 2, 2, 1), (&second, 2, 3, 0)] {
        assert_eq!(
            store.list_vouchers(year, None, None).unwrap().len(),
            vouchers
        );
        assert_eq!(
            store.list_staged_vouchers(Some(year), None).unwrap().len(),
            drafts
        );
        assert_eq!(store.list_invoices(Some(year), None).unwrap().len(), 2);
        assert_eq!(store.list_vat_periods(year).unwrap().len(), vat_locks);
    }
}

#[test]
fn commands_find_a_voucher_by_its_number_or_the_listed_id() {
    let ledger = TwoYears::new();
    // MU-0001 in both years, MU-0002 only in 2026.
    for date in ["2026-02-01", "2027-02-01", "2026-03-01"] {
        assert!(ledger.add("voucher", &["--date", date]).0);
    }
    let [first, _] = ledger.years().map(|fy| fy.id);
    let vouchers = ledger.store().list_vouchers(&first, None, None).unwrap();
    let [january, march] = vouchers.as_slice() else {
        panic!("{vouchers:?}");
    };

    let list = ledger.ok(&["voucher", "list"], &["--fy", &first]);
    let listed: Vec<&str> = list
        .lines()
        .skip(1)
        .map(|l| l.split_whitespace().nth(2).unwrap())
        .collect();
    let pdf = std::path::Path::new(&ledger.db).with_extension("pdf");
    let pdf = pdf.to_str().unwrap();
    for (given, voucher) in [
        (listed[0], january),
        (january.id.as_str(), january),
        (listed[1], march),
        ("MU-0002", march),
        ("mu-2", march),
    ] {
        let text = ledger.ok(&["voucher", "pdf"], &["--id", given, "--output", pdf]);
        assert!(text.contains(&voucher.id), "{given}: {text}");
    }

    for command in ["pdf", "reverse"] {
        let rest = match command {
            "pdf" => ["--output", pdf],
            _ => ["--date", "2027-03-01"],
        };
        let (ok, text) = ledger.run(
            &["voucher", command],
            &[&["--id", "MU-0001"], &rest[..]].concat(),
        );
        assert!(!ok && text.contains(&january.id), "{text}");
        assert!(
            text.contains("Vuosi 2026") && text.contains("Vuosi 2027"),
            "{text}"
        );
        for unknown in [
            "MU-0009",
            "MU",
            "v-",
            &january.id[..9],
            "",
            "%",
            "v-________",
        ] {
            let (ok, text) = ledger.run(
                &["voucher", command],
                &[&["--id", unknown], &rest[..]].concat(),
            );
            assert!(!ok && text.contains("ei löydy"), "{unknown}: {text}");
        }
    }

    let receipt = std::path::Path::new(&ledger.db).with_file_name("kuitti.pdf");
    std::fs::write(&receipt, b"%PDF-1.4\n%%EOF\n").unwrap();
    let input = ["--voucher", "MU-0002", "--input", receipt.to_str().unwrap()];
    ledger.ok(&["receipt", "attach"], &input);
    let text = ledger.ok(&["receipt", "list"], &["--voucher", listed[1]]);
    assert!(text.contains("kuitti.pdf"), "{text}");
    let text = ledger.ok(
        &["voucher", "reverse"],
        &["--id", "MU-0002", "--date", "2026-03-01"],
    );
    assert!(text.contains(&format!("reversing {}", march.id)), "{text}");
}

#[test]
fn a_piped_report_is_the_same_as_its_file() {
    let ledger = TwoYears::new();
    let [first, _] = ledger.years().map(|fy| fy.id);
    let file = std::path::Path::new(&ledger.db).with_extension("out");
    for format in ["text", "csv"] {
        let args = [
            "report",
            &ledger.db,
            "--type",
            "paivakirja",
            "--format",
            format,
            "--fy",
            &first,
        ];
        let piped = kirja_bin().args(args).output().unwrap();
        let output = ["--output", file.to_str().unwrap()];
        let written = kirja_bin().args(args).args(output).output().unwrap();
        assert!(piped.status.success() && written.status.success());
        assert!(!piped.stdout.is_empty());
        assert!(piped.stdout == std::fs::read(&file).unwrap(), "{format}");
        std::fs::remove_file(&file).unwrap();
    }
}

#[test]
fn report_with_an_impossible_period_fails_and_writes_nothing() {
    let ledger = TwoYears::new();
    let [first, _] = ledger.years().map(|fy| fy.id);
    let file = std::path::Path::new(&ledger.db).with_extension("txt");
    for format in ["text", "json", "csv", "pdf"] {
        #[rustfmt::skip]
        let (ok, text) = ledger.run(&["report"], &[
            "--type", "paivakirja", "--format", format, "--output", file.to_str().unwrap(),
            "--fy", &first, "--start", "2026-12-31", "--end", "2026-01-01",
        ]);
        assert!(
            !ok && text.contains("on loppupäivän 1.1.2026 jälkeen"),
            "{text}"
        );
        assert!(!file.exists());
    }
}

#[test]
fn output_has_plain_values() {
    let ledger = TwoYears::new();
    let [first, second] = ledger.years().map(|fy| fy.id);
    let dir = std::path::Path::new(&ledger.db).parent().unwrap();
    let write = |name: &str, content: &str| {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_string()
    };

    let csv = write(
        "t.csv",
        "Kirjauspäivä;Saaja/Maksaja;Määrä\n05.02.2026;Kahvila;-5,00\n",
    );
    let text = ledger.ok(&["import-csv"], &["--input", &csv, "--inspect"]);
    let mapping = "--date-col 0 --amount-col 2 --counterparty-col 1";
    assert!(
        text.contains(&format!("Suggested mapping: {mapping}\n")),
        "{text}"
    );
    // The import takes the options as they are.
    let options: Vec<&str> = mapping.split(' ').collect();
    let text = ledger.ok(
        &["import-csv"],
        &[&["--input", &csv, "--fy", &first][..], &options].concat(),
    );
    assert!(text.contains("2026-02-05"), "{text}");

    // Also when a header is a number that could be the place of another column.
    let csv = write("n.csv", "1;Kirjauspäivä;Määrä;0\n77;06.02.2026;-6,00;88\n");
    let text = ledger.ok(&["import-csv"], &["--input", &csv, "--inspect"]);
    let mapping = "--date-col 1 --amount-col 2";
    assert!(
        text.contains(&format!("Suggested mapping: {mapping}\n")),
        "{text}"
    );
    let options: Vec<&str> = mapping.split(' ').collect();
    let text = ledger.ok(
        &["import-csv"],
        &[&["--input", &csv, "--fy", &first][..], &options].concat(),
    );
    assert!(text.contains("2026-02-06"), "{text}");

    let statement = |ids: &str| {
        format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt>{ids}</Stmt></BkToCstmrStmt></Document>"#
        )
    };
    let ids = "<Id>S1</Id><Acct><Id><IBAN>FI2112345600000785</IBAN></Id></Acct>";
    for (ids, start) in [
        (ids, "CAMT.053 Statement S1 | IBAN: FI2112345600000785 | 0 "),
        ("<Id>S1</Id>", "CAMT.053 Statement S1 | IBAN: - | 0 "),
        // Not as such to the terminal
        (
            "<Id>S'1\u{1b}[2J</Id>",
            "CAMT.053 Statement S'1 [2J | IBAN: - | 0 ",
        ),
    ] {
        let xml = write("t.xml", &statement(ids));
        let text = ledger.ok(&["import-camt"], &["--input", &xml]);
        assert!(text.starts_with(start), "{text}");
    }

    let text = ledger.ok(&["lock-period"], &["--fy", &first]);
    let time = text.trim_end().rsplit(" at ").next().unwrap();
    assert!(time.len() == 20 && time.ends_with('Z'), "{text}");

    // The help of `report` says that the latest open year is the default.
    let text = ledger.ok(&["report"], &["--type", "paivakirja"]);
    assert!(text.contains("Vuosi 2027"), "{text}");
    ledger.ok(&["lock-period"], &["--fy", &second]);
    let text = ledger.ok(&["report"], &["--type", "paivakirja"]);
    assert!(text.contains("Vuosi 2027"), "{text}");
}

#[test]
fn a_blank_account_is_refused_and_not_replaced_by_the_default() {
    let ledger = TwoYears::new();
    #[rustfmt::skip]
    let invoice = ["--buyer", "Asiakas Oy", "--date", "2026-04-01", "--due", "2026-04-15",
        "--line", "Palvelu|1|kpl|100.00|ALV255|3000"];
    let (ok, text) = ledger.run(
        &["invoice", "create"],
        &[&invoice[..], &["--receivable", " "]].concat(),
    );
    assert!(!ok, "{text}");
    let text = ledger.ok(&["invoice", "create"], &invoice);
    let id = text
        .split("[id=")
        .nth(1)
        .unwrap()
        .split(']')
        .next()
        .unwrap();
    ledger.ok(
        &["invoice", "finalize"],
        &["--id", id, "--booking", "commit"],
    );
    let pay = ["--id", id, "--date", "2026-04-10", "--bank-account"];
    let (ok, text) = ledger.run(&["invoice", "pay"], &[&pay[..], &[" "]].concat());
    assert!(!ok && text.contains("Pankkitili puuttuu"), "{text}");
    ledger.ok(&["invoice", "pay"], &[&pay[..], &["1910"]].concat());

    // A result to carry over, for which the account is needed
    let (ok, text) = ledger.add("voucher", &["--date", "2027-01-02"]);
    assert!(ok, "{text}");
    #[rustfmt::skip]
    let (ok, text) = ledger.run(&["new-period"], &[
        "--name", "Vuosi 2028", "--start", "2028-01-01", "--end", "2028-12-31", "--retained-earnings", " ",
    ]);
    assert!(!ok, "{text}");
    assert_eq!(ledger.store().list_fiscal_years().unwrap().len(), 2);
}

#[test]
fn texts_from_a_statement_cannot_control_the_terminal() {
    let ledger = TwoYears::new();
    let dir = std::path::Path::new(&ledger.db).parent().unwrap();
    let path = dir.join("t.csv");
    let evil = "Kahvila\u{1b}[2J\u{9b}2J\u{202e}";
    std::fs::write(
        &path,
        format!("Kirjauspäivä;Saaja;Määrä\n05.02.2026;{evil};-5,00\n"),
    )
    .unwrap();
    let input = ["--input", path.to_str().unwrap()];
    let is_safe = |text: &str| !text.contains(['\u{1b}', '\u{9b}', '\u{202e}']);
    for extra in [&[][..], &["--inspect"], &["--commit"]] {
        let text = ledger.ok(&["import-csv"], &[&input[..], extra].concat());
        assert!(is_safe(&text), "{extra:?}: {text:?}");
    }
    let text = ledger.ok(&["import-csv"], &input);
    assert!(text.contains("Kahvila [2J"), "{text}");
    let (_, text) = ledger.run(&["voucher", "list"], &["--fy", evil]);
    assert!(text.contains("unknown fiscal year") && is_safe(&text));
    for (command, input) in [("import-csv", input[1]), ("import-camt", "t.xml")] {
        let xml = dir.join("t.xml");
        std::fs::write(&xml, r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>S1</Id></Stmt></BkToCstmrStmt></Document>"#).unwrap();
        let input = dir.join(input);
        let args = ["--input", input.to_str().unwrap(), "--bank-account", " "];
        let (ok, text) = ledger.run(&[command], &args);
        assert!(!ok && text.contains("Pankkitili puuttuu"), "{text}");
    }
}

#[test]
fn an_unknown_fiscal_year_is_refused_with_a_list_of_the_years() {
    let ledger = TwoYears::new();
    let dir = std::path::Path::new(&ledger.db).parent().unwrap();
    let write = |name: &str, content: &str| {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_string()
    };
    let csv = write(
        "t.csv",
        "Kirjauspäivä;Saaja;Määrä\n05.02.2026;Kahvila;-5,00\n",
    );
    let xml = write(
        "t.xml",
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>S1</Id></Stmt></BkToCstmrStmt></Document>"#,
    );
    let zip = dir.join("audit.zip").to_str().unwrap().to_string();
    let lines = [
        "--desc",
        "Kahvi",
        "--line",
        "4000:D:10.00",
        "--line",
        "1910:C:10.00",
    ];
    let entry = [&["--date", "2026-02-01"][..], &lines].concat();
    #[rustfmt::skip]
    let commands: [(&[&str], Vec<&str>); 16] = [
        (&["voucher", "list"], vec![]),
        (&["voucher", "add"], entry.clone()),
        (&["draft", "list"], vec![]),
        (&["draft", "add"], entry),
        (&["draft", "commit"], vec!["--all"]),
        (&["draft", "commit"], vec!["--id", "sv-1"]),
        (&["invoice", "list"], vec![]),
        (&["invoice", "receivables"], vec![]),
        (&["invoice", "create"], vec!["--buyer", "Asiakas Oy", "--date", "2026-04-01", "--line", "Työ|1|kpl|100.00|ALV255|3000"]),
        (&["import-csv"], vec!["--input", &csv]),
        (&["import-camt"], vec!["--input", &xml]),
        (&["lock-period"], vec![]),
        (&["lock-vat"], vec!["--start", "2026-01-01", "--end", "2026-01-31"]),
        (&["report"], vec!["--type", "tase"]),
        (&["export-audit"], vec!["--output", &zip]),
        (&["new-period"], vec!["--name", "2028", "--start", "2028-01-01", "--end", "2028-12-31"]),
    ];
    for (command, mut args) in commands {
        args.extend([
            if command == ["new-period"] {
                "--from-fy"
            } else {
                "--fy"
            },
            "typo",
        ]);
        let (ok, text) = ledger.run(command, &args);
        assert!(
            !ok && text.contains("unknown fiscal year 'typo'"),
            "{command:?}: {text}"
        );
        for fy in ledger.years() {
            assert!(
                text.contains(&fy.id) && text.contains(&fy.name),
                "{command:?}: {text}"
            );
        }
    }
}

#[test]
fn each_booked_statement_row_and_voucher_is_on_one_line() {
    let ledger = TwoYears::new();
    let dir = std::path::Path::new(&ledger.db).parent().unwrap();
    let xml = dir.join("t.xml");
    std::fs::write(&xml, r#"<Document><BkToCstmrStmt><Stmt><Id>S1</Id><Ntry><Amt Ccy="EUR">6.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-03-01</Dt></BookgDt><NtryDtls><TxDtls><RmtInf><Ustrd>viesti&#10;  Committed MU-9999 (2026-03-02) Asiakas</Ustrd></RmtInf></TxDtls></NtryDtls></Ntry></Stmt></BkToCstmrStmt></Document>"#).unwrap();
    let text = ledger.ok(
        &["import-camt"],
        &["--input", xml.to_str().unwrap(), "--commit"],
    );
    let committed = |text: &str| {
        text.lines()
            .filter(|l| l.starts_with("  Committed"))
            .count()
    };
    assert_eq!(committed(&text), 1, "{text}");

    // A description that has the line break in the ledger
    ledger.ok(
        &["voucher", "add"],
        &[
            "--date",
            "2026-04-01",
            "--desc",
            "eka\nMU-9999 toka",
            "--line",
            "4000:D:1.00",
            "--line",
            "1910:C:1.00",
            "-y",
        ],
    );
    let fy = ledger.years()[0].id.clone();
    let text = ledger.ok(&["voucher", "list"], &["--fy", &fy]);
    assert!(text.contains("eka MU-9999 toka"), "{text}");
}

/// Runs kirja and returns whether it succeeded and everything it printed.
fn run_all(args: &[&str]) -> (bool, String) {
    let out = kirja_bin().args(args).output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

#[rustfmt::skip]
fn init_2026(db: &str, org: &str) -> (bool, String) {
    run_all(&["init", db, "--org", org, "--fy-start", "2026-01-01", "--fy-end", "2026-12-31"])
}

/// A finalized invoice of 251.00 whose sale is booked. Returns its ID and reference.
#[rustfmt::skip]
fn booked_invoice_of_251(db: &str) -> (String, String) {
    let (ok, text) = run_all(&[
        "invoice", "create", db, "--buyer", "Asiakas Oy", "--date", "2026-02-01",
        "--line", "Työ|1|kpl|200.00",
    ]);
    assert!(ok, "{text}");
    let id = text.split("[id=").nth(1).unwrap().split(']').next().unwrap().to_string();
    let (ok, text) = run_all(&["invoice", "finalize", db, "--id", &id, "--booking", "commit"]);
    assert!(ok, "{text}");
    let (_, json) = run_all(&["invoice", "show", db, "--id", &id, "--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["total_gross"], "251.00");
    (id, json["reference_number"].as_str().unwrap().to_string())
}

#[test]
fn cli_partial_payments_from_statements_reduce_what_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    assert!(init_2026(db, "Esimerkki Oy").0);
    let (id, reference) = booked_invoice_of_251(db);
    let import = |day: &str, amount: &str| {
        let csv = dir.path().join(format!("{day}.csv"));
        let text =
            format!("Pvm;Summa;Saaja;Viite\n{day}.02.2026;{amount};Asiakas Oy;{reference}\n");
        std::fs::write(&csv, text).unwrap();
        let (ok, text) = run_all(&[
            "import-csv",
            db,
            "--input",
            csv.to_str().unwrap(),
            "--commit",
        ]);
        assert!(ok, "{text}");
    };
    let show = || {
        let (_, json) = run_all(&["invoice", "show", db, "--id", &id, "--json"]);
        serde_json::from_str::<serde_json::Value>(&json).unwrap()
    };
    import("10", "100,00");
    let (_, open) = run_all(&["invoice", "receivables", db]);
    assert!(open.contains("151.00") || open.contains("151,00"), "{open}");
    assert_eq!(show()["open_gross"], "151.00");

    import("20", "151,00");
    let (_, open) = run_all(&["invoice", "receivables", db]);
    assert!(!open.contains("Asiakas Oy"), "{open}");
    assert_eq!(show()["status"], "paid");
    let (ok, text) = run_all(&["invoice", "pay", db, "--id", &id, "--date", "2026-02-21"]);
    assert!(!ok, "{text}");
    let (ok, text) = run_all(&["check", db]);
    assert!(ok, "{text}");
}

#[test]
#[rustfmt::skip]
fn cli_new_period_takes_balances_only_from_the_year_before() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    assert!(init_2026(db, "Esimerkki Oy").0);
    booked_invoice_of_251(db);
    let new_period = |year: &str, extra: &[&str]| {
        let (start, end) = (format!("{year}-01-01"), format!("{year}-12-31"));
        let args = ["new-period", db, "--name", year, "--start", &start, "--end", &end];
        run_all(&[&args, extra].concat())
    };
    let years = || {
        let store = kirja_storage::LedgerStore::open(db).unwrap();
        let mut years = store.list_fiscal_years().unwrap();
        years.sort_by_key(|y| y.start_date);
        let count = |id: &str| store.list_vouchers(id, None, None).unwrap().len();
        years.into_iter().map(|y| (y.name, count(&y.id), y.id)).collect::<Vec<_>>()
    };
    // A year that would leave a gap on either side is refused.
    for year in ["2028", "2024"] {
        let (ok, text) = new_period(year, &[]);
        assert!(!ok, "{text}");
    }
    let id_2026 = years()[0].2.clone();
    let (ok, text) = new_period("2025", &["--from-fy", &id_2026]);
    assert!(!ok, "{text}");
    assert_eq!(years().len(), 1);

    let (ok, text) = new_period("2025", &[]);
    assert!(ok, "{text}");
    let (ok, text) = new_period("2027", &[]);
    assert!(ok, "{text}");
    let counts: Vec<_> = years().into_iter().map(|(name, n, _)| (name, n)).collect();
    // The earlier year has no opening voucher and the later one has.
    assert_eq!((counts[0].0.as_str(), counts[0].1), ("2025", 0));
    assert_eq!((counts[2].0.as_str(), counts[2].1), ("2027", 1));
    let (ok, text) = run_all(&["check", db]);
    assert!(ok, "{text}");
}

#[test]
#[rustfmt::skip]
fn cli_refuses_an_empty_name_and_an_invoice_in_a_locked_vat_period() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("a.kirja");
    let db = db.to_str().unwrap();
    for name in ["", "  "] {
        let (ok, text) = init_2026(db, name);
        assert!(!ok, "{text}");
        assert!(!std::path::Path::new(db).exists());
    }
    assert!(init_2026(db, "Esimerkki Oy").0);
    let (ok, text) = run_all(&[
        "invoice", "create", db, "--buyer", "Asiakas Oy", "--date", "2026-02-01",
        "--line", "Työ|1|kpl|200.00",
    ]);
    assert!(ok, "{text}");
    let id = text.split("[id=").nth(1).unwrap().split(']').next().unwrap();
    let (ok, text) = run_all(&["lock-vat", db, "--start", "2026-02-01", "--end", "2026-02-28"]);
    assert!(ok, "{text}");
    for booking in ["stage", "commit"] {
        let (ok, text) = run_all(&["invoice", "finalize", db, "--id", id, "--booking", booking]);
        assert!(!ok, "{booking}: {text}");
        let (_, json) = run_all(&["invoice", "show", db, "--id", id, "--json"]);
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["status"], "draft", "{booking}");
    }
}
