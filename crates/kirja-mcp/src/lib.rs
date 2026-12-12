//! Local `stdio` Model Context Protocol (MCP) server for `kirja`.
//!
//! Designed around Finnish Accounting Act (*Kirjanpitolaki 1336/1997*) immutability:
//! - Default mode is **read-only on the immutable statutory ledger** (`vouchers`, `fiscal_years`,
//!   `vat_periods`, `receipts`) while allowing AI assistants to create, edit, and attach receipts
//!   to **mutable staging voucher drafts** (`staged_vouchers`) for human review and commit in the
//!   `kirja` desktop app (`F8` *Luonnokset*) or via `kirja draft commit`.
//! - `--read-only` disables all mutations (including staging drafts and PDF exports).
//! - `--allow-direct-commit` explicitly opts into direct immutable commits/reversals.
//! - Irreversible period locks (`lock-period`, `lock-vat`) are never exposed via MCP.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{anyhow, bail, Context, Result};
use chrono::NaiveDate;
use kirja_core::{
    compute_vat_from_net, format_fi_eur, normalize_eur, parse_eur, split_gross_to_net_and_vat,
    AccountType, PeriodStatus, ReceiptMimeType, Side, StagedVoucher, StagedVoucherInput,
    StagedVoucherStatus, VoucherDraft, VoucherLineDraft, MAX_RECEIPT_BYTES,
};
use kirja_import::{
    inspect_csv_bytes, parse_camt053, parse_csv_statement_bytes, parse_delimiter_spec,
    resolve_column_spec, CamtMappingRule, CsvImportDefaults,
};
use kirja_reports::{generate_report_json, generate_report_pdf, generate_report_text, ReportKind};
use kirja_storage::{LedgerStore, REQUIRED_TRIGGERS};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};

/// Maximum JSON-RPC request line length accepted over stdio (4 MiB).
const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum file size accepted when reading local CSV or CAMT.053 statements via MCP (25 MiB).
const MAX_IMPORT_FILE_BYTES: usize = 25 * 1024 * 1024;

/// Configuration for the local `kirja` MCP server.
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    pub ledger_path: PathBuf,
    /// When `true`, disables all write tools including staging drafts and PDF exports,
    /// and opens the SQLite database with `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`.
    pub read_only: bool,
    /// When `true` (and `read_only` is `false`), enables direct immutable voucher commits,
    /// reversals, and receipt attachments on committed vouchers.
    pub allow_direct_commit: bool,
    /// Optional explicit allowlist of local directories that MCP file tools (CSV/CAMT inspection,
    /// receipt attachment, PDF export) are permitted to access. Empty by default (no arbitrary
    /// host filesystem access).
    pub allowed_dirs: Vec<PathBuf>,
}

impl McpServerConfig {
    pub fn can_write_staging(&self) -> bool {
        !self.read_only
    }

    pub fn can_direct_commit(&self) -> bool {
        !self.read_only && self.allow_direct_commit
    }

    pub fn has_allowed_dirs(&self) -> bool {
        !self.allowed_dirs.is_empty()
    }

    pub fn mode_label(&self) -> &'static str {
        if self.read_only {
            "read-only"
        } else if self.allow_direct_commit {
            "direct-commit"
        } else {
            "staging-drafts"
        }
    }
}

/// Build a ready-to-paste MCP client configuration snippet (`mcpServers`) for Claude Desktop,
/// Cursor, T3 Code, or other local `stdio` MCP hosts.
pub fn build_client_config_json(
    command: &str,
    ledger_path: &Path,
    read_only: bool,
    allow_direct_commit: bool,
    allowed_dirs: &[PathBuf],
) -> Value {
    let mut args = vec!["mcp".to_string(), ledger_path.display().to_string()];
    if read_only {
        args.push("--read-only".to_string());
    } else if allow_direct_commit {
        args.push("--allow-direct-commit".to_string());
    }
    for dir in allowed_dirs {
        args.push("--allow-dir".to_string());
        args.push(dir.display().to_string());
    }
    json!({
        "mcpServers": {
            "kirja": {
                "command": command,
                "args": args
            }
        }
    })
}

/// Run the JSON-RPC 2.0 MCP server over `stdin`/`stdout` (newline-delimited JSON).
///
/// Validates that the `.kirja` ledger file exists and can be opened before entering the loop.
pub fn run_stdio_server(config: McpServerConfig) -> Result<()> {
    // Verify the ledger opens cleanly up front so misconfigured paths fail loudly on stderr.
    let _ = if config.read_only {
        LedgerStore::open_read_only(&config.ledger_path)
    } else {
        LedgerStore::open(&config.ledger_path)
    }
    .with_context(|| {
        format!(
            "failed to open .kirja ledger at '{}'",
            config.ledger_path.display()
        )
    })?;

    let mut server = McpServer::new(config);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut out = stdout.lock();
    let mut line_buf = Vec::new();

    loop {
        line_buf.clear();
        let mut oversized = false;
        loop {
            let available = match reader.fill_buf() {
                Ok(buf) => buf,
                Err(e) => {
                    eprintln!("[kirja-mcp] stdin read error: {e}");
                    return Ok(());
                }
            };
            if available.is_empty() {
                break;
            }
            if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
                let to_take = nl_pos + 1;
                if !oversized && line_buf.len() + to_take <= MAX_RPC_LINE_BYTES {
                    line_buf.extend_from_slice(&available[..to_take]);
                } else {
                    oversized = true;
                }
                reader.consume(to_take);
                break;
            } else {
                let n = available.len();
                if !oversized && line_buf.len() + n <= MAX_RPC_LINE_BYTES {
                    line_buf.extend_from_slice(available);
                } else {
                    oversized = true;
                }
                reader.consume(n);
            }
        }

        if line_buf.is_empty() && !oversized {
            break;
        }

        let response = if oversized {
            Some(jsonrpc_error(
                Value::Null,
                -32600,
                &format!("Request exceeds maximum allowed size ({MAX_RPC_LINE_BYTES} bytes)"),
            ))
        } else {
            let line = match std::str::from_utf8(&line_buf) {
                Ok(s) => s,
                Err(e) => {
                    let resp = jsonrpc_error(
                        Value::Null,
                        -32700,
                        &format!("Invalid UTF-8 in request: {e}"),
                    );
                    writeln!(out, "{}", serde_json::to_string(&resp)?)?;
                    out.flush()?;
                    continue;
                }
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(msg) => server.handle_message(msg),
                Err(e) => Some(jsonrpc_error(
                    Value::Null,
                    -32700,
                    &format!("Parse error: {e}"),
                )),
            }
        };

        if let Some(resp) = response {
            let encoded = serde_json::to_string(&resp)?;
            writeln!(out, "{encoded}")?;
            out.flush()?;
        }
    }

    Ok(())
}

/// Stateful JSON-RPC 2.0 dispatcher for the `kirja` MCP server.
pub struct McpServer {
    config: McpServerConfig,
}

impl McpServer {
    pub fn new(config: McpServerConfig) -> Self {
        Self { config }
    }

    /// Process a single parsed JSON-RPC message. Returns `None` for notifications.
    pub fn handle_message(&mut self, msg: Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = match msg.get("method").and_then(Value::as_str) {
            Some(m) => m,
            None => {
                return id.map(|req_id| {
                    jsonrpc_error(req_id, -32600, "Invalid Request: missing 'method'")
                });
            }
        };
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no `id` and expect no response.
        let req_id = id?;

        match method {
            "initialize" => Some(jsonrpc_result(req_id, self.handle_initialize(&params))),
            "ping" => Some(jsonrpc_result(req_id, json!({}))),
            "resources/list" => Some(jsonrpc_result(req_id, self.handle_resources_list())),
            "resources/read" => match self.handle_resources_read(&params) {
                Ok(res) => Some(jsonrpc_result(req_id, res)),
                Err(e) => Some(jsonrpc_error(req_id, -32602, &e.to_string())),
            },
            "tools/list" => Some(jsonrpc_result(req_id, self.handle_tools_list())),
            "tools/call" => match self.handle_tools_call(&params) {
                Ok(res) => Some(jsonrpc_result(req_id, res)),
                Err(e) => Some(jsonrpc_error(req_id, -32602, &e.to_string())),
            },
            other => Some(jsonrpc_error(
                req_id,
                -32601,
                &format!("Method not found: '{other}'"),
            )),
        }
    }

    fn handle_initialize(&self, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("2024-11-05");
        let protocol_version = match requested {
            "2025-03-26" | "2024-11-05" => requested,
            _ => "2024-11-05",
        };

        let mode_note = match self.config.mode_label() {
            "read-only" => "Server is running in strict READ-ONLY mode (no ledger or draft mutations).",
            "direct-commit" => "Server is running with DIRECT-COMMIT enabled. Prefer staging drafts via create_staged_voucher unless the user explicitly asked to commit immediately.",
            _ => "Server is running in STAGING-DRAFTS mode (default): the immutable statutory ledger is read-only; create proposed entries with create_staged_voucher (including notes explaining account/VAT choices) so the human bookkeeper can review and approve them in the kirja desktop app (F8 Luonnokset) or via `kirja draft commit`.",
        };

        json!({
            "protocolVersion": protocol_version,
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false }
            },
            "serverInfo": {
                "name": "kirja",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": format!(
                "kirja is a Finnish double-entry bookkeeping system compliant with Kirjanpitolaki 1336/1997. \
                 Always use exact decimal strings for EUR amounts (e.g. \"125.50\", never floats) and call `compute_vat` for Finnish VAT splits (25.5%, 14%, 10%). \
                 Committed vouchers are strictly immutable and cannot be edited or deleted. {mode_note}"
            )
        })
    }

    fn handle_resources_list(&self) -> Value {
        json!({
            "resources": [
                {
                    "uri": "kirja://overview",
                    "name": "Ledger Overview",
                    "description": "Organization metadata, fiscal years, voucher series, VAT period locks, and counts.",
                    "mimeType": "application/json"
                },
                {
                    "uri": "kirja://accounts",
                    "name": "Chart of Accounts (Tilikartta)",
                    "description": "Complete Finnish chart of accounts with types, headings, and default VAT codes.",
                    "mimeType": "application/json"
                },
                {
                    "uri": "kirja://vat-codes",
                    "name": "Finnish VAT Codes (ALV-koodit)",
                    "description": "Configured Finnish VAT rates, directions, and VAT ledger accounts.",
                    "mimeType": "application/json"
                },
                {
                    "uri": "kirja://drafts",
                    "name": "Pending Staging Drafts (Luonnokset)",
                    "description": "Mutable staging voucher drafts awaiting human review and commit.",
                    "mimeType": "application/json"
                }
            ]
        })
    }

    fn handle_resources_read(&self, params: &Value) -> Result<Value> {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing required parameter 'uri'"))?;

        let store = self.open_store()?;
        let data = match uri {
            "kirja://overview" => self.build_overview(&store)?,
            "kirja://accounts" => json!({ "accounts": store.list_accounts()? }),
            "kirja://vat-codes" => json!({ "vat_codes": store.list_vat_codes()? }),
            "kirja://drafts" => {
                let drafts =
                    store.list_staged_vouchers(None, Some(StagedVoucherStatus::Pending))?;
                let enriched = drafts
                    .into_iter()
                    .map(|d| enrich_staged_voucher(&store, d))
                    .collect::<Result<Vec<_>>>()?;
                json!({ "pending_drafts": enriched })
            }
            other => bail!("unknown resource URI: '{other}'"),
        };

        Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": serde_json::to_string_pretty(&data)?
            }]
        }))
    }

    fn handle_tools_list(&self) -> Value {
        let mut tools = vec![
            tool_def(
                "get_ledger_overview",
                "Return organization metadata, fiscal years, voucher series, VAT period locks, voucher counts, pending staging draft count, and current MCP server permission mode.",
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "list_accounts",
                "List accounts from the ledger's Finnish chart of accounts (tilikartta), with optional search query and filters.",
                json!({
                    "type": "object",
                    "properties": {
                        "search": { "type": "string", "description": "Case-insensitive substring match against account code or name." },
                        "account_type": { "type": "string", "enum": ["asset", "liability", "equity", "revenue", "expense"] },
                        "include_headings": { "type": "boolean", "description": "Include non-postable structural headings (default: false)." },
                        "include_inactive": { "type": "boolean", "description": "Include inactive accounts (default: false)." }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "list_vat_codes",
                "List configured Finnish VAT codes (ALV-koodit) with rates, directions, and VAT payable/receivable accounts.",
                json!({
                    "type": "object",
                    "properties": {
                        "include_inactive": { "type": "boolean", "description": "Include inactive VAT codes (default: false)." }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "list_vouchers",
                "List committed immutable vouchers (tositteet) for a fiscal year, optionally filtered by date range, series, or search text.",
                json!({
                    "type": "object",
                    "properties": {
                        "fiscal_year_id": { "type": "string", "description": "Fiscal year ID (defaults to latest open fiscal year)." },
                        "start_date": { "type": "string", "description": "Inclusive start date (YYYY-MM-DD)." },
                        "end_date": { "type": "string", "description": "Inclusive end date (YYYY-MM-DD)." },
                        "series_code": { "type": "string", "description": "Filter by voucher series code (e.g. MY, OS, PA, MU)." },
                        "search": { "type": "string", "description": "Case-insensitive match against description, reference, or display number." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Max vouchers to return (default: 100)." }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "get_voucher",
                "Fetch a single committed voucher with all posting lines and attached SHA-256 receipt metadata.",
                json!({
                    "type": "object",
                    "properties": {
                        "voucher_id": { "type": "string", "description": "Voucher ID (e.g. v-...)." }
                    },
                    "required": ["voucher_id"],
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "get_report",
                "Calculate a statutory Finnish report using exact Decimal arithmetic: paivakirja (General Journal), paakirja (General Ledger), tuloslaskelma (Income Statement), tase (Balance Sheet), or alv (OmaVero VAT Summary).",
                json!({
                    "type": "object",
                    "properties": {
                        "report_type": { "type": "string", "enum": ["paivakirja", "paakirja", "tuloslaskelma", "tase", "alv"] },
                        "format": { "type": "string", "enum": ["json", "text"], "description": "Output format (default: json)." },
                        "fiscal_year_id": { "type": "string", "description": "Fiscal year ID (defaults to latest open fiscal year)." },
                        "start_date": { "type": "string", "description": "Inclusive start date (YYYY-MM-DD)." },
                        "end_date": { "type": "string", "description": "Inclusive end date (YYYY-MM-DD)." }
                    },
                    "required": ["report_type"],
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "check_integrity",
                &format!(
                    "Run a full Kirjanpitolaki 1336/1997 integrity audit: SQLite integrity, foreign keys, {} immutability triggers (verifying trigger SQL definitions), double-entry zero-sum balances, gapless numbering, and receipt SHA-256 checksums.",
                    REQUIRED_TRIGGERS.len()
                ),
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "compute_vat",
                "Compute exact Decimal Finnish VAT splits (MidpointAwayFromZero to 2 decimal places) so you never approximate EUR amounts in floating point.",
                json!({
                    "type": "object",
                    "properties": {
                        "amount": { "type": "string", "description": "Monetary EUR string (e.g. \"125.50\" or \"125,50\")." },
                        "vat_rate": { "type": "string", "description": "VAT percentage (e.g. \"25.5\", \"14\", \"10\", \"0\")." },
                        "mode": { "type": "string", "enum": ["from_gross", "from_net"], "description": "Whether 'amount' is VAT-inclusive (from_gross, default) or VAT-exclusive (from_net)." }
                    },
                    "required": ["amount", "vat_rate"],
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "validate_voucher",
                "Dry-run validate a proposed double-entry voucher against the open fiscal year, VAT period locks, active postable accounts, and zero-sum balance without writing to the ledger.",
                voucher_input_schema(false),
            ),
            tool_def(
                "list_staged_vouchers",
                "List mutable staging voucher drafts (tositeluonnokset) awaiting human review, including live Kirjanpitolaki validation status and attached staged receipts.",
                json!({
                    "type": "object",
                    "properties": {
                        "fiscal_year_id": { "type": "string", "description": "Optional fiscal year ID filter." },
                        "status": { "type": "string", "enum": ["pending", "committed", "all"], "description": "Filter by draft status (default: pending)." }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "get_staged_voucher",
                "Fetch a single staging voucher draft with all lines, live validation status, and attached staged receipts.",
                json!({
                    "type": "object",
                    "properties": {
                        "staged_voucher_id": { "type": "string" }
                    },
                    "required": ["staged_voucher_id"],
                    "additionalProperties": false
                }),
            ),
        ];

        if self.config.has_allowed_dirs() {
            tools.extend([
                tool_def(
                    "inspect_csv_statement",
                    "Inspect a local CSV bank statement file inside an --allow-dir root: detect encoding (UTF-8 / Windows-1252), delimiter, headers, suggested column mapping, and sample rows (read-only).",
                    json!({
                        "type": "object",
                        "properties": {
                            "csv_path": { "type": "string", "description": "Path to a CSV file inside an allowed directory." },
                            "delimiter": { "type": "string", "description": "Optional delimiter override: ';', ',', or 'tab'." },
                            "has_header": { "type": "boolean", "description": "Whether the first row contains column headers (default: true)." }
                        },
                        "required": ["csv_path"],
                        "additionalProperties": false
                    }),
                ),
                tool_def(
                    "preview_csv_statement",
                    "Parse and preview a local CSV bank statement inside an --allow-dir root into suggested double-entry staging events (read-only dry-run).",
                    json!({
                        "type": "object",
                        "properties": {
                            "csv_path": { "type": "string" },
                            "delimiter": { "type": "string" },
                            "has_header": { "type": "boolean" },
                            "date_col": { "type": "string", "description": "Header name or 0-based index." },
                            "amount_col": { "type": "string" },
                            "debit_col": { "type": "string" },
                            "credit_col": { "type": "string" },
                            "direction_col": { "type": "string" },
                            "counterparty_col": { "type": "string" },
                            "desc_col": { "type": "string" },
                            "type_col": { "type": "string" },
                            "ref_col": { "type": "string" },
                            "bank_account": { "type": "string", "description": "Default: 1910" },
                            "credit_account": { "type": "string", "description": "Default incoming contra account: 2990" },
                            "debit_account": { "type": "string", "description": "Default outgoing contra account: 2990" },
                            "vat_debit_account": { "type": "string", "description": "Default: 1763" },
                            "vat_credit_account": { "type": "string", "description": "Default: 2939" },
                            "vat_rate": { "type": "string", "description": "Default VAT rate percent, e.g. \"0\" or \"25.5\"" },
                            "rules": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "keyword": { "type": "string" },
                                        "account_code": { "type": "string" }
                                    },
                                    "required": ["keyword", "account_code"]
                                }
                            }
                        },
                        "required": ["csv_path"],
                        "additionalProperties": false
                    }),
                ),
                tool_def(
                    "preview_camt053",
                    "Parse and preview an ISO 20022 CAMT.053 XML bank statement inside an --allow-dir root (read-only dry-run).",
                    json!({
                        "type": "object",
                        "properties": {
                            "xml_path": { "type": "string" },
                            "bank_account": { "type": "string", "description": "Default: 1910" },
                            "default_contra": { "type": "string", "description": "Default: 2990" },
                            "series_code": { "type": "string", "description": "Default: PA" },
                            "rules": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "keyword": { "type": "string" },
                                        "account_code": { "type": "string" }
                                    },
                                    "required": ["keyword", "account_code"]
                                }
                            }
                        },
                        "required": ["xml_path"],
                        "additionalProperties": false
                    }),
                ),
            ]);
        }

        if self.config.can_write_staging() {
            tools.extend([
                tool_def(
                    "create_staged_voucher",
                    "Create a mutable staging voucher draft (tositeluonnos) outside the immutable ledger for human review in the kirja desktop app (F8 Luonnokset) or `kirja draft commit`. Optionally embeds local PDF/JPEG/PNG receipts into the staging draft.",
                    staged_voucher_create_schema(),
                ),
                tool_def(
                    "update_staged_voucher",
                    "Update an existing pending staging voucher draft's metadata, notes, or posting lines. Fails if the draft has already been committed.",
                    staged_voucher_update_schema(),
                ),
                tool_def(
                    "delete_staged_voucher",
                    "Discard and delete a pending staging voucher draft (along with its staged lines and staged receipts).",
                    json!({
                        "type": "object",
                        "properties": {
                            "staged_voucher_id": { "type": "string" }
                        },
                        "required": ["staged_voucher_id"],
                        "additionalProperties": false
                    }),
                ),
            ]);
            if self.config.has_allowed_dirs() {
                tools.extend([
                    tool_def(
                        "attach_staged_receipt",
                        "Embed a local PDF, JPEG, or PNG receipt file (inside an --allow-dir root) onto a pending staging voucher draft. It will be promoted into the immutable SHA-256 receipt vault when the draft is committed.",
                        json!({
                            "type": "object",
                            "properties": {
                                "staged_voucher_id": { "type": "string" },
                                "file_path": { "type": "string", "description": "Path to a PDF, JPEG, or PNG receipt file inside an allowed directory." }
                            },
                            "required": ["staged_voucher_id", "file_path"],
                            "additionalProperties": false
                        }),
                    ),
                    tool_def(
                        "export_report_pdf",
                        "Compile a statutory Finnish report to a 100% offline Typst PDF file inside an --allow-dir root (refuses to overwrite existing files).",
                        json!({
                            "type": "object",
                            "properties": {
                                "report_type": { "type": "string", "enum": ["paivakirja", "paakirja", "tuloslaskelma", "tase", "alv"] },
                                "output_path": { "type": "string", "description": "Destination .pdf file path inside an allowed directory (must not already exist)." },
                                "fiscal_year_id": { "type": "string" },
                                "start_date": { "type": "string" },
                                "end_date": { "type": "string" }
                            },
                            "required": ["report_type", "output_path"],
                            "additionalProperties": false
                        }),
                    ),
                ]);
            }
        }

        if self.config.can_direct_commit() {
            tools.extend([
                tool_def(
                    "commit_staged_voucher",
                    "Atomically validate and promote a pending staging voucher draft (and its staged receipts) into an immutable committed voucher in the statutory ledger. Requires --allow-direct-commit.",
                    json!({
                        "type": "object",
                        "properties": {
                            "staged_voucher_id": { "type": "string" }
                        },
                        "required": ["staged_voucher_id"],
                        "additionalProperties": false
                    }),
                ),
                tool_def(
                    "commit_voucher",
                    "Directly validate and commit an immutable voucher (tosite) into the statutory ledger. Cannot be edited or deleted once committed. Requires --allow-direct-commit.",
                    voucher_input_schema(true),
                ),
                tool_def(
                    "reverse_voucher",
                    "Create and commit an explicit reversing/correcting voucher (korjaustosite) negating an existing committed voucher. Requires --allow-direct-commit.",
                    json!({
                        "type": "object",
                        "properties": {
                            "voucher_id": { "type": "string" },
                            "reversal_date": { "type": "string", "description": "YYYY-MM-DD" },
                            "series_code": { "type": "string", "description": "Default: KO" },
                            "description": { "type": "string" }
                        },
                        "required": ["voucher_id", "reversal_date"],
                        "additionalProperties": false
                    }),
                ),
            ]);
            if self.config.has_allowed_dirs() {
                tools.push(tool_def(
                    "attach_receipt",
                    "Embed a local PDF, JPEG, or PNG receipt (inside an --allow-dir root) directly into the immutable SHA-256 receipt vault and link it to a committed voucher. Requires --allow-direct-commit.",
                    json!({
                        "type": "object",
                        "properties": {
                            "voucher_id": { "type": "string" },
                            "file_path": { "type": "string" }
                        },
                        "required": ["voucher_id", "file_path"],
                        "additionalProperties": false
                    }),
                ));
            }
        }

        json!({ "tools": tools })
    }

    fn handle_tools_call(&self, params: &Value) -> Result<Value> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing required parameter 'name'"))?;
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        match self.dispatch_tool(name, &args) {
            Ok(payload) => Ok(tool_success(payload)),
            Err(e) => Ok(tool_error(&e.to_string())),
        }
    }

    fn dispatch_tool(&self, name: &str, args: &Value) -> Result<Value> {
        match name {
            "get_ledger_overview" => {
                let store = self.open_store()?;
                self.build_overview(&store)
            }
            "list_accounts" => self.tool_list_accounts(args),
            "list_vat_codes" => self.tool_list_vat_codes(args),
            "list_vouchers" => self.tool_list_vouchers(args),
            "get_voucher" => self.tool_get_voucher(args),
            "get_report" => self.tool_get_report(args),
            "check_integrity" => {
                let store = self.open_store()?;
                let report = store.verify_integrity()?;
                Ok(serde_json::to_value(report)?)
            }
            "compute_vat" => self.tool_compute_vat(args),
            "validate_voucher" => self.tool_validate_voucher(args),
            "list_staged_vouchers" => self.tool_list_staged_vouchers(args),
            "get_staged_voucher" => self.tool_get_staged_voucher(args),
            "inspect_csv_statement" => self.tool_inspect_csv(args),
            "preview_csv_statement" => self.tool_preview_csv(args),
            "preview_camt053" => self.tool_preview_camt(args),

            // Staging & PDF export tools
            "create_staged_voucher" => {
                self.require_staging_write(name)?;
                self.tool_create_staged_voucher(args)
            }
            "update_staged_voucher" => {
                self.require_staging_write(name)?;
                self.tool_update_staged_voucher(args)
            }
            "delete_staged_voucher" => {
                self.require_staging_write(name)?;
                self.tool_delete_staged_voucher(args)
            }
            "attach_staged_receipt" => {
                self.require_staging_write(name)?;
                self.tool_attach_staged_receipt(args)
            }
            "export_report_pdf" => {
                self.require_staging_write(name)?;
                self.tool_export_report_pdf(args)
            }

            // Direct ledger commit tools
            "commit_staged_voucher" => {
                self.require_direct_commit(name)?;
                self.tool_commit_staged_voucher(args)
            }
            "commit_voucher" => {
                self.require_direct_commit(name)?;
                self.tool_commit_voucher(args)
            }
            "reverse_voucher" => {
                self.require_direct_commit(name)?;
                self.tool_reverse_voucher(args)
            }
            "attach_receipt" => {
                self.require_direct_commit(name)?;
                self.tool_attach_receipt(args)
            }
            other => bail!("unknown tool '{other}'"),
        }
    }

    fn require_staging_write(&self, tool_name: &str) -> Result<()> {
        if !self.config.can_write_staging() {
            bail!("tool '{tool_name}' is disabled because the server was started with --read-only");
        }
        Ok(())
    }

    fn require_direct_commit(&self, tool_name: &str) -> Result<()> {
        if !self.config.can_direct_commit() {
            bail!(
                "tool '{tool_name}' requires starting the MCP server with --allow-direct-commit (without --read-only); use create_staged_voucher instead so the human bookkeeper can review and commit"
            );
        }
        Ok(())
    }

    fn open_store(&self) -> Result<LedgerStore> {
        if self.config.read_only {
            LedgerStore::open_read_only(&self.config.ledger_path)
        } else {
            LedgerStore::open(&self.config.ledger_path)
        }
        .with_context(|| {
            format!(
                "failed to open .kirja ledger at '{}'",
                self.config.ledger_path.display()
            )
        })
    }

    fn canonical_allowed_dirs(&self) -> Result<Vec<PathBuf>> {
        if self.config.allowed_dirs.is_empty() {
            bail!(
                "local filesystem access is disabled for MCP; restart with --allow-dir <DIR> to permit reading or writing files inside an explicit directory"
            );
        }
        let mut out = Vec::with_capacity(self.config.allowed_dirs.len());
        for d in &self.config.allowed_dirs {
            let canon = std::fs::canonicalize(d)
                .with_context(|| format!("failed to resolve --allow-dir '{}'", d.display()))?;
            if !canon.is_dir() {
                bail!("--allow-dir '{}' is not a directory", d.display());
            }
            out.push(canon);
        }
        Ok(out)
    }

    fn is_ledger_protected_path(&self, candidate: &Path) -> bool {
        let Ok(canon_ledger) = std::fs::canonicalize(&self.config.ledger_path) else {
            return false;
        };
        if candidate == canon_ledger {
            return true;
        }
        let base = canon_ledger.to_string_lossy();
        for suffix in ["-wal", "-shm", "-journal"] {
            if candidate == Path::new(&format!("{base}{suffix}")) {
                return true;
            }
        }
        false
    }

    fn read_allowed_file(&self, raw_path: &str, max_bytes: usize) -> Result<(PathBuf, Vec<u8>)> {
        let allowed = self.canonical_allowed_dirs()?;
        let canon = std::fs::canonicalize(raw_path)
            .with_context(|| format!("failed to resolve file path '{raw_path}'"))?;
        if !allowed.iter().any(|root| canon.starts_with(root)) {
            bail!(
                "access denied: '{}' is outside all configured --allow-dir directories",
                canon.display()
            );
        }
        if self.is_ledger_protected_path(&canon) {
            bail!("access denied: direct file access to the active .kirja ledger is not permitted");
        }
        let meta = std::fs::metadata(&canon)
            .with_context(|| format!("failed to stat '{}'", canon.display()))?;
        if !meta.is_file() {
            bail!("'{}' is not a regular file", canon.display());
        }
        if meta.len() > max_bytes as u64 {
            bail!(
                "file '{}' exceeds maximum allowed size ({} bytes > {} bytes)",
                canon.display(),
                meta.len(),
                max_bytes
            );
        }
        let file =
            File::open(&canon).with_context(|| format!("failed to open '{}'", canon.display()))?;
        let mut bytes = Vec::with_capacity(meta.len().min(max_bytes as u64) as usize);
        file.take((max_bytes as u64) + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("failed to read '{}'", canon.display()))?;
        if bytes.len() > max_bytes {
            bail!(
                "file '{}' exceeded maximum allowed size ({max_bytes} bytes) while reading",
                canon.display()
            );
        }
        Ok((canon, bytes))
    }

    fn read_allowed_receipt(&self, raw_path: &str) -> Result<(String, ReceiptMimeType, Vec<u8>)> {
        let (canon, bytes) = self.read_allowed_file(raw_path, MAX_RECEIPT_BYTES)?;
        let filename = canon
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| anyhow!("invalid receipt filename '{}'", canon.display()))?
            .to_string();
        let mime = ReceiptMimeType::from_filename(&filename)?;
        mime.validate_content(&filename, &bytes)?;
        Ok((filename, mime, bytes))
    }

    fn resolve_allowed_pdf_output(&self, raw_path: &str) -> Result<PathBuf> {
        let allowed = self.canonical_allowed_dirs()?;
        let out_path = Path::new(raw_path);
        let file_name = out_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .ok_or_else(|| anyhow!("invalid output PDF filename '{raw_path}'"))?;
        if !file_name.to_ascii_lowercase().ends_with(".pdf") {
            bail!("output_path must end with '.pdf', got '{raw_path}'");
        }
        let parent = out_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                anyhow!("output_path must include a parent directory inside --allow-dir")
            })?;
        let canon_parent = std::fs::canonicalize(parent).with_context(|| {
            format!(
                "output directory '{}' must already exist inside an --allow-dir directory",
                parent.display()
            )
        })?;
        if !allowed.iter().any(|root| canon_parent.starts_with(root)) {
            bail!(
                "access denied: output directory '{}' is outside all configured --allow-dir directories",
                canon_parent.display()
            );
        }
        let target = canon_parent.join(file_name);
        if self.is_ledger_protected_path(&target) {
            bail!("access denied: cannot write over the active .kirja ledger file");
        }
        if target.exists() || target.symlink_metadata().is_ok() {
            bail!(
                "refusing to overwrite existing path '{}'; choose a new .pdf filename",
                target.display()
            );
        }
        Ok(target)
    }

    fn build_overview(&self, store: &LedgerStore) -> Result<Value> {
        let org = store.organization()?;
        let fiscal_years = store.list_fiscal_years()?;
        let series = store.list_voucher_series()?;
        let default_fy = resolve_default_fy(&fiscal_years, None).ok();
        let pending_drafts =
            store.list_staged_vouchers(None, Some(StagedVoucherStatus::Pending))?;

        let mut fy_summaries = Vec::with_capacity(fiscal_years.len());
        for fy in &fiscal_years {
            let vouchers = store.list_vouchers(&fy.id, None, None)?;
            let vat_periods = store.list_vat_periods(&fy.id)?;
            let fy_pending = pending_drafts
                .iter()
                .filter(|d| d.fiscal_year_id == fy.id)
                .count();
            fy_summaries.push(json!({
                "fiscal_year": fy,
                "voucher_count": vouchers.len(),
                "pending_draft_count": fy_pending,
                "vat_periods": vat_periods,
            }));
        }

        Ok(json!({
            "ledger_path": self.config.ledger_path.display().to_string(),
            "mode": self.config.mode_label(),
            "can_write_staging": self.config.can_write_staging(),
            "can_direct_commit": self.config.can_direct_commit(),
            "organization": org,
            "default_fiscal_year_id": default_fy,
            "voucher_series": series,
            "total_pending_drafts": pending_drafts.len(),
            "fiscal_years": fy_summaries,
        }))
    }

    fn tool_list_accounts(&self, args: &Value) -> Result<Value> {
        let store = self.open_store()?;
        let search = args
            .get("search")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let account_type = match args.get("account_type").and_then(Value::as_str) {
            Some(s) => {
                Some(AccountType::parse(s).ok_or_else(|| anyhow!("invalid account_type '{s}'"))?)
            }
            None => None,
        };
        let include_headings = args
            .get("include_headings")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_inactive = args
            .get("include_inactive")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let accounts: Vec<_> = store
            .list_accounts()?
            .into_iter()
            .filter(|a| include_headings || !a.is_heading)
            .filter(|a| include_inactive || a.is_active)
            .filter(|a| account_type.is_none_or(|ty| a.account_type == ty))
            .filter(|a| {
                search.as_ref().is_none_or(|q| {
                    a.code.to_ascii_lowercase().contains(q)
                        || a.name.to_ascii_lowercase().contains(q)
                })
            })
            .collect();

        Ok(json!({
            "count": accounts.len(),
            "accounts": accounts,
        }))
    }

    fn tool_list_vat_codes(&self, args: &Value) -> Result<Value> {
        let store = self.open_store()?;
        let include_inactive = args
            .get("include_inactive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let vat_codes: Vec<_> = store
            .list_vat_codes()?
            .into_iter()
            .filter(|v| include_inactive || v.is_active)
            .collect();
        Ok(json!({
            "count": vat_codes.len(),
            "vat_codes": vat_codes,
        }))
    }

    fn tool_list_vouchers(&self, args: &Value) -> Result<Value> {
        let store = self.open_store()?;
        let fys = store.list_fiscal_years()?;
        let fy_id = resolve_default_fy(&fys, args.get("fiscal_year_id").and_then(Value::as_str))?;
        let start_date = parse_opt_date(args, "start_date")?;
        let end_date = parse_opt_date(args, "end_date")?;
        let series_code = args
            .get("series_code")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let search = args
            .get("search")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, 500) as usize;

        let receipts_map = store.list_fiscal_year_receipts(&fy_id)?;
        let all: Vec<_> = store
            .list_vouchers(&fy_id, start_date, end_date)?
            .into_iter()
            .filter(|v| series_code.as_ref().is_none_or(|s| v.series_code == *s))
            .filter(|v| {
                search.as_ref().is_none_or(|q| {
                    v.description.to_ascii_lowercase().contains(q)
                        || v.display_number().to_ascii_lowercase().contains(q)
                        || v.reference
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(q)
                })
            })
            .collect();

        let total_matching = all.len();
        let items: Vec<Value> = all
            .into_iter()
            .take(limit)
            .map(|v| {
                let receipts = receipts_map.get(&v.id).cloned().unwrap_or_default();
                let display_number = v.display_number();
                let total_debit = format!("{:.2}", v.total_debit());
                let total_credit = format!("{:.2}", v.total_credit());
                json!({
                    "display_number": display_number,
                    "total_debit": total_debit,
                    "total_credit": total_credit,
                    "receipts": receipts,
                    "voucher": v,
                })
            })
            .collect();

        Ok(json!({
            "fiscal_year_id": fy_id,
            "total_matching": total_matching,
            "returned": items.len(),
            "vouchers": items,
        }))
    }

    fn tool_get_voucher(&self, args: &Value) -> Result<Value> {
        let voucher_id = required_str(args, "voucher_id")?;
        let store = self.open_store()?;
        let voucher = store.get_voucher(voucher_id)?;
        let receipts = store.list_voucher_receipts(&voucher.id)?;
        Ok(json!({
            "display_number": voucher.display_number(),
            "total_debit": format!("{:.2}", voucher.total_debit()),
            "total_credit": format!("{:.2}", voucher.total_credit()),
            "receipts": receipts,
            "voucher": voucher,
        }))
    }

    fn tool_get_report(&self, args: &Value) -> Result<Value> {
        let kind_str = required_str(args, "report_type")?;
        let kind = ReportKind::parse(kind_str).ok_or_else(|| {
            anyhow!("unknown report_type '{kind_str}' (expected paivakirja, paakirja, tuloslaskelma, tase, alv)")
        })?;
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("json")
            .to_ascii_lowercase();
        let start_date = parse_opt_date(args, "start_date")?;
        let end_date = parse_opt_date(args, "end_date")?;

        let store = self.open_store()?;
        let fys = store.list_fiscal_years()?;
        let fy_id = resolve_default_fy(&fys, args.get("fiscal_year_id").and_then(Value::as_str))?;

        match format.as_str() {
            "json" => {
                let raw = generate_report_json(&store, &fy_id, kind, start_date, end_date)?;
                let parsed: Value = serde_json::from_str(&raw)?;
                Ok(parsed)
            }
            "text" => {
                let text = generate_report_text(&store, &fy_id, kind, start_date, end_date)?;
                Ok(json!({
                    "report_type": kind,
                    "title": kind.fi_title(),
                    "fiscal_year_id": fy_id,
                    "text": text,
                }))
            }
            other => bail!("unsupported format '{other}' (expected 'json' or 'text')"),
        }
    }

    fn tool_compute_vat(&self, args: &Value) -> Result<Value> {
        let amount_str = required_str(args, "amount")?;
        let rate_str = required_str(args, "vat_rate")?;
        let mode = args
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("from_gross");

        let amount = parse_eur(amount_str).map_err(|e| anyhow!("invalid amount: {e}"))?;
        let rate = Decimal::from_str(&rate_str.trim().replace(',', "."))
            .map_err(|e| anyhow!("invalid vat_rate '{rate_str}': {e}"))?;
        if rate.is_sign_negative() {
            bail!("vat_rate cannot be negative: {rate}");
        }

        let (net, vat, gross) = match mode {
            "from_gross" => {
                let (n, v) = split_gross_to_net_and_vat(amount, rate);
                (n, v, amount)
            }
            "from_net" => {
                let v = compute_vat_from_net(amount, rate);
                (amount, v, amount + v)
            }
            other => bail!("invalid mode '{other}' (expected 'from_gross' or 'from_net')"),
        };

        Ok(json!({
            "mode": mode,
            "vat_rate": rate.normalize().to_string(),
            "net": format!("{:.2}", net),
            "vat": format!("{:.2}", vat),
            "gross": format!("{:.2}", gross),
            "formatted_fi": {
                "net": format!("{} €", format_fi_eur(net)),
                "vat": format!("{} €", format_fi_eur(vat)),
                "gross": format!("{} €", format_fi_eur(gross)),
            }
        }))
    }

    fn tool_validate_voucher(&self, args: &Value) -> Result<Value> {
        let store = self.open_store()?;
        let draft = parse_voucher_draft_from_args(&store, args)?;
        let (debit, credit) = sum_draft_sides(&draft.lines);
        match store.validate_voucher_draft(&draft) {
            Ok(()) => Ok(json!({
                "valid": true,
                "error": null,
                "total_debit": format!("{:.2}", debit),
                "total_credit": format!("{:.2}", credit),
                "difference": format!("{:.2}", debit - credit),
                "draft": draft,
            })),
            Err(e) => Ok(json!({
                "valid": false,
                "error": e.to_string(),
                "total_debit": format!("{:.2}", debit),
                "total_credit": format!("{:.2}", credit),
                "difference": format!("{:.2}", debit - credit),
            })),
        }
    }

    fn tool_list_staged_vouchers(&self, args: &Value) -> Result<Value> {
        let store = self.open_store()?;
        let fy_filter = args
            .get("fiscal_year_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let status_filter = match args
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending")
            .to_ascii_lowercase()
            .as_str()
        {
            "pending" => Some(StagedVoucherStatus::Pending),
            "committed" => Some(StagedVoucherStatus::Committed),
            "all" => None,
            other => bail!("invalid status '{other}' (expected 'pending', 'committed', or 'all')"),
        };

        let drafts = store.list_staged_vouchers(fy_filter, status_filter)?;
        let items = drafts
            .into_iter()
            .map(|d| enrich_staged_voucher(&store, d))
            .collect::<Result<Vec<_>>>()?;

        Ok(json!({
            "count": items.len(),
            "staged_vouchers": items,
        }))
    }

    fn tool_get_staged_voucher(&self, args: &Value) -> Result<Value> {
        let id = required_str(args, "staged_voucher_id")?;
        let store = self.open_store()?;
        let draft = store.get_staged_voucher(id)?;
        enrich_staged_voucher(&store, draft)
    }

    fn tool_create_staged_voucher(&self, args: &Value) -> Result<Value> {
        let mut store = self.open_store()?;
        let fys = store.list_fiscal_years()?;
        let fy_id = resolve_default_fy(&fys, args.get("fiscal_year_id").and_then(Value::as_str))?;
        let series_code = args
            .get("series_code")
            .and_then(Value::as_str)
            .unwrap_or("MU")
            .trim()
            .to_ascii_uppercase();
        let entry_date = parse_required_date(args, "entry_date")?;
        let description = required_str(args, "description")?.to_string();
        let reference = opt_str(args, "reference");
        let corrects_voucher_id = opt_str(args, "corrects_voucher_id");
        let source = opt_str(args, "source").or_else(|| Some("mcp".to_string()));
        let notes = opt_str(args, "notes");
        let lines = parse_lines_from_args(&store, args)?;

        let mut prepared_receipts = Vec::new();
        if let Some(paths) = args.get("receipt_paths").and_then(Value::as_array) {
            for p_val in paths {
                let p_str = p_val
                    .as_str()
                    .ok_or_else(|| anyhow!("receipt_paths entries must be strings"))?;
                prepared_receipts.push(self.read_allowed_receipt(p_str)?);
            }
        }

        let created = store.create_staged_voucher(StagedVoucherInput {
            fiscal_year_id: fy_id,
            series_code,
            entry_date,
            description,
            reference,
            corrects_voucher_id,
            source,
            notes,
            lines,
        })?;

        for (filename, mime, bytes) in prepared_receipts {
            store.attach_staged_receipt(&created.id, &filename, mime, &bytes)?;
        }

        enrich_staged_voucher(&store, created)
    }

    fn tool_update_staged_voucher(&self, args: &Value) -> Result<Value> {
        let id = required_str(args, "staged_voucher_id")?;
        let mut store = self.open_store()?;
        let existing = store.get_staged_voucher(id)?;

        let fiscal_year_id = opt_str(args, "fiscal_year_id").unwrap_or(existing.fiscal_year_id);
        let series_code = opt_str(args, "series_code").unwrap_or(existing.series_code);
        let entry_date = match parse_opt_date(args, "entry_date")? {
            Some(d) => d,
            None => existing.entry_date,
        };
        let description = opt_str(args, "description").unwrap_or(existing.description);
        let reference = if args.get("reference").is_some() {
            opt_str(args, "reference")
        } else {
            existing.reference
        };
        let corrects_voucher_id = if args.get("corrects_voucher_id").is_some() {
            opt_str(args, "corrects_voucher_id")
        } else {
            existing.corrects_voucher_id
        };
        let source = if args.get("source").is_some() {
            opt_str(args, "source")
        } else {
            existing.source
        };
        let notes = if args.get("notes").is_some() {
            opt_str(args, "notes")
        } else {
            existing.notes
        };
        let lines = if args.get("lines").is_some() {
            parse_lines_from_args(&store, args)?
        } else {
            existing
                .lines
                .into_iter()
                .map(|l| VoucherLineDraft {
                    account_code: l.account_code,
                    side: l.side,
                    amount: l.amount,
                    description: l.description,
                    vat_code: l.vat_code,
                    vat_rate: l.vat_rate,
                    vat_amount: l.vat_amount,
                })
                .collect()
        };

        let updated = store.update_staged_voucher(
            id,
            StagedVoucherInput {
                fiscal_year_id,
                series_code,
                entry_date,
                description,
                reference,
                corrects_voucher_id,
                source,
                notes,
                lines,
            },
        )?;

        enrich_staged_voucher(&store, updated)
    }

    fn tool_delete_staged_voucher(&self, args: &Value) -> Result<Value> {
        let id = required_str(args, "staged_voucher_id")?;
        let mut store = self.open_store()?;
        store.delete_staged_voucher(id)?;
        Ok(json!({
            "deleted": true,
            "staged_voucher_id": id,
        }))
    }

    fn tool_attach_staged_receipt(&self, args: &Value) -> Result<Value> {
        let id = required_str(args, "staged_voucher_id")?;
        let file_path = required_str(args, "file_path")?;
        let (filename, mime, bytes) = self.read_allowed_receipt(file_path)?;
        let mut store = self.open_store()?;
        let meta = store.attach_staged_receipt(id, &filename, mime, &bytes)?;
        Ok(serde_json::to_value(meta)?)
    }

    fn tool_export_report_pdf(&self, args: &Value) -> Result<Value> {
        let kind_str = required_str(args, "report_type")?;
        let kind = ReportKind::parse(kind_str).ok_or_else(|| {
            anyhow!("unknown report_type '{kind_str}' (expected paivakirja, paakirja, tuloslaskelma, tase, alv)")
        })?;
        let output_path = self.resolve_allowed_pdf_output(required_str(args, "output_path")?)?;
        let start_date = parse_opt_date(args, "start_date")?;
        let end_date = parse_opt_date(args, "end_date")?;

        let store = self.open_store()?;
        let fys = store.list_fiscal_years()?;
        let fy_id = resolve_default_fy(&fys, args.get("fiscal_year_id").and_then(Value::as_str))?;

        let pdf_bytes = generate_report_pdf(&store, &fy_id, kind, start_date, end_date)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output_path)
            .with_context(|| format!("failed to create PDF '{}'", output_path.display()))?;
        file.write_all(&pdf_bytes)?;

        Ok(json!({
            "report_type": kind,
            "title": kind.fi_title(),
            "fiscal_year_id": fy_id,
            "output_path": output_path.display().to_string(),
            "byte_size": pdf_bytes.len(),
        }))
    }

    fn tool_commit_staged_voucher(&self, args: &Value) -> Result<Value> {
        let id = required_str(args, "staged_voucher_id")?;
        let mut store = self.open_store()?;
        let voucher = store.commit_staged_voucher(id)?;
        let receipts = store.list_voucher_receipts(&voucher.id)?;
        Ok(json!({
            "staged_voucher_id": id,
            "display_number": voucher.display_number(),
            "receipts": receipts,
            "voucher": voucher,
        }))
    }

    fn tool_commit_voucher(&self, args: &Value) -> Result<Value> {
        let mut prepared_receipts = Vec::new();
        if let Some(paths) = args.get("receipt_paths").and_then(Value::as_array) {
            for p_val in paths {
                let p_str = p_val
                    .as_str()
                    .ok_or_else(|| anyhow!("receipt_paths entries must be strings"))?;
                prepared_receipts.push(self.read_allowed_receipt(p_str)?);
            }
        }

        let mut store = self.open_store()?;
        let draft = parse_voucher_draft_from_args(&store, args)?;
        let (voucher, attached) = store.commit_voucher_with_receipts(draft, &prepared_receipts)?;

        Ok(json!({
            "display_number": voucher.display_number(),
            "receipts": attached,
            "voucher": voucher,
        }))
    }

    fn tool_reverse_voucher(&self, args: &Value) -> Result<Value> {
        let voucher_id = required_str(args, "voucher_id")?;
        let reversal_date = parse_required_date(args, "reversal_date")?;
        let series_code = opt_str(args, "series_code");
        let description = opt_str(args, "description");
        let mut store = self.open_store()?;
        let rev = store.reverse_voucher(
            voucher_id,
            reversal_date,
            series_code.as_deref(),
            description,
        )?;
        Ok(json!({
            "display_number": rev.display_number(),
            "voucher": rev,
        }))
    }

    fn tool_attach_receipt(&self, args: &Value) -> Result<Value> {
        let voucher_id = required_str(args, "voucher_id")?;
        let file_path = required_str(args, "file_path")?;
        let (filename, mime, bytes) = self.read_allowed_receipt(file_path)?;
        let mut store = self.open_store()?;
        let meta = store.store_and_attach_receipt(voucher_id, &filename, mime, &bytes)?;
        Ok(serde_json::to_value(meta)?)
    }

    fn tool_inspect_csv(&self, args: &Value) -> Result<Value> {
        let (_canon, bytes) =
            self.read_allowed_file(required_str(args, "csv_path")?, MAX_IMPORT_FILE_BYTES)?;
        let delimiter = match args.get("delimiter").and_then(Value::as_str) {
            Some(s) if !s.trim().is_empty() => Some(parse_delimiter_spec(s)?),
            _ => None,
        };
        let has_header = args
            .get("has_header")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let inspection = inspect_csv_bytes(&bytes, delimiter, has_header)?;
        Ok(serde_json::to_value(inspection)?)
    }

    fn tool_preview_csv(&self, args: &Value) -> Result<Value> {
        let (_canon, bytes) =
            self.read_allowed_file(required_str(args, "csv_path")?, MAX_IMPORT_FILE_BYTES)?;
        let delimiter = match args.get("delimiter").and_then(Value::as_str) {
            Some(s) if !s.trim().is_empty() => Some(parse_delimiter_spec(s)?),
            _ => None,
        };
        let has_header = args
            .get("has_header")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let inspection = inspect_csv_bytes(&bytes, delimiter, has_header)?;
        let mut mapping = inspection.suggested_mapping.clone();
        mapping.has_header = has_header;
        mapping.delimiter = Some(inspection.delimiter);

        if let Some(spec) = opt_str(args, "date_col") {
            mapping.date_column = resolve_column_spec(&inspection.headers, &spec)?;
        }
        if let Some(spec) = opt_str(args, "amount_col") {
            mapping.amount_column = Some(resolve_column_spec(&inspection.headers, &spec)?);
            mapping.debit_column = None;
            mapping.credit_column = None;
        }
        if let Some(spec) = opt_str(args, "debit_col") {
            mapping.debit_column = Some(resolve_column_spec(&inspection.headers, &spec)?);
            mapping.amount_column = None;
        }
        if let Some(spec) = opt_str(args, "credit_col") {
            mapping.credit_column = Some(resolve_column_spec(&inspection.headers, &spec)?);
            mapping.amount_column = None;
        }
        if let Some(spec) = opt_str(args, "direction_col") {
            mapping.direction_column = Some(resolve_column_spec(&inspection.headers, &spec)?);
        }
        if let Some(spec) = opt_str(args, "counterparty_col") {
            mapping.counterparty_column = Some(resolve_column_spec(&inspection.headers, &spec)?);
        }
        if let Some(spec) = opt_str(args, "desc_col") {
            mapping.description_column = Some(resolve_column_spec(&inspection.headers, &spec)?);
        }
        if let Some(spec) = opt_str(args, "type_col") {
            mapping.transaction_type_column =
                Some(resolve_column_spec(&inspection.headers, &spec)?);
        }
        if let Some(spec) = opt_str(args, "ref_col") {
            mapping.reference_column = Some(resolve_column_spec(&inspection.headers, &spec)?);
        }

        let vat_rate_str = opt_str(args, "vat_rate").unwrap_or_else(|| "0".to_string());
        let vat_rate = Decimal::from_str(&vat_rate_str.replace(',', "."))
            .map_err(|e| anyhow!("invalid vat_rate '{vat_rate_str}': {e}"))?;
        let rules = parse_rules_from_args(args)?;

        let defaults = CsvImportDefaults {
            bank_account: opt_str(args, "bank_account").unwrap_or_else(|| "1910".into()),
            credit_account: opt_str(args, "credit_account").unwrap_or_else(|| "2990".into()),
            debit_account: opt_str(args, "debit_account").unwrap_or_else(|| "2990".into()),
            vat_debit_account: opt_str(args, "vat_debit_account").unwrap_or_else(|| "1763".into()),
            vat_credit_account: opt_str(args, "vat_credit_account")
                .unwrap_or_else(|| "2939".into()),
            default_vat_rate: vat_rate,
            rules,
        };

        let stmt = parse_csv_statement_bytes(&bytes, &mapping)?;
        let events = stmt.to_staging_events(&defaults);

        Ok(json!({
            "encoding": stmt.encoding,
            "delimiter": stmt.delimiter,
            "event_count": events.len(),
            "events": events,
            "skipped_rows": stmt.skipped_rows,
        }))
    }

    fn tool_preview_camt(&self, args: &Value) -> Result<Value> {
        let (canon, bytes) =
            self.read_allowed_file(required_str(args, "xml_path")?, MAX_IMPORT_FILE_BYTES)?;
        let xml = String::from_utf8(bytes)
            .with_context(|| format!("CAMT.053 XML '{}' is not valid UTF-8", canon.display()))?;
        let stmt = parse_camt053(&xml)?;
        let store = self.open_store()?;
        let fys = store.list_fiscal_years()?;
        let fy_id = resolve_default_fy(&fys, None)?;
        let bank_account = opt_str(args, "bank_account").unwrap_or_else(|| "1910".into());
        let default_contra = opt_str(args, "default_contra").unwrap_or_else(|| "2990".into());
        let series_code = opt_str(args, "series_code").unwrap_or_else(|| "PA".into());
        let rules = parse_rules_from_args(args)?;
        let drafts =
            stmt.to_voucher_drafts(&fy_id, &series_code, &bank_account, &default_contra, &rules);

        Ok(json!({
            "statement": stmt,
            "suggested_draft_count": drafts.len(),
            "suggested_drafts": drafts,
        }))
    }
}

#[derive(Debug, Deserialize)]
struct LineArg {
    account_code: String,
    side: String,
    amount: String,
    description: Option<String>,
    vat_code: Option<String>,
    vat_rate: Option<String>,
    vat_amount: Option<String>,
}

fn parse_lines_from_args(store: &LedgerStore, args: &Value) -> Result<Vec<VoucherLineDraft>> {
    let raw_lines = args
        .get("lines")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("missing required array parameter 'lines'"))?;

    let vat_codes = store.list_vat_codes()?;
    let mut out = Vec::with_capacity(raw_lines.len());
    for (idx, item) in raw_lines.iter().enumerate() {
        let parsed: LineArg = serde_json::from_value(item.clone())
            .map_err(|e| anyhow!("invalid line #{}: {e}", idx + 1))?;
        let side = Side::parse(&parsed.side).ok_or_else(|| {
            anyhow!(
                "invalid side '{}' on line {} (expected 'debit' or 'credit')",
                parsed.side,
                idx + 1
            )
        })?;
        let amount = parse_eur(&parsed.amount).map_err(|e| {
            anyhow!(
                "invalid amount '{}' on line {}: {e}",
                parsed.amount,
                idx + 1
            )
        })?;
        let vat_code = parsed
            .vat_code
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let vat_rate = match parsed.vat_rate.filter(|s| !s.trim().is_empty()) {
            Some(s) => Some(
                Decimal::from_str(&s.trim().replace(',', "."))
                    .map_err(|e| anyhow!("invalid vat_rate '{s}' on line {}: {e}", idx + 1))?,
            ),
            None => vat_code.as_deref().and_then(|code| {
                vat_codes
                    .iter()
                    .find(|vc| vc.code == code)
                    .map(|vc| vc.rate)
            }),
        };

        let vat_amount = match parsed.vat_amount.filter(|s| !s.trim().is_empty()) {
            Some(s) => Some(normalize_eur(parse_eur(&s).map_err(|e| {
                anyhow!("invalid vat_amount '{s}' on line {}: {e}", idx + 1)
            })?)?),
            None => vat_rate.map(|r| compute_vat_from_net(amount, r)),
        };

        out.push(VoucherLineDraft {
            account_code: parsed.account_code.trim().to_string(),
            side,
            amount,
            description: parsed
                .description
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            vat_code,
            vat_rate,
            vat_amount,
        });
    }
    Ok(out)
}

fn parse_voucher_draft_from_args(store: &LedgerStore, args: &Value) -> Result<VoucherDraft> {
    let fys = store.list_fiscal_years()?;
    let fy_id = resolve_default_fy(&fys, args.get("fiscal_year_id").and_then(Value::as_str))?;
    let series_code = args
        .get("series_code")
        .and_then(Value::as_str)
        .unwrap_or("MU")
        .trim()
        .to_ascii_uppercase();
    let entry_date = parse_required_date(args, "entry_date")?;
    let description = required_str(args, "description")?.to_string();
    let reference = opt_str(args, "reference");
    let corrects_voucher_id = opt_str(args, "corrects_voucher_id");
    let lines = parse_lines_from_args(store, args)?;

    Ok(VoucherDraft {
        fiscal_year_id: fy_id,
        series_code,
        entry_date,
        description,
        reference,
        corrects_voucher_id,
        lines,
    })
}

fn enrich_staged_voucher(store: &LedgerStore, draft: StagedVoucher) -> Result<Value> {
    let receipts = store.list_staged_voucher_receipts(&draft.id)?;
    let validation = match draft.status {
        StagedVoucherStatus::Committed => json!({ "valid": true, "error": null }),
        StagedVoucherStatus::Pending => {
            match store.validate_voucher_draft(&draft.to_voucher_draft()) {
                Ok(()) => json!({ "valid": true, "error": null }),
                Err(e) => json!({ "valid": false, "error": e.to_string() }),
            }
        }
    };
    let total_debit = format!("{:.2}", draft.total_debit());
    let total_credit = format!("{:.2}", draft.total_credit());
    let is_balanced = draft.is_balanced();

    Ok(json!({
        "staged_voucher": draft,
        "total_debit": total_debit,
        "total_credit": total_credit,
        "is_balanced": is_balanced,
        "validation": validation,
        "receipts": receipts,
    }))
}

fn sum_draft_sides(lines: &[VoucherLineDraft]) -> (Decimal, Decimal) {
    let mut debit = Decimal::ZERO;
    let mut credit = Decimal::ZERO;
    for l in lines {
        match l.side {
            Side::Debit => debit += l.amount,
            Side::Credit => credit += l.amount,
        }
    }
    (debit, credit)
}

fn resolve_default_fy(
    fiscal_years: &[kirja_core::FiscalYear],
    explicit: Option<&str>,
) -> Result<String> {
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        if fiscal_years.iter().any(|f| f.id == id) {
            return Ok(id.to_string());
        }
        bail!("unknown fiscal_year_id '{id}'");
    }
    fiscal_years
        .iter()
        .rev()
        .find(|f| f.status == PeriodStatus::Open)
        .or_else(|| fiscal_years.last())
        .map(|f| f.id.clone())
        .ok_or_else(|| anyhow!("ledger has no fiscal years"))
}

fn parse_rules_from_args(args: &Value) -> Result<Vec<CamtMappingRule>> {
    let mut out = Vec::new();
    if let Some(arr) = args.get("rules").and_then(Value::as_array) {
        for item in arr {
            let keyword = item
                .get("keyword")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("rule missing 'keyword'"))?;
            let account = item
                .get("account_code")
                .or_else(|| item.get("contra_account"))
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("rule missing 'account_code'"))?;
            out.push(CamtMappingRule {
                keyword: keyword.trim().to_string(),
                contra_account: account.trim().to_string(),
            });
        }
    }
    Ok(out)
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing required string parameter '{key}'"))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_required_date(args: &Value, key: &str) -> Result<NaiveDate> {
    let s = required_str(args, key)?;
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| anyhow!("invalid date '{s}' for '{key}' (expected YYYY-MM-DD): {e}"))
}

fn parse_opt_date(args: &Value, key: &str) -> Result<Option<NaiveDate>> {
    match opt_str(args, key) {
        Some(s) => Ok(Some(NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(
            |e| anyhow!("invalid date '{s}' for '{key}' (expected YYYY-MM-DD): {e}"),
        )?)),
        None => Ok(None),
    }
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_success(payload: Value) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "content": [{
            "type": "text",
            "text": text,
        }],
        "structuredContent": payload,
        "isError": false,
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": message,
        }],
        "isError": true,
    })
}

fn tool_def(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    })
}

fn line_item_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "account_code": { "type": "string", "description": "Active postable account code from tilikartta (e.g. \"1910\", \"3000\", \"4000\")." },
            "side": { "type": "string", "enum": ["debit", "credit"] },
            "amount": { "type": "string", "description": "Positive EUR decimal string with up to 2 decimal places (e.g. \"100.00\")." },
            "description": { "type": "string" },
            "vat_code": { "type": "string", "description": "Optional Finnish VAT code (e.g. \"ALV255\", \"OSTO255\")." },
            "vat_rate": { "type": "string", "description": "Optional VAT rate percent (auto-filled from vat_code if omitted)." },
            "vat_amount": { "type": "string", "description": "Optional EUR VAT amount (auto-computed from amount * vat_rate if omitted)." }
        },
        "required": ["account_code", "side", "amount"],
        "additionalProperties": false
    })
}

fn voucher_input_schema(include_receipts: bool) -> Value {
    let mut props = serde_json::Map::new();
    props.insert(
        "fiscal_year_id".into(),
        json!({ "type": "string", "description": "Fiscal year ID (defaults to latest open fiscal year)." }),
    );
    props.insert(
        "series_code".into(),
        json!({ "type": "string", "description": "Voucher series code (e.g. MU, MY, OS, PA, KO)." }),
    );
    props.insert(
        "entry_date".into(),
        json!({ "type": "string", "description": "Entry date (YYYY-MM-DD)." }),
    );
    props.insert(
        "description".into(),
        json!({ "type": "string", "description": "Clear voucher description (selite)." }),
    );
    props.insert(
        "reference".into(),
        json!({ "type": "string", "description": "Optional invoice/bank reference (viitenumero / RF)." }),
    );
    props.insert(
        "corrects_voucher_id".into(),
        json!({ "type": "string", "description": "Optional original voucher ID if this is a correcting entry." }),
    );
    props.insert(
        "lines".into(),
        json!({ "type": "array", "minItems": 2, "items": line_item_schema() }),
    );
    if include_receipts {
        props.insert(
            "receipt_paths".into(),
            json!({ "type": "array", "items": { "type": "string" }, "description": "Optional local PDF/JPEG/PNG receipt file paths to attach." }),
        );
    }

    json!({
        "type": "object",
        "properties": props,
        "required": ["entry_date", "description", "lines"],
        "additionalProperties": false
    })
}

fn staged_voucher_create_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "fiscal_year_id": { "type": "string", "description": "Fiscal year ID (defaults to latest open fiscal year)." },
            "series_code": { "type": "string", "description": "Voucher series code (default: MU)." },
            "entry_date": { "type": "string", "description": "Entry date (YYYY-MM-DD)." },
            "description": { "type": "string", "description": "Voucher description (selite)." },
            "reference": { "type": "string", "description": "Optional invoice/bank reference (viitenumero / RF)." },
            "corrects_voucher_id": { "type": "string" },
            "source": { "type": "string", "description": "Origin tag shown to the bookkeeper (default: \"mcp\")." },
            "notes": { "type": "string", "description": "Rationale/explanation for the human bookkeeper reviewing this draft." },
            "lines": { "type": "array", "items": line_item_schema() },
            "receipt_paths": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Optional local PDF/JPEG/PNG receipt file paths to embed onto the staging draft."
            }
        },
        "required": ["entry_date", "description", "lines"],
        "additionalProperties": false
    })
}

fn staged_voucher_update_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "staged_voucher_id": { "type": "string" },
            "fiscal_year_id": { "type": "string" },
            "series_code": { "type": "string" },
            "entry_date": { "type": "string" },
            "description": { "type": "string" },
            "reference": { "type": "string" },
            "corrects_voucher_id": { "type": "string" },
            "source": { "type": "string" },
            "notes": { "type": "string" },
            "lines": { "type": "array", "items": line_item_schema() }
        },
        "required": ["staged_voucher_id"],
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirja_core::TemplateKind;
    use kirja_storage::InitLedgerParams;

    fn create_test_ledger() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mcp_test.kirja");
        LedgerStore::create(
            &db,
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
        (dir, db)
    }

    fn call_tool(server: &mut McpServer, id: i64, name: &str, arguments: Value) -> Value {
        let resp = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": arguments
                }
            }))
            .expect("expected response");
        resp["result"].clone()
    }

    #[test]
    fn mcp_default_staging_mode_lifecycle_and_permission_boundaries() {
        let (dir, db) = create_test_ledger();
        let receipt_path = dir.path().join("kuitti.pdf");
        std::fs::write(&receipt_path, b"%PDF-1.4\n% MCP test receipt\n%%EOF\n").unwrap();

        let mut server = McpServer::new(McpServerConfig {
            ledger_path: db.clone(),
            read_only: false,
            allow_direct_commit: false,
            allowed_dirs: vec![dir.path().to_path_buf()],
        });

        // 1. Initialize & verify tools list hides direct commit tools in default mode
        let init = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            }))
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "kirja");

        let tools_resp = server
            .handle_message(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
            .unwrap();
        let tool_names: Vec<&str> = tools_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(tool_names.contains(&"create_staged_voucher"));
        assert!(tool_names.contains(&"compute_vat"));
        assert!(!tool_names.contains(&"commit_voucher"));
        assert!(!tool_names.contains(&"commit_staged_voucher"));

        // 2. Exact Decimal VAT calculation via compute_vat
        let vat_res = call_tool(
            &mut server,
            3,
            "compute_vat",
            json!({ "amount": "125,50", "vat_rate": "25.5", "mode": "from_gross" }),
        );
        assert_eq!(vat_res["isError"], false);
        assert_eq!(vat_res["structuredContent"]["net"], "100.00");
        assert_eq!(vat_res["structuredContent"]["vat"], "25.50");
        assert_eq!(vat_res["structuredContent"]["gross"], "125.50");

        // 3. Create a staging voucher draft with an embedded PDF receipt
        let create_res = call_tool(
            &mut server,
            4,
            "create_staged_voucher",
            json!({
                "series_code": "MY",
                "entry_date": "2026-03-10",
                "description": "Konsultointi maaliskuu",
                "notes": "AI-ehdotus: myynti 25,5 % ALV",
                "lines": [
                    { "account_code": "1910", "side": "debit", "amount": "125.50" },
                    { "account_code": "3000", "side": "credit", "amount": "100.00", "vat_code": "ALV255" },
                    { "account_code": "2939", "side": "credit", "amount": "25.50" }
                ],
                "receipt_paths": [receipt_path.to_str().unwrap()]
            }),
        );
        assert_eq!(create_res["isError"], false);
        assert_eq!(create_res["structuredContent"]["validation"]["valid"], true);
        assert_eq!(
            create_res["structuredContent"]["receipts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let draft_id = create_res["structuredContent"]["staged_voucher"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 4. Default mode blocks commit_staged_voucher
        let blocked = call_tool(
            &mut server,
            5,
            "commit_staged_voucher",
            json!({ "staged_voucher_id": draft_id }),
        );
        assert_eq!(blocked["isError"], true);

        // 5. Read kirja://drafts resource sees the pending draft
        let res_read = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "resources/read",
                "params": { "uri": "kirja://drafts" }
            }))
            .unwrap();
        let text = res_read["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(text.contains("Konsultointi maaliskuu"));

        // 6. Direct-commit mode promotes the draft + receipt into the immutable ledger
        let mut commit_server = McpServer::new(McpServerConfig {
            ledger_path: db.clone(),
            read_only: false,
            allow_direct_commit: true,
            allowed_dirs: vec![dir.path().to_path_buf()],
        });
        let committed = call_tool(
            &mut commit_server,
            7,
            "commit_staged_voucher",
            json!({ "staged_voucher_id": draft_id }),
        );
        assert_eq!(committed["isError"], false);
        assert_eq!(committed["structuredContent"]["display_number"], "MY-0001");
        assert_eq!(
            committed["structuredContent"]["receipts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // 7. Verify ALV report & Kirjanpitolaki integrity check
        let alv = call_tool(
            &mut commit_server,
            8,
            "get_report",
            json!({ "report_type": "alv", "format": "json" }),
        );
        assert_eq!(alv["isError"], false);
        assert_eq!(alv["structuredContent"]["total_sales_vat"], "25.50");

        let integrity = call_tool(&mut commit_server, 9, "check_integrity", json!({}));
        assert_eq!(integrity["isError"], false);
        assert_eq!(integrity["structuredContent"]["ok"], true);
        assert_eq!(
            integrity["structuredContent"]["triggers_verified"],
            REQUIRED_TRIGGERS.len()
        );
    }

    #[test]
    fn mcp_read_only_mode_blocks_staging_writes() {
        let (_dir, db) = create_test_ledger();
        let mut ro_server = McpServer::new(McpServerConfig {
            ledger_path: db,
            read_only: true,
            allow_direct_commit: true, // read_only must take precedence
            allowed_dirs: Vec::new(),
        });

        let tools_resp = ro_server
            .handle_message(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
            .unwrap();
        let tool_names: Vec<&str> = tools_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(!tool_names.contains(&"create_staged_voucher"));
        assert!(!tool_names.contains(&"commit_voucher"));
        assert!(!tool_names.contains(&"export_report_pdf"));
        assert!(!tool_names.contains(&"inspect_csv_statement"));

        let res = call_tool(
            &mut ro_server,
            2,
            "create_staged_voucher",
            json!({
                "entry_date": "2026-03-10",
                "description": "Blocked",
                "lines": [
                    { "account_code": "1910", "side": "debit", "amount": "10.00" },
                    { "account_code": "3000", "side": "credit", "amount": "10.00" }
                ]
            }),
        );
        assert_eq!(res["isError"], true);
    }

    #[test]
    fn mcp_enforces_allowed_dir_confinement_and_no_clobber_pdf_export() {
        let (ledger_dir, db) = create_test_ledger();
        let allowed_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();

        let outside_secret = outside_dir.path().join("secret.env");
        std::fs::write(&outside_secret, "SECRET_KEY=supersecret\n").unwrap();

        let allowed_csv = allowed_dir.path().join("bank.csv");
        std::fs::write(&allowed_csv, "Date;Amount\n2026-01-10;100,00\n").unwrap();

        // 1. Default server with no allowed_dirs blocks all local filesystem tools
        let mut locked_server = McpServer::new(McpServerConfig {
            ledger_path: db.clone(),
            read_only: false,
            allow_direct_commit: false,
            allowed_dirs: Vec::new(),
        });
        let blocked_csv = call_tool(
            &mut locked_server,
            1,
            "inspect_csv_statement",
            json!({ "csv_path": allowed_csv.to_str().unwrap() }),
        );
        assert_eq!(blocked_csv["isError"], true);

        let blocked_pdf = call_tool(
            &mut locked_server,
            2,
            "export_report_pdf",
            json!({
                "report_type": "tase",
                "output_path": allowed_dir.path().join("tase.pdf").to_str().unwrap()
            }),
        );
        assert_eq!(blocked_pdf["isError"], true);

        // 2. Server with explicit allowed_dir allows inside-dir reads & new PDF writes,
        //    but blocks outside-dir reads, non-PDF writes, overwrites, and touching the ledger
        let mut scoped_server = McpServer::new(McpServerConfig {
            ledger_path: db.clone(),
            read_only: false,
            allow_direct_commit: false,
            allowed_dirs: vec![
                allowed_dir.path().to_path_buf(),
                ledger_dir.path().to_path_buf(),
            ],
        });

        let ok_csv = call_tool(
            &mut scoped_server,
            3,
            "inspect_csv_statement",
            json!({ "csv_path": allowed_csv.to_str().unwrap() }),
        );
        assert_eq!(ok_csv["isError"], false);

        let blocked_outside = call_tool(
            &mut scoped_server,
            4,
            "inspect_csv_statement",
            json!({ "csv_path": outside_secret.to_str().unwrap() }),
        );
        assert_eq!(blocked_outside["isError"], true);

        // Cannot read or overwrite the .kirja ledger even though ledger_dir is in allowed_dirs
        let blocked_ledger_read = call_tool(
            &mut scoped_server,
            5,
            "inspect_csv_statement",
            json!({ "csv_path": db.to_str().unwrap() }),
        );
        assert_eq!(blocked_ledger_read["isError"], true);

        // Non-.pdf output must be rejected
        let blocked_ext = call_tool(
            &mut scoped_server,
            6,
            "export_report_pdf",
            json!({
                "report_type": "tase",
                "output_path": allowed_dir.path().join("overwrite.txt").to_str().unwrap()
            }),
        );
        assert_eq!(blocked_ext["isError"], true);

        // New .pdf inside allowed_dir succeeds once, then refuses to overwrite
        let pdf_out = allowed_dir.path().join("tase.pdf");
        let first_pdf = call_tool(
            &mut scoped_server,
            7,
            "export_report_pdf",
            json!({
                "report_type": "tase",
                "output_path": pdf_out.to_str().unwrap()
            }),
        );
        assert_eq!(first_pdf["isError"], false);
        assert!(pdf_out.exists());

        let overwrite_pdf = call_tool(
            &mut scoped_server,
            8,
            "export_report_pdf",
            json!({
                "report_type": "tase",
                "output_path": pdf_out.to_str().unwrap()
            }),
        );
        assert_eq!(overwrite_pdf["isError"], true);
    }
}
