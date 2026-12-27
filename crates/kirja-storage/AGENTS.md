# `kirja-storage`: rules for this crate

These add to the root [AGENTS.md](../../AGENTS.md). [ARCHITECTURE.md §4](../../ARCHITECTURE.md) describes the schema and triggers.

## Migrations

- Migrations live in `src/migrations.rs` and run in order in `apply_migrations`. Each one records its version in `schema_migrations`.
- Never edit an earlier migration: `.kirja` files made with it already exist. Add a new version instead, and raise `LATEST_SCHEMA_VERSION`.
- Make every step safe to run again on a file that already has it (`CREATE ... IF NOT EXISTS`, `add_column_if_missing`).
- Add a test that opens a file on the previous version and upgrades it.

## Immutability triggers

- A trigger that protects statutory data goes in both `REQUIRED_TRIGGERS` and `REQUIRED_TRIGGER_DEFS`. `verify_integrity` compares the stored SQL with the canonical text, so the two must match after `normalize_trigger_sql`. A trigger of a later schema version goes in its own list (such as `V17_TRIGGER_DEFS`) that is checked only from that version on, because `kirja check` opens older files as they are.
- Never drop, weaken or work around a trigger in code: no `DROP TRIGGER`, no copying rows to a new table. A correction is a new voucher with `corrects_voucher_id`.
- Add a test showing that `UPDATE`, `DELETE` and `INSERT OR REPLACE` on the protected rows fail with `ABORT`.

## Writes

- Voucher numbers are allocated inside `BEGIN IMMEDIATE`, in the same transaction as the insert. Keep the numbering gapless per `(fiscal_year_id, series_code)`.
- Store amounts as canonical 2-decimal `TEXT`. Never bind an `f64`.
- Get the series from `default_series(fallback)` unless the caller names one.

## Untrusted files

A `.kirja` file may come from someone else. Open it only through `LedgerStore::open` or `open_read_only`, which set `trusted_schema = OFF`, defensive mode and `cell_size_check`. Use SQL parameters, never string formatting. The `ledger_file` fuzz target covers corrupted files.

## Tests

```bash
cargo test -p kirja-storage
```
