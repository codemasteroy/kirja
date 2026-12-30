import { test, expect } from "./harness.mjs";
import { backend, dialogs, fillLedger, popups, views } from "./states.mjs";

// The page of the smallest window (960 × 640) at 200 %, sizes on the way there, and a low, wide window.
const SIZES = [[480, 320], [640, 427], [768, 512], [853, 427], [872, 582]];
// Only these may scroll sideways.
const SCROLLERS = ".table-scroll, .narrow-scroll, .inv-table-wrap, .tlk-review-scroll, pre";

/** What is cut off or out of reach in `part`. Runs in the page. */
function findProblems([scrollers, part]) {
  const name = (el) => `${el.tagName.toLowerCase()}#${el.id}.${el.className} "${(el.textContent || el.placeholder || "").trim().slice(0, 30)}"`;
  const shown = (el) => el.getClientRects().length > 0;
  const problems = [];
  for (const el of document.querySelectorAll("*")) {
    if (!shown(el) || el.matches(scrollers) || el.scrollWidth <= el.clientWidth + 1) continue;
    const { overflowX } = getComputedStyle(el);
    if (["auto", "scroll"].includes(overflowX) || el === document.documentElement) {
      problems.push(`scrolls sideways (${el.scrollWidth} > ${el.clientWidth}): ${name(el)}`);
    }
  }
  const root = [...document.querySelectorAll(part)].find(shown);
  for (const el of root.querySelectorAll("button, input, select, summary")) {
    if (!shown(el) || getComputedStyle(el).visibility === "hidden") continue;
    if (!el.closest(scrollers)) {
      const { width } = el.getBoundingClientRect();
      const scroller = el.closest("dialog, .content, .sidebar, .topbar, .fi-datepicker") ?? document.body;
      if (width > scroller.clientWidth) problems.push(`too wide: ${name(el)}`);
    }
    el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
    const { left, right, top, bottom } = el.getBoundingClientRect();
    // The calendar button is on top of its field.
    const own = el.closest(".fi-date-wrap") ?? el;
    const isReachable = [left + 3, right - 3].every((x) => own.contains(document.elementFromPoint(x, (top + bottom) / 2)));
    if (!isReachable) problems.push(`out of reach: ${name(el)}`);
  }
  return problems;
}

test.describe("with large text everything fits in", () => {
  test.use({ backend });
  // The page behind an open menu or dialog is not for use.
  const all = [
    ...views.map((view) => [...view, "body"]),
    ...[...popups, ...dialogs].map((popup) => [...popup, popup[2]]),
  ];
  for (const [name, open, visible, part] of all) {
    test(name, async ({ app }) => {
      const { page } = app;
      const [smallest, ...others] = SIZES;
      await page.setViewportSize({ width: smallest[0], height: smallest[1] });
      await fillLedger(app);
      await open(page);
      await expect(page.locator(visible).first()).toBeVisible();
      expect(await page.evaluate(findProblems, [SCROLLERS, part]), smallest.join(" × ")).toEqual([]);
      for (const [width, height] of others) {
        await page.setViewportSize({ width, height });
        // The page hears of the new size just before it draws the next frame.
        await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
        expect(await page.evaluate(findProblems, [SCROLLERS, part]), `${width} × ${height}`).toEqual([]);
      }
    });
  }
});

test.describe("the text size", () => {
  // As the browser reports the keys of each keyboard.
  const press = (page, key, more = {}) =>
    page.evaluate((init) => {
      const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ctrlKey: true, ...init });
      return !(document.activeElement ?? document.body).dispatchEvent(event);
    }, { key, ...more });
  const zooms = async (app) => (await app.calls("setZoom")).map((c) => c.args.value);

  test("goes from 100 % to 200 % and back", async ({ app }) => {
    const { page } = app;
    expect(await zooms(app)).toEqual([]);
    for (let n = 0; n < 6; n++) expect(await press(page, "+")).toBe(true);
    expect(await zooms(app)).toEqual([1.1, 1.25, 1.5, 1.75, 2, 2]);
    await press(page, "-");
    await press(page, "0");
    await press(page, "-");
    expect((await zooms(app)).slice(6)).toEqual([1.75, 1, 1]);
  });

  test("changes with the keys of other keyboards, but not with other keys", async ({ app }) => {
    const { page } = app;
    await press(page, "=", { code: "Equal" }); // US
    await press(page, "+", { code: "NumpadAdd" });
    await press(page, "+", { ctrlKey: false, metaKey: true }); // Mac
    expect(await zooms(app)).toEqual([1.1, 1.25, 1.5]);
    for (const more of [{ ctrlKey: false }, { altKey: true }]) {
      for (const key of ["+", "-", "0"]) expect(await press(page, key, more)).toBe(false);
    }
    await press(page, "1", { code: "Digit1" });
    expect(await zooms(app)).toHaveLength(3);
    await press(page, "à", { code: "Digit0" }); // French
    expect((await zooms(app)).at(-1)).toBe(1);
  });

  test("is remembered when the app starts again", async ({ app }) => {
    const { page } = app;
    await page.keyboard.press("Control++");
    await page.keyboard.press("Control++");
    await page.reload();
    await expect.poll(() => zooms(app)).toEqual([1.25]);
    await page.keyboard.press("Control+0");
    await page.reload();
    await expect(page.locator("#org-subtitle")).toHaveText(app.snapshot.organization.name);
    expect(await zooms(app)).toEqual([]);
    // Something else than one of the sizes is ignored.
    await page.evaluate(() => localStorage.setItem("kirja-zoom", "40"));
    await page.reload();
    await page.keyboard.press("Control++");
    expect(await zooms(app)).toEqual([1.1]);
  });

  test("changes also in a dialog and in a field, and the field stays as it was", async ({ app }) => {
    const { page } = app;
    await page.locator("#btn-ledger-menu").click();
    await page.locator("#btn-new-ledger").click();
    await page.locator("#nl-org").fill("Oy");
    await page.keyboard.press("Control++");
    expect(await zooms(app)).toEqual([1.1]);
    await expect(page.locator("#nl-org")).toHaveValue("Oy");
    await expect(page.locator("#new-ledger-dialog")).toBeVisible();
  });
});
