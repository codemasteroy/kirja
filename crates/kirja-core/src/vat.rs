//! Which VAT code fits a VAT rate, and whether the VAT codes of a voucher match its VAT account
//! lines. The VAT report counts only lines with a code, so VAT without one would be missing from it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;

use crate::{
    compute_vat_from_net, format_fi_eur, split_gross_to_net_and_vat, Account, AccountType,
    DomainError, Invoice, InvoiceKind, ReportGroup, Side, VatCode, VatDirection, Voucher,
    VoucherDraft, VoucherLine, VoucherLineDraft,
};

/// Sales of services to businesses in other EU countries, for which the buyer is liable for the VAT.
pub const EU_SERVICE_SALES_CODE: &str = "EU-PALV0";
/// Sales of goods to businesses in other EU countries.
pub const EU_GOODS_SALES_CODE: &str = "EU-TAV0";

/// Construction services sold to a buyer who is liable for the VAT.
pub const CONSTRUCTION_SALES_CODE: &str = "RAK0";
/// Scrap metal sold to a buyer who is liable for the VAT.
pub const SCRAP_METAL_SALES_CODE: &str = "ROMU0";

/// How the VAT return in OmaVero wants the sales or purchases of a VAT code.
///
/// Source: vero.fi, "Näin ilmoitat arvonlisäveron" (updated 27 November 2026).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VatReturnGroup {
    DomesticSales,
    Deductible,
    EuServicePurchases,
    EuGoodsPurchases,
    /// Reverse charge purchases that the code doesn't tell apart, such as those of `EU-OSTO255`.
    UnspecifiedEuPurchases,
    /// Their tax belongs to domestic sales, and the purchases themselves aren't reported.
    NonEuServicePurchases,
    /// Goods imported from outside the EU. Their base comes from the customs decision.
    Imports,
    /// Construction services and scrap metal bought with reverse charge.
    ConstructionAndScrapPurchases,
    ZeroRatedSales,
    EuServiceSales,
    EuGoodsSales,
    /// Construction services and scrap metal sold with reverse charge.
    ConstructionAndScrapSales,
    /// Tax-exempt sales, purchases without VAT and everything else that OmaVero doesn't ask for.
    NotReported,
}

impl VatReturnGroup {
    pub fn of(vat_code: &VatCode) -> Self {
        match (vat_code.direction, vat_code.code.as_str()) {
            (VatDirection::Sales, _) => Self::DomesticSales,
            (VatDirection::Purchase, _) => Self::Deductible,
            (VatDirection::ReverseCharge, "EU-PALV255" | "EU-PALV135" | "EU-PALV10") => {
                Self::EuServicePurchases
            }
            (
                VatDirection::ReverseCharge,
                "EU-TAV255" | "EU-TAV135" | "EU-TAV10" | "EU-TAVOSTO0",
            ) => Self::EuGoodsPurchases,
            (VatDirection::ReverseCharge, "ULKO-PALV255" | "ULKO-PALV135" | "ULKO-PALV10") => {
                Self::NonEuServicePurchases
            }
            (VatDirection::ReverseCharge, "TUONTI255" | "TUONTI135" | "TUONTI10" | "TUONTI0") => {
                Self::Imports
            }
            (VatDirection::ReverseCharge, "RAK255" | "ROMU255") => {
                Self::ConstructionAndScrapPurchases
            }
            (VatDirection::ReverseCharge, _) => Self::UnspecifiedEuPurchases,
            (VatDirection::Exempt, "ALV0") => Self::ZeroRatedSales,
            (VatDirection::Exempt, EU_SERVICE_SALES_CODE) => Self::EuServiceSales,
            (VatDirection::Exempt, EU_GOODS_SALES_CODE) => Self::EuGoodsSales,
            (VatDirection::Exempt, CONSTRUCTION_SALES_CODE | SCRAP_METAL_SALES_CODE) => {
                Self::ConstructionAndScrapSales
            }
            (VatDirection::Exempt, _) => Self::NotReported,
        }
    }
}

/// Why a 0 % sale has no VAT, when the invoice must state it and have the VAT number of the buyer.
///
/// Source: vero.fi, VAT invoice requirements, 5.1.4, 5.1.12 and 5.1.19.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum VatReason {
    /// Services to a business in another EU country.
    EuService,
    /// Goods to a business in another EU country.
    EuGoods,
    /// Construction services, section 8 c of the VAT Act.
    Construction,
    /// Scrap metal, section 8 d of the VAT Act.
    ScrapMetal,
}

impl VatReason {
    /// The reason of a 0 % sale. The VAT code decides if it tells. Codes such as `ALV0` don't, and
    /// then the account does, see [`crate::is_eu_service_sales_account`].
    pub fn of_zero_rated_sale(
        vat_code: Option<&VatCode>,
        is_eu_service_account: bool,
    ) -> Option<Self> {
        // Like in [`VatReturnGroup::of`], a code with another direction only has the same name.
        let vat_code = vat_code.filter(|v| v.direction == VatDirection::Exempt);
        match vat_code.map(|v| v.code.as_str()) {
            Some(EU_SERVICE_SALES_CODE) => Some(Self::EuService),
            Some(EU_GOODS_SALES_CODE) => Some(Self::EuGoods),
            Some(CONSTRUCTION_SALES_CODE) => Some(Self::Construction),
            Some(SCRAP_METAL_SALES_CODE) => Some(Self::ScrapMetal),
            _ => is_eu_service_account.then_some(Self::EuService),
        }
    }

    /// Whether the buyer is liable for the VAT.
    pub fn is_reverse_charge(self) -> bool {
        self != Self::EuGoods
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::EuService => "eu_service",
            Self::EuGoods => "eu_goods",
            Self::Construction => "construction",
            Self::ScrapMetal => "scrap_metal",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::EuService,
            Self::EuGoods,
            Self::Construction,
            Self::ScrapMetal,
        ]
        .into_iter()
        .find(|r| r.as_str() == s)
    }
}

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

/// The code to suggest on `date` when an account has `code` as its default: the code itself, or the
/// one with the rate that was in force then. `None` if there is none, so that nothing wrong is
/// suggested.
pub fn vat_code_on_date<'a>(
    vat_codes: &'a [VatCode],
    code: &str,
    date: NaiveDate,
) -> Option<&'a VatCode> {
    let default = vat_codes.iter().find(|v| v.code == code && v.is_active)?;
    match rate_in_force_instead(default.rate, date) {
        None => Some(default),
        // Only a code for the same field of the VAT return can replace it: an import code must not
        // become one for EU services.
        Some(rate) => vat_code_for_rate(
            vat_codes
                .iter()
                .filter(|v| VatReturnGroup::of(v) == VatReturnGroup::of(default)),
            default.direction,
            rate,
            date,
        )
        .ok()
        .flatten(),
    }
}

/// The VAT of a line from its net amount. Negative on a credit note or refund, which reduces VAT.
pub fn vat_of_line(vat_code: &VatCode, side: Side, net: Decimal) -> Decimal {
    let vat = compute_vat_from_net(net, vat_code.rate);
    if vat.is_zero() {
        vat.abs()
    } else {
        vat_code.direction.signed_amount(side, vat)
    }
}

/// A line whose VAT has been moved to VAT accounts, from [`VatChecker::post_vat`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VatPosting {
    /// The amount of the line without VAT.
    pub net: Decimal,
    /// The VAT for the report, signed as in [`vat_of_line`].
    pub vat_amount: Decimal,
    /// The VAT account lines. Empty if the VAT rounds to zero.
    pub vat_lines: Vec<VoucherLineDraft>,
}

/// The error for a 0 % sale without a VAT code. It lists the codes that the user can choose from.
pub fn zero_rate_without_code<'a>(vat_codes: impl IntoIterator<Item = &'a VatCode>) -> DomainError {
    let mut codes: Vec<String> = vat_codes
        .into_iter()
        .filter(|v| v.is_active && v.direction.is_for_sales() && v.rate.is_zero())
        .map(|v| format!("{} ({})", v.code, v.description))
        .collect();
    codes.sort();
    DomainError::ZeroRateWithoutVatCode {
        codes: codes.join(", "),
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
    rate_in_force_instead(rate, date).is_none()
}

/// If `rate` has changed and was not in force on `date`, the rate that was.
fn rate_in_force_instead(rate: Decimal, date: NaiveDate) -> Option<Decimal> {
    // The old rate, the new rate and the first month of the new one.
    let changes = [
        (Decimal::new(24, 0), Decimal::new(255, 1), (2024, 9)),
        (Decimal::new(14, 0), Decimal::new(135, 1), (2026, 1)),
    ];
    let month = (date.year(), date.month());
    changes.into_iter().find_map(|(old, new, since)| {
        if rate == old && month >= since {
            Some(new)
        } else if rate == new && month < since {
            Some(old)
        } else {
            None
        }
    })
}

/// The date that decides the VAT rates of an invoice: the delivery date if it has one. `None` for a
/// credit note, which always uses the rates of its invoice.
fn invoice_rate_date(invoice: &Invoice) -> Option<NaiveDate> {
    match invoice.kind {
        InvoiceKind::Invoice => Some(invoice.delivery_date.unwrap_or(invoice.issue_date)),
        InvoiceKind::CreditNote => None,
    }
}

/// What to tell the user about the VAT of an invoice before it is finalized.
pub fn invoice_vat_warnings(invoice: &Invoice) -> Vec<VatWarning> {
    let Some(date) = invoice_rate_date(invoice) else {
        return Vec::new();
    };
    let mut warnings: Vec<VatWarning> = Vec::new();
    for line in &invoice.lines {
        let Some(in_force) = rate_in_force_instead(line.vat_rate, date) else {
            continue;
        };
        let warning = VatWarning::RateNotInForce {
            rate: line.vat_rate.normalize(),
            date,
            in_force,
        };
        // Once for each rate, however many lines have it.
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
    warnings
}

/// `25.5` as `25,5`.
pub(crate) fn format_vat_rate(rate: Decimal) -> String {
    rate.normalize().to_string().replace('.', ",")
}

/// The part of a posting line that matters for VAT.
#[derive(Debug, Clone, Copy)]
pub struct VatLine<'a> {
    pub account_code: &'a str,
    pub side: Side,
    pub amount: Decimal,
    pub vat_code: Option<&'a str>,
    pub vat_amount: Option<Decimal>,
}

impl<'a> From<&'a VoucherLine> for VatLine<'a> {
    fn from(l: &'a VoucherLine) -> Self {
        Self {
            account_code: &l.account_code,
            side: l.side,
            amount: l.amount,
            vat_code: l.vat_code.as_deref(),
            vat_amount: l.vat_amount,
        }
    }
}

impl<'a> From<&'a VoucherLineDraft> for VatLine<'a> {
    fn from(l: &'a VoucherLineDraft) -> Self {
        Self {
            account_code: &l.account_code,
            side: l.side,
            amount: l.amount,
            vat_code: l.vat_code.as_deref(),
            vat_amount: l.vat_amount,
        }
    }
}

/// The VAT that the VAT report counts for a line with the code `vat_code`.
///
/// The sign comes from the posting side, so credit notes reduce VAT. Vouchers committed by kirja
/// <= 0.4.5 may have a positive `vat_amount` on such lines and are immutable, so the stored sign is
/// deliberately not trusted.
pub fn reported_vat(vat_code: &VatCode, line: VatLine<'_>) -> Decimal {
    let vat = line
        .vat_amount
        .unwrap_or_else(|| compute_vat_from_net(line.amount, vat_code.rate));
    vat_code.direction.signed_amount(line.side, vat)
}

/// The VAT of one or more vouchers: what the VAT report counts from the VAT codes, and what is
/// posted to the VAT accounts. Output VAT is what is paid to the state, input VAT is deducted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VatTotals {
    pub reported_output: Decimal,
    /// The VAT of purchase codes. That of reverse charge is in `reverse_charge`.
    pub reported_input: Decimal,
    /// The tax of reverse charge purchases, which is also in `reported_output`. How much of it is
    /// deducted depends on the postings, see [`Self::deducted_reverse_charge`].
    pub reverse_charge: Decimal,
    pub posted_output: Decimal,
    pub posted_input: Decimal,
    /// Net credit on VAT accounts that no VAT code names, so it can be either kind.
    posted_other: Decimal,
    uses_other_account: bool,
    /// Lines whose VAT is rounded on its own.
    vat_lines: u32,
}

impl VatTotals {
    pub fn add(&mut self, other: &Self) {
        for (sum, amount) in [
            (&mut self.reported_output, other.reported_output),
            (&mut self.reported_input, other.reported_input),
            (&mut self.reverse_charge, other.reverse_charge),
            (&mut self.posted_output, other.posted_output),
            (&mut self.posted_input, other.posted_input),
            (&mut self.posted_other, other.posted_other),
        ] {
            *sum = sum.saturating_add(amount);
        }
        self.uses_other_account |= other.uses_other_account;
        self.vat_lines = self.vat_lines.saturating_add(other.vat_lines);
    }

    /// A receipt rounds its VAT once and the lines each on their own: a cent for every line.
    fn tolerance(&self) -> Decimal {
        Decimal::new(self.vat_lines.max(1).into(), 2)
    }

    /// The net credit on all VAT accounts.
    fn posted_net(&self) -> Decimal {
        self.posted_output
            .saturating_sub(self.posted_input)
            .saturating_add(self.posted_other)
    }

    /// How much of the reverse charge tax the VAT report deducts: what is posted as deductible. The
    /// codes only tell the tax, but a purchase for exempt sales, entertainment or private use gives
    /// no deduction, or a part of it.
    ///
    /// All of it is deducted if the tax itself isn't posted. The voucher then tells nothing about
    /// the deduction, for example when it has only VAT codes.
    pub fn deducted_reverse_charge(&self) -> Decimal {
        let full = self.reverse_charge;
        let not_deducted = if self.uses_other_account {
            let if_deducted = self
                .reported_output
                .saturating_sub(self.reported_input)
                .saturating_sub(full);
            self.posted_net().saturating_sub(if_deducted)
        } else {
            let unposted = self.reported_output.saturating_sub(self.posted_output);
            if unposted.abs() > self.tolerance() {
                return full;
            }
            self.reported_input
                .saturating_add(full)
                .saturating_sub(self.posted_input)
        };
        if not_deducted.abs() <= self.tolerance() {
            return full;
        }
        full.saturating_sub(not_deducted)
            .clamp(full.min(Decimal::ZERO), full.max(Decimal::ZERO))
    }

    /// The same totals with `deducted` as the deduction of the reverse charge tax.
    fn with_deduction(mut self, deducted: Decimal) -> Self {
        self.reported_input = self.reported_input.saturating_add(deducted);
        self.reverse_charge = Decimal::ZERO;
        self
    }

    /// Where the codes and the VAT accounts differ. A receipt rounds its VAT once and the lines each
    /// on their own, so a cent for every line is allowed.
    ///
    /// Output and input VAT are compared separately. If some of the VAT is on an account that no code names, only the net amount can be compared.
    pub fn differences(&self) -> Vec<VatDifference> {
        let reported_input = self
            .reported_input
            .saturating_add(self.deducted_reverse_charge());
        let candidates = if self.uses_other_account {
            vec![VatDifference {
                kind: VatKind::Net,
                reported: self.reported_output.saturating_sub(reported_input),
                posted: self.posted_net(),
            }]
        } else {
            vec![
                VatDifference {
                    kind: VatKind::Output,
                    reported: self.reported_output,
                    posted: self.posted_output,
                },
                VatDifference {
                    kind: VatKind::Input,
                    reported: reported_input,
                    posted: self.posted_input,
                },
            ]
        };
        candidates
            .into_iter()
            .filter(|d| d.reported.saturating_sub(d.posted).abs() > self.tolerance())
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VatKind {
    Output,
    Input,
    /// Output VAT less input VAT.
    Net,
}

impl fmt::Display for VatKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Output => "Suoritettava ALV",
            Self::Input => "Vähennettävä ALV",
            Self::Net => "Maksettava ALV",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VatDifference {
    pub kind: VatKind,
    pub reported: Decimal,
    pub posted: Decimal,
}

/// Something in a voucher that would make the VAT report wrong or differ from the ledger. The
/// voucher can still be right, so this never refuses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VatWarning {
    AmountNotOfRate {
        line_no: usize,
        account_code: String,
        vat_code: String,
        rate: Decimal,
        vat_amount: Decimal,
        expected: Decimal,
    },
    NotAsPosted(VatDifference),
    /// The tax of a reverse charge purchase is posted, but its deduction isn't, or only in part.
    ReverseChargeNotDeducted {
        vat: Decimal,
        deducted: Decimal,
    },
    /// VAT of a sale or purchase is posted, but no line has a VAT code, so the report has none of it.
    PostedWithoutCode,
    /// The rate changed, and `in_force` was the right one on `date`.
    RateNotInForce {
        rate: Decimal,
        date: NaiveDate,
        in_force: Decimal,
    },
}

impl fmt::Display for VatWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AmountNotOfRate {
                line_no,
                account_code,
                vat_code,
                rate,
                vat_amount,
                expected,
            } => write!(
                f,
                "Vientirivi {line_no}, tili {account_code}: ALV on {} €, mutta koodin {vat_code} verokannalla {} % se olisi {} €.",
                format_fi_eur(*vat_amount),
                format_vat_rate(*rate),
                format_fi_eur(*expected)
            ),
            Self::NotAsPosted(d) => write!(
                f,
                "{} on ALV-koodien mukaan {} €, mutta ALV-tileille on kirjattu {} €.",
                d.kind,
                format_fi_eur(d.reported),
                format_fi_eur(d.posted)
            ),
            Self::ReverseChargeNotDeducted { vat, deducted } => write!(
                f,
                "Käännetyn verovelvollisuuden vero on {} €, ja siitä vähennetään {} €. Jos osto oikeuttaa vähennykseen kokonaan, kirjaa koko vero myös vähennettäväksi ALV-saamisiin.",
                format_fi_eur(*vat),
                format_fi_eur(*deducted)
            ),
            Self::PostedWithoutCode => f.write_str(
                "ALV-tilille on kirjattu veroa, mutta millään rivillä ei ole ALV-koodia. Tosite jää silloin pois ALV-laskelmasta. Valitse ALV-koodi myynnin tai oston riville.",
            ),
            Self::RateNotInForce {
                rate,
                date,
                in_force,
            } => write!(
                f,
                "ALV-kanta {} % ei ollut voimassa {}. Silloin se oli {} %. Tarkista, milloin tavara tai palvelu on toimitettu.",
                format_vat_rate(*rate),
                date.format("%-d.%-m.%Y"),
                format_vat_rate(*in_force)
            ),
        }
    }
}

/// Compares the VAT codes of vouchers with their VAT amounts and VAT account lines.
#[derive(Debug, Clone)]
pub struct VatChecker {
    vat_codes: HashMap<String, VatCode>,
    output_accounts: HashSet<String>,
    input_accounts: HashSet<String>,
    /// Other VAT accounts, such as those of an imported chart, or one account for all VAT.
    other_accounts: HashSet<String>,
    result_accounts: HashSet<String>,
    revenue_accounts: HashSet<String>,
    /// Accounts whose default VAT code has VAT, or has none.
    taxed_accounts: HashSet<String>,
    untaxed_accounts: HashSet<String>,
    /// Fixed assets and stock, which are bought and sold with VAT.
    goods_accounts: HashSet<String>,
}

impl VatChecker {
    pub fn new(
        accounts: impl IntoIterator<Item = Account>,
        vat_codes: impl IntoIterator<Item = VatCode>,
    ) -> Self {
        let vat_codes: HashMap<_, _> = vat_codes.into_iter().map(|v| (v.code.clone(), v)).collect();
        let (mut output_accounts, mut input_accounts) = (HashSet::new(), HashSet::new());
        for code in vat_codes.values() {
            let Some(account) = &code.vat_account_code else {
                continue;
            };
            match code.direction {
                VatDirection::Purchase => input_accounts.insert(account.clone()),
                _ => output_accounts.insert(account.clone()),
            };
        }
        let mut other_accounts: HashSet<String> = output_accounts
            .intersection(&input_accounts)
            .cloned()
            .collect();
        let (mut result_accounts, mut goods_accounts) = (HashSet::new(), HashSet::new());
        let mut revenue_accounts = HashSet::new();
        let (mut taxed_accounts, mut untaxed_accounts) = (HashSet::new(), HashSet::new());
        for a in accounts {
            let default_code = a.default_vat_code.as_ref();
            if let Some(code) = default_code.and_then(|c| vat_codes.get(c)) {
                match code.direction {
                    VatDirection::Exempt => untaxed_accounts.insert(a.code.clone()),
                    _ => taxed_accounts.insert(a.code.clone()),
                };
            }
            if a.account_type == AccountType::Revenue {
                revenue_accounts.insert(a.code.clone());
            }
            if a.account_type == AccountType::Asset
                && matches!(
                    a.report_group,
                    ReportGroup::FixedAssets | ReportGroup::Inventory
                )
            {
                goods_accounts.insert(a.code.clone());
            }
            if matches!(a.account_type, AccountType::Revenue | AccountType::Expense) {
                result_accounts.insert(a.code);
            } else if !output_accounts.contains(&a.code)
                && !input_accounts.contains(&a.code)
                && is_vat_account_name(&a.name)
            {
                other_accounts.insert(a.code);
            }
        }
        Self {
            vat_codes,
            output_accounts,
            input_accounts,
            other_accounts,
            result_accounts,
            revenue_accounts,
            taxed_accounts,
            untaxed_accounts,
            goods_accounts,
        }
    }

    /// What to tell the user before booking `draft`. `corrected` is the voucher it corrects, and
    /// `invoice` the invoice whose sale it books.
    ///
    /// A voucher without any VAT code or VAT amount gives a warning only if it books a sale or
    /// purchase with VAT, also of machinery or stock, or a refund, as in
    /// [`Self::report_differences`]. VAT settlements, opening balances and vouchers imported from
    /// Tappio give none. A correction is right if it makes the VAT of `corrected` right, so reversing
    /// a wrong voucher gives no warning.
    ///
    /// The date of the voucher decides which rates were in force. The delivery date of `invoice`
    /// decides instead, and a correction can use the rates of `corrected`.
    pub fn warnings(
        &self,
        draft: &VoucherDraft,
        corrected: Option<&Voucher>,
        invoice: Option<&Invoice>,
    ) -> Vec<VatWarning> {
        let mut warnings: Vec<VatWarning> = Vec::new();
        let rate_date = match invoice {
            Some(invoice) => invoice_rate_date(invoice),
            None => Some(draft.entry_date),
        };
        for code_name in draft.lines.iter().filter_map(|l| l.vat_code.as_ref()) {
            let (Some(code), Some(date)) = (self.vat_codes.get(code_name), rate_date) else {
                continue;
            };
            let Some(in_force) = rate_in_force_instead(code.rate, date) else {
                continue;
            };
            let is_from_corrected = corrected.is_some_and(|v| {
                v.lines
                    .iter()
                    .any(|l| l.vat_code.as_ref() == Some(code_name))
            });
            let warning = VatWarning::RateNotInForce {
                rate: code.rate.normalize(),
                date,
                in_force,
            };
            if !is_from_corrected && !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
        for (idx, line) in draft.lines.iter().map(VatLine::from).enumerate() {
            let Some(code) = line.vat_code.and_then(|c| self.vat_codes.get(c)) else {
                continue;
            };
            let Some(vat_amount) = line.vat_amount else {
                continue;
            };
            let expected = compute_vat_from_net(line.amount, code.rate);
            // VAT split from a total can differ by a cent from VAT computed from the net amount.
            // The last credit note of an invoice gets exactly the VAT that is left, so its lines can
            // differ by more. The amounts of an invoice are checked when it is made.
            if invoice.is_some()
                || vat_amount.abs().saturating_sub(expected).abs() <= Decimal::new(1, 2)
            {
                continue;
            }
            let is_reversal = corrected.is_some_and(|v| {
                v.lines.iter().map(VatLine::from).any(|l| {
                    l.side == line.side.opposite()
                        && l.account_code == line.account_code
                        && l.amount == line.amount
                        && l.vat_code == line.vat_code
                        && l.vat_amount.map(|a| a.abs()) == Some(vat_amount.abs())
                })
            });
            if !is_reversal {
                warnings.push(VatWarning::AmountNotOfRate {
                    line_no: idx + 1,
                    account_code: line.account_code.to_string(),
                    vat_code: code.code.clone(),
                    rate: code.rate,
                    vat_amount: code.direction.signed_amount(line.side, vat_amount),
                    expected: code.direction.signed_amount(line.side, expected),
                });
            }
        }

        if draft.lines.iter().any(|l| has_vat_data(l.into())) {
            let totals = self.totals(draft.lines.iter().map(Into::into));
            let is_corrected = corrected.is_some_and(|v| {
                let mut both = self.totals(v.lines.iter().map(Into::into));
                both.add(&totals);
                both.differences().is_empty()
            });
            if !is_corrected {
                let differences = totals.differences();
                let (vat, deducted) = (totals.reverse_charge, totals.deducted_reverse_charge());
                if differences.is_empty() && deducted != vat {
                    warnings.push(VatWarning::ReverseChargeNotDeducted { vat, deducted });
                }
                warnings.extend(differences.into_iter().map(VatWarning::NotAsPosted));
            }
        } else if self.books_vat_without_code(
            draft.corrects_voucher_id.as_deref(),
            draft.reference.as_deref(),
            &draft.description,
            draft.lines.iter().map(Into::into),
            &self.totals(draft.lines.iter().map(Into::into)),
        ) {
            warnings.push(VatWarning::PostedWithoutCode);
        }
        warnings
    }

    /// The VAT account lines that `line` needs. `others` are the other lines of the voucher. If
    /// `includes_vat`, its VAT is taken out of its amount. The VAT amount of the line is used if it
    /// has one, otherwise it comes from the rate.
    ///
    /// In reverse charge the seller has charged no VAT, so the amount is always the net amount, and
    /// the tax and its deduction are both posted. If the purchase gives no right to deduct, the user
    /// moves the deduction, or a part of it, to the account of the cost.
    pub fn post_vat(
        &self,
        line: VatLine<'_>,
        others: &[VatLine<'_>],
        includes_vat: bool,
    ) -> Result<VatPosting, DomainError> {
        let code_name = line.vat_code.unwrap_or_default();
        let code = self
            .vat_codes
            .get(code_name)
            .ok_or_else(|| DomainError::UnknownVatCode(code_name.into()))?;
        if !code.is_active {
            return Err(DomainError::InactiveVatCode(code.code.clone()));
        }
        if code.direction == VatDirection::Exempt || code.rate.is_zero() {
            return Err(DomainError::NoVatToPost(code.code.clone()));
        }
        let account = code
            .vat_account_code
            .as_deref()
            .ok_or_else(|| DomainError::VatCodeWithoutAccount(code.code.clone()))?;
        let totals = self.totals(others.iter().copied().chain([line]));
        let has_vat_posting = others.iter().any(|l| {
            [
                &self.output_accounts,
                &self.input_accounts,
                &self.other_accounts,
            ]
            .iter()
            .any(|accounts| accounts.contains(l.account_code))
        });
        if has_vat_posting && totals.differences().is_empty() {
            return Err(DomainError::VatAlreadyPosted);
        }

        let is_reverse_charge = code.direction == VatDirection::ReverseCharge;
        let takes_vat_out = includes_vat && !is_reverse_charge;
        let vat = match line.vat_amount {
            Some(vat) => vat.abs(),
            None if takes_vat_out => split_gross_to_net_and_vat(line.amount, code.rate).1,
            None => compute_vat_from_net(line.amount, code.rate),
        };
        let net = if takes_vat_out {
            line.amount.saturating_sub(vat)
        } else {
            line.amount
        };
        if vat >= line.amount {
            return Err(DomainError::VatNotBelowAmount {
                vat_amount: vat,
                amount: line.amount,
            });
        }
        let posting = |account: &str, side| VoucherLineDraft {
            account_code: account.into(),
            side,
            amount: vat,
            description: None,
            vat_code: None,
            vat_rate: None,
            vat_amount: None,
        };
        let vat_lines = if vat.is_zero() {
            Vec::new()
        } else if is_reverse_charge {
            let deduction = self
                .deduction_account(code.rate)
                .ok_or(DomainError::NoDeductionAccount)?;
            vec![
                posting(deduction, line.side),
                posting(account, line.side.opposite()),
            ]
        } else {
            vec![posting(account, line.side)]
        };
        Ok(VatPosting {
            net,
            vat_amount: if vat.is_zero() {
                vat
            } else {
                code.direction.signed_amount(line.side, vat)
            },
            vat_lines,
        })
    }

    /// Where VAT is deducted: the account of the purchase code with the same rate, or of another.
    fn deduction_account(&self, rate: Decimal) -> Option<&str> {
        self.vat_codes
            .values()
            .filter(|v| v.direction == VatDirection::Purchase && v.is_active)
            .filter_map(|v| Some((v.rate != rate, &v.code, v.vat_account_code.as_deref()?)))
            .min()
            .map(|(_, _, account)| account)
    }

    pub fn totals<'a>(&self, lines: impl IntoIterator<Item = VatLine<'a>>) -> VatTotals {
        let mut totals = VatTotals::default();
        for line in lines {
            if let Some(code) = line.vat_code.and_then(|c| self.vat_codes.get(c)) {
                let vat = reported_vat(code, line);
                let sums = match code.direction {
                    VatDirection::Sales => vec![&mut totals.reported_output],
                    VatDirection::Purchase => vec![&mut totals.reported_input],
                    VatDirection::ReverseCharge => {
                        vec![&mut totals.reported_output, &mut totals.reverse_charge]
                    }
                    VatDirection::Exempt => Vec::new(),
                };
                let has_vat = !sums.is_empty();
                for sum in sums {
                    *sum = sum.saturating_add(vat);
                }
                totals.vat_lines = totals.vat_lines.saturating_add(has_vat.into());
            }
            let credit = match line.side {
                Side::Credit => line.amount,
                Side::Debit => -line.amount,
            };
            if self.other_accounts.contains(line.account_code) {
                totals.posted_other = totals.posted_other.saturating_add(credit);
                totals.uses_other_account = true;
            } else if self.output_accounts.contains(line.account_code) {
                totals.posted_output = totals.posted_output.saturating_add(credit);
            } else if self.input_accounts.contains(line.account_code) {
                totals.posted_input = totals.posted_input.saturating_sub(credit);
            }
        }
        totals
    }

    /// How much each voucher adds to the deducted reverse charge tax, by voucher ID. Vouchers that
    /// change nothing are left out.
    ///
    /// A voucher and its corrections decide the deduction together, and each one counts what it
    /// changed when it was committed. So a correction without VAT codes can add or remove a deduction,
    /// and it does so on its own date: the report of an earlier period, which may be locked, stays.
    /// `vouchers` must have the whole chain of every correction, in the order they were booked. The
    /// time of a voucher doesn't tell the order, because the clock of a computer can be set back.
    pub fn reverse_charge_deductions<'a>(
        &self,
        vouchers: impl IntoIterator<Item = &'a Voucher>,
    ) -> HashMap<&'a str, Decimal> {
        let vouchers: Vec<&Voucher> = vouchers.into_iter().collect();
        let starts = chain_starts(&vouchers);
        let mut chains: HashMap<&str, VatTotals> = HashMap::new();
        let mut deductions = HashMap::new();
        for v in vouchers {
            let chain = chains.entry(starts[v.id.as_str()]).or_default();
            let before = chain.deducted_reverse_charge();
            chain.add(&self.totals(v.lines.iter().map(Into::into)));
            let change = chain.deducted_reverse_charge().saturating_sub(before);
            if !change.is_zero() {
                deductions.insert(v.id.as_str(), change);
            }
        }
        deductions
    }

    /// Where the VAT report and the VAT accounts differ, by month.
    ///
    /// Vouchers without VAT codes count only if they book a sale, a purchase or a refund with VAT.
    /// Settlements and opening balances don't, and neither do vouchers from Tappio, which has no VAT
    /// codes: their VAT was reported before the import. A voucher whose difference has been corrected
    /// is left out together with its corrections. `vouchers` must be in the order they were booked.
    pub fn report_differences<'a>(
        &self,
        vouchers: impl IntoIterator<Item = &'a Voucher>,
    ) -> Vec<VatReportDifference> {
        let vouchers: Vec<&Voucher> = vouchers.into_iter().collect();
        let starts = chain_starts(&vouchers);
        let deductions = self.reverse_charge_deductions(vouchers.iter().copied());
        let totals_of = |v: &Voucher| {
            let deducted = deductions.get(v.id.as_str()).copied().unwrap_or_default();
            self.totals(v.lines.iter().map(Into::into))
                .with_deduction(deducted)
        };
        let mut by_chain: HashMap<&str, VatTotals> = HashMap::new();
        for v in &vouchers {
            if self.counts_in_report(v, &totals_of(v)) {
                by_chain.entry(starts[v.id.as_str()]).or_default();
            }
        }
        let mut wrong = Vec::new();
        for v in &vouchers {
            let totals = totals_of(v);
            let first = starts[v.id.as_str()];
            let Some(chain) = by_chain.get_mut(first) else {
                continue;
            };
            if !totals.differences().is_empty() {
                chain.add(&totals);
                wrong.push((*v, totals, first));
            }
        }

        let mut by_month: BTreeMap<(i32, u32), VatReportDifference> = BTreeMap::new();
        for (v, totals, first) in wrong {
            if by_chain[first].differences().is_empty() {
                continue;
            }
            let (year, month) = (v.entry_date.year(), v.entry_date.month());
            let found = by_month
                .entry((year, month))
                .or_insert_with(|| VatReportDifference {
                    year,
                    month,
                    totals: VatTotals::default(),
                    vouchers: Vec::new(),
                });
            found.totals.add(&totals);
            found.vouchers.push(v.display_number());
        }
        by_month.into_values().collect()
    }

    fn counts_in_report(&self, v: &Voucher, totals: &VatTotals) -> bool {
        v.lines.iter().any(|l| has_vat_data(l.into()))
            || self.books_vat_without_code(
                v.corrects_voucher_id.as_deref(),
                v.reference.as_deref(),
                &v.description,
                v.lines.iter().map(Into::into),
                totals,
            )
    }

    /// Whether a voucher without VAT codes books a sale, a purchase or a refund with VAT. A
    /// correction without VAT codes counts only if the voucher it corrects does.
    fn books_vat_without_code<'a>(
        &self,
        corrects_voucher_id: Option<&str>,
        reference: Option<&str>,
        description: &str,
        lines: impl Iterator<Item = VatLine<'a>>,
        totals: &VatTotals,
    ) -> bool {
        if corrects_voucher_id.is_some() || reference.is_some_and(|r| r.starts_with("TLK-")) {
            return false;
        }
        let adds_input = totals.posted_input > Decimal::ZERO;
        let adds_output = totals.posted_output > Decimal::ZERO;
        let lines: Vec<VatLine<'_>> = lines.collect();
        if !adds_input && !adds_output {
            // On an account that no code names, the side doesn't tell which kind of VAT it is.
            let other = totals.posted_other;
            let other_side = if other > Decimal::ZERO {
                Side::Credit
            } else {
                Side::Debit
            };
            if !other.is_zero() && is_opening_balance(description) {
                return false;
            }
            // A sale, a purchase or a refund has more income or cost than VAT on the same side. A
            // settlement also empties the VAT accounts, but rounds only a cent to an income account.
            // It can have a larger late fee or interest: a cost with the VAT to pay, or income with
            // the VAT to get back. Those accounts have no VAT of their own.
            let has_more_than = |vat: Decimal, side: Side, can_have_vat: &dyn Fn(&str) -> bool| {
                lines.iter().any(|l| {
                    l.side == side
                        && l.amount > vat
                        && self.result_accounts.contains(l.account_code)
                        && can_have_vat(l.account_code)
                })
            };
            let is_revenue = |account: &str| self.revenue_accounts.contains(account);
            let is_taxed = |account: &str| self.taxed_accounts.contains(account);
            // An account without a default VAT code doesn't tell, but VAT by a rate does.
            let has_vat_by_rate = |vat: Decimal, side: Side| {
                let base: Option<Decimal> = lines
                    .iter()
                    .filter(|l| {
                        l.side == side
                            && self.result_accounts.contains(l.account_code)
                            && !self.untaxed_accounts.contains(l.account_code)
                    })
                    .try_fold(Decimal::ZERO, |sum, l| sum.checked_add(l.amount));
                base.is_some_and(|base| {
                    // VAT of a cent is within the rounding of no base at all.
                    base > Decimal::ZERO
                        && self.vat_codes.values().any(|c| {
                            c.rate > Decimal::ZERO
                                && base
                                    .checked_mul(c.rate / Decimal::ONE_HUNDRED)
                                    .and_then(|exact| exact.checked_sub(vat))
                                    .is_some_and(|d| d.abs() <= Decimal::new(1, 2))
                        })
                })
            };
            return (totals.posted_input < Decimal::ZERO
                && (has_more_than(-totals.posted_input, Side::Credit, &|a| {
                    !is_revenue(a) || is_taxed(a)
                }) || has_vat_by_rate(-totals.posted_input, Side::Credit)))
                || (totals.posted_output < Decimal::ZERO
                    && (has_more_than(-totals.posted_output, Side::Debit, &|a| {
                        is_revenue(a) || is_taxed(a)
                    }) || has_vat_by_rate(-totals.posted_output, Side::Debit)))
                || (!other.is_zero()
                    && (has_more_than(other.abs(), other_side, &|a| {
                        !self.untaxed_accounts.contains(a)
                    }) || self.has_only_goods_and_vat(&lines, other_side)));
        }
        if lines
            .iter()
            .any(|l| self.result_accounts.contains(l.account_code))
        {
            return true;
        }
        // Opening balances have fixed assets and VAT too, but also a bank account or receivables on
        // the same side. Only a purchase debits nothing but goods and VAT, and a sale credits them.
        !is_opening_balance(description)
            && [(adds_input, Side::Debit), (adds_output, Side::Credit)]
                .into_iter()
                .any(|(adds_vat, side)| adds_vat && self.has_only_goods_and_vat(&lines, side))
    }

    fn has_only_goods_and_vat(&self, lines: &[VatLine<'_>], side: Side) -> bool {
        let is_goods = |l: &VatLine<'_>| self.goods_accounts.contains(l.account_code);
        let mut on_side = lines.iter().filter(|l| l.side == side);
        on_side.clone().any(is_goods)
            && on_side.all(|l| {
                is_goods(l)
                    || self.input_accounts.contains(l.account_code)
                    || self.output_accounts.contains(l.account_code)
                    || self.other_accounts.contains(l.account_code)
            })
    }
}

/// The vouchers of a month whose VAT codes and VAT account lines differ, and their VAT together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VatReportDifference {
    pub year: i32,
    pub month: u32,
    pub totals: VatTotals,
    pub vouchers: Vec<String>,
}

impl fmt::Display for VatReportDifference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MAX_NAMED: usize = 10;
        write!(
            f,
            "ALV-laskelma ja ALV-tilit eroavat kuussa {}/{}. Tarkista tositteet: {}",
            self.month,
            self.year,
            self.vouchers[..self.vouchers.len().min(MAX_NAMED)].join(", ")
        )?;
        if let Some(more) = self
            .vouchers
            .len()
            .checked_sub(MAX_NAMED)
            .filter(|n| *n > 0)
        {
            write!(f, " ja {more} muuta")?;
        }
        f.write_str(".")?;
        for d in self.totals.differences() {
            write!(
                f,
                " {} näillä tositteilla: laskelmassa {} €, tileillä {} €.",
                d.kind,
                format_fi_eur(d.reported),
                format_fi_eur(d.posted)
            )?;
        }
        Ok(())
    }
}

/// Whether a voucher has opening balances, by its description. kirja's own are `Tilinavaus (…)`, and
/// older Tappio imports `Tilikauden avaus (…)`.
fn is_opening_balance(description: &str) -> bool {
    description
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| {
            ["tilinavau", "avaus", "avaava", "alkusald"]
                .iter()
                .any(|w| word.starts_with(w))
        })
}

/// The voucher that the chain of corrections of each voucher began with, by voucher ID.
fn chain_starts<'a>(vouchers: &[&'a Voucher]) -> HashMap<&'a str, &'a str> {
    let corrects: HashMap<&str, &str> = vouchers
        .iter()
        .filter_map(|v| Some((v.id.as_str(), v.corrects_voucher_id.as_deref()?)))
        .collect();
    let mut starts: HashMap<&str, &str> = HashMap::new();
    for v in vouchers {
        let mut path = vec![v.id.as_str()];
        // A damaged file may have a loop.
        let mut seen = HashSet::from([v.id.as_str()]);
        let start = loop {
            let last = path[path.len() - 1];
            if let Some(start) = starts.get(last) {
                break *start;
            }
            match corrects.get(last) {
                Some(next) if seen.insert(next) => path.push(next),
                _ => break last,
            }
        };
        starts.extend(path.into_iter().map(|id| (id, start)));
    }
    starts
}

/// The line has a VAT code, or VAT that has no code and so is missing from the report.
fn has_vat_data(line: VatLine<'_>) -> bool {
    line.vat_code.is_some() || line.vat_amount.is_some_and(|a| !a.is_zero())
}

/// Whether a balance sheet account is for VAT, by its name. `alv` must begin or end a word, as in
/// `Myyntialv`: it is also inside other words, such as `palvelu`.
pub fn is_vat_account_name(name: &str) -> bool {
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| {
            word.starts_with("alv")
                || word.ends_with("alv")
                || word.contains("arvonlisä")
                || ["myyntialv", "ostoalv"].iter().any(|w| word.starts_with(w))
        })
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
            ("EU-PALV255", "25.5", VatDirection::ReverseCharge),
            ("EU-TAV255", "25.5", VatDirection::ReverseCharge),
            ("ULKO-PALV255", "25.5", VatDirection::ReverseCharge),
            ("EU-PALV0", "0", VatDirection::Exempt),
            ("EU-TAV0", "0", VatDirection::Exempt),
            ("RAK0", "0", VatDirection::Exempt),
            ("ROMU0", "0", VatDirection::Exempt),
            ("EU-PALV135", "13.5", VatDirection::ReverseCharge),
            ("EU-PALV10", "10.0", VatDirection::ReverseCharge),
            ("EU-TAV135", "13.5", VatDirection::ReverseCharge),
            ("EU-TAV10", "10.0", VatDirection::ReverseCharge),
            ("EU-TAVOSTO0", "0", VatDirection::ReverseCharge),
            ("ULKO-PALV135", "13.5", VatDirection::ReverseCharge),
            ("ULKO-PALV10", "10.0", VatDirection::ReverseCharge),
            ("TUONTI255", "25.5", VatDirection::ReverseCharge),
            ("TUONTI135", "13.5", VatDirection::ReverseCharge),
            ("TUONTI10", "10.0", VatDirection::ReverseCharge),
            ("TUONTI0", "0", VatDirection::ReverseCharge),
            ("RAK255", "25.5", VatDirection::ReverseCharge),
            ("ROMU255", "25.5", VatDirection::ReverseCharge),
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
    fn codes_have_their_place_in_the_vat_return() {
        use VatReturnGroup::*;
        let codes = codes();
        for (code, group) in [
            ("ALV14", DomesticSales),
            ("OSTO255", Deductible),
            ("EU-OSTO255", UnspecifiedEuPurchases),
            ("EU-PALV255", EuServicePurchases),
            ("EU-TAV255", EuGoodsPurchases),
            ("ULKO-PALV255", NonEuServicePurchases),
            ("ALV0", ZeroRatedSales),
            ("EU-PALV0", EuServiceSales),
            ("EU-TAV0", EuGoodsSales),
            ("EU-PALV135", EuServicePurchases),
            ("EU-TAV10", EuGoodsPurchases),
            ("EU-TAVOSTO0", EuGoodsPurchases),
            ("ULKO-PALV10", NonEuServicePurchases),
            ("TUONTI135", Imports),
            ("TUONTI0", Imports),
            ("RAK255", ConstructionAndScrapPurchases),
            ("ROMU255", ConstructionAndScrapPurchases),
            ("RAK0", ConstructionAndScrapSales),
            ("ROMU0", ConstructionAndScrapSales),
            ("VEROTON", NotReported),
        ] {
            let vat_code = codes.iter().find(|c| c.code == code).unwrap();
            assert_eq!(VatReturnGroup::of(vat_code), group, "{code}");
        }
        // A code of the user's own with the same name but another meaning.
        let own = VatCode {
            code: "EU-PALV0".into(),
            ..codes[6].clone()
        };
        assert_eq!(VatReturnGroup::of(&own), DomesticSales);
        assert_eq!(VatReason::of_zero_rated_sale(Some(&own), false), None);
    }

    #[test]
    fn the_code_tells_the_reason_for_0_percent_before_the_account() {
        use VatReason::*;
        for (code, by_account, expected) in [
            (Some("EU-PALV0"), false, Some(EuService)),
            (Some("EU-TAV0"), true, Some(EuGoods)),
            (Some("RAK0"), true, Some(Construction)),
            (Some("ROMU0"), false, Some(ScrapMetal)),
            (Some("ALV0"), true, Some(EuService)),
            (Some("ALV0"), false, None),
            (None, true, Some(EuService)),
        ] {
            let codes = codes();
            let code = code.map(|c| codes.iter().find(|v| v.code == c).unwrap());
            let reason = VatReason::of_zero_rated_sale(code, by_account);
            assert_eq!(reason, expected, "{code:?}");
            assert_eq!(reason.and_then(|r| VatReason::parse(r.as_str())), expected);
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

    fn account(code: &str, name: &str, account_type: AccountType) -> Account {
        Account {
            code: code.into(),
            name: name.into(),
            account_type,
            parent_code: None,
            is_heading: false,
            default_vat_code: None,
            report_group: crate::ReportGroup::CashAndBank,
            is_active: true,
        }
    }

    fn checker() -> VatChecker {
        let in_group = |report_group, account: Account| Account {
            report_group,
            ..account
        };
        use AccountType::{Asset, Expense, Liability, Revenue};
        let mut codes = codes();
        for code in &mut codes {
            code.vat_account_code = match code.direction {
                VatDirection::Sales | VatDirection::ReverseCharge => Some("2939".into()),
                VatDirection::Purchase => Some("1763".into()),
                VatDirection::Exempt => None,
            };
        }
        VatChecker::new(
            [
                in_group(
                    ReportGroup::FixedAssets,
                    account("1160", "Koneet ja kalusto", Asset),
                ),
                in_group(
                    ReportGroup::Inventory,
                    account("1510", "Tavarat ja varasto", Asset),
                ),
                account("2001", "Osakepääoma", AccountType::Equity),
                account("1701", "Myyntisaamiset", Asset),
                account("1763", "Arvonlisäverosaaminen", Asset),
                account("1910", "Pankkitili", Asset),
                account("2939", "Arvonlisäverovelka", Liability),
                account("2940", "Tilitettävä arvonlisävero (Verotili)", Liability),
                account("2950", "Palvelumaksuvelat", Liability),
                account("29391", "ALV-velka", Liability),
                account("3000", "Myynti", Revenue),
                account("4100", "EU-ostot (käännetty ALV)", Expense),
                account("7600", "Edustuskulut", Expense),
                Account {
                    default_vat_code: Some("OSTO255".into()),
                    ..account("7650", "Pienhankinnat", Expense)
                },
                Account {
                    default_vat_code: Some("VEROTON".into()),
                    ..account("9050", "Korkotuotot", Revenue)
                },
                Account {
                    default_vat_code: Some("VEROTON".into()),
                    ..account("9500", "Korkokulut", Expense)
                },
            ],
            codes,
        )
    }

    /// Lines as `ACCOUNT:D|C:AMOUNT[:VAT_CODE[:VAT_AMOUNT]]`.
    fn voucher(id: &str, day: &str, lines: &[&str]) -> Voucher {
        Voucher {
            id: id.into(),
            fiscal_year_id: "fy".into(),
            series_code: "MU".into(),
            voucher_number: id.parse().unwrap(),
            entry_date: date(day),
            description: "Testi".into(),
            reference: None,
            corrects_voucher_id: None,
            committed_at: chrono::Utc::now(),
            lines: lines
                .iter()
                .enumerate()
                .map(|(i, raw)| {
                    let mut parts = raw.split(':');
                    VoucherLine {
                        id: String::new(),
                        line_no: i as u32 + 1,
                        account_code: parts.next().unwrap().into(),
                        side: Side::parse(parts.next().unwrap()).unwrap(),
                        amount: dec(parts.next().unwrap()),
                        description: None,
                        vat_code: parts.next().filter(|c| !c.is_empty()).map(Into::into),
                        vat_rate: None,
                        vat_amount: parts.next().map(dec),
                    }
                })
                .collect(),
        }
    }

    fn as_draft(v: &Voucher) -> VoucherDraft {
        // Reversing twice gives the lines as they were.
        let mut reversal = v.clone();
        reversal.lines = v
            .lines
            .iter()
            .map(|l| VoucherLine {
                side: l.side.opposite(),
                vat_amount: l.vat_amount.map(|a| -a),
                ..l.clone()
            })
            .collect();
        VoucherDraft {
            corrects_voucher_id: None,
            ..reversal.build_reversal_draft(v.entry_date, "MU", None)
        }
    }

    fn warnings(lines: &[&str]) -> Vec<String> {
        checker()
            .warnings(&as_draft(&voucher("1", "2026-02-01", lines)), None, None)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn correct_vouchers_give_no_warning() {
        for lines in [
            // A sale and a purchase, with the VAT amount given or computed by the report.
            &["1910:D:125.50", "3000:C:100:ALV255:25.50", "2939:C:25.50"][..],
            &["1910:C:125.50", "7600:D:100:OSTO255", "1763:D:25.50"],
            // Their refunds, also with the unsigned amount of old versions.
            &["1910:C:125.50", "3000:D:100:ALV255:-25.50", "2939:D:25.50"],
            &["1910:D:125.50", "7600:C:100:OSTO255:25.50", "1763:C:25.50"],
            // VAT split from the total is a cent off.
            &["1910:D:0.02", "3000:C:0.02:ALV255:0", "2939:C:0"],
            // The receipt rounds the VAT of three lines once.
            &[
                "7600:D:0.10:OSTO255:0.03",
                "7600:D:0.10:OSTO255:0.03",
                "7600:D:0.10:OSTO255:0.03",
                "1763:D:0.08",
                "1910:C:0.38",
            ],
            // Several rates.
            &[
                "1910:D:239",
                "3000:C:100:ALV255:25.50",
                "3000:C:100:ALV135:13.50",
                "2939:C:39",
            ],
            // Reverse charge needs the tax and the deduction.
            &[
                "4100:D:100:EU-OSTO255:25.50",
                "1910:C:100",
                "2939:C:25.50",
                "1763:D:25.50",
            ],
            &[
                "4110:D:100:EU-PALV255:25.50",
                "4120:D:100:EU-TAV255:25.50",
                "4130:D:100:ULKO-PALV255:25.50",
                "1910:C:300",
                "2939:C:76.50",
                "1763:D:76.50",
            ],
            &[
                "1701:D:200",
                "3000:C:100:EU-PALV0:0",
                "3000:C:100:EU-TAV0:0",
            ],
            // The deductible half has the code, the rest is a cost.
            &[
                "7600:D:50:OSTO255:12.75",
                "7600:D:62.75",
                "1763:D:12.75",
                "1910:C:125.50",
            ],
            &["1910:D:100", "3000:C:100:ALV0:0"],
            // Without codes: settlement, with a rounded cent too, opening balances and payment.
            &["2939:D:100", "1763:C:40.01", "2940:C:60", "3000:D:0.01"],
            &["2939:D:100", "1763:C:40", "2940:C:60"],
            &["2939:D:100", "1763:C:39.99", "2940:C:60", "3000:C:0.01"],
            &["1910:D:100", "1763:D:40", "2939:C:140"],
            &["29391:D:100", "2940:C:99.99", "3000:C:0.01"],
            &["29391:D:100", "2940:C:100.01", "3000:D:0.01"],
            &["2940:D:60", "1910:C:60"],
            &["2939:D:0.01", "1910:C:0.01"],
            // Paid with a larger late fee, and returned with larger interest. On an account without
            // a default VAT code only if the amounts don't fit a VAT rate.
            &["2939:D:5.10", "7600:D:50", "1910:C:55.10"],
            &["2939:D:45", "1763:C:40", "9500:D:50", "1910:C:55"],
            &["2940:D:5", "9500:D:50", "1910:C:55"],
            &["1910:D:55", "1763:C:5", "9050:C:50"],
            &["1910:D:55", "2940:C:5", "9050:C:50"],
            &["1910:D:125.50", "1701:C:125.50"],
            // A VAT account that no code names.
            &["1910:D:125.50", "3000:C:100:ALV255:25.50", "29391:C:25.50"],
            &[],
        ] {
            assert_eq!(warnings(lines), Vec::<String>::new(), "{lines:?}");
        }
    }

    #[test]
    fn vat_posted_without_any_code_is_warned_about() {
        let sale = ["1910:D:125.50", "3000:C:100", "2939:C:25.50"];
        let expected = "ALV-tilille on kirjattu veroa, mutta millään rivillä ei ole ALV-koodia.";
        for lines in [
            &sale[..],
            &["7600:D:100", "1763:D:25.50", "1910:C:125.50"],
            // Their refunds.
            &["1910:C:125.50", "3000:D:100", "2939:D:25.50"],
            &["7600:C:100", "1763:C:25.50", "1910:D:125.50"],
            // A VAT account that no code names: sale, purchase and their refunds, and a machine.
            &["1910:D:125.50", "3000:C:100", "29391:C:25.50"],
            &["7600:D:100", "29391:D:25.50", "1910:C:125.50"],
            &["1910:C:125.50", "3000:D:100", "29391:D:25.50"],
            &["7600:C:100", "29391:C:25.50", "1910:D:125.50"],
            &["1160:D:1000", "29391:D:255", "1910:C:1255"],
            // A purchase with its VAT on the account of sales.
            &["7650:D:100", "2939:D:25.50", "1910:C:125.50"],
            // Also when the cost account has no default VAT code, and on two lines.
            &["7600:D:100", "2939:D:25.50", "1910:C:125.50"],
            &["7600:D:60", "7600:D:40", "2939:D:25.50", "1910:C:125.50"],
        ] {
            let found = warnings(lines);
            assert!(
                found.len() == 1 && found[0].starts_with(expected),
                "{found:?}"
            );
        }
        // Machinery and stock: bought, bought with reverse charge, and sold.
        let machine = ["1160:D:1000", "1763:D:255", "1910:C:1255"];
        for lines in [
            &machine[..],
            &["1510:D:100", "1160:D:900", "1763:D:255", "2001:C:1255"],
            &["1160:D:1000", "1763:D:255", "2939:C:255", "1910:C:1000"],
            &["1910:D:1255", "1160:C:1000", "2939:C:255"],
        ] {
            let found = warnings(lines);
            assert!(
                found.len() == 1 && found[0].starts_with(expected),
                "{lines:?}: {found:?}"
            );
        }
        for lines in [
            &["1160:D:1000:OSTO255:255", "1763:D:255", "1910:C:1255"][..],
            // Opening balances and settlements.
            &[
                "1160:D:5000",
                "1510:D:300",
                "1763:D:40",
                "1910:D:900",
                "2939:C:140",
                "2001:C:6100",
            ],
            &["1160:D:5000", "1701:D:10", "1763:D:40", "2001:C:5050"],
            &["2939:D:255", "1763:C:40", "2940:C:215"],
            &["1160:D:5000", "1910:D:100", "29391:C:140", "2001:C:4960"],
            &["1160:D:5000", "1701:D:10", "29391:D:40", "2001:C:5050"],
            // Depreciation and a purchase without VAT.
            &["7600:D:100", "1160:C:100"],
            &["1160:D:1000", "1910:C:1000"],
        ] {
            assert_eq!(warnings(lines), [""; 0], "{lines:?}");
        }
        let sold = voucher(
            "1",
            "2026-02-01",
            &["1910:D:125.50", "3000:C:100", "29391:C:25.50"],
        );
        assert_eq!(differences(&[sold]).len(), 1);
        let bought = voucher("1", "2026-02-01", &machine);
        assert_eq!(differences(std::slice::from_ref(&bought)).len(), 1);
        for description in [
            "Tilinavaus (loppusaldot kaudelta 2025)",
            "Tilikauden avaus (Demo)",
            "Alkusaldot",
        ] {
            let mut opening = bought.clone();
            opening.description = description.into();
            assert_eq!(checker().warnings(&as_draft(&opening), None, None), []);
            assert_eq!(differences(&[opening]), [""; 0], "{description}");
        }
        let mut draft = as_draft(&bought);
        draft.reference = Some("TLK-3".into());
        assert_eq!(checker().warnings(&draft, None, None), []);
        draft.reference = None;
        draft.corrects_voucher_id = Some("0".into());
        assert_eq!(checker().warnings(&draft, None, None), []);
        // Tappio has no VAT codes, and a correction is judged by the voucher it corrects.
        let mut draft = as_draft(&voucher("1", "2026-02-01", &sale));
        draft.reference = Some("TLK-12".into());
        assert_eq!(checker().warnings(&draft, None, None), []);
        draft.reference = None;
        draft.corrects_voucher_id = Some("0".into());
        assert_eq!(checker().warnings(&draft, None, None), []);
    }

    fn post(lines: &[&str], includes_vat: bool) -> Result<Vec<String>, DomainError> {
        let mut draft = as_draft(&voucher("1", "2026-02-01", lines));
        let posting = checker().post_vat(
            (&draft.lines[0]).into(),
            &draft.lines[1..]
                .iter()
                .map(VatLine::from)
                .collect::<Vec<_>>(),
            includes_vat,
        )?;
        draft.lines[0].amount = posting.net;
        draft.lines[0].vat_amount = Some(posting.vat_amount);
        draft.lines.splice(1..1, posting.vat_lines);
        assert_eq!(checker().warnings(&draft, None, None), [], "{lines:?}");
        Ok(draft
            .lines
            .iter()
            .map(|l| {
                let vat = l.vat_amount.map(|v| format!(" {v:.2}")).unwrap_or_default();
                format!(
                    "{} {} {:.2}{vat}",
                    l.account_code,
                    l.side.as_str(),
                    l.amount
                )
            })
            .collect())
    }

    #[test]
    fn vat_lines_are_made_without_warnings() {
        for (line, includes_vat, expected) in [
            // Sale and purchase, from the total and from the net amount.
            (
                "3000:C:125.50:ALV255",
                true,
                &["3000 credit 100.00 25.50", "2939 credit 25.50"][..],
            ),
            (
                "3000:C:100:ALV255",
                false,
                &["3000 credit 100.00 25.50", "2939 credit 25.50"],
            ),
            (
                "7600:D:99.99:OSTO255",
                true,
                &["7600 debit 79.67 20.32", "1763 debit 20.32"],
            ),
            // Refunds reduce the VAT.
            (
                "3000:D:125.50:ALV255",
                true,
                &["3000 debit 100.00 -25.50", "2939 debit 25.50"],
            ),
            (
                "7600:C:100:OSTO255",
                false,
                &["7600 credit 100.00 -25.50", "1763 credit 25.50"],
            ),
            // The VAT of the receipt.
            (
                "7600:D:125.50:OSTO255:25.49",
                true,
                &["7600 debit 100.01 25.49", "1763 debit 25.49"],
            ),
            // Too small for VAT.
            ("7600:D:0.01:OSTO255", true, &["7600 debit 0.01 0.00"]),
        ] {
            assert_eq!(post(&[line], includes_vat).unwrap(), expected, "{line}");
        }
        // Reverse charge has the tax and the deduction, and no VAT in the amount.
        for includes_vat in [true, false] {
            assert_eq!(
                post(&["4100:D:100:EU-PALV255"], includes_vat).unwrap(),
                [
                    "4100 debit 100.00 25.50",
                    "1763 debit 25.50",
                    "2939 credit 25.50"
                ]
            );
            assert_eq!(
                post(&["4100:C:100:EU-TAV255"], includes_vat).unwrap(),
                [
                    "4100 credit 100.00 -25.50",
                    "1763 credit 25.50",
                    "2939 debit 25.50"
                ]
            );
        }
    }

    /// Every total up to 20 €, at each rate.
    #[test]
    fn vat_taken_out_of_any_total_gives_no_warning() {
        let checker = checker();
        for (code, rate) in [("ALV255", "25.5"), ("ALV135", "13.5"), ("ALV10", "10")] {
            for cents in 1..=2000 {
                let total = crate::from_cents(cents);
                let mut line =
                    VoucherLineDraft::credit("3000", total).with_vat(code, dec(rate), total);
                line.vat_amount = None;
                let posting = checker.post_vat((&line).into(), &[], true).unwrap();
                line.amount = posting.net;
                line.vat_amount = Some(posting.vat_amount);
                let sum: Decimal = posting.vat_lines.iter().map(|l| l.amount).sum();
                assert_eq!(posting.net + sum, total);
                let mut draft = as_draft(&voucher("1", "2026-02-01", &[]));
                draft.lines = vec![VoucherLineDraft::debit("1910", total), line];
                draft.lines.extend(posting.vat_lines);
                assert_eq!(checker.warnings(&draft, None, None), [], "{code} {total}");
            }
        }
    }

    #[test]
    fn vat_lines_are_refused_when_there_is_nothing_to_add() {
        let refused = |lines: &[&str]| post(lines, true).unwrap_err();
        assert_eq!(
            refused(&["3000:C:100:ALV0"]),
            DomainError::NoVatToPost("ALV0".into())
        );
        assert_eq!(
            refused(&["3000:C:100"]),
            DomainError::UnknownVatCode("".into())
        );
        assert_eq!(
            refused(&["7600:D:100:OSTO255:25.50", "1763:D:25.50"]),
            DomainError::VatAlreadyPosted
        );
        assert!(matches!(
            refused(&["7600:D:10:OSTO255:10"]),
            DomainError::VatNotBelowAmount { .. }
        ));
        // Another line can already have its VAT.
        let checker = checker();
        let two = as_draft(&voucher(
            "1",
            "2026-02-01",
            &[
                "7600:D:200:OSTO255",
                "4100:D:100:OSTO255:25.50",
                "1763:D:25.50",
            ],
        ));
        let lines: Vec<VatLine> = two.lines.iter().map(Into::into).collect();
        let posting = checker.post_vat(lines[0], &lines[1..], false).unwrap();
        assert_eq!(posting.vat_lines[0].amount, dec("51.00"));
    }

    #[test]
    fn a_default_code_gets_the_rate_of_the_date() {
        let codes = codes();
        let on = |code, day| vat_code_on_date(&codes, code, date(day)).map(|v| v.code.as_str());
        assert_eq!(on("ALV135", "2026-01-01"), Some("ALV135"));
        assert_eq!(on("ALV135", "2025-12-31"), Some("ALV14"));
        assert_eq!(on("ALV255", "2024-08-31"), Some("ALV24"));
        assert_eq!(on("ALV10", "2025-12-31"), Some("ALV10"));
        assert_eq!(on("ALV0", "2024-01-01"), Some("ALV0"));
        // No reverse charge code has the old rate.
        assert_eq!(on("EU-PALV255", "2024-08-31"), None);
        assert_eq!(on("OMA", "2026-01-01"), None);
        assert_eq!(on("TUONTI135", "2026-01-01"), Some("TUONTI135"));

        // The user's own code for another field doesn't replace it.
        let mut with_own = codes.clone();
        with_own.push(VatCode {
            code: "EU-OSTO14".into(),
            rate: dec("14"),
            ..codes
                .iter()
                .find(|c| c.code == "EU-OSTO255")
                .unwrap()
                .clone()
        });
        let on = |code| vat_code_on_date(&with_own, code, date("2025-12-31"));
        assert_eq!(on("TUONTI135"), None);
        assert_eq!(on("EU-TAV135"), None);
    }

    #[test]
    fn every_reverse_charge_code_gets_its_vat_lines() {
        for code in codes() {
            if code.direction != VatDirection::ReverseCharge {
                continue;
            }
            let lines = post(&[&format!("4100:D:1000:{}", code.code)], false);
            if code.rate.is_zero() {
                assert_eq!(lines, Err(DomainError::NoVatToPost(code.code)));
                continue;
            }
            let vat = code.rate * dec("10");
            assert_eq!(
                lines.unwrap(),
                [
                    format!("4100 debit 1000.00 {vat:.2}"),
                    format!("1763 debit {vat:.2}"),
                    format!("2939 credit {vat:.2}"),
                ]
            );
        }
        // An import: the base of the customs decision is reported, but isn't a cost.
        let import = ["4100:D:1150:TUONTI255", "4100:C:1150"];
        assert_eq!(
            post(&import, false).unwrap(),
            [
                "4100 debit 1150.00 293.25",
                "1763 debit 293.25",
                "2939 credit 293.25",
                "4100 credit 1150.00",
            ]
        );
        assert_eq!(warnings(&import).len(), 2);
        // Without VAT, only the base is reported.
        assert_eq!(warnings(&["4100:D:1150:TUONTI0", "4100:C:1150"]), [""; 0]);
    }

    #[test]
    fn the_vat_of_a_line_has_the_sign_of_its_effect() {
        let codes = codes();
        let vat = |code: &str, side, net| {
            let code = codes.iter().find(|v| v.code == code).unwrap();
            format!("{:.2}", vat_of_line(code, side, dec(net)))
        };
        assert_eq!(vat("ALV255", Side::Credit, "100"), "25.50");
        assert_eq!(vat("ALV255", Side::Debit, "100"), "-25.50");
        assert_eq!(vat("EU-PALV255", Side::Debit, "100"), "25.50");
        assert_eq!(vat("ALV0", Side::Debit, "100"), "0.00");
    }

    #[test]
    fn only_a_word_that_begins_or_ends_with_alv_names_a_vat_account() {
        for name in [
            "ALV-velka",
            "Myynnin alv",
            "Tilitettävä ARVONLISÄVERO (Verotili)",
            "Arvonlisäverosaaminen",
            "Myyntialv",
            "OSTOALV 25,5 %",
            "Myyntialvvelka",
            "Myyntiarvonlisävero",
        ] {
            assert!(is_vat_account_name(name), "{name}");
        }
        for name in [
            "Palvelumaksuvelat",
            "PALVELUT",
            "Myyntipalvelut",
            "Salvat",
            "Lisävero",
            "",
        ] {
            assert!(!is_vat_account_name(name), "{name}");
        }
    }

    #[test]
    fn a_vat_amount_or_posting_that_does_not_match_is_warned_about() {
        assert_eq!(
            warnings(&["1910:D:125.50", "3000:C:100:ALV255:99", "2939:C:25.50"]),
            [
                "Vientirivi 2, tili 3000: ALV on 99,00 €, mutta koodin ALV255 verokannalla 25,5 % se olisi 25,50 €.",
                "Suoritettava ALV on ALV-koodien mukaan 99,00 €, mutta ALV-tileille on kirjattu 25,50 €.",
            ]
        );
        assert_eq!(
            warnings(&["1910:D:1000", "3000:C:1000:ALV255:255"]),
            ["Suoritettava ALV on ALV-koodien mukaan 255,00 €, mutta ALV-tileille on kirjattu 0,00 €."]
        );
        for (lines, count) in [
            // Wrong code: the amounts agree, but not with the rate.
            (&["1910:D:110", "3000:C:100:ALV255:10", "2939:C:10"][..], 1),
            // Posted to the account of the other kind.
            (
                &["1910:D:125.50", "3000:C:100:ALV255:25.50", "1763:C:25.50"],
                2,
            ),
            // The deduction of a reverse charge purchase may be missing.
            (
                &[
                    "4100:D:100:EU-OSTO255:25.50",
                    "1910:C:74.50",
                    "2939:C:25.50",
                ],
                1,
            ),
            // Two cents are more than the rounding of one line.
            (
                &["1910:D:125.52", "3000:C:100:ALV255:25.50", "2939:C:25.52"],
                1,
            ),
            // The code is also on the VAT account line.
            (
                &["1910:D:125.50", "3000:C:100:ALV255", "2939:C:25.50:ALV255"],
                1,
            ),
            // VAT with no code is not in the report.
            (&["1910:D:125.50", "3000:C:100::25.50", "2939:C:25.50"], 1),
            // An account with "alv" inside a word is not a VAT account.
            (
                &["1910:D:125.50", "3000:C:100:ALV255:25.50", "2950:C:25.50"],
                1,
            ),
            (&["1910:D:110", "3000:C:100:ALV0:0", "2939:C:10"], 1),
        ] {
            assert_eq!(
                warnings(lines).len(),
                count,
                "{lines:?}: {:?}",
                warnings(lines)
            );
        }
    }

    #[test]
    fn extreme_amounts_do_not_panic() {
        let max = Decimal::MAX.to_string();
        let line = format!("3000:C:{max}:ALV255:-{max}");
        let vat = format!("2939:C:{max}");
        assert!(!warnings(&[&line, &line, &vat, &vat]).is_empty());
    }

    #[test]
    fn a_correction_is_checked_together_with_its_original() {
        let checker = checker();
        let check = |lines: &[&str], original: &Voucher| {
            checker
                .warnings(
                    &as_draft(&voucher("2", "2026-02-02", lines)),
                    Some(original),
                    None,
                )
                .len()
        };
        let wrong = voucher(
            "1",
            "2026-02-01",
            &["1910:D:125.50", "3000:C:100:ALV255:99", "2939:C:25.50"],
        );
        let reversal = wrong.build_reversal_draft(date("2026-02-02"), "KO", None);
        assert!(checker.warnings(&reversal, Some(&wrong), None).is_empty());

        let no_vat_line = voucher(
            "1",
            "2026-02-01",
            &["1910:D:125.50", "3000:C:125.50:ALV255:32"],
        );
        // Moves the VAT of the total out of the sale.
        let fix = ["3000:D:25.50:ALV255:-6.50", "2939:C:25.50"];
        assert_eq!(check(&fix, &no_vat_line), 0);
        let correct = voucher(
            "1",
            "2026-02-01",
            &["1910:D:125.50", "3000:C:100:ALV255:25.50", "2939:C:25.50"],
        );
        assert_eq!(check(&fix, &correct), 1);
    }

    const NOT_DEDUCTED: [&str; 4] = [
        "4110:D:100:EU-PALV255:25.50",
        "4110:D:25.50",
        "1910:C:100",
        "2939:C:25.50",
    ];

    #[test]
    fn reverse_charge_tax_is_deducted_as_posted() {
        for (lines, deducted) in [
            (&NOT_DEDUCTED[..], "0"),
            // Half of it.
            (
                &[
                    "4110:D:100:EU-PALV255:25.50",
                    "4110:D:12.75",
                    "1763:D:12.75",
                    "1910:C:100",
                    "2939:C:25.50",
                ],
                "12.75",
            ),
            // The refund of a purchase without a deduction.
            (
                &[
                    "4110:C:100:EU-PALV255:-25.50",
                    "4110:C:25.50",
                    "1910:D:100",
                    "2939:D:25.50",
                ],
                "0",
            ),
            // Together with a sale and a deductible purchase.
            (
                &[
                    "4110:D:100:EU-PALV255:25.50",
                    "7600:D:100:OSTO255:25.50",
                    "3000:C:100:ALV255:25.50",
                    "1763:D:25.50",
                    "2939:C:51",
                    "1910:C:74.50",
                ],
                "0",
            ),
            // One account for all VAT.
            (
                &[
                    "4110:D:100:EU-PALV255:25.50",
                    "4110:D:25.50",
                    "1910:C:100",
                    "29391:C:25.50",
                ],
                "0",
            ),
            // All of it: also when the tax isn't posted, so the voucher doesn't tell.
            (
                &[
                    "4110:D:100:EU-PALV255:25.50",
                    "1763:D:25.49",
                    "2939:C:25.49",
                ],
                "25.50",
            ),
            (
                &[
                    "4110:D:100:EU-PALV255:25.50",
                    "29391:D:25.50",
                    "29391:C:25.50",
                ],
                "25.50",
            ),
            (&["4110:D:100:EU-PALV255:25.50", "1910:C:100"], "25.50"),
            (
                &["4110:D:100:EU-PALV255:25.50", "1763:D:25.50", "1910:C:100"],
                "25.50",
            ),
            (
                &["4110:D:100:EU-PALV255:25.50", "1910:C:100", "2939:C:10"],
                "25.50",
            ),
        ] {
            let v = voucher("1", "2026-02-01", lines);
            let totals = checker().totals(v.lines.iter().map(Into::into));
            assert_eq!(totals.deducted_reverse_charge(), dec(deducted), "{lines:?}");
        }
        assert_eq!(
            warnings(&NOT_DEDUCTED),
            ["Käännetyn verovelvollisuuden vero on 25,50 €, ja siitä vähennetään 0,00 €. Jos osto oikeuttaa vähennykseen kokonaan, kirjaa koko vero myös vähennettäväksi ALV-saamisiin."]
        );
        // The VAT help doesn't add the lines again.
        assert_eq!(
            post(&NOT_DEDUCTED, false),
            Err(DomainError::VatAlreadyPosted)
        );
    }

    /// Vouchers in the order they were committed, as `(ID, corrected ID, date, lines)`.
    fn chain(vouchers: &[(&str, &str, &str, &[&str])]) -> Vec<Voucher> {
        let start = chrono::Utc::now();
        (0..)
            .zip(vouchers)
            .map(|(i, (id, corrects, day, lines))| {
                let mut v = voucher(id, day, lines);
                v.corrects_voucher_id = (!corrects.is_empty()).then(|| corrects.to_string());
                v.committed_at = start + chrono::Duration::seconds(i);
                v
            })
            .collect()
    }

    #[test]
    fn a_correction_changes_the_deduction_on_its_own_date() {
        let deducted = [
            "4110:D:100:EU-PALV255:25.50",
            "1910:C:100",
            "1763:D:25.50",
            "2939:C:25.50",
        ];
        let only_code = ["4110:D:100:EU-PALV255:25.50", "1910:C:100"];
        let reversal = [
            "4110:C:100:EU-PALV255:-25.50",
            "4110:C:25.50",
            "1910:D:100",
            "2939:D:25.50",
        ];
        for (first, correction, changes) in [
            // The deduction is added later, or half of it is taken back.
            (
                &NOT_DEDUCTED[..],
                &["1763:D:25.50", "4110:C:25.50"][..],
                ["0", "25.50"],
            ),
            (
                &deducted,
                &["1763:C:12.75", "4110:D:12.75"],
                ["25.50", "-12.75"],
            ),
            // The VAT lines are added later, with and without the deduction.
            (
                &only_code,
                &["1763:D:25.50", "2939:C:25.50"],
                ["25.50", "0"],
            ),
            (
                &only_code,
                &["4110:D:25.50", "2939:C:25.50"],
                ["25.50", "-25.50"],
            ),
            (&NOT_DEDUCTED, &reversal, ["0", "0"]),
            (
                &only_code,
                &["4110:C:100:EU-PALV255:-25.50", "1910:D:100"],
                ["25.50", "-25.50"],
            ),
        ] {
            let vouchers = chain(&[
                ("1", "", "2026-01-31", first),
                ("2", "1", "2026-02-01", correction),
            ]);
            let found = checker().reverse_charge_deductions(&vouchers);
            let of = |id| found.get(id).copied().unwrap_or_default();
            assert_eq!([of("1"), of("2")], changes.map(dec), "{correction:?}");
            assert_eq!(differences(&vouchers), [""; 0], "{correction:?}");
        }
        // Two corrections of the same voucher count in the order they were booked, whatever the clock
        // said then.
        let mut siblings = chain(&[
            ("1", "", "2026-01-31", &NOT_DEDUCTED),
            ("3", "1", "2026-02-28", &["1763:D:25.50", "4110:C:25.50"]),
            ("2", "1", "2026-03-31", &["1763:C:25.50", "4110:D:25.50"]),
        ]);
        for seconds in [[0, 0, 0], [20, 10, 0], [0, 20, 10]] {
            let start = siblings[0].committed_at;
            for (v, s) in siblings.iter_mut().zip(seconds) {
                v.committed_at = start + chrono::Duration::seconds(s);
            }
            let found = checker().reverse_charge_deductions(&siblings);
            assert_eq!(
                ["1", "3", "2"].map(|id| found.get(id).copied().unwrap_or_default()),
                ["0", "25.50", "-25.50"].map(dec),
                "{seconds:?}"
            );
        }
        // A damaged file may have a loop.
        let looped = chain(&[
            ("1", "2", "2026-01-31", &deducted),
            ("2", "1", "2026-02-01", &["1763:C:12.75", "4110:D:12.75"]),
        ]);
        let found = checker().reverse_charge_deductions(&looped);
        assert_eq!(found.values().sum::<Decimal>(), dec("12.75"));
        // A long chain is followed only once.
        let ids: Vec<String> = (1..=20_000).map(|n| n.to_string()).collect();
        let long: Vec<_> = (0..ids.len())
            .map(|i| {
                let corrects = if i == 0 { "" } else { ids[i - 1].as_str() };
                (ids[i].as_str(), corrects, "2026-01-31", &NOT_DEDUCTED[..])
            })
            .collect();
        assert_eq!(checker().reverse_charge_deductions(&chain(&long)).len(), 0);
        // A purchase without a deduction is right as it is.
        let alone = chain(&[("1", "", "2026-01-31", &NOT_DEDUCTED)]);
        assert_eq!(differences(&alone), [""; 0]);
    }

    fn differences(vouchers: &[Voucher]) -> Vec<String> {
        checker()
            .report_differences(vouchers)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn the_report_check_names_the_month_and_the_vouchers() {
        let sale = ["1910:D:125.50", "3000:C:100:ALV255:25.50", "2939:C:25.50"];
        let no_code = ["1910:D:125.50", "3000:C:100", "2939:C:25.50"];
        let no_posting = ["1910:D:1000", "3000:C:1000:ALV255:255"];
        let settlement = ["2939:D:51", "1763:C:0.01", "2940:C:50.98", "3000:C:0.01"];
        let mut tappio = voucher("5", "2026-01-05", &no_code);
        tappio.reference = Some("TLK-5".into());
        let mut settlement_reversal = voucher(
            "7",
            "2026-02-13",
            &["2939:C:51", "1763:D:0.01", "2940:D:50.98", "3000:D:0.01"],
        );
        settlement_reversal.corrects_voucher_id = Some("6".into());
        let mut vouchers = vec![
            voucher("1", "2026-01-01", &["1910:D:100", "2939:C:100"]),
            voucher("2", "2026-01-02", &sale),
            tappio,
            voucher("6", "2026-02-12", &settlement),
            settlement_reversal,
        ];
        assert_eq!(differences(&vouchers), Vec::<String>::new());

        vouchers.push(voucher("8", "2026-01-31", &no_posting));
        vouchers.push(voucher("9", "2026-01-31", &no_code));
        vouchers.push(voucher("10", "2026-02-01", &no_posting));
        assert_eq!(
            differences(&vouchers),
            [
                "ALV-laskelma ja ALV-tilit eroavat kuussa 1/2026. Tarkista tositteet: MU-0008, MU-0009. Suoritettava ALV näillä tositteilla: laskelmassa 255,00 €, tileillä 25,50 €.",
                "ALV-laskelma ja ALV-tilit eroavat kuussa 2/2026. Tarkista tositteet: MU-0010. Suoritettava ALV näillä tositteilla: laskelmassa 255,00 €, tileillä 0,00 €.",
            ]
        );

        let many: Vec<_> = (1..=12)
            .map(|n| voucher(&n.to_string(), "2026-01-31", &no_code))
            .collect();
        assert!(differences(&many)[0].contains("MU-0010 ja 2 muuta."));
    }

    #[test]
    fn corrected_vouchers_are_left_out_of_the_report_check() {
        let correction = |id: &str, corrects: &str, day: &str, lines: &[&str]| {
            let mut v = voucher(id, day, lines);
            v.corrects_voucher_id = Some(corrects.into());
            v
        };
        let no_posting = voucher(
            "1",
            "2026-01-31",
            &["1910:D:1000", "3000:C:1000:ALV255:255"],
        );
        let reversal = correction(
            "2",
            "1",
            "2026-02-01",
            &["1910:C:1000", "3000:D:1000:ALV255:-255"],
        );
        assert!(differences(&[no_posting.clone(), reversal.clone()]).is_empty());
        // The VAT is moved to its account without codes.
        let moved = correction("2", "1", "2026-02-01", &["1910:D:255", "2939:C:255"]);
        assert!(differences(&[no_posting.clone(), moved]).is_empty());
        // Too much was posted, and the rest is taken back.
        let too_much = voucher(
            "1",
            "2026-01-31",
            &["1910:D:150", "3000:C:100:ALV255:25.50", "2939:C:50"],
        );
        let back = correction("2", "1", "2026-02-01", &["2939:D:24.50", "3000:C:24.50"]);
        assert!(differences(&[too_much, back]).is_empty());
        // Reversing the reversal brings the difference back.
        let again = correction(
            "3",
            "2",
            "2026-03-01",
            &["1910:D:1000", "3000:C:1000:ALV255:255"],
        );
        assert_eq!(differences(&[no_posting.clone(), reversal, again]).len(), 3);
        // A loop in a damaged file ends.
        let mut a = no_posting;
        a.corrects_voucher_id = Some("2".into());
        let b = correction("2", "1", "2026-01-31", &["1910:D:1", "3000:C:1"]);
        assert_eq!(differences(&[a, b]).len(), 1);
    }

    fn rate_warnings(day: &str, code: &str, corrected: Option<&Voucher>) -> Vec<String> {
        let rate = checker().vat_codes[code].rate;
        let vat = compute_vat_from_net(dec("100"), rate);
        let sale = format!("3000:C:100:{code}:{vat}");
        let v = voucher("2", day, &["1910:D:100", &sale, &format!("2939:C:{vat}")]);
        checker()
            .warnings(&as_draft(&v), corrected, None)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_rate_that_was_not_in_force_is_warned_about() {
        for (code, day, ok) in [
            ("ALV24", "2024-08-31", true),
            ("ALV24", "2024-09-01", false),
            ("ALV255", "2024-08-31", false),
            ("ALV255", "2024-09-01", true),
            ("ALV14", "2025-12-31", true),
            ("ALV14", "2026-01-01", false),
            ("ALV135", "2025-12-31", false),
            ("ALV135", "2026-01-01", true),
            ("ALV10", "2020-01-01", true),
            ("ALV0", "2030-01-01", true),
        ] {
            assert_eq!(
                rate_warnings(day, code, None).is_empty(),
                ok,
                "{code} {day}"
            );
        }
        assert_eq!(
            rate_warnings("2026-02-01", "ALV14", None),
            ["ALV-kanta 14 % ei ollut voimassa 1.2.2026. Silloin se oli 13,5 %. Tarkista, milloin tavara tai palvelu on toimitettu."]
        );
    }

    #[test]
    fn a_correction_can_use_the_rate_of_its_original() {
        let original = voucher(
            "1",
            "2025-12-01",
            &["1910:D:114", "3000:C:100:ALV14:14", "2939:C:14"],
        );
        let reversal = original.build_reversal_draft(date("2026-02-01"), "KO", None);
        assert!(checker()
            .warnings(&reversal, Some(&original), None)
            .is_empty());
        assert!(rate_warnings("2026-02-01", "ALV14", Some(&original)).is_empty());
        // Another old rate doesn't come from the original.
        assert_eq!(
            rate_warnings("2026-02-01", "ALV24", Some(&original)).len(),
            1
        );
    }
}
