//! Which VAT code fits a VAT rate. The VAT report counts only lines with a code, so VAT without one
//! would be missing from it.

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;

use crate::{DomainError, VatCode, VatDirection};

/// The active code for `rate` in `direction`, or `None` for 0 %: there is no VAT to report, and
/// several codes fit, which the rate alone can't tell apart.
///
/// The rate is refused unless exactly one code has it. `date` only limits which rates the error
/// suggests: an earlier rate is still correct on a late invoice or payment.
pub fn vat_code_for_rate<'a>(
    vat_codes: impl IntoIterator<Item = &'a VatCode>,
    direction: VatDirection,
    rate: Decimal,
    date: NaiveDate,
) -> Result<Option<&'a VatCode>, DomainError> {
    if rate.is_zero() {
        return Ok(None);
    }
    let mut usable: Vec<&VatCode> = vat_codes
        .into_iter()
        .filter(|v| v.is_active && v.direction == direction && v.rate > Decimal::ZERO)
        .collect();
    usable.sort_by(|a, b| b.rate.cmp(&a.rate).then_with(|| a.code.cmp(&b.code)));
    let matching: Vec<&VatCode> = usable.iter().filter(|v| v.rate == rate).copied().collect();
    match matching[..] {
        [code] => Ok(Some(code)),
        [] => Err(DomainError::NoVatCodeForRate {
            rate,
            valid: usable
                .iter()
                .filter(|v| is_rate_in_force(v.rate, date))
                .map(|v| format!("{} % ({})", format_vat_rate(v.rate), v.code))
                .chain(["0 %".to_string()])
                .collect::<Vec<_>>()
                .join(", "),
        }),
        _ => Err(DomainError::AmbiguousVatRate {
            rate,
            codes: matching
                .iter()
                .map(|v| v.code.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        }),
    }
}

/// Refuse a rate that is not the rate of its code.
pub fn check_vat_code_rate(vat_code: &VatCode, rate: Decimal) -> Result<(), DomainError> {
    if vat_code.rate == rate {
        return Ok(());
    }
    Err(DomainError::VatRateNotOfCode {
        code: vat_code.code.clone(),
        code_rate: vat_code.rate,
        rate,
    })
}

/// Whether a Finnish VAT rate that has changed was in force on `date`. True for all other rates.
fn is_rate_in_force(rate: Decimal, date: NaiveDate) -> bool {
    let month = (date.year(), date.month());
    if rate == Decimal::new(24, 0) {
        month < (2024, 9)
    } else if rate == Decimal::new(255, 1) {
        month >= (2024, 9)
    } else if rate == Decimal::new(14, 0) {
        month < (2026, 1)
    } else if rate == Decimal::new(135, 1) {
        month >= (2026, 1)
    } else {
        true
    }
}

/// `25.5` as `25,5`.
pub(crate) fn format_vat_rate(rate: Decimal) -> String {
    rate.normalize().to_string().replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn codes() -> Vec<VatCode> {
        [
            ("ALV0", "0", VatDirection::Exempt),
            ("VEROTON", "0", VatDirection::Exempt),
            ("ALV10", "10.0", VatDirection::Sales),
            ("ALV135", "13.5", VatDirection::Sales),
            ("ALV14", "14.0", VatDirection::Sales),
            ("ALV24", "24.0", VatDirection::Sales),
            ("ALV255", "25.5", VatDirection::Sales),
            ("OSTO255", "25.5", VatDirection::Purchase),
            ("EU-OSTO255", "25.5", VatDirection::ReverseCharge),
        ]
        .map(|(code, rate, direction)| VatCode {
            code: code.into(),
            description: String::new(),
            rate: dec(rate),
            direction,
            vat_account_code: None,
            is_active: true,
        })
        .into()
    }

    fn code_for(codes: &[VatCode], direction: VatDirection, rate: &str) -> Option<String> {
        vat_code_for_rate(codes, direction, dec(rate), date("2026-02-01"))
            .unwrap()
            .map(|v| v.code.clone())
    }

    #[test]
    fn the_only_code_of_a_rate_is_used() {
        let codes = codes();
        for (direction, rate, code) in [
            (VatDirection::Sales, "25.5", Some("ALV255")),
            (VatDirection::Sales, "10", Some("ALV10")),
            // The rate of last year, for a late invoice.
            (VatDirection::Sales, "14", Some("ALV14")),
            (VatDirection::Purchase, "25.50", Some("OSTO255")),
            (VatDirection::Sales, "0", None),
        ] {
            assert_eq!(code_for(&codes, direction, rate).as_deref(), code, "{rate}");
        }
    }

    #[test]
    fn a_rate_without_a_code_lists_the_rates_of_the_day() {
        let codes = codes();
        let message = |rate: &str, day: &str| {
            vat_code_for_rate(&codes, VatDirection::Sales, dec(rate), date(day))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            message("25", "2026-01-01"),
            "Verokannalle 25 % ei ole ALV-koodia. Mahdolliset verokannat: 25,5 % (ALV255), 13,5 % (ALV135), 10 % (ALV10), 0 %."
        );
        assert!(message("77", "2025-12-31").contains(": 25,5 % (ALV255), 14 % (ALV14), 10 %"));
        assert!(message("-5", "2024-08-31").contains(": 24 % (ALV24), 14 % (ALV14), 10 %"));
        assert!(message("8", "2024-09-01").contains(": 25,5 % (ALV255), 14 %"));
        // No codes at all.
        let err = vat_code_for_rate(&[], VatDirection::Sales, dec("10"), date("2026-01-01"));
        assert!(err.unwrap_err().to_string().ends_with("verokannat: 0 %."));
    }

    #[test]
    fn a_rate_must_be_the_rate_of_its_code() {
        let alv255 = &codes()[6];
        check_vat_code_rate(alv255, dec("25.50")).unwrap();
        assert_eq!(
            check_vat_code_rate(alv255, dec("10.0"))
                .unwrap_err()
                .to_string(),
            "ALV-koodin ALV255 verokanta on 25,5 %, ei 10 %. Valitse ALV-koodi uudelleen."
        );
    }

    #[test]
    fn a_rate_with_several_codes_is_not_guessed_and_inactive_codes_do_not_count() {
        let mut codes = codes();
        codes.push(VatCode {
            code: "OMA".into(),
            ..codes[6].clone()
        });
        let err = vat_code_for_rate(&codes, VatDirection::Sales, dec("25.5"), date("2026-02-01"))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Verokannalla 25,5 % on useita ALV-koodeja: ALV255, OMA. Valitse niistä yksi."
        );
        codes[6].is_active = false;
        assert_eq!(
            code_for(&codes, VatDirection::Sales, "25.5").as_deref(),
            Some("OMA")
        );
    }
}
