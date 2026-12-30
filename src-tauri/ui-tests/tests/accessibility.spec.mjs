import AxeBuilder from "@axe-core/playwright";
import { test, expect } from "./harness.mjs";
import { backend, dialogs, fillLedger, popups, views } from "./states.mjs";

const WCAG_AA = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

async function violations(page, part = "body") {
  const { violations } = await new AxeBuilder({ page }).include(part).withTags(WCAG_AA).analyze();
  return violations.flatMap(({ id, nodes }) => nodes.map((n) => `${id}: ${n.target} ${n.any[0]?.message ?? ""}`));
}

test.describe("axe finds nothing in", () => {
  test.use({ backend });
  for (const [name, open, visible] of [...views, ...popups, ...dialogs]) {
    test(name, async ({ app }) => {
      const { page } = app;
      // A colour on its way to another one has some other contrast.
      await page.addStyleTag({ content: "* { transition: none !important; }" });
      await fillLedger(app);
      await open(page);
      await expect(page.locator(visible).first()).toBeVisible();
      for (const colorScheme of ["light", "dark"]) {
        await page.emulateMedia({ colorScheme });
        expect(await violations(page), colorScheme).toEqual([]);
      }
    });
  }
});

// axe only looks at the page as it is, not at what is under the pointer.
for (const colorScheme of ["light", "dark"]) {
  test(`small faint text is readable also under the pointer (${colorScheme})`, async ({ app }) => {
    const { page } = app;
    await page.addStyleTag({ content: "* { transition: none !important; }" });
    await page.emulateMedia({ colorScheme });
    await page.keyboard.press("F4");
    const row = page.locator(".account-row", { has: page.locator(".count-zero") }).first();
    for (const button of ['.nav-item[data-view="journal"]', '.nav-item[data-view="accounts"]', "#btn-sidebar-version"]) {
      await page.locator(button).hover();
      expect(await violations(page, button), button).toEqual([]);
    }
    const code = await row.getAttribute("data-code");
    await row.hover();
    expect(await violations(page, `[data-code="${code}"]`)).toEqual([]);
    await row.click();
    expect(await violations(page, `[data-code="${code}"]`)).toEqual([]);
    await page.keyboard.press("F2");
    for (const button of ["#btn-add-line", "#btn-commit-voucher"]) {
      await page.locator(button).hover();
      expect(await violations(page, button), button).toEqual([]);
    }
  });
}

test("the dark theme has the same colours by choice and by system", async ({ app }) => {
  const { page } = app;
  const colours = () => page.evaluate(() => {
    const rules = [...document.styleSheets[0].cssRules].filter((r) => r.selectorText === ":root");
    const names = [...rules[0].style].filter((n) => n.startsWith("--"));
    return names.map((n) => `${n}: ${getComputedStyle(document.documentElement).getPropertyValue(n)}`);
  });
  await page.emulateMedia({ colorScheme: "dark" });
  const bySystem = await colours();
  await page.emulateMedia({ colorScheme: "light" });
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "dark"));
  expect(await colours()).toEqual(bySystem);
});

// axe takes a placeholder for a name, so the names themselves are checked.
test.describe("the fields of a row are named after their columns", () => {
  test.use({ backend });
  const expectNames = async (row, names) => {
    for (const [selector, name] of Object.entries(names)) {
      await expect(row.locator(selector)).toHaveAccessibleName(name);
    }
    // None is forgotten: a calendar button is named the same everywhere.
    await expect(row.locator("input, select, button:not(.fi-date-btn)")).toHaveCount(Object.keys(names).length);
  };
  const openView = async (app, name) => {
    await fillLedger(app);
    await views.find(([n]) => n === name)[1](app.page);
  };

  test("in Tositesyöttö", async ({ app }) => {
    await fillLedger(app);
    await expectNames(app.page.locator("#v-lines-body tr").first(), {
      ".line-account": "Tili", ".line-debit": "Debet €", ".line-credit": "Kredit €", ".line-vat": "ALV-koodi",
      ".line-vat-amount": "ALV €", ".line-desc": "Riviselite", ".btn-icon": "Poista rivi",
    });
  });

  test("on an invoice", async ({ app }) => {
    await openView(app, "the invoice editor");
    await expectNames(app.page.locator("#inv-lines-body tr").first(), {
      ".inv-l-desc": "Kuvaus", ".inv-l-qty": "Määrä", ".inv-l-unit": "Yks.", ".inv-l-price": "à-hinta (0%)",
      ".inv-l-vat": "ALV-koodi", ".inv-l-acc": "Myyntitili", ".inv-l-del": "Poista rivi",
    });
  });

  test("in the CSV review", async ({ app }) => {
    await openView(app, "the CSV review");
    await expectNames(app.page.locator(".csv-event-row").first(), {
      ".csv-ev-date": "Päivämäärä", ".csv-ev-amount": "Summa €", ".csv-ev-vat": "ALV-%", ".csv-ev-source": "Lähdetili (K)",
      ".csv-ev-target": "Kohdetili (D)", ".csv-ev-vat-acct": "ALV-tili", ".csv-ev-desc": "Selite", ".csv-ev-ref": "Viite",
      ".csv-ev-lines": "Piilota", ".csv-ev-remove": "Poista rivi tuonnista",
    });
    await expectNames(app.page.locator(".csv-editor-row tr[data-lidx]").first(), {
      ".led-acc": "Tili", ".led-debit": "Debet €", ".led-credit": "Kredit €", ".led-vat": "ALV-koodi",
      ".led-desc": "Riviselite", ".led-del": "Poista vientirivi",
    });
  });

  test("in the Tappio review", async ({ app }) => {
    await openView(app, "the Tappio review");
    await expectNames(app.page.locator(".tlk-review-row").first(), {
      ".tlk-item-action": "Toiminto", ".tlk-item-date": "Päiväys", ".tlk-item-desc": "Selite", ".tlk-toggle-lines": "Piilota",
    });
  });
});

test.describe("accounts in Tilikartta", () => {
  test.use({ backend });
  const button = (page, code) => page.locator(`.account-row[data-code="${code}"]`).getByRole("button");
  const opened = async (app) => (await app.calls("get_account_ledger")).map((c) => c.args.accountCode);

  test("are table rows with a button that tells which one is open", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F4");
    const row = page.getByRole("row", { name: /1910/ });
    await expect(row.getByRole("cell")).toHaveCount(6);
    await expect(button(page, "1910")).toHaveAccessibleName(/^1910 \S/);
    await expect(page.locator("#accounts-tbody [aria-current]")).toHaveCount(0);
    await button(page, "1910").focus();
    for (const [key, code] of [["Enter", "1910"], ["Space", "1910"]]) {
      await page.keyboard.press(key);
      await expect(button(page, code)).toHaveAttribute("aria-current", "true");
      await expect(button(page, code)).toBeFocused();
    }
    expect(await opened(app)).toEqual(["1910", "1910"]);
    // Also after the list is drawn again.
    await page.evaluate(() => renderAccounts());
    await expect(button(page, "1910")).toHaveAttribute("aria-current", "true");
    await page.keyboard.press("Escape");
    await expect(page.locator("#accounts-tbody [aria-current]")).toHaveCount(0);
  });

  test("open once with a click anywhere on the row, and the arrow keys go on from there", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F4");
    const rows = page.locator(".account-row");
    await rows.nth(0).locator("td").nth(1).click();
    await expect(rows.nth(0).getByRole("button")).toBeFocused();
    await expect(rows.nth(0)).toHaveCSS("outline-style", "solid");
    await page.keyboard.press("ArrowDown");
    await expect(rows.nth(1).getByRole("button")).toBeFocused();
    expect(await opened(app)).toHaveLength(1);
    await rows.nth(1).getByRole("button").click();
    expect(await opened(app)).toHaveLength(2);
    await expect(page.locator("#accounts-tbody [aria-current]")).toHaveCount(1);
    await expect(rows.nth(1).getByRole("button")).toHaveAttribute("aria-current", "true");
    await page.keyboard.press("ArrowUp");
    await expect(rows.nth(0).getByRole("button")).toBeFocused();
  });
});

test("a heading in Tilikartta can be edited with the mouse and the keyboard", async ({ app }) => {
  const { page } = app;
  await page.evaluate(() => {
    const core = window.__TAURI__.core;
    const real = core.invoke;
    core.invoke = async (cmd, args) => {
      if (cmd !== "update_account") return real(cmd, args);
      window.updated = args.req;
      const changed = window.__kirjaTest.snapshot;
      Object.assign(changed.accounts.find((a) => a.code === args.req.code), args.req);
      return structuredClone(changed);
    };
    // Changes the ledger, so that reading it again does not undo it.
    window.setParent = (code, parent) => {
      window.__kirjaTest.snapshot.accounts.find((a) => a.code === code).parent_code = parent;
      return refreshSnapshotIfChanged({ force: true });
    };
  });
  await page.keyboard.press("F4");
  const dialog = page.locator("#account-dialog");
  const row = page.locator('.heading-row[data-code="3000H"]');
  const button = row.getByRole("button");
  await expect(button).toHaveAccessibleName(/3000H LIIKEVAIHTO/);
  await row.locator("td").nth(1).click();
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(button).toBeFocused();

  // The arrow keys reach it from the accounts around it.
  await page.keyboard.press("ArrowDown");
  await expect(page.locator('.account-row[data-code="3000"]').getByRole("button")).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Enter");
  await expect(page.locator("#acc-code")).toHaveValue("3000H");
  await expect(page.locator("#acc-dialog-title")).toHaveText("Muokkaa otsikkoa 3000H");
  await expect(page.locator("#acc-heading")).toBeChecked();
  // It has accounts under it.
  await expect(page.locator("#acc-heading")).toBeDisabled();
  await expect(page.locator("#acc-group-note")).toBeVisible();
  await expect(page.locator("#acc-heading")).toHaveAccessibleDescription(/Siirrä tilit ensin/);
  await page.locator("#acc-name").fill("MYYNTI");
  await page.locator("#acc-active").uncheck();
  await page.locator("#acc-submit").click();
  await expect(dialog).toBeHidden();
  await expect(row).toContainText("MYYNTI Ei käytössä");
  await expect(button).toBeFocused();
  expect(await page.evaluate(() => window.updated)).toMatchObject({
    code: "3000H", name: "MYYNTI", is_heading: true, is_active: false, account_type: "revenue", default_vat_code: null,
  });
  await expect(page.locator("#toast")).toContainText("Otsikko 3000H (MYYNTI) päivitetty.");

  // Out of use it is not offered as a parent, but stays as the parent it is.
  const parents = page.locator("#acc-parent");
  await page.locator("#btn-add-account").click();
  await expect(parents.locator('option[value="4000H"]')).toHaveCount(1);
  await expect(parents.locator('option[value="3000H"]')).toHaveCount(0);
  await page.keyboard.press("Escape");
  await page.evaluate(() => openAccountDialog(snapshot.accounts.find((a) => a.code === "3010")));
  await expect(parents).toHaveValue("3000H");
  await page.keyboard.press("Escape");
  // So does an ordinary account.
  await page.evaluate(async () => {
    await setParent("3020", "3010");
    openAccountDialog(snapshot.accounts.find((a) => a.code === "3020"));
  });
  await expect(parents).toHaveValue("3010");
  await page.keyboard.press("Escape");
  // A heading under this one can't be its parent.
  await page.evaluate(async () => {
    await setParent("5000H", "4000H");
    openAccountDialog(snapshot.accounts.find((a) => a.code === "4000H"));
  });
  await expect(parents.locator('option[value="7000H"]')).toHaveCount(1);
  await expect(parents.locator('option[value="5000H"]')).toHaveCount(0);
  await page.keyboard.press("Escape");

  // When a search hides the saved heading, the focus goes to the search field.
  await page.locator("#account-filter").fill("liiketoiminnan muut");
  const other = page.locator('.heading-row[data-code="7000H"]');
  await other.getByRole("button").press("Enter");
  await page.locator("#acc-name").fill("KULUT");
  await page.locator("#acc-submit").click();
  await expect(dialog).toBeHidden();
  await expect(other).toHaveCount(0);
  await expect(page.locator("#account-filter")).toBeFocused();

  // A heading that becomes an account keeps the focus.
  await page.evaluate(() => setParent("6850", null));
  await page.locator("#account-filter").fill("");
  await page.locator('[data-code="6800H"]').getByRole("button").press("Enter");
  await expect(page.locator("#acc-group-note")).toBeHidden();
  await expect(page.locator("#acc-heading")).toHaveAccessibleDescription("");
  await page.locator("#acc-heading").uncheck();
  await page.locator("#acc-submit").click();
  await expect(dialog).toBeHidden();
  await expect(page.locator('.account-row[data-code="6800H"]').getByRole("button")).toBeFocused();
});

test("an account with vouchers only in another fiscal year can't be reclassified", async ({ app }) => {
  const { page } = app;
  await page.keyboard.press("F4");
  const open = (code, used) => page.evaluate(([code, used]) => {
    snapshot.account_summaries = {};
    snapshot.accounts_with_vouchers = used;
    openAccountDialog(snapshot.accounts.find((a) => a.code === code));
  }, [code, used]);
  const locked = ["#acc-type", "#acc-report-group", "#acc-heading"].map((id) => page.locator(id));
  await open("6130", ["6130"]);
  await expect(page.locator("#acc-reclassify-note")).toBeVisible();
  for (const field of locked) await expect(field).toBeDisabled();
  await expect(page.locator("#acc-name")).toBeEnabled();
  await page.keyboard.press("Escape");
  await open("6130", ["1910"]);
  await expect(page.locator("#acc-reclassify-note")).toBeHidden();
  for (const field of locked) await expect(field).toBeEnabled();
});

test.describe("the focus in Tilikartta", () => {
  test.use({ backend });
  const button = (page, code) => page.locator(`.account-row[data-code="${code}"]`).getByRole("button");

  test("stays on the account when the ledger is read again", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F4");
    await button(page, "1910").focus();
    await page.evaluate(() => refreshSnapshotIfChanged({ force: true }));
    await expect(button(page, "1910")).toBeFocused();
  });

  test("returns to the account when its entries are closed", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F4");
    for (const close of [
      () => page.locator("#btn-ad-close").press("Enter"),
      () => page.locator("#ad-entry-filter").press("Escape"),
    ]) {
      await button(page, "1910").press("Enter");
      await close();
      await expect(page.locator("#account-detail-panel")).toBeHidden();
      await expect(button(page, "1910")).toBeFocused();
    }
  });

  test("in a narrow window the entries come into view, and closing them returns to the row", async ({ app }) => {
    const { page } = app;
    await page.setViewportSize({ width: 960, height: 640 });
    await page.keyboard.press("F4");
    await button(page, "1910").click();
    await expect(page.locator("#ad-name")).toBeInViewport();
    await expect(page.locator("#ad-name")).toBeFocused();
    await expect(button(page, "1910")).not.toBeInViewport();
    await page.keyboard.press("Escape");
    await expect(button(page, "1910")).toBeInViewport();
    await expect(button(page, "1910")).toBeFocused();
  });
});

test("in a narrow window the focused heading names the right account, also before its entries are read", async ({ app }) => {
  const { page } = app;
  await page.setViewportSize({ width: 960, height: 640 });
  await page.keyboard.press("F4");
  const rows = page.locator(".account-row");
  await page.evaluate(() => {
    const core = window.__TAURI__.core;
    const real = core.invoke;
    window.focused = [];
    core.invoke = (name, args) => {
      if (name === "get_account_ledger") window.focused.push(document.activeElement.textContent);
      return real(name, args);
    };
  });
  const names = [];
  for (const n of [0, 1]) {
    names.push(await rows.nth(n).locator("td").nth(1).textContent());
    await rows.nth(n).getByRole("button").click();
  }
  expect(await page.evaluate(() => window.focused)).toEqual(names);
  // Opening the same account again shows its heading, though the entries had been scrolled.
  await page.locator("#account-detail-panel").evaluate((e) => { e.style.maxHeight = "120px"; e.scrollTop = 80; });
  await rows.nth(1).getByRole("button").click();
  await expect(page.locator("#ad-name")).toBeInViewport({ ratio: 1 });
});

test.describe("changing the view", () => {
  test.use({ backend });
  const current = (page) => page.locator(".nav-item[aria-current]");

  test("marks it in the menu and moves the focus to its heading", async ({ app }) => {
    const { page } = app;
    await fillLedger(app);
    await expect(current(page)).toHaveAttribute("data-view", "entry");
    for (const [key, view] of [["F3", "journal"], ["F4", "accounts"], ["F5", "reports"], ["F6", "import"], ["F7", "audit"], ["F8", "drafts"], ["F9", "invoices"], ["F10", "settings"]]) {
      await page.keyboard.press(key);
      await expect(current(page)).toHaveCount(1);
      await expect(current(page)).toHaveAttribute("data-view", view);
      await expect(current(page)).toHaveAttribute("aria-current", "page");
      // Also after the ledger has been read again.
      await page.evaluate(() => refreshSnapshotIfChanged({ force: true }));
      await expect(page.locator(`#view-${view} h1`)).toBeFocused();
    }
    await page.keyboard.press("F2");
    await expect(page.locator("#v-desc")).toBeFocused();
    await page.locator('.nav-item[data-view="journal"]').click();
    await expect(page.locator("#view-journal h1")).toBeFocused();
  });

  test("to the one that is open leaves the focus in its field, but F2 starts from Selite", async ({ app }) => {
    const { page } = app;
    await fillLedger(app);
    await page.keyboard.press("F3");
    await page.locator("#journal-filter").fill("Toimisto");
    await page.keyboard.press("F3");
    await expect(page.locator("#journal-filter")).toBeFocused();
    await page.keyboard.press("F2");
    await page.locator("#v-ref").focus();
    await page.keyboard.press("F2");
    await expect(page.locator("#v-desc")).toBeFocused();
  });

  test("from other places moves the focus as well", async ({ app }) => {
    const { page } = app;
    await fillLedger(app);
    await page.keyboard.press("F4");
    await page.locator('.account-row[data-code="1910"]').click();
    await page.locator("#btn-ad-open-paakirja").click();
    await expect(page.locator("#view-reports h1")).toBeFocused();
    expect(await app.calls("preview_report")).toHaveLength(1);
    await page.keyboard.press("F4");
    await page.locator("#btn-ad-new-entry").click();
    await expect(page.locator("#v-desc")).toBeFocused();
    await page.keyboard.press("F8");
    await page.locator(".btn-edit-draft").first().click();
    await expect(page.locator("#v-desc")).toBeFocused();
    await page.locator("#btn-opening-show").click();
    await expect(page.locator("#view-audit h1")).toBeFocused();
    await expect(page.locator("#opening-differences")).toBeInViewport();
  });

  test("after a travel claim leaves the focus in Luonnokset", async ({ app }) => {
    const { page } = app;
    await fillLedger(app);
    await dialogs.find(([name]) => name === "travel claim")[1](page);
    await page.locator("#tr-submit").click();
    await expect(page.locator("#travel-dialog")).toBeHidden();
    await expect(page.locator("#view-drafts h1")).toBeFocused();
  });
});
