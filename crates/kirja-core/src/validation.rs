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
/// - either 0 lines (zero-sum memo/placeholder voucher with total 0.00 EUR) OR >= 2 lines
///   where every line > 0 with canonical EUR scale (2 decimals) and `sum(Debit) == sum(Credit) > 0`
/// - every account exists, is active, and is not a structural heading
/// - every VAT code (if specified) exists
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

        if self.lines.len() == 1 {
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

        if !normalized_lines.is_empty()
            && (total_debit != total_credit || total_debit <= Decimal::ZERO)
        {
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

/// Validate and normalize an `Account` definition before inserting or updating it in the chart
/// of accounts.
pub fn validate_account(account: &Account) -> Result<Account, DomainError> {
    let code = account.code.trim();
    if code.is_empty()
        || code.len() > 16
        || !code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(DomainError::InvalidAccountCode(account.code.clone()));
    }

    let name = account.name.trim();
    if name.is_empty() {
        return Err(DomainError::EmptyAccountName);
    }

    let parent_code = account
        .parent_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if parent_code.as_deref() == Some(code) {
        return Err(DomainError::SelfParentAccount(code.to_string()));
    }

    let default_vat_code = account
        .default_vat_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if account.is_heading && default_vat_code.is_some() {
        return Err(DomainError::HeadingAccountDefaultVat(code.to_string()));
    }

    if !account
        .report_group
        .is_compatible_with(account.account_type)
    {
        return Err(DomainError::IncompatibleReportGroup {
            account_type: account.account_type.as_str().to_string(),
            report_group: account.report_group.as_str().to_string(),
        });
    }

    Ok(Account {
        code: code.to_string(),
        name: name.to_string(),
        account_type: account.account_type,
        parent_code,
        is_heading: account.is_heading,
        default_vat_code,
        report_group: account.report_group,
        is_active: account.is_active,
    })
}
