//! Legacy Tappio `.tlk` import: decoding, S-expression parsing and voucher planning.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(ledger) = kirja_import::parse_tlk_bytes(data) {
        let _ = ledger.to_kirja_accounts();
        let _ = ledger.to_voucher_drafts("fy-fuzz", "MU");
    }
});
