use rusqlite::Connection;

use crate::StorageError;

/// Expected SQLite application ID: ASCII `"KIRJ"` (`0x4B49524A`).
pub const KIRJA_APPLICATION_ID: i32 = 0x4B49_524A;

/// Names of all mandatory immutability and period-guard SQLite triggers.
pub const REQUIRED_TRIGGERS: &[&str] = &[
    "trg_vouchers_no_update",
    "trg_vouchers_no_delete",
    "trg_voucher_lines_no_update",
    "trg_voucher_lines_no_delete",
    "trg_voucher_lines_open_fiscal_year",
    "trg_voucher_lines_open_vat_period",
    "trg_vouchers_open_fiscal_year",
    "trg_vouchers_open_vat_period",
    "trg_fiscal_years_locked_no_update",
    "trg_fiscal_years_no_delete",
    "trg_vat_periods_locked_no_update",
    "trg_vat_periods_no_delete",
    "trg_receipts_no_update",
    "trg_receipts_no_delete",
    "trg_voucher_receipts_no_update",
    "trg_voucher_receipts_no_delete",
    "trg_voucher_receipts_open_fiscal_year",
    "trg_accounts_referenced_no_reclassify",
    "trg_accounts_referenced_no_delete",
    "trg_vat_codes_referenced_no_mutate",
];

/// Canonical SQL definitions for every required immutability and period-guard trigger.
/// Used both during migration creation and during `verify_integrity()` to detect tampered
/// or hollowed-out trigger definitions.
pub const REQUIRED_TRIGGER_DEFS: &[(&str, &str)] = &[
    (
        "trg_vouchers_no_update",
        "CREATE TRIGGER trg_vouchers_no_update BEFORE UPDATE ON vouchers BEGIN SELECT RAISE(ABORT, 'Committed vouchers are immutable (Kirjanpitolaki); create a correcting voucher instead'); END",
    ),
    (
        "trg_vouchers_no_delete",
        "CREATE TRIGGER trg_vouchers_no_delete BEFORE DELETE ON vouchers BEGIN SELECT RAISE(ABORT, 'Committed vouchers cannot be deleted (Kirjanpitolaki)'); END",
    ),
    (
        "trg_voucher_lines_no_update",
        "CREATE TRIGGER trg_voucher_lines_no_update BEFORE UPDATE ON voucher_lines BEGIN SELECT RAISE(ABORT, 'Committed voucher lines are immutable (Kirjanpitolaki)'); END",
    ),
    (
        "trg_voucher_lines_no_delete",
        "CREATE TRIGGER trg_voucher_lines_no_delete BEFORE DELETE ON voucher_lines BEGIN SELECT RAISE(ABORT, 'Committed voucher lines cannot be deleted (Kirjanpitolaki)'); END",
    ),
    (
        "trg_voucher_lines_open_fiscal_year",
        "CREATE TRIGGER trg_voucher_lines_open_fiscal_year BEFORE INSERT ON voucher_lines BEGIN SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM vouchers v INNER JOIN fiscal_years fy ON fy.id = v.fiscal_year_id WHERE v.id = NEW.voucher_id AND fy.status = 'open' AND v.entry_date >= fy.start_date AND v.entry_date <= fy.end_date) THEN RAISE(ABORT, 'Voucher lines can only be inserted into vouchers within an open fiscal year') END; END",
    ),
    (
        "trg_voucher_lines_open_vat_period",
        "CREATE TRIGGER trg_voucher_lines_open_vat_period BEFORE INSERT ON voucher_lines BEGIN SELECT CASE WHEN EXISTS (SELECT 1 FROM vouchers v INNER JOIN vat_periods vp ON vp.fiscal_year_id = v.fiscal_year_id WHERE v.id = NEW.voucher_id AND vp.status = 'locked' AND v.entry_date >= vp.start_date AND v.entry_date <= vp.end_date) THEN RAISE(ABORT, 'Voucher lines cannot be inserted into a locked VAT period') END; END",
    ),
    (
        "trg_vouchers_open_fiscal_year",
        "CREATE TRIGGER trg_vouchers_open_fiscal_year BEFORE INSERT ON vouchers BEGIN SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM fiscal_years WHERE id = NEW.fiscal_year_id AND status = 'open' AND NEW.entry_date >= start_date AND NEW.entry_date <= end_date) THEN RAISE(ABORT, 'Voucher date must fall within an open fiscal year') END; END",
    ),
    (
        "trg_vouchers_open_vat_period",
        "CREATE TRIGGER trg_vouchers_open_vat_period BEFORE INSERT ON vouchers BEGIN SELECT CASE WHEN EXISTS (SELECT 1 FROM vat_periods WHERE fiscal_year_id = NEW.fiscal_year_id AND status = 'locked' AND NEW.entry_date >= start_date AND NEW.entry_date <= end_date) THEN RAISE(ABORT, 'Voucher date falls within a locked VAT period') END; END",
    ),
    (
        "trg_fiscal_years_locked_no_update",
        "CREATE TRIGGER trg_fiscal_years_locked_no_update BEFORE UPDATE ON fiscal_years WHEN OLD.status = 'locked' BEGIN SELECT RAISE(ABORT, 'Locked fiscal years are immutable (Kirjanpitolaki)'); END",
    ),
    (
        "trg_fiscal_years_no_delete",
        "CREATE TRIGGER trg_fiscal_years_no_delete BEFORE DELETE ON fiscal_years BEGIN SELECT RAISE(ABORT, 'Fiscal years cannot be deleted (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vat_periods_locked_no_update",
        "CREATE TRIGGER trg_vat_periods_locked_no_update BEFORE UPDATE ON vat_periods WHEN OLD.status = 'locked' BEGIN SELECT RAISE(ABORT, 'Locked VAT periods are immutable (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vat_periods_no_delete",
        "CREATE TRIGGER trg_vat_periods_no_delete BEFORE DELETE ON vat_periods BEGIN SELECT RAISE(ABORT, 'VAT periods cannot be deleted (Kirjanpitolaki)'); END",
    ),
    (
        "trg_receipts_no_update",
        "CREATE TRIGGER trg_receipts_no_update BEFORE UPDATE ON receipts BEGIN SELECT RAISE(ABORT, 'Stored receipts are immutable (Kirjanpitolaki)'); END",
    ),
    (
        "trg_receipts_no_delete",
        "CREATE TRIGGER trg_receipts_no_delete BEFORE DELETE ON receipts BEGIN SELECT RAISE(ABORT, 'Stored receipts cannot be deleted (Kirjanpitolaki)'); END",
    ),
    (
        "trg_voucher_receipts_no_update",
        "CREATE TRIGGER trg_voucher_receipts_no_update BEFORE UPDATE ON voucher_receipts BEGIN SELECT RAISE(ABORT, 'Voucher receipt links are immutable'); END",
    ),
    (
        "trg_voucher_receipts_no_delete",
        "CREATE TRIGGER trg_voucher_receipts_no_delete BEFORE DELETE ON voucher_receipts BEGIN SELECT RAISE(ABORT, 'Voucher receipt links cannot be deleted'); END",
    ),
    (
        "trg_voucher_receipts_open_fiscal_year",
        "CREATE TRIGGER trg_voucher_receipts_open_fiscal_year BEFORE INSERT ON voucher_receipts BEGIN SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM vouchers v INNER JOIN fiscal_years fy ON fy.id = v.fiscal_year_id WHERE v.id = NEW.voucher_id AND fy.status = 'open') THEN RAISE(ABORT, 'Receipts cannot be attached to vouchers in a locked fiscal year') END; END",
    ),
    (
        "trg_accounts_referenced_no_reclassify",
        "CREATE TRIGGER trg_accounts_referenced_no_reclassify BEFORE UPDATE ON accounts WHEN (OLD.account_type != NEW.account_type OR OLD.report_group != NEW.report_group OR OLD.is_heading != NEW.is_heading) AND EXISTS (SELECT 1 FROM voucher_lines WHERE account_code = OLD.code) BEGIN SELECT RAISE(ABORT, 'Accounts referenced by committed vouchers cannot be reclassified (Kirjanpitolaki)'); END",
    ),
    (
        "trg_accounts_referenced_no_delete",
        "CREATE TRIGGER trg_accounts_referenced_no_delete BEFORE DELETE ON accounts WHEN EXISTS (SELECT 1 FROM voucher_lines WHERE account_code = OLD.code) BEGIN SELECT RAISE(ABORT, 'Accounts referenced by committed vouchers cannot be deleted (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vat_codes_referenced_no_mutate",
        "CREATE TRIGGER trg_vat_codes_referenced_no_mutate BEFORE UPDATE ON vat_codes WHEN (OLD.rate != NEW.rate OR OLD.direction != NEW.direction) AND EXISTS (SELECT 1 FROM voucher_lines WHERE vat_code = OLD.code) BEGIN SELECT RAISE(ABORT, 'VAT codes referenced by committed vouchers cannot change rate or direction (Kirjanpitolaki)'); END",
    ),
];

/// Normalize trigger SQL text for tamper-detection comparisons against [`REQUIRED_TRIGGER_DEFS`].
pub fn normalize_trigger_sql(sql: &str) -> String {
    let collapsed: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim().trim_end_matches(';').trim();
    let without_if = if let Some(rest) = trimmed.strip_prefix("CREATE TRIGGER IF NOT EXISTS ") {
        format!("CREATE TRIGGER {rest}")
    } else if let Some(rest) = trimmed.strip_prefix("create trigger if not exists ") {
        format!("CREATE TRIGGER {rest}")
    } else {
        trimmed.to_string()
    };
    without_if
        .replace("( ", "(")
        .replace(" )", ")")
        .replace(" ;", ";")
}

const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS organization (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    name TEXT NOT NULL,
    business_id TEXT,
    domicile TEXT,
    template_kind TEXT NOT NULL,
    currency TEXT NOT NULL DEFAULT 'EUR',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS vat_codes (
    code TEXT PRIMARY KEY,
    description TEXT NOT NULL,
    rate TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('sales', 'purchase', 'reverse_charge', 'exempt')),
    vat_account_code TEXT,
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1))
);

CREATE TABLE IF NOT EXISTS accounts (
    code TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    account_type TEXT NOT NULL CHECK (account_type IN ('asset', 'liability', 'equity', 'revenue', 'expense')),
    parent_code TEXT REFERENCES accounts(code),
    is_heading INTEGER NOT NULL DEFAULT 0 CHECK (is_heading IN (0, 1)),
    default_vat_code TEXT REFERENCES vat_codes(code),
    report_group TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1))
);

CREATE TABLE IF NOT EXISTS fiscal_years (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    start_date TEXT NOT NULL,
    end_date TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'locked')),
    locked_at TEXT,
    CHECK (start_date <= end_date)
);

CREATE TABLE IF NOT EXISTS vat_periods (
    id TEXT PRIMARY KEY,
    fiscal_year_id TEXT NOT NULL REFERENCES fiscal_years(id),
    start_date TEXT NOT NULL,
    end_date TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'locked')),
    locked_at TEXT,
    net_vat_payable TEXT,
    CHECK (start_date <= end_date)
);

CREATE TABLE IF NOT EXISTS voucher_series (
    code TEXT PRIMARY KEY,
    name TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS vouchers (
    id TEXT PRIMARY KEY,
    fiscal_year_id TEXT NOT NULL REFERENCES fiscal_years(id),
    series_code TEXT NOT NULL REFERENCES voucher_series(code),
    voucher_number INTEGER NOT NULL CHECK (voucher_number >= 1),
    entry_date TEXT NOT NULL,
    description TEXT NOT NULL,
    reference TEXT,
    corrects_voucher_id TEXT REFERENCES vouchers(id),
    committed_at TEXT NOT NULL,
    UNIQUE (fiscal_year_id, series_code, voucher_number)
);

CREATE INDEX IF NOT EXISTS idx_vouchers_fy_date
    ON vouchers (fiscal_year_id, entry_date, series_code, voucher_number);

CREATE TABLE IF NOT EXISTS voucher_lines (
    id TEXT PRIMARY KEY,
    voucher_id TEXT NOT NULL REFERENCES vouchers(id),
    line_no INTEGER NOT NULL CHECK (line_no >= 1),
    account_code TEXT NOT NULL REFERENCES accounts(code),
    side TEXT NOT NULL CHECK (side IN ('debit', 'credit')),
    amount TEXT NOT NULL,
    description TEXT,
    vat_code TEXT REFERENCES vat_codes(code),
    vat_rate TEXT,
    vat_amount TEXT,
    UNIQUE (voucher_id, line_no)
);

CREATE INDEX IF NOT EXISTS idx_voucher_lines_account
    ON voucher_lines (account_code, voucher_id);

CREATE TABLE IF NOT EXISTS receipts (
    id TEXT PRIMARY KEY,
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL CHECK (mime_type IN ('application/pdf', 'image/jpeg', 'image/png')),
    sha256_hex TEXT NOT NULL UNIQUE,
    byte_size INTEGER NOT NULL CHECK (byte_size >= 0),
    content BLOB NOT NULL,
    uploaded_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS voucher_receipts (
    voucher_id TEXT NOT NULL REFERENCES vouchers(id),
    receipt_id TEXT NOT NULL REFERENCES receipts(id),
    attached_at TEXT NOT NULL,
    PRIMARY KEY (voucher_id, receipt_id)
);

-- =========================================================================
-- Kirjanpitolaki 1336/1997 Immutability & Period-Guard Triggers
-- =========================================================================

CREATE TRIGGER IF NOT EXISTS trg_vouchers_no_update
BEFORE UPDATE ON vouchers
BEGIN
    SELECT RAISE(ABORT, 'Committed vouchers are immutable (Kirjanpitolaki); create a correcting voucher instead');
END;

CREATE TRIGGER IF NOT EXISTS trg_vouchers_no_delete
BEFORE DELETE ON vouchers
BEGIN
    SELECT RAISE(ABORT, 'Committed vouchers cannot be deleted (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_voucher_lines_no_update
BEFORE UPDATE ON voucher_lines
BEGIN
    SELECT RAISE(ABORT, 'Committed voucher lines are immutable (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_voucher_lines_no_delete
BEFORE DELETE ON voucher_lines
BEGIN
    SELECT RAISE(ABORT, 'Committed voucher lines cannot be deleted (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_vouchers_open_fiscal_year
BEFORE INSERT ON vouchers
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (
            SELECT 1 FROM fiscal_years
            WHERE id = NEW.fiscal_year_id
              AND status = 'open'
              AND NEW.entry_date >= start_date
              AND NEW.entry_date <= end_date
        )
        THEN RAISE(ABORT, 'Voucher date must fall within an open fiscal year')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_vouchers_open_vat_period
BEFORE INSERT ON vouchers
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM vat_periods
            WHERE fiscal_year_id = NEW.fiscal_year_id
              AND status = 'locked'
              AND NEW.entry_date >= start_date
              AND NEW.entry_date <= end_date
        )
        THEN RAISE(ABORT, 'Voucher date falls within a locked VAT period')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_fiscal_years_locked_no_update
BEFORE UPDATE ON fiscal_years
WHEN OLD.status = 'locked'
BEGIN
    SELECT RAISE(ABORT, 'Locked fiscal years are immutable (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_fiscal_years_no_delete
BEFORE DELETE ON fiscal_years
BEGIN
    SELECT RAISE(ABORT, 'Fiscal years cannot be deleted (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_vat_periods_locked_no_update
BEFORE UPDATE ON vat_periods
WHEN OLD.status = 'locked'
BEGIN
    SELECT RAISE(ABORT, 'Locked VAT periods are immutable (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_vat_periods_no_delete
BEFORE DELETE ON vat_periods
BEGIN
    SELECT RAISE(ABORT, 'VAT periods cannot be deleted (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_receipts_no_update
BEFORE UPDATE ON receipts
BEGIN
    SELECT RAISE(ABORT, 'Stored receipts are immutable (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_receipts_no_delete
BEFORE DELETE ON receipts
BEGIN
    SELECT RAISE(ABORT, 'Stored receipts cannot be deleted (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_voucher_receipts_no_update
BEFORE UPDATE ON voucher_receipts
BEGIN
    SELECT RAISE(ABORT, 'Voucher receipt links are immutable');
END;

CREATE TRIGGER IF NOT EXISTS trg_voucher_receipts_no_delete
BEFORE DELETE ON voucher_receipts
BEGIN
    SELECT RAISE(ABORT, 'Voucher receipt links cannot be deleted');
END;
"#;

/// Schema version 2: mutable staging voucher drafts (*tositeluonnokset*) living cleanly outside
/// the immutable statutory ledger until explicitly approved and committed.
const MIGRATION_V2: &str = r#"
CREATE TABLE IF NOT EXISTS staged_vouchers (
    id TEXT PRIMARY KEY,
    fiscal_year_id TEXT NOT NULL REFERENCES fiscal_years(id),
    series_code TEXT NOT NULL,
    entry_date TEXT NOT NULL,
    description TEXT NOT NULL,
    reference TEXT,
    corrects_voucher_id TEXT REFERENCES vouchers(id),
    source TEXT,
    notes TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'committed')),
    committed_voucher_id TEXT REFERENCES vouchers(id),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_staged_vouchers_fy_status
    ON staged_vouchers (fiscal_year_id, status, entry_date);

CREATE TABLE IF NOT EXISTS staged_voucher_lines (
    id TEXT PRIMARY KEY,
    staged_voucher_id TEXT NOT NULL REFERENCES staged_vouchers(id) ON DELETE CASCADE,
    line_no INTEGER NOT NULL CHECK (line_no >= 1),
    account_code TEXT NOT NULL,
    side TEXT NOT NULL CHECK (side IN ('debit', 'credit')),
    amount TEXT NOT NULL,
    description TEXT,
    vat_code TEXT,
    vat_rate TEXT,
    vat_amount TEXT,
    UNIQUE (staged_voucher_id, line_no)
);

CREATE TABLE IF NOT EXISTS staged_voucher_receipts (
    id TEXT PRIMARY KEY,
    staged_voucher_id TEXT NOT NULL REFERENCES staged_vouchers(id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL CHECK (mime_type IN ('application/pdf', 'image/jpeg', 'image/png')),
    sha256_hex TEXT NOT NULL,
    byte_size INTEGER NOT NULL CHECK (byte_size >= 0),
    content BLOB NOT NULL,
    attached_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_staged_voucher_receipts_draft
    ON staged_voucher_receipts (staged_voucher_id, attached_at);
"#;

/// Schema version 3: additional Kirjanpitolaki tamper-resistance triggers guarding
/// `voucher_lines` inserts, locked-period receipt attachments, and reclassification of
/// accounts or VAT codes already referenced by committed postings.
const MIGRATION_V3: &str = r#"
CREATE TRIGGER IF NOT EXISTS trg_voucher_lines_open_fiscal_year
BEFORE INSERT ON voucher_lines
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (
            SELECT 1 FROM vouchers v
            INNER JOIN fiscal_years fy ON fy.id = v.fiscal_year_id
            WHERE v.id = NEW.voucher_id
              AND fy.status = 'open'
              AND v.entry_date >= fy.start_date
              AND v.entry_date <= fy.end_date
        )
        THEN RAISE(ABORT, 'Voucher lines can only be inserted into vouchers within an open fiscal year')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_voucher_lines_open_vat_period
BEFORE INSERT ON voucher_lines
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM vouchers v
            INNER JOIN vat_periods vp ON vp.fiscal_year_id = v.fiscal_year_id
            WHERE v.id = NEW.voucher_id
              AND vp.status = 'locked'
              AND v.entry_date >= vp.start_date
              AND v.entry_date <= vp.end_date
        )
        THEN RAISE(ABORT, 'Voucher lines cannot be inserted into a locked VAT period')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_voucher_receipts_open_fiscal_year
BEFORE INSERT ON voucher_receipts
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (
            SELECT 1 FROM vouchers v
            INNER JOIN fiscal_years fy ON fy.id = v.fiscal_year_id
            WHERE v.id = NEW.voucher_id
              AND fy.status = 'open'
        )
        THEN RAISE(ABORT, 'Receipts cannot be attached to vouchers in a locked fiscal year')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_accounts_referenced_no_reclassify
BEFORE UPDATE ON accounts
WHEN (OLD.account_type != NEW.account_type OR OLD.report_group != NEW.report_group OR OLD.is_heading != NEW.is_heading)
 AND EXISTS (SELECT 1 FROM voucher_lines WHERE account_code = OLD.code)
BEGIN
    SELECT RAISE(ABORT, 'Accounts referenced by committed vouchers cannot be reclassified (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_accounts_referenced_no_delete
BEFORE DELETE ON accounts
WHEN EXISTS (SELECT 1 FROM voucher_lines WHERE account_code = OLD.code)
BEGIN
    SELECT RAISE(ABORT, 'Accounts referenced by committed vouchers cannot be deleted (Kirjanpitolaki)');
END;

CREATE TRIGGER IF NOT EXISTS trg_vat_codes_referenced_no_mutate
BEFORE UPDATE ON vat_codes
WHEN (OLD.rate != NEW.rate OR OLD.direction != NEW.direction)
 AND EXISTS (SELECT 1 FROM voucher_lines WHERE vat_code = OLD.code)
BEGIN
    SELECT RAISE(ABORT, 'VAT codes referenced by committed vouchers cannot change rate or direction (Kirjanpitolaki)');
END;
"#;

pub const LATEST_SCHEMA_VERSION: i64 = 3;

pub fn configure_connection(conn: &Connection) -> Result<(), StorageError> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    Ok(())
}

pub fn configure_read_only_connection(conn: &Connection) -> Result<(), StorageError> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "query_only", "ON")?;
    Ok(())
}

pub fn apply_migrations(conn: &Connection) -> Result<(), StorageError> {
    configure_connection(conn)?;
    conn.pragma_update(None, "application_id", KIRJA_APPLICATION_ID)?;

    conn.execute_batch(MIGRATION_V1)?;

    let v1_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 1)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v1_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    conn.execute_batch(MIGRATION_V2)?;

    let v2_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 2)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v2_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (2, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    conn.execute_batch(MIGRATION_V3)?;

    let v3_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 3)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v3_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (3, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    Ok(())
}

/// Apply any pending incremental migrations (e.g. upgrading a v1 `.kirja` file to v2) without
/// taking a write lock when the database is already on [`LATEST_SCHEMA_VERSION`].
pub fn ensure_latest_schema(conn: &Connection) -> Result<(), StorageError> {
    let current_version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    if current_version < LATEST_SCHEMA_VERSION {
        apply_migrations(conn)?;
    }
    Ok(())
}
