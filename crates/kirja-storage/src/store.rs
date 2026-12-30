use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use kirja_capture::Capture;
use kirja_core::{
    build_virtual_barcode, buyer_business_id_issue, buyer_has_finnish_business_id,
    canonical_reference_keys, check_draft_texts, check_invoice_number, check_receipt_filename,
    check_vat_code_rate, check_voucher_line_count, check_voucher_texts,
    compute_receivables_summary, derive_fi_vat_id, find_country, find_possible_duplicates,
    format_iban, generate_invoice_reference, is_eu_service_sales_account, is_full_reversal,
    lines_reverse, normalize_bic, normalize_business_id, normalize_eur, normalize_finnish_iban,
    normalize_reference, normalize_vat_id, one_line, parse_late_interest, round_eur,
    validate_account, validate_existing_account, vat_code_for_rate, vat_code_on_date,
    zero_rate_without_code, Account, AccountType, BookedTransaction, Contact, ContactInput,
    CreditExcess, DomainError, FiscalYear, IntegrityCheckReport, IntegrityIssue, Invoice,
    InvoiceBookingMode, InvoiceCredits, InvoiceInput, InvoiceKind, InvoiceLanguage, InvoiceLine,
    InvoicePayment, InvoiceStatus, InvoiceToPay, Organization, OrganizationBillingUpdate,
    PayrollPayables, PeriodLock, PeriodStatus, PossibleDuplicate, Receipt, ReceiptMeta,
    ReceiptMimeType, ReceivablesSummary, ReferenceFormat, ReportGroup, Side, StagedReceipt,
    StagedReceiptMeta, StagedVoucher, StagedVoucherInput, StagedVoucherStatus, StatementRow,
    StatementVoucher, TemplateKind, ValidationContext, VatChecker, VatCode, VatDirection, VatLine,
    VatPosting, VatReason, VatWarning, Voucher, VoucherDraft, VoucherLine, VoucherLineDraft,
    VoucherSeries, MAX_INVOICE_NUMBER, MAX_RECEIPT_BYTES, STATUTORY_LATE_INTEREST,
};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::migrations::{
    apply_migrations, configure_connection, configure_read_only_connection, ensure_latest_schema,
    harden_connection, is_canonical_trigger, normalize_trigger_sql, refuse_newer_schema,
    CAPTURE_GUARD_TRIGGER_DEF, INVOICE_V11_TRIGGER_DEF, INVOICE_V12_TRIGGER_DEFS,
    INVOICE_V13_TRIGGER_DEF, INVOICE_V4_TRIGGER_DEFS, KIRJA_APPLICATION_ID, REQUIRED_TRIGGER_DEFS,
    V17_TRIGGER_DEFS,
};
use crate::opening::{
    opening_description, ClosingBalances, DIFFERENCE_SOURCE, OPENING_DESCRIPTION,
    RESULT_LINE_DESCRIPTION,
};
use crate::partial_payments::{fill_partial_payments, find_partial_vouchers};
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

impl InitLedgerParams {
    fn check_dates(&self) -> Result<(), StorageError> {
        if self.fiscal_year_start > self.fiscal_year_end {
            return Err(DomainError::InvalidDateRange {
                start_date: self.fiscal_year_start,
                end_date: self.fiscal_year_end,
            }
            .into());
        }
        Ok(())
    }
}

/// Parameters for opening a new fiscal year (*tilikausi*) with optional balance carry-forward (*tilinavaus*).
#[derive(Debug, Clone)]
pub struct OpenNewFiscalYearParams {
    pub name: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    /// Optional previous fiscal year ID whose closing balance sheet & net result will be carried forward.
    pub carry_forward_from_fy_id: Option<String>,
    /// The equity account that receives the previous fiscal year's net profit/loss.
    pub retained_earnings_account: RetainedEarningsAccount,
}

/// The result of [`LedgerStore::commit_pending_staged_vouchers`].
#[derive(Debug, Default)]
pub struct CommittedDrafts {
    /// Draft ids with their vouchers, in the order they were committed.
    pub committed: Vec<(String, Voucher)>,
    /// Ids of phone receipt drafts without posting lines.
    pub skipped: Vec<String>,
    /// The invoices that the drafts opened again or made paid again, with their final status.
    pub invoices: Vec<ReversalInvoiceChange>,
}

/// The date to suggest for a correcting voucher, see [`LedgerStore::suggest_reversal_date`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReversalDateSuggestion {
    /// `None` when the ledger has no open date on or after the original's date.
    pub date: Option<NaiveDate>,
    /// Why the original's own date can't be used, in Finnish; `None` when it can.
    pub reason: Option<String>,
    /// The invoices that the reversal opens again or makes paid again.
    pub invoices: Vec<ReversalInvoiceChange>,
}

/// An invoice whose status changes when a voucher is reversed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReversalInvoiceChange {
    pub invoice_number: i64,
    /// The status after the reversal.
    pub status: InvoiceStatus,
}

impl ReversalInvoiceChange {
    /// Add the changes of a later voucher to `all`. Only the last status of an invoice is kept.
    pub fn merge(all: &mut Vec<Self>, later: Vec<Self>) {
        for change in later {
            all.retain(|c| c.invoice_number != change.invoice_number);
            all.push(change);
        }
    }
}

/// How [`LedgerStore::open_new_fiscal_year`] gets the account for the previous year's result.
/// It matters only when there is a result to carry forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetainedEarningsAccount {
    /// Use [`find_retained_earnings_account`], and fail with
    /// [`StorageError::NoRetainedEarningsAccount`] if it finds none.
    Automatic,
    /// The user has not chosen one: fail with [`StorageError::NoRetainedEarningsAccount`], even
    /// if there is a suitable account by now that the user has not seen.
    Ask,
    Chosen {
        code: String,
        /// The name the account had when the user saw it. If it has another one now, it may have
        /// become share capital, and nothing is written.
        seen_name: Option<String>,
    },
}

/// What [`LedgerStore::import_capture`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureImportOutcome {
    Imported(Box<StagedVoucher>),
    /// The package was imported earlier, into this draft. Nothing changed.
    AlreadyImported {
        staged_voucher_id: String,
    },
}

/// Source of the drafts a Tappio import creates. Only the import can set it, and editing a draft
/// keeps it, because it is how a repeated import is recognised.
const TAPPIO_DRAFT_SOURCE: &str = "tappio-tlk";

/// A whole Tappio fiscal year for [`LedgerStore::import_tappio_year`]. The fiscal year ids of the
/// vouchers and drafts are filled in by the import.
#[derive(Debug, Clone)]
pub struct TappioYearImport {
    pub name: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub accounts: Vec<Account>,
    pub vouchers: Vec<VoucherDraft>,
    pub drafts: Vec<StagedVoucherInput>,
}

/// What an earlier Tappio import left in a fiscal year.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlierTappioImport {
    pub fiscal_year_name: String,
    /// Vouchers and pending drafts, including vouchers that only may be an earlier opening.
    pub count: u64,
    /// Identifies the ledger and its contents, for [`RepeatedTappioImport::AllowAfter`].
    pub ledger_state: String,
}

/// Whether to import into a fiscal year that already has a Tappio import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepeatedTappioImport {
    Refuse,
    Allow,
    /// Only if the ledger is still as it was when the user was asked, and not for example another
    /// copy restored to the same path.
    AllowAfter {
        ledger_state: String,
    },
}

/// What [`LedgerStore::import_tappio_year`] did.
#[derive(Debug, Clone)]
pub enum TappioImportOutcome {
    Imported {
        fiscal_year: FiscalYear,
        vouchers: Vec<Voucher>,
        drafts: Vec<StagedVoucher>,
    },
    /// Nothing was imported, though opening an older ledger has already upgraded its schema.
    /// `None` if an earlier import the user approved is no longer there.
    Refused(Option<EarlierTappioImport>),
}

/// Result of opening a new fiscal year.
#[derive(Debug, Clone)]
pub struct OpenedFiscalYear {
    pub fiscal_year: FiscalYear,
    pub opening_voucher: Option<Voucher>,
    /// Account that received the previous year's profit or loss, if there was one to carry.
    pub retained_earnings_account: Option<Account>,
}

/// Result of finalizing a draft invoice into an immutable issued invoice.
#[derive(Debug, Clone)]
pub struct FinalizedInvoice {
    pub invoice: Invoice,
    pub voucher: Option<Voucher>,
    pub staged_voucher: Option<StagedVoucher>,
    pub receipt: Option<ReceiptMeta>,
}

/// Result of recording a customer payment against an open issued invoice.
#[derive(Debug, Clone)]
pub struct SettledInvoice {
    /// The invoice right after this payment.
    pub invoice: Invoice,
    /// What this payment settled.
    pub paid_amount: Decimal,
    pub payment_voucher: Option<Voucher>,
}

/// A new ledger that is still being filled under a private temporary name next to its target.
///
/// Nobody else sees the ledger before [`Self::publish`], so a failed first import leaves nothing
/// at the target, and there is never a ledger to delete that someone else may have used. Dropping
/// this deletes the temporary file. Drop the [`LedgerStore`] first, because Windows does not
/// delete open files.
#[must_use = "the ledger is lost unless it is published"]
#[derive(Debug)]
pub struct ProvisionalLedger {
    temporary: PathBuf,
    target: PathBuf,
}

impl ProvisionalLedger {
    /// Close the ledger and give it its final name.
    ///
    /// Refuses a name that is taken, and never replaces a ledger that another kirja process
    /// creates. Only on file systems without hard links and without a move that never replaces
    /// (see `rename_to_target`) can a file that another program puts there at the same moment be
    /// replaced.
    pub fn publish(self, store: LedgerStore) -> Result<(), StorageError> {
        // Without a write-ahead log, the main file alone holds everything.
        let mode: String = store
            .conn
            .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("delete") {
            return Err(StorageError::LedgerNotCreated(format!(
                "Tiedoston kirjoittaminen jäi kesken (journal mode '{mode}')."
            )));
        }
        store.conn.close().map_err(|(_, e)| e)?;

        // Some file systems, such as exFAT, have no hard links.
        let result = match std::fs::hard_link(&self.temporary, &self.target) {
            Err(e)
                if e.kind() != std::io::ErrorKind::AlreadyExists
                    || is_name_reservation(&self.target) =>
            {
                self.move_to_target()
            }
            result => result,
        };
        result.map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                StorageError::AlreadyExists(self.target.display().to_string())
            }
            _ => StorageError::LedgerNotCreated(format!(
                "Tiedostoa '{}' ei voitu tallentaa: {e}",
                self.target.display()
            )),
        })
    }

    /// Move the ledger to its final name without hard links.
    pub(crate) fn move_to_target(&self) -> std::io::Result<()> {
        let moved = tempfile::TempPath::try_from_path(&self.temporary)?
            .persist_noclobber(&self.target)
            .map_err(|e| {
                // Otherwise dropping the path deletes the ledger, which may be moved another way.
                let _ = e.path.keep();
                e.error
            });
        #[cfg(not(windows))]
        if let Err(e) = &moved {
            if e.kind() != std::io::ErrorKind::AlreadyExists || is_name_reservation(&self.target) {
                return self.rename_to_target();
            }
        }
        moved
    }

    /// Reserve the name with a small locked file, then rename the finished ledger over it.
    ///
    /// Only a reservation is ever replaced: our own, or one whose process has crashed. Its text
    /// tells it apart from other files, and its lock, which the system releases when a process
    /// ends, tells whether it is still in use.
    ///
    /// This is the last resort, for file systems without a move that never replaces, such as
    /// exFAT on macOS. A program other than kirja that replaces the reservation just before the
    /// rename would lose its file, and such a file system offers no way to prevent that.
    ///
    /// A failure deletes nothing at the target, because the file there may no longer be ours. The
    /// next attempt takes over a complete reservation that is left behind. An incomplete one, or
    /// any on a file system without lock support, blocks the name until the user deletes it.
    #[cfg(not(windows))]
    pub(crate) fn rename_to_target(&self) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind, Write};
        use std::os::unix::fs::MetadataExt;

        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true);
        // Held until the rename is done.
        let _reservation = match options.clone().create_new(true).open(&self.target) {
            Ok(mut file) => {
                // Locked before it is recognizable. Without lock support the reservation still
                // protects the name, because nobody can then take it over, even after a crash.
                let _ = file.try_lock();
                file.write_all(NAME_RESERVATION)?;
                file
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists && is_name_reservation(&self.target) => {
                let file = options.open(&self.target)?;
                // Checked again under the lock, because its owner may have just finished.
                // The path must also still be the file we locked, not a newer reservation.
                let locked = file.try_lock().is_ok();
                let (ours, current) = (file.metadata()?, std::fs::metadata(&self.target)?);
                if !locked
                    || (ours.dev(), ours.ino()) != (current.dev(), current.ino())
                    || !is_name_reservation(&self.target)
                {
                    return Err(Error::from(ErrorKind::AlreadyExists));
                }
                file
            }
            Err(e) => return Err(e),
        };
        std::fs::rename(&self.temporary, &self.target)
    }
}

impl Drop for ProvisionalLedger {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut file = self.temporary.clone().into_os_string();
            file.push(suffix);
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Single-file `.kirja` SQLite repository enforcing Kirjanpitolaki immutability & integrity.
pub struct LedgerStore {
    conn: Connection,
}

impl LedgerStore {
    /// Create a brand-new `.kirja` file on disk with embedded Finnish templates and initial fiscal year.
    pub fn create(path: impl AsRef<Path>, params: InitLedgerParams) -> Result<Self, StorageError> {
        let path = path.as_ref();
        FiscalYear::check_length(params.fiscal_year_start, params.fiscal_year_end)?;
        check_org_name(&params.org_name)?;
        let (provisional, store) = Self::create_provisional(path, params)?;
        let fiscal_year_id = first_fiscal_year_id(&store.conn)?;
        provisional.publish(store)?;
        Self::open_created(path, &fiscal_year_id)
    }

    /// Open a ledger that was just published, unless another ledger has taken its place. Fiscal
    /// year ids are random, so they tell ledgers apart. The other ledger is not changed.
    pub(crate) fn open_created(path: &Path, fiscal_year_id: &str) -> Result<Self, StorageError> {
        Self::open_checked(path, |conn| {
            if first_fiscal_year_id(conn)? != fiscal_year_id {
                return Err(StorageError::LedgerNotCreated(format!(
                    "Tiedostoon '{}' tallennettiin samaan aikaan toinen kirjanpito.",
                    path.display()
                )));
            }
            Ok(())
        })
    }

    /// Like [`Self::create`], but nothing appears at `path` before the ledger is published.
    ///
    /// For importing old books, so the fiscal year may be longer than 18 months, and the books may
    /// have no name.
    pub fn create_provisional(
        path: impl AsRef<Path>,
        params: InitLedgerParams,
    ) -> Result<(ProvisionalLedger, Self), StorageError> {
        let path = path.as_ref();
        prepare_new_ledger_path(path)?;
        let provisional = ProvisionalLedger {
            temporary: path.with_file_name(format!(".{}.kirja-tmp", Uuid::new_v4())),
            target: path.to_path_buf(),
        };
        let conn = Connection::open(&provisional.temporary)?;
        let store = Self::initialize_connection(conn, params)?;
        Ok((provisional, store))
    }

    /// Create an in-memory `.kirja` ledger (for tests and previews).
    pub fn create_in_memory(params: InitLedgerParams) -> Result<Self, StorageError> {
        FiscalYear::check_length(params.fiscal_year_start, params.fiscal_year_end)?;
        check_org_name(&params.org_name)?;
        let conn = Connection::open_in_memory()?;
        Self::initialize_connection(conn, params)
    }

    /// Open an existing `.kirja` file on disk.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::open_checked(path.as_ref(), |_| Ok(()))
    }

    /// Open a ledger, and change the file only after `check` has accepted it.
    fn open_checked(
        path: &Path,
        check: impl FnOnce(&Connection) -> Result<(), StorageError>,
    ) -> Result<Self, StorageError> {
        if !path.exists() {
            return Err(StorageError::LedgerFileNotFound(path.display().to_string()));
        }
        // Without the create flag, so that a file removed since the check is not replaced.
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::default() & !OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        harden_connection(&conn)?;
        // Verify schema exists
        let has_org: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='organization')",
            [],
            |r| r.get(0),
        )?;
        if !has_org {
            return Err(StorageError::NotALedger);
        }
        reject_unexpected_schema_objects(&conn)?;
        refuse_newer_schema(&conn)?;
        // Reject rogue/modified triggers before any write or migration runs:
        // SQLITE_DBCONFIG_TRUSTED_SCHEMA=OFF stops non-innocuous functions, not ordinary DML
        // triggers embedded in a hostile `.kirja` file.
        reject_untrusted_triggers(&conn)?;
        check(&conn)?;
        configure_connection(&conn)?;
        ensure_latest_schema(&conn)?;
        require_canonical_triggers(&conn)?;
        Ok(Self { conn })
    }

    /// Open an existing `.kirja` file in strict SQLite read-only mode (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`).
    /// Never creates WAL sidecars or runs schema migrations.
    ///
    /// Refuses a ledger that a newer version has updated: this version could show its data wrong,
    /// for example an old invoice status.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let store = Self::open_for_check(path)?;
        reject_unexpected_schema_objects(&store.conn)?;
        refuse_newer_schema(&store.conn)?;
        Ok(store)
    }

    /// Like [`Self::open_read_only`], but also opens the ledger of a newer version and one with
    /// views. Only for [`Self::verify_integrity`], which reads no tables of the latter.
    pub fn open_for_check(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(StorageError::LedgerFileNotFound(path.display().to_string()));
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
            return Err(StorageError::NotALedger);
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
        init.check_dates()?;
        let business_id = clean_opt(init.business_id.as_deref())
            .map(|id| normalize_business_id(&id))
            .transpose()
            .map_err(StorageError::BillingDetails)?;

        apply_migrations(&conn)?;
        let now = Utc::now().to_rfc3339();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let vat_registered = matches!(init.template, TemplateKind::Liikekirjuri);
        let derived_vat_id = if vat_registered {
            business_id.as_deref().and_then(derive_fi_vat_id)
        } else {
            None
        };

        tx.execute(
            "INSERT INTO organization (
                 id, name, business_id, domicile, template_kind, currency, created_at,
                 vat_id, vat_registered, default_payment_terms_days, default_late_interest_pct,
                 single_series_code
             )
             VALUES (1, ?1, ?2, ?3, ?4, 'EUR', ?5, ?6, ?7, 14, NULL, 'MU')",
            params![
                init.org_name.trim(),
                business_id.as_deref(),
                init.domicile.as_deref(),
                init.template.as_str(),
                now,
                derived_vat_id.as_deref(),
                i32::from(vat_registered),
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

    pub(crate) fn has_table(&self, name: &str) -> Result<bool, StorageError> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [name],
            |r| r.get(0),
        )?;
        Ok(exists)
    }

    fn has_column(&self, table: &str, col: &str) -> Result<bool, StorageError> {
        has_column(&self.conn, table, col)
    }

    /// Read organization metadata (compatible with both v9 and read-only legacy v1–v8 `.kirja` files).
    pub fn organization(&self) -> Result<Organization, StorageError> {
        let mut org = self.organization_base()?;
        org.single_series_code = self.single_series_code()?;
        Ok(org)
    }

    /// Ledger-wide single voucher series code, or `None` when multi-series mode is active.
    pub fn single_series_code(&self) -> Result<Option<String>, StorageError> {
        if !self.has_column("organization", "single_series_code")? {
            return Ok(None);
        }
        let code: Option<String> = self.conn.query_row(
            "SELECT single_series_code FROM organization WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(code.filter(|c| !c.trim().is_empty()))
    }

    /// Series to use when the caller did not choose one explicitly: the ledger-wide single series
    /// when that mode is active, otherwise `fallback`.
    pub fn default_series(&self, fallback: &str) -> Result<String, StorageError> {
        Ok(self
            .single_series_code()?
            .unwrap_or_else(|| fallback.to_string()))
    }

    fn organization_base(&self) -> Result<Organization, StorageError> {
        let has_v4 = self.has_column("organization", "iban")?;
        if has_v4 {
            let has_v6 = self.has_column("organization", "einvoice_address")?;
            let has_v7 = self.has_column("organization", "bank_name")?;
            let v6_cols = if has_v6 {
                "einvoice_address, einvoice_operator"
            } else {
                "NULL, NULL"
            };
            let v7_col = if has_v7 { "bank_name" } else { "NULL" };
            let sql = format!(
                "SELECT name, business_id, domicile, template_kind, currency, created_at,
                        street_address, postal_code, city, iban, bic, vat_id, vat_registered,
                        email, phone, default_payment_terms_days, default_late_interest_pct,
                        invoice_footer, {v6_cols}, {v7_col}
                 FROM organization WHERE id = 1"
            );
            self.conn
                .query_row(&sql, [], |row| {
                    let name: String = row.get(0)?;
                    let business_id: Option<String> = row.get(1)?;
                    let domicile: Option<String> = row.get(2)?;
                    let tpl: String = row.get(3)?;
                    let currency: String = row.get(4)?;
                    let created: String = row.get(5)?;
                    let street_address: Option<String> = row.get(6)?;
                    let postal_code: Option<String> = row.get(7)?;
                    let city: Option<String> = row.get(8)?;
                    let iban: Option<String> = row.get(9)?;
                    let bic: Option<String> = row.get(10)?;
                    let vat_id: Option<String> = row.get(11)?;
                    let vat_registered: bool = row.get::<_, i64>(12)? != 0;
                    let email: Option<String> = row.get(13)?;
                    let phone: Option<String> = row.get(14)?;
                    let default_payment_terms_days: i64 = row.get(15)?;
                    let default_late_interest_pct: Option<String> = row.get(16)?;
                    let invoice_footer: Option<String> = row.get(17)?;
                    let einvoice_address: Option<String> = row.get(18)?;
                    let einvoice_operator: Option<String> = row.get(19)?;
                    let bank_name: Option<String> = row.get(20)?;
                    Ok((|| -> Result<Organization, StorageError> {
                        let template_kind = TemplateKind::parse(&tpl).ok_or_else(|| {
                            StorageError::CorruptedData(format!("invalid template_kind: {tpl}"))
                        })?;
                        let created_at = DateTime::parse_from_rfc3339(&created)
                            .map(|dt| dt.with_timezone(&Utc))
                            .map_err(|e| {
                                StorageError::CorruptedData(format!("invalid created_at: {e}"))
                            })?;
                        Ok(Organization {
                            name,
                            business_id,
                            domicile,
                            template_kind,
                            currency,
                            created_at,
                            street_address,
                            postal_code,
                            city,
                            iban,
                            bic,
                            bank_name,
                            vat_id,
                            vat_registered,
                            email,
                            phone,
                            default_payment_terms_days,
                            default_late_interest_pct,
                            invoice_footer,
                            einvoice_address,
                            einvoice_operator,
                            single_series_code: None,
                        })
                    })())
                })
                .map_err(StorageError::from)?
        } else {
            self.conn
                .query_row(
                    "SELECT name, business_id, domicile, template_kind, currency, created_at
                     FROM organization WHERE id = 1",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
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
                        .map_err(|e| {
                            StorageError::CorruptedData(format!("invalid created_at: {e}"))
                        })?;
                    let vat_registered = matches!(template_kind, TemplateKind::Liikekirjuri);
                    let vat_id = if vat_registered {
                        business_id.as_deref().and_then(derive_fi_vat_id)
                    } else {
                        None
                    };
                    Ok(Organization {
                        name,
                        business_id,
                        domicile,
                        template_kind,
                        currency,
                        created_at,
                        street_address: None,
                        postal_code: None,
                        city: None,
                        iban: None,
                        bic: None,
                        bank_name: None,
                        vat_id,
                        vat_registered,
                        email: None,
                        phone: None,
                        default_payment_terms_days: 14,
                        default_late_interest_pct: None,
                        invoice_footer: None,
                        einvoice_address: None,
                        einvoice_operator: None,
                        single_series_code: None,
                    })
                })
        }
    }

    /// Update organization profile and seller billing details (address, IBAN, BIC, VAT ID, payment terms).
    ///
    /// An earlier version may have saved an invalid business ID, BIC, VAT ID or late interest. It
    /// is kept if it is not changed, see [`Organization::billing_issues`].
    pub fn update_organization(
        &mut self,
        update: &OrganizationBillingUpdate,
    ) -> Result<Organization, StorageError> {
        let mut org = self.organization()?;
        if let Some(ref name) = update.name {
            // An earlier version may have saved a longer one.
            if name.trim() != org.name || org.name.is_empty() {
                org.name = check_org_name(name)?.to_string();
            }
        }
        if let Some(ref v) = update.business_id {
            org.business_id = keep_or_check(v, org.business_id.as_deref(), normalize_business_id)
                .map_err(StorageError::BillingDetails)?;
        }
        if let Some(ref v) = update.domicile {
            org.domicile = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.street_address {
            org.street_address = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.postal_code {
            org.postal_code = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.city {
            org.city = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.iban {
            if let Some(trimmed) = clean_opt(Some(v.as_str())) {
                let norm = normalize_finnish_iban(&trimmed)?;
                org.iban = Some(format_iban(&norm));
            } else {
                org.iban = None;
            }
        }
        if let Some(ref v) = update.bic {
            org.bic = keep_or_check(v, org.bic.as_deref(), normalize_bic)
                .map_err(StorageError::BillingDetails)?;
        }
        if let Some(ref v) = update.bank_name {
            org.bank_name = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.vat_id {
            org.vat_id = keep_or_check(v, org.vat_id.as_deref(), normalize_vat_id)
                .map_err(StorageError::BillingDetails)?;
        }
        if let Some(v) = update.vat_registered {
            org.vat_registered = v;
        }
        if let Some(ref v) = update.email {
            org.email = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.phone {
            org.phone = clean_opt(Some(v.as_str()));
        }
        if let Some(days) = update.default_payment_terms_days {
            if !(0..=365).contains(&days) {
                return Err(DomainError::InvalidInvoice(
                    "Oletusmaksuehdon on oltava 0–365 päivää.".into(),
                )
                .into());
            }
            org.default_payment_terms_days = days;
        }
        if let Some(ref v) = update.default_late_interest_pct {
            // Nothing is saved for the statutory interest.
            org.default_late_interest_pct =
                keep_or_check(v, org.default_late_interest_pct.as_deref(), |raw| {
                    Ok(parse_late_interest(raw)?.map_or_else(String::new, |rate| rate.to_string()))
                })
                .map_err(StorageError::BillingDetails)?
                .filter(|rate| !rate.is_empty());
        }
        if let Some(ref v) = update.invoice_footer {
            org.invoice_footer = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.einvoice_address {
            org.einvoice_address = clean_opt(Some(v.as_str()));
        }
        if let Some(ref v) = update.einvoice_operator {
            org.einvoice_operator = clean_opt(Some(v.as_str())).map(|s| s.to_ascii_uppercase());
        }

        if let Some(ref v) = update.single_series_code {
            let trimmed = v.trim().to_ascii_uppercase();
            if trimmed.is_empty() {
                org.single_series_code = None;
            } else {
                if trimmed.len() > 8
                    || !trimmed
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return Err(DomainError::InvalidSeriesCode(trimmed).into());
                }
                self.ensure_voucher_series(&trimmed, "Tosite")?;
                org.single_series_code = Some(trimmed);
            }
            self.conn.execute(
                "UPDATE organization SET single_series_code = ?1 WHERE id = 1",
                params![org.single_series_code],
            )?;
        }

        self.conn.execute(
            "UPDATE organization SET
                name = ?1,
                business_id = ?2,
                domicile = ?3,
                street_address = ?4,
                postal_code = ?5,
                city = ?6,
                iban = ?7,
                bic = ?8,
                vat_id = ?9,
                vat_registered = ?10,
                email = ?11,
                phone = ?12,
                default_payment_terms_days = ?13,
                default_late_interest_pct = ?14,
                invoice_footer = ?15,
                einvoice_address = ?16,
                einvoice_operator = ?17,
                bank_name = ?18
             WHERE id = 1",
            params![
                org.name,
                org.business_id,
                org.domicile,
                org.street_address,
                org.postal_code,
                org.city,
                org.iban,
                org.bic,
                org.vat_id,
                i32::from(org.vat_registered),
                org.email,
                org.phone,
                org.default_payment_terms_days,
                org.default_late_interest_pct,
                org.invoice_footer,
                org.einvoice_address,
                org.einvoice_operator,
                org.bank_name,
            ],
        )?;

        self.organization()
    }

    /// Insert or update an account in the chart of accounts (e.g. during `.tlk` import or customization).
    pub fn upsert_account(&self, account: &Account) -> Result<(), StorageError> {
        // Not ON CONFLICT: the trigger against replacing accounts would refuse it.
        for sql in [
            "UPDATE accounts SET name = ?2, account_type = ?3, parent_code = ?4, is_heading = ?5,
                 default_vat_code = ?6, report_group = ?7, is_active = ?8 WHERE code = ?1",
            "INSERT INTO accounts (code, name, account_type, parent_code, is_heading, default_vat_code, report_group, is_active)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        ] {
            let saved = self.conn.execute(
                sql,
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
            if saved > 0 {
                break;
            }
        }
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
        let Some(existing) = self.get_account(account.code.trim())? else {
            return Err(DomainError::UnknownAccount(account.code.trim().into()).into());
        };
        let normalized = validate_existing_account(account)?;
        if existing.is_heading && !normalized.is_heading {
            let has_accounts: bool = self.conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM accounts WHERE parent_code = ?1)",
                params![normalized.code],
                |row| row.get(0),
            )?;
            if has_accounts {
                return Err(DomainError::HeadingWithAccounts(normalized.code).into());
            }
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

    /// List all accounts ordered by code, each heading before its group (see
    /// [`sort_chart_of_accounts`]).
    pub fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT code, name, account_type, parent_code, is_heading, default_vat_code, report_group, is_active
             FROM accounts",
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
        sort_chart_of_accounts(&mut out);
        Ok(out)
    }

    /// The codes of the accounts with committed vouchers in any fiscal year. Their type, report group
    /// and heading status can't be changed (`trg_accounts_referenced_no_reclassify`).
    pub fn accounts_with_vouchers(&self) -> Result<Vec<String>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT code FROM accounts
             WHERE EXISTS (SELECT 1 FROM voucher_lines WHERE account_code = accounts.code)
             ORDER BY code",
        )?;
        let codes = stmt.query_map([], |row| row.get(0))?;
        Ok(codes.collect::<Result<_, _>>()?)
    }

    /// List all configured VAT codes.
    pub fn list_vat_codes(&self) -> Result<Vec<VatCode>, StorageError> {
        query_vat_codes(&self.conn)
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

    /// Refuse a date range that is reversed or shares a day with an existing fiscal year.
    fn check_new_fiscal_year_dates(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<(), StorageError> {
        if start_date > end_date {
            return Err(DomainError::InvalidDateRange {
                start_date,
                end_date,
            }
            .into());
        }
        match self
            .list_fiscal_years()?
            .into_iter()
            .find(|fy| fy.start_date <= end_date && fy.end_date >= start_date)
        {
            Some(existing) => Err(StorageError::OverlappingFiscalYear {
                start: start_date,
                end: end_date,
                existing_name: existing.name,
                existing_start: existing.start_date,
                existing_end: existing.end_date,
            }),
            None => Ok(()),
        }
    }

    /// Refuse a fiscal year that would leave days without one: it must start the day after an existing
    /// year ends, or end the day before one starts. A ledger that already has a gap can have it filled
    /// from either end. The years of old books can have gaps, so this is not for importing them.
    fn check_fiscal_year_is_adjacent(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<(), StorageError> {
        let years = self.list_fiscal_years()?;
        if years.iter().any(|fy| {
            fy.end_date.succ_opt() == Some(start_date) || end_date.succ_opt() == Some(fy.start_date)
        }) {
            return Ok(());
        }
        let before = years.iter().filter(|fy| fy.end_date < start_date);
        match (before.max_by_key(|fy| fy.end_date), years.first()) {
            (Some(previous), _) => Err(StorageError::FiscalYearGapAfter {
                name: previous.name.clone(),
                end: previous.end_date,
            }),
            (None, Some(next)) => Err(StorageError::FiscalYearGapBefore {
                name: next.name.clone(),
                start: next.start_date,
            }),
            (None, None) => Ok(()),
        }
    }

    /// The fiscal year that ends the day before `start_date`. Only its closing balances can be the
    /// opening balances of a year that starts then.
    pub fn fiscal_year_before(
        &self,
        start_date: NaiveDate,
    ) -> Result<Option<FiscalYear>, StorageError> {
        Ok(self
            .list_fiscal_years()?
            .into_iter()
            .find(|fy| fy.end_date.succ_opt() == Some(start_date)))
    }

    /// Create an additional fiscal year of at most 18 months. Its dates must not overlap an
    /// existing one or leave a gap, see [`Self::open_new_fiscal_year`].
    pub fn create_fiscal_year(
        &self,
        name: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<FiscalYear, StorageError> {
        FiscalYear::check_length(start_date, end_date)?;
        // Check and insert under one write lock, so another process cannot add a year in between.
        let tx = begin_immediate(&self.conn)?;
        self.check_new_fiscal_year_dates(start_date, end_date)?;
        self.check_fiscal_year_is_adjacent(start_date, end_date)?;
        let fy = self.insert_fiscal_year(name, start_date, end_date)?;
        tx.commit()?;
        Ok(fy)
    }

    /// Import a Tappio fiscal year: the year itself unless one covers its dates, the accounts,
    /// the vouchers and the drafts. All or nothing.
    ///
    /// Everything, including the check for an earlier import, runs under one write lock. So two
    /// imports at the same time cannot both find the year empty, and a failed one leaves no
    /// fiscal year behind, which could not be deleted and would block a corrected import.
    ///
    /// The year may be longer than 18 months: it is what the old books say, and refusing it would
    /// keep the user from them.
    pub fn import_tappio_year(
        &mut self,
        import: TappioYearImport,
        repeated: RepeatedTappioImport,
    ) -> Result<TappioImportOutcome, StorageError> {
        // Reversed dates could otherwise pass as being inside an existing year.
        if import.start_date > import.end_date {
            return Err(DomainError::InvalidDateRange {
                start_date: import.start_date,
                end_date: import.end_date,
            }
            .into());
        }
        let tx = begin_immediate(&self.conn)?;
        let existing = self
            .list_fiscal_years()?
            .into_iter()
            .find(|f| f.start_date <= import.start_date && f.end_date >= import.end_date);
        let mut earlier = None;
        if let Some(fy) = &existing {
            let count = match self.count_tappio_imports(&fy.id)? {
                0 => self.count_possible_openings(&fy.id, &import)?,
                count => count,
            };
            if count > 0 {
                earlier = Some(EarlierTappioImport {
                    fiscal_year_name: fy.name.clone(),
                    count,
                    ledger_state: self.ledger_state()?,
                });
            }
        }
        let allowed = match &repeated {
            RepeatedTappioImport::Refuse => earlier.is_none(),
            RepeatedTappioImport::Allow => true,
            RepeatedTappioImport::AllowAfter { ledger_state } => earlier
                .as_ref()
                .is_some_and(|e| e.ledger_state == *ledger_state),
        };
        if !allowed {
            return Ok(TappioImportOutcome::Refused(earlier));
        }

        let fiscal_year = match existing {
            Some(fy) => fy,
            None => self.insert_fiscal_year(&import.name, import.start_date, import.end_date)?,
        };
        for account in &import.accounts {
            self.upsert_account(account)?;
        }
        let mut voucher_drafts = import.vouchers;
        for draft in &mut voucher_drafts {
            draft.fiscal_year_id = fiscal_year.id.clone();
        }
        let mut vouchers = Vec::with_capacity(voucher_drafts.len());
        for v in self.validate_vouchers_batch(voucher_drafts)? {
            vouchers.push(commit_validated_voucher_in_tx(&tx, v)?);
        }
        let mut drafts = Vec::with_capacity(import.drafts.len());
        for mut input in import.drafts {
            input.fiscal_year_id = fiscal_year.id.clone();
            input.source = Some(TAPPIO_DRAFT_SOURCE.into());
            let normalized = normalize_staged_input(self, input)?;
            drafts.push(insert_staged_voucher_in_tx(&tx, normalized)?);
        }
        tx.commit()?;
        Ok(TappioImportOutcome::Imported {
            fiscal_year,
            vouchers,
            drafts,
        })
    }

    /// Insert a fiscal year after checking its dates, but not its length: unless it comes from old
    /// books, the caller does that with [`FiscalYear::check_length`]. The caller holds the write
    /// lock.
    pub(crate) fn insert_fiscal_year(
        &self,
        name: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<FiscalYear, StorageError> {
        self.check_new_fiscal_year_dates(start_date, end_date)?;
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
        // The database sorts dates as text, which is wrong outside the years 0–9999.
        out.sort_by_key(|fy| fy.start_date);
        Ok(out)
    }

    /// Vouchers that may already hold the opening balances that are about to be imported.
    ///
    /// Versions before 0.11.3 stored an opening voucher whose description was edited without
    /// anything that tells it came from Tappio. It is recognised by the same lines, or, because
    /// the lines could be edited too, as a voucher without a reference on the day of the opening.
    /// That can also be another voucher, but a needless question does less harm than opening
    /// balances booked twice, which are wrong wherever the first ones came from.
    fn count_possible_openings(
        &self,
        fiscal_year_id: &str,
        import: &TappioYearImport,
    ) -> Result<u64, StorageError> {
        fn key<'a>(
            lines: impl Iterator<Item = (&'a str, Side, Decimal)>,
        ) -> Vec<(&'a str, bool, Decimal)> {
            let mut key: Vec<_> = lines.map(|(a, s, d)| (a, s == Side::Debit, d)).collect();
            key.sort();
            key
        }
        let vouchers = import.vouchers.iter().map(|v| (&v.reference, &v.lines));
        let drafts = import.drafts.iter().map(|d| (&d.reference, &d.lines));
        let Some((_, lines)) = vouchers.chain(drafts).find(|(r, lines)| {
            r.as_deref().map(str::trim) == Some("TLK-AVAUS") && !lines.is_empty()
        }) else {
            return Ok(0);
        };
        // The import itself trims the codes later.
        let opening = key(lines
            .iter()
            .map(|l| (l.account_code.trim(), l.side, l.amount)));
        let same = self
            .list_vouchers(fiscal_year_id, None, None)?
            .iter()
            .filter(|v| {
                let unmarked = v.reference.as_deref().unwrap_or("").trim().is_empty()
                    && v.corrects_voucher_id.is_none()
                    && !v.lines.is_empty();
                (unmarked && v.entry_date == import.start_date)
                    || key(v
                        .lines
                        .iter()
                        .map(|l| (l.account_code.as_str(), l.side, l.amount)))
                        == opening
            })
            .count();
        Ok(same as u64)
    }

    /// SHA-256 over the ids of all fiscal years, vouchers and drafts, their receipts, when each
    /// draft was last changed, year dates, locks, whose ledger it is, the series mode and the
    /// chart of accounts. Ids are random, so two ledgers share a state only if one is an
    /// unchanged copy.
    fn ledger_state(&self) -> Result<String, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT 'o', '', json_array(name, business_id, domicile, vat_id, single_series_code)
                 FROM organization
             UNION ALL SELECT 'y', id, json_array(start_date, end_date, status) FROM fiscal_years
             UNION ALL SELECT 'p', id, json_array(start_date, end_date, status) FROM vat_periods
             UNION ALL SELECT 'v', id, '' FROM vouchers
             UNION ALL SELECT 'd', id, updated_at FROM staged_vouchers
             UNION ALL SELECT 'r', id, staged_voucher_id FROM staged_voucher_receipts
             UNION ALL SELECT 's', json_array(voucher_id, receipt_id), '' FROM voucher_receipts
             UNION ALL SELECT 'a', code, json_array(name, account_type, parent_code, is_heading,
                 default_vat_code, report_group, is_active) FROM accounts
             ORDER BY 1, 2",
        )?;
        let mut rows = stmt.query([])?;
        let mut hasher = Sha256::new();
        while let Some(row) = rows.next()? {
            for i in 0..3 {
                let value: String = row.get(i)?;
                hasher.update((value.len() as u64).to_le_bytes());
                hasher.update(value);
            }
        }
        Ok(hex::encode(hasher.finalize()))
    }

    /// How many vouchers and pending drafts earlier Tappio imports left in a fiscal year.
    ///
    /// The importers give every voucher a reference that starts with `TLK-`. Older versions gave
    /// the opening voucher none, only the description `Tilikauden avaus (…)`. A draft can lose
    /// its reference when it is edited, so vouchers are also found through the draft they came
    /// from. Unlike a file hash, this also finds imports by older versions and files saved again
    /// in Tappio.
    fn count_tappio_imports(&self, fiscal_year_id: &str) -> Result<u64, StorageError> {
        let count: i64 = self.conn.query_row(
            "SELECT
                (SELECT COUNT(*) FROM vouchers
                 WHERE fiscal_year_id = ?1
                   AND (reference GLOB 'TLK-[0-9]*'
                        OR reference = 'TLK-AVAUS'
                        OR (reference IS NULL AND description GLOB 'Tilikauden avaus (*')
                        OR id IN (SELECT committed_voucher_id FROM staged_vouchers
                                  WHERE status = 'committed' AND source = 'tappio-tlk')))
              + (SELECT COUNT(*) FROM staged_vouchers
                 WHERE fiscal_year_id = ?1 AND status = 'pending' AND source = 'tappio-tlk')",
            [fiscal_year_id],
            |r| r.get(0),
        )?;
        Ok(count as u64)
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
            None => Err(StorageError::NotFound(format!("Tilikautta '{id}'"))),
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
                "Tilikautta '{fiscal_year_id}'"
            )));
        }
        self.get_fiscal_year(fiscal_year_id)
    }

    /// Open a new fiscal year (*Uuden tilikauden aloitus*) and optionally carry forward closing
    /// balance-sheet balances plus the previous period's net profit/loss as an opening voucher
    /// (in the ledger's single series, or `TP` in a multi-series ledger).
    ///
    /// The year must start the day after an existing one ends, or end the day before one starts.
    /// Balances are carried forward only from the year that ends the day before it starts.
    pub fn open_new_fiscal_year(
        &mut self,
        params: OpenNewFiscalYearParams,
    ) -> Result<OpenedFiscalYear, StorageError> {
        self.open_fiscal_year(params, false)
    }

    /// With `like_older_versions`, which only the tests use, the year may leave a gap and get its
    /// balances from any year. Ledgers in use have such years.
    pub(crate) fn open_fiscal_year(
        &mut self,
        params: OpenNewFiscalYearParams,
        like_older_versions: bool,
    ) -> Result<OpenedFiscalYear, StorageError> {
        FiscalYear::check_length(params.start_date, params.end_date)?;
        // The year and its opening voucher are written together or not at all: a year left without
        // its opening balances could not be deleted and would block a retry with the same dates.
        let tx = begin_immediate(&self.conn)?;
        self.check_new_fiscal_year_dates(params.start_date, params.end_date)?;
        if !like_older_versions {
            self.check_fiscal_year_is_adjacent(params.start_date, params.end_date)?;
        }

        let mut opening_lines: Vec<kirja_core::VoucherLineDraft> = Vec::new();
        let mut opening_text: Option<String> = None;
        let mut retained_earnings_account: Option<Account> = None;

        if let Some(ref prev_fy_id) = params.carry_forward_from_fy_id {
            let prev_fy = self.get_fiscal_year(prev_fy_id)?;
            if !like_older_versions && prev_fy.end_date.succ_opt() != Some(params.start_date) {
                return Err(StorageError::BalancesFromOtherYear {
                    name: prev_fy.name,
                    end: prev_fy.end_date,
                    start: params.start_date,
                });
            }
            opening_text = Some(opening_description(&prev_fy, &self.list_fiscal_years()?));

            let accounts_vec = self.list_accounts()?;
            let types: HashMap<&str, AccountType> = accounts_vec
                .iter()
                .map(|a| (a.code.as_str(), a.account_type))
                .collect();
            let mut closing = ClosingBalances::default();
            for v in &self.list_vouchers(prev_fy_id, None, None)? {
                for l in &v.lines {
                    closing.add(&types, &l.account_code, l.side, l.amount)?;
                }
            }
            for (code, balance) in &closing.accounts {
                if balance.is_sign_negative() {
                    opening_lines.push(kirja_core::VoucherLineDraft::debit(code, balance.abs()));
                } else if !balance.is_zero() {
                    opening_lines.push(kirja_core::VoucherLineDraft::credit(code, *balance));
                }
            }

            let prior_net_profit = closing.result;
            if !prior_net_profit.is_zero() {
                let re_acc = resolve_retained_earnings_account(
                    &accounts_vec,
                    &params.retained_earnings_account,
                )?;
                let line = if prior_net_profit.is_sign_positive() {
                    kirja_core::VoucherLineDraft::credit(&re_acc.code, prior_net_profit)
                        .with_description(format!("{RESULT_LINE_DESCRIPTION}voitto"))
                } else {
                    kirja_core::VoucherLineDraft::debit(&re_acc.code, prior_net_profit.abs())
                        .with_description(format!("{RESULT_LINE_DESCRIPTION}tappio"))
                };
                opening_lines.push(line);
                retained_earnings_account = Some(re_acc);
            }
        }

        let new_fy = self.insert_fiscal_year(&params.name, params.start_date, params.end_date)?;

        let opening_voucher = if opening_lines.len() >= 2 {
            let opening_series = self.default_series("TP")?;
            self.ensure_voucher_series(&opening_series, "Tilinpäätöstosite")?;
            let desc = opening_text.unwrap_or_else(|| "Tilinavaus".into());
            let draft = self.validate_voucher_draft_internal(&VoucherDraft {
                fiscal_year_id: new_fy.id.clone(),
                series_code: opening_series,
                entry_date: new_fy.start_date,
                description: desc,
                reference: None,
                corrects_voucher_id: None,
                lines: opening_lines,
            })?;
            Some(commit_validated_voucher_in_tx(&tx, draft)?)
        } else {
            None
        };
        tx.commit()?;

        Ok(OpenedFiscalYear {
            fiscal_year: new_fy,
            opening_voucher,
            retained_earnings_account,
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

    /// Irreversibly lock a VAT reporting period (*ALV-kauden lukitus*) without saving the VAT to pay.
    /// Users lock it with `kirja_reports::lock_vat_period`, which saves it.
    pub fn lock_vat_period(
        &self,
        fiscal_year_id: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<PeriodLock, StorageError> {
        self.lock_vat_period_with(fiscal_year_id, start_date, end_date, |_| Ok(None))
    }

    /// Lock a VAT period with the VAT to pay that `net_vat_payable` returns. It is called under the
    /// write lock, so that no other program can book into the period between the calculation and the
    /// lock. If it fails, nothing is locked.
    pub fn lock_vat_period_with<E: From<StorageError>>(
        &self,
        fiscal_year_id: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
        net_vat_payable: impl FnOnce(&Self) -> Result<Option<Decimal>, E>,
    ) -> Result<PeriodLock, E> {
        let tx = begin_immediate(&self.conn)?;
        self.check_vat_period_to_lock(fiscal_year_id, start_date, end_date)?;
        let net_vat_payable = net_vat_payable(self)?;
        let lock =
            insert_vat_period_lock(&tx, fiscal_year_id, start_date, end_date, net_vat_payable)?;
        tx.commit().map_err(StorageError::from)?;
        Ok(lock)
    }

    fn check_vat_period_to_lock(
        &self,
        fiscal_year_id: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<(), StorageError> {
        self.get_fiscal_year(fiscal_year_id)?
            .report_period(Some(start_date), Some(end_date))?;
        let existing = self.list_vat_periods(fiscal_year_id)?;
        for p in &existing {
            if p.status == PeriodStatus::Locked
                && start_date <= p.end_date
                && end_date >= p.start_date
            {
                return Err(StorageError::OverlappingVatPeriod {
                    start: p.start_date,
                    end: p.end_date,
                });
            }
        }
        Ok(())
    }

    /// Validate a voucher draft against all Kirjanpitolaki invariants without modifying the ledger.
    pub fn validate_voucher_draft(&self, draft: &VoucherDraft) -> Result<(), StorageError> {
        let _ = self.validate_voucher_draft_internal(draft)?;
        Ok(())
    }

    /// What the user should know about the VAT of `draft` before booking it. It can be booked anyway.
    /// `staged_id` is its stored draft, if it has one: that may be the sale of an invoice.
    pub fn vat_warnings(
        &self,
        draft: &VoucherDraft,
        staged_id: Option<&str>,
    ) -> Result<Vec<VatWarning>, StorageError> {
        // An unknown voucher is refused when the draft is validated.
        let corrected = match draft
            .corrects_voucher_id
            .as_deref()
            .map(|id| self.get_voucher(id))
        {
            None | Some(Err(StorageError::NotFound(_))) => None,
            Some(voucher) => Some(voucher?),
        };
        let invoice = match staged_id {
            Some(id) if self.has_table("invoices")? => self
                .conn
                .query_row(
                    "SELECT id FROM invoices WHERE staged_voucher_id = ?1",
                    [id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .map(|id| self.get_invoice(&id))
                .transpose()?,
            _ => None,
        };
        Ok(
            VatChecker::new(self.list_accounts()?, self.list_vat_codes()?).warnings(
                draft,
                corrected.as_ref(),
                invoice.as_ref(),
            ),
        )
    }

    /// The VAT code to suggest for a line on `account_code`: the default of the account, with the
    /// rate that was in force on `date`. `None` if the organization is not registered for VAT.
    pub fn suggested_vat_code(
        &self,
        account_code: &str,
        date: NaiveDate,
    ) -> Result<Option<VatCode>, StorageError> {
        if !self.organization()?.vat_registered {
            return Ok(None);
        }
        let Some(default) = self
            .get_account(account_code)?
            .filter(|a| a.is_active && !a.is_heading)
            .and_then(|a| a.default_vat_code)
        else {
            return Ok(None);
        };
        Ok(vat_code_on_date(&self.list_vat_codes()?, &default, date).cloned())
    }

    /// The VAT account lines that `line` needs, see [`VatChecker::post_vat`]. Refused if they can't
    /// be booked.
    pub fn post_vat(
        &self,
        line: VatLine<'_>,
        others: &[VatLine<'_>],
        includes_vat: bool,
    ) -> Result<VatPosting, StorageError> {
        let posting = VatChecker::new(self.list_accounts()?, self.list_vat_codes()?).post_vat(
            line,
            others,
            includes_vat,
        )?;
        for l in &posting.vat_lines {
            let account = self
                .get_account(&l.account_code)?
                .ok_or_else(|| DomainError::UnknownAccount(l.account_code.clone()))?;
            if account.is_heading {
                return Err(DomainError::HeadingAccountNotPostable(account.code).into());
            }
            if !account.is_active {
                return Err(DomainError::InactiveAccount(account.code).into());
            }
        }
        Ok(posting)
    }

    /// Like [`Self::vat_warnings`], for a stored draft.
    pub fn staged_vat_warnings(
        &self,
        draft: &StagedVoucher,
    ) -> Result<Vec<VatWarning>, StorageError> {
        self.vat_warnings(&draft.to_voucher_draft(), Some(&draft.id))
    }

    /// Like [`Self::vat_warnings`], for the rows of a bank statement: the row number, its voucher
    /// and the invoice it pays. Every warning names its row.
    pub fn statement_vat_warnings(
        &self,
        rows: impl IntoIterator<Item = (usize, VoucherDraft, Option<String>)>,
    ) -> Result<Vec<String>, StorageError> {
        let checker = VatChecker::new(self.list_accounts()?, self.list_vat_codes()?);
        let mut warnings = Vec::new();
        for (row, draft, invoice_id) in rows {
            // An unknown invoice is refused when the row is booked.
            let invoice = match invoice_id.map(|id| self.get_invoice(&id)) {
                None | Some(Err(StorageError::NotFound(_))) => None,
                Some(invoice) => Some(invoice?),
            };
            let found = checker.warnings(&draft, None, invoice.as_ref());
            warnings.extend(found.iter().map(|w| format!("Rivi {row}: {w}")));
        }
        Ok(warnings)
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
        if let Some(code) = self.single_series_code()? {
            ensure_series_allowed(&v.series_code, &code)?;
        }

        let series_exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM voucher_series WHERE code = ?1)",
            [&v.series_code],
            |r| r.get(0),
        )?;
        if !series_exists {
            return Err(StorageError::UnknownSeries(v.series_code));
        }

        check_correction(&self.conn, &v)?;

        Ok(v)
    }

    /// Refuse a date on which no voucher can be booked: the fiscal year is locked or doesn't have the
    /// date, or the date is in a locked VAT period.
    fn check_date_is_open(
        &self,
        fiscal_year_id: &str,
        entry_date: NaiveDate,
    ) -> Result<(), StorageError> {
        let fy = self.get_fiscal_year(fiscal_year_id)?;
        if fy.status != PeriodStatus::Open {
            return Err(DomainError::ClosedFiscalYear { name: fy.name }.into());
        }
        if !(fy.start_date..=fy.end_date).contains(&entry_date) {
            return Err(DomainError::DateOutsideFiscalYear {
                entry_date,
                start_date: fy.start_date,
                end_date: fy.end_date,
            }
            .into());
        }
        let periods = self.list_vat_periods(fiscal_year_id)?;
        let locked = periods.iter().find(|p| {
            p.status == PeriodStatus::Locked && (p.start_date..=p.end_date).contains(&entry_date)
        });
        match locked {
            Some(p) => Err(DomainError::DateInLockedVatPeriod {
                entry_date,
                period_start: p.start_date,
                period_end: p.end_date,
            }
            .into()),
            None => Ok(()),
        }
    }

    /// Atomically validate and commit a voucher (*tosite*) with gapless monotonic numbering.
    pub fn commit_voucher(&mut self, draft: VoucherDraft) -> Result<Voucher, StorageError> {
        let (voucher, _) = self.commit_voucher_with_receipts(draft, &[])?;
        Ok(voucher)
    }

    /// Atomically validate and commit multiple vouchers inside a single `BEGIN IMMEDIATE`
    /// SQLite transaction. All drafts are validated upfront before any row is inserted so a
    /// validation failure leaves the ledger completely untouched.
    pub fn commit_vouchers_batch(
        &mut self,
        drafts: Vec<VoucherDraft>,
    ) -> Result<Vec<Voucher>, StorageError> {
        if drafts.is_empty() {
            return Ok(Vec::new());
        }
        let validated = self.validate_vouchers_batch(drafts)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut committed = Vec::with_capacity(validated.len());
        for v in validated {
            committed.push(commit_validated_voucher_in_tx(&tx, v)?);
        }
        tx.commit()?;
        Ok(committed)
    }

    /// Commit the vouchers of a bank statement and settle the invoices and payroll liabilities they
    /// pay, all in one `BEGIN IMMEDIATE` transaction. If anything is no longer open, for example
    /// because another process booked it, nothing is written.
    ///
    /// Transactions that look already booked are never booked without asking the user: if `choice` has
    /// no answer, or there are others than the user saw, nothing is written and they are returned.
    /// If one that `items` were made with no longer looks booked, nothing is written either: such
    /// rows are left out of the matching with invoices and payroll, so `items` must be made again.
    /// The same goes for skipping one that was not marked when `items` were made.
    /// They are looked for inside the transaction, so another program can't change them in between.
    pub fn commit_statement_vouchers(
        &mut self,
        items: Vec<StatementVoucher>,
        choice: &DuplicateChoice,
    ) -> Result<StatementOutcome, StorageError> {
        self.commit_statement_vouchers_if_unchanged(items, choice, None)
    }

    /// A number that is another one after another connection has written to the ledger.
    pub fn data_version(&self) -> Result<i64, StorageError> {
        Ok(self
            .conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    /// Like [`Self::commit_statement_vouchers`], but refused if the ledger is no longer at
    /// `seen_version`, the [`Self::data_version`] that the items were checked with.
    pub fn commit_statement_vouchers_if_unchanged(
        &mut self,
        mut items: Vec<StatementVoucher>,
        choice: &DuplicateChoice,
        seen_version: Option<i64>,
    ) -> Result<StatementOutcome, StorageError> {
        let tx = begin_immediate(&self.conn)?;
        if seen_version.is_some_and(|seen| self.data_version().ok() != Some(seen)) {
            return Err(StorageError::LedgerChangedMeanwhile);
        }
        let mut row_items = Vec::with_capacity(items.len());
        let mut rows = Vec::with_capacity(items.len());
        for (i, row) in items.iter().enumerate() {
            if let Some(row) = &row.bank_row {
                row_items.push(i);
                rows.push(row.clone());
            }
        }
        let mut duplicates = self.possible_duplicates(&rows)?;
        for d in &mut duplicates {
            d.index = row_items[d.index];
        }
        let marked: std::collections::HashSet<usize> = duplicates.iter().map(|d| d.index).collect();
        if choice.seen.iter().any(|s| !marked.contains(&s.index)) {
            return Ok(StatementOutcome::DuplicatesGone);
        }
        let is_approved = match choice.action {
            DuplicateAction::Ask => duplicates.is_empty(),
            DuplicateAction::Skip | DuplicateAction::Book => choice.seen == duplicates,
        };
        if !is_approved {
            return Ok(StatementOutcome::PossibleDuplicates(duplicates));
        }

        if choice.action == DuplicateAction::Skip
            && marked.iter().any(|i| !choice.left_out.contains(i))
        {
            return Ok(StatementOutcome::SkippedWasMatched);
        }

        let mut positions: Vec<usize> = (0..items.len()).collect();
        let mut skipped = Vec::new();
        if choice.action == DuplicateAction::Skip {
            positions.retain(|i| !marked.contains(i));
            let mut i = 0;
            items.retain(|_| {
                i += 1;
                !marked.contains(&(i - 1))
            });
            skipped = duplicates;
        }

        self.check_payroll_matches(&items)?;
        let (drafts, invoices): (Vec<_>, Vec<_>) = items
            .into_iter()
            .map(|i| {
                (
                    i.draft,
                    i.invoice.map(|inv| (inv, i.bank_row.map(|r| r.amount))),
                )
            })
            .unzip();
        let mut committed = Vec::with_capacity(drafts.len());
        let validated = self.validate_vouchers_batch(drafts).map_err(|e| match e {
            // Name the item by its place in the whole statement.
            StorageError::BatchVoucherValidation {
                index,
                label,
                source,
            } => StorageError::BatchVoucherValidation {
                index: positions[index - 1] + 1,
                label,
                source,
            },
            e => e,
        })?;
        // As they were when the statement was read: partial payments in the same statement are not in
        // the open amount that a payment was matched with.
        let mut unpaid: HashMap<String, Invoice> = HashMap::new();
        for (invoice, _) in invoices.iter().flatten().filter(|(i, _)| !i.is_partial) {
            unpaid.insert(invoice.id.clone(), load_invoice(&tx, &invoice.id)?);
        }
        for (draft, invoice) in validated.into_iter().zip(invoices) {
            let voucher = commit_validated_voucher_in_tx(&tx, draft)?;
            if let Some((invoice, _)) = invoice.as_ref().filter(|(i, _)| i.is_partial) {
                let lines: Vec<_> = voucher.lines.iter().map(PostedLine::from).collect();
                check_partial_payment(&tx, &load_invoice(&tx, &invoice.id)?, &lines)?;
            } else if let Some((invoice, paid)) = invoice {
                let before = match unpaid.remove(&invoice.id) {
                    Some(inv) => inv,
                    // Already paid by an earlier row.
                    None => load_invoice(&tx, &invoice.id)?,
                };
                let date = voucher.entry_date;
                settle_invoice_in_tx(&tx, &before, date, Some(&voucher), paid)?;
                check_payment_basis(&before, &invoice)?;
            }
            committed.push(voucher);
        }
        tx.commit()?;
        Ok(StatementOutcome::Committed {
            vouchers: committed,
            skipped,
        })
    }

    /// The bank transactions in `rows` that a committed voucher of any fiscal year may already
    /// have booked. Vouchers cancelled by a full reversal don't count.
    pub fn possible_duplicates(
        &self,
        rows: &[StatementRow],
    ) -> Result<Vec<PossibleDuplicate>, StorageError> {
        let mut wanted: HashMap<&str, std::collections::HashSet<(NaiveDate, Decimal)>> =
            HashMap::new();
        for r in rows {
            wanted
                .entry(&r.bank_account)
                .or_default()
                .insert((r.date, r.amount));
        }
        let mut booked = Vec::new();
        for (account, wanted) in wanted {
            booked.extend(booked_transactions(&self.conn, account, &wanted)?);
        }
        if !booked.is_empty() {
            let cancelled = cancelled_vouchers(&self.conn)?;
            booked.retain(|b| !cancelled.contains(&b.voucher_id));
            let invoiced = invoice_reference_keys(&self.conn)?;
            for b in &mut booked {
                let keys = canonical_reference_keys(b.reference.as_deref().unwrap_or_default());
                b.is_payment_reference_known = keys.iter().any(|k| invoiced.contains(k));
            }
        }
        Ok(find_possible_duplicates(rows, &booked))
    }

    /// Check that booking `items` settles the payroll vouchers they were matched to. The payments
    /// are applied after the committed ones and in date order, like in the preview. Other items of
    /// the batch can pay the same accounts.
    fn check_payroll_matches(&self, items: &[StatementVoucher]) -> Result<(), StorageError> {
        if items.iter().all(|i| i.payroll.is_none()) {
            return Ok(());
        }
        let mut payables = self.payroll_payables()?;
        let mut order: Vec<&StatementVoucher> = items.iter().collect();
        order.sort_by_key(|i| i.draft.entry_date);
        for item in order {
            let date = item.draft.entry_date;
            if let Some(m) = &item.payroll {
                if !payables.take(m, date) {
                    return Err(StorageError::PayrollAlreadySettled(
                        m.voucher_number.clone(),
                    ));
                }
            } else {
                let debits: Vec<_> = item
                    .draft
                    .lines
                    .iter()
                    .filter(|l| l.side == Side::Debit)
                    .map(|l| (l.account_code.as_str(), l.amount))
                    .collect();
                payables.settle_debits(date, &debits);
            }
        }
        Ok(())
    }

    /// Validate every draft before any of them is written.
    fn validate_vouchers_batch(
        &self,
        drafts: Vec<VoucherDraft>,
    ) -> Result<Vec<VoucherDraft>, StorageError> {
        let mut validator = DraftValidator::new(self)?;
        let mut validated = Vec::with_capacity(drafts.len());
        for (idx, draft) in drafts.into_iter().enumerate() {
            let label = match &draft.reference {
                Some(r) if !r.trim().is_empty() => format!("{r}, {}", draft.entry_date),
                _ => format!("{} '{}'", draft.entry_date, draft.description),
            };
            let draft =
                validator
                    .validate(draft)
                    .map_err(|err| StorageError::BatchVoucherValidation {
                        index: idx + 1,
                        label,
                        source: Box::new(err),
                    })?;
            validated.push(draft);
        }
        Ok(validated)
    }

    /// Why each of `items` can't be booked, or `None` if it can, for the preview of a bank
    /// statement. These are the checks that [`Self::commit_statement_vouchers`] makes, and it makes
    /// them again. An item that is already an error keeps that as its reason. Payroll matches are
    /// not checked, because a preview has just made them.
    pub fn statement_issues<E: std::fmt::Display>(
        &self,
        items: &[Result<StatementVoucher, E>],
    ) -> Result<Vec<Option<String>>, StorageError> {
        let mut validator = DraftValidator::new(self)?;
        items
            .iter()
            .map(|item| {
                let item = match item {
                    Ok(item) => item,
                    Err(e) => return Ok(Some(e.to_string())),
                };
                let checked = validator
                    .validate(item.draft.clone())
                    .and_then(|draft| match &item.invoice {
                        Some(invoice) => {
                            let paid = item.bank_row.as_ref().map(|r| r.amount);
                            let inv = load_invoice(&self.conn, &invoice.id)?;
                            let lines: Vec<_> = draft.lines.iter().map(PostedLine::from).collect();
                            if invoice.is_partial {
                                return check_partial_payment(&self.conn, &inv, &lines);
                            }
                            check_invoice_payment(&self.conn, &inv, Some(lines), paid)?;
                            check_payment_basis(&inv, invoice)
                        }
                        None => Ok(()),
                    });
                match checked {
                    Ok(()) => Ok(None),
                    // The ledger can't be read, which says nothing about the item.
                    Err(e @ (StorageError::Sqlite(_) | StorageError::CorruptedData(_))) => Err(e),
                    Err(e) => Ok(Some(e.to_string())),
                }
            })
            .collect()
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
            check_receipt_filename(filename)?;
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

    /// Build and commit an explicit reversing *korjaustosite* for `voucher_id` on `reversal_date`.
    ///
    /// The correcting voucher goes to the open fiscal year that contains the date, and gets the
    /// next number there. That need not be the original's fiscal year, which may be locked.
    /// Refused if the voucher has already been reversed or is dated after `reversal_date`.
    pub fn reverse_voucher(
        &mut self,
        voucher_id: &str,
        reversal_date: NaiveDate,
        series_code: Option<&str>,
        custom_description: Option<String>,
    ) -> Result<Voucher, StorageError> {
        let (voucher, _) = self.reverse_voucher_with_changes(
            voucher_id,
            reversal_date,
            series_code,
            custom_description,
        )?;
        Ok(voucher)
    }

    /// Like [`Self::reverse_voucher`], and tells which invoices the reversal opened again or made
    /// paid again. They are looked up under the write lock, so another program can't change them in
    /// between.
    pub fn reverse_voucher_with_changes(
        &mut self,
        voucher_id: &str,
        reversal_date: NaiveDate,
        series_code: Option<&str>,
        custom_description: Option<String>,
    ) -> Result<(Voucher, Vec<ReversalInvoiceChange>), StorageError> {
        let tx = begin_immediate(&self.conn)?;
        let original = self.get_voucher(voucher_id)?;
        let default_series = self.default_series("KO")?;
        let series = series_code.unwrap_or(&default_series);
        let mut draft = original.build_reversal_draft(reversal_date, series, custom_description);
        let year = open_year_for_reversal(
            &self.years_with_vat_periods()?,
            &original.fiscal_year_id,
            reversal_date,
        );
        draft.fiscal_year_id = match year {
            Ok(id) => id,
            Err(locked) => {
                // No other date helps a voucher that is already reversed, so say that instead.
                check_correction(&self.conn, &draft)?;
                return Err(locked);
            }
        };
        let validated = self.validate_voucher_draft_internal(&draft)?;
        let invoices = self.invoices_changed_by_reversal(voucher_id)?;
        let voucher = commit_validated_voucher_in_tx(&tx, validated)?;
        tx.commit()?;
        Ok((voucher, invoices))
    }

    /// The date to suggest for reversing `voucher_id`: its own date if that is open, otherwise the
    /// first later date in an open fiscal year and outside its locked VAT periods.
    ///
    /// Fails if the voucher has already been reversed.
    pub fn suggest_reversal_date(
        &self,
        voucher_id: &str,
    ) -> Result<ReversalDateSuggestion, StorageError> {
        let original = self.get_voucher(voucher_id)?;
        let own_date = original.entry_date;
        check_correction(
            &self.conn,
            &original.build_reversal_draft(own_date, "KO", None),
        )?;
        let invoices = self.invoices_changed_by_reversal(voucher_id)?;
        let years = self.years_with_vat_periods()?;
        let year_id = &original.fiscal_year_id;
        let Err(reason) = open_year_for_reversal(&years, year_id, own_date) else {
            return Ok(ReversalDateSuggestion {
                date: Some(own_date),
                reason: None,
                invoices,
            });
        };
        // A date can become open only where a fiscal year starts, a locked VAT period has ended or,
        // when fiscal years overlap, the original's own year has ended.
        let mut candidates: Vec<NaiveDate> = years
            .iter()
            .flat_map(|(fy, periods)| {
                periods
                    .iter()
                    .filter_map(|p| p.end_date.succ_opt())
                    .chain([fy.start_date])
                    .chain(fy.end_date.succ_opt())
            })
            .filter(|d| *d > own_date)
            .collect();
        candidates.sort_unstable();
        Ok(ReversalDateSuggestion {
            date: candidates
                .into_iter()
                .find(|d| open_year_for_reversal(&years, year_id, *d).is_ok()),
            reason: Some(reason.to_string()),
            invoices,
        })
    }

    /// The invoices whose status a full reversal of the voucher `voucher_id` would change.
    pub fn invoices_changed_by_reversal(
        &self,
        voucher_id: &str,
    ) -> Result<Vec<ReversalInvoiceChange>, StorageError> {
        let invoices = invoices_after_reversal(&self.conn, voucher_id, true)?;
        Ok(invoices
            .into_iter()
            .filter(|(before, after)| before.status != after.status)
            .map(|(_, after)| ReversalInvoiceChange {
                invoice_number: after.invoice_number,
                status: after.status,
            })
            .collect())
    }

    /// The invoices whose status booking `draft` would change, because it fully reverses a payment
    /// or an earlier reversal of one.
    pub fn invoices_changed_by_draft(
        &self,
        draft: &StagedVoucher,
    ) -> Result<Vec<ReversalInvoiceChange>, StorageError> {
        let Some(corrected) = draft.corrects_voucher_id.as_deref() else {
            return Ok(Vec::new());
        };
        let original = posting_lines(&self.conn, corrected)?;
        let lines = draft.lines.iter();
        let lines = lines.map(|l| (l.account_code.as_str(), l.side, l.amount));
        if !lines_reverse(lines, borrow_lines(&original)) {
            return Ok(Vec::new());
        }
        self.invoices_changed_by_reversal(corrected)
    }

    fn years_with_vat_periods(&self) -> Result<Vec<(FiscalYear, Vec<PeriodLock>)>, StorageError> {
        self.list_fiscal_years()?
            .into_iter()
            .map(|fy| {
                let periods = self.list_vat_periods(&fy.id)?;
                Ok((fy, periods))
            })
            .collect()
    }

    /// The full ID of the voucher that a user names by its ID, by the start of the ID as
    /// `kirja voucher list` shows it, or by its number such as `MU-0004`. Numbers start again every
    /// fiscal year, so one that fits several vouchers is refused, and so is any other doubt.
    pub fn find_voucher_id(&self, given: &str) -> Result<String, StorageError> {
        let given = given.trim();
        // "v-" and the first 8 characters of the UUID: shorter ones are more likely a mistake.
        let prefix = Some(given).filter(|s| s.len() >= 10);
        let number = given
            .rsplit_once('-')
            .and_then(|(series, number)| Some((series, number.parse::<u32>().ok()?)));
        let mut stmt = self.conn.prepare(
            "SELECT v.id, v.series_code, v.voucher_number, v.entry_date, v.description, f.name
             FROM vouchers v JOIN fiscal_years f ON f.id = v.fiscal_year_id
             WHERE v.id = ?1 OR substr(v.id, 1, length(?2)) = ?2
                OR (v.series_code = ?3 COLLATE NOCASE AND v.voucher_number = ?4)
             ORDER BY v.entry_date, v.id LIMIT 10",
        )?;
        let (series, number) = number.unzip();
        let found = stmt
            .query_map(params![given, prefix, series, number], |r| {
                let id: String = r.get(0)?;
                let (series, number): (String, i64) = (r.get(1)?, r.get(2)?);
                let (date, description, year): (String, String, String) =
                    (r.get(3)?, r.get(4)?, r.get(5)?);
                let text = format!("  {id}  {series}-{number:04} {date} {description} ({year})");
                Ok((id, text))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        match found.as_slice() {
            [] => Err(StorageError::NotFound(format!("Tositetta '{given}'"))),
            [(id, _)] => Ok(id.clone()),
            _ if found.iter().any(|(id, _)| id == given) => Ok(given.to_string()),
            _ => Err(StorageError::AmbiguousVoucher {
                given: given.to_string(),
                matches: found.into_iter().map(|(_, text)| text).collect(),
            }),
        }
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
            return Err(StorageError::NotFound(format!("Tositetta '{voucher_id}'")));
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

    /// Run several reads on one state of the ledger, also when another program writes to it
    /// between them.
    pub fn read_snapshot<T, E: From<StorageError>>(
        &self,
        read: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        // Rolled back when dropped: nothing is written.
        let _tx = self
            .conn
            .unchecked_transaction()
            .map_err(StorageError::from)?;
        read()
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

    /// The vouchers of the fiscal year of `date` and the one before it, for suggesting how a new
    /// purchase is booked. Vouchers that any later one corrects are left out.
    pub fn list_recent_vouchers(&self, date: NaiveDate) -> Result<Vec<Voucher>, StorageError> {
        let mut vouchers = Vec::new();
        let years = self.list_fiscal_years()?;
        for fy in years.iter().rev().filter(|f| f.start_date <= date).take(2) {
            vouchers.extend(self.list_vouchers(&fy.id, None, None)?);
        }
        let corrected = self
            .conn
            .prepare(
                "SELECT corrects_voucher_id FROM vouchers WHERE corrects_voucher_id IS NOT NULL",
            )?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<HashSet<_>, _>>()?;
        vouchers.retain(|v| !corrected.contains(&v.id));
        Ok(vouchers)
    }

    /// Sort vouchers in the order they were booked. The dates and times don't tell it: a voucher can
    /// be booked for an earlier date, and the clock of the computer can be set back.
    ///
    /// Vouchers are never deleted, so a new one always gets the largest rowid. `VACUUM` may give new
    /// rowids, but keeps their order.
    pub fn sort_by_booking_order(&self, vouchers: &mut [Voucher]) -> Result<(), StorageError> {
        let order = self
            .conn
            .prepare("SELECT id FROM vouchers ORDER BY rowid")?
            .query_map([], |r| r.get::<_, String>(0))?
            .enumerate()
            .map(|(i, id)| Ok((id?, i)))
            .collect::<Result<HashMap<_, _>, StorageError>>()?;
        vouchers.sort_by_key(|v| order.get(&v.id).copied());
        Ok(())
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
        check_receipt_filename(filename)?;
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
        let meta_row = self
            .conn
            .query_row(
                "SELECT id, filename, mime_type, sha256_hex, byte_size, length(content), uploaded_at
                 FROM receipts WHERE id = ?1",
                [receipt_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;

        let Some((id, filename, mime_type, sha256_hex, byte_size, actual_len, uploaded_s)) =
            meta_row
        else {
            return Err(StorageError::NotFound(format!("Kuittia '{receipt_id}'")));
        };

        if actual_len < 0 || actual_len as usize > MAX_RECEIPT_BYTES {
            return Err(StorageError::CorruptedData(format!(
                "receipt '{id}' content exceeds maximum allowed size ({actual_len} bytes > {MAX_RECEIPT_BYTES} bytes)"
            )));
        }

        let content: Vec<u8> =
            self.conn
                .query_row("SELECT content FROM receipts WHERE id = ?1", [&id], |r| {
                    r.get(0)
                })?;

        let computed = compute_sha256_hex(&content);
        if computed != sha256_hex {
            return Err(StorageError::ReceiptHashMismatch {
                filename,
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
        self.create_staged_voucher_with_receipts(input, &[])
    }

    /// Like [`Self::create_staged_voucher`], with receipts: all or nothing.
    pub fn create_staged_voucher_with_receipts(
        &mut self,
        input: StagedVoucherInput,
        receipts: &[(String, ReceiptMimeType, Vec<u8>)],
    ) -> Result<StagedVoucher, StorageError> {
        let normalized = normalize_staged_input(self, input)?;
        ensure_source_not_reserved(normalized.source.as_deref())?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let draft = insert_staged_voucher_in_tx(&tx, normalized)?;
        for (filename, mime, bytes) in receipts {
            insert_staged_receipt_in_tx(&tx, &draft.id, filename, *mime, bytes)?;
        }
        tx.commit()?;
        Ok(draft)
    }

    /// Import a receipt package as a pending draft with its receipts, all or nothing.
    ///
    /// The draft goes to the open fiscal year that contains its date and has no posting lines;
    /// [`Self::commit_staged_voucher`] refuses it until someone adds them. A package whose id is
    /// already in the ledger changes nothing.
    ///
    /// For a trip, use `kirja_reports::import_capture`, which adds the PDF and the lines.
    pub fn import_capture(
        &mut self,
        capture: &Capture,
    ) -> Result<CaptureImportOutcome, StorageError> {
        self.import_capture_as(capture, capture.to_staged_input("", ""), &[])
    }

    /// Like [`Self::import_capture`], but with the draft that the caller made from the package, and
    /// `files` attached before the receipts. The fiscal year and the series are chosen here.
    pub fn import_capture_as(
        &mut self,
        capture: &Capture,
        mut input: StagedVoucherInput,
        files: &[(String, ReceiptMimeType, Vec<u8>)],
    ) -> Result<CaptureImportOutcome, StorageError> {
        let capture_id = capture.id.to_string();
        // Everything is read under the write lock, so no other process can import the package or
        // lock the year in between.
        let tx = begin_immediate(&self.conn)?;
        // Before the fiscal year check: a repeat stays harmless after the year is locked.
        if let Some(staged_voucher_id) = find_capture_draft(&tx, &capture_id)? {
            return Ok(CaptureImportOutcome::AlreadyImported { staged_voucher_id });
        }

        let date = input.entry_date;
        let fy = self
            .list_fiscal_years()?
            .into_iter()
            .find(|f| f.status == PeriodStatus::Open && f.start_date <= date && date <= f.end_date)
            .ok_or(StorageError::NoOpenFiscalYear(date))?;
        input.fiscal_year_id = fy.id;
        input.series_code = self.default_series("MU")?;
        let normalized = normalize_staged_input(self, input)?;
        let draft = insert_staged_voucher_in_tx(&tx, normalized)?;
        for (filename, mime, bytes) in files {
            insert_staged_receipt_in_tx(&tx, &draft.id, filename, *mime, bytes)?;
        }
        for r in &capture.receipts {
            insert_staged_receipt_in_tx(
                &tx,
                &draft.id,
                &one_line(r.filename()),
                r.mime_type(),
                r.content(),
            )?;
        }
        tx.execute(
            "INSERT INTO capture_imports (capture_id, staged_voucher_id, imported_at)
             VALUES (?1, ?2, ?3)",
            params![capture_id, draft.id, Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(CaptureImportOutcome::Imported(Box::new(draft)))
    }

    /// Check whether a pending draft can be committed as it is.
    ///
    /// Use this rather than [`Self::validate_voucher_draft`] for stored drafts. A voucher
    /// without lines is valid as such (a memo voucher), but a phone receipt without lines is
    /// unfinished work, and committing it would be permanent.
    pub fn validate_staged_voucher(&self, draft: &StagedVoucher) -> Result<(), StorageError> {
        self.validate_staged_voucher_internal(draft).map(|_| ())
    }

    fn validate_staged_voucher_internal(
        &self,
        draft: &StagedVoucher,
    ) -> Result<VoucherDraft, StorageError> {
        // Read-only connections can have an older schema without the table.
        if draft.lines.is_empty() && self.has_table("capture_imports")? {
            let from_capture: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM capture_imports WHERE staged_voucher_id = ?1)",
                [&draft.id],
                |r| r.get(0),
            )?;
            if from_capture {
                return Err(StorageError::CaptureDraftWithoutLines(draft.id.clone()));
            }
        }
        let validated = self.validate_voucher_draft_internal(&draft.to_voucher_draft())?;
        self.check_difference_draft(draft)?;
        Ok(validated)
    }

    /// Update an existing pending staging voucher draft (metadata and posting lines).
    pub fn update_staged_voucher(
        &mut self,
        id: &str,
        input: StagedVoucherInput,
    ) -> Result<StagedVoucher, StorageError> {
        self.update_staged_voucher_if_unchanged(id, input, None)
    }

    /// Like [`Self::update_staged_voucher`], but refused if the draft's `updated_at` is no
    /// longer `opened_version`, so that an open form does not overwrite someone else's changes.
    pub fn update_staged_voucher_if_unchanged(
        &mut self,
        id: &str,
        input: StagedVoucherInput,
        opened_version: Option<DateTime<Utc>>,
    ) -> Result<StagedVoucher, StorageError> {
        self.update_staged_voucher_with_receipts(id, input, opened_version, &[])
    }

    /// Like [`Self::update_staged_voucher_if_unchanged`], but also attaches receipts. All in one
    /// transaction, so that the returned version has no changes by anyone else.
    pub fn update_staged_voucher_with_receipts(
        &mut self,
        id: &str,
        input: StagedVoucherInput,
        opened_version: Option<DateTime<Utc>>,
        receipts: &[(String, ReceiptMimeType, Vec<u8>)],
    ) -> Result<StagedVoucher, StorageError> {
        let existing = self.get_staged_voucher(id)?;
        if existing.status == StagedVoucherStatus::Committed {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }
        let mut normalized = normalize_staged_input(self, input)?;
        if existing.source.as_deref().is_some_and(is_reserved_source) {
            // A repeated import is looked for in the year the draft was imported into.
            if existing.source.as_deref() == Some(TAPPIO_DRAFT_SOURCE)
                && normalized.fiscal_year_id != existing.fiscal_year_id
            {
                return Err(StorageError::ImportedDraftYear(id.to_string()));
            }
            normalized.source = existing.source;
        } else {
            ensure_source_not_reserved(normalized.source.as_deref())?;
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let (current_status, updated_at): (String, String) = tx.query_row(
            "SELECT status, updated_at FROM staged_vouchers WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if current_status != "pending" {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }
        let current_version = parse_dt(&updated_at)?;
        if opened_version.is_some_and(|opened| opened != current_version) {
            return Err(StorageError::StagedVoucherChanged(id.to_string()));
        }
        let now = next_draft_version(current_version);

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
        for (filename, mime, bytes) in receipts {
            insert_staged_receipt_in_tx(&tx, id, filename, *mime, bytes)?;
        }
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
    pub fn delete_staged_voucher(&mut self, id: &str) -> Result<Option<Invoice>, StorageError> {
        self.delete_staged_voucher_if_unchanged(id, None)
    }

    /// Like [`Self::delete_staged_voucher`], but refused if the draft's `updated_at` is no longer
    /// `seen_version`.
    pub fn delete_staged_voucher_if_unchanged(
        &mut self,
        id: &str,
        seen_version: Option<DateTime<Utc>>,
    ) -> Result<Option<Invoice>, StorageError> {
        let tx = begin_immediate(&self.conn)?;
        self.check_draft_version(id, seen_version)?;
        let invoice = check_draft_can_be_deleted(&tx, id)?;
        if let Some(inv) = &invoice {
            // Without this it would look like one that was finalized without a voucher.
            tx.execute(
                "UPDATE invoices SET voucher_draft_deleted_at = ?1,
                        voucher_draft_deleted_after =
                            (SELECT id FROM vouchers ORDER BY rowid DESC LIMIT 1)
                 WHERE id = ?2",
                [&next_invoice_event_time(&tx)?, &inv.id],
            )?;
        }
        tx.execute(
            "DELETE FROM staged_vouchers WHERE id = ?1 AND status = 'pending'",
            [id],
        )?;
        tx.commit()?;
        Ok(invoice)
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
            return Err(StorageError::NotFound(format!("Luonnosta '{id}'")));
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
        self.attach_staged_receipt_versioned(staged_voucher_id, filename, mime_type, bytes)
            .map(|(meta, _)| meta)
    }

    /// Like [`Self::attach_staged_receipt`], but also tells how the draft's version changed.
    pub fn attach_staged_receipt_versioned(
        &mut self,
        staged_voucher_id: &str,
        filename: &str,
        mime_type: ReceiptMimeType,
        bytes: &[u8],
    ) -> Result<(StagedReceiptMeta, DraftVersionChange), StorageError> {
        mime_type.validate_content(filename, bytes)?;
        let tx = begin_immediate(&self.conn)?;
        let version = change_draft_version(&tx, staged_voucher_id)?;
        let meta = insert_staged_receipt_in_tx(&tx, staged_voucher_id, filename, mime_type, bytes)?;
        tx.commit()?;
        Ok((meta, version))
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
        let meta_row = self
            .conn
            .query_row(
                "SELECT id, staged_voucher_id, filename, mime_type, sha256_hex, byte_size, length(content), attached_at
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
                        r.get::<_, i64>(6)?,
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
            actual_len,
            attached_s,
        )) = meta_row
        else {
            return Err(StorageError::NotFound(format!(
                "Luonnoksen kuittia '{staged_receipt_id}'"
            )));
        };

        if actual_len < 0 || actual_len as usize > MAX_RECEIPT_BYTES {
            return Err(StorageError::CorruptedData(format!(
                "staged receipt '{id}' content exceeds maximum allowed size ({actual_len} bytes > {MAX_RECEIPT_BYTES} bytes)"
            )));
        }

        let content: Vec<u8> = self.conn.query_row(
            "SELECT content FROM staged_voucher_receipts WHERE id = ?1",
            [&id],
            |r| r.get(0),
        )?;

        let computed = compute_sha256_hex(&content);
        if computed != sha256_hex {
            return Err(StorageError::ReceiptHashMismatch {
                filename,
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

    /// Delete a staged receipt from a pending staging voucher draft. Tells how the draft's version
    /// changed.
    pub fn delete_staged_receipt(
        &mut self,
        staged_receipt_id: &str,
    ) -> Result<DraftVersionChange, StorageError> {
        let tx = begin_immediate(&self.conn)?;
        let draft_id: String = tx
            .query_row(
                "SELECT staged_voucher_id FROM staged_voucher_receipts WHERE id = ?1",
                [staged_receipt_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                StorageError::NotFound(format!("Luonnoksen kuittia '{staged_receipt_id}'"))
            })?;
        let version = change_draft_version(&tx, &draft_id)?;
        tx.execute(
            "DELETE FROM staged_voucher_receipts WHERE id = ?1",
            [staged_receipt_id],
        )?;
        tx.commit()?;
        Ok(version)
    }

    /// Atomically validate and promote a pending staging voucher draft (and all its staged receipts)
    /// into an immutable committed voucher (*tosite*) in the statutory ledger.
    pub fn commit_staged_voucher(&mut self, id: &str) -> Result<Voucher, StorageError> {
        Ok(self.commit_staged_voucher_with_changes(id, None)?.0)
    }

    /// Like [`Self::commit_staged_voucher`], and tells which invoices the voucher opened again or
    /// made paid again. They are looked up under the write lock, so another program can't change
    /// them in between.
    ///
    /// Refused if the draft's `updated_at` is no longer `seen_version`, so that a draft someone else
    /// changed is not booked unseen.
    pub fn commit_staged_voucher_with_changes(
        &mut self,
        id: &str,
        seen_version: Option<DateTime<Utc>>,
    ) -> Result<(Voucher, Vec<ReversalInvoiceChange>), StorageError> {
        // Take the write lock before reading: a draft corrected by another process between the
        // read and the lock would otherwise be booked, permanently, as it was before.
        let tx = begin_immediate(&self.conn)?;
        self.check_draft_version(id, seen_version)?;
        let committed = self.commit_staged_voucher_in_tx(&tx, id)?;
        tx.commit()?;
        Ok(committed)
    }

    /// Call this inside the write transaction.
    fn check_draft_version(
        &self,
        id: &str,
        seen_version: Option<DateTime<Utc>>,
    ) -> Result<(), StorageError> {
        let draft = self.get_staged_voucher(id)?;
        if draft.status == StagedVoucherStatus::Committed {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }
        if seen_version.is_some_and(|seen| seen != draft.updated_at) {
            return Err(StorageError::StagedVoucherChanged(id.to_string()));
        }
        Ok(())
    }

    /// Commit every pending draft of a fiscal year in one transaction: if one is refused, none is
    /// committed. Phone receipts without posting lines are left as drafts.
    ///
    /// `seen` has the id and `updated_at` of every draft that was checked, in the order of
    /// [`Self::list_staged_vouchers`]. Refused if the pending drafts are not the same any more.
    pub fn commit_pending_staged_vouchers(
        &mut self,
        fiscal_year_id: &str,
        seen: &[(String, DateTime<Utc>)],
    ) -> Result<CommittedDrafts, StorageError> {
        let tx = begin_immediate(&self.conn)?;
        let mut result = CommittedDrafts::default();
        let pending =
            self.list_staged_vouchers(Some(fiscal_year_id), Some(StagedVoucherStatus::Pending))?;
        if !pending
            .iter()
            .map(|d| (&d.id, d.updated_at))
            .eq(seen.iter().map(|(id, version)| (id, *version)))
        {
            return Err(StorageError::StagedVouchersChanged);
        }
        for (idx, draft) in pending.into_iter().enumerate() {
            match self.commit_staged_voucher_in_tx(&tx, &draft.id) {
                Ok((voucher, invoices)) => {
                    result.committed.push((draft.id, voucher));
                    ReversalInvoiceChange::merge(&mut result.invoices, invoices);
                }
                // Checked before anything is written.
                Err(StorageError::CaptureDraftWithoutLines(id)) => result.skipped.push(id),
                Err(err) => {
                    // Undo the batch first: the error must not name a voucher that is not booked.
                    drop(tx);
                    let source = match err {
                        StorageError::AlreadyReversed { .. } => {
                            self.reversal_conflict(&draft, &result.committed)?
                        }
                        other => other,
                    };
                    return Err(StorageError::BatchVoucherValidation {
                        index: idx + 1,
                        label: draft_label(&draft),
                        source: Box::new(source),
                    });
                }
            }
        }
        tx.commit()?;
        Ok(result)
    }

    /// Why `draft`, a full reversal, was refused in a batch that has been rolled back: its voucher
    /// had been reversed before, or `undone`, the vouchers of the batch, had another reversal of it.
    fn reversal_conflict(
        &self,
        draft: &StagedVoucher,
        undone: &[(String, Voucher)],
    ) -> Result<StorageError, StorageError> {
        if let Err(booked) = check_correction(&self.conn, &draft.to_voucher_draft()) {
            return Ok(booked);
        }
        let original_id = draft.corrects_voucher_id.as_deref().unwrap_or_default();
        let original = self.get_voucher(original_id)?;
        let other = undone.iter().find(|(_, v)| {
            v.corrects_voucher_id.as_deref() == Some(original_id) && is_full_reversal(v, &original)
        });
        Ok(match other {
            Some((id, _)) => StorageError::DraftsReverseSameVoucher {
                voucher: voucher_label(
                    &original.series_code,
                    original.voucher_number as i64,
                    original.entry_date,
                ),
                other_draft: draft_label(&self.get_staged_voucher(id)?),
            },
            // Only if another program changed the ledger just now.
            None => StorageError::StagedVoucherChanged(draft.id.clone()),
        })
    }

    fn commit_staged_voucher_in_tx(
        &self,
        tx: &Transaction<'_>,
        id: &str,
    ) -> Result<(Voucher, Vec<ReversalInvoiceChange>), StorageError> {
        let staged = self.get_staged_voucher(id)?;
        if staged.status == StagedVoucherStatus::Committed {
            return Err(StorageError::StagedVoucherAlreadyCommitted(id.to_string()));
        }

        let validated = self.validate_staged_voucher_internal(&staged)?;
        let invoices = self.invoices_changed_by_draft(&staged)?;

        let staged_receipt_metas = self.list_staged_voucher_receipts(id)?;
        let mut staged_receipts = Vec::with_capacity(staged_receipt_metas.len());
        for meta in staged_receipt_metas {
            let full = self.get_staged_receipt(&meta.id)?;
            let mime = ReceiptMimeType::from_mime(&full.meta.mime_type)?;
            staged_receipts.push((full.meta.filename, mime, full.content));
        }

        let voucher = commit_validated_voucher_in_tx(tx, validated)?;

        let mut first_receipt_id: Option<String> = None;
        for (filename, mime, bytes) in &staged_receipts {
            let meta = store_and_attach_receipt_in_tx(tx, &voucher.id, filename, *mime, bytes)?;
            if first_receipt_id.is_none() {
                first_receipt_id = Some(meta.id);
            }
        }

        let now_str = Utc::now().to_rfc3339();
        tx.execute(
            "UPDATE staged_vouchers
             SET status = 'committed', committed_voucher_id = ?1, updated_at = ?2
             WHERE id = ?3",
            params![voucher.id, now_str, id],
        )?;

        let has_invoices: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='invoices')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if has_invoices {
            tx.execute(
                "UPDATE invoices
                 SET voucher_id = ?1,
                     receipt_id = COALESCE(receipt_id, ?2),
                     updated_at = ?3
                 WHERE staged_voucher_id = ?4",
                params![voucher.id, first_receipt_id, now_str, id],
            )?;
        }

        Ok((voucher, invoices))
    }

    /// The integrity report of a ledger whose tables are not safe to read.
    fn report_unexpected_schema_objects(
        &self,
        unexpected: Vec<(String, String)>,
    ) -> Result<IntegrityCheckReport, StorageError> {
        let mut messages: Vec<String> = unexpected
            .into_iter()
            .map(|(name, kind)| {
                format!(
                    "Tiedostossa on ylimääräinen {} '{name}'.",
                    schema_object_fi(&kind)
                )
            })
            .collect();
        if let Err(e) = reject_untrusted_triggers(&self.conn) {
            messages.push(match e {
                StorageError::CorruptedData(reason) => reason,
                e => e.to_string(),
            });
        }
        messages
            .push("Muuta kirjanpitoa ei tarkistettu, koska sitä ei ole turvallista lukea.".into());
        Ok(IntegrityCheckReport {
            ok: false,
            vouchers_checked: 0,
            receipts_checked: 0,
            triggers_verified: 0,
            issues: messages
                .into_iter()
                .map(|message| IntegrityIssue {
                    check: "unexpected_schema_objects".into(),
                    message,
                })
                .collect(),
            warnings: Vec::new(),
        })
    }

    /// Run a comprehensive Kirjanpitolaki integrity audit across SQLite, triggers, double-entry
    /// zero-sum invariants, gapless numbering, fiscal year bounds, and receipt SHA-256 checksums.
    pub fn verify_integrity(&self) -> Result<IntegrityCheckReport, StorageError> {
        let unexpected = unexpected_schema_objects(&self.conn)?;
        if !unexpected.is_empty() {
            return self.report_unexpected_schema_objects(unexpected);
        }
        let mut issues = Vec::new();

        // 1. SQLite PRAGMA integrity_check
        let sqlite_ok: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if sqlite_ok != "ok" {
            issues.push(IntegrityIssue {
                check: "sqlite_integrity".into(),
                message: format!("Tiedoston rakenne on vioittunut. SQLiten ilmoitus: {sqlite_ok}"),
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
                    "Tiedostoa ei ole merkitty kirjan tiedostoksi. Tunnus on 0x{app_id:08X}, vaikka sen pitäisi olla 0x{KIRJA_APPLICATION_ID:08X}."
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
                    Ok(format!(
                        "Taulun '{table}' rivi {rowid} viittaa taulun '{parent}' riviin, jota ei ole."
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for v in fk_violations {
                issues.push(IntegrityIssue {
                    check: "foreign_keys".into(),
                    message: v,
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
        let triggers_verified = existing_triggers
            .iter()
            .filter(|(name, sql)| is_canonical_trigger(name, sql))
            .count();
        for &(req_name, expected_sql) in REQUIRED_TRIGGER_DEFS {
            match existing_triggers.get(req_name) {
                Some(actual_sql) => {
                    if normalize_trigger_sql(actual_sql) != normalize_trigger_sql(expected_sql) {
                        issues.push(IntegrityIssue {
                            check: "immutability_triggers".into(),
                            message: format!(
                                "Kirjausten muuttamisen estävää suojausta '{req_name}' on muutettu."
                            ),
                        });
                    }
                }
                None => {
                    issues.push(IntegrityIssue {
                        check: "immutability_triggers".into(),
                        message: format!(
                            "Kirjausten muuttamisen estävä suojaus '{req_name}' puuttuu."
                        ),
                    });
                }
            }
        }

        // 3b. Finalized-invoice immutability triggers (schema >= 4 and >= 11) and capture guard (>= 10)
        let schema_version: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )?;
        // An older ledger doesn't have the trigger yet, but another one can't have its name.
        let is_missing_or_changed = |since: i64, name: &str, expected_sql: &str| {
            existing_triggers
                .get(name)
                .map_or(schema_version >= since, |sql| {
                    normalize_trigger_sql(sql) != normalize_trigger_sql(expected_sql)
                })
        };
        for &(name, expected_sql) in INVOICE_V4_TRIGGER_DEFS {
            if is_missing_or_changed(4, name, expected_sql) {
                issues.push(IntegrityIssue {
                    check: "invoice_triggers".into(),
                    message: if existing_triggers.contains_key(name) {
                        format!("Laskujen muuttamisen estävää suojausta '{name}' on muutettu.")
                    } else {
                        format!("Laskujen muuttamisen estävä suojaus '{name}' puuttuu.")
                    },
                });
            }
        }
        let (guard, guard_sql) = CAPTURE_GUARD_TRIGGER_DEF;
        if is_missing_or_changed(10, guard, guard_sql) {
            issues.push(IntegrityIssue {
                check: "draft_triggers".into(),
                message: format!(
                    "Tositeluonnosten suojaus '{guard}' puuttuu tai sitä on muutettu."
                ),
            });
        }
        let (inv_v11_guard, inv_v11_sql) = INVOICE_V11_TRIGGER_DEF;
        if is_missing_or_changed(11, inv_v11_guard, inv_v11_sql) {
            issues.push(IntegrityIssue {
                check: "invoice_triggers".into(),
                message: format!(
                    "Laskujen muuttamisen estävä suojaus '{inv_v11_guard}' puuttuu tai sitä on muutettu."
                ),
            });
        }

        let since_v12 = INVOICE_V12_TRIGGER_DEFS
            .iter()
            .map(|def| (12, def))
            .chain([(13, &INVOICE_V13_TRIGGER_DEF)]);
        for (since, &(name, expected_sql)) in since_v12.clone() {
            if is_missing_or_changed(since, name, expected_sql) {
                issues.push(IntegrityIssue {
                    check: "invoice_triggers".into(),
                    message: format!("Laskujen muuttamisen estävä suojaus '{name}' puuttuu tai sitä on muutettu."),
                });
            }
        }

        for &(name, expected_sql) in V17_TRIGGER_DEFS {
            if is_missing_or_changed(17, name, expected_sql) {
                issues.push(IntegrityIssue {
                    check: "immutability_triggers".into(),
                    message: format!("Kirjausten muuttamisen estävä suojaus '{name}' puuttuu tai sitä on muutettu."),
                });
            }
        }

        // 3c. Reject unexpected/rogue triggers embedded in an untrusted `.kirja` file
        let mut unexpected_triggers: Vec<&String> = existing_triggers
            .iter()
            .filter(|(name, sql)| {
                !REQUIRED_TRIGGER_DEFS
                    .iter()
                    .any(|&(n, _)| n == name.as_str())
                    && !INVOICE_V4_TRIGGER_DEFS
                        .iter()
                        .any(|&(n, _)| n == name.as_str())
                    && name.as_str() != guard
                    && name.as_str() != inv_v11_guard
                    && !since_v12.clone().any(|(_, &(n, _))| n == name.as_str())
                    && !V17_TRIGGER_DEFS.iter().any(|&(n, _)| n == name.as_str())
                    && !is_canonical_trigger(name, sql)
            })
            .map(|(name, _)| name)
            .collect();
        unexpected_triggers.sort();
        for name in unexpected_triggers {
            issues.push(IntegrityIssue {
                check: "unexpected_schema_objects".into(),
                message: format!("Tiedostossa on ylimääräinen herätin '{name}'."),
            });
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

        // Sorted by start date, so a year overlaps an earlier one exactly when it starts before
        // the latest end date so far.
        let mut latest_ending: Option<&FiscalYear> = None;
        for fy in &fiscal_years {
            if fy.start_date > fy.end_date {
                issues.push(IntegrityIssue {
                    check: "fiscal_year_dates".into(),
                    message: format!(
                        "Tilikausi '{}' alkaa {} eli vasta päättymisensä {} jälkeen.",
                        fy.name,
                        format_fi_date(fy.start_date),
                        format_fi_date(fy.end_date)
                    ),
                });
                continue;
            }
            if let Some(prev) = latest_ending.filter(|prev| fy.start_date <= prev.end_date) {
                issues.push(IntegrityIssue {
                    check: "fiscal_year_overlap".into(),
                    message: format!(
                        "Tilikausi '{}' ({}–{}) on osittain samaan aikaan kuin tilikausi '{}' ({}–{}).",
                        fy.name,
                        format_fi_date(fy.start_date),
                        format_fi_date(fy.end_date),
                        prev.name,
                        format_fi_date(prev.start_date),
                        format_fi_date(prev.end_date)
                    ),
                });
            }
            if latest_ending.is_none_or(|prev| fy.end_date > prev.end_date) {
                latest_ending = Some(fy);
            }
        }

        let mut vouchers_checked = 0usize;
        let mut all_vouchers = Vec::new();
        for fy in &fiscal_years {
            let vouchers = self.list_vouchers(&fy.id, None, None)?;
            let mut series_numbers: BTreeMap<String, Vec<u64>> = BTreeMap::new();

            for v in &vouchers {
                vouchers_checked += 1;
                series_numbers
                    .entry(v.series_code.clone())
                    .or_default()
                    .push(v.voucher_number);

                if v.lines.len() == 1 {
                    issues.push(IntegrityIssue {
                        check: "voucher_lines".into(),
                        message: format!(
                            "Tositteella {} on vain yksi rivi, vaikka rivejä pitää olla vähintään kaksi.",
                            v.display_number()
                        ),
                    });
                }

                for (idx, line) in v.lines.iter().enumerate() {
                    let expected_line_no = (idx + 1) as u32;
                    if line.line_no != expected_line_no {
                        issues.push(IntegrityIssue {
                            check: "voucher_line_numbering".into(),
                            message: format!(
                                "Tositteen {} rivinumerot eivät ole järjestyksessä: rivin {expected_line_no} numero on {}.",
                                v.display_number(),
                                line.line_no
                            ),
                        });
                    }
                    if line.amount <= Decimal::ZERO {
                        issues.push(IntegrityIssue {
                            check: "line_positive".into(),
                            message: format!(
                                "Tositteen {} rivin {} summa on {} €, vaikka sen pitää olla suurempi kuin nolla.",
                                v.display_number(),
                                line.line_no,
                                exact_fi(line.amount)
                            ),
                        });
                    }
                    if normalize_eur(line.amount).is_err() {
                        issues.push(IntegrityIssue {
                            check: "line_precision".into(),
                            message: format!(
                                "Tositteen {} rivin {} summa {} € ei ole tasan sentteinä.",
                                v.display_number(),
                                line.line_no,
                                exact_fi(line.amount)
                            ),
                        });
                    }
                    match accounts_map.get(&line.account_code) {
                        Some(acc) if acc.is_heading => {
                            issues.push(IntegrityIssue {
                                check: "line_account".into(),
                                message: format!(
                                    "Tositteen {} rivi {} on kirjattu otsikkotilille '{}'.",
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
                                    "Tositteen {} rivi {} on kirjattu tilille '{}', jota ei ole tilikartassa.",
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
                        if debit != credit || (!v.lines.is_empty() && debit <= Decimal::ZERO) {
                            issues.push(IntegrityIssue {
                                check: "double_entry_zero_sum".into(),
                                message: format!(
                                    "Tosite {} ei täsmää: debet on {} € ja kredit {} €.",
                                    v.display_number(),
                                    exact_fi(debit),
                                    exact_fi(credit)
                                ),
                            });
                        }
                    }
                    _ => {
                        issues.push(IntegrityIssue {
                            check: "double_entry_zero_sum".into(),
                            message: format!(
                                "Tositteen {} summat ovat liian suuria laskettaviksi.",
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
                                "Tositteen {} päivä {} ei ole tilikaudella {}–{}.",
                                v.display_number(),
                                format_fi_date(v.entry_date),
                                format_fi_date(target_fy.start_date),
                                format_fi_date(target_fy.end_date)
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
                                "Tilikauden '{}' sarjan {series} tositenumerot eivät ole aukottomia: numeron {expected} paikalla on {actual}.",
                                fy.name
                            ),
                        });
                        break;
                    }
                }
            }
            all_vouchers.extend(vouchers);
        }

        issues.extend(added_line_issues(&self.conn)?);
        issues.extend(unknown_row_issues(&self.conn)?);

        // 4b. The VAT report against the VAT accounts. Vouchers can be right and still differ, and
        // old ones can't be edited, so a difference is only a warning.
        self.sort_by_booking_order(&mut all_vouchers)?;
        let mut warnings: Vec<_> = VatChecker::new(self.list_accounts()?, self.list_vat_codes()?)
            .report_differences(&all_vouchers)
            .iter()
            .map(|d| IntegrityIssue {
                check: "vat_report".into(),
                message: d.to_string(),
            })
            .collect();
        drop(all_vouchers);

        // 4c. Sales that are missing because their voucher draft was deleted.
        match deleted_draft_notices(&self.conn) {
            Ok(notices) => warnings.extend(notices.into_iter().map(|message| IntegrityIssue {
                check: "invoice_draft_deleted".into(),
                message,
            })),
            Err(e) => issues.push(IntegrityIssue {
                check: "invoice_draft_deleted".into(),
                message: format!("Laskuja, joiden tositeluonnos on poistettu, ei voitu lukea. {e}"),
            }),
        }

        // 4d. Invoices whose payment is in the ledger more than once.
        // 4e. Paid invoices whose sale, VAT or credit note may be missing.
        let payment_notices = self.list_invoices(None, None).and_then(|invoices| {
            let twice = double_payment_notices(&self.conn, &invoices)?;
            let missing = missing_sale_notices(&self.conn, &invoices)?;
            Ok([
                ("invoice_paid_twice", twice),
                ("invoice_paid_without_sale", missing),
            ])
        });
        match payment_notices {
            Ok(found) => warnings.extend(found.into_iter().flat_map(|(check, notices)| {
                notices.into_iter().map(move |message| IntegrityIssue {
                    check: check.into(),
                    message,
                })
            })),
            Err(e) => issues.push(IntegrityIssue {
                check: "invoice_paid_twice".into(),
                message: format!("Laskujen maksuja ei voitu lukea. {e}"),
            }),
        }

        // 5. Receipt vault SHA-256 verification (check BLOB size before loading into memory)
        let mut receipts_checked = 0usize;
        {
            // Reject an explicit column shadowing SQLite's hidden rowid so `WHERE rowid = ?1`
            // Use `PRAGMA table_xinfo` (not `table_info`) so generated and hidden columns are
            // also inspected: reject any explicit column shadowing SQLite's hidden rowid.
            let mut col_stmt = self.conn.prepare("PRAGMA table_xinfo(receipts)")?;
            let has_shadow_rowid = col_stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?
                .iter()
                .any(|name| {
                    name.eq_ignore_ascii_case("rowid")
                        || name.eq_ignore_ascii_case("_rowid_")
                        || name.eq_ignore_ascii_case("oid")
                });
            if has_shadow_rowid {
                issues.push(IntegrityIssue {
                    check: "receipt_schema".into(),
                    message:
                        "Kuittien taulussa on ylimääräinen sarake, joten kuitteja ei tarkistettu."
                            .into(),
                });
            } else {
                let mut stmt = self.conn.prepare(
                    "SELECT rowid, id, filename, sha256_hex, byte_size, length(content) FROM receipts",
                )?;
                let mut content_stmt = self.conn.prepare(
                    "SELECT content FROM receipts WHERE rowid = ?1 AND length(content) <= ?2 LIMIT 2",
                )?;
                let mut seen_receipt_ids: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })?;
                for row in rows {
                    let (rowid, id, filename, recorded_hash, recorded_size, actual_len) = row?;
                    receipts_checked += 1;
                    if !seen_receipt_ids.insert(id.clone()) {
                        issues.push(IntegrityIssue {
                            check: "receipt_duplicate_id".into(),
                            message: format!("Usealla kuitilla on sama tunnus '{id}'."),
                        });
                    }
                    if actual_len < 0 || actual_len as usize > MAX_RECEIPT_BYTES {
                        issues.push(IntegrityIssue {
                            check: "receipt_size".into(),
                            message: format!(
                                "Kuitti '{filename}' ({id}) on liian suuri: {actual_len} tavua, kun suurin sallittu koko on {MAX_RECEIPT_BYTES}."
                            ),
                        });
                        continue;
                    }
                    let mut matches = content_stmt
                        .query_map(params![rowid, MAX_RECEIPT_BYTES as i64], |r| {
                            r.get::<_, Vec<u8>>(0)
                        })?
                        .collect::<Result<Vec<_>, _>>()?;
                    if matches.len() != 1 {
                        issues.push(IntegrityIssue {
                            check: "receipt_schema".into(),
                            message: format!(
                                "Kuitin '{filename}' ({id}) sisältöä ei voitu lukea: rivejä löytyi {}, vaikka niitä pitäisi olla yksi.",
                                matches.len()
                            ),
                        });
                        continue;
                    }
                    let content = matches.remove(0);
                    if content.len() as i64 != recorded_size {
                        issues.push(IntegrityIssue {
                            check: "receipt_size".into(),
                            message: format!(
                                "Kuitin '{filename}' ({id}) koko on muuttunut: {} tavua, vaikka tallennettu koko on {recorded_size}.",
                                content.len()
                            ),
                        });
                    }
                    let computed = compute_sha256_hex(&content);
                    if computed != recorded_hash {
                        issues.push(IntegrityIssue {
                            check: "receipt_sha256".into(),
                            message: format!(
                                "Kuitti '{filename}' ({id}) on muuttunut tallentamisen jälkeen. SHA-256-tarkiste on {computed}, vaikka sen pitäisi olla {recorded_hash}."
                            ),
                        });
                    }
                }
            }
        }

        Ok(IntegrityCheckReport {
            ok: issues.is_empty(),
            vouchers_checked,
            receipts_checked,
            triggers_verified,
            issues,
            warnings,
        })
    }

    // =========================================================================
    // Contacts / Saved Customers (Asiakkaat)
    // =========================================================================

    /// List all saved customer contacts ordered alphabetically by name.
    pub fn list_contacts(&self) -> Result<Vec<Contact>, StorageError> {
        if !self.has_table("contacts")? {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{} ORDER BY name COLLATE NOCASE ASC",
            self.select_contacts()?
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], map_contact_row)?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Columns that an older ledger opened read-only doesn't have are `NULL`.
    fn select_contacts(&self) -> Result<String, StorageError> {
        let einvoice = if self.has_column("contacts", "einvoice_address")? {
            "einvoice_address, einvoice_operator"
        } else {
            "NULL, NULL"
        };
        let vat_id = if self.has_column("contacts", "vat_id")? {
            "vat_id"
        } else {
            "NULL"
        };
        Ok(format!(
            "SELECT id, name, business_id, street_address, postal_code, city, country,
                    email, phone, reference_note, payment_terms_days, created_at, updated_at,
                    {einvoice}, {vat_id}
             FROM contacts"
        ))
    }

    /// Fetch a single saved contact by ID.
    pub fn get_contact(&self, id: &str) -> Result<Contact, StorageError> {
        let sql = format!("{} WHERE id = ?1", self.select_contacts()?);
        let row = self
            .conn
            .query_row(&sql, [id], map_contact_row)
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("Asiakasta '{id}'")))?;
        row
    }

    /// Create a new saved customer contact.
    pub fn create_contact(&mut self, input: &ContactInput) -> Result<Contact, StorageError> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(DomainError::InvalidInvoice("Asiakkaan nimi puuttuu.".into()).into());
        }
        input.check_lengths()?;
        if let Some(days) = input.payment_terms_days {
            if !(0..=365).contains(&days) {
                return Err(DomainError::InvalidInvoice(
                    "Maksuehdon on oltava 0–365 päivää.".into(),
                )
                .into());
            }
        }
        let id = format!("cust-{}", Uuid::new_v4());
        let now = Utc::now().to_rfc3339();
        let country = clean_country(input.country.as_deref()).unwrap_or_else(|| "FI".into());
        let vat_id = clean_vat_id(input.vat_id.as_deref())?;
        let business_id = clean_business_id(
            input.business_id.as_deref(),
            Some(&country),
            vat_id.as_deref(),
            None,
        )?;
        self.conn.execute(
            "INSERT INTO contacts (
                id, name, business_id, street_address, postal_code, city, country,
                email, phone, reference_note, payment_terms_days, einvoice_address,
                einvoice_operator, vat_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                id,
                name,
                business_id,
                clean_opt(input.street_address.as_deref()),
                clean_opt(input.postal_code.as_deref()),
                clean_opt(input.city.as_deref()),
                country,
                clean_opt(input.email.as_deref()),
                clean_opt(input.phone.as_deref()),
                clean_opt(input.reference_note.as_deref()),
                input.payment_terms_days,
                clean_opt(input.einvoice_address.as_deref()),
                clean_opt(input.einvoice_operator.as_deref()).map(|s| s.to_ascii_uppercase()),
                vat_id,
                now,
                now,
            ],
        )?;
        self.get_contact(&id)
    }

    /// Update an existing saved customer contact.
    pub fn update_contact(
        &mut self,
        id: &str,
        input: &ContactInput,
    ) -> Result<Contact, StorageError> {
        let existing = self.get_contact(id)?;
        let name = input.name.trim();
        if name.is_empty() {
            return Err(DomainError::InvalidInvoice("Asiakkaan nimi puuttuu.".into()).into());
        }
        input.check_lengths()?;
        if let Some(days) = input.payment_terms_days {
            if !(0..=365).contains(&days) {
                return Err(DomainError::InvalidInvoice(
                    "Maksuehdon on oltava 0–365 päivää.".into(),
                )
                .into());
            }
        }
        let now = Utc::now().to_rfc3339();
        let country = clean_country(input.country.as_deref()).unwrap_or_else(|| "FI".into());
        let vat_id = clean_vat_id(input.vat_id.as_deref())?;
        let old_id = existing
            .business_id
            .as_deref()
            .filter(|_| existing.business_id_issue().is_some());
        let business_id = clean_business_id(
            input.business_id.as_deref(),
            Some(&country),
            vat_id.as_deref(),
            old_id,
        )?;
        self.conn.execute(
            "UPDATE contacts SET
                name = ?1, business_id = ?2, street_address = ?3, postal_code = ?4,
                city = ?5, country = ?6, email = ?7, phone = ?8, reference_note = ?9,
                payment_terms_days = ?10, einvoice_address = ?11, einvoice_operator = ?12,
                vat_id = ?13, updated_at = ?14
             WHERE id = ?15",
            params![
                name,
                business_id,
                clean_opt(input.street_address.as_deref()),
                clean_opt(input.postal_code.as_deref()),
                clean_opt(input.city.as_deref()),
                country,
                clean_opt(input.email.as_deref()),
                clean_opt(input.phone.as_deref()),
                clean_opt(input.reference_note.as_deref()),
                input.payment_terms_days,
                clean_opt(input.einvoice_address.as_deref()),
                clean_opt(input.einvoice_operator.as_deref()).map(|s| s.to_ascii_uppercase()),
                vat_id,
                now,
                id,
            ],
        )?;
        self.get_contact(id)
    }

    /// Delete a saved customer contact (existing invoices preserve their snapshotted buyer details).
    pub fn delete_contact(&mut self, id: &str) -> Result<(), StorageError> {
        let changed = self
            .conn
            .execute("DELETE FROM contacts WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!("Asiakasta '{id}'")));
        }
        Ok(())
    }

    // =========================================================================
    // Finnish Invoices & Credit Notes (Laskutus)
    // =========================================================================

    /// Return the next sequential invoice number (`max + 1`, starting at `1001`). Numbers that earlier
    /// versions accepted above [`MAX_INVOICE_NUMBER`] don't count, and neither does one that has no
    /// free number after it.
    pub fn next_invoice_number(&self) -> Result<i64, StorageError> {
        if !self.has_table("invoices")? {
            return Ok(1001);
        }
        let max_num: Option<i64> = self.conn.query_row(
            "SELECT MAX(invoice_number) FROM invoices i
                     WHERE invoice_number < ?1
                       AND NOT EXISTS(SELECT 1 FROM invoices
                                      WHERE invoice_number = i.invoice_number + 1)",
            [MAX_INVOICE_NUMBER],
            |r| r.get(0),
        )?;
        Ok(max_num.map(|n| n + 1).unwrap_or(1001))
    }

    /// Pick a sensible default receivable or bank account for sales invoices (`1701` -> `1700` -> `1910`).
    pub fn default_receivable_account(&self) -> Result<String, StorageError> {
        let accounts = self.list_accounts()?;
        for preferred in ["1701", "1700", "1910"] {
            if accounts
                .iter()
                .any(|a| a.code == preferred && a.is_active && !a.is_heading)
            {
                return Ok(preferred.to_string());
            }
        }
        accounts
            .into_iter()
            .find(|a| a.is_active && !a.is_heading && a.account_type == AccountType::Asset)
            .map(|a| a.code)
            .ok_or_else(|| StorageError::NoSuitableAccount("omaisuustiliä"))
    }

    /// Pick a sensible default sales revenue account (`3000` -> `3010` -> first active revenue account).
    pub fn default_sales_account(&self) -> Result<String, StorageError> {
        let accounts = self.list_accounts()?;
        for preferred in ["3000", "3010", "3100"] {
            if accounts
                .iter()
                .any(|a| a.code == preferred && a.is_active && !a.is_heading)
            {
                return Ok(preferred.to_string());
            }
        }
        accounts
            .into_iter()
            .find(|a| a.is_active && !a.is_heading && a.account_type == AccountType::Revenue)
            .map(|a| a.code)
            .ok_or_else(|| StorageError::NoSuitableAccount("tuottotiliä"))
    }

    /// Pick a sensible default VAT payable liability account (`2939` -> first matching liability account).
    pub fn default_vat_payable_account(&self) -> Result<String, StorageError> {
        let accounts = self.list_accounts()?;
        for preferred in ["2939", "2930"] {
            if accounts
                .iter()
                .any(|a| a.code == preferred && a.is_active && !a.is_heading)
            {
                return Ok(preferred.to_string());
            }
        }
        // Sales VAT must not go to an account such as `Ostoalv`.
        let is_for_purchases = |name: &str| {
            let name = name.to_lowercase();
            name.contains("osto") && !name.contains("myyn")
        };
        accounts
            .into_iter()
            .find(|a| {
                a.is_active
                    && !a.is_heading
                    && a.account_type == AccountType::Liability
                    && kirja_core::is_vat_account_name(&a.name)
                    && !is_for_purchases(&a.name)
            })
            .map(|a| a.code)
            .ok_or_else(|| StorageError::NoSuitableAccount("ALV-velkatiliä"))
    }

    /// List invoices optionally filtered by fiscal year and/or status (newest invoice number first).
    ///
    /// Status and open amount are derived from the payments and the credit notes of all fiscal years, see
    /// [`Invoice::derive_status`].
    pub fn list_invoices(
        &self,
        fiscal_year_id: Option<&str>,
        status: Option<InvoiceStatus>,
    ) -> Result<Vec<Invoice>, StorageError> {
        if !self.has_table("invoices")? {
            return Ok(Vec::new());
        }
        // An invoice stored as credited may still be open or paid, one stored as paid is open when a
        // payment has been cancelled, and one stored as issued is paid by partial payments.
        let stored = match status {
            None => "",
            Some(InvoiceStatus::Draft) => " AND status = 'draft'",
            Some(InvoiceStatus::Issued) => " AND status IN ('issued', 'paid', 'credited')",
            Some(InvoiceStatus::Paid) => " AND status IN ('issued', 'paid', 'credited')",
            Some(InvoiceStatus::Credited) => " AND status = 'credited'",
        };
        let mut invoices = self.query_derived_invoices(
            &format!("(?1 IS NULL OR fiscal_year_id = ?1){stored}"),
            fiscal_year_id,
        )?;
        invoices.retain(|i| status.is_none_or(|s| i.status == s));
        Ok(invoices)
    }

    /// The invoices to show while `fiscal_year_id` is active: all of that year, and from the other
    /// years, earlier or later, those that still need something: open invoices and drafts.
    pub fn list_current_invoices(
        &self,
        fiscal_year_id: Option<&str>,
    ) -> Result<Vec<Invoice>, StorageError> {
        if !self.has_table("invoices")? {
            return Ok(Vec::new());
        }
        // The desktop app calls this every few seconds, so the paid invoices of other years are not
        // read. An invoice with a payment is open only if the voucher of its first payment has
        // been corrected; `derive_status` then decides.
        let payment_corrected = if has_column(&self.conn, "invoices", "payment_voucher_id")? {
            "payment_voucher_id IN (SELECT corrects_voucher_id FROM vouchers
                                    WHERE corrects_voucher_id IS NOT NULL)"
        } else {
            "0"
        };
        let mut invoices = self.query_derived_invoices(
            &format!(
                "(?1 IS NULL OR fiscal_year_id = ?1 OR status = 'draft'
                  OR (kind = 'invoice'
                      AND ((status != 'paid' AND paid_at IS NULL) OR {payment_corrected})))"
            ),
            fiscal_year_id,
        )?;
        invoices.retain(|i| {
            fiscal_year_id.is_none_or(|fy| i.fiscal_year_id == fy)
                || i.status == InvoiceStatus::Draft
                || (i.kind == InvoiceKind::Invoice && i.status == InvoiceStatus::Issued)
        });
        // An invoice stored as paid is also open if a partial payment before the last one has been
        // corrected.
        let partial = find_partial_vouchers(&self.conn, None)?;
        if !partial.is_empty() {
            let corrected = self
                .conn
                .prepare(
                    "SELECT corrects_voucher_id FROM vouchers WHERE corrects_voucher_id IS NOT NULL",
                )?
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<HashSet<_>, _>>()?;
            for p in partial.iter().filter(|p| corrected.contains(&p.voucher_id)) {
                if invoices.iter().any(|i| i.id == p.invoice_id) {
                    continue;
                }
                let inv = load_invoice(&self.conn, &p.invoice_id)?;
                if inv.status == InvoiceStatus::Issued {
                    invoices.push(inv);
                }
            }
            invoices.sort_by_key(|i| std::cmp::Reverse(i.invoice_number));
        }
        Ok(invoices)
    }

    /// Invoices with their status and open amount, newest number first. `filter` is a fixed SQL
    /// condition where `?1` is `fiscal_year_id`.
    fn query_derived_invoices(
        &self,
        filter: &str,
        fiscal_year_id: Option<&str>,
    ) -> Result<Vec<Invoice>, StorageError> {
        let mut invoices = query_invoices(
            &self.conn,
            &format!("{filter} ORDER BY invoice_number DESC"),
            &[&fiscal_year_id],
        )?;
        let mut notes: HashMap<String, Vec<Invoice>> = HashMap::new();
        for note in query_credit_notes(&self.conn, FINALIZED_CREDIT_NOTES, &[])? {
            if let Some(id) = note.credits_invoice_id.clone() {
                notes.entry(id).or_default().push(note);
            }
        }
        load_payments(&self.conn, &mut invoices, None)?;
        for inv in &mut invoices {
            inv.derive_status(notes.remove(&inv.id).unwrap_or_default())?;
            fit_draft_credit_note(&self.conn, inv)?;
        }
        Ok(invoices)
    }

    /// Fetch a single invoice with all posting lines.
    pub fn get_invoice(&self, id: &str) -> Result<Invoice, StorageError> {
        load_invoice(&self.conn, id)
    }

    /// How much of an invoice its finalized credit notes have credited, and what is left.
    pub fn invoice_credits(&self, id: &str) -> Result<InvoiceCredits, StorageError> {
        let inv = load_invoice(&self.conn, id)?;
        Ok(InvoiceCredits::new(&inv, &inv.credit_notes)?)
    }

    fn prepare_invoice_fields(
        &self,
        input: &InvoiceInput,
        invoice_number: i64,
        existing: Option<&Invoice>,
    ) -> Result<PreparedInvoice, StorageError> {
        let buyer_name = input.buyer_name.trim();
        if buyer_name.is_empty() {
            return Err(DomainError::InvalidInvoice("Ostajan nimi puuttuu.".into()).into());
        }
        if input.lines.is_empty() {
            return Err(DomainError::InvalidInvoice(
                "Laskulla on oltava vähintään yksi rivi.".into(),
            )
            .into());
        }
        if input.due_date < input.issue_date {
            return Err(DomainError::InvalidInvoice(format!(
                "Eräpäivä {} on ennen laskun päiväystä {}.",
                input.due_date.format("%-d.%-m.%Y"),
                input.issue_date.format("%-d.%-m.%Y")
            ))
            .into());
        }
        if !(0..=365).contains(&input.payment_terms_days) {
            return Err(
                DomainError::InvalidInvoice("Maksuehdon on oltava 0–365 päivää.".into()).into(),
            );
        }

        input.check_size(credited_line_count(
            &self.conn,
            input.kind,
            input.credits_invoice_id.as_deref(),
        )?)?;

        // Verify fiscal year exists
        let _fy = self.get_fiscal_year(&input.fiscal_year_id)?;

        // Verify accounts & VAT codes
        let accounts: HashMap<String, Account> = self
            .list_accounts()?
            .into_iter()
            .map(|a| (a.code.clone(), a))
            .collect();
        let vat_codes: HashMap<String, VatCode> = self
            .list_vat_codes()?
            .into_iter()
            .map(|v| (v.code.clone(), v))
            .collect();

        let rec_code = input.receivable_account_code.trim();
        match accounts.get(rec_code) {
            None => return Err(DomainError::UnknownAccount(rec_code.to_string()).into()),
            Some(a) if a.is_heading => {
                return Err(DomainError::HeadingAccountNotPostable(a.code.clone()).into())
            }
            Some(a) if !a.is_active => {
                return Err(DomainError::InactiveAccount(a.code.clone()).into())
            }
            Some(_) => {}
        }

        let org = self.organization()?;
        let credited_id = clean_opt(input.credits_invoice_id.as_deref())
            .filter(|_| input.kind == InvoiceKind::CreditNote);
        if let Some(id) = credited_id.as_deref() {
            check_credit_note_date(&self.conn, id, input.issue_date)?;
        }
        let vat_context = InvoiceVatContext {
            vat_codes: &vat_codes,
            credited_invoice_id: credited_id.as_deref(),
            supply_date: input.delivery_date.unwrap_or(input.issue_date),
            vat_registered: org.vat_registered,
        };
        let mut prepared_lines = Vec::with_capacity(input.lines.len());
        let mut subtotal_net = Decimal::ZERO;
        let mut total_vat = Decimal::ZERO;
        let mut total_gross = Decimal::ZERO;

        for (idx, line) in input.lines.iter().enumerate() {
            let acc_code = line.account_code.trim();
            match accounts.get(acc_code) {
                None => return Err(DomainError::UnknownAccount(acc_code.to_string()).into()),
                Some(a) if a.is_heading => {
                    return Err(DomainError::HeadingAccountNotPostable(a.code.clone()).into())
                }
                Some(a) if !a.is_active => {
                    return Err(DomainError::InactiveAccount(a.code.clone()).into())
                }
                Some(_) => {}
            }
            let norm_vat_code = clean_opt(line.vat_code.as_deref());
            if let Some(ref vc) = norm_vat_code {
                match vat_codes.get(vc) {
                    None => return Err(DomainError::UnknownVatCode(vc.clone()).into()),
                    Some(v) if !v.is_active => {
                        return Err(DomainError::InactiveVatCode(vc.clone()).into())
                    }
                    Some(_) => {}
                }
            }
            let norm_vat_code = fit_sales_vat_code(
                &self.conn,
                &vat_context,
                (idx + 1) as i64,
                norm_vat_code.as_deref(),
                line.vat_rate,
            )?;

            let (line_net, line_vat, line_gross) = line.compute_amounts()?;
            subtotal_net = subtotal_net
                .checked_add(line_net)
                .ok_or(DomainError::ArithmeticOverflow)?;
            total_vat = total_vat
                .checked_add(line_vat)
                .ok_or(DomainError::ArithmeticOverflow)?;
            total_gross = total_gross
                .checked_add(line_gross)
                .ok_or(DomainError::ArithmeticOverflow)?;

            let unit = if line.unit.trim().is_empty() {
                "kpl".to_string()
            } else {
                line.unit.trim().to_string()
            };

            prepared_lines.push(InvoiceLine {
                id: format!("il-{}", Uuid::new_v4()),
                line_no: (idx + 1) as i64,
                description: line.description.trim().to_string(),
                quantity: line.quantity.normalize(),
                unit,
                unit_price_net: line.unit_price_net.normalize(),
                vat_code: norm_vat_code,
                vat_rate: line.vat_rate.normalize(),
                account_code: acc_code.to_string(),
                line_net,
                line_vat,
                line_gross,
                // Set from the VAT code and account when the draft is read.
                reverse_charge: false,
                vat_reason: None,
            });
        }

        subtotal_net = normalize_eur(round_eur(subtotal_net))?;
        total_vat = normalize_eur(round_eur(total_vat))?;
        total_gross = normalize_eur(round_eur(total_gross))?;

        // Validate or auto-generate reference number
        let reference_number = match clean_opt(input.reference_number.as_deref()) {
            Some(raw_ref) => normalize_reference(&raw_ref, input.reference_format)?,
            None => generate_invoice_reference(invoice_number, input.reference_format)?,
        };

        // Compute 54-digit Finnish virtual barcode automatically when seller IBAN is configured
        // and this is a positive-amount payable invoice (credit notes have no payment barcode).
        let virtual_barcode = if input.kind == InvoiceKind::Invoice && total_gross > Decimal::ZERO {
            if let Some(ref iban) = org.iban {
                build_virtual_barcode(iban, total_gross, &reference_number, Some(input.due_date))
                    .ok()
            } else {
                None
            }
        } else {
            None
        };

        let buyer_vat_id = clean_vat_id(input.buyer_vat_id.as_deref())?;
        let credited_buyer_id = match credited_id.as_deref() {
            Some(id) => credited_buyer_business_id(&self.conn, id)?,
            None => None,
        };
        let old_buyer_id = existing.and_then(|inv| {
            invoice_business_id_issue(inv)?;
            inv.buyer_business_id.clone()
        });
        let typed_id = clean_opt(input.buyer_business_id.as_deref());
        let buyer_business_id = clean_business_id(
            typed_id.as_deref(),
            input.buyer_country.as_deref(),
            buyer_vat_id.as_deref(),
            [credited_buyer_id, old_buyer_id]
                .iter()
                .flatten()
                .map(|id| id.trim())
                .find(|id| Some(*id) == typed_id.as_deref()),
        )?;

        Ok(PreparedInvoice {
            buyer_name: buyer_name.to_string(),
            buyer_business_id,
            buyer_vat_id,
            // Nothing is paid on a credit note.
            late_interest_pct: match input.kind {
                InvoiceKind::Invoice => clean_late_interest(input.late_interest_pct.as_deref())?,
                InvoiceKind::CreditNote => None,
            },
            receivable_account_code: rec_code.to_string(),
            reference_number,
            virtual_barcode,
            subtotal_net,
            total_vat,
            total_gross,
            lines: prepared_lines,
        })
    }

    /// Create a new mutable draft invoice (*laskuluonnos*).
    pub fn create_invoice(&mut self, input: &InvoiceInput) -> Result<Invoice, StorageError> {
        // The number is chosen under the write lock, so another program can't take it in between.
        let tx = begin_immediate(&self.conn)?;
        let invoice_number = match input.invoice_number {
            Some(n) => {
                check_invoice_number(n)?;
                n
            }
            None => self.next_invoice_number()?,
        };
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM invoices WHERE invoice_number = ?1)",
            [invoice_number],
            |r| r.get(0),
        )?;
        if exists {
            return Err(StorageError::DuplicateInvoiceNumber(invoice_number));
        }

        let prep = self.prepare_invoice_fields(input, invoice_number, None)?;
        let id = format!("inv-{}", Uuid::new_v4());
        let now = Utc::now().to_rfc3339();

        tx.execute(
            "INSERT INTO invoices (
                id, fiscal_year_id, invoice_number, status, kind, language, credits_invoice_id,
                contact_id, buyer_name, buyer_business_id, buyer_address, buyer_postal_code,
                buyer_city, buyer_country, buyer_email, issue_date, due_date, delivery_date,
                payment_terms_days, late_interest_pct, our_reference, your_reference,
                reference_format, reference_number, virtual_barcode, receivable_account_code,
                notes, voucher_id, staged_voucher_id, receipt_id, subtotal_net, total_vat,
                total_gross, issued_at, paid_at, created_at, updated_at, buyer_vat_id
             ) VALUES (
                ?1, ?2, ?3, 'draft', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, NULL, NULL, NULL, ?27, ?28, ?29,
                NULL, NULL, ?30, ?31, ?32
             )",
            params![
                id,
                input.fiscal_year_id,
                invoice_number,
                input.kind.as_str(),
                input.language.as_str(),
                clean_opt(input.credits_invoice_id.as_deref()),
                clean_opt(input.contact_id.as_deref()),
                prep.buyer_name,
                prep.buyer_business_id,
                clean_opt(input.buyer_address.as_deref()),
                clean_opt(input.buyer_postal_code.as_deref()),
                clean_opt(input.buyer_city.as_deref()),
                clean_country(input.buyer_country.as_deref()),
                clean_opt(input.buyer_email.as_deref()),
                input.issue_date.format("%Y-%m-%d").to_string(),
                input.due_date.format("%Y-%m-%d").to_string(),
                input
                    .delivery_date
                    .map(|d| d.format("%Y-%m-%d").to_string()),
                input.payment_terms_days,
                prep.late_interest_pct,
                clean_opt(input.our_reference.as_deref()),
                clean_opt(input.your_reference.as_deref()),
                input.reference_format.as_str(),
                prep.reference_number,
                prep.virtual_barcode,
                prep.receivable_account_code,
                clean_opt(input.notes.as_deref()),
                format!("{:.2}", prep.subtotal_net),
                format!("{:.2}", prep.total_vat),
                format!("{:.2}", prep.total_gross),
                now,
                now,
                prep.buyer_vat_id,
            ],
        )?;

        for line in &prep.lines {
            tx.execute(
                "INSERT INTO invoice_lines (
                    id, invoice_id, line_no, description, quantity, unit, unit_price_net,
                    vat_code, vat_rate, account_code, line_net, line_vat, line_gross
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    line.id,
                    id,
                    line.line_no,
                    line.description,
                    line.quantity.to_string(),
                    line.unit,
                    line.unit_price_net.to_string(),
                    line.vat_code,
                    line.vat_rate.to_string(),
                    line.account_code,
                    format!("{:.2}", line.line_net),
                    format!("{:.2}", line.line_vat),
                    format!("{:.2}", line.line_gross),
                ],
            )?;
        }

        tx.commit()?;
        self.get_invoice(&id)
    }

    /// Update an existing draft invoice. Fails if the invoice has already been finalized.
    pub fn update_invoice(
        &mut self,
        id: &str,
        input: &InvoiceInput,
    ) -> Result<Invoice, StorageError> {
        self.update_invoice_if_unchanged(id, input, None)
    }

    /// Like [`Self::update_invoice`], but refused if the draft's `updated_at` is no longer
    /// `opened_version`, the one it had when the user opened it for editing.
    pub fn update_invoice_if_unchanged(
        &mut self,
        id: &str,
        input: &InvoiceInput,
        opened_version: Option<DateTime<Utc>>,
    ) -> Result<Invoice, StorageError> {
        let existing = self.get_invoice(id)?;
        if opened_version.is_some_and(|v| v != existing.updated_at) {
            return Err(StorageError::InvoiceDraftChanged(existing.invoice_number));
        }
        if existing.status != InvoiceStatus::Draft {
            return Err(StorageError::InvoiceAlreadyFinalized(id.to_string()));
        }
        let invoice_number = input.invoice_number.unwrap_or(existing.invoice_number);
        if invoice_number != existing.invoice_number {
            check_invoice_number(invoice_number)?;
        }
        if invoice_number != existing.invoice_number {
            let exists: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM invoices WHERE invoice_number = ?1 AND id != ?2)",
                params![invoice_number, id],
                |r| r.get(0),
            )?;
            if exists {
                return Err(StorageError::DuplicateInvoiceNumber(invoice_number));
            }
        }

        let prep = self.prepare_invoice_fields(input, invoice_number, Some(&existing))?;
        let now = next_draft_version(existing.updated_at).to_rfc3339();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // The draft was read before the write lock, so another program may have changed it.
        check_draft_version(&tx, &existing)?;
        tx.execute(
            "UPDATE invoices SET
                fiscal_year_id = ?1, invoice_number = ?2, kind = ?3, language = ?4,
                credits_invoice_id = ?5, contact_id = ?6, buyer_name = ?7, buyer_business_id = ?8,
                buyer_address = ?9, buyer_postal_code = ?10, buyer_city = ?11, buyer_country = ?12,
                buyer_email = ?13, issue_date = ?14, due_date = ?15, delivery_date = ?16,
                payment_terms_days = ?17, late_interest_pct = ?18, our_reference = ?19,
                your_reference = ?20, reference_format = ?21, reference_number = ?22,
                virtual_barcode = ?23, receivable_account_code = ?24, notes = ?25,
                subtotal_net = ?26, total_vat = ?27, total_gross = ?28, updated_at = ?29,
                buyer_vat_id = ?30
             WHERE id = ?31",
            params![
                input.fiscal_year_id,
                invoice_number,
                input.kind.as_str(),
                input.language.as_str(),
                clean_opt(input.credits_invoice_id.as_deref()),
                clean_opt(input.contact_id.as_deref()),
                prep.buyer_name,
                prep.buyer_business_id,
                clean_opt(input.buyer_address.as_deref()),
                clean_opt(input.buyer_postal_code.as_deref()),
                clean_opt(input.buyer_city.as_deref()),
                clean_country(input.buyer_country.as_deref()),
                clean_opt(input.buyer_email.as_deref()),
                input.issue_date.format("%Y-%m-%d").to_string(),
                input.due_date.format("%Y-%m-%d").to_string(),
                input
                    .delivery_date
                    .map(|d| d.format("%Y-%m-%d").to_string()),
                input.payment_terms_days,
                prep.late_interest_pct,
                clean_opt(input.our_reference.as_deref()),
                clean_opt(input.your_reference.as_deref()),
                input.reference_format.as_str(),
                prep.reference_number,
                prep.virtual_barcode,
                prep.receivable_account_code,
                clean_opt(input.notes.as_deref()),
                format!("{:.2}", prep.subtotal_net),
                format!("{:.2}", prep.total_vat),
                format!("{:.2}", prep.total_gross),
                now,
                prep.buyer_vat_id,
                id,
            ],
        )?;

        tx.execute("DELETE FROM invoice_lines WHERE invoice_id = ?1", [id])?;
        for line in &prep.lines {
            tx.execute(
                "INSERT INTO invoice_lines (
                    id, invoice_id, line_no, description, quantity, unit, unit_price_net,
                    vat_code, vat_rate, account_code, line_net, line_vat, line_gross
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    line.id,
                    id,
                    line.line_no,
                    line.description,
                    line.quantity.to_string(),
                    line.unit,
                    line.unit_price_net.to_string(),
                    line.vat_code,
                    line.vat_rate.to_string(),
                    line.account_code,
                    format!("{:.2}", line.line_net),
                    format!("{:.2}", line.line_vat),
                    format!("{:.2}", line.line_gross),
                ],
            )?;
        }

        tx.commit()?;
        self.get_invoice(id)
    }

    /// Delete a draft invoice. Finalized invoices cannot be deleted (protected by domain check & SQLite trigger).
    pub fn delete_invoice(&mut self, id: &str) -> Result<(), StorageError> {
        self.delete_invoice_if_unchanged(id, None)
    }

    /// Like [`Self::delete_invoice`], but refused if the draft's `updated_at` is no longer
    /// `seen_version`, the one the user was shown.
    pub fn delete_invoice_if_unchanged(
        &mut self,
        id: &str,
        seen_version: Option<DateTime<Utc>>,
    ) -> Result<(), StorageError> {
        let existing = self.get_invoice(id)?;
        if seen_version.is_some_and(|v| v != existing.updated_at) {
            return Err(StorageError::InvoiceDraftChanged(existing.invoice_number));
        }
        if existing.status != InvoiceStatus::Draft {
            return Err(StorageError::InvoiceAlreadyFinalized(id.to_string()));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_draft_version(&tx, &existing)?;
        tx.execute("DELETE FROM invoices WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Refuse a draft with too many lines or too long texts, which an earlier version may have saved.
    /// Finalized invoices are not checked: they must stay usable.
    pub fn check_invoice_size(&self, inv: &Invoice) -> Result<(), StorageError> {
        if inv.status == InvoiceStatus::Draft {
            let credited = inv.credits_invoice_id.as_deref();
            inv.check_size(credited_line_count(&self.conn, inv.kind, credited)?)?;
        }
        Ok(())
    }

    /// Return a preview copy of an invoice with refreshed virtual barcode (from current seller IBAN)
    /// ready for offline Typst PDF rendering right before [`Self::finalize_invoice`].
    pub fn prepare_invoice_for_pdf(&self, id: &str) -> Result<Invoice, StorageError> {
        let mut inv = self.get_invoice(id)?;
        if inv.status == InvoiceStatus::Draft {
            let org = self.organization()?;
            if inv.kind == InvoiceKind::Invoice && inv.total_gross > Decimal::ZERO {
                if let Some(ref iban) = org.iban {
                    inv.virtual_barcode = build_virtual_barcode(
                        iban,
                        inv.total_gross,
                        &inv.reference_number,
                        Some(inv.due_date),
                    )
                    .ok();
                }
            }
            self.check_invoice_size(&inv)?;
            settle_late_interest(&mut inv)?;
            check_printed_details(&self.conn, &org, &inv)?;
            inv.status = InvoiceStatus::Issued;
        }
        Ok(inv)
    }

    /// Finalize a draft invoice (`draft` -> `issued`), optionally staging or committing the
    /// corresponding balanced double-entry `MY` sales voucher and embedding the invoice PDF.
    pub fn finalize_invoice(
        &mut self,
        id: &str,
        booking_mode: InvoiceBookingMode,
        pdf_bytes: Option<&[u8]>,
    ) -> Result<FinalizedInvoice, StorageError> {
        let draft = self.get_invoice(id)?;
        self.finalize_invoice_as_seen(&draft, booking_mode, false, pdf_bytes)
    }

    /// Like [`Self::finalize_invoice`], but refused if the draft is no longer exactly `seen`, the
    /// one that the user was shown or `pdf_bytes` was made from. `updated_at` alone does not tell
    /// that: another credit note of the same invoice can change the VAT of a draft credit note.
    ///
    /// `by_delivery_date` dates the sales voucher by the delivery date instead of the invoice date. It
    /// is refused unless [`Self::delivery_booking_year`] gives a fiscal year.
    pub fn finalize_invoice_as_seen(
        &mut self,
        seen: &Invoice,
        booking_mode: InvoiceBookingMode,
        by_delivery_date: bool,
        pdf_bytes: Option<&[u8]>,
    ) -> Result<FinalizedInvoice, StorageError> {
        let id = seen.id.as_str();
        // `seen` may come from the user interface, so only the ledger's own copy is used.
        let draft = self.get_invoice(id)?;
        if draft != *seen {
            return Err(StorageError::InvoiceDraftChanged(draft.invoice_number));
        }
        let mut inv = draft.clone();
        if inv.status != InvoiceStatus::Draft {
            return Err(StorageError::InvoiceAlreadyFinalized(id.to_string()));
        }
        self.check_invoice_size(&inv)?;
        if let Some(credited) = inv
            .credits_invoice_id
            .as_deref()
            .filter(|_| inv.kind == InvoiceKind::CreditNote)
        {
            // An earlier version may have saved the draft.
            check_credit_note_date(&self.conn, credited, inv.issue_date)?;
        }
        if let Some((reason, issue)) = inv.buyer_vat_id_issue() {
            return Err(StorageError::BuyerVatIdNeeded { reason, issue });
        }
        let delivery_booking = if by_delivery_date {
            let year = match booking_mode {
                InvoiceBookingMode::None => None,
                _ => self.delivery_booking_year(&inv)?,
            };
            match (year, inv.delivery_date) {
                (Some(year), Some(date)) => Some((year.id, date)),
                _ => return Err(StorageError::DeliveryDateNotForVoucher(inv.invoice_number)),
            }
        } else {
            None
        };
        settle_late_interest(&mut inv)?;
        let org = self.organization()?;
        check_printed_details(&self.conn, &org, &inv)?;
        let vat_codes: HashMap<String, VatCode> = self
            .list_vat_codes()?
            .into_iter()
            .map(|v| (v.code.clone(), v))
            .collect();
        // Again here, because an earlier version may have saved the draft.
        let vat_context = InvoiceVatContext {
            vat_codes: &vat_codes,
            credited_invoice_id: inv
                .credits_invoice_id
                .as_deref()
                .filter(|_| inv.kind == InvoiceKind::CreditNote),
            supply_date: inv.delivery_date.unwrap_or(inv.issue_date),
            vat_registered: org.vat_registered,
        };
        for line in &mut inv.lines {
            line.vat_code = fit_sales_vat_code(
                &self.conn,
                &vat_context,
                line.line_no,
                line.vat_code.as_deref(),
                line.vat_rate,
            )?;
        }

        let pdf_filename = inv.pdf_filename();
        if let Some(bytes) = pdf_bytes {
            ReceiptMimeType::Pdf.validate_content(&pdf_filename, bytes)?;
        }

        // Refresh virtual barcode from current seller IBAN
        if inv.kind == InvoiceKind::Invoice && inv.total_gross > Decimal::ZERO {
            if let Some(ref iban) = org.iban {
                inv.virtual_barcode = build_virtual_barcode(
                    iban,
                    inv.total_gross,
                    &inv.reference_number,
                    Some(inv.due_date),
                )
                .ok();
            }
        }

        // Prepare voucher draft when booking is requested
        let prepared_voucher: Option<VoucherDraft> = match booking_mode {
            InvoiceBookingMode::None => None,
            InvoiceBookingMode::StageVoucher | InvoiceBookingMode::CommitVoucher => {
                let default_vat_acc = self
                    .default_vat_payable_account()
                    .unwrap_or_else(|_| "2939".to_string());
                let series = match self.single_series_code()? {
                    Some(code) => code,
                    None => {
                        let all_series = self.list_voucher_series()?;
                        if all_series.iter().any(|s| s.code == "MY") {
                            "MY".to_string()
                        } else {
                            "MU".to_string()
                        }
                    }
                };
                let mut draft =
                    inv.build_sales_voucher_draft(&vat_codes, &default_vat_acc, &series)?;
                if let Some((year, date)) = &delivery_booking {
                    draft.fiscal_year_id = year.clone();
                    draft.entry_date = *date;
                }
                Some(draft)
            }
        };

        let now_dt = Utc::now();
        let now_str = now_dt.to_rfc3339();

        let tx = begin_immediate(&self.conn)?;

        // The draft was read before the write lock, so another program may have changed it.
        let current = load_invoice(&tx, id)?;
        if current.status != InvoiceStatus::Draft {
            return Err(StorageError::InvoiceAlreadyFinalized(id.to_string()));
        }
        if current != draft {
            return Err(StorageError::InvoiceDraftChanged(inv.invoice_number));
        }
        // The same goes for the period of the delivery date. A draft in a locked one can't be approved.
        if let Some((year, _)) = &delivery_booking {
            let still = self.delivery_booking_year(&current)?;
            if still.is_none_or(|y| y.id != *year) {
                return Err(StorageError::DeliveryDateNotForVoucher(inv.invoice_number));
            }
        }
        for (line, saved) in inv.lines.iter().zip(&draft.lines) {
            if line.vat_code != saved.vat_code {
                tx.execute(
                    "UPDATE invoice_lines SET vat_code = ?1 WHERE id = ?2",
                    params![line.vat_code, line.id],
                )?;
            }
        }
        // From here on the reason no longer follows the VAT code and account.
        for line in &inv.lines {
            if let Some(reason) = line.vat_reason {
                tx.execute(
                    "UPDATE invoice_lines SET reverse_charge = ?1, vat_reason = ?2 WHERE id = ?3",
                    params![line.reverse_charge, reason.as_str(), line.id],
                )?;
            }
        }
        if inv.kind == InvoiceKind::CreditNote {
            check_credit_limit(&tx, &inv)?;
            // The VAT may have been fitted to what is left of the invoice.
            for line in &inv.lines {
                tx.execute(
                    "UPDATE invoice_lines SET line_vat = ?1, line_gross = ?2 WHERE id = ?3",
                    params![
                        format!("{:.2}", line.line_vat),
                        format!("{:.2}", line.line_gross),
                        line.id
                    ],
                )?;
            }
            tx.execute(
                "UPDATE invoices SET total_vat = ?1, total_gross = ?2 WHERE id = ?3",
                params![
                    format!("{:.2}", inv.total_vat),
                    format!("{:.2}", inv.total_gross),
                    id
                ],
            )?;
        }

        let prepared_voucher = match prepared_voucher {
            Some(_) if inv.kind == InvoiceKind::CreditNote && credits_unbooked_sale(&tx, &inv)? => {
                None
            }
            Some(voucher) if booking_mode == InvoiceBookingMode::CommitVoucher => {
                Some(self.validate_voucher_draft_internal(&voucher)?)
            }
            Some(voucher) => {
                // The draft could never be approved, and the invoice can't be changed any more.
                self.check_date_is_open(&voucher.fiscal_year_id, voucher.entry_date)?;
                Some(voucher)
            }
            None => None,
        };

        let mut committed_voucher: Option<Voucher> = None;
        let mut created_staged_id: Option<String> = None;
        let mut stored_receipt: Option<ReceiptMeta> = None;

        match (booking_mode, prepared_voucher) {
            (InvoiceBookingMode::CommitVoucher, Some(validated)) => {
                let v = commit_validated_voucher_in_tx(&tx, validated)?;
                if let Some(bytes) = pdf_bytes {
                    let meta = store_and_attach_receipt_in_tx(
                        &tx,
                        &v.id,
                        &pdf_filename,
                        ReceiptMimeType::Pdf,
                        bytes,
                    )?;
                    stored_receipt = Some(meta);
                }
                committed_voucher = Some(v);
            }
            (InvoiceBookingMode::StageVoucher, Some(draft)) => {
                let staged_id = format!("sv-{}", Uuid::new_v4());
                let notes = format!(
                    "Luotu laskusta {} (viite {}, eräpäivä {}).",
                    inv.display_title(),
                    inv.formatted_reference(),
                    inv.due_date.format("%d.%m.%Y")
                );
                tx.execute(
                    "INSERT INTO staged_vouchers
                        (id, fiscal_year_id, series_code, entry_date, description, reference,
                         corrects_voucher_id, source, notes, status, committed_voucher_id,
                         created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 'invoice', ?7, 'pending', NULL, ?8, ?9)",
                    params![
                        staged_id,
                        draft.fiscal_year_id,
                        draft.series_code,
                        draft.entry_date.format("%Y-%m-%d").to_string(),
                        draft.description,
                        draft.reference,
                        notes,
                        now_str,
                        now_str,
                    ],
                )?;
                for (idx, line) in draft.lines.iter().enumerate() {
                    tx.execute(
                        "INSERT INTO staged_voucher_lines
                            (id, staged_voucher_id, line_no, account_code, side, amount,
                             description, vat_code, vat_rate, vat_amount)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        params![
                            format!("svl-{}", Uuid::new_v4()),
                            staged_id,
                            (idx + 1) as i64,
                            line.account_code,
                            line.side.as_str(),
                            format!("{:.2}", line.amount),
                            line.description,
                            line.vat_code,
                            line.vat_rate.map(|r| r.normalize().to_string()),
                            line.vat_amount.map(|a| format!("{:.2}", a)),
                        ],
                    )?;
                }
                if let Some(bytes) = pdf_bytes {
                    let srcpt_id = format!("srcpt-{}", Uuid::new_v4());
                    let sha = compute_sha256_hex(bytes);
                    tx.execute(
                        "INSERT INTO staged_voucher_receipts
                            (id, staged_voucher_id, filename, mime_type, sha256_hex, byte_size, content, attached_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            srcpt_id,
                            staged_id,
                            pdf_filename,
                            ReceiptMimeType::Pdf.as_str(),
                            sha,
                            bytes.len() as i64,
                            bytes,
                            now_str,
                        ],
                    )?;
                }
                created_staged_id = Some(staged_id);
            }
            _ => {}
        }

        tx.execute(
            "UPDATE invoices SET
                status = 'issued',
                virtual_barcode = ?1,
                voucher_id = ?2,
                staged_voucher_id = ?3,
                receipt_id = ?4,
                issued_at = ?5,
                updated_at = ?6,
                late_interest_pct = ?7
             WHERE id = ?8",
            params![
                inv.virtual_barcode,
                committed_voucher.as_ref().map(|v| v.id.as_str()),
                created_staged_id.as_deref(),
                stored_receipt.as_ref().map(|r| r.id.as_str()),
                now_str,
                now_str,
                inv.late_interest_pct,
                id,
            ],
        )?;

        if inv.kind == InvoiceKind::CreditNote {
            if let Some(ref orig_id) = inv.credits_invoice_id {
                // What the customer still owes stays open after a partial credit.
                if load_invoice(&tx, orig_id)?.status == InvoiceStatus::Credited {
                    tx.execute(
                        "UPDATE invoices SET status = 'credited', updated_at = ?1
                         WHERE id = ?2 AND status IN ('issued', 'paid')",
                        params![now_str, orig_id],
                    )?;
                }
            }
        }

        tx.commit()?;

        let finalized = self.get_invoice(id)?;
        let staged_voucher = match created_staged_id {
            Some(sid) => Some(self.get_staged_voucher(&sid)?),
            None => None,
        };
        Ok(FinalizedInvoice {
            invoice: finalized,
            voucher: committed_voucher,
            staged_voucher,
            receipt: stored_receipt,
        })
    }

    /// Mark an issued invoice as paid on `paid_at` without creating a ledger voucher.
    pub fn mark_invoice_paid(
        &mut self,
        id: &str,
        paid_at: NaiveDate,
    ) -> Result<Invoice, StorageError> {
        let settled = self.record_invoice_payment(id, paid_at, None, false, None)?;
        Ok(settled.invoice)
    }

    /// Pick a sensible default bank account code (`1910` -> `1900` -> first active `CashAndBank` asset).
    pub fn default_bank_account(&self) -> Result<String, StorageError> {
        let accounts = self.list_accounts()?;
        for preferred in ["1910", "1900"] {
            if accounts
                .iter()
                .any(|a| a.code == preferred && a.is_active && !a.is_heading)
            {
                return Ok(preferred.to_string());
            }
        }
        accounts
            .into_iter()
            .find(|a| {
                a.is_active
                    && !a.is_heading
                    && a.account_type == AccountType::Asset
                    && a.report_group == ReportGroup::CashAndBank
            })
            .map(|a| a.code)
            .ok_or_else(|| StorageError::NoSuitableAccount("pankkitiliä"))
    }

    /// Compute open receivables & aging (*Myyntireskontra*) as of `as_of`. `fiscal_year_id` limits
    /// the invoices, not the credit notes that reduce them. The open invoices it leaves out are in
    /// `excluded_open_count` and `excluded_open_gross`.
    pub fn receivables_summary(
        &self,
        fiscal_year_id: Option<&str>,
        as_of: NaiveDate,
    ) -> Result<ReceivablesSummary, StorageError> {
        let (included, excluded): (Vec<_>, Vec<_>) = self
            .list_current_invoices(fiscal_year_id)?
            .into_iter()
            .partition(|i| fiscal_year_id.is_none_or(|fy| i.fiscal_year_id == fy));
        let excluded = compute_receivables_summary(&excluded, as_of)?;
        Ok(ReceivablesSummary {
            excluded_open_count: excluded.open_count,
            excluded_open_gross: excluded.total_open_gross,
            ..compute_receivables_summary(&included, as_of)?
        })
    }

    /// List all open (`Issued`, non-credit-note) sales invoices across the ledger (or one fiscal year)
    /// for bank statement payment reconciliation.
    pub fn list_open_invoices(
        &self,
        fiscal_year_id: Option<&str>,
    ) -> Result<Vec<Invoice>, StorageError> {
        Ok(self
            .list_invoices(fiscal_year_id, Some(InvoiceStatus::Issued))?
            .into_iter()
            .filter(|i| i.kind == InvoiceKind::Invoice)
            .collect())
    }

    /// Payroll liabilities that no committed voucher has settled yet, over all fiscal years.
    pub fn payroll_payables(&self) -> Result<PayrollPayables, StorageError> {
        let mut vouchers = Vec::new();
        let accounts = self.list_accounts()?;
        let types: HashMap<&str, AccountType> = accounts
            .iter()
            .map(|a| (a.code.as_str(), a.account_type))
            .collect();
        // The credits behind an opening balance are already in the earlier year, so the opening
        // voucher, later changes carried to it and any full reversal of them are left out.
        let corrections = self.difference_vouchers()?;
        let mut carried_forward: HashMap<String, Voucher> = HashMap::new();
        for (idx, fy) in self.list_fiscal_years()?.iter().enumerate() {
            let mut in_year = self.list_vouchers(&fy.id, None, None)?;
            // A correction is always committed after the voucher it corrects.
            in_year.sort_by_key(|v| (v.committed_at, v.voucher_number));
            for v in in_year {
                let adjusts_carried = v
                    .corrects_voucher_id
                    .as_ref()
                    .and_then(|id| carried_forward.get(id))
                    .is_some_and(|original| {
                        is_full_reversal(&v, original) || corrections.contains(&v.id)
                    });
                if adjusts_carried || (idx > 0 && is_carried_forward(&v, fy, &types)) {
                    carried_forward.insert(v.id.clone(), v);
                } else {
                    vouchers.push(v);
                }
            }
        }
        Ok(PayrollPayables::new(&vouchers, &accounts))
    }

    /// Atomically settle an open `Issued` invoice as `Paid` on `paid_at`, optionally committing the
    /// balanced `PA` bank receipt voucher (`Debit bank / Credit 1701` for accrual invoices, or full
    /// sales+VAT voucher for cash-basis invoices) inside the same `BEGIN IMMEDIATE` transaction.
    ///
    /// The payment is what is open after credit notes. `expected_open` is the amount the user was
    /// shown; nothing is written if it is no longer the open amount.
    ///
    /// Without a `bank_account` the voucher uses [`Self::default_bank_account`]. A blank one is an
    /// error.
    pub fn record_invoice_payment(
        &mut self,
        id: &str,
        paid_at: NaiveDate,
        bank_account: Option<&str>,
        create_voucher: bool,
        expected_open: Option<Decimal>,
    ) -> Result<SettledInvoice, StorageError> {
        let tx = begin_immediate(&self.conn)?;
        let inv = load_invoice(&tx, id)?;
        ensure_open(&inv)?;

        let validated_voucher: Option<VoucherDraft> = if create_voucher {
            let bank = match bank_account.map(str::trim) {
                // Not the default: the caller has a field for the account, and it is empty.
                Some("") => return Err(StorageError::BankAccountMissing),
                Some(b) => b.to_string(),
                None => self.default_bank_account()?,
            };
            // Resolve the open fiscal year covering `paid_at`, falling back to the invoice's FY
            let fys = self.list_fiscal_years()?;
            let target_fy_id = fys
                .iter()
                .find(|fy| {
                    fy.status == PeriodStatus::Open
                        && paid_at >= fy.start_date
                        && paid_at <= fy.end_date
                })
                .map(|fy| fy.id.clone())
                .unwrap_or_else(|| inv.fiscal_year_id.clone());

            let vat_codes: HashMap<String, VatCode> = self
                .list_vat_codes()?
                .into_iter()
                .map(|v| (v.code.clone(), v))
                .collect();
            let default_vat_acc = self
                .default_vat_payable_account()
                .unwrap_or_else(|_| "2939".to_string());
            let series = match self.single_series_code()? {
                Some(code) => code,
                None => {
                    let all_series = self.list_voucher_series()?;
                    if all_series.iter().any(|s| s.code == "PA") {
                        "PA".to_string()
                    } else {
                        "MU".to_string()
                    }
                }
            };
            let draft = inv.build_payment_voucher_draft(
                &target_fy_id,
                paid_at,
                &bank,
                &vat_codes,
                &default_vat_acc,
                &series,
            )?;
            Some(self.validate_voucher_draft_internal(&draft)?)
        } else {
            None
        };

        let committed_voucher = match validated_voucher {
            Some(v) => Some(commit_validated_voucher_in_tx(&tx, v)?),
            None => None,
        };
        settle_invoice_in_tx(
            &tx,
            &inv,
            paid_at,
            committed_voucher.as_ref(),
            expected_open,
        )?;
        // Read under the write lock: a credit note finalized after it is not part of this payment.
        let updated = load_invoice(&tx, id)?;
        tx.commit()?;

        Ok(SettledInvoice {
            invoice: updated,
            paid_amount: inv.open_gross,
            payment_voucher: committed_voucher,
        })
    }

    /// Atomically commit a bank statement voucher (`PA`) and reconcile a matched `Issued` invoice
    /// as `Paid` with `payment_voucher_id` linked inside a single `BEGIN IMMEDIATE` transaction.
    pub fn commit_voucher_and_reconcile_invoice(
        &mut self,
        draft: VoucherDraft,
        invoice_id: &str,
    ) -> Result<(Voucher, Invoice), StorageError> {
        let paid_at = draft.entry_date;
        let tx = begin_immediate(&self.conn)?;
        let inv = load_invoice(&tx, invoice_id)?;
        let validated = self.validate_voucher_draft_internal(&draft)?;
        let voucher = commit_validated_voucher_in_tx(&tx, validated)?;
        settle_invoice_in_tx(&tx, &inv, paid_at, Some(&voucher), None)?;
        tx.commit()?;

        let updated = self.get_invoice(invoice_id)?;
        Ok((voucher, updated))
    }

    /// Create a draft credit note (*hyvityslasku*) reversing an issued or paid invoice.
    pub fn create_credit_note_draft(
        &mut self,
        original_invoice_id: &str,
        issue_date: NaiveDate,
        notes: Option<String>,
    ) -> Result<Invoice, StorageError> {
        let orig = self.get_invoice(original_invoice_id)?;
        if orig.kind != InvoiceKind::Invoice {
            return Err(
                DomainError::InvalidInvoice("Hyvityslaskua ei voi hyvittää.".into()).into(),
            );
        }
        if !matches!(orig.status, InvoiceStatus::Issued | InvoiceStatus::Paid) {
            return Err(DomainError::InvalidInvoice(format!(
                "Vain lähetetyn tai maksetun laskun voi hyvittää. Tämän laskun tila on {}.",
                orig.status.fi_label()
            ))
            .into());
        }
        let mut input = orig.build_credit_note_input(issue_date, notes);
        // An invoice finalized before version 0.17 has no VAT number and may have the wrong
        // country, but the credit note needs them.
        if input.buyer_vat_id.is_none() && orig.vat_reasons().is_empty() {
            let eu_service_accounts = eu_service_sales_accounts(&self.conn)?;
            let vat_codes = self.list_vat_codes()?;
            let contact = input.contact_id.as_deref().map(|id| self.get_contact(id));
            if let Some(Ok(contact)) = contact {
                let needed = input.lines.iter().any(|l| {
                    let is_eu_account = eu_service_accounts.contains(&l.account_code);
                    let code = l.vat_code.as_ref();
                    let vat_code = code.and_then(|c| vat_codes.iter().find(|v| v.code == *c));
                    l.vat_rate.is_zero()
                        && VatReason::of_zero_rated_sale(vat_code, is_eu_account).is_some()
                });
                if needed && contact.vat_id.is_some() {
                    input.buyer_vat_id = contact.vat_id;
                    input.buyer_country = Some(contact.country);
                }
            }
        }
        // An invoice of an earlier year is credited in the year of the credit note, or the credit
        // note could not be booked.
        input.fiscal_year_id = self.fiscal_year_on(issue_date, &orig.fiscal_year_id)?;
        self.create_invoice(&input)
    }

    /// A note for the user when the goods or services of an invoice are delivered in another fiscal
    /// year than the one it is booked in. During a fiscal year sales may be booked by invoice date,
    /// but not across its end. A credit note keeps the date of the original, so it needs no note.
    pub fn delivery_year_note(&self, inv: &Invoice) -> Result<Option<String>, StorageError> {
        let Some(date) = inv.delivery_date else {
            return Ok(None);
        };
        let fy = self.get_fiscal_year(&inv.fiscal_year_id)?;
        if inv.kind == InvoiceKind::CreditNote || (fy.start_date..=fy.end_date).contains(&date) {
            return Ok(None);
        }
        Ok(Some(format!(
            "the delivery date {date} is not in the invoice's fiscal year {}. The sales voucher is dated {}, the invoice date. Check which fiscal year and VAT period the sale belongs to.",
            fy.name, inv.issue_date
        )))
    }

    /// The fiscal year where the sales voucher of an invoice draft can be booked by its delivery date: one
    /// that ended before the invoice date, if the year and its VAT period on that day are open.
    /// No later year may be locked: its opening balances could no longer be corrected.
    ///
    /// During a fiscal year VAT may follow the invoice date, but sales that are not invoiced when the
    /// year ends belong to that year (section 136 of the VAT Act). This does not apply to goods sold to
    /// other EU countries, whose month is set by section 138 a, or to cash-basis VAT (section 137),
    /// where the sale is booked only when it is paid.
    pub fn delivery_booking_year(&self, inv: &Invoice) -> Result<Option<FiscalYear>, StorageError> {
        let Some(date) = inv.delivery_date else {
            return Ok(None);
        };
        let is_eu_goods = |l: &InvoiceLine| l.vat_reason == Some(VatReason::EuGoods);
        if inv.status != InvoiceStatus::Draft
            || inv.kind == InvoiceKind::CreditNote
            || inv.lines.iter().any(is_eu_goods)
        {
            return Ok(None);
        }
        let years = self.list_fiscal_years()?;
        if years
            .iter()
            .any(|fy| fy.status == PeriodStatus::Locked && fy.start_date > date)
        {
            return Ok(None);
        }
        let year = years.into_iter().find(|fy| {
            fy.status == PeriodStatus::Open
                && (fy.start_date..=fy.end_date).contains(&date)
                && fy.end_date < inv.issue_date
        });
        let Some(year) = year else {
            return Ok(None);
        };
        let is_vat_locked = self.list_vat_periods(&year.id)?.iter().any(|p| {
            p.status == PeriodStatus::Locked && (p.start_date..=p.end_date).contains(&date)
        });
        Ok((!is_vat_locked).then_some(year))
    }

    /// The id of the fiscal year that `date` is in, preferably an open one, or else `fallback`.
    pub fn fiscal_year_on(&self, date: NaiveDate, fallback: &str) -> Result<String, StorageError> {
        let years = self.list_fiscal_years()?;
        let mut on_date = years
            .iter()
            .filter(|fy| (fy.start_date..=fy.end_date).contains(&date));
        let found = on_date
            .clone()
            .find(|fy| fy.status == PeriodStatus::Open)
            .or_else(|| on_date.next());
        Ok(found.map_or_else(|| fallback.to_string(), |fy| fy.id.clone()))
    }

    /// The id of the fiscal year for an entry dated `date`. The caller's `chosen` year wins, but
    /// is refused if the date is not in it. Without one it is the year of the date, or the latest
    /// open year if the date is in none: a draft can wait there, and booking it is refused.
    pub fn fiscal_year_for_entry(
        &self,
        date: NaiveDate,
        chosen: Option<&str>,
    ) -> Result<String, StorageError> {
        if let Some(id) = chosen {
            let fy = self.get_fiscal_year(id)?;
            if !(fy.start_date..=fy.end_date).contains(&date) {
                return Err(DomainError::DateOutsideFiscalYear {
                    entry_date: date,
                    start_date: fy.start_date,
                    end_date: fy.end_date,
                }
                .into());
            }
            return Ok(fy.id);
        }
        let years = self.list_fiscal_years()?;
        let latest = years
            .iter()
            .rfind(|fy| fy.status == PeriodStatus::Open)
            .or(years.last())
            .ok_or(StorageError::NoOpenFiscalYear(date))?;
        self.fiscal_year_on(date, &latest.id)
    }
}

fn insert_vat_period_lock(
    conn: &Connection,
    fiscal_year_id: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    net_vat_payable: Option<Decimal>,
) -> Result<PeriodLock, StorageError> {
    let id = format!("vat-{}", Uuid::new_v4());
    let now = Utc::now();
    let net_str = net_vat_payable.map(|d| format!("{:.2}", d));
    conn.execute(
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

pub(crate) fn has_column(conn: &Connection, table: &str, col: &str) -> Result<bool, StorageError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(cols.iter().any(|c| c == col))
}

/// Invoices as stored, with their lines. `filter` is a fixed SQL condition.
fn query_invoices(
    conn: &Connection,
    filter: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Invoice>, StorageError> {
    let pay_col = if has_column(conn, "invoices", "payment_voucher_id")? {
        "payment_voucher_id"
    } else {
        "NULL AS payment_voucher_id"
    };
    let lang_col = if has_column(conn, "invoices", "language")? {
        "language"
    } else {
        "'fi' AS language"
    };
    let vat_col = if has_column(conn, "invoices", "buyer_vat_id")? {
        "buyer_vat_id"
    } else {
        "NULL AS buyer_vat_id"
    };
    let headers = conn
        .prepare(&format!(
            "SELECT id, fiscal_year_id, invoice_number, status, kind, credits_invoice_id,
                    contact_id, buyer_name, buyer_business_id, buyer_address, buyer_postal_code,
                    buyer_city, buyer_country, buyer_email, issue_date, due_date, delivery_date,
                    payment_terms_days, late_interest_pct, our_reference, your_reference,
                    reference_format, reference_number, virtual_barcode, receivable_account_code,
                    notes, voucher_id, staged_voucher_id, receipt_id, subtotal_net, total_vat,
                    total_gross, issued_at, paid_at, created_at, updated_at, {pay_col}, {lang_col},
                    {vat_col}
             FROM invoices WHERE {filter}"
        ))?
        .query_map(params, map_invoice_header_row)?
        .collect::<Result<Vec<_>, _>>()?;
    // Version 0.17 stored only the mark, which was for EU services.
    let reason_col = if has_column(conn, "invoice_lines", "vat_reason")? {
        "COALESCE(vat_reason, CASE reverse_charge WHEN 1 THEN 'eu_service' END)"
    } else if has_column(conn, "invoice_lines", "reverse_charge")? {
        "CASE reverse_charge WHEN 1 THEN 'eu_service' END"
    } else {
        "NULL"
    };
    let eu_service_accounts = eu_service_sales_accounts(conn)?;
    let vat_codes = query_vat_codes(conn)?;
    headers
        .into_iter()
        .map(|header| {
            let mut inv = header?;
            inv.lines = load_invoice_lines(conn, &inv.id, reason_col)?;
            if inv.status == InvoiceStatus::Draft {
                let credited = match inv.credits_invoice_id.as_deref() {
                    Some(id) if inv.kind == InvoiceKind::CreditNote => {
                        credited_vat_reasons(conn, id, reason_col)?
                    }
                    _ => HashMap::new(),
                };
                for line in &mut inv.lines {
                    let code = line.vat_code.as_ref();
                    let vat_code = code.and_then(|c| vat_codes.iter().find(|v| v.code == *c));
                    let is_eu_account = eu_service_accounts.contains(&line.account_code);
                    let reason =
                        VatReason::of_zero_rated_sale(vat_code, is_eu_account).or_else(|| {
                            let key = (line.account_code.clone(), line.vat_code.clone());
                            credited.get(&key).copied()
                        });
                    line.set_vat_reason(reason.filter(|_| line.vat_rate.is_zero()));
                }
            }
            Ok(inv)
        })
        .collect()
}

/// The reasons for 0 % VAT on the lines of a finalized invoice by account and VAT code. Its credit
/// note has them on the same ones, also if the accounts have been renamed since.
fn credited_vat_reasons(
    conn: &Connection,
    invoice_id: &str,
    reason_col: &'static str,
) -> Result<HashMap<(String, Option<String>), VatReason>, StorageError> {
    let is_finalized: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM invoices WHERE id = ?1 AND kind = 'invoice' AND status != 'draft')",
        [invoice_id],
        |r| r.get(0),
    )?;
    if !is_finalized {
        return Ok(HashMap::new());
    }
    Ok(load_invoice_lines(conn, invoice_id, reason_col)?
        .into_iter()
        .filter_map(|l| Some(((l.account_code, l.vat_code), l.vat_reason?)))
        .collect())
}

/// Sort accounts by code, with each heading before the first account under it. The code of a heading
/// alone does not tell its place: a template has `3000H` for the group of `3000`, and a Tappio import
/// numbers its headings `TLK-H001`, `TLK-H002`, ...
fn sort_chart_of_accounts(accounts: &mut [Account]) {
    /// As in `validate_account_references`. Also ends a loop of parents in a corrupted file.
    const MAX_DEPTH: usize = 64;

    let by_code: HashMap<&str, &Account> = accounts.iter().map(|a| (a.code.as_str(), a)).collect();
    let mut first_code: HashMap<&str, &str> = accounts
        .iter()
        .map(|a| {
            let code = a.code.as_str();
            let number = a
                .is_heading
                .then(|| code.strip_suffix('H'))
                .flatten()
                .filter(|n| !n.is_empty());
            (code, number.unwrap_or(code))
        })
        .collect();
    let mut depths: HashMap<&str, usize> = HashMap::new();
    for account in accounts.iter() {
        let own = first_code[account.code.as_str()];
        let mut parent = account.parent_code.as_deref();
        let mut depth = 0;
        while let Some(heading) = parent.and_then(|code| by_code.get(code)) {
            if depth == MAX_DEPTH {
                break;
            }
            depth += 1;
            if heading.is_heading {
                let first = first_code.get_mut(heading.code.as_str()).unwrap();
                *first = own.min(first);
            }
            parent = heading.parent_code.as_deref();
        }
        depths.insert(&account.code, depth);
    }
    let keys: HashMap<String, (String, bool, usize)> = accounts
        .iter()
        .map(|a| {
            let code = a.code.as_str();
            let key = (first_code[code].to_string(), !a.is_heading, depths[code]);
            (a.code.clone(), key)
        })
        .collect();
    accounts.sort_by(|a, b| (&keys[&a.code], &a.code).cmp(&(&keys[&b.code], &b.code)));
}

fn query_vat_codes(conn: &Connection) -> Result<Vec<VatCode>, StorageError> {
    let mut stmt = conn.prepare(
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

/// Codes of the accounts for which [`is_eu_service_sales_account`] is true.
fn eu_service_sales_accounts(conn: &Connection) -> Result<HashSet<String>, StorageError> {
    let mut stmt = conn.prepare("SELECT code, name FROM accounts WHERE account_type = ?1")?;
    let accounts = stmt
        .query_map([AccountType::Revenue.as_str()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(accounts
        .into_iter()
        .filter(|(_, name)| is_eu_service_sales_account(AccountType::Revenue, name))
        .map(|(code, _)| code)
        .collect())
}

/// [`query_invoices`] for finalized credit notes, with `is_voucher_reversed`.
fn query_credit_notes(
    conn: &Connection,
    filter: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Invoice>, StorageError> {
    let mut notes = query_invoices(conn, filter, params)?;
    if !notes.iter().any(Invoice::is_accrual_booked) {
        return Ok(notes);
    }
    let cancelled = cancelled_vouchers(conn)?;
    if cancelled.is_empty() {
        return Ok(notes);
    }
    for note in &mut notes {
        note.is_voucher_reversed =
            committed_voucher_id(conn, note)?.is_some_and(|id| cancelled.contains(&id));
    }
    Ok(notes)
}

/// The voucher in the ledger that the invoice or credit note was booked with, also through a draft.
fn committed_voucher_id(conn: &Connection, inv: &Invoice) -> Result<Option<String>, StorageError> {
    match (&inv.voucher_id, &inv.staged_voucher_id) {
        (Some(id), _) => Ok(Some(id.clone())),
        (None, Some(draft)) => Ok(conn
            .prepare_cached("SELECT committed_voucher_id FROM staged_vouchers WHERE id = ?1")?
            .query_row([draft], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten()),
        (None, None) => Ok(None),
    }
}

/// The finalized invoice or credit note that the voucher draft `id` would book, if any. Refused if a
/// payment or credit note has been booked as if the draft were in the ledger: without it receivables
/// stay wrong.
fn check_draft_can_be_deleted(
    conn: &Connection,
    id: &str,
) -> Result<Option<Invoice>, StorageError> {
    let invoice_id: Option<String> = conn
        .query_row(
            "SELECT id FROM invoices
             WHERE staged_voucher_id = ?1 AND voucher_id IS NULL AND status != 'draft'",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(invoice_id) = invoice_id else {
        return Ok(None);
    };
    let inv = load_invoice(conn, &invoice_id)?;
    let (document, paid) = match (inv.kind, inv.credits_invoice_id.as_deref()) {
        (InvoiceKind::Invoice, _) => ("laskun", inv.clone()),
        (InvoiceKind::CreditNote, Some(original)) => {
            ("hyvityslaskun", load_invoice(conn, original)?)
        }
        (InvoiceKind::CreditNote, None) => return Ok(Some(inv)),
    };
    if inv.kind == InvoiceKind::Invoice && inv.status == InvoiceStatus::Credited {
        if let Some(note) = inv.credit_notes.iter().find(|n| n.is_booked_credit()) {
            return Err(StorageError::DraftNeededByCreditNote {
                invoice_number: inv.invoice_number,
                credit_note: note.invoice_number,
            });
        }
    }
    let recorded = paid.payments.iter().filter(|p| p.is_booked());
    let mut payments: Vec<&str> = recorded.filter_map(|p| p.voucher_id.as_deref()).collect();
    // Partial payments clear the receivable of the sale. If they have paid all that a credit note left
    // open, no later payment can book the credit note.
    if inv.kind == InvoiceKind::Invoice
        || (payments.is_empty() && paid.status == InvoiceStatus::Paid)
    {
        let partial = paid.partial_payments.iter().filter(|p| !p.is_cancelled);
        payments.extend(partial.map(|p| p.voucher_id.as_str()));
    }
    for voucher_id in payments {
        if inv.kind == InvoiceKind::CreditNote {
            let committed = voucher_committed_at(conn, voucher_id)?;
            // A credit note made after the payment is not part of it.
            if inv.issued_at.is_none_or(|issued| issued > committed) {
                continue;
            }
        }
        return Err(StorageError::DraftNeededByPayment {
            document: format!("{document} #{}", inv.invoice_number),
            invoice_number: paid.invoice_number,
            payment: stored_voucher_label(conn, voucher_id)?,
        });
    }
    Ok(Some(inv))
}

/// Checks drafts against the ledger as it is, reading its accounts and periods only once.
struct DraftValidator<'a> {
    store: &'a LedgerStore,
    accounts: HashMap<String, Account>,
    vat_codes: HashMap<String, VatCode>,
    single_series: Option<String>,
    series: std::collections::HashSet<String>,
    fiscal_years: HashMap<String, (FiscalYear, Vec<PeriodLock>)>,
}

impl<'a> DraftValidator<'a> {
    fn new(store: &'a LedgerStore) -> Result<Self, StorageError> {
        Ok(Self {
            accounts: store
                .list_accounts()?
                .into_iter()
                .map(|a| (a.code.clone(), a))
                .collect(),
            vat_codes: store
                .list_vat_codes()?
                .into_iter()
                .map(|v| (v.code.clone(), v))
                .collect(),
            single_series: store.single_series_code()?,
            series: store
                .list_voucher_series()?
                .into_iter()
                .map(|s| s.code)
                .collect(),
            fiscal_years: HashMap::new(),
            store,
        })
    }

    fn validate(&mut self, draft: VoucherDraft) -> Result<VoucherDraft, StorageError> {
        if !self.fiscal_years.contains_key(&draft.fiscal_year_id) {
            let year = self.store.get_fiscal_year(&draft.fiscal_year_id)?;
            let vat_periods = self.store.list_vat_periods(&draft.fiscal_year_id)?;
            self.fiscal_years
                .insert(draft.fiscal_year_id.clone(), (year, vat_periods));
        }
        let (fiscal_year, vat_periods) = &self.fiscal_years[&draft.fiscal_year_id];
        let draft = draft
            .validate(&ValidationContext {
                fiscal_year,
                accounts: &self.accounts,
                vat_codes: &self.vat_codes,
                vat_periods,
            })?
            .into_draft();
        if let Some(code) = &self.single_series {
            ensure_series_allowed(&draft.series_code, code)?;
        }
        if !self.series.contains(&draft.series_code) {
            return Err(StorageError::UnknownSeries(draft.series_code));
        }
        check_correction(&self.store.conn, &draft)?;
        Ok(draft)
    }
}

/// Refuse the payment voucher of a booked invoice if it doesn't fit how the sale is in the ledger:
/// the sale has been reversed, or it was booked to the account that the payment goes to.
fn check_payment_of_booked_sale(
    conn: &Connection,
    inv: &Invoice,
    payment: &[PostedLine],
) -> Result<(), StorageError> {
    if !inv.is_accrual_booked() {
        return Ok(());
    }
    check_sale_not_reversed(conn, inv)?;
    for line in payment.iter().filter(|l| l.side == Side::Debit) {
        inv.check_payment_account(line.account_code)?;
    }
    Ok(())
}

fn check_sale_not_reversed(conn: &Connection, inv: &Invoice) -> Result<(), StorageError> {
    if let Some(sale) = committed_voucher_id(conn, inv)? {
        if cancelled_vouchers(conn)?.contains(&sale) {
            return Err(StorageError::PaymentOfReversedSale {
                invoice_number: inv.invoice_number,
                voucher: stored_voucher_label(conn, &sale)?,
            });
        }
    }
    Ok(())
}

/// Refuse a payment of another amount than what is open, if it goes to the receivable of an invoice
/// whose sale has been reversed, or was booked to the account that the payment goes to. It can still
/// be booked to another account.
fn check_partial_payment(
    conn: &Connection,
    inv: &Invoice,
    payment: &[PostedLine],
) -> Result<(), StorageError> {
    let pays_receivable = payment
        .iter()
        .any(|l| l.side == Side::Credit && l.account_code == inv.receivable_account_code);
    if pays_receivable {
        check_payment_of_booked_sale(conn, inv, payment)?;
    }
    Ok(())
}

/// [`voucher_label`] of a committed voucher.
fn stored_voucher_label(conn: &Connection, id: &str) -> Result<String, StorageError> {
    let (series, number, date) = conn.query_row(
        "SELECT series_code, voucher_number, entry_date FROM vouchers WHERE id = ?1",
        [id],
        |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get::<_, String>(2)?)),
    )?;
    Ok(voucher_label(&series, number, parse_date(&date)?))
}

const FINALIZED_CREDIT_NOTES: &str = "kind = 'credit_note' AND status != 'draft'";

/// Fill in `payments` and `partial_payments` of `invoices` as they were read. `reversed` is a voucher
/// to treat as if it were fully reversed.
fn load_payments(
    conn: &Connection,
    invoices: &mut [Invoice],
    reversed: Option<&str>,
) -> Result<(), StorageError> {
    let mut later: HashMap<String, Vec<InvoicePayment>> = HashMap::new();
    if has_invoice_payments(conn)? {
        let only = match invoices {
            [inv] => Some(inv.id.as_str()),
            _ => None,
        };
        let mut stmt = conn.prepare(
            "SELECT invoice_id, voucher_id, paid_at FROM invoice_payments
             WHERE ?1 IS NULL OR invoice_id = ?1 ORDER BY id",
        )?;
        let mut rows = stmt.query([only])?;
        while let Some(r) = rows.next()? {
            later.entry(r.get(0)?).or_default().push(InvoicePayment {
                paid_at: parse_date(&r.get::<_, String>(2)?)?,
                voucher_id: r.get(1)?,
                is_cancelled: false,
                amount: None,
                booked_at: None,
            });
        }
    }
    for inv in &mut *invoices {
        inv.payments = inv
            .paid_at
            .map(|paid_at| InvoicePayment {
                paid_at,
                voucher_id: inv.payment_voucher_id.clone(),
                is_cancelled: false,
                amount: None,
                booked_at: None,
            })
            .into_iter()
            .chain(later.remove(&inv.id).unwrap_or_default())
            .collect();
    }
    let partial = find_partial_vouchers(conn, Some(invoices))?;
    let mut booked = invoices
        .iter_mut()
        .flat_map(|i| &mut i.payments)
        .filter(|p| p.voucher_id.is_some())
        .peekable();
    if booked.peek().is_some() || !partial.is_empty() {
        let cancelled = cancelled_vouchers_after(conn, reversed)?;
        for p in booked {
            p.is_cancelled = p.voucher_id.as_ref().is_some_and(|v| cancelled.contains(v));
        }
        fill_partial_payments(conn, invoices, partial, &cancelled)?;
    }
    Ok(())
}

/// Ledgers before schema version 12 that are opened read-only don't have the table.
pub(crate) fn has_invoice_payments(conn: &Connection) -> Result<bool, StorageError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'invoice_payments')",
        [],
        |r| r.get(0),
    )?)
}

/// The invoices with a payment that a full reversal of the voucher `voucher_id` would cancel or
/// bring back, as they are now and as they would be then.
fn invoices_after_reversal(
    conn: &Connection,
    voucher_id: &str,
    with_partial_payments: bool,
) -> Result<Vec<(Invoice, Invoice)>, StorageError> {
    if !has_column(conn, "invoices", "payment_voucher_id")? {
        return Ok(Vec::new());
    }
    let now = cancelled_vouchers(conn)?;
    let then = cancelled_vouchers_after(conn, Some(voucher_id))?;
    let mut ids = std::collections::BTreeSet::new();
    let mut find = |sql: &str| -> Result<(), StorageError> {
        let mut stmt = conn.prepare(sql)?;
        for changed in now.symmetric_difference(&then) {
            for id in stmt.query_map([changed], |r| r.get::<_, String>(0))? {
                ids.insert(id?);
            }
        }
        Ok(())
    };
    find("SELECT id FROM invoices WHERE payment_voucher_id = ?1")?;
    if has_invoice_payments(conn)? {
        find("SELECT invoice_id FROM invoice_payments WHERE voucher_id = ?1")?;
    }
    if with_partial_payments {
        // A correction changes the amount of the payment that it corrects, maybe through another one.
        let mut changed: HashSet<String> = now.symmetric_difference(&then).cloned().collect();
        let mut corrected = conn.prepare(
            "SELECT corrects_voucher_id FROM vouchers
             WHERE id = ?1 AND corrects_voucher_id IS NOT NULL",
        )?;
        let mut waiting: Vec<String> = changed.iter().cloned().collect();
        while let Some(id) = waiting.pop() {
            let original = corrected.query_row([id], |r| r.get::<_, String>(0));
            if let Some(original) = original.optional()? {
                if changed.insert(original.clone()) {
                    waiting.push(original);
                }
            }
        }
        let partial = find_partial_vouchers(conn, None)?.into_iter();
        ids.extend(
            partial
                .filter(|p| changed.contains(&p.voucher_id))
                .map(|p| p.invoice_id),
        );
    }
    ids.iter()
        .map(|id| {
            Ok((
                load_invoice(conn, id)?,
                load_invoice_after(conn, id, Some(voucher_id))?,
            ))
        })
        .collect()
}

/// Refuse a full reversal of `voucher_id` that would bring back an earlier payment of an invoice
/// that has been paid again, or whose sale has been reversed since: the ledger would have two
/// payments, or a payment without the sale.
fn check_restored_payments(
    conn: &Connection,
    voucher_id: &str,
    label: String,
) -> Result<(), StorageError> {
    for (before, after) in invoices_after_reversal(conn, voucher_id, true)? {
        let overflow = DomainError::ArithmeticOverflow;
        let paid = |inv: &Invoice| {
            let recorded = inv.booked_payment_total()?;
            let sum = recorded.checked_add(inv.partially_paid_gross);
            sum.ok_or(DomainError::ArithmeticOverflow)
        };
        let owed = after.total_gross.checked_sub(after.credited_gross);
        // More than is owed, and something was paid after the payment was cancelled. Without that it
        // only undoes a mistake, and the customer had paid too much before.
        let paid_again = if paid(&after)? > paid(&before)?.max(owed.ok_or(overflow)?) {
            latest_payment_after(conn, &before, voucher_id)?
        } else {
            None
        };
        let recorded = before.payments.iter().rev().find(|p| p.is_booked());
        let is_twice = after.is_paid_twice
            && recorded.is_some()
            && after.booked_payment_count() > before.booked_payment_count();
        if paid_again.is_none() && !is_twice {
            check_sale_of_restored_payment(conn, voucher_id, &before, &after, &label)?;
            continue;
        }
        let payment = paid_again
            .as_deref()
            .or(recorded.and_then(|p| p.voucher_id.as_deref()));
        return Err(StorageError::InvoicePaidAgain {
            voucher: label,
            invoice_number: after.invoice_number,
            payment: stored_voucher_label(conn, payment.unwrap_or_default())?,
        });
    }
    Ok(())
}

/// Refuse a full reversal of `voucher_id` that would bring back the sale of an invoice that has been
/// credited since, when nothing is open any more and the credit note is not booked, see
/// [`credits_unbooked_sale`].
fn check_restored_sales(
    conn: &Connection,
    voucher_id: &str,
    label: &str,
) -> Result<(), StorageError> {
    // A ledger of an early version that is opened read-only
    if !has_column(conn, "invoices", "payment_voucher_id")? {
        return Ok(());
    }
    let now = cancelled_vouchers(conn)?;
    let then = cancelled_vouchers_after(conn, Some(voucher_id))?;
    let reversed_at = voucher_committed_at(conn, voucher_id)?;
    let mut stmt =
        conn.prepare("SELECT id FROM invoices WHERE voucher_id = ?1 AND kind = 'invoice'")?;
    for sale in now.difference(&then) {
        for id in stmt.query_map([sale], |r| r.get::<_, String>(0))? {
            let invoice = load_invoice_after(conn, &id?, Some(voucher_id))?;
            let mut notes = invoice.credit_notes.iter();
            let left_out = notes.find(|n| {
                n.total_gross > Decimal::ZERO
                    && !n.is_booked_credit()
                    && n.issued_at.is_some_and(|at| at >= reversed_at)
            });
            // A payment of what is still open would book the credit note.
            if let Some(note) = left_out.filter(|_| invoice.open_gross.is_zero()) {
                return Err(StorageError::RestoredSaleLacksCredit {
                    voucher: label.to_string(),
                    invoice_number: invoice.invoice_number,
                    credit_note: note.invoice_number,
                });
            }
        }
    }
    Ok(())
}

/// The voucher of the latest payment of `inv` in force that was booked after the voucher `voucher_id`.
fn latest_payment_after(
    conn: &Connection,
    inv: &Invoice,
    voucher_id: &str,
) -> Result<Option<String>, StorageError> {
    let mut stmt = conn.prepare("SELECT rowid FROM vouchers WHERE id = ?1")?;
    let mut order = |id: &str| stmt.query_row([id], |r| r.get::<_, i64>(0));
    let after = order(voucher_id)?;
    let recorded = inv.payments.iter().filter(|p| p.is_booked());
    let partial = inv.partial_payments.iter().filter(|p| !p.is_cancelled);
    let mut latest = None;
    for id in recorded
        .filter_map(|p| p.voucher_id.as_ref())
        .chain(partial.map(|p| &p.voucher_id))
    {
        let at = order(id)?;
        if at > latest.as_ref().map_or(after, |(at, _)| *at) {
            latest = Some((at, id.clone()));
        }
    }
    Ok(latest.map(|(_, id)| id))
}

pub(crate) fn voucher_committed_at(
    conn: &Connection,
    id: &str,
) -> Result<DateTime<Utc>, StorageError> {
    let committed: String = conn.query_row(
        "SELECT committed_at FROM vouchers WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?;
    parse_dt(&committed)
}

/// When the voucher draft of the invoice or credit note was deleted. Unknown (`None`) for drafts that
/// versions before schema version 15 deleted.
fn voucher_draft_deleted_at(
    conn: &Connection,
    invoice_id: &str,
) -> Result<Option<DateTime<Utc>>, StorageError> {
    let deleted: Option<String> = conn.query_row(
        "SELECT voucher_draft_deleted_at FROM invoices WHERE id = ?1",
        [invoice_id],
        |r| r.get(0),
    )?;
    deleted.as_deref().map(parse_dt).transpose()
}

/// When the invoice was marked paid without a voucher. Unknown (`None`) if a version before schema
/// version 15 did it.
fn marked_paid_at(
    conn: &Connection,
    invoice_id: &str,
) -> Result<Option<DateTime<Utc>>, StorageError> {
    let marked: Option<String> = conn.query_row(
        "SELECT marked_paid_at FROM invoices WHERE id = ?1",
        [invoice_id],
        |r| r.get(0),
    )?;
    marked.as_deref().map(parse_dt).transpose()
}

/// The time to save for deleting a voucher draft or marking an invoice paid. Later than the previous
/// one also when the clock of the computer has been set back, because the two are compared.
fn next_invoice_event_time(conn: &Connection) -> Result<String, StorageError> {
    let latest: Option<String> = conn.query_row(
        "SELECT MAX(at) FROM (SELECT MAX(voucher_draft_deleted_at) AS at FROM invoices
                              UNION ALL SELECT MAX(marked_paid_at) FROM invoices)",
        [],
        |r| r.get(0),
    )?;
    let after_latest = latest
        .as_deref()
        .map(parse_dt)
        .transpose()?
        .and_then(|at| at.checked_add_signed(chrono::Duration::microseconds(1)));
    let now = Utc::now();
    Ok(after_latest.map_or(now, |at| at.max(now)).to_rfc3339())
}

/// Whether the voucher was booked after the voucher draft of the invoice was deleted. By the order
/// of the vouchers, because the clock may have been set back in between.
fn is_booked_after_draft_deletion(
    conn: &Connection,
    voucher_id: &str,
    invoice_id: &str,
) -> Result<bool, StorageError> {
    Ok(conn.query_row(
        "SELECT v.rowid > COALESCE((SELECT latest.rowid FROM invoices i
                                    JOIN vouchers latest ON latest.id = i.voucher_draft_deleted_after
                                    WHERE i.id = ?2), 0)
         FROM vouchers v WHERE v.id = ?1",
        [voucher_id, invoice_id],
        |r| r.get(0),
    )?)
}

/// Whether the payment voucher also posts the whole revenue and VAT of the invoice or credit note.
fn payment_books_document(
    conn: &Connection,
    payment_voucher: &str,
    document: &Invoice,
) -> Result<bool, StorageError> {
    let revenue_side = match document.kind {
        InvoiceKind::Invoice => Side::Credit,
        InvoiceKind::CreditNote => Side::Debit,
    };
    // Any payment can post to the receivable account, so what the sale has there proves nothing.
    let receivable = document.receivable_account_code.as_str();
    let mut revenue: HashMap<&str, Decimal> = HashMap::new();
    for line in &document.lines {
        if line.line_net > Decimal::ZERO && line.account_code != receivable {
            add_amount(
                revenue.entry(&line.account_code).or_default(),
                line.line_net,
            )?;
        }
    }
    let mut posted: HashMap<String, Decimal> = HashMap::new();
    let mut posted_vat = Decimal::ZERO;
    let mut coded_vat = Decimal::ZERO;
    let mut receivable_has_vat = false;
    let mut stmt = conn.prepare(
        "SELECT l.account_code, l.amount, l.vat_amount, a.name,
                l.account_code IN (SELECT vat_account_code FROM vat_codes)
         FROM voucher_lines l JOIN accounts a ON a.code = l.account_code
         WHERE l.voucher_id = ?1 AND l.side = ?2",
    )?;
    let mut rows = stmt.query([payment_voucher, revenue_side.as_str()])?;
    while let Some(row) = rows.next()? {
        let account: String = row.get(0)?;
        let amount = parse_dec_col(&row.get::<_, String>(1)?, "voucher_lines.amount")?;
        if let Some(vat) = row.get::<_, Option<String>>(2)? {
            let vat = parse_dec_col(&vat, "voucher_lines.vat_amount")?;
            add_amount(&mut coded_vat, vat.abs())?;
        }
        let is_vat_account = kirja_core::is_vat_account_name(&row.get::<_, String>(3)?)
            || row.get::<_, Option<bool>>(4)?.unwrap_or(false);
        if account == receivable {
            receivable_has_vat |= is_vat_account;
            continue;
        }
        // The VAT can be on the account of the revenue too.
        if is_vat_account || revenue.contains_key(account.as_str()) {
            add_amount(&mut posted_vat, amount)?;
        }
        add_amount(posted.entry(account).or_default(), amount)?;
    }
    for (account, net) in &revenue {
        if posted.get(*account).is_none_or(|amount| amount < net) {
            return Ok(false);
        }
        posted_vat -= *net;
    }
    // The VAT can go to the receivable account too, and then only the codes of the lines tell.
    let vat = if receivable_has_vat {
        posted_vat.max(coded_vat)
    } else {
        posted_vat
    };
    Ok(vat >= document.total_vat)
}

/// Add to a sum of amounts read from the ledger file, which can be too large to add up.
fn add_amount(sum: &mut Decimal, amount: Decimal) -> Result<(), StorageError> {
    *sum = sum
        .checked_add(amount)
        .ok_or(DomainError::ArithmeticOverflow)?;
    Ok(())
}

/// Whether an earlier version, which saved nothing about it, may have deleted the voucher draft of
/// the invoice.
fn draft_deletion_is_unknown(conn: &Connection, invoice: &Invoice) -> Result<bool, StorageError> {
    let upgraded: Option<String> = conn
        .query_row(
            "SELECT applied_at FROM schema_migrations WHERE version = 15",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let upgraded = upgraded.as_deref().map(parse_dt).transpose()?;
    Ok(match (invoice.issued_at, upgraded) {
        (Some(issued), Some(upgraded)) => issued <= upgraded,
        _ => true,
    })
}

/// Notices of finalized invoices and credit notes that are not in the ledger because their voucher
/// draft was deleted.
fn deleted_draft_notices(conn: &Connection) -> Result<Vec<String>, StorageError> {
    if !has_column(conn, "invoices", "voucher_draft_deleted_at")? {
        return Ok(Vec::new());
    }
    let ids = conn
        .prepare(
            "SELECT id FROM invoices
             WHERE voucher_draft_deleted_at IS NOT NULL AND voucher_id IS NULL AND status != 'draft'
             ORDER BY invoice_number",
        )?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut notices = Vec::new();
    for id in ids {
        let document = load_invoice(conn, &id)?;
        let Some(deleted) = voucher_draft_deleted_at(conn, &id)? else {
            continue;
        };
        let credited = match (document.kind, document.credits_invoice_id.as_deref()) {
            (InvoiceKind::CreditNote, Some(original)) => Some(load_invoice(conn, original)?),
            _ => None,
        };
        let paid = credited.as_ref().unwrap_or(&document);
        // The user has booked it by hand, and then done what the notice says.
        if marked_paid_at(conn, &paid.id)?.is_some_and(|marked| marked > deleted) {
            continue;
        }
        let payments: Vec<&str> = paid
            .payments
            .iter()
            .filter(|p| p.is_booked())
            .filter_map(|p| p.voucher_id.as_deref())
            .collect();
        // Partial payments of the whole sale have booked it, and the user can't mark it paid. If
        // they have not, there is a notice of that too, see `missing_sale_notices`.
        if credited.is_none()
            && paid.status == InvoiceStatus::Paid
            && paid.payments.iter().all(|p| p.is_cancelled)
        {
            continue;
        }
        // The sale itself was left out of the ledger on purpose, so there is nothing to credit.
        if credited.is_some()
            && payments.is_empty()
            && !paid.is_accrual_booked()
            && voucher_draft_deleted_at(conn, &paid.id)?.is_none()
        {
            continue;
        }
        let has_own_revenue = document.kind == InvoiceKind::Invoice
            && document.lines.iter().any(|l| {
                l.line_net > Decimal::ZERO && l.account_code != document.receivable_account_code
            });
        let mut is_booked = false;
        for payment in payments {
            // An earlier payment relied on the draft, unless it has the revenue of the invoice.
            is_booked |= (has_own_revenue || is_booked_after_draft_deletion(conn, payment, &id)?)
                && payment_books_document(conn, payment, &document)?;
        }
        if !is_booked {
            notices.push(deleted_draft_notice(&document, paid));
        }
    }
    Ok(notices)
}

/// Notices of invoices that partial payments have paid without booking the sale, its VAT or a credit
/// note, see [`Invoice::incomplete_partial_payment`]. `invoices` has the newest first.
fn missing_sale_notices(
    conn: &Connection,
    invoices: &[Invoice],
) -> Result<Vec<String>, StorageError> {
    let mut notices = Vec::new();
    for invoice in invoices.iter().rev() {
        let Some(part) = invoice.incomplete_partial_payment() else {
            continue;
        };
        let owed = invoice.total_gross.checked_sub(invoice.credited_gross);
        let is_overpaid = owed.is_none_or(|owed| invoice.partially_paid_gross > owed);
        // Laskutus would record only what is open, and lose what was paid too much.
        let advice = if is_overpaid {
            "Jos se puuttuu, kirjaa se käsin.".to_string()
        } else {
            format!(
                "Peru maksutosite {} Päiväkirjassa (F3) painikkeella Korjaa ja kirjaa maksu sitten Laskutuksessa (F9): silloin puuttuva osa kirjautuu.",
                stored_voucher_label(conn, &part.voucher_id)?
            )
        };
        notices.push(format!(
            "Lasku #{} ({}, {} €) on maksettu osasuorituksina, mutta {} voi puuttua kirjanpidosta. {advice}",
            invoice.invoice_number,
            invoice.issue_date.format("%-d.%-m.%Y"),
            kirja_core::format_fi_eur(invoice.total_gross),
            if invoice.is_accrual_booked() {
                "sen hyvitys"
            } else {
                "sen myynti tai alv"
            }
        ));
    }
    Ok(notices)
}

/// Notices of invoices with a booked payment too many, see [`Invoice::is_paid_twice`]. A recorded
/// payment always pays all that is open, so a second one is extra, unless a partial payment before the
/// first one has been cancelled.
fn double_payment_notices(
    conn: &Connection,
    invoices: &[Invoice],
) -> Result<Vec<String>, StorageError> {
    let mut notices = Vec::new();
    for invoice in invoices.iter().rev().filter(|i| i.is_paid_twice) {
        let partial = invoice.partial_payments.iter();
        let recorded = invoice.payments.iter().filter(|p| p.is_booked());
        let vouchers = partial
            .filter(|p| !p.is_cancelled)
            .map(|p| p.voucher_id.as_str())
            .chain(recorded.filter_map(|p| p.voucher_id.as_deref()))
            .map(|v| stored_voucher_label(conn, v))
            .collect::<Result<Vec<_>, _>>()?;
        notices.push(format!(
            "Laskulla #{} ({}, {} €) on kirjanpidossa {} maksua: {}. Tarkista tiliotteelta, mitkä niistä on saatu, ja peru ylimääräinen maksutosite Päiväkirjassa (F3) painikkeella Korjaa.",
            invoice.invoice_number,
            invoice.issue_date.format("%-d.%-m.%Y"),
            kirja_core::format_fi_eur(invoice.total_gross),
            vouchers.len(),
            vouchers.join(" ja ")
        ));
    }
    Ok(notices)
}

/// `paid` is the invoice itself, or the one that a credit note credits.
fn deleted_draft_notice(document: &Invoice, paid: &Invoice) -> String {
    let is_open = paid.open_gross > Decimal::ZERO;
    let details = format!(
        "#{} ({}, {} €) tositeluonnos on poistettu",
        document.invoice_number,
        document.issue_date.format("%-d.%-m.%Y"),
        kirja_core::format_fi_eur(document.total_gross)
    );
    match document.kind {
        InvoiceKind::Invoice => {
            let advice = if is_open {
                "Myynti kirjautuu, kun kirjaat laskun maksun Laskutuksessa (F9). Jos myynti kuuluu kirjanpitoon jo ennen maksua, kirjaa se käsin. Kirjaa silloin myös maksu käsin ja merkitse lasku maksetuksi ilman maksutositetta."
            } else {
                "Jos se puuttuu, kirjaa se käsin."
            };
            format!("Laskun {details}. Sen myynti ei ole kirjanpidossa, ellet ole kirjannut sitä käsin. {advice}")
        }
        InvoiceKind::CreditNote => {
            let advice = if is_open {
                format!(
                    "Se kirjautuu, kun kirjaat laskun #{} maksun Laskutuksessa (F9). Jos kirjaat sen käsin, kirjaa myös maksu käsin ja merkitse lasku maksetuksi ilman maksutositetta.",
                    paid.invoice_number
                )
            } else {
                "Jos se puuttuu, kirjaa se käsin.".to_string()
            };
            format!("Hyvityslaskun {details}. Se ei ole kirjanpidossa, ellet ole kirjannut sitä käsin. {advice}")
        }
    }
}

/// Refuse to bring back a payment of a booked invoice whose sales voucher is reversed, like
/// [`check_payment_of_booked_sale`], or whose draft was deleted after the payment, so that only the
/// receivable would be cleared. A payment that booked the sale itself doesn't need the voucher.
fn check_sale_of_restored_payment(
    conn: &Connection,
    voucher_id: &str,
    before: &Invoice,
    after: &Invoice,
    label: &str,
) -> Result<(), StorageError> {
    let sale = committed_voucher_id(conn, after)?;
    let is_sale_booked = match &sale {
        Some(sale) => !cancelled_vouchers_after(conn, Some(voucher_id))?.contains(sale),
        // The draft can still be booked, and is kept as long as the payment is valid.
        None => after.is_accrual_booked(),
    };
    if is_sale_booked {
        return Ok(());
    }
    if let Some(sale) = &sale {
        let mut parts = after.partial_payments.iter().filter(|p| !p.is_cancelled);
        let was_cancelled = |id: &str| {
            let mut now = before.partial_payments.iter();
            now.any(|p| p.voucher_id == id && p.is_cancelled)
        };
        if parts.any(|p| was_cancelled(&p.voucher_id)) {
            return Err(StorageError::RestoredPaymentLacksSale {
                voucher: label.to_string(),
                invoice_number: after.invoice_number,
                sale: stored_voucher_label(conn, sale)?,
            });
        }
    }
    for (then, now) in after.payments.iter().zip(&before.payments) {
        let Some(payment) = then.voucher_id.as_deref() else {
            continue;
        };
        if !then.is_booked() || now.is_booked() || payment_books_document(conn, payment, after)? {
            continue;
        }
        if let Some(sale) = &sale {
            return Err(StorageError::RestoredPaymentLacksSale {
                voucher: label.to_string(),
                invoice_number: after.invoice_number,
                sale: stored_voucher_label(conn, sale)?,
            });
        }
        // A payment recorded after the deletion, or of an invoice that never had a draft, is for a
        // sale that the user has booked by hand.
        let relied_on_draft = match voucher_draft_deleted_at(conn, &after.id)? {
            Some(_) => !is_booked_after_draft_deletion(conn, payment, &after.id)?,
            None => draft_deletion_is_unknown(conn, after)?,
        };
        let is_to_receivable = posting_lines(conn, payment)?
            .iter()
            .any(|(account, side, _)| {
                *side == Side::Credit && *account == after.receivable_account_code
            });
        if relied_on_draft && is_to_receivable {
            return Err(StorageError::RestoredPaymentLacksUnbookedSale {
                voucher: label.to_string(),
                invoice_number: after.invoice_number,
            });
        }
    }
    Ok(())
}

/// Refuse a full reversal of `voucher_id` after which a credit note would be booked twice, by its
/// own voucher and by a payment of the invoice, or not at all although the payment is only for the
/// rest. A payment books the credit notes that are not booked when it is recorded, see
/// [`Invoice::build_payment_voucher_draft`].
fn check_credit_bookings(
    conn: &Connection,
    voucher_id: &str,
    label: String,
) -> Result<(), StorageError> {
    if !has_column(conn, "invoices", "payment_voucher_id")? {
        return Ok(());
    }
    let now = cancelled_vouchers(conn)?;
    let then = cancelled_vouchers_after(conn, Some(voucher_id))?;
    let mut ids: std::collections::BTreeSet<String> =
        invoices_after_reversal(conn, voucher_id, false)?
            .into_iter()
            .map(|(_, after)| after.id)
            .collect();
    let mut credited = conn.prepare(
        "SELECT credits_invoice_id FROM invoices
         WHERE voucher_id = ?1 AND kind = 'credit_note' AND credits_invoice_id IS NOT NULL",
    )?;
    for changed in now.symmetric_difference(&then) {
        for id in credited.query_map([changed], |r| r.get::<_, String>(0))? {
            ids.insert(id?);
        }
    }
    let mut find_row = conn.prepare(
        "SELECT rowid, series_code, voucher_number, entry_date, committed_at
         FROM vouchers WHERE id = ?1",
    )?;
    for id in ids {
        let invoice = load_invoice_after(conn, &id, Some(voucher_id))?;
        for payment in invoice.payments.iter().filter(|p| p.is_booked()) {
            let Some(payment_id) = payment.voucher_id.as_deref() else {
                continue;
            };
            let (row, series, number, date, paid): (i64, String, i64, String, String) = find_row
                .query_row([payment_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?;
            let paid = parse_dt(&paid)?;
            let cancelled_then = cancelled_vouchers_among(conn, None, Some(row))?;
            let is_restored = now.contains(payment_id);
            let missing = invoice.credit_notes.iter().find(|n| {
                n.total_gross > Decimal::ZERO
                    && n.issued_at.is_some_and(|issued| issued <= paid)
                    && n.voucher_id.as_ref().is_some_and(|v| {
                        then.contains(v)
                            && !cancelled_then.contains(v)
                            && (is_restored || !now.contains(v))
                    })
            });
            if let Some(note) = missing {
                let (credit_note, invoice_number) = (note.invoice_number, invoice.invoice_number);
                return Err(if is_restored {
                    StorageError::RestoredPaymentLacksCredit {
                        voucher: label,
                        credit_note,
                        invoice_number,
                    }
                } else {
                    StorageError::PaymentNeedsCredit {
                        voucher: label,
                        credit_note,
                        invoice_number,
                        payment: voucher_label(&series, number, parse_date(&date)?),
                    }
                });
            }
            let postings = posting_lines(conn, payment_id)?;
            if is_restored {
                if let Some(note) = unbooked_credit_left_out(&invoice, &postings, paid)? {
                    return Err(StorageError::RestoredPaymentLacksUnbookedCredit {
                        voucher: label,
                        credit_note: note.invoice_number,
                        invoice_number: invoice.invoice_number,
                    });
                }
            }
            // Such a payment of a booked invoice only moves the money, so it has no credit notes.
            if invoice.is_accrual_booked() && postings.len() == 2 {
                continue;
            }
            let twice = invoice.credit_notes.iter().find(|n| {
                n.voucher_id
                    .as_ref()
                    .is_some_and(|v| !then.contains(v) && cancelled_then.contains(v))
            });
            if let Some(note) = twice {
                return Err(StorageError::CreditBookedTwice {
                    voucher: label,
                    credit_note: note.invoice_number,
                    invoice_number: invoice.invoice_number,
                    payment: voucher_label(&series, number, parse_date(&date)?),
                });
            }
        }
    }
    Ok(())
}

/// A credit note that has no voucher and is not in the payment `postings` either, although the
/// payment was only for what was left after it. `paid` is when the payment was booked.
fn unbooked_credit_left_out<'a>(
    invoice: &'a Invoice,
    postings: &[PostingLine],
    paid: DateTime<Utc>,
) -> Result<Option<&'a Invoice>, StorageError> {
    let mut earlier = invoice.credit_notes.iter().filter(|n| {
        n.total_gross > Decimal::ZERO && n.issued_at.is_some_and(|issued| issued <= paid)
    });
    if !invoice.is_accrual_booked() {
        // The payment booked the credit notes that had no voucher. This one had a draft then, so the
        // payment only cleared its receivable, and the draft has been deleted since.
        return Ok(earlier.find(|n| {
            !n.is_accrual_booked()
                // The first line is what came to the bank, which can be the same account.
                && postings.iter().skip(1).any(|(account, side, amount)| {
                    *side == Side::Debit
                        && *account == n.receivable_account_code
                        && *amount == n.total_gross
                })
        }));
    }
    let credits = |account: &str| {
        postings
            .iter()
            .any(|(posted, side, _)| *side == Side::Credit && posted == account)
    };
    if !credits(&invoice.receivable_account_code)
        && invoice.lines.iter().any(|l| credits(&l.account_code))
    {
        // A payment of an earlier version that booked the net sale itself.
        return Ok(None);
    }
    // What the payment and the credit notes in the books leave of the receivable. Nothing is left if
    // the payment also booked the credit note, or if it was for the whole invoice: the credit note
    // is then money to return to the customer.
    let mut left = invoice
        .total_gross
        .checked_sub(invoice.partially_paid_gross)
        .ok_or(DomainError::ArithmeticOverflow)?;
    let settled = postings
        .iter()
        .filter(|(account, side, _)| {
            *side == Side::Credit && *account == invoice.receivable_account_code
        })
        .map(|(_, _, amount)| *amount);
    let mut unbooked = None;
    let mut booked = Vec::new();
    for note in earlier {
        if note.is_booked_credit() {
            booked.push(note.total_gross);
        } else if !note.is_accrual_booked() {
            unbooked = unbooked.or(Some(note));
        }
    }
    for amount in settled.chain(booked) {
        left = left
            .checked_sub(amount)
            .ok_or(DomainError::ArithmeticOverflow)?;
    }
    Ok(unbooked.filter(|_| left > Decimal::ZERO))
}

/// Fetch a single invoice with its lines, payments and credit notes.
fn load_invoice(conn: &Connection, id: &str) -> Result<Invoice, StorageError> {
    load_invoice_after(conn, id, None)
}

/// The invoice as it would be after a full reversal of the voucher `reversed`.
fn load_invoice_after(
    conn: &Connection,
    id: &str,
    reversed: Option<&str>,
) -> Result<Invoice, StorageError> {
    let mut found = query_invoices(conn, "id = ?1", &[&id])?;
    load_payments(conn, &mut found, reversed)?;
    let mut inv = found
        .pop()
        .ok_or_else(|| StorageError::NotFound(format!("Laskua '{id}'")))?;
    if inv.kind == InvoiceKind::Invoice && inv.status != InvoiceStatus::Draft {
        let notes = query_credit_notes(
            conn,
            &format!("credits_invoice_id = ?1 AND {FINALIZED_CREDIT_NOTES}"),
            &[&id],
        )?;
        inv.derive_status(notes)?;
    }
    fit_draft_credit_note(conn, &mut inv)?;
    Ok(inv)
}

/// Fit the VAT of a draft credit note to what is left of its invoice, so that the draft is shown,
/// printed and booked with the same amounts. See [`InvoiceCredits::fit`].
fn fit_draft_credit_note(conn: &Connection, inv: &mut Invoice) -> Result<(), StorageError> {
    if inv.kind != InvoiceKind::CreditNote || inv.status != InvoiceStatus::Draft {
        return Ok(());
    }
    let Some(original_id) = inv.credits_invoice_id.as_deref() else {
        return Ok(());
    };
    // Also here only an invoice: a tampered file could link credit notes in a circle.
    let is_invoice: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM invoices
                       WHERE id = ?1 AND kind = 'invoice' AND status != 'draft')",
        [original_id],
        |r| r.get(0),
    )?;
    if is_invoice {
        let original = load_invoice(conn, original_id)?;
        InvoiceCredits::new(&original, &original.credit_notes)?.fit(inv)?;
    }
    Ok(())
}

/// A line of a voucher that pays an invoice, before or after the voucher is booked.
struct PostedLine<'a> {
    account_code: &'a str,
    side: Side,
    amount: Decimal,
    vat_code: Option<&'a str>,
}

impl<'a> From<&'a VoucherLine> for PostedLine<'a> {
    fn from(l: &'a VoucherLine) -> Self {
        Self {
            account_code: &l.account_code,
            side: l.side,
            amount: l.amount,
            vat_code: l.vat_code.as_deref(),
        }
    }
}

impl<'a> From<&'a VoucherLineDraft> for PostedLine<'a> {
    fn from(l: &'a VoucherLineDraft) -> Self {
        Self {
            account_code: &l.account_code,
            side: l.side,
            amount: l.amount,
            vat_code: l.vat_code.as_deref(),
        }
    }
}

/// Refuse a payment that `inv` can't be settled with. `lines` are those of the payment voucher, if
/// there is one, and `expected_open` as in [`settle_invoice_in_tx`].
fn check_invoice_payment(
    conn: &Connection,
    inv: &Invoice,
    lines: Option<Vec<PostedLine>>,
    expected_open: Option<Decimal>,
) -> Result<(), StorageError> {
    ensure_open(inv)?;
    if let Some(expected) = expected_open.filter(|e| *e != inv.open_gross) {
        return Err(StorageError::InvoiceOpenAmountChanged {
            invoice_number: inv.invoice_number,
            expected,
            open: inv.open_gross,
        });
    }
    if let Some(lines) = lines {
        check_payment_of_booked_sale(conn, inv, &lines)?;
        check_payment_vat_codes(conn, inv, &lines)?;
    }
    Ok(())
}

/// Refuse a payment whose postings were made for the invoice as it no longer is.
fn check_payment_basis(inv: &Invoice, payment: &InvoiceToPay) -> Result<(), StorageError> {
    if inv.payment_basis() != payment.basis {
        return Err(StorageError::InvoicePostingsChanged(inv.invoice_number));
    }
    Ok(())
}

/// Mark an open invoice as paid. `inv` is the invoice under the write lock before `payment_voucher`
/// was booked, because that would already count as a payment. `expected_open` is the amount that was
/// paid or shown to the user: if a credit note has changed what is open since, nothing may be written.
fn settle_invoice_in_tx(
    conn: &Connection,
    inv: &Invoice,
    paid_at: NaiveDate,
    payment_voucher: Option<&Voucher>,
    expected_open: Option<Decimal>,
) -> Result<(), StorageError> {
    let id = inv.id.as_str();
    let lines = payment_voucher.map(|v| v.lines.iter().map(PostedLine::from).collect());
    check_invoice_payment(conn, inv, lines, expected_open)?;
    let payment_voucher_id = payment_voucher.map(|v| v.id.as_str());
    let now = Utc::now().to_rfc3339();
    let paid_at = paid_at.format("%Y-%m-%d").to_string();
    if payment_voucher.is_none() {
        conn.execute(
            "UPDATE invoices SET marked_paid_at = ?1 WHERE id = ?2",
            params![next_invoice_event_time(conn)?, id],
        )?;
    }
    // The first payment stays as it is on the invoice, also when its voucher has been reversed.
    if !inv.payments.is_empty() {
        conn.execute(
            "INSERT INTO invoice_payments (invoice_id, voucher_id, paid_at, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![id, payment_voucher_id, paid_at, now],
        )?;
        conn.execute(
            "UPDATE invoices SET updated_at = ?1 WHERE id = ?2",
            params![now, id],
        )?;
        return Ok(());
    }
    // Earlier versions stored 'credited' after a partial credit, and that status is final. The
    // payment date makes such an invoice paid, see `Invoice::derive_status`.
    conn.execute(
        "UPDATE invoices
         SET status = CASE status WHEN 'credited' THEN status ELSE 'paid' END,
             paid_at = ?1,
             payment_voucher_id = COALESCE(?2, payment_voucher_id),
             updated_at = ?3
         WHERE id = ?4",
        params![paid_at, payment_voucher_id, now, id],
    )?;
    Ok(())
}

fn ensure_open(inv: &Invoice) -> Result<(), StorageError> {
    if inv.kind != InvoiceKind::Invoice {
        return Err(
            DomainError::InvalidInvoice("Hyvityslaskua ei voi merkitä maksetuksi.".into()).into(),
        );
    }
    if inv.status != InvoiceStatus::Issued {
        return Err(DomainError::InvalidInvoice(format!(
            "Vain lähetetyn laskun voi merkitä maksetuksi. Tämän laskun tila on {}.",
            inv.status.fi_label()
        ))
        .into());
    }
    Ok(())
}

fn load_invoice_lines(
    conn: &Connection,
    invoice_id: &str,
    reason_col: &'static str,
) -> Result<Vec<InvoiceLine>, StorageError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id, line_no, description, quantity, unit, unit_price_net,
                vat_code, vat_rate, account_code, line_net, line_vat, line_gross, {reason_col}
         FROM invoice_lines
         WHERE invoice_id = ?1
         ORDER BY line_no ASC"
    ))?;
    let rows = stmt
        .query_map([invoice_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, Option<String>>(12)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut lines = Vec::with_capacity(rows.len());
    for (
        id,
        line_no,
        description,
        qty_s,
        unit,
        price_s,
        vat_code,
        vat_rate_s,
        account_code,
        net_s,
        vat_s,
        gross_s,
        vat_reason,
    ) in rows
    {
        let vat_reason = vat_reason.as_deref().and_then(VatReason::parse);
        lines.push(InvoiceLine {
            id,
            line_no,
            description,
            quantity: parse_dec_col(&qty_s, "quantity")?,
            unit,
            unit_price_net: parse_dec_col(&price_s, "unit_price_net")?,
            vat_code,
            vat_rate: parse_dec_col(&vat_rate_s, "vat_rate")?,
            account_code,
            line_net: parse_dec_col(&net_s, "line_net")?,
            line_vat: parse_dec_col(&vat_s, "line_vat")?,
            line_gross: parse_dec_col(&gross_s, "line_gross")?,
            reverse_charge: vat_reason.is_some_and(VatReason::is_reverse_charge),
            vat_reason,
        });
    }
    Ok(lines)
}

/// What decides the VAT codes of the lines of one invoice.
struct InvoiceVatContext<'a> {
    vat_codes: &'a HashMap<String, VatCode>,
    credited_invoice_id: Option<&'a str>,
    supply_date: NaiveDate,
    vat_registered: bool,
}

/// The VAT code for a line of a sales invoice. A line with only a rate gets the code of that rate. At
/// 0 % the rate can't tell which code is right, so a seller registered for VAT has to choose one, and
/// for others the line stays without. Refused are codes for purchases, a rate that is not the
/// code's, and a rate without exactly one code: the VAT report would show the sale wrong or not at
/// all.
///
/// A credit note may use any code and rate that are together on the invoice it credits, because
/// that is how an invoice finalized with wrong ones is corrected.
fn fit_sales_vat_code(
    conn: &Connection,
    invoice: &InvoiceVatContext<'_>,
    line_no: i64,
    code: Option<&str>,
    rate: Decimal,
) -> Result<Option<String>, StorageError> {
    let InvoiceVatContext {
        vat_codes,
        credited_invoice_id,
        supply_date,
        vat_registered,
    } = *invoice;
    let in_line = |source| StorageError::InvoiceLineVat { line_no, source };
    let vat_code = match code {
        Some(c) => Some(
            vat_codes
                .get(c)
                .ok_or_else(|| DomainError::UnknownVatCode(c.to_string()))?,
        ),
        None => None,
    };
    let fitted = match vat_code {
        Some(v) if !v.direction.is_for_sales() => Err(StorageError::PurchaseVatCode {
            line_no,
            code: v.code.clone(),
        }),
        Some(v) => check_vat_code_rate(v, rate)
            .map(|()| Some(v.code.clone()))
            .map_err(in_line),
        None if rate.is_zero() && vat_registered => {
            Err(in_line(zero_rate_without_code(vat_codes.values())))
        }
        None => vat_code_for_rate(vat_codes.values(), VatDirection::Sales, rate, supply_date)
            .map(|v| v.map(|v| v.code.clone()))
            .map_err(in_line),
    };
    // What fits without changes needs no look at the credited invoice.
    if matches!(&fitted, Ok(f) if f.as_deref() == code) {
        return fitted;
    }
    if let Some(id) = credited_invoice_id {
        let mut stmt = conn.prepare(
            "SELECT l.vat_rate FROM invoices i JOIN invoice_lines l ON l.invoice_id = i.id
             WHERE i.id = ?1 AND i.kind = 'invoice' AND i.status != 'draft' AND l.vat_code IS ?2",
        )?;
        let mut rows = stmt.query(params![id, code])?;
        while let Some(row) = rows.next()? {
            if parse_dec_col(&row.get::<_, String>(0)?, "vat_rate")? == rate {
                return Ok(code.map(str::to_string));
            }
        }
    }
    fitted
}

/// Refuse a payment voucher that books sales of an unbooked invoice with a VAT code for purchases.
/// Sales that a booked credit note has already taken back don't count.
fn check_payment_vat_codes(
    conn: &Connection,
    inv: &Invoice,
    payment: &[PostedLine],
) -> Result<(), StorageError> {
    let codes: std::collections::BTreeSet<&str> = inv
        .lines
        .iter()
        .filter_map(|l| l.vat_code.as_deref())
        .collect();
    for code in codes {
        let direction: Option<String> = conn
            .query_row(
                "SELECT direction FROM vat_codes WHERE code = ?1",
                [code],
                |r| r.get(0),
            )
            .optional()?;
        if direction
            .and_then(|d| VatDirection::parse(&d))
            .is_none_or(|d| d.is_for_sales())
        {
            continue;
        }
        let posted = payment
            .iter()
            .filter(|l| l.vat_code == Some(code))
            .map(|l| match l.side {
                Side::Credit => l.amount,
                Side::Debit => -l.amount,
            });
        let credited = inv
            .credit_notes
            .iter()
            .filter(|n| n.is_booked_credit())
            .flat_map(|n| &n.lines)
            .filter(|l| l.vat_code.as_deref() == Some(code))
            .map(|l| -l.line_net);
        let sales = posted
            .chain(credited)
            .try_fold(Decimal::ZERO, |sum, x| sum.checked_add(x))
            .ok_or(DomainError::ArithmeticOverflow)?;
        if sales > Decimal::ZERO {
            return Err(StorageError::PaymentWithPurchaseVatCode {
                invoice_number: inv.invoice_number,
                code: code.to_string(),
            });
        }
    }
    Ok(())
}

/// Refuse a credit note dated before the invoice `credited_id`.
fn check_credit_note_date(
    conn: &Connection,
    credited_id: &str,
    date: NaiveDate,
) -> Result<(), StorageError> {
    let credited: Option<(i64, String)> = conn
        .query_row(
            "SELECT invoice_number, issue_date FROM invoices WHERE id = ?1",
            [credited_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((invoice_number, invoice_date)) = credited else {
        return Ok(());
    };
    let invoice_date = parse_date(&invoice_date)?;
    if date < invoice_date {
        return Err(StorageError::CreditBeforeInvoice {
            invoice_number,
            invoice_date,
            date,
        });
    }
    Ok(())
}

/// Whether `credit_note` credits all that is left of an open invoice whose sale is not in the ledger
/// and does not wait as a draft. No payment will book the sale any more, so there is nothing to
/// credit in the books either.
///
/// Refused if the ledger already has something else than nothing of the sale: an earlier credit note,
/// or payments of more than what the credit notes leave.
fn credits_unbooked_sale(conn: &Connection, credit_note: &Invoice) -> Result<bool, StorageError> {
    let Some(original_id) = credit_note.credits_invoice_id.as_deref() else {
        return Ok(false);
    };
    let original = load_invoice(conn, original_id)?;
    // The sale of a paid invoice has been booked with the payment or by hand.
    if original.status != InvoiceStatus::Issued {
        return Ok(false);
    }
    let is_booked = original.is_accrual_booked()
        && match committed_voucher_id(conn, &original)? {
            Some(sale) => !cancelled_vouchers(conn)?.contains(&sale),
            None => true,
        };
    if is_booked {
        return Ok(false);
    }
    let mut credit = credit_note.clone();
    credit.status = InvoiceStatus::Issued;
    let notes = original.credit_notes.iter().chain([&credit]);
    let credits = InvoiceCredits::new(&original, notes)?;
    // An open invoice has a recorded payment too, if a partial payment before it was cancelled.
    let paid = original
        .partially_paid_gross
        .checked_add(original.booked_payment_total()?)
        .ok_or(DomainError::ArithmeticOverflow)?;
    if !credits.is_fully_credited() && credits.left_gross > paid {
        return Ok(false);
    }
    if let Some(note) = original.credit_notes.iter().find(|n| n.is_booked_credit()) {
        return Err(StorageError::EarlierCreditBooked {
            invoice_number: original.invoice_number,
            credit_note: note.invoice_number,
        });
    }
    if credits.left_gross < paid {
        return Err(StorageError::CreditOfPartlyPaidSale {
            invoice_number: original.invoice_number,
        });
    }
    Ok(true)
}

/// Refuse a credit note that would credit more than what is left of its invoice. A credit note
/// without a link to an invoice has nothing to compare with.
fn check_credit_limit(conn: &Connection, credit_note: &Invoice) -> Result<(), StorageError> {
    let Some(original_id) = credit_note.credits_invoice_id.as_deref() else {
        return Ok(());
    };
    let original = load_invoice(conn, original_id)?;
    if original.kind != InvoiceKind::Invoice || original.status == InvoiceStatus::Draft {
        return Err(StorageError::CreditsUnfinishedInvoice);
    }
    let credits = InvoiceCredits::new(&original, &original.credit_notes)?;
    let invoice_number = original.invoice_number;
    match credits.excess(credit_note)? {
        None => Ok(()),
        Some(CreditExcess::Total) if credits.left_gross.is_zero() => {
            Err(StorageError::InvoiceFullyCredited(invoice_number))
        }
        Some(CreditExcess::Total) => Err(StorageError::CreditExceedsInvoice {
            invoice_number,
            credit: credit_note.total_gross,
            left: credits.left_gross,
        }),
        Some(CreditExcess::Rate {
            credit,
            left_net,
            left_vat,
        }) => Err(StorageError::CreditExceedsVatRate {
            invoice_number,
            vat_rate: credit.vat_rate,
            credit_net: credit.net_amount,
            credit_vat: credit.vat_amount,
            left_net,
            left_vat,
        }),
    }
}

struct PreparedInvoice {
    buyer_name: String,
    buyer_business_id: Option<String>,
    buyer_vat_id: Option<String>,
    late_interest_pct: Option<String>,
    receivable_account_code: String,
    reference_number: String,
    virtual_barcode: Option<String>,
    subtotal_net: Decimal,
    total_vat: Decimal,
    total_gross: Decimal,
    lines: Vec<InvoiceLine>,
}

const MAX_ORG_NAME_CHARS: usize = 200;

/// The name of the organization without spaces around it. Refused if empty or too long for reports.
fn check_org_name(raw: &str) -> Result<&str, StorageError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(DomainError::InvalidInvoice("Yrityksen nimi puuttuu.".into()).into());
    }
    if name.chars().count() > MAX_ORG_NAME_CHARS {
        return Err(DomainError::InvalidInvoice(format!(
            "Yrityksen nimi on liian pitkä. Siinä voi olla enintään {MAX_ORG_NAME_CHARS} merkkiä."
        ))
        .into());
    }
    Ok(name)
}

fn clean_opt(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
}

/// Normalize a text with `check`, or keep `old` if it is invalid but not changed. An earlier
/// version may have saved anything, and that must not prevent changing the other details.
fn keep_or_check(
    new: &str,
    old: Option<&str>,
    check: impl Fn(&str) -> Result<String, DomainError>,
) -> Result<Option<String>, DomainError> {
    let Some(text) = clean_opt(Some(new)) else {
        return Ok(None);
    };
    match check(&text) {
        Err(_) if old.map(str::trim) == Some(text.as_str()) => Ok(Some(text)),
        checked => checked.map(Some),
    }
}

/// The business ID of a buyer. Its format is checked only if the buyer is Finnish. `old` is an
/// invalid ID that may be kept.
fn clean_business_id(
    id: Option<&str>,
    country: Option<&str>,
    vat_id: Option<&str>,
    old: Option<&str>,
) -> Result<Option<String>, StorageError> {
    if !buyer_has_finnish_business_id(country, vat_id) {
        return Ok(clean_opt(id));
    }
    keep_or_check(id.unwrap_or(""), old, normalize_business_id)
        .map_err(StorageError::BuyerBusinessId)
}

fn invoice_business_id_issue(inv: &Invoice) -> Option<DomainError> {
    buyer_business_id_issue(
        inv.buyer_business_id.as_deref(),
        inv.buyer_country.as_deref(),
        inv.buyer_vat_id.as_deref(),
    )
}

/// The buyer's business ID on the invoice that a credit note credits. The credit note may repeat
/// it even if it is invalid, because the finalized invoice can't be corrected.
fn credited_buyer_business_id(conn: &Connection, id: &str) -> Result<Option<String>, StorageError> {
    Ok(conn
        .query_row(
            "SELECT buyer_business_id FROM invoices WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// Refuse to finalize an invoice with an invalid business ID, BIC or VAT number, because it can't
/// be corrected afterwards. An earlier version may have saved them.
fn check_printed_details(
    conn: &Connection,
    org: &Organization,
    inv: &Invoice,
) -> Result<(), StorageError> {
    if let Some(issue) = org.seller_issues().into_iter().next() {
        return Err(StorageError::SellerDetails(issue));
    }
    if let Some(issue) = invoice_business_id_issue(inv) {
        let credited = match inv.credits_invoice_id.as_deref() {
            Some(id) if inv.kind == InvoiceKind::CreditNote => {
                credited_buyer_business_id(conn, id)?
            }
            _ => None,
        };
        if clean_opt(credited.as_deref()) != clean_opt(inv.buyer_business_id.as_deref()) {
            return Err(StorageError::BuyerBusinessId(issue));
        }
    }
    Ok(())
}

/// The ISO code of a known country. Another text is kept as it is.
fn clean_country(s: Option<&str>) -> Option<String> {
    clean_opt(s).map(|text| match find_country(&text) {
        Some(country) => country.code.to_string(),
        None => text,
    })
}

/// The rate as canonical decimal text, or `None` for the statutory interest.
fn clean_late_interest(s: Option<&str>) -> Result<Option<String>, StorageError> {
    Ok(parse_late_interest(s.unwrap_or(""))?.map(|rate| rate.to_string()))
}

/// Set what a draft will say about late payment interest once it is finalized. An empty rate is
/// written down as statutory, to tell it from earlier invoices that say nothing. An earlier version
/// may have saved the draft with any text as the rate, so that is refused.
fn settle_late_interest(inv: &mut Invoice) -> Result<(), StorageError> {
    if inv.kind == InvoiceKind::Invoice
        && clean_late_interest(inv.late_interest_pct.as_deref())?.is_none()
    {
        inv.late_interest_pct = Some(STATUTORY_LATE_INTEREST.into());
    }
    Ok(())
}

fn clean_vat_id(s: Option<&str>) -> Result<Option<String>, StorageError> {
    clean_opt(s)
        .map(|raw| normalize_vat_id(&raw))
        .transpose()
        .map_err(StorageError::BuyerVatId)
}

pub(crate) fn parse_dec_col(raw: &str, label: &str) -> Result<Decimal, StorageError> {
    Decimal::from_str(raw).map_err(|e| {
        StorageError::CorruptedData(format!("invalid decimal in {label} '{raw}': {e}"))
    })
}

fn map_contact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Contact, StorageError>> {
    let id: String = row.get(0)?;
    let name: String = row.get(1)?;
    let business_id: Option<String> = row.get(2)?;
    let street_address: Option<String> = row.get(3)?;
    let postal_code: Option<String> = row.get(4)?;
    let city: Option<String> = row.get(5)?;
    let country: String = row.get(6)?;
    let email: Option<String> = row.get(7)?;
    let phone: Option<String> = row.get(8)?;
    let reference_note: Option<String> = row.get(9)?;
    let payment_terms_days: Option<i64> = row.get(10)?;
    let created_s: String = row.get(11)?;
    let updated_s: String = row.get(12)?;
    let einvoice_address: Option<String> = row.get(13)?;
    let einvoice_operator: Option<String> = row.get(14)?;
    let vat_id: Option<String> = row.get(15)?;
    Ok((|| {
        Ok(Contact {
            id,
            name,
            business_id,
            street_address,
            postal_code,
            city,
            country,
            email,
            phone,
            reference_note,
            payment_terms_days,
            einvoice_address,
            einvoice_operator,
            vat_id,
            created_at: parse_dt(&created_s)?,
            updated_at: parse_dt(&updated_s)?,
        })
    })())
}

fn map_invoice_header_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<Invoice, StorageError>> {
    let id: String = row.get(0)?;
    let fiscal_year_id: String = row.get(1)?;
    let invoice_number: i64 = row.get(2)?;
    let status_s: String = row.get(3)?;
    let kind_s: String = row.get(4)?;
    let credits_invoice_id: Option<String> = row.get(5)?;
    let contact_id: Option<String> = row.get(6)?;
    let buyer_name: String = row.get(7)?;
    let buyer_business_id: Option<String> = row.get(8)?;
    let buyer_address: Option<String> = row.get(9)?;
    let buyer_postal_code: Option<String> = row.get(10)?;
    let buyer_city: Option<String> = row.get(11)?;
    let buyer_country: Option<String> = row.get(12)?;
    let buyer_email: Option<String> = row.get(13)?;
    let issue_date_s: String = row.get(14)?;
    let due_date_s: String = row.get(15)?;
    let delivery_date_s: Option<String> = row.get(16)?;
    let payment_terms_days: i64 = row.get(17)?;
    let late_interest_pct: Option<String> = row.get(18)?;
    let our_reference: Option<String> = row.get(19)?;
    let your_reference: Option<String> = row.get(20)?;
    let ref_fmt_s: String = row.get(21)?;
    let reference_number: String = row.get(22)?;
    let virtual_barcode: Option<String> = row.get(23)?;
    let receivable_account_code: String = row.get(24)?;
    let notes: Option<String> = row.get(25)?;
    let voucher_id: Option<String> = row.get(26)?;
    let staged_voucher_id: Option<String> = row.get(27)?;
    let receipt_id: Option<String> = row.get(28)?;
    let subtotal_s: String = row.get(29)?;
    let vat_s: String = row.get(30)?;
    let gross_s: String = row.get(31)?;
    let issued_at_s: Option<String> = row.get(32)?;
    let paid_at_s: Option<String> = row.get(33)?;
    let created_s: String = row.get(34)?;
    let updated_s: String = row.get(35)?;
    let payment_voucher_id: Option<String> = row.get(36)?;
    let language_s: String = row.get(37)?;
    let buyer_vat_id: Option<String> = row.get(38)?;

    Ok((|| {
        let status = InvoiceStatus::parse(&status_s).ok_or_else(|| {
            StorageError::CorruptedData(format!("invalid invoice status: {status_s}"))
        })?;
        let kind = InvoiceKind::parse(&kind_s).ok_or_else(|| {
            StorageError::CorruptedData(format!("invalid invoice kind: {kind_s}"))
        })?;
        let language = InvoiceLanguage::parse(&language_s).ok_or_else(|| {
            StorageError::CorruptedData(format!("invalid invoice language: {language_s}"))
        })?;
        let reference_format = ReferenceFormat::parse(&ref_fmt_s).ok_or_else(|| {
            StorageError::CorruptedData(format!("invalid reference_format: {ref_fmt_s}"))
        })?;
        Ok(Invoice {
            id,
            fiscal_year_id,
            invoice_number,
            status,
            kind,
            language,
            credits_invoice_id,
            contact_id,
            buyer_name,
            buyer_business_id,
            buyer_vat_id,
            buyer_address,
            buyer_postal_code,
            buyer_city,
            buyer_country,
            buyer_email,
            issue_date: parse_date(&issue_date_s)?,
            due_date: parse_date(&due_date_s)?,
            delivery_date: delivery_date_s.as_deref().map(parse_date).transpose()?,
            payment_terms_days,
            late_interest_pct,
            our_reference,
            your_reference,
            reference_format,
            reference_number,
            virtual_barcode,
            receivable_account_code,
            notes,
            voucher_id,
            staged_voucher_id,
            receipt_id,
            payment_voucher_id,
            subtotal_net: parse_dec_col(&subtotal_s, "subtotal_net")?,
            total_vat: parse_dec_col(&vat_s, "total_vat")?,
            total_gross: parse_dec_col(&gross_s, "total_gross")?,
            credited_gross: Decimal::ZERO,
            partial_payments: Vec::new(),
            partially_paid_gross: Decimal::ZERO,
            is_paid_twice: false,
            open_gross: Decimal::ZERO,
            credit_notes: Vec::new(),
            is_voucher_reversed: false,
            payments: Vec::new(),
            issued_at: issued_at_s.as_deref().map(parse_dt).transpose()?,
            paid_at: paid_at_s.as_deref().map(parse_date).transpose()?,
            created_at: parse_dt(&created_s)?,
            updated_at: parse_dt(&updated_s)?,
            lines: Vec::new(),
        })
    })())
}

pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn ensure_series_allowed(requested: &str, required: &str) -> Result<(), StorageError> {
    if requested.eq_ignore_ascii_case(required) {
        Ok(())
    } else {
        Err(StorageError::SeriesNotAllowed {
            requested: requested.to_string(),
            required: required.to_string(),
        })
    }
}

/// The id of the open fiscal year where a reversal dated `date` can be booked, or why there is none.
///
/// Old ledgers may have overlapping fiscal years. On a date in the original's own year only that year
/// counts, so that a lock on it can't be passed by booking the same date in another year.
fn open_year_for_reversal(
    years: &[(FiscalYear, Vec<PeriodLock>)],
    original_year_id: &str,
    date: NaiveDate,
) -> Result<String, StorageError> {
    let mut containing: Vec<_> = years
        .iter()
        .filter(|(fy, _)| fy.start_date <= date && date <= fy.end_date)
        .collect();
    if let Some(own) = containing
        .iter()
        .position(|(fy, _)| fy.id == original_year_id)
    {
        containing = vec![containing[own]];
    }
    let mut refusal = None;
    for (fy, periods) in containing {
        let locked_vat = periods.iter().find(|p| {
            p.status == PeriodStatus::Locked && p.start_date <= date && date <= p.end_date
        });
        let reason = if fy.status != PeriodStatus::Open {
            StorageError::ReversalInLockedFiscalYear {
                date,
                fiscal_year: fy.name.clone(),
            }
        } else if let Some(p) = locked_vat {
            StorageError::ReversalInLockedVatPeriod {
                date,
                start: p.start_date,
                end: p.end_date,
            }
        } else {
            return Ok(fy.id.clone());
        };
        refusal.get_or_insert(reason);
    }
    Err(refusal.unwrap_or(StorageError::ReversalOutsideFiscalYears(date)))
}

/// Check the voucher that `v` corrects, if any: it must exist, and a full reversal of it must be the
/// first one and not dated before it.
///
/// Only vouchers that cancel the whole original count, see [`lines_reverse`]. Any other correction,
/// such as one that moves part of the amount to another account, may refer to the same voucher many
/// times. A reversal counts even after it has itself been reversed: the way to cancel the original
/// again is to reverse that second reversal, so each voucher is reversed at most once and the chain
/// can't cancel an amount twice.
fn check_correction(conn: &Connection, v: &VoucherDraft) -> Result<(), StorageError> {
    let Some(orig_id) = &v.corrects_voucher_id else {
        return Ok(());
    };
    let original: Option<(String, i64, String)> = conn
        .query_row(
            "SELECT series_code, voucher_number, entry_date FROM vouchers WHERE id = ?1",
            [orig_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((series, number, entry_date)) = original else {
        return Err(StorageError::NotFound(format!(
            "Korjattavaa tositetta '{orig_id}'"
        )));
    };

    let original_lines = posting_lines(conn, orig_id)?;
    check_voucher_line_count(v.lines.len(), original_lines.len())?;
    let draft_lines = v
        .lines
        .iter()
        .map(|l| (l.account_code.as_str(), l.side, l.amount));
    if !lines_reverse(draft_lines, borrow_lines(&original_lines)) {
        return Ok(());
    }

    let voucher_date = parse_date(&entry_date)?;
    if v.entry_date < voucher_date {
        return Err(StorageError::ReversalBeforeOriginal {
            voucher: format!("{series}-{number:04}"),
            voucher_date,
            reversal_date: v.entry_date,
        });
    }

    let mut reversals = find_reversals(conn, orig_id, &original_lines)?;
    let Some(first) = reversals.first() else {
        let label = voucher_label(&series, number, voucher_date);
        check_restored_payments(conn, orig_id, label.clone())?;
        check_restored_sales(conn, orig_id, &label)?;
        return check_credit_bookings(conn, orig_id, label);
    };
    let reversed_by = first.label.clone();
    // Name the last reversal in the chain: the earlier ones can't be reversed again either.
    // Versions before 0.16.2 could reverse a voucher many times. Then no single voucher is the
    // right one to correct, so none is named. The same goes for a loop in a damaged file.
    let mut visited = std::collections::HashSet::from([orig_id.clone()]);
    let mut last_in_chain = None;
    while let Some(next) = reversals.pop() {
        if !reversals.is_empty() || !visited.insert(next.id.clone()) {
            last_in_chain = None;
            break;
        }
        reversals = find_reversals(conn, &next.id, &next.lines)?;
        last_in_chain = Some(next.label);
    }
    Err(StorageError::AlreadyReversed {
        voucher: voucher_label(&series, number, voucher_date),
        reversed_by,
        last_in_chain,
    })
}

fn draft_label(draft: &StagedVoucher) -> String {
    format!("{}, {} '{}'", draft.id, draft.entry_date, draft.description)
}

/// Voucher numbers start again every fiscal year, so the date tells which voucher is meant.
fn voucher_label(series: &str, number: i64, date: NaiveDate) -> String {
    format!("{series}-{number:04} ({})", date.format("%-d.%-m.%Y"))
}

struct Reversal {
    id: String,
    label: String,
    lines: Vec<PostingLine>,
}

/// The committed full reversals of the voucher `voucher_id`, whose lines are `lines`, oldest first.
fn find_reversals(
    conn: &Connection,
    voucher_id: &str,
    lines: &[PostingLine],
) -> Result<Vec<Reversal>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id, series_code, voucher_number, entry_date FROM vouchers
         WHERE corrects_voucher_id = ?1 ORDER BY rowid",
    )?;
    let mut rows = stmt.query([voucher_id])?;
    let mut found = Vec::new();
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let correction = posting_lines(conn, &id)?;
        if lines_reverse(borrow_lines(&correction), borrow_lines(lines)) {
            let (series, date): (String, String) = (r.get(1)?, r.get(3)?);
            found.push(Reversal {
                id,
                label: voucher_label(&series, r.get(2)?, parse_date(&date)?),
                lines: correction,
            });
        }
    }
    Ok(found)
}

/// What the committed vouchers change on `account`, for the dates and amounts in `wanted`.
fn booked_transactions(
    conn: &Connection,
    account: &str,
    wanted: &std::collections::HashSet<(NaiveDate, Decimal)>,
) -> Result<Vec<BookedTransaction>, StorageError> {
    let dates: std::collections::HashSet<NaiveDate> = wanted.iter().map(|(d, _)| *d).collect();
    let (Some(first), Some(last)) = (dates.iter().min(), dates.iter().max()) else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(
        "SELECT v.rowid, v.id, v.series_code, v.voucher_number, v.entry_date, v.reference,
                v.description, l.side, l.amount
         FROM voucher_lines l JOIN vouchers v ON v.id = l.voucher_id
         WHERE l.account_code = ?1 AND v.entry_date BETWEEN ?2 AND ?3",
    )?;
    let mut found = stmt.query(params![
        account,
        first.format("%Y-%m-%d").to_string(),
        last.format("%Y-%m-%d").to_string()
    ])?;
    // By rowid, so in the order they were booked.
    let mut by_voucher: BTreeMap<i64, BookedTransaction> = BTreeMap::new();
    while let Some(r) = found.next()? {
        let date = parse_date(&r.get::<_, String>(4)?)?;
        if !dates.contains(&date) {
            continue;
        }
        let side: String = r.get(7)?;
        let amount = parse_dec_col(&r.get::<_, String>(8)?, "voucher_lines.amount")?;
        let signed = match Side::parse(&side) {
            Some(Side::Debit) => amount,
            Some(Side::Credit) => -amount,
            None => {
                return Err(StorageError::CorruptedData(format!(
                    "invalid line side: {side}"
                )))
            }
        };
        let id: String = r.get(1)?;
        let entry = match by_voucher.entry(r.get(0)?) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let series: String = r.get(2)?;
                e.insert(BookedTransaction {
                    voucher: voucher_label(&series, r.get(3)?, date),
                    voucher_id: id,
                    bank_account: account.to_string(),
                    date,
                    amount: Decimal::ZERO,
                    reference: r.get(5)?,
                    is_payment_reference_known: false,
                    description: r.get(6)?,
                })
            }
        };
        entry.amount = entry.amount.checked_add(signed).ok_or_else(|| {
            StorageError::CorruptedData(format!(
                "amounts of voucher {} are too large",
                entry.voucher
            ))
        })?;
    }
    Ok(by_voucher
        .into_values()
        .filter(|b| wanted.contains(&(b.date, b.amount)))
        .collect())
}

/// The payment references of all invoices, as [`canonical_reference_keys`].
fn invoice_reference_keys(
    conn: &Connection,
) -> Result<std::collections::HashSet<String>, StorageError> {
    let mut keys = std::collections::HashSet::new();
    let has_invoices: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'invoices')",
        [],
        |r| r.get(0),
    )?;
    if has_invoices {
        let mut stmt = conn.prepare("SELECT reference_number FROM invoices")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            keys.extend(canonical_reference_keys(&r.get::<_, String>(0)?));
        }
    }
    Ok(keys)
}

/// Ids of the committed vouchers that a full reversal cancels, and of those reversals. Reversing a
/// reversal brings the original back.
pub(crate) fn cancelled_vouchers(
    conn: &Connection,
) -> Result<std::collections::HashSet<String>, StorageError> {
    cancelled_vouchers_after(conn, None)
}

/// [`cancelled_vouchers`] as it would be after a full reversal of the voucher `reversed`.
fn cancelled_vouchers_after(
    conn: &Connection,
    reversed: Option<&str>,
) -> Result<std::collections::HashSet<String>, StorageError> {
    cancelled_vouchers_among(conn, reversed, None)
}

/// [`cancelled_vouchers_after`] with only the vouchers committed before the one in row `before`.
fn cancelled_vouchers_among(
    conn: &Connection,
    reversed: Option<&str>,
    before: Option<i64>,
) -> Result<std::collections::HashSet<String>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id, corrects_voucher_id FROM vouchers
         WHERE corrects_voucher_id IS NOT NULL AND (?1 IS NULL OR rowid < ?1)
         ORDER BY rowid DESC",
    )?;
    let corrections = stmt
        .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<(String, String)>, _>>()?;
    let mut cancelled: std::collections::HashSet<String> =
        reversed.map(String::from).into_iter().collect();
    // Newest first, like the payroll payments
    for (id, original) in corrections {
        if id == original || cancelled.contains(&id) || cancelled.contains(&original) {
            continue;
        }
        let lines = posting_lines(conn, &original)?;
        if lines_reverse(
            borrow_lines(&posting_lines(conn, &id)?),
            borrow_lines(&lines),
        ) {
            cancelled.insert(id);
            cancelled.insert(original);
        }
    }
    Ok(cancelled)
}

pub(crate) type PostingLine = (String, Side, Decimal);

fn borrow_lines(lines: &[PostingLine]) -> impl Iterator<Item = (&str, Side, Decimal)> {
    lines.iter().map(|(a, s, amount)| (a.as_str(), *s, *amount))
}

/// Account, side and amount of each line of a committed voucher.
pub(crate) fn posting_lines(
    conn: &Connection,
    voucher_id: &str,
) -> Result<Vec<PostingLine>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT account_code, side, amount FROM voucher_lines
             WHERE voucher_id = ?1 ORDER BY line_no",
    )?;
    let rows = stmt.query_map([voucher_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (account, side, amount) = row?;
        let side = Side::parse(&side)
            .ok_or_else(|| StorageError::CorruptedData(format!("invalid line side: {side}")))?;
        Ok((
            account,
            side,
            parse_dec_col(&amount, "voucher_lines.amount")?,
        ))
    })
    .collect()
}

fn commit_validated_voucher_in_tx(
    tx: &Transaction<'_>,
    v: VoucherDraft,
) -> Result<Voucher, StorageError> {
    // Ledger-wide single-series mode rejects vouchers requesting any other series.
    let has_single_series_col = tx
        .prepare("PRAGMA table_info(organization)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .any(|c| c == "single_series_code");
    if has_single_series_col {
        let single: Option<String> = tx.query_row(
            "SELECT single_series_code FROM organization WHERE id = 1",
            [],
            |r| r.get(0),
        )?;
        if let Some(code) = single.filter(|c| !c.trim().is_empty()) {
            ensure_series_allowed(&v.series_code, &code)?;
        }
    }
    let series_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM voucher_series WHERE code = ?1)",
        [&v.series_code],
        |r| r.get(0),
    )?;
    if !series_exists {
        return Err(StorageError::UnknownSeries(v.series_code));
    }

    check_correction(tx, &v)?;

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
        "INSERT INTO vouchers (id, fiscal_year_id, series_code, voucher_number, entry_date, description, reference, corrects_voucher_id, committed_at, line_count)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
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
            v.lines.len() as i64,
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
        return Err(StorageError::NotFound(format!("Tositetta '{voucher_id}'")));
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

/// How many lines the invoice that a credit note credits has. Zero for other invoices.
fn credited_line_count(
    conn: &Connection,
    kind: InvoiceKind,
    invoice_id: Option<&str>,
) -> Result<usize, StorageError> {
    if kind != InvoiceKind::CreditNote {
        return Ok(0);
    }
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM invoice_lines WHERE invoice_id = ?1",
        [invoice_id.map(str::trim)],
        |r| r.get(0),
    )?;
    Ok(count as usize)
}

/// Final rows that kirja did not save: SQLite numbers the rows of a table from 1
/// and does not get to the largest number.
fn unknown_row_issues(conn: &Connection) -> Result<Vec<IntegrityIssue>, StorageError> {
    let mut issues = Vec::new();
    // Fixed names. A ledger of an earlier version doesn't have all of the tables.
    for table in [
        "vouchers",
        "voucher_lines",
        "receipts",
        "voucher_receipts",
        "fiscal_years",
        "vat_periods",
        "accounts",
        "vat_codes",
        "invoices",
        "invoice_lines",
        "invoice_payments",
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [table],
            |r| r.get(0),
        )?;
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM {table} WHERE rowid < 1 OR rowid = {})",
            i64::MAX
        );
        if exists && conn.query_row(&sql, [], |r| r.get(0))? {
            issues.push(IntegrityIssue {
                check: "unknown_row".into(),
                message: format!("Taulussa {table} on rivi, jota kirja ei ole tallentanut."),
            });
        }
    }
    Ok(issues)
}

/// Vouchers whose lines are not the ones they were saved with.
fn added_line_issues(conn: &Connection) -> Result<Vec<IntegrityIssue>, StorageError> {
    let issue = |message: String| IntegrityIssue {
        check: "voucher_lines_added".into(),
        message,
    };
    // A voucher and its lines are saved in one transaction and never deleted, so in the order they
    // were saved in, lines never go back to an earlier voucher. VACUUM keeps the order.
    let mut stmt = conn.prepare(
        "SELECT DISTINCT series_code, voucher_number, entry_date FROM (
             SELECT v.rowid AS voucher, v.series_code, v.voucher_number, v.entry_date,
                    MAX(v.rowid) OVER (ORDER BY l.rowid) AS latest
             FROM voucher_lines l JOIN vouchers v ON v.id = l.voucher_id)
         WHERE voucher < latest ORDER BY entry_date, series_code, voucher_number",
    )?;
    let mut issues = stmt
        .query_map([], |r| {
            Ok(issue(format!(
                "Tositteeseen {}-{:04} on lisätty rivejä sen tallentamisen jälkeen.",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?
            )))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let has_line_count: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('vouchers') WHERE name = 'line_count')",
        [],
        |r| r.get(0),
    )?;
    if has_line_count {
        let mut stmt = conn.prepare(
            "SELECT series_code, voucher_number FROM vouchers v
             WHERE line_count IS NOT NULL
               AND line_count != (SELECT COUNT(*) FROM voucher_lines WHERE voucher_id = v.id)
             ORDER BY entry_date, series_code, voucher_number",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(issue(format!(
                "Tositteella {}-{:04} on eri määrä rivejä kuin tallennettaessa.",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?
            )))
        })?;
        for row in rows {
            issues.push(row?);
        }
    }
    Ok(issues)
}

/// Views, virtual tables and anything else that kirja never makes, by name. A `.kirja` file has only
/// ordinary tables, indexes and triggers. Anything else could take the place of a table and run
/// endless SQL when it is read, so look for these before reading any table.
fn unexpected_schema_objects(conn: &Connection) -> Result<Vec<(String, String)>, StorageError> {
    // SQLite always begins `sql` like this. A virtual table also has the type 'table', and its `sql`
    // may have been edited, so list what is allowed.
    let mut stmt = conn.prepare(
        "SELECT CAST(name AS TEXT), CASE type WHEN 'view' THEN 'view' ELSE 'object' END
         FROM sqlite_master
         WHERE sql IS NOT NULL AND NOT (
             (type = 'table' AND sql LIKE 'CREATE TABLE%')
             OR (type = 'trigger' AND sql LIKE 'CREATE TRIGGER%')
             OR (type = 'index'
                 AND (sql LIKE 'CREATE INDEX%' OR sql LIKE 'CREATE UNIQUE INDEX%')))
         ORDER BY name",
    )?;
    let found = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get(1)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    Ok(found)
}

pub(crate) fn reject_unexpected_schema_objects(conn: &Connection) -> Result<(), StorageError> {
    match unexpected_schema_objects(conn)?.first() {
        None => Ok(()),
        Some((name, kind)) => Err(StorageError::CorruptedData(format!(
            "Tiedostossa on ylimääräinen {} '{name}'.",
            schema_object_fi(kind)
        ))),
    }
}

/// The Finnish name of an SQLite object `type`.
fn schema_object_fi(kind: &str) -> &str {
    match kind {
        "table" => "taulu",
        "view" => "näkymä",
        "index" => "indeksi",
        "trigger" => "herätin",
        other => other,
    }
}

fn format_fi_date(date: NaiveDate) -> String {
    date.format("%-d.%-m.%Y").to_string()
}

/// The amount as it is stored, so that a wrong one is not hidden by rounding.
fn exact_fi(amount: Decimal) -> String {
    amount.to_string().replace('.', ",")
}

fn reject_untrusted_triggers(conn: &Connection) -> Result<(), StorageError> {
    let mut trg_stmt = conn.prepare(
        "SELECT name, COALESCE(sql, '') FROM sqlite_master WHERE type = 'trigger' ORDER BY name ASC",
    )?;
    let triggers: Vec<(String, String)> = trg_stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (name, sql) in triggers {
        if !is_canonical_trigger(&name, &sql) {
            return Err(StorageError::CorruptedData(format!(
                "Tiedoston herätin '{name}' on ylimääräinen, tai sitä on muutettu."
            )));
        }
    }
    Ok(())
}

/// Ensures every statutory immutability and finalized-invoice guard trigger for the latest schema
/// is installed with canonical SQL before returning a writable `LedgerStore`.
/// Diagnostic callers can still open damaged ledgers via `LedgerStore::open_for_check`.
fn require_canonical_triggers(conn: &Connection) -> Result<(), StorageError> {
    let mut stmt =
        conn.prepare("SELECT name, COALESCE(sql, '') FROM sqlite_master WHERE type = 'trigger'")?;
    let present: HashMap<String, String> = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<HashMap<_, _>, _>>()?;

    for &(name, expected_sql) in REQUIRED_TRIGGER_DEFS
        .iter()
        .chain(INVOICE_V4_TRIGGER_DEFS.iter())
        .chain(std::iter::once(&CAPTURE_GUARD_TRIGGER_DEF))
        .chain(std::iter::once(&INVOICE_V11_TRIGGER_DEF))
        .chain(INVOICE_V12_TRIGGER_DEFS.iter())
        .chain(std::iter::once(&INVOICE_V13_TRIGGER_DEF))
        .chain(V17_TRIGGER_DEFS.iter())
    {
        match present.get(name) {
            None => {
                return Err(StorageError::CorruptedData(format!(
                    "Muuttamisen estävä suojaus '{name}' puuttuu. Tarkista tiedosto komennolla `kirja check`."
                )));
            }
            Some(actual_sql)
                if normalize_trigger_sql(actual_sql) != normalize_trigger_sql(expected_sql) =>
            {
                return Err(StorageError::CorruptedData(format!(
                    "Muuttamisen estävää suojausta '{name}' on muutettu. Tarkista tiedosto komennolla `kirja check`."
                )));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The id of the fiscal year a ledger was created with.
pub(crate) fn first_fiscal_year_id(conn: &Connection) -> Result<String, StorageError> {
    Ok(conn.query_row(
        "SELECT id FROM fiscal_years ORDER BY rowid LIMIT 1",
        [],
        |r| r.get(0),
    )?)
}

/// The content of a file that reserves the name of a ledger being published.
pub(crate) const NAME_RESERVATION: &[u8] = b"kirja: name reserved for a new ledger\n";

fn is_name_reservation(path: &Path) -> bool {
    use std::io::Read;

    let expected = NAME_RESERVATION.len() as u64;
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == expected) {
        return false;
    }
    // Limited, because the file can grow after the check.
    let mut content = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(expected + 1).read_to_end(&mut content))
        .is_ok_and(|_| content == NAME_RESERVATION)
}

/// Whether there is something at the path that a new ledger must not replace. A name reservation
/// does not count: it can be left behind by a crash, and publishing checks if it is in use.
/// Windows does not use reservations and never replaces one.
pub fn ledger_file_exists(path: &Path) -> bool {
    path.exists() && (cfg!(windows) || !is_name_reservation(path))
}

/// Refuse an existing file and create the missing parent directories.
fn prepare_new_ledger_path(path: &Path) -> Result<(), StorageError> {
    if ledger_file_exists(path) {
        return Err(StorageError::AlreadyExists(path.display().to_string()));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                StorageError::LedgerNotCreated(format!("Kansiota ei voitu luoda: {e}"))
            })?;
        }
    }
    Ok(())
}

/// Sources that kirja recognizes its own drafts by, so nobody can set or remove them.
fn is_reserved_source(source: &str) -> bool {
    [TAPPIO_DRAFT_SOURCE, DIFFERENCE_SOURCE].contains(&source)
}

fn ensure_source_not_reserved(source: Option<&str>) -> Result<(), StorageError> {
    match source {
        Some(s) if is_reserved_source(s) => Err(StorageError::ReservedDraftSource(s.into())),
        _ => Ok(()),
    }
}

pub(crate) fn normalize_staged_input(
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
    if let Some(code) = store.single_series_code()? {
        // An omitted series falls back to the ledger-wide series; an explicit different one is an error.
        if input.series_code.is_empty() {
            input.series_code = code;
        } else {
            ensure_series_allowed(&input.series_code, &code)?;
        }
    }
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

    check_voucher_texts(&input.description, input.reference.as_deref(), &input.lines)?;
    check_draft_texts(input.source.as_deref(), input.notes.as_deref())?;
    let mut corrected_lines = 0;
    if let Some(ref orig_id) = input.corrects_voucher_id {
        let orig_exists: bool = store.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM vouchers WHERE id = ?1)",
            [orig_id],
            |r| r.get(0),
        )?;
        if !orig_exists {
            return Err(StorageError::NotFound(format!(
                "Korjattavaa tositetta '{orig_id}'"
            )));
        }
        corrected_lines = posting_lines(&store.conn, orig_id)?.len();
    }
    check_voucher_line_count(input.lines.len(), corrected_lines)?;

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

/// Take the write lock while `&self` readers stay usable. Rolls back when dropped.
///
/// "Unchecked" means that nesting is an SQLite error instead of a compile error.
pub(crate) fn begin_immediate(conn: &Connection) -> Result<Transaction<'_>, StorageError> {
    Ok(Transaction::new_unchecked(
        conn,
        TransactionBehavior::Immediate,
    )?)
}

fn find_capture_draft(conn: &Connection, capture_id: &str) -> Result<Option<String>, StorageError> {
    Ok(conn
        .query_row(
            "SELECT staged_voucher_id FROM capture_imports WHERE capture_id = ?1",
            [capture_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Insert a pending draft whose input went through [`normalize_staged_input`].
pub(crate) fn insert_staged_voucher_in_tx(
    tx: &Transaction<'_>,
    normalized: StagedVoucherInput,
) -> Result<StagedVoucher, StorageError> {
    let id = format!("draft-{}", Uuid::new_v4());
    let now = Utc::now();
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
    let lines = insert_staged_lines_in_tx(tx, &id, normalized.lines)?;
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

/// The `updated_at` of a draft whose current one is `current`. Always later, so that no two versions
/// of a draft have the same one, even if they are made within the resolution of the clock or the
/// clock is set back.
fn next_draft_version(current: DateTime<Utc>) -> DateTime<Utc> {
    Utc::now().max(current + chrono::TimeDelta::microseconds(1))
}

/// Refuse to write if the invoice draft is no longer `read`, which was read before the write lock.
fn check_draft_version(tx: &Transaction<'_>, read: &Invoice) -> Result<(), StorageError> {
    let current = load_invoice(tx, &read.id)?;
    if current.status != InvoiceStatus::Draft {
        return Err(StorageError::InvoiceAlreadyFinalized(read.id.clone()));
    }
    if current.updated_at != read.updated_at {
        return Err(StorageError::InvoiceDraftChanged(read.invoice_number));
    }
    Ok(())
}

/// Give a pending draft a new version, because its receipts change in `tx`.
fn change_draft_version(
    tx: &Transaction<'_>,
    draft_id: &str,
) -> Result<DraftVersionChange, StorageError> {
    let (status, updated_at): (String, String) = tx
        .query_row(
            "SELECT status, updated_at FROM staged_vouchers WHERE id = ?1",
            [draft_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| StorageError::NotFound(format!("Luonnosta '{draft_id}'")))?;
    if status != "pending" {
        return Err(StorageError::StagedVoucherAlreadyCommitted(
            draft_id.to_string(),
        ));
    }
    let before = parse_dt(&updated_at)?;
    let after = next_draft_version(before);
    tx.execute(
        "UPDATE staged_vouchers SET updated_at = ?1 WHERE id = ?2",
        params![after.to_rfc3339(), draft_id],
    )?;
    Ok(DraftVersionChange { before, after })
}

fn insert_staged_receipt_in_tx(
    tx: &Transaction<'_>,
    staged_voucher_id: &str,
    filename: &str,
    mime_type: ReceiptMimeType,
    bytes: &[u8],
) -> Result<StagedReceiptMeta, StorageError> {
    check_receipt_filename(filename)?;
    mime_type.validate_content(filename, bytes)?;
    let id = format!("srcpt-{}", Uuid::new_v4());
    let sha256_hex = compute_sha256_hex(bytes);
    let now = Utc::now();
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
    choice: &RetainedEarningsAccount,
) -> Result<Account, StorageError> {
    let (code, seen_name) = match choice {
        RetainedEarningsAccount::Automatic => {
            return find_retained_earnings_account(accounts)
                .cloned()
                .ok_or(StorageError::NoRetainedEarningsAccount)
        }
        RetainedEarningsAccount::Ask => return Err(StorageError::NoRetainedEarningsAccount),
        RetainedEarningsAccount::Chosen { code, seen_name } => (code.trim(), seen_name),
    };
    let account = accounts
        .iter()
        .find(|a| a.code == code && !a.is_heading && a.is_active)
        .ok_or_else(|| DomainError::UnknownAccount(code.to_string()))?;
    // The account can have been changed since a caller listed it.
    if account.account_type != AccountType::Equity {
        return Err(StorageError::RetainedEarningsNotEquity(code.to_string()));
    }
    if seen_name.as_ref().is_some_and(|name| *name != account.name) {
        return Err(StorageError::RetainedEarningsRenamed(code.to_string()));
    }
    Ok(account.clone())
}

/// What to do with statement transactions that may already have been booked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateAction {
    /// The user has not decided yet: book nothing if there are any.
    Ask,
    /// Leave them out and book the rest.
    Skip,
    /// Book them too.
    Book,
}

/// How a draft's version, its `updated_at`, changed. Whoever had `before` open has seen everything
/// that `after` has, apart from this change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DraftVersionChange {
    pub before: DateTime<Utc>,
    pub after: DateTime<Utc>,
}

/// The user's decision on transactions that may already have been booked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateChoice {
    pub action: DuplicateAction,
    /// The ones the vouchers were made with and the user was shown, in the preview or in the
    /// question. The choice does not hold for any others.
    pub seen: Vec<PossibleDuplicate>,
    /// The places of the vouchers that were left out when the payments were matched with invoices
    /// and payroll, because they were marked then. Only these can be skipped.
    pub left_out: Vec<usize>,
}

/// What [`LedgerStore::commit_statement_vouchers`] did.
#[derive(Debug)]
pub enum StatementOutcome {
    Committed {
        vouchers: Vec<Voucher>,
        /// Transactions left out, because they may already have been booked.
        skipped: Vec<PossibleDuplicate>,
    },
    /// Nothing was booked: the user must first decide what to do with these.
    PossibleDuplicates(Vec<PossibleDuplicate>),
    /// Nothing was booked: a transaction the user saw marked no longer looks booked, so the
    /// statement must be matched again.
    DuplicatesGone,
    /// Nothing was booked: a transaction to skip was not marked when the payments were matched. It
    /// may hold the match of another payment, so the statement must be matched again.
    SkippedWasMatched,
}

/// Whether `v` repeats balances of an earlier fiscal year in the same file. Imports and older
/// versions describe their opening vouchers in different ways, so the lines decide: on the first
/// day, only balance sheet accounts and no liability debited. A payment always debits one, so it
/// is never mistaken for an opening voucher.
fn is_carried_forward(v: &Voucher, fy: &FiscalYear, types: &HashMap<&str, AccountType>) -> bool {
    // A correction on the first day may be the reversal of a payment.
    if v.entry_date != fy.start_date || v.corrects_voucher_id.is_some() {
        return false;
    }
    // An overpaid liability is a debit in the opening voucher, so known openings are also
    // recognized by what kirja and the Tappio import write. A payment only credits
    // assets, whatever its description says.
    let is_known = v.description.starts_with(OPENING_DESCRIPTION)
        || v.description.starts_with("Tilikauden avaus (")
        || matches!(v.reference.as_deref(), Some("TLK-AVAUS" | "TLK-0"));
    let has_asset = |side: Side| {
        v.lines.iter().any(|l| {
            l.side == side && types.get(l.account_code.as_str()) == Some(&AccountType::Asset)
        })
    };
    (is_known && (has_asset(Side::Debit) || !has_asset(Side::Credit)))
        || v.lines.iter().all(|l| {
            types.get(l.account_code.as_str()).is_some_and(|t| {
                t.is_balance_sheet() && !(*t == AccountType::Liability && l.side == Side::Debit)
            })
        })
}

/// Account for the previous year's result when a new fiscal year carries balances forward, or
/// `None` when no account clearly holds retained earnings, so the user must choose one. Never
/// guesses: a result booked to share capital or a fund would be a wrong entry in an immutable
/// voucher.
pub fn find_retained_earnings_account(accounts: &[Account]) -> Option<&Account> {
    // The same code can mean something else in another chart (2250 is the SVOP fund in
    // Liikekirjuri), so the name must say retained earnings even for the known codes.
    const RETAINED_EARNINGS: [&str; 4] = ["edellisten", "retained", "ylijäämä", "voitto"];
    const NOT_RETAINED_EARNINGS: [&str; 5] = [
        "osakepääoma",
        "osuuspääoma",
        "peruspääoma",
        "rahasto",
        "share capital",
    ];
    let candidates: Vec<(&Account, String)> = accounts
        .iter()
        .filter(|a| !a.is_heading && a.is_active && a.account_type == AccountType::Equity)
        .map(|a| (a, a.name.to_lowercase()))
        .filter(|(_, name)| {
            RETAINED_EARNINGS.iter().any(|w| name.contains(w))
                && !NOT_RETAINED_EARNINGS.iter().any(|w| name.contains(w))
                // "Tilikauden voitto" is the current year's result.
                && (!name.contains("tilikauden") || name.contains("edellis"))
        })
        .collect();

    // Standard Finnish retained earnings account codes in priority order:
    // 2280 (Liikekirjuri / Asunto-Oy / Vuokraustoiminta), 2250 (Tappio), 2010 (Yhdistys)
    ["2280", "2250", "2010"]
        .iter()
        .find_map(|code| candidates.iter().find(|(a, _)| a.code == *code))
        // Custom charts can use any code.
        .or_else(|| candidates.first())
        .map(|(a, _)| *a)
}

pub(crate) fn parse_date(s: &str) -> Result<NaiveDate, StorageError> {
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
