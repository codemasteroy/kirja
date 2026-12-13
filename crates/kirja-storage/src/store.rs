use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use kirja_core::{
    normalize_eur, validate_account, Account, AccountType, DomainError, FiscalYear,
    IntegrityCheckReport, IntegrityIssue, Organization, PeriodLock, PeriodStatus, Receipt,
    ReceiptMeta, ReceiptMimeType, ReportGroup, Side, StagedReceipt, StagedReceiptMeta,
    StagedVoucher, StagedVoucherInput, StagedVoucherStatus, TemplateKind, ValidationContext,
    VatCode, VatDirection, Voucher, VoucherDraft, VoucherLine, VoucherSeries,
};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::migrations::{
    apply_migrations, configure_connection, configure_read_only_connection, ensure_latest_schema,
    normalize_trigger_sql, KIRJA_APPLICATION_ID, REQUIRED_TRIGGER_DEFS,
};
use crate::StorageError;

/// Parameters for creating a brand-new `.kirja` ledger file.
#[derive(Debug, Clone)]
pub struct InitLedgerParams {
    pub org_name: String,
    pub business_id: Option<String>,
    pub domicile: Option<String>,
    pub template: TemplateKind,
    pub fiscal_year_name: String,
    pub fiscal_year_start: NaiveDate,
    pub fiscal_year_end: NaiveDate,
}

/// Parameters for opening a new fiscal year (*tilikausi*) with optional balance carry-forward (*tilinavaus*).
#[derive(Debug, Clone)]
pub struct OpenNewFiscalYearParams {
    pub name: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    /// Optional previous fiscal year ID whose closing balance sheet & net result will be carried forward.
    pub carry_forward_from_fy_id: Option<String>,
    /// Optional equity account code to receive the previous fiscal year's net profit/loss.
    /// When `None`, automatically selects `2280`, `2250`, `2010`, or the first active equity account.
    pub retained_earnings_account: Option<String>,
}

/// Result of opening a new fiscal year.
#[derive(Debug, Clone)]
pub struct OpenedFiscalYear {
    pub fiscal_year: FiscalYear,
    pub opening_voucher: Option<Voucher>,
}

/// Single-file `.kirja` SQLite repository enforcing Kirjanpitolaki immutability & integrity.
pub struct LedgerStore {
    conn: Connection,
}

impl LedgerStore {
    /// Create a brand-new `.kirja` file on disk with embedded Finnish templates and initial fiscal year.
    pub fn create(path: impl AsRef<Path>, params: InitLedgerParams) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if path.exists() {
            return Err(StorageError::AlreadyExists(path.display().to_string()));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    StorageError::CorruptedData(format!("failed to create directory: {e}"))
                })?;
            }
        }
        let conn = Connection::open(path)?;
        Self::initialize_connection(conn, params)
    }

    /// Create an in-memory `.kirja` ledger (for tests and previews).
    pub fn create_in_memory(params: InitLedgerParams) -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::initialize_connection(conn, params)
    }

    /// Open an existing `.kirja` file on disk.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(StorageError::NotFound(format!(
                "ledger file not found: {}",
                path.display()
            )));
        }
        let conn = Connection::open(path)?;
        configure_connection(&conn)?;
        // Verify schema exists
        let has_org: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='organization')",
            [],
            |r| r.get(0),
        )?;
        if !has_org {
            return Err(StorageError::CorruptedData(
                "file is not a valid .kirja database".into(),
            ));
        }
        ensure_latest_schema(&conn)?;
        Ok(Self { conn })
    }

    /// Open an existing `.kirja` file in strict SQLite read-only mode (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`).
    /// Never creates WAL sidecars or runs schema migrations.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(StorageError::NotFound(format!(
                "ledger file not found: {}",
                path.display()
            )));
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure_read_only_connection(&conn)?;
        let has_org: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='organization')",
            [],
            |r| r.get(0),
        )?;
        if !has_org {
            return Err(StorageError::CorruptedData(
                "file is not a valid .kirja database".into(),
            ));
        }
        Ok(Self { conn })
    }

    /// Direct read-only access to the underlying SQLite connection (used for integrity verification & tests).
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    fn initialize_connection(
        mut conn: Connection,
        init: InitLedgerParams,
    ) -> Result<Self, StorageError> {
        if init.fiscal_year_start > init.fiscal_year_end {
            return Err(DomainError::InvalidDateRange {
                start_date: init.fiscal_year_start,
                end_date: init.fiscal_year_end,
            }
            .into());
        }

        apply_migrations(&conn)?;
        let now = Utc::now().to_rfc3339();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        tx.execute(
            "INSERT INTO organization (id, name, business_id, domicile, template_kind, currency, created_at)
             VALUES (1, ?1, ?2, ?3, ?4, 'EUR', ?5)",
            params![
                init.org_name.trim(),
                init.business_id.as_deref(),
                init.domicile.as_deref(),
                init.template.as_str(),
                now
            ],
        )?;

        for vc in kirja_templates::default_vat_codes() {
            tx.execute(
                "INSERT INTO vat_codes (code, description, rate, direction, vat_account_code, is_active)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    vc.code,
                    vc.description,
                    vc.rate.to_string(),
                    vc.direction.as_str(),
                    vc.vat_account_code,
                    i32::from(vc.is_active),
                ],
            )?;
        }

        for acc in kirja_templates::accounts_for_template(init.template) {
            tx.execute(
                "INSERT INTO accounts (code, name, account_type, parent_code, is_heading, default_vat_code, report_group, is_active)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    acc.code,
                    acc.name,
                    acc.account_type.as_str(),
                    acc.parent_code,
                    i32::from(acc.is_heading),
                    acc.default_vat_code,
                    acc.report_group.as_str(),
                    i32::from(acc.is_active),
                ],
            )?;
        }

        for series in kirja_templates::default_voucher_series() {
            tx.execute(
                "INSERT INTO voucher_series (code, name) VALUES (?1, ?2)",
                params![series.code, series.name],
            )?;
        }

        let fy_id = format!("fy-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO fiscal_years (id, name, start_date, end_date, status, locked_at)
             VALUES (?1, ?2, ?3, ?4, 'open', NULL)",
            params![
                fy_id,
                init.fiscal_year_name.trim(),
                init.fiscal_year_start.format("%Y-%m-%d").to_string(),
                init.fiscal_year_end.format("%Y-%m-%d").to_string(),
            ],
        )?;

        tx.commit()?;
        Ok(Self { conn })
    }

    /// Read organization metadata.
    pub fn organization(&self) -> Result<Organization, StorageError> {
        self.conn
            .query_row(
                "SELECT name, business_id, domicile, template_kind, currency, created_at
                 FROM organization WHERE id = 1",
                [],
                |row| {
                    let template_str: String = row.get(3)?;
                    let created_str: String = row.get(5)?;
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        template_str,
                        row.get::<_, String>(4)?,
                        created_str,
                    ))
                },
            )
            .map_err(StorageError::from)
            .and_then(|(name, business_id, domicile, tpl, currency, created)| {
                let template_kind = TemplateKind::parse(&tpl).ok_or_else(|| {
                    StorageError::CorruptedData(format!("invalid template_kind: {tpl}"))
                })?;
                let created_at = DateTime::parse_from_rfc3339(&created)
                    .map(|dt| dt.with_timezone(&Utc))
                    .map_err(|e| StorageError::CorruptedData(format!("invalid created_at: {e}")))?;
                Ok(Organization {
                    name,
                    business_id,
                    domicile,
                    template_kind,
                    currency,
                    created_at,
                })
            })
    }

    /// Insert or update an account in the chart of accounts (e.g. during `.tlk` import or customization).
    pub fn upsert_account(&self, account: &Account) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO accounts (code, name, account_type, parent_code, is_heading, default_vat_code, report_group, is_active)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(code) DO UPDATE SET
                name = excluded.name,
                account_type = excluded.account_type,
                parent_code = excluded.parent_code,
                is_heading = excluded.is_heading,
                default_vat_code = excluded.default_vat_code,
                report_group = excluded.report_group,
                is_active = excluded.is_active",
            params![
                account.code,
                account.name,
                account.account_type.as_str(),
                account.parent_code,
                i32::from(account.is_heading),
                account.default_vat_code,
                account.report_group.as_str(),
                i32::from(account.is_active),
            ],
        )?;
        Ok(())
    }

    /// Fetch a single account by code, returning `None` if it does not exist.
    pub fn get_account(&self, code: &str) -> Result<Option<Account>, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT code, name, account_type, parent_code, is_heading, default_vat_code, report_group, is_active
                 FROM accounts WHERE code = ?1",
                params![code],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i32>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, i32>(7)?,
                    ))
                },
            )
            .optional()?;

        match row {
            None => Ok(None),
            Some((
                code,
                name,
                ty_s,
                parent_code,
                is_heading,
                default_vat_code,
                rg_s,
                is_active,
            )) => {
                let account_type = AccountType::parse(&ty_s).ok_or_else(|| {
                    StorageError::CorruptedData(format!("invalid account_type: {ty_s}"))
                })?;
                let report_group = ReportGroup::parse(&rg_s).ok_or_else(|| {
                    StorageError::CorruptedData(format!("invalid report_group: {rg_s}"))
                })?;
                Ok(Some(Account {
                    code,
                    name,
                    account_type,
                    parent_code,
                    is_heading: is_heading != 0,
                    default_vat_code,
                    report_group,
                    is_active: is_active != 0,
                }))
            }
        }
    }

    fn validate_account_references(&self, account: &Account) -> Result<(), StorageError> {
        if let Some(ref parent) = account.parent_code {
            let mut cursor = Some(parent.clone());
            let mut depth = 0usize;
            while let Some(curr) = cursor {
                if curr == account.code {
                    return Err(DomainError::SelfParentAccount(account.code.clone()).into());
                }
                depth += 1;
                if depth > 64 {
                    return Err(DomainError::SelfParentAccount(account.code.clone()).into());
                }
                let parent_acc = self
                    .get_account(&curr)?
                    .ok_or_else(|| DomainError::UnknownAccount(curr.clone()))?;
                cursor = parent_acc.parent_code;
            }
        }

        if let Some(ref vc) = account.default_vat_code {
            let vat_exists: Option<i32> = self
                .conn
                .query_row(
                    "SELECT 1 FROM vat_codes WHERE code = ?1",
                    params![vc],
                    |row| row.get(0),
                )
                .optional()?;
            if vat_exists.is_none() {
                return Err(DomainError::UnknownVatCode(vc.clone()).into());
            }
        }

        Ok(())
    }

    /// Create a brand-new account in the chart of accounts.
    /// Rejects duplicate account codes, invalid parent/VAT references, and incompatible report groups.
    pub fn create_account(&self, account: &Account) -> Result<Account, StorageError> {
        let normalized = validate_account(account)?;
        if self.get_account(&normalized.code)?.is_some() {
            return Err(DomainError::DuplicateAccountCode(normalized.code).into());
        }
        self.validate_account_references(&normalized)?;

        self.conn.execute(
            "INSERT INTO accounts (code, name, account_type, parent_code, is_heading, default_vat_code, report_group, is_active)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                normalized.code,
                normalized.name,
                normalized.account_type.as_str(),
                normalized.parent_code,
                i32::from(normalized.is_heading),
                normalized.default_vat_code,
                normalized.report_group.as_str(),
                i32::from(normalized.is_active),
            ],
        )?;
        Ok(normalized)
    }

    /// Update an existing account in the chart of accounts.
    /// SQLite's `trg_accounts_referenced_no_reclassify` prevents changing `account_type`,
    /// `report_group`, or `is_heading` once the account is referenced by any committed voucher.
    pub fn update_account(&self, account: &Account) -> Result<Account, StorageError> {
        let normalized = validate_account(account)?;
        if self.get_account(&normalized.code)?.is_none() {
            return Err(DomainError::UnknownAccount(normalized.code).into());
        }
        self.validate_account_references(&normalized)?;

        self.conn.execute(
            "UPDATE accounts
             SET name = ?2,
                 account_type = ?3,
                 parent_code = ?4,
                 is_heading = ?5,
                 default_vat_code = ?6,
                 report_group = ?7,
                 is_active = ?8
             WHERE code = ?1",
            params![
                normalized.code,
                normalized.name,
                normalized.account_type.as_str(),
                normalized.parent_code,
                i32::from(normalized.is_heading),
                normalized.default_vat_code,
                normalized.report_group.as_str(),
                i32::from(normalized.is_active),
            ],
        )?;
        Ok(normalized)
    }

    /// List all accounts ordered by code.
    pub fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT code, name, account_type, parent_code, is_heading, default_vat_code, report_group, is_active
             FROM accounts ORDER BY code ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, i32>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i32>(7)?,
            ))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (code, name, ty_s, parent_code, is_heading, default_vat_code, rg_s, is_active) =
                row?;
            let account_type = AccountType::parse(&ty_s).ok_or_else(|| {
                StorageError::CorruptedData(format!("invalid account_type: {ty_s}"))
            })?;
            let report_group = ReportGroup::parse(&rg_s).ok_or_else(|| {
                StorageError::CorruptedData(format!("invalid report_group: {rg_s}"))
            })?;
            out.push(Account {
                code,
                name,
                account_type,
                parent_code,
                is_heading: is_heading != 0,
                default_vat_code,
                report_group,
                is_active: is_active != 0,
            });
        }
        Ok(out)
    }

    /// List all configured VAT codes.
    pub fn list_vat_codes(&self) -> Result<Vec<VatCode>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT code, description, rate, direction, vat_account_code, is_active
             FROM vat_codes ORDER BY code ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i32>(5)?,
            ))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (code, description, rate_s, dir_s, vat_account_code, is_active) = row?;
            let rate = Decimal::from_str(&rate_s).map_err(|e| {
                StorageError::CorruptedData(format!("invalid vat rate '{rate_s}': {e}"))
            })?;
            let direction = VatDirection::parse(&dir_s).ok_or_else(|| {
                StorageError::CorruptedData(format!("invalid vat direction: {dir_s}"))
            })?;
            out.push(VatCode {
                code,
                description,
                rate,
                direction,
                vat_account_code,
                is_active: is_active != 0,
            });
        }
        Ok(out)
    }

    /// List all voucher series.
    pub fn list_voucher_series(&self) -> Result<Vec<VoucherSeries>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT code, name FROM voucher_series ORDER BY code ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok(VoucherSeries {
                code: r.get(0)?,
                name: r.get(1)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Ensure a voucher series exists (creating it if missing).
    pub fn ensure_voucher_series(&self, code: &str, name: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO voucher_series (code, name) VALUES (?1, ?2)",
            params![code.trim().to_ascii_uppercase(), name.trim()],
        )?;
        Ok(())
    }

    /// Create an additional fiscal year.
    pub fn create_fiscal_year(
        &self,
        name: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<FiscalYear, StorageError> {
        if start_date > end_date {
            return Err(DomainError::InvalidDateRange {
                start_date,
                end_date,
            }
            .into());
        }
        let id = format!("fy-{}", Uuid::new_v4());
        self.conn.execute(
            "INSERT INTO fiscal_years (id, name, start_date, end_date, status, locked_at)
             VALUES (?1, ?2, ?3, ?4, 'open', NULL)",
            params![
                id,
                name.trim(),
                start_date.format("%Y-%m-%d").to_string(),
                end_date.format("%Y-%m-%d").to_string(),
            ],
        )?;
        Ok(FiscalYear {
            id,
            name: name.trim().to_string(),
            start_date,
            end_date,
            status: PeriodStatus::Open,
            locked_at: None,
        })
    }

    /// List all fiscal years ordered chronologically.
    pub fn list_fiscal_years(&self) -> Result<Vec<FiscalYear>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, start_date, end_date, status, locked_at
             FROM fiscal_years ORDER BY start_date ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (id, name, s, e, status_s, locked_s) = row?;
            out.push(parse_fiscal_year(
                id,
                name,
                &s,
                &e,
                &status_s,
                locked_s.as_deref(),
            )?);
        }
        Ok(out)
    }

    /// Fetch a fiscal year by ID.
    pub fn get_fiscal_year(&self, id: &str) -> Result<FiscalYear, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, name, start_date, end_date, status, locked_at
                 FROM fiscal_years WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((id, name, s, e, status_s, locked_s)) => {
                parse_fiscal_year(id, name, &s, &e, &status_s, locked_s.as_deref())
            }
            None => Err(StorageError::NotFound(format!("fiscal year '{id}'"))),
        }
    }

    /// Irreversibly lock a fiscal year (*Tilikauden lukitus*).
    pub fn lock_fiscal_year(&self, fiscal_year_id: &str) -> Result<FiscalYear, StorageError> {
        let now = Utc::now().to_rfc3339();
        let updated = self.conn.execute(
            "UPDATE fiscal_years SET status = 'locked', locked_at = ?1 WHERE id = ?2",
            params![now, fiscal_year_id],
        )?;
        if updated == 0 {
            return Err(StorageError::NotFound(format!(
                "fiscal year '{fiscal_year_id}'"
            )));
        }
        self.get_fiscal_year(fiscal_year_id)
    }

    /// Open a new fiscal year (*Uuden tilikauden aloitus*) and optionally carry forward closing
    /// balance-sheet balances plus the previous period's net profit/loss as an opening voucher (`TP`).
    pub fn open_new_fiscal_year(
        &mut self,
        params: OpenNewFiscalYearParams,
    ) -> Result<OpenedFiscalYear, StorageError> {
        if params.start_date > params.end_date {
            return Err(DomainError::InvalidDateRange {
                start_date: params.start_date,
                end_date: params.end_date,
            }
            .into());
        }

        // Prepare opening balance lines from the previous fiscal year BEFORE creating the new FY
        // so any validation/missing-account error fails cleanly without leaving an empty FY behind.
        let mut opening_lines: Vec<kirja_core::VoucherLineDraft> = Vec::new();
        let mut source_fy_name: Option<String> = None;

        if let Some(ref prev_fy_id) = params.carry_forward_from_fy_id {
            let prev_fy = self.get_fiscal_year(prev_fy_id)?;
            source_fy_name = Some(prev_fy.name.clone());

            let accounts_vec = self.list_accounts()?;
            let accounts_map: HashMap<String, Account> = accounts_vec
                .iter()
                .map(|a| (a.code.clone(), a.clone()))
                .collect();

            let prev_vouchers = self.list_vouchers(prev_fy_id, None, None)?;

            // Compute exact Decimal (credit - debit) per account
            let mut net_c_minus_d: BTreeMap<String, Decimal> = BTreeMap::new();
            for v in &prev_vouchers {
                for l in &v.lines {
                    let bal = net_c_minus_d
                        .entry(l.account_code.clone())
                        .or_insert(Decimal::ZERO);
                    match l.side {
                        Side::Credit => *bal += l.amount,
                        Side::Debit => *bal -= l.amount,
                    }
                }
            }

            let mut prior_net_profit = Decimal::ZERO;
            for (code, c_minus_d) in &net_c_minus_d {
                let Some(acc) = accounts_map.get(code) else {
                    continue;
                };
                if acc.account_type.is_income_statement() {
                    prior_net_profit += *c_minus_d;
                } else if acc.account_type.is_balance_sheet() && !c_minus_d.is_zero() {
                    if c_minus_d.is_sign_negative() {
                        // Debit balance (Debit > Credit)
                        opening_lines.push(kirja_core::VoucherLineDraft::debit(
                            &acc.code,
                            c_minus_d.abs(),
                        ));
                    } else {
                        // Credit balance (Credit > Debit)
                        opening_lines
                            .push(kirja_core::VoucherLineDraft::credit(&acc.code, *c_minus_d));
                    }
                }
            }

            if !prior_net_profit.is_zero() {
                let re_code = resolve_retained_earnings_account(
                    &accounts_vec,
                    params.retained_earnings_account.as_deref(),
                )?;
                let line = if prior_net_profit.is_sign_positive() {
                    kirja_core::VoucherLineDraft::credit(&re_code, prior_net_profit)
                        .with_description("Edellisen tilikauden voitto")
                } else {
                    kirja_core::VoucherLineDraft::debit(&re_code, prior_net_profit.abs())
                        .with_description("Edellisen tilikauden tappio")
                };
                opening_lines.push(line);
            }
        }

        let new_fy = self.create_fiscal_year(&params.name, params.start_date, params.end_date)?;

        let opening_voucher = if opening_lines.len() >= 2 {
            self.ensure_voucher_series("TP", "Tilinpäätöstosite")?;
            let desc = match source_fy_name {
                Some(ref prev) => format!("Tilinavaus (loppusaldot kaudelta {prev})"),
                None => "Tilinavaus".into(),
            };
            let v = self.commit_voucher(VoucherDraft {
                fiscal_year_id: new_fy.id.clone(),
                series_code: "TP".into(),
                entry_date: new_fy.start_date,
                description: desc,
                reference: None,
                corrects_voucher_id: None,
                lines: opening_lines,
            })?;
            Some(v)
        } else {
            None
        };

        Ok(OpenedFiscalYear {
            fiscal_year: new_fy,
            opening_voucher,
        })
    }

    /// List VAT periods for a fiscal year.
    pub fn list_vat_periods(&self, fiscal_year_id: &str) -> Result<Vec<PeriodLock>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, fiscal_year_id, start_date, end_date, status, locked_at, net_vat_payable
             FROM vat_periods WHERE fiscal_year_id = ?1 ORDER BY start_date ASC",
        )?;
        let rows = stmt.query_map([fiscal_year_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, fy_id, s, e, st, locked_s, net_s) = row?;
            out.push(PeriodLock {
                id,
                fiscal_year_id: fy_id,
                start_date: parse_date(&s)?,
                end_date: parse_date(&e)?,
                status: PeriodStatus::parse(&st).ok_or_else(|| {
                    StorageError::CorruptedData(format!("invalid vat_period status: {st}"))
                })?,
                locked_at: locked_s.as_deref().map(parse_dt).transpose()?,
                net_vat_payable: net_s
                    .as_deref()
                    .map(|v| {
                        Decimal::from_str(v).map_err(|e| {
                            StorageError::CorruptedData(format!("invalid net_vat_payable: {e}"))
                        })
                    })
                    .transpose()?,
            });
        }
        Ok(out)
    }

    /// Irreversibly lock a VAT reporting period (*ALV-kauden lukitus*).
    pub fn lock_vat_period(
        &self,
        fiscal_year_id: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
        net_vat_payable: Option<Decimal>,
    ) -> Result<PeriodLock, StorageError> {
        if start_date > end_date {
            return Err(DomainError::InvalidDateRange {
                start_date,
                end_date,
            }
            .into());
        }
        let fy = self.get_fiscal_year(fiscal_year_id)?;
        if start_date < fy.start_date || end_date > fy.end_date {
            return Err(DomainError::DateOutsideFiscalYear {
                entry_date: start_date,
                start_date: fy.start_date,
                end_date: fy.end_date,
            }
            .into());
        }
        let existing = self.list_vat_periods(fiscal_year_id)?;
        for p in &existing {
            if p.status == PeriodStatus::Locked
                && start_date <= p.end_date
                && end_date >= p.start_date
            {
                return Err(StorageError::OverlappingVatPeriod {
                    start: p.start_date.to_string(),
                    end: p.end_date.to_string(),
                });
            }
        }

        let id = format!("vat-{}", Uuid::new_v4());
        let now = Utc::now();
        let net_str = net_vat_payable.map(|d| format!("{:.2}", d));
        self.conn.execute(
            "INSERT INTO vat_periods (id, fiscal_year_id, start_date, end_date, status, locked_at, net_vat_payable)
             VALUES (?1, ?2, ?3, ?4, 'locked', ?5, ?6)",
            params![
                id,
                fiscal_year_id,
                start_date.format("%Y-%m-%d").to_string(),
                end_date.format("%Y-%m-%d").to_string(),
                now.to_rfc3339(),
                net_str,
            ],
        )?;

        Ok(PeriodLock {
            id,
            fiscal_year_id: fiscal_year_id.to_string(),
            start_date,
            end_date,
            status: PeriodStatus::Locked,
            locked_at: Some(now),
            net_vat_payable,
        })
    }

    /// Validate a voucher draft against all Kirjanpitolaki invariants without modifying the ledger.
    pub fn validate_voucher_draft(&self, draft: &VoucherDraft) -> Result<(), StorageError> {
        let _ = self.validate_voucher_draft_internal(draft)?;
        Ok(())
    }

    fn validate_voucher_draft_internal(
        &self,
        draft: &VoucherDraft,
    ) -> Result<VoucherDraft, StorageError> {
        let fy = self.get_fiscal_year(&draft.fiscal_year_id)?;
        let accounts_map: HashMap<String, Account> = self
            .list_accounts()?
            .into_iter()
            .map(|a| (a.code.clone(), a))
            .collect();
        let vat_map: HashMap<String, VatCode> = self
            .list_vat_codes()?
            .into_iter()
            .map(|v| (v.code.clone(), v))
            .collect();
        let vat_periods = self.list_vat_periods(&draft.fiscal_year_id)?;

        let ctx = ValidationContext {
            fiscal_year: &fy,
            accounts: &accounts_map,
            vat_codes: &vat_map,
            vat_periods: &vat_periods,
        };
        let validated = draft.clone().validate(&ctx)?;
        let v = validated.into_draft();

        let series_exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM voucher_series WHERE code = ?1)",
            [&v.series_code],
            |r| r.get(0),
        )?;
        if !series_exists {
            return Err(StorageError::UnknownSeries(v.series_code));
        }

        if let Some(ref orig_id) = v.corrects_voucher_id {
            let orig_exists: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM vouchers WHERE id = ?1)",
                [orig_id],
                |r| r.get(0),
            )?;
            if !orig_exists {
                return Err(StorageError::NotFound(format!(
                    "corrects_voucher_id '{orig_id}'"
                )));
            }
        }

        Ok(v)
    }

    /// Atomically validate and commit a voucher (*tosite*) with gapless monotonic numbering.
    pub fn commit_voucher(&mut self, draft: VoucherDraft) -> Result<Voucher, StorageError> {
        let (voucher, _) = self.commit_voucher_with_receipts(draft, &[])?;
        Ok(voucher)
    }

    /// Atomically validate and commit a voucher (*tosite*) along with all attached receipts
    /// inside a single `BEGIN IMMEDIATE` SQLite transaction.
    pub fn commit_voucher_with_receipts(
        &mut self,
        draft: VoucherDraft,
        receipts: &[(String, ReceiptMimeType, Vec<u8>)],
    ) -> Result<(Voucher, Vec<ReceiptMeta>), StorageError> {
        let v = self.validate_voucher_draft_internal(&draft)?;
        for (filename, mime, bytes) in receipts {
            mime.validate_content(filename, bytes)?;
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let voucher = commit_validated_voucher_in_tx(&tx, v)?;
        let mut metas = Vec::with_capacity(receipts.len());
        for (filename, mime, bytes) in receipts {
            let meta = store_and_attach_receipt_in_tx(&tx, &voucher.id, filename, *mime, bytes)?;
            metas.push(meta);
        }
        tx.commit()?;
        Ok((voucher, metas))
    }

    /// Create and commit an explicit reversing/correcting voucher (*korjaustosite*) referencing `voucher_id`.
    pub fn reverse_voucher(
        &mut self,
        voucher_id: &str,
        reversal_date: NaiveDate,
        series_code: Option<&str>,
        custom_description: Option<String>,
    ) -> Result<Voucher, StorageError> {
        let original = self.get_voucher(voucher_id)?;
        let series = series_code.unwrap_or("KO");
        let draft = original.build_reversal_draft(reversal_date, series, custom_description);
        self.commit_voucher(draft)
    }

    /// Fetch a single committed voucher with all lines.
    pub fn get_voucher(&self, voucher_id: &str) -> Result<Voucher, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, fiscal_year_id, series_code, voucher_number, entry_date, description, reference, corrects_voucher_id, committed_at
                 FROM vouchers WHERE id = ?1",
                [voucher_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            id,
            fiscal_year_id,
            series_code,
            voucher_number,
            entry_date_s,
            description,
            reference,
            corrects_voucher_id,
            committed_at_s,
        )) = row
        else {
            return Err(StorageError::NotFound(format!("voucher '{voucher_id}'")));
        };

        let lines = self.load_voucher_lines(&id)?;
        Ok(Voucher {
            id,
            fiscal_year_id,
            series_code,
            voucher_number: voucher_number as u64,
            entry_date: parse_date(&entry_date_s)?,
            description,
            reference,
            corrects_voucher_id,
            committed_at: parse_dt(&committed_at_s)?,
            lines,
        })
    }

    /// List committed vouchers for a fiscal year (with optional inclusive date filter),
    /// ordered chronologically by `(entry_date, series_code, voucher_number)`.
    pub fn list_vouchers(
        &self,
        fiscal_year_id: &str,
        start_date: Option<NaiveDate>,
        end_date: Option<NaiveDate>,
    ) -> Result<Vec<Voucher>, StorageError> {
        let start_s = start_date.map(|d| d.format("%Y-%m-%d").to_string());
        let end_s = end_date.map(|d| d.format("%Y-%m-%d").to_string());

        let mut stmt = self.conn.prepare(
            "SELECT id, fiscal_year_id, series_code, voucher_number, entry_date, description, reference, corrects_voucher_id, committed_at
             FROM vouchers
             WHERE fiscal_year_id = ?1
               AND (?2 IS NULL OR entry_date >= ?2)
               AND (?3 IS NULL OR entry_date <= ?3)
             ORDER BY entry_date ASC, series_code ASC, voucher_number ASC",
        )?;

        let rows = stmt.query_map(params![fiscal_year_id, start_s, end_s], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;

        let mut vouchers = Vec::new();
        for row in rows {
            let (
                id,
                fy_id,
                series_code,
                voucher_number,
                entry_date_s,
                description,
                reference,
                corrects_voucher_id,
                committed_at_s,
            ) = row?;
            let lines = self.load_voucher_lines(&id)?;
            vouchers.push(Voucher {
                id,
                fiscal_year_id: fy_id,
                series_code,
                voucher_number: voucher_number as u64,
                entry_date: parse_date(&entry_date_s)?,
                description,
                reference,
                corrects_voucher_id,
                committed_at: parse_dt(&committed_at_s)?,
                lines,
            });
        }
        Ok(vouchers)
    }

    fn load_voucher_lines(&self, voucher_id: &str) -> Result<Vec<VoucherLine>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, line_no, account_code, side, amount, description, vat_code, vat_rate, vat_amount
             FROM voucher_lines
             WHERE voucher_id = ?1
             ORDER BY line_no ASC",
        )?;
        let rows = stmt.query_map([voucher_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;

        let mut lines = Vec::new();
        for row in rows {
            let (
                id,
                line_no,
                account_code,
                side_s,
                amount_s,
                description,
                vat_code,
                vat_rate_s,
                vat_amount_s,
            ) = row?;
            let side = Side::parse(&side_s)
                .ok_or_else(|| StorageError::CorruptedData(format!("invalid side '{side_s}'")))?;
            let amount = Decimal::from_str(&amount_s).map_err(|e| {
                StorageError::CorruptedData(format!("invalid line amount '{amount_s}': {e}"))
            })?;
            let vat_rate = vat_rate_s
                .as_deref()
                .map(|s| {
                    Decimal::from_str(s).map_err(|e| {
                        StorageError::CorruptedData(format!("invalid vat_rate '{s}': {e}"))
                    })
                })
                .transpose()?;
            let vat_amount = vat_amount_s
                .as_deref()
                .map(|s| {
                    Decimal::from_str(s).map_err(|e| {
                        StorageError::CorruptedData(format!("invalid vat_amount '{s}': {e}"))
                    })
                })
                .transpose()?;

            lines.push(VoucherLine {
                id,
                line_no,
                account_code,
                side,
                amount,
                description,
                vat_code,
                vat_rate,
                vat_amount,
            });
        }
        Ok(lines)
    }

    /// Store a receipt file (PDF, JPEG, or PNG) in the embedded SHA-256 vault and attach it to a voucher.
    pub fn store_and_attach_receipt(
        &mut self,
        voucher_id: &str,
        filename: &str,
        mime_type: ReceiptMimeType,
        bytes: &[u8],
    ) -> Result<ReceiptMeta, StorageError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let meta = store_and_attach_receipt_in_tx(&tx, voucher_id, filename, mime_type, bytes)?;
        tx.commit()?;
        Ok(meta)
    }

    /// List receipts attached to a specific voucher.
    pub fn list_voucher_receipts(
        &self,
        voucher_id: &str,
    ) -> Result<Vec<ReceiptMeta>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT r.id, r.filename, r.mime_type, r.sha256_hex, r.byte_size, r.uploaded_at
             FROM receipts r
             INNER JOIN voucher_receipts vr ON vr.receipt_id = r.id
             WHERE vr.voucher_id = ?1
             ORDER BY vr.attached_at ASC",
        )?;
        let rows = stmt.query_map([voucher_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, filename, mime_type, sha256_hex, byte_size, uploaded_s) = row?;
            out.push(ReceiptMeta {
                id,
                filename,
                mime_type,
                sha256_hex,
                byte_size: byte_size as u64,
                uploaded_at: parse_dt(&uploaded_s)?,
            });
        }
        Ok(out)
    }

    /// List all receipts attached to vouchers in a fiscal year, grouped by `voucher_id`.
    pub fn list_fiscal_year_receipts(
        &self,
        fiscal_year_id: &str,
    ) -> Result<std::collections::BTreeMap<String, Vec<ReceiptMeta>>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT vr.voucher_id, r.id, r.filename, r.mime_type, r.sha256_hex, r.byte_size, r.uploaded_at
             FROM receipts r
             INNER JOIN voucher_receipts vr ON vr.receipt_id = r.id
             INNER JOIN vouchers v ON v.id = vr.voucher_id
             WHERE v.fiscal_year_id = ?1
             ORDER BY vr.attached_at ASC",
        )?;
        let rows = stmt.query_map([fiscal_year_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut out: std::collections::BTreeMap<String, Vec<ReceiptMeta>> =
            std::collections::BTreeMap::new();
        for row in rows {
            let (voucher_id, id, filename, mime_type, sha256_hex, byte_size, uploaded_s) = row?;
            out.entry(voucher_id).or_default().push(ReceiptMeta {
                id,
                filename,
                mime_type,
                sha256_hex,
                byte_size: byte_size as u64,
                uploaded_at: parse_dt(&uploaded_s)?,
            });
        }
        Ok(out)
    }

    /// Load a receipt and verify its SHA-256 digest before returning its bytes.
    pub fn get_receipt(&self, receipt_id: &str) -> Result<Receipt, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, filename, mime_type, sha256_hex, byte_size, content, uploaded_at
                 FROM receipts WHERE id = ?1",
                [receipt_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Vec<u8>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;

        let Some((id, filename, mime_type, sha256_hex, byte_size, content, uploaded_s)) = row
        else {
            return Err(StorageError::NotFound(format!("receipt '{receipt_id}'")));
        };

        let computed = compute_sha256_hex(&content);
        if computed != sha256_hex {
            return Err(StorageError::ReceiptHashMismatch {
                receipt_id: id,
                expected: sha256_hex,
                actual: computed,
            });
        }

        Ok(Receipt {
            meta: ReceiptMeta {
                id,
                filename,
                mime_type,
                sha256_hex,
                byte_size: byte_size as u64,
                uploaded_at: parse_dt(&uploaded_s)?,
            },
            content,
        })
    }

    // =========================================================================
    // Mutable Staging Voucher Drafts (*Tositeluonnokset*)
    // =========================================================================

    /// Create a mutable staging voucher draft outside the immutable statutory ledger.
    pub fn create_staged_voucher(
        &mut self,
        input: StagedVoucherInput,
    ) -> Result<StagedVoucher, StorageError> {
        let normalized = normalize_staged_input(self, input)?;
        let id = format!("draft-{}", Uuid::new_v4());
        let now = Utc::now();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        tx.execute(
            "INSERT INTO staged_vouchers
                (id, fiscal_year_id, series_code, entry_date, description, reference,
                 corrects_voucher_id, source, notes, status, committed_voucher_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', NULL, ?10, ?11)",
            params![
                id,
                normalized.fiscal_year_id,
                normalized.series_code,
                normalized.entry_date.format("%Y-%m-%d").to_string(),
                normalized.description,
                normalized.reference,
                normalized.corrects_voucher_id,
                normalized.source,
                normalized.notes,
                now.to_rfc3339(),
                now.to_rfc3339(),
            ],
        )?;

        let lines = insert_staged_lines_in_tx(&tx, &id, normalized.lines)?;
        tx.commit()?;

        Ok(StagedVoucher {
            id,
            fiscal_year_id: normalized.fiscal_year_id,
            series_code: normalized.series_code,
            entry_date: normalized.entry_date,
            description: normalized.description,
            reference: normalized.reference,
            corrects_voucher_id: normalized.corrects_voucher_id,
            source: normalized.source,
            notes: normalized.notes,
            status: StagedVoucherStatus::Pending,
            committed_voucher_id: None,
            created_at: now,
            updated_at: now,
            lines,
        })
    }

    /// Update an existing pending staging voucher draft (metadata and posting lines).
    pub fn update_staged_voucher(
        &mut self,
        id: &str,
        input: StagedVoucherInput,
    ) -> Result<StagedVoucher, StorageError> {
        let existing = self.get_staged_voucher(id)?;
        if existing.status == StagedVoucherStatus::Committed {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }
        let normalized = normalize_staged_input(self, input)?;
        let now = Utc::now();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let current_status: String = tx.query_row(
            "SELECT status FROM staged_vouchers WHERE id = ?1",
            [id],
            |r| r.get(0),
        )?;
        if current_status != "pending" {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }

        tx.execute(
            "UPDATE staged_vouchers
             SET fiscal_year_id = ?1,
                 series_code = ?2,
                 entry_date = ?3,
                 description = ?4,
                 reference = ?5,
                 corrects_voucher_id = ?6,
                 source = ?7,
                 notes = ?8,
                 updated_at = ?9
             WHERE id = ?10",
            params![
                normalized.fiscal_year_id,
                normalized.series_code,
                normalized.entry_date.format("%Y-%m-%d").to_string(),
                normalized.description,
                normalized.reference,
                normalized.corrects_voucher_id,
                normalized.source,
                normalized.notes,
                now.to_rfc3339(),
                id,
            ],
        )?;

        tx.execute(
            "DELETE FROM staged_voucher_lines WHERE staged_voucher_id = ?1",
            [id],
        )?;
        let lines = insert_staged_lines_in_tx(&tx, id, normalized.lines)?;
        tx.commit()?;

        Ok(StagedVoucher {
            id: id.to_string(),
            fiscal_year_id: normalized.fiscal_year_id,
            series_code: normalized.series_code,
            entry_date: normalized.entry_date,
            description: normalized.description,
            reference: normalized.reference,
            corrects_voucher_id: normalized.corrects_voucher_id,
            source: normalized.source,
            notes: normalized.notes,
            status: StagedVoucherStatus::Pending,
            committed_voucher_id: None,
            created_at: existing.created_at,
            updated_at: now,
            lines,
        })
    }

    /// Delete a pending staging voucher draft along with its staged lines and staged receipts.
    pub fn delete_staged_voucher(&mut self, id: &str) -> Result<(), StorageError> {
        let existing = self.get_staged_voucher(id)?;
        if existing.status == StagedVoucherStatus::Committed {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }
        let deleted = self.conn.execute(
            "DELETE FROM staged_vouchers WHERE id = ?1 AND status = 'pending'",
            [id],
        )?;
        if deleted == 0 {
            return Err(StorageError::NotFound(format!("staged voucher '{id}'")));
        }
        Ok(())
    }

    /// Fetch a single staging voucher draft with all posting lines.
    pub fn get_staged_voucher(&self, id: &str) -> Result<StagedVoucher, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, fiscal_year_id, series_code, entry_date, description, reference,
                        corrects_voucher_id, source, notes, status, committed_voucher_id,
                        created_at, updated_at
                 FROM staged_vouchers WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, String>(12)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            id,
            fiscal_year_id,
            series_code,
            entry_date_s,
            description,
            reference,
            corrects_voucher_id,
            source,
            notes,
            status_s,
            committed_voucher_id,
            created_at_s,
            updated_at_s,
        )) = row
        else {
            return Err(StorageError::NotFound(format!("staged voucher '{id}'")));
        };

        let status = StagedVoucherStatus::parse(&status_s).ok_or_else(|| {
            StorageError::CorruptedData(format!("invalid staged voucher status '{status_s}'"))
        })?;
        let lines = self.load_staged_voucher_lines(&id)?;

        Ok(StagedVoucher {
            id,
            fiscal_year_id,
            series_code,
            entry_date: parse_date(&entry_date_s)?,
            description,
            reference,
            corrects_voucher_id,
            source,
            notes,
            status,
            committed_voucher_id,
            created_at: parse_dt(&created_at_s)?,
            updated_at: parse_dt(&updated_at_s)?,
            lines,
        })
    }

    /// List staging voucher drafts, optionally filtered by fiscal year and/or status.
    pub fn list_staged_vouchers(
        &self,
        fiscal_year_id: Option<&str>,
        status: Option<StagedVoucherStatus>,
    ) -> Result<Vec<StagedVoucher>, StorageError> {
        let status_s = status.map(|s| s.as_str().to_string());
        let mut stmt = self.conn.prepare(
            "SELECT id, fiscal_year_id, series_code, entry_date, description, reference,
                    corrects_voucher_id, source, notes, status, committed_voucher_id,
                    created_at, updated_at
             FROM staged_vouchers
             WHERE (?1 IS NULL OR fiscal_year_id = ?1)
               AND (?2 IS NULL OR status = ?2)
             ORDER BY entry_date ASC, created_at ASC",
        )?;

        let rows = stmt.query_map(params![fiscal_year_id, status_s], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
            ))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                fy_id,
                series_code,
                entry_date_s,
                description,
                reference,
                corrects_voucher_id,
                source,
                notes,
                st_s,
                committed_voucher_id,
                created_at_s,
                updated_at_s,
            ) = row?;
            let status = StagedVoucherStatus::parse(&st_s).ok_or_else(|| {
                StorageError::CorruptedData(format!("invalid staged voucher status '{st_s}'"))
            })?;
            let lines = self.load_staged_voucher_lines(&id)?;
            out.push(StagedVoucher {
                id,
                fiscal_year_id: fy_id,
                series_code,
                entry_date: parse_date(&entry_date_s)?,
                description,
                reference,
                corrects_voucher_id,
                source,
                notes,
                status,
                committed_voucher_id,
                created_at: parse_dt(&created_at_s)?,
                updated_at: parse_dt(&updated_at_s)?,
                lines,
            });
        }
        Ok(out)
    }

    fn load_staged_voucher_lines(
        &self,
        staged_voucher_id: &str,
    ) -> Result<Vec<VoucherLine>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, line_no, account_code, side, amount, description, vat_code, vat_rate, vat_amount
             FROM staged_voucher_lines
             WHERE staged_voucher_id = ?1
             ORDER BY line_no ASC",
        )?;
        let rows = stmt.query_map([staged_voucher_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;

        let mut lines = Vec::new();
        for row in rows {
            let (
                id,
                line_no,
                account_code,
                side_s,
                amount_s,
                description,
                vat_code,
                vat_rate_s,
                vat_amount_s,
            ) = row?;
            let side = Side::parse(&side_s)
                .ok_or_else(|| StorageError::CorruptedData(format!("invalid side '{side_s}'")))?;
            let amount = Decimal::from_str(&amount_s).map_err(|e| {
                StorageError::CorruptedData(format!("invalid staged line amount '{amount_s}': {e}"))
            })?;
            let vat_rate = vat_rate_s
                .as_deref()
                .map(|s| {
                    Decimal::from_str(s).map_err(|e| {
                        StorageError::CorruptedData(format!("invalid staged vat_rate '{s}': {e}"))
                    })
                })
                .transpose()?;
            let vat_amount = vat_amount_s
                .as_deref()
                .map(|s| {
                    Decimal::from_str(s).map_err(|e| {
                        StorageError::CorruptedData(format!("invalid staged vat_amount '{s}': {e}"))
                    })
                })
                .transpose()?;

            lines.push(VoucherLine {
                id,
                line_no,
                account_code,
                side,
                amount,
                description,
                vat_code,
                vat_rate,
                vat_amount,
            });
        }
        Ok(lines)
    }

    /// Attach a receipt file (PDF, JPEG, or PNG) to a pending staging voucher draft.
    ///
    /// Staged receipts live outside the immutable `receipts` vault until the draft is committed.
    pub fn attach_staged_receipt(
        &mut self,
        staged_voucher_id: &str,
        filename: &str,
        mime_type: ReceiptMimeType,
        bytes: &[u8],
    ) -> Result<StagedReceiptMeta, StorageError> {
        mime_type.validate_content(filename, bytes)?;

        let id = format!("srcpt-{}", Uuid::new_v4());
        let sha256_hex = compute_sha256_hex(bytes);
        let now = Utc::now();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM staged_vouchers WHERE id = ?1",
                [staged_voucher_id],
                |r| r.get(0),
            )
            .optional()?;
        match status.as_deref() {
            None => {
                return Err(StorageError::NotFound(format!(
                    "staged voucher '{staged_voucher_id}'"
                )));
            }
            Some("pending") => {}
            Some(_) => {
                return Err(StorageError::StagedVoucherAlreadyCommitted(
                    staged_voucher_id.to_string(),
                ));
            }
        }

        tx.execute(
            "INSERT INTO staged_voucher_receipts
                (id, staged_voucher_id, filename, mime_type, sha256_hex, byte_size, content, attached_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                staged_voucher_id,
                filename,
                mime_type.as_str(),
                sha256_hex,
                bytes.len() as i64,
                bytes,
                now.to_rfc3339(),
            ],
        )?;
        tx.commit()?;

        Ok(StagedReceiptMeta {
            id,
            staged_voucher_id: staged_voucher_id.to_string(),
            filename: filename.to_string(),
            mime_type: mime_type.as_str().to_string(),
            sha256_hex,
            byte_size: bytes.len() as u64,
            attached_at: now,
        })
    }

    /// List receipts attached to a specific staging voucher draft.
    pub fn list_staged_voucher_receipts(
        &self,
        staged_voucher_id: &str,
    ) -> Result<Vec<StagedReceiptMeta>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, staged_voucher_id, filename, mime_type, sha256_hex, byte_size, attached_at
             FROM staged_voucher_receipts
             WHERE staged_voucher_id = ?1
             ORDER BY attached_at ASC",
        )?;
        let rows = stmt.query_map([staged_voucher_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, draft_id, filename, mime_type, sha256_hex, byte_size, attached_s) = row?;
            out.push(StagedReceiptMeta {
                id,
                staged_voucher_id: draft_id,
                filename,
                mime_type,
                sha256_hex,
                byte_size: byte_size as u64,
                attached_at: parse_dt(&attached_s)?,
            });
        }
        Ok(out)
    }

    /// List all staged receipts for drafts in a fiscal year, grouped by `staged_voucher_id`.
    pub fn list_fiscal_year_staged_receipts(
        &self,
        fiscal_year_id: &str,
    ) -> Result<BTreeMap<String, Vec<StagedReceiptMeta>>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT r.id, r.staged_voucher_id, r.filename, r.mime_type, r.sha256_hex, r.byte_size, r.attached_at
             FROM staged_voucher_receipts r
             INNER JOIN staged_vouchers s ON s.id = r.staged_voucher_id
             WHERE s.fiscal_year_id = ?1
             ORDER BY r.attached_at ASC",
        )?;
        let rows = stmt.query_map([fiscal_year_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut out: BTreeMap<String, Vec<StagedReceiptMeta>> = BTreeMap::new();
        for row in rows {
            let (id, draft_id, filename, mime_type, sha256_hex, byte_size, attached_s) = row?;
            out.entry(draft_id.clone())
                .or_default()
                .push(StagedReceiptMeta {
                    id,
                    staged_voucher_id: draft_id,
                    filename,
                    mime_type,
                    sha256_hex,
                    byte_size: byte_size as u64,
                    attached_at: parse_dt(&attached_s)?,
                });
        }
        Ok(out)
    }

    /// Load a staged receipt and verify its SHA-256 digest before returning its bytes.
    pub fn get_staged_receipt(
        &self,
        staged_receipt_id: &str,
    ) -> Result<StagedReceipt, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, staged_voucher_id, filename, mime_type, sha256_hex, byte_size, content, attached_at
                 FROM staged_voucher_receipts WHERE id = ?1",
                [staged_receipt_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, Vec<u8>>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            id,
            staged_voucher_id,
            filename,
            mime_type,
            sha256_hex,
            byte_size,
            content,
            attached_s,
        )) = row
        else {
            return Err(StorageError::NotFound(format!(
                "staged receipt '{staged_receipt_id}'"
            )));
        };

        let computed = compute_sha256_hex(&content);
        if computed != sha256_hex {
            return Err(StorageError::ReceiptHashMismatch {
                receipt_id: id,
                expected: sha256_hex,
                actual: computed,
            });
        }

        Ok(StagedReceipt {
            meta: StagedReceiptMeta {
                id,
                staged_voucher_id,
                filename,
                mime_type,
                sha256_hex,
                byte_size: byte_size as u64,
                attached_at: parse_dt(&attached_s)?,
            },
            content,
        })
    }

    /// Delete a staged receipt from a pending staging voucher draft.
    pub fn delete_staged_receipt(&mut self, staged_receipt_id: &str) -> Result<(), StorageError> {
        let draft_info: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT s.id, s.status
                 FROM staged_voucher_receipts r
                 INNER JOIN staged_vouchers s ON s.id = r.staged_voucher_id
                 WHERE r.id = ?1",
                [staged_receipt_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let Some((draft_id, status)) = draft_info else {
            return Err(StorageError::NotFound(format!(
                "staged receipt '{staged_receipt_id}'"
            )));
        };
        if status != "pending" {
            return Err(StorageError::StagedVoucherAlreadyCommitted(draft_id));
        }

        self.conn.execute(
            "DELETE FROM staged_voucher_receipts WHERE id = ?1",
            [staged_receipt_id],
        )?;
        Ok(())
    }

    /// Atomically validate and promote a pending staging voucher draft (and all its staged receipts)
    /// into an immutable committed voucher (*tosite*) in the statutory ledger.
    pub fn commit_staged_voucher(&mut self, id: &str) -> Result<Voucher, StorageError> {
        let staged = self.get_staged_voucher(id)?;
        if staged.status == StagedVoucherStatus::Committed {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }

        let validated = self.validate_voucher_draft_internal(&staged.to_voucher_draft())?;

        // Load and verify all staged receipts prior to entering the write transaction.
        let staged_receipt_metas = self.list_staged_voucher_receipts(id)?;
        let mut staged_receipts = Vec::with_capacity(staged_receipt_metas.len());
        for meta in staged_receipt_metas {
            let full = self.get_staged_receipt(&meta.id)?;
            let mime = ReceiptMimeType::from_mime(&full.meta.mime_type)?;
            staged_receipts.push((full.meta.filename, mime, full.content));
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let current_status: String = tx.query_row(
            "SELECT status FROM staged_vouchers WHERE id = ?1",
            [id],
            |r| r.get(0),
        )?;
        if current_status != "pending" {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }

        let voucher = commit_validated_voucher_in_tx(&tx, validated)?;

        for (filename, mime, bytes) in &staged_receipts {
            store_and_attach_receipt_in_tx(&tx, &voucher.id, filename, *mime, bytes)?;
        }

        tx.execute(
            "UPDATE staged_vouchers
             SET status = 'committed', committed_voucher_id = ?1, updated_at = ?2
             WHERE id = ?3",
            params![voucher.id, Utc::now().to_rfc3339(), id],
        )?;

        tx.commit()?;
        Ok(voucher)
    }

    /// Run a comprehensive Kirjanpitolaki integrity audit across SQLite, triggers, double-entry
    /// zero-sum invariants, gapless numbering, fiscal year bounds, and receipt SHA-256 checksums.
    pub fn verify_integrity(&self) -> Result<IntegrityCheckReport, StorageError> {
        let mut issues = Vec::new();

        // 1. SQLite PRAGMA integrity_check
        let sqlite_ok: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if sqlite_ok != "ok" {
            issues.push(IntegrityIssue {
                check: "sqlite_integrity".into(),
                message: format!("PRAGMA integrity_check returned: {sqlite_ok}"),
            });
        }

        // 1b. SQLite PRAGMA application_id check
        let app_id: i32 = self
            .conn
            .query_row("PRAGMA application_id", [], |r| r.get(0))?;
        if app_id != KIRJA_APPLICATION_ID {
            issues.push(IntegrityIssue {
                check: "application_id".into(),
                message: format!(
                    "unexpected SQLite application_id 0x{app_id:08X} (expected 0x{KIRJA_APPLICATION_ID:08X})"
                ),
            });
        }

        // 2. Foreign key check
        {
            let mut stmt = self.conn.prepare("PRAGMA foreign_key_check")?;
            let fk_violations: Vec<String> = stmt
                .query_map([], |r| {
                    let table: String = r.get(0)?;
                    let rowid: i64 = r.get(1)?;
                    let parent: String = r.get(2)?;
                    Ok(format!("{table}[rowid={rowid}] -> {parent}"))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for v in fk_violations {
                issues.push(IntegrityIssue {
                    check: "foreign_keys".into(),
                    message: format!("foreign key violation: {v}"),
                });
            }
        }

        // 3. Immutability & period-guard triggers (verify both existence AND canonical SQL definition)
        let existing_triggers: HashMap<String, String> = {
            let mut stmt = self.conn.prepare(
                "SELECT name, COALESCE(sql, '') FROM sqlite_master WHERE type = 'trigger'",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<HashMap<_, _>, _>>()?;
            rows
        };
        let mut triggers_verified = 0usize;
        for &(req_name, expected_sql) in REQUIRED_TRIGGER_DEFS {
            match existing_triggers.get(req_name) {
                Some(actual_sql) => {
                    if normalize_trigger_sql(actual_sql) == normalize_trigger_sql(expected_sql) {
                        triggers_verified += 1;
                    } else {
                        issues.push(IntegrityIssue {
                            check: "immutability_triggers".into(),
                            message: format!(
                                "SQLite trigger '{req_name}' definition has been modified from the canonical Kirjanpitolaki rule"
                            ),
                        });
                    }
                }
                None => {
                    issues.push(IntegrityIssue {
                        check: "immutability_triggers".into(),
                        message: format!("missing required SQLite trigger '{req_name}'"),
                    });
                }
            }
        }

        // 4. Fiscal years, double-entry zero-sum, gapless monotonic voucher numbering
        let accounts_map: HashMap<String, Account> = self
            .list_accounts()?
            .into_iter()
            .map(|a| (a.code.clone(), a))
            .collect();
        let fiscal_years = self.list_fiscal_years()?;
        let fy_map: HashMap<String, FiscalYear> = fiscal_years
            .iter()
            .map(|f| (f.id.clone(), f.clone()))
            .collect();

        let mut vouchers_checked = 0usize;
        for fy in &fiscal_years {
            let vouchers = self.list_vouchers(&fy.id, None, None)?;
            let mut series_numbers: BTreeMap<String, Vec<u64>> = BTreeMap::new();

            for v in &vouchers {
                vouchers_checked += 1;
                series_numbers
                    .entry(v.series_code.clone())
                    .or_default()
                    .push(v.voucher_number);

                if v.lines.len() < 2 {
                    issues.push(IntegrityIssue {
                        check: "voucher_lines".into(),
                        message: format!(
                            "voucher {} has fewer than 2 lines ({})",
                            v.display_number(),
                            v.lines.len()
                        ),
                    });
                }

                for (idx, line) in v.lines.iter().enumerate() {
                    let expected_line_no = (idx + 1) as u32;
                    if line.line_no != expected_line_no {
                        issues.push(IntegrityIssue {
                            check: "voucher_line_numbering".into(),
                            message: format!(
                                "voucher {} expected line_no {expected_line_no}, found {}",
                                v.display_number(),
                                line.line_no
                            ),
                        });
                    }
                    if line.amount <= Decimal::ZERO {
                        issues.push(IntegrityIssue {
                            check: "line_positive".into(),
                            message: format!(
                                "voucher {} line {} has non-positive amount {}",
                                v.display_number(),
                                line.line_no,
                                line.amount
                            ),
                        });
                    }
                    if normalize_eur(line.amount).is_err() {
                        issues.push(IntegrityIssue {
                            check: "line_precision".into(),
                            message: format!(
                                "voucher {} line {} amount {} exceeds 2 EUR decimal places",
                                v.display_number(),
                                line.line_no,
                                line.amount
                            ),
                        });
                    }
                    match accounts_map.get(&line.account_code) {
                        Some(acc) if acc.is_heading => {
                            issues.push(IntegrityIssue {
                                check: "line_account".into(),
                                message: format!(
                                    "voucher {} line {} posts to structural heading account '{}'",
                                    v.display_number(),
                                    line.line_no,
                                    line.account_code
                                ),
                            });
                        }
                        None => {
                            issues.push(IntegrityIssue {
                                check: "line_account".into(),
                                message: format!(
                                    "voucher {} line {} references unknown account '{}'",
                                    v.display_number(),
                                    line.line_no,
                                    line.account_code
                                ),
                            });
                        }
                        Some(_) => {}
                    }
                }

                match (v.checked_total_debit(), v.checked_total_credit()) {
                    (Some(debit), Some(credit)) => {
                        if debit != credit || debit <= Decimal::ZERO {
                            issues.push(IntegrityIssue {
                                check: "double_entry_zero_sum".into(),
                                message: format!(
                                    "voucher {} is unbalanced: debit={debit}, credit={credit}",
                                    v.display_number()
                                ),
                            });
                        }
                    }
                    _ => {
                        issues.push(IntegrityIssue {
                            check: "double_entry_zero_sum".into(),
                            message: format!(
                                "voucher {} arithmetic overflow while summing debit/credit lines",
                                v.display_number()
                            ),
                        });
                    }
                }

                if let Some(target_fy) = fy_map.get(&v.fiscal_year_id) {
                    if v.entry_date < target_fy.start_date || v.entry_date > target_fy.end_date {
                        issues.push(IntegrityIssue {
                            check: "fiscal_year_bounds".into(),
                            message: format!(
                                "voucher {} date {} outside fiscal year {}..={}",
                                v.display_number(),
                                v.entry_date,
                                target_fy.start_date,
                                target_fy.end_date
                            ),
                        });
                    }
                }
            }

            // Verify gapless 1..=N numbering per series
            for (series, mut nums) in series_numbers {
                nums.sort_unstable();
                for (idx, actual) in nums.iter().enumerate() {
                    let expected = (idx as u64) + 1;
                    if *actual != expected {
                        issues.push(IntegrityIssue {
                            check: "gapless_numbering".into(),
                            message: format!(
                                "fiscal year '{}' series '{series}': expected voucher number {expected}, found {actual}",
                                fy.name
                            ),
                        });
                        break;
                    }
                }
            }
        }

        // 5. Receipt vault SHA-256 verification
        let mut receipts_checked = 0usize;
        {
            let mut stmt = self
                .conn
                .prepare("SELECT id, filename, sha256_hex, byte_size, content FROM receipts")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                ))
            })?;
            for row in rows {
                let (id, filename, recorded_hash, recorded_size, content) = row?;
                receipts_checked += 1;
                if content.len() as i64 != recorded_size {
                    issues.push(IntegrityIssue {
                        check: "receipt_size".into(),
                        message: format!(
                            "receipt '{filename}' ({id}) size mismatch: recorded {recorded_size}, actual {}",
                            content.len()
                        ),
                    });
                }
                let computed = compute_sha256_hex(&content);
                if computed != recorded_hash {
                    issues.push(IntegrityIssue {
                        check: "receipt_sha256".into(),
                        message: format!(
                            "receipt '{filename}' ({id}) SHA-256 mismatch: expected {recorded_hash}, actual {computed}"
                        ),
                    });
                }
            }
        }

        Ok(IntegrityCheckReport {
            ok: issues.is_empty(),
            vouchers_checked,
            receipts_checked,
            triggers_verified,
            issues,
        })
    }
}

pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn commit_validated_voucher_in_tx(
    tx: &Transaction<'_>,
    v: VoucherDraft,
) -> Result<Voucher, StorageError> {
    let series_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM voucher_series WHERE code = ?1)",
        [&v.series_code],
        |r| r.get(0),
    )?;
    if !series_exists {
        return Err(StorageError::UnknownSeries(v.series_code));
    }

    if let Some(ref orig_id) = v.corrects_voucher_id {
        let orig_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM vouchers WHERE id = ?1)",
            [orig_id],
            |r| r.get(0),
        )?;
        if !orig_exists {
            return Err(StorageError::NotFound(format!(
                "corrects_voucher_id '{orig_id}'"
            )));
        }
    }

    // Gapless monotonic voucher number per (fiscal_year_id, series_code)
    let next_number: i64 = tx.query_row(
        "SELECT COALESCE(MAX(voucher_number), 0) + 1
         FROM vouchers WHERE fiscal_year_id = ?1 AND series_code = ?2",
        params![v.fiscal_year_id, v.series_code],
        |r| r.get(0),
    )?;

    let voucher_id = format!("v-{}", Uuid::new_v4());
    let committed_at = Utc::now();
    tx.execute(
        "INSERT INTO vouchers (id, fiscal_year_id, series_code, voucher_number, entry_date, description, reference, corrects_voucher_id, committed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            voucher_id,
            v.fiscal_year_id,
            v.series_code,
            next_number,
            v.entry_date.format("%Y-%m-%d").to_string(),
            v.description,
            v.reference,
            v.corrects_voucher_id,
            committed_at.to_rfc3339(),
        ],
    )?;

    let mut committed_lines = Vec::with_capacity(v.lines.len());
    for (idx, line) in v.lines.into_iter().enumerate() {
        let line_no = (idx + 1) as u32;
        let line_id = format!("vl-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO voucher_lines (id, voucher_id, line_no, account_code, side, amount, description, vat_code, vat_rate, vat_amount)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                line_id,
                voucher_id,
                line_no,
                line.account_code,
                line.side.as_str(),
                format!("{:.2}", line.amount),
                line.description,
                line.vat_code,
                line.vat_rate.map(|r| r.normalize().to_string()),
                line.vat_amount.map(|a| format!("{:.2}", a)),
            ],
        )?;
        committed_lines.push(VoucherLine {
            id: line_id,
            line_no,
            account_code: line.account_code,
            side: line.side,
            amount: line.amount,
            description: line.description,
            vat_code: line.vat_code,
            vat_rate: line.vat_rate,
            vat_amount: line.vat_amount,
        });
    }

    Ok(Voucher {
        id: voucher_id,
        fiscal_year_id: v.fiscal_year_id,
        series_code: v.series_code,
        voucher_number: next_number as u64,
        entry_date: v.entry_date,
        description: v.description,
        reference: v.reference,
        corrects_voucher_id: v.corrects_voucher_id,
        committed_at,
        lines: committed_lines,
    })
}

fn store_and_attach_receipt_in_tx(
    tx: &Transaction<'_>,
    voucher_id: &str,
    filename: &str,
    mime_type: ReceiptMimeType,
    bytes: &[u8],
) -> Result<ReceiptMeta, StorageError> {
    mime_type.validate_content(filename, bytes)?;
    let sha256_hex = compute_sha256_hex(bytes);
    let now = Utc::now();

    let voucher_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM vouchers WHERE id = ?1)",
        [voucher_id],
        |r| r.get(0),
    )?;
    if !voucher_exists {
        return Err(StorageError::NotFound(format!("voucher '{voucher_id}'")));
    }

    let existing: Option<(String, String, String, i64, String)> = tx
        .query_row(
            "SELECT id, filename, mime_type, byte_size, uploaded_at
             FROM receipts WHERE sha256_hex = ?1",
            [&sha256_hex],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;

    let meta = if let Some((id, fname, mime, size, uploaded)) = existing {
        ReceiptMeta {
            id,
            filename: fname,
            mime_type: mime,
            sha256_hex,
            byte_size: size as u64,
            uploaded_at: parse_dt(&uploaded)?,
        }
    } else {
        let id = format!("rcpt-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO receipts (id, filename, mime_type, sha256_hex, byte_size, content, uploaded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                filename,
                mime_type.as_str(),
                sha256_hex,
                bytes.len() as i64,
                bytes,
                now.to_rfc3339(),
            ],
        )?;
        ReceiptMeta {
            id,
            filename: filename.to_string(),
            mime_type: mime_type.as_str().to_string(),
            sha256_hex,
            byte_size: bytes.len() as u64,
            uploaded_at: now,
        }
    };

    tx.execute(
        "INSERT OR IGNORE INTO voucher_receipts (voucher_id, receipt_id, attached_at)
         VALUES (?1, ?2, ?3)",
        params![voucher_id, meta.id, now.to_rfc3339()],
    )?;

    Ok(meta)
}

fn normalize_staged_input(
    store: &LedgerStore,
    mut input: StagedVoucherInput,
) -> Result<StagedVoucherInput, StorageError> {
    // Verify fiscal year exists
    let _ = store.get_fiscal_year(&input.fiscal_year_id)?;

    input.description = input.description.trim().to_string();
    if input.description.is_empty() {
        return Err(DomainError::EmptyDescription.into());
    }

    input.series_code = input.series_code.trim().to_ascii_uppercase();
    if input.series_code.is_empty()
        || !input
            .series_code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(DomainError::InvalidSeriesCode(input.series_code).into());
    }

    input.reference = input
        .reference
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    input.source = input
        .source
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    input.notes = input
        .notes
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(ref orig_id) = input.corrects_voucher_id {
        let orig_exists: bool = store.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM vouchers WHERE id = ?1)",
            [orig_id],
            |r| r.get(0),
        )?;
        if !orig_exists {
            return Err(StorageError::NotFound(format!(
                "corrects_voucher_id '{orig_id}'"
            )));
        }
    }

    for (idx, line) in input.lines.iter_mut().enumerate() {
        line.account_code = line.account_code.trim().to_string();
        line.amount = normalize_eur(line.amount)?;
        if line.amount <= Decimal::ZERO {
            return Err(DomainError::NonPositiveAmount {
                line_no: idx + 1,
                amount: line.amount,
            }
            .into());
        }
        if let Some(vat_amount) = line.vat_amount {
            line.vat_amount = Some(normalize_eur(vat_amount)?);
        }
        line.description = line
            .description
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        line.vat_code = line
            .vat_code
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }

    Ok(input)
}

fn insert_staged_lines_in_tx(
    tx: &Transaction<'_>,
    staged_voucher_id: &str,
    lines: Vec<kirja_core::VoucherLineDraft>,
) -> Result<Vec<VoucherLine>, StorageError> {
    let mut out = Vec::with_capacity(lines.len());
    for (idx, line) in lines.into_iter().enumerate() {
        let line_no = (idx + 1) as u32;
        let line_id = format!("svl-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO staged_voucher_lines
                (id, staged_voucher_id, line_no, account_code, side, amount, description, vat_code, vat_rate, vat_amount)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                line_id,
                staged_voucher_id,
                line_no,
                line.account_code,
                line.side.as_str(),
                format!("{:.2}", line.amount),
                line.description,
                line.vat_code,
                line.vat_rate.map(|r| r.normalize().to_string()),
                line.vat_amount.map(|a| format!("{:.2}", a)),
            ],
        )?;
        out.push(VoucherLine {
            id: line_id,
            line_no,
            account_code: line.account_code,
            side: line.side,
            amount: line.amount,
            description: line.description,
            vat_code: line.vat_code,
            vat_rate: line.vat_rate,
            vat_amount: line.vat_amount,
        });
    }
    Ok(out)
}

fn resolve_retained_earnings_account(
    accounts: &[Account],
    explicit: Option<&str>,
) -> Result<String, StorageError> {
    if let Some(code) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let acc = accounts
            .iter()
            .find(|a| a.code == code && !a.is_heading && a.is_active)
            .ok_or_else(|| DomainError::UnknownAccount(code.to_string()))?;
        return Ok(acc.code.clone());
    }

    // Standard Finnish retained earnings account codes in priority order:
    // 2280 (Liikekirjuri / Asunto-Oy / Vuokraustoiminta), 2250 (Tappio / SVOP/Retained earnings), 2010 (Yhdistys)
    for preferred in ["2280", "2250", "2370", "2010"] {
        if let Some(acc) = accounts.iter().find(|a| {
            a.code == preferred
                && !a.is_heading
                && a.is_active
                && a.account_type == AccountType::Equity
        }) {
            return Ok(acc.code.clone());
        }
    }

    // Name-based match for custom charts
    if let Some(acc) = accounts.iter().find(|a| {
        !a.is_heading && a.is_active && a.account_type == AccountType::Equity && {
            let low = a.name.to_ascii_lowercase();
            low.contains("edellisten")
                || low.contains("retained")
                || low.contains("ylijäämä")
                || low.contains("voitto")
        }
    }) {
        return Ok(acc.code.clone());
    }

    // Fallback to any active postable equity account
    accounts
        .iter()
        .find(|a| !a.is_heading && a.is_active && a.account_type == AccountType::Equity)
        .map(|a| a.code.clone())
        .ok_or_else(|| {
            StorageError::NotFound(
                "no active equity account found for retained earnings carry-forward".into(),
            )
        })
}

fn parse_date(s: &str) -> Result<NaiveDate, StorageError> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| StorageError::CorruptedData(format!("invalid date '{s}': {e}")))
}

fn parse_dt(s: &str) -> Result<DateTime<Utc>, StorageError> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| StorageError::CorruptedData(format!("invalid timestamp '{s}': {e}")))
}

fn parse_fiscal_year(
    id: String,
    name: String,
    start_s: &str,
    end_s: &str,
    status_s: &str,
    locked_s: Option<&str>,
) -> Result<FiscalYear, StorageError> {
    let status = PeriodStatus::parse(status_s)
        .ok_or_else(|| StorageError::CorruptedData(format!("invalid period status: {status_s}")))?;
    Ok(FiscalYear {
        id,
        name,
        start_date: parse_date(start_s)?,
        end_date: parse_date(end_s)?,
        status,
        locked_at: locked_s.map(parse_dt).transpose()?,
    })
}
