# `kirja` — Local-First Finnish Double-Entry Bookkeeping in Rust

**`kirja`** is an open-source, cross-platform, local-first double-entry bookkeeping desktop application and CLI written in **Rust**, inspired by classic Finnish **Tappio** and compliant with the **Finnish Accounting Act (*Kirjanpitolaki 1336/1997*)**.

## Core Principles

- **Exact Decimal Arithmetic Only:** Uses `rust_decimal::Decimal` everywhere (`f32`/`f64` are never used for money).
- **Double-Entry Zero-Sum Guarantee:** Every committed voucher satisfies $\sum \text{Debit} = \sum \text{Credit} > 0$, references active postable accounts, and falls within an open fiscal year & open VAT period.
- **Immutable Audit Trail (*Muuttumattomuusvaatimus*):** Enforced both in `kirja-core` and via SQLite `BEFORE UPDATE` / `BEFORE DELETE` triggers in `kirja-storage`. Corrections use explicit reversing vouchers (*korjaustosite*) referencing `corrects_voucher_id`, with gapless monotonic numbering per `(fiscal_year_id, series_code)`.
- **Single-File Portability:** Chart of accounts, vouchers, VAT locks, and SHA-256 verified PDF/JPEG/PNG receipts live inside a single `.kirja` SQLite file (WAL mode).
- **100% Local-First & Offline:** Bundled `libsqlite3` and embedded `typst` + `typst-pdf` + `typst-assets` fonts generate statutory Finnish PDFs completely offline.

## Workspace Layout

```text
├── Cargo.toml
├── AGENTS.md                 # Architecture rules, invariants, & verification commands
├── crates/
│   ├── kirja-core/           # Pure domain models, exact Decimal math, validation, reversals
│   ├── kirja-templates/      # Embedded Finnish charts (Liikekirjuri, Yhdistys, Asunto-Oy) & VAT codes
│   ├── kirja-storage/        # Single-file .kirja SQLite vault, immutability triggers, SHA-256 receipts
│   ├── kirja-import/         # Legacy Tappio .tlk (Windows-1252) & ISO 20022 CAMT.053 XML parsers
│   ├── kirja-reports/        # Päiväkirja, Pääkirja, Tuloslaskelma, Tase, ALV-laskelma + Typst PDF
│   └── kirja-cli/            # `kirja` CLI (`init`, `voucher`, `import-tlk`, `import-camt`, `check`, `report`)
└── src-tauri/                # Tauri v2 desktop application + keyboard-first UI
```

## Quickstart (CLI)

```bash
# 1. Initialize a new Finnish company ledger
cargo run -p kirja-cli -- init yritys.kirja \
  --org "Koodipaja Oy" \
  --business-id "1234567-8" \
  --domicile "Helsinki" \
  --template liikekirjuri \
  --fy-name "Tilikausi 2026" \
  --fy-start 2026-01-01 \
  --fy-end 2026-12-31

# 2. Commit a balanced voucher with 25.5% Finnish VAT
cargo run -p kirja-cli -- voucher add yritys.kirja \
  --date 2026-01-15 --series MY --desc "Konsultointilasku #1" \
  --line 1910:D:125.50 \
  --line 3000:C:100.00:ALV255:25.50 \
  --line 2939:C:25.50

# 3. Verify all Kirjanpitolaki invariants, triggers, and SHA-256 receipts
cargo run -p kirja-cli -- check yritys.kirja

# 4. Generate offline Typst PDF reports (paivakirja, paakirja, tuloslaskelma, tase, alv)
cargo run -p kirja-cli -- report yritys.kirja --type tuloslaskelma --format pdf --output tuloslaskelma.pdf
cargo run -p kirja-cli -- report yritys.kirja --type tase --format pdf --output tase.pdf
cargo run -p kirja-cli -- report yritys.kirja --type alv --format pdf --output alv.pdf
```

## Verification

```bash
cargo check --workspace --all-targets
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this repository, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
