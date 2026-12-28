use std::fmt::Write;
use std::sync::OnceLock;

use chrono::{Datelike, Local};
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
    TuloslaskelmaReport, VatReturnField,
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
        let now = Local::now().date_naive();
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

/// Escape text from the user or a file, so that Typst shows it as it is.
pub(crate) fn esc(s: &str) -> String {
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

pub(crate) fn esc_typst_string(s: &str) -> String {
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

pub(crate) fn typst_preamble(h: &ReportHeader) -> String {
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
    #text(size: 15pt, weight: "bold", "{title}") \
    #text(size: 11pt, weight: "semibold", "{org}"){domicile}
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
        // Strings and not markup: a name such as "1. Myynti" would become a list.
        title = esc_typst_string(&h.title),
        org = esc_typst_string(&h.organization_name),
        domicile = domicile_line,
        bid = bid_line,
        fy = esc(&h.fiscal_year_name),
        start = h.period_start.format("%d.%m.%Y"),
        end = h.period_end.format("%d.%m.%Y"),
        ccy = esc(&h.currency),
    )
}

pub fn build_paivakirja_typst_source(r: &PaivakirjaReport) -> String {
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
            "  table.cell(colspan: 5, fill: luma(245))[*{}* #h(8pt) {} #h(8pt) {} \\ #text(size: 7.5pt, fill: luma(100))[Tosite-ID: #raw(\"{}\")]],",
            esc(&v.display_number),
            v.entry_date.format("%d.%m.%Y"),
            esc(&v.description),
            esc_typst_string(&v.voucher_id),
        );
        if v.lines.is_empty() {
            doc.push_str(
                "  [], [], [#text(size: 8.5pt, fill: luma(100))[_Ei vientirivejä (0,00 €)_]], [], [],\n",
            );
            continue;
        }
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

    doc
}

pub fn render_paivakirja_pdf(r: &PaivakirjaReport) -> Result<Vec<u8>, ReportError> {
    compile_typst_to_pdf(build_paivakirja_typst_source(r))
}

pub fn render_paakirja_pdf(r: &PaakirjaReport) -> Result<Vec<u8>, ReportError> {
    compile_typst_to_pdf(build_paakirja_typst_source(r))
}

pub(crate) fn build_paakirja_typst_source(r: &PaakirjaReport) -> String {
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
        if !acc.opening_balance.is_zero() {
            let _ = writeln!(
                doc,
                "  [], [], [Alkusaldo], [], [], [{}],",
                esc(&format_fi_eur(acc.opening_balance)),
            );
        }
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
    doc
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

    doc.push_str("  table.cell(colspan: 5, fill: luma(228))[*ALV-ilmoitus OmaVerossa*],\n");
    for row in &r.vat_return {
        let (label, amount) = (esc(&row.label), esc(&format_fi_eur(row.amount)));
        let (fill, bold) = match row.field {
            VatReturnField::NetVat => (228, "*"),
            _ => (245, ""),
        };
        let _ = writeln!(
            doc,
            "  table.cell(colspan: 4, fill: luma({fill}))[{bold}{label}{bold}], table.cell(fill: luma({fill}))[{bold}{amount}{bold}],",
        );
    }
    doc.push_str(")\n");
    for note in &r.notes {
        let _ = writeln!(doc, "\n*Huom!* {}", esc(note));
    }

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

    if v.lines.is_empty() {
        doc.push_str(
            "  table.cell(colspan: 5)[#text(size: 9pt, fill: luma(100))[_Ei vientirivejä (0,00 € muistiotosite)_]],\n",
        );
    }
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

/// Format a decimal quantity or VAT rate cleanly in the requested invoice language
/// (comma decimal separator for Finnish/Swedish, dot for English).
fn format_inv_number(d: rust_decimal::Decimal, lang: kirja_core::InvoiceLanguage) -> String {
    let norm = d.normalize();
    let s = norm.to_string();
    match lang {
        kirja_core::InvoiceLanguage::En => s,
        kirja_core::InvoiceLanguage::Fi | kirja_core::InvoiceLanguage::Sv => s.replace('.', ","),
    }
}

/// Format an English EUR amount accurately (`1,234.56` and `-1,234.56`).
fn format_en_eur_exact(amount: rust_decimal::Decimal) -> String {
    let fi = format_fi_eur(amount);
    if let Some((int_part, frac_part)) = fi.split_once(',') {
        format!("{}.{}", int_part.replace(' ', ","), frac_part)
    } else {
        fi.replace(' ', ",")
    }
}

/// Format an EUR amount in the invoice's language (`Fi`/`Sv` -> `1 234,56`, `En` -> `1,234.56`).
fn format_localized_eur(
    amount: rust_decimal::Decimal,
    lang: kirja_core::InvoiceLanguage,
) -> String {
    match lang {
        kirja_core::InvoiceLanguage::Fi | kirja_core::InvoiceLanguage::Sv => format_fi_eur(amount),
        kirja_core::InvoiceLanguage::En => format_en_eur_exact(amount),
    }
}

/// Localized labels for Finnish (`fi`), English (`en`), and Swedish (`sv`) invoices
/// and the official Finance Finland (Finanssiala ry / FKL) SEPA Credit Transfer form.
pub(crate) struct InvoiceLabels {
    typst_lang: &'static str,
    title_invoice: &'static str,
    title_credit_note: &'static str,
    draft_badge: &'static str,
    business_id: &'static str,
    vat_id: &'static str,
    vat_reg_suffix: &'static str,
    vat_registered: &'static str,
    not_vat_registered: &'static str,
    not_vat_note: &'static str,
    phone_prefix: &'static str,
    invoice_number: &'static str,
    issue_date: &'static str,
    due_date: &'static str,
    payment_terms: &'static str,
    terms_immediate: &'static str,
    terms_days_suffix: &'static str,
    reference_number: &'static str,
    delivery_date: &'static str,
    our_reference: &'static str,
    your_reference: &'static str,
    late_interest: &'static str,
    statutory_interest: &'static str,
    billing_address: &'static str,
    col_description: &'static str,
    col_qty: &'static str,
    col_unit: &'static str,
    col_unit_price: &'static str,
    col_vat_pct: &'static str,
    col_net_eur: &'static str,
    col_total_eur: &'static str,
    notes_heading: &'static str,
    vat_col_rate: &'static str,
    vat_col_net: &'static str,
    vat_col_vat: &'static str,
    vat_col_gross: &'static str,
    subtotal_net: &'static str,
    total_vat: &'static str,
    total_due: &'static str,
    total_credit: &'static str,
    // Official Finance Finland SEPA Credit Transfer slip labels
    slip_vertical_title: &'static str,
    slip_recipient_account: &'static str,
    slip_recipient: &'static str,
    slip_payer: &'static str,
    slip_signature: &'static str,
    slip_from_account: &'static str,
    slip_ref_no: &'static str,
    slip_due_date: &'static str,
    slip_euro: &'static str,
    slip_missing_iban: &'static str,
    slip_virtual_barcode: &'static str,
    slip_disclaimer: &'static str,
}

impl InvoiceLabels {
    pub(crate) fn for_lang(lang: kirja_core::InvoiceLanguage) -> Self {
        match lang {
            kirja_core::InvoiceLanguage::Fi => Self {
                typst_lang: "fi",
                title_invoice: "LASKU",
                title_credit_note: "HYVITYSLASKU",
                draft_badge: "LUONNOS",
                business_id: "Y-tunnus",
                vat_id: "ALV-tunnus",
                vat_reg_suffix: "(ALV-rek.)",
                vat_registered: "ALV-rekisterissä",
                not_vat_registered: "Ei arvonlisäverovelvollinen",
                not_vat_note: "Myyjä ei ole arvonlisäverovelvollinen (ALV 0 %).",
                phone_prefix: "Puh.",
                invoice_number: "Laskun numero:",
                issue_date: "Päivämäärä:",
                due_date: "Eräpäivä:",
                payment_terms: "Maksuehto:",
                terms_immediate: "Heti",
                terms_days_suffix: "pv netto",
                reference_number: "Viitenumero:",
                delivery_date: "Toimituspäivä:",
                our_reference: "Viitteemme:",
                your_reference: "Viitteenne:",
                late_interest: "Viivästyskorko:",
                statutory_interest: "korkolain mukainen",
                billing_address: "LASKUTUSOSOITE",
                col_description: "Kuvaus",
                col_qty: "Määrä",
                col_unit: "Yks.",
                col_unit_price: "à-hinta",
                col_vat_pct: "ALV %",
                col_net_eur: "Veroton €",
                col_total_eur: "Yhteensä €",
                notes_heading: "Lisätiedot:",
                vat_col_rate: "ALV %",
                vat_col_net: "Veroton €",
                vat_col_vat: "ALV €",
                vat_col_gross: "Yhteensä €",
                subtotal_net: "Veroton yhteensä",
                total_vat: "ALV yhteensä",
                total_due: "MAKSETTAVA YHTEENSÄ",
                total_credit: "HYVITETTÄVÄ YHTEENSÄ",
                slip_vertical_title: "TILISIIRTO",
                slip_recipient_account: "Saajan \\ tilinumero",
                slip_recipient: "Saaja",
                slip_payer: "Maksajan \\ nimi ja \\ osoite",
                slip_signature: "Allekirjoitus",
                slip_from_account: "Tililtä \\ nro",
                slip_ref_no: "Viitenro",
                slip_due_date: "Eräpäivä",
                slip_euro: "Euro",
                slip_missing_iban: "(IBAN puuttuu — lisää yrityksen tiedoista)",
                slip_virtual_barcode: "Virtuaaliviivakoodi:",
                slip_disclaimer: "Maksu välitetään saajalle maksujenvälityksen yleisten ehtojen mukaisesti ja vain maksajan ilmoittaman tilinumeron perusteella.",
            },
            kirja_core::InvoiceLanguage::En => Self {
                typst_lang: "en",
                title_invoice: "INVOICE",
                title_credit_note: "CREDIT NOTE",
                draft_badge: "DRAFT",
                business_id: "Business ID",
                vat_id: "VAT ID",
                vat_reg_suffix: "(VAT reg.)",
                vat_registered: "VAT registered",
                not_vat_registered: "Not VAT registered",
                not_vat_note: "Seller is not VAT registered (VAT 0%).",
                phone_prefix: "Tel.",
                invoice_number: "Invoice number:",
                issue_date: "Invoice date:",
                due_date: "Due date:",
                payment_terms: "Payment terms:",
                terms_immediate: "Immediate",
                terms_days_suffix: "days net",
                reference_number: "Reference number:",
                delivery_date: "Delivery date:",
                our_reference: "Our reference:",
                your_reference: "Your reference:",
                late_interest: "Late payment interest:",
                statutory_interest: "under the Finnish Interest Act",
                billing_address: "BILLING ADDRESS",
                col_description: "Description",
                col_qty: "Qty",
                col_unit: "Unit",
                col_unit_price: "Unit price",
                col_vat_pct: "VAT %",
                col_net_eur: "Net €",
                col_total_eur: "Total €",
                notes_heading: "Notes:",
                vat_col_rate: "VAT %",
                vat_col_net: "Net €",
                vat_col_vat: "VAT €",
                vat_col_gross: "Total €",
                subtotal_net: "Subtotal (excl. VAT)",
                total_vat: "VAT total",
                total_due: "TOTAL DUE",
                total_credit: "TOTAL CREDIT",
                slip_vertical_title: "CREDIT TRANSFER",
                slip_recipient_account: "Recipient's \\ account \\ number",
                slip_recipient: "Recipient",
                slip_payer: "Payer's \\ name and \\ address",
                slip_signature: "Signature",
                slip_from_account: "From account \\ no",
                slip_ref_no: "Ref. No",
                slip_due_date: "Due date",
                slip_euro: "Euro",
                slip_missing_iban: "(IBAN missing — add in organization settings)",
                slip_virtual_barcode: "Virtual barcode:",
                slip_disclaimer: "The payment will be cleared for the recipient in accordance with the General terms for payment transmission and only on the basis of the account number given by the payer",
            },
            kirja_core::InvoiceLanguage::Sv => Self {
                typst_lang: "sv",
                title_invoice: "FAKTURA",
                title_credit_note: "KREDITFAKTURA",
                draft_badge: "UTKAST",
                business_id: "FO-nummer",
                vat_id: "Momsnummer",
                vat_reg_suffix: "(Momsreg.)",
                vat_registered: "Momsregistrerad",
                not_vat_registered: "Ej momsskyldig",
                not_vat_note: "Säljaren är inte momsskyldig (Moms 0 %).",
                phone_prefix: "Tel.",
                invoice_number: "Fakturanummer:",
                issue_date: "Fakturadatum:",
                due_date: "Förfallodag:",
                payment_terms: "Betalningsvillkor:",
                terms_immediate: "Genast",
                terms_days_suffix: "dagar netto",
                reference_number: "Referensnummer:",
                delivery_date: "Leveransdatum:",
                our_reference: "Vår referens:",
                your_reference: "Er referens:",
                late_interest: "Dröjsmålsränta:",
                statutory_interest: "enligt räntelagen",
                billing_address: "FAKTURERINGSADRESS",
                col_description: "Beskrivning",
                col_qty: "Antal",
                col_unit: "Enh.",
                col_unit_price: "À-pris",
                col_vat_pct: "Moms %",
                col_net_eur: "Exkl. moms €",
                col_total_eur: "Totalt €",
                notes_heading: "Tilläggsuppgifter:",
                vat_col_rate: "Moms %",
                vat_col_net: "Exkl. moms €",
                vat_col_vat: "Moms €",
                vat_col_gross: "Totalt €",
                subtotal_net: "Totalt exkl. moms",
                total_vat: "Moms totalt",
                total_due: "ATT BETALA TOTALT",
                total_credit: "ATT KREDITERA TOTALT",
                slip_vertical_title: "GIRERING",
                slip_recipient_account: "Mottagarens \\ kontonummer",
                slip_recipient: "Mottagare",
                slip_payer: "Betalarens \\ namn och \\ adress",
                slip_signature: "Underskrift",
                slip_from_account: "Från konto \\ nr",
                slip_ref_no: "Ref. nr",
                slip_due_date: "Förfallodag",
                slip_euro: "Euro",
                slip_missing_iban: "(IBAN saknas — lägg till i företagets uppgifter)",
                slip_virtual_barcode: "Virtuell streckkod:",
                slip_disclaimer: "Betalningen förmedlas till mottagaren enligt de allmänna villkoren för betalningsförmedling och endast på basis av det kontonummer som betalaren uppgett.",
            },
        }
    }

    pub(crate) fn title(&self, kind: kirja_core::InvoiceKind) -> &'static str {
        match kind {
            kirja_core::InvoiceKind::Invoice => self.title_invoice,
            kirja_core::InvoiceKind::CreditNote => self.title_credit_note,
        }
    }

    pub(crate) fn payment_terms(&self, days: i64) -> String {
        if days == 0 {
            self.terms_immediate.to_string()
        } else {
            format!("{days} {}", self.terms_days_suffix)
        }
    }

    /// Late payment interest with its label, as one text for a Finvoice file.
    pub(crate) fn late_interest_text(&self, percent: &str) -> String {
        format!("{} {percent}", self.late_interest.trim_end_matches(':'))
    }
}

/// A percentage as on the invoice (`11,5 %`, in English `11.5%`).
pub(crate) fn late_interest_percent(rate: &str, lang: kirja_core::InvoiceLanguage) -> String {
    match lang {
        kirja_core::InvoiceLanguage::En => format!("{}%", rate.replace(',', ".")),
        kirja_core::InvoiceLanguage::Fi | kirja_core::InvoiceLanguage::Sv => {
            format!("{} %", rate.replace('.', ","))
        }
    }
}

/// Late payment interest of an invoice without a rate, as one text for a Finvoice file.
pub(crate) fn statutory_interest_text(language: kirja_core::InvoiceLanguage) -> &'static str {
    match language {
        kirja_core::InvoiceLanguage::Fi => "Korkolain mukainen viivästyskorko",
        kirja_core::InvoiceLanguage::En => "Late payment interest under the Finnish Interest Act",
        kirja_core::InvoiceLanguage::Sv => "Dröjsmålsränta enligt räntelagen",
    }
}

/// The text that the law requires on an invoice for a 0 % sale of this kind.
///
/// Source: vero.fi, VAT invoice requirements (48090), 5.1.12 and 5.1.19, and the guides on
/// construction services (48625), 5.1, and scrap metal (48512), 4. The last two ask to state the
/// reason for the reverse charge, such as the section of the VAT Act.
pub(crate) fn vat_reason_text(
    reason: kirja_core::VatReason,
    language: kirja_core::InvoiceLanguage,
) -> &'static str {
    use kirja_core::InvoiceLanguage::{En, Fi, Sv};
    use kirja_core::VatReason::{Construction, EuGoods, EuService, ScrapMetal};
    match (reason, language) {
        (EuService, Fi) => "Käännetty verovelvollisuus",
        (EuService, En) => "Reverse charge",
        (EuService, Sv) => "Omvänd betalningsskyldighet",
        (EuGoods, Fi) => "ALV 0 % yhteisömyynti",
        (EuGoods, En) => "VAT 0 % Intra-Community supply",
        (EuGoods, Sv) => "Moms 0 % gemenskapsintern försäljning",
        (Construction, Fi) => "Käännetty verovelvollisuus, AVL 8 c §",
        (Construction, En) => "Reverse charge, Finnish VAT Act section 8 c",
        (Construction, Sv) => "Omvänd betalningsskyldighet, MomsL 8 c §",
        (ScrapMetal, Fi) => "Käännetty verovelvollisuus, AVL 8 d §",
        (ScrapMetal, En) => "Reverse charge, Finnish VAT Act section 8 d",
        (ScrapMetal, Sv) => "Omvänd betalningsskyldighet, MomsL 8 d §",
    }
}

/// The texts of [`vat_reason_text`] that the invoice needs, each once. A text that the user has
/// already written in the notes or the footer is left out.
pub(crate) fn missing_vat_reason_texts(
    org: &kirja_core::Organization,
    invoice: &kirja_core::Invoice,
) -> Vec<&'static str> {
    // Spaces, hyphens and capitals vary in what people write.
    let plain = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '‑' | '–'))
            .flat_map(char::to_lowercase)
            .collect()
    };
    let written = [invoice.notes.as_deref(), org.invoice_footer.as_deref()]
        .map(|text| plain(text.unwrap_or_default()));
    let mut texts: Vec<&'static str> = Vec::new();
    for reason in invoice.vat_reasons() {
        let text = vat_reason_text(reason, invoice.language);
        let needed = plain(text);
        // "Yhteisömyynti" is enough without the rate, which the lines have.
        let needed = needed
            .split_once("0%")
            .map_or(needed.as_str(), |(_, reason)| reason);
        if !written.iter().any(|w| w.contains(needed)) {
            texts.push(text);
        }
    }
    texts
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

/// Build the raw Typst markup for a Finnish/English/Swedish invoice or credit note PDF,
/// including the official Finance Finland (Finanssiala ry / FKL) SEPA Credit Transfer form
/// (*Tilisiirto* / *Credit Transfer* / *Girering*), EPC SEPA QR code, 54-digit virtual barcode,
/// and ISO/IEC 15417 Code 128 Set C vector barcode.
pub fn build_invoice_typst_source(
    org: &kirja_core::Organization,
    invoice: &kirja_core::Invoice,
) -> Result<String, ReportError> {
    use kirja_core::{
        build_epc_sepa_qr_payload, build_virtual_barcode, derive_fi_vat_id, encode_code128c,
        encode_qr_matrix, find_country, format_iban, resolve_bank_name, InvoiceKind,
        InvoiceLanguage, InvoiceStatus,
    };

    let lang = invoice.language;
    let l = InvoiceLabels::for_lang(lang);
    let is_credit = invoice.kind == InvoiceKind::CreditNote;
    let sign_amount = |amt: rust_decimal::Decimal| -> String {
        if is_credit && !amt.is_zero() {
            format_localized_eur(-amt, lang)
        } else {
            format_localized_eur(amt, lang)
        }
    };

    let doc_title = l.title(invoice.kind);
    let draft_badge = if invoice.status == InvoiceStatus::Draft {
        format!(
            " #box(fill: rgb(\"#fef3c7\"), inset: (x: 5pt, y: 2pt), radius: 2pt)[#text(size: 8pt, weight: \"bold\", fill: rgb(\"#92400e\"))[{}]]",
            l.draft_badge
        )
    } else {
        String::new()
    };

    // Build seller address & legal identifiers
    let mut seller_lines: Vec<String> = Vec::new();
    let mut seller_slip_lines: Vec<String> = vec![esc(&org.name)];
    if let Some(ref addr) = org.street_address {
        seller_lines.push(esc(addr));
        seller_slip_lines.push(esc(addr));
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
    if let Some(ref pc_city) = postal_city {
        seller_lines.push(esc(pc_city));
        seller_slip_lines.push(esc(pc_city));
    }
    if let Some(ref y) = org.business_id {
        seller_lines.push(format!("{}: {}", l.business_id, esc(y)));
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
            seller_lines.push(format!("{}: {} {}", l.vat_id, esc(vid), l.vat_reg_suffix));
        } else {
            seller_lines.push(l.vat_registered.to_string());
        }
    } else {
        seller_lines.push(l.not_vat_registered.to_string());
    }
    if let Some(ref email) = org.email {
        seller_lines.push(esc(email));
    }
    if let Some(ref phone) = org.phone {
        seller_lines.push(format!("{} {}", l.phone_prefix, esc(phone)));
    }

    // Build buyer address block (for invoice header & SEPA Credit Transfer slip)
    let mut buyer_lines: Vec<String> = vec![format!("*{}*", esc(&invoice.buyer_name))];
    let mut payer_slip_lines: Vec<String> = vec![esc(&invoice.buyer_name)];
    if let Some(ref bid) = invoice.buyer_business_id {
        buyer_lines.push(format!("{}: {}", l.business_id, esc(bid)));
    }
    if let Some(ref vat_id) = invoice.buyer_vat_id {
        buyer_lines.push(format!("{}: {}", l.vat_id, esc(vat_id)));
    }
    if let Some(ref addr) = invoice.buyer_address {
        buyer_lines.push(esc(addr));
        payer_slip_lines.push(esc(addr));
    }
    let buyer_pc_city = match (&invoice.buyer_postal_code, &invoice.buyer_city) {
        (Some(pc), Some(c)) => Some(format!("{pc} {c}")),
        (None, Some(c)) => Some(c.clone()),
        (Some(pc), None) => Some(pc.clone()),
        (None, None) => None,
    };
    if let Some(ref pc_city) = buyer_pc_city {
        buyer_lines.push(esc(pc_city));
        payer_slip_lines.push(esc(pc_city));
    }
    if let Some(ref country) = invoice.buyer_country {
        // A code gets its name in the language of the invoice. Names saved by earlier versions are
        // printed as they are.
        let known = find_country(country);
        let name = match known {
            Some(c) if c.code == country => c.name(lang),
            _ => country,
        };
        if known.is_none_or(|c| c.code != "FI") {
            buyer_lines.push(esc(name));
            payer_slip_lines.push(esc(name));
        }
    }

    let payment_terms_label = l.payment_terms(invoice.payment_terms_days);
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

    let mut doc = String::with_capacity(12288);
    let _ = writeln!(
        doc,
        r#"#set page(
  paper: "a4",
  margin: (top: 16mm, bottom: 12mm, left: 16mm, right: 16mm),
)
#set text(font: "New Computer Modern", size: 9pt, lang: "{typst_lang}")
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
      [*{lbl_inv_no}*], [*{inv_no}*],
      [*{lbl_issue_date}*], [{issue_date}],
      [*{lbl_due_date}*], [*{due_date}*],
      [*{lbl_terms}*], [{terms}],
      [*{lbl_ref_no}*], [#raw("{ref_disp}")],
"#,
        typst_lang = l.typst_lang,
        seller_name = esc(&org.name),
        seller_block = seller_lines.join(" \\ "),
        doc_title = doc_title,
        draft_badge = draft_badge,
        lbl_inv_no = l.invoice_number,
        inv_no = invoice.invoice_number,
        lbl_issue_date = l.issue_date,
        issue_date = invoice.issue_date.format("%d.%m.%Y"),
        lbl_due_date = l.due_date,
        due_date = invoice.due_date.format("%d.%m.%Y"),
        lbl_terms = l.payment_terms,
        terms = esc(&payment_terms_label),
        lbl_ref_no = l.reference_number,
        ref_disp = esc_typst_string(&formatted_ref),
    );

    if let Some(d) = invoice.delivery_date {
        let _ = writeln!(
            doc,
            "      [*{}*], [{}],",
            l.delivery_date,
            d.format("%d.%m.%Y")
        );
    }
    if let Some(ref our_ref) = invoice.our_reference {
        let _ = writeln!(doc, "      [*{}*], [{}],", l.our_reference, esc(our_ref));
    }
    if let Some(ref your_ref) = invoice.your_reference {
        let _ = writeln!(doc, "      [*{}*], [{}],", l.your_reference, esc(your_ref));
    }
    if let Some(late) = invoice.late_interest().filter(|_| !is_credit) {
        let text = match late {
            kirja_core::LateInterest::Statutory => l.statutory_interest.to_string(),
            kirja_core::LateInterest::Rate(rate) => late_interest_percent(rate, lang),
        };
        let _ = writeln!(doc, "      [*{}*], [{}],", l.late_interest, esc(&text));
    }

    let _ = writeln!(
        doc,
        r#"    )
  ]
)

#v(10pt)
#rect(width: 56%, inset: 8pt, radius: 2pt, fill: luma(250), stroke: 0.4pt + luma(210))[
  #text(size: 7.5pt, weight: "bold", fill: luma(100))[{lbl_billing}] \
  #v(2pt)
  {buyer_block}
]

#v(12pt)
#table(
  columns: (34%, 8%, 7%, 13%, 10%, 15%, 13%),
  align: (left, right, left, right, right, right, right),
  stroke: (x: none, y: 0.4pt + luma(215)),
  inset: (x: 4pt, y: 5pt),
  table.header(
    [*{c_desc}*], [*{c_qty}*], [*{c_unit}*], [*{c_price}*], [*{c_vat}*], [*{c_net}*], [*{c_tot}*]
  ),
"#,
        lbl_billing = l.billing_address,
        buyer_block = buyer_lines.join(" \\ "),
        c_desc = l.col_description,
        c_qty = l.col_qty,
        c_unit = l.col_unit,
        c_price = l.col_unit_price,
        c_vat = l.col_vat_pct,
        c_net = l.col_net_eur,
        c_tot = l.col_total_eur,
    );

    let pct_suffix = match lang {
        InvoiceLanguage::En => "%",
        InvoiceLanguage::Fi | InvoiceLanguage::Sv => " %",
    };

    // The VAT rate is not marked when the buyer is liable for the VAT (vero.fi, 5.1.9).
    let rate_cell = |rate: rust_decimal::Decimal, reverse_charge: bool| {
        if reverse_charge {
            "–".to_string()
        } else {
            format!("{}{pct_suffix}", esc(&format_inv_number(rate, lang)))
        }
    };
    // When other sales are on the same invoice, the lines tell which ones it concerns.
    let is_mixed = invoice
        .lines
        .windows(2)
        .any(|pair| pair[0].vat_reason != pair[1].vat_reason);

    for line in &invoice.lines {
        let mark = match line.vat_reason {
            Some(reason) if is_mixed => format!(
                " \\ #text(size: 7.5pt, fill: luma(80))[{}]",
                esc(vat_reason_text(reason, lang))
            ),
            _ => String::new(),
        };
        let _ = writeln!(
            doc,
            "  [{}{mark}], [{}], [{}], [{}], [{}], [{}], [{}],",
            esc(&line.description),
            esc(&format_inv_number(line.quantity, lang)),
            esc(&line.unit),
            esc(&format_localized_eur(line.unit_price_net, lang)),
            rate_cell(line.vat_rate, line.reverse_charge),
            esc(&sign_amount(line.line_net)),
            esc(&sign_amount(line.line_gross)),
        );
    }

    doc.push_str(")\n#v(10pt)\n");

    let mut notes_parts: Vec<String> = Vec::new();
    for text in missing_vat_reason_texts(org, invoice) {
        notes_parts.push(format!("*{}*", esc(text)));
    }
    if let Some(ref n) = invoice.notes {
        notes_parts.push(format!("*{}* \\ {}", l.notes_heading, esc(n)));
    }
    if !org.vat_registered {
        notes_parts.push(format!(
            "#text(size: 8pt, fill: luma(80))[{}]",
            l.not_vat_note
        ));
    }
    if let Some(ref footer) = org.invoice_footer {
        notes_parts.push(format!("#text(size: 8pt, fill: luma(80))[{}]", esc(footer)));
    }

    let breakdown = invoice
        .vat_breakdown_by(|line| (line.vat_rate.normalize(), line.reverse_charge))
        .map_err(|_| ReportError::ArithmeticOverflow)?;
    let total_label = if is_credit {
        l.total_credit
    } else {
        l.total_due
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
      table.header([*{vc_rate}*], [*{vc_net}*], [*{vc_vat}*], [*{vc_gross}*]),
"#,
        notes_block = notes_parts.join(" \\ #v(4pt) "),
        vc_rate = l.vat_col_rate,
        vc_net = l.vat_col_net,
        vc_vat = l.vat_col_vat,
        vc_gross = l.vat_col_gross,
    );

    for ((_, reverse_charge), row) in &breakdown {
        let vat_cell = if *reverse_charge {
            "–".to_string()
        } else {
            esc(&sign_amount(row.vat_amount))
        };
        let _ = writeln!(
            doc,
            "      [{}], [{}], [{vat_cell}], [{}],",
            rate_cell(row.vat_rate, *reverse_charge),
            esc(&sign_amount(row.net_amount)),
            esc(&sign_amount(row.gross_amount)),
        );
    }

    let _ = writeln!(
        doc,
        r#"      table.cell(colspan: 3, fill: luma(240))[*{lbl_sub_net}*], table.cell(fill: luma(240))[{sub_net}],
      table.cell(colspan: 3, fill: luma(240))[*{lbl_tot_vat}*], table.cell(fill: luma(240))[{tot_vat}],
      table.cell(colspan: 3, fill: luma(225))[*{total_label}*], table.cell(fill: luma(225))[*{tot_gross} €*],
    )
  ]
)
"#,
        lbl_sub_net = l.subtotal_net,
        sub_net = esc(&sign_amount(invoice.subtotal_net)),
        lbl_tot_vat = l.total_vat,
        tot_vat = esc(&sign_amount(invoice.total_vat)),
        total_label = total_label,
        tot_gross = esc(&sign_amount(invoice.total_gross)),
    );

    // Official Finance Finland (Finanssiala ry / FKL) SEPA Credit Transfer form
    // (Tilisiirto / Credit Transfer / Girering) + EPC SEPA QR + Code 128C Vector Barcode
    if !is_credit {
        let iban_disp = org
            .iban
            .as_deref()
            .map(format_iban)
            .unwrap_or_else(|| l.slip_missing_iban.to_string());
        let bic_disp = org.bic.as_deref().unwrap_or("");
        let bank_name = resolve_bank_name(
            org.bank_name.as_deref(),
            org.iban.as_deref(),
            org.bic.as_deref(),
        );

        let iban_cell_content = if let Some(ref bname) = bank_name {
            format!(
                "#text(size: 6.2pt)[IBAN] \\\n      #v(2pt)\n      #grid(columns: (auto, 1fr), column-gutter: 6pt, align: (left + horizon, right + horizon), [#text(size: 9pt)[{}]], [#text(size: 9pt)[{}]])",
                esc(bname),
                esc(&iban_disp),
            )
        } else {
            format!(
                "#text(size: 6.2pt)[IBAN] \\\n      #v(2pt)\n      #text(size: 9pt)[{}]",
                esc(&iban_disp),
            )
        };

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

        let mut qr_cell_body = String::new();
        if let Some(ref qr) = epc_qr {
            // Target ~23-24 mm physical QR square inside the 80mm x 35mm right-hand box.
            let pitch_hmm = (2300 / qr.size).clamp(35, 80);
            let quiet_modules = 2usize;
            let total_hmm = (qr.size + 2 * quiet_modules) * pitch_hmm;
            let total_mm = format_hundredth_mm(total_hmm);
            let mod_h = format_hundredth_mm(pitch_hmm);
            let _ = writeln!(
                qr_cell_body,
                "#align(right + horizon)[#box(inset: (right: 4mm))[#align(center)[#box(width: {total_mm}, height: {total_mm}, fill: white)["
            );
            for (y, x, w) in qr.dark_runs() {
                let dx = format_hundredth_mm((x + quiet_modules) * pitch_hmm);
                let dy = format_hundredth_mm((y + quiet_modules) * pitch_hmm);
                let rw = format_hundredth_mm(w * pitch_hmm);
                let _ = writeln!(
                    qr_cell_body,
                    "        #place(top + left, dx: {dx}, dy: {dy})[#rect(width: {rw}, height: {mod_h}, fill: black, stroke: none)]"
                );
            }
            qr_cell_body.push_str(
                "      ]\\\n      #v(1.5pt)\n      #text(size: 6pt, fill: luma(85))[EPC SEPA QR]]]]",
            );
        }

        let gross_disp = format_localized_eur(invoice.total_gross, lang);
        let due_disp = invoice.due_date.format("%d.%m.%Y");
        let slip_border = "0.85pt + black";

        let _ = writeln!(
            doc,
            r#"#v(1fr)
#block(breakable: false)[
  #line(length: 100%, stroke: (paint: luma(110), thickness: 0.7pt, dash: (5pt, 3pt)))
  #v(1pt)
  #table(
    columns: (22mm, 76mm, 15mm, 26mm, 39mm),
    rows: (15mm, 15mm, 20.5mm, 8.5mm, 9.5mm),
    stroke: none,
    inset: 0pt,
    // Row 0: Recipient's account number | IBAN + bank name | BIC
    table.cell(
      stroke: (right: {b}, bottom: {b}),
      align: right + top,
      inset: (right: 4pt, top: 2.5pt),
    )[#set par(leading: 0.35em); #text(size: 6.2pt)[{lbl_rec_acct}]],
    table.cell(
      stroke: (left: {b}, right: {b}, bottom: {b}),
      align: left + top,
      inset: (x: 5pt, y: 2.5pt),
    )[
      {iban_cell}
    ],
    table.cell(
      colspan: 3,
      stroke: (left: {b}, bottom: {b}),
      align: left + top,
      inset: (x: 5pt, y: 2.5pt),
    )[
      #text(size: 6.2pt)[BIC] \
      #v(2pt)
      #text(size: 9pt)[{bic}]
    ],
    // Row 1: Recipient | Recipient name & address | Right open area (spans rows 1..=2) with EPC SEPA QR
    table.cell(
      stroke: (top: {b}, right: {b}, bottom: {b}),
      align: right + horizon,
      inset: (right: 4pt, y: 2pt),
    )[#text(size: 6.2pt)[{lbl_rec}]],
    table.cell(
      stroke: (top: {b}, left: {b}, right: {b}, bottom: {b}),
      align: left + top,
      inset: (x: 5pt, y: 2.5pt),
    )[#set par(leading: 0.42em); #text(size: 8.5pt)[{seller_slip}]],
    table.cell(
      colspan: 3,
      rowspan: 2,
      stroke: (top: {b}, left: {b}, bottom: {b}),
      inset: 2pt,
    )[
      {qr_body}
    ],
    // Row 2..=3 (left): Vertical CREDIT TRANSFER / TILISIIRTO + Payer name & address + Signature line
    table.cell(
      colspan: 2,
      rowspan: 2,
      stroke: (top: {b}, right: {b}, bottom: {b}),
      inset: 0pt,
    )[
      #box(width: 100%, height: 100%)[
        #place(bottom + left, dx: 1.4mm, dy: -2mm)[
          #rotate(-90deg, reflow: true)[#text(size: 7pt, tracking: 0.4pt)[{lbl_vert}]]
        ]
        #place(top + left, dx: 6mm, dy: 2.5pt)[
          #box(width: 14.6mm)[#set par(leading: 0.35em); #align(right)[#text(size: 6.2pt)[{lbl_payer}]]]
        ]
        #place(top + left, dx: 23.7mm, dy: 2.5pt)[
          #box(width: 72mm)[#set par(leading: 0.42em); #text(size: 8.5pt)[{payer_slip}]]
        ]
        #place(bottom + left, dx: 6mm, dy: -2.4mm)[
          #box(width: 14.6mm)[#align(right)[#text(size: 6.2pt)[{lbl_sig}]]]
        ]
        #place(bottom + left, dx: 23.7mm, dy: -2.9mm)[
          #line(length: 72.5mm, stroke: 0.45pt + luma(110))
        ]
      ]
    ],
    // Row 3 (right): Ref. No | reference value
    table.cell(
      stroke: (top: {b}, left: {b}, right: {b}, bottom: {b}),
      align: left + horizon,
      inset: (x: 3.5pt, y: 1.5pt),
    )[#text(size: 6.2pt)[{lbl_ref}]],
    table.cell(
      colspan: 2,
      stroke: (top: {b}, left: {b}, bottom: {b}),
      align: left + horizon,
      inset: (x: 5pt, y: 1.5pt),
    )[#text(size: 9pt)[{ref_disp}]],
    // Row 4: From account no | blank | Due date | due date value | Euro + amount
    table.cell(
      stroke: (top: {b}, right: {b}, bottom: {b}),
      align: right + horizon,
      inset: (right: 4pt, y: 1.5pt),
    )[#set par(leading: 0.35em); #text(size: 6.2pt)[{lbl_from_acct}]],
    table.cell(
      stroke: (top: {b}, left: {b}, right: {b}, bottom: {b}),
    )[],
    table.cell(
      stroke: (top: {b}, left: {b}, right: {b}, bottom: {b}),
      align: left + horizon,
      inset: (x: 3.5pt, y: 1.5pt),
    )[#text(size: 6.2pt)[{lbl_due}]],
    table.cell(
      stroke: (top: {b}, left: {b}, right: {b}, bottom: {b}),
      align: left + horizon,
      inset: (x: 5pt, y: 1.5pt),
    )[#text(size: 9pt)[{due_disp}]],
    table.cell(
      stroke: (top: {b}, left: {b}, bottom: {b}),
      inset: 0pt,
    )[
      #box(width: 100%, height: 100%)[
        #place(top + left, dx: 3.5pt, dy: 1.8pt)[#text(size: 6.2pt)[{lbl_euro}]]
        #place(bottom + right, dx: -5pt, dy: -4pt)[#text(size: 9.5pt)[{gross_disp}]]
      ]
    ],
  )
"#,
            b = slip_border,
            lbl_rec_acct = l.slip_recipient_account,
            iban_cell = iban_cell_content,
            bic = esc(bic_disp),
            lbl_rec = l.slip_recipient,
            seller_slip = seller_slip_lines.join(" \\ "),
            qr_body = qr_cell_body,
            lbl_vert = l.slip_vertical_title,
            lbl_payer = l.slip_payer,
            payer_slip = payer_slip_lines.join(" \\ "),
            lbl_sig = l.slip_signature,
            lbl_ref = l.slip_ref_no,
            ref_disp = esc(&formatted_ref),
            lbl_from_acct = l.slip_from_account,
            lbl_due = l.slip_due_date,
            due_disp = due_disp,
            lbl_euro = l.slip_euro,
            gross_disp = esc(&gross_disp),
        );

        // Bottom strip below the credit transfer grid: Code 128C barcode + copyable 54-digit
        // virtual barcode on the left, official Finance Finland payment disclaimer on the right.
        let mut barcode_block = String::new();
        if let Some(ref vbc) = virtual_barcode {
            if let Ok(encoded) = encode_code128c(vbc) {
                // 0.25 mm per module -> 352 modules = 88.00 mm width (FKL max 105 mm),
                // 13.0 mm height (FKL min 12.7 mm).
                let total_w = format_quarter_mm(encoded.total_modules);
                let _ = writeln!(
                    barcode_block,
                    "      #box(width: {total_w}, height: 13.0mm, fill: white)["
                );
                for bar in &encoded.bars {
                    let dx = format_quarter_mm(bar.x_modules);
                    let bw = format_quarter_mm(bar.width_modules);
                    let _ = writeln!(
                        barcode_block,
                        "        #place(top + left, dx: {dx}, dy: 0mm)[#rect(width: {bw}, height: 13.0mm, fill: black, stroke: none)]"
                    );
                }
                barcode_block.push_str("      ] \\\n      #v(2.5pt)\n");
            }
            let _ = writeln!(
                barcode_block,
                "      #text(size: 6.3pt, fill: luma(70))[{lbl_vbc} #raw(\"{vbc}\")]",
                lbl_vbc = l.slip_virtual_barcode,
                vbc = esc_typst_string(vbc),
            );
        }

        let _ = writeln!(
            doc,
            r#"  #v(6pt)
  #grid(
    columns: (1fr, 62mm),
    gutter: 8pt,
    align: (left + bottom, left + bottom),
    [
{barcode_block}
    ],
    [
      #set par(leading: 0.45em)
      #text(size: 6pt, fill: luma(45))[{disclaimer}]
    ],
  )
]
"#,
            barcode_block = barcode_block,
            disclaimer = l.slip_disclaimer,
        );
    }

    Ok(doc)
}

/// Render a Finnish/English/Swedish sales invoice (*Lasku* / *Invoice* / *Faktura*) or credit note
/// PDF completely offline via embedded Typst, including *ALV-erittely*, official Finance Finland
/// SEPA Credit Transfer form (*Tilisiirtolomake*), EPC SEPA QR code, copy-pasteable 54-digit
/// *Virtuaaliviivakoodi*, and a vector ISO/IEC 15417 Code 128 Set C barcode.
pub fn render_invoice_pdf(
    org: &kirja_core::Organization,
    invoice: &kirja_core::Invoice,
) -> Result<Vec<u8>, ReportError> {
    compile_typst_to_pdf(build_invoice_typst_source(org, invoice)?)
}
