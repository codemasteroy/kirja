//! Single-file `.kirja` SQLite storage, Kirjanpitolaki immutability triggers,
//! gapless monotonic voucher numbering, and SHA-256 receipt vault.

pub mod error;
pub mod migrations;
mod opening;
mod partial_payments;
mod report_templates;
pub mod store;

pub use error::StorageError;
pub use kirja_core::{InvoiceToPay, StatementVoucher};
pub use migrations::{KIRJA_APPLICATION_ID, REQUIRED_TRIGGERS};
pub use opening::{OpeningDifference, OpeningDifferenceRow};
pub use report_templates::{
    parse_report_template, report_template_json, ReportTemplateInfo, MAX_TEMPLATE_BYTES,
};
pub use store::{
    compute_sha256_hex, find_retained_earnings_account, ledger_file_exists, CaptureImportOutcome,
    CommittedDrafts, DraftVersionChange, DuplicateAction, DuplicateChoice, EarlierTappioImport,
    FinalizedInvoice, InitLedgerParams, LedgerStore, OpenNewFiscalYearParams, OpenedFiscalYear,
    ProvisionalLedger, RepeatedTappioImport, RetainedEarningsAccount, ReversalDateSuggestion,
    ReversalInvoiceChange, SettledInvoice, StatementOutcome, TappioImportOutcome, TappioYearImport,
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, NaiveDate, Utc};
    use kirja_core::{
        Invoice, InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceStatus, ReceiptMimeType,
        TemplateKind, VoucherDraft, VoucherLineDraft,
    };
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn outgoing(date: NaiveDate) -> kirja_core::OutgoingPayment<'static> {
        kirja_core::OutgoingPayment {
            date,
            amount: dec("100.00"),
            fallback_account: None,
            is_account_chosen: false,
        }
    }

    fn test_ledger() -> (LedgerStore, String) {
        let store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: Some("1234567-1".into()),
            domicile: Some("Helsinki".into()),
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Tilikausi 2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        })
        .expect("create in-memory ledger");
        let mut store = store;
        // New ledgers default to a single series; most tests exercise multi-series behaviour.
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                single_series_code: Some(String::new()),
                ..Default::default()
            })
            .unwrap();
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
        (store, fy_id)
    }

    #[test]
    fn a_statement_is_not_booked_if_another_program_wrote_after_the_check() {
        let day = |s: &str| NaiveDate::from_str(s).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Pankki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: day("2026-01-01"),
                fiscal_year_end: day("2026-12-31"),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let draft = statement_draft(
            &fy,
            "2026-02-10",
            &[("1910", "D", "10"), ("3000", "C", "10")],
        );
        let items = || {
            vec![StatementVoucher {
                draft: draft.clone(),
                invoice: None,
                payroll: None,
                bank_row: None,
            }]
        };
        let ask = DuplicateChoice {
            action: DuplicateAction::Ask,
            seen: Vec::new(),
            left_out: Vec::new(),
        };
        let checked = store.data_version().unwrap();
        let count = || store.list_vouchers(&fy, None, None).map(|v| v.len());
        // Reads of one snapshot do not see what the other program writes between them.
        store
            .read_snapshot(|| -> Result<(), StorageError> {
                assert_eq!(count()?, 0);
                LedgerStore::open(&path)?.commit_voucher(draft.clone())?;
                assert_eq!(count()?, 0);
                Ok(())
            })
            .unwrap();
        assert_eq!(count().unwrap(), 1);
        let refused = store.commit_statement_vouchers_if_unchanged(items(), &ask, Some(checked));
        assert!(matches!(refused, Err(StorageError::LedgerChangedMeanwhile)));
        assert_eq!(store.list_vouchers(&fy, None, None).unwrap().len(), 1);

        let checked = store.data_version().unwrap();
        store
            .commit_statement_vouchers_if_unchanged(items(), &ask, Some(checked))
            .unwrap();
        assert_eq!(store.list_vouchers(&fy, None, None).unwrap().len(), 2);
    }

    #[test]
    fn statement_vouchers_settle_payroll_once_across_connections_and_years() {
        use kirja_core::PayrollPaymentOutcome::{Matched, NoMatch};
        let day = |s: &str| NaiveDate::from_str(s).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("palkat.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Palkka Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: day("2026-01-01"),
                fiscal_year_end: day("2026-12-31"),
            },
        )
        .unwrap();
        let old_fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let draft = |fy: &str, date: &str, lines| VoucherDraft {
            fiscal_year_id: fy.into(),
            series_code: "MU".into(),
            entry_date: day(date),
            description: "Palkat".into(),
            reference: None,
            corrects_voucher_id: None,
            lines,
        };
        let payroll = || {
            vec![
                VoucherLineDraft::debit("5000", dec("100.00")),
                VoucherLineDraft::credit("2921", dec("100.00")),
            ]
        };
        store
            .commit_voucher(draft(&old_fy, "2026-12-15", payroll()))
            .unwrap();
        let opened = store
            .open_new_fiscal_year(OpenNewFiscalYearParams {
                name: "2027".into(),
                start_date: day("2027-01-01"),
                end_date: day("2027-12-31"),
                carry_forward_from_fy_id: Some(old_fy),
                retained_earnings_account: RetainedEarningsAccount::Automatic,
            })
            .unwrap();
        let fy = opened.fiscal_year.id;
        // Reversing the opening voucher does not pay December's taxes.
        store
            .reverse_voucher(
                &opened.opening_voucher.unwrap().id,
                day("2027-01-02"),
                Some("MU"),
                None,
            )
            .unwrap();
        store
            .commit_voucher(draft(&fy, "2027-01-15", payroll()))
            .unwrap();

        let open = |s: &LedgerStore, date: &str| {
            s.payroll_payables()
                .unwrap()
                .match_payments(&[outgoing(day(date))])
                .remove(0)
        };
        let item = |date: &str, m: &kirja_core::PayrollPaymentMatch| {
            let mut lines = m.debit_lines(dec("100.00")).unwrap();
            lines.push(VoucherLineDraft::credit("1910", dec("100.00")));
            StatementVoucher {
                draft: draft(&fy, date, lines),
                invoice: None,
                payroll: Some(m.clone()),
                bank_row: None,
            }
        };

        // Two programs hold the same match: only the first one is booked.
        let mut other = LedgerStore::open(&path).unwrap();
        let Matched(december) = open(&store, "2027-01-12") else {
            panic!("December's taxes are open");
        };
        store
            .commit_statement_vouchers(vec![item("2027-01-12", &december)], &unasked())
            .unwrap();
        let err = other
            .commit_statement_vouchers(vec![item("2027-01-12", &december)], &unasked())
            .unwrap_err();
        assert!(matches!(err, StorageError::PayrollAlreadySettled(_)));
        assert_eq!(other.list_vouchers(&fy, None, None).unwrap().len(), 4);

        // The carried-forward balance is not a third liability.
        let Matched(january) = open(&store, "2027-02-12") else {
            panic!("January's taxes are open");
        };
        assert_ne!(january.voucher_id, december.voucher_id);
        // A part payment earlier in the same batch, or a payment date far from the voucher
        let part = |date: &str| StatementVoucher {
            draft: draft(
                &fy,
                date,
                vec![
                    VoucherLineDraft::debit("2921", dec("50.00")),
                    VoucherLineDraft::credit("1910", dec("50.00")),
                ],
            ),
            invoice: None,
            payroll: None,
            bank_row: None,
        };
        let before = store.list_vouchers(&fy, None, None).unwrap().len();
        for batch in [
            vec![item("2027-02-12", &january), part("2027-02-10")],
            vec![item("2027-01-03", &january)],
        ] {
            let err = store
                .commit_statement_vouchers(batch, &unasked())
                .unwrap_err();
            assert!(matches!(err, StorageError::PayrollAlreadySettled(_)));
        }
        assert_eq!(store.list_vouchers(&fy, None, None).unwrap().len(), before);
        store
            // A later part payment does not touch the match
            .commit_statement_vouchers(
                vec![part("2027-02-20"), item("2027-02-12", &january)],
                &unasked(),
            )
            .unwrap();
        assert_eq!(open(&store, "2027-02-12"), NoMatch);
    }

    fn statement_draft(fy: &str, date: &str, lines: &[(&str, &str, &str)]) -> VoucherDraft {
        VoucherDraft {
            fiscal_year_id: fy.into(),
            series_code: "MU".into(),
            entry_date: NaiveDate::from_str(date).unwrap(),
            description: "x".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: lines
                .iter()
                .map(|(account, side, amount)| match *side {
                    "D" => VoucherLineDraft::debit(*account, dec(amount)),
                    _ => VoucherLineDraft::credit(*account, dec(amount)),
                })
                .collect(),
        }
    }

    #[test]
    fn an_unchanged_ledger_books_what_the_preview_matched() {
        use kirja_core::PayrollPaymentOutcome::{Matched, NoMatch};
        let (mut store, fy) = test_ledger();
        for (date, lines) in [
            (
                "2026-01-15",
                vec![
                    ("5000", "D", "1400"),
                    ("2921", "C", "600"),
                    ("2921", "C", "500"),
                    ("2921", "C", "300"),
                ],
            ),
            (
                "2026-01-16",
                vec![
                    ("5000", "D", "1500"),
                    ("2921", "C", "700"),
                    ("2921", "C", "100"),
                    ("2922", "C", "700"),
                ],
            ),
            // Already booked, but later than the payments of the statement
            (
                "2026-02-08",
                vec![
                    ("2921", "D", "800"),
                    ("2922", "D", "100"),
                    ("1910", "C", "900"),
                ],
            ),
        ] {
            store
                .commit_voucher(statement_draft(&fy, date, &lines))
                .unwrap();
        }
        let pay = |amount: &str| kirja_core::OutgoingPayment {
            amount: dec(amount),
            fallback_account: Some("2921"),
            ..outgoing(NaiveDate::from_str("2026-02-05").unwrap())
        };
        let outcomes = store
            .payroll_payables()
            .unwrap()
            .match_payments(&[pay("300"), pay("700")]);
        let [NoMatch, Matched(m)] = outcomes.as_slice() else {
            panic!("{outcomes:?}");
        };
        let item = |amount: &str, payroll| StatementVoucher {
            draft: statement_draft(
                &fy,
                "2026-02-05",
                &[("2921", "D", amount), ("1910", "C", amount)],
            ),
            invoice: None,
            payroll,
            bank_row: None,
        };
        store
            .commit_statement_vouchers(
                vec![item("300", None), item("700", Some(m.clone()))],
                &unasked(),
            )
            .unwrap();
    }

    /// A payment of `amount` on `date`, negative when it is outgoing.
    fn payment(fy: &str, date: &str, amount: &str, text: &str) -> StatementVoucher {
        let (incoming, abs) = match amount.strip_prefix('-') {
            Some(abs) => (false, abs),
            None => (true, amount),
        };
        let lines = if incoming {
            [("1910", "D", abs), ("2990", "C", abs)]
        } else {
            [("4000", "D", abs), ("1910", "C", abs)]
        };
        let mut draft = statement_draft(fy, date, &lines);
        draft.description = text.into();
        StatementVoucher {
            bank_row: kirja_core::StatementRow::from_draft(&draft, "1910", incoming, text),
            draft,
            invoice: None,
            payroll: None,
        }
    }

    fn choose(action: DuplicateAction, seen: &[kirja_core::PossibleDuplicate]) -> DuplicateChoice {
        DuplicateChoice {
            action,
            seen: seen.to_vec(),
            left_out: seen.iter().map(|d| d.index).collect(),
        }
    }

    /// Nothing was marked in the preview.
    fn unasked() -> DuplicateChoice {
        choose(DuplicateAction::Ask, &[])
    }

    fn booked(outcome: StatementOutcome) -> (Vec<String>, usize) {
        match outcome {
            StatementOutcome::Committed { vouchers, skipped } => (
                vouchers.into_iter().map(|v| v.description).collect(),
                skipped.len(),
            ),
            other => panic!("nothing was booked: {other:?}"),
        }
    }

    fn asked(outcome: StatementOutcome) -> Vec<kirja_core::PossibleDuplicate> {
        match outcome {
            StatementOutcome::PossibleDuplicates(found) => found,
            other => panic!("booked without asking: {other:?}"),
        }
    }

    #[test]
    fn transactions_that_look_booked_are_not_booked_without_a_choice() {
        use DuplicateAction::{Book, Skip};
        let (mut store, fy) = test_ledger();
        let january = || {
            vec![
                payment(&fy, "2026-01-10", "-20.00", "Kahvi"),
                payment(&fy, "2026-01-20", "100.00", "Asiakas"),
            ]
        };
        let count = |s: &LedgerStore| s.list_vouchers(&fy, None, None).unwrap().len();
        booked(
            store
                .commit_statement_vouchers(january(), &unasked())
                .unwrap(),
        );

        // The same statement again
        let seen = asked(
            store
                .commit_statement_vouchers(january(), &unasked())
                .unwrap(),
        );
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].voucher, "MU-0001 (10.1.2026)");
        assert_eq!(count(&store), 2);

        // An overlapping one, when January has been locked: only the new rows are booked, and the
        // second of two identical payments is a new one.
        store
            .lock_vat_period(
                &fy,
                "2026-01-01".parse().unwrap(),
                "2026-01-31".parse().unwrap(),
            )
            .unwrap();
        let mut overlapping = january();
        overlapping.push(payment(&fy, "2026-02-03", "-20.00", "Kahvi"));
        overlapping.push(payment(&fy, "2026-02-03", "-20.00", "Kahvi"));
        let again = overlapping.clone();
        let seen = asked(
            store
                .commit_statement_vouchers(overlapping.clone(), &unasked())
                .unwrap(),
        );
        assert_eq!(seen.iter().map(|d| d.index).collect::<Vec<_>>(), [0, 1]);
        let skip = choose(Skip, &seen);
        let outcome = store.commit_statement_vouchers(overlapping, &skip).unwrap();
        assert_eq!(booked(outcome), (vec!["Kahvi".into(), "Kahvi".into()], 2));

        // The user has not seen the two that were booked just now.
        let seen = asked(store.commit_statement_vouchers(again, &skip).unwrap());
        assert_eq!(seen.len(), 4);
        assert_eq!(count(&store), 4);

        // An error names the row by its place in the statement, also when others are skipped.
        let batch = vec![
            payment(&fy, "2026-02-03", "-20.00", "Kahvi"),
            payment(&fy, "2026-01-05", "-7.00", "Lukittu kausi"),
        ];
        let seen = asked(
            store
                .commit_statement_vouchers(batch.clone(), &unasked())
                .unwrap(),
        );
        let err = store
            .commit_statement_vouchers(batch, &choose(Skip, &seen))
            .unwrap_err();
        assert!(matches!(
            err,
            StorageError::BatchVoucherValidation { index: 2, .. }
        ));

        let third = vec![payment(&fy, "2026-02-03", "-20.00", "Kahvi")];
        let seen = asked(
            store
                .commit_statement_vouchers(third.clone(), &unasked())
                .unwrap(),
        );
        let outcome = store
            .commit_statement_vouchers(third, &choose(Book, &seen))
            .unwrap();
        assert_eq!(booked(outcome).0.len(), 1);
        assert_eq!(count(&store), 5);
    }

    #[test]
    fn rows_the_user_left_out_are_not_booked_when_they_no_longer_look_booked() {
        use DuplicateAction::{Book, Skip};
        let (mut store, fy) = test_ledger();
        let old = || payment(&fy, "2026-01-10", "-20.00", "Kahvi");
        let both = || vec![old(), payment(&fy, "2026-01-20", "-5.00", "Uusi")];
        booked(
            store
                .commit_statement_vouchers(vec![old()], &unasked())
                .unwrap(),
        );
        let seen = asked(store.commit_statement_vouchers(both(), &unasked()).unwrap());
        assert_eq!(seen.len(), 1);
        store
            .reverse_voucher(
                &seen[0].voucher_id,
                "2026-01-10".parse().unwrap(),
                None,
                None,
            )
            .unwrap();
        for action in [Skip, Book] {
            let choice = choose(action, &seen);
            let outcome = store.commit_statement_vouchers(both(), &choice).unwrap();
            assert!(matches!(outcome, StatementOutcome::DuplicatesGone));
        }
        // The preview marked the row, and the user has not been asked yet.
        let preview = choose(DuplicateAction::Ask, &seen);
        let outcome = store.commit_statement_vouchers(both(), &preview).unwrap();
        assert!(matches!(outcome, StatementOutcome::DuplicatesGone));
        assert_eq!(store.list_vouchers(&fy, None, None).unwrap().len(), 2);
        let outcome = store.commit_statement_vouchers(both(), &unasked()).unwrap();
        assert_eq!(booked(outcome).0.len(), 2);
    }

    #[test]
    fn an_archive_number_booked_like_a_payment_reference_does_not_hide_a_duplicate() {
        let (mut store, fy) = test_ledger();
        let with_reference = |text: &str, reference: &str| {
            let mut p = payment(&fy, "2026-01-10", "20.00", text);
            p.draft.reference = Some(reference.into());
            p.bank_row.as_mut().unwrap().reference = Some(reference.into());
            p
        };
        // An older version booked the archive number of the bank as such.
        let old = with_reference("Asiakas", "20240015");
        booked(
            store
                .commit_statement_vouchers(vec![old], &unasked())
                .unwrap(),
        );
        let same = with_reference("Asiakas", "1234561");
        let found = store.commit_statement_vouchers(vec![same.clone()], &unasked());
        assert_eq!(asked(found.unwrap()).len(), 1);
        // The reference of an invoice is known to be a payment reference.
        store
            .connection()
            .execute_batch(
                "PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON;
                 CREATE TEMP TABLE invoices AS SELECT '20240015' AS reference_number;",
            )
            .unwrap();
        booked(
            store
                .commit_statement_vouchers(vec![same], &unasked())
                .unwrap(),
        );
    }

    #[test]
    fn changing_the_receipts_of_a_draft_changes_its_version() {
        let (mut store, fy) = test_ledger();
        let input = |text: &str| kirja_core::StagedVoucherInput {
            fiscal_year_id: fy.clone(),
            series_code: "MU".into(),
            entry_date: "2026-01-10".parse().unwrap(),
            description: text.into(),
            reference: None,
            corrects_voucher_id: None,
            source: None,
            notes: None,
            lines: payment(&fy, "2026-01-10", "-20.00", "Kahvi").draft.lines,
        };
        let pdf = |n: u8| {
            let bytes = [b"%PDF-1.4 ".as_slice(), &[n]].concat();
            (format!("{n}.pdf"), ReceiptMimeType::Pdf, bytes)
        };
        let draft = store
            .create_staged_voucher_with_receipts(input("Kahvi"), &[pdf(1)])
            .unwrap();
        let version = |s: &LedgerStore| s.get_staged_voucher(&draft.id).unwrap().updated_at;
        assert_eq!(version(&store), draft.updated_at);
        let count = |s: &LedgerStore| s.list_staged_voucher_receipts(&draft.id).unwrap().len();
        assert_eq!(count(&store), 1);

        // Every version is later than the one before, also right after it or when the clock has
        // been set back.
        store
            .connection()
            .execute(
                "UPDATE staged_vouchers SET updated_at = '2099-01-01T00:00:00+00:00'",
                [],
            )
            .unwrap();
        let mut versions = vec![version(&store)];
        for n in 2..5 {
            let (name, mime, bytes) = pdf(n);
            let (_, change) = store
                .attach_staged_receipt_versioned(&draft.id, &name, mime, &bytes)
                .unwrap();
            assert_eq!(Some(&change.before), versions.last());
            assert_eq!(change.after, version(&store));
            versions.push(change.after);
        }
        let receipt = store.list_staged_voucher_receipts(&draft.id).unwrap()[0].clone();
        versions.push(store.delete_staged_receipt(&receipt.id).unwrap().after);
        let saved = store
            .update_staged_voucher_with_receipts(
                &draft.id,
                input("Tee"),
                versions.last().copied(),
                &[pdf(9)],
            )
            .unwrap();
        assert_eq!(saved.updated_at, version(&store));
        versions.push(saved.updated_at);
        assert!(versions.windows(2).all(|w| w[0] < w[1]), "{versions:?}");
        assert_eq!(count(&store), 4);

        let changed = |e: StorageError| matches!(e, StorageError::StagedVoucherChanged(_));
        for old in &versions[..versions.len() - 1] {
            let old = Some(*old);
            assert!(changed(
                store
                    .commit_staged_voucher_with_changes(&draft.id, old)
                    .unwrap_err()
            ));
            assert!(changed(
                store
                    .delete_staged_voucher_if_unchanged(&draft.id, old)
                    .unwrap_err()
            ));
            // Nothing is attached either.
            assert!(changed(
                store
                    .update_staged_voucher_with_receipts(&draft.id, input("x"), old, &[pdf(8)])
                    .unwrap_err()
            ));
        }
        assert_eq!(count(&store), 4);
        store
            .commit_staged_voucher_with_changes(&draft.id, Some(saved.updated_at))
            .unwrap();
    }

    #[test]
    fn a_duplicate_booked_by_another_program_after_the_question_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: "2026-01-01".parse().unwrap(),
                fiscal_year_end: "2026-12-31".parse().unwrap(),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let mut other = LedgerStore::open(&path).unwrap();
        let batch = || vec![payment(&fy, "2026-01-10", "-20.00", "Kahvi")];
        let rows: Vec<_> = batch().into_iter().filter_map(|i| i.bank_row).collect();
        assert_eq!(other.possible_duplicates(&rows).unwrap(), []);
        booked(
            store
                .commit_statement_vouchers(batch(), &unasked())
                .unwrap(),
        );
        assert_eq!(
            asked(
                other
                    .commit_statement_vouchers(batch(), &unasked())
                    .unwrap()
            )
            .len(),
            1
        );
        // A choice made when there was nothing to choose about does not count either.
        let nothing_seen = choose(DuplicateAction::Book, &[]);
        asked(
            other
                .commit_statement_vouchers(batch(), &nothing_seen)
                .unwrap(),
        );
        assert_eq!(other.list_vouchers(&fy, None, None).unwrap().len(), 1);
    }

    #[test]
    fn edited_vouchers_are_found_but_reversed_ones_are_not() {
        let (mut store, fy) = test_ledger();
        // The contra account, VAT and description were edited, and the bank line split.
        let mut edited = statement_draft(
            &fy,
            "2026-01-10",
            &[
                ("6300", "D", "15"),
                ("1763", "D", "5"),
                ("1910", "C", "12"),
                ("1910", "C", "8"),
            ],
        );
        edited.description = "Edustus".into();
        let original = store.commit_voucher(edited).unwrap();
        let batch = || vec![payment(&fy, "2026-01-10", "-20.00", "Kahvi")];
        let rows: Vec<_> = batch().into_iter().filter_map(|i| i.bank_row).collect();
        let found = |s: &LedgerStore| s.possible_duplicates(&rows).unwrap();
        assert_eq!(found(&store)[0].voucher_id, original.id);
        assert_eq!(found(&store)[0].voucher_description, "Edustus");

        // A correction that isn't a full reversal changes nothing.
        let mut partial = statement_draft(
            &fy,
            "2026-01-10",
            &[("4000", "D", "15"), ("6300", "C", "15")],
        );
        partial.corrects_voucher_id = Some(original.id.clone());
        store.commit_voucher(partial).unwrap();
        assert_eq!(found(&store).len(), 1);

        let date = "2026-01-10".parse().unwrap();
        let reversal = store
            .reverse_voucher(&original.id, date, Some("MU"), None)
            .unwrap();
        assert_eq!(found(&store), []);
        // The reversal is not an incoming payment of the same amount either.
        let refund = payment(&fy, "2026-01-10", "20.00", "Hyvitys").bank_row;
        assert_eq!(store.possible_duplicates(&[refund.unwrap()]).unwrap(), []);
        // Reversing the reversal brings the original back.
        store
            .reverse_voucher(&reversal.id, date, Some("MU"), None)
            .unwrap();
        assert_eq!(found(&store).len(), 1);
    }

    #[test]
    fn a_reversal_with_merged_lines_makes_the_bank_row_new_again() {
        let (mut store, fy) = test_ledger();
        let lines = [("6300", "D", "20"), ("1910", "C", "12"), ("1910", "C", "8")];
        let original = store
            .commit_voucher(statement_draft(&fy, "2026-01-10", &lines))
            .unwrap();
        let rows = [payment(&fy, "2026-01-10", "-20.00", "Kahvi")
            .bank_row
            .unwrap()];
        assert_eq!(store.possible_duplicates(&rows).unwrap().len(), 1);
        let merged = [("6300", "C", "20"), ("1910", "D", "20")];
        let mut reversal = statement_draft(&fy, "2026-01-10", &merged);
        reversal.corrects_voucher_id = Some(original.id);
        store.commit_voucher(reversal).unwrap();
        assert_eq!(store.possible_duplicates(&rows).unwrap(), []);
    }

    #[test]
    fn a_match_is_refused_when_an_older_payroll_voucher_would_be_settled_instead() {
        use kirja_core::PayrollPaymentOutcome::Matched;
        let (mut store, fy) = test_ledger();
        let payroll =
            |date: &str| statement_draft(&fy, date, &[("5000", "D", "100"), ("2921", "C", "100")]);
        store.commit_voucher(payroll("2026-01-15")).unwrap();
        let date = NaiveDate::from_str("2026-02-12").unwrap();
        let first_match = |store: &LedgerStore| {
            let mut out = store
                .payroll_payables()
                .unwrap()
                .match_payments(&[outgoing(date)]);
            let Matched(m) = out.remove(0) else {
                panic!("no match");
            };
            StatementVoucher {
                draft: statement_draft(
                    &fy,
                    "2026-02-12",
                    &[("2921", "D", "100"), ("1910", "C", "100")],
                ),
                invoice: None,
                payroll: Some(m),
                bank_row: None,
            }
        };
        let previewed = first_match(&store);
        // Another program books an older voucher with the same posting
        store.commit_voucher(payroll("2026-01-10")).unwrap();
        let err = store
            .commit_statement_vouchers(vec![previewed], &unasked())
            .unwrap_err();
        assert!(matches!(err, StorageError::PayrollAlreadySettled(_)));
        assert_eq!(store.list_vouchers(&fy, None, None).unwrap().len(), 2);
        let again = first_match(&store);
        store
            .commit_statement_vouchers(vec![again], &unasked())
            .unwrap();
    }

    #[test]
    fn opening_vouchers_of_any_wording_are_not_payroll_credits_but_payments_count() {
        use kirja_core::PayrollPaymentOutcome::{Matched, NoMatch};
        let day = |s: &str| NaiveDate::from_str(s).unwrap();
        // What happens on or after the new year's first day, and whether December's taxes are
        // still open for a payment of 100.00 afterwards.
        type Lines<'a> = Vec<(&'a str, &'a str, &'a str)>;
        let cases: Vec<(&str, Lines, bool, bool)> = vec![
            // Tappio's opening event
            (
                "alkusaldot",
                vec![("1910", "D", "100"), ("2921", "C", "100")],
                false,
                true,
            ),
            // An imported opening voucher with an overpaid liability
            (
                "Tilikauden avaus (Demo)",
                vec![
                    ("1910", "D", "50"),
                    ("2939", "D", "50"),
                    ("2921", "C", "100"),
                ],
                false,
                true,
            ),
            // No assets at all, and the liability overpaid: the debit is not a new payment
            (
                "Tilikauden avaus (Demo)",
                vec![("2921", "D", "100"), ("2250", "C", "100")],
                false,
                true,
            ),
            (
                "Tilikauden avaus (veromaksu)",
                vec![("2921", "D", "100"), ("1910", "C", "100")],
                false,
                false,
            ),
            // A payment described like an opening
            (
                "Alkusaldon maksu",
                vec![("2921", "D", "100"), ("1910", "C", "100")],
                false,
                false,
            ),
            // A partial correction of the opening voucher still reduces the liability
            (
                "Oikaisu",
                vec![("2921", "D", "25"), ("2250", "C", "25")],
                true,
                false,
            ),
        ];
        for (description, lines, corrects_opening, still_open) in cases {
            let (mut store, old_fy) = test_ledger();
            let draft = |fy: &str, date: &str, text: &str, lines: &Lines| VoucherDraft {
                fiscal_year_id: fy.into(),
                series_code: "MU".into(),
                entry_date: day(date),
                description: text.into(),
                reference: None,
                corrects_voucher_id: None,
                lines: lines
                    .iter()
                    .map(|(code, side, amount)| match *side {
                        "D" => VoucherLineDraft::debit(*code, dec(amount)),
                        _ => VoucherLineDraft::credit(*code, dec(amount)),
                    })
                    .collect(),
            };
            let payroll = vec![("5000", "D", "100"), ("2921", "C", "100")];
            store
                .commit_voucher(draft(&old_fy, "2026-12-15", "Palkat", &payroll))
                .unwrap();
            let opened = store
                .open_new_fiscal_year(OpenNewFiscalYearParams {
                    name: "2027".into(),
                    start_date: day("2027-01-01"),
                    end_date: day("2027-12-31"),
                    carry_forward_from_fy_id: corrects_opening.then_some(old_fy),
                    retained_earnings_account: RetainedEarningsAccount::Automatic,
                })
                .unwrap();
            let mut d = draft(&opened.fiscal_year.id, "2027-01-01", description, &lines);
            d.corrects_voucher_id = opened.opening_voucher.map(|v| v.id);
            let last = store.commit_voucher(d).unwrap();

            if description == "Alkusaldon maksu" {
                // Reversed on the same first day: the liability is open again.
                let mut reversed = store.payroll_payables().unwrap();
                let pay = [outgoing(day("2027-01-12"))];
                assert_eq!(reversed.match_payments(&pay), [NoMatch]);
                store
                    .reverse_voucher(&last.id, day("2027-01-01"), Some("MU"), None)
                    .unwrap();
                let mut open = store.payroll_payables().unwrap();
                assert!(matches!(open.match_payments(&pay)[0], Matched(_)));
                continue;
            }
            let out = store
                .payroll_payables()
                .unwrap()
                .match_payments(&[outgoing(day("2027-01-12"))]);
            match &out[0] {
                Matched(_) => assert!(still_open, "{description}"),
                other => assert!(!still_open && *other == NoMatch, "{description}: {other:?}"),
            }
        }
    }

    #[test]
    fn new_ledgers_default_to_single_mu_series() {
        let store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Uusi Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Tilikausi 2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        })
        .unwrap();
        assert_eq!(store.single_series_code().unwrap().as_deref(), Some("MU"));
        assert_eq!(
            store.organization().unwrap().single_series_code.as_deref(),
            Some("MU")
        );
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
        assert_eq!(report.triggers_verified, trigger_count(&store));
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
                fiscal_year_id: fy_id.clone(),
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
        // The user knows the year by its name.
        let name = store.get_fiscal_year(&fy_id).unwrap().name;
        assert_eq!(
            post_err.to_string(),
            format!("Tilikausi '{name}' on lukittu, joten sille ei voi kirjata.")
        );
    }

    #[test]
    fn connections_treat_ledger_schema_as_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("hardened.kirja");
        let params = InitLedgerParams {
            org_name: "Hardening Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        };
        let created = LedgerStore::create(&db_path, params).unwrap();
        let reopened = LedgerStore::open(&db_path).unwrap();
        let read_only = LedgerStore::open_read_only(&db_path).unwrap();

        for store in [&created, &reopened, &read_only] {
            let conn = store.connection();
            let trusted: i64 = conn
                .query_row("PRAGMA trusted_schema", [], |r| r.get(0))
                .unwrap();
            assert_eq!(trusted, 0, "schema stored in the file must not be trusted");
            let cell_check: i64 = conn
                .query_row("PRAGMA cell_size_check", [], |r| r.get(0))
                .unwrap();
            assert_eq!(cell_check, 1);
            // SQLITE_DBCONFIG_DEFENSIVE: writable_schema is silently refused.
            let _ = conn.pragma_update(None, "writable_schema", "ON");
            let tamper = conn.execute(
                "UPDATE sqlite_master SET sql = sql WHERE name = 'organization'",
                [],
            );
            assert!(tamper.is_err(), "direct sqlite_master writes must fail");
        }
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
                    series_code: "MU".into(), // new ledgers use a single MU series by default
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
                retained_earnings_account: RetainedEarningsAccount::Automatic,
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

    #[test]
    fn previous_result_is_never_booked_to_share_capital_by_default() {
        let (mut store, fy_id) = test_ledger();
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 4, 14).unwrap(),
                description: "Myynti".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("1000.00")),
                    VoucherLineDraft::credit("3000", dec("1000.00")),
                ],
            })
            .unwrap();
        let set_active = |store: &LedgerStore, code: &str, active: bool| {
            let mut acc = store
                .list_accounts()
                .unwrap()
                .into_iter()
                .find(|a| a.code == code)
                .unwrap();
            acc.is_active = active;
            store.upsert_account(&acc).unwrap();
        };
        let default = |store: &LedgerStore| {
            find_retained_earnings_account(&store.list_accounts().unwrap()).map(|a| a.code.clone())
        };

        assert_eq!(default(&store).as_deref(), Some("2280"));
        // 2250 is the SVOP fund in this chart, so it is skipped.
        // 2370 is the current year's result, so it is too.
        set_active(&store, "2280", false);
        assert_eq!(default(&store), None);

        let params = |account: Option<&str>| OpenNewFiscalYearParams {
            name: "Tilikausi 2027".into(),
            start_date: NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2027, 12, 31).unwrap(),
            carry_forward_from_fy_id: Some(fy_id.clone()),
            retained_earnings_account: match account {
                Some(code) => RetainedEarningsAccount::Chosen {
                    code: code.into(),
                    seen_name: None,
                },
                None => RetainedEarningsAccount::Automatic,
            },
        };
        let err = store.open_new_fiscal_year(params(None)).unwrap_err();
        assert!(matches!(err, StorageError::NoRetainedEarningsAccount));
        assert_eq!(store.list_fiscal_years().unwrap().len(), 1);

        // A known code is not enough: the name must say what the account is for.
        let mut capital = store.get_account("2280").unwrap().unwrap();
        capital.is_active = true;
        let original_name = std::mem::replace(&mut capital.name, "Aktiekapital".into());
        store.upsert_account(&capital).unwrap();
        assert_eq!(default(&store), None);
        // An account that was renamed after the user saw it is refused.
        let err = store
            .open_new_fiscal_year(OpenNewFiscalYearParams {
                retained_earnings_account: RetainedEarningsAccount::Chosen {
                    code: "2280".into(),
                    seen_name: Some(original_name),
                },
                ..params(None)
            })
            .unwrap_err();
        assert!(matches!(err, StorageError::RetainedEarningsRenamed(_)));
        assert_eq!(store.list_fiscal_years().unwrap().len(), 1);

        // Any equity account the user names is accepted.
        let opened = store.open_new_fiscal_year(params(Some("2001"))).unwrap();
        assert_eq!(opened.retained_earnings_account.unwrap().code, "2001");
    }

    #[test]
    fn every_template_carries_the_result_to_earlier_years_earnings() {
        for (template, code) in [
            (TemplateKind::Liikekirjuri, "2280"),
            (TemplateKind::AsuntoOy, "2280"),
            (TemplateKind::Vuokraustoiminta, "2280"),
            (TemplateKind::Yhdistys, "2010"),
        ] {
            let store = LedgerStore::create_in_memory(InitLedgerParams {
                org_name: "Esimerkki".into(),
                business_id: None,
                domicile: None,
                template,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            })
            .unwrap();
            let accounts = store.list_accounts().unwrap();
            assert_eq!(
                find_retained_earnings_account(&accounts).unwrap().code,
                code
            );
        }
    }

    #[test]
    fn headings_are_listed_before_their_group() {
        for template in [
            TemplateKind::Liikekirjuri,
            TemplateKind::Yhdistys,
            TemplateKind::AsuntoOy,
            TemplateKind::Vuokraustoiminta,
        ] {
            let store = LedgerStore::create_in_memory(InitLedgerParams {
                org_name: "Esimerkki".into(),
                business_id: None,
                domicile: None,
                template,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            })
            .unwrap();
            let mut heading = store.get_account("3000H").unwrap().unwrap();
            heading.name = "MYYNTI".into();
            store.update_account(&heading).unwrap();

            let accounts = store.list_accounts().unwrap();
            let position = |code: &str| accounts.iter().position(|a| a.code == code).unwrap();
            for (i, account) in accounts.iter().enumerate() {
                if let Some(parent) = &account.parent_code {
                    assert!(position(parent) < i, "{template:?}: {}", account.code);
                }
            }
            assert_eq!(accounts[position("3000H")], heading);
            // Ordinary accounts are still in the order of their codes.
            assert!(accounts
                .iter()
                .filter(|a| !a.is_heading)
                .is_sorted_by_key(|a| &a.code));
        }
    }

    #[test]
    fn a_heading_with_accounts_under_it_stays_a_heading() {
        let (store, _) = test_ledger();
        let mut heading = store.get_account("3000H").unwrap().unwrap();
        heading.is_heading = false;
        assert!(matches!(
            store.update_account(&heading),
            Err(StorageError::Domain(kirja_core::DomainError::HeadingWithAccounts(code))) if code == "3000H"
        ));
        assert!(store.get_account("3000H").unwrap().unwrap().is_heading);

        // Once the accounts are moved it can become an account.
        for mut account in store.list_accounts().unwrap() {
            if account.parent_code.as_deref() == Some("3000H") {
                account.parent_code = None;
                store.update_account(&account).unwrap();
            }
        }
        assert!(!store.update_account(&heading).unwrap().is_heading);
        // An ordinary account with accounts under it, as from Tappio, can still be edited.
        let mut child = store.get_account("3010").unwrap().unwrap();
        child.parent_code = Some("3000H".into());
        store.update_account(&child).unwrap();
        heading.name = "Myynti".into();
        store.update_account(&heading).unwrap();
    }

    #[test]
    fn headings_are_listed_by_their_group_and_not_by_their_code() {
        let (store, _) = test_ledger();
        let add = |code: &str, parent: Option<&str>, is_heading: bool| {
            let mut account = store.get_account("3000").unwrap().unwrap();
            account.code = code.into();
            account.parent_code = parent.map(Into::into);
            account.is_heading = is_heading;
            account.default_vat_code = None;
            store.create_account(&account).unwrap();
        };
        // As in a Tappio import: nested headings, and an account under an account.
        add("TLK-H001", None, true);
        add("TLK-H002", Some("TLK-H001"), true);
        add("0110", Some("TLK-H002"), false);
        add("0105", Some("0110"), false);
        add("TLK-H003", Some("TLK-H001"), true);
        add("0120", Some("TLK-H003"), false);
        // A heading under a heading, both with the number of the same group.
        add("0200G", None, true);
        add("0200H", Some("0200G"), true);
        add("0200", Some("0200H"), false);
        // Without accounts.
        add("0300H", None, true);
        add("0300", None, false);

        let list = |n: usize| {
            let accounts = store.list_accounts().unwrap();
            accounts
                .into_iter()
                .take(n)
                .map(|a| a.code)
                .collect::<Vec<_>>()
        };
        let expected = [
            "TLK-H001", "TLK-H002", "0105", "0110", "TLK-H003", "0120", "0200G", "0200H", "0200",
            "0300H", "0300",
        ];
        assert_eq!(list(expected.len()), expected);

        // A code that is only the letter is not a number without it.
        add("H", None, true);
        assert_eq!(list(expected.len()), expected);

        // A loop of parents in a corrupted file does not hang.
        store
            .connection()
            .execute(
                "UPDATE accounts SET parent_code = 'TLK-H002' WHERE code = 'TLK-H001'",
                [],
            )
            .unwrap();
        assert!(list(usize::MAX).len() > expected.len());
    }

    #[test]
    fn reversed_fiscal_year_dates_are_refused_and_reported() {
        let (mut store, _) = test_ledger();
        // Both dates are inside the existing year.
        let mut import = tappio_import(2026, "TLK-1");
        std::mem::swap(&mut import.start_date, &mut import.end_date);
        let err = store
            .import_tappio_year(import, RepeatedTappioImport::Refuse)
            .unwrap_err();
        assert!(matches!(
            err,
            StorageError::Domain(kirja_core::DomainError::InvalidDateRange { .. })
        ));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let params = |start, end| InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: start,
            fiscal_year_end: end,
        };
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        // A ledger that cannot be created leaves no file, and an existing file is never touched.
        assert!(LedgerStore::create(&path, params(end, start)).is_err());
        assert!(LedgerStore::create_provisional(&path, params(end, start)).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(!path.exists());
        drop(LedgerStore::create(&path, params(start, end)).unwrap());
        assert!(matches!(
            LedgerStore::create_provisional(&path, params(start, end)),
            Err(StorageError::AlreadyExists(_))
        ));
        assert!(path.exists());

        // The table refuses such a year, but a file from someone else can have it anyway.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "PRAGMA ignore_check_constraints = ON;
                 INSERT INTO fiscal_years (id, name, start_date, end_date, status)
                 VALUES ('x', 'Väärä', '2028-12-31', '2028-01-01', 'open');",
            )
            .unwrap();
        let report = LedgerStore::open(&path)
            .unwrap()
            .verify_integrity()
            .unwrap();
        assert!(!report.ok);
        assert!(report.issues.iter().any(|i| i.check == "fiscal_year_dates"));
    }

    /// The files in a directory, without the `._` files that macOS adds on drives such as exFAT.
    fn files_in(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| !entry.file_name().to_string_lossy().starts_with("._"))
            .map(|entry| entry.path())
            .collect()
    }

    /// A name reserved by a running process is taken. After a crash it is not.
    #[test]
    #[cfg(not(windows))]
    fn only_an_abandoned_name_reservation_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("uusi.kirja");
        let params = || InitLedgerParams {
            org_name: "Uusi Oy".into(),
            domicile: None,
            business_id: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        };
        std::fs::write(&path, crate::store::NAME_RESERVATION).unwrap();
        let reservation = std::fs::File::open(&path).unwrap();
        reservation.lock().unwrap();
        assert!(matches!(
            LedgerStore::create(&path, params()),
            Err(StorageError::AlreadyExists(_))
        ));
        assert!(LedgerStore::open(&path).is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            crate::store::NAME_RESERVATION
        );

        drop(reservation);
        LedgerStore::create(&path, params()).unwrap();
        assert!(LedgerStore::open(&path).is_ok());

        // A longer file that starts with the same text is someone else's.
        let other = dir.path().join("muu.kirja");
        let longer = [crate::store::NAME_RESERVATION, b"x"].concat();
        std::fs::write(&other, &longer).unwrap();
        assert!(LedgerStore::create(&other, params()).is_err());
        assert_eq!(std::fs::read(&other).unwrap(), longer);
        std::fs::remove_file(&other).unwrap();

        // What a failed rename leaves behind does not block the next attempt.
        std::fs::remove_file(&path).unwrap();
        let (provisional, store) = LedgerStore::create_provisional(&path, params()).unwrap();
        drop(store);
        for file in files_in(dir.path()) {
            std::fs::remove_file(file).unwrap();
        }
        provisional.rename_to_target().unwrap_err();
        drop(provisional);
        LedgerStore::create(&path, params()).unwrap();
        assert_eq!(files_in(dir.path()).len(), 1);
    }

    /// Creating a ledger never returns another ledger that has taken its place.
    #[test]
    fn a_substituted_new_ledger_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let create = |name: &str| {
            let path = dir.path().join(name);
            let store = LedgerStore::create(
                &path,
                InitLedgerParams {
                    org_name: "Uusi Oy".into(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Liikekirjuri,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap();
            // So that switching to a write-ahead log would change the file.
            let id = crate::store::first_fiscal_year_id(store.connection()).unwrap();
            let mode: String = store
                .connection()
                .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "delete");
            (path, id)
        };
        let (path, id) = create("a.kirja");
        let (_, other_id) = create("b.kirja");
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            LedgerStore::open_created(&path, &other_id),
            Err(StorageError::LedgerNotCreated(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(LedgerStore::open_created(&path, &id).is_ok());
    }

    /// A new ledger from a Tappio import is not in WAL mode yet.
    #[test]
    fn programs_that_open_a_new_ledger_at_once_wait_for_each_other() {
        let dir = tempfile::tempdir().unwrap();
        for round in 0..10 {
            let path = dir.path().join(format!("{round}.kirja"));
            let (provisional, store) = LedgerStore::create_provisional(
                &path,
                InitLedgerParams {
                    org_name: "Uusi Oy".into(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Liikekirjuri,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap();
            provisional.publish(store).unwrap();
            let start = std::sync::Barrier::new(6);
            std::thread::scope(|scope| {
                for _ in 0..6 {
                    scope.spawn(|| {
                        start.wait();
                        LedgerStore::open(&path).unwrap();
                    });
                }
            });
        }
    }

    /// When several processes create the same ledger, one succeeds and the others change nothing.
    #[test]
    fn concurrent_creators_never_replace_each_other() {
        let dir = tempfile::tempdir().unwrap();
        for round in 0..5 {
            let path = dir.path().join(format!("{round}.kirja"));
            let start = std::sync::Barrier::new(6);
            let winners: Vec<String> = std::thread::scope(|scope| {
                let creators: Vec<_> = (0..6)
                    .map(|i| {
                        let (path, start) = (&path, &start);
                        scope.spawn(move || {
                            let name = format!("Yritys {i}");
                            let params = InitLedgerParams {
                                org_name: name.clone(),
                                domicile: None,
                                business_id: None,
                                template: TemplateKind::Liikekirjuri,
                                fiscal_year_name: "2026".into(),
                                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                            };
                            // The ways used on drives without hard links are tried as well.
                            let (provisional, store) =
                                LedgerStore::create_provisional(path, params).unwrap();
                            start.wait();
                            let published = if i % 3 == 0 {
                                provisional.publish(store).is_ok()
                            } else {
                                store
                                    .connection()
                                    .pragma_update(None, "journal_mode", "DELETE")
                                    .unwrap();
                                drop(store);
                                #[cfg(not(windows))]
                                if i % 3 == 1 {
                                    return provisional.rename_to_target().is_ok().then_some(name);
                                }
                                provisional.move_to_target().is_ok()
                            };
                            published.then_some(name)
                        })
                    })
                    .collect();
                creators
                    .into_iter()
                    .filter_map(|c| c.join().unwrap())
                    .collect()
            });
            assert_eq!(winners.len(), 1);
            let store = LedgerStore::open(&path).unwrap();
            assert_eq!(store.organization().unwrap().name, winners[0]);
        }
    }

    #[test]
    fn provisional_ledger_appears_only_when_published() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let create = || {
            LedgerStore::create_provisional(
                &path,
                InitLedgerParams {
                    org_name: "Esimerkki Oy".into(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Liikekirjuri,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap()
        };
        let files = || files_in(dir.path()).len();
        let (provisional, store) = create();
        assert!(!path.exists());
        drop(store);
        drop(provisional);
        assert_eq!(files(), 0);

        // The way it is done where there are no hard links.
        let (provisional, store) = create();
        drop(store);
        provisional.move_to_target().unwrap();
        assert!(
            LedgerStore::open(&path)
                .unwrap()
                .verify_integrity()
                .unwrap()
                .ok
        );
        assert_eq!(
            provisional.move_to_target().unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert!(path.exists());
        drop(provisional);
        assert_eq!(files(), 1);
        std::fs::remove_file(&path).unwrap();
        // Someone else's file is never replaced, even an empty one.
        let (provisional, store) = create();
        std::fs::write(&path, b"").unwrap();
        assert!(matches!(
            provisional.publish(store),
            Err(StorageError::AlreadyExists(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"");
        std::fs::remove_file(&path).unwrap();

        let (provisional, mut store) = create();
        let (late, late_store) = create();
        store
            .import_tappio_year(tappio_import(2026, "TLK-1"), RepeatedTappioImport::Refuse)
            .unwrap();
        provisional.publish(store).unwrap();
        // Someone else's ledger is never replaced.
        assert!(matches!(
            late.publish(late_store),
            Err(StorageError::AlreadyExists(_))
        ));
        assert_eq!(files(), 1);
        let store = LedgerStore::open(&path).unwrap();
        assert!(store.verify_integrity().unwrap().ok);
        let fy = store.list_fiscal_years().unwrap().remove(0);
        assert_eq!(store.list_vouchers(&fy.id, None, None).unwrap().len(), 1);
    }

    #[test]
    fn overlapping_fiscal_years_are_refused_and_reported() {
        let (mut store, _) = test_ledger();
        let existing = store.list_fiscal_years().unwrap().remove(0);
        let (start, end) = (existing.start_date, existing.end_date);
        let day = chrono::Duration::days(1);

        for (s, e) in [
            (start, end),
            (start + day, end - day),
            (start - day, end + day),
            (end, end + day * 30),
            (start - day * 30, start),
        ] {
            let err = store.create_fiscal_year("Uusi", s, e).unwrap_err();
            assert!(
                matches!(&err, StorageError::OverlappingFiscalYear { existing_name, .. }
                    if *existing_name == existing.name),
                "{s}..={e}: {err}"
            );
            let err = store
                .open_new_fiscal_year(OpenNewFiscalYearParams {
                    name: "Uusi".into(),
                    start_date: s,
                    end_date: e,
                    carry_forward_from_fy_id: Some(existing.id.clone()),
                    retained_earnings_account: RetainedEarningsAccount::Automatic,
                })
                .unwrap_err();
            assert!(matches!(err, StorageError::OverlappingFiscalYear { .. }));
        }
        assert_eq!(store.list_fiscal_years().unwrap().len(), 1);

        // Years that only touch are fine, on both sides.
        store
            .create_fiscal_year("Seuraava", end + day, end + day * 365)
            .unwrap();
        store
            .create_fiscal_year("Edellinen", start - day * 365, start - day)
            .unwrap();
        assert!(store.verify_integrity().unwrap().ok);

        // Older versions accepted overlapping years.
        store
            .connection()
            .execute(
                "INSERT INTO fiscal_years (id, name, start_date, end_date, status, locked_at)
                 VALUES ('fy-old', 'Vanha', ?1, ?1, 'open', NULL)",
                [(start + day).to_string()],
            )
            .unwrap();
        let report = store.verify_integrity().unwrap();
        assert_eq!(report.issues.len(), 1, "{:?}", report.issues);
        assert_eq!(report.issues[0].check, "fiscal_year_overlap");
        assert!(report.issues[0].message.contains("Vanha"));
        assert!(report.issues[0].message.contains(&existing.name));
    }

    #[test]
    fn new_fiscal_years_are_at_most_18_months() {
        let date = |s: &str| s.parse::<NaiveDate>().unwrap();
        let too_long = |err: StorageError| {
            assert!(
                matches!(
                    err,
                    StorageError::Domain(kirja_core::DomainError::FiscalYearTooLong { .. })
                ),
                "{err}"
            )
        };
        let init = |end: &str| InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Ensimmäinen".into(),
            fiscal_year_start: date("2026-07-01"),
            fiscal_year_end: date(end),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        too_long(
            LedgerStore::create(&path, init("2028-01-01"))
                .err()
                .unwrap(),
        );
        too_long(
            LedgerStore::create_in_memory(init("2028-01-01"))
                .err()
                .unwrap(),
        );
        assert_eq!(files_in(dir.path()).len(), 0);
        let mut store = LedgerStore::create(&path, init("2027-12-31")).unwrap();

        let open = |end: &str| OpenNewFiscalYearParams {
            name: "Toinen".into(),
            start_date: date("2028-01-01"),
            end_date: date(end),
            carry_forward_from_fy_id: None,
            retained_earnings_account: RetainedEarningsAccount::Automatic,
        };
        too_long(store.open_new_fiscal_year(open("2029-07-01")).unwrap_err());
        too_long(
            store
                .create_fiscal_year("Toinen", date("2028-01-01"), date("2029-07-01"))
                .unwrap_err(),
        );
        assert_eq!(store.list_fiscal_years().unwrap().len(), 1);
        store.open_new_fiscal_year(open("2029-06-30")).unwrap();
        store
            .create_fiscal_year("Kolmas", date("2029-07-01"), date("2030-12-31"))
            .unwrap();
    }

    #[test]
    fn existing_and_imported_long_fiscal_years_still_work() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        // Old books, 24 months, imported into a new ledger.
        let mut import = tappio_import(2024, "TLK-1");
        import.end_date = NaiveDate::from_ymd_opt(2025, 12, 31).unwrap();
        let (provisional, mut store) = LedgerStore::create_provisional(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: import.name.clone(),
                fiscal_year_start: import.start_date,
                fiscal_year_end: import.end_date,
            },
        )
        .unwrap();
        let mut older = tappio_import(2022, "TLK-1");
        older.end_date = NaiveDate::from_ymd_opt(2023, 12, 31).unwrap();
        // The second one adds its year to the ledger.
        for import in [import, older] {
            assert!(matches!(
                store
                    .import_tappio_year(import, RepeatedTappioImport::Refuse)
                    .unwrap(),
                TappioImportOutcome::Imported { .. }
            ));
        }
        provisional.publish(store).unwrap();

        let mut store = LedgerStore::open(&path).unwrap();
        let years = store.list_fiscal_years().unwrap();
        assert_eq!(years.len(), 2);
        let last = years[1].clone();
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: last.id.clone(),
                series_code: "MU".into(),
                entry_date: last.end_date,
                description: "Laina".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("100.00")),
                    VoucherLineDraft::credit("2001", dec("100.00")),
                ],
            })
            .unwrap();
        store
            .open_new_fiscal_year(OpenNewFiscalYearParams {
                name: "2026".into(),
                start_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                end_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                carry_forward_from_fy_id: Some(last.id.clone()),
                retained_earnings_account: RetainedEarningsAccount::Automatic,
            })
            .unwrap();
        store.lock_fiscal_year(&last.id).unwrap();
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);
        drop(store);
        LedgerStore::open_read_only(&path).unwrap();
    }

    #[test]
    fn fiscal_years_sort_by_date_and_not_as_text() {
        let (store, _) = test_ledger();
        for year in [-1, -2, 10_000] {
            // Older versions and imports of old books can leave gaps.
            store
                .insert_fiscal_year(
                    &year.to_string(),
                    NaiveDate::from_ymd_opt(year, 1, 1).unwrap(),
                    NaiveDate::from_ymd_opt(year, 12, 31).unwrap(),
                )
                .unwrap();
        }
        let years = store.list_fiscal_years().unwrap();
        let names: Vec<&str> = years.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["-2", "-1", "Tilikausi 2026", "10000"]);
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);
    }

    #[test]
    fn failed_year_opening_or_import_leaves_no_fiscal_year_behind() {
        let (mut store, fy_id) = test_ledger();
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 3, 3).unwrap(),
                description: "Osakepääoma".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("2500.00")),
                    VoucherLineDraft::credit("2001", dec("2500.00")),
                ],
            })
            .unwrap();
        let start = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2027, 12, 31).unwrap();
        let bank = store.get_account("1910").unwrap().unwrap();

        // The opening voucher cannot use an inactive account.
        let params = || OpenNewFiscalYearParams {
            name: "Tilikausi 2027".into(),
            start_date: start,
            end_date: end,
            carry_forward_from_fy_id: Some(fy_id.clone()),
            retained_earnings_account: RetainedEarningsAccount::Automatic,
        };
        let mut inactive = bank.clone();
        inactive.is_active = false;
        store.upsert_account(&inactive).unwrap();
        store.open_new_fiscal_year(params()).unwrap_err();
        assert_eq!(store.list_fiscal_years().unwrap().len(), 1);
        store.upsert_account(&bank).unwrap();

        // An account with postings cannot change its type. The new one before it is undone too.
        let mut new_account = bank.clone();
        new_account.code = "1999".into();
        let mut reclassified = bank.clone();
        reclassified.account_type = kirja_core::AccountType::Equity;
        let import = tappio_import(2027, "TLK-1");
        store
            .import_tappio_year(
                TappioYearImport {
                    accounts: vec![new_account.clone(), reclassified],
                    ..import.clone()
                },
                RepeatedTappioImport::Refuse,
            )
            .unwrap_err();
        // The last step fails: a draft without a description.
        let mut bad_draft = import.drafts[0].clone();
        bad_draft.description = " ".into();
        store
            .import_tappio_year(
                TappioYearImport {
                    accounts: vec![new_account],
                    drafts: vec![bad_draft],
                    ..import.clone()
                },
                RepeatedTappioImport::Refuse,
            )
            .unwrap_err();
        assert_eq!(store.list_fiscal_years().unwrap().len(), 1);
        assert!(store.get_account("1999").unwrap().is_none());
        assert_eq!(store.list_vouchers(&fy_id, None, None).unwrap().len(), 1);

        // The same dates work once the problem is fixed, and the import reuses the year.
        let opened = store.open_new_fiscal_year(params()).unwrap();
        assert!(opened.opening_voucher.is_some());
        match store
            .import_tappio_year(import, RepeatedTappioImport::Refuse)
            .unwrap()
        {
            TappioImportOutcome::Imported { fiscal_year, .. } => {
                assert_eq!(fiscal_year.id, opened.fiscal_year.id)
            }
            other => panic!("{other:?}"),
        }
    }

    /// One voucher and one draft for the calendar year.
    fn tappio_import(year: i32, reference: &str) -> TappioYearImport {
        let date = NaiveDate::from_ymd_opt(year, 3, 3).unwrap();
        let lines = vec![
            VoucherLineDraft::debit("1910", dec("10.00")),
            VoucherLineDraft::credit("3000", dec("10.00")),
        ];
        TappioYearImport {
            name: format!("Tappio {year}"),
            start_date: NaiveDate::from_ymd_opt(year, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(year, 12, 31).unwrap(),
            accounts: vec![],
            vouchers: vec![VoucherDraft {
                fiscal_year_id: String::new(),
                series_code: "MU".into(),
                entry_date: date,
                description: "Muokattu kuvaus".into(),
                reference: Some(reference.into()),
                corrects_voucher_id: None,
                lines: lines.clone(),
            }],
            drafts: vec![kirja_core::StagedVoucherInput {
                fiscal_year_id: String::new(),
                series_code: "MU".into(),
                entry_date: date,
                description: "Tarkistettava".into(),
                reference: Some("TLK-2".into()),
                corrects_voucher_id: None,
                source: Some("tappio-tlk".into()),
                notes: None,
                lines,
            }],
        }
    }

    #[test]
    fn repeated_tappio_import_is_recognised_after_edits() {
        let (mut store, fy_id) = test_ledger();
        let refused = |store: &mut LedgerStore, repeated| match store
            .import_tappio_year(tappio_import(2026, "TLK-1"), repeated)
            .unwrap()
        {
            TappioImportOutcome::Refused(earlier) => {
                earlier.map_or((0, String::new()), |e| (e.count, e.ledger_state))
            }
            other => panic!("{other:?}"),
        };
        let approve = |state: &str| RepeatedTappioImport::AllowAfter {
            ledger_state: state.into(),
        };
        assert_eq!(refused(&mut store, approve("")).0, 0);

        // An opening voucher with an edited description.
        let mut opening = tappio_import(2026, "TLK-AVAUS");
        opening.drafts.clear();
        store
            .import_tappio_year(opening, RepeatedTappioImport::Refuse)
            .unwrap();
        let (count, _) = refused(&mut store, RepeatedTappioImport::Refuse);
        assert_eq!(count, 1);

        // An approval covers only the ledger as the user was shown it.
        let (_, shown) = refused(&mut store, RepeatedTappioImport::Refuse);
        let mut unrelated = tappio_import(2026, "").drafts.remove(0);
        unrelated.fiscal_year_id = fy_id;
        unrelated.source = None;
        let draft = store.create_staged_voucher(unrelated).unwrap();
        let (count, now) = refused(&mut store, approve(&shown));
        assert_eq!(count, 1);
        assert_ne!(now, shown);
        // Nor does it cover receipts attached or removed since.
        let shown = now;
        let receipt = store
            .attach_staged_receipt(
                &draft.id,
                "kuitti.pdf",
                kirja_core::ReceiptMimeType::Pdf,
                b"%PDF-1.4 kuitti",
            )
            .unwrap();
        let (_, with_receipt) = refused(&mut store, approve(&shown));
        assert_ne!(with_receipt, shown);
        store.delete_staged_receipt(&receipt.id).unwrap();
        let (_, now) = refused(&mut store, approve(&with_receipt));
        assert_ne!(now, with_receipt);
        // Nor a ledger that now belongs to another organization.
        let shown = now;
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                name: Some("Toinen Oy".into()),
                ..Default::default()
            })
            .unwrap();
        let (_, now) = refused(&mut store, approve(&shown));
        assert_ne!(now, shown);
        assert!(matches!(
            store
                .import_tappio_year(tappio_import(2026, "TLK-1"), approve(&now))
                .unwrap(),
            TappioImportOutcome::Imported { .. }
        ));
    }

    #[test]
    fn opening_voucher_of_an_old_import_is_recognised_by_its_lines() {
        let (mut store, fy_id) = test_ledger();
        let mut import = tappio_import(2026, "TLK-AVAUS");
        import.drafts.clear();
        // As older versions stored it: no reference, and a description and date the user edited.
        let mut old = import.vouchers[0].clone();
        old.entry_date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        old.fiscal_year_id = fy_id;
        old.reference = None;
        old.lines.reverse();
        store.commit_voucher(old).unwrap();
        // Spaces that the import would trim do not hide the repeat.
        import.vouchers[0].reference = Some(" TLK-AVAUS ".into());
        import.vouchers[0].lines[0].account_code = " 1910".into();

        let outcome = store
            .import_tappio_year(import.clone(), RepeatedTappioImport::Refuse)
            .unwrap();
        assert!(
            matches!(&outcome, TappioImportOutcome::Refused(Some(e)) if e.count == 1),
            "{outcome:?}"
        );
        // Other balances on another day are not a repeat.
        import.vouchers[0].lines[0].account_code = "1910".into();
        for line in &mut import.vouchers[0].lines {
            line.amount = dec("11.00");
        }
        let outcome = store
            .import_tappio_year(import, RepeatedTappioImport::Refuse)
            .unwrap();
        assert!(matches!(outcome, TappioImportOutcome::Imported { .. }));
    }

    #[test]
    fn opening_voucher_of_an_old_import_is_recognised_by_its_day() {
        let mut import = tappio_import(2026, "TLK-AVAUS");
        import.drafts.clear();
        // As older versions stored it, with a description and lines the user edited.
        let mut old = import.vouchers[0].clone();
        old.entry_date = import.start_date;
        old.reference = None;
        for line in &mut old.lines {
            line.amount = dec("12.00");
        }
        let import_after = |voucher: &VoucherDraft, import: &TappioYearImport| {
            let (mut store, fy_id) = test_ledger();
            let mut voucher = voucher.clone();
            voucher.fiscal_year_id = fy_id;
            store.commit_voucher(voucher).unwrap();
            store
                .import_tappio_year(import.clone(), RepeatedTappioImport::Refuse)
                .unwrap()
        };
        let outcome = import_after(&old, &import);
        assert!(
            matches!(&outcome, TappioImportOutcome::Refused(Some(e)) if e.count == 1),
            "{outcome:?}"
        );

        // A voucher with a reference of its own is not an old opening.
        let mut other = old.clone();
        other.reference = Some("LASKU-1".into());
        let outcome = import_after(&other, &import);
        assert!(matches!(outcome, TappioImportOutcome::Imported { .. }));
        // Nor is a voucher without lines.
        let mut memo = old.clone();
        memo.lines.clear();
        let outcome = import_after(&memo, &import);
        assert!(matches!(outcome, TappioImportOutcome::Imported { .. }));
        // Nor is a correction.
        let (mut store, fy_id) = test_ledger();
        let mut corrected = other.clone();
        corrected.fiscal_year_id = fy_id.clone();
        let corrected = store.commit_voucher(corrected).unwrap();
        let mut correction = old.clone();
        correction.fiscal_year_id = fy_id;
        correction.corrects_voucher_id = Some(corrected.id);
        store.commit_voucher(correction).unwrap();
        let outcome = store
            .import_tappio_year(import.clone(), RepeatedTappioImport::Refuse)
            .unwrap();
        assert!(matches!(outcome, TappioImportOutcome::Imported { .. }));
        // Without opening balances in the file, there is nothing to book twice.
        import.vouchers[0].reference = Some("TLK-1".into());
        let outcome = import_after(&old, &import);
        assert!(matches!(outcome, TappioImportOutcome::Imported { .. }));
    }

    #[test]
    fn tappio_draft_source_cannot_be_forged_or_removed() {
        let (mut store, fy_id) = test_ledger();
        let mut input = tappio_import(2026, "").drafts.remove(0);
        input.fiscal_year_id = fy_id;
        input.reference = None;
        input.source = Some(" tappio-tlk ".into());
        let reserved = |r| matches!(r, Err(StorageError::ReservedDraftSource(_)));
        assert!(reserved(store.create_staged_voucher(input.clone())));
        let mut manual = input.clone();
        manual.source = Some("mcp".into());
        let id = store.create_staged_voucher(manual.clone()).unwrap().id;
        assert!(reserved(store.update_staged_voucher(&id, input)));

        // Only drafts are left of this import, and its draft loses its reference in an edit.
        let mut import = tappio_import(2026, "");
        import.vouchers.clear();
        let TappioImportOutcome::Imported { drafts, .. } = store
            .import_tappio_year(import, RepeatedTappioImport::Refuse)
            .unwrap()
        else {
            panic!("refused");
        };
        let id = &drafts[0].id;
        // It cannot be moved out of the year either.
        let other_year = store
            .create_fiscal_year(
                "2027",
                NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
                NaiveDate::from_ymd_opt(2027, 12, 31).unwrap(),
            )
            .unwrap();
        let mut moved = manual.clone();
        moved.fiscal_year_id = other_year.id;
        assert!(matches!(
            store.update_staged_voucher(id, moved),
            Err(StorageError::ImportedDraftYear(_))
        ));
        let edited = store.update_staged_voucher(id, manual).unwrap();
        assert_eq!(edited.source.as_deref(), Some("tappio-tlk"));
        assert_eq!(edited.reference, None);
        // It counts before and after it is booked.
        for booked in [false, true] {
            if booked {
                store.commit_staged_voucher(id).unwrap();
            }
            let outcome = store
                .import_tappio_year(tappio_import(2026, "TLK-1"), RepeatedTappioImport::Refuse)
                .unwrap();
            assert!(
                matches!(&outcome, TappioImportOutcome::Refused(Some(e)) if e.count == 1),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn simultaneous_tappio_imports_book_the_year_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let mut store = LedgerStore::open(&path).unwrap();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    matches!(
                        store
                            .import_tappio_year(
                                tappio_import(2027, "TLK-1"),
                                RepeatedTappioImport::Refuse
                            )
                            .unwrap(),
                        TappioImportOutcome::Imported { .. }
                    )
                })
            })
            .collect();
        let imported = threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|imported| *imported)
            .count();
        assert_eq!(imported, 1);
        let store = LedgerStore::open(&path).unwrap();
        let years = store.list_fiscal_years().unwrap();
        assert_eq!(years.len(), 2);
        assert_eq!(
            store.list_vouchers(&years[1].id, None, None).unwrap().len(),
            1
        );
    }

    #[test]
    fn staging_voucher_drafts_lifecycle_and_atomic_promotion_with_receipts() {
        let (mut store, fy_id) = test_ledger();

        // 1. Create an initially unbalanced staging draft (mutable, outside immutable ledger)
        let draft = store
            .create_staged_voucher(kirja_core::StagedVoucherInput {
                fiscal_year_id: fy_id.clone(),
                series_code: "os".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 10).unwrap(),
                description: "Pilvipalvelulasku #42".into(),
                reference: Some("RF99123".into()),
                corrects_voucher_id: None,
                source: Some("mcp".into()),
                notes: Some("Ehdotettu tili 8560 (ALV 25,5 %)".into()),
                lines: vec![
                    VoucherLineDraft::debit("8560", dec("100.00")).with_vat(
                        "OSTO255",
                        dec("25.5"),
                        dec("25.50"),
                    ),
                    VoucherLineDraft::credit("1910", dec("125.50")),
                ],
            })
            .expect("create draft");

        assert_eq!(draft.series_code, "OS");
        assert_eq!(draft.status, kirja_core::StagedVoucherStatus::Pending);
        assert!(!draft.is_balanced());
        assert!(store
            .validate_voucher_draft(&draft.to_voucher_draft())
            .is_err());

        // Attempting to commit an unbalanced draft must fail cleanly without touching vouchers
        assert!(store.commit_staged_voucher(&draft.id).is_err());
        assert!(store.list_vouchers(&fy_id, None, None).unwrap().is_empty());

        // 2. Attach a staged PDF receipt (lives outside immutable receipts table)
        let pdf_bytes = b"%PDF-1.4\n% Staged invoice\n%%EOF\n";
        let staged_rcpt = store
            .attach_staged_receipt(&draft.id, "pilvi-42.pdf", ReceiptMimeType::Pdf, pdf_bytes)
            .expect("attach staged receipt");
        assert_eq!(
            store.list_staged_voucher_receipts(&draft.id).unwrap().len(),
            1
        );

        // 3. Update the pending draft to add the VAT receivable line so it balances
        let updated = store
            .update_staged_voucher(
                &draft.id,
                kirja_core::StagedVoucherInput {
                    fiscal_year_id: fy_id.clone(),
                    series_code: "OS".into(),
                    entry_date: NaiveDate::from_ymd_opt(2026, 2, 10).unwrap(),
                    description: "Pilvipalvelulasku #42".into(),
                    reference: Some("RF99123".into()),
                    corrects_voucher_id: None,
                    source: Some("mcp".into()),
                    notes: Some("ALV-rivi lisätty".into()),
                    lines: vec![
                        VoucherLineDraft::debit("8560", dec("100.00")).with_vat(
                            "OSTO255",
                            dec("25.5"),
                            dec("25.50"),
                        ),
                        VoucherLineDraft::debit("1763", dec("25.50")),
                        VoucherLineDraft::credit("1910", dec("125.50")),
                    ],
                },
            )
            .expect("update draft");
        assert!(updated.is_balanced());
        assert!(store
            .validate_voucher_draft(&updated.to_voucher_draft())
            .is_ok());

        // 4. Commit the staged draft atomically -> voucher + immutable receipt vault
        let committed = store
            .commit_staged_voucher(&draft.id)
            .expect("commit staged voucher");
        assert_eq!(committed.display_number(), "OS-0001");
        assert_eq!(committed.total_debit(), dec("125.50"));

        let attached = store.list_voucher_receipts(&committed.id).unwrap();
        assert_eq!(attached.len(), 1);
        assert_eq!(attached[0].filename, "pilvi-42.pdf");
        assert_eq!(attached[0].sha256_hex, staged_rcpt.sha256_hex);

        // 5. Committed draft cannot be edited, deleted, or committed again
        let reloaded = store.get_staged_voucher(&draft.id).unwrap();
        assert_eq!(reloaded.status, kirja_core::StagedVoucherStatus::Committed);
        assert_eq!(
            reloaded.committed_voucher_id.as_deref(),
            Some(committed.id.as_str())
        );
        assert!(matches!(
            store.delete_staged_voucher(&draft.id),
            Err(StorageError::StagedVoucherAlreadyCommitted(_))
        ));
        assert!(matches!(
            store.commit_staged_voucher(&draft.id),
            Err(StorageError::StagedVoucherAlreadyCommitted(_))
        ));

        // 6. Pending drafts can be freely deleted (cascades lines & staged receipts)
        let disposable = store
            .create_staged_voucher(kirja_core::StagedVoucherInput {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 11).unwrap(),
                description: "Poistettava luonnos".into(),
                reference: None,
                corrects_voucher_id: None,
                source: Some("cli".into()),
                notes: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("10.00")),
                    VoucherLineDraft::credit("3100", dec("10.00")),
                ],
            })
            .unwrap();
        store
            .attach_staged_receipt(
                &disposable.id,
                "tmp.png",
                ReceiptMimeType::Png,
                b"\x89PNG\r\n\x1a\n",
            )
            .unwrap();
        store.delete_staged_voucher(&disposable.id).unwrap();
        assert!(store.get_staged_voucher(&disposable.id).is_err());

        // 7. Full Kirjanpitolaki integrity audit still passes cleanly
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "issues: {:?}", report.issues);
        assert_eq!(report.vouchers_checked, 1);
        assert_eq!(report.receipts_checked, 1);
        assert_eq!(report.triggers_verified, trigger_count(&store));
    }

    #[test]
    fn legacy_v1_ledger_auto_migrates_to_v2_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_v1.kirja");
        {
            let store = LedgerStore::create(
                &db_path,
                InitLedgerParams {
                    org_name: "Vanha Oy".into(),
                    business_id: Some("1111112-8".into()),
                    domicile: Some("Turku".into()),
                    template: TemplateKind::Liikekirjuri,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap();
            // Simulate a v1 database by dropping v2 staging tables, v3 triggers, and version >= 2 records
            store
                .connection()
                .execute_batch(
                    "DROP TABLE staged_voucher_receipts;
                     DROP TABLE staged_voucher_lines;
                     DROP TABLE staged_vouchers;
                     DROP TRIGGER trg_voucher_lines_open_fiscal_year;
                     DROP TRIGGER trg_voucher_lines_open_vat_period;
                     DROP TRIGGER trg_voucher_receipts_open_fiscal_year;
                     DROP TRIGGER trg_accounts_referenced_no_reclassify;
                     DROP TRIGGER trg_accounts_referenced_no_delete;
                     DROP TRIGGER trg_vat_codes_referenced_no_mutate;
                     DELETE FROM schema_migrations WHERE version >= 2;",
                )
                .unwrap();
        }

        let mut reopened = LedgerStore::open(&db_path).expect("reopen & migrate v1 -> v2");
        let fy_id = reopened.list_fiscal_years().unwrap()[0].id.clone();
        let draft = reopened
            .create_staged_voucher(kirja_core::StagedVoucherInput {
                fiscal_year_id: fy_id,
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
                description: "Migroitu luonnos".into(),
                reference: None,
                corrects_voucher_id: None,
                source: Some("mcp".into()),
                notes: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("50.00")),
                    VoucherLineDraft::credit("3100", dec("50.00")),
                ],
            })
            .expect("create draft after v1->v2 migration");
        assert_eq!(draft.status, kirja_core::StagedVoucherStatus::Pending);
        assert!(reopened.verify_integrity().unwrap().ok);
    }

    #[test]
    fn detects_tampered_trigger_bodies_and_blocks_locked_line_inserts_and_reclassification() {
        let (mut store, fy_id) = test_ledger();
        let v = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MY".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
                description: "Lukittava myynti".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("100.00")),
                    VoucherLineDraft::credit("3000", dec("100.00")).with_vat(
                        "ALV255",
                        dec("25.5"),
                        dec("25.50"),
                    ),
                ],
            })
            .unwrap();

        // Reclassifying an account referenced by committed postings must fail
        let reclass_err = store
            .connection()
            .execute(
                "UPDATE accounts SET account_type = 'expense' WHERE code = '3000'",
                [],
            )
            .unwrap_err();
        assert!(reclass_err.to_string().contains("reclassified"));

        // Mutating a VAT code referenced by committed postings must fail
        let vat_mut_err = store
            .connection()
            .execute(
                "UPDATE vat_codes SET rate = '10.0' WHERE code = 'ALV255'",
                [],
            )
            .unwrap_err();
        assert!(vat_mut_err.to_string().contains("rate or direction"));

        // Lock fiscal year -> inserting new voucher_lines onto existing voucher must be blocked!
        // A voucher that still waits for its lines, so that only the lock stops them.
        store
            .connection()
            .execute(
                "INSERT INTO vouchers (id, fiscal_year_id, series_code, voucher_number, entry_date, description, committed_at, line_count)
                 VALUES ('v-half', ?1, 'MY', 2, '2026-01-15', 'Kesken', '2026-01-15T12:00:00Z', 2)",
                [&fy_id],
            )
            .unwrap();
        store.lock_fiscal_year(&fy_id).unwrap();
        let insert_line_err = store
            .connection()
            .execute(
                "INSERT INTO voucher_lines (id, voucher_id, line_no, account_code, side, amount)
                 VALUES ('vl-tamper', 'v-half', 1, '1910', 'debit', '50.00')",
                [],
            )
            .unwrap_err();
        assert!(insert_line_err.to_string().contains("open fiscal year"));

        // Attaching a receipt to a voucher in a locked fiscal year must also be blocked
        let rcpt_err = store
            .store_and_attach_receipt(
                &v.id,
                "late.pdf",
                ReceiptMimeType::Pdf,
                b"%PDF-1.4\n%%EOF\n",
            )
            .unwrap_err();
        assert!(rcpt_err.to_string().contains("locked fiscal year"));

        // Replacing a required trigger with a no-op stub of the same name must be detected
        store
            .connection()
            .execute_batch(
                "DROP TRIGGER trg_vouchers_no_update;
                 CREATE TRIGGER trg_vouchers_no_update BEFORE UPDATE ON vouchers BEGIN SELECT 1; END;",
            )
            .unwrap();
        let rep = store.verify_integrity().unwrap();
        assert!(!rep.ok);
        assert!(rep
            .issues
            .iter()
            .any(|i| i.check == "immutability_triggers" && i.message.contains("on muutettu")));
    }

    #[test]
    fn open_read_only_enforces_sqlite_read_only_and_rejects_spoofed_receipt_magic() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("ro_test.kirja");
        let (fy_id, v_id) = {
            let mut store = LedgerStore::create(
                &db_path,
                InitLedgerParams {
                    org_name: "RO Oy".into(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Liikekirjuri,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap();
            let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
            let v = store
                .commit_voucher(VoucherDraft {
                    fiscal_year_id: fy_id.clone(),
                    series_code: "MU".into(),
                    entry_date: NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(),
                    description: "Test".into(),
                    reference: None,
                    corrects_voucher_id: None,
                    lines: vec![
                        VoucherLineDraft::debit("1910", dec("10.00")),
                        VoucherLineDraft::credit("3000", dec("10.00")),
                    ],
                })
                .unwrap();

            // Spoofed PDF bytes must be rejected
            let spoof_err = store
                .store_and_attach_receipt(&v.id, "evil.pdf", ReceiptMimeType::Pdf, b"<html>bad")
                .unwrap_err();
            assert!(matches!(
                spoof_err,
                StorageError::Domain(kirja_core::DomainError::InvalidReceiptContent { .. })
            ));
            (fy_id, v.id)
        };

        let ro = LedgerStore::open_read_only(&db_path).unwrap();
        assert_eq!(ro.get_voucher(&v_id).unwrap().fiscal_year_id, fy_id);
        assert!(ro.verify_integrity().unwrap().ok);
        // Any write attempt on read-only connection must fail at SQLite level
        assert!(ro.lock_fiscal_year(&fy_id).is_err());
    }

    #[test]
    fn rental_template_and_custom_account_create_update_respect_immutability() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("vuokraus.kirja");
        let mut store = LedgerStore::create(
            &db_path,
            InitLedgerParams {
                org_name: "Asunto Oy Kallion Helmi - Sijoitusasunto".into(),
                business_id: None,
                domicile: Some("Helsinki".into()),
                template: TemplateKind::Vuokraustoiminta,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                single_series_code: Some(String::new()),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(
            store.organization().unwrap().template_kind,
            TemplateKind::Vuokraustoiminta
        );
        // Core landlord accounts exist
        assert!(store.get_account("3000").unwrap().is_some());
        assert!(store.get_account("4000").unwrap().is_some());
        assert!(store.get_account("2850").unwrap().is_some());

        // Add custom account for a second apartment's maintenance charge
        let custom = kirja_core::Account {
            code: "4020".into(),
            name: "Hoitovastike (Asunto B)".into(),
            account_type: kirja_core::AccountType::Expense,
            parent_code: Some("4000H".into()),
            is_heading: false,
            default_vat_code: Some("VEROTON".into()),
            report_group: kirja_core::ReportGroup::OtherOperatingExpenses,
            is_active: true,
        };
        let created = store.create_account(&custom).unwrap();
        assert_eq!(created.code, "4020");

        // Duplicate account code rejected
        assert!(matches!(
            store.create_account(&custom),
            Err(StorageError::Domain(
                kirja_core::DomainError::DuplicateAccountCode(_)
            ))
        ));

        // Unknown parent rejected
        let bad_parent = kirja_core::Account {
            code: "4021".into(),
            parent_code: Some("NO_SUCH_PARENT".into()),
            ..custom.clone()
        };
        assert!(matches!(
            store.create_account(&bad_parent),
            Err(StorageError::Domain(
                kirja_core::DomainError::UnknownAccount(_)
            ))
        ));

        // Commit a rental expense voucher against the newly created custom account
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id,
                series_code: "PA".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 5).unwrap(),
                description: "Helmikuun hoitovastike Asunto B".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("4020", dec("245.50")),
                    VoucherLineDraft::credit("1910", dec("245.50")),
                ],
            })
            .unwrap();

        // Renaming a referenced account is allowed
        let renamed = store
            .update_account(&kirja_core::Account {
                name: "Hoitovastike — Kallion yksiö".into(),
                ..custom.clone()
            })
            .unwrap();
        assert_eq!(renamed.name, "Hoitovastike — Kallion yksiö");

        // Reclassifying a referenced account is blocked by SQLite trigger
        let reclassify_err = store
            .update_account(&kirja_core::Account {
                account_type: kirja_core::AccountType::Revenue,
                report_group: kirja_core::ReportGroup::Revenue,
                ..custom
            })
            .unwrap_err();
        assert!(
            reclassify_err.to_string().contains("reclassified"),
            "unexpected error: {reclassify_err}"
        );

        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn manages_org_billing_contacts_invoices_virtual_barcode_and_immutability() {
        use kirja_core::{
            ContactInput, InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLineInput,
            InvoiceStatus, OrganizationBillingUpdate, ReferenceFormat,
        };

        let (mut store, fy_id) = test_ledger();

        // 1. Update organization billing details (rejects bad IBAN, accepts valid FI IBAN)
        assert!(store
            .update_organization(&OrganizationBillingUpdate {
                iban: Some("FI99 1234 5600 0007 85".into()),
                ..Default::default()
            })
            .is_err());

        let org = store
            .update_organization(&OrganizationBillingUpdate {
                street_address: Some("Esimerkkikatu 10".into()),
                postal_code: Some("00100".into()),
                city: Some("Helsinki".into()),
                iban: Some("FI2112345600000785".into()),
                bic: Some("ndeafihh".into()),
                bank_name: Some("Nordea Bank".into()),
                email: Some("laskutus@testi.fi".into()),
                default_payment_terms_days: Some(14),
                einvoice_address: Some("003712345678".into()),
                einvoice_operator: Some("003721291126".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(org.iban.as_deref(), Some("FI21 1234 5600 0007 85"));
        assert_eq!(org.bic.as_deref(), Some("NDEAFIHH"));
        assert_eq!(org.bank_name.as_deref(), Some("Nordea Bank"));
        assert_eq!(org.vat_id.as_deref(), Some("FI12345671"));
        assert_eq!(org.einvoice_address.as_deref(), Some("003712345678"));
        assert_eq!(org.einvoice_operator.as_deref(), Some("003721291126"));

        // 2. Contacts CRUD (create + edit in place)
        let contact = store
            .create_contact(&ContactInput {
                name: "Asiakas Oy".into(),
                business_id: Some("2345678-0".into()),
                street_address: Some("Mannerheimintie 1".into()),
                postal_code: Some("00100".into()),
                city: Some("Helsinki".into()),
                country: None,
                email: Some("ostolaskut@asiakas.fi".into()),
                phone: None,
                reference_note: Some("Projekti A".into()),
                payment_terms_days: Some(14),
                einvoice_address: Some("003723456789".into()),
                einvoice_operator: Some("003723327487".into()),
                vat_id: None,
            })
            .unwrap();
        assert_eq!(store.list_contacts().unwrap().len(), 1);
        let contact = store
            .update_contact(
                &contact.id,
                &ContactInput {
                    name: "Asiakas Oy".into(),
                    business_id: Some("2345678-0".into()),
                    street_address: Some("Mannerheimintie 10".into()),
                    postal_code: Some("00100".into()),
                    city: Some("Helsinki".into()),
                    country: None,
                    email: Some("laskutus@asiakas.fi".into()),
                    phone: Some("+358 40 555 1234".into()),
                    reference_note: Some("Projekti A".into()),
                    payment_terms_days: Some(21),
                    einvoice_address: Some("003723456789".into()),
                    einvoice_operator: Some("ndeafihh".into()),
                    vat_id: None,
                },
            )
            .unwrap();
        assert_eq!(
            contact.street_address.as_deref(),
            Some("Mannerheimintie 10")
        );
        assert_eq!(contact.payment_terms_days, Some(21));
        assert_eq!(contact.einvoice_operator.as_deref(), Some("NDEAFIHH"));

        // 3. Create & update draft invoice with auto Finnish reference & 54-digit virtual barcode
        let issue = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let due = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let mut draft_input = InvoiceInput {
            fiscal_year_id: fy_id.clone(),
            invoice_number: None,
            kind: InvoiceKind::Invoice,
            language: kirja_core::InvoiceLanguage::En,
            credits_invoice_id: None,
            contact_id: Some(contact.id.clone()),
            buyer_name: contact.name.clone(),
            buyer_business_id: contact.business_id.clone(),
            buyer_vat_id: None,
            buyer_address: contact.street_address.clone(),
            buyer_postal_code: contact.postal_code.clone(),
            buyer_city: contact.city.clone(),
            buyer_country: Some(contact.country.clone()),
            buyer_email: contact.email.clone(),
            issue_date: issue,
            due_date: due,
            delivery_date: Some(issue),
            payment_terms_days: 14,
            late_interest_pct: Some("11.5".into()),
            our_reference: Some("Matti".into()),
            your_reference: Some("Projekti A".into()),
            reference_format: ReferenceFormat::Finnish,
            reference_number: None,
            receivable_account_code: "1701".into(),
            notes: Some("Kiitos yhteistyöstä!".into()),
            lines: vec![InvoiceLineInput {
                description: "Ohjelmistokonsultointi".into(),
                quantity: dec("10"),
                unit: "h".into(),
                unit_price_net: dec("100.00"),
                vat_code: Some("ALV255".into()),
                vat_rate: dec("25.5"),
                account_code: "3000".into(),
            }],
        };

        let inv1 = store.create_invoice(&draft_input).unwrap();
        assert_eq!(inv1.invoice_number, 1001);
        assert_eq!(inv1.status, InvoiceStatus::Draft);
        assert_eq!(inv1.language, kirja_core::InvoiceLanguage::En);
        draft_input.language = kirja_core::InvoiceLanguage::Sv;
        let inv1 = store.update_invoice(&inv1.id, &draft_input).unwrap();
        assert_eq!(inv1.language, kirja_core::InvoiceLanguage::Sv);
        assert_eq!(inv1.reference_number, "10016");
        assert_eq!(inv1.subtotal_net, dec("1000.00"));
        assert_eq!(inv1.total_vat, dec("255.00"));
        assert_eq!(inv1.total_gross, dec("1255.00"));
        let bc = inv1
            .virtual_barcode
            .as_deref()
            .expect("virtual barcode generated");
        assert_eq!(bc.len(), 54);
        assert!(bc.starts_with("4211234560000078500125500"));

        // 4. Finalize with StageVoucher + PDF -> then commit staged voucher and verify auto-link!
        let fake_pdf = b"%PDF-1.7\n% invoice 1001\n%%EOF\n";
        let fin1 = store
            .finalize_invoice(&inv1.id, InvoiceBookingMode::StageVoucher, Some(fake_pdf))
            .unwrap();
        assert_eq!(fin1.invoice.status, InvoiceStatus::Issued);
        let staged = fin1.staged_voucher.expect("staged MY voucher created");
        assert_eq!(staged.series_code, "MY");
        assert_eq!(staged.reference.as_deref(), Some("10016"));
        assert_eq!(
            store
                .list_staged_voucher_receipts(&staged.id)
                .unwrap()
                .len(),
            1
        );

        let committed_v = store.commit_staged_voucher(&staged.id).unwrap();
        let reloaded_inv1 = store.get_invoice(&inv1.id).unwrap();
        assert_eq!(
            reloaded_inv1.voucher_id.as_deref(),
            Some(committed_v.id.as_str())
        );
        assert!(reloaded_inv1.receipt_id.is_some());

        // 5. Finalized invoice cannot be edited or deleted (domain & SQLite triggers!)
        assert!(matches!(
            store.update_invoice(&inv1.id, &draft_input),
            Err(StorageError::InvoiceAlreadyFinalized(_))
        ));
        assert!(matches!(
            store.delete_invoice(&inv1.id),
            Err(StorageError::InvoiceAlreadyFinalized(_))
        ));
        assert!(store
            .connection()
            .execute("DELETE FROM invoices WHERE id = ?1", [&inv1.id])
            .is_err());
        assert!(store
            .connection()
            .execute(
                "UPDATE invoices SET total_gross = '0.01' WHERE id = ?1",
                [&inv1.id]
            )
            .is_err());
        assert!(store
            .connection()
            .execute(
                "UPDATE invoice_lines SET line_net = '0.01' WHERE invoice_id = ?1",
                [&inv1.id]
            )
            .is_err());

        // 6. Mark paid & create/finalize a credit note with direct CommitVoucher
        let paid = store
            .mark_invoice_paid(&inv1.id, NaiveDate::from_ymd_opt(2026, 4, 10).unwrap())
            .unwrap();
        assert_eq!(paid.status, InvoiceStatus::Paid);

        let cn_draft = store
            .create_credit_note_draft(
                &inv1.id,
                NaiveDate::from_ymd_opt(2026, 4, 12).unwrap(),
                None,
            )
            .unwrap();
        assert_eq!(cn_draft.invoice_number, 1002);
        assert_eq!(cn_draft.kind, InvoiceKind::CreditNote);
        assert!(cn_draft.virtual_barcode.is_none());

        let cn_fin = store
            .finalize_invoice(
                &cn_draft.id,
                InvoiceBookingMode::CommitVoucher,
                Some(fake_pdf),
            )
            .unwrap();
        assert!(cn_fin.voucher.is_some());
        assert!(cn_fin.receipt.is_some());
        assert_eq!(
            store.get_invoice(&inv1.id).unwrap().status,
            InvoiceStatus::Credited
        );

        let integrity = store.verify_integrity().unwrap();
        assert!(integrity.ok, "issues: {:?}", integrity.issues);
    }

    #[test]
    fn settles_accrual_and_cash_basis_invoices_and_computes_receivables_summary() {
        use kirja_core::{
            InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLineInput, InvoiceStatus,
            ReferenceFormat,
        };

        let (mut store, fy_id) = test_ledger();
        let make_input = |buyer: &str, issue: (i32, u32, u32), due: (i32, u32, u32)| InvoiceInput {
            fiscal_year_id: fy_id.clone(),
            invoice_number: None,
            kind: InvoiceKind::Invoice,
            language: kirja_core::InvoiceLanguage::Fi,
            credits_invoice_id: None,
            contact_id: None,
            buyer_name: buyer.into(),
            buyer_business_id: None,
            buyer_vat_id: None,
            buyer_address: None,
            buyer_postal_code: None,
            buyer_city: None,
            buyer_country: None,
            buyer_email: None,
            issue_date: NaiveDate::from_ymd_opt(issue.0, issue.1, issue.2).unwrap(),
            due_date: NaiveDate::from_ymd_opt(due.0, due.1, due.2).unwrap(),
            delivery_date: None,
            payment_terms_days: 14,
            late_interest_pct: None,
            our_reference: None,
            your_reference: None,
            reference_format: ReferenceFormat::Finnish,
            reference_number: None,
            receivable_account_code: "1701".into(),
            notes: None,
            lines: vec![InvoiceLineInput {
                description: "Konsultointi".into(),
                quantity: dec("1"),
                unit: "kpl".into(),
                unit_price_net: dec("100.00"),
                vat_code: Some("ALV255".into()),
                vat_rate: dec("25.5"),
                account_code: "3000".into(),
            }],
        };

        // Invoice 1: accrual-booked (CommitVoucher)
        let inv1 = store
            .create_invoice(&make_input("Suorite Oy", (2026, 4, 1), (2026, 4, 15)))
            .unwrap();
        store
            .finalize_invoice(&inv1.id, InvoiceBookingMode::CommitVoucher, None)
            .unwrap();

        // Invoice 2: cash-basis (None)
        let inv2 = store
            .create_invoice(&make_input("Maksu Tmi", (2026, 5, 1), (2026, 5, 15)))
            .unwrap();
        store
            .finalize_invoice(&inv2.id, InvoiceBookingMode::None, None)
            .unwrap();

        // Check receivables as of 2026-05-01 (inv1 overdue 16 days, inv2 not due yet)
        let rec = store
            .receivables_summary(Some(&fy_id), NaiveDate::from_ymd_opt(2026, 5, 1).unwrap())
            .unwrap();
        assert_eq!(rec.open_count, 2);
        assert_eq!(rec.overdue_count, 1);
        assert_eq!(rec.total_open_gross, dec("251.00"));
        assert_eq!(rec.total_overdue_gross, dec("125.50"));

        // Settle accrual invoice 1 -> creates PA voucher D 1910 / C 1701
        let settled1 = store
            .record_invoice_payment(
                &inv1.id,
                NaiveDate::from_ymd_opt(2026, 5, 2).unwrap(),
                Some("1910"),
                true,
                None,
            )
            .unwrap();
        assert_eq!(settled1.invoice.status, InvoiceStatus::Paid);
        let pv1 = settled1.payment_voucher.expect("PA settlement voucher");
        assert_eq!(pv1.series_code, "PA");
        assert_eq!(pv1.lines.len(), 2);
        assert_eq!(
            settled1.invoice.payment_voucher_id.as_deref(),
            Some(pv1.id.as_str())
        );

        // Settle cash-basis invoice 2 -> creates PA voucher D 1910 / C 3000 + C 2939
        let settled2 = store
            .record_invoice_payment(
                &inv2.id,
                NaiveDate::from_ymd_opt(2026, 5, 10).unwrap(),
                None,
                true,
                None,
            )
            .unwrap();
        let pv2 = settled2.payment_voucher.expect("cash-basis PA voucher");
        assert_eq!(pv2.lines.len(), 3);

        let rec_after = store
            .receivables_summary(Some(&fy_id), NaiveDate::from_ymd_opt(2026, 5, 20).unwrap())
            .unwrap();
        assert_eq!(rec_after.open_count, 0);
        assert_eq!(rec_after.paid_count, 2);
        assert_eq!(rec_after.total_paid_gross, dec("251.00"));

        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn commit_vouchers_batch_is_atomic_and_numbers_sequentially() {
        let (mut store, fy_id) = test_ledger();

        // 1. A batch with one invalid voucher fails before inserting anything (0 committed)
        let bad_batch = vec![
            VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
                description: "Valid #1".into(),
                reference: Some("TLK-1".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("100.00")),
                    VoucherLineDraft::credit("3000", dec("100.00")),
                ],
            },
            VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
                description: "Unbalanced #2".into(),
                reference: Some("TLK-2".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("100.00")),
                    VoucherLineDraft::credit("3000", dec("99.00")),
                ],
            },
        ];
        let err = store.commit_vouchers_batch(bad_batch).unwrap_err();
        assert!(matches!(
            err,
            StorageError::BatchVoucherValidation { index: 2, .. }
        ));
        assert!(err.to_string().contains("TLK-2"));
        assert!(store.list_vouchers(&fy_id, None, None).unwrap().is_empty());

        // 2. Valid batch commits all vouchers sequentially with gapless numbering
        let good_batch = vec![
            VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
                description: "Ronja".into(),
                reference: Some("TLK-301".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("50.00")),
                    VoucherLineDraft::credit("3000", dec("50.00")),
                ],
            },
            VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
                description: "KAP lasku Dafne".into(),
                reference: Some("TLK-317".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("75.00")),
                    VoucherLineDraft::credit("3000", dec("75.00")),
                ],
            },
        ];
        let committed = store.commit_vouchers_batch(good_batch).unwrap();
        assert_eq!(committed.len(), 2);
        assert_eq!(committed[0].voucher_number, 1);
        assert_eq!(committed[1].voucher_number, 2);
        assert!(store.verify_integrity().unwrap().ok);

        // 3. 0-line memo/placeholder vouchers commit with gapless numbering, remain immutable,
        //    and pass verify_integrity(), while 1-line vouchers are still rejected.
        let memo = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 7, 3).unwrap(),
                description: "Tyhjä väliotsikko".into(),
                reference: Some("TLK-303".into()),
                corrects_voucher_id: None,
                lines: vec![],
            })
            .expect("0-line voucher should commit");
        assert_eq!(memo.voucher_number, 3);
        assert!(memo.lines.is_empty());
        assert_eq!(memo.total_debit(), Decimal::ZERO);
        assert_eq!(memo.total_credit(), Decimal::ZERO);
        assert!(store.verify_integrity().unwrap().ok);

        let reloaded = store.get_voucher(&memo.id).unwrap();
        assert!(reloaded.lines.is_empty());

        let one_line_err = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id,
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 7, 4).unwrap(),
                description: "Yksirivinen".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![VoucherLineDraft::debit("1910", dec("10.00"))],
            })
            .unwrap_err();
        assert!(matches!(
            one_line_err,
            StorageError::Domain(kirja_core::DomainError::InsufficientLines(1))
        ));
    }

    #[test]
    fn migrates_v7_ledger_to_include_reduced_rate_13_5_vat_codes() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("v7.kirja");
        let init = || InitLedgerParams {
            org_name: "Migraatio Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Tilikausi 2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        };
        let fresh = LedgerStore::create(&db_path, init()).unwrap();
        let expected = fresh.list_vat_codes().unwrap();
        assert!(expected.iter().any(|v| v.code == "ALV135"));
        drop(fresh);

        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "UPDATE accounts SET default_vat_code = NULL WHERE default_vat_code IN ('ALV135', 'OSTO135');
                 DELETE FROM vat_codes WHERE code IN ('ALV135', 'OSTO135');
                 DELETE FROM schema_migrations WHERE version >= 8;",
            )
            .unwrap();
        }

        let reopened = LedgerStore::open(&db_path).unwrap();
        assert_eq!(reopened.list_vat_codes().unwrap(), expected);
        assert!(reopened.verify_integrity().unwrap().ok);
    }

    /// Removes what schema version 14 and later added, so that opening the file upgrades it again.
    const DOWN_TO_V13: &str = "
        DELETE FROM accounts
            WHERE code IN ('3310', '3320', '3330', '4110', '4120', '4130', '4140', '4150', '4160',
                           '4170', '4180');
        UPDATE accounts SET default_vat_code = 'ALV0' WHERE code = '3300';
        DELETE FROM accounts WHERE code = '7810';
        UPDATE accounts SET default_vat_code = 'OSTO10', name = 'Matkakulut ja päivärahat'
            WHERE code = '7800';
        INSERT INTO accounts SELECT '4100', 'EU-palvelu- ja tavaraostot (käännetty ALV)', account_type,
            parent_code, 0, 'EU-OSTO255', report_group, 1 FROM accounts WHERE code = '4000';
        DELETE FROM vat_codes
            WHERE code LIKE 'EU-PALV%' OR code LIKE 'EU-TAV%' OR code LIKE 'ULKO-PALV%'
                OR code LIKE 'TUONTI%' OR code LIKE 'RAK%' OR code LIKE 'ROMU%';
        ALTER TABLE invoice_lines DROP COLUMN vat_reason;
        ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_at;
        ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_after;
        ALTER TABLE invoices DROP COLUMN marked_paid_at;
        UPDATE vat_codes SET description = 'EU-palvelu-/tavaraosto 25,5 % (käännetty verovelvollisuus)'
            WHERE code = 'EU-OSTO255';
        DELETE FROM schema_migrations WHERE version >= 14;";

    fn ledger_file(path: &std::path::Path, template: TemplateKind) -> LedgerStore {
        LedgerStore::create(
            path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap()
    }

    #[test]
    fn upgrades_a_v13_ledger_with_the_vat_codes_of_omavero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v13.kirja");
        let mut store = ledger_file(&path, TemplateKind::Liikekirjuri);
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let (codes, accounts) = (
            store.list_vat_codes().unwrap(),
            store.list_accounts().unwrap(),
        );
        store.connection().execute_batch(DOWN_TO_V13).unwrap();
        let mut draft = simple_draft(&fy, "MU", 1);
        draft.lines = vec![
            VoucherLineDraft::debit("4100", dec("100.00")).with_vat(
                "EU-OSTO255",
                dec("25.5"),
                dec("25.50"),
            ),
            VoucherLineDraft::credit("1910", dec("100.00")),
            VoucherLineDraft::debit("1763", dec("25.50")),
            VoucherLineDraft::credit("2939", dec("25.50")),
        ];
        store.commit_voucher(draft.clone()).unwrap();
        let old_account = store.get_account("4100").unwrap();
        let vouchers = store.list_vouchers(&fy, None, None).unwrap();
        drop(store);

        // Two programs open the file at once.
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| LedgerStore::open(&path).unwrap());
            }
        });
        let mut store = LedgerStore::open(&path).unwrap();
        assert_eq!(store.list_vat_codes().unwrap(), codes);
        let mut upgraded = store.list_accounts().unwrap();
        upgraded.retain(|a| a.code != "4100");
        // Only new ledgers have two accounts for travel.
        let mut expected = accounts.clone();
        expected.retain(|a| a.code != "7810");
        let travel = expected.iter_mut().find(|a| a.code == "7800").unwrap();
        travel.name = "Matkakulut ja päivärahat".into();
        assert_eq!(upgraded, expected);
        assert_eq!(store.get_account("4100").unwrap(), old_account);
        assert_eq!(store.list_vouchers(&fy, None, None).unwrap(), vouchers);
        // The old code and account still work.
        store.commit_voucher(draft).unwrap();
        assert!(store.verify_integrity().unwrap().ok);

        // What the user changes later stays, also when a later version upgrades the file.
        let mut account = store.get_account("4120").unwrap().unwrap();
        account.name = "Tavarat Ruotsista".into();
        account.default_vat_code = None;
        store.update_account(&account).unwrap();
        let mut travel = store.get_account("7800").unwrap().unwrap();
        assert_eq!(travel.default_vat_code.as_deref(), Some("OSTO135"));
        travel.default_vat_code = Some("OSTO10".into());
        store.update_account(&travel).unwrap();
        crate::migrations::apply_migrations(store.connection()).unwrap();
        assert_eq!(store.list_accounts().unwrap().len(), expected.len() + 1);
        assert_eq!(store.get_account("7800").unwrap(), Some(travel));
        assert_eq!(store.get_account("4120").unwrap(), Some(account));
    }

    #[test]
    fn upgrades_v14_and_older_ledgers_to_remember_deleted_drafts() {
        const DOWN_TO_V14: &str = "ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_at;
             ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_after;
             ALTER TABLE invoices DROP COLUMN marked_paid_at;
             DELETE FROM schema_migrations WHERE version >= 15;";
        for (from, down) in [(13, DOWN_TO_V13), (14, DOWN_TO_V14)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("vanha.kirja");
            let mut store = ledger_file(&path, TemplateKind::Liikekirjuri);
            let fy = store.list_fiscal_years().unwrap()[0].id.clone();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            let staged = InvoiceBookingMode::StageVoucher;
            let done = store.finalize_invoice(&id, staged, None).unwrap();
            let draft = done.staged_voucher.unwrap().id;
            // The draft of another one was deleted before the upgrade, which saved nothing about it.
            let other = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&other, staged, None).unwrap();
            let payment = pay(&mut store, &other, "2026-04-01").payment_voucher;
            let undo = reverse(&mut store, &payment.unwrap().id, "2026-04-01");
            store
                .delete_staged_voucher(&done.staged_voucher.unwrap().id)
                .unwrap();
            // What the user has changed since version 14 stays.
            let mut travel = store.get_account("7800").unwrap().unwrap();
            store.connection().execute_batch(down).unwrap();
            travel.default_vat_code = Some("OSTO10".into());
            store.update_account(&travel).unwrap();
            store
                .connection()
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")
                .unwrap();
            drop(store);

            // The check reads the old file as it is.
            let before = std::fs::read(&path).unwrap();
            let store = LedgerStore::open_for_check(&path).unwrap();
            let report = store.verify_integrity().unwrap();
            assert!(report.ok && report.warnings.is_empty(), "{report:?}");
            drop(store);
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

            // Two programs open the file at once, in the WAL mode that ledgers are used in.
            rusqlite::Connection::open(&path)
                .unwrap()
                .pragma_update(None, "journal_mode", "WAL")
                .unwrap();
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| LedgerStore::open(&path).unwrap());
                }
            });
            let mut store = LedgerStore::open(&path).unwrap();
            let version: i64 = store
                .connection()
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(version, crate::migrations::LATEST_SCHEMA_VERSION);
            if from == 14 {
                assert_eq!(store.get_account("7800").unwrap(), Some(travel));
            }
            assert!(deleted_draft_notices(&store).is_empty());
            store.delete_staged_voucher(&draft).unwrap();
            assert_eq!(deleted_draft_notices(&store).len(), 1);
            assert!(matches!(
                store.reverse_voucher(&undo.id, date("2026-04-01"), None, None),
                Err(StorageError::RestoredPaymentLacksUnbookedSale { .. })
            ));
        }
    }

    #[test]
    fn upgrading_to_v14_keeps_the_users_own_accounts_and_codes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("own.kirja");
        let store = ledger_file(&path, TemplateKind::Liikekirjuri);
        store.connection().execute_batch(DOWN_TO_V13).unwrap();
        store
            .connection()
            .execute_batch(
                "UPDATE accounts SET name = 'Myynti Ruotsiin' WHERE code = '3300';
                 UPDATE accounts SET name = 'Lehdet' WHERE code = '7800';
                 INSERT INTO accounts SELECT '4110', 'Rahdit', account_type, parent_code, 0,
                     'OSTO255', report_group, 1 FROM accounts WHERE code = '4000';
                 INSERT INTO accounts SELECT '4180', 'Romun osto', account_type, parent_code, 0,
                     'OSTO255', report_group, 0 FROM accounts WHERE code = '4000';
                 INSERT INTO accounts SELECT '4500', 'EU-Tavaraostot (käännetty alv)', account_type,
                     parent_code, 0, NULL, report_group, 1 FROM accounts WHERE code = '4000';
                 INSERT INTO vat_codes VALUES ('EU-TAV0', 'Oma', '10', 'sales', '2939', 1);
                 INSERT INTO vat_codes VALUES ('RAK255', 'Rakennustarvikkeet', '25.5', 'purchase', '1763', 0);
                 INSERT INTO vat_codes VALUES ('TUONTI135', 'Oma tuonti', '13.5', 'reverse_charge', '2990', 1);
                 UPDATE vat_codes SET description = 'Oma EU-koodi', vat_account_code = '2990'
                     WHERE code = 'EU-OSTO255';",
            )
            .unwrap();
        let (accounts, codes) = (
            store.list_accounts().unwrap(),
            store.list_vat_codes().unwrap(),
        );
        drop(store);

        let store = LedgerStore::open(&path).unwrap();
        let (new_accounts, new_codes) = (
            store.list_accounts().unwrap(),
            store.list_vat_codes().unwrap(),
        );
        assert!(accounts.iter().all(|a| new_accounts.contains(a)));
        assert!(codes.iter().all(|c| new_codes.contains(c)));
        let added: Vec<_> = new_accounts
            .iter()
            .filter(|a| !accounts.contains(a))
            .map(|a| (a.code.as_str(), a.default_vat_code.as_deref()))
            .collect();
        assert_eq!(
            added,
            [
                // The user's own codes of the same name mean something else.
                ("3310", None),
                ("3320", Some("RAK0")),
                ("3330", Some("ROMU0")),
                ("4111", Some("EU-PALV255")),
                ("4130", Some("ULKO-PALV255")),
                ("4140", None),
                ("4150", Some("TUONTI255")),
                ("4160", None),
                ("4170", None),
                ("4181", Some("ROMU255")),
            ]
        );
        let code = new_codes.iter().find(|c| c.code == "EU-PALV255").unwrap();
        assert_eq!(code.vat_account_code.as_deref(), Some("2990"));
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn upgrading_to_v14_changes_only_the_original_vat_code_of_travel_costs() {
        for change in [
            "default_vat_code = NULL",
            "default_vat_code = 'OSTO255'",
            "default_vat_code = 'OSTO14'",
            "name = 'Sanoma- ja aikakauslehdet'",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("matkat.kirja");
            let store = ledger_file(&path, TemplateKind::Liikekirjuri);
            store.connection().execute_batch(DOWN_TO_V13).unwrap();
            store
                .connection()
                .execute_batch(&format!(
                    "UPDATE accounts SET {change} WHERE code = '7800';"
                ))
                .unwrap();
            let own = store.get_account("7800").unwrap();
            drop(store);
            let store = LedgerStore::open(&path).unwrap();
            assert_eq!(store.get_account("7800").unwrap(), own, "{change}");
        }
    }

    #[test]
    fn upgrading_to_v14_adds_no_accounts_to_other_charts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("yhdistys.kirja");
        let store = ledger_file(&path, TemplateKind::Yhdistys);
        let (accounts, codes) = (
            store.list_accounts().unwrap(),
            store.list_vat_codes().unwrap(),
        );
        store
            .connection()
            .execute_batch(
                "DELETE FROM vat_codes WHERE code LIKE '%PALV%' OR code LIKE '%TAV%'
                     OR code LIKE 'TUONTI%' OR code LIKE 'RAK%' OR code LIKE 'ROMU%';
                 DELETE FROM schema_migrations WHERE version >= 14;",
            )
            .unwrap();
        drop(store);
        let store = LedgerStore::open(&path).unwrap();
        assert_eq!(store.list_accounts().unwrap(), accounts);
        assert_eq!(store.list_vat_codes().unwrap(), codes);
    }

    fn simple_draft(fy_id: &str, series: &str, day: u32) -> VoucherDraft {
        VoucherDraft {
            fiscal_year_id: fy_id.to_string(),
            series_code: series.into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, day).unwrap(),
            description: format!("Tosite {series} {day}"),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("10.00")),
                VoucherLineDraft::credit("3000", dec("10.00")),
            ],
        }
    }

    #[test]
    fn single_series_mode_rejects_other_series_and_keeps_one_gapless_sequence() {
        use kirja_core::OrganizationBillingUpdate;

        let (mut store, fy_id) = test_ledger();
        assert_eq!(store.organization().unwrap().single_series_code, None);

        // Legacy multi-series vouchers committed before the switch are never renumbered.
        let pa = store.commit_voucher(simple_draft(&fy_id, "PA", 1)).unwrap();
        assert_eq!((pa.series_code.as_str(), pa.voucher_number), ("PA", 1));

        // Reject malformed codes; enabling is case-insensitive and creates the series if needed.
        assert!(store
            .update_organization(&OrganizationBillingUpdate {
                single_series_code: Some("bad code!".into()),
                ..Default::default()
            })
            .is_err());
        let org = store
            .update_organization(&OrganizationBillingUpdate {
                single_series_code: Some("mu".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(org.single_series_code.as_deref(), Some("MU"));

        // A different requested series is an error on every commit path; nothing is rewritten.
        for other in ["MY", "OS", "XX"] {
            let err = store
                .commit_voucher(simple_draft(&fy_id, other, 2))
                .unwrap_err();
            assert!(
                matches!(&err, StorageError::SeriesNotAllowed { requested, required }
                    if requested == other && required == "MU"),
                "unexpected error: {err:?}"
            );
        }
        let batch_err = store
            .commit_vouchers_batch(vec![
                simple_draft(&fy_id, "MU", 3),
                simple_draft(&fy_id, "PA", 4),
            ])
            .unwrap_err();
        assert!(batch_err.to_string().contains("vain tositesarja 'MU'"));
        // The failed batch left the ledger untouched (atomic).
        assert_eq!(store.list_vouchers(&fy_id, None, None).unwrap().len(), 1);

        // Requested == single series (case-insensitive) and the ledger default both work.
        let a = store.commit_voucher(simple_draft(&fy_id, "mu", 5)).unwrap();
        let default = store.default_series("PA").unwrap();
        let b = store
            .commit_voucher(simple_draft(&fy_id, &default, 6))
            .unwrap();
        assert_eq!((a.series_code.as_str(), a.voucher_number), ("MU", 1));
        assert_eq!((b.series_code.as_str(), b.voucher_number), ("MU", 2));

        // Switching back to multi-series restores caller-chosen series; PA continues at 2.
        let org = store
            .update_organization(&OrganizationBillingUpdate {
                single_series_code: Some("".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(org.single_series_code, None);
        assert_eq!(store.default_series("PA").unwrap(), "PA");
        let pa2 = store.commit_voucher(simple_draft(&fy_id, "PA", 7)).unwrap();
        assert_eq!((pa2.series_code.as_str(), pa2.voucher_number), ("PA", 2));

        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn single_series_mode_validates_staged_drafts_and_defaults_omitted_series() {
        use kirja_core::OrganizationBillingUpdate;

        let (mut store, fy_id) = test_ledger();
        store
            .update_organization(&OrganizationBillingUpdate {
                single_series_code: Some("MU".into()),
                ..Default::default()
            })
            .unwrap();
        let input = |series: &str| kirja_core::StagedVoucherInput {
            fiscal_year_id: fy_id.clone(),
            series_code: series.into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
            description: "Luonnos".into(),
            reference: None,
            corrects_voucher_id: None,
            source: Some("test".into()),
            notes: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("10.00")),
                VoucherLineDraft::credit("3000", dec("10.00")),
            ],
        };
        // Explicit different series is rejected, never silently changed.
        assert!(matches!(
            store.create_staged_voucher(input("PA")).unwrap_err(),
            StorageError::SeriesNotAllowed { .. }
        ));
        // Omitted series uses the ledger-wide one.
        let staged = store.create_staged_voucher(input("")).unwrap();
        assert_eq!(staged.series_code, "MU");
        let committed = store.commit_staged_voucher(&staged.id).unwrap();
        assert_eq!(
            (committed.series_code.as_str(), committed.voucher_number),
            ("MU", 1)
        );
    }

    #[test]
    fn single_series_mode_internal_defaults_follow_ledger_series() {
        use kirja_core::OrganizationBillingUpdate;

        let (mut store, fy_id) = test_ledger();
        let v = store.commit_voucher(simple_draft(&fy_id, "MY", 1)).unwrap();
        store
            .update_organization(&OrganizationBillingUpdate {
                single_series_code: Some("MU".into()),
                ..Default::default()
            })
            .unwrap();
        // Default reversal series is the ledger-wide series instead of KO.
        let rev = store
            .reverse_voucher(
                &v.id,
                NaiveDate::from_ymd_opt(2026, 3, 2).unwrap(),
                None,
                None,
            )
            .unwrap();
        assert_eq!(rev.series_code, "MU");
        // An explicit conflicting series is still an error.
        assert!(matches!(
            store
                .reverse_voucher(
                    &v.id,
                    NaiveDate::from_ymd_opt(2026, 3, 3).unwrap(),
                    Some("KO"),
                    None
                )
                .unwrap_err(),
            StorageError::SeriesNotAllowed { .. }
        ));
    }

    #[test]
    fn a_voucher_is_fully_reversed_only_once() {
        let (mut store, fy_id) = test_ledger();
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        let mut original = simple_draft(&fy_id, "MY", 5);
        original.entry_date = day(5);
        let v = store.commit_voucher(original).unwrap();
        let count = |s: &LedgerStore| s.list_vouchers(&fy_id, None, None).unwrap().len();

        // Dated before the original.
        let err = store
            .reverse_voucher(&v.id, day(4), None, None)
            .unwrap_err();
        assert!(matches!(err, StorageError::ReversalBeforeOriginal { .. }));
        assert!(err.to_string().contains("4.3.2026"), "{err}");

        // Corrections that are not full reversals can refer to the voucher any number of times.
        let mut partial = v.build_reversal_draft(day(5), "KO", None);
        for l in &mut partial.lines {
            l.amount = dec("0.10");
        }
        store.commit_voucher(partial.clone()).unwrap();
        store.commit_voucher(partial.clone()).unwrap();

        let rev = store.reverse_voucher(&v.id, day(5), None, None).unwrap();
        let before = count(&store);
        let err = store
            .reverse_voucher(&v.id, day(6), None, None)
            .unwrap_err();
        assert!(
            matches!(&err, StorageError::AlreadyReversed { voucher, reversed_by, last_in_chain }
                if *voucher == format!("{} (5.3.2026)", v.display_number())
                    && *reversed_by == format!("{} (5.3.2026)", rev.display_number())
                    && last_in_chain.as_ref() == Some(reversed_by)),
            "{err}"
        );

        // The same rule in the other ways to commit, also with the lines in another order.
        let mut again = v.build_reversal_draft(day(7), "KO", None);
        again.lines.reverse();
        let refused = |e: StorageError| match e {
            StorageError::AlreadyReversed { .. } => true,
            StorageError::BatchVoucherValidation { source, .. } => {
                matches!(*source, StorageError::AlreadyReversed { .. })
            }
            _ => false,
        };
        assert!(refused(store.validate_voucher_draft(&again).unwrap_err()));
        assert!(refused(
            store
                .commit_vouchers_batch(vec![again.clone()])
                .unwrap_err()
        ));
        let staged = store
            .create_staged_voucher(kirja_core::StagedVoucherInput {
                fiscal_year_id: again.fiscal_year_id,
                series_code: again.series_code,
                entry_date: again.entry_date,
                description: again.description,
                reference: None,
                corrects_voucher_id: again.corrects_voucher_id,
                source: Some("test".into()),
                notes: None,
                lines: again.lines,
            })
            .unwrap();
        assert!(refused(
            store.commit_staged_voucher(&staged.id).unwrap_err()
        ));
        assert_eq!(count(&store), before);
        store.commit_voucher(partial).unwrap();

        // Reversing the reversal brings the original back. It still can't be reversed again
        // itself; the newest reversal is reversed instead.
        let restored = store.reverse_voucher(&rev.id, day(8), None, None).unwrap();
        let err = store
            .reverse_voucher(&v.id, day(9), None, None)
            .unwrap_err();
        assert!(
            matches!(&err, StorageError::AlreadyReversed { reversed_by, last_in_chain, .. }
                if reversed_by.starts_with(&rev.display_number())
                    && *last_in_chain == Some(format!("{} (8.3.2026)", restored.display_number()))),
            "{err}"
        );
        store
            .reverse_voucher(&restored.id, day(9), None, None)
            .unwrap();
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn reversals_move_past_locked_periods_to_the_right_fiscal_year() {
        let (mut store, fy_id) = test_ledger();
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        let mut book = |date: &str| {
            let mut draft = simple_draft(&fy_id, "MY", 1);
            draft.entry_date = day(date);
            store.commit_voucher(draft).unwrap()
        };
        let january = book("2026-01-31");
        let december = book("2026-12-31");
        let march = book("2026-03-05");
        let suggest = |s: &LedgerStore, id: &str| s.suggest_reversal_date(id).unwrap();

        let open = suggest(&store, &january.id);
        assert_eq!((open.date, open.reason), (Some(january.entry_date), None));

        // January and February are locked: the first open day is 1.3.
        for (start, end) in [
            ("2026-01-01", "2026-01-31"),
            ("2026-02-01", "2026-02-28"),
            ("2026-12-01", "2026-12-31"),
        ] {
            store.lock_vat_period(&fy_id, day(start), day(end)).unwrap();
        }
        let s = suggest(&store, &january.id);
        assert_eq!(s.date, Some(day("2026-03-01")));
        assert!(s
            .reason
            .unwrap()
            .contains("ALV-kaudella 1.1.2026–31.1.2026"));
        let err = store
            .reverse_voucher(&january.id, day("2026-02-10"), None, None)
            .unwrap_err();
        assert!(matches!(
            err,
            StorageError::ReversalInLockedVatPeriod { .. }
        ));
        let rev = store
            .reverse_voucher(&january.id, day("2026-03-01"), None, None)
            .unwrap();
        assert_eq!(rev.fiscal_year_id, fy_id);
        assert_eq!(rev.corrects_voucher_id, Some(january.id.clone()));
        // Already reversed: no date is suggested, and that is the error for a locked date too.
        for err in [
            store.suggest_reversal_date(&january.id).unwrap_err(),
            store
                .reverse_voucher(&january.id, day("2026-02-10"), None, None)
                .unwrap_err(),
        ] {
            assert!(matches!(err, StorageError::AlreadyReversed { .. }), "{err}");
        }

        // No open date after the locked December, until there is a new fiscal year.
        let s = suggest(&store, &december.id);
        assert!(s.date.is_none() && s.reason.is_some());
        let next_day = day("2027-01-01");
        let err = store
            .reverse_voucher(&december.id, next_day, None, None)
            .unwrap_err();
        assert!(matches!(err, StorageError::ReversalOutsideFiscalYears(_)));
        let next = store
            .create_fiscal_year("Tilikausi 2027", next_day, day("2027-12-31"))
            .unwrap();
        assert_eq!(suggest(&store, &december.id).date, Some(next_day));

        // A voucher in a locked fiscal year is reversed in the open one, with that year's numbers.
        store.lock_fiscal_year(&fy_id).unwrap();
        let s = suggest(&store, &march.id);
        assert_eq!(s.date, Some(next_day));
        assert!(s.reason.unwrap().contains("tilikaudella Tilikausi 2026"));
        let err = store
            .reverse_voucher(&march.id, march.entry_date, None, None)
            .unwrap_err();
        assert!(matches!(
            err,
            StorageError::ReversalInLockedFiscalYear { .. }
        ));
        for (n, id) in [(1, &march.id), (2, &december.id)] {
            let rev = store.reverse_voucher(id, next_day, None, None).unwrap();
            assert_eq!(rev.fiscal_year_id, next.id);
            assert_eq!(rev.voucher_number, n);
        }
        assert_eq!(store.list_vouchers(&fy_id, None, None).unwrap().len(), 4);
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);
    }

    fn seen_drafts(store: &LedgerStore, fy_id: &str) -> Vec<(String, DateTime<Utc>)> {
        store
            .list_staged_vouchers(Some(fy_id), Some(kirja_core::StagedVoucherStatus::Pending))
            .unwrap()
            .into_iter()
            .map(|d| (d.id, d.updated_at))
            .collect()
    }

    fn commit_all(store: &mut LedgerStore, fy_id: &str) -> Result<CommittedDrafts, StorageError> {
        let seen = seen_drafts(store, fy_id);
        store.commit_pending_staged_vouchers(fy_id, &seen)
    }

    #[test]
    fn the_booking_order_survives_vacuum_and_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kopio.kirja");
        let (mut store, fy_id) = test_ledger();
        // Each one has an earlier date than the one before it.
        let booked: Vec<_> = (0..20)
            .map(|n| {
                let mut draft = simple_draft(&fy_id, "MY", 1);
                draft.entry_date = NaiveDate::from_ymd_opt(2026, 3, 28 - n).unwrap();
                store.commit_voucher(draft).unwrap().id
            })
            .collect();
        let order = |store: &LedgerStore| -> Vec<String> {
            let mut vouchers = store.list_vouchers(&fy_id, None, None).unwrap();
            assert_ne!(vouchers[0].id, booked[0]);
            store.sort_by_booking_order(&mut vouchers).unwrap();
            vouchers.into_iter().map(|v| v.id).collect()
        };
        assert_eq!(order(&store), booked);
        let conn = store.connection();
        conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        conn.execute("VACUUM", []).unwrap();
        assert_eq!(order(&store), booked);
        let copy = LedgerStore::open(&path).unwrap();
        copy.connection().execute("VACUUM", []).unwrap();
        assert_eq!(order(&copy), booked);
    }

    #[test]
    fn drafts_changed_after_the_check_are_not_committed_in_a_batch() {
        let (mut store, fy_id) = test_ledger();
        let input = |n| {
            let draft = simple_draft(&fy_id, "MY", n);
            kirja_core::StagedVoucherInput {
                fiscal_year_id: draft.fiscal_year_id,
                series_code: draft.series_code,
                entry_date: draft.entry_date,
                description: draft.description,
                reference: None,
                corrects_voucher_id: None,
                source: None,
                notes: None,
                lines: draft.lines,
            }
        };
        let first = store.create_staged_voucher(input(1)).unwrap();
        store.create_staged_voucher(input(2)).unwrap();
        let mut refused = |change: &dyn Fn(&mut LedgerStore)| {
            let seen = seen_drafts(&store, &fy_id);
            change(&mut store);
            let err = store
                .commit_pending_staged_vouchers(&fy_id, &seen)
                .unwrap_err();
            assert!(matches!(err, StorageError::StagedVouchersChanged), "{err}");
            assert_eq!(store.list_vouchers(&fy_id, None, None).unwrap().len(), 0);
        };
        refused(&|s| {
            s.update_staged_voucher(&first.id, input(3)).unwrap();
        });
        refused(&|s| {
            s.create_staged_voucher(input(4)).unwrap();
        });
        refused(&|s| {
            s.delete_staged_voucher(&first.id).unwrap();
        });
        assert_eq!(commit_all(&mut store, &fy_id).unwrap().committed.len(), 2);
    }

    #[test]
    fn pending_drafts_are_committed_all_or_none() {
        let (mut store, fy_id) = test_ledger();
        let v = store.commit_voucher(simple_draft(&fy_id, "MY", 1)).unwrap();
        let mut stage = |draft: VoucherDraft| {
            let staged = store
                .create_staged_voucher(kirja_core::StagedVoucherInput {
                    fiscal_year_id: draft.fiscal_year_id,
                    series_code: draft.series_code,
                    entry_date: draft.entry_date,
                    description: draft.description,
                    reference: None,
                    corrects_voucher_id: draft.corrects_voucher_id,
                    source: Some("test".into()),
                    notes: None,
                    lines: draft.lines,
                })
                .unwrap();
            store
                .attach_staged_receipt(&staged.id, "a.pdf", ReceiptMimeType::Pdf, b"%PDF-1.4 a")
                .unwrap();
            staged.id
        };
        // The second reversal is refused only because the first one is booked in the same batch.
        let reversal = v.build_reversal_draft(v.entry_date, "KO", None);
        let sale = stage(simple_draft(&fy_id, "MY", 2));
        let first = stage(reversal.clone());
        let second = stage(reversal);

        let err = commit_all(&mut store, &fy_id).unwrap_err();
        assert!(
            matches!(&err, StorageError::BatchVoucherValidation { label, source, .. }
                if matches!(&**source, StorageError::DraftsReverseSameVoucher { voucher, other_draft }
                    if voucher.starts_with(&v.display_number())
                        && ((label.contains(&first) && other_draft.contains(&second))
                            || (label.contains(&second) && other_draft.contains(&first))))),
            "{err}"
        );
        // The number the first reversal had before it was undone.
        assert!(!err.to_string().contains("KO-0001"), "{err}");
        assert_eq!(store.list_vouchers(&fy_id, None, None).unwrap().len(), 1);
        assert!(store.list_fiscal_year_receipts(&fy_id).unwrap().is_empty());
        for id in [&sale, &first, &second] {
            let draft = store.get_staged_voucher(id).unwrap();
            assert_eq!(draft.status, kirja_core::StagedVoucherStatus::Pending);
        }

        store.delete_staged_voucher(&second).unwrap();
        let done = commit_all(&mut store, &fy_id).unwrap();
        assert_eq!((done.committed.len(), done.skipped.len()), (2, 0));
        assert_eq!(store.list_fiscal_year_receipts(&fy_id).unwrap().len(), 2);

        // Drafts for the original and for its booked reversal: only booked vouchers are named.
        let booked = done
            .committed
            .iter()
            .find(|(id, _)| *id == first)
            .map(|(_, v)| v.clone())
            .unwrap();
        for draft in [
            booked.build_reversal_draft(v.entry_date, "KO", None),
            v.build_reversal_draft(v.entry_date.succ_opt().unwrap(), "KO", None),
        ] {
            store
                .create_staged_voucher(kirja_core::StagedVoucherInput {
                    fiscal_year_id: draft.fiscal_year_id,
                    series_code: draft.series_code,
                    entry_date: draft.entry_date,
                    description: draft.description,
                    reference: None,
                    corrects_voucher_id: draft.corrects_voucher_id,
                    source: None,
                    notes: None,
                    lines: draft.lines,
                })
                .unwrap();
        }
        let err = commit_all(&mut store, &fy_id).unwrap_err();
        assert!(
            err.to_string().contains("viimeinen tosite KO-0001"),
            "{err}"
        );
        assert!(!err.to_string().contains("KO-0002"), "{err}");
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn a_lock_is_not_passed_through_an_overlapping_fiscal_year() {
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        for lock_year in [true, false] {
            let (mut store, fy_id) = test_ledger();
            let v = store.commit_voucher(simple_draft(&fy_id, "MY", 5)).unwrap();
            // Older versions accepted overlapping years.
            store
                .connection()
                .execute(
                    "INSERT INTO fiscal_years (id, name, start_date, end_date, status, locked_at)
                     VALUES ('fy-overlap', 'Vanha', '2026-03-01', '2027-02-28', 'open', NULL)",
                    [],
                )
                .unwrap();
            if lock_year {
                store.lock_fiscal_year(&fy_id).unwrap();
            } else {
                store
                    .lock_vat_period(&fy_id, day("2026-03-01"), day("2026-03-31"))
                    .unwrap();
            }
            let err = store
                .reverse_voucher(&v.id, v.entry_date, None, None)
                .unwrap_err();
            assert_eq!(
                lock_year,
                matches!(err, StorageError::ReversalInLockedFiscalYear { .. }),
                "{err}"
            );
            assert_eq!(
                !lock_year,
                matches!(err, StorageError::ReversalInLockedVatPeriod { .. }),
                "{err}"
            );
            let (date, year) = if lock_year {
                ("2027-01-01", "fy-overlap")
            } else {
                ("2026-04-01", fy_id.as_str())
            };
            let suggested = store.suggest_reversal_date(&v.id).unwrap().date;
            assert_eq!(suggested, Some(day(date)));
            let rev = store.reverse_voucher(&v.id, day(date), None, None).unwrap();
            assert_eq!(rev.fiscal_year_id, year);
        }
    }

    #[test]
    fn a_long_chain_of_reversals_is_followed_to_its_end() {
        let (mut store, fy_id) = test_ledger();
        let v = store.commit_voucher(simple_draft(&fy_id, "MY", 1)).unwrap();
        let mut last = v.clone();
        for _ in 0..102 {
            let mut draft = last.build_reversal_draft(v.entry_date, "KO", None);
            draft.description = "Peruutus".into();
            last = store.commit_voucher(draft).unwrap();
        }
        let err = store
            .reverse_voucher(&v.id, v.entry_date, None, None)
            .unwrap_err();
        assert!(
            matches!(&err, StorageError::AlreadyReversed { last_in_chain, .. }
                if last_in_chain.as_ref().unwrap().starts_with(&last.display_number())),
            "{err}"
        );
    }

    #[test]
    fn a_reversal_with_split_lines_counts_as_the_only_one() {
        let (mut store, fy_id) = test_ledger();
        let v = store.commit_voucher(simple_draft(&fy_id, "MY", 1)).unwrap();
        let mut split = v.build_reversal_draft(v.entry_date, "KO", None);
        let mut part = split.lines[0].clone();
        split.lines[0].amount = dec("6.00");
        part.amount = dec("4.00");
        split.lines.push(part);
        store.commit_voucher(split.clone()).unwrap();
        for err in [
            store
                .reverse_voucher(&v.id, v.entry_date, None, None)
                .unwrap_err(),
            store.commit_voucher(split).unwrap_err(),
        ] {
            assert!(matches!(err, StorageError::AlreadyReversed { .. }), "{err}");
        }
    }

    #[test]
    fn two_reversals_of_a_voucher_in_one_batch_are_refused() {
        let (mut store, fy_id) = test_ledger();
        let v = store.commit_voucher(simple_draft(&fy_id, "MY", 1)).unwrap();
        let rev = v.build_reversal_draft(v.entry_date, "KO", None);
        assert!(matches!(
            store
                .commit_vouchers_batch(vec![rev.clone(), rev])
                .unwrap_err(),
            StorageError::AlreadyReversed { .. }
        ));
        assert_eq!(store.list_vouchers(&fy_id, None, None).unwrap().len(), 1);
    }

    #[test]
    fn ledgers_with_repeated_reversals_still_work() {
        let (mut store, fy_id) = test_ledger();
        let v = store.commit_voucher(simple_draft(&fy_id, "MY", 1)).unwrap();
        store
            .reverse_voucher(&v.id, v.entry_date, None, None)
            .unwrap();
        // What an earlier version could book.
        store
            .connection()
            .execute_batch(&format!(
                "INSERT INTO vouchers (id, fiscal_year_id, series_code, voucher_number, entry_date, description, corrects_voucher_id, committed_at, line_count)
                 SELECT 'v-old', fiscal_year_id, series_code, 2, entry_date, description, corrects_voucher_id, committed_at, line_count
                 FROM vouchers WHERE corrects_voucher_id = '{id}';
                 INSERT INTO voucher_lines (id, voucher_id, line_no, account_code, side, amount)
                 SELECT 'old-' || l.line_no, 'v-old', l.line_no, l.account_code, l.side, l.amount
                 FROM voucher_lines l JOIN vouchers r ON r.id = l.voucher_id
                 WHERE r.corrects_voucher_id = '{id}' AND r.id <> 'v-old';",
                id = v.id
            ))
            .unwrap();
        assert!(store.verify_integrity().unwrap().ok);
        // No voucher is named as the one to correct, also when one of the reversals is cancelled.
        let refused = |s: &mut LedgerStore| {
            let err = s
                .reverse_voucher(&v.id, v.entry_date, None, None)
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    StorageError::AlreadyReversed {
                        last_in_chain: None,
                        ..
                    }
                ),
                "{err}"
            );
            assert!(err.to_string().contains("Peruutuksia on useita"), "{err}");
        };
        refused(&mut store);
        // The extra reversal can be reversed.
        store
            .reverse_voucher("v-old", v.entry_date, None, None)
            .unwrap();
        refused(&mut store);
        assert!(store.verify_integrity().unwrap().ok);
    }

    fn capture(id: u128, date: &str) -> kirja_capture::Capture {
        kirja_capture::Capture {
            id: uuid::Uuid::from_u128(id),
            captured_at: chrono::DateTime::parse_from_rfc3339(&format!("{date}T12:00:00+02:00"))
                .unwrap(),
            date: None,
            amount: Some(dec("12.50")),
            description: Some("Työkaluja".into()),
            note: None,
            trip: None,
            receipts: vec![
                kirja_capture::CapturedReceipt::new("a.pdf", b"%PDF-1.4 a".to_vec()).unwrap(),
                kirja_capture::CapturedReceipt::new("b.pdf", b"%PDF-1.4 b".to_vec()).unwrap(),
            ],
        }
    }

    fn imported(outcome: CaptureImportOutcome) -> kirja_core::StagedVoucher {
        match outcome {
            CaptureImportOutcome::Imported(d) => *d,
            other => panic!("expected an import, got {other:?}"),
        }
    }

    #[test]
    fn capture_import_is_idempotent_and_can_be_repeated_after_deleting_the_draft() {
        let (mut store, fy_id) = test_ledger();
        let c = capture(1, "2026-03-01");
        let draft = imported(store.import_capture(&c).unwrap());
        assert_eq!(draft.fiscal_year_id, fy_id);
        assert_eq!(draft.notes.as_deref(), Some("Kuitin summa: 12,50 €"));
        assert_eq!(
            store.list_staged_voucher_receipts(&draft.id).unwrap().len(),
            2
        );

        assert_eq!(
            store.import_capture(&c).unwrap(),
            CaptureImportOutcome::AlreadyImported {
                staged_voucher_id: draft.id.clone()
            }
        );
        assert_eq!(store.list_staged_vouchers(None, None).unwrap().len(), 1);

        store.delete_staged_voucher(&draft.id).unwrap();
        imported(store.import_capture(&c).unwrap());
    }

    #[test]
    fn capture_draft_cannot_be_committed_before_it_has_lines() {
        let (mut store, fy_id) = test_ledger();
        let c = capture(1, "2026-03-01");
        let draft = imported(store.import_capture(&c).unwrap());
        assert!(matches!(
            store.validate_staged_voucher(&draft),
            Err(StorageError::CaptureDraftWithoutLines(_))
        ));
        assert!(matches!(
            store.commit_staged_voucher(&draft.id),
            Err(StorageError::CaptureDraftWithoutLines(_))
        ));
        assert!(store.list_vouchers(&fy_id, None, None).unwrap().is_empty());

        let mut input = c.to_staged_input(&fy_id, &draft.series_code);
        input.lines = vec![
            VoucherLineDraft::debit("4000", dec("12.50")),
            VoucherLineDraft::credit("1910", dec("12.50")),
        ];
        let draft = store.update_staged_voucher(&draft.id, input).unwrap();
        store.validate_staged_voucher(&draft).unwrap();
        let voucher = store.commit_staged_voucher(&draft.id).unwrap();
        assert_eq!(store.list_voucher_receipts(&voucher.id).unwrap().len(), 2);

        // A booked package stays known, also once its year is locked.
        store.lock_fiscal_year(&fy_id).unwrap();
        assert!(matches!(
            store.import_capture(&c).unwrap(),
            CaptureImportOutcome::AlreadyImported { .. }
        ));
        assert!(store.verify_integrity().unwrap().ok);

        // A deliberate memo draft without lines is still allowed.
        let (mut store, fy_id) = test_ledger();
        let memo = store
            .create_staged_voucher(c.to_staged_input(&fy_id, "MU"))
            .unwrap();
        store.commit_staged_voucher(&memo.id).unwrap();
    }

    #[test]
    fn older_versions_cannot_commit_a_capture_draft_without_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let c = capture(1, "2026-03-01");
        let draft = imported(store.import_capture(&c).unwrap());
        let memo = store
            .create_staged_voucher(c.to_staged_input(&draft.fiscal_year_id, "MU"))
            .unwrap();
        drop(store);

        // The older version read the draft before these lines were saved, and books it empty.
        let mut store = LedgerStore::open(&path).unwrap();
        let mut input = c.to_staged_input(&draft.fiscal_year_id, "MU");
        input.lines = vec![
            VoucherLineDraft::debit("4000", dec("12.50")),
            VoucherLineDraft::credit("1910", dec("12.50")),
        ];
        store.update_staged_voucher(&draft.id, input).unwrap();
        let empty = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: draft.fiscal_year_id.clone(),
                series_code: draft.series_code.clone(),
                entry_date: draft.entry_date,
                description: "Tyhjä".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![],
            })
            .unwrap();
        drop(store);

        // What every version runs last when it commits a draft.
        let conn = rusqlite::Connection::open(&path).unwrap();
        let commit = |id: &str| {
            conn.execute(
                "UPDATE staged_vouchers SET status = 'committed', committed_voucher_id = ?2
                 WHERE id = ?1",
                [id, &empty.id],
            )
        };
        let err = commit(&draft.id).unwrap_err().to_string();
        assert!(err.contains("needs posting lines"), "{err}");
        commit(&memo.id).unwrap();

        // Writable open refuses a ledger whose guard trigger was removed, while read-only
        // diagnostic open still inspects it and reports the missing trigger.
        conn.execute_batch("DROP TRIGGER trg_staged_vouchers_capture_needs_lines")
            .unwrap();
        assert!(LedgerStore::open(&path).is_err());
        let report = LedgerStore::open_read_only(&path)
            .unwrap()
            .verify_integrity()
            .unwrap();
        assert_eq!(report.issues.len(), 1, "{:?}", report.issues);
        assert_eq!(report.issues[0].check, "draft_triggers");
    }

    #[test]
    fn commit_books_a_correction_saved_while_it_waited_for_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let c = capture(1, "2026-03-01");
        let draft = imported(store.import_capture(&c).unwrap());
        let mut input = c.to_staged_input(&draft.fiscal_year_id, "MU");
        input.lines = vec![
            VoucherLineDraft::debit("4000", dec("12.50")),
            VoucherLineDraft::credit("1910", dec("12.50")),
        ];
        store.update_staged_voucher(&draft.id, input).unwrap();

        // Another process has the lock and is saving a corrected amount.
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let id = draft.id.clone();
        let commit = std::thread::spawn(move || store.commit_staged_voucher(&id).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(300));
        other
            .execute(
                "UPDATE staged_voucher_lines SET amount = '99.00' WHERE staged_voucher_id = ?1",
                [&draft.id],
            )
            .unwrap();
        other.execute_batch("COMMIT").unwrap();

        assert_eq!(commit.join().unwrap().total_debit(), dec("99.00"));
    }

    #[test]
    fn capture_outside_open_fiscal_years_is_refused_without_side_effects() {
        let (mut store, fy_id) = test_ledger();
        assert!(matches!(
            store.import_capture(&capture(1, "2027-01-01")),
            Err(StorageError::NoOpenFiscalYear(_))
        ));
        store.lock_fiscal_year(&fy_id).unwrap();
        assert!(matches!(
            store.import_capture(&capture(1, "2026-12-31")),
            Err(StorageError::NoOpenFiscalYear(_))
        ));
        assert!(store.list_staged_vouchers(None, None).unwrap().is_empty());
    }

    #[test]
    fn two_programs_can_upgrade_a_v12_ledger_at_once() {
        let dir = tempfile::tempdir().unwrap();
        for round in 0..10 {
            let path = dir.path().join(format!("v12-{round}.kirja"));
            drop(
                LedgerStore::create(
                    &path,
                    InitLedgerParams {
                        org_name: "Esimerkki Oy".into(),
                        business_id: None,
                        domicile: None,
                        template: TemplateKind::Liikekirjuri,
                        fiscal_year_name: "2026".into(),
                        fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                        fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                    },
                )
                .unwrap(),
            );
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "DROP TRIGGER {};
                 ALTER TABLE contacts DROP COLUMN vat_id;
                 ALTER TABLE invoices DROP COLUMN buyer_vat_id;
                 ALTER TABLE invoice_lines DROP COLUMN reverse_charge;
                 ALTER TABLE invoice_lines DROP COLUMN vat_reason;
                 ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_at;
                 ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_after;
                 ALTER TABLE invoices DROP COLUMN marked_paid_at;
                 DELETE FROM schema_migrations WHERE version >= 13;",
                crate::migrations::INVOICE_V13_TRIGGER_DEF.0
            ))
            .unwrap();
            drop(conn);
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| {
                        start.wait();
                        LedgerStore::open(&path).unwrap();
                    });
                }
            });
            let store = LedgerStore::open(&path).unwrap();
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn upgrades_a_v9_ledger_to_accept_captures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v9.kirja");
        drop(
            LedgerStore::create(
                &path,
                InitLedgerParams {
                    org_name: "Esimerkki Oy".into(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Liikekirjuri,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap(),
        );
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TRIGGER trg_staged_vouchers_capture_needs_lines;
             DROP TRIGGER trg_invoices_issued_no_downgrade;
             DROP TABLE capture_imports;
             DELETE FROM schema_migrations WHERE version >= 10;",
        )
        .unwrap();
        drop(conn);

        // Read-only connections do not migrate, and must still validate drafts.
        let ro = LedgerStore::open_read_only(&path).unwrap();
        let mut memo = imported(
            test_ledger()
                .0
                .import_capture(&capture(1, "2026-03-01"))
                .unwrap(),
        );
        memo.fiscal_year_id = ro.list_fiscal_years().unwrap()[0].id.clone();
        ro.validate_staged_voucher(&memo).unwrap();
        assert!(ro.verify_integrity().unwrap().ok);
        drop(ro);

        let mut store = LedgerStore::open(&path).unwrap();
        imported(store.import_capture(&capture(1, "2026-03-01")).unwrap());
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn finalized_invoice_cannot_be_downgraded_or_mutated_and_v11_upgrade_is_verified() {
        use kirja_core::{
            ContactInput, InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLineInput,
            ReferenceFormat,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inv_imm.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: Some("1234567-1".into()),
                domicile: Some("Helsinki".into()),
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();

        let contact = store
            .create_contact(&ContactInput {
                name: "Asiakas Oy".into(),
                business_id: None,
                street_address: None,
                postal_code: None,
                city: None,
                country: None,
                email: None,
                phone: None,
                reference_note: None,
                payment_terms_days: Some(14),
                einvoice_address: None,
                einvoice_operator: None,
                vat_id: None,
            })
            .unwrap();

        let issue = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let due = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let draft = store
            .create_invoice(&InvoiceInput {
                fiscal_year_id: fy_id,
                invoice_number: None,
                kind: InvoiceKind::Invoice,
                language: kirja_core::InvoiceLanguage::Fi,
                credits_invoice_id: None,
                contact_id: Some(contact.id.clone()),
                buyer_name: contact.name.clone(),
                buyer_business_id: None,
                buyer_vat_id: None,
                buyer_address: None,
                buyer_postal_code: None,
                buyer_city: None,
                buyer_country: None,
                buyer_email: None,
                issue_date: issue,
                due_date: due,
                delivery_date: None,
                payment_terms_days: 14,
                late_interest_pct: None,
                our_reference: None,
                your_reference: None,
                reference_format: ReferenceFormat::Finnish,
                reference_number: None,
                receivable_account_code: "1701".into(),
                notes: None,
                lines: vec![InvoiceLineInput {
                    description: "Konsultointi".into(),
                    quantity: dec("1"),
                    unit: "kpl".into(),
                    unit_price_net: dec("100.00"),
                    vat_code: Some("ALV255".into()),
                    vat_rate: dec("25.5"),
                    account_code: "3000".into(),
                }],
            })
            .unwrap();

        let finalized = store
            .finalize_invoice(&draft.id, InvoiceBookingMode::CommitVoucher, None)
            .unwrap();
        let inv_id = finalized.invoice.id.clone();
        drop(store);

        // Raw SQL attempts to downgrade status or mutate immutable columns must ABORT.
        let conn = rusqlite::Connection::open(&path).unwrap();
        for sql in [
            "UPDATE invoices SET status = 'draft' WHERE id = ?1",
            "UPDATE invoices SET total_gross = '1.00' WHERE id = ?1",
            "UPDATE invoices SET buyer_name = 'Tampered' WHERE id = ?1",
            "UPDATE invoices SET reference_number = '99999' WHERE id = ?1",
            "UPDATE invoices SET issue_date = '2026-01-01' WHERE id = ?1",
            "UPDATE invoices SET voucher_id = 'forged' WHERE id = ?1",
        ] {
            assert!(
                conn.execute(sql, [&inv_id]).is_err(),
                "expected trigger abort for: {sql}"
            );
        }
        drop(conn);

        // Legitimate operations still work: contact deletion (ON DELETE SET NULL) and marking paid.
        let mut store = LedgerStore::open(&path).unwrap();
        store.delete_contact(&contact.id).unwrap();
        store
            .record_invoice_payment(&inv_id, due, Some("1910"), true, None)
            .unwrap();
        assert!(store.verify_integrity().unwrap().ok);
        drop(store);

        // A paid invoice cannot be reverted to 'issued' or 'draft'.
        let conn = rusqlite::Connection::open(&path).unwrap();
        assert!(conn
            .execute(
                "UPDATE invoices SET status = 'issued' WHERE id = ?1",
                [&inv_id]
            )
            .is_err());

        // Simulate a v10 ledger upgraded to v11: migration installs the trigger cleanly.
        conn.execute_batch(
            "DROP TRIGGER trg_invoices_issued_no_downgrade;
             DELETE FROM schema_migrations WHERE version >= 11;",
        )
        .unwrap();
        drop(conn);

        let store = LedgerStore::open(&path).unwrap();
        assert!(store.verify_integrity().unwrap().ok);
        drop(store);

        // Dropping the v11 finalized-invoice trigger causes writable open to refuse the ledger,
        // while read-only open still diagnoses it via verify_integrity.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("DROP TRIGGER trg_invoices_issued_no_downgrade;")
            .unwrap();
        drop(conn);

        assert!(LedgerStore::open(&path).is_err());
        let report = LedgerStore::open_read_only(&path)
            .unwrap()
            .verify_integrity()
            .unwrap();
        assert!(!report.ok);
        assert!(
            report.issues.iter().any(|i| i.check == "invoice_triggers"),
            "expected invoice_triggers issue, got {:?}",
            report.issues
        );
    }

    #[test]
    fn rejects_rogue_triggers_and_views_on_open_and_reports_in_read_only_integrity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rogue.kirja");
        drop(
            LedgerStore::create(
                &path,
                InitLedgerParams {
                    org_name: "Esimerkki Oy".into(),
                    business_id: None,
                    domicile: None,
                    template: TemplateKind::Liikekirjuri,
                    fiscal_year_name: "2026".into(),
                    fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                },
            )
            .unwrap(),
        );

        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER trg_evil AFTER INSERT ON staged_vouchers BEGIN SELECT 1; END;
             CREATE VIEW v_evil AS SELECT 1 AS x;",
        )
        .unwrap();
        drop(conn);

        // Normal read-write open refuses to run migrations or queries against rogue schema objects.
        assert!(LedgerStore::open(&path).is_err());

        // Forensic read-only inspection still opens and reports both rogue objects.
        assert!(LedgerStore::open_read_only(&path).is_err());
        let ro = LedgerStore::open_for_check(&path).unwrap();
        let report = ro.verify_integrity().unwrap();
        assert!(!report.ok);
        let schema_issues: Vec<_> = report
            .issues
            .iter()
            .filter(|i| i.check == "unexpected_schema_objects")
            .collect();
        // The third one says that the rest was not checked.
        assert_eq!(schema_issues.len(), 3, "{:?}", report.issues);
        for message in [
            "Tiedostossa on ylimääräinen näkymä 'v_evil'.",
            "Tiedoston herätin 'trg_evil' on ylimääräinen, tai sitä on muutettu.",
            "Muuta kirjanpitoa ei tarkistettu, koska sitä ei ole turvallista lukea.",
        ] {
            assert!(
                schema_issues.iter().any(|i| i.message == message),
                "{schema_issues:?}"
            );
        }
    }

    #[test]
    fn a_ledger_of_an_earlier_version_cannot_have_a_trigger_with_the_name_of_a_later_one() {
        for (since, name) in [
            (4, "trg_invoices_issued_no_delete"),
            (10, "trg_staged_vouchers_capture_needs_lines"),
            (11, "trg_invoices_issued_no_downgrade"),
            (17, "trg_vouchers_no_replace"),
        ] {
            let (store, _) = test_ledger();
            let change = |sql: &str| store.connection().execute_batch(sql).unwrap();
            let is_reported = || {
                let issues = store.verify_integrity().unwrap().issues;
                issues.iter().any(|i| i.message.contains(name))
            };
            change(&format!(
                "DELETE FROM schema_migrations WHERE version >= {since}; DROP TRIGGER {name};"
            ));
            assert!(!is_reported(), "{name}");
            change(&format!(
                "CREATE TRIGGER {name} BEFORE INSERT ON vouchers BEGIN SELECT 1; END;"
            ));
            assert!(is_reported(), "{name}");
        }
    }

    #[test]
    fn the_check_tells_problems_in_finnish() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let sale = book(&mut store, &id).unwrap().voucher.unwrap();
        store
            .connection()
            .execute_batch(
                "DROP TRIGGER trg_voucher_lines_no_update;
                 DROP TRIGGER trg_vouchers_no_update;
                 UPDATE voucher_lines SET amount = '125.40' WHERE amount = '125.50';
                 UPDATE vouchers SET entry_date = '2027-01-02';",
            )
            .unwrap();
        let report = store.verify_integrity().unwrap();
        let number = sale.display_number();
        for (check, message) in [
            (
                "immutability_triggers",
                "Kirjausten muuttamisen estävä suojaus 'trg_vouchers_no_update' puuttuu.".into(),
            ),
            (
                "double_entry_zero_sum",
                format!("Tosite {number} ei täsmää: debet on 125,40 € ja kredit 125,50 €."),
            ),
            (
                "fiscal_year_bounds",
                format!(
                    "Tositteen {number} päivä 2.1.2027 ei ole tilikaudella 1.1.2026–31.12.2026."
                ),
            ),
        ] {
            assert!(
                report
                    .issues
                    .iter()
                    .any(|i| i.check == check && i.message == message),
                "{message}: {:?}",
                report.issues
            );
        }
    }

    #[test]
    fn an_endless_view_in_place_of_a_table_is_refused_and_never_read() {
        let view = |table: &str| {
            format!(
                "DROP TABLE {table};
                 CREATE VIEW {table} AS WITH RECURSIVE c(version) AS
                     (SELECT 1 UNION ALL SELECT version + 1 FROM c) SELECT version FROM c;"
            )
        };
        let virtual_table = "DROP TABLE schema_migrations;
             CREATE VIRTUAL TABLE schema_migrations USING fts5(version);";
        let disguised = format!(
            "{virtual_table} PRAGMA writable_schema = ON;
             UPDATE sqlite_master SET sql = replace(sql, 'CREATE VIRTUAL', 'CREATE /**/ VIRTUAL');"
        );
        for (name, sql) in [
            ("versio", view("schema_migrations")),
            ("tilit", view("accounts")),
            ("virtuaali", virtual_table.to_string()),
            ("kommentti", disguised),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("rogue.kirja");
            let init = InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: date("2026-01-01"),
                fiscal_year_end: date("2026-12-31"),
            };
            drop(LedgerStore::create(&path, init).unwrap());
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(&format!("PRAGMA foreign_keys = OFF; {sql}"))
                .unwrap();
            drop(conn);

            // On another thread, so that the test fails instead of hanging.
            let (done, result) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let is_refused = LedgerStore::open(&path).is_err()
                    && LedgerStore::open_read_only(&path).is_err();
                let store = LedgerStore::open_for_check(&path).unwrap();
                let is_reported = store
                    .verify_integrity()
                    .unwrap()
                    .issues
                    .iter()
                    .any(|i| i.check == "unexpected_schema_objects");
                let differences = store.opening_differences();
                let _ = done.send((is_refused, is_reported, differences.is_err()));
            });
            let result = result.recv_timeout(std::time::Duration::from_secs(20));
            assert_eq!(result, Ok((true, true, true)), "{name}");
        }
    }

    #[test]
    fn rejects_oversized_staged_receipt_blob_before_reading_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge_blob.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
        let draft = store
            .create_staged_voucher(kirja_core::StagedVoucherInput {
                fiscal_year_id: fy_id,
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                description: "Blob test".into(),
                reference: None,
                corrects_voucher_id: None,
                source: Some("manual".into()),
                notes: None,
                lines: vec![
                    VoucherLineDraft::debit("4000", dec("10.00")),
                    VoucherLineDraft::credit("1910", dec("10.00")),
                ],
            })
            .unwrap();
        drop(store);

        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO staged_voucher_receipts (id, staged_voucher_id, filename, mime_type, sha256_hex, byte_size, content, attached_at)
             VALUES ('sr-huge', ?1, 'huge.pdf', 'application/pdf', '0000', ?2, zeroblob(?2), '2026-02-01T00:00:00Z')",
            rusqlite::params![draft.id, (kirja_core::MAX_RECEIPT_BYTES + 1) as i64],
        )
        .unwrap();
        drop(conn);

        let store = LedgerStore::open(&path).unwrap();
        let err = store.get_staged_receipt("sr-huge").unwrap_err();
        assert!(
            err.to_string().contains("maximum allowed size"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn verify_integrity_checks_every_receipt_row_even_with_duplicate_ids_and_rejects_huge_invoice_totals(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dup_receipts.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();
        let v = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                description: "Receipt test".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("4000", dec("10.00")),
                    VoucherLineDraft::credit("1910", dec("10.00")),
                ],
            })
            .unwrap();
        drop(store);

        // Simulate an external tampered SQLite file where `receipts` lacks a PRIMARY KEY
        // and referencing tables omit the FK to `receipts`, containing two rows with the same id:
        // first valid, second corrupted.
        let conn = rusqlite::Connection::open(&path).unwrap();
        let good_pdf = b"%PDF-1.4\n%%EOF\n";
        let bad_pdf = b"%PDF-1.4\nTAMPERED\n";
        let good_hash = crate::compute_sha256_hex(good_pdf);
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE invoice_lines;
             DROP TABLE invoices;
             DROP TABLE voucher_receipts;
             DROP TABLE receipts;
             CREATE TABLE receipts (
                 id TEXT NOT NULL,
                 filename TEXT NOT NULL,
                 mime_type TEXT NOT NULL,
                 sha256_hex TEXT NOT NULL,
                 byte_size INTEGER NOT NULL,
                 content BLOB NOT NULL,
                 uploaded_at TEXT NOT NULL
             );
             CREATE TABLE voucher_receipts (
                 voucher_id TEXT NOT NULL REFERENCES vouchers(id),
                 receipt_id TEXT NOT NULL,
                 attached_at TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO receipts VALUES ('dup-1', 'a.pdf', 'application/pdf', ?1, ?2, ?3, '2026-02-01T00:00:00Z')",
            rusqlite::params![good_hash, good_pdf.len() as i64, good_pdf.as_slice()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO receipts VALUES ('dup-1', 'b.pdf', 'application/pdf', ?1, ?2, ?3, '2026-02-01T00:00:00Z')",
            rusqlite::params![good_hash, bad_pdf.len() as i64, bad_pdf.as_slice()],
        )
        .unwrap();
        let _ = v;
        drop(conn);

        let ro = LedgerStore::open_read_only(&path).unwrap();
        let report = ro.verify_integrity().unwrap();
        assert!(!report.ok);
        assert!(
            report.issues.iter().any(|i| i.check == "receipt_sha256"),
            "expected SHA-256 mismatch on second duplicate row, got {:?}",
            report.issues
        );
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.check == "receipt_duplicate_id"),
            "expected duplicate receipt id issue, got {:?}",
            report.issues
        );
        drop(ro);

        // Also reject a tampered `receipts` table with an explicit shadowing `rowid` column.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE receipts;
             CREATE TABLE receipts (
                 rowid INTEGER NOT NULL,
                 id TEXT NOT NULL,
                 filename TEXT NOT NULL,
                 mime_type TEXT NOT NULL,
                 sha256_hex TEXT NOT NULL,
                 byte_size INTEGER NOT NULL,
                 content BLOB NOT NULL,
                 uploaded_at TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO receipts VALUES (1, 'r-1', 'a.pdf', 'application/pdf', ?1, ?2, ?3, '2026-02-01T00:00:00Z')",
            rusqlite::params![good_hash, good_pdf.len() as i64, good_pdf.as_slice()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO receipts VALUES (1, 'r-2', 'b.pdf', 'application/pdf', ?1, ?2, ?3, '2026-02-01T00:00:00Z')",
            rusqlite::params![good_hash, bad_pdf.len() as i64, bad_pdf.as_slice()],
        )
        .unwrap();
        drop(conn);

        let ro = LedgerStore::open_read_only(&path).unwrap();
        let report = ro.verify_integrity().unwrap();
        assert!(!report.ok);
        assert!(
            report.issues.iter().any(|i| i.check == "receipt_schema"),
            "expected shadowed rowid schema issue, got {:?}",
            report.issues
        );
        drop(ro);

        // Also reject a generated virtual `rowid` column (omitted by PRAGMA table_info, caught
        // by PRAGMA table_xinfo).
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE receipts;
             CREATE TABLE receipts (
                 rowid INTEGER GENERATED ALWAYS AS (1) VIRTUAL,
                 id TEXT NOT NULL,
                 filename TEXT NOT NULL,
                 mime_type TEXT NOT NULL,
                 sha256_hex TEXT NOT NULL,
                 byte_size INTEGER NOT NULL,
                 content BLOB NOT NULL,
                 uploaded_at TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO receipts (id, filename, mime_type, sha256_hex, byte_size, content, uploaded_at)
             VALUES ('g-1', 'a.pdf', 'application/pdf', ?1, ?2, ?3, '2026-02-01T00:00:00Z')",
            rusqlite::params![good_hash, good_pdf.len() as i64, good_pdf.as_slice()],
        )
        .unwrap();
        drop(conn);

        let ro = LedgerStore::open_read_only(&path).unwrap();
        let report = ro.verify_integrity().unwrap();
        assert!(!report.ok);
        assert!(
            report.issues.iter().any(|i| i.check == "receipt_schema"),
            "expected generated shadowed rowid schema issue, got {:?}",
            report.issues
        );
        drop(ro);

        // Existing representable invoice totals (even > MAX_EUR_AMOUNT from prior versions) still
        // load cleanly, while overflowing sums return ArithmeticOverflow instead of silently capping.
        let path2 = dir.path().join("huge_inv.kirja");
        let store2 = LedgerStore::create(
            &path2,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let fy2 = store2.list_fiscal_years().unwrap()[0].id.clone();
        drop(store2);

        let conn = rusqlite::Connection::open(&path2).unwrap();
        for (id, num, ref_no) in [("inv-max-1", 9998, "99984"), ("inv-max-2", 9999, "99997")] {
            conn.execute(
                "INSERT INTO invoices (
                    id, fiscal_year_id, invoice_number, status, kind, buyer_name,
                    issue_date, due_date, payment_terms_days, reference_format, reference_number,
                    receivable_account_code, subtotal_net, total_vat, total_gross, created_at, updated_at, language
                 ) VALUES (
                    ?1, ?2, ?3, 'issued', 'invoice', 'Tampered',
                    '2026-02-01', '2026-02-15', 14, 'finnish', ?4,
                    '1701', ?5, '0.00', ?5, '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z', 'fi'
                 )",
                rusqlite::params![id, fy2, num, ref_no, Decimal::MAX.to_string()],
            )
            .unwrap();
        }
        drop(conn);

        let ro = LedgerStore::open_read_only(&path2).unwrap();
        assert_eq!(ro.list_invoices(Some(&fy2), None).unwrap().len(), 2);
        assert!(matches!(
            ro.receivables_summary(Some(&fy2), NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()),
            Err(StorageError::Domain(
                kirja_core::DomainError::ArithmeticOverflow
            ))
        ));
    }

    fn line(net: &str, vat_rate: &str) -> kirja_core::InvoiceLineInput {
        kirja_core::InvoiceLineInput {
            description: "Työ".into(),
            quantity: dec("1"),
            unit: "kpl".into(),
            unit_price_net: dec(net),
            vat_code: (vat_rate == "0").then(|| "ALV0".into()),
            vat_rate: dec(vat_rate),
            account_code: "3000".into(),
        }
    }

    fn sales_input(fy_id: &str, lines: Vec<kirja_core::InvoiceLineInput>) -> InvoiceInput {
        let date = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        InvoiceInput {
            fiscal_year_id: fy_id.into(),
            invoice_number: None,
            kind: InvoiceKind::Invoice,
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
            issue_date: date,
            due_date: date,
            delivery_date: None,
            payment_terms_days: 0,
            late_interest_pct: None,
            our_reference: None,
            your_reference: None,
            reference_format: kirja_core::ReferenceFormat::Finnish,
            reference_number: None,
            receivable_account_code: "1701".into(),
            notes: None,
            lines,
        }
    }

    fn issue(store: &mut LedgerStore, input: &InvoiceInput) -> Invoice {
        let id = store.create_invoice(input).unwrap().id;
        store
            .finalize_invoice(&id, InvoiceBookingMode::CommitVoucher, None)
            .unwrap()
            .invoice
    }

    /// Credit note drafts of `original`, all made before any of them is finalized.
    fn credit_drafts(
        store: &mut LedgerStore,
        original: &Invoice,
        drafts: Vec<Vec<kirja_core::InvoiceLineInput>>,
    ) -> Vec<String> {
        drafts
            .into_iter()
            .map(|lines| {
                let mut input = original.build_credit_note_input(original.issue_date, None);
                input.lines = lines;
                store.create_invoice(&input).unwrap().id
            })
            .collect()
    }

    fn book(store: &mut LedgerStore, id: &str) -> Result<FinalizedInvoice, StorageError> {
        store.finalize_invoice(id, InvoiceBookingMode::CommitVoucher, None)
    }

    #[test]
    fn invoice_is_credited_only_once() {
        let (mut store, fy) = test_ledger();
        // A paid invoice has the same limit as an open one.
        for pay in [false, true] {
            let inv = issue(&mut store, &sales_input(&fy, vec![line("2000.00", "25.5")]));
            if pay {
                store.mark_invoice_paid(&inv.id, inv.issue_date).unwrap();
            }
            let first = store
                .create_credit_note_draft(&inv.id, inv.issue_date, None)
                .unwrap();
            let second = store
                .create_credit_note_draft(&inv.id, inv.issue_date, None)
                .unwrap();
            assert_eq!(
                store.invoice_credits(&inv.id).unwrap().left_gross,
                dec("2510.00")
            );
            book(&mut store, &first.id).unwrap();
            let vouchers = store.list_vouchers(&fy, None, None).unwrap().len();
            for mode in [
                InvoiceBookingMode::CommitVoucher,
                InvoiceBookingMode::StageVoucher,
                InvoiceBookingMode::None,
            ] {
                let err = store.finalize_invoice(&second.id, mode, None).unwrap_err();
                assert_eq!(
                    err.to_string(),
                    format!(
                        "Lasku #{} on jo hyvitetty kokonaan. Poista tämä hyvityslaskun luonnos.",
                        inv.invoice_number
                    )
                );
            }
            // Nothing was booked, and the draft can still be edited or deleted.
            assert_eq!(
                store.list_vouchers(&fy, None, None).unwrap().len(),
                vouchers
            );
            assert!(store.list_staged_vouchers(None, None).unwrap().is_empty());
            assert_eq!(
                store.get_invoice(&second.id).unwrap().status,
                InvoiceStatus::Draft
            );
            store.delete_invoice(&second.id).unwrap();
            let credits = store.invoice_credits(&inv.id).unwrap();
            assert_eq!(credits.credited_gross, dec("2510.00"));
            assert_eq!(credits.left_gross, dec("0.00"));
        }
    }

    #[test]
    fn an_invoice_draft_is_finalized_only_as_it_was_seen() {
        let (mut store, fy) = test_ledger();
        let changed = |r: Result<(), StorageError>| {
            assert!(
                matches!(r, Err(StorageError::InvoiceDraftChanged(_))),
                "{r:?}"
            );
        };
        let mode = InvoiceBookingMode::CommitVoucher;
        let mut input = sales_input(&fy, vec![line("750.00", "25.5")]);
        let seen = store.create_invoice(&input).unwrap();
        input.notes = Some("Muutettu".into());
        let now = store.update_invoice(&seen.id, &input).unwrap();
        assert!(now.updated_at > seen.updated_at);
        let old = Some(seen.updated_at);
        changed(
            store
                .finalize_invoice_as_seen(&seen, mode, false, None)
                .map(|_| ()),
        );
        changed(
            store
                .update_invoice_if_unchanged(&seen.id, &input, old)
                .map(|_| ()),
        );
        changed(store.delete_invoice_if_unchanged(&seen.id, old));
        assert_eq!(store.get_invoice(&seen.id).unwrap(), now);
        store
            .finalize_invoice_as_seen(&now, mode, false, None)
            .unwrap();

        // Finalizing one credit note changes the VAT of the other, but not its `updated_at`.
        let inv = issue(&mut store, &sales_input(&fy, vec![line("0.33", "25.5")]));
        let ids = credit_drafts(
            &mut store,
            &inv,
            vec![
                vec![line("0.10", "25.5")],
                vec![line("0.10", "25.5")],
                vec![line("0.13", "25.5")],
            ],
        );
        let seen = store.get_invoice(&ids[2]).unwrap();
        for id in &ids[..2] {
            book(&mut store, id).unwrap();
        }
        let now = store.get_invoice(&ids[2]).unwrap();
        assert_eq!(now.updated_at, seen.updated_at);
        assert_ne!(now.total_vat, seen.total_vat);
        changed(
            store
                .finalize_invoice_as_seen(&seen, mode, false, None)
                .map(|_| ()),
        );
        store
            .finalize_invoice_as_seen(&now, mode, false, None)
            .unwrap();
    }

    #[test]
    fn partial_credits_fit_in_what_is_left_of_the_invoice() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("750.00", "25.5")]));
        let ids = credit_drafts(
            &mut store,
            &inv,
            vec![
                vec![line("99999.00", "25.5")],
                vec![line("500.00", "25.5")],
                vec![line("250.01", "25.5")],
            ],
        );
        assert!(matches!(
            book(&mut store, &ids[0]),
            Err(StorageError::CreditExceedsInvoice { .. })
        ));
        book(&mut store, &ids[1]).unwrap();
        assert_eq!(
            book(&mut store, &ids[2]).unwrap_err().to_string(),
            "Laskusta #1001 voi hyvittää enää 313,75 €, mutta hyvityslaskun summa on 313,76 € \
             (sis. ALV). Muokkaa hyvityslaskun luonnosta."
        );
        // The draft is corrected to exactly what is left.
        let mut input = inv.build_credit_note_input(inv.issue_date, None);
        input.lines = vec![line("250.00", "25.5")];
        store.update_invoice(&ids[2], &input).unwrap();
        book(&mut store, &ids[2]).unwrap();
        assert!(store.invoice_credits(&inv.id).unwrap().left_gross.is_zero());
    }

    #[test]
    fn credit_note_cannot_move_the_credit_to_another_vat_rate() {
        let (mut store, fy) = test_ledger();
        let inv = issue(
            &mut store,
            &sales_input(&fy, vec![line("100.00", "25.5"), line("100.00", "0")]),
        );
        let ids = credit_drafts(
            &mut store,
            &inv,
            vec![
                vec![line("150.00", "25.5")],
                vec![line("10.00", "13.5")],
                vec![line("150.00", "0")],
                vec![line("40.00", "25.5"), line("100.00", "0")],
            ],
        );
        assert_eq!(
            book(&mut store, &ids[0]).unwrap_err().to_string(),
            "Laskusta #1001 voi hyvittää verokannalla 25,5 % enää 100,00 € + ALV 25,50 €, mutta \
             hyvityslaskulla on 150,00 € + ALV 38,25 €. Muokkaa hyvityslaskun luonnosta."
        );
        for id in &ids[1..3] {
            assert!(matches!(
                book(&mut store, id),
                Err(StorageError::CreditExceedsVatRate { .. })
            ));
        }
        book(&mut store, &ids[3]).unwrap();
        let credits = store.invoice_credits(&inv.id).unwrap();
        assert_eq!(credits.left_gross, dec("75.30"));
        let left: Vec<_> = credits
            .by_rate
            .iter()
            .map(|r| (r.left_net, r.left_vat))
            .collect();
        assert_eq!(
            left,
            [(dec("0.00"), dec("0.00")), (dec("60.00"), dec("15.30"))]
        );
    }

    #[test]
    fn credit_limit_handles_zero_totals_and_missing_links() {
        let (mut store, fy) = test_ledger();
        // A zero-total invoice can be credited with zero only.
        let id = store
            .create_invoice(&sales_input(&fy, vec![line("0.00", "25.5")]))
            .unwrap()
            .id;
        let free = store
            .finalize_invoice(&id, InvoiceBookingMode::None, None)
            .unwrap()
            .invoice;
        let ids = credit_drafts(
            &mut store,
            &free,
            vec![vec![line("1.00", "25.5")], vec![line("0.00", "25.5")]],
        );
        assert!(book(&mut store, &ids[0]).is_err());
        store
            .finalize_invoice(&ids[1], InvoiceBookingMode::None, None)
            .unwrap();

        // Without a link there is nothing to compare with, such as an invoice of another program.
        let mut unlinked = sales_input(&fy, vec![line("500.00", "25.5")]);
        unlinked.kind = InvoiceKind::CreditNote;
        issue(&mut store, &unlinked);

        // A draft has not been invoiced, and a credit note cannot be credited.
        let draft = store
            .create_invoice(&sales_input(&fy, vec![line("5.00", "25.5")]))
            .unwrap();
        let note = issue(&mut store, &unlinked);
        for target in [draft, note] {
            let ids = credit_drafts(&mut store, &target, vec![vec![line("1.00", "25.5")]]);
            assert!(matches!(
                book(&mut store, &ids[0]),
                Err(StorageError::CreditsUnfinishedInvoice)
            ));
        }
    }

    #[test]
    fn ledger_with_too_large_credits_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vanha.kirja");
        let date = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
        let ids = credit_drafts(
            &mut store,
            &inv,
            vec![vec![line("300.00", "0")], vec![line("1.00", "25.5")]],
        );
        // As finalized by an earlier version, which had no limit.
        store
            .connection()
            .execute(
                "UPDATE invoices SET status = 'issued' WHERE id = ?1",
                [&ids[0]],
            )
            .unwrap();
        drop(store);

        let mut store = LedgerStore::open(&path).unwrap();
        assert!(store.verify_integrity().unwrap().ok);
        store.receivables_summary(None, date).unwrap();
        let credits = store.invoice_credits(&inv.id).unwrap();
        assert_eq!(credits.credited_gross, dec("300.00"));
        assert_eq!(credits.left_gross, dec("0.00"));
        // 25.5 % has not been credited, but the total of the invoice has.
        assert!(matches!(
            book(&mut store, &ids[1]),
            Err(StorageError::InvoiceFullyCredited(1001))
        ));
        issue(&mut store, &sales_input(&fy, vec![line("10.00", "25.5")]));
    }

    /// What the committed vouchers of all years have posted, debits positive. Zero sums are left out.
    fn posted(store: &LedgerStore) -> std::collections::BTreeMap<String, Decimal> {
        let mut sums = std::collections::BTreeMap::new();
        for fy in store.list_fiscal_years().unwrap() {
            for l in store
                .list_vouchers(&fy.id, None, None)
                .unwrap()
                .iter()
                .flat_map(|v| &v.lines)
            {
                *sums.entry(l.account_code.clone()).or_insert(Decimal::ZERO) += match l.side {
                    kirja_core::Side::Debit => l.amount,
                    kirja_core::Side::Credit => -l.amount,
                };
            }
        }
        sums.retain(|_, sum| !sum.is_zero());
        sums
    }

    fn expect(sums: &[(&str, &str)]) -> std::collections::BTreeMap<String, Decimal> {
        sums.iter().map(|(a, d)| (a.to_string(), dec(d))).collect()
    }

    fn stored_status(store: &LedgerStore, id: &str) -> String {
        store
            .connection()
            .query_row("SELECT status FROM invoices WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }

    #[test]
    fn partly_credited_invoice_stays_open_for_the_rest() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("300.00", "25.5")]));
        // The credit note is dated in the next fiscal year and after the date of the report.
        let next = store
            .create_fiscal_year(
                "2027",
                NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
                NaiveDate::from_ymd_opt(2027, 12, 31).unwrap(),
            )
            .unwrap()
            .id;
        let mut input =
            inv.build_credit_note_input(NaiveDate::from_ymd_opt(2027, 1, 5).unwrap(), None);
        input.fiscal_year_id = next;
        input.lines = vec![line("50.00", "25.5")];
        let note = store.create_invoice(&input).unwrap();
        assert_eq!(
            store.get_invoice(&inv.id).unwrap().open_gross,
            dec("376.50")
        );
        book(&mut store, &note.id).unwrap();

        let open = store.get_invoice(&inv.id).unwrap();
        assert_eq!(open.status, InvoiceStatus::Issued);
        assert_eq!(stored_status(&store, &inv.id), "issued");
        assert_eq!(open.credited_gross, dec("62.75"));
        assert_eq!(open.open_gross, dec("313.75"));
        assert_eq!(
            store.list_open_invoices(None).unwrap(),
            std::slice::from_ref(&open)
        );
        let rec = store
            .receivables_summary(Some(&fy), NaiveDate::from_ymd_opt(2026, 5, 15).unwrap())
            .unwrap();
        assert_eq!((rec.open_count, rec.credited_count), (1, 0));
        assert_eq!(rec.total_open_gross, dec("313.75"));
        assert_eq!(rec.total_overdue_gross, dec("313.75"));
        assert_eq!(rec.aging.overdue_31_60, dec("313.75"));
        assert_eq!(rec.open_items[0].open_gross, dec("313.75"));
        assert_eq!(rec.open_items[0].total_gross, dec("376.50"));

        // The full amount of the invoice is now too much.
        let matched = |amount: &str| {
            let m = kirja_core::match_reference_to_open_invoice(
                &inv.reference_number,
                dec(amount),
                std::slice::from_ref(&open),
            )
            .unwrap();
            (m.confidence, m.amount_difference)
        };
        assert_eq!(
            matched("313.75"),
            (kirja_core::MatchConfidence::Exact, dec("0"))
        );
        assert_eq!(
            matched("376.50"),
            (
                kirja_core::MatchConfidence::ReferenceAmountMismatch,
                dec("62.75")
            )
        );

        // Nothing is written if the user saw another amount.
        let vouchers = store.list_vouchers(&fy, None, None).unwrap().len();
        let err = store
            .record_invoice_payment(&inv.id, inv.issue_date, None, true, Some(dec("376.50")))
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("Laskusta #1001 on avoinna 313,75 €, ei 376,50 €."),
            "{err}"
        );
        assert_eq!(
            store.list_vouchers(&fy, None, None).unwrap().len(),
            vouchers
        );

        let paid = store
            .record_invoice_payment(&inv.id, inv.issue_date, None, true, Some(dec("313.75")))
            .unwrap();
        assert_eq!(paid.invoice.status, InvoiceStatus::Paid);
        assert!(paid.invoice.open_gross.is_zero());
        assert_eq!(
            posted(&store),
            expect(&[("1910", "313.75"), ("2939", "-63.75"), ("3000", "-250.00")])
        );
        let rec = store.receivables_summary(None, inv.issue_date).unwrap();
        assert_eq!(rec.total_paid_gross, dec("313.75"));

        // A paid invoice stays paid until the rest is credited too.
        let rest = store
            .create_credit_note_draft(&inv.id, inv.issue_date, None)
            .unwrap();
        assert_eq!(rest.total_gross, dec("313.75"));
        book(&mut store, &rest.id).unwrap();
        assert_eq!(
            store.get_invoice(&inv.id).unwrap().status,
            InvoiceStatus::Credited
        );
        assert_eq!(stored_status(&store, &inv.id), "credited");
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn parts_of_an_invoice_credit_exactly_the_whole() {
        // Invoice lines, and the net amounts of the credit notes before the last one. The last one
        // is what `create_credit_note_draft` suggests.
        type Case = (
            &'static [(&'static str, &'static str)],
            &'static [&'static str],
        );
        let cases: &[Case] = &[
            // 3 x 0.02 has 0.03 of VAT but 0.06 only 0.02.
            (&[("0.06", "25.5")], &["0.02", "0.02"]),
            // 4 x 0.01 has no VAT at all but 0.04 has 0.01.
            (&[("0.04", "25.5")], &["0.01", "0.01", "0.01"]),
            // The parts use up the VAT before the net amount.
            (&[("0.10", "25.5")], &["0.02", "0.02", "0.02", "0.02"]),
            (&[("100.00", "25.5")], &["33.33", "33.33"]),
            (&[("99.99", "13.5")], &["33.33", "0.01", "12.37"]),
            // The other way round: many lines on the invoice, credited as one or two.
            (&[("0.02", "25.5"); 5], &["0.05"]),
            (&[("0.01", "25.5"); 5], &["0.02"]),
            (
                &[("10.01", "25.5"), ("7.77", "10"), ("5.00", "0")],
                &["3.33"],
            ),
        ];
        for (lines, parts) in cases {
            let (mut store, fy) = test_ledger();
            let lines = lines.iter().map(|(net, rate)| line(net, rate)).collect();
            let inv = issue(&mut store, &sales_input(&fy, lines));
            let rate = inv.lines[0].vat_rate.to_string();
            for net in *parts {
                let ids = credit_drafts(&mut store, &inv, vec![vec![line(net, &rate)]]);
                let shown = store.get_invoice(&ids[0]).unwrap();
                let booked = book(&mut store, &ids[0]).unwrap().invoice;
                assert_eq!(booked.total_gross, shown.total_gross);
                assert_eq!(booked.lines, shown.lines);
                let left = store.get_invoice(&inv.id).unwrap();
                assert_eq!(left.status, InvoiceStatus::Issued, "{parts:?}");
                assert_eq!(left.open_gross + left.credited_gross, inv.total_gross);
            }
            let rest = store
                .create_credit_note_draft(&inv.id, inv.issue_date, None)
                .unwrap();
            let left = store.get_invoice(&inv.id).unwrap().open_gross;
            assert_eq!(rest.total_gross, left, "{parts:?}");
            book(&mut store, &rest.id).unwrap();

            let done = store.get_invoice(&inv.id).unwrap();
            assert_eq!(done.status, InvoiceStatus::Credited, "{parts:?}");
            assert_eq!(done.credited_gross, inv.total_gross, "{parts:?}");
            // Receivables, sales and VAT are all back to zero.
            assert_eq!(posted(&store), expect(&[]), "{parts:?}");
            // The fitted amounts are what is stored and printed.
            for note in &done.credit_notes {
                assert_eq!(note.subtotal_net + note.total_vat, note.total_gross);
                assert!(note.lines.iter().all(|l| l.line_vat >= Decimal::ZERO));
            }
        }
    }

    #[test]
    fn suggested_credit_note_has_the_lines_that_are_left() {
        let (mut store, fy) = test_ledger();
        let item = |desc: &str, qty: &str, price: &str, account: &str| {
            let mut l = line(price, "25.5");
            l.description = desc.into();
            l.quantity = dec(qty);
            l.account_code = account.into();
            l
        };
        let inv = issue(
            &mut store,
            &sales_input(
                &fy,
                vec![
                    item("Tuoli", "4", "25.00", "3000"),
                    item("Pöytä", "1", "80.00", "3000"),
                    item("Lamppu", "2", "15.00", "3000"),
                ],
            ),
        );
        let ids = credit_drafts(
            &mut store,
            &inv,
            vec![vec![
                item("Lamppu", "2", "15.00", "3000"),
                item("Tuoli", "1", "25.00", "3000"),
                item("Alennus pöydästä", "1", "10.00", "3000"),
            ]],
        );
        book(&mut store, &ids[0]).unwrap();
        let rest = store
            .create_credit_note_draft(&inv.id, inv.issue_date, None)
            .unwrap();
        let lines: Vec<_> = rest
            .lines
            .iter()
            .map(|l| (l.description.as_str(), l.quantity, l.unit_price_net))
            .collect();
        // 10.00 is not a whole chair, so the first line becomes one item.
        assert_eq!(
            lines,
            [
                ("Tuoli", dec("1"), dec("65.00")),
                ("Pöytä", dec("1"), dec("80.00"))
            ]
        );
    }

    #[test]
    fn payment_after_a_partial_credit_books_the_net_sale_in_every_booking_mode() {
        use InvoiceBookingMode::{CommitVoucher, None as Unbooked, StageVoucher};
        for (invoice_mode, credit_mode) in [
            (CommitVoucher, CommitVoucher),
            (CommitVoucher, StageVoucher),
            (StageVoucher, CommitVoucher),
            (CommitVoucher, Unbooked),
            (StageVoucher, Unbooked),
            (Unbooked, Unbooked),
            (Unbooked, CommitVoucher),
            (Unbooked, StageVoucher),
        ] {
            let (mut store, fy) = test_ledger();
            let id = store
                .create_invoice(&sales_input(
                    &fy,
                    vec![line("300.00", "25.5"), line("100.00", "0")],
                ))
                .unwrap()
                .id;
            let inv = store
                .finalize_invoice(&id, invoice_mode, None)
                .unwrap()
                .invoice;
            let ids = credit_drafts(
                &mut store,
                &inv,
                vec![vec![line("50.00", "25.5"), line("10.00", "0")]],
            );
            store.finalize_invoice(&ids[0], credit_mode, None).unwrap();
            let open = store.get_invoice(&id).unwrap();
            assert_eq!(open.open_gross, dec("403.75"));
            store
                .record_invoice_payment(&id, inv.issue_date, None, true, None)
                .unwrap();
            for draft in store.list_staged_vouchers(None, None).unwrap() {
                store.commit_staged_voucher(&draft.id).unwrap();
            }
            assert_eq!(
                posted(&store),
                expect(&[("1910", "403.75"), ("2939", "-63.75"), ("3000", "-340.00")]),
                "{invoice_mode:?} {credit_mode:?}"
            );
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn a_reversed_credit_note_voucher_counts_as_unbooked_in_the_payment() {
        for mode in [
            InvoiceBookingMode::CommitVoucher,
            InvoiceBookingMode::StageVoucher,
        ] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "0")]);
            let id = store.create_invoice(&input).unwrap().id;
            let inv = store
                .finalize_invoice(&id, InvoiceBookingMode::None, None)
                .unwrap()
                .invoice;
            let ids = credit_drafts(&mut store, &inv, vec![vec![line("20.00", "0")]]);
            let note = store.finalize_invoice(&ids[0], mode, None).unwrap();
            let voucher = match note.staged_voucher {
                Some(draft) => store.commit_staged_voucher(&draft.id).unwrap(),
                None => note.voucher.unwrap(),
            };
            assert!(store.get_invoice(&id).unwrap().has_booked_credit());
            let (_, changed) = store
                .reverse_voucher_with_changes(&voucher.id, inv.issue_date, None, None)
                .unwrap();
            assert!(changed.is_empty());
            let open = store.get_invoice(&id).unwrap();
            assert!(!open.has_booked_credit());
            assert_eq!(store.list_open_invoices(None).unwrap(), [open]);

            let paid = store
                .record_invoice_payment(&id, inv.issue_date, None, true, None)
                .unwrap();
            assert_eq!(
                posted(&store),
                expect(&[("1910", "80.00"), ("3000", "-80.00")]),
                "{mode:?}"
            );
            let (_, changed) = store
                .reverse_voucher_with_changes(
                    &paid.payment_voucher.unwrap().id,
                    inv.issue_date,
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(
                changed,
                [ReversalInvoiceChange {
                    invoice_number: inv.invoice_number,
                    status: InvoiceStatus::Issued
                }]
            );
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn a_credit_note_is_never_booked_both_by_its_own_voucher_and_by_a_payment() {
        for mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5"), line("50.00", "0")]);
            let id = store.create_invoice(&input).unwrap().id;
            let inv = store.finalize_invoice(&id, mode, None).unwrap().invoice;
            let day = "2026-04-01";
            let ids = credit_drafts(&mut store, &inv, vec![vec![line("20.00", "25.5")]]);
            let credit = book(&mut store, &ids[0]).unwrap().voucher.unwrap();
            let undo_credit = reverse(&mut store, &credit.id, day);

            let first = pay(&mut store, &id, day);
            assert_eq!(first.paid_amount, dec("150.40"));
            let first = first.payment_voucher.unwrap();
            let net_sale = expect(&[("1910", "150.40"), ("2939", "-20.40"), ("3000", "-130.00")]);
            assert_eq!(posted(&store), net_sale, "{mode:?}");
            assert!(matches!(
                store.reverse_voucher(&undo_credit.id, date(day), None, None),
                Err(StorageError::CreditBookedTwice { .. })
            ));

            // Without the payment the credit note can be booked again, and then not the payment.
            let undo_payment = reverse(&mut store, &first.id, day);
            reverse(&mut store, &undo_credit.id, day);
            assert!(matches!(
                store.reverse_voucher(&undo_payment.id, date(day), None, None),
                Err(StorageError::CreditBookedTwice { .. })
            ));
            pay(&mut store, &id, day);
            assert_eq!(posted(&store), net_sale, "{mode:?}");
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn the_draft_of_an_invoice_is_not_deleted_after_a_payment_that_needs_it() {
        let day = "2026-04-01";
        let stage = |store: &mut LedgerStore, id: &str| {
            let done = store.finalize_invoice(id, InvoiceBookingMode::StageVoucher, None);
            done.unwrap().staged_voucher.unwrap().id
        };
        for invoice_mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, invoice_mode, None).unwrap();
            let ids = credit_drafts(
                &mut store,
                &done.invoice,
                vec![vec![line("20.00", "25.5")], vec![line("10.00", "25.5")]],
            );
            let draft = stage(&mut store, &ids[0]);
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();

            let err = store.delete_staged_voucher(&draft).unwrap_err();
            assert!(matches!(err, StorageError::DraftNeededByPayment { .. }));
            let text = err.to_string();
            assert!(text.contains("hyvityslaskun #1002"), "{text}");
            assert!(text.contains("laskun #1001 maksu PA-0001"), "{text}");
            store.get_staged_voucher(&draft).unwrap();

            // A credit note made after the payment is not part of it.
            let later = stage(&mut store, &ids[1]);
            let note = store.delete_staged_voucher(&later).unwrap().unwrap();
            assert_eq!(note.invoice_number, 1003);

            // Without the payment the draft can go, and the new payment books the credit note.
            reverse(&mut store, &payment.id, day);
            store.delete_staged_voucher(&draft).unwrap();
            pay(&mut store, &id, day);
            assert_eq!(
                posted(&store),
                expect(&[("1910", "87.85"), ("2939", "-17.85"), ("3000", "-70.00")]),
                "{invoice_mode:?}"
            );
        }

        // The draft of the invoice itself.
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "0")]);
        for is_booked in [false, true] {
            let id = store.create_invoice(&input).unwrap().id;
            let draft = stage(&mut store, &id);
            if is_booked {
                pay(&mut store, &id, day);
                assert!(matches!(
                    store.delete_staged_voucher(&draft),
                    Err(StorageError::DraftNeededByPayment { .. })
                ));
            } else {
                // A payment without a voucher has booked nothing.
                store.mark_invoice_paid(&id, date(day)).unwrap();
                store.delete_staged_voucher(&draft).unwrap();
            }
        }
    }

    #[test]
    fn an_old_payment_is_not_restored_without_a_credit_note_that_was_never_booked() {
        let day = "2026-04-01";
        // The payment of an earlier version: only bank and receivables. A payment of the whole
        // invoice can be restored, because the credit note is not part of it.
        // So can one that booked the net sale itself.
        for (amount, account, is_refused) in [
            ("100.40", "1701", true),
            ("125.50", "1701", false),
            ("100.40", "3000", false),
        ] {
            let (mut store, fy) = test_ledger();
            let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
            let ids = credit_drafts(&mut store, &inv, vec![vec![line("20.00", "25.5")]]);
            let note = store
                .finalize_invoice(&ids[0], InvoiceBookingMode::None, None)
                .unwrap()
                .invoice;
            let draft = VoucherDraft {
                fiscal_year_id: fy.clone(),
                series_code: "PA".into(),
                entry_date: date(day),
                description: "Maksu".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec(amount)),
                    VoucherLineDraft::credit(account, dec(amount)),
                ],
            };
            let (payment, _) = store
                .commit_voucher_and_reconcile_invoice(draft, &inv.id)
                .unwrap();
            let undo = reverse(&mut store, &payment.id, day);
            let before = posted(&store);
            let restored = store.reverse_voucher(&undo.id, date(day), None, None);
            if !is_refused {
                restored.unwrap();
                continue;
            }
            match restored.unwrap_err() {
                StorageError::RestoredPaymentLacksUnbookedCredit { credit_note, .. } => {
                    assert_eq!(credit_note, note.invoice_number)
                }
                e => panic!("{e}"),
            }
            assert_eq!(posted(&store), before);
            // Recording the payment again also books the credit note.
            pay(&mut store, &inv.id, day);
            assert_eq!(
                posted(&store),
                expect(&[("1910", "100.40"), ("2939", "-20.40"), ("3000", "-80.00")])
            );
        }
    }

    #[test]
    fn a_payment_is_not_restored_when_the_draft_of_a_credit_note_was_deleted() {
        let day = "2026-04-01";
        for mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "0")]);
            let id = store.create_invoice(&input).unwrap().id;
            let inv = store.finalize_invoice(&id, mode, None).unwrap().invoice;
            let ids = credit_drafts(
                &mut store,
                &inv,
                vec![vec![line("20.00", "0")], vec![line("5.00", "0")]],
            );
            // The payment books this one itself.
            store
                .finalize_invoice(&ids[1], InvoiceBookingMode::None, None)
                .unwrap();
            let staged = InvoiceBookingMode::StageVoucher;
            let note = store.finalize_invoice(&ids[0], staged, None).unwrap();
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
            let undo = reverse(&mut store, &payment.id, day);
            store
                .delete_staged_voucher(&note.staged_voucher.unwrap().id)
                .unwrap();
            assert!(matches!(
                store.reverse_voucher(&undo.id, date(day), None, None),
                Err(StorageError::RestoredPaymentLacksUnbookedCredit { .. })
            ));

            // A payment that booked the credit note itself can be restored.
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
            let net_sale = posted(&store);
            assert_eq!(net_sale, expect(&[("1910", "75.00"), ("3000", "-75.00")]));
            let undo = reverse(&mut store, &payment.id, day);
            reverse(&mut store, &undo.id, day);
            assert_eq!(posted(&store), net_sale, "{mode:?}");
        }
    }

    #[test]
    fn a_payment_is_not_restored_when_the_draft_of_the_sale_was_deleted() {
        let day = "2026-04-01";
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let staged = InvoiceBookingMode::StageVoucher;
        let done = store.finalize_invoice(&id, staged, None).unwrap();
        let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
        let undo = reverse(&mut store, &payment.id, day);
        store
            .delete_staged_voucher(&done.staged_voucher.unwrap().id)
            .unwrap();
        let err = store
            .reverse_voucher(&undo.id, date(day), None, None)
            .unwrap_err();
        assert!(matches!(
            err,
            StorageError::RestoredPaymentLacksUnbookedSale { .. }
        ));
        assert!(err.to_string().contains("#1001"), "{err}");
        assert_eq!(posted(&store), expect(&[]));

        // The message says to record the payment again. That one has the sale, so it can come back.
        let paid = expect(&[("1910", "125.50"), ("2939", "-25.50"), ("3000", "-100.00")]);
        let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
        assert_eq!(posted(&store), paid);
        let undo = reverse(&mut store, &payment.id, day);
        reverse(&mut store, &undo.id, day);
        assert_eq!(posted(&store), paid);
    }

    #[test]
    fn a_credit_of_the_receivable_does_not_prove_that_the_payment_has_the_sale() {
        let day = "2026-04-01";
        let (mut store, fy) = test_ledger();
        let mut on_receivable = line("10.00", "0");
        on_receivable.account_code = "1701".into();
        let input = sales_input(&fy, vec![line("100.00", "25.5"), on_receivable]);
        let id = store.create_invoice(&input).unwrap().id;
        let staged = InvoiceBookingMode::StageVoucher;
        let done = store.finalize_invoice(&id, staged, None).unwrap();
        let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
        let undo = reverse(&mut store, &payment.id, day);
        store
            .delete_staged_voucher(&done.staged_voucher.unwrap().id)
            .unwrap();
        assert!(matches!(
            store.reverse_voucher(&undo.id, date(day), None, None),
            Err(StorageError::RestoredPaymentLacksUnbookedSale { .. })
        ));
    }

    #[test]
    fn a_payment_with_sale_vat_and_receivable_on_one_account_can_be_restored() {
        let day = "2026-04-01";
        for (mode, can_restore) in [
            (InvoiceBookingMode::None, true),
            (InvoiceBookingMode::StageVoucher, false),
        ] {
            let (mut store, fy) = test_ledger();
            let mut sale = line("100.00", "25.5");
            sale.account_code = "2939".into();
            sale.vat_code = Some("ALV255".into());
            let mut input = sales_input(&fy, vec![sale]);
            input.receivable_account_code = "2939".into();
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, mode, None).unwrap();
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
            let undo = reverse(&mut store, &payment.id, day);
            if let Some(draft) = done.staged_voucher {
                store.delete_staged_voucher(&draft.id).unwrap();
            }
            // As if an earlier version had finalized the invoice: it saved nothing about drafts.
            store
                .connection()
                .execute_batch(
                    "UPDATE invoices SET voucher_draft_deleted_at = NULL;
                     UPDATE schema_migrations SET applied_at = '2999-01-01T00:00:00Z' WHERE version = 15;",
                )
                .unwrap();
            let restored = store.reverse_voucher(&undo.id, date(day), None, None);
            assert_eq!(restored.is_ok(), can_restore, "{mode:?}: {restored:?}");
        }
    }

    /// A bank payment of an invoice whose sale kirja has not booked.
    fn pay_receivable(store: &mut LedgerStore, fy: &str, invoice: &str) -> String {
        let draft = VoucherDraft {
            fiscal_year_id: fy.into(),
            series_code: "PA".into(),
            entry_date: date("2026-04-01"),
            description: "Maksu".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("125.50")),
                VoucherLineDraft::credit("1701", dec("125.50")),
            ],
        };
        let (voucher, _) = store
            .commit_voucher_and_reconcile_invoice(draft, invoice)
            .unwrap();
        voucher.id
    }

    #[test]
    fn a_payment_of_a_sale_booked_by_hand_can_be_restored() {
        let day = "2026-04-01";
        for mode in [InvoiceBookingMode::None, InvoiceBookingMode::StageVoucher] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, mode, None).unwrap();
            if let Some(draft) = done.staged_voucher {
                store.delete_staged_voucher(&draft.id).unwrap();
            }
            let payment = pay_receivable(&mut store, &fy, &id);
            let undo = reverse(&mut store, &payment, day);
            reverse(&mut store, &undo.id, day);
            assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Paid);
        }
    }

    #[test]
    fn the_order_of_a_payment_and_a_deleted_draft_does_not_depend_on_the_clock() {
        let day = "2026-04-01";
        for paid_first in [true, false] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            let staged = InvoiceBookingMode::StageVoucher;
            let done = store.finalize_invoice(&id, staged, None).unwrap();
            let draft = done.staged_voucher.unwrap().id;
            // The clock is wrong while the draft is deleted.
            let delete = |store: &mut LedgerStore, time: &str| {
                store.delete_staged_voucher(&draft).unwrap();
                store
                    .connection()
                    .execute("UPDATE invoices SET voucher_draft_deleted_at = ?1", [time])
                    .unwrap();
            };
            if paid_first {
                let payment = pay_receivable(&mut store, &fy, &id);
                let undo = reverse(&mut store, &payment, day);
                delete(&mut store, "2000-01-01T00:00:00+00:00");
                assert!(matches!(
                    store.reverse_voucher(&undo.id, date(day), None, None),
                    Err(StorageError::RestoredPaymentLacksUnbookedSale { .. })
                ));
            } else {
                delete(&mut store, "2999-01-01T00:00:00+00:00");
                let payment = pay_receivable(&mut store, &fy, &id);
                let undo = reverse(&mut store, &payment, day);
                assert_eq!(deleted_draft_notices(&store).len(), 1);
                let restored = reverse(&mut store, &undo.id, day);
                reverse(&mut store, &restored.id, day);
                store.mark_invoice_paid(&id, date(day)).unwrap();
                assert!(deleted_draft_notices(&store).is_empty());
            }
        }
    }

    #[test]
    fn a_payment_with_only_a_part_of_the_sale_does_not_have_the_sale() {
        let day = "2026-04-01";
        // Net and VAT that the payment posts besides the receivable
        for (net, vat, has_sale) in [
            ("5.00", None, false),
            ("100.00", None, false),
            ("99.00", Some(("2939", "26.50")), false),
            ("100.00", Some(("2990", "25.50")), false),
            ("100.00", Some(("2939", "25.50")), true),
        ] {
            let mut store_and_draft = Vec::new();
            for paid_first in [true, false] {
                let (mut store, fy) = test_ledger();
                let input = sales_input(&fy, vec![line("100.00", "25.5")]);
                let id = store.create_invoice(&input).unwrap().id;
                let staged = InvoiceBookingMode::StageVoucher;
                let done = store.finalize_invoice(&id, staged, None).unwrap();
                let mut lines = vec![
                    VoucherLineDraft::debit("1910", dec("130.50")),
                    VoucherLineDraft::credit("3000", dec(net)),
                ];
                lines.extend(vat.map(|(account, v)| VoucherLineDraft::credit(account, dec(v))));
                let rest = dec("130.50") - dec(net) - vat.map(|(_, v)| dec(v)).unwrap_or_default();
                lines.push(VoucherLineDraft::credit("1701", rest));
                let payment = VoucherDraft {
                    fiscal_year_id: fy,
                    series_code: "PA".into(),
                    entry_date: date(day),
                    description: "Maksu".into(),
                    reference: None,
                    corrects_voucher_id: None,
                    lines,
                };
                let draft = done.staged_voucher.unwrap().id;
                store_and_draft.push((store, id, payment, draft, paid_first));
            }
            for (mut store, id, payment, draft, paid_first) in store_and_draft {
                if !paid_first {
                    store.delete_staged_voucher(&draft).unwrap();
                }
                let (paid, _) = store
                    .commit_voucher_and_reconcile_invoice(payment, &id)
                    .unwrap();
                if paid_first {
                    let undo = reverse(&mut store, &paid.id, day);
                    store.delete_staged_voucher(&draft).unwrap();
                    let restored = store.reverse_voucher(&undo.id, date(day), None, None);
                    assert_eq!(restored.is_ok(), has_sale, "{net} {vat:?}: {restored:?}");
                    if has_sale {
                        assert!(deleted_draft_notices(&store).is_empty());
                    }
                } else {
                    let notices = deleted_draft_notices(&store);
                    assert_eq!(notices.is_empty(), has_sale, "{net} {vat:?}: {notices:?}");
                }
            }
        }
    }

    fn deleted_draft_notices(store: &LedgerStore) -> Vec<String> {
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);
        report
            .warnings
            .into_iter()
            .filter(|w| w.check == "invoice_draft_deleted")
            .map(|w| w.message)
            .collect()
    }

    fn double_payment_notices(store: &LedgerStore) -> Vec<String> {
        let report = store.verify_integrity().unwrap();
        let found = report.warnings.into_iter();
        found
            .filter(|w| w.check == "invoice_paid_twice")
            .map(|w| w.message)
            .collect()
    }

    #[test]
    fn a_payment_booked_again_after_a_reversal_is_not_paid_twice() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
        let first = pay(&mut store, &inv.id, "2026-05-02").payment_voucher;
        reverse(&mut store, &first.unwrap().id, "2026-05-03");
        let second = pay(&mut store, &inv.id, "2026-05-04").payment_voucher;
        assert_eq!(store.get_invoice(&inv.id).unwrap().payments.len(), 2);
        assert!(double_payment_notices(&store).is_empty());
        // Marked as paid without a voucher: only one payment is in the ledger.
        reverse(&mut store, &second.unwrap().id, "2026-05-05");
        store
            .mark_invoice_paid(&inv.id, date("2026-05-06"))
            .unwrap();
        assert!(double_payment_notices(&store).is_empty());
    }

    #[test]
    fn the_check_lists_invoices_whose_voucher_draft_was_deleted() {
        let day = "2026-04-01";
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "25.5")]);
        let mut ids = Vec::new();
        for mode in [InvoiceBookingMode::StageVoucher, InvoiceBookingMode::None] {
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, mode, None).unwrap();
            ids.push((id, done.staged_voucher));
        }
        // Neither a draft that waits nor an invoice without a voucher is listed.
        assert!(deleted_draft_notices(&store).is_empty());
        let (id, draft) = ids.remove(0);
        store.delete_staged_voucher(&draft.unwrap().id).unwrap();
        let notices = deleted_draft_notices(&store);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(
            notices[0].starts_with("Laskun #1001 (") && notices[0].contains("125,50 €"),
            "{notices:?}"
        );
        assert!(notices[0].contains("Laskutuksessa (F9)"), "{notices:?}");

        // The payment books the sale. Without the payment it is missing again.
        let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
        assert!(deleted_draft_notices(&store).is_empty());
        reverse(&mut store, &payment.id, day);
        assert_eq!(deleted_draft_notices(&store), notices);

        // Marked as paid without a voucher, as the notice says to do after booking it by hand.
        store.mark_invoice_paid(&id, date(day)).unwrap();
        assert!(deleted_draft_notices(&store).is_empty());

        // An invoice that was marked before the deletion says nothing about the sale.
        let id = store.create_invoice(&input).unwrap().id;
        let staged = InvoiceBookingMode::StageVoucher;
        let done = store.finalize_invoice(&id, staged, None).unwrap();
        store.mark_invoice_paid(&id, date(day)).unwrap();
        store
            .delete_staged_voucher(&done.staged_voucher.unwrap().id)
            .unwrap();
        let notices = deleted_draft_notices(&store);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].ends_with("Jos se puuttuu, kirjaa se käsin."));
    }

    #[test]
    fn a_credit_note_leaves_the_check_when_its_invoice_is_marked_paid_later() {
        let day = "2026-04-01";
        for marked_first in [false, true] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let staged = InvoiceBookingMode::StageVoucher;
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, staged, None).unwrap();
            let lines = vec![vec![line("20.00", "25.5")]];
            let note = credit_drafts(&mut store, &done.invoice, lines).remove(0);
            let note = store.finalize_invoice(&note, staged, None).unwrap();
            if marked_first {
                store.mark_invoice_paid(&id, date(day)).unwrap();
            }
            store
                .delete_staged_voucher(&note.staged_voucher.unwrap().id)
                .unwrap();
            assert_eq!(deleted_draft_notices(&store).len(), 1);
            // Approving the draft of the invoice says nothing about the credit note.
            store
                .commit_staged_voucher(&done.staged_voucher.unwrap().id)
                .unwrap();
            assert_eq!(deleted_draft_notices(&store).len(), 1);
            if !marked_first {
                store.mark_invoice_paid(&id, date(day)).unwrap();
                assert!(deleted_draft_notices(&store).is_empty());
            }
        }
    }

    #[test]
    fn the_check_lists_credit_notes_whose_voucher_draft_was_deleted() {
        let day = "2026-04-01";
        for (mode, is_listed) in [
            (InvoiceBookingMode::CommitVoucher, true),
            // The sale is not in the ledger either.
            (InvoiceBookingMode::None, false),
        ] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            let inv = store.finalize_invoice(&id, mode, None).unwrap().invoice;
            let notes = credit_drafts(
                &mut store,
                &inv,
                vec![vec![line("20.00", "25.5")], vec![line("10.00", "25.5")]],
            );
            let delete_draft = |store: &mut LedgerStore, note: &str| {
                let staged = InvoiceBookingMode::StageVoucher;
                let done = store.finalize_invoice(note, staged, None).unwrap();
                store
                    .delete_staged_voucher(&done.staged_voucher.unwrap().id)
                    .unwrap();
            };
            delete_draft(&mut store, &notes[0]);
            let notices = deleted_draft_notices(&store);
            assert_eq!(notices.len(), usize::from(is_listed), "{notices:?}");
            if is_listed {
                assert!(notices[0].starts_with("Hyvityslaskun #1002 ("));
                assert!(notices[0].contains("laskun #1001 maksun"), "{notices:?}");
            }

            // The payment books the credit note, but not one that is made later.
            pay(&mut store, &id, day);
            assert!(deleted_draft_notices(&store).is_empty());
            delete_draft(&mut store, &notes[1]);
            let notices = deleted_draft_notices(&store);
            assert_eq!(notices.len(), 1, "{notices:?}");
            assert!(notices[0].starts_with("Hyvityslaskun #1003 ("));
            assert!(notices[0].ends_with("Jos se puuttuu, kirjaa se käsin."));
        }
    }

    #[test]
    fn a_payment_is_refused_when_the_sale_has_been_reversed() {
        for mode in [
            InvoiceBookingMode::CommitVoucher,
            InvoiceBookingMode::StageVoucher,
        ] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, mode, None).unwrap();
            let sale = match done.staged_voucher {
                Some(draft) => store.commit_staged_voucher(&draft.id).unwrap(),
                None => done.voucher.unwrap(),
            };
            let day = "2026-04-01";
            let undo = reverse(&mut store, &sale.id, day);
            let err = store
                .record_invoice_payment(&id, date(day), None, true, None)
                .unwrap_err();
            assert!(matches!(err, StorageError::PaymentOfReversedSale { .. }));
            let text = err.to_string();
            assert!(text.contains("#1001"), "{text}");
            assert!(text.contains("MY-0001 (1.4.2026)"), "{text}");

            // Not from a bank statement either.
            let draft = store
                .get_invoice(&id)
                .unwrap()
                .build_payment_voucher_draft(
                    &fy,
                    date(day),
                    "1910",
                    &std::collections::HashMap::new(),
                    "2939",
                    "PA",
                )
                .unwrap();
            let item = StatementVoucher {
                bank_row: kirja_core::StatementRow::from_draft(&draft, "1910", true, "Maksu"),
                draft,
                invoice: Some(to_pay(&store, &id)),
                payroll: None,
            };
            assert!(matches!(
                store.commit_statement_vouchers(vec![item], &unasked()),
                Err(StorageError::PaymentOfReversedSale { .. })
            ));
            assert_eq!(posted(&store), expect(&[]));
            let open = store.get_invoice(&id).unwrap();
            assert_eq!(open.status, InvoiceStatus::Issued);

            // Both ways out that the message names work.
            if mode == InvoiceBookingMode::CommitVoucher {
                reverse(&mut store, &undo.id, day);
                pay(&mut store, &id, day);
                assert_eq!(
                    posted(&store),
                    expect(&[("1910", "125.50"), ("2939", "-25.50"), ("3000", "-100.00")])
                );
            } else {
                store.mark_invoice_paid(&id, date(day)).unwrap();
            }
            assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Paid);
        }
    }

    #[test]
    fn a_payment_is_not_restored_when_the_sale_has_been_reversed() {
        let day = "2026-04-01";
        for mode in [
            InvoiceBookingMode::CommitVoucher,
            InvoiceBookingMode::StageVoucher,
        ] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, mode, None).unwrap();
            let sale = match done.staged_voucher {
                Some(draft) => store.commit_staged_voucher(&draft.id).unwrap(),
                None => done.voucher.unwrap(),
            };
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
            let paid = posted(&store);
            let undo_payment = reverse(&mut store, &payment.id, day);
            let undo_sale = reverse(&mut store, &sale.id, day);
            let err = store
                .reverse_voucher(&undo_payment.id, date(day), None, None)
                .unwrap_err();
            assert!(matches!(err, StorageError::RestoredPaymentLacksSale { .. }));
            let text = err.to_string();
            assert!(text.contains("#1001"), "{text}");
            assert!(text.contains("MY-0001 (1.4.2026)"), "{text}");
            assert_eq!(posted(&store), expect(&[]));
            assert_eq!(
                store.get_invoice(&id).unwrap().status,
                InvoiceStatus::Issued
            );

            // Both ways out that the message names work.
            if mode == InvoiceBookingMode::CommitVoucher {
                reverse(&mut store, &undo_sale.id, day);
                reverse(&mut store, &undo_payment.id, day);
                assert_eq!(posted(&store), paid);
            } else {
                store.mark_invoice_paid(&id, date(day)).unwrap();
            }
            assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Paid);
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn a_payment_is_not_restored_when_the_draft_of_its_sale_was_deleted() {
        let day = "2026-04-01";
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let draft = store
            .finalize_invoice(&id, InvoiceBookingMode::StageVoucher, None)
            .unwrap()
            .staged_voucher
            .unwrap();
        let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
        let undo = reverse(&mut store, &payment.id, day);
        // The draft can still book the sale.
        let undo_again = reverse(&mut store, &undo.id, day);
        let undo = reverse(&mut store, &undo_again.id, day);

        store.delete_staged_voucher(&draft.id).unwrap();
        let err = store
            .reverse_voucher(&undo.id, date(day), None, None)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("laskun #1001 maksun, mutta laskun myyntiä ei ole kirjattu"),
            "{err}"
        );
        assert_eq!(posted(&store), expect(&[]));
        let open = store.get_invoice(&id).unwrap();
        assert_eq!(open.status, InvoiceStatus::Issued);

        // The new payment books the sale, and can itself be restored.
        let sold = expect(&[("1910", "125.50"), ("2939", "-25.50"), ("3000", "-100.00")]);
        let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
        assert_eq!(posted(&store), sold);
        let undo = reverse(&mut store, &payment.id, day);
        reverse(&mut store, &undo.id, day);
        assert_eq!(posted(&store), sold);
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn a_receivable_account_on_an_invoice_line_does_not_prove_that_the_payment_booked_the_sale() {
        let day = "2026-04-01";
        let receivable_line = || {
            let mut l = line("50.00", "25.5");
            l.account_code = "1701".into();
            l
        };
        for lines in [
            vec![line("100.00", "25.5"), receivable_line()],
            vec![receivable_line()],
        ] {
            let (mut store, fy) = test_ledger();
            let id = store
                .create_invoice(&sales_input(&fy, lines.clone()))
                .unwrap()
                .id;
            let sale = store
                .finalize_invoice(&id, InvoiceBookingMode::CommitVoucher, None)
                .unwrap()
                .voucher
                .unwrap();
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
            let undo = reverse(&mut store, &payment.id, day);
            reverse(&mut store, &sale.id, day);
            assert!(matches!(
                store.reverse_voucher(&undo.id, date(day), None, None),
                Err(StorageError::RestoredPaymentLacksSale { .. })
            ));
            assert_eq!(posted(&store), expect(&[]));

            // A payment that books the sale itself can still be restored.
            let (mut store, fy) = test_ledger();
            let id = store.create_invoice(&sales_input(&fy, lines)).unwrap().id;
            store
                .finalize_invoice(&id, InvoiceBookingMode::None, None)
                .unwrap();
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
            let sold = posted(&store);
            let undo = reverse(&mut store, &payment.id, day);
            reverse(&mut store, &undo.id, day);
            assert_eq!(posted(&store), sold);
        }
    }

    #[test]
    fn a_payment_to_the_receivable_account_of_a_credit_note_is_restored() {
        let day = "2026-04-01";
        for mode in [InvoiceBookingMode::None, InvoiceBookingMode::StageVoucher] {
            let (mut store, fy) = test_ledger();
            let mut input = sales_input(&fy, vec![line("100.00", "0")]);
            input.receivable_account_code = "1910".into();
            let id = store.create_invoice(&input).unwrap().id;
            let inv = store
                .finalize_invoice(&id, InvoiceBookingMode::None, None)
                .unwrap()
                .invoice;
            // The bank debit of the payment is as large as the credit note.
            let ids = credit_drafts(&mut store, &inv, vec![vec![line("50.00", "0")]]);
            let note = store.finalize_invoice(&ids[0], mode, None).unwrap();
            let payment = pay(&mut store, &id, day).payment_voucher.unwrap();
            let paid = posted(&store);
            let undo = reverse(&mut store, &payment.id, day);
            if let Some(draft) = note.staged_voucher {
                store.delete_staged_voucher(&draft.id).unwrap();
                assert!(matches!(
                    store.reverse_voucher(&undo.id, date(day), None, None),
                    Err(StorageError::RestoredPaymentLacksUnbookedCredit { .. })
                ));
            } else {
                reverse(&mut store, &undo.id, day);
                assert_eq!(posted(&store), paid);
            }
        }
    }

    #[test]
    fn a_payment_that_booked_the_sale_itself_is_restored_without_the_sales_voucher() {
        // Payments of earlier versions could book the sale again. Then the sales voucher is the one
        // to reverse.
        let day = "2026-04-01";
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![line("100.00", "0")]);
        input.receivable_account_code = "1920".into();
        let id = store.create_invoice(&input).unwrap().id;
        let sale = store
            .finalize_invoice(&id, InvoiceBookingMode::CommitVoucher, None)
            .unwrap()
            .voucher
            .unwrap();
        let draft = VoucherDraft {
            fiscal_year_id: fy.clone(),
            series_code: "PA".into(),
            entry_date: date(day),
            description: "Maksu".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("100.00")),
                VoucherLineDraft::credit("3000", dec("100.00")),
            ],
        };
        let (payment, _) = store
            .commit_voucher_and_reconcile_invoice(draft, &id)
            .unwrap();
        reverse(&mut store, &sale.id, day);
        let undo = reverse(&mut store, &payment.id, day);
        reverse(&mut store, &undo.id, day);
        assert_eq!(
            posted(&store),
            expect(&[("1910", "100.00"), ("3000", "-100.00")])
        );
    }

    #[test]
    fn a_payment_to_the_receivable_account_does_not_book_the_sale_again() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![line("100.00", "25.5")]);
        input.receivable_account_code = "1910".into();
        let inv = issue(&mut store, &input);
        let sale = expect(&[("1910", "125.50"), ("2939", "-25.50"), ("3000", "-100.00")]);
        let day = date("2026-04-01");
        // A blank account is not replaced by the default one.
        for blank in ["", " "] {
            let err = store
                .record_invoice_payment(&inv.id, day, Some(blank), true, None)
                .unwrap_err();
            assert!(matches!(err, StorageError::BankAccountMissing), "{err}");
        }
        let err = store
            .record_invoice_payment(&inv.id, day, Some(" 1910 "), true, None)
            .unwrap_err();
        assert!(
            err.to_string().contains("jo kirjattu tilille 1910"),
            "{err}"
        );

        // The voucher of a bank statement row that was matched to the invoice.
        let draft = VoucherDraft {
            fiscal_year_id: fy.clone(),
            series_code: "PA".into(),
            entry_date: day,
            description: "Maksu".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("125.50")),
                VoucherLineDraft::credit("1910", dec("125.50")),
            ],
        };
        let err = store
            .commit_voucher_and_reconcile_invoice(draft, &inv.id)
            .unwrap_err();
        assert!(
            err.to_string().contains("jo kirjattu tilille 1910"),
            "{err}"
        );
        assert_eq!(posted(&store), sale);

        store.mark_invoice_paid(&inv.id, day).unwrap();
        assert_eq!(posted(&store), sale);

        // An invoice that is not booked is paid to the same account as before.
        let id = store.create_invoice(&input).unwrap().id;
        store
            .finalize_invoice(&id, InvoiceBookingMode::None, None)
            .unwrap();
        pay(&mut store, &id, "2026-04-01");
        assert_eq!(
            posted(&store),
            expect(&[("1910", "251.00"), ("2939", "-51.00"), ("3000", "-200.00")])
        );
    }

    #[test]
    fn a_payment_and_the_credit_note_it_was_made_with_stay_together() {
        for mode in [
            InvoiceBookingMode::CommitVoucher,
            InvoiceBookingMode::StageVoucher,
        ] {
            let (mut store, fy) = test_ledger();
            let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
            let day = "2026-04-01";
            let ids = credit_drafts(&mut store, &inv, vec![vec![line("20.00", "0")]]);
            let note = store.finalize_invoice(&ids[0], mode, None).unwrap();
            let payment = pay(&mut store, &inv.id, day).payment_voucher.unwrap();
            // Also a draft that is approved only after the payment.
            let credit = match note.staged_voucher {
                Some(draft) => store.commit_staged_voucher(&draft.id).unwrap(),
                None => note.voucher.unwrap(),
            };
            let net_sale = expect(&[("1910", "80.00"), ("3000", "-80.00")]);
            assert_eq!(posted(&store), net_sale);
            // The payment is only for the rest, so the credit note must stay in the books.
            assert!(matches!(
                store.reverse_voucher(&credit.id, date(day), None, None),
                Err(StorageError::PaymentNeedsCredit { .. })
            ));

            let undo_payment = reverse(&mut store, &payment.id, day);
            let undo_credit = reverse(&mut store, &credit.id, day);
            let before = posted(&store);
            assert!(matches!(
                store.reverse_voucher(&undo_payment.id, date(day), None, None),
                Err(StorageError::RestoredPaymentLacksCredit { .. })
            ));
            assert_eq!(posted(&store), before);
            assert_eq!(
                store.get_invoice(&inv.id).unwrap().status,
                InvoiceStatus::Issued
            );

            // Both ways out that the messages name give the right books.
            if mode == InvoiceBookingMode::CommitVoucher {
                reverse(&mut store, &undo_credit.id, day);
                reverse(&mut store, &undo_payment.id, day);
            } else {
                pay(&mut store, &inv.id, day);
            }
            assert_eq!(posted(&store), net_sale, "{mode:?}");
        }
    }

    #[test]
    fn a_credit_note_made_after_the_payment_can_be_reversed_and_restored() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let day = "2026-04-01";
        pay(&mut store, &inv.id, day);
        let ids = credit_drafts(&mut store, &inv, vec![vec![line("20.00", "0")]]);
        let credit = book(&mut store, &ids[0]).unwrap().voucher.unwrap();
        let undo = reverse(&mut store, &credit.id, day);
        reverse(&mut store, &undo.id, day);
        assert_eq!(
            posted(&store),
            expect(&[("1701", "-20.00"), ("1910", "100.00"), ("3000", "-80.00")])
        );
    }

    #[test]
    fn zero_credit_note_leaves_the_invoice_open() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("10.00", "25.5")]));
        let ids = credit_drafts(&mut store, &inv, vec![vec![line("0.00", "25.5")]]);
        store
            .finalize_invoice(&ids[0], InvoiceBookingMode::None, None)
            .unwrap();
        let open = store.get_invoice(&inv.id).unwrap();
        assert_eq!(open.status, InvoiceStatus::Issued);
        assert_eq!(open.open_gross, inv.total_gross);
        store
            .record_invoice_payment(&inv.id, inv.issue_date, None, true, None)
            .unwrap();
    }

    #[test]
    fn statement_does_not_settle_an_invoice_with_another_amount() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("300.00", "25.5")]));
        let payment = |invoice: InvoiceToPay, amount: &str| {
            let draft = VoucherDraft {
                fiscal_year_id: fy.clone(),
                series_code: "PA".into(),
                entry_date: inv.issue_date,
                description: "Maksu".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec(amount)),
                    VoucherLineDraft::credit("1701", dec(amount)),
                ],
            };
            let bank_row = kirja_core::StatementRow::from_draft(&draft, "1910", true, "Maksu");
            vec![StatementVoucher {
                draft,
                invoice: Some(invoice),
                payroll: None,
                bank_row,
            }]
        };
        // The statement was read before the credit note was finalized.
        let stale = payment(to_pay(&store, &inv.id), "376.50");
        let ids = credit_drafts(&mut store, &inv, vec![vec![line("50.00", "25.5")]]);
        book(&mut store, &ids[0]).unwrap();
        let before = posted(&store);
        let issues = |items: &[StatementVoucher]| {
            let items: Vec<Result<_, String>> = items.iter().cloned().map(Ok).collect();
            store.statement_issues(&items).unwrap()
        };
        let seen_in_preview = issues(&stale);
        assert_eq!(issues(&payment(to_pay(&store, &inv.id), "313.75")), [None]);
        let err = store
            .commit_statement_vouchers(stale, &unasked())
            .unwrap_err();
        assert!(matches!(err, StorageError::InvoiceOpenAmountChanged { .. }));
        assert_eq!(seen_in_preview, [Some(err.to_string())]);
        assert_eq!(posted(&store), before);
        assert_eq!(
            store.get_invoice(&inv.id).unwrap().status,
            InvoiceStatus::Issued
        );
        let fresh = payment(to_pay(&store, &inv.id), "313.75");
        store.commit_statement_vouchers(fresh, &unasked()).unwrap();
        assert_eq!(
            store.get_invoice(&inv.id).unwrap().status,
            InvoiceStatus::Paid
        );
    }

    #[test]
    fn a_partial_payment_to_the_account_of_the_sale_is_refused() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![line("100.00", "25.5")]);
        input.receivable_account_code = "1910".into();
        let inv = issue(&mut store, &input);
        let before = posted(&store);
        let lines = [("1910", "D", "50.00"), ("1910", "C", "50.00")];
        let draft = statement_draft(&fy, "2026-04-01", &lines);
        let item = StatementVoucher {
            draft,
            invoice: Some(InvoiceToPay {
                is_partial: true,
                ..to_pay(&store, &inv.id)
            }),
            payroll: None,
            bank_row: None,
        };
        let err = store
            .commit_statement_vouchers(vec![item], &unasked())
            .unwrap_err()
            .to_string();
        assert!(err.contains("on jo kirjattu tilille 1910"), "{err}");
        assert_eq!(posted(&store), before);
    }

    fn to_pay(store: &LedgerStore, id: &str) -> InvoiceToPay {
        InvoiceToPay {
            id: id.into(),
            basis: store.get_invoice(id).unwrap().payment_basis(),
            is_partial: false,
        }
    }

    #[test]
    fn statement_postings_are_refused_when_a_credit_note_was_booked_since() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "0")]);
        let id = store.create_invoice(&input).unwrap().id;
        let inv = store
            .finalize_invoice(&id, InvoiceBookingMode::None, None)
            .unwrap()
            .invoice;
        let ids = credit_drafts(&mut store, &inv, vec![vec![line("20.00", "0")]]);
        let credit = book(&mut store, &ids[0]).unwrap().voucher.unwrap();
        let day = "2026-04-01";
        let undo = reverse(&mut store, &credit.id, day);
        let draft = store
            .get_invoice(&id)
            .unwrap()
            .build_payment_voucher_draft(
                &fy,
                date(day),
                "1910",
                &std::collections::HashMap::new(),
                "2939",
                "PA",
            )
            .unwrap();
        let bank_row = kirja_core::StatementRow::from_draft(&draft, "1910", true, "Maksu");
        let item = StatementVoucher {
            draft,
            invoice: Some(to_pay(&store, &id)),
            payroll: None,
            bank_row,
        };
        // The open amount stays the same, but the credit note is in the books again.
        reverse(&mut store, &undo.id, day);
        assert_eq!(store.get_invoice(&id).unwrap().open_gross, dec("80.00"));
        let before = posted(&store);
        assert!(matches!(
            store.commit_statement_vouchers(vec![item], &unasked()),
            Err(StorageError::InvoicePostingsChanged(_))
        ));
        assert_eq!(posted(&store), before);
        assert_eq!(
            store.get_invoice(&id).unwrap().status,
            InvoiceStatus::Issued
        );
    }

    #[test]
    fn a_ledger_of_a_newer_version_opens_only_for_the_integrity_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("uusi.kirja");
        let store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: date("2026-01-01"),
                fiscal_year_end: date("2026-12-31"),
            },
        )
        .unwrap();
        store
            .connection()
            .execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (9999, '2030-01-01')",
                [],
            )
            .unwrap();
        drop(store);
        for opened in [LedgerStore::open(&path), LedgerStore::open_read_only(&path)] {
            assert!(matches!(opened, Err(StorageError::NewerLedger)));
        }
        let store = LedgerStore::open_for_check(&path).unwrap();
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn invoice_that_an_earlier_version_marked_credited_is_open_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vanha.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let [open, paid, cent, full] = [false, true, false, false].map(|pay| {
            let inv = issue(&mut store, &sales_input(&fy, vec![line("0.06", "25.5")]));
            if pay {
                store.mark_invoice_paid(&inv.id, inv.issue_date).unwrap();
            }
            inv
        });
        let credit = |store: &mut LedgerStore, inv: &Invoice, net: &str| {
            let ids = credit_drafts(store, inv, vec![vec![line(net, "25.5")]]);
            book(store, &ids[0]).unwrap();
            ids[0].clone()
        };
        credit(&mut store, &open, "0.02");
        credit(&mut store, &paid, "0.02");
        let cent_note = credit(&mut store, &cent, "0.04");
        credit(&mut store, &full, "0.06");
        // Earlier versions marked every one of them credited. One of them also credited all of the
        // net amount but a cent too little VAT.
        let raw = rusqlite::Connection::open(&path).unwrap();
        for inv in [&open, &paid, &cent] {
            raw.execute(
                "UPDATE invoices SET status = 'credited' WHERE id = ?1",
                [&inv.id],
            )
            .unwrap();
        }
        let triggers: Vec<(String, String)> = raw
            .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'trg_invoice%'")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (name, _) in &triggers {
            raw.execute(&format!("DROP TRIGGER {name}"), []).unwrap();
        }
        raw.execute(
            "UPDATE invoice_lines SET line_net = '0.06' WHERE invoice_id = ?1",
            [&cent_note],
        )
        .unwrap();
        raw.execute(
            "UPDATE invoices SET subtotal_net = '0.06', total_gross = '0.07' WHERE id = ?1",
            [&cent_note],
        )
        .unwrap();
        for (_, sql) in &triggers {
            raw.execute(sql, []).unwrap();
        }
        drop((raw, store));

        let store = LedgerStore::open_read_only(&path).unwrap();
        let status = |id: &str| {
            let inv = store.get_invoice(id).unwrap();
            (inv.status, inv.open_gross)
        };
        assert_eq!(status(&open.id), (InvoiceStatus::Issued, dec("0.05")));
        assert_eq!(status(&paid.id), (InvoiceStatus::Paid, dec("0.00")));
        assert_eq!(status(&cent.id), (InvoiceStatus::Credited, dec("0.00")));
        assert_eq!(status(&full.id), (InvoiceStatus::Credited, dec("0.00")));
        for (filter, count) in [
            (InvoiceStatus::Issued, 1 + 4),
            (InvoiceStatus::Paid, 1),
            (InvoiceStatus::Credited, 2),
        ] {
            let found = store.list_invoices(None, Some(filter)).unwrap();
            assert_eq!(found.len(), count, "{filter:?}");
        }
        drop(store);

        // The open one is paid as usual, although its stored status can't change any more.
        let mut store = LedgerStore::open(&path).unwrap();
        let settled = store
            .record_invoice_payment(&open.id, open.issue_date, None, true, Some(dec("0.05")))
            .unwrap();
        assert_eq!(settled.invoice.status, InvoiceStatus::Paid);
        assert!(settled.invoice.payment_voucher_id.is_some());
        assert_eq!(stored_status(&store, &open.id), "credited");
        assert!(store.list_open_invoices(None).unwrap().is_empty());
        assert!(store
            .record_invoice_payment(&open.id, open.issue_date, None, true, None)
            .is_err());
        // The rest of the paid one can still be credited.
        let rest = store
            .create_credit_note_draft(&paid.id, paid.issue_date, None)
            .unwrap();
        book(&mut store, &rest.id).unwrap();
        assert_eq!(
            store.get_invoice(&paid.id).unwrap().status,
            InvoiceStatus::Credited
        );
        assert!(store.verify_integrity().unwrap().ok);
    }
    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn pay(store: &mut LedgerStore, id: &str, on: &str) -> SettledInvoice {
        store
            .record_invoice_payment(id, date(on), None, true, None)
            .unwrap()
    }

    fn reverse(store: &mut LedgerStore, voucher_id: &str, on: &str) -> kirja_core::Voucher {
        store
            .reverse_voucher(voucher_id, date(on), None, None)
            .unwrap()
    }

    #[test]
    fn reversing_the_payment_opens_the_invoice_in_a_later_year_too() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
        let first = pay(&mut store, &inv.id, "2026-05-02")
            .payment_voucher
            .unwrap();
        store.lock_fiscal_year(&fy).unwrap();
        store
            .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
            .unwrap();
        let suggested = store.suggest_reversal_date(&first.id).unwrap();
        assert_eq!(suggested.date, Some(date("2027-01-01")));
        assert_eq!(
            suggested.invoices,
            [ReversalInvoiceChange {
                invoice_number: inv.invoice_number,
                status: InvoiceStatus::Issued
            }]
        );
        let undo = reverse(&mut store, &first.id, "2027-01-02");

        let open = store.get_invoice(&inv.id).unwrap();
        assert_eq!(open.status, InvoiceStatus::Issued);
        assert_eq!(open.open_gross, dec("125.50"));
        assert_eq!((open.paid_at, &open.payment_voucher_id), (None, &None));
        assert!(open.payments[0].is_cancelled);
        assert_eq!(store.list_open_invoices(Some(&fy)).unwrap(), [open]);
        assert!(store
            .list_invoices(None, Some(InvoiceStatus::Paid))
            .unwrap()
            .is_empty());
        let summary = store.receivables_summary(None, date("2027-01-03")).unwrap();
        assert_eq!(summary.total_open_gross, dec("125.50"));
        assert_eq!((summary.open_count, summary.paid_count), (1, 0));

        // Paid again, and again after that.
        let second = pay(&mut store, &inv.id, "2027-01-04");
        assert_eq!(second.invoice.status, InvoiceStatus::Paid);
        assert_eq!(second.invoice.paid_at, Some(date("2027-01-04")));
        let second = second.payment_voucher.unwrap();
        assert!(store
            .record_invoice_payment(&inv.id, date("2027-01-05"), None, true, None)
            .is_err());

        // Bringing the first payment back now would book the payment twice.
        let before = posted(&store);
        for err in [
            store.suggest_reversal_date(&undo.id).unwrap_err(),
            store
                .reverse_voucher(&undo.id, date("2027-01-06"), None, None)
                .unwrap_err(),
        ] {
            assert!(matches!(err, StorageError::InvoicePaidAgain { .. }));
            assert!(err.to_string().contains(&format!(
                "{}-{:04} (4.1.2027)",
                second.series_code, second.voucher_number
            )));
        }
        assert_eq!(posted(&store), before);

        // It is possible once the second one has been cancelled.
        let undo_second = reverse(&mut store, &second.id, "2027-01-06");
        assert_eq!(
            store.get_invoice(&inv.id).unwrap().status,
            InvoiceStatus::Issued
        );
        assert_eq!(
            store.invoices_changed_by_reversal(&undo.id).unwrap()[0].status,
            InvoiceStatus::Paid
        );
        reverse(&mut store, &undo.id, "2027-01-07");
        let paid = store.get_invoice(&inv.id).unwrap();
        assert_eq!(paid.status, InvoiceStatus::Paid);
        assert_eq!(paid.payment_voucher_id.as_deref(), Some(&*first.id));
        assert_eq!(paid.paid_at, Some(first.entry_date));
        assert_eq!(
            store
                .list_invoices(None, Some(InvoiceStatus::Paid))
                .unwrap(),
            [paid]
        );
        // Now the second one is the extra payment.
        assert!(matches!(
            store.reverse_voucher(&undo_second.id, date("2027-01-08"), None, None),
            Err(StorageError::InvoicePaidAgain { .. })
        ));
        assert_eq!(
            posted(&store),
            expect(&[("1910", "125.50"), ("2939", "-25.50"), ("3000", "-100.00")])
        );
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn open_invoices_and_drafts_of_other_years_are_current() {
        let (mut store, fy) = test_ledger();
        let sale = |store: &mut LedgerStore, fy: &str, on: &str| {
            let mut input = sales_input(fy, vec![line("100.00", "25.5")]);
            (input.issue_date, input.due_date) = (date(on), date(on));
            issue(store, &input)
        };
        let next = store
            .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
            .unwrap()
            .id;
        let open = sale(&mut store, &fy, "2026-12-15");
        let paid = sale(&mut store, &fy, "2026-12-15");
        pay(&mut store, &paid.id, "2027-01-10");
        let reopened = sale(&mut store, &fy, "2026-12-15");
        let payment = pay(&mut store, &reopened.id, "2027-01-10");
        reverse(
            &mut store,
            &payment.payment_voucher.unwrap().id,
            "2027-01-11",
        );
        let paid_again = sale(&mut store, &fy, "2026-12-15");
        let payment = pay(&mut store, &paid_again.id, "2027-01-10");
        reverse(
            &mut store,
            &payment.payment_voucher.unwrap().id,
            "2027-01-11",
        );
        pay(&mut store, &paid_again.id, "2027-01-12");
        let marked_paid = sale(&mut store, &fy, "2026-12-15");
        store
            .mark_invoice_paid(&marked_paid.id, date("2026-12-20"))
            .unwrap();
        // Marked as credited by an earlier version, although nothing or only a part is credited.
        let partly = sale(&mut store, &fy, "2026-12-15");
        let note = credit_drafts(&mut store, &partly, vec![vec![line("40.00", "25.5")]]);
        book(&mut store, &note[0]).unwrap();
        let credited = sale(&mut store, &fy, "2026-12-15");
        let full = store
            .create_credit_note_draft(&credited.id, date("2026-12-16"), None)
            .unwrap();
        book(&mut store, &full.id).unwrap();
        store
            .connection()
            .execute(
                "UPDATE invoices SET status = 'credited' WHERE id = ?1",
                [&partly.id],
            )
            .unwrap();
        let draft = store
            .create_invoice(&sales_input(&fy, vec![line("1.00", "0")]))
            .unwrap();
        let own_paid = sale(&mut store, &next, "2027-02-01");
        pay(&mut store, &own_paid.id, "2027-02-02");
        let own_open = sale(&mut store, &next, "2027-02-01");

        let ids = |list: Vec<Invoice>| list.into_iter().map(|i| i.id).collect::<Vec<_>>();
        // The newest number first
        assert_eq!(
            ids(store.list_current_invoices(Some(&next)).unwrap()),
            [&own_open, &own_paid, &draft, &partly, &reopened, &open].map(|i| i.id.clone())
        );
        // Both ways, and with the same content as in the full list.
        let all = store.list_invoices(None, None).unwrap();
        for year in [&fy, &next] {
            let expected: Vec<Invoice> = all
                .iter()
                .filter(|i| {
                    i.fiscal_year_id == *year
                        || i.status == InvoiceStatus::Draft
                        || (i.kind == InvoiceKind::Invoice && i.status == InvoiceStatus::Issued)
                })
                .cloned()
                .collect();
            assert_eq!(store.list_current_invoices(Some(year)).unwrap(), expected);
        }
        assert_eq!(store.list_current_invoices(None).unwrap(), all);

        let on = date("2027-03-01");
        let total = store.receivables_summary(None, on).unwrap();
        assert_eq!(
            (total.open_count, total.total_open_gross),
            (4, dec("451.80"))
        );
        assert_eq!(total.aging.overdue_61_plus, dec("326.30"));
        assert_eq!(total.excluded_open_count, 0);
        let one_year = store.receivables_summary(Some(&next), on).unwrap();
        assert_eq!((one_year.open_count, one_year.paid_count), (1, 1));
        assert_eq!(one_year.draft_count, 0);
        assert_eq!(one_year.total_open_gross, dec("125.50"));
        assert_eq!(one_year.excluded_open_count, 3);
        assert_eq!(one_year.excluded_open_gross, dec("326.30"));
    }

    #[test]
    fn a_delivery_in_another_fiscal_year_is_noted() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![line("100.00", "25.5")]);
        let mut noted = |delivery: Option<&str>| {
            input.delivery_date = delivery.map(date);
            let inv = store.create_invoice(&input).unwrap();
            assert_eq!(inv.delivery_date, input.delivery_date);
            store.delivery_year_note(&inv).unwrap()
        };
        assert_eq!(noted(None), None);
        assert_eq!(noted(Some("2026-01-01")), None);
        assert_eq!(noted(Some("2026-12-31")), None);
        assert!(noted(Some("2025-12-31")).unwrap().contains("2025-12-31"));
        assert!(noted(Some("2027-01-01")).is_some());

        // The voucher is still booked by the invoice date, and a credit note keeps the delivery date.
        input.delivery_date = Some(date("2025-12-31"));
        let inv = issue(&mut store, &input);
        let voucher = store
            .get_voucher(inv.voucher_id.as_deref().unwrap())
            .unwrap();
        assert_eq!(voucher.entry_date, input.issue_date);
        let note = store
            .create_credit_note_draft(&inv.id, input.issue_date, None)
            .unwrap();
        assert_eq!(note.delivery_date, input.delivery_date);
        assert_eq!(store.delivery_year_note(&note).unwrap(), None);
    }

    #[test]
    fn a_sale_of_the_ended_year_can_be_booked_by_its_delivery_date() {
        let staged = InvoiceBookingMode::StageVoucher;
        let commit = InvoiceBookingMode::CommitVoucher;
        let (mut store, fy) = test_ledger();
        let next = store
            .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
            .unwrap()
            .id;
        let mut input = sales_input(&next, vec![line("100.00", "25.5")]);
        input.issue_date = date("2027-01-10");
        input.due_date = date("2027-01-24");
        let mut draft = |store: &mut LedgerStore, delivery: Option<&str>| {
            input.delivery_date = delivery.map(date);
            store.create_invoice(&input).unwrap()
        };
        let year = |store: &LedgerStore, inv: &Invoice| {
            let year = store.delivery_booking_year(inv).unwrap();
            year.map(|y| y.id)
        };
        for (delivery, expected) in [
            (None, None),
            (Some("2027-01-02"), None),
            (Some("2028-01-02"), None),
            (Some("2025-12-31"), None),
            (Some("2026-12-20"), Some(&fy)),
        ] {
            let inv = draft(&mut store, delivery);
            assert_eq!(year(&store, &inv).as_ref(), expected, "{delivery:?}");
            if expected.is_none() {
                assert!(matches!(
                    store.finalize_invoice_as_seen(&inv, commit, true, None),
                    Err(StorageError::DeliveryDateNotForVoucher(_))
                ));
            }
        }

        for mode in [commit, staged] {
            let inv = draft(&mut store, Some("2026-12-20"));
            let done = store
                .finalize_invoice_as_seen(&inv, mode, true, None)
                .unwrap();
            // Only the voucher moves. The invoice keeps its date and fiscal year.
            assert_eq!(done.invoice.fiscal_year_id, next);
            assert_eq!(done.invoice.issue_date, inv.issue_date);
            let voucher = match done.staged_voucher {
                Some(d) => store.commit_staged_voucher(&d.id).unwrap(),
                None => done.voucher.unwrap(),
            };
            assert_eq!(voucher.fiscal_year_id, fy);
            assert_eq!(voucher.entry_date, date("2026-12-20"));
            pay(&mut store, &inv.id, "2027-01-20");
            let note = store
                .create_credit_note_draft(&inv.id, date("2027-02-01"), None)
                .unwrap();
            assert_eq!(year(&store, &note), None);
        }
        // The invoice date stays the default, and without a voucher there is nothing to date.
        let inv = draft(&mut store, Some("2026-12-20"));
        assert!(matches!(
            store.finalize_invoice_as_seen(&inv, InvoiceBookingMode::None, true, None),
            Err(StorageError::DeliveryDateNotForVoucher(_))
        ));
        let voucher = book(&mut store, &inv.id).unwrap().voucher.unwrap();
        assert_eq!(voucher.entry_date, date("2027-01-10"));
        assert!(store.verify_integrity().unwrap().ok);

        // A locked VAT period, and then a locked year, end the offer for the days in them.
        let november = draft(&mut store, Some("2026-11-30"));
        let december = draft(&mut store, Some("2026-12-01"));
        store
            .lock_vat_period(&fy, date("2026-11-01"), date("2026-11-30"))
            .unwrap();
        assert_eq!(year(&store, &november), None);
        assert_eq!(year(&store, &december).as_ref(), Some(&fy));
        store.lock_fiscal_year(&fy).unwrap();
        assert_eq!(year(&store, &december), None);
        for mode in [commit, staged] {
            assert!(matches!(
                store.finalize_invoice_as_seen(&december, mode, true, None),
                Err(StorageError::DeliveryDateNotForVoucher(_))
            ));
        }
    }

    #[test]
    fn a_later_locked_year_ends_the_offer_of_the_delivery_date() {
        let (mut store, _) = test_ledger();
        let year = |y: i32| {
            let day = |md: &str| date(&format!("{y}-{md}"));
            store
                .create_fiscal_year(&y.to_string(), day("01-01"), day("12-31"))
                .unwrap()
                .id
        };
        let (next, last) = (year(2027), year(2028));
        let mut input = sales_input(&next, vec![line("100.00", "25.5")]);
        input.issue_date = date("2027-01-10");
        input.due_date = date("2027-01-24");
        input.delivery_date = Some(date("2026-12-20"));
        let inv = store.create_invoice(&input).unwrap();
        assert!(store.delivery_booking_year(&inv).unwrap().is_some());
        // Its opening balances could no longer be corrected.
        store.lock_fiscal_year(&last).unwrap();
        assert!(store.delivery_booking_year(&inv).unwrap().is_none());
        assert!(matches!(
            store.finalize_invoice_as_seen(&inv, InvoiceBookingMode::CommitVoucher, true, None),
            Err(StorageError::DeliveryDateNotForVoucher(_))
        ));
    }

    #[test]
    fn a_period_locked_while_finalizing_refuses_the_delivery_date() {
        let lock_december =
            "INSERT INTO vat_periods (id, fiscal_year_id, start_date, end_date, status, locked_at)
             SELECT 'vp', id, '2026-12-01', '2026-12-31', 'locked', '2027-01-10T12:00:00Z'
             FROM fiscal_years WHERE start_date = '2026-01-01'";
        let lock_next_year = "UPDATE fiscal_years
             SET status = 'locked', locked_at = '2027-01-10T12:00:00Z'
             WHERE start_date = '2027-01-01'";
        for lock in [lock_december, lock_next_year] {
            check_locked_while_finalizing(lock);
        }
    }

    fn check_locked_while_finalizing(lock: &str) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("race.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Testi Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: date("2026-01-01"),
                fiscal_year_end: date("2026-12-31"),
            },
        )
        .unwrap();
        let next = store
            .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
            .unwrap()
            .id;
        let mut input = sales_input(&next, vec![line("100.00", "25.5")]);
        input.issue_date = date("2027-01-10");
        input.due_date = date("2027-01-24");
        input.delivery_date = Some(date("2026-12-20"));
        let inv = store.create_invoice(&input).unwrap();

        // Another process has the write lock and is locking the period.
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let id = inv.id.clone();
        let finalize = std::thread::spawn(move || {
            let staged = InvoiceBookingMode::StageVoucher;
            store.finalize_invoice_as_seen(&inv, staged, true, None)
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(other.execute(lock, []).unwrap(), 1);
        other.execute_batch("COMMIT").unwrap();

        assert!(matches!(
            finalize.join().unwrap(),
            Err(StorageError::DeliveryDateNotForVoucher(_))
        ));
        let store = LedgerStore::open(&path).unwrap();
        assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Draft);
    }

    #[test]
    fn eu_goods_are_not_booked_by_the_delivery_date() {
        let (mut store, _) = test_ledger();
        let next = store
            .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
            .unwrap()
            .id;
        for (code, offered) in [("EU-TAV0", false), ("EU-PALV0", true)] {
            let mut goods = line("100.00", "0");
            goods.vat_code = Some(code.into());
            let mut input = sales_input(&next, vec![goods]);
            input.issue_date = date("2027-01-10");
            input.due_date = date("2027-01-24");
            input.delivery_date = Some(date("2026-12-20"));
            let inv = store.create_invoice(&input).unwrap();
            let year = store.delivery_booking_year(&inv).unwrap();
            assert_eq!(year.is_some(), offered, "{code}");
        }
    }

    #[test]
    fn an_invoice_of_a_locked_year_is_credited_in_the_year_of_the_credit_note() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
        // No year has this date yet.
        let early = store
            .create_credit_note_draft(&inv.id, date("2027-01-10"), None)
            .unwrap();
        assert_eq!(early.fiscal_year_id, fy);
        store.delete_invoice(&early.id).unwrap();

        let next = store
            .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
            .unwrap()
            .id;
        store.lock_fiscal_year(&fy).unwrap();
        let note = store
            .create_credit_note_draft(&inv.id, date("2027-01-10"), None)
            .unwrap();
        assert_eq!(note.fiscal_year_id, next);
        let booked = book(&mut store, &note.id).unwrap().voucher.unwrap();
        assert_eq!(booked.fiscal_year_id, next);
        assert_eq!(
            store.get_invoice(&inv.id).unwrap().status,
            InvoiceStatus::Credited
        );
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn a_statement_can_pay_a_reopened_invoice() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
        let invoice = to_pay(&store, &inv.id);
        let statement = |on: &str| {
            let draft = VoucherDraft {
                fiscal_year_id: fy.clone(),
                series_code: "PA".into(),
                entry_date: date(on),
                description: "Maksu".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("125.50")),
                    VoucherLineDraft::credit("1701", dec("125.50")),
                ],
            };
            let bank_row = kirja_core::StatementRow::from_draft(&draft, "1910", true, "Maksu");
            vec![StatementVoucher {
                draft,
                invoice: Some(invoice.clone()),
                payroll: None,
                bank_row,
            }]
        };
        for on in ["2026-05-02", "2026-05-03"] {
            let open = store.list_open_invoices(None).unwrap();
            assert!(kirja_core::match_reference_to_open_invoice(
                &inv.reference_number,
                dec("125.50"),
                &open
            )
            .is_some());
            store
                .commit_statement_vouchers(statement(on), &unasked())
                .unwrap();
            let paid = store.get_invoice(&inv.id).unwrap();
            assert_eq!(paid.status, InvoiceStatus::Paid);
            assert_eq!(paid.paid_at, Some(date(on)));
            reverse(&mut store, &paid.payment_voucher_id.unwrap(), "2026-05-04");
        }
        assert_eq!(store.get_invoice(&inv.id).unwrap().payments.len(), 2);
        // The same bank transaction again: its voucher was cancelled, so it is new.
        store
            .commit_statement_vouchers(statement("2026-05-02"), &unasked())
            .unwrap();
    }

    #[test]
    fn a_cash_basis_payment_with_credit_notes_can_be_reversed_and_booked_again() {
        for note_first in [true, false] {
            let (mut store, fy) = test_ledger();
            let id = store
                .create_invoice(&sales_input(&fy, vec![line("300.00", "25.5")]))
                .unwrap()
                .id;
            let inv = store
                .finalize_invoice(&id, InvoiceBookingMode::None, None)
                .unwrap()
                .invoice;
            let ids = credit_drafts(&mut store, &inv, vec![vec![line("50.00", "25.5")]]);
            let credit = |store: &mut LedgerStore| {
                store
                    .finalize_invoice(&ids[0], InvoiceBookingMode::None, None)
                    .unwrap();
            };
            if note_first {
                credit(&mut store);
            }
            let first = pay(&mut store, &id, "2026-05-02").payment_voucher.unwrap();
            if !note_first {
                credit(&mut store);
            }
            reverse(&mut store, &first.id, "2026-05-03");
            assert_eq!(posted(&store), expect(&[]));
            let open = store.get_invoice(&id).unwrap();
            assert_eq!(open.status, InvoiceStatus::Issued);
            assert_eq!(open.open_gross, dec("313.75"));
            pay(&mut store, &id, "2026-05-04");
            assert_eq!(
                posted(&store),
                expect(&[("1910", "313.75"), ("2939", "-63.75"), ("3000", "-250.00")])
            );
        }
    }

    #[test]
    fn only_a_full_reversal_of_a_booked_payment_opens_the_invoice() {
        let (mut store, fy) = test_ledger();
        let [marked, booked, credited] =
            [(); 3].map(|_| issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")])));
        store
            .mark_invoice_paid(&marked.id, date("2026-05-02"))
            .unwrap();
        let sale = marked.voucher_id.clone().unwrap();
        reverse(&mut store, &sale, "2026-05-03");
        assert_eq!(
            store.get_invoice(&marked.id).unwrap().status,
            InvoiceStatus::Paid
        );

        let payment = pay(&mut store, &booked.id, "2026-05-02")
            .payment_voucher
            .unwrap();
        let mut part = payment.build_reversal_draft(date("2026-05-03"), "KO", None);
        for l in &mut part.lines {
            l.amount = dec("25.50");
        }
        store.commit_voucher(part).unwrap();
        assert_eq!(
            store.get_invoice(&booked.id).unwrap().status,
            InvoiceStatus::Paid
        );

        // Fully credited after the payment: nothing is open without the payment either.
        let payment = pay(&mut store, &credited.id, "2026-05-02")
            .payment_voucher
            .unwrap();
        let ids = credit_drafts(&mut store, &credited, vec![vec![line("100.00", "25.5")]]);
        book(&mut store, &ids[0]).unwrap();
        assert!(store
            .invoices_changed_by_reversal(&payment.id)
            .unwrap()
            .is_empty());
        reverse(&mut store, &payment.id, "2026-05-03");
        let inv = store.get_invoice(&credited.id).unwrap();
        assert_eq!(inv.status, InvoiceStatus::Credited);
        assert_eq!(inv.open_gross, dec("0.00"));

        // Fully credited after the payment was cancelled.
        let again = issue(&mut store, &sales_input(&fy, vec![line("10.00", "25.5")]));
        let payment = pay(&mut store, &again.id, "2026-05-02")
            .payment_voucher
            .unwrap();
        reverse(&mut store, &payment.id, "2026-05-03");
        let ids = credit_drafts(&mut store, &again, vec![vec![line("10.00", "25.5")]]);
        book(&mut store, &ids[0]).unwrap();
        assert_eq!(
            store
                .list_invoices(None, Some(InvoiceStatus::Credited))
                .unwrap()
                .iter()
                .filter(|i| i.kind == InvoiceKind::Invoice)
                .count(),
            2
        );
    }

    #[test]
    fn v11_ledger_opens_its_invoice_and_gets_append_only_payments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vanha.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: date("2026-01-01"),
                fiscal_year_end: date("2026-12-31"),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
        let first = pay(&mut store, &inv.id, "2026-05-02")
            .payment_voucher
            .unwrap();
        let undo = reverse(&mut store, &first.id, "2026-05-03");
        store
            .connection()
            .execute_batch(
                "DROP TABLE invoice_payments; DELETE FROM schema_migrations WHERE version >= 12;",
            )
            .unwrap();
        drop(store);

        let open = LedgerStore::open_read_only(&path).unwrap();
        assert_eq!(
            open.get_invoice(&inv.id).unwrap().status,
            InvoiceStatus::Issued
        );
        assert_eq!(open.list_open_invoices(None).unwrap().len(), 1);
        assert_eq!(
            open.invoices_changed_by_reversal(&undo.id).unwrap().len(),
            1
        );
        assert!(open.verify_integrity().unwrap().ok);
        drop(open);

        let mut store = LedgerStore::open(&path).unwrap();
        pay(&mut store, &inv.id, "2026-05-04");
        assert!(store.verify_integrity().unwrap().ok);
        // The invoice row still has the first payment, which can't be changed.
        let stored: (String, String) = store
            .connection()
            .query_row(
                "SELECT payment_voucher_id, paid_at FROM invoices",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored, (first.id.clone(), "2026-05-02".into()));
        for sql in [
            "UPDATE invoice_payments SET paid_at = '2026-01-01'",
            "DELETE FROM invoice_payments",
        ] {
            let err = store.connection().execute(sql, []).unwrap_err();
            assert!(err.to_string().contains("Recorded invoice payments"));
        }

        // An earlier version could bring the first payment back: that is counted, not hidden.
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute(
            "INSERT INTO vouchers SELECT 'v-old', fiscal_year_id, series_code, voucher_number + 100,
                    entry_date, description, reference, ?1, committed_at, line_count FROM vouchers WHERE id = ?1",
            [&undo.id],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO voucher_lines SELECT 'x' || id, 'v-old', line_no, account_code,
                    CASE side WHEN 'debit' THEN 'credit' ELSE 'debit' END, amount, description,
                    vat_code, vat_rate, vat_amount FROM voucher_lines WHERE voucher_id = ?1",
            [&undo.id],
        )
        .unwrap();
        let twice = store.get_invoice(&inv.id).unwrap();
        assert_eq!(twice.status, InvoiceStatus::Paid);
        assert_eq!(twice.booked_payment_count(), 2);
        let notices = double_payment_notices(&store);
        assert_eq!(notices.len(), 1, "{notices:?}");
        let labels: Vec<_> = twice
            .payments
            .iter()
            .map(|p| {
                let v = store.get_voucher(p.voucher_id.as_deref().unwrap()).unwrap();
                format!(
                    "{} ({})",
                    v.display_number(),
                    v.entry_date.format("%-d.%-m.%Y")
                )
            })
            .collect();
        assert!(
            notices[0].starts_with("Laskulla #1001 (")
                && notices[0].contains(&format!("2 maksua: {}.", labels.join(" ja "))),
            "{notices:?} {labels:?}"
        );
        // Reversing the extra payment is enough.
        let mut copy = LedgerStore::open(&path).unwrap();
        let second = twice.payments[1].voucher_id.clone().unwrap();
        reverse(&mut copy, &second, "2026-05-05");
        assert!(double_payment_notices(&copy).is_empty());
        drop(copy);

        raw.execute("DROP TRIGGER trg_invoice_payments_no_delete", [])
            .unwrap();
        drop((raw, store));
        assert!(LedgerStore::open(&path).is_err());
        let report = LedgerStore::open_read_only(&path)
            .unwrap()
            .verify_integrity()
            .unwrap();
        assert!(report.issues.iter().any(|i| i.check == "invoice_triggers"));
    }

    fn eu_service(net: &str) -> kirja_core::InvoiceLineInput {
        kirja_core::InvoiceLineInput {
            vat_code: Some("ALV0".into()),
            account_code: "3300".into(),
            ..line(net, "0")
        }
    }

    #[test]
    fn eu_service_sales_need_the_buyers_vat_id_to_be_finalized() {
        use kirja_core::BuyerVatIdIssue as Issue;
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![eu_service("500.00")]);
        // Everything can be saved as a draft.
        let draft = store.create_invoice(&input).unwrap();
        assert!(draft.lines[0].reverse_charge);
        for (vat_id, country, expected) in [
            (None, Some("SE"), Issue::NoVatId),
            (
                Some("FI12345671"),
                Some("SE"),
                Issue::VatIdNotFromOtherEuCountry,
            ),
            (
                Some("XI123456789"),
                Some("GB"),
                Issue::VatIdNotFromOtherEuCountry,
            ),
            (
                Some("NO123456789MVA"),
                Some("NO"),
                Issue::VatIdNotFromOtherEuCountry,
            ),
            (Some("SE556677889901"), None, Issue::BuyerCountry),
            (Some("SE556677889901"), Some("Suomi"), Issue::BuyerCountry),
        ] {
            input.buyer_vat_id = vat_id.map(Into::into);
            input.buyer_country = country.map(Into::into);
            store.update_invoice(&draft.id, &input).unwrap();
            for mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
                match store.finalize_invoice(&draft.id, mode, None) {
                    Err(StorageError::BuyerVatIdNeeded { issue, .. }) => {
                        assert_eq!(issue, expected)
                    }
                    other => panic!("{vat_id:?} {country:?}: {other:?}"),
                }
            }
        }
        assert!(store.list_vouchers(&fy, None, None).unwrap().is_empty());

        input.buyer_vat_id = Some("se 556677-8899 01".into());
        input.buyer_country = Some("Ruotsi".into());
        store.update_invoice(&draft.id, &input).unwrap();
        let inv = book(&mut store, &draft.id).unwrap().invoice;
        assert_eq!(inv.buyer_vat_id.as_deref(), Some("SE556677889901"));
        assert_eq!(inv.buyer_country.as_deref(), Some("SE"));

        // The mark is stored: renaming the account doesn't change a finalized invoice.
        let mut account = store.get_account("3300").unwrap().unwrap();
        account.name = "Muu myynti".into();
        store.update_account(&account).unwrap();
        assert!(store.get_invoice(&inv.id).unwrap().lines[0].reverse_charge);
        // The credit note keeps the mark of the invoice, but a new invoice doesn't get one.
        let note = store
            .create_credit_note_draft(&inv.id, inv.issue_date, None)
            .unwrap();
        assert!(note.lines[0].reverse_charge);
        let note = store
            .finalize_invoice(&note.id, InvoiceBookingMode::None, None)
            .unwrap()
            .invoice;
        assert!(note.lines[0].reverse_charge);
        let new = store.create_invoice(&input).unwrap();
        assert!(!new.lines[0].reverse_charge);
        store.delete_invoice(&new.id).unwrap();
        account.name = "EU-palvelumyynti".into();
        store.update_account(&account).unwrap();

        for sql in [
            "UPDATE invoices SET buyer_vat_id = NULL",
            "UPDATE invoices SET buyer_vat_id = 'DE123456789'",
            "UPDATE invoices SET buyer_country = 'DE'",
            "UPDATE invoice_lines SET reverse_charge = 0",
        ] {
            let err = store.connection().execute(sql, []).unwrap_err();
            assert!(
                err.to_string().to_lowercase().contains("finalized"),
                "{sql}: {err}"
            );
        }

        // A credit note has the same buyer and mark.
        let new = store.create_invoice(&input).unwrap();
        let inv = book(&mut store, &new.id).unwrap().invoice;
        let note = store
            .create_credit_note_draft(&inv.id, inv.issue_date, None)
            .unwrap();
        assert_eq!(note.buyer_vat_id, inv.buyer_vat_id);
        assert_eq!(note.buyer_country, inv.buyer_country);
        assert!(note.lines[0].reverse_charge);
        book(&mut store, &note.id).unwrap();
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn other_zero_rated_sales_have_no_reverse_charge() {
        let (mut store, fy) = test_ledger();
        let other = kirja_core::InvoiceLineInput {
            account_code: "3100".into(),
            ..eu_service("100.00")
        };
        let taxed = kirja_core::InvoiceLineInput {
            vat_rate: dec("25.5"),
            vat_code: Some("ALV255".into()),
            ..eu_service("100.00")
        };
        let inv = issue(&mut store, &sales_input(&fy, vec![other, taxed]));
        assert!(!inv.has_reverse_charge());

        // In an imported chart 3300 may be another account.
        let mut account = store.get_account("3300").unwrap().unwrap();
        account.name = "Vientimyynti".into();
        store.update_account(&account).unwrap();
        let inv = issue(&mut store, &sales_input(&fy, vec![eu_service("100.00")]));
        assert!(!inv.has_reverse_charge());
    }

    #[test]
    fn the_vat_code_tells_eu_services_and_goods_apart_on_any_account() {
        let (mut store, fy) = test_ledger();
        let sale = |code: &str, account: &str| kirja_core::InvoiceLineInput {
            vat_code: Some(code.into()),
            account_code: account.into(),
            ..eu_service("100.00")
        };
        let mut input = sales_input(
            &fy,
            vec![
                sale("EU-PALV0", "3100"),
                sale("EU-TAV0", "3300"),
                sale("ALV0", "3100"),
                sale("ALV0", "3300"),
            ],
        );
        let marks = |inv: &Invoice| {
            inv.lines
                .iter()
                .map(|l| l.reverse_charge)
                .collect::<Vec<_>>()
        };
        let draft = store.create_invoice(&input).unwrap();
        assert_eq!(marks(&draft), [true, false, false, true]);
        let reasons: Vec<_> = draft.lines.iter().map(|l| l.vat_reason).collect();
        let (service, goods) = (
            Some(kirja_core::VatReason::EuService),
            Some(kirja_core::VatReason::EuGoods),
        );
        assert_eq!(reasons, [service, goods, None, service]);
        assert!(matches!(
            book(&mut store, &draft.id),
            Err(StorageError::BuyerVatIdNeeded { .. })
        ));
        input.buyer_vat_id = Some("SE556677889901".into());
        input.buyer_country = Some("SE".into());
        store.update_invoice(&draft.id, &input).unwrap();
        let booked = book(&mut store, &draft.id).unwrap();
        assert_eq!(marks(&booked.invoice), [true, false, false, true]);

        let note = store
            .create_credit_note_draft(&draft.id, booked.invoice.issue_date, None)
            .unwrap();
        assert_eq!(marks(&note), [true, false, false, true]);
        book(&mut store, &note.id).unwrap();
        let report = store.verify_integrity().unwrap();
        assert!(report.ok && report.warnings.is_empty());
    }

    #[test]
    fn each_reason_for_0_percent_needs_its_own_buyer_details() {
        use kirja_core::{BuyerVatIdIssue as Issue, VatReason as Reason};
        let (mut store, fy) = test_ledger();
        let (y, fi, se) = (
            Some("1234567-1"),
            Some("FI12345671"),
            Some("SE556677889901"),
        );
        for (code, reason, id, vat_id, country, expected) in [
            (
                "EU-TAV0",
                Reason::EuGoods,
                y,
                None,
                Some("SE"),
                Some(Issue::NoVatId),
            ),
            (
                "EU-TAV0",
                Reason::EuGoods,
                y,
                fi,
                Some("FI"),
                Some(Issue::VatIdNotFromOtherEuCountry),
            ),
            (
                "EU-TAV0",
                Reason::EuGoods,
                None,
                se,
                Some("FI"),
                Some(Issue::BuyerCountry),
            ),
            ("EU-TAV0", Reason::EuGoods, None, se, Some("SE"), None),
            // Northern Ireland follows the EU rules for goods, but not for services.
            (
                "EU-TAV0",
                Reason::EuGoods,
                None,
                Some("XI123456789"),
                Some("GB"),
                None,
            ),
            (
                "EU-PALV0",
                Reason::EuService,
                None,
                Some("XI123456789"),
                Some("GB"),
                Some(Issue::VatIdNotFromOtherEuCountry),
            ),
            (
                "RAK0",
                Reason::Construction,
                None,
                None,
                Some("FI"),
                Some(Issue::NoVatId),
            ),
            ("RAK0", Reason::Construction, y, None, Some("FI"), None),
            ("RAK0", Reason::Construction, None, fi, None, None),
            ("RAK0", Reason::Construction, None, se, Some("SE"), None),
            (
                "ROMU0",
                Reason::ScrapMetal,
                None,
                None,
                None,
                Some(Issue::NoVatId),
            ),
            ("ROMU0", Reason::ScrapMetal, y, None, None, None),
            (
                "ROMU0",
                Reason::ScrapMetal,
                None,
                se,
                Some("SE"),
                Some(Issue::NotFinnish),
            ),
        ] {
            let mut input = sales_input(
                &fy,
                vec![kirja_core::InvoiceLineInput {
                    vat_code: Some(code.into()),
                    account_code: "3100".into(),
                    ..eu_service("100.00")
                }],
            );
            input.buyer_business_id = id.map(Into::into);
            input.buyer_vat_id = vat_id.map(Into::into);
            input.buyer_country = country.map(Into::into);
            let draft = store.create_invoice(&input).unwrap();
            match (book(&mut store, &draft.id), expected) {
                (Ok(booked), None) => {
                    // The reason is stored, so later changes to the rules don't change the invoice.
                    let line = &booked.invoice.lines[0];
                    assert_eq!(line.vat_reason, Some(reason));
                    assert_eq!(line.reverse_charge, reason != Reason::EuGoods);
                    let stored: String = store
                        .connection()
                        .query_row(
                            "SELECT vat_reason FROM invoice_lines WHERE id = ?1",
                            [&line.id],
                            |r| r.get(0),
                        )
                        .unwrap();
                    assert_eq!(stored, reason.as_str());
                    let note = store
                        .create_credit_note_draft(&draft.id, booked.invoice.issue_date, None)
                        .unwrap();
                    let note = book(&mut store, &note.id).unwrap().invoice;
                    assert_eq!(note.lines[0].vat_reason, Some(reason));
                }
                (Err(StorageError::BuyerVatIdNeeded { reason: r, issue }), Some(expected)) => {
                    assert_eq!((r, issue), (reason, expected), "{code} {vat_id:?}");
                }
                (other, _) => panic!("{code} {id:?} {vat_id:?} {country:?}: {other:?}"),
            }
        }
        let err = store
            .connection()
            .execute("UPDATE invoice_lines SET vat_reason = NULL", [])
            .unwrap_err();
        assert!(err.to_string().contains("finalized"), "{err}");
        assert!(store.verify_integrity().unwrap().ok);
    }

    /// The reason for 0 % VAT of an invoice finalized by an earlier version is not known, so nothing
    /// is added to it.
    #[test]
    fn invoices_from_before_the_reason_for_0_percent_stay_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v13.kirja");
        let mut store = ledger_file(&path, TemplateKind::Liikekirjuri);
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        store
            .connection()
            .execute_batch(
                "ALTER TABLE invoice_lines DROP COLUMN vat_reason;
                 ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_at;
                 ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_after;
                 ALTER TABLE invoices DROP COLUMN marked_paid_at;
                 DELETE FROM schema_migrations WHERE version >= 14;",
            )
            .unwrap();
        let goods = kirja_core::InvoiceLineInput {
            vat_code: Some("EU-TAV0".into()),
            account_code: "3100".into(),
            ..eu_service("100.00")
        };
        let mut input = sales_input(&fy, vec![goods, eu_service("50.00")]);
        input.buyer_vat_id = Some("SE556677889901".into());
        input.buyer_country = Some("SE".into());
        let old = store.create_invoice(&input).unwrap().id;
        let draft = store.create_invoice(&input).unwrap().id;
        // As version 13 finalized it: only the mark of the service is stored.
        store
            .connection()
            .execute_batch(&format!(
                "UPDATE invoice_lines SET reverse_charge = 1 WHERE invoice_id = '{old}' AND line_no = 2;
                 UPDATE invoices SET status = 'issued', issued_at = created_at WHERE id = '{old}';"
            ))
            .unwrap();
        drop(store);

        use kirja_core::VatReason::{EuGoods, EuService};
        let reasons = |inv: Invoice| inv.lines.iter().map(|l| l.vat_reason).collect::<Vec<_>>();
        let read_only = LedgerStore::open_read_only(&path).unwrap();
        let before = read_only.get_invoice(&old).unwrap();
        assert_eq!(reasons(before.clone()), [None, Some(EuService)]);
        drop(read_only);

        let mut store = LedgerStore::open(&path).unwrap();
        assert_eq!(store.get_invoice(&old).unwrap(), before);
        let both = [Some(EuGoods), Some(EuService)];
        assert_eq!(reasons(store.get_invoice(&draft).unwrap()), both);
        assert_eq!(reasons(book(&mut store, &draft).unwrap().invoice), both);
        let note = store
            .create_credit_note_draft(&old, before.issue_date, None)
            .unwrap();
        assert_eq!(reasons(book(&mut store, &note.id).unwrap().invoice), both);
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn a_0_percent_line_needs_a_vat_code_from_a_vat_registered_seller() {
        let (mut store, fy) = test_ledger();
        let no_code = || kirja_core::InvoiceLineInput {
            vat_code: None,
            ..line("100.00", "0")
        };
        let set_registered = |store: &mut LedgerStore, registered| {
            store
                .update_organization(&kirja_core::OrganizationBillingUpdate {
                    vat_registered: Some(registered),
                    ..Default::default()
                })
                .unwrap();
        };
        let expected = "Rivi 2: 0 %:n myynnille on valittava ALV-koodi. Vaihtoehdot: \
            ALV0 (Nollaverokannan alainen myynti 0 %), \
            EU-PALV0 (EU-palvelumyynti 0 % (käännetty verovelvollisuus)), \
            EU-TAV0 (EU-tavaramyynti 0 % (yhteisömyynti)), \
            RAK0 (Rakentamispalvelun myynti 0 % (käännetty verovelvollisuus)), \
            ROMU0 (Metalliromun myynti 0 % (käännetty verovelvollisuus)), \
            VEROTON (Arvonlisäveroton tapahtuma).";
        let mut input = sales_input(&fy, vec![line("10.00", "25.5"), no_code()]);
        assert_eq!(
            store.create_invoice(&input).unwrap_err().to_string(),
            expected
        );

        // A seller outside VAT needs none. The draft and the finalized invoice are like those that an
        // earlier version saved, when the seller registers afterwards.
        set_registered(&mut store, false);
        let finalized = issue(&mut store, &input);
        assert_eq!(finalized.lines[1].vat_code, None);
        let draft = store.create_invoice(&input).unwrap();
        set_registered(&mut store, true);

        // The old draft opens, but has to get a code before it is saved or finalized.
        assert_eq!(store.get_invoice(&draft.id).unwrap(), draft);
        for result in [
            book(&mut store, &draft.id).map(|_| ()),
            store.update_invoice(&draft.id, &input).map(|_| ()),
        ] {
            assert_eq!(result.unwrap_err().to_string(), expected);
        }
        assert_eq!(
            store.get_invoice(&draft.id).unwrap().status,
            InvoiceStatus::Draft
        );
        input.lines[1].vat_code = Some("VEROTON".into());
        store.update_invoice(&draft.id, &input).unwrap();
        book(&mut store, &draft.id).unwrap();

        // The finalized invoice is as it was, and can be credited and paid.
        assert_eq!(store.get_invoice(&finalized.id).unwrap(), finalized);
        let note = store
            .create_credit_note_draft(&finalized.id, finalized.issue_date, None)
            .unwrap();
        input.lines = vec![no_code()];
        input.kind = InvoiceKind::CreditNote;
        input.credits_invoice_id = Some(finalized.id.clone());
        store.update_invoice(&note.id, &input).unwrap();
        let note = book(&mut store, &note.id).unwrap().invoice;
        assert_eq!(note.lines[0].vat_code, None);
        let paid = store
            .record_invoice_payment(
                &finalized.id,
                finalized.issue_date,
                Some("1910"),
                true,
                None,
            )
            .unwrap();
        assert_eq!(paid.invoice.status, InvoiceStatus::Paid);
        assert!(store.verify_integrity().unwrap().ok);

        // An invoice without a VAT code has none to copy.
        input.credits_invoice_id = None;
        assert!(store.create_invoice(&input).is_err());
    }

    #[test]
    fn countries_and_vat_ids_are_normalized_when_saved() {
        let (mut store, fy) = test_ledger();
        let mut contact = kirja_core::ContactInput {
            name: "Kund AB".into(),
            business_id: None,
            street_address: None,
            postal_code: None,
            city: None,
            country: Some("sverige".into()),
            email: None,
            phone: None,
            reference_note: None,
            payment_terms_days: None,
            einvoice_address: None,
            einvoice_operator: None,
            vat_id: Some("SE 5566778899 01".into()),
        };
        let saved = store.create_contact(&contact).unwrap();
        assert_eq!(saved.country, "SE");
        assert_eq!(saved.vat_id.as_deref(), Some("SE556677889901"));
        contact.vat_id = Some("SE123".into());
        let err = store.update_contact(&saved.id, &contact).unwrap_err();
        assert!(err.to_string().starts_with("ALV-tunnus 'SE123' ei ole"));
        contact.vat_id = None;
        for (country, expected) in [(None, "FI"), (Some("Atlantis"), "Atlantis")] {
            contact.country = country.map(Into::into);
            let saved = store.update_contact(&saved.id, &contact).unwrap();
            assert_eq!(saved.country, expected);
            assert_eq!(saved.vat_id, None);
        }

        let mut input = sales_input(&fy, vec![line("10.00", "25.5")]);
        input.buyer_vat_id = Some("1234567-1".into());
        assert!(matches!(
            store.create_invoice(&input),
            Err(StorageError::BuyerVatId(_))
        ));
        input.buyer_vat_id = None;
        input.buyer_country = Some("Atlantis".into());
        let inv = store.create_invoice(&input).unwrap();
        assert_eq!(inv.buyer_country.as_deref(), Some("Atlantis"));
    }

    #[test]
    fn v12_ledger_opens_and_its_eu_invoice_can_be_credited() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vanha.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: date("2026-01-01"),
                fiscal_year_end: date("2026-12-31"),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let mut contact = kirja_core::ContactInput {
            name: "Kund AB".into(),
            business_id: None,
            street_address: None,
            postal_code: None,
            city: None,
            country: None,
            email: None,
            phone: None,
            reference_note: None,
            payment_terms_days: None,
            einvoice_address: None,
            einvoice_operator: None,
            vat_id: None,
        };
        let contact_id = store.create_contact(&contact).unwrap().id;
        let mut input = sales_input(&fy, vec![eu_service("500.00")]);
        input.contact_id = Some(contact_id.clone());
        let old = store.create_invoice(&input).unwrap().id;
        let draft = store.create_invoice(&input).unwrap().id;
        // As version 12 left it: no VAT number, and Finland as the country.
        store
            .connection()
            .execute_batch(
                "DROP TRIGGER trg_invoices_issued_vat_id_no_update;
                 ALTER TABLE contacts DROP COLUMN vat_id;
                 ALTER TABLE invoices DROP COLUMN buyer_vat_id;
                 ALTER TABLE invoice_lines DROP COLUMN reverse_charge;
                 ALTER TABLE invoice_lines DROP COLUMN vat_reason;
                 ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_at;
                 ALTER TABLE invoices DROP COLUMN voucher_draft_deleted_after;
                 ALTER TABLE invoices DROP COLUMN marked_paid_at;
                 DELETE FROM schema_migrations WHERE version >= 13;
                 UPDATE contacts SET country = 'Suomi';
                 UPDATE invoices SET buyer_country = 'Suomi';",
            )
            .unwrap();
        store
            .connection()
            .execute(
                "UPDATE invoices SET status = 'issued', issued_at = created_at WHERE id = ?1",
                [&old],
            )
            .unwrap();
        drop(store);

        let open = LedgerStore::open_read_only(&path).unwrap();
        assert!(open.verify_integrity().unwrap().ok);
        assert_eq!(open.list_contacts().unwrap()[0].vat_id, None);
        assert_eq!(open.get_contact(&contact_id).unwrap().country, "Suomi");
        assert!(!open.get_invoice(&old).unwrap().has_reverse_charge());
        assert!(open.get_invoice(&draft).unwrap().has_reverse_charge());
        drop(open);

        let mut store = LedgerStore::open(&path).unwrap();
        assert!(store.verify_integrity().unwrap().ok);
        let inv = store.get_invoice(&old).unwrap();
        assert!(!inv.has_reverse_charge());
        assert_eq!(inv.buyer_country.as_deref(), Some("Suomi"));
        assert!(matches!(
            book(&mut store, &draft),
            Err(StorageError::BuyerVatIdNeeded { .. })
        ));

        // The credit note gets what is missing from the customer.
        contact.vat_id = Some("SE556677889901".into());
        contact.country = Some("SE".into());
        store.update_contact(&contact_id, &contact).unwrap();
        let note = store
            .create_credit_note_draft(&old, inv.issue_date, None)
            .unwrap();
        assert_eq!(note.buyer_vat_id.as_deref(), Some("SE556677889901"));
        assert_eq!(note.buyer_country.as_deref(), Some("SE"));
        book(&mut store, &note.id).unwrap();

        store
            .connection()
            .execute("DROP TRIGGER trg_invoices_issued_vat_id_no_update", [])
            .unwrap();
        drop(store);
        assert!(LedgerStore::open(&path).is_err());
        let report = LedgerStore::open_read_only(&path)
            .unwrap()
            .verify_integrity()
            .unwrap();
        assert!(report.issues.iter().any(|i| i.check == "invoice_triggers"));
    }

    fn with_code(net: &str, vat_rate: &str, code: &str) -> kirja_core::InvoiceLineInput {
        kirja_core::InvoiceLineInput {
            vat_code: Some(code.into()),
            ..line(net, vat_rate)
        }
    }

    /// As an earlier version left them: every line has a VAT code for purchases.
    fn use_purchase_code(store: &LedgerStore, invoice_id: &str) {
        store
            .connection()
            .execute(
                "UPDATE invoice_lines SET vat_code = 'OSTO255' WHERE invoice_id = ?1",
                [invoice_id],
            )
            .unwrap();
    }

    fn set_issued(store: &LedgerStore, invoice_id: &str) {
        store
            .connection()
            .execute(
                "UPDATE invoices SET status = 'issued', issued_at = created_at WHERE id = ?1",
                [invoice_id],
            )
            .unwrap();
    }

    #[test]
    fn sales_invoices_refuse_vat_codes_for_purchases() {
        let (mut store, fy) = test_ledger();
        let draft = store
            .create_invoice(&sales_input(
                &fy,
                vec![with_code("100.00", "25.5", "ALV255")],
            ))
            .unwrap();
        let mut checked = 0;
        for vc in store.list_vat_codes().unwrap() {
            let rate = vc.rate.to_string();
            let lines = vec![
                with_code("100.00", "25.5", "ALV255"),
                with_code("100.00", &rate, &vc.code),
            ];
            let input = sales_input(&fy, lines);
            let results = [
                store.create_invoice(&input).map(|_| ()),
                store.update_invoice(&draft.id, &input).map(|_| ()),
            ];
            for result in results {
                match vc.direction {
                    kirja_core::VatDirection::Sales | kirja_core::VatDirection::Exempt => {
                        result.unwrap()
                    }
                    kirja_core::VatDirection::Purchase
                    | kirja_core::VatDirection::ReverseCharge => assert_eq!(
                        result.unwrap_err().to_string(),
                        format!(
                            "Rivin 2 ALV-koodi {} on ostoille. Valitse myynnin ALV-koodi.",
                            vc.code
                        )
                    ),
                }
            }
            checked += 1;
        }
        assert!(checked >= 13);
        // The code decides, not its name.
        store
            .connection()
            .execute(
                "INSERT INTO vat_codes (code, description, rate, direction, is_active)
                 VALUES ('OMA-MYYNTI', 'Oma', '25.5', 'purchase', 1)",
                [],
            )
            .unwrap();
        assert!(matches!(
            store.create_invoice(&sales_input(
                &fy,
                vec![with_code("1.00", "25.5", "OMA-MYYNTI")]
            )),
            Err(StorageError::PurchaseVatCode { line_no: 1, .. })
        ));
    }

    #[test]
    fn an_old_draft_with_a_purchase_code_is_fixed_or_deleted_but_not_finalized() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![with_code("100.00", "25.5", "ALV255")]);
        let id = store.create_invoice(&input).unwrap().id;
        let other = store.create_invoice(&input).unwrap().id;
        use_purchase_code(&store, &id);
        use_purchase_code(&store, &other);
        assert_eq!(
            store.get_invoice(&id).unwrap().lines[0].vat_code.as_deref(),
            Some("OSTO255")
        );
        for mode in [
            InvoiceBookingMode::CommitVoucher,
            InvoiceBookingMode::StageVoucher,
            InvoiceBookingMode::None,
        ] {
            assert!(matches!(
                store.finalize_invoice(&id, mode, None),
                Err(StorageError::PurchaseVatCode { line_no: 1, .. })
            ));
        }
        assert!(store.list_vouchers(&fy, None, None).unwrap().is_empty());
        assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Draft);
        store.update_invoice(&id, &input).unwrap();
        book(&mut store, &id).unwrap();
        store.delete_invoice(&other).unwrap();
    }

    #[test]
    fn an_invoice_finalized_with_a_purchase_code_is_credited_with_the_same_code() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![with_code("100.00", "25.5", "ALV255")]);
        let id = store.create_invoice(&input).unwrap().id;
        use_purchase_code(&store, &id);
        set_issued(&store, &id);

        let note = store
            .create_credit_note_draft(&id, input.issue_date, None)
            .unwrap();
        assert_eq!(note.lines[0].vat_code.as_deref(), Some("OSTO255"));
        // Only the code that is on the invoice.
        let original = store.get_invoice(&id).unwrap();
        let mut credit = original.build_credit_note_input(input.issue_date, None);
        store.update_invoice(&note.id, &credit).unwrap();
        credit.lines[0].vat_code = Some("EU-OSTO255".into());
        assert!(matches!(
            store.update_invoice(&note.id, &credit),
            Err(StorageError::PurchaseVatCode { .. })
        ));
        // The link gives no permission to an ordinary invoice, or without an invoice.
        credit.lines[0].vat_code = Some("OSTO255".into());
        credit.kind = InvoiceKind::Invoice;
        assert!(store.create_invoice(&credit).is_err());
        credit.kind = InvoiceKind::CreditNote;
        credit.credits_invoice_id = None;
        assert!(store.create_invoice(&credit).is_err());

        // Otherwise the sale is not in the ledger, and there is nothing to credit there.
        store.mark_invoice_paid(&id, input.issue_date).unwrap();
        let voucher = book(&mut store, &note.id).unwrap().voucher.unwrap();
        let sales = voucher.lines.iter().find(|l| l.vat_code.is_some()).unwrap();
        assert_eq!(sales.side, kirja_core::Side::Debit);
        assert_eq!(sales.vat_code.as_deref(), Some("OSTO255"));
        assert!(store.verify_integrity().unwrap().ok);
    }

    /// As an earlier version could save it: a line with any code and rate, and 10,00 € of VAT.
    fn set_line_vat(store: &LedgerStore, invoice_id: &str, code: Option<&str>, rate: &str) {
        store
            .connection()
            .execute(
                "UPDATE invoice_lines SET vat_code = ?2, vat_rate = ?3, line_vat = '10.00',
                        line_gross = '110.00' WHERE invoice_id = ?1",
                [Some(invoice_id), code, Some(rate)],
            )
            .unwrap();
        store
            .connection()
            .execute(
                "UPDATE invoices SET total_vat = '10.00', total_gross = '110.00' WHERE id = ?1",
                [invoice_id],
            )
            .unwrap();
    }

    fn coded_lines(voucher: &kirja_core::Voucher) -> Vec<(&str, String)> {
        voucher
            .lines
            .iter()
            .filter_map(|l| Some((l.vat_code.as_deref()?, l.vat_amount?.to_string())))
            .collect()
    }

    #[test]
    fn an_invoice_line_with_only_a_rate_gets_its_sales_code_or_is_refused() {
        let (mut store, fy) = test_ledger();
        let lines = vec![line("100", "25.5"), line("100", "13.50"), line("100", "14")];
        let inv = store.create_invoice(&sales_input(&fy, lines)).unwrap();
        let codes: Vec<_> = inv.lines.iter().map(|l| l.vat_code.as_deref()).collect();
        assert_eq!(codes, [Some("ALV255"), Some("ALV135"), Some("ALV14")]);

        let bad = [
            (
                line("100", "25"),
                "Rivi 2: Verokannalle 25 % ei ole ALV-koodia. Mahdolliset verokannat: \
                 25,5 % (ALV255), 13,5 % (ALV135), 10 % (ALV10), 0 %.",
            ),
            (
                with_code("100", "10", "ALV255"),
                "Rivi 2: ALV-koodin ALV255 verokanta on 25,5 %, ei 10 %. Valitse ALV-koodi uudelleen.",
            ),
            (
                with_code("100", "10", "ALV0"),
                "Rivi 2: ALV-koodin ALV0 verokanta on 0 %, ei 10 %. Valitse ALV-koodi uudelleen.",
            ),
        ];
        for (bad_line, expected) in bad {
            let mut input = sales_input(&fy, vec![line("1", "0"), bad_line]);
            assert_eq!(
                store.create_invoice(&input).unwrap_err().to_string(),
                expected
            );
            let err = store.update_invoice(&inv.id, &input).unwrap_err();
            assert_eq!(err.to_string(), expected);
            // The list has the rates of the delivery date.
            input.delivery_date = Some(date("2025-12-31"));
            let err = store.create_invoice(&input).unwrap_err().to_string();
            assert_eq!(
                err.contains("14 % (ALV14)"),
                expected.contains("13,5 %"),
                "{err}"
            );
        }
    }

    #[test]
    fn an_old_draft_is_not_finalized_with_vat_that_the_report_would_miss() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100", "10")]);
        for (code, rate) in [(None, "8"), (Some("ALV255"), "10")] {
            let id = store.create_invoice(&input).unwrap().id;
            set_line_vat(&store, &id, code, rate);
            for mode in [
                InvoiceBookingMode::CommitVoucher,
                InvoiceBookingMode::StageVoucher,
                InvoiceBookingMode::None,
            ] {
                assert!(matches!(
                    store.finalize_invoice(&id, mode, None),
                    Err(StorageError::InvoiceLineVat { line_no: 1, .. })
                ));
            }
            assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Draft);
            store.update_invoice(&id, &input).unwrap();
            book(&mut store, &id).unwrap();
        }
        // The code is clear from the rate, so finalizing adds it.
        let id = store.create_invoice(&input).unwrap().id;
        set_line_vat(&store, &id, None, "10");
        let done = book(&mut store, &id).unwrap();
        assert_eq!(done.invoice.lines[0].vat_code.as_deref(), Some("ALV10"));
        assert_eq!(
            coded_lines(&done.voucher.unwrap()),
            [("ALV10", "10.00".into())]
        );
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn an_invoice_finalized_with_wrong_vat_is_credited_with_the_same_vat() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100", "10")]);
        for (code, rate) in [(None, "10"), (None, "8"), (Some("ALV255"), "10")] {
            let id = store.create_invoice(&input).unwrap().id;
            set_line_vat(&store, &id, code, rate);
            set_issued(&store, &id);
            let original = store.get_invoice(&id).unwrap();
            let note = store
                .create_credit_note_draft(&id, input.issue_date, None)
                .unwrap();
            let mut credit = original.build_credit_note_input(input.issue_date, None);
            store.update_invoice(&note.id, &credit).unwrap();
            // Only what is on the invoice.
            credit.lines[0].vat_rate = dec("9");
            assert!(store.update_invoice(&note.id, &credit).is_err());

            let done = book(&mut store, &note.id).unwrap();
            assert_eq!(done.invoice.lines[0].vat_code.as_deref(), code);
            assert_eq!(done.invoice.lines[0].vat_rate, dec(rate));
            assert_eq!(store.get_invoice(&id).unwrap().lines, original.lines);
        }
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn payment_of_an_unbooked_invoice_without_vat_codes_is_booked_with_them() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100", "10")]);
        let day = date("2026-04-10");
        let mut pay = |rate: &str, credit: Option<InvoiceBookingMode>| {
            let id = store.create_invoice(&input).unwrap().id;
            set_line_vat(&store, &id, None, rate);
            set_issued(&store, &id);
            if let Some(mode) = credit {
                let original = store.get_invoice(&id).unwrap();
                let mut credit = original.build_credit_note_input(day, None);
                credit.lines[0].unit_price_net = dec("40");
                let note = store.create_invoice(&credit).unwrap().id;
                store.finalize_invoice(&note, mode, None).unwrap();
            }
            let paid = store
                .record_invoice_payment(&id, day, None, true, None)
                .unwrap();
            assert_eq!(paid.invoice.status, InvoiceStatus::Paid);
            assert_eq!(paid.invoice.lines[0].vat_code, None);
            let voucher = paid.payment_voucher.unwrap();
            coded_lines(&voucher)
                .into_iter()
                .map(|(code, vat)| (code.to_string(), vat))
                .collect::<Vec<_>>()
        };
        let line = |vat: &str| ("ALV10".to_string(), vat.to_string());
        assert_eq!(pay("10", None), [line("10.00")]);
        assert_eq!(
            pay("10", Some(InvoiceBookingMode::None)),
            [line("10.00"), line("-4.00")]
        );
        // The credit note is already in the ledger without a code, so the sale must match it.
        assert!(pay("10", Some(InvoiceBookingMode::CommitVoucher)).is_empty());
        assert!(pay("8", None).is_empty());
    }

    #[test]
    fn payment_does_not_book_unbooked_sales_with_a_purchase_code() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(
            &fy,
            vec![
                with_code("100.00", "25.5", "ALV255"),
                with_code("50.00", "25.5", "ALV255"),
            ],
        );
        let mut unbooked = |store: &mut LedgerStore, wrong_lines: &str| {
            input.invoice_number = None;
            let id = store.create_invoice(&input).unwrap().id;
            store
                .connection()
                .execute(
                    &format!(
                        "UPDATE invoice_lines SET vat_code = 'OSTO255'
                         WHERE invoice_id = ?1 AND line_no IN ({wrong_lines})"
                    ),
                    [&id],
                )
                .unwrap();
            set_issued(store, &id);
            id
        };
        let day = date("2026-04-10");
        let id = unbooked(&mut store, "2");
        let err = store
            .record_invoice_payment(&id, day, None, true, None)
            .unwrap_err();
        assert!(matches!(
            err,
            StorageError::PaymentWithPurchaseVatCode { .. }
        ));
        // A bank statement copies the code from the invoice.
        let draft = store
            .get_invoice(&id)
            .unwrap()
            .build_payment_voucher_draft(&fy, day, "1910", &Default::default(), "2939", "MU")
            .unwrap();
        assert!(matches!(
            store.commit_voucher_and_reconcile_invoice(draft, &id),
            Err(StorageError::PaymentWithPurchaseVatCode { .. })
        ));
        assert!(store.list_vouchers(&fy, None, None).unwrap().is_empty());
        assert_eq!(
            store.get_invoice(&id).unwrap().status,
            InvoiceStatus::Issued
        );

        // Once the wrong line is credited, booked or not, the rest can be paid.
        let mut to_pay = vec![(id, InvoiceBookingMode::None)];
        to_pay.push((unbooked(&mut store, "2"), InvoiceBookingMode::CommitVoucher));
        for (id, mode) in to_pay {
            let original = store.get_invoice(&id).unwrap();
            let mut credit = original.build_credit_note_input(day, None);
            credit.lines.remove(0);
            let note = store.create_invoice(&credit).unwrap().id;
            store.finalize_invoice(&note, mode, None).unwrap();
            store
                .record_invoice_payment(&id, day, None, true, None)
                .unwrap();
        }
        // Without a voucher nothing is booked wrong.
        let id = unbooked(&mut store, "1, 2");
        store
            .record_invoice_payment(&id, day, None, false, None)
            .unwrap();
        // The sales and the credits of the wrong code cancel each other in the ledger.
        let net: Decimal = store
            .list_vouchers(&fy, None, None)
            .unwrap()
            .iter()
            .flat_map(|v| &v.lines)
            .filter(|l| l.vat_code.as_deref() == Some("OSTO255"))
            .map(|l| match l.side {
                kirja_core::Side::Credit => l.amount,
                kirja_core::Side::Debit => -l.amount,
            })
            .sum();
        assert_eq!(net, Decimal::ZERO);
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn late_interest_is_statutory_unless_a_rate_is_given() {
        use kirja_core::{LateInterest, STATUTORY_LATE_INTEREST};
        let (mut store, fy) = test_ledger();
        assert_eq!(
            store.organization().unwrap().default_late_interest_pct,
            None
        );
        let mut input = sales_input(&fy, vec![eu_service("500.00")]);
        input.lines[0].account_code = "3000".into();

        // A draft without a rate says the same as the finalized invoice.
        let id = store.create_invoice(&input).unwrap().id;
        let draft = store.get_invoice(&id).unwrap();
        assert_eq!(draft.late_interest_pct, None);
        assert_eq!(draft.late_interest(), Some(LateInterest::Statutory));
        let issued = book(&mut store, &id).unwrap().invoice;
        assert_eq!(
            issued.late_interest_pct.as_deref(),
            Some(STATUTORY_LATE_INTEREST)
        );
        assert_eq!(issued.late_interest(), Some(LateInterest::Statutory));
        assert!(store.verify_integrity().unwrap().ok);
        // A credit note says nothing about interest.
        let note = store
            .create_credit_note_draft(&id, input.issue_date, None)
            .unwrap();
        assert_eq!(note.late_interest(), None);
        let note = book(&mut store, &note.id).unwrap().invoice;
        assert_eq!(
            (note.late_interest_pct.as_deref(), note.late_interest()),
            (None, None)
        );

        // Zero is a rate, and the comma is stored as a point.
        for (typed, stored) in [("0", "0"), ("10,5 %", "10.5")] {
            input.late_interest_pct = Some(typed.into());
            let id = store.create_invoice(&input).unwrap().id;
            let issued = book(&mut store, &id).unwrap().invoice;
            assert_eq!(issued.late_interest(), Some(LateInterest::Rate(stored)));
        }

        // Anything else is refused, also in a draft that an earlier version saved.
        let id = store.create_invoice(&input).unwrap().id;
        input.late_interest_pct = Some("abc".into());
        assert!(store.create_invoice(&input).is_err());
        assert!(store.update_invoice(&id, &input).is_err());
        store
            .connection()
            .execute(
                "UPDATE invoices SET late_interest_pct = 'abc' WHERE id = ?1",
                [&id],
            )
            .unwrap();
        let err = book(&mut store, &id).unwrap_err().to_string();
        assert!(err.contains("Viivästyskorko 'abc'"), "{err}");
        assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Draft);
    }

    #[test]
    fn existing_rates_and_silent_invoices_stay_as_they_are() {
        use kirja_core::LateInterest;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vanha.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "2026".into(),
                fiscal_year_start: date("2026-01-01"),
                fiscal_year_end: date("2026-12-31"),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let input = sales_input(&fy, vec![eu_service("500.00")]);
        let silent = store.create_invoice(&input).unwrap().id;
        let draft = store.create_invoice(&input).unwrap().id;
        // As version 0.16 left them.
        let conn = store.connection();
        conn.execute(
            "UPDATE organization SET default_late_interest_pct = '11.5'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE invoices SET late_interest_pct = '11.5' WHERE id = ?1",
            [&draft],
        )
        .unwrap();
        conn.execute(
            "UPDATE invoices SET status = 'issued', issued_at = created_at WHERE id = ?1",
            [&silent],
        )
        .unwrap();
        drop(store);

        let store = LedgerStore::open(&path).unwrap();
        let org = store.organization().unwrap();
        assert_eq!(org.default_late_interest_pct.as_deref(), Some("11.5"));
        assert_eq!(store.get_invoice(&silent).unwrap().late_interest(), None);
        assert_eq!(
            store.get_invoice(&draft).unwrap().late_interest(),
            Some(LateInterest::Rate("11.5"))
        );
    }

    use kirja_core::{ContactInput, OrganizationBillingUpdate};

    fn contact_input(business_id: &str, country: &str) -> ContactInput {
        ContactInput {
            name: "Asiakas Oy".into(),
            business_id: Some(business_id.into()),
            street_address: None,
            postal_code: None,
            city: None,
            country: Some(country.into()),
            email: None,
            phone: None,
            reference_note: None,
            payment_terms_days: None,
            einvoice_address: None,
            einvoice_operator: None,
            vat_id: None,
        }
    }

    /// What earlier versions let users save.
    const OLD_BILLING: &str = "UPDATE organization SET business_id = '1234567-8',
        vat_id = 'FI12345678', bic = '??', default_late_interest_pct = 'abc'";

    #[test]
    fn invalid_billing_details_are_not_saved() {
        let (mut store, _) = test_ledger();
        let before = store.organization().unwrap();
        type Set = fn(&mut OrganizationBillingUpdate, String);
        let fields: [(Set, &str, &str); 5] = [
            (
                |u, v| u.default_late_interest_pct = Some(v),
                "abc",
                "Viivästyskorko 'abc'",
            ),
            (|u, v| u.bic = Some(v), "??", "BIC-koodi '??'"),
            (|u, v| u.business_id = Some(v), "foo", "Y-tunnus 'foo'"),
            (
                |u, v| u.business_id = Some(v),
                "1234567-8",
                "Y-tunnuksen '1234567-8'",
            ),
            (|u, v| u.vat_id = Some(v), "xx", "ALV-tunnus 'xx'"),
        ];
        for (set, value, message) in fields {
            let mut update = OrganizationBillingUpdate {
                name: Some("Toinen Oy".into()),
                ..Default::default()
            };
            set(&mut update, value.into());
            let err = store.update_organization(&update).unwrap_err().to_string();
            assert!(err.starts_with(message), "{err}");
            assert_eq!(store.organization().unwrap(), before);
        }

        let org = store
            .update_organization(&OrganizationBillingUpdate {
                default_late_interest_pct: Some("10,5 %".into()),
                bic: Some("ndeafihh xxx".into()),
                business_id: Some("123456-2".into()),
                vat_id: Some("fi 0123456-2".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(org.default_late_interest_pct.as_deref(), Some("10.5"));
        assert_eq!(org.bic.as_deref(), Some("NDEAFIHHXXX"));
        assert_eq!(org.business_id.as_deref(), Some("0123456-2"));
        assert_eq!(org.vat_id.as_deref(), Some("FI01234562"));
        assert!(org.billing_issues().is_empty());

        // Everything can be left empty.
        let org = store
            .update_organization(&OrganizationBillingUpdate {
                default_late_interest_pct: Some("statutory".into()),
                bic: Some(" ".into()),
                business_id: Some(String::new()),
                vat_id: Some(String::new()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            (
                org.default_late_interest_pct,
                org.bic,
                org.business_id,
                org.vat_id
            ),
            (None, None, None, None)
        );
    }

    #[test]
    fn new_ledger_needs_a_valid_business_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("uusi.kirja");
        let params = |id: &str| InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: Some(id.into()),
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: date("2026-01-01"),
            fiscal_year_end: date("2026-12-31"),
        };
        let err = LedgerStore::create(&path, params("foo")).err().unwrap();
        assert!(err.to_string().starts_with("Y-tunnus 'foo'"), "{err}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        let org = LedgerStore::create(&path, params("123456-2"))
            .unwrap()
            .organization()
            .unwrap();
        assert_eq!(org.business_id.as_deref(), Some("0123456-2"));
        assert_eq!(org.vat_id.as_deref(), Some("FI01234562"));
    }

    #[test]
    fn old_invalid_billing_details_only_prevent_finalizing() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![eu_service("500.00")]);
        input.lines[0].account_code = "3000".into();
        let issued = store.create_invoice(&input).unwrap().id;
        let issued = book(&mut store, &issued).unwrap().invoice;
        store.connection().execute_batch(OLD_BILLING).unwrap();

        // The desktop app sends every field, also those that were not changed.
        let all = OrganizationBillingUpdate {
            business_id: Some("1234567-8".into()),
            vat_id: Some("FI12345678".into()),
            bic: Some("??".into()),
            default_late_interest_pct: Some("abc".into()),
            phone: Some("040 123 4567".into()),
            ..Default::default()
        };
        let org = store.update_organization(&all).unwrap();
        assert_eq!(org.phone.as_deref(), Some("040 123 4567"));
        assert_eq!(org.business_id.as_deref(), Some("1234567-8"));
        let issues: Vec<String> = org.billing_issues().iter().map(|i| i.to_string()).collect();
        assert_eq!(issues.len(), 4, "{issues:?}");
        for value in ["'1234567-8'", "'FI12345678'", "'??'", "'abc'"] {
            assert!(issues.iter().any(|i| i.contains(value)), "{issues:?}");
        }
        // Another invalid value is refused.
        let changed = OrganizationBillingUpdate {
            bic: Some("???".into()),
            ..all
        };
        assert!(store.update_organization(&changed).is_err());

        // Drafts can be saved, but each invalid value must be corrected before finalizing.
        let draft = store.create_invoice(&input).unwrap().id;
        let fixes = [
            ("1234567-8", "business_id = '1234567-1'"),
            ("??", "bic = 'NDEAFIHH'"),
            ("FI12345678", "vat_id = 'FI12345671'"),
        ];
        for (value, fix) in fixes {
            let err = book(&mut store, &draft).unwrap_err();
            assert!(matches!(err, StorageError::SellerDetails(_)), "{err}");
            assert!(err.to_string().contains(&format!("'{value}'")), "{err}");
            assert!(store.prepare_invoice_for_pdf(&draft).is_err());
            store
                .connection()
                .execute(&format!("UPDATE organization SET {fix}"), [])
                .unwrap();
        }
        // The default late interest is not on this invoice.
        book(&mut store, &draft).unwrap();
        // The earlier invoice did not change, and can still be exported.
        assert_eq!(store.prepare_invoice_for_pdf(&issued.id).unwrap(), issued);
    }

    #[test]
    fn vat_id_of_an_unregistered_seller_is_not_printed_or_checked() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![eu_service("500.00")]);
        input.lines[0].account_code = "3000".into();
        let draft = store.create_invoice(&input).unwrap().id;
        store
            .connection()
            .execute(
                "UPDATE organization SET vat_id = 'xx', vat_registered = 0",
                [],
            )
            .unwrap();
        assert!(store.organization().unwrap().billing_issues().is_empty());
        book(&mut store, &draft).unwrap();
    }

    #[test]
    fn customers_business_id_is_checked_if_finnish() {
        let (mut store, _) = test_ledger();
        for id in ["foo", "1234567-8"] {
            let err = store.create_contact(&contact_input(id, "FI")).unwrap_err();
            assert!(matches!(err, StorageError::BuyerBusinessId(_)), "{err}");
            assert!(err.to_string().contains(id), "{err}");
        }
        assert_eq!(
            store
                .create_contact(&contact_input("123456-2", "Suomi"))
                .unwrap()
                .business_id
                .as_deref(),
            Some("0123456-2")
        );
        // No country is saved as Finland, but the VAT number tells that the customer is not.
        let mut swedish = contact_input("556677-8899", "");
        swedish.vat_id = Some("SE556677889901".into());
        let saved = store.create_contact(&swedish).unwrap();
        assert_eq!(saved.business_id.as_deref(), Some("556677-8899"));
        assert_eq!(saved.business_id_issue(), None);

        // Finland as the new country makes the same ID invalid.
        let id = store
            .create_contact(&contact_input("556677-8899", "SE"))
            .unwrap()
            .id;
        assert!(store
            .update_contact(&id, &contact_input("556677-8899", "FI"))
            .is_err());

        // An old invalid ID stays until it is changed.
        store
            .connection()
            .execute(
                "UPDATE contacts SET business_id = '1234567-8', country = 'FI' WHERE id = ?1",
                [&id],
            )
            .unwrap();
        let mut input = contact_input("1234567-8", "FI");
        input.phone = Some("040 123 4567".into());
        let saved = store.update_contact(&id, &input).unwrap();
        assert_eq!(saved.phone, input.phone);
        assert!(saved.business_id_issue().is_some());
        input.business_id = Some("1234567-9".into());
        assert!(store.update_contact(&id, &input).is_err());
        input.business_id = None;
        assert_eq!(store.update_contact(&id, &input).unwrap().business_id, None);
    }

    #[test]
    fn buyers_business_id_on_invoices() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![eu_service("500.00")]);
        input.lines[0].account_code = "3000".into();
        input.buyer_country = Some("FI".into());
        input.buyer_vat_id = None;
        input.buyer_business_id = Some("123456-2".into());
        let draft = store.create_invoice(&input).unwrap();
        assert_eq!(draft.buyer_business_id.as_deref(), Some("0123456-2"));
        input.buyer_business_id = Some("1234567-8".into());
        assert!(store.create_invoice(&input).is_err());
        assert!(store.update_invoice(&draft.id, &input).is_err());
        input.buyer_country = Some("SE".into());
        store.create_invoice(&input).unwrap();

        // A draft from an earlier version can be edited, but not finalized.
        input.buyer_country = Some("FI".into());
        let old = "UPDATE invoices SET buyer_business_id = '1234567-8' WHERE id = ?1";
        store.connection().execute(old, [&draft.id]).unwrap();
        input.notes = Some("Kiitos".into());
        let saved = store.update_invoice(&draft.id, &input).unwrap();
        assert_eq!(saved.notes.as_deref(), Some("Kiitos"));
        let err = book(&mut store, &draft.id).unwrap_err();
        assert!(matches!(err, StorageError::BuyerBusinessId(_)), "{err}");
        assert_eq!(
            store.get_invoice(&draft.id).unwrap().status,
            InvoiceStatus::Draft
        );

        // An invoice that was finalized with it can be credited, but not with another invalid ID.
        store
            .connection()
            .execute(
                "UPDATE invoices SET status = 'issued', issued_at = created_at WHERE id = ?1",
                [&draft.id],
            )
            .unwrap();
        let note = store
            .create_credit_note_draft(&draft.id, input.issue_date, None)
            .unwrap();
        assert_eq!(note.buyer_business_id.as_deref(), Some("1234567-8"));
        input.kind = InvoiceKind::CreditNote;
        input.credits_invoice_id = Some(draft.id.clone());
        input.buyer_business_id = Some("1234567-9".into());
        assert!(store.update_invoice(&note.id, &input).is_err());
        input.buyer_business_id = Some("1234567-8".into());
        store.update_invoice(&note.id, &input).unwrap();
        book(&mut store, &note.id).unwrap();
    }

    /// The VAT warnings of the pending drafts, and those of the integrity check.
    fn vat_warnings(store: &LedgerStore) -> Vec<String> {
        let drafts = store
            .list_staged_vouchers(None, Some(kirja_core::StagedVoucherStatus::Pending))
            .unwrap();
        let staged = drafts
            .iter()
            .flat_map(|d| store.staged_vat_warnings(d).unwrap());
        let report = store.verify_integrity().unwrap();
        assert!(report.ok);
        staged
            .map(|w| w.to_string())
            .chain(report.warnings.into_iter().map(|w| w.message))
            .collect()
    }

    #[test]
    fn vouchers_made_by_kirja_give_no_vat_warnings() {
        let (mut store, fy) = test_ledger();
        let day = date("2026-04-01");
        let mixed = || {
            vec![
                line("33.33", "25.5"),
                line("0.02", "25.5"),
                line("99.99", "13.5"),
                line("10.01", "10"),
                with_code("50.00", "0", "ALV0"),
            ]
        };
        for mode in [
            InvoiceBookingMode::CommitVoucher,
            InvoiceBookingMode::StageVoucher,
            InvoiceBookingMode::None,
        ] {
            let id = store.create_invoice(&sales_input(&fy, mixed())).unwrap().id;
            let inv = store.finalize_invoice(&id, mode, None).unwrap().invoice;
            let mut input = inv.build_credit_note_input(day, None);
            input.lines.truncate(2);
            let note = store.create_invoice(&input).unwrap().id;
            store.finalize_invoice(&note, mode, None).unwrap();
            pay(&mut store, &id, "2026-04-10");
        }

        // The last credit note gets the VAT that is left: 0.10 for 0.20, although the rate gives 0.05.
        let cents = store
            .create_invoice(&sales_input(&fy, vec![line("0.02", "25.5"); 10]))
            .unwrap()
            .id;
        let inv = book(&mut store, &cents).unwrap().invoice;
        let credit = credit_drafts(&mut store, &inv, vec![vec![line("0.20", "25.5")]]).remove(0);
        let note = store
            .finalize_invoice(&credit, InvoiceBookingMode::StageVoucher, None)
            .unwrap()
            .invoice;
        assert_eq!(note.total_vat, dec("0.10"));

        assert_eq!(vat_warnings(&store), Vec::<String>::new());
        commit_all(&mut store, &fy).unwrap();
        let mut vouchers = store.list_vouchers(&fy, None, None).unwrap();
        // A payment is reversed before the credit note that it was made with, which has an earlier date.
        vouchers.sort_by_key(|v| std::cmp::Reverse(v.entry_date));
        for v in vouchers {
            reverse(&mut store, &v.id, "2026-05-01");
        }
        assert_eq!(vat_warnings(&store), Vec::<String>::new());
    }

    #[test]
    fn a_voucher_with_wrong_vat_is_booked_and_reported_as_a_warning() {
        let (mut store, fy) = test_ledger();
        let draft = |amount: &str, corrects: Option<String>| VoucherDraft {
            fiscal_year_id: fy.clone(),
            series_code: "MU".into(),
            entry_date: date("2026-02-01"),
            description: "Myynti".into(),
            reference: None,
            corrects_voucher_id: corrects,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("1000")),
                VoucherLineDraft::credit("3000", dec("1000")).with_vat(
                    "ALV255",
                    dec("25.5"),
                    dec(amount),
                ),
            ],
        };
        assert_eq!(
            store.vat_warnings(&draft("99", None), None).unwrap().len(),
            2
        );
        // An unknown original is the validation's to refuse.
        let unknown = draft("255", Some("x".into()));
        assert_eq!(store.vat_warnings(&unknown, None).unwrap().len(), 1);

        let v = store.commit_voucher(draft("255", None)).unwrap();
        let report = store.verify_integrity().unwrap();
        assert!(report.ok && report.issues.is_empty());
        assert_eq!(report.warnings.len(), 1);
        assert_eq!(report.warnings[0].check, "vat_report");
        assert!(report.warnings[0].message.contains("2/2026"));
        assert!(report.warnings[0].message.contains("MU-0001"));

        let reversal = v.build_reversal_draft(date("2026-03-01"), "MU", None);
        assert!(store.vat_warnings(&reversal, None).unwrap().is_empty());
        reverse(&mut store, &v.id, "2026-03-01");
        assert_eq!(vat_warnings(&store), Vec::<String>::new());
    }

    #[test]
    fn vat_is_not_posted_to_an_account_with_alv_inside_a_word() {
        let (store, _) = test_ledger();
        assert_eq!(store.default_vat_payable_account().unwrap(), "2939");
        store
            .connection()
            .execute_batch(
                "UPDATE accounts SET is_active = 0 WHERE code IN ('2930', '2939');
                 UPDATE accounts SET name = 'Verovelka' WHERE name LIKE '%arvonlisä%';
                 INSERT INTO accounts SELECT '2900', 'Palvelumaksuvelat', account_type, parent_code,
                     0, NULL, report_group, 1 FROM accounts WHERE code = '2939';",
            )
            .unwrap();
        assert!(store.default_vat_payable_account().is_err());
        store
            .connection()
            .execute(
                "UPDATE accounts SET name = 'Myynnin ALV' WHERE code = '2940'",
                [],
            )
            .unwrap();
        assert_eq!(store.default_vat_payable_account().unwrap(), "2940");
        // The VAT of sales doesn't go to an account of purchases that comes first.
        store
            .connection()
            .execute_batch(
                "UPDATE accounts SET name = 'Myyntialv' WHERE code = '2940';
                 UPDATE accounts SET name = 'Ostoalv' WHERE code = '2900';",
            )
            .unwrap();
        assert_eq!(store.default_vat_payable_account().unwrap(), "2940");
    }

    #[test]
    fn the_delivery_date_decides_the_rates_of_an_invoice() {
        let (mut store, fy) = test_ledger();
        let mut stage = |delivery: Option<&str>, rate: &str| {
            let mut input = sales_input(&fy, vec![line("100.00", rate), line("5.00", rate)]);
            input.delivery_date = delivery.map(date);
            let draft = store.create_invoice(&input).unwrap();
            let on_invoice = kirja_core::invoice_vat_warnings(&draft).len();
            let staged = store
                .finalize_invoice(&draft.id, InvoiceBookingMode::StageVoucher, None)
                .unwrap()
                .staged_voucher
                .unwrap();
            let on_draft = store.staged_vat_warnings(&staged).unwrap().len();
            // Approving the voucher warns about the same as finalizing the invoice.
            assert_eq!(on_invoice, on_draft, "{delivery:?} {rate}");
            (draft.id, on_invoice)
        };
        let (late, count) = stage(Some("2025-12-20"), "14");
        assert_eq!(count, 0);
        assert_eq!(stage(Some("2025-12-20"), "13.5").1, 1);
        assert_eq!(stage(None, "14").1, 1);
        assert_eq!(stage(Some("2026-01-02"), "14").1, 1);
        assert_eq!(stage(Some("2026-01-02"), "13.5").1, 0);

        // A credit note uses the rates of its invoice, whatever its dates are.
        let mut input = store
            .get_invoice(&late)
            .unwrap()
            .build_credit_note_input(date("2026-05-01"), None);
        input.delivery_date = None;
        let note = store.create_invoice(&input).unwrap();
        assert!(kirja_core::invoice_vat_warnings(&note).is_empty());
        let staged = store
            .finalize_invoice(&note.id, InvoiceBookingMode::StageVoucher, None)
            .unwrap()
            .staged_voucher
            .unwrap();
        assert!(store.staged_vat_warnings(&staged).unwrap().is_empty());
    }

    fn trigger_count(store: &LedgerStore) -> usize {
        store
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'trigger'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap() as usize
    }

    /// Turns the ledger into what version 16 left, which had nothing against added lines.
    fn downgrade_to_v16(conn: &rusqlite::Connection) {
        let triggers: String = crate::migrations::V17_TRIGGER_DEFS
            .iter()
            .map(|(name, _)| format!("DROP TRIGGER {name};"))
            .collect();
        conn.execute_batch(&format!(
            "{triggers} ALTER TABLE vouchers DROP COLUMN line_count;
             DELETE FROM schema_migrations WHERE version >= 17;"
        ))
        .unwrap();
    }

    const ADD_LINES: &str = "INSERT INTO voucher_lines (id, voucher_id, line_no, account_code, side, amount) VALUES
         ('vl-a', ?1, (SELECT COUNT(*) + 1 FROM voucher_lines WHERE voucher_id = ?1), '1910', 'debit', '5.00'),
         ('vl-b', ?1, (SELECT COUNT(*) + 2 FROM voucher_lines WHERE voucher_id = ?1), '3000', 'credit', '5.00')";

    #[test]
    fn a_saved_voucher_takes_no_new_lines_and_nothing_takes_its_place() {
        let (mut store, fy_id) = test_ledger();
        let v = store.commit_voucher(simple_draft(&fy_id, "MU", 1)).unwrap();
        let mut memo = simple_draft(&fy_id, "MU", 2);
        memo.lines.clear();
        let memo = store.commit_voucher(memo).unwrap();
        store
            .store_and_attach_receipt(&v.id, "a.pdf", ReceiptMimeType::Pdf, b"%PDF-1.4\n%%EOF\n")
            .unwrap();
        // The same receipt again changes nothing.
        store
            .store_and_attach_receipt(&v.id, "a.pdf", ReceiptMimeType::Pdf, b"%PDF-1.4\n%%EOF\n")
            .unwrap();
        store
            .lock_vat_period(
                &fy_id,
                NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
            )
            .unwrap();

        let conn = store.connection();
        for id in [&v.id, &memo.id] {
            let err = conn.execute(ADD_LINES, [id]).unwrap_err().to_string();
            assert!(err.contains("Lines cannot be added"), "{err}");
        }
        for sql in [
            "INSERT OR REPLACE INTO voucher_lines SELECT * FROM voucher_lines",
            "INSERT OR REPLACE INTO voucher_lines SELECT 'x', voucher_id, 1.5, account_code, side,
                 amount, description, vat_code, vat_rate, vat_amount FROM voucher_lines",
            "INSERT OR REPLACE INTO voucher_lines (rowid, id, voucher_id, line_no, account_code, side, amount)
                 SELECT rowid, 'x', voucher_id, line_no, '1910', side, '9.00' FROM voucher_lines",
            "INSERT OR REPLACE INTO vouchers SELECT * FROM vouchers",
            "INSERT OR REPLACE INTO vouchers SELECT 'v-x', fiscal_year_id, series_code, voucher_number,
                 entry_date, 'Toinen', reference, corrects_voucher_id, committed_at, 4 FROM vouchers",
            "INSERT OR REPLACE INTO fiscal_years SELECT * FROM fiscal_years",
            "INSERT OR REPLACE INTO vat_periods SELECT * FROM vat_periods",
            "INSERT OR REPLACE INTO receipts SELECT * FROM receipts",
            "INSERT OR REPLACE INTO voucher_receipts (rowid, voucher_id, receipt_id, attached_at)
                 SELECT rowid, voucher_id, receipt_id, '' FROM voucher_receipts",
        ] {
            let err = conn.execute(sql, []).unwrap_err().to_string();
            assert!(err.contains("cannot be"), "{sql}: {err}");
        }
        assert_eq!(store.get_voucher(&v.id).unwrap().lines, v.lines);
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);

        // Without the trigger, the number of lines tells.
        let conn = store.connection();
        conn.execute_batch("DROP TRIGGER trg_voucher_lines_saved_no_insert")
            .unwrap();
        conn.execute(ADD_LINES, [&v.id]).unwrap();
        let issues = store.verify_integrity().unwrap().issues;
        let found: Vec<&str> = issues.iter().map(|i| i.check.as_str()).collect();
        assert_eq!(found, ["immutability_triggers", "voucher_lines_added"]);
        assert!(issues[1].message.contains("eri määrä rivejä"));
    }

    #[test]
    fn nothing_takes_the_place_of_an_invoice_an_account_or_a_vat_code() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        store
            .finalize_invoice(&id, InvoiceBookingMode::CommitVoucher, None)
            .unwrap();
        pay(&mut store, &id, "2026-04-01");
        let draft = store.create_invoice(&input).unwrap();
        let conn = store.connection();
        conn.execute(
            "INSERT INTO invoice_payments (invoice_id, paid_at, created_at) VALUES (?1, '2026-04-01', '')",
            [&id],
        )
        .unwrap();
        let before = store.get_invoice(&id).unwrap();
        for table in [
            "accounts",
            "vat_codes",
            "invoices",
            "invoice_lines",
            "invoice_payments",
        ] {
            let issued = match table {
                "invoices" => "WHERE status != 'draft'",
                "invoice_lines" => {
                    "WHERE invoice_id IN (SELECT id FROM invoices WHERE status != 'draft')"
                }
                _ => "",
            };
            let sql = format!("INSERT OR REPLACE INTO {table} SELECT * FROM {table} {issued}");
            let err = conn.execute(&sql, []).unwrap_err().to_string();
            assert!(err.contains("cannot be replaced"), "{table}: {err}");
        }
        for sql in [
            "UPDATE OR REPLACE accounts SET code = '3000' WHERE code = '3010'",
            "UPDATE OR REPLACE accounts SET rowid = (SELECT rowid FROM accounts WHERE code = '3000') WHERE code != '3000'",
            "UPDATE OR REPLACE vat_codes SET code = 'ALV255' WHERE code = 'ALV0'",
            "UPDATE OR REPLACE invoices SET invoice_number = (SELECT invoice_number FROM invoices WHERE status != 'draft') WHERE status = 'draft'",
            "UPDATE OR REPLACE invoice_lines SET id = (SELECT l.id FROM invoice_lines l JOIN invoices i ON i.id = l.invoice_id WHERE i.status != 'draft')
                 WHERE invoice_id = (SELECT id FROM invoices WHERE status = 'draft')",
        ] {
            let err = conn.execute(sql, []).unwrap_err().to_string();
            assert!(err.contains("cannot be replaced"), "{sql}: {err}");
        }
        assert_eq!(
            serde_json::to_value(store.get_invoice(&id).unwrap()).unwrap(),
            serde_json::to_value(before).unwrap()
        );

        // What is not final yet is saved as before.
        store.update_invoice(&draft.id, &input).unwrap();
        let mut account = store.get_account("3000").unwrap().unwrap();
        account.name = "Oma nimi".into();
        store.upsert_account(&account).unwrap();
        assert_eq!(store.get_account("3000").unwrap().unwrap().name, "Oma nimi");
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);
        assert_eq!(report.triggers_verified, trigger_count(&store));
    }

    #[test]
    fn a_row_that_kirja_never_makes_is_reported_and_stops_nothing() {
        for number in [-1, 0, i64::MAX] {
            let (mut store, fy) = test_ledger();
            let conn = store.connection();
            // As in a ledger of an earlier version.
            downgrade_to_v16(conn);
            conn.execute(
                "INSERT INTO vouchers (rowid, id, fiscal_year_id, series_code, voucher_number, entry_date, description, committed_at)
                 VALUES (?1, 'x', ?2, 'MU', 1, '2026-01-01', 'x', '2026-01-01T00:00:00Z')",
                rusqlite::params![number, fy],
            )
            .unwrap();
            crate::migrations::apply_migrations(conn).unwrap();
            let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
            pay(&mut store, &inv.id, "2026-04-01");
            let report = store.verify_integrity().unwrap();
            assert!(
                report.issues.iter().any(|i| i.check == "unknown_row"),
                "{:?}",
                report.issues
            );
        }
    }

    #[test]
    fn no_final_row_can_have_the_number_that_means_none() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "25.5")]));
        let paid = pay(&mut store, &inv.id, "2026-04-01")
            .payment_voucher
            .unwrap();
        store
            .store_and_attach_receipt(
                &paid.id,
                "a.pdf",
                ReceiptMimeType::Pdf,
                b"%PDF-1.4\n%%EOF\n",
            )
            .unwrap();
        store
            .lock_vat_period(&fy, date("2026-01-01"), date("2026-01-31"))
            .unwrap();
        let conn = store.connection();
        conn.execute(
            "INSERT INTO invoice_payments (invoice_id, paid_at, created_at) VALUES (?1, '2026-04-01', '')",
            [&inv.id],
        )
        .unwrap();
        for number in [-1, i64::MAX] {
            for table in [
                "vouchers",
                "voucher_lines",
                "receipts",
                "voucher_receipts",
                "fiscal_years",
                "vat_periods",
                "accounts",
                "vat_codes",
                "invoices",
                "invoice_lines",
                "invoice_payments",
            ] {
                let sql = format!("UPDATE {table} SET rowid = {number} WHERE rowid = (SELECT MAX(rowid) FROM {table})");
                assert!(conn.execute(&sql, []).is_err(), "{sql}");
            }
            for (table, columns, values) in [
                (
                    "fiscal_years",
                    "id, name, start_date, end_date, status",
                    "'x', 'x', '2030-01-01', '2030-12-31', 'open'",
                ),
                (
                    "vat_codes",
                    "code, description, rate, direction, is_active",
                    "'x', 'x', '0', 'exempt', 1",
                ),
            ] {
                let sql = format!(
                    "INSERT OR REPLACE INTO {table} (rowid, {columns}) VALUES ({number}, {values})"
                );
                let err = conn.execute(&sql, []).unwrap_err().to_string();
                assert!(err.contains("row number"), "{sql}: {err}");
            }
        }
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn invoices_and_customers_have_limits() {
        let (mut store, fy) = test_ledger();
        let good = sales_input(&fy, vec![line("1.00", "25.5"); 1_000]);
        let id = store.create_invoice(&good).unwrap().id;
        let change = |f: fn(&mut InvoiceInput)| {
            let mut input = good.clone();
            input.lines.truncate(1);
            f(&mut input);
            input
        };
        for bad in [
            change(|i| i.lines = vec![i.lines[0].clone(); 1_001]),
            change(|i| i.lines[0].description = "a".repeat(1_001)),
            change(|i| i.lines[0].unit = "a".repeat(101)),
            change(|i| i.buyer_name = "a".repeat(1_001)),
            change(|i| i.buyer_address = Some("a".repeat(1_001))),
            change(|i| i.notes = Some("a".repeat(20_001))),
        ] {
            assert!(store.create_invoice(&bad).is_err());
            assert!(store.update_invoice(&id, &bad).is_err());
        }

        // A draft that an earlier version saved is checked before it is final.
        store
            .connection()
            .execute(
                "UPDATE invoices SET notes = ?1 WHERE id = ?2",
                [&"a".repeat(20_001), &id],
            )
            .unwrap();
        assert!(store.prepare_invoice_for_pdf(&id).is_err());
        assert!(store
            .finalize_invoice(&id, InvoiceBookingMode::None, None)
            .is_err());
        store.update_invoice(&id, &good).unwrap();
        store
            .finalize_invoice(&id, InvoiceBookingMode::None, None)
            .unwrap();

        // A larger invoice from an earlier version can be credited.
        let conn = store.connection();
        conn.execute_batch("DROP TRIGGER trg_invoice_lines_issued_no_insert")
            .unwrap();
        conn.execute(
            "INSERT INTO invoice_lines SELECT 'extra', invoice_id, 1001, printf('%.*c', 2500, 'x'), quantity, unit, unit_price_net, vat_code, vat_rate, account_code, line_net, line_vat, line_gross, reverse_charge, vat_reason
             FROM invoice_lines WHERE line_no = 1",
            [],
        )
        .unwrap();
        let note = store
            .create_credit_note_draft(&id, date("2026-05-01"), None)
            .unwrap();
        assert_eq!(note.lines.len(), 1_001);
        assert_eq!(note.lines[1_000].description.chars().count(), 1_000);
        // Only a credit note can be as large as the invoice it refers to.
        let mut other = change(|i| i.lines = vec![i.lines[0].clone(); 1_001]);
        other.credits_invoice_id = Some(id.clone());
        let err = store.create_invoice(&other).unwrap_err().to_string();
        assert!(err.contains("riviä"), "{err}");
        // A part of the long line is taken from it and not from another line.
        let mut part = store
            .get_invoice(&id)
            .unwrap()
            .build_credit_note_input(date("2026-05-01"), None);
        part.lines.drain(..1_000);
        part.lines[0].unit_price_net = dec("0.40");
        store.update_invoice(&note.id, &part).unwrap();
        store
            .finalize_invoice(&note.id, InvoiceBookingMode::None, None)
            .unwrap();
        let left = store
            .get_invoice(&id)
            .unwrap()
            .build_credit_note_input(date("2026-05-02"), None)
            .lines;
        assert_eq!(left[0].unit_price_net, dec("1.00"));
        assert_eq!(left[1_000].unit_price_net, dec("0.60"));

        let contact = ContactInput {
            name: "a".repeat(1_001),
            business_id: None,
            street_address: None,
            postal_code: None,
            city: None,
            country: None,
            email: None,
            phone: None,
            reference_note: None,
            payment_terms_days: None,
            einvoice_address: None,
            einvoice_operator: None,
            vat_id: None,
        };
        assert!(store.create_contact(&contact).is_err());
    }

    #[test]
    fn a_v16_ledger_with_large_vouchers_is_upgraded_and_can_be_corrected() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vanha.kirja");
        let mut store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Vanha Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "V".repeat(1_500),
                fiscal_year_start: day(2026, 1, 1),
                fiscal_year_end: day(2026, 12, 31),
            },
        )
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        store.commit_voucher(simple_draft(&fy, "MU", 1)).unwrap();
        let conn = store.connection();
        downgrade_to_v16(conn);
        conn.execute_batch(&format!(
            "INSERT INTO vouchers VALUES ('v-old', '{fy}', 'MU', 2, '2026-03-02',
                 printf('%.*c', 5000, 'x'), printf('%.*c', 900, 'y'), NULL, '2026-03-02T12:00:00Z');
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10002)
             INSERT INTO voucher_lines SELECT 'old-' || i, 'v-old', i,
                 CASE i % 2 WHEN 1 THEN '1910' ELSE '3000' END,
                 CASE i % 2 WHEN 1 THEN 'debit' ELSE 'credit' END,
                 '1.00', printf('%.*c', 1500, 'z'), NULL, NULL, NULL FROM n;"
        ))
        .unwrap();
        drop(store);

        // The check opens the file as it is.
        let old = LedgerStore::open_read_only(&path).unwrap();
        let report = old.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);
        drop(old);

        let mut store = LedgerStore::open(&path).unwrap();
        assert!(store.verify_integrity().unwrap().ok);
        assert!(store.connection().execute(ADD_LINES, ["v-old"]).is_err());
        crate::migrations::apply_migrations(store.connection()).unwrap();

        let undo = store
            .reverse_voucher("v-old", day(2026, 3, 3), None, None)
            .unwrap();
        assert_eq!(undo.lines.len(), 10_002);
        assert_eq!(undo.description.chars().count(), 1_000);
        assert!(undo
            .description
            .starts_with("Korjaustosite (peruutus): MU-0002 — xxx"));
        store
            .open_new_fiscal_year(OpenNewFiscalYearParams {
                name: "2027".into(),
                start_date: day(2027, 1, 1),
                end_date: day(2027, 12, 31),
                carry_forward_from_fy_id: Some(fy.clone()),
                retained_earnings_account: RetainedEarningsAccount::Automatic,
            })
            .unwrap();
        // The opening voucher still tells which year it is from.
        assert!(store.opening_differences().unwrap().is_empty());
        store.commit_voucher(simple_draft(&fy, "MU", 4)).unwrap();
        let differences = store.opening_differences().unwrap();
        assert_eq!(differences.len(), 1);
        let to = differences[0].to_fiscal_year_id.clone();
        store.draft_opening_difference(&to).unwrap();
        let report = store.verify_integrity().unwrap();
        assert!(report.ok, "{:?}", report.issues);
    }

    #[test]
    fn lines_added_with_an_earlier_version_are_found() {
        for (memo, expected) in [(false, "MU-0001"), (true, "MU-0002")] {
            let (mut store, fy_id) = test_ledger();
            let first = store.commit_voucher(simple_draft(&fy_id, "MU", 1)).unwrap();
            let mut empty = simple_draft(&fy_id, "MU", 2);
            empty.lines.clear();
            let empty = store.commit_voucher(empty).unwrap();
            store.commit_voucher(simple_draft(&fy_id, "MU", 3)).unwrap();
            let conn = store.connection();
            downgrade_to_v16(conn);
            assert!(store.verify_integrity().unwrap().ok);
            let conn = store.connection();
            conn.execute(ADD_LINES, [if memo { &empty.id } else { &first.id }])
                .unwrap();
            conn.execute_batch("VACUUM").unwrap();
            crate::migrations::apply_migrations(conn).unwrap();
            let issues = store.verify_integrity().unwrap().issues;
            assert_eq!(issues.len(), 1, "{issues:?}");
            assert_eq!(issues[0].check, "voucher_lines_added");
            assert!(issues[0].message.contains(expected), "{issues:?}");
        }
    }

    #[test]
    fn drafts_have_the_limits_of_vouchers_and_receipts_plain_names() {
        let (mut store, fy_id) = test_ledger();
        let input = |description: &str, notes: &str, pairs: usize| kirja_core::StagedVoucherInput {
            fiscal_year_id: fy_id.clone(),
            series_code: "MU".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
            description: description.into(),
            reference: None,
            corrects_voucher_id: None,
            source: None,
            notes: Some(notes.into()),
            lines: std::iter::repeat_n(simple_draft(&fy_id, "MU", 1).lines, pairs)
                .flatten()
                .collect(),
        };
        for bad in [
            input(&"a".repeat(1_001), "", 1),
            input("a", &"b".repeat(20_001), 1),
            input("a", "", 5_001),
        ] {
            assert!(store.create_staged_voucher(bad).is_err());
        }
        let mut padded = simple_draft(&fy_id, "MU", 1);
        padded.lines[0].description = Some(format!("a{}", " ".repeat(1_000)));
        assert!(store.commit_voucher(padded).is_err());
        assert!(store.list_staged_vouchers(None, None).unwrap().is_empty());
        let draft = store
            .create_staged_voucher(input("a", &"b".repeat(20_000), 5_000))
            .unwrap();
        let v = store.commit_staged_voucher(&draft.id).unwrap();
        let pdf = b"%PDF-1.4\n%%EOF\n";
        let other = store.create_staged_voucher(input("b", "", 1)).unwrap();
        for name in ["a\nb.pdf", "lasku\u{202e}fdp.pdf"] {
            let mime = ReceiptMimeType::Pdf;
            assert!(store
                .attach_staged_receipt(&other.id, name, mime, pdf)
                .is_err());
            assert!(store
                .store_and_attach_receipt(&v.id, name, mime, pdf)
                .is_err());
            let receipts = [(name.to_string(), mime, pdf.to_vec())];
            assert!(store
                .commit_voucher_with_receipts(simple_draft(&fy_id, "MU", 2), &receipts)
                .is_err());
        }
        assert_eq!(store.list_vouchers(&fy_id, None, None).unwrap().len(), 1);
    }

    /// A bank statement row with the reference of `inv` and another amount than what is open.
    fn partial_row(inv: &Invoice, on: &str, lines: &[(&str, &str, &str)]) -> StatementVoucher {
        let mut draft = statement_draft(&inv.fiscal_year_id, on, lines);
        draft.description = format!(
            "Osasuoritus/erotus Lasku #{} — {}",
            inv.invoice_number, inv.buyer_name
        );
        // As the bank gives it.
        draft.reference = Some(format!("{:0>20}", inv.reference_number));
        StatementVoucher {
            draft,
            invoice: inv.is_accrual_booked().then(|| InvoiceToPay {
                id: inv.id.clone(),
                basis: String::new(),
                is_partial: true,
            }),
            payroll: None,
            bank_row: None,
        }
    }

    fn pay_part(store: &mut LedgerStore, inv: &Invoice, on: &str, amount: &str) -> String {
        let row = partial_row(inv, on, &[("1910", "D", amount), ("1701", "C", amount)]);
        match store.commit_statement_vouchers(vec![row], &unasked()) {
            Ok(StatementOutcome::Committed { vouchers, .. }) => vouchers[0].id.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn state(store: &LedgerStore, id: &str) -> (InvoiceStatus, Decimal) {
        let inv = store.get_invoice(id).unwrap();
        // Every list shows the same as the invoice itself.
        let current = store.list_current_invoices(None).unwrap();
        assert!(current.contains(&inv));
        assert!(store
            .list_invoices(None, Some(inv.status))
            .unwrap()
            .contains(&inv));
        let open = store.receivables_summary(None, date("2026-12-31")).unwrap();
        let shown = open.open_items.iter().find(|i| i.invoice_id == id);
        assert_eq!(
            shown.map_or(Decimal::ZERO, |i| i.open_gross),
            inv.open_gross
        );
        (inv.status, inv.open_gross)
    }

    #[test]
    fn partial_payments_reduce_the_open_amount_until_the_invoice_is_paid() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("200.00", "25.5")]));
        let first = pay_part(&mut store, &inv, "2026-04-10", "100.00");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("151")));

        // Another way to pay the rest books only the rest. Undoing it opens the rest again.
        let paid = pay(&mut store, &inv.id, "2026-04-20");
        assert_eq!(paid.paid_amount, dec("151.00"));
        assert_eq!(posted(&store).get("1701"), None);
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
        let rest = paid.payment_voucher.unwrap().id;
        reverse(&mut store, &rest, "2026-04-20");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("151")));

        let second = pay_part(&mut store, &inv, "2026-04-21", "151.00");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
        let paid = store.get_invoice(&inv.id).unwrap();
        assert_eq!(paid.paid_at, Some(date("2026-04-21")));
        assert_eq!(paid.payment_voucher_id.as_deref(), Some(second.as_str()));
        assert!(store
            .record_invoice_payment(&inv.id, date("2026-04-22"), None, true, None)
            .is_err());
        assert_eq!(posted(&store).get("1701"), None);

        // Corrected payments are open again, and the user is told.
        let (_, changed) = store
            .reverse_voucher_with_changes(&first, date("2026-04-25"), None, None)
            .unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].status, InvoiceStatus::Issued);
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("100")));
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn a_partial_payment_reversed_after_the_rest_was_paid_is_open_again() {
        for mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
            let (mut store, fy) = test_ledger();
            let id = store
                .create_invoice(&sales_input(&fy, vec![line("200.00", "25.5")]))
                .unwrap()
                .id;
            let inv = store.finalize_invoice(&id, mode, None).unwrap().invoice;
            let first = if mode == InvoiceBookingMode::None {
                pay_part_of_unbooked(&mut store, &inv)
            } else {
                pay_part(&mut store, &inv, "2026-04-10", "100.00")
            };
            pay(&mut store, &id, "2026-04-20");
            let whole = expect(&[("1910", "251.00"), ("2939", "-51.00"), ("3000", "-200.00")]);
            assert_eq!(posted(&store), whole, "{mode:?}");
            let undo = reverse(&mut store, &first, "2026-05-01").id;
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("100")));
            // A reversal made by mistake can be undone while nothing has been paid instead.
            let again = reverse(&mut store, &undo, "2026-05-02").id;
            assert_eq!(state(&store, &id), (InvoiceStatus::Paid, dec("0")));
            assert_eq!(posted(&store), whole, "{mode:?}");
            let undo = reverse(&mut store, &again, "2026-05-03").id;
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("100")));
            // Also when only the open invoices of other years are listed.
            let next = store
                .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
                .unwrap();
            let open = store.list_current_invoices(Some(&next.id)).unwrap();
            assert_eq!(open.len(), 1, "{mode:?}");

            pay(&mut store, &id, "2026-05-10");
            assert_eq!(state(&store, &id), (InvoiceStatus::Paid, dec("0")));
            assert_eq!(posted(&store), whole, "{mode:?}");
            assert!(double_payment_notices(&store).is_empty());

            // Bringing the first part back now would book it twice.
            assert!(matches!(
                store.reverse_voucher(&undo, date("2026-05-11"), None, None),
                Err(StorageError::InvoicePaidAgain { .. })
            ));
            assert_eq!(posted(&store), whole, "{mode:?}");
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn a_payment_replaced_by_partial_payments_cannot_be_brought_back() {
        // A partial payment, and one of the whole invoice.
        for whole in [false, true] {
            let (mut store, fy) = test_ledger();
            let inv = issue(&mut store, &sales_input(&fy, vec![line("200.00", "25.5")]));
            let first = if whole {
                pay(&mut store, &inv.id, "2026-04-10")
                    .payment_voucher
                    .unwrap()
                    .id
            } else {
                pay_part(&mut store, &inv, "2026-04-10", "100.00")
            };
            let undo = reverse(&mut store, &first, "2026-04-11").id;
            pay_part(&mut store, &inv, "2026-04-12", "100.00");
            let last = pay_part(&mut store, &inv, "2026-04-13", "151.00");
            assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
            let before = posted(&store);
            let err = store
                .reverse_voucher(&undo, date("2026-04-14"), None, None)
                .unwrap_err();
            let StorageError::InvoicePaidAgain { payment, .. } = err else {
                panic!("{err}");
            };
            let last = store.get_voucher(&last).unwrap().voucher_number;
            assert!(payment.contains(&format!("{last:04}")), "{payment}");
            assert_eq!(posted(&store), before);
        }
    }

    #[test]
    fn restoring_a_partial_payment_of_a_credited_invoice() {
        for paid_again in [true, false] {
            let (mut store, fy) = test_ledger();
            let inv = issue(&mut store, &sales_input(&fy, vec![line("200.00", "0")]));
            let first = pay_part(&mut store, &inv, "2026-04-10", "70.00");
            credit(
                &mut store,
                &inv.id,
                "100.00",
                InvoiceBookingMode::CommitVoucher,
            );
            let rest = pay(&mut store, &inv.id, "2026-04-20");
            assert_eq!(rest.paid_amount, dec("30.00"));
            let undo = reverse(&mut store, &first, "2026-05-01").id;
            assert_eq!(state(&store, &inv.id).1, dec("70"));
            if paid_again {
                pay(&mut store, &inv.id, "2026-05-02");
            }
            let restored = store.reverse_voucher(&undo, date("2026-05-03"), None, None);
            assert_eq!(restored.is_err(), paid_again);
            assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
            assert!(store.verify_integrity().unwrap().ok);
        }
    }

    #[test]
    fn a_mistaken_reversal_can_be_undone_also_when_the_customer_paid_too_much() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("200.00", "0")]));
        let first = pay_part(&mut store, &inv, "2026-04-10", "100.00");
        pay(&mut store, &inv.id, "2026-04-20");
        credit(
            &mut store,
            &inv.id,
            "50.00",
            InvoiceBookingMode::CommitVoucher,
        );
        let undo = reverse(&mut store, &first, "2026-05-01").id;
        assert_eq!(state(&store, &inv.id).1, dec("50"));
        reverse(&mut store, &undo, "2026-05-02");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
    }

    #[test]
    fn a_reopened_part_is_paid_without_a_credit_note_that_came_after_the_payment() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("200.00", "0")]));
        let first = pay_part(&mut store, &inv, "2026-04-10", "100.00");
        pay(&mut store, &inv.id, "2026-04-20");
        credit(&mut store, &inv.id, "30.00", InvoiceBookingMode::None);
        reverse(&mut store, &first, "2026-05-01");
        let paid = pay(&mut store, &inv.id, "2026-05-02");
        assert_eq!(paid.paid_amount, dec("70.00"));
        assert_eq!(
            posted(&store),
            expect(&[("1910", "170.00"), ("3000", "-170.00")])
        );
    }

    #[test]
    fn a_reversed_part_of_an_unbooked_sale_is_open_also_when_another_was_paid_again() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("200.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let finalized = store.finalize_invoice(&id, InvoiceBookingMode::None, None);
        let inv = finalized.unwrap().invoice;
        let first = pay_part_of_unbooked(&mut store, &inv);
        let second = pay_part_of_unbooked(&mut store, &inv);
        pay(&mut store, &id, "2026-04-20");
        let whole = expect(&[("1910", "251.00"), ("2939", "-51.00"), ("3000", "-200.00")]);
        assert_eq!(posted(&store), whole);
        for part in [first, second] {
            reverse(&mut store, &part, "2026-05-01");
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("100")));
            pay(&mut store, &id, "2026-05-02");
            assert_eq!(state(&store, &id), (InvoiceStatus::Paid, dec("0")));
            assert_eq!(posted(&store), whole);
        }
    }

    #[test]
    fn credit_notes_of_an_unbooked_sale_leave_the_right_sum_in_the_ledger() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("200.00", "0")]);
        let unbooked = |store: &mut LedgerStore| {
            let id = store.create_invoice(&input).unwrap().id;
            let finalized = store.finalize_invoice(&id, InvoiceBookingMode::None, None);
            finalized.unwrap().invoice
        };
        // Credited in two parts: nothing may be left in the ledger.
        let inv = unbooked(&mut store);
        credit(
            &mut store,
            &inv.id,
            "80.00",
            InvoiceBookingMode::CommitVoucher,
        );
        let mut rest = inv.build_credit_note_input(date("2026-04-26"), None);
        rest.lines[0].unit_price_net = dec("120.00");
        let rest = store.create_invoice(&rest).unwrap().id;
        let err = store
            .finalize_invoice(&rest, InvoiceBookingMode::CommitVoucher, None)
            .unwrap_err();
        assert!(
            matches!(err, StorageError::EarlierCreditBooked { .. }),
            "{err}"
        );
        let note = &store.get_invoice(&inv.id).unwrap().credit_notes[0];
        let booked = note.voucher_id.clone().unwrap();
        reverse(&mut store, &booked, "2026-04-26");
        store
            .finalize_invoice(&rest, InvoiceBookingMode::CommitVoucher, None)
            .unwrap();
        assert_eq!(state(&store, &inv.id).0, InvoiceStatus::Credited);
        assert!(posted(&store).is_empty());
        assert!(store.verify_integrity().unwrap().ok);

        // The payment books what is left of the sale.
        let inv = unbooked(&mut store);
        credit(
            &mut store,
            &inv.id,
            "80.00",
            InvoiceBookingMode::CommitVoucher,
        );
        pay(&mut store, &inv.id, "2026-04-20");
        let sold = expect(&[("1910", "120.00"), ("3000", "-120.00")]);
        assert_eq!(posted(&store), sold);

        // More than what is unpaid can't be booked, and nothing is finalized.
        let inv = unbooked(&mut store);
        let row = partial_row(
            &inv,
            "2026-04-21",
            &[("1910", "D", "100.00"), ("3000", "C", "100.00")],
        );
        store
            .commit_statement_vouchers(vec![row], &unasked())
            .unwrap();
        let note = store
            .create_credit_note_draft(&inv.id, date("2026-05-01"), None)
            .unwrap();
        assert!(matches!(
            store.finalize_invoice(&note.id, InvoiceBookingMode::CommitVoucher, None),
            Err(StorageError::CreditOfPartlyPaidSale { .. })
        ));
        assert_eq!(
            store.get_invoice(&note.id).unwrap().status,
            InvoiceStatus::Draft
        );
        store
            .finalize_invoice(&note.id, InvoiceBookingMode::None, None)
            .unwrap();
    }

    /// Finalizes a credit note of one line for `net`, with the VAT rate of the invoice.
    fn credit(store: &mut LedgerStore, id: &str, net: &str, mode: InvoiceBookingMode) {
        let inv = store.get_invoice(id).unwrap();
        let mut input = inv.build_credit_note_input(date("2026-04-25"), None);
        input.lines.truncate(1);
        input.lines[0].quantity = Decimal::ONE;
        input.lines[0].unit_price_net = dec(net);
        let note = store.create_invoice(&input).unwrap().id;
        store.finalize_invoice(&note, mode, None).unwrap();
    }

    /// 100,00 € of an invoice whose sale is booked only when it is paid.
    fn pay_part_of_unbooked(store: &mut LedgerStore, inv: &Invoice) -> String {
        let mut row = partial_row(
            inv,
            "2026-04-10",
            &[
                ("1910", "D", "100.00"),
                ("3000", "C", "79.68"),
                ("2939", "C", "20.32"),
            ],
        );
        row.draft.lines[1].vat_code = Some("ALV255".into());
        row.draft.lines[1].vat_rate = Some(dec("25.5"));
        row.draft.lines[1].vat_amount = Some(dec("20.32"));
        match store.commit_statement_vouchers(vec![row], &unasked()) {
            Ok(StatementOutcome::Committed { vouchers, .. }) => vouchers[0].id.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_payment_of_an_unbooked_sale_leaves_out_what_a_partial_payment_booked() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("200.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let unbooked = InvoiceBookingMode::None;
        let inv = store.finalize_invoice(&id, unbooked, None).unwrap().invoice;
        pay_part_of_unbooked(&mut store, &inv);
        assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("151")));
        let payment = pay(&mut store, &id, "2026-05-10").payment_voucher.unwrap();
        assert_eq!(
            posted(&store),
            expect(&[("1910", "251.00"), ("2939", "-51.00"), ("3000", "-200.00")])
        );
        let vat: Decimal = payment.lines.iter().filter_map(|l| l.vat_amount).sum();
        assert_eq!(vat, dec("30.68"));
    }

    #[test]
    fn crediting_the_rest_of_a_partly_paid_unbooked_invoice_books_nothing() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("200.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let unbooked = InvoiceBookingMode::None;
        let inv = store.finalize_invoice(&id, unbooked, None).unwrap().invoice;
        pay_part_of_unbooked(&mut store, &inv);
        let before = posted(&store);
        // 151.00 with VAT.
        let ids = credit_drafts(&mut store, &inv, vec![vec![line("120.32", "25.5")]]);
        let mode = InvoiceBookingMode::CommitVoucher;
        let note = store.finalize_invoice(&ids[0], mode, None).unwrap();
        assert_eq!(note.invoice.total_gross, dec("151.00"));
        assert!(note.voucher.is_none());
        assert_eq!(posted(&store), before);
        assert_eq!(state(&store, &id), (InvoiceStatus::Paid, dec("0")));
    }

    #[test]
    fn a_partial_payment_of_a_partly_credited_invoice() {
        for note_mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
            let (mut store, fy) = test_ledger();
            let inv = issue(&mut store, &sales_input(&fy, vec![line("200.00", "0")]));
            pay_part(&mut store, &inv, "2026-04-10", "70.00");
            let ids = credit_drafts(&mut store, &inv, vec![vec![line("30.00", "0")]]);
            store.finalize_invoice(&ids[0], note_mode, None).unwrap();
            assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("100")));
            let paid = pay(&mut store, &inv.id, "2026-04-20");
            assert_eq!(
                posted(&store),
                expect(&[("1910", "170.00"), ("3000", "-170.00")])
            );
            // The payment can be undone and brought back.
            let undo = reverse(&mut store, &paid.payment_voucher.unwrap().id, "2026-04-20");
            reverse(&mut store, &undo.id, "2026-04-20");
            assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
        }
    }

    #[test]
    fn an_overpayment_pays_the_invoice() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        pay_part(&mut store, &inv, "2026-04-10", "120.00");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
        assert_eq!(posted(&store).get("1701"), Some(&dec("-20.00")));
    }

    #[test]
    fn a_partial_and_a_full_payment_in_one_statement_are_booked_as_the_preview_showed() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let lines = [("1910", "D", "40.00"), ("1701", "C", "40.00")];
        let part = partial_row(&inv, "2026-04-10", &lines);
        let lines = [("1910", "D", "100.00"), ("1701", "C", "100.00")];
        let draft = statement_draft(&fy, "2026-04-11", &lines);
        let full = StatementVoucher {
            bank_row: kirja_core::StatementRow::from_draft(&draft, "1910", true, "Maksu"),
            draft,
            invoice: Some(to_pay(&store, &inv.id)),
            payroll: None,
        };
        let rows = vec![part, full];
        let checked: Vec<Result<_, String>> = rows.iter().cloned().map(Ok).collect();
        assert_eq!(store.statement_issues(&checked).unwrap(), [None, None]);
        store.commit_statement_vouchers(rows, &unasked()).unwrap();
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
    }

    #[test]
    fn only_vouchers_that_clearly_pay_the_invoice_reduce_what_is_open() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![line("100.00", "0")]);
        input.reference_number = Some("10016".into());
        let first = issue(&mut store, &input);
        let second = issue(&mut store, &input);
        let by_hand = |store: &mut LedgerStore, lines: &[(&str, &str, &str)], text: &str| {
            let mut draft = statement_draft(&fy, "2026-04-10", lines);
            draft.reference = Some("1 0016".into());
            if !text.is_empty() {
                draft.description = text.into();
            }
            store.commit_voucher(draft).unwrap();
        };
        let open = |store: &LedgerStore| {
            [&first, &second].map(|i| store.get_invoice(&i.id).unwrap().open_gross.to_string())
        };
        let part = [("1910", "D", "10.00"), ("1701", "C", "10.00")];
        // Two invoices have the reference, so only a payment that names one counts.
        by_hand(&mut store, &part, "");
        assert_eq!(open(&store), ["100.00", "100.00"]);
        by_hand(
            &mut store,
            &part,
            "Osasuoritus/erotus Lasku #1002 — Asiakas Oy",
        );
        assert_eq!(open(&store), ["100.00", "90.00"]);

        // A payment booked by hand counts, but a sale or credit booked by hand does not.
        let (mut store, fy) = test_ledger();
        input.fiscal_year_id = fy.clone();
        let inv = issue(&mut store, &input);
        let mut by_hand = |lines: &[(&str, &str, &str)]| {
            let mut draft = statement_draft(&fy, "2026-04-10", lines);
            draft.reference = Some("10016".into());
            store.commit_voucher(draft).unwrap();
            store.get_invoice(&inv.id).unwrap().open_gross.to_string()
        };
        assert_eq!(
            by_hand(&[("3000", "D", "5.00"), ("1701", "C", "5.00")]),
            "100.00"
        );
        assert_eq!(
            by_hand(&[("1701", "D", "5.00"), ("3000", "C", "5.00")]),
            "100.00"
        );
        assert_eq!(
            by_hand(&[("1910", "D", "5.00"), ("3000", "C", "5.00")]),
            "100.00"
        );
        assert_eq!(by_hand(&part), "90.00");
    }

    #[test]
    fn a_difference_correction_of_a_partial_payment_changes_what_is_open() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let voucher = pay_part(&mut store, &inv, "2026-04-10", "40.00");
        let lines = [("1701", "D", "10.00"), ("1910", "C", "10.00")];
        let mut correction = statement_draft(&fy, "2026-04-11", &lines);
        correction.corrects_voucher_id = Some(voucher);
        store.commit_voucher(correction).unwrap();
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("70")));
    }

    fn unbooked_invoice(store: &mut LedgerStore, fy: &str) -> Invoice {
        let input = sales_input(fy, vec![line("200.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let done = store.finalize_invoice(&id, InvoiceBookingMode::None, None);
        done.unwrap().invoice
    }

    fn pay_part_to(store: &mut LedgerStore, inv: &Invoice, account: &str, amount: &str) -> String {
        let row = partial_row(
            inv,
            "2026-04-10",
            &[("1910", "D", amount), (account, "C", amount)],
        );
        match store.commit_statement_vouchers(vec![row], &unasked()) {
            Ok(StatementOutcome::Committed { vouchers, .. }) => vouchers[0].id.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn correct(store: &mut LedgerStore, voucher: &str, lines: &[(&str, &str, &str)]) -> String {
        let fy = store.get_voucher(voucher).unwrap().fiscal_year_id;
        let mut correction = statement_draft(&fy, "2026-04-11", lines);
        correction.corrects_voucher_id = Some(voucher.to_string());
        store.commit_voucher(correction).unwrap().id
    }

    fn missing_sales(store: &LedgerStore) -> Vec<String> {
        let report = store.verify_integrity().unwrap();
        assert!(report.ok);
        let found = report.warnings.into_iter();
        found
            .filter(|w| w.check == "invoice_paid_without_sale")
            .map(|w| w.message)
            .collect()
    }

    #[test]
    fn partial_payments_that_leave_the_sale_unbooked_are_told() {
        let (mut store, fy) = test_ledger();
        let inv = unbooked_invoice(&mut store, &fy);
        pay_part_to(&mut store, &inv, "2990", "100.00");
        assert!(missing_sales(&store).is_empty());
        let last = pay_part_to(&mut store, &inv, "2990", "151.00");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Paid, dec("0")));
        let notices = missing_sales(&store);
        assert_eq!(notices.len(), 1, "{notices:?}");
        let number = store.get_voucher(&last).unwrap().display_number();
        assert!(notices[0].contains(&number), "{notices:?}");
        // What the notice advises books the whole sale.
        reverse(&mut store, &last, "2026-04-12");
        pay(&mut store, &inv.id, "2026-04-12");
        assert_eq!(
            posted(&store),
            expect(&[("1910", "251.00"), ("2939", "-51.00"), ("3000", "-200.00")])
        );
        assert!(missing_sales(&store).is_empty());

        // The sale was moved to its account, or was booked by hand.
        let inv = unbooked_invoice(&mut store, &fy);
        let moved = pay_part_to(&mut store, &inv, "2990", "251.00");
        assert_eq!(missing_sales(&store).len(), 1);
        let lines = [("2990", "D", "251.00"), ("3000", "C", "251.00")];
        correct(&mut store, &moved, &lines);
        // The VAT is still missing.
        assert_eq!(missing_sales(&store).len(), 1);
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("251.00", "0")]);
        let id = store.create_invoice(&input).unwrap().id;
        let done = store.finalize_invoice(&id, InvoiceBookingMode::None, None);
        let inv = done.unwrap().invoice;
        let moved = pay_part_to(&mut store, &inv, "2990", "251.00");
        assert_eq!(missing_sales(&store).len(), 1);
        correct(&mut store, &moved, &lines);
        let inv = unbooked_invoice(&mut store, &fy);
        pay_part_to(&mut store, &inv, "1701", "251.00");
        assert!(missing_sales(&store).is_empty());
    }

    #[test]
    fn partial_payments_that_leave_a_credit_note_unbooked_are_told() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        credit(&mut store, &inv.id, "20.00", InvoiceBookingMode::None);
        // The newest first, like in many bank statements.
        let last = pay_part(&mut store, &inv, "2026-04-20", "50.00");
        let first = pay_part(&mut store, &inv, "2026-04-10", "30.00");
        let paid = store.get_invoice(&inv.id).unwrap();
        assert_eq!(paid.status, InvoiceStatus::Paid);
        assert_eq!(paid.paid_at, Some(date("2026-04-20")));
        assert_eq!(paid.payment_voucher_id, Some(last));
        assert_eq!(missing_sales(&store).len(), 1);
        reverse(&mut store, &first, "2026-04-21");
        pay(&mut store, &inv.id, "2026-04-21");
        assert!(missing_sales(&store).is_empty());
        assert_eq!(
            posted(&store),
            expect(&[("1910", "80.00"), ("3000", "-80.00")])
        );
    }

    #[test]
    fn parts_that_paid_more_than_a_later_credit_note_left_have_other_advice() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        pay_part(&mut store, &inv, "2026-04-10", "50.00");
        pay_part(&mut store, &inv, "2026-04-11", "50.00");
        credit(&mut store, &inv.id, "20.00", InvoiceBookingMode::None);
        let notices = missing_sales(&store);
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0].contains("kirjaa se käsin") && !notices[0].contains("Peru maksutosite"),
            "{notices:?}"
        );
    }

    #[test]
    fn a_part_that_paid_too_much_of_an_unbooked_sale_has_other_advice() {
        let (mut store, fy) = test_ledger();
        let inv = unbooked_invoice(&mut store, &fy);
        pay_part_to(&mut store, &inv, "2990", "300.00");
        let notices = missing_sales(&store);
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0].contains("kirjaa se käsin") && !notices[0].contains("Peru maksutosite"),
            "{notices:?}"
        );
    }

    #[test]
    fn a_reversed_sale_is_not_brought_back_when_its_later_credit_note_was_reversed_too() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let undo = reverse(&mut store, inv.voucher_id.as_deref().unwrap(), "2026-04-20").id;
        credit(
            &mut store,
            &inv.id,
            "40.00",
            InvoiceBookingMode::CommitVoucher,
        );
        let note = store.get_invoice(&inv.id).unwrap().credit_notes[0].clone();
        reverse(
            &mut store,
            note.voucher_id.as_deref().unwrap(),
            "2026-04-26",
        );
        store
            .record_invoice_payment(&inv.id, date("2026-04-27"), None, false, None)
            .unwrap();
        let err = store.reverse_voucher(&undo, date("2026-04-28"), None, None);
        assert!(
            matches!(err, Err(StorageError::RestoredSaleLacksCredit { .. })),
            "{err:?}"
        );
    }

    #[test]
    fn a_credit_note_of_a_reopened_unbooked_invoice_counts_the_recorded_payment() {
        for (net, is_refused) in [("60.00", false), ("100.00", true)] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "0")]);
            let id = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&id, InvoiceBookingMode::None, None);
            let inv = done.unwrap().invoice;
            let part = pay_part_to(&mut store, &inv, "3000", "60.00");
            pay(&mut store, &id, "2026-04-20");
            reverse(&mut store, &part, "2026-04-21");
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("60")));
            let mut input = store
                .get_invoice(&id)
                .unwrap()
                .build_credit_note_input(date("2026-04-25"), None);
            input.lines.truncate(1);
            input.lines[0].quantity = Decimal::ONE;
            input.lines[0].unit_price_net = dec(net);
            let note = store.create_invoice(&input).unwrap().id;
            let done = store.finalize_invoice(&note, InvoiceBookingMode::CommitVoucher, None);
            if is_refused {
                assert!(
                    matches!(done, Err(StorageError::CreditOfPartlyPaidSale { .. })),
                    "{done:?}"
                );
            } else {
                done.unwrap();
            }
            assert_eq!(
                posted(&store),
                expect(&[("1910", "40.00"), ("3000", "-40.00")])
            );
        }
    }

    #[test]
    fn a_reversed_sale_is_not_brought_back_when_it_has_been_credited_since() {
        for (net, is_refused) in [("100.00", true), ("40.00", false)] {
            let (mut store, fy) = test_ledger();
            let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
            let sale = inv.voucher_id.clone().unwrap();
            let undo = reverse(&mut store, &sale, "2026-04-20").id;
            let mode = if is_refused {
                InvoiceBookingMode::CommitVoucher
            } else {
                InvoiceBookingMode::None
            };
            credit(&mut store, &inv.id, net, mode);
            assert_eq!(posted(&store), expect(&[]));
            let again = store.reverse_voucher(&undo, date("2026-04-26"), None, None);
            if is_refused {
                assert!(
                    matches!(again, Err(StorageError::RestoredSaleLacksCredit { .. })),
                    "{again:?}"
                );
                assert_eq!(posted(&store), expect(&[]));
            } else {
                // The payment of the rest books the credit note.
                again.unwrap();
                pay(&mut store, &inv.id, "2026-04-27");
                assert_eq!(
                    posted(&store),
                    expect(&[("1910", "60.00"), ("3000", "-60.00")])
                );
            }
        }
    }

    #[test]
    fn a_reversal_date_is_suggested_also_in_a_ledger_without_invoices() {
        let (mut store, fy) = test_ledger();
        let lines = [("1910", "D", "1.00"), ("3000", "C", "1.00")];
        let draft = statement_draft(&fy, "2026-04-10", &lines);
        let id = store.commit_voucher(draft).unwrap().id;
        // Like one of an early version that is opened read-only.
        let conn = store.connection();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF; DROP TABLE invoice_payments; DROP TABLE invoice_lines; DROP TABLE invoices;",
        )
        .unwrap();
        let suggested = store.suggest_reversal_date(&id).unwrap();
        assert_eq!(suggested.date, Some(date("2026-04-10")));
    }

    #[test]
    fn a_correction_of_a_correction_changes_the_partial_payment() {
        for mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("200.00", "0")]);
            let id = store.create_invoice(&input).unwrap().id;
            let inv = store.finalize_invoice(&id, mode, None).unwrap().invoice;
            let account = if inv.is_accrual_booked() {
                "1701"
            } else {
                "3000"
            };
            let part = pay_part_to(&mut store, &inv, account, "100.00");
            let down = [(account, "D", "50.00"), ("1910", "C", "50.00")];
            let first = correct(&mut store, &part, &down);
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("150")));
            let up = [("1910", "D", "20.00"), (account, "C", "20.00")];
            let second = correct(&mut store, &first, &up);
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("130")));
            // Bringing the second one back after the rest was paid would pay too much.
            let undo = reverse(&mut store, &second, "2026-04-12").id;
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("150")));
            pay(&mut store, &id, "2026-04-13");
            let err = store.reverse_voucher(&undo, date("2026-04-14"), None, None);
            assert!(
                matches!(err, Err(StorageError::InvoicePaidAgain { .. })),
                "{err:?}"
            );
        }
    }

    #[test]
    fn moving_a_partial_payment_to_another_account_changes_the_payment_basis() {
        let (mut store, fy) = test_ledger();
        let inv = unbooked_invoice(&mut store, &fy);
        let part = pay_part_to(&mut store, &inv, "2990", "100.00");
        let before = store.get_invoice(&inv.id).unwrap();
        correct(
            &mut store,
            &part,
            &[("2990", "D", "100.00"), ("2939", "C", "100.00")],
        );
        let after = store.get_invoice(&inv.id).unwrap();
        assert_eq!(before.open_gross, after.open_gross);
        assert_ne!(before.payment_basis(), after.payment_basis());
    }

    #[test]
    fn a_reversed_credit_note_that_partial_payments_leave_out_is_told() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        credit(
            &mut store,
            &inv.id,
            "20.00",
            InvoiceBookingMode::CommitVoucher,
        );
        pay_part(&mut store, &inv, "2026-04-26", "30.00");
        pay_part(&mut store, &inv, "2026-04-26", "50.00");
        assert!(missing_sales(&store).is_empty());
        let note = store.get_invoice(&inv.id).unwrap().credit_notes[0].clone();
        reverse(
            &mut store,
            note.voucher_id.as_deref().unwrap(),
            "2026-04-27",
        );
        assert_eq!(missing_sales(&store).len(), 1);
    }

    #[test]
    fn a_payment_of_more_than_a_credit_note_left_is_told() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        credit(
            &mut store,
            &inv.id,
            "50.00",
            InvoiceBookingMode::CommitVoucher,
        );
        pay(&mut store, &inv.id, "2026-04-26");
        assert!(double_payment_notices(&store).is_empty());
        // Earlier versions booked the part without taking it off what was open.
        let lines = [("1910", "D", "20.00"), ("1701", "C", "20.00")];
        let row = partial_row(&inv, "2026-04-26", &lines);
        store.commit_voucher(row.draft).unwrap();
        assert_eq!(double_payment_notices(&store).len(), 1);
    }

    #[test]
    fn a_part_corrected_to_less_after_the_rest_was_paid_is_open_again() {
        for mode in [InvoiceBookingMode::CommitVoucher, InvoiceBookingMode::None] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "0")]);
            let id = store.create_invoice(&input).unwrap().id;
            let inv = store.finalize_invoice(&id, mode, None).unwrap().invoice;
            let account = if inv.is_accrual_booked() {
                "1701"
            } else {
                "3000"
            };
            let part = pay_part_to(&mut store, &inv, account, "40.00");
            pay(&mut store, &id, "2026-04-20");
            let lines = [(account, "D", "10.00"), ("1910", "C", "10.00")];
            let correction = correct(&mut store, &part, &lines);
            assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("10")));
            let next = store
                .create_fiscal_year("2027", date("2027-01-01"), date("2027-12-31"))
                .unwrap();
            let open = store.list_current_invoices(Some(&next.id)).unwrap();
            assert_eq!(open.len(), 1, "{mode:?}");
            let paid = store.record_invoice_payment(&id, date("2026-04-22"), None, true, None);
            if inv.is_accrual_booked() {
                paid.unwrap();
                assert_eq!(state(&store, &id), (InvoiceStatus::Paid, dec("0")));
                assert_eq!(posted(&store).get("1701"), None);
                assert!(double_payment_notices(&store).is_empty());
            } else {
                assert!(paid.is_err());
                reverse(&mut store, &correction, "2026-04-22");
                assert_eq!(state(&store, &id), (InvoiceStatus::Paid, dec("0")));
            }
        }
    }

    #[test]
    fn a_difference_correction_of_a_part_of_an_unbooked_sale_changes_the_payment() {
        let (mut store, fy) = test_ledger();
        let inv = unbooked_invoice(&mut store, &fy);
        let part = pay_part_to(&mut store, &inv, "2990", "100.00");
        let lines = [("2990", "D", "20.00"), ("1910", "C", "20.00")];
        correct(&mut store, &part, &lines);
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("171")));
        pay(&mut store, &inv.id, "2026-04-20");
        assert_eq!(
            posted(&store),
            expect(&[("1910", "251.00"), ("2939", "-51.00"), ("3000", "-200.00")])
        );
    }

    #[test]
    fn a_payment_moved_to_the_receivable_by_a_correction_counts() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let part = pay_part_to(&mut store, &inv, "2990", "60.00");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("100")));
        let lines = [("2990", "D", "60.00"), ("1701", "C", "60.00")];
        correct(&mut store, &part, &lines);
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("40")));
    }

    #[test]
    fn a_correction_of_a_partial_payment_cannot_be_brought_back_after_the_rest_was_paid() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let part = pay_part(&mut store, &inv, "2026-04-10", "40.00");
        let lines = [("1910", "D", "10.00"), ("1701", "C", "10.00")];
        let correction = correct(&mut store, &part, &lines);
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("50")));
        let undo = reverse(&mut store, &correction, "2026-04-12").id;
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("60")));
        pay(&mut store, &inv.id, "2026-04-13");
        let err = store.reverse_voucher(&undo, date("2026-04-14"), None, None);
        assert!(
            matches!(err, Err(StorageError::InvoicePaidAgain { .. })),
            "{err:?}"
        );
    }

    #[test]
    fn a_partial_payment_is_not_brought_back_when_the_sale_has_been_reversed() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let part = pay_part(&mut store, &inv, "2026-04-10", "40.00");
        let undo = reverse(&mut store, &part, "2026-04-11").id;
        reverse(&mut store, inv.voucher_id.as_deref().unwrap(), "2026-04-12");
        let err = store.reverse_voucher(&undo, date("2026-04-13"), None, None);
        assert!(
            matches!(err, Err(StorageError::RestoredPaymentLacksSale { .. })),
            "{err:?}"
        );
    }

    #[test]
    fn a_partial_payment_besides_a_payment_of_the_whole_invoice_is_told() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let whole = pay(&mut store, &inv.id, "2026-04-09");
        // Earlier versions did this in either order.
        let row = partial_row(
            &inv,
            "2026-04-10",
            &[("1910", "D", "40.00"), ("1701", "C", "40.00")],
        );
        let part = store.commit_voucher(row.draft).unwrap();
        assert!(store.get_invoice(&inv.id).unwrap().is_paid_twice);
        let notices = double_payment_notices(&store);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains(" 2 maksua: "), "{notices:?}");
        for voucher in [&part, &whole.payment_voucher.unwrap()] {
            assert!(
                notices[0].contains(&voucher.display_number()),
                "{notices:?}"
            );
        }
        // Undoing it by mistake can be undone too.
        let undo = reverse(&mut store, &part.id, "2026-04-11").id;
        assert!(double_payment_notices(&store).is_empty());
        reverse(&mut store, &undo, "2026-04-11");
        assert_eq!(double_payment_notices(&store).len(), 1);
    }

    #[test]
    fn a_payment_of_a_reopened_part_is_refused_when_its_accounts_are_not_clear() {
        let (mut store, fy) = test_ledger();
        let inv = unbooked_invoice(&mut store, &fy);
        let first = pay_part_to(&mut store, &inv, "3000", "100.00");
        let second = pay_part_to(&mut store, &inv, "2990", "100.00");
        pay(&mut store, &inv.id, "2026-04-20");
        reverse(&mut store, &first, "2026-05-01");
        reverse(&mut store, &second, "2026-05-01");
        pay_part_to(&mut store, &inv, "2990", "100.00");
        assert_eq!(state(&store, &inv.id), (InvoiceStatus::Issued, dec("100")));
        let before = posted(&store);
        let err = store
            .record_invoice_payment(&inv.id, date("2026-05-02"), Some("1910"), true, None)
            .unwrap_err();
        assert!(err.to_string().contains("tilejä voi päätellä"), "{err}");
        assert_eq!(posted(&store), before);
    }

    #[test]
    fn an_imported_account_with_a_dot_in_its_code_can_be_changed() {
        let (store, _) = test_ledger();
        store
            .connection()
            .execute(
                "INSERT INTO accounts (code, name, account_type, is_heading, report_group, is_active)
                 SELECT '19.10', 'Pankki', account_type, is_heading, report_group, is_active
                 FROM accounts WHERE code = '1910'",
                [],
            )
            .unwrap();
        let mut account = store.get_account("19.10").unwrap().unwrap();
        account.name = "Käyttötili".into();
        account.is_active = false;
        assert_eq!(store.update_account(&account).unwrap().name, "Käyttötili");
        account.code = "19.11".into();
        assert!(store.update_account(&account).is_err());
        assert!(store.create_account(&account).is_err());
    }

    #[test]
    fn a_draft_payment_counts_only_when_it_is_approved_and_then_needs_the_sale() {
        let (mut store, fy) = test_ledger();
        let input = sales_input(&fy, vec![line("100.00", "0")]);
        let id = store.create_invoice(&input).unwrap().id;
        let staged = InvoiceBookingMode::StageVoucher;
        let done = store.finalize_invoice(&id, staged, None).unwrap();
        let lines = [("1910", "D", "40.00"), ("1701", "C", "40.00")];
        let draft = partial_row(&done.invoice, "2026-04-10", &lines).draft;
        let payment = store
            .create_staged_voucher(kirja_core::StagedVoucherInput {
                fiscal_year_id: fy.clone(),
                series_code: draft.series_code,
                entry_date: draft.entry_date,
                description: draft.description,
                reference: draft.reference,
                corrects_voucher_id: None,
                source: None,
                notes: None,
                lines: draft.lines,
            })
            .unwrap();
        assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("100")));
        store.commit_staged_voucher(&payment.id).unwrap();
        assert_eq!(state(&store, &id), (InvoiceStatus::Issued, dec("60")));
        assert!(matches!(
            store.delete_staged_voucher(&done.staged_voucher.unwrap().id),
            Err(StorageError::DraftNeededByPayment { .. })
        ));
    }

    #[test]
    fn a_credit_note_books_nothing_when_the_sale_is_not_in_the_books() {
        use InvoiceBookingMode::{CommitVoucher, None as Unbooked, StageVoucher};
        for note_mode in [CommitVoucher, StageVoucher] {
            for sale_reversed in [false, true] {
                let (mut store, fy) = test_ledger();
                let input = sales_input(&fy, vec![line("100.00", "25.5")]);
                let id = store.create_invoice(&input).unwrap().id;
                let mode = if sale_reversed {
                    CommitVoucher
                } else {
                    Unbooked
                };
                let done = store.finalize_invoice(&id, mode, None).unwrap();
                if let Some(sale) = done.voucher {
                    reverse(&mut store, &sale.id, "2026-04-01");
                }
                let before = posted(&store);
                let note = store
                    .create_credit_note_draft(&id, date("2026-04-02"), None)
                    .unwrap();
                let note = store.finalize_invoice(&note.id, note_mode, None).unwrap();
                assert!(note.voucher.is_none() && note.staged_voucher.is_none());
                assert_eq!(posted(&store), before);
                assert_eq!(
                    store.get_invoice(&id).unwrap().status,
                    InvoiceStatus::Credited
                );
                assert!(deleted_draft_notices(&store).is_empty());
            }
        }
    }

    #[test]
    fn the_sale_draft_of_a_credited_invoice_is_kept_until_the_credit_is_gone() {
        let (mut store, fy) = test_ledger();
        let staged = InvoiceBookingMode::StageVoucher;
        let input = sales_input(&fy, vec![line("100.00", "25.5")]);
        let id = store.create_invoice(&input).unwrap().id;
        let sale = store.finalize_invoice(&id, staged, None).unwrap();
        let sale = sale.staged_voucher.unwrap().id;
        let note = store
            .create_credit_note_draft(&id, date("2026-04-02"), None)
            .unwrap();
        let note = store.finalize_invoice(&note.id, staged, None).unwrap();
        assert!(matches!(
            store.delete_staged_voucher(&sale),
            Err(StorageError::DraftNeededByCreditNote { .. })
        ));
        // Neither has to be booked: both drafts can go, the credit note first.
        store
            .delete_staged_voucher(&note.staged_voucher.unwrap().id)
            .unwrap();
        store.delete_staged_voucher(&sale).unwrap();
        assert!(posted(&store).is_empty());
    }

    #[test]
    fn a_credit_note_is_not_dated_before_its_invoice() {
        let (mut store, fy) = test_ledger();
        let inv = issue(&mut store, &sales_input(&fy, vec![line("100.00", "0")]));
        let early = date("2026-03-31");
        assert!(matches!(
            store.create_credit_note_draft(&inv.id, early, None),
            Err(StorageError::CreditBeforeInvoice { .. })
        ));
        let note = store
            .create_credit_note_draft(&inv.id, inv.issue_date, None)
            .unwrap();
        let input = inv.build_credit_note_input(early, None);
        assert!(store.update_invoice(&note.id, &input).is_err());
        // As an earlier version could save it.
        store
            .connection()
            .execute(
                "UPDATE invoices SET issue_date = '2026-03-31' WHERE id = ?1",
                [&note.id],
            )
            .unwrap();
        assert!(matches!(
            book(&mut store, &note.id),
            Err(StorageError::CreditBeforeInvoice { .. })
        ));
    }

    #[test]
    fn an_invoice_in_a_locked_period_is_refused_before_it_is_finalized() {
        for lock_year in [false, true] {
            let (mut store, fy) = test_ledger();
            let input = sales_input(&fy, vec![line("100.00", "25.5")]);
            let id = store.create_invoice(&input).unwrap().id;
            if lock_year {
                store.lock_fiscal_year(&fy).unwrap();
            } else {
                store
                    .lock_vat_period(&fy, date("2026-04-01"), date("2026-04-30"))
                    .unwrap();
            }
            let mut refuse = |mode| {
                let err = store.finalize_invoice(&id, mode, None).unwrap_err();
                assert_eq!(store.get_invoice(&id).unwrap().status, InvoiceStatus::Draft);
                err.to_string()
            };
            assert_eq!(
                refuse(InvoiceBookingMode::StageVoucher),
                refuse(InvoiceBookingMode::CommitVoucher)
            );
            assert!(store.list_staged_vouchers(None, None).unwrap().is_empty());
        }
    }

    #[test]
    fn a_large_invoice_number_does_not_stop_the_numbering() {
        let (mut store, fy) = test_ledger();
        let mut input = sales_input(&fy, vec![line("1.00", "0")]);
        assert_eq!(store.create_invoice(&input).unwrap().invoice_number, 1001);
        for number in [i64::MAX, kirja_core::MAX_INVOICE_NUMBER + 1, 0, -1] {
            input.invoice_number = Some(number);
            assert!(store.create_invoice(&input).is_err(), "{number}");
        }
        for format in [
            kirja_core::ReferenceFormat::Finnish,
            kirja_core::ReferenceFormat::Rf,
        ] {
            kirja_core::generate_invoice_reference(kirja_core::MAX_INVOICE_NUMBER, format).unwrap();
        }
        // The largest ones have no number after them.
        for number in [
            kirja_core::MAX_INVOICE_NUMBER - 1,
            kirja_core::MAX_INVOICE_NUMBER,
        ] {
            input.invoice_number = Some(number);
            store.create_invoice(&input).unwrap();
        }
        input.invoice_number = None;
        assert_eq!(store.create_invoice(&input).unwrap().invoice_number, 1002);

        // An earlier version accepted any number. Such an invoice still works.
        let old = store.create_invoice(&input).unwrap();
        store
            .connection()
            .execute(
                "UPDATE invoices SET invoice_number = ?1 WHERE id = ?2",
                rusqlite::params![i64::MAX, old.id],
            )
            .unwrap();
        assert_eq!(store.next_invoice_number().unwrap(), 1003);
        input.invoice_number = Some(i64::MAX);
        store.update_invoice(&old.id, &input).unwrap();
        let old = book(&mut store, &old.id).unwrap().invoice;
        assert_eq!(old.invoice_number, i64::MAX);
        assert_eq!(store.next_invoice_number().unwrap(), 1003);
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn invoice_numbers_are_allocated_to_several_programs_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.kirja");
        let store = LedgerStore::create(&path, init_named("Esimerkki Oy")).unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let input = sales_input(&fy, vec![line("1.00", "0")]);
        let barrier = std::sync::Barrier::new(6);
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    let mut store = LedgerStore::open(&path).unwrap();
                    barrier.wait();
                    for _ in 0..3 {
                        store.create_invoice(&input).unwrap();
                    }
                });
            }
        });
        let numbers = store.list_invoices(None, None).unwrap();
        let numbers: Vec<i64> = numbers.iter().rev().map(|i| i.invoice_number).collect();
        assert_eq!(numbers, (1001..1019).collect::<Vec<_>>());
    }

    fn init_named(name: &str) -> InitLedgerParams {
        InitLedgerParams {
            org_name: name.into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: date("2026-01-01"),
            fiscal_year_end: date("2026-12-31"),
        }
    }

    #[test]
    fn the_name_of_the_organization_is_checked_when_created_and_changed() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, _) = test_ledger();
        for (name, expected) in [
            ("", "Yrityksen nimi puuttuu."),
            ("   ", "Yrityksen nimi puuttuu."),
            (&"ä".repeat(201), "enintään 200 merkkiä"),
        ] {
            let path = dir.path().join("a.kirja");
            let created = LedgerStore::create(&path, init_named(name)).err().unwrap();
            assert!(created.to_string().contains(expected), "{created}");
            assert!(!path.exists());
            let update = kirja_core::OrganizationBillingUpdate {
                name: Some(name.into()),
                ..Default::default()
            };
            let changed = store.update_organization(&update).unwrap_err();
            assert_eq!(changed.to_string(), created.to_string());
        }
        // A longer name of an earlier version does not stop other changes.
        let long = "ä".repeat(300);
        store
            .connection()
            .execute("UPDATE organization SET name = ?1", [&long])
            .unwrap();
        let update = kirja_core::OrganizationBillingUpdate {
            name: Some(long.clone()),
            city: Some("Turku".into()),
            ..Default::default()
        };
        assert_eq!(store.update_organization(&update).unwrap().name, long);
    }

    #[test]
    fn fiscal_years_follow_each_other_and_get_balances_only_from_the_year_before() {
        let (mut store, fy) = test_ledger();
        let lines = [("1910", "D", "1000.00"), ("3100", "C", "1000.00")];
        store
            .commit_voucher(statement_draft(&fy, "2026-03-01", &lines))
            .unwrap();
        let mut open = |start: &str, end: &str, from: Option<&str>| {
            store.open_new_fiscal_year(OpenNewFiscalYearParams {
                name: start.into(),
                start_date: date(start),
                end_date: date(end),
                carry_forward_from_fy_id: from.map(Into::into),
                retained_earnings_account: RetainedEarningsAccount::Automatic,
            })
        };
        let err = open("2027-02-01", "2027-12-31", Some(&fy)).unwrap_err();
        assert!(err.to_string().contains("alettava 1.1.2027"), "{err}");
        let err = open("2025-01-01", "2025-11-30", None).unwrap_err();
        assert!(err.to_string().contains("päätyttävä 31.12.2025"), "{err}");
        assert!(matches!(
            open("2025-01-01", "2025-12-31", Some(&fy)),
            Err(StorageError::BalancesFromOtherYear { .. })
        ));
        let earlier = open("2025-01-01", "2025-12-31", None).unwrap();
        assert!(earlier.opening_voucher.is_none());
        let next = open("2027-01-01", "2027-12-31", Some(&fy)).unwrap();
        assert!(next.opening_voucher.is_some());
        assert!(matches!(
            open("2028-01-01", "2028-12-31", Some(&fy)),
            Err(StorageError::BalancesFromOtherYear { .. })
        ));
        // A gap that is already there can be filled from both ends, but not left in the middle.
        store
            .insert_fiscal_year("2031", date("2031-01-01"), date("2031-12-31"))
            .unwrap();
        let create = |year: &str| {
            let day = |d: &str| date(&format!("{year}-{d}"));
            store.create_fiscal_year(year, day("01-01"), day("12-31"))
        };
        assert!(create("2029").is_err());
        create("2030").unwrap();
        create("2028").unwrap();
        create("2029").unwrap();
        assert!(create("2033").is_err());
        create("2032").unwrap();
        assert!(store.verify_integrity().unwrap().ok);
    }
}
