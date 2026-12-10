//! Finnish statutory financial reports (*Päiväkirja*, *Pääkirja*, *Tuloslaskelma*,
//! *Tase*, *ALV-laskelma*) and embedded 100% offline Typst PDF typesetting engine.

pub mod calc;
pub mod error;
pub mod text;
pub mod typst_engine;

use chrono::NaiveDate;
use kirja_storage::LedgerStore;

pub use calc::{
    build_alv_laskelma, build_paakirja, build_paivakirja, build_tase, build_tuloslaskelma,
    AlvLaskelmaReport, JournalLineRow, JournalVoucherRow, LedgerAccountSection, LedgerEntryRow,
    PaakirjaReport, PaivakirjaReport, ReportHeader, ReportKind, StatementAccountLine,
    StatementSection, TaseReport, TuloslaskelmaReport, VatSummaryRow,
};
pub use error::ReportError;
pub use text::{
    render_alv_text, render_paakirja_text, render_paivakirja_text, render_tase_text,
    render_tuloslaskelma_text,
};
pub use typst_engine::{
    compile_typst_to_pdf, render_alv_pdf, render_paakirja_pdf, render_paivakirja_pdf,
    render_tase_pdf, render_tuloslaskelma_pdf,
};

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
            let r = build_tase(store, fiscal_year_id, end_date)?;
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
        ReportKind::Tase => Ok(render_tase_text(&build_tase(
            store,
            fiscal_year_id,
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
        ReportKind::Tase => serde_json::to_value(build_tase(store, fiscal_year_id, end_date)?),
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
    use kirja_core::{TemplateKind, VoucherDraft, VoucherLineDraft};
    use kirja_storage::InitLedgerParams;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn seeded_ledger() -> (LedgerStore, String) {
        let mut store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Koodipaja Oy".into(),
            business_id: Some("2345678-9".into()),
            domicile: Some("Helsinki".into()),
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "Tilikausi 2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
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

        (store, fy_id)
    }

    #[test]
    fn generates_all_five_statutory_reports_and_offline_typst_pdfs() {
        let (store, fy_id) = seeded_ledger();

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
}
