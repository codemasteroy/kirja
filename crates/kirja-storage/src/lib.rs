//! Single-file `.kirja` SQLite storage, Kirjanpitolaki immutability triggers,
//! gapless monotonic voucher numbering, and SHA-256 receipt vault.

pub mod error;
pub mod migrations;
pub mod store;

pub use error::StorageError;
pub use migrations::{KIRJA_APPLICATION_ID, REQUIRED_TRIGGERS};
pub use store::{
    compute_sha256_hex, InitLedgerParams, LedgerStore, OpenNewFiscalYearParams, OpenedFiscalYear,
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use kirja_core::{ReceiptMimeType, TemplateKind, VoucherDraft, VoucherLineDraft};
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn test_ledger() -> (LedgerStore, String) {
        let store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: Some("1234567-8".into()),
            domicile: Some("Helsinki".into()),
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Tilikausi 2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        })
        .expect("create in-memory ledger");
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
        (store, fy_id)
    }

    #[test]
    fn enforces_sqlite_immutability_triggers_and_gapless_numbering() {
        let (mut store, fy_id) = test_ledger();

        let v1 = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MY".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
                description: "Myyntilasku 1".into(),
                reference: Some("1001".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("125.50")),
                    VoucherLineDraft::credit("3000", dec("100.00")).with_vat(
                        "ALV255",
                        dec("25.5"),
                        dec("25.50"),
                    ),
                    VoucherLineDraft::credit("2939", dec("25.50")),
                ],
            })
            .expect("commit v1");
        assert_eq!(v1.voucher_number, 1);

        let v2 = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MY".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 20).unwrap(),
                description: "Myyntilasku 2".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("200.00")),
                    VoucherLineDraft::credit("3100", dec("200.00")),
                ],
            })
            .expect("commit v2");
        assert_eq!(v2.voucher_number, 2);

        // Attempt direct SQL UPDATE on committed voucher -> MUST be blocked by SQLite trigger!
        let upd_err = store
            .connection()
            .execute(
                "UPDATE vouchers SET description = 'Tampered' WHERE id = ?1",
                [&v1.id],
            )
            .unwrap_err();
        assert!(
            upd_err.to_string().contains("immutable"),
            "unexpected error: {upd_err}"
        );

        // Attempt direct SQL DELETE on committed voucher -> MUST be blocked by SQLite trigger!
        let del_err = store
            .connection()
            .execute("DELETE FROM vouchers WHERE id = ?1", [&v1.id])
            .unwrap_err();
        assert!(
            del_err.to_string().contains("cannot be deleted"),
            "unexpected error: {del_err}"
        );

        // Attempt direct SQL UPDATE on voucher_lines -> MUST be blocked!
        let line_upd_err = store
            .connection()
            .execute(
                "UPDATE voucher_lines SET amount = '999.99' WHERE voucher_id = ?1",
                [&v1.id],
            )
            .unwrap_err();
        assert!(line_upd_err.to_string().contains("immutable"));

        // Correction must be done via explicit reversing voucher (korjaustosite)
        let rev = store
            .reverse_voucher(
                &v1.id,
                NaiveDate::from_ymd_opt(2026, 1, 25).unwrap(),
                Some("KO"),
                None,
            )
            .expect("commit reversal");
        assert_eq!(rev.series_code, "KO");
        assert_eq!(rev.voucher_number, 1);
        assert_eq!(rev.corrects_voucher_id.as_deref(), Some(v1.id.as_str()));

        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "issues: {:?}", report.issues);
        assert_eq!(report.vouchers_checked, 3);
        assert_eq!(report.triggers_verified, REQUIRED_TRIGGERS.len());
    }

    #[test]
    fn enforces_receipt_vault_sha256_and_immutability() {
        let (mut store, fy_id) = test_ledger();
        let v = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "OS".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 10).unwrap(),
                description: "Toimistotarvikkeet".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("8600", dec("50.00")),
                    VoucherLineDraft::credit("1910", dec("50.00")),
                ],
            })
            .unwrap();

        let fake_pdf = b"%PDF-1.4\n% kirja receipt fixture\n%%EOF\n";
        let meta = store
            .store_and_attach_receipt(&v.id, "kuitti-001.pdf", ReceiptMimeType::Pdf, fake_pdf)
            .expect("attach receipt");
        assert_eq!(meta.sha256_hex, compute_sha256_hex(fake_pdf));

        let fy_receipts = store.list_fiscal_year_receipts(&fy_id).unwrap();
        assert_eq!(fy_receipts.get(&v.id).map(Vec::len), Some(1));
        assert_eq!(fy_receipts[&v.id][0].id, meta.id);

        // Direct SQL tamper on receipts must be blocked by trigger
        let err = store
            .connection()
            .execute(
                "UPDATE receipts SET content = X'00' WHERE id = ?1",
                [&meta.id],
            )
            .unwrap_err();
        assert!(err.to_string().contains("immutable"));

        let fetched = store.get_receipt(&meta.id).expect("verified read");
        assert_eq!(fetched.content, fake_pdf);

        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "issues: {:?}", report.issues);
        assert_eq!(report.receipts_checked, 1);
    }

    #[test]
    fn locked_vat_and_fiscal_periods_block_new_postings() {
        let (mut store, fy_id) = test_ledger();
        store
            .lock_vat_period(
                &fy_id,
                NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
                Some(dec("0.00")),
            )
            .expect("lock jan vat");

        // Voucher in Jan must fail
        let err = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
                description: "Myöhäinen kirjaus".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("10.00")),
                    VoucherLineDraft::credit("3100", dec("10.00")),
                ],
            })
            .unwrap_err();
        assert!(matches!(
            err,
            StorageError::Domain(kirja_core::DomainError::DateInLockedVatPeriod { .. })
        ));

        // Lock entire fiscal year -> cannot unlock or post in Feb
        store.lock_fiscal_year(&fy_id).expect("lock fy");
        let unlock_err = store
            .connection()
            .execute(
                "UPDATE fiscal_years SET status = 'open' WHERE id = ?1",
                [&fy_id],
            )
            .unwrap_err();
        assert!(unlock_err.to_string().contains("immutable"));

        let post_err = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id,
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 15).unwrap(),
                description: "Lukitulle tilikaudelle".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("10.00")),
                    VoucherLineDraft::credit("3100", dec("10.00")),
                ],
            })
            .unwrap_err();
        assert!(matches!(
            post_err,
            StorageError::Domain(kirja_core::DomainError::ClosedFiscalYear { .. })
        ));
    }

    #[test]
    fn single_file_on_disk_persists_wal_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("yhdistys.kirja");
        {
            let mut store = LedgerStore::create(
                &db_path,
                InitLedgerParams {
                    org_name: "Koodikerho ry".into(),
                    business_id: None,
                    domicile: Some("Tampere".into()),
                    template: TemplateKind::Yhdistys,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap();
            let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
            store
                .commit_voucher(VoucherDraft {
                    fiscal_year_id: fy_id,
                    series_code: "PA".into(),
                    entry_date: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
                    description: "Jäsenmaksut 2026".into(),
                    reference: None,
                    corrects_voucher_id: None,
                    lines: vec![
                        VoucherLineDraft::debit("1910", dec("150.00")),
                        VoucherLineDraft::credit("3500", dec("150.00")),
                    ],
                })
                .unwrap();
        }

        let reopened = LedgerStore::open(&db_path).unwrap();
        assert_eq!(reopened.organization().unwrap().name, "Koodikerho ry");
        let report = reopened.verify_integrity().unwrap();
        assert!(report.ok);
        assert_eq!(report.vouchers_checked, 1);
    }

    #[test]
    fn opens_new_fiscal_year_and_carries_forward_closing_balances_and_profit() {
        let (mut store, fy_2026) = test_ledger();

        // Capital 1000.00 + revenue 300.00 - expense 120.00 => Bank = 1180.00, Capital = 1000.00, Profit = 180.00
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_2026.clone(),
                series_code: "PA".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
                description: "Osakepääoma".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("1000.00")),
                    VoucherLineDraft::credit("2001", dec("1000.00")),
                ],
            })
            .unwrap();
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_2026.clone(),
                series_code: "MY".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                description: "Myynti".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("300.00")),
                    VoucherLineDraft::credit("3100", dec("300.00")),
                ],
            })
            .unwrap();
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_2026.clone(),
                series_code: "OS".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 8, 1).unwrap(),
                description: "Kulu".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("8600", dec("120.00")),
                    VoucherLineDraft::credit("1910", dec("120.00")),
                ],
            })
            .unwrap();

        // Lock 2026
        store.lock_fiscal_year(&fy_2026).unwrap();

        // Start 2027 carrying forward closing balances from locked 2026
        let opened = store
            .open_new_fiscal_year(OpenNewFiscalYearParams {
                name: "Tilikausi 2027".into(),
                start_date: NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
                end_date: NaiveDate::from_ymd_opt(2027, 12, 31).unwrap(),
                carry_forward_from_fy_id: Some(fy_2026),
                retained_earnings_account: None,
            })
            .expect("open 2027");

        assert_eq!(opened.fiscal_year.name, "Tilikausi 2027");
        let opening = opened.opening_voucher.expect("opening voucher emitted");
        assert_eq!(opening.series_code, "TP");
        assert_eq!(opening.voucher_number, 1);
        assert_eq!(opening.total_debit(), dec("1180.00"));
        assert_eq!(opening.total_credit(), dec("1180.00"));
        assert!(opening
            .lines
            .iter()
            .any(|l| l.account_code == "2280" && l.amount == dec("180.00")));

        let check = store.verify_integrity().unwrap();
        assert!(check.ok, "issues: {:?}", check.issues);
    }
}
