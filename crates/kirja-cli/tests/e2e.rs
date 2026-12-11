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
            "--org",
            "Koodipaja Oy",
            "--business-id",
            "2345678-9",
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
    std::fs::write(&receipt_path, b"%PDF-1.4\n% E2E receipt\n%%EOF\n").unwrap();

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
