//! CLI contract tests: `--help` snapshots, and failure paths that must exit non-zero with
//! a readable message instead of panicking or changing the ledger.
//!
//! Regenerate the help snapshot after an intended change:
//!
//! ```sh
//! UPDATE_SNAPSHOTS=1 cargo test -p kirja-cli --test cli_contract
//! ```

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn kirja() -> Command {
    Command::new(env!("CARGO_BIN_EXE_kirja"))
}

fn run(args: &[&str]) -> Output {
    kirja().args(args).output().expect("run kirja")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n")
}

/// The command failed cleanly: non-zero exit, a message on stderr, and no panic.
#[track_caller]
fn assert_clean_failure(out: &Output, expect_in_stderr: &[&str]) {
    let err = stderr(out);
    assert!(
        !out.status.success(),
        "expected failure, got success.\nstdout: {}",
        stdout(out)
    );
    // Exit code 2 is clap's usage error: the test would then not reach the code under test.
    assert_ne!(
        out.status.code(),
        Some(2),
        "usage error instead of a runtime failure:\n{err}"
    );
    assert!(!err.contains("panicked"), "kirja panicked:\n{err}");
    assert!(!err.contains("RUST_BACKTRACE"), "kirja panicked:\n{err}");
    assert!(
        !err.trim().is_empty(),
        "failure without a message on stderr"
    );
    let lower = err.to_lowercase();
    for needle in expect_in_stderr {
        assert!(
            lower.contains(&needle.to_lowercase()),
            "stderr does not mention '{needle}':\n{err}"
        );
    }
}

#[track_caller]
fn assert_ok(out: &Output) {
    assert!(out.status.success(), "command failed:\n{}", stderr(out));
}

fn init_ledger(dir: &Path) -> PathBuf {
    let db = dir.join("testi.kirja");
    assert_ok(&run(&[
        "init",
        db.to_str().unwrap(),
        "--org",
        "CLI Testi Oy",
        "--fy-start",
        "2026-01-01",
        "--fy-end",
        "2026-12-31",
    ]));
    db
}

fn voucher_count(db: &Path) -> usize {
    let store = kirja_storage::LedgerStore::open_read_only(db).unwrap();
    let fy = store.list_fiscal_years().unwrap()[0].id.clone();
    store.list_vouchers(&fy, None, None).unwrap().len()
}

// ---------------------------------------------------------------------------
// --help snapshot
// ---------------------------------------------------------------------------

/// Subcommand names listed under `Commands:` in a help text.
fn subcommands(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| l.trim() != "Commands:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(str::to_string)
        .collect()
}

fn collect_help(path: &mut Vec<String>, out: &mut String) {
    let mut args: Vec<&str> = path.iter().map(String::as_str).collect();
    args.push("--help");
    let res = run(&args);
    assert_ok(&res);
    let help = stdout(&res);
    out.push_str(&format!("===== kirja {} --help =====\n", path.join(" ")));
    out.push_str(help.trim_end());
    out.push_str("\n\n");
    for sub in subcommands(&help) {
        path.push(sub);
        collect_help(path, out);
        path.pop();
    }
}

#[test]
fn help_output_matches_snapshot() {
    let mut actual = String::new();
    collect_help(&mut Vec::new(), &mut actual);
    let snap = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/help.txt");

    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&snap, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&snap)
        .expect("missing tests/snapshots/help.txt")
        .replace("\r\n", "\n");
    if expected != actual {
        let first = expected
            .lines()
            .zip(actual.lines())
            .position(|(a, b)| a != b)
            .unwrap_or(expected.lines().count().min(actual.lines().count()));
        panic!(
            "CLI help changed (first difference at line {}).\n\
             If intended, run `UPDATE_SNAPSHOTS=1 cargo test -p kirja-cli --test cli_contract` \
             and review the diff.\nexpected: {:?}\nactual:   {:?}",
            first + 1,
            expected.lines().nth(first),
            actual.lines().nth(first)
        );
    }
}

#[test]
fn version_flag_prints_workspace_version() {
    let out = run(&["--version"]);
    assert_ok(&out);
    assert!(stdout(&out).contains(env!("CARGO_PKG_VERSION")));
}

// ---------------------------------------------------------------------------
// Usage errors
// ---------------------------------------------------------------------------

#[test]
fn usage_errors_exit_with_code_2() {
    for args in [
        vec!["no-such-command"],
        vec!["voucher"],
        vec!["voucher", "add"],
        vec!["voucher", "add", "x.kirja", "--date", "2026-01-01"],
        vec!["init", "--fy-start", "not-a-date"],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(!stderr(&out).contains("panicked"));
    }
}

// ---------------------------------------------------------------------------
// Bad ledger files
// ---------------------------------------------------------------------------

#[test]
fn missing_or_corrupt_ledger_files_fail_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("puuttuu.kirja");
    let garbage = dir.path().join("roskaa.kirja");
    std::fs::write(&garbage, b"this is not an SQLite database at all\n").unwrap();
    let empty = dir.path().join("tyhja.kirja");
    std::fs::write(&empty, b"").unwrap();

    // A real ledger cut in half.
    let good = init_ledger(dir.path());
    let bytes = std::fs::read(&good).unwrap();
    let truncated = dir.path().join("katkaistu.kirja");
    std::fs::write(&truncated, &bytes[..bytes.len() / 2]).unwrap();

    for file in [&missing, &garbage, &truncated, &empty] {
        let f = file.to_str().unwrap();
        for args in [
            vec!["check", f],
            vec!["accounts", f],
            vec!["voucher", "list", f],
            vec!["report", f, "--type", "tase"],
        ] {
            let out = run(&args);
            assert_clean_failure(&out, &[]);
        }
    }
    assert!(!missing.exists(), "a read command created a missing ledger");
}

#[test]
fn init_refuses_to_overwrite_an_existing_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    assert_ok(&run(&[
        "voucher",
        "add",
        db.to_str().unwrap(),
        "--date",
        "2026-02-01",
        "--desc",
        "Eka",
        "--line",
        "4000:D:10.00",
        "--line",
        "1910:C:10.00",
    ]));
    let out = run(&[
        "init",
        db.to_str().unwrap(),
        "--org",
        "Toinen Oy",
        "--fy-start",
        "2026-01-01",
        "--fy-end",
        "2026-12-31",
    ]);
    assert_clean_failure(&out, &[]);
    assert_eq!(voucher_count(&db), 1, "init wiped an existing ledger");
}

// ---------------------------------------------------------------------------
// Bookkeeping rules
// ---------------------------------------------------------------------------

#[test]
fn invalid_vouchers_are_rejected_without_committing() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let f = db.to_str().unwrap();

    let cases: [(&str, &str, &[&str]); 8] = [
        ("unbalanced", "2026-02-01", &["4000:D:10.00", "1910:C:9.99"]),
        ("single line", "2026-02-01", &["4000:D:10.00"]),
        (
            "negative",
            "2026-02-01",
            &["4000:D:-10.00", "1910:C:-10.00"],
        ),
        ("zero", "2026-02-01", &["4000:D:0.00", "1910:C:0.00"]),
        (
            "unknown account",
            "2026-02-01",
            &["0000:D:10.00", "1910:C:10.00"],
        ),
        ("bad side", "2026-02-01", &["4000:X:10.00", "1910:C:10.00"]),
        (
            "outside fiscal year",
            "2027-01-01",
            &["4000:D:10.00", "1910:C:10.00"],
        ),
        (
            "not a number",
            "2026-02-01",
            &["4000:D:kymmenen", "1910:C:10.00"],
        ),
    ];
    for (label, date, lines) in cases {
        let mut args = vec!["voucher", "add", f, "--date", date, "--desc", label];
        for l in lines {
            args.extend(["--line", l]);
        }
        let out = run(&args);
        assert!(!out.status.success(), "{label} was accepted");
        assert_clean_failure(&out, &[]);
    }
    assert_eq!(voucher_count(&db), 0);
    assert_ok(&run(&["check", f]));
}

#[test]
fn locked_vat_period_and_fiscal_year_reject_new_vouchers() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let f = db.to_str().unwrap();
    let add = |date: &str| {
        run(&[
            "voucher",
            "add",
            f,
            "--date",
            date,
            "--desc",
            "Lukittu",
            "--line",
            "4000:D:10.00",
            "--line",
            "1910:C:10.00",
        ])
    };

    assert_ok(&add("2026-01-15"));
    assert_ok(&run(&[
        "lock-vat",
        f,
        "--start",
        "2026-01-01",
        "--end",
        "2026-01-31",
    ]));
    assert_clean_failure(&add("2026-01-20"), &[]);
    assert_ok(&add("2026-02-01"));
    assert_eq!(voucher_count(&db), 2);

    // A correcting voucher dated inside the locked period must fail too.
    let store = kirja_storage::LedgerStore::open_read_only(&db).unwrap();
    let fy = store.list_fiscal_years().unwrap()[0].id.clone();
    let first = store.list_vouchers(&fy, None, None).unwrap()[0].id.clone();
    drop(store);
    assert_clean_failure(
        &run(&[
            "voucher",
            "reverse",
            f,
            "--id",
            &first,
            "--date",
            "2026-01-31",
        ]),
        &[],
    );
    assert_eq!(voucher_count(&db), 2);

    // A locked fiscal year accepts nothing at all.
    assert_ok(&run(&["lock-period", f, "--fy", &fy]));
    assert_clean_failure(&add("2026-06-01"), &[]);
    assert_eq!(voucher_count(&db), 2);
    assert_ok(&run(&["check", f]));
}

// ---------------------------------------------------------------------------
// Untrusted import files
// ---------------------------------------------------------------------------

#[test]
fn malformed_import_files_fail_cleanly_and_leave_the_ledger_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let f = db.to_str().unwrap();

    let write = |name: &str, bytes: &[u8]| {
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p.display().to_string()
    };
    let billion_laughs = write(
        "laughs.xml",
        br#"<?xml version="1.0"?>
<!DOCTYPE lolz [<!ENTITY lol "lol"><!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
<!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">]>
<Document><BkToCstmrStmt><Stmt><Ntry><Amt Ccy="EUR">&lol3;</Amt></Ntry></Stmt></BkToCstmrStmt></Document>"#,
    );
    let truncated_xml = write(
        "katkennut.xml",
        b"<?xml version=\"1.0\"?><Document><BkToCstmrStmt><Stmt><Ntry><Amt Ccy=\"EUR\">1",
    );
    let binary = write("binaari.xml", &[0u8, 159, 146, 150, 255, 0, 1, 2]);
    let huge_amount = write(
        "iso.xml",
        br#"<?xml version="1.0"?><Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt>
<Ntry><Amt Ccy="EUR">99999999999999999999999999999999999.99</Amt><CdtDbtInd>CRDT</CdtDbtInd>
<BookgDt><Dt>2026-02-01</Dt></BookgDt></Ntry></Stmt></BkToCstmrStmt></Document>"#,
    );

    for file in [&billion_laughs, &truncated_xml, &binary, &huge_amount] {
        let out = run(&["import-camt", f, "--input", file, "--commit"]);
        assert!(
            !stderr(&out).contains("panicked"),
            "import-camt {file} panicked"
        );
        if file != &huge_amount {
            assert_clean_failure(&out, &[]);
        }
    }

    let bad_csv = write("roska.csv", &[0xff, 0xfe, 0x00, b';', b'\n', 0x80, 0x81]);
    let out = run(&["import-csv", f, "--input", &bad_csv, "--commit"]);
    assert!(!stderr(&out).contains("panicked"));

    let bad_tlk = write("roska.tlk", b"\x00\x01garbage that is not a Tappio file");
    let out = run(&["import-tlk", f, "--input", &bad_tlk]);
    assert!(!stderr(&out).contains("panicked"));

    assert_eq!(
        voucher_count(&db),
        0,
        "a malformed import committed vouchers"
    );
    assert_ok(&run(&["check", f]));
}

#[test]
fn statement_rows_go_to_the_fiscal_year_of_their_date() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let f = db.to_str().unwrap();
    let years = || {
        let store = kirja_storage::LedgerStore::open(&db).unwrap();
        let mut years = store.list_fiscal_years().unwrap();
        years.sort_by_key(|y| y.start_date);
        let count = |id: &str| store.list_vouchers(id, None, None).unwrap().len();
        years
            .into_iter()
            .map(|y| (count(&y.id), y.id))
            .collect::<Vec<_>>()
    };
    assert_ok(&run(&[
        "new-period",
        f,
        "--name",
        "2027",
        "--start",
        "2027-01-01",
        "--end",
        "2027-12-31",
    ]));
    let csv = dir.path().join("tili.csv");
    std::fs::write(
        &csv,
        "Pvm;Summa;Saaja\n30.12.2026;-5,00;Kahvila\n02.01.2027;-6,00;Kauppa\n",
    )
    .unwrap();
    let import = |extra: &[&str]| {
        let args = [
            "import-csv",
            f,
            "--input",
            csv.to_str().unwrap(),
            "--commit",
        ];
        run(&[&args, extra].concat())
    };
    // A chosen year is the only one.
    let last = &years()[1].1;
    assert_clean_failure(&import(&["--fy", last]), &["CSV row 2: "]);
    assert_ok(&import(&[]));
    let counts: Vec<usize> = years().iter().map(|y| y.0).collect();
    assert_eq!(counts, [1, 1]);
}

#[test]
fn a_dry_run_marks_the_transactions_that_commit_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let f = db.to_str().unwrap();
    let csv = dir.path().join("tili.csv");
    std::fs::write(
        &csv,
        "Pvm;Summa;Saaja\n10.02.2026;-5,00;Kahvila\n31.12.2025;-6,00;Kauppa\n30.12.2025;-7,00;Kioski\n",
    )
    .unwrap();
    let csv = ["import-csv", f, "--input", csv.to_str().unwrap()];
    let xml = dir.path().join("tili.xml");
    let entry = |date: &str| {
        format!(
            r#"<Ntry><Amt Ccy="EUR">5.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts><BookgDt><Dt>{date}</Dt></BookgDt></Ntry>"#
        )
    };
    std::fs::write(
        &xml,
        format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Id>1</Id>{}{}{}</Stmt></BkToCstmrStmt></Document>"#,
            entry("2026-02-11"),
            entry("2025-12-31"),
            entry("2025-12-30"),
        ),
    )
    .unwrap();
    let camt = ["import-camt", f, "--input", xml.to_str().unwrap()];
    for (args, second, third) in [
        (csv, "CSV row 3: ", "CSV row 4: "),
        (camt, "entry 2 (2025-12-31): ", "entry 3 (2025-12-30): "),
    ] {
        let preview = run(&args);
        assert_ok(&preview);
        let text = stdout(&preview);
        assert_eq!(text.matches("[CANNOT BE BOOKED: ").count(), 2, "{text}");
        assert!(text.contains("2 transaction(s) cannot be booked"), "{text}");
        let refused = run(&[&args[..], &["--commit"]].concat());
        assert_clean_failure(&refused, &[second, third, "Nothing was committed"]);
        assert_eq!(voucher_count(&db), 0);
    }
}

#[test]
fn csv_import_books_a_payment_that_needs_several_lines() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let f = db.to_str().unwrap();
    let mut store = kirja_storage::LedgerStore::open(&db).unwrap();
    let date = |d: &str| d.parse::<chrono::NaiveDate>().unwrap();
    let line = |rate: &str| kirja_core::InvoiceLineInput {
        description: "Työ".into(),
        quantity: "1".parse().unwrap(),
        unit: "kpl".into(),
        unit_price_net: "100".parse().unwrap(),
        vat_code: (rate == "0").then(|| "ALV0".into()),
        vat_rate: rate.parse().unwrap(),
        account_code: "3000".into(),
    };
    let input = kirja_core::InvoiceInput {
        fiscal_year_id: store.list_fiscal_years().unwrap()[0].id.clone(),
        invoice_number: None,
        kind: kirja_core::InvoiceKind::Invoice,
        language: kirja_core::InvoiceLanguage::Fi,
        credits_invoice_id: None,
        contact_id: None,
        buyer_name: "Asiakas Oy".into(),
        buyer_business_id: None,
        buyer_vat_id: None,
        buyer_address: None,
        buyer_postal_code: None,
        buyer_city: None,
        buyer_country: None,
        buyer_email: None,
        issue_date: date("2026-02-01"),
        due_date: date("2026-02-15"),
        delivery_date: None,
        payment_terms_days: 14,
        late_interest_pct: None,
        our_reference: None,
        your_reference: None,
        reference_format: kirja_core::ReferenceFormat::Finnish,
        reference_number: None,
        receivable_account_code: "1701".into(),
        notes: None,
        lines: vec![line("25.5"), line("0")],
    };
    let id = store.create_invoice(&input).unwrap().id;
    let invoice = store
        .finalize_invoice(&id, kirja_core::InvoiceBookingMode::None, None)
        .unwrap()
        .invoice;
    drop(store);

    let csv = dir.path().join("tili.csv");
    let row = |reference: &str| {
        format!(
            "Pvm;Summa;Saaja;Viite\n10.02.2026;225,50;Asiakas;{reference}\n11.02.2026;-5,00;Kahvila;\n"
        )
    };
    std::fs::write(&csv, row(&invoice.reference_number)).unwrap();
    let import = |extra: &[&str]| {
        let args = ["import-csv", f, "--input", csv.to_str().unwrap()];
        run(&[&args, extra].concat())
    };
    let preview = import(&[]);
    assert_ok(&preview);
    let text = stdout(&preview);
    assert!(text.contains("4 vientiä"), "{text}");
    assert!(text.contains("C:3000 100,00 € (ALV0)"), "{text}");
    let done = import(&["--commit"]);
    assert_ok(&done);
    let text = stdout(&done);
    assert!(text.contains("225,50 € [RECONCILED"), "{text}");
    assert_eq!(voucher_count(&db), 2);
    let again = import(&["--commit", "--skip-duplicates"]);
    assert_ok(&again);
    assert_eq!(voucher_count(&db), 2);
}

#[test]
fn cli_security_hardening_regression_checks() {
    let dir = tempfile::tempdir().unwrap();
    let db = init_ledger(dir.path());
    let f = db.to_str().unwrap();

    // 1. Huge payment terms fail cleanly without panicking in chrono.
    let out = run(&[
        "invoice",
        "create",
        f,
        "--buyer",
        "Asiakas Oy",
        "--date",
        "2026-04-01",
        "--terms",
        "999999999999",
        "--line",
        "Konsultointi:1:kpl:100.00:25.5:3000",
    ]);
    assert_clean_failure(&out, &["Maksuehdon"]);

    // 2. export-audit refuses to overwrite the active ledger itself.
    let overwrite_self = run(&["export-audit", f, "--output", f]);
    assert_clean_failure(&overwrite_self, &["refusing to overwrite"]);

    // 3. export-audit refuses symlink targets and sets 0600 permissions on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let target = dir.path().join("target.zip");
        let link = dir.path().join("link.zip");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let sym_out = run(&["export-audit", f, "--output", link.to_str().unwrap()]);
        assert_clean_failure(&sym_out, &["symbolic link"]);

        let zip = dir.path().join("audit.zip");
        assert_ok(&run(&[
            "export-audit",
            f,
            "--output",
            zip.to_str().unwrap(),
        ]));
        let mode = std::fs::metadata(&zip).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0600 on audit zip, got {:o}", mode);

        // Refreshing a non-restricted export over an existing 0600 file preserves 0600.
        let pdf = dir.path().join("tase.pdf");
        std::fs::write(&pdf, b"placeholder").unwrap();
        std::fs::set_permissions(&pdf, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_ok(&run(&[
            "report",
            f,
            "--type",
            "tase",
            "--output",
            pdf.to_str().unwrap(),
        ]));
        let refreshed_mode = std::fs::metadata(&pdf).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            refreshed_mode, 0o600,
            "expected preserved 0600 on refreshed export, got {:o}",
            refreshed_mode
        );
    }

    // 4. draft add with missing/unreadable receipt fails BEFORE creating a staged voucher.
    let missing_receipt = dir.path().join("does-not-exist.pdf");
    let draft_out = run(&[
        "draft",
        "add",
        f,
        "--date",
        "2026-02-01",
        "--desc",
        "Atomic receipt check",
        "--line",
        "4000:D:10.00",
        "--line",
        "1910:C:10.00",
        "--receipt",
        missing_receipt.to_str().unwrap(),
    ]);
    assert_clean_failure(&draft_out, &[]);
    let store = kirja_storage::LedgerStore::open_read_only(&db).unwrap();
    assert!(
        store.list_staged_vouchers(None, None).unwrap().is_empty(),
        "failed receipt load should not leave behind an orphaned staged voucher"
    );
}

#[test]
fn a_report_template_moves_between_ledgers_and_makes_reports() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    let (first, second) = (init_ledger(&a), init_ledger(&b));
    let (first, second) = (first.to_str().unwrap(), second.to_str().unwrap());
    let path = |name: &str| dir.path().join(name).display().to_string();
    let (written, exported) = (path("oma.json"), path("viety.json"));
    std::fs::write(
        &written,
        r#"{ "kirja_report_template": 1, "name": "Kuukausi", "rows": [
            { "name": "Myynti", "source": "accounts", "items": "3000-3999, 9999" },
            { "name": "Vero", "source": "vat", "items": "ALV255", "turn_sign": true },
            { "name": "Summa", "source": "rows", "items": "1-2" } ] }"#,
    )
    .unwrap();
    assert_ok(&run(&[
        "report-template",
        "import",
        first,
        "--input",
        &written,
    ]));
    let again = run(&["report-template", "import", first, "--input", &written]);
    assert_clean_failure(&again, &["'Kuukausi' on jo olemassa"]);
    let export = ["report-template", "export", first, "--template", "Kuukausi"];
    assert_ok(&run(&[&export[..], &["--output", &exported]].concat()));
    assert_ok(&run(&[
        "report-template",
        "import",
        second,
        "--input",
        &exported,
    ]));
    assert!(stdout(&run(&["report-template", "list", second])).contains("Kuukausi"));

    assert_ok(&run(&[
        "voucher",
        "add",
        second,
        "--date",
        "2026-02-10",
        "--desc",
        "Myynti",
        "--line",
        "1910:D:125.50",
        "--line",
        "3000:C:100.00:ALV255:25.50",
        "--line",
        "2939:C:25.50",
    ]));
    let report = |extra: &[&str]| {
        let base = ["report", second, "--template", "Kuukausi"];
        run(&[&base[..], extra].concat())
    };
    let february = [
        "--start",
        "2026-02-01",
        "--end",
        "2026-02-28",
        "--compare-start",
        "2026-01-01",
        "--compare-end",
        "2026-01-31",
    ];
    let text = report(&february);
    assert_ok(&text);
    let text = stdout(&text);
    let summa = text.lines().find(|l| l.starts_with("Summa")).unwrap();
    let words: Vec<&str> = summa.split_whitespace().collect();
    assert_eq!(words, ["Summa", "74,50", "0,00"]);
    assert!(text.contains("ei ole tilikartassa: 9999"), "{text}");

    let csv = report(&["--format", "csv"]);
    assert_ok(&csv);
    assert!(stdout(&csv).ends_with("Myynti;100,00\nVero;-25,50\nSumma;74,50\n"));
    assert!(stderr(&csv).contains("9999"));
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&report(&["--format", "json"]))).unwrap();
    assert_eq!(json["rows"][2]["amount"], "74.50");
    let pdf = path("oma.pdf");
    assert_ok(&report(&["--format", "pdf", "--output", &pdf]));
    assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF-"));

    assert_clean_failure(&report(&["--format", "pdf"]), &["--output"]);
    assert_clean_failure(
        &report(&["--compare-end", "2024-01-01"]),
        &["Vertailukauden"],
    );
    assert_clean_failure(
        &run(&["report", second, "--template", "Toinen"]),
        &["Raporttipohjaa 'Toinen' ei löydy"],
    );
    std::fs::write(&written, "{}").unwrap();
    assert_clean_failure(
        &run(&["report-template", "import", second, "--input", &written]),
        &["ei ole raporttipohja"],
    );
    assert_ok(&run(&[
        "report-template",
        "delete",
        second,
        "--template",
        "Kuukausi",
    ]));
    assert_clean_failure(&report(&[]), &["ei löydy"]);
    let none = run(&["report", second]);
    assert_eq!(none.status.code(), Some(2), "{}", stderr(&none));
}
