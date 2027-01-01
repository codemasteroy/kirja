# Changelog

All notable changes to **`kirja`** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.31.0] - 2027-01-01

### Added
- **Small Language Model:** *Asetukset* (`F10`) now has two models for account suggestions to choose from. The new small one is a 0.3 GB download and needs under 1 GB of memory, so computers with less than 8 GB of memory can use the suggestions too. Of 99 sellers it hadn't seen, it chose the right account for 68 and the large model for 80. It suggests less often, because it must be surer. It is Google's FunctionGemma, fine-tuned by us, under the [Gemma Terms of Use](https://ai.google.dev/gemma/terms) (#304).

### Changed
- **Faster and More Accurate Reading of Receipt Photos:** The seller and the purchases on a photo are now read with OCR, with either model, in about a second instead of 10–30. Of 48 made-up receipts it read the seller right from 47. Before, `ä` and `ö` were often misread. It is a 13 MB download: if you already use the model, press *Lataa kuvien luku* in *Asetukset* (`F10`). That also deletes the earlier 0.6 GB file (#304).
- **Cancelling Account Suggestions:** When you press *Keskeytä* in the preview of a bank statement, the button now shows *Keskeytetään…* until the model has stopped (#304).

### Fixed
- **Views Open at the Top:** After scrolling down in one view, the next one opened scrolled down too, and could look blank (#306).

## [0.30.2] - 2027-01-01

### Fixed
- **Cancelling Account Suggestions:** *Keskeytä* in the preview of a bank statement now also discards the suggestion that the language model is still working on. Before, it could still change the account and VAT of a row. Suggestions already shown are kept. Thanks to Petri Rosenström ([@prosenstrom](https://github.com/prosenstrom)) for the report and the fix (#301).
- **Flaky UI Tests:** Two tests that open another ledger in the middle of a change no longer fail now and then in WebKit (#291).

## [0.30.1] - 2027-01-01

### Fixed
- **Selite Suggestions on iPhone:** Kirja Kuitti now suggests a *Selite* from the photo of a receipt on iPhones with Apple Intelligence turned on. Before, it never did, because Apple doesn't list Finnish among the languages of its model. The model answers Finnish receipts all the same. The shop is suggested only if its name is on the receipt. Without it, *Selite* tells only what was bought, such as `Kopiopaperi`.
- **Updated Library:** `zbus`, which the desktop app uses on Linux, is updated to 5.19.3. It fixes a deadlock (RUSTSEC-2026-0752).

## [0.30.0] - 2026-12-31

### Changed
- **More Accurate Account Suggestions:** The language model is now kirja's own: Google's Gemma 4, fine-tuned by us to choose accounts, with purchase invoices that Finnish municipalities publish as open data. It chose the right account for 80 of 99 sellers it hadn't seen, and the earlier model for 41. If you use the suggestions, download the new model (2.6 GB) in *Asetukset* (`F10`). The old one is deleted when the download starts. The part that reads photos is the same as before (#290).

## [0.29.2] - 2026-12-31

### Added
- **Training Data for Account Suggestions:** The new folder `training` is for developers. It makes examples from the purchase invoices that 60 Finnish municipalities and other public bodies publish as open data, fine-tunes the language model with them in Google Cloud, and scores a model with sellers it hasn't seen. Real ledgers are never used for training. The app and its model are the same as before (#290).

## [0.29.1] - 2026-12-31

### Changed
- **Updated Libraries:** PDF receipts shown to AI assistants are drawn with `hayro` 0.10, which fixes errors in colour gradients and patterns. `sysinfo`, which reads the memory and free disk space of the computer for the local language model, is updated to 0.40, and `ureq`, which downloads the model, to 3.6.1. Building kirja now needs Rust 1.95.
- **Screenshots:** The picture of the bank statement import shows an account suggested from an earlier voucher (#290).

## [0.29.0] - 2026-12-30

### Added
- **Accounts from Earlier Vouchers:** The preview of a bank statement now suggests the account and VAT of each transaction from the latest voucher of the same seller or buyer, in this fiscal year or the one before. The seller is read from the description, so `Elisa Oyj — Lasku 123` is found from `Elisa`. A label such as *Kuten MU-0012* names the voucher, and kirja tells how many transactions still need an account. Nothing is booked before you do it. The MCP server's previews have the same suggestions. `kirja import-csv` and `import-camt` work as before (#290).
- **Account Suggestions from a Local Language Model (Experimental):** For a seller without an earlier voucher, a language model on your own computer can suggest the expense account of a bank purchase or phone receipt, and read the seller from the photo of a receipt. It is off until you download the model (2.6 GB, and 0.6 GB more for photos) in *Asetukset* (`F10`), and can be deleted there. No ledger data leaves the computer. Suggestions the model isn't sure about are not shown, the others are marked, and nothing is booked before you do it. It needs 8 GB of memory and, on Windows and Linux, a processor with AVX2. The installers and archives include the program that runs the model, `kirja-model` (#290).
- **Settings View:** *Asetukset* (`F10`) has the configuration for AI assistants (MCP), which was in *Luonnokset & MCP*, and the daily check for a new version, which was in the About dialog. The `F8` view is now called *Luonnokset*, and the Claude plugin's skills name the new place (#290).

### Changed
- **Suggestions for Phone Receipts:** Lines are now suggested also when only the seller is the same, and from the previous fiscal year. If the earlier voucher has one VAT rate, VAT is split from the receipt's total, with the rate in force on the date of the receipt (#290).

## [0.28.2] - 2026-12-30

### Fixed
- **Order of Headings in the Chart of Accounts:** A heading now comes before all accounts of its group. Before, the first account of some groups was above the heading, such as `3000` above `3000H`, and all headings from Tappio were at the end of the list. A heading with no accounts under it is still placed by its own code. The order is the same in *Tilikartta*, `kirja accounts --all`, exports and the MCP server (#284).
- **Editing Heading Accounts:** Click a heading in *Tilikartta*, or press Enter on it, to rename it, move it under another heading or take it out of use. Before, headings could be edited only on the command line (#285).
- **Parent of an Account:** Editing an account in *Tilikartta* no longer removes it from under its parent when the parent is an ordinary account, as it can be after a Tappio import (#286).
- **Accounts with Vouchers in Another Year:** The type, report group and heading status of an account are now locked in *Muokkaa tiliä* if the account has vouchers in any fiscal year. Before, only the selected year was checked, so the change was refused only when it was saved (#287).
- **Headings with Accounts under Them:** `kirja account update` no longer turns such a heading into an ordinary account. Move the accounts under another heading first (#289).

## [0.28.1] - 2026-12-30

### Changed
- **Kirja Kuitti in the Stores:** The phone app is now publicly available, and the README links to it in the App Store and Google Play. The code signing policy also names the App Store.

### Security
- **Messages from Other Programs on Linux:** `zbus`, which the desktop app uses on Linux to open files in the window that is already running, is updated to 5.19.2 and `zvariant` to 5.15.2. In earlier versions, another program of the same user could cut kirja off from these messages or use up its memory (RUSTSEC-2026-0724, RUSTSEC-2026-0740, RUSTSEC-2026-0741). The ledger was not affected.

## [0.28.0] - 2026-12-29

### Added
- **Accounts by Name:** Account fields now find accounts by number or by any part of the name. Type `pankki`, then press Enter or Tab to take the best match, or choose another with the arrow keys or the mouse. A number you type is never changed to another one. Screen readers hear how many accounts were found and which one was chosen. This works in vouchers, invoices, travel claims, and bank, CSV and Tappio imports (#279).

### Fixed
- **Claude Plugin: Duplicates:** The `book-receipts` skill now looks for duplicates also before it fills in an existing draft, for example when a bank import has already booked the payment. Near the turn of the fiscal year it looks in both years.

## [0.27.0] - 2026-12-29

### Added
- **AI Assistants See Receipts:** With the new read-only MCP tool `get_receipt`, an assistant can see the receipts on a draft or a committed voucher, and so fill in a draft that came from Kirja Kuitti. It gets photos as smaller, upright copies without their metadata, such as the place where they were taken, and PDF receipts as pictures, one page at a time. It can look at small print in parts. The receipts it reads go to the provider of the assistant's AI model, as the setup instructions now say. The `book-receipts` skill also covers filling in existing drafts (#275).

## [0.26.1] - 2026-12-29

### Fixed
- **Kirja Kuitti: Asking for a Rating:** If you are in another app or typing when it's time to ask for a rating, the app now tries again after your next share. Before, it waited for another 20 shares.

## [0.26.0] - 2026-12-29

### Added
- **Kirja Kuitti: Asking for a Rating:** After you have shared packages five times, and then after every 20th time, the app asks Google Play or the App Store to show its own rating dialog. The store decides whether the dialog appears. The app still has no network access of its own and doesn't learn whether you gave a rating.

## [0.25.1] - 2026-12-29

### Fixed
- **Kirja Kuitti: Quick Share on Android:** The hint in *Paketit* now suggests Quick Share on Android. Before, it suggested AirDrop, which is only on Apple's devices (#271).

## [0.25.0] - 2026-12-29

### Changed
- **Kirja Kuitti: Text Size of the Phone:** On an iPhone, the text now follows the text size chosen in the phone's settings. On Android it already did, but with large text, buttons and fields were cut or overlapped. Now they move below each other when they don't fit side by side, so everything can be used with text at 200%. Only long example texts in empty fields are still cut off. A long message stays on the screen while you scroll it (#264).

## [0.24.0] - 2026-12-29

### Added
- **Larger Text in the Desktop App:** `Ctrl` or `Cmd` with `+` and `-` changes the text size from 100% to 200%, and with `0` sets it back. kirja remembers the size. All views and dialogs also fit the smallest window at 200%: the menu then shows only icons and keys, and wide tables scroll sideways (#261).

## [0.23.7] - 2026-12-29

### Fixed
- **Kirja Kuitti: Keyboard Focus:** With an external keyboard, the outline is now around the button that has the focus. Before, *Valitse tiedosto* had it when the focus was on *Kuvaa kuitti*, and neither button when it was on *Valitse tiedosto* (#262).
- **Kirja Kuitti: Buttons Say What They Are For:** A screen reader now tells which package each button in *Paketit* belongs to, for example *Poista, Toimistotarvikkeet, 12,40 €*, and which cost of a trip a *Poista* button deletes. The question before deleting names the package too (#263).

## [0.23.6] - 2026-12-29

### Added
- **Guide for Contributors:** `CONTRIBUTING.md` tells how to report a bug, suggest a feature and send a change, and `CODE_OF_CONDUCT.md` says what behaviour is expected. Bug reports and feature requests now have forms, which remind never to post real bookkeeping data. The bug form also sends security problems to private reporting.

### Fixed
- **Names of Fields in the Desktop App:** Screen readers now name the fields of a row after their columns in *Tositesyöttö* (`F2`), invoices, and the CSV and Tappio imports. Before, they read the example text, so debit and credit were both "0,00". The delete buttons have a name too (#257).
- **Accounts Are a Table for Screen Readers:** *Tilikartta* (`F4`) is now read as a table, with a button on each row that tells which account is open. The mouse and the keyboard work as before (#258).
- **Keeping Your Place in *Tilikartta*:** The keyboard focus stays on the account when kirja reads the ledger again, and returns to it when its entries are closed (#265). In a narrow window, the entries now come into view when you open an account. Before, they appeared below the whole list, so nothing seemed to happen (#266).
- **Screen Readers Tell Which View Opened:** The menu now marks the open view, and changing it moves the focus to the heading of the new view. *Tositesyöttö* still starts in *Selite* (#259).
- **Small Gray Text Is Easier to Read:** Shortcuts, example texts, zeros in *Tilikartta*, deactivated accounts and skipped Tappio rows now have enough contrast in both themes (#260). The UI tests now check every view and dialog with the accessibility scanner axe.

## [0.23.5] - 2026-12-28

### Changed
- **New Screenshots in the README:** The pictures show kirja 0.23.3 instead of 0.10.0. In `npm run screenshots`, the update notice now takes its versions from `CHANGELOG.md`, and the CSV import picture no longer cuts its last button in half.

## [0.23.4] - 2026-12-28

### Changed
- **Rules for Contributors:** `AGENTS.md` and `ONBOARDING.md` now ask for a security check, a code review and a local CodeRabbit review before every push, and for Conventional Commits in commit messages and PR titles.

### Security
- **Pinned Build Tools:** All GitHub Actions and the image of `Dockerfile.linux` are now pinned to exact versions, so a changed tag can't get into a build. The iPhone build no longer installs `xcodegen` and `libimobiledevice`, which it didn't use.

## [0.23.3] - 2026-12-27

### Fixed
- **Partial Payments Reduce What Is Open:** A partial payment of an invoice from a bank statement now reduces the open amount in *Laskut* (`F9`), `kirja invoice pay`, `receivables` and MCP. Before, the whole invoice stayed open, so the same money could be booked twice. The invoice is paid when the parts add up to its total, and if a partial payment is reversed, its amount is open again. kirja refuses to bring a reversed payment back if the amount has been paid again (#243). This also works in ledgers you already have. If you edit the description of a partial payment in the statement import, its start *Osasuoritus/erotus Lasku #…* stays, because kirja finds the payment by it.
- **Paid Invoices Whose Sale May Be Missing:** *Tarkistus* (`F7`), `kirja check` and `check_integrity` now tell if partial payments have paid an invoice but its sale, VAT or credit note may be missing from the ledger, and what to do. The notice of invoices paid twice now also covers a partial payment besides a payment of all that was open.
- **Imported Account Codes with a Dot:** An account such as `19.10` from a Tappio file can now be renamed, deactivated and changed like the others (#244).
- **Crediting an Invoice That Was Never Booked:** A credit note for the whole of an unpaid invoice no longer books a negative sale when the sale itself is not in the ledger. If the sale is booked or waits as a draft, it is credited as before. If the ledger already has a part of the sale or of its credit, kirja says what to do first. A reversed sale can't be brought back if its invoice has been credited since and nothing of it is open. A credit note can't be dated before its invoice.
- **No Gaps Between Fiscal Years:** A new fiscal year must start the day after another one ends, or end the day before another one starts. Ledgers that already have a gap work as before.
- **Opening Balances Come Only From the Previous Year:** A fiscal year added before the existing ones no longer gets opening balances from a later year, and balances can't be carried over from a year that is not the one just before.
- **Finalizing an Invoice in a Locked Period:** kirja now refuses this before the invoice gets finalized, also when the voucher would be a draft.
- **Invoice Numbers:** An invoice number can have at most 15 digits, so that the next number and the reference number can always be made. A ledger that already has a larger number can make new invoices again. Two programs that make an invoice in the same ledger at the same time no longer get the same number.
- **Organization Name:** A ledger can't be created or saved with an empty organization name, or with one over 200 characters.

## [0.23.2] - 2026-12-27

### Fixed
- **Pääkirja for Part of a Year Starts from the Right Balance:** *Pääkirja* for a period that starts after the first day of the fiscal year now has an *Alkusaldo* row for each account that has a balance before the period, so the balances are those of *Tase* and the account view (`F4`). Before, every account started from zero. An account that has a balance but no entries in the period is now listed too. As in the account view, income and expense accounts have their sum from the start of the fiscal year. JSON has the new field `opening_balance`.
- **Amounts with Misplaced Thousands Separators Are Not Booked:** When a CSV statement has an amount such as `12,34,56`, `1.2.3` or `1 23,45`, the row is now left out with a notice. Before, kirja read it as `123456,00`, `123,00` or `123,45`. Thousands separators must make groups of three digits, as in `1 234 567,89`, `1.234.567,89` and `1,234,567.89`.
- **Typed Amounts with Misplaced Spaces:** An amount such as `1 2 3,4` is now refused. Before, it was read as `123,40`. Spaces must make groups of three digits, as in `1 234,50`.
- **CAMT.053 Entries Without an Amount or a Direction Are Listed:** An entry that has no amount, or whose debit/credit indicator is missing or wrong, is now listed among the skipped entries with the reason. Before, it was left out without a notice.
- **Unreadable Currency in CAMT.053:** An account currency with only invisible characters is no longer read as euros. The entries are listed as skipped.
- **Spaces Around Tappio Texts:** Spaces before and after a description don't count towards the limit of 1,000 characters in a `.tlk` import.
- **Lines of an Invoice:** Only a credit note can have over 1,000 lines, when the invoice it credits has.
- **Tappio Headings in Upper Case:** Accounts under headings such as `OMA PÄÄOMA` and `HENKILÖSTÖKULUT` now get the same type and group in a `.tlk` import as under *Oma pääoma* and *Henkilöstökulut*. Ledgers that are already imported don't change.
- **Zero in the CSV of Your Own Report:** Zero is now `0,00` like the other amounts, not `0`.
- **Upper and Lower Case Ä, Ö and Å:** The MCP searches of vouchers and accounts and the keyword rules of statement imports now find `sähkölasku` with `SÄHKÖ` too.
- **MCP Voucher Lines:** `vat_rate` must be between 0 and 100, as in `compute_vat`. The amounts in the responses have two decimals, like the stored ones.
- **MCP Batches Get an Answer:** The MCP server answers the requests of a batch (at most 50 messages) in one list, and an invalid message with the error `-32600`. Notifications don't get an answer. Before, it did not answer, and the client could wait for ever.
- **Ledger in a Write-Protected Folder:** The error now says that the folder or the file is write-protected and what to do. kirja can't read a ledger in such a folder.

## [0.23.1] - 2026-12-27

### Changed
- **Limits for Voucher Texts and Lines:** The description of a new voucher or draft and of its lines can be at most 1,000 characters, the reference 200 and the notes of a draft 20,000. A voucher can have at most 10,000 lines. Vouchers saved earlier stay as they are, and they can still be reported, corrected and carried forward.
  - Longer texts in a bank statement or a Tappio file are shortened when they are imported, and a Tappio import tells which vouchers have them.
  - Line breaks and control characters in the texts of a bank statement become spaces.
- **Bank Statements in Pages over MCP:** `preview_csv_statement` and `preview_camt053` return 100 rows at a time. `limit` (at most 500) and `offset` choose the rows, and the counts are always for the whole statement.
- **Files That MCP Tools Read:** Tools that read files from `--allow-dir` don't read ledger files.
- **Limits for Invoices and Customers:** An invoice can have at most 1,000 lines. The description of a line can be at most 1,000 characters, its unit 100, the notes 20,000, and names, addresses and other details 1,000. The same goes for the details of a customer.
- **Account Codes in Tappio Files:** A Tappio file is imported only if its account codes have at most 16 letters (a–z), digits, hyphens, underscores or dots.

### Fixed
- **Lines of a Saved Voucher:** The ledger file itself now makes sure that lines can't be added to a saved voucher, and *Tarkistus* (`F7`) and `kirja check` tell if lines have been added afterwards. For vouchers saved with an earlier version they can't always tell. The ledger file is upgraded (schema v17) when it is opened, and earlier versions of kirja can't open it after that.
- **Receipt File Names:** Names with control characters, or characters that turn the direction of the text, are refused also when the receipt is read from a path.
- **Receipts over MCP:** Receipt data that is not valid base64 gives an error message whatever characters it has.

## [0.23.0] - 2026-12-27

### Added
- **Change a Package Before Sharing It:** In *Kirja Kuitti*, a package in *Paketit* that has not been shared has a new button *Muokkaa*. It opens the purchase or trip in the form with its details and receipts, so you can fix a typo or add a missing receipt without entering everything again. The saved package stays as it was until you save the changes, and *Peruuta muokkaus* discards them.
  - Save or empty an unfinished purchase or trip before you open a package.
  - While a package is being edited, it can't be shared or deleted.
  - A shared package can't be changed, because kirja imports the same package only once. This is also so if the app closed while the share sheet was open or sharing failed: a copy may have been sent. Such a package says *Jakaminen jäi kesken*.
  - A package can't be opened while a camera photo is waiting to be added, because the photo would end up in the wrong package.

## [0.22.0] - 2026-12-27

### Added
- **Travel Claims (*Matkalasku*):** *Matkalasku…* in *Tositesyöttö* (`F2`, `Alt+M`) makes a travel claim for a work trip in Finland. You enter the trip, the kilometres driven with your own car, the free meals and what the traveller paid. kirja calculates the kilometre allowance, the addition for passengers and the per diems with the tax-exempt amounts that the Tax Administration has decided for 2026 and 2027, and shows them while you type. Saving makes a draft (`F8`) with the claim as a PDF and the receipts attached, and you approve it as usual.
  - The allowances go to 7810, tickets, accommodation and other costs to 7800 with its VAT code, and the debt to the traveller to 2960. You can change the accounts and VAT codes. The other charts don't have these accounts, so choose the accounts there.
  - You choose whether to claim per diems. kirja does not measure distances or decide if an allowance is tax-exempt.
  - Trips over the New Year need two claims for the kilometres. The per diem of a travel day that is in both years is not calculated, because the decisions don't say which year's amount it has.
- **Trips on the Phone:** *Kirja Kuitti* now records work trips too. Choose *Matka* and enter the trip, the kilometres, the free meals and what you paid, with photos of the receipts if there are any. The phone shows no euro amounts for the allowances: kirja calculates them when you import the package in *Luonnokset* (`F8`) or with `kirja draft import-capture`. The trip becomes the same draft as *Matkalasku…* makes, with the PDF, the receipts and the posting lines. Check the VAT codes of the costs against the receipts. If kirja can't calculate or book something, the draft tells why in its notes, keeps the receipts, and can't be approved until you add the lines. Receipt packages with a trip have format version 2, which earlier versions of kirja refuse, so update kirja on the computer first. Packages with a purchase are as before.

### Fixed
- **Phone Pages Stay Below the Clock:** When you scroll a page in *Kirja Kuitti*, its text no longer shows behind the clock and icons of the status bar.

## [0.21.0] - 2026-12-27

### Added
- **Your Own Reports:** *Raportit* (`F5`) has a new button *Uusi oma raportti*. You name the rows and choose what each one adds up: accounts and ranges (`3000-3999, 4100`), the net amounts or the VAT of VAT codes, or rows above it. The sign of a row can be turned. The template is saved in the `.kirja` file, and the report can be made for any period within a fiscal year, with a comparison period from any year next to it, as PDF, CSV, JSON or TXT.
  - Amounts and signs are those of *tuloslaskelma*, *tase* and *ALV-laskelma*: income is positive and costs negative, and balance sheet accounts show their balance at the end of the period.
  - The preview tells if a row has an account or VAT code that doesn't exist, if an account is on several rows, and if an income or expense account with bookings is on no row.
  - A template can be exported to a file and imported to another ledger, in the *Lisää* menu or with `kirja report-template`, which also lists and deletes them. `kirja report --template` makes the report, with `--compare-start` and `--compare-end` for the comparison period.
  - MCP: `list_report_templates` and `run_report_template` work in every mode. `save_report_template` needs a mode that can make drafts, and `export_report_template` also `--allow-dir`.
  - Templates only read the bookkeeping, and the statutory reports are as before. The ledger file is upgraded (schema v16) when it is opened, and earlier versions of kirja can't open it after that.

### Fixed
- **No More -0,00 in the Opening Balances:** *Tilinavauksen erotus* in *Tarkistus* (`F7`) showed the opened balance of an asset account as `-0,00` when the account had no opening balance.

## [0.20.0] - 2026-12-27

### Added
- **The Check Lists Invoices Paid Twice:** *Tarkistus* (`F7`), `kirja check` and the MCP tool `check_integrity` list invoices that have more than one valid payment voucher, with the numbers and dates of the vouchers, so that you can reverse the extra one. Reversed payments don't count. This is a notice, in JSON in `warnings` as `invoice_paid_twice`, and the check still passes. Partial payments booked from a bank statement are not counted as payments of the invoice, so they are not listed.
- **Date the Sales Voucher by the Delivery Date:** When you finalize an invoice whose delivery date is in an earlier fiscal year, for example work done in December and invoiced in January, *Laskutus* (`F9`) offers to date the sales voucher by the delivery date. Sales that are not invoiced when the fiscal year ends, and their VAT, belong to the ended year (AVL 136 §). The offer comes only if that fiscal year and its VAT period are open and no later fiscal year is locked, and not for goods sold to other EU countries, which have their own rule (AVL 138 a §). The invoice date is still the default, and the date of the invoice does not change. Don't choose this with cash-basis VAT: *Vain lasku* makes no voucher and has no offer. The same choice is `--by-delivery-date` in `kirja invoice finalize` and `by_delivery_date` in the MCP tool `finalize_invoice`, which takes the delivery date so that the choice is for the date you saw.

### Fixed
- **Two Programs Can Open a New Ledger at Once:** Opening a ledger for the first time after a Tappio import in two programs at the same moment, such as the desktop app and the MCP server, could fail with "database is locked". One of them now waits for the other.
- **An Invoice Goes to the Payment That Is Left:** When a bank statement has two payments with the reference and amount of the same invoice, and you remove the one that is matched to it in *Tuonti* (`F6`), the other one now pays the invoice. Before, it stayed on the account of unclassified rows, and the invoice stayed open. A row that you have edited stays as it is. The MCP previews name the matched row in `same_payment_as`.

## [0.19.0] - 2026-12-27

### Added
- **The Check Lists Sales Whose Voucher Draft Was Deleted:** *Tarkistus* (`F7`), `kirja check` and the MCP tool `check_integrity` list finalized invoices and credit notes that are not booked because their voucher draft was deleted, with the number, date, amount and what to do. This is a notice, in JSON in `warnings` as `invoice_draft_deleted`, and the check still passes. Invoices finalized without a voucher are not listed, and neither are drafts deleted with an earlier version. kirja can't tell if you have booked the sale by hand: the invoice leaves the list when you then mark it as paid without a payment voucher, and so do its credit notes.

### Changed
- **CSV Statements Book Invoice Payments Like CAMT.053:** When a CSV row pays an open invoice, *Tuonti* (`F6`) and `kirja import-csv` book it with the same lines as *Kirjaa maksu* in *Laskutus* (`F9`), also when the invoice has several VAT rates, accounts or VAT codes, or a credit note. Before, such rows had to be recorded in *Laskutus*. The lines are shown under *Muokkaa*, in the dry run of `kirja import-csv` and in the MCP tool `preview_csv_statement` as `matched_invoice_lines`. If you change the account, amount or lines of the row, yours are booked. `settle_in_invoicing` is no longer in the MCP preview.
- **CAMT.053 Statements Are Reviewed in a Table:** *Tuonti* (`F6`) shows a CAMT.053 statement in the same table as a CSV statement. You can change accounts, descriptions and lines and remove rows before booking. Before, the preview was raw data, and the statement was booked as it was. Nothing is booked if the file or the matching invoices and payroll have changed since the preview, or if another program changes the ledger at the same moment. The result of booking a statement is a message instead of raw data.
- **Statement Previews Mark What Can't Be Booked:** A bank transaction that the ledger would refuse, for example because its date is in a locked period or its account doesn't exist, is marked with the reason in *Tuonti* (`F6`), in the dry runs of `kirja import-csv` and `kirja import-camt`, and in the MCP previews as `blocked`. Before, you found out only when booking, one transaction at a time. Fix the cause, change the row or remove it. A statement is still booked all or nothing: `--commit` refuses it and lists all such transactions.
- **Unclassified CSV Rows Go to 2990 *Selvittelytili*:** *Tuonti* (`F6`) suggests account 2990 for the rows of a CSV statement, as it already does for CAMT.053. Before, it suggested sales and purchases (3000 and 4000), so a row that nobody checked was booked as income or an expense. The review table counts the rows that are still on 2990. You can choose other accounts as before.
- **Statement Rows Go to the Fiscal Year of Their Date:** Each transaction of a CSV or CAMT.053 statement is booked in the open fiscal year of its own date, in *Tuonti* (`F6`), `kirja import-csv` and `kirja import-camt`, and suggested so by the MCP previews. A statement can now cover the turn of the year. Before, all rows went to one year, so a December statement was refused once the next year was open. A row whose year is locked or missing is marked in the preview. `--fy` still books everything in that year.
- **Ledger Errors in Finnish:** Errors about the ledger file, such as a missing fiscal year, an unknown voucher series, a finalized invoice or a changed draft, are now in Finnish and say what to do, like validation errors. The same goes for damaged receipt packages (`.kuitti`) and failed reports. The desktop app, the CLI and the MCP server show the same texts. Exit statuses and the names in JSON output are as before, but a script that looks for the English texts must be changed.
- **Import Messages in Finnish:** The messages of the CSV, CAMT.053 and Tappio imports are in Finnish, also the reasons for skipped rows, for example `rivi 4: päivä puuttuu`. The reasons are in the `skipped_rows` and `skipped_entries` of the MCP server and in the output of `kirja import-csv` and `kirja import-camt` too. When a row can't be booked, the message has one full stop instead of two and says that nothing was booked.
- **Problems Found by the Check in Finnish:** *Tarkistus* (`F7`) shows the problems it finds as a list in Finnish instead of JSON in English. `kirja check`, the MCP tool `check_integrity` and `tarkistusraportti.json` in the audit package have the same Finnish texts in `message`. The codes in `check` are as before.

### Fixed
- **Locking Asks for the Fiscal Year:** `kirja lock-period` without `--fy` locked the latest fiscal year, and a lock can't be undone. When several fiscal years are open, it now refuses and lists them with their IDs. `kirja draft commit --all` does the same, because it booked only the drafts of the latest year. **Scripts:** both commands now need `--fy` when several fiscal years are open. With one open year they work as before.
- **The Fiscal Year Follows the Date:** `kirja voucher add`, `draft add`, `invoice create` and `lock-vat`, and the MCP tools for new vouchers, drafts and invoice drafts, use the fiscal year of the given date when none is chosen. Before, they used the latest open year, so an entry for the earlier year was refused, or its draft could not be booked. In the MCP server, a draft that gets a new date also moves to its year. **Scripts:** a chosen `--fy` or `fiscal_year_id` that doesn't have the date is now refused also for drafts, which used to be saved and could not be booked.
- **Vouchers Are Found by the Listed ID or the Number:** `kirja voucher reverse`, `voucher pdf`, `receipt attach` and `receipt list` accept the short ID that `kirja voucher list` shows, and the voucher number, such as `MU-0004`. Before, only the full ID worked, and the list did not show it. Voucher numbers start again every fiscal year, so if a number fits several vouchers, nothing is done and they are listed with their full IDs. **Scripts:** the list looks the same and full IDs work as before. `kirja receipt list` now fails if there is no such voucher, instead of showing an empty list.
- **Reports Refuse an Impossible Period:** A report period that ends before it starts, or is not within the fiscal year, gives an error instead of an empty report. An empty *ALV-laskelma* was easy to mistake for a period with nothing to report. This covers all reports and their files in *Raportit* (`F5`), the account view (`F4`), `kirja report` and the MCP tools. **Scripts:** `kirja report` with such `--start` or `--end` dates now fails, also when only a part of the period is outside the fiscal year.
- **Plain Values in the Output of the CLI:** `kirja import-camt`, `lock-period` and `import-csv --inspect` no longer print internal notation such as `Some("…")`. The suggested columns of a CSV file are shown as options that can be copied to the import. The help of `report`, `voucher list`, `export-audit` and `import-camt` names the fiscal year that is used by default. A column number in the options now always means the place of the column, also when a header is a number. **Scripts:** the first line of `import-camt`, the line *Suggested mapping* and the time that `lock-period` prints have a new format, for example `CAMT.053 Statement S1 | IBAN: FI21…` and `at 2026-12-26T15:41:52Z`.
- **Local Date in the Release Notes:** `scripts/release.sh` dates a release by the local date and not by UTC, so one prepared just after midnight no longer gets yesterday's date. The *Cut Release PR* workflow uses Finnish time.
- **Alt+N and Alt+B on a Mac:** The shortcuts for a new line and for balancing the difference now work on a Mac, where Option turns the letters into other characters, also when editing the lines of a bank statement or Tappio event. The letter shortcuts, `Alt+V` and `Ctrl+O` included, follow the typed letter, so they also work on layouts such as Dvorak, and the place of the key if no letter from A to Z is typed.
- **A Missing Account Is Not Replaced by 1910:** If the bank account was blank in *Kirjaa maksu* (`F9`), the payment was booked to 1910 without a word. The window now says that it is missing, and nothing is booked. The same goes for the accounts of an invoice and of bank statements (`F6`), the MCP tools for invoices and statements, `kirja import-csv`, `kirja import-camt` and `kirja new-period`. **Scripts:** `kirja invoice pay --bank-account ""` and `kirja new-period --retained-earnings ""` now fail, and so do MCP calls with a blank account. Leave the option out to use the default.
- **An Unknown Fiscal Year Is Refused:** Every command of `kirja` that takes `--fy`, and `new-period --from-fy`, now gives an error if there is no such fiscal year, and lists the years with their IDs. Before, `kirja voucher list`, `draft list` and `invoice list` showed an empty list, and `draft commit --all` said that there were no drafts. **Scripts:** these commands, and `invoice receivables`, now fail with an unknown or empty `--fy`.
- **The MCP Server Refuses an Impossible Period for Vouchers:** `list_vouchers` gives an error if the period ends before it starts or is not within the fiscal year, as reports do. Before, the list was empty, and an assistant could say that there are no vouchers.
- **No Old Report After an Error:** If a report can't be shown in *Raportit* (`F5`), for example because of its dates, the previous report is cleared from the screen, so it can't be taken for the new one. A slow answer to an earlier request no longer replaces a newer report either.
- **A Blank Price or Quantity on an Invoice Line:** *Laskutus* (`F9`) now says which one is missing when you save the invoice. Before, a blank price was saved as 0 € and a blank quantity as 1.
- **CSV Payments Keep the VAT Code of the Invoice:** In the desktop app, a CSV row that paid an invoice got its VAT code from the VAT rate, which could be another code than on the invoice, or be refused if two codes had the same rate. The code of the invoice is now kept unless you change the rate.
- **Partial Payment of a Reversed Sale:** When a bank transaction has the reference of an invoice but another amount, it was booked against receivables also if the sales voucher of the invoice had been reversed. The preview now marks such a payment and booking refuses it, as for a payment of the right amount. Restore the sale first, or choose another account. The same goes for a payment of the right amount whose amount you change in the table.
- **Payments of Sales Booked by Hand Can Be Restored:** Bringing back a reversed payment, by reversing its reversal, was refused if the payment was booked against receivables and the invoice had no sales voucher, also when you had booked the sale by hand. It is now refused only if the voucher draft of the invoice was deleted after the payment. For invoices finalized before this version kirja can't tell, so those are refused as before, unless the payment itself booked the whole sale.
- **The Report Is Cleared When the Year or Ledger Changes:** *Raportit* (`F5`) no longer keeps the report of the earlier fiscal year or ledger on the screen after you choose another one.
- **Pressing Save Twice Saves Once:** Pressing the button that saves a voucher as a draft twice quickly in *Tositesyöttö* (`F2`) no longer makes two drafts, and the voucher can't be booked while it is being saved. The same goes for a new invoice or customer in *Laskutus* (`F9`).
- **A Voucher in *Tositesyöttö* Keeps Its Lines:** The lines of a voucher that is open in `F2` are no longer emptied when you book a correcting voucher, attach a receipt to a booked voucher or import a Tappio file. A draft open for editing also keeps them when the fiscal year changes. Before, saving such a draft again could have lost its lines.
- **A Statement Stays With Its Ledger:** If another ledger is opened while a bank statement is being read or checked in *Tuonti* (`F6`), nothing is shown or booked in the other ledger, and it stays on the screen. What is booked is what was in the table when you pressed the button.
- **A New Statement Stays on the Screen:** If you preview another bank statement in *Tuonti* (`F6`) while the previous one is still being booked, it no longer disappears. A slow answer to an earlier preview no longer replaces a newer one. Booking a statement no longer empties the lines of a voucher that is open in *Tositesyöttö* (`F2`) either.
- **An Invoice, Customer or Account Opened During a Save Stays Open:** If you open another invoice or customer in *Laskutus* (`F9`), or another account in *Tilikartta* (`F4`), while the previous one is still being saved, it no longer closes when the save finishes.
- **The Name of a Locked Fiscal Year:** When a voucher can't be booked because its fiscal year is locked, the message has the name of the year, such as 2026, instead of its internal ID. The message about a receipt that has changed in the file has the name of the receipt.
- **No VAT Warning for Late Fees:** Paying VAT together with a larger late fee, or getting it back with larger interest, no longer gives the warning that VAT has no VAT code. This needs a cost or income account that has no default VAT code with VAT. If the account has no default code at all, the warning still comes when the VAT is exactly that of a VAT rate. Purchases, sales and refunds still give it.
- **Accounts Such as *Myyntialv* Are VAT Accounts:** kirja now recognizes a VAT account also by a name that ends with *alv* or has *arvonlisä* in it, such as *Myyntialv*, *Ostoalv* or *Myyntiarvonlisävero*. VAT booked there without a VAT code now gives a warning. Names such as *Palvelumaksuvelat* still don't match, and the VAT of sales is never booked to an account of purchase VAT only because of its name.
- **A VAT Code That Is No Longer in Use:** *Kirjaa maksu* in *Laskutus* (`F9`), `kirja invoice pay` and the MCP server no longer refuse the payment of an unbooked invoice whose VAT code has been taken out of use. The payment gets the code in use for the same rate, as in bank statements.

## [0.18.0] - 2026-12-27

### Added
- **VAT Codes for the Whole VAT Return:** Every amount that the VAT return asks for now has a VAT code. Before, `EU-OSTO255` and `ALV0` put several of them together, and the rest had no code.
  - Purchases with reverse charge: EU services (`EU-PALV255`, `EU-PALV135`, `EU-PALV10`), EU goods (`EU-TAV255`, `EU-TAV135`, `EU-TAV10`), services from outside the EU (`ULKO-PALV255`, `ULKO-PALV135`, `ULKO-PALV10`), construction services (`RAK255`) and scrap metal (`ROMU255`).
  - Goods imported from outside the EU: `TUONTI255`, `TUONTI135` and `TUONTI10`.
  - Tax-exempt goods, whose amount is reported without tax: `EU-TAVOSTO0` and `TUONTI0`.
  - Sales: EU services (`EU-PALV0`), EU goods (`EU-TAV0`), and construction services (`RAK0`) and scrap metal (`ROMU0`) with reverse charge.
  - Existing ledgers get the codes. A code of your own with the same name stays as it is.
- **OmaVero Fields in the *ALV-laskelma*:** The report lists the amounts by the field names of the VAT return in OmaVero, also in the JSON output as `vat_return`. The tax on services from outside the EU is in the tax on domestic sales, as OmaVero wants it, and in `total_sales_vat`. Sales with `ALV0` on an *EU-palvelumyynti* account are counted as services to other EU countries. Vouchers that are already booked keep their codes: the report says when `EU-OSTO255` or `ALV0` has amounts that you may have to divide by hand.
- **Accounts for the New VAT Codes:** The company chart has accounts for EU goods sold (3310), construction services sold (3320) and bought (4170), scrap metal sold (3330) and bought (4180), EU services (4110) and EU goods (4120) bought, and services (4130) and goods (4140) bought from outside the EU. The tax base of an import comes from the customs decision and is not the purchase price, so it is booked separately: the base to 4150 with a `TUONTI` code, and the same amount to 4160 without a code. The two cancel each other out, so costs and the result don't change. Existing ledgers with the company chart get the accounts too. Your own accounts are not changed: a new account whose number is taken gets the next free one, and account 4100 stays. Only an unchanged account 3300 now suggests `EU-PALV0`.
- **The Reason for 0 % VAT on Invoices:** `EU-TAV0` lines get the text *ALV 0 % yhteisömyynti*, *VAT 0 % Intra-Community supply* or *Moms 0 % gemenskapsintern försäljning* in the language of the invoice, in the PDF and Finvoice files. Before, you had to write it in *Lisätiedot laskulle*. `RAK0` and `ROMU0` lines get the reverse charge text with section 8 c or 8 d of the VAT Act. `EU-PALV0` gives the reverse charge text whatever the account, and other 0 % codes follow the account as before. If the additional information or the invoice footer already has the text, it is not repeated, but on an invoice with different kinds of sales each line still tells its reason. An invoice with goods to another EU country can be finalized only with the buyer's VAT number from another EU country or Northern Ireland, and a country other than Finland. Construction services and scrap metal need the buyer's Finnish business ID or VAT number; for construction services a foreign VAT number is also accepted. Drafts from earlier versions open as before. Finalized invoices are not changed. Finvoice files mark `EU-TAV0` lines as sales of goods to another EU country.
- **VAT Help in Voucher Entry:** *Tositesyöttö* (`F2`) fills in the default VAT code of the account, unless you have chosen a code. If the default rate was not in force on the date, it uses the code of the rate that was. *Erota ALV* (`Alt+V`) takes the VAT out of a total and adds its line on the VAT account, and *Lisää ALV* (`Alt+Shift+V`) adds the VAT line to a net amount. Reverse charge purchases get both lines, the tax and the deduction. The new field *ALV €* shows the VAT of each line for the *ALV-laskelma*, and the amount can be changed to that of the receipt. Everything filled in can be changed or cleared, for example the code of a private purchase. Nothing is suggested if the organization is not registered for VAT.

### Changed
- **Travel Tickets and Allowances:** Passenger transport and accommodation have had 13,5 % VAT since 1 January 2026, but the travel account 7800 of the company chart suggested 10 % (`OSTO10`). New ledgers now have 7800 *Matkaliput ja majoitus* with `OSTO135`, and 7810 *Päivärahat ja kilometrikorvaukset* without a VAT code. Existing ledgers keep the one account *Matkakulut ja päivärahat*, which now suggests `OSTO135` if you haven't changed its name or code. Allowances have no VAT, so leave the code out of them. The other charts have no such account.
- **0 % Invoice Lines Need a VAT Code:** A new invoice line with 0 % VAT must have a VAT code for sales, such as `ALV0`, `EU-PALV0`, `EU-TAV0`, `RAK0` or `VEROTON`. The rate alone can't tell which one is right, so *Laskutus* (`F9`), `kirja invoice create` and the MCP server ask for it and list the codes with their descriptions. Before, such a sale was missing from the 0 % rows of the *ALV-laskelma*. If you are not registered for VAT, nothing changes. A draft from an earlier version opens as before, but needs a code before it is saved or finalized. Finalized invoices are not changed, and can still be credited and paid.

### Fixed
- **Reverse Charge Tax Is Deducted Only as Far as You Book It:** The *ALV-laskelma* deducted the tax on every reverse charge purchase in full, also when the purchase gives no right to deduct, for example for VAT-exempt sales, entertainment or private use. The report now deducts what the voucher posts to the VAT receivable account (1763).
  - **Check what you have filed:** If you booked reverse charge purchases without the deduction, or with a part of it, in 0.17 or earlier, the report showed too little VAT to pay. Open the *ALV-laskelma* of those periods again and compare it with what you filed in OmaVero. The amount saved for a locked VAT period never changes, but its report has a note if the two differ.
  - To book a purchase without a deduction, use *Lisää ALV* in *Tositesyöttö* (`F2`) and change the account of the 1763 line to the cost account. For a partial deduction, split that line. kirja tells before booking how much is deducted, in case you left it out by mistake, and a note in the report has the amount that isn't.
  - Vouchers that post both the tax and its deduction, and those with only a VAT code and no VAT lines, are reported as before. A correction changes the deduction on its own date, so the report of an earlier period stays.
- **CSV Import Refuses VAT Rates Without a VAT Code:** A mistyped rate, such as 25 instead of 25,5, was booked to the VAT account but left out of the *ALV-laskelma*. The desktop app, `kirja import-csv` and the MCP preview now refuse a rate that no VAT code has before anything is booked, and list the rates that can be used. Vouchers that are already booked are not changed. If the invoice that a payment matches has a VAT code that is no longer in use, the payment gets the code in use for the same rate instead of being refused.
- **Every Invoice Line With VAT Has a VAT Code:** VAT on an invoice line that had a rate but no VAT code was missing from the *ALV-laskelma*, and a line could have a rate that is not the rate of its code. `kirja invoice create`, the MCP server and the desktop app now choose the sales code from the rate, and refuse a rate that has no code or does not match its code. A draft from an earlier version gets the missing code when it is saved or finalized, or is refused with a list of the rates that can be used. The editor in *Laskutus* (`F9`) shows the rate of such a line as it was saved. Finalized invoices are not changed, and crediting them uses the VAT they were made with. When the payment of an unbooked invoice is booked, sales without a code now get it.
- **Warning When the VAT Doesn't Match:** Before a voucher is booked, kirja warns if the VAT amount of a line doesn't match the rate of its VAT code, or if the VAT codes don't match what the voucher posts to the VAT accounts. Before, such a voucher was booked without a word, and the *ALV-laskelma* differed from the ledger. *Tositesyöttö* (`F2`), approving in *Luonnokset & MCP* (`F8`) and edited lines in the CSV import (`F6`) ask whether to book anyway, because a differing voucher can be right. `kirja voucher add` and `kirja draft commit` show the warning and ask only in a terminal: scripts go on as before, and the new `--yes` skips the question. `kirja draft commit --all` books nothing if another program has changed the drafts since they were checked. MCP tools return `vat_warnings`. Rounding of a cent for each line gives no warning, and neither do reversals, VAT settlements or opening balances.
- **The Integrity Check Compares the VAT Report With the VAT Accounts:** *Tarkistus* (`F7`), `kirja check` and the MCP tool `check_integrity` name the months and vouchers where the *ALV-laskelma* and the VAT accounts differ. This is a warning, in JSON as `warnings`: the check still passes, and old ledgers work as before. Vouchers that have been corrected, and those imported from Tappio, are left out.
- **Warning When a VAT Rate Was Not in Force:** 14 % in 2026, 13,5 % in 2025 and the change from 24 % to 25,5 % on 1 September 2024 are noticed before booking. The warning comes where the VAT warnings above do, and also for all rows of a CSV import (`F6`, `kirja import-csv`, the MCP preview) and when an invoice is finalized (`F9`, `kirja invoice finalize`, the MCP server). Vouchers use their date. Invoices use the delivery date, or the invoice date if there is none, so a late invoice for goods delivered last year gives no warning. Credit notes, reversals and other corrections that use the rate of the original give none either. Nothing is refused.
- **Warning When VAT Has No VAT Code:** A sale, purchase or refund with VAT on a VAT account but no VAT code on any line was booked without a warning and was missing from the *ALV-laskelma*. The VAT warnings and the integrity check above now cover it too, also for machinery, other fixed assets and stock that are booked straight to the balance sheet, and for VAT accounts of your own that no VAT code uses. VAT settlements, opening balances, corrections and vouchers from Tappio give no warning.
- **Drafts Keep Their VAT Amounts:** Opening a draft in *Tositesyöttö* (`F2`) and saving it no longer changes a VAT amount that the draft gave, for example on a partly deductible purchase. If you change the amount or the VAT code of the line, the VAT is calculated again and the field shows what it was.
- **A VAT Period Is Locked With the Right Amount:** The VAT to pay that is saved when a VAT period is locked is now calculated in the same step as the lock. Before, a voucher that another program booked at that moment could be missing from it, and a lock can't be undone. *Lukitse ALV-kausi* (`F7`) shows the VAT to pay before you confirm. If it has changed by then, nothing is locked and you are asked to check it.
- **No Payment Voucher Without the Sale:** If the sales voucher of an invoice has been reversed, *Kirjaa maksu*, `kirja invoice pay`, the MCP server and bank statements no longer book its payment. Before, the payment was booked against receivables, and the sale and its VAT were missing from the books without a warning. kirja now names the reversed voucher and says what to do: restore the sale, or if you have booked it by hand, book the payment by hand too and mark the invoice as paid without a voucher.
- **A Sale Booked to the Bank Account Is Not Booked Twice:** If the receivable account of a booked invoice is the same account as the bank account of the payment, such as 1910, the payment booked its sales and VAT again. kirja now refuses and asks to mark the invoice as paid without a voucher. This also covers bank statements.
- **The Voucher Draft of a Paid Invoice Is Kept:** The voucher draft of an invoice or credit note in *Luonnokset* (`F8`) can't be deleted after a payment that was booked as if the draft were in the books. Before, receivables stayed too high or too low without a warning. Approve the draft, or reverse the payment first. In other cases kirja tells what deleting such a draft means: the desktop app asks first, and `kirja draft delete` and the MCP server say it afterwards.
- **Payments Are Not Restored Without Their Sale or Credit Note:** Bringing back a reversed payment, by reversing its reversal, is refused if the sales voucher of the invoice has been reversed too: restore the sale first, and then the payment. If the sale was only a draft that has been deleted since, record the payment again in *Laskutus* (`F9`), which also books the sale. It is also refused if the payment was only for what a credit note left open and the credit note has no voucher, for example in a payment made before 0.17.0: record the payment again in *Laskutus* (`F9`), which also books the credit note. Before, receivables, sales and VAT were wrong afterwards.
- **Refused Payments Say Why:** When a payment can't be recorded in *Laskutus* (`F9`), the reason is shown in the *Kirjaa maksu* window instead of behind it, also when the date is invalid.
- **VAT Isn't Posted to a "Palvelu…" Account:** In a ledger without an active account 2939 or 2930, kirja could take a liability account such as *Palvelumaksuvelat* for the VAT account, because its name has the letters *alv*. Now only a word that begins with *alv* or *arvonlisä* counts. If no account fits, the voucher is not booked. The receipt app no longer mistakes a total row such as *Palvelut yhteensä* for a VAT row.
- **Finvoice Files Mark Your Own 0 % VAT Codes Correctly:** A 0 % VAT code of your own that has the letters `EU` or `RC` in its name, such as `NEUVONTA0`, was marked as reverse charge in the Finvoice file. Now only the VAT codes for reverse charge, and lines that were stored as reverse charge when the invoice was finalized, are marked so.

## [0.17.0] - 2026-12-26

### Fixed
- **Credit Notes Can't Exceed the Invoice:** The finalized credit notes of an invoice together never exceed its total, nor its net amount or VAT at any VAT rate. The desktop app, `kirja invoice finalize` and the MCP server refuse to finalize a larger credit note and tell how much can still be credited. Nothing is booked, and the draft stays so that it can be corrected or deleted. *Hyvitä* in *Laskutus* (`F9`) and `kirja invoice credit` say if the invoice already has a credit note draft. Ledgers with too large credits work as before. An invoice draft that another program changes or finalizes at the same moment is not finalized a second time.
- **A Partial Credit Note Leaves the Rest Open:** An invoice is *Hyvitetty* only when its finalized credit notes cover all of it. Until then it stays open for what is left, or paid if it was paid, and can be credited further. Open receivables, aging, *Kirjaa maksu*, the payment voucher and the matching of CSV and CAMT.053 payments use the open amount in the desktop app, the CLI and the MCP server, so a payment of the original total no longer matches exactly. A credit note counts once it is finalized, also if it is not booked or is dated later. *Laskutus* (`F9`) and `kirja invoice list` show the open amount, and the JSON output has it in `open_gross` and the credited amount in `credited_gross`. The total of paid invoices is now what is left after their credit notes. If an unpaid invoice is not booked, its payment voucher deducts the credit notes from sales and VAT, also one whose own voucher has been reversed. Nothing is booked if the open amount has changed since it was shown or the statement was read.
- **Invoices Marked as Credited Too Early Are Open Again:** After the update, an unpaid invoice that an earlier version marked *Hyvitetty* after a partial credit is shown as open for the rest. No finalized data is changed. If the rest has already been paid and booked by hand, use *Kirjaa maksu* without the voucher to mark it as paid.
- **The Last Credit Note Matches to the Cent:** VAT is rounded on every line, so crediting an invoice in parts could leave a cent open or make the last credit note a cent too large. The VAT of a credit note is now at most what is left of the invoice's VAT, and the last one gets exactly the rest. *Hyvitä* and `kirja invoice credit` suggest the lines that have not been credited yet.
- **Reversing a Payment Opens the Invoice Again:** When the voucher that paid an invoice is fully reversed, also in a later fiscal year, the invoice is open again: it is in open receivables, is matched to bank statement payments and can be paid again with *Kirjaa maksu*, `kirja invoice pay` or over MCP. If its credit notes cover all of it, it is *Hyvitetty*. Reversing the reversal makes it paid again, but this is refused if the invoice has been paid again meanwhile, because the ledger would then have two payments. *Korjaa* in *Päiväkirja* (`F3`), `kirja voucher reverse` and the MCP server tell which invoices change. Every payment is kept, and the JSON output lists them in `payments`. Partial corrections don't open an invoice, and one marked paid without a voucher stays paid. In existing ledgers, invoices whose payment has already been reversed are open after the update; if one has been paid since and booked by hand, use *Kirjaa maksu* without the voucher.
- **Skipping a Payment Booked After the Preview:** If a CSV payment (`F6`) starts to look booked after the preview and the user chooses to book only the new ones, nothing is booked and a new preview is needed. Before, the payment left out could hold the invoice or payroll match of another one, which was then booked to the wrong account.
- **Unpaid Invoices of Other Fiscal Years Stay Visible:** *Laskutus* (`F9`) lists open and overdue invoices and unfinished drafts of all fiscal years, also when an earlier year is active, and marks those of other years with the year. Before, unpaid invoices disappeared from the list and the totals when a new fiscal year was opened. *Avoimet saatavat*, *Erääntyneet* and the aging cover all years, as they do in `kirja invoice receivables` and the MCP server when no year is given. Paid and credited invoices and *Maksettu yhteensä* are still those of the active year. When a year is given, `kirja invoice receivables --fy` and the MCP tool `get_receivables_summary` tell how much is open in other years, in JSON as `excluded_open_count` and `excluded_open_gross`.
- **Last Year's Invoices Are Credited and Paid in the Right Year:** A credit note belongs to the fiscal year of its date. Before, it was put in the year of the invoice, so a credit note dated in the new year could not be booked. When an invoice draft is saved in *Laskutus*, its year also follows its date. *Kirjaa maksu* suggests today if any fiscal year open for bookings has it, and the app names the year when a booking goes to another year than the active one.
- **Delivery Date on Invoices:** The invoice form in *Laskutus* (`F9`) has *Toimituspäivä*, the day the goods were delivered or the service was completed. It follows the invoice date until it is changed. Before, the app always printed the invoice date, and saving a draft or credit note replaced the date it had. If the exact day is not known, the field can be left empty and the month or period written in *Lisätiedot laskulle*. `kirja invoice create` has the new `--delivery-date`, and the MCP server uses the invoice date when none is given. Finvoice files now include the delivery date. When it is in another fiscal year than the invoice, *Viimeistele*, the CLI and the MCP server ask to check which fiscal year and VAT period the sale belongs to. The sales voucher is still dated by the invoice date.
- **Buyer's Country and VAT Number on Invoices:** Customers and invoices in *Laskutus* (`F9`) have *Maa* and *ALV-tunnus*. Before, the app always saved Finland as the country. The PDF prints the VAT number and, for foreign buyers, the country in the language of the invoice. Finvoice files have both. The format of a VAT number is checked for each EU country, Greece (`EL`) and Northern Ireland (`XI`) included, but not whether it is valid: check that in the EU's VIES service. New in the CLI are `contact add --vat-id`, `contact update --vat-id` and `invoice create --buyer-vat-id`, and in the MCP server `vat_id` and `buyer_vat_id`. Countries are now saved as ISO codes such as `SE`. They can be given as a code or as a name in Finnish, English or Swedish, and names saved earlier still work.
- **Reverse Charge on EU Service Sales:** An invoice with 0 % sales on the account *EU-palvelumyynti* (3300 in *Liikekirjuri*, or any income account whose name has "EU-palvelu") gets the text *Käännetty verovelvollisuus*, *Reverse charge* or *Omvänd betalningsskyldighet*, in Finvoice files too, and no VAT rate on those lines. It can be finalized only with a VAT number from another EU country and a country other than Finland; a draft can be saved without them. Other 0 % sales, such as exports and goods sold to other EU countries, get no text automatically: write it in *Lisätiedot laskulle*. *Viimeistele* reminds of this when the buyer has a VAT number from another EU country. Finalized invoices are not changed, and a credit note keeps the text of its invoice if the account has been renamed. To credit an EU service invoice finalized before this version, add the VAT number and country to the credit note draft, or to the customer before making the credit note.
- **Foreign Buyers in Finvoice Files:** A country that kirja did not recognize, such as Austria, got the country code of Finland. Now all countries have their own code, and an unknown name has none. A foreign business ID of 8 digits is no longer turned into a Finnish e-invoice address.
- **Finvoice Files Follow the Finvoice 3.0 Schema:** Exported files pass the official schema. Before, every file failed it. Missing details, such as the buyer's address, are left out instead of being written empty, and long names and texts are divided or continued as free text. Quantities and unit prices are no longer rounded. A credit note names the invoice it credits.
- **E-Invoice Addresses Are Never Made Up:** A Finvoice file is made only when your own address, IBAN, e-invoice address and operator are in *Laskutustiedot* and the customer's e-invoice address and operator are in *Asiakkaat*. Before, a missing one was replaced with another operator's code or an address made from the business ID, so the invoice could go to the wrong place. The desktop app, `kirja invoice finvoice` and the MCP server say what is missing and where to add it, and write no file. A finalized invoice can be exported once the details have been added, also when the customer is saved afterwards with the same business ID and country, VAT number, or name and address. Invoices to other countries also need the BIC of your bank.
- **Only Sales VAT Codes on Invoices:** Sales invoices accept only VAT codes for sales and tax-exempt sales, in the desktop app, the CLI and the MCP server. Before, a code for purchases, such as `OSTO255` or `EU-OSTO255`, put the sale in the wrong part of the VAT report. The list on invoice lines (`F9`) no longer offers `EU-OSTO255`. A draft that already has such a code opens with it and says which line is wrong. It can be corrected or deleted, but not finalized. An invoice finalized with a wrong code is corrected with *Hyvitä*: the credit note uses the same code, so the VAT report is right again. If such an invoice has not been booked, kirja does not book its payment as sales with the wrong code, also not from a bank statement, and says what to do. Its Finvoice file no longer says that the buyer is liable for the VAT when the invoice has VAT.
- **No Outdated Late Payment Interest by Default:** New ledgers no longer get a default late payment interest of 11.5 %, which is above the statutory rates. When no rate is given, the invoice says that the interest follows the Interest Act (*korkolain mukainen*), in the language of the invoice, in the PDF and Finvoice files. *Viivästyskorko* can now be set for each invoice in *Laskutus* (`F9`), and with the new `kirja invoice create --late-interest`; the rate in *Laskutustiedot* is the default for new invoices. 0 means that no interest is charged, and the invoice says 0 %. Consumers can't be charged more than the statutory rate, and the Finnish Competition and Consumer Authority says that their invoice must state the rate, so type the rate in force on it. The rate of an invoice must be a number from 0 to 100. **Existing ledgers keep their stored rate, often 11.5 %:** check it in *Laskutustiedot*. Drafts keep their rate, and finalized invoices are not changed.
- **Business ID, BIC, VAT ID and Late Interest Are Checked:** *Laskutustiedot* (`F9`), new ledgers, `kirja init` and `kirja org update` refuse an invalid *Y-tunnus* (format and check digit), *BIC*, *ALV-tunnus* or *Viivästyskorko* and say which one is wrong. Before, anything was saved and printed on invoices. The *Y-tunnus* of a customer or buyer is checked in the app, the CLI and the MCP server if the buyer is Finnish; foreign IDs can have any format. An old ID with six digits gets its leading zero. Existing ledgers open as before, and other details can be changed while an old invalid value stays: the app and the CLI name it. A new invoice or credit note can be finalized only after your own details are corrected, and an invoice only after the buyer's *Y-tunnus* is. Finalized invoices do not change and can still be exported and credited. The README example used an invalid *Y-tunnus*, so ledgers made with it need a correction.
- **Default Payment Terms of 0 Days:** *Oletusmaksuehto* in *Laskutustiedot* (`F9`) can be set to 0 days, so that new invoices are due on the invoice date. Before, 0 was saved as 14. An empty field still means 14.
- **Refused Invoices Say Why:** When an invoice can't be finalized, the reason is shown in the *Viimeistele* window instead of behind it.
- **Invoice Actions Fit in the Window:** All actions of an invoice in *Laskutus* (`F9`) can be used at the default window size without scrolling sideways. A row shows the next step (*Viimeistele*, *Muokkaa* or *Kirjaa maksu*) and *PDF*, and its new `⋯` menu has the rest: the Finvoice file, the virtual barcode, *Luo hyvityslasku* and *Poista luonnos*. The menu also works with the keyboard, and in a narrower window the buttons stay in view.
- **The Number on *Laskutus* Leaves Out Finished Credit Notes:** The number on the *Laskutus* (`F9`) button counts only drafts and unpaid invoices. Before, it also counted every finalized credit note.
- **Finvoice Files in the Language of the Invoice:** The Finvoice file of an English or Swedish invoice has its invoice type, payment terms, late payment interest and country names in the same language as the PDF. Before, they were always in Finnish. Payment terms of 0 days are now *Heti*, *Immediate* or *Genast*, as in the PDF, instead of *0 pv netto*.
- **MCP Tools No Longer Ignore Arguments of the Wrong Type:** An argument of the wrong type is an error that names the argument, in every MCP tool. Before, it was ignored and the default used, so that `payment_terms_days: "0"` gave the default payment terms and `quantity: 3` one piece. Whole numbers and booleans sent as text, such as `"0"` and `"true"`, are now used. Amounts, rates and quantities must still be text, such as `"25.5"`.
- **Validation Errors in Finnish:** An invalid IBAN and other refused details give a plain Finnish message, in the desktop app, the CLI and the MCP server alike, for example *IBAN-tilinumero 'foo' ei kelpaa*. Before, they began with `domain validation failed:` and were mostly in English. This also covers vouchers that don't balance, locked periods, accounts, VAT codes, receipts, amounts and invoice fields.
- **Today Is the Local Date:** Invoices, credit notes, payments and open receivables without a given date use the date of your computer in the desktop app, the CLI and the MCP server. Before, they used the UTC date, which in Finland is yesterday until 2 or 3 at night, so an invoice or payment could get a date in the wrong VAT period or fiscal year, and an invoice showed as overdue a few hours late. File times in the ZIP archive for the auditor are local too.
- **Invoice Drafts Are Finalized as Shown:** *Viimeistele* in *Laskutus* (`F9`) refuses an invoice draft that another program, such as an MCP assistant, has changed since the window was opened, also when another credit note has changed its amounts. Saving and deleting refuse a changed draft too. In the desktop app, the CLI and the MCP server, the stored PDF is always made from the draft that is finalized.
- **Update the App, the CLI and the MCP Server Together:** Opening a ledger with this version updates it. After that, versions before 0.17 refuse to open it for bookkeeping. An older MCP server with `--read-only` can still read it, but may show an outdated invoice status or open amount. Update the desktop app, `kirja` and every MCP server, also the read-only ones, on every computer that uses the same ledger. From this version on, kirja refuses to open a ledger that a newer version has updated, also read-only. Only `kirja check` and the MCP tool `check_integrity` still read it; the MCP server starts, and its other tools that use the ledger say that kirja must be updated.
- **Changes Go to the Ledger on Screen:** If another ledger, such as a copy of the same one, is opened from the file manager at the same moment, vouchers, drafts, receipts, invoices, payments, credit notes, customers, accounts, billing details and fiscal years are no longer saved in it by mistake. The app says that the ledger changed, and nothing is saved.
- ***Avoimet* Lists Only Unpaid Invoices:** The filter in *Laskutus* (`F9`) no longer lists finalized credit notes, which need no payment.
- **MCP Tools Refuse Unknown Argument Names:** A misspelled argument, also inside `lines`, `receipts` and `rules`, is an error that names it and lists the right names. Before, it was dropped and the default was used without telling the caller, for example with `payment_term_days` in `create_invoice_draft`. A file path sent to a server without `--allow-dir` is refused with a message that says so. `rules` no longer accepts the undocumented name `contra_account` for `account_code`.
- **Drafts That Reverse a Payment Say So:** A draft in *Luonnokset & MCP* (`F8`) that reverses the payment of an invoice says before it is approved that the invoice becomes open again, as *Korjaa* does. A draft that brings the payment back says that the invoice becomes paid again. After approval, the app, `kirja draft commit` and the MCP server tell what happened to the invoice.
- **Payments Include Credit Notes That Are Not Booked:** When a booked invoice has a credit note without a voucher, or with a reversed one, the payment voucher also books the credit note, so nothing is left in receivables and sales and VAT are right. A credit note waiting as a draft in `F8` is booked by its own voucher. A reversal that would book a credit note twice, both by its own voucher and by a payment, is refused. So is one that would leave out a credit note that the payment was made with: reversing the credit note's voucher while the invoice is paid, or bringing back a payment after the credit note's voucher has been reversed. The message says what to reverse first.
- **CSV Payments That Need Several Lines:** A CSV row has one contra account and one VAT rate. If a payment needs more, for example for an invoice that is not booked and has several VAT rates, accounts or VAT codes, the row is marked and not booked as an ordinary one: record the payment in *Laskutus* (`F9`) or with `kirja invoice pay`. The same goes for a 0 % sale with a VAT code. The app asks to remove the row or to choose its postings, and `kirja import-csv --commit` books the other rows and lists the ones left out.
- **Statements Are Checked Against Changed Credit Notes:** CSV and CAMT.053 payments are not booked if the invoice or its credit note has been booked, or its voucher reversed, since the statement was read. Read the statement again.
- **Finvoice Files Go Only to a Buyer in the Same Country:** A saved customer found by name and address must also be in the buyer's country. If the invoice has no *Y-tunnus*, VAT number or address, a name alone is not enough: choose the customer on the invoice, or add one of them. A VAT rate with more than 3 decimals is refused instead of being rounded.
- **Damaged or Hostile Ledger Files Can't Hang kirja:** A `.kirja` file with an SQLite view or virtual table, which kirja never makes, is refused before anything is read from it, also in read-only mode. `kirja check` names them and does not read the rest.
- **`kirja invoice pay` Tells the Amount Paid:** The amount is what that payment settled, also if a credit note is finalized at the same moment. The MCP server returns it as `paid_amount`.

## [0.16.2] - 2026-12-26

### Fixed
- **Correcting Vouchers Are Confirmed and Booked Once:** *Korjaa* in *Päiväkirja* (`F3`) names the voucher and asks before booking the permanent correcting voucher. The desktop app, `kirja voucher reverse`, drafts and the MCP server refuse to fully reverse a voucher that has already been reversed, also when its lines were split or merged, and a full reversal dated before the original. A mistaken reversal is undone by reversing it. Other corrections can still refer to the same voucher, and ledgers with repeated reversals work as before. The refusal gives the dates of the vouchers it names, because voucher numbers start again every fiscal year. If the view can't be refreshed after booking, the app still says that the voucher was booked.
- **Correcting Vouchers in Locked Periods:** *Korjaa* asks for the date of the correcting voucher. If the original's date is in a locked VAT period or fiscal year, the dialog says so and suggests the next open date, or tells to start a new fiscal year when there is none. The correcting voucher goes to the fiscal year of its date, with that year's next number, so vouchers of a locked fiscal year can now be corrected. `kirja voucher reverse` and the MCP server do the same, and refuse a locked date with a clearer message.
- **Locking a VAT Period Is Confirmed:** *Lukitse ALV-kausi* in *Tarkistus* (`F7`) shows the dates and asks before the permanent lock, like *Lukitse aktiivinen tilikausi* does. It says that no voucher can be dated in the period afterwards, and warns about pending drafts dated in it. If another ledger is opened while either question is open, nothing is locked.
- **Deleting a Draft Is Confirmed:** *Poista* in *Luonnokset & MCP* (`F8`) names the draft and asks before deleting it, and says how many receipts and whether notes are deleted with it. Removing a receipt from a draft asks too. If the deleted draft is open in *Tositesyöttö* (`F2`), the form is emptied, so that its content can't be booked as a new voucher by mistake. If another ledger is opened while the question is open, nothing is deleted, and the same now applies to invoice drafts (`F9`). *Poista* on a customer in *Asiakkaat* (`F9`) asks in the same way.
- **Importing the Same Bank Statement Twice Is Noticed:** CSV and CAMT.053 imports (`F6`) mark the transactions that may already be booked and name the voucher, also when only a part of the statement's period has been imported before. *Kirjaa* then asks whether to book only the new ones, all of them or nothing. A transaction looks booked when a voucher has the same bank account, date, direction and amount, and not another payment reference, so an edited description, contra account or VAT doesn't hide it. Each voucher counts once, so the second of two identical payments is new, and fully reversed vouchers don't count. A marked payment no longer takes the invoice or payroll match of a new one. The bank's archive number is not a payment reference, even if it looks like one; from now on such a number is booked as `Arkistointitunnus …`. The ledger is checked again while booking. If there are new marked transactions, the app asks again. If a marked transaction no longer looks booked, nothing is booked and a new preview is needed, because marked payments are not matched to invoices or payroll. A payment that is marked only after the preview may also need a new preview instead of a question. A CAMT.053 file is read again when booking, and nothing is booked if the bookings would no longer be those of the preview. Old vouchers whose reference is the bank's own archive number may be missed if their description has been edited. For a CSV file, the rows shown on the screen are booked, even if the file has changed. The MCP previews show the mark too.
- **`kirja import-csv` and `import-camt` Refuse Repeated Transactions:** With `--commit`, nothing is booked if any transaction may already be booked, and the command fails and lists them. Scripts that import overlapping statements should use the new `--skip-duplicates`, which books only the others. `--force` books all of them. The dry run marks them.
- **Shortcuts Behind an Open Window:** The shortcuts of the main window (`F2`–`F9`, `Ctrl+Enter`, `Alt+N`, `Alt+B`) no longer work behind an open dialog, where `F2` and `Ctrl+Enter` could book the voucher in *Tositesyöttö*.
- **`kirja draft commit --all` Is All or Nothing:** The pending drafts are committed in one transaction, as the help says. Before, a refused draft stopped the command after the drafts before it had been booked. The error names the refused draft, and both drafts when two of them reverse the same voucher. Phone receipts without posting lines are still skipped.
- **Approving All Drafts Tells What Was Refused:** When a draft is refused during *Hyväksy kaikki valmiit* in *Luonnokset & MCP* (`F8`), the others are still booked, and the app says how many were booked, which were refused and why. Before, it showed only the error and an outdated list, although the drafts before it had been booked.
- **Opening Balances That No Longer Match Are Noticed:** When a fiscal year is changed after its balances were carried forward, the desktop app says so, whichever way the change was booked. *Tarkistus* (`F7`) lists the accounts with their closing balance, opening balance and difference, and *Tee luonnos erotuksesta* makes a draft for the difference, dated on the first open day of the new year. It is booked only when the draft is approved (`F8`), and the opening voucher is not changed. Payroll matching and the VAT report treat the correction like an opening voucher. If the new year is locked, the app says what to do instead. `kirja check` lists the differences without failing, `kirja check --json` has them in `opening_differences`, and commands that book vouchers print a note. The draft is approved only if it still books exactly the current difference, on balance sheet accounts only; otherwise it must be made again. Only years opened by kirja with balances carried forward are compared. If an older opening voucher could be from either of two years with the same name, the app says that the difference can't be calculated, and what to do instead.
- **Drafts Are Approved and Deleted as Shown:** *Hyväksy*, *Hyväksy kaikki valmiit* and *Poista* in *Luonnokset & MCP* (`F8`) refuse a draft that another program, such as an MCP assistant, has changed since it was shown, also when only its receipts have changed. A draft and the receipts added with it are saved together or not at all, and receipts saved by a refused approval are no longer attached twice. The MCP tool `update_staged_voucher` refuses to replace a change made while it runs. Approving also does nothing if another ledger has been opened meanwhile.
- **Editing a Correcting Draft Keeps Its Reference:** Editing a draft in *Tositesyöttö* (`F2`) no longer drops the reference to the voucher it corrects.

## [0.16.1] - 2026-12-26

### Fixed
- **Suggested Fiscal Year Follows the Calendar:** *Luo uusi kirjanpitotiedosto* suggests the current calendar year instead of always 2026, and says that the dates can't be changed later. *Aloita uusi tilikausi* does the same in a ledger without fiscal years. `kirja init` has the same default, and when only some of `--fy-name`, `--fy-start` and `--fy-end` are given, the others follow the year of the given dates.
- **Opening Voucher Name:** *Aloita uusi tilikausi* no longer says that the opening voucher is `TP-0001`. In a ledger with the default single voucher series `MU`, it is `MU-0001`; a single series with another code uses that code. The app still names the voucher once it is booked. The Tappio import option for a single series and `kirja import-tlk --help` now say that opening balances go to `TP` only in a ledger with several series.
- **Fiscal Years of at Most 18 Months:** The desktop app, `kirja init` and `kirja new-period` refuse a new fiscal year longer than the 18 months the Accounting Act allows, and tell the latest possible end date. Existing ledgers with a longer year work as before, and a longer year in a Tappio file is still imported, with a warning.

## [0.16.0] - 2026-12-26

### Added
- **Payroll Payments in Bank Statements:** Outgoing payments in imported CSV and CAMT.053 statements are matched to open payroll liabilities in the desktop app (`F6`), the CLI and the MCP previews. Net pay, withheld tax and insurance payments are found by their exact amount, and a payment to the Tax Administration is split between *Ennakonpidätysvelka* and *Sairausvakuutusmaksuvelka*. The payroll voucher is an ordinary one typed in *Tositesyöttö* (`F2`), with the net pay credited to a liability account such as 2960 instead of the bank account. Payments already booked, reversed vouchers and taxes paid in the next fiscal year are taken into account, and nothing is chosen when several postings would fit. Rows with VAT are not matched, and an account set by a keyword rule is kept unless the match debits it.
- **Debit and Credit Lines in the CSV Review:** *Muokkaa* on a bank transaction (`F6`) opens the exact lines it will be booked with, in the same table as *Tositesyöttö* (`F2`). Accounts, debits, credits, VAT codes and line descriptions can be changed, and lines added or removed. An unbalanced voucher is not booked, and *Palauta* discards the edits.

### Changed
- **Tappio Review Lines Look Like Tositesyöttö:** The line editor of the Tappio import has the same debit and credit columns, totals and shortcuts (`Alt+N`, `Alt+B`) as `F2`, and the focus stays in the editor while lines are edited.
- **Bank Statement Commits Are All or Nothing:** The desktop app and the CLI book a statement's vouchers, invoice payments and payroll payments in one transaction. In the desktop app, nothing is booked if an invoice or payroll liability in the preview has been settled by another program in the meantime, or if the file or accounts were changed after a CAMT.053 preview.

## [0.15.5] - 2026-12-26

### Fixed
- **Android On-Device `Selite` Suggestions (AICore Provisioning):** Updated `DescriptionSuggester.kt` in Kirja Kuitti so that when Android AICore reports `FeatureStatus.DOWNLOADABLE`, the app asks the system AICore service over IPC to provision the Prompt API feature (waiting briefly for quick adapter activation or letting larger downloads finish in the background) and increased the generation timeout to 20 s, while keeping zero network permissions in Kirja Kuitti.
- **Windows `unused_variables` Warning in `kirja-cli`:** Gated the `symlink_metadata` lookup in `write_export_file` (`crates/kirja-cli/src/main.rs`) under `#[cfg(unix)]` so non-Unix builds no longer trigger an unused `meta` warning.

### Added
- **Background Reading Indicator in Kirja Kuitti:** Added a subtle, non-blocking progress indicator (`Luetaan kuittia…` during OCR and `Ehdotetaan selitettä…` while the on-device model runs) that clears immediately when suggestions finish or when the user types in **Selite**, removes the photo, or saves.
- **Local CodeRabbit Review Policy:** Required running `coderabbit review --agent --base origin/main` before every PR in `AGENTS.md` (section 6) and `.github/PULL_REQUEST_TEMPLATE.md`.

## [0.15.4] - 2026-12-26

### Changed
- **Org-Hosted Larger Release Runners:** Switched heavy build jobs and macOS/iOS jobs in `.github/workflows/build.yml` to `codemasteroy`'s organization-hosted larger runners in the `kirja` runner group (`kirja-linux-8core` for `build-linux` and `build-android`, `kirja-windows-8core` for `build-windows`, and `kirja-macos-xlarge` for `build-macos`, `sign-macos`, `build-ios`, `sign-ios`, and `publish-testflight`), with automatic fallback to free standard runners (`ubuntu-24.04`, `windows-latest`, `macos-26`) for manual runs in forks. Updated `docs/RELEASE_SIGNING.md` to match.
- **GitHub Actions Artifact Retention:** Capped all workflow `upload-artifact` `retention-days` settings across `build.yml`, `ci.yml`, and `fuzz.yml` to `1` day (including intermediate Linux, Windows, and macOS release artifacts) to match the tightened repository artifact and log retention limit.

## [0.15.3] - 2026-12-26

### Fixed
- **Android Camera Capture on Samsung & Activity Recreation:** Replaced WebView `<input capture>` camera handling on Android in Kirja Kuitti with native `MediaStore.ACTION_IMAGE_CAPTURE` capture via `SharePlugin` (`takePhoto` / `prepareCameraPhoto`), explicit `FileProvider` URI permission grants (`ClipData` + `grantUriPermission` for resolved camera packages), `singleTop` launch mode, and durable recovery in `files/camera` (`mobile/src/camera.rs`). Photos are decoded upright (handling EXIF orientation and HEIF) and downscaled before being redrawn in `ui/app.js` to strip metadata, survive Activity/process recreation while the camera is open, and are kept until attached or explicitly discarded by the user.

## [0.15.2] - 2026-12-25

### Fixed
- **Android Release OCR (R8 Full Mode):** Kept the no-arg constructors and `getComponents()` methods of ML Kit's `ComponentRegistrar` implementations (`CommonComponentRegistrar`, `VisionCommonRegistrar`, `TextRegistrar`) in `mobile/share/android/consumer-rules.pro`. Previously, AGP 9 R8 full mode stripped their `<init>()` constructors from release builds, causing ML Kit text recognition to fail silently on Android devices (such as Pixel 10). Updated Android CI and release bundle verification (`scripts/check-android-bundle.py`) to build an R8-minified release bundle and assert all manifest registrars retain `<init>()` and `getComponents()` alongside zero network permissions.

## [0.15.1] - 2026-12-25

### Fixed
- **iOS Bottom Tab Bar Layout Gap:** Fixed a bottom white gap below the tab bar in Kirja Kuitti on iOS by switching the mobile layout to a full-height flex column shell (`<main>` scroll container with `.tabs` pinned at the bottom) and disabling UIKit's automatic `WKWebView.scrollView` content inset adjustment synchronously before initial layout, plus resetting `contentOffset` when the keyboard hides.

### Added
- **App Version in Kirja Kuitti UI:** Added the `app_version` command and displayed `v<version>` in the top-right header of each view.

## [0.15.0] - 2026-12-25

### Added
- **On-Device Receipt Reading on Android:** Kirja Kuitti on Android now recognizes text from photographed receipts locally with bundled offline ML Kit Latin OCR (`com.google.mlkit:text-recognition`), suggesting the purchase date and total amount through the same deterministic Rust parser used on iPhone. Transitive telemetry transport services and `ACCESS_NETWORK_STATE` / `INTERNET` / `ACCESS_LOCAL_NETWORK` permissions are stripped from the Android release build, and CI verifies the merged release manifest keeps zero network permissions (#107).
- **On-Device AI Receipt Description (*Selite*) Suggestions:** After reading receipt text on the phone, Kirja Kuitti can now suggest a short, repeatable Finnish bookkeeping description (`Selite`) using OS-native on-device AI with zero bundled weights and zero network access — Apple `FoundationModels` (`SystemLanguageModel.default`, weak-linked for iOS 26+) on iPhone and Android AICore / Gemini Nano (`com.google.mlkit:genai-prompt`, only when already available on-device) on Android. Suggestions only fill an empty field, are sanitized and bounded to 200 single-line characters in Rust, withdraw if the photo is removed, and fall back gracefully when unavailable while keeping date and amount parsing strictly deterministic (#108).

## [0.14.5] - 2026-12-25

### Fixed
- **Opening `.kuitti` Receipt Packages from the File Manager:** Double-clicking `.kuitti` files, choosing **Open with → kirja**, or passing `.kuitti` paths on the command line now offers to import them as drafts in `Luonnokset (F8)` of the open ledger, named in the question, or queues them with a prompt to open a ledger when none is open yet. Packages that were not imported stay in a banner for another try, and files opened together report their results in one message. On Windows and Linux, opening files while `kirja` is already running hands them to the running window instead of spawning a second instance (#103).
- **Document Icon for `.kuitti` Files:** Added a kirja receipt document icon (`icons/kuitti/`) and registered `.kuitti` (`work.kirjanpito.receipt-package`, `application/x-kirja-kuitti`) across macOS, Windows (NSIS and MSI), and Linux (`.deb`) installers (#104).
- **About Dialog Update Checker Layout:** Aligned the update status text vertically with the **Tarkista nyt** button, removed the duplicate top border under the header, and framed the update checker section with clearer spacing before **Julkaisutiedot** (#105).
- **Mobile Delete Confirmation Dialog Contrast & Focus:** Confirmation prompts in Kirja Kuitti now open before entering the busy state so **Peruuta** and **Poista** render at full opacity, focus the dialog instead of triggering an unprompted focus ring on **Peruuta**, and add a darker backdrop and elevation shadow in dark mode. A confirmed delete also waits for a photo still being processed instead of being dropped (#106).

## [0.14.4] - 2026-12-25

### Fixed
- **Finalized Invoice Immutability & Schema Trust:** Added SQLite schema version 11 (`trg_invoices_issued_no_downgrade`) so finalized invoices cannot be downgraded back to draft or altered on immutable columns, while keeping legitimate payment, credit-note, and foreign-key updates working. Opening a ledger now refuses unexpected SQLite views or non-canonical triggers before migrations run, `kirja check` verifies canonical invoice triggers and reports rogue schema objects, and stored receipt BLOB sizes are checked before loading them into memory.
- **Untrusted Input Safety & Resource Limits:** Eliminated UTF-8 slicing, indexing, and date-overflow panics across invoice utilities, CLI, and MCP (`payment_terms_days` validated to `0..=365`); enforced `MAX_EUR_AMOUNT` and checked/saturating `Decimal` arithmetic on invoice lines, totals, audit-package sums, and fiscal-year rollovers; tightened EPC SEPA QR BIC validation and Unicode line-separator stripping; bounded Code 128C input length and XML-escaped barcode SVG attributes; hardened CSV formula neutralization against leading whitespace/newlines; bounded `.tlk` account parsing, CSV total cell counts, CAMT.053 entity buffers, CLI import file sizes, and per-call MCP receipt counts/sizes; and fixed `.kuitti` filename sanitization for interleaved dots and spaces.
- **CLI Export Safety:** File exports (`export-audit`, `receipt export`, PDF/Finvoice/CSV exports) now write atomically, refuse to overwrite the active `.kirja` ledger or follow symbolic links, and set `0600` permissions on Unix for sensitive audit/receipt exports. `kirja draft add` validates receipts before staging a draft.
- **Phone App Privacy & Native Share Plugin Hardening:** Kirja Kuitti now excludes its iOS data directory from iCloud Backup with `completeUnlessOpen` file protection, removes Android camera originals immediately after stripping metadata, enforces pre-Base64/draft-detail/package size caps, guards concurrent shares, deletes exported `.kuitti` copies on cancelled/failed shares and package deletion, confines native Android/iOS share plugins to canonical app directories with receiver cleanup, and drops unused `core:default` WebView permissions.
- **Release & CI Pipeline Isolation:** Split macOS builds into separate compile and signing jobs (`sign-macos` in the `release` environment with `/usr/bin/codesign`-scoped keychain ACLs), added `environment: release` to `sign-linux`, isolated `release.yml` PR creation from Cargo build steps, switched desktop Tauri CLI installs to lockfile-verified `npm ci`, cleared Azure CLI sessions around the Windows bundler, validated iOS `.xcarchive` tar entries before extraction, disabled persisted git credentials on checkouts, pinned `Dockerfile.linux` with `--locked` and `.dockerignore`, and validated semver and temporary file cleanup in `scripts/release.sh`.

## [0.14.3] - 2026-12-24

### Changed
- **Paid Runners Only for Releases:** The iPhone build in CI is back on GitHub's free macOS runners. Only release builds use the paid ones.

### Fixed
- **Phone App Check in Pull Requests:** The check that decides whether a pull request needs the phone app builds ignored everything on the line with the version number, so another setting added to that line could go unnoticed. Now it ignores only the version itself.

## [0.14.2] - 2026-12-24

### Changed
- **Paid macOS Runners:** Releases and the iPhone build in CI now use GitHub's paid larger macOS runners, because jobs on the free ones often failed without starting. Pull requests from forks still use the free ones.
- **Faster CI for Pull Requests:** A pull request now builds and tests the phone app only when its changes can affect it, separately for Android and iPhone. GitHub's macOS runners are often in short supply, and the iPhone build then failed without starting. Fuzzing no longer starts because of a version bump alone. The phone builds still run for every change on `main` and in every release, and fuzzing still runs every night.

## [0.14.1] - 2026-12-24

### Added
- **Android App Uploaded to Google Play:** A release can now send the Android version of Kirja Kuitti to Google Play's internal testing by itself, after the GitHub release is published. It has to be set up once, as `docs/RELEASE_SIGNING.md` explains. Until then, the app is still uploaded by hand. No Google key is stored in GitHub, and only a person can publish the app beyond internal testing.

## [0.14.0] - 2026-12-24

### Added
- **Accounts for Phone Receipts:** When a receipt from the phone is opened for editing in the desktop app, kirja suggests the accounts and VAT codes of the latest voucher with the same description in the fiscal year. The amount of a line with a VAT code is left open, because the receipt's total includes VAT. Nothing is saved before the user does it.

### Fixed
- **Receipt Total Missing When Editing:** Editing a draft made from a phone receipt opened an empty form, and the total had to be remembered from the draft list. The form now starts with the total on the credit line, and the notes of a draft, including the receipt's total, stay visible while it is edited.
- **Overwriting Someone Else's Changes to a Draft:** If a draft was changed elsewhere, for example by an AI assistant, while it was open for editing in the desktop app, saving or approving it replaced those changes. kirja now refuses and asks to open the draft again.

## [0.13.1] - 2026-12-24

### Added
- **Phone App in Releases:** Every release now also builds and signs the phone app Kirja Kuitti. The iPhone version is sent to TestFlight, Apple's service for testers. The Android version is built for Google Play, where it is uploaded by hand for now. Neither is a file in the GitHub release. A release is published only when both phone apps are signed and verified, like the desktop files. `docs/RELEASE_SIGNING.md` explains how to set up the keys. Each release job takes files only from the job that is meant to produce them, so another build job cannot replace them.

## [0.13.0] - 2026-12-24

### Added
- **Reading Receipts on iPhone:** Kirja Kuitti reads the total and the date from a photographed receipt and suggests them in the fields that are still empty. The suggestions are highlighted until they are changed or the package is saved, and the app suggests nothing when it is not sure. The text is recognized on the phone with Apple's Vision framework, so the photo is not sent anywhere. The Android app does not read receipts yet.

## [0.12.0] - 2026-12-24

### Added
- **Phone App (Android and iOS):** The new app Kirja Kuitti photographs receipts and collects them, with PDF files and an optional date, amount, description and note, into receipt packages (`.kuitti`). Packages are stored on the phone and shared to the computer with the phone's own share sheet, such as AirDrop, email or a cloud folder, and imported in Luonnokset (`F8`). One tap shares every package not shared yet. The app never uses the network and removes the location and other metadata from photos. It is not in the app stores yet; `mobile/AGENTS.md` explains how to build it.

## [0.11.3] - 2026-12-24

### Fixed
- **Repeated Tappio Import:** Importing the same Tappio `.tlk` file twice booked every voucher twice without a warning, and committed vouchers cannot be deleted. kirja now stops before anything is imported if the fiscal year already has vouchers or drafts from a Tappio import. This also covers a file that was saved again in Tappio, and imports made with earlier versions. To import anyway, use `kirja import-tlk --force`, or confirm the warning in the desktop app. The confirmation covers only the ledger and file it was asked for, and is void if either changes in between. The opening voucher of an import now has the reference `TLK-AVAUS`, so it is recognised even if its description was edited. An opening voucher from an earlier version is also recognised by its lines. If the file has opening balances, kirja also asks when the year already has a voucher without a reference on the first day of the file, because an edited opening voucher from an earlier version looks like that. Drafts from an import keep the source `tappio-tlk` and their fiscal year when they are edited, and other drafts cannot use that source.
- **All-or-Nothing Tappio Import:** The fiscal year, accounts, vouchers and drafts of a Tappio import are now written together. If one of them fails, nothing is imported, and a new ledger file is not created. A file whose fiscal year ends before it starts is refused.
- **Failed Tappio Import Switched Ledgers:** When an import into another ledger failed, the desktop app could keep showing the previous ledger while saving to the other one. It now switches only after a successful import.
- **Reversed Dates Blocked a New Ledger:** Creating a ledger with a fiscal year that ends before it starts left an empty file, so a corrected retry failed. The dates are now checked first.
- **Two Programs Creating the Same Ledger:** If two kirja processes created a ledger with the same name at the same time, both could write to the same file. Now one of them gets the name and the other reports that the file already exists. If another ledger replaces the new one before it is opened, kirja reports an error instead of continuing with the wrong ledger.

## [0.11.2] - 2026-12-24

### Fixed
- **Previous Year's Result Booked to Share Capital:** When a new fiscal year carried balances forward and the chart of accounts had no retained earnings account, kirja booked the previous year's result to the first equity account, often share capital, without saying so. This was easy to hit after a Tappio import. kirja now picks an account by itself only if its name says that it holds retained earnings, and never share capital or a fund. If it finds no retained earnings account, `kirja new-period` asks for `--retained-earnings`, and the desktop app asks for a choice in the **Voitto/tappio -tili** list. A year without profit or loss needs no account. The chosen account must be an equity account, and the desktop app stops if the account was renamed while the dialog was open. It never uses an account that the dialog did not show. The result message names the account that was used. The current year's result account (2370) is no longer used for earlier years, so association ledgers (`Yhdistys`) now use 2010.

## [0.11.1] - 2026-12-24

### Fixed
- **Overlapping Fiscal Years:** kirja accepted a new fiscal year with the same dates as an existing one, or with partly overlapping dates, and gave each its own opening voucher. A new fiscal year must now start after or end before every existing one. Otherwise the error names the existing year and nothing is written. This also applies when a Tappio `.tlk` import would create the year. The integrity check (`kirja check`) reports overlapping years in ledgers made with an earlier version, and years that end before they start.
- **Half-Created Fiscal Years:** If the opening voucher of a new fiscal year could not be booked, for example because an account with a balance was inactive, the year stayed in the ledger without its opening balances. The same could happen in a Tappio import with an account that could not be updated. The year is now created together with its opening voucher or imported accounts, or not at all.

## [0.11.0] - 2026-12-24

### Added
- **Receipt Packages:** kirja can import receipt packages (`.kuitti`), the format a coming mobile app will use to send photographed receipts to the computer. **Tuo kuittipaketteja…** in Luonnokset (`F8`) and `kirja draft import-capture` turn each package into a draft with its receipts, date, description and note. Importing the same package twice changes nothing. A draft made from a package cannot be approved before it has posting lines, so an unfinished receipt never becomes a permanent empty voucher. The format is specified in `docs/CAPTURE_FORMAT.md`. Opening a ledger with this version updates it to schema version 10. Older kirja versions can still open it, but they also cannot approve an unfinished receipt: "approve all" stops at one, and the other drafts can be approved one by one.

### Fixed
- **Approving a Draft While It Is Edited:** If another program, such as an AI assistant, saved a change to a draft at the moment it was approved, kirja could book the draft as it was before the change. Approval now always books the latest saved version.

## [0.10.1] - 2026-12-24

### Added
- **Sentti on the Website:** Sentti, the kirja mascot, greets visitors on the front page and presents each screenshot in a speech bubble. Sentti also introduces the features, AI and download pages.
- **Screenshot Script:** `npm run screenshots` in `src-tauri/ui-tests` builds a demo ledger and retakes all website and README screenshots from the real desktop backend.

### Changed
- **Website in Its Own Repository:** The kirjanpito.work website moved out of `website/` to a separate repository, where it also has a blog. The screenshot script writes the website images to a checkout of that repository (`KIRJA_WEBSITE_DIR`).
- **Screenshots:** The website and README screenshots show version 0.10.0. The Tappio import review, the integrity check, the new ledger dialog and the update notice have screenshots for the first time.
- **No Unsigned Releases:** A release is now published only when the Windows, macOS and Linux files are all signed and verified. Until now, the release workflow published Windows or Linux files unsigned, with only a warning in the build log, if signing failed or its credentials were missing. Now nothing is published until the problem is fixed.

## [0.10.0] - 2026-12-21

### Added
- **Update Notice:** The desktop app checks once a day whether a newer kirja release exists and shows a notice with a button that opens the download page. A release with security fixes gets a highlighted notice, which returns on the next start even after it is dismissed. The notice is also highlighted when a skipped release had security fixes, and the last found update stays visible while offline. The app reads only the version number from `https://kirjanpito.work/version.json`, sends nothing about the ledger and never downloads or installs anything itself, so the user decides when a new version migrates their files. The check can be turned off, or run on demand, in the About dialog. The website serves `/version.json` from the GitHub releases and caches it. The download page and the README explain the check.

## [0.9.6] - 2026-12-21

### Added
- **Website and README, AI assistants:** The AI page and README explain how to connect kirja's MCP server to Claude, OpenAI Codex (the ChatGPT app only supports remote servers), Gemini CLI, Cursor, VS Code and local models in LM Studio, and say that AI is optional, that the assistant and model are the user's choice, and where the data goes. The FAQs on the front page and the features page are rewritten for bookkeepers instead of developers, and both the FAQ and the README now say that kirja is developed with AI assistance (Claude Code) and how the accounting rules are kept independent of it.
- **Developer Onboarding:** `ONBOARDING.md` covers setup, a first walkthrough, where code lives and the pull request steps. `crates/kirja-mcp`, `crates/kirja-storage` and `src-tauri` have their own `AGENTS.md` with the rules for those areas, and each `AGENTS.md` has a `CLAUDE.md` that imports it for Claude Code. `AGENTS.md` now lists `cargo fmt --all -- --check`, which CI already runs.

### Changed
- **Windows Signing:** Windows executables and installers are signed with Azure Artifact Signing instead of Certum SimplySign. CI logs in to Azure with GitHub OIDC, so no signing secret is stored in GitHub. Signing moves out of `build-windows` into a separate `sign-windows` job that compiles nothing and is the only job that can get an Azure token. It runs in the `release` GitHub environment. `docs/RELEASE_SIGNING.md` describes the Azure and GitHub setup.

### Fixed
- **Signed Executable in Windows Installers:** `tauri bundle` wrote the package type into `kirja-desktop.exe` after the executable was signed, which broke the signature of the copy inside the NSIS and MSI installers. The bundler now runs with `--no-binary-patching`. kirja has no updater, the only reader of that value.

## [0.9.5] - 2026-12-21

### Changed
- **Desktop Wording:** Messages, tooltips and the About dialog describe what the app does instead of how it is built. Mentions of SQLite, triggers, Typst, base64 and "offline" are gone, and the integrity check reports how many vouchers and receipts it checked. Receipt rows in Päiväkirja and Luonnokset no longer show a shortened SHA-256; the full checksum is still in the receipt preview.
- **Desktop Layout:** A valid draft's "Valmis kirjattavaksi" status is plain text instead of a green badge. The totals in the account view, the About dialog and the invoice editor sit under a ruled line instead of in filled boxes, and dialogs no longer blur the window behind them.
- **Website Wording:** The website explains features in terms of bookkeeping instead of implementation details, and the technical details link to the architecture document. Decorative tag lines under screenshots, repeated formula lines and icons in front of feature headings are removed.

## [0.9.4] - 2026-12-21

### Added
- **MCP Tests:** A snapshot of `tools/list` for each permission mode, so that a change to a tool's name or input schema shows up in review. A matrix test calls every tool in every mode and checks that each tool works where `tools/list` shows it and is refused where it does not. Other tests send junk arguments to every parameter of every tool, invalid vouchers, paths outside `--allow-dir` and bad inline receipts.
- **CLI Tests:** A snapshot of `--help` for every subcommand. Tests for usage errors, missing or damaged `.kirja` files, `init` over an existing ledger, invalid vouchers, locked VAT periods and fiscal years, and malformed CAMT.053, CSV and Tappio files, all of which must fail with a message and without a panic. The `kirja mcp` server is also tested over real stdio pipes, including malformed and deeply nested JSON.
- **Desktop Tests:** Desktop commands are tested through Tauri's IPC layer with the arguments the UI sends. A test reads every `invoke` call in `ui/app.js` and checks that it names a registered command with all the arguments the command requires. Further tests cover the voucher, draft and reversal flow, period locks and the rule that file commands only accept paths picked in a native dialog.
- **UI Tests:** Playwright tests run the desktop UI in Chromium and WebKit against a fake backend whose data comes from the real `get_ledger_snapshot` command. They cover the F2–F9 shortcuts, the F8 drafts list, keyboard voucher entry with exact decimal amounts, backend errors and HTML escaping of ledger text. CI runs them in a separate job.

### Changed
- **Desktop Command Registration:** The list of desktop commands moves into one function that the app and the tests share, and the dialog and window commands accept any Tauri runtime. The app behaves the same.

## [0.9.3] - 2026-12-20

### Changed
- **Website Address:** The website moves to `https://kirjanpito.work/`. The old address `kirja.vinde.fi` and `www.kirjanpito.work` redirect there permanently, keeping the page path. The desktop app's and the Claude plugin's homepage links, the Windows code-signing URL, the README and the website's canonical links and sitemap use the new address.

## [0.9.2] - 2026-12-18

### Security
- **Fuzz Testing:** New cargo-fuzz targets for Tappio `.tlk`, CAMT.053 and CSV imports, MCP requests and damaged `.kirja` files. They run for a minute each on pull requests that touch these parts and for 15 minutes every night. The MCP target also checks that no request in the default draft mode can add a voucher to the ledger.
- **Dependency Policy:** `cargo-deny` checks every pull request and runs weekly. It fails on known vulnerabilities, yanked crates, licenses not allowed in `deny.toml` and crates from outside crates.io. Three advisories are ignored, each with a recorded reason: two in an XML library that Typst uses only for bibliographies, which kirja does not use, and one that marks `chrono` as unmaintained.
- **CodeQL:** GitHub CodeQL scans the Rust code and the GitHub Actions workflows on pull requests and weekly.

### Changed
- **Internal Crates:** The workspace crates are marked `publish = false`. They are not published to crates.io.
- **README for Search and New Users:** The README now opens with what kirja is and who it is for, in English and Finnish, with links to the website's guides for sole traders, companies, associations, housing companies, landlords and Tappio users. It adds a download table, an FAQ and descriptive screenshot captions, and the quickstart uses the `kirja` command. The plugin README and `ARCHITECTURE.md` link back to the user documentation.

### Fixed
- **Documentation Accuracy:** The docs no longer call kirja "compliant" with the Accounting Act; it is built around the Act's requirements but is not certified by any authority, as the new FAQ says. The README notes that unsigned release files are published when signing secrets are missing, and that what an AI assistant reads is sent to its provider. The `import-csv --vat-rate` help now lists the current rates (13.5% instead of 14% and 24%), and the retained earnings account rule is described correctly in the code.
- **Claude Plugin Owner:** The plugin marketplace and plugin manifest now name mohanjith as owner and author. They named codemasteroy before.

## [0.9.1] - 2026-12-17

### Changed
- **Dependency Updates:** `rusqlite` 0.44, `base64` 0.23, `tauri` 2.13.1 and `tauri-build` 2.8.1. Release builds use `actions/setup-node` v7.

### Fixed
- **MCP Settings on Windows:** The MCP configuration shown in the desktop app and printed by `--print-config` now has ordinary paths (`C:\\Users\\…`). Paths started with `\\\\?\\` before, which some AI assistants could not use. If you copied the old settings, copy them again. The desktop app also shows ledger paths without this prefix.

## [0.9.0] - 2026-12-17

### Added
- **Website Guides by Audience:** New Finnish pages for sole traders (*toiminimi*), limited companies (*osakeyhtiö*), associations (*yhdistys*), small housing companies (*taloyhtiö*), private landlords and people moving from Tappio. Each page says what kirja covers and what it does not.

### Changed
- **Copyright Holder:** The MIT and Apache-2.0 license files and the desktop app's copyright notice now name Mohanjith Sudirikku Hannadige. They named Code Master Oy and Osuuskunta Vinde before.

### Fixed
- **Website Legal Wording:** The site no longer says that every invoice meets the legal requirements, that the Accounting Act requires a correcting voucher for every error, or that the database triggers are statutory. It now covers loan interest, renovations and record keeping for landlords, how an association adopts light bookkeeping, and the 13-year retention of VAT documents for property investments. Reverse-charge support is described as EU purchases only, and the footer says which services receive visitor IP addresses.

## [0.8.2] - 2026-12-17

### Changed
- **Website Icons:** The GitHub and download buttons now have icons, and the download page shows the macOS, Windows and Linux logos. Screenshot tabs and feature headings use the same icons as the desktop app's sidebar, and the AI page marks each permission mode, with a warning on `--allow-direct-commit`.
- **Website Search Visibility:** Page titles, descriptions and headings now use the term people search for, *kirjanpito-ohjelma*. Screenshots load as smaller WebP images, the features page shows the reports and invoicing views, and links shared on social media get their own preview image. Subpages have breadcrumb data, and browsers without SVG icon support get a `favicon.ico`.

## [0.8.1] - 2026-12-17

### Fixed
- **`.kirja` File Icon (Desktop):** `.kirja` files now have their own document icon on macOS, Windows and Linux (`.deb`). On Linux they were shown as generic files, and the Windows `.msi` set no icon.

## [0.8.0] - 2026-12-17

### Added
- **Linux Release Signing (GPG):** The `.deb` and `.tar.gz` are now published with detached GPG signatures (`.asc`) and the public key. The key fingerprint and the verification commands are in `docs/CODE_SIGNING_POLICY.md` and on the download page.

### Fixed
- **Linux Package Details:** The `.deb` now links to the kirja website and has a full description, which was shown as `(none)`.

## [0.7.0] - 2026-12-16

### Added
- **Open `.kirja` Files from the File Manager (Desktop):** The installers now register `.kirja` files with kirja, so they open with a double-click or with *Open with* (*Avaa sovelluksessa*) on macOS, Windows and Linux (`.deb`). A file can also be given on the command line: `kirja-desktop yritys.kirja`. On macOS the running app switches to the opened ledger; on Windows and Linux it opens in a new window. Linux file managers that pass a `file://` address instead of a path are supported, and several files opened in quick succession on macOS are all handled.

### Fixed
- **Switching Ledgers (Desktop):** Opening or creating a ledger now asks first if there is unsaved input, and clears input that belonged to the previous ledger. If the new file cannot be loaded, the app stays on the ledger it was showing.
- **Confirmation Buttons (Desktop):** Saving an empty memo voucher, deleting an invoice draft and creating a credit note no longer label their confirm button *Lukitse pysyvästi*; each button now names its own action.

## [0.6.0] - 2026-12-16

### Changed
- **Ledger Design (Desktop):** The app now shares the website's ruled-ledger look: the same paper and ink colours, bundled fonts (Schibsted Grotesk and Spline Sans Mono, offline), a red double rule before the money columns and double-ruled totals, in both light and dark themes. *Päiväkirja* (`F3`) is one continuous ledger page with a sticky header and a total for the vouchers shown, instead of a card per voucher. *Tositesyöttö* (`F2`) shows debit and credit totals under their columns, and the status label says whether the voucher balances. Amounts in the journal and drafts now use thousands separators.
- **Website & README:** All desktop screenshots retaken in the new design.

## [0.5.2] - 2026-12-16

### Fixed
- **Correcting Vouchers & CAMT.053 Import in Single-Series Ledgers (Desktop):** *Korjaa* (`F3`) and the CAMT.053 import (`F6`) always requested series `KO` and `PA`, which ledgers with a single voucher series (the default for new ledgers since 0.5.0) reject. Both now use the ledger's own series.

### Changed
- **Website (`kirja.vinde.fi`):** Redesigned around the desktop app, with self-hosted fonts and new screenshots. The command line is now an optional section on `/lataa`. Headings no longer skip levels, which helps screen reader navigation.
- **Documentation:** Checked against the code and corrected for the default single `MU` series, 0-line vouchers, schema v9, the MCP permission modes and the release pipeline. The README quickstart no longer uses `--series MY`, which new ledgers reject. Agents must now bump the version in each PR with `scripts/release.sh --prepare-only` and run a security check before opening it.
- **Claude Plugin Skills:** `book-receipts` and `vat-review` no longer name a voucher series in single-series ledgers, which rejected the resulting draft.

## [0.5.1] - 2026-12-16

### Security
- **Amount Bounds & Panic-Free VAT Math:** Monetary amounts are now limited to ±999 999 999 999,99 € everywhere (`AmountOutOfRange`), and amount parsers accept plain decimals only (no `1e28` exponent notation or `1_000` digit separators). A crafted bank statement or MCP argument could previously crash the app with a `Decimal` multiplication overflow or commit an absurd immutable voucher.
- **CAMT.053 Import:** Entries in a currency other than EUR are skipped and reported instead of being booked 1:1 as euros, as are amounts with more than two decimals. Truncated XML files and files bundling statements of several accounts (IBANs) are rejected. The desktop and CLI imports now validate every entry before committing any, so a bad entry can no longer leave a half-imported statement that duplicates vouchers on retry. Skipped entries are listed in the desktop import report, the CLI output and the MCP `preview_camt053` result (`skipped_entries`).
- **CSV Import:** Amounts with more than two decimals are rejected, which also refuses an ambiguous thousands separator (`1,500` / `1.500` was booked as 1,50 €). Files are limited to 1 024 columns per row and 500 000 rows; a 25 MiB file of delimiters could exhaust memory, also through the MCP CSV tools.
- **Tappio `.tlk` Import:** Date components are range-checked (a year such as 4294969322 wrapped to 2026), and files are limited to 2 000 000 S-expression nodes and 20 000 accounts.
- **Untrusted `.kirja` Schemas:** Every SQLite connection now runs with `trusted_schema = OFF`, `SQLITE_DBCONFIG_DEFENSIVE` and `cell_size_check = ON`, so views and triggers stored in a ledger file received from someone else cannot call unsafe SQL functions, and `writable_schema` tampering is refused.
- **Release Pipeline:** Third-party GitHub Actions are pinned to commit SHAs, CI and release builds use `--locked`, the macOS build compiles before the Developer ID certificate and notarization key are imported, and the release-PR workflow no longer leaves a write token in `.git/config` while third-party build scripts run.

## [0.5.0] - 2026-12-16

### Added
- **13.5% Reduced VAT Rate (Schema v8):** Added `ALV135` (sales) and `OSTO135` (purchases) for the reduced rate that replaced 14% on 1 January 2026. Existing `.kirja` files receive both codes automatically when opened for writing; `ALV14` and `OSTO14` remain for supplies made before 2026. New *Liikekirjuri* ledgers use 13.5% on accounts `3010` and `4010`; in existing ledgers, update those accounts' name and default VAT code yourself. Also supported in Tappio `.tlk` import and the CSV import rate list.
- **Ledger-Wide Single Voucher Series (Schema v9):** A ledger can now number every voucher in one gapless series per fiscal year instead of separate *tositelajit* (#35). **New ledgers use a single `MU` series by default**; existing ledgers keep multiple series until switched. In single-series mode, a voucher or draft that names a different series is rejected with an error (it is never silently moved), while omitted series and built-in defaults (invoices, payments, year-opening `TP`, reversals `KO`, Tappio and bank imports) use the ledger's series. Switching never renumbers existing vouchers. Configure it in the desktop billing dialog, with `kirja org update --single-series MU` / `--multi-series`, `kirja init --multi-series`, or the new MCP tool `set_voucher_series_mode` (requires `--allow-direct-commit`). CLI `--series` flags and MCP `series_code` parameters now default to the ledger's series when omitted.

### Changed
- **Website (`kirja.vinde.fi`):** Documented the Claude plugin (`plugin/`, `book-receipts` and `vat-review` skills), the Tappio import review table, 0-line vouchers, *Tosite-ID*, journal sorting/filtering, trilingual FKL invoice PDFs, 13.5% VAT and credit-note VAT handling in the showcase captions, feature cards and FAQ (new VAT/credit-note entry); the FAQ now uses a two-column layout aligned with the link cards. The single long page is split into four: `/` (overview, showcase, guarantees, highlights, short FAQ), `/ominaisuudet`, `/ai` (MCP & Claude plugin) and `/lataa` (downloads & CLI quickstart), with a four-URL `sitemap.xml` and a redirect for the old `#lataa` / `#ominaisuudet` anchors.

### Fixed
- **Credit Notes in *ALV-laskelma*:** VAT on credit notes and refunds was added to the VAT totals instead of subtracted when the voucher was created through invoicing (`F9`), the desktop voucher form, `kirja voucher add` / `kirja draft add` without an explicit VAT amount, or MCP. New vouchers now store a negative VAT amount, and *ALV-laskelma* takes the sign from the posting side, so **vouchers already committed are also reported correctly**. Account balances were never affected. If you filed a VAT return from *ALV-laskelma* for a period containing credit notes, compare it with the recalculated report.

## [0.4.5] - 2026-12-16

### Changed
- **Windows Release Code Signing (Certum SimplySign):** Switched Windows release signing in CI to Certum SimplySign Cloud HSM (`kirja.exe`, `kirja-desktop.exe`, NSIS `-setup.exe`, and `.msi`) with Certum Code Signing 2021 CA chain embedding, RFC 3161 timestamping (`http://time.certum.pl/`), and `Get-AuthenticodeSignature` verification (#41).
- **Website Publisher Metadata:** Updated publisher attribution on `kirja.vinde.fi` (#40).

## [0.4.4] - 2026-12-15

### Added
- **Zero-Line Memo & Placeholder Vouchers (`kirja-core`, `kirja-storage`, `kirja-import`, `kirja-reports`, Desktop & CLI):** Allow importing and committing 0-line zero-sum vouchers (`Debit = Credit = 0,00 €`, e.g. empty memo/separator or `0,00 €` voided placeholders from legacy Tappio `.tlk` files) directly into *Päiväkirja* with full gapless numbering, immutability, and integrity verification — while continuing to strictly reject single-line (`1`-line) and unbalanced vouchers (#33). Tappio `.tlk` imports (both CLI and Desktop `F6` review table) now commit 0-line and all-`0,00 €` events directly instead of diverting them to `F8 Luonnokset`, and 0-line vouchers are cleanly rendered in Päiväkirja UI, plain-text/Typst PDF reports, single-voucher PDFs, and `paivakirja.csv`.
- **Database Primary Key (`Tosite-ID`) in *Päiväkirja* (`kirja-reports`, Desktop `F3`, CLI & MCP):** Display each voucher's unique database primary key (`vouchers.id`) in the Desktop *Päiväkirja* card header with a one-click **Kopioi** button and ID search filtering, and include `voucher_id` / `Tosite-ID` in `PaivakirjaReport` JSON, MCP `get_report`, plain-text *Päiväkirja*, and offline Typst *Päiväkirja* PDFs.

### Fixed
- **Tappio `.tlk` Import Card Spacing (`src-tauri` Desktop `F6`):** Fixed a CSS cascade override where `.checkbox-inline` collapsed the vertical margin on the single-series option checkbox flush against the primary action button, and improved overall form spacing and footer separation in the Tappio `.tlk` setup card.

## [0.4.3] - 2026-12-15

### Added
- **Official Finance Finland (FKL) SEPA Credit Transfer Invoice Form (`kirja-reports`, Desktop `F9`, CLI & MCP):** Redesigned the bottom payment slip in offline Typst invoice PDFs to match the official Finance Finland (*Finanssiala ry*) *Tilisiirtolomake* / *SEPA Credit Transfer* layout — complete with dashed tear-off line, rotated vertical title (`TILISIIRTO` / `CREDIT TRANSFER` / `GIRERING`), bordered IBAN/BIC/recipient/payer/signature/reference/due-date/Euro grid, embedded **EPC SEPA QR** code in the right-hand box, vector Code 128C barcode with copyable 54-digit virtual barcode, and official payment transmission disclaimer.
- **Trilingual Invoice PDFs (`fi` / `en` / `sv`) & Finnish Bank Name Auto-Detection (Schema v7):** Added per-invoice display language (`Suomi`, `English`, `Svenska`) localizing both the invoice body and the SEPA Credit Transfer slip, plus automatic Finnish bank name detection from BIC/IBAN (Aktia Bank, Nordea, OP, Danske Bank, S-Pankki, Ålandsbanken, Handelsbanken, POP Pankki, Säästöpankki, OmaSp, etc.) with an optional custom `bank_name` override in seller billing settings (`kirja org update --bank-name`, `kirja invoice create --language`, MCP `create_invoice_draft`, and Desktop `F9`), preserving full read-only compatibility with v1–v6 `.kirja` files.

## [0.4.2] - 2026-12-15

### Added
- **Interactive Tappio `.tlk` Pre-Import Review Table (`kirja-import`, Desktop `F6` & CLI):** Preview and edit every single Tappio event before importing — with live projected voucher numbers (`MU-0001..N`, `TP-0001`), filter pills (`Kaikki`, `Tarkistettavat`, `Valmiit`, `Luonnoksiin`, `Ohitettavat`), search, bulk actions, and an expandable inline multi-line posting editor with exact-cent balance checking. Non-committable events (empty, `0,00 €`, single-line, unbalanced, out-of-range dates, or unknown/heading accounts) now default to **`F8 Luonnokset` (`staged_vouchers`)** instead of being skipped so zero items are lost, and `kirja import-tlk` gains `--preview` and `--stage-invalid` flags (#33).

## [0.4.1] - 2026-12-15

### Fixed
- **Sequential Tappio `.tlk` Import Ordering & Diagnostics (`kirja-import`, CLI & Desktop `F6`):** Sort imported Tappio `.tlk` documents chronologically by `(date, original_number)` by default (with an option to preserve original `TLK-1..N` order) so assigned `MU` voucher numbers stay strictly sequential in both *Päiväkirja* and statutory PDF reports; restrict automatic `TP` opening-balance routing to event `0` or `start_date` `"alkusaldo"` entries; and surface a complete import report/log listing total parsed events, per-series counts, warnings, and every skipped empty/zero-euro/single-line event with its exact reason instead of skipping silently (#33).
- **Atomic Batch Commits (`kirja-storage`):** Validate all `.tlk` voucher drafts upfront (reporting any failing voucher reference) and commit them atomically in a single `BEGIN IMMEDIATE` SQLite transaction, while switching the active desktop fiscal year to the imported period.

### Added
- **Journal Sorting, Series Filter & Reference Search (*Päiväkirja* — `F3`):** Added a persistent sort selector (`Tositenumero` newest/oldest first and `Päivämäärä` newest/oldest first, defaulting to sequential voucher-number order per series), a per-series filter with live counts and summary breakdown, and expanded search matching voucher references (`TLK-#`), dates, and account codes (#33, #35).
- **Single-Series Tappio Import Option:** Added an optional single-series mode in Desktop `F6` and `kirja import-tlk --single-series` (plus `--sort-by chronological|original-number`) for users who prefer Tappio-style unified `MU` numbering (#35).

## [0.4.0] - 2026-12-15

### Added
- **Offline Finvoice 3.0 XML Export (`kirja-reports`, Desktop `F9`, CLI & MCP):** Export Finnish sales invoices (`INV01`) and credit notes (`INV02`) as UTF-8 Finvoice 3.0 XML e-invoice files with `MessageTransmissionDetails`, `SellerPartyDetails`, `BuyerPartyDetails`, `VatSpecificationDetails`, `InvoiceRow`, and `EpiDetails` (`SPY`/`ISO` reference schemes) via the `XML` button in `F9 Laskutus`, `kirja invoice finvoice`, and MCP `export_invoice_finvoice`.
- **EPC SEPA Credit Transfer QR Code (`EPC069-12 v002`):** Pure-Rust, zero-dependency, integer-only ISO/IEC 18004 QR Code Model 2 encoder (`kirja-core::qr`, Versions 1–13, EC Level M) embedding a scannable vector **EPC SEPA QR** code alongside the Code 128C barcode in offline Typst invoice PDFs, live in the Desktop `F9` invoice editor, in `kirja invoice show` / `kirja ref --epc-name`, and in MCP `get_invoice`.
- **Editable Customer Contacts & E-Invoice Routing (Schema v6):** Edit saved customer contacts in place via the `Muokkaa` action in the Desktop *Asiakkaat* modal, `kirja contact update`, and MCP `update_contact`. Added backward-compatible schema v6 optional `einvoice_address` (OVT / IBAN) and `einvoice_operator` (BIC / operator OVT) fields on both `organization` and `contacts` (preserving full read-only compatibility with v1–v5 `.kirja` files).

## [0.3.0] - 2026-12-15

### Added
- **Open Receivables & Aging (*Myyntireskontra*):** Live exact-`Decimal` open receivables summary with overdue days and aging buckets (*Erääntymättömät*, *1–30 pv*, *31–60 pv*, *61+ pv*) in the desktop `F9 Laskutus` KPI bar, `kirja invoice receivables`, and MCP `get_receivables_summary`.
- **One-Click Payment Settlement (`PA` Vouchers):** Settle issued invoices via the desktop `Kirjaa maksu` modal, `kirja invoice pay`, or MCP `record_invoice_payment`, atomically committing balanced bank receipt vouchers (`D 1910 / C 1701` for accrual invoices; `D 1910 / C revenue + VAT` for cash-basis invoices) and linking `payment_voucher_id` (schema v5, backward-compatible with v1–v4 `.kirja` files).
- **Automatic Bank Statement Reconciliation (CAMT.053 & CSV):** Incoming bank payments automatically match open sales invoices across spaces, 20-digit zero-padded bank references, and domestic ↔ ISO 11649 `RF` references — routing accrual payments to `1701` (`ALV 0 %`), highlighting partial/overpayment discrepancies without silently closing them, and marking exact matches `Maksettu` on commit across Desktop (`F6`), CLI (`import-csv` / `import-camt`), and MCP previews.
- **Website & 2x Retina Screenshots:** Added the `Laskutus` (`F9`) showcase screenshot (`08-invoicing.png`), refreshed the `CSV-tuonti` (`F6`) screenshot (`04-csv-import.png`) with live invoice match pills, and updated `website/index.html` and `README.md`.

## [0.2.0] - 2026-12-15

### Added
- **Finnish Invoicing (`Laskutus` — `F9`):** Create, edit, finalize, mark paid, and credit Finnish sales invoices (*lasku*) and credit notes (*hyvityslasku*) directly inside `.kirja` files (schema v4, backward-compatible with v1–v3 ledgers).
- **Finnish Reference Numbers & Virtual Barcodes (`kirja-core`):** Pure-Rust generation and validation for domestic Finnish reference numbers (*viitenumero*, 7-3-1 Mod-10), ISO 11649 `RF` creditor references (Mod-97), Finnish IBANs, 54-digit Finance Finland virtual barcodes (Version 4 & Version 5), and ISO/IEC 15417 Code 128 Set C barcodes.
- **Offline Typst Invoice PDFs (`kirja-reports`):** 100% offline A4 Finnish invoice PDF rendering with seller/buyer blocks, *ALV-erittely*, *Tilisiirtolomake*, copy-pasteable 54-digit *Virtuaaliviivakoodi*, and a pure-vector Code 128 Set C barcode.
- **Closed-Loop Accounting & Immutability (`kirja-storage`):** Finalizing an invoice locks its lines/amounts via SQLite immutability triggers and optionally stages a pending `MY` voucher (`F8`), commits an immutable `MY` voucher with the PDF archived in the SHA-256 receipt vault, or issues PDF-only for cash-basis bookkeeping.
- **Seller Billing Profile & Saved Contacts:** Editable seller billing metadata (IBAN, BIC, address, VAT ID, payment terms, late interest) and reusable customer contacts across desktop UI, CLI (`kirja org`, `kirja contact`, `kirja invoice`, `kirja ref`), and local MCP server (`compute_finnish_reference`, `list_contacts`, `create_contact`, `list_invoices`, `get_invoice`, `create_invoice_draft`, `delete_invoice_draft`, `export_invoice_pdf`, `finalize_invoice`).

## [0.1.10] - 2026-12-15

### Fixed
- Fixed Windows NSIS & MSI installer bundling in release CI by quoting `--bundles 'nsis,msi'` for PowerShell.
- Cleaned up website showcase tab badges and added cache busting for static website assets.

### Changed
- Made Windows code signing (Azure OIDC login, Microsoft Artifact Signing, and Authenticode verification) non-blocking in release CI so unsigned Windows artifacts are still uploaded to the GitHub Release with warnings if signing fails.

## [0.1.8] - 2026-12-15

### Changed
- Streamlined and decluttered all desktop screens (`F2`–`F8`) with a unified calm design system: monochrome sidebar icons with borderless right-aligned `F2`–`F8` hints, ghost inline actions across *Päiväkirja*, *Tilikartta*, *Tositesyöttö*, and *Luonnokset*, compact `Vie` / `Lisää` export dropdowns, segmented tabs for *Tuonti* (`CSV-tiliote`, `CAMT.053 XML`, `Tappio .tlk`), paper-toned report previews in light mode, and outlined danger buttons in *Tarkistus & lukitus*.
- Refreshed all 2x Retina desktop screenshots (including a new Dark Mode showcase screenshot) across `docs/screenshots/` and the website.

## [0.1.7] - 2026-12-15

### Added
- Full dark mode support (`System`, `Light`, and `Dark`) across all desktop views, modals, tables, and the calendar popover, with native Tauri window theme syncing and zero-flash startup.
- In-app **About & Release Notes** dialog (`Tietoja & julkaisutiedot`) accessible from the sidebar footer version badge and the `Tiedosto` menu, displaying the installed version, `.kirja` schema version, and offline release notes.
- `Ctrl+O` / `⌘O` keyboard shortcut to open a `.kirja` ledger file.
- Release automation (`scripts/release.sh` and `Cut Release PR` workflow) plus CI version parity and tag/changelog guards.

### Changed
- Decluttered the desktop topbar into a slimmer, theme-harmonized header: full filesystem paths moved to hover tooltips (showing a compact filename pill inline) and infrequent file/fiscal-year actions consolidated into a `Tiedosto` dropdown menu.
- Synchronized `Cargo.toml` and `src-tauri/tauri.conf.json` package versions with release tags.

## [0.1.6] - 2026-12-15

### Added
- Inline base64 receipt uploads (`receipt_files`) in the local MCP server so AI assistants can attach receipts to staging drafts without configuring `--allow-dir`.
- Native folder picker in the desktop F8 MCP configuration card for managing `--allow-dir` directories.

## [0.1.5] - 2026-12-13

### Fixed
- Rendered committed and staged PDF/image receipts via a read-only `kirja-receipt://` custom URI scheme so embedded PDF previews load reliably inside WebKit/WebView2 without `blob:` CSP issues.

## [0.1.4] - 2026-12-13

### Added
- **Vuokraustoiminta** (rental property / landlord) Finnish chart of accounts template alongside `Liikekirjuri`, `Yhdistys`, and `AsuntoOy`.
- Custom account creation and editing directly in the *Tilikartta* view while preserving immutability of existing postings.

### Changed
- Refined modal spacing, grid alignment, and form styling across desktop dialogs.

## [0.1.3] - 2026-12-12

### Added
- Live per-account entry counts and running balances in the *Tilikartta* (Chart of Accounts) table.
- Side-by-side account ledger drill-down panel with date range filters, KPI totals, and one-click jump to journal vouchers.

## [0.1.2] - 2026-12-12

### Fixed
- Automatically refreshed the *Luonnokset & MCP* (F8) view on window focus and periodic polling so drafts staged by external MCP/CLI clients appear immediately.
- Scoped **Commit All** (`Kirjaa kaikki valmiit`) strictly to the visible reviewed draft IDs.

## [0.1.1] - 2026-12-12

### Security
- Hardened MCP `--allow-dir` path confinement and prevented accidental file clobbering on PDF exports.
- Strengthened SQLite immutability trigger verification (verifying exact trigger SQL bodies) and blocked locked-period line inserts and account reclassifications.
- Hardened Typst comment escaping, CSV formula neutralization, Tauri IPC path approval checks, and desktop CSP.

## [0.1.0] - 2026-12-12

### Added
- Local `stdio` Model Context Protocol (MCP) server (`kirja mcp` / `kirja-desktop mcp`) for read-only statutory audit/reporting and mutable staging voucher drafts.
- Mutable staging voucher drafts (`tositeluonnokset`) with human-in-the-loop review and atomic promotion into the immutable ledger via the new **F8 Luonnokset & MCP** desktop view and `kirja draft` CLI subcommands.

## [0.0.3] - 2026-12-12

### Changed
- Updated cross-platform release CI to publish artifacts for every platform build that succeeds instead of blocking the entire release on a single platform failure.

## [0.0.2] - 2026-12-11

### Added
- Native Tauri v2 desktop installers (`.dmg` on macOS, `.exe`/`.msi` on Windows, `.deb` on Linux) with macOS notarization and Microsoft Artifact Signing support.
- Embedded receipt attachment/preview/export UI, single-voucher PDF/CSV/JSON exports, and one-click auditor `.zip` package export (*Tilintarkastuspaketti*).
- Finnish marketing & documentation site (`website/`).

## [0.0.1] - 2026-12-11

### Added
- Initial release of **`kirja`** — local-first Finnish double-entry bookkeeping compliant with *Kirjanpitolaki 1336/1997*.
- Exact `Decimal` arithmetic (`kirja-core`), single-file `.kirja` SQLite vault with immutability triggers and SHA-256 receipt deduplication (`kirja-storage`).
- Legacy Windows-1252 Tappio `.tlk`, ISO 20022 `CAMT.053` XML, and configurable CSV bank statement importers (`kirja-import`).
- Offline embedded Typst PDF statutory reports (*Päiväkirja*, *Pääkirja*, *Tuloslaskelma*, *Tase*, *ALV-laskelma*) (`kirja-reports`).
- Command-line interface (`kirja-cli`) and keyboard-first Tauri v2 desktop application (`kirja-desktop`).
