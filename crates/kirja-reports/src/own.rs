//! The user's own reports, made from a saved template.

use std::fmt::Write as _;

use chrono::NaiveDate;
use kirja_core::{format_fi_eur, Account, CheckedTemplate, DomainError, ReportTotals, VatCode};
use kirja_storage::LedgerStore;
use rust_decimal::Decimal;
use serde::Serialize;

use crate::calc::{make_header, ReportHeader};
use crate::export::{csv_escape_text_field, format_csv_decimal_fi};
use crate::text::{safe, truncate, write_header};
use crate::typst_engine::{compile_typst_to_pdf, esc, esc_typst_string, typst_preamble};
use crate::ReportError;

/// The dates of an own report. A date that is left out is the first or last day of the fiscal year.
#[derive(Debug, Clone, Copy, Default)]
pub struct OwnReportPeriod<'a> {
    pub fiscal_year_id: &'a str,
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    /// The comparison period can be in any fiscal year. Without either date there is none.
    pub compare_start: Option<NaiveDate>,
    pub compare_end: Option<NaiveDate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OwnReportRow {
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    /// The amount of the comparison period.
    #[serde(with = "rust_decimal::serde::str_option")]
    pub compare_amount: Option<Decimal>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OwnReport {
    pub header: ReportHeader,
    pub compare_start: Option<NaiveDate>,
    pub compare_end: Option<NaiveDate>,
    pub rows: Vec<OwnReportRow>,
    /// What to check in the template. For the one who makes the report, so not in the PDF or CSV.
    pub notes: Vec<String>,
}

pub fn build_own_report(
    store: &LedgerStore,
    template: &CheckedTemplate,
    period: OwnReportPeriod<'_>,
) -> Result<OwnReport, ReportError> {
    // Both periods from the same state of the ledger.
    store.read_snapshot(|| build_from_snapshot(store, template, period))
}

fn build_from_snapshot(
    store: &LedgerStore,
    template: &CheckedTemplate,
    period: OwnReportPeriod<'_>,
) -> Result<OwnReport, ReportError> {
    let accounts = store.list_accounts()?;
    let vat_codes = store.list_vat_codes()?;
    let fy = store.get_fiscal_year(period.fiscal_year_id)?;
    let (start, end) = fy.report_period(period.start, period.end)?;
    let totals = load_totals(store, &fy.id, start, end, &accounts, &vat_codes)?;

    let compared = match period.compare_start.or(period.compare_end) {
        Some(date) => {
            let years = store.list_fiscal_years()?;
            let fy = years
                .iter()
                .find(|fy| (fy.start_date..=fy.end_date).contains(&date))
                .ok_or_else(|| {
                    DomainError::InvalidReportTemplate(format!(
                        "Vertailukauden päivä {} ei ole millään tilikaudella.",
                        date.format("%-d.%-m.%Y")
                    ))
                })?;
            let (start, end) = fy.report_period(period.compare_start, period.compare_end)?;
            let totals = load_totals(store, &fy.id, start, end, &accounts, &vat_codes)?;
            Some((start, end, totals))
        }
        None => None,
    };

    let amounts = template.amounts(&totals, &accounts)?;
    let compare_amounts = match &compared {
        Some((_, _, totals)) => template
            .amounts(totals, &accounts)?
            .into_iter()
            .map(Some)
            .collect(),
        None => vec![None; amounts.len()],
    };
    let definition = template.template();
    let rows = definition
        .rows
        .iter()
        .zip(amounts)
        .zip(compare_amounts)
        .map(|((row, amount), compare_amount)| OwnReportRow {
            name: row.name.clone(),
            amount,
            compare_amount,
        })
        .collect();
    let mut all_totals = vec![&totals];
    all_totals.extend(compared.iter().map(|(_, _, totals)| totals));
    let notes = template.notes(&all_totals, &accounts, &vat_codes);
    Ok(OwnReport {
        header: make_header(&definition.name, &store.organization()?, &fy, start, end),
        compare_start: compared.as_ref().map(|(start, _, _)| *start),
        compare_end: compared.as_ref().map(|(_, end, _)| *end),
        rows,
        notes,
    })
}

fn load_totals(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start: NaiveDate,
    end: NaiveDate,
    accounts: &[Account],
    vat_codes: &[VatCode],
) -> Result<ReportTotals, ReportError> {
    // From the first day of the year, for the balances of the balance sheet accounts.
    let vouchers = store.list_vouchers(fiscal_year_id, None, Some(end))?;
    Ok(ReportTotals::new(&vouchers, start, accounts, vat_codes)?)
}

impl OwnReport {
    /// The periods as column titles, the comparison last.
    fn columns(&self) -> Vec<String> {
        let title = |start: NaiveDate, end: NaiveDate| {
            format!("{}–{}", start.format("%d.%m.%Y"), end.format("%d.%m.%Y"))
        };
        let compared = self.compare_start.zip(self.compare_end);
        std::iter::once((self.header.period_start, self.header.period_end))
            .chain(compared)
            .map(|(start, end)| title(start, end))
            .collect()
    }
}

impl OwnReportRow {
    fn amounts(&self) -> impl Iterator<Item = Decimal> {
        std::iter::once(self.amount).chain(self.compare_amount)
    }
}

pub fn render_own_report_text(r: &OwnReport) -> String {
    let mut out = String::new();
    write_header(&mut out, &r.header);
    let columns = r.columns();
    let name_width = 80 - 24 * columns.len();
    let line = |out: &mut String, name: &str, cells: Vec<String>| {
        let _ = write!(out, "{:<name_width$}", truncate(&safe(name), name_width));
        for cell in cells {
            let _ = write!(out, " {cell:>23}");
        }
        out.push('\n');
    };
    line(&mut out, "Erä", columns);
    let _ = writeln!(out, "{}", "-".repeat(80));
    for row in &r.rows {
        line(
            &mut out,
            &row.name,
            row.amounts().map(format_fi_eur).collect(),
        );
    }
    for note in &r.notes {
        let _ = writeln!(out, "\nHuom! {}", safe(note));
    }
    out
}

/// Semicolon-delimited UTF-8 with a byte order mark, like the *päiväkirja*.
pub fn render_own_report_csv(r: &OwnReport) -> String {
    let mut out = String::from("\u{FEFF}Erä");
    for column in r.columns() {
        let _ = write!(out, ";{column}");
    }
    out.push_str("\r\n");
    for row in &r.rows {
        out.push_str(&csv_escape_text_field(&row.name));
        for amount in row.amounts() {
            let _ = write!(out, ";{}", format_csv_decimal_fi(amount));
        }
        out.push_str("\r\n");
    }
    out
}

pub fn render_own_report_pdf(r: &OwnReport) -> Result<Vec<u8>, ReportError> {
    compile_typst_to_pdf(own_report_typst_source(r))
}

fn own_report_typst_source(r: &OwnReport) -> String {
    let mut doc = typst_preamble(&r.header);
    let columns = r.columns();
    let _ = write!(
        doc,
        r#"#table(
  columns: (1fr{}),
  align: (left{}),
  stroke: (x: none, y: 0.35pt + luma(220)),
  inset: 4pt,
  table.header([*Erä*]"#,
        ", 24%".repeat(columns.len()),
        ", right".repeat(columns.len()),
    );
    for column in columns {
        let _ = write!(doc, ", [*{}*]", esc(&column));
    }
    doc.push_str("),\n");
    for row in &r.rows {
        // A string and not markup: a name such as "1. Myynti" would become a list.
        let _ = write!(doc, "  [#\"{}\"]", esc_typst_string(&row.name));
        for amount in row.amounts() {
            let _ = write!(doc, ", [{}]", esc(&format_fi_eur(amount)));
        }
        doc.push_str(",\n");
    }
    doc.push_str(")\n");
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_alv_laskelma, build_tase, build_tuloslaskelma};
    use kirja_core::{
        ReportTemplate, ReportTemplateRow, RowSource, TemplateKind, VoucherDraft, VoucherLineDraft,
    };
    use kirja_storage::InitLedgerParams;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn template(rows: &[(&str, RowSource, &str)]) -> CheckedTemplate {
        let rows = rows.iter().map(|(name, source, items)| ReportTemplateRow {
            name: (*name).into(),
            source: *source,
            items: (*items).into(),
            turn_sign: false,
        });
        let template = ReportTemplate {
            name: "Kuukausiraportti".into(),
            rows: rows.collect(),
        };
        template.checked().unwrap()
    }

    /// A sale in January and one in February of 2026, and a smaller one in February of 2025.
    fn ledger() -> (LedgerStore, String) {
        let mut store = LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2025".into(),
            fiscal_year_start: day("2025-01-01"),
            fiscal_year_end: day("2025-12-31"),
        })
        .unwrap();
        let old = store.list_fiscal_years().unwrap()[0].id.clone();
        let new = store
            .create_fiscal_year("2026", day("2026-01-01"), day("2026-12-31"))
            .unwrap();
        for (fy, date, net) in [
            (&old, "2025-02-10", 100),
            (&new.id, "2026-01-10", 200),
            (&new.id, "2026-02-10", 400),
        ] {
            let net = Decimal::from(net);
            let vat = net * Decimal::new(255, 3);
            store
                .commit_voucher(VoucherDraft {
                    fiscal_year_id: fy.clone(),
                    series_code: "MU".into(),
                    entry_date: day(date),
                    description: "Myynti".into(),
                    reference: None,
                    corrects_voucher_id: None,
                    lines: vec![
                        VoucherLineDraft::debit("1910", net + vat),
                        VoucherLineDraft::credit("3000", net).with_vat(
                            "ALV255",
                            Decimal::new(255, 1),
                            vat,
                        ),
                        VoucherLineDraft::credit("2939", vat),
                    ],
                })
                .unwrap();
        }
        (store, new.id)
    }

    fn february(fy: &str) -> OwnReportPeriod<'_> {
        OwnReportPeriod {
            fiscal_year_id: fy,
            start: Some(day("2026-02-01")),
            end: Some(day("2026-02-28")),
            ..Default::default()
        }
    }

    #[test]
    fn the_amounts_are_those_of_the_statutory_reports() {
        use RowSource::{Accounts, Vat, VatNet};
        let (store, fy) = ledger();
        let report = build_own_report(
            &store,
            &template(&[
                ("Tulos", Accounts, "3000-9999"),
                ("Varat", Accounts, "1000-1999"),
                ("Peruste", VatNet, "ALV255"),
                ("Vero", Vat, "ALV255"),
            ]),
            february(&fy),
        )
        .unwrap();
        let (start, end) = (Some(day("2026-02-01")), Some(day("2026-02-28")));
        let income = build_tuloslaskelma(&store, &fy, start, end).unwrap();
        let balance = build_tase(&store, &fy, end).unwrap();
        let vat = build_alv_laskelma(&store, &fy, start, end).unwrap();
        let amounts: Vec<Decimal> = report.rows.iter().map(|r| r.amount).collect();
        assert_eq!(
            amounts,
            [
                income.net_profit,
                balance.total_assets,
                vat.rows[0].tax_base,
                vat.rows[0].vat_amount
            ]
        );
        assert_eq!(amounts[0], Decimal::from(400));
        assert_eq!(amounts[1], Decimal::from(753));
    }

    #[test]
    fn a_comparison_period_can_be_in_another_fiscal_year() {
        let (store, fy) = ledger();
        let sales = template(&[("Myynti", RowSource::Accounts, "3000-3999, 9999")]);
        let compare = |start: Option<&str>, end: Option<&str>| {
            let period = OwnReportPeriod {
                compare_start: start.map(day),
                compare_end: end.map(day),
                ..february(&fy)
            };
            build_own_report(&store, &sales, period)
        };
        let report = compare(Some("2025-02-01"), Some("2025-02-28")).unwrap();
        assert_eq!(report.rows[0].compare_amount, Some(Decimal::from(100)));
        let text = render_own_report_text(&report);
        assert!(
            text.contains("01.02.2026–28.02.2026   01.02.2025–28.02.2025"),
            "{text}"
        );
        assert!(text.contains("400,00                  100,00"), "{text}");
        assert!(text.contains("Huom! Rivi 'Myynti': näitä tilejä ei ole tilikartassa: 9999."));
        let csv = render_own_report_csv(&report);
        assert_eq!(
            csv,
            "\u{FEFF}Erä;01.02.2026–28.02.2026;01.02.2025–28.02.2025\r\nMyynti;400,00;100,00\r\n"
        );
        assert!(render_own_report_pdf(&report)
            .unwrap()
            .starts_with(b"%PDF-"));

        // A missing date is the first or last day of the year that the other one is in.
        let report = compare(None, Some("2025-02-28")).unwrap();
        assert_eq!(report.compare_start, Some(day("2025-01-01")));
        for (start, end, reason) in [
            (
                Some("2024-01-01"),
                None,
                "Vertailukauden päivä 1.1.2024 ei ole millään",
            ),
            (
                Some("2025-12-01"),
                Some("2026-01-31"),
                "Päivä 31.1.2026 ei ole tilikaudella",
            ),
            (
                Some("2025-03-01"),
                Some("2025-02-01"),
                "Alkupäivä 1.3.2025 on",
            ),
        ] {
            let error = compare(start, end).unwrap_err().to_string();
            assert!(error.starts_with(reason), "{error}");
        }
    }

    #[test]
    fn csv_amounts_always_have_two_decimals() {
        let (store, fy) = ledger();
        let sales = template(&[("Liikevaihto", RowSource::Accounts, "3000")]);
        let period = OwnReportPeriod {
            start: Some(day("2026-01-01")),
            end: Some(day("2026-01-01")),
            ..february(&fy)
        };
        let csv = render_own_report_csv(&build_own_report(&store, &sales, period).unwrap());
        assert!(csv.ends_with("\r\nLiikevaihto;0,00\r\n"), "{csv}");
        for (value, expected) in [("5", "5,00"), ("-1.5", "-1,50"), ("-0.001", "0,00")] {
            assert_eq!(format_csv_decimal_fi(value.parse().unwrap()), expected);
        }
    }

    #[test]
    fn names_from_someone_else_are_only_text() {
        let (store, fy) = ledger();
        let names = [
            "=HYPERLINK(\"http://example.invalid\")",
            "1. Myynti \\ #read(\"/etc/passwd\") \"] #panic()",
            "a;b",
        ];
        let rows: Vec<_> = names.map(|n| (n, RowSource::Accounts, "3000")).to_vec();
        let mut definition = template(&rows).template().clone();
        definition.name = "1. \"Myynti\" \\ #panic(\"nimi\")".into();
        let report =
            build_own_report(&store, &definition.checked().unwrap(), february(&fy)).unwrap();
        let typst = own_report_typst_source(&report);
        assert!(
            typst.contains(r##""1. \"Myynti\" \\ #panic(\"nimi\")""##),
            "{typst}"
        );
        let csv = render_own_report_csv(&report);
        assert!(csv.contains("\r\n\"'=HYPERLINK(\"\"http://example.invalid\"\")\";400,00\r\n"));
        assert!(csv.contains("\r\n\"a;b\";400,00\r\n"), "{csv}");
        assert!(render_own_report_pdf(&report)
            .unwrap()
            .starts_with(b"%PDF-"));
    }
}
