# `kirja` — Architecture Rules, Invariants & Verification Commands

This repository implements **`kirja`**, an open-source, local-first Finnish double-entry bookkeeping system in Rust compliant with the **Finnish Accounting Act (*Kirjanpitolaki 1336/1997*)**.

---

## 1. Non-Negotiable Accounting Invariants

1. **Exact Decimal Arithmetic Only**
   - All monetary values, VAT bases, VAT rates, and ledger balances MUST use `rust_decimal::Decimal`.
   - `f32` and `f64` are strictly forbidden anywhere in domain, storage, import, or reporting calculations.
   - Monetary values persisted to SQLite MUST be stored as canonical decimal `TEXT` (never `REAL`), with EUR amounts normalized to 2 decimal places using `MidpointAwayFromZero`.

2. **Double-Entry Zero-Sum Guarantee**
   - Every committed voucher (*tosite*) MUST contain either **0 lines** (a zero-sum memo/voided/placeholder voucher with $\sum \text{Debit} = \sum \text{Credit} = 0$, e.g. imported from legacy Tappio `.tlk` files) OR **at least 2 lines** with strictly positive line amounts (`> 0`) satisfying:
     $$\sum \text{Debit} = \sum \text{Credit} > 0$$
   - Single-line (`1` line) committed vouchers are strictly forbidden.
   - Every line MUST reference an active, non-heading account in `accounts`.
   - Every voucher `entry_date` MUST fall within `[start_date, end_date]` of an `Open` `fiscal_years` row, and MUST NOT fall within any `Locked` `vat_periods` row.

3. **Immutable Audit Trail (*Muuttumattomuusvaatimus*)**
   - Committed vouchers, voucher lines, receipts, locked fiscal years, and locked VAT periods CANNOT be modified or deleted.
   - Immutability is enforced in **both** `kirja-core` (type-level / domain API) and `kirja-storage` (SQLite `BEFORE UPDATE` and `BEFORE DELETE` triggers with `RAISE(ABORT, ...)`).
   - Corrections MUST be recorded as a new reversing/adjusting voucher (*korjaustosite*) referencing `corrects_voucher_id`.
   - Voucher numbers MUST be gapless and strictly monotonic (`1, 2, ..., N`) per `(fiscal_year_id, series_code)`, allocated atomically inside a `BEGIN IMMEDIATE` SQLite transaction.

4. **Single-File Portability & Zero SaaS**
   - All organization data, vouchers, VAT locks, and binary receipt attachments (PDF/JPEG/PNG + SHA-256 checksums) live inside a single `.kirja` SQLite database (`WAL` mode, `foreign_keys = ON`, `synchronous = FULL`).
   - Bundled `libsqlite3` and embedded `typst` + `typst-pdf` + `typst-assets` fonts MUST work 100% offline.

---

## 2. Crate Dependency Boundaries

| Crate | Purpose | Allowed Internal Dependencies |
|---|---|---|
| `kirja-core` | Pure domain models, validation, VAT math, reversal builders | *(none — pure Rust, zero I/O)* |
| `kirja-templates` | Embedded Finnish charts of accounts (`Liikekirjuri`, `Yhdistys`, `AsuntoOy`), VAT codes, series | `kirja-core` |
| `kirja-storage` | SQLite `.kirja` vault, migrations, immutability triggers, SHA-256 receipt vault, `verify_integrity` | `kirja-core`, `kirja-templates` |
| `kirja-import` | Legacy Tappio `.tlk` parser (`WINDOWS_1252`) & ISO 20022 `CAMT.053` XML parser | `kirja-core` |
| `kirja-reports` | Report calculators (*Päiväkirja*, *Pääkirja*, *Tuloslaskelma*, *Tase*, *ALV-laskelma*) & embedded Typst PDF engine | `kirja-core`, `kirja-storage` |
| `kirja-mcp` | Local `stdio` Model Context Protocol (MCP) server for read-only audit/reporting & mutable staging drafts | `kirja-core`, `kirja-templates`, `kirja-storage`, `kirja-import`, `kirja-reports` |
| `kirja-cli` | Command-line interface (`kirja`) including `draft` and `mcp` subcommands | `kirja-core`, `kirja-templates`, `kirja-storage`, `kirja-import`, `kirja-reports`, `kirja-mcp` |
| `src-tauri` | Tauri v2 desktop application, keyboard-first UI (`F8` drafts & MCP), & headless `kirja-desktop mcp` | `kirja-core`, `kirja-templates`, `kirja-storage`, `kirja-import`, `kirja-reports`, `kirja-mcp` |

Never introduce circular dependencies or pull SQLite/Typst/UI crates into `kirja-core`.

---

## 3. Verification Commands

Run these commands from the repository root before committing or opening a PR:

```bash
# 1. Build entire workspace (all crates + Tauri backend)
cargo check --workspace --all-targets

# 2. Run all unit & integration tests (domain, SQLite immutability triggers, TLK/CAMT parsers, Typst PDFs, CLI)
cargo test --workspace

# 3. Lint with Clippy (zero warnings policy)
cargo clippy --workspace --all-targets -- -D warnings

# 4. Run CLI integrity & report smoke test
cargo run -p kirja-cli -- --help
```

### Key Regression Tests That Must Always Pass
- `kirja-core`: exact `Decimal` VAT rounding, zero-sum rejection of unbalanced vouchers, closed period rejection, reversal voucher construction.
- `kirja-storage`: SQLite `BEFORE UPDATE`/`BEFORE DELETE` trigger rejection on committed vouchers, voucher lines, receipts, locked fiscal years, locked VAT periods; gapless voucher numbering; SHA-256 receipt tamper detection.
- `kirja-import`: Windows-1252 encoded Finnish Tappio `.tlk` import (preserving `ä/ö/å/€`, exact cent-to-Decimal conversion) and ISO 20022 `CAMT.053` Finnish bank statement parsing (IBAN, `CRDT`/`DBIT`, *viitenumero* / RF reference).
- `kirja-reports`: offline Typst PDF compilation producing valid `%PDF-` bytes for all 5 statutory reports, plus exact balance sheet equality (*Vastaavaa == Vastattavaa*).
