use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::{
    money::normalize_eur, travel::is_unsafe_char, Account, DomainError, FiscalYear, PeriodLock,
    PeriodStatus, Side, VatCode, VoucherDraft, VoucherLineDraft,
};

/// Limits of new vouchers and drafts, far above what bookkeeping needs. Vouchers that are already in
/// a ledger can be larger, and must still open and be possible to correct.
pub const MAX_VOUCHER_DESCRIPTION_CHARS: usize = 1_000;
pub const MAX_VOUCHER_REFERENCE_CHARS: usize = 200;
pub const MAX_DRAFT_NOTES_CHARS: usize = 20_000;
pub const MAX_VOUCHER_LINES: usize = 10_000;

/// Limits of new invoices, invoice drafts and customers.
pub const MAX_INVOICE_LINES: usize = 1_000;
pub const MAX_INVOICE_LINE_CHARS: usize = 1_000;
pub const MAX_INVOICE_UNIT_CHARS: usize = 100;
pub const MAX_CONTACT_TEXT_CHARS: usize = 1_000;

/// Lower case for finding a text in another. Unlike [`str::to_lowercase`], it doesn't depend on the
/// letters around, which matters for the Greek sigma: a part of a text is also a part of the result.
pub fn search_key(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// `text` on one line: line breaks, tabs, other control characters and the characters that turn the
/// direction of text become spaces.
pub fn one_line(text: &str) -> String {
    text.replace(
        |c| is_unsafe_char(c) || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    )
}

/// `text` cut to `max_chars` characters, with `…` at the end if something was left out.
pub fn shorten(text: &str, max_chars: usize) -> String {
    if text.chars().nth(max_chars).is_none() {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

fn check_length(field: &'static str, text: &str, max_chars: usize) -> Result<(), DomainError> {
    if text.chars().nth(max_chars).is_some() {
        return Err(DomainError::VoucherTextTooLong { field, max_chars });
    }
    Ok(())
}

/// Check the lengths of the texts of a new voucher or draft.
pub fn check_voucher_texts(
    description: &str,
    reference: Option<&str>,
    lines: &[VoucherLineDraft],
) -> Result<(), DomainError> {
    check_length("Selite", description, MAX_VOUCHER_DESCRIPTION_CHARS)?;
    check_length(
        "Viite",
        reference.unwrap_or_default(),
        MAX_VOUCHER_REFERENCE_CHARS,
    )?;
    for text in lines.iter().filter_map(|l| l.description.as_deref()) {
        check_length("Rivin selite", text, MAX_VOUCHER_DESCRIPTION_CHARS)?;
    }
    Ok(())
}

/// Check the lengths of the texts that only a draft has.
pub fn check_draft_texts(source: Option<&str>, notes: Option<&str>) -> Result<(), DomainError> {
    check_length(
        "Lähde",
        source.unwrap_or_default(),
        MAX_VOUCHER_REFERENCE_CHARS,
    )?;
    check_length(
        "Muistiinpano",
        notes.unwrap_or_default(),
        MAX_DRAFT_NOTES_CHARS,
    )
}

/// Check the number of lines of a new voucher or draft. `corrected` is the number of lines of the
/// voucher that it corrects: a larger voucher from an earlier version can still be reversed.
pub fn check_voucher_line_count(lines: usize, corrected: usize) -> Result<(), DomainError> {
    if lines > MAX_VOUCHER_LINES.max(corrected) {
        return Err(DomainError::TooManyLines(lines));
    }
    Ok(())
}

/// Check the lengths of the names, addresses and other short texts of a customer or an invoice.
pub fn check_contact_texts<'a>(
    texts: impl IntoIterator<Item = (&'static str, Option<&'a str>)>,
) -> Result<(), DomainError> {
    texts.into_iter().try_for_each(|(field, text)| {
        check_length(field, text.unwrap_or_default(), MAX_CONTACT_TEXT_CHARS)
    })
}

/// Check the number of invoice lines and the lengths of their texts and of the notes. `credited` is
/// the number of lines of the credited invoice: a larger invoice from an earlier version can still
/// be credited.
pub fn check_invoice_lines<'a>(
    lines: impl ExactSizeIterator<Item = (&'a str, &'a str)>,
    notes: Option<&str>,
    credited: usize,
) -> Result<(), DomainError> {
    let max_lines = MAX_INVOICE_LINES.max(credited);
    if lines.len() > max_lines {
        return Err(DomainError::InvalidInvoice(format!(
            "Laskulla on {} riviä. Rivejä voi olla enintään {max_lines}.",
            lines.len()
        )));
    }
    check_length(
        "Laskun lisätieto",
        notes.unwrap_or_default(),
        MAX_DRAFT_NOTES_CHARS,
    )?;
    for (description, unit) in lines {
        check_length("Laskurivin kuvaus", description, MAX_INVOICE_LINE_CHARS)?;
        check_length("Laskurivin yksikkö", unit, MAX_INVOICE_UNIT_CHARS)?;
    }
    Ok(())
}

/// Refuse a receipt filename with characters that could make it look like another one.
pub fn check_receipt_filename(filename: &str) -> Result<(), DomainError> {
    if one_line(filename) != filename {
        return Err(DomainError::InvalidReceiptFilename(one_line(filename)));
    }
    Ok(())
}

/// Context required to validate a `VoucherDraft` against all Kirjanpitolaki invariants.
pub struct ValidationContext<'a> {
    pub fiscal_year: &'a FiscalYear,
    pub accounts: &'a HashMap<String, Account>,
    pub vat_codes: &'a HashMap<String, VatCode>,
    pub vat_periods: &'a [PeriodLock],
}

/// A voucher draft that has passed every domain-level accounting invariant:
/// - non-empty description and valid series code
/// - texts within the length limits, and at most [`MAX_VOUCHER_LINES`] lines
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
        check_voucher_texts(&self.description, self.reference.as_deref(), &self.lines)?;
        // For a correction the storage compares with the corrected voucher.
        if self.corrects_voucher_id.is_none() {
            check_voucher_line_count(self.lines.len(), 0)?;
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
                name: ctx.fiscal_year.name.clone(),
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

/// Whether `code` can be the number of an account.
pub fn is_valid_account_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 16
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Validate and normalize an `Account` definition before inserting or updating it in the chart
/// of accounts.
pub fn validate_account(account: &Account) -> Result<Account, DomainError> {
    let code = account.code.trim();
    if !is_valid_account_code(code) {
        return Err(DomainError::InvalidAccountCode(account.code.clone()));
    }
    validate_existing_account(account)
}

/// Like [`validate_account`], for an account that is already in the ledger: an imported one can have
/// a code that a new one can't, such as `19.10`.
pub fn validate_existing_account(account: &Account) -> Result<Account, DomainError> {
    let code = account.code.trim();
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
