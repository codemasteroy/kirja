# kirja: free, open-source Finnish bookkeeping software (kirjanpito-ohjelma)

[![CI](https://github.com/codemasteroy/kirja/actions/workflows/ci.yml/badge.svg)](https://github.com/codemasteroy/kirja/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/codemasteroy/kirja)](https://github.com/codemasteroy/kirja/releases/latest)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

**kirja** is a free, open-source **double-entry bookkeeping program for Finland**. It runs on **macOS, Windows and Linux** as a keyboard-first desktop app and a command-line tool (`kirja`), and keeps the whole ledger in one local file on your own computer. No account, no subscription, no cloud.

It is built around the requirements of the **Finnish Accounting Act (*Kirjanpitolaki 1336/1997*)**: balanced vouchers, gapless voucher numbers, an audit trail that cannot be edited, and the statutory reports (*päiväkirja*, *pääkirja*, *tuloslaskelma*, *tase*) plus the VAT summary (*ALV-laskelma*). It is inspired by the classic Finnish bookkeeping program **Tappio** and imports its `.tlk` files.

**Suomeksi:** kirja on ilmainen ja avoimen lähdekoodin kirjanpito-ohjelma toiminimelle, osakeyhtiölle, yhdistykselle, taloyhtiölle ja vuokranantajalle. Se toimii Macissa, Windowsissa ja Linuxissa ilman pilvipalvelua. Lue lisää: **[kirjanpito.work](https://kirjanpito.work/)**.

**[Website](https://kirjanpito.work/) · [Download](https://github.com/codemasteroy/kirja/releases/latest) · [Features](https://kirjanpito.work/ominaisuudet) · [AI assistants (MCP)](#ai-assistants-local-mcp-server) · [Architecture](ARCHITECTURE.md)**

![kirja desktop app: voucher entry with Finnish VAT codes and a live debit/credit balance](docs/screenshots/01-voucher-entry.png)

## Contents

- [Who kirja is for](#who-kirja-is-for)
- [Features](#features)
- [Download and install](#download-and-install)
- [Quickstart (CLI)](#quickstart-cli)
- [AI assistants (local MCP server)](#ai-assistants-local-mcp-server)
- [Desktop app and screenshots](#desktop-app)
- [How kirja protects your books](#how-kirja-protects-your-books)
- [FAQ](#faq)
- [Building from source](#building-from-source)
- [License](#license)

## Who kirja is for

kirja suits small Finnish organizations that keep their own books or have them kept by a bookkeeper:

| Organization | Chart of accounts | Guide (in Finnish) |
|---|---|---|
| Sole trader (*toiminimi*, Tmi) | *Liikekirjuri* | [Toiminimen kirjanpito](https://kirjanpito.work/toiminimen-kirjanpito) |
| Small limited company (*osakeyhtiö*, Oy) | *Liikekirjuri* | [Osakeyhtiön kirjanpito](https://kirjanpito.work/osakeyhtion-kirjanpito) |
| Registered association (*yhdistys*, ry) | *Yhdistys* | [Yhdistyksen kirjanpito](https://kirjanpito.work/yhdistyksen-kirjanpito) |
| Housing company (*asunto-osakeyhtiö*, As Oy) | *AsuntoOy* | [Taloyhtiön kirjanpito](https://kirjanpito.work/taloyhtion-kirjanpito) |
| Private landlord (*vuokranantaja*) | *Vuokraustoiminta* | [Vuokranantajan kirjanpito](https://kirjanpito.work/vuokranantajan-kirjanpito) |
| Former Tappio users | Imported from `.tlk` | [Siirtyminen Tappiosta](https://kirjanpito.work/tappio-kirjanpito) |

## Features

- **Finnish charts of accounts and VAT codes:** Ready charts for companies and sole traders (*Liikekirjuri*), associations (*Yhdistys*), housing companies (*AsuntoOy*) and rental property (*Vuokraustoiminta*). VAT codes for the current Finnish rates, 25.5% (since 1 September 2024), 13.5% (since 1 January 2026) and 10%, plus 0%, tax-exempt, codes for every field of the VAT return (EU services and goods, services and imports from outside the EU, construction services and scrap metal with reverse charge), and the earlier 24% and 14% rates for older entries. Live account balances, posting counts and drill-down into each account's postings and running balance (`F4`).
- **Several fiscal years in one file:** Open the next fiscal year (*tilikausi*) with balances and the result carried forward (*tilinavaus*). If the old year changes after that, kirja shows the difference and makes a draft voucher for it. Then lock the old year and finished VAT periods. Locks cannot be undone.
- **One voucher series by default:** New ledgers number every voucher in one gapless `MU` series per fiscal year. Separate voucher series (*tositelajit* `MU`, `MY`, `OS`, `PA`, `KA`, `KO`, `TP`) are optional: `kirja init --multi-series`, `kirja org update --multi-series` / `--single-series MU`, or the billing dialog in the desktop app. Switching never renumbers existing vouchers.
- **Bank statement and Tappio import:**
  - **CSV bank statements** from any bank (for example OP, Nordea, S-Pankki, Danske Bank, Holvi or Wise): UTF-8 and Windows-1252 detection, delimiter detection (`;`, `,`, tab), column selection by header, optional VAT split, and an editable review table before anything is booked.
  - **ISO 20022 `CAMT.053` XML** statements (`camt.053.001.02` to `.08`): IBAN, `CRDT`/`DBIT` entries, Finnish reference numbers (*viitenumero*) and `RF` creditor references, with keyword rules for choosing accounts.
  - **Payroll payments:** net pay, withheld tax and insurance payments are matched by exact amount to the payroll voucher (*palkkatosite*) that credited them to liability accounts, and one tax payment is split over several accounts.
  - **Tappio `.tlk` ledgers** in Windows-1252, including Tappio 0.22 `account-map` trees, with exact cent amounts, Finnish letters (`ä`, `ö`, `å`, `€`) intact and an editable review table.
- **Receipts inside the ledger:** PDF, JPEG and PNG receipts (*kuitit*) are stored in the `.kirja` file and checked against their SHA-256 hash.
- **Reports as text, JSON and PDF** (CSV for *päiväkirja*), with PDFs made offline:
  - *Päiväkirja* (general journal)
  - *Pääkirja* (general ledger)
  - *Tuloslaskelma* (income statement)
  - *Tase* (balance sheet, checked that *Vastaavaa* equals *Vastattavaa*)
  - *ALV-laskelma* (VAT summary with the amounts for the fields of the OmaVero VAT return)
  - Your own reports (*omat raportit*): rows that add up the accounts, VAT codes or other rows you choose, saved as a template, with an optional comparison period (also as CSV)
  - Audit package (*tilintarkastuspaketti*): all five reports, JSON/CSV data, the integrity report and the receipts in one `.zip` (`kirja export-audit`)
- **Invoicing (`F9` *Laskutus*):** Sales invoices (*lasku*) and credit notes (*hyvityslasku*) with a Finnish reference number (*viitenumero*, 7-3-1 check digit) or ISO 11649 `RF` reference, a 54-digit virtual barcode (*virtuaaliviivakoodi*, versions 4 and 5), PDF invoices in Finnish, English or Swedish with a Code 128 barcode and an **EPC SEPA QR code** (EPC069-12), **Finvoice 3.0 XML** e-invoices (exported only when the e-invoice address and operator of both parties have been saved), saved customers with a country, VAT number and e-invoice address (OVT and operator), the reverse charge text on EU service sales (kirja checks the format of the buyer's VAT number, not its validity in VIES), an open receivables list with aging (*myyntireskontra*), one-click payment booking (*Kirjaa maksu*) and automatic matching of payments in imported bank statements.
- **Keyboard-first desktop app:** Tappio-style function keys (`F2`–`F10`), `Ctrl+Enter` to commit a voucher, `Alt+N` to add a line, `Alt+B` to balance the difference and `Alt+V` to split VAT from a total. `Ctrl` or `Cmd` with `+`, `-` and `0` changes the text size.
- **AI assistants without giving up control:** A local MCP server lets the assistant of your choice (Claude, OpenAI Codex, Gemini CLI, Cursor or a local model in LM Studio) read reports and propose voucher drafts (*tositeluonnokset*) with receipts. You approve each draft in the desktop app (`F8`) or with `kirja draft commit`. See [below](#ai-assistants-local-mcp-server).

## Download and install

Installers and portable archives for every release are on [GitHub Releases](https://github.com/codemasteroy/kirja/releases/latest), with `SHA256SUMS.txt`:

| Platform | Installer | Portable (CLI `kirja` + desktop `kirja-desktop`) | Signing |
|---|---|---|---|
| macOS (Apple Silicon) | `kirja-macos-arm64.dmg` | `kirja-macos-arm64.tar.gz` | Apple Developer ID, notarized |
| Windows (x86_64) | `kirja-windows-x86_64-setup.exe`, `kirja-windows-x86_64.msi` | `kirja-windows-x86_64.zip` | Authenticode (Azure Artifact Signing) |
| Linux (x86_64) | `kirja-linux-x86_64.deb` | `kirja-linux-x86_64.tar.gz` | Detached GPG signature (`.asc`) |

Every installer and archive is signed or contains signed programs. If signing fails on any platform, nothing is released. Versions up to 0.10.0 could be published unsigned if signing failed. See the [code signing policy](docs/CODE_SIGNING_POLICY.md) for how to verify a download, and the Finnish [download page](https://kirjanpito.work/lataa) for a first-voucher walkthrough.

The installers register `.kirja` files with the app, so a ledger opens with a double-click or *Open with*. The portable builds do not register the file type, but accept a path: `kirja-desktop yritys.kirja`.

If you run an unsigned build that you or someone you trust made from source:
- **macOS:** `xattr -dr com.apple.quarantine /Applications/kirja.app` (or *System Settings → Privacy & Security → Open Anyway*).
- **Windows:** Choose *More info → Run anyway* in SmartScreen (or `Unblock-File .\kirja-windows-x86_64-setup.exe`).

## Quickstart (CLI)

The examples use `kirja` from a portable archive. Extracting the archive does not put `kirja` on your `PATH`, so first change into the folder that contains `kirja` (`kirja.exe` on Windows) and add it for the current shell:

```bash
export PATH="$PWD:$PATH"        # macOS, Linux, Git Bash
```

```powershell
$env:Path = "$PWD;$env:Path"    # Windows PowerShell
```

From a source checkout, use `cargo run -p kirja-cli --` instead of `kirja`. The examples use Bash syntax; in PowerShell, end continued lines with a backtick instead of `\`. Run `kirja --help` or `kirja <command> --help` for every option.

```bash
# 1. Create a ledger for a Finnish company
kirja init yritys.kirja \
  --org "Koodipaja Oy" \
  --business-id "1234567-1" \
  --domicile "Helsinki" \
  --template liikekirjuri \
  --fy-name "Tilikausi 2026" \
  --fy-start 2026-01-01 \
  --fy-end 2026-12-31

# 2. Commit a balanced voucher with 25.5% Finnish VAT
kirja voucher add yritys.kirja \
  --date 2026-01-15 --desc "Konsultointilasku #1" \
  --line 1910:D:125.50 \
  --line 3000:C:100.00:ALV255:25.50 \
  --line 2939:C:25.50

# 3. Inspect and import any bank's CSV statement (select columns by name or index)
kirja import-csv yritys.kirja --input tiliote.csv --inspect
kirja import-csv yritys.kirja \
  --input tiliote.csv \
  --date-col "Kirjauspäivä" \
  --amount-col "Määrä EUROA" \
  --counterparty-col "Saaja/Maksaja" \
  --desc-col "Viesti" \
  --credit-account 3000 \
  --debit-account 4000 \
  --vat-rate 25.5 \
  --commit

# 4. Import an ISO 20022 CAMT.053 XML statement or a Tappio .tlk ledger
#    (transactions that may already be booked stop the import; --skip-duplicates books only the others)
kirja import-camt yritys.kirja --input tiliote.xml --rule "elisa=8560" --commit
kirja import-tlk tuotu.kirja --input tilikausi2025.tlk --create

# 5. Lock a VAT period (irreversible)
kirja lock-vat yritys.kirja --start 2026-01-01 --end 2026-01-31

# 6. Verify balances, voucher numbering, database triggers and receipt hashes, and compare the VAT report with the VAT accounts
kirja check yritys.kirja

# 7. Reports as offline PDF or CSV (paivakirja, paakirja, tuloslaskelma, tase, alv), and the audit package
kirja report yritys.kirja --type tuloslaskelma --format pdf --output tuloslaskelma.pdf
kirja report yritys.kirja --type tase --format pdf --output tase.pdf
kirja report yritys.kirja --type alv --format pdf --output alv.pdf
kirja report yritys.kirja --type paivakirja --format csv --output paivakirja.csv
kirja export-audit yritys.kirja --output tilintarkastus-2026.zip

#    A report of your own, from a template made in the app (F5) and exported to a file
kirja report-template import yritys.kirja --input kuukausiraportti.json
kirja report yritys.kirja --template "Kuukausiraportti" \
  --start 2026-02-01 --end 2026-02-28 \
  --compare-start 2026-01-01 --compare-end 2026-01-31 \
  --format pdf --output helmikuu.pdf

# 8. Review drafts (tositeluonnokset) and print the MCP configuration for an AI assistant
kirja draft list yritys.kirja
kirja draft commit yritys.kirja --all
kirja mcp yritys.kirja --print-config

# 9. Invoicing: reference number, virtual barcode, EPC SEPA QR, PDF, Finvoice 3.0 XML and receivables
kirja org update yritys.kirja --iban "FI21 1234 5600 0007 85" --bic NDEAFIHH --street "Esimerkkikatu 10" --postal-code 00100 --city Helsinki --einvoice-address 003712345678 --einvoice-operator 003721291126
kirja contact add yritys.kirja --name "Asiakas Oy" --einvoice-address 003723456789 --einvoice-operator 003721291126
kirja invoice create yritys.kirja --date 2026-02-01 --buyer "Asiakas Oy" --line "Konsultointi|10|h|95.00|ALV255|3000"
kirja invoice finalize yritys.kirja --id inv-... --booking commit --output lasku-1001.pdf
kirja invoice finvoice yritys.kirja --id inv-... --output lasku-1001.xml
kirja invoice receivables yritys.kirja
kirja ref 123456 --iban "FI21 1234 5600 0007 85" --amount 1255.50 --due 2026-06-30 --epc-name "Koodipaja Oy" --bic NDEAFIHH

# 10. Open the next fiscal year with balances carried forward, then lock the old one when it is final (irreversible)
#     New vouchers, drafts and invoices go to the year of their date. Reports and audit packages then
#     default to the new year; pass --fy <ID> to use the old one
kirja new-period yritys.kirja --name "Tilikausi 2027" --start 2027-01-01 --end 2027-12-31
kirja lock-period yritys.kirja --fy fy-...
```

## AI assistants (local MCP server)

Both the CLI (`kirja mcp <file>`) and the desktop binary (`kirja-desktop mcp <file>`) include a local `stdio` [Model Context Protocol](https://modelcontextprotocol.io/) (MCP) server. The server itself makes no network connections.

- **Default mode (recommended):** The committed ledger is read-only. An assistant can see receipts (`get_receipt`), read exact reports (*tuloslaskelma*, *tase*, *ALV-laskelma*) and your own reports (`run_report_template`), save templates for them (`save_report_template`), compute VAT splits, create and edit **voucher drafts** (*tositeluonnokset*), invoice drafts and customer contacts, and upload PDF/JPEG/PNG receipts as base64 (`attach_staged_receipt`, `delete_staged_receipt`, or inline `receipts` on `create_staged_voucher` / `update_staged_voucher`). You approve drafts in the desktop app (`F8` *Luonnokset*) or with `kirja draft commit`.
- **`--allow-dir <DIR>` (repeatable, opt-in):** Lets MCP tools read and write files only inside the given folders: read receipts by path (`file_path` / `receipt_paths`), preview CSV and CAMT.053 statements, and export PDF reports, your own reports as PDF or CSV, invoice PDFs and Finvoice 3.0 XML. Existing files are never overwritten.
- **`--read-only`:** Nothing can be saved: no drafts, contacts, report templates, receipt uploads or file exports. Saved report templates can still be listed and run.
- **`--allow-direct-commit`:** Opt-in. Adds direct voucher commits (`commit_voucher`, `commit_staged_voucher`), reversals (`reverse_voucher`), receipt attachments to committed vouchers (`attach_receipt`), invoice finalization and payments (`finalize_invoice`, `record_invoice_payment`), and switching the voucher series mode (`set_voucher_series_mode`). Locking fiscal years or VAT periods is never possible over MCP.

**Privacy:** What the assistant reads, also photos of receipts, goes to the provider of its AI model, unless the model runs on your own computer. Make sure that suits your organization before you connect a real ledger.

MCP is an open standard, so the server works with any MCP client that can start a local `stdio` server, and using an assistant is optional. Print a ready-to-paste `mcpServers` JSON snippet for Claude Desktop, Cursor, Gemini CLI, LM Studio or T3 Code with `kirja mcp yritys.kirja --print-config` (optionally with `--allow-dir ~/Documents/Kuitit`), or copy it from *Asetukset* (`F10`) in the desktop app.

Other clients:

- **Claude Code:** `claude mcp add kirja -- /path/to/kirja-desktop mcp /path/to/yritys.kirja`, or use the plugin below.
- **OpenAI Codex** (CLI and IDE extension): `codex mcp add kirja -- /path/to/kirja-desktop mcp /path/to/yritys.kirja`, or a `[mcp_servers.kirja]` table in `~/.codex/config.toml`. The ChatGPT app itself only connects to remote (HTTPS) MCP servers, so use OpenAI models through Codex rather than exposing your ledger to the network.
- **Gemini CLI:** `gemini mcp add kirja /path/to/kirja-desktop mcp /path/to/yritys.kirja`.
- **VS Code:** its `mcp.json` uses the key `servers` instead of `mcpServers`.

**Claude plugin:** [`plugin/`](plugin/README.md) packages this server for Claude Code together with skills for booking receipts as drafts and reviewing VAT periods. The skills also work in Claude Desktop chat alongside the configuration above.

**Glama:** kirja's MCP server is listed on [Glama](https://glama.ai/mcp/servers/codemasteroy/kirja), where you can browse its tools and see its quality score.

[![Kirja MCP Server on Glama](https://glama.ai/mcp/servers/codemasteroy/kirja/badges/card.svg)](https://glama.ai/mcp/servers/codemasteroy/kirja)

**Privacy:** What a cloud assistant reads through the server (vouchers, reports, receipts) is sent to that assistant's provider as part of the conversation. Check that this suits your organization before you connect a real ledger. A local model keeps the data on your computer, but smaller models make more mistakes, so review their drafts carefully.

**Model choice:** kirja is free; the assistant and its plan are yours to choose and pay for. Use the most capable model you have for bookkeeping. Whatever the model, it only proposes drafts by default, and you remain responsible for what you approve.

## Desktop app

The desktop app is built with [Tauri v2](https://tauri.app/). To run it from source:

```bash
cargo run -p kirja-desktop
```

### Account suggestions from a local language model (experimental)

The app can suggest an expense account for bank purchases and phone receipts from a seller that has no earlier voucher. kirja's own language model does this on your own computer, and no ledger data leaves it. It needs no graphics card. It is off until you download a model in *Asetukset* (`F10`), which also has a button for deleting it. The text of receipt photos is read with OCR (PaddleOCR's models, 13 MB, downloaded with the model). The model only picks one of your accounts. VAT and amounts are calculated by kirja, a suggestion the model isn't sure about is not shown, and nothing is booked before you do it.

There are two models to choose from. On a computer with less than 8 GB of memory, only the small one is offered:

| | Large (recommended) | Small |
|---|---|---|
| Download | 2.6 GB | 0.3 GB |
| Memory | about 3 GB | under 1 GB |
| Right account, 99 sellers it hadn't seen | 80 | 68 |
| Shown, when the model is sure enough | 51, all right | 30, all right |
| Made from | [Google's Gemma 4 E2B](https://huggingface.co/kirjanpito/kirja-gemma-4-E2B-GGUF), Apache 2.0 | [Google's FunctionGemma 270M](https://huggingface.co/kirjanpito/kirja-functiongemma-270m-GGUF), under the [Gemma Terms of Use](https://ai.google.dev/gemma/terms) |

Both were fine-tuned by us to choose accounts, with purchase invoices that Finnish municipalities publish as open data.

Installers and archives include `kirja-model`, the helper program that runs the model. In an archive, keep it in the same folder as `kirja-desktop`. When you run kirja from source, build it first, which needs CMake and Clang (see [`model-helper/README.md`](model-helper/README.md)):

```bash
./scripts/build-model-helper.sh
cargo run -p kirja-desktop
```

### Screenshots

#### Voucher entry (*Tositesyöttö*, `F2`)
Keyboard-first voucher entry with a live debit/credit balance, Finnish VAT codes and PDF/JPEG/PNG receipt attachments:

![kirja voucher entry (Tositesyöttö) with Finnish VAT codes and receipt attachment](docs/screenshots/01-voucher-entry.png)

#### Journal (*Päiväkirja*, `F3`)
Committed vouchers with receipt preview and export, voucher PDFs, correcting vouchers (*korjaustosite*), CSV/JSON export and the audit package (`.zip`):

![kirja general journal (Päiväkirja) with committed vouchers and receipts](docs/screenshots/02-journal.png)

#### Chart of accounts and account postings (*Tilikartta*, `F4`)
Posting counts and fiscal-year balances for every account, a *Vain käytetyt tilit* (used accounts only) filter, and each account's postings with a running balance, an opening balance for the chosen dates and links to the vouchers:

![kirja chart of accounts (Tilikartta) with account balances and postings](docs/screenshots/06-accounts-ledger.png)

#### Reports and PDF (*Raportit & PDF*, `F5`)
Text preview and offline PDF, JSON, TXT and audit package (`.zip`) export for *päiväkirja*, *pääkirja*, *tuloslaskelma*, *tase* and *ALV-laskelma*, and your own reports from a template:

![kirja income statement (Tuloslaskelma) report preview with PDF export](docs/screenshots/03-reports.png)

#### CSV bank statement import (*Tuonti*, `F6`)
Column selection, default accounts and VAT, and a review table to edit or drop rows before committing:

![kirja CSV bank statement import with editable review table](docs/screenshots/04-csv-import.png)

#### Tappio import (*Tuonti*, `F6`)
Every event in an old Tappio `.tlk` file with its future voucher number, before anything is imported. Invalid events go to drafts instead of being dropped:

![kirja Tappio .tlk import review with one invalid event sent to drafts](docs/screenshots/09-tappio-import.png)

#### Integrity check and period locks (*Tarkistus*, `F7`)
Check the ledger and its receipts, lock VAT periods and fiscal years, and start a new fiscal year:

![kirja integrity check (Tarkistus) with VAT period and fiscal year locks](docs/screenshots/10-integrity-check.png)

#### Drafts (*Luonnokset*, `F8`)
Review drafts proposed by an AI assistant or saved earlier, with notes, live validation and receipts, and approve them into the ledger:

![kirja draft review (Luonnokset) for AI-proposed vouchers](docs/screenshots/05-drafts-mcp.png)

The same view imports receipt packages (`.kuitti`) from the phone app in [`mobile/`](mobile/AGENTS.md) (**Tuo kuittipaketteja…**). Each package becomes a draft. A trip recorded on the phone becomes a travel claim (*matkalasku*) with its PDF and posting lines, the same as with **Matkalasku…** in `F2`. A package can be changed on the phone until it is shared. The phone app is not on GitHub Releases: the Android version is distributed only through Google Play and the iPhone version only through Apple. Get Kirja Kuitti from the [App Store](https://apps.apple.com/fi/app/kirja-kuitti/id6851769434) or [Google Play](https://play.google.com/store/apps/details?id=work.kirjanpito.kuitti).

**On-device receipt reading in Kirja Kuitti (no USB debugging needed):**
- **Date & total (*Kuitin päivä*, *Summa, €*):** Works 100% offline out of the box on both Android and iPhone via bundled on-device OCR.
- **Description (*Selite*) on Android:** Runs locally on supported devices with a locked bootloader (such as Pixel 9/10 and Samsung Galaxy S25/S26) via Android AICore / Gemini Nano. To enable it on a normal phone without Developer options:
  1. Open **Google Play** → profile icon → **Manage apps & device → Updates available → Update all** (ensuring **Android AICore** and **Private Compute Services** are updated from factory stubs).
  2. Open **Settings → Security and privacy → Updates → Google Play system update**, install the update, and **reboot** the phone.
  3. While connected to Wi-Fi, add one receipt in **Kirja Kuitti**. The app asks Android's system AICore service over IPC to provision the on-device model feature (Kirja Kuitti itself has no network permissions). Once provisioned, *Selite* suggestions run completely offline.
- **Description (*Selite*) on iPhone:** Uses Apple's on-device Foundation Models when available (requires an iPhone with Apple Intelligence turned on; other iPhones suggest date and total only). Apple doesn't officially support Finnish yet, so check the suggestion.

#### Invoicing and receivables (*Laskutus*, `F9`)
Sales invoices and credit notes with *viitenumero* or `RF` references, a live virtual barcode, PDF export, receivables aging and automatic payment matching from CSV/CAMT.053 statements:

![kirja Finnish invoicing (Laskutus) with reference number, virtual barcode and receivables](docs/screenshots/08-invoicing.png)

#### Dark mode (*Tumma tila*)
System, light and dark themes, matched by the native window frame:

![kirja chart of accounts in dark mode](docs/screenshots/07-dark-mode.png)

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `F2` | Voucher entry (*Tositesyöttö*) |
| `F3` | Journal (*Päiväkirja*) |
| `F4` | Chart of accounts (*Tilikartta*) |
| `F5` | Reports and PDF (*Raportit & PDF*) |
| `F6` | Import CSV, CAMT.053 and Tappio `.tlk` (*Tuonti*) |
| `F7` | Integrity check and period locks (*Tarkistus & Lukitus*) |
| `F8` | Drafts (*Luonnokset*) |
| `F9` | Invoicing and receivables (*Laskutus*) |
| `F10` | Settings: AI assistants (MCP), language model and update check (*Asetukset*) |
| `Ctrl+Enter` / `⌘Enter` | Commit voucher |
| `Alt+N` | Add posting line |
| `Alt+B` | Balance the remaining debit/credit difference |
| `Alt+V` | Move the VAT included in the line's amount to its own line |
| `Alt+Shift+V` | Add a VAT line to a net amount |
| `Ctrl+O` / `⌘O` | Open a `.kirja` file |

## How kirja protects your books

- **Exact decimal arithmetic:** Amounts, VAT and balances use `rust_decimal::Decimal`, never floating point, and are rounded to the cent half away from zero.
- **Double entry:** Every committed voucher (*tosite*) balances, $\sum \text{Debit} = \sum \text{Credit} > 0$, uses active postable accounts and falls in an open fiscal year outside locked VAT periods. The only exception is a voucher with no lines (0.00 €), such as a voided voucher imported from Tappio.
- **Audit trail that cannot be edited:** Committed vouchers, their lines, receipts and locked periods cannot be changed or deleted. This is enforced in the Rust code and by 20 SQLite `BEFORE UPDATE` / `BEFORE DELETE` / period-guard triggers, plus triggers that stop lines from being added to a saved voucher and protect finalized invoices. Errors are fixed with a correcting voucher (*korjaustosite*) that refers to the original. Voucher numbers are gapless per fiscal year and series.
- **One portable file:** Organization details, chart of accounts, fiscal years, vouchers, VAT period locks and receipts live in one `.kirja` SQLite file (`WAL` mode, `foreign_keys = ON`, `synchronous = FULL`). To back it up, close kirja and any MCP server using the ledger, then copy the file. If a `-wal` file (such as `yritys.kirja-wal`) remains next to it, it may hold recent entries: copy both files together.
- **Fully offline:** SQLite is bundled, and PDFs are made with an embedded [Typst](https://typst.app/) engine and fonts. kirja collects no telemetry and sends no ledger data anywhere. The only network requests are in the desktop app: the download of the language model, if you start it, and a daily check for a newer version. The check reads the latest version number from `https://kirjanpito.work/version.json`, sends only the app version, never downloads or installs anything, and can be turned off in *Asetukset* (`F10`). The CLI and the MCP server make no network connections.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the crate structure, database schema, triggers and import pipelines.

## FAQ

**Is kirja free?**
Yes. kirja is open source under the MIT or Apache-2.0 license, with no paid tier and no account.

**Does kirja need an internet connection?**
No. Everything runs on your computer and the ledger stays in one local file. When online, the desktop app checks once a day whether a newer version exists, which sends only the app version and can be turned off. Only an AI assistant you connect yourself sends ledger data out, to that assistant's provider.

**Can kirja replace Tappio?**
kirja imports Tappio `.tlk` files, keeps Finnish letters and exact cent amounts, and lets you review and edit every entry before booking. Its keyboard-first entry follows Tappio's style.

**Which Finnish VAT rates does kirja support?**
25.5% (general rate since 1 September 2024), 13.5% (since 1 January 2026, replacing 14%), 10% and 0%, plus tax-exempt sales. Purchases from other EU countries, and services and imports from outside the EU, have codes for all three rates. Construction services and scrap metal with reverse charge have 25.5%. The earlier 24% and 14% rates remain for entries dated before those changes.

**Does kirja file the VAT return or the financial statements for me?**
No. kirja calculates the *ALV-laskelma* that you enter in OmaVero, and produces the income statement, balance sheet and audit package. It does not connect to the Tax Administration or the Finnish Patent and Registration Office, and it has no payroll.

**Is kirja certified or approved by an authority?**
No. kirja is designed around the Finnish Accounting Act, but it is not certified or endorsed by any authority. The organization and its bookkeeper remain responsible for the bookkeeping.

**Was kirja built with AI?**
Yes. Much of the code, tests and documentation was written with Claude Code, and the maintainer decides what to build and reviews every change before release. The accounting rules (balanced vouchers, gapless numbering, immutable committed entries) do not rely on the AI: they are enforced in both the domain code and the database, and every change runs through the test suite in CI. The agent instructions are in [`AGENTS.md`](AGENTS.md).

**Which platforms are supported?**
macOS on Apple Silicon, Windows on x86_64 and Linux on x86_64. Intel Macs and ARM builds of Windows and Linux are not published.

## Building from source

kirja is a Rust workspace. Use a current stable Rust toolchain; [`Cargo.toml`](Cargo.toml) declares Rust 1.95 (`rust-version`).

```text
├── Cargo.toml
├── ARCHITECTURE.md           # System architecture, schema, pipelines and design decisions
├── AGENTS.md                 # Architecture rules, invariants and verification commands (CLAUDE.md imports it)
├── CONTRIBUTING.md           # How to report bugs, suggest features and send pull requests
├── CODE_OF_CONDUCT.md        # Expected behaviour in project spaces
├── ONBOARDING.md             # Getting started as a contributor
├── crates/
│   ├── kirja-core/           # Pure domain models, exact Decimal math, validation, reversals
│   ├── kirja-capture/        # Receipt package (.kuitti) format for receipts captured on a phone
│   ├── kirja-templates/      # Embedded Finnish charts (Liikekirjuri, Yhdistys, AsuntoOy, Vuokraustoiminta) and VAT codes
│   ├── kirja-storage/        # Single-file .kirja SQLite vault, immutability triggers, SHA-256 receipts
│   ├── kirja-import/         # Tappio .tlk (Windows-1252), ISO 20022 CAMT.053 XML and configurable CSV parsers
│   ├── kirja-reports/        # Päiväkirja, Pääkirja, Tuloslaskelma, Tase, ALV-laskelma + Typst PDF
│   ├── kirja-suggest/        # Account suggestions from a language model on the user's own computer
│   ├── kirja-mcp/            # Local stdio Model Context Protocol (MCP) server for AI assistants
│   └── kirja-cli/            # `kirja` CLI (run `kirja --help` for all subcommands)
├── src-tauri/                # Tauri v2 desktop application and keyboard-first UI (also `kirja-desktop mcp`)
├── mobile/                   # Phone app (Android, iOS) that photographs receipts into .kuitti packages
├── model-helper/             # Program that runs the language model in its own process (llama.cpp), outside the workspace
├── plugin/                   # Claude plugin: MCP configuration + book-receipts and vat-review skills
├── docs/                     # Code signing policy, release signing guide and screenshots
└── scripts/release.sh        # Version bump and changelog promotion
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for how to report bugs and send changes. Run these checks before opening a pull request:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p kirja-cli -- --help
```

Report security issues privately as described in [SECURITY.md](.github/SECURITY.md).

### Cutting a release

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

**Actions → Cut Release PR** still opens a separate release PR if changes were merged without a bump. Signing setup is described in [docs/RELEASE_SIGNING.md](docs/RELEASE_SIGNING.md).

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this repository, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
