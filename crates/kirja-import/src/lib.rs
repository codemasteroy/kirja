//! Legacy Finnish Tappio `.tlk` (Windows-1252 S-expression) and ISO 20022 `CAMT.053` XML
//! bank statement parsers for `kirja`.

pub mod camt053;
pub mod error;
pub mod tlk;

pub use camt053::{
    parse_camt053, CamtBalance, CamtDirection, CamtEntry, CamtMappingRule, CamtStatement,
};
pub use error::ImportError;
pub use tlk::{
    decode_tlk_bytes, parse_tlk_bytes, parse_tlk_str, TlkAccount, TlkDocument, TlkEntryLine,
    TlkLedger,
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use encoding_rs::WINDOWS_1252;
    use kirja_core::Side;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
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

        assert_eq!(stmt.entries[0].direction, CamtDirection::Crdt);
        assert_eq!(
            stmt.entries[0].counterparty_name.as_deref(),
            Some("Asiakas Ab")
        );
        assert_eq!(
            stmt.entries[0].reference_number.as_deref(),
            Some("RF18539007547034")
        );

        assert_eq!(stmt.entries[1].direction, CamtDirection::Dbit);
        assert_eq!(
            stmt.entries[1].counterparty_name.as_deref(),
            Some("Elisa Oyj")
        );

        let rules = vec![CamtMappingRule {
            keyword: "elisa".into(),
            contra_account: "8560".into(),
        }];
        let drafts = stmt.to_voucher_drafts("fy-1", "PA", "1910", "2990", &rules);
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
}
