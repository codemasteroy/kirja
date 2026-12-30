# `kirja` Architecture

This document describes the technical architecture, crate boundaries, accounting invariants, storage format, import pipelines, reporting engine, and desktop/CLI interfaces of **`kirja`** — an open-source, local-first Finnish double-entry bookkeeping system built around the requirements of the **Finnish Accounting Act (*Kirjanpitolaki 1336/1997*)**.

For installation, features and the user guide, see the [README](README.md) and [kirjanpito.work](https://kirjanpito.work/).

---

## 1. Design Goals & Non-Negotiable Invariants

1. **Exact Decimal Arithmetic (`rust_decimal::Decimal`):**
   - Monetary values, VAT bases, VAT rates, and account balances exclusively use `rust_decimal::Decimal`.
   - Floating-point types (`f32`, `f64`) are forbidden in domain, storage, import, and reporting calculations.
   - EUR amounts are normalized to 2 decimal places using Finnish commercial rounding (`MidpointAwayFromZero`) and persisted to SQLite as canonical `TEXT` (never `REAL`).

2. **Double-Entry Zero-Sum Guarantee:**
   - Every committed voucher (*tosite*) has either 0 lines (a memo, voided or placeholder voucher totalling 0.00 €, e.g. from a Tappio `.tlk` file) or at least 2 posting lines with strictly positive amounts (`> 0`) on active non-heading accounts, satisfying:
     $$\sum \text{Debit} = \sum \text{Credit} > 0$$
   - Voucher dates must fall within `[start_date, end_date]` of an `Open` fiscal year and outside every `Locked` VAT period.

3. **Defense-in-Depth Immutability (*Muuttumattomuusvaatimus*):**
   - Committed vouchers, voucher lines, stored receipts, receipt links, locked fiscal years, locked VAT periods, and finalized invoices cannot be updated or deleted.
   - Enforced at **both** the domain API boundary (`kirja-core` / `kirja-storage` expose append-only commit & reversal operations) and the database layer (20 mandatory statutory SQLite triggers verified by `verify_integrity()`, plus the triggers for new rows, finalized invoices and drafts listed in §4).
   - Corrections must be booked as a separate reversing/adjusting voucher (*korjaustosite*) referencing `corrects_voucher_id` (or credit note for finalized invoices).

4. **Single-File Portability & 100% Offline Execution:**
   - Every piece of accounting data — including embedded PDF/JPEG/PNG receipts — lives inside a single portable `.kirja` SQLite database.
   - Bundled `libsqlite3` (`rusqlite` with `bundled`) and embedded `typst` + `typst-pdf` + `typst-assets` fonts require zero network access or external executables.

---

## 2. Workspace Structure & Crate Dependency Graph

The workspace is structured as a strict directed acyclic graph (DAG) with a pure, zero-I/O domain core at the base.

```mermaid
flowchart TD
    core["kirja-core (Pure Domain, VAT & Invoicing Math, Zero I/O)"]
    capture["kirja-capture (.kuitti Receipt Packages)"]
    templates["kirja-templates (Charts, VAT Codes, Series)"]
    storage["kirja-storage (SQLite .kirja Vault & 26 Triggers)"]
    import["kirja-import (.tlk, CAMT.053, CSV Parsers)"]
    reports["kirja-reports (Statutory Calculators, Audit ZIP & Typst PDF)"]
    mcp["kirja-mcp (Local stdio MCP Server)"]
    cli["kirja-cli (Command-Line Interface)"]
    desktop["src-tauri / kirja-desktop (Tauri v2 Desktop App)"]
    mobile["mobile / kirja-mobile (Tauri v2 Phone App)"]

    capture --> core
    templates --> core
    storage --> core
    storage --> capture
    storage --> templates
    import --> core
    reports --> core
    reports --> capture
    reports --> storage
    mcp --> core
    mcp --> templates
    mcp --> storage
    mcp --> import
    mcp --> reports
    cli --> core
    cli --> capture
    cli --> templates
    cli --> storage
    cli --> import
    cli --> reports
    cli --> mcp
    desktop --> core
    desktop --> capture
    desktop --> templates
    desktop --> storage
    desktop --> import
    desktop --> reports
    desktop --> mcp
    mobile --> core
    mobile --> capture
```

| Crate | Path | Responsibility | Internal Dependencies |
|---|---|---|---|
| `kirja-core` | `crates/kirja-core` | Pure domain models, exact `Decimal` EUR/VAT arithmetic, `VoucherDraft` validation, reversal builders, Finnish reference numbers (`viitenumero` / ISO `RF`), 54-digit virtual barcodes, Code 128C & ISO/IEC 18004 QR encoders, EPC SEPA QR payload, receivables aging | *(none)* |
| `kirja-capture` | `crates/kirja-capture` | Receipt package (`.kuitti`) format for receipts and work trips recorded on a phone: encoding, decoding, limits ([specification](docs/CAPTURE_FORMAT.md)) | `kirja-core` |
| `kirja-templates` | `crates/kirja-templates` | Embedded Finnish charts of accounts (`Liikekirjuri`, `Yhdistys`, `AsuntoOy`, `Vuokraustoiminta`), VAT codes, default voucher series | `kirja-core` |
| `kirja-storage` | `crates/kirja-storage` | `.kirja` SQLite lifecycle, schema migrations (v1–v17), immutability triggers for vouchers, receipts, locked periods and finalized invoices, SHA-256 receipt vault, staging drafts, invoicing/contacts (with OVT e-invoice routing), single- or multi-series voucher numbering, fiscal year carry-forward, `verify_integrity` | `kirja-core`, `kirja-capture`, `kirja-templates` |
| `kirja-import` | `crates/kirja-import` | Legacy Windows-1252 Tappio `.tlk` parser, ISO 20022 `CAMT.053` XML parser, configurable CSV bank statement inspector/parser/stager, automatic invoice reference reconciliation | `kirja-core` |
| `kirja-reports` | `crates/kirja-reports` | Report calculators (*Päiväkirja*, *Pääkirja*, *Tuloslaskelma*, *Tase*, *ALV-laskelma*), Excel-compatible CSV/JSON/text renderers, audit ZIP exporter, offline Finvoice 3.0 XML generator, offline embedded Typst PDF engine (reports, vouchers, travel claims, & invoices with Code 128C + EPC SEPA QR), travel claim drafts, also from the trips of receipt packages | `kirja-core`, `kirja-capture`, `kirja-storage` |
| `kirja-mcp` | `crates/kirja-mcp` | Local `stdio` Model Context Protocol (MCP) server for read-only audit/reporting, mutable staging drafts (`F8`), invoice drafts, and opt-in direct commits | `kirja-core`, `kirja-templates`, `kirja-storage`, `kirja-import`, `kirja-reports` |
| `kirja-cli` | `crates/kirja-cli` | Full-featured CLI (`kirja`) for scripting, automation, imports, invoicing, drafts, MCP, integrity checks, and report generation | all library crates |
| `kirja-desktop` | `src-tauri` | Tauri v2 desktop backend IPC commands, headless `kirja-desktop mcp`, & keyboard-first vanilla HTML/CSS/JS frontend | all library crates |
| `kirja-mobile` | `mobile` | Tauri v2 phone app for Android and iOS: photographs receipts and records the facts of work trips, stores them as `.kuitti` packages on the phone and opens the system share sheet through the in-repo plugin `mobile/share`. Never uses the network | `kirja-core`, `kirja-capture` |

---

## 3. Domain Model & Validation (`kirja-core`)

### Monetary & VAT Arithmetic (`money.rs`)
- `round_eur(amount)` — rounds to 2 decimal places using `RoundingStrategy::MidpointAwayFromZero`.
- `normalize_eur(amount)` — rejects values beyond ±999 999 999 999,99 € (`DomainError::AmountOutOfRange`) or with more than 2 significant decimal places (`DomainError::ExcessivePrecision`) and normalizes scale to 2 (`10` -> `10.00`).
- `parse_eur(raw)` — parses both dot and Finnish comma decimals, stripping spaces and `€`/`EUR` suffixes. Accepts plain decimals only (no exponents or `_` separators).
- `compute_vat_from_net(net, rate_percent)` — computes rounded VAT from a net base.
- `split_gross_to_net_and_vat(gross, rate_percent)` — computes `vat = round_eur(gross * rate / (100 + rate))` and `net = gross - vat`, guaranteeing `net + vat == gross` with zero rounding drift.

### Type-State Validation (`validation.rs`)
Unvalidated `VoucherDraft` values must pass `VoucherDraft::validate(&ValidationContext)` to produce a `ValidatedVoucher`:
- Non-empty description and ASCII alphanumeric `series_code` (1–8 chars, normalized uppercase).
- Target `FiscalYear` is `Open` and `start_date <= entry_date <= end_date`.
- `entry_date` does not fall within any `Locked` `PeriodLock` in `vat_periods`.
- 0 lines or at least 2 lines (a single line is rejected); every line amount normalizes to `> 0`.
- Every line `account_code` exists in `accounts`, `is_active == true`, and `is_heading == false`.
- Every optional `vat_code` exists in `vat_codes` and is active.
- `total_debit == total_credit && total_debit > 0` (when the voucher has lines).

### Reversals (*Korjaustosite*)
`Voucher::build_reversal_draft` creates a new `VoucherDraft` with every line's `Side` flipped (`Debit <-> Credit`), `vat_amount` negated, and `corrects_voucher_id = Some(original.id)`.

A voucher can be fully reversed only once, and not on a date before its own. `kirja-storage` checks this inside the write transaction for every committed voucher, by comparing the net amount of each account, so split or merged lines make no difference. To cancel a mistaken reversal, reverse that reversal. Other corrections may refer to the same voucher any number of times.

`LedgerStore::reverse_voucher` books the reversal in the open fiscal year that contains the chosen date, with the next number of that year. So a voucher in a locked fiscal year is reversed in a later one. `suggest_reversal_date` gives the original's date, or the first later date that is not locked.

---

## 4. Single-File Storage Engine (`kirja-storage`)

### SQLite Configuration & Identification
Every `.kirja` file is configured on open/create with:
- `PRAGMA application_id = 0x4B49524A` (ASCII `"KIRJ"`)
- `PRAGMA journal_mode = WAL`
- `PRAGMA foreign_keys = ON`
- `PRAGMA synchronous = FULL`

A `.kirja` file may come from someone else, so its schema is treated as untrusted. Every connection also sets `trusted_schema = OFF`, `SQLITE_DBCONFIG_DEFENSIVE` and `cell_size_check = ON`. Read-only connections add `query_only = ON` and leave the journal mode unchanged.

### Schema Overview (`migrations.rs`)
- `schema_migrations` — tracks applied schema versions (currently `v17`).
- `organization` — singleton row (`id = 1`) storing name, optional Finnish Business ID (*Y-tunnus*), domicile (*Kotipaikka*), `template_kind`, currency (`EUR`), seller billing profile (address, IBAN, BIC, VAT ID, default payment terms, late interest, invoice footer, bank name), `single_series_code` (v9, `NULL` = several series), and optional Finvoice 3.0 e-invoice routing (`einvoice_address`, `einvoice_operator`).
- `vat_codes` — rate (`TEXT`), `direction` (`sales`, `purchase`, `reverse_charge`, `exempt`), and default VAT ledger account.
- `accounts` — hierarchical chart of accounts (`parent_code`), `account_type`, `is_heading`, `default_vat_code`, `report_group`, `is_active`.
- `fiscal_years` — financial periods with `status` (`open` | `locked`) and `locked_at`.
- `vat_periods` — VAT reporting period locks with stored `net_vat_payable`.
- `voucher_series` — voucher types (`MU`, `MY`, `OS`, `PA`, `KA`, `KO`, `TP`, etc.). See *Voucher Series Mode* below.
- `vouchers` & `voucher_lines` — immutable journal headers and posting lines (`UNIQUE (fiscal_year_id, series_code, voucher_number)`). `vouchers.line_count` (v17) is the number of lines the voucher was saved with. It is `NULL` for vouchers of earlier versions, and those take no more lines.
- `receipts` & `voucher_receipts` — content-addressed binary attachments (`application/pdf`, `image/jpeg`, `image/png`) deduplicated by `UNIQUE(sha256_hex)`.
- `staged_vouchers`, `staged_voucher_lines` & `staged_voucher_receipts` (v2) — mutable staging drafts (*tositeluonnokset*) living cleanly outside the immutable ledger until explicitly approved and committed. `updated_at` is the version of a draft, so everything that changes the draft or its receipts must make it later (`next_draft_version`); the desktop app approves and deletes only the version it showed. The `source` value `tappio-tlk` is reserved for Tappio imports: it marks an earlier import, so it cannot be set or removed by editing a draft, and such a draft cannot be moved to another fiscal year. `tilinavaus` is reserved in the same way for the drafts of `draft_opening_difference`. A committed draft stays in the table with its `committed_voucher_id`, so the source also tells which vouchers are opening corrections, whatever their description says.
- `capture_imports` (v10) — which receipt package each phone draft came from, so a package is imported only once and its draft is not committed without posting lines.
- `contacts`, `invoices` & `invoice_lines` (v4–v7) — editable saved customer contacts (including optional `einvoice_address` / `einvoice_operator`), Finnish sales invoices and credit notes with a display `language` (`fi`, `en`, `sv`), reference numbers, 54-digit virtual barcodes, optional linked `voucher_id`/`staged_voucher_id`/`receipt_id`, and `payment_voucher_id` reconciliation link. The status and open amount of a finalized invoice are derived from its payments and finalized credit notes when it is read (`Invoice::derive_status`): the stored `credited` status is final and older versions also set it after a partial credit, and the stored `paid` status and first payment stay when the payment voucher is fully reversed.
- `contacts.vat_id`, `invoices.buyer_vat_id` & `invoice_lines.reverse_charge` (v13), `invoice_lines.vat_reason` (v14) — the buyer's VAT number, checked for format only (`normalize_vat_id`), which lines the buyer is liable for the VAT on, and why a 0 % line has no VAT (`VatReason`: EU services, EU goods, construction services or scrap metal). In a draft both follow the VAT code (`EU-PALV0`, `EU-TAV0`, `RAK0`, `ROMU0`), or the account for other codes (`VatReason::of_zero_rated_sale`, `is_eu_service_sales_account`); they are stored when the invoice is finalized. A finalized line with `reverse_charge` but no `vat_reason` is an EU service from version 0.17. Countries are saved as ISO codes, but rows of earlier versions have names (`find_country`).
- `invoices.voucher_draft_deleted_at` (v15) — when the voucher draft of a finalized invoice or credit note was deleted, so that it can be told apart from one finalized without a voucher. `invoices.marked_paid_at` (v15) — when the invoice was marked paid without a voucher. `verify_integrity` lists documents whose draft was deleted, until a payment books them or the invoice is marked paid after the deletion. Both are unknown for what was done before v15.
- `invoice_payments` (v12) — append-only payments of an invoice after its first one, which stays on the `invoices` row. A new payment can be recorded once the voucher of the earlier one is cancelled by a full reversal (`cancelled_vouchers`). A reversal that would bring back an earlier payment of an invoice that has been paid again is refused (`check_restored_payments`).
- `report_templates` (v16) — templates of the user's own reports. `definition` is the JSON of a template file, so it is checked with the same limits and rules (`parse_report_template`) each time it is read. Templates are not bookkeeping records, so no triggers protect them.

### Atomic Voucher Commits & Gapless Numbering
`LedgerStore::commit_voucher`:
1. Loads `ValidationContext` (fiscal year, accounts, VAT codes, VAT locks) and validates the `VoucherDraft`, the series and any `corrects_voucher_id`.
2. Takes the write lock via `BEGIN IMMEDIATE` and checks the series mode, series and `corrects_voucher_id` again. The period-guard triggers re-check the fiscal year and VAT locks on insert.
3. Allocates the next strictly monotonic voucher number:
   `SELECT COALESCE(MAX(voucher_number), 0) + 1 FROM vouchers WHERE fiscal_year_id = ?1 AND series_code = ?2`.
4. Inserts the `vouchers` header with its `line_count` and ordered `voucher_lines` rows (`line_no = 1..=N`) with canonical 2-decimal `TEXT` amounts.
5. Commits the transaction (or rolls back atomically on any domain or trigger failure).

`import_tappio_year` runs a whole Tappio import (the check for an earlier import, fiscal year, accounts, vouchers and drafts) in one `BEGIN IMMEDIATE` transaction. Every new ledger is built under a temporary name and gets its final name only when it is complete, without replacing an existing file (on drives that offer no safe move, such as exFAT on macOS, another program that writes the same name at the same moment can still lose its file). For a first import, that is after the import has succeeded (`create_provisional`). If the process is killed before that, the hidden temporary file `.<uuid>.kirja-tmp` stays in the same folder. It can hold bookkeeping data, and kirja does not delete it, because another process could be using it. `commit_vouchers_batch` validates every draft first and then commits them all in one transaction. CSV and CAMT.053 imports also validate the whole file first, but then commit each voucher in its own transaction.

### Voucher Series Mode (schema v9)
- **Single series (default for new ledgers):** `organization.single_series_code` is `MU`. Every voucher, including invoices, payments, year openings, reversals and imports, is numbered in that one series. A voucher or draft naming another series is rejected, never moved.
- **Multi-series:** `single_series_code` is `NULL`. The built-in defaults are `MY` (invoices), `PA` (payments and bank imports), `TP` (year opening), `KO` (reversals) and `MU` (everything else). Ledgers created before v9 stay in this mode until switched.
- Switching affects only later vouchers; existing vouchers are never renumbered.

### Immutability & Period-Guard Triggers
All 20 mandatory statutory triggers in `REQUIRED_TRIGGERS` are created at migration time and verified (including canonical SQL body comparison to detect tampered triggers) by `verify_integrity()`:
- `trg_vouchers_no_update`, `trg_vouchers_no_delete`
- `trg_voucher_lines_no_update`, `trg_voucher_lines_no_delete`
- `trg_voucher_lines_open_fiscal_year`, `trg_voucher_lines_open_vat_period`
- `trg_vouchers_open_fiscal_year`, `trg_vouchers_open_vat_period`
- `trg_fiscal_years_locked_no_update`, `trg_fiscal_years_no_delete`
- `trg_vat_periods_locked_no_update`, `trg_vat_periods_no_delete`
- `trg_receipts_no_update`, `trg_receipts_no_delete`
- `trg_voucher_receipts_no_update`, `trg_voucher_receipts_no_delete`, `trg_voucher_receipts_open_fiscal_year`
- `trg_accounts_referenced_no_reclassify`, `trg_accounts_referenced_no_delete`
- `trg_vat_codes_referenced_no_mutate`

Schema v4 adds 5 finalized-invoice immutability triggers:
- `trg_invoices_issued_no_delete`, `trg_invoices_issued_no_mutate`
- `trg_invoice_lines_issued_no_insert`, `trg_invoice_lines_issued_no_update`, `trg_invoice_lines_issued_no_delete`

Schema v13 adds `trg_invoices_issued_vat_id_no_update`, which protects the buyer's VAT number of a finalized invoice.

Schema v17 adds triggers for new rows. A voucher takes only the lines it is saved with, and a new or changed row can't take the place of an existing one that is final:
- `trg_voucher_lines_saved_no_insert`, `trg_vouchers_no_replace`
- `trg_fiscal_years_no_replace`, `trg_vat_periods_no_replace`
- `trg_receipts_no_replace`, `trg_voucher_receipts_no_replace`
- `trg_accounts_no_replace`, `trg_vat_codes_no_replace` (only the ones that vouchers use)
- `trg_invoices_no_replace`, `trg_invoice_lines_no_replace` (only finalized invoices), `trg_invoice_payments_no_replace`
- `trg_…_no_update_replace` for the tables whose rows can be updated: the same for `UPDATE OR REPLACE`
- `trg_…_row_number_insert` and `trg_…_row_number_update` in the same tables: the rowids -1 and 9223372036854775807 are not used

`verify_integrity` checks them in ledgers on v17 or later. In every ledger it also checks that the lines of each voucher were saved together (`voucher_lines_added`): lines are stored in the order they were saved, so a line that comes after the lines of a later voucher was added afterwards. It also checks that the protected tables have no rows with a rowid that kirja never makes, below 1 or the largest one (`unknown_row`).

Schema v10 adds `trg_staged_vouchers_capture_needs_lines`, which stops older kirja versions from committing a phone receipt draft as a voucher without posting lines. `verify_integrity` checks it in ledgers on v10 or later.

### Multi-Period Carry-Forward (`open_new_fiscal_year`)
A new fiscal year can be at most 18 months long (KPL 1:4 §). `FiscalYear::check_length` is called by `create`, `create_fiscal_year` and `open_new_fiscal_year`. A Tappio import may bring in a longer year, with a warning, because the books already exist, and ledgers that have one from versions before 0.16.1 work as before.

When opening a new fiscal year with `carry_forward_from_fy_id`:
1. Computes closing balances for every balance-sheet account (`Asset`, `Liability`, `Equity`) from the source fiscal year.
2. Computes prior-year net profit/loss (`Revenue - Expense`) and rolls it into the retained earnings account (given explicitly, or the first active equity account found among `2280`, `2250`, `2010`, with a name-based fallback for custom charts). The name must say retained earnings even for a known code, and share capital, funds and the current year's result are never picked: if no account fits, it returns `NoRetainedEarningsAccount` and the user must choose one. A chosen account must be of type `Equity`.
3. Commits a balanced opening balance voucher (*Tilinavaus*; `MU-0001` in a single-series ledger, `TP-0001` in multi-series mode) on the new fiscal year's `start_date`.

`opening_differences` compares the source year's current closing balances, calculated in the same way, with what the new year has opened with. The source year is the one named in the description of the opening voucher, so only openings booked by kirja are compared. These count as opening entries when they contain only balance-sheet accounts and have not been fully reversed: the opening voucher, corrections of it (`corrects_voucher_id`) on the first day or booked from a draft with the source `tilinavaus`, and other first-day vouchers that booked exactly the difference there was at the time. A year whose opening voucher has been reversed, and two locked years, are left out. `draft_opening_difference` makes a draft for the difference, dated on the first open day of the new year. When that draft is committed, the difference is calculated again in the same transaction, and the draft is refused unless its net amount per account is exactly the difference and it has no VAT codes. If several earlier years have the name and had the balances of the opening voucher, the source is unknown: no difference is calculated and no draft is made. Payroll matching leaves such corrections out like the opening voucher, and their lines have no VAT codes.

### Integrity Verification (`verify_integrity`)
Runs a full audit covering:
1. SQLite `PRAGMA integrity_check` and `PRAGMA foreign_key_check`.
2. Presence and canonical SQL definition verification of all 20 `REQUIRED_TRIGGERS` in `sqlite_master`.
3. Exact `Decimal` zero-sum, line count, line numbering, amount, account and fiscal-year date checks on every committed voucher.
4. Gapless monotonic voucher numbering (`1..=N`) per `(fiscal_year_id, series_code)`.
5. No two fiscal years share a day. `create_fiscal_year` and `open_new_fiscal_year` refuse overlapping dates, but versions before 0.11.1 accepted them.
6. Re-hashing every receipt `BLOB` with SHA-256 and verifying against `sha256_hex` and `byte_size`.

---

## 5. Templates (`kirja-templates`)

Provides offline embedded Finnish charts of accounts aligned with *Kirjanpitoasetus 1339/1997* `ReportGroup` hierarchies:
- **`Liikekirjuri`**: Limited companies (*Oy*) and sole proprietors (*Tmi*).
- **`Yhdistys`**: Registered associations (*ry*).
- **`AsuntoOy`**: Housing companies (*Asunto-osakeyhtiö*).
- **`Vuokraustoiminta`**: Rental property bookkeeping.

Also provides `default_vat_codes()` (including Finland's 25.5% general rate effective 1 Sep 2024 alongside the 13.5% reduced rate effective 1 Jan 2026, 10%, legacy 24% and 14%, 0%, and separate codes for EU services, EU goods and services from outside the EU) and `default_voucher_series()`. v14 adds the EU and non-EU codes to existing ledgers, and their accounts to those with the company chart.

---

## 6. Import Pipelines (`kirja-import`)

All importers live in `kirja-import`, depend only on `kirja-core` among the workspace crates, and emit `VoucherDraft` values that pass through the exact same validation and storage commit path as manual vouchers.

```mermaid
flowchart LR
    tlk["Tappio .tlk (Windows-1252)"] --> tlk_p["parse_tlk_bytes"] --> drafts["Vec<VoucherDraft>"]
    camt["ISO 20022 CAMT.053 XML"] --> camt_p["parse_camt053"] --> drafts
    csv["Bank CSV (UTF-8 / Win-1252)"] --> inspect["inspect_csv_bytes (headers & delimiter)"]
    inspect --> parse["parse_csv_statement_bytes (CsvColumnMapping)"]
    parse --> stage["CsvStagingEvent (editable review rows)"]
    stage --> split["to_voucher_draft (exact Decimal VAT split)"] --> drafts
    drafts --> validate["Up-front ValidationContext check"] --> commit["LedgerStore::commit_voucher"]
```

### Legacy Tappio `.tlk` (`tlk.rs`)
- Decodes Windows-1252 bytes via `encoding_rs::WINDOWS_1252` (valid UTF-8 files are also accepted).
- Parses S-expression syntax supporting both classic flat account lists and authentic Tappio 0.22 nested `(account-map ...)` trees and `(event ...)` records.
- Converts integer Euro cents to exact `Decimal` via `kirja_core::from_cents`.
- `build_review_plan` lists every event with its projected voucher number for review and editing. Documents are sorted by date by default so numbering stays sequential.
- Events that cannot be committed (single-line, unbalanced, out of range, unknown account) can be staged as `F8` drafts. The desktop review does this by default; the CLI skips them unless `--stage-invalid` is given.

### ISO 20022 `CAMT.053` XML (`camt053.rs`)
- Streaming XML parser (`quick-xml`) supporting `camt.053.001.02` through `.08`.
- Extracts IBAN, opening/closing balances (`OPBD`/`PRCD`/`CLBD`), booked `<Ntry>` entries (`CRDT`/`DBIT`), counterparty name/IBAN, structured Finnish reference numbers (*viitenumero* / `RF` creditor ref), and unstructured remittance info (`<Ustrd>`).
- Applies optional case-insensitive `CamtMappingRule` keyword rules to classify contra accounts.
- Skips and reports entries in other currencies or with more than 2 decimals. Rejects truncated files and files that bundle several accounts (IBANs).

### Configurable CSV Bank Statements (`csv_stmt.rs`)
Inspired by Tappio's `import-statement` review workflow while supporting arbitrary bank CSV layouts:
1. **Inspection (`inspect_csv_bytes`):** Strips optional UTF-8 BOM, falls back to Windows-1252 if non-UTF-8, auto-detects delimiter (`;`, `,`, `\t`) respecting RFC 4180 quotes, extracts headers and sample rows, and produces a `suggested_mapping` across Finnish and international bank header conventions.
2. **Parsing (`parse_csv_statement_bytes`):** Uses user-selected `CsvColumnMapping` supporting either a single signed amount column or separate Debit/Credit columns (plus optional Direction column), flexible Finnish/ISO date formats (`DD.MM.YYYY`, `D.M.YYYY`, `YYYY-MM-DD`, `YYYY/MM/DD`, `YYYYMMDD`, ISO timestamps), and exact `Decimal` parsing (comma/dot decimals, thousands separators, `€`/`EUR`, Unicode minus `−`, accounting parentheses). Amounts with more than 2 decimals are rejected, and files are limited to 1 024 columns and 500 000 rows. Unparseable or zero-amount rows (such as bank footer lines) are transparently recorded in `skipped_rows`.
3. **Staging & VAT-Split Commit (`CsvStagingEvent`):** Stages each entry with editable date, gross amount, VAT %, source account (*Lähdetili* / Credit), target account (*Kohdetili* / Debit), VAT account (*ALV-tili*), description, and reference. When `vat_rate > 0`, `to_voucher_draft` splits gross into exact `(net, vat)` using `split_gross_to_net_and_vat`, tags the net line with the matching active `VatCode` (`ALV*` / `OSTO*`), and adds the VAT account line. Both CLI and desktop pre-validate the entire batch against `ValidationContext` before committing any voucher so partial batches are never written.

---

## 7. Reporting & Offline Typst PDF Engine (`kirja-reports`)

### Calculators (`calc.rs`)
All 5 statutory reports compute directly from committed vouchers in `LedgerStore`:
- **`build_paivakirja`**: Chronological general journal with total debit/credit verification.
- **`build_paakirja`**: Per-account general ledger with running balances respecting each `AccountType::normal_side()`. Accounts start from their balance before the period within the fiscal year (`opening_balance`).
- **`build_tuloslaskelma`**: Statutory income statement grouped by `ReportGroup` sections (operating profit, financial items, taxes, net profit).
- **`build_tase`**: Statutory balance sheet (*Vastaavaa* vs. *Vastattavaa* including current-period profit) with explicit `is_balanced` check (`total_assets == total_equity_and_liabilities`).
- **`build_alv_laskelma`**: Aggregates signed VAT bases and VAT amounts by `VatCode` (`Sales`, `Purchase`, `ReverseCharge`, `Exempt`) and computes `net_vat_payable` for Finnish OmaVero filing. The sign comes from the posting side, not the stored `vat_amount`, so credit notes always reduce VAT. `vat_return` has the amounts by OmaVero field (`VatReturnGroup::of`), and `notes` say what `EU-OSTO255` and `ALV0` don't tell apart. The base of an import is the amount of the line with a `TUONTI` code, so when the customs decision gives another base than the booked cost, it is booked on accounts 4150 and 4160, which cancel each other out. The deduction of reverse charge tax comes from the postings (`VatChecker::reverse_charge_deductions`): what the voucher debits to the VAT receivable account, or all of the tax if the voucher doesn't post the tax either. Corrections change it on their own date, so later vouchers never change the report of an earlier period.
- **`build_own_report`** (`own.rs`): The user's own report from a template (`kirja_core::ReportTemplate`), for a period and an optional comparison period. A row adds up accounts, VAT codes or rows above it. Because a row can only use rows above it, sums can't go in circles. Amounts and signs match the statutory reports. `notes` say which accounts or VAT codes are missing, on several rows or on no row.

### Output Formats (`text.rs`, `typst_engine.rs`, `export.rs`, `finvoice.rs`)
- **Plain text** (`render_*_text`) — aligned monospace tables for terminal and desktop preview.
- **JSON** (`generate_report_json`) — exact decimal strings for programmatic consumption.
- **CSV** (`generate_vouchers_csv`, `render_own_report_csv`) — *Päiväkirja* and the user's own reports, Excel-compatible.
- **Audit package** (`generate_audit_package_zip`) — `.zip` with the five PDFs, JSON and CSV data, the integrity report, and all receipts with `SHA256SUMS.txt`.
- **Finvoice 3.0 XML** (`generate_finvoice_xml`) — invoices and credit notes. Refused with `FinvoiceMissing` when details that the file needs are missing; e-invoice addresses are never guessed. `tests/finvoice_schema.rs` checks files against the rules of the official schema.
- **Offline PDF** (`render_*_pdf`) — generates Typst markup and compiles it in-process using embedded `typst` + `typst-pdf` with bundled `typst-assets` fonts (implementing a minimal in-memory `typst::World`).

---

## 8. CLI, MCP & Desktop Interfaces

### CLI (`crates/kirja-cli`)
Built with `clap` derive subcommands: `init`, `voucher {add, reverse, list, pdf}`, `draft {add, list, show, commit, delete}`, `mcp`, `accounts`, `account {list, add, update}`, `receipt {attach, list, export}`, `org {show, update}`, `contact {list, add, update, delete}`, `invoice {list, show, create, finalize, pdf, finvoice, mark-paid, pay, receivables, credit, delete}`, `ref`, `import-csv`, `import-camt`, `import-tlk`, `new-period`, `lock-period`, `lock-vat`, `check`, `report`, `report-template {list, import, export, delete}`, and `export-audit`.

### Local MCP Server (`crates/kirja-mcp`)
100% local `stdio` JSON-RPC server (`kirja mcp` / `kirja-desktop mcp`) with three permission modes: default staging-drafts mode (immutable statutory ledger is read-only; AI assistants can query exact `Decimal` reports and create staging voucher/invoice drafts, contacts and report templates), `--read-only` (opens SQLite with `query_only = ON`), and opt-in `--allow-direct-commit` (commits, reversals, receipt attachments, invoice finalization and payments, series mode). Local files are reachable only inside directories given with `--allow-dir`, and exports never overwrite an existing file. Irreversible period locks are never exposed over MCP.

### Desktop App (`src-tauri`)
- **Backend (`src-tauri/src/lib.rs`):** Thin Tauri v2 command layer holding `AppState { active_path, active_fy_id }` behind `Mutex` guards. Opens `LedgerStore` per command and delegates all validation, decimal parsing, VAT math, invoicing, and persistence to the Rust crates.
- **File association:** `bundle.fileAssociations` in `tauri.conf.json` registers `.kirja` in the installers (Linux also needs `src-tauri/linux/fi.kirja.desktop.xml` for the MIME type). macOS delivers opened files as `RunEvent::Opened`, Windows and Linux as a process argument. Both queue the path in `AppState.pending_open_path` and approve it for reading, and the UI collects it with `take_pending_open_path`.
- **Frontend (`src-tauri/ui/`):** Zero-bundler vanilla HTML, CSS, and JavaScript (`index.html`, `styles.css`, `app.js`) designed for fast keyboard-driven bookkeeping (`F2`–`F10`, `Ctrl+Enter`, `Alt+N`, `Alt+B`, `Alt+V`, `Ctrl+O`, account search by number or name in its own list, light/dark/system themes). The ruled-ledger design matches the website (kirjanpito.work); fonts are bundled in `ui/fonts/` (SIL OFL 1.1). Raw decimal strings are forwarded to Rust for authoritative `Decimal` parsing and validation.

---

## 9. CI, Verification & Release Builds

- **Continuous Integration (`.github/workflows/ci.yml`):** Runs on every push to `main` and every pull request on `ubuntu-24.04`:
  1. Version parity between `Cargo.toml` and `src-tauri/tauri.conf.json`
  2. `cargo fmt --all -- --check`
  3. `cargo check --workspace --all-targets --locked`
  4. `cargo clippy --workspace --all-targets --locked -- -D warnings`
  5. `cargo test --workspace --locked`
  6. `cargo run -p kirja-cli -- --help`
- **Cross-Platform Binary & Installer Builds (`.github/workflows/build.yml`):** Triggered manually (`workflow_dispatch`) or on `v*` git tags to build platform installers (macOS `.dmg`, Windows NSIS `-setup.exe` & `.msi`, Linux `.deb`) and portable CLI+desktop archives (`.tar.gz` / `.zip`) plus `SHA256SUMS.txt` for Linux (`x86_64`), Windows (`x86_64`), and macOS (`arm64`). See [docs/RELEASE_SIGNING.md](docs/RELEASE_SIGNING.md) for signing.
- **Release PR (`.github/workflows/release.yml`):** Fallback for changes merged without a version bump; normally each PR runs `scripts/release.sh --prepare-only` itself. Triggered manually. Runs `scripts/release.sh --prepare-only` and opens a PR that promotes `[Unreleased]` and bumps the version. The tag is pushed by hand after merging.
