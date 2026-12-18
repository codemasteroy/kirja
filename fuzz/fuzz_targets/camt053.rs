//! ISO 20022 CAMT.053 bank statement import.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(xml) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(stmt) = kirja_import::parse_camt053(xml) {
        let _ = stmt.skipped_entries();
    }
});
