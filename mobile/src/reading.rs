//! Finds the total and the date in the text of a photographed receipt.
//!
//! The result is only a suggestion that the user checks, so when in doubt it is nothing: an
//! empty field is better than a wrong amount.

use chrono::{Days, NaiveDate};
use kirja_capture::MAX_DESCRIPTION_CHARS;
use kirja_core::{format_fi_eur, parse_eur};
use rust_decimal::Decimal;
use serde::Serialize;
use tauri_plugin_kirja_share::TextPiece;

/// Maximum characters of reconstructed receipt text sent to the phone's on-device model.
const MAX_MODEL_INPUT_CHARS: usize = 2_000;

/// Written the way the page's fields take them.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Reading {
    pub date: Option<String>,
    pub amount: Option<String>,
    /// The receipt as plain text, from which a description can be suggested.
    pub text: String,
}

/// Compared with text in lower case and without the dots of ä and ö, which are often misread.
const TOTAL: &[&str] = &[
    "yhteensa",
    "yht.",
    "yht:",
    "summa",
    "maksettava",
    "total",
    "att betala",
];
/// Used if the receipt has no total, and to check the total.
const PAYMENT: &[&str] = &["kortti", "veloitus", "card", "debit"];
/// Rows with these are about something else than what was paid.
const NOT_TOTAL: &[&str] = &[
    "valisumma",
    "subtotal",
    "delsumma",
    "veroton",
    "vero ",
    "saast",
    "alennu",
    "bonus",
    "etu",
    "piste",
    "saldo", // What is left on a gift card.
];
const NOT_PURCHASE_DATE: &[&str] = &["erapaiva", "voimassa", "viimeinen"];

pub fn read(pieces: &[TextPiece], today: NaiveDate) -> Reading {
    let rows = rows(pieces);
    let (totals, payments) = (amounts_on(&rows, TOTAL), amounts_on(&rows, PAYMENT));
    // The largest, because a total is often repeated in a table that splits it into net and VAT.
    let amount = if totals.is_empty() || payments.is_empty() {
        totals.into_iter().chain(payments).max()
    } else {
        // If none match, one was misread or only a part was paid by card.
        totals.into_iter().filter(|t| payments.contains(t)).max()
    };
    Reading {
        date: date(&rows, today).map(|d| d.to_string()),
        amount: amount.map(format_fi_eur),
        text: receipt_text(pieces),
    }
}

/// Reconstruct unique receipt rows top-to-bottom as plain text for the phone's on-device model,
/// capped so small local context windows stay fast and bounded.
fn receipt_text(pieces: &[TextPiece]) -> String {
    let lines = positioned_lines(pieces);
    let mut used = vec![false; lines.len()];
    let mut out = String::new();
    let mut char_count = 0usize;

    for i in 0..lines.len() {
        if used[i] {
            continue;
        }
        let mut row = Vec::new();
        for j in i..lines.len() {
            if !used[j] && lines[i].is_level_with(&lines[j]) {
                used[j] = true;
                row.push(&lines[j]);
            }
        }
        row.sort_by_key(|l| l.x);
        let row_text = row
            .into_iter()
            .map(|l| l.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if row_text.is_empty() {
            continue;
        }
        if !out.is_empty() {
            if char_count + 1 >= MAX_MODEL_INPUT_CHARS {
                break;
            }
            out.push('\n');
            char_count += 1;
        }
        let remaining = MAX_MODEL_INPUT_CHARS.saturating_sub(char_count);
        if remaining == 0 {
            break;
        }
        for ch in row_text.chars().take(remaining) {
            out.push(ch);
            char_count += 1;
        }
        if char_count >= MAX_MODEL_INPUT_CHARS {
            break;
        }
    }
    out
}

/// Normalize a free-text description suggested by an on-device model: single line, no control or
/// bidirectional override characters, no uncertain sentinel replies, and at most
/// `MAX_DESCRIPTION_CHARS` (200) characters per `docs/CAPTURE_FORMAT.md`.
pub fn sanitize_description(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{061C}'
                    | '\u{FEFF}'
            )
        })
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = collapsed.as_str();

    // Strip wrapping quotes/backticks and common label prefixes the model may echo.
    loop {
        let before = text;
        text = strip_wrapping_quotes(text).trim();
        // "Kauppa — kopiopaperi": a model can repeat the form in its instructions when the receipt
        // has no shop. What was bought is still useful.
        for prefix in [
            "selite:",
            "kuvaus:",
            "description:",
            "ehdotus:",
            "kauppa —",
            "kauppa –",
            "kauppa -",
            "kauppa:",
        ] {
            if let Some(rest) = strip_ascii_prefix_ignore_case(text, prefix) {
                text = rest.trim();
                break;
            }
        }
        if text == before {
            break;
        }
    }

    if is_uncertain_sentinel(text) {
        return None;
    }

    let truncated: String = text.chars().take(MAX_DESCRIPTION_CHARS).collect();
    let final_text = truncated
        .trim()
        .trim_end_matches(['—', '–', '-', ':'])
        .trim();
    if final_text.is_empty()
        || !final_text.chars().any(char::is_alphanumeric)
        || is_uncertain_sentinel(final_text)
    {
        return None;
    }
    Some(final_text.to_string())
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = s.as_bytes();
    let prefix_bytes = prefix.as_bytes();
    if bytes.len() >= prefix_bytes.len()
        && bytes[..prefix_bytes.len()].eq_ignore_ascii_case(prefix_bytes)
    {
        Some(&s[prefix_bytes.len()..])
    } else {
        None
    }
}

fn strip_wrapping_quotes(s: &str) -> &str {
    for (open, close) in [
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
        ('«', '»'),
        ('\u{201C}', '\u{201D}'),
    ] {
        if let Some(inner) = s.strip_prefix(open).and_then(|t| t.strip_suffix(close)) {
            return inner;
        }
    }
    s
}

fn is_uncertain_sentinel(s: &str) -> bool {
    matches!(
        s.trim_end_matches('.').to_lowercase().as_str(),
        "" | "none"
            | "null"
            | "nil"
            | "n/a"
            | "unknown"
            | "uncertain"
            | "empty"
            | "ei tiedossa"
            | "tuntematon"
            | "epävarma"
            | "ei saatavilla"
            | "tyhjä"
            | "kauppa"
            | "ostos"
            | "ostokset"
    )
}

/// A piece of text as a line, with the slope of the receipt at that place.
struct Line<'a> {
    text: &'a str,
    x: i64,
    end_x: i64,
    y: i64,
    height: i64,
    dx: i64,
    dy: i64,
}

impl Line<'_> {
    fn y_at(&self, x: i64) -> i64 {
        self.y + (x - self.x) * self.dy / self.dx
    }

    /// Whether the lines meet when both are continued to the middle of the gap between them.
    fn is_level_with(&self, other: &Self) -> bool {
        let (left, right) = if self.x <= other.x {
            (self, other)
        } else {
            (other, self)
        };
        let middle = (left.end_x + right.x) / 2;
        (left.y_at(middle) - right.y_at(middle)).abs() * 2 < left.height.min(right.height)
    }
}

fn positioned_lines(pieces: &[TextPiece]) -> Vec<Line<'_>> {
    let mut lines: Vec<Line> = pieces
        .iter()
        .map(|p| {
            // No photo is this large. The limit rules out overflows below.
            let [x, y, end_x, end_y, height] =
                [p.x, p.y, p.end_x, p.end_y, p.height].map(|n| i64::from(n.clamp(0, 100_000)));
            Line {
                text: &p.text,
                x,
                end_x,
                y,
                height,
                dx: (end_x - x).max(1),
                dy: end_y - y,
            }
        })
        .collect();
    lines.sort_by_key(|l| l.y);

    // The slope of a short text is mostly chance, so take it from the nearest long one.
    let slopes: Vec<_> = lines
        .iter()
        .filter(|l| l.dx > 3 * l.height)
        .map(|l| (l.y, l.dx, l.dy))
        .collect();
    for line in lines.iter_mut().filter(|l| l.dx <= 3 * l.height) {
        let nearest = slopes.iter().min_by_key(|(y, _, _)| (y - line.y).abs());
        (line.dx, line.dy) = nearest.map_or((1, 0), |(_, dx, dy)| (*dx, *dy));
    }
    lines
}

/// For each piece, the text of the whole row of the receipt it is on, from top to bottom. A
/// label is often far from its amount and found separately. A photo taken at an angle makes
/// the rows slope, and differently at the top and at the bottom.
fn rows(pieces: &[TextPiece]) -> Vec<String> {
    let lines = positioned_lines(pieces);

    lines
        .iter()
        .map(|line| {
            let mut row: Vec<&Line> = lines.iter().filter(|l| line.is_level_with(l)).collect();
            row.sort_by_key(|l| l.x);
            let text: Vec<_> = row.iter().map(|l| l.text).collect();
            // Two spaces: not a thousands separator.
            text.join("  ")
        })
        .collect()
}

fn simplify(row: &str) -> String {
    row.to_lowercase()
        .replace(['ä', 'å'], "a")
        .replace('ö', "o")
}

fn amounts_on(rows: &[String], words: &[&str]) -> Vec<Decimal> {
    rows.iter()
        .filter(|row| {
            let row = simplify(row);
            let has = |words: &[&str]| words.iter().any(|w| row.contains(w));
            // "Yhteensä (sis. alv)" is a total, "ALV yhteensä" is not.
            // "Palvelut yhteensä" has the letters too, but not at the start or end of a word.
            let mut found = row.split(|c: char| !c.is_alphabetic());
            let has_vat = found.any(|word| word.starts_with("alv") || word.ends_with("alv"));
            has(words) && !has(NOT_TOTAL) && (!has_vat || row.contains("sis"))
        })
        .flat_map(|row| amounts(row))
        .collect()
}

/// Every positive amount with two decimals, such as `12,50`, `1 234,50` and `1.234,50`.
fn amounts(row: &str) -> Vec<Decimal> {
    // Spaced print is sometimes read as `12, 50`.
    let c: Vec<char> = row.replace(", ", ",").chars().collect();
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let mut found = Vec::new();
    for i in 1..c.len() {
        let decimals = matches!(c[i], ',' | '.') && digit(i + 1) && digit(i + 2) && !digit(i + 3);
        if !decimals || !digit(i - 1) {
            continue;
        }
        let run_start = |end: usize| (0..end).rev().take_while(|&j| digit(j)).last();
        let Some(mut start) = run_start(i) else {
            continue;
        };
        let mut group = i - start;
        while group == 3 && start >= 2 {
            let separator = c[start - 1];
            let grouped =
                separator == ' ' || separator == '\u{a0}' || (separator == '.' && c[i] == ',');
            match run_start(start - 1) {
                Some(s) if grouped && start - 1 - s <= 3 => {
                    group = start - 1 - s;
                    start = s;
                }
                _ => break,
            }
        }
        // Part of a date, time or number, a discount, or a percentage.
        let before = start.checked_sub(1).map(|j| c[j]);
        let part_of_more = matches!(before, Some('.' | ',' | ':' | '/' | '-' | '\u{2212}'))
            || (matches!(c.get(i + 3), Some('.' | ',' | ':' | '/')) && digit(i + 4));
        let after = c[i + 3..].iter().find(|ch| !ch.is_whitespace());
        if part_of_more || matches!(after, Some('%' | '-')) {
            continue;
        }
        let plain: String = c[start..i]
            .iter()
            .filter(|ch| ch.is_ascii_digit())
            .chain([&',', &c[i + 1], &c[i + 2]])
            .collect();
        found.extend(parse_eur(&plain).ok().filter(|a| !a.is_zero()));
    }
    found
}

/// The first date that a purchase can have.
fn date(rows: &[String], today: NaiveDate) -> Option<NaiveDate> {
    let oldest = today.checked_sub_days(Days::new(2 * 366))?;
    rows.iter()
        .filter(|row| {
            let row = simplify(row);
            !NOT_PURCHASE_DATE.iter().any(|w| row.contains(w))
        })
        .flat_map(|row| dates(row))
        .find(|d| (oldest..=today).contains(d))
}

fn dates(row: &str) -> Vec<NaiveDate> {
    row.split(|ch: char| !ch.is_ascii_digit() && !matches!(ch, '.' | '/' | '-'))
        .filter_map(|word| {
            let parts: Vec<&str> = word
                .trim_matches(['.', '/', '-'])
                .split(['.', '/', '-'])
                .collect();
            let [a, b, c] = parts[..] else { return None };
            let (year, month, day) = match (a.len(), b.len(), c.len()) {
                (4, 1..=2, 1..=2) => (a.parse().ok()?, b, c),
                (1..=2, 1..=2, 4) => (c.parse().ok()?, b, a),
                (1..=2, 1..=2, 2) => (2000 + c.parse::<i32>().ok()?, b, a),
                _ => return None,
            };
            NaiveDate::from_ymd_opt(year, month.parse().ok()?, day.parse().ok()?)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(text: &str, x: i32, y: i32, end_x: i32, end_y: i32) -> TextPiece {
        TextPiece {
            text: text.into(),
            x,
            y,
            end_x,
            end_y,
            height: 40,
        }
    }

    fn read_rows(rows: &[&str]) -> (Option<String>, Option<String>) {
        let pieces: Vec<_> = (0..)
            .zip(rows)
            .map(|(i, r)| piece(r, 0, i * 60, 500, i * 60))
            .collect();
        let r = read(&pieces, "2026-12-24".parse().unwrap());
        (r.date, r.amount)
    }
    fn amount(rows: &[&str]) -> Option<String> {
        read_rows(rows).1
    }
    fn day(row: &str) -> Option<String> {
        read_rows(&[row]).0
    }

    #[test]
    fn the_total_is_the_amount_on_the_total_row() {
        assert_eq!(
            amount(&[
                "Kahvi 3,50",
                "Välisumma 99,00",
                "YHTEENSÄ 13,50 EUR",
                "Käteinen 20,00"
            ]),
            Some("13,50".into())
        );
        assert_eq!(amount(&["Yhteensa 1 234,50"]), Some("1 234,50".into()));
        assert_eq!(amount(&["Maksettava 1.234,50 €"]), Some("1 234,50".into()));
        assert_eq!(amount(&["TOTAL 12.50"]), Some("12,50".into()));
        assert_eq!(amount(&["Yhteensä (sis. ALV) 12,50"]), Some("12,50".into()));
        // "Palvelut" has the letters of "ALV", but is not VAT.
        assert_eq!(amount(&["Palvelut yhteensä 30,00"]), Some("30,00".into()));
        assert_eq!(amount(&["Palvelut 30,00", "ALV yhteensä 6,10"]), None);
        assert_eq!(amount(&["Myyntialv yhteensä 6,10"]), None);
        // Net, VAT and gross.
        assert_eq!(amount(&["Yhteensä 10,00 2,55 12,55"]), Some("12,55".into()));
        assert_eq!(amount(&["Korttimaksu 8,20"]), Some("8,20".into()));
        assert_eq!(amount(&["Summa 9, 00", "Kortti 9,00"]), Some("9,00".into()));
    }

    #[test]
    fn card_rows_confirm_the_total() {
        let gift_card = [
            "YHTEENSÄ EUR 24,50",
            "Lahjakortti 24,50",
            "Lahjakortti saldo 75,50 EUR",
            "Veloitus 24,50 EUR",
        ];
        assert_eq!(amount(&gift_card), Some("24,50".into()));
        assert_eq!(
            amount(&[
                "Tuotteet yhteensä 50,00",
                "Maksettava 45,00",
                "Kortti 45,00"
            ]),
            Some("45,00".into())
        );
    }

    #[test]
    fn nothing_is_suggested_when_in_doubt() {
        for row in [
            "Kahvi 3,50",
            "ALV yhteensä 2,55",
            "Bonusta yhteensä 5,00",
            "Säästösi yhteensä 5,00",
            "Yhteensä 25,50 %",
            "Yhteensä -5,00",
            "Yhteensä 0,00",
            "Yhteensä 24.12.26",
            "Yhteensä 12:30.45",
            "Yhteensä 3 kpl",
            "Yhteensä",
            "Yhteensä 99999999999999999999999999999999999,00",
            "",
        ] {
            assert_eq!(amount(&[row]), None, "{row}");
        }
        assert_eq!(amount(&["Yhteensä 11,06", "Kortti 12,55"]), None);
        assert_eq!(read(&[], NaiveDate::MIN), Reading::default());
    }

    #[test]
    fn dates_are_read_in_the_forms_receipts_use() {
        for row in [
            "24.12.2026 12:30",
            "Pvm 24.12.26",
            "2026-12-24T12:30",
            "24/12/2026",
        ] {
            assert_eq!(day(row).as_deref(), Some("2026-12-24"), "{row}");
        }
        assert_eq!(day("5.1.2026").as_deref(), Some("2026-01-05"));
        // Tomorrow, too old, no such day, another meaning, a phone number.
        for row in [
            "25.12.2026",
            "1.1.2020",
            "31.2.2026",
            "Eräpäivä 1.12.2026",
            "09-12-345678",
        ] {
            assert_eq!(day(row), None, "{row}");
        }
    }

    #[test]
    fn a_label_and_its_amount_are_joined_in_a_tilted_photo() {
        // 100 pixels down over the width of the receipt, more than two rows.
        let tilted = |text, x: i32, row: i32, end: i32| {
            piece(text, x, row * 45 + x / 10, end, row * 45 + end / 10)
        };
        let pieces = [
            tilted("K-Market Esimerkki, Esimerkkikatu 1", 0, 0, 1000),
            tilted("Kahvi", 0, 1, 150),
            tilted("3,50", 900, 1, 1000),
            tilted("YHTEENSÄ", 0, 2, 200),
            tilted("13,50", 900, 2, 1000),
            tilted("Käteinen", 0, 3, 180),
            tilted("20,00", 900, 3, 1000),
        ];
        let reading = read(&pieces, "2026-12-24".parse().unwrap());
        assert_eq!(reading.amount.as_deref(), Some("13,50"));
    }

    /// What Vision found in a picture of an invented receipt, taken from the side. Its rows
    /// slope differently, and a VAT table repeats the total next to smaller amounts.
    #[test]
    fn a_receipt_photographed_at_an_angle_is_read() {
        let pieces: Vec<TextPiece> =
            serde_json::from_str(include_str!("testdata/angled-receipt.json")).unwrap();
        let reading = read(&pieces, "2026-12-24".parse().unwrap());
        assert_eq!(reading.amount.as_deref(), Some("12,55"));
        assert_eq!(reading.date.as_deref(), Some("2026-12-22"));
    }

    #[test]
    fn odd_positions_do_not_panic() {
        let odd = [
            piece("Yhteensä 1,00", i32::MIN, i32::MAX, i32::MAX, i32::MIN),
            piece("ä,00 ,12 1,2", i32::MAX, i32::MIN, i32::MIN, i32::MAX),
        ];
        read(&odd, NaiveDate::MAX);
    }

    #[test]
    fn receipt_text_deduplicates_tilted_rows_and_caps_length() {
        let tilted = |text, x: i32, row: i32, end: i32| {
            piece(text, x, row * 45 + x / 10, end, row * 45 + end / 10)
        };
        let pieces = [
            tilted("K-Market Esimerkki", 0, 0, 1000),
            tilted("Kahvi", 0, 1, 150),
            tilted("3,50", 900, 1, 1000),
            tilted("YHTEENSÄ", 0, 2, 200),
            tilted("13,50", 900, 2, 1000),
        ];
        assert_eq!(
            receipt_text(&pieces),
            "K-Market Esimerkki\nKahvi 3,50\nYHTEENSÄ 13,50"
        );
        assert_eq!(receipt_text(&[]), "");

        // Multibyte UTF-8 rows are capped safely on character boundaries.
        let long_row = "Ääkköset € ".repeat(300);
        let capped = receipt_text(&[piece(&long_row, 0, 0, 1000, 0)]);
        assert_eq!(capped.chars().count(), MAX_MODEL_INPUT_CHARS);
    }

    #[test]
    fn sanitize_description_normalizes_and_bounds_model_output() {
        assert_eq!(
            sanitize_description("  K-Market — kahvit \n\t ja pulla  ").as_deref(),
            Some("K-Market — kahvit ja pulla")
        );
        assert_eq!(
            sanitize_description("Selite: \"Clas Ohlson — toimistotarvikkeet\"").as_deref(),
            Some("Clas Ohlson — toimistotarvikkeet")
        );
        assert_eq!(
            sanitize_description("Neste\u{202E}\u{200F}\x07 — polttoaine\u{2028}95E10").as_deref(),
            Some("Neste — polttoaine 95E10")
        );

        // Uncertain / empty / punctuation-only replies become None.
        for bad in [
            "",
            "   \n\t ",
            "null",
            "None",
            "N/A",
            "Ei tiedossa.",
            "Tuntematon",
            "—",
            "\"\"",
            "Selite: ",
            "???",
            "Kauppa — ostokset",
            "Kauppa - ostokset",
            "Kauppa: ostokset",
            "Kauppa",
        ] {
            assert_eq!(sanitize_description(bad), None, "{bad}");
        }
        assert_eq!(
            sanitize_description("Kauppahalli — lounas").as_deref(),
            Some("Kauppahalli — lounas")
        );
        assert_eq!(
            sanitize_description("Kauppa — kopiopaperi").as_deref(),
            Some("kopiopaperi")
        );

        // Enforces the 200-char .kuitti limit safely with multibyte UTF-8.
        let long = "Ä".repeat(250);
        let sanitized = sanitize_description(&long).unwrap();
        assert_eq!(sanitized.chars().count(), MAX_DESCRIPTION_CHARS);

        // Multibyte characters whose lowercase form is ASCII must never panic on prefix checks.
        assert_eq!(
            sanitize_description("\u{212A}uvaus: äö").as_deref(),
            Some("\u{212A}uvaus: äö")
        );

        // Trailing separator left by truncation is cleaned up.
        let with_dash = format!("{} — loppu", "A".repeat(MAX_DESCRIPTION_CHARS - 2));
        let sanitized = sanitize_description(&with_dash).unwrap();
        assert_eq!(sanitized, "A".repeat(MAX_DESCRIPTION_CHARS - 2));
    }
}
