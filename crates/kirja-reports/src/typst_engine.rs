use std::fmt::Write;
use std::sync::OnceLock;

use chrono::{Datelike, Utc};
use kirja_core::format_fi_eur;
use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, Source};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_pdf::PdfOptions;

use crate::calc::{
    AlvLaskelmaReport, PaakirjaReport, PaivakirjaReport, ReportHeader, TaseReport,
    TuloslaskelmaReport,
};
use crate::ReportError;

struct EmbeddedAssets {
    library: LazyHash<Library>,
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
}

static ASSETS: OnceLock<EmbeddedAssets> = OnceLock::new();

fn embedded_assets() -> &'static EmbeddedAssets {
    ASSETS.get_or_init(|| {
        let mut book = FontBook::new();
        let mut fonts = Vec::new();
        for data in typst_assets::fonts() {
            let buffer = Bytes::new(data);
            for font in Font::iter(buffer) {
                book.push(font.info().clone());
                fonts.push(font);
            }
        }
        EmbeddedAssets {
            library: LazyHash::new(Library::default()),
            book: LazyHash::new(book),
            fonts,
        }
    })
}

/// Self-contained, 100% offline Typst `World` using bundled `typst-assets` fonts.
struct KirjaTypstWorld {
    source: Source,
}

impl KirjaTypstWorld {
    fn new(markup: String) -> Self {
        Self {
            source: Source::detached(markup),
        }
    }
}

impl World for KirjaTypstWorld {
    fn library(&self) -> &LazyHash<Library> {
        &embedded_assets().library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &embedded_assets().book
    }

    fn main(&self) -> FileId {
        self.source.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.source.id() {
            Ok(self.source.clone())
        } else {
            Err(FileError::NotFound(id.vpath().get_without_slash().into()))
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        Err(FileError::NotFound(id.vpath().get_without_slash().into()))
    }

    fn font(&self, index: usize) -> Option<Font> {
        embedded_assets().fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        let now = Utc::now().date_naive();
        Datetime::from_ymd(now.year(), now.month() as u8, now.day() as u8)
    }
}

/// Compile raw Typst markup completely offline into PDF bytes.
pub fn compile_typst_to_pdf(markup: String) -> Result<Vec<u8>, ReportError> {
    let world = KirjaTypstWorld::new(markup);
    let warned = typst::compile(&world);
    let document = warned.output.map_err(|errs| {
        let msg = errs
            .into_iter()
            .map(|e| e.message.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        ReportError::TypstCompile(msg)
    })?;

    typst_pdf::pdf(&document, &PdfOptions::default()).map_err(|errs| {
        let msg = errs
            .into_iter()
            .map(|e| e.message.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        ReportError::TypstPdf(msg)
    })
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' | '#' | '*' | '_' | '`' | '$' | '<' | '>' | '@' | '[' | ']' | '~' | '/' | '='
            | '-' | '+' => {
                out.push('\\');
                out.push(ch);
            }
            '\r' | '\n' => out.push(' '),
            '\0' => {}
            other => out.push(other),
        }
    }
    out
}

fn esc_typst_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => {}
            other => out.push(other),
        }
    }
    out
}

fn typst_preamble(h: &ReportHeader) -> String {
    let bid_line = match &h.business_id {
        Some(b) => format!("Y-tunnus: {}", esc(b)),
        None => String::new(),
    };
    let domicile_line = match &h.domicile {
        Some(d) => format!(" — {}", esc(d)),
        None => String::new(),
    };
    format!(
        r#"#set page(
  paper: "a4",
  margin: (top: 20mm, bottom: 20mm, left: 18mm, right: 18mm),
  footer: context [
    #set text(size: 8pt, fill: luma(100))
    #grid(
      columns: (1fr, 1fr),
      align(left)[kirja — Kirjanpitolaki 1336/1997],
      align(right)[Sivu #counter(page).display("1 / 1", both: true)],
    )
  ],
)
#set text(font: ("Libertinus Serif", "New Computer Modern"), size: 9.5pt, lang: "fi")

#grid(
  columns: (1fr, auto),
  [
    #text(size: 15pt, weight: "bold")[{title}] \
    #text(size: 11pt, weight: "semibold")[{org}]{domicile}
  ],
  align(right)[
    #text(size: 9pt)[
      {bid} \
      Tilikausi: {fy} \
      Kausi: {start} – {end} \
      Valuutta: {ccy}
    ]
  ],
)
#line(length: 100%, stroke: 0.8pt + luma(60))
#v(6pt)
"#,
        title = esc(&h.title),
        org = esc(&h.organization_name),
        domicile = domicile_line,
        bid = bid_line,
        fy = esc(&h.fiscal_year_name),
        start = h.period_start.format("%d.%m.%Y"),
        end = h.period_end.format("%d.%m.%Y"),
        ccy = esc(&h.currency),
    )
}

pub fn render_paivakirja_pdf(r: &PaivakirjaReport) -> Result<Vec<u8>, ReportError> {
    let mut doc = typst_preamble(&r.header);
    doc.push_str(
        r#"#table(
  columns: (15%, 12%, 43%, 15%, 15%),
  align: (left, left, left, right, right),
  stroke: (x: none, y: 0.4pt + luma(210)),
  inset: 4pt,
  table.header(
    [*Tosite*], [*Pvm*], [*Tili / Selite*], [*Debet €*], [*Kredit €*]
  ),
"#,
    );

    for v in &r.vouchers {
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 5, fill: luma(245))[*{}* #h(8pt) {} #h(8pt) {}],",
            esc(&v.display_number),
            v.entry_date.format("%d.%m.%Y"),
            esc(&v.description)
        );
        for l in &v.lines {
            let deb = if l.debit.is_zero() {
                String::new()
            } else {
                format_fi_eur(l.debit)
            };
            let cred = if l.credit.is_zero() {
                String::new()
            } else {
                format_fi_eur(l.credit)
            };
            let _ = writeln!(
                doc,
                "  [], [{}], [{}], [{}], [{}],",
                esc(&l.account_code),
                esc(&l.account_name),
                esc(&deb),
                esc(&cred)
            );
        }
    }

    let _ = writeln!(
        doc,
        "  table.cell(colspan: 3, fill: luma(235))[*YHTEENSÄ*], table.cell(fill: luma(235))[*{}*], table.cell(fill: luma(235))[*{}*],\n)",
        esc(&format_fi_eur(r.total_debit)),
        esc(&format_fi_eur(r.total_credit)),
    );

    compile_typst_to_pdf(doc)
}

pub fn render_paakirja_pdf(r: &PaakirjaReport) -> Result<Vec<u8>, ReportError> {
    let mut doc = typst_preamble(&r.header);
    for acc in &r.accounts {
        let _ = writeln!(
            doc,
            "#v(4pt)\n#text(weight: \"bold\", size: 10.5pt)[{} {}]\n",
            esc(&acc.account_code),
            esc(&acc.account_name)
        );
        doc.push_str(
            r#"#table(
  columns: (13%, 13%, 35%, 13%, 13%, 13%),
  align: (left, left, left, right, right, right),
  stroke: (x: none, y: 0.4pt + luma(215)),
  inset: 3.5pt,
  table.header([*Pvm*], [*Tosite*], [*Selite*], [*Debet €*], [*Kredit €*], [*Saldo €*]),
"#,
        );
        for e in &acc.entries {
            let deb = if e.debit.is_zero() {
                String::new()
            } else {
                format_fi_eur(e.debit)
            };
            let cred = if e.credit.is_zero() {
                String::new()
            } else {
                format_fi_eur(e.credit)
            };
            let _ = writeln!(
                doc,
                "  [{}], [{}], [{}], [{}], [{}], [{}],",
                e.entry_date.format("%d.%m.%Y"),
                esc(&e.voucher_number),
                esc(&e.description),
                esc(&deb),
                esc(&cred),
                esc(&format_fi_eur(e.running_balance)),
            );
        }
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 3, fill: luma(242))[*Tilin saldo*], table.cell(fill: luma(242))[*{}*], table.cell(fill: luma(242))[*{}*], table.cell(fill: luma(242))[*{}*],\n)\n",
            esc(&format_fi_eur(acc.total_debit)),
            esc(&format_fi_eur(acc.total_credit)),
            esc(&format_fi_eur(acc.closing_balance)),
        );
    }
    compile_typst_to_pdf(doc)
}

pub fn render_tuloslaskelma_pdf(r: &TuloslaskelmaReport) -> Result<Vec<u8>, ReportError> {
    let mut doc = typst_preamble(&r.header);
    doc.push_str(
        r#"#table(
  columns: (12%, 68%, 20%),
  align: (left, left, right),
  stroke: (x: none, y: 0.35pt + luma(220)),
  inset: 4pt,
  table.header([*Tili*], [*Erä*], [*EUR*]),
"#,
    );

    for sec in &r.operating_sections {
        if sec.lines.is_empty() {
            continue;
        }
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 3, fill: luma(245))[*{}*],",
            esc(&sec.label)
        );
        for l in &sec.lines {
            let _ = writeln!(
                doc,
                "  [{}], [{}], [{}],",
                esc(&l.account_code),
                esc(&l.account_name),
                esc(&format_fi_eur(l.amount))
            );
        }
        let _ = writeln!(
            doc,
            "  [], [_Yhteensä_], [_{}_],",
            esc(&format_fi_eur(sec.subtotal))
        );
    }

    let _ = writeln!(
        doc,
        "  table.cell(colspan: 2, fill: luma(236))[*LIIKEVOITTO (-TAPPIO)*], table.cell(fill: luma(236))[*{}*],",
        esc(&format_fi_eur(r.operating_profit))
    );

    if !r.financial_section.lines.is_empty() {
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 3, fill: luma(245))[*{}*],",
            esc(&r.financial_section.label)
        );
        for l in &r.financial_section.lines {
            let _ = writeln!(
                doc,
                "  [{}], [{}], [{}],",
                esc(&l.account_code),
                esc(&l.account_name),
                esc(&format_fi_eur(l.amount))
            );
        }
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 2, fill: luma(240))[*VOITTO (TAPPIO) ENNEN VEROJA*], table.cell(fill: luma(240))[*{}*],",
            esc(&format_fi_eur(r.profit_before_taxes))
        );
    }

    if !r.tax_section.lines.is_empty() {
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 3, fill: luma(245))[*{}*],",
            esc(&r.tax_section.label)
        );
        for l in &r.tax_section.lines {
            let _ = writeln!(
                doc,
                "  [{}], [{}], [{}],",
                esc(&l.account_code),
                esc(&l.account_name),
                esc(&format_fi_eur(l.amount))
            );
        }
    }

    let _ = writeln!(
        doc,
        "  table.cell(colspan: 2, fill: luma(225))[*TILIKAUDEN VOITTO (TAPPIO)*], table.cell(fill: luma(225))[*{}*],\n)",
        esc(&format_fi_eur(r.net_profit))
    );

    compile_typst_to_pdf(doc)
}

pub fn render_tase_pdf(r: &TaseReport) -> Result<Vec<u8>, ReportError> {
    let mut doc = typst_preamble(&r.header);
    doc.push_str(
        r#"#table(
  columns: (12%, 68%, 20%),
  align: (left, left, right),
  stroke: (x: none, y: 0.35pt + luma(220)),
  inset: 4pt,
  table.header([*Tili*], [*Tase-erä*], [*EUR*]),
  table.cell(colspan: 3, fill: luma(228))[*VASTAAVAA*],
"#,
    );

    for sec in &r.asset_sections {
        if sec.lines.is_empty() {
            continue;
        }
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 3, fill: luma(246))[*{}*],",
            esc(&sec.label)
        );
        for l in &sec.lines {
            let _ = writeln!(
                doc,
                "  [{}], [{}], [{}],",
                esc(&l.account_code),
                esc(&l.account_name),
                esc(&format_fi_eur(l.amount))
            );
        }
        let _ = writeln!(
            doc,
            "  [], [_Ryhmä yhteensä_], [_{}_],",
            esc(&format_fi_eur(sec.subtotal))
        );
    }

    let _ = writeln!(
        doc,
        "  table.cell(colspan: 2, fill: luma(232))[*VASTAAVAA YHTEENSÄ*], table.cell(fill: luma(232))[*{}*],",
        esc(&format_fi_eur(r.total_assets))
    );
    doc.push_str("  table.cell(colspan: 3, fill: luma(228))[*VASTATTAVAA*],\n");

    for sec in &r.equity_and_liability_sections {
        if sec.lines.is_empty() {
            continue;
        }
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 3, fill: luma(246))[*{}*],",
            esc(&sec.label)
        );
        for l in &sec.lines {
            let _ = writeln!(
                doc,
                "  [{}], [{}], [{}],",
                esc(&l.account_code),
                esc(&l.account_name),
                esc(&format_fi_eur(l.amount))
            );
        }
        let _ = writeln!(
            doc,
            "  [], [_Ryhmä yhteensä_], [_{}_],",
            esc(&format_fi_eur(sec.subtotal))
        );
    }

    let _ = writeln!(
        doc,
        "  table.cell(colspan: 2, fill: luma(232))[*VASTATTAVAA YHTEENSÄ*], table.cell(fill: luma(232))[*{}*],\n)",
        esc(&format_fi_eur(r.total_equity_and_liabilities))
    );

    compile_typst_to_pdf(doc)
}

pub fn render_alv_pdf(r: &AlvLaskelmaReport) -> Result<Vec<u8>, ReportError> {
    let mut doc = typst_preamble(&r.header);
    doc.push_str(
        r#"#table(
  columns: (14%, 44%, 10%, 16%, 16%),
  align: (left, left, right, right, right),
  stroke: (x: none, y: 0.35pt + luma(220)),
  inset: 4pt,
  table.header([*Koodi*], [*Selite*], [*ALV %*], [*Peruste €*], [*Vero €*]),
"#,
    );

    for row in &r.rows {
        let _ = writeln!(
            doc,
            "  [{}], [{}], [{} %], [{}], [{}],",
            esc(&row.vat_code),
            esc(&row.description),
            esc(&row.rate.normalize().to_string()),
            esc(&format_fi_eur(row.tax_base)),
            esc(&format_fi_eur(row.vat_amount)),
        );
    }

    let _ = writeln!(
        doc,
        "  table.cell(colspan: 4, fill: luma(245))[Vero kotimaan myynnistä (suoritettava ALV)], table.cell(fill: luma(245))[{}],",
        esc(&format_fi_eur(r.total_sales_vat))
    );
    let _ = writeln!(
        doc,
        "  table.cell(colspan: 4, fill: luma(245))[Vero käännetyn verovelvollisuuden ostoista], table.cell(fill: luma(245))[{}],",
        esc(&format_fi_eur(r.total_reverse_charge_vat))
    );
    let _ = writeln!(
        doc,
        "  table.cell(colspan: 4, fill: luma(245))[Kohdekauden vähennettävä vero], table.cell(fill: luma(245))[{}],",
        esc(&format_fi_eur(r.total_deductible_vat))
    );
    let _ = writeln!(
        doc,
        "  table.cell(colspan: 4, fill: luma(228))[*MAKSETTAVA VERO (+) / PALAUTETTAVA VERO (-)*], table.cell(fill: luma(228))[*{}*],\n)",
        esc(&format_fi_eur(r.net_vat_payable))
    );

    compile_typst_to_pdf(doc)
}

/// Input bundle for rendering a single Finnish accounting voucher (*tosite*) to PDF.
pub struct SingleVoucherPdfInput<'a> {
    pub header: &'a ReportHeader,
    pub voucher: &'a kirja_core::Voucher,
    pub account_names: &'a std::collections::HashMap<String, String>,
    pub receipts: &'a [kirja_core::ReceiptMeta],
}

pub fn render_voucher_pdf(input: &SingleVoucherPdfInput<'_>) -> Result<Vec<u8>, ReportError> {
    let v = input.voucher;
    let mut doc = typst_preamble(input.header);

    let ref_line = v
        .reference
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|r| format!("*Viite:* {} \\ ", esc(r)))
        .unwrap_or_default();
    let corr_line = v
        .corrects_voucher_id
        .as_deref()
        .map(|c| format!("*Korjaa tositetta:* #raw(\"{}\") \\ ", esc_typst_string(c)))
        .unwrap_or_default();

    let _ = writeln!(
        doc,
        r#"#rect(width: 100%, inset: 8pt, radius: 3pt, fill: luma(248), stroke: 0.5pt + luma(200))[
  #grid(
    columns: (1fr, 1fr),
    gutter: 8pt,
    [
      *Tositenumero:* {num} \
      *Päivämäärä:* {date} \
      *Selite:* {desc}
    ],
    [
      {ref_line}{corr_line}*Kirjattu:* {created} \
      *Tosite-ID:* #raw("{vid}")
    ],
  )
]
#v(8pt)
#table(
  columns: (12%, 44%, 14%, 15%, 15%),
  align: (left, left, left, right, right),
  stroke: (x: none, y: 0.4pt + luma(210)),
  inset: 5pt,
  table.header(
    [*Tili*], [*Tilin nimi / Riviselite*], [*ALV*], [*Debet €*], [*Kredit €*]
  ),
"#,
        num = esc(&v.display_number()),
        date = v.entry_date.format("%d.%m.%Y"),
        desc = esc(&v.description),
        ref_line = ref_line,
        corr_line = corr_line,
        created = v.committed_at.format("%d.%m.%Y %H:%M UTC"),
        vid = esc_typst_string(&v.id),
    );

    for line in &v.lines {
        let acc_name = input
            .account_names
            .get(&line.account_code)
            .map(String::as_str)
            .unwrap_or("");
        let mut label = esc(acc_name);
        if let Some(ref line_desc) = line.description {
            if !line_desc.trim().is_empty() {
                if !label.is_empty() {
                    label.push_str(" \\ #text(size: 8.5pt, fill: luma(90))[");
                    label.push_str(&esc(line_desc));
                    label.push(']');
                } else {
                    label = esc(line_desc);
                }
            }
        }
        let vat_cell = match (&line.vat_code, line.vat_amount) {
            (Some(code), Some(amt)) if !amt.is_zero() => {
                format!("{} ({} €)", esc(code), esc(&format_fi_eur(amt)))
            }
            (Some(code), _) => esc(code),
            _ => String::new(),
        };
        let (deb, cred) = match line.side {
            kirja_core::Side::Debit => (format_fi_eur(line.amount), String::new()),
            kirja_core::Side::Credit => (String::new(), format_fi_eur(line.amount)),
        };
        let _ = writeln!(
            doc,
            "  [{}], [{}], [{}], [{}], [{}],",
            esc(&line.account_code),
            label,
            vat_cell,
            esc(&deb),
            esc(&cred),
        );
    }

    let _ = writeln!(
        doc,
        "  table.cell(colspan: 3, fill: luma(235))[*YHTEENSÄ*], table.cell(fill: luma(235))[*{}*], table.cell(fill: luma(235))[*{}*],\n)",
        esc(&format_fi_eur(v.total_debit())),
        esc(&format_fi_eur(v.total_credit())),
    );

    doc.push_str("#v(12pt)\n#text(size: 10.5pt, weight: \"bold\")[Liitetyt kuitit / alkuperäistositteet]\n#v(4pt)\n");
    if input.receipts.is_empty() {
        doc.push_str("#text(size: 9pt, fill: luma(100))[Tositteeseen ei ole liitetty kuitteja.]\n");
    } else {
        doc.push_str(
            r#"#table(
  columns: (32%, 14%, 14%, 40%),
  align: (left, left, right, left),
  stroke: (x: none, y: 0.4pt + luma(215)),
  inset: 4pt,
  table.header([*Tiedosto*], [*Tyyppi*], [*Koko*], [*SHA-256*]),
"#,
        );
        for r in input.receipts {
            let _ = writeln!(
                doc,
                "  [{}], [{}], [{} t], [#text(size: 7.5pt)[#raw(\"{}\")]],",
                esc(&r.filename),
                esc(&r.mime_type),
                r.byte_size,
                esc_typst_string(&r.sha256_hex),
            );
        }
        doc.push_str(")\n");
    }

    compile_typst_to_pdf(doc)
}

/// Format a decimal quantity or VAT rate cleanly in Finnish style (comma decimal separator,
/// trimming unnecessary trailing zeros while keeping at least integer precision).
fn format_fi_number(d: rust_decimal::Decimal) -> String {
    let norm = d.normalize();
    norm.to_string().replace('.', ",")
}

/// Convert integer hundredths of a millimeter (`0.01 mm`) into a millimeter string
/// (e.g. `2378` -> `"23.78mm"`) without any floating-point arithmetic.
fn format_hundredth_mm(hundredths: usize) -> String {
    let whole = hundredths / 100;
    let frac = hundredths % 100;
    format!("{whole}.{frac:02}mm")
}

/// Convert integer barcode modules at exact `0.25 mm` per module into a millimeter string
/// using pure integer arithmetic (zero floating-point).
fn format_quarter_mm(modules: u32) -> String {
    format!("{}.{:02}mm", modules / 4, (modules % 4) * 25)
}

/// Render a Finnish standard sales invoice (*Lasku*) or credit note (*Hyvityslasku*) PDF
/// completely offline via embedded Typst, including *ALV-erittely*, *Tilisiirtolomake*,
/// copy-pasteable 54-digit *Virtuaaliviivakoodi*, and a vector ISO/IEC 15417 Code 128 Set C barcode.
pub fn render_invoice_pdf(
    org: &kirja_core::Organization,
    invoice: &kirja_core::Invoice,
) -> Result<Vec<u8>, ReportError> {
    use kirja_core::{
        build_epc_sepa_qr_payload, build_virtual_barcode, derive_fi_vat_id, encode_code128c,
        encode_qr_matrix, format_iban, InvoiceKind, InvoiceStatus,
    };

    let is_credit = invoice.kind == InvoiceKind::CreditNote;
    let sign_amount = |amt: rust_decimal::Decimal| -> String {
        if is_credit && !amt.is_zero() {
            format_fi_eur(-amt)
        } else {
            format_fi_eur(amt)
        }
    };

    let doc_title = if is_credit { "HYVITYSLASKU" } else { "LASKU" };
    let draft_badge = if invoice.status == InvoiceStatus::Draft {
        " #box(fill: rgb(\"#fef3c7\"), inset: (x: 5pt, y: 2pt), radius: 2pt)[#text(size: 8pt, weight: \"bold\", fill: rgb(\"#92400e\"))[LUONNOS]]"
    } else {
        ""
    };

    // Build seller address & legal identifiers
    let mut seller_lines: Vec<String> = Vec::new();
    if let Some(ref addr) = org.street_address {
        seller_lines.push(esc(addr));
    }
    let postal_city = match (
        &org.postal_code,
        org.city.as_ref().or(org.domicile.as_ref()),
    ) {
        (Some(pc), Some(c)) => Some(format!("{pc} {c}")),
        (None, Some(c)) => Some(c.clone()),
        (Some(pc), None) => Some(pc.clone()),
        (None, None) => None,
    };
    if let Some(pc_city) = postal_city {
        seller_lines.push(esc(&pc_city));
    }
    if let Some(ref y) = org.business_id {
        seller_lines.push(format!("Y-tunnus: {}", esc(y)));
    }
    let effective_vat_id = org.vat_id.clone().or_else(|| {
        if org.vat_registered {
            org.business_id.as_deref().and_then(derive_fi_vat_id)
        } else {
            None
        }
    });
    if org.vat_registered {
        if let Some(ref vid) = effective_vat_id {
            seller_lines.push(format!("ALV-tunnus: {} (ALV-rek.)", esc(vid)));
        } else {
            seller_lines.push("ALV-rekisterissä".to_string());
        }
    } else {
        seller_lines.push("Ei arvonlisäverovelvollinen".to_string());
    }
    if let Some(ref email) = org.email {
        seller_lines.push(esc(email));
    }
    if let Some(ref phone) = org.phone {
        seller_lines.push(format!("Puh. {}", esc(phone)));
    }

    // Build buyer address block
    let mut buyer_lines: Vec<String> = vec![format!("*{}*", esc(&invoice.buyer_name))];
    if let Some(ref bid) = invoice.buyer_business_id {
        buyer_lines.push(format!("Y-tunnus: {}", esc(bid)));
    }
    if let Some(ref addr) = invoice.buyer_address {
        buyer_lines.push(esc(addr));
    }
    let buyer_pc_city = match (&invoice.buyer_postal_code, &invoice.buyer_city) {
        (Some(pc), Some(c)) => Some(format!("{pc} {c}")),
        (None, Some(c)) => Some(c.clone()),
        (Some(pc), None) => Some(pc.clone()),
        (None, None) => None,
    };
    if let Some(pc_city) = buyer_pc_city {
        buyer_lines.push(esc(&pc_city));
    }
    if let Some(ref country) = invoice.buyer_country {
        if !country.eq_ignore_ascii_case("suomi") && !country.eq_ignore_ascii_case("finland") {
            buyer_lines.push(esc(country));
        }
    }

    let payment_terms_label = if invoice.payment_terms_days == 0 {
        "Heti".to_string()
    } else {
        format!("{} pv netto", invoice.payment_terms_days)
    };
    let formatted_ref = invoice.formatted_reference();

    // Compute or reuse virtual barcode for payable invoices
    let virtual_barcode = if !is_credit && invoice.total_gross > rust_decimal::Decimal::ZERO {
        invoice.virtual_barcode.clone().or_else(|| {
            org.iban.as_deref().and_then(|iban| {
                build_virtual_barcode(
                    iban,
                    invoice.total_gross,
                    &invoice.reference_number,
                    Some(invoice.due_date),
                )
                .ok()
            })
        })
    } else {
        None
    };

    let mut doc = String::with_capacity(8192);
    let _ = writeln!(
        doc,
        r#"#set page(
  paper: "a4",
  margin: (top: 16mm, bottom: 14mm, left: 16mm, right: 16mm),
)
#set text(font: "New Computer Modern", size: 9pt, lang: "fi")
#set par(leading: 0.55em)

#grid(
  columns: (1fr, 1fr),
  gutter: 14pt,
  [
    #text(size: 14pt, weight: "bold")[{seller_name}] \
    #v(2pt)
    #text(size: 8.5pt, fill: luma(65))[{seller_block}]
  ],
  align(right)[
    #text(size: 16pt, weight: "bold", tracking: 0.5pt)[{doc_title}]{draft_badge} \
    #v(4pt)
    #table(
      columns: (auto, auto),
      align: (right, right),
      stroke: none,
      inset: (x: 4pt, y: 2pt),
      [*Laskun numero:*], [*{inv_no}*],
      [*Päivämäärä:*], [{issue_date}],
      [*Eräpäivä:*], [*{due_date}*],
      [*Maksuehto:*], [{terms}],
      [*Viitenumero:*], [#raw("{ref_disp}")],
"#,
        seller_name = esc(&org.name),
        seller_block = seller_lines.join(" \\ "),
        doc_title = doc_title,
        draft_badge = draft_badge,
        inv_no = invoice.invoice_number,
        issue_date = invoice.issue_date.format("%d.%m.%Y"),
        due_date = invoice.due_date.format("%d.%m.%Y"),
        terms = esc(&payment_terms_label),
        ref_disp = esc_typst_string(&formatted_ref),
    );

    if let Some(d) = invoice.delivery_date {
        let _ = writeln!(doc, "      [*Toimituspäivä:*], [{}],", d.format("%d.%m.%Y"));
    }
    if let Some(ref our_ref) = invoice.our_reference {
        let _ = writeln!(doc, "      [*Viitteemme:*], [{}],", esc(our_ref));
    }
    if let Some(ref your_ref) = invoice.your_reference {
        let _ = writeln!(doc, "      [*Viitteenne:*], [{}],", esc(your_ref));
    }
    if let Some(ref rate) = invoice.late_interest_pct {
        if !is_credit {
            let _ = writeln!(
                doc,
                "      [*Viivästyskorko:*], [{} %],",
                esc(&rate.replace('.', ","))
            );
        }
    }

    let _ = writeln!(
        doc,
        r#"    )
  ]
)

#v(10pt)
#rect(width: 56%, inset: 8pt, radius: 2pt, fill: luma(250), stroke: 0.4pt + luma(210))[
  #text(size: 7.5pt, weight: "bold", fill: luma(100))[LASKUTUSOSOITE] \
  #v(2pt)
  {buyer_block}
]

#v(12pt)
#table(
  columns: (38%, 9%, 8%, 13%, 8%, 12%, 12%),
  align: (left, right, left, right, right, right, right),
  stroke: (x: none, y: 0.4pt + luma(215)),
  inset: (x: 4pt, y: 5pt),
  table.header(
    [*Kuvaus*], [*Määrä*], [*Yks.*], [*à-hinta*], [*ALV %*], [*Veroton €*], [*Yhteensä €*]
  ),
"#,
        buyer_block = buyer_lines.join(" \\ "),
    );

    for line in &invoice.lines {
        let _ = writeln!(
            doc,
            "  [{}], [{}], [{}], [{}], [{} %], [{}], [{}],",
            esc(&line.description),
            esc(&format_fi_number(line.quantity)),
            esc(&line.unit),
            esc(&format_fi_eur(line.unit_price_net)),
            esc(&format_fi_number(line.vat_rate)),
            esc(&sign_amount(line.line_net)),
            esc(&sign_amount(line.line_gross)),
        );
    }

    doc.push_str(")\n#v(10pt)\n");

    let mut notes_parts: Vec<String> = Vec::new();
    if let Some(ref n) = invoice.notes {
        notes_parts.push(format!("*Lisätiedot:* \\ {}", esc(n)));
    }
    if !org.vat_registered {
        notes_parts.push(
            "#text(size: 8pt, fill: luma(80))[Myyjä ei ole arvonlisäverovelvollinen (ALV 0 %).]"
                .to_string(),
        );
    }
    if let Some(ref footer) = org.invoice_footer {
        notes_parts.push(format!("#text(size: 8pt, fill: luma(80))[{}]", esc(footer)));
    }

    let breakdown = invoice.vat_breakdown();
    let total_label = if is_credit {
        "HYVITETTÄVÄ YHTEENSÄ"
    } else {
        "MAKSETTAVA YHTEENSÄ"
    };

    let _ = writeln!(
        doc,
        r#"#grid(
  columns: (1fr, 78mm),
  gutter: 12pt,
  [
    {notes_block}
  ],
  [
    #table(
      columns: (22%, 26%, 24%, 28%),
      align: (left, right, right, right),
      stroke: (x: none, y: 0.4pt + luma(215)),
      inset: 4pt,
      table.header([*ALV %*], [*Veroton €*], [*ALV €*], [*Yhteensä €*]),
"#,
        notes_block = notes_parts.join(" \\ #v(4pt) "),
    );

    for row in &breakdown {
        let _ = writeln!(
            doc,
            "      [{} %], [{}], [{}], [{}],",
            esc(&format_fi_number(row.vat_rate)),
            esc(&sign_amount(row.net_amount)),
            esc(&sign_amount(row.vat_amount)),
            esc(&sign_amount(row.gross_amount)),
        );
    }

    let _ = writeln!(
        doc,
        r#"      table.cell(colspan: 3, fill: luma(240))[*Veroton yhteensä*], table.cell(fill: luma(240))[{}],
      table.cell(colspan: 3, fill: luma(240))[*ALV yhteensä*], table.cell(fill: luma(240))[{}],
      table.cell(colspan: 3, fill: luma(225))[*{}*], table.cell(fill: luma(225))[*{} €*],
    )
  ]
)
"#,
        esc(&sign_amount(invoice.subtotal_net)),
        esc(&sign_amount(invoice.total_vat)),
        total_label,
        esc(&sign_amount(invoice.total_gross)),
    );

    // Bottom Payment Slip (Tilisiirtolomake) + Virtual Barcode + Code 128C Vector Barcode
    if !is_credit {
        let iban_disp = org
            .iban
            .as_deref()
            .map(format_iban)
            .unwrap_or_else(|| "(IBAN puuttuu — lisää yrityksen tiedoista)".to_string());
        let bic_disp = org.bic.as_deref().unwrap_or("—");

        let _ = writeln!(
            doc,
            r#"#v(1fr)
#line(length: 100%, stroke: (paint: luma(160), thickness: 0.5pt, dash: "dashed"))
#v(6pt)
#text(size: 8pt, weight: "bold", tracking: 0.5pt, fill: luma(70))[TILISIIRTOLOMAKE / MAKSUTIEDOT]
#v(3pt)
#rect(width: 100%, inset: 8pt, radius: 2pt, stroke: 0.7pt + luma(90))[
  #grid(
    columns: (1fr, 1fr),
    gutter: 10pt,
    [
      #text(size: 7.5pt, fill: luma(90))[Saajan tilinumero (IBAN)] \
      *#raw("{iban}")* #h(6pt) #text(size: 8pt, fill: luma(80))[BIC: {bic}] \
      #v(4pt)
      #text(size: 7.5pt, fill: luma(90))[Saaja] \
      *{seller}* \
      #v(4pt)
      #text(size: 7.5pt, fill: luma(90))[Maksaja] \
      {buyer}
    ],
    [
      #table(
        columns: (42%, 58%),
        align: (left, right),
        stroke: 0.4pt + luma(200),
        inset: 4pt,
        [*Viitenumero*], [*#raw("{ref_disp}")*],
        [*Eräpäivä*], [*{due_date}*],
        [*Maksettava €*], [*#text(size: 10.5pt)[{gross} €]*],
      )
    ]
  )
"#,
            iban = esc_typst_string(&iban_disp),
            bic = esc(bic_disp),
            seller = esc(&org.name),
            buyer = esc(&invoice.buyer_name),
            ref_disp = esc_typst_string(&formatted_ref),
            due_date = invoice.due_date.format("%d.%m.%Y"),
            gross = esc(&format_fi_eur(invoice.total_gross)),
        );

        let epc_qr = if invoice.total_gross > rust_decimal::Decimal::ZERO {
            org.iban.as_deref().and_then(|iban| {
                build_epc_sepa_qr_payload(
                    &org.name,
                    iban,
                    org.bic.as_deref(),
                    invoice.total_gross,
                    Some(&invoice.reference_number),
                    None,
                )
                .ok()
                .and_then(|payload| encode_qr_matrix(payload.as_bytes()).ok())
            })
        } else {
            None
        };

        if virtual_barcode.is_some() || epc_qr.is_some() {
            let _ = writeln!(
                doc,
                "  #v(6pt)\n  #line(length: 100%, stroke: 0.4pt + luma(210))\n  #v(5pt)"
            );
            let _ = writeln!(
                doc,
                "  #grid(\n    columns: (1fr, auto),\n    gutter: 10pt,\n    align: (left + horizon, center + horizon),\n    ["
            );

            if let Some(ref vbc) = virtual_barcode {
                let _ = writeln!(
                    doc,
                    "      #text(size: 7.5pt, fill: luma(80))[Virtuaaliviivakoodi (kopioitava verkkopankkiin):] \\\n      #text(size: 8.2pt)[#raw(\"{vbc}\")]",
                    vbc = esc_typst_string(vbc),
                );
                if let Ok(encoded) = encode_code128c(vbc) {
                    // 0.25 mm per module -> 352 modules = 88.00 mm width (FKL max 105 mm), 13.5 mm height (FKL min 12.7 mm)
                    let total_w = format_quarter_mm(encoded.total_modules);
                    let _ = writeln!(
                        doc,
                        "      #v(5pt)\n      #box(width: {total_w}, height: 13.5mm, fill: white)["
                    );
                    for bar in &encoded.bars {
                        let dx = format_quarter_mm(bar.x_modules);
                        let bw = format_quarter_mm(bar.width_modules);
                        let _ = writeln!(
                            doc,
                            "        #place(top + left, dx: {dx}, dy: 0mm)[#rect(width: {bw}, height: 13.5mm, fill: black, stroke: none)]"
                        );
                    }
                    doc.push_str("      ]\n");
                }
            }
            doc.push_str("    ],\n    [\n");

            if let Some(ref qr) = epc_qr {
                // Target ~23-24 mm physical QR square using exact integer hundredths of a millimeter.
                let pitch_hmm = (2300 / qr.size).clamp(35, 80);
                let quiet_modules = 2usize;
                let total_hmm = (qr.size + 2 * quiet_modules) * pitch_hmm;
                let total_mm = format_hundredth_mm(total_hmm);
                let mod_h = format_hundredth_mm(pitch_hmm);
                let _ = writeln!(
                    doc,
                    "      #align(center)[#box(width: {total_mm}, height: {total_mm}, fill: white)["
                );
                for (y, x, w) in qr.dark_runs() {
                    let dx = format_hundredth_mm((x + quiet_modules) * pitch_hmm);
                    let dy = format_hundredth_mm((y + quiet_modules) * pitch_hmm);
                    let rw = format_hundredth_mm(w * pitch_hmm);
                    let _ = writeln!(
                        doc,
                        "        #place(top + left, dx: {dx}, dy: {dy})[#rect(width: {rw}, height: {mod_h}, fill: black, stroke: none)]"
                    );
                }
                doc.push_str(
                    "      ]\\\n      #v(2pt)\n      #text(size: 6.5pt, fill: luma(90))[EPC SEPA QR]]\n",
                );
            }

            doc.push_str("    ]\n  )\n");
        }

        doc.push_str("]\n");
    }

    compile_typst_to_pdf(doc)
}
