use std::str::FromStr;

use chrono::NaiveDate;
use kirja_core::{looks_like_payment_reference, normalize_eur, MAX_EUR_AMOUNT};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::csv_stmt::{statement_text, statement_value, StagedTransaction};
use crate::{CsvImportDefaults, CsvStagingEvent, ImportError};

/// Credit (`CRDT`, incoming money) or Debit (`DBIT`, outgoing money) indicator in ISO 20022 CAMT.053.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CamtDirection {
    Crdt,
    Dbit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtBalance {
    pub code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub direction: CamtDirection,
    pub date: Option<NaiveDate>,
}

/// A single booked bank transaction (`<Ntry>`) parsed from an ISO 20022 CAMT.053 statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtEntry {
    /// `None` if the file has no amount for the entry.
    #[serde(with = "rust_decimal::serde::str_option")]
    pub amount: Option<Decimal>,
    pub currency: String,
    /// `None` if the file doesn't tell it, or tells something else than `CRDT` or `DBIT`.
    pub direction: Option<CamtDirection>,
    pub status: Option<String>,
    pub booking_date: Option<NaiveDate>,
    pub value_date: Option<NaiveDate>,
    pub entry_reference: Option<String>,
    pub counterparty_name: Option<String>,
    pub counterparty_iban: Option<String>,
    /// Structured Finnish reference number (*viitenumero* or ISO `RF` creditor reference).
    pub reference_number: Option<String>,
    /// Unstructured remittance message (`<Ustrd>`).
    pub remittance_info: Option<String>,
}

/// Parsed ISO 20022 `CAMT.053` bank statement (`camt.053.001.02` through `camt.053.001.08`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtStatement {
    pub message_id: Option<String>,
    pub statement_id: Option<String>,
    pub account_iban: Option<String>,
    pub account_owner: Option<String>,
    pub currency: Option<String>,
    pub opening_balance: Option<CamtBalance>,
    pub closing_balance: Option<CamtBalance>,
    pub entries: Vec<CamtEntry>,
}

/// Optional rule to auto-classify CAMT.053 entries into specific contra accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtMappingRule {
    /// Case-insensitive substring matched against counterparty name, reference, or remittance info.
    pub keyword: String,
    pub contra_account: String,
}

/// A statement entry that is not turned into a voucher draft, with the reason why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CamtSkippedEntry {
    /// Zero-based position of the entry in [`CamtStatement::entries`].
    pub index: usize,
    pub entry_reference: Option<String>,
    pub reason: String,
}

impl CamtEntry {
    /// Why this entry must not be booked as a EUR voucher, or `None` when it is bookable.
    pub fn skip_reason(&self) -> Option<String> {
        if let Some(ref st) = self.status {
            if !st.eq_ignore_ascii_case("BOOK") {
                return Some(format!(
                    "tapahtumaa ei ole vielä kirjattu pankissa (tila '{st}')"
                ));
            }
        }
        // The ledger is EUR-only: booking a foreign-currency amount 1:1 as EUR would silently
        // misstate the bank account.
        if !self.currency.trim().eq_ignore_ascii_case("EUR") {
            return Some(format!("valuutta on '{}', ei EUR", self.currency.trim()));
        }
        let Some(amount) = self.amount else {
            return Some("summa puuttuu".into());
        };
        if self.direction.is_none() {
            return Some("tapahtuman suunta (CdtDbtInd) puuttuu tai ei kelpaa".into());
        }
        if amount <= Decimal::ZERO {
            return Some("summa ei ole suurempi kuin nolla".into());
        }
        if normalize_eur(amount).is_err() {
            return Some(format!(
                "summa {amount} ei kelpaa euroiksi (enintään 2 desimaalia, enintään {MAX_EUR_AMOUNT})"
            ));
        }
        if self.booking_date.or(self.value_date).is_none() {
            return Some("kirjauspäivä ja arvopäivä puuttuvat".into());
        }
        None
    }
}

impl CamtEntry {
    /// Reference of the voucher: the payment reference, or else the bank's own one. If that one could
    /// be taken for a payment reference, it says what it is, so that a later statement can tell.
    fn voucher_reference(&self) -> Option<String> {
        self.reference_number.clone().or_else(|| {
            let own = self.entry_reference.as_deref()?;
            Some(if looks_like_payment_reference(own) {
                format!("Arkistointitunnus {own}")
            } else {
                own.to_string()
            })
        })
    }

    /// Description of the voucher: the other party and the message.
    fn voucher_description(&self) -> String {
        let counterparty = self
            .counterparty_name
            .as_deref()
            .unwrap_or("Pankkitapahtuma");
        match self.remittance_info.as_deref() {
            None | Some("") => counterparty.to_string(),
            Some(msg) => format!("{counterparty} — {msg}"),
        }
    }
}

impl CamtStatement {
    /// Entries that [`Self::to_staging_events`] leaves out, with a human-readable reason each.
    pub fn skipped_entries(&self) -> Vec<CamtSkippedEntry> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                entry.skip_reason().map(|reason| CamtSkippedEntry {
                    index,
                    entry_reference: entry.entry_reference.clone(),
                    reason,
                })
            })
            .collect()
    }

    /// The bookable entries as editable rows, like those of a CSV statement. `row_number` is the
    /// place of the entry in the file, counted from 1.
    pub fn to_staging_events(
        &self,
        bank_account: &str,
        default_contra_account: &str,
        rules: &[CamtMappingRule],
    ) -> Vec<CsvStagingEvent> {
        let defaults = CsvImportDefaults {
            bank_account: bank_account.to_string(),
            credit_account: default_contra_account.to_string(),
            debit_account: default_contra_account.to_string(),
            rules: rules.to_vec(),
            ..Default::default()
        };
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.skip_reason().is_none())
            .filter_map(|(index, e)| {
                let counterparty = e.counterparty_name.as_deref();
                Some(defaults.staging_event(StagedTransaction {
                    row_number: index + 1,
                    transaction_label: counterparty.unwrap_or("Pankkitapahtuma").to_string(),
                    direction: e.direction?,
                    entry_date: e.booking_date.or(e.value_date)?,
                    amount: normalize_eur(e.amount?).ok()?,
                    text: e.voucher_description(),
                    reference: e.voucher_reference(),
                    is_archive_reference: e.reference_number.is_none(),
                    is_text_only_type: counterparty.is_none()
                        && e.remittance_info.as_deref().is_none_or(str::is_empty),
                    searched_text: format!(
                        "{} {} {}",
                        counterparty.unwrap_or("Pankkitapahtuma"),
                        e.reference_number.as_deref().unwrap_or(""),
                        e.remittance_info.as_deref().unwrap_or("")
                    ),
                }))
            })
            .collect()
    }
}

const MAX_XML_DEPTH: usize = 128;
const MAX_TEXT_BUF_BYTES: usize = 1024 * 1024;

/// Parse an ISO 20022 `CAMT.053` XML bank statement from UTF-8 bytes or string.
pub fn parse_camt053(xml: &str) -> Result<CamtStatement, ImportError> {
    let mut reader = Reader::from_str(xml);
    // `<Ntry/>` is an entry too.
    reader.config_mut().expand_empty_elements = true;
    let mut xml_version = XmlVersion::Implicit1_0;

    let mut path: Vec<String> = Vec::new();
    let mut stmt = CamtStatement {
        message_id: None,
        statement_id: None,
        account_iban: None,
        account_owner: None,
        currency: None,
        opening_balance: None,
        closing_balance: None,
        entries: Vec::new(),
    };

    let mut cur_bal: Option<TempBalance> = None;
    let mut cur_entry: Option<TempEntry> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Decl(decl)) => {
                if let Ok(version) = decl.xml_version() {
                    xml_version = version;
                }
            }
            Ok(Event::Start(e)) => {
                text_buf.clear();
                if path.len() >= MAX_XML_DEPTH {
                    return Err(ImportError::CamtXml(format!(
                        "tiedostossa on yli {MAX_XML_DEPTH} sisäkkäistä tasoa."
                    )));
                }
                let name = local_name(e.name().as_ref());
                path.push(name.clone());

                if name == "Bal" && has_ancestor(&path, "Stmt") && !has_ancestor(&path, "Ntry") {
                    cur_bal = Some(TempBalance::default());
                } else if name == "Ntry" && has_ancestor(&path, "Stmt") {
                    cur_entry = Some(TempEntry::default());
                } else if name == "Amt" && ends_with(&path, &["Ntry", "Amt"]) {
                    // Extract the entry-level Ccy="EUR" attribute (not nested TxDtls amounts)
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "Ccy" {
                            if let Ok(val) = attr.normalized_value(xml_version) {
                                if let Some(ref mut entry) = cur_entry {
                                    if entry.currency.is_none() {
                                        entry.currency = Some(val.into_owned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                let chunk = e.xml_content(xml_version);
                if text_buf.len().saturating_add(chunk.len()) > MAX_TEXT_BUF_BYTES {
                    return Err(ImportError::CamtXml(
                        "tiedostossa on liian pitkä teksti.".into(),
                    ));
                }
                text_buf.push_str(&chunk);
            }
            Ok(Event::CData(e)) => {
                let chunk = e.xml_content(xml_version);
                if text_buf.len().saturating_add(chunk.len()) > MAX_TEXT_BUF_BYTES {
                    return Err(ImportError::CamtXml(
                        "tiedostossa on liian pitkä teksti.".into(),
                    ));
                }
                text_buf.push_str(&chunk);
            }
            Ok(Event::GeneralRef(e)) => {
                let resolved = if let Some(ch) = e.resolve_char_ref().map_err(|err| {
                    ImportError::CamtXml(format!("tiedosto on vioittunut. Tekninen syy: {err}"))
                })? {
                    ch
                } else {
                    match e.xml_content(xml_version).as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => {
                            return Err(ImportError::CamtXml(format!(
                                "tuntematon XML-merkintä &{other};."
                            )));
                        }
                    }
                };
                if text_buf.len().saturating_add(resolved.len_utf8()) > MAX_TEXT_BUF_BYTES {
                    return Err(ImportError::CamtXml(
                        "tiedostossa on liian pitkä teksti.".into(),
                    ));
                }
                text_buf.push(resolved);
            }
            Ok(Event::End(e)) => {
                let is_value = path.last().is_some_and(|name| {
                    ["Amt", "Ccy", "CdtDbtInd", "Sts", "Cd", "Dt", "DtTm"].contains(&name.as_str())
                });
                let text = if is_value {
                    statement_value(&text_buf)
                } else {
                    statement_text(&text_buf)
                };
                text_buf.clear();
                if let Some(text) = text {
                    // Header & statement metadata
                    if ends_with(&path, &["GrpHdr", "MsgId"]) && stmt.message_id.is_none() {
                        stmt.message_id = Some(text);
                    } else if ends_with(&path, &["Stmt", "Id"]) && stmt.statement_id.is_none() {
                        stmt.statement_id = Some(text);
                    } else if ends_with(&path, &["Stmt", "Acct", "Id", "IBAN"]) {
                        // All entries are booked against one bank account, so a file that
                        // bundles statements of different accounts must be split first.
                        if stmt
                            .account_iban
                            .as_deref()
                            .is_some_and(|prev| !prev.eq_ignore_ascii_case(&text))
                        {
                            return Err(ImportError::CamtXml(
                                "tiedostossa on usean tilin (IBAN) tiliotteita. Tuo jokainen tili omana tiedostonaan.".into(),
                            ));
                        }
                        stmt.account_iban = Some(text);
                    } else if ends_with(&path, &["Stmt", "Acct", "Ccy"]) {
                        stmt.currency = Some(text);
                    } else if ends_with(&path, &["Stmt", "Acct", "Ownr", "Nm"]) {
                        stmt.account_owner = Some(text);
                    } else if let Some(ref mut bal) = cur_bal {
                        if ends_with(&path, &["Tp", "CdOrPrtry", "Cd"]) {
                            bal.code = Some(text);
                        } else if ends_with(&path, &["Bal", "Amt"]) {
                            bal.amount = Some(parse_decimal(&text)?);
                        } else if ends_with(&path, &["Bal", "CdtDbtInd"]) {
                            bal.direction = parse_direction(&text);
                        } else if ends_with(&path, &["Bal", "Dt", "Dt"])
                            || ends_with(&path, &["Bal", "Dt", "DtTm"])
                        {
                            bal.date = Some(parse_iso_date(&text)?);
                        }
                    } else if let Some(ref mut entry) = cur_entry {
                        if ends_with(&path, &["Ntry", "Amt"]) {
                            entry.amount = Some(parse_decimal(&text)?);
                        } else if ends_with(&path, &["Ntry", "CdtDbtInd"]) {
                            entry.direction = parse_direction(&text);
                        } else if ends_with(&path, &["Ntry", "Sts"])
                            || ends_with(&path, &["Ntry", "Sts", "Cd"])
                        {
                            entry.status = Some(text);
                        } else if ends_with(&path, &["BookgDt", "Dt"])
                            || ends_with(&path, &["BookgDt", "DtTm"])
                        {
                            entry.booking_date = Some(parse_iso_date(&text)?);
                        } else if ends_with(&path, &["ValDt", "Dt"])
                            || ends_with(&path, &["ValDt", "DtTm"])
                        {
                            entry.value_date = Some(parse_iso_date(&text)?);
                        } else if ends_with(&path, &["Ntry", "AcctSvcrRef"])
                            || ends_with(&path, &["Ntry", "NtryRef"])
                        {
                            if entry.entry_reference.is_none() {
                                entry.entry_reference = Some(text);
                            }
                        } else if ends_with(&path, &["RltdPties", "Dbtr", "Nm"])
                            || ends_with(&path, &["RltdPties", "Dbtr", "Pty", "Nm"])
                        {
                            entry.debtor_name = Some(text);
                        } else if ends_with(&path, &["RltdPties", "Cdtr", "Nm"])
                            || ends_with(&path, &["RltdPties", "Cdtr", "Pty", "Nm"])
                        {
                            entry.creditor_name = Some(text);
                        } else if ends_with(&path, &["RltdPties", "DbtrAcct", "Id", "IBAN"]) {
                            entry.debtor_iban = Some(text);
                        } else if ends_with(&path, &["RltdPties", "CdtrAcct", "Id", "IBAN"]) {
                            entry.creditor_iban = Some(text);
                        } else if ends_with(&path, &["CdtrRefInf", "Ref"]) {
                            entry.reference_number = Some(text);
                        } else if ends_with(&path, &["RmtInf", "Ustrd"]) {
                            entry.remittance_parts.push(text);
                        }
                    }
                }

                let name = local_name(e.name().as_ref());
                if name == "Bal" {
                    if let Some(b) = cur_bal.take() {
                        if let (Some(code), Some(amount), Some(direction)) =
                            (b.code, b.amount, b.direction)
                        {
                            let balance = CamtBalance {
                                code: code.clone(),
                                amount,
                                direction,
                                date: b.date,
                            };
                            if code == "OPBD" || code == "PRCD" {
                                stmt.opening_balance = Some(balance);
                            } else if code == "CLBD" {
                                stmt.closing_balance = Some(balance);
                            }
                        }
                    }
                } else if name == "Ntry" {
                    if let Some(en) = cur_entry.take() {
                        let (cp_name, cp_iban) = match en.direction {
                            // Incoming money: counterparty is the Debtor (payer)
                            None | Some(CamtDirection::Crdt) => (
                                en.debtor_name.or(en.creditor_name),
                                en.debtor_iban.or(en.creditor_iban),
                            ),
                            // Outgoing money: counterparty is the Creditor (payee)
                            Some(CamtDirection::Dbit) => (
                                en.creditor_name.or(en.debtor_name),
                                en.creditor_iban.or(en.debtor_iban),
                            ),
                        };
                        let remittance_info = if en.remittance_parts.is_empty() {
                            None
                        } else {
                            statement_text(&en.remittance_parts.join(" "))
                        };
                        stmt.entries.push(CamtEntry {
                            amount: en.amount,
                            currency: en
                                .currency
                                .or_else(|| stmt.currency.clone())
                                .unwrap_or_else(|| "EUR".into()),
                            direction: en.direction,
                            status: en.status,
                            booking_date: en.booking_date,
                            value_date: en.value_date,
                            entry_reference: en.entry_reference,
                            counterparty_name: cp_name,
                            counterparty_iban: cp_iban,
                            reference_number: en.reference_number,
                            remittance_info,
                        });
                    }
                }
                path.pop();
            }
            Ok(Event::Eof) => {
                if let Some(open) = path.last() {
                    return Err(ImportError::CamtXml(format!(
                        "tiedoston loppu puuttuu (<{open}>). Lataa se pankista uudelleen."
                    )));
                }
                break;
            }
            Err(err) => {
                return Err(ImportError::CamtXml(format!(
                    "tiedosto on vioittunut. Tekninen syy: {err}"
                )))
            }
            _ => {}
        }
    }

    if stmt.statement_id.is_none() && stmt.entries.is_empty() {
        return Err(ImportError::CamtXml(
            "tiedostossa ei ole tiliotetta. Valitse toinen tiedosto.".into(),
        ));
    }

    Ok(stmt)
}

#[derive(Default)]
struct TempBalance {
    code: Option<String>,
    amount: Option<Decimal>,
    direction: Option<CamtDirection>,
    date: Option<NaiveDate>,
}

#[derive(Default)]
struct TempEntry {
    amount: Option<Decimal>,
    currency: Option<String>,
    direction: Option<CamtDirection>,
    status: Option<String>,
    booking_date: Option<NaiveDate>,
    value_date: Option<NaiveDate>,
    entry_reference: Option<String>,
    debtor_name: Option<String>,
    creditor_name: Option<String>,
    debtor_iban: Option<String>,
    creditor_iban: Option<String>,
    reference_number: Option<String>,
    remittance_parts: Vec<String>,
}

fn local_name(raw: &str) -> String {
    match raw.rsplit_once(':') {
        Some((_, local)) => local.to_string(),
        None => raw.to_string(),
    }
}

fn has_ancestor(path: &[String], tag: &str) -> bool {
    path.iter().any(|p| p == tag)
}

fn ends_with(path: &[String], suffix: &[&str]) -> bool {
    if path.len() < suffix.len() {
        return false;
    }
    path[path.len() - suffix.len()..]
        .iter()
        .zip(suffix.iter())
        .all(|(a, b)| a == b)
}

fn parse_direction(s: &str) -> Option<CamtDirection> {
    match s.trim().to_ascii_uppercase().as_str() {
        "CRDT" => Some(CamtDirection::Crdt),
        "DBIT" => Some(CamtDirection::Dbit),
        _ => None,
    }
}

fn parse_decimal(s: &str) -> Result<Decimal, ImportError> {
    let trimmed = s.trim();
    // ISO 20022 amounts are plain decimals. `Decimal::from_str` would also accept scientific
    // notation (`1e28`) and digit separators (`1_000`).
    let digits = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(ImportError::InvalidDecimal(s.to_string()));
    }
    Decimal::from_str(trimmed).map_err(|_| ImportError::InvalidDecimal(s.to_string()))
}

fn parse_iso_date(s: &str) -> Result<NaiveDate, ImportError> {
    let date_part = s.trim().get(0..10).unwrap_or(s.trim());
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d")
        .map_err(|_| ImportError::InvalidDate(s.to_string()))
}
