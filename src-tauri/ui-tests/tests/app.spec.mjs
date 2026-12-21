import { test, expect } from "./harness.mjs";

test.describe("opening a ledger", () => {
  test("shows the organization and the journal from the backend snapshot", async ({ app }) => {
    const { page, snapshot } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F3");
    await expect(page.locator("#view-journal")).toHaveClass(/active/);
    await expect(page.locator("#journal-list")).toContainText("Toimistotarvikkeet");
    await expect(page.locator("#journal-list")).toContainText("Pilvipalvelu");
  });

  test.describe("without a ledger", () => {
    test.use({ backend: { openLedger: false } });
    test("prompts to open or create one", async ({ app }) => {
      await expect(app.page.locator("#org-subtitle")).not.toHaveText(app.snapshot.organization.name);
      expect(await app.calls("open_ledger")).toHaveLength(0);
    });
  });
});

test.describe("keyboard navigation", () => {
  const views = [
    ["F2", "entry"],
    ["F3", "journal"],
    ["F4", "accounts"],
    ["F5", "reports"],
    ["F6", "import"],
    ["F7", "audit"],
    ["F8", "drafts"],
    ["F9", "invoices"],
  ];
  for (const [key, view] of views) {
    test(`${key} opens the ${view} view`, async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.keyboard.press(key);
      await expect(page.locator(`#view-${view}`)).toHaveClass(/active/);
      await expect(page.locator(".view.active")).toHaveCount(1);
    });
  }

  test("F8 lists the MCP draft waiting for review", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F8");
    await expect(page.locator("#drafts-list")).toContainText("puhelinlasku");
    await expect(page.locator("#drafts-badge")).toHaveText("1");
  });
});

test.describe("ledger text is shown as text, never as markup", () => {
  test("voucher and draft descriptions with HTML are escaped", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F3");
    await expect(page.locator("#journal-list")).toContainText('<img src=x onerror="window.__xss=1">');
    await page.keyboard.press("F8");
    await expect(page.locator("#drafts-list")).toContainText("<script>window.__xss=2</script>");
    // Give any injected handler a chance to run, then check nothing executed.
    await page.waitForTimeout(200);
    expect(await page.evaluate(() => window.__xss)).toBeUndefined();
    expect(await page.locator("#journal-list img, #drafts-list script, #drafts-list b").count()).toBe(0);
  });
});

test.describe("voucher entry", () => {
  test("a voucher typed with the keyboard is sent as exact decimal strings", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F2");

    await page.locator("#v-date").fill("12.03.2026");
    await page.locator("#v-desc").fill("Kahvi ja pulla");
    const rows = page.locator("#v-lines-body tr");
    await rows.nth(0).locator(".line-account").fill("4000");
    await rows.nth(0).locator(".line-debit").fill("1 234,56");
    await rows.nth(1).locator(".line-account").fill("1910");
    await rows.nth(1).locator(".line-account").focus();
    // Alt+B fills the remaining amount on the open line.
    await page.keyboard.press("Alt+b");
    await expect(rows.nth(1).locator(".line-credit")).not.toHaveValue("");
    await page.keyboard.press("ControlOrMeta+Enter");

    await expect.poll(async () => (await app.calls("commit_voucher")).length).toBe(1);
    const [{ args }] = await app.calls("commit_voucher");
    expect(args.draft.entry_date).toBe("2026-03-12");
    expect(args.draft.description).toBe("Kahvi ja pulla");
    expect(args.draft.lines).toHaveLength(2);
    for (const line of args.draft.lines) {
      expect(typeof line.amount, "amounts must be strings, never JS numbers").toBe("string");
      expect(line.amount).toBe("1234.56");
    }
    expect(args.draft.lines.map((l) => [l.account_code, l.side])).toEqual([
      ["4000", "debit"],
      ["1910", "credit"],
    ]);
  });

  test("a voucher the backend rejects shows the error and keeps the form", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F2");
    await page.locator("#v-date").fill("12.03.2026");
    await page.locator("#v-desc").fill("Ei täsmää");
    const rows = page.locator("#v-lines-body tr");
    await rows.nth(0).locator(".line-account").fill("4000");
    await rows.nth(0).locator(".line-debit").fill("10,00");
    await rows.nth(1).locator(".line-account").fill("1910");
    await rows.nth(1).locator(".line-credit").fill("9,99");
    await page.keyboard.press("ControlOrMeta+Enter");

    await expect(page.locator("#toast")).toContainText("ei täsmää");
    await expect(page.locator("#v-desc")).toHaveValue("Ei täsmää");
    await expect(rows.nth(1).locator(".line-credit")).toHaveValue("9,99");
    expect(await page.evaluate(() => window.__kirjaTest.snapshot.vouchers.length)).toBe(
      app.snapshot.vouchers.length,
    );
  });
});
