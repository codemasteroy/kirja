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
let editingDraftId = null;
let editingDraftSource = null;
let editingDraftNotes = null;
let activePreviewReceipt = null;
let activePreviewBlobUrl = null;
let selectedAccountCode = null;
let accountLedgerData = null;
let accountLedgerRequestSeq = 0;

const $ = (id) => document.getElementById(id);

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

function base64ToBlobUrl(b64, mimeType) {
  const binStr = atob(b64);
  const bytes = new Uint8Array(binStr.length);
  for (let i = 0; i < binStr.length; i++) {
    bytes[i] = binStr.charCodeAt(i);
  }
  const blob = new Blob([bytes], { type: mimeType });
  return URL.createObjectURL(blob);
}

function closeReceiptPreview() {
  const dlg = $("receipt-preview-dialog");
  if (dlg && dlg.open) dlg.close();
  if (activePreviewBlobUrl) {
    URL.revokeObjectURL(activePreviewBlobUrl);
    activePreviewBlobUrl = null;
  }
  activePreviewReceipt = null;
  const body = $("rp-body");
  if (body) body.innerHTML = "";
}

async function openReceiptPreview(receiptId) {
  try {
    const res = await invoke("get_receipt_preview", { receiptId });
    showReceiptPreviewModal(res.meta, res.data_base64, true);
  } catch (err) {
    showToast(String(err), true);
  }
}

async function openStagedReceiptPreview(stagedReceiptId) {
  try {
    const res = await invoke("get_staged_receipt_preview", { stagedReceiptId });
    showReceiptPreviewModal(res.meta, res.data_base64, false);
  } catch (err) {
    showToast(String(err), true);
  }
}

function showReceiptPreviewModal(meta, dataBase64, canExport) {
  if (activePreviewBlobUrl) {
    URL.revokeObjectURL(activePreviewBlobUrl);
    activePreviewBlobUrl = null;
  }
  activePreviewReceipt = canExport ? meta : null;
  activePreviewBlobUrl = base64ToBlobUrl(dataBase64, meta.mime_type);

  $("rp-title").textContent = meta.filename;
  $("rp-meta").textContent = `${receiptKindLabel(meta.mime_type)} · ${formatByteSize(meta.byte_size)} · SHA-256: ${meta.sha256_hex}`;
  const exportBtn = $("rp-export");
  if (exportBtn) exportBtn.classList.toggle("hidden", !canExport);

  const body = $("rp-body");
  body.innerHTML = "";
  if (meta.mime_type === "application/pdf") {
    const iframe = document.createElement("iframe");
    iframe.src = activePreviewBlobUrl;
    iframe.title = meta.filename;
    iframe.setAttribute("referrerpolicy", "no-referrer");
    body.appendChild(iframe);
  } else {
    const img = document.createElement("img");
    img.src = activePreviewBlobUrl;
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
      `Kuitti '${res.filename}' tallennettu (${formatByteSize(res.byte_size)}, SHA-256 varmennettu).`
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

function parseCents(raw) {
  if (!raw) return 0;
  const cleaned = raw.trim().replace(/\s+/g, "").replace(",", ".");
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

function switchView(name) {
  document.querySelectorAll(".nav-item").forEach((b) => {
    b.classList.toggle("active", b.dataset.view === name);
  });
  document.querySelectorAll(".view").forEach((s) => {
    s.classList.toggle("active", s.id === `view-${name}`);
  });
  if (name === "entry") {
    $("v-desc").focus();
  } else if (name === "drafts") {
    refreshMcpConfig();
    refreshSnapshotIfChanged();
  } else if (name === "journal" || name === "accounts") {
    refreshSnapshotIfChanged();
  }
}

async function refreshSnapshotIfChanged({ force = false, preserveEntryForm = true } = {}) {
  if (!snapshot || snapshotRefreshInFlight) return false;
  snapshotRefreshInFlight = true;
  try {
    const data = await invoke("get_ledger_snapshot");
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

function clearDraftEditingState() {
  editingDraftId = null;
  editingDraftSource = null;
  editingDraftNotes = null;
  const banner = $("editing-draft-banner");
  if (banner) banner.classList.add("hidden");
  const saveBtn = $("btn-save-draft");
  if (saveBtn) saveBtn.textContent = "Tallenna luonnoksena";
}

function applySnapshot(data, opts = {}) {
  const preserveEntryForm = Boolean(opts.preserveEntryForm);
  const ledgerChanged = !snapshot || snapshot.file_path !== data.file_path;
  const fyChanged = !snapshot || snapshot.active_fiscal_year_id !== data.active_fiscal_year_id;
  snapshot = data;
  snapshotDigest = opts.digest || JSON.stringify(data);
  if (ledgerChanged) {
    pendingReceiptPaths = [];
    clearDraftEditingState();
    renderPendingReceipts();
    closeAccountDetail();
  } else if (fyChanged && selectedAccountCode) {
    if ($("ad-start-date")) $("ad-start-date").value = "";
    if ($("ad-end-date")) $("ad-end-date").value = "";
  }
  const fy = activeFiscalYear();
  $("org-subtitle").textContent = `${data.organization.name} — ${data.file_path}`;

  // Populate fiscal year selector in top bar
  const fySelect = $("fy-select");
  fySelect.innerHTML = "";
  fySelect.disabled = !data.fiscal_years.length;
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

  // Smart-pick existing account codes for CSV import defaults (only on ledger open / full reset)
  if (ledgerChanged || !preserveEntryForm) {
    const postableCodes = new Set(
      data.accounts.filter((a) => !a.is_heading && a.is_active).map((a) => a.code)
    );
    const pickFirst = (candidates, fallback) =>
      candidates.find((c) => postableCodes.has(c)) || fallback;
    $("csv-bank-acct").value = pickFirst(["1910", "1901"], $("csv-bank-acct").value || "1910");
    $("csv-credit-acct").value = pickFirst(["3000", "3500", "2990"], "2990");
    $("csv-debit-acct").value = pickFirst(["4000", "7000", "2990"], "2990");
    $("csv-vat-debit-acct").value = pickFirst(["1763"], "1763");
    $("csv-vat-credit-acct").value = pickFirst(["2939"], "2939");
  }

  // Keep voucher date within active fiscal year range
  if (fy && !preserveEntryForm) {
    const curDate = $("v-date").value;
    if (!curDate || curDate < fy.start_date || curDate > fy.end_date) {
      $("v-date").value = fy.start_date;
    }
  }

  // Account datalist for fast keyboard autocomplete
  const dl = $("account-datalist");
  dl.innerHTML = "";
  for (const acc of data.accounts) {
    if (acc.is_heading || !acc.is_active) continue;
    const opt = document.createElement("option");
    opt.value = acc.code;
    opt.label = `${acc.code} ${acc.name}`;
    dl.appendChild(opt);
  }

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
        `<option value="${escapeHtml(vc.code)}">${escapeHtml(vc.code)} (${escapeHtml(vc.rate)}%)</option>`
      );
    }
  }
  return opts.join("");
}

function addEntryLine(prefill = {}) {
  const tr = document.createElement("tr");
  tr.innerHTML = `
    <td><input type="text" class="line-account" list="account-datalist" placeholder="1910" value="${escapeHtml(prefill.account || "")}" /></td>
    <td><input type="text" class="line-debit num" placeholder="0,00" value="${escapeHtml(prefill.debit || "")}" /></td>
    <td><input type="text" class="line-credit num" placeholder="0,00" value="${escapeHtml(prefill.credit || "")}" /></td>
    <td><select class="line-vat">${buildVatOptions()}</select></td>
    <td><input type="text" class="line-desc" placeholder="Valinnainen riviselite" value="${escapeHtml(prefill.desc || "")}" /></td>
    <td><button type="button" class="btn-icon" title="Poista rivi">&times;</button></td>
  `;
  if (prefill.vat) {
    tr.querySelector(".line-vat").value = prefill.vat;
  }
  const debInput = tr.querySelector(".line-debit");
  const credInput = tr.querySelector(".line-credit");
  debInput.addEventListener("input", () => {
    if (debInput.value.trim()) credInput.value = "";
    recalcBalance();
  });
  credInput.addEventListener("input", () => {
    if (credInput.value.trim()) debInput.value = "";
    recalcBalance();
  });
  tr.querySelector(".btn-icon").addEventListener("click", () => {
    if ($("v-lines-body").children.length > 2) {
      tr.remove();
      recalcBalance();
    }
  });
  $("v-lines-body").appendChild(tr);
  recalcBalance();
  return tr;
}

function resetEntryLines() {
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
  const pill = $("balance-pill");
  pill.textContent = `Debet ${formatCentsFi(debit)} € · Kredit ${formatCentsFi(credit)} € · Erotus ${formatCentsFi(diff)} €`;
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
  target.querySelector(".line-account").focus();
}

function computeVatCentsExact(netCents, rateStr) {
  const cleaned = String(rateStr ?? "0").trim().replace(",", ".");
  const m = cleaned.match(/^(\d+)(?:\.(\d+))?$/);
  if (!m) return 0;
  const intPart = m[1];
  const fracPart = m[2] || "";
  const scale = 10n ** BigInt(fracPart.length);
  const rateScaled = BigInt(intPart) * scale + BigInt(fracPart || "0");
  const denom = 100n * scale;
  const num = BigInt(netCents) * rateScaled;
  // Exact MidpointAwayFromZero rounding matching kirja_core::compute_vat_from_net
  const rounded = (num + denom / 2n) / denom;
  return Number(rounded);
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
    let vat_rate = null;
    let vat_amount = null;
    if (vatCode && snapshot) {
      const vc = snapshot.vat_codes.find((v) => v.code === vatCode);
      if (vc) {
        vat_rate = vc.rate;
        const vatCents = computeVatCentsExact(cents, vc.rate);
        vat_amount = centsToDecimalString(vatCents);
      }
    }
    lines.push({
      account_code,
      side,
      amount: centsToDecimalString(cents),
      description: desc,
      vat_code: vatCode,
      vat_rate,
      vat_amount,
    });
  }
  return lines;
}

async function saveCurrentAsDraft() {
  const fy = activeFiscalYear();
  if (!fy) {
    showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
    return;
  }
  const lines = collectEntryFormLines();
  if (!lines) return;

  const input = {
    fiscal_year_id: fy.id,
    series_code: $("v-series").value,
    entry_date: $("v-date").value,
    description: $("v-desc").value.trim(),
    reference: $("v-ref").value.trim() || null,
    corrects_voucher_id: null,
    source: editingDraftSource || "desktop",
    notes: editingDraftNotes || null,
    lines,
  };

  try {
    const receiptPaths = pendingReceiptPaths.slice();
    const wasEditing = Boolean(editingDraftId);
    await invoke("save_staged_voucher", {
      draftId: editingDraftId,
      input,
      receiptPaths,
    });
    showToast(
      wasEditing
        ? "Tositeluonnos päivitetty."
        : "Tositeluonnos tallennettu (Luonnokset & MCP — F8)."
    );
    $("v-desc").value = "";
    $("v-ref").value = "";
    pendingReceiptPaths = [];
    clearDraftEditingState();
    renderPendingReceipts();
    const fresh = await invoke("get_ledger_snapshot");
    applySnapshot(fresh);
    $("v-desc").focus();
  } catch (err) {
    showToast(String(err), true);
  }
}

async function submitVoucher(e) {
  if (e) e.preventDefault();
  const fy = activeFiscalYear();
  if (!fy) {
    showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
    return;
  }
  const lines = collectEntryFormLines();
  if (!lines) return;

  try {
    const receiptPaths = pendingReceiptPaths.slice();
    let committed;
    if (editingDraftId) {
      // Save edits + any newly picked receipts onto the staged draft first, then atomically commit it
      await invoke("save_staged_voucher", {
        draftId: editingDraftId,
        input: {
          fiscal_year_id: fy.id,
          series_code: $("v-series").value,
          entry_date: $("v-date").value,
          description: $("v-desc").value.trim(),
          reference: $("v-ref").value.trim() || null,
          corrects_voucher_id: null,
          source: editingDraftSource || "desktop",
          notes: editingDraftNotes || null,
          lines,
        },
        receiptPaths,
      });
      committed = await invoke("commit_staged_voucher", { stagedVoucherId: editingDraftId });
    } else {
      const draft = {
        fiscal_year_id: fy.id,
        series_code: $("v-series").value,
        entry_date: $("v-date").value,
        description: $("v-desc").value.trim(),
        reference: $("v-ref").value.trim() || null,
        corrects_voucher_id: null,
        lines,
      };
      committed = await invoke("commit_voucher", { draft, receiptPaths });
    }
    const receiptNote =
      receiptPaths.length === 1
        ? " + 1 kuitti liitetty"
        : receiptPaths.length > 1
        ? ` + ${receiptPaths.length} kuittia liitetty`
        : "";
    showToast(
      `Tosite ${committed.series_code}-${String(committed.voucher_number).padStart(4, "0")} tallennettu pysyvästi${receiptNote}.`
    );
    $("v-desc").value = "";
    $("v-ref").value = "";
    pendingReceiptPaths = [];
    clearDraftEditingState();
    renderPendingReceipts();
    const fresh = await invoke("get_ledger_snapshot");
    applySnapshot(fresh);
    $("v-desc").focus();
  } catch (err) {
    showToast(String(err), true);
  }
}

function closeAccountDetail() {
  selectedAccountCode = null;
  accountLedgerData = null;
  accountLedgerRequestSeq += 1;
  const layout = $("accounts-layout");
  const panel = $("account-detail-panel");
  if (layout) layout.classList.remove("has-detail");
  if (panel) panel.classList.add("hidden");
  if ($("ad-start-date")) $("ad-start-date").value = "";
  if ($("ad-end-date")) $("ad-end-date").value = "";
  if ($("ad-entry-filter")) $("ad-entry-filter").value = "";
  document.querySelectorAll("#accounts-tbody tr.account-row.selected").forEach((r) => {
    r.classList.remove("selected");
    r.setAttribute("aria-selected", "false");
  });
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
    r.setAttribute("aria-selected", isSel ? "true" : "false");
  });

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

  const startDate = $("ad-start-date")?.value || null;
  const endDate = $("ad-end-date")?.value || null;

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
  metaParts.push(`${data.fiscal_year_name} (${data.start_date} – ${data.end_date})`);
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
      openingBanner.innerHTML = `Alkusaldo ennen <strong>${escapeHtml(data.start_date)}</strong>: <strong class="num">${escapeHtml(formatDecimalFi(data.opening_balance))} €</strong>`;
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
      <td style="white-space:nowrap;">${escapeHtml(e.entry_date)}</td>
      <td><button type="button" class="voucher-jump-btn" title="Avaa tosite Päiväkirjassa">${escapeHtml(e.voucher_number)}</button></td>
      <td>${escapeHtml(e.voucher_description)}${tagsHtml}${subHtml}</td>
      <td>${escapeHtml(e.vat_code || "")}</td>
      <td class="num">${escapeHtml(debitText)}</td>
      <td class="num">${escapeHtml(creditText)}</td>
      <td class="num${balNeg ? " val-negative" : ""}">${escapeHtml(formatDecimalFi(e.running_balance))}</td>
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
      <td class="num">${escapeHtml(formatDecimalFi(data.total_debit))}</td>
      <td class="num">${escapeHtml(formatDecimalFi(data.total_credit))}</td>
      <td class="num${closingNeg ? " val-negative" : ""}">${escapeHtml(formatDecimalFi(data.closing_balance))}</td>
    </tr>
  `;
}

function renderAccounts() {
  if (!snapshot) return;
  const q = $("account-filter").value.trim().toLowerCase();
  const onlyUsed = Boolean($("account-only-used")?.checked);
  const summaries = snapshot.account_summaries || {};
  const tbody = $("accounts-tbody");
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

  let renderedCount = 0;
  for (const acc of snapshot.accounts) {
    if (acc.is_heading) {
      if (filtering && !visibleHeadingCodes.has(acc.code)) continue;
      const tr = document.createElement("tr");
      tr.className = "heading-row";
      tr.innerHTML = `
        <td><code>${escapeHtml(acc.code)}</code></td>
        <td>${escapeHtml(acc.name)}</td>
        <td class="col-acc-meta">Otsikko</td>
        <td class="col-acc-meta">—</td>
        <td class="num">—</td>
        <td class="num">—</td>
      `;
      tbody.appendChild(tr);
      renderedCount += 1;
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
    if (isSelected) tr.classList.add("selected");
    tr.dataset.code = acc.code;
    tr.tabIndex = 0;
    tr.setAttribute("role", "button");
    tr.setAttribute("aria-selected", isSelected ? "true" : "false");
    tr.title = "Näytä tilin kirjaukset";
    tr.innerHTML = `
      <td><code>${escapeHtml(acc.code)}</code></td>
      <td>${escapeHtml(acc.name)}</td>
      <td class="col-acc-meta">${escapeHtml(accountTypeLabelFi(acc.account_type))}</td>
      <td class="col-acc-meta">${escapeHtml(acc.default_vat_code || "—")}</td>
      <td class="num">${count > 0 ? `<span class="count-pill">${count}</span>` : '<span class="count-zero">0</span>'}</td>
      <td class="num${isNeg ? " val-negative" : ""}">${count > 0 ? escapeHtml(formatDecimalFi(balance)) : '<span class="count-zero">0,00</span>'}</td>
    `;
    tr.addEventListener("click", () => selectAccount(acc.code));
    tr.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        selectAccount(acc.code);
      } else if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
        const rows = Array.from(tbody.querySelectorAll("tr.account-row"));
        const idx = rows.indexOf(tr);
        const nextIdx = ev.key === "ArrowDown" ? idx + 1 : idx - 1;
        if (nextIdx >= 0 && nextIdx < rows.length) {
          ev.preventDefault();
          rows[nextIdx].focus();
        }
      }
    });
    tbody.appendChild(tr);
    renderedCount += 1;
  }

  if (!renderedCount) {
    const msg = onlyUsed && !q
      ? "Ei käytettyjä tilejä tällä tilikaudella."
      : "Ei hakua vastaavia tilejä.";
    tbody.innerHTML = `<tr><td colspan="6" class="muted" style="padding: 14px 6px;">${escapeHtml(msg)}</td></tr>`;
  }
}

function renderJournal() {
  if (!snapshot) return;
  const q = $("journal-filter").value.trim().toLowerCase();
  const list = $("journal-list");
  list.innerHTML = "";
  const accMap = new Map(snapshot.accounts.map((a) => [a.code, a.name]));

  const filtered = snapshot.vouchers.filter((v) => {
    if (!q) return true;
    const code = `${v.series_code}-${String(v.voucher_number).padStart(4, "0")}`.toLowerCase();
    return code.includes(q) || v.description.toLowerCase().includes(q);
  });

  if (!filtered.length) {
    list.innerHTML = '<div class="card muted">Ei kirjattuja tositteita.</div>';
    return;
  }

  for (const v of filtered.slice().reverse()) {
    const num = `${v.series_code}-${String(v.voucher_number).padStart(4, "0")}`;
    const card = document.createElement("div");
    card.className = "card";
    const rowsHtml = v.lines
      .map(
        (l) => `<tr>
          <td><code>${escapeHtml(l.account_code)}</code> ${escapeHtml(accMap.get(l.account_code) || "")}</td>
          <td class="num">${l.side === "debit" ? l.amount.replace(".", ",") : ""}</td>
          <td class="num">${l.side === "credit" ? l.amount.replace(".", ",") : ""}</td>
          <td>${escapeHtml(l.vat_code || "")}</td>
        </tr>`
      )
      .join("");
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
                  <span class="receipt-hash" title="SHA-256: ${escapeHtml(r.sha256_hex)}">SHA-256: ${escapeHtml(r.sha256_hex.slice(0, 12))}…</span>
                </div>
                <div class="btn-group">
                  <button type="button" class="btn btn-secondary btn-sm btn-preview-receipt" data-ridx="${idx}">Esikatsele</button>
                  <button type="button" class="btn btn-secondary btn-sm btn-export-receipt" data-ridx="${idx}">Tallenna…</button>
                </div>
              </div>`
            )
            .join("")}
        </div>`
      : "";
    card.innerHTML = `
      <div class="voucher-card-head">
        <div>
          <span class="voucher-num">${escapeHtml(num)}</span>
          <strong>${escapeHtml(v.description)}</strong>
          <span class="muted"> · ${escapeHtml(v.entry_date)}${v.reference ? ` · Viite: ${escapeHtml(v.reference)}` : ""}</span>
        </div>
        <div class="btn-group">
          <button class="btn btn-secondary btn-export-voucher-pdf" data-id="${escapeHtml(v.id)}" data-num="${escapeHtml(num)}">Vie PDF</button>
          <button class="btn btn-secondary btn-attach-receipt" data-id="${escapeHtml(v.id)}">Liitä kuitti</button>
          <button class="btn btn-secondary btn-reverse" data-id="${escapeHtml(v.id)}" data-date="${escapeHtml(v.entry_date)}">Luo korjaustosite</button>
        </div>
      </div>
      <table class="data-table">
        <thead><tr><th>Tili</th><th class="num">Debet €</th><th class="num">Kredit €</th><th>ALV</th></tr></thead>
        <tbody>${rowsHtml}</tbody>
      </table>
      ${receiptsHtml}
    `;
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
      try {
        const picked = await invoke("pick_open_file", {
          title: "Valitse liitettävä kuitti (PDF / JPEG / PNG)",
          filterName: "Kuitit",
          extensions: ["pdf", "jpg", "jpeg", "png"],
        });
        if (!picked) return;
        const meta = await invoke("attach_receipt_file", { voucherId: id, filePath: picked });
        showToast(`Kuitti '${meta.filename}' liitetty (SHA-256: ${meta.sha256_hex.slice(0, 12)}…).`);
        applySnapshot(await invoke("get_ledger_snapshot"));
      } catch (err) {
        showToast(String(err), true);
      }
    });
    card.querySelector(".btn-reverse").addEventListener("click", async (ev) => {
      const id = ev.currentTarget.dataset.id;
      const date = ev.currentTarget.dataset.date;
      try {
        const rev = await invoke("reverse_voucher", {
          voucherId: id,
          reversalDate: date,
          customDescription: null,
        });
        showToast(`Korjaustosite ${rev.series_code}-${String(rev.voucher_number).padStart(4, "0")} luotu.`);
        applySnapshot(await invoke("get_ledger_snapshot"));
      } catch (err) {
        showToast(String(err), true);
      }
    });
    list.appendChild(card);
  }
}

function loadDraftIntoEntryForm(item) {
  const d = item.draft;
  editingDraftId = d.id;
  editingDraftSource = d.source || "desktop";
  editingDraftNotes = d.notes || null;
  pendingReceiptPaths = [];
  renderPendingReceipts();

  $("v-series").value = d.series_code;
  $("v-date").value = d.entry_date;
  $("v-desc").value = d.description;
  $("v-ref").value = d.reference || "";

  $("v-lines-body").innerHTML = "";
  for (const l of d.lines) {
    addEntryLine({
      account: l.account_code,
      debit: l.side === "debit" ? l.amount.replace(".", ",") : "",
      credit: l.side === "credit" ? l.amount.replace(".", ",") : "",
      vat: l.vat_code || "",
      desc: l.description || "",
    });
  }
  while ($("v-lines-body").children.length < 2) {
    addEntryLine();
  }
  recalcBalance();

  const banner = $("editing-draft-banner");
  const label = $("editing-draft-label");
  if (label) {
    const srcText = d.source ? ` (${d.source.toUpperCase()})` : "";
    label.textContent = `Muokataan luonnosta: ${d.description}${srcText}`;
  }
  if (banner) banner.classList.remove("hidden");
  const saveBtn = $("btn-save-draft");
  if (saveBtn) saveBtn.textContent = "Päivitä luonnos";

  switchView("entry");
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
      '<div class="card muted">Ei odottavia tositeluonnoksia. Voit tallentaa luonnoksen Tositesyötöstä (F2) tai antaa AI-avustajan ehdottaa kirjauksia MCP:n kautta.</div>';
    return;
  }

  const accMap = new Map(snapshot.accounts.map((a) => [a.code, a.name]));

  for (const item of items) {
    const d = item.draft;
    const isValid = !item.validation_error;
    const receipts =
      (snapshot.staged_voucher_receipts && snapshot.staged_voucher_receipts[d.id]) || [];

    const rowsHtml = d.lines
      .map(
        (l) => `<tr>
          <td><code>${escapeHtml(l.account_code)}</code> ${escapeHtml(accMap.get(l.account_code) || "")}</td>
          <td class="num">${l.side === "debit" ? l.amount.replace(".", ",") : ""}</td>
          <td class="num">${l.side === "credit" ? l.amount.replace(".", ",") : ""}</td>
          <td>${escapeHtml(l.vat_code || "")}</td>
        </tr>`
      )
      .join("");

    const notesHtml = d.notes
      ? `<div class="draft-notes"><strong>Huomio / perustelu:</strong> ${escapeHtml(d.notes)}</div>`
      : "";

    const receiptsHtml = receipts.length
      ? `<div class="voucher-receipts">
          <div class="voucher-receipts-title">Luonnoksen kuitit (${receipts.length}) — siirretään kuittiholviin hyväksynnässä</div>
          ${receipts
            .map(
              (r, idx) => `<div class="receipt-row">
                <div class="receipt-row-info">
                  <span class="receipt-kind">${escapeHtml(receiptKindLabel(r.mime_type))}</span>
                  <strong>${escapeHtml(r.filename)}</strong>
                  <span class="muted" style="margin:0;">${formatByteSize(r.byte_size)}</span>
                  <span class="receipt-hash" title="SHA-256: ${escapeHtml(r.sha256_hex)}">SHA-256: ${escapeHtml(r.sha256_hex.slice(0, 12))}…</span>
                </div>
                <div class="btn-group">
                  <button type="button" class="btn btn-secondary btn-sm btn-preview-staged-receipt" data-ridx="${idx}">Esikatsele</button>
                  <button type="button" class="btn btn-secondary btn-sm btn-delete-staged-receipt" data-rid="${escapeHtml(r.id)}">Poista</button>
                </div>
              </div>`
            )
            .join("")}
        </div>`
      : "";

    const card = document.createElement("div");
    card.className = "card";
    card.innerHTML = `
      <div class="voucher-card-head">
        <div>
          <span class="voucher-num">${escapeHtml(d.series_code)}</span>
          ${d.source ? `<span class="draft-source-badge">${escapeHtml(d.source)}</span>` : ""}
          <strong>${escapeHtml(d.description)}</strong>
          <span class="muted"> · ${escapeHtml(d.entry_date)}${d.reference ? ` · Viite: ${escapeHtml(d.reference)}` : ""}</span>
          <div style="margin-top: 6px;">
            <span class="draft-status-pill ${isValid ? "ready" : "invalid"}">
              ${isValid ? `Valmis kirjattavaksi (${item.total_debit.replace(".", ",")} €)` : `Vaatii tarkistuksen: ${escapeHtml(item.validation_error)}`}
            </span>
          </div>
        </div>
        <div class="btn-group draft-card-actions">
          <button type="button" class="btn btn-primary btn-sm btn-commit-draft" ${isValid ? "" : "disabled"}>Hyväksy ja kirjaa</button>
          <button type="button" class="btn btn-secondary btn-sm btn-edit-draft">Muokkaa syötössä</button>
          <button type="button" class="btn btn-secondary btn-sm btn-attach-staged-receipt">Liitä kuitti</button>
          <button type="button" class="btn btn-secondary btn-sm btn-delete-draft">Poista</button>
        </div>
      </div>
      ${notesHtml}
      <table class="data-table">
        <thead><tr><th>Tili</th><th class="num">Debet €</th><th class="num">Kredit €</th><th>ALV</th></tr></thead>
        <tbody>${rowsHtml}</tbody>
      </table>
      ${receiptsHtml}
    `;

    card.querySelector(".btn-commit-draft").addEventListener("click", async () => {
      try {
        const committed = await invoke("commit_staged_voucher", { stagedVoucherId: d.id });
        showToast(
          `Luonnos hyväksytty ja kirjattu tositteeksi ${committed.series_code}-${String(committed.voucher_number).padStart(4, "0")}.`
        );
        applySnapshot(await invoke("get_ledger_snapshot"), { preserveEntryForm: true });
      } catch (err) {
        showToast(String(err), true);
      }
    });

    card.querySelector(".btn-edit-draft").addEventListener("click", () => {
      loadDraftIntoEntryForm(item);
    });

    card.querySelector(".btn-attach-staged-receipt").addEventListener("click", async () => {
      try {
        const picked = await invoke("pick_open_file", {
          title: "Valitse luonnokseen liitettävä kuitti (PDF / JPEG / PNG)",
          filterName: "Kuitit",
          extensions: ["pdf", "jpg", "jpeg", "png"],
        });
        if (!picked) return;
        const meta = await invoke("attach_staged_receipt_file", {
          stagedVoucherId: d.id,
          filePath: picked,
        });
        showToast(`Kuitti '${meta.filename}' liitetty luonnokseen.`);
        applySnapshot(await invoke("get_ledger_snapshot"), { preserveEntryForm: true });
      } catch (err) {
        showToast(String(err), true);
      }
    });

    card.querySelector(".btn-delete-draft").addEventListener("click", async () => {
      try {
        await invoke("delete_staged_voucher", { stagedVoucherId: d.id });
        if (editingDraftId === d.id) clearDraftEditingState();
        showToast("Luonnos poistettu.");
        applySnapshot(await invoke("get_ledger_snapshot"), { preserveEntryForm: true });
      } catch (err) {
        showToast(String(err), true);
      }
    });

    card.querySelectorAll(".btn-preview-staged-receipt").forEach((btn) => {
      btn.addEventListener("click", () => {
        const meta = receipts[Number(btn.dataset.ridx)];
        if (meta) openStagedReceiptPreview(meta.id);
      });
    });

    card.querySelectorAll(".btn-delete-staged-receipt").forEach((btn) => {
      btn.addEventListener("click", async () => {
        try {
          await invoke("delete_staged_receipt", { stagedReceiptId: btn.dataset.rid });
          showToast("Kuitti poistettu luonnoksesta.");
          applySnapshot(await invoke("get_ledger_snapshot"), { preserveEntryForm: true });
        } catch (err) {
          showToast(String(err), true);
        }
      });
    });

    list.appendChild(card);
  }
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
$("btn-save-draft").addEventListener("click", saveCurrentAsDraft);
$("btn-cancel-draft-edit").addEventListener("click", () => {
  clearDraftEditingState();
  $("v-desc").value = "";
  $("v-ref").value = "";
  pendingReceiptPaths = [];
  renderPendingReceipts();
  resetEntryLines();
});
$("btn-refresh-drafts").addEventListener("click", async () => {
  if (!snapshot) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    applySnapshot(await invoke("get_ledger_snapshot"), { preserveEntryForm: true });
    showToast("Luonnokset päivitetty.");
  } catch (err) {
    showToast(String(err), true);
  }
});
$("btn-commit-all-drafts").addEventListener("click", async () => {
  if (!snapshot) return;
  const readyIds = ((snapshot && snapshot.staged_vouchers) || [])
    .filter((it) => !it.validation_error)
    .map((it) => it.draft.id);
  if (!readyIds.length) return;
  try {
    const committed = await invoke("commit_all_staged_vouchers", {
      stagedVoucherIds: readyIds,
    });
    const fresh = await invoke("get_ledger_snapshot");
    applySnapshot(fresh, { preserveEntryForm: true });
    const remainingPending = (fresh.staged_vouchers || []).length;
    if (remainingPending > 0) {
      showToast(
        `Hyväksyttiin ja kirjattiin ${committed.length} näkyvissä ollutta luonnosta. ${remainingPending} muuta luonnosta odottaa tarkistusta.`
      );
    } else {
      showToast(`Hyväksyttiin ja kirjattiin ${committed.length} luonnosta pysyvästi.`);
    }
  } catch (err) {
    showToast(String(err), true);
  }
});
$("mcp-mode-select").addEventListener("change", refreshMcpConfig);
$("mcp-bin-select").addEventListener("change", refreshMcpConfig);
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
$("receipt-preview-dialog").addEventListener("close", () => {
  if (activePreviewBlobUrl) {
    URL.revokeObjectURL(activePreviewBlobUrl);
    activePreviewBlobUrl = null;
  }
  activePreviewReceipt = null;
  $("rp-body").innerHTML = "";
});
$("voucher-form").addEventListener("submit", submitVoucher);
$("account-filter").addEventListener("input", renderAccounts);
$("account-only-used").addEventListener("change", renderAccounts);
$("btn-ad-close").addEventListener("click", closeAccountDetail);
$("ad-start-date").addEventListener("change", () => loadAccountLedger());
$("ad-end-date").addEventListener("change", () => loadAccountLedger());
$("ad-entry-filter").addEventListener("input", renderAccountDetail);
$("btn-ad-reset-dates").addEventListener("click", () => {
  $("ad-start-date").value = "";
  $("ad-end-date").value = "";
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
    const emptyInput = accountInputs.find((inp) => !inp.value.trim());
    if (emptyInput) {
      emptyInput.value = selectedAccountCode;
    } else if (accountInputs.length) {
      accountInputs[0].value = selectedAccountCode;
    } else {
      addEntryLine({ account: selectedAccountCode });
    }
  }
  switchView("entry");
});
$("journal-filter").addEventListener("input", renderJournal);
renderPendingReceipts();

$("fy-select").addEventListener("change", async (e) => {
  const fyId = e.target.value;
  if (!fyId) return;
  try {
    const snap = await invoke("select_fiscal_year", { fiscalYearId: fyId });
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

function openNewFiscalYearDialog() {
  if (!snapshot) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);
  const lastFy = snapshot.fiscal_years[snapshot.fiscal_years.length - 1];
  if (lastFy) {
    const nextStart = addDaysIso(lastFy.end_date, 1);
    const nextYear = Number(nextStart.slice(0, 4));
    const nextEnd = `${nextYear}-12-31`;
    $("nfy-name").value = `Tilikausi ${nextYear}`;
    $("nfy-start").value = nextStart;
    $("nfy-end").value = nextEnd;
  } else {
    $("nfy-name").value = "Tilikausi 2026";
    $("nfy-start").value = "2026-01-01";
    $("nfy-end").value = "2026-12-31";
  }

  const srcSel = $("nfy-source-fy");
  srcSel.innerHTML = "";
  for (const f of snapshot.fiscal_years) {
    const opt = document.createElement("option");
    opt.value = f.id;
    opt.textContent = `${f.name} (${f.start_date} – ${f.end_date})`;
    if (lastFy && f.id === lastFy.id) opt.selected = true;
    srcSel.appendChild(opt);
  }

  const reSel = $("nfy-re-account");
  reSel.innerHTML = '<option value="">Automaattinen (2280 / 2250 / 2010)</option>';
  const equityAccounts = snapshot.accounts.filter(
    (a) => !a.is_heading && a.is_active && a.account_type === "equity"
  );
  for (const a of equityAccounts) {
    const opt = document.createElement("option");
    opt.value = a.code;
    opt.textContent = `${a.code} ${a.name}`;
    if (a.code === "2280" || a.code === "2250") opt.selected = true;
    reSel.appendChild(opt);
  }

  $("nfy-carry").checked = snapshot.fiscal_years.length > 0;
  $("nfy-carry-options").classList.toggle("hidden", !$("nfy-carry").checked);
  $("new-fy-dialog").showModal();
}

$("btn-new-fy").addEventListener("click", openNewFiscalYearDialog);
$("btn-audit-new-fy").addEventListener("click", openNewFiscalYearDialog);
$("nfy-cancel").addEventListener("click", () => $("new-fy-dialog").close());
$("nfy-carry").addEventListener("change", () => {
  $("nfy-carry-options").classList.toggle("hidden", !$("nfy-carry").checked);
});
$("new-fy-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    const carry = $("nfy-carry").checked;
    const req = {
      name: $("nfy-name").value.trim(),
      start_date: $("nfy-start").value,
      end_date: $("nfy-end").value,
      carry_forward_from_fy_id: carry ? $("nfy-source-fy").value || null : null,
      retained_earnings_account: carry ? $("nfy-re-account").value || null : null,
    };
    const res = await invoke("start_new_fiscal_year", { req });
    $("new-fy-dialog").close();
    applySnapshot(res.snapshot);
    if (res.opening_voucher) {
      const ov = res.opening_voucher;
      const num = `${ov.series_code}-${String(ov.voucher_number).padStart(4, "0")}`;
      showToast(`Uusi tilikausi '${req.name}' aloitettu — tilinavaustosite ${num} kirjattu automaattisesti.`);
    } else {
      showToast(`Uusi tilikausi '${req.name}' aloitettu.`);
    }
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-new-ledger").addEventListener("click", () => $("new-ledger-dialog").showModal());
$("nl-cancel").addEventListener("click", () => $("new-ledger-dialog").close());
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
      fy_start: $("nl-fy-start").value,
      fy_end: $("nl-fy-end").value,
    };
    const snap = await invoke("create_ledger", { req });
    $("new-ledger-dialog").close();
    applySnapshot(snap);
    showToast(`Kirjanpitotiedosto '${req.path}' luotu.`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-open-ledger").addEventListener("click", async () => {
  try {
    const picked = await invoke("pick_open_file", {
      title: "Avaa .kirja-kirjanpitotiedosto",
      filterName: "Kirja-kirjanpito",
      extensions: ["kirja"],
    });
    if (!picked) return;
    const snap = await invoke("open_ledger", { path: picked });
    applySnapshot(snap);
    showToast(`Avattiin '${picked}'.`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-preview-report").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const res = await invoke("preview_report", {
      fiscalYearId: fy.id,
      reportType: $("rep-type").value,
      startDate: $("rep-start").value || null,
      endDate: $("rep-end").value || null,
    });
    $("report-preview").textContent = res.text;
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-export-pdf").addEventListener("click", async () => {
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
      startDate: $("rep-start").value || null,
      endDate: $("rep-end").value || null,
      outputPath,
    });
    showToast(`Typst PDF tallennettu: ${res.output_path} (${res.byte_size} tavua).`);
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
      startDate: $("rep-start").value || null,
      endDate: $("rep-end").value || null,
      outputPath,
    });
    showToast(`JSON-raportti tallennettu: ${res.output_path} (${formatByteSize(res.byte_size)}).`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-export-report-txt").addEventListener("click", async () => {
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
      startDate: $("rep-start").value || null,
      endDate: $("rep-end").value || null,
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
    if (picked) $("imp-tlk-path").value = picked;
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
      $("imp-tlk-target").value = picked.endsWith(".kirja") ? picked : `${picked}.kirja`;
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

$("btn-import-tlk").addEventListener("click", async () => {
  const tlkPath = $("imp-tlk-path").value.trim();
  const target = $("imp-tlk-target").value.trim() || null;
  if (!tlkPath) return showToast("Syötä .tlk-tiedoston polku.", true);
  try {
    const res = await invoke("import_tlk_file", { tlkPath, targetKirjaPath: target });
    $("import-output").classList.remove("hidden");
    $("import-output").textContent = JSON.stringify(res, null, 2);
    applySnapshot(await invoke("get_ledger_snapshot"));
    showToast(`Tuotiin ${res.vouchers_committed} tositetta Tappio-tiedostosta.`);
  } catch (err) {
    showToast(String(err), true);
  }
});

async function runCamtImport(commit) {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  const xmlPath = $("imp-camt-path").value.trim();
  if (!xmlPath) return showToast("Syötä CAMT.053 XML -polku.", true);
  try {
    const res = await invoke("import_camt_file", {
      xmlPath,
      fiscalYearId: fy.id,
      bankAccount: $("imp-camt-bank").value.trim() || "1910",
      defaultContra: $("imp-camt-contra").value.trim() || "2990",
      rules: [],
      commit,
    });
    $("import-output").classList.remove("hidden");
    $("import-output").textContent = JSON.stringify(res, null, 2);
    if (commit) {
      applySnapshot(await invoke("get_ledger_snapshot"));
      showToast(`Kirjattiin ${res.vouchers_committed} tiliotetapahtumaa.`);
    }
  } catch (err) {
    showToast(String(err), true);
  }
}

$("btn-camt-preview").addEventListener("click", () => runCamtImport(false));
$("btn-camt-commit").addEventListener("click", () => runCamtImport(true));

// =========================================================================
// Configurable CSV Bank Statement Importer (Tappio-inspired review table)
// =========================================================================

let csvInspection = null;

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

function updateCsvStagingSummary() {
  const count = $("csv-events-tbody").children.length;
  $("csv-staging-summary").textContent = `${count} tapahtumaa valmiina`;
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

function appendCsvEventRow(ev) {
  const tr = document.createElement("tr");
  tr.dataset.rowNumber = String(ev.row_number);
  tr.dataset.direction = ev.direction;
  tr.dataset.txLabel = ev.transaction_label;

  const isIncoming = ev.direction === "CRDT";
  const dirPill = isIncoming
    ? '<span class="dir-pill crdt">+ Saapuva</span>'
    : '<span class="dir-pill dbit">− Lähtevä</span>';
  const amountFi = String(ev.gross_amount).replace(".", ",");
  const vatFi = String(ev.vat_rate).replace(".", ",");

  tr.innerHTML = `
    <td>
      <div class="csv-tx-cell">
        ${dirPill}
        <span class="csv-tx-label">${escapeHtml(ev.transaction_label)}</span>
      </div>
    </td>
    <td><input type="date" class="csv-ev-date" value="${escapeHtml(ev.entry_date)}" /></td>
    <td><input type="text" class="csv-ev-amount num" value="${escapeHtml(amountFi)}" /></td>
    <td><input type="text" class="csv-ev-vat num" list="csv-vat-rates" value="${escapeHtml(vatFi)}" /></td>
    <td><input type="text" class="csv-ev-source" list="account-datalist" value="${escapeHtml(ev.source_account)}" /></td>
    <td><input type="text" class="csv-ev-target" list="account-datalist" value="${escapeHtml(ev.target_account)}" /></td>
    <td><input type="text" class="csv-ev-vat-acct" list="account-datalist" value="${escapeHtml(ev.vat_account || "")}" placeholder="—" /></td>
    <td><input type="text" class="csv-ev-desc" value="${escapeHtml(ev.description)}" /></td>
    <td><input type="text" class="csv-ev-ref" value="${escapeHtml(ev.reference || "")}" placeholder="—" /></td>
    <td><button type="button" class="btn-icon csv-ev-remove" title="Poista rivi tuonnista">&times;</button></td>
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
        ? $("csv-vat-credit-acct").value.trim() || "2939"
        : $("csv-vat-debit-acct").value.trim() || "1763";
    }
  });

  tr.querySelector(".csv-ev-remove").addEventListener("click", () => {
    tr.remove();
    updateCsvStagingSummary();
  });

  $("csv-events-tbody").appendChild(tr);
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

$("btn-csv-preview").addEventListener("click", async () => {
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

  try {
    const res = await invoke("preview_csv_statement", {
      req: {
        csv_path: csvPath,
        mapping,
        bank_account: $("csv-bank-acct").value.trim() || "1910",
        credit_account: $("csv-credit-acct").value.trim() || "2990",
        debit_account: $("csv-debit-acct").value.trim() || "2990",
        vat_debit_account: $("csv-vat-debit-acct").value.trim() || "1763",
        vat_credit_account: $("csv-vat-credit-acct").value.trim() || "2939",
        default_vat_rate: $("csv-default-vat").value.trim() || "0",
        rules: [],
      },
    });

    const tbody = $("csv-events-tbody");
    tbody.innerHTML = "";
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
    $("csv-staging-section").classList.remove("hidden");
    $("csv-staging-section").scrollIntoView({ behavior: "smooth", block: "start" });
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-csv-reset").addEventListener("click", () => {
  $("csv-events-tbody").innerHTML = "";
  $("csv-staging-section").classList.add("hidden");
  $("csv-skipped-notice").classList.add("hidden");
});

$("btn-csv-commit").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa tai luo .kirja-tiedosto ensin.", true);

  const rows = Array.from($("csv-events-tbody").children);
  if (!rows.length) return showToast("Ei kirjattavia tapahtumia.", true);

  const events = rows.map((tr) => ({
    row_number: parseInt(tr.dataset.rowNumber, 10),
    transaction_label: tr.dataset.txLabel || "",
    direction: tr.dataset.direction,
    entry_date: tr.querySelector(".csv-ev-date").value,
    gross_amount: tr.querySelector(".csv-ev-amount").value.trim(),
    vat_rate: tr.querySelector(".csv-ev-vat").value.trim() || "0",
    vat_code: null,
    source_account: tr.querySelector(".csv-ev-source").value.trim(),
    target_account: tr.querySelector(".csv-ev-target").value.trim(),
    vat_account: tr.querySelector(".csv-ev-vat-acct").value.trim() || null,
    description: tr.querySelector(".csv-ev-desc").value.trim(),
    reference: tr.querySelector(".csv-ev-ref").value.trim() || null,
  }));

  try {
    const res = await invoke("commit_csv_events", {
      req: {
        fiscal_year_id: fy.id,
        series_code: $("csv-series").value || "PA",
        events,
      },
    });
    $("csv-events-tbody").innerHTML = "";
    $("csv-staging-section").classList.add("hidden");
    $("import-output").classList.remove("hidden");
    $("import-output").textContent = JSON.stringify(res, null, 2);
    applySnapshot(await invoke("get_ledger_snapshot"));
    const range =
      res.first_voucher && res.last_voucher && res.first_voucher !== res.last_voucher
        ? ` (${res.first_voucher} – ${res.last_voucher})`
        : res.first_voucher
          ? ` (${res.first_voucher})`
          : "";
    showToast(`Kirjattiin ${res.vouchers_committed} CSV-tapahtumaa${range}.`);
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-run-check").addEventListener("click", async () => {
  try {
    const rep = await invoke("check_integrity");
    $("audit-result").innerHTML = rep.ok
      ? `<strong style="color:var(--ok)">Eheystarkistus OK</strong> — ${Number(rep.vouchers_checked)} tositetta, ${Number(rep.receipts_checked)} kuittia, ${Number(rep.triggers_verified)} SQLite-muuttumattomuustriggeriä varmennettu.`
      : `<strong style="color:var(--err)">Virheitä havaittu (${Number(rep.issues.length)})</strong><pre class="report-pre">${escapeHtml(JSON.stringify(rep.issues, null, 2))}</pre>`;
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-lock-vat").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const lock = await invoke("lock_vat_period", {
      fiscalYearId: fy.id,
      startDate: $("lock-vat-start").value,
      endDate: $("lock-vat-end").value,
    });
    showToast(`ALV-kausi ${lock.start_date}–${lock.end_date} lukittu pysyvästi.`);
    applySnapshot(await invoke("get_ledger_snapshot"));
  } catch (err) {
    showToast(String(err), true);
  }
});

$("btn-lock-fy").addEventListener("click", async () => {
  const fy = activeFiscalYear();
  if (!fy) return showToast("Avaa .kirja-tiedosto ensin.", true);
  try {
    const ok = await invoke("ask_confirm", {
      title: "Lukitse tilikausi",
      message: `Lukitaanko tilikausi '${fy.name}' pysyvästi? Toimintoa ei voi perua.`,
    });
    if (!ok) return;
    await invoke("lock_fiscal_year", { fiscalYearId: fy.id });
    showToast(`Tilikausi '${fy.name}' lukittu pysyvästi.`);
    applySnapshot(await invoke("get_ledger_snapshot"));
  } catch (err) {
    showToast(String(err), true);
  }
});

// Global keyboard shortcuts (Tappio-style rapid bookkeeping)
window.addEventListener("keydown", (e) => {
  if (e.key === "F2") { e.preventDefault(); switchView("entry"); }
  else if (e.key === "F3") { e.preventDefault(); switchView("journal"); }
  else if (e.key === "F4") { e.preventDefault(); switchView("accounts"); }
  else if (e.key === "F5") { e.preventDefault(); switchView("reports"); }
  else if (e.key === "F6") { e.preventDefault(); switchView("import"); }
  else if (e.key === "F7") { e.preventDefault(); switchView("audit"); }
  else if (e.key === "F8") { e.preventDefault(); switchView("drafts"); }
  else if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
    if ($("view-entry").classList.contains("active")) {
      e.preventDefault();
      submitVoucher();
    }
  } else if (e.altKey && e.key.toLowerCase() === "n") {
    e.preventDefault();
    addEntryLine();
  } else if (e.altKey && e.key.toLowerCase() === "b") {
    e.preventDefault();
    balanceRemainingLine();
  } else if (
    e.key === "Escape" &&
    selectedAccountCode &&
    $("view-accounts").classList.contains("active") &&
    !document.querySelector("dialog[open]")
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

// Initialize blank entry rows on load
resetEntryLines();
