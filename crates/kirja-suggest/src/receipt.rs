//! Finds the seller and the purchases in the text of a photographed receipt. Plain rules do this
//! better than the language model, which makes up names.

const MAX_PURCHASES: usize = 3;
const MAX_CHARS: usize = 200;
/// The seller is at the top.
const MAX_SELLER_ROWS: usize = 8;

/// Rows that start with these don't name the seller or a purchase. Compared with text in lower case
/// and without the dots of ä and ö, which are often misread.
const NOT_NAMES: &[&str] = &[
    "tervetuloa",
    "kuitti",
    "kvitto",
    "receipt",
    "lasku",
    "puh",
    "p",
    "tel",
    "y-tunnus",
    "ytunnus",
    "www",
    "avoinna",
    "kassa",
    "myyja",
    "paivays",
    "pvm",
    "alv",
    "vero",
    "asiakas",
    "kortti",
    "korttiveloitus",
    "korttitapahtuma",
    "pankkikortti",
    "visa",
    "mastercard",
    "kateinen",
    "takaisin",
    "alennus",
    "etu",
    "bonus",
    "plussa",
    "valisumma",
    "voimassa",
    "hinta",
    "sis",
];
/// What was bought is above these.
const TOTALS: &[&str] = &[
    "yhteensa",
    "yht",
    "summa",
    "loppusumma",
    "maksettava",
    "total",
    "att",
];

/// The seller and what was bought, such as `Kahvila Oy — Lounas, Kahvi`.
pub fn describe(text: &str) -> Option<String> {
    let rows: Vec<&str> = (text.lines().map(str::trim))
        .filter(|r| !r.is_empty())
        .collect();
    let seller_at = (rows.iter().take(MAX_SELLER_ROWS)).position(|r| is_seller(r))?;
    let mut purchases = Vec::new();
    for (i, row) in rows.iter().enumerate().skip(seller_at + 1) {
        if starts_with(row, TOTALS) {
            break;
        }
        let name = match without_price(row) {
            Some(name) => name,
            // The price can be read as its own row.
            None if (rows.get(i + 1)).is_some_and(|n| without_price(n) == Some("")) => row,
            None => continue,
        };
        // Not the price of one, as in `2 KPL 0,95 EUR/KPL`, or a time, as in `klo 9.03`
        if letters(name) >= 3
            && !starts_with(name, NOT_NAMES)
            && !name.contains('/')
            && !name.ends_with("klo")
        {
            purchases.push(name);
        }
    }
    purchases.truncate(MAX_PURCHASES);
    let seller = rows[seller_at];
    let all = if purchases.is_empty() {
        seller.to_string()
    } else {
        format!("{seller} — {}", purchases.join(", "))
    };
    Some(
        all.chars()
            .filter(|c| !c.is_control())
            .take(MAX_CHARS)
            .collect(),
    )
}

fn is_seller(row: &str) -> bool {
    let digits = row.chars().filter(char::is_ascii_digit).count();
    // An address, a phone number or a date has more digits.
    letters(row) >= 2 && digits < 3 && !is_address(row) && !starts_with(row, NOT_NAMES)
}

/// Such as `Satamatie 7 B`
fn is_address(row: &str) -> bool {
    let plain = plain(row);
    let is_street = plain.split(' ').any(|w| {
        [
            "katu", "tie", "kuja", "polku", "raitti", "vayla", "kaari", "tori", "aukio", "taival",
        ]
        .iter()
        .any(|end| w.ends_with(end))
    });
    is_street && row.chars().any(|c| c.is_ascii_digit())
}

/// The row without the price at its end, or `None` if there isn't one.
fn without_price(row: &str) -> Option<&str> {
    let row = ["€", "EUR", "eur", "e"]
        .iter()
        .find_map(|unit| row.strip_suffix(unit))
        .unwrap_or(row)
        .trim_end();
    let start = (row.char_indices().rev())
        .take_while(|(_, c)| c.is_ascii_digit() || matches!(c, ',' | '.' | '-'))
        .last()?
        .0;
    let (name, price) = row.split_at(start);
    let cents = price.rsplit([',', '.']).next()?;
    let has_cents = price.len() > cents.len() && cents.len() == 2;
    (has_cents && (name.is_empty() || name.ends_with(' '))).then(|| name.trim_end())
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

fn starts_with(row: &str, words: &[&str]) -> bool {
    let plain = plain(row);
    let first = (plain.split(|c: char| !c.is_alphanumeric() && c != '-')).next();
    first.is_some_and(|w| words.contains(&w))
}

fn plain(text: &str) -> String {
    text.to_lowercase()
        .replace(['ä', 'å'], "a")
        .replace('ö', "o")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seller_and_the_purchases_are_found() {
        for (text, want) in [
            (
                "K-Market Kamppi\nUrho Kekkosen katu 1\n00100 HELSINKI\nY-tunnus 1234567-8\n\
                 K4 M000123/0042 12:04 5.1.2026\nJUHLA MOKKA 500G 6,49\n2 KPL 0,95 EUR/KPL\n\
                 KORVAPUUSTI 1,90\nYHTEENSÄ 9,48\nALV 13,5 % 1,13",
                "K-Market Kamppi — JUHLA MOKKA 500G, KORVAPUUSTI",
            ),
            (
                "Tervetuloa!\nKUITTI/KVITTO\nSatamatie 7 B\nKahvila Äyriäinen\nPuh. 044 537 6146\n\
                 Lounas\n41,49\nKahvi 2,50 €\nYht. 43,99",
                "Kahvila Äyriäinen — Lounas, Kahvi",
            ),
            (
                "HSL HRT\nKertalippu aikuinen\nVoimassa 13.1.2026",
                "HSL HRT",
            ),
            (
                "A & B\na 1,00\nYksi 1,00\nKaksi 2,00\nKolme 3,00\nNeljä 4,00",
                "A & B — Yksi, Kaksi, Kolme",
            ),
        ] {
            assert_eq!(describe(text).as_deref(), Some(want));
        }
        for nothing in ["", "12,50", "KUITTI\n5.1.2026 12:04", "00100 2,00\n€"] {
            assert_eq!(describe(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn a_strange_text_is_cut() {
        let long = format!("Ä{}\n{} 1,00", "ö".repeat(300), "å".repeat(300));
        assert_eq!(describe(&long).unwrap().chars().count(), MAX_CHARS);
        assert_eq!(without_price("Ä€"), None);
        assert_eq!(without_price("1,00"), Some(""));
        assert_eq!(without_price("v1,00"), None);
    }
}
