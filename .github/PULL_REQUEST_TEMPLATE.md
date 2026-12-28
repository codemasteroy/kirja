## Summary

<!-- Briefly describe what this PR changes and why. -->

## Verification

- [ ] `cargo check --workspace --all-targets`
- [ ] `cargo test --workspace`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo run -p kirja-cli -- --help`
- [ ] Version bumped with `./scripts/release.sh <patch|minor> --prepare-only`, or only documentation changed (see `AGENTS.md` section 4)
- [ ] Security check of the full diff (`/security-review` or manual, see `AGENTS.md` section 5), with no unresolved findings
- [ ] Code review (`/code-review` or manual, see `AGENTS.md` section 6), with valid findings resolved or the remaining ones listed
- [ ] Local CodeRabbit review (`coderabbit review --agent --committed --base origin/main`, see `AGENTS.md` section 6), with valid findings resolved or the remaining ones listed

## Accounting Invariants Checklist (if applicable)

- [ ] All monetary/VAT calculations use `rust_decimal::Decimal` (no `f32`/`f64`)
- [ ] Double-entry zero-sum guarantee preserved
- [ ] Immutability guarantees (*Muuttumattomuusvaatimus*) preserved in domain and SQLite triggers
- [ ] Crate dependency boundaries in `AGENTS.md` respected
