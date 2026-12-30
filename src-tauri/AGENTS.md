# `kirja-desktop` (`src-tauri`): rules for this crate

These add to the root [AGENTS.md](../AGENTS.md).

## Backend (`src/lib.rs`)

- Keep commands thin. Parsing, validation, VAT math and storage belong in the library crates.
- A command that reads or writes a file MUST check the path with `require_approved_read_path` or `require_approved_write_path`. A path is approved only through the native file dialog or the OS opening a `.kirja` or `.kuitti` file.
- A new command needs a test in `src/ipc_tests.rs`. That file also checks that every `invoke` in `ui/app.js` names a registered command with all its required arguments.

## Frontend (`ui/`)

- Plain HTML, CSS and JavaScript, with no bundler or npm packages. Tauri ships only `ui/`.
- Send amounts to Rust as the raw strings the user typed. Never compute money in JavaScript.
- Escape everything that comes from the ledger before inserting it into the page. Use `escapeHtml` in `app.js` for any data put into `innerHTML`.
- Don't loosen the CSP in `tauri.conf.json` or load anything from the network.
- The app is keyboard-first (`F2`–`F10`). A new view gets a shortcut and works without a mouse.
- The text can be enlarged to 200%, so a view or dialog must also fit in 480 × 320 px. Only wide tables may scroll sideways, inside `.table-scroll` or `.narrow-scroll`.
- Follow the visual design in `ui/styles.css`. It matches the website, kirjanpito.work.

## Tests

```bash
cargo test -p kirja-desktop
# When ui/ changes (needs Node.js):
(cd ui-tests && npm ci --ignore-scripts && npx playwright install chromium webkit && npx playwright test)
```

If the backend snapshot changes, `ui_test_fixture_matches_the_backend_snapshot` fails until you regenerate the fixture and review the diff:

```bash
UPDATE_SNAPSHOTS=1 cargo test -p kirja-desktop ui_test_fixture
```

See `ui-tests/README.md` for how the fake Tauri backend works.
