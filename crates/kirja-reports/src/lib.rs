//! Finnish statutory financial reports (*Päiväkirja*, *Pääkirja*, *Tuloslaskelma*,
//! *Tase*, *ALV-laskelma*), the user's own reports, and embedded 100% offline Typst PDF typesetting engine.

pub mod calc;
pub mod error;
pub mod export;
pub mod finvoice;
pub mod own;
pub mod text;
pub mod travel;
pub mod typst_engine;

use chrono::NaiveDate;
use kirja_core::{Invoice, InvoiceBookingMode};
use kirja_storage::{FinalizedInvoice, LedgerStore, StorageError};

pub use calc::{
    build_alv_laskelma, build_paakirja, build_paivakirja, build_tase, build_tuloslaskelma,
    lock_vat_period, AlvLaskelmaReport, JournalLineRow, JournalVoucherRow, LedgerAccountSection,
    LedgerEntryRow, PaakirjaReport, PaivakirjaReport, ReportHeader, ReportKind,
    StatementAccountLine, StatementSection, TaseReport, TuloslaskelmaReport, VatReturnField,
    VatReturnRow, VatSummaryRow,
};
pub use error::ReportError;
pub use export::{
    generate_audit_package_zip, generate_voucher_pdf, generate_vouchers_csv, AuditPackageSummary,
};
pub use finvoice::{generate_finvoice_xml, FinvoiceBuyer, FinvoiceMissing};
pub use own::{
    build_own_report, render_own_report_csv, render_own_report_pdf, render_own_report_text,
    OwnReport, OwnReportPeriod, OwnReportRow,
};
pub use text::{
    render_alv_text, render_paakirja_text, render_paivakirja_text, render_tase_text,
    render_tuloslaskelma_text,
};
pub use travel::{
    create_travel_claim_draft, import_capture, render_travel_claim_pdf, suggest_travel_accounts,
    ReceiptFile, TravelAccounts, TravelBooking,
};
pub use typst_engine::{
    build_invoice_typst_source, build_paivakirja_typst_source, compile_typst_to_pdf,
    render_alv_pdf, render_invoice_pdf, render_paakirja_pdf, render_paivakirja_pdf,
    render_tase_pdf, render_tuloslaskelma_pdf, render_voucher_pdf, SingleVoucherPdfInput,
};

/// Generate offline Typst PDF bytes for a stored invoice or credit note (including Finnish
/// virtual barcode, scannable vector Code 128 Set C barcode, and EPC SEPA QR code).
pub fn generate_invoice_pdf(store: &LedgerStore, invoice_id: &str) -> Result<Vec<u8>, ReportError> {
    let org = store.organization()?;
    let invoice = store.get_invoice(invoice_id)?;
    store.check_invoice_size(&invoice)?;
    render_invoice_pdf(&org, &invoice)
}

/// Generate an offline **Finvoice 3.0** XML document for a stored invoice or credit note, or tell
/// what must be added first: see [`FinvoiceMissing`].
pub fn generate_invoice_finvoice_xml(
    store: &LedgerStore,
    invoice_id: &str,
) -> Result<String, ReportError> {
    let org = store.organization()?;
    let invoice = store.get_invoice(invoice_id)?;
    store.check_invoice_size(&invoice)?;
    let buyer = FinvoiceBuyer::find(&invoice, &store.list_contacts()?);
    let original = invoice
        .credits_invoice_id
        .as_deref()
        .map(|id| store.get_invoice(id))
        .transpose()?;
    generate_finvoice_xml(&org, &invoice, &buyer, original.as_ref())
}

/// Render the finalized offline Typst PDF for a draft invoice and atomically finalize it
/// (`draft` -> `issued`), attaching the PDF to the committed or staged `MY` sales voucher when requested.
pub fn finalize_invoice_with_pdf(
    store: &mut LedgerStore,
    invoice_id: &str,
    booking_mode: InvoiceBookingMode,
) -> Result<(FinalizedInvoice, Vec<u8>), ReportError> {
    let draft = store.get_invoice(invoice_id)?;
    finalize_seen_invoice_with_pdf(store, &draft, booking_mode, false)
}

/// Like [`finalize_invoice_with_pdf`], but refused if the draft is no longer exactly `seen`, the
/// one that the user was shown. `by_delivery_date` as in [`LedgerStore::finalize_invoice_as_seen`].
pub fn finalize_seen_invoice_with_pdf(
    store: &mut LedgerStore,
    seen: &Invoice,
    booking_mode: InvoiceBookingMode,
    by_delivery_date: bool,
) -> Result<(FinalizedInvoice, Vec<u8>), ReportError> {
    // Before the PDF, so that a changed draft is not refused for something else. A change made
    // after this is noticed when finalizing, so the PDF is always of the finalized invoice.
    let draft = store.get_invoice(&seen.id)?;
    if draft != *seen {
        return Err(StorageError::InvoiceDraftChanged(draft.invoice_number).into());
    }
    let org = store.organization()?;
    let preview = store.prepare_invoice_for_pdf(&seen.id)?;
    let pdf_bytes = render_invoice_pdf(&org, &preview)?;
    let finalized =
        store.finalize_invoice_as_seen(seen, booking_mode, by_delivery_date, Some(&pdf_bytes))?;
    Ok((finalized, pdf_bytes))
}

/// The balance sheet on `end_date`. It doesn't use `start_date`, but a wrong one is still refused.
fn tase_of_period(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<TaseReport, ReportError> {
    store
        .get_fiscal_year(fiscal_year_id)?
        .report_period(start_date, end_date)?;
    build_tase(store, fiscal_year_id, end_date)
}

/// Generate PDF bytes offline for any of the 5 statutory Finnish reports.
pub fn generate_report_pdf(
    store: &LedgerStore,
    fiscal_year_id: &str,
    kind: ReportKind,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<Vec<u8>, ReportError> {
    match kind {
        ReportKind::Paivakirja => {
            let r = build_paivakirja(store, fiscal_year_id, start_date, end_date)?;
            render_paivakirja_pdf(&r)
        }
        ReportKind::Paakirja => {
            let r = build_paakirja(store, fiscal_year_id, start_date, end_date)?;
            render_paakirja_pdf(&r)
        }
        ReportKind::Tuloslaskelma => {
            let r = build_tuloslaskelma(store, fiscal_year_id, start_date, end_date)?;
            render_tuloslaskelma_pdf(&r)
        }
        ReportKind::Tase => {
            let r = tase_of_period(store, fiscal_year_id, start_date, end_date)?;
            render_tase_pdf(&r)
        }
        ReportKind::AlvLaskelma => {
            let r = build_alv_laskelma(store, fiscal_year_id, start_date, end_date)?;
            render_alv_pdf(&r)
        }
    }
}

/// Generate formatted plain-text report output.
pub fn generate_report_text(
    store: &LedgerStore,
    fiscal_year_id: &str,
    kind: ReportKind,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<String, ReportError> {
    match kind {
        ReportKind::Paivakirja => Ok(render_paivakirja_text(&build_paivakirja(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?)),
        ReportKind::Paakirja => Ok(render_paakirja_text(&build_paakirja(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?)),
        ReportKind::Tuloslaskelma => Ok(render_tuloslaskelma_text(&build_tuloslaskelma(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?)),
        ReportKind::Tase => Ok(render_tase_text(&tase_of_period(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?)),
        ReportKind::AlvLaskelma => Ok(render_alv_text(&build_alv_laskelma(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?)),
    }
}

/// Generate JSON representation of any statutory report.
pub fn generate_report_json(
    store: &LedgerStore,
    fiscal_year_id: &str,
    kind: ReportKind,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<String, ReportError> {
    let val = match kind {
        ReportKind::Paivakirja => serde_json::to_value(build_paivakirja(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?),
        ReportKind::Paakirja => {
            serde_json::to_value(build_paakirja(store, fiscal_year_id, start_date, end_date)?)
        }
        ReportKind::Tuloslaskelma => serde_json::to_value(build_tuloslaskelma(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?),
        ReportKind::Tase => {
            serde_json::to_value(tase_of_period(store, fiscal_year_id, start_date, end_date)?)
        }
        ReportKind::AlvLaskelma => serde_json::to_value(build_alv_laskelma(
            store,
            fiscal_year_id,
            start_date,
            end_date,
        )?),
    }
    .map_err(|e| ReportError::TypstCompile(e.to_string()))?;

    serde_json::to_string_pretty(&val).map_err(|e| ReportError::TypstCompile(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirja_core::{ContactInput, Side, TemplateKind, VoucherDraft, VoucherLineDraft};
    use kirja_storage::InitLedgerParams;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    /// A customer who receives e-invoices.
    fn finvoice_contact(name: &str, business_id: Option<&str>) -> ContactInput {
        ContactInput {
            name: name.into(),
            business_id: business_id.map(Into::into),
            street_address: None,
            postal_code: None,
            city: None,
            country: None,
            email: None,
            phone: None,
            reference_note: None,
            payment_terms_days: None,
            einvoice_address: Some("FI55 4234 5670 0000 81".into()),
            einvoice_operator: Some("NDEAFIHH".into()),
            vat_id: None,
        }
    }

    fn seeded_ledger() -> (LedgerStore, String) {
        let mut store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Koodipaja Oy".into(),
            business_id: Some("2345678-0".into()),
            domicile: Some("Helsinki".into()),
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Tilikausi 2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        })
        .unwrap();
        // New ledgers default to one series; this fixture exercises several tositelajit.
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                single_series_code: Some(String::new()),
                ..Default::default()
            })
            .unwrap();
        let fy_id = store.list_fiscal_years().unwrap()[0].id.clone();

        // 1. Share capital deposit 2500.00 EUR
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "PA".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
                description: "Osakepääoman maksu".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("2500.00")),
                    VoucherLineDraft::credit("2001", dec("2500.00")),
                ],
            })
            .unwrap();

        // 2. Consulting sale 1000.00 + 25.5% VAT = 1255.00 EUR
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MY".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
                description: "Ohjelmistokonsultointi".into(),
                reference: Some("RF18539007547034".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("1255.00")),
                    VoucherLineDraft::credit("3000", dec("1000.00")).with_vat(
                        "ALV255",
                        dec("25.5"),
                        dec("255.00"),
                    ),
                    VoucherLineDraft::credit("2939", dec("255.00")),
                ],
            })
            .unwrap();

        // 3. SaaS expense 200.00 + 25.5% VAT = 251.00 EUR
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "OS".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 20).unwrap(),
                description: "Pilvipalvelut tammikuu".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("7750", dec("200.00")).with_vat(
                        "OSTO255",
                        dec("25.5"),
                        dec("51.00"),
                    ),
                    VoucherLineDraft::debit("1763", dec("51.00")),
                    VoucherLineDraft::credit("1910", dec("251.00")),
                ],
            })
            .unwrap();

        // 4. Zero-line memo voucher (e.g. legacy Tappio placeholder/voided event)
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 1, 25).unwrap(),
                description: "Tyhjä muistiotosite".into(),
                reference: Some("TLK-303".into()),
                corrects_voucher_id: None,
                lines: vec![],
            })
            .unwrap();

        (store, fy_id)
    }

    #[test]
    fn reports_refuse_a_period_that_is_backwards_or_outside_the_fiscal_year() {
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        let store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: day("2026-01-01"),
            fiscal_year_end: day("2026-12-31"),
        })
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        let results = |start: Option<&str>, end: Option<&str>| {
            let (start, end) = (start.map(day), end.map(day));
            let mut all = vec![generate_vouchers_csv(&store, &fy, start, end).map(|_| ())];
            for kind in [
                ReportKind::Paivakirja,
                ReportKind::Paakirja,
                ReportKind::Tuloslaskelma,
                ReportKind::Tase,
                ReportKind::AlvLaskelma,
            ] {
                all.push(generate_report_text(&store, &fy, kind, start, end).map(|_| ()));
                all.push(generate_report_json(&store, &fy, kind, start, end).map(|_| ()));
                all.push(generate_report_pdf(&store, &fy, kind, start, end).map(|_| ()));
            }
            all
        };
        for (start, end, reason) in [
            (
                Some("2026-12-31"),
                Some("2026-01-01"),
                "Alkupäivä 31.12.2026 on loppupäivän 1.1.2026 jälkeen.",
            ),
            (
                Some("2020-01-01"),
                Some("2020-12-31"),
                "Päivä 1.1.2020 ei ole tilikaudella",
            ),
            (
                Some("2027-01-01"),
                None,
                "Päivä 1.1.2027 ei ole tilikaudella",
            ),
            (
                None,
                Some("2020-12-31"),
                "Päivä 31.12.2020 ei ole tilikaudella",
            ),
            (
                Some("2026-12-01"),
                Some("2027-01-31"),
                "Päivä 31.1.2027 ei ole tilikaudella",
            ),
        ] {
            for result in results(start, end) {
                let err = result.unwrap_err().to_string();
                assert!(err.starts_with(reason), "{start:?} {end:?}: {err}");
            }
        }
        for (start, end) in [
            (None, None),
            (Some("2026-01-01"), Some("2026-12-31")),
            (Some("2026-05-05"), Some("2026-05-05")),
        ] {
            assert!(results(start, end).iter().all(Result::is_ok));
        }
    }

    #[test]
    fn a_vat_period_is_locked_with_the_vat_that_is_in_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alv.kirja");
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        let store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Esimerkki Oy".into(),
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
        let (start, end) = (day("2026-01-01"), day("2026-01-31"));

        // Another program books a sale after the user was shown 0.00.
        LedgerStore::open(&path)
            .unwrap()
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy.clone(),
                series_code: "MU".into(),
                entry_date: day("2026-01-15"),
                description: "Myynti".into(),
                reference: None,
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
            .unwrap();
        let err = lock_vat_period(&store, &fy, start, end, Some(dec("0.00"))).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("ALV-kauden maksettava vero on nyt 25,50 €, ei 0,00 €"),
            "{err}"
        );
        assert!(store.list_vat_periods(&fy).unwrap().is_empty());

        // The amount is calculated under the write lock.
        let refused = store.lock_vat_period_with(&fy, start, end, |s| {
            assert!(!s.connection().is_autocommit());
            Err::<_, ReportError>(ReportError::ArithmeticOverflow)
        });
        assert!(refused.is_err());
        assert!(store.connection().is_autocommit());

        let lock = lock_vat_period(&store, &fy, start, end, Some(dec("25.5"))).unwrap();
        assert_eq!(lock.net_vat_payable, Some(dec("25.50")));
        assert_eq!(store.list_vat_periods(&fy).unwrap(), [lock]);
        assert!(lock_vat_period(&store, &fy, start, end, None).is_err());
    }

    #[test]
    fn generates_all_five_statutory_reports_and_offline_typst_pdfs() {
        let (store, fy_id) = seeded_ledger();

        let paivakirja = build_paivakirja(&store, &fy_id, None, None).unwrap();
        let stored_vouchers = store.list_vouchers(&fy_id, None, None).unwrap();
        assert_eq!(paivakirja.vouchers.len(), stored_vouchers.len());
        for (row, stored) in paivakirja.vouchers.iter().zip(stored_vouchers.iter()) {
            assert_eq!(row.voucher_id, stored.id);
        }

        let pk_text =
            generate_report_text(&store, &fy_id, ReportKind::Paivakirja, None, None).unwrap();
        let pk_json =
            generate_report_json(&store, &fy_id, ReportKind::Paivakirja, None, None).unwrap();
        let pk_typst = build_paivakirja_typst_source(&paivakirja);
        for stored in &stored_vouchers {
            assert!(
                pk_text.contains(&format!("Tosite-ID: {}", stored.id)),
                "päiväkirja text missing voucher primary key {}",
                stored.id
            );
            assert!(
                pk_json.contains(&format!("\"voucher_id\": \"{}\"", stored.id)),
                "päiväkirja JSON missing voucher primary key {}",
                stored.id
            );
            assert!(
                pk_typst.contains(&format!("Tosite-ID: #raw(\"{}\")", stored.id)),
                "päiväkirja Typst source missing voucher primary key {}",
                stored.id
            );
        }

        let tulos = build_tuloslaskelma(&store, &fy_id, None, None).unwrap();
        assert_eq!(tulos.net_profit, dec("800.00"));

        let tase = build_tase(&store, &fy_id, None).unwrap();
        assert!(tase.is_balanced);
        // Bank = 2500 + 1255 - 251 = 3504.00; VAT receivable = 51.00 => Assets = 3555.00
        // Equity = 2500 + 800 profit = 3300.00; VAT payable = 255.00 => Vastattavaa = 3555.00
        assert_eq!(tase.total_assets, dec("3555.00"));
        assert_eq!(tase.total_equity_and_liabilities, dec("3555.00"));

        let alv = build_alv_laskelma(&store, &fy_id, None, None).unwrap();
        assert_eq!(alv.total_sales_vat, dec("255.00"));
        assert_eq!(alv.total_deductible_vat, dec("51.00"));
        assert_eq!(alv.net_vat_payable, dec("204.00"));

        // Verify offline embedded Typst compiles every single statutory report into valid PDF bytes
        for kind in [
            ReportKind::Paivakirja,
            ReportKind::Paakirja,
            ReportKind::Tuloslaskelma,
            ReportKind::Tase,
            ReportKind::AlvLaskelma,
        ] {
            let pdf = generate_report_pdf(&store, &fy_id, kind, None, None)
                .unwrap_or_else(|e| panic!("PDF generation failed for {kind:?}: {e}"));
            assert!(
                pdf.starts_with(b"%PDF-"),
                "{kind:?} output did not start with %PDF-"
            );
            assert!(pdf.len() > 2000, "{kind:?} PDF unexpectedly tiny");
        }
    }

    /// The account of the *pääkirja* as (opening, debit, credit, closing).
    fn ledger_account(r: &PaakirjaReport, code: &str) -> Option<[String; 4]> {
        let a = r.accounts.iter().find(|a| a.account_code == code)?;
        Some(
            [
                a.opening_balance,
                a.total_debit,
                a.total_credit,
                a.closing_balance,
            ]
            .map(|d| d.to_string()),
        )
    }

    #[test]
    fn paakirja_of_part_of_a_year_starts_from_the_balance_before_it() {
        let day = |s: &str| Some(s.parse::<NaiveDate>().unwrap());
        let mut store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: day("2026-01-01").unwrap(),
            fiscal_year_end: day("2026-12-31").unwrap(),
        })
        .unwrap();
        let old = store.list_fiscal_years().unwrap()[0].id.clone();
        let post = |store: &mut LedgerStore, fy: &str, date: &str, debit, credit, amount| {
            store
                .commit_voucher(VoucherDraft {
                    fiscal_year_id: fy.into(),
                    series_code: "MU".into(),
                    entry_date: day(date).unwrap(),
                    description: "Vienti".into(),
                    reference: None,
                    corrects_voucher_id: None,
                    lines: vec![
                        VoucherLineDraft::debit(debit, dec(amount)),
                        VoucherLineDraft::credit(credit, dec(amount)),
                    ],
                })
                .unwrap();
        };
        post(&mut store, &old, "2026-01-10", "1910", "2250", "1000.00");
        post(&mut store, &old, "2026-01-20", "7800", "1910", "30.00");
        post(&mut store, &old, "2026-01-21", "1763", "1910", "5.00");
        post(&mut store, &old, "2026-01-22", "1910", "1763", "5.00");
        post(&mut store, &old, "2026-02-10", "7800", "1910", "100.00");
        post(&mut store, &old, "2026-03-10", "7800", "1910", "7.00");

        let feb = |store: &LedgerStore| {
            build_paakirja(store, &old, day("2026-02-01"), day("2026-02-28")).unwrap()
        };
        let r = feb(&store);
        let row = |r: &PaakirjaReport, code| ledger_account(r, code).unwrap().join(" ");
        assert_eq!(row(&r, "1910"), "970.00 0.00 100.00 870.00");
        // As in the account view: an expense account has the sum from the start of the year.
        assert_eq!(row(&r, "7800"), "30.00 100.00 0.00 130.00");
        // No entries in the period, only a balance before it.
        assert_eq!(row(&r, "2250"), "1000.00 0.00 0.00 1000.00");
        // Neither entries nor a balance.
        assert_eq!(ledger_account(&r, "1763"), None);
        let bank = r
            .accounts
            .iter()
            .find(|a| a.account_code == "1910")
            .unwrap();
        assert_eq!(bank.entries[0].running_balance, dec("870.00"));

        // The balance sheet has the same balances.
        let tase = build_tase(&store, &old, day("2026-02-28")).unwrap();
        assert_eq!(tase.total_assets, bank.closing_balance);

        let period = (day("2026-02-01"), day("2026-02-28"));
        let text =
            generate_report_text(&store, &old, ReportKind::Paakirja, period.0, period.1).unwrap();
        let opening = text.lines().find(|l| l.contains("Alkusaldo")).unwrap();
        assert!(opening.ends_with(" 970,00"), "{text}");
        assert!(text.contains("870,00"), "{text}");
        let json =
            generate_report_json(&store, &old, ReportKind::Paakirja, period.0, period.1).unwrap();
        assert!(json.contains("\"opening_balance\": \"970.00\""), "{json}");
        let typst = typst_engine::build_paakirja_typst_source(&r);
        assert!(typst.contains("[Alkusaldo], [], [], [970,00]"), "{typst}");
        assert!(render_paakirja_pdf(&r).unwrap().starts_with(b"%PDF-"));

        // The full year has every entry and no opening rows.
        let year = build_paakirja(&store, &old, None, None).unwrap();
        assert_eq!(row(&year, "1910"), "0.00 1005.00 142.00 863.00");
        assert!(!render_paakirja_text(&year).contains("Alkusaldo"));
        assert!(!typst_engine::build_paakirja_typst_source(&year).contains("Alkusaldo"));

        // The next year starts from its opening voucher, and the earlier year is not added to it.
        let new = store
            .create_fiscal_year(
                "2027",
                day("2027-01-01").unwrap(),
                day("2027-12-31").unwrap(),
            )
            .unwrap()
            .id;
        post(&mut store, &new, "2027-01-01", "1910", "2250", "863.00");
        post(&mut store, &new, "2027-02-10", "7800", "1910", "3.00");
        let feb = build_paakirja(&store, &new, day("2027-02-01"), day("2027-02-28")).unwrap();
        assert_eq!(row(&feb, "1910"), "863.00 0.00 3.00 860.00");
        assert_eq!(row(&feb, "2250"), "863.00 0.00 0.00 863.00");
        assert_eq!(row(&feb, "7800"), "0.00 3.00 0.00 3.00");
        let year = build_paakirja(&store, &new, None, None).unwrap();
        assert_eq!(row(&year, "1910"), "0.00 863.00 3.00 860.00");
        // The opening voucher is an entry of a period that starts on its day.
        let jan = build_paakirja(&store, &new, day("2027-01-01"), day("2027-01-31")).unwrap();
        assert_eq!(row(&jan, "1910"), "0.00 863.00 0.00 863.00");
    }

    #[test]
    fn exports_single_voucher_pdf_csv_and_audit_package_zip() {
        let (mut store, fy_id) = seeded_ledger();
        let vouchers = store.list_vouchers(&fy_id, None, None).unwrap();
        let first = &vouchers[0];

        let fake_pdf = b"%PDF-1.4\n% test receipt\n%%EOF\n";
        store
            .store_and_attach_receipt(
                &first.id,
                "kuitti-osake.pdf",
                kirja_core::ReceiptMimeType::Pdf,
                fake_pdf,
            )
            .unwrap();

        // 1. Single voucher PDF (both normal and 0-line memo voucher)
        let v_pdf = generate_voucher_pdf(&store, &first.id).unwrap();
        assert!(v_pdf.starts_with(b"%PDF-"));
        assert!(v_pdf.len() > 2000);

        let memo_voucher = vouchers
            .iter()
            .find(|v| v.lines.is_empty())
            .expect("seeded ledger should contain 0-line memo voucher");
        let memo_pdf = generate_voucher_pdf(&store, &memo_voucher.id).unwrap();
        assert!(memo_pdf.starts_with(b"%PDF-"));
        assert!(memo_pdf.len() > 2000);

        // 2. Vouchers CSV (UTF-8 BOM + semicolon delimited) includes 0-line vouchers too
        let csv = generate_vouchers_csv(&store, &fy_id, None, None).unwrap();
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.contains("Tosite;Päivämäärä;Tositelaji;Selite;"));
        assert!(csv.contains("1255,00"));
        assert!(csv.contains("ALV255"));
        assert!(csv.contains(&memo_voucher.id));
        assert!(csv.contains("Tyhjä muistiotosite"));

        // 3. Complete audit package ZIP
        let (zip_bytes, summary) = generate_audit_package_zip(&store, &fy_id).unwrap();
        assert!(zip_bytes.starts_with(b"PK\x03\x04"));
        assert_eq!(summary.report_count, 5);
        assert_eq!(summary.voucher_count, vouchers.len());
        assert_eq!(summary.receipt_count, 1);
        assert!(summary.integrity_ok);
        assert_eq!(summary.byte_size, zip_bytes.len());

        // Verify central directory contains expected files
        let zip_str = String::from_utf8_lossy(&zip_bytes);
        for expected in [
            "README.txt",
            "tarkistusraportti.json",
            "raportit/01-paivakirja.pdf",
            "raportit/05-alv-laskelma.pdf",
            "data/paivakirja.csv",
            "data/04-tase.json",
            "kuitit/SHA256SUMS.txt",
            "kuitti-osake.pdf",
        ] {
            assert!(
                zip_str.contains(expected),
                "audit ZIP missing expected entry '{expected}'"
            );
        }
    }

    #[test]
    fn escapes_typst_comments_and_neutralizes_csv_formulas() {
        let (mut store, fy_id) = seeded_ledger();

        let v = store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MY".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 3, 20).unwrap(),
                description:
                    "=HYPERLINK(\"https://example.com\") // comment /* block */ #read(\"/etc/passwd\") \\"
                        .into(),
                reference: Some("+CMD|' /C calc'!A0".into()),
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("50.00"))
                        .with_description("-1+1\n// second line /* unclosed"),
                    VoucherLineDraft::credit("3000", dec("50.00")),
                ],
            })
            .unwrap();

        // All Typst PDFs (including single-voucher PDF) must compile cleanly without comment/code injection
        let journal_pdf =
            generate_report_pdf(&store, &fy_id, ReportKind::Paivakirja, None, None).unwrap();
        assert!(journal_pdf.starts_with(b"%PDF-"));
        let voucher_pdf = generate_voucher_pdf(&store, &v.id).unwrap();
        assert!(voucher_pdf.starts_with(b"%PDF-"));

        // CSV export must neutralize spreadsheet formula triggers in text fields while preserving numeric amounts
        let csv = generate_vouchers_csv(&store, &fy_id, None, None).unwrap();
        assert!(csv.contains("'=HYPERLINK"));
        assert!(csv.contains("'+CMD|"));
        assert!(csv.contains("'-1+1"));
        assert!(csv.contains(";50,00;"));
    }

    #[test]
    fn generates_offline_typst_invoice_pdf_with_barcode_and_finalizes_to_ledger() {
        use kirja_core::{
            InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLanguage, InvoiceLineInput,
            OrganizationBillingUpdate, ReferenceFormat,
        };

        let (mut store, fy_id) = seeded_ledger();
        store
            .update_organization(&OrganizationBillingUpdate {
                street_address: Some("Esimerkkikatu 12 A".into()),
                postal_code: Some("00100".into()),
                city: Some("Helsinki".into()),
                iban: Some("FI21 1234 5600 0007 85".into()),
                bic: Some("NDEAFIHH".into()),
                email: Some("laskutus@koodipaja.fi".into()),
                phone: Some("+358 40 123 4567".into()),
                einvoice_address: Some("003723456789".into()),
                einvoice_operator: Some("003721291126".into()),
                ..Default::default()
            })
            .unwrap();

        for (name, business_id) in [
            ("Asiakas & Kumppanit Oy", Some("1234567-1")),
            ("Nordic Client AB", None),
        ] {
            store
                .create_contact(&ContactInput {
                    city: business_id.is_none().then(|| "Stockholm".into()),
                    country: business_id.is_none().then(|| "SE".into()),
                    ..finvoice_contact(name, business_id)
                })
                .unwrap();
        }

        // 1. Standard Finnish v4 invoice with hostile Typst chars in description
        let inv_fi = store
            .create_invoice(&InvoiceInput {
                fiscal_year_id: fy_id.clone(),
                invoice_number: None,
                kind: InvoiceKind::Invoice,
                language: InvoiceLanguage::Fi,
                credits_invoice_id: None,
                contact_id: None,
                buyer_name: "Asiakas & Kumppanit Oy".into(),
                buyer_business_id: Some("1234567-1".into()),
                buyer_vat_id: None,
                buyer_address: Some("Keskuskatu 5".into()),
                buyer_postal_code: Some("33100".into()),
                buyer_city: Some("Tampere".into()),
                buyer_country: Some("Suomi".into()),
                buyer_email: None,
                issue_date: NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
                due_date: NaiveDate::from_ymd_opt(2026, 5, 15).unwrap(),
                delivery_date: Some(NaiveDate::from_ymd_opt(2026, 4, 30).unwrap()),
                payment_terms_days: 14,
                late_interest_pct: Some("11.5".into()),
                our_reference: Some("Matti".into()),
                your_reference: Some("PO-42 // #test".into()),
                reference_format: ReferenceFormat::Finnish,
                reference_number: None,
                receivable_account_code: "1701".into(),
                notes: Some("Kiitos tilauksesta! /* ei koodia */".into()),
                lines: vec![
                    InvoiceLineInput {
                        description: "Ohjelmistokehitys (huhtikuu)".into(),
                        quantity: dec("12.5"),
                        unit: "h".into(),
                        unit_price_net: dec("95.00"),
                        vat_code: Some("ALV255".into()),
                        vat_rate: dec("25.5"),
                        account_code: "3000".into(),
                    },
                    InvoiceLineInput {
                        description: "Koulutusmateriaali".into(),
                        quantity: dec("1"),
                        unit: "kpl".into(),
                        unit_price_net: dec("100.00"),
                        vat_code: Some("ALV14".into()),
                        vat_rate: dec("14"),
                        account_code: "3000".into(),
                    },
                ],
            })
            .unwrap();

        let (finalized, pdf_v4) =
            finalize_invoice_with_pdf(&mut store, &inv_fi.id, InvoiceBookingMode::CommitVoucher)
                .unwrap();
        assert!(pdf_v4.starts_with(b"%PDF-"));
        assert!(pdf_v4.len() > 3000);
        assert!(finalized.voucher.is_some());
        assert!(finalized.receipt.is_some());

        // 2. RF v5 invoice PDF (English)
        let inv_rf = store
            .create_invoice(&InvoiceInput {
                fiscal_year_id: fy_id.clone(),
                invoice_number: None,
                kind: InvoiceKind::Invoice,
                language: InvoiceLanguage::En,
                credits_invoice_id: None,
                contact_id: None,
                buyer_name: "Nordic Client AB".into(),
                buyer_business_id: None,
                buyer_vat_id: None,
                buyer_address: None,
                buyer_postal_code: None,
                buyer_city: Some("Stockholm".into()),
                buyer_country: Some("Ruotsi".into()),
                buyer_email: None,
                issue_date: NaiveDate::from_ymd_opt(2026, 5, 2).unwrap(),
                due_date: NaiveDate::from_ymd_opt(2026, 5, 16).unwrap(),
                delivery_date: None,
                payment_terms_days: 14,
                late_interest_pct: None,
                our_reference: None,
                your_reference: None,
                reference_format: ReferenceFormat::Rf,
                reference_number: None,
                receivable_account_code: "1701".into(),
                notes: None,
                lines: vec![InvoiceLineInput {
                    description: "EU-palvelumyynti".into(),
                    quantity: dec("1"),
                    unit: "kpl".into(),
                    unit_price_net: dec("500.00"),
                    vat_code: Some("ALV0".into()),
                    vat_rate: dec("0"),
                    account_code: "3000".into(),
                }],
            })
            .unwrap();
        assert!(inv_rf.reference_number.starts_with("RF"));
        assert!(inv_rf.virtual_barcode.as_deref().unwrap().starts_with('5'));
        let pdf_v5 = generate_invoice_pdf(&store, &inv_rf.id).unwrap();
        assert!(pdf_v5.starts_with(b"%PDF-"));
        assert!(pdf_v5.len() > 3000);

        let org = store.organization().unwrap();
        let src_fi = build_invoice_typst_source(&org, &inv_fi).unwrap();
        assert!(src_fi.contains("TILISIIRTO"));
        assert!(src_fi.contains("Nordea"));
        assert!(src_fi.contains("EPC SEPA QR"));

        let src_en = build_invoice_typst_source(&org, &inv_rf).unwrap();
        assert!(src_en.contains("CREDIT TRANSFER"));
        assert!(src_en.contains("Recipient's"));
        assert!(src_en.contains("Ref. No"));
        assert!(src_en.contains("General terms for payment transmission"));

        // 2b. Swedish invoice PDF (FAKTURA / GIRERING)
        let inv_sv = store
            .create_invoice(&InvoiceInput {
                fiscal_year_id: fy_id,
                invoice_number: None,
                kind: InvoiceKind::Invoice,
                language: InvoiceLanguage::Sv,
                credits_invoice_id: None,
                contact_id: None,
                buyer_name: "Kemiö Ab".into(),
                buyer_business_id: None,
                buyer_vat_id: None,
                buyer_address: Some("Pedersåvägen 144".into()),
                buyer_postal_code: Some("25700".into()),
                buyer_city: Some("Kimito".into()),
                buyer_country: Some("Finland".into()),
                buyer_email: None,
                issue_date: NaiveDate::from_ymd_opt(2026, 8, 27).unwrap(),
                due_date: NaiveDate::from_ymd_opt(2026, 9, 10).unwrap(),
                delivery_date: Some(NaiveDate::from_ymd_opt(2026, 7, 31).unwrap()),
                payment_terms_days: 14,
                late_interest_pct: None,
                our_reference: None,
                your_reference: None,
                reference_format: ReferenceFormat::Finnish,
                reference_number: None,
                receivable_account_code: "1701".into(),
                notes: None,
                lines: vec![InvoiceLineInput {
                    description: "Inredningsplanering".into(),
                    quantity: dec("1"),
                    unit: "st".into(),
                    unit_price_net: dec("315.79"),
                    vat_code: Some("ALV255".into()),
                    vat_rate: dec("25.5"),
                    account_code: "3000".into(),
                }],
            })
            .unwrap();
        let src_sv = build_invoice_typst_source(&org, &inv_sv).unwrap();
        assert!(src_sv.contains("FAKTURA"));
        assert!(src_sv.contains("GIRERING"));
        assert!(src_sv.contains("Förfallodag"));
        assert!(src_sv.contains("[*Leveransdatum:*], [31.07.2026]"));
        // Left out when it is not known.
        assert!(!src_en.contains("Delivery date"));
        let src_fi = build_invoice_typst_source(&org, &finalized.invoice).unwrap();
        assert!(src_fi.contains("[*Toimituspäivä:*], [30.04.2026]"));
        // The rate, or the Interest Act when there is none.
        assert!(src_fi.contains("[*Viivästyskorko:*], [11,5 %]"));
        assert!(src_en.contains("[*Late payment interest:*], [under the Finnish Interest Act]"));
        assert!(src_sv.contains("[*Dröjsmålsränta:*], [enligt räntelagen]"));
        let late_interest_row = |status, rate: Option<&str>| {
            let mut inv = inv_fi.clone();
            inv.status = status;
            inv.late_interest_pct = rate.map(Into::into);
            let src = build_invoice_typst_source(&org, &inv).unwrap();
            src.lines()
                .find(|l| l.contains("Viivästyskorko"))
                .map(|l| l.trim().to_string())
        };
        let statutory = Some("[*Viivästyskorko:*], [korkolain mukainen],".to_string());
        assert_eq!(
            late_interest_row(kirja_core::InvoiceStatus::Draft, None),
            statutory
        );
        assert_eq!(
            late_interest_row(kirja_core::InvoiceStatus::Issued, Some("statutory")),
            statutory
        );
        assert_eq!(
            late_interest_row(kirja_core::InvoiceStatus::Issued, Some("0")).unwrap(),
            "[*Viivästyskorko:*], [0 %],"
        );
        // The PDF made when finalizing says the same as one exported later.
        for id in [&inv_rf.id, &inv_sv.id] {
            let preview = store.prepare_invoice_for_pdf(id).unwrap();
            let src = build_invoice_typst_source(&org, &preview).unwrap();
            let (done, _) =
                finalize_invoice_with_pdf(&mut store, id, InvoiceBookingMode::CommitVoucher)
                    .unwrap();
            assert!(src.contains("Interest Act") || src.contains("räntelagen"));
            assert_eq!(
                src,
                build_invoice_typst_source(&org, &done.invoice).unwrap()
            );
        }
        // An invoice finalized by an earlier version without a rate still says nothing.
        assert_eq!(
            late_interest_row(kirja_core::InvoiceStatus::Issued, None),
            None
        );
        let pdf_sv = generate_invoice_pdf(&store, &inv_sv.id).unwrap();
        assert!(pdf_sv.starts_with(b"%PDF-"));
        assert!(pdf_sv.len() > 3000);

        // 3. Finvoice 3.0 XML export for both standard domestic invoice & RF invoice
        let xml_fi = generate_invoice_finvoice_xml(&store, &inv_fi.id).unwrap();
        assert!(xml_fi.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(xml_fi.contains("<Finvoice Version=\"3.0\""));
        assert!(xml_fi
            .contains("<InvoiceTypeCode CodeListAgencyIdentifier=\"SPY\">INV01</InvoiceTypeCode>"));
        assert!(xml_fi.contains("IdentificationSchemeName=\"SPY\""));
        assert!(xml_fi.contains(
            "<EpiAccountID IdentificationSchemeName=\"IBAN\">FI2112345600000785</EpiAccountID>"
        ));
        assert!(xml_fi.contains("<ToIdentifier>FI5542345670000081</ToIdentifier>"));
        assert!(xml_fi.contains("</Finvoice>"));
        // The schema wants it between the buyer and the invoice details.
        assert!(xml_fi.contains(
            "  </BuyerPartyDetails>\n  <DeliveryDetails>\n    <DeliveryDate Format=\"CCYYMMDD\">20260430</DeliveryDate>\n  </DeliveryDetails>\n  <InvoiceDetails>"
        ));

        let xml_rf = generate_invoice_finvoice_xml(&store, &inv_rf.id).unwrap();
        assert!(xml_rf.contains("IdentificationSchemeName=\"ISO\""));
        assert!(xml_rf
            .contains("<InvoiceFreeText>Nordic Client AB, Stockholm, Sweden</InvoiceFreeText>"));
        assert!(!xml_rf.contains("DeliveryDetails"));
        assert!(xml_rf.contains("500,00"));

        // 4. Credit note PDF & Finvoice 3.0 XML (INV02 with negative amounts)
        let cn = store
            .create_credit_note_draft(
                &inv_fi.id,
                NaiveDate::from_ymd_opt(2026, 5, 5).unwrap(),
                None,
            )
            .unwrap();
        let pdf_cn = generate_invoice_pdf(&store, &cn.id).unwrap();
        assert!(pdf_cn.starts_with(b"%PDF-"));
        let xml_cn = generate_invoice_finvoice_xml(&store, &cn.id).unwrap();
        assert!(xml_cn
            .contains("<InvoiceTypeCode CodeListAgencyIdentifier=\"SPY\">INV02</InvoiceTypeCode>"));
        assert!(xml_cn.contains("<InvoiceTypeText>HYVITYSLASKU</InvoiceTypeText>"));
        assert!(xml_cn.contains(">20260430</DeliveryDate>"));
        assert!(xml_cn.contains(&format!(
            "<OriginalInvoiceNumber>{}</OriginalInvoiceNumber>\n    <OriginalInvoiceDate Format=\"CCYYMMDD\">20260501<",
            inv_fi.invoice_number
        )));
        assert!(
            xml_cn.contains("<InvoiceTotalVatIncludedAmount AmountCurrencyIdentifier=\"EUR\">-")
        );

        assert!(store.verify_integrity().unwrap().ok);
    }

    /// Credit notes must reduce both VAT base and VAT, including on immutable vouchers committed by
    /// kirja <= 0.4.5 with a positive `vat_amount` on the reversed side.
    #[test]
    fn alv_laskelma_credit_notes_reduce_vat_regardless_of_stored_sign() {
        for stored_sign in [dec("1"), dec("-1")] {
            let (mut store, fy_id) = seeded_ledger();
            for (bank, base, account, vat_account, code) in [
                (Side::Credit, Side::Debit, "3000", "2939", "ALV255"),
                (Side::Debit, Side::Credit, "7750", "1763", "OSTO255"),
            ] {
                let line = |account: &str, side: Side, amount: &str| match side {
                    Side::Debit => VoucherLineDraft::debit(account, dec(amount)),
                    Side::Credit => VoucherLineDraft::credit(account, dec(amount)),
                };
                store
                    .commit_voucher(VoucherDraft {
                        fiscal_year_id: fy_id.clone(),
                        series_code: "MU".into(),
                        entry_date: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                        description: "Hyvitys".into(),
                        reference: None,
                        corrects_voucher_id: None,
                        lines: vec![
                            line("1910", bank, "12.55"),
                            line(account, base, "10.00").with_vat(
                                code,
                                dec("25.5"),
                                dec("2.55") * stored_sign,
                            ),
                            line(vat_account, base, "2.55"),
                        ],
                    })
                    .unwrap();
            }
            let alv = build_alv_laskelma(&store, &fy_id, None, None).unwrap();
            assert_eq!(alv.total_sales_vat, dec("252.45"));
            assert_eq!(alv.total_deductible_vat, dec("48.45"));
            assert_eq!(alv.net_vat_payable, dec("204.00"));
            let sales = alv.rows.iter().find(|r| r.vat_code == "ALV255").unwrap();
            assert_eq!(sales.tax_base, dec("990.00"));
        }
    }

    #[test]
    fn alv_laskelma_has_the_fields_of_omavero() {
        let (mut store, fy_id) = seeded_ledger();
        let book = |store: &mut LedgerStore, lines: &[(&str, Side, &str, Option<&str>)]| {
            let draft = VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
                description: "Testi".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: lines
                    .iter()
                    .map(|&(account, side, amount, code)| VoucherLineDraft {
                        side,
                        vat_code: code.map(Into::into),
                        ..VoucherLineDraft::debit(account, dec(amount))
                    })
                    .collect(),
            };
            assert_eq!(store.vat_warnings(&draft, None).unwrap(), []);
            store.commit_voucher(draft).unwrap();
        };
        use Side::{Credit, Debit};
        for (account, amount, vat, code) in [
            ("4110", "100", "25.50", "EU-PALV255"),
            ("4120", "200", "51.00", "EU-TAV255"),
            ("4130", "400", "102.00", "ULKO-PALV255"),
        ] {
            book(
                &mut store,
                &[
                    (account, Debit, amount, Some(code)),
                    ("1910", Credit, amount, None),
                    ("1763", Debit, vat, None),
                    ("2939", Credit, vat, None),
                ],
            );
        }
        // An EU goods purchase is returned in part.
        book(
            &mut store,
            &[
                ("4120", Credit, "20", Some("EU-TAV255")),
                ("1910", Debit, "20", None),
                ("1763", Credit, "5.10", None),
                ("2939", Debit, "5.10", None),
            ],
        );
        for (account, amount, code) in [
            ("3300", "1000", "EU-PALV0"),
            ("3310", "2000", "EU-TAV0"),
            ("3900", "7", "VEROTON"),
        ] {
            book(
                &mut store,
                &[
                    ("1910", Debit, amount, None),
                    (account, Credit, amount, Some(code)),
                ],
            );
        }
        let fields = |store: &LedgerStore| {
            let alv = build_alv_laskelma(store, &fy_id, None, None).unwrap();
            let rows: Vec<_> = alv
                .vat_return
                .iter()
                .map(|r| (r.label.clone(), r.amount.normalize().to_string()))
                .collect();
            (alv, rows)
        };
        let expect = |rows: Vec<(String, String)>, expected: &[(&str, &str)]| {
            let rows: Vec<_> = rows.iter().map(|(l, a)| (l.as_str(), a.as_str())).collect();
            assert_eq!(rows, expected);
        };
        let (alv, rows) = fields(&store);
        // The seeded sale has 255.00 and the purchase 51.00 of VAT.
        expect(
            rows,
            &[
                ("Vero kotimaan myynnistä 25,5 %", "357"),
                ("Vero tavaraostoista muista EU-maista", "45.9"),
                ("Vero palveluostoista muista EU-maista", "25.5"),
                ("Verokauden vähennettävä vero", "224.4"),
                (
                    "Maksettava vero (+) / Palautukseen oikeuttava vero (-)",
                    "204",
                ),
                ("Tavaroiden myynnit muihin EU-maihin", "2000"),
                ("Palvelujen myynnit muihin EU-maihin", "1000"),
                ("Tavaraostot muista EU-maista", "180"),
                ("Palveluostot muista EU-maista", "100"),
            ],
        );
        assert_eq!(alv.notes, Vec::<String>::new());
        assert_eq!(alv.total_sales_vat, dec("357"));
        assert_eq!(alv.total_reverse_charge_vat, dec("71.40"));
        assert!(store.verify_integrity().unwrap().warnings.is_empty());

        // The rest of the return: other rates, imports, construction services and scrap metal.
        let mut purchase = |account, amount, vat, code| {
            let mut lines = vec![
                (account, Debit, amount, Some(code)),
                ("1910", Credit, amount, None),
            ];
            if vat != "0" {
                lines.extend([("1763", Debit, vat, None), ("2939", Credit, vat, None)]);
            }
            book(&mut store, &lines);
        };
        purchase("4110", "100", "13.50", "EU-PALV135");
        purchase("4110", "100", "10", "EU-PALV10");
        purchase("4120", "100", "13.50", "EU-TAV135");
        purchase("4120", "100", "10", "EU-TAV10");
        purchase("4120", "30", "0", "EU-TAVOSTO0");
        purchase("4130", "100", "13.50", "ULKO-PALV135");
        purchase("4130", "100", "10", "ULKO-PALV10");
        purchase("4170", "100", "25.50", "RAK255");
        purchase("4180", "200", "51", "ROMU255");
        // The goods cost 1000, but the customs decision gives 1150 as the base of the tax.
        purchase("4140", "1000", "0", "VEROTON");
        for (base, vat, code) in [
            ("1150", "293.25", "TUONTI255"),
            ("100", "13.50", "TUONTI135"),
            ("100", "10", "TUONTI10"),
            ("40", "0", "TUONTI0"),
        ] {
            let mut lines = vec![
                ("4150", Debit, base, Some(code)),
                ("4160", Credit, base, None),
            ];
            if vat != "0" {
                lines.extend([("1763", Debit, vat, None), ("2939", Credit, vat, None)]);
            }
            book(&mut store, &lines);
        }
        for (account, amount, code) in [("3320", "700", "RAK0"), ("3330", "60", "ROMU0")] {
            book(
                &mut store,
                &[
                    ("1910", Debit, amount, None),
                    (account, Credit, amount, Some(code)),
                ],
            );
        }
        let (alv, rows) = fields(&store);
        expect(
            rows,
            &[
                ("Vero kotimaan myynnistä 25,5 %", "357"),
                ("Vero kotimaan myynnistä 13,5 %", "13.5"),
                ("Vero kotimaan myynnistä 10 %", "10"),
                ("Vero tavaraostoista muista EU-maista", "69.4"),
                ("Vero palveluostoista muista EU-maista", "49"),
                (
                    "Vero tavaroiden maahantuonneista EU:n ulkopuolelta",
                    "316.75",
                ),
                ("Vero rakentamispalvelun ja metalliromun ostoista", "76.5"),
                ("Verokauden vähennettävä vero", "688.15"),
                (
                    "Maksettava vero (+) / Palautukseen oikeuttava vero (-)",
                    "204",
                ),
                ("Tavaroiden myynnit muihin EU-maihin", "2000"),
                ("Palvelujen myynnit muihin EU-maihin", "1000"),
                ("Tavaraostot muista EU-maista", "410"),
                ("Palveluostot muista EU-maista", "300"),
                ("Tavaroiden maahantuonnit EU:n ulkopuolelta", "1390"),
                ("Rakentamispalvelun ja metalliromun myynnit", "760"),
                ("Rakentamispalvelun ja metalliromun ostot", "300"),
            ],
        );
        assert_eq!(alv.notes, Vec::<String>::new());
        // The base of an import is not a cost: the income statement has only the purchase price.
        let result = build_tuloslaskelma(&store, &fy_id, None, None).unwrap();
        let amount = |code: &str| {
            result
                .operating_sections
                .iter()
                .flat_map(|s| &s.lines)
                .find(|l| l.account_code == code)
                .unwrap()
                .amount
        };
        assert_eq!(amount("4140"), dec("-1000"));
        assert_eq!(amount("4150") + amount("4160"), dec("0"));
        assert!(store.verify_integrity().unwrap().warnings.is_empty());

        // Only a tax-exempt import: the tax field stays empty, as vero.fi asks.
        let july = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        let mut exempt = VoucherDraft {
            fiscal_year_id: fy_id.clone(),
            series_code: "MU".into(),
            entry_date: july,
            description: "Veroton tuonti".into(),
            reference: None,
            corrects_voucher_id: None,
            lines: vec![
                VoucherLineDraft::debit("4150", dec("40")),
                VoucherLineDraft::credit("4160", dec("40")),
            ],
        };
        exempt.lines[0].vat_code = Some("TUONTI0".into());
        store.commit_voucher(exempt).unwrap();
        let alone = build_alv_laskelma(&store, &fy_id, Some(july), None).unwrap();
        assert!(alone
            .vat_return
            .iter()
            .any(|r| r.field == VatReturnField::Imports));
        assert!(alone
            .vat_return
            .iter()
            .all(|r| r.field != VatReturnField::ImportsVat));

        // Older vouchers: one code for all EU purchases, and `ALV0` for all zero-rated sales.
        book(
            &mut store,
            &[
                ("4000", Debit, "10", Some("EU-OSTO255")),
                ("1910", Credit, "10", None),
                ("1763", Debit, "2.55", None),
                ("2939", Credit, "2.55", None),
            ],
        );
        book(
            &mut store,
            &[
                ("1910", Debit, "800", None),
                ("3300", Credit, "300", Some("ALV0")),
                ("3100", Credit, "500", Some("ALV0")),
            ],
        );
        let (alv, rows) = fields(&store);
        let by_field = |field| {
            let row = alv.vat_return.iter().find(|r| r.field == field).unwrap();
            row.amount
        };
        for (field, amount) in [
            (VatReturnField::UnspecifiedEuPurchasesVat, "2.55"),
            (VatReturnField::UnspecifiedEuPurchases, "10"),
            (VatReturnField::ZeroRatedSales, "500"),
            (VatReturnField::EuServiceSales, "1300"),
            (VatReturnField::EuServicePurchases, "300"),
            (VatReturnField::NetVat, "204"),
        ] {
            assert_eq!(by_field(field), dec(amount), "{field:?}");
        }
        assert_eq!(rows.len(), 19);
        assert_eq!(alv.notes.len(), 2);
        assert!(alv.notes[0].starts_with("Koodi EU-OSTO255 ei erottele"));
        assert!(alv.notes[1].contains("ALV0"));

        let text = render_alv_text(&alv);
        for expected in rows.iter().map(|(label, _)| label).chain(&alv.notes) {
            assert!(text.contains(expected.as_str()), "{expected}: {text}");
        }
        assert!(render_alv_pdf(&alv).unwrap().starts_with(b"%PDF-"));
    }

    /// An association or a business with exempt sales owes the tax of an EU service, but can't
    /// deduct it.
    #[test]
    fn reverse_charge_tax_is_deducted_only_as_far_as_it_is_posted() {
        use Side::{Credit, Debit};
        let (mut store, fy_id) = seeded_ledger();
        let book = |store: &mut LedgerStore, day: &str, corrects: Option<&str>, lines: &[_]| {
            let mut draft = VoucherDraft {
                fiscal_year_id: fy_id.clone(),
                series_code: "MU".into(),
                entry_date: day.parse().unwrap(),
                description: "Koulutus".into(),
                reference: None,
                corrects_voucher_id: corrects.map(Into::into),
                lines: Vec::new(),
            };
            for &(account, side, amount) in lines {
                draft.lines.push(VoucherLineDraft {
                    side,
                    vat_code: (account == "4110" && amount == "100").then(|| "EU-PALV255".into()),
                    ..VoucherLineDraft::debit(account, dec(amount))
                });
            }
            store.commit_voucher(draft).unwrap().id
        };
        let report = |store: &LedgerStore, month: u32| {
            let day = |m| NaiveDate::from_ymd_opt(2026, m, 1).unwrap();
            let end = day(month + 1).pred_opt().unwrap();
            let alv = build_alv_laskelma(store, &fy_id, Some(day(month)), Some(end)).unwrap();
            let sums = [
                alv.total_reverse_charge_vat,
                alv.total_deductible_vat,
                alv.net_vat_payable,
            ];
            (sums, alv.notes)
        };
        let not_deducted = book(
            &mut store,
            "2026-05-10",
            None,
            &[
                ("4110", Debit, "100"),
                ("4110", Debit, "25.50"),
                ("1910", Credit, "100"),
                ("2939", Credit, "25.50"),
            ],
        );
        let (sums, notes) = report(&store, 5);
        assert_eq!(sums, [dec("25.50"), dec("0"), dec("25.50")]);
        assert!(notes[0].starts_with("Käännetyn verovelvollisuuden verosta 25,50 € ei ole"));
        let alv = build_alv_laskelma(&store, &fy_id, None, None).unwrap();
        assert_eq!(alv.net_vat_payable, dec("229.50"));
        let field = |field| alv.vat_return.iter().find(|r| r.field == field).unwrap();
        assert_eq!(field(VatReturnField::DeductibleVat).amount, dec("51"));
        assert_eq!(field(VatReturnField::EuServicePurchases).amount, dec("100"));

        // Only the VAT code: the whole tax is deducted, as before.
        let only_code = book(
            &mut store,
            "2026-06-10",
            None,
            &[("4110", Debit, "100"), ("1910", Credit, "100")],
        );
        assert_eq!(report(&store, 6).0, [dec("25.50"), dec("25.50"), dec("0")]);

        // Later corrections don't change the report or the saved amount of a locked period.
        let day = |s: &str| s.parse::<NaiveDate>().unwrap();
        for (start, end, payable) in [
            ("2026-05-01", "2026-05-31", "25.50"),
            ("2026-06-01", "2026-06-30", "0"),
        ] {
            let lock = lock_vat_period(&store, &fy_id, day(start), day(end), None).unwrap();
            assert_eq!(lock.net_vat_payable, Some(dec(payable)));
        }
        let before = [report(&store, 5), report(&store, 6)];
        assert_eq!(before[0].1.len(), 1);
        book(
            &mut store,
            "2026-07-10",
            Some(&not_deducted),
            &[("1763", Debit, "10"), ("4110", Credit, "10")],
        );
        book(
            &mut store,
            "2026-08-10",
            Some(&only_code),
            &[("4110", Debit, "25.50"), ("2939", Credit, "25.50")],
        );
        assert_eq!([report(&store, 5), report(&store, 6)], before);
        assert_eq!(report(&store, 7).0, [dec("0"), dec("10"), dec("-10")]);
        assert_eq!(report(&store, 8).0, [dec("0"), dec("-25.50"), dec("25.50")]);
        // Two more corrections, the one with the later date first. They count in the order they were
        // booked, so the second one doesn't change the report of the first.
        let correct = |store: &mut LedgerStore, day: &str, vat_side: Side| {
            let cost_side = vat_side.opposite();
            let lines = [("1763", vat_side, "15.50"), ("4110", cost_side, "15.50")];
            book(store, day, Some(&not_deducted), &lines);
        };
        correct(&mut store, "2026-10-10", Debit);
        assert_eq!(report(&store, 10).0[1], dec("15.50"));
        correct(&mut store, "2026-09-10", Credit);
        assert_eq!(report(&store, 10).0[1], dec("15.50"));
        assert_eq!(report(&store, 9).0[1], dec("-15.50"));
        assert!(store.verify_integrity().unwrap().warnings.is_empty());
        assert_eq!(store.list_vat_periods(&fy_id).unwrap().len(), 2);
    }

    #[test]
    fn a_locked_period_tells_if_the_report_no_longer_gives_the_saved_amount() {
        let (store, fy_id) = seeded_ledger();
        let (start, end) = (
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
        );
        // As if an earlier version had calculated it in another way.
        store
            .lock_vat_period_with::<kirja_storage::StorageError>(&fy_id, start, end, |_| {
                Ok(Some(dec("1.00")))
            })
            .unwrap();
        let notes = |end| {
            build_alv_laskelma(&store, &fy_id, Some(start), Some(end))
                .unwrap()
                .notes
        };
        let note = &notes(end)[0];
        assert!(note.contains("maksettava vero oli 1,00 €"), "{note}");
        // Only the report of the same period can be compared.
        assert!(notes(NaiveDate::from_ymd_opt(2026, 2, 28).unwrap()).is_empty());
        assert_eq!(
            store.list_vat_periods(&fy_id).unwrap()[0].net_vat_payable,
            Some(dec("1.00"))
        );
    }

    #[test]
    fn reverse_charge_and_buyer_country_on_pdf_and_finvoice() {
        use kirja_core::{
            InvoiceInput, InvoiceKind, InvoiceLanguage, InvoiceLineInput, ReferenceFormat,
        };
        let (mut store, fy_id) = seeded_ledger();
        store
            .update_organization(&kirja_core::OrganizationBillingUpdate {
                street_address: Some("Esimerkkikatu 12 A".into()),
                postal_code: Some("00100".into()),
                iban: Some("FI21 1234 5600 0007 85".into()),
                bic: Some("NDEAFIHH".into()),
                einvoice_address: Some("003723456789".into()),
                einvoice_operator: Some("003721291126".into()),
                ..Default::default()
            })
            .unwrap();
        let contact = store
            .create_contact(&ContactInput {
                country: Some("DE".into()),
                ..finvoice_contact("Kunde GmbH", Some("12345671"))
            })
            .unwrap();
        let org = store.organization().unwrap();
        let line = |account: &str, net: &str| InvoiceLineInput {
            description: "Työ".into(),
            quantity: dec("1"),
            unit: "kpl".into(),
            unit_price_net: dec(net),
            vat_code: Some("ALV0".into()),
            vat_rate: dec("0"),
            account_code: account.into(),
        };
        let mut input = InvoiceInput {
            fiscal_year_id: fy_id,
            invoice_number: None,
            kind: InvoiceKind::Invoice,
            language: InvoiceLanguage::Fi,
            credits_invoice_id: None,
            contact_id: None,
            buyer_name: "Kunde GmbH".into(),
            buyer_business_id: Some("12345671".into()),
            buyer_vat_id: Some("DE123456789".into()),
            buyer_address: Some("Hauptstr. 1".into()),
            buyer_postal_code: Some("10115".into()),
            buyer_city: Some("Berlin".into()),
            buyer_country: Some("Saksa".into()),
            buyer_email: None,
            issue_date: NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
            due_date: NaiveDate::from_ymd_opt(2026, 5, 15).unwrap(),
            delivery_date: None,
            payment_terms_days: 14,
            late_interest_pct: None,
            our_reference: None,
            your_reference: None,
            reference_format: ReferenceFormat::Finnish,
            reference_number: None,
            receivable_account_code: "1701".into(),
            notes: None,
            lines: vec![line("3300", "500.00")],
        };
        let inv = store.create_invoice(&input).unwrap();
        for (language, text, vat_id, country) in [
            (
                InvoiceLanguage::Fi,
                "Käännetty verovelvollisuus",
                "ALV-tunnus",
                "Saksa",
            ),
            (InvoiceLanguage::En, "Reverse charge", "VAT ID", "Germany"),
            (
                InvoiceLanguage::Sv,
                "Omvänd betalningsskyldighet",
                "Momsnummer",
                "Tyskland",
            ),
        ] {
            input.language = language;
            let inv = store.update_invoice(&inv.id, &input).unwrap();
            let src = build_invoice_typst_source(&org, &inv).unwrap();
            assert_eq!(src.matches(text).count(), 1, "{language:?}");
            assert!(src.contains(&format!("{vat_id}: DE123456789")));
            assert!(src.contains(country));
            // Neither the rate nor the amount of VAT is marked.
            assert!(src.contains("[–], [500"), "{language:?}");
            assert!(!src.contains("[0 %]") && !src.contains("[0%]"));
            assert!(generate_invoice_pdf(&store, &inv.id)
                .unwrap()
                .starts_with(b"%PDF-"));
            let xml = generate_invoice_finvoice_xml(&store, &inv.id).unwrap();
            assert!(xml.contains(&format!("<VatFreeText>{text}</VatFreeText>")));
            assert!(xml.contains(&format!("<InvoiceFreeText>{text}</InvoiceFreeText>")));
        }
        let xml = generate_invoice_finvoice_xml(&store, &inv.id).unwrap();
        assert!(xml.contains(
            "</BuyerOrganisationName>\n    <BuyerOrganisationTaxCode>DE123456789</BuyerOrganisationTaxCode>\n    <BuyerPostalAddressDetails>"
        ));
        assert!(xml
            .contains("<CountryCode>DE</CountryCode>\n      <CountryName>Tyskland</CountryName>"));
        assert!(xml.contains("<VatCode>AE</VatCode>"));
        assert!(xml.contains("<RowVatCode>AE</RowVatCode>"));
        // A German number of 8 digits is not the e-invoice address of a Finnish company.
        assert!(!xml.contains("003712345678"));

        // Other 0 % sales on the same invoice are separate, and the lines tell which is which.
        input.lines.push(line("3100", "70.00"));
        let mixed = store.update_invoice(&inv.id, &input).unwrap();
        let src = build_invoice_typst_source(&org, &mixed).unwrap();
        assert_eq!(src.matches("Omvänd betalningsskyldighet").count(), 2);
        assert!(src.contains("[0 %], [70"));
        assert!(generate_invoice_pdf(&store, &inv.id)
            .unwrap()
            .starts_with(b"%PDF-"));
        let xml = generate_invoice_finvoice_xml(&store, &inv.id).unwrap();
        assert_eq!(xml.matches("<VatSpecificationDetails>").count(), 2);
        assert!(xml.contains(">70,00</VatBaseAmount>"));
        assert!(xml.contains("<VatCode>Z</VatCode>"));

        // Every reason has its text, once for each kind, and the lines tell which is which.
        for (language, texts) in [
            (
                InvoiceLanguage::Fi,
                [
                    "Käännetty verovelvollisuus",
                    "ALV 0 % yhteisömyynti",
                    "Käännetty verovelvollisuus, AVL 8 c §",
                    "Käännetty verovelvollisuus, AVL 8 d §",
                ],
            ),
            (
                InvoiceLanguage::En,
                [
                    "Reverse charge",
                    "VAT 0 % Intra-Community supply",
                    "Reverse charge, Finnish VAT Act section 8 c",
                    "Reverse charge, Finnish VAT Act section 8 d",
                ],
            ),
            (
                InvoiceLanguage::Sv,
                [
                    "Omvänd betalningsskyldighet",
                    "Moms 0 % gemenskapsintern försäljning",
                    "Omvänd betalningsskyldighet, MomsL 8 c §",
                    "Omvänd betalningsskyldighet, MomsL 8 d §",
                ],
            ),
        ] {
            let mut input = input.clone();
            input.language = language;
            input.lines = ["EU-PALV0", "EU-TAV0", "RAK0", "ROMU0", "ALV0"]
                .map(|code| InvoiceLineInput {
                    vat_code: Some(code.into()),
                    ..line("3100", "10.00")
                })
                .into();
            let all = store.update_invoice(&inv.id, &input).unwrap();
            let src = build_invoice_typst_source(&org, &all).unwrap();
            let xml = generate_invoice_finvoice_xml(&store, &inv.id).unwrap();
            for text in texts {
                let in_pdf = text.replace('-', "\\-");
                assert_eq!(src.matches(&format!("*{in_pdf}*")).count(), 1, "{text}");
                assert_eq!(src.matches(&format!("[{in_pdf}]")).count(), 1, "{text}");
                for tag in ["VatFreeText", "InvoiceFreeText"] {
                    let element = format!("<{tag}>{text}</{tag}>");
                    assert_eq!(xml.matches(&element).count(), 1, "{element}");
                }
            }
            assert_eq!(xml.matches("<VatSpecificationDetails>").count(), 5);
            assert_eq!(xml.matches("<VatCode>AE</VatCode>").count(), 3);
            assert_eq!(xml.matches("<VatCode>K</VatCode>").count(), 1);
            assert!(generate_invoice_pdf(&store, &inv.id)
                .unwrap()
                .starts_with(b"%PDF-"));

            // Only goods: the lines need no mark, and the user's own text is enough.
            input.lines = vec![InvoiceLineInput {
                vat_code: Some("EU-TAV0".into()),
                ..line("3310", "10.00")
            }];
            let goods = texts[1];
            let in_pdf = goods.replace('-', "\\-");
            let own = goods.split_once("% ").unwrap().1.to_uppercase();
            for (notes, automatic) in [
                (None, 1),
                (Some("Kiitos tilauksesta".to_string()), 1),
                (Some(format!("{goods}.")), 0),
                (Some(own.replace('-', " ")), 0),
            ] {
                input.notes = notes.clone();
                let inv = store.update_invoice(&inv.id, &input).unwrap();
                let src = build_invoice_typst_source(&org, &inv).unwrap();
                assert_eq!(
                    src.matches(&format!("*{in_pdf}*")).count(),
                    automatic,
                    "{notes:?}"
                );
                assert!(!src.contains(&format!("[{in_pdf}]")));
                let xml = generate_invoice_finvoice_xml(&store, &inv.id).unwrap();
                let element = format!("<InvoiceFreeText>{goods}</InvoiceFreeText>");
                assert_eq!(xml.matches(&element).count(), automatic, "{notes:?}");
                assert!(xml.contains(&format!("<VatFreeText>{goods}</VatFreeText>")));
            }
            // A text without the section of the law doesn't give the reason.
            input.lines[0].vat_code = Some("RAK0".into());
            input.notes = Some(texts[0].into());
            let inv = store.update_invoice(&inv.id, &input).unwrap();
            let src = build_invoice_typst_source(&org, &inv).unwrap();
            assert!(src.contains(&format!("*{}*", texts[2])));
        }

        // No other country becomes Finland. Linked, because the customer is in Germany.
        input.contact_id = Some(contact.id);
        input.lines.truncate(1);
        input.language = InvoiceLanguage::Fi;
        for (country, vat_id, code, name) in [
            (Some("Itävalta"), None, Some("AT"), Some("Itävalta")),
            (Some("Atlantis & Co"), None, None, Some("Atlantis &amp; Co")),
            (None, Some("DE123456789"), None, None),
            (None, None, Some("FI"), Some("Suomi")),
        ] {
            input.buyer_country = country.map(Into::into);
            input.buyer_vat_id = vat_id.map(Into::into);
            store.update_invoice(&inv.id, &input).unwrap();
            let xml = generate_invoice_finvoice_xml(&store, &inv.id).unwrap();
            let buyer = &xml[xml.find("<BuyerPostalAddressDetails>").unwrap()
                ..xml.find("</BuyerPostalAddressDetails>").unwrap()];
            let element = |tag: &str| {
                buyer
                    .split_once(&format!("<{tag}>"))
                    .and_then(|(_, rest)| rest.split_once('<'))
                    .map(|(value, _)| value)
            };
            assert_eq!(element("CountryCode"), code, "{country:?}");
            assert_eq!(element("CountryName"), name, "{country:?}");
        }
    }

    #[test]
    fn booked_invoice_credit_note_cancels_invoice_vat() {
        use kirja_core::{
            InvoiceBookingMode, InvoiceInput, InvoiceKind, InvoiceLanguage, InvoiceLineInput,
            ReferenceFormat,
        };
        let (mut store, fy_id) = seeded_ledger();
        let before = build_alv_laskelma(&store, &fy_id, None, None).unwrap();
        let invoice = store
            .create_invoice(&InvoiceInput {
                fiscal_year_id: fy_id.clone(),
                buyer_name: "Asiakas Oy".into(),
                issue_date: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
                due_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
                lines: vec![InvoiceLineInput {
                    description: "Kirja".into(),
                    quantity: dec("1"),
                    unit: "kpl".into(),
                    unit_price_net: dec("100.00"),
                    vat_code: Some("ALV135".into()),
                    vat_rate: dec("13.5"),
                    account_code: "3010".into(),
                }],
                invoice_number: None,
                kind: InvoiceKind::Invoice,
                language: InvoiceLanguage::Fi,
                credits_invoice_id: None,
                contact_id: None,
                buyer_business_id: None,
                buyer_vat_id: None,
                buyer_address: None,
                buyer_postal_code: None,
                buyer_city: None,
                buyer_country: None,
                buyer_email: None,
                delivery_date: None,
                payment_terms_days: 14,
                late_interest_pct: None,
                our_reference: None,
                your_reference: None,
                reference_format: ReferenceFormat::Finnish,
                reference_number: None,
                receivable_account_code: "1701".into(),
                notes: None,
            })
            .unwrap();
        finalize_invoice_with_pdf(&mut store, &invoice.id, InvoiceBookingMode::CommitVoucher)
            .unwrap();
        let issued = build_alv_laskelma(&store, &fy_id, None, None).unwrap();
        assert_eq!(
            issued.total_sales_vat,
            before.total_sales_vat + dec("13.50")
        );

        let credit = store
            .create_credit_note_draft(
                &invoice.id,
                NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
                None,
            )
            .unwrap();
        let (finalized, _) =
            finalize_invoice_with_pdf(&mut store, &credit.id, InvoiceBookingMode::CommitVoucher)
                .unwrap();
        let voucher = finalized.voucher.unwrap();
        let base = voucher.lines.iter().find(|l| l.vat_code.is_some()).unwrap();
        assert_eq!(base.side, Side::Debit);
        assert_eq!(base.vat_amount, Some(dec("-13.50")));

        let credited = build_alv_laskelma(&store, &fy_id, None, None).unwrap();
        assert_eq!(credited.total_sales_vat, before.total_sales_vat);
        assert_eq!(credited.net_vat_payable, before.net_vat_payable);
    }

    #[test]
    fn texts_of_the_ledger_stay_on_their_line_in_text_reports() {
        let day = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        let mut store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Testi\nOy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026\u{1b}[1A".into(),
            fiscal_year_start: day(1, 1),
            fiscal_year_end: day(12, 31),
        })
        .unwrap();
        let fy = store.list_fiscal_years().unwrap()[0].id.clone();
        for code in ["1910", "3000"] {
            let mut account = store.get_account(code).unwrap().unwrap();
            account.name = format!("Tili\n  {code} toinen\u{202e}");
            store.upsert_account(&account).unwrap();
        }
        store
            .commit_voucher(VoucherDraft {
                fiscal_year_id: fy.clone(),
                series_code: "MU".into(),
                entry_date: day(2, 1),
                description: "ostos\nMU-0002    16.02.2026 Osinko".into(),
                reference: None,
                corrects_voucher_id: None,
                lines: vec![
                    VoucherLineDraft::debit("1910", dec("10.00")),
                    VoucherLineDraft::credit("3000", dec("10.00")),
                ],
            })
            .unwrap();
        for kind in [
            ReportKind::Paivakirja,
            ReportKind::Paakirja,
            ReportKind::Tuloslaskelma,
            ReportKind::Tase,
            ReportKind::AlvLaskelma,
        ] {
            let text = generate_report_text(&store, &fy, kind, None, None).unwrap();
            assert!(text.contains("Testi Oy\n"), "{text}");
            assert!(text.contains("Tilikausi: 2026\\u001b[1A |"), "{text}");
            assert!(!text.contains(['\u{1b}', '\u{202e}']), "{text}");
            assert!(!text.contains("\nMU-0002") && !text.contains("\n  1910 toinen"));
        }
    }
}
