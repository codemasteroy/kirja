import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { fileURLToPath } from "node:url";
import path from "node:path";

const UI = fileURLToPath(new URL("../ui/", import.meta.url));
// A 1×1 PNG.
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);
const photo = { name: "IMG_1.png", mimeType: "image/png", buffer: PNG };
const pdf = { name: "lasku <b>.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.7 x") };

/** The app in a page whose backend keeps everything in memory. */
async function open(page, {
  packages = [],
  chooseTarget = true,
  saveError = null,
  shareError = null,
  nativeCamera = false,
  cameraCapture = null,
  pendingCameraPhotos = [],
  capturing = false,
} = {}) {
  await page.route("http://kuitti.test/**", (route) => {
    const name = new URL(route.request().url()).pathname.slice(1) || "index.html";
    return route.fulfill({ path: path.join(UI, name) });
  });
  await page.addInitScript(({
    packages, chooseTarget, saveError, shareError, nativeCamera, cameraCapture, pendingCameraPhotos, capturing,
  }) => {
    const state = {
      receipts: [], nextId: 1, packages, calls: [], editing: null,
      camera: structuredClone(pendingCameraPhotos), capturing,
    };
    window.backend = state;
    const list = () => state.receipts.map(({ content, ...r }) => r);
    // Unlike the rest, the details survive a reload, as they do on the phone's disk.
    const noTrip = {
      traveller: "", purpose: "", destination: "", route: "", transport: "",
      start_date: "", start_time: "", end_date: "", end_time: "", kilometres: "", passengers: "",
      per_diem: false, free_meals: [], costs: [],
    };
    const noDetails = { date: "", amount: "", description: "", note: "", is_trip: false, trip: noTrip, meals_by_day: {} };
    const commands = {
      app_version: () => "0.15.1",
      native_camera: () => nativeCamera,
      take_photo() {
        if (!cameraCapture) return false;
        // Every capture has its own id, also when an earlier one is still waiting.
        const taken = state.calls.filter((c) => c.name === "take_photo").length;
        const id = taken === 1 ? cameraCapture.id : `capture_${taken}.jpg`;
        state.camera.push({ ...cameraCapture, id });
        return true;
      },
      pending_camera_photos: () => ({
        capturing: state.capturing, ids: state.capturing ? [] : state.camera.map((c) => c.id),
      }),
      camera_photo_content: ({ id }) => state.camera.find((c) => c.id === id).content,
      attach_camera_photo({ id, content }) {
        if (window.attachError) throw window.attachError;
        const receipts = commands.add_draft_receipt({ filename: "kuitti.jpg", content });
        state.camera = state.camera.filter((c) => c.id !== id);
        return { added: receipts.at(-1).id, receipts };
      },
      discard_camera_photo({ id }) { state.camera = state.camera.filter((c) => c.id !== id); },
      draft_receipts: list,
      is_editing: () => state.editing !== null,
      // A package in these tests may have the `details` and `receipts` it was made of.
      edit_package({ id }) {
        const stored = JSON.parse(localStorage.getItem("details"));
        if (state.receipts.length || stored?.description) throw "Lomakkeella on keskeneräinen kuitti tai matka.";
        const opened = state.packages.find((p) => p.id === id);
        state.editing = id;
        state.receipts = structuredClone(opened.receipts ?? []);
        localStorage.setItem("details", JSON.stringify({ ...noDetails, ...opened.details }));
      },
      cancel_edit() {
        state.editing = null;
        state.receipts = [];
        localStorage.removeItem("details");
      },
      draft_details() {
        if (window.detailsError) throw window.detailsError;
        return ({ ...noDetails, ...JSON.parse(localStorage.getItem("details")) });
      },
      save_draft_details({ details }) { localStorage.setItem("details", JSON.stringify(details)); },
      travel_days({ startDate, startTime, endDate, endTime }) {
        if (!startDate || !startTime || !endDate || !endTime) throw "Matkan loppu: kellonaika puuttuu.";
        const middle = `${endDate}T${startTime}:00`;
        return [[`${startDate}T${startTime}:00`, middle], [middle, `${endDate}T${endTime}:00`]];
      },
      add_draft_receipt({ filename, content }) {
        const mime_type = atob(content).startsWith("%PDF") ? "application/pdf" : "image/jpeg";
        state.receipts.push({ id: state.nextId++, filename, mime_type, content });
        return list();
      },
      draft_receipt_content: ({ id }) => state.receipts.find((r) => r.id === id).content,
      read_draft_receipt: () => ({ date: null, amount: null, text: "Kuitti", ...window.reading }),
      suggest_description: () => window.reading?.description ?? null,
      remove_draft_receipt({ id }) {
        state.receipts = state.receipts.filter((r) => r.id !== id);
        return list();
      },
      save_package({ details }) {
        if (saveError) throw saveError;
        const id = state.editing ?? "new";
        state.packages = state.packages.filter((p) => p.id !== id);
        state.editing = null;
        state.packages.unshift({
          id, date: details.date || "2026-12-24", amount: details.amount || null,
          description: details.is_trip ? `Matka: ${details.trip.destination}` : details.description || null,
          receipt_count: state.receipts.length, shared: false,
        });
        state.receipts = [];
        localStorage.removeItem("details");
        if (window.errorAfterSave) throw window.errorAfterSave;
        return id;
      },
      packages() {
        if (window.packagesError) throw window.packagesError;
        const shown = state.packages.map((p) => {
          const editing = p.id === state.editing;
          return { editable: !p.shared && !editing, ...p, editing };
        });
        return { packages: shown, unreadable: 0 };
      },
      share_packages({ ids }) {
        if (chooseTarget) state.packages.filter((p) => ids.includes(p.id)).forEach((p) => { p.shared = true; });
        if (shareError) throw shareError;
        return chooseTarget;
      },
      delete_package({ id }) { state.packages = state.packages.filter((p) => p.id !== id); },
    };
    window.__TAURI__ = { core: { async invoke(name, args) {
      state.calls.push({ name, args });
      await state.hold?.[name];
      if (name === "travel_days") await window.beforeDays?.();
      return structuredClone(commands[name](args));
    } } };
  }, { packages, chooseTarget, saveError, shareError, nativeCamera, cameraCapture, pendingCameraPhotos, capturing });
  await page.goto("/");
}

const calls = (page, name) =>
  page.evaluate((n) => window.backend.calls.filter((c) => c.name === n).map((c) => c.args), name);
const pkg = (id, extra = {}) => ({
  id, date: "2026-12-01", amount: "12,50", description: `Ostos ${id}`, receipt_count: 1, shared: false, ...extra,
});

test("a photo and a PDF become one package", async ({ page }) => {
  await open(page);
  const save = page.getByRole("button", { name: "Tallenna paketti" });
  await expect(save).toBeDisabled();
  await page.locator("#input-camera").setInputFiles(photo);
  await page.locator("#input-files").setInputFiles(pdf);
  await expect(page.locator("#receipts li")).toHaveCount(2);
  await expect(page.locator("#receipts .pdf")).toHaveText("lasku <b>.pdf");

  const added = await calls(page, "add_draft_receipt");
  // Photos are redrawn as JPEG, which drops their metadata. PDFs stay as they are.
  expect(Buffer.from(added[0].content, "base64").subarray(0, 3)).toEqual(Buffer.from([0xff, 0xd8, 0xff]));
  expect(Buffer.from(added[1].content, "base64")).toEqual(pdf.buffer);

  await page.getByLabel("Summa, €").fill("12,50");
  await page.getByLabel("Selite").fill("Kahvi");
  await save.click();
  await expect(page.getByRole("heading", { name: "Paketit" })).toBeVisible();
  await expect(page.locator("#packages li")).toContainText("Kahvi");
  await expect(page.locator("#packages li")).toContainText("2 kuittia");

  const [{ details, utcOffsetMinutes }] = await calls(page, "save_package");
  expect(details).toMatchObject({ date: "", amount: "12,50", description: "Kahvi", note: "", is_trip: false });
  expect([120, 180]).toContain(utcOffsetMinutes);
  await page.getByRole("button", { name: "Uusi" }).click();
  await expect(page.getByLabel("Selite")).toHaveValue("");
});

test("typed details survive a restart and a refused save", async ({ page }) => {
  await open(page, { saveError: "Tarkista summa." });
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await page.getByLabel("Summa, €").fill("abc");
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(page.getByRole("status")).toHaveText("Tarkista summa.");
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await page.reload();
  await expect(page.getByLabel("Summa, €")).toHaveValue("abc");
});

test("typed details are stored without saving", async ({ page }) => {
  await open(page);
  await page.getByLabel("Selite").fill("Kahvi");
  await expect.poll(() => calls(page, "save_draft_details")).toHaveLength(1);
  await page.reload();
  await expect(page.getByLabel("Selite")).toHaveValue("Kahvi");
});

test("a slow save takes no edits and leaves nothing for the next purchase", async ({ page }) => {
  await open(page);
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await page.evaluate(() => {
    window.backend.hold = {
      save_draft_details: new Promise((r) => { window.releaseDetails = r; }),
      save_package: new Promise((r) => { window.releaseSave = r; }),
    };
  });
  const description = page.getByLabel("Selite");
  await description.fill("Kahvi");
  await expect.poll(() => calls(page, "save_draft_details")).toHaveLength(1);
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(description).toBeDisabled();
  // The package waits until the details written before it are on disk.
  expect(await calls(page, "save_package")).toEqual([]);
  await page.evaluate(() => window.releaseDetails());
  await expect.poll(() => calls(page, "save_package")).toHaveLength(1);
  await expect(description).toBeDisabled();
  await page.evaluate(() => window.releaseSave());
  await expect(page.locator("#packages li")).toContainText("Kahvi");
  await page.reload();
  await expect(description).toBeEnabled();
  await expect(description).toHaveValue("");
});

test("a package saved despite an error leaves no details for the next one", async ({ page }) => {
  await open(page);
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await page.getByLabel("Selite").fill("Kahvi");
  await page.evaluate(() => { window.errorAfterSave = "Levyvirhe."; });
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(page.getByRole("status")).toHaveText("Levyvirhe.");
  await expect(page.locator("#receipts li")).toHaveCount(0);
  await expect(page.getByLabel("Selite")).toBeEnabled();
  await expect(page.getByLabel("Selite")).toHaveValue("");
  await expect(page.locator("#packages li")).toHaveCount(1);
});

test("an unreadable package list hides neither the save error nor the details", async ({ page }) => {
  await page.addInitScript(() => { window.packagesError = "Levyvirhe."; });
  await open(page, { saveError: "Tarkista summa." });
  await expect(page.getByRole("status")).toHaveText("Levyvirhe.");
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await page.getByLabel("Summa, €").fill("abc");
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(page.getByRole("status")).toHaveText("Tarkista summa.");
  await expect(page.getByLabel("Summa, €")).toBeEnabled();
  await expect(page.getByLabel("Summa, €")).toHaveValue("abc");
});

test("details that cannot be read are never replaced and hide nothing else", async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem("details", JSON.stringify({ date: "", amount: "5", description: "Kahvi", note: "" }));
    window.detailsError = "Levyvirhe.";
  });
  await open(page, { packages: [pkg("a")] });
  await expect(page.getByRole("status")).toHaveText("Levyvirhe.");
  await expect(page.locator("#packages li")).toHaveCount(1);
  await expect(page.getByLabel("Selite")).toBeDisabled();

  await page.locator("#input-camera").setInputFiles(photo);
  const save = page.getByRole("button", { name: "Tallenna paketti" });
  await save.click();
  await expect(page.getByRole("status")).toHaveText("Levyvirhe.");
  await page.evaluate(() => { window.detailsError = null; });
  await save.click();
  await expect(page.getByLabel("Selite")).toHaveValue("Kahvi");
  expect(await calls(page, "save_draft_details")).toEqual([]);
  expect(await calls(page, "save_package")).toEqual([]);
  await save.click();
  await expect(page.locator("#packages li")).toHaveCount(2);
});

test("the total, date and description of a photo are suggested, not forced", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    window.reading = {
      date: "2026-12-20",
      amount: "13,50",
      description: "K-Market — kahvit",
    };
  });
  const amount = page.getByLabel("Summa, €");
  const date = page.getByLabel("Kuitin päivä");
  const description = page.getByLabel("Selite");
  const hint = page.getByText("Luettu kuitista.");
  await amount.fill("9,00");
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(date).toHaveValue("2026-12-20");
  await expect(amount).toHaveValue("9,00");
  await expect(description).toHaveValue("K-Market — kahvit");
  await expect(description).toHaveClass(/suggested/);
  await expect(hint).toBeVisible();

  // Removing the photo takes back only what was read from it.
  await page.getByRole("button", { name: "Poista kuitti 1" }).click();
  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect(date).toHaveValue("");
  await expect(amount).toHaveValue("9,00");
  await expect(description).toHaveValue("");
  await expect(description).not.toHaveClass(/suggested/);
  await expect(hint).toBeHidden();

  await amount.fill("");
  await description.fill("Oma selite");
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(amount).toHaveValue("13,50");
  await expect(amount).toHaveClass(/suggested/);
  await expect(description).toHaveValue("Oma selite");
  await expect(description).not.toHaveClass(/suggested/);
  await amount.fill("13,55");
  await expect(amount).not.toHaveClass(/suggested/);
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(page.getByRole("heading", { name: "Paketit" })).toBeVisible();
  const [{ details }] = await calls(page, "save_package");
  expect(details).toMatchObject({ date: "2026-12-20", amount: "13,55", description: "Oma selite" });
  await expect(hint).toBeHidden();
});

test("an edited description suggestion becomes the user's own", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    window.reading = { date: null, amount: null, description: "Clas Ohlson" };
  });
  const description = page.getByLabel("Selite");
  const hint = page.getByText("Luettu kuitista.");
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(description).toHaveValue("Clas Ohlson");
  await expect(description).toHaveClass(/suggested/);
  await expect(hint).toBeVisible();

  await description.fill("Clas Ohlson — toimistotarvikkeet");
  await expect(description).not.toHaveClass(/suggested/);
  await expect(hint).toBeHidden();

  // Removing the photo must not clear the user-edited description.
  await page.getByRole("button", { name: "Poista kuitti 1" }).click();
  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect(description).toHaveValue("Clas Ohlson — toimistotarvikkeet");
});

test("every photo is stored before the first one is read", async ({ page }) => {
  await open(page);
  await page.evaluate(() => { window.backend.hold = { read_draft_receipt: new Promise(() => {}) }; });
  await page.locator("#input-files").setInputFiles([photo, photo, photo]);
  await expect.poll(() => calls(page, "read_draft_receipt")).toHaveLength(1);
  await expect(page.locator("#receipts li")).toHaveCount(3);
  const names = await page.evaluate(() => window.backend.calls.map((c) => c.name));
  expect(names.lastIndexOf("add_draft_receipt")).toBeLessThan(names.indexOf("read_draft_receipt"));
});

/** Add a photo whose total is read at once and whose description waits for `release`. */
async function addSlowlyDescribed(page) {
  await page.evaluate(() => {
    window.reading = { amount: "13,50", description: "Neste" };
    window.backend.hold = { suggest_description: new Promise((r) => { window.release = r; }) };
  });
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.getByLabel("Summa, €")).toHaveValue("13,50");
  await expect.poll(() => calls(page, "suggest_description")).toEqual([{ text: "Kuitti" }]);
}

/** Let the description come and everything after it run. */
const release = (page) => page.evaluate(async () => {
  window.release();
  await new Promise((r) => { setTimeout(r, 100); });
});

test("a slow description holds back neither the total nor saving", async ({ page }) => {
  await open(page);
  await addSlowlyDescribed(page);
  await expect(page.locator("#reading-status")).toHaveText("Ehdotetaan selitettä…");
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(page.getByRole("heading", { name: "Paketit" })).toBeVisible();
  await expect(page.locator("#reading-status")).toBeHidden();
  await release(page);
  // It must not land in the next purchase.
  await page.getByRole("button", { name: "Uusi" }).click();
  await expect(page.getByLabel("Selite")).toHaveValue("");
});

test("reading status shows OCR and description progress and clears on user input or completion", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    window.reading = { amount: "13,50", description: "Neste" };
    window.backend.hold = {
      read_draft_receipt: new Promise((r) => { window.releaseOcr = r; }),
      suggest_description: new Promise((r) => { window.releaseDesc = r; }),
    };
  });
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.locator("#reading-status")).toHaveText("Luetaan kuittia…");

  await page.evaluate(() => window.releaseOcr());
  await expect(page.getByLabel("Summa, €")).toHaveValue("13,50");
  await expect(page.locator("#reading-status")).toHaveText("Ehdotetaan selitettä…");

  await page.evaluate(() => window.releaseDesc());
  await expect(page.getByLabel("Selite")).toHaveValue("Neste");
  await expect(page.locator("#reading-status")).toBeHidden();

  // Typing a description hides the description-suggestion indicator immediately.
  await page.getByLabel("Selite").fill("");
  await page.evaluate(() => { window.backend.calls.length = 0; });
  await addSlowlyDescribed(page);
  await expect(page.locator("#reading-status")).toHaveText("Ehdotetaan selitettä…");
  await page.getByLabel("Selite").fill("Oma");
  await expect(page.locator("#reading-status")).toBeHidden();
  await release(page);
});

test("a late description is dropped if its photo was removed or one was typed", async ({ page }) => {
  await open(page);
  await addSlowlyDescribed(page);
  await page.getByLabel("Selite").fill("Oma");
  await release(page);
  await expect(page.getByLabel("Selite")).toHaveValue("Oma");

  await page.getByLabel("Selite").fill("");
  await page.getByLabel("Summa, €").fill("");
  await page.evaluate(() => { window.backend.calls.length = 0; });
  await addSlowlyDescribed(page);
  await page.getByRole("button", { name: "Poista kuitti 2" }).click();
  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await release(page);
  await expect(page.getByLabel("Selite")).toHaveValue("");
});

test("no description is asked for when the user has typed one", async ({ page }) => {
  await open(page);
  await page.evaluate(() => { window.reading = { amount: "13,50", description: "Neste" }; });
  await page.getByLabel("Selite").fill("Oma");
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.getByLabel("Summa, €")).toHaveValue("13,50");
  expect(await calls(page, "suggest_description")).toEqual([]);
});

test("a photo that cannot be read is kept", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    Object.defineProperty(window, "reading", { get() { throw "Virhe"; } });
  });
  await page.locator("#input-camera").setInputFiles(photo);
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await expect(page.getByRole("button", { name: "Tallenna paketti" })).toBeEnabled();
  await expect(page.getByRole("status")).toBeHidden();
});

test("a file that is not an image is refused", async ({ page }) => {
  await open(page);
  await page.locator("#input-files").setInputFiles({ name: "a.jpg", mimeType: "image/jpeg", buffer: Buffer.from("no") });
  await expect(page.getByRole("status")).toContainText("Kuvaa ei voi avata");
  expect(await calls(page, "add_draft_receipt")).toEqual([]);
});

test("a photo named as a PDF is still redrawn", async ({ page }) => {
  await open(page);
  await page.locator("#input-files").setInputFiles({ ...pdf, buffer: PNG });
  await expect(page.locator("#receipts img")).toHaveCount(1);
  const [{ content }] = await calls(page, "add_draft_receipt");
  expect(Buffer.from(content, "base64").subarray(0, 3)).toEqual(Buffer.from([0xff, 0xd8, 0xff]));
});

test("a receipt is removed only after confirming", async ({ page }) => {
  await open(page);
  await page.locator("#input-camera").setInputFiles(photo);
  const remove = page.getByRole("button", { name: "Poista kuitti 1" });
  await remove.click();
  await page.locator("#confirm").getByRole("button", { name: "Peruuta" }).click();
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await remove.click();
  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#receipts li")).toHaveCount(0);
});

test("a confirmed delete waits for a photo that started processing meanwhile", async ({ page }) => {
  await open(page);
  await page.locator("#input-camera").setInputFiles(photo);
  await page.getByRole("button", { name: "Poista kuitti 1" }).click();
  await page.evaluate(() => {
    window.backend.hold = { add_draft_receipt: new Promise((r) => { window.release = r; }) };
  });
  await page.locator("#input-camera").setInputFiles(photo);
  await expect.poll(() => calls(page, "add_draft_receipt")).toHaveLength(2);
  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#confirm")).toBeHidden();
  expect(await calls(page, "remove_draft_receipt")).toHaveLength(0);
  await page.evaluate(() => window.release());
  await expect.poll(() => calls(page, "remove_draft_receipt")).toEqual([{ id: 1 }]);
  await expect(page.locator("#receipts li")).toHaveCount(1);
});

test("sharing all sends only the packages not shared yet", async ({ page }) => {
  await open(page, { packages: [pkg("a"), pkg("b", { shared: true }), pkg("c")] });
  await page.getByRole("button", { name: /^Paketit/ }).click();
  await expect(page.locator("#unshared-count")).toHaveText("2");
  await page.getByRole("button", { name: "Jaa kaikki jakamattomat (2)" }).click();
  await expect(page.locator("#unshared-count")).toBeHidden();
  expect(await calls(page, "share_packages")).toEqual([{ ids: ["a", "c"] }]);
});

test("the list shows what was shared even if an error followed", async ({ page }) => {
  await open(page, { packages: [pkg("a")], shareError: "Levy on täynnä." });
  await page.getByRole("button", { name: /^Paketit/ }).click();
  await page.getByRole("button", { name: /^Jaa,/ }).click();
  await expect(page.getByRole("status")).toHaveText("Levy on täynnä.");
  await expect(page.locator("#packages li")).toContainText("Jaettu");
});

test("closing the share sheet leaves the package unshared", async ({ page }) => {
  await open(page, { packages: [pkg("a")], chooseTarget: false });
  await page.getByRole("button", { name: /^Paketit/ }).click();
  await page.getByRole("button", { name: /^Jaa,/ }).click();
  await expect.poll(() => calls(page, "share_packages")).toHaveLength(1);
  await expect(page.locator("#packages li")).toContainText("Jakamatta");
});

test("deleting an unshared package warns that the receipts are lost", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await open(page, { packages: [pkg("a", { description: "<img src=x>" })] });
  await page.getByRole("button", { name: /^Paketit/ }).click();
  await expect(page.locator("#packages .head")).toContainText("<img src=x>");
  await page.locator("#packages").getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#confirm-text")).toContainText("katoavat pysyvästi");

  // Buttons stay full opacity (body is not busy), no button shows a focus ring on open,
  // and the dialog is visually elevated in dark mode.
  const dialogState = await page.evaluate(() => {
    const dialog = document.getElementById("confirm");
    const buttons = [...dialog.querySelectorAll(".btn")];
    return {
      bodyBusy: document.body.classList.contains("busy"),
      activeId: document.activeElement?.id ?? "",
      opacities: buttons.map((b) => getComputedStyle(b).opacity),
      anyButtonFocusVisible: buttons.some((b) => b.matches(":focus-visible")),
      boxShadow: getComputedStyle(dialog).boxShadow,
    };
  });
  expect(dialogState.bodyBusy).toBe(false);
  expect(dialogState.activeId).toBe("confirm");
  expect(dialogState.opacities).toEqual(["1", "1"]);
  expect(dialogState.anyButtonFocusVisible).toBe(false);
  expect(dialogState.boxShadow).not.toBe("none");

  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#packages li")).toHaveCount(0);
});

test("the page fits a narrow phone", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await open(page, { packages: [pkg("a", { amount: "999 999 999 999,99", description: "x".repeat(200) })] });
  const overflow = () => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  expect(await overflow()).toBeLessThanOrEqual(0);
  await page.getByRole("button", { name: /^Paketit/ }).click();
  expect(await overflow()).toBeLessThanOrEqual(0);
});

test("the tab bar stays pinned to the bottom on short and scrolled views", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page);
  const tabBottomGap = () => page.evaluate(() => {
    const rect = document.querySelector(".tabs").getBoundingClientRect();
    return Math.abs(window.innerHeight - rect.bottom);
  });
  expect(await tabBottomGap()).toBeLessThanOrEqual(1);

  await expect(page.locator("#view-new .version")).toHaveText("v0.15.1");

  await page.evaluate(() => { document.querySelector("main").scrollTop = 200; });
  await page.getByRole("button", { name: /^Paketit/ }).click();
  expect(await page.evaluate(() => document.querySelector("main").scrollTop)).toBe(0);
  expect(await tabBottomGap()).toBeLessThanOrEqual(1);
  await expect(page.locator("#view-packages .version")).toHaveText("v0.15.1");
});

const capture = (id, content = PNG) => ({ id, content: content.toString("base64") });
const cameraIds = (page) => page.evaluate(() => window.backend.camera.map((c) => c.id));

test("a photo from the Android camera is redrawn, attached and read", async ({ page }) => {
  await open(page, { nativeCamera: true, cameraCapture: capture("capture_1.jpg") });
  await page.evaluate(() => {
    window.reading = { date: "2026-12-26", amount: "42,90", description: "S-Market" };
  });

  await page.getByText("Kuvaa kuitti", { exact: true }).click();
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await expect(page.getByLabel("Summa, €")).toHaveValue("42,90");
  await expect(page.getByLabel("Kuitin päivä")).toHaveValue("2026-12-26");
  await expect(page.getByLabel("Selite")).toHaveValue("S-Market");

  const attached = await calls(page, "attach_camera_photo");
  expect(attached).toHaveLength(1);
  expect(Buffer.from(attached[0].content, "base64").subarray(0, 3)).toEqual(Buffer.from([0xff, 0xd8, 0xff]));
  expect(await cameraIds(page)).toEqual([]);
});

test("a cancelled Android camera attaches nothing", async ({ page }) => {
  await open(page, { nativeCamera: true });
  await page.getByText("Kuvaa kuitti", { exact: true }).click();
  await expect.poll(() => calls(page, "take_photo")).toHaveLength(1);
  await expect(page.locator("#receipts li")).toHaveCount(0);
  expect(await calls(page, "attach_camera_photo")).toEqual([]);
});

test("photos left by a closed app are attached on the next start", async ({ page }) => {
  await open(page, {
    nativeCamera: true,
    pendingCameraPhotos: [capture("capture_1.jpg"), capture("capture_2.jpg")],
  });
  await expect(page.locator("#receipts li")).toHaveCount(2);
  expect(await calls(page, "take_photo")).toEqual([]);
  expect(await cameraIds(page)).toEqual([]);
});

test("a photo that cannot be stored is kept and attached with the next one", async ({ page }) => {
  await open(page, { nativeCamera: true, cameraCapture: capture("capture_1.jpg") });
  await page.evaluate(() => { window.attachError = "Puhelimen muisti on täynnä."; });
  await page.getByText("Kuvaa kuitti", { exact: true }).click();
  await expect(page.locator("#confirm-text")).toContainText("Puhelimen muisti on täynnä. Kuva on tallessa");
  await page.getByRole("button", { name: "Peruuta" }).click();
  expect(await cameraIds(page)).toEqual(["capture_1.jpg"]);
  expect(await calls(page, "discard_camera_photo")).toEqual([]);

  await page.evaluate(() => { window.attachError = null; });
  await page.getByText("Kuvaa kuitti", { exact: true }).click();
  await expect(page.locator("#receipts li")).toHaveCount(2);
  expect(await cameraIds(page)).toEqual([]);
});

test("an unreadable photo is deleted only when the user confirms, and does not block others", async ({ page }) => {
  await open(page, {
    nativeCamera: true,
    pendingCameraPhotos: [capture("capture_bad.jpg", Buffer.from("not-an-image")), capture("capture_2.jpg")],
  });
  await expect(page.locator("#confirm-text")).toContainText("Kuvaa ei voi avata");
  await expect(page.locator("#receipts li")).toHaveCount(1);
  expect(await cameraIds(page)).toEqual(["capture_bad.jpg"]);
  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect.poll(() => cameraIds(page)).toEqual([]);
});

test("a page loaded while the camera is open attaches the photo when it closes", async ({ page }) => {
  await open(page, { nativeCamera: true, capturing: true });
  await expect.poll(async () => (await calls(page, "pending_camera_photos")).length).toBeGreaterThan(1);
  await page.evaluate((photo) => {
    window.backend.camera.push(photo);
    window.backend.capturing = false;
  }, capture("capture_1.jpg"));
  await expect(page.locator("#receipts li")).toHaveCount(1);
});

test("tapping the camera before native detection settles blocks the web picker", async ({ page }) => {
  await page.addInitScript(() => {
    window.holdNativeCamera = new Promise((r) => { window.releaseNativeCamera = r; });
  });
  await page.route("http://kuitti.test/**", (route) => {
    const name = new URL(route.request().url()).pathname.slice(1) || "index.html";
    return route.fulfill({ path: path.join(UI, name) });
  });
  await open(page, { nativeCamera: true, cameraCapture: capture("capture_1.jpg") });
  // Hold native_camera on a fresh load so the click happens before detection settles.
  await page.addInitScript(() => {
    const orig = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (name, args) => {
      if (name === "native_camera") await window.holdNativeCamera;
      return orig(name, args);
    };
  });
  await page.reload();

  const prevented = await page.evaluate(() => {
    const ev = new MouseEvent("click", { bubbles: true, cancelable: true });
    document.getElementById("input-camera").dispatchEvent(ev);
    return ev.defaultPrevented;
  });
  expect(prevented).toBe(true);
  await expect(page.getByRole("status")).toContainText("Kamera on valmis hetken kuluttua");
  expect(await calls(page, "take_photo")).toEqual([]);

  await page.evaluate(() => window.releaseNativeCamera());
  await expect.poll(async () => (await calls(page, "native_camera")).length).toBe(1);
  await page.getByText("Kuvaa kuitti", { exact: true }).click();
  await expect(page.locator("#receipts li")).toHaveCount(1);
});

async function fillTrip(page) {
  await page.getByRole("radio", { name: "Matka" }).check();
  await page.getByLabel("Matkustajan nimi").fill("Testi Matkaaja");
  await page.getByLabel("Matkan tarkoitus").fill("Asiakastapaaminen");
  await page.getByLabel("Kohteen osoite").fill("Tampere");
  await page.getByLabel("Kulkuneuvo").fill("Oma auto");
  await page.getByLabel("Lähtöpäivä").fill("2026-03-03");
  await page.getByLabel("Lähtöaika").fill("08:00");
  await page.getByLabel("Paluupäivä").fill("2026-03-04");
}

test("a trip is saved without receipts and shows no allowances", async ({ page }) => {
  await open(page);
  const save = page.getByRole("button", { name: "Tallenna paketti" });
  await expect(save).toBeDisabled();
  await fillTrip(page);
  await expect(page.getByRole("heading", { name: "Uusi matka" })).toBeVisible();
  await expect(page.getByLabel("Kuitin päivä")).toBeHidden();
  await expect(save).toBeEnabled();
  await page.getByLabel("Omalla autolla, km").fill("120,5");
  await page.getByLabel("Matkustajia mukana").fill("1");

  // The days are known only when both times are.
  await page.getByLabel("Hae päivärahat").check();
  await expect(page.locator("#days-missing")).toHaveText("Matkan loppu: kellonaika puuttuu.");
  await page.getByLabel("Paluuaika").fill("12:05");
  await page.getByLabel("Paluuaika").blur();
  await expect(page.locator("#days-missing")).toBeHidden();
  await expect(page.locator("#days label")).toHaveText([
    "3.3. klo 8.00 – 4.3. klo 8.00", "4.3. klo 8.00 – 4.3. klo 12.05",
  ]);
  await page.getByLabel("4.3. klo 12.05").fill("1");

  await page.getByRole("button", { name: "Lisää kulu" }).click();
  await page.keyboard.type("Hotelli");
  await page.getByLabel("Summa sis. ALV, €").fill("113,50");
  await page.getByRole("button", { name: "Lisää kulu" }).click();
  await page.getByRole("button", { name: "Poista kulu" }).nth(1).click();
  await expect(page.locator("#costs li")).toHaveCount(1);
  await save.click();

  await expect(page.locator("#packages li")).toContainText("Matka: Tampere");
  await expect(page.locator("#packages li")).toContainText("ei kuitteja");
  const [{ details }] = await calls(page, "save_package");
  expect(details.is_trip).toBe(true);
  expect(details.trip).toEqual({
    traveller: "Testi Matkaaja", purpose: "Asiakastapaaminen", destination: "Tampere", route: "",
    transport: "Oma auto", start_date: "2026-03-03", start_time: "08:00", end_date: "2026-03-04",
    end_time: "12:05", kilometres: "120,5", passengers: "1", per_diem: true, free_meals: ["", "1"],
    costs: [{ description: "Hotelli", amount: "113,50" }],
  });
  // The next one starts empty, and as a receipt.
  await page.getByRole("button", { name: "Uusi" }).click();
  await expect(page.getByRole("heading", { name: "Uusi kuitti" })).toBeVisible();
  await expect(page.getByLabel("Matkustajan nimi")).toHaveValue("");
  await expect(save).toBeDisabled();
});

test("an unfinished trip survives a restart, and so does what was typed for a receipt", async ({ page }) => {
  await open(page, { saveError: "Matkustajan nimi puuttuu." });
  await page.getByLabel("Selite").fill("Kahvi");
  await fillTrip(page);
  await page.getByLabel("Paluuaika").fill("12:05");
  await page.getByLabel("Hae päivärahat").check();
  await page.getByLabel("3.3. klo 8.00").fill("2");
  await page.getByRole("button", { name: "Lisää kulu" }).click();
  await page.keyboard.type("Juna");
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(page.locator("#toast")).toHaveText("Matkustajan nimi puuttuu.");
  await page.reload();
  await expect(page.getByRole("heading", { name: "Uusi matka" })).toBeVisible();
  await expect(page.getByLabel("Kohteen osoite")).toHaveValue("Tampere");
  await expect(page.getByLabel("3.3. klo 8.00")).toHaveValue("2");
  await expect(page.locator(".cost-description")).toHaveValue("Juna");
  await page.getByRole("radio", { name: "Kuitti" }).check();
  await expect(page.getByLabel("Selite")).toHaveValue("Kahvi");
  await expect.poll(async () => (await calls(page, "save_draft_details")).at(-1)?.details.is_trip).toBe(false);
});

test("free meals stay with their day when the times of the trip change", async ({ page }) => {
  await open(page);
  await fillTrip(page);
  await page.getByLabel("Paluuaika").fill("12:05");
  await page.getByLabel("Hae päivärahat").check();
  const meals = page.locator("#days input");
  await meals.nth(0).fill("2");
  await meals.nth(1).fill("1");
  await page.getByLabel("Lähtöaika").fill("09:00");
  await page.getByLabel("Lähtöaika").blur();
  await expect(page.locator("#days label").first()).toHaveText("3.3. klo 9.00 – 4.3. klo 9.00");
  await expect(meals.nth(0)).toHaveValue("2");
  await expect(meals.nth(1)).toHaveValue("1");

  // The trip starts a day later, and is saved at once.
  await page.locator("#trip-end_date").fill("2026-03-05");
  await page.locator("#trip-start_date").fill("2026-03-04");
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await expect(page.locator("#packages li")).toHaveCount(1);
  const [{ details }] = await calls(page, "save_package");
  expect(details.trip.free_meals).toEqual(["1", ""]);
});

test("meals stay with their day over a restart, also when the days are not known", async ({ page }) => {
  await open(page);
  await fillTrip(page);
  await page.getByLabel("Paluuaika").fill("12:05");
  await page.getByLabel("Hae päivärahat").check();
  const meals = page.locator("#days input");
  await meals.nth(0).fill("2");
  await meals.nth(1).fill("1");
  const stored = async () => (await calls(page, "save_draft_details")).at(-1)?.details.trip.start_date;

  // The app closes before the days of the new dates are known.
  const slowDays = () => page.evaluate(() => {
    window.beforeDays = () => new Promise((r) => { (window.releaseDays ??= []).push(r); });
  });
  await slowDays();
  await page.locator("#trip-end_date").fill("2026-03-05");
  await page.locator("#trip-start_date").fill("2026-03-04");
  await expect.poll(stored).toBe("2026-03-04");
  await page.reload();
  await expect(page.getByLabel("4.3. klo 8.00")).toHaveValue("1");
  await expect(meals.nth(1)).toHaveValue("");

  // And when a date is missing.
  await page.locator("#trip-start_date").fill("");
  await expect.poll(stored).toBe("");
  await page.reload();
  await expect(page.locator("#days-missing")).toBeVisible();
  await page.locator("#trip-start_date").fill("2026-03-03");
  await expect(meals.nth(0)).toHaveValue("2");
  await page.locator("#trip-start_date").fill("2026-03-04");
  await expect(meals.nth(0)).toHaveValue("1");

  await slowDays();
  // The date changes again while saving waits for the days.
  await page.locator("#trip-start_date").fill("2026-03-03");
  await page.locator("#trip-start_date").blur();
  await page.getByRole("button", { name: "Tallenna paketti" }).click();
  await page.locator("#trip-start_date").fill("2026-03-04");
  await page.locator("#trip-start_date").blur();
  await expect.poll(() => page.evaluate(() => window.releaseDays.length)).toBe(2);
  await page.evaluate(() => window.releaseDays.shift()());
  await page.evaluate(() => new Promise((r) => { setTimeout(r, 100); }));
  expect(await calls(page, "save_package")).toEqual([]);
  await page.evaluate(() => window.releaseDays.shift()());
  await expect(page.locator("#packages li")).toHaveCount(1);
  const [{ details }] = await calls(page, "save_package");
  expect(details.trip.free_meals).toEqual(["1", ""]);
});

test("the trip form fits a narrow phone", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await open(page);
  await fillTrip(page);
  await page.getByLabel("Paluuaika").fill("12:05");
  await page.getByLabel("Hae päivärahat").check();
  await expect(page.locator("#days label")).toHaveCount(2);
  await page.getByRole("button", { name: "Lisää kulu" }).click();
  expect(await page.evaluate(() => document.querySelector("main").scrollWidth)).toBeLessThanOrEqual(320);
});

const openPackages = (page) => page.getByRole("button", { name: /^Paketit/ }).click();
const noTrip = {
  traveller: "", purpose: "", destination: "", route: "", transport: "",
  start_date: "", start_time: "", end_date: "", end_time: "", kilometres: "", passengers: "",
  per_diem: false, free_meals: [], costs: [],
};
const purchase = {
  receipts: [
    { id: 101, filename: "kuitti.jpg", mime_type: "image/jpeg", content: PNG.toString("base64") },
    { id: 102, filename: "lasku.pdf", mime_type: "application/pdf", content: pdf.buffer.toString("base64") },
  ],
  details: {
    date: "2026-12-01", amount: "12,50", description: "Kahvi", note: "Muistiinpano",
    is_trip: false, trip: noTrip, meals_by_day: {},
  },
};

test("a saved purchase is opened, changed and saved again", async ({ page }) => {
  await open(page, { packages: [pkg("a", purchase), pkg("b")] });
  await openPackages(page);
  await page.getByRole("button", { name: "Muokkaa" }).first().click();
  await expect(page.getByRole("heading", { name: "Muokkaa kuittia" })).toBeVisible();
  await expect(page.getByText("Muokkaat tallennettua pakettia.")).toBeVisible();
  await expect(page.getByLabel("Kuitin päivä")).toHaveValue("2026-12-01");
  await expect(page.getByLabel("Summa, €")).toHaveValue("12,50");
  await expect(page.getByLabel("Selite")).toHaveValue("Kahvi");
  await expect(page.getByLabel("Muistiinpano")).toHaveValue("Muistiinpano");
  await expect(page.locator("#receipts li")).toHaveCount(2);

  // The opened package can be neither shared nor deleted, and the others can still be shared.
  await openPackages(page);
  const item = page.locator("#packages li").first();
  await expect(item).toContainText("Muokkaus kesken");
  await expect(item.getByRole("button")).toHaveText(["Jatka muokkausta"]);
  await expect(page.getByRole("button", { name: /^Jaa kaikki/ })).toBeHidden();
  await item.getByRole("button", { name: "Jatka muokkausta" }).click();

  // What the package has was not read from its photo again.
  expect(await calls(page, "read_draft_receipt")).toEqual([]);
  expect(await calls(page, "add_draft_receipt")).toEqual([]);
  await page.getByLabel("Summa, €").fill("13,50");
  await page.getByRole("button", { name: "Poista kuitti 2" }).click();
  await page.locator("#confirm").getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await page.locator("#input-files").setInputFiles(pdf);
  await expect(page.locator("#receipts li")).toHaveCount(2);
  await page.getByRole("button", { name: "Tallenna muutokset" }).click();

  await expect(page.locator("#toast")).toHaveText("Muutokset on tallennettu. Jaa paketti seuraavaksi.");
  await expect(page.locator("#packages li")).toHaveCount(2);
  await expect(page.locator("#packages li").first()).toContainText("13,50 €");
  await expect(page.locator("#packages li").first()).toContainText("Jakamatta");
  const [{ details }] = await calls(page, "save_package");
  expect(details).toEqual({ ...purchase.details, amount: "13,50" });
  await page.getByRole("button", { name: "Uusi" }).click();
  await expect(page.getByRole("heading", { name: "Uusi kuitti" })).toBeVisible();
  await expect(page.locator("#editing")).toBeHidden();
  await expect(page.getByRole("button", { name: "Tallenna paketti" })).toBeDisabled();
  await expect(page.getByLabel("Selite")).toHaveValue("");
});

test("a saved trip is opened with its days, meals and costs", async ({ page }) => {
  const trip = {
    traveller: "Testi Matkaaja", purpose: "Asiakastapaaminen", destination: "Tampere", route: "",
    transport: "Oma auto", start_date: "2026-03-03", start_time: "08:00", end_date: "2026-03-04",
    end_time: "12:05", kilometres: "120,5", passengers: "1", per_diem: true, free_meals: ["2", ""],
    costs: [{ description: "Hotelli", amount: "113,50" }],
  };
  const details = {
    date: "", amount: "", description: "", note: "", is_trip: true, trip,
    meals_by_day: { "2026-03-03": "2", "2026-03-04": "" },
  };
  await open(page, { packages: [pkg("a", { details, receipt_count: 0 })] });
  await openPackages(page);
  await page.getByRole("button", { name: "Muokkaa" }).click();
  await expect(page.getByRole("heading", { name: "Muokkaa matkaa" })).toBeVisible();
  await expect(page.getByLabel("3.3. klo 8.00")).toHaveValue("2");
  await expect(page.locator(".cost-description")).toHaveValue("Hotelli");
  await page.getByLabel("Omalla autolla, km").fill("130");
  await page.getByRole("button", { name: "Tallenna muutokset" }).click();
  await expect(page.locator("#packages li")).toHaveCount(1);
  const [saved] = await calls(page, "save_package");
  expect(saved.details).toEqual({ ...details, trip: { ...trip, kilometres: "130" } });
});

test("a cancelled edit is confirmed and leaves the package and the next purchase alone", async ({ page }) => {
  await open(page, { packages: [pkg("a", purchase)] });
  await openPackages(page);
  await page.getByRole("button", { name: "Muokkaa" }).click();
  await expect(page.getByLabel("Selite")).toHaveValue("Kahvi");
  const cancel = page.getByRole("button", { name: "Peruuta muokkaus" });
  await cancel.click();
  await page.locator("#confirm").getByRole("button", { name: "Jatka muokkausta" }).click();
  expect(await calls(page, "cancel_edit")).toEqual([]);

  // Typed just before cancelling, and a photo that is still being read.
  await page.getByLabel("Selite").fill("");
  await page.evaluate(() => {
    window.reading = { description: "Neste" };
    window.backend.hold = { suggest_description: new Promise((r) => { window.release = r; }) };
  });
  await page.locator("#input-camera").setInputFiles(photo);
  await expect.poll(() => calls(page, "suggest_description")).toHaveLength(1);
  await page.getByLabel("Muistiinpano").fill("Muutos");
  await cancel.click();
  await page.locator("#confirm").getByRole("button", { name: "Hylkää muutokset" }).click();
  await expect(page.locator("#packages li")).toContainText("Jakamatta");
  await expect(page.locator("#packages li")).toContainText("Ostos a");
  await release(page);
  await page.evaluate(() => new Promise((r) => { setTimeout(r, 400); }));
  const names = await page.evaluate(() => window.backend.calls.map((c) => c.name));
  expect(names.lastIndexOf("save_draft_details")).toBeLessThan(names.indexOf("cancel_edit"));
  await page.getByRole("button", { name: "Uusi" }).click();
  await expect(page.getByRole("heading", { name: "Uusi kuitti" })).toBeVisible();
  await expect(page.locator("#receipts li")).toHaveCount(0);
  await expect(page.getByLabel("Selite")).toHaveValue("");
  await expect(page.getByLabel("Muistiinpano")).toHaveValue("");

  // The dialog has its usual buttons again.
  await openPackages(page);
  await page.locator("#packages").getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#confirm button")).toHaveText(["Peruuta", "Poista"]);
});

test("a package is not opened over an unfinished purchase", async ({ page }) => {
  await open(page, { packages: [pkg("a", purchase)] });
  // Typed so recently that it is not stored yet.
  await page.getByLabel("Selite").fill("Lounas");
  await openPackages(page);
  await page.getByRole("button", { name: "Muokkaa" }).click();
  await expect(page.locator("#toast")).toContainText("Lomakkeella on keskeneräinen kuitti tai matka.");
  await expect(page.getByRole("heading", { name: "Paketit" })).toBeVisible();
  await page.getByRole("button", { name: "Uusi" }).click();
  await expect(page.getByLabel("Selite")).toBeEnabled();
  await expect(page.getByLabel("Selite")).toHaveValue("Lounas");
  await expect(page.locator("#editing")).toBeHidden();
});

test("a shared package can't be changed", async ({ page }) => {
  await open(page, { packages: [pkg("a", { shared: true })] });
  await openPackages(page);
  await expect(page.locator("#packages").getByRole("button")).toHaveText(["Jaa uudelleen", "Poista"]);
});

test("a package whose sharing was interrupted says so", async ({ page }) => {
  await open(page, { packages: [pkg("a", { editable: false })] });
  await openPackages(page);
  const item = page.locator("#packages li");
  await expect(item).toContainText("Jakaminen jäi kesken");
  await expect(item.getByRole("button")).toHaveText(["Jaa", "Poista"]);
  await item.getByRole("button", { name: "Poista" }).click();
  await expect(page.locator("#confirm-text")).toContainText("Varmista ensin, että se on tuotu kirjaan.");
});

test("a refused opening doesn't lose what is being read from a new photo", async ({ page }) => {
  await open(page, { packages: [pkg("a", purchase)] });
  await page.evaluate(() => {
    window.reading = { date: "2026-12-05", amount: "8,20" };
    window.backend.hold = {
      read_draft_receipt: new Promise((r) => { window.release = r; }),
      edit_package: new Promise((r) => { window.releaseEdit = r; }),
    };
  });
  await page.locator("#input-camera").setInputFiles(photo);
  await expect.poll(() => calls(page, "read_draft_receipt")).toHaveLength(1);
  await page.getByLabel("Muistiinpano").fill("Oma");
  await openPackages(page);
  await page.getByRole("button", { name: "Muokkaa" }).click();
  await expect.poll(() => calls(page, "edit_package")).toHaveLength(1);
  // The reading finishes while Rust is still deciding.
  await release(page);
  await expect(page.locator("#details [name=amount]")).toHaveValue("8,20");
  await page.evaluate(() => window.releaseEdit());
  await expect(page.locator("#toast")).toContainText("Lomakkeella on keskeneräinen");
  await page.getByRole("button", { name: "Uusi" }).click();
  await expect(page.getByLabel("Kuitin päivä")).toHaveValue("2026-12-05");
  await expect(page.getByLabel("Summa, €")).toHaveValue("8,20");
  await expect(page.getByLabel("Muistiinpano")).toHaveValue("Oma");
});

test("an open edit is shown as one after a restart", async ({ page }) => {
  await open(page, { packages: [pkg("a", purchase)] });
  await page.addInitScript(() => {
    const { invoke } = window.__TAURI__.core;
    window.__TAURI__.core.invoke = (name, args) => (name === "is_editing" ? Promise.resolve(true) : invoke(name, args));
    localStorage.setItem("details", JSON.stringify({ description: "Muutettu" }));
  });
  await page.reload();
  await expect(page.getByRole("heading", { name: "Muokkaa kuittia" })).toBeVisible();
  await expect(page.getByLabel("Selite")).toHaveValue("Muutettu");
  await expect(page.getByRole("button", { name: "Peruuta muokkaus" })).toBeVisible();
});

test("the buttons of a package fit a narrow phone", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await open(page, { packages: [pkg("a", purchase)] });
  await openPackages(page);
  const heights = await page.locator("#packages .btn").evaluateAll((all) => all.map((b) => b.offsetHeight));
  expect(heights).toEqual([48, 48, 48]);
  const tops = await page.locator("#packages .btn").evaluateAll((all) => all.map((b) => b.offsetTop));
  expect(new Set(tops).size).toBe(1);
  await page.getByRole("button", { name: "Muokkaa" }).click();
  await expect(page.locator("#editing")).toBeVisible();
  expect(await page.evaluate(() => document.querySelector("main").scrollWidth)).toBeLessThanOrEqual(320);
});

test("the focus is shown on the button that has it", async ({ page }) => {
  await open(page);
  const camera = page.getByText("Kuvaa kuitti", { exact: true });
  const files = page.getByText("Valitse tiedosto", { exact: true });
  await page.locator("#kind-purchase").focus();
  for (const [input, focused, other] of [["#input-camera", camera, files], ["#input-files", files, camera]]) {
    // Not with Tab: Safari skips file inputs by default. After a key press, focus is shown.
    await page.keyboard.press("Shift");
    await page.locator(input).focus();
    await expect(focused).toHaveCSS("outline-style", "solid");
    await expect(other).toHaveCSS("outline-style", "none");
  }
});

test("the hint about sharing names the sharing of this phone", async ({ page }, { project }) => {
  await open(page);
  await page.getByRole("button", { name: /^Paketit/ }).click();
  const [own, other] = project.name === "android" ? ["Quick Sharella", "AirDrop"] : ["AirDropilla", "Quick Share"];
  const hint = page.locator("#view-packages .hint");
  await expect(hint).toContainText(`Jaa paketti tietokoneelle esimerkiksi ${own}, sähköpostilla tai pilvikansion kautta.`);
  await expect(hint).not.toContainText(other);
});

test("the buttons of a package say which package they are for", async ({ page }) => {
  const supplies = { description: "Toimistotarvikkeet", amount: "12,40" };
  await open(page, { packages: [
    pkg("a", supplies),
    pkg("b", { description: null, amount: null, shared: true }),
    pkg("c", { ...supplies, date: "2026-12-02" }),
    pkg("d", { description: "Kahvi" }),
    pkg("e", { description: "Kahvi", editable: false }),
    pkg("f", { ...purchase, description: "Lounas <b>" }),
  ] });
  await openPackages(page);
  const names = () => page.locator("#packages .btn").evaluateAll((all) => all.map((b) => b.ariaLabel));
  expect(await names()).toEqual([
    "Jaa, Toimistotarvikkeet, 12,40 €, 1.12.2026",
    "Muokkaa, Toimistotarvikkeet, 12,40 €, 1.12.2026",
    "Poista, Toimistotarvikkeet, 12,40 €, 1.12.2026",
    "Jaa uudelleen, Kuitti, 1.12.2026",
    "Poista, Kuitti, 1.12.2026",
    "Jaa, Toimistotarvikkeet, 12,40 €, 2.12.2026",
    "Muokkaa, Toimistotarvikkeet, 12,40 €, 2.12.2026",
    "Poista, Toimistotarvikkeet, 12,40 €, 2.12.2026",
    "Jaa, Kahvi, 12,50 €, 1.12.2026, 4. paketti",
    "Muokkaa, Kahvi, 12,50 €, 1.12.2026, 4. paketti",
    "Poista, Kahvi, 12,50 €, 1.12.2026, 4. paketti",
    "Jaa, Kahvi, 12,50 €, 1.12.2026, 5. paketti",
    "Poista, Kahvi, 12,50 €, 1.12.2026, 5. paketti",
    "Jaa, Lounas <b>, 12,50 €",
    "Muokkaa, Lounas <b>, 12,50 €",
    "Poista, Lounas <b>, 12,50 €",
  ]);

  // The question names the package too.
  await page.getByRole("button", { name: "Poista, Lounas <b>, 12,50 €" }).click();
  await expect(page.locator("#confirm-text")).toContainText("Pakettia ”Lounas <b>, 12,50 €” ei ole jaettu.");
  await page.locator("#confirm").getByRole("button", { name: "Peruuta" }).click();
  await page.getByRole("button", { name: "Poista, Kuitti, 1.12.2026" }).click();
  await expect(page.locator("#confirm-text")).toContainText("Poistetaanko paketti ”Kuitti, 1.12.2026” puhelimesta?");
  await page.locator("#confirm").getByRole("button", { name: "Peruuta" }).click();

  await page.getByRole("button", { name: "Muokkaa, Lounas" }).click();
  await openPackages(page);
  await expect(page.getByRole("button", { name: "Jatka muokkausta, Lounas <b>, 12,50 €" })).toBeVisible();
});

test("the button that deletes a cost follows what is typed in it", async ({ page }) => {
  await open(page);
  await page.getByRole("radio", { name: "Matka" }).check();
  const names = () => page.locator("#costs .btn").evaluateAll((all) => all.map((b) => b.ariaLabel));
  await page.getByRole("button", { name: "Lisää kulu" }).click();
  await page.getByRole("button", { name: "Lisää kulu" }).click();
  expect(await names()).toEqual(["Poista kulu 1", "Poista kulu 2"]);
  await page.locator(".cost-description").nth(1).fill("Hotelli");
  await page.locator(".cost-amount").nth(1).fill("113,50");
  expect(await names()).toEqual(["Poista kulu 1", "Poista kulu 2, Hotelli, 113,50 €"]);
  await page.getByRole("button", { name: "Poista kulu 1" }).click();
  expect(await names()).toEqual(["Poista kulu 1, Hotelli, 113,50 €"]);
  await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("details"))?.trip.costs.length)).toBe(1);
  await page.reload();
  await expect(page.getByRole("button", { name: "Poista kulu 1, Hotelli, 113,50 €" })).toBeVisible();
});

/** The text size of the phone. On an iPhone it is the font size of the root element. */
const setTextSize = (page, scale) => page.addStyleTag({ content: `html { font-size: ${17 * scale}px !important; }` });

test("all text follows the text size of the phone", async ({ page }) => {
  await open(page, { packages: [pkg("a", purchase), pkg("b")] });
  await page.locator("#input-files").setInputFiles(pdf);
  await expect(page.locator("#receipts li")).toHaveCount(1);
  await page.evaluate(() => { $("costs").append(costRow()); toast("Valmis"); });
  const sizes = () => page.evaluate(() => [...document.querySelectorAll("body, body *:not(script, [type=radio], [type=file])")].map((e) => (
    [`${e.tagName} ${e.id} ${e.className}`, parseFloat(getComputedStyle(e).fontSize)])));
  const normal = await sizes();
  // As before the text size was followed.
  expect(await page.evaluate(() => getComputedStyle(document.body).fontSize)).toBe("17px");
  await setTextSize(page, 2);
  const large = await sizes();
  for (const [i, [name, size]] of normal.entries()) expect.soft(large[i][1], name).toBeCloseTo(2 * size, 1);
  // Smaller text in a field would make an iPhone zoom the page.
  await setTextSize(page, 0.8);
  await expect(page.locator("[name=description]")).toHaveCSS("font-size", "16px");
});

for (const width of [320, 360, 412]) {
  test(`everything can be used with text at 200% on a phone ${width} px wide`, async ({ page }) => {
    await page.setViewportSize({ width, height: 640 });
    await open(page, { packages: [
      pkg("a", { ...purchase, amount: "999 999 999 999,99", description: "x".repeat(200) }),
      pkg("b", { shared: true }),
      pkg("c", { editable: false }),
    ] });
    await setTextSize(page, 2);
    /** Nothing goes over the side of the page, and no button or label is cut or split inside a word. */
    const check = async (what) => expect.soft(await page.evaluate(() => {
      const faults = [];
      for (const e of document.querySelectorAll("main, main *, .tabs, .tabs *, #toast, dialog[open], dialog[open] *")) {
        const { left, right, width: w } = e.getBoundingClientRect();
        if (w && !e.matches(".file") && (left < -0.5 || right > innerWidth + 0.5)) faults.push(`outside: ${e.outerHTML.slice(0, 80)}`);
      }
      for (const e of document.querySelectorAll(".btn, .tabs button, .receipts button, .kind span, label")) {
        if (!e.getClientRects().length) continue;
        if (e.scrollWidth > e.clientWidth + 1) faults.push(`cut: ${e.textContent}`);
        const text = [...e.childNodes].find((n) => n.nodeType === Node.TEXT_NODE && n.data.trim());
        for (const word of text?.data.matchAll(/\S+/g) ?? []) {
          const range = document.createRange();
          range.setStart(text, word.index);
          range.setEnd(text, word.index + word[0].length);
          if (new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size > 1) faults.push(`split: ${word[0]}`);
        }
      }
      return faults;
    }), what).toEqual([]);

    await page.locator("#input-files").setInputFiles([photo, pdf, photo]);
    await expect(page.locator("#receipts li")).toHaveCount(3);
    await check("a purchase");
    await fillTrip(page);
    await page.getByLabel("Paluuaika").fill("12:05");
    await page.getByLabel("Hae päivärahat").check();
    await expect(page.locator("#days label")).toHaveCount(2);
    await page.getByRole("button", { name: "Lisää kulu" }).click();
    await page.locator(".cost-amount").fill("1 113,50");
    await check("a trip");
    const top = (id) => page.locator(id).evaluate((e) => e.getBoundingClientRect().top);
    expect(await top("#trip-start_time")).toBeGreaterThan(await top("#trip-start_date"));

    await openPackages(page);
    await check("packages");
    await page.locator("#packages .btn", { hasText: "Poista" }).first().click();
    await check("the question before deleting");
    // The question is longer than the screen, so it scrolls to its buttons.
    await page.locator("#confirm-ok").scrollIntoViewIfNeeded();
    await expect(page.locator("#confirm-ok")).toBeInViewport({ ratio: 1 });
    await page.locator("#confirm-cancel").click();
    await page.evaluate(() => toast("Kuvaa ei voi avata. Vain PDF-, JPEG- ja PNG-tiedostot käyvät.", true));
    await check("a message");
    const [toastBottom, tabsTop] = await page.evaluate(() => [
      $("toast").getBoundingClientRect().bottom, document.querySelector(".tabs").getBoundingClientRect().top]);
    expect(toastBottom).toBeLessThan(tabsTop);
    await page.getByRole("button", { name: "Uusi" }).click();
    await page.locator("#btn-save").click();
    await expect(page.locator("#packages li")).toHaveCount(4);
  });
}

// Seen on an iPhone 12, where these were cut or split at sizes up to 200%.
test("amounts, package titles and dialogs have room for large text", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page, { packages: [pkg("a", { ...purchase, description: "Toimistotarvikkeet", amount: "1 234,50" })] });
  const date = page.getByLabel("Kuitin päivä");
  const amount = page.getByLabel("Summa, €");
  const top = (field) => field.evaluate((e) => e.getBoundingClientRect().top);
  await amount.fill("1 234,50");
  expect(await top(amount)).toBeCloseTo(await top(date), 0); // Side by side at the normal size.

  for (const scale of [1.35, 1.94]) {
    await setTextSize(page, scale);
    expect.soft(await amount.evaluate((e) => e.scrollWidth - e.clientWidth), `${scale}`).toBeLessThanOrEqual(0);
  }
  const lines = (locator, word) => locator.evaluate((e, word) => {
    const text = e.firstChild;
    const range = document.createRange();
    range.setStart(text, text.data.indexOf(word));
    range.setEnd(text, text.data.indexOf(word) + word.length);
    return new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size;
  }, word);
  for (const scale of [1.35, 1.94]) {
    await setTextSize(page, scale);
    await openPackages(page);
    expect.soft(await lines(page.locator("#packages .head span").first(), "Toimistotarvikkeet"), `${scale}`).toBe(1);
    await page.evaluate(() => { confirmDelete("Hylätäänkö?", { ok: "Hylkää muutokset", cancel: "Jatka muokkausta" }); });
    expect.soft(await lines(page.locator("#confirm-cancel"), "muokkausta"), `${scale}`).toBe(1);
    expect.soft(await page.locator("#confirm").evaluate((e) => e.offsetWidth), `${scale}`).toBe(350);
    await page.locator("#confirm-cancel").click();
  }
});

test("a date and an amount are never cut between the normal size and 200%", async ({ page }) => {
  await open(page);
  const fields = [page.getByLabel("Kuitin päivä"), page.getByLabel("Summa, €")];
  await fields[0].fill("2026-12-29");
  await fields[1].fill("1 234,50");
  for (const width of [320, 360, 390]) {
    await page.setViewportSize({ width, height: 640 });
    for (const scale of [1, 1.12, 1.24, 1.35, 1.5, 1.65, 1.8, 2]) {
      await setTextSize(page, scale);
      const [date, amount] = await Promise.all(fields.map((f) => f.evaluate((e) => {
        const text = document.createElement("canvas").getContext("2d");
        const style = getComputedStyle(e);
        text.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
        const room = e.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
        return { spare: room - text.measureText(e.type === "date" ? "29.12.2026" : e.value).width, top: e.getBoundingClientRect().top };
      })));
      expect.soft(date.spare, `date, ${width} px, ${scale}`).toBeGreaterThanOrEqual(20); // Android has an icon there.
      expect.soft(amount.spare, `amount, ${width} px, ${scale}`).toBeGreaterThanOrEqual(0);
      if (scale === 1) expect.soft(amount.top, `${width} px`).toBeCloseTo(date.top, 0);
    }
  }
});

test("a long file name is whole above its button", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await open(page);
  await page.locator("#input-files").setInputFiles({ ...pdf, name: "lasku-2026-12-toimistotarvikkeet-ja-tulostuspaperi.pdf" });
  for (const scale of [1, 2, 3]) {
    await setTextSize(page, scale);
    const [text, button] = await page.locator("#receipts li").evaluate((li) => {
      const range = document.createRange();
      range.selectNodeContents(li.querySelector(".pdf"));
      return [range.getBoundingClientRect().bottom, li.querySelector("button").getBoundingClientRect().top];
    });
    expect(text, `${scale}`).toBeLessThanOrEqual(button);
  }
});

test("a long message stays while it is scrolled", async ({ page }) => {
  await page.clock.install();
  await open(page);
  await page.evaluate(() => toast("Pitkä viesti. ".repeat(200), true));
  await page.clock.runFor(7000);
  await page.locator("#toast").evaluate((e) => new Promise((resolve) => {
    e.addEventListener("scroll", resolve, { once: true });
    e.scrollTop = 100;
  }));
  await page.clock.runFor(7000);
  await expect(page.locator("#toast")).toBeVisible();
  await page.clock.runFor(2000);
  await expect(page.locator("#toast")).toBeHidden();
});

/** Scan what is shown now. The page must have no faults that axe can see. */
async function scan(page, what) {
  await expect(page.locator("body")).not.toHaveClass(/busy/); // Its buttons are faded.
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  const found = violations.flatMap((v) => v.nodes.map((n) => `${v.id}: ${n.target} ${n.failureSummary}`));
  expect.soft(found, what).toEqual([]);
}

for (const colorScheme of ["light", "dark"]) {
  test(`axe finds no faults in the forms (${colorScheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme });
    await open(page);
    await scan(page, "an empty form");
    await page.evaluate(() => { window.reading = { date: "2026-12-05", amount: "8,20" }; });
    await page.locator("#input-files").setInputFiles([photo, pdf]);
    await expect(page.locator("#receipts li")).toHaveCount(2);
    await expect(page.locator("#suggested")).toBeVisible();
    await scan(page, "a purchase with suggestions");

    await fillTrip(page);
    await page.getByLabel("Hae päivärahat").check();
    await expect(page.locator("#days-missing")).toBeVisible();
    await scan(page, "a trip without its days");
    await page.getByLabel("Paluuaika").fill("12:05");
    await expect(page.locator("#days label")).toHaveCount(2);
    await page.getByRole("button", { name: "Lisää kulu" }).click();
    await scan(page, "a trip with everything visible");
  });

  test(`axe finds no faults in the packages and messages (${colorScheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme });
    await open(page, { packages: [
      pkg("open", purchase),
      pkg("unshared"),
      pkg("shared", { shared: true }),
      pkg("interrupted", { editable: false }),
    ] });
    await page.locator("#input-files").setInputFiles({ ...photo, buffer: Buffer.from("x") });
    await expect(page.locator("#toast.error")).toBeVisible();
    await scan(page, "an error");
    await page.locator("#input-files").setInputFiles(pdf);
    await page.getByRole("button", { name: "Tallenna paketti" }).click();
    await expect(page.locator("#toast:not(.error)")).toBeVisible();
    await scan(page, "a message");

    await openPackages(page);
    await page.getByRole("button", { name: "Muokkaa, Ostos open" }).click();
    await expect(page.locator("#editing")).toBeVisible();
    await scan(page, "a package being edited");
    await openPackages(page);
    await expect(page.locator("#packages li")).toHaveCount(5);
    await scan(page, "packages in each state");
    await page.getByRole("button", { name: "Poista, Ostos unshared" }).click();
    await expect(page.locator("#confirm")).toBeVisible();
    await scan(page, "the question before deleting");
  });
}
