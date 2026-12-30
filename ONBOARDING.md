# Getting started on kirja

kirja is local-first double-entry bookkeeping for Finnish companies and associations. It is written in Rust. Everything is stored in one SQLite file (`.kirja`), and the books must meet the Finnish Accounting Act (*Kirjanpitolaki 1336/1997*). Those legal rules are why the code is strict about money, immutability and numbering.

## 1. Read these first

1. [README.md](README.md): what kirja does, and the CLI quickstart.
2. [AGENTS.md](AGENTS.md): the rules every change must follow: exact decimals, balanced vouchers, immutability, crate boundaries, the PR checklist. It is written for AI agents, but the rules apply to people too.
3. [ARCHITECTURE.md](ARCHITECTURE.md): how the crates, schema, importers and reports fit together. Read sections 1–4 now and the rest as you need it.

A few Finnish words come up all the time:

| Finnish | English | Meaning in kirja |
|---|---|---|
| *tosite* | voucher | One balanced journal entry |
| *tositeluonnos* | voucher draft | An editable staged entry, not yet in the ledger (`F8` in the app) |
| *korjaustosite* | correcting voucher | The only way to fix a committed voucher |
| *tilikausi* | fiscal year | |
| *ALV* | VAT | Rates 25.5%, 13.5%, 10%, 0% |
| *viitenumero* | reference number | Finnish payment reference (also ISO `RF`) |
| *Päiväkirja / Pääkirja* | journal / general ledger | |
| *Tuloslaskelma / Tase* | income statement / balance sheet | |

## 2. Set up

- **Rust:** current stable, at least 1.94 (`rust-version` in `Cargo.toml`).
- **Linux only:** the Tauri system libraries. See the "Install Tauri v2 Linux system dependencies" step in [.github/workflows/ci.yml](.github/workflows/ci.yml) for the `apt` list.
- **Node.js:** only for the UI tests in `src-tauri/ui-tests`.

```bash
cargo check --workspace --all-targets
cargo test --workspace
```

The first build takes a while because of SQLite, Typst and Tauri.

## 3. Try it

Make a test ledger in a new temporary folder and book something with the CLI. The commands are joined with `&&`, so nothing is booked if creating the ledger fails:

```bash
DEMO="$(mktemp -d)/demo.kirja"
cargo run -p kirja-cli -- init "$DEMO" --org "Demo Oy" --template liikekirjuri \
    --fy-name "Tilikausi 2026" --fy-start 2026-01-01 --fy-end 2026-12-31 &&
  cargo run -p kirja-cli -- voucher add "$DEMO" --date 2026-01-15 --desc "Test" \
    --line 1910:D:125.50 --line 3000:C:100.00:ALV255:25.50 --line 2939:C:25.50 &&
  cargo run -p kirja-cli -- check "$DEMO" &&
  cargo run -p kirja-cli -- report "$DEMO" --type tase --format text
```

Then open the same file in the desktop app:

```bash
cargo run -p kirja-desktop -- "$DEMO"
```

The app is keyboard-first: `F2` voucher entry, `F3` journal, `F4` accounts, `F5` reports, `F6` import, `F8` drafts, `F9` invoicing, `F10` settings. `Ctrl` or `Cmd` with `+`, `-` and `0` changes the text size.

Use only made-up data. Never commit a real ledger, bank statement or receipt, not even as a test fixture.

## 4. Where things live

| Change | Look in | Extra rules |
|---|---|---|
| Money, VAT, validation, reference numbers | `crates/kirja-core` | Pure Rust, no I/O |
| Charts of accounts, VAT codes | `crates/kirja-templates` | |
| Database, migrations, triggers | `crates/kirja-storage` | [AGENTS.md](crates/kirja-storage/AGENTS.md) |
| Phone app | `mobile` | Makes receipt packages; rules and build commands in its `AGENTS.md` |
| Receipt packages (`.kuitti`) | `crates/kirja-capture` | Fuzzed, format in [docs/CAPTURE_FORMAT.md](docs/CAPTURE_FORMAT.md) |
| Tappio, CAMT.053, CSV import | `crates/kirja-import` | Fuzzed, see [fuzz/README.md](fuzz/README.md) |
| Reports, PDFs, Finvoice | `crates/kirja-reports` | |
| Account suggestions from a local language model | `crates/kirja-suggest`, `model-helper` | See [model-helper/README.md](model-helper/README.md) |
| MCP server for AI assistants | `crates/kirja-mcp` | [AGENTS.md](crates/kirja-mcp/AGENTS.md) |
| CLI | `crates/kirja-cli` | `--help` output is snapshot-tested |
| Desktop app and UI | `src-tauri` | [AGENTS.md](src-tauri/AGENTS.md) |
| Website and blog (kirjanpito.work) | Separate `codemasteroy/kirjanpito.work` repository (private) | |
| Claude plugin and skills | `plugin/` | |

## 5. Rules that will catch you out

- **No floats for money.** Use `rust_decimal::Decimal` everywhere and parse user input with `kirja_core::parse_eur`.
- **Committed data never changes.** Vouchers, receipts and locked periods can't be updated or deleted, and SQLite triggers enforce it. To fix a mistake, book a correcting voucher.
- **Locks are permanent.** `lock-vat` and `lock-period` can't be undone. Only run them on test files.
- **Snapshot tests fail on purpose** when you change a CLI flag, an MCP tool or the desktop snapshot. If the change is intended, regenerate with `UPDATE_SNAPSHOTS=1` (commands in [AGENTS.md §3](AGENTS.md)) and check the diff.
- **Every input file is hostile.** `.kirja`, `.tlk`, CAMT, CSV and receipt files can come from anyone. Return an error, never panic, and keep the size limits.

## 6. Your first pull request

1. Branch from `main`.
2. Make the change and add a test for it.
3. Add a line under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md).
4. Bump the version: `./scripts/release.sh patch --prepare-only` for a fix, `minor` for a feature. A PR that changes only documentation has no bump.
5. Run the checks:
   ```bash
   cargo fmt --all -- --check
   cargo check --workspace --all-targets
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo run -p kirja-cli -- --help
   ```
6. Commit, and before you push, review your diff for security problems and bugs ([AGENTS.md §5 and §6](AGENTS.md)). In Claude Code, run `/security-review` and `/code-review`. Run also the local CodeRabbit review if you have its CLI.
7. Open the PR and fill in the template. Its title follows Conventional Commits ([AGENTS.md §7](AGENTS.md)), because PRs are squash-merged. Never push a `v*` tag: that publishes a release.

Report security issues privately, as described in [.github/SECURITY.md](.github/SECURITY.md), never in a public issue.

## 7. Working with an AI agent

The rules in `AGENTS.md` are loaded automatically by Claude Code (through `CLAUDE.md`), Codex, T3 Code and other tools that read `AGENTS.md`. `crates/kirja-mcp`, `crates/kirja-storage` and `src-tauri` have their own `AGENTS.md`, which agents load when they work there. To change a rule, edit the `AGENTS.md`. The `CLAUDE.md` files only import it.
