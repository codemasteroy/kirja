import { test, expect } from "./harness.mjs";
import { backend as statesBackend } from "./states.mjs";

// The imports of the shared states, with an account that only the Tappio file has.
const reviewBackend = {
  ...statesBackend,
  tlkPlan: {
    ...statesBackend.tlkPlan,
    accounts: [{ code: "7999", name: "Mökkikulut", is_heading: false, is_active: true }],
  },
};

// Sends a key as another keyboard or system would, which `keyboard.press` can't do. Returns whether
// the app used it.
const pressKey = (page, init) =>
  page.evaluate(
    (i) => !document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...i })),
    init
  );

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
    ["F10", "settings"],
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

  test("a view opens at its top after scrolling in another one", async ({ app }) => {
    const { page } = app;
    await page.setViewportSize({ width: 1000, height: 420 });
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    const content = page.locator(".content");
    const scrollDown = () => content.evaluate((el) => (el.scrollTop = el.scrollHeight) && el.scrollTop);
    const position = () => content.evaluate((el) => el.scrollTop);
    await page.keyboard.press("F4");
    expect(await scrollDown()).toBeGreaterThan(0);
    await page.keyboard.press("F10");
    await expect(page.locator("#view-settings h1")).toBeInViewport();
    expect(await position()).toBe(0);
    // The shortcut of the open view doesn't move it.
    const bottom = await scrollDown();
    expect(bottom).toBeGreaterThan(0);
    await page.keyboard.press("F10");
    expect(await position()).toBe(bottom);
    await page.locator('.nav-item[data-view="journal"]').click();
    await expect(page.locator("#view-journal h1")).toBeInViewport();
    expect(await position()).toBe(0);
  });

  test("F8 lists the MCP draft waiting for review", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F8");
    await expect(page.locator("#drafts-list")).toContainText("puhelinlasku");
    await expect(page.locator("#drafts-badge")).toHaveText("1");
  });
});

test.describe("suggested first fiscal year", () => {
  // The last minute of 2026 and the first of 2027 in Finland. In UTC both are still in 2026.
  const turnOfYear = [
    ["2026-12-31T21:59:00Z", 2026],
    ["2026-12-31T22:00:00Z", 2027],
  ];
  const expectYear = async (page, prefix, year) => {
    await expect(page.locator(`#${prefix}-name`)).toHaveValue(`Tilikausi ${year}`);
    await expect(page.locator(`#${prefix}-start`)).toHaveValue(`01.01.${year}`);
    await expect(page.locator(`#${prefix}-end`)).toHaveValue(`31.12.${year}`);
  };
  const openNewLedger = async (page) => {
    await page.locator("#btn-ledger-menu").click();
    await page.locator("#btn-new-ledger").click();
    await expect(page.locator("#new-ledger-dialog")).toBeVisible();
  };
  test.use({ timezoneId: "Europe/Helsinki" });

  test("follows the local date each time the new ledger window opens", async ({ app }) => {
    const { page } = app;
    for (const [now, year] of turnOfYear) {
      await page.clock.setFixedTime(new Date(now));
      await openNewLedger(page);
      await expectYear(page, "nl-fy", year);
      await page.locator("#nl-cancel").click();
    }
  });

  test("keeps dates the user has typed", async ({ app }) => {
    const { page } = app;
    await page.clock.setFixedTime(new Date(turnOfYear[1][0]));
    await openNewLedger(page);
    await page.locator("#nl-fy-end").fill("30.06.2028");
    await page.locator("#nl-cancel").click();
    await openNewLedger(page);
    await expect(page.locator("#nl-fy-start")).toHaveValue("01.01.2027");
    await expect(page.locator("#nl-fy-end")).toHaveValue("30.06.2028");
  });

  test.describe("in a ledger without fiscal years", () => {
    test.use({ backend: { snapshot: { fiscal_years: [] } } });
    test("follows the local date in the new fiscal year window", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.keyboard.press("F7");
      for (const [now, year] of turnOfYear) {
        await page.clock.setFixedTime(new Date(now));
        await page.locator("#btn-audit-new-fy").click();
        await expectYear(page, "nfy", year);
        await page.locator("#nfy-cancel").click();
      }
    });
  });
});

test.describe("new fiscal year", () => {
  const openDialog = async ({ page, snapshot }) => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F7");
    await page.locator("#btn-audit-new-fy").click();
    await expect(page.locator("#new-fy-dialog")).toBeVisible();
  };

  test("preselects the known account and names it in the result", async ({ app }) => {
    const { page } = app;
    await openDialog(app);
    await expect(page.locator("#nfy-re-account")).toHaveValue("2280");
    await page.locator("#new-fy-form button[type=submit]").click();
    await expect(page.locator("#toast")).toContainText("tilille 2280 Edellisten tilikausien voitto");
  });

  test("carries balances only from the year that ends the day before", async ({ app }) => {
    const { page, snapshot } = app;
    const previous = snapshot.fiscal_years[0];
    await openDialog(app);
    const carry = page.locator("#nfy-carry");
    await expect(carry).toBeChecked();
    await expect(page.locator("#nfy-source-fy")).toHaveValue(previous.id);
    // A year before the existing one gets no balances.
    await page.locator("#nfy-start").fill("01.01.2025");
    await page.locator("#nfy-end").fill("31.12.2025");
    await expect(carry).not.toBeChecked();
    await expect(carry).toBeDisabled();
    await expect(page.locator("#nfy-carry-options")).toBeHidden();
    await page.locator("#nfy-start").fill("01.01.2027");
    await expect(carry).toBeChecked();
    await expect(page.locator("#nfy-source-fy")).toHaveValue(previous.id);
    // The user's own choice stays while the date is typed.
    await carry.uncheck();
    await page.locator("#nfy-start").fill("01.01.2025");
    await page.locator("#nfy-start").fill("01.01.2027");
    await expect(carry).toBeEnabled();
    await expect(carry).not.toBeChecked();
    await page.locator("#nfy-start").fill("01.01.2025");
    await page.locator("#new-fy-form button[type=submit]").click();
    await expect.poll(async () => (await app.calls("start_new_fiscal_year")).length).toBe(1);
    const [{ args }] = await app.calls("start_new_fiscal_year");
    expect(args.req.start_date).toBe("2025-01-01");
    expect(args.req.carry_forward_from_fy_id).toBeNull();
  });

  for (const [series, single_series_code] of [["MU", "MU"], ["TP", null]]) {
    test.describe(`when the opening voucher goes to ${series}`, () => {
      test.use({ backend: { snapshot: { organization: { name: "Demo Oy", single_series_code } } } });
      test("names the voucher only once it is booked", async ({ app }) => {
        const { page } = app;
        await expect(page.locator("#org-subtitle")).toHaveText("Demo Oy");
        await page.keyboard.press("F7");
        await page.locator("#btn-audit-new-fy").click();
        await expect(page.locator("#new-fy-dialog")).toContainText("tilinavaustositteeksi");
        await expect(page.locator("#new-fy-dialog")).not.toContainText(/\b[A-Z]{2}-\d+/);
        await page.locator("#new-fy-form button[type=submit]").click();
        await expect(page.locator("#toast")).toContainText(`tilinavaustosite ${series}-0001`);
      });
    });
  }

  test.describe("when the suggested account is not in the list", () => {
    test.use({ backend: { snapshot: { default_retained_earnings_account: "9999" } } });
    test("selects nothing instead of the first account", async ({ app }) => {
      await openDialog(app);
      await expect(app.page.locator("#nfy-re-account")).toHaveValue("");
    });
  });

  test.describe("without a known retained earnings account", () => {
    const snapshot = { default_retained_earnings_account: null };

    test.describe("when there is no result to carry", () => {
      test.use({ backend: { snapshot } });
      test("needs no account", async ({ app }) => {
        const { page } = app;
        await openDialog(app);
        await page.locator("#new-fy-form button[type=submit]").click();
        await expect(page.locator("#new-fy-dialog")).toBeHidden();
        const [{ args }] = await app.calls("start_new_fiscal_year");
        expect(args.req.carry_forward_from_fy_id).not.toBeNull();
        expect(args.req.retained_earnings_account).toBeNull();
      });
    });

    test.use({ backend: { snapshot, previousResult: true } });
    test("asks for one and keeps the dialog open", async ({ app }) => {
      const { page } = app;
      await openDialog(app);
      await expect(page.locator("#nfy-re-account")).toHaveValue("");
      await page.locator("#new-fy-form button[type=submit]").click();
      await expect(page.locator("#toast")).toContainText("Valitse Voitto/tappio -tili");
      await expect(page.locator("#new-fy-dialog")).toBeVisible();

      await page.locator("#nfy-re-account").selectOption("2001");
      await page.locator("#new-fy-form button[type=submit]").click();
      await expect(page.locator("#new-fy-dialog")).toBeHidden();
      const calls = await app.calls("start_new_fiscal_year");
      expect(calls.map((c) => c.args.req.retained_earnings_account)).toEqual([null, "2001"]);
      const { name } = app.snapshot.accounts.find((a) => a.code === "2001");
      expect(calls.map((c) => c.args.req.retained_earnings_account_name)).toEqual([null, name]);
    });

    test("needs no account when balances are not carried forward", async ({ app }) => {
      const { page } = app;
      await openDialog(app);
      await page.locator("#nfy-carry").uncheck();
      await page.locator("#new-fy-form button[type=submit]").click();
      await expect(page.locator("#new-fy-dialog")).toBeHidden();
      const [{ args }] = await app.calls("start_new_fiscal_year");
      expect(args.req.retained_earnings_account).toBeNull();
    });
  });
});

const tlkPlan = {
  title: "Demo",
  start_date: "2026-01-01",
  end_date: "2026-12-31",
  sort_order: "chronological",
  separate_opening_series: false,
  accounts_count: 2,
  accounts: [],
  warnings: [],
  ready_count: 1,
  needs_attention_count: 0,
  items: [
    {
      row_id: 1,
      original_number: 1,
      reference: "TLK-1",
      series_code: "MU",
      entry_date: "2026-03-03",
      description: "Osto",
      action: "commit",
      status: "ready",
      issue: null,
      lines: [
        { account_code: "4000", side: "debit", amount: "10.00", description: null },
        { account_code: "1910", side: "credit", amount: "10.00", description: null },
      ],
    },
  ],
};

test.describe("repeated Tappio import", () => {
  const importOnce = async ({ page, snapshot }) => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F6");
    await page.locator('[data-import-tab="tlk"]').click();
    await page.evaluate(() => (document.getElementById("imp-tlk-path").value = "/demo/a.tlk"));
    await page.locator("#btn-preview-tlk").click();
    await page.locator("#btn-tlk-review-commit").click();
  };

  test.describe("line editor", () => {
    test.use({ backend: { tlkPlan, confirm: true } });
    test("has the layout and shortcuts of F2 and keeps the focus", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.keyboard.press("F6");
      await page.locator('[data-import-tab="tlk"]').click();
      await page.evaluate(() => (document.getElementById("imp-tlk-path").value = "/demo/a.tlk"));
      await page.locator("#btn-preview-tlk").click();
      const row = page.locator("#tlk-review-tbody > .tlk-review-row");
      const editor = page.locator("#tlk-review-tbody > .line-editor-row");
      const line = (n) => editor.locator("tr[data-lidx]").nth(n);
      await row.locator(".tlk-toggle-lines").click();
      await expect(editor.locator(".balance-pill")).toHaveText("Debet ja kredit täsmäävät");
      await expect(editor.locator(".led-vat")).toHaveCount(0);

      await line(0).locator(".led-debit").fill("8,00");
      await expect(editor.locator(".balance-pill")).toHaveText("Erotus -2,00 €");
      await line(0).locator(".led-desc").focus();
      // Leaving the field updates the row, but the focus stays
      await expect(row.locator(".tlk-status-cell")).toContainText("Epätasapainossa");
      await expect(row.locator(".tlk-item-action")).toHaveValue("stage_draft");
      await expect(line(0).locator(".led-desc")).toBeFocused();

      await page.keyboard.press("Alt+b");
      await expect(line(2).locator(".led-debit")).toHaveValue("2,00");
      await line(2).locator(".led-acc").fill("4000");
      await page.keyboard.press("Alt+n");
      await expect(line(3).locator(".led-acc")).toBeFocused();
      await expect(row.locator(".tlk-status-cell")).toHaveText("Valmis");
      await expect(row.locator(".tlk-item-action")).toHaveValue("commit");
      await expect(page.locator("#btn-tlk-review-commit")).toContainText("1 kirjausta");

      await page.locator("#btn-tlk-review-commit").click();
      await expect.poll(() => app.calls("commit_tlk_review")).toHaveLength(2);
      const [{ args }] = await app.calls("commit_tlk_review");
      expect(args.req.items[0].lines.map((l) => [l.account_code, l.side, l.amount])).toEqual([
        ["4000", "debit", "8,00"],
        ["1910", "credit", "10.00"],
        ["4000", "debit", "2,00"],
      ]);
    });
  });

  test.describe("when cancelled", () => {
    test.use({ backend: { tlkPlan, confirm: false } });
    test("imports nothing and keeps the review", async ({ app }) => {
      await importOnce(app);
      await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
      await expect(app.page.locator("#tlk-review-section")).toBeVisible();
      await expect(app.page.locator("#btn-tlk-review-commit")).toBeEnabled();
      const commits = await app.calls("commit_tlk_review");
      expect(commits).toHaveLength(1);
      expect(commits[0].args.req.repeat_approval).toBeUndefined();
    });
  });

  test.describe("while the question is open", () => {
    test.use({ backend: { tlkPlan, confirm: "pending" } });
    test("does not open another review", async ({ app }) => {
      const { page } = app;
      await importOnce(app);
      await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
      await expect(page.locator("#btn-tlk-review-commit")).toBeDisabled();
      await page.locator("#btn-preview-tlk").click();
      await expect(page.locator("#toast")).toContainText("Odota");
      expect(await app.calls("preview_tlk_file")).toHaveLength(1);
    });
  });

  test.describe("when confirmed", () => {
    test.use({ backend: { tlkPlan, confirm: true } });
    test("imports after the warning", async ({ app }) => {
      await importOnce(app);
      await expect(app.page.locator("#toast")).toContainText("Tappio-tuonti valmis: 1 kirjattu");
      const [{ args }] = await app.calls("ask_confirm");
      expect(args.message).toContain("3 kpl");
      const commits = await app.calls("commit_tlk_review");
      expect(commits[0].args.req.repeat_approval).toBeUndefined();
      expect(commits[1].args.req.repeat_approval).toEqual({
        target_path: app.snapshot.file_path,
        tlk_sha256: "ab12",
        ledger_state: "cd34",
        earlier_imports: 3,
      });
    });
  });
});

test.describe("receipt packages", () => {
  test.describe("when some fail", () => {
    test.use({
      backend: {
        pickedFiles: ["/demo/a.kuitti", "/demo/b.kuitti"],
        captureImport: {
          imported: 1,
          already_imported: 0,
          other_fiscal_years: ["Tilikausi 2027"],
          failures: [{ path: "/demo/b.kuitti", filename: "b.kuitti", error: "<b>rikki</b>" }],
        },
      },
    });
    test("reports what was imported and what failed", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.keyboard.press("F8");
      await page.locator("#btn-import-captures").click();
      const toast = page.locator("#toast");
      await expect(toast).toContainText("Tuotiin 1 kuittipakettia");
      await expect(toast).toContainText("Tilikausi 2027");
      await expect(toast).toContainText("b.kuitti: <b>rikki</b>");
      const [{ args }] = await app.calls("import_captures");
      expect(args.paths).toEqual(["/demo/a.kuitti", "/demo/b.kuitti"]);
      expect(args.ledgerPath).toBe(app.snapshot.file_path);
    });

    test("still reports the import when the refresh fails", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.keyboard.press("F8");
      await page.evaluate(() => (window.__kirjaTest.failRefresh = "levyvirhe"));
      await page.locator("#btn-import-captures").click();
      const toast = page.locator("#toast");
      await expect(toast).toContainText("Tuotiin 1 kuittipakettia");
      await expect(toast).toContainText("levyvirhe");
    });
  });

  test("a receipt without lines is edited starting from its total", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.evaluate(() => {
      const [item] = window.__kirjaTest.snapshot.staged_vouchers;
      item.draft.lines = [];
      item.draft.notes = "Kuitin summa: 1 232,60 €\n<b>Projekti</b>";
      const line = { account_code: "", vat_code: null };
      item.suggested_lines = [
        { ...line, side: "debit", amount: null },
        { ...line, side: "credit", amount: "1232.60" },
      ];
    });
    await page.keyboard.press("F8");
    await page.locator(".btn-edit-draft").click();
    await expect(page.locator("#editing-draft-notes")).toHaveText(/1 232,60 €\s*<b>Projekti<\/b>/);
    const rows = page.locator("#v-lines-body tr");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(1).locator(".line-credit")).toHaveValue("1232,60");
    await expect(page.locator("#balance-pill")).toHaveClass(/unbalanced/);
    await expect(rows.nth(0).locator(".line-account")).toBeFocused();
    await page.keyboard.type("4000");
    await page.keyboard.press("Alt+b");
    await expect(rows.nth(0).locator(".line-debit")).toHaveValue("1232,60");
    await expect(page.locator("#balance-pill")).toHaveClass(/ balanced/);
  });

  test("an untouched suggestion is not saved with the draft", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.evaluate(() => {
      const [item] = window.__kirjaTest.snapshot.staged_vouchers;
      item.draft.lines = [];
      item.suggested_lines = [
        { account_code: "4000", vat_code: null, side: "debit", amount: null },
        { account_code: "1910", vat_code: null, side: "credit", amount: "12.50" },
      ];
    });
    const open = async () => {
      await page.keyboard.press("F8");
      await page.locator(".btn-edit-draft").click();
    };
    await open();
    await page.locator("#v-desc").fill("Uusi kuvaus");
    await page.locator("#btn-save-draft").click();
    await expect.poll(() => app.calls("save_staged_voucher")).toHaveLength(1);
    await expect(page.locator("#toast")).toContainText("päivitetty");
    let [{ args }] = await app.calls("save_staged_voucher");
    expect(args.input.description).toBe("Uusi kuvaus");
    expect(args.input.lines).toEqual([]);
    expect(args.draftVersion).toBe("2026-03-01T09:00:00Z");

    // It cannot be approved as such either, but once completed it is saved.
    await open();
    await page.locator("#voucher-form").evaluate((f) => f.requestSubmit());
    await expect(page.locator("#toast")).toContainText("Täydennä tiliöinnit");
    expect(await app.calls("save_staged_voucher")).toHaveLength(1);
    await page.locator("#v-lines-body .line-debit").first().fill("12,50");
    await page.locator("#voucher-form").evaluate((f) => f.requestSubmit());
    await expect(page.locator("#toast")).toContainText("approval refused");
    // The refused approval has already saved the draft, so its new version is used next.
    await page.locator("#btn-save-draft").click();
    await expect.poll(() => app.calls("save_staged_voucher")).toHaveLength(3);
    const saves = await app.calls("save_staged_voucher");
    expect(saves[1].args.input.lines).toHaveLength(2);
    expect(saves[2].args.draftVersion).toBe("2026-03-02T09:00:00Z");
  });

  test("receipts saved by a refused approval are not attached again", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F8");
    await page.locator(".btn-edit-draft").click();
    await page.evaluate(() => {
      pendingReceiptPaths = ["/demo/kuitti.pdf"];
      renderPendingReceipts();
    });
    await page.locator("#voucher-form").evaluate((f) => {
      f.requestSubmit();
      // Picked while the first one is being saved
      pendingReceiptPaths.push("/demo/toinen.pdf");
    });
    await expect(page.locator("#toast")).toContainText("approval refused");
    await page.locator("#btn-save-draft").click();
    await expect.poll(() => app.calls("save_staged_voucher")).toHaveLength(2);
    const paths = (await app.calls("save_staged_voucher")).map((c) => c.args.receiptPaths);
    expect(paths).toEqual([["/demo/kuitti.pdf"], ["/demo/toinen.pdf"]]);
  });

  for (const [who, before, expected] of [
    ["the user", "2026-03-01T09:00:00Z", "2026-03-05T09:00:00Z"],
    ["someone else first", "2026-03-04T09:00:00Z", "2026-03-01T09:00:00Z"],
  ]) {
    test.describe(`receipts changed in F8 by ${who} while the draft is open in F2`, () => {
      const draftVersion = { before, after: "2026-03-05T09:00:00Z" };
      test.use({ backend: { pickedFile: "/demo/kuitti.pdf", draftVersion } });
      test("decide which version the form saves over", async ({ app }) => {
        const { page } = app;
        await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
        await page.keyboard.press("F8");
        await page.locator(".btn-edit-draft").click();
        await page.keyboard.press("F8");
        await page.locator(".btn-attach-staged-receipt").click();
        await expect(page.locator("#toast")).toContainText("liitetty luonnokseen");
        await page.keyboard.press("F2");
        await page.locator("#btn-save-draft").click();
        await expect.poll(() => app.calls("save_staged_voucher")).toHaveLength(1);
        const [{ args }] = await app.calls("save_staged_voucher");
        expect(args.draftVersion).toBe(expected);
      });
    });
  }

  test("cancelling the file dialog imports nothing", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F8");
    await page.locator("#btn-import-captures").click();
    await expect.poll(async () => (await app.calls("pick_open_files")).length).toBe(1);
    expect(await app.calls("import_captures")).toHaveLength(0);
  });

  test.describe("when the ledger switches while the file picker is open", () => {
    test.use({
      backend: {
        pickedFiles: ["/demo/a.kuitti"],
        captureImport: { imported: 1, already_imported: 0, other_fiscal_years: [], failures: [] },
      },
    });
    test("sends the original ledger path so the backend rejects the import", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate(() => {
        const other = structuredClone(window.__kirjaTest.snapshot);
        other.file_path = "/demo/toinen.kirja";
        other.organization.name = "Toinen Oy";
        window.__kirjaTest.snapshotsByPath = { [other.file_path]: other };
        window.__kirjaTest.onPickOpenFiles = async () => {
          window.__kirjaTest.pendingRequests.push({ ledger: other.file_path, captures: [] });
          window.__kirjaTest.emit("kirja-open-requested");
          await new Promise((r) => setTimeout(r, 30));
        };
      });
      await page.keyboard.press("F8");
      await page.locator("#btn-import-captures").click();
      await expect(page.locator("#org-subtitle")).toHaveText("Toinen Oy");
      await expect(page.locator("#toast")).toContainText("Kirjanpito vaihtui kesken tuonnin");
      const [{ args }] = await app.calls("import_captures");
      expect(args.ledgerPath).toBe(app.snapshot.file_path);
    });
  });

  test.describe("opened from the file manager while a ledger is open", () => {
    test.use({
      backend: {
        captureImport: {
          imported: 2,
          already_imported: 0,
          other_fiscal_years: [],
          failures: [],
        },
      },
    });
    test("imports them and switches to Luonnokset (F8)", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate(() => {
        window.__kirjaTest.pendingRequests.push({
          ledger: null,
          captures: ["/demo/os-1.kuitti", "/demo/os-2.kuitti"],
        });
        window.__kirjaTest.emit("kirja-open-requested");
      });
      await expect(page.locator("#view-drafts")).toHaveClass(/active/);
      await expect(page.locator("#toast")).toContainText("Tuotiin 2 kuittipakettia luonnoksiksi.");
      const [{ args }] = await app.calls("import_captures");
      expect(args.paths).toEqual(["/demo/os-1.kuitti", "/demo/os-2.kuitti"]);
      expect(args.ledgerPath).toBe(app.snapshot.file_path);
      const [confirm] = await app.calls("ask_confirm");
      expect(confirm.args.message).toContain("2 kuittipakettia");
      expect(confirm.args.message).toContain(app.snapshot.file_path.split("/").pop());
    });

    test("imports files that arrive one by one together and keeps a failed one for retry", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate(async () => {
        const t = window.__kirjaTest;
        t.captureErrors = { "/demo/1.kuitti": "rikki" };
        for (const n of [1, 2, 3]) {
          t.pendingRequests.push({ ledger: null, captures: [`/demo/${n}.kuitti`] });
          t.emit("kirja-open-requested");
          await new Promise((r) => setTimeout(r, 30));
        }
      });
      const toast = page.locator("#toast");
      await expect(toast).toContainText("Tuotiin 2 kuittipakettia");
      await expect(toast).toContainText("1.kuitti: rikki");
      expect(await app.calls("import_captures")).toHaveLength(1);
      expect(await app.calls("ask_confirm")).toHaveLength(1);

      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toContainText("1.kuitti");
      await page.evaluate(() => (window.__kirjaTest.captureErrors = {}));
      await page.locator("#btn-pending-captures-open").click();
      await expect(banner).toBeHidden();
      await expect(toast).toContainText("Tuotiin 1 kuittipakettia");
      const imports = await app.calls("import_captures");
      expect(imports[1].args.paths).toEqual(["/demo/1.kuitti"]);
    });

    test("clears reconciled packages from the retry banner after a file-picker import", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate(() => {
        const t = window.__kirjaTest;
        t.captureErrors = { "/demo/1.kuitti": "rikki", "/demo/2.kuitti": "rikki" };
        t.pendingRequests.push({ ledger: null, captures: ["/demo/1.kuitti", "/demo/2.kuitti"] });
        t.emit("kirja-open-requested");
      });
      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toContainText("2 kuittipakettia on tuomatta");

      // Importing 1.kuitti through the file picker removes it while keeping 2.kuitti in the banner.
      await page.evaluate(() => {
        const t = window.__kirjaTest;
        t.captureErrors = {};
        t.onPickOpenFiles = () => {};
        const origInvoke = window.__TAURI__.core.invoke;
        window.__TAURI__.core.invoke = (cmd, args) =>
          cmd === "pick_open_files" ? Promise.resolve(["/demo/1.kuitti"]) : origInvoke(cmd, args);
      });
      await page.keyboard.press("F8");
      await page.locator("#btn-import-captures").click();
      await expect(banner).toContainText("2.kuitti");
      await expect(banner).not.toContainText("2 kuittipakettia");
    });

    test("shows a failure and a later success in the same toast", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate((ledger) => {
        const t = window.__kirjaTest;
        t.captureErrors = { "/demo/a.kuitti": "rikki" };
        t.pendingRequests.push(
          { ledger, captures: ["/demo/a.kuitti"] },
          { ledger, captures: ["/demo/b.kuitti"] },
        );
        t.emit("kirja-open-requested");
      }, app.snapshot.file_path);
      const toast = page.locator("#toast");
      await expect(toast).toContainText("a.kuitti: rikki");
      await expect(toast).toContainText("Tuotiin 1 kuittipakettia");
      await expect(toast).toHaveClass(/error/);
    });

    test("a separately opened package is not imported when the target is declined", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate(() => {
        const t = window.__kirjaTest;
        const other = structuredClone(t.snapshot);
        other.file_path = "/demo/toinen.kirja";
        other.organization.name = "Toinen Oy";
        t.snapshotsByPath = { [other.file_path]: other };
        t.confirm = false;
        t.pendingRequests.push({ ledger: null, captures: ["/demo/b.kuitti"] });
        t.emit("kirja-open-requested");
      });
      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toContainText("b.kuitti");
      expect(await app.calls("import_captures")).toHaveLength(0);

      // Another ledger does not get the package by itself, but the user can send it there.
      await page.evaluate(() => {
        window.__kirjaTest.pendingRequests.push({ ledger: "/demo/toinen.kirja", captures: [] });
        window.__kirjaTest.emit("kirja-open-requested");
      });
      await expect(page.locator("#org-subtitle")).toHaveText("Toinen Oy");
      expect(await app.calls("import_captures")).toHaveLength(0);
      const retry = page.locator("#btn-pending-captures-open");
      await expect(retry).toContainText("toinen.kirja");
      await retry.click();
      await expect.poll(() => app.calls("import_captures")).toHaveLength(1);
      const [{ args }] = await app.calls("import_captures");
      expect(args).toEqual({ ledgerPath: "/demo/toinen.kirja", paths: ["/demo/b.kuitti"] });
    });

    test("keeps paired ledger and package requests separate across overlapping opens", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate(() => {
        const snapA = structuredClone(window.__kirjaTest.snapshot);
        const snapB = structuredClone(window.__kirjaTest.snapshot);
        snapB.file_path = "/demo/toinen.kirja";
        snapB.organization.name = "Toinen Oy";
        window.__kirjaTest.snapshotsByPath = {
          [snapA.file_path]: snapA,
          [snapB.file_path]: snapB,
        };
        window.__kirjaTest.pendingRequests.push(
          { ledger: snapA.file_path, captures: ["/demo/a.kuitti"] },
          { ledger: snapB.file_path, captures: ["/demo/b.kuitti"] },
        );
        window.__kirjaTest.emit("kirja-open-requested");
      });
      await expect(page.locator("#org-subtitle")).toHaveText("Toinen Oy");
      await expect.poll(async () => (await app.calls("import_captures")).length).toBe(2);
      const imports = await app.calls("import_captures");
      expect(imports[0].args).toEqual({
        ledgerPath: app.snapshot.file_path,
        paths: ["/demo/a.kuitti"],
      });
      expect(imports[1].args).toEqual({
        ledgerPath: "/demo/toinen.kirja",
        paths: ["/demo/b.kuitti"],
      });
      // Combined toast names the earlier ledger because another ledger is now on screen.
      await expect(page.locator("#toast")).toContainText(
        `Kohdekirjanpito: ${app.snapshot.file_path.split("/").pop()}.`,
      );
    });

    test("does not open another ledger's draft list if the active ledger changes after import", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await page.evaluate(() => {
        const other = structuredClone(window.__kirjaTest.snapshot);
        other.file_path = "/demo/toinen.kirja";
        other.organization.name = "Toinen Oy";
        window.__kirjaTest.afterImportCaptures = () => {
          window.__kirjaTest.snapshot = other;
        };
        window.__kirjaTest.pendingRequests.push({
          ledger: null,
          captures: ["/demo/os-1.kuitti"],
        });
        window.__kirjaTest.emit("kirja-open-requested");
      });
      await expect(page.locator("#toast")).toContainText("Kohdekirjanpito:");
      await expect(page.locator("#view-drafts")).not.toHaveClass(/active/);
    });
  });

  test.describe("when a paired ledger switch is declined", () => {
    test.use({
      backend: {
        confirm: false,
        captureImport: { imported: 1, already_imported: 0, other_fiscal_years: [], failures: [] },
      },
    });
    test("does not import the paired receipt package into the previously open ledger", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      // Create unsaved input so switchLedger asks for confirmation and gets declined.
      await page.locator("#v-desc").fill("Keskeneräinen tosite");
      await page.evaluate(() => {
        window.__kirjaTest.pendingRequests.push({
          ledger: "/demo/toinen.kirja",
          captures: ["/demo/b.kuitti"],
        });
        window.__kirjaTest.emit("kirja-open-requested");
      });
      await expect(page.locator("#toast")).toContainText("ei tuotu");
      expect(await app.calls("import_captures")).toHaveLength(0);
    });
  });

  test.describe("opened from the file manager before any ledger is open", () => {
    test.use({
      backend: {
        openLedger: false,
        pendingCaptures: ["/demo/lounas.kuitti"],
        pickedFile: "/demo/testi.kirja",
        tlkPlan,
        tlkSkipped: 2,
        captureImport: {
          imported: 1,
          already_imported: 0,
          other_fiscal_years: [],
          failures: [],
        },
      },
    });
    test("queues the package until a ledger is opened", async ({ app }) => {
      const { page } = app;
      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toBeVisible();
      await expect(banner).toContainText("lounas.kuitti");
      expect(await app.calls("import_captures")).toHaveLength(0);

      await page.locator("#btn-pending-captures-open").click();
      await expect(banner).toBeHidden();
      await expect(page.locator("#view-drafts")).toHaveClass(/active/);
      await expect(page.locator("#toast")).toContainText("Tuotiin 1 kuittipakettia luonnoksiksi.");
      const [{ args }] = await app.calls("import_captures");
      expect(args.paths).toEqual(["/demo/lounas.kuitti"]);
      expect(args.ledgerPath).toBe(app.snapshot.file_path);
    });

    test("flushes queued packages after a Tappio import activates a ledger", async ({ app }) => {
      const { page } = app;
      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toBeVisible();
      await page.keyboard.press("F6");
      await page.locator('[data-import-tab="tlk"]').click();
      await page.evaluate(() => {
        document.getElementById("imp-tlk-path").value = "/demo/vanha.tlk";
        document.getElementById("imp-tlk-target").value = "/demo/tuotu.kirja";
      });
      await page.locator("#btn-preview-tlk").click();
      await page.locator("#btn-tlk-review-commit").click();
      await expect(banner).toBeHidden();
      const toast = page.locator("#toast");
      await expect(toast).toContainText("2 ohitettu");
      await expect(toast).toContainText("Tuotiin 1 kuittipakettia");
      // The import report stays on screen.
      await expect(page.locator("#view-drafts")).not.toHaveClass(/active/);
      const [{ args }] = await app.calls("import_captures");
      expect(args.paths).toEqual(["/demo/lounas.kuitti"]);
      expect(args.ledgerPath).toBe("/demo/tuotu.kirja");
    });

    test("keeps packages waiting when the ledger opened with them cannot be opened", async ({ app }) => {
      const { page } = app;
      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toBeVisible();
      await page.evaluate(() => {
        window.__kirjaTest.failOpen = "Tiedosto on vioittunut.";
        window.__kirjaTest.pendingRequests.push({
          ledger: "/demo/rikki.kirja",
          captures: ["/demo/b.kuitti"],
        });
        window.__kirjaTest.emit("kirja-open-requested");
      });
      await expect(page.locator("#toast")).toContainText("vioittunut");
      await expect(banner).toContainText("2 kuittipakettia");
      expect(await app.calls("import_captures")).toHaveLength(0);
    });

    test("can be dismissed without importing", async ({ app }) => {
      const { page } = app;
      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toBeVisible();
      await page.locator("#btn-pending-captures-dismiss").click();
      await expect(banner).toBeHidden();
      await page.locator("#btn-quick-open").click();
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      expect(await app.calls("import_captures")).toHaveLength(0);
    });
  });

  test.describe("when a paired ledger fails to open before any ledger is active", () => {
    test.use({
      backend: {
        openLedger: false,
        failOpenPaths: { "/demo/rikki.kirja": "Tiedosto on vioittunut" },
        pendingRequests: [
          { ledger: "/demo/rikki.kirja", captures: ["/demo/a.kuitti"] },
          { ledger: "/demo/toinen.kirja", captures: [] },
        ],
        captureImport: {
          imported: 1,
          already_imported: 0,
          other_fiscal_years: [],
          failures: [],
        },
      },
    });
    test("does not automatically import paired packages into the next opened ledger", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      expect(await app.calls("import_captures")).toHaveLength(0);
      const banner = page.locator("#pending-captures-banner");
      await expect(banner).toBeVisible();
      await expect(banner).toContainText("a.kuitti");

      // Explicit retarget imports it only when the user clicks the banner button.
      await page.locator("#btn-pending-captures-open").click();
      await expect(banner).toBeHidden();
      await expect.poll(async () => (await app.calls("import_captures")).length).toBe(1);
      const [{ args }] = await app.calls("import_captures");
      expect(args.paths).toEqual(["/demo/a.kuitti"]);
      expect(args.ledgerPath).toBe(app.snapshot.file_path);
    });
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

test.describe("approving all drafts", () => {
  const approve = async ({ page }, setUp) => {
    await page.evaluate(() => {
      const { staged_vouchers } = window.__kirjaTest.snapshot;
      staged_vouchers[0].validation_error = null;
      const second = structuredClone(staged_vouchers[0]);
      Object.assign(second.draft, { id: "draft-2", description: "Toinen <b>luonnos</b>" });
      staged_vouchers.push(second);
    });
    await page.keyboard.press("F8");
    await expect(page.locator("#view-drafts")).toContainText("Toinen <b>luonnos</b>");
    await page.evaluate(setUp);
    await page.locator("#btn-commit-all-drafts").click();
    return page.locator("#toast");
  };

  test("tells what was booked, what was refused and why", async ({ app }) => {
    const toast = await approve(app, () => {
      window.__kirjaTest.refuseDrafts = { "draft-2": "Tosite on jo peruttu." };
    });
    await expect(toast).toContainText("kirjattiin 1 luonnosta");
    await expect(toast).toContainText("Kirjaamatta jäi 1: 20.02.2026 Toinen <b>luonnos</b>: Tosite on jo peruttu.");
    // The booked draft is gone from the list, the refused one is not.
    const view = app.page.locator("#view-drafts");
    await expect(view).not.toContainText("puhelinlasku");
    await expect(view).toContainText("Toinen <b>luonnos</b>");
  });

  test("tells what was booked when the view can't be refreshed", async ({ app }) => {
    const toast = await approve(app, () => {
      window.__kirjaTest.failRefresh = "levyvirhe";
    });
    await expect(toast).toContainText(/kirjattiin 2 luonnosta.*ei voitu päivittää: levyvirhe/);
  });
});

test.describe("VAT warnings", () => {
  const warning = "Suoritettava ALV on <b>255,00</b> €.";
  const answer = (page, confirm) =>
    page.evaluate((c) => { window.__kirjaTest.confirm = c; }, confirm);

  test("a voucher is booked only after the warning is accepted", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F2");
    await page.locator("#v-date").fill("12.03.2026");
    await page.locator("#v-desc").fill("Myynti");
    const rows = page.locator("#v-lines-body tr");
    await rows.nth(0).locator(".line-account").fill("1910");
    await rows.nth(0).locator(".line-debit").fill("1000");
    await rows.nth(1).locator(".line-account").fill("3000");
    await rows.nth(1).locator(".line-credit").fill("1000");
    await rows.nth(1).locator(".line-vat").selectOption("ALV255");
    await page.evaluate((w) => { window.__kirjaTest.vatWarnings = [w]; }, warning);
    await answer(page, false);
    await page.keyboard.press("ControlOrMeta+Enter");
    await expect.poll(async () => (await app.calls("ask_confirm")).length).toBe(1);
    const [{ args }] = await app.calls("ask_confirm");
    expect(args.title).toBe("Tarkista ALV");
    expect(args.message).toContain(warning);
    expect(await app.calls("commit_voucher")).toHaveLength(0);
    await expect(page.locator("#v-desc")).toHaveValue("Myynti");

    await answer(page, true);
    await page.keyboard.press("ControlOrMeta+Enter");
    await expect.poll(async () => (await app.calls("commit_voucher")).length).toBe(1);
    const [checked] = (await app.calls("check_voucher_vat")).slice(-1);
    const [booked] = await app.calls("commit_voucher");
    expect(booked.args.draft).toEqual(checked.args.draft);
  });

  test("a voucher is not booked twice while the question is open", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F2");
    await page.locator("#v-desc").fill("Myynti");
    const rows = page.locator("#v-lines-body tr");
    await rows.nth(0).locator(".line-account").fill("1910");
    await rows.nth(0).locator(".line-debit").fill("10");
    await rows.nth(1).locator(".line-account").fill("3000");
    await rows.nth(1).locator(".line-credit").fill("10");
    await page.evaluate((w) => { window.__kirjaTest.vatWarnings = [w]; }, warning);
    await answer(page, "pending");
    await page.keyboard.press("ControlOrMeta+Enter");
    await expect.poll(async () => (await app.calls("ask_confirm")).length).toBe(1);
    await page.keyboard.press("ControlOrMeta+Enter");
    await page.waitForTimeout(100);
    expect(await app.calls("ask_confirm")).toHaveLength(1);
    expect(await app.calls("commit_voucher")).toHaveLength(0);
  });

  test("a draft shows its warnings and asks before approval", async ({ app }) => {
    const { page } = app;
    await page.evaluate((w) => {
      const [item] = window.__kirjaTest.snapshot.staged_vouchers;
      item.validation_error = null;
      item.vat_warnings = [w];
    }, warning);
    await page.keyboard.press("F8");
    await expect(page.locator(".draft-vat-warnings")).toContainText(warning);
    await answer(page, false);
    await page.locator(".btn-commit-draft").click();
    await expect.poll(async () => (await app.calls("ask_confirm")).length).toBe(1);
    await page.locator("#btn-commit-all-drafts").click();
    await expect.poll(async () => (await app.calls("ask_confirm")).length).toBe(2);
    const [, { args }] = await app.calls("ask_confirm");
    expect(args.message).toContain("puhelinlasku");
    expect(args.message).toContain(warning);
    expect(await app.calls("commit_staged_voucher")).toHaveLength(0);
    expect(await app.calls("commit_all_staged_vouchers")).toHaveLength(0);
    await answer(page, true);
    await page.locator("#btn-commit-all-drafts").click();
    await expect.poll(async () => (await app.calls("commit_all_staged_vouchers")).length).toBe(1);
  });

  test("finalizing an invoice shows its warnings", async ({ app }) => {
    const { page, snapshot } = app;
    await page.evaluate(async ({ fyId, warning: w }) => {
      const base = {
        buyer_name: "Asiakas Oy", fiscal_year_id: fyId, issue_date: "2026-02-01", due_date: "2026-02-15",
        kind: "invoice", payment_terms_days: 14, reference_number: "10016", total_gross: "11.40", status: "draft", lines: [],
      };
      const s = window.__kirjaTest.snapshot;
      s.invoices = [
        { ...base, id: "inv-2", invoice_number: 1002 },
        { ...base, id: "inv-1", invoice_number: 1001 },
      ];
      s.invoice_vat_warnings = { "inv-2": [w] };
      await refreshSnapshotIfChanged({ force: true });
    }, { fyId: snapshot.active_fiscal_year_id, warning });
    await page.keyboard.press("F9");
    const note = page.locator("#fin-inv-rate-note");
    const finalize = page.locator(".inv-act-finalize");
    await finalize.nth(0).click();
    await expect(note).toHaveText(warning);
    await page.locator("#fin-inv-cancel").click();
    await finalize.nth(1).click();
    await expect(page.locator("#fin-inv-title")).toHaveText("Viimeistele Lasku #1001");
    await expect(note).toBeHidden();
  });

  test("the check in F7 lists the warnings of an intact ledger", async ({ app }) => {
    const { page } = app;
    await page.evaluate((message) => {
      window.__kirjaTest.integrityWarnings = [{ check: "vat_report", message }];
    }, warning);
    await page.keyboard.press("F7");
    await page.locator("#btn-run-check").click();
    await expect(page.locator("#audit-result")).toContainText("Eheystarkistus OK");
    await expect(page.locator("#audit-result li")).toHaveText(warning);
  });

  test("the check in F7 lists the problems of a damaged ledger as text", async ({ app }) => {
    const { page } = app;
    const issues = [
      "Tosite MU-0001 ei täsmää: debet on 10,00 € ja kredit 9,99 €.",
      "Kuitti '<img src=x>.pdf' (r-1) on muuttunut tallentamisen jälkeen.",
    ];
    await page.evaluate(([issues, warning]) => {
      window.__kirjaTest.integrityIssues = issues.map((message) => ({
        check: "double_entry_zero_sum", message,
      }));
      window.__kirjaTest.integrityWarnings = [{ check: "vat_report", message: warning }];
    }, [issues, warning]);
    await page.keyboard.press("F7");
    await page.locator("#btn-run-check").click();
    const result = page.locator("#audit-result");
    await expect(result).toContainText("Virheitä havaittu (2)");
    await expect(result).toContainText("Palauta se varmuuskopiosta.");
    await expect(result.locator("li")).toHaveText([...issues, warning]);
    await expect(result).not.toContainText("double_entry_zero_sum");
    await expect(result.locator("img, pre")).toHaveCount(0);
  });
});

test.describe("correcting voucher", () => {
  const open = async ({ page, snapshot }) => {
    const v = snapshot.vouchers[0];
    const num = `${v.series_code}-${String(v.voucher_number).padStart(4, "0")}`;
    await page.keyboard.press("F3");
    const button = page
      .locator("tbody", { has: page.locator(".voucher-num", { hasText: num }) })
      .getByRole("button", { name: "Korjaa" });
    await button.click();
    return { v, num, button, dialog: page.locator("#reverse-voucher-dialog") };
  };

  test("is booked only after confirming, and only once", async ({ app }) => {
    const { v, num, button, dialog } = await open(app);
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText(num);
    await expect(dialog).toContainText(v.description);
    expect(await app.calls("reverse_voucher")).toHaveLength(0);

    await dialog.getByRole("button", { name: "Kirjaa korjaustosite" }).click();
    await expect(dialog).toBeHidden();
    await expect(app.page.locator("#toast")).toContainText("luotu");
    const [{ args }] = await app.calls("reverse_voucher");
    expect(args).toEqual({
      ledgerPath: app.snapshot.file_path,
      voucherId: v.id,
      reversalDate: v.entry_date,
      customDescription: null,
    });

    // Told at once, because no date would help.
    await button.click();
    await expect(dialog.getByRole("alert")).toContainText("on jo peruttu");
    await expect(dialog.getByRole("button", { name: "Kirjaa korjaustosite" })).toBeDisabled();
    await app.page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
  });

  test("is not booked in a ledger opened after the dialog", async ({ app }) => {
    const { dialog } = await open(app);
    const submit = dialog.getByRole("button", { name: "Kirjaa korjaustosite" });
    await expect(submit).toBeEnabled();
    await app.page.evaluate(() => (window.__kirjaTest.snapshot.file_path = "/muu/kopio.kirja"));
    await submit.click();
    await expect(dialog.getByRole("alert")).toContainText("Kirjanpito vaihtui");
    const [{ args }] = await app.calls("reverse_voucher");
    expect(args.ledgerPath).toBe(app.snapshot.file_path);
  });

  test("is reported as booked when the view can't be refreshed", async ({ app }) => {
    const { dialog } = await open(app);
    await app.page.evaluate(() => (window.__kirjaTest.failRefresh = "levyvirhe"));
    await dialog.getByRole("button", { name: "Kirjaa korjaustosite" }).click();
    await expect(dialog).toBeHidden();
    await expect(app.page.locator("#toast")).toContainText(/luotu.*ei voitu päivittää: levyvirhe/);
  });

  for (const fails of [false, true]) {
    test(`a late ${fails ? "refusal" : "success"} leaves another ledger's dialog alone`, async ({ app }) => {
      const { page } = app;
      const { dialog } = await open(app);
      await page.evaluate((fails) => {
        const t = window.__kirjaTest;
        t.beforeReverse = async () => {
          await new Promise((r) => (window.__finish = r));
          if (fails) throw "hylätty";
        };
        window.__first = t.snapshot;
        window.__count = t.snapshot.vouchers.length;
      }, fails);
      await dialog.getByRole("button", { name: "Kirjaa korjaustosite" }).click();
      await expect(page.locator("#reverse-submit")).toBeDisabled();

      // Another ledger is opened from the OS, and its voucher is about to be corrected.
      await page.evaluate(async () => {
        const t = window.__kirjaTest;
        const path = "/muu/toinen.kirja";
        t.snapshot = { ...structuredClone(t.snapshot), file_path: path };
        t.snapshot.organization.name = "Toinen Oy";
        await switchLedger(path);
      });
      await expect(dialog).toBeHidden();
      await expect(page.locator("#org-subtitle")).toHaveText("Toinen Oy");
      await open(app);
      await expect(page.locator("#reverse-submit")).toBeEnabled();
      await expect(page.locator("#reverse-cancel")).toBeEnabled();

      await page.evaluate(() => window.__finish());
      const toast = page.locator("#toast");
      await expect(toast).toContainText(fails ? "ei kirjattu" : "luotu");
      await expect(toast).toContainText(app.snapshot.file_path.split("/").pop());
      await expect(dialog).toBeVisible();
      await expect(dialog.getByRole("alert")).toBeHidden();
      await expect(page.locator("#reverse-submit")).toBeEnabled();
      // Still the second ledger on screen, also after the refresh that runs every few seconds.
      await page.evaluate(() => refreshSnapshotIfChanged({ force: true }));
      await expect(page.locator("#org-subtitle")).toHaveText("Toinen Oy");
      expect(await page.evaluate(() => snapshot.file_path)).toBe("/muu/toinen.kirja");
      // Booked in the first ledger.
      expect(await page.evaluate(() => window.__first.vouchers.length - window.__count)).toBe(fails ? 0 : 1);
    });
  }

  test("a refresh that arrives after another ledger was opened is ignored", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    const refreshed = await page.evaluate(async () => {
      const t = window.__kirjaTest;
      // A refresh of the timer may be running.
      while (snapshotRefreshInFlight) await new Promise((r) => setTimeout(r, 5));
      let arrive;
      t.beforeSnapshotArrives = () => new Promise((r) => (arrive = r));
      const refresh = refreshSnapshotIfChanged({ force: true });
      const path = "/muu/toinen.kirja";
      t.snapshot = { ...structuredClone(t.snapshot), file_path: path };
      t.snapshot.organization.name = "Toinen Oy";
      await switchLedger(path);
      arrive();
      return refresh;
    });
    expect(refreshed).toBe(false);
    await expect(page.locator("#org-subtitle")).toHaveText("Toinen Oy");
  });

  test.describe("of an invoice payment", () => {
    for (const [status, text] of [
      ["issued", "Tosite on laskun #1001 maksu. Korjauksen jälkeen lasku on taas avoinna."],
      ["paid", "Korjaus palauttaa laskun #1001 maksun. Sen jälkeen lasku on taas maksettu."],
    ]) {
      test.describe(status, () => {
        test.use({ backend: { reversalSuggestion: { invoices: [{ invoice_number: 1001, status }] } } });
        test("says what happens to the invoice", async ({ app }) => {
          const { dialog } = await open(app);
          await expect(dialog.locator("#reverse-invoice-note")).toHaveText(text);
        });
      });
    }
  });

  test("a close event from the previous dialog does not clear a reopened one", async ({ app }) => {
    const { page } = app;
    const { v, dialog } = await open(app);
    // Closed and opened for another voucher in one go, so the close event comes when it is open again.
    await page.evaluate(async () => {
      const el = document.getElementById("reverse-voucher-dialog");
      const closed = new Promise((r) => el.addEventListener("close", r, { once: true }));
      el.close();
      document.querySelectorAll(".btn-reverse")[0].click();
      await closed;
    });
    await expect(dialog).toBeVisible();
    const second = await dialog.locator("#reverse-voucher").textContent();
    await dialog.getByRole("button", { name: "Kirjaa korjaustosite" }).click();
    await expect(dialog).toBeHidden();
    const [{ args }] = await app.calls("reverse_voucher");
    const booked = app.snapshot.vouchers.find((it) => it.id === args.voucherId);
    expect(booked.id).not.toBe(v.id);
    expect(second).toContain(booked.description);
  });

  test("is still possible after a partial correction", async ({ app }) => {
    await app.page.evaluate(() => {
      const { vouchers } = window.__kirjaTest.snapshot;
      const partial = structuredClone(vouchers[0]);
      partial.lines.forEach((l) => (l.amount = "1.00"));
      vouchers.push({ ...partial, id: "v-partial", voucher_number: 99, corrects_voucher_id: vouchers[0].id });
    });
    const { dialog } = await open(app);
    await dialog.getByRole("button", { name: "Kirjaa korjaustosite" }).click();
    await expect(dialog).toBeHidden();
  });

  test("shortcuts do not reach the entry form behind a dialog", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F2");
    await page.locator("#v-desc").fill("Kesken");
    const lines = page.locator("#v-lines-body tr");
    const before = await lines.count();
    const pressAll = async () => {
      for (const key of ["Alt+n", "Alt+b", "Control+Enter", "Meta+Enter"]) await page.keyboard.press(key);
    };

    // With F2 first, from the journal.
    const { dialog } = await open(app);
    await page.keyboard.press("F2");
    await expect(page.locator("#view-journal")).toHaveClass(/active/);
    await pressAll();
    await expect(dialog).toBeVisible();
    await page.keyboard.press("Escape");

    // Any other dialog, directly over the entry form.
    await page.keyboard.press("F2");
    await page.evaluate(() => document.getElementById("about-dialog").showModal());
    await pressAll();
    await page.keyboard.press("F3");
    await expect(page.locator("#view-entry")).toHaveClass(/active/);
    expect(await app.calls("commit_voucher")).toHaveLength(0);
    await expect(lines).toHaveCount(before);
    await page.keyboard.press("Escape");

    // They work again once it is closed.
    await page.keyboard.press("Alt+n");
    await expect(lines).toHaveCount(before + 1);
    await page.keyboard.press("F3");
    await expect(page.locator("#view-journal")).toHaveClass(/active/);
  });

  test("is not booked when cancelled", async ({ app }) => {
    const { button, dialog } = await open(app);
    await dialog.getByRole("button", { name: "Peruuta" }).click();
    await expect(dialog).toBeHidden();
    await button.click();
    await app.page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    expect(await app.calls("reverse_voucher")).toHaveLength(0);
  });

  test("is sent once while the booking is running", async ({ app }) => {
    const { page } = app;
    const { dialog } = await open(app);
    await page.evaluate(() => {
      window.__kirjaTest.beforeReverse = () => new Promise((r) => (window.__finish = r));
    });
    const calendar = dialog.getByRole("button", { name: "Valitse päivämäärä kalenterista" });
    await calendar.click();
    await expect(page.locator("#fi-datepicker")).toBeVisible();
    await dialog.getByLabel("Korjaustositteen päivä").press("Enter");
    await expect(page.locator("#reverse-submit")).toBeDisabled();
    await expect(calendar).toBeDisabled();
    await expect(page.locator("#fi-datepicker")).toBeHidden();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();
    await page.evaluate(() => {
      document.getElementById("reverse-voucher-form").dispatchEvent(new Event("submit", { cancelable: true }));
      window.__finish();
    });
    await expect(dialog).toBeHidden();
    expect(await app.calls("reverse_voucher")).toHaveLength(1);
  });

  test("gets the date the user types", async ({ app }) => {
    const { v, dialog } = await open(app);
    const date = dialog.getByLabel("Korjaustositteen päivä");
    const submit = dialog.getByRole("button", { name: "Kirjaa korjaustosite" });
    await expect(date).toHaveValue(v.entry_date.split("-").reverse().join("."));
    await expect(dialog.getByRole("status")).toBeHidden();

    await date.fill("31.2.2026");
    await submit.click();
    await expect(dialog.getByRole("alert")).toContainText("korjaustositteen päivä");
    expect(await app.calls("reverse_voucher")).toHaveLength(0);

    // A refusal keeps the dialog and the date.
    await app.page.evaluate(() => (window.__kirjaTest.failReverse = "Päivä on lukitulla ALV-kaudella."));
    await date.fill("5.3.2026");
    await submit.click();
    await expect(dialog.getByRole("alert")).toContainText("lukitulla ALV-kaudella");
    await expect(date).toHaveValue("05.03.2026");
    await app.page.evaluate(() => (window.__kirjaTest.failReverse = null));
    await date.fill("6.3.2026");
    await date.press("Enter");
    await expect(dialog).toBeHidden();
    expect((await app.calls("reverse_voucher")).at(-1).args.reversalDate).toBe("2026-03-06");
  });

  test("can be cancelled before the date is known", async ({ app }) => {
    const { page } = app;
    await page.evaluate(() => {
      window.__kirjaTest.beforeSuggest = () => new Promise((r) => (window.__suggest = r));
    });
    const { dialog } = await open(app);
    await expect(dialog.getByRole("button", { name: "Kirjaa korjaustosite" })).toBeDisabled();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await page.evaluate(() => window.__suggest());
    await expect(page.locator("#reverse-submit")).toBeDisabled();
  });

  test.describe("when the original's date is locked", () => {
    const reason = "Päivä 15.1.2026 on lukitulla tilikaudella Tilikausi 2026.";
    const year = (id, name, y, status) => ({
      id, name, start_date: `${y}-01-01`, end_date: `${y}-12-31`, status, locked_at: null,
    });
    const active = "fy-00000000-0000-4000-8000-000000000001";

    test.describe("and a later date is open", () => {
      test.use({
        backend: {
          reversalSuggestion: { date: "2027-01-01", reason },
          snapshot: {
            fiscal_years: [
              year(active, "Tilikausi 2026", 2026, "locked"),
              year("fy-2", "Tilikausi 2027", 2027, "open"),
            ],
          },
        },
      });

      test("suggests it, says why and names the other fiscal year", async ({ app }) => {
        const { dialog } = await open(app);
        await expect(dialog.getByRole("status")).toContainText(reason);
        await expect(dialog.getByLabel("Korjaustositteen päivä")).toHaveValue("01.01.2027");
        await dialog.getByRole("button", { name: "Kirjaa korjaustosite" }).click();
        await expect(app.page.locator("#toast")).toContainText("luotu tilikaudelle Tilikausi 2027");
        const [{ args }] = await app.calls("reverse_voucher");
        expect(args.reversalDate).toBe("2027-01-01");
      });
    });

    test.describe("and no later date is open", () => {
      test.use({ backend: { reversalSuggestion: { date: null, reason } } });

      test("tells to start a new fiscal year", async ({ app }) => {
        const { dialog } = await open(app);
        await expect(dialog.getByRole("status")).toContainText(reason);
        await expect(dialog.getByRole("status")).toContainText("Aloita ensin uusi tilikausi");
        await expect(dialog.getByRole("button", { name: "Kirjaa korjaustosite" })).toBeDisabled();
      });
    });
  });
});

test.describe("locking a period", () => {
  const fillVat = async ({ page, snapshot }, start = "1.1.2026", end = "31.1.2026") => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F7");
    await page.locator("#lock-vat-start").fill(start);
    await page.locator("#lock-vat-end").fill(end);
  };
  const holdConfirm = (page) =>
    page.evaluate(() => {
      window.__kirjaTest.beforeConfirm = () => new Promise((r) => (window.__answer = r));
    });

  test("a VAT period is locked only after confirming its dates", async ({ app }) => {
    const { page, snapshot } = app;
    await fillVat(app);
    await holdConfirm(page);
    const button = page.locator("#btn-lock-vat");
    await button.click();
    await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
    const [{ args: question }] = await app.calls("ask_confirm");
    expect(question.message).toContain("01.01.2026–31.01.2026 pysyvästi");
    expect(question.message).toContain("Maksettava vero: 204,00 €.");
    expect(question.message).toContain("ei voi perua");
    expect(question.message).toContain("ei voi päivätä yhtään tositetta");
    expect(question.message).not.toContain("luonnoksia");
    expect(await app.calls("lock_vat_period")).toHaveLength(0);

    // The question is not repeated, and the confirmed dates are locked, not the new ones.
    await button.click();
    await page.locator("#lock-vat-end").fill("31.12.2026");
    await page.evaluate(() => window.__answer());
    await expect(page.locator("#toast")).toContainText("01.01.2026–31.01.2026 lukittu pysyvästi");
    expect(await app.calls("ask_confirm")).toHaveLength(1);
    const locks = await app.calls("lock_vat_period");
    expect(locks.map((c) => c.args)).toEqual([{
      ledgerPath: snapshot.file_path,
      fiscalYearId: snapshot.active_fiscal_year_id,
      startDate: "2026-01-01",
      endDate: "2026-01-31",
      expectedVatPayable: "204.00",
    }]);
  });

  test("a VAT period is not locked if the VAT to pay changes during the question", async ({ app }) => {
    const { page } = app;
    await fillVat(app);
    await page.evaluate(() => (window.__kirjaTest.vatPayable = "-10.50"));
    await holdConfirm(page);
    await page.locator("#btn-lock-vat").click();
    await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
    const [{ args }] = await app.calls("ask_confirm");
    expect(args.message).toContain("Palautettava vero: 10,50 €.");
    await page.evaluate(() => {
      window.__kirjaTest.vatPayable = "15.00";
      window.__answer();
    });
    await expect(page.locator("#toast")).toContainText("Kautta ei lukittu");
  });

  test("the question warns about drafts dated in the VAT period", async ({ app }) => {
    // The draft in the fixture is dated on the last day.
    await fillVat(app, "1.2.2026", "20.2.2026");
    await app.page.locator("#btn-lock-vat").click();
    await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
    const [{ args }] = await app.calls("ask_confirm");
    expect(args.message).toContain("hyväksymättömiä luonnoksia: 1 kpl");
  });

  test("an invalid date is refused without a question", async ({ app }) => {
    await fillVat(app, "1.1.2026", "31.2.2026");
    await app.page.locator("#btn-lock-vat").click();
    await expect(app.page.locator("#toast")).toContainText("ALV-kauden loppupäivä");
    expect(await app.calls("ask_confirm")).toHaveLength(0);
  });

  test("a lock is reported when the view can't be refreshed", async ({ app }) => {
    await fillVat(app);
    await app.page.evaluate(() => (window.__kirjaTest.failRefresh = "levyvirhe"));
    await app.page.locator("#btn-lock-vat").click();
    await expect(app.page.locator("#toast")).toContainText(/lukittu pysyvästi.*ei voitu päivittää: levyvirhe/);
  });

  for (const [button, command] of [
    ["#btn-lock-vat", "lock_vat_period"],
    ["#btn-lock-fy", "lock_fiscal_year"],
  ]) {
    test(`${command} is not called when cancelled`, async ({ app }) => {
      const { page } = app;
      await fillVat(app);
      await page.evaluate(() => (window.__kirjaTest.confirm = false));
      await page.locator(button).click();
      // Asking again works, so the first question has been handled.
      await expect.poll(async () => {
        await page.locator(button).click();
        return (await app.calls("ask_confirm")).length;
      }).toBeGreaterThan(1);
      expect(await app.calls(command)).toHaveLength(0);
    });

    test(`${command} does not lock a ledger opened during the question`, async ({ app }) => {
      const { page, snapshot } = app;
      await fillVat(app);
      await holdConfirm(page);
      await page.locator(button).click();
      await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
      await page.evaluate(async () => {
        const t = window.__kirjaTest;
        const path = "/muu/kopio.kirja";
        t.snapshot = { ...structuredClone(t.snapshot), file_path: path };
        await switchLedger(path);
        window.__answer();
      });
      await expect(page.locator("#toast")).toContainText("Kirjanpito vaihtui");
      const [{ args }] = await app.calls(command);
      expect(args.ledgerPath).toBe(snapshot.file_path);
    });
  }
});

test("a second credit note is warned about, and a refusal is shown in the dialog", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(async () => {
    const t = window.__kirjaTest;
    const base = {
      buyer_name: "Asiakas Oy", issue_date: "2026-02-01", due_date: "2026-02-15",
      reference_number: "10016", total_gross: "10.00", lines: [],
    };
    t.snapshot.invoices = [
      { ...base, id: "inv-2", invoice_number: 1002, kind: "credit_note", status: "draft", credits_invoice_id: "inv-1" },
      { ...base, id: "inv-1", invoice_number: 1001, kind: "invoice", status: "issued" },
    ];
    t.confirm = false;
    t.failFinalize = "Lasku #1001 on jo hyvitetty kokonaan.";
    await refreshSnapshotIfChanged({ force: true });
  });
  await page.keyboard.press("F9");
  await page.locator(".inv-menu-toggle").nth(1).click();
  await page.locator(".inv-act-credit").click();
  await expect.poll(async () => (await app.calls("ask_confirm")).length).toBe(1);
  const [{ args: question }] = await app.calls("ask_confirm");
  expect(question.message).toContain("Laskulla on jo hyvityslaskun luonnos #1002.");
  expect(await app.calls("create_credit_note_cmd")).toEqual([]);

  await page.locator(".inv-act-finalize").click();
  await page.locator("#fin-inv-submit").click();
  await expect(page.locator("#fin-inv-error")).toHaveText("Lasku #1001 on jo hyvitetty kokonaan.");
  await expect(page.locator("#finalize-invoice-dialog")).toBeVisible();
  await page.locator("#fin-inv-cancel").click();
  await page.locator(".inv-act-finalize").click();
  await expect(page.locator("#fin-inv-error")).toBeHidden();
});

test("a late answer to finalizing does not touch the window of another invoice", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const base = {
    kind: "invoice", status: "draft", buyer_name: "Asiakas Oy", fiscal_year_id: snapshot.active_fiscal_year_id,
    issue_date: "2026-02-01", due_date: "2026-02-15", reference_number: "10016", total_gross: "10.00", lines: [],
  };
  const dialog = page.locator("#finalize-invoice-dialog");
  for (const failure of ["Laskun #1002 vika.", null]) {
    await page.evaluate(async ([b, fail]) => {
      const t = window.__kirjaTest;
      t.snapshot.invoices = [
        { ...b, id: "inv-2", invoice_number: 1002 },
        { ...b, id: "inv-1", invoice_number: 1001 },
      ];
      t.failFinalize = fail;
      t.finalizeGate = new Promise((resolve) => { t.openFinalizeGate = resolve; });
      await refreshSnapshotIfChanged({ force: true });
    }, [base, failure]);
    if (failure) await page.keyboard.press("F9");
    await page.locator(".inv-act-finalize").first().click();
    await page.locator("#fin-inv-submit").click();
    await page.locator("#fin-inv-cancel").click();
    await page.locator(".inv-act-finalize").nth(1).click();
    await page.evaluate(() => window.__kirjaTest.openFinalizeGate());
    await expect(page.locator("#toast")).toContainText(failure ?? "Lasku #1002 viimeistelty");
    await expect(dialog).toBeVisible();
    await expect(page.locator("#fin-inv-title")).toHaveText("Viimeistele Lasku #1001");
    await expect(page.locator("#fin-inv-error")).toBeHidden();
    await page.locator("#fin-inv-cancel").click();
  }
});

test("an invoice draft changed elsewhere must be looked at again before finalizing", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const seen = {
    id: "inv-1", invoice_number: 1001, kind: "invoice", status: "draft", buyer_name: "Asiakas Oy",
    fiscal_year_id: snapshot.active_fiscal_year_id, issue_date: "2026-02-01", due_date: "2026-02-15",
    reference_number: "10016", total_gross: "10.00", updated_at: "2026-02-01T09:00:00Z",
    payment_terms_days: 14, reference_format: "finnish", receivable_account_code: "1701",
    lines: [{ description: "Työ", quantity: "1", unit: "kpl", unit_price_net: "10.00", vat_rate: "0", account_code: "3000" }],
  };
  const changed = { ...seen, total_gross: "9000.00", updated_at: "2026-02-01T10:00:00Z" };
  const setDraft = (draft, refresh) => page.evaluate(async ([d, r]) => {
    window.__kirjaTest.snapshot.invoices = [d];
    if (r) await refreshSnapshotIfChanged({ force: true });
  }, [draft, refresh]);
  await setDraft(seen, true);
  await page.keyboard.press("F9");
  await page.locator(".inv-act-finalize").click();
  // The list may be refreshed behind the dialog, but the dialog still shows the old amount.
  await setDraft(changed, true);
  await expect(page.locator("#fin-inv-desc")).toContainText("10,00 €");
  await page.locator("#fin-inv-submit").click();
  await expect(page.locator("#fin-inv-error")).toContainText("on muuttunut");
  let calls = await app.calls("finalize_invoice_cmd");
  expect(calls.map((c) => c.args)).toEqual([
    { ledgerPath: snapshot.file_path, invoice: seen, bookingMode: expect.any(String), byDeliveryDate: false },
  ]);

  await page.locator("#fin-inv-cancel").click();
  await page.locator(".inv-act-finalize").click();
  await expect(page.locator("#fin-inv-desc")).toContainText(/9\s?000,00 €/);
  await page.locator("#fin-inv-submit").click();
  await expect(page.locator("#toast")).toHaveText("Lasku #1001 viimeistelty.");
  await expect(page.locator("#finalize-invoice-dialog")).toBeHidden();

  // A draft open in the editor is saved and deleted only as the version it was opened in.
  await setDraft(seen, true);
  await page.locator(".inv-act-edit").click();
  await setDraft(changed, true);
  await page.locator("#invoice-editor-card button[type=submit]").click();
  await expect.poll(() => app.calls("save_invoice_draft")).toHaveLength(1);
  const [{ args }] = await app.calls("save_invoice_draft");
  expect(args.ledgerPath).toBe(snapshot.file_path);
  expect(args.req).toMatchObject({ invoice_id: "inv-1", draft_version: seen.updated_at });
});

test("a voucher confirmed in one ledger is not booked in another", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.keyboard.press("F2");
  await page.locator("#v-desc").fill("Muistio");
  // Another ledger is opened while the question about a voucher without lines is open.
  await page.evaluate(() => {
    const t = window.__kirjaTest;
    t.beforeConfirm = async () => {
      t.beforeConfirm = null;
      const path = "/muu/kopio.kirja";
      t.snapshot = { ...structuredClone(t.snapshot), file_path: path };
      await switchLedger(path);
    };
  });
  await page.keyboard.press("Control+Enter");
  await expect(page.locator("#toast")).toHaveText("Kirjanpito vaihtui. Mitään ei kirjattu.");
  expect(await app.calls("commit_voucher")).toHaveLength(0);
});

test("a Finvoice export says what is missing before asking for a file name", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(async () => {
    const t = window.__kirjaTest;
    t.snapshot.invoices = [{
      id: "inv-1", invoice_number: 1001, kind: "invoice", status: "issued", buyer_name: "Asiakas Oy",
      fiscal_year_id: t.snapshot.active_fiscal_year_id, issue_date: "2026-02-01", due_date: "2026-02-15",
      reference_number: "10016", total_gross: "10.00", lines: [],
    }];
    t.finvoiceMissing = "Tietoja puuttuu.\nLisää asiakkaan tietoihin: välittäjätunnus.";
    await refreshSnapshotIfChanged({ force: true });
  });
  await page.keyboard.press("F9");
  await page.locator(".inv-menu-toggle").click();
  await page.locator(".inv-act-xml").click();
  const dialog = page.locator("#finvoice-missing-dialog");
  await expect(dialog).toContainText("välittäjätunnus");
  expect(await app.calls("pick_save_file")).toEqual([]);
  await dialog.getByRole("button", { name: "Sulje" }).click();
  await expect(dialog).toBeHidden();

  await page.evaluate(() => (window.__kirjaTest.finvoiceMissing = null));
  await page.locator(".inv-menu-toggle").click();
  await page.locator(".inv-act-xml").click();
  await expect.poll(async () => (await app.calls("pick_save_file")).length).toBe(1);
});

test("the delivery date follows the invoice date until it is changed", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const fy = snapshot.fiscal_years.find((f) => f.id === snapshot.active_fiscal_year_id) ?? snapshot.fiscal_years[0];
  await page.evaluate(async (fyId) => {
    const base = {
      buyer_name: "Asiakas Oy", fiscal_year_id: fyId, issue_date: "2026-02-01", due_date: "2026-02-15",
      payment_terms_days: 14, reference_number: "10016", total_gross: "10.00", status: "draft",
      delivery_date: "2019-12-15", lines: [{ description: "Työ", quantity: "1", unit_price_net: "10.00", account_code: "3000" }],
    };
    window.__kirjaTest.snapshot.invoices = [
      { ...base, id: "inv-3", invoice_number: 1003, kind: "invoice", delivery_date: null },
      { ...base, id: "inv-2", invoice_number: 1002, kind: "credit_note", credits_invoice_id: "inv-0" },
      { ...base, id: "inv-1", invoice_number: 1001, kind: "invoice" },
    ];
    await refreshSnapshotIfChanged({ force: true });
  }, fy.id);
  await page.keyboard.press("F9");
  const issue = page.locator("#inv-issue-date");
  const delivery = page.locator("#inv-delivery-date");
  const saved = async (n) => {
    await page.locator("#invoice-editor-card button[type=submit]").click();
    await expect.poll(async () => (await app.calls("save_invoice_draft")).length).toBe(n);
    return (await app.calls("save_invoice_draft"))[n - 1].args.req;
  };
  const setDate = async (input, value) => {
    await input.fill(value);
    await input.press("Tab");
  };

  await page.locator("#btn-new-invoice").click();
  await expect(delivery).toHaveValue(await issue.inputValue());
  await page.locator("#inv-buyer-name").fill("Asiakas Oy");
  await page.locator(".inv-l-desc").fill("Työ");
  await page.locator(".inv-l-price").fill("10,00");
  await setDate(issue, "05.01.2026");
  await expect(delivery).toHaveValue("05.01.2026");
  await setDate(delivery, "15.12.2025");
  await setDate(issue, "07.01.2026");
  await expect(delivery).toHaveValue("15.12.2025");
  expect(await saved(1)).toMatchObject({ issue_date: "2026-01-07", delivery_date: "2025-12-15" });
  await setDate(delivery, "32.12.2025");
  await page.locator("#invoice-editor-card button[type=submit]").click();
  await expect(page.locator("#toast")).toContainText("Virheellinen toimituspäivä");
  expect(await app.calls("save_invoice_draft")).toHaveLength(1);
  await setDate(delivery, "");
  expect((await saved(2)).delivery_date).toBeNull();

  // Drafts and credit notes keep what was saved, also when the invoice date changes.
  const rows = page.locator("#inv-list-body tr");
  for (const [row, value] of [[0, null], [1, "2019-12-15"], [2, "2019-12-15"]]) {
    await rows.nth(row).locator(".inv-act-edit").click();
    await setDate(issue, "09.02.2026");
    expect((await saved(row + 3)).delivery_date).toBe(value);
  }

  // Only an invoice delivered in another fiscal year is noted when it is finalized.
  const note = page.locator("#fin-inv-delivery-note");
  for (const row of [2, 1, 0]) {
    await rows.nth(row).locator(".inv-act-finalize").click();
    if (row === 2) await expect(note).toContainText("Toimituspäivä 15.12.2019 ei ole laskun tilikaudella");
    else await expect(note).toBeHidden();
    await page.locator("#fin-inv-cancel").click();
  }
});

test("the sales voucher can be dated by the delivery date in the ended year", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const fy = snapshot.fiscal_years.find((f) => f.id === snapshot.active_fiscal_year_id) ?? snapshot.fiscal_years[0];
  await page.evaluate(async (fy) => {
    const base = {
      buyer_name: "Asiakas Oy", fiscal_year_id: fy.id, issue_date: fy.start_date, due_date: fy.end_date,
      payment_terms_days: 14, reference_number: "20022", total_gross: "10.00", status: "draft", kind: "invoice",
      delivery_date: "2019-12-15", lines: [{ description: "Työ", quantity: "1", unit_price_net: "10.00", account_code: "3000" }],
    };
    const s = window.__kirjaTest.snapshot;
    s.fiscal_years.push({ ...fy, id: "fy-old", name: "2019", start_date: "2019-01-01", end_date: "2019-12-31", status: "open" });
    s.invoices = [
      { ...base, id: "inv-2", invoice_number: 1002 },
      { ...base, id: "inv-1", invoice_number: 1001 },
    ];
    s.invoice_delivery_years = { "inv-1": "fy-old" };
    await refreshSnapshotIfChanged({ force: true });
  }, fy);
  await page.keyboard.press("F9");
  const open = (n) =>
    page.locator("#inv-list-body tr", { hasText: `${n}` }).locator(".inv-act-finalize").click();
  const row = page.locator("#fin-inv-by-delivery-row");
  const choice = page.locator("#fin-inv-by-delivery");
  const booking = (value) => page.locator(`input[name="fin-booking"][value="${value}"]`);

  // The backend tells which invoices have the offer.
  await open(1002);
  await expect(row).toBeHidden();
  await page.locator("#fin-inv-cancel").click();

  await open(1001);
  await expect(row).toContainText("Päivää myyntitosite toimituspäivälle 15.12.2019 (Tilikausi 2019)");
  await expect(page.locator("#fin-inv-delivery-note")).toContainText("ellet valitse toimituspäivää");
  await expect(choice).not.toBeChecked();
  await choice.check();
  // Without a voucher, as in cash-basis bookkeeping, there is nothing to date.
  await booking("none").check();
  await expect(row).toBeHidden();
  await booking("commit").check();
  await expect(choice).not.toBeChecked();
  await choice.check();
  await page.locator("#fin-inv-cancel").click();

  // The choice is made again for each invoice.
  await open(1001);
  await expect(choice).not.toBeChecked();
  await choice.check();
  await page.locator("#fin-inv-submit").click();
  await expect(page.locator("#finalize-invoice-dialog")).toBeHidden();
  await open(1002);
  await page.locator("#fin-inv-submit").click();
  await expect.poll(async () => (await app.calls("finalize_invoice_cmd")).length).toBe(2);
  const sent = (await app.calls("finalize_invoice_cmd")).map((c) => c.args);
  expect(sent.map((a) => [a.invoice.id, a.bookingMode, a.byDeliveryDate])).toEqual([
    ["inv-1", "commit", true],
    ["inv-2", "commit", false],
  ]);
});

test("a blank field of an invoice is not replaced by a default", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.keyboard.press("F9");
  await page.locator("#btn-new-invoice").click();
  await page.locator("#inv-buyer-name").fill("Asiakas Oy");
  await page.locator(".inv-l-desc").fill("Työ");
  await page.locator(".inv-l-price").fill("10,00");
  for (const [field, message] of [
    [".inv-l-qty", "Laskurivin määrä puuttuu."],
    [".inv-l-price", "Laskurivin hinta puuttuu."],
    ["#inv-receivable-acc", "Saamistili puuttuu."],
    [".inv-l-acc", "Laskurivin tili puuttuu."],
  ]) {
    const account = await page.locator(field).inputValue();
    await page.locator(field).fill(" ");
    await page.locator("#invoice-editor-card button[type=submit]").click();
    await expect(page.locator("#toast")).toHaveText(message);
    await expect(page.locator(field)).toBeFocused();
    await page.locator(field).fill(account);
  }
  expect(await app.calls("save_invoice_draft")).toHaveLength(0);
  // The unit is the exception: it changes no amount
  await page.locator(".inv-l-unit").fill("");
  await page.locator("#invoice-editor-card button[type=submit]").click();
  await expect.poll(async () => (await app.calls("save_invoice_draft")).length).toBe(1);
  const [{ args }] = await app.calls("save_invoice_draft");
  expect(args.req.lines[0]).toMatchObject({ quantity: "1", unit: "kpl", unit_price_net: "10,00" });
});

test("the buyer's country and VAT number are kept on customers and invoices", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const fy = snapshot.fiscal_years.find((f) => f.id === snapshot.active_fiscal_year_id) ?? snapshot.fiscal_years[0];
  await page.evaluate(async (fyId) => {
    const line = { description: "Työ", quantity: "1", unit_price_net: "10.00", vat_rate: "0", account_code: "3300" };
    const base = {
      buyer_name: "Kund AB", fiscal_year_id: fyId, issue_date: "2026-02-01", due_date: "2026-02-15", kind: "invoice",
      payment_terms_days: 14, reference_number: "10016", total_gross: "10.00", status: "draft",
    };
    const s = window.__kirjaTest.snapshot;
    s.contacts = [
      { id: "c-1", name: "Kund AB", country: "SE", vat_id: "SE556677889901" },
      { id: "c-2", name: "Vanha Oy", country: "Suomi" },
      { id: "c-3", name: "Muu Ltd", country: "Atlantis" },
    ];
    s.invoices = [
      { ...base, id: "inv-3", invoice_number: 1003, buyer_country: "Ruotsi", buyer_vat_id: "SE556677889901", lines: [{ ...line, reverse_charge: true, vat_reason: "eu_service" }] },
      { ...base, id: "inv-2", invoice_number: 1002, buyer_country: null, buyer_vat_id: "SE556677889901", lines: [{ ...line, account_code: "3100" }] },
      { ...base, id: "inv-1", invoice_number: 1001, buyer_country: "FI", lines: [line] },
    ];
    await refreshSnapshotIfChanged({ force: true });
  }, fy.id);
  await page.keyboard.press("F9");
  const country = page.locator("#inv-buyer-country");
  const vatId = page.locator("#inv-buyer-vat-id");
  const saved = async (n) => {
    await page.locator("#invoice-editor-card button[type=submit]").click();
    await expect.poll(async () => (await app.calls("save_invoice_draft")).length).toBe(n);
    return (await app.calls("save_invoice_draft"))[n - 1].args.req;
  };

  await page.locator("#btn-new-invoice").click();
  await expect(country).toHaveValue("FI");
  await expect(country.locator("optgroup").first().locator("option")).toHaveText(["Itävalta", "Ruotsi"]);
  for (const [contact, code, vat] of [["c-1", "SE", "SE556677889901"], ["c-3", "Atlantis", ""], ["c-2", "FI", ""]]) {
    await page.locator("#inv-contact-select").selectOption(contact);
    await expect(country).toHaveValue(code);
    await expect(vatId).toHaveValue(vat);
  }
  await country.selectOption("NO");
  await vatId.fill("NO123456789MVA");
  await page.locator(".inv-l-desc").fill("Työ");
  await page.locator(".inv-l-price").fill("10,00");
  expect(await saved(1)).toMatchObject({ buyer_country: "NO", buyer_vat_id: "NO123456789MVA" });

  // A missing country is shown as missing and doesn't become Finland.
  const rows = page.locator("#inv-list-body tr");
  for (const [row, value] of [[0, "SE"], [1, null], [2, "FI"]]) {
    await rows.nth(row).locator(".inv-act-edit").click();
    expect((await saved(row + 2)).buyer_country).toBe(value);
  }

  const note = page.locator("#fin-inv-vat-note");
  for (const text of ["VIES-palvelussa", "ilman merkintää", null]) {
    const row = ["VIES-palvelussa", "ilman merkintää", null].indexOf(text);
    await rows.nth(row).locator(".inv-act-finalize").click();
    if (text) await expect(note).toContainText(text);
    else await expect(note).toBeHidden();
    await page.locator("#fin-inv-cancel").click();
  }
  const noteFor = (reason) => page.evaluate((r) => buyerVatNote({
    buyer_vat_id: "SE556677889901", lines: [{ vat_rate: "0", vat_reason: r, reverse_charge: r !== "eu_goods" }],
  }), reason);
  expect(await noteFor("eu_goods")).toMatch(/^Laskulle tulee merkintä yhteisömyynnistä\. .*VIES-palvelussa\.$/);
  for (const [reason, check] of [["construction", "myy rakentamispalveluja"], ["scrap_metal", "arvonlisäverovelvollisten rekisterissä"]]) {
    expect(await noteFor(reason)).toContain(check);
    expect(await noteFor(reason)).not.toContain("VIES");
  }

  await page.locator("#btn-open-contacts").click();
  const contacts = page.locator("#contacts-list-body tr");
  await contacts.nth(2).locator(".ct-edit-btn").click();
  await expect(page.locator("#ct-country")).toHaveValue("Atlantis");
  await page.locator("#ct-cancel-edit").click();
  await expect(page.locator("#ct-country")).toHaveValue("FI");
  await contacts.nth(0).locator(".ct-edit-btn").click();
  await page.locator("#ct-submit-btn").click();
  await expect.poll(async () => (await app.calls("save_contact")).length).toBe(1);
  expect((await app.calls("save_contact"))[0].args.input).toMatchObject({ country: "SE", vat_id: "SE556677889901" });
});

test("an invoice or customer opened during a save stays open", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(() => {
    const t = window.__kirjaTest;
    const contact = (id, name) => ({ id, name, country: "FI" });
    t.snapshot.contacts = [contact("c-1", "Eka Oy"), contact("c-2", "Toka Oy")];
    const invoke = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (cmd, args) => {
      if (cmd !== "save_invoice_draft" && cmd !== "save_contact") return invoke(cmd, args);
      await new Promise((done) => (window.__answer = done));
      window.__answer = null;
      const saved = structuredClone(t.snapshot);
      const invoice = { invoice_number: 1001, reference_number: "10016" };
      return cmd === "save_contact" ? saved : { snapshot: saved, invoice };
    };
    return refreshSnapshotIfChanged({ force: true });
  });
  const answer = async () => {
    await page.waitForFunction(() => window.__answer);
    await page.evaluate(() => window.__answer());
  };
  await page.keyboard.press("F9");
  const editor = page.locator("#invoice-editor-card");
  const buyer = page.locator("#inv-buyer-name");
  const saveInvoice = async (name) => {
    await page.locator("#btn-new-invoice").click();
    await buyer.fill(name);
    const line = page.locator("#inv-lines-body tr").first();
    await line.locator(".inv-l-desc").fill("Työ");
    await line.locator(".inv-l-qty").fill("1");
    await line.locator(".inv-l-price").fill("10");
    await editor.locator("button[type=submit]").click();
    await page.waitForFunction(() => window.__answer);
  };
  await saveInvoice("Eka Oy");
  await page.locator("#btn-new-invoice").click();
  await buyer.fill("Toka Oy");
  await answer();
  await expect(page.locator("#toast")).toContainText("Laskuluonnos #1001 tallennettu");
  await expect(editor).toBeVisible();
  await expect(buyer).toHaveValue("Toka Oy");
  // Without another one it closes as usual.
  await saveInvoice("Kolmas Oy");
  await answer();
  await expect(editor).toBeHidden();

  await page.locator("#btn-open-contacts").click();
  const rows = page.locator("#contacts-list-body tr");
  const name = page.locator("#ct-name");
  await rows.nth(0).locator(".ct-edit-btn").click();
  await page.locator("#ct-submit-btn").click();
  await rows.nth(1).locator(".ct-edit-btn").click();
  await name.fill("Toka Oy Ab");
  await answer();
  await expect(page.locator("#toast")).toHaveText("Asiakkaan tiedot päivitetty.");
  await expect(name).toHaveValue("Toka Oy Ab");
  await expect(page.locator("#ct-form-title")).toContainText("Toka Oy");
  await page.locator("#ct-submit-btn").click();
  await answer();
  await expect(name).toHaveValue("");
});

test("invoice lines offer only VAT codes for sales and show a wrong one on a draft", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const fy = snapshot.fiscal_years.find((f) => f.id === snapshot.active_fiscal_year_id) ?? snapshot.fiscal_years[0];
  await page.evaluate(async (fyId) => {
    const line = { description: "Työ", quantity: "1", unit_price_net: "10.00", vat_rate: "25.5", account_code: "3000" };
    const base = {
      buyer_name: "Asiakas Oy", fiscal_year_id: fyId, issue_date: "2026-02-01", due_date: "2026-02-15",
      payment_terms_days: 14, reference_number: "10016", total_gross: "12.55", status: "draft",
    };
    const s = window.__kirjaTest.snapshot;
    s.vat_codes.push({ code: "VANHA", description: "", rate: "22", direction: "sales", is_active: false });
    s.invoices = [
      { ...base, id: "inv-2", invoice_number: 1002, kind: "credit_note", credits_invoice_id: "inv-0", lines: [{ ...line, vat_code: "OSTO255" }] },
      { ...base, id: "inv-1", invoice_number: 1001, kind: "invoice", lines: [
        { ...line, vat_code: "ALV255" }, { ...line, vat_code: "EU-OSTO255" }, { ...line, vat_code: "VANHA" },
      ] },
    ];
    await refreshSnapshotIfChanged({ force: true });
  }, fy.id);
  await page.keyboard.press("F9");
  const codes = page.locator(".inv-l-vat");
  const error = page.locator("#inv-vat-code-error");
  const saved = async (n) => {
    await page.locator("#invoice-editor-card button[type=submit]").click();
    await expect.poll(async () => (await app.calls("save_invoice_draft")).length).toBe(n);
    return (await app.calls("save_invoice_draft"))[n - 1].args.req.lines.map((l) => l.vat_code);
  };

  await page.locator("#btn-new-invoice").click();
  const allowed = snapshot.vat_codes
    .filter((v) => v.is_active && ["sales", "exempt"].includes(v.direction))
    .map((v) => v.code);
  const offered = await codes.locator("option").evaluateAll((opts) => opts.map((o) => o.value));
  // A seller registered for VAT has to choose what kind of 0 % sale it is.
  expect(offered).toEqual(allowed);
  await expect(codes.locator('option[value="EU-TAV0"]')).toHaveText("EU-TAV0: EU-tavaramyynti 0 % (yhteisömyynti)");
  await expect(error).toBeHidden();

  // The codes stay as they are until the user changes them.
  const rows = page.locator("#inv-list-body tr");
  await rows.nth(1).locator(".inv-act-edit").click();
  await expect(error).toHaveText("Rivin 2 ALV-koodi EU-OSTO255 on ostoille. Valitse myynnin ALV-koodi.");
  expect(await saved(1)).toEqual(["ALV255", "EU-OSTO255", "VANHA"]);
  await rows.nth(1).locator(".inv-act-edit").click();
  await codes.nth(1).selectOption("ALV255");
  await expect(error).toBeHidden();
  expect(await saved(2)).toEqual(["ALV255", "ALV255", "VANHA"]);

  // A rate that is not the code's, or has no code, stays until the user chooses another code.
  await page.evaluate(async () => {
    const inv = window.__kirjaTest.snapshot.invoices[1];
    inv.lines = [{ vat_code: null, vat_rate: "25.5" }, { vat_code: "ALV255", vat_rate: "10" }, { vat_code: null, vat_rate: "0" }]
      .map((vat) => ({ ...inv.lines[0], ...vat }));
    await refreshSnapshotIfChanged({ force: true });
  });
  const savedVat = async (n) => {
    await saved(n);
    return (await app.calls("save_invoice_draft"))[n - 1].args.req.lines.map((l) => [l.vat_code, l.vat_rate]);
  };
  await rows.nth(1).locator(".inv-act-edit").click();
  await expect(codes.nth(0).locator("option:checked")).toHaveText("25,5 %, ei koodia");
  await expect(codes.nth(1).locator("option:checked")).toHaveText("ALV255, rivillä 10 %");
  await expect(codes.nth(2).locator("option:checked")).toHaveText("0 %, valitse koodi");
  await expect(error).toHaveText("Riviltä 3 puuttuu ALV-koodi. Valitse, mitä 0 %:n myyntiä se on.");
  await expect(page.locator(".inv-l-gross").nth(1)).toHaveText("11,00 €");
  expect(await savedVat(3)).toEqual([[null, "25.5"], ["ALV255", "10"], [null, "0"]]);
  await rows.nth(1).locator(".inv-act-edit").click();
  await codes.nth(1).selectOption({ label: "ALV255 (25,5 %)" });
  await codes.nth(2).selectOption("ALV0");
  await expect(error).toBeHidden();
  expect(await savedVat(4)).toEqual([[null, "25.5"], ["ALV255", "25.5"], ["ALV0", "0.0"]]);

  // A credit note has the code of its invoice.
  await rows.nth(0).locator(".inv-act-edit").click();
  await expect(error).toBeHidden();
  expect(await saved(5)).toEqual(["OSTO255"]);
  await page.evaluate(async () => {
    const s = window.__kirjaTest.snapshot;
    Object.assign(s.invoices[0].lines[0], { vat_code: null, vat_rate: "0" });
    await refreshSnapshotIfChanged({ force: true });
  });
  await rows.nth(0).locator(".inv-act-edit").click();
  await expect(codes.locator("option:checked")).toHaveText("ALV 0 %");
  await expect(error).toBeHidden();
  expect(await saved(6)).toEqual([null]);

  // A seller outside VAT gets no extra step.
  await page.evaluate(async () => {
    const s = window.__kirjaTest.snapshot;
    s.organization.vat_registered = false;
    s.invoices[1].lines = [{ ...s.invoices[1].lines[0], vat_code: null, vat_rate: "0" }];
    await refreshSnapshotIfChanged({ force: true });
  });
  await page.locator("#btn-new-invoice").click();
  await expect(codes).toHaveValue("VEROTON");
  await rows.nth(1).locator(".inv-act-edit").click();
  await expect(codes.locator("option:checked")).toHaveText("ALV 0 %");
  await expect(error).toBeHidden();
  expect(await saved(7)).toEqual([null]);
});

test("late interest is set per invoice and may be empty", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const setUp = (rate) => page.evaluate(async (rate) => {
    const s = window.__kirjaTest.snapshot;
    s.organization.default_late_interest_pct = rate;
    const base = {
      fiscal_year_id: s.active_fiscal_year_id, buyer_name: "Asiakas Oy", issue_date: "2026-02-01",
      due_date: "2026-02-15", payment_terms_days: 14, reference_number: "10016", total_gross: "10.00",
      status: "draft", lines: [{ description: "Työ", quantity: "1", unit_price_net: "10.00", account_code: "3000" }],
    };
    s.invoices = [
      { ...base, id: "inv-3", invoice_number: 1003, kind: "credit_note", credits_invoice_id: "inv-0" },
      { ...base, id: "inv-2", invoice_number: 1002, kind: "invoice", late_interest_pct: "11.5" },
      { ...base, id: "inv-1", invoice_number: 1001, kind: "invoice", late_interest_pct: null },
    ];
    await refreshSnapshotIfChanged({ force: true });
  }, rate);
  await setUp(null);
  await page.keyboard.press("F9");
  const interest = page.locator("#inv-interest");
  const rows = page.locator("#inv-list-body tr");
  const saved = async (n) => {
    await page.locator("#invoice-editor-card button[type=submit]").click();
    await expect.poll(async () => (await app.calls("save_invoice_draft")).length).toBe(n);
    return (await app.calls("save_invoice_draft"))[n - 1].args.req.late_interest_pct;
  };
  const fillNew = async () => {
    await page.locator("#btn-new-invoice").click();
    await page.locator("#inv-buyer-name").fill("Asiakas Oy");
    await page.locator(".inv-l-desc").fill("Työ");
    await page.locator(".inv-l-price").fill("10,00");
  };

  // Billing details don't suggest a rate.
  await page.locator("#btn-open-billing").click();
  await expect(page.locator("#bill-interest")).toHaveValue("");
  await page.locator("#bill-cancel").click();

  await fillNew();
  await expect(interest).toHaveValue("");
  expect(await saved(1)).toBeNull();
  await fillNew();
  await interest.fill("0");
  expect(await saved(2)).toBe("0");

  // A new invoice gets the organization's rate, and drafts keep their own.
  await setUp("9.5");
  await fillNew();
  await expect(interest).toHaveValue("9,5");
  expect(await saved(3)).toBe("9,5");
  await rows.nth(1).locator(".inv-act-edit").click();
  await expect(interest).toHaveValue("11,5");
  expect(await saved(4)).toBe("11,5");
  await rows.nth(2).locator(".inv-act-edit").click();
  await expect(page.locator("#inv-interest-note")).toBeVisible();
  expect(await saved(5)).toBeNull();
  await rows.nth(0).locator(".inv-act-edit").click();
  await expect(interest).toBeHidden();
  await expect(page.locator("#inv-interest-note")).toBeHidden();
  expect(await saved(6)).toBeNull();
});

test("default payment terms of 0 days are kept", async ({ app }) => {
  const { page } = app;
  const terms = page.locator("#bill-terms");
  await page.keyboard.press("F9");
  const saved = async (typed, n) => {
    await page.locator("#btn-open-billing").click();
    await terms.fill(typed);
    await page.locator("#billing-form button[type=submit]").click();
    await expect.poll(async () => (await app.calls("update_organization_billing")).length).toBe(n);
    return (await app.calls("update_organization_billing"))[n - 1].args.update.default_payment_terms_days;
  };
  expect(await saved("", 1)).toBe(14);
  expect(await saved("30", 2)).toBe(30);
  expect(await saved("0", 3)).toBe(0);

  await page.evaluate(async () => {
    window.__kirjaTest.snapshot.organization.default_payment_terms_days = 0;
    await refreshSnapshotIfChanged({ force: true });
  });
  await page.locator("#btn-open-billing").click();
  await expect(terms).toHaveValue("0");
  await page.locator("#bill-cancel").click();
  // A new invoice is due on the invoice date.
  await page.locator("#btn-new-invoice").click();
  await expect(page.locator("#inv-terms")).toHaveValue("0");
  const due = page.locator("#inv-due-date");
  await expect(due).toHaveValue(await page.locator("#inv-issue-date").inputValue());
});

test("old invalid billing details and customer IDs are named", async ({ app }) => {
  const { page } = app;
  const issues = page.locator("#bill-issues");
  const interest = page.locator("#bill-interest");
  const setUp = (org, issues) => page.evaluate(async ([org, issues]) => {
    const s = window.__kirjaTest.snapshot;
    Object.assign(s.organization, org);
    s.billing_issues = issues;
    s.contacts = [{ id: "c-1", name: "Asiakas Oy", business_id: "1234567-8", country: "FI" }];
    s.contact_issues = { "c-1": "Y-tunnuksen <b>'1234567-8'</b> tarkistusnumero on väärä." };
    await refreshSnapshotIfChanged({ force: true });
  }, [org, issues]);
  await page.keyboard.press("F9");

  await setUp({ bic: "??", default_late_interest_pct: "abc.d" }, ["BIC-koodi '??' ei kelpaa."]);
  await page.locator("#btn-open-billing").click();
  await expect(issues).toHaveText("BIC-koodi '??' ei kelpaa.");
  // Sent back as it was, so that the backend sees that it was not changed.
  await page.locator("#billing-form button[type=submit]").click();
  await expect.poll(async () => (await app.calls("update_organization_billing")).length).toBe(1);
  expect((await app.calls("update_organization_billing"))[0].args.update)
    .toMatchObject({ bic: "??", default_late_interest_pct: "abc.d" });
  await expect(page.locator("#toast")).toContainText("tallennettu. BIC-koodi '??' ei kelpaa.");

  await setUp({ bic: "NDEAFIHH", default_late_interest_pct: "10.5" }, []);
  await page.locator("#btn-open-billing").click();
  await expect(issues).toBeHidden();
  await expect(interest).toHaveValue("10,5");
  await page.locator("#bill-cancel").click();

  await page.locator("#btn-open-contacts").click();
  await expect(page.locator("#contacts-list-body")).toContainText("<b>'1234567-8'</b> tarkistusnumero");
});

for (const width of [1280, 960]) {
  test(`the invoice and customer forms fit in ${width} px`, async ({ app }) => {
    const { page, snapshot } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.setViewportSize({ width, height: 800 });
    await page.keyboard.press("F9");
    await page.locator("#btn-new-invoice").click();
    const overflow = (form) => page.locator(form).evaluate((el) => {
      const right = el.getBoundingClientRect().right;
      return [...el.querySelectorAll(".form-row input, .form-row select")]
        .filter((f) => f.getBoundingClientRect().right > right || f.getBoundingClientRect().width < 60)
        .map((f) => f.id);
    });
    expect(await overflow("#invoice-editor-card")).toEqual([]);
    await page.locator("#btn-open-contacts").click();
    expect(await overflow("#contact-add-form")).toEqual([]);
  });
}

for (const width of [1280, 960]) {
  test(`all invoice actions are reachable without scrolling in ${width} px`, async ({ app }) => {
    const { page, snapshot } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.setViewportSize({ width, height: 840 });
    await page.evaluate(async () => {
      const s = window.__kirjaTest.snapshot;
      const base = {
        kind: "invoice", buyer_name: "Pohjois-Pohjanmaan Rakennus- ja Kiinteistöpalvelut Oy Ab",
        fiscal_year_id: "other", issue_date: "2025-12-28", due_date: "2026-12-30",
        reference_number: "RF18539007547034000000001", virtual_barcode: "4".repeat(54), voucher_id: "v-1",
        total_gross: "12345.60", credited_gross: "1000.00", open_gross: "11345.60", lines: [],
      };
      s.fiscal_years.push({ ...s.fiscal_years[0], id: "other", name: "Tilikausi 2025" });
      s.invoices = [
        { ...base, id: "inv-5", invoice_number: 12005, status: "draft", credited_gross: "0.00" },
        { ...base, id: "inv-4", invoice_number: 12004, status: "issued" },
        { ...base, id: "inv-3", invoice_number: 12003, status: "issued", kind: "credit_note", virtual_barcode: null },
        { ...base, id: "inv-2", invoice_number: 12002, status: "paid", buyer_name: "Yhtiö".repeat(20), payment_voucher_id: "v-2" },
        { ...base, id: "inv-1", invoice_number: 12001, status: "credited" },
      ];
      s.receivables = { ...s.receivables, open_items: [{ invoice_id: "inv-4", days_overdue: 123, is_overdue: true }] };
      await refreshSnapshotIfChanged({ force: true });
    });
    await page.keyboard.press("F9");
    const rows = page.locator("#inv-list-body tr");
    await expect(rows).toHaveCount(5);
    // Also with what this computer may not have: a scroll bar of 15 px, and a mono font whose
    // characters are rounded up to whole pixels, as on Linux. 10 px are left for other fonts.
    await page.addStyleTag({ content: ".content { border-right: 25px solid transparent !important; }" });
    await page.locator(".inv-table-wrap").evaluate((wrap) => {
      const context = document.createElement("canvas").getContext("2d");
      for (const el of wrap.querySelectorAll("td, td *")) {
        const { font, fontFamily } = getComputedStyle(el);
        context.font = font;
        const char = context.measureText("0".repeat(100)).width / 100;
        const isMono = /^"?Spline Sans Mono/.test(fontFamily);
        el.style.letterSpacing = isMono ? `${Math.ceil(char - 0.01) - char}px` : "0";
      }
    });
    if (width === 1280) {
      expect(await page.locator(".inv-table-wrap").evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
    }
    // The point in the middle of a button belongs to it, so nothing covers or cuts it off.
    const hidden = (buttons) => buttons.evaluateAll((all) => all.filter((b) => {
      const { left, right, top, bottom } = b.getBoundingClientRect();
      return [left + 2, right - 2].some((x) => !b.contains(document.elementFromPoint(x, (top + bottom) / 2)));
    }).map((b) => b.textContent));
    const expected = [
      [["Viimeistele", "Muokkaa", "PDF", "⋯"], ["Vie verkkolasku (Finvoice XML)", "Kopioi virtuaaliviivakoodi", "Poista luonnos"]],
      [["Kirjaa maksu", "PDF", "⋯"], ["Vie verkkolasku (Finvoice XML)", "Kopioi virtuaaliviivakoodi", "Luo hyvityslasku"]],
      [["PDF", "⋯"], ["Vie verkkolasku (Finvoice XML)"]],
      [["PDF", "⋯"], ["Vie verkkolasku (Finvoice XML)", "Kopioi virtuaaliviivakoodi", "Luo hyvityslasku"]],
      [["PDF", "⋯"], ["Vie verkkolasku (Finvoice XML)", "Kopioi virtuaaliviivakoodi"]],
    ];
    for (const [n, [shown, inMenu]] of expected.entries()) {
      const row = rows.nth(n);
      await row.scrollIntoViewIfNeeded();
      const buttons = row.locator(".inv-actions-cell > button");
      await expect(buttons).toHaveText(shown);
      expect(await hidden(buttons)).toEqual([]);
      await row.locator(".inv-menu-toggle").click();
      const items = row.getByRole("menuitem");
      await expect(items).toHaveText(inMenu);
      expect(await hidden(items)).toEqual([]);
      await page.keyboard.press("Escape");
      await expect(items).toHaveCount(0);
    }
  });
}

test("the number on the Laskutus button and Avoimet leave out finalized credit notes", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const show = (rows) => page.evaluate(async (rows) => {
    window.__kirjaTest.snapshot.invoices = rows.map(([kind, status], n) => ({
      id: `inv-${n}`, invoice_number: 1001 + n, kind, status, buyer_name: "Asiakas Oy",
      issue_date: "2026-02-01", due_date: "2026-02-15", reference_number: "10016", total_gross: "10.00", lines: [],
    }));
    await refreshSnapshotIfChanged({ force: true });
  }, rows);
  await show([
    ["invoice", "draft"], ["credit_note", "draft"], ["invoice", "issued"],
    ["credit_note", "issued"], ["invoice", "paid"], ["invoice", "credited"],
  ]);
  await expect(page.locator("#invoices-badge")).toHaveText("3");
  await page.keyboard.press("F9");
  await page.locator('[data-inv-filter="issued"]').click();
  await expect(page.locator("#inv-list-body tr")).toHaveCount(1);
  await expect(page.locator("#inv-list-body tr")).toContainText("#1003");
  await show([["credit_note", "issued"]]);
  await expect(page.locator("#invoices-badge")).toBeHidden();
});

test("the invoice row menu works with the keyboard", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(async () => {
    const base = {
      kind: "invoice", status: "issued", buyer_name: "Asiakas Oy", issue_date: "2026-02-01", due_date: "2026-02-15",
      reference_number: "10016", virtual_barcode: "4".repeat(54), total_gross: "10.00", lines: [],
    };
    window.__kirjaTest.snapshot.invoices = [
      { ...base, id: "inv-2", invoice_number: 1002 },
      { ...base, id: "inv-1", invoice_number: 1001 },
    ];
    window.__kirjaTest.confirm = false;
    await refreshSnapshotIfChanged({ force: true });
  });
  await page.keyboard.press("F9");
  const toggles = page.locator(".inv-menu-toggle");
  const item = (name) => page.getByRole("menuitem", { name });
  await toggles.nth(0).focus();
  await page.keyboard.press("Enter");
  await expect(toggles.nth(0)).toHaveAttribute("aria-expanded", "true");
  await expect(item("Finvoice")).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(item("Luo hyvityslasku")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(item("Finvoice")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(item("Finvoice")).toHaveCount(0);
  await expect(toggles.nth(0)).toBeFocused();

  // One menu at a time, and a click elsewhere closes it.
  await toggles.nth(0).click();
  await toggles.nth(1).click();
  await expect(page.getByRole("menu")).toHaveCount(1);
  await page.locator("#inv-list-summary").click();
  await expect(page.getByRole("menu")).toHaveCount(0);

  await toggles.nth(1).click();
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await app.calls("ask_confirm")).length).toBe(1);
  const [{ args }] = await app.calls("ask_confirm");
  expect(args.message).toContain("#1001");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(toggles.nth(1)).toBeFocused();
});

test("a partly credited invoice shows and pays what is open", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(async () => {
    const base = {
      kind: "invoice", buyer_name: "Asiakas Oy", issue_date: "2026-02-01", due_date: "2026-02-15",
      reference_number: "10016", total_gross: "376.50", receivable_account_code: "1701", lines: [],
    };
    window.__kirjaTest.snapshot.invoices = [
      { ...base, id: "inv-3", invoice_number: 1003, status: "paid", credited_gross: "62.75", open_gross: "0.00", is_paid_twice: true },
      { ...base, id: "inv-2", invoice_number: 1002, status: "issued", credited_gross: "0.00", open_gross: "376.50" },
      { ...base, id: "inv-1", invoice_number: 1001, status: "issued", credited_gross: "62.75", open_gross: "313.75" },
    ];
    const payments = ["v-1", "v-2", "v-3"].map((voucher_id) => ({ voucher_id, paid_at: "2026-02-10", is_cancelled: false }));
    payments[0].is_cancelled = true;
    window.__kirjaTest.snapshot.invoices[0].payments = payments;
    window.__kirjaTest.snapshot.invoices[1].payments = payments.slice(0, 1);
    await refreshSnapshotIfChanged({ force: true });
  });
  await page.keyboard.press("F9");
  const rows = page.locator("#inv-list-body tr");
  await expect(rows.nth(0).locator(".inv-credited")).toHaveText("hyvitetty 62,75 €");
  await expect(rows.nth(1).locator(".inv-credited")).toHaveCount(0);
  await expect(rows.nth(0)).toContainText("Maksettu 2 kertaa");
  await expect(rows.nth(1)).not.toContainText("kertaa");
  await expect(rows.nth(2).locator(".inv-credited")).toHaveText("avoinna 313,75 €");
  await rows.nth(2).locator(".inv-act-paid").click();
  await expect(page.locator("#pay-inv-desc")).toContainText(
    "313,75 € (laskun summa 376,50 €, hyvitetty 62,75 €)"
  );
  await page.locator("#pay-invoice-form button[type=submit]").click();
  await expect.poll(async () => (await app.calls("record_invoice_payment_cmd")).length).toBe(1);
  const [{ args }] = await app.calls("record_invoice_payment_cmd");
  expect(args.expectedOpen).toBe("313.75");

  // A refusal is shown in the dialog, and is gone when the dialog is opened again.
  await page.evaluate(() => (window.__kirjaTest.failPayment = "Laskun #1001 <b>myyntitosite</b> on peruttu."));
  await page.locator("#pay-invoice-form button[type=submit]").click();
  await expect(page.locator("#pay-inv-error")).toHaveText("Laskun #1001 <b>myyntitosite</b> on peruttu.");
  await page.locator("#pay-inv-cancel").click();
  await rows.nth(2).locator(".inv-act-paid").click();
  await expect(page.locator("#pay-inv-error")).toBeHidden();

  // An invalid date is refused in the dialog too, before anything is sent.
  const sent = (await app.calls("record_invoice_payment_cmd")).length;
  const validDate = await page.locator("#pay-inv-date").inputValue();
  await page.locator("#pay-inv-date").fill("32.1.2026");
  await page.locator("#pay-invoice-form button[type=submit]").click();
  await expect(page.locator("#pay-inv-error")).toHaveText("Tarkista maksupäivä (pp.kk.vvvv).");
  await expect(page.locator("#pay-inv-date")).toBeFocused();
  expect((await app.calls("record_invoice_payment_cmd")).length).toBe(sent);
  await page.locator("#pay-inv-date").fill(validDate);

  // So is a missing bank account, which would otherwise be 1910 without a word.
  for (const blank of ["", " "]) {
    await page.locator("#pay-inv-bank").fill(blank);
    await page.locator("#pay-invoice-form button[type=submit]").click();
    await expect(page.locator("#pay-inv-error")).toHaveText("Pankkitili puuttuu.");
    await expect(page.locator("#pay-inv-bank")).toBeFocused();
  }
  expect((await app.calls("record_invoice_payment_cmd")).length).toBe(sent);
  // Without a voucher no account is needed.
  await page.locator("#pay-inv-create-voucher").uncheck();
  await page.evaluate(() => (window.__kirjaTest.failPayment = "Ilman tositetta."));
  await page.locator("#pay-invoice-form button[type=submit]").click();
  await expect(page.locator("#pay-inv-error")).toHaveText("Ilman tositetta.");
  const { args: unbooked } = (await app.calls("record_invoice_payment_cmd")).at(-1);
  expect([unbooked.createVoucher, unbooked.bankAccount]).toEqual([false, null]);
  await page.evaluate(() => (window.__kirjaTest.failPayment = "Toinen syy."));
  await page.locator("#pay-inv-date").fill(validDate);
  await page.locator("#pay-invoice-form button[type=submit]").click();
  await expect(page.locator("#pay-inv-error")).toHaveText("Toinen syy.");
});

test("a partly paid invoice shows and pays what is open", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(async () => {
    const base = {
      kind: "invoice", buyer_name: "Asiakas Oy", issue_date: "2026-02-01", due_date: "2026-02-15",
      reference_number: "10016", total_gross: "251.00", credited_gross: "0.00",
      receivable_account_code: "1701", lines: [],
    };
    const part = { voucher_id: "v-1", paid_at: "2026-02-10", amount: "100.00", is_cancelled: false };
    window.__kirjaTest.snapshot.invoices = [
      // The first part was reversed after the rest was paid, and was then paid again.
      { ...base, id: "inv-2", invoice_number: 1002, status: "paid", partially_paid_gross: "0.00", open_gross: "0.00",
        partial_payments: [{ ...part, is_cancelled: true }],
        payments: ["v-2", "v-3"].map((voucher_id) => ({ voucher_id, paid_at: "2026-02-12", is_cancelled: false })) },
      { ...base, id: "inv-1", invoice_number: 1001, status: "issued", partially_paid_gross: "100.00",
        open_gross: "151.00", partial_payments: [part], payments: [] },
      // The only part was reversed after the rest was paid.
      { ...base, id: "inv-3", invoice_number: 1003, status: "issued", partially_paid_gross: "0.00", open_gross: "100.00",
        partial_payments: [{ ...part, is_cancelled: true }],
        payments: [{ voucher_id: "v-4", paid_at: "2026-02-12", is_cancelled: false }] },
      { ...base, id: "inv-4", invoice_number: 1004, status: "issued", partially_paid_gross: "0.00", open_gross: "251.00",
        partial_payments: [], payments: [] },
    ];
    await refreshSnapshotIfChanged({ force: true });
  });
  await page.keyboard.press("F9");
  const rows = page.locator("#inv-list-body tr");
  await expect(rows.nth(0)).not.toContainText("kertaa");
  await expect(rows.nth(1).locator(".inv-credited")).toHaveText("avoinna 151,00 €");
  await expect(rows.nth(2).locator(".inv-credited")).toHaveText("avoinna 100,00 €");
  await expect(rows.nth(3)).not.toContainText("avoinna");
  await rows.nth(1).locator(".inv-act-paid").click();
  await expect(page.locator("#pay-inv-desc")).toContainText("151,00 € (laskun summa 251,00 €, maksettu 100,00 €)");
  await page.locator("#pay-invoice-form button[type=submit]").click();
  await expect.poll(async () => (await app.calls("record_invoice_payment_cmd")).length).toBe(1);
  const [{ args }] = await app.calls("record_invoice_payment_cmd");
  expect(args.expectedOpen).toBe("151.00");
});

test("open invoices of another year are labelled and paid today", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const today = await page.evaluate(async () => {
    const s = window.__kirjaTest.snapshot;
    const own = s.fiscal_years[0];
    // The active year has ended, and today is in another open year.
    const today = todayIsoDate();
    Object.assign(own, { name: "Tilikausi 2020", start_date: "2020-01-01", end_date: "2020-12-31" });
    s.fiscal_years.push({ ...own, id: "fy-new", name: "2021 <b>", start_date: "2021-01-01", end_date: "2099-12-31" });
    const base = {
      kind: "invoice", status: "issued", buyer_name: "Asiakas Oy", issue_date: "2020-12-15",
      due_date: "2020-12-29", reference_number: "10016", total_gross: "10.00", open_gross: "10.00",
      credited_gross: "0.00", receivable_account_code: "1701", lines: [],
    };
    s.invoices = [
      { ...base, id: "inv-2", invoice_number: 1002, fiscal_year_id: "fy-new" },
      { ...base, id: "inv-1", invoice_number: 1001, fiscal_year_id: own.id },
    ];
    s.receivables = {
      ...s.receivables, open_count: 2, total_open_gross: "20.00",
      open_items: s.invoices.map((i) => ({ invoice_id: i.id, days_overdue: 3, is_overdue: true })),
    };
    await refreshSnapshotIfChanged({ force: true });
    return today;
  });
  await page.keyboard.press("F9");
  const rows = page.locator("#inv-list-body tr");
  await expect(rows.nth(0).locator(".inv-year")).toHaveText("Tilikausi 2021 <b>");
  await expect(rows.nth(1).locator(".inv-year")).toHaveCount(0);
  await expect(page.locator("#rec-open-count")).toHaveText("2 avointa laskua, joista 1 muilta tilikausilta");
  await expect(page.locator("#rec-paid-count")).toHaveText("0 maksettua laskua · Tilikausi 2020");
  await page.locator('[data-inv-filter="overdue"]').click();
  await expect(rows).toHaveCount(2);
  for (const n of [0, 1]) {
    await rows.nth(n).locator(".inv-act-paid").click();
    await page.locator("#pay-invoice-form button[type=submit]").click();
    await expect.poll(async () => (await app.calls("record_invoice_payment_cmd")).length).toBe(n + 1);
    await page.evaluate(() => document.getElementById("pay-invoice-dialog").close());
  }
  const calls = await app.calls("record_invoice_payment_cmd");
  expect(calls.map((c) => c.args.invoiceId)).toEqual(["inv-2", "inv-1"]);
  for (const { args } of calls) expect(args.paidAt).toBe(today);
});

test.describe("deleting a draft", () => {
  // The draft in the fixture gets two receipts, and an invoice draft is added.
  const start = async ({ page, snapshot }, view = "F8") => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.evaluate(async () => {
      const s = window.__kirjaTest.snapshot;
      const receipt = (id) => ({ id, filename: `${id}.pdf`, mime_type: "application/pdf", byte_size: 9 });
      s.staged_voucher_receipts[s.staged_vouchers[0].draft.id] = [receipt("kuitti-1"), receipt("kuitti-2")];
      s.invoices = [{
        id: "inv-1", invoice_number: 1001, kind: "invoice", status: "draft", buyer_name: "Asiakas Oy",
        issue_date: "2026-02-01", due_date: "2026-02-15", reference_number: "10016",
        total_gross: "10.00", lines: [],
      }];
      s.contacts = [{ id: "c-1", name: "Asiakas <b>Oy</b>" }, { id: "c-2", name: "Toinen Oy" }];
      await refreshSnapshotIfChanged({ force: true });
    });
    await page.keyboard.press(view === "contacts" ? "F9" : view);
    if (view === "contacts") await page.locator("#btn-open-contacts").click();
  };
  const holdConfirm = (page) =>
    page.evaluate(() => {
      window.__kirjaTest.beforeConfirm = () => new Promise((r) => (window.__answer = r));
    });

  test("deleting the contact being edited empties the form", async ({ app }) => {
    const { page, snapshot } = app;
    await start(app, "contacts");
    await page.locator(".ct-edit-btn").first().click();
    await page.locator(".ct-del-btn").first().click();
    await expect(page.locator("#toast")).toHaveText("Asiakas 'Asiakas <b>Oy</b>' poistettu.");
    const [{ args: question }] = await app.calls("ask_confirm");
    expect(question.message).toContain("asiakas 'Asiakas <b>Oy</b>'?");
    expect((await app.calls("delete_contact")).map((c) => c.args)).toEqual([
      { ledgerPath: snapshot.file_path, contactId: "c-1" },
    ]);
    await expect(page.locator("#ct-name")).toHaveValue("");
    await expect(page.locator("#contacts-list-body tr")).toHaveCount(1);
    await expect(page.locator("#contacts-list-body")).toContainText("Toinen Oy");
  });

  test("the question names the draft and what is deleted with it", async ({ app }) => {
    const { page, snapshot } = app;
    await start(app);
    await holdConfirm(page);
    const button = page.locator(".btn-delete-draft");
    await button.click();
    await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
    const [{ args: question }] = await app.calls("ask_confirm");
    expect(question.message).toContain("puhelinlasku' (20.02.2026)?");
    expect(question.message).toContain("2 kuittia ja huomio");
    expect(question.message).not.toContain("F2");
    expect(await app.calls("delete_staged_voucher")).toHaveLength(0);

    // A second click does nothing while the question is open.
    await button.click();
    await page.evaluate(() => window.__answer());
    await expect(page.locator("#toast")).toHaveText("Luonnos poistettu.");
    await expect(button).toHaveCount(0);
    expect(await app.calls("ask_confirm")).toHaveLength(1);
    const deletions = await app.calls("delete_staged_voucher");
    expect(deletions.map((c) => c.args)).toEqual([{
      ledgerPath: snapshot.file_path,
      stagedVoucherId: snapshot.staged_vouchers[0].draft.id,
      draftVersion: snapshot.staged_vouchers[0].draft.updated_at,
    }]);
  });

  test("a long description is cut, and nothing else is mentioned", async ({ app }) => {
    const { page } = app;
    await start(app);
    await page.evaluate(async () => {
      const s = window.__kirjaTest.snapshot;
      const { draft } = s.staged_vouchers[0];
      Object.assign(draft, { description: `a\n\n${"😀".repeat(100)}`, notes: null });
      s.staged_voucher_receipts = {};
      await refreshSnapshotIfChanged();
    });
    await page.locator(".btn-delete-draft").click();
    await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
    const [{ args }] = await app.calls("ask_confirm");
    expect(args.message).toBe(
      `Poistetaanko luonnos 'a ${"😀".repeat(78)}…' (20.02.2026)? Toimintoa ei voi perua.`,
    );
  });

  test("deleting the voucher draft of an invoice tells what follows", async ({ app }) => {
    const { page } = app;
    await start(app);
    await page.evaluate(async () => {
      window.__kirjaTest.snapshot.staged_vouchers[0].draft.source = "invoice";
      await refreshSnapshotIfChanged();
    });
    await page.locator(".btn-delete-draft").click();
    await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
    const [{ args }] = await app.calls("ask_confirm");
    expect(args.message).toContain("eikä kirja tee sitä uudelleen");
  });

  test("deleting the draft open in the entry form empties the form", async ({ app }) => {
    const { page } = app;
    await start(app);
    await page.locator(".btn-edit-draft").click();
    await expect(page.locator("#editing-draft-banner")).toBeVisible();
    await page.keyboard.press("F8");
    await page.locator(".btn-delete-draft").click();
    await expect(page.locator("#toast")).toHaveText("Luonnos poistettu.");
    const [{ args }] = await app.calls("ask_confirm");
    expect(args.message).toContain("auki Tositesyötössä (F2)");
    await page.keyboard.press("F2");
    await expect(page.locator("#editing-draft-banner")).toBeHidden();
    await expect(page.locator("#v-desc")).toHaveValue("");
    await expect(page.locator("#v-lines-body .line-account").first()).toHaveValue("");
    await expect(page.locator("#btn-save-draft")).toHaveText("Tallenna luonnoksena");
  });

  test("deleting another draft keeps what is typed in the entry form", async ({ app }) => {
    const { page } = app;
    await start(app, "F2");
    await page.locator("#v-desc").fill("Uusi tosite");
    await page.locator("#v-lines-body .line-account").first().fill("4000");
    await page.keyboard.press("F8");
    await page.locator(".btn-delete-draft").click();
    await expect(page.locator("#toast")).toHaveText("Luonnos poistettu.");
    await expect(page.locator(".btn-delete-draft")).toHaveCount(0);
    await expect(page.locator("#v-desc")).toHaveValue("Uusi tosite");
    await expect(page.locator("#v-lines-body .line-account").first()).toHaveValue("4000");
  });

  test("removing a receipt from a draft names the receipt", async ({ app }) => {
    const { page } = app;
    await start(app);
    await page.locator(".btn-delete-staged-receipt").nth(1).click();
    await expect(page.locator("#toast")).toHaveText("Kuitti poistettu luonnoksesta.");
    const [{ args }] = await app.calls("ask_confirm");
    expect(args.message).toContain("kuitti 'kuitti-2.pdf' luonnoksesta 'MCP-luonnos");
    await expect(page.locator(".btn-delete-staged-receipt")).toHaveCount(1);
    await expect(page.locator(".receipt-row")).toContainText("kuitti-1.pdf");
  });

  test("deleting the invoice draft being edited closes its editor", async ({ app }) => {
    const { page } = app;
    await start(app, "F9");
    await page.locator(".inv-act-edit").click();
    await expect(page.locator("#invoice-editor-card")).toBeVisible();
    await page.locator(".inv-menu-toggle").click();
    await page.locator(".inv-act-delete").click();
    await expect(page.locator("#toast")).toHaveText("Laskuluonnos #1001 poistettu.");
    await expect(page.locator("#invoice-editor-card")).toBeHidden();
    await expect(page.locator(".inv-act-delete")).toHaveCount(0);
  });

  const press = async (page, button) => {
    // In the invoice list, deleting is in the menu of the row.
    if (button === ".inv-act-delete") await page.locator(".inv-menu-toggle").first().click();
    await page.locator(button).first().click();
  };

  for (const [view, button, command] of [
    ["F8", ".btn-delete-draft", "delete_staged_voucher"],
    ["F8", ".btn-delete-staged-receipt", "delete_staged_receipt"],
    ["F9", ".inv-act-delete", "delete_invoice_draft"],
    ["contacts", ".ct-del-btn", "delete_contact"],
  ]) {
    test(`${command} is not called when cancelled`, async ({ app }) => {
      const { page } = app;
      await start(app, view);
      await page.evaluate(() => (window.__kirjaTest.confirm = false));
      // Asking again works, so the first question has been handled.
      await expect.poll(async () => {
        await press(page, button);
        return (await app.calls("ask_confirm")).length;
      }).toBeGreaterThan(1);
      expect(await app.calls(command)).toHaveLength(0);
    });

    test(`${command} deletes nothing from a ledger opened during the question`, async ({ app }) => {
      const { page, snapshot } = app;
      await start(app, view);
      await holdConfirm(page);
      await press(page, button);
      await expect.poll(() => app.calls("ask_confirm")).toHaveLength(1);
      await page.evaluate(async () => {
        const t = window.__kirjaTest;
        const path = "/muu/kopio.kirja";
        t.snapshot = { ...structuredClone(t.snapshot), file_path: path };
        // An open dialog makes the switch ask a question of its own, which is not held.
        const answer = window.__answer;
        t.beforeConfirm = null;
        await switchLedger(path);
        answer();
      });
      await expect(page.locator("#toast")).toContainText("Kirjanpito vaihtui");
      const [{ args }] = await app.calls(command);
      expect(args.ledgerPath).toBe(snapshot.file_path);
      // Opening a ledger closes the contacts dialog.
      if (view === "contacts") await page.locator("#btn-open-contacts").click();
      await expect(page.locator(button)).not.toHaveCount(0);
    });
  }
});

test.describe("accounts from earlier vouchers", () => {
  const event = (row_number, more) => ({
    row_number, transaction_label: "Elisa Oyj", direction: "DBIT", entry_date: "2026-02-12",
    gross_amount: "12.55", vat_rate: "0", source_account: "1910", target_account: "2990",
    description: "Elisa Oyj", ...more,
  });
  const suggestion = {
    vat_rate: "25.5", vat_code: "OSTO255", vat_account: "1763", target_account: "4000",
    history_voucher: { voucher: "MU-0012", entry_date: "2026-01-10", description: "Elisa <b>1</b>" },
  };
  test.use({
    backend: {
      pickedFile: "/tmp/tiliote.csv",
      csvInspection: {
        delimiter: ";", encoding: "UTF-8", has_header: true, headers: ["Pvm", "Summa"],
        sample_rows: [["12.02.2026", "-12,55"]], total_rows: 3,
        suggested_mapping: { date_column: 0, amount_column: 1 },
      },
      csvPreview: {
        events: [event(1, suggestion), event(2, suggestion), event(3)],
        skipped_rows: [], matched_invoice_count: 0, matched_payroll_count: 0,
        history_suggestion_count: 2, open_account_count: 1,
      },
    },
  });

  test("names the voucher until the account is changed", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F6");
    await page.locator("#btn-browse-csv").click();
    await page.locator("#btn-csv-preview").click();

    const rows = page.locator("#csv-events-tbody tr.csv-event-row");
    const pill = (i) => rows.nth(i).locator(".csv-history-pill");
    await expect(pill(0)).toHaveText("Kuten MU-0012");
    await expect(pill(0)).toHaveAttribute("title", /10\.01\.2026.*Elisa <b>1<\/b>/);
    await expect(pill(2)).toHaveCount(0);
    await expect(page.locator("#csv-staging-summary")).toHaveText("3 tapahtumaa valmiina · 1 tilillä 2990");
    await expect(page.getByText("Tili puuttuu vielä 1 tapahtumalta.")).toBeVisible();

    await rows.nth(1).locator(".csv-ev-target").fill("4100");
    await expect(pill(1)).toBeHidden();
    await expect(pill(0)).toBeVisible();
    await page.locator("#btn-csv-commit").click();
    await expect.poll(async () => (await app.calls("commit_csv_events")).length).toBe(1);
    const [{ args }] = await app.calls("commit_csv_events");
    expect(args.req.events.map((e) => [e.target_account, e.vat_rate, e.vat_code])).toEqual([
      ["4000", "25,5", "OSTO255"],
      ["4100", "25,5", null],
      ["2990", "0", null],
    ]);
  });
});

test.describe("payroll payments in a CSV statement", () => {
  const match = {
    voucher_id: "v-1",
    voucher_number: "MU-0001",
    lines: [
      { account_code: "2921", amount: "400.00", description: null },
      { account_code: "2922", amount: "38.20", description: null },
    ],
  };
  const event = (row_number, matched_payroll) => ({
    row_number,
    transaction_label: "Verohallinto",
    direction: "DBIT",
    entry_date: "2026-02-12",
    gross_amount: "438.20",
    vat_rate: "0",
    source_account: "1910",
    target_account: "2921",
    description: "Vero",
    match_note: "Täsmäytetty",
    matched_payroll,
  });
  test.use({
    backend: {
      pickedFile: "/tmp/tiliote.csv",
      csvInspection: {
        delimiter: ";",
        encoding: "UTF-8",
        has_header: true,
        headers: ["Pvm", "Summa"],
        sample_rows: [["12.02.2026", "-438,20"]],
        total_rows: 2,
        suggested_mapping: { date_column: 0, amount_column: 1 },
      },
      csvPreview: {
        events: [event(1, match), event(2, match)],
        skipped_rows: [],
        matched_invoice_count: 0,
        matched_payroll_count: 2,
      },
    },
  });

  test("shows both accounts and drops the match when the row is edited", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F6");
    await page.locator("#btn-browse-csv").click();
    await page.locator("#btn-csv-preview").click();

    const rows = page.locator("#csv-events-tbody tr");
    await expect(rows.nth(0).locator(".csv-payroll-pill")).toHaveText("Palkka MU-0001");
    await expect(rows.nth(0).locator(".csv-ev-target")).toHaveValue("2921 + 2922");
    await rows.nth(1).locator(".csv-ev-amount").fill("400,00");
    await expect(rows.nth(1).locator(".csv-payroll-pill")).toHaveCount(0);
    await expect(rows.nth(1).locator(".csv-ev-target")).toHaveValue("2921");
    await page.locator("#btn-csv-commit").click();

    await expect.poll(async () => (await app.calls("commit_csv_events")).length).toBe(1);
    const [{ args }] = await app.calls("commit_csv_events");
    expect(args.req.events.map((e) => [e.target_account, e.matched_payroll])).toEqual([
      ["2921", match],
      ["2921", null],
    ]);
  });

  const openReview = async (app) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F6");
    await page.locator("#btn-browse-csv").click();
    await page.locator("#btn-csv-preview").click();
    const row = page.locator("#csv-events-tbody > .csv-event-row").first();
    const editor = page.locator("#csv-events-tbody > .csv-editor-row");
    await row.locator(".csv-ev-lines").click();
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(3);
    return { page, row, editor, line: (n) => editor.locator("tr[data-lidx]").nth(n) };
  };

  test("debit and credit lines can be edited and added", async ({ app }) => {
    const { page, row, editor, line } = await openReview(app);
    // Opening the editor changes nothing
    await expect(page.locator("#csv-staging-summary")).toHaveText("2 tapahtumaa valmiina");
    await expect(row.locator(".csv-payroll-pill")).toBeVisible();
    await expect(line(1).locator(".led-acc")).toHaveValue("2922");

    await line(0).locator(".led-debit").fill("390,00");
    await expect(editor.locator(".balance-pill")).toHaveText("Erotus -10,00 €");
    await expect(row.locator(".csv-payroll-pill")).toBeHidden();
    await expect(row.locator(".csv-ev-target")).toBeDisabled();

    // An unbalanced voucher is not sent
    await page.locator("#btn-csv-commit").click();
    await expect(page.locator("#toast")).toContainText("Rivi 1: Erotus -10,00 €");
    expect(await app.calls("commit_csv_events")).toHaveLength(0);

    // The F2 shortcuts work on these lines and leave the F2 form alone
    await line(0).locator(".led-acc").focus();
    await page.keyboard.press("Alt+n");
    await expect(line(3).locator(".led-acc")).toBeFocused();
    await page.keyboard.press("Alt+b");
    await expect(line(3).locator(".led-debit")).toHaveValue("10,00");
    // Also as a Mac sends them
    await line(3).locator(".led-debit").fill("");
    await pressKey(page, { key: "Dead", code: "KeyN", altKey: true });
    await expect(line(4).locator(".led-acc")).toBeFocused();
    await line(4).locator(".led-del").click();
    await line(3).locator(".led-acc").focus();
    await pressKey(page, { key: "›", code: "KeyB", altKey: true });
    await expect(line(3).locator(".led-debit")).toHaveValue("10,00");
    await expect(page.locator("#v-lines-body tr")).toHaveCount(2);
    await line(3).locator(".led-acc").fill("1910");
    await expect(editor.locator(".balance-pill")).toHaveText("Debet ja kredit täsmäävät");
    // An amount is on one side only
    await line(3).locator(".led-credit").fill("10,00");
    await expect(line(3).locator(".led-debit")).toHaveValue("");
    await line(3).locator(".led-debit").fill("10,00");
    // An empty line is ignored
    await editor.locator(".led-add").click();

    // Edited lines are kept while the editor is closed
    await row.locator(".csv-ev-lines").click();
    await expect(editor).toHaveCount(0);
    await expect(row.locator(".csv-ev-lines")).toHaveText("Muokkaa (5)");
    await page.locator("#btn-csv-commit").click();
    await expect.poll(async () => (await app.calls("commit_csv_events")).length).toBe(1);
    const [{ args }] = await app.calls("commit_csv_events");
    const [first, second] = args.req.events;
    expect(first.matched_payroll).toBeNull();
    expect(first.lines.map((l) => [l.account_code, l.side, l.amount])).toEqual([
      ["2921", "debit", "390,00"],
      ["2922", "debit", "38,20"],
      ["1910", "credit", "438,20"],
      ["1910", "debit", "10,00"],
    ]);
    expect([second.matched_payroll, second.lines]).toEqual([match, null]);
  });

  test("line edits can be undone, which restores the match", async ({ app }) => {
    const { row, editor, line } = await openReview(app);
    await line(1).locator(".led-del").click();
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(2);
    await expect(line(1).locator(".led-acc")).toBeFocused();
    await editor.locator(".csv-lines-reset").click();
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(3);
    await expect(row.locator(".csv-payroll-pill")).toBeVisible();
    await expect(row.locator(".csv-ev-target")).toHaveValue("2921 + 2922");
    await expect(row.locator(".csv-ev-target")).toBeEnabled();
  });

  test("a field changed while the lines load is not lost", async ({ app }) => {
    const { page, row, editor, line } = await openReview(app);
    await row.locator(".csv-ev-lines").click();
    await expect(editor).toHaveCount(0);
    // Hold back the first answer until the amount has been changed
    await page.evaluate(() => {
      window.__kirjaTest.beforeCsvLines = (event) =>
        event.gross_amount === "438,20" ? new Promise((r) => (window.__release = r)) : null;
    });
    await row.locator(".csv-ev-lines").click();
    await row.locator(".csv-ev-amount").fill("200,00");
    await row.locator(".csv-ev-amount").blur();
    await expect(line(1).locator(".led-credit")).toHaveValue("200,00");
    await page.evaluate(() => window.__release());
    await expect(line(1).locator(".led-credit")).toHaveValue("200,00");
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(2);
  });

  test("changing the date while the lines load drops the payroll split", async ({ app }) => {
    const { page, row, editor, line } = await openReview(app);
    await row.locator(".csv-ev-lines").click();
    await expect(editor).toHaveCount(0);
    await page.evaluate(() => {
      window.__kirjaTest.beforeCsvLines = (event) =>
        event.matched_payroll ? new Promise((r) => (window.__release = r)) : null;
    });
    await row.locator(".csv-ev-lines").click();
    // Not blurred: only the input event is fired
    await row.locator(".csv-ev-date").fill("1.1.2026");
    await expect(row.locator(".csv-payroll-pill")).toHaveCount(0);
    await page.evaluate(() => window.__release());
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(2);
    await expect(line(0).locator(".led-acc")).toHaveValue(/^2921/);
  });

  test("changing the payment date drops the match, also after a line edit", async ({ app }) => {
    const { row, editor, line } = await openReview(app);
    await line(0).locator(".led-desc").fill("Vero");
    await row.locator(".csv-ev-date").fill("1.1.2026");
    await row.locator(".csv-ev-date").blur();
    await expect(row.locator(".csv-payroll-pill")).toHaveCount(0);
    await expect(line(0).locator(".led-desc")).toHaveValue("Vero");
    await editor.locator(".csv-lines-reset").click();
    await expect(row.locator(".csv-ev-target")).toHaveValue("2921");
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(2);
  });

  test.describe("that may already be booked", () => {
    const duplicate = {
      index: 0, date: "2026-02-12", amount: "-438.20", text: "Vero <b>x</b>",
      voucher_id: "v-9", voucher: "MU-0004 (12.2.2026)", voucher_description: "<i>Verot</i>",
    };
    const marked = { ...event(1, null), match_note: null, statement_text: "Vero <b>x</b>", possible_duplicate: duplicate };
    test.use({
      backend: {
        pickedFile: "/tmp/tiliote.csv",
        duplicates: [duplicate],
        csvInspection: {
          delimiter: ";", encoding: "UTF-8", has_header: true, headers: ["Pvm", "Summa"],
          sample_rows: [["12.02.2026", "-438,20"]], total_rows: 2,
          suggested_mapping: { date_column: 0, amount_column: 1 },
        },
        csvPreview: {
          events: [marked, { ...event(2, null), match_note: null }],
          skipped_rows: [], matched_invoice_count: 0, matched_payroll_count: 0, possible_duplicate_count: 1,
        },
      },
    });
    const preview = async ({ page, snapshot }) => {
      await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
      await page.keyboard.press("F6");
      await page.locator("#btn-browse-csv").click();
      await page.locator("#btn-csv-preview").click();
      await expect(page.locator(".csv-event-row")).toHaveCount(2);
    };
    const dialog = (page) => page.locator("#duplicates-dialog");

    test("are marked in the table until the row is changed", async ({ app }) => {
      const { page } = app;
      await preview(app);
      const pill = page.locator(".csv-duplicate-pill");
      await expect(pill).toHaveText("Ehkä jo kirjattu: MU-0004 (12.2.2026)");
      await expect(pill).toHaveAttribute("title", "<i>Verot</i>");
      await expect(page.locator("#csv-duplicate-notice")).toContainText("1 tapahtumaa on ehkä jo kirjattu");
      await page.locator(".csv-ev-amount").first().fill("400,00");
      await expect(pill).toBeHidden();
      await expect(page.locator("#csv-duplicate-notice")).toBeHidden();
      // The same date and amount, however they are written, are still the marked transaction.
      await page.locator(".csv-ev-amount").first().fill("438.2");
      await expect(pill).toBeVisible();
      await expect(page.locator("#csv-duplicate-notice")).toBeVisible();
      await page.locator(".csv-ev-date").first().fill("12.2.2026");
      await expect(pill).toBeVisible();
      await page.locator(".csv-ev-date").first().fill("13.2.2026");
      await expect(pill).toBeHidden();
    });

    test("tell the backend which marks are still about their rows", async ({ app }) => {
      const { page, snapshot } = app;
      await preview(app);
      const seen = async () => {
        const before = (await app.calls("commit_csv_events")).length;
        await page.locator("#btn-csv-commit").click();
        await expect(dialog(page)).toBeVisible();
        await page.keyboard.press("Escape");
        const { action, seen, ledger_path } = (await app.calls("commit_csv_events"))[before].args.req.duplicate_choice;
        expect([action, ledger_path]).toEqual(["ask", snapshot.file_path]);
        return seen;
      };
      expect(await seen()).toEqual([duplicate]);
      // Another reference, date or bank account can be another payment.
      for (const [field, value] of [[".csv-ev-ref", "1234561"], [".csv-ev-date", "13.2.2026"], [".csv-ev-source", "1920"]]) {
        const input = page.locator(field).first();
        const original = await input.inputValue();
        await input.fill(value);
        expect(await seen()).toEqual([]);
        // It was still left out of the matching.
        const last = (await app.calls("commit_csv_events")).at(-1);
        expect(last.args.req.duplicate_choice.left_out).toEqual([duplicate.index]);
        await input.fill(original);
        expect(await seen()).toEqual([duplicate]);
      }
    });

    for (const [button, action, toast] of [
      ["#duplicates-skip", "skip", "Kirjattiin 1 tiliotetapahtumaa · 1 ohitettiin"],
      ["#duplicates-book", "book", "Kirjattiin 2 tiliotetapahtumaa."],
    ]) {
      test(`are booked only after the choice '${action}'`, async ({ app }) => {
        const { page, snapshot } = app;
        await preview(app);
        await page.locator("#btn-csv-commit").click();
        await expect(dialog(page)).toBeVisible();
        await expect(dialog(page)).toContainText("Vero <b>x</b> · −438,20 €");
        await expect(dialog(page)).toContainText("Tosite MU-0004 (12.2.2026): <i>Verot</i>");
        await page.locator(button).click();
        await expect(page.locator("#toast")).toContainText(toast);
        const [first, second] = (await app.calls("commit_csv_events")).map((c) => c.args.req);
        expect(first.duplicate_choice).toEqual({
          ledger_path: snapshot.file_path, action: "ask", seen: [duplicate], left_out: [duplicate.index],
        });
        expect(first.bank_account).toBe("1910");
        expect(first.events[0].statement_text).toBe("Vero <b>x</b>");
        expect(second.duplicate_choice).toEqual({
          ledger_path: snapshot.file_path, action, seen: [duplicate], left_out: [duplicate.index],
        });
        expect(second.events).toEqual(first.events);
        await expect(page.locator("#csv-staging-section")).toBeHidden();
      });
    }

    test("are not booked when cancelled or when another ledger is opened", async ({ app }) => {
      const { page } = app;
      await preview(app);
      await page.locator("#btn-csv-commit").click();
      await expect(dialog(page)).toBeVisible();
      // The button that has the focus is the safe one.
      await page.keyboard.press("Enter");
      await expect(dialog(page)).toBeHidden();
      await expect(page.locator(".csv-event-row")).toHaveCount(2);
      await page.locator("#btn-csv-commit").click();
      await expect(dialog(page)).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(dialog(page)).toBeHidden();
      await page.locator("#btn-csv-commit").click();
      await expect(dialog(page)).toBeVisible();
      await page.evaluate(async () => {
        const t = window.__kirjaTest;
        t.snapshot = { ...structuredClone(t.snapshot), file_path: "/muu/kopio.kirja" };
        await switchLedger("/muu/kopio.kirja");
      });
      await expect(dialog(page)).toBeHidden();
      expect(await app.calls("commit_csv_events")).toHaveLength(3);
      expect((await app.calls("commit_csv_events")).every((c) => c.args.req.duplicate_choice.action === "ask")).toBe(true);
    });

    for (const [format, read] of [["CSV", preview], ["CAMT", (app) => previewCamt(app)]]) {
    test(`are not booked when another ledger is opened during the VAT question (${format})`, async ({ app }) => {
      const { page } = app;
      await read(app);
      await page.evaluate(() => {
        const t = window.__kirjaTest;
        t.vatWarnings = ["ALV eroaa."];
        t.confirm = true;
        t.beforeConfirm = async () => {
          t.beforeConfirm = null;
          t.snapshot = { ...structuredClone(t.snapshot), file_path: "/muu/kopio.kirja" };
          await switchLedger("/muu/kopio.kirja");
        };
      });
      await page.locator("#btn-csv-commit").click();
      await expect(page.locator("#toast")).toContainText("Kirjanpito vaihtui");
      expect(await app.calls("commit_csv_events")).toHaveLength(0);
    });
    }

    test("are booked once and as submitted if the table changes during the VAT question", async ({ app }) => {
      const { page } = app;
      await preview(app);
      await page.evaluate(() => {
        const t = window.__kirjaTest;
        t.vatWarnings = ["ALV eroaa."];
        t.confirm = true;
        t.beforeConfirm = () => new Promise((done) => (window.__answer = done));
        document.getElementById("btn-csv-commit").click();
        document.getElementById("btn-csv-commit").click();
      });
      await page.waitForFunction(() => window.__answer);
      await page.locator(".csv-ev-amount").first().fill("1,00");
      await page.evaluate(() => window.__answer());
      await expect(dialog(page)).toBeVisible();
      expect(await app.calls("check_csv_events_vat")).toHaveLength(1);
      const [checked] = await app.calls("check_csv_events_vat");
      const [booked] = await app.calls("commit_csv_events");
      expect(booked.args.req.events).toEqual(checked.args.events);
      expect(booked.args.req.events).toHaveLength(2);
      // The mark was about the row when it was submitted.
      expect(booked.args.req.duplicate_choice).toMatchObject({ seen: [duplicate], left_out: [duplicate.index] });
    });

    test("leave a statement that is read during the booking in the table", async ({ app }) => {
      const { page } = app;
      await preview(app);
      await page.evaluate((lines) => {
        const [item] = window.__kirjaTest.snapshot.staged_vouchers;
        loadDraftIntoEntryForm({ ...item, draft: { ...item.draft, description: "Kesken", lines } });
        switchView("import");
        const invoke = window.__TAURI__.core.invoke;
        window.__TAURI__.core.invoke = async (cmd, args) => {
          const res = await invoke(cmd, args);
          if (cmd === "commit_csv_events" && res.vouchers_committed) await new Promise((done) => (window.__finish = done));
          return res;
        };
        document.querySelector(".csv-event-row").dataset.old = "1";
      }, [{ account_code: "6700", side: "debit", amount: "7.00" }, { account_code: "1910", side: "credit", amount: "7.00" }]);
      await page.locator("#btn-csv-commit").click();
      await page.locator("#duplicates-book").click();
      await page.waitForFunction(() => window.__finish);
      await page.locator("#btn-csv-preview").click();
      await expect(page.locator(".csv-event-row[data-old]")).toHaveCount(0);
      await page.locator(".csv-ev-desc").first().fill("Uusi");
      await page.evaluate(() => window.__finish());
      await expect(page.locator("#toast")).toContainText("Kirjattiin 2 tiliotetapahtumaa");
      await expect(page.locator(".csv-event-row")).toHaveCount(2);
      await expect(page.locator(".csv-ev-desc").first()).toHaveValue("Uusi");
      await expect(page.locator("#csv-staging-section")).toBeVisible();
      // Neither is a draft that is open in F2 emptied.
      const accounts = page.locator("#v-lines-body .line-account");
      expect(await accounts.evaluateAll((els) => els.map((el) => el.value))).toEqual(["6700", "1910"]);
    });

    test("leave another ledger alone that is opened while the booked one is read", async ({ app }) => {
      const { page } = app;
      await preview(app);
      await page.evaluate(() => {
        const t = window.__kirjaTest;
        const invoke = window.__TAURI__.core.invoke;
        window.__TAURI__.core.invoke = async (cmd, args) => {
          const res = await invoke(cmd, args);
          if (cmd === "commit_csv_events" && res.vouchers_committed) {
            t.beforeSnapshotArrives = async () => {
              t.beforeSnapshotArrives = null;
              const path = "/demo/toinen.kirja";
              t.snapshot = { ...structuredClone(t.snapshot), file_path: path };
              await switchLedger(path);
            };
          }
          return res;
        };
      });
      await page.locator("#btn-csv-commit").click();
      await page.locator("#duplicates-book").click();
      await expect(page.locator("#toast")).toContainText("Kirjattiin 2 tiliotetapahtumaa");
      expect(await page.evaluate(() => snapshot.file_path)).toBe("/demo/toinen.kirja");
    });

    test("are those of the newest preview when an earlier one is slow", async ({ app }) => {
      const { page } = app;
      await preview(app);
      await page.evaluate(() => {
        const invoke = window.__TAURI__.core.invoke;
        const waiting = (window.__waiting = []);
        window.__TAURI__.core.invoke = async (cmd, args) => {
          const res = await invoke(cmd, args);
          if (cmd !== "preview_csv_statement") return res;
          const nth = waiting.length + 1;
          res.events[0].description = `Esikatselu ${nth}`;
          return new Promise((resolve, reject) => waiting.push({ resolve: () => resolve(res), reject }));
        };
        for (let i = 0; i < 3; i++) document.getElementById("btn-csv-preview").click();
      });
      await page.waitForFunction(() => window.__waiting.length === 3);
      await page.evaluate(() => window.__waiting[2].resolve());
      const first = page.locator(".csv-ev-desc").first();
      await expect(first).toHaveValue("Esikatselu 3");
      await page.evaluate(async () => {
        document.getElementById("toast").textContent = "";
        window.__waiting[0].resolve();
        window.__waiting[1].reject("Vanha virhe");
        await new Promise((done) => setTimeout(done, 50));
      });
      await expect(first).toHaveValue("Esikatselu 3");
      await expect(page.locator("#toast")).not.toContainText("Vanha virhe");
    });

    for (const [format, read] of [["CSV", preview], ["CAMT", (app) => previewCamt(app)]]) {
    test(`are not booked when the rows are replaced during the VAT question (${format})`, async ({ app }) => {
      const { page } = app;
      await read(app);
      await page.evaluate(() => {
        const t = window.__kirjaTest;
        t.vatWarnings = ["ALV eroaa."];
        t.confirm = true;
        t.beforeConfirm = async () => document.querySelector(".csv-ev-remove").click();
      });
      await page.locator("#btn-csv-commit").click();
      await expect(page.locator("#toast")).toContainText("Tiliotteen rivit vaihtuivat");
      expect(await app.calls("commit_csv_events")).toHaveLength(0);
      await expect(page.locator(".csv-event-row")).toHaveCount(1);
    });
    }

    test("are not booked when the backend refuses the choice", async ({ app }) => {
      const { page } = app;
      await preview(app);
      await page.evaluate(() => (window.__kirjaTest.failDuplicateChoice = "Kirjanpito muuttui: <b>x</b>"));
      await page.locator("#btn-csv-commit").click();
      await page.locator("#duplicates-skip").click();
      await expect(page.locator("#toast")).toHaveText("Kirjanpito muuttui: <b>x</b>");
      await expect(dialog(page)).toBeHidden();
      // The rows stay, so that the user can try again.
      await expect(page.locator(".csv-event-row")).toHaveCount(2);
    });

    test("have a label that wraps", async ({ app }) => {
      await preview(app);
      await expect(app.page.locator(".csv-duplicate-pill")).toHaveCSS("white-space", "normal");
    });

    test("are marked and asked about in a CAMT statement too", async ({ app }) => {
      const { page } = app;
      await previewCamt(app);
      await expect(page.locator(".csv-duplicate-pill")).toHaveText("Ehkä jo kirjattu: MU-0004 (12.2.2026)");
      await page.locator("#btn-csv-commit").click();
      await page.locator("#duplicates-skip").click();
      await expect(page.locator("#toast")).toContainText("Kirjattiin 1 tiliotetapahtumaa · 1 ohitettiin");
      const reqs = (await app.calls("commit_csv_events")).map((c) => c.args.req);
      expect(reqs.map((r) => r.duplicate_choice.action)).toEqual(["ask", "skip"]);
      expect(reqs.map((r) => r.camt.plan_sha256)).toEqual(["plan-1", "plan-1"]);
    });
  });

  test("a statement is not read without its accounts", async ({ app }) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.keyboard.press("F6");
    const refused = async (field, button, message) => {
      const input = page.locator(field);
      const account = await input.inputValue();
      await input.fill(" ");
      await page.locator(button).click();
      await expect(page.locator("#toast")).toHaveText(message);
      await expect(input).toBeFocused();
      await input.fill(account);
    };
    await page.locator("#btn-browse-csv").click();
    await refused("#csv-bank-acct", "#btn-csv-preview", "Pankkitili puuttuu.");
    await refused("#csv-credit-acct", "#btn-csv-preview", "Vastatili, saapuvat puuttuu.");
    await refused("#csv-debit-acct", "#btn-csv-preview", "Vastatili, lähtevät puuttuu.");
    await page.locator("#csv-default-vat").fill("25,5");
    await refused("#csv-vat-debit-acct", "#btn-csv-preview", "ALV-saamiset (osto) puuttuu.");
    await refused("#csv-vat-credit-acct", "#btn-csv-preview", "ALV-velka (myynti) puuttuu.");
    expect(await app.calls("preview_csv_statement")).toHaveLength(0);
    // Without a default VAT rate the VAT accounts are not used
    await page.locator("#csv-default-vat").fill("0,0");
    await page.locator("#csv-vat-debit-acct").fill("");
    await page.locator("#btn-csv-preview").click();
    await expect.poll(async () => (await app.calls("preview_csv_statement")).length).toBe(1);

    await page.locator('[data-import-tab="camt"]').click();
    await page.evaluate(() => (document.getElementById("imp-camt-path").value = "/demo/a.xml"));
    await refused("#imp-camt-bank", "#btn-camt-preview", "Pankkitili puuttuu.");
    await refused("#imp-camt-contra", "#btn-camt-preview", "Vastatili puuttuu.");
    expect(await app.calls("preview_camt_statement")).toHaveLength(0);
  });

  const previewCamt = async ({ page, snapshot }) => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F6");
    await page.locator('[data-import-tab="camt"]').click();
    await page.evaluate(() => (document.getElementById("imp-camt-path").value = "/demo/a.xml"));
    await page.locator("#btn-camt-preview").click();
    await expect(page.locator(".csv-event-row")).toHaveCount(2);
  };

  test("a CAMT statement is reviewed in the same table and booked as previewed", async ({ app }) => {
    const { page } = app;
    await previewCamt(app);
    await expect(page.locator("#csv-staging-step")).toBeHidden();
    // Fields changed after the preview belong to the next one.
    await page.locator("#imp-camt-contra").fill("4000");
    const row = page.locator(".csv-event-row").nth(1);
    await row.locator(".csv-ev-target").fill("4000");
    await row.locator(".csv-ev-desc").fill("Tarvikkeita");
    // Removing a row with the keyboard keeps the focus in the table.
    await page.locator(".csv-ev-remove").first().focus();
    await page.keyboard.press("Enter");
    await expect(page.locator(".csv-event-row")).toHaveCount(1);
    await expect(page.locator(".csv-ev-remove")).toBeFocused();
    await page.locator("#btn-csv-commit").click();
    await expect(page.locator("#toast")).toContainText("Kirjattiin 1 tiliotetapahtumaa");
    const [{ args }] = await app.calls("commit_csv_events");
    expect(args.req.camt).toEqual({
      request: { xml_path: "/demo/a.xml", bank_account: "1910", default_contra: "2990", rules: [] },
      plan_sha256: "plan-1",
    });
    expect(args.req.series_code).toBeNull();
    expect(args.req.bank_account).toBe("1910");
    expect(args.req.events.map((e) => [e.target_account, e.description])).toEqual([["4000", "Tarvikkeita"]]);
    await expect(page.locator("#csv-staging-section")).toBeHidden();
    // The result is a message, not raw data.
    await expect(page.locator("#view-import")).not.toContainText("vouchers_committed");
  });

  test("unclassified rows go to 2990 and are counted", async ({ app }) => {
    const { page } = app;
    await previewCamt(app);
    await page.locator('[data-import-tab="csv"]').click();
    await expect(page.locator("#csv-credit-acct")).toHaveValue("2990");
    await expect(page.locator("#csv-debit-acct")).toHaveValue("2990");
    await page.locator('[data-import-tab="camt"]').click();
    const badge = page.locator("#csv-staging-summary");
    await expect(badge).toHaveText("2 tapahtumaa valmiina");
    const target = page.locator(".csv-ev-target").nth(1);
    await target.fill("2990");
    await expect(badge).toHaveText("2 tapahtumaa valmiina · 1 tilillä 2990");
    await target.fill("4000");
    await expect(badge).toHaveText("2 tapahtumaa valmiina");
  });

  test.describe("with rows that can't be booked", () => {
    const mark = {
      index: 0, date: "2026-02-12", amount: "-438.20", text: "Vero",
      voucher_id: "v-9", voucher: "MU-0004 (12.2.2026)", voucher_description: "Verot",
    };
    test.use({
      backend: {
        csvPreview: {
          events: [
            { ...event(1, null), match_note: null, blocked: "Kausi on lukittu <b>x</b>", partial_invoice_id: "inv-9" },
            { ...event(2, null), match_note: null, blocked: "Tiliä 9999 ei ole", possible_duplicate: { ...mark, index: 1 } },
          ],
          skipped_rows: [], matched_invoice_count: 0, matched_payroll_count: 0, possible_duplicate_count: 1,
        },
      },
    });

    test("the reason is shown until the row is changed or removed", async ({ app }) => {
      const { page } = app;
      await previewCamt(app);
      const reasons = page.locator(".csv-blocked-row");
      await expect(reasons).toHaveText(["Ei voi kirjata: Kausi on lukittu <b>x</b>", "Ei voi kirjata: Tiliä 9999 ei ole"]);
      await expect(page.locator("#csv-blocked-notice")).toContainText("2 tapahtumaa ei voi kirjata");
      const remove = page.locator(".csv-ev-remove").first();
      await expect(remove).toHaveAccessibleDescription(/Kausi on lukittu/);
      await page.locator("#btn-csv-commit").click();
      await expect(page.locator("#toast")).toContainText("Rivi 1: Ei voi kirjata: Kausi on lukittu <b>x</b>");
      await expect(remove).toBeFocused();
      expect(await app.calls("commit_csv_events")).toHaveLength(0);
      // The description has nothing to do with it, but the date has.
      await page.locator(".csv-ev-desc").first().fill("Muu");
      await expect(reasons).toHaveCount(2);
      await page.locator(".csv-ev-date").first().fill("13.2.2026");
      await expect(reasons).toHaveCount(1);
      await expect(page.locator("#csv-blocked-notice")).toContainText("1 tapahtumaa ei voi kirjata");
      // The other one may already be booked, so it can be left out in that question.
      await page.locator("#btn-csv-commit").click();
      await expect.poll(async () => (await app.calls("commit_csv_events")).length).toBe(1);
      const [{ args }] = await app.calls("commit_csv_events");
      expect(args.req.events.map((e) => e.partial_invoice_id)).toEqual(["inv-9", null]);
    });

    test("a row that can't be booked is removed with its reason", async ({ app }) => {
      const { page } = app;
      await previewCamt(app);
      await page.locator(".csv-ev-remove").first().click();
      await expect(page.locator(".csv-blocked-row")).toHaveCount(1);
      await page.locator(".csv-ev-remove").first().click();
      await expect(page.locator("#csv-events-tbody > tr")).toHaveCount(0);
      await expect(page.locator("#csv-blocked-notice")).toBeHidden();
    });
  });

  test("the review table fits a window that is 1280 px wide", async ({ app }) => {
    const { page } = app;
    await page.setViewportSize({ width: 1280, height: 800 });
    await previewCamt(app);
    const scroll = page.locator("#csv-staging-section .table-scroll");
    const [content, visible] = await scroll.evaluate((el) => [el.scrollWidth, el.clientWidth]);
    expect(content).toBeLessThanOrEqual(visible);
  });

  test("a one-cent difference is found in very large amounts", async ({ app }) => {
    const { editor, line } = await openReview(app);
    await line(0).locator(".led-debit").fill("90071992547409,92");
    await line(1).locator(".led-debit").fill("0,01");
    await line(2).locator(".led-credit").fill("90071992547409,94");
    await expect(editor.locator(".balance-pill")).toHaveText("Erotus -0,01 €");
    await editor.locator(".led-balance").click();
    await expect(line(3).locator(".led-debit")).toHaveValue("0,01");
  });

  test("a line keeps its VAT amount until its own amount changes", async ({ app }) => {
    const { page, row, editor, line } = await openReview(app);
    await row.locator(".csv-ev-vat").fill("8");
    await row.locator(".csv-ev-vat").blur();
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(2);
    await line(0).locator(".led-desc").fill("Osto");
    const vatOf = () =>
      page.evaluate(() => {
        const { vat_rate, vat_amount } = document.querySelector(".csv-event-row").lines[0];
        return [vat_rate, vat_amount];
      });
    expect(await vatOf()).toEqual(["8", "2.01"]);
    await line(0).locator(".led-debit").fill("438,10");
    expect(await vatOf()).toEqual(["8", null]);
  });

  test("open lines follow the row's own fields until they are edited", async ({ app }) => {
    const { row, editor, line } = await openReview(app);
    await row.locator(".csv-ev-amount").fill("400,00");
    await row.locator(".csv-ev-amount").blur();
    await expect(editor.locator("tr[data-lidx]")).toHaveCount(2);
    await expect(line(1).locator(".led-credit")).toHaveValue("400,00");
    await row.locator(".csv-ev-amount").fill("abc");
    await row.locator(".csv-ev-amount").blur();
    await expect(editor).toHaveCount(0);
  });
});

test.describe("update notice", () => {
  const newer = {
    current_version: "0.0.0-test",
    latest_version: "0.10.0",
    published_at: "2026-12-22",
    security: false,
    update_available: true,
  };

  test.describe("when a newer release exists", () => {
    test.use({ backend: { update: newer } });
    test("shows the notice and opens the download page", async ({ app }) => {
      const { page } = app;
      const banner = page.locator("#update-banner");
      await expect(banner).toBeVisible();
      await expect(banner).toContainText("kirja 0.10.0 on saatavilla");
      await expect(banner).toContainText("22.12.2026");
      await expect(banner).not.toHaveClass(/is-security/);
      await page.locator("#btn-update-download").click();
      expect(await app.calls("open_download_page")).toEqual([{ cmd: "open_download_page", args: {} }]);
    });

    test("stays hidden after dismissal and checks at most once a day", async ({ app }) => {
      const { page } = app;
      await page.locator("#btn-update-dismiss").click();
      await expect(page.locator("#update-banner")).toBeHidden();
      await page.reload();
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await expect(page.locator("#update-banner")).toBeHidden();
      // The reload used the stored answer instead of asking again.
      expect(await app.calls("check_for_update")).toHaveLength(0);
    });

    test("can be turned off in the settings", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#update-banner")).toBeVisible();
      await page.keyboard.press("F10");
      const box = page.locator("#update-check-enabled");
      await expect(box).toBeChecked();
      await box.uncheck();
      await expect(page.locator("#update-banner")).toBeHidden();
      expect(await page.evaluate(() => localStorage.getItem("kirja.updateCheck"))).toBe("off");
      await page.evaluate(() => localStorage.removeItem("kirja.updateLastCheck"));
      await page.reload();
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      expect(await app.calls("check_for_update")).toHaveLength(0);
      await expect(page.locator("#update-banner")).toBeHidden();
    });
  });

  test.describe("when offline after the daily window", () => {
    test.use({ backend: { update: "Päivitystietoja ei saatu: verkko ei vastaa" } });
    test("keeps showing the update found earlier", async ({ app }) => {
      const { page } = app;
      await page.evaluate((found) => {
        localStorage.setItem("kirja.updateLatest", JSON.stringify(found));
        localStorage.setItem("kirja.updateLastCheck", String(Date.now() - 2 * 24 * 60 * 60 * 1000));
      }, newer);
      await page.reload();
      await expect(page.locator("#update-banner")).toContainText("kirja 0.10.0 on saatavilla");
      expect(await app.calls("check_for_update")).toHaveLength(1);
    });
  });

  test.describe("turned off while the startup check runs", () => {
    test.use({ backend: { update: newer, updateDelayMs: 500 } });
    test("does not show the notice", async ({ app }) => {
      const { page } = app;
      await page.keyboard.press("F10");
      await page.locator("#update-check-enabled").uncheck();
      await page.keyboard.press("F2");
      await page.waitForTimeout(800);
      expect(await app.calls("check_for_update")).toHaveLength(1);
      await expect(page.locator("#update-banner")).toBeHidden();
    });
  });

  test.describe("security release", () => {
    test.use({ backend: { update: { ...newer, security: true } } });
    test("is highlighted and comes back after dismissal", async ({ app }) => {
      const { page } = app;
      const banner = page.locator("#update-banner");
      await expect(banner).toHaveClass(/is-security/);
      await expect(banner).toContainText("tietoturvakorjauksia");
      await page.locator("#btn-update-dismiss").click();
      await expect(banner).toBeHidden();
      await page.reload();
      await expect(banner).toBeVisible();
    });
  });

  test.describe("server text", () => {
    test.use({ backend: { update: { ...newer, latest_version: "<img src=x onerror=alert(1)>" } } });
    test("is escaped", async ({ app }) => {
      const banner = app.page.locator("#update-banner");
      await expect(banner).toContainText("<img src=x onerror=alert(1)>");
      await expect(banner.locator("img")).toHaveCount(0);
    });
  });

  test.describe("when offline", () => {
    test.use({ backend: { update: "Päivitystietoja ei saatu: verkko ei vastaa" } });
    test("starts quietly and reports a manual check", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
      await expect(page.locator("#update-banner")).toBeHidden();
      await page.keyboard.press("F10");
      await page.locator("#btn-update-check-now").click();
      await expect(page.locator("#update-check-status")).toHaveText(/verkko ei vastaa/);
      await page.keyboard.press("F10");
      await expect(page.locator("#update-check-status")).toHaveText(/verkko ei vastaa/);
      await page.keyboard.press("F2");
      await page.keyboard.press("F10");
      await expect(page.locator("#update-check-status")).toHaveText("");
    });
  });

  test("reports an up-to-date version on a manual check", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F10");
    await page.locator("#btn-update-check-now").click();
    await expect(page.locator("#update-check-status")).toHaveText("Käytössäsi on uusin versio (0.0.0-test).");
    await expect(page.locator("#update-banner")).toBeHidden();
    const layout = await page.evaluate(() => {
      const btn = document.getElementById("btn-update-check-now").getBoundingClientRect();
      const status = document.getElementById("update-check-status");
      const statusRect = status.getBoundingClientRect();
      return {
        marginBottom: getComputedStyle(status).marginBottom,
        midDiff: Math.abs((btn.top + btn.bottom) / 2 - (statusRect.top + statusRect.bottom) / 2),
      };
    });
    expect(layout.marginBottom).toBe("0px");
    expect(layout.midDiff).toBeLessThanOrEqual(2);
    await page.locator("#btn-sidebar-version").click();
    await expect(page.locator(".about-meta-card").first()).toHaveCSS("border-top-width", "0px");
  });
});

test.describe("opening balances that no longer match", () => {
  const difference = {
    from_fiscal_year_id: "fy-old",
    from_fiscal_year_name: "2025 <b>x</b>",
    to_fiscal_year_id: "fy-new",
    to_fiscal_year_name: "2026",
    opening_voucher_id: "v-opening",
    rows: [
      { account_code: "2280", account_name: "Voitto", closing: "899.50", opened: "1000.00", difference: "-100.50" },
      { account_code: "2960", account_name: "Siirtovelat", closing: "100.50", opened: "0.00", difference: "100.50" },
    ],
    fix_date: "2026-01-01",
    obstacle: null,
    pending_draft_id: null,
  };

  test("a booking brings up the notice, and later changes bring it back", async ({ app }) => {
    const { page } = app;
    const banner = page.locator("#opening-banner");
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await expect(banner).toBeHidden();
    const change = (d) =>
      page.evaluate(async (found) => {
        window.__kirjaTest.snapshot.opening_differences = [found];
        await refreshSnapshotIfChanged();
      }, d);
    await change(difference);
    await expect(banner).toContainText("Tilikauden '2025 <b>x</b>' saldot ovat muuttuneet");
    await page.locator("#btn-opening-dismiss").click();
    await expect(banner).toBeHidden();
    // A new draft is not a new change.
    await change({ ...difference, pending_draft_id: "draft-1" });
    await expect(page.locator(".btn-draft-opening")).toHaveText("Päivitä ja avaa luonnos");
    await expect(banner).toBeHidden();
    await change({ ...difference, rows: difference.rows.slice(1) });
    await expect(banner).toBeVisible();
  });

  test.describe("in Tarkistus", () => {
    test.use({ backend: { snapshot: { opening_differences: [difference] } } });
    test("lists the accounts and makes a draft", async ({ app }) => {
      const { page } = app;
      await page.locator("#btn-opening-show").click();
      const card = page.locator("#opening-differences .card");
      await expect(card.locator("h2")).toHaveText("Tilinavauksen erotus: 2025 <b>x</b> → 2026");
      await expect(card.locator("tbody tr").first()).toContainText(/2280 Voitto.*899,50.*1.000,00.*-100,50/);
      await expect(card).toContainText("01.01.2026");
      await card.locator(".btn-draft-opening").click();
      await expect(page.locator("#view-drafts")).toHaveClass(/active/);
      const [call] = await app.calls("draft_opening_difference");
      expect(call.args).toEqual({ ledgerPath: app.snapshot.file_path, fiscalYearId: "fy-new" });
      expect((await app.calls("select_fiscal_year"))[0].args).toEqual(call.args);
      expect(await app.calls("commit_staged_voucher")).toEqual([]);
    });

    test("tells that the draft was made even if it can't be shown", async ({ app }) => {
      const { page } = app;
      await page.locator("#btn-opening-show").click();
      for (const [error, message] of [
        ["Kirjanpito vaihtui. Tilikautta ei vaihdettu, yritä uudelleen.", /^Luonnos tehtiin, mutta kirjanpito vaihtui/],
        ["Levyvirhe", /^Luonnos tehtiin \(F8\).*Levyvirhe$/],
      ]) {
        await page.evaluate((e) => (window.__kirjaTest.failSelectYear = e), error);
        await page.locator(".btn-draft-opening").click();
        await expect(page.locator("#toast")).toHaveText(message);
        await expect(page.locator("#toast")).not.toHaveClass(/error/);
      }
    });
  });

  test.describe("from a year that can't be told", () => {
    const obstacle = "Aiempia tilikausia on useita <b>x</b>";
    const unknown = { ...difference, from_fiscal_year_id: null, rows: [], fix_date: null, obstacle };
    test.use({ backend: { snapshot: { opening_differences: [unknown] } } });
    test("tells so and offers no draft", async ({ app }) => {
      const { page } = app;
      await expect(page.locator("#opening-banner")).toContainText("ei ehkä enää vastaa");
      await page.locator("#btn-opening-show").click();
      const card = page.locator("#opening-differences .card");
      await expect(card).toContainText(obstacle);
      await expect(card.locator("table, .btn-draft-opening")).toHaveCount(0);
    });
  });

  test.describe("in a locked year", () => {
    const obstacle = "Tilikausi '2026' on lukittu";
    test.use({
      backend: {
        snapshot: { opening_differences: [{ ...difference, fix_date: null, obstacle }] },
      },
    });
    test("tells why there is no draft", async ({ app }) => {
      const { page } = app;
      await page.keyboard.press("F7");
      await expect(page.locator("#opening-differences")).toContainText(obstacle);
      await expect(page.locator(".btn-draft-opening")).toHaveCount(0);
    });
  });
});

test("a draft that reverses an invoice payment says what happens to the invoice", async ({ app }) => {
  const { page } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
  await page.keyboard.press("F8");
  const note = page.locator(".draft-invoice-note");
  await expect(note).toHaveCount(0);
  for (const [status, text] of [
    ["issued", "Luonnos peruu laskun #1001 maksun. Hyväksymisen jälkeen lasku on taas avoinna."],
    ["paid", "Luonnos palauttaa laskun #1001 maksun. Hyväksymisen jälkeen lasku on taas maksettu."],
  ]) {
    await page.evaluate(async (status) => {
      window.__kirjaTest.snapshot.staged_vouchers[0].invoice_changes = [{ invoice_number: 1001, status }];
      await refreshSnapshotIfChanged({ force: true });
    }, status);
    await expect(note).toHaveText(text);
  }
});

test("approving a draft tells what really happened to the invoice", async ({ app }) => {
  const { page } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
  await page.evaluate(() => {
    window.__kirjaTest.approvedDraft = {
      series_code: "MU",
      voucher_number: 7,
      invoice_changes: [{ invoice_number: 1001, status: "issued" }],
    };
    window.__kirjaTest.bulkInvoiceChanges = [{ invoice_number: 1002, status: "paid" }];
  });
  await page.keyboard.press("F8");
  await page.locator(".btn-commit-draft:enabled").first().click();
  await expect(page.locator("#toast")).toHaveText(
    "Luonnos hyväksytty ja kirjattu tositteeksi MU-0007. Lasku #1001 on taas avoinna."
  );
  await page.locator("#btn-commit-all-drafts").click();
  await expect(page.locator("#toast")).toContainText("Lasku #1002 on taas maksettu.");
});

test.describe("invoice payments in a CSV statement", () => {
  const line = (account_code, side, amount, vat_code = null) => ({
    account_code, side, amount, vat_code, description: null,
    vat_rate: vat_code === "ALV255" ? "25.5" : vat_code && "0", vat_amount: vat_code === "ALV255" ? "25.50" : vat_code && "0.00",
  });
  const mixed = [
    line("1910", "debit", "225.50"),
    line("3000", "credit", "100.00", "ALV255"),
    line("3010", "credit", "100.00", "ALV0"),
    line("2939", "credit", "25.50"),
  ];
  const single = [line("1910", "debit", "125.50"), line("3000", "credit", "100.00", "ALV255"), line("2939", "credit", "25.50")];
  const event = (over) => ({
    row_number: 1,
    transaction_label: "Asiakas Oy",
    direction: "CRDT",
    entry_date: "2026-02-10",
    gross_amount: "225.50",
    vat_rate: "0",
    source_account: "2990",
    target_account: "1910",
    description: "Maksu",
    ...over,
  });
  test.use({
    backend: {
      pickedFile: "/tmp/tiliote.csv",
      csvInspection: {
        delimiter: ";",
        encoding: "UTF-8",
        has_header: true,
        headers: ["Pvm", "Summa"],
        sample_rows: [["10.02.2026", "225,50"]],
        total_rows: 2,
        suggested_mapping: { date_column: 0, amount_column: 1 },
      },
      csvPreview: {
        events: [
          event({
            matched_invoice_id: "inv-1", matched_invoice_number: 1001, matched_invoice_basis: "unbooked:1701",
            match_note: "Lasku <b>x</b>", needs_invoice_lines: true, matched_invoice_lines: mixed,
          }),
          event({
            row_number: 2, gross_amount: "125.50", vat_rate: "25.5", vat_code: "ALV255B", source_account: "3000", vat_account: "2939",
            matched_invoice_id: "inv-2", matched_invoice_number: 1002, matched_invoice_basis: "unbooked:1701",
            matched_invoice_lines: single,
          }),
        ],
        skipped_rows: [],
        matched_invoice_count: 2,
        matched_payroll_count: 0,
      },
    },
  });

  const preview = async ({ page, snapshot }) => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F6");
    await page.locator("#btn-browse-csv").click();
    await page.locator("#btn-csv-preview").click();
    const rows = page.locator("#csv-events-tbody > .csv-event-row");
    await expect(rows).toHaveCount(2);
    return rows;
  };
  const book = async (app) => {
    await app.page.locator("#btn-csv-commit").click();
    await expect.poll(async () => (await app.calls("commit_csv_events")).length).toBe(1);
    const [{ args }] = await app.calls("commit_csv_events");
    return args.req.events;
  };

  for (const format of ["csv", "camt"]) {
    test(`a ${format} statement read from one ledger is not shown in another`, async ({ app }) => {
      const { page, snapshot } = app;
      await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
      await page.keyboard.press("F6");
      await page.locator("#btn-browse-csv").click();
      await page.locator(`[data-import-tab="${format}"]`).click();
      await page.evaluate((command) => {
        document.getElementById("imp-camt-path").value = "/demo/a.xml";
        const core = window.__TAURI__.core;
        const real = core.invoke;
        core.invoke = async (name, args) => {
          const res = await real(name, args);
          if (name === command) snapshot = { ...snapshot, file_path: "/muu/kopio.kirja" };
          return res;
        };
      }, `preview_${format}_statement`);
      await page.locator(`#btn-${format}-preview`).click();
      await expect(page.locator("#toast")).toContainText("Kirjanpito vaihtui");
      await expect(page.locator(".csv-event-row")).toHaveCount(0);
    });
  }

  test("are shown and booked with the lines of the invoice", async ({ app }) => {
    const { page } = app;
    const rows = await preview(app);
    await expect(rows.first().locator(".csv-invoice-pill")).toHaveText("Lasku #1001");
    await expect(rows.first().locator(".csv-ev-source")).toHaveValue("3000 + 3010 + 2939");
    await expect(rows.first().locator(".csv-ev-vat")).toHaveValue("");
    await rows.first().locator(".csv-ev-lines").click();
    await expect(page.locator(".csv-editor-row tr[data-lidx]")).toHaveCount(4);
    const events = await book(app);
    expect(events.map((e) => [e.matched_invoice_id, e.matched_invoice_basis, e.vat_code])).toEqual([
      ["inv-1", "unbooked:1701", null],
      ["inv-2", "unbooked:1701", "ALV255B"],
    ]);
    expect(events.map((e) => e.matched_invoice_lines)).toEqual([mixed, single]);
  });

  test("keep the match when the same amount is written in another way", async ({ app }) => {
    const rows = await preview(app);
    const first = rows.first();
    await first.locator(".csv-ev-amount").fill("225,5");
    await expect(first.locator(".csv-invoice-pill")).toBeVisible();
    await expect(first.locator(".csv-ev-source")).toHaveValue("3000 + 3010 + 2939");
    const [sent] = await book(app);
    expect([sent.matched_invoice_id, sent.matched_invoice_lines]).toEqual(["inv-1", mixed]);
  });

  for (const isEdited of [false, true]) {
    test(`go to another payment of the same invoice when the row is removed${isEdited ? ", but not to an edited one" : ""}`, async ({ app }) => {
      const { page } = app;
      const rows = await preview(app);
      await page.evaluate(() => {
        const [{ event }] = csvEventRows();
        appendCsvEventRow({
          ...event, row_number: 9, transaction_label: "Toinen maksu", entry_date: "2026-02-20", description: "Toinen",
          statement_text: "Toinen", matched_invoice_id: null, matched_invoice_basis: null, matched_invoice_lines: null,
          matched_invoice_number: null, needs_invoice_lines: false, match_note: null, same_payment_as: event.row_number,
          // About its own account, which the lines of the invoice replace
          blocked: "Tili 2990 ei ole käytössä",
        });
      });
      await expect(page.locator(".csv-blocked-row")).toHaveCount(1);
      const other = rows.last();
      if (isEdited) await other.locator(".csv-ev-source").fill("3100");
      await rows.first().locator(".csv-ev-remove").click();
      await expect(rows).toHaveCount(2);
      await expect(rows.first().locator(".csv-ev-remove")).toBeFocused();
      await expect(other.locator(".csv-tx-label")).toHaveText("Toinen maksu");
      await expect(other.locator(".csv-invoice-pill")).toHaveCount(isEdited ? 0 : 1);
      await expect(page.locator(".csv-blocked-row")).toHaveCount(0);
      const [, sent] = await book(app);
      expect([sent.row_number, sent.entry_date, sent.statement_text]).toEqual([9, "2026-02-20", "Toinen"]);
      expect([sent.matched_invoice_id, sent.matched_invoice_lines]).toEqual(isEdited ? [null, null] : ["inv-1", mixed]);
    });
  }

  test("come back when the original amount is typed again", async ({ app }) => {
    const rows = await preview(app);
    const first = rows.first();
    const [amount, source] = [first.locator(".csv-ev-amount"), first.locator(".csv-ev-source")];
    await amount.fill("22");
    await expect(source).toHaveValue("2990");
    await amount.fill("225.50");
    await expect(first.locator(".csv-invoice-pill")).toBeVisible();
    await expect(source).toHaveValue("3000 + 3010 + 2939");
    // An account that the user chose stays.
    const second = rows.nth(1);
    await second.locator(".csv-ev-source").fill("3100");
    await second.locator(".csv-ev-amount").fill("1");
    await second.locator(".csv-ev-amount").fill("125,50");
    await expect(second.locator(".csv-ev-source")).toHaveValue("3100");
    const events = await book(app);
    expect(events.map((e) => [e.matched_invoice_id, e.matched_invoice_lines])).toEqual([
      ["inv-1", mixed],
      ["inv-2", null],
    ]);
  });

  test("are partial payments of a booked invoice after the amount changes", async ({ app }) => {
    const { page } = app;
    await page.evaluate(() => {
      const core = window.__TAURI__.core;
      const real = core.invoke;
      core.invoke = async (name, args) => {
        const res = await real(name, args);
        if (name === "preview_csv_statement") res.events[1].matched_invoice_basis = "booked:1701";
        return res;
      };
    });
    const rows = await preview(app);
    for (const i of [0, 1]) await rows.nth(i).locator(".csv-ev-amount").fill("50,00");
    const events = await book(app);
    expect(events.map((e) => [e.matched_invoice_id, e.partial_invoice_id])).toEqual([
      [null, null],
      [null, "inv-2"],
    ]);
  });

  test("keep the start of the description that a partial payment is found by", async ({ app }) => {
    const { page } = app;
    await page.evaluate(() => {
      const core = window.__TAURI__.core;
      const real = core.invoke;
      core.invoke = async (name, args) => {
        const res = await real(name, args);
        if (name === "preview_csv_statement") {
          for (const ev of res.events) {
            Object.assign(ev, { matched_invoice_id: null, matched_invoice_lines: null, needs_invoice_lines: false });
            ev.description = "Osasuoritus/erotus Lasku #1002 — Asiakas Oy";
            ev.reference = "00000000000000010029";
          }
        }
        return res;
      };
    });
    const sent = async (text, reference) => {
      const rows = await preview(app);
      await rows.first().locator(".csv-ev-desc").fill(text);
      if (reference) await rows.first().locator(".csv-ev-ref").fill(reference);
      return rows.first().evaluate((tr) => csvEventPayload(tr).description);
    };
    expect(await sent("Asiakas, 1. erä")).toBe("Osasuoritus/erotus Lasku #1002 — Asiakas, 1. erä");
    expect(await sent("Osasuoritus/erotus Lasku #1002 — 1. erä")).toBe("Osasuoritus/erotus Lasku #1002 — 1. erä");
    // Another invoice with the same reference.
    expect(await sent("Osasuoritus/erotus Lasku #1003 — Oy")).toBe("Osasuoritus/erotus Lasku #1003 — Oy");
    // The same reference written in another way.
    expect(await sent("1. erä", "1 0029")).toBe("Osasuoritus/erotus Lasku #1002 — 1. erä");
    // Another reference: not a payment of this invoice.
    expect(await sent("Muu tulo", "1234561")).toBe("Muu tulo");
  });

  test("are shown also when the invoice has no lines for the bank account", async ({ app }) => {
    const { page } = app;
    await page.evaluate(() => {
      const core = window.__TAURI__.core;
      const real = core.invoke;
      core.invoke = async (name, args) => {
        const res = await real(name, args);
        if (name === "preview_csv_statement") res.events[0].matched_invoice_lines = null;
        return res;
      };
    });
    const rows = await preview(app);
    const first = rows.first();
    await expect(first.locator(".csv-invoice-pill")).toHaveText("Lasku #1001");
    await expect(first.locator(".csv-ev-source")).toHaveValue("2990");
    // Fields of its own can't pay an invoice that needs several lines.
    await first.locator(".csv-ev-target").fill("1920");
    await expect(first.locator(".csv-invoice-pill")).toBeHidden();
    const [sent] = await book(app);
    expect([sent.matched_invoice_id, sent.target_account]).toEqual([null, "1920"]);
  });

  test("count edited lines on 2990 among several accounts", async ({ app }) => {
    const { page } = app;
    const rows = await preview(app);
    await rows.first().locator(".csv-ev-lines").click();
    await page.locator(".csv-editor-row tr[data-lidx]").nth(1).locator("input").first().fill("2990");
    await expect(rows.first().locator(".csv-ev-source")).toHaveValue("2990 + 3010 + 2939");
    await expect(page.locator("#csv-staging-summary")).toHaveText("2 tapahtumaa valmiina · 1 tilillä 2990");
  });

  test("are booked with the user's own account, amount or lines", async ({ app }) => {
    const { page } = app;
    const rows = await preview(app);
    const [first, second] = [rows.first(), rows.nth(1)];
    // One account can't pay an invoice with several, so the row no longer pays it.
    await first.locator(".csv-ev-amount").fill("200,00");
    await expect(first.locator(".csv-invoice-pill")).toBeHidden();
    await expect(first.locator(".csv-ev-source")).toHaveValue("2990");
    // Another amount is not the payment of this invoice either, but the original one is.
    await second.locator(".csv-ev-amount").fill("100,00");
    await expect(second.locator(".csv-invoice-pill")).toBeHidden();
    await second.locator(".csv-ev-amount").fill("125,5");
    await expect(second.locator(".csv-invoice-pill")).toBeVisible();
    await second.locator(".csv-ev-source").fill("3100");
    await page.locator("#btn-csv-commit").click();
    await expect.poll(async () => (await app.calls("commit_csv_events")).length).toBe(1);
    const events = (await app.calls("commit_csv_events"))[0].args.req.events;
    expect(events.map((e) => [e.matched_invoice_id, e.source_account, e.vat_code, e.matched_invoice_lines])).toEqual([
      [null, "2990", null, null],
      ["inv-2", "3100", "ALV255B", null],
    ]);
  });

  test("get the VAT code from the rate after the user changes it", async ({ app }) => {
    const rows = await preview(app);
    await rows.nth(1).locator(".csv-ev-vat").fill("14");
    const events = await book(app);
    expect([events[1].vat_rate, events[1].vat_code]).toEqual(["14", null]);
  });
});

test("editing a correcting draft in F2 keeps the voucher it corrects", async ({ app }) => {
  const { page } = app;
  await page.evaluate(async () => {
    window.__kirjaTest.snapshot.staged_vouchers[0].draft.corrects_voucher_id = "v-opening";
    await refreshSnapshotIfChanged();
  });
  await page.keyboard.press("F8");
  await page.locator(".btn-edit-draft").first().click();
  await page.locator("#btn-save-draft").click();
  await expect.poll(async () => (await app.calls("save_staged_voucher")).length).toBe(1);
  const [call] = await app.calls("save_staged_voucher");
  expect(call.args.input.corrects_voucher_id).toBe("v-opening");
});

test("letter shortcuts work on a Mac and with other keyboard layouts", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.keyboard.press("F2");
  const rows = page.locator("#v-lines-body tr");
  await expect(rows).toHaveCount(2);

  // Alt+N: Option+N on a Mac is a dead key, Dvorak has N on the key of L, Cyrillic has no N
  let count = 2;
  for (const [key, code] of [["Dead", "KeyN"], ["n", "KeyN"], ["n", "KeyL"], ["т", "KeyN"]]) {
    expect(await pressKey(page, { key, code, altKey: true })).toBe(true);
    await expect(rows).toHaveCount(++count);
  }

  // Alt+B: Option+B on a Mac types ›, Dvorak has B on the key of N
  await rows.nth(0).locator(".line-debit").fill("10,00");
  for (const [key, code] of [["›", "KeyB"], ["b", "KeyB"], ["b", "KeyN"]]) {
    await rows.nth(1).locator(".line-credit").fill("");
    await rows.nth(1).locator(".line-credit").focus();
    expect(await pressKey(page, { key, code, altKey: true })).toBe(true);
    await expect(page.locator("#v-lines-body .line-credit").filter({ visible: true }).nth(1)).toHaveValue("10,00");
  }
  await expect(rows).toHaveCount(count);

  // Typed characters and other letters are left alone
  for (const init of [
    { key: "}", code: "KeyN", altKey: true, ctrlKey: true },
    { key: "{", code: "KeyB", altKey: true, ctrlKey: true },
    { key: "n", code: "KeyN" },
    { key: "x", code: "KeyB", altKey: true },
    { key: "k", code: "KeyV", altKey: true },
    { key: "r", code: "KeyO", ctrlKey: true },
  ]) {
    expect(await pressKey(page, init), JSON.stringify(init)).toBe(false);
  }
  await expect(rows).toHaveCount(count);

  expect(await pressKey(page, { key: "√", code: "KeyV", altKey: true })).toBe(true);
  expect(await pressKey(page, { key: "щ", code: "KeyO", ctrlKey: true })).toBe(true);
});

test("only the report that was asked for last is on the screen", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.keyboard.press("F5");
  await page.evaluate(() => {
    const t = window.__kirjaTest;
    t.answers = [];
    t.onPreviewReport = () => new Promise((resolve, reject) => t.answers.push({ resolve, reject }));
  });
  const preview = page.locator("#report-preview");
  const hint = await preview.textContent();
  let asked = 0;
  const ask = async () => {
    await page.locator("#btn-preview-report").click();
    asked += 1;
    await expect.poll(() => page.evaluate(() => window.__kirjaTest.answers.length)).toBe(asked);
  };
  // Also waits until the app has handled the answer
  const answer = (n, how, text) =>
    page.evaluate(async ([n, how, text]) => {
      window.__kirjaTest.answers[n][how](text);
      await new Promise((r) => setTimeout(r, 50));
    }, [n, how, text]);

  await ask();
  await answer(0, "resolve", "Ensimmäinen");
  await expect(preview).toHaveText("Ensimmäinen");
  await ask();
  await answer(1, "reject", "Päivä ei ole tilikaudella");
  await expect(page.locator("#toast")).toHaveText("Päivä ei ole tilikaudella");
  await expect(preview).toHaveText(hint);

  // Late answers of older requests
  await ask();
  await ask();
  await ask();
  await answer(4, "resolve", "Uusin");
  await answer(2, "resolve", "Vanha");
  await answer(3, "reject", "Vanha virhe");
  await expect(preview).toHaveText("Uusin");
  await expect(page.locator("#toast")).not.toHaveText("Vanha virhe");

  // A date that is refused before anything is sent
  await page.locator("#rep-start").fill("32.1.2026");
  await page.locator("#btn-preview-report").click();
  await expect(page.locator("#toast")).toContainText("Virheellinen alkupäivämäärä");
  await expect(preview).toHaveText(hint);
});

test("pressing save twice makes one invoice and one customer", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(() => {
    const t = window.__kirjaTest;
    t.saves = [];
    const invoke = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (cmd, args) => {
      if (cmd !== "save_invoice_draft" && cmd !== "save_contact") return invoke(cmd, args);
      t.saves.push(cmd);
      await new Promise((done) => setTimeout(done, 50));
      if (t.failSave) throw "Levy on täynnä.";
      const saved = structuredClone(t.snapshot);
      const invoice = { invoice_number: 1001, reference_number: "10016" };
      return cmd === "save_contact" ? saved : { snapshot: saved, invoice };
    };
  });
  const saves = () => page.evaluate(() => window.__kirjaTest.saves.splice(0));
  const submitTwice = (id) =>
    page.evaluate((id) => {
      document.getElementById(id).requestSubmit();
      document.getElementById(id).requestSubmit();
    }, id);
  const toast = page.locator("#toast");
  await page.keyboard.press("F9");
  await page.locator("#btn-new-invoice").click();
  await page.locator("#inv-buyer-name").fill("Eka Oy");
  const line = page.locator("#inv-lines-body tr").first();
  await line.locator(".inv-l-desc").fill("Työ");
  await line.locator(".inv-l-qty").fill("1");
  await line.locator(".inv-l-price").fill("10");
  // After an error it can be saved again.
  await page.evaluate(() => (window.__kirjaTest.failSave = true));
  await submitTwice("invoice-editor-card");
  await expect(toast).toContainText("Levy on täynnä.");
  expect(await saves()).toEqual(["save_invoice_draft"]);
  await page.evaluate(() => (window.__kirjaTest.failSave = false));
  await submitTwice("invoice-editor-card");
  await expect(page.locator("#invoice-editor-card")).toBeHidden();
  expect(await saves()).toEqual(["save_invoice_draft"]);

  await page.locator("#btn-open-contacts").click();
  await page.locator("#ct-name").fill("Uusi Oy");
  await submitTwice("contact-add-form");
  await expect(toast).toHaveText("Asiakas tallennettu.");
  expect(await saves()).toEqual(["save_contact"]);
});

test("an account opened during a save stays open", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.evaluate(() => {
    const invoke = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (cmd, args) => {
      if (cmd !== "update_account") return invoke(cmd, args);
      await new Promise((done) => (window.__answer = done));
      return structuredClone(window.__kirjaTest.snapshot);
    };
    const account = (code) => snapshot.accounts.find((a) => a.code === code);
    openAccountDialog(account("1910"));
    document.getElementById("account-form").requestSubmit();
    document.getElementById("account-dialog").close();
    openAccountDialog(account("1701"));
  });
  const dialog = page.locator("#account-dialog");
  await page.locator("#acc-name").fill("Uusi nimi");
  await page.waitForFunction(() => window.__answer);
  await page.evaluate(() => window.__answer());
  await expect(page.locator("#toast")).toContainText("Tili 1910");
  await expect(dialog).toBeVisible();
  await expect(page.locator("#acc-name")).toHaveValue("Uusi nimi");
  // Without another one it closes as usual.
  await page.evaluate(() => {
    window.__answer = null;
    document.getElementById("account-form").requestSubmit();
  });
  await page.waitForFunction(() => window.__answer);
  await page.evaluate(() => window.__answer());
  await expect(dialog).toBeHidden();
});

test.describe("a voucher in F2 keeps its lines", () => {
  test.use({ backend: { tlkPlan, confirm: true } });

  test("when something else is booked or imported", async ({ app }) => {
    const { page, snapshot } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    const lines = () => page.evaluate(() => entryRowsState());
    const reverse = async () => {
      await page.keyboard.press("F3");
      await page.locator(".btn-reverse").first().click();
      const dialog = page.locator("#reverse-voucher-dialog");
      await dialog.getByRole("button", { name: "Kirjaa korjaustosite" }).click();
      await expect(dialog).toBeHidden();
      await expect(page.locator("#toast")).toContainText("luotu");
    };
    const importTappio = async () => {
      await page.keyboard.press("F6");
      await page.locator('[data-import-tab="tlk"]').click();
      await page.evaluate(() => (document.getElementById("imp-tlk-path").value = "/demo/a.tlk"));
      await page.locator("#btn-preview-tlk").click();
      await page.locator("#btn-tlk-review-commit").click();
      await expect(page.locator("#toast")).toContainText("Tappio-tuonti valmis");
    };

    // A new voucher
    await page.keyboard.press("F2");
    await page.locator("#v-lines-body .line-account").first().fill("1910");
    await page.locator("#v-lines-body .line-debit").first().fill("10,00");
    let before = await lines();
    await reverse();
    expect(await lines()).toBe(before);
    await importTappio();
    expect(await lines()).toBe(before);

    // A draft, also when the whole view is refreshed
    await page.keyboard.press("F8");
    await page.locator(".btn-edit-draft").first().click();
    before = await lines();
    await importTappio();
    expect(await lines()).toBe(before);
    await page.evaluate(() => applySnapshot(structuredClone(window.__kirjaTest.snapshot)));
    expect(await lines()).toBe(before);
    await expect(page.locator("#editing-draft-banner")).not.toHaveClass(/hidden/);
  });
});

test("the report leaves the screen when the fiscal year or the ledger changes", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.keyboard.press("F5");
  const preview = page.locator("#report-preview");
  const hint = await preview.textContent();
  await page.evaluate(() => (window.__kirjaTest.onPreviewReport = async () => "Vanha raportti"));
  const show = async () => {
    await page.locator("#btn-preview-report").click();
    await expect(preview).toHaveText("Vanha raportti");
  };
  const refresh = (change) =>
    page.evaluate((change) => {
      const t = window.__kirjaTest;
      t.snapshot = { ...structuredClone(t.snapshot), ...change };
      applySnapshot(t.snapshot);
    }, change);
  await show();
  await refresh({});
  await expect(preview).toHaveText("Vanha raportti");
  await refresh({ active_fiscal_year_id: "fy-muu" });
  await expect(preview).toHaveText(hint);
  await refresh({ active_fiscal_year_id: snapshot.active_fiscal_year_id });
  await show();
  await refresh({ file_path: "/muu/kopio.kirja" });
  await expect(preview).toHaveText(hint);

  // A report that was asked for before the change
  await page.evaluate(() => {
    const t = window.__kirjaTest;
    t.onPreviewReport = () => new Promise((resolve) => (t.answer = resolve));
  });
  await page.locator("#btn-preview-report").click();
  await page.waitForFunction(() => window.__kirjaTest.answer);
  await refresh({ file_path: "/muu/toinen.kirja" });
  await page.evaluate(async () => {
    window.__kirjaTest.answer("Vanha raportti");
    await new Promise((r) => setTimeout(r, 50));
  });
  await expect(preview).toHaveText(hint);
});

test("pressing save twice makes one draft", async ({ app }) => {
  const { page, snapshot } = app;
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  await page.keyboard.press("F2");
  await page.locator("#v-desc").fill("Kahvit");
  const rows = page.locator("#v-lines-body tr");
  await rows.nth(0).locator(".line-account").fill("1910");
  await rows.nth(0).locator(".line-debit").fill("10,00");
  await rows.nth(1).locator(".line-account").fill("1701");
  await rows.nth(1).locator(".line-credit").fill("10,00");
  await page.evaluate(() => {
    const save = document.getElementById("btn-save-draft");
    save.click();
    save.click();
    // Neither is it booked while it is being saved.
    document.getElementById("voucher-form").requestSubmit();
  });
  await expect(page.locator("#toast")).toContainText("Tositeluonnos tallennettu");
  expect(await app.calls("save_staged_voucher")).toHaveLength(1);
  expect(await app.calls("commit_voucher")).toHaveLength(0);
  // The next voucher can be saved as usual.
  await expect(page.locator("#v-desc")).toBeFocused();
  await page.locator("#v-desc").fill("Pullat");
  await rows.nth(0).locator(".line-account").fill("1910");
  await rows.nth(0).locator(".line-debit").fill("5,00");
  await rows.nth(1).locator(".line-account").fill("1701");
  await rows.nth(1).locator(".line-credit").fill("5,00");
  await page.locator("#btn-save-draft").click();
  await expect.poll(async () => (await app.calls("save_staged_voucher")).length).toBe(2);
});

test.describe("VAT in voucher entry", () => {
  const rowsOf = (page) => page.locator("#v-lines-body tr");
  const values = (page) =>
    rowsOf(page).evaluateAll((rows) =>
      rows.map((tr) =>
        ["account", "debit", "credit", "vat", "vat-amount"].map((f) => tr.querySelector(`.line-${f}`).value).join("|")
      )
    );
  const openEntry = async ({ page, snapshot }) => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F2");
    await page.locator("#v-date").fill("12.03.2026");
    await page.locator("#v-desc").fill("Ostos");
  };

  test("a purchase is entered from its total with the keyboard", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await rowsOf(page).first().locator(".line-account").focus();
    await page.keyboard.type("7650");
    await page.keyboard.press("Tab");
    await page.keyboard.type("125,50");
    await page.keyboard.press("Alt+v");
    await expect.poll(() => values(page)).toEqual([
      "7650|100,00||OSTO255|25,50",
      "1763|25,50|||",
      "||||",
    ]);
    // The focus stays where the user was.
    await expect(rowsOf(page).first().locator(".line-debit")).toBeFocused();
    await page.keyboard.press("Alt+b");
    await page.keyboard.type("1910");
    await expect(page.locator("#balance-pill")).toHaveClass(/ balanced/);
    await page.keyboard.press("ControlOrMeta+Enter");
    await expect.poll(async () => (await app.calls("commit_voucher")).length).toBe(1);
    const [{ args }] = await app.calls("commit_voucher");
    expect(
      args.draft.lines.map((l) => [l.account_code, l.side, l.amount, l.vat_code, l.vat_rate, l.vat_amount]),
    ).toEqual([
      ["7650", "debit", "100.00", "OSTO255", "25.5", "25.50"],
      ["1763", "debit", "25.50", null, null, null],
      ["1910", "credit", "125.50", null, null, null],
    ]);
  });

  test("a sale is entered from its net amount, also with the button", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const [bank, sale] = [rowsOf(page).nth(0), rowsOf(page).nth(1)];
    await sale.locator(".line-account").fill("3000");
    await sale.locator(".line-credit").fill("100");
    await bank.locator(".line-account").fill("1910");
    // The current row has no VAT, so the only one with a code is meant.
    await page.locator("#btn-add-vat").click();
    await expect.poll(() => values(page)).toEqual([
      "1910||||",
      "3000||100,00|ALV255|25,50",
      "2939||25,50||",
    ]);
    // Pressing again adds nothing, and after a change the VAT line is replaced.
    await page.locator("#btn-add-vat").click();
    await expect(page.locator("#toast")).toContainText("jo lisätty");
    await expect(rowsOf(page)).toHaveCount(3);
    await sale.locator(".line-credit").fill("200");
    await page.keyboard.press("Alt+Shift+V");
    await expect.poll(() => values(page)).toEqual([
      "1910||||",
      "3000||200,00|ALV255|51,00",
      "2939||51,00||",
    ]);
  });

  test("reverse charge gets the tax and the deduction", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const row = rowsOf(page).first();
    await row.locator(".line-account").fill("4110");
    await row.locator(".line-debit").fill("100");
    await page.keyboard.press("Alt+v");
    await expect.poll(() => values(page)).toEqual([
      "4110|100,00||EU-PALV255|25,50",
      "1763|25,50|||",
      "2939||25,50||",
      "||||",
    ]);
    // Without a right to deduct, the tax is a cost. It gets no VAT code from the cost account.
    await expect(page.locator("#toast")).toContainText("vaihda rivin 1763 tiliksi");
    await rowsOf(page).nth(1).locator(".line-account").fill("");
    await rowsOf(page).nth(1).locator(".line-account").fill("4110");
    await rowsOf(page).nth(3).locator(".line-account").fill("1910");
    await rowsOf(page).nth(3).locator(".line-credit").fill("100,00");
    await expect(page.locator("#balance-pill")).toHaveClass(/ balanced/);
    expect(await values(page)).toEqual([
      "4110|100,00||EU-PALV255|25,50",
      "4110|25,50|||",
      "2939||25,50||",
      "1910||100,00||",
    ]);
  });

  test("the code follows the account until the user chooses one", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const row = rowsOf(page).first();
    const code = row.locator(".line-vat");
    const vat = row.locator(".line-vat-amount");
    await expect(vat).toBeDisabled();
    await row.locator(".line-account").fill("7800");
    await expect(code).toHaveValue("OSTO135");
    await expect(vat).toBeEnabled();
    await page.locator("#v-date").fill("12.03.2025");
    await page.locator("#v-date").blur();
    await expect(code).toHaveValue("OSTO14");
    await row.locator(".line-account").fill("1910");
    await expect(code).toHaveValue("");
    await expect(vat).toBeDisabled();
    // Allowances have their own account, and no VAT.
    await row.locator(".line-account").fill("7810");
    await expect(code).toHaveValue("");
    await row.locator(".line-account").fill("7800");
    await expect(code).toHaveValue("OSTO14");
    await code.selectOption("");
    await row.locator(".line-debit").fill("50");
    await row.locator(".line-account").fill("7650");
    await expect(code).toHaveValue("");
    await page.keyboard.press("Alt+v");
    await expect(page.locator("#toast")).toContainText("ALV-koodi");
    await expect(code).toBeFocused();
    await expect(rowsOf(page)).toHaveCount(2);
  });

  test("booking waits for the code, and a refusal is shown", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await page.evaluate(() => {
      window.__kirjaTest.beforeLineVat = () => new Promise((done) => setTimeout(done, 200));
      window.__kirjaTest.failPostVat = "Tili <b>1763</b> ei ole käytössä.";
    });
    const rows = rowsOf(page);
    await rows.nth(0).locator(".line-account").fill("7650");
    await rows.nth(0).locator(".line-debit").fill("10");
    await rows.nth(1).locator(".line-account").fill("1910");
    await rows.nth(1).locator(".line-credit").fill("10");
    await page.keyboard.press("Alt+v");
    await expect(page.locator("#toast")).toHaveText("Tili <b>1763</b> ei ole käytössä.");
    expect((await values(page))[0]).toBe("7650|10||OSTO255|2,55");
    await rows.nth(0).locator(".line-debit").fill("20");
    await rows.nth(1).locator(".line-credit").fill("20");
    await page.keyboard.press("ControlOrMeta+Enter");
    await expect.poll(async () => (await app.calls("commit_voucher")).length).toBe(1);
    const [{ args }] = await app.calls("commit_voucher");
    expect(args.draft.lines[0]).toMatchObject({ amount: "20.00", vat_code: "OSTO255", vat_amount: "5.10" });
  });

  test("the VAT of a refund is negative on its line", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const row = rowsOf(page).first();
    await row.locator(".line-account").fill("7650");
    await row.locator(".line-credit").fill("125,50");
    await page.keyboard.press("Alt+v");
    await expect.poll(() => values(page)).toEqual(["7650||100,00|OSTO255|-25,50", "1763||25,50||", "||||"]);
  });

  // The answer about the VAT lines comes only when the test says so.
  const holdPosting = (page) =>
    page.evaluate(() => {
      window.__kirjaTest.beforePostVat = () => new Promise((done) => (window.__answerPosting = done));
    });
  const answerPosting = async (page) => {
    await page.waitForFunction(() => window.__answerPosting);
    await page.evaluate(() => window.__answerPosting());
  };
  const fillPurchase = async (page) => {
    await rowsOf(page).nth(0).locator(".line-account").fill("7650");
    await rowsOf(page).nth(0).locator(".line-debit").fill("125,50");
    await rowsOf(page).nth(1).locator(".line-account").fill("1910");
    await rowsOf(page).nth(1).locator(".line-credit").fill("125,50");
    await rowsOf(page).nth(0).locator(".line-debit").focus();
  };

  for (const [name, command, press] of [
    ["booking", "commit_voucher", (page) => page.keyboard.press("ControlOrMeta+Enter")],
    ["saving a draft", "save_staged_voucher", (page) => page.locator("#btn-save-draft").click()],
  ]) {
    test(`${name} waits for the VAT lines`, async ({ app }) => {
      const { page } = app;
      await openEntry(app);
      await holdPosting(page);
      await fillPurchase(page);
      await page.keyboard.press("Alt+v");
      await press(page);
      await page.waitForFunction(() => window.__answerPosting);
      await page.waitForTimeout(100);
      expect(await app.calls(command)).toHaveLength(0);
      await answerPosting(page);
      await expect.poll(async () => (await app.calls(command)).length).toBe(1);
      const [{ args }] = await app.calls(command);
      expect((args.draft ?? args.input).lines.map((l) => [l.account_code, l.amount, l.vat_amount])).toEqual([
        ["7650", "100.00", "25.50"],
        ["1763", "25.50", null],
        ["1910", "125.50", null],
      ]);
    });
  }

  test("nothing is booked if the VAT lines could not be added", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await holdPosting(page);
    await fillPurchase(page);
    // Refused by the backend.
    await page.evaluate(() => (window.__kirjaTest.failPostVat = "Tili 1763 ei ole käytössä."));
    await page.keyboard.press("Alt+v");
    await page.keyboard.press("ControlOrMeta+Enter");
    await answerPosting(page);
    await expect(page.locator("#toast")).toHaveText("Tili 1763 ei ole käytössä.");
    // The line was changed meanwhile.
    await page.evaluate(() => {
      window.__kirjaTest.failPostVat = null;
      window.__answerPosting = null;
    });
    await page.keyboard.press("Alt+v");
    await page.waitForFunction(() => window.__answerPosting);
    await rowsOf(page).nth(0).locator(".line-debit").fill("251");
    await rowsOf(page).nth(1).locator(".line-credit").fill("251");
    await page.keyboard.press("ControlOrMeta+Enter");
    await answerPosting(page);
    await expect(page.locator("#toast")).toContainText("Rivi muuttui");
    await page.waitForTimeout(100);
    expect(await app.calls("commit_voucher")).toHaveLength(0);
    // Without the VAT help the voucher can be booked as it is.
    await page.keyboard.press("ControlOrMeta+Enter");
    await expect.poll(async () => (await app.calls("commit_voucher")).length).toBe(1);
  });

  test("booking also waits for the VAT of a line that is edited meanwhile", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await fillPurchase(page);
    await expect(rowsOf(page).nth(0).locator(".line-vat-amount")).toHaveValue("32,00");
    await page.evaluate(() => {
      window.__waiting = [];
      window.__kirjaTest.beforeLineVat = () => new Promise((done) => window.__waiting.push(done));
    });
    const waiting = (n) => page.waitForFunction((count) => window.__waiting.length === count, n);
    await rowsOf(page).nth(0).locator(".line-debit").fill("100");
    await waiting(1);
    await page.keyboard.press("ControlOrMeta+Enter");
    // The bank line gets a code only now, and its answer comes last.
    await rowsOf(page).nth(1).locator(".line-account").fill("3000");
    await waiting(2);
    await rowsOf(page).nth(1).locator(".line-credit").fill("100");
    await page.evaluate(() => window.__waiting[0]());
    await page.waitForTimeout(100);
    expect(await app.calls("commit_voucher")).toHaveLength(0);
    await page.evaluate(() => window.__waiting[1]());
    await waiting(3);
    await page.evaluate(() => window.__waiting[2]());
    await expect.poll(async () => (await app.calls("commit_voucher")).length).toBe(1);
    const [{ args }] = await app.calls("commit_voucher");
    expect(args.draft.lines.map((l) => [l.account_code, l.vat_code, l.vat_amount])).toEqual([
      ["7650", "OSTO255", "25.50"],
      ["3000", "ALV255", "25.50"],
    ]);
  });

  test("an amount typed before the answer gets the rate of the new code", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const row = rowsOf(page).first();
    await row.locator(".line-account").fill("7650");
    await row.locator(".line-debit").fill("100");
    await expect(row.locator(".line-vat-amount")).toHaveValue("25,50");
    await page.evaluate(() => {
      window.__kirjaTest.beforeLineVat = () => new Promise((done) => (window.__answerVat = done));
    });
    await row.locator(".line-vat").selectOption("OSTO135");
    await page.waitForFunction(() => window.__answerVat);
    await row.locator(".line-vat-amount").fill("13,49");
    await page.evaluate(() => window.__answerVat());
    const [saved] = await savedLines(app);
    expect([saved.vat_code, saved.vat_rate, saved.vat_amount]).toEqual(["OSTO135", "13.5", "13.49"]);
  });

  test("Alt+B also fills in the VAT of the line", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const [bank, sale] = [rowsOf(page).nth(0), rowsOf(page).nth(1)];
    await bank.locator(".line-account").fill("1910");
    await bank.locator(".line-debit").fill("100");
    await sale.locator(".line-account").fill("3000");
    await expect(sale.locator(".line-vat")).toHaveValue("ALV255");
    await page.keyboard.press("Alt+b");
    await expect.poll(() => values(page)).toEqual(["1910|100|||", "3000||100,00|ALV255|25,50"]);
  });

  test("the VAT amount of the receipt can be typed", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const row = rowsOf(page).first();
    await row.locator(".line-account").fill("7650");
    await row.locator(".line-debit").fill("125,50");
    await expect(row.locator(".line-vat-amount")).toHaveValue("32,00");
    await row.locator(".line-vat-amount").fill("25,49");
    await page.keyboard.press("Alt+v");
    await expect.poll(() => values(page)).toEqual(["7650|100,01||OSTO255|25,49", "1763|25,49|||", "||||"]);
  });

  const line = (account_code, side, amount, vat = {}) => ({
    account_code, side, amount, description: null, vat_code: null, vat_rate: null, vat_amount: null, ...vat,
  });
  const openDraft = async (app, lines) => {
    const { page } = app;
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await page.evaluate((l) => {
      window.__kirjaTest.snapshot.staged_vouchers[0].draft.lines = l;
    }, lines);
    await page.keyboard.press("F8");
    await page.locator(".btn-edit-draft").first().click();
    await expect(rowsOf(page)).toHaveCount(lines.length);
  };
  const savedLines = async (app) => {
    const before = (await app.calls("save_staged_voucher")).length;
    await app.page.locator("#btn-save-draft").click();
    await expect.poll(async () => (await app.calls("save_staged_voucher")).length).toBe(before + 1);
    return (await app.calls("save_staged_voucher")).at(-1).args.input.lines;
  };

  // Opens the first draft of the snapshot while something else waits, like *Muokkaa* in F8.
  const otherLines = [line("6700", "debit", "7.00"), line("1910", "credit", "7.00")];
  const expectOtherDraft = async (page, message) => {
    await expect(page.locator("#toast")).toHaveText(message);
    await expect(page.locator("#v-desc")).toHaveValue("Toinen luonnos");
    await expect.poll(() => values(page)).toEqual(["6700|7,00|||", "1910||7,00||"]);
    await expect(page.locator("#editing-draft-banner")).toBeVisible();
  };
  const giveOtherDraft = (page) =>
    page.evaluate((lines) => {
      const [item] = window.__kirjaTest.snapshot.staged_vouchers;
      Object.assign(item.draft, { description: "Toinen luonnos", lines });
      window.__openOther = () => loadDraftIntoEntryForm(structuredClone(item));
    }, otherLines);
  const booked = async (app) => [
    ...(await app.calls("commit_voucher")),
    ...(await app.calls("commit_staged_voucher")),
  ];

  for (const [name, press, message] of [
    ["booking", (page) => page.keyboard.press("ControlOrMeta+Enter"), "Lomakkeen tosite vaihtui. Mitään ei kirjattu."],
    ["saving a draft", (page) => page.locator("#btn-save-draft").click(), "Lomakkeen tosite vaihtui. Mitään ei tallennettu."],
  ]) {
    test(`${name} stops if another draft is opened while the VAT is awaited`, async ({ app }) => {
      const { page } = app;
      await openEntry(app);
      await giveOtherDraft(page);
      await fillPurchase(page);
      await expect(rowsOf(page).nth(0).locator(".line-vat-amount")).toHaveValue("32,00");
      await page.evaluate(() => {
        window.__kirjaTest.beforeLineVat = () => new Promise((done) => (window.__answerVat = done));
      });
      await rowsOf(page).nth(0).locator(".line-debit").fill("100");
      await rowsOf(page).nth(1).locator(".line-credit").fill("100");
      await page.waitForFunction(() => window.__answerVat);
      await press(page);
      await page.evaluate(() => window.__openOther());
      await page.evaluate(() => window.__answerVat());
      await expectOtherDraft(page, message);
      expect(await booked(app)).toHaveLength(0);
      expect(await app.calls("save_staged_voucher")).toHaveLength(0);
    });

    test(`${name} stops if another draft is opened while the VAT lines are awaited`, async ({ app }) => {
      const { page } = app;
      await openEntry(app);
      await giveOtherDraft(page);
      await holdPosting(page);
      await fillPurchase(page);
      await page.keyboard.press("Alt+v");
      await press(page);
      await page.waitForFunction(() => window.__answerPosting);
      await page.evaluate(() => window.__openOther());
      await answerPosting(page);
      await expectOtherDraft(page, message);
      expect(await booked(app)).toHaveLength(0);
      expect(await app.calls("save_staged_voucher")).toHaveLength(0);
    });
  }

  test("VAT lines are not added to a draft that is opened meanwhile", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await giveOtherDraft(page);
    await page.evaluate(() => {
      window.__waiting = [];
      window.__kirjaTest.beforeLineVat = () => new Promise((done) => window.__waiting.push(done));
    });
    await rowsOf(page).nth(0).locator(".line-account").fill("7650");
    await page.keyboard.press("Alt+v");
    await page.waitForFunction(() => window.__waiting.length);
    await page.evaluate(() => window.__openOther());
    await page.evaluate(() => window.__waiting.forEach((done) => done()));
    await expectOtherDraft(page, "Lomakkeen tosite vaihtui. ALV-rivejä ei lisätty.");
    expect(await app.calls("post_entry_line_vat")).toHaveLength(0);
  });

  test("booking stops if another draft is opened during the VAT question", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await giveOtherDraft(page);
    await fillPurchase(page);
    await page.evaluate(() => {
      const t = window.__kirjaTest;
      t.vatWarnings = ["ALV eroaa."];
      t.confirm = true;
      t.beforeConfirm = async () => window.__openOther();
    });
    await page.keyboard.press("ControlOrMeta+Enter");
    await expectOtherDraft(page, "Lomakkeen tosite vaihtui. Mitään ei kirjattu.");
    expect(await booked(app)).toHaveLength(0);
    expect(await app.calls("save_staged_voucher")).toHaveLength(0);
  });

  test("a draft that is replaced while it is saved is not booked", async ({ app }) => {
    const { page } = app;
    await openDraft(app, [line("7650", "debit", "9.00"), line("1910", "credit", "9.00")]);
    await giveOtherDraft(page);
    await page.evaluate(() => {
      window.__kirjaTest.beforeSaveDraft = async () => window.__openOther();
    });
    await page.keyboard.press("ControlOrMeta+Enter");
    await expectOtherDraft(page, "Lomakkeen tosite vaihtui. Luonnos tallennettiin, mutta sitä ei kirjattu.");
    expect(await app.calls("save_staged_voucher")).toHaveLength(1);
    expect(await booked(app)).toHaveLength(0);
  });

  test("saving does not empty a draft that is opened meanwhile", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await giveOtherDraft(page);
    await fillPurchase(page);
    await page.evaluate(() => {
      window.__kirjaTest.beforeSaveDraft = async () => window.__openOther();
    });
    await page.locator("#btn-save-draft").click();
    await expectOtherDraft(page, "Tositeluonnos tallennettu (Luonnokset — F8).");
    expect((await app.calls("save_staged_voucher"))[0].args.input.description).toBe("Ostos");
  });

  const partlyDeductible = [
    line("7650", "debit", "100.00", { vat_code: "OSTO255", vat_rate: "25.5", vat_amount: "12.75" }),
    line("4000", "credit", "10.00", { vat_code: "OSTO255", vat_rate: "25.5", vat_amount: "-2.50" }),
    line("3000", "credit", "102.75", { vat_amount: "1.00" }),
    line("1763", "debit", "12.75"),
  ];

  test("a draft keeps the VAT amounts it gave", async ({ app }) => {
    await openDraft(app, partlyDeductible);
    const row = rowsOf(app.page).first();
    await expect(row.locator(".line-vat-amount")).toHaveValue("12,75");
    await row.locator(".line-desc").fill("Puhelin");
    const lines = await savedLines(app);
    expect(lines).toEqual([{ ...partlyDeductible[0], description: "Puhelin" }, ...partlyDeductible.slice(1)]);
    expect(await app.calls("entry_line_vat")).toHaveLength(0);
  });

  test("changing a draft line recalculates its VAT and tells what it was", async ({ app }) => {
    await openDraft(app, partlyDeductible);
    const [purchase, , sale] = await rowsOf(app.page).all();
    await purchase.locator(".line-debit").fill("200");
    await expect(purchase.locator(".line-vat-amount")).toHaveValue("51,00");
    await expect(purchase.locator(".line-vat-note")).toHaveText("oli 12,75");
    await purchase.locator(".line-vat").selectOption("OSTO135");
    await expect(purchase.locator(".line-vat-amount")).toHaveValue("27,00");
    await expect(purchase.locator(".line-vat-note")).toHaveText("oli 12,75");
    // A line without a code does not get one when only its amount changes.
    await sale.locator(".line-credit").fill("50");
    await expect(sale.locator(".line-vat-note")).toHaveText("oli 1,00");
    const lines = await savedLines(app);
    expect(lines[0]).toMatchObject({ amount: "200.00", vat_code: "OSTO135", vat_rate: "13.5", vat_amount: "27.00" });
    expect(lines[1]).toEqual(partlyDeductible[1]);
    expect(lines[2]).toMatchObject({ vat_code: null, vat_rate: null, vat_amount: null });
  });

  for (const width of [1024, 1280]) {
    test(`the form fits in ${width} px`, async ({ app }) => {
      const { page } = app;
      await page.setViewportSize({ width, height: 800 });
      await openEntry(app);
      const row = rowsOf(page).first();
      await row.locator(".line-account").fill("4110");
      await row.locator(".line-debit").fill("1234567,89");
      await expect(row.locator(".line-vat-amount")).toHaveValue("314814,81");
      const cut = await page.evaluate(() =>
        [...document.querySelectorAll("#v-lines-body input, #voucher-form")]
          .filter((el) => !el.placeholder?.startsWith("Valinnainen") && el.scrollWidth > el.clientWidth + 1)
          .map((el) => el.className || el.id)
      );
      expect(cut).toEqual([]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    });
  }
});

test.describe("account fields", () => {
  const list = (page) => page.locator("#account-list");
  const options = (page) => page.locator("#account-list .account-option");
  const selected = (page) => page.locator('#account-list [aria-selected="true"]');
  const openEntry = async ({ page, snapshot }) => {
    await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
    await page.keyboard.press("F2");
    return page.locator("#v-lines-body .line-account").first();
  };

  test("find an account by name and choose it with the keyboard", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await field.focus();
    await expect(list(page)).toBeHidden();
    await page.keyboard.type("PANKKI");
    await expect(options(page)).toHaveText(["1910 Pankkitili", "1920 Pankkitili 2 / Säästötili", "8420 Pankki- ja maksuliikennemaksut"]);
    await expect(selected(page)).toHaveText("1910 Pankkitili");
    await expect(field).toHaveAttribute("aria-expanded", "true");
    await expect(field).toHaveAttribute("aria-activedescendant", "account-option-0");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(field).toHaveValue("1920");
    await expect(field).toBeFocused();
    await expect(field).toHaveAttribute("aria-expanded", "false");
    await expect(list(page)).toBeHidden();
    // Every word counts, in any order, also with ä, and Tab goes on to the amount.
    await field.fill("tili SÄÄSTÖ");
    await expect(options(page)).toHaveText(["1920 Pankkitili 2 / Säästötili"]);
    await page.keyboard.press("Tab");
    await expect(field).toHaveValue("1920");
    await expect(page.locator("#v-lines-body .line-debit").first()).toBeFocused();
    await expect(list(page)).toBeHidden();
  });

  test("the VAT code follows an account found by name", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await field.focus();
    await page.keyboard.type("pienhank");
    await page.keyboard.press("Tab");
    await expect(field).toHaveValue("7650");
    await expect(page.locator("#v-lines-body .line-vat").first()).toHaveValue("OSTO255");
  });

  test("a typed number is never changed to another one", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    for (const [typed, key] of [["191", "Tab"], ["191", "Enter"], ["1910", "Tab"], ["1910", "Enter"], ["1911", "Tab"]]) {
      await field.fill(typed);
      await page.keyboard.press(key);
      await expect(field).toHaveValue(typed);
      await expect(list(page)).toBeHidden();
    }
    await field.fill("19");
    await expect(options(page).first()).toHaveText("1901 Kassa");
    await expect(selected(page)).toHaveCount(0);
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("ArrowDown");
    await expect(selected(page)).toHaveText("1901 Kassa");
    await page.keyboard.press("Tab");
    await expect(field).toHaveValue("1901");
  });

  test("a typed number with letters is not changed either", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await page.evaluate(async () => {
      window.__kirjaTest.snapshot.accounts.find((a) => a.code === "8600").code = "K100";
      await refreshSnapshotIfChanged({ force: true });
    });
    for (const typed of ["K10", "k10"]) {
      await field.fill(typed);
      await expect(options(page)).toHaveText(["K100 Toimistotarvikkeet ja posti"]);
      await expect(selected(page)).toHaveCount(0);
      await page.keyboard.press("Tab");
      await expect(field).toHaveValue(typed);
    }
  });

  test("a screen reader hears how many accounts were found and which one was chosen", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    const status = page.locator("#account-status");
    await field.fill("pankki");
    await expect(status).toHaveText("3 tiliä");
    await expect(status).toHaveRole("status");
    await field.fill("kassa");
    await expect(status).toHaveText("1 tili");
    await page.keyboard.press("Enter");
    await expect(status).toHaveText("1901 Kassa");
    await field.fill("ei ole");
    await expect(status).toHaveText("Ei tilejä");
    await field.fill("");
    await expect(status).toHaveText("");
    // Behind an open dialog it would not be read.
    await page.keyboard.press("Alt+m");
    await page.locator("#tr-acc-costs").fill("pankki");
    await expect(page.locator("#travel-dialog #account-status")).toHaveText("3 tiliä");
    // Also when Tab goes on to another account field.
    await page.keyboard.press("Tab");
    await expect(page.locator("#tr-acc-payable")).toBeFocused();
    await expect(status).toHaveText("1910 Pankkitili");
  });

  test("the whole name of an account goes before a longer name", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await page.evaluate(async () => {
      const { accounts } = window.__kirjaTest.snapshot;
      accounts.find((a) => a.code === "1910").name = "Pankkitili OP";
      accounts.find((a) => a.code === "1920").name = "Pankkitili";
      await refreshSnapshotIfChanged({ force: true });
    });
    await field.fill("pankkitili");
    await page.keyboard.press("Tab");
    await expect(field).toHaveValue("1920");
  });

  test("Enter that answers the list does not send the form", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await page.evaluate(() => {
      window.submits = 0;
      document.addEventListener("submit", (e) => {
        e.preventDefault();
        e.stopPropagation();
        window.submits += 1;
      }, true);
    });
    const submits = () => page.evaluate(() => window.submits);
    // The form is not sent without it.
    await page.locator("#v-desc").fill("Ostos");
    // Keeps the account that is already there.
    await field.fill("1910");
    await page.keyboard.press("Escape");
    await page.keyboard.press("ArrowDown");
    await expect(selected(page)).toHaveAttribute("data-code", "1910");
    await page.keyboard.press("Enter");
    await expect(list(page)).toBeHidden();
    await expect(page.locator("#account-status")).toHaveText("1910 Pankkitili");
    // Nothing is chosen in the list of an empty field.
    await field.fill("");
    await field.click();
    await expect(list(page)).toBeVisible();
    await page.keyboard.press("Enter");
    await expect(list(page)).toBeHidden();
    // Held down: the repeated presses come after the list has closed.
    await field.fill("kassa");
    await page.keyboard.down("Enter");
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await expect(field).toHaveValue("1901");
    expect(await submits()).toBe(0);
    // A new press works as in the other fields.
    await page.keyboard.press("Enter");
    expect(await submits()).toBe(1);
  });

  test("booking does not pick an account at the same time", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await field.fill("pankki");
    await page.keyboard.press("ControlOrMeta+Enter");
    await expect(field).toHaveValue("pankki");
    expect(await app.calls("commit_voucher")).toHaveLength(0);
  });

  test("choose an account with the mouse, and leave out headings and accounts not in use", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    const inUse = await page.evaluate(async () => {
      const { accounts } = window.__kirjaTest.snapshot;
      accounts.find((a) => a.code === "1920").is_active = false;
      accounts.find((a) => a.code === "8600").name = "<b>Posti</b>";
      await refreshSnapshotIfChanged({ force: true });
      return accounts.filter((a) => !a.is_heading && a.is_active).length;
    });
    await field.click();
    await expect(options(page)).toHaveCount(inUse);
    await expect(options(page).filter({ hasText: "1920" })).toHaveCount(0);
    await options(page).filter({ hasText: "<b>Posti</b>" }).click();
    await expect(field).toHaveValue("8600");
    await expect(field).toBeFocused();
    await expect(list(page)).toBeHidden();
    // A click on the chosen account shows all of them again, from there.
    await field.click();
    await expect(options(page)).toHaveCount(inUse);
    await expect(selected(page)).toHaveAttribute("data-code", "8600");
    await expect(selected(page)).toBeInViewport();
    await page.locator("#v-desc").click();
    await expect(list(page)).toBeHidden();
  });

  test("in a dialog the list is on top, and Escape closes only the list", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    await page.keyboard.press("Alt+m");
    const field = page.locator("#tr-acc-costs");
    await field.fill("markkin");
    await options(page).first().click();
    await expect(field).toHaveValue("8000");
    await field.fill("matka");
    await expect(list(page)).toBeVisible();
    // Held down a little too long.
    await page.keyboard.down("Escape");
    await page.keyboard.down("Escape");
    await page.keyboard.up("Escape");
    await expect(list(page)).toBeHidden();
    await expect(field).toHaveValue("matka");
    await expect(page.locator("#travel-dialog")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.locator("#travel-dialog")).toBeHidden();
  });

  test("the list does not cover its field in a small window", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await page.setViewportSize({ width: 480, height: 320 });
    await field.click();
    const [a, b] = [await field.boundingBox(), await list(page).boundingBox()];
    expect(b.y >= a.y + a.height || b.y + b.height <= a.y).toBe(true);
    expect(b.x >= 0 && b.x + b.width <= 480 && b.y >= 0 && b.y + b.height <= 320).toBe(true);
  });

  test("all accounts can be looked through from a text that finds none", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await field.fill("2921 + pankx");
    await expect(list(page)).toBeHidden();
    await field.click();
    await expect(options(page).first()).toHaveText("1120 Aineettomat oikeudet ja ohjelmistot");
    await expect(selected(page)).toHaveCount(0);
    await page.keyboard.press("Tab");
    await expect(field).toHaveValue("2921 + pankx");
  });

  test("the list waits while the user is in another window", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await field.fill("pankki");
    // What the browser sends when the window loses the focus and gets it back.
    await field.evaluate((el) => {
      for (const type of ["focusout", "focusin"]) el.dispatchEvent(new FocusEvent(type, { bubbles: true }));
    });
    await page.keyboard.press("Tab");
    await expect(field).toHaveValue("1910");
  });

  test("the usual keys open the list or select the text, and the page does not start to scroll", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await field.fill("1910");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Shift+ArrowUp");
    await expect(list(page)).toBeHidden();
    await page.keyboard.press("Alt+ArrowDown");
    await expect(selected(page)).toHaveAttribute("data-code", "1910");
    await page.keyboard.press("Escape");
    expect(await page.evaluate(() => {
      const { scrollHeight, clientHeight } = document.scrollingElement;
      return scrollHeight - clientHeight;
    })).toBe(0);
  });

  test("an open list closes when the accounts change, but not for other changes", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    const change = (what) => page.evaluate(async (what) => {
      const s = window.__kirjaTest.snapshot;
      if (what === "account") s.accounts.find((a) => a.code === "1910").is_active = false;
      else s.organization.name = "Uusi Oy";
      await refreshSnapshotIfChanged();
    }, what);
    await field.fill("pankki");
    await page.keyboard.press("ArrowDown");
    await change("name");
    await expect(page.locator("#org-subtitle")).toHaveText("Uusi Oy");
    await expect(selected(page)).toHaveAttribute("data-code", "1920");
    await change("account");
    await expect(list(page)).toBeHidden();
    await page.keyboard.press("ArrowDown");
    await expect(options(page)).toHaveCount(2);
  });

  test("the list closes when its field is scrolled out of view", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await page.setViewportSize({ width: 480, height: 320 });
    await field.click();
    await expect(list(page)).toBeVisible();
    await page.locator("#btn-commit-voucher").evaluate((el) => el.scrollIntoView());
    await expect(field).not.toBeInViewport();
    await expect(list(page)).toBeHidden();
  });

  test("the list has room for the names also near the right edge", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    const width = async () => {
      await field.fill("");
      await field.fill("8420");
      return (await list(page).boundingBox()).width;
    };
    const normal = await width();
    await field.evaluate((el) => Object.assign(el.style, { position: "fixed", right: "0", width: "60px" }));
    await width();
    expect(await width()).toBe(normal);
  });

  test("every account field has the list", async ({ app }) => {
    const { page } = app;
    await openEntry(app);
    const fields = await page.evaluate(() =>
      [...document.querySelectorAll("input[data-accounts]")].map((el) => el.id || el.className));
    expect([...new Set(fields)].sort()).toEqual([
      "csv-bank-acct", "csv-credit-acct", "csv-debit-acct", "csv-vat-credit-acct", "csv-vat-debit-acct",
      "imp-camt-bank", "imp-camt-contra", "inv-receivable-acc", "line-account", "pay-inv-bank",
      "tr-acc-allowances", "tr-acc-costs", "tr-acc-payable",
    ]);
    await page.keyboard.press("F9");
    await page.locator("#btn-new-invoice").click();
    // Counts also the submits that a missing field would stop.
    await page.locator("#invoice-editor-card").evaluate((form) => {
      window.submits = 0;
      form.noValidate = true;
      form.addEventListener("submit", (e) => {
        e.preventDefault();
        e.stopImmediatePropagation();
        window.submits += 1;
      }, true);
    });
    const field = page.locator(".inv-l-acc").first();
    await field.fill("veroton");
    await page.keyboard.press("Enter");
    await expect(field).toHaveValue("3100");
    expect(await page.evaluate(() => window.submits)).toBe(0);
    await page.keyboard.press("Enter");
    expect(await page.evaluate(() => window.submits)).toBe(1);
  });

  test("a long word in a name wraps, and the list does not scroll sideways", async ({ app }) => {
    const { page } = app;
    const field = await openEntry(app);
    await page.evaluate(async () => {
      window.__kirjaTest.snapshot.accounts.find((a) => a.code === "8600").name = "W".repeat(100);
      await refreshSnapshotIfChanged({ force: true });
    });
    await field.fill("8600");
    await expect(options(page)).toHaveCount(1);
    expect(await list(page).evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
  });

  test.describe("in imports", () => {
    test.use({ backend: reviewBackend });

    test("choose accounts for a CSV row and its lines", async ({ app }) => {
      const { page } = app;
      await openEntry(app);
      await page.keyboard.press("F6");
      await page.locator("#btn-browse-csv").click();
      await page.locator("#btn-csv-preview").click();
      const target = page.locator(".csv-ev-target").nth(1);
      await target.fill("toimistotarv");
      await page.keyboard.press("Enter");
      await expect(target).toHaveValue("8600");
      await page.locator(".csv-ev-lines").nth(1).click();
      const line = page.locator(".csv-editor-row .led-acc").first();
      await line.fill("kassa");
      await page.keyboard.press("Tab");
      await expect(line).toHaveValue("1901");
      await expect(page.locator(".csv-editor-row .led-debit").first()).toBeFocused();
      // Lines of another row that arrive late do not close the list.
      const other = page.locator(".csv-ev-source").first();
      await other.fill("pankki");
      await page.evaluate(() => openCsvLineEditor(document.querySelectorAll("#csv-events-tbody .csv-ev-lines")[1].closest("tr")));
      await page.keyboard.press("Tab");
      await expect(other).toHaveValue("1910");
      // The list stays at its field when a row appears above it.
      await page.setViewportSize({ width: 1400, height: 1600 });
      await line.evaluate((el) => (el.id = "below"));
      const below = page.locator("#below");
      await below.fill("pankki");
      const gap = async () => {
        const [a, b] = [await below.boundingBox(), await list(page).boundingBox()];
        return Math.min(Math.abs(b.y - a.y - a.height), Math.abs(a.y - b.y - b.height));
      };
      expect(await gap()).toBeLessThan(6);
      const before = (await below.boundingBox()).y;
      await page.evaluate(() => openCsvLineEditor(document.querySelector("#csv-events-tbody tr")));
      await expect.poll(async () => Math.abs((await below.boundingBox()).y - before)).toBeGreaterThan(20);
      await expect.poll(gap).toBeLessThan(6);
      await page.evaluate(() => closeCsvLineEditor(document.querySelector("#csv-events-tbody tr")));
      // Redrawing the lines takes the field away under the list.
      await line.fill("pankki");
      await expect(list(page)).toBeVisible();
      await page.keyboard.press("Alt+n");
      await expect(list(page)).toBeHidden();
    });

    test("find also the accounts of a Tappio file", async ({ app }) => {
      const { page } = app;
      await openEntry(app);
      await page.keyboard.press("F6");
      await page.locator('[data-import-tab="tlk"]').click();
      await page.evaluate(() => (document.getElementById("imp-tlk-path").value = "/demo/a.tlk"));
      await page.locator("#btn-preview-tlk").click();
      await page.locator(".tlk-toggle-lines").first().click();
      const field = page.locator("#tlk-review-tbody .led-acc").first();
      // Among the accounts of the ledger, in the order of the numbers.
      await field.fill("");
      await field.click();
      const codes = await options(page).evaluateAll((els) => els.map((el) => el.dataset.code));
      expect(codes).toContain("7999");
      expect(codes).toEqual([...codes].sort());
      await field.fill("mökki");
      await expect(options(page)).toHaveText(["7999 Mökkikulut"]);
      await page.keyboard.press("Tab");
      await expect(field).toHaveValue("7999");
    });
  });
});

test.describe("own reports", () => {
  const month = {
    name: "Kuukausi",
    rows: [
      { name: "Myynti", source: "accounts", items: "3000-3999", turn_sign: false },
      { name: "Ostot", source: "accounts", items: "4000-4999", turn_sign: true },
      { name: "Tulos", source: "rows", items: "1-2", turn_sign: false },
    ],
  };
  test.use({
    backend: {
      snapshot: { report_templates: [{ id: "rt-1", name: "<b>Kuukausi</b>" }] },
      templates: { "rt-1": month },
      savePath: "/tmp/oma",
      pickedFile: "/tmp/pohja.json",
    },
  });
  const open = async (app) => {
    await expect(app.page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    await app.page.keyboard.press("F5");
  };

  test("is previewed and exported with a comparison period", async ({ app }) => {
    const { page } = app;
    await open(app);
    await expect(page.locator("#rep-compare-start")).toBeHidden();
    // The name comes from the ledger file and is only text.
    await page.locator("#rep-type").selectOption({ label: "<b>Kuukausi</b>" });
    await page.locator("#rep-start").fill("1.2.2026");
    await page.locator("#rep-end").fill("28.2.2026");
    await page.locator("#rep-compare-start").fill("1.1.2026");
    await page.locator("#rep-compare-end").fill("31.1.2026");
    await page.locator("#btn-preview-report").click();
    await expect(page.locator("#report-preview")).toHaveText("Oma raportti rt-1");
    const req = {
      template_id: "rt-1",
      fiscal_year_id: app.snapshot.active_fiscal_year_id,
      start_date: "2026-02-01",
      end_date: "2026-02-28",
      compare_start_date: "2026-01-01",
      compare_end_date: "2026-01-31",
    };
    expect((await app.calls("preview_template_report"))[0].args).toEqual({ req });
    expect(await app.calls("preview_report")).toHaveLength(0);

    await page.locator("#btn-export-pdf").click();
    await expect(page.locator("#toast")).toContainText("/tmp/oma.pdf");
    for (const format of ["csv", "json", "txt"]) {
      await page.locator("#view-reports [data-dropdown-toggle]").click();
      await page.locator(`#btn-export-report-${format}`).click();
      await expect(page.locator("#toast")).toContainText(`/tmp/oma.${format}`);
    }
    const exports = (await app.calls("export_template_report")).map((c) => c.args);
    expect(exports).toEqual(
      ["pdf", "csv", "json", "txt"].map((format) => (
        { ledgerPath: app.snapshot.file_path, req, format, outputPath: `/tmp/oma.${format}` }
      )),
    );

    // The statutory reports have no comparison, CSV or template to edit.
    await page.locator("#rep-type").selectOption("tase");
    await expect(page.locator("#rep-compare-start")).toBeHidden();
    await expect(page.locator("#btn-edit-template")).toBeHidden();
  });

  test("is made with the keyboard, and an error stays in the dialog", async ({ app }) => {
    const { page } = app;
    await open(app);
    await page.locator("#btn-new-template").focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#tpl-name")).toBeFocused();
    await page.keyboard.type("Myynti");
    await page.locator(".tpl-row-name").focus();
    await page.keyboard.type("Kaikki");
    await page.locator(".tpl-row-items").focus();
    await page.keyboard.type("3000-3999");
    await page.locator(".tpl-row-turn").focus();
    await page.keyboard.press("Space");
    await page.evaluate(() => { window.__kirjaTest.failSaveTemplate = "Rivin 1 nimi puuttuu."; });
    await page.locator("#tpl-name").focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#tpl-error")).toHaveText("Rivin 1 nimi puuttuu.");
    await expect(page.locator(".tpl-row-items")).toHaveValue("3000-3999");
    await page.evaluate(() => { window.__kirjaTest.failSaveTemplate = null; });
    await page.keyboard.press("Enter");
    await expect(page.locator("#template-dialog")).toBeHidden();
    const { args } = (await app.calls("save_report_template"))[1];
    expect(args).toEqual({
      ledgerPath: app.snapshot.file_path,
      templateId: null,
      template: {
        name: "Myynti",
        rows: [{ name: "Kaikki", source: "accounts", items: "3000-3999", turn_sign: true }],
      },
    });
    // The new report is chosen and shown.
    await expect(page.locator("#rep-type")).toHaveValue("template:rt-new");
    await expect(page.locator("#report-preview")).toHaveText("Oma raportti rt-new");
  });

  test("does not appear in another ledger that is opened while it is saved", async ({ app }) => {
    const { page } = app;
    await open(app);
    await page.locator("#rep-type").selectOption({ label: "<b>Kuukausi</b>" });
    await page.locator("#btn-edit-template").click();
    await page.locator("#rep-type").evaluate((el) => { el.value = "tase"; });
    await page.evaluate(() => {
      const t = window.__kirjaTest;
      const core = window.__TAURI__.core;
      const real = core.invoke;
      core.invoke = async (name, args) => {
        const res = await real(name, args);
        if (name === "save_report_template") {
          t.beforeSnapshotArrives = async () => {
            t.beforeSnapshotArrives = null;
            // A copy has the same templates.
            const path = "/muu/kopio.kirja";
            t.snapshot = { ...structuredClone(t.snapshot), file_path: path };
            await switchLedger(path);
          };
        }
        return res;
      };
    });
    await page.locator("#tpl-submit").click();
    // Opened only after the template was saved.
    await expect(page.locator("#toast")).toHaveText("Avattiin 'kopio.kirja'.");
    expect(await page.evaluate(() => snapshot.file_path)).toBe("/muu/kopio.kirja");
    await expect(page.locator("#rep-type")).toHaveValue("tase");
    expect(await app.calls("preview_template_report")).toHaveLength(0);
  });

  test("keeps its sums when rows are moved and deleted", async ({ app }) => {
    const { page } = app;
    await open(app);
    await page.locator("#rep-type").selectOption("template:rt-1");
    await page.locator("#btn-edit-template").click();
    const rows = page.locator("#tpl-rows tr");
    const sum = page.locator(".tpl-row-items").last();
    await expect(page.locator(".tpl-row-turn").nth(1)).toBeChecked();
    await page.locator("#tpl-add-row").click();
    await rows.nth(3).locator(".tpl-row-name").fill("Vero");
    await rows.nth(3).locator(".tpl-row-source").selectOption("vat");
    await rows.nth(3).locator(".tpl-row-items").fill("ALV255");
    // The new row goes to the top.
    for (const n of [3, 2, 1]) await rows.nth(n).locator(".tpl-row-up").click();
    await expect(sum).toHaveValue("2-3");
    await rows.nth(1).locator(".tpl-row-delete").click();
    await expect(sum).toHaveValue("2");
    await expect(page.locator(".tpl-row-number")).toHaveText(["1", "2", "3"]);
    await page.locator("#tpl-submit").click();
    await expect(page.locator("#template-dialog")).toBeHidden();
    const { args } = (await app.calls("save_report_template"))[0];
    expect(args.templateId).toBe("rt-1");
    expect(args.template.rows).toEqual([
      { name: "Vero", source: "vat", items: "ALV255", turn_sign: false },
      { name: "Ostot", source: "accounts", items: "4000-4999", turn_sign: true },
      { name: "Tulos", source: "rows", items: "2", turn_sign: false },
    ]);
  });

  test("sums follow their rows with every separator that can be saved", async ({ app }) => {
    const { page } = app;
    await open(app);
    await page.locator("#btn-new-template").click();
    const rows = page.locator("#tpl-rows tr");
    while ((await rows.count()) < 5) await page.locator("#tpl-add-row").click();
    const sum = rows.nth(4).locator(".tpl-row-items");
    await rows.nth(4).locator(".tpl-row-source").selectOption("rows");
    for (const [typed, moved] of [
      ["1;2", "1, 3"],
      ["1 2", "1, 3"],
      ["1 – 2 ; 4,", "1, 3-4"],
      ["1, 2", "1, 3"],
      ["1, x", "1, x"],
    ]) {
      await sum.fill(typed);
      await rows.nth(2).locator(".tpl-row-up").click();
      await expect(sum).toHaveValue(moved);
    }
  });

  test("template is imported, exported and deleted", async ({ app }) => {
    const { page } = app;
    await open(app);
    const menu = async (item) => {
      await page.locator("#view-reports [data-dropdown-toggle]").click();
      await page.locator(item).click();
    };
    await menu("#btn-import-template");
    await expect(page.locator("#rep-type")).toHaveValue("template:rt-imported");
    const ledgerPath = app.snapshot.file_path;
    expect((await app.calls("import_report_template"))[0].args).toEqual({ ledgerPath, path: "/tmp/pohja.json" });
    await menu("#btn-export-template");
    await expect(page.locator("#toast")).toContainText("/tmp/oma.json");
    await menu("#btn-delete-template");
    await expect(page.locator("#toast")).toContainText("'Tuotu' poistettu");
    await expect(page.locator("#rep-type")).toHaveValue("paivakirja");
    await expect(page.locator("#report-preview")).toContainText("Valitse raportti");
    expect((await app.calls("delete_report_template"))[0].args).toEqual({ ledgerPath, templateId: "rt-imported" });
  });
});

test.describe("travel claim", () => {
  const result = (page) => page.locator("#tr-result");

  async function fillTrip(page) {
    await page.locator("#tr-traveller").fill("Testi Matkaaja");
    await page.locator("#tr-purpose").fill("Asiakastapaaminen");
    await page.locator("#tr-destination").fill("Esimerkkikatu 1, Tampere");
    await page.locator("#tr-transport").fill("Oma auto");
    await page.locator("#tr-start-date").fill("3.3.2026");
    await page.locator("#tr-start-time").fill("8");
    await page.locator("#tr-end-date").fill("4.3.2026");
    await page.locator("#tr-end-time").fill("9.00");
  }

  // If the form moved when the calculation adds rows, the click that caused it would miss.
  test("stays in place when the calculated amounts appear", async ({ app }) => {
    const { page } = app;
    await page.setViewportSize({ width: 1400, height: 1150 });
    await page.keyboard.press("F2");
    await page.keyboard.press("Alt+m");
    const before = await page.locator("#tr-per-diem").boundingBox();
    await fillTrip(page);
    await page.locator("#tr-km").fill("120,5");
    await page.locator("#tr-passengers").fill("1");
    await page.locator("#tr-per-diem").check();
    await expect(result(page)).toContainText("Maksetaan");
    expect((await page.locator("#tr-per-diem").boundingBox()).y).toBe(before.y);
  });

  test("is filled in with the keyboard and saved as a draft", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("F2");
    await page.keyboard.press("Alt+m");
    await expect(page.locator("#tr-traveller")).toBeFocused();
    await expect(result(page)).toHaveText("Matkan alku: päivä puuttuu.");
    await expect(page.locator("#tr-acc-allowances")).toHaveValue("7810");
    await fillTrip(page);
    await page.locator("#tr-km").fill("120,5");
    await page.locator("#tr-passengers").fill("1");
    await expect(result(page)).toContainText("Kilometrikorvaus: 120,5 km à 0,55 €66,28 €");
    await expect(result(page)).toContainText("Matkustajan lisä × 1: 120,5 km à 0,04 €4,82 €");
    await expect(page.locator("#tr-days")).toBeHidden();

    await page.locator("#tr-per-diem").check();
    const days = page.locator("#tr-days-body tr");
    await expect(days).toHaveCount(2);
    await expect(days.nth(0)).toContainText("1: 03.03.2026 klo 08.00 – 04.03.2026 klo 08.00");
    await expect(days.nth(1)).toContainText("Ei päivärahaa");
    await days.nth(0).locator(".tr-meals").fill("2");
    await expect(days.nth(0)).toContainText("Kokopäiväraha, puolitettu27,00");
    await expect(days.nth(0).locator(".tr-meals")).toBeFocused();

    await page.locator("#btn-tr-add-cost").click();
    await page.keyboard.type("Hotelli");
    await page.locator(".tr-cost-amount").fill("113,50");
    await expect(page.locator(".tr-cost-vat")).toHaveValue("OSTO135");
    await expect(result(page)).toContainText("Maksetaan matkustajalle1\u00a0238,60 €");
    await page.locator("#tr-submit").click();

    await expect(page.locator("#travel-dialog")).toBeHidden();
    await expect(page.locator("#view-drafts")).toHaveClass(/active/);
    await expect(page.locator("#toast")).toContainText("Matkalasku tallennettu luonnokseksi");
    const [{ args }] = await app.calls("save_travel_claim");
    expect(args).toMatchObject({
      ledgerPath: app.snapshot.file_path,
      claim: {
        traveller: "Testi Matkaaja",
        start_date: "2026-03-03",
        start_time: "8",
        end_date: "2026-03-04",
        kilometres: "120,5",
        passengers: "1",
        per_diem: true,
        free_meals: ["2", ""],
        costs: [{ description: "Hotelli", amount: "113,50" }],
      },
      booking: {
        allowance_account: "7810",
        cost_account: "7800",
        payable_account: "2960",
        cost_vat_codes: ["OSTO135"],
      },
      receiptPaths: [],
    });

    // The next claim starts empty.
    await page.keyboard.press("F2");
    await page.locator("#btn-travel-claim").click();
    await expect(page.locator("#tr-traveller")).toHaveValue("");
    await expect(page.locator("#tr-costs-body tr")).toHaveCount(0);
    await expect(page.locator("#tr-days-body tr")).toHaveCount(0);
  });

  test("a refused claim shows the reason and keeps the form, also after closing it", async ({ app }) => {
    const { page } = app;
    await page.evaluate(() => { window.__kirjaTest.failTravelClaim = "<b>Tili puuttuu.</b>"; });
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await page.locator("#tr-submit").click();
    await expect(page.locator("#tr-error")).toHaveText("<b>Tili puuttuu.</b>");
    await page.keyboard.press("Escape");
    await expect(page.locator("#travel-dialog")).toBeHidden();
    await page.locator("#btn-travel-claim").click();
    await expect(page.locator("#tr-purpose")).toHaveValue("Asiakastapaaminen");
    await expect(page.locator("#tr-error")).toBeHidden();
  });

  test("a VAT code the user chose stays, and others follow the date", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await page.locator("#btn-tr-add-cost").click();
    await page.locator("#btn-tr-add-cost").click();
    const codes = page.locator(".tr-cost-vat");
    await expect(codes.nth(1)).toHaveValue("OSTO135");
    await codes.nth(0).selectOption("OSTO255");
    await page.locator("#tr-end-date").fill("31.12.2025");
    await page.locator("#tr-end-date").blur();
    await expect(codes.nth(1)).toHaveValue("OSTO14");
    await expect(codes.nth(0)).toHaveValue("OSTO255");
    // A trip that ends at midnight is booked on the day before.
    await page.locator("#tr-end-date").fill("1.1.2026");
    await page.locator("#tr-end-date").blur();
    await expect(codes.nth(1)).toHaveValue("OSTO135");
    await page.locator("#tr-end-time").fill("0.00");
    await page.locator("#tr-end-time").blur();
    await expect(codes.nth(1)).toHaveValue("OSTO14");
    // Only codes for purchases.
    await expect(codes.nth(0).locator("option[value=ALV255]")).toHaveCount(0);
  });

  test("meals stay when an answer comes while the user types", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await page.locator("#tr-per-diem").check();
    const meals = page.locator("#tr-days-body .tr-meals");
    await expect(meals).toHaveCount(2);
    await meals.nth(1).fill("2");
    await page.evaluate(() => {
      // The first answer has one day, and comes after the user has typed more.
      const core = window.__TAURI__.core;
      const real = core.invoke;
      core.invoke = async (name, args) => {
        const res = await real(name, args);
        if (name !== "calculate_travel_claim" || args.claim.end_time !== "1") return res;
        const end = document.getElementById("tr-end-time");
        end.value = "10.00";
        end.dispatchEvent(new Event("input", { bubbles: true }));
        return { ...res, days: res.days.slice(0, 1) };
      };
    });
    await page.locator("#tr-end-time").fill("1");
    await expect.poll(async () => (await app.calls("calculate_travel_claim")).at(-1).args.claim.end_time).toBe("10.00");
    expect((await app.calls("calculate_travel_claim")).at(-1).args.claim.free_meals).toEqual(["", "2"]);
  });

  test("saving waits for the VAT code, and nothing can be typed meanwhile", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await page.locator("#btn-tr-add-cost").click();
    await expect(page.locator(".tr-cost-vat")).toHaveValue("OSTO135");
    await page.evaluate(() => {
      const t = window.__kirjaTest;
      t.beforeLineVat = () => new Promise((r) => { t.releaseVat = r; });
      t.beforeSaveTravel = () => new Promise((r) => { t.releaseSave = r; });
      t.failTravelClaim = "Tili puuttuu.";
    });
    await page.locator("#tr-end-date").fill("31.12.2025");
    await page.locator("#tr-submit").click();
    await page.waitForFunction(() => window.__kirjaTest.releaseVat);
    expect(await app.calls("save_travel_claim")).toHaveLength(0);
    await page.evaluate(() => window.__kirjaTest.releaseVat());
    await page.waitForFunction(() => window.__kirjaTest.releaseSave);
    await page.keyboard.type("x");
    await page.evaluate(() => window.__kirjaTest.releaseSave());
    await expect(page.locator("#tr-error")).toHaveText("Tili puuttuu.");
    const [{ args }] = await app.calls("save_travel_claim");
    expect(args.booking.cost_vat_codes).toEqual(["OSTO14"]);
    await expect(page.locator("#tr-purpose")).toHaveValue("Asiakastapaaminen");
    await page.locator("#tr-purpose").fill("Messut");
    await expect(page.locator("#tr-submit")).toBeEnabled();
  });

  test("free meals stay with their day when the trip moves", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await page.locator("#tr-per-diem").check();
    const meals = page.locator("#tr-days-body .tr-meals");
    await expect(meals).toHaveCount(2);
    await meals.nth(0).fill("2");
    await meals.nth(1).fill("1");
    await expect(page.locator("#tr-days-body")).toContainText("puolitettu");
    await page.evaluate(() => {
      const core = window.__TAURI__.core;
      const real = core.invoke;
      core.invoke = async (name, args) => {
        const res = await real(name, args);
        if (name !== "calculate_travel_claim" || args.claim.start_date !== "2026-03-04") return res;
        const later = (iso) => iso.replace("03-04", "03-05").replace("03-03", "03-04");
        return { ...res, days: res.days.map((d) => ({ ...d, start: later(d.start), end: later(d.end) })) };
      };
    });
    await page.evaluate(() => {
      const t = window.__kirjaTest;
      t.releaseDays = [];
      t.beforeTravelCalculation = () => new Promise((r) => { t.releaseDays.push(r); });
    });
    await page.locator("#tr-end-date").fill("5.3.2026");
    await page.locator("#tr-start-date").fill("4.3.2026");
    // Saved before the new days are shown.
    await page.locator("#tr-submit").click();
    await expect(page.locator("#tr-submit")).toBeDisabled();
    await page.evaluate(() => new Promise((r) => { setTimeout(r, 100); }));
    expect(await app.calls("save_travel_claim")).toHaveLength(0);
    await page.evaluate(() => {
      const t = window.__kirjaTest;
      t.beforeTravelCalculation = null;
      t.releaseDays.forEach((r) => r());
    });
    await expect(page.locator("#travel-dialog")).toBeHidden();
    const [{ args }] = await app.calls("save_travel_claim");
    expect(args.claim.free_meals).toEqual(["1", ""]);
  });

  test("does not follow to another ledger that a Tappio import opens", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await page.locator("#btn-tr-add-cost").click();
    await page.keyboard.press("Escape");
    await expect(page.locator("#travel-dialog")).toBeHidden();
    // As commit_tlk_review does it: the new ledger comes only as a snapshot.
    await page.evaluate(() => applySnapshot({ ...snapshot, file_path: "/muu/toinen.kirja" }));
    await expect(page.locator("#tr-traveller")).toHaveValue("");
    await expect(page.locator("#tr-costs-body tr")).toHaveCount(0);
  });

  test("is not saved with an old VAT code when the code cannot be read", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await page.locator("#btn-tr-add-cost").click();
    const code = page.locator(".tr-cost-vat");
    await expect(code).toHaveValue("OSTO135");
    await page.evaluate(() => {
      window.__kirjaTest.beforeLineVat = () => { throw "Levyvirhe."; };
    });
    await page.locator("#tr-end-date").fill("31.12.2025");
    await page.locator("#tr-submit").click();
    await expect(page.locator("#tr-error")).toHaveText("Levyvirhe.");
    expect(await app.calls("save_travel_claim")).toHaveLength(0);

    // A code that the user chose needs no reading.
    await code.selectOption("OSTO14");
    await page.locator("#tr-submit").click();
    await expect(page.locator("#travel-dialog")).toBeHidden();
    const [{ args }] = await app.calls("save_travel_claim");
    expect(args.booking.cost_vat_codes).toEqual(["OSTO14"]);
  });

  test("a late answer does not replace a newer one", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-travel-claim").click();
    await fillTrip(page);
    await expect(result(page)).toContainText("1\u00a0238,60");
    await page.evaluate(() => {
      const t = window.__kirjaTest;
      t.beforeTravelCalculation = (claim) =>
        claim.kilometres === "1" ? new Promise((r) => { t.releaseTravel = r; }) : undefined;
    });
    await page.locator("#tr-km").fill("1");
    await page.waitForFunction(() => window.__kirjaTest.releaseTravel);
    await page.locator("#tr-km").fill("");
    await expect.poll(async () => (await app.calls("calculate_travel_claim")).at(-1).args.claim.kilometres).toBe("");
    await page.evaluate(() => window.__kirjaTest.releaseTravel());
    await expect(result(page)).not.toContainText("Kilometrikorvaus");
  });

  test.describe("with files", () => {
    test.use({ backend: { pickedFiles: ["/kuitit/hotelli.pdf", "/kuitit/juna.jpg"] } });
    test("receipts are attached and can be removed", async ({ app }) => {
      const { page } = app;
      await page.locator("#btn-travel-claim").click();
      await fillTrip(page);
      await page.locator("#btn-tr-add-receipt").click();
      const chips = page.locator("#tr-receipt-chips .receipt-chip");
      await expect(chips).toHaveText([/hotelli\.pdf/, /juna\.jpg/]);
      await chips.nth(0).getByRole("button").click();
      await page.locator("#tr-submit").click();
      await expect(page.locator("#travel-dialog")).toBeHidden();
      const [{ args }] = await app.calls("save_travel_claim");
      expect(args.receiptPaths).toEqual(["/kuitit/juna.jpg"]);
    });
  });
});

test("typed amounts with misplaced spaces are not accepted", async ({ app }) => {
  const { page } = app;
  const read = (text) =>
    page.evaluate((t) => [parseCents(t), String(parseEurToCentsExact(t))], text);
  for (const [text, cents] of [
    ["1 234,50", 123450], ["1\u00a0234 567,8", 123456780], ["- 1 234", -123400], ["1234,5", 123450], [" 12,30 ", 1230],
  ]) {
    expect(await read(text), text).toEqual([cents, String(cents)]);
  }
  for (const text of ["1 2 3,4", "1 23,45", "1234 567", "12,3 4", "1 234.567,89"]) {
    expect(await read(text), text).toEqual([NaN, "null"]);
  }
});

test.describe("language model", () => {
  const model = (more) => ({
    models: ["large", "small"], model: "large",
    is_available: true, unsuitable_reason: null, is_installed: false, reads_photos: false,
    is_downloading: false, is_partly_downloaded: false, downloaded_bytes: 0, bytes: 2633239005,
    ...more,
  });
  const installed = model({ is_installed: true });
  const opened = (app) => expect(app.page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);

  test("is not shown in an app without the helper", async ({ app }) => {
    await opened(app);
    await app.page.keyboard.press("F10");
    await expect(app.page.locator("#view-settings")).toHaveClass(/active/);
    await expect.poll(() => app.calls("get_model_status")).not.toHaveLength(0);
    await expect(app.page.locator("#model-card")).toBeHidden();
  });

  test.describe("on an old computer", () => {
    test.use({ backend: { model: model({ models: ["small"], model: "small", unsuitable_reason: "Tietokone on <b>liian</b> vanha." }) } });
    test("tells why it can't be used", async ({ app }) => {
      await opened(app);
      await app.page.keyboard.press("F10");
      await expect(app.page.locator("#model-status")).toHaveText("Tietokone on <b>liian</b> vanha.");
      await expect(app.page.locator("#model-terms")).toBeHidden();
      await expect(app.page.locator("#model-card button:visible")).toHaveCount(0);
      await expect(app.page.locator("#model-choice")).toBeHidden();
    });
  });

  test.describe("before it is downloaded", () => {
    test.use({ backend: { model: model() } });
    test("shows its size, and can be stopped, downloaded and deleted", async ({ app }) => {
      const { page } = app;
      await opened(app);
      await page.setViewportSize({ width: 480, height: 320 });
      await page.keyboard.press("F10");
      const [download, status] = [page.locator("#btn-model-download"), page.locator("#model-status")];
      await expect(status).toHaveText("Ei ladattu. Ladattavaa on 2,6 Gt osoitteesta huggingface.co.");
      expect(await app.calls("download_model")).toHaveLength(0);
      await expect(download).toHaveText("Lataa malli (2,6 Gt)");
      await expect(page.locator("#btn-model-delete")).toBeHidden();
      const width = await page.evaluate(() => document.documentElement.scrollWidth);
      expect(width).toBeLessThanOrEqual(480);

      await download.focus();
      await page.keyboard.press("Enter");
      await expect(page.locator("#btn-model-cancel")).toBeFocused();
      await page.evaluate(() => (window.__kirjaTest.model.downloaded_bytes = 1310185488));
      await expect(status).toContainText("Ladataan 1,3 Gt / 2,6 Gt");
      await page.keyboard.press("Enter");
      await expect(page.locator("#toast")).toHaveText("Lataus keskeytettiin.");
      await expect(download).toHaveText("Jatka latausta (1,3 Gt)");

      await download.click();
      await expect.poll(() => app.calls("download_model")).toHaveLength(2);
      await page.evaluate(() => window.__kirjaTest.endDownload());
      await expect(status).toHaveText("Käytössä. Myös kuittien kuvat luetaan.");
      await expect(download).toBeHidden();
      await page.locator("#btn-model-delete").click();
      await expect(status).toContainText("Ei ladattu");
    });
  });

  test.describe("with the model of an earlier version", () => {
    test.use({ backend: { model: model({ has_old_model: true }) } });
    test("asks to download the new one, and can delete the old one", async ({ app }) => {
      await opened(app);
      await app.page.keyboard.press("F10");
      const status = app.page.locator("#model-status");
      await expect(status).toContainText("Kirjassa on uusi malli");
      await expect(app.page.locator("#btn-model-download")).toHaveText("Lataa malli (2,6 Gt)");
      await app.page.locator("#btn-model-delete").click();
      await expect(status).toContainText("Ei ladattu");
    });
  });

  test.describe("with both models", () => {
    test.use({
      backend: {
        model: model({ is_installed: true, downloaded_bytes: 2620370464 }),
        otherModels: { small: { downloaded_bytes: 0, bytes: 304426461 } },
      },
    });
    test("the small one can be chosen with the keyboard", async ({ app }) => {
      const { page } = app;
      await opened(app);
      await page.keyboard.press("F10");
      const [large, small] = [page.getByRole("radio", { name: /Iso malli/ }), page.getByRole("radio", { name: /Pieni malli/ })];
      await expect(large).toBeChecked();
      await expect(page.locator("#model-terms")).toBeHidden();
      // The user has the model of the version before OCR.
      await expect(page.locator("#btn-model-download")).toHaveText("Lataa kuvien luku (13 Mt)");
      await large.focus();
      await page.keyboard.press("ArrowDown");
      await expect.poll(() => app.calls("choose_model")).toHaveLength(1);
      expect((await app.calls("choose_model"))[0].args).toEqual({ model: "small" });
      await expect(small).toBeChecked();
      await expect(small).toBeFocused();
      const terms = page.locator("#model-terms").getByRole("link", { name: "Googlen Gemma-ehdot" });
      await terms.focus();
      await page.keyboard.press("Enter");
      await expect.poll(() => app.calls("open_gemma_terms")).toEqual([{ cmd: "open_gemma_terms", args: {} }]);
      await expect(page.locator("#btn-model-download")).toHaveText("Lataa malli (0,3 Gt)");
      await page.locator("#btn-model-download").focus();
      await page.keyboard.press("Enter");
      await expect(large).toBeDisabled();
      await expect(page.locator("#btn-model-cancel")).toBeFocused();
      await page.evaluate(() => window.__kirjaTest.endDownload());
      await expect(page.locator("#model-status")).toContainText("Käytössä.");
      await expect(large).toBeEnabled();
    });
  });

  test.describe("on a computer with little memory", () => {
    test.use({ backend: { model: model({ models: ["small"], model: "small", bytes: 304426461 }) } });
    test("only the small model is offered", async ({ app }) => {
      await opened(app);
      await app.page.keyboard.press("F10");
      await expect(app.page.locator("#btn-model-download")).toHaveText("Lataa malli (0,3 Gt)");
      await expect(app.page.locator("#model-choice")).toBeHidden();
      await expect(app.page.locator("#model-card")).not.toContainText("undefined");
    });
  });

  test.describe("with only files that aren't used", () => {
    test.use({ backend: { model: model({ has_files: true }) } });
    test("can delete them", async ({ app }) => {
      await opened(app);
      await app.page.keyboard.press("F10");
      await expect(app.page.locator("#btn-model-download")).toHaveText("Lataa malli (2,6 Gt)");
      await app.page.locator("#btn-model-delete").click();
      await expect(app.page.locator("#btn-model-delete")).toBeHidden();
    });
  });

  test.describe("on a bank statement", () => {
    const event = (row_number, description, more) => ({
      row_number, transaction_label: description, direction: "DBIT", entry_date: "2026-02-12",
      gross_amount: "12.55", vat_rate: "0", source_account: "1910", target_account: "2990",
      description, ...more,
    });
    test.use({
      backend: {
        model: installed,
        modelAccounts: {
          "VR": { account_code: "7800", vat_rate: "13.5", vat_code: "OSTO135", vat_account: "1763" },
          "Pankki": { account_code: "8600", vat_rate: "0", vat_code: null, vat_account: null },
        },
        pickedFile: "/tmp/tiliote.csv",
        csvInspection: {
          delimiter: ";", encoding: "UTF-8", has_header: true, headers: ["Pvm", "Summa"],
          sample_rows: [["12.02.2026", "-12,55"]], total_rows: 5,
          suggested_mapping: { date_column: 0, amount_column: 1 },
        },
        csvPreview: {
          events: [
            event(1, "VR"), event(2, "Pankki"), event(3, "Outo"),
            event(4, "Asiakas", { direction: "CRDT", source_account: "2990", target_account: "1910" }),
            event(5, "Vuokra", { target_account: "7230" }),
            // Pays an invoice that is already booked
            event(6, "Elisa", { may_pay_booked_invoice: true }),
          ],
          skipped_rows: [], matched_invoice_count: 0, matched_payroll_count: 0,
          history_suggestion_count: 0, open_account_count: 4,
        },
      },
    });
    const review = async (app) => {
      await opened(app);
      await app.page.keyboard.press("F6");
      await app.page.locator("#btn-browse-csv").click();
      await app.page.locator("#btn-csv-preview").click();
      return app.page.locator("#csv-events-tbody tr.csv-event-row");
    };

    test("fills only open purchases and marks them", async ({ app }) => {
      const { page } = app;
      const rows = await review(app);
      const button = page.locator("#btn-csv-suggest");
      // Another bank account must not hide the mark.
      await rows.nth(0).locator(".csv-ev-source").fill("1920");
      await button.click();
      await expect(page.locator("#toast")).toContainText("2/3 ostolle");
      expect((await app.calls("suggest_purchase_account")).map((c) => c.args)).toEqual(
        ["VR", "Pankki", "Outo"].map((text) => (
          { ledgerPath: app.snapshot.file_path, text, entryDate: "2026-02-12" }
        )),
      );
      await expect(rows.nth(0).locator(".csv-ev-target")).toHaveValue("7800");
      await expect(rows.nth(0).locator(".csv-ev-vat")).toHaveValue("13,5");
      await expect(rows.nth(0).locator(".csv-ev-vat-acct")).toHaveValue("1763");
      await expect(rows.nth(1).locator(".csv-ev-target")).toHaveValue("8600");
      await expect(rows.nth(1).locator(".csv-ev-vat-acct")).toHaveValue("");
      await expect(rows.nth(2).locator(".csv-ev-target")).toHaveValue("2990");
      await expect(page.locator(".csv-history-pill")).toHaveText(["Mallin ehdotus", "Mallin ehdotus"]);
      await expect(page.locator("#csv-staging-summary")).toContainText("3 tilillä 2990");
      await expect(button).toHaveText("Ehdota puuttuvat tilit");

      // The mark and the VAT code are those of the suggestion only.
      await rows.nth(1).locator(".csv-ev-target").fill("7230");
      await expect(rows.nth(1).locator(".csv-history-pill")).toBeHidden();
      await page.locator("#btn-csv-commit").click();
      await expect.poll(() => app.calls("commit_csv_events")).toHaveLength(1);
      const [{ args }] = await app.calls("commit_csv_events");
      expect(args.req.events[0]).toMatchObject({ target_account: "7800", vat_code: "OSTO135", vat_rate: "13,5" });
      expect(args.req.events[1]).toMatchObject({ target_account: "7230", vat_code: null });
    });

    test("discards a pending account suggestion on cancellation without edits", async ({ app }) => {
      const { page } = app;
      const rows = await review(app);
      await page.evaluate(() => {
        window.__kirjaTest.beforeModelAnswers = () => new Promise((resolve) => { window.__answer = resolve; });
      });
      const button = page.locator("#btn-csv-suggest");
      await button.click();
      await page.waitForFunction(() => window.__answer);
      await button.click();
      await expect(button).toHaveText("Keskeytetään…");
      await expect(button).toBeFocused();
      await page.evaluate(() => window.__answer());
      await expect(button).toHaveText("Ehdota puuttuvat tilit");
      await expect(rows.first().locator(".csv-ev-target")).toHaveValue("2990");
      await expect(page.locator(".csv-history-pill")).toHaveCount(0);
      await expect(page.locator("#toast")).toHaveText("Ehdottaminen keskeytettiin.");
      expect(await app.calls("suggest_purchase_account")).toHaveLength(1);
    });

    test("leaves a row that was edited while waiting for a suggestion", async ({ app }) => {
      const { page } = app;
      const rows = await review(app);
      await page.evaluate(() => {
        window.__kirjaTest.beforeModelAnswers = () => new Promise((r) => { window.__answer = r; });
      });
      const button = page.locator("#btn-csv-suggest");
      await button.click();
      await expect(button).toHaveText("Keskeytä (1/3)");
      await expect(rows.nth(0)).toHaveClass(/model-working/);
      await expect(page.locator("#csv-sentti")).toBeVisible();
      // The VAT rate was chosen for the old date.
      await rows.nth(0).locator(".csv-ev-date").fill("30.12.2025");
      await page.evaluate(() => {
        window.__kirjaTest.beforeModelAnswers = null;
        window.__answer();
      });
      await expect(button).toHaveText("Ehdota puuttuvat tilit");
      await expect(rows.nth(0).locator(".csv-ev-target")).toHaveValue("2990");
      await expect(page.locator("#csv-sentti")).toBeHidden();
      await expect(rows.nth(0).locator(".csv-history-pill")).toHaveCount(0);
      await expect(rows.nth(1).locator(".csv-ev-target")).toHaveValue("8600");
      expect(await app.calls("suggest_purchase_account")).toHaveLength(3);
    });
  });

  test.describe("on a phone receipt", () => {
    const line = { vat_code: null, vat_rate: null, vat_amount: null };
    test.use({
      backend: {
        model: model({ is_installed: true, reads_photos: true }),
        modelReceipt: {
          description: "VR — Junalippu", chosen_account: "7800",
          lines: [
            { ...line, account_code: "7800", side: "debit", amount: "100.00", vat_code: "OSTO135", vat_rate: "13.5", vat_amount: "13.50" },
            { ...line, account_code: "1763", side: "debit", amount: "13.50" },
            { ...line, account_code: "", side: "credit", amount: "113.50" },
          ],
        },
      },
    });
    const edit = async (app) => {
      await opened(app);
      await app.page.evaluate(() => {
        const [item] = window.__kirjaTest.snapshot.staged_vouchers;
        Object.assign(item.draft, { lines: [], source: "mobile", notes: "Kuitin summa: 113,50 €", description: "Kuitti puhelimesta" });
        const line = { account_code: "", vat_code: null };
        item.suggested_lines = [
          { ...line, side: "debit", amount: null },
          { ...line, side: "credit", amount: "113.50" },
        ];
      });
      await app.page.keyboard.press("F8");
      await app.page.locator(".btn-edit-draft").click();
    };

    test("fills the lines, and the draft tells where they came from", async ({ app }) => {
      const { page } = app;
      await edit(app);
      const button = page.locator("#btn-draft-suggest");
      await page.locator("#v-date").fill("15.01.2026");
      await button.click();
      const [{ args: asked }] = await app.calls("suggest_receipt_lines");
      expect(asked).toMatchObject({ description: "Kuitti puhelimesta", entryDate: "2026-01-15" });
      await expect(page.locator("#v-desc")).toHaveValue("VR — Junalippu");
      const accounts = page.locator("#v-lines-body .line-account");
      await expect(accounts).toHaveCount(3);
      await expect(accounts.nth(2)).toBeFocused();
      await expect(button).toBeHidden();
      await page.keyboard.type("1910");
      await expect(page.locator("#balance-pill")).toHaveClass(/ balanced/);
      await page.locator("#btn-save-draft").click();
      await expect.poll(() => app.calls("save_staged_voucher")).toHaveLength(1);
      const [{ args }] = await app.calls("save_staged_voucher");
      expect(args.input.notes).toBe(
        "Kuitin summa: 113,50 €\nSelite luettiin kuvasta tekstintunnistuksella, ja kielimalli ehdotti tiliä 7800. Tarkista ennen hyväksymistä.",
      );
      expect(args.input.lines).toHaveLength(3);
      expect(args.input.lines[0]).toMatchObject({ account_code: "7800", vat_code: "OSTO135" });
    });

    test("doesn't replace what was typed meanwhile", async ({ app }) => {
      const { page } = app;
      await edit(app);
      await page.evaluate(() => {
        window.__kirjaTest.beforeModelAnswers = () => new Promise((r) => { window.__answer = r; });
      });
      await page.locator("#btn-draft-suggest").click();
      const sentti = page.locator("#draft-sentti");
      await expect(sentti).toBeFocused();
      await expect(page.locator("#btn-draft-suggest")).toBeHidden();
      expect(await sentti.locator("img").evaluate((img) => img.decode().then(() => img.naturalWidth))).toBeGreaterThan(0);
      await page.locator("#v-lines-body .line-account").first().fill("4000");
      await page.evaluate(() => window.__answer());
      await expect(page.locator("#toast")).toContainText("ehdotusta ei käytetty");
      await expect(sentti).toBeHidden();
      await expect(page.locator("#btn-draft-suggest")).toBeVisible();
      await expect(page.locator("#v-desc")).toHaveValue("Kuitti puhelimesta");
      await expect(page.locator("#v-lines-body .line-account").first()).toHaveValue("4000");
    });

    test("Sentti doesn't show on another draft", async ({ app }) => {
      const { page } = app;
      await edit(app);
      await page.evaluate(() => {
        window.__kirjaTest.beforeModelAnswers = () => new Promise((r) => { window.__answer = r; });
      });
      await page.locator("#btn-draft-suggest").click();
      const sentti = page.locator("#draft-sentti");
      await expect(sentti).toBeVisible();
      await edit(app);
      await expect(sentti).toBeHidden();
      const button = page.locator("#btn-draft-suggest");
      await expect(button).toBeDisabled();
      await expect(button).toHaveText("Sentti miettii toista kuittia…");
      await page.evaluate(() => window.__answer());
      await expect(button).toBeEnabled();
      await expect(button).toHaveText("Ehdota tiliöintiä");
      await expect(page.locator("#v-desc")).toHaveValue("Kuitti puhelimesta");
    });
  });
});
