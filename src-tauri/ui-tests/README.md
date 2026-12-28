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

`tests/accessibility.spec.mjs` checks every view and dialog in both themes with [axe](https://github.com/dequelabs/axe-core) (WCAG 2.1 A and AA). `tests/text-size.spec.mjs` checks that they also fit in 480 × 320 px, which is the smallest window at 200% text size. Add a new view or dialog to `tests/states.mjs`, so that both check it. axe takes a placeholder for the name of a field, so check names with `toHaveAccessibleName`.

## Screenshots

`npm run screenshots` retakes every screenshot on the website and in the main README:

- `screenshots/demo-ledger.mjs` builds the ledger of a made-up company, *Koodipaja Oy*, with the `kirja` CLI.
- The ignored Rust test `screenshot_backend` in `src-tauri/src/ipc_tests.rs` serves the real desktop commands on `127.0.0.1` while the script runs.
- `screenshots/capture.spec.mjs` opens each view in WebKit and writes the PNGs to `docs/screenshots` and to `public/assets/screenshots` in the website's repository.
- `screenshots/encode-webp.mjs` writes the smaller WebP versions for the website.

The website has its own repository, which the script expects in `../kirjanpito.work` next to this one. Set `KIRJA_WEBSITE_DIR` if your checkout is elsewhere. Commit the website's images there.

The pictures show the version of the code they are taken from, so check out the newest release's tag to photograph that release. The update notice offers that version to a user of the version before it in `CHANGELOG.md`.

It needs macOS or Linux. Review the images afterwards, and change the `?v=` in the website's image URLs so that browsers fetch the new files. The dates in the demo ledger are fixed, but overdue days are counted from today, so move the invoice dates in `demo-ledger.mjs` when needed.

Nothing in this folder is bundled into the app: Tauri only ships `src-tauri/ui`.
