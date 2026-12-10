## Summary

<!-- Briefly describe what this PR changes and why. -->

## Verification

- [ ] `cargo check --workspace --all-targets`
- [ ] `cargo test --workspace`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo run -p kirja-cli -- --help`

## Accounting Invariants Checklist (if applicable)

- [ ] All monetary/VAT calculations use `rust_decimal::Decimal` (no `f32`/`f64`)
- [ ] Double-entry zero-sum guarantee preserved
- [ ] Immutability guarantees (*Muuttumattomuusvaatimus*) preserved in domain and SQLite triggers
- [ ] Crate dependency boundaries in `AGENTS.md` respected
