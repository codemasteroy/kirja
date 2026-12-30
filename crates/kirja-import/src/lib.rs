//! Legacy Finnish Tappio `.tlk` (Windows-1252 S-expression), ISO 20022 `CAMT.053` XML,
//! and configurable CSV bank statement parsers for `kirja`.

pub mod camt053;
pub mod csv_stmt;
pub mod error;
pub mod tlk;

pub use camt053::{
    parse_camt053, CamtBalance, CamtDirection, CamtEntry, CamtMappingRule, CamtSkippedEntry,
    CamtStatement,
};
pub use csv_stmt::{
    annotate_csv_events_with_open_invoices, annotate_csv_events_with_payroll, check_csv_vat_rates,
    csv_statement_rows, decode_csv_bytes, detect_delimiter, inspect_csv_bytes, inspect_csv_str,
    mark_csv_duplicates, parse_csv_amount, parse_csv_date, parse_csv_records,
    parse_csv_statement_bytes, parse_csv_statement_str, parse_delimiter_spec, resolve_column_spec,
    suggest_accounts_from_history, CsvColumnMapping, CsvEntry, CsvImportDefaults, CsvInspection,
    CsvSkippedRow, CsvStagingEvent, CsvStatement, HistorySuggestions, HistoryVoucher,
};
pub use error::ImportError;
pub use tlk::{
    decode_tlk_bytes, parse_tlk_bytes, parse_tlk_str, TlkAccount, TlkDocument, TlkDraftPlan,
    TlkEntryLine, TlkImportOptions, TlkLedger, TlkReviewAction, TlkReviewItem, TlkReviewPlan,
    TlkReviewStatus, TlkSkippedDocument, TlkSortOrder, TLK_OPENING_REFERENCE,
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use encoding_rs::WINDOWS_1252;
    use kirja_core::{Invoice, Side, VatCode, VatDirection, VoucherDraft};
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn camt_drafts(stmt: &CamtStatement, rules: &[CamtMappingRule]) -> Vec<VoucherDraft> {
        stmt.to_staging_events("1910", "2990", rules)
            .iter()
            .map(|ev| ev.to_voucher_draft("fy-1", "PA", &[]).unwrap())
            .collect()
    }

    fn match_invoice(events: &mut [CsvStagingEvent], invoice: &Invoice) -> usize {
        let invoices = std::slice::from_ref(invoice);
        annotate_csv_events_with_open_invoices(events, invoices, &[], "2939")
    }

    #[test]
    fn parses_windows_1252_tappio_tlk_with_finnish_characters() {
        let tlk_utf8 = r#"
(identity "Tappio"
 version "versio 0.22"
 finances
 (fiscal-year
   "Koodikerho ry — Tilikausi 2025"
   (date 2025 1 1)
   (date 2025 12 31)
   (
     (title 0 "VASTAAVAA")
     (asset "1910" "Pankkitili (OP)" (money 100000))
     (equity "2010" "Oma pääoma" (money -100000))
     (income "3500" "Jäsenmaksut")
     (expense "7100" "Kokous- ja tarjoilukulut" (vat 14))
   )
   (
     (document 1 (date 2025 2 14) "Jäsenmaksut kevät (Åbo & Hämeenlinna)"
       (entry "1910" (money 25000))
       (entry "3500" (money -25000)))
     (document 2 (date 2025 3 10) "Vuosikokouksen pullat & kahvit"
       (entry "7100" (money 4250))
       (entry "1910" (money -4250)))
   )))
"#;
        // Encode to genuine legacy Windows-1252 bytes!
        let (win1252_bytes, _, had_unmappable) = WINDOWS_1252.encode(tlk_utf8);
        assert!(!had_unmappable);
        // Verify raw bytes are NOT valid UTF-8 (ä = 0xE4 in Windows-1252)
        assert!(std::str::from_utf8(&win1252_bytes).is_err());

        let parsed = parse_tlk_bytes(&win1252_bytes).expect("parse legacy Windows-1252 .tlk");
        assert_eq!(parsed.title, "Koodikerho ry — Tilikausi 2025");
        assert_eq!(
            parsed.start_date,
            NaiveDate::from_ymd_opt(2025, 1, 1).unwrap()
        );
        assert_eq!(parsed.accounts.len(), 5);
        assert_eq!(parsed.accounts[2].name, "Oma pääoma");
        assert_eq!(parsed.accounts[4].vat_code.as_deref(), Some("OSTO14"));
        assert_eq!(parsed.documents.len(), 2);
        assert_eq!(
            parsed.documents[0].description,
            "Jäsenmaksut kevät (Åbo & Hämeenlinna)"
        );
        assert_eq!(parsed.documents[0].lines[0].side, Side::Debit);
        assert_eq!(parsed.documents[0].lines[0].amount, dec("250.00"));
        assert_eq!(parsed.documents[1].lines[1].side, Side::Credit);
        assert_eq!(parsed.documents[1].lines[1].amount, dec("42.50"));

        // Opening balance + 2 documents -> 3 voucher drafts
        let drafts = parsed.to_voucher_drafts("fy-1", "MU");
        assert_eq!(drafts.len(), 3);
        assert_eq!(drafts[0].series_code, "TP");
    }

    #[test]
    fn parses_authentic_tappio_022_account_map_tree_and_events() {
        let tlk_utf8 = r#"
(identity "Tappio" version "versio 0.22" finances
  (fiscal-year "Esimerkki Oy 2025" (date 2025 1 1) (date 2025 12 31)
    (account-map
      (account -1 "Vastaavaa" (
        (account -1 "Vaihtuvat vastaavat" (
          (account -1 "Rahat ja pankkisaamiset" (
            (account 1931 "Transferwise" ())
          ))
        ))
      ))
      (account -1 "Vastattavaa" (
        (account -1 "Oma pääoma" (
          (account -1 "Peruspääoma" (
            (account 2010 "Osakepääoma" ())
          ))
        ))
      ))
      (account -1 "TULOS" (
        (account -1 "Materiaalit ja palvelut" (
          (account 4000 "Ostot alv 24%" ((account 4030 "Hosting purchases" ())) (vat purchase 2400))
        ))
        (account -1 "Rahoitustuotot ja -kulut" (
          (account -1 "Muut korko- ja rahoitustuotot" (
            (account 8100 "Muut korko- ja rahoitustuotot" ())
          ))
        ))
      ))
    )
    (
      (event 0 (date 2025 1 1) "alkusaldot" ((1931 (money 40329)) (2010 (money -40329))))
      (event 1 (date 2025 1 7) "cashback" ((1931 (money 14)) (8100 (money -14))))
      (event 2 (date 2025 1 31) "Cloudflare domains" ((4030 (money 1855)) (1931 (money -1855))))
    )
  ))
"#;
        let (win1252, _, _) = WINDOWS_1252.encode(tlk_utf8);
        let parsed = parse_tlk_bytes(&win1252).expect("parse authentic Tappio 0.22 .tlk");
        assert_eq!(parsed.title, "Esimerkki Oy 2025");
        let acc_1931 = parsed.accounts.iter().find(|a| a.code == "1931").unwrap();
        assert_eq!(acc_1931.account_type, kirja_core::AccountType::Asset);
        assert_eq!(acc_1931.report_group, kirja_core::ReportGroup::CashAndBank);
        assert!(!acc_1931.is_heading);

        let acc_2010 = parsed.accounts.iter().find(|a| a.code == "2010").unwrap();
        assert_eq!(acc_2010.account_type, kirja_core::AccountType::Equity);

        let acc_4000 = parsed.accounts.iter().find(|a| a.code == "4000").unwrap();
        assert_eq!(acc_4000.vat_code.as_deref(), Some("OSTO24"));

        let acc_4030 = parsed.accounts.iter().find(|a| a.code == "4030").unwrap();
        assert_eq!(acc_4030.parent_code.as_deref(), Some("4000"));
        assert_eq!(acc_4030.account_type, kirja_core::AccountType::Expense);

        let acc_8100 = parsed.accounts.iter().find(|a| a.code == "8100").unwrap();
        assert_eq!(acc_8100.account_type, kirja_core::AccountType::Revenue);

        assert_eq!(parsed.documents.len(), 3);
        let drafts = parsed.to_voucher_drafts("fy-2025", "MU");
        assert_eq!(drafts.len(), 3);
        assert_eq!(drafts[0].series_code, "TP"); // alkusaldot (event 0)
        assert_eq!(drafts[1].series_code, "MU");
        assert_eq!(drafts[2].lines[0].amount, dec("18.55"));
    }

    #[test]
    fn parses_finnish_bank_camt053_xml_and_builds_vouchers() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02">
  <BkToCstmrStmt>
    <GrpHdr>
      <MsgId>OP-2026-01-31-001</MsgId>
    </GrpHdr>
    <Stmt>
      <Id>STMT-2026-01</Id>
      <Acct>
        <Id><IBAN>FI2112345600000785</IBAN></Id>
        <Ccy>EUR</Ccy>
        <Ownr><Nm>Esimerkki Oy</Nm></Ownr>
      </Acct>
      <Bal>
        <Tp><CdOrPrtry><Cd>OPBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="EUR">10000.00</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <Dt><Dt>2026-01-01</Dt></Dt>
      </Bal>
      <Bal>
        <Tp><CdOrPrtry><Cd>CLBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="EUR">11155.50</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <Dt><Dt>2026-01-31</Dt></Dt>
      </Bal>
      <Ntry>
        <Amt Ccy="EUR">1255.00</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <Sts>BOOK</Sts>
        <BookgDt><Dt>2026-01-12</Dt></BookgDt>
        <ValDt><Dt>2026-01-12</Dt></ValDt>
        <AcctSvcrRef>20260112-0001</AcctSvcrRef>
        <NtryDtls>
          <TxDtls>
            <RltdPties>
              <Dbtr><Nm>Asiakas Ab</Nm></Dbtr>
              <DbtrAcct><Id><IBAN>FI4950009420028730</IBAN></Id></DbtrAcct>
            </RltdPties>
            <RmtInf>
              <Strd>
                <CdtrRefInf>
                  <Ref>RF18539007547034</Ref>
                </CdtrRefInf>
              </Strd>
            </RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
      <Ntry>
        <Amt Ccy="EUR">99.50</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <Sts>BOOK</Sts>
        <BookgDt><Dt>2026-01-20</Dt></BookgDt>
        <NtryDtls>
          <TxDtls>
            <RltdPties>
              <Cdtr><Nm>Elisa Oyj</Nm></Cdtr>
            </RltdPties>
            <RmtInf>
              <Ustrd>Yritysliittymä tammikuu 2026</Ustrd>
            </RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
    </Stmt>
  </BkToCstmrStmt>
</Document>"#;

        let stmt = parse_camt053(xml).expect("parse camt.053");
        assert_eq!(stmt.account_iban.as_deref(), Some("FI2112345600000785"));
        assert_eq!(
            stmt.opening_balance.as_ref().unwrap().amount,
            dec("10000.00")
        );
        assert_eq!(
            stmt.closing_balance.as_ref().unwrap().amount,
            dec("11155.50")
        );
        assert_eq!(stmt.entries.len(), 2);

        assert_eq!(stmt.entries[0].direction, Some(CamtDirection::Crdt));
        assert_eq!(
            stmt.entries[0].counterparty_name.as_deref(),
            Some("Asiakas Ab")
        );
        assert_eq!(
            stmt.entries[0].reference_number.as_deref(),
            Some("RF18539007547034")
        );

        assert_eq!(stmt.entries[1].direction, Some(CamtDirection::Dbit));
        assert_eq!(
            stmt.entries[1].counterparty_name.as_deref(),
            Some("Elisa Oyj")
        );

        let rules = vec![CamtMappingRule {
            keyword: "elisa".into(),
            contra_account: "8560".into(),
        }];
        let drafts = camt_drafts(&stmt, &rules);
        assert_eq!(drafts.len(), 2);
        // Incoming payment -> Debit 1910, Credit 2990
        assert_eq!(drafts[0].lines[0].account_code, "1910");
        assert_eq!(drafts[0].lines[0].side, Side::Debit);
        assert_eq!(drafts[0].lines[1].account_code, "2990");
        // Outgoing Elisa invoice matched by rule -> Debit 8560, Credit 1910
        assert_eq!(drafts[1].lines[0].account_code, "8560");
        assert_eq!(drafts[1].lines[0].side, Side::Debit);
        assert_eq!(drafts[1].lines[1].account_code, "1910");
        assert_eq!(drafts[1].lines[1].side, Side::Credit);
    }

    #[test]
    fn inspects_and_parses_op_windows1252_csv_with_vat_staging() {
        let op_csv = concat!(
            "Kirjauspäivä;Arvopäivä;Määrä EUROA;Laji;Selitys;Saaja/Maksaja;Saajan tilinumero;Viite;Viesti;Arkistointitunnus\r\n",
            "15.01.2026;15.01.2026;+1 255,00;710;TILISIIRTO;Asiakas Åbo Oy;FI4950009420028730;RF18539007547034;Konsultointilasku #10;202601150001\r\n",
            "20.01.2026;20.01.2026;-251,00;721;KORTTIOSTO;Pilvipalvelu Häme Oy;;123456;Tammikuun pilvipalvelut;202601200002\r\n",
            "31.01.2026;31.01.2026;0,00;999;ILMOITUS;Osuuspankki;;;Saldotieto;\r\n",
        );

        let (win1252, _, had_unmappable) = WINDOWS_1252.encode(op_csv);
        assert!(!had_unmappable);
        assert!(std::str::from_utf8(&win1252).is_err());

        let inspection = inspect_csv_bytes(&win1252, None, true).expect("inspect OP CSV");
        assert_eq!(inspection.delimiter, ';');
        assert_eq!(inspection.encoding, "Windows-1252");
        assert_eq!(inspection.total_rows, 3);
        assert_eq!(inspection.suggested_mapping.date_column, 0);
        assert_eq!(inspection.suggested_mapping.amount_column, Some(2));
        assert_eq!(
            inspection.suggested_mapping.transaction_type_column,
            Some(4)
        );
        assert_eq!(inspection.suggested_mapping.counterparty_column, Some(5));
        assert_eq!(inspection.suggested_mapping.reference_column, Some(7));
        assert_eq!(inspection.suggested_mapping.description_column, Some(8));

        let stmt = parse_csv_statement_bytes(&win1252, &inspection.suggested_mapping)
            .expect("parse OP CSV");
        assert_eq!(stmt.entries.len(), 2);
        assert_eq!(stmt.skipped_rows.len(), 1); // zero-amount row transparently skipped

        assert_eq!(
            stmt.entries[0].entry_date,
            NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()
        );
        assert_eq!(stmt.entries[0].amount, dec("1255.00"));
        assert_eq!(stmt.entries[0].direction, CamtDirection::Crdt);
        assert_eq!(
            stmt.entries[0].counterparty_name.as_deref(),
            Some("Asiakas Åbo Oy")
        );
        assert_eq!(
            stmt.entries[0].reference_number.as_deref(),
            Some("RF18539007547034")
        );

        assert_eq!(stmt.entries[1].amount, dec("251.00"));
        assert_eq!(stmt.entries[1].direction, CamtDirection::Dbit);
        assert_eq!(
            stmt.entries[1].counterparty_name.as_deref(),
            Some("Pilvipalvelu Häme Oy")
        );

        let defaults = CsvImportDefaults {
            bank_account: "1910".into(),
            credit_account: "3000".into(),
            debit_account: "4000".into(),
            vat_debit_account: "1763".into(),
            vat_credit_account: "2939".into(),
            default_vat_rate: dec("25.5"),
            rules: vec![CamtMappingRule {
                keyword: "pilvipalvelu".into(),
                contra_account: "7750".into(),
            }],
        };

        let events = stmt.to_staging_events(&defaults);
        assert_eq!(events.len(), 2);

        let vat_codes = vec![
            kirja_core::VatCode {
                code: "ALV255".into(),
                description: "Myynti 25.5%".into(),
                rate: dec("25.5"),
                direction: kirja_core::VatDirection::Sales,
                vat_account_code: Some("2939".into()),
                is_active: true,
            },
            kirja_core::VatCode {
                code: "OSTO255".into(),
                description: "Osto 25.5%".into(),
                rate: dec("25.5"),
                direction: kirja_core::VatDirection::Purchase,
                vat_account_code: Some("1763".into()),
                is_active: true,
            },
        ];

        // The invoice may have a code that is no longer in use: the one in use is taken.
        let mut with_retired = vat_codes.clone();
        with_retired.push(kirja_core::VatCode {
            code: "MYYNTI255".into(),
            is_active: false,
            ..vat_codes[0].clone()
        });
        let csv = "Kirjauspäivä;Määrä EUROA;Saaja/Maksaja\n04.05.2026;125,50;Asiakas Oy\n";
        let mapping = inspect_csv_bytes(csv.as_bytes(), None, true)
            .unwrap()
            .suggested_mapping;
        let mut csv = parse_csv_statement_bytes(csv.as_bytes(), &mapping)
            .unwrap()
            .to_staging_events(&CsvImportDefaults::default());
        csv[0].vat_rate = dec("25.5");
        for code in ["MYYNTI255", "ALV255"] {
            csv[0].vat_code = Some(code.into());
            let draft = csv[0]
                .to_voucher_draft("fy-1", "PA", &with_retired)
                .unwrap();
            assert_eq!(draft.lines[1].vat_code.as_deref(), Some("ALV255"));
        }

        // Incoming 1255.00 @ 25.5% => Debit 1910 1255.00, Credit 3000 1000.00 (ALV255), Credit 2939 255.00
        let d0 = events[0]
            .to_voucher_draft("fy-1", "PA", &vat_codes)
            .unwrap();
        assert_eq!(d0.lines.len(), 3);
        assert_eq!(d0.lines[0].account_code, "1910");
        assert_eq!(d0.lines[0].side, Side::Debit);
        assert_eq!(d0.lines[0].amount, dec("1255.00"));
        assert_eq!(d0.lines[1].account_code, "3000");
        assert_eq!(d0.lines[1].side, Side::Credit);
        assert_eq!(d0.lines[1].amount, dec("1000.00"));
        assert_eq!(d0.lines[1].vat_code.as_deref(), Some("ALV255"));
        assert_eq!(d0.lines[1].vat_amount, Some(dec("255.00")));
        assert_eq!(d0.lines[2].account_code, "2939");
        assert_eq!(d0.lines[2].side, Side::Credit);
        assert_eq!(d0.lines[2].amount, dec("255.00"));

        // Outgoing 251.00 @ 25.5% matched by rule to 7750 => Debit 7750 200.00 (OSTO255), Debit 1763 51.00, Credit 1910 251.00
        let d1 = events[1]
            .to_voucher_draft("fy-1", "PA", &vat_codes)
            .unwrap();
        assert_eq!(d1.lines.len(), 3);
        assert_eq!(d1.lines[0].account_code, "7750");
        assert_eq!(d1.lines[0].side, Side::Debit);
        assert_eq!(d1.lines[0].amount, dec("200.00"));
        assert_eq!(d1.lines[0].vat_code.as_deref(), Some("OSTO255"));
        assert_eq!(d1.lines[0].vat_amount, Some(dec("51.00")));
        assert_eq!(d1.lines[1].account_code, "1763");
        assert_eq!(d1.lines[1].side, Side::Debit);
        assert_eq!(d1.lines[1].amount, dec("51.00"));
        assert_eq!(d1.lines[2].account_code, "1910");
        assert_eq!(d1.lines[2].side, Side::Credit);
        let checker = kirja_core::VatChecker::new([], vat_codes.clone());
        for rate in ["25.5", "0"] {
            for cents in 1..500 {
                for mut event in events.clone() {
                    event.vat_rate = dec(rate);
                    event.gross_amount = kirja_core::from_cents(cents);
                    let draft = event.to_voucher_draft("fy-1", "PA", &vat_codes).unwrap();
                    assert_eq!(checker.warnings(&draft, None, None), [], "{draft:?}");
                }
            }
        }
        assert_eq!(d1.lines[2].amount, dec("251.00"));
    }

    #[test]
    fn parses_comma_delimited_csv_with_separate_debit_credit_and_custom_headers() {
        let csv = concat!(
            "\u{FEFF}BookingDate,Merchant,Note,Paid Out,Paid In,Ref\n",
            "2026-02-03,\"Acme, \"\"Cloud\"\" Inc.\",\"Server, hosting\",120.50,,INV-99\n",
            "2026-02-05,Client Ltd,Retainer,,\"1,500.00\",RF11\n",
        );

        let inspection = inspect_csv_bytes(csv.as_bytes(), None, true).expect("inspect comma CSV");
        assert_eq!(inspection.delimiter, ',');
        assert_eq!(inspection.encoding, "UTF-8");
        assert_eq!(inspection.headers[0], "BookingDate");

        // User explicitly selects headers by name
        let mapping = CsvColumnMapping {
            date_column: resolve_column_spec(&inspection.headers, "BookingDate").unwrap(),
            amount_column: None,
            debit_column: Some(resolve_column_spec(&inspection.headers, "Paid Out").unwrap()),
            credit_column: Some(resolve_column_spec(&inspection.headers, "Paid In").unwrap()),
            direction_column: None,
            counterparty_column: Some(
                resolve_column_spec(&inspection.headers, "Merchant").unwrap(),
            ),
            description_column: Some(resolve_column_spec(&inspection.headers, "Note").unwrap()),
            transaction_type_column: None,
            reference_column: Some(resolve_column_spec(&inspection.headers, "Ref").unwrap()),
            has_header: true,
            delimiter: Some(','),
        };

        let stmt = parse_csv_statement_bytes(csv.as_bytes(), &mapping).expect("parse custom CSV");
        assert_eq!(stmt.entries.len(), 2);
        assert_eq!(stmt.entries[0].direction, CamtDirection::Dbit);
        assert_eq!(stmt.entries[0].amount, dec("120.50"));
        assert_eq!(
            stmt.entries[0].counterparty_name.as_deref(),
            Some("Acme, \"Cloud\" Inc.")
        );
        assert_eq!(
            stmt.entries[0].description.as_deref(),
            Some("Server, hosting")
        );
        assert_eq!(stmt.entries[1].direction, CamtDirection::Crdt);
        assert_eq!(stmt.entries[1].amount, dec("1500.00"));
        assert_eq!(stmt.entries[1].reference_number.as_deref(), Some("RF11"));

        // Zero VAT -> clean 2-line vouchers
        let defaults = CsvImportDefaults::default();
        let events = stmt.to_staging_events(&defaults);
        let d0 = events[0].to_voucher_draft("fy-1", "PA", &[]).unwrap();
        assert_eq!(d0.lines.len(), 2);
        assert_eq!(d0.lines[0].side, Side::Debit);
        assert_eq!(d0.lines[0].account_code, "2990");
        assert_eq!(d0.lines[0].amount, dec("120.50"));
        assert_eq!(d0.lines[1].side, Side::Credit);
        assert_eq!(d0.lines[1].account_code, "1910");
        assert_eq!(d0.lines[1].amount, dec("120.50"));
    }

    #[test]
    fn parses_headerless_tab_delimited_csv_with_unicode_minus() {
        let tsv = "5.3.2026\t−42,90 €\tK-Market\tKahvit\n6.3.2026\t100.00 EUR\tAsiakas\tMaksu\n";
        let inspection = inspect_csv_bytes(tsv.as_bytes(), None, false).unwrap();
        assert_eq!(inspection.delimiter, '\t');
        assert_eq!(
            inspection.headers,
            vec!["Sarake 1", "Sarake 2", "Sarake 3", "Sarake 4"]
        );
        assert_eq!(inspection.suggested_mapping.date_column, 0);
        assert_eq!(inspection.suggested_mapping.amount_column, Some(1));

        let mut mapping = inspection.suggested_mapping;
        mapping.counterparty_column = Some(2);
        mapping.description_column = Some(3);

        let stmt = parse_csv_statement_bytes(tsv.as_bytes(), &mapping).unwrap();
        assert_eq!(stmt.entries.len(), 2);
        assert_eq!(
            stmt.entries[0].entry_date,
            NaiveDate::from_ymd_opt(2026, 3, 5).unwrap()
        );
        assert_eq!(stmt.entries[0].amount, dec("42.90"));
        assert_eq!(stmt.entries[0].direction, CamtDirection::Dbit);
        assert_eq!(stmt.entries[1].amount, dec("100.00"));
        assert_eq!(stmt.entries[1].direction, CamtDirection::Crdt);
    }

    #[test]
    fn rejects_excessive_nesting_in_tlk_and_camt() {
        let deep_tlk = format!("{}{}", "(".repeat(256), ")".repeat(256));
        assert!(matches!(
            parse_tlk_str(&deep_tlk),
            Err(ImportError::TlkSyntax { .. })
        ));

        let mut deep_xml = String::new();
        for _ in 0..200 {
            deep_xml.push_str("<a>");
        }
        for _ in 0..200 {
            deep_xml.push_str("</a>");
        }
        assert!(matches!(
            parse_camt053(&deep_xml),
            Err(ImportError::CamtXml(_))
        ));
    }

    #[test]
    fn reconciles_open_invoices_in_camt053_and_csv_imports() {
        use chrono::Utc;
        use kirja_core::{
            Invoice, InvoiceKind, InvoiceLine, InvoiceStatus, MatchConfidence, ReferenceFormat,
        };

        let open_inv = Invoice {
            id: "inv-1001".into(),
            fiscal_year_id: "fy-2026".into(),
            invoice_number: 1001,
            status: InvoiceStatus::Issued,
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
            issue_date: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            due_date: NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
            delivery_date: None,
            payment_terms_days: 14,
            late_interest_pct: None,
            our_reference: None,
            your_reference: None,
            reference_format: ReferenceFormat::Finnish,
            reference_number: "10016".into(),
            virtual_barcode: None,
            receivable_account_code: "1701".into(),
            notes: None,
            voucher_id: Some("v-sale-1".into()),
            staged_voucher_id: None,
            receipt_id: None,
            payment_voucher_id: None,
            subtotal_net: dec("100.00"),
            total_vat: dec("25.50"),
            total_gross: dec("125.50"),
            credited_gross: Decimal::ZERO,
            partial_payments: Vec::new(),
            partially_paid_gross: Decimal::ZERO,
            is_paid_twice: false,
            open_gross: dec("125.50"),
            credit_notes: Vec::new(),
            is_voucher_reversed: false,
            payments: Vec::new(),
            issued_at: Some(Utc::now()),
            paid_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            lines: vec![InvoiceLine {
                id: "il-1".into(),
                line_no: 1,
                description: "Konsultointi".into(),
                quantity: dec("1"),
                unit: "kpl".into(),
                unit_price_net: dec("100.00"),
                vat_code: Some("ALV255".into()),
                vat_rate: dec("25.5"),
                account_code: "3000".into(),
                line_net: dec("100.00"),
                line_vat: dec("25.50"),
                line_gross: dec("125.50"),
                reverse_charge: false,
                vat_reason: None,
            }],
        };

        // 1. CSV auto-matching with 20-digit zero-padded Finnish bank reference
        let csv = "Kirjauspäivä;Määrä EUROA;Saaja/Maksaja;Viite;Viesti\n\
                   10.04.2026;125,50;Asiakas Oy;00000000000000010016;Lasku\n\
                   11.04.2026;-49,90;Elisa Oyj;;Puhelin\n";
        let insp = inspect_csv_bytes(csv.as_bytes(), None, true).unwrap();
        let stmt = parse_csv_statement_bytes(csv.as_bytes(), &insp.suggested_mapping).unwrap();
        let mut events = stmt.to_staging_events(&CsvImportDefaults {
            bank_account: "1910".into(),
            credit_account: "3000".into(),
            debit_account: "4000".into(),
            default_vat_rate: dec("25.5"),
            ..Default::default()
        });

        let matched = match_invoice(&mut events, &open_inv);
        assert_eq!(matched, 1);
        assert_eq!(events[0].matched_invoice_id.as_deref(), Some("inv-1001"));
        assert_eq!(
            events[0].matched_invoice_confidence,
            Some(MatchConfidence::Exact)
        );
        // Accrual invoice routes to 1701 with 0% VAT (no double-counting!)
        assert_eq!(events[0].source_account, "1701");
        assert_eq!(events[0].target_account, "1910");
        assert_eq!(events[0].vat_rate, Decimal::ZERO);
        assert!(events[1].matched_invoice_id.is_none());

        // The invoice paid twice, and with another amount: only the first payment gets it.
        let mut twice = stmt.to_staging_events(&CsvImportDefaults::default());
        twice.truncate(1);
        for (row_number, amount) in [(7, "125.50"), (8, "20.00")] {
            let mut again = twice[0].clone();
            again.row_number = row_number;
            again.gross_amount = dec(amount);
            twice.push(again);
        }
        assert_eq!(match_invoice(&mut twice, &open_inv), 1);
        let first = twice[0].row_number;
        let found: Vec<_> = twice.iter().map(|ev| ev.same_payment_as).collect();
        assert_eq!(found, [None, Some(first), None]);
        assert!(twice[1].matched_invoice_id.is_none());

        // 2. CAMT.053 auto-matching with RF-wrapped reference cross-matching domestic ref 10016
        let rf_ref = kirja_core::compute_rf_reference("10016").unwrap();
        let camt_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02">
  <BkToCstmrStmt><Stmt>
    <Ntry>
      <Amt Ccy="EUR">125.50</Amt>
      <CdtDbtInd>CRDT</CdtDbtInd>
      <Sts>BOOK</Sts>
      <BookgDt><Dt>2026-04-10</Dt></BookgDt>
      <NtryDtls><TxDtls>
        <RltdPties><Dbtr><Nm>Asiakas Oy</Nm></Dbtr></RltdPties>
        <RmtInf><Strd><CdtrRefInf><Ref>{rf_ref}</Ref></CdtrRefInf></Strd></RmtInf>
      </TxDtls></NtryDtls>
    </Ntry>
  </Stmt></BkToCstmrStmt>
</Document>"#
        );
        let camt = parse_camt053(&camt_xml).unwrap();
        let mut events = camt.to_staging_events("1910", "2990", &[]);
        assert_eq!(match_invoice(&mut events, &open_inv), 1);
        let m = events[0].invoice_match.as_ref().expect("matched invoice");
        assert_eq!(m.confidence, MatchConfidence::Exact);
        assert_eq!(m.invoice_id, "inv-1001");
        let draft = events[0].to_voucher_draft("fy-2026", "PA", &[]).unwrap();
        assert_eq!(draft.lines[0].account_code, "1910");
        assert_eq!(draft.lines[1].account_code, "1701");

        // 3. After a partial credit of 25.50 the full amount no longer matches, and 100.00 does.
        let mut note = open_inv.clone();
        note.id = "inv-1002".into();
        note.kind = InvoiceKind::CreditNote;
        note.credits_invoice_id = Some(open_inv.id.clone());
        note.lines[0].line_net = dec("20.32");
        note.lines[0].line_vat = dec("5.18");
        note.lines[0].line_gross = dec("25.50");
        note.subtotal_net = dec("20.32");
        note.total_vat = dec("5.18");
        note.total_gross = dec("25.50");
        let mut credited = open_inv.clone();
        credited.derive_status(vec![note]).unwrap();
        // Both formats must give the same match and the same postings.
        let match_row = |inv: &Invoice, amount: &str| {
            let xml = camt_xml.replace("125.50", amount);
            let mut camt = parse_camt053(&xml)
                .unwrap()
                .to_staging_events(" 1910 ", "2990", &[]);
            let csv = csv.replace("125,50", &amount.replace('.', ","));
            let mut csv = parse_csv_statement_bytes(csv.as_bytes(), &insp.suggested_mapping)
                .unwrap()
                .to_staging_events(&CsvImportDefaults {
                    bank_account: " 1910 ".into(),
                    ..Default::default()
                });
            match_invoice(&mut camt, inv);
            match_invoice(&mut csv, inv);
            let (camt, csv) = (camt.remove(0), csv.remove(0));
            let draft = csv.to_voucher_draft("fy-2026", "PA", &[]).unwrap();
            assert_eq!(csv.invoice_match, camt.invoice_match);
            assert_eq!(csv.match_note, camt.match_note);
            let mut camt_draft = camt.to_voucher_draft("fy-2026", "PA", &[]).unwrap();
            if csv.matched_invoice_id.is_none() {
                // The reference is as on the statement.
                camt_draft.reference = draft.reference.clone();
            }
            assert_eq!(camt_draft, draft);
            (csv, draft)
        };
        let (ev, draft) = match_row(&credited, "125.50");
        let m = ev.invoice_match.unwrap();
        assert_eq!(m.confidence, MatchConfidence::ReferenceAmountMismatch);
        assert_eq!(m.amount_difference, dec("25.50"));
        assert!(ev.matched_invoice_id.is_none());
        assert_eq!(draft.lines[1].account_code, "1701");
        let (ev, draft) = match_row(&credited, "100.00");
        assert_eq!(ev.matched_invoice_confidence, Some(MatchConfidence::Exact));
        assert_eq!(ev.matched_invoice_id.as_deref(), Some("inv-1001"));
        assert_eq!(draft.reference.as_deref(), Some("10016"));
        assert_eq!(draft.lines[1].amount, dec("100.00"));

        // 4. An unbooked invoice with a booked credit note needs more lines than a row has.
        credited.voucher_id = None;
        let (ev, draft) = match_row(&credited, "100.00");
        assert!(ev.needs_invoice_lines && ev.matched_invoice_id.is_some());
        assert_eq!(ev.source_account, "2990");
        assert_eq!(draft.lines[0].amount, dec("100.00"));
        assert_eq!(draft.lines.last().unwrap().account_code, "1701");
        credited.credit_notes[0].voucher_id = None;
        let (ev, _) = match_row(&credited, "100.00");
        assert!(!ev.needs_invoice_lines);
        assert_eq!(ev.matched_invoice_basis, Some(credited.payment_basis()));

        // 5. So does a booked invoice with a credit note that is not booked.
        credited.voucher_id = open_inv.voucher_id.clone();
        let (ev, draft) = match_row(&credited, "100.00");
        assert!(ev.needs_invoice_lines && ev.matched_invoice_id.is_some());
        assert_eq!(draft.lines[1].amount, dec("125.50"));
        assert_eq!(draft.lines[2].vat_amount, Some(dec("-5.18")));
        // The lines hold only for this payment.
        let mut other = ev;
        other.gross_amount = dec("99.00");
        assert!(other.to_voucher_draft("fy-2026", "PA", &[]).is_err());

        // The sale is already on the bank account. The match is kept, so that the ledger refuses it.
        let mut to_bank = open_inv.clone();
        to_bank.receivable_account_code = "1910".into();
        let (ev, draft) = match_row(&to_bank, "125.50");
        assert!(ev.matched_invoice_id.is_some());
        assert!(draft.lines.iter().all(|l| l.account_code == "1910"));

        // Also when the row has not got the lines that it needs.
        credited.receivable_account_code = "1910".into();
        let (ev, _) = match_row(&credited, "100.00");
        assert!(ev.needs_invoice_lines && ev.matched_invoice_id.is_some());
        assert!(ev.matched_invoice_lines.is_none());

        // 6. The fields of the row are enough for one account, VAT rate and VAT code.
        let mut unbooked = open_inv.clone();
        unbooked.voucher_id = None;
        let mut second = unbooked.lines[0].clone();
        unbooked.lines[0].line_net = dec("50.00");
        unbooked.lines[0].line_vat = dec("12.75");
        second.line_net = dec("50.00");
        second.line_vat = dec("12.75");
        unbooked.lines.push(second);
        let (ev, _) = match_row(&unbooked, "125.50");
        assert!(!ev.needs_invoice_lines);
        assert_eq!(ev.vat_code.as_deref(), Some("ALV255"));
        let change_line: [fn(&mut kirja_core::InvoiceLine); 3] = [
            |l| l.vat_rate = Decimal::from(10),
            |l| l.account_code = "3100".into(),
            |l| l.vat_code = None,
        ];
        for change in change_line {
            let mut mixed = unbooked.clone();
            change(&mut mixed.lines[1]);
            let (ev, draft) = match_row(&mixed, "125.50");
            assert!(ev.needs_invoice_lines && ev.matched_invoice_id.is_some());
            assert_eq!(ev.vat_rate, Decimal::ZERO);
            assert_eq!(draft.lines[1].amount, dec("50.00"));
            assert_eq!(draft.lines[2].amount, dec("50.00"));
        }

        // 7. A sale without VAT keeps its VAT code, also on another account that the user chose.
        for l in &mut unbooked.lines {
            l.vat_rate = Decimal::ZERO;
            l.vat_code = Some("ALV0".into());
            l.line_vat = Decimal::ZERO;
        }
        let (mut ev, draft) = match_row(&unbooked, "125.50");
        assert_eq!(draft.lines[1].vat_code.as_deref(), Some("ALV0"));
        ev.matched_invoice_lines = None;
        ev.source_account = "3100".into();
        let alv0 = VatCode {
            code: "ALV0".into(),
            description: String::new(),
            rate: Decimal::ZERO,
            direction: VatDirection::Sales,
            vat_account_code: None,
            is_active: true,
        };
        let draft = ev.to_voucher_draft("fy-2026", "PA", &[alv0]).unwrap();
        assert_eq!(draft.lines[1].account_code, "3100");
        assert_eq!(draft.lines[1].vat_code.as_deref(), Some("ALV0"));
        assert_eq!(draft.lines[1].vat_amount, Some(Decimal::ZERO));
    }

    #[test]
    fn tlk_plan_sorts_chronologically_and_reports_skipped_events_and_warnings() {
        let tlk = r#"
(identity "Tappio" version "versio 0.22" finances
  (fiscal-year "Kiila ry 2026" (date 2026 1 1) (date 2026 12 31)
    (account-map
      (account -1 "Vastaavaa" (
        (account -1 "Rahat ja pankkisaamiset" ((account 1910 "Pankkitili" ())))
      ))
      (account -1 "Vastattavaa" (
        (account -1 "Oma pääoma" ((account 2010 "Oma pääoma" ())))
        (account -1 "Lyhytaikainen vieras pääoma" ((account 2871 "Ostovelat 1" ())))
      ))
      (account -1 "TULOS" (
        (account -1 "Materiaalit ja palvelut" ((account 4036 "Kiilan äänipäivät -kulut" ())))
      ))
    )
    (
      (event 0 (date 2026 1 1) "alkusaldot" ((1910 (money 50000)) (2010 (money -50000))))
      (event 301 (date 2026 6 30) "Ronja suurkuvatuloste" ((4036 (money 12000)) (1910 (money -12000))))
      (event 302 (date 2026 7 2) "Heinäkuun kulu" ((4036 (money 3000)) (1910 (money -3000))))
      (event 303 (date 2026 7 3) "Tyhjä väliotsikko" ())
      (event 304 (date 2026 7 4) "Mitätöity nollatosite" ((4036 (money 0)) (1910 (money 0))))
      (event 305 (date 2026 7 5) "Yksirivinen luonnos" ((4036 (money 500))))
      (event 310 (date 2026 7 6) "Korjaus alkusaldoon keskellä vuotta" ((4036 (money 1000)) (1910 (money -1000))))
      (event 317 (date 2026 6 30) "KAP lasku Dafne" ((4036 (money 25000)) (2871 (money -25000))))
      (note "Tuntematon merkintä")
    )
  ))
"#;
        let parsed = parse_tlk_str(tlk).expect("parse TLK");
        assert_eq!(parsed.documents.len(), 8);
        assert_eq!(parsed.warnings.len(), 1);

        // 1. Default chronological order: TLK-301 and TLK-317 (both 2026-06-30) are adjacent,
        // before TLK-302 (2026-07-02), so assigned MU numbers stay strictly sequential by date!
        // 0-line (TLK-303) and 0,00 € (TLK-304) events are imported as 0-line memo vouchers;
        // only the 1-line unbalanced event (TLK-305) is skipped.
        let chrono_plan = parsed.plan_voucher_drafts("fy-2026", "MU", TlkImportOptions::default());
        assert_eq!(chrono_plan.total_documents, 8);
        assert_eq!(chrono_plan.drafts.len(), 7);
        assert_eq!(chrono_plan.skipped.len(), 1);
        assert_eq!(chrono_plan.warnings.len(), 1);

        let refs: Vec<&str> = chrono_plan
            .drafts
            .iter()
            .map(|d| d.reference.as_deref().unwrap())
            .collect();
        assert_eq!(
            refs,
            vec!["TLK-0", "TLK-301", "TLK-317", "TLK-302", "TLK-303", "TLK-304", "TLK-310"]
        );

        // Event 0 -> TP, mid-year event mentioning "alkusaldo" stays in MU!
        assert_eq!(chrono_plan.drafts[0].series_code, "TP");
        assert!(chrono_plan.drafts[4].lines.is_empty());
        assert!(chrono_plan.drafts[5].lines.is_empty());
        assert_eq!(chrono_plan.drafts[6].series_code, "MU");

        // Only the 1-line event is skipped and transparently recorded with its reason
        let skipped_nums: Vec<u64> = chrono_plan
            .skipped
            .iter()
            .map(|s| s.original_number)
            .collect();
        assert_eq!(skipped_nums, vec![305]);
        assert_eq!(chrono_plan.skipped[0].nonzero_line_count, 1);

        // 2. OriginalNumber order + single-series mode puts all events in MU ordered by TLK-#
        let orig_plan = parsed.plan_voucher_drafts(
            "fy-2026",
            "MU",
            TlkImportOptions {
                sort_order: TlkSortOrder::OriginalNumber,
                separate_opening_series: false,
            },
        );
        let orig_refs: Vec<&str> = orig_plan
            .drafts
            .iter()
            .map(|d| d.reference.as_deref().unwrap())
            .collect();
        assert_eq!(
            orig_refs,
            vec!["TLK-0", "TLK-301", "TLK-302", "TLK-303", "TLK-304", "TLK-310", "TLK-317"]
        );
        assert!(orig_plan.drafts.iter().all(|d| d.series_code == "MU"));
    }

    #[test]
    fn tlk_review_plan_includes_every_event_and_flags_non_committable_for_staging() {
        let tlk = r#"
(identity "Tappio" version "versio 0.22" finances
  (fiscal-year "Review Test 2026" (date 2026 1 1) (date 2026 12 31)
    (account-map
      (account -1 "Vastaavaa" (
        (account -1 "Rahat ja pankkisaamiset" ((account 1910 "Pankkitili" ())))
      ))
      (account -1 "TULOS" (
        (account -1 "Materiaalit ja palvelut" ((account 4000 "Ostot" ())))
      ))
    )
    (
      (event 1 (date 2026 2 10) "Valmis kirjaus" ((4000 (money 10000)) (1910 (money -10000))))
      (event 2 (date 2026 2 11) "Tyhjä otsikko" ())
      (event 3 (date 2026 2 12) "Nollatosite" ((4000 (money 0)) (1910 (money 0))))
      (event 4 (date 2026 2 13) "Yksirivinen" ((4000 (money 500))))
      (event 5 (date 2026 2 14) "Epätasapaino" ((4000 (money 1000)) (1910 (money -900))))
      (event 6 (date 2025 12 31) "Väärä tilikausi" ((4000 (money 1000)) (1910 (money -1000))))
      (event 7 (date 2026 2 15) "Tuntematon tili" ((9999 (money 1000)) (1910 (money -1000))))
    )
  ))
"#;
        let parsed = parse_tlk_str(tlk).expect("parse TLK");
        let review = parsed.build_review_plan("MU", TlkImportOptions::default());

        // ZERO items dropped — all 7 events appear in the review table.
        // Events 1 (balanced), 2 (0 lines), and 3 (all 0,00 € lines) are Ready to Commit;
        // events 4 (1 line), 5 (unbalanced), 6 (out-of-range date), 7 (unknown account) need attention.
        assert_eq!(review.total_documents, 7);
        assert_eq!(review.items.len(), 7);
        assert_eq!(review.ready_count, 3);
        assert_eq!(review.needs_attention_count, 4);

        // Chronological order puts event 6 (2025-12-31) first
        assert_eq!(review.items[0].original_number, Some(6));
        assert_eq!(review.items[0].status, TlkReviewStatus::NeedsAttention);
        assert_eq!(review.items[0].action, TlkReviewAction::StageDraft);
        assert!(review.items[0]
            .issue
            .as_deref()
            .unwrap()
            .contains("ulkopuolella"));

        // Event 1, 2 (0-line), and 3 (0,00 €) are Ready -> default action Commit
        for num in [1u64, 2, 3] {
            let ev = review
                .items
                .iter()
                .find(|i| i.original_number == Some(num))
                .unwrap();
            assert_eq!(ev.status, TlkReviewStatus::Ready);
            assert_eq!(ev.action, TlkReviewAction::Commit);
            assert!(ev.issue.is_none());
        }
        let ev1 = review
            .items
            .iter()
            .find(|i| i.original_number == Some(1))
            .unwrap();
        assert_eq!(ev1.total_debit, dec("100.00"));
        assert_eq!(ev1.total_credit, dec("100.00"));

        let ev2 = review
            .items
            .iter()
            .find(|i| i.original_number == Some(2))
            .unwrap();
        assert!(ev2.lines.is_empty());
        assert_eq!(ev2.total_debit, dec("0"));
        assert_eq!(ev2.total_credit, dec("0"));

        let ev3 = review
            .items
            .iter()
            .find(|i| i.original_number == Some(3))
            .unwrap();
        assert!(ev3.lines.is_empty());
        assert_eq!(ev3.zero_line_count, 2);

        // Truly non-committable events (1-line, unbalanced, unknown account) default to StageDraft
        for num in [4u64, 5, 7] {
            let item = review
                .items
                .iter()
                .find(|i| i.original_number == Some(num))
                .unwrap();
            assert_eq!(item.status, TlkReviewStatus::NeedsAttention);
            assert_eq!(item.action, TlkReviewAction::StageDraft);
            assert!(
                item.issue.is_some(),
                "event {num} should have diagnostic issue"
            );
        }
    }

    fn camt_with_entries(entries: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt>
<Stmt><Id>S1</Id><Acct><Id><IBAN>FI2112345600000785</IBAN></Id><Ccy>EUR</Ccy></Acct>
{entries}
</Stmt></BkToCstmrStmt></Document>"#
        )
    }

    fn camt_entry(amount: &str, ccy: &str) -> String {
        format!(
            r#"<Ntry><Amt Ccy="{ccy}">{amount}</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-03-10</Dt></BookgDt><NtryRef>R-{amount}</NtryRef></Ntry>"#
        )
    }

    #[test]
    fn camt_skips_foreign_currency_and_invalid_eur_amounts_with_reasons() {
        let xml = camt_with_entries(&format!(
            "{}{}{}{}",
            camt_entry("100.00", "EUR"),
            camt_entry("1000.00", "USD"),
            camt_entry("1.005", "EUR"),
            camt_entry("1000000000000.00", "EUR"),
        ));
        let stmt = parse_camt053(&xml).unwrap();
        assert_eq!(stmt.entries.len(), 4);

        let drafts = camt_drafts(&stmt, &[]);
        assert_eq!(drafts.len(), 1, "only the plain EUR entry may be booked");
        assert_eq!(drafts[0].lines[0].amount, dec("100.00"));

        let skipped = stmt.skipped_entries();
        assert_eq!(
            skipped.iter().map(|s| s.index).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(skipped[0].reason, "valuutta on 'USD', ei EUR");
    }

    #[test]
    fn camt_rejects_exponent_amounts_truncated_files_and_mixed_accounts() {
        for bad in ["1e28", "5E3", "1_000"] {
            let xml = camt_with_entries(&camt_entry(bad, "EUR"));
            assert!(
                matches!(parse_camt053(&xml), Err(ImportError::InvalidDecimal(_))),
                "amount '{bad}' must be rejected"
            );
        }

        let full = camt_with_entries(&camt_entry("10.00", "EUR"));
        let truncated = &full[..full.find("</Stmt>").unwrap()];
        assert!(matches!(
            parse_camt053(truncated),
            Err(ImportError::CamtXml(_))
        ));

        let mixed = full.replace(
            "</Stmt>",
            "</Stmt><Stmt><Id>S2</Id><Acct><Id><IBAN>FI4950009420028730</IBAN></Id></Acct></Stmt>",
        );
        assert!(matches!(
            parse_camt053(&mixed),
            Err(ImportError::CamtXml(_))
        ));
    }

    #[test]
    fn csv_rejects_exponents_ambiguous_separators_and_oversized_tables() {
        for bad in [
            "1e28",
            "5E3",
            "1_000",
            "1,500",
            "1.500",
            "9999999999999999999999999999",
        ] {
            assert!(
                parse_csv_amount(bad).is_err(),
                "amount '{bad}' must be rejected"
            );
        }
        assert_eq!(parse_csv_amount("1 500,00").unwrap(), dec("1500.00"));
        assert_eq!(parse_csv_amount("1.500,5").unwrap(), dec("1500.50"));
        // Thousands separators are still accepted whenever the decimal separator is unambiguous.
        assert_eq!(parse_csv_amount("1.500,00").unwrap(), dec("1500.00"));
        assert_eq!(parse_csv_amount("1,500.00").unwrap(), dec("1500.00"));
        assert_eq!(
            parse_csv_amount("-1.234.567,89").unwrap(),
            dec("-1234567.89")
        );
        assert_eq!(parse_csv_amount("1.234.567").unwrap(), dec("1234567.00"));
        assert_eq!(parse_csv_amount("1 500").unwrap(), dec("1500.00"));
        assert_eq!(parse_csv_amount("-12,3").unwrap(), dec("-12.30"));

        let wide = ";".repeat(5_000);
        assert!(matches!(
            parse_csv_records(&wide, ';'),
            Err(ImportError::Csv(_))
        ));
    }

    #[test]
    fn csv_thousands_separators_must_make_groups_of_three() {
        for (ok, expected) in [
            ("1234567,89", "1234567.89"),
            ("1 234 567,89", "1234567.89"),
            ("1\u{a0}234\u{202f}567,89", "1234567.89"),
            ("1.234.567,89", "1234567.89"),
            ("1,234,567.89", "1234567.89"),
            ("1,234,567", "1234567.00"),
            ("1 234.56", "1234.56"),
            ("+1 234,56 €", "1234.56"),
            ("- 1 234,56", "-1234.56"),
            ("1 234,56 -", "-1234.56"),
            ("(12 345.60)", "-12345.60"),
            (",5", "0.50"),
        ] {
            assert_eq!(parse_csv_amount(ok).unwrap(), dec(expected), "{ok}");
        }
        for bad in [
            "12,34,56",
            "1.2.3",
            "1.234.56",
            "1234.567.890",
            "1.23,45",
            "1,2345.00",
            "12,34,567.89",
            ".234.567",
            "1..234,00",
            "1 23,45",
            "1 2 3",
            "1234 567,00",
            "1 234.567,89",
            "1,234.567,89",
            "1.234,567.89",
            "1 234,5 6",
        ] {
            assert!(parse_csv_amount(bad).is_err(), "'{bad}' must be rejected");
        }

        let info = inspect_csv_bytes(b"Pvm;Summa\n1.3.2026;5,00\n", None, true).unwrap();
        let csv = b"Pvm;Summa\n1.3.2026;5,00\n2.3.2026;12,34,56\n3.3.2026;1.2.3\n";
        let stmt = parse_csv_statement_bytes(csv, &info.suggested_mapping).unwrap();
        assert_eq!(stmt.entries.len(), 1);
        assert_eq!(stmt.skipped_rows.len(), 2);
    }

    #[test]
    fn camt_tells_about_entries_without_an_amount_or_a_direction() {
        let ok = camt_entry("100.00", "EUR");
        let xml = camt_with_entries(&format!(
            "{}{}{}{}<Ntry/>{ok}",
            ok.replace("CRDT", "XXXX"),
            ok.replace("<CdtDbtInd>CRDT</CdtDbtInd>", ""),
            ok.replace(r#"<Amt Ccy="EUR">100.00</Amt>"#, ""),
            ok.replace("100.00</Amt>", "</Amt>"),
        ));
        let stmt = parse_camt053(&xml).unwrap();
        let skipped: Vec<_> = stmt
            .skipped_entries()
            .into_iter()
            .map(|s| (s.index, s.reason))
            .collect();
        let direction = "tapahtuman suunta (CdtDbtInd) puuttuu tai ei kelpaa";
        let expected = [
            direction,
            direction,
            "summa puuttuu",
            "summa puuttuu",
            "summa puuttuu",
        ];
        assert_eq!(
            skipped,
            expected
                .map(String::from)
                .into_iter()
                .enumerate()
                .collect::<Vec<_>>()
        );
        let events = stmt.to_staging_events("1910", "2940", &[]);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].row_number, 6);
    }

    #[test]
    fn rule_keywords_ignore_the_case_of_finnish_letters() {
        let xml = camt_with_entries(&camt_entry("100.00", "EUR").replace(
            "</Ntry>",
            "<NtryDtls><TxDtls><RmtInf><Ustrd>SÄHKÖLASKU</Ustrd></RmtInf></TxDtls></NtryDtls></Ntry>",
        ));
        let rule = CamtMappingRule {
            keyword: "sähkö".into(),
            contra_account: "7300".into(),
        };
        let events = parse_camt053(&xml)
            .unwrap()
            .to_staging_events("1910", "2940", &[rule]);
        assert_eq!(events[0].source_account, "7300");
    }

    #[test]
    fn tlk_headings_mean_the_same_in_upper_case() {
        let tlk = r#"(identity "Tappio" version "versio 0.22" finances
  (fiscal-year "X" (date 2025 1 1) (date 2025 12 31) (account-map
    (account -1 "Vastaavaa" (
      (account -1 "Pysyvät vastaavat" ((account 1000 "Kone" ())))))
    (account -1 "Vastattavaa" (
      (account -1 "Oma pääoma" ((account 2010 "Osakepääoma" ())))
      (account -1 "Vieras pääoma" (
        (account -1 "Pitkäaikainen" ((account 2300 "Laina" ())))))))
    (account -1 "Tulos" (
      (account -1 "Henkilöstökulut" ((account 5000 "Palkat" ())))
      (account -1 "Välittömät verot" ((account 9900 "Tuloverot" ()))))))
  ()))"#;
        let groups = |text: &str| -> Vec<_> {
            let ledger = parse_tlk_str(text).unwrap();
            ledger
                .accounts
                .into_iter()
                .filter(|a| !a.is_heading)
                .map(|a| (a.code, a.account_type, a.report_group))
                .collect()
        };
        let mut upper = tlk.to_string();
        for heading in [
            "Vastaavaa",
            "Pysyvät vastaavat",
            "Vastattavaa",
            "Oma pääoma",
            "Vieras pääoma",
            "Pitkäaikainen",
            "Tulos",
            "Henkilöstökulut",
            "Välittömät verot",
        ] {
            let quoted = format!("\"{heading}\"");
            assert!(tlk.contains(&quoted), "{heading}");
            upper = upper.replace(&quoted, &quoted.to_uppercase());
        }
        use kirja_core::{AccountType, ReportGroup};
        let expected = [
            ("1000", AccountType::Asset, ReportGroup::FixedAssets),
            ("2010", AccountType::Equity, ReportGroup::Equity),
            (
                "2300",
                AccountType::Liability,
                ReportGroup::LongTermLiabilities,
            ),
            ("5000", AccountType::Expense, ReportGroup::PersonnelExpenses),
            ("9900", AccountType::Expense, ReportGroup::IncomeTaxes),
        ]
        .map(|(code, kind, group)| (code.to_string(), kind, group));
        assert_eq!(groups(tlk), expected);
        assert_eq!(groups(&upper), expected);
    }

    #[test]
    fn tlk_rejects_wrapped_dates_and_node_floods() {
        // 4294969322 == 2^32 + 2026: an `as i32` cast would accept it as year 2026.
        let wrapped = r#"(identity "Tappio" version "versio 0.22" finances (fiscal-year "X" (date 4294969322 1 1) (date 2026 12 31) (account-map) ()))"#;
        assert!(parse_tlk_str(wrapped).is_err());
        assert!(parse_tlk_str(&wrapped.replace("4294969322", "2026")).is_ok());

        let flood = format!("({})", "0 ".repeat(2_100_000));
        assert!(matches!(
            parse_tlk_str(&flood),
            Err(ImportError::TlkSyntax { .. })
        ));
    }

    #[test]
    fn csv_enforces_total_cell_limit() {
        // 2,005 rows x 1,001 columns = 2,007,005 cells > MAX_CSV_CELLS (2,000,000),
        // while staying under MAX_CSV_COLUMNS (1,024) and MAX_CSV_ROWS (500,000).
        let row = format!("{}\n", ";".repeat(1_000));
        let csv = row.repeat(2_005);
        assert!(matches!(
            parse_csv_records(&csv, ';'),
            Err(ImportError::Csv(_))
        ));
    }

    #[test]
    fn camt_enforces_text_buffer_limit_on_general_entity_refs() {
        // Each `&#128512;` resolves to 4 UTF-8 bytes; 263,000 of them exceed MAX_TEXT_BUF_BYTES (1 MiB).
        let refs = "&#128512;".repeat(263_000);
        let xml = format!(
            r#"<?xml version="1.0"?><Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Ntry><Amt Ccy="EUR">10.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><BookgDt><Dt>2026-01-01</Dt></BookgDt><NtryDtls><TxDtls><RmtInf><Ustrd>{refs}</Ustrd></RmtInf></TxDtls></NtryDtls></Ntry></Stmt></BkToCstmrStmt></Document>"#
        );
        assert!(matches!(parse_camt053(&xml), Err(ImportError::CamtXml(_))));
    }

    #[test]
    fn tlk_enforces_flat_account_limit() {
        let mut flat = String::from(
            r#"(identity "Tappio" version "versio 0.22" finances (fiscal-year "X" (date 2026 1 1) (date 2026 12 31) ("#,
        );
        for i in 0..20_005 {
            flat.push_str(&format!("(asset \"{i}\" \"Tili {i}\") "));
        }
        flat.push_str(") ()))");
        assert!(matches!(
            parse_tlk_str(&flat),
            Err(ImportError::TlkStructure(_))
        ));
    }

    #[test]
    fn a_payroll_payment_is_matched_when_the_bank_account_has_spaces() {
        use kirja_core::{Account, AccountType, ReportGroup, Voucher, VoucherLine};
        let dec = |s: &str| Decimal::from_str(s).unwrap();
        let account = |code: &str, account_type, report_group| Account {
            code: code.into(),
            name: code.into(),
            account_type,
            parent_code: None,
            is_heading: false,
            default_vat_code: None,
            report_group,
            is_active: true,
        };
        let accounts = [
            account(
                "2960",
                AccountType::Liability,
                ReportGroup::ShortTermLiabilities,
            ),
            account("5000", AccountType::Expense, ReportGroup::PersonnelExpenses),
        ];
        let line = |line_no: u32, account_code: &str, side| VoucherLine {
            id: format!("l{line_no}"),
            line_no,
            account_code: account_code.into(),
            side,
            amount: dec("2167.80"),
            description: None,
            vat_code: None,
            vat_rate: None,
            vat_amount: None,
        };
        let day = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
        let payroll = Voucher {
            id: "v1".into(),
            fiscal_year_id: "fy".into(),
            series_code: "MU".into(),
            voucher_number: 1,
            entry_date: day,
            description: "Palkat".into(),
            reference: None,
            corrects_voucher_id: None,
            committed_at: day.and_hms_opt(12, 0, 0).unwrap().and_utc(),
            lines: vec![line(1, "5000", Side::Debit), line(2, "2960", Side::Credit)],
        };
        let camt = parse_camt053(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02">
  <BkToCstmrStmt><Stmt><Ntry>
    <Amt Ccy="EUR">2167.80</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
    <BookgDt><Dt>2026-01-15</Dt></BookgDt>
  </Ntry></Stmt></BkToCstmrStmt>
</Document>"#,
        )
        .unwrap();
        let mut events = camt.to_staging_events(" 1910 ", "2990", &[]);
        let mut payables = kirja_core::PayrollPayables::new(&[payroll], &accounts);
        assert_eq!(
            annotate_csv_events_with_payroll(&mut events, &mut payables),
            1
        );
        let codes: Vec<_> = events[0]
            .to_voucher_draft("fy", "PA", &[])
            .unwrap()
            .lines
            .into_iter()
            .map(|l| l.account_code)
            .collect();
        assert_eq!(codes, ["2960", "1910"]);
    }

    #[test]
    fn skipped_csv_rows_have_short_texts_on_one_line() {
        let long = "q".repeat(20_000);
        let csv =
            format!("Päivä;Summa;Viesti\n\"{long}\na\";1,00;v\n01.03.2026;\"1\nz{long}\";v\n");
        let inspection = inspect_csv_bytes(csv.as_bytes(), None, true).unwrap();
        let stmt =
            parse_csv_statement_bytes(csv.as_bytes(), &inspection.suggested_mapping).unwrap();
        assert_eq!(stmt.skipped_rows.len(), 2);
        for skipped in &stmt.skipped_rows {
            for text in [&skipped.reason, &skipped.raw_preview] {
                assert!(
                    text.chars().count() <= 300 && !text.contains('\n'),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn statement_texts_are_on_one_line_and_not_too_long() {
        let long = "x".repeat(5_000);
        let csv = format!(
            "Pvm;Summa;Nimi;Viesti;Viite\n01.03.2026;-10,00;Kauppa;\"rivi 1\nrivi 2\u{1b}[2J\";123\n02.03.2026;-10,00;{long};{long};{long}\n"
        );
        let mapping = inspect_csv_str(&csv, "UTF-8", None, true)
            .unwrap()
            .suggested_mapping;
        let camt = |text: &str| {
            format!(
                r#"<Document><BkToCstmrStmt><Stmt><Ntry><Amt Ccy="EUR">10.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>BOOK</Sts>
<BookgDt><Dt>2026-03-01</Dt></BookgDt><NtryDtls><TxDtls><RltdPties><Cdtr><Nm>Kauppa</Nm></Cdtr></RltdPties>
<RmtInf><Ustrd>{text}</Ustrd><Ustrd>{text}</Ustrd></RmtInf></TxDtls></NtryDtls></Ntry></Stmt></BkToCstmrStmt></Document>"#
            )
        };
        let camt = |text: &str| {
            parse_camt053(&camt(text))
                .unwrap()
                .to_staging_events("1910", "2990", &[])
        };
        let events = parse_csv_statement_str(&csv, "UTF-8", &mapping)
            .unwrap()
            .to_staging_events(&CsvImportDefaults::default());
        assert_eq!(events[0].description, "Kauppa — rivi 1 rivi 2 [2J");
        assert_eq!(camt("a&#10;  b")[0].description, "Kauppa — a   b a   b");
        assert_eq!(events[1].reference.as_ref().unwrap().chars().count(), 200);
        for event in [&events[1], &camt(&long)[0]] {
            assert_eq!(event.description.chars().count(), 1_000);
            assert!(event.description.ends_with('…'));
            assert_eq!(event.statement_text, event.description);
        }
    }

    #[test]
    fn hidden_characters_in_amounts_and_codes_are_not_ignored() {
        let csv = "Pvm;Otto;Pano;Viesti\n01.03.2026;\"1\n00\";;a\n02.03.2026;;2,00;b\n";
        let mapping = inspect_csv_str(csv, "UTF-8", None, true)
            .unwrap()
            .suggested_mapping;
        assert!(mapping.debit_column.is_some());
        let stmt = parse_csv_statement_str(csv, "UTF-8", &mapping).unwrap();
        assert_eq!((stmt.entries.len(), stmt.skipped_rows.len()), (1, 1));

        let ok = camt_with_entries(&camt_entry("100.00", "EUR"));
        assert!(ok.contains("<Sts>BOOK</Sts>"));
        let amount = ok.replace("100.00</Amt>", "&#x202E;</Amt>");
        assert!(parse_camt053(&amount).is_err());
        let status = ok.replace("<Sts>BOOK</Sts>", "<Sts>&#x202E;</Sts>");
        let stmt = parse_camt053(&status).unwrap();
        assert_eq!(stmt.skipped_entries().len(), 1);
        // The currency of the account is not read as missing, which would mean euros.
        let currency = ok
            .replace("<Ccy>EUR</Ccy>", "<Ccy>&#x202E;</Ccy>")
            .replace(" Ccy=\"EUR\"", "");
        assert!(currency.contains("<Ccy>&#x202E;") && !currency.contains("EUR"));
        let stmt = parse_camt053(&currency).unwrap();
        assert!(stmt.skipped_entries()[0].reason.contains("valuutta"));
    }

    #[test]
    fn tappio_accounts_need_a_number_that_a_ledger_can_have() {
        let file = |account: &str| {
            format!(
                r#"(identity "Tappio" version "0.22" finances (fiscal-year "2025" (date 2025 1 1) (date 2025 12 31) ({account}) ()))"#
            )
        };
        let long = "1".repeat(17);
        for code in ["", long.as_str(), "19 10", "19\u{1b}[2J\n10", "tili#1"] {
            let flat = file(&format!(r#"(asset "{code}" "Pankki")"#));
            let err = parse_tlk_str(&flat).unwrap_err().to_string();
            assert!(
                err.contains("ei kelpaa") && !err.contains(['\u{1b}', '\n']),
                "{err}"
            );
            // In a tree, an account without a number is a heading.
            if !code.is_empty() {
                let tree = file(&format!(r#"account-map (account "{code}" "Pankki" ())"#));
                assert!(parse_tlk_str(&tree).is_err(), "{code:?}");
            }
        }
        let dotted = file(r#"(asset "19.10" "Pankki")"#);
        assert_eq!(parse_tlk_str(&dotted).unwrap().accounts[0].code, "19.10");
        let name =
            |n: usize| parse_tlk_str(&file(&format!(r#"(asset "1910" "{}")"#, "a".repeat(n))));
        assert_eq!(name(500).unwrap().accounts.len(), 1);
        assert!(name(501)
            .unwrap_err()
            .to_string()
            .contains("yli 500 merkkiä"));
    }

    #[test]
    fn long_tappio_texts_are_shortened_with_a_warning() {
        let long = "y".repeat(1_200);
        let ledger = parse_tlk_str(&format!(
            r#"(identity "Tappio" version "0.22" finances (fiscal-year "2025" (date 2025 1 1) (date 2025 12 31)
                 ((asset "1910" "Pankki") (income "3000" "Myynti"))
                 ((document 7 (date 2025 2 1) "{long}" (entry "1910" (money 100)) (entry "3000" (money -100) "{long}")))))"#
        ))
        .unwrap();
        assert_eq!(ledger.warnings.len(), 1);
        assert!(ledger.warnings[0].contains("#7"));
        let draft = &ledger.to_voucher_drafts("fy", "MU")[0];
        assert_eq!(draft.description.chars().count(), 1_000);
        assert_eq!(
            draft.lines[1].description.as_ref().unwrap().chars().count(),
            1_000
        );

        // Spaces around a text don't count.
        let padded = format!(" {} ", "y".repeat(1_000));
        let ledger = parse_tlk_str(&format!(
            r#"(identity "Tappio" version "0.22" finances (fiscal-year "2025" (date 2025 1 1) (date 2025 12 31)
                 ((asset "1910" "Pankki") (income "3000" "Myynti"))
                 ((document 7 (date 2025 2 1) "{padded}" (entry "1910" (money 100)) (entry "3000" (money -100) "{padded}")))))"#
        ))
        .unwrap();
        assert!(ledger.warnings.is_empty());
        let draft = &ledger.to_voucher_drafts("fy", "MU")[0];
        assert_eq!(draft.description, padded.trim());
        assert_eq!(draft.lines[1].description.as_deref(), Some(padded.trim()));
    }
}
