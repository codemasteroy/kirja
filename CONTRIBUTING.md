# Contributing to kirja

Thank you for helping with kirja. Bug reports, ideas, accounting knowledge and code are all welcome. You can write in English or Finnish.

Everyone who takes part is expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Report a bug

1. Search the [open issues](https://github.com/codemasteroy/kirja/issues) first.
2. Open a [bug report](https://github.com/codemasteroy/kirja/issues/new?template=bug_report.yml) and say what you did, what happened and what you expected.
3. Give the kirja version (`kirja --version`, or *Tietoja & julkaisutiedot…* in the desktop app) and your operating system.

**Never attach a real ledger, bank statement, receipt or invoice.** Issues are public. If a file is needed to show the problem, make a small one with made-up data.

**Do not report security problems in a public issue.** This includes any way to change or delete committed vouchers, get around a period lock, or break the receipt checksums. Report these privately as described in [SECURITY.md](.github/SECURITY.md).

## Suggest a feature

Open a [feature request](https://github.com/codemasteroy/kirja/issues/new?template=feature_request.yml) and describe the bookkeeping task you are trying to do, not only the solution you have in mind. Keep these limits in mind:

- **No hosted services.** kirja works offline and keeps everything in one `.kirja` file. It has no accounts, no cloud sync and no telemetry.
- **Finnish bookkeeping.** kirja follows the Finnish Accounting Act (*Kirjanpitolaki 1336/1997*) and Finnish VAT rules. Rules of other countries are out of scope.
- **Simple by default.** Options and warnings for rare cases are usually declined.

## Share accounting knowledge

You do not need to write code to help. If a chart of accounts, VAT code, report layout or Finnish term is wrong or missing, open an issue and, where you can, point to the law or to guidance from Verohallinto or Kirjanpitolautakunta (KILA).

## Contribute code

For anything larger than a small fix, open an issue first so that we can agree on the approach before you spend time on it.

1. Read [ONBOARDING.md](ONBOARDING.md). It covers setup, where things live, and the steps for your first pull request.
2. Follow the rules in [AGENTS.md](AGENTS.md). They are written for AI agents, but they apply to everyone. The ones that matter most:
   - Money is always `rust_decimal::Decimal`, never `f32` or `f64`.
   - Committed vouchers, receipts and locked periods never change. Corrections are new vouchers.
   - Every input file is untrusted: return an error, never panic, and keep the size limits.
   - Crates depend on each other only as the table in `AGENTS.md` allows.
3. Add a test for the change.
4. Run the checks before you open the pull request:

   ```bash
   cargo fmt --all -- --check
   cargo check --workspace --all-targets
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo run -p kirja-cli -- --help
   ```

5. Fill in the pull request template. Pull requests are squash-merged, so the title follows [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/), such as `fix: reject amounts with misplaced spaces`.

Keep each pull request to one change. Use only made-up data in tests and fixtures.

### AI-assisted contributions

Much of kirja is written with AI coding agents, and you may use them too. You are responsible for what you submit: read the whole diff, make sure the tests pass, and be ready to explain the change in review.

## License

kirja is licensed under either the [Apache License 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at the user's choice. Unless you say otherwise, anything you contribute is licensed in the same way, with no extra terms.
