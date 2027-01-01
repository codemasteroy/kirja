//! What the model is asked about a purchase, and how its answer is used.

use chrono::NaiveDate;
use kirja_core::{vat_code_on_date, Account, AccountType, VatCode, VatDirection};

const MAX_NAME_CHARS: usize = 80;

/// The accounts a purchase can be booked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurchaseAccounts {
    pub instructions: String,
    pub codes: Vec<String>,
}

impl PurchaseAccounts {
    /// `None` if the ledger has no expense account.
    pub fn new(accounts: &[Account]) -> Option<Self> {
        let usable: Vec<&Account> = accounts
            .iter()
            .filter(|a| a.is_active && !a.is_heading && a.account_type == AccountType::Expense)
            .collect();
        if usable.is_empty() {
            return None;
        }
        // Longer advice made the answers worse in the trials.
        let mut instructions = "Olet suomalaisen pienyrityksen kirjanpitäjä. Valitse ostolle \
             tilikartan kulutili. Vastaa vain tilin numerolla.\n\nTilikartta:\n"
            .to_string();
        for a in &usable {
            let name: String = one_line(&a.name).chars().take(MAX_NAME_CHARS).collect();
            instructions += &format!("{} {name}\n", a.code);
        }
        instructions.push('\n');
        Some(Self {
            instructions,
            codes: usable.iter().map(|a| a.code.clone()).collect(),
        })
    }
}

/// The question about a purchase. `text` names the seller, and maybe what was bought.
pub fn question(text: &str) -> String {
    format!("Osto: {}", one_line(text))
}

fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How VAT is booked for a purchase on an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurchaseVat<'a> {
    None,
    /// The VAT code, and the account of the VAT.
    Deductible(&'a VatCode, &'a str),
}

/// The VAT of a purchase on `date`, from the default VAT code of its account. `None` if the account
/// needs a posting that is not only a purchase and its VAT, such as reverse charge.
pub fn purchase_vat<'a>(
    account: &Account,
    vat_codes: &'a [VatCode],
    date: NaiveDate,
) -> Option<PurchaseVat<'a>> {
    let Some(code) = account.default_vat_code.as_deref() else {
        return Some(PurchaseVat::None);
    };
    let vat = vat_code_on_date(vat_codes, code, date)?;
    match vat.direction {
        VatDirection::Purchase if !vat.rate.is_zero() => Some(PurchaseVat::Deductible(
            vat,
            vat.vat_account_code.as_deref()?,
        )),
        VatDirection::Purchase | VatDirection::Exempt => Some(PurchaseVat::None),
        VatDirection::Sales | VatDirection::ReverseCharge => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirja_core::ReportGroup;

    fn account(code: &str, account_type: AccountType) -> Account {
        Account {
            code: code.into(),
            name: format!("Tili\n{code}"),
            account_type,
            parent_code: None,
            is_heading: false,
            default_vat_code: None,
            report_group: ReportGroup::CashAndBank,
            is_active: true,
        }
    }

    #[test]
    fn only_usable_expense_accounts_are_offered() {
        let mut accounts = vec![
            account("1910", AccountType::Asset),
            account("4000", AccountType::Expense),
            account("4001", AccountType::Expense),
            account("4002", AccountType::Expense),
        ];
        accounts[2].is_active = false;
        accounts[3].is_heading = true;
        let offered = PurchaseAccounts::new(&accounts).unwrap();
        assert_eq!(offered.codes, ["4000"]);
        assert!(offered.instructions.ends_with("\n4000 Tili 4000\n\n"));
        assert_eq!(PurchaseAccounts::new(&accounts[..1]), None);
    }

    #[test]
    fn vat_comes_from_the_account() {
        let vat = |code: &str, direction, rate: i64| VatCode {
            code: code.into(),
            description: String::new(),
            rate: rate.into(),
            direction,
            vat_account_code: Some("1763".into()),
            is_active: true,
        };
        let codes = [
            vat("OSTO10", VatDirection::Purchase, 10),
            vat("EU", VatDirection::ReverseCharge, 10),
            vat("NOLLA", VatDirection::Exempt, 0),
        ];
        let date = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let mut a = account("4000", AccountType::Expense);
        assert_eq!(purchase_vat(&a, &codes, date), Some(PurchaseVat::None));
        for (code, want) in [
            ("OSTO10", Some(PurchaseVat::Deductible(&codes[0], "1763"))),
            ("EU", None),
            ("NOLLA", Some(PurchaseVat::None)),
            ("POISTETTU", None),
        ] {
            a.default_vat_code = Some(code.into());
            assert_eq!(purchase_vat(&a, &codes, date), want, "{code}");
        }
    }
}
