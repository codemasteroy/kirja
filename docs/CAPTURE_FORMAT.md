# Receipt package format (`.kuitti`), version 1

A receipt package carries one purchase from a phone to kirja: the receipt files and what the user typed about them. It holds no accounts, VAT codes or postings. Importing one creates a draft (`F8`) that a person completes and approves.

`crates/kirja-capture` reads and writes the format. The package is neither encrypted nor signed. The checksums catch damage, not forgery, so importers treat every package as untrusted.

## Layout

| Bytes | Content |
|---|---|
| 8 | `KIRJACAP` (ASCII) |
| 1 | Format version, `1` |
| 4 | Header length, unsigned big-endian |
| *header length* | Header, UTF-8 JSON |
| the rest | Receipt files, uncompressed, in header order with nothing between or after them |

## Header

| Field | Required | Value |
|---|---|---|
| `id` | yes | UUID, chosen once per purchase and kept when the package is sent again |
| `captured_at` | yes | RFC 3339 time with the phone's UTC offset, in whole minutes |
| `date` | no | Date on the receipt, `YYYY-MM-DD` |
| `amount` | no | Total including VAT in euros, as a string with two decimals: `"12.50"`. From `"0.01"` to `"999999999999.99"` |
| `description` | no | One line, up to 200 characters |
| `note` | no | Up to 2,000 characters; line breaks (`\n`) allowed |
| `receipts` | yes | 1–10 objects with `filename`, `mime_type` (`application/pdf`, `image/jpeg` or `image/png`), `byte_size` and `sha256` (lowercase hex) |

Readers ignore unknown fields. A change that old readers must not ignore needs a new format version.

## Limits

- Header 64 KiB, each receipt 25 MiB, all receipts 50 MiB.
- Filenames are plain names of up to 200 bytes whose extension matches the type.
- Texts and filenames contain no control characters or bidirectional overrides.
- Each file starts with the signature of its type.

## Import

- The draft gets `date`, or else the local date of `captured_at`, and goes to the open fiscal year containing it. Without one, the import is refused.
- A package whose `id` was already imported is skipped. Deleting its draft makes it possible to import it again.
- The draft has no posting lines and cannot be approved until someone adds them. When it is opened for editing, the desktop app offers lines with the receipt's total, and the accounts of the latest voucher with the same description in the fiscal year. An amount is never read from `note`.
