# UI tests

Browser tests for the desktop UI in `src-tauri/ui`, run with [Playwright](https://playwright.dev/) in Chromium and WebKit.

The page runs with a fake `window.__TAURI__` (see `tests/harness.mjs`). The fake backend starts from `fixtures/snapshot.json`, which the Rust test `ui_test_fixture_matches_the_backend_snapshot` in `src-tauri/src/ipc_tests.rs` builds from the real `get_ledger_snapshot` command. If the backend's data changes, that Rust test fails until you regenerate the fixture:

```sh
UPDATE_SNAPSHOTS=1 cargo test -p kirja-desktop ui_test_fixture
```

Run the tests:

```sh
cd src-tauri/ui-tests
npm ci --ignore-scripts
npx playwright install chromium webkit   # once
npx playwright test
```

These tests check the UI on its own: rendering, keyboard shortcuts, escaping and the arguments sent to `invoke`. The Rust tests in `src-tauri/src/ipc_tests.rs` check the commands themselves, and that every `invoke` call in `app.js` names a registered command with all its required arguments.

Nothing in this folder is bundled into the app: Tauri only ships `src-tauri/ui`.
