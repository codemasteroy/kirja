use rust_decimal::{Decimal, RoundingStrategy};
use std::str::FromStr;

use crate::DomainError;

/// Round a monetary amount to 2 decimal places (EUR cents) using Finnish commercial rounding
/// (half away from zero / *puolesta ylöspäin*).
pub fn round_eur(amount: Decimal) -> Decimal {
    amount
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
        .normalize()
        .round_dp(2)
}

/// Largest absolute EUR amount accepted anywhere in the ledger (`999 999 999 999,99`).
///
/// Bounding amounts keeps every downstream `Decimal` product (VAT, totals, report sums) far
/// away from the 96-bit mantissa limit, so untrusted import files or tool arguments cannot
/// trigger an arithmetic-overflow panic or persist an absurd immutable voucher.
pub const MAX_EUR_AMOUNT: Decimal = Decimal::from_parts(0x107A_3FFF, 0x5AF3, 0, false, 2);

/// Normalize an exact EUR amount to canonical scale = 2 (e.g., `10` -> `10.00`).
pub fn normalize_eur(amount: Decimal) -> Result<Decimal, DomainError> {
    if amount.abs() > MAX_EUR_AMOUNT {
        return Err(DomainError::AmountOutOfRange(amount));
    }
    let normalized = amount.normalize();
    if normalized.scale() > 2 {
        return Err(DomainError::ExcessivePrecision(amount));
    }
    let mut canonical = amount;
    canonical.rescale(2);
    Ok(canonical)
}

/// Convert an integer number of Euro cents into an exact `Decimal` (e.g., `15050` -> `150.50`).
pub fn from_cents(cents: i64) -> Decimal {
    Decimal::new(cents, 2)
}

/// Parse a monetary string accepting either `.` or Finnish `,` as decimal separator,
/// stripping optional whitespace and trailing `€` / `EUR`.
pub fn parse_eur(raw: &str) -> Result<Decimal, DomainError> {
    let spaced = raw
        .trim()
        .trim_end_matches("EUR")
        .trim_end_matches('€')
        .trim()
        .replace('\u{00A0}', " ")
        .replace(',', ".");
    let unsigned = spaced.strip_prefix(['-', '+']).unwrap_or(&spaced).trim();
    // Spaces are thousands separators, so `1 2 3,4` is not taken for 123,40.
    let whole = unsigned.split('.').next().unwrap_or_default();
    let mut groups = whole.split(' ');
    let first = groups.next().unwrap_or_default();
    let is_grouped = !whole.contains(' ')
        || (1..=3).contains(&first.len()) && groups.all(|group| group.len() == 3);
    // Plain decimal notation only: `Decimal::from_str` would otherwise accept scientific
    // notation (`1e28`) and digit separators (`1_000`).
    let digits = whole.replace(' ', "") + &unsigned[whole.len()..];
    if !is_grouped || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return Err(DomainError::InvalidMoney(raw.to_string()));
    }
    let sign = if spaced.starts_with('-') { "-" } else { "" };
    let cleaned = format!("{sign}{digits}");
    let parsed =
        Decimal::from_str(&cleaned).map_err(|_| DomainError::InvalidMoney(raw.to_string()))?;
    normalize_eur(parsed)
}

/// Format an exact `Decimal` with 2 decimal places using Finnish comma separator (e.g., `1 234,56`).
pub fn format_fi_eur(amount: Decimal) -> String {
    let rounded = round_eur(amount);
    let negative = rounded.is_sign_negative() && !rounded.is_zero();
    let abs = rounded.abs();
    let s = format!("{:.2}", abs);
    let (int_part, frac_part) = s.split_once('.').unwrap_or((&s, "00"));

    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push(' ');
        }
        grouped.push(ch);
    }
    let grouped_int: String = grouped.chars().rev().collect();

    if negative {
        format!("-{},{}", grouped_int, frac_part)
    } else {
        format!("{},{}", grouped_int, frac_part)
    }
}

/// Compute VAT amount from a tax-exclusive (net) base and VAT percentage (e.g., `25.5`).
///
/// Uses exact `Decimal` arithmetic with `MidpointAwayFromZero` rounding to 2 decimals.
pub fn compute_vat_from_net(net: Decimal, rate_percent: Decimal) -> Decimal {
    if rate_percent.is_zero() || net.is_zero() {
        return Decimal::new(0, 2);
    }
    round_eur(mul_div_saturating(net, rate_percent, Decimal::ONE_HUNDRED))
}

/// `a * b / c` without panicking: out-of-range intermediate results saturate to
/// `±Decimal::MAX`, which `normalize_eur` / voucher validation then rejects.
fn mul_div_saturating(a: Decimal, b: Decimal, c: Decimal) -> Decimal {
    let negative = (a.is_sign_negative() ^ b.is_sign_negative()) ^ c.is_sign_negative();
    a.checked_mul(b)
        .and_then(|p| p.checked_div(c))
        .or_else(|| a.checked_div(c).and_then(|q| q.checked_mul(b)))
        .unwrap_or(if negative { Decimal::MIN } else { Decimal::MAX })
}

/// Split a VAT-inclusive (gross) amount into `(net, vat)` such that `net + vat == gross` exactly.
///
/// Formula: `vat = round_eur(gross * rate / (100 + rate))`, `net = gross - vat`.
pub fn split_gross_to_net_and_vat(gross: Decimal, rate_percent: Decimal) -> (Decimal, Decimal) {
    let gross_eur = round_eur(gross);
    if rate_percent.is_zero() || gross_eur.is_zero() {
        return (gross_eur, Decimal::new(0, 2));
    }
    let divisor = Decimal::ONE_HUNDRED.saturating_add(rate_percent);
    let vat = round_eur(mul_div_saturating(gross_eur, rate_percent, divisor));
    let net = round_eur(gross_eur.saturating_sub(vat));
    (net, vat)
}
