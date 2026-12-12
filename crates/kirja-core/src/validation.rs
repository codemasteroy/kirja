use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::{
    money::normalize_eur, Account, DomainError, FiscalYear, PeriodLock, PeriodStatus, Side,
    VatCode, VoucherDraft, VoucherLineDraft,
};

/// Context required to validate a `VoucherDraft` against all Kirjanpitolaki invariants.
pub struct ValidationContext<'a> {
    pub fiscal_year: &'a FiscalYear,
    pub accounts: &'a HashMap<String, Account>,
    pub vat_codes: &'a HashMap<String, VatCode>,
    pub vat_periods: &'a [PeriodLock],
}

/// A voucher draft that has passed every domain-level accounting invariant:
/// - non-empty description and valid series code
/// - open fiscal year containing `entry_date`
/// - `entry_date` not inside any locked VAT period
/// - >= 2 lines, every line > 0 with canonical EUR scale (2 decimals)
/// - every account exists, is active, and is not a structural heading
/// - every VAT code (if specified) exists
/// - `sum(Debit) == sum(Credit) > 0`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedVoucher {
    draft: VoucherDraft,
    total_amount: Decimal,
}

impl ValidatedVoucher {
    pub fn draft(&self) -> &VoucherDraft {
        &self.draft
    }

    pub fn into_draft(self) -> VoucherDraft {
        self.draft
    }

    pub fn total_amount(&self) -> Decimal {
        self.total_amount
    }
}

impl VoucherDraft {
    /// Validate this draft against all Finnish Accounting Act invariants.
    pub fn validate(self, ctx: &ValidationContext<'_>) -> Result<ValidatedVoucher, DomainError> {
        if self.description.trim().is_empty() {
            return Err(DomainError::EmptyDescription);
        }

        let series = self.series_code.trim();
        if series.is_empty()
            || series.len() > 8
            || !series.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return Err(DomainError::InvalidSeriesCode(self.series_code));
        }

        if ctx.fiscal_year.status != PeriodStatus::Open {
            return Err(DomainError::ClosedFiscalYear {
                fiscal_year_id: ctx.fiscal_year.id.clone(),
            });
        }

        if self.entry_date < ctx.fiscal_year.start_date
            || self.entry_date > ctx.fiscal_year.end_date
        {
            return Err(DomainError::DateOutsideFiscalYear {
                entry_date: self.entry_date,
                start_date: ctx.fiscal_year.start_date,
                end_date: ctx.fiscal_year.end_date,
            });
        }

        for period in ctx.vat_periods {
            if period.status == PeriodStatus::Locked
                && self.entry_date >= period.start_date
                && self.entry_date <= period.end_date
            {
                return Err(DomainError::DateInLockedVatPeriod {
                    entry_date: self.entry_date,
                    period_start: period.start_date,
                    period_end: period.end_date,
                });
            }
        }

        if self.lines.len() < 2 {
            return Err(DomainError::InsufficientLines(self.lines.len()));
        }

        let mut total_debit = Decimal::ZERO;
        let mut total_credit = Decimal::ZERO;
        let mut normalized_lines = Vec::with_capacity(self.lines.len());

        for (idx, line) in self.lines.into_iter().enumerate() {
            let line_no = idx + 1;
            let amount = normalize_eur(line.amount)?;
            if amount <= Decimal::ZERO {
                return Err(DomainError::NonPositiveAmount { line_no, amount });
            }

            let account = ctx
                .accounts
                .get(&line.account_code)
                .ok_or_else(|| DomainError::UnknownAccount(line.account_code.clone()))?;

            if account.is_heading {
                return Err(DomainError::HeadingAccountNotPostable(
                    line.account_code.clone(),
                ));
            }
            if !account.is_active {
                return Err(DomainError::InactiveAccount(line.account_code.clone()));
            }

            if let Some(ref vc) = line.vat_code {
                let vat = ctx
                    .vat_codes
                    .get(vc)
                    .ok_or_else(|| DomainError::UnknownVatCode(vc.clone()))?;
                if !vat.is_active {
                    return Err(DomainError::InactiveVatCode(vc.clone()));
                }
            }

            let vat_amount = match line.vat_amount {
                Some(v) => Some(normalize_eur(v)?),
                None => None,
            };

            match line.side {
                Side::Debit => {
                    total_debit = total_debit
                        .checked_add(amount)
                        .ok_or(DomainError::ArithmeticOverflow)?;
                }
                Side::Credit => {
                    total_credit = total_credit
                        .checked_add(amount)
                        .ok_or(DomainError::ArithmeticOverflow)?;
                }
            }

            normalized_lines.push(VoucherLineDraft {
                account_code: line.account_code,
                side: line.side,
                amount,
                description: line.description,
                vat_code: line.vat_code,
                vat_rate: line.vat_rate,
                vat_amount,
            });
        }

        if total_debit != total_credit || total_debit <= Decimal::ZERO {
            return Err(DomainError::UnbalancedVoucher {
                total_debit,
                total_credit,
                difference: total_debit.saturating_sub(total_credit),
            });
        }

        let normalized = VoucherDraft {
            fiscal_year_id: self.fiscal_year_id,
            series_code: series.to_ascii_uppercase(),
            entry_date: self.entry_date,
            description: self.description.trim().to_string(),
            reference: self
                .reference
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty()),
            corrects_voucher_id: self.corrects_voucher_id,
            lines: normalized_lines,
        };

        Ok(ValidatedVoucher {
            draft: normalized,
            total_amount: total_debit,
        })
    }
}
