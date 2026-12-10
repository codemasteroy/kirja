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

/// Normalize an exact EUR amount to canonical scale = 2 (e.g., `10` -> `10.00`).
pub fn normalize_eur(amount: Decimal) -> Result<Decimal, DomainError> {
    let normalized = amount.normalize();
    if normalized.scale() > 2 {
        return Err(DomainError::ExcessivePrecision(amount));
    }
    Ok(amount.round_dp(2))
}

/// Convert an integer number of Euro cents into an exact `Decimal` (e.g., `15050` -> `150.50`).
pub fn from_cents(cents: i64) -> Decimal {
    Decimal::new(cents, 2)
}

/// Parse a monetary string accepting either `.` or Finnish `,` as decimal separator,
/// stripping optional whitespace and trailing `€` / `EUR`.
pub fn parse_eur(raw: &str) -> Result<Decimal, DomainError> {
    let cleaned = raw
        .trim()
        .trim_end_matches("EUR")
        .trim_end_matches('€')
        .replace([' ', '\u{00A0}'], "")
        .replace(',', ".");
    let parsed = Decimal::from_str(&cleaned)
        .map_err(|_| DomainError::InvalidMoney(raw.to_string()))?;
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
    let hundred = Decimal::from(100);
    round_eur((net * rate_percent) / hundred)
}

/// Split a VAT-inclusive (gross) amount into `(net, vat)` such that `net + vat == gross` exactly.
///
/// Formula: `vat = round_eur(gross * rate / (100 + rate))`, `net = gross - vat`.
pub fn split_gross_to_net_and_vat(gross: Decimal, rate_percent: Decimal) -> (Decimal, Decimal) {
    let gross_eur = round_eur(gross);
    if rate_percent.is_zero() || gross_eur.is_zero() {
        return (gross_eur, Decimal::new(0, 2));
    }
    let hundred = Decimal::from(100);
    let vat = round_eur((gross_eur * rate_percent) / (hundred + rate_percent));
    let net = round_eur(gross_eur - vat);
    (net, vat)
}
