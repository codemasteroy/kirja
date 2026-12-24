# kirja fuzz targets

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) targets for the inputs kirja reads from
untrusted sources. They check that bad input returns an error instead of panicking, hanging or
using unbounded memory.

| Target | Input |
|---|---|
| `tlk` | Legacy Tappio `.tlk` bytes (Windows-1252 or UTF-8), parsed and turned into voucher drafts |
| `camt053` | ISO 20022 CAMT.053 XML bank statements |
| `csv` | CSV bank statements: encoding, delimiter and column detection, then parsing |
| `capture` | Receipt packages (`.kuitti`) from the phone. Also asserts that whatever decodes survives a round trip. |
| `mcp_message` | MCP JSON-RPC messages in the default staging-drafts mode. Also asserts that no voucher reaches the immutable ledger. |
| `ledger_file` | Byte patches applied to a valid `.kirja` file, then a read-only open and `verify_integrity` |

The crate is outside the main workspace because cargo-fuzz needs a nightly toolchain.

## Running

```bash
cargo install cargo-fuzz --locked
rustup toolchain install nightly
cd fuzz
cargo +nightly fuzz run tlk corpus/tlk seeds/tlk -- -max_total_time=60
```

`seeds/` holds small, synthetic starting inputs and is committed. `corpus/` and `artifacts/` are
generated and ignored. To reproduce a crash from CI, download the `fuzz-artifacts-<target>`
artifact and run `cargo +nightly fuzz run <target> <file>`.

The `Fuzz` workflow runs each target for 60 seconds on pull requests that touch the parsers,
storage or MCP crates, and for 15 minutes nightly. Do not add real ledgers, statements or
receipts to `seeds/`.
