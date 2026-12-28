//! Finds the payments of invoices that are in the ledger but were not recorded as their payment,
//! such as partial payments from bank statements.
//!
//! Nothing links such a voucher to its invoice, also not in ledgers of earlier versions. So it is
//! found by its payment reference, and counted only when it clearly pays the invoice.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use kirja_core::{
    canonical_reference_keys, shorten, DomainError, Invoice, InvoiceKind, InvoicePartialPayment,
    InvoiceStatus, Side, VoucherLineDraft, MAX_VOUCHER_DESCRIPTION_CHARS, PARTIAL_PAYMENT_PREFIX,
};
use rusqlite::{Connection, OptionalExtension};
use rust_decimal::Decimal;

use crate::store::{
    has_column, has_invoice_payments, parse_date, parse_dec_col, posting_lines,
    voucher_committed_at,
};
use crate::StorageError;

/// A voucher that may pay a part of an invoice.
pub(crate) struct PartialVoucher {
    pub(crate) voucher_id: String,
    pub(crate) invoice_id: String,
    paid_at: NaiveDate,
    /// Booked from a bank statement as a payment of another amount than what was open.
    is_named: bool,
}

/// The vouchers with the payment reference of an invoice that put money on a bank or cash account,
/// oldest first. `only` limits them to the given invoices.
///
/// Vouchers of the invoices themselves, recorded payments and corrections are left out. A reference
/// that several invoices share counts only if the voucher names the invoice.
pub(crate) fn find_partial_vouchers(
    conn: &Connection,
    only: Option<&[Invoice]>,
) -> Result<Vec<PartialVoucher>, StorageError> {
    let wanted: Option<HashSet<String>> = only.map(|invoices| {
        invoices
            .iter()
            .filter(|i| i.kind == InvoiceKind::Invoice && i.status != InvoiceStatus::Draft)
            .flat_map(|i| canonical_reference_keys(&i.reference_number))
            .collect()
    });
    if wanted.as_ref().is_some_and(HashSet::is_empty) {
        return Ok(Vec::new());
    }
    // Fixed names. Ledgers of earlier versions that are opened read-only don't have all of them.
    let mut recorded = String::from("SELECT voucher_id FROM invoices WHERE voucher_id IS NOT NULL");
    if has_column(conn, "invoices", "payment_voucher_id")? {
        recorded +=
            " UNION SELECT payment_voucher_id FROM invoices WHERE payment_voucher_id IS NOT NULL";
    }
    if has_invoice_payments(conn)? {
        recorded += " UNION SELECT voucher_id FROM invoice_payments WHERE voucher_id IS NOT NULL";
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT v.id, v.reference, v.description, v.entry_date FROM vouchers v
         WHERE v.corrects_voucher_id IS NULL AND COALESCE(v.reference, '') != ''
           AND v.id NOT IN ({recorded})
         ORDER BY v.rowid"
    ))?;
    // Asked only of the few vouchers with a reference that matters.
    let mut puts_in_bank = conn.prepare(
        "SELECT 1 FROM voucher_lines l JOIN accounts a ON a.code = l.account_code
         WHERE l.voucher_id = ?1 AND l.side = 'debit' AND a.report_group = 'cash_and_bank'",
    )?;
    let mut rows = stmt.query([])?;
    let mut found = Vec::new();
    while let Some(r) = rows.next()? {
        let keys = canonical_reference_keys(&r.get::<_, String>(1)?);
        if wanted
            .as_ref()
            .is_some_and(|w| !keys.iter().any(|k| w.contains(k)))
        {
            continue;
        }
        let description: String = r.get(2)?;
        let named = description
            .strip_prefix(PARTIAL_PAYMENT_PREFIX)
            .map(|rest| {
                rest.split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_string()
            });
        let id: String = r.get(0)?;
        if named.is_none() && !puts_in_bank.exists([&id])? {
            continue;
        }
        let paid_at = parse_date(&r.get::<_, String>(3)?)?;
        found.push((id, keys, named, paid_at));
    }
    if found.is_empty() {
        return Ok(Vec::new());
    }

    let mut by_key: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT id, invoice_number, reference_number FROM invoices
         WHERE kind = 'invoice' AND status != 'draft'",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        for key in canonical_reference_keys(&r.get::<_, String>(2)?) {
            by_key.entry(key).or_default().push((r.get(0)?, r.get(1)?));
        }
    }
    Ok(found
        .into_iter()
        .filter_map(|(voucher_id, keys, named, paid_at)| {
            let mut matches: Vec<&(String, i64)> = keys
                .iter()
                .filter_map(|k| by_key.get(k))
                .flatten()
                .collect();
            matches.sort_unstable();
            matches.dedup();
            if let Some(number) = &named {
                matches.retain(|(_, n)| n.to_string() == *number);
            }
            match matches[..] {
                [(invoice_id, _)] => Some(PartialVoucher {
                    voucher_id,
                    invoice_id: invoice_id.clone(),
                    paid_at,
                    is_named: named.is_some(),
                }),
                _ => None,
            }
        })
        .collect())
}

/// Fill in `partial_payments` of `invoices` from `vouchers`. `cancelled` has the vouchers that a full
/// reversal cancels.
pub(crate) fn fill_partial_payments(
    conn: &Connection,
    invoices: &mut [Invoice],
    vouchers: Vec<PartialVoucher>,
    cancelled: &HashSet<String>,
) -> Result<(), StorageError> {
    let mut by_invoice: HashMap<String, Vec<PartialVoucher>> = HashMap::new();
    for v in vouchers {
        by_invoice.entry(v.invoice_id.clone()).or_default().push(v);
    }
    for inv in invoices {
        for v in by_invoice.remove(&inv.id).unwrap_or_default() {
            let (booked, amount, contra_lines) = if inv.is_accrual_booked() {
                let (booked, amount) = paid_receivable(conn, inv, &v.voucher_id, cancelled)?;
                (booked, amount, Vec::new())
            } else if v.is_named {
                paid_of_unbooked_sale(conn, &v.voucher_id, cancelled)?
            } else {
                // The user may have booked the sale by hand too, so the invoice can't tell what is
                // open. They mark it paid themselves.
                continue;
            };
            if booked > Decimal::ZERO || amount > Decimal::ZERO {
                let amount = amount.max(Decimal::ZERO);
                inv.partial_payments.push(InvoicePartialPayment {
                    paid_at: v.paid_at,
                    is_cancelled: cancelled.contains(&v.voucher_id),
                    voucher_id: v.voucher_id,
                    amount,
                    reduced_by: booked
                        .checked_sub(amount)
                        .ok_or(DomainError::ArithmeticOverflow)?
                        .max(Decimal::ZERO),
                    contra_lines,
                });
            }
        }
        if !inv.partial_payments.is_empty() {
            for p in &mut inv.payments {
                if let Some(id) = &p.voucher_id {
                    p.booked_at = Some(voucher_committed_at(conn, id)?);
                    // The first line is what came to the bank.
                    let first = posting_lines(conn, id)?.into_iter().next();
                    p.amount = first
                        .filter(|(_, side, _)| *side == Side::Debit)
                        .map(|(_, _, amount)| amount);
                }
            }
        }
    }
    Ok(())
}

/// What the voucher takes off the receivable of a booked invoice, first alone and then with its later
/// corrections.
fn paid_receivable(
    conn: &Connection,
    inv: &Invoice,
    voucher_id: &str,
    cancelled: &HashSet<String>,
) -> Result<(Decimal, Decimal), StorageError> {
    let receivable = inv.receivable_account_code.as_str();
    let is_bank_account: Option<bool> = conn
        .query_row(
            "SELECT report_group = 'cash_and_bank' FROM accounts WHERE code = ?1",
            [receivable],
            |r| r.get(0),
        )
        .optional()?;
    // The sale is already on the bank account, so no payment can be booked there.
    if is_bank_account == Some(true) {
        return Ok((Decimal::ZERO, Decimal::ZERO));
    }
    let net_credit = |id: &str| -> Result<Decimal, StorageError> {
        let mut net = Decimal::ZERO;
        for (account, side, amount) in posting_lines(conn, id)? {
            if account == receivable {
                net = match side {
                    Side::Credit => net.checked_add(amount),
                    Side::Debit => net.checked_sub(amount),
                }
                .ok_or(DomainError::ArithmeticOverflow)?;
            }
        }
        Ok(net)
    };
    let booked = net_credit(voucher_id)?;
    let mut paid = booked;
    for id in corrections_in_force(conn, voucher_id, cancelled)? {
        paid = paid
            .checked_add(net_credit(&id)?)
            .ok_or(DomainError::ArithmeticOverflow)?;
    }
    Ok((booked, paid))
}

/// The corrections of a voucher that change it, and their corrections. None if it is itself cancelled.
fn corrections_in_force(
    conn: &Connection,
    voucher_id: &str,
    cancelled: &HashSet<String>,
) -> Result<Vec<String>, StorageError> {
    if cancelled.contains(voucher_id) {
        return Ok(Vec::new());
    }
    let mut corrections: HashMap<String, Vec<String>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT corrects_voucher_id, id FROM vouchers
         WHERE corrects_voucher_id IS NOT NULL ORDER BY rowid",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        corrections.entry(r.get(0)?).or_default().push(r.get(1)?);
    }
    let mut waiting = vec![voucher_id.to_string()];
    let mut found = Vec::new();
    while let Some(id) = waiting.pop() {
        // Removed, so that a loop in a damaged file ends.
        let mut next = corrections.remove(&id).unwrap_or_default();
        next.retain(|id| id != voucher_id && !cancelled.contains(id));
        waiting.extend(next.iter().cloned());
        found.extend(next);
    }
    Ok(found)
}

/// What a partial payment put on the bank account, first alone and then with its later corrections,
/// and the other lines of them all.
fn paid_of_unbooked_sale(
    conn: &Connection,
    voucher_id: &str,
    cancelled: &HashSet<String>,
) -> Result<(Decimal, Decimal, Vec<VoucherLineDraft>), StorageError> {
    let mut contra = lines_as_draft(conn, voucher_id)?;
    if contra.first().is_none_or(|l| l.side != Side::Debit) {
        return Ok((Decimal::ZERO, Decimal::ZERO, Vec::new()));
    }
    let bank = contra.remove(0);
    let mut paid = bank.amount;
    let mut is_cash =
        conn.prepare("SELECT 1 FROM accounts WHERE code = ?1 AND report_group = 'cash_and_bank'")?;
    for id in corrections_in_force(conn, voucher_id, cancelled)? {
        for line in lines_as_draft(conn, &id)? {
            // The correction may move the payment to another bank account.
            if line.account_code != bank.account_code && !is_cash.exists([&line.account_code])? {
                contra.push(line);
                continue;
            }
            paid = match line.side {
                Side::Debit => paid.checked_add(line.amount),
                Side::Credit => paid.checked_sub(line.amount),
            }
            .ok_or(DomainError::ArithmeticOverflow)?;
        }
    }
    Ok((bank.amount, paid, contra))
}

fn lines_as_draft(
    conn: &Connection,
    voucher_id: &str,
) -> Result<Vec<VoucherLineDraft>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT account_code, side, amount, description, vat_code, vat_rate, vat_amount
         FROM voucher_lines WHERE voucher_id = ?1 ORDER BY line_no",
    )?;
    let mut rows = stmt.query([voucher_id])?;
    let mut lines = Vec::new();
    while let Some(r) = rows.next()? {
        let side: String = r.get(1)?;
        let decimal = |raw: Option<String>, label: &str| {
            raw.map(|raw| parse_dec_col(&raw, label)).transpose()
        };
        lines.push(VoucherLineDraft {
            account_code: r.get(0)?,
            side: Side::parse(&side)
                .ok_or_else(|| StorageError::CorruptedData(format!("invalid line side: {side}")))?,
            amount: parse_dec_col(&r.get::<_, String>(2)?, "voucher_lines.amount")?,
            // Longer in a voucher of an earlier version.
            description: r
                .get::<_, Option<String>>(3)?
                .map(|d| shorten(&d, MAX_VOUCHER_DESCRIPTION_CHARS)),
            vat_code: r.get(4)?,
            vat_rate: decimal(r.get(5)?, "voucher_lines.vat_rate")?,
            vat_amount: decimal(r.get(6)?, "voucher_lines.vat_amount")?,
        });
    }
    Ok(lines)
}
