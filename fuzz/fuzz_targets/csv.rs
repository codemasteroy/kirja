//! CSV bank statement import: inspection (encoding, delimiter, column guessing) and parsing
//! with the suggested mapping, as the MCP and desktop import flows do.
#![no_main]

use kirja_import::{inspect_csv_bytes, parse_csv_statement_bytes, CsvColumnMapping};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for has_header in [true, false] {
        let Ok(inspection) = inspect_csv_bytes(data, None, has_header) else {
            continue;
        };
        let _ = parse_csv_statement_bytes(data, &inspection.suggested_mapping);
    }
    let _ = parse_csv_statement_bytes(
        data,
        &CsvColumnMapping {
            amount_column: Some(1),
            ..Default::default()
        },
    );
});
