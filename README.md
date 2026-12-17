# `kirja` — Local-First Finnish Double-Entry Bookkeeping in Rust

**`kirja`** is an open-source, cross-platform, local-first double-entry bookkeeping desktop application and CLI written in **Rust**, inspired by classic Finnish **Tappio** and compliant with the **Finnish Accounting Act (*Kirjanpitolaki 1336/1997*)**.

> For a deep dive into crate boundaries, SQLite immutability triggers, import pipelines, and report calculations, see [ARCHITECTURE.md](ARCHITECTURE.md) and [AGENTS.md](AGENTS.md).

## Core Principles

- **Exact Decimal Arithmetic Only:** Uses `rust_decimal::Decimal` everywhere (`f32`/`f64` are never used for money, VAT, or balances).
- **Double-Entry Zero-Sum Guarantee:** Every committed voucher (*tosite*) satisfies $\sum \text{Debit} = \sum \text{Credit} > 0$, references active postable accounts, and falls within an open fiscal year & open VAT period. The only exception is a 0-line memo or voided voucher (total 0.00 €), e.g. imported from Tappio.
- **Immutable Audit Trail (*Muuttumattomuusvaatimus*):** Enforced both in `kirja-core` and via 20 statutory SQLite `BEFORE UPDATE` / `BEFORE DELETE` / period-guard triggers (+ 5 finalized-invoice immutability triggers) in `kirja-storage`. Corrections use explicit reversing vouchers (*korjaustosite*) referencing `corrects_voucher_id`, with gapless monotonic numbering per `(fiscal_year_id, series_code)`.
- **Single-File Portability:** Organization metadata, chart of accounts, multiple fiscal years, vouchers, VAT period locks, and SHA-256 verified PDF/JPEG/PNG receipts live inside a single `.kirja` SQLite file (`WAL` mode, `foreign_keys = ON`, `synchronous = FULL`).
- **100% Local-First & Offline:** Bundled `libsqlite3` and embedded `typst` + `typst-pdf` + `typst-assets` fonts generate statutory Finnish PDFs completely offline with zero external services.

## Key Features

- **Finnish Chart-of-Accounts Templates & Interactive Account Ledger:** Embedded charts for commercial companies / sole proprietors (*Liikekirjuri* — Oy / Tmi), registered associations (*Yhdistys ry*), housing companies (*Asunto-osakeyhtiö*), and rental property bookkeeping (*Vuokraustoiminta*), plus standard Finnish VAT codes (`25.5%`, `13.5%`, `10%`, legacy `24%` and `14%`, `0%`, EU reverse charge), live per-account balances & posting counts, and instant drill-down into each account's chronological records and running balance (`F4`).
- **Multi-Period Accounting:** Create new fiscal years (*tilikausi*) in the same `.kirja` file with automatic closing balance and profit/loss carry-forward (*tilinavaus*), plus irreversible fiscal year and VAT period locks.
- **One Voucher Series by Default:** New ledgers number every voucher in one gapless `MU` series per fiscal year. Separate series (*tositelajit* `MU`, `MY`, `OS`, `PA`, `KA`, `KO`, `TP`) are optional: use `kirja init --multi-series`, `kirja org update --multi-series` / `--single-series MU`, or the billing dialog in the desktop app. Switching never renumbers existing vouchers.
- **Bank Statement & Legacy Importers:**
  - **Configurable CSV Bank Statements:** Works with any bank's CSV format (OP, Nordea, S-Pankki, Danske, Holvi, Wise, etc.) with UTF-8 / Windows-1252 detection, delimiter auto-detection (`;`, `,`, `\t`), dynamic column header selection, optional VAT splitting, and a Tappio-inspired interactive review/edit table before committing.
  - **ISO 20022 `CAMT.053` XML:** Parses Finnish bank statements (`IBAN`, `CRDT`/`DBIT`, *viitenumero* / RF creditor references) with keyword-to-account mapping rules.
  - **Legacy Tappio `.tlk`:** Imports Windows-1252 S-expression `.tlk` ledgers (including authentic Tappio 0.22 `account-map` trees) with exact cent-to-`Decimal` conversion and an editable review table before committing.
- **SHA-256 Receipt Vault:** Embeds source PDF/JPEG/PNG receipts directly into the `.kirja` file with content-addressed SHA-256 tamper verification.
- **Statutory Finnish Reports (Text, JSON & Offline Typst PDF; CSV for *Päiväkirja*):**
  - *Päiväkirja* (General Journal)
  - *Pääkirja* (General Ledger)
  - *Tuloslaskelma* (Income Statement)
  - *Tase* (Balance Sheet, with verified *Vastaavaa == Vastattavaa* check)
  - *ALV-laskelma* (OmaVero VAT Summary)
  - *Tilintarkastuspaketti*: all five reports, JSON/CSV data, the integrity report and receipts in one `.zip` (`kirja export-audit`)
- **Finnish Invoicing, Virtual Barcode, EPC SEPA QR, Finvoice 3.0 XML & Open Receivables (`F9` *Laskutus*):** Create and finalize Finnish sales invoices (*lasku*) and credit notes (*hyvityslasku*) with domestic *viitenumero* (7-3-1 Mod-10) or ISO 11649 `RF` references, 54-digit virtual barcodes (v4/v5), offline Typst PDFs in Finnish, English or Swedish with vector Code 128 Set C barcodes and **EPC069-12 SEPA QR** codes, offline **Finvoice 3.0 XML** e-invoice export, editable customer contacts (including OVT/operator routing), *Myyntireskontra* aging summaries, one-click payment settlement (*Kirjaa maksu*), and automatic reference matching in CSV & CAMT.053 bank statement imports.
- **Keyboard-First Desktop UI (Tauri v2):** Rapid Tappio-style bookkeeping with function keys (`F2`–`F9`), `Ctrl+Enter` voucher commit, `Alt+N` add posting line, and `Alt+B` auto-balance difference.
- **Staging Drafts (*Tositeluonnokset*) & Local MCP Server:** Mutable staging drafts live cleanly outside the immutable statutory ledger so AI assistants (Claude Desktop, Cursor, T3 Code) can query exact `Decimal` reports and propose categorized vouchers + receipts via local `stdio` MCP (`kirja mcp` or `kirja-desktop mcp`), while the human bookkeeper reviews and commits them in the desktop app (`F8` *Luonnokset & MCP*) or via `kirja draft commit`.

## Workspace Layout

```text
├── Cargo.toml
├── ARCHITECTURE.md           # System architecture, schema, pipelines, & design decisions
├── AGENTS.md                 # Architecture rules, invariants, & verification commands
├── crates/
│   ├── kirja-core/           # Pure domain models, exact Decimal math, validation, reversals
│   ├── kirja-templates/      # Embedded Finnish charts (Liikekirjuri, Yhdistys, AsuntoOy, Vuokraustoiminta) & VAT codes
│   ├── kirja-storage/        # Single-file .kirja SQLite vault, immutability triggers, SHA-256 receipts
│   ├── kirja-import/         # Tappio .tlk (Windows-1252), ISO 20022 CAMT.053 XML, & configurable CSV parsers
│   ├── kirja-reports/        # Päiväkirja, Pääkirja, Tuloslaskelma, Tase, ALV-laskelma + Typst PDF
│   ├── kirja-mcp/            # Local stdio Model Context Protocol (MCP) server for AI assistants
│   └── kirja-cli/            # `kirja` CLI (run `kirja --help` for all subcommands)
├── src-tauri/                # Tauri v2 desktop application + keyboard-first UI (also supports `kirja-desktop mcp`)
├── plugin/                   # Claude plugin: MCP configuration + book-receipts and vat-review skills
├── website/                  # Static website (kirja.vinde.fi)
├── docs/                     # Code signing policy, release signing guide, & screenshots
└── scripts/release.sh        # Version bump & changelog promotion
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
  --date 2026-01-15 --desc "Konsultointilasku #1" \
  --line 1910:D:125.50 \
  --line 3000:C:100.00:ALV255:25.50 \
  --line 2939:C:25.50

# 3. Inspect and import any bank's CSV statement (select headers by name or index)
cargo run -p kirja-cli -- import-csv yritys.kirja --input tiliote.csv --inspect
cargo run -p kirja-cli -- import-csv yritys.kirja \
  --input tiliote.csv \
  --date-col "Kirjauspäivä" \
  --amount-col "Määrä EUROA" \
  --counterparty-col "Saaja/Maksaja" \
  --desc-col "Viesti" \
  --credit-account 3000 \
  --debit-account 4000 \
  --vat-rate 25.5 \
  --commit

# 4. Import ISO 20022 CAMT.053 XML or legacy Tappio .tlk
cargo run -p kirja-cli -- import-camt yritys.kirja --input tiliote.xml --rule "elisa=8560" --commit
cargo run -p kirja-cli -- import-tlk tuotu.kirja --input tilikausi2025.tlk --create

# 5. Lock a VAT period (irreversible)
cargo run -p kirja-cli -- lock-vat yritys.kirja --start 2026-01-01 --end 2026-01-31

# 6. Verify all Kirjanpitolaki invariants, SQLite triggers, and SHA-256 receipts
cargo run -p kirja-cli -- check yritys.kirja

# 7. Generate offline Typst PDF reports (paivakirja, paakirja, tuloslaskelma, tase, alv)
cargo run -p kirja-cli -- report yritys.kirja --type tuloslaskelma --format pdf --output tuloslaskelma.pdf
cargo run -p kirja-cli -- report yritys.kirja --type tase --format pdf --output tase.pdf
cargo run -p kirja-cli -- report yritys.kirja --type alv --format pdf --output alv.pdf
cargo run -p kirja-cli -- report yritys.kirja --type paivakirja --format csv --output paivakirja.csv
cargo run -p kirja-cli -- export-audit yritys.kirja --output tilintarkastus-2026.zip

# 8. Manage staging drafts (tositeluonnokset) & run the local stdio MCP server
cargo run -p kirja-cli -- draft list yritys.kirja
cargo run -p kirja-cli -- draft commit yritys.kirja --all
cargo run -p kirja-cli -- mcp yritys.kirja --print-config

# 9. Finnish invoicing with reference number, virtual barcode, EPC SEPA QR, offline PDF, Finvoice 3.0 XML & Myyntireskontra
cargo run -p kirja-cli -- org update yritys.kirja --iban "FI21 1234 5600 0007 85" --bic NDEAFIHH --street "Esimerkkikatu 10" --postal-code 00100 --city Helsinki --einvoice-address 003712345678 --einvoice-operator 003721291126
cargo run -p kirja-cli -- invoice create yritys.kirja --buyer "Asiakas Oy" --line "Konsultointi|10|h|95.00|ALV255|3000"
cargo run -p kirja-cli -- invoice finalize yritys.kirja --id inv-... --booking commit --output lasku-1001.pdf
cargo run -p kirja-cli -- invoice finvoice yritys.kirja --id inv-... --output lasku-1001.xml
cargo run -p kirja-cli -- invoice receivables yritys.kirja
cargo run -p kirja-cli -- ref 123456 --iban "FI21 1234 5600 0007 85" --amount 1255.50 --due 2026-06-30 --epc-name "Koodipaja Oy" --bic NDEAFIHH

# 10. Open the next fiscal year and carry balances forward, then lock the old one once it is final (irreversible)
#     Invoices and audit packages then default to the new year; pass --fy <ID> to use the old one
cargo run -p kirja-cli -- new-period yritys.kirja --name "Tilikausi 2027" --start 2027-01-01 --end 2027-12-31
cargo run -p kirja-cli -- lock-period yritys.kirja --fy fy-...
```

## Local MCP Server (AI Assistants)

Both the CLI (`kirja mcp <file>`) and the desktop binary (`kirja-desktop mcp <file>`) include a 100% local `stdio` Model Context Protocol (MCP) server with zero cloud dependencies:

- **Default mode (recommended):** Read-only on the immutable statutory ledger; AI assistants can query exact `Decimal` reports (`Tuloslaskelma`, `Tase`, `ALV-laskelma`), compute exact VAT splits, create/edit **mutable staging drafts** (*tositeluonnokset*), invoice drafts and customer contacts, and upload PDF/JPEG/PNG receipts (*kuitit*) directly over MCP via base64 (`attach_staged_receipt`, `delete_staged_receipt`, or inline `receipts` on `create_staged_voucher` / `update_staged_voucher`) for human approval in the desktop app (`F8` *Luonnokset & MCP*) or via `kirja draft commit`.
- **`--allow-dir <DIR>` (repeatable, opt-in):** Grants confined local filesystem access inside explicit directories so MCP tools can also read receipt files by local path (`file_path` / `receipt_paths`), inspect/preview CSV & CAMT.053 bank statements, and export offline Typst PDF reports, invoice PDFs and Finvoice 3.0 XML. Existing files are never overwritten.
- **`--read-only`:** Strictly read-only (disables staging and invoice drafts, contacts, receipt uploads, and file exports).
- **`--allow-direct-commit`:** Opt-in flag enabling direct voucher commits (`commit_voucher`, `commit_staged_voucher`), reversals (`reverse_voucher`), direct immutable receipt attachments (`attach_receipt`), invoice finalization and payments (`finalize_invoice`, `record_invoice_payment`), and switching the voucher series mode (`set_voucher_series_mode`). Irreversible period locks (`lock-period`, `lock-vat`) are never exposed via MCP.

Print a ready-to-paste `mcpServers` JSON snippet for Claude Desktop, Cursor, or T3 Code via `kirja mcp yritys.kirja --print-config` (optionally with `--allow-dir ~/Documents/Kuitit`), or copy it directly from the **`F8` Luonnokset & MCP** tab in the desktop app.

**Claude plugin:** [`plugin/`](plugin/README.md) packages this server for Claude Code together with skills for booking receipts as drafts and reviewing VAT periods. The skills also work in Claude Desktop chat alongside the configuration above.

## Desktop Application

Run the Tauri v2 desktop application locally:

```bash
cargo run -p kirja-desktop
```

The installers associate `.kirja` files with the app, so a ledger opens with a double-click or *Open with*. The portable builds do not register the file type, but accept a path: `kirja-desktop yritys.kirja`.

### Screenshots

#### Voucher Entry (*Tositesyöttö* — `F2`)
Keyboard-first double-entry voucher entry with live zero-sum balance verification, Finnish VAT codes, and direct PDF/JPEG/PNG receipt attachment:

![Voucher Entry (Tositesyöttö)](docs/screenshots/01-voucher-entry.png)

#### Journal (*Päiväkirja* — `F3`)
Immutable committed vouchers with attached SHA-256 receipt preview & export, single-voucher Typst PDF export, correcting voucher (*korjaustosite*) creation, CSV/JSON export, and full audit package (`.zip`) export:

![Journal (Päiväkirja)](docs/screenshots/02-journal.png)

#### Chart of Accounts & Account Records (*Tilikartta* — `F4`)
Live per-account posting counts and exact `Decimal` fiscal-year balances, *"Vain käytetyt tilit"* (used accounts only) filter, and interactive drill-down into any account's chronological postings, running balance, date-range opening balance, and direct voucher links to *Päiväkirja*:

![Chart of Accounts and Account Records (Tilikartta)](docs/screenshots/06-accounts-ledger.png)

#### Statutory Reports & Offline Typst PDF (*Raportit & PDF* — `F5`)
Instant text preview and 100% offline Typst PDF, JSON, TXT, and audit package (`.zip`) export for *Päiväkirja*, *Pääkirja*, *Tuloslaskelma*, *Tase*, and *ALV-laskelma*:

![Statutory Reports (Tuloslaskelma)](docs/screenshots/03-reports.png)

#### Configurable CSV Bank Statement Import (*Tuonti* — `F6`)
Dynamic CSV column header selection, default accounts & VAT setup, and an interactive Tappio-inspired staging table to edit or drop rows before committing:

![CSV Bank Statement Import](docs/screenshots/04-csv-import.png)

#### Staging Drafts & Local MCP Server (*Luonnokset & MCP* — `F8`)
Review AI-proposed or saved voucher drafts with rationale notes, live Kirjanpitolaki validation, staged PDF/JPEG/PNG receipts, one-click approval into the immutable ledger, and a built-in `mcpServers` JSON config generator:

![Staging Drafts and MCP Server (Luonnokset & MCP)](docs/screenshots/05-drafts-mcp.png)

#### Finnish Invoicing, Virtual Barcode & Open Receivables (*Laskutus* — `F9`)
Create Finnish sales invoices and credit notes with domestic *viitenumero* or ISO 11649 `RF` references, live 54-digit virtual barcode & vector Code 128 Set C preview, offline Typst PDF export, *Myyntireskontra* aging KPIs, and automatic CSV/CAMT.053 bank payment reconciliation:

![Finnish Invoicing and Open Receivables (Laskutus)](docs/screenshots/08-invoicing.png)

#### Dark Mode (*Tumma tila*)
Full System / Light / Dark theme support synchronized with native window chrome across all views, modals, tables, and the calendar popover:

![Dark Mode (Tilikartta)](docs/screenshots/07-dark-mode.png)

### Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `F2` | Voucher entry (*Tositesyöttö*) |
| `F3` | Journal (*Päiväkirja*) |
| `F4` | Chart of accounts (*Tilikartta*) |
| `F5` | Statutory reports & offline Typst PDF (*Raportit & PDF*) |
| `F6` | Importers — CSV, CAMT.053, & Tappio `.tlk` (*Tuonti*) |
| `F7` | Integrity audit & period locking (*Tarkistus & Lukitus*) |
| `F8` | Staging drafts & MCP assistant config (*Luonnokset & MCP*) |
| `F9` | Finnish invoicing, barcode PDF & open receivables (*Laskutus*) |
| `Ctrl+Enter` / `⌘Enter` | Commit voucher |
| `Alt+N` | Add posting line |
| `Alt+B` | Auto-balance remaining debit/credit difference |
| `Ctrl+O` / `⌘O` | Open a `.kirja` file |

## Releases & Code Signing

Pre-built native installers and portable CLI/desktop archives are published on [GitHub Releases](https://github.com/codemasteroy/kirja/releases) for every `v*` tag alongside `SHA256SUMS.txt`:

- **macOS (Apple Silicon):** `kirja-macos-arm64.dmg` (`kirja.app`) + `kirja-macos-arm64.tar.gz` (signed with Apple Developer ID & notarized when CI secrets are configured).
- **Windows (x86_64):** `kirja-windows-x86_64-setup.exe` (NSIS), `kirja-windows-x86_64.msi` (MSI) + `kirja-windows-x86_64.zip` (Authenticode-signed via Certum SimplySign when CI secrets are configured).
- **Linux (x86_64):** `kirja-linux-x86_64.deb` + `kirja-linux-x86_64.tar.gz` (with detached GPG signatures, `.asc`, when CI secrets are configured).

> See [docs/CODE_SIGNING_POLICY.md](docs/CODE_SIGNING_POLICY.md) and [docs/RELEASE_SIGNING.md](docs/RELEASE_SIGNING.md) for the code-signing policy and CI setup instructions.

If you run an unsigned pre-release build:
- **macOS:** `xattr -dr com.apple.quarantine /Applications/kirja.app` (or *System Settings → Privacy & Security → Open Anyway*).
- **Windows:** Choose *More info → Run anyway* in SmartScreen (or `Unblock-File .\kirja-windows-x86_64-setup.exe`).

### Cutting a Release

Each PR carries its own version bump. Describe the change under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md), then promote it and bump the version on the PR branch:

```bash
# Preview without modifying files
./scripts/release.sh patch --dry-run

# Promote [Unreleased] and bump Cargo.toml + tauri.conf.json + Cargo.lock (no commit or tag)
./scripts/release.sh patch --prepare-only
```

After the PR is merged, tag `main` to build the installers and publish the GitHub Release:

```bash
git checkout main && git pull --ff-only
git tag -a vX.Y.Z -m "Release vX.Y.Z"
git push origin vX.Y.Z
```

**Actions → Cut Release PR** still opens a separate release PR if changes were merged without a bump.

## Verification

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p kirja-cli -- --help
```

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this repository, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
