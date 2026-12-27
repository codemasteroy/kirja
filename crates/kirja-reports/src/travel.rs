//! Travel claims (*matkalasku*): the PDF, and the voucher draft that has it attached. The draft and
//! the PDF are the whole record: nothing else about the trip is stored.

use std::fmt::Write;

use chrono::Datelike;
use kirja_core::travel::{format_fi_number, format_moment};
use kirja_core::{
    format_fi_eur, Account, AccountType, DomainError, MileageLine, Organization, PeriodStatus,
    ReceiptMimeType, Side, StagedVoucher, StagedVoucherInput, TravelCalculation, TravelClaim,
    VatLine, VoucherLineDraft,
};
use kirja_storage::{LedgerStore, StorageError};
use serde::Serialize;

use crate::typst_engine::{compile_typst_to_pdf, esc};
use crate::ReportError;

/// A receipt file: its name, type and content.
pub type ReceiptFile = (String, ReceiptMimeType, Vec<u8>);

/// The accounts to book a travel claim on. `None` if the user has to choose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TravelAccounts {
    pub allowances: Option<String>,
    pub costs: Option<String>,
    /// What the organization owes the traveller.
    pub payable: Option<String>,
}

/// Suggest the travel accounts of kirja's own company chart. Other charts may use the same numbers
/// for something else, so the names must fit too.
pub fn suggest_travel_accounts(store: &LedgerStore) -> Result<TravelAccounts, ReportError> {
    let accounts = store.list_accounts()?;
    let find = |code: &str, account_type: AccountType, words: &[&str]| {
        accounts
            .iter()
            .find(|a| {
                let name = a.name.to_lowercase();
                a.code == code
                    && a.account_type == account_type
                    && a.is_active
                    && !a.is_heading
                    && words.iter().any(|w| name.contains(w))
            })
            .map(|a| a.code.clone())
    };
    let allowance_words = ["päiväraha", "kilometrikorvau"];
    Ok(TravelAccounts {
        // Ledgers from before 0.18.0 have both on the one account 7800.
        allowances: find("7810", AccountType::Expense, &allowance_words)
            .or_else(|| find("7800", AccountType::Expense, &allowance_words)),
        costs: find("7800", AccountType::Expense, &["matka"]),
        payable: find("2960", AccountType::Liability, &["siirtov"]),
    })
}

/// How to book a travel claim.
#[derive(Debug, Clone)]
pub struct TravelBooking {
    pub allowance_account: String,
    pub cost_account: String,
    pub payable_account: String,
    /// For each cost of the claim. `None` books it without VAT.
    pub cost_vat_codes: Vec<Option<String>>,
}

/// Create a draft for `claim`, with its PDF and `receipts` attached. A person approves it as usual.
/// It goes to the open fiscal year that contains the last day of the trip.
pub fn create_travel_claim_draft(
    store: &mut LedgerStore,
    claim: &TravelClaim,
    booking: &TravelBooking,
    mut receipts: Vec<ReceiptFile>,
) -> Result<StagedVoucher, ReportError> {
    claim.check()?;
    let calculation = claim.calculate()?;
    let date = claim.end.date();
    let fiscal_year = store
        .list_fiscal_years()?
        .into_iter()
        .find(|f| f.status == PeriodStatus::Open && f.start_date <= date && date <= f.end_date)
        .ok_or(StorageError::NoOpenFiscalYear(date))?;
    let input = StagedVoucherInput {
        fiscal_year_id: fiscal_year.id,
        series_code: store.default_series("MU")?,
        entry_date: date,
        description: claim.title(),
        reference: None,
        corrects_voucher_id: None,
        source: Some("desktop".into()),
        notes: None,
        lines: travel_lines(store, claim, &calculation, booking)?,
    };
    let pdf = claim_file(&store.organization()?, claim, &calculation, &receipts)?;
    receipts.insert(0, pdf);
    Ok(store.create_staged_voucher_with_receipts(input, &receipts)?)
}

fn claim_file(
    org: &Organization,
    claim: &TravelClaim,
    calculation: &TravelCalculation,
    receipts: &[ReceiptFile],
) -> Result<ReceiptFile, ReportError> {
    let names: Vec<&str> = receipts.iter().map(|(name, ..)| name.as_str()).collect();
    Ok((
        format!("matkalasku-{}.pdf", claim.start.date()),
        ReceiptMimeType::Pdf,
        render_travel_claim_pdf(org, claim, calculation, &names)?,
    ))
}

/// Costs and allowances in debit, and what the traveller gets in credit. Allowances have no VAT.
fn travel_lines(
    store: &LedgerStore,
    claim: &TravelClaim,
    calculation: &TravelCalculation,
    booking: &TravelBooking,
) -> Result<Vec<VoucherLineDraft>, ReportError> {
    let mut lines = Vec::new();
    let has_allowances = !(calculation.total - calculation.cost_total).is_zero();
    if has_allowances {
        let account = require_account(store, &booking.allowance_account)?.code;
        for (label, amount) in [
            ("Kilometrikorvaus", calculation.mileage_total),
            ("Päivärahat", calculation.per_diem_total),
        ] {
            if !amount.is_zero() {
                lines.push(VoucherLineDraft::debit(&account, amount).with_description(label));
            }
        }
    }
    if !claim.costs.is_empty() {
        let account = require_account(store, &booking.cost_account)?.code;
        let vat_codes = store.list_vat_codes()?;
        for (i, cost) in claim.costs.iter().enumerate() {
            let mut line = VoucherLineDraft::debit(&account, cost.amount);
            let code = booking.cost_vat_codes.get(i).and_then(Option::as_deref);
            let mut vat_lines = Vec::new();
            if let Some(code) = code {
                let rate = vat_codes.iter().find(|v| v.code == code).map(|v| v.rate);
                let gross = VatLine {
                    account_code: &account,
                    side: Side::Debit,
                    amount: cost.amount,
                    vat_code: Some(code),
                    vat_amount: None,
                };
                let vat_amount = match store.post_vat(gross, &[], true) {
                    Ok(posting) => {
                        line.amount = posting.net;
                        vat_lines = posting.vat_lines;
                        posting.vat_amount
                    }
                    // A code without VAT still belongs on the line.
                    Err(StorageError::Domain(DomainError::NoVatToPost(_))) => Default::default(),
                    Err(e) => return Err(e.into()),
                };
                line.vat_code = Some(code.into());
                line.vat_rate = rate;
                line.vat_amount = Some(vat_amount);
            }
            lines.push(line.with_description(&cost.description));
            lines.extend(vat_lines);
        }
    }
    if lines.is_empty() {
        return Err(DomainError::InvalidTravelClaim(
            "Matkalaskun summa on 0 €, joten luonnosta ei tehty. Päivärahan saa yli 6 tunnin matkasta."
                .into(),
        )
        .into());
    }
    let payable = require_account(store, &booking.payable_account)?.code;
    lines.push(
        VoucherLineDraft::credit(payable, calculation.total).with_description(&claim.traveller),
    );
    Ok(lines)
}

fn require_account(store: &LedgerStore, code: &str) -> Result<Account, ReportError> {
    let code = code.trim();
    if code.is_empty() {
        return Err(DomainError::InvalidTravelClaim(
            "Tili puuttuu. Valitse tilit korvauksille, kuluille ja velalle matkustajalle.".into(),
        )
        .into());
    }
    let account = store
        .get_account(code)?
        .ok_or_else(|| DomainError::UnknownAccount(code.into()))?;
    if account.is_heading {
        return Err(DomainError::HeadingAccountNotPostable(account.code).into());
    }
    if !account.is_active {
        return Err(DomainError::InactiveAccount(account.code).into());
    }
    Ok(account)
}

/// The claim as a PDF: every fact that section 13 of the Tax Administration's guidance on travel
/// expenses asks for, and each rate and total. `attachments` are the names of the receipt files.
pub fn render_travel_claim_pdf(
    org: &Organization,
    claim: &TravelClaim,
    calculation: &TravelCalculation,
    attachments: &[&str],
) -> Result<Vec<u8>, ReportError> {
    compile_typst_to_pdf(build_travel_claim_typst_source(
        org,
        claim,
        calculation,
        attachments,
    ))
}

fn build_travel_claim_typst_source(
    org: &Organization,
    claim: &TravelClaim,
    calculation: &TravelCalculation,
    attachments: &[&str],
) -> String {
    let eur = |amount| esc(&format_fi_eur(amount));
    let mut doc = format!(
        r#"#set page(
  paper: "a4",
  margin: (x: 18mm, y: 16mm),
  footer: context align(right, text(size: 8pt, fill: luma(100))[Sivu #counter(page).display("1 / 1", both: true)]),
)
#set text(font: ("Libertinus Serif", "New Computer Modern"), size: 10pt, lang: "fi")
#let section(title) = block(above: 16pt, below: 6pt, sticky: true, text(size: 11pt, weight: "bold", title))
#let rows = (stroke: (x: none, y: 0.4pt + luma(210)), inset: 4.5pt)
#grid(
  columns: (1fr, auto),
  text(size: 16pt, weight: "bold")[Matkalasku],
  align(right)[*{name}*{business_id}],
)
#line(length: 100%, stroke: 0.8pt + luma(60))
#table(columns: (30%, 70%), ..rows,
"#,
        name = esc(&org.name),
        business_id = org
            .business_id
            .as_ref()
            .map(|id| format!(" \\ Y-tunnus: {}", esc(id)))
            .unwrap_or_default(),
    );
    for (label, value) in claim.facts() {
        let _ = writeln!(doc, "  [*{label}*], [{}],", esc(&value));
    }
    doc.push_str(")\n");

    if calculation.car.is_some() {
        doc.push_str(
            "#section[Kilometrikorvaus]\n#table(columns: (1fr, auto, auto, auto), align: (left, right, right, right), ..rows,\n  table.header([*Korvaus*], [*Kilometrit*], [*€ / km*], [*Yhteensä €*]),\n",
        );
        let mut row = |label: String, line: &MileageLine| {
            let _ = writeln!(
                doc,
                "  [{label}], [{}], [{}], [{}],",
                esc(&format_fi_number(line.kilometres)),
                eur(line.rate),
                eur(line.amount)
            );
        };
        if let Some(line) = &calculation.car {
            row("Oma auto".into(), line);
        }
        if let Some(line) = &calculation.passengers {
            row(format!("Matkustajan lisä × {}", line.count), line);
        }
        doc.push_str(")\n");
    }

    if !calculation.days.is_empty() {
        doc.push_str(
            "#section[Päivärahat matkavuorokausittain]\n#table(columns: (auto, 1fr, auto, auto, auto), align: (left, left, right, right, right), ..rows,\n  table.header([*Matkavuorokausi*], [*Päiväraha*], [*Ilmaisia aterioita*], [*Määrä €*], [*Yhteensä €*]),\n",
        );
        for (day, no) in calculation.days.iter().zip(1..) {
            let kind = day.kind.map_or("Ei päivärahaa", |k| k.fi_label());
            let halved = if day.is_halved {
                ", puolitettu aterioiden vuoksi"
            } else {
                ""
            };
            let _ = writeln!(
                doc,
                "  [{no}: {} – {}], [{kind}{halved}], [{}], [{}], [{}],",
                esc(&format_moment(day.start)),
                esc(&format_moment(day.end)),
                day.free_meals,
                eur(day.rate),
                eur(day.amount),
            );
        }
        doc.push_str(")\n");
    }

    if !claim.costs.is_empty() {
        doc.push_str(
            "#section[Matkustajan maksamat kulut]\n#table(columns: (1fr, auto), align: (left, right), ..rows,\n  table.header([*Kulu*], [*Summa €, sis. ALV*]),\n",
        );
        for cost in &claim.costs {
            let _ = writeln!(
                doc,
                "  [{}], [{}],",
                esc(&cost.description),
                eur(cost.amount)
            );
        }
        doc.push_str(")\n");
    }

    doc.push_str("#section[Maksetaan matkustajalle]\n#table(columns: (1fr, auto), align: (left, right), ..rows,\n");
    for (label, amount) in [
        ("Kilometrikorvaus", calculation.mileage_total),
        ("Päivärahat", calculation.per_diem_total),
        ("Kulut", calculation.cost_total),
    ] {
        if !amount.is_zero() {
            let _ = writeln!(doc, "  [{label}], [{}],", eur(amount));
        }
    }
    let _ = writeln!(
        doc,
        "  table.cell(fill: luma(235))[*Yhteensä €*], table.cell(fill: luma(235))[*{}*],\n)",
        eur(calculation.total)
    );

    if !attachments.is_empty() {
        let names: Vec<String> = attachments.iter().map(|n| esc(n)).collect();
        let _ = writeln!(doc, "#section[Liitteet]\n{}", names.join(", "));
    }
    let mut years: Vec<i32> = calculation
        .days
        .iter()
        .filter(|d| d.kind.is_some())
        .map(|d| d.start.year())
        .chain(calculation.car.iter().map(|_| claim.start.year()))
        .collect();
    years.sort_unstable();
    years.dedup();
    for year in years {
        let _ = writeln!(
            doc,
            "#v(8pt)\n#text(size: 8.5pt, fill: luma(90))[Vuoden {year} korvausten määrät: Verohallinnon päätös verovapaista matkakustannusten korvauksista vuonna {year}.]\n"
        );
    }
    doc.push_str(
        "#v(28pt)\n#block(breakable: false, grid(columns: (1fr, 2fr), gutter: 12pt,\n  [#line(length: 100%, stroke: 0.5pt) Päiväys],\n  [#line(length: 100%, stroke: 0.5pt) Matkustajan allekirjoitus],\n))\n",
    );
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use kirja_core::{TemplateKind, TravelClaimInput, TravelCostInput};
    use kirja_storage::InitLedgerParams;

    fn ledger(template: TemplateKind) -> LedgerStore {
        LedgerStore::create_in_memory(InitLedgerParams {
            org_name: "Koodipaja Oy".into(),
            business_id: Some("2345678-0".into()),
            domicile: None,
            template,
            fiscal_year_name: "Tilikausi 2026".into(),
            fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        })
        .unwrap()
    }

    fn claim() -> TravelClaim {
        let cost = |description: &str, amount: &str| TravelCostInput {
            description: description.into(),
            amount: amount.into(),
        };
        TravelClaimInput {
            traveller: "Testi Matkaaja".into(),
            purpose: "Asiakastapaaminen".into(),
            destination: "Esimerkkikatu 1, Tampere".into(),
            route: "Helsinki–Tampere–Helsinki".into(),
            transport: "Oma auto".into(),
            start_date: "2026-03-03".into(),
            start_time: "8.00".into(),
            end_date: "2026-03-04".into(),
            end_time: "12.00".into(),
            kilometres: "360".into(),
            passengers: "1".into(),
            per_diem: true,
            free_meals: vec!["2".into(), "0".into()],
            costs: vec![cost("Hotelli", "113,50"), cost("Pysäköinti", "12,55")],
        }
        .parse()
        .unwrap()
    }

    fn booking(vat_codes: [Option<&str>; 2]) -> TravelBooking {
        TravelBooking {
            allowance_account: "7810".into(),
            cost_account: "7800".into(),
            payable_account: "2960".into(),
            cost_vat_codes: vat_codes.map(|c| c.map(Into::into)).into(),
        }
    }

    #[test]
    fn draft_has_the_pdf_the_receipts_and_vat_only_on_costs() {
        let mut store = ledger(TemplateKind::Liikekirjuri);
        let receipt = (
            "hotelli.pdf".to_string(),
            ReceiptMimeType::Pdf,
            b"%PDF-1.4".to_vec(),
        );
        let draft = create_travel_claim_draft(
            &mut store,
            &claim(),
            &booking([Some("OSTO135"), Some("OSTO255")]),
            vec![receipt],
        )
        .unwrap();
        let lines: Vec<(&str, Side, String, Option<&str>)> = draft
            .lines
            .iter()
            .map(|l| {
                let amount = format!("{:.2}", l.amount);
                (&*l.account_code, l.side, amount, l.vat_code.as_deref())
            })
            .collect();
        use Side::{Credit, Debit};
        assert_eq!(
            lines,
            [
                ("7810", Debit, "212.40".into(), None), // 360 × (0.55 + 0.04)
                ("7810", Debit, "52.00".into(), None),  // 54 / 2 + 25
                ("7800", Debit, "100.00".into(), Some("OSTO135")),
                ("1763", Debit, "13.50".into(), None),
                ("7800", Debit, "10.00".into(), Some("OSTO255")),
                ("1763", Debit, "2.55".into(), None),
                ("2960", Credit, "390.45".into(), None),
            ]
        );
        assert_eq!(draft.entry_date.to_string(), "2026-03-04");
        store.validate_staged_voucher(&draft).unwrap();
        assert!(store.staged_vat_warnings(&draft).unwrap().is_empty());

        let voucher = store.commit_staged_voucher(&draft.id).unwrap();
        let receipts = store.list_voucher_receipts(&voucher.id).unwrap();
        let mut names: Vec<&str> = receipts.iter().map(|r| r.filename.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["hotelli.pdf", "matkalasku-2026-03-03.pdf"]);
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn costs_can_be_without_vat() {
        let mut store = ledger(TemplateKind::Liikekirjuri);
        let mut claim = claim();
        claim.kilometres = Default::default();
        claim.passengers = 0;
        claim.free_meals = None;
        let draft = create_travel_claim_draft(
            &mut store,
            &claim,
            // Without allowances, their account isn't needed.
            &TravelBooking {
                allowance_account: String::new(),
                ..booking([Some("VEROTON"), None])
            },
            vec![],
        )
        .unwrap();
        assert_eq!(draft.lines.len(), 3);
        assert_eq!(draft.lines[0].vat_code.as_deref(), Some("VEROTON"));
        assert_eq!(draft.lines[1].vat_code, None);
        store.validate_staged_voucher(&draft).unwrap();
    }

    #[test]
    fn refused_claims_leave_nothing_behind() {
        let mut store = ledger(TemplateKind::Liikekirjuri);
        let mut error = |claim: &TravelClaim, booking: &TravelBooking| {
            create_travel_claim_draft(&mut store, claim, booking, vec![])
                .unwrap_err()
                .to_string()
        };
        let ok = booking([None, None]);
        let account = |code: &str| TravelBooking {
            payable_account: code.into(),
            ..ok.clone()
        };
        assert!(error(&claim(), &account(" ")).contains("Tili puuttuu"));
        assert!(error(&claim(), &account("9")).contains("ei ole tilikartassa"));
        assert!(error(&claim(), &account("2800")).contains("otsikko"));
        assert!(error(&claim(), &booking([Some("X"), None])).contains("ALV-koodia 'X'"));

        let mut short = claim();
        short.end = short.start + chrono::TimeDelta::hours(5);
        short.free_meals = Some(vec![0]);
        short.kilometres = Default::default();
        short.passengers = 0;
        short.costs.clear();
        assert!(error(&short, &ok).contains("summa on 0 €"));
        let mut unnamed = claim();
        unnamed.traveller.clear();
        assert!(error(&unnamed, &ok).contains("nimi puuttuu"));
        let mut later = claim();
        later.start += chrono::TimeDelta::days(365);
        later.end += chrono::TimeDelta::days(365);
        assert!(error(&later, &ok).contains("ei ole avointa tilikautta"));
        assert!(store.list_staged_vouchers(None, None).unwrap().is_empty());
    }

    #[test]
    fn suggests_only_accounts_that_are_for_travel() {
        let store = ledger(TemplateKind::Liikekirjuri);
        assert_eq!(
            suggest_travel_accounts(&store).unwrap(),
            TravelAccounts {
                allowances: Some("7810".into()),
                costs: Some("7800".into()),
                payable: Some("2960".into()),
            }
        );
        // The chart of ledgers made before 0.18.0 has one account.
        let mut account = store.get_account("7800").unwrap().unwrap();
        account.name = "Matkakulut ja päivärahat".into();
        store.update_account(&account).unwrap();
        let mut unused = store.get_account("7810").unwrap().unwrap();
        unused.is_active = false;
        store.update_account(&unused).unwrap();
        let accounts = suggest_travel_accounts(&store).unwrap();
        assert_eq!(accounts.allowances.as_deref(), Some("7800"));
        assert_eq!(accounts.costs.as_deref(), Some("7800"));

        let store = ledger(TemplateKind::Yhdistys);
        let accounts = suggest_travel_accounts(&store).unwrap();
        assert_eq!((accounts.allowances, accounts.costs), (None, None));
    }

    #[test]
    fn pdf_shows_every_required_fact_and_escapes_texts() {
        let store = ledger(TemplateKind::Liikekirjuri);
        let org = store.organization().unwrap();
        let mut claim = claim();
        claim.purpose = r#"#panic("x") $ [a] *b* \ // "c""#.into();
        claim.costs[0].description = "], [#sys.version".into();
        let calculation = claim.calculate().unwrap();
        let source =
            build_travel_claim_typst_source(&org, &claim, &calculation, &["#a_b.pdf", "c.jpg"]);
        for text in [
            "[Testi Matkaaja]",
            r#"\#panic("x") \$ \[a\] \*b\* \\ \/\/ "c""#,
            "[Esimerkkikatu 1, Tampere]",
            "Helsinki–Tampere–Helsinki",
            "[Oma auto]",
            "[3.3.2026 klo 8.00]",
            "[4.3.2026 klo 12.00]",
            "[360 km]",
            "[Oma auto], [360], [0,55], [198,00]",
            "[Matkustajan lisä × 1], [360], [0,04], [14,40]",
            "[Kokopäiväraha, puolitettu aterioiden vuoksi], [2], [54,00], [27,00]",
            "[Osapäiväraha], [0], [25,00], [25,00]",
            r"[\], \[\#sys.version], [113,50]",
            "*390,45*",
            r"\#a\_b.pdf, c.jpg",
            "vuonna 2026",
        ] {
            assert!(source.contains(text), "{text} is not in\n{source}");
        }
        let pdf = render_travel_claim_pdf(&org, &claim, &calculation, &[]).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        // To look at the PDF: KIRJA_TRAVEL_PDF=/tmp/claim.pdf cargo test -p kirja-reports travel
        if let Some(path) = std::env::var_os("KIRJA_TRAVEL_PDF") {
            let claim = self::claim();
            let calculation = claim.calculate().unwrap();
            let pdf =
                render_travel_claim_pdf(&org, &claim, &calculation, &["hotelli.pdf"]).unwrap();
            std::fs::write(path, pdf).unwrap();
        }
    }
}
