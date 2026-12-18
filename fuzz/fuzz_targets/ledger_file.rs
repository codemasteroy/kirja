//! Opening an untrusted or corrupted `.kirja` file read-only and running the integrity audit.
//! The input is a list of byte patches applied to a valid ledger, so mutations reach past
//! SQLite's header checks into the schema, triggers and ledger rows.
#![no_main]

use std::sync::OnceLock;

use chrono::NaiveDate;
use kirja_core::TemplateKind;
use kirja_storage::{InitLedgerParams, LedgerStore};
use libfuzzer_sys::fuzz_target;

fn template_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("template.kirja");
        let store = LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Fuzz Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Yhdistys,
                fiscal_year_name: "Tilikausi 2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .expect("create ledger");
        drop(store);
        std::fs::read(&path).expect("read template ledger")
    })
}

fuzz_target!(|data: &[u8]| {
    let mut db = template_bytes().to_vec();
    // Each 5-byte chunk is a patch: 4-byte little-endian offset, then the replacement byte.
    for &[a, b, c, d, value] in data.as_chunks::<5>().0 {
        let offset = u32::from_le_bytes([a, b, c, d]) as usize;
        let len = db.len();
        db[offset % len] = value;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("input.kirja");
    std::fs::write(&path, &db).expect("write input");
    if let Ok(store) = LedgerStore::open_read_only(&path) {
        let _ = store.verify_integrity();
    }
});
