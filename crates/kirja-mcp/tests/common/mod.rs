//! Shared helpers for the `kirja-mcp` integration tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use kirja_core::TemplateKind;
use kirja_mcp::{McpServer, McpServerConfig};
use kirja_storage::{InitLedgerParams, LedgerStore};
use serde_json::{json, Value};

/// The four permission modes a client can start the server in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `--read-only`
    ReadOnly,
    /// default: staging drafts, no `--allow-dir`
    Staging,
    /// default plus `--allow-dir <dir>`
    StagingAllowDir,
    /// `--allow-direct-commit --allow-dir <dir>`
    DirectCommit,
}

impl Mode {
    pub const ALL: [Mode; 4] = [
        Mode::ReadOnly,
        Mode::Staging,
        Mode::StagingAllowDir,
        Mode::DirectCommit,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Mode::ReadOnly => "read-only",
            Mode::Staging => "staging",
            Mode::StagingAllowDir => "staging-allow-dir",
            Mode::DirectCommit => "direct-commit",
        }
    }

    pub fn config(self, ledger: &Path, allowed_dir: &Path) -> McpServerConfig {
        let dirs = match self {
            Mode::ReadOnly | Mode::Staging => Vec::new(),
            Mode::StagingAllowDir | Mode::DirectCommit => vec![allowed_dir.to_path_buf()],
        };
        McpServerConfig {
            ledger_path: ledger.to_path_buf(),
            read_only: self == Mode::ReadOnly,
            allow_direct_commit: self == Mode::DirectCommit,
            allowed_dirs: dirs,
        }
    }
}

/// A fresh single-series ledger in its own temp dir, plus an `allowed/` subdirectory
/// that `--allow-dir` modes are confined to.
pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub ledger: PathBuf,
    pub allowed: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("testi.kirja");
        LedgerStore::create(
            &ledger,
            InitLedgerParams {
                org_name: "MCP Testi Oy".into(),
                business_id: Some("1234567-8".into()),
                domicile: Some("Helsinki".into()),
                template: TemplateKind::Liikekirjuri,
                fiscal_year_name: "Tilikausi 2026".into(),
                fiscal_year_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                fiscal_year_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            },
        )
        .unwrap();
        let allowed = dir.path().join("allowed");
        std::fs::create_dir(&allowed).unwrap();
        Self {
            dir,
            ledger,
            allowed,
        }
    }

    pub fn server(&self, mode: Mode) -> McpServer {
        McpServer::new(mode.config(&self.ledger, &self.allowed))
    }
}

pub fn rpc(server: &mut McpServer, method: &str, params: Value) -> Value {
    server
        .handle_message(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .expect("request with an id must get a response")
}

/// Call a tool and return the `result` object (with `isError`, `structuredContent`, ...).
/// Panics if the server answered with a JSON-RPC error instead of a tool result.
pub fn call(server: &mut McpServer, name: &str, arguments: Value) -> Value {
    let resp = rpc(
        server,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    );
    assert!(
        resp.get("error").is_none(),
        "tools/call {name} returned a JSON-RPC error: {resp}"
    );
    resp["result"].clone()
}

pub fn tool_names(server: &mut McpServer) -> Vec<String> {
    rpc(server, "tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

/// The text of a tool result's first content block (used in assertion messages).
pub fn text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}
