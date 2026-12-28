// Website and README screenshots of the desktop UI, with the demo ledger from
// demo-ledger.mjs open in the real backend (see global-setup.mjs). Run `npm run screenshots`.

import { copyFileSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test as base, expect } from "@playwright/test";
import { LEDGER_NAME } from "./demo-ledger.mjs";
import { websiteScreenshots } from "./website-dir.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");
const uiDir = path.join(repo, "src-tauri/ui");
const docsDir = path.join(repo, "docs/screenshots");

// Where the demo folder appears in the app; see SCREENSHOT_HOME in src-tauri/src/ipc_tests.rs.
const HOME = "/Users/matti/Documents/kirjanpito";
const file = (name) => `${HOME}/${name}`;

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".woff2": "font/woff2",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};

/** Runs in the page before app.js: `invoke` goes to the real backend through /__invoke. */
function installBridge({ ledger, offerUpdate }) {
  const call = async (cmd, args) => {
    const res = await fetch("/__invoke", { method: "POST", body: JSON.stringify({ cmd, args }) });
    const reply = await res.json();
    if ("err" in reply) throw reply.err;
    return reply.ok;
  };
  // The native file dialogs: the test queues the paths the "user" picks.
  window.__picks = [];
  const pick = async (write) => {
    const p = window.__picks.shift() ?? null;
    if (p) await call("__approve", { path: p, write });
    return p;
  };
  let pending = [ledger];
  const local = {
    take_pending_open_request: async () => {
      const p = pending.shift() ?? null;
      if (!p) return null;
      await call("__approve", { path: p, write: false });
      return { ledger: p, captures: [] };
    },
    pick_open_file: () => pick(false),
    pick_directory: () => pick(false),
    pick_save_file: () => pick(true),
    ask_confirm: () => true,
    set_window_theme: () => null,
    open_download_page: () => null,
    check_for_update: async () => {
      const { version, releases } = await call("get_app_info", {});
      const upToDate = { current_version: version, latest_version: version, published_at: null, security: false, update_available: false };
      if (!offerUpdate) return upToDate;
      // The version being photographed is the new one, and the release before it is installed.
      const i = releases.findIndex((r) => r.version === version);
      if (i < 0 || !releases[i + 1]) throw `CHANGELOG.md has no ${version} with an older release after it`;
      return { ...upToDate, current_version: releases[i + 1].version, published_at: releases[i].date, update_available: true };
    },
  };
  window.__TAURI__ = {
    core: {
      invoke: async (cmd, args = {}) => (local[cmd] ? local[cmd](args) : call(cmd, args)),
      convertFileSrc: (p, protocol) => `${protocol}://localhost/${p}`,
    },
    event: { listen: async () => () => {} },
  };
}

const test = base.extend({
  /** Whether check_for_update offers the running version to a user of the release before it. */
  offerUpdate: [false, { option: true }],
  colorScheme: ["light", { option: true }],

  app: async ({ page, offerUpdate, colorScheme }, use) => {
    const backend = process.env.KIRJA_SCREENSHOT_BACKEND;
    await page.emulateMedia({ colorScheme });
    await page.route("**/*", async (route) => {
      const req = route.request();
      const url = new URL(req.url());
      if (url.host !== "kirja.test") return route.abort();
      if (url.pathname === "/__invoke") {
        const res = await fetch(`${backend}/invoke`, {
          method: "POST",
          headers: { "x-kirja-token": process.env.KIRJA_SCREENSHOT_TOKEN },
          body: req.postData(),
        });
        return route.fulfill({ body: await res.text(), contentType: "application/json" });
      }
      const rel = decodeURIComponent(url.pathname === "/" ? "/index.html" : url.pathname);
      const target = path.resolve(uiDir, "." + rel);
      if (!target.startsWith(uiDir + path.sep)) return route.abort();
      try {
        await route.fulfill({ body: readFileSync(target), contentType: MIME[path.extname(target)] });
      } catch {
        await route.fulfill({ status: 404, body: "" });
      }
    });
    await page.addInitScript(installBridge, { ledger: file(LEDGER_NAME), offerUpdate });
    await page.goto("/");
    await expect(page.locator("#org-subtitle")).toHaveText("Koodipaja Oy");
    await page.evaluate(() => document.fonts.ready);

    const app = {
      page,
      /** Paths the next file dialogs return. */
      pick: (...names) => page.evaluate((ps) => window.__picks.push(...ps), names.map(file)),
      view: async (key, id) => {
        await page.keyboard.press(key);
        await expect(page.locator(`#view-${id}`)).toHaveClass(/active/);
      },
      /** Hides the "opened" message, which would shift everything measured after it. */
      settle: () => page.evaluate(() => document.getElementById("toast").classList.add("hidden")),
      /** Saves the window (at the given height) one element or a clip as <name>.png in the website. */
      shot: async (name, { width = 1280, height, element, clip, docs = false } = {}) => {
        if (height) await page.setViewportSize({ width, height });
        await page.mouse.move(0, 0);
        await page.evaluate(() => {
          document.activeElement?.blur();
          document.getElementById("toast").classList.add("hidden");
          document.querySelector("main.content").scrollTop = 0;
        });
        await page.waitForTimeout(250);
        const out = path.join(websiteScreenshots, `${name}.png`);
        await (element ?? page).screenshot({ path: out, clip, animations: "disabled", caret: "hide" });
        if (docs) copyFileSync(out, path.join(docsDir, `${name}.png`));
      },
    };
    await use(app);
  },
});

test("01 voucher entry", async ({ app }) => {
  const { page } = app;
  await app.view("F2", "entry");
  await page.fill("#v-date", "16.12.2026");
  await page.fill("#v-desc", "Konsultointi joulukuu — Asiakas Åbo Oy");
  await page.fill("#v-ref", "RF18539007547034");
  const lines = [
    ["1910", "1255,00", "", "", "Suoritus pankkitilille"],
    ["3000", "", "1000,00", "ALV255", "Konsultointipalkkio (veroton)"],
    ["2939", "", "255,00", "", "Myynnin ALV 25,5 %"],
  ];
  while ((await page.locator("#v-lines-body tr").count()) < lines.length) {
    await page.click("#btn-add-line");
  }
  for (const [i, [account, debit, credit, vat, desc]] of lines.entries()) {
    const row = page.locator("#v-lines-body tr").nth(i);
    await row.locator(".line-account").fill(account);
    if (debit) await row.locator(".line-debit").fill(debit);
    if (credit) await row.locator(".line-credit").fill(credit);
    if (vat) await row.locator(".line-vat").selectOption(vat);
    await row.locator(".line-desc").fill(desc);
  }
  await app.pick("konsultointilasku.pdf");
  await page.click("#btn-pick-draft-receipt");
  await expect(page.locator("#v-receipt-chips")).toContainText(".pdf");
  await app.shot("01-voucher-entry", { height: 640, docs: true });
});

test("02 journal", async ({ app }) => {
  await app.view("F3", "journal");
  await expect(app.page.locator("#journal-list")).toContainText("MU-0011");
  await app.shot("02-journal", { height: 900, docs: true });
  // One voucher with the table header, cut off above the total row.
  await app.page.fill("#journal-filter", "Verkkola");
  await expect(app.page.locator(".journal-entry")).toHaveCount(1);
  await app.settle();
  const table = await app.page.locator(".journal-ledger").boundingBox();
  const entry = await app.page.locator(".journal-entry").boundingBox();
  await app.shot("journal-voucher", { clip: { ...table, height: entry.y + entry.height - table.y } });
});

test("03 reports", async ({ app }) => {
  const { page } = app;
  await app.view("F5", "reports");
  await page.selectOption("#rep-type", "tuloslaskelma");
  await page.click("#btn-preview-report");
  await expect(page.locator("#report-preview")).toContainText("TULOSLASKELMA");
  await app.shot("03-reports", { height: 740, docs: true });
});

test("04 csv import", async ({ app }) => {
  const { page } = app;
  await app.view("F6", "import");
  await app.pick("tiliote-2026-12.csv");
  await page.click("#btn-browse-csv");
  await expect(page.locator("#csv-mapping-section")).toBeVisible();
  await page.click("#btn-csv-preview");
  await expect(page.locator("#csv-events-tbody tr")).toHaveCount(4);
  await app.shot("04-csv-import", { width: 1360, height: 1200, docs: true });
});

test("05 drafts and MCP", async ({ app }) => {
  const { page } = app;
  await app.view("F8", "drafts");
  await expect(page.locator("#drafts-list")).toContainText("Kuvaamo Valo Oy");
  await app.shot("05-drafts-mcp", { height: 1350, docs: true });
  const card = page.locator("#drafts-list > *").filter({ hasText: "Pilvipalvelu Häme Oy" }).first();
  await app.shot("draft-review", { element: card });
});

for (const [name, scheme] of [
  ["06-accounts-ledger", "light"],
  ["07-dark-mode", "dark"],
]) {
  test.describe(name, () => {
    test.use({ colorScheme: scheme });
    test(`${name}`, async ({ app }) => {
      const { page } = app;
      await app.view("F4", "accounts");
      await page.check("#account-only-used");
      await page.locator("#view-accounts tr", { hasText: "Pankkitili" }).first().click();
      await expect(page.locator("#view-accounts")).toContainText("Loppusaldo");
      await app.shot(name, { height: 980, docs: true });
    });
  });
}

test("08 invoicing", async ({ app }) => {
  const { page } = app;
  await app.view("F9", "invoices");
  await page.locator("tr", { hasText: "#1005" }).locator(".inv-act-edit").click();
  await expect(page.locator("#view-invoices")).toContainText("Virtuaaliviivakoodi");
  await app.shot("08-invoicing", { width: 1360, height: 1260, docs: true });
});

test("09 tappio import", async ({ app }) => {
  const { page } = app;
  await app.view("F6", "import");
  await page.click('[data-import-tab="tlk"]');
  await app.pick("koodipaja-2025.kirja");
  await page.click("#btn-browse-tlk-target");
  await app.pick("koodipaja-2025.tlk");
  await page.click("#btn-browse-tlk");
  await expect(page.locator("#tlk-review-section")).toBeVisible();
  await app.shot("09-tappio-import", { height: 1120, docs: true });
});

test("10 integrity check", async ({ app }) => {
  const { page } = app;
  await app.view("F7", "audit");
  await page.click("#btn-run-check");
  await expect(page.locator("#audit-result")).toContainText(/tosite/i);
  await app.shot("10-integrity-check", { height: 520, docs: true });
});

test.describe("11 update notice", () => {
  test.use({ offerUpdate: true });
  test("11 update notice", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#update-banner")).toBeVisible();
    // A narrow window, so that the text stays readable on a phone.
    await app.shot("11-update-notice", { width: 860, height: 800, element: page.locator("#update-banner") });
  });
});

test("12 new ledger", async ({ app }) => {
  const { page } = app;
  await page.click("#btn-ledger-menu");
  await page.click("#btn-new-ledger");
  const dialog = page.locator("#new-ledger-dialog");
  await expect(dialog).toBeVisible();
  await dialog.locator("select").first().selectOption("yhdistys");
  await dialog.getByLabel("Nimi / Organisaatio").fill("Esimerkkiyhdistys ry");
  await app.shot("12-new-ledger", { element: dialog });
});
