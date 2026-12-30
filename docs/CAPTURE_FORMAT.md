# Receipt package format (`.kuitti`), versions 1 and 2

A receipt package carries one purchase from a phone to kirja: the receipt files and what the user typed about them. Version 2 carries one work trip instead: the facts of a travel claim (*matkalasku*), with or without receipts. A package holds no accounts, VAT codes, postings, travel rates or allowances. Importing one creates a draft (`F8`) that a person completes and approves.

`crates/kirja-capture` reads and writes the format. The package is neither encrypted nor signed. The checksums catch damage, not forgery, so importers treat every package as untrusted.

## Layout

| Bytes | Content |
|---|---|
| 8 | `KIRJACAP` (ASCII) |
| 1 | Format version: `1` for a purchase, `2` for a trip |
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
| `trip` | version 2 only | The trip, see below. A version 2 package without it is refused |
| `receipts` | yes | 1–10 objects, or 0–10 with a `trip`, with `filename`, `mime_type` (`application/pdf`, `image/jpeg` or `image/png`), `byte_size` and `sha256` (lowercase hex) |

Readers ignore unknown fields, so `trip` means nothing in version 1. A change that old readers must not ignore needs a new format version. Purchases are still written as version 1, so an older kirja can import them.

### `trip`

With a `trip`, `date`, `amount` and `description` must be missing.

| Field | Required | Value |
|---|---|---|
| `traveller` | yes | Name, up to 100 characters |
| `purpose`, `destination`, `transport` | yes | Up to 200 characters each |
| `route` | no | Up to 200 characters |
| `start`, `end` | yes | Local time without an offset, `YYYY-MM-DDTHH:MM`. The trip lasts at most 100 days |
| `kilometres` | no | Driven in the traveller's own car, as a string with a dot, at most one decimal and no extra zeros: `"120.5"`. At most `"10000"` |
| `passengers` | no | 0–8, whose transport is the employer's responsibility. Needs `kilometres` |
| `free_meals` | no | The free meals, 0–9, of each travel day: a list with one number for every 24 hours from `start` (real hours, also when the clocks change), the last of which may be shorter. The user claims per diems only if the field is there |
| `costs` | no | Up to 30 objects with `description` (1–200 characters) and `amount` (as above, including VAT): what the traveller paid |

At least one of `kilometres`, `free_meals` and `costs` must be there.

## Limits

- Header 64 KiB, each receipt 25 MiB, all receipts 50 MiB.
- Filenames are plain names of up to 200 bytes whose extension matches the type.
- Texts and filenames contain no control characters or bidirectional overrides.
- Each file starts with the signature of its type.

## Import

- The draft gets `date`, or else the local date of `captured_at`, and goes to the open fiscal year containing it. Without one, the import is refused.
- For a trip, the date is the last day of the trip.
- A package whose `id` was already imported is skipped. Deleting its draft makes it possible to import it again.
- For a purchase, the draft has no posting lines and cannot be approved until someone adds them. When it is opened for editing, the desktop app offers lines with the receipt's total, and the accounts of the latest voucher with the same description, or else from the same seller, in this fiscal year and the one before. If that voucher has one VAT rate, VAT is split from the total. An amount is never read from `note`.
- For a trip, kirja calculates the allowances and makes the same draft as *Matkalasku…* (`F2`) in the desktop app: posting lines with the suggested accounts, and the claim as a PDF next to the receipts. The costs get the VAT code of the travel account, to be checked against the receipts. If the chart has no travel accounts, the draft has the PDF but no lines. If the allowances can't be calculated, for example for a travel day that is in two years, it has only the receipts, and the facts are in the notes. The notes tell the reason, and a person must add the lines.
