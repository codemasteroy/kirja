use std::collections::HashMap;
use std::fmt::Write as _;

use chrono::{Datelike, Local, NaiveDate, Timelike, Utc};
use kirja_core::{format_fi_eur, Side};
use kirja_storage::LedgerStore;
use rust_decimal::Decimal;
use serde::Serialize;

use crate::calc::{ReportHeader, ReportKind};
use crate::typst_engine::{render_voucher_pdf, SingleVoucherPdfInput};
use crate::{generate_report_json, generate_report_pdf, ReportError};

/// Summary returned after assembling a complete fiscal-year audit ZIP package.
#[derive(Debug, Clone, Serialize)]
pub struct AuditPackageSummary {
    pub fiscal_year_name: String,
    pub voucher_count: usize,
    pub receipt_count: usize,
    pub report_count: usize,
    pub integrity_ok: bool,
    pub byte_size: usize,
}

/// Generate an offline Typst PDF for a single committed voucher (*tosite*), including
/// its double-entry posting lines, VAT details, and SHA-256 verified receipt list.
pub fn generate_voucher_pdf(store: &LedgerStore, voucher_id: &str) -> Result<Vec<u8>, ReportError> {
    let voucher = store.get_voucher(voucher_id)?;
    let org = store.organization()?;
    let fy = store.get_fiscal_year(&voucher.fiscal_year_id)?;
    let account_names: HashMap<String, String> = store
        .list_accounts()?
        .into_iter()
        .map(|a| (a.code, a.name))
        .collect();
    let receipts = store.list_voucher_receipts(&voucher.id)?;

    let header = ReportHeader {
        title: format!("TOSITE {}", voucher.display_number()),
        organization_name: org.name,
        business_id: org.business_id,
        domicile: org.domicile,
        fiscal_year_name: fy.name,
        period_start: fy.start_date,
        period_end: fy.end_date,
        currency: org.currency,
    };

    render_voucher_pdf(&SingleVoucherPdfInput {
        header: &header,
        voucher: &voucher,
        account_names: &account_names,
        receipts: &receipts,
    })
}

fn csv_escape_semicolon(field: &str) -> String {
    if field.contains(';') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        let escaped = field.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        field.to_string()
    }
}

/// Neutralize spreadsheet formula triggers (CSV/DDE injection) in untrusted text fields
/// before semicolon CSV escaping so Excel / LibreOffice Calc treats them as literal text.
pub(crate) fn csv_escape_text_field(field: &str) -> String {
    let trimmed = field.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    let needs_prefix = matches!(
        field.chars().next(),
        Some('=' | '+' | '-' | '@' | '\t' | '\r' | '\n')
    ) || matches!(trimmed.chars().next(), Some('=' | '+' | '-' | '@'));
    if needs_prefix {
        let neutralized = format!("'{field}");
        csv_escape_semicolon(&neutralized)
    } else {
        csv_escape_semicolon(field)
    }
}

pub(crate) fn format_csv_decimal_fi(val: Decimal) -> String {
    let rounded =
        val.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
    // No "-0,00".
    let rounded = if rounded.is_zero() {
        Decimal::ZERO
    } else {
        rounded
    };
    format!("{rounded:.2}").replace('.', ",")
}

/// Export all vouchers (one row per posting line) in a fiscal year or date range as a
/// Finnish Excel-compatible UTF-8 (with BOM) semicolon-delimited CSV string.
pub fn generate_vouchers_csv(
    store: &LedgerStore,
    fiscal_year_id: &str,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
) -> Result<String, ReportError> {
    let accounts: HashMap<String, String> = store
        .list_accounts()?
        .into_iter()
        .map(|a| (a.code, a.name))
        .collect();
    let (start, end) = store
        .get_fiscal_year(fiscal_year_id)?
        .report_period(start_date, end_date)?;
    let vouchers = store.list_vouchers(fiscal_year_id, Some(start), Some(end))?;

    let mut out = String::from("\u{FEFF}");
    out.push_str(
        "Tosite;Päivämäärä;Tositelaji;Selite;Viite;Tili;Tilin nimi;Debet;Kredit;ALV-koodi;ALV-%;ALV-summa;Riviselite;Tosite-ID\r\n",
    );

    for v in &vouchers {
        let num = v.display_number();
        let date = v.entry_date.format("%Y-%m-%d").to_string();
        let reference = v.reference.as_deref().unwrap_or("");
        if v.lines.is_empty() {
            let fields: [(&str, bool); 14] = [
                (num.as_str(), true),
                (date.as_str(), true),
                (v.series_code.as_str(), true),
                (v.description.as_str(), true),
                (reference, true),
                ("", true),
                ("", true),
                ("", false),
                ("", false),
                ("", true),
                ("", false),
                ("", false),
                ("", true),
                (v.id.as_str(), true),
            ];
            for (idx, (field, is_text)) in fields.iter().enumerate() {
                if idx > 0 {
                    out.push(';');
                }
                if *is_text {
                    out.push_str(&csv_escape_text_field(field));
                } else {
                    out.push_str(&csv_escape_semicolon(field));
                }
            }
            out.push_str("\r\n");
            continue;
        }
        for line in &v.lines {
            let acc_name = accounts
                .get(&line.account_code)
                .map(String::as_str)
                .unwrap_or("");
            let (debit_s, credit_s) = match line.side {
                Side::Debit => (format_csv_decimal_fi(line.amount), String::new()),
                Side::Credit => (String::new(), format_csv_decimal_fi(line.amount)),
            };
            let vat_code = line.vat_code.as_deref().unwrap_or("");
            let vat_rate = line
                .vat_rate
                .map(|r| r.normalize().to_string().replace('.', ","))
                .unwrap_or_default();
            let vat_amount = line
                .vat_amount
                .map(format_csv_decimal_fi)
                .unwrap_or_default();
            let line_desc = line.description.as_deref().unwrap_or("");

            let fields: [(&str, bool); 14] = [
                (num.as_str(), true),
                (date.as_str(), true),
                (v.series_code.as_str(), true),
                (v.description.as_str(), true),
                (reference, true),
                (line.account_code.as_str(), true),
                (acc_name, true),
                (debit_s.as_str(), false),
                (credit_s.as_str(), false),
                (vat_code, true),
                (vat_rate.as_str(), false),
                (vat_amount.as_str(), false),
                (line_desc, true),
                (v.id.as_str(), true),
            ];
            for (idx, (field, is_text)) in fields.iter().enumerate() {
                if idx > 0 {
                    out.push(';');
                }
                if *is_text {
                    out.push_str(&csv_escape_text_field(field));
                } else {
                    out.push_str(&csv_escape_semicolon(field));
                }
            }
            out.push_str("\r\n");
        }
    }

    Ok(out)
}

fn sanitize_zip_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "tiedosto".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Assemble a complete Finnish accounting audit package (*Tilintarkastuspaketti*) as a
/// standards-compliant ZIP archive containing:
/// - `README.txt` & `tarkistusraportti.json` (Kirjanpitolaki integrity check)
/// - All 5 statutory Finnish PDF reports (`raportit/01-paivakirja.pdf` .. `05-alv-laskelma.pdf`)
/// - Machine-readable CSV & JSON data (`data/paivakirja.csv`, `data/*.json`)
/// - All SHA-256 verified receipt files attached to the fiscal year (`kuitit/...` + `kuitit/SHA256SUMS.txt`)
pub fn generate_audit_package_zip(
    store: &LedgerStore,
    fiscal_year_id: &str,
) -> Result<(Vec<u8>, AuditPackageSummary), ReportError> {
    let org = store.organization()?;
    let fy = store.get_fiscal_year(fiscal_year_id)?;
    let vouchers = store.list_vouchers(fiscal_year_id, None, None)?;
    let fy_receipts = store.list_fiscal_year_receipts(fiscal_year_id)?;
    let integrity = store.verify_integrity()?;

    let mut zip = ZipWriter::new();

    // 1. Five statutory reports (PDF + JSON)
    let report_specs = [
        ("01-paivakirja", ReportKind::Paivakirja),
        ("02-paakirja", ReportKind::Paakirja),
        ("03-tuloslaskelma", ReportKind::Tuloslaskelma),
        ("04-tase", ReportKind::Tase),
        ("05-alv-laskelma", ReportKind::AlvLaskelma),
    ];

    for (slug, kind) in report_specs {
        let pdf = generate_report_pdf(store, fiscal_year_id, kind, None, None)?;
        zip.add_file(&format!("raportit/{slug}.pdf"), &pdf)?;

        let json = generate_report_json(store, fiscal_year_id, kind, None, None)?;
        zip.add_file(&format!("data/{slug}.json"), json.as_bytes())?;
    }

    // 2. Vouchers CSV for spreadsheets / audit tools
    let csv = generate_vouchers_csv(store, fiscal_year_id, None, None)?;
    zip.add_file("data/paivakirja.csv", csv.as_bytes())?;

    // 3. Kirjanpitolaki integrity report JSON
    let integrity_json = serde_json::to_string_pretty(&integrity)
        .map_err(|e| ReportError::TypstCompile(e.to_string()))?;
    zip.add_file("tarkistusraportti.json", integrity_json.as_bytes())?;

    // 4. All verified receipts attached to vouchers in this fiscal year
    let mut checksums = String::new();
    let mut receipt_count = 0usize;
    let mut used_names: HashMap<String, usize> = HashMap::new();

    for v in &vouchers {
        let Some(metas) = fy_receipts.get(&v.id) else {
            continue;
        };
        for meta in metas {
            let receipt = store.get_receipt(&meta.id)?;
            let base_name = format!(
                "{}_{}",
                sanitize_zip_segment(&v.display_number()),
                sanitize_zip_segment(&receipt.meta.filename)
            );
            let entry_name = match used_names.get_mut(&base_name) {
                Some(n) => {
                    *n += 1;
                    format!("{}_{}", *n, base_name)
                }
                None => {
                    used_names.insert(base_name.clone(), 1);
                    base_name
                }
            };
            let rel_path = format!("kuitit/{entry_name}");
            zip.add_file(&rel_path, &receipt.content)?;
            let _ = writeln!(checksums, "{}  {}", receipt.meta.sha256_hex, entry_name);
            receipt_count += 1;
        }
    }

    if !checksums.is_empty() {
        zip.add_file("kuitit/SHA256SUMS.txt", checksums.as_bytes())?;
    }

    // 5. Human-readable Finnish README.txt summary
    let mut total_debit = Decimal::ZERO;
    for v in &vouchers {
        let v_debit = v
            .checked_total_debit()
            .ok_or(ReportError::ArithmeticOverflow)?;
        total_debit = total_debit
            .checked_add(v_debit)
            .ok_or(ReportError::ArithmeticOverflow)?;
    }
    let mut readme = String::new();
    let _ = writeln!(readme, "TILINTARKASTUSPAKETTI — {}", org.name);
    if let Some(ref bid) = org.business_id {
        let _ = writeln!(readme, "Y-tunnus: {bid}");
    }
    if let Some(ref dom) = org.domicile {
        let _ = writeln!(readme, "Kotipaikka: {dom}");
    }
    let _ = writeln!(
        readme,
        "Tilikausi: {} ({} – {})",
        fy.name,
        fy.start_date.format("%d.%m.%Y"),
        fy.end_date.format("%d.%m.%Y")
    );
    let _ = writeln!(readme, "Valuutta: {}", org.currency);
    let _ = writeln!(readme, "Tositteita: {} kpl", vouchers.len());
    let _ = writeln!(
        readme,
        "Päiväkirjan debet/kredit yhteensä: {} €",
        format_fi_eur(total_debit)
    );
    let _ = writeln!(readme, "Liitettyjä kuitteja: {receipt_count} kpl");
    let _ = writeln!(
        readme,
        "Kirjanpitolain eheystarkistus: {}",
        if integrity.ok { "OK" } else { "HUOMAUTUKSIA" }
    );
    let _ = writeln!(
        readme,
        "Muodostettu: {} UTC (kirja)",
        Utc::now().format("%Y-%m-%d %H:%M:%S")
    );
    let _ = writeln!(readme);
    let _ = writeln!(readme, "Sisältö:");
    let _ = writeln!(readme, "  raportit/  — 5 lakisääteistä raporttia (PDF)");
    let _ = writeln!(
        readme,
        "  data/      — Päiväkirja CSV:nä sekä kaikki raportit JSON-muodossa"
    );
    let _ = writeln!(
        readme,
        "  kuitit/    — SHA-256-varmennetut alkuperäiskuitit + SHA256SUMS.txt"
    );
    let _ = writeln!(
        readme,
        "  tarkistusraportti.json — Kirjanpitolain eheystarkistusraportti"
    );
    zip.add_file("README.txt", readme.as_bytes())?;

    let bytes = zip.finish()?;
    let summary = AuditPackageSummary {
        fiscal_year_name: fy.name,
        voucher_count: vouchers.len(),
        receipt_count,
        report_count: report_specs.len(),
        integrity_ok: integrity.ok,
        byte_size: bytes.len(),
    };
    Ok((bytes, summary))
}

/// Minimal, zero-dependency PKZIP archive writer (STORE method 0, IEEE 802.3 CRC-32, UTF-8 names).
struct ZipEntryRecord {
    name: Vec<u8>,
    crc32: u32,
    size: u32,
    local_header_offset: u32,
    dos_time: u16,
    dos_date: u16,
}

struct ZipWriter {
    buf: Vec<u8>,
    entries: Vec<ZipEntryRecord>,
}

impl ZipWriter {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            entries: Vec::new(),
        }
    }

    fn add_file(&mut self, name: &str, data: &[u8]) -> Result<(), ReportError> {
        let name_bytes = name.as_bytes().to_vec();
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| {
            ReportError::ArchiveLimit("ZIP entry filename exceeds 65535 bytes".into())
        })?;
        let size = u32::try_from(data.len())
            .map_err(|_| ReportError::ArchiveLimit("ZIP entry exceeds 4 GiB limit".into()))?;
        let offset = u32::try_from(self.buf.len()).map_err(|_| {
            ReportError::ArchiveLimit("ZIP archive offset exceeds 4 GiB limit".into())
        })?;
        let crc32 = crc32_ieee(data);
        let (dos_time, dos_date) = current_dos_datetime();

        // Local file header (30 bytes + filename)
        self.buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes()); // signature
        self.buf.extend_from_slice(&20u16.to_le_bytes()); // version needed (2.0)
        self.buf.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag (bit 11)
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // compression method: 0 (STORE)
        self.buf.extend_from_slice(&dos_time.to_le_bytes());
        self.buf.extend_from_slice(&dos_date.to_le_bytes());
        self.buf.extend_from_slice(&crc32.to_le_bytes());
        self.buf.extend_from_slice(&size.to_le_bytes()); // compressed size
        self.buf.extend_from_slice(&size.to_le_bytes()); // uncompressed size
        self.buf.extend_from_slice(&name_len.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra field length
        self.buf.extend_from_slice(&name_bytes);
        self.buf.extend_from_slice(data);

        self.entries.push(ZipEntryRecord {
            name: name_bytes,
            crc32,
            size,
            local_header_offset: offset,
            dos_time,
            dos_date,
        });
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>, ReportError> {
        let cd_offset = u32::try_from(self.buf.len()).map_err(|_| {
            ReportError::ArchiveLimit("ZIP central directory offset exceeds 4 GiB".into())
        })?;
        let entry_count = u16::try_from(self.entries.len())
            .map_err(|_| ReportError::ArchiveLimit("ZIP archive exceeds 65535 entries".into()))?;

        for e in &self.entries {
            // Central directory file header (46 bytes + filename)
            self.buf.extend_from_slice(&0x0201_4b50u32.to_le_bytes()); // signature
            self.buf.extend_from_slice(&20u16.to_le_bytes()); // version made by
            self.buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
            self.buf.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // STORE
            self.buf.extend_from_slice(&e.dos_time.to_le_bytes());
            self.buf.extend_from_slice(&e.dos_date.to_le_bytes());
            self.buf.extend_from_slice(&e.crc32.to_le_bytes());
            self.buf.extend_from_slice(&e.size.to_le_bytes());
            self.buf.extend_from_slice(&e.size.to_le_bytes());
            self.buf
                .extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number start
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            self.buf.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            self.buf
                .extend_from_slice(&e.local_header_offset.to_le_bytes());
            self.buf.extend_from_slice(&e.name);
        }

        let end_pos = u32::try_from(self.buf.len())
            .map_err(|_| ReportError::ArchiveLimit("ZIP archive exceeds 4 GiB limit".into()))?;
        let cd_size = end_pos.checked_sub(cd_offset).ok_or_else(|| {
            ReportError::ArchiveLimit("ZIP central directory size underflow".into())
        })?;

        // End of central directory record (22 bytes)
        self.buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk with CD
        self.buf.extend_from_slice(&entry_count.to_le_bytes());
        self.buf.extend_from_slice(&entry_count.to_le_bytes());
        self.buf.extend_from_slice(&cd_size.to_le_bytes());
        self.buf.extend_from_slice(&cd_offset.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment length

        Ok(self.buf)
    }
}

/// Zip files store local time.
fn current_dos_datetime() -> (u16, u16) {
    let now = Local::now();
    let year = (now.year().clamp(1980, 2107) - 1980) as u16;
    let month = now.month() as u16;
    let day = now.day() as u16;
    let hour = now.hour() as u16;
    let minute = now.minute() as u16;
    let sec_half = (now.second() / 2) as u16;

    let dos_date = (year << 9) | (month << 5) | day;
    let dos_time = (hour << 11) | (minute << 5) | sec_half;
    (dos_time, dos_date)
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::{crc32_ieee, csv_escape_text_field};

    #[test]
    fn computes_standard_ieee_crc32() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_ieee(b""), 0x0000_0000);
    }

    #[test]
    fn csv_escape_neutralizes_whitespace_and_newline_prefixed_formulas() {
        for dangerous in [
            "=1+1",
            "\n=1+1",
            "\r\n+cmd|' /C calc'!A0",
            " \t-2+3",
            "\u{00A0}@SUM(A1:A2)",
            "\x01=HYPERLINK(\"http://example.invalid\")",
        ] {
            let escaped = csv_escape_text_field(dangerous);
            assert!(
                escaped.starts_with('\'') || escaped.starts_with("\"'"),
                "failed to neutralize formula {dangerous:?} -> {escaped:?}"
            );
        }
        assert_eq!(csv_escape_text_field("Helsinki"), "Helsinki");
        assert_eq!(csv_escape_text_field("100.00"), "100.00");
    }
}
