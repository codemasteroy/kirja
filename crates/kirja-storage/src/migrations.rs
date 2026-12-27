use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode};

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

/// Schema version 4: seller billing profile fields on `organization`, saved `contacts`,
/// and Finnish invoicing tables (`invoices`, `invoice_lines`) with immutability guards
/// protecting finalized invoices.
const MIGRATION_V4_TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS contacts (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    business_id TEXT,
    street_address TEXT,
    postal_code TEXT,
    city TEXT,
    country TEXT NOT NULL DEFAULT 'Suomi',
    email TEXT,
    phone TEXT,
    reference_note TEXT,
    payment_terms_days INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_contacts_name ON contacts (name);

CREATE TABLE IF NOT EXISTS invoices (
    id TEXT PRIMARY KEY,
    fiscal_year_id TEXT NOT NULL REFERENCES fiscal_years(id),
    invoice_number INTEGER NOT NULL UNIQUE CHECK (invoice_number >= 1),
    status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'issued', 'paid', 'credited')),
    kind TEXT NOT NULL DEFAULT 'invoice' CHECK (kind IN ('invoice', 'credit_note')),
    credits_invoice_id TEXT REFERENCES invoices(id),
    contact_id TEXT REFERENCES contacts(id) ON DELETE SET NULL,
    buyer_name TEXT NOT NULL,
    buyer_business_id TEXT,
    buyer_address TEXT,
    buyer_postal_code TEXT,
    buyer_city TEXT,
    buyer_country TEXT,
    buyer_email TEXT,
    issue_date TEXT NOT NULL,
    due_date TEXT NOT NULL,
    delivery_date TEXT,
    payment_terms_days INTEGER NOT NULL DEFAULT 14,
    late_interest_pct TEXT,
    our_reference TEXT,
    your_reference TEXT,
    reference_format TEXT NOT NULL DEFAULT 'finnish' CHECK (reference_format IN ('finnish', 'rf')),
    reference_number TEXT NOT NULL,
    virtual_barcode TEXT,
    receivable_account_code TEXT NOT NULL,
    notes TEXT,
    voucher_id TEXT REFERENCES vouchers(id),
    staged_voucher_id TEXT REFERENCES staged_vouchers(id) ON DELETE SET NULL,
    receipt_id TEXT REFERENCES receipts(id),
    subtotal_net TEXT NOT NULL,
    total_vat TEXT NOT NULL,
    total_gross TEXT NOT NULL,
    issued_at TEXT,
    paid_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_invoices_fy_status
    ON invoices (fiscal_year_id, status, issue_date);

CREATE INDEX IF NOT EXISTS idx_invoices_reference
    ON invoices (reference_number);

CREATE TABLE IF NOT EXISTS invoice_lines (
    id TEXT PRIMARY KEY,
    invoice_id TEXT NOT NULL REFERENCES invoices(id) ON DELETE CASCADE,
    line_no INTEGER NOT NULL CHECK (line_no >= 1),
    description TEXT NOT NULL,
    quantity TEXT NOT NULL,
    unit TEXT NOT NULL,
    unit_price_net TEXT NOT NULL,
    vat_code TEXT REFERENCES vat_codes(code),
    vat_rate TEXT NOT NULL,
    account_code TEXT NOT NULL REFERENCES accounts(code),
    line_net TEXT NOT NULL,
    line_vat TEXT NOT NULL,
    line_gross TEXT NOT NULL,
    UNIQUE (invoice_id, line_no)
);

CREATE INDEX IF NOT EXISTS idx_invoice_lines_inv
    ON invoice_lines (invoice_id, line_no);

CREATE TRIGGER IF NOT EXISTS trg_invoices_issued_no_delete
BEFORE DELETE ON invoices
WHEN OLD.status != 'draft'
BEGIN
    SELECT RAISE(ABORT, 'Finalized invoices cannot be deleted; create a credit note instead');
END;

CREATE TRIGGER IF NOT EXISTS trg_invoices_issued_no_mutate
BEFORE UPDATE ON invoices
WHEN OLD.status != 'draft'
 AND (
    OLD.invoice_number != NEW.invoice_number
    OR OLD.kind != NEW.kind
    OR OLD.buyer_name != NEW.buyer_name
    OR OLD.issue_date != NEW.issue_date
    OR OLD.due_date != NEW.due_date
    OR OLD.reference_number != NEW.reference_number
    OR OLD.subtotal_net != NEW.subtotal_net
    OR OLD.total_vat != NEW.total_vat
    OR OLD.total_gross != NEW.total_gross
 )
BEGIN
    SELECT RAISE(ABORT, 'Finalized invoice core fields are immutable; create a credit note instead');
END;

CREATE TRIGGER IF NOT EXISTS trg_invoice_lines_issued_no_insert
BEFORE INSERT ON invoice_lines
WHEN EXISTS (SELECT 1 FROM invoices WHERE id = NEW.invoice_id AND status != 'draft')
BEGIN
    SELECT RAISE(ABORT, 'Lines cannot be added to a finalized invoice');
END;

CREATE TRIGGER IF NOT EXISTS trg_invoice_lines_issued_no_update
BEFORE UPDATE ON invoice_lines
WHEN EXISTS (SELECT 1 FROM invoices WHERE id = OLD.invoice_id AND status != 'draft')
BEGIN
    SELECT RAISE(ABORT, 'Lines of a finalized invoice are immutable');
END;

CREATE TRIGGER IF NOT EXISTS trg_invoice_lines_issued_no_delete
BEFORE DELETE ON invoice_lines
WHEN EXISTS (SELECT 1 FROM invoices WHERE id = OLD.invoice_id AND status != 'draft')
BEGIN
    SELECT RAISE(ABORT, 'Lines of a finalized invoice cannot be deleted');
END;
"#;

const ORG_V4_COLUMNS: &[(&str, &str)] = &[
    ("street_address", "TEXT"),
    ("postal_code", "TEXT"),
    ("city", "TEXT"),
    ("iban", "TEXT"),
    ("bic", "TEXT"),
    ("vat_id", "TEXT"),
    (
        "vat_registered",
        "INTEGER NOT NULL DEFAULT 1 CHECK (vat_registered IN (0, 1))",
    ),
    ("email", "TEXT"),
    ("phone", "TEXT"),
    ("default_payment_terms_days", "INTEGER NOT NULL DEFAULT 14"),
    ("default_late_interest_pct", "TEXT"),
    ("invoice_footer", "TEXT"),
];

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    col_name: &str,
    col_def: &str,
) -> Result<(), StorageError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let existing: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !existing.iter().any(|c| c == col_name) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {col_name} {col_def}"),
            [],
        )?;
    }
    Ok(())
}

const MIGRATION_V8: &str = r#"
INSERT OR IGNORE INTO vat_codes (code, description, rate, direction, vat_account_code, is_active)
SELECT 'ALV135', 'Kotimaan myynti 13,5 % (alennettu verokanta)', '13.5', direction, vat_account_code, 1
FROM vat_codes WHERE code = 'ALV14';

INSERT OR IGNORE INTO vat_codes (code, description, rate, direction, vat_account_code, is_active)
SELECT 'OSTO135', 'Kotimaan vähennettävä osto 13,5 %', '13.5', direction, vat_account_code, 1
FROM vat_codes WHERE code = 'OSTO14';
"#;

/// Schema version 10: which receipt package (`.kuitti`) each draft came from.
///
/// The primary key makes importing a package twice harmless. The row disappears with its draft,
/// so a package can be imported again after the draft is deleted; committed drafts are kept.
const MIGRATION_V10: &str = r#"
CREATE TABLE IF NOT EXISTS capture_imports (
    capture_id TEXT PRIMARY KEY,
    staged_voucher_id TEXT NOT NULL REFERENCES staged_vouchers(id) ON DELETE CASCADE,
    imported_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_capture_imports_draft
    ON capture_imports (staged_voucher_id);
"#;

/// Part of schema version 10: a draft made from a receipt package cannot be marked committed
/// when its voucher has no lines. Name and SQL, as in [`REQUIRED_TRIGGER_DEFS`]; kept apart
/// because ledgers on earlier versions do not have it.
///
/// It repeats the rule in `LedgerStore::validate_staged_voucher` for kirja versions that do not
/// know it. They mark the draft in the transaction that writes the voucher, so the whole commit
/// rolls back. It looks at the lines that were booked, not at the draft's: those may have been
/// saved by someone else after the older version read the draft.
pub const CAPTURE_GUARD_TRIGGER_DEF: (&str, &str) = (
    "trg_staged_vouchers_capture_needs_lines",
    "CREATE TRIGGER IF NOT EXISTS trg_staged_vouchers_capture_needs_lines BEFORE UPDATE OF status ON staged_vouchers WHEN NEW.status = 'committed' AND EXISTS (SELECT 1 FROM capture_imports WHERE staged_voucher_id = OLD.id) AND NOT EXISTS (SELECT 1 FROM voucher_lines WHERE voucher_id = NEW.committed_voucher_id) BEGIN SELECT RAISE(ABORT, 'A draft created from a phone receipt needs posting lines before approval'); END",
);

/// Canonical definitions for the finalized-invoice immutability triggers introduced in schema v4.
pub const INVOICE_V4_TRIGGER_DEFS: &[(&str, &str)] = &[
    (
        "trg_invoices_issued_no_delete",
        "CREATE TRIGGER trg_invoices_issued_no_delete BEFORE DELETE ON invoices WHEN OLD.status != 'draft' BEGIN SELECT RAISE(ABORT, 'Finalized invoices cannot be deleted; create a credit note instead'); END",
    ),
    (
        "trg_invoices_issued_no_mutate",
        "CREATE TRIGGER trg_invoices_issued_no_mutate BEFORE UPDATE ON invoices WHEN OLD.status != 'draft' AND (OLD.invoice_number != NEW.invoice_number OR OLD.kind != NEW.kind OR OLD.buyer_name != NEW.buyer_name OR OLD.issue_date != NEW.issue_date OR OLD.due_date != NEW.due_date OR OLD.reference_number != NEW.reference_number OR OLD.subtotal_net != NEW.subtotal_net OR OLD.total_vat != NEW.total_vat OR OLD.total_gross != NEW.total_gross) BEGIN SELECT RAISE(ABORT, 'Finalized invoice core fields are immutable; create a credit note instead'); END",
    ),
    (
        "trg_invoice_lines_issued_no_insert",
        "CREATE TRIGGER trg_invoice_lines_issued_no_insert BEFORE INSERT ON invoice_lines WHEN EXISTS (SELECT 1 FROM invoices WHERE id = NEW.invoice_id AND status != 'draft') BEGIN SELECT RAISE(ABORT, 'Lines cannot be added to a finalized invoice'); END",
    ),
    (
        "trg_invoice_lines_issued_no_update",
        "CREATE TRIGGER trg_invoice_lines_issued_no_update BEFORE UPDATE ON invoice_lines WHEN EXISTS (SELECT 1 FROM invoices WHERE id = OLD.invoice_id AND status != 'draft') BEGIN SELECT RAISE(ABORT, 'Lines of a finalized invoice are immutable'); END",
    ),
    (
        "trg_invoice_lines_issued_no_delete",
        "CREATE TRIGGER trg_invoice_lines_issued_no_delete BEFORE DELETE ON invoice_lines WHEN EXISTS (SELECT 1 FROM invoices WHERE id = OLD.invoice_id AND status != 'draft') BEGIN SELECT RAISE(ABORT, 'Lines of a finalized invoice cannot be deleted'); END",
    ),
];

/// Part of schema version 11: forbids downgrading a finalized invoice's status back to `'draft'`
/// (which would bypass the v4 immutability triggers) or mutating additional immutable invoice
/// fields (`fiscal_year_id`, buyer identity/address, accounting links once set).
pub const INVOICE_V11_TRIGGER_DEF: (&str, &str) = (
    "trg_invoices_issued_no_downgrade",
    "CREATE TRIGGER IF NOT EXISTS trg_invoices_issued_no_downgrade BEFORE UPDATE ON invoices WHEN OLD.status != 'draft' AND (NEW.status = 'draft' OR (OLD.status = 'paid' AND NEW.status NOT IN ('paid', 'credited')) OR (OLD.status = 'credited' AND NEW.status != 'credited') OR OLD.id != NEW.id OR OLD.fiscal_year_id != NEW.fiscal_year_id OR OLD.language != NEW.language OR OLD.buyer_business_id IS NOT NEW.buyer_business_id OR OLD.buyer_address IS NOT NEW.buyer_address OR OLD.buyer_postal_code IS NOT NEW.buyer_postal_code OR OLD.buyer_city IS NOT NEW.buyer_city OR OLD.buyer_country IS NOT NEW.buyer_country OR OLD.buyer_email IS NOT NEW.buyer_email OR OLD.delivery_date IS NOT NEW.delivery_date OR OLD.late_interest_pct IS NOT NEW.late_interest_pct OR OLD.our_reference IS NOT NEW.our_reference OR OLD.your_reference IS NOT NEW.your_reference OR OLD.virtual_barcode IS NOT NEW.virtual_barcode OR OLD.notes IS NOT NEW.notes OR OLD.credits_invoice_id IS NOT NEW.credits_invoice_id OR OLD.receivable_account_code != NEW.receivable_account_code OR OLD.reference_format != NEW.reference_format OR OLD.payment_terms_days != NEW.payment_terms_days OR OLD.created_at != NEW.created_at OR (NEW.contact_id IS NOT NULL AND OLD.contact_id IS NOT NEW.contact_id) OR (NEW.staged_voucher_id IS NOT NULL AND OLD.staged_voucher_id IS NOT NEW.staged_voucher_id) OR (OLD.voucher_id IS NOT NULL AND NEW.voucher_id IS NOT OLD.voucher_id) OR (OLD.receipt_id IS NOT NULL AND NEW.receipt_id IS NOT OLD.receipt_id) OR (OLD.payment_voucher_id IS NOT NULL AND NEW.payment_voucher_id IS NOT OLD.payment_voucher_id) OR (OLD.issued_at IS NOT NULL AND NEW.issued_at IS NOT OLD.issued_at) OR (OLD.paid_at IS NOT NULL AND NEW.paid_at IS NOT OLD.paid_at)) BEGIN SELECT RAISE(ABORT, 'Finalized invoices cannot be downgraded or altered (Kirjanpitolaki)'); END",
);

/// Schema version 12: the payments of an invoice after its first one. The first is on the `invoices`
/// row, where it can't be changed. A new payment is possible when the voucher of the earlier one
/// has been fully reversed.
const MIGRATION_V12: &str = r#"
CREATE TABLE IF NOT EXISTS invoice_payments (
    id INTEGER PRIMARY KEY,
    invoice_id TEXT NOT NULL REFERENCES invoices(id),
    voucher_id TEXT REFERENCES vouchers(id),
    paid_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_invoice_payments_invoice
    ON invoice_payments (invoice_id);
"#;

/// Part of schema version 12: recorded payments are append-only.
pub const INVOICE_V12_TRIGGER_DEFS: &[(&str, &str)] = &[
    (
        "trg_invoice_payments_no_update",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_payments_no_update BEFORE UPDATE ON invoice_payments BEGIN SELECT RAISE(ABORT, 'Recorded invoice payments are immutable; reverse the payment voucher instead'); END",
    ),
    (
        "trg_invoice_payments_no_delete",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_payments_no_delete BEFORE DELETE ON invoice_payments BEGIN SELECT RAISE(ABORT, 'Recorded invoice payments cannot be deleted; reverse the payment voucher instead'); END",
    ),
];

/// Part of schema version 13: the buyer's VAT number of a finalized invoice can't be changed. The
/// reverse charge mark on its lines is protected by the triggers of version 4.
pub const INVOICE_V13_TRIGGER_DEF: (&str, &str) = (
    "trg_invoices_issued_vat_id_no_update",
    "CREATE TRIGGER IF NOT EXISTS trg_invoices_issued_vat_id_no_update BEFORE UPDATE ON invoices WHEN OLD.status != 'draft' AND OLD.buyer_vat_id IS NOT NEW.buyer_vat_id BEGIN SELECT RAISE(ABORT, 'Finalized invoice core fields are immutable; create a credit note instead'); END",
);

/// Part of schema version 17: rows that can't be changed can't get new content through an INSERT or
/// `UPDATE OR REPLACE` of another row either. A voucher takes only the lines it is saved with,
/// `vouchers.line_count`, which vouchers of earlier versions don't have, and no row can take the place
/// of another one.
///
/// Name and SQL, as in [`REQUIRED_TRIGGER_DEFS`]; kept apart because ledgers on earlier versions,
/// which the check opens as they are, do not have them. In a BEFORE
/// INSERT trigger `NEW.rowid` is -1 if it was not given, so the `row_number` triggers keep that number
/// free. After the largest number SQLite would not number the rows in order.
pub const V17_TRIGGER_DEFS: &[(&str, &str)] = &[
    (
        "trg_voucher_lines_saved_no_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_voucher_lines_saved_no_insert BEFORE INSERT ON voucher_lines WHEN typeof(NEW.line_no) != 'integer' OR NOT EXISTS (SELECT 1 FROM vouchers WHERE id = NEW.voucher_id AND line_count >= NEW.line_no) OR EXISTS (SELECT 1 FROM voucher_lines WHERE id = NEW.id OR (NEW.rowid != -1 AND rowid = NEW.rowid) OR (voucher_id = NEW.voucher_id AND line_no = NEW.line_no)) BEGIN SELECT RAISE(ABORT, 'Lines cannot be added to a committed voucher (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vouchers_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_vouchers_no_replace BEFORE INSERT ON vouchers WHEN EXISTS (SELECT 1 FROM vouchers WHERE id = NEW.id OR (NEW.rowid != -1 AND rowid = NEW.rowid) OR (fiscal_year_id = NEW.fiscal_year_id AND series_code = NEW.series_code AND voucher_number = NEW.voucher_number)) BEGIN SELECT RAISE(ABORT, 'Committed vouchers cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_fiscal_years_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_fiscal_years_no_replace BEFORE INSERT ON fiscal_years WHEN EXISTS (SELECT 1 FROM fiscal_years WHERE id = NEW.id OR (NEW.rowid != -1 AND rowid = NEW.rowid)) BEGIN SELECT RAISE(ABORT, 'Fiscal years cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vat_periods_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_periods_no_replace BEFORE INSERT ON vat_periods WHEN EXISTS (SELECT 1 FROM vat_periods WHERE id = NEW.id OR (NEW.rowid != -1 AND rowid = NEW.rowid)) BEGIN SELECT RAISE(ABORT, 'VAT periods cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_receipts_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_receipts_no_replace BEFORE INSERT ON receipts WHEN EXISTS (SELECT 1 FROM receipts WHERE id = NEW.id OR (NEW.rowid != -1 AND rowid = NEW.rowid) OR sha256_hex = NEW.sha256_hex) BEGIN SELECT RAISE(ABORT, 'Stored receipts cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_voucher_receipts_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_voucher_receipts_no_replace BEFORE INSERT ON voucher_receipts WHEN EXISTS (SELECT 1 FROM voucher_receipts WHERE (NEW.rowid != -1 AND rowid = NEW.rowid)) BEGIN SELECT RAISE(ABORT, 'Voucher receipt links cannot be replaced'); END",
    ),
    (
        "trg_accounts_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_accounts_no_replace BEFORE INSERT ON accounts WHEN EXISTS (SELECT 1 FROM accounts WHERE (code = NEW.code OR (NEW.rowid != -1 AND rowid = NEW.rowid)) AND EXISTS (SELECT 1 FROM voucher_lines WHERE account_code = accounts.code)) BEGIN SELECT RAISE(ABORT, 'Accounts referenced by committed vouchers cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vat_codes_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_codes_no_replace BEFORE INSERT ON vat_codes WHEN EXISTS (SELECT 1 FROM vat_codes WHERE (code = NEW.code OR (NEW.rowid != -1 AND rowid = NEW.rowid)) AND EXISTS (SELECT 1 FROM voucher_lines WHERE vat_code = vat_codes.code)) BEGIN SELECT RAISE(ABORT, 'VAT codes referenced by committed vouchers cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_invoices_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_invoices_no_replace BEFORE INSERT ON invoices WHEN EXISTS (SELECT 1 FROM invoices WHERE (id = NEW.id OR (NEW.rowid != -1 AND rowid = NEW.rowid) OR invoice_number = NEW.invoice_number) AND status != 'draft') BEGIN SELECT RAISE(ABORT, 'Finalized invoices cannot be replaced'); END",
    ),
    (
        "trg_invoice_lines_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_lines_no_replace BEFORE INSERT ON invoice_lines WHEN EXISTS (SELECT 1 FROM invoice_lines WHERE (id = NEW.id OR (NEW.rowid != -1 AND rowid = NEW.rowid) OR (invoice_id = NEW.invoice_id AND line_no = NEW.line_no)) AND EXISTS (SELECT 1 FROM invoices i WHERE i.id = invoice_lines.invoice_id AND i.status != 'draft')) BEGIN SELECT RAISE(ABORT, 'Finalized invoice lines cannot be replaced'); END",
    ),
    (
        "trg_invoice_payments_no_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_payments_no_replace BEFORE INSERT ON invoice_payments WHEN EXISTS (SELECT 1 FROM invoice_payments WHERE NEW.id != -1 AND id = NEW.id) BEGIN SELECT RAISE(ABORT, 'Recorded invoice payments cannot be replaced'); END",
    ),
    (
        "trg_fiscal_years_no_update_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_fiscal_years_no_update_replace BEFORE UPDATE ON fiscal_years WHEN EXISTS (SELECT 1 FROM fiscal_years WHERE rowid != OLD.rowid AND (id = NEW.id OR rowid = NEW.rowid)) BEGIN SELECT RAISE(ABORT, 'Fiscal years cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vat_periods_no_update_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_periods_no_update_replace BEFORE UPDATE ON vat_periods WHEN EXISTS (SELECT 1 FROM vat_periods WHERE rowid != OLD.rowid AND (id = NEW.id OR rowid = NEW.rowid)) BEGIN SELECT RAISE(ABORT, 'VAT periods cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_accounts_no_update_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_accounts_no_update_replace BEFORE UPDATE ON accounts WHEN EXISTS (SELECT 1 FROM accounts WHERE rowid != OLD.rowid AND (code = NEW.code OR rowid = NEW.rowid) AND EXISTS (SELECT 1 FROM voucher_lines WHERE account_code = accounts.code)) BEGIN SELECT RAISE(ABORT, 'Accounts referenced by committed vouchers cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_vat_codes_no_update_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_codes_no_update_replace BEFORE UPDATE ON vat_codes WHEN EXISTS (SELECT 1 FROM vat_codes WHERE rowid != OLD.rowid AND (code = NEW.code OR rowid = NEW.rowid) AND EXISTS (SELECT 1 FROM voucher_lines WHERE vat_code = vat_codes.code)) BEGIN SELECT RAISE(ABORT, 'VAT codes referenced by committed vouchers cannot be replaced (Kirjanpitolaki)'); END",
    ),
    (
        "trg_invoices_no_update_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_invoices_no_update_replace BEFORE UPDATE ON invoices WHEN EXISTS (SELECT 1 FROM invoices WHERE rowid != OLD.rowid AND (id = NEW.id OR rowid = NEW.rowid OR invoice_number = NEW.invoice_number) AND status != 'draft') BEGIN SELECT RAISE(ABORT, 'Finalized invoices cannot be replaced'); END",
    ),
    (
        "trg_invoice_lines_no_update_replace",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_lines_no_update_replace BEFORE UPDATE ON invoice_lines WHEN EXISTS (SELECT 1 FROM invoice_lines WHERE rowid != OLD.rowid AND (id = NEW.id OR rowid = NEW.rowid OR (invoice_id = NEW.invoice_id AND line_no = NEW.line_no)) AND EXISTS (SELECT 1 FROM invoices i WHERE i.id = invoice_lines.invoice_id AND i.status != 'draft')) BEGIN SELECT RAISE(ABORT, 'Finalized invoice lines cannot be replaced'); END",
    ),
    (
        "trg_vouchers_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_vouchers_row_number_insert AFTER INSERT ON vouchers WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_voucher_lines_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_voucher_lines_row_number_insert AFTER INSERT ON voucher_lines WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_receipts_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_receipts_row_number_insert AFTER INSERT ON receipts WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_voucher_receipts_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_voucher_receipts_row_number_insert AFTER INSERT ON voucher_receipts WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_fiscal_years_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_fiscal_years_row_number_insert AFTER INSERT ON fiscal_years WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_vat_periods_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_periods_row_number_insert AFTER INSERT ON vat_periods WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_accounts_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_accounts_row_number_insert AFTER INSERT ON accounts WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_vat_codes_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_codes_row_number_insert AFTER INSERT ON vat_codes WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_invoices_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_invoices_row_number_insert AFTER INSERT ON invoices WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_invoice_lines_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_lines_row_number_insert AFTER INSERT ON invoice_lines WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_invoice_payments_row_number_insert",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_payments_row_number_insert AFTER INSERT ON invoice_payments WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_fiscal_years_row_number_update",
        "CREATE TRIGGER IF NOT EXISTS trg_fiscal_years_row_number_update BEFORE UPDATE ON fiscal_years WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_vat_periods_row_number_update",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_periods_row_number_update BEFORE UPDATE ON vat_periods WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_accounts_row_number_update",
        "CREATE TRIGGER IF NOT EXISTS trg_accounts_row_number_update BEFORE UPDATE ON accounts WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_vat_codes_row_number_update",
        "CREATE TRIGGER IF NOT EXISTS trg_vat_codes_row_number_update BEFORE UPDATE ON vat_codes WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_invoices_row_number_update",
        "CREATE TRIGGER IF NOT EXISTS trg_invoices_row_number_update BEFORE UPDATE ON invoices WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
    (
        "trg_invoice_lines_row_number_update",
        "CREATE TRIGGER IF NOT EXISTS trg_invoice_lines_row_number_update BEFORE UPDATE ON invoice_lines WHEN NEW.rowid IN (-1, 9223372036854775807) BEGIN SELECT RAISE(ABORT, 'This row number is not allowed'); END",
    ),
];

/// Schema version 14: VAT codes for every field of the VAT return, such as EU services, EU goods,
/// imports and construction services. Codes that the ledger already has stay as they are. New
/// ledgers have no codes yet at this point and get all of them from `default_vat_codes()`.
///
/// Travel costs also get their current rate: they have not had 10 % since the end of 2024.
const MIGRATION_V14_VAT_CODES: &str = r#"
INSERT OR IGNORE INTO vat_codes (code, description, rate, direction, vat_account_code, is_active)
SELECT n.column1, n.column2, n.column3, 'reverse_charge', old.vat_account_code, 1
FROM vat_codes old JOIN (VALUES
    ('EU-PALV255', 'EU-palveluosto 25,5 % (käännetty verovelvollisuus)', '25.5'),
    ('EU-PALV135', 'EU-palveluosto 13,5 % (käännetty verovelvollisuus)', '13.5'),
    ('EU-PALV10', 'EU-palveluosto 10 % (käännetty verovelvollisuus)', '10.0'),
    ('EU-TAV255', 'EU-tavaraosto 25,5 % (yhteisöhankinta)', '25.5'),
    ('EU-TAV135', 'EU-tavaraosto 13,5 % (yhteisöhankinta)', '13.5'),
    ('EU-TAV10', 'EU-tavaraosto 10 % (yhteisöhankinta)', '10.0'),
    ('EU-TAVOSTO0', 'Veroton EU-tavaraosto 0 % (yhteisöhankinta)', '0.0'),
    ('ULKO-PALV255', 'Palveluosto EU:n ulkopuolelta 25,5 % (käännetty verovelvollisuus)', '25.5'),
    ('ULKO-PALV135', 'Palveluosto EU:n ulkopuolelta 13,5 % (käännetty verovelvollisuus)', '13.5'),
    ('ULKO-PALV10', 'Palveluosto EU:n ulkopuolelta 10 % (käännetty verovelvollisuus)', '10.0'),
    ('TUONTI255', 'Tavaran maahantuonti EU:n ulkopuolelta 25,5 % (peruste tullauspäätöksestä)', '25.5'),
    ('TUONTI135', 'Tavaran maahantuonti EU:n ulkopuolelta 13,5 % (peruste tullauspäätöksestä)', '13.5'),
    ('TUONTI10', 'Tavaran maahantuonti EU:n ulkopuolelta 10 % (peruste tullauspäätöksestä)', '10.0'),
    ('TUONTI0', 'Veroton tavaran maahantuonti EU:n ulkopuolelta 0 % (peruste tullauspäätöksestä)', '0.0'),
    ('RAK255', 'Rakentamispalvelun osto 25,5 % (käännetty verovelvollisuus)', '25.5'),
    ('ROMU255', 'Metalliromun osto 25,5 % (käännetty verovelvollisuus)', '25.5')
) n WHERE old.code = 'EU-OSTO255';

INSERT OR IGNORE INTO vat_codes (code, description, rate, direction, vat_account_code, is_active)
SELECT n.column1, n.column2, '0.0', 'exempt', NULL, 1
FROM vat_codes old JOIN (VALUES
    ('EU-PALV0', 'EU-palvelumyynti 0 % (käännetty verovelvollisuus)'),
    ('EU-TAV0', 'EU-tavaramyynti 0 % (yhteisömyynti)'),
    ('RAK0', 'Rakentamispalvelun myynti 0 % (käännetty verovelvollisuus)'),
    ('ROMU0', 'Metalliromun myynti 0 % (käännetty verovelvollisuus)')
) n WHERE old.code = 'ALV0';

UPDATE vat_codes SET description = 'EU-osto 25,5 % ilman erittelyä (käytä koodia EU-PALV255 tai EU-TAV255)'
WHERE code = 'EU-OSTO255'
  AND description = 'EU-palvelu-/tavaraosto 25,5 % (käännetty verovelvollisuus)';

UPDATE accounts SET default_vat_code = 'EU-PALV0'
WHERE code = '3300' AND name = 'EU-palvelumyynti (käännetty ALV)' AND account_type = 'revenue'
  AND default_vat_code = 'ALV0'
  AND EXISTS (SELECT 1 FROM vat_codes WHERE code = 'EU-PALV0' AND direction = 'exempt');

UPDATE accounts SET default_vat_code = 'OSTO135'
WHERE code = '7800' AND name = 'Matkakulut ja päivärahat' AND account_type = 'expense'
  AND default_vat_code = 'OSTO10'
  AND EXISTS (SELECT 1 FROM vat_codes WHERE code = 'OSTO135' AND direction = 'purchase');
"#;

/// Part of schema version 14: the accounts of the new VAT codes in the company chart, as number,
/// name, type, heading, report group and VAT code, which is empty if the account has none.
const V14_ACCOUNTS: [(u32, &str, &str, &str, &str, &str); 11] = [
    (
        3310,
        "EU-tavaramyynti",
        "revenue",
        "3000H",
        "revenue",
        "EU-TAV0",
    ),
    (
        3320,
        "Rakentamispalvelujen myynti (käännetty ALV)",
        "revenue",
        "3000H",
        "revenue",
        "RAK0",
    ),
    (
        3330,
        "Metalliromun myynti (käännetty ALV)",
        "revenue",
        "3000H",
        "revenue",
        "ROMU0",
    ),
    (
        4110,
        "EU-palveluostot (käännetty ALV)",
        "expense",
        "4000H",
        "materials_and_services",
        "EU-PALV255",
    ),
    (
        4120,
        "EU-tavaraostot (käännetty ALV)",
        "expense",
        "4000H",
        "materials_and_services",
        "EU-TAV255",
    ),
    (
        4130,
        "Palveluostot EU:n ulkopuolelta (käännetty ALV)",
        "expense",
        "4000H",
        "materials_and_services",
        "ULKO-PALV255",
    ),
    (
        4140,
        "Tavaraostot EU:n ulkopuolelta (tuonti)",
        "expense",
        "4000H",
        "materials_and_services",
        "",
    ),
    (
        4150,
        "Tuonnin ALV:n peruste (tullauspäätös)",
        "expense",
        "4000H",
        "materials_and_services",
        "TUONTI255",
    ),
    (
        4160,
        "Tuonnin ALV:n perusteen vastatili",
        "expense",
        "4000H",
        "materials_and_services",
        "",
    ),
    (
        4170,
        "Rakentamispalvelujen ostot (käännetty ALV)",
        "expense",
        "4000H",
        "materials_and_services",
        "RAK255",
    ),
    (
        4180,
        "Metalliromun ostot (käännetty ALV)",
        "expense",
        "4000H",
        "materials_and_services",
        "ROMU255",
    ),
];

/// Adds [`V14_ACCOUNTS`] to a ledger with the company chart. An account of the user's own with the
/// same name is kept and not added again, and one with the same number moves the new account to the
/// next free number.
fn add_v14_accounts(conn: &Connection) -> Result<(), StorageError> {
    let has_company_chart: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM organization WHERE template_kind = ?1)",
        [kirja_core::TemplateKind::Liikekirjuri.as_str()],
        |r| r.get(0),
    )?;
    if !has_company_chart {
        return Ok(());
    }
    let existing = conn
        .prepare("SELECT code, name FROM accounts")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (number, name, account_type, heading, report_group, vat_code) in V14_ACCOUNTS {
        if existing
            .iter()
            .any(|(_, n)| n.trim().to_lowercase() == name.to_lowercase())
        {
            continue;
        }
        let free = (number..number + 10)
            .map(|n| n.to_string())
            .find(|n| existing.iter().all(|(code, _)| code != n));
        let Some(code) = free else {
            continue;
        };
        conn.execute(
            "INSERT INTO accounts (code, name, account_type, parent_code, is_heading,
                                   default_vat_code, report_group, is_active)
             VALUES (?1, ?2, ?3,
                     (SELECT code FROM accounts WHERE code = ?4 AND is_heading = 1 AND account_type = ?3),
                     0, (SELECT code FROM vat_codes WHERE code = ?5
                         AND direction = CASE ?3 WHEN 'revenue' THEN 'exempt' ELSE 'reverse_charge' END),
                     ?6, 1)",
            [code.as_str(), name, account_type, heading, vat_code, report_group],
        )?;
    }
    Ok(())
}

/// Returns whether `(name, sql)` matches one of `kirja`'s canonical schema triggers.
pub fn is_canonical_trigger(name: &str, sql: &str) -> bool {
    let norm = normalize_trigger_sql(sql);
    REQUIRED_TRIGGER_DEFS
        .iter()
        .chain(INVOICE_V4_TRIGGER_DEFS.iter())
        .chain(std::iter::once(&CAPTURE_GUARD_TRIGGER_DEF))
        .chain(std::iter::once(&INVOICE_V11_TRIGGER_DEF))
        .chain(INVOICE_V12_TRIGGER_DEFS.iter())
        .chain(std::iter::once(&INVOICE_V13_TRIGGER_DEF))
        .chain(V17_TRIGGER_DEFS.iter())
        .any(|&(expected_name, expected_sql)| {
            expected_name == name && norm == normalize_trigger_sql(expected_sql)
        })
}

pub const LATEST_SCHEMA_VERSION: i64 = 17;

/// Hardening applied to every connection before any statement touches the file.
///
/// A `.kirja` file may come from someone else (an accountant, a backup, an e-mail attachment),
/// so its schema is untrusted input:
/// - `TRUSTED_SCHEMA = OFF` stops views, triggers, `CHECK` constraints and generated columns
///   stored in the file from invoking SQL functions or virtual tables that are not marked
///   innocuous.
/// - `DEFENSIVE = ON` disables `PRAGMA writable_schema` and writes to shadow tables, the usual
///   building blocks for corrupting a database from SQL.
/// - `cell_size_check` makes SQLite verify b-tree cell sizes on malformed pages instead of
///   trusting them.
pub(crate) fn harden_connection(conn: &Connection) -> Result<(), StorageError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.pragma_update(None, "cell_size_check", "ON")?;
    Ok(())
}

/// Switch to a write-ahead log. SQLite doesn't wait for other connections here, so if another
/// program is opening the same new ledger, this tries again for as long as it waits elsewhere.
fn use_write_ahead_log(conn: &Connection) -> Result<(), StorageError> {
    let give_up = Instant::now() + Duration::from_secs(5);
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Err(e)
                if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < give_up =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return Ok(result?),
        }
    }
}

pub fn configure_connection(conn: &Connection) -> Result<(), StorageError> {
    harden_connection(conn)?;
    use_write_ahead_log(conn)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    Ok(())
}

pub fn configure_read_only_connection(conn: &Connection) -> Result<(), StorageError> {
    harden_connection(conn)?;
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

    for &(col_name, col_def) in ORG_V4_COLUMNS {
        add_column_if_missing(conn, "organization", col_name, col_def)?;
    }
    conn.execute_batch(MIGRATION_V4_TABLES)?;

    let v4_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 4)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v4_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (4, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    add_column_if_missing(
        conn,
        "invoices",
        "payment_voucher_id",
        "TEXT REFERENCES vouchers(id)",
    )?;

    let v5_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 5)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v5_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (5, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    // Schema version 6: optional Finnish e-invoice routing fields (OVT / operator BIC)
    // on `organization` and `contacts` for offline Finvoice 3.0 XML export.
    add_column_if_missing(conn, "organization", "einvoice_address", "TEXT")?;
    add_column_if_missing(conn, "organization", "einvoice_operator", "TEXT")?;
    add_column_if_missing(conn, "contacts", "einvoice_address", "TEXT")?;
    add_column_if_missing(conn, "contacts", "einvoice_operator", "TEXT")?;

    let v6_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 6)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v6_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (6, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    // Schema version 7: optional seller `bank_name` override on `organization` and
    // per-invoice PDF/payment-slip display `language` (`fi`, `en`, `sv`).
    add_column_if_missing(conn, "organization", "bank_name", "TEXT")?;
    add_column_if_missing(
        conn,
        "invoices",
        "language",
        "TEXT NOT NULL DEFAULT 'fi' CHECK (language IN ('fi', 'en', 'sv'))",
    )?;

    let v7_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 7)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v7_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (7, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    // Schema version 8: 13.5 % reduced VAT rate (effective 1 Jan 2026) for existing ledgers.
    // Each code copies the VAT account of its 14 % predecessor. New ledgers have no VAT codes
    // yet at this point and receive the full set from `default_vat_codes()` instead.
    let v8_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 8)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v8_applied {
        conn.execute_batch(MIGRATION_V8)?;
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (8, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    // Schema version 9: optional ledger-wide single voucher series on `organization`.
    // `NULL` means multi-series (tositelajit); new ledgers are created with `'MU'`.
    add_column_if_missing(conn, "organization", "single_series_code", "TEXT")?;

    let v9_applied: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 9)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if !v9_applied {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (9, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }

    conn.execute_batch(MIGRATION_V10)?;
    conn.execute_batch(CAPTURE_GUARD_TRIGGER_DEF.1)?;
    // OR IGNORE: the desktop app and an MCP server can upgrade the same ledger at once.
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (10, ?1)",
        [chrono::Utc::now().to_rfc3339()],
    )?;

    // Schema version 11: close finalized-invoice status-downgrade and unguarded-field gaps.
    conn.execute_batch(INVOICE_V11_TRIGGER_DEF.1)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (11, ?1)",
        [chrono::Utc::now().to_rfc3339()],
    )?;

    conn.execute_batch(MIGRATION_V12)?;
    for (_, sql) in INVOICE_V12_TRIGGER_DEFS {
        conn.execute_batch(sql)?;
    }
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (12, ?1)",
        [chrono::Utc::now().to_rfc3339()],
    )?;

    // Schema version 13: VAT numbers of buyers, and which invoice lines have reverse charge.
    // Invoices finalized before this have neither, and stay so.
    // In a write transaction, so that two programs that upgrade at once don't add a column twice.
    let tx = crate::store::begin_immediate(conn)?;
    add_column_if_missing(&tx, "contacts", "vat_id", "TEXT")?;
    add_column_if_missing(&tx, "invoices", "buyer_vat_id", "TEXT")?;
    add_column_if_missing(
        &tx,
        "invoice_lines",
        "reverse_charge",
        "INTEGER NOT NULL DEFAULT 0 CHECK (reverse_charge IN (0, 1))",
    )?;
    tx.execute_batch(INVOICE_V13_TRIGGER_DEF.1)?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (13, ?1)",
        [chrono::Utc::now().to_rfc3339()],
    )?;
    tx.commit()?;

    // Schema version 14 changes rows that the user can edit later, so it runs only once.
    let tx = crate::store::begin_immediate(conn)?;
    let v14_applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 14)",
        [],
        |r| r.get(0),
    )?;
    if !v14_applied {
        tx.execute_batch(MIGRATION_V14_VAT_CODES)?;
        add_v14_accounts(&tx)?;
        // Invoices finalized before this have no value, and stay so.
        add_column_if_missing(
            &tx,
            "invoice_lines",
            "vat_reason",
            "TEXT CHECK (vat_reason IN ('eu_service', 'eu_goods', 'construction', 'scrap_metal'))",
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (14, ?1)",
            [chrono::Utc::now().to_rfc3339()],
        )?;
    }
    tx.commit()?;

    // Schema version 15: when the voucher draft of a finalized invoice was deleted and which voucher
    // was the latest one then, and when the invoice was marked paid without a voucher. Unknown for
    // what was done before this.
    let tx = crate::store::begin_immediate(conn)?;
    add_column_if_missing(&tx, "invoices", "voucher_draft_deleted_at", "TEXT")?;
    add_column_if_missing(&tx, "invoices", "voucher_draft_deleted_after", "TEXT")?;
    add_column_if_missing(&tx, "invoices", "marked_paid_at", "TEXT")?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (15, ?1)",
        [chrono::Utc::now().to_rfc3339()],
    )?;
    tx.commit()?;

    // Schema version 16: templates of the user's own reports. They only read the ledger, so they
    // have no immutability triggers.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS report_templates (
             id TEXT PRIMARY KEY,
             name TEXT NOT NULL UNIQUE,
             definition TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (16, ?1)",
        [chrono::Utc::now().to_rfc3339()],
    )?;

    // Schema version 17: how many lines a voucher was saved with. Unknown for earlier vouchers,
    // whose rows can't be changed.
    let tx = crate::store::begin_immediate(conn)?;
    add_column_if_missing(&tx, "vouchers", "line_count", "INTEGER")?;
    for (_, sql) in V17_TRIGGER_DEFS {
        tx.execute_batch(sql)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (17, ?1)",
        [chrono::Utc::now().to_rfc3339()],
    )?;
    tx.commit()?;

    Ok(())
}

/// Refuse a ledger that a newer version of kirja has updated.
pub fn refuse_newer_schema(conn: &Connection) -> Result<(), StorageError> {
    // Without a readable version the file is old or damaged, which other checks report.
    let version: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .unwrap_or(0);
    if version > LATEST_SCHEMA_VERSION {
        return Err(StorageError::NewerLedger);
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
