"use strict";

const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);

/** Long side of a stored photo. Small print stays legible and a page takes about 1 MB. */
const MAX_PHOTO_SIDE = 2600;

/** Build an element. Text always goes in as text, never as HTML. */
function el(tag, props = {}, ...children) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

let toastTimer;
let toastTime;
function hideToastLater() {
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { $("toast").hidden = true; }, toastTime);
}
// With large text a long message scrolls, and it stays while it is being read.
$("toast").addEventListener("scroll", hideToastLater);

function toast(text, isError = false) {
  $("toast").textContent = text;
  $("toast").classList.toggle("error", isError);
  $("toast").hidden = false;
  $("toast").scrollTop = 0;
  toastTime = isError ? 8000 : 4000;
  hideToastLater();
}

/**
 * Run one action at a time and show its error. A second tap while it runs does nothing, but
 * with `wait` the action runs afterwards.
 */
let running = null;
async function run(action, { wait = false } = {}) {
  if (running && !wait) return;
  while (running) await running;
  running = (async () => {
    document.body.classList.add("busy");
    try {
      await action();
    } catch (e) {
      toast(typeof e === "string" ? e : e?.message || "Jokin meni pieleen.", true);
    } finally {
      document.body.classList.remove("busy");
      running = null;
    }
  })();
  await running;
}

function confirmDelete(text, { ok = "Poista", cancel = "Peruuta" } = {}) {
  const dialog = $("confirm");
  $("confirm-text").textContent = text;
  $("confirm-ok").textContent = ok;
  $("confirm-cancel").textContent = cancel;
  dialog.returnValue = "cancel";
  dialog.showModal();
  dialog.focus({ preventScroll: true });
  return new Promise((resolve) => {
    dialog.addEventListener("close", () => resolve(dialog.returnValue === "ok"), { once: true });
  });
}

// --- Views

function show(view) {
  for (const name of ["new", "packages"]) {
    $(`view-${name}`).hidden = name !== view;
    if (name === view) $(`tab-${name}`).setAttribute("aria-current", "page");
    else $(`tab-${name}`).removeAttribute("aria-current");
  }
  document.querySelector("main").scrollTop = 0;
  window.scrollTo(0, 0);
}

// --- New receipt or trip

const thumbnails = new Map();
let useNativeCamera = false;
let nativeCameraSettled = false;

/** Field name → the value read from a photo and the receipt it came from. */
const suggestions = new Map();
const SUGGESTABLE = ["date", "amount", "description"];

function utcOffsetMinutes() {
  return -new Date().getTimezoneOffset();
}

/** A suggestion that the user has changed is the user's own. */
function showSuggestions() {
  for (const [name, { value }] of suggestions) {
    if ($("details").elements.namedItem(name).value !== value) suggestions.delete(name);
  }
  for (const name of SUGGESTABLE) {
    $("details").elements.namedItem(name).classList.toggle("suggested", suggestions.has(name));
  }
  $("suggested").hidden = suggestions.size === 0;
}

/**
 * Photos still to be read. Reading is slow, so it runs behind the other actions, one photo at a
 * time. A removed or saved photo leaves this set, and whatever is still read from it is dropped.
 */
const unread = new Set();
let reading = Promise.resolve();
let readingPhase = null;

const isEmpty = (name) => $("details").elements.namedItem(name).value === "";

function updateReadingStatus() {
  const node = $("reading-status");
  let text = "";
  if (readingPhase && unread.has(readingPhase.id) && !$("details-fields").disabled) {
    if (readingPhase.stage === "ocr" && SUGGESTABLE.some(isEmpty)) {
      text = "Luetaan kuittia…";
    } else if (readingPhase.stage === "description" && isEmpty("description")) {
      text = "Ehdotetaan selitettä…";
    }
  }
  node.textContent = text;
  node.hidden = text === "";
}

function readInBackground(ids) {
  for (const id of ids) {
    unread.add(id);
    reading = reading
      .then(() => suggestDetails(id))
      .catch(() => {}) // The photo is already stored, so a failure loses nothing.
      .finally(() => {
        unread.delete(id);
        if (readingPhase?.id === id) readingPhase = null;
        updateReadingStatus();
      });
  }
}

/** Fill empty fields from a photo: first the date and total, then the slower description. */
async function suggestDetails(id) {
  if (!unread.has(id) || !SUGGESTABLE.some(isEmpty)) return;
  readingPhase = { id, stage: "ocr" };
  updateReadingStatus();
  const { date, amount, text } = await invoke("read_draft_receipt", {
    id, utcOffsetMinutes: utcOffsetMinutes(),
  });
  fillEmpty(id, { date, amount });
  if (!text || !unread.has(id) || !isEmpty("description")) return;
  readingPhase = { id, stage: "description" };
  updateReadingStatus();
  fillEmpty(id, { description: await invoke("suggest_description", { text }) });
}

function fillEmpty(id, values) {
  // Checked after each wait: the photo may be gone and the user may have typed something.
  if (!unread.has(id) || $("details-fields").disabled) return;
  let filled = false;
  for (const [name, value] of Object.entries(values)) {
    if (!value || !isEmpty(name)) continue;
    $("details").elements.namedItem(name).value = value;
    suggestions.set(name, { id, value });
    filled = true;
  }
  if (!filled) return;
  showSuggestions();
  storeDetailsInBackground();
}

/** What was read from a removed photo must not stay for the next one. */
async function withdrawSuggestions(id) {
  const withdrawn = [...suggestions].filter(([, s]) => s.id === id);
  if (withdrawn.length === 0) return;
  for (const [name] of withdrawn) {
    $("details").elements.namedItem(name).value = "";
    suggestions.delete(name);
  }
  showSuggestions();
  updateReadingStatus();
  await storeDetails();
}

async function renderReceipts(receipts) {
  for (const id of thumbnails.keys()) {
    if (!receipts.some((r) => r.id === id)) thumbnails.delete(id);
  }
  const items = [];
  for (const [i, r] of receipts.entries()) {
    const label = `Kuitti ${i + 1}`;
    let preview;
    if (r.mime_type === "application/pdf") {
      preview = el("span", { className: "pdf" }, r.filename);
    } else {
      if (!thumbnails.has(r.id)) {
        const content = await invoke("draft_receipt_content", { id: r.id });
        thumbnails.set(r.id, `data:${r.mime_type};base64,${content}`);
      }
      preview = el("img", { alt: label, src: thumbnails.get(r.id) });
    }
    const remove = el("button", { type: "button", textContent: "Poista", ariaLabel: `Poista ${label.toLowerCase()}` });
    remove.addEventListener("click", async () => {
      if (running || $("confirm").open) return;
      if (!(await confirmDelete(`Poistetaanko ${label.toLowerCase()}?`))) return;
      await run(async () => {
        const left = await invoke("remove_draft_receipt", { id: r.id });
        unread.delete(r.id);
        updateReadingStatus();
        await renderReceipts(left);
        await withdrawSuggestions(r.id);
      }, { wait: true }); // A photo may have started processing behind the dialog.
    });
    items.push(el("li", {}, preview, remove));
  }
  $("receipts").replaceChildren(...items);
  $("receipts-empty").hidden = items.length > 0;
  updateSaveButton();
}

/** Only a trip can be without receipts. */
function updateSaveButton() {
  $("btn-save").disabled = !$("kind-trip").checked && $("receipts").children.length === 0;
}

/**
 * Redraw a photo as an upright JPEG of reasonable size. This also drops the metadata, such as
 * where the photo was taken, and turns the iPhone's HEIC into a type kirja accepts.
 */
async function preparePhoto(file) {
  // Without its declared type, which WebKit would trust over the content.
  const url = URL.createObjectURL(file.slice());
  try {
    const img = new Image();
    img.src = url;
    await img.decode().catch(() => {
      throw new Error("Kuvaa ei voi avata. Vain PDF-, JPEG- ja PNG-tiedostot käyvät.");
    });
    const scale = Math.min(1, MAX_PHOTO_SIDE / Math.max(img.naturalWidth, img.naturalHeight));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
    canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
    const context = canvas.getContext("2d");
    context.fillStyle = "#fff"; // JPEG has no transparency
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.drawImage(img, 0, 0, canvas.width, canvas.height);
    const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", 0.85));
    if (!blob) throw new Error("Kuvan käsittely ei onnistunut.");
    return blob;
  } finally {
    URL.revokeObjectURL(url);
  }
}

function toBase64(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result.slice(reader.result.indexOf(",") + 1));
    reader.onerror = () => reject(new Error("Tiedoston lukeminen ei onnistunut."));
    reader.readAsDataURL(blob);
  });
}

function fromBase64(base64, type) {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return new Blob([bytes], { type });
}

async function addFiles(input) {
  const files = [...input.files];
  input.value = ""; // So that the same file can be chosen again.
  const photos = [];
  // Never drop a receipt because the previous one is still being handled.
  await run(async () => {
    for (const file of files) {
      // By content: a photo named .pdf must not skip the redraw and keep its location.
      const isPdf = (await file.slice(0, 5).text()) === "%PDF-";
      if (isPdf && file.size > 25 * 1024 * 1024) {
        throw new Error("Tiedosto on liian suuri (enintään 25 Mt).");
      }
      const content = await toBase64(isPdf ? file : await preparePhoto(file));
      const filename = isPdf ? file.name : "kuitti.jpg";
      const receipts = await invoke("add_draft_receipt", { filename, content });
      if (!isPdf) photos.push(receipts.at(-1).id);
      await renderReceipts(receipts);
    }
  }, { wait: true });
  // Only when every file is on the disk: Android may close the app at any time.
  readInBackground(photos);
}

/**
 * Redraw and store the photos taken with the native Android camera, including ones left on disk
 * if Android closed the app. A photo that fails stays on the phone until it is attached or the
 * user deletes it.
 */
async function attachCameraPhotos() {
  if (!useNativeCamera) return;
  const photos = [];
  const failed = [];
  let capturing = false;
  await run(async () => {
    const pending = await invoke("pending_camera_photos");
    capturing = pending.capturing;
    let receipts = null;
    for (const id of pending.ids) {
      try {
        const original = fromBase64(await invoke("camera_photo_content", { id }), "image/jpeg");
        const content = await toBase64(await preparePhoto(original));
        const attached = await invoke("attach_camera_photo", { id, content });
        receipts = attached.receipts;
        if (attached.added !== null) photos.push(attached.added);
      } catch (e) {
        failed.push({ id, error: typeof e === "string" ? e : e?.message || "Jokin meni pieleen." });
      }
    }
    if (receipts) await renderReceipts(receipts);
  }, { wait: true });
  readInBackground(photos);
  // This page was loaded while the camera was open, so nobody else attaches its photo.
  if (capturing) setTimeout(attachCameraPhotos, 500);
  for (const { id, error } of failed) await offerDiscard(id, error);
}

async function offerDiscard(id, error) {
  if ($("confirm").open) {
    toast(error, true);
    return;
  }
  const discard = await confirmDelete(
    `Kameran kuvaa ei voitu lisätä. ${error} Kuva on tallessa puhelimessa, ja sitä yritetään lisätä`
    + " uudelleen, kun otat seuraavan kuvan tai avaat sovelluksen. Poistetaanko kuva pysyvästi?",
  );
  if (discard) await run(() => invoke("discard_camera_photo", { id }), { wait: true });
}

async function takeNativePhoto() {
  let captured = false;
  await run(async () => {
    captured = await invoke("take_photo");
  });
  if (captured) await attachCameraPhotos();
}

const PURCHASE_FIELDS = ["date", "amount", "description", "note"];
const TRIP_FIELDS = [
  "traveller", "purpose", "destination", "route", "transport",
  "start_date", "start_time", "end_date", "end_time", "kilometres", "passengers",
];
const TRIP_TIMES = ["start_date", "start_time", "end_date", "end_time"];

const EMPTY_TEXTS = {
  purchase: "Kuvaa kuitti tai valitse tiedosto. Saman ostoksen sivut ja liitteet tulevat samaan pakettiin.",
  trip: "Kuvaa matkan kuitit, jos niitä on, esimerkiksi majoituksesta ja pysäköinnistä.",
};

/** Whether the form shows a saved package. Rust knows it over a restart. */
let editing = false;

/** The free meals as typed, also of days that the trip does not have now. */
const mealsByDay = new Map();
/** The days of the trip, when they were last known. */
let mealDays = [];

/** Meals belong to a calendar day, so they stay with it when the times of the trip are corrected.
    Two travel days can start on the same day only when the clocks change in October. */
function mealDayKeys(starts) {
  const dates = starts.map((start) => start.slice(0, 10));
  return dates.map((date, i) => (date === dates[i - 1] ? `${date}+` : date));
}

/** Everything as typed, also what is in the hidden part of the form. */
function details() {
  const purchase = PURCHASE_FIELDS.map((name) => [name, $("details").elements.namedItem(name).value]);
  const trip = TRIP_FIELDS.map((name) => [name, $(`trip-${name}`).value]);
  return {
    ...Object.fromEntries(purchase),
    is_trip: $("kind-trip").checked,
    trip: {
      ...Object.fromEntries(trip),
      per_diem: $("trip-per_diem").checked,
      free_meals: mealDays.map((day) => mealsByDay.get(day) ?? ""),
      costs: [...$("costs").children].map((li) => ({
        description: li.querySelector(".cost-description").value,
        amount: li.querySelector(".cost-amount").value,
      })),
    },
    meals_by_day: Object.fromEntries(mealsByDay),
  };
}

function showDetails({ is_trip, trip, meals_by_day, ...purchase }) {
  for (const name of PURCHASE_FIELDS) $("details").elements.namedItem(name).value = purchase[name];
  for (const name of TRIP_FIELDS) $(`trip-${name}`).value = trip[name];
  $("trip-per_diem").checked = trip.per_diem;
  mealDays = [];
  mealsByDay.clear();
  for (const [day, meals] of Object.entries(meals_by_day)) mealsByDay.set(day, meals);
  $("days").replaceChildren();
  $("costs").replaceChildren(...trip.costs.map(costRow));
  nameCosts();
  $(is_trip ? "kind-trip" : "kind-purchase").checked = true;
  showKind();
  daysShown = updateDays();
}

function showKind() {
  const isTrip = $("kind-trip").checked;
  $("title-new").textContent = editing
    ? (isTrip ? "Muokkaa matkaa" : "Muokkaa kuittia")
    : (isTrip ? "Uusi matka" : "Uusi kuitti");
  $("receipts-empty").textContent = isTrip ? EMPTY_TEXTS.trip : EMPTY_TEXTS.purchase;
  $("purchase").hidden = isTrip;
  $("trip").hidden = !isTrip;
  updateSaveButton();
}

function setFieldsDisabled(disabled) {
  $("details-fields").disabled = disabled;
  $("kind").disabled = disabled;
}

/** Rust counts the travel days. Only the answer to the latest question is shown. */
let daysQuestion = 0;
let daysShown = Promise.resolve();
async function updateDays() {
  const question = ++daysQuestion;
  $("meals").hidden = !$("trip-per_diem").checked;
  if ($("meals").hidden) return;
  const [startDate, startTime, endDate, endTime] = TRIP_TIMES.map((name) => $(`trip-${name}`).value);
  let days = [];
  let missing = "";
  try {
    days = await invoke("travel_days", { startDate, startTime, endDate, endTime });
  } catch (e) {
    missing = String(e);
  }
  if (question !== daysQuestion) return;
  if (days.length) mealDays = mealDayKeys(days.map(([start]) => start));
  $("days-missing").textContent = missing;
  $("days-missing").hidden = missing === "";
  $("days").replaceChildren(...days.map(([start, end], i) => {
    const input = el("input", {
      type: "text", inputMode: "numeric", placeholder: "0", maxLength: 1, className: "money", value: mealsByDay.get(mealDays[i]) ?? "",
    });
    const day = mealDays[i];
    input.addEventListener("input", () => mealsByDay.set(day, input.value));
    return el("label", { className: "day" }, el("span", {}, `${formatMoment(start)} – ${formatMoment(end)}`), input);
  }));
}

/** `2026-03-03T08:00:00` → `3.3. klo 8.00` */
function formatMoment(iso) {
  const [date, time] = iso.split("T");
  const [, month, day] = date.split("-").map(Number);
  const [hours, minutes] = time.split(":");
  return `${day}.${month}. klo ${Number(hours)}.${minutes}`;
}

function costRow({ description = "", amount = "" } = {}) {
  const remove = el("button", { type: "button", className: "btn", textContent: "Poista" });
  const row = el("li", {},
    el("label", {}, "Kulu", el("input", {
      type: "text", className: "cost-description", maxLength: 200, placeholder: "Esim. junalippu", value: description,
    })),
    el("div", { className: "cost-sum" },
      el("label", {}, "Summa sis. ALV, €", el("input", {
        type: "text", inputMode: "decimal", className: "cost-amount money", maxLength: 20, placeholder: "0,00", value: amount,
      })),
      remove));
  remove.addEventListener("click", () => {
    row.remove();
    nameCosts();
    storeDetailsInBackground();
  });
  return row;
}

/** The buttons look alike, so a screen reader is told what each one deletes. */
function nameCosts() {
  for (const [i, row] of [...$("costs").children].entries()) {
    const description = row.querySelector(".cost-description").value.trim();
    const amount = row.querySelector(".cost-amount").value.trim();
    row.querySelector(".btn").ariaLabel = [`Poista kulu ${i + 1}`, description, amount && `${amount} €`]
      .filter(Boolean).join(", ");
  }
}

let detailsTimer = null;
let detailsWritten = Promise.resolve();

/**
 * Write the details to the phone now, since Android may close the app at any time. Writes go
 * one after another, so that an old one never lands on top of a new one or in the next purchase.
 */
function storeDetails(values = details()) {
  clearTimeout(detailsTimer);
  detailsTimer = null;
  detailsWritten = detailsWritten
    .catch(() => {}) // Reported by the call that made it.
    .then(() => invoke("save_draft_details", { details: values }));
  return detailsWritten;
}

function storeDetailsInBackground() {
  storeDetails().catch((e) => toast(String(e), true));
}

/** The fields stay disabled if this fails, so that an empty form can't replace what is stored. */
async function restoreDetails() {
  const [stored, isEditing] = await Promise.all([invoke("draft_details"), invoke("is_editing")]);
  editing = isEditing;
  $("editing").hidden = !editing;
  $("btn-save").textContent = editing ? "Tallenna muutokset" : "Tallenna paketti";
  showDetails(stored);
  setFieldsDisabled(false);
  showSuggestions();
}

async function save() {
  if ($("details-fields").disabled) {
    await restoreDetails();
    toast("Tarkista aiemmin kirjoittamasi tiedot ja tallenna uudelleen.");
    return;
  }
  // The meals go into the package in the order of the days. The dates can change during the wait.
  for (let shown; shown !== daysShown;) {
    shown = daysShown;
    await shown;
  }
  const values = details();
  const wasEditing = editing;
  // Whatever was typed while saving would end up in neither package.
  setFieldsDisabled(true);
  updateReadingStatus();
  try {
    await storeDetails(values);
  } catch (e) {
    setFieldsDisabled(false);
    updateReadingStatus();
    throw e;
  }
  document.activeElement?.blur();
  try {
    // What is still being read must not end up in the next purchase.
    unread.clear();
    updateReadingStatus();
    await invoke("save_package", {
      details: values,
      utcOffsetMinutes: utcOffsetMinutes(),
    });
  } catch (e) {
    // The package may have been written before the error, and then the next purchase must not
    // get these details. The first error says more than one from reloading.
    await loadAll().catch(() => {});
    throw e;
  }
  await loadAll();
  show("packages");
  toast(wasEditing
    ? "Muutokset on tallennettu. Jaa paketti seuraavaksi."
    : "Paketti on tallennettu puhelimeen. Jaa se seuraavaksi.");
}

/** Open a saved package in the form. Rust refuses if the form has something unfinished. */
async function editPackage(id) {
  // With receipts in the form Rust refuses, and what is being read from them must still land there.
  const hasReceipts = $("receipts").children.length > 0;
  if (hasReceipts && !$("details-fields").disabled) {
    await storeDetails();
  } else if (!$("details-fields").disabled) {
    // What was typed just now must be on the disk, or Rust would not know about it.
    setFieldsDisabled(true);
    try {
      await storeDetails();
    } catch (e) {
      setFieldsDisabled(false);
      throw e;
    }
  }
  try {
    await invoke("edit_package", { id });
  } catch (e) {
    if (!hasReceipts) await loadAll().catch(() => {});
    throw e;
  }
  try {
    await loadAll();
  } finally {
    show("new");
  }
}

async function cancelEdit() {
  setFieldsDisabled(true);
  clearTimeout(detailsTimer);
  detailsTimer = null;
  await detailsWritten.catch(() => {}); // A late write would land in the next purchase.
  unread.clear();
  updateReadingStatus();
  try {
    await invoke("cancel_edit");
  } catch (e) {
    await loadAll().catch(() => {});
    throw e;
  }
  await loadAll();
  show("packages");
}

// --- Packages

function formatDate(iso) {
  const [y, m, d] = iso.split("-").map(Number);
  return `${d}.${m}.${y}`;
}

async function share(ids) {
  try {
    await invoke("share_packages", { ids });
  } finally {
    await loadPackages(); // Some may have been marked as shared even if one failed.
  }
}

/** What each package is called in the names of its buttons. No two are the same. */
function packageNames(packages) {
  const addToAlike = (names, extra) => {
    const counts = new Map();
    for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
    return names.map((name, i) => (counts.get(name) > 1 ? `${name}, ${extra(packages[i], i)}` : name));
  };
  const names = packages.map((p) => `${p.description || "Kuitti"}, ${p.amount ? `${p.amount} €` : formatDate(p.date)}`);
  return addToAlike(addToAlike(names, (p) => formatDate(p.date)), (p, i) => `${i + 1}. paketti`);
}

async function loadPackages() {
  const { packages, unreadable } = await invoke("packages");
  const unshared = packages.filter((p) => !p.shared && !p.editing).map((p) => p.id);
  const names = packageNames(packages);

  $("packages").replaceChildren(...packages.map((p, i) => {
    // Starts with the visible text, so that the button can be pressed by voice.
    const button = (text) => el("button", {
      type: "button", className: "btn", textContent: text, ariaLabel: `${text}, ${names[i]}`,
    });
    const head = el("div", { className: "head" }, el("span", {}, p.description || "Kuitti"));
    if (p.amount) head.append(el("span", { className: "amount" }, `${p.amount} €`));

    const counts = ["ei kuitteja", "1 kuitti"];
    const count = counts[p.receipt_count] ?? `${p.receipt_count} kuittia`;
    // The app closed while the share sheet was open, or sharing failed: a copy may have left.
    const interrupted = !p.shared && !p.editing && !p.editable;
    let unsharedStatus = "Jakamatta";
    if (p.editing) unsharedStatus = "Muokkaus kesken";
    else if (interrupted) unsharedStatus = "Jakaminen jäi kesken";
    const status = p.shared
      ? el("span", {}, "Jaettu")
      : el("span", { className: "new" }, unsharedStatus);
    const meta = el("p", { className: "meta" }, `${formatDate(p.date)} · ${count} · `, status);
    if (p.editing) {
      const continueButton = button("Jatka muokkausta");
      continueButton.addEventListener("click", () => show("new"));
      return el("li", {}, head, meta, el("div", { className: "add" }, continueButton));
    }

    const shareButton = button(p.shared ? "Jaa uudelleen" : "Jaa");
    shareButton.addEventListener("click", () => run(() => share([p.id])));
    const buttons = [shareButton];
    if (p.editable) {
      const editButton = button("Muokkaa");
      editButton.addEventListener("click", () => run(() => editPackage(p.id)));
      buttons.push(editButton);
    }
    const deleteButton = button("Poista");
    deleteButton.addEventListener("click", async () => {
      if (running || $("confirm").open) return;
      const text = p.shared || interrupted
        ? `Poistetaanko paketti ”${names[i]}” puhelimesta? Varmista ensin, että se on tuotu kirjaan.`
        : `Pakettia ”${names[i]}” ei ole jaettu. Jos poistat sen, tiedot ja kuitit katoavat pysyvästi. Poistetaanko?`;
      if (!(await confirmDelete(text))) return;
      await run(async () => {
        await invoke("delete_package", { id: p.id });
        await loadPackages();
      }, { wait: true });
    });
    buttons.push(deleteButton);
    return el("li", {}, head, meta, el("div", { className: "add" }, ...buttons));
  }));

  $("packages-empty").hidden = packages.length > 0;
  $("unshared-count").hidden = unshared.length === 0;
  $("unshared-count").textContent = unshared.length;
  $("btn-share-new").hidden = unshared.length < 2;
  $("btn-share-new").textContent = `Jaa kaikki jakamattomat (${unshared.length})`;
  $("btn-share-new").onclick = () => run(() => share(unshared));
  $("unreadable").hidden = unreadable === 0;
  $("unreadable").textContent = `Vioittuneita paketteja, joita ei voi lukea: ${unreadable}.`;
}

// --- Start

/** Show what is stored on the phone. One part that fails doesn't keep the others from loading. */
async function loadAll() {
  const results = await Promise.allSettled([
    invoke("native_camera")
      .then((v) => { useNativeCamera = Boolean(v); })
      .finally(() => { nativeCameraSettled = true; }),
    invoke("draft_receipts").then(renderReceipts),
    loadPackages(),
    restoreDetails(),
  ]);
  const failed = results.find((r) => r.status === "rejected");
  if (failed) throw failed.reason;
}

$("tab-new").addEventListener("click", () => show("new"));
$("tab-packages").addEventListener("click", () => show("packages"));
$("input-camera").addEventListener("click", (e) => {
  if (!nativeCameraSettled) {
    e.preventDefault();
    toast("Kamera on valmis hetken kuluttua. Kokeile uudelleen.");
    return;
  }
  if (!useNativeCamera) return;
  e.preventDefault();
  takeNativePhoto();
});
$("input-camera").addEventListener("change", (e) => addFiles(e.target));
$("input-files").addEventListener("change", (e) => addFiles(e.target));
$("details").addEventListener("input", () => {
  nameCosts();
  showSuggestions();
  updateReadingStatus();
  clearTimeout(detailsTimer);
  detailsTimer = setTimeout(storeDetailsInBackground, 300);
});
for (const id of ["kind-purchase", "kind-trip"]) {
  $(id).addEventListener("change", () => {
    showKind();
    storeDetailsInBackground();
  });
}
for (const name of [...TRIP_TIMES, "per_diem"]) {
  $(`trip-${name}`).addEventListener("input", () => { daysShown = updateDays(); });
}
$("btn-cancel-edit").addEventListener("click", async () => {
  if (running || $("confirm").open) return;
  const text = "Hylätäänkö muutokset? Tallennettu paketti säilyy ennallaan, mutta nyt lisätyt kuitit poistetaan.";
  if (!(await confirmDelete(text, { ok: "Hylkää muutokset", cancel: "Jatka muokkausta" }))) return;
  await run(cancelEdit, { wait: true }); // A photo may have started processing behind the dialog.
});
$("btn-add-cost").addEventListener("click", () => {
  const row = costRow();
  $("costs").append(row);
  nameCosts();
  row.querySelector("input").focus();
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden && detailsTimer !== null) storeDetailsInBackground();
});
$("details").addEventListener("submit", (e) => {
  e.preventDefault();
  if (!$("btn-save").disabled) run(save);
});

// AirDrop is only on Apple's devices.
if (/Android/.test(navigator.userAgent)) $("share-example").textContent = "Quick Sharella";

run(loadAll).then(attachCameraPhotos);
invoke("app_version")
  .then((version) => {
    if (!version) return;
    for (const node of document.querySelectorAll(".version")) {
      node.textContent = `v${version}`;
      node.hidden = false;
    }
  })
  .catch(() => {});
