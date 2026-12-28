use std::fmt::Write;

use kirja_core::{format_fi_eur, is_unsafe_char};

use crate::calc::{
    AlvLaskelmaReport, PaakirjaReport, PaivakirjaReport, ReportHeader, TaseReport,
    TuloslaskelmaReport,
};

/// Text of the ledger as a report shows it: on one line, so that it can't look like a line of the
/// report, and with other control characters escaped as in the output of the CLI.
pub(crate) fn safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => out.push(' '),
            c if is_unsafe_char(c) => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn write_header(buf: &mut String, h: &ReportHeader) {
    let _ = writeln!(
        buf,
        "================================================================================"
    );
    let _ = writeln!(buf, "{} — {}", h.title, safe(&h.organization_name));
    if let Some(ref bid) = h.business_id {
        let _ = writeln!(buf, "Y-tunnus: {}", safe(bid));
    }
    let _ = writeln!(
        buf,
        "Tilikausi: {} | Kausi: {} – {} | Valuutta: {}",
        safe(&h.fiscal_year_name),
        h.period_start.format("%d.%m.%Y"),
        h.period_end.format("%d.%m.%Y"),
        h.currency
    );
    let _ = writeln!(
        buf,
        "================================================================================\n"
    );
}

pub fn render_paivakirja_text(r: &PaivakirjaReport) -> String {
    let mut out = String::new();
    write_header(&mut out, &r.header);
    let _ = writeln!(
        out,
        "{:<10} {:<10} {:<30} {:>12} {:>12}",
        "Tosite", "Pvm", "Tili / Selite", "Debet €", "Kredit €"
    );
    let _ = writeln!(
        out,
        "--------------------------------------------------------------------------------"
    );
    for v in &r.vouchers {
        let _ = writeln!(
            out,
            "{:<10} {:<10} {}",
            v.display_number,
            v.entry_date.format("%d.%m.%Y"),
            safe(&v.description)
        );
        let _ = writeln!(out, "  Tosite-ID: {}", v.voucher_id);
        if v.lines.is_empty() {
            let _ = writeln!(out, "  (Ei vientirivejä — 0,00 €)");
            continue;
        }
        for l in &v.lines {
            let label = safe(&format!("{} {}", l.account_code, l.account_name));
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
            let _ = writeln!(out, "  {:<50} {:>12} {:>12}", label, deb, cred);
        }
    }
    let _ = writeln!(
        out,
        "--------------------------------------------------------------------------------"
    );
    let _ = writeln!(
        out,
        "{:<52} {:>12} {:>12}",
        "YHTEENSÄ",
        format_fi_eur(r.total_debit),
        format_fi_eur(r.total_credit)
    );
    out
}

pub fn render_paakirja_text(r: &PaakirjaReport) -> String {
    let mut out = String::new();
    write_header(&mut out, &r.header);
    for acc in &r.accounts {
        let _ = writeln!(
            out,
            "{}",
            safe(&format!("{} {}", acc.account_code, acc.account_name))
        );
        let _ = writeln!(
            out,
            "  {:<10} {:<10} {:<26} {:>10} {:>10} {:>10}",
            "Pvm", "Tosite", "Selite", "Debet", "Kredit", "Saldo"
        );
        if !acc.opening_balance.is_zero() {
            let _ = writeln!(
                out,
                "  {:<48} {:>10} {:>10} {:>10}",
                "Alkusaldo",
                "",
                "",
                format_fi_eur(acc.opening_balance)
            );
        }
        for e in &acc.entries {
            let _ = writeln!(
                out,
                "  {:<10} {:<10} {:<26} {:>10} {:>10} {:>10}",
                e.entry_date.format("%d.%m.%Y"),
                e.voucher_number,
                truncate(&safe(&e.description), 26),
                if e.debit.is_zero() {
                    "".into()
                } else {
                    format_fi_eur(e.debit)
                },
                if e.credit.is_zero() {
                    "".into()
                } else {
                    format_fi_eur(e.credit)
                },
                format_fi_eur(e.running_balance)
            );
        }
        let _ = writeln!(
            out,
            "  {:<48} {:>10} {:>10} {:>10}\n",
            "Tilin loppusaldo",
            format_fi_eur(acc.total_debit),
            format_fi_eur(acc.total_credit),
            format_fi_eur(acc.closing_balance)
        );
    }
    out
}

pub fn render_tuloslaskelma_text(r: &TuloslaskelmaReport) -> String {
    let mut out = String::new();
    write_header(&mut out, &r.header);
    for sec in &r.operating_sections {
        if sec.lines.is_empty() {
            continue;
        }
        let _ = writeln!(out, "{}", sec.label.to_uppercase());
        for l in &sec.lines {
            let _ = writeln!(
                out,
                "  {:<8} {:<52} {:>16}",
                safe(&l.account_code),
                safe(&l.account_name),
                format_fi_eur(l.amount)
            );
        }
        let _ = writeln!(
            out,
            "  {:<61} {:>16}\n",
            "Yhteensä",
            format_fi_eur(sec.subtotal)
        );
    }
    let _ = writeln!(
        out,
        "{:<63} {:>16}\n",
        "LIIKEVOITTO (-TAPPIO)",
        format_fi_eur(r.operating_profit)
    );
    if !r.financial_section.lines.is_empty() {
        let _ = writeln!(out, "{}", r.financial_section.label.to_uppercase());
        for l in &r.financial_section.lines {
            let _ = writeln!(
                out,
                "  {:<8} {:<52} {:>16}",
                safe(&l.account_code),
                safe(&l.account_name),
                format_fi_eur(l.amount)
            );
        }
        let _ = writeln!(
            out,
            "{:<63} {:>16}\n",
            "VOITTO (TAPPIO) ENNEN VEROJA",
            format_fi_eur(r.profit_before_taxes)
        );
    }
    if !r.tax_section.lines.is_empty() {
        let _ = writeln!(out, "{}", r.tax_section.label.to_uppercase());
        for l in &r.tax_section.lines {
            let _ = writeln!(
                out,
                "  {:<8} {:<52} {:>16}",
                safe(&l.account_code),
                safe(&l.account_name),
                format_fi_eur(l.amount)
            );
        }
    }
    let _ = writeln!(
        out,
        "================================================================================"
    );
    let _ = writeln!(
        out,
        "{:<63} {:>16}",
        "TILIKAUDEN VOITTO (TAPPIO)",
        format_fi_eur(r.net_profit)
    );
    out
}

pub fn render_tase_text(r: &TaseReport) -> String {
    let mut out = String::new();
    write_header(&mut out, &r.header);
    let _ = writeln!(out, "VASTAAVAA");
    for sec in &r.asset_sections {
        if sec.lines.is_empty() {
            continue;
        }
        let _ = writeln!(out, "  {}", sec.label);
        for l in &sec.lines {
            let _ = writeln!(
                out,
                "    {:<8} {:<50} {:>16}",
                safe(&l.account_code),
                safe(&l.account_name),
                format_fi_eur(l.amount)
            );
        }
        let _ = writeln!(
            out,
            "    {:<59} {:>16}",
            "Ryhmä yhteensä",
            format_fi_eur(sec.subtotal)
        );
    }
    let _ = writeln!(
        out,
        "{:<63} {:>16}\n",
        "VASTAAVAA YHTEENSÄ",
        format_fi_eur(r.total_assets)
    );

    let _ = writeln!(out, "VASTATTAVAA");
    for sec in &r.equity_and_liability_sections {
        if sec.lines.is_empty() {
            continue;
        }
        let _ = writeln!(out, "  {}", sec.label);
        for l in &sec.lines {
            let _ = writeln!(
                out,
                "    {:<8} {:<50} {:>16}",
                safe(&l.account_code),
                safe(&l.account_name),
                format_fi_eur(l.amount)
            );
        }
        let _ = writeln!(
            out,
            "    {:<59} {:>16}",
            "Ryhmä yhteensä",
            format_fi_eur(sec.subtotal)
        );
    }
    let _ = writeln!(
        out,
        "{:<63} {:>16}",
        "VASTATTAVAA YHTEENSÄ",
        format_fi_eur(r.total_equity_and_liabilities)
    );
    let _ = writeln!(
        out,
        "Tase täsmää: {}",
        if r.is_balanced {
            "KYLLÄ"
        } else {
            "EI (VIRHE)"
        }
    );
    out
}

pub fn render_alv_text(r: &AlvLaskelmaReport) -> String {
    let mut out = String::new();
    write_header(&mut out, &r.header);
    let _ = writeln!(
        out,
        "{:<12} {:<34} {:>6} {:>12} {:>12}",
        "Koodi", "Selite", "Kanta", "Peruste €", "ALV €"
    );
    let _ = writeln!(
        out,
        "--------------------------------------------------------------------------------"
    );
    for row in &r.rows {
        let _ = writeln!(
            out,
            "{:<12} {:<34} {:>5}% {:>12} {:>12}",
            safe(&row.vat_code),
            truncate(&safe(&row.description), 34),
            row.rate.normalize(),
            format_fi_eur(row.tax_base),
            format_fi_eur(row.vat_amount)
        );
    }
    let _ = writeln!(
        out,
        "--------------------------------------------------------------------------------"
    );
    let _ = writeln!(out, "ALV-ilmoitus OmaVerossa");
    for row in &r.vat_return {
        let _ = writeln!(out, "{:<64} {:>14}", row.label, format_fi_eur(row.amount));
    }
    for note in &r.notes {
        let _ = writeln!(out, "\nHuom! {}", safe(note));
    }
    out
}

pub(crate) fn truncate(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}
