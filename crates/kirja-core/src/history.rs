//! Finds how a purchase or sale was booked before, from the committed vouchers of the same seller
//! or buyer.
//!
//! A voucher has no field for the other party, so it is read from the description: imported bank
//! rows start with its name, as in `Elisa Oyj — Lasku 123`, and people usually write it first.
//!
//! The result is a guess for the user to check. Nothing is booked from it as such.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::{
    compute_vat_from_net, vat_code_on_date, Account, Side, VatCode, VatDirection, Voucher,
    VoucherLine,
};

/// Between the other party and the rest of a description.
const SEPARATORS: [&str; 4] = [" — ", " – ", " - ", ": "];

/// Company forms, which are often left out or written in another way.
const COMPANY_FORMS: [&str; 9] = ["oy", "oyj", "ab", "abp", "ky", "tmi", "ry", "ltd", "oü"];

/// Descriptions that name no other party.
const GENERIC: [&str; 23] = [
    "pankkitapahtuma",
    "saapuva maksu",
    "lähtevä maksu",
    "tilisiirto",
    "korttiosto",
    "korttimaksu",
    "pankkikorttiosto",
    "verkkomaksu",
    "osto",
    "maksu",
    "lasku",
    "kuitti",
    // `kirja-capture` gives this to receipts without a description
    "kuitti puhelimesta",
    "viitemaksu",
    "viitesiirto",
    "sepa-maksu",
    "sepa-tilisiirto",
    "itsepalvelu",
    "e-lasku",
    "pano",
    "nosto",
    "otto",
    "automaattinosto",
];

/// `description` in lower case and with single spaces, or `None` if it names no other party.
fn description_key(description: &str) -> Option<String> {
    let key = description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!key.is_empty() && !GENERIC.contains(&key.as_str())).then_some(key)
}

/// The other party in `description`, without its company form and numbers such as those of a
/// receipt or a shop.
fn party_key(description: &str) -> Option<String> {
    let description = description_key(description)?;
    let end = SEPARATORS.iter().filter_map(|s| description.find(s)).min();
    let party = &description[..end.unwrap_or(description.len())];
    let words: Vec<&str> = party
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .filter(|w| !COMPANY_FORMS.contains(w))
        .filter(|w| !w.chars().all(|c| c.is_ascii_digit()))
        .collect();
    description_key(&words.join(" "))
}

/// Whether `description` names a seller or buyer, and not only the type of a payment.
pub fn names_party(description: &str) -> bool {
    party_key(description).is_some()
}

/// The latest voucher for each description and each other party.
pub struct VoucherHistory<'a> {
    by_description: HashMap<String, &'a Voucher>,
    by_party: HashMap<String, &'a Voucher>,
}

impl<'a> VoucherHistory<'a> {
    /// Leaves out corrections, corrected vouchers, those with an account that can no longer be
    /// used, and those that don't fit `is_suitable`.
    pub fn new(
        vouchers: &'a [Voucher],
        accounts: &[Account],
        is_suitable: impl Fn(&Voucher) -> bool,
    ) -> Self {
        let corrected: HashSet<&str> = vouchers
            .iter()
            .filter_map(|v| v.corrects_voucher_id.as_deref())
            .collect();
        let usable: HashSet<&str> = accounts
            .iter()
            .filter(|a| a.is_active && !a.is_heading)
            .map(|a| a.code.as_str())
            .collect();
        let mut suitable: Vec<&Voucher> = vouchers
            .iter()
            .filter(|v| {
                v.corrects_voucher_id.is_none()
                    && !corrected.contains(v.id.as_str())
                    && v.lines
                        .iter()
                        .all(|l| usable.contains(l.account_code.as_str()))
                    && is_suitable(v)
            })
            .collect();
        // Voucher numbers only order vouchers within one series.
        suitable.sort_by_key(|v| (v.entry_date, v.committed_at, v.voucher_number));
        // A later voucher replaces an earlier one.
        let latest = |key: fn(&str) -> Option<String>| {
            suitable
                .iter()
                .filter_map(|v| Some((key(&v.description)?, *v)))
                .collect()
        };
        Self {
            by_description: latest(description_key),
            by_party: latest(party_key),
        }
    }

    /// The latest voucher with the same description, or else with the same other party.
    pub fn find(&self, description: &str) -> Option<&'a Voucher> {
        let find = |map: &HashMap<String, &'a Voucher>, key: Option<String>| {
            key.and_then(|k| map.get(&k).copied())
        };
        find(&self.by_description, description_key(description))
            .or_else(|| find(&self.by_party, party_key(description)))
    }

    /// The latest voucher with the same other party.
    pub fn latest_of_party(&self, description: &str) -> Option<&'a Voucher> {
        self.by_party.get(&party_key(description)?).copied()
    }
}

/// The lines of a voucher that books one payment to one account, with or without VAT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimplePosting<'a> {
    /// The whole sum, such as the bank account.
    pub payment: &'a VoucherLine,
    /// The purchase or sale, without VAT.
    pub contra: &'a VoucherLine,
    /// The VAT account, if there is VAT.
    pub vat: Option<&'a VoucherLine>,
}

impl<'a> SimplePosting<'a> {
    /// The lines of `voucher` if its payment is on `payment_side`: credit for a purchase.
    pub fn of(voucher: &'a Voucher, payment_side: Side) -> Option<Self> {
        let (payments, others): (Vec<_>, Vec<_>) =
            voucher.lines.iter().partition(|l| l.side == payment_side);
        let [payment] = payments[..] else {
            return None;
        };
        if payment.vat_code.is_some() {
            return None;
        }
        let rate = |l: &VoucherLine| l.vat_rate.unwrap_or_default();
        let (contra, vat) = match others[..] {
            [contra] if rate(contra).is_zero() => (contra, None),
            [a, b] => {
                let (contra, vat) = if a.vat_code.is_some() { (a, b) } else { (b, a) };
                let expected = contra
                    .vat_amount
                    .map(|v| v.abs())
                    .unwrap_or_else(|| compute_vat_from_net(contra.amount, rate(contra)));
                let is_vat = contra.vat_code.is_some()
                    && vat.vat_code.is_none()
                    && !rate(contra).is_zero()
                    && (vat.amount.checked_sub(expected))
                        .is_some_and(|d| d.abs() <= Decimal::new(1, 2));
                if !is_vat {
                    return None;
                }
                (contra, Some(vat))
            }
            _ => return None,
        };
        Some(Self {
            payment,
            contra,
            vat,
        })
    }

    /// The VAT code for booking the same on `date`, when the rate may have changed. `Ok(None)` if
    /// the voucher has none, and `Err` if there is no suitable code any more.
    pub fn vat_code_on<'v>(
        &self,
        vat_codes: &'v [VatCode],
        date: NaiveDate,
    ) -> Result<Option<&'v VatCode>, NoVatCode> {
        let Some(code) = self.contra.vat_code.as_deref() else {
            return Ok(None);
        };
        let direction = match self.payment.side {
            Side::Credit => VatDirection::Purchase,
            Side::Debit => VatDirection::Sales,
        };
        vat_code_on_date(vat_codes, code, date)
            // Reverse charge VAT is not a part of the payment.
            .filter(|v| v.rate.is_zero() || v.direction == direction)
            .filter(|v| v.rate.is_zero() == self.vat.is_none())
            .map(Some)
            .ok_or(NoVatCode)
    }
}

/// The VAT code of an earlier voucher can't be used on the new date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoVatCode;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_party_is_read_from_the_description() {
        let key = |s: &str| party_key(s).unwrap_or_default();
        for same in [
            "Elisa Oyj",
            "ELISA OYJ — Lasku 123",
            "elisa - puhelin",
            "Elisa: tammikuu",
            "Elisa 0012",
        ] {
            assert_eq!(key(same), "elisa", "{same}");
        }
        assert_eq!(key("K-Market Kamppi 1234"), "k market kamppi");
        assert_eq!(key("Kahvila Ääni"), "kahvila ääni");
        // Nothing to find the other party by
        for none in [
            "",
            "Pankkitapahtuma — Viesti",
            "KORTTIOSTO",
            "Kuitti",
            "Oy 123",
            "—",
        ] {
            assert_eq!(party_key(none), None, "{none}");
        }
    }
}
