# `kirja-mcp`: rules for this crate

These add to the root [AGENTS.md](../../AGENTS.md).

## Permission modes

The server runs in one of three modes, set in `McpServerConfig`:

| Mode | Flag | Allowed |
|---|---|---|
| Staging drafts | *(default)* | Read the ledger; create and edit staged vouchers, invoice drafts, contacts and report templates |
| Read-only | `--read-only` | Read only. The ledger is opened with `query_only = ON` |
| Direct commit | `--allow-direct-commit` | Also commits, reversals, receipt attachments, invoice finalization, payments and series mode |

- `tools/list` MUST show only the tools that the current mode allows. `tools/call` MUST refuse any tool the mode hides, even when the caller knows its name.
- Period locks (`lock-period`, `lock-vat`) are irreversible and MUST NEVER be exposed over MCP, in any mode.
- File paths are allowed only inside the `--allow-dir` directories. Never open a caller-supplied path any other way:
  - To read an input file (a statement or receipt), use `read_allowed_file` or `read_allowed_receipt`. They also enforce the size limits.
  - To write an export, use `resolve_allowed_*`. It refuses to overwrite an existing file.
- PDF receipts are read only in the helper process of `src/receipt_pdf.rs`, which has limits for time and memory. Never read one in the server. A program that calls `run_stdio_server` must call `run_pdf_page_helper` first.
- Every argument comes from an untrusted model. Check types, sizes and amounts, and return a tool error, never a panic.

## Adding or changing a tool

1. Pass EUR amounts as decimal strings and parse them with `kirja_core::parse_eur`, never as JSON numbers.
2. Add a call to `calls()` in `tests/tool_matrix.rs`. `matrix_covers_every_tool_the_server_can_list` fails until you do.
3. Regenerate the schema snapshot and review the diff:
   ```bash
   UPDATE_SNAPSHOTS=1 cargo test -p kirja-mcp --test tools_list_snapshot
   ```
4. If the tool takes free-form input, add a case to `tests/hostile_input.rs`.
5. Update the tool list in `README.md` and in the `plugin/` skills if they mention it.

## Tests

```bash
cargo test -p kirja-mcp
cargo test -p kirja-cli --test mcp_stdio   # end-to-end over stdio
```

The `mcp_message` fuzz target (see `fuzz/README.md`) checks that no message in staging mode can reach the immutable ledger.
