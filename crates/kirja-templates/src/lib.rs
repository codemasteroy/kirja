//! Embedded Finnish charts of accounts (*tilikartta*), VAT codes (*ALV-koodit*),
//! and default voucher series (*tositelajit*).

pub mod asunto_oy;
pub mod liikekirjuri;
pub mod vuokraustoiminta;
pub mod yhdistys;

use kirja_core::{Account, TemplateKind, VatCode, VatDirection, VoucherSeries};
use rust_decimal::Decimal;
use std::str::FromStr;

/// Return the embedded chart of accounts for a Finnish organization template.
pub fn accounts_for_template(kind: TemplateKind) -> Vec<Account> {
    match kind {
        TemplateKind::Liikekirjuri => liikekirjuri::accounts(),
        TemplateKind::Yhdistys => yhdistys::accounts(),
        TemplateKind::AsuntoOy => asunto_oy::accounts(),
        TemplateKind::Vuokraustoiminta => vuokraustoiminta::accounts(),
        TemplateKind::Custom => Vec::new(),
    }
}

/// Standard Finnish VAT codes including the current 25.5% general rate (effective 1 Sep 2024),
/// reduced 13.5% (effective 1 Jan 2026) and 10% rates, legacy 24% and 14% rates, reverse charge and import codes, and tax-exempt codes.
pub fn default_vat_codes() -> Vec<VatCode> {
    let d = |s: &str| Decimal::from_str(s).expect("valid decimal constant");
    vec![
        VatCode {
            code: "ALV255".into(),
            description: "Kotimaan myynti 25,5 % (yleinen verokanta)".into(),
            rate: d("25.5"),
            direction: VatDirection::Sales,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ALV135".into(),
            description: "Kotimaan myynti 13,5 % (alennettu verokanta)".into(),
            rate: d("13.5"),
            direction: VatDirection::Sales,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ALV14".into(),
            description: "Kotimaan myynti 14 % (historiallinen alennettu verokanta)".into(),
            rate: d("14.0"),
            direction: VatDirection::Sales,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ALV10".into(),
            description: "Kotimaan myynti 10 % (alennettu verokanta)".into(),
            rate: d("10.0"),
            direction: VatDirection::Sales,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ALV24".into(),
            description: "Kotimaan myynti 24 % (historiallinen yleinen verokanta)".into(),
            rate: d("24.0"),
            direction: VatDirection::Sales,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ALV0".into(),
            description: "Nollaverokannan alainen myynti 0 %".into(),
            rate: d("0.0"),
            direction: VatDirection::Exempt,
            vat_account_code: None,
            is_active: true,
        },
        VatCode {
            code: "EU-PALV0".into(),
            description: "EU-palvelumyynti 0 % (käännetty verovelvollisuus)".into(),
            rate: d("0.0"),
            direction: VatDirection::Exempt,
            vat_account_code: None,
            is_active: true,
        },
        VatCode {
            code: "EU-TAV0".into(),
            description: "EU-tavaramyynti 0 % (yhteisömyynti)".into(),
            rate: d("0.0"),
            direction: VatDirection::Exempt,
            vat_account_code: None,
            is_active: true,
        },
        VatCode {
            code: "RAK0".into(),
            description: "Rakentamispalvelun myynti 0 % (käännetty verovelvollisuus)".into(),
            rate: d("0.0"),
            direction: VatDirection::Exempt,
            vat_account_code: None,
            is_active: true,
        },
        VatCode {
            code: "ROMU0".into(),
            description: "Metalliromun myynti 0 % (käännetty verovelvollisuus)".into(),
            rate: d("0.0"),
            direction: VatDirection::Exempt,
            vat_account_code: None,
            is_active: true,
        },
        VatCode {
            code: "OSTO255".into(),
            description: "Kotimaan vähennettävä osto 25,5 %".into(),
            rate: d("25.5"),
            direction: VatDirection::Purchase,
            vat_account_code: Some("1763".into()),
            is_active: true,
        },
        VatCode {
            code: "OSTO135".into(),
            description: "Kotimaan vähennettävä osto 13,5 %".into(),
            rate: d("13.5"),
            direction: VatDirection::Purchase,
            vat_account_code: Some("1763".into()),
            is_active: true,
        },
        VatCode {
            code: "OSTO14".into(),
            description: "Kotimaan vähennettävä osto 14 % (historiallinen)".into(),
            rate: d("14.0"),
            direction: VatDirection::Purchase,
            vat_account_code: Some("1763".into()),
            is_active: true,
        },
        VatCode {
            code: "OSTO10".into(),
            description: "Kotimaan vähennettävä osto 10 %".into(),
            rate: d("10.0"),
            direction: VatDirection::Purchase,
            vat_account_code: Some("1763".into()),
            is_active: true,
        },
        VatCode {
            code: "OSTO24".into(),
            description: "Kotimaan vähennettävä osto 24 % (historiallinen)".into(),
            rate: d("24.0"),
            direction: VatDirection::Purchase,
            vat_account_code: Some("1763".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-OSTO255".into(),
            description: "EU-osto 25,5 % ilman erittelyä (käytä koodia EU-PALV255 tai EU-TAV255)"
                .into(),
            rate: d("25.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-PALV255".into(),
            description: "EU-palveluosto 25,5 % (käännetty verovelvollisuus)".into(),
            rate: d("25.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-PALV135".into(),
            description: "EU-palveluosto 13,5 % (käännetty verovelvollisuus)".into(),
            rate: d("13.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-PALV10".into(),
            description: "EU-palveluosto 10 % (käännetty verovelvollisuus)".into(),
            rate: d("10.0"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-TAV255".into(),
            description: "EU-tavaraosto 25,5 % (yhteisöhankinta)".into(),
            rate: d("25.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-TAV135".into(),
            description: "EU-tavaraosto 13,5 % (yhteisöhankinta)".into(),
            rate: d("13.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-TAV10".into(),
            description: "EU-tavaraosto 10 % (yhteisöhankinta)".into(),
            rate: d("10.0"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "EU-TAVOSTO0".into(),
            description: "Veroton EU-tavaraosto 0 % (yhteisöhankinta)".into(),
            rate: d("0.0"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ULKO-PALV255".into(),
            description: "Palveluosto EU:n ulkopuolelta 25,5 % (käännetty verovelvollisuus)".into(),
            rate: d("25.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ULKO-PALV135".into(),
            description: "Palveluosto EU:n ulkopuolelta 13,5 % (käännetty verovelvollisuus)".into(),
            rate: d("13.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ULKO-PALV10".into(),
            description: "Palveluosto EU:n ulkopuolelta 10 % (käännetty verovelvollisuus)".into(),
            rate: d("10.0"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "TUONTI255".into(),
            description:
                "Tavaran maahantuonti EU:n ulkopuolelta 25,5 % (peruste tullauspäätöksestä)".into(),
            rate: d("25.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "TUONTI135".into(),
            description:
                "Tavaran maahantuonti EU:n ulkopuolelta 13,5 % (peruste tullauspäätöksestä)".into(),
            rate: d("13.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "TUONTI10".into(),
            description: "Tavaran maahantuonti EU:n ulkopuolelta 10 % (peruste tullauspäätöksestä)"
                .into(),
            rate: d("10.0"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "TUONTI0".into(),
            description:
                "Veroton tavaran maahantuonti EU:n ulkopuolelta 0 % (peruste tullauspäätöksestä)"
                    .into(),
            rate: d("0.0"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "RAK255".into(),
            description: "Rakentamispalvelun osto 25,5 % (käännetty verovelvollisuus)".into(),
            rate: d("25.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "ROMU255".into(),
            description: "Metalliromun osto 25,5 % (käännetty verovelvollisuus)".into(),
            rate: d("25.5"),
            direction: VatDirection::ReverseCharge,
            vat_account_code: Some("2939".into()),
            is_active: true,
        },
        VatCode {
            code: "VEROTON".into(),
            description: "Arvonlisäveroton tapahtuma".into(),
            rate: d("0.0"),
            direction: VatDirection::Exempt,
            vat_account_code: None,
            is_active: true,
        },
    ]
}

/// Default Finnish voucher series (*tositelajit*).
pub fn default_voucher_series() -> Vec<VoucherSeries> {
    vec![
        VoucherSeries {
            code: "MU".into(),
            name: "Muistiotosite".into(),
        },
        VoucherSeries {
            code: "MY".into(),
            name: "Myyntitosite".into(),
        },
        VoucherSeries {
            code: "OS".into(),
            name: "Ostotosite".into(),
        },
        VoucherSeries {
            code: "PA".into(),
            name: "Pankkitosite".into(),
        },
        VoucherSeries {
            code: "KA".into(),
            name: "Kassatosite".into(),
        },
        VoucherSeries {
            code: "KO".into(),
            name: "Korjaustosite".into(),
        },
        VoucherSeries {
            code: "TP".into(),
            name: "Tilinpäätöstosite".into(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Since 1 January 2025 only newspapers and magazines have the 10 % rate. Travel, accommodation,
    /// books and the rest moved to 14 %, and to 13.5 % on 1 January 2026.
    /// Source: vero.fi, Arvonlisäverovelvollisen opas, 5.2 and 5.3.
    #[test]
    fn default_vat_codes_of_accounts_have_current_rates() {
        for kind in [
            TemplateKind::Liikekirjuri,
            TemplateKind::Yhdistys,
            TemplateKind::AsuntoOy,
            TemplateKind::Vuokraustoiminta,
        ] {
            for account in accounts_for_template(kind) {
                let code = account.default_vat_code.as_deref().unwrap_or_default();
                assert!(
                    !code.ends_with("14") && !code.ends_with("24"),
                    "{} in {kind:?} has {code}",
                    account.code
                );
                if code.ends_with("10") {
                    assert!(account.name.ends_with("10 %"), "{}", account.name);
                }
            }
        }
    }

    /// One default code can't suit both: allowances have no VAT to deduct.
    #[test]
    fn travel_tickets_and_allowances_have_their_own_accounts() {
        for kind in [
            TemplateKind::Liikekirjuri,
            TemplateKind::Yhdistys,
            TemplateKind::AsuntoOy,
            TemplateKind::Vuokraustoiminta,
        ] {
            for account in accounts_for_template(kind) {
                let name = account.name.to_lowercase();
                let is_allowance = ["päiväraha", "kilometrikorvau", "matkakorvau"]
                    .iter()
                    .any(|w| name.contains(w));
                let has_vat = account
                    .default_vat_code
                    .as_deref()
                    .is_some_and(|c| c != "VEROTON");
                assert!(!(is_allowance && has_vat), "{name} in {kind:?}");
            }
        }
        let accounts = accounts_for_template(TemplateKind::Liikekirjuri);
        let code_of = |code: &str| {
            let account = accounts.iter().find(|a| a.code == code).unwrap();
            account.default_vat_code.as_deref()
        };
        assert_eq!(code_of("7800"), Some("OSTO135"));
        assert_eq!(code_of("7810"), None);
    }

    #[test]
    fn all_templates_have_unique_codes_and_valid_parents_and_vat_codes() {
        let vat_codes: HashSet<String> = default_vat_codes().into_iter().map(|v| v.code).collect();

        for kind in [
            TemplateKind::Liikekirjuri,
            TemplateKind::Yhdistys,
            TemplateKind::AsuntoOy,
            TemplateKind::Vuokraustoiminta,
        ] {
            let accounts = accounts_for_template(kind);
            assert!(accounts.len() >= 25, "{kind:?} should have full chart");
            let mut seen = HashSet::new();
            for acc in &accounts {
                assert!(
                    seen.insert(acc.code.clone()),
                    "duplicate code {} in {kind:?}",
                    acc.code
                );
            }
            for acc in &accounts {
                kirja_core::validate_account(acc)
                    .unwrap_or_else(|e| panic!("invalid account {} in {kind:?}: {e}", acc.code));
                if let Some(ref parent) = acc.parent_code {
                    assert!(
                        seen.contains(parent),
                        "missing parent {parent} for {} in {kind:?}",
                        acc.code
                    );
                }
                if let Some(ref vc) = acc.default_vat_code {
                    assert!(
                        vat_codes.contains(vc),
                        "unknown default_vat_code {vc} on {} in {kind:?}",
                        acc.code
                    );
                }
            }
        }
    }
}
