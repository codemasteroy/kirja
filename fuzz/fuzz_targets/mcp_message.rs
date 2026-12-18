//! MCP JSON-RPC dispatcher in the default staging-drafts mode, against a fresh ledger.
//! Checks that hostile requests never panic and that the immutable ledger stays intact.
#![no_main]

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use chrono::NaiveDate;
use kirja_core::TemplateKind;
use kirja_mcp::{McpServer, McpServerConfig};
use kirja_storage::{InitLedgerParams, LedgerStore};
use libfuzzer_sys::fuzz_target;

struct Harness {
    _dir: tempfile::TempDir,
    path: PathBuf,
    server: McpServer,
}

fn harness() -> &'static Mutex<Harness> {
    static HARNESS: OnceLock<Mutex<Harness>> = OnceLock::new();
    HARNESS.get_or_init(|| {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("fuzz.kirja");
        LedgerStore::create(
            &path,
            InitLedgerParams {
                org_name: "Fuzz Oy".into(),
                business_id: None,
                domicile: None,
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "Tilikausi 2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .expect("create ledger");
        let server = McpServer::new(McpServerConfig {
            ledger_path: path.clone(),
            read_only: false,
            allow_direct_commit: false,
            allowed_dirs: Vec::new(),
        });
        Mutex::new(Harness {
            _dir: dir,
            path,
            server,
        })
    })
}

fuzz_target!(|data: &[u8]| {
    let Ok(msg) = serde_json::from_slice::<serde_json::Value>(data) else {
        return;
    };
    let mut h = harness().lock().unwrap_or_else(|e| e.into_inner());
    let _ = h.server.handle_message(msg);

    // Staging mode must never commit vouchers to the immutable ledger.
    let store = LedgerStore::open_read_only(&h.path).expect("ledger still opens");
    for fy in store.list_fiscal_years().expect("list fiscal years") {
        let vouchers = store
            .list_vouchers(&fy.id, None, None)
            .expect("list vouchers");
        assert!(
            vouchers.is_empty(),
            "staging-mode MCP request committed a voucher"
        );
    }
});
