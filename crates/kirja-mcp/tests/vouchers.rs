//! What the voucher tools return and find.

mod common;

use common::{call, Fixture, Mode};
use serde_json::{json, Value};

fn voucher(description: &str, amount: &str) -> Value {
    json!({ "entry_date": "2026-02-01", "description": description, "lines": [
        { "account_code": "1910", "side": "debit", "amount": amount },
        { "account_code": "3000", "side": "credit", "amount": amount, "vat_code": "ALV255" }
    ]})
}

#[test]
fn responses_show_the_amounts_as_they_are_stored() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    for (given, amount, vat) in [
        ("+5", "5.00", "1.28"),
        (".5", "0.50", "0.13"),
        ("1 000", "1000.00", "255.00"),
        ("12.5", "12.50", "3.19"),
    ] {
        let r = call(&mut server, "commit_voucher", voucher("Myynti", given));
        let committed = &r["structuredContent"]["voucher"];
        let r = call(
            &mut server,
            "create_staged_voucher",
            voucher("Myynti", given),
        );
        let staged = &r["structuredContent"]["staged_voucher"];
        for lines in [&committed["lines"], &staged["lines"]] {
            assert_eq!(lines[0]["amount"], amount, "{given}: {lines}");
            assert_eq!(lines[1]["amount"], amount, "{given}: {lines}");
            assert_eq!(lines[1]["vat_amount"], vat, "{given}: {lines}");
            assert_eq!(lines[1]["vat_rate"], "25.5", "{given}: {lines}");
        }
    }
}

#[test]
fn searches_ignore_the_case_of_finnish_letters() {
    let fx = Fixture::new();
    let mut server = fx.server(Mode::DirectCommit);
    for description in ["ÄITIYSLOMA", "sähkölasku"] {
        call(&mut server, "commit_voucher", voucher(description, "10.00"));
    }
    for (search, found) in [("äitiys", 1), ("ÄITIYS", 1), ("SÄHKÖ", 1), ("ÖLJY", 0)] {
        let r = call(&mut server, "list_vouchers", json!({ "search": search }));
        assert_eq!(r["structuredContent"]["total_matching"], found, "{search}");
    }
    let mut count = |search: &str| {
        let r = call(&mut server, "list_accounts", json!({ "search": search }));
        r["structuredContent"]["count"].as_u64().unwrap()
    };
    assert!(count("pääoma") > 0);
    assert_eq!(count("PÄÄOMA"), count("pääoma"));
}
