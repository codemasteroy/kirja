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
