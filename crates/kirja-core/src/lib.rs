//! Pure domain models, exact decimal math, and Finnish Accounting Act (*Kirjanpitolaki 1336/1997*)
//! invariants for `kirja`.

pub mod country;
pub mod error;
pub mod history;
pub mod invoice;
pub mod model;
pub mod money;
pub mod payroll;
pub mod qr;
pub mod report_template;
pub mod statement;
pub mod travel;
pub mod validation;
mod vat;

pub use country::{find_country, Country, COUNTRIES};
pub use error::DomainError;
pub use history::{names_party, NoVatCode, SimplePosting, VoucherHistory};
pub use invoice::{
    build_epc_sepa_qr_payload, build_virtual_barcode, build_virtual_barcode_v4,
    build_virtual_barcode_v5, buyer_business_id_issue, buyer_has_finnish_business_id,
    canonical_reference_keys, check_invoice_number, compute_finnish_reference,
    compute_receivables_summary, compute_rf_reference, derive_fi_vat_id, detect_finnish_bank_name,
    encode_code128c, finnish_to_rf_reference, format_finnish_reference, format_iban,
    format_reference_display, format_rf_reference, generate_invoice_reference,
    is_eu_service_sales_account, match_reference_to_open_invoice, normalize_bic,
    normalize_business_id, normalize_finnish_iban, normalize_finnish_reference,
    normalize_reference, normalize_rf_reference, normalize_vat_id, parse_late_interest,
    references_match, resolve_bank_name, validate_finnish_iban, validate_finnish_reference,
    validate_rf_reference, BarcodeBar, BuyerVatIdIssue, Code128Barcode, Contact, ContactInput,
    CreditExcess, Invoice, InvoiceBookingMode, InvoiceCreditRate, InvoiceCredits, InvoiceInput,
    InvoiceKind, InvoiceLanguage, InvoiceLine, InvoiceLineInput, InvoicePartialPayment,
    InvoicePayment, InvoicePaymentMatch, InvoiceStatus, InvoiceVatBreakdown, LateInterest,
    MatchConfidence, OpenReceivableItem, ReceivablesAging, ReceivablesSummary, ReferenceFormat,
    MAX_INVOICE_NUMBER, PARTIAL_PAYMENT_PREFIX, STATUTORY_LATE_INTEREST,
};
pub use model::{
    Account, AccountType, FiscalYear, IntegrityCheckReport, IntegrityIssue, Organization,
    OrganizationBillingUpdate, PeriodLock, PeriodStatus, Receipt, ReceiptMeta, ReceiptMimeType,
    ReportGroup, Side, StagedReceipt, StagedReceiptMeta, StagedVoucher, StagedVoucherInput,
    StagedVoucherStatus, TemplateKind, VatCode, VatDirection, Voucher, VoucherDraft, VoucherLine,
    VoucherLineDraft, VoucherSeries, MAX_RECEIPT_BYTES,
};
pub use money::{
    compute_vat_from_net, format_fi_eur, from_cents, normalize_eur, parse_eur, round_eur,
    split_gross_to_net_and_vat, MAX_EUR_AMOUNT,
};
pub use payroll::{
    is_full_reversal, lines_reverse, OutgoingPayment, PayrollPayables, PayrollPaymentMatch,
    PayrollPaymentOutcome, PayrollSettlementLine,
};
pub use qr::{encode_qr_matrix, QrMatrix};
pub use report_template::{
    CheckedTemplate, ReportTemplate, ReportTemplateRow, ReportTotals, RowSource, MAX_TEMPLATE_ROWS,
};
pub use statement::{
    find_possible_duplicates, looks_like_payment_reference, BookedTransaction, InvoiceToPay,
    PossibleDuplicate, StatementRow, StatementVoucher,
};
pub use travel::{
    is_unsafe_char, MileageLine, PerDiemKind, TravelCalculation, TravelClaim, TravelClaimInput,
    TravelCost, TravelCostInput, TravelDay,
};
pub use validation::{
    check_contact_texts, check_draft_texts, check_invoice_lines, check_receipt_filename,
    check_voucher_line_count, check_voucher_texts, is_valid_account_code, one_line, search_key,
    shorten, validate_account, validate_existing_account, ValidatedVoucher, ValidationContext,
    MAX_CONTACT_TEXT_CHARS, MAX_DRAFT_NOTES_CHARS, MAX_INVOICE_LINES, MAX_INVOICE_LINE_CHARS,
    MAX_INVOICE_UNIT_CHARS, MAX_VOUCHER_DESCRIPTION_CHARS, MAX_VOUCHER_LINES,
    MAX_VOUCHER_REFERENCE_CHARS,
};
pub use vat::{
    check_vat_code_rate, invoice_vat_warnings, is_vat_account_name, reported_vat,
    vat_code_for_rate, vat_code_on_date, vat_of_line, zero_rate_without_code, VatChecker,
    VatDifference, VatKind, VatLine, VatPosting, VatReason, VatReportDifference, VatReturnGroup,
    VatTotals, VatWarning, CONSTRUCTION_SALES_CODE, EU_GOODS_SALES_CODE, EU_SERVICE_SALES_CODE,
    SCRAP_METAL_SALES_CODE,
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, Utc};
    use rust_decimal::Decimal;
    use std::collections::HashMap;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn sample_context() -> (
        FiscalYear,
        HashMap<String, Account>,
        HashMap<String, VatCode>,
        Vec<PeriodLock>,
    ) {
        let fy = FiscalYear {
            id: "fy-2026".into(),
            name: "Tilikausi 2026".into(),
            start_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            status: PeriodStatus::Open,
            locked_at: None,
        };

        let mut accounts = HashMap::new();
        accounts.insert(
            "1000".into(),
            Account {
                code: "1000".into(),
                name: "VASTAAVAA".into(),
                account_type: AccountType::Asset,
                parent_code: None,
                is_heading: true,
                default_vat_code: None,
                report_group: ReportGroup::FixedAssets,
                is_active: true,
            },
        );
        accounts.insert(
            "1910".into(),
            Account {
                code: "1910".into(),
                name: "Pankkitili".into(),
                account_type: AccountType::Asset,
                parent_code: Some("1000".into()),
                is_heading: false,
                default_vat_code: None,
                report_group: ReportGroup::CashAndBank,
                is_active: true,
            },
        );
        accounts.insert(
            "3000".into(),
            Account {
                code: "3000".into(),
                name: "Myynti 25,5 %".into(),
                account_type: AccountType::Revenue,
                parent_code: None,
                is_heading: false,
                default_vat_code: Some("ALV255".into()),
                report_group: ReportGroup::Revenue,
                is_active: true,
            },
        );
        accounts.insert(
            "2939".into(),
            Account {
                code: "2939".into(),
                name: "Arvonlisäverovelka".into(),
                account_type: AccountType::Liability,
                parent_code: None,
                is_heading: false,
                default_vat_code: None,
                report_group: ReportGroup::ShortTermLiabilities,
                is_active: true,
            },
        );

        let mut vat_codes = HashMap::new();
        vat_codes.insert(
            "ALV255".into(),
            VatCode {
                code: "ALV255".into(),
                description: "Kotimaan myynti 25,5 %".into(),
                rate: dec("25.5"),
                direction: VatDirection::Sales,
                vat_account_code: Some("2939".into()),
                is_active: true,
            },
        );

        (fy, accounts, vat_codes, vec![])
    }

    #[test]
    fn fiscal_year_is_at_most_18_months() {
        let date = |s: &str| s.parse::<NaiveDate>().unwrap();
        for (start, latest_end) in [
            ("2026-07-01", "2027-12-31"),
            ("2026-01-01", "2027-06-30"),
            ("2026-01-15", "2027-07-14"),
            ("2026-12-31", "2028-06-30"),
            ("2026-01-31", "2027-07-30"),
            // Ends in February, in a leap year and in an ordinary one.
            ("2026-08-29", "2028-02-28"),
            ("2026-08-30", "2028-02-29"),
            ("2026-08-31", "2028-02-29"),
            ("2026-09-01", "2028-02-29"),
            ("2027-08-28", "2029-02-27"),
            ("2027-08-29", "2029-02-28"),
            ("2027-08-31", "2029-02-28"),
            ("2027-09-01", "2029-02-28"),
            // The 18th month has 30 days.
            ("2026-05-31", "2027-11-30"),
            ("2028-02-29", "2029-08-28"),
        ] {
            let (start, latest_end) = (date(start), date(latest_end));
            assert_eq!(FiscalYear::latest_end(start), latest_end, "{start}");
            FiscalYear::check_length(start, latest_end).unwrap();
            assert_eq!(
                FiscalYear::check_length(start, latest_end.succ_opt().unwrap()),
                Err(DomainError::FiscalYearTooLong {
                    start_date: start,
                    end_date: latest_end.succ_opt().unwrap(),
                    latest_end,
                })
            );
        }
        // No panic at the end of the calendar.
        FiscalYear::check_length(NaiveDate::MAX, NaiveDate::MAX).unwrap();
        assert!(FiscalYear::check_length(NaiveDate::MIN, NaiveDate::MAX).is_err());
    }

    #[test]
    fn rejects_out_of_range_and_non_plain_amounts_without_panicking() {
        assert_eq!(MAX_EUR_AMOUNT, dec("999999999999.99"));
        assert!(normalize_eur(MAX_EUR_AMOUNT).is_ok());
        assert!(normalize_eur(-MAX_EUR_AMOUNT).is_ok());
        assert!(matches!(
            normalize_eur(dec("1000000000000.00")),
            Err(DomainError::AmountOutOfRange(_))
        ));
        for raw in ["1e28", "5E3", "1_000", "", "-", "+", "1.2.3", "0x10"] {
            assert!(parse_eur(raw).is_err(), "'{raw}' must be rejected");
        }
        assert_eq!(parse_eur("-1 234,50 €").unwrap(), dec("-1234.50"));
        for (raw, expected) in [
            ("1\u{a0}234 567,89 EUR", "1234567.89"),
            ("+ 12 345", "12345.00"),
            ("- 5", "-5.00"),
            (",5", "0.50"),
        ] {
            assert_eq!(parse_eur(raw).unwrap(), dec(expected), "{raw}");
        }
        // Spaces must make groups of three digits.
        for raw in [
            "1 2 3,4",
            "1234 567,00",
            "1 23",
            "1  234",
            "1 234,5 6",
            "1 234 ,50",
            "- - 5",
        ] {
            assert!(parse_eur(raw).is_err(), "'{raw}' must be rejected");
        }

        // Absurd operands saturate instead of panicking with "Multiplication overflowed".
        let huge = Decimal::MAX;
        let (net, vat) = split_gross_to_net_and_vat(huge, dec("25.5"));
        assert!(normalize_eur(net).is_err() || normalize_eur(vat).is_err());
        let _ = compute_vat_from_net(huge, huge);
        let _ = compute_vat_from_net(-huge, huge);
        let _ = split_gross_to_net_and_vat(huge, huge);
    }

    #[test]
    fn validates_balanced_vat_voucher() {
        let (fy, accounts, vat_codes, locks) = sample_context();
        let (net, vat) = split_gross_to_net_and_vat(dec("125.50"), dec("25.5"));
        assert_eq!(net, dec("100.00"));
        assert_eq!(vat, dec("25.50"));

        let draft = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "my".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            description: "Konsultointilasku #1".into(),
            reference: Some("RF18539007547034".into()),
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("125.50")),
                VoucherLineDraft::credit("3000", net).with_vat("ALV255", dec("25.5"), vat),
                VoucherLineDraft::credit("2939", vat),
            ],
        };

        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts,
            vat_codes: &vat_codes,
            vat_periods: &locks,
        };
        let validated = draft.validate(&ctx).expect("should validate");
        assert_eq!(validated.total_amount(), dec("125.50"));
        assert_eq!(validated.draft().series_code, "MY");
    }

    #[test]
    fn validates_zero_line_memo_voucher_and_rejects_single_line_voucher() {
        let (fy, accounts, vat_codes, locks) = sample_context();
        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts,
            vat_codes: &vat_codes,
            vat_periods: &locks,
        };

        let zero_line = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "MU".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            description: "Tyhjä väliotsikko / mitätöity tosite".into(),
            reference: Some("TLK-303".into()),
            corrects_voucher_id: None,
            lines: vec![],
        };
        let validated = zero_line
            .validate(&ctx)
            .expect("0-line memo voucher should validate");
        assert_eq!(validated.total_amount(), Decimal::ZERO);
        assert!(validated.draft().lines.is_empty());

        let one_line = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "MU".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            description: "Yksirivinen virhe".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![VoucherLineDraft::debit("1910", dec("10.00"))],
        };
        assert_eq!(
            one_line.validate(&ctx).unwrap_err(),
            DomainError::InsufficientLines(1)
        );
    }

    #[test]
    fn rejects_unbalanced_voucher() {
        let (fy, accounts, vat_codes, locks) = sample_context();
        let draft = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "MU".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            description: "Virheellinen tosite".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("100.00")),
                VoucherLineDraft::credit("3000", dec("99.99")),
            ],
        };
        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts,
            vat_codes: &vat_codes,
            vat_periods: &locks,
        };
        let err = draft.validate(&ctx).unwrap_err();
        assert!(matches!(err, DomainError::UnbalancedVoucher { .. }));
    }

    #[test]
    fn rejects_posting_to_heading_account() {
        let (fy, accounts, vat_codes, locks) = sample_context();
        let draft = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "MU".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            description: "Otsikkotilille kirjaus".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1000", dec("50.00")),
                VoucherLineDraft::credit("3000", dec("50.00")),
            ],
        };
        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts,
            vat_codes: &vat_codes,
            vat_periods: &locks,
        };
        assert_eq!(
            draft.validate(&ctx).unwrap_err(),
            DomainError::HeadingAccountNotPostable("1000".into())
        );
    }

    #[test]
    fn rejects_locked_vat_period() {
        let (fy, accounts, vat_codes, mut locks) = sample_context();
        locks.push(PeriodLock {
            id: "vat-2026-01".into(),
            fiscal_year_id: fy.id.clone(),
            start_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
            status: PeriodStatus::Locked,
            locked_at: Some(Utc::now()),
            net_vat_payable: Some(dec("100.00")),
        });
        let draft = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "MU".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
            description: "Lukittu kausi".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", dec("50.00")),
                VoucherLineDraft::credit("3000", dec("50.00")),
            ],
        };
        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts,
            vat_codes: &vat_codes,
            vat_periods: &locks,
        };
        assert!(matches!(
            draft.validate(&ctx).unwrap_err(),
            DomainError::DateInLockedVatPeriod { .. }
        ));
    }

    #[test]
    fn reversal_voucher_swaps_sides_and_links_original() {
        let original = Voucher {
            id: "v-1".into(),
            fiscal_year_id: "fy-2026".into(),
            series_code: "MY".into(),
            voucher_number: 7,
            entry_date: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
            description: "Myynti".into(),
            reference: Some("12345".into()),
            corrects_voucher_id: None,
            committed_at: Utc::now(),
            lines: vec![
                VoucherLine {
                    id: "l-1".into(),
                    line_no: 1,
                    account_code: "1910".into(),
                    side: Side::Debit,
                    amount: dec("100.00"),
                    description: None,
                    vat_code: None,
                    vat_rate: None,
                    vat_amount: None,
                },
                VoucherLine {
                    id: "l-2".into(),
                    line_no: 2,
                    account_code: "3000".into(),
                    side: Side::Credit,
                    amount: dec("100.00"),
                    description: None,
                    vat_code: Some("ALV0".into()),
                    vat_rate: Some(dec("0")),
                    vat_amount: Some(dec("0.00")),
                },
            ],
        };

        let rev =
            original.build_reversal_draft(NaiveDate::from_ymd_opt(2026, 2, 2).unwrap(), "KO", None);
        assert_eq!(rev.corrects_voucher_id.as_deref(), Some("v-1"));
        assert_eq!(rev.lines[0].side, Side::Credit);
        assert_eq!(rev.lines[1].side, Side::Debit);
    }

    #[test]
    fn exact_decimal_vat_split_and_formatting() {
        // 99.99 EUR gross @ 25.5% VAT -> vat = 20.32, net = 79.67 -> sum = 99.99 exactly
        let (net, vat) = split_gross_to_net_and_vat(dec("99.99"), dec("25.5"));
        assert_eq!(net + vat, dec("99.99"));
        assert_eq!(vat, dec("20.32"));
        assert_eq!(net, dec("79.67"));
        assert_eq!(format_fi_eur(dec("12345.67")), "12 345,67");
        assert_eq!(format_fi_eur(dec("-42.50")), "-42,50");
        assert_eq!(parse_eur("1 234,56 €").unwrap(), dec("1234.56"));
    }

    #[test]
    fn rejects_inactive_vat_code_and_decimal_overflow() {
        let (fy, accounts, mut vat_codes, locks) = sample_context();
        vat_codes.get_mut("ALV255").unwrap().is_active = false;
        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts,
            vat_codes: &vat_codes,
            vat_periods: &locks,
        };

        let inactive_draft = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "MY".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            description: "Inactive VAT".into(),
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
        };
        assert_eq!(
            inactive_draft.validate(&ctx).unwrap_err(),
            DomainError::InactiveVatCode("ALV255".into())
        );

        let huge = dec("50000000000000000000000000000");
        let overflow_draft = VoucherDraft {
            fiscal_year_id: fy.id.clone(),
            series_code: "MY".into(),
            entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            description: "Overflow test".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("1910", huge),
                VoucherLineDraft::debit("1910", huge),
                VoucherLineDraft::credit("3000", huge),
                VoucherLineDraft::credit("3000", huge),
            ],
        };
        // Rejected by the per-line amount bound before the totals could overflow.
        assert_eq!(
            overflow_draft.validate(&ctx).unwrap_err(),
            DomainError::AmountOutOfRange(huge)
        );
    }

    #[test]
    fn validates_receipt_magic_bytes() {
        assert!(ReceiptMimeType::Pdf
            .validate_content("invoice.pdf", b"%PDF-1.7\n")
            .is_ok());
        assert!(ReceiptMimeType::Jpeg
            .validate_content("photo.jpg", &[0xFF, 0xD8, 0xFF, 0xE0])
            .is_ok());
        assert!(ReceiptMimeType::Png
            .validate_content(
                "scan.png",
                &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
            )
            .is_ok());
        assert!(matches!(
            ReceiptMimeType::Pdf.validate_content("spoof.pdf", b"<html><script>"),
            Err(DomainError::InvalidReceiptContent { .. })
        ));
    }

    #[test]
    fn validates_accounts_and_parses_rental_template() {
        assert_eq!(
            TemplateKind::parse("vuokraustoiminta"),
            Some(TemplateKind::Vuokraustoiminta)
        );
        assert_eq!(
            TemplateKind::parse("rental"),
            Some(TemplateKind::Vuokraustoiminta)
        );
        assert_eq!(TemplateKind::Vuokraustoiminta.as_str(), "vuokraustoiminta");

        let valid = Account {
            code: " 4020 ".into(),
            name: " Hoitovastike (Asunto B) ".into(),
            account_type: AccountType::Expense,
            parent_code: Some(" 4000H ".into()),
            is_heading: false,
            default_vat_code: Some(" VEROTON ".into()),
            report_group: ReportGroup::OtherOperatingExpenses,
            is_active: true,
        };
        let norm = validate_account(&valid).unwrap();
        assert_eq!(norm.code, "4020");
        assert_eq!(norm.name, "Hoitovastike (Asunto B)");
        assert_eq!(norm.parent_code.as_deref(), Some("4000H"));
        assert_eq!(norm.default_vat_code.as_deref(), Some("VEROTON"));

        // Incompatible report group
        let bad_rg = Account {
            report_group: ReportGroup::CashAndBank,
            ..valid.clone()
        };
        assert!(matches!(
            validate_account(&bad_rg),
            Err(DomainError::IncompatibleReportGroup { .. })
        ));

        // Heading cannot carry default VAT
        let bad_heading = Account {
            is_heading: true,
            ..valid.clone()
        };
        assert!(matches!(
            validate_account(&bad_heading),
            Err(DomainError::HeadingAccountDefaultVat(_))
        ));

        // Self-parent is rejected
        let self_parent = Account {
            code: "4020".into(),
            parent_code: Some("4020".into()),
            ..valid
        };
        assert!(matches!(
            validate_account(&self_parent),
            Err(DomainError::SelfParentAccount(_))
        ));
    }

    #[test]
    fn vat_direction_signs_amounts_by_posting_side() {
        for (direction, normal) in [
            (VatDirection::Sales, Side::Credit),
            (VatDirection::Exempt, Side::Credit),
            (VatDirection::Purchase, Side::Debit),
            (VatDirection::ReverseCharge, Side::Debit),
        ] {
            assert_eq!(direction.normal_side(), normal);
            for raw in ["2.55", "-2.55"] {
                assert_eq!(direction.signed_amount(normal, dec(raw)), dec("2.55"));
                assert_eq!(
                    direction.signed_amount(normal.opposite(), dec(raw)),
                    dec("-2.55")
                );
            }
        }
    }

    #[test]
    fn long_texts_and_too_many_lines_are_refused() {
        let (fy, accounts, vat_codes, locks) = sample_context();
        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts,
            vat_codes: &vat_codes,
            vat_periods: &locks,
        };
        let draft = |description: usize, reference: usize, line: usize, pairs: usize| {
            let text = |n| "ä".repeat(n);
            VoucherDraft {
                fiscal_year_id: fy.id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
                description: text(description),
                reference: Some(text(reference)),
                corrects_voucher_id: None,
                lines: (0..pairs)
                    .flat_map(|_| {
                        [
                            VoucherLineDraft::debit("1910", dec("1.00"))
                                .with_description(text(line)),
                            VoucherLineDraft::credit("3000", dec("1.00")),
                        ]
                    })
                    .collect(),
            }
        };
        assert!(draft(1_000, 200, 1_000, 5_000).validate(&ctx).is_ok());
        for (bad, message) in [
            (
                draft(1_001, 1, 1, 1),
                "Selite on liian pitkä. Siinä voi olla enintään 1000 merkkiä.",
            ),
            (
                draft(1, 201, 1, 1),
                "Viite on liian pitkä. Siinä voi olla enintään 200 merkkiä.",
            ),
            (
                draft(1, 1, 1_001, 1),
                "Rivin selite on liian pitkä. Siinä voi olla enintään 1000 merkkiä.",
            ),
            (
                draft(1, 1, 1, 5_001),
                "Tositteella on liikaa rivejä (10002). Rivejä voi olla enintään 10000.",
            ),
        ] {
            assert_eq!(bad.validate(&ctx).unwrap_err().to_string(), message);
        }
    }

    #[test]
    fn texts_are_shortened_by_characters_and_put_on_one_line() {
        assert_eq!(shorten("ääkköset", 8), "ääkköset");
        assert_eq!(shorten("ääkköset", 5), "ääkk…");
        assert_eq!(one_line("a\r\nb\tc\u{1b}\u{202e}\u{2028}ä"), "a  b c   ä");
        assert!(check_receipt_filename("lasku – ä.pdf").is_ok());
        for name in ["a\nb.pdf", "lasku\u{202e}fdp.exe.pdf", "a\u{2028}.pdf"] {
            assert!(check_receipt_filename(name).is_err(), "{name:?}");
        }
    }
}
