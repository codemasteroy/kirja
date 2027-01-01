/* kirja — Keyboard-first Finnish Double-Entry Bookkeeping UI */
const invoke = (cmd, args = {}) => {
  if (!window.__TAURI__ || !window.__TAURI__.core) {
    return Promise.reject(new Error("Tauri runtime ei ole saatavilla (aja sovellus Tauri-ikkunassa)."));
  }
  return window.__TAURI__.core.invoke(cmd, args);
};

let snapshot = null;
let snapshotDigest = null;
let snapshotRefreshInFlight = false;
let pendingReceiptPaths = [];
let mcpAllowedDirs = [];
let editingDraftId = null;
let editingDraftSource = null;
let editingDraftNotes = null;
let editingDraftCorrects = null;
// `updated_at` of the opened draft: saving is refused if someone else has changed it since.
let editingDraftVersion = null;
// The rows as suggested, if they still lack accounts or amounts (see entryRowsState).
let unfinishedSuggestion = null;
// Whether the draft being edited is a phone receipt that no earlier voucher gave lines for
let draftNeedsModel = false;
// Changes when the entry form gets another draft or is emptied, so that an action that waits does
// not go on with a voucher it was not started for.
let entryFormId = 0;
let activePreviewReceipt = null;
let appInfoCache = null;
let selectedAccountCode = null;
let accountLedgerData = null;
let accountLedgerRequestSeq = 0;
let editingInvoiceId = null;
// `updated_at` of the opened invoice draft, like `editingDraftVersion`.
let editingInvoiceVersion = null;
let editingContactId = null;
let editingInvoiceKind = "invoice";
// Change when the invoice editor or the customer form gets another one, like `entryFormId`.
let invoiceEditorId = 0;
let contactFormId = 0;
let accountDialogId = 0;
// The one that is being saved. The form stays open meanwhile, and must not be saved twice.
let savingInvoiceEditorId = null;
let savingContactFormId = null;
let editingCreditsInvoiceId = null;
let invoiceStatusFilter = "all";
// The draft as it is in the dialog: another version of it must not be finalized.
let pendingFinalizeInvoice = null;
let pendingPayInvoiceId = null;
let pendingPayOpenGross = null; // The open amount that the dialog shows
let invPreviewRequestSeq = 0;
let invPreviewTimer = null;

const $ = (id) => document.getElementById(id);

// =========================================================================
// Theme Management (System / Light / Dark + Native Tauri Window Sync)
// =========================================================================
const THEME_STORAGE_KEY = "kirja-theme";
const THEME_ICONS = {
  system:
    '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="3" width="20" height="14" rx="2"/><line x1="8" y1="21" x2="16" y2="21"/><line x1="12" y1="17" x2="12" y2="21"/></svg>',
  light:
    '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/></svg>',
  dark:
    '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>',
};
const THEME_LABELS = {
  system: "Järjestelmä",
  light: "Vaalea",
  dark: "Tumma",
};

function readSavedTheme() {
  try {
    const val = localStorage.getItem(THEME_STORAGE_KEY);
    if (val === "light" || val === "dark") return val;
  } catch (_) {
    /* ignore storage errors */
  }
  return "system";
}

function applyThemePreference(pref, persist = true) {
  const normalized = pref === "light" || pref === "dark" ? pref : "system";
  if (normalized === "system") {
    document.documentElement.removeAttribute("data-theme");
  } else {
    document.documentElement.setAttribute("data-theme", normalized);
  }
  if (persist) {
    try {
      if (normalized === "system") localStorage.removeItem(THEME_STORAGE_KEY);
      else localStorage.setItem(THEME_STORAGE_KEY, normalized);
    } catch (_) {
      /* ignore storage errors */
    }
  }
  const btn = $("btn-theme-toggle");
  const iconEl = $("theme-toggle-icon");
  if (iconEl) iconEl.innerHTML = THEME_ICONS[normalized];
  if (btn) {
    const label = `Teema: ${THEME_LABELS[normalized]} (klikkaa vaihtaaksesi)`;
    btn.title = label;
    btn.setAttribute("aria-label", label);
  }
  if (window.__TAURI__ && window.__TAURI__.core) {
    invoke("set_window_theme", { theme: normalized === "system" ? null : normalized }).catch(() => {});
  }
}

function cycleThemePreference() {
  const current = readSavedTheme();
  const osDark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
  let next;
  if (current === "system") {
    next = osDark ? "light" : "dark";
  } else if (current === (osDark ? "light" : "dark")) {
    next = osDark ? "dark" : "light";
  } else {
    next = "system";
  }
  applyThemePreference(next, true);
}

// =========================================================================
// Text size: Ctrl/Cmd and +, - or 0 zoom the window from 100 % to 200 %
// =========================================================================
// Not Tauri's own zoom shortcuts: they forget the size and go up to 1000 %.
const ZOOM_STORAGE_KEY = "kirja-zoom";
const ZOOM_LEVELS = [1, 1.1, 1.25, 1.5, 1.75, 2];

function readSavedZoom() {
  try {
    const saved = Number(localStorage.getItem(ZOOM_STORAGE_KEY));
    if (ZOOM_LEVELS.includes(saved)) return saved;
  } catch (_) {
    /* ignore storage errors */
  }
  return 1;
}

let zoomLevel = readSavedZoom();

function applyZoom() {
  // Not through `invoke`, which is for kirja's own commands.
  window.__TAURI__?.webview?.getCurrentWebview().setZoom(zoomLevel).catch(() => {});
}

// Whether the key changed the text size. `=` is `+` without Shift on a US keyboard, and a French
// keyboard types 0 only with Shift. AltGr is Ctrl+Alt on Windows.
function zoomWithKey(e) {
  if (!(e.ctrlKey || e.metaKey) || e.altKey) return false;
  const at = ZOOM_LEVELS.indexOf(zoomLevel);
  const next = { "+": at + 1, "=": at + 1, "-": at - 1, 0: 0 }[e.key] ?? (e.code === "Digit0" ? 0 : undefined);
  if (next === undefined) return false;
  zoomLevel = ZOOM_LEVELS[Math.min(Math.max(next, 0), ZOOM_LEVELS.length - 1)];
  try {
    localStorage.setItem(ZOOM_STORAGE_KEY, String(zoomLevel));
  } catch (_) {
    /* ignore storage errors */
  }
  applyZoom();
  return true;
}

// =========================================================================
// Topbar File Menu (Tiedosto)
// =========================================================================
function setLedgerMenuOpen(open) {
  const btn = $("btn-ledger-menu");
  const panel = $("ledger-menu-panel");
  if (!btn || !panel) return;
  panel.classList.toggle("hidden", !open);
  btn.setAttribute("aria-expanded", open ? "true" : "false");
}

function closeLedgerMenu(restoreFocus = false) {
  const panel = $("ledger-menu-panel");
  if (!panel || panel.classList.contains("hidden")) return;
  setLedgerMenuOpen(false);
  if (restoreFocus && $("btn-ledger-menu")) $("btn-ledger-menu").focus();
}

// =========================================================================
// About & Release Notes (Offline embedded CHANGELOG.md)
// =========================================================================
function formatReleaseInlineMarkdown(raw) {
  // Escape HTML first so only safe formatting tags are emitted.
  let html = escapeHtml(raw);
  html = html.replace(/`([^`]+)`/g, "<code>$1</code>");
  html = html.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  html = html.replace(/\*([^*]+)\*/g, "<em>$1</em>");
  return html;
}

function releaseSectionLabelFi(heading) {
  switch (String(heading || "").toLowerCase()) {
    case "added":
      return { label: "Uutta", kind: "added" };
    case "changed":
      return { label: "Muutokset", kind: "changed" };
    case "fixed":
      return { label: "Korjaukset", kind: "fixed" };
    case "security":
      return { label: "Tietoturva", kind: "security" };
    default:
      return { label: heading || "Muutokset", kind: "changed" };
  }
}

async function loadAppInfo() {
  if (appInfoCache) return appInfoCache;
  if (!window.__TAURI__ || !window.__TAURI__.core) return null;
  try {
    appInfoCache = await invoke("get_app_info");
    const verLabel = $("sidebar-version-label");
    if (verLabel && appInfoCache && appInfoCache.version) {
      verLabel.textContent = `v${appInfoCache.version}`;
    }
    return appInfoCache;
  } catch (_) {
    return null;
  }
}

function renderAboutDialog(info) {
  const versionText = info?.version ? `v${info.version}` : "—";
  if ($("about-version-pill")) $("about-version-pill").textContent = versionText;
  if ($("about-meta-version")) $("about-meta-version").textContent = versionText;
  if ($("about-meta-schema")) {
    $("about-meta-schema").textContent = info?.schema_version
      ? `v${info.schema_version}`
      : "—";
  }
  if ($("about-meta-license")) {
    $("about-meta-license").textContent = info?.license || "MIT OR Apache-2.0";
  }

  const list = $("about-releases-list");
  if (!list) return;
  const releases = info?.releases || [];
  if (!releases.length) {
    list.innerHTML = '<div class="muted">Julkaisutietoja ei ole saatavilla.</div>';
    return;
  }

  list.innerHTML = releases
    .map((rel) => {
      const isUnreleased = String(rel.version).toLowerCase() === "unreleased";
      const isCurrent = !isUnreleased && info?.version && rel.version === info.version;
      const versionHeading = isUnreleased ? "Tulossa (Unreleased)" : `v${rel.version}`;
      const badge = isCurrent
        ? '<span class="release-tag-pill">Asennettu</span>'
        : isUnreleased
          ? '<span class="release-tag-pill is-unreleased">Kehityksessä</span>'
          : "";
      const dateStr = rel.date ? formatDateFi(rel.date) : "";
      const sectionsHtml = (rel.sections || [])
        .map((sec) => {
          const meta = releaseSectionLabelFi(sec.heading);
          const itemsHtml = (sec.items || [])
            .map((item) => `<li>${formatReleaseInlineMarkdown(item)}</li>`)
            .join("");
          return `<div class="release-section">
            <span class="release-section-title kind-${meta.kind}">${escapeHtml(meta.label)}</span>
            <ul class="release-items">${itemsHtml}</ul>
          </div>`;
        })
        .join("");

      return `<article class="release-entry${isCurrent ? " is-current" : ""}">
        <div class="release-entry-head">
          <div class="release-entry-title">
            <span class="release-version">${escapeHtml(versionHeading)}</span>
            ${badge}
          </div>
          ${dateStr ? `<span class="release-date">${escapeHtml(dateStr)}</span>` : ""}
        </div>
        ${sectionsHtml}
      </article>`;
    })
    .join("");
}

async function openAboutDialog() {
  closeLedgerMenu();
  const info = await loadAppInfo();
  renderAboutDialog(info);
  const dlg = $("about-dialog");
  if (dlg && !dlg.open) dlg.showModal();
}

// Update notice. The backend reads only the latest version number from kirjanpito.work;
// nothing is downloaded or installed. The check runs at most once a day and can be turned
// off in Asetukset (F10). The last answer is kept so that the notice still shows on the
// next start without a new request.
const UPDATE_PREF_KEY = "kirja.updateCheck";
const UPDATE_LAST_CHECK_KEY = "kirja.updateLastCheck";
const UPDATE_LATEST_KEY = "kirja.updateLatest";
const UPDATE_DISMISSED_KEY = "kirja.updateDismissed";
const UPDATE_INTERVAL_MS = 24 * 60 * 60 * 1000;
let updateDismissedThisSession = false;

function storageGet(key) {
  try {
    return localStorage.getItem(key);
  } catch (_) {
    return null;
  }
}

function storageSet(key, value) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch (_) {
    /* ignore storage errors */
  }
}

function updateCheckEnabled() {
  return storageGet(UPDATE_PREF_KEY) !== "off";
}

function renderUpdateBanner(info, { force = false } = {}) {
  const banner = $("update-banner");
  if (!banner) return;
  const dismissed =
    updateDismissedThisSession ||
    (!info?.security && storageGet(UPDATE_DISMISSED_KEY) === info?.latest_version);
  if (!info || !info.update_available || (dismissed && !force)) {
    banner.classList.add("hidden");
    return;
  }
  const released = info.published_at ? `, julkaistu ${formatDateFi(info.published_at)}` : "";
  const reason = info.security
    ? " Se sisältää tietoturvakorjauksia, joten päivitä pian."
    : "";
  $("update-banner-text").innerHTML =
    `<strong>kirja ${escapeHtml(info.latest_version)} on saatavilla</strong>${escapeHtml(released)}. ` +
    `Käytössäsi on ${escapeHtml(info.current_version)}.${escapeHtml(reason)}`;
  banner.classList.toggle("is-security", !!info.security);
  banner.classList.remove("hidden");
}

async function checkForUpdate({ manual = false } = {}) {
  const info = await invoke("check_for_update");
  storageSet(UPDATE_LAST_CHECK_KEY, String(Date.now()));
  storageSet(UPDATE_LATEST_KEY, JSON.stringify(info));
  // The user may have turned the check off while this request was running.
  if (!manual && !updateCheckEnabled()) return info;
  if (manual) updateDismissedThisSession = false;
  renderUpdateBanner(info, { force: manual });
  return info;
}

async function autoCheckForUpdate() {
  if (!window.__TAURI__ || !window.__TAURI__.core || !updateCheckEnabled()) return;
  const info = await loadAppInfo();
  let cached = null;
  try {
    cached = JSON.parse(storageGet(UPDATE_LATEST_KEY) || "null");
  } catch (_) {
    cached = null;
  }
  const cachedApplies = !!(cached && info && cached.current_version === info.version);
  const last = Number(storageGet(UPDATE_LAST_CHECK_KEY) || 0);
  const fresh = last > 0 && last <= Date.now() && Date.now() - last < UPDATE_INTERVAL_MS;
  if (fresh && cachedApplies) {
    renderUpdateBanner(cached);
    return;
  }
  try {
    await checkForUpdate();
  } catch (_) {
    // Offline or the site is down: keep showing what the last check found, and try again
    // on the next start.
    if (cachedApplies && updateCheckEnabled()) renderUpdateBanner(cached);
  }
}

function syncUpdateSettings() {
  const box = $("update-check-enabled");
  if (box) box.checked = updateCheckEnabled();
  $("update-check-status").textContent = "";
}

async function runManualUpdateCheck() {
  const status = $("update-check-status");
  const btn = $("btn-update-check-now");
  if (btn) btn.disabled = true;
  if (status) status.textContent = "Tarkistetaan…";
  try {
    const info = await checkForUpdate({ manual: true });
    if (status) {
      status.textContent = info.update_available
        ? `Versio ${info.latest_version} on saatavilla.`
        : `Käytössäsi on uusin versio (${info.current_version}).`;
    }
  } catch (err) {
    if (status) status.textContent = String(err);
  } finally {
    if (btn) btn.disabled = false;
  }
}

function escapeHtml(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function formatByteSize(bytes) {
  if (bytes < 1024) return `${bytes} t`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1).replace(".", ",")} Kt`;
  return `${(bytes / (1024 * 1024)).toFixed(2).replace(".", ",")} Mt`;
}

function fileBasename(path) {
  return String(path).split(/[/\\]/).pop() || path;
}

function receiptKindLabel(mimeType) {
  if (mimeType === "application/pdf") return "PDF";
  if (mimeType === "image/jpeg") return "JPEG";
  if (mimeType === "image/png") return "PNG";
  return mimeType || "LIITE";
}

function receiptExtensionsForMime(mimeType) {
  if (mimeType === "application/pdf") return ["pdf"];
  if (mimeType === "image/jpeg") return ["jpg", "jpeg"];
  if (mimeType === "image/png") return ["png"];
  return ["pdf", "jpg", "jpeg", "png"];
}

function renderPendingReceipts() {
  const box = $("v-receipt-chips");
  if (!box) return;
  box.innerHTML = "";
  if (!pendingReceiptPaths.length) {
    box.innerHTML = '<span class="muted" style="margin:0;font-size:12px;">Ei liitettyjä kuitteja (voit lisätä myös jälkikäteen Päiväkirjasta).</span>';
    return;
  }
  pendingReceiptPaths.forEach((p, idx) => {
    const chip = document.createElement("span");
    chip.className = "receipt-chip";
    chip.innerHTML = `<span>${escapeHtml(fileBasename(p))}</span><button type="button" title="Poista liite" aria-label="Poista liite">&times;</button>`;
    chip.querySelector("button").addEventListener("click", () => {
      pendingReceiptPaths.splice(idx, 1);
      renderPendingReceipts();
    });
    box.appendChild(chip);
  });
}

function buildReceiptPreviewUrl(kind, receiptId, sha256Hex) {
  if (!window.__TAURI__ || !window.__TAURI__.core || !window.__TAURI__.core.convertFileSrc) {
    throw new Error("Tauri runtime ei ole saatavilla (aja sovellus Tauri-ikkunassa).");
  }
  const base = window.__TAURI__.core.convertFileSrc(`${kind}/${receiptId}`, "kirja-receipt");
  const hashTag = encodeURIComponent(String(sha256Hex || "").slice(0, 16));
  return hashTag ? `${base}?h=${hashTag}` : base;
}

function closeReceiptPreview() {
  const dlg = $("receipt-preview-dialog");
  if (dlg && dlg.open) dlg.close();
  activePreviewReceipt = null;
  const body = $("rp-body");
  if (body) body.innerHTML = "";
}

async function openReceiptPreview(receiptId) {
  try {
    const res = await invoke("get_receipt_preview", { receiptId });
    showReceiptPreviewModal(res.meta, "committed", true);
  } catch (err) {
    showToast(String(err), true);
  }
}

async function openStagedReceiptPreview(stagedReceiptId) {
  try {
    const res = await invoke("get_staged_receipt_preview", { stagedReceiptId });
    showReceiptPreviewModal(res.meta, "staged", false);
  } catch (err) {
    showToast(String(err), true);
  }
}

function showReceiptPreviewModal(meta, kind, canExport) {
  activePreviewReceipt = canExport ? meta : null;
  const previewUrl = buildReceiptPreviewUrl(kind, meta.id, meta.sha256_hex);

  $("rp-title").textContent = meta.filename;
  $("rp-meta").textContent = `${receiptKindLabel(meta.mime_type)} · ${formatByteSize(meta.byte_size)} · SHA-256: ${meta.sha256_hex}`;
  const exportBtn = $("rp-export");
  if (exportBtn) exportBtn.classList.toggle("hidden", !canExport);

  const body = $("rp-body");
  body.innerHTML = "";
  if (meta.mime_type === "application/pdf") {
    const iframe = document.createElement("iframe");
    iframe.src = previewUrl;
    iframe.title = meta.filename;
    iframe.setAttribute("referrerpolicy", "no-referrer");
    body.appendChild(iframe);
  } else {
    const img = document.createElement("img");
    img.src = previewUrl;
    img.alt = meta.filename;
    body.appendChild(img);
  }

  $("receipt-preview-dialog").showModal();
}

async function exportReceipt(meta) {
  try {
    const dest = await invoke("pick_save_file", {
      title: `Tallenna kuitti — ${meta.filename}`,
      defaultName: meta.filename,
      filterName: receiptKindLabel(meta.mime_type),
      extensions: receiptExtensionsForMime(meta.mime_type),
    });
    if (!dest) return;
    const res = await invoke("export_receipt_file", {
      receiptId: meta.id,
      outputPath: dest,
    });
    showToast(
      `Kuitti '${res.filename}' tallennettu (${formatByteSize(res.byte_size)}).`
    );
  } catch (err) {
    showToast(String(err), true);
  }
}

function showToast(message, isError = false) {
  const el = $("toast");
  el.textContent = message;
  el.classList.remove("hidden", "error");
  if (isError) el.classList.add("error");
  clearTimeout(showToast._timer);
  showToast._timer = setTimeout(() => el.classList.add("hidden"), 5500);
}

// An amount without the spaces between thousands. Null if they don't make groups of three digits, as in
// `parse_eur`: `1 2 3,4` may be meant as something else than 123,40.
function withoutGroupSpaces(raw) {
  const text = raw.trim().replace(/^([+-])\s+/, "$1");
  return !/\s/.test(text) || /^[+-]?\d{1,3}(\s\d{3})+([.,]\d*)?$/.test(text) ? text.replace(/\s/g, "") : null;
}

function parseCents(raw) {
  if (!raw) return 0;
  const cleaned = withoutGroupSpaces(raw)?.replace(",", ".") ?? "?";
  if (!/^-?\d+(\.\d{0,2})?$/.test(cleaned)) return NaN;
  const [whole, frac = ""] = cleaned.split(".");
  const sign = cleaned.startsWith("-") ? -1 : 1;
  const absWhole = Math.abs(parseInt(whole || "0", 10));
  const paddedFrac = parseInt((frac + "00").slice(0, 2), 10);
  return sign * (absWhole * 100 + paddedFrac);
}

function formatCentsFi(cents) {
  const neg = cents < 0;
  const abs = Math.abs(cents);
  const euros = Math.floor(abs / 100).toString().replace(/\B(?=(\d{3})+(?!\d))/g, " ");
  const rem = String(abs % 100).padStart(2, "0");
  return `${neg ? "-" : ""}${euros},${rem}`;
}

function centsToDecimalString(cents) {
  const abs = Math.abs(cents);
  return `${Math.floor(abs / 100)}.${String(abs % 100).padStart(2, "0")}`;
}

function formatDecimalFi(decStr) {
  const raw = String(decStr ?? "0.00").trim();
  const neg = raw.startsWith("-");
  const unsigned = neg ? raw.slice(1) : raw;
  const [intPart = "0", fracPart = "00"] = unsigned.split(".");
  const grouped = intPart.replace(/\B(?=(\d{3})+(?!\d))/g, "\u00A0");
  const frac = (fracPart + "00").slice(0, 2);
  return `${neg ? "-" : ""}${grouped},${frac}`;
}

// Exact sum of 2-decimal EUR strings from Rust, as integer cents (never floats).
function sumDecimalStrings(values) {
  let cents = 0n;
  for (const value of values) {
    const raw = String(value ?? "0").trim();
    const neg = raw.startsWith("-");
    const [whole = "0", frac = ""] = (neg ? raw.slice(1) : raw).split(".");
    const abs = BigInt(whole || "0") * 100n + BigInt((frac + "00").slice(0, 2));
    cents += neg ? -abs : abs;
  }
  const abs = cents < 0n ? -cents : cents;
  return `${cents < 0n ? "-" : ""}${abs / 100n}.${String(abs % 100n).padStart(2, "0")}`;
}

function sumLineSide(lines, side) {
  return sumDecimalStrings(lines.filter((l) => l.side === side).map((l) => l.amount));
}

const LEDGER_COLS_HTML =
  '<colgroup><col /><col class="col-vat" /><col class="col-money" /><col class="col-money" /></colgroup>';

function ledgerHeadHtml(firstLabel) {
  return `<thead><tr><th scope="col">${firstLabel}</th><th scope="col">ALV</th><th scope="col" class="num money-lead">Debet €</th><th scope="col" class="num money">Kredit €</th></tr></thead>`;
}

function ledgerLineRowsHtml(lines, accMap) {
  if (!lines.length) {
    return `<tr class="ledger-line"><td class="muted">Ei vientirivejä (0,00 € muistiotosite)</td><td></td><td class="num money-lead"></td><td class="num money"></td></tr>`;
  }
  return lines
    .map(
      (l) => `<tr class="ledger-line">
          <td>${escapeHtml(l.account_code)} ${escapeHtml(accMap.get(l.account_code) || "")}</td>
          <td>${escapeHtml(l.vat_code || "")}</td>
          <td class="num money-lead">${l.side === "debit" ? escapeHtml(formatDecimalFi(l.amount)) : ""}</td>
          <td class="num money">${l.side === "credit" ? escapeHtml(formatDecimalFi(l.amount)) : ""}</td>
        </tr>`
    )
    .join("");
}

function ledgerTotalRowHtml(label, debit, credit) {
  return `<tfoot><tr><td colspan="2">${escapeHtml(label)}</td><td class="num money-lead">${escapeHtml(formatDecimalFi(debit))}</td><td class="num money">${escapeHtml(formatDecimalFi(credit))}</td></tr></tfoot>`;
}

function isZeroDecimal(decStr) {
  const s = String(decStr ?? "0").trim().replace(/^-/, "");
  return /^0+(\.0+)?$/.test(s);
}

function accountTypeLabelFi(accountType) {
  switch (accountType) {
    case "asset": return "Vastaavaa";
    case "liability": return "Vieras pääoma";
    case "equity": return "Oma pääoma";
    case "revenue": return "Tuotot";
    case "expense": return "Kulut";
    default: return accountType || "";
  }
}

function normalSideLabelFi(accountType) {
  return accountType === "asset" || accountType === "expense" ? "Debet" : "Kredit";
}

const REPORT_GROUPS_BY_TYPE = {
  asset: [
    { value: "fixed_assets", label: "Pysyvät vastaavat" },
    { value: "inventory", label: "Vaihto-omaisuus" },
    { value: "receivables", label: "Saamiset" },
    { value: "cash_and_bank", label: "Rahat ja pankkisaamiset" },
  ],
  equity: [
    { value: "equity", label: "Oma pääoma" },
    { value: "appropriations", label: "Tilinpäätössiirtojen kertymä ja varaukset" },
  ],
  liability: [
    { value: "short_term_liabilities", label: "Lyhytaikainen vieras pääoma" },
    { value: "long_term_liabilities", label: "Pitkäaikainen vieras pääoma" },
    { value: "appropriations", label: "Tilinpäätössiirtojen kertymä ja varaukset" },
  ],
  revenue: [
    { value: "revenue", label: "Liikevaihto / Varsinaisen toiminnan tuotot" },
    { value: "other_operating_income", label: "Liiketoiminnan muut tuotot" },
    { value: "financial_income_and_expenses", label: "Rahoitustuotot ja -kulut" },
  ],
  expense: [
    { value: "other_operating_expenses", label: "Liiketoiminnan muut kulut" },
    { value: "materials_and_services", label: "Materiaalit ja palvelut" },
    { value: "personnel_expenses", label: "Henkilöstökulut" },
    { value: "depreciation", label: "Poistot ja arvonalentumiset" },
    { value: "financial_income_and_expenses", label: "Rahoitustuotot ja -kulut" },
    { value: "income_taxes", label: "Tuloverot" },
  ],
};

let editingAccountCode = null;

// =========================================================================
// Finnish Date Helpers (pp.kk.vvvv) & Monday-first Calendar Popover
// =========================================================================
const FI_MONTH_NAMES = [
  "Tammikuu", "Helmikuu", "Maaliskuu", "Huhtikuu", "Toukokuu", "Kesäkuu",
  "Heinäkuu", "Elokuu", "Syyskuu", "Lokakuu", "Marraskuu", "Joulukuu",
];
const FI_DOW_LABELS = ["Ma", "Ti", "Ke", "To", "Pe", "La", "Su"];
const CALENDAR_ICON_SVG =
  '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="18" rx="2"/><line x1="16" y1="2" x2="16" y2="6"/><line x1="8" y1="2" x2="8" y2="6"/><line x1="3" y1="10" x2="21" y2="10"/></svg>';

function pad2(n) {
  return String(n).padStart(2, "0");
}

function makeIsoDate(y, m, d) {
  if (!Number.isInteger(y) || !Number.isInteger(m) || !Number.isInteger(d)) return null;
  if (y < 1900 || y > 2199 || m < 1 || m > 12 || d < 1 || d > 31) return null;
  const dt = new Date(Date.UTC(y, m - 1, d));
  if (
    dt.getUTCFullYear() !== y ||
    dt.getUTCMonth() !== m - 1 ||
    dt.getUTCDate() !== d
  ) {
    return null;
  }
  return `${String(y).padStart(4, "0")}-${pad2(m)}-${pad2(d)}`;
}

function formatDateFi(isoDate) {
  if (!isoDate) return "";
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(isoDate).trim());
  if (!m) return String(isoDate);
  return `${m[3]}.${m[2]}.${m[1]}`;
}

function defaultFiYear() {
  const fy = typeof activeFiscalYear === "function" ? activeFiscalYear() : null;
  if (fy && fy.start_date && /^\d{4}-/.test(fy.start_date)) {
    return Number(fy.start_date.slice(0, 4));
  }
  return new Date().getFullYear();
}

function parseFiDateToIso(raw, fallbackYear) {
  const s = String(raw ?? "").trim();
  if (!s) return null;

  // ISO fallback: YYYY-MM-DD
  let m = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(s);
  if (m) {
    return makeIsoDate(Number(m[1]), Number(m[2]), Number(m[3]));
  }

  // Finnish D.M.YYYY or D.M.YY
  m = /^(\d{1,2})\.(\d{1,2})\.(\d{2}|\d{4})$/.exec(s);
  if (m) {
    const day = Number(m[1]);
    const month = Number(m[2]);
    let year = Number(m[3]);
    if (m[3].length === 2) year += 2000;
    return makeIsoDate(year, month, day);
  }

  // Short Finnish D.M or D.M. -> uses active fiscal year (or current year)
  m = /^(\d{1,2})\.(\d{1,2})\.?$/.exec(s);
  if (m) {
    const year = fallbackYear || defaultFiYear();
    return makeIsoDate(year, Number(m[2]), Number(m[1]));
  }

  return null;
}

function setDateInputIso(el, isoDate) {
  if (!el) return;
  el.value = isoDate ? formatDateFi(isoDate) : "";
  el.classList.remove("invalid-date");
}

function optionalDateInputIso(el, label = "päivämäärä") {
  if (!el) return null;
  const raw = el.value.trim();
  if (!raw) {
    el.classList.remove("invalid-date");
    return null;
  }
  const iso = parseFiDateToIso(raw);
  if (!iso) {
    el.classList.add("invalid-date");
    throw new Error(`Virheellinen ${label}: '${raw}'. Käytä suomalaista muotoa pp.kk.vvvv (esim. 15.01.2026).`);
  }
  el.value = formatDateFi(iso);
  el.classList.remove("invalid-date");
  return iso;
}

// A missing account, price or quantity is never replaced by a default: the user did not choose it,
// and a committed voucher or a finalized invoice can't be changed.
function requireInput(el, label) {
  const value = el.value.trim();
  if (!value) {
    el.focus();
    throw new Error(`${label} puuttuu.`);
  }
  return value;
}

function requireDateInputIso(el, label = "päivämäärä") {
  const iso = optionalDateInputIso(el, label);
  if (!iso) {
    if (el) el.classList.add("invalid-date");
    throw new Error(`Anna ${label} muodossa pp.kk.vvvv (esim. 15.01.2026).`);
  }
  return iso;
}

let fiDpEl = null;
let fiDpTarget = null;
let fiDpYear = new Date().getFullYear();
let fiDpMonth = new Date().getMonth();

function ensureFiDatePickerEl() {
  if (!fiDpEl) {
    fiDpEl = document.createElement("div");
    fiDpEl.id = "fi-datepicker";
    fiDpEl.className = "fi-datepicker hidden";
    fiDpEl.setAttribute("role", "dialog");
    fiDpEl.setAttribute("aria-label", "Valitse päivämäärä");
    fiDpEl.addEventListener("mousedown", (e) => {
      // Keep focus clean while interacting with calendar buttons
      if (e.target.closest("button")) e.preventDefault();
    });
    document.body.appendChild(fiDpEl);
  }
  return fiDpEl;
}

function closeFiDatePicker() {
  if (fiDpEl) fiDpEl.classList.add("hidden");
  fiDpTarget = null;
}

/// Puts a popup below its field, or above it when there is no room below.
function placePopup(popup, field) {
  const rect = field.getBoundingClientRect();
  // From the left edge, or a popup without a fixed width would be squeezed by its last place.
  popup.style.left = "0";
  const { offsetWidth: width, offsetHeight: height } = popup;
  const left = Math.max(8, Math.min(rect.left, window.innerWidth - width - 8));
  let top = rect.bottom + 4;
  if (top + height > window.innerHeight - 8 && rect.top - height - 4 >= 8) {
    top = rect.top - height - 4;
  }
  // With large text there may be room neither below nor above the field.
  top = Math.max(8, Math.min(top, window.innerHeight - height - 8));
  popup.style.left = `${Math.round(left)}px`;
  popup.style.top = `${Math.round(top)}px`;
}

function positionFiDatePicker() {
  if (!fiDpEl || !fiDpTarget || fiDpEl.classList.contains("hidden")) return;
  placePopup(fiDpEl, fiDpTarget);
}

function renderFiDatePicker() {
  const dp = ensureFiDatePickerEl();
  const selectedIso = fiDpTarget ? parseFiDateToIso(fiDpTarget.value) : null;
  const now = new Date();
  const todayIso = makeIsoDate(now.getFullYear(), now.getMonth() + 1, now.getDate());

  const firstOfMonth = new Date(Date.UTC(fiDpYear, fiDpMonth, 1));
  // Monday-first offset: Mon=0 .. Sun=6
  const startOffset = (firstOfMonth.getUTCDay() + 6) % 7;
  const daysInMonth = new Date(Date.UTC(fiDpYear, fiDpMonth + 1, 0)).getUTCDate();
  const prevMonthDays = new Date(Date.UTC(fiDpYear, fiDpMonth, 0)).getUTCDate();

  const cells = [];
  for (let i = startOffset - 1; i >= 0; i--) {
    const d = prevMonthDays - i;
    const dt = new Date(Date.UTC(fiDpYear, fiDpMonth - 1, d));
    cells.push({
      iso: makeIsoDate(dt.getUTCFullYear(), dt.getUTCMonth() + 1, dt.getUTCDate()),
      day: d,
      outside: true,
    });
  }
  for (let d = 1; d <= daysInMonth; d++) {
    cells.push({
      iso: makeIsoDate(fiDpYear, fiDpMonth + 1, d),
      day: d,
      outside: false,
    });
  }
  const trailing = (7 - (cells.length % 7)) % 7;
  for (let d = 1; d <= trailing; d++) {
    const dt = new Date(Date.UTC(fiDpYear, fiDpMonth + 1, d));
    cells.push({
      iso: makeIsoDate(dt.getUTCFullYear(), dt.getUTCMonth() + 1, dt.getUTCDate()),
      day: d,
      outside: true,
    });
  }

  const isOptional = fiDpTarget && !fiDpTarget.required;
  dp.innerHTML = `
    <div class="fi-dp-head">
      <button type="button" class="fi-dp-nav" data-nav="-1" title="Edellinen kuukausi">&lsaquo;</button>
      <span class="fi-dp-title">${escapeHtml(FI_MONTH_NAMES[fiDpMonth])} ${fiDpYear}</span>
      <button type="button" class="fi-dp-nav" data-nav="1" title="Seuraava kuukausi">&rsaquo;</button>
    </div>
    <div class="fi-dp-grid">
      ${FI_DOW_LABELS.map((l) => `<span class="fi-dp-dow">${l}</span>`).join("")}
      ${cells
        .map((c) => {
          const cls = [
            "fi-dp-day",
            c.outside ? "outside" : "",
            c.iso === todayIso ? "today" : "",
            c.iso === selectedIso ? "selected" : "",
          ]
            .filter(Boolean)
            .join(" ");
          return `<button type="button" class="${cls}" data-iso="${c.iso}">${c.day}</button>`;
        })
        .join("")}
    </div>
    <div class="fi-dp-foot">
      <button type="button" class="fi-dp-action" data-action="today">Tänään</button>
      ${isOptional ? '<button type="button" class="fi-dp-action" data-action="clear">Tyhjennä</button>' : "<span></span>"}
    </div>
  `;

  dp.querySelectorAll(".fi-dp-nav").forEach((btn) => {
    btn.addEventListener("click", () => {
      const delta = Number(btn.dataset.nav);
      const dt = new Date(Date.UTC(fiDpYear, fiDpMonth + delta, 1));
      fiDpYear = dt.getUTCFullYear();
      fiDpMonth = dt.getUTCMonth();
      renderFiDatePicker();
    });
  });

  dp.querySelectorAll(".fi-dp-day").forEach((btn) => {
    btn.addEventListener("click", () => {
      if (!fiDpTarget) return;
      const target = fiDpTarget;
      setDateInputIso(target, btn.dataset.iso);
      closeFiDatePicker();
      target.dispatchEvent(new Event("change", { bubbles: true }));
      target.focus();
    });
  });

  const todayBtn = dp.querySelector('[data-action="today"]');
  if (todayBtn) {
    todayBtn.addEventListener("click", () => {
      if (!fiDpTarget) return;
      const target = fiDpTarget;
      setDateInputIso(target, todayIso);
      closeFiDatePicker();
      target.dispatchEvent(new Event("change", { bubbles: true }));
      target.focus();
    });
  }

  const clearBtn = dp.querySelector('[data-action="clear"]');
  if (clearBtn) {
    clearBtn.addEventListener("click", () => {
      if (!fiDpTarget) return;
      const target = fiDpTarget;
      setDateInputIso(target, "");
      closeFiDatePicker();
      target.dispatchEvent(new Event("change", { bubbles: true }));
      target.focus();
    });
  }

  positionFiDatePicker();
}

function openFiDatePicker(input) {
  const dp = ensureFiDatePickerEl();
  if (fiDpTarget === input && !dp.classList.contains("hidden")) {
    closeFiDatePicker();
    return;
  }
  // Mount inside an open <dialog> top-layer when applicable so backdrop doesn't obscure it
  const parentDialog = input.closest("dialog[open]");
  const host = parentDialog || document.body;
  if (dp.parentElement !== host) {
    host.appendChild(dp);
  }

  fiDpTarget = input;
  const parsed = parseFiDateToIso(input.value);
  const fy = typeof activeFiscalYear === "function" ? activeFiscalYear() : null;
  const seedIso = parsed || (fy ? fy.start_date : null);
  if (seedIso) {
    fiDpYear = Number(seedIso.slice(0, 4));
    fiDpMonth = Number(seedIso.slice(5, 7)) - 1;
  } else {
    const now = new Date();
    fiDpYear = now.getFullYear();
    fiDpMonth = now.getMonth();
  }

  dp.classList.remove("hidden");
  renderFiDatePicker();
}

function enhanceFiDateInput(input) {
  if (!input || input.dataset.fiDateInit === "1") return;
  input.dataset.fiDateInit = "1";

  const wrap = document.createElement("span");
  wrap.className = "fi-date-wrap";
  input.parentNode.insertBefore(wrap, input);
  wrap.appendChild(input);

  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "fi-date-btn";
  btn.title = "Valitse päivämäärä kalenterista";
  btn.setAttribute("aria-label", "Valitse päivämäärä kalenterista");
  btn.innerHTML = CALENDAR_ICON_SVG;
  btn.addEventListener("click", (e) => {
    e.preventDefault();
    e.stopPropagation();
    openFiDatePicker(input);
  });
  wrap.appendChild(btn);

  input.addEventListener("blur", () => {
    const raw = input.value.trim();
    if (!raw) {
      input.classList.remove("invalid-date");
      return;
    }
    const iso = parseFiDateToIso(raw);
    if (iso) {
      input.value = formatDateFi(iso);
      input.classList.remove("invalid-date");
    } else {
      input.classList.add("invalid-date");
    }
  });
  input.addEventListener("input", () => {
    input.classList.remove("invalid-date");
  });
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !input.form) {
      e.preventDefault();
      const raw = input.value.trim();
      const iso = parseFiDateToIso(raw);
      if (iso) {
        input.value = formatDateFi(iso);
        input.classList.remove("invalid-date");
      }
      input.dispatchEvent(new Event("change", { bubbles: true }));
    }
  });
}

function initFiDateInputs() {
  document.querySelectorAll("input[data-fi-date]").forEach(enhanceFiDateInput);
  document.addEventListener("mousedown", (e) => {
    if (!fiDpEl || fiDpEl.classList.contains("hidden")) return;
    if (fiDpEl.contains(e.target)) return;
    if (fiDpTarget && fiDpTarget.closest(".fi-date-wrap")?.contains(e.target)) return;
    closeFiDatePicker();
  });
  window.addEventListener("resize", positionFiDatePicker);
  window.addEventListener("scroll", positionFiDatePicker, true);
}

// Account fields: `data-accounts` tells which accounts are offered, by number or by name. Drawn here,
// because the system webviews differ in how they search and show a <datalist>.
const ACCOUNT_FIELD_ATTRS =
  'role="combobox" aria-autocomplete="list" aria-expanded="false" autocomplete="off" spellcheck="false"';
const accountListEl = document.createElement("div");
accountListEl.id = "account-list";
accountListEl.className = "account-list hidden";
accountListEl.setAttribute("role", "listbox");
accountListEl.setAttribute("aria-label", "Tilit");
// Tells a screen reader how many accounts were found, and the name of the chosen one.
const accountStatusEl = document.createElement("div");
accountStatusEl.id = "account-status";
accountStatusEl.className = "visually-hidden";
accountStatusEl.setAttribute("role", "status");
let accountListField = null;
let accountListActive = -1;
let accountListFrame = 0;
// The accounts that the open list was made from.
let accountListKey = "";
// Whether the user is looking through the accounts, not typing. Then Enter only answers the list.
let accountListBrowsed = false;
// Closes the list when its field is scrolled out of view, hidden or removed from the page.
const accountFieldObserver = new IntersectionObserver((entries) => {
  if (entries.some((e) => e.target === accountListField && !e.isIntersecting)) closeAccountList();
});

function selectableAccounts(field) {
  const accounts = field.dataset.accounts === "tlk" ? tlkReviewState?.accountMap.values() : snapshot?.accounts;
  return [...(accounts ?? [])]
    .filter((a) => !a.is_heading && a.is_active !== false)
    .sort((a, b) => (a.code < b.code ? -1 : 1));
}

const accountsKey = (accounts) => JSON.stringify(accounts.map((a) => [a.code, a.name]));

/// Accounts with every word of `text` in their number or name. The number comes first, then the
/// whole name, the beginning of the name and the beginning of another word.
function searchAccounts(accounts, text) {
  const query = text.trim().toLowerCase();
  const words = query.split(/\s+/);
  const rank = (code, name) => {
    if (code.startsWith(query)) return 0;
    if (name === query) return 1;
    if (name.startsWith(query)) return 2;
    return name.split(/[^\p{L}\p{N}]+/u).some((word) => word.startsWith(words[0])) ? 3 : 4;
  };
  return accounts
    .map((account) => ({ account, code: account.code.toLowerCase(), name: account.name.toLowerCase() }))
    .filter(({ code, name }) => words.every((word) => code.includes(word) || name.includes(word)))
    .map(({ account, code, name }) => ({ account, rank: rank(code, name) }))
    .sort((a, b) => a.rank - b.rank)
    .map(({ account }) => account);
}

function closeAccountList() {
  if (!accountListField) return;
  accountListField.setAttribute("aria-expanded", "false");
  accountListField.removeAttribute("aria-controls");
  accountListField.removeAttribute("aria-activedescendant");
  accountListField = null;
  accountFieldObserver.disconnect();
  cancelAnimationFrame(accountListFrame);
  accountListEl.classList.add("hidden");
}

function positionAccountList() {
  const rect = accountListField.getBoundingClientRect();
  // Never over the field that the user is typing in.
  const room = Math.max(rect.top, window.innerHeight - rect.bottom) - 12;
  accountListEl.style.maxHeight = `${Math.max(60, Math.min(260, room))}px`;
  placePopup(accountListEl, accountListField);
}

/// Keeps the open list at its field, also when a row above the field appears or goes away.
function followAccountField(lastPlace) {
  const { left, bottom, width } = accountListField.getBoundingClientRect();
  // The field was removed or hidden.
  if (!width) return closeAccountList();
  const place = [left, bottom, window.innerWidth, window.innerHeight].join(" ");
  if (place !== lastPlace) positionAccountList();
  accountListFrame = requestAnimationFrame(() => followAccountField(place));
}

function activateAccountOption(index) {
  accountListEl.children[accountListActive]?.setAttribute("aria-selected", "false");
  accountListActive = index;
  const option = accountListEl.children[index];
  if (!option) {
    accountListField.removeAttribute("aria-activedescendant");
    return;
  }
  option.setAttribute("aria-selected", "true");
  option.scrollIntoView({ block: "nearest" });
  accountListField.setAttribute("aria-activedescendant", option.id);
}

/// `browse` shows every account, unless the field has a part of a number or a name.
function openAccountList(field, { browse = false } = {}) {
  closeAccountList();
  const text = field.value.trim();
  const accounts = selectableAccounts(field);
  if (!text && !browse) {
    accountStatusEl.textContent = "";
    return;
  }
  const matches = searchAccounts(accounts, text);
  const showAll = browse && (!text || !matches.length || accounts.some((a) => a.code === text));
  const found = showAll ? accounts : matches;
  accountStatusEl.textContent = found.length ? `${found.length} ${found.length === 1 ? "tili" : "tiliä"}` : "Ei tilejä";
  if (!found.length) return;

  accountListEl.innerHTML = found
    .map((a, i) => `<div role="option" id="account-option-${i}" class="account-option" aria-selected="false" data-code="${escapeHtml(a.code)}"><span class="account-option-code">${escapeHtml(a.code)}</span> <span>${escapeHtml(a.name)}</span></div>`)
    .join("");
  // Only what is inside an open dialog is above its backdrop.
  const host = field.closest("dialog[open]") || document.body;
  if (accountListEl.parentElement !== host) host.appendChild(accountListEl);
  accountListEl.classList.remove("hidden");
  accountListEl.scrollTop = 0;
  accountListField = field;
  accountListKey = accountsKey(accounts);
  field.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
  accountFieldObserver.observe(field);
  accountListActive = -1;
  accountListBrowsed = browse;
  field.setAttribute("aria-expanded", "true");
  field.setAttribute("aria-controls", accountListEl.id);
  followAccountField();
  // A name is replaced by its best match with Enter or Tab, but a part of a number never is: a
  // mistyped number must not become some other account. Numbers can have letters too.
  const exact = found.findIndex((a) => a.code === text);
  const isName = !showAll && /\p{L}/u.test(text) && !found.some((a) => a.code.toLowerCase().includes(text.toLowerCase()));
  activateAccountOption(exact < 0 && isName ? 0 : exact);
}

/// An open list must not offer accounts that are no longer there.
function closeOutdatedAccountList() {
  if (accountListField && accountsKey(selectableAccounts(accountListField)) !== accountListKey) closeAccountList();
}

function chooseAccount(option) {
  const field = accountListField;
  closeAccountList();
  accountStatusEl.textContent = option.textContent;
  if (field.value === option.dataset.code) return;
  field.value = option.dataset.code;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  field.dispatchEvent(new Event("change", { bubbles: true }));
  // The first event opened the list again.
  closeAccountList();
  accountStatusEl.textContent = option.textContent;
}

function onAccountFieldKeydown(e) {
  const field = e.target.closest?.("input[data-accounts]");
  if (!field || e.isComposing) return;
  if (e.repeat && (e.key === "Enter" || e.key === "Escape")) {
    // A key held down after it closed the list must not send the form or close the dialog.
    e.preventDefault();
    e.stopPropagation();
    return;
  }
  const isOpen = accountListField === field;
  const hasModifier = e.ctrlKey || e.metaKey || e.altKey;
  if ((e.key === "ArrowDown" || e.key === "ArrowUp") && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
    e.preventDefault();
    if (!isOpen) {
      openAccountList(field, { browse: true });
      if (accountListActive >= 0 || accountListField !== field) return;
    }
    const count = accountListEl.children.length;
    const step = e.key === "ArrowDown" ? 1 : -1;
    accountListBrowsed = true;
    activateAccountOption(accountListActive < 0 && step < 0 ? count - 1 : (accountListActive + step + count) % count);
  } else if (isOpen && e.key === "Escape") {
    // Only the list closes, not the dialog around it.
    e.preventDefault();
    e.stopPropagation();
    closeAccountList();
  } else if (isOpen && (e.key === "Enter" || e.key === "Tab")) {
    const option = accountListEl.children[accountListActive];
    // Ctrl+Enter books the voucher, so it must not pick an account at the same time.
    if (!option || hasModifier) {
      if (e.key === "Enter" && !hasModifier && accountListBrowsed) e.preventDefault();
      closeAccountList();
      return;
    }
    // After a full number, Enter does what it does in the other fields.
    if (e.key === "Enter" && (accountListBrowsed || field.value.trim() !== option.dataset.code)) e.preventDefault();
    chooseAccount(option);
  }
}

function initAccountFields() {
  document.addEventListener("input", (e) => {
    if (e.target.matches("input[data-accounts]")) openAccountList(e.target);
  });
  document.addEventListener("click", (e) => {
    const field = e.target.closest("input[data-accounts]");
    if (field && field !== accountListField) openAccountList(field, { browse: true });
  });
  // Before the shortcuts of the view and the dialog.
  document.addEventListener("keydown", onAccountFieldKeydown, true);
  document.addEventListener("focusout", (e) => {
    // When the user goes to another window, the field is still the active one, and the list waits.
    if (e.target === accountListField && document.activeElement !== e.target) closeAccountList();
  });
  document.addEventListener("focusin", (e) => {
    // WebKit sends no focusout when the field is removed from the page.
    if (e.target !== accountListField) closeAccountList();
    if (!e.target.matches("input[data-accounts]")) return;
    // What is outside an open dialog is not read.
    const host = e.target.closest("dialog[open]") || document.body;
    if (accountStatusEl.parentElement !== host) host.appendChild(accountStatusEl);
  });
  // The field keeps the focus while the mouse is on the list.
  accountListEl.addEventListener("mousedown", (e) => e.preventDefault());
  accountListEl.addEventListener("click", (e) => {
    const option = e.target.closest(".account-option");
    if (option && accountListField) chooseAccount(option);
  });
}

function switchView(name) {
  closeInvoiceMenu();
  const view = $(`view-${name}`);
  // The shortcut of a view that is already open keeps the focus, except that F2 always starts from Selite.
  const wasOpen = view.classList.contains("active");
  const keepsFocus = wasOpen && view.contains(document.activeElement);
  document.querySelectorAll(".nav-item").forEach((b) => {
    const isCurrent = b.dataset.view === name;
    b.classList.toggle("active", isCurrent);
    if (isCurrent) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  });
  document.querySelectorAll(".view").forEach((s) => {
    s.classList.toggle("active", s === view);
  });
  // All views scroll in the same area, so a new one would open where the previous one was left.
  if (!wasOpen) document.querySelector(".content").scrollTop = 0;
  if (name === "entry") $("v-desc").focus();
  // From the heading, a screen reader tells which view opened.
  else if (!keepsFocus) view.querySelector("h1").focus({ preventScroll: true });
  if (name === "settings") {
    refreshMcpConfig();
    refreshModelStatus();
    // F10 again keeps the result of a check.
    if (!wasOpen) syncUpdateSettings();
  } else if (name === "drafts" || name === "journal" || name === "accounts" || name === "reports" || name === "invoices") {
    refreshSnapshotIfChanged();
  }
}

async function refreshSnapshotIfChanged({ force = false, preserveEntryForm = true } = {}) {
  if (!snapshot || snapshotRefreshInFlight) return false;
  snapshotRefreshInFlight = true;
  const shownPath = snapshot.file_path;
  try {
    const data = await invoke("get_ledger_snapshot");
    // Another ledger was opened meanwhile, so this may be the previous one.
    if (snapshot.file_path !== shownPath) return false;
    const nextDigest = JSON.stringify(data);
    if (force || nextDigest !== snapshotDigest) {
      applySnapshot(data, { preserveEntryForm, digest: nextDigest });
      return true;
    }
    return false;
  } catch {
    // Ignore transient background refresh errors (e.g. concurrent SQLite lock)
    return false;
  } finally {
    snapshotRefreshInFlight = false;
  }
}

function activeFiscalYear() {
  if (!snapshot || !snapshot.fiscal_years.length) return null;
  if (snapshot.active_fiscal_year_id) {
    const found = snapshot.fiscal_years.find((f) => f.id === snapshot.active_fiscal_year_id);
    if (found) return found;
  }
  return snapshot.fiscal_years[snapshot.fiscal_years.length - 1];
}

// The user changed the receipts of a draft in F8. If it is also open in F2, it can still be saved
// there, unless someone else had changed it before.
function updateEditedDraftVersion(draftId, { before, after }) {
  if (editingDraftId === draftId && editingDraftVersion === before) editingDraftVersion = after;
}

function clearDraftEditingState() {
  editingDraftId = null;
  editingDraftSource = null;
  editingDraftNotes = null;
  editingDraftCorrects = null;
  editingDraftVersion = null;
  draftNeedsModel = false;
  unfinishedSuggestion = null;
  const banner = $("editing-draft-banner");
  if (banner) banner.classList.add("hidden");
  const saveBtn = $("btn-save-draft");
  if (saveBtn) saveBtn.textContent = "Tallenna luonnoksena";
}

/// Shows the result of a change made in `ledgerPath`, unless another ledger was opened meanwhile.
/// Returns whether it was shown.
function applyChangedSnapshot(ledgerPath, data, opts) {
  if (snapshot.file_path !== ledgerPath) return false;
  applySnapshot(data, opts);
  return true;
}

/// Reads `ledgerPath` again after a change made in it. Another ledger can be opened from the OS while
/// it is read, and the backend then gives that one.
async function showChangedLedger(ledgerPath) {
  const data = await invoke("get_ledger_snapshot");
  if (data.file_path === ledgerPath) applyChangedSnapshot(ledgerPath, data, { preserveEntryForm: true });
}

function applySnapshot(data, opts = {}) {
  const ledgerChanged = !snapshot || snapshot.file_path !== data.file_path;
  // A draft that is open for editing is never emptied: saving it would then lose its lines.
  const preserveEntryForm = Boolean(opts.preserveEntryForm) || (!ledgerChanged && Boolean(editingDraftId));
  const fyChanged = !snapshot || snapshot.active_fiscal_year_id !== data.active_fiscal_year_id;
  snapshot = data;
  snapshotDigest = opts.digest || JSON.stringify(data);
  // It could be taken for a report of the new year or ledger.
  if (ledgerChanged || fyChanged) clearReportPreview();
  renderReportTemplates(data.report_templates);
  if (ledgerChanged) {
    pendingReceiptPaths = [];
    clearDraftEditingState();
    renderPendingReceipts();
    resetTravelForm(); // Its traveller and receipts belong to the other organization.
    closeAccountDetail();
  } else if (fyChanged && selectedAccountCode) {
    setDateInputIso($("ad-start-date"), "");
    setDateInputIso($("ad-end-date"), "");
  }
  const fy = activeFiscalYear();
  $("org-subtitle").textContent = data.organization.name;
  const orgFileEl = $("org-file");
  if (orgFileEl) {
    orgFileEl.textContent = fileBasename(data.file_path);
    orgFileEl.classList.remove("hidden");
  }
  const subtitleWrap = $("org-subtitle-wrap");
  if (subtitleWrap) {
    subtitleWrap.title = `${data.organization.name} — ${data.file_path}`;
  }
  const quickOpenBtn = $("btn-quick-open");
  if (quickOpenBtn) quickOpenBtn.classList.add("hidden");
  updatePendingCapturesBanner();

  // Populate fiscal year selector in top bar
  const fySelect = $("fy-select");
  fySelect.innerHTML = "";
  fySelect.disabled = !data.fiscal_years.length;
  fySelect.classList.toggle("hidden", !data.fiscal_years.length);
  $("btn-new-fy").disabled = false;
  for (const f of data.fiscal_years) {
    const opt = document.createElement("option");
    opt.value = f.id;
    opt.textContent = `${f.name} (${f.status === "open" ? "Avoin" : "Lukittu"})`;
    if (fy && f.id === fy.id) opt.selected = true;
    fySelect.appendChild(opt);
  }

  // Disable Lock button if current period is already locked
  $("btn-lock-fy").disabled = !fy || fy.status !== "open";

  // Populate voucher series (preserve selection if keeping entry form)
  const prevSeries = $("v-series").value;
  const seriesEl = $("v-series");
  seriesEl.innerHTML = "";
  const prevCsvSeries = $("csv-series").value;
  const csvSeriesEl = $("csv-series");
  csvSeriesEl.innerHTML = "";
  for (const s of data.voucher_series) {
    const opt = document.createElement("option");
    opt.value = s.code;
    opt.textContent = `${s.code} — ${s.name}`;
    if (preserveEntryForm && s.code === prevSeries) opt.selected = true;
    seriesEl.appendChild(opt);

    const csvOpt = document.createElement("option");
    csvOpt.value = s.code;
    csvOpt.textContent = `${s.code} — ${s.name}`;
    if (preserveEntryForm && !ledgerChanged && prevCsvSeries) {
      if (s.code === prevCsvSeries) csvOpt.selected = true;
    } else if (s.code === "PA") {
      csvOpt.selected = true;
    }
    csvSeriesEl.appendChild(csvOpt);
  }

  // Ledger-wide single series: lock both selectors to that series (storage enforces it too)
  const singleSeries = data.organization && data.organization.single_series_code;
  for (const el of [seriesEl, csvSeriesEl]) {
    if (singleSeries) {
      el.value = singleSeries;
      el.disabled = true;
      el.title = "Kirjanpidossa on käytössä yksi tositesarja (Laskutus (F9) → Laskutustiedot)";
    } else {
      el.disabled = false;
      el.title = "";
    }
  }

  // Smart-pick existing account codes for CSV import defaults (only on ledger open / full reset)
  if (ledgerChanged || !preserveEntryForm) {
    const postableCodes = new Set(
      data.accounts.filter((a) => !a.is_heading && a.is_active).map((a) => a.code)
    );
    const pickFirst = (candidates, fallback) =>
      candidates.find((c) => postableCodes.has(c)) || fallback;
    $("csv-bank-acct").value = pickFirst(["1910", "1901"], $("csv-bank-acct").value || "1910");
    $("csv-credit-acct").value = UNCLASSIFIED_ACCOUNT;
    $("csv-debit-acct").value = UNCLASSIFIED_ACCOUNT;
    $("csv-vat-debit-acct").value = pickFirst(["1763"], "1763");
    $("csv-vat-credit-acct").value = pickFirst(["2939"], "2939");
  }

  // Keep voucher date within active fiscal year range
  if (fy && !preserveEntryForm) {
    const curDate = parseFiDateToIso($("v-date").value);
    if (!curDate || curDate < fy.start_date || curDate > fy.end_date) {
      setDateInputIso($("v-date"), fy.start_date);
    }
  }

  closeOutdatedAccountList();
  renderAccounts();
  if (selectedAccountCode) {
    const stillExists = data.accounts.some(
      (a) => a.code === selectedAccountCode && !a.is_heading
    );
    if (stillExists) {
      loadAccountLedger({ silent: true });
    } else {
      closeAccountDetail();
    }
  }
  renderJournal();
  renderDrafts();
  renderOpeningDifferences();
  renderInvoices();
  refreshMcpConfig();
  if (!preserveEntryForm) {
    resetEntryLines();
  }
}

function buildVatOptions() {
  const opts = ['<option value="">—</option>'];
  if (snapshot) {
    for (const vc of snapshot.vat_codes) {
      opts.push(
        `<option value="${escapeHtml(vc.code)}" title="${escapeHtml(vc.description)}">${escapeHtml(vc.code)} (${escapeHtml(vc.rate)}%)</option>`
      );
    }
  }
  return opts.join("");
}

/// `after` is the row that the new one follows; without it, the row goes last. A `vatLine` is made by
/// *Lisää ALV*: moved to a cost account, it is still tax and gets no VAT code of its own.
function addEntryLine(prefill = {}, after = null) {
  const tr = document.createElement("tr");
  tr.innerHTML = `
    <td><input type="text" class="line-account" data-accounts="ledger" ${ACCOUNT_FIELD_ATTRS} placeholder="1910" aria-label="Tili" value="${escapeHtml(prefill.account || "")}" /></td>
    <td class="money-lead"><input type="text" class="line-debit num" placeholder="0,00" aria-label="Debet €" value="${escapeHtml(prefill.debit || "")}" /></td>
    <td class="money money-end"><input type="text" class="line-credit num" placeholder="0,00" aria-label="Kredit €" value="${escapeHtml(prefill.credit || "")}" /></td>
    <td><select class="line-vat" aria-label="ALV-koodi">${buildVatOptions()}</select></td>
    <td class="num">
      <input type="text" class="line-vat-amount num" aria-label="ALV €" title="Tämän rivin ALV ALV-laskelmaan" disabled />
      <small class="line-vat-note hidden" role="status"></small>
    </td>
    <td><input type="text" class="line-desc" placeholder="Valinnainen riviselite" aria-label="Riviselite" value="${escapeHtml(prefill.desc || "")}" /></td>
    <td><button type="button" class="btn-icon" title="Poista rivi" aria-label="Poista rivi">&times;</button></td>
  `;
  if (prefill.vat) {
    tr.querySelector(".line-vat").value = prefill.vat;
  }
  const accInput = tr.querySelector(".line-account");
  const debInput = tr.querySelector(".line-debit");
  const credInput = tr.querySelector(".line-credit");
  const vatSelect = tr.querySelector(".line-vat");
  const vatInput = tr.querySelector(".line-vat-amount");
  // Whether the user or a draft chose the code. Otherwise it follows the account. A draft line
  // without a code stays so until its account changes.
  tr.vatCodeChosen = Boolean(prefill.vat || prefill.account);
  let followsNextAccount = !prefill.vat;
  // Whether the user or a draft gave the VAT amount. Then it stays until the line changes.
  tr.vatAmountGiven = Boolean(prefill.vatAmount);
  tr.vatRate = prefill.vatRate || null;
  if (prefill.vatAmount) vatInput.value = formatAmountInput(prefill.vatAmount);
  debInput.addEventListener("input", () => {
    if (debInput.value.trim()) credInput.value = "";
    recalcBalance();
    lineVatChanged(tr);
  });
  credInput.addEventListener("input", () => {
    if (credInput.value.trim()) debInput.value = "";
    recalcBalance();
    lineVatChanged(tr);
  });
  accInput.addEventListener("input", () => {
    if (prefill.vatLine) return;
    if (!accInput.value.trim() || followsNextAccount) tr.vatCodeChosen = false;
    followsNextAccount = false;
    if (!tr.vatCodeChosen) lineVatChanged(tr);
  });
  vatSelect.addEventListener("change", () => {
    tr.vatCodeChosen = true;
    lineVatChanged(tr);
  });
  vatInput.addEventListener("input", () => {
    tr.vatAmountGiven = Boolean(vatInput.value.trim());
    showLineVatNote(tr, "");
  });
  // An emptied field gets the calculated amount again.
  vatInput.addEventListener("change", () => {
    if (!tr.vatAmountGiven) refreshLineVat(tr);
  });
  tr.querySelector(".btn-icon").addEventListener("click", () => {
    if ($("v-lines-body").children.length > 2) {
      tr.remove();
      recalcBalance();
    }
  });
  if (after) after.after(tr);
  else $("v-lines-body").appendChild(tr);
  recalcBalance();
  if (prefill.vat && !tr.vatAmountGiven) refreshLineVat(tr);
  else updateLineVatField(tr);
  return tr;
}

/// `1234.50` from Rust as it is typed in an amount field.
function formatAmountInput(amount) {
  return String(amount).replace(".", ",").replace(/^(-?\d+)(?:,(\d?))?$/, (_, whole, frac = "") => `${whole},${frac.padEnd(2, "0")}`);
}

function showLineVatNote(tr, text) {
  const note = tr.querySelector(".line-vat-note");
  note.textContent = text;
  note.classList.toggle("hidden", !text);
}

/// Without VAT the field is off, so that Tab passes it.
function updateLineVatField(tr) {
  const code = snapshot && snapshot.vat_codes.find((v) => v.code === tr.querySelector(".line-vat").value);
  tr.querySelector(".line-vat-amount").disabled = !tr.vatAmountGiven && !(code && Number(code.rate) > 0);
}

/// The amount, the code or the account of the line changed, so a VAT amount that was given for the
/// earlier line no longer holds. The user sees what it was.
function lineVatChanged(tr) {
  if (tr.vatAmountGiven) {
    tr.vatAmountGiven = false;
    tr.replacedVat = tr.querySelector(".line-vat-amount").value.trim();
  }
  refreshLineVat(tr);
}

function entryLineInput(tr) {
  const debit = tr.querySelector(".line-debit").value.trim();
  return {
    account_code: tr.querySelector(".line-account").value.trim(),
    side: debit ? "debit" : "credit",
    amount: debit || tr.querySelector(".line-credit").value.trim(),
    vat_code: tr.querySelector(".line-vat").value || null,
    vat_amount: tr.vatAmountGiven ? tr.querySelector(".line-vat-amount").value.trim() : null,
  };
}

/// Fills in the VAT code of the account, unless one has been chosen, and the VAT amount. Rust
/// decides both. While one answer is awaited, further changes wait for the next round.
function refreshLineVat(tr) {
  tr.vatStale = true;
  if (!tr.vatRefresh) {
    tr.vatRefresh = refreshStaleLineVat(tr).finally(() => {
      tr.vatRefresh = null;
    });
  }
  return tr.vatRefresh;
}

async function refreshStaleLineVat(tr) {
  while (tr.vatStale && tr.isConnected) {
    tr.vatStale = false;
    const line = entryLineInput(tr);
    const useDefaultCode = !tr.vatCodeChosen;
    const account = snapshot && snapshot.accounts.find((a) => a.code === line.account_code);
    let vat = { vat_code: null, vat_rate: null, vat_amount: null };
    if (useDefaultCode ? account && account.default_vat_code : line.vat_code) {
      try {
        vat = await invoke("entry_line_vat", {
          ledgerPath: snapshot.file_path,
          line,
          useDefaultCode,
          entryDate: parseFiDateToIso($("v-date").value.trim()) || null,
        });
      } catch (err) {
        if (tr.isConnected) showToast(String(err), true);
        vat.vat_code = useDefaultCode ? null : line.vat_code;
      }
    }
    if (tr.vatStale || !tr.isConnected) continue;
    if (useDefaultCode) tr.querySelector(".line-vat").value = vat.vat_code || "";
    tr.vatRate = vat.vat_rate;
    // The user can have typed the amount meanwhile.
    if (!tr.vatAmountGiven) {
      const shown = vat.vat_amount ? formatAmountInput(vat.vat_amount) : "";
      tr.querySelector(".line-vat-amount").value = shown;
      if (tr.replacedVat) showLineVatNote(tr, tr.replacedVat === shown ? "" : `oli ${tr.replacedVat}`);
    }
    updateLineVatField(tr);
  }
}

function isEntryVatPending() {
  return [...$("v-lines-body").children].some((tr) => tr.vatRefresh);
}

/// Waits until the VAT of every line is up to date, also of those edited during the wait. False if
/// another ledger was opened meanwhile.
async function settleEntryVat() {
  const ledgerPath = snapshot && snapshot.file_path;
  while (isEntryVatPending()) {
    await Promise.all([...$("v-lines-body").children].map((tr) => tr.vatRefresh));
  }
  return Boolean(snapshot) && snapshot.file_path === ledgerPath;
}

// The row that the user last worked on: a click on a button moves the focus away from it.
let lastEntryRow = null;

/// The row whose VAT to post: the current one, or else the only one that has a code with VAT and no
/// VAT lines yet.
function entryRowForVat() {
  const rows = [...$("v-lines-body").children];
  const hasVat = (tr) => {
    const code = snapshot.vat_codes.find((v) => v.code === tr.querySelector(".line-vat").value);
    return Boolean(code) && Number(code.rate) > 0;
  };
  if (rows.includes(lastEntryRow) && hasVat(lastEntryRow)) return lastEntryRow;
  const withVat = rows.filter(hasVat);
  if (withVat.length === 1) return withVat[0];
  const waiting = withVat.filter((tr) => !postedVatRows(tr).length);
  if (waiting.length === 1) return waiting[0];
  const first = rows.includes(lastEntryRow) ? lastEntryRow : rows[0];
  if (withVat.length) {
    showToast("Siirry ensin riville, jonka ALV kirjataan.", true);
  } else {
    showToast("Valitse ensin riville ALV-koodi, jossa on veroa.", true);
    first.querySelector(".line-vat").focus();
  }
  return null;
}

/// The VAT lines made for `tr` that are still in the form.
function postedVatRows(tr) {
  return (tr.vatRows || []).filter((row) => row.isConnected);
}

// The running `postEntryVat`, which tells whether the lines are in the form.
let entryVatPosting = null;

function isEntryFormPending() {
  return Boolean(entryVatPosting) || isEntryVatPending();
}

/// Waits before saving or booking until the form has its VAT, also the lines that are being added.
/// False if they could not be added, or if another ledger was opened meanwhile.
async function settleEntryForm() {
  const ledgerPath = snapshot && snapshot.file_path;
  while (isEntryFormPending()) {
    if (entryVatPosting && !(await entryVatPosting)) return false;
    if (!(await settleEntryVat())) return false;
  }
  return Boolean(snapshot) && snapshot.file_path === ledgerPath;
}

function postEntryVat(includesVat) {
  if (!snapshot || entryVatPosting) return;
  entryVatPosting = addEntryVatLines(includesVat).finally(() => {
    entryVatPosting = null;
  });
}

/// Adds the VAT account lines of the current row. If `includesVat`, its amount is the total, and
/// the VAT is taken out of it. True if the row has its VAT lines.
async function addEntryVatLines(includesVat) {
  try {
    const form = currentEntryForm();
    if (!(await settleEntryVat())) return false;
    if (!hasSameEntryForm(form, "ALV-rivejä ei lisätty.")) return false;
    const tr = entryRowForVat();
    if (!tr) return false;
    const earlier = postedVatRows(tr);
    const line = entryLineInput(tr);
    if (earlier.length && tr.vatPostedFor === JSON.stringify(line)) {
      showToast("Rivin ALV on jo lisätty omalle rivilleen.");
      return true;
    }
    const others = [...$("v-lines-body").children].filter((row) => row !== tr && !earlier.includes(row));
    const posting = await invoke("post_entry_line_vat", {
      ledgerPath: snapshot.file_path,
      line,
      otherLines: others.map(entryLineInput),
      includesVat,
    });
    if (!tr.isConnected) return false;
    if (JSON.stringify(entryLineInput(tr)) !== JSON.stringify(line)) {
      showToast("Rivi muuttui, joten ALV:tä ei lisätty. Yritä uudelleen.", true);
      return false;
    }
    for (const row of earlier) row.remove();
    tr.querySelector(`.line-${line.side}`).value = formatAmountInput(posting.amount);
    tr.querySelector(".line-vat-amount").value = formatAmountInput(posting.vat_amount);
    showLineVatNote(tr, "");
    tr.replacedVat = "";
    // The code and the amount now belong with the VAT line.
    tr.vatCodeChosen = true;
    tr.vatAmountGiven = true;
    let last = tr;
    tr.vatRows = posting.vat_lines.map((l) => {
      last = addEntryLine({ account: l.account_code, [l.side]: formatAmountInput(l.amount), vatLine: true }, last);
      return last;
    });
    tr.vatPostedFor = JSON.stringify(entryLineInput(tr));
    updateLineVatField(tr);
    recalcBalance();
    if (!posting.vat_lines.length) showToast("ALV on 0,00 €, joten ALV-riviä ei tarvita.");
    // Reverse charge has the deduction first, then the tax.
    if (posting.vat_lines.length > 1) {
      const deduction = posting.vat_lines[0].account_code;
      showToast(`Jos veroa ei saa vähentää, vaihda rivin ${deduction} tiliksi oston kulutili. Jos siitä saa vähentää osan, jaa rivi.`);
    }
    return true;
  } catch (err) {
    showToast(String(err), true);
    return false;
  }
}

function resetEntryLines() {
  entryFormId += 1;
  $("v-lines-body").innerHTML = "";
  addEntryLine();
  addEntryLine();
}

function computeTotalsCents() {
  let debit = 0;
  let credit = 0;
  let valid = true;
  for (const tr of $("v-lines-body").children) {
    const dRaw = tr.querySelector(".line-debit").value.trim();
    const cRaw = tr.querySelector(".line-credit").value.trim();
    if (dRaw) {
      const c = parseCents(dRaw);
      if (Number.isNaN(c) || c <= 0) valid = false;
      else debit += c;
    }
    if (cRaw) {
      const c = parseCents(cRaw);
      if (Number.isNaN(c) || c <= 0) valid = false;
      else credit += c;
    }
  }
  return { debit, credit, diff: debit - credit, valid };
}

function recalcBalance() {
  const { debit, credit, diff, valid } = computeTotalsCents();
  $("v-total-debit").textContent = formatDecimalFi(centsToDecimalString(debit));
  $("v-total-credit").textContent = formatDecimalFi(centsToDecimalString(credit));
  const pill = $("balance-pill");
  if (!valid) {
    pill.textContent = "Virheellinen summa";
  } else if (diff !== 0) {
    pill.textContent = `Erotus ${diff < 0 ? "-" : ""}${formatDecimalFi(centsToDecimalString(diff))} €`;
  } else {
    pill.textContent = debit > 0 ? "Debet ja kredit täsmäävät" : "Ei summia";
  }
  pill.classList.remove("balanced", "unbalanced");
  if (valid && debit > 0 && diff === 0) {
    pill.classList.add("balanced");
  } else if (debit > 0 || credit > 0 || !valid) {
    pill.classList.add("unbalanced");
  }
}

function balanceRemainingLine() {
  const { diff } = computeTotalsCents();
  if (diff === 0) return;
  const rows = Array.from($("v-lines-body").children);
  let target = rows.find(
    (r) => !r.querySelector(".line-debit").value.trim() && !r.querySelector(".line-credit").value.trim()
  );
  if (!target) target = addEntryLine();
  if (diff > 0) {
    target.querySelector(".line-credit").value = formatCentsFi(diff).replace(/\s/g, "");
  } else {
    target.querySelector(".line-debit").value = formatCentsFi(-diff).replace(/\s/g, "");
  }
  recalcBalance();
  lineVatChanged(target);
  target.querySelector(".line-account").focus();
}

function collectEntryFormLines() {
  const lines = [];
  for (const tr of $("v-lines-body").children) {
    const account_code = tr.querySelector(".line-account").value.trim();
    const dRaw = tr.querySelector(".line-debit").value.trim();
    const cRaw = tr.querySelector(".line-credit").value.trim();
    const vatCode = tr.querySelector(".line-vat").value || null;
    const desc = tr.querySelector(".line-desc").value.trim() || null;
    if (!account_code && !dRaw && !cRaw) continue;
    const side = dRaw ? "debit" : "credit";
    const cents = parseCents(dRaw || cRaw);
    if (Number.isNaN(cents) || cents <= 0) {
      showToast("Virheellinen rahasumma vientirivillä.", true);
      return null;
    }
    const vatRaw = tr.querySelector(".line-vat-amount").value.trim();
    const vatCents = parseCents(vatRaw);
    if (Number.isNaN(vatCents)) {
      showToast("Virheellinen ALV-määrä vientirivillä.", true);
      return null;
    }
    lines.push({
      account_code,
      side,
      amount: centsToDecimalString(cents),
      description: desc,
      vat_code: vatCode,
      vat_rate: tr.vatRate,
      vat_amount: vatRaw ? `${vatCents < 0 ? "-" : ""}${centsToDecimalString(vatCents)}` : null,
    });
  }
  return lines;
}

function entryRowsState() {
  return JSON.stringify(
    [...$("v-lines-body").children].map((tr) =>
      [...tr.querySelectorAll("input, select")]
        // A calculated VAT amount is not something the user typed.
        .filter((el) => tr.vatAmountGiven || !el.classList.contains("line-vat-amount"))
        .map((el) => el.value.trim())
    )
  );
}

/// What the entry form is now, for `hasSameEntryForm` after a wait.
function currentEntryForm() {
  return { id: entryFormId, ledgerPath: snapshot && snapshot.file_path };
}

/// Whether the entry form still has the voucher it had as `form`. If not, says so.
function hasSameEntryForm(form, notDone) {
  const isSameLedger = Boolean(snapshot) && snapshot.file_path === form.ledgerPath;
  if (isSameLedger && form.id === entryFormId) return true;
  showToast(`${isSameLedger ? "Lomakkeen tosite" : "Kirjanpito"} vaihtui. ${notDone}`, true);
  return false;
}

/// Empties the entry form after its voucher was saved or booked, unless it has another one by now.
async function finishEntryForm(form) {
  if (form.id === entryFormId) {
    $("v-desc").value = "";
    $("v-ref").value = "";
    pendingReceiptPaths = [];
    clearDraftEditingState();
    renderPendingReceipts();
  }
  const fresh = await invoke("get_ledger_snapshot");
  const isReplaced = form.id !== entryFormId;
  applySnapshot(fresh, { preserveEntryForm: isReplaced });
  if (!isReplaced) $("v-desc").focus();
}

async function saveCurrentAsDraft() {
  const fy = activeFiscalYear();
  if (!fy) {
    showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
    return;
  }
  const form = currentEntryForm();
  if (isEntryFormPending()) {
    const isSettled = await settleEntryForm();
    if (!hasSameEntryForm(form, "Mitään ei tallennettu.") || !isSettled) return;
  }
  // An unfinished suggestion the user has not touched is not theirs to save: the draft stays
  // without lines, and its date or description can still be changed.
  const lines = entryRowsState() === unfinishedSuggestion ? [] : collectEntryFormLines();
  if (!lines) return;

  let entryDate;
  try {
    entryDate = requireDateInputIso($("v-date"), "päivämäärä");
  } catch (err) {
    showToast(err.message || String(err), true);
    return;
  }

  const input = {
    fiscal_year_id: fy.id,
    series_code: $("v-series").value,
    entry_date: entryDate,
    description: $("v-desc").value.trim(),
    reference: $("v-ref").value.trim() || null,
    corrects_voucher_id: editingDraftCorrects,
    source: editingDraftSource || "desktop",
    notes: editingDraftNotes || null,
    lines,
  };

  try {
    const receiptPaths = pendingReceiptPaths.slice();
    const wasEditing = Boolean(editingDraftId);
    await invoke("save_staged_voucher", {
      ledgerPath: snapshot.file_path,
      draftId: editingDraftId,
      draftVersion: editingDraftVersion,
      input,
      receiptPaths,
    });
    showToast(
      wasEditing
        ? "Tositeluonnos päivitetty."
        : "Tositeluonnos tallennettu (Luonnokset — F8)."
    );
    await finishEntryForm(form);
  } catch (err) {
    showToast(String(err), true);
  }
}

// Asks whether to book although the VAT looks wrong. Rust decides what to warn about.
async function confirmVatWarnings(warnings, confirmLabel = "Kirjaa silti") {
  if (!warnings.length) return true;
  const shown = warnings.slice(0, 6);
  if (warnings.length > shown.length) shown.push(`… ja ${warnings.length - shown.length} muuta huomautusta.`);
  return invoke("ask_confirm", {
    title: "Tarkista ALV",
    message: `${shown.join("\n\n")}\n\nKirjausta ei voi muuttaa jälkikäteen. Kirjataanko silti?`,
    confirmLabel,
  });
}

let submittingEntryForm = false;

/// The form stays open while it is saved or booked, and must not be used twice.
async function submitEntryForm(submit) {
  if (submittingEntryForm) return;
  submittingEntryForm = true;
  try {
    await submit();
  } finally {
    submittingEntryForm = false;
  }
}

function submitVoucher(e) {
  if (e) e.preventDefault();
  return submitEntryForm(bookEntryForm);
}

async function bookEntryForm() {
  const fy = activeFiscalYear();
  if (!fy) {
    showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
    return;
  }
  const form = currentEntryForm();
  if (isEntryFormPending()) {
    const isSettled = await settleEntryForm();
    if (!hasSameEntryForm(form, "Mitään ei kirjattu.") || !isSettled) return;
  }
  if (entryRowsState() === unfinishedSuggestion) {
    showToast("Täydennä tiliöinnit ennen hyväksymistä.", true);
    return;
  }
  const lines = collectEntryFormLines();
  if (!lines) return;
  // Another ledger can be opened from the OS while the question is open.
  const ledgerPath = snapshot.file_path;

  if (lines.length === 0 && !editingDraftId) {
    const ok = await invoke("ask_confirm", {
      title: "Tallenna tyhjä muistiotosite",
      message: "Tositteella ei ole yhtään vientiriviä (0,00 €). Tallennetaanko se muistiotositteena kirjanpitoon?",
      confirmLabel: "Tallenna pysyvästi",
    });
    if (!ok || !hasSameEntryForm(form, "Mitään ei kirjattu.")) return;
  }

  try {
    // Read before the question, so that what is booked is what was checked.
    const draft = {
      fiscal_year_id: fy.id,
      series_code: $("v-series").value,
      entry_date: requireDateInputIso($("v-date"), "päivämäärä"),
      description: $("v-desc").value.trim(),
      reference: $("v-ref").value.trim() || null,
      corrects_voucher_id: editingDraftId ? editingDraftCorrects : null,
      lines,
    };
    const draftId = editingDraftId;
    const draftVersion = editingDraftVersion;
    const source = editingDraftSource || "desktop";
    const notes = editingDraftNotes || null;
    const receiptPaths = pendingReceiptPaths.slice();
    if (lines.length) {
      const warnings = await invoke("check_voucher_vat", { ledgerPath, draft, draftId });
      if (!hasSameEntryForm(form, "Mitään ei kirjattu.")) return;
      if (!(await confirmVatWarnings(warnings))) return;
      if (!hasSameEntryForm(form, "Mitään ei kirjattu.")) return;
    }
    let committed;
    if (draftId) {
      // Save edits + any newly picked receipts onto the staged draft first, then atomically commit it
      const saved = await invoke("save_staged_voucher", {
        ledgerPath,
        draftId,
        draftVersion,
        input: { ...draft, source, notes },
        receiptPaths,
      });
      if (!hasSameEntryForm(form, "Luonnos tallennettiin, mutta sitä ei kirjattu.")) {
        await refreshSnapshotIfChanged();
        return;
      }
      // If the approval fails, the form is still open and can be saved again.
      editingDraftVersion = saved.updated_at;
      // They are on the draft now, and must not be attached again. Ones picked meanwhile are not.
      pendingReceiptPaths = pendingReceiptPaths.filter((p) => !receiptPaths.includes(p));
      renderPendingReceipts();
      committed = await invoke("commit_staged_voucher", {
        ledgerPath,
        stagedVoucherId: draftId,
        draftVersion: saved.updated_at,
      });
    } else {
      committed = await invoke("commit_voucher", { ledgerPath, draft, receiptPaths });
    }
    const receiptNote =
      receiptPaths.length === 1
        ? " + 1 kuitti liitetty"
        : receiptPaths.length > 1
        ? ` + ${receiptPaths.length} kuittia liitetty`
        : "";
    showToast(
      `Tosite ${committed.series_code}-${String(committed.voucher_number).padStart(4, "0")} tallennettu pysyvästi${receiptNote}.${invoiceChangesNote(committed.invoice_changes)}`
    );
    await finishEntryForm(form);
  } catch (err) {
    showToast(String(err), true);
  }
}

/// In a narrow window the entries of the account are below the list, not beside it.
function isAccountDetailBelow() {
  return window.matchMedia("(max-width: 1120px)").matches;
}

function closeAccountDetail() {
  const row = accountRow(selectedAccountCode);
  const hadFocus = $("account-detail-panel").contains(document.activeElement);
  selectedAccountCode = null;
  accountLedgerData = null;
  accountLedgerRequestSeq += 1;
  const layout = $("accounts-layout");
  const panel = $("account-detail-panel");
  if (layout) layout.classList.remove("has-detail");
  if (panel) panel.classList.add("hidden");
  setDateInputIso($("ad-start-date"), "");
  setDateInputIso($("ad-end-date"), "");
  if ($("ad-entry-filter")) $("ad-entry-filter").value = "";
  document.querySelectorAll("#accounts-tbody tr.account-row.selected").forEach((r) => {
    r.classList.remove("selected");
    r.querySelector(".account-open").removeAttribute("aria-current");
  });
  if (hadFocus) (row?.querySelector(".account-open") ?? $("account-filter")).focus({ preventScroll: true });
  if (isAccountDetailBelow()) row?.scrollIntoView({ block: "nearest" });
}

function accountRow(code) {
  return Array.from($("accounts-tbody").querySelectorAll("tr[data-code]")).find((r) => r.dataset.code === code);
}

function selectAccount(code) {
  if (!snapshot) return;
  const acc = snapshot.accounts.find((a) => a.code === code && !a.is_heading);
  if (!acc) return;
  const switchingAccount = selectedAccountCode !== code;
  selectedAccountCode = code;
  if (switchingAccount) {
    if ($("ad-entry-filter")) $("ad-entry-filter").value = "";
  }
  const layout = $("accounts-layout");
  const panel = $("account-detail-panel");
  if (layout) layout.classList.add("has-detail");
  if (panel) panel.classList.remove("hidden");

  document.querySelectorAll("#accounts-tbody tr.account-row").forEach((r) => {
    const isSel = r.dataset.code === code;
    r.classList.toggle("selected", isSel);
    if (isSel) r.querySelector(".account-open").setAttribute("aria-current", "true");
    else r.querySelector(".account-open").removeAttribute("aria-current");
  });
  if (isAccountDetailBelow()) {
    // The focus goes along, or the next Tab would jump back to the list. A screen reader reads the
    // name at once, so it can't wait for the entries.
    $("ad-code").textContent = acc.code;
    $("ad-name").textContent = acc.name;
    panel?.scrollIntoView({ block: "start" });
    $("ad-name").focus();
  }

  loadAccountLedger();
}

async function loadAccountLedger(opts = {}) {
  const silent = Boolean(opts.silent);
  if (!snapshot || !selectedAccountCode) return;
  const fy = activeFiscalYear();
  if (!fy) return;

  const seq = ++accountLedgerRequestSeq;
  const statusEl = $("ad-status");
  if (!silent && statusEl) {
    statusEl.textContent = "Ladataan tilin tapahtumia…";
    statusEl.classList.remove("hidden");
  }

  let startDate;
  let endDate;
  try {
    startDate = optionalDateInputIso($("ad-start-date"), "alkupäivämäärä");
    endDate = optionalDateInputIso($("ad-end-date"), "loppupäivämäärä");
  } catch (err) {
    if (statusEl) {
      statusEl.textContent = err.message || String(err);
      statusEl.classList.remove("hidden");
    }
    if (!silent) showToast(err.message || String(err), true);
    return;
  }

  try {
    const data = await invoke("get_account_ledger", {
      fiscalYearId: fy.id,
      accountCode: selectedAccountCode,
      startDate,
      endDate,
    });
    if (seq !== accountLedgerRequestSeq) return;
    accountLedgerData = data;
    if (statusEl) statusEl.classList.add("hidden");
    renderAccountDetail();
  } catch (err) {
    if (seq !== accountLedgerRequestSeq) return;
    if (statusEl) {
      statusEl.textContent = String(err);
      statusEl.classList.remove("hidden");
    }
    if (!silent) showToast(String(err), true);
  }
}

function jumpToVoucherInJournal(voucherNumber) {
  const filter = $("journal-filter");
  if (filter) filter.value = voucherNumber;
  const seriesSel = $("journal-series-filter");
  if (seriesSel) seriesSel.value = "";
  renderJournal();
  switchView("journal");
}

function renderAccountDetail() {
  const data = accountLedgerData;
  if (!data) return;
  const acc = data.account;
  const fy = activeFiscalYear();

  $("ad-code").textContent = acc.code;
  $("ad-name").textContent = acc.name;
  const metaParts = [
    accountTypeLabelFi(acc.account_type),
    `Normaalisaldo: ${normalSideLabelFi(acc.account_type)}`,
  ];
  if (acc.default_vat_code) metaParts.push(`Oletus-ALV: ${acc.default_vat_code}`);
  if (!acc.is_active) metaParts.push("Ei käytössä");
  metaParts.push(`${data.fiscal_year_name} (${formatDateFi(data.start_date)} – ${formatDateFi(data.end_date)})`);
  $("ad-meta").textContent = metaParts.join(" · ");

  $("ad-kpi-count").textContent = String(data.entries.length);
  $("ad-kpi-debit").textContent = formatDecimalFi(data.total_debit);
  $("ad-kpi-credit").textContent = formatDecimalFi(data.total_credit);
  const balEl = $("ad-kpi-balance");
  balEl.textContent = formatDecimalFi(data.closing_balance);
  balEl.classList.toggle("val-negative", String(data.closing_balance).startsWith("-"));

  const openingBanner = $("ad-opening-banner");
  const showOpening =
    (fy && data.start_date > fy.start_date) || !isZeroDecimal(data.opening_balance);
  if (openingBanner) {
    if (showOpening) {
      openingBanner.innerHTML = `Alkusaldo ennen <strong>${escapeHtml(formatDateFi(data.start_date))}</strong>: <strong class="num">${escapeHtml(formatDecimalFi(data.opening_balance))} €</strong>`;
      openingBanner.classList.remove("hidden");
    } else {
      openingBanner.classList.add("hidden");
    }
  }

  const q = ($("ad-entry-filter")?.value || "").trim().toLowerCase();
  const visibleEntries = data.entries.filter((e) => {
    if (!q) return true;
    return (
      e.voucher_number.toLowerCase().includes(q) ||
      e.voucher_description.toLowerCase().includes(q) ||
      (e.line_description || "").toLowerCase().includes(q) ||
      (e.reference || "").toLowerCase().includes(q) ||
      (e.vat_code || "").toLowerCase().includes(q)
    );
  });

  const tbody = $("ad-entries-tbody");
  const tfoot = $("ad-entries-tfoot");
  tbody.innerHTML = "";
  tfoot.innerHTML = "";

  if (!visibleEntries.length) {
    const emptyMsg = data.entries.length
      ? "Ei suodatusta vastaavia kirjauksia."
      : "Ei kirjauksia valitulla aikavälillä.";
    tbody.innerHTML = `<tr><td colspan="7" class="muted" style="padding: 14px 6px;">${escapeHtml(emptyMsg)}</td></tr>`;
    return;
  }

  for (const e of visibleEntries) {
    const tr = document.createElement("tr");
    const subParts = [];
    if (e.line_description && e.line_description !== e.voucher_description) {
      subParts.push(e.line_description);
    }
    if (e.reference) {
      subParts.push(`Viite: ${e.reference}`);
    }
    const subHtml = subParts.length
      ? `<div class="entry-subline">${escapeHtml(subParts.join(" · "))}</div>`
      : "";
    const tagsHtml =
      (e.is_correction ? '<span class="entry-tag entry-tag-correction">Korjaus</span>' : "") +
      (e.receipt_count > 0
        ? `<span class="entry-tag entry-tag-receipt" title="Liitettyjä kuitteja">${e.receipt_count} kuitti${e.receipt_count === 1 ? "" : "a"}</span>`
        : "");
    const debitText = isZeroDecimal(e.debit) ? "" : formatDecimalFi(e.debit);
    const creditText = isZeroDecimal(e.credit) ? "" : formatDecimalFi(e.credit);
    const balNeg = String(e.running_balance).startsWith("-");

    tr.innerHTML = `
      <td style="white-space:nowrap;">${escapeHtml(formatDateFi(e.entry_date))}</td>
      <td><button type="button" class="voucher-jump-btn" title="Avaa tosite Päiväkirjassa">${escapeHtml(e.voucher_number)}</button></td>
      <td>${escapeHtml(e.voucher_description)}${tagsHtml}${subHtml}</td>
      <td>${escapeHtml(e.vat_code || "")}</td>
      <td class="num money-lead">${escapeHtml(debitText)}</td>
      <td class="num money">${escapeHtml(creditText)}</td>
      <td class="num money${balNeg ? " val-negative" : ""}">${escapeHtml(formatDecimalFi(e.running_balance))}</td>
    `;
    tr.querySelector(".voucher-jump-btn").addEventListener("click", () => {
      jumpToVoucherInJournal(e.voucher_number);
    });
    tbody.appendChild(tr);
  }

  const filterNote = q
    ? `Näytetään ${visibleEntries.length} / ${data.entries.length} kirjausta — tilikauden/aikavälin yhteissummat:`
    : `Yhteensä (${data.entries.length} ${data.entries.length === 1 ? "kirjaus" : "kirjausta"})`;
  const closingNeg = String(data.closing_balance).startsWith("-");
  tfoot.innerHTML = `
    <tr>
      <td colspan="4">${escapeHtml(filterNote)}</td>
      <td class="num money-lead">${escapeHtml(formatDecimalFi(data.total_debit))}</td>
      <td class="num money">${escapeHtml(formatDecimalFi(data.total_credit))}</td>
      <td class="num money${closingNeg ? " val-negative" : ""}">${escapeHtml(formatDecimalFi(data.closing_balance))}</td>
    </tr>
  `;
}

function renderAccounts() {
  if (!snapshot) return;
  const q = $("account-filter").value.trim().toLowerCase();
  const onlyUsed = Boolean($("account-only-used")?.checked);
  const summaries = snapshot.account_summaries || {};
  const tbody = $("accounts-tbody");
  const focusedCode = tbody.contains(document.activeElement)
    ? document.activeElement.closest("tr[data-code]")?.dataset.code
    : undefined;
  tbody.innerHTML = "";

  const accByCode = new Map(snapshot.accounts.map((a) => [a.code, a]));
  const matchingPostableCodes = new Set();
  for (const acc of snapshot.accounts) {
    if (acc.is_heading) continue;
    const summary = summaries[acc.code];
    const count = summary ? summary.entry_count : 0;
    if (onlyUsed && count === 0) continue;
    if (q && !acc.code.toLowerCase().includes(q) && !acc.name.toLowerCase().includes(q)) continue;
    matchingPostableCodes.add(acc.code);
  }

  const filtering = Boolean(q || onlyUsed);
  const visibleHeadingCodes = new Set();
  if (filtering) {
    for (const code of matchingPostableCodes) {
      let parent = accByCode.get(code)?.parent_code;
      const seen = new Set();
      while (parent && !seen.has(parent)) {
        seen.add(parent);
        visibleHeadingCodes.add(parent);
        parent = accByCode.get(parent)?.parent_code;
      }
    }
    if (q && !onlyUsed) {
      for (const acc of snapshot.accounts) {
        if (
          acc.is_heading &&
          (acc.code.toLowerCase().includes(q) || acc.name.toLowerCase().includes(q))
        ) {
          visibleHeadingCodes.add(acc.code);
        }
      }
    }
  }

  // The button is for the keyboard and screen readers: its click, also from Enter and Space,
  // bubbles to the row.
  const addRow = (tr, open) => {
    tr.addEventListener("click", () => {
      tr.querySelector(".account-open").focus({ preventScroll: true });
      open();
    });
    tr.addEventListener("keydown", (ev) => {
      if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
        const next = ev.key === "ArrowDown" ? tr.nextElementSibling : tr.previousElementSibling;
        if (next) {
          ev.preventDefault();
          next.querySelector(".account-open").focus();
        }
      }
    });
    tbody.appendChild(tr);
    renderedCount += 1;
  };

  let renderedCount = 0;
  for (const acc of snapshot.accounts) {
    const inactiveBadge = acc.is_active ? "" : ' <span class="badge-light">Ei käytössä</span>';
    if (acc.is_heading) {
      if (filtering && !visibleHeadingCodes.has(acc.code)) continue;
      const tr = document.createElement("tr");
      tr.className = "heading-row";
      if (!acc.is_active) tr.classList.add("is-inactive");
      tr.dataset.code = acc.code;
      tr.title = "Muokkaa otsikkoa";
      tr.innerHTML = `
        <td><button type="button" class="account-open" aria-haspopup="dialog" aria-label="${escapeHtml(`Muokkaa otsikkoa ${acc.code} ${acc.name}`)}"><code>${escapeHtml(acc.code)}</code></button></td>
        <td>${escapeHtml(acc.name)}${inactiveBadge}</td>
        <td class="col-acc-meta">Otsikko</td>
        <td class="col-acc-meta">—</td>
        <td class="num">—</td>
        <td class="num money-lead">—</td>
      `;
      addRow(tr, () => openAccountDialog(acc));
      continue;
    }

    if (!matchingPostableCodes.has(acc.code)) continue;
    const summary = summaries[acc.code];
    const count = summary ? summary.entry_count : 0;
    const balance = summary ? summary.balance : "0.00";
    const isSelected = selectedAccountCode === acc.code;
    const isNeg = String(balance).startsWith("-");

    const tr = document.createElement("tr");
    tr.className = "account-row";
    if (count > 0) tr.classList.add("has-activity");
    if (!acc.is_active) tr.classList.add("is-inactive");
    if (isSelected) tr.classList.add("selected");
    tr.dataset.code = acc.code;
    tr.title = "Näytä tilin kirjaukset";
    tr.innerHTML = `
      <td><button type="button" class="account-open" aria-label="${escapeHtml(`${acc.code} ${acc.name}`)}"${isSelected ? ' aria-current="true"' : ""}><code>${escapeHtml(acc.code)}</code></button></td>
      <td>${escapeHtml(acc.name)}${inactiveBadge}</td>
      <td class="col-acc-meta">${escapeHtml(accountTypeLabelFi(acc.account_type))}</td>
      <td class="col-acc-meta">${escapeHtml(acc.default_vat_code || "—")}</td>
      <td class="num">${count > 0 ? `<span class="count-pill">${count}</span>` : '<span class="count-zero">0</span>'}</td>
      <td class="num money-lead${isNeg ? " val-negative" : ""}">${count > 0 ? escapeHtml(formatDecimalFi(balance)) : '<span class="count-zero">0,00</span>'}</td>
    `;
    addRow(tr, () => selectAccount(acc.code));
  }

  if (!renderedCount) {
    const msg = onlyUsed && !q
      ? "Ei käytettyjä tilejä tällä tilikaudella."
      : "Ei hakua vastaavia tilejä.";
    tbody.innerHTML = `<tr><td colspan="6" class="muted" style="padding: 14px 6px;">${escapeHtml(msg)}</td></tr>`;
  }
  if (focusedCode) accountRow(focusedCode)?.querySelector(".account-open").focus({ preventScroll: true });
}

function compareVouchersForJournal(a, b, sortMode) {
  switch (sortMode) {
    case "number-asc":
      return (
        a.series_code.localeCompare(b.series_code) ||
        a.voucher_number - b.voucher_number ||
        a.entry_date.localeCompare(b.entry_date)
      );
    case "number-desc":
      return (
        a.series_code.localeCompare(b.series_code) ||
        b.voucher_number - a.voucher_number ||
        b.entry_date.localeCompare(a.entry_date)
      );
    case "date-asc":
      return (
        a.entry_date.localeCompare(b.entry_date) ||
        a.series_code.localeCompare(b.series_code) ||
        a.voucher_number - b.voucher_number
      );
    case "date-desc":
    default:
      return (
        b.entry_date.localeCompare(a.entry_date) ||
        b.series_code.localeCompare(a.series_code) ||
        b.voucher_number - a.voucher_number
      );
  }
}

function renderJournal() {
  if (!snapshot) return;
  const q = $("journal-filter").value.trim().toLowerCase();
  const seriesSel = $("journal-series-filter");
  const sortSel = $("journal-sort");
  const summaryEl = $("journal-summary");
  const list = $("journal-list");
  list.innerHTML = "";
  const accMap = new Map(snapshot.accounts.map((a) => [a.code, a.name]));

  // Populate series filter with live counts while preserving selection
  const seriesCounts = new Map();
  for (const v of snapshot.vouchers) {
    seriesCounts.set(v.series_code, (seriesCounts.get(v.series_code) || 0) + 1);
  }
  const seriesNames = new Map((snapshot.voucher_series || []).map((s) => [s.code, s.name]));
  const prevSeries = seriesSel ? seriesSel.value : "";
  if (seriesSel) {
    const codes = Array.from(seriesCounts.keys()).sort();
    seriesSel.innerHTML =
      `<option value="">Kaikki sarjat (${snapshot.vouchers.length})</option>` +
      codes
        .map((c) => {
          const nm = seriesNames.get(c);
          const label = nm ? `${c} — ${nm} (${seriesCounts.get(c)})` : `${c} (${seriesCounts.get(c)})`;
          return `<option value="${escapeHtml(c)}">${escapeHtml(label)}</option>`;
        })
        .join("");
    if (prevSeries && seriesCounts.has(prevSeries)) {
      seriesSel.value = prevSeries;
    } else {
      seriesSel.value = "";
    }
  }
  const selectedSeries = seriesSel ? seriesSel.value : "";
  const sortMode = sortSel ? sortSel.value : "number-desc";

  const filtered = snapshot.vouchers.filter((v) => {
    if (selectedSeries && v.series_code !== selectedSeries) return false;
    if (!q) return true;
    const code = `${v.series_code}-${String(v.voucher_number).padStart(4, "0")}`.toLowerCase();
    const ref = (v.reference || "").toLowerCase();
    const dateFi = formatDateFi(v.entry_date).toLowerCase();
    const lineMatch = v.lines.some((l) => l.account_code.toLowerCase().includes(q));
    return (
      code.includes(q) ||
      v.id.toLowerCase().includes(q) ||
      v.description.toLowerCase().includes(q) ||
      ref.includes(q) ||
      v.entry_date.toLowerCase().includes(q) ||
      dateFi.includes(q) ||
      lineMatch
    );
  });

  if (summaryEl) {
    const total = snapshot.vouchers.length;
    const seriesParts = Array.from(seriesCounts.entries())
      .sort((a, b) => a[0].localeCompare(b[0]))
      .map(([c, n]) => `${c}: ${n}`);
    const breakdown = seriesParts.length ? ` · ${seriesParts.join(", ")}` : "";
    if (filtered.length !== total) {
      summaryEl.textContent = `Näytetään ${filtered.length} / ${total} tositetta${breakdown}`;
    } else {
      summaryEl.textContent = `${total} tositetta${breakdown}`;
    }
  }

  if (!filtered.length) {
    list.innerHTML = '<div class="card muted">Ei kirjattuja tositteita.</div>';
    return;
  }

  const ordered = filtered.slice().sort((a, b) => compareVouchersForJournal(a, b, sortMode));
  const table = document.createElement("table");
  table.className = "ledger journal-ledger";
  const shownLines = filtered.flatMap((v) => v.lines);
  table.innerHTML =
    LEDGER_COLS_HTML +
    ledgerHeadHtml("Tosite") +
    ledgerTotalRowHtml(
      `Yhteensä (${filtered.length} ${filtered.length === 1 ? "tosite" : "tositetta"})`,
      sumLineSide(shownLines, "debit"),
      sumLineSide(shownLines, "credit")
    );
  const tfoot = table.querySelector("tfoot");
  for (const v of ordered) {
    const num = `${v.series_code}-${String(v.voucher_number).padStart(4, "0")}`;
    const card = document.createElement("tbody");
    card.className = "journal-entry";
    const receipts = (snapshot.voucher_receipts && snapshot.voucher_receipts[v.id]) || [];
    const receiptsHtml = receipts.length
      ? `<div class="voucher-receipts">
          <div class="voucher-receipts-title">Liitetyt kuitit (${receipts.length})</div>
          ${receipts
            .map(
              (r, idx) => `<div class="receipt-row">
                <div class="receipt-row-info">
                  <span class="receipt-kind">${escapeHtml(receiptKindLabel(r.mime_type))}</span>
                  <strong>${escapeHtml(r.filename)}</strong>
                  <span class="muted" style="margin:0;">${formatByteSize(r.byte_size)}</span>
                </div>
                <div class="btn-group">
                  <button type="button" class="btn btn-ghost btn-sm btn-preview-receipt" data-ridx="${idx}">Esikatsele</button>
                  <button type="button" class="btn btn-ghost btn-sm btn-export-receipt" data-ridx="${idx}">Tallenna…</button>
                </div>
              </div>`
            )
            .join("")}
        </div>`
      : "";
    card.innerHTML = `
      <tr class="ledger-entry">
        <th scope="rowgroup">
          <div class="voucher-title">
            <span class="voucher-num">${escapeHtml(num)}</span>
            <span>${escapeHtml(formatDateFi(v.entry_date))}</span>
            <span class="voucher-desc">${escapeHtml(v.description)}</span>
            ${v.reference ? `<span class="voucher-ref">Viite: ${escapeHtml(v.reference)}</span>` : ""}
          </div>
          <div class="voucher-tools">
            <div class="voucher-id-row">
              <span class="voucher-id-label">Tosite-ID:</span>
              <code class="voucher-id" title="Tietokannan yksilöllinen pääavain (vouchers.id)">${escapeHtml(v.id)}</code>
              <button type="button" class="btn-copy-id" data-id="${escapeHtml(v.id)}" title="Kopioi tosite-ID leikepöydälle">Kopioi</button>
            </div>
            <div class="btn-group">
              <button type="button" class="btn btn-ghost btn-sm btn-export-voucher-pdf" data-id="${escapeHtml(v.id)}" data-num="${escapeHtml(num)}">Vie PDF</button>
              <button type="button" class="btn btn-ghost btn-sm btn-attach-receipt" data-id="${escapeHtml(v.id)}">Liitä kuitti</button>
              <button type="button" class="btn btn-ghost btn-sm btn-reverse" title="Luo korjaustosite">Korjaa</button>
            </div>
          </div>
        </th>
        <td></td><td class="money-lead"></td><td class="money"></td>
      </tr>
      ${ledgerLineRowsHtml(v.lines, accMap)}
      ${receiptsHtml ? `<tr class="ledger-receipts"><td>${receiptsHtml}</td><td></td><td class="money-lead"></td><td class="money"></td></tr>` : ""}
    `;
    card.querySelector(".btn-copy-id").addEventListener("click", async (ev) => {
      const id = ev.currentTarget.dataset.id;
      try {
        await navigator.clipboard.writeText(id);
        showToast("Tosite-ID kopioitu leikepöydälle.");
      } catch {
        showToast(`Tosite-ID: ${id}`);
      }
    });
    card.querySelectorAll(".btn-preview-receipt").forEach((btn) => {
      btn.addEventListener("click", () => {
        const meta = receipts[Number(btn.dataset.ridx)];
        if (meta) openReceiptPreview(meta.id);
      });
    });
    card.querySelectorAll(".btn-export-receipt").forEach((btn) => {
      btn.addEventListener("click", () => {
        const meta = receipts[Number(btn.dataset.ridx)];
        if (meta) exportReceipt(meta);
      });
    });
    card.querySelector(".btn-export-voucher-pdf").addEventListener("click", async (ev) => {
      const id = ev.currentTarget.dataset.id;
      const vnum = ev.currentTarget.dataset.num;
      try {
        const out = await invoke("pick_save_file", {
          title: `Vie tosite ${vnum} PDF-tiedostoksi`,
          defaultName: `tosite-${vnum}.pdf`,
          filterName: "PDF-tiedosto",
          extensions: ["pdf"],
        });
        if (!out) return;
        const outputPath = out.endsWith(".pdf") ? out : `${out}.pdf`;
        const res = await invoke("export_voucher_pdf", { voucherId: id, outputPath });
        showToast(`Tosite ${vnum} tallennettu PDF:nä (${formatByteSize(res.byte_size)}).`);
      } catch (err) {
        showToast(String(err), true);
      }
    });
    card.querySelector(".btn-attach-receipt").addEventListener("click", async (ev) => {
      const id = ev.currentTarget.dataset.id;
      const ledgerPath = snapshot.file_path;
      try {
        const picked = await invoke("pick_open_file", {
          title: "Valitse liitettävä kuitti (PDF / JPEG / PNG)",
          filterName: "Kuitit",
          extensions: ["pdf", "jpg", "jpeg", "png"],
        });
        if (!picked) return;
        const meta = await invoke("attach_receipt_file", { ledgerPath, voucherId: id, filePath: picked });
        showToast(`Kuitti '${meta.filename}' liitetty.`);
        await showChangedLedger(ledgerPath);
      } catch (err) {
        showToast(String(err), true);
      }
    });
    card.querySelector(".btn-reverse").addEventListener("click", () => openReverseVoucherDialog(v, num));
    table.insertBefore(card, tfoot);
  }
  list.appendChild(table);
}

let pendingReversal = null;

async function openReverseVoucherDialog(v, num) {
  // The ledger the user confirms the reversal in; another one can be opened from the OS meanwhile.
  const reversal = { voucherId: v.id, ledgerPath: snapshot.file_path };
  pendingReversal = reversal;
  $("reverse-title").textContent = `Korjaa tosite ${num}`;
  $("reverse-voucher").textContent = `${num} · ${formatDateFi(v.entry_date)} · ${v.description}`;
  setDateInputIso($("reverse-date"), "");
  showReversalInvoiceNote([]);
  showReversalDateNote("");
  showReversalError("");
  // Booking is possible once there is a date for it.
  setReversalBusy(true);
  $("reverse-cancel").disabled = false;
  $("reverse-voucher-dialog").showModal();
  try {
    const { date, reason, invoices } = await invoke("suggest_reversal_date", { voucherId: v.id });
    if (pendingReversal !== reversal) return;
    showReversalInvoiceNote(invoices);
    if (!date) {
      showReversalDateNote(`${reason} Myöhempää avointa päivää ei ole. Aloita ensin uusi tilikausi yläpalkin valikosta (Uusi tilikausi…).`);
      return;
    }
    if (reason) showReversalDateNote(`${reason} Ehdotettu päivä on seuraava avoin päivä.`);
    setDateInputIso($("reverse-date"), date);
    setReversalBusy(false);
  } catch (err) {
    if (pendingReversal === reversal) showReversalError(String(err));
  }
}

/// Reversing the payment of an invoice opens the invoice, and reversing that makes it paid again.
function showReversalInvoiceNote(invoices) {
  const note = $("reverse-invoice-note");
  note.textContent = invoices
    .map(({ invoice_number: number, status }) =>
      status === "issued"
        ? `Tosite on laskun #${number} maksu. Korjauksen jälkeen lasku on taas avoinna.`
        : `Korjaus palauttaa laskun #${number} maksun. Sen jälkeen lasku on taas maksettu.`
    )
    .join(" ");
  note.classList.toggle("hidden", !invoices.length);
}

/// The same for a draft that reverses a payment, shown before it is approved.
function draftInvoiceNote(invoices) {
  return (invoices || [])
    .map(({ invoice_number: number, status }) =>
      status === "issued"
        ? `Luonnos peruu laskun #${number} maksun. Hyväksymisen jälkeen lasku on taas avoinna.`
        : `Luonnos palauttaa laskun #${number} maksun. Hyväksymisen jälkeen lasku on taas maksettu.`
    )
    .join(" ");
}

// What an approved voucher did to invoices, for a toast
function invoiceChangesNote(changes) {
  return (changes || [])
    .map(({ invoice_number: number, status }) =>
      status === "issued" ? ` Lasku #${number} on taas avoinna.` : ` Lasku #${number} on taas maksettu.`
    )
    .join("");
}

function showReversalDateNote(message) {
  $("reverse-date-note").textContent = message;
  $("reverse-date-note").classList.toggle("hidden", !message);
}

// Shown in the dialog, because the toast is behind it.
function showReversalError(message) {
  $("reverse-error").textContent = message;
  $("reverse-error").classList.toggle("hidden", !message);
}

function setReversalBusy(busy) {
  const date = $("reverse-date");
  const calendar = date.closest(".fi-date-wrap")?.querySelector(".fi-date-btn");
  for (const el of [date, calendar, $("reverse-submit"), $("reverse-cancel")]) {
    if (el) el.disabled = busy;
  }
  if (busy) closeFiDatePicker();
}

$("reverse-cancel").addEventListener("click", () => $("reverse-voucher-dialog").close());
// Esc must not close the dialog while the voucher is being booked.
$("reverse-voucher-dialog").addEventListener("cancel", (e) => {
  if ($("reverse-cancel").disabled) e.preventDefault();
});
$("reverse-voucher-dialog").addEventListener("close", (e) => {
  // The event comes a moment after closing. If the dialog is open, it is already another reversal's.
  if (e.currentTarget.open) return;
  pendingReversal = null;
  closeFiDatePicker();
});
$("reverse-voucher-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  if (!pendingReversal || $("reverse-submit").disabled) return;
  showReversalError("");
  let reversalDate;
  try {
    reversalDate = requireDateInputIso($("reverse-date"), "korjaustositteen päivä");
  } catch (err) {
    showReversalError(err.message);
    return;
  }
  setReversalBusy(true);
  const reversal = pendingReversal;
  let rev = null;
  let error = null;
  try {
    rev = await invoke("reverse_voucher", {
      ledgerPath: reversal.ledgerPath,
      voucherId: reversal.voucherId,
      reversalDate,
      customDescription: null,
    });
  } catch (err) {
    error = err;
  }
  // Opening another ledger closes the dialog, and it may already be open for another voucher.
  const ownsDialog = pendingReversal === reversal && $("reverse-voucher-dialog").open;
  if (ownsDialog) setReversalBusy(false);
  const sameLedger = () => snapshot.file_path === reversal.ledgerPath;
  const inLedger = sameLedger() ? "" : ` (${fileBasename(reversal.ledgerPath)})`;
  if (!rev) {
    if (ownsDialog) showReversalError(String(error));
    else showToast(`Korjaustositetta ei kirjattu${inLedger}: ${error}`, true);
    return;
  }
  if (ownsDialog) $("reverse-voucher-dialog").close();
  const num = `${rev.series_code}-${String(rev.voucher_number).padStart(4, "0")}`;
  // The journal shows one fiscal year, so say where to find a voucher booked to another one.
  const otherYear =
    sameLedger() &&
    rev.fiscal_year_id !== snapshot.active_fiscal_year_id &&
    snapshot.fiscal_years.find((f) => f.id === rev.fiscal_year_id);
  const booked = `Korjaustosite ${num} luotu${otherYear ? ` tilikaudelle ${otherYear.name}` : ""}${inLedger}.`;
  showToast(booked);
  if (!sameLedger()) return;
  try {
    const fresh = await invoke("get_ledger_snapshot");
    if (sameLedger() && fresh.file_path === reversal.ledgerPath) applySnapshot(fresh, { preserveEntryForm: true });
  } catch (err) {
    if (sameLedger()) showToast(`${booked} Näkymää ei voitu päivittää: ${err}`, true);
  }
});

function fillEntryLines(lines) {
  $("v-lines-body").innerHTML = "";
  for (const l of lines) {
    const amount = (l.amount || "").replace(".", ",");
    addEntryLine({
      account: l.account_code,
      debit: l.side === "debit" ? amount : "",
      credit: l.side === "credit" ? amount : "",
      vat: l.vat_code || "",
      vatRate: l.vat_rate,
      vatAmount: l.vat_amount,
      desc: l.description || "",
    });
  }
  while ($("v-lines-body").children.length < 2) {
    addEntryLine();
  }
  recalcBalance();
}

function loadDraftIntoEntryForm(item) {
  const d = item.draft;
  entryFormId += 1;
  editingDraftId = d.id;
  editingDraftSource = d.source || "desktop";
  editingDraftNotes = d.notes || null;
  editingDraftCorrects = d.corrects_voucher_id || null;
  editingDraftVersion = d.updated_at;
  unfinishedSuggestion = null;
  pendingReceiptPaths = [];
  renderPendingReceipts();

  $("v-series").value = d.series_code;
  setDateInputIso($("v-date"), d.entry_date);
  $("v-desc").value = d.description;
  $("v-ref").value = d.reference || "";

  // A phone receipt without lines starts from the lines Rust suggests for its total.
  const suggested = d.lines.length ? [] : item.suggested_lines;
  fillEntryLines(d.lines.length ? d.lines : suggested);
  if (suggested.some((l) => !l.account_code || !l.amount)) {
    unfinishedSuggestion = entryRowsState();
  }

  const banner = $("editing-draft-banner");
  const label = $("editing-draft-label");
  if (label) {
    const srcText = d.source ? ` (${d.source.toUpperCase()})` : "";
    label.textContent = `Muokataan luonnosta: ${d.description}${srcText}`;
  }
  // The notes hold the receipt's total and what the sender wrote.
  const notes = $("editing-draft-notes");
  notes.textContent = d.notes || "";
  notes.classList.toggle("hidden", !d.notes);
  if (banner) banner.classList.remove("hidden");
  const saveBtn = $("btn-save-draft");
  if (saveBtn) saveBtn.textContent = "Päivitä luonnos";
  // An earlier voucher is a better guess than the model.
  draftNeedsModel = d.source === "mobile" && !d.lines.length && !suggested.some((l) => l.account_code);
  updateDraftSuggestButton();
  refreshModelStatus();

  switchView("entry");
  if (suggested.length) {
    $("v-lines-body").querySelector(".line-account").focus();
  }
}

// ---------------------------------------------------------------------------
// The language model on this computer
// ---------------------------------------------------------------------------

let modelStatus = null;
let modelTimer = null;
let modelSuggesting = false;

const formatSize = (bytes) => (
  bytes < 1e8 ? `${Math.ceil(bytes / 1e6)} Mt` : `${(bytes / 1e9).toFixed(1).replace(".", ",")} Gt`
);

async function refreshModelStatus() {
  clearTimeout(modelTimer);
  try {
    modelStatus = await invoke("get_model_status");
  } catch (err) {
    // Only suggestions are lost, so nothing needs to be said unless the model is in use.
    console.warn("model status", err);
    return;
  }
  renderModelCard();
  updateCsvSuggestButton();
  updateDraftSuggestButton();
  if (modelStatus.is_downloading) modelTimer = setTimeout(refreshModelStatus, 1000);
}

function renderModelCard() {
  const s = modelStatus;
  $("model-card").classList.toggle("hidden", !s.is_available);
  if (!s.is_available) return;
  $("model-choice").classList.toggle("hidden", s.models.length < 2 || Boolean(s.unsuitable_reason));
  for (const radio of document.querySelectorAll('#model-choice input')) {
    radio.checked = radio.value === s.model;
    radio.disabled = s.is_downloading;
  }
  $("model-terms").classList.toggle("hidden", s.model !== "small" || Boolean(s.unsuitable_reason));
  const canDownload = !s.is_downloading && !s.unsuitable_reason && !s.reads_photos;
  const left = formatSize(s.bytes - s.downloaded_bytes);
  const progress = $("model-progress");
  progress.classList.toggle("hidden", !s.is_downloading);
  progress.max = s.bytes;
  progress.value = s.downloaded_bytes;
  let text = s.unsuitable_reason;
  if (s.is_downloading) text = `Ladataan ${formatSize(s.downloaded_bytes)} / ${formatSize(s.bytes)}. Voit jatkaa työtä.`;
  else if (!text && s.reads_photos) text = "Käytössä. Myös kuittien kuvat luetaan.";
  else if (!text && s.is_installed) {
    text = `Käytössä. Lataa vielä kuvien luku (${left}), niin myyjä luetaan kuitin kuvasta.`;
  } else if (!text && s.has_old_model) {
    text = `Kirjassa on uusi malli, joka ehdottaa tilejä tarkemmin. Lataa se (${left}), niin ehdotukset toimivat taas. Vanha malli poistetaan samalla.`;
  } else if (!text) {
    text = `Ei ladattu. Ladattavaa on ${left} osoitteesta huggingface.co.`;
  }
  // The same text again would be read aloud again.
  if ($("model-status").textContent !== text) $("model-status").textContent = text;
  const hadFocus = $("model-card").contains(document.activeElement);
  const download = $("btn-model-download");
  const verb = s.is_partly_downloaded ? "Jatka latausta" : s.is_installed ? "Lataa kuvien luku" : "Lataa malli";
  download.textContent = `${verb} (${left})`;
  download.classList.toggle("hidden", !canDownload);
  $("btn-model-cancel").classList.toggle("hidden", !s.is_downloading);
  $("btn-model-delete").classList.toggle("hidden", s.is_downloading || !s.has_files);
  // The button that was pressed is now hidden.
  if (hadFocus && document.activeElement.classList.contains("hidden")) {
    $("model-card").querySelector(".btn:not(.hidden)")?.focus();
  }
}

$("btn-model-download").addEventListener("click", async () => {
  if (modelStatus.is_downloading) return;
  modelStatus.is_downloading = true;
  renderModelCard();
  const done = invoke("download_model");
  modelTimer = setTimeout(refreshModelStatus, 1000);
  try {
    await done;
    showToast("Lataus on valmis.");
  } catch (err) {
    showToast(String(err), true);
  }
  await refreshModelStatus();
});

$("model-choice").addEventListener("change", async (e) => {
  try {
    await invoke("choose_model", { model: e.target.value });
  } catch (err) {
    showToast(String(err), true);
  }
  await refreshModelStatus();
});

$("btn-model-terms").addEventListener("click", async () => {
  try {
    await invoke("open_gemma_terms");
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-model-cancel").addEventListener("click", async () => {
  try {
    await invoke("cancel_model_download");
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-model-delete").addEventListener("click", async () => {
  const ok = await invoke("ask_confirm", {
    title: "Poista kielimalli",
    message: "Poistetaanko valitun kielimallin tiedostot tietokoneelta? Kirjanpitoon poisto ei vaikuta.",
    confirmLabel: "Poista",
  });
  if (!ok) return;
  try {
    await invoke("delete_model");
    showToast("Kielimalli poistettiin.");
  } catch (err) {
    showToast(String(err), true);
  }
  await refreshModelStatus();
});

function modelIsReady() {
  return Boolean(modelStatus && modelStatus.is_available && modelStatus.is_installed && !modelStatus.unsuitable_reason);
}

// Purchases on a statement that nothing chose an account for
function csvRowsForModel() {
  return csvEventRows().filter((tr) => {
    const target = tr.querySelector(".csv-ev-target").value.trim();
    return (
      tr.dataset.direction === "DBIT" &&
      !tr.customLines && !tr.editorRow && !tr.linesPending &&
      // Its cost would be booked twice.
      !tr.event.may_pay_booked_invoice &&
      !tr.matchedPayroll && !tr.matchedInvoice && !tr.event.match_note &&
      // VAT that the user typed is kept
      !csvFieldIsChanged(tr, ".csv-ev-vat") && !csvFieldIsChanged(tr, ".csv-ev-vat-acct") &&
      (!target || target === UNCLASSIFIED_ACCOUNT)
    );
  });
}

function updateCsvSuggestButton() {
  const button = $("btn-csv-suggest");
  // While it works it stays, also for stopping it.
  button.classList.toggle("hidden", !modelSuggesting && !(modelIsReady() && csvRowsForModel().length));
}

let stopModelSuggestions = false;

$("btn-csv-suggest").addEventListener("click", async () => {
  const button = $("btn-csv-suggest");
  if (modelSuggesting) {
    stopModelSuggestions = true;
    // The model finishes the answer it is working on. The button isn't disabled, to keep its focus.
    button.textContent = "Keskeytetään…";
    return;
  }
  const rows = csvRowsForModel();
  const ledgerPath = snapshot.file_path;
  let found = 0;
  let edited = 0;
  modelSuggesting = true;
  stopModelSuggestions = false;
  $("csv-sentti").classList.remove("hidden");
  const state = (tr) => JSON.stringify([...tr.querySelectorAll("input")].map((el) => el.value));
  const canFill = (tr) => tr.isConnected && csvRowsForModel().includes(tr);
  try {
    for (const [i, tr] of rows.entries()) {
      if (stopModelSuggestions || statementBooking) break;
      button.textContent = `Keskeytä (${i + 1}/${rows.length})`;
      // Removed or edited meanwhile, or another statement was opened
      if (!canFill(tr)) continue;
      const asked = state(tr);
      const entryDate = parseFiDateToIso(tr.querySelector(".csv-ev-date").value);
      const text = tr.querySelector(".csv-ev-desc").value.trim();
      if (!entryDate || !text) continue;
      tr.classList.add("model-working");
      let account;
      try {
        account = await invoke("suggest_purchase_account", { ledgerPath, text, entryDate });
      } finally {
        tr.classList.remove("model-working");
      }
      if (stopModelSuggestions) break;
      if (!account) continue;
      if (statementBooking || !canFill(tr) || state(tr) !== asked) {
        edited += 1;
        continue;
      }
      if (snapshot.file_path !== ledgerPath) break;
      applyModelAccount(tr, account);
      found += 1;
    }
    if (found) showToast(`Malli ehdotti tiliä ${found}/${rows.length} ostolle. Tarkista ehdotukset.`);
    else if (stopModelSuggestions) showToast("Ehdottaminen keskeytettiin.");
    else if (edited) showToast("Muokkasit tapahtumia sillä välin, joten ehdotuksia ei käytetty.");
    else showToast("Malli ei ollut varma yhdestäkään tilistä. Valitse tilit itse.");
  } catch (err) {
    showToast(String(err), true);
  } finally {
    modelSuggesting = false;
    $("csv-sentti").classList.add("hidden");
    button.textContent = "Ehdota puuttuvat tilit";
    const hadFocus = document.activeElement === button;
    updateCsvSuggestButton();
    if (hadFocus && button.classList.contains("hidden")) $("btn-csv-commit").focus();
  }
});

function applyModelAccount(tr, account) {
  tr.vatCode = account.vat_code;
  // The VAT account first: a VAT rate without one gets the default account.
  const values = [
    [".csv-ev-vat-acct", account.vat_account || ""],
    [".csv-ev-vat", account.vat_rate.replace(".", ",")],
    [".csv-ev-target", account.account_code],
  ];
  for (const [sel, value] of values) {
    const field = tr.querySelector(sel);
    field.value = value;
    // What an edit is compared with, see csvFollowsHistory
    field.defaultValue = value;
  }
  const source = tr.querySelector(".csv-ev-source");
  source.defaultValue = source.value;
  if (!tr.isFromModel) {
    tr.isFromModel = true;
    // The user cleared the account of the earlier voucher.
    tr.querySelector(".csv-history-pill")?.remove();
    const pill = document.createElement("span");
    pill.className = "inv-badge inv-badge-draft csv-history-pill";
    pill.title = "Kielimalli ehdotti tiliä ja ALV:tä. Tarkista ne.";
    pill.textContent = "Mallin ehdotus";
    tr.querySelector(".csv-tx-label").before(pill);
    watchCsvHistoryPill(tr);
  }
  for (const [sel] of values) tr.querySelector(sel).dispatchEvent(new Event("change", { bubbles: true }));
}

let draftSuggesting = false;
// The entry form that the suggestion is for, see `entryFormId`.
let draftSuggestingForm = null;

function updateDraftSuggestButton() {
  const button = $("btn-draft-suggest");
  // Another draft can be opened while the model works. It waits for its turn.
  const isWorkingHere = draftSuggesting && draftSuggestingForm === entryFormId;
  const isShown = editingDraftId && draftNeedsModel && modelIsReady() && !isWorkingHere;
  button.classList.toggle("hidden", !isShown);
  button.disabled = draftSuggesting;
  button.textContent = draftSuggesting ? "Sentti miettii toista kuittia…" : "Ehdota tiliöintiä";
  $("draft-sentti").classList.toggle("hidden", !isWorkingHere);
}

$("btn-draft-suggest").addEventListener("click", async () => {
  const button = $("btn-draft-suggest");
  if (draftSuggesting) return;
  const form = currentEntryForm();
  const rowsBefore = entryRowsState();
  const description = $("v-desc").value;
  const date = $("v-date").value;
  const entryDate = parseFiDateToIso(date);
  if (!entryDate) return showToast("Tarkista päivämäärä ensin.", true);
  // Sentti takes the place of the button, and its focus, so that a screen reader tells it too.
  const sentti = $("draft-sentti");
  draftSuggesting = true;
  draftSuggestingForm = form.id;
  updateDraftSuggestButton();
  sentti.focus();
  try {
    const res = await invoke("suggest_receipt_lines", {
      ledgerPath: form.ledgerPath, draftId: editingDraftId, description, entryDate,
    });
    const now = currentEntryForm();
    if (now.id !== form.id || now.ledgerPath !== form.ledgerPath || !editingDraftId) return;
    if (entryRowsState() !== rowsBefore || $("v-desc").value !== description || $("v-date").value !== date) {
      return showToast("Muokkasit luonnosta sillä välin, joten ehdotusta ei käytetty.", true);
    }
    if (res.description) $("v-desc").value = res.description;
    if (res.description || res.lines.length) addModelNote(res);
    if (!res.lines.length) {
      const start = res.description ? "Selite luettiin kuvasta, mutta malli" : "Malli";
      return showToast(`${start} ei ollut varma tilistä. Valitse se itse.`);
    }
    fillEntryLines(res.lines);
    draftNeedsModel = false;
    const empty = [...$("v-lines-body").querySelectorAll(".line-account")].find((el) => !el.value);
    (empty || $("v-lines-body").querySelector(".line-account")).focus();
    showToast(res.chosen_account ? "Malli ehdotti tiliöintiä. Tarkista se." : "Tiliöinti ehdotettu aiemman tositteen perusteella. Tarkista se.");
  } catch (err) {
    // An error about a draft that is no longer open would seem to be about the one that is.
    if (form.id === entryFormId) showToast(String(err), true);
  } finally {
    const hadFocus = document.activeElement === sentti;
    draftSuggesting = false;
    updateDraftSuggestButton();
    if (hadFocus) (button.classList.contains("hidden") ? $("v-desc") : button).focus();
  }
});

// Saved with the draft, so whoever approves it also knows where the suggestion came from.
function addModelNote({ description, chosen_account }) {
  const parts = [];
  if (description) parts.push("selite luettiin kuvasta tekstintunnistuksella");
  if (chosen_account) parts.push(`kielimalli ehdotti tiliä ${chosen_account}`);
  if (!parts.length) return;
  const text = parts.join(", ja ");
  const note = `${text[0].toUpperCase()}${text.slice(1)}. Tarkista ennen hyväksymistä.`;
  const others = (editingDraftNotes || "").split("\n").filter((l) => l && l !== note);
  editingDraftNotes = [...others, note].join("\n");
  $("editing-draft-notes").textContent = editingDraftNotes;
  $("editing-draft-notes").classList.remove("hidden");
}

// Empties the entry form too: without its draft, the content would be booked as a new voucher.
function cancelDraftEdit() {
  clearDraftEditingState();
  $("v-desc").value = "";
  $("v-ref").value = "";
  pendingReceiptPaths = [];
  renderPendingReceipts();
  resetEntryLines();
}

// Quotes a name in a question on one line of reasonable length. It may come from a phone or an
// MCP client.
function quoteBriefly(text) {
  const chars = [...text.replace(/\s+/g, " ").trim()];
  return `'${chars.length > 80 ? `${chars.slice(0, 80).join("")}…` : chars.join("")}'`;
}

function draftTitle(d) {
  return `${quoteBriefly(d.description)} (${formatDateFi(d.entry_date)})`;
}

function deleteDraftQuestion(d, receiptCount) {
  const lost = [];
  if (receiptCount) lost.push(receiptCount === 1 ? "1 kuitti" : `${receiptCount} kuittia`);
  if (d.notes) lost.push("huomio / perustelu");
  const parts = [`Poistetaanko luonnos ${draftTitle(d)}? Toimintoa ei voi perua.`];
  if (lost.length) parts.push(`Samalla poistetaan: ${lost.join(" ja ")}.`);
  const isOfInvoice = (snapshot.invoices || []).some((i) => i.staged_voucher_id === d.id);
  if (isOfInvoice || d.source === "invoice") {
    parts.push(
      "Luonnos kirjaa viimeistellyn laskun tai hyvityslaskun, eikä kirja tee sitä uudelleen. Jos poistat sen, laskun myynti kirjataan vasta maksun yhteydessä. Hyvitys kirjataan vain, jos laskun maksu on vielä kirjaamatta."
    );
  }
  if (editingDraftId === d.id) parts.push("Luonnos on auki Tositesyötössä (F2). Myös lomake tyhjennetään.");
  return parts.join("\n\n");
}

function renderDrafts() {
  const badge = $("drafts-badge");
  const list = $("drafts-list");
  const commitAllBtn = $("btn-commit-all-drafts");
  if (!list) return;

  const items = (snapshot && snapshot.staged_vouchers) || [];
  if (badge) {
    badge.textContent = String(items.length);
    badge.classList.toggle("hidden", items.length === 0);
  }

  const readyCount = items.filter((it) => !it.validation_error).length;
  if (commitAllBtn) {
    commitAllBtn.disabled = readyCount === 0;
    commitAllBtn.textContent =
      readyCount > 0 ? `Hyväksy kaikki valmiit (${readyCount})` : "Hyväksy kaikki valmiit";
  }

  list.innerHTML = "";
  if (!snapshot) {
    list.innerHTML = '<div class="card muted">Avaa tai luo .kirja-tiedosto tarkastellaksesi tositeluonnoksia.</div>';
    return;
  }
  if (!items.length) {
    list.innerHTML =
      '<div class="card muted">Ei odottavia tositeluonnoksia. Voit tallentaa luonnoksen Tositesyötöstä (F2) tai antaa AI-avustajan ehdottaa kirjauksia MCP:n kautta (Asetukset, F10).</div>';
    return;
  }

  const accMap = new Map(snapshot.accounts.map((a) => [a.code, a.name]));

  for (const item of items) {
    const d = item.draft;
    const isValid = !item.validation_error;
    const receipts =
      (snapshot.staged_voucher_receipts && snapshot.staged_voucher_receipts[d.id]) || [];

    const notesHtml = d.notes
      ? `<div class="draft-notes"><strong>Huomio / perustelu:</strong> ${escapeHtml(d.notes)}</div>`
      : "";

    const invoiceNote = draftInvoiceNote(item.invoice_changes);
    const invoiceNoteHtml = invoiceNote
      ? `<div class="draft-notes draft-invoice-note">${escapeHtml(invoiceNote)}</div>`
      : "";

    const vatWarnings = item.vat_warnings || [];
    const vatWarningsHtml = vatWarnings.length
      ? `<div class="draft-notes draft-vat-warnings"><strong>Tarkista ALV:</strong> ${vatWarnings.map(escapeHtml).join("<br>")}</div>`
      : "";

    const receiptsHtml = receipts.length
      ? `<div class="voucher-receipts">
          <div class="voucher-receipts-title">Luonnoksen kuitit (${receipts.length})</div>
          ${receipts
            .map(
              (r, idx) => `<div class="receipt-row">
                <div class="receipt-row-info">
                  <span class="receipt-kind">${escapeHtml(receiptKindLabel(r.mime_type))}</span>
                  <strong>${escapeHtml(r.filename)}</strong>
                  <span class="muted" style="margin:0;">${formatByteSize(r.byte_size)}</span>
                </div>
                <div class="btn-group">
                  <button type="button" class="btn btn-ghost btn-sm btn-preview-staged-receipt" data-ridx="${idx}">Esikatsele</button>
                  <button type="button" class="btn btn-ghost-danger btn-sm btn-delete-staged-receipt" data-rid="${escapeHtml(r.id)}">Poista</button>
                </div>
              </div>`
            )
            .join("")}
        </div>`
      : "";

    const card = document.createElement("div");
    card.className = "card sheet";
    card.innerHTML = `
      <div class="voucher-card-head">
        <div>
          <span class="voucher-num">${escapeHtml(d.series_code)}</span>
          ${d.source ? `<span class="draft-source-badge">${escapeHtml(d.source)}</span>` : ""}
          <strong>${escapeHtml(d.description)}</strong>
          <span class="muted"> · ${escapeHtml(formatDateFi(d.entry_date))}${d.reference ? ` · Viite: ${escapeHtml(d.reference)}` : ""}</span>
          <div style="margin-top: 6px;">
            <span class="draft-status-pill ${isValid ? "ready" : "invalid"}">
              ${isValid ? `Valmis kirjattavaksi (${item.total_debit.replace(".", ",")} €)` : `Vaatii tarkistuksen: ${escapeHtml(item.validation_error)}`}
            </span>
          </div>
        </div>
        <div class="btn-group draft-card-actions">
          <button type="button" class="btn btn-primary btn-sm btn-commit-draft" ${isValid ? "" : "disabled"}>Hyväksy</button>
          <button type="button" class="btn btn-ghost btn-sm btn-edit-draft">Muokkaa</button>
          <button type="button" class="btn btn-ghost btn-sm btn-attach-staged-receipt">Liitä kuitti</button>
          <button type="button" class="btn btn-ghost-danger btn-sm btn-delete-draft">Poista</button>
        </div>
      </div>
      ${invoiceNoteHtml}
      ${vatWarningsHtml}
      ${notesHtml}
      <div class="narrow-scroll">
        <table class="ledger">
          ${LEDGER_COLS_HTML}
          ${ledgerHeadHtml("Tili")}
          <tbody>${ledgerLineRowsHtml(d.lines, accMap)}</tbody>
          ${ledgerTotalRowHtml("Yhteensä", item.total_debit, item.total_credit)}
        </table>
      </div>
      ${receiptsHtml}
    `;

    card.querySelector(".btn-commit-draft").addEventListener("click", async () => {
      const ledgerPath = snapshot.file_path;
      try {
        if (!(await confirmVatWarnings(vatWarnings))) return;
        const committed = await invoke("commit_staged_voucher", {
          ledgerPath,
          stagedVoucherId: d.id,
          draftVersion: d.updated_at,
        });
        showToast(
          `Luonnos hyväksytty ja kirjattu tositteeksi ${committed.series_code}-${String(committed.voucher_number).padStart(4, "0")}.${invoiceChangesNote(committed.invoice_changes)}`
        );
        await showChangedLedger(ledgerPath);
      } catch (err) {
        showToast(String(err), true);
        // Someone else may have changed the draft: show it as it is now.
        refreshSnapshotIfChanged();
      }
    });

    card.querySelector(".btn-edit-draft").addEventListener("click", () => {
      loadDraftIntoEntryForm(item);
    });

    card.querySelector(".btn-attach-staged-receipt").addEventListener("click", async () => {
      const ledgerPath = snapshot.file_path;
      try {
        const picked = await invoke("pick_open_file", {
          title: "Valitse luonnokseen liitettävä kuitti (PDF / JPEG / PNG)",
          filterName: "Kuitit",
          extensions: ["pdf", "jpg", "jpeg", "png"],
        });
        if (!picked) return;
        const meta = await invoke("attach_staged_receipt_file", {
          ledgerPath,
          stagedVoucherId: d.id,
          filePath: picked,
        });
        updateEditedDraftVersion(d.id, meta.draft_version);
        showToast(`Kuitti '${meta.filename}' liitetty luonnokseen.`);
        await showChangedLedger(ledgerPath);
      } catch (err) {
        showToast(String(err), true);
      }
    });

    card.querySelector(".btn-delete-draft").addEventListener("click", () =>
      confirmAndRun({
        title: "Poista luonnos",
        message: deleteDraftQuestion(d, receipts.length),
        confirmLabel: "Poista",
        run: (ledgerPath) =>
          invoke("delete_staged_voucher", {
            ledgerPath,
            stagedVoucherId: d.id,
            draftVersion: d.updated_at,
          }),
        done: "Luonnos poistettu",
        afterRun: () => {
          if (editingDraftId === d.id) cancelDraftEdit();
        },
        refreshOptions: { preserveEntryForm: true },
      })
    );

    card.querySelectorAll(".btn-preview-staged-receipt").forEach((btn) => {
      btn.addEventListener("click", () => {
        const meta = receipts[Number(btn.dataset.ridx)];
        if (meta) openStagedReceiptPreview(meta.id);
      });
    });

    card.querySelectorAll(".btn-delete-staged-receipt").forEach((btn) => {
      btn.addEventListener("click", () => {
        const meta = receipts.find((r) => r.id === btn.dataset.rid);
        return confirmAndRun({
          title: "Poista kuitti",
          message: `Poistetaanko kuitti ${quoteBriefly(meta.filename)} luonnoksesta ${draftTitle(d)}? Toimintoa ei voi perua.`,
          confirmLabel: "Poista",
          run: async (ledgerPath) =>
            updateEditedDraftVersion(
              d.id,
              await invoke("delete_staged_receipt", { ledgerPath, stagedReceiptId: meta.id }),
            ),
          done: "Kuitti poistettu luonnoksesta",
          refreshOptions: { preserveEntryForm: true },
        });
      });
    });

    list.appendChild(card);
  }
}

function renderMcpAllowedDirs() {
  const box = $("mcp-allow-dirs-chips");
  if (!box) return;
  box.innerHTML = "";
  if (!mcpAllowedDirs.length) {
    const empty = document.createElement("span");
    empty.className = "muted";
    empty.style.margin = "0";
    empty.style.fontSize = "12px";
    empty.textContent =
      "Ei sallittuja kansioita. Avustaja voi silti lähettää kuitit suoraan.";
    box.appendChild(empty);
    return;
  }
  mcpAllowedDirs.forEach((dirPath, idx) => {
    const chip = document.createElement("span");
    chip.className = "receipt-chip";
    chip.title = dirPath;
    const label = document.createElement("span");
    label.textContent = dirPath;
    const rm = document.createElement("button");
    rm.type = "button";
    rm.setAttribute("aria-label", `Poista kansio ${dirPath}`);
    rm.textContent = "×";
    rm.addEventListener("click", () => {
      mcpAllowedDirs.splice(idx, 1);
      renderMcpAllowedDirs();
      refreshMcpConfig();
    });
    chip.appendChild(label);
    chip.appendChild(rm);
    box.appendChild(chip);
  });
}

async function refreshMcpConfig() {
  const pre = $("mcp-config-pre");
  if (!pre) return;
  if (!snapshot) {
    pre.textContent = "Avaa .kirja-tiedosto nähdäksesi valmiin MCP-asetuksen.";
    return;
  }
  const mode = $("mcp-mode-select") ? $("mcp-mode-select").value : "staging";
  const bin = $("mcp-bin-select") ? $("mcp-bin-select").value : "desktop";
  try {
    const jsonText = await invoke("get_mcp_config", {
      readOnly: mode === "readonly",
      allowDirectCommit: mode === "direct",
      useDesktopBinary: bin === "desktop",
      allowedDirs: mcpAllowedDirs,
    });
    pre.textContent = jsonText;
  } catch (err) {
    pre.textContent = String(err);
  }
}

// Event bindings
document.querySelectorAll(".nav-item").forEach((btn) => {
  btn.addEventListener("click", () => switchView(btn.dataset.view));
});

$("btn-add-line").addEventListener("click", () => addEntryLine());
$("btn-balance-line").addEventListener("click", balanceRemainingLine);
$("btn-split-vat").addEventListener("click", () => postEntryVat(true));
$("btn-add-vat").addEventListener("click", () => postEntryVat(false));
$("v-lines-body").addEventListener("focusin", (e) => {
  lastEntryRow = e.target.closest("tr");
});
// The date decides which VAT rate an account suggests.
$("v-date").addEventListener("change", () => {
  for (const tr of $("v-lines-body").children) {
    if (!tr.vatCodeChosen && !tr.vatAmountGiven) refreshLineVat(tr);
  }
});
$("btn-save-draft").addEventListener("click", () => submitEntryForm(saveCurrentAsDraft));
$("btn-cancel-draft-edit").addEventListener("click", cancelDraftEdit);
$("btn-refresh-drafts").addEventListener("click", async () => {
  if (!snapshot) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    applySnapshot(await invoke("get_ledger_snapshot"), { preserveEntryForm: true });
    showToast("Luonnokset päivitetty.");
  } catch (err) {
    showToast(String(err), true);
  }
});
// `notify` receives the result message, so that a caller can combine several into one toast.
// With `keepFailed`, packages that were not imported stay in the banner for another try.
async function importCapturePaths(
  paths,
  { ledgerPath = null, switchToDrafts = false, keepFailed = false, notify = showToast } = {}
) {
  const targetLedger = ledgerPath || (snapshot && snapshot.file_path);
  if (!targetLedger || !paths.length) return;
  let res;
  try {
    res = await invoke("import_captures", { ledgerPath: targetLedger, paths });
  } catch (err) {
    if (keepFailed) keepUnimportedCaptures(paths);
    throw err;
  }
  const failedPaths = new Set(res.failures.map((f) => f.path).filter(Boolean));
  const failedNames = new Set(
    res.failures.filter((f) => !f.path && f.filename).map((f) => f.filename)
  );
  const succeededPaths = new Set(
    paths.filter((p) => !failedPaths.has(p) && !failedNames.has(fileBasename(p)))
  );
  if (succeededPaths.size && unimportedCapturePaths.length) {
    unimportedCapturePaths = unimportedCapturePaths.filter((p) => !succeededPaths.has(p));
    updatePendingCapturesBanner();
  }
  if (keepFailed && failedPaths.size) keepUnimportedCaptures([...failedPaths]);
  const parts = [];
  if (res.imported) parts.push(`Tuotiin ${res.imported} kuittipakettia luonnoksiksi.`);
  if (res.other_fiscal_years.length) {
    parts.push(`Luonnoksia meni myös toiselle tilikaudelle: ${res.other_fiscal_years.join(", ")}.`);
  }
  if (res.already_imported) parts.push(`${res.already_imported} oli jo tuotu aiemmin.`);
  if (res.failures.length) {
    const first = res.failures[0];
    const more = res.failures.length > 1 ? ` (ja ${res.failures.length - 1} muuta)` : "";
    parts.push(`Tuonti epäonnistui: ${first.filename}: ${first.error}${more}`);
  }
  // The import is done, so its result is shown even if the view cannot be refreshed.
  // Only refresh and navigate to F8 when the imported ledger is still active, so a concurrent
  // ledger switch cannot display this import result beside another ledger's drafts.
  let refreshFailed = false;
  let switchedAway = false;
  try {
    const fresh = await invoke("get_ledger_snapshot");
    if (fresh.file_path === targetLedger) {
      applySnapshot(fresh, { preserveEntryForm: true });
      if (switchToDrafts && snapshot && snapshot.file_path === targetLedger) {
        switchView("drafts");
      }
    } else {
      switchedAway = true;
    }
  } catch (err) {
    refreshFailed = true;
    parts.push(`Näkymän päivitys epäonnistui: ${err}`);
  }
  if (switchedAway && parts.length) {
    parts.push(`(Kohdekirjanpito: ${fileBasename(targetLedger)}.)`);
  }
  notify(parts.join(" "), res.failures.length > 0 || refreshFailed, targetLedger);
}

// =========================================================================
// Travel claim (Matkalasku): the form behind F2, which makes a draft
// =========================================================================

let travelReceiptPaths = [];
// Only the answer to the latest question is shown: the user may have typed more meanwhile.
let travelQuestion = 0;
let travelTimer = null;
// The free meals typed for each day, also for days that are not on the form now.
const travelMeals = new Map();

// What the user has typed stays in the form until it is saved or another ledger is opened, so that
// Esc loses nothing.
async function openTravelDialog() {
  if (!snapshot) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
  const ledgerPath = snapshot.file_path;
  try {
    const accounts = await invoke("travel_claim_accounts", { ledgerPath });
    if (snapshot.file_path !== ledgerPath || document.querySelector("dialog[open]")) return;
    for (const name of ["allowances", "costs", "payable"]) {
      const input = $(`tr-acc-${name}`);
      if (!input.value.trim()) input.value = accounts[name] || "";
    }
    showTravelError("");
    renderTravelReceipts();
    $("travel-dialog").showModal();
    $("tr-traveller").focus();
    refreshTravelCalculation();
  } catch (err) {
    showToast(String(err), true);
  }
}

function hasTravelInput() {
  const typed = document.querySelectorAll("#travel-form .modal-grid-2 input, #travel-form .travel-times input");
  return (
    travelReceiptPaths.length > 0 ||
    $("tr-costs-body").children.length > 0 ||
    [...typed].some((el) => el.value.trim())
  );
}

function resetTravelForm() {
  clearTimeout(travelTimer);
  travelQuestion += 1;
  $("travel-form").reset();
  $("tr-days-body").innerHTML = "";
  travelMeals.clear();
  $("tr-costs-body").innerHTML = "";
  $("tr-days").classList.add("hidden");
  $("tr-costs").classList.add("hidden");
  $("tr-result").replaceChildren();
  travelReceiptPaths = [];
}

function showTravelError(message) {
  $("tr-error").textContent = message;
  $("tr-error").classList.toggle("hidden", !message);
}

// Dates and numbers go to Rust as typed. It counts the travel days and the allowances.
function travelClaimInput() {
  const text = (id) => $(id).value;
  const date = (id) => parseFiDateToIso(text(id)) || text(id);
  return {
    traveller: text("tr-traveller"),
    purpose: text("tr-purpose"),
    destination: text("tr-destination"),
    route: text("tr-route"),
    transport: text("tr-transport"),
    start_date: date("tr-start-date"),
    start_time: text("tr-start-time"),
    end_date: date("tr-end-date"),
    end_time: text("tr-end-time"),
    kilometres: text("tr-km"),
    passengers: text("tr-passengers"),
    per_diem: $("tr-per-diem").checked,
    free_meals: [...document.querySelectorAll("#tr-days-body .tr-meals")].map((el) => el.value),
    costs: [...$("tr-costs-body").children].map((tr) => ({
      description: tr.querySelector(".tr-cost-desc").value,
      amount: tr.querySelector(".tr-cost-amount").value,
    })),
  };
}

async function refreshTravelCalculation() {
  clearTimeout(travelTimer);
  const question = ++travelQuestion;
  let calculation = null;
  let message = "";
  try {
    calculation = await invoke("calculate_travel_claim", { claim: travelClaimInput() });
  } catch (err) {
    message = String(err);
  }
  if (question !== travelQuestion) return;
  // The meals follow their days. If they moved, the amounts were for the old order.
  if (showTravelCalculation(calculation, message)) await refreshTravelCalculation();
}

function formatMomentFi(iso) {
  const [date, time] = iso.split("T");
  return `${formatDateFi(date)} klo ${time.slice(0, 5).replace(":", ".")}`;
}

function showTravelCalculation(calculation, message) {
  const box = $("tr-result");
  const claimsPerDiem = $("tr-per-diem").checked;
  // While something is missing, the days stay, so that the meals typed for them are not lost.
  let mealsMoved = false;
  if (calculation || !claimsPerDiem) {
    mealsMoved = renderTravelDays(claimsPerDiem ? calculation.days : []);
  }
  if (!calculation) {
    box.innerHTML = `<p class="muted" style="margin: 0;">${escapeHtml(message)}</p>`;
    return mealsMoved;
  }
  const row = (label, amount, cls = "") =>
    `<dt class="${cls}">${escapeHtml(label)}</dt><dd class="${cls}">${escapeHtml(formatDecimalFi(amount))} €</dd>`;
  const mileage = (label, line) =>
    row(`${label}: ${String(line.kilometres).replace(".", ",")} km à ${formatDecimalFi(line.rate)} €`, line.amount);
  const { car, passengers } = calculation;
  box.innerHTML = `<dl>
    ${car ? mileage("Kilometrikorvaus", car) : ""}
    ${passengers ? mileage(`Matkustajan lisä × ${passengers.count}`, passengers) : ""}
    ${calculation.days.length ? row("Päivärahat", calculation.per_diem_total) : ""}
    ${isZeroDecimal(calculation.cost_total) ? "" : row("Kulut", calculation.cost_total)}
    ${row("Maksetaan matkustajalle", calculation.total, "total")}
  </dl>`;
  return mealsMoved;
}

/** Meals belong to a calendar day, so they stay with it when the times of the trip are corrected.
    Two travel days can start on the same day only when the clocks change in October. */
function mealDayKeys(starts) {
  const dates = starts.map((start) => start.slice(0, 10));
  return dates.map((date, i) => (date === dates[i - 1] ? `${date}+` : date));
}

// Rows are kept when the calculation changes, because the user may be typing in one. Returns
// whether the meals on the rows changed.
function renderTravelDays(days) {
  const body = $("tr-days-body");
  for (const tr of body.children) travelMeals.set(tr.dataset.day, tr.querySelector(".tr-meals").value);
  while (body.children.length > days.length) body.lastElementChild.remove();
  const keys = mealDayKeys(days.map((day) => day.start));
  let moved = false;
  days.forEach((day, idx) => {
    let tr = body.children[idx];
    if (!tr) {
      tr = document.createElement("tr");
      tr.innerHTML = `<td></td><td><input type="text" class="tr-meals num" inputmode="numeric" placeholder="0" maxlength="1" aria-label="Ilmaisia aterioita matkavuorokautena ${idx + 1}" /></td><td></td><td class="num"></td>`;
      body.appendChild(tr);
    }
    if (tr.dataset.day !== keys[idx]) {
      const input = tr.querySelector(".tr-meals");
      const meals = travelMeals.get(keys[idx]) ?? "";
      moved ||= input.value !== meals;
      input.value = meals;
      tr.dataset.day = keys[idx];
    }
    const kinds = { partial: "Osapäiväraha", full: "Kokopäiväraha" };
    tr.children[0].textContent = `${idx + 1}: ${formatMomentFi(day.start)} – ${formatMomentFi(day.end)}`;
    tr.children[2].textContent = `${kinds[day.kind] || "Ei päivärahaa"}${day.is_halved ? ", puolitettu" : ""}`;
    tr.children[3].textContent = formatDecimalFi(day.amount);
  });
  $("tr-days").classList.toggle("hidden", !days.length);
  return moved;
}

function addTravelCost() {
  const tr = document.createElement("tr");
  const codes = (snapshot.vat_codes || []).filter((vc) => vc.is_active && !isSalesVatCode(vc));
  tr.innerHTML = `
    <td><input type="text" class="tr-cost-desc" aria-label="Kulu" maxlength="200" placeholder="esim. Junalippu" /></td>
    <td><input type="text" class="tr-cost-amount num" aria-label="Summa €, sis. ALV" inputmode="decimal" placeholder="0,00" /></td>
    <td><select class="tr-cost-vat" aria-label="ALV-koodi"><option value="">Ei ALV:a</option>${codes
      .map((vc) => `<option value="${escapeHtml(vc.code)}" title="${escapeHtml(vc.description)}">${escapeHtml(vc.code)} (${escapeHtml(vc.rate)}%)</option>`)
      .join("")}</select></td>
    <td><button type="button" class="btn-icon" title="Poista kulu" aria-label="Poista kulu">&times;</button></td>`;
  tr.querySelector(".tr-cost-vat").addEventListener("change", () => { tr.vatCodeChosen = true; });
  tr.querySelector(".btn-icon").addEventListener("click", () => {
    tr.remove();
    $("tr-costs").classList.toggle("hidden", !$("tr-costs-body").children.length);
    refreshTravelCalculation();
  });
  $("tr-costs-body").appendChild(tr);
  $("tr-costs").classList.remove("hidden");
  tr.querySelector(".tr-cost-desc").focus();
  suggestTravelVat().catch(() => {}); // Asked again when the claim is saved.
}

// The day the claim is booked on. A trip that ends at midnight does not reach the next day.
function travelLastDay() {
  const date = parseFiDateToIso($("tr-end-date").value);
  return date && /^0?0([.:]00)?$/.test($("tr-end-time").value.trim()) ? addDaysIso(date, -1) : date;
}

// The VAT code of the cost account, as on the last day of the trip, until the user chooses another.
async function suggestTravelVat() {
  const ledgerPath = snapshot.file_path;
  const account = $("tr-acc-costs").value.trim();
  const entryDate = travelLastDay();
  const { vat_code: code } = await invoke("entry_line_vat", {
    ledgerPath,
    line: { account_code: account, side: "debit", amount: "", vat_code: null, vat_amount: null },
    useDefaultCode: true,
    entryDate,
  });
  if (snapshot.file_path !== ledgerPath) return;
  if (account !== $("tr-acc-costs").value.trim() || entryDate !== travelLastDay()) return;
  for (const tr of $("tr-costs-body").children) {
    if (!tr.vatCodeChosen) tr.querySelector(".tr-cost-vat").value = code || "";
  }
}

function renderTravelReceipts() {
  const box = $("tr-receipt-chips");
  box.innerHTML = "";
  travelReceiptPaths.forEach((path, idx) => {
    const chip = document.createElement("span");
    chip.className = "receipt-chip";
    chip.innerHTML = `<span>${escapeHtml(fileBasename(path))}</span><button type="button" title="Poista liite" aria-label="Poista liite">&times;</button>`;
    chip.querySelector("button").addEventListener("click", () => {
      travelReceiptPaths.splice(idx, 1);
      renderTravelReceipts();
    });
    box.appendChild(chip);
  });
}

$("btn-travel-claim").addEventListener("click", openTravelDialog);
$("tr-cancel").addEventListener("click", () => $("travel-dialog").close());
$("travel-dialog").addEventListener("cancel", (e) => {
  if ($("tr-submit").disabled) e.preventDefault();
});
$("travel-dialog").addEventListener("close", closeFiDatePicker);
$("btn-tr-add-cost").addEventListener("click", addTravelCost);
$("btn-tr-add-receipt").addEventListener("click", async () => {
  const ledgerPath = snapshot.file_path;
  try {
    const picked = await invoke("pick_open_files", {
      title: "Valitse matkan kuitit (PDF / JPEG / PNG)",
      filterName: "Kuitit",
      extensions: ["pdf", "jpg", "jpeg", "png"],
    });
    if (snapshot.file_path !== ledgerPath) return;
    travelReceiptPaths.push(...picked.filter((p) => !travelReceiptPaths.includes(p)));
    renderTravelReceipts();
  } catch (err) {
    showTravelError(String(err));
  }
});
$("travel-form").addEventListener("input", () => {
  showTravelError("");
  clearTimeout(travelTimer);
  travelQuestion += 1; // An answer to what was typed before could remove days and their meals.
  travelTimer = setTimeout(refreshTravelCalculation, 200);
});
// The date picker gives only this event.
$("travel-form").addEventListener("change", (e) => {
  refreshTravelCalculation();
  if (["tr-end-date", "tr-end-time", "tr-acc-costs"].includes(e.target.id) && $("tr-costs-body").children.length) suggestTravelVat().catch(() => {});
});
$("travel-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  if ($("tr-submit").disabled) return;
  const ledgerPath = snapshot.file_path;
  const buttons = [$("tr-submit"), $("tr-cancel")];
  const focused = document.activeElement;
  buttons.forEach((b) => { b.disabled = true; });
  $("travel-form").inert = true; // What is typed now would not be saved.
  showTravelError("");
  try {
    await refreshTravelCalculation(); // The meals on the form may be for other days.
    // The codes on the form may be for an earlier date or account.
    if ([...$("tr-costs-body").children].some((tr) => !tr.vatCodeChosen)) await suggestTravelVat();
    if (snapshot.file_path !== ledgerPath) return;
    const draft = await invoke("save_travel_claim", {
      ledgerPath,
      claim: travelClaimInput(),
      booking: {
        allowance_account: $("tr-acc-allowances").value,
        cost_account: $("tr-acc-costs").value,
        payable_account: $("tr-acc-payable").value,
        cost_vat_codes: [...$("tr-costs-body").querySelectorAll(".tr-cost-vat")].map((s) => s.value || null),
      },
      receiptPaths: travelReceiptPaths,
    });
    if (snapshot.file_path !== ledgerPath) return;
    $("travel-dialog").close();
    resetTravelForm();
    const otherYear =
      draft.fiscal_year_id !== snapshot.active_fiscal_year_id &&
      snapshot.fiscal_years.find((f) => f.id === draft.fiscal_year_id);
    showToast(`Matkalasku tallennettu luonnokseksi${otherYear ? ` tilikaudelle ${otherYear.name}` : ""}. Tarkista ja hyväksy se (F8).`);
    switchView("drafts");
    await showChangedLedger(ledgerPath);
  } catch (err) {
    if (snapshot.file_path !== ledgerPath) return;
    if ($("travel-dialog").open) showTravelError(String(err));
    else showToast(String(err), true);
  } finally {
    $("travel-form").inert = false;
    buttons.forEach((b) => { b.disabled = false; });
    if ($("travel-dialog").open) focused.focus();
  }
});

$("btn-import-captures").addEventListener("click", async () => {
  if (!snapshot) return showToast("Avaa .kirja-tiedosto ensin.", true);
  // Capture the destination before opening the file dialog so a ledger switch while the picker
  // is open causes the backend to reject the import rather than write to the new ledger.
  const ledgerPath = snapshot.file_path;
  try {
    const paths = await invoke("pick_open_files", {
      title: "Valitse kuittipaketit (.kuitti)",
      filterName: "Kuittipaketit",
      extensions: ["kuitti"],
    });
    if (!paths.length) return;
    await importCapturePaths(paths, { ledgerPath });
  } catch (err) {
    showToast(String(err), true);
  }
});
$("btn-commit-all-drafts").addEventListener("click", async () => {
  if (!snapshot) return;
  const ledgerPath = snapshot.file_path;
  const ready = (snapshot.staged_vouchers || []).filter((it) => !it.validation_error);
  const drafts = ready.map(({ draft }) => ({ id: draft.id, updated_at: draft.updated_at }));
  if (!drafts.length) return;
  const vatWarnings = ready.flatMap((it) =>
    (it.vat_warnings || []).map((w) => `${draftTitle(it.draft)}: ${w}`)
  );
  let result;
  try {
    if (!(await confirmVatWarnings(vatWarnings, "Kirjaa kaikki silti"))) return;
    result = await invoke("commit_all_staged_vouchers", { ledgerPath, drafts });
  } catch (err) {
    showToast(String(err), true);
    return;
  }
  const { committed, refused } = result;
  const parts = [`Hyväksyttiin ja kirjattiin ${committed.length} luonnosta pysyvästi.${invoiceChangesNote(result.invoice_changes)}`];
  if (refused.length) {
    // The list shows the reasons of the rest.
    const shown = refused
      .slice(0, 3)
      .map((r) => `${formatDateFi(r.entry_date)} ${r.description}: ${r.error}`)
      .join(" ");
    parts.push(`Kirjaamatta jäi ${refused.length}: ${shown}${refused.length > 3 ? " …" : ""}`);
  }
  let refreshFailed = false;
  try {
    const fresh = await invoke("get_ledger_snapshot");
    applySnapshot(fresh, { preserveEntryForm: true });
    const others = (fresh.staged_vouchers || []).length - refused.length;
    if (others > 0) parts.push(`${others} muuta luonnosta odottaa tarkistusta.`);
  } catch (err) {
    refreshFailed = true;
    parts.push(`Näkymää ei voitu päivittää: ${err}`);
  }
  showToast(parts.join(" "), refused.length > 0 || refreshFailed);
});
$("mcp-mode-select").addEventListener("change", refreshMcpConfig);
$("mcp-bin-select").addEventListener("change", refreshMcpConfig);
$("btn-mcp-add-allow-dir").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_directory", {
      title: "Valitse MCP-palvelimelle sallittu kansio (--allow-dir)",
    });
    if (!picked) return;
    if (!mcpAllowedDirs.includes(picked)) {
      mcpAllowedDirs.push(picked);
      renderMcpAllowedDirs();
      await refreshMcpConfig();
    }
  } catch (err) {
    showToast(String(err), true);
  }
});
$("btn-copy-mcp-config").addEventListener("click", async () => {
  if (!snapshot) return showToast("Avaa .kirja-tiedosto ensin.", true);
  const text = $("mcp-config-pre").textContent || "";
  try {
    await navigator.clipboard.writeText(text);
    showToast("MCP-asetus kopioitu leikepöydälle.");
  } catch {
    showToast("Kopiointi epäonnistui — valitse teksti käsin.", true);
  }
});
$("btn-pick-draft-receipt").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_open_file", {
      title: "Valitse liitettävä kuitti (PDF / JPEG / PNG)",
      filterName: "Kuitit",
      extensions: ["pdf", "jpg", "jpeg", "png"],
    });
    if (!picked) return;
    if (!pendingReceiptPaths.includes(picked)) {
      pendingReceiptPaths.push(picked);
      renderPendingReceipts();
    }
  } catch (err) {
    showToast(String(err), true);
  }
});
$("rp-close").addEventListener("click", closeReceiptPreview);
$("rp-export").addEventListener("click", () => {
  if (activePreviewReceipt) exportReceipt(activePreviewReceipt);
});
$("receipt-preview-dialog").addEventListener("close", (e) => {
  // As with a reversal: an open dialog already shows another receipt.
  if (e.currentTarget.open) return;
  activePreviewReceipt = null;
  $("rp-body").innerHTML = "";
});
$("voucher-form").addEventListener("submit", submitVoucher);
$("account-filter").addEventListener("input", renderAccounts);
$("account-only-used").addEventListener("change", renderAccounts);
$("btn-add-account").addEventListener("click", () => openAccountDialog(null));
$("btn-ad-edit-account").addEventListener("click", () => {
  if (!snapshot || !selectedAccountCode) return;
  const acc = snapshot.accounts.find((a) => a.code === selectedAccountCode);
  if (acc) openAccountDialog(acc);
});
$("btn-ad-close").addEventListener("click", closeAccountDetail);
$("ad-start-date").addEventListener("change", () => loadAccountLedger());
$("ad-end-date").addEventListener("change", () => loadAccountLedger());
$("ad-entry-filter").addEventListener("input", renderAccountDetail);
$("btn-ad-reset-dates").addEventListener("click", () => {
  setDateInputIso($("ad-start-date"), "");
  setDateInputIso($("ad-end-date"), "");
  $("ad-entry-filter").value = "";
  loadAccountLedger();
});
$("btn-ad-open-paakirja").addEventListener("click", () => {
  $("rep-type").value = "paakirja";
  $("rep-start").value = $("ad-start-date").value || "";
  $("rep-end").value = $("ad-end-date").value || "";
  switchView("reports");
  $("btn-preview-report").click();
});
$("btn-ad-new-entry").addEventListener("click", () => {
  if (!selectedAccountCode) return;
  if (!editingDraftId) {
    const accountInputs = Array.from(document.querySelectorAll("#v-lines-body .line-account"));
    const input = accountInputs.find((inp) => !inp.value.trim()) || accountInputs[0];
    if (input) {
      input.value = selectedAccountCode;
      input.dispatchEvent(new Event("input"));
    } else {
      addEntryLine({ account: selectedAccountCode });
    }
  }
  switchView("entry");
});
$("journal-filter").addEventListener("input", renderJournal);
$("journal-series-filter").addEventListener("change", renderJournal);
{
  const savedSort = localStorage.getItem("kirja.journalSort");
  if (savedSort && ["number-desc", "number-asc", "date-desc", "date-asc"].includes(savedSort)) {
    $("journal-sort").value = savedSort;
  }
  $("journal-sort").addEventListener("change", () => {
    localStorage.setItem("kirja.journalSort", $("journal-sort").value);
    renderJournal();
  });
}
renderPendingReceipts();

$("fy-select").addEventListener("change", async (e) => {
  const fyId = e.target.value;
  if (!fyId) return;
  try {
    const snap = await invoke("select_fiscal_year", {
      ledgerPath: snapshot.file_path,
      fiscalYearId: fyId,
    });
    applySnapshot(snap);
  } catch (err) {
    showToast(String(err), true);
  }
});

function addDaysIso(isoDate, days) {
  const [y, m, d] = isoDate.split("-").map(Number);
  const dt = new Date(Date.UTC(y, m - 1, d + days));
  return dt.toISOString().slice(0, 10);
}

// Suggested fiscal year when there is no earlier one: the calendar year of the user's local date
function currentCalendarFiscalYear() {
  const year = new Date().getFullYear();
  return { name: `Tilikausi ${year}`, start: `${year}-01-01`, end: `${year}-12-31` };
}

// Values the user has typed are kept when the window is closed and opened again.
function suggestFirstFiscalYear() {
  const fy = currentCalendarFiscalYear();
  const suggested = [
    [$("nl-fy-name"), fy.name],
    [$("nl-fy-start"), formatDateFi(fy.start)],
    [$("nl-fy-end"), formatDateFi(fy.end)],
  ];
  if (suggested.some(([el]) => el.value !== el.defaultValue)) return;
  for (const [el, value] of suggested) {
    el.defaultValue = value;
    el.value = value;
  }
}

function openNewFiscalYearDialog() {
  if (!snapshot) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
  const lastFy = snapshot.fiscal_years[snapshot.fiscal_years.length - 1];
  if (lastFy) {
    const nextStart = addDaysIso(lastFy.end_date, 1);
    const nextYear = Number(nextStart.slice(0, 4));
    const nextEnd = `${nextYear}-12-31`;
    $("nfy-name").value = `Tilikausi ${nextYear}`;
    setDateInputIso($("nfy-start"), nextStart);
    setDateInputIso($("nfy-end"), nextEnd);
  } else {
    const fy = currentCalendarFiscalYear();
    $("nfy-name").value = fy.name;
    setDateInputIso($("nfy-start"), fy.start);
    setDateInputIso($("nfy-end"), fy.end);
  }
  isCarryWanted = true;

  const reSel = $("nfy-re-account");
  // Without a known account the user must choose one, so that the result does not end up in share
  // capital. The backend asks for it, because a zero result needs no account.
  const equityAccounts = snapshot.accounts.filter(
    (a) => !a.is_heading && a.is_active && a.account_type === "equity"
  );
  const defaultRe = equityAccounts.find(
    (a) => a.code === snapshot.default_retained_earnings_account
  )?.code;
  reSel.innerHTML = defaultRe ? "" : '<option value="">Valitse tili…</option>';
  for (const a of equityAccounts) {
    const opt = document.createElement("option");
    opt.value = a.code;
    opt.textContent = `${a.code} ${a.name}`;
    opt.dataset.name = a.name;
    if (a.code === defaultRe) opt.selected = true;
    reSel.appendChild(opt);
  }

  updateNewFiscalYearSource();
  $("new-fy-dialog").showModal();
}

// What the user chose, also while the start date has no year to carry from.
let isCarryWanted = true;

// Balances come only from the year that ends the day before the new one starts.
function updateNewFiscalYearSource() {
  const start = parseFiDateToIso($("nfy-start").value.trim());
  const sources = snapshot.fiscal_years.filter((f) => addDaysIso(f.end_date, 1) === start);
  const srcSel = $("nfy-source-fy");
  srcSel.innerHTML = "";
  for (const f of sources) {
    const opt = document.createElement("option");
    opt.value = f.id;
    opt.textContent = `${f.name} (${formatDateFi(f.start_date)} – ${formatDateFi(f.end_date)})`;
    srcSel.appendChild(opt);
  }
  const carry = $("nfy-carry");
  carry.checked = sources.length > 0 && isCarryWanted;
  carry.disabled = !sources.length;
  $("nfy-carry-options").classList.toggle("hidden", !carry.checked);
}
for (const type of ["input", "change"]) $("nfy-start").addEventListener(type, updateNewFiscalYearSource);

$("btn-new-fy").addEventListener("click", () => {
  closeLedgerMenu();
  openNewFiscalYearDialog();
});
$("btn-audit-new-fy").addEventListener("click", openNewFiscalYearDialog);
$("nfy-cancel").addEventListener("click", () => $("new-fy-dialog").close());
$("nfy-carry").addEventListener("change", () => {
  isCarryWanted = $("nfy-carry").checked;
  $("nfy-carry-options").classList.toggle("hidden", !$("nfy-carry").checked);
});
$("new-fy-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    const carry = $("nfy-carry").checked;
    const req = {
      name: $("nfy-name").value.trim(),
      start_date: requireDateInputIso($("nfy-start"), "alkupäivä"),
      end_date: requireDateInputIso($("nfy-end"), "loppupäivä"),
      carry_forward_from_fy_id: carry ? $("nfy-source-fy").value || null : null,
      retained_earnings_account: carry ? $("nfy-re-account").value || null : null,
      // The backend refuses an account that was renamed while the dialog was open.
      retained_earnings_account_name: carry
        ? $("nfy-re-account").selectedOptions[0]?.dataset.name ?? null
        : null,
    };
    const ledgerPath = snapshot.file_path;
    const res = await invoke("start_new_fiscal_year", { ledgerPath, req });
    if (applyChangedSnapshot(ledgerPath, res.snapshot)) $("new-fy-dialog").close();
    if (res.opening_voucher) {
      const ov = res.opening_voucher;
      const num = `${ov.series_code}-${String(ov.voucher_number).padStart(4, "0")}`;
      const re = res.retained_earnings_account;
      const reNote = re ? ` Edellisen tilikauden tulos kirjattiin tilille ${re.code} ${re.name}.` : "";
      showToast(`Uusi tilikausi '${req.name}' aloitettu — tilinavaustosite ${num} kirjattu automaattisesti.${reNote}`);
    } else {
      showToast(`Uusi tilikausi '${req.name}' aloitettu.`);
    }
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-new-ledger").addEventListener("click", () => {
  closeLedgerMenu();
  suggestFirstFiscalYear();
  $("new-ledger-dialog").showModal();
});
$("nl-cancel").addEventListener("click", () => $("new-ledger-dialog").close());

function populateAccountReportGroups(accountType, preferredGroup = null) {
  const sel = $("acc-report-group");
  const options = REPORT_GROUPS_BY_TYPE[accountType] || REPORT_GROUPS_BY_TYPE.expense;
  sel.innerHTML = "";
  for (const item of options) {
    const opt = document.createElement("option");
    opt.value = item.value;
    opt.textContent = item.label;
    if (preferredGroup && item.value === preferredGroup) opt.selected = true;
    sel.appendChild(opt);
  }
}

function syncAccountHeadingState() {
  const isHeading = $("acc-heading").checked;
  const vatSel = $("acc-vat");
  if (isHeading) {
    vatSel.value = "";
  }
  vatSel.disabled = isHeading;
}

function openAccountDialog(existing = null) {
  if (!snapshot) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
  accountDialogId += 1;
  editingAccountCode = existing ? existing.code : null;

  $("acc-dialog-title").textContent = existing
    ? `Muokkaa ${existing.is_heading ? "otsikkoa" : "tiliä"} ${existing.code}`
    : "Lisää uusi tili";
  $("acc-submit").textContent = existing ? "Tallenna muutokset" : "Lisää tili";

  const codeEl = $("acc-code");
  codeEl.value = existing ? existing.code : "";
  codeEl.readOnly = Boolean(existing);

  $("acc-name").value = existing ? existing.name : "";

  const accType = existing ? existing.account_type : "expense";
  $("acc-type").value = accType;
  populateAccountReportGroups(accType, existing ? existing.report_group : null);

  const parentSel = $("acc-parent");
  parentSel.innerHTML = '<option value="">(Ei ylätiliä)</option>';
  // The account itself and those under it can't be its parent.
  const ownGroup = new Set(existing ? [existing.code] : []);
  for (const code of ownGroup) {
    for (const a of snapshot.accounts) if (a.parent_code === code) ownGroup.add(a.code);
  }
  for (const a of snapshot.accounts) {
    if (ownGroup.has(a.code)) continue;
    // The current parent stays, also when it is not one to choose: in a Tappio import it can be an account.
    if (!(a.is_heading && a.is_active) && a.code !== existing?.parent_code) continue;
    const opt = document.createElement("option");
    opt.value = a.code;
    opt.textContent = `${a.code} — ${a.name}`;
    if (existing && existing.parent_code === a.code) opt.selected = true;
    parentSel.appendChild(opt);
  }

  const vatSel = $("acc-vat");
  vatSel.innerHTML = '<option value="">(Ei oletus-ALV:ta)</option>';
  for (const vc of snapshot.vat_codes) {
    const opt = document.createElement("option");
    opt.value = vc.code;
    opt.textContent = `${vc.code} (${vc.rate}%) — ${vc.description}`;
    if (existing && existing.default_vat_code === vc.code) opt.selected = true;
    vatSel.appendChild(opt);
  }

  $("acc-heading").checked = existing ? Boolean(existing.is_heading) : false;
  $("acc-active").checked = existing ? Boolean(existing.is_active) : true;
  syncAccountHeadingState();

  const hasEntries = Boolean(existing && snapshot.accounts_with_vouchers?.includes(existing.code));
  $("acc-reclassify-note").classList.toggle("hidden", !hasEntries);
  $("acc-type").disabled = hasEntries;
  $("acc-report-group").disabled = hasEntries;
  // The accounts under a heading would be left without it.
  const hasGroup = Boolean(existing?.is_heading) && snapshot.accounts.some((a) => a.parent_code === existing.code);
  $("acc-heading").disabled = hasEntries || hasGroup;
  $("acc-group-note").classList.toggle("hidden", !hasGroup);
  // A hidden note would be read too.
  if (hasGroup) $("acc-heading").setAttribute("aria-describedby", "acc-group-note");
  else $("acc-heading").removeAttribute("aria-describedby");

  $("account-dialog").showModal();
  if (existing) {
    $("acc-name").focus();
  } else {
    codeEl.focus();
  }
}

$("acc-type").addEventListener("change", () => {
  populateAccountReportGroups($("acc-type").value);
});
$("acc-heading").addEventListener("change", syncAccountHeadingState);
$("acc-cancel").addEventListener("click", () => $("account-dialog").close());
$("account-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    const isEdit = Boolean(editingAccountCode);
    const isHeading = $("acc-heading").checked;
    const req = {
      code: $("acc-code").value.trim(),
      name: $("acc-name").value.trim(),
      account_type: $("acc-type").value,
      report_group: $("acc-report-group").value || null,
      parent_code: $("acc-parent").value || null,
      default_vat_code: isHeading ? null : $("acc-vat").value || null,
      is_heading: isHeading,
      is_active: $("acc-active").checked,
    };
    const ledgerPath = snapshot.file_path;
    const dialog = accountDialogId;
    const snap = await invoke(isEdit ? "update_account" : "create_account", { ledgerPath, req });
    // Another account may have been opened meanwhile.
    if (applyChangedSnapshot(ledgerPath, snap, { preserveEntryForm: true }) && dialog === accountDialogId) {
      $("account-dialog").close();
      if (!req.is_heading) selectAccount(req.code);
      // The list was drawn again, so the row that had the focus is gone.
      const focused = document.activeElement;
      if (focused === document.body || $("account-dialog").contains(focused)) {
        (accountRow(req.code)?.querySelector(".account-open") ?? $("account-filter")).focus();
      }
    }
    showToast(
      isEdit
        ? `${isHeading ? "Otsikko" : "Tili"} ${req.code} (${req.name}) päivitetty.`
        : `Uusi ${isHeading ? "otsikko" : "tili"} ${req.code} (${req.name}) lisätty tilikarttaan.`
    );
  } catch (err) {
    showToast(String(err), true);
  }
});
$("nl-browse").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_save_file", {
      title: "Valitse uuden .kirja-tiedoston sijainti",
      defaultName: "kirjanpito.kirja",
      filterName: "Kirja-kirjanpito",
      extensions: ["kirja"],
    });
    if (picked) {
      $("nl-path").value = picked.endsWith(".kirja") ? picked : `${picked}.kirja`;
    }
  } catch (err) {
    showToast(String(err), true);
  }
});
$("new-ledger-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    let targetPath = $("nl-path").value.trim();
    if (targetPath && !targetPath.endsWith(".kirja")) {
      targetPath = `${targetPath}.kirja`;
    }
    const req = {
      path: targetPath,
      org_name: $("nl-org").value.trim(),
      business_id: $("nl-bid").value.trim() || null,
      domicile: $("nl-domicile").value.trim() || null,
      template: $("nl-template").value,
      fy_name: $("nl-fy-name").value.trim(),
      fy_start: requireDateInputIso($("nl-fy-start"), "tilikauden alkupäivä"),
      fy_end: requireDateInputIso($("nl-fy-end"), "tilikauden loppupäivä"),
    };
    // The new ledger replaces the open one, so its pending input is dropped too
    if (hasUnsavedInput("new-ledger-dialog")) {
      const ok = await invoke("ask_confirm", {
        title: "Uusi kirjanpito",
        message: "Luodaanko uusi kirjanpito? Tallentamattomat syötöt menetetään.",
        confirmLabel: "Luo",
      });
      if (!ok) return;
    }
    const snap = await invoke("create_ledger", { req });
    $("new-ledger-dialog").close();
    resetLedgerInput();
    applySnapshot(snap);
    if (pendingCapturePaths.length) {
      await flushPendingCaptures(snap.file_path);
    } else {
      showToast(`Kirjanpitotiedosto '${req.path}' luotu.`);
    }
  } catch (err) {
    showToast(String(err), true);
  }
});

async function openLedgerDialog() {
  closeLedgerMenu();
  try {
    const picked = await invoke("pick_open_file", {
      title: "Avaa .kirja-kirjanpitotiedosto",
      filterName: "Kirja-kirjanpito",
      extensions: ["kirja"],
    });
    if (!picked) return;
    await switchLedger(picked);
  } catch (err) {
    showToast(String(err), true);
  }
}

// Input that belongs to the open ledger and is lost when another one is opened
function hasEntryInput() {
  const inputs = document.querySelectorAll("#v-desc, #v-ref, #v-lines-body input");
  return (
    Boolean(editingDraftId) ||
    pendingReceiptPaths.length > 0 ||
    [...inputs].some((el) => el.value.trim())
  );
}

function hasUnsavedInput(ignoredDialogId = "") {
  const invoiceEditor = $("invoice-editor-card");
  return (
    hasEntryInput() ||
    hasTravelInput() ||
    Boolean(invoiceEditor && !invoiceEditor.classList.contains("hidden")) ||
    $("csv-events-tbody").children.length > 0 ||
    Boolean(tlkReviewState) ||
    [
      ...document.querySelectorAll(
        "dialog[open]:not(#about-dialog):not(#receipt-preview-dialog)"
      ),
    ].some((d) => d.id !== ignoredDialogId)
  );
}

// Forget input that belonged to the previous ledger. Without a target file, a Tappio review
// is committed to whichever ledger is active.
function resetLedgerInput() {
  closeInvoiceEditor();
  $("csv-events-tbody").innerHTML = "";
  $("csv-staging-section").classList.add("hidden");
  tlkReviewState = null;
  $("tlk-review-section").classList.add("hidden");
  $("v-desc").value = "";
  $("v-ref").value = "";
}

async function switchLedger(path, { flushCaptures = true, notify = showToast } = {}) {
  // Already open: keep whatever the user is typing
  if (snapshot && snapshot.file_path === path) {
    if (flushCaptures && pendingCapturePaths.length) {
      await flushPendingCaptures(path, { notify });
    }
    return true;
  }
  if (hasUnsavedInput()) {
    const ok = await invoke("ask_confirm", {
      title: "Avaa kirjanpito",
      message: `Avataanko '${fileBasename(path)}'? Tallentamattomat syötöt menetetään.`,
      confirmLabel: "Avaa",
    });
    if (!ok) return false;
  }
  const snap = await invoke("open_ledger", { path });
  document.querySelectorAll("dialog[open]").forEach((d) => d.close());
  resetLedgerInput();
  applySnapshot(snap);
  if (flushCaptures && pendingCapturePaths.length) {
    await flushPendingCaptures(snap.file_path, { notify });
  } else if (flushCaptures) {
    notify(`Avattiin '${fileBasename(path)}'.`);
  }
  return true;
}

// Receipt packages opened from the OS before any ledger was open. The next ledger gets them.
let pendingCapturePaths = [];
// Receipt packages that were not imported into the open ledger. Only the user can try again,
// because the next ledger opened is not necessarily the right one.
let unimportedCapturePaths = [];

function keepUnimportedCaptures(paths) {
  for (const p of paths) {
    if (!unimportedCapturePaths.includes(p)) unimportedCapturePaths.push(p);
  }
  updatePendingCapturesBanner();
}

function updatePendingCapturesBanner() {
  const banner = $("pending-captures-banner");
  const text = $("pending-captures-text");
  if (!banner || !text) return;
  if (snapshot) {
    const paths = unimportedCapturePaths;
    if (!paths.length) {
      banner.classList.add("hidden");
      return;
    }
    const n = paths.length;
    text.textContent =
      n === 1
        ? `Kuittipakettia '${fileBasename(paths[0])}' ei ole tuotu.`
        : `${n} kuittipakettia on tuomatta.`;
    $("btn-pending-captures-open").textContent = `Tuo kirjanpitoon '${fileBasename(snapshot.file_path)}'`;
    banner.classList.remove("hidden");
    return;
  }
  const paths = [...new Set([...pendingCapturePaths, ...unimportedCapturePaths])];
  if (!paths.length) {
    banner.classList.add("hidden");
    return;
  }
  const n = paths.length;
  if (pendingCapturePaths.length && !unimportedCapturePaths.length) {
    text.textContent =
      n === 1
        ? `Kuittipaketti '${fileBasename(paths[0])}' odottaa tuontia. Avaa kirjanpito tuodaksesi sen luonnokseksi.`
        : `${n} kuittipakettia odottaa tuontia. Avaa kirjanpito tuodaksesi ne luonnoksiksi.`;
  } else {
    text.textContent =
      n === 1
        ? `Kuittipakettia '${fileBasename(paths[0])}' ei ole tuotu. Avaa kirjanpito ja valitse tuonti.`
        : `${n} kuittipakettia on tuomatta. Avaa kirjanpito ja valitse tuonti.`;
  }
  $("btn-pending-captures-open").textContent = "Avaa .kirja…";
  banner.classList.remove("hidden");
}

async function flushPendingCaptures(ledgerPath, { switchToDrafts = true, notify = showToast } = {}) {
  const paths = pendingCapturePaths;
  pendingCapturePaths = [];
  updatePendingCapturesBanner();
  try {
    await importCapturePaths(paths, { ledgerPath, switchToDrafts, keepFailed: true, notify });
  } catch (err) {
    notify(String(err), true);
  }
}

async function takeOpenRequests() {
  const requests = [];
  let req;
  while ((req = await invoke("take_pending_open_request"))) {
    requests.push({ ledger: req.ledger, captures: Array.isArray(req.captures) ? req.captures : [] });
  }
  return requests;
}

// A ledger, and the receipt packages opened in the same request, which belong to that ledger
async function openRequestedLedger({ ledger, captures }, notify) {
  let opened = false;
  try {
    opened = await switchLedger(ledger, { flushCaptures: captures.length === 0, notify });
    if (!opened && captures.length) {
      notify(
        captures.length === 1
          ? `Kirjanpidon '${fileBasename(ledger)}' avaus peruttiin — kuittipakettia '${fileBasename(captures[0])}' ei tuotu.`
          : `Kirjanpidon '${fileBasename(ledger)}' avaus peruttiin — ${captures.length} kuittipakettia ei tuotu.`,
        true
      );
    }
  } catch (err) {
    notify(`${err}${captures.length ? " Kuittipaketteja ei tuotu." : ""}`, true);
  }
  if (!captures.length) return;
  if (opened) {
    pendingCapturePaths = [...new Set([...pendingCapturePaths, ...captures])];
    await flushPendingCaptures(ledger, { notify });
  } else {
    keepUnimportedCaptures(captures);
  }
}

// Receipt packages opened without a ledger. Windows starts one process per selected file, so
// they may have been selected together with a ledger other than the open one: ask first.
async function importRequestedCaptures(captures, notify) {
  const ledgerPath = snapshot.file_path;
  const what =
    captures.length === 1
      ? `kuittipaketti '${fileBasename(captures[0])}'`
      : `${captures.length} kuittipakettia`;
  try {
    const ok = await invoke("ask_confirm", {
      title: "Tuo kuittipaketteja",
      message: `Tuodaanko ${what} luonnoksiksi kirjanpitoon '${fileBasename(ledgerPath)}'?`,
      confirmLabel: "Tuo",
    });
    if (!ok) return keepUnimportedCaptures(captures);
    await importCapturePaths(captures, { ledgerPath, switchToDrafts: true, keepFailed: true, notify });
  } catch (err) {
    keepUnimportedCaptures(captures);
    notify(String(err), true);
  }
}

// Files selected together can arrive as separate requests within this time
const OS_OPEN_SETTLE_MS = 400;

// Ledgers and receipt packages double-clicked in the file manager, or opened with "Open with"
let osOpenInFlight = false;
let osOpenRerun = false;
async function openRequestedFiles() {
  if (osOpenInFlight) {
    // A request that arrives while the queue is being emptied must not be lost
    osOpenRerun = true;
    return;
  }
  osOpenInFlight = true;
  // One toast for everything: a later success must not replace an earlier failure
  const notices = [];
  const notify = (message, isError = false, ledgerPath = null) =>
    notices.push({ message, isError, ledgerPath });
  try {
    do {
      osOpenRerun = false;
      const requests = await takeOpenRequests();
      if (requests.some((r) => !r.ledger)) {
        await new Promise((resolve) => setTimeout(resolve, OS_OPEN_SETTLE_MS));
        requests.push(...(await takeOpenRequests()));
      }
      const loose = [...new Set(requests.filter((r) => !r.ledger).flatMap((r) => r.captures))];
      // With no ledger open, they wait for the first one, which may be in these same requests
      const waiting = !snapshot;
      if (waiting && loose.length) {
        pendingCapturePaths = [...new Set([...pendingCapturePaths, ...loose])];
        updatePendingCapturesBanner();
      }
      for (const req of requests.filter((r) => r.ledger)) {
        await openRequestedLedger(req, notify);
      }
      if (!waiting && loose.length) await importRequestedCaptures(loose, notify);
    } while (osOpenRerun);
  } finally {
    osOpenInFlight = false;
    if (notices.length) {
      const activeLedger = snapshot && snapshot.file_path;
      const text = notices
        .map((n) =>
          n.ledgerPath &&
          n.ledgerPath !== activeLedger &&
          !n.message.includes(fileBasename(n.ledgerPath))
            ? `${n.message} (Kohdekirjanpito: ${fileBasename(n.ledgerPath)}.)`
            : n.message
        )
        .join(" ");
      showToast(text, notices.some((n) => n.isError));
    }
  }
}

async function initOsFileOpen() {
  if (!window.__TAURI__ || !window.__TAURI__.event) return;
  // Listen first, so that no request falls between the startup check and the listener
  await window.__TAURI__.event.listen("kirja-open-requested", openRequestedFiles);
  await openRequestedFiles();
}

$("btn-pending-captures-open")?.addEventListener("click", async () => {
  if (!snapshot) return openLedgerDialog();
  const paths = unimportedCapturePaths;
  unimportedCapturePaths = [];
  updatePendingCapturesBanner();
  try {
    await importCapturePaths(paths, {
      ledgerPath: snapshot.file_path,
      switchToDrafts: true,
      keepFailed: true,
    });
  } catch (err) {
    showToast(String(err), true);
  }
});
$("btn-pending-captures-dismiss")?.addEventListener("click", () => {
  pendingCapturePaths = [];
  unimportedCapturePaths = [];
  updatePendingCapturesBanner();
});

$("btn-open-ledger").addEventListener("click", openLedgerDialog);
if ($("btn-quick-open")) {
  $("btn-quick-open").addEventListener("click", openLedgerDialog);
}
if ($("btn-ledger-menu")) {
  $("btn-ledger-menu").addEventListener("click", (e) => {
    e.stopPropagation();
    const panel = $("ledger-menu-panel");
    setLedgerMenuOpen(panel && panel.classList.contains("hidden"));
  });
}
document.addEventListener("click", (e) => {
  const menu = $("ledger-menu");
  if (menu && !menu.contains(e.target)) {
    closeLedgerMenu();
  }
  document.querySelectorAll("[data-dropdown]").forEach((dd) => {
    if (!dd.contains(e.target)) {
      const panel = dd.querySelector("[data-dropdown-panel]");
      const toggle = dd.querySelector("[data-dropdown-toggle]");
      if (panel) panel.classList.add("hidden");
      if (toggle) toggle.setAttribute("aria-expanded", "false");
    }
  });
});

document.querySelectorAll("[data-dropdown]").forEach((dd) => {
  const toggle = dd.querySelector("[data-dropdown-toggle]");
  const panel = dd.querySelector("[data-dropdown-panel]");
  if (!toggle || !panel) return;
  toggle.addEventListener("click", (e) => {
    e.stopPropagation();
    closeLedgerMenu();
    const willOpen = panel.classList.contains("hidden");
    document.querySelectorAll("[data-dropdown]").forEach((other) => {
      if (other !== dd) {
        const p = other.querySelector("[data-dropdown-panel]");
        const t = other.querySelector("[data-dropdown-toggle]");
        if (p) p.classList.add("hidden");
        if (t) t.setAttribute("aria-expanded", "false");
      }
    });
    panel.classList.toggle("hidden", !willOpen);
    toggle.setAttribute("aria-expanded", willOpen ? "true" : "false");
  });
  panel.addEventListener("click", () => {
    panel.classList.add("hidden");
    toggle.setAttribute("aria-expanded", "false");
  });
});

document.querySelectorAll("[data-import-tab]").forEach((tab) => {
  tab.addEventListener("click", () => {
    const key = tab.dataset.importTab;
    document.querySelectorAll("[data-import-tab]").forEach((t) => {
      const active = t.dataset.importTab === key;
      t.classList.toggle("active", active);
      t.setAttribute("aria-selected", active ? "true" : "false");
    });
    document.querySelectorAll("[data-import-pane]").forEach((pane) => {
      pane.classList.toggle("active", pane.dataset.importPane === key);
    });
  });
});
if ($("btn-theme-toggle")) {
  $("btn-theme-toggle").addEventListener("click", cycleThemePreference);
}
if ($("btn-about")) {
  $("btn-about").addEventListener("click", openAboutDialog);
}
if ($("btn-sidebar-version")) {
  $("btn-sidebar-version").addEventListener("click", openAboutDialog);
}
if ($("about-close")) {
  $("about-close").addEventListener("click", () => $("about-dialog").close());
}
$("update-check-enabled")?.addEventListener("change", (e) => {
  storageSet(UPDATE_PREF_KEY, e.target.checked ? null : "off");
  if (!e.target.checked) $("update-banner")?.classList.add("hidden");
});
$("btn-update-check-now")?.addEventListener("click", runManualUpdateCheck);
$("btn-update-download")?.addEventListener("click", async () => {
  try {
    await invoke("open_download_page");
  } catch (err) {
    showToast(String(err), true);
  }
});
$("btn-update-dismiss")?.addEventListener("click", () => {
  updateDismissedThisSession = true;
  let cached = null;
  try {
    cached = JSON.parse(storageGet(UPDATE_LATEST_KEY) || "null");
  } catch (_) {
    cached = null;
  }
  // A security release comes back on the next start; others stay hidden until a newer one.
  if (cached && !cached.security) storageSet(UPDATE_DISMISSED_KEY, cached.latest_version);
  $("update-banner")?.classList.add("hidden");
});
if ($("about-dialog")) {
  $("about-dialog").addEventListener("click", (e) => {
    if (e.target === $("about-dialog")) $("about-dialog").close();
  });
}
if ($("kbd-open-ledger") && /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent || "")) {
  $("kbd-open-ledger").textContent = "⌘O";
}

const REPORT_PREVIEW_HINT = $("report-preview").textContent;
let reportPreviewRequest = 0;

function clearReportPreview() {
  // An answer that is still on its way is for the old view.
  reportPreviewRequest += 1;
  $("report-preview").textContent = REPORT_PREVIEW_HINT;
}

// ---- The user's own reports ----

/// The id of the chosen own report, or null for a statutory one.
function selectedTemplateId() {
  const value = $("rep-type").value;
  return value.startsWith("template:") ? value.slice("template:".length) : null;
}

function selectedTemplateName() {
  return $("rep-type").selectedOptions[0].textContent;
}

function syncTemplateControls() {
  const isStatutory = !selectedTemplateId();
  document.querySelectorAll("#view-reports .template-only").forEach((el) => {
    el.classList.toggle("hidden", isStatutory);
  });
}

function renderReportTemplates(templates) {
  const before = $("rep-type").value;
  $("rep-templates").replaceChildren(
    ...templates.map((t) => new Option(t.name, `template:${t.id}`))
  );
  if ([...$("rep-type").options].some((o) => o.value === before)) {
    $("rep-type").value = before;
  } else {
    // The chosen template is not in this ledger any more.
    $("rep-type").selectedIndex = 0;
    clearReportPreview();
  }
  syncTemplateControls();
}

$("rep-type").addEventListener("change", syncTemplateControls);

function templateReportRequest(fy) {
  return {
    template_id: selectedTemplateId(),
    fiscal_year_id: fy.id,
    start_date: optionalDateInputIso($("rep-start"), "alkupäivämäärä"),
    end_date: optionalDateInputIso($("rep-end"), "loppupäivämäärä"),
    compare_start_date: optionalDateInputIso($("rep-compare-start"), "vertailun alkupäivä"),
    compare_end_date: optionalDateInputIso($("rep-compare-end"), "vertailun loppupäivä"),
  };
}

/// Asks where to save and returns the path with the right ending, or null.
async function pickExportPath(title, name, extension) {
  const safeName = name.replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "") || "raportti";
  const out = await invoke("pick_save_file", {
    title,
    defaultName: `${safeName}.${extension}`,
    filterName: `${extension.toUpperCase()}-tiedosto`,
    extensions: [extension],
  });
  if (!out) return null;
  return out.endsWith(`.${extension}`) ? out : `${out}.${extension}`;
}

async function exportOwnReport(format) {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    // Read before the dialog: the choices can change while it is open.
    const req = templateReportRequest(fy);
    const ledgerPath = snapshot.file_path;
    const outputPath = await pickExportPath("Tallenna oma raportti", selectedTemplateName(), format);
    if (!outputPath) return;
    const res = await invoke("export_template_report", { ledgerPath, req, format, outputPath });
    showToast(`Raportti tallennettu: ${res.output_path} (${formatByteSize(res.byte_size)}).`);
  } catch (err) {
    showToast(String(err), true);
  }
}

$("btn-export-report-csv").addEventListener("click", () => exportOwnReport("csv"));

const TEMPLATE_SOURCES = [
  ["accounts", "Tilit", "3000-3999, 4100"],
  ["vat_net", "ALV-koodit, veroton", "ALV255, ALV135"],
  ["vat", "ALV-koodit, vero", "ALV255, ALV135"],
  ["rows", "Rivien summa", "1-3, 5"],
];
let editingTemplateId = null;
let templateDialogId = 0;

const templateRows = () => [...$("tpl-rows").children];

function readTemplateRow(tr) {
  return {
    name: tr.querySelector(".tpl-row-name").value,
    source: tr.querySelector(".tpl-row-source").value,
    items: tr.querySelector(".tpl-row-items").value,
    turn_sign: tr.querySelector(".tpl-row-turn").checked,
  };
}

/// Row numbers such as "1-3, 5" as a list, or null if they can't be read. `count` is the number of
/// rows there are. The separators are those of `clean_items` in kirja-core.
function parseRowNumbers(text, count) {
  const numbers = [];
  const items = text.trim().replace(/\s*[-–]\s*/g, "-").split(/[\s,;]+/);
  for (const item of items.filter(Boolean)) {
    const match = item.match(/^(\d+)(?:-(\d+))?$/);
    if (!match) return null;
    const from = Number(match[1]);
    const to = Number(match[2] ?? match[1]);
    if (from < 1 || to > count || from > to) return null;
    for (let n = from; n <= to; n++) numbers.push(n);
  }
  return numbers;
}

function formatRowNumbers(numbers) {
  const ranges = [];
  for (const n of [...new Set(numbers)].sort((a, b) => a - b)) {
    const last = ranges[ranges.length - 1];
    if (last && last[1] === n - 1) last[1] = n;
    else ranges.push([n, n]);
  }
  return ranges.map(([from, to]) => (from === to ? `${from}` : `${from}-${to}`)).join(", ");
}

/// Moves or deletes rows with `change`. The sums still mean the same rows after it.
function changeTemplateRows(change) {
  const before = templateRows();
  change();
  const after = templateRows();
  for (const tr of after) {
    const items = tr.querySelector(".tpl-row-items");
    const numbers =
      tr.querySelector(".tpl-row-source").value === "rows" &&
      parseRowNumbers(items.value, before.length);
    if (!numbers) continue;
    const moved = numbers.map((n) => after.indexOf(before[n - 1]) + 1).filter((n) => n > 0);
    items.value = formatRowNumbers(moved);
  }
  numberTemplateRows();
}

function numberTemplateRows() {
  const rows = templateRows();
  rows.forEach((tr, i) => {
    tr.querySelector(".tpl-row-number").textContent = i + 1;
    tr.querySelector(".tpl-row-up").disabled = i === 0;
    tr.querySelector(".tpl-row-down").disabled = i === rows.length - 1;
  });
}

function addTemplateRow(row = { name: "", source: "accounts", items: "", turn_sign: false }) {
  const tr = document.createElement("tr");
  tr.innerHTML = `
    <td class="num tpl-row-number"></td>
    <td><input type="text" class="tpl-row-name" maxlength="100" aria-label="Rivin nimi" autocomplete="off" /></td>
    <td><select class="tpl-row-source" aria-label="Mitä lasketaan"></select></td>
    <td><input type="text" class="tpl-row-items" maxlength="500" aria-label="Tilit, koodit tai rivit" autocomplete="off" /></td>
    <td><input type="checkbox" class="tpl-row-turn" aria-label="Käännä etumerkki" /></td>
    <td>
      <button type="button" class="btn btn-ghost btn-sm tpl-row-up" title="Siirrä ylös" aria-label="Siirrä ylös">↑</button>
      <button type="button" class="btn btn-ghost btn-sm tpl-row-down" title="Siirrä alas" aria-label="Siirrä alas">↓</button>
      <button type="button" class="btn btn-ghost btn-sm tpl-row-delete" title="Poista rivi" aria-label="Poista rivi">✕</button>
    </td>`;
  const source = tr.querySelector(".tpl-row-source");
  const items = tr.querySelector(".tpl-row-items");
  source.append(...TEMPLATE_SOURCES.map(([value, label]) => new Option(label, value)));
  const showExample = () => {
    items.placeholder = `esim. ${TEMPLATE_SOURCES.find(([value]) => value === source.value)[2]}`;
  };
  tr.querySelector(".tpl-row-name").value = row.name;
  source.value = row.source;
  items.value = row.items;
  tr.querySelector(".tpl-row-turn").checked = row.turn_sign;
  source.addEventListener("change", showExample);
  showExample();
  const move = (button, run) =>
    tr.querySelector(button).addEventListener("click", (e) => {
      changeTemplateRows(run);
      if (tr.isConnected && !e.currentTarget.disabled) e.currentTarget.focus();
    });
  move(".tpl-row-up", () => tr.previousElementSibling?.before(tr));
  move(".tpl-row-down", () => tr.nextElementSibling?.after(tr));
  move(".tpl-row-delete", () => tr.remove());
  $("tpl-rows").append(tr);
  numberTemplateRows();
  return tr;
}

function showTemplateError(message) {
  $("tpl-error").textContent = message;
  $("tpl-error").classList.toggle("hidden", !message);
}

function openTemplateDialog(id, template) {
  templateDialogId += 1;
  editingTemplateId = id;
  $("tpl-title").textContent = id ? "Muokkaa omaa raporttia" : "Uusi oma raportti";
  $("tpl-name").value = template?.name ?? "";
  $("tpl-rows").replaceChildren();
  if (template) template.rows.forEach((row) => addTemplateRow(row));
  else addTemplateRow();
  showTemplateError("");
  $("template-dialog").showModal();
  $("tpl-name").focus();
}

$("btn-new-template").addEventListener("click", () => {
  if (!snapshot) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
  openTemplateDialog(null, null);
});

$("btn-edit-template").addEventListener("click", async () => {
  const templateId = selectedTemplateId();
  const ledgerPath = snapshot.file_path;
  try {
    const template = await invoke("get_report_template", { templateId });
    // Something else may have been chosen or opened meanwhile.
    if (snapshot.file_path !== ledgerPath || selectedTemplateId() !== templateId) return;
    if (document.querySelector("dialog[open]")) return;
    openTemplateDialog(templateId, template);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("tpl-add-row").addEventListener("click", () => {
  addTemplateRow().querySelector(".tpl-row-name").focus();
});
$("tpl-cancel").addEventListener("click", () => $("template-dialog").close());

/// Shows a template that was saved in `ledgerPath`, chosen in the list. Returns whether it is shown.
async function showSavedTemplate(ledgerPath, saved) {
  await showChangedLedger(ledgerPath);
  if (snapshot.file_path !== ledgerPath) return false;
  const value = `template:${saved.id}`;
  if (![...$("rep-type").options].some((o) => o.value === value)) return false;
  $("rep-type").value = value;
  syncTemplateControls();
  $("btn-preview-report").click();
  return true;
}

$("template-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  if ($("tpl-submit").disabled) return;
  const ledgerPath = snapshot.file_path;
  const dialog = templateDialogId;
  const template = { name: $("tpl-name").value, rows: templateRows().map(readTemplateRow) };
  $("tpl-submit").disabled = true;
  showTemplateError("");
  try {
    const saved = await invoke("save_report_template", {
      ledgerPath,
      templateId: editingTemplateId,
      template,
    });
    if (dialog === templateDialogId) $("template-dialog").close();
    showToast(`Raportti '${saved.name}' tallennettu.`);
    await showSavedTemplate(ledgerPath, saved);
  } catch (err) {
    if (dialog === templateDialogId && $("template-dialog").open) showTemplateError(String(err));
    else showToast(String(err), true);
  } finally {
    $("tpl-submit").disabled = false;
  }
});

$("btn-import-template").addEventListener("click", async () => {
  if (!snapshot) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
  const ledgerPath = snapshot.file_path;
  try {
    const path = await invoke("pick_open_file", {
      title: "Tuo raporttipohja",
      filterName: "Raporttipohja",
      extensions: ["json"],
    });
    if (!path) return;
    const saved = await invoke("import_report_template", { ledgerPath, path });
    showToast(`Raporttipohja '${saved.name}' tuotu.`);
    await showSavedTemplate(ledgerPath, saved);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-export-template").addEventListener("click", async () => {
  const templateId = selectedTemplateId();
  const ledgerPath = snapshot.file_path;
  try {
    const outputPath = await pickExportPath("Vie raporttipohja", selectedTemplateName(), "json");
    if (!outputPath) return;
    const res = await invoke("export_report_template", { ledgerPath, templateId, outputPath });
    showToast(`Raporttipohja tallennettu: ${res.output_path}.`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-delete-template").addEventListener("click", () => {
  const templateId = selectedTemplateId();
  const name = selectedTemplateName();
  return confirmAndRun({
    title: "Poista raporttipohja",
    confirmLabel: "Poista",
    message: `Poistetaanko raporttipohja '${name}'? Kirjanpito ei muutu, mutta raporttia ei voi enää tehdä.`,
    run: (ledgerPath) => invoke("delete_report_template", { ledgerPath, templateId }),
    done: `Raporttipohja '${name}' poistettu`,
    refreshOptions: { preserveEntryForm: true },
  });
});

$("btn-preview-report").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  // The answer, or the error, of an older request can come after that of a newer one.
  const request = ++reportPreviewRequest;
  try {
    if (selectedTemplateId()) {
      const text = await invoke("preview_template_report", { req: templateReportRequest(fy) });
      if (request === reportPreviewRequest) $("report-preview").textContent = text;
      return;
    }
    const res = await invoke("preview_report", {
      fiscalYearId: fy.id,
      reportType: $("rep-type").value,
      startDate: optionalDateInputIso($("rep-start"), "alkupäivämäärä"),
      endDate: optionalDateInputIso($("rep-end"), "loppupäivämäärä"),
    });
    if (request !== reportPreviewRequest) return;
    $("report-preview").textContent = res.text;
  } catch (err) {
    if (request !== reportPreviewRequest) return;
    // The old report could be taken for the new one.
    $("report-preview").textContent = REPORT_PREVIEW_HINT;
    showToast(String(err), true);
  }
});

$("btn-export-pdf").addEventListener("click", async () => {
  if (selectedTemplateId()) return exportOwnReport("pdf");
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const out = await invoke("pick_save_file", {
      title: "Tallenna lakisääteinen raportti (PDF)",
      defaultName: `${$("rep-type").value}.pdf`,
      filterName: "PDF-tiedosto",
      extensions: ["pdf"],
    });
    if (!out) return;
    const outputPath = out.endsWith(".pdf") ? out : `${out}.pdf`;
    const res = await invoke("export_report_pdf", {
      fiscalYearId: fy.id,
      reportType: $("rep-type").value,
      startDate: optionalDateInputIso($("rep-start"), "alkupäivämäärä"),
      endDate: optionalDateInputIso($("rep-end"), "loppupäivämäärä"),
      outputPath,
    });
    showToast(`PDF tallennettu: ${res.output_path} (${res.byte_size} tavua).`);
  } catch (err) {
    showToast(String(err), true);
  }
});

async function runAuditPackageExport() {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const safeFy = fy.name.replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "") || "tilikausi";
    const out = await invoke("pick_save_file", {
      title: "Tallenna tilintarkastuspaketti (.zip)",
      defaultName: `tilintarkastuspaketti-${safeFy}.zip`,
      filterName: "ZIP-arkisto",
      extensions: ["zip"],
    });
    if (!out) return;
    const outputPath = out.endsWith(".zip") ? out : `${out}.zip`;
    const res = await invoke("export_audit_package_zip", {
      fiscalYearId: fy.id,
      outputPath,
    });
    const s = res.summary;
    showToast(
      `Tilintarkastuspaketti tallennettu (${formatByteSize(s.byte_size)}): ${s.report_count} PDF-raporttia, ${s.voucher_count} tositetta, ${s.receipt_count} kuittia, eheys ${s.integrity_ok ? "OK" : "HUOM"}.`
    );
  } catch (err) {
    showToast(String(err), true);
  }
}

$("btn-export-report-json").addEventListener("click", async () => {
  if (selectedTemplateId()) return exportOwnReport("json");
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const repType = $("rep-type").value;
    const out = await invoke("pick_save_file", {
      title: "Tallenna raportti JSON-muodossa",
      defaultName: `${repType}.json`,
      filterName: "JSON-tiedosto",
      extensions: ["json"],
    });
    if (!out) return;
    const outputPath = out.endsWith(".json") ? out : `${out}.json`;
    const res = await invoke("export_report_file", {
      fiscalYearId: fy.id,
      reportType: repType,
      format: "json",
      startDate: optionalDateInputIso($("rep-start"), "alkupäivämäärä"),
      endDate: optionalDateInputIso($("rep-end"), "loppupäivämäärä"),
      outputPath,
    });
    showToast(`JSON-raportti tallennettu: ${res.output_path} (${formatByteSize(res.byte_size)}).`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-export-report-txt").addEventListener("click", async () => {
  if (selectedTemplateId()) return exportOwnReport("txt");
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const repType = $("rep-type").value;
    const out = await invoke("pick_save_file", {
      title: "Tallenna raportti tekstitiedostona",
      defaultName: `${repType}.txt`,
      filterName: "Tekstitiedosto",
      extensions: ["txt"],
    });
    if (!out) return;
    const outputPath = out.endsWith(".txt") ? out : `${out}.txt`;
    const res = await invoke("export_report_file", {
      fiscalYearId: fy.id,
      reportType: repType,
      format: "txt",
      startDate: optionalDateInputIso($("rep-start"), "alkupäivämäärä"),
      endDate: optionalDateInputIso($("rep-end"), "loppupäivämäärä"),
      outputPath,
    });
    showToast(`Tekstiraportti tallennettu: ${res.output_path} (${formatByteSize(res.byte_size)}).`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-export-journal-csv").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const out = await invoke("pick_save_file", {
      title: "Vie Päiväkirja CSV-tiedostoksi (Excel)",
      defaultName: "paivakirja.csv",
      filterName: "CSV-tiedosto",
      extensions: ["csv"],
    });
    if (!out) return;
    const outputPath = out.endsWith(".csv") ? out : `${out}.csv`;
    const res = await invoke("export_vouchers_csv", {
      fiscalYearId: fy.id,
      startDate: null,
      endDate: null,
      outputPath,
    });
    showToast(`Päiväkirja viety CSV-muotoon: ${res.output_path} (${formatByteSize(res.byte_size)}).`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-export-journal-json").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const out = await invoke("pick_save_file", {
      title: "Vie Päiväkirja JSON-tiedostoksi",
      defaultName: "paivakirja.json",
      filterName: "JSON-tiedosto",
      extensions: ["json"],
    });
    if (!out) return;
    const outputPath = out.endsWith(".json") ? out : `${out}.json`;
    const res = await invoke("export_report_file", {
      fiscalYearId: fy.id,
      reportType: "paivakirja",
      format: "json",
      startDate: null,
      endDate: null,
      outputPath,
    });
    showToast(`Päiväkirja viety JSON-muotoon: ${res.output_path} (${formatByteSize(res.byte_size)}).`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-export-audit-zip").addEventListener("click", runAuditPackageExport);
$("btn-export-audit-zip-journal").addEventListener("click", runAuditPackageExport);

$("btn-browse-tlk").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_open_file", {
      title: "Valitse Tappio .tlk -tiedosto",
      filterName: "Tappio-tilikausi",
      extensions: ["tlk"],
    });
    if (picked) {
      $("imp-tlk-path").value = picked;
      await loadTlkPreview();
    }
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-browse-tlk-target").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_save_file", {
      title: "Valitse kohde .kirja-tiedosto",
      defaultName: "tuotu.kirja",
      filterName: "Kirja-kirjanpito",
      extensions: ["kirja"],
    });
    if (picked) {
      const targetPath = picked.endsWith(".kirja") ? picked : `${picked}.kirja`;
      $("imp-tlk-target").value = targetPath;
      if (tlkReviewState) {
        tlkReviewState.target_kirja_path = targetPath;
        renderTlkReviewTable();
      }
    }
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-browse-camt").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_open_file", {
      title: "Valitse ISO 20022 CAMT.053 XML -tiliote",
      filterName: "CAMT.053 XML",
      extensions: ["xml"],
    });
    if (picked) $("imp-camt-path").value = picked;
  } catch (err) {
    showToast(String(err), true);
  }
});

function formatTlkImportLogText(res) {
  const lines = [
    `Tappio .tlk -tuontiraportti`,
    `Tilikausi: ${res.title}`,
    `Kohdetiedosto: ${res.target_path}`,
    `Järjestys: ${res.sort_order === "original_number" ? "Alkuperäinen Tappio-numerojärjestys" : "Aikajärjestys (päivämäärä, Tappio-numero)"}`,
    `Tilejä tuotu: ${res.accounts_imported}`,
    `Tapahtumia .tlk-tiedostossa: ${res.documents_in_file}`,
    `Kirjattu tositteiksi: ${res.vouchers_committed}`,
    `Tallennettu luonnoksiksi (F8): ${res.vouchers_staged || 0}`,
  ];
  const seriesEntries = Object.entries(res.vouchers_by_series || {});
  if (seriesEntries.length) {
    lines.push(`Tositesarjat: ${seriesEntries.map(([s, n]) => `${s}: ${n}`).join(", ")}`);
  }
  lines.push(`Ohitettuja tapahtumia: ${res.documents_skipped || 0}`);
  if ((res.warnings || []).length) {
    lines.push("", "Varoitukset:");
    for (const w of res.warnings) lines.push(`- ${w}`);
  }
  if ((res.skipped_documents || []).length) {
    lines.push("", "Ohitetut tapahtumat:");
    for (const s of res.skipped_documents) {
      lines.push(
        `- TLK-${s.original_number} | ${formatDateFi(s.date)} | ${s.description} | rivit: ${s.line_count} (nollasta poikkeavia: ${s.nonzero_line_count}) | ${s.reason}`
      );
    }
  }
  return lines.join("\n");
}

function renderTlkImportReport(res) {
  const container = $("tlk-import-report");
  if (!container) return;
  const seriesEntries = Object.entries(res.vouchers_by_series || {});
  const seriesText = seriesEntries.length
    ? seriesEntries.map(([s, n]) => `${s}: ${n}`).join(", ")
    : "—";
  const orderLabel =
    res.sort_order === "original_number"
      ? "Alkuperäinen Tappio-numerojärjestys"
      : "Aikajärjestys (päivämäärä, Tappio-numero)";
  const warnings = res.warnings || [];
  const skipped = res.skipped_documents || [];
  const staged = Number(res.vouchers_staged || 0);

  const warningsHtml = warnings.length
    ? `<div class="csv-warning"><strong>Huomautukset:</strong><ul style="margin: 6px 0 0 18px; padding: 0;">${warnings
        .map((w) => `<li>${escapeHtml(w)}</li>`)
        .join("")}</ul></div>`
    : "";

  const stagedHtml = staged > 0
    ? `<div class="csv-warning"><strong>${staged} tapahtumaa tallennettiin luonnoksiksi (F8 Luonnokset)</strong>, jotta voit täydentää ja kirjata tai poistaa ne turvallisesti myöhemmin.</div>`
    : "";

  const skippedHtml = skipped.length
    ? `<div class="csv-warning">
        <strong>${skipped.length} Tappio-tapahtumaa ohitettiin tuonnissa</strong>.
      </div>
      <div class="tlk-skipped-scroll">
        <table class="data-table">
          <thead><tr><th>Tappio #</th><th>Päiväys</th><th>Selite</th><th class="num">Rivit</th><th>Syy</th></tr></thead>
          <tbody>
            ${skipped
              .map(
                (s) => `<tr>
                  <td><code>TLK-${escapeHtml(String(s.original_number))}</code></td>
                  <td>${escapeHtml(formatDateFi(s.date))}</td>
                  <td>${escapeHtml(s.description)}</td>
                  <td class="num">${Number(s.nonzero_line_count)} / ${Number(s.line_count)}</td>
                  <td>${escapeHtml(s.reason)}</td>
                </tr>`
              )
              .join("")}
          </tbody>
        </table>
      </div>`
    : `<p class="muted" style="margin: 0;">Yhtään tapahtumaa ei ohitettu.</p>`;

  const openDraftsBtn = staged > 0
    ? `<button type="button" class="btn btn-secondary btn-sm" id="btn-open-imported-drafts">Avaa luonnokset (${staged})</button>`
    : "";

  container.innerHTML = `
    <div class="tlk-report-header">
      <div>
        <h3 style="margin: 0 0 2px;">Tuontiraportti — ${escapeHtml(res.title)}</h3>
        <p class="muted" style="margin: 0; font-size: 12.5px;">Järjestys: ${escapeHtml(orderLabel)} · Sarjat: ${escapeHtml(seriesText)}</p>
      </div>
      <div class="btn-group">
        <button type="button" class="btn btn-secondary btn-sm" id="btn-copy-tlk-log">Kopioi loki</button>
        ${openDraftsBtn}
        <button type="button" class="btn btn-primary btn-sm" id="btn-open-imported-journal">Avaa päiväkirja</button>
      </div>
    </div>
    <div class="tlk-report-stats">
      <div class="tlk-stat"><span class="tlk-stat-label">Tapahtumia .tlk:ssa</span><span class="tlk-stat-value">${Number(res.documents_in_file)}</span></div>
      <div class="tlk-stat"><span class="tlk-stat-label">Kirjattu tositteiksi</span><span class="tlk-stat-value">${Number(res.vouchers_committed)}</span></div>
      <div class="tlk-stat"><span class="tlk-stat-label">Luonnoksiin (F8)</span><span class="tlk-stat-value ${staged ? "warn" : ""}">${staged}</span></div>
      <div class="tlk-stat"><span class="tlk-stat-label">Ohitettu</span><span class="tlk-stat-value ${skipped.length ? "warn" : ""}">${Number(res.documents_skipped || 0)}</span></div>
      <div class="tlk-stat"><span class="tlk-stat-label">Tilejä tuotu</span><span class="tlk-stat-value">${Number(res.accounts_imported)}</span></div>
    </div>
    ${warningsHtml}
    ${stagedHtml}
    ${skippedHtml}
  `;
  container.classList.remove("hidden");

  $("btn-open-imported-journal").addEventListener("click", () => {
    switchView("journal");
  });
  const draftsBtn = $("btn-open-imported-drafts");
  if (draftsBtn) {
    draftsBtn.addEventListener("click", () => {
      switchView("drafts");
    });
  }
  $("btn-copy-tlk-log").addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(formatTlkImportLogText(res));
      showToast("Tuontiloki kopioitu leikepöydälle.");
    } catch {
      showToast("Kopiointi epäonnistui.", true);
    }
  });
}

// =========================================================================
// Tappio .tlk Pre-Import Interactive Review Table
// =========================================================================

let tlkReviewState = null;
let tlkImportRunning = false;

// Whole cents as a BigInt, which is exact for any amount
function parseEurToCentsExact(raw) {
  const cleaned = withoutGroupSpaces(String(raw == null ? "" : raw).replace(/€/g, ""))?.replace(",", ".");
  if (!cleaned) return null;
  const m = /^([+-]?)(\d+)(?:\.(\d+))?$/.exec(cleaned);
  if (!m) return null;
  const sign = m[1] === "-" ? -1n : 1n;
  const whole = BigInt(m[2]);
  const fracRaw = m[3] || "";
  if (fracRaw.length > 2) {
    const firstTwo = BigInt(fracRaw.slice(0, 2));
    const third = parseInt(fracRaw[2], 10);
    const rounded = third >= 5 ? firstTwo + 1n : firstTwo;
    return sign * (whole * 100n + rounded);
  }
  const frac = BigInt(fracRaw.padEnd(2, "0"));
  return sign * (whole * 100n + frac);
}

function formatExactCents(cents) {
  const abs = cents < 0n ? -cents : cents;
  return `${cents < 0n ? "-" : ""}${abs / 100n},${String(abs % 100n).padStart(2, "0")}`;
}

function formatCentsFi(cents) {
  const neg = cents < 0 ? "-" : "";
  const abs = Math.abs(cents);
  const euros = Math.floor(abs / 100);
  const rem = String(abs % 100).padStart(2, "0");
  return `${neg}${euros},${rem}`;
}

// Totals and problems of editable posting lines, for the Tappio and CSV reviews
function checkPostingLines(lines, accountMap) {
  let debitCents = 0n;
  let creditCents = 0n;
  let positiveLines = 0;
  let invalidAmount = false;
  let unknownAccount = null;
  let headingAccount = null;

  for (const l of lines) {
    const cents = parseEurToCentsExact(l.amount);
    if (cents === null || cents < 0) {
      invalidAmount = true;
      continue;
    }
    if (cents === 0n) continue;
    positiveLines += 1;
    if (l.side === "debit") debitCents += cents;
    else creditCents += cents;

    const code = (l.account_code || "").trim();
    const acc = accountMap.get(code);
    if (!acc) {
      if (!unknownAccount) unknownAccount = code || "(tyhjä)";
    } else if (acc.is_heading) {
      if (!headingAccount) headingAccount = code;
    }
  }

  let balanceIssue = null;
  if (invalidAmount) {
    balanceIssue = "Virheellinen rahasumma vientirivillä";
  } else if (positiveLines === 1) {
    balanceIssue = "Vain 1 nollasta poikkeava vientirivi (vaaditaan vähintään 2)";
  } else if (positiveLines >= 2 && (debitCents !== creditCents || debitCents <= 0)) {
    const diff = debitCents > creditCents ? debitCents - creditCents : creditCents - debitCents;
    balanceIssue = `Epätasapainossa: Debet ${formatExactCents(debitCents)} € ≠ Kredit ${formatExactCents(creditCents)} € (erotus ${formatExactCents(diff)} €)`;
  }
  let accountIssue = null;
  if (unknownAccount) {
    accountIssue = `Tuntematon tili: ${unknownAccount}`;
  } else if (headingAccount) {
    accountIssue = `Otsikkotiliä ei voi kirjata: ${headingAccount}`;
  }
  return { debitCents, creditCents, invalidAmount, balanceIssue, accountIssue };
}

// Lines without an account and an amount are ignored, as in Tositesyöttö (F2)
function filledLines(lines) {
  return lines.filter((l) => l.account_code || l.amount);
}

/**
 * Posting lines laid out as in Tositesyöttö (F2), for the Tappio and CSV reviews. Edits the
 * line objects in place.
 * - `lines()`: the lines to edit
 * - `check(lines)`: `{ debitCents, creditCents, issue }`
 * - `beforeEdit()`: before a change
 * - `onInput()`: after every keystroke; `onChange()`: when a field is left, or after adding,
 *   removing or balancing lines
 * - `vat`: show VAT codes; `minLines`; `accounts`: `data-accounts` of the account fields
 * - `head`, `buttons`: extra HTML
 */
function createLineEditor(cell, opts) {
  const focusAccount = (idx) => cell.querySelector(`tr[data-lidx="${idx}"] .led-acc`).focus();
  const newLine = () => ({ account_code: "", side: "debit", amount: "", description: "", vat_code: null, vat_rate: null, vat_amount: null });
  const changed = () => {
    render();
    opts.onInput();
    opts.onChange();
  };
  const add = () => {
    opts.beforeEdit();
    opts.lines().push(newLine());
    changed();
    focusAccount(opts.lines().length - 1);
  };
  // Put the difference on the first line without an amount, or on a new line
  const balance = () => {
    const { debitCents, creditCents } = opts.check(filledLines(opts.lines()));
    const diff = debitCents - creditCents;
    if (diff === 0n) return;
    opts.beforeEdit();
    const lines = opts.lines();
    let idx = lines.findIndex((l) => !l.amount);
    if (idx < 0) idx = lines.push(newLine()) - 1;
    lines[idx].side = diff > 0 ? "credit" : "debit";
    lines[idx].amount = formatExactCents(diff > 0n ? diff : -diff);
    changed();
    focusAccount(idx);
  };

  function refresh() {
    const { debitCents, creditCents, issue } = opts.check(filledLines(opts.lines()));
    cell.querySelector(".led-total-debit").textContent = formatExactCents(debitCents);
    cell.querySelector(".led-total-credit").textContent = formatExactCents(creditCents);
    const pill = cell.querySelector(".balance-pill");
    pill.textContent = issue || (debitCents > 0 ? "Debet ja kredit täsmäävät" : "Ei summia");
    pill.classList.toggle("balanced", !issue && debitCents > 0);
    pill.classList.toggle("unbalanced", Boolean(issue));
  }

  function render() {
    const rowsHtml = opts
      .lines()
      .map((l, idx) => {
        const amount = escapeHtml(String(l.amount).replace(".", ","));
        const vatCell = opts.vat
          ? `<td><select class="led-vat" aria-label="ALV-koodi">${buildVatOptions()}</select></td>`
          : "";
        return `<tr data-lidx="${idx}">
          <td><input type="text" class="led-acc" data-accounts="${opts.accounts}" ${ACCOUNT_FIELD_ATTRS} placeholder="1910" aria-label="Tili" value="${escapeHtml(l.account_code)}" /></td>
          <td class="money-lead"><input type="text" class="led-debit num" placeholder="0,00" aria-label="Debet €" value="${l.side === "debit" ? amount : ""}" /></td>
          <td class="money money-end"><input type="text" class="led-credit num" placeholder="0,00" aria-label="Kredit €" value="${l.side === "credit" ? amount : ""}" /></td>
          ${vatCell}
          <td><input type="text" class="led-desc" placeholder="Valinnainen riviselite" aria-label="Riviselite" value="${escapeHtml(l.description || "")}" /></td>
          <td><button type="button" class="btn-icon led-del" title="Poista vientirivi" aria-label="Poista vientirivi">&times;</button></td>
        </tr>`;
      })
      .join("");
    cell.innerHTML = `${opts.head || ""}
      <table class="entry-table line-editor">
        <thead>
          <tr>
            <th style="width: 28%">Tili</th>
            <th class="num money-lead" style="width: 14%">Debet €</th>
            <th class="num money money-end" style="width: 14%">Kredit €</th>
            ${opts.vat ? '<th style="width: 16%">ALV-koodi</th>' : ""}
            <th>Riviselite</th>
            <th style="width: 6%"></th>
          </tr>
        </thead>
        <tbody>${rowsHtml}</tbody>
        <tfoot>
          <tr>
            <td>Yhteensä</td>
            <td class="num money-lead led-total-debit"></td>
            <td class="num money money-end led-total-credit"></td>
            <td colspan="${opts.vat ? 3 : 2}"></td>
          </tr>
        </tfoot>
      </table>
      <div class="form-footer">
        <div class="btn-group">
          <button type="button" class="btn btn-ghost led-add">+ Lisää rivi <span class="btn-key">Alt+N</span></button>
          <button type="button" class="btn btn-ghost led-balance">Täsmäytä erotus <span class="btn-key">Alt+B</span></button>
          ${opts.buttons || ""}
        </div>
        <span class="balance-pill" role="status"></span>
      </div>`;
    if (opts.vat) {
      opts.lines().forEach((l, idx) => {
        cell.querySelector(`tr[data-lidx="${idx}"] .led-vat`).value = l.vat_code || "";
      });
    }
    refresh();
  }

  cell.addEventListener("input", (ev) => {
    const row = ev.target.closest("tr[data-lidx]");
    if (!row) return;
    opts.beforeEdit();
    const line = opts.lines()[Number(row.dataset.lidx)];
    const debit = row.querySelector(".led-debit");
    const credit = row.querySelector(".led-credit");
    if (ev.target === debit || ev.target === credit) {
      // An amount is on one side only
      if (ev.target.value.trim()) (ev.target === debit ? credit : debit).value = "";
      line.side = credit.value.trim() ? "credit" : "debit";
      line.amount = debit.value.trim() || credit.value.trim();
      // Rust computes the VAT again from the new amount
      line.vat_amount = null;
    }
    line.account_code = row.querySelector(".led-acc").value.trim();
    line.description = row.querySelector(".led-desc").value;
    if (ev.target.classList.contains("led-vat")) {
      line.vat_code = ev.target.value || null;
      line.vat_rate = null;
      line.vat_amount = null;
    }
    refresh();
    opts.onInput();
  });
  cell.addEventListener("change", (ev) => {
    if (ev.target.closest("tr[data-lidx]")) opts.onChange();
  });
  cell.addEventListener("click", (ev) => {
    if (ev.target.closest(".led-add")) add();
    else if (ev.target.closest(".led-balance")) balance();
    else if (ev.target.closest(".led-del") && opts.lines().length > opts.minLines) {
      opts.beforeEdit();
      const idx = Number(ev.target.closest("tr[data-lidx]").dataset.lidx);
      opts.lines().splice(idx, 1);
      changed();
      const left = opts.lines().length;
      if (left > 0) focusAccount(Math.min(idx, left - 1));
      else cell.querySelector(".led-add").focus();
    }
  });
  // Same shortcuts as in Tositesyöttö (F2), which would otherwise change its lines
  cell.addEventListener("keydown", (ev) => {
    const isAdd = isAltLetter(ev, "n");
    if (!isAdd && !isAltLetter(ev, "b")) return;
    ev.preventDefault();
    ev.stopPropagation();
    if (isAdd) add();
    else balance();
  });
  render();
}

function evaluateTlkReviewItem(item, state) {
  const prevStatus = item.status;
  const check = checkPostingLines(filledLines(item.lines), state.accountMap);

  let issue = null;
  if (check.balanceIssue) {
    issue = check.balanceIssue;
  } else if (!/^\d{4}-\d{2}-\d{2}$/.test(item.entry_date)) {
    issue = "Virheellinen päivämäärä";
  } else if (item.entry_date < state.start_date || item.entry_date > state.end_date) {
    issue = `Päivämäärä ${item.entry_date} on tilikauden ${state.start_date}–${state.end_date} ulkopuolella`;
  } else {
    issue = check.accountIssue;
  }

  item.status = issue ? "needs_attention" : "ready";
  item.issue = issue;

  if (item.status === "needs_attention" && item.action === "commit") {
    item.action = "stage_draft";
  } else if (prevStatus === "needs_attention" && item.status === "ready" && item.action === "stage_draft") {
    item.action = "commit";
  }
}

function computeTlkProjectedNumbers(state) {
  const counters = new Map();
  // If importing into the currently open .kirja file and same fiscal year, start after existing numbers
  if (!state.target_kirja_path && snapshot && snapshot.vouchers) {
    const matchingFy = (snapshot.fiscal_years || []).find(
      (f) => f.start_date <= state.start_date && f.end_date >= state.end_date
    );
    if (matchingFy && matchingFy.id === snapshot.active_fiscal_year_id) {
      for (const v of snapshot.vouchers) {
        const cur = counters.get(v.series_code) || 0;
        if (v.voucher_number > cur) counters.set(v.series_code, v.voucher_number);
      }
    }
  }
  const projected = new Map();
  for (const item of state.items) {
    if (item.action === "commit") {
      const series = (item.series_code || "MU").trim().toUpperCase();
      const next = (counters.get(series) || 0) + 1;
      counters.set(series, next);
      projected.set(item.row_id, `${series}-${String(next).padStart(4, "0")}`);
    } else if (item.action === "stage_draft") {
      projected.set(item.row_id, "Luonnos");
    } else {
      projected.set(item.row_id, "—");
    }
  }
  return projected;
}

function summarizeTlkItemLines(item) {
  if (!item.lines.length) {
    return item.zero_line_count > 0
      ? `0,00 € (${item.zero_line_count} nollariviä)`
      : "0,00 € (muistiotosite)";
  }
  const parts = item.lines.slice(0, 3).map((l) => {
    const side = l.side === "debit" ? "D" : "K";
    const cents = parseEurToCentsExact(l.amount);
    const amt = cents !== null ? `${formatExactCents(cents)} €` : l.amount;
    return `${l.account_code || "?"} ${side} ${amt}`;
  });
  if (item.lines.length > 3) parts.push(`+${item.lines.length - 3} riviä`);
  return parts.join(" · ");
}

// Zero lines and vouchers without lines are allowed: Tappio files have both
function checkTlkLines(lines) {
  const check = checkPostingLines(lines, tlkReviewState.accountMap);
  const diff = check.debitCents - check.creditCents;
  const issue =
    diff !== 0n && !check.invalidAmount ? `Erotus ${formatExactCents(diff)} €` : check.balanceIssue || check.accountIssue;
  return { ...check, issue };
}

function appendTlkLineEditor(item, tr) {
  const row = document.createElement("tr");
  row.className = "line-editor-row";
  row.innerHTML = '<td colspan="7"></td>';
  tr.after(row);
  const seriesOptions = ["MU", "TP", "PA", "MY", "OS", "KA", "KO"]
    .map((s) => `<option value="${s}" ${item.series_code === s ? "selected" : ""}>${s}</option>`)
    .join("");
  createLineEditor(row.firstElementChild, {
    lines: () => item.lines,
    check: checkTlkLines,
    beforeEdit: () => {},
    onInput: () => {},
    onChange: () => {
      evaluateTlkReviewItem(item, tlkReviewState);
      updateTlkReviewRows();
    },
    vat: false,
    minLines: 0,
    accounts: "tlk",
    head: `<label class="checkbox-inline" style="gap: 6px; margin: 0;">
        <span>Tositesarja:</span>
        <select class="tlk-item-series" data-row="${item.row_id}" style="width: 84px;">${seriesOptions}</select>
      </label>`,
  });
}

function tlkRowClass(it) {
  return [
    "tlk-review-row",
    it.status === "needs_attention" ? "row-attention" : "",
    it.action === "skip" ? "row-skipped" : "",
  ]
    .filter(Boolean)
    .join(" ");
}

function tlkStatusHtml(it) {
  return it.status === "ready"
    ? `<span class="tlk-status-pill ready">Valmis</span>`
    : `<span class="tlk-status-pill attention">Tarkista</span><span class="tlk-issue-text">${escapeHtml(it.issue || "")}</span>`;
}

// Refresh the rows after a line edit without rebuilding them, so that the focus stays in the
// editor
function updateTlkReviewRows() {
  const state = tlkReviewState;
  const projected = computeTlkProjectedNumbers(state);
  renderTlkReviewHeader(state);
  const items = new Map(state.items.map((it) => [String(it.row_id), it]));
  for (const tr of $("tlk-review-tbody").children) {
    const it = items.get(tr.dataset.rowId);
    if (!it) continue;
    tr.className = tlkRowClass(it);
    const action = tr.querySelector(".tlk-item-action");
    action.querySelector('[value="commit"]').disabled = it.status !== "ready";
    action.value = it.action;
    tr.querySelector(".tlk-projected").textContent = projected.get(it.row_id) || "—";
    tr.querySelector(".tlk-lines-summary").textContent = summarizeTlkItemLines(it);
    tr.querySelector(".tlk-status-cell").innerHTML = tlkStatusHtml(it);
  }
}

function renderTlkReviewHeader(state) {
  let readyCount = 0;
  let attentionCount = 0;
  let commitCount = 0;
  let stageCount = 0;
  let skipCount = 0;
  for (const it of state.items) {
    if (it.status === "ready") readyCount += 1;
    else attentionCount += 1;
    if (it.action === "commit") commitCount += 1;
    else if (it.action === "stage_draft") stageCount += 1;
    else skipCount += 1;
  }

  $("tlk-review-meta").textContent = `${state.title} (${formatDateFi(state.start_date)}–${formatDateFi(state.end_date)}) · ${state.accounts_count} tiliä · ${state.items.length} tapahtumaa`;
  $("tlk-review-summary").textContent = `Kirjataan: ${commitCount} · Luonnoksiin (F8): ${stageCount} · Ohitetaan: ${skipCount}`;

  // Update filter pill counts & active state
  const pillLabels = {
    all: `Kaikki (${state.items.length})`,
    attention: `Tarkistettavat (${attentionCount})`,
    ready: `Valmiit (${readyCount})`,
    stage_draft: `Luonnoksiin (${stageCount})`,
    skip: `Ohitettavat (${skipCount})`,
  };
  document.querySelectorAll("#tlk-filter-pills button[data-tlk-filter]").forEach((btn) => {
    const key = btn.dataset.tlkFilter;
    btn.textContent = pillLabels[key] || key;
    const isActive = state.filter === key;
    btn.classList.toggle("active", isActive);
    btn.classList.toggle("btn-secondary", isActive);
    btn.classList.toggle("btn-ghost", !isActive);
  });

  const warnEl = $("tlk-review-warnings");
  if (state.warnings.length) {
    warnEl.innerHTML = `<strong>Tiedoston huomautukset:</strong><ul style="margin: 6px 0 0 18px; padding: 0;">${state.warnings
      .map((w) => `<li>${escapeHtml(w)}</li>`)
      .join("")}</ul>`;
    warnEl.classList.remove("hidden");
  } else {
    warnEl.classList.add("hidden");
  }

  const attEl = $("tlk-review-attention-banner");
  const bulkStageBtn = $("btn-tlk-bulk-stage");
  const bulkSkipBtn = $("btn-tlk-bulk-skip");
  if (attentionCount > 0) {
    attEl.innerHTML = `<strong>${attentionCount} tapahtumaa vaatii tarkistusta</strong> (esim. yksirivisiä, epätasapainoisia tai tilikauden ulkopuolisia Tappio-merkintöjä). Oletuksena ne tallennetaan <strong>luonnoksiksi (F8)</strong>, jotta mitään ei menetetä — voit myös muokata rivejä suoraan alla tai merkitä yksittäisen tapahtuman ohitettavaksi.`;
    attEl.classList.remove("hidden");
    bulkStageBtn.classList.remove("hidden");
    bulkSkipBtn.classList.remove("hidden");
  } else {
    attEl.classList.add("hidden");
    bulkStageBtn.classList.add("hidden");
    bulkSkipBtn.classList.add("hidden");
  }

  const commitBtn = $("btn-tlk-review-commit");
  const totalImported = commitCount + stageCount;
  if (stageCount > 0) {
    commitBtn.textContent = `Tuo kirjanpitoon (${commitCount} kirjausta, ${stageCount} luonnosta)`;
  } else {
    commitBtn.textContent = `Tuo kirjanpitoon (${commitCount} kirjausta)`;
  }
  commitBtn.disabled = tlkImportRunning || totalImported === 0;
}

function renderTlkReviewTable() {
  const state = tlkReviewState;
  if (!state) return;

  const projected = computeTlkProjectedNumbers(state);
  renderTlkReviewHeader(state);
  const q = ($("tlk-review-search").value || "").trim().toLowerCase();
  const visible = state.items.filter((it) => {
    if (state.filter === "attention" && it.status !== "needs_attention") return false;
    if (state.filter === "ready" && it.status !== "ready") return false;
    if (state.filter === "stage_draft" && it.action !== "stage_draft") return false;
    if (state.filter === "skip" && it.action !== "skip") return false;
    if (!q) return true;
    const proj = (projected.get(it.row_id) || "").toLowerCase();
    const ref = (it.reference || "avaus").toLowerCase();
    const dateFi = formatDateFi(it.entry_date).toLowerCase();
    const lineMatch = it.lines.some((l) => (l.account_code || "").toLowerCase().includes(q));
    return (
      proj.includes(q) ||
      ref.includes(q) ||
      it.description.toLowerCase().includes(q) ||
      it.entry_date.toLowerCase().includes(q) ||
      dateFi.includes(q) ||
      (it.issue || "").toLowerCase().includes(q) ||
      lineMatch
    );
  });

  const tbody = $("tlk-review-tbody");
  if (!visible.length) {
    tbody.innerHTML = '<tr><td colspan="7" class="muted" style="padding: 14px;">Ei suodatusta vastaavia tapahtumia.</td></tr>';
  } else {
    const chunks = [];
    for (const it of visible) {
      const proj = projected.get(it.row_id) || "—";
      const expanded = state.expandedRows.has(it.row_id);
      chunks.push(`<tr class="${tlkRowClass(it)}" data-row-id="${it.row_id}">
        <td>
          <select class="tlk-item-action" aria-label="Toiminto" data-row="${it.row_id}">
            <option value="commit" ${it.action === "commit" ? "selected" : ""} ${it.status !== "ready" ? "disabled" : ""}>Kirjaa</option>
            <option value="stage_draft" ${it.action === "stage_draft" ? "selected" : ""}>Luonnos (F8)</option>
            <option value="skip" ${it.action === "skip" ? "selected" : ""}>Ohita</option>
          </select>
        </td>
        <td><code class="tlk-projected">${escapeHtml(proj)}</code></td>
        <td><code>${escapeHtml(it.reference || "AVAUS")}</code></td>
        <td><input type="date" class="tlk-item-date" aria-label="Päiväys" data-row="${it.row_id}" value="${escapeHtml(it.entry_date)}" /></td>
        <td><input type="text" class="tlk-item-desc" aria-label="Selite" data-row="${it.row_id}" value="${escapeHtml(it.description)}" /></td>
        <td>
          <div class="tlk-lines-cell">
            <span class="tlk-lines-summary">${escapeHtml(summarizeTlkItemLines(it))}</span>
            <button type="button" class="btn btn-ghost btn-sm tlk-toggle-lines" data-row="${it.row_id}">${expanded ? "Piilota" : `Muokkaa (${it.lines.length})`}</button>
          </div>
        </td>
        <td class="tlk-status-cell">${tlkStatusHtml(it)}</td>
      </tr>`);
    }
    tbody.innerHTML = chunks.join("");
    for (const it of visible) {
      if (!state.expandedRows.has(it.row_id)) continue;
      appendTlkLineEditor(it, tbody.querySelector(`tr[data-row-id="${it.row_id}"]`));
    }
  }
}

async function loadTlkPreview() {
  const tlkPath = $("imp-tlk-path").value.trim();
  const target = $("imp-tlk-target").value.trim() || null;
  const sortOrder = $("imp-tlk-sort") ? $("imp-tlk-sort").value : "chronological";
  // New ledgers (no open ledger yet) default to a single series as well.
  const ledgerSingleSeries = snapshot && snapshot.organization
    ? Boolean(snapshot.organization.single_series_code)
    : true;
  const separateOpeningSeries =
    !ledgerSingleSeries && !($("imp-tlk-single-series") && $("imp-tlk-single-series").checked);
  if (!tlkPath) return showToast("Valitse ensin .tlk-tiedosto.", true);
  // The import closes the open review and can switch the ledger, so a new review has to wait.
  const waitForImport = () => showToast("Odota, että käynnissä oleva tuonti valmistuu.", true);
  if (tlkImportRunning) return waitForImport();
  try {
    const plan = await invoke("preview_tlk_file", {
      tlkPath,
      sortOrder,
      separateOpeningSeries,
    });
    if (tlkImportRunning) return waitForImport();
    const accountMap = new Map();
    if (snapshot && snapshot.accounts) {
      for (const a of snapshot.accounts) accountMap.set(a.code, a);
    }
    for (const a of plan.accounts || []) accountMap.set(a.code, a);

    tlkReviewState = {
      tlk_path: tlkPath,
      target_kirja_path: target,
      title: plan.title,
      start_date: plan.start_date,
      end_date: plan.end_date,
      sort_order: plan.sort_order,
      separate_opening_series: plan.separate_opening_series,
      accounts_count: plan.accounts_count,
      accountMap,
      warnings: plan.warnings || [],
      items: (plan.items || []).map((it) => ({
        ...it,
        lines: (it.lines || []).map((l) => ({
          account_code: l.account_code,
          side: l.side,
          amount: String(l.amount),
          description: l.description || "",
        })),
      })),
      filter: "all",
      expandedRows: new Set(),
    };
    for (const it of tlkReviewState.items) {
      evaluateTlkReviewItem(it, tlkReviewState);
    }

    $("tlk-import-report").classList.add("hidden");
    $("tlk-review-search").value = "";
    $("tlk-review-section").classList.remove("hidden");
    renderTlkReviewTable();

    if (plan.needs_attention_count > 0) {
      showToast(
        `Esikatselu valmis: ${plan.ready_count} valmista, ${plan.needs_attention_count} tarkistettavaa (oletuksena luonnoksiin F8).`
      );
    } else {
      showToast(`Esikatselu valmis: kaikki ${plan.ready_count} tapahtumaa valmiina kirjanpitoon.`);
    }
  } catch (err) {
    showToast(String(err), true);
  }
}

$("btn-preview-tlk").addEventListener("click", loadTlkPreview);
$("imp-tlk-sort").addEventListener("change", () => {
  if (tlkReviewState && $("imp-tlk-path").value.trim()) loadTlkPreview();
});
$("imp-tlk-single-series").addEventListener("change", () => {
  if (tlkReviewState && $("imp-tlk-path").value.trim()) loadTlkPreview();
});
$("tlk-review-search").addEventListener("input", renderTlkReviewTable);

document.querySelectorAll("#tlk-filter-pills button[data-tlk-filter]").forEach((btn) => {
  btn.addEventListener("click", () => {
    if (!tlkReviewState) return;
    tlkReviewState.filter = btn.dataset.tlkFilter;
    renderTlkReviewTable();
  });
});

$("btn-tlk-bulk-stage").addEventListener("click", () => {
  if (!tlkReviewState) return;
  for (const it of tlkReviewState.items) {
    if (it.status === "needs_attention") it.action = "stage_draft";
  }
  renderTlkReviewTable();
});

$("btn-tlk-bulk-skip").addEventListener("click", () => {
  if (!tlkReviewState) return;
  for (const it of tlkReviewState.items) {
    if (it.status === "needs_attention") it.action = "skip";
  }
  renderTlkReviewTable();
});

$("btn-tlk-review-cancel").addEventListener("click", () => {
  tlkReviewState = null;
  $("tlk-review-section").classList.add("hidden");
});

$("tlk-review-tbody").addEventListener("click", (ev) => {
  if (!tlkReviewState) return;
  const toggleBtn = ev.target.closest(".tlk-toggle-lines");
  if (toggleBtn) {
    const rowId = Number(toggleBtn.dataset.row);
    if (tlkReviewState.expandedRows.has(rowId)) tlkReviewState.expandedRows.delete(rowId);
    else tlkReviewState.expandedRows.add(rowId);
    renderTlkReviewTable();
    return;
  }
});

$("tlk-review-tbody").addEventListener("change", (ev) => {
  if (!tlkReviewState) return;
  const target = ev.target;
  const rowId = Number(target.dataset.row);
  const it = tlkReviewState.items.find((x) => x.row_id === rowId);
  if (!it) return;

  if (target.classList.contains("tlk-item-action")) {
    it.action = target.value;
    renderTlkReviewTable();
  } else if (target.classList.contains("tlk-item-date")) {
    it.entry_date = target.value;
    evaluateTlkReviewItem(it, tlkReviewState);
    renderTlkReviewTable();
  } else if (target.classList.contains("tlk-item-desc")) {
    it.description = target.value;
  } else if (target.classList.contains("tlk-item-series")) {
    it.series_code = target.value;
    renderTlkReviewTable();
  }
});

$("btn-tlk-review-commit").addEventListener("click", async () => {
  if (!tlkReviewState) return;
  const target = $("imp-tlk-target").value.trim() || null;
  tlkImportRunning = true;
  $("btn-tlk-review-commit").disabled = true;
  try {
    const req = {
      tlk_path: tlkReviewState.tlk_path,
      target_kirja_path: target,
      sort_order: tlkReviewState.sort_order,
      separate_opening_series: tlkReviewState.separate_opening_series,
      items: tlkReviewState.items.map((it) => ({
        original_number: it.original_number,
        reference: it.reference,
        series_code: it.series_code,
        entry_date: it.entry_date,
        description: it.description,
        action: it.action,
        issue: it.issue,
        lines: filledLines(it.lines).map((l) => ({
          account_code: l.account_code,
          side: l.side,
          amount: String(l.amount),
          description: l.description || null,
        })),
      })),
    };
    let { summary: res, repeat } = await invoke("commit_tlk_review", { req });
    if (!res) {
      const ok = await invoke("ask_confirm", {
        title: "Tappio-tuonti on ehkä jo tehty",
        message:
          `Tilikaudella on jo tositteita tai luonnoksia, jotka on tuotu Tappiosta tai voivat olla tilinavaus (${repeat.earlier_imports} kpl). ` +
          "Jos tuot saman tiedoston uudelleen, tapahtumat kirjataan kahteen kertaan, eikä kirjattuja tositteita voi poistaa. " +
          "Mitään ei ole vielä tuotu.",
        confirmLabel: "Tuo silti",
      });
      if (!ok) return;
      // The backend refuses this if the ledger or the file has changed since it asked.
      ({ summary: res } = await invoke("commit_tlk_review", { req: { ...req, repeat_approval: repeat } }));
    }
    tlkReviewState = null;
    $("tlk-review-section").classList.add("hidden");
    renderTlkImportReport(res);
    const snap = await invoke("get_ledger_snapshot");
    // The import can also open another ledger, and then the entry form starts over.
    applySnapshot(snap, { preserveEntryForm: snap.file_path === snapshot?.file_path && hasEntryInput() });
    const parts = [`${res.vouchers_committed} kirjattu`];
    if (res.vouchers_staged > 0) parts.push(`${res.vouchers_staged} luonnoksiin (F8)`);
    if (res.documents_skipped > 0) parts.push(`${res.documents_skipped} ohitettu`);
    const done = `Tappio-tuonti valmis: ${parts.join(", ")}.`;
    if (pendingCapturePaths.length) {
      // Stay on this view, which shows the report of what was skipped
      await flushPendingCaptures(snap.file_path, {
        switchToDrafts: false,
        notify: (message, isError) => showToast(`${done} ${message}`, isError),
      });
    } else {
      showToast(done);
    }
  } catch (err) {
    showToast(String(err), true);
  } finally {
    tlkImportRunning = false;
    $("btn-tlk-review-commit").disabled = false;
    if (tlkReviewState) renderTlkReviewTable();
  }
});

// Bank transactions that may already be booked, with the voucher each of them looks like
function duplicatesListHtml(duplicates) {
  const items = duplicates.map((d) => {
    const amount = String(d.amount).replace(".", ",").replace("-", "−");
    return `<li>${escapeHtml(formatDateFi(d.date))} · ${escapeHtml(d.text)} · ${escapeHtml(amount)} €<br>Tosite ${escapeHtml(d.voucher)}: ${escapeHtml(d.voucher_description)}</li>`;
  });
  return `<ul>${items.join("")}</ul>`;
}

// Asks what to do with them: "skip", "book" or null, if nothing is to be booked.
function askAboutDuplicates(duplicates, total) {
  const dialog = $("duplicates-dialog");
  const fresh = total - duplicates.length;
  $("duplicates-summary").textContent =
    `${duplicates.length} / ${total} tapahtumaa näyttää samalta kuin jo kirjattu tosite: sama pankkitili, päivä ja summa.` +
    (fresh ? "" : " Uusia tapahtumia ei ole.");
  $("duplicates-list").innerHTML = duplicatesListHtml(duplicates);
  $("duplicates-skip").textContent = `Kirjaa vain uudet (${fresh} kpl)`;
  $("duplicates-skip").classList.toggle("hidden", !fresh);
  $("duplicates-book").textContent = `Kirjaa kaikki silti (${total} kpl)`;
  dialog.returnValue = "";
  return new Promise((resolve) => {
    // Also when Esc or opening another ledger closes the dialog
    dialog.addEventListener("close", () => resolve(dialog.returnValue || null), { once: true });
    dialog.showModal();
  });
}

// Books a bank statement with `commit`, which gets the user's choice about transactions that may
// already be booked. The backend books nothing before it has the choice, and asks again if there
// are new ones since. `marked` has the ones the preview showed: if one of them no longer looks
// booked, a new preview is needed. Returns null if nothing was booked.
async function bookStatement(marked, total, commit) {
  const ledgerPath = snapshot.file_path;
  let res = await commit({ ledger_path: ledgerPath, action: "ask", seen: marked });
  while (res.possible_duplicates.length) {
    const seen = res.possible_duplicates;
    const action = await askAboutDuplicates(seen, total);
    if (!action) return null;
    res = await commit({ ledger_path: ledgerPath, action, seen });
  }
  return res;
}

function skippedDuplicatesNote(res) {
  return res.duplicates_skipped > 0
    ? ` · ${res.duplicates_skipped} ohitettiin, koska ne on ehkä jo kirjattu`
    : "";
}

// =========================================================================
// Configurable CSV Bank Statement Importer (Tappio-inspired review table)
// =========================================================================

let csvInspection = null;
// Selvittelytili: bank transactions that nobody has classified are booked here
const UNCLASSIFIED_ACCOUNT = "2990";

// What the statement under review is booked with, besides its rows
let reviewedStatement = null;

function populateCsvColumnSelect(selectId, headers, sampleRow, selectedIndex, required = false) {
  const sel = $(selectId);
  sel.innerHTML = "";
  if (!required) {
    const empty = document.createElement("option");
    empty.value = "";
    empty.textContent = "— (ei käytössä)";
    sel.appendChild(empty);
  }
  headers.forEach((h, idx) => {
    const sample = (sampleRow && sampleRow[idx] ? sampleRow[idx].trim() : "").slice(0, 26);
    const opt = document.createElement("option");
    opt.value = String(idx);
    opt.textContent = sample ? `${h} (esim. ${sample})` : h;
    if (selectedIndex === idx) opt.selected = true;
    sel.appendChild(opt);
  });
}

function parseOptionalIndex(selectId) {
  const val = $(selectId).value;
  return val === "" ? null : parseInt(val, 10);
}

function renderCsvSampleTable(inspection) {
  const thead = $("csv-sample-thead");
  const tbody = $("csv-sample-tbody");
  thead.innerHTML = `<tr>${inspection.headers
    .map((h, i) => `<th><span class="muted">[${i}]</span> ${escapeHtml(h)}</th>`)
    .join("")}</tr>`;
  tbody.innerHTML = inspection.sample_rows
    .slice(0, 3)
    .map(
      (row) =>
        `<tr>${inspection.headers
          .map((_, i) => `<td>${escapeHtml((row[i] || "").trim())}</td>`)
          .join("")}</tr>`
    )
    .join("");
}

// Each bank transaction is one row. An open line editor is a separate row after it.
function csvEventRows() {
  return Array.from($("csv-events-tbody").children).filter((tr) => tr.classList.contains("csv-event-row"));
}

// The marks of the preview that are still about the rows as they are now, with the place of each row
// in the request. An edited row is compared again when booking.
function csvMarkedDuplicates(rows) {
  return rows.flatMap((tr, index) =>
    csvMarkIsAboutRow(tr) && !tr.customLines && tr.markedFields === csvMarkFields(tr)
      ? [{ ...tr.possibleDuplicate, index }]
      : [],
  );
}

// Whether the row still has the date and amount of its mark, however they are written
function csvMarkIsAboutRow(tr) {
  const mark = tr.possibleDuplicate;
  const cents = (raw) => String(parseEurToCentsExact(raw)).replace("-", "");
  return (
    Boolean(mark) &&
    parseFiDateToIso(tr.querySelector(".csv-ev-date").value) === mark.date &&
    cents(tr.querySelector(".csv-ev-amount").value) === cents(mark.amount)
  );
}

// The other fields a transaction is recognized by. The bank account of an incoming one is on the
// debit side.
function csvMarkFields(tr) {
  const bank = tr.dataset.direction === "CRDT" ? ".csv-ev-target" : ".csv-ev-source";
  return JSON.stringify([".csv-ev-ref", bank].map((sel) => tr.querySelector(sel).value.trim()));
}

function csvRowIsMarkedDuplicate(tr) {
  return Boolean(tr.querySelector(".csv-duplicate-pill:not(.hidden)"));
}

// The reason why the ledger refuses the row, shown below it until the row is changed. Booking
// checks every row again.
function showCsvRowBlocked(tr, reason) {
  const row = document.createElement("tr");
  row.id = `csv-blocked-${tr.dataset.rowNumber}`;
  row.className = "csv-blocked-row";
  row.innerHTML = `<td colspan="${tr.children.length}">Ei voi kirjata: ${escapeHtml(reason)}</td>`;
  tr.blockedRow = row;
  tr.after(row);
  tr.querySelector(".csv-ev-remove").setAttribute("aria-describedby", row.id);
}

function clearCsvRowBlocked(tr) {
  if (!tr.blockedRow) return;
  tr.blockedRow.remove();
  tr.blockedRow = null;
  tr.querySelector(".csv-ev-remove").removeAttribute("aria-describedby");
  updateCsvStagingSummary();
}

function updateCsvStagingBadge() {
  const rows = csvEventRows();
  const unclassified = rows.filter((tr) => {
    const contra = tr.dataset.direction === "CRDT" ? ".csv-ev-source" : ".csv-ev-target";
    // Edited lines can have several accounts, see updateCsvLinesState
    return tr.querySelector(contra).value.split("+").some((code) => code.trim() === UNCLASSIFIED_ACCOUNT);
  }).length;
  const note = unclassified ? ` · ${unclassified} tilillä ${UNCLASSIFIED_ACCOUNT}` : "";
  $("csv-staging-summary").textContent = `${rows.length} tapahtumaa valmiina${note}`;
  updateCsvSuggestButton();
}

function updateCsvStagingSummary() {
  const rows = csvEventRows();
  const count = rows.length;
  const duplicates = rows.filter(csvRowIsMarkedDuplicate).length;
  const blocked = rows.filter((tr) => tr.blockedRow).length;
  $("csv-blocked-notice").textContent = `${blocked} tapahtumaa ei voi kirjata. Syy on tapahtuman alla. Muuta tai poista rivi, tai korjaa syy ja esikatsele tiliote uudelleen.`;
  $("csv-blocked-notice").classList.toggle("hidden", !blocked);
  $("csv-duplicate-notice").textContent = `${duplicates} tapahtumaa on ehkä jo kirjattu. Ne on merkitty taulukkoon, ja voit jättää ne pois, kun kirjaat.`;
  $("csv-duplicate-notice").classList.toggle("hidden", !duplicates);
  updateCsvStagingBadge();
  $("btn-csv-commit").textContent = `Kirjaa tapahtumat kirjanpitoon (${count} kpl)`;
  $("btn-csv-commit").disabled = count === 0;
}

async function inspectCsvStatement() {
  const csvPath = $("imp-csv-path").value.trim();
  if (!csvPath) return showToast("Valitse ensin CSV-tiedosto.", true);
  const delim = $("csv-delimiter").value || null;
  const hasHeader = $("csv-has-header").checked;
  try {
    const info = await invoke("inspect_csv_statement", {
      csvPath,
      delimiter: delim,
      hasHeader,
    });
    csvInspection = info;
    const delimLabel = info.delimiter === "\t" ? "Tab" : `'${info.delimiter}'`;
    const badge = $("csv-meta-badge");
    badge.textContent = `${info.encoding} · Erotin: ${delimLabel} · ${info.total_rows} riviä`;
    badge.classList.remove("hidden");

    const sampleRow = info.sample_rows[0] || [];
    const m = info.suggested_mapping;
    populateCsvColumnSelect("csv-col-date", info.headers, sampleRow, m.date_column, true);
    populateCsvColumnSelect("csv-col-amount", info.headers, sampleRow, m.amount_column);
    populateCsvColumnSelect("csv-col-debit", info.headers, sampleRow, m.debit_column);
    populateCsvColumnSelect("csv-col-credit", info.headers, sampleRow, m.credit_column);
    populateCsvColumnSelect("csv-col-direction", info.headers, sampleRow, m.direction_column);
    populateCsvColumnSelect("csv-col-counterparty", info.headers, sampleRow, m.counterparty_column);
    populateCsvColumnSelect("csv-col-description", info.headers, sampleRow, m.description_column);
    populateCsvColumnSelect("csv-col-type", info.headers, sampleRow, m.transaction_type_column);
    populateCsvColumnSelect("csv-col-reference", info.headers, sampleRow, m.reference_column);

    renderCsvSampleTable(info);
    $("csv-mapping-section").classList.remove("hidden");
    $("csv-staging-section").classList.add("hidden");
  } catch (err) {
    showToast(String(err), true);
  }
}

// Whether the row still pays the invoice of the preview: with another amount it doesn't
function csvRowPaysInvoice(tr) {
  return Boolean(tr.matchedInvoice) && !csvFieldIsChanged(tr, ".csv-ev-amount");
}

// What an earlier voucher suggests for a row
const CSV_HISTORY_FIELDS = [".csv-ev-vat", ".csv-ev-source", ".csv-ev-target", ".csv-ev-vat-acct"];

// Whether the row still has the accounts and VAT that an earlier voucher or the model suggested
function csvFollowsHistory(tr) {
  return !CSV_HISTORY_FIELDS.some((sel) => csvFieldIsChanged(tr, sel));
}

function updateCsvHistoryPill(tr) {
  const pill = tr.querySelector(".csv-history-pill");
  if (pill) pill.classList.toggle("hidden", Boolean(tr.customLines) || !csvFollowsHistory(tr));
}

function watchCsvHistoryPill(tr) {
  const updatePill = () => updateCsvHistoryPill(tr);
  for (const sel of CSV_HISTORY_FIELDS) {
    tr.querySelector(sel).addEventListener("input", updatePill);
    tr.querySelector(sel).addEventListener("change", updatePill);
  }
}

// The same amount written in another way, such as 225,5 and 225,50, is not a change.
function csvFieldIsChanged(tr, sel) {
  const { value, defaultValue } = tr.querySelector(sel);
  if (sel !== ".csv-ev-amount") return value !== defaultValue;
  return String(parseEurToCentsExact(value)) !== String(parseEurToCentsExact(defaultValue));
}

// kirja finds a partial payment of an invoice by the start of its description, so that stays also when
// the rest is edited. With another reference the row is not a payment of the invoice.
function csvDescription(tr) {
  const { value, defaultValue } = tr.querySelector(".csv-ev-desc");
  const text = value.trim();
  const partialStart = /^Osasuoritus\/erotus Lasku #\d+/;
  const start = defaultValue.match(partialStart)?.[0];
  // The user may have chosen another invoice with the same reference.
  if (!start || !text || partialStart.test(text)) return text;
  const ref = tr.querySelector(".csv-ev-ref");
  const same = (raw) => raw.replace(/\s/g, "").replace(/^0+/, "").toUpperCase();
  return same(ref.value) === same(ref.defaultValue) ? `${start} — ${text}` : text;
}

function csvEventPayload(tr) {
  const custom = Boolean(tr.customLines);
  const invoice = csvRowPaysInvoice(tr) ? tr.matchedInvoice : null;
  const vat = tr.querySelector(".csv-ev-vat");
  return {
    row_number: parseInt(tr.dataset.rowNumber, 10),
    transaction_label: tr.dataset.txLabel || "",
    direction: tr.dataset.direction,
    entry_date: requireDateInputIso(
      tr.querySelector(".csv-ev-date"),
      `rivin ${tr.dataset.rowNumber} päivämäärä`
    ),
    gross_amount: tr.querySelector(".csv-ev-amount").value.trim(),
    vat_rate: vat.value.trim() || "0",
    // The code of the matched invoice holds until the rate is changed, and a suggested one until
    // its accounts are changed too
    vat_code:
      vat.value === vat.defaultValue && (!(tr.event.history_voucher || tr.isFromModel) || csvFollowsHistory(tr)) ? tr.vatCode : null,
    source_account: tr.querySelector(".csv-ev-source").value.trim(),
    target_account:
      tr.matchedPayroll && !custom
        ? tr.matchedPayroll.lines[0].account_code
        : tr.querySelector(".csv-ev-target").value.trim(),
    vat_account: tr.querySelector(".csv-ev-vat-acct").value.trim() || null,
    description: csvDescription(tr),
    reference: tr.querySelector(".csv-ev-ref").value.trim() || null,
    statement_text: tr.statementText,
    matched_invoice_id: invoice ? invoice.id : null,
    matched_invoice_basis: invoice ? invoice.basis : null,
    partial_invoice_id: tr.partialInvoiceId || (invoice ? null : tr.receivableInvoiceId),
    matched_invoice_lines: custom ? null : tr.invoiceLines || null,
    // Edited lines are booked as they are, without the match
    matched_payroll: custom ? null : tr.matchedPayroll || null,
    lines: custom ? filledLines(tr.lines) : null,
  };
}

// The fields a voucher's lines are made from until the lines themselves are edited
const CSV_QUICK_FIELDS = [".csv-ev-amount", ".csv-ev-vat", ".csv-ev-source", ".csv-ev-target", ".csv-ev-vat-acct"];

function checkCsvLines(lines) {
  const accountMap = new Map((snapshot ? snapshot.accounts : []).map((a) => [a.code, a]));
  const check = checkPostingLines(lines, accountMap);
  const diff = check.debitCents - check.creditCents;
  let balanceIssue = null;
  if (lines.some((l) => !(parseEurToCentsExact(l.amount) > 0))) {
    balanceIssue = "Virheellinen summa";
  } else if (diff !== 0n) {
    balanceIssue = `Erotus ${formatExactCents(diff)} €`;
  } else if (lines.length < 2) {
    balanceIssue = "Vähintään 2 vientiriviä";
  }
  return { ...check, issue: balanceIssue || check.accountIssue };
}

function updateCsvLinesState(tr) {
  const custom = Boolean(tr.customLines);
  tr.querySelector(".csv-ev-lines").textContent = tr.editorRow
    ? "Piilota"
    : custom
      ? `Muokkaa (${tr.lines.length})`
      : "Muokkaa";
  const pill = tr.querySelector(".csv-payroll-pill");
  if (pill) pill.classList.toggle("hidden", custom);
  updateCsvHistoryPill(tr);
  if (custom) {
    const codes = (side) =>
      [...new Set(tr.lines.filter((l) => l.side === side && l.account_code).map((l) => l.account_code))].join(" + ");
    tr.querySelector(".csv-ev-source").value = codes("credit");
    tr.querySelector(".csv-ev-target").value = codes("debit");
    tr.querySelector(".csv-ev-vat").value = "";
    tr.querySelector(".csv-ev-vat-acct").value = "";
  }
  if (tr.editorRow) tr.editorRow.querySelector(".csv-lines-reset").classList.toggle("hidden", !custom);
  updateCsvStagingBadge();
}

function markCsvLinesCustom(tr) {
  if (tr.customLines) return;
  tr.customLines = true;
  clearCsvRowBlocked(tr);
  tr.quickValues = CSV_QUICK_FIELDS.map((sel) => tr.querySelector(sel).value);
  for (const sel of CSV_QUICK_FIELDS) tr.querySelector(sel).disabled = true;
}

function closeCsvLineEditor(tr) {
  if (tr.editorRow) tr.editorRow.remove();
  tr.editorRow = null;
  updateCsvLinesState(tr);
}

function resetCsvLines(tr) {
  tr.customLines = false;
  CSV_QUICK_FIELDS.forEach((sel, i) => {
    const input = tr.querySelector(sel);
    input.value = tr.quickValues[i];
    input.disabled = false;
  });
  openCsvLineEditor(tr);
}

function renderCsvLineEditor(tr) {
  if (tr.editorRow) tr.editorRow.remove();
  const row = document.createElement("tr");
  row.className = "line-editor-row csv-editor-row";
  row.innerHTML = '<td colspan="11"></td>';
  tr.after(row);
  tr.editorRow = row;
  createLineEditor(row.firstElementChild, {
    lines: () => tr.lines,
    check: checkCsvLines,
    beforeEdit: () => markCsvLinesCustom(tr),
    onInput: () => updateCsvLinesState(tr),
    onChange: () => {},
    vat: true,
    minLines: 2,
    accounts: "ledger",
    buttons:
      '<button type="button" class="btn btn-ghost csv-lines-reset" title="Hylkää rivien muutokset">Palauta</button>',
  });
  row.addEventListener("click", (ev) => {
    if (ev.target.closest(".csv-lines-reset")) resetCsvLines(tr);
  });
  updateCsvLinesState(tr);
}

// Show the lines this row would be booked with. Rust splits the VAT and the payroll payment.
async function openCsvLineEditor(tr) {
  if (tr.customLines) return renderCsvLineEditor(tr);
  // Lines made from the old field values must not be edited while the new ones load
  if (tr.editorRow) tr.editorRow.inert = true;
  const request = (tr.linesRequest || 0) + 1;
  tr.linesRequest = request;
  tr.linesPending = true;
  try {
    const lines = await invoke("get_csv_event_lines", { event: csvEventPayload(tr) });
    if (tr.linesRequest !== request || !tr.isConnected) return;
    tr.linesPending = false;
    tr.lines = lines.map((l) => ({
      account_code: l.account_code,
      side: l.side,
      amount: String(l.amount).replace(".", ","),
      description: l.description || "",
      vat_code: l.vat_code || null,
      vat_rate: l.vat_rate || null,
      vat_amount: l.vat_amount || null,
    }));
    renderCsvLineEditor(tr);
  } catch (err) {
    if (tr.linesRequest !== request || !tr.isConnected) return;
    tr.linesPending = false;
    closeCsvLineEditor(tr);
    showToast(err.message || String(err), true);
  }
}

// When the row that pays an invoice is removed, another payment of the same invoice gets its match,
// unless that one has been edited.
function handOverInvoiceMatch(removed) {
  const { event } = removed;
  if (!event.matched_invoice_id) return;
  const others = csvEventRows().filter((tr) => tr.event.same_payment_as === event.row_number);
  const next = others.find(
    (tr) =>
      !tr.customLines &&
      ![...CSV_QUICK_FIELDS, ".csv-ev-date", ".csv-ev-desc", ".csv-ev-ref"].some((sel) => csvFieldIsChanged(tr, sel))
  );
  if (!next) return;
  const { row_number, transaction_label, entry_date, statement_text, possible_duplicate } = next.event;
  // Neither row's reason fits the new lines. Booking checks them, as after any change to a row.
  const own = { row_number, transaction_label, entry_date, statement_text, possible_duplicate, blocked: null };
  for (const tr of others) tr.event = { ...tr.event, same_payment_as: row_number };
  const place = document.createComment("");
  next.before(place);
  closeCsvLineEditor(next);
  if (next.blockedRow) next.blockedRow.remove();
  next.remove();
  const tr = appendCsvEventRow({ ...event, ...own });
  place.replaceWith(tr);
  if (tr.blockedRow) tr.after(tr.blockedRow);
}

function appendCsvEventRow(ev) {
  const tr = document.createElement("tr");
  tr.event = ev;
  tr.className = "csv-event-row";
  tr.dataset.rowNumber = String(ev.row_number);
  tr.dataset.direction = ev.direction;
  tr.dataset.txLabel = ev.transaction_label;
  tr.matchedInvoice = ev.matched_invoice_id ? { id: ev.matched_invoice_id, basis: ev.matched_invoice_basis || null } : null;
  tr.invoiceLines = ev.matched_invoice_lines || null;
  tr.partialInvoiceId = ev.partial_invoice_id || null;
  // With another amount it is a partial payment of the receivable, see csvEventPayload
  const isReceivable = (ev.matched_invoice_basis || "").startsWith("booked:");
  tr.receivableInvoiceId = isReceivable ? ev.matched_invoice_id : null;
  tr.vatCode = ev.vat_code || null;
  tr.statementText = ev.statement_text || null;

  const isIncoming = ev.direction === "CRDT";
  const dirPill = isIncoming
    ? '<span class="dir-pill crdt">+ Saapuva</span>'
    : '<span class="dir-pill dbit">− Lähtevä</span>';
  let invMatchPill = "";
  if (ev.matched_invoice_id && ev.matched_invoice_number) {
    invMatchPill = `<span class="inv-badge inv-badge-paid csv-invoice-pill" title="${escapeHtml(ev.match_note || "")}">Lasku #${escapeHtml(String(ev.matched_invoice_number))}</span>`;
  } else if (ev.match_note && ev.matched_invoice_number) {
    invMatchPill = `<span class="inv-badge inv-badge-draft" title="${escapeHtml(ev.match_note)}">Viite #${escapeHtml(String(ev.matched_invoice_number))} (erotus)</span>`;
  }
  if (ev.matched_payroll) {
    invMatchPill = `<span class="inv-badge inv-badge-paid csv-payroll-pill" title="${escapeHtml(ev.match_note || "")}">Palkka ${escapeHtml(ev.matched_payroll.voucher_number)}</span>`;
  } else if (ev.match_note && !ev.matched_invoice_number) {
    invMatchPill = `<span class="inv-badge inv-badge-draft" title="${escapeHtml(ev.match_note)}">Tarkista tili</span>`;
  }
  // The account and VAT are a guess, so it names the voucher they are from
  const history = ev.history_voucher;
  const historyPill = history
    ? `<span class="inv-badge inv-badge-issued csv-history-pill" title="${escapeHtml(`Tili ja ALV samoin kuin tositteella ${history.voucher} (${formatDateFi(history.entry_date)}): ${history.description}`)}">Kuten ${escapeHtml(history.voucher)}</span>`
    : "";
  const duplicatePill = ev.possible_duplicate
    ? `<span class="inv-badge inv-badge-draft csv-duplicate-pill" title="${escapeHtml(ev.possible_duplicate.voucher_description)}">Ehkä jo kirjattu: ${escapeHtml(ev.possible_duplicate.voucher)}</span>`
    : "";
  // One payment can settle several accounts, e.g. withheld tax and health insurance
  const targetText = ev.matched_payroll
    ? ev.matched_payroll.lines.map((l) => l.account_code).join(" + ")
    : ev.target_account;
  // The payment of an invoice can credit several accounts and VAT codes, shown under Muokkaa
  // Without the lines the row can't be booked, and the reason is shown under it.
  const sourceText = ev.needs_invoice_lines && ev.matched_invoice_lines
    ? [...new Set(ev.matched_invoice_lines.filter((l) => l.side === "credit").map((l) => l.account_code))].join(" + ")
    : ev.source_account;
  const amountFi = String(ev.gross_amount).replace(".", ",");
  const vatFi = ev.needs_invoice_lines ? "" : String(ev.vat_rate).replace(".", ",");

  tr.innerHTML = `
    <td>
      <div class="csv-tx-cell">
        ${dirPill}
        ${invMatchPill}
        ${historyPill}
        ${duplicatePill}
        <span class="csv-tx-label">${escapeHtml(ev.transaction_label)}</span>
      </div>
    </td>
    <td><input type="text" class="csv-ev-date fi-date" aria-label="Päivämäärä" data-fi-date placeholder="pp.kk.vvvv" inputmode="numeric" autocomplete="off" value="${escapeHtml(formatDateFi(ev.entry_date))}" /></td>
    <td><input type="text" class="csv-ev-amount num" aria-label="Summa €" value="${escapeHtml(amountFi)}" /></td>
    <td><input type="text" class="csv-ev-vat num" aria-label="ALV-%" list="csv-vat-rates" value="${escapeHtml(vatFi)}" /></td>
    <td><input type="text" class="csv-ev-source" aria-label="Lähdetili (K)" data-accounts="ledger" ${ACCOUNT_FIELD_ATTRS} value="${escapeHtml(sourceText)}" /></td>
    <td><input type="text" class="csv-ev-target" aria-label="Kohdetili (D)" data-accounts="ledger" ${ACCOUNT_FIELD_ATTRS} value="${escapeHtml(targetText)}" /></td>
    <td><input type="text" class="csv-ev-vat-acct" aria-label="ALV-tili" data-accounts="ledger" ${ACCOUNT_FIELD_ATTRS} value="${escapeHtml(ev.vat_account || "")}" placeholder="—" /></td>
    <td><input type="text" class="csv-ev-desc" aria-label="Selite" value="${escapeHtml(ev.description)}" /></td>
    <td><input type="text" class="csv-ev-ref" aria-label="Viite" value="${escapeHtml(ev.reference || "")}" placeholder="—" /></td>
    <td><button type="button" class="btn btn-ghost btn-sm csv-ev-lines" title="Muokkaa debet- ja kredit-rivejä">Muokkaa</button></td>
    <td><button type="button" class="btn-icon csv-ev-remove" title="Poista rivi tuonnista" aria-label="Poista rivi tuonnista">&times;</button></td>
  `;

  const vatInput = tr.querySelector(".csv-ev-vat");
  const vatAcctInput = tr.querySelector(".csv-ev-vat-acct");
  vatInput.addEventListener("change", () => {
    const raw = vatInput.value.trim().replace(",", ".");
    const num = Number(raw);
    if (!raw || Number.isNaN(num) || num <= 0) {
      vatAcctInput.value = "";
    } else if (!vatAcctInput.value.trim()) {
      vatAcctInput.value = isIncoming
        ? $("csv-vat-credit-acct").value.trim()
        : $("csv-vat-debit-acct").value.trim();
    }
  });

  if (ev.matched_payroll) {
    tr.matchedPayroll = ev.matched_payroll;
    const targetInput = tr.querySelector(".csv-ev-target");
    // The match holds only for this date, amount and these accounts
    const dropMatch = () => {
      if (!tr.matchedPayroll) return;
      tr.matchedPayroll = null;
      tr.querySelector(".csv-payroll-pill").remove();
      if (tr.customLines) {
        // Shown again if the line edits are undone
        tr.quickValues[CSV_QUICK_FIELDS.indexOf(".csv-ev-target")] = ev.target_account;
      } else if (targetInput.value === targetText) {
        targetInput.value = ev.target_account;
      }
      if ((tr.editorRow || tr.linesPending) && !tr.customLines) openCsvLineEditor(tr);
    };
    for (const el of [targetInput, tr.querySelector(".csv-ev-amount"), vatInput, tr.querySelector(".csv-ev-date")]) {
      el.addEventListener("input", dropMatch);
      el.addEventListener("change", dropMatch);
    }
  }

  if (tr.matchedInvoice) {
    const sourceInput = tr.querySelector(".csv-ev-source");
    const pill = tr.querySelector(".csv-invoice-pill");
    // The lines of the invoice hold only for the fields they were made for. While they are changed,
    // the row is booked with its own fields.
    const { matchedInvoice, invoiceLines } = tr;
    let sourceIsReset = false;
    const onEdit = ({ target }) => {
      if (target === sourceInput) sourceIsReset = false;
      if (!tr.customLines) {
        const isChanged = CSV_QUICK_FIELDS.some(
          (sel) => csvFieldIsChanged(tr, sel) && !(sel === ".csv-ev-source" && sourceIsReset)
        );
        tr.invoiceLines = isChanged ? null : invoiceLines;
        if (ev.needs_invoice_lines) {
          // One account and VAT rate are not the payment of this invoice
          tr.matchedInvoice = isChanged ? null : matchedInvoice;
          if (isChanged && sourceInput.value === sourceText) {
            sourceInput.value = ev.source_account;
            sourceIsReset = true;
          } else if (!isChanged) {
            sourceInput.value = sourceText;
            sourceIsReset = false;
          }
        }
      }
      pill.classList.toggle("hidden", !csvRowPaysInvoice(tr));
    };
    for (const sel of CSV_QUICK_FIELDS) {
      tr.querySelector(sel).addEventListener("input", onEdit);
      tr.querySelector(sel).addEventListener("change", onEdit);
    }
  }

  if (history) watchCsvHistoryPill(tr);

  if (ev.possible_duplicate) {
    tr.possibleDuplicate = ev.possible_duplicate;
    tr.markedFields = csvMarkFields(tr);
    // The mark is about this date and amount. Booking compares the edited row again.
    const updateMark = () => {
      const pill = tr.querySelector(".csv-duplicate-pill");
      const hidden = !csvMarkIsAboutRow(tr);
      // Leaving a field by clicking the booking button must not redraw the button: WebKit would
      // drop the click.
      if (pill.classList.contains("hidden") === hidden) return;
      pill.classList.toggle("hidden", hidden);
      updateCsvStagingSummary();
    };
    for (const sel of [".csv-ev-date", ".csv-ev-amount"]) {
      tr.querySelector(sel).addEventListener("input", updateMark);
      tr.querySelector(sel).addEventListener("change", updateMark);
    }
  }

  tr.querySelector(".csv-ev-lines").addEventListener("click", () => {
    if (tr.editorRow) {
      tr.linesRequest = (tr.linesRequest || 0) + 1;
      tr.linesPending = false;
      closeCsvLineEditor(tr);
    } else {
      openCsvLineEditor(tr);
    }
  });
  // Registered last, so that the VAT account and a dropped match are already updated
  for (const sel of CSV_QUICK_FIELDS) {
    tr.querySelector(sel).addEventListener("input", updateCsvStagingBadge);
    tr.querySelector(sel).addEventListener("change", () => {
      updateCsvStagingBadge();
      if (tr.editorRow || tr.linesPending) openCsvLineEditor(tr);
    });
  }

  tr.querySelector(".csv-ev-remove").addEventListener("click", () => {
    const index = csvEventRows().indexOf(tr);
    if (tr.editorRow) tr.editorRow.remove();
    if (tr.blockedRow) tr.blockedRow.remove();
    tr.remove();
    handOverInvoiceMatch(tr);
    const rows = csvEventRows();
    const next = rows[index] || rows[index - 1];
    if (next) next.querySelector(".csv-ev-remove").focus();
    updateCsvStagingSummary();
  });

  $("csv-events-tbody").appendChild(tr);
  enhanceFiDateInput(tr.querySelector(".csv-ev-date"));
  if (ev.blocked) {
    showCsvRowBlocked(tr, ev.blocked);
    for (const sel of [".csv-ev-date", ...CSV_QUICK_FIELDS]) {
      const field = tr.querySelector(sel);
      const shown = field.value;
      const onEdit = () => field.value !== shown && clearCsvRowBlocked(tr);
      field.addEventListener("input", onEdit);
      field.addEventListener("change", onEdit);
    }
  }
  return tr;
}

$("btn-browse-csv").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_open_file", {
      title: "Valitse pankin CSV-tiliote",
      filterName: "CSV-tiliote",
      extensions: ["csv", "tsv", "txt"],
    });
    if (picked) {
      $("imp-csv-path").value = picked;
      await inspectCsvStatement();
    }
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-inspect-csv").addEventListener("click", inspectCsvStatement);
$("csv-delimiter").addEventListener("change", () => {
  if ($("imp-csv-path").value.trim()) inspectCsvStatement();
});
$("csv-has-header").addEventListener("change", () => {
  if ($("imp-csv-path").value.trim()) inspectCsvStatement();
});

// Keep single signed amount vs split debit/credit mutually exclusive
$("csv-col-amount").addEventListener("change", () => {
  if ($("csv-col-amount").value !== "") {
    $("csv-col-debit").value = "";
    $("csv-col-credit").value = "";
  }
});
$("csv-col-debit").addEventListener("change", () => {
  if ($("csv-col-debit").value !== "") $("csv-col-amount").value = "";
});
$("csv-col-credit").addEventListener("change", () => {
  if ($("csv-col-credit").value !== "") $("csv-col-amount").value = "";
});

// A slow answer to an earlier preview must not replace the rows of a newer one.
let statementPreviewId = 0;

// Shows the transactions of a previewed statement for review, in the card of its file
function showStatementReview(res, pathInputId, statement, ledgerPath) {
  // Another ledger was opened from the OS meanwhile. The rows were matched with the old one.
  if (snapshot.file_path !== ledgerPath) {
    return showToast("Kirjanpito vaihtui. Lue tiliote uudelleen.", true);
  }
  const tbody = $("csv-events-tbody");
  tbody.innerHTML = "";
  reviewedStatement = statement;
  for (const ev of res.events) {
    appendCsvEventRow(ev);
  }

  const notice = $("csv-skipped-notice");
  if (res.skipped_rows && res.skipped_rows.length > 0) {
    const details = res.skipped_rows
      .slice(0, 5)
      .map((s) => `rivi ${s.row_number}: ${s.reason}`)
      .join(" · ");
    notice.textContent = `Ohitettiin ${res.skipped_rows.length} riviä (${details}${res.skipped_rows.length > 5 ? " …" : ""}).`;
    notice.classList.remove("hidden");
  } else {
    notice.classList.add("hidden");
  }

  updateCsvStagingSummary();
  const matched = [];
  if (res.matched_invoice_count > 0) matched.push(`${res.matched_invoice_count} avointa laskua`);
  if (res.matched_payroll_count > 0) matched.push(`${res.matched_payroll_count} palkkoihin liittyvää maksua`);
  const messages = [];
  if (matched.length) messages.push(`Täsmäytettiin automaattisesti ${matched.join(" ja ")}.`);
  if (res.history_suggestion_count > 0) {
    const open = res.open_account_count
      ? ` Tili puuttuu vielä ${res.open_account_count} tapahtumalta.`
      : "";
    messages.push(
      `Tili ehdotettu ${res.history_suggestion_count} tapahtumalle aiempien tositteiden perusteella. Tarkista ehdotukset.${open}`
    );
  }
  if (messages.length) showToast(messages.join(" "));
  $("csv-staging-step").classList.toggle("hidden", Boolean(statement.camt));
  $(pathInputId).closest(".card").append($("csv-staging-section"));
  $("csv-staging-section").classList.remove("hidden");
  refreshModelStatus();
  $("csv-staging-section").scrollIntoView({ behavior: "smooth", block: "start" });
}

$("btn-camt-preview").addEventListener("click", async () => {
  if (!activeFiscalYear()) return showToast("Avaa .kirja-tiedosto ensin.", true);
  const xmlPath = $("imp-camt-path").value.trim();
  if (!xmlPath) return showToast("Valitse CAMT.053 XML -tiedosto ensin.", true);
  let previewId;
  try {
    const request = {
      xml_path: xmlPath,
      bank_account: requireInput($("imp-camt-bank"), "Pankkitili"),
      default_contra: requireInput($("imp-camt-contra"), "Vastatili"),
      rules: [],
    };
    previewId = ++statementPreviewId;
    const ledgerPath = snapshot.file_path;
    const res = await invoke("preview_camt_statement", { req: request });
    // The backend books the rows only if the file and its matches are still those of this preview.
    const camt = { request, plan_sha256: res.plan_sha256 };
    if (previewId !== statementPreviewId) return;
    showStatementReview(res, "imp-camt-path", { bank_account: request.bank_account, camt }, ledgerPath);
  } catch (err) {
    if (previewId !== undefined && previewId !== statementPreviewId) return;
    showToast(err instanceof Error ? err.message : String(err), true);
  }
});

$("btn-csv-preview").addEventListener("click", async () => {
  if (!activeFiscalYear()) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
  const csvPath = $("imp-csv-path").value.trim();
  if (!csvPath || !csvInspection) {
    return showToast("Valitse ja lue CSV-tiedosto ensin.", true);
  }
  const amountCol = parseOptionalIndex("csv-col-amount");
  const debitCol = parseOptionalIndex("csv-col-debit");
  const creditCol = parseOptionalIndex("csv-col-credit");
  if (amountCol === null && debitCol === null && creditCol === null) {
    return showToast("Valitse joko Summa-sarake tai Debet/Kredit-sarakkeet.", true);
  }

  const delimVal = $("csv-delimiter").value;
  const mapping = {
    date_column: parseInt($("csv-col-date").value, 10),
    amount_column: amountCol,
    debit_column: debitCol,
    credit_column: creditCol,
    direction_column: parseOptionalIndex("csv-col-direction"),
    counterparty_column: parseOptionalIndex("csv-col-counterparty"),
    description_column: parseOptionalIndex("csv-col-description"),
    transaction_type_column: parseOptionalIndex("csv-col-type"),
    reference_column: parseOptionalIndex("csv-col-reference"),
    has_header: $("csv-has-header").checked,
    delimiter: delimVal === "tab" ? "\t" : delimVal || csvInspection.delimiter,
  };

  let previewId;
  try {
    const bankAccount = requireInput($("csv-bank-acct"), "Pankkitili");
    const creditAccount = requireInput($("csv-credit-acct"), "Vastatili, saapuvat");
    const debitAccount = requireInput($("csv-debit-acct"), "Vastatili, lähtevät");
    const defaultVat = $("csv-default-vat").value.trim() || "0";
    // The VAT accounts are used only with a default VAT rate.
    const vatAccount = (id, label) =>
      /^0*([.,]0*)?$/.test(defaultVat) ? $(id).value.trim() : requireInput($(id), label);
    previewId = ++statementPreviewId;
    const ledgerPath = snapshot.file_path;
    const res = await invoke("preview_csv_statement", {
      req: {
        csv_path: csvPath,
        series_code: $("csv-series").value || null,
        mapping,
        bank_account: bankAccount,
        credit_account: creditAccount,
        debit_account: debitAccount,
        vat_debit_account: vatAccount("csv-vat-debit-acct", "ALV-saamiset (osto)"),
        vat_credit_account: vatAccount("csv-vat-credit-acct", "ALV-velka (myynti)"),
        default_vat_rate: defaultVat,
        rules: [],
      },
    });

    if (previewId !== statementPreviewId) return;
    showStatementReview(res, "imp-csv-path", { bank_account: bankAccount }, ledgerPath);
  } catch (err) {
    if (previewId !== undefined && previewId !== statementPreviewId) return;
    showToast(err instanceof Error ? err.message : String(err), true);
  }
});

$("btn-csv-reset").addEventListener("click", () => {
  $("csv-events-tbody").innerHTML = "";
  $("csv-staging-section").classList.add("hidden");
  $("csv-skipped-notice").classList.add("hidden");
});

let statementBooking = false;

$("btn-csv-commit").addEventListener("click", async () => {
  // The table stays open while it is booked, and must not be booked twice.
  if (statementBooking) return;
  statementBooking = true;
  try {
    await bookReviewedStatement();
  } finally {
    statementBooking = false;
  }
});

async function bookReviewedStatement() {
  if (!activeFiscalYear()) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);

  const rows = csvEventRows();
  if (!rows.length) return showToast("Ei kirjattavia tapahtumia.", true);
  for (const tr of rows) {
    const issue = tr.customLines ? checkCsvLines(filledLines(tr.lines)).issue : null;
    if (!issue) continue;
    if (!tr.editorRow) renderCsvLineEditor(tr);
    tr.editorRow.scrollIntoView({ block: "center" });
    return showToast(`Rivi ${tr.dataset.rowNumber}: ${issue}`, true);
  }

  // One that may already be booked can still be left out in the question about those.
  const blocked = rows.find((tr) => tr.blockedRow && !csvRowIsMarkedDuplicate(tr));
  if (blocked) {
    blocked.scrollIntoView({ block: "center" });
    blocked.querySelector(".csv-ev-remove").focus({ preventScroll: true });
    return showToast(`Rivi ${blocked.dataset.rowNumber}: ${blocked.blockedRow.textContent}`, true);
  }

  // Everything is read before the questions, so that what is booked is what was submitted.
  let events;
  try {
    events = rows.map(csvEventPayload);
  } catch (err) {
    return showToast(err.message || String(err), true);
  }

  try {
    const req = {
      series_code: reviewedStatement.camt ? null : $("csv-series").value || "PA",
      events,
      ...reviewedStatement,
    };
    const marked = csvMarkedDuplicates(rows);
    // Marked rows were not matched to invoices or payroll, whatever has been edited since.
    const leftOut = rows.flatMap((tr, index) => (tr.possibleDuplicate ? [index] : []));
    // Another ledger can be opened from the OS while the question is open, also a copy of this one.
    const ledgerPath = snapshot.file_path;
    if (!(await confirmVatWarnings(await invoke("check_csv_events_vat", { events })))) return;
    if (snapshot.file_path !== ledgerPath) {
      return showToast("Kirjanpito vaihtui. Mitään ei kirjattu. Lue tiliote uudelleen.", true);
    }
    const shown = csvEventRows();
    if (shown.length !== rows.length || rows.some((tr, i) => tr !== shown[i])) {
      return showToast("Tiliotteen rivit vaihtuivat. Mitään ei kirjattu. Tarkista rivit ja yritä uudelleen.", true);
    }
    const res = await bookStatement(
      marked,
      events.length,
      (choice) => invoke("commit_csv_events", { req: { ...req, duplicate_choice: { ...choice, left_out: leftOut } } }),
    );
    if (!res) return;
    // Another statement may have been read meanwhile. A removed row is not connected either.
    if (!csvEventRows().length || rows.some((tr) => tr.isConnected)) {
      $("csv-events-tbody").innerHTML = "";
      $("csv-staging-section").classList.add("hidden");
    }
    await showChangedLedger(ledgerPath);
    const range =
      res.first_voucher && res.last_voucher && res.first_voucher !== res.last_voucher
        ? ` (${res.first_voucher} – ${res.last_voucher})`
        : res.first_voucher
          ? ` (${res.first_voucher})`
          : "";
    const recNote = res.invoices_reconciled > 0
      ? ` · ${res.invoices_reconciled} laskua täsmäytetty maksetuksi`
      : "";
    showToast(`Kirjattiin ${res.vouchers_committed} tiliotetapahtumaa${range}${recNote}${skippedDuplicatesNote(res)}.`);
  } catch (err) {
    showToast(String(err), true);
  }
}

$("btn-run-check").addEventListener("click", async () => {
  try {
    const rep = await invoke("check_integrity");
    const list = (found) =>
      `<ul style="margin: 6px 0 0 18px; padding: 0;">${found
        .map((i) => `<li>${escapeHtml(i.message)}</li>`)
        .join("")}</ul>`;
    $("audit-result").innerHTML = rep.ok
      ? `<strong style="color:var(--ok)">Eheystarkistus OK</strong> — ${Number(rep.vouchers_checked)} tositetta ja ${Number(rep.receipts_checked)} kuittia tarkistettu, ei poikkeamia.`
      : `<strong style="color:var(--err)">Virheitä havaittu (${Number(rep.issues.length)})</strong>${list(rep.issues)}<p>Tiedosto on voinut vioittua, tai sitä on muutettu muulla ohjelmalla. Palauta se varmuuskopiosta.</p>`;
    const warnings = rep.warnings || [];
    if (warnings.length) {
      $("audit-result").innerHTML += `<div class="csv-warning"><strong>Tarkista nämä:</strong>${list(warnings)}</div>`;
    }
  } catch (err) {
    showToast(String(err), true);
  }
});

// Differences the user has put off with Myöhemmin. New changes bring the banner back.
let dismissedOpeningDifferences = null;

function openingDifferencesKey() {
  return JSON.stringify([
    snapshot.file_path,
    snapshot.opening_differences.map((d) => [d.to_fiscal_year_id, d.rows]),
  ]);
}

function renderOpeningDifferences() {
  const found = snapshot.opening_differences;
  $("opening-banner").classList.toggle(
    "hidden",
    !found.length || dismissedOpeningDifferences === openingDifferencesKey(),
  );
  $("opening-banner-text").textContent = found
    .map(
      (d) =>
        d.from_fiscal_year_id
          ? `Tilikauden '${d.from_fiscal_year_name}' saldot ovat muuttuneet sen jälkeen, kun ne siirrettiin tilikaudelle '${d.to_fiscal_year_name}'.`
          : `Tilikauden '${d.to_fiscal_year_name}' tilinavaus ei ehkä enää vastaa tilikautta '${d.from_fiscal_year_name}'.`,
    )
    .join(" ");

  const box = $("opening-differences");
  box.classList.toggle("hidden", !found.length);
  box.innerHTML = "";
  const money = (d) => escapeHtml(formatDecimalFi(d));
  for (const d of found) {
    const card = document.createElement("div");
    card.className = "card";
    const next = d.obstacle
      ? `<p>${escapeHtml(d.obstacle)}</p>`
      : `<p class="muted">Erotuksesta tehdään luonnos, joka päivätään ${escapeHtml(formatDateFi(d.fix_date))}. Se kirjataan vasta, kun hyväksyt sen (F8).</p>
         <button type="button" class="btn btn-primary btn-draft-opening">${d.pending_draft_id ? "Päivitä ja avaa luonnos" : "Tee luonnos erotuksesta"}</button>`;
    const table = `
      <p class="muted">Tilikauden ${escapeHtml(d.from_fiscal_year_name)} loppusaldot ovat muuttuneet tilinavauksen jälkeen.</p>
      <div class="narrow-scroll">
        <table class="data-table">
          <thead><tr><th>Tili</th><th class="num">Loppusaldo €</th><th class="num">Avattu saldo €</th><th class="num">Erotus €</th></tr></thead>
          <tbody>${d.rows
            .map(
              (r) =>
                `<tr><td>${escapeHtml(`${r.account_code} ${r.account_name}`.trim())}</td><td class="num">${money(r.closing)}</td><td class="num">${money(r.opened)}</td><td class="num">${money(r.difference)}</td></tr>`,
            )
            .join("")}</tbody>
        </table>
      </div>`;
    card.innerHTML = `
      <h2>Tilinavauksen erotus: ${escapeHtml(d.from_fiscal_year_name)} → ${escapeHtml(d.to_fiscal_year_name)}</h2>
      ${d.from_fiscal_year_id ? table : ""}
      ${next}`;
    card.querySelector(".btn-draft-opening")?.addEventListener("click", () => draftOpeningDifference(d));
    box.appendChild(card);
  }
}

async function draftOpeningDifference(d) {
  const ledgerPath = snapshot.file_path;
  try {
    await invoke("draft_opening_difference", { ledgerPath, fiscalYearId: d.to_fiscal_year_id });
  } catch (err) {
    showToast(String(err), true);
    return;
  }
  // From here on the draft exists, whatever happens.
  const savedElsewhere = "Luonnos tehtiin, mutta kirjanpito vaihtui. Luonnos on edellisessä kirjanpidossa (F8).";
  try {
    // The draft is in the new year, which need not be the one on screen.
    const fresh = await invoke("select_fiscal_year", { ledgerPath, fiscalYearId: d.to_fiscal_year_id });
    if (snapshot.file_path !== ledgerPath || fresh.file_path !== ledgerPath) {
      showToast(savedElsewhere);
      return;
    }
    applySnapshot(fresh, { preserveEntryForm: true });
    switchView("drafts");
    showToast("Luonnos tehty. Tarkista ja hyväksy se.");
  } catch (err) {
    showToast(
      String(err).startsWith("Kirjanpito vaihtui")
        ? savedElsewhere
        : `Luonnos tehtiin (F8), mutta sitä ei voitu avata: ${err}`,
    );
  }
}

$("btn-opening-show").addEventListener("click", () => {
  switchView("audit");
  $("opening-differences").scrollIntoView({ block: "nearest" });
});

$("btn-opening-dismiss").addEventListener("click", () => {
  dismissedOpeningDifferences = openingDifferencesKey();
  $("opening-banner").classList.add("hidden");
});

let confirmedActionInProgress = false;

// Asks before a lock or a deletion, because it can't be undone. `run` must use values read before
// the question, so that changes made while it is open don't matter. `afterRun` tidies up the view
// before it is refreshed.
async function confirmAndRun({ title, message, confirmLabel, run, done, afterRun, refreshOptions }) {
  if (confirmedActionInProgress) return;
  confirmedActionInProgress = true;
  // Another ledger can be opened from the OS meanwhile.
  const ledgerPath = snapshot.file_path;
  const sameLedger = () => snapshot.file_path === ledgerPath;
  try {
    const ok = await invoke("ask_confirm", { title, message, confirmLabel });
    if (!ok) return;
    await run(ledgerPath);
    const result = `${done}${sameLedger() ? "" : ` (${fileBasename(ledgerPath)})`}.`;
    showToast(result);
    if (!sameLedger()) return;
    if (afterRun) afterRun();
    try {
      const fresh = await invoke("get_ledger_snapshot");
      if (sameLedger() && fresh.file_path === ledgerPath) applySnapshot(fresh, refreshOptions);
    } catch (err) {
      if (sameLedger()) showToast(`${result} Näkymää ei voitu päivittää: ${err}`, true);
    }
  } catch (err) {
    showToast(String(err), true);
    // Someone else may have changed what was to be deleted: show it as it is now.
    refreshSnapshotIfChanged();
  } finally {
    confirmedActionInProgress = false;
  }
}

$("btn-lock-vat").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  let startDate;
  let endDate;
  try {
    startDate = requireDateInputIso($("lock-vat-start"), "ALV-kauden alkupäivä");
    endDate = requireDateInputIso($("lock-vat-end"), "ALV-kauden loppupäivä");
  } catch (err) {
    return showToast(err.message, true);
  }
  const period = `${formatDateFi(startDate)}–${formatDateFi(endDate)}`;
  const ledgerPath = snapshot.file_path;
  let expectedVatPayable;
  try {
    const report = await invoke("preview_report", {
      fiscalYearId: fy.id,
      reportType: "alv",
      startDate,
      endDate,
    });
    expectedVatPayable = report.json.net_vat_payable;
  } catch (err) {
    return showToast(String(err), true);
  }
  // Another ledger was opened meanwhile.
  if (snapshot.file_path !== ledgerPath) return;
  const vatText = expectedVatPayable.startsWith("-")
    ? `Palautettava vero: ${formatDecimalFi(expectedVatPayable.slice(1))} €.`
    : `Maksettava vero: ${formatDecimalFi(expectedVatPayable)} €.`;
  const drafts = snapshot.staged_vouchers.filter(
    ({ draft }) => startDate <= draft.entry_date && draft.entry_date <= endDate,
  ).length;
  const draftWarning = drafts
    ? `\n\nHuom! Kaudella on hyväksymättömiä luonnoksia: ${drafts} kpl. Niitä ei voi lukituksen jälkeen kirjata tälle kaudelle.`
    : "";
  await confirmAndRun({
    title: "Lukitse ALV-kausi",
    confirmLabel: "Lukitse pysyvästi",
    message: `Lukitaanko ALV-kausi ${period} pysyvästi? ${vatText}\n\nToimintoa ei voi perua. Lukituksen jälkeen kaudelle ei voi päivätä yhtään tositetta, ei edes ilman ALV:a.${draftWarning}`,
    run: (ledgerPath) =>
      invoke("lock_vat_period", {
        ledgerPath,
        fiscalYearId: fy.id,
        startDate,
        endDate,
        expectedVatPayable,
      }),
    done: `ALV-kausi ${period} lukittu pysyvästi`,
  });
});

$("btn-lock-fy").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  const difference = snapshot.opening_differences.some((d) => d.to_fiscal_year_id === fy.id)
    ? "\n\nHuom! Tilinavaus ei ehkä vastaa edellisen tilikauden loppusaldoja. Erotusta ei voi lukituksen jälkeen kirjata tälle tilikaudelle."
    : "";
  await confirmAndRun({
    title: "Lukitse tilikausi",
    confirmLabel: "Lukitse pysyvästi",
    message: `Lukitaanko tilikausi '${fy.name}' pysyvästi? Toimintoa ei voi perua.${difference}`,
    run: (ledgerPath) => invoke("lock_fiscal_year", { ledgerPath, fiscalYearId: fy.id }),
    done: `Tilikausi '${fy.name}' lukittu pysyvästi`,
  });
});

// Global keyboard shortcuts (Tappio-style rapid bookkeeping)
const VIEW_SHORTCUTS = {
  F2: "entry",
  F3: "journal",
  F4: "accounts",
  F5: "reports",
  F6: "import",
  F7: "audit",
  F8: "drafts",
  F9: "invoices",
  F10: "settings",
};

// Whether the event is for the key of `letter`. The letter that is typed decides, because layouts
// such as Dvorak have it in another place. If no letter from a to z is typed, the place of the key
// decides: on a Mac, Option+N is a dead key and Option+B types another character.
function isLetterKey(e, letter) {
  const typed = e.key.toLowerCase();
  return /^[a-z]$/.test(typed) ? typed === letter : e.code === `Key${letter.toUpperCase()}`;
}

// Not with Ctrl: AltGr, which types characters, is Ctrl+Alt on Windows.
function isAltLetter(e, letter) {
  return e.altKey && !e.ctrlKey && !e.metaKey && isLetterKey(e, letter);
}

window.addEventListener("keydown", (e) => {
  // The text size can be changed everywhere, also in a dialog.
  if (zoomWithKey(e)) {
    e.preventDefault();
    return;
  }
  // An open dialog is about something else than the view behind it, so shortcuts must not switch
  // the view, edit the entry form or book it. Escape still closes a date picker in the dialog.
  const dialogOpen = Boolean(document.querySelector("dialog[open]"));
  // Shift+F10 opens the context menu.
  if (Object.hasOwn(VIEW_SHORTCUTS, e.key) && !(e.key === "F10" && e.shiftKey)) {
    // Always, so that F5 does not reload the page.
    e.preventDefault();
    if (!dialogOpen) switchView(VIEW_SHORTCUTS[e.key]);
  } else if (!dialogOpen && (e.ctrlKey || e.metaKey) && e.key === "Enter") {
    if ($("view-entry").classList.contains("active")) {
      e.preventDefault();
      submitVoucher();
    }
  } else if (!dialogOpen && isAltLetter(e, "n")) {
    e.preventDefault();
    addEntryLine();
  } else if (!dialogOpen && isAltLetter(e, "b")) {
    e.preventDefault();
    balanceRemainingLine();
  } else if (!dialogOpen && isAltLetter(e, "v")) {
    if ($("view-entry").classList.contains("active")) {
      e.preventDefault();
      postEntryVat(!e.shiftKey);
    }
  } else if (!dialogOpen && isAltLetter(e, "m")) {
    if ($("view-entry").classList.contains("active")) {
      e.preventDefault();
      openTravelDialog();
    }
  } else if ((e.ctrlKey || e.metaKey) && isLetterKey(e, "o") && !dialogOpen) {
    e.preventDefault();
    openLedgerDialog();
  } else if (e.key === "Escape" && closeInvoiceMenu(true)) {
    e.preventDefault();
    e.stopPropagation();
  } else if (e.key === "Escape" && document.querySelector("[data-dropdown-panel]:not(.hidden)")) {
    e.preventDefault();
    e.stopPropagation();
    document.querySelectorAll("[data-dropdown]").forEach((dd) => {
      const panel = dd.querySelector("[data-dropdown-panel]");
      const toggle = dd.querySelector("[data-dropdown-toggle]");
      if (panel) panel.classList.add("hidden");
      if (toggle) toggle.setAttribute("aria-expanded", "false");
    });
  } else if (e.key === "Escape" && $("ledger-menu-panel") && !$("ledger-menu-panel").classList.contains("hidden")) {
    e.preventDefault();
    e.stopPropagation();
    closeLedgerMenu(true);
  } else if (e.key === "Escape" && fiDpEl && !fiDpEl.classList.contains("hidden")) {
    e.preventDefault();
    e.stopPropagation();
    closeFiDatePicker();
  } else if (
    e.key === "Escape" &&
    selectedAccountCode &&
    $("view-accounts").classList.contains("active") &&
    !dialogOpen
  ) {
    e.preventDefault();
    closeAccountDetail();
  }
});

// Silently refresh drafts/vouchers on focus, visibility restore, and periodically while open
// so external MCP/CLI staged drafts appear in real time without unnecessary DOM re-renders.
window.addEventListener("focus", () => {
  refreshSnapshotIfChanged();
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) refreshSnapshotIfChanged();
});
setInterval(() => {
  if (snapshot && !document.hidden) {
    refreshSnapshotIfChanged();
  }
}, 2500);

// =========================================================================
// Finnish Invoicing (Laskutus — F9), Seller Billing Profile & Contacts
// =========================================================================

const INV_STATUS_LABELS = {
  draft: "Luonnos",
  issued: "Lähetetty",
  paid: "Maksettu",
  credited: "Hyvitetty",
};

function todayIsoDate() {
  const d = new Date();
  return makeIsoDate(d.getFullYear(), d.getMonth() + 1, d.getDate());
}

function addDaysIso(isoDate, days) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(isoDate || ""));
  if (!m) return isoDate;
  const dt = new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])));
  dt.setUTCDate(dt.getUTCDate() + (Number(days) || 0));
  return makeIsoDate(dt.getUTCFullYear(), dt.getUTCMonth() + 1, dt.getUTCDate());
}

function formatRefDisplayJs(raw) {
  const s = String(raw || "").replace(/\s+/g, "").toUpperCase();
  if (!s) return "—";
  if (s.startsWith("RF")) {
    return s.replace(/(.{4})(?=.)/g, "$1 ");
  }
  return s.replace(/\B(?=(\d{5})+(?!\d))/g, " ");
}

function parseLocaleNumberJs(raw) {
  const cleaned = String(raw || "").trim().replace(/\s+/g, "").replace(",", ".");
  const n = Number(cleaned);
  return Number.isFinite(n) ? n : 0;
}

function defaultInvoiceVatCode() {
  if (!snapshot) return "";
  if (snapshot.organization && snapshot.organization.vat_registered) {
    return snapshot.vat_codes.some((v) => v.code === "ALV255") ? "ALV255" : "";
  }
  if (snapshot.vat_codes.some((v) => v.code === "VEROTON")) return "VEROTON";
  if (snapshot.vat_codes.some((v) => v.code === "ALV0")) return "ALV0";
  return "";
}

/// The same rule as `VatDirection::is_for_sales`.
function isSalesVatCode(vc) {
  return vc.direction === "sales" || vc.direction === "exempt";
}

/// A draft from an earlier version can have a VAT code for purchases. A credit note keeps the
/// codes of its invoice, so there the backend tells if one is wrong. The same goes for a line with 0 %
/// and no code.
function showInvoiceVatCodeError() {
  const wrong = editingInvoiceKind === "credit_note" ? [] : [...document.querySelectorAll("#inv-lines-body tr")]
    .map((tr, i) => ({ line: i + 1, opt: tr.querySelector(".inv-l-vat").selectedOptions[0] }))
    .filter(({ opt }) => opt)
    .flatMap(({ line, opt }) => {
      if ("purchase" in opt.dataset) return `Rivin ${line} ALV-koodi ${opt.value} on ostoille. Valitse myynnin ALV-koodi.`;
      if ("missing" in opt.dataset) return `Riviltä ${line} puuttuu ALV-koodi. Valitse, mitä 0 %:n myyntiä se on.`;
      return [];
    });
  $("inv-vat-code-error").textContent = wrong.join(" ");
  $("inv-vat-code-error").classList.toggle("hidden", !wrong.length);
}

/// The rate doesn't tell the 0 % codes apart, so they are shown with their description.
function salesCodeText(vc) {
  if (Number(vc.rate) === 0 && vc.description) return `${vc.code}: ${vc.description}`;
  return `${vc.code} (${String(vc.rate).replace(".", ",")} %)`;
}

/// `rate` is the one saved on the line. If it is not the rate of the code, the line keeps both until
/// the user chooses another code, so that opening a draft does not change its VAT.
function buildInvoiceVatOptions(selectedCode = "", rate = null) {
  const percent = (r) => `${escapeHtml(String(r).replace(".", ","))} %`;
  // A seller registered for VAT has to choose what kind of 0 % sale the line is.
  const needsCode = Boolean(snapshot && snapshot.organization && snapshot.organization.vat_registered) &&
    editingInvoiceKind !== "credit_note";
  const opts = [];
  if (!needsCode) opts.push('<option value="" data-rate="0">ALV 0 %</option>');
  else if (!selectedCode && !Number(rate)) {
    opts.push('<option value="" data-rate="0" data-missing>0 %, valitse koodi</option>');
  }
  const savedCode = snapshot && snapshot.vat_codes.find((vc) => vc.code === selectedCode);
  if (rate !== null && Number(rate) !== Number(savedCode ? savedCode.rate : 0)) {
    const label = selectedCode ? `${escapeHtml(selectedCode)}, rivillä ${percent(rate)}` : `${percent(rate)}, ei koodia`;
    const purchase = savedCode && !isSalesVatCode(savedCode) ? " data-purchase" : "";
    opts.push(`<option value="${escapeHtml(selectedCode)}" data-rate="${escapeHtml(rate)}"${purchase} selected>${label}</option>`);
    selectedCode = "";
  }
  if (snapshot) {
    for (const vc of snapshot.vat_codes) {
      const selected = vc.code === selectedCode;
      const forSales = isSalesVatCode(vc);
      // A code already on the line is shown even if it can't be chosen, or saving would change it.
      if (!selected && !(vc.is_active && forSales)) continue;
      opts.push(
        `<option value="${escapeHtml(vc.code)}" data-rate="${escapeHtml(vc.rate)}"${forSales ? "" : " data-purchase"}${selected ? " selected" : ""}>${escapeHtml(salesCodeText(vc))}</option>`
      );
    }
  }
  return opts.join("");
}

function addInvoiceLineRow(prefill = {}) {
  const tbody = $("inv-lines-body");
  if (!tbody) return;
  const defSales = (snapshot && snapshot.default_sales_account) || "3000";
  const defVat = prefill.vat_code !== undefined ? (prefill.vat_code || "") : defaultInvoiceVatCode();
  const tr = document.createElement("tr");
  tr.innerHTML = `
    <td><input type="text" class="inv-l-desc" aria-label="Kuvaus" placeholder="Palvelu tai tuote" value="${escapeHtml(prefill.description || "")}" required /></td>
    <td><input type="text" class="inv-l-qty num" aria-label="Määrä" value="${escapeHtml(prefill.quantity || "1")}" /></td>
    <td><input type="text" class="inv-l-unit" aria-label="Yks." value="${escapeHtml(prefill.unit || "kpl")}" /></td>
    <td><input type="text" class="inv-l-price num" aria-label="à-hinta (0%)" placeholder="0,00" value="${escapeHtml(prefill.unit_price_net || "")}" /></td>
    <td><select class="inv-l-vat" aria-label="ALV-koodi">${buildInvoiceVatOptions(defVat, prefill.vat_rate)}</select></td>
    <td><input type="text" class="inv-l-acc" aria-label="Myyntitili" data-accounts="ledger" ${ACCOUNT_FIELD_ATTRS} value="${escapeHtml(prefill.account_code || defSales)}" /></td>
    <td class="num money-lead inv-l-gross" style="font-family: var(--mono); white-space: nowrap;">0,00 €</td>
    <td><button type="button" class="btn btn-ghost btn-sm inv-l-del" title="Poista rivi" aria-label="Poista rivi">&times;</button></td>
  `;
  tr.querySelectorAll("input, select").forEach((el) => {
    el.addEventListener("input", () => recalcInvoiceTotals());
    el.addEventListener("change", () => recalcInvoiceTotals());
  });
  tr.querySelector(".inv-l-del").addEventListener("click", () => {
    if (tbody.children.length > 1) {
      tr.remove();
      recalcInvoiceTotals();
    }
  });
  tbody.appendChild(tr);
  recalcInvoiceTotals();
}

function collectInvoiceLinesFromDom() {
  // A line without a description is not saved.
  const rows = Array.from(document.querySelectorAll("#inv-lines-body tr")).filter((tr) =>
    tr.querySelector(".inv-l-desc").value.trim()
  );
  return rows.map((tr) => {
    const vatSel = tr.querySelector(".inv-l-vat");
    const opt = vatSel && vatSel.selectedOptions[0];
    const vatRate = opt ? (opt.dataset.rate || "0") : "0";
    return {
      description: tr.querySelector(".inv-l-desc").value.trim(),
      quantity: requireInput(tr.querySelector(".inv-l-qty"), "Laskurivin määrä"),
      unit: tr.querySelector(".inv-l-unit").value.trim() || "kpl",
      unit_price_net: requireInput(tr.querySelector(".inv-l-price"), "Laskurivin hinta"),
      vat_code: vatSel && vatSel.value ? vatSel.value : null,
      vat_rate: vatRate,
      account_code: requireInput(tr.querySelector(".inv-l-acc"), "Laskurivin tili"),
    };
  });
}

function recalcInvoiceTotals() {
  const rows = Array.from(document.querySelectorAll("#inv-lines-body tr"));
  let totalNetCents = 0;
  let totalVatCents = 0;

  for (const tr of rows) {
    const qty = parseLocaleNumberJs(tr.querySelector(".inv-l-qty").value);
    const price = parseLocaleNumberJs(tr.querySelector(".inv-l-price").value);
    const vatSel = tr.querySelector(".inv-l-vat");
    const opt = vatSel && vatSel.selectedOptions[0];
    const rate = parseLocaleNumberJs(opt ? opt.dataset.rate : "0");
    const netCents = Math.round(qty * price * 100);
    const vatCents = Math.round(netCents * (rate / 100));
    const grossCents = netCents + vatCents;
    totalNetCents += netCents;
    totalVatCents += vatCents;
    const cell = tr.querySelector(".inv-l-gross");
    if (cell) cell.textContent = `${formatCentsFi(grossCents)} €`;
  }

  const grandCents = totalNetCents + totalVatCents;
  if ($("inv-sum-net")) $("inv-sum-net").textContent = `${formatCentsFi(totalNetCents)} €`;
  if ($("inv-sum-vat")) $("inv-sum-vat").textContent = `${formatCentsFi(totalVatCents)} €`;
  if ($("inv-sum-gross")) $("inv-sum-gross").textContent = `${formatCentsFi(grandCents)} €`;

  showInvoiceVatCodeError();
  scheduleInvoicePaymentPreview(grandCents);
}

function scheduleInvoicePaymentPreview(grandCents) {
  if (invPreviewTimer) clearTimeout(invPreviewTimer);
  invPreviewTimer = setTimeout(() => {
    refreshInvoicePaymentPreview(grandCents);
  }, 120);
}

async function refreshInvoicePaymentPreview(grandCents) {
  if (!snapshot) return;
  const seq = ++invPreviewRequestSeq;
  const invNum = Number($("inv-number").value) || snapshot.next_invoice_number || 1001;
  const refFormat = $("inv-ref-format").value || "finnish";
  const customRef = $("inv-custom-ref").value.trim() || null;
  const dueIso = parseFiDateToIso($("inv-due-date").value) || null;
  const grossStr = (grandCents / 100).toFixed(2);

  try {
    const res = await invoke("preview_invoice_payment_codes", {
      req: {
        invoice_number: invNum,
        reference_format: refFormat,
        custom_reference: customRef,
        total_gross: grossStr,
        due_date: dueIso,
        kind: editingInvoiceKind,
      },
    });
    if (seq !== invPreviewRequestSeq) return;
    $("inv-live-ref").textContent = res.formatted_reference || "—";
    $("inv-live-vbc").textContent = res.virtual_barcode || "—";
    const svgWrap = $("inv-live-barcode-svg");
    if (res.barcode_svg) {
      svgWrap.innerHTML = res.barcode_svg;
      svgWrap.classList.remove("hidden");
    } else {
      svgWrap.innerHTML = "";
      svgWrap.classList.add("hidden");
    }
    const qrWrap = $("inv-live-qr-wrap");
    const qrSvg = $("inv-live-qr-svg");
    if (qrWrap && qrSvg) {
      if (res.epc_qr_svg) {
        qrSvg.innerHTML = res.epc_qr_svg;
        qrWrap.classList.remove("hidden");
      } else {
        qrSvg.innerHTML = "";
        qrWrap.classList.add("hidden");
      }
    }
    $("inv-live-barcode-warn").textContent = res.warning || "";
  } catch (err) {
    if (seq !== invPreviewRequestSeq) return;
    $("inv-live-ref").textContent = "Virheellinen viite";
    $("inv-live-vbc").textContent = "—";
    $("inv-live-barcode-svg").innerHTML = "";
    $("inv-live-barcode-svg").classList.add("hidden");
    if ($("inv-live-qr-svg")) $("inv-live-qr-svg").innerHTML = "";
    if ($("inv-live-qr-wrap")) $("inv-live-qr-wrap").classList.add("hidden");
    $("inv-live-barcode-warn").textContent = String(err);
  }
}

function populateInvoiceContactDropdown() {
  const sel = $("inv-contact-select");
  if (!sel || !snapshot) return;
  const cur = sel.value;
  sel.innerHTML = '<option value="">— Syötä käsin —</option>';
  for (const c of snapshot.contacts || []) {
    const opt = document.createElement("option");
    opt.value = c.id;
    opt.textContent = c.business_id ? `${c.name} (${c.business_id})` : c.name;
    sel.appendChild(opt);
  }
  if (cur) sel.value = cur;
}

/// From `list_countries`: { code, name, is_eu }.
let countries = [];

/// Finland first, then the other EU countries and the rest.
async function loadCountries() {
  try {
    countries = await invoke("list_countries");
  } catch {
    return;
  }
  countries.sort((a, b) => a.name.localeCompare(b.name, "fi"));
  for (const id of ["inv-buyer-country", "ct-country"]) {
    const sel = $(id);
    const current = sel.value;
    sel.innerHTML = '<option value="FI">Suomi</option>';
    for (const [label, isEu] of [["EU-maat", true], ["Muut maat", false]]) {
      const group = document.createElement("optgroup");
      group.label = label;
      for (const c of countries) {
        if (c.is_eu === isEu && c.code !== "FI") group.appendChild(new Option(c.name, c.code));
      }
      sel.appendChild(group);
    }
    setCountry(sel, current);
  }
}

/// Earlier versions saved names instead of codes. An unknown or missing country is shown as it is,
/// so that it doesn't turn into Finland.
function setCountry(sel, country) {
  sel.querySelector("[data-unknown]")?.remove();
  const text = country || "";
  const code = countries.find((c) => c.name.toLowerCase() === text.toLowerCase())?.code
    || (text === "Suomi" ? "FI" : text);
  if (![...sel.options].some((o) => o.value === code)) {
    const opt = new Option(text || "— Ei valittu —", text);
    opt.dataset.unknown = "";
    sel.prepend(opt);
  }
  sel.value = code;
}

/// Only in a new invoice, until the user changes the delivery date.
let invDeliveryFollowsIssue = false;

function openInvoiceEditor(existingInvoice = null) {
  if (!snapshot) {
    showToast("Avaa tai luo ensin .kirja-tiedosto.", true);
    return;
  }
  invoiceEditorId += 1;
  populateInvoiceContactDropdown();
  const card = $("invoice-editor-card");
  card.classList.remove("hidden");

  const fy = activeFiscalYear();
  const org = snapshot.organization;
  const tbody = $("inv-lines-body");
  tbody.innerHTML = "";

  if (existingInvoice) {
    editingInvoiceId = existingInvoice.id;
    editingInvoiceVersion = existingInvoice.updated_at;
    editingInvoiceKind = existingInvoice.kind || "invoice";
    editingCreditsInvoiceId = existingInvoice.credits_invoice_id || null;
    $("inv-editor-title").textContent =
      editingInvoiceKind === "credit_note"
        ? `Muokkaa hyvityslaskua #${existingInvoice.invoice_number}`
        : `Muokkaa laskua #${existingInvoice.invoice_number}`;
    $("inv-contact-select").value = existingInvoice.contact_id || "";
    $("inv-buyer-name").value = existingInvoice.buyer_name || "";
    $("inv-buyer-bid").value = existingInvoice.buyer_business_id || "";
    $("inv-buyer-vat-id").value = existingInvoice.buyer_vat_id || "";
    setCountry($("inv-buyer-country"), existingInvoice.buyer_country);
    $("inv-buyer-address").value = existingInvoice.buyer_address || "";
    $("inv-buyer-postal").value = existingInvoice.buyer_postal_code || "";
    $("inv-buyer-city").value = existingInvoice.buyer_city || "";
    $("inv-buyer-email").value = existingInvoice.buyer_email || "";
    $("inv-number").value = existingInvoice.invoice_number;
    setDateInputIso($("inv-issue-date"), existingInvoice.issue_date);
    setDateInputIso($("inv-delivery-date"), existingInvoice.delivery_date);
    invDeliveryFollowsIssue = false;
    $("inv-terms").value = existingInvoice.payment_terms_days;
    $("inv-interest").value = (existingInvoice.late_interest_pct || "").replace(".", ",");
    setDateInputIso($("inv-due-date"), existingInvoice.due_date);
    $("inv-ref-format").value = existingInvoice.reference_format || "finnish";
    if ($("inv-language")) $("inv-language").value = existingInvoice.language || "fi";
    $("inv-custom-ref").value = existingInvoice.reference_number || "";
    $("inv-receivable-acc").value = existingInvoice.receivable_account_code || (snapshot.default_receivable_account || "1701");
    $("inv-our-ref").value = existingInvoice.our_reference || "";
    $("inv-your-ref").value = existingInvoice.your_reference || "";
    $("inv-notes").value = existingInvoice.notes || "";
    for (const l of existingInvoice.lines || []) {
      addInvoiceLineRow({
        description: l.description,
        quantity: String(l.quantity).replace(".", ","),
        unit: l.unit,
        unit_price_net: formatDecimalFi(l.unit_price_net),
        vat_code: l.vat_code || "",
        vat_rate: l.vat_rate,
        account_code: l.account_code,
      });
    }
  } else {
    editingInvoiceId = null;
    editingInvoiceVersion = null;
    editingInvoiceKind = "invoice";
    editingCreditsInvoiceId = null;
    const nextNo = snapshot.next_invoice_number || 1001;
    const terms = (org && Number.isInteger(org.default_payment_terms_days)) ? org.default_payment_terms_days : 14;
    let issueIso = todayIsoDate();
    if (fy && (issueIso < fy.start_date || issueIso > fy.end_date)) {
      issueIso = fy.start_date;
    }
    $("inv-editor-title").textContent = `Uusi lasku #${nextNo}`;
    $("inv-contact-select").value = "";
    $("inv-buyer-name").value = "";
    $("inv-buyer-bid").value = "";
    $("inv-buyer-vat-id").value = "";
    setCountry($("inv-buyer-country"), "FI");
    $("inv-buyer-address").value = "";
    $("inv-buyer-postal").value = "";
    $("inv-buyer-city").value = "";
    $("inv-buyer-email").value = "";
    $("inv-number").value = nextNo;
    setDateInputIso($("inv-issue-date"), issueIso);
    setDateInputIso($("inv-delivery-date"), issueIso);
    invDeliveryFollowsIssue = true;
    $("inv-terms").value = terms;
    $("inv-interest").value = (org?.default_late_interest_pct || "").replace(".", ",");
    setDateInputIso($("inv-due-date"), addDaysIso(issueIso, terms));
    $("inv-ref-format").value = "finnish";
    if ($("inv-language")) $("inv-language").value = "fi";
    $("inv-custom-ref").value = "";
    $("inv-receivable-acc").value = snapshot.default_receivable_account || "1701";
    $("inv-our-ref").value = "";
    $("inv-your-ref").value = "";
    $("inv-notes").value = "";
    addInvoiceLineRow();
  }

  // Nothing is paid on a credit note.
  for (const id of ["inv-interest-label", "inv-interest-note"]) {
    $(id).classList.toggle("hidden", editingInvoiceKind === "credit_note");
  }
  $("inv-buyer-name").focus();
  card.scrollIntoView({ behavior: "smooth", block: "nearest" });
}

function closeInvoiceEditor() {
  invoiceEditorId += 1;
  editingInvoiceId = null;
  editingInvoiceVersion = null;
  editingInvoiceKind = "invoice";
  editingCreditsInvoiceId = null;
  const card = $("invoice-editor-card");
  if (card) card.classList.add("hidden");
}

/// "Tilikausi 2026", also when the year is named just "2026".
function fiscalYearLabel(id) {
  const name = snapshot?.fiscal_years.find((f) => f.id === id)?.name || "";
  return /tilikausi/i.test(name) ? name : `Tilikausi ${name}`.trim();
}

/// For a message about something booked in another fiscal year than the active one.
function otherYearNote(fiscalYearId) {
  return fiscalYearId && fiscalYearId !== activeFiscalYear()?.id
    ? ` (${fiscalYearLabel(fiscalYearId)})`
    : "";
}

/// The open fiscal year that a payment on this day is booked in.
function openFiscalYearOn(iso) {
  return snapshot.fiscal_years.find(
    (f) => f.status === "open" && f.start_date <= iso && iso <= f.end_date
  );
}

/// The menu of an invoice row is placed on the window, because the table would cut it off.
function placeInvoiceMenu() {
  const cell = document.querySelector(".inv-actions-td.menu-open");
  if (!cell) return;
  const menu = cell.querySelector(".inv-menu");
  const at = cell.querySelector(".inv-menu-toggle").getBoundingClientRect();
  if (at.bottom < 0 || at.top > window.innerHeight) {
    closeInvoiceMenu();
    return;
  }
  const below = at.bottom + 4;
  const fits = below + menu.offsetHeight <= window.innerHeight - 8;
  menu.style.top = `${fits ? below : Math.max(8, at.top - 4 - menu.offsetHeight)}px`;
  menu.style.right = `${Math.max(8, document.documentElement.clientWidth - at.right)}px`;
}

function openInvoiceMenu(toggle) {
  const cell = toggle.closest(".inv-actions-td");
  const menu = cell.querySelector(".inv-menu");
  cell.classList.add("menu-open");
  menu.classList.remove("hidden");
  toggle.setAttribute("aria-expanded", "true");
  placeInvoiceMenu();
  menu.querySelector("button").focus({ preventScroll: true });
}

function closeInvoiceMenu(restoreFocus = false) {
  const cell = document.querySelector(".inv-actions-td.menu-open");
  if (!cell) return false;
  const toggle = cell.querySelector(".inv-menu-toggle");
  cell.classList.remove("menu-open");
  cell.querySelector(".inv-menu").classList.add("hidden");
  toggle.setAttribute("aria-expanded", "false");
  if (restoreFocus) toggle.focus({ preventScroll: true });
  return true;
}

document.addEventListener("click", (e) => {
  if (!e.target.closest?.(".inv-actions-td.menu-open")) closeInvoiceMenu();
});
window.addEventListener("resize", placeInvoiceMenu);
document.addEventListener("scroll", placeInvoiceMenu, true);

$("inv-list-body").addEventListener("keydown", (e) => {
  const menu = e.target.closest(".inv-menu");
  if (!menu) return;
  const items = [...menu.querySelectorAll("button")];
  const at = items.indexOf(e.target);
  const next = {
    ArrowDown: (at + 1) % items.length,
    ArrowUp: (at - 1 + items.length) % items.length,
    Home: 0,
    End: items.length - 1,
  }[e.key];
  if (next !== undefined) {
    e.preventDefault();
    items[next].focus();
  } else if (e.key === "Tab") {
    // From the button of the menu, the focus moves on in the table.
    closeInvoiceMenu(true);
  }
});

/// A finalized credit note stays `issued`, but nobody pays it.
function isOpenInvoice(inv) {
  return inv.status === "issued" && inv.kind !== "credit_note";
}

function renderInvoices() {
  if (!snapshot) return;
  const org = snapshot.organization;
  const ibanBanner = $("inv-iban-warning");
  if (ibanBanner) {
    ibanBanner.classList.toggle("hidden", Boolean(org && org.iban));
  }
  populateInvoiceContactDropdown();

  const allInvoices = snapshot.invoices || [];
  // Open invoices and drafts of other years are listed too, see `list_current_invoices`.
  const activeFyId = activeFiscalYear()?.id;
  const isOtherYear = (i) => Boolean(i.fiscal_year_id) && i.fiscal_year_id !== activeFyId;
  const rec = snapshot.receivables || null;
  const openMap = new Map();
  if (rec && Array.isArray(rec.open_items)) {
    for (const item of rec.open_items) {
      openMap.set(item.invoice_id, item);
    }
  }

  // Update Myyntireskontra KPI & aging bar
  if (rec) {
    if ($("rec-open-total")) $("rec-open-total").textContent = `${formatDecimalFi(rec.total_open_gross)} €`;
    const otherOpen = allInvoices.filter((i) => openMap.has(i.id) && isOtherYear(i)).length;
    if ($("rec-open-count")) {
      $("rec-open-count").textContent =
        `${rec.open_count} avointa laskua${otherOpen ? `, joista ${otherOpen} muilta tilikausilta` : ""}`;
    }
    if ($("rec-overdue-total")) $("rec-overdue-total").textContent = `${formatDecimalFi(rec.total_overdue_gross)} €`;
    const odCard = $("rec-overdue-card");
    if (odCard) odCard.classList.toggle("has-overdue", rec.overdue_count > 0);
    if ($("rec-overdue-aging")) {
      if (rec.overdue_count > 0 && rec.aging) {
        const parts = [];
        if (Number(rec.aging.overdue_1_30) > 0) parts.push(`1–30 pv: ${formatDecimalFi(rec.aging.overdue_1_30)} €`);
        if (Number(rec.aging.overdue_31_60) > 0) parts.push(`31–60 pv: ${formatDecimalFi(rec.aging.overdue_31_60)} €`);
        if (Number(rec.aging.overdue_61_plus) > 0) parts.push(`61+ pv: ${formatDecimalFi(rec.aging.overdue_61_plus)} €`);
        $("rec-overdue-aging").textContent = `${rec.overdue_count} kpl · ${parts.join(" · ")}`;
      } else {
        $("rec-overdue-aging").textContent = "Ei erääntyneitä";
      }
    }
    if ($("rec-notdue-total") && rec.aging) $("rec-notdue-total").textContent = `${formatDecimalFi(rec.aging.not_due)} €`;
    if ($("rec-draft-count")) $("rec-draft-count").textContent = `${rec.draft_count} luonnosta`;
    if ($("rec-paid-total")) $("rec-paid-total").textContent = `${formatDecimalFi(rec.total_paid_gross)} €`;
    if ($("rec-paid-count")) $("rec-paid-count").textContent = `${rec.paid_count} maksettua laskua · ${fiscalYearLabel(activeFyId)}`;
  }

  const openCount = allInvoices.filter((i) => i.status === "draft" || isOpenInvoice(i)).length;
  const badge = $("invoices-badge");
  if (badge) {
    badge.textContent = String(openCount);
    badge.classList.toggle("hidden", openCount === 0);
  }

  const filtered = invoiceStatusFilter === "all"
    ? allInvoices
    : invoiceStatusFilter === "overdue"
      ? allInvoices.filter((i) => openMap.get(i.id)?.is_overdue)
      : invoiceStatusFilter === "issued"
        ? allInvoices.filter(isOpenInvoice)
        : allInvoices.filter((i) => i.status === invoiceStatusFilter);

  const summary = $("inv-list-summary");
  if (summary) {
    summary.textContent = `${filtered.length} / ${allInvoices.length} laskua`;
  }

  const tbody = $("inv-list-body");
  if (!tbody) return;
  if (!filtered.length) {
    tbody.innerHTML =
      '<tr><td colspan="8" class="muted" style="text-align:center; padding: 24px;">Ei laskuja valitulla suodattimella.</td></tr>';
    return;
  }

  tbody.innerHTML = "";
  for (const inv of filtered) {
    const tr = document.createElement("tr");
    const isCredit = inv.kind === "credit_note";
    const openItem = openMap.get(inv.id);
    const isOverdue = Boolean(openItem && openItem.is_overdue);
    const statusLabel = isOverdue
      ? `Erääntynyt ${openItem.days_overdue} pv`
      : (INV_STATUS_LABELS[inv.status] || inv.status);
    const statusBadgeClass = isOverdue ? "overdue" : inv.status;
    const numLabel = isCredit ? `H-${inv.invoice_number}` : `#${inv.invoice_number}`;
    const grossText = isCredit ? `-${formatDecimalFi(inv.total_gross)}` : formatDecimalFi(inv.total_gross);
    const refText = formatRefDisplayJs(inv.reference_number);
    // Only an earlier version can have booked a payment twice.
    const bookedPayments = inv.is_paid_twice
      ? [...(inv.payments ?? []), ...(inv.partial_payments ?? [])].filter((p) => p.voucher_id && !p.is_cancelled).length
      : 0;
    let creditedText = "";
    // Also when a partial payment was reversed after the rest had been paid.
    if (inv.status === "issued" && Number(inv.open_gross) !== Number(inv.total_gross)) {
      creditedText = `avoinna ${formatDecimalFi(inv.open_gross)} €`;
    } else if (Number(inv.credited_gross) > 0 && inv.status !== "credited") {
      creditedText = `hyvitetty ${formatDecimalFi(inv.credited_gross)} €`;
    }

    // The table must fit in the default window, so a row shows its next step and the PDF. The
    // rest is in the row's menu.
    const button = (act, label, look = "ghost") =>
      `<button type="button" class="btn btn-${look} btn-sm inv-act-${act}">${label}</button>`;
    const menuItem = (act, label) =>
      `<button type="button" class="topbar-menu-item inv-act-${act}" role="menuitem">${label}</button>`;
    let actionsHtml = "";
    if (inv.status === "draft") {
      actionsHtml += button("finalize", "Viimeistele", "primary") + button("edit", "Muokkaa");
    } else if (isOpenInvoice(inv)) {
      actionsHtml += button("paid", "Kirjaa maksu", "secondary");
    }
    actionsHtml += button("pdf", "PDF");
    let menuHtml = menuItem("xml", "Vie verkkolasku (Finvoice XML)");
    if (inv.virtual_barcode) menuHtml += menuItem("copy-bc", "Kopioi virtuaaliviivakoodi");
    if (inv.status === "draft") {
      menuHtml += menuItem("delete", "Poista luonnos");
    } else if ((inv.status === "issued" || inv.status === "paid") && !isCredit) {
      menuHtml += menuItem("credit", "Luo hyvityslasku");
    }
    const menuLabel = `Lisää toimintoja: ${isCredit ? "hyvityslasku" : "lasku"} ${numLabel}`;
    actionsHtml += `<button type="button" class="btn btn-ghost btn-sm inv-menu-toggle" title="Lisää toimintoja" aria-label="${escapeHtml(menuLabel)}" aria-haspopup="menu" aria-expanded="false">⋯</button>`;
    actionsHtml += `<div class="topbar-menu-panel inv-menu hidden" role="menu" aria-label="${escapeHtml(menuLabel)}">${menuHtml}</div>`;

    tr.innerHTML = `
      <td style="font-family: var(--mono); font-weight: 700;">${escapeHtml(numLabel)}</td>
      <td><span class="inv-badge inv-badge-${escapeHtml(statusBadgeClass)}">${escapeHtml(statusLabel)}</span></td>
      <td>
        <strong>${escapeHtml(inv.buyer_name)}</strong>
        ${isOtherYear(inv) ? `<span class="entry-tag entry-tag-correction inv-year" title="Kuuluu toiseen tilikauteen">${escapeHtml(fiscalYearLabel(inv.fiscal_year_id))}</span>` : ""}
        ${inv.voucher_id ? '<span class="entry-tag entry-tag-receipt" title="Myyntitosite kirjattu kirjanpitoon">MY</span>' : ""}
        ${!inv.voucher_id && inv.staged_voucher_id ? '<span class="entry-tag entry-tag-correction" title="Odottaa hyväksyntää F8 Luonnoksissa">F8</span>' : ""}
        ${inv.payment_voucher_id ? '<span class="entry-tag entry-tag-receipt" title="Maksusuoritus kirjattu pankkitositteeksi">PA</span>' : ""}
        ${bookedPayments > 1 ? `<span class="entry-tag entry-tag-correction" title="Kirjanpidossa on tälle laskulle ${bookedPayments} maksua. Peru ylimääräinen maksutosite.">Maksettu ${bookedPayments} kertaa</span>` : ""}
      </td>
      <td style="font-family: var(--mono);">${escapeHtml(formatDateFi(inv.issue_date))}</td>
      <td style="font-family: var(--mono);">${escapeHtml(formatDateFi(inv.due_date))}</td>
      <td style="font-family: var(--mono); font-size: 12px;">${escapeHtml(refText)}</td>
      <td class="num money-lead money-end" style="font-weight: 600;">${escapeHtml(grossText)} €${creditedText ? `<div class="muted inv-credited">${escapeHtml(creditedText)}</div>` : ""}</td>
      <td class="inv-actions-td"><div class="inv-actions-cell">${actionsHtml}</div></td>
    `;

    tr.querySelector(".inv-menu-toggle").addEventListener("click", (e) => {
      const wasOpen = e.currentTarget.getAttribute("aria-expanded") === "true";
      closeInvoiceMenu();
      if (!wasOpen) openInvoiceMenu(e.currentTarget);
    });
    // Closed before the action runs, so that a dialog gives the focus back to the row.
    tr.querySelector(".inv-menu").addEventListener("click", () => closeInvoiceMenu(true), true);
    tr.querySelector(".inv-act-pdf")?.addEventListener("click", () => exportInvoicePdfInteractive(inv));
    tr.querySelector(".inv-act-xml")?.addEventListener("click", () => exportInvoiceFinvoiceInteractive(inv));
    tr.querySelector(".inv-act-copy-bc")?.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(inv.virtual_barcode);
        showToast("Virtuaaliviivakoodi kopioitu leikepöydälle.");
      } catch {
        showToast(inv.virtual_barcode);
      }
    });
    tr.querySelector(".inv-act-edit")?.addEventListener("click", () => openInvoiceEditor(inv));
    tr.querySelector(".inv-act-finalize")?.addEventListener("click", () => openFinalizeInvoiceModal(inv));
    tr.querySelector(".inv-act-delete")?.addEventListener("click", () =>
      confirmAndRun({
        title: "Poista laskuluonnos",
        message: `Poistetaanko laskuluonnos #${inv.invoice_number} (${inv.buyer_name})?`,
        confirmLabel: "Poista",
        run: (ledgerPath) => 
          invoke("delete_invoice_draft", { ledgerPath, invoiceId: inv.id, draftVersion: inv.updated_at }),
        done: `Laskuluonnos #${inv.invoice_number} poistettu`,
        afterRun: () => {
          if (editingInvoiceId === inv.id) closeInvoiceEditor();
        },
        refreshOptions: { preserveEntryForm: true },
      })
    );
    tr.querySelector(".inv-act-paid")?.addEventListener("click", () => openPayInvoiceModal(inv));
    tr.querySelector(".inv-act-credit")?.addEventListener("click", async () => {
      const draft = allInvoices.find(
        (i) => i.kind === "credit_note" && i.status === "draft" && i.credits_invoice_id === inv.id
      );
      const existing = draft
        ? `Laskulla on jo hyvityslaskun luonnos #${draft.invoice_number}. Laskua ei voi hyvittää yli sen summan. `
        : "";
      const ledgerPath = snapshot.file_path;
      try {
        const ok = await invoke("ask_confirm", {
          title: "Luo hyvityslasku",
          message: `${existing}Luodaanko ${draft ? "toinen " : ""}hyvityslaskuluonnos laskulle #${inv.invoice_number} (${inv.buyer_name})?`,
          confirmLabel: "Luo hyvityslasku",
        });
        if (!ok) return;
        // Not before the invoice, which can be dated later than today.
        const issueDate = inv.issue_date > todayIsoDate() ? inv.issue_date : todayIsoDate();
        const res = await invoke("create_credit_note_cmd", {
          ledgerPath,
          invoiceId: inv.id,
          issueDate,
          notes: null,
        });
        if (applyChangedSnapshot(ledgerPath, res.snapshot, { preserveEntryForm: true })) {
          openInvoiceEditor(res.invoice);
        }
        showToast(`Hyvityslaskuluonnos #${res.invoice.invoice_number} luotu.`);
      } catch (err) {
        showToast(String(err), true);
      }
    });

    tbody.appendChild(tr);
  }
}

async function exportInvoicePdfInteractive(inv) {
  try {
    const defaultName = inv.kind === "credit_note"
      ? `hyvityslasku-${inv.invoice_number}.pdf`
      : `lasku-${inv.invoice_number}.pdf`;
    const chosen = await invoke("pick_save_file", {
      title: "Tallenna lasku-PDF",
      defaultName,
      filterName: "PDF-tiedosto",
      extensions: ["pdf"],
    });
    if (!chosen) return;
    const res = await invoke("export_invoice_pdf_cmd", {
      invoiceId: inv.id,
      outputPath: chosen,
    });
    showToast(`Lasku-PDF tallennettu (${formatByteSize(res.byte_size)}): ${fileBasename(res.output_path)}`);
  } catch (err) {
    showToast(String(err), true);
  }
}

async function exportInvoiceFinvoiceInteractive(inv) {
  try {
    await invoke("check_invoice_finvoice_cmd", { invoiceId: inv.id });
  } catch (err) {
    // Too long for a toast, and the user needs it while adding the details.
    $("finvoice-missing-text").textContent = String(err);
    $("finvoice-missing-dialog").showModal();
    return;
  }
  try {
    const defaultName = inv.kind === "credit_note"
      ? `hyvityslasku-${inv.invoice_number}-finvoice3.xml`
      : `lasku-${inv.invoice_number}-finvoice3.xml`;
    const chosen = await invoke("pick_save_file", {
      title: "Tallenna Finvoice 3.0 XML -verkkolasku",
      defaultName,
      filterName: "Finvoice XML",
      extensions: ["xml"],
    });
    if (!chosen) return;
    const res = await invoke("export_invoice_finvoice_cmd", {
      invoiceId: inv.id,
      outputPath: chosen,
    });
    showToast(`Finvoice 3.0 XML tallennettu (${formatByteSize(res.byte_size)}): ${fileBasename(res.output_path)}`);
  } catch (err) {
    showToast(String(err), true);
  }
}

/// The id of the ended fiscal year where the sales voucher can be booked by the delivery date.
function deliveryBookingYear(inv) {
  return (snapshot.invoice_delivery_years || {})[inv.id];
}

const finalizeBookingMode = () => document.querySelector('input[name="fin-booking"]:checked')?.value ?? "stage";

/// Offer the delivery date only when a voucher is made: with cash-basis bookkeeping there is none.
function updateDeliveryDateOffer() {
  const inv = pendingFinalizeInvoice;
  const isOffered = Boolean(inv && deliveryBookingYear(inv)) && finalizeBookingMode() !== "none";
  $("fin-inv-by-delivery-row").classList.toggle("hidden", !isOffered);
  if (!isOffered) $("fin-inv-by-delivery").checked = false;
}

/// The same rule as `LedgerStore::delivery_year_note`.
function deliveryYearNote(inv) {
  const fy = snapshot.fiscal_years.find((f) => f.id === inv.fiscal_year_id);
  const day = inv.delivery_date;
  if (inv.kind === "credit_note" || !fy || !day || (fy.start_date <= day && day <= fy.end_date)) return "";
  const outside = `Toimituspäivä ${formatDateFi(day)} ei ole laskun tilikaudella (${fiscalYearLabel(fy.id)}). `;
  if (deliveryBookingYear(inv)) {
    return outside + `Myyntitosite päivätään laskun päivälle ${formatDateFi(inv.issue_date)}, ellet valitse toimituspäivää.`;
  }
  return outside +
    `Myyntitosite päivätään laskun päivälle ${formatDateFi(inv.issue_date)}. ` +
    "Tarkista, mille tilikaudelle ja ALV-kaudelle myynti kuuluu.";
}

/// What to check before an invoice to another EU country is locked.
function buyerVatNote(inv) {
  const lines = inv.lines || [];
  const reasons = new Set(lines.map((l) => l.vat_reason).filter(Boolean));
  const notes = [];
  if (lines.some((l) => l.reverse_charge)) notes.push("Laskulle tulee merkintä käännetystä verovelvollisuudesta.");
  if (reasons.has("eu_goods")) notes.push("Laskulle tulee merkintä yhteisömyynnistä.");
  if (reasons.has("eu_service") || reasons.has("eu_goods")) {
    notes.push("kirja tarkistaa vain ostajan ALV-tunnuksen muodon. Tarkista tunnuksen voimassaolo EU:n VIES-palvelussa.");
  }
  if (reasons.has("construction")) {
    notes.push("Tarkista, että ostaja myy rakentamispalveluja muutenkin kuin satunnaisesti. Muuten myyntiin lisätään ALV.");
  }
  if (reasons.has("scrap_metal")) notes.push("Tarkista, että ostaja on arvonlisäverovelvollisten rekisterissä.");
  if (notes.length) return notes.join(" ");
  const prefix = (inv.buyer_vat_id || "").slice(0, 2);
  const isEu = ["EL", "XI"].includes(prefix) || countries.some((c) => c.is_eu && c.code === prefix);
  if (prefix === "FI" || !isEu || !lines.some((l) => Number(l.vat_rate) === 0)) return "";
  return "Laskulla on 0 %:n myyntiä toiseen EU-maahan ilman merkintää verottomuuden syystä. " +
    "Jos myyt palvelua, valitse riville ALV-koodi EU-PALV0. Jos myyt tavaraa yhteisömyyntinä, valitse EU-TAV0.";
}

function openFinalizeInvoiceModal(inv) {
  pendingFinalizeInvoice = inv;
  const label = inv.kind === "credit_note" ? `Hyvityslasku #${inv.invoice_number}` : `Lasku #${inv.invoice_number}`;
  $("fin-inv-title").textContent = `Viimeistele ${label}`;
  $("fin-inv-desc").textContent =
    `${inv.buyer_name} — ${formatDecimalFi(inv.total_gross)} €, viite ${formatRefDisplayJs(inv.reference_number)}. Viimeistelyn jälkeen laskun tiedot lukitaan muuttumattomiksi.`;
  const deliveryNote = deliveryYearNote(inv);
  $("fin-inv-delivery-note").textContent = deliveryNote;
  $("fin-inv-delivery-note").classList.toggle("hidden", !deliveryNote);
  $("fin-inv-by-delivery").checked = false;
  $("fin-inv-by-delivery-label").textContent = deliveryBookingYear(inv)
    ? `Päivää myyntitosite toimituspäivälle ${formatDateFi(inv.delivery_date)} (${fiscalYearLabel(deliveryBookingYear(inv))})`
    : "";
  updateDeliveryDateOffer();
  const vatWarnings = (snapshot.invoice_vat_warnings || {})[inv.id] || [];
  $("fin-inv-rate-note").textContent = vatWarnings.join(" ");
  $("fin-inv-rate-note").classList.toggle("hidden", !vatWarnings.length);
  const vatNote = buyerVatNote(inv);
  $("fin-inv-vat-note").textContent = vatNote;
  $("fin-inv-vat-note").classList.toggle("hidden", !vatNote);
  $("fin-inv-error").classList.add("hidden");
  $("finalize-invoice-dialog").showModal();
}

function openPayInvoiceModal(inv) {
  pendingPayInvoiceId = inv.id;
  pendingPayOpenGross = inv.open_gross;
  const bankAcc = (snapshot && snapshot.default_bank_account) || "1910";
  const fy = activeFiscalYear();
  let payIso = todayIsoDate();
  // The payment goes to the year of its date, which need not be the active one.
  if (fy && !openFiscalYearOn(payIso)) {
    payIso = inv.due_date || fy.start_date;
  }
  const reduced = [
    Number(inv.credited_gross) > 0 ? `, hyvitetty ${formatDecimalFi(inv.credited_gross)} €` : "",
    Number(inv.partially_paid_gross) > 0 ? `, maksettu ${formatDecimalFi(inv.partially_paid_gross)} €` : "",
  ].join("");
  const credited = reduced ? ` (laskun summa ${formatDecimalFi(inv.total_gross)} €${reduced})` : "";
  $("pay-inv-title").textContent = `Kirjaa maksu — Lasku #${inv.invoice_number}`;
  $("pay-inv-desc").textContent =
    `${inv.buyer_name} · ${formatDecimalFi(inv.open_gross)} €${credited} · viite ${formatRefDisplayJs(inv.reference_number)}`;
  setDateInputIso($("pay-inv-date"), payIso);
  $("pay-inv-bank").value = bankAcc;
  $("pay-inv-create-voucher").checked = true;
  const isAccrual = Boolean(inv.voucher_id || inv.staged_voucher_id);
  $("pay-inv-voucher-hint").textContent = isAccrual
    ? `Kirjaa PA-maksutosite kirjanpitoon (Debet ${bankAcc} / Kredit ${inv.receivable_account_code} Myyntisaamiset).`
    : `Kirjaa maksuperusteinen PA-myyntitosite (Debet ${bankAcc} / Kredit myyntitilit + ALV).`;
  $("pay-inv-error").classList.add("hidden");
  $("pay-invoice-dialog").showModal();
}

function openBillingDialog() {
  if (!snapshot) {
    showToast("Avaa tai luo ensin .kirja-tiedosto.", true);
    return;
  }
  const org = snapshot.organization;
  $("bill-name").value = org.name || "";
  $("bill-bid").value = org.business_id || "";
  $("bill-iban").value = org.iban || "";
  $("bill-bic").value = org.bic || "";
  if ($("bill-bank-name")) $("bill-bank-name").value = org.bank_name || "";
  $("bill-street").value = org.street_address || "";
  $("bill-postal").value = org.postal_code || "";
  $("bill-city").value = org.city || org.domicile || "";
  $("bill-vat-id").value = org.vat_id || "";
  $("bill-vat-reg").checked = Boolean(org.vat_registered);
  if ($("bill-single-series")) {
    $("bill-single-series").checked = Boolean(org.single_series_code);
    $("bill-single-series-code").value = org.single_series_code || "MU";
  }
  $("bill-email").value = org.email || "";
  $("bill-phone").value = org.phone || "";
  $("bill-terms").value = org.default_payment_terms_days ?? 14;
  // An invalid rate from an earlier version is shown as it is.
  $("bill-interest").value = (org.default_late_interest_pct || "").replace(/^(\d+)\.(\d+)$/, "$1,$2");
  const issues = snapshot.billing_issues || [];
  $("bill-issues").textContent = issues.join(" ");
  $("bill-issues").classList.toggle("hidden", !issues.length);
  if ($("bill-einvoice-addr")) $("bill-einvoice-addr").value = org.einvoice_address || "";
  if ($("bill-einvoice-op")) $("bill-einvoice-op").value = org.einvoice_operator || "";
  $("bill-footer").value = org.invoice_footer || "";
  $("billing-dialog").showModal();
}

function resetContactForm() {
  contactFormId += 1;
  editingContactId = null;
  $("contact-add-form")?.reset();
  setCountry($("ct-country"), "FI");
  if ($("ct-form-title")) $("ct-form-title").textContent = "Lisää uusi asiakas";
  if ($("ct-submit-btn")) $("ct-submit-btn").textContent = "+ Tallenna asiakas";
  $("ct-cancel-edit")?.classList.add("hidden");
  renderContactsModalList();
}

function startEditingContact(c) {
  contactFormId += 1;
  editingContactId = c.id;
  $("ct-name").value = c.name || "";
  $("ct-bid").value = c.business_id || "";
  $("ct-vat-id").value = c.vat_id || "";
  setCountry($("ct-country"), c.country);
  $("ct-terms").value = Number.isInteger(c.payment_terms_days) ? String(c.payment_terms_days) : "";
  $("ct-street").value = c.street_address || "";
  $("ct-postal").value = c.postal_code || "";
  $("ct-city").value = c.city || "";
  $("ct-email").value = c.email || "";
  if ($("ct-phone")) $("ct-phone").value = c.phone || "";
  if ($("ct-ref-note")) $("ct-ref-note").value = c.reference_note || "";
  if ($("ct-einvoice-addr")) $("ct-einvoice-addr").value = c.einvoice_address || "";
  if ($("ct-einvoice-op")) $("ct-einvoice-op").value = c.einvoice_operator || "";
  if ($("ct-form-title")) $("ct-form-title").textContent = `Muokkaa asiakasta: ${c.name}`;
  if ($("ct-submit-btn")) $("ct-submit-btn").textContent = "Tallenna muutokset";
  $("ct-cancel-edit")?.classList.remove("hidden");
  renderContactsModalList();
  $("ct-name")?.focus();
}

function renderContactsModalList() {
  const tbody = $("contacts-list-body");
  if (!tbody || !snapshot) return;
  const list = snapshot.contacts || [];
  if (!list.length) {
    tbody.innerHTML =
      '<tr><td colspan="5" class="muted" style="text-align:center; padding: 16px;">Ei tallennettuja asiakkaita.</td></tr>';
    return;
  }
  tbody.innerHTML = "";
  for (const c of list) {
    const addr = [c.street_address, [c.postal_code, c.city].filter(Boolean).join(" ")]
      .filter(Boolean)
      .join(", ");
    const issue = snapshot.contact_issues?.[c.id];
    const contactInfoParts = [];
    if (c.email) contactInfoParts.push(escapeHtml(c.email));
    if (c.einvoice_address) {
      const opSuffix = c.einvoice_operator ? ` (${escapeHtml(c.einvoice_operator)})` : "";
      contactInfoParts.push(`<span class="mono" style="font-size: 11.5px; color: var(--muted);">OVT: ${escapeHtml(c.einvoice_address)}${opSuffix}</span>`);
    }
    const tr = document.createElement("tr");
    if (editingContactId === c.id) tr.classList.add("ct-row-editing");
    tr.innerHTML = `
      <td><strong>${escapeHtml(c.name)}</strong>${Number.isInteger(c.payment_terms_days) ? `<div class="muted" style="font-size: 11.5px;">${c.payment_terms_days} pv netto</div>` : ""}</td>
      <td><span style="font-family: var(--mono);">${escapeHtml(c.business_id || "—")}</span>${issue ? `<div style="color: var(--err); font-size: 11.5px;">${escapeHtml(issue)}</div>` : ""}</td>
      <td>${escapeHtml(addr || "—")}</td>
      <td>${contactInfoParts.length ? contactInfoParts.join("<br>") : "—"}</td>
      <td style="text-align: right; white-space: nowrap;">
        <button type="button" class="btn btn-ghost btn-sm ct-edit-btn">Muokkaa</button>
        <button type="button" class="btn btn-ghost btn-sm ct-del-btn">Poista</button>
      </td>
    `;
    tr.querySelector(".ct-edit-btn").addEventListener("click", () => startEditingContact(c));
    tr.querySelector(".ct-del-btn").addEventListener("click", async () => {
      await confirmAndRun({
        title: "Poista asiakas",
        message: `Poistetaanko asiakas ${quoteBriefly(c.name)}? Toimintoa ei voi perua. Laskut säilyvät ennallaan.`,
        confirmLabel: "Poista",
        run: (ledgerPath) => invoke("delete_contact", { ledgerPath, contactId: c.id }),
        done: `Asiakas ${quoteBriefly(c.name)} poistettu`,
        afterRun: () => {
          if (editingContactId === c.id) resetContactForm();
        },
        refreshOptions: { preserveEntryForm: true },
      });
      renderContactsModalList();
    });
    tbody.appendChild(tr);
  }
}

// Event listeners for Invoicing (Laskutus)
$("btn-new-invoice")?.addEventListener("click", () => openInvoiceEditor(null));
$("btn-close-inv-editor")?.addEventListener("click", closeInvoiceEditor);
$("btn-inv-cancel")?.addEventListener("click", closeInvoiceEditor);
$("btn-inv-add-line")?.addEventListener("click", () => addInvoiceLineRow());
$("btn-open-billing")?.addEventListener("click", openBillingDialog);
$("btn-warn-open-billing")?.addEventListener("click", openBillingDialog);
$("bill-cancel")?.addEventListener("click", () => $("billing-dialog").close());
$("btn-open-contacts")?.addEventListener("click", () => {
  if (!snapshot) {
    showToast("Avaa tai luo ensin .kirja-tiedosto.", true);
    return;
  }
  resetContactForm();
  $("contacts-dialog").showModal();
});
$("contacts-close")?.addEventListener("click", () => {
  resetContactForm();
  $("contacts-dialog").close();
});
$("ct-cancel-edit")?.addEventListener("click", () => resetContactForm());
$("fin-inv-cancel")?.addEventListener("click", () => $("finalize-invoice-dialog").close());
$("pay-inv-cancel")?.addEventListener("click", () => $("pay-invoice-dialog").close());

$("pay-invoice-form")?.addEventListener("submit", async (e) => {
  e.preventDefault();
  const invoiceId = pendingPayInvoiceId;
  if (!invoiceId) return;
  // The dialog may be closed and opened for another invoice before the answer comes.
  const ownsDialog = () => $("pay-invoice-dialog").open && pendingPayInvoiceId === invoiceId;
  // A toast would be behind the dialog.
  const showError = (message) => {
    $("pay-inv-error").textContent = message;
    $("pay-inv-error").classList.remove("hidden");
  };
  $("pay-inv-error").classList.add("hidden");
  const paidIso = parseFiDateToIso($("pay-inv-date").value);
  if (!paidIso) {
    showError("Tarkista maksupäivä (pp.kk.vvvv).");
    $("pay-inv-date").focus();
    return;
  }
  const createVoucher = $("pay-inv-create-voucher").checked;
  let bankAccount;
  try {
    bankAccount = createVoucher ? requireInput($("pay-inv-bank"), "Pankkitili") : null;
  } catch (err) {
    showError(err.message);
    return;
  }
  const ledgerPath = snapshot.file_path;
  try {
    const res = await invoke("record_invoice_payment_cmd", {
      ledgerPath,
      invoiceId,
      paidAt: paidIso,
      bankAccount,
      createVoucher,
      expectedOpen: pendingPayOpenGross,
    });
    if (applyChangedSnapshot(ledgerPath, res.snapshot, { preserveEntryForm: true }) && ownsDialog()) {
      $("pay-invoice-dialog").close();
      pendingPayInvoiceId = null;
    }
    if (res.payment_voucher_number) {
      showToast(`Lasku #${res.invoice.invoice_number} maksettu ja kirjattu tositteeksi ${res.payment_voucher_number}${otherYearNote(openFiscalYearOn(paidIso)?.id)}.`);
    } else {
      showToast(`Lasku #${res.invoice.invoice_number} merkitty maksetuksi.`);
    }
  } catch (err) {
    if (ownsDialog()) {
      showError(String(err));
    } else {
      showToast(String(err), true);
    }
  }
});

$("inv-status-filters")?.querySelectorAll("[data-inv-filter]").forEach((btn) => {
  btn.addEventListener("click", () => {
    invoiceStatusFilter = btn.dataset.invFilter || "all";
    $("inv-status-filters").querySelectorAll("[data-inv-filter]").forEach((b) => {
      b.classList.toggle("active-filter", b === btn);
    });
    renderInvoices();
  });
});

$("inv-contact-select")?.addEventListener("change", () => {
  if (!snapshot) return;
  const cid = $("inv-contact-select").value;
  const c = (snapshot.contacts || []).find((x) => x.id === cid);
  if (!c) return;
  $("inv-buyer-name").value = c.name || "";
  $("inv-buyer-bid").value = c.business_id || "";
  $("inv-buyer-vat-id").value = c.vat_id || "";
  setCountry($("inv-buyer-country"), c.country);
  $("inv-buyer-address").value = c.street_address || "";
  $("inv-buyer-postal").value = c.postal_code || "";
  $("inv-buyer-city").value = c.city || "";
  $("inv-buyer-email").value = c.email || "";
  if (c.reference_note) $("inv-your-ref").value = c.reference_note;
  if (Number.isInteger(c.payment_terms_days)) {
    $("inv-terms").value = c.payment_terms_days;
    const issueIso = parseFiDateToIso($("inv-issue-date").value);
    if (issueIso) setDateInputIso($("inv-due-date"), addDaysIso(issueIso, c.payment_terms_days));
  }
  recalcInvoiceTotals();
});

const syncInvDueFromTerms = () => {
  const issueIso = parseFiDateToIso($("inv-issue-date").value);
  const terms = Number($("inv-terms").value);
  if (issueIso && Number.isFinite(terms) && terms >= 0) {
    setDateInputIso($("inv-due-date"), addDaysIso(issueIso, terms));
  }
  recalcInvoiceTotals();
};
$("inv-issue-date")?.addEventListener("change", () => {
  const issueIso = parseFiDateToIso($("inv-issue-date").value);
  if (invDeliveryFollowsIssue && issueIso) setDateInputIso($("inv-delivery-date"), issueIso);
  syncInvDueFromTerms();
});
["input", "change"].forEach((type) => {
  $("inv-delivery-date")?.addEventListener(type, () => {
    invDeliveryFollowsIssue = false;
  });
});
$("inv-terms")?.addEventListener("change", syncInvDueFromTerms);
["inv-number", "inv-due-date", "inv-ref-format", "inv-custom-ref"].forEach((id) => {
  $(id)?.addEventListener("input", () => recalcInvoiceTotals());
  $(id)?.addEventListener("change", () => recalcInvoiceTotals());
});

$("invoice-editor-card")?.addEventListener("submit", async (e) => {
  e.preventDefault();
  if (!snapshot) return;
  const fy = activeFiscalYear();
  if (!fy) {
    showToast("Aktiivista tilikautta ei löytynyt.", true);
    return;
  }
  const issueIso = parseFiDateToIso($("inv-issue-date").value);
  const dueIso = parseFiDateToIso($("inv-due-date").value);
  if (!issueIso || !dueIso) {
    showToast("Tarkista päivämäärät (muoto pp.kk.vvvv).", true);
    return;
  }
  let deliveryIso, receivableAccount, lines;
  try {
    deliveryIso = optionalDateInputIso($("inv-delivery-date"), "toimituspäivä");
    receivableAccount = requireInput($("inv-receivable-acc"), "Saamistili");
    lines = collectInvoiceLinesFromDom();
  } catch (err) {
    showToast(err.message, true);
    return;
  }
  if (!lines.length) {
    showToast("Lisää vähintään yksi laskurivi.", true);
    return;
  }
  const ledgerPath = snapshot.file_path;
  const editor = invoiceEditorId;
  if (savingInvoiceEditorId === editor) return;
  savingInvoiceEditorId = editor;
  try {
    const res = await invoke("save_invoice_draft", {
      ledgerPath,
      req: {
        invoice_id: editingInvoiceId,
        draft_version: editingInvoiceVersion,
        // Used only if the date is in no fiscal year.
        fiscal_year_id: snapshot.invoices.find((i) => i.id === editingInvoiceId)?.fiscal_year_id || fy.id,
        invoice_number: Number($("inv-number").value) || null,
        kind: editingInvoiceKind,
        language: $("inv-language") ? $("inv-language").value || "fi" : "fi",
        credits_invoice_id: editingCreditsInvoiceId,
        contact_id: $("inv-contact-select").value || null,
        buyer_name: $("inv-buyer-name").value.trim(),
        buyer_business_id: $("inv-buyer-bid").value.trim() || null,
        buyer_address: $("inv-buyer-address").value.trim() || null,
        buyer_postal_code: $("inv-buyer-postal").value.trim() || null,
        buyer_city: $("inv-buyer-city").value.trim() || null,
        buyer_vat_id: $("inv-buyer-vat-id").value.trim() || null,
        buyer_country: $("inv-buyer-country").value || null,
        buyer_email: $("inv-buyer-email").value.trim() || null,
        issue_date: issueIso,
        due_date: dueIso,
        delivery_date: deliveryIso,
        payment_terms_days: Number($("inv-terms").value) || 0,
        late_interest_pct: $("inv-interest").value.trim() || null,
        our_reference: $("inv-our-ref").value.trim() || null,
        your_reference: $("inv-your-ref").value.trim() || null,
        reference_format: $("inv-ref-format").value || "finnish",
        reference_number: $("inv-custom-ref").value.trim() || null,
        receivable_account_code: receivableAccount,
        notes: $("inv-notes").value.trim() || null,
        lines,
      },
    });
    // Another invoice may have been opened meanwhile.
    if (applyChangedSnapshot(ledgerPath, res.snapshot, { preserveEntryForm: true }) && editor === invoiceEditorId) {
      closeInvoiceEditor();
    }
    showToast(`Laskuluonnos #${res.invoice.invoice_number} tallennettu (viite ${formatRefDisplayJs(res.invoice.reference_number)}).`);
  } catch (err) {
    showToast(String(err), true);
    // If someone else has changed the draft, *Muokkaa* must open it as it is now.
    refreshSnapshotIfChanged();
  } finally {
    if (savingInvoiceEditorId === editor) savingInvoiceEditorId = null;
  }
});

$("billing-form")?.addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    const ledgerPath = snapshot.file_path;
    const snap = await invoke("update_organization_billing", {
      ledgerPath,
      update: {
        name: $("bill-name").value.trim(),
        business_id: $("bill-bid").value.trim(),
        iban: $("bill-iban").value.trim(),
        bic: $("bill-bic").value.trim(),
        bank_name: $("bill-bank-name") ? $("bill-bank-name").value.trim() : undefined,
        street_address: $("bill-street").value.trim(),
        postal_code: $("bill-postal").value.trim(),
        city: $("bill-city").value.trim(),
        vat_id: $("bill-vat-id").value.trim(),
        vat_registered: $("bill-vat-reg").checked,
        single_series_code: $("bill-single-series")
          ? $("bill-single-series").checked
            ? ($("bill-single-series-code").value.trim() || "MU")
            : ""
          : undefined,
        email: $("bill-email").value.trim(),
        phone: $("bill-phone").value.trim(),
        // A number input is empty also when its text is not a number. 0 days is a valid term.
        default_payment_terms_days: $("bill-terms").value === "" ? 14 : Number($("bill-terms").value),
        default_late_interest_pct: $("bill-interest").value.trim(),
        invoice_footer: $("bill-footer").value.trim(),
        einvoice_address: $("bill-einvoice-addr") ? $("bill-einvoice-addr").value.trim() : undefined,
        einvoice_operator: $("bill-einvoice-op") ? $("bill-einvoice-op").value.trim() : undefined,
      },
    });
    if (applyChangedSnapshot(ledgerPath, snap, { preserveEntryForm: true })) {
      $("billing-dialog").close();
      recalcInvoiceTotals();
    }
    const issues = snap.billing_issues || [];
    showToast(["Yrityksen laskutustiedot tallennettu.", ...issues].join(" "), issues.length > 0);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("contact-add-form")?.addEventListener("submit", async (e) => {
  e.preventDefault();
  const form = contactFormId;
  if (savingContactFormId === form) return;
  savingContactFormId = form;
  try {
    const termsVal = $("ct-terms").value.trim();
    const isEdit = Boolean(editingContactId);
    const ledgerPath = snapshot.file_path;
    const snap = await invoke("save_contact", {
      ledgerPath,
      id: editingContactId,
      input: {
        name: $("ct-name").value.trim(),
        business_id: $("ct-bid").value.trim() || null,
        street_address: $("ct-street").value.trim() || null,
        postal_code: $("ct-postal").value.trim() || null,
        city: $("ct-city").value.trim() || null,
        vat_id: $("ct-vat-id").value.trim() || null,
        country: $("ct-country").value || null,
        email: $("ct-email").value.trim() || null,
        phone: $("ct-phone")?.value.trim() || null,
        reference_note: $("ct-ref-note")?.value.trim() || null,
        payment_terms_days: termsVal ? Number(termsVal) : null,
        einvoice_address: $("ct-einvoice-addr")?.value.trim() || null,
        einvoice_operator: $("ct-einvoice-op")?.value.trim() || null,
      },
    });
    if (applyChangedSnapshot(ledgerPath, snap, { preserveEntryForm: true })) {
      // Another customer may have been opened meanwhile.
      if (form === contactFormId) resetContactForm();
      else renderContactsModalList();
    }
    showToast(isEdit ? "Asiakkaan tiedot päivitetty." : "Asiakas tallennettu.");
  } catch (err) {
    showToast(String(err), true);
  } finally {
    if (savingContactFormId === form) savingContactFormId = null;
  }
});

for (const radio of document.querySelectorAll('input[name="fin-booking"]')) {
  radio.addEventListener("change", updateDeliveryDateOffer);
}

$("finalize-invoice-form")?.addEventListener("submit", async (e) => {
  e.preventDefault();
  const invoice = pendingFinalizeInvoice;
  if (!invoice) return;
  // The dialog may be closed and opened for another invoice before the answer comes.
  const ownsDialog = () => $("finalize-invoice-dialog").open && pendingFinalizeInvoice === invoice;
  $("fin-inv-error").classList.add("hidden");
  const bookingMode = finalizeBookingMode();
  const byDeliveryDate = $("fin-inv-by-delivery").checked;
  const voucherYear = byDeliveryDate ? deliveryBookingYear(invoice) : invoice.fiscal_year_id;
  const ledgerPath = snapshot.file_path;
  try {
    const res = await invoke("finalize_invoice_cmd", {
      ledgerPath,
      invoice,
      bookingMode,
      byDeliveryDate,
    });
    if (applyChangedSnapshot(ledgerPath, res.snapshot, { preserveEntryForm: true })) {
      if (ownsDialog()) {
        $("finalize-invoice-dialog").close();
        pendingFinalizeInvoice = null;
      }
      if (editingInvoiceId === res.invoice.id) closeInvoiceEditor();
    }
    if (res.voucher_number) {
      showToast(`Lasku #${res.invoice.invoice_number} viimeistelty ja kirjattu tositteeksi ${res.voucher_number}${otherYearNote(voucherYear)}.`);
    } else if (res.staged_voucher_id) {
      showToast(`Lasku #${res.invoice.invoice_number} viimeistelty ja MY-luonnos luotu F8 Luonnoksiin${otherYearNote(voucherYear)}.`);
    } else {
      const unbooked = bookingMode === "none" || res.invoice.kind !== "credit_note" ? "" : " Tositetta ei tehty, koska hyvitetyn laskun myynti ei ole kirjanpidossa.";
      showToast(`Lasku #${res.invoice.invoice_number} viimeistelty.${unbooked}`);
    }
  } catch (err) {
    // A toast would be behind the dialog.
    if (ownsDialog()) {
      $("fin-inv-error").textContent = String(err);
      $("fin-inv-error").classList.remove("hidden");
    } else {
      showToast(String(err), true);
    }
    // Someone else may have changed the draft: show it as it is now behind the dialog.
    refreshSnapshotIfChanged();
  }
});

// Initialize theme, app version metadata, Finnish date inputs & blank entry rows on load
applyThemePreference(readSavedTheme(), false);
if (zoomLevel !== 1) applyZoom();
loadAppInfo();
loadCountries();
initFiDateInputs();
initAccountFields();
resetEntryLines();
refreshModelStatus();
initOsFileOpen();
autoCheckForUpdate();
