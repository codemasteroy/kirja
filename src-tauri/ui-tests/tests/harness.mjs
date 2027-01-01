// Loads src-tauri/ui in the browser with a fake `window.__TAURI__`.
//
// The fake backend starts from fixtures/snapshot.json, which a Rust test generates from the
// real `get_ledger_snapshot` command (see src-tauri/src/ipc_tests.rs), so the data has the
// same shape as in the app. Every `invoke` is recorded in `window.__kirjaTest.calls`.

import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test as base, expect } from "@playwright/test";

const here = path.dirname(fileURLToPath(import.meta.url));
const uiDir = path.resolve(here, "../../ui");
const fixturePath = path.resolve(here, "../fixtures/snapshot.json");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".woff2": "font/woff2",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};

/** Runs in the page before app.js. `snapshot` is the fixture, `opts` per-test overrides. */
function installFakeTauri({ snapshot, opts }) {
  Object.assign(snapshot, opts.snapshot);
  const initialRequests = [];
  if (opts.openLedger !== false) {
    initialRequests.push({ ledger: snapshot.file_path, captures: [] });
  }
  if (opts.pendingCaptures?.length) {
    initialRequests.push({ ledger: null, captures: [...opts.pendingCaptures] });
  }
  if (opts.pendingRequests?.length) {
    initialRequests.push(...clone(opts.pendingRequests));
  }
  const state = {
    snapshot,
    // Like the backend, commands on the active ledger fail until one is open.
    active: false,
    calls: [],
    pendingRequests: initialRequests,
    listeners: new Map(),
    emit: (event, payload) => {
      for (const fn of state.listeners.get(event) ?? []) fn({ event, payload });
    },
    confirm: opts.confirm ?? true,
    model: clone(opts.model ?? null),
    nextNumber: Math.max(0, ...snapshot.vouchers.map((v) => v.voucher_number)) + 1,
  };
  function clone(v) { return JSON.parse(JSON.stringify(v)); }
  const requireActive = () => {
    if (!state.active) {
      throw "Ei avointa .kirja-tiedostoa. Luo uusi tai avaa olemassa oleva kirjanpito.";
    }
  };
  const lineVat = (code, side, cents) => {
    const normal = ["purchase", "reverse_charge"].includes(code.direction) ? "debit" : "credit";
    const vat = Math.round((cents * Number(code.rate)) / 100) / 100;
    return side === normal || !vat ? vat : -vat;
  };
  const opposite = (side) => (side === "debit" ? "credit" : "debit");
  // Like the backend: a full reversal cancels the net amount of every account, however its lines
  // are split. Vouchers that change no balance are left out here.
  const isReversed = (voucherId, { vouchers } = state.snapshot) => {
    const net = (lines, sign) => {
      const sums = {};
      for (const l of lines) {
        const cents = Math.round(Number(l.amount) * 100) * (l.side === "debit" ? sign : -sign);
        sums[l.account_code] = (sums[l.account_code] ?? 0) + cents;
      }
      return JSON.stringify(Object.entries(sums).filter(([, cents]) => cents).sort());
    };
    const original = net(vouchers.find((v) => v.id === voucherId).lines, 1);
    return original !== "[]" && vouchers.some(
      (v) => v.corrects_voucher_id === voucherId && net(v.lines, -1) === original,
    );
  };
  // What a bank statement import does with `opts.duplicates`: like the backend, it books nothing
  // before there is an answer about them.
  const duplicateAnswer = (choice) => {
    const found = clone(opts.duplicates ?? []);
    const asks = found.length > 0 && (!choice || choice.action === "ask");
    return { found, asks, skipped: choice?.action === "skip" ? found.length : 0 };
  };
  const handlers = {
    take_pending_open_request: () => state.pendingRequests.shift() ?? null,
    open_ledger: ({ path }) => {
      if (state.failOpen) throw state.failOpen;
      if (path && (state.failOpenPaths?.[path] || opts.failOpenPaths?.[path])) {
        throw state.failOpenPaths?.[path] || opts.failOpenPaths?.[path];
      }
      state.active = true;
      if (path && state.snapshotsByPath?.[path]) {
        state.snapshot = clone(state.snapshotsByPath[path]);
      }
      return clone(state.snapshot);
    },
    get_ledger_snapshot: async () => {
      requireActive();
      if (state.failRefresh) throw state.failRefresh;
      const read = clone(state.snapshot);
      if (state.beforeSnapshotArrives) await state.beforeSnapshotArrives();
      return read;
    },
    select_fiscal_year: () => {
      if (state.failSelectYear) throw state.failSelectYear;
      return clone(state.snapshot);
    },
    preview_tlk_file: () => clone(opts.tlkPlan),
    // Like the backend: a repeated import must send back the `repeat` it was asked to confirm.
    // A target file becomes the active ledger; without one, a ledger must be open.
    commit_tlk_review: ({ req }) => {
      if (!req.target_kirja_path) requireActive();
      const target_path = req.target_kirja_path ?? state.snapshot.file_path;
      if (!req.repeat_approval) {
        return {
          summary: null,
          repeat: { target_path, tlk_sha256: "ab12", ledger_state: "cd34", earlier_imports: 3 },
        };
      }
      state.snapshot.file_path = target_path;
      state.active = true;
      return {
        repeat: null,
        summary: {
          target_path,
          title: "Demo",
          vouchers_committed: req.items.length,
          vouchers_staged: 0,
          documents_skipped: opts.tlkSkipped ?? 0,
        },
      };
    },
    start_new_fiscal_year: ({ req }) => {
      // Like the backend: only a result other than zero needs an account.
      if (opts.previousResult && req.carry_forward_from_fy_id && !req.retained_earnings_account) {
        throw "Valitse Voitto/tappio -tili";
      }
      return {
        snapshot: clone(state.snapshot),
        opening_voucher: {
          series_code: state.snapshot.organization.single_series_code || "TP",
          voucher_number: 1,
        },
        retained_earnings_account: clone(
          state.snapshot.accounts.find((a) => a.code === req.retained_earnings_account) ?? null,
        ),
      };
    },
    get_account_ledger: () => {
      if (!opts.accountLedger) throw "fake backend: no account ledger";
      return clone(opts.accountLedger);
    },
    list_countries: () => [
      { code: "AT", name: "Itävalta", is_eu: true },
      { code: "FI", name: "Suomi", is_eu: true },
      { code: "NO", name: "Norja", is_eu: false },
      { code: "SE", name: "Ruotsi", is_eu: true },
    ],
    get_app_info: () => ({
      version: "0.0.0-test",
      schema_version: 1,
      license: "MIT OR Apache-2.0",
      repository: "https://example.invalid/kirja",
      releases: [],
    }),
    set_window_theme: () => null,
    // `opts.update` is what check_for_update answers; a string is thrown as an error.
    check_for_update: async () => {
      if (opts.updateDelayMs) await new Promise((r) => setTimeout(r, opts.updateDelayMs));
      if (typeof opts.update === "string") throw opts.update;
      return clone(
        opts.update ?? {
          current_version: "0.0.0-test",
          latest_version: "0.0.0-test",
          published_at: null,
          security: false,
          update_available: false,
        },
      );
    },
    open_download_page: () => null,
    open_gemma_terms: () => null,
    inspect_csv_statement: () => clone(opts.csvInspection),
    preview_csv_statement: () => clone(opts.csvPreview),
    // Without VAT: the lines of the invoice, the payroll split, or one debit and one credit line.
    get_csv_event_lines: async ({ event }) => {
      if (state.beforeCsvLines) await state.beforeCsvLines(event);
      if (event.matched_invoice_lines) return clone(event.matched_invoice_lines);
      const amount = event.gross_amount.replace(",", ".");
      if (!/^\d+(\.\d+)?$/.test(amount)) throw `Rivi ${event.row_number}: virheellinen summa`;
      const line = (account_code, side, lineAmount) => ({
        account_code, side, amount: lineAmount, description: null,
        vat_code: null, vat_rate: null, vat_amount: null,
      });
      const debits = event.matched_payroll
        ? event.matched_payroll.lines.map((l) => line(l.account_code, "debit", l.amount))
        : [line(event.target_account, "debit", amount)];
      if (event.vat_rate !== "0") Object.assign(debits[0], { vat_rate: event.vat_rate, vat_amount: "2.01" });
      return [...debits, line(event.source_account, "credit", amount)];
    },
    preview_camt_statement: () => ({ ...clone(opts.csvPreview), plan_sha256: "plan-1" }),
    commit_csv_events: ({ req }) => {
      const choice = req.duplicate_choice;
      if (choice && choice.action !== "ask" && state.failDuplicateChoice) throw state.failDuplicateChoice;
      const { found, asks, skipped } = duplicateAnswer(choice);
      return {
        possible_duplicates: asks ? found : [],
        duplicates_skipped: skipped,
        vouchers_committed: asks ? 0 : req.events.length - skipped,
        invoices_reconciled: 0,
        first_voucher: null,
        last_voucher: null,
      };
    },
    pick_open_file: () => clone(opts.pickedFile ?? null),
    pick_open_files: async () => {
      if (state.onPickOpenFiles) await state.onPickOpenFiles();
      return clone(opts.pickedFiles ?? []);
    },
    // `state.captureErrors` maps a path to the error its import gives.
    import_captures: ({ ledgerPath, paths }) => {
      requireActive();
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui kesken tuonnin. Kuittipaketteja ei tuotu, yritä uudelleen.";
      }
      if (state.afterImportCaptures) state.afterImportCaptures();
      if (state.captureErrors) {
        const failures = paths
          .filter((p) => state.captureErrors[p])
          .map((p) => ({ path: p, filename: p.split("/").pop(), error: state.captureErrors[p] }));
        return {
          imported: paths.length - failures.length,
          already_imported: 0,
          other_fiscal_years: [],
          failures,
        };
      }
      return clone(opts.captureImport);
    },
    // "pending" leaves the question open.
    ask_confirm: async () => {
      if (state.beforeConfirm) await state.beforeConfirm();
      return state.confirm === "pending" ? new Promise(() => {}) : state.confirm;
    },
    // `state.vatPayable` is the VAT to pay of every period.
    // `state.onPreviewReport` gives the text of the report or throws.
    preview_report: async (args) => ({
      kind: "alv-laskelma",
      text: state.onPreviewReport ? await state.onPreviewReport(args) : "",
      json: { net_vat_payable: state.vatPayable ?? "204.00" },
    }),
    preview_template_report: async ({ req }) =>
      state.onPreviewTemplate ? await state.onPreviewTemplate(req) : `Oma raportti ${req.template_id}`,
    export_template_report: ({ outputPath }) => ({ output_path: outputPath, byte_size: 10 }),
    export_report_template: ({ outputPath }) => ({ output_path: outputPath, byte_size: 10 }),
    get_report_template: ({ templateId }) => clone(opts.templates[templateId]),
    save_report_template: async ({ templateId, template }) => {
      if (state.failSaveTemplate) throw state.failSaveTemplate;
      const saved = { id: templateId ?? "rt-new", name: template.name };
      const others = state.snapshot.report_templates.filter((t) => t.id !== saved.id);
      state.snapshot.report_templates = [...others, saved];
      return clone(saved);
    },
    delete_report_template: ({ templateId }) => {
      const { snapshot: s } = state;
      s.report_templates = s.report_templates.filter((t) => t.id !== templateId);
      return null;
    },
    import_report_template: () => {
      const saved = { id: "rt-imported", name: "Tuotu" };
      state.snapshot.report_templates.push(saved);
      return clone(saved);
    },
    pick_save_file: () => clone(opts.savePath ?? null),
    // Like a released app without the helper program, unless `opts.model` says otherwise
    get_model_status: () => {
      const m = state.model ?? { is_available: false };
      return clone({ has_files: Boolean(m.is_installed || m.has_old_model || m.downloaded_bytes), ...m });
    },
    choose_model: ({ model }) => {
      Object.assign(state.model, { is_installed: false, reads_photos: false }, opts.otherModels?.[model], { model });
      return null;
    },
    download_model: async () => {
      state.model.is_downloading = true;
      state.model.has_old_model = false;
      const error = await new Promise((resolve) => { state.endDownload = resolve; });
      state.model.is_downloading = false;
      state.model.is_partly_downloaded = Boolean(error);
      if (error) throw error;
      Object.assign(state.model, { is_installed: true, reads_photos: true, downloaded_bytes: state.model.bytes });
      return null;
    },
    cancel_model_download: () => { state.endDownload("Lataus keskeytettiin."); return null; },
    delete_model: () => {
      Object.assign(state.model, { is_installed: false, has_old_model: false, has_files: false, reads_photos: false, is_partly_downloaded: false, downloaded_bytes: 0 });
      return null;
    },
    suggest_purchase_account: async ({ text }) => {
      if (state.beforeModelAnswers) await state.beforeModelAnswers();
      return clone(opts.modelAccounts?.[text] ?? null);
    },
    suggest_receipt_lines: async () => {
      if (state.beforeModelAnswers) await state.beforeModelAnswers();
      return clone(opts.modelReceipt);
    },
    lock_vat_period: ({ ledgerPath, fiscalYearId, startDate, endDate, expectedVatPayable }) => {
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui. ALV-kautta ei lukittu, yritä uudelleen.";
      }
      if (expectedVatPayable !== (state.vatPayable ?? "204.00")) {
        throw "ALV-kauden maksettava vero on muuttunut. Kautta ei lukittu.";
      }
      const lock = {
        id: "vat-test", fiscal_year_id: fiscalYearId, start_date: startDate, end_date: endDate,
        status: "locked", locked_at: "2026-03-01T09:00:00Z", net_vat_payable: expectedVatPayable,
      };
      state.snapshot.vat_periods.push(lock);
      return clone(lock);
    },
    lock_fiscal_year: ({ ledgerPath, fiscalYearId }) => {
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui. Tilikautta ei lukittu, yritä uudelleen.";
      }
      const fy = state.snapshot.fiscal_years.find((f) => f.id === fiscalYearId);
      fy.status = "locked";
      return clone(fy);
    },
    draft_opening_difference: ({ ledgerPath, fiscalYearId }) => {
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui. Luonnosta ei tehty, yritä uudelleen.";
      }
      state.snapshot.opening_differences.find(
        (d) => d.to_fiscal_year_id === fiscalYearId,
      ).pending_draft_id = "draft-opening";
      return { id: "draft-opening" };
    },
    delete_staged_voucher: ({ ledgerPath, stagedVoucherId }) => {
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui. Luonnosta ei poistettu, yritä uudelleen.";
      }
      const { snapshot: s } = state;
      s.staged_vouchers = s.staged_vouchers.filter((i) => i.draft.id !== stagedVoucherId);
      delete s.staged_voucher_receipts[stagedVoucherId];
      return null;
    },
    delete_staged_receipt: ({ ledgerPath, stagedReceiptId }) => {
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui. Kuittia ei poistettu, yritä uudelleen.";
      }
      const byDraft = state.snapshot.staged_voucher_receipts;
      for (const id of Object.keys(byDraft)) {
        byDraft[id] = byDraft[id].filter((r) => r.id !== stagedReceiptId);
      }
      return clone(opts.draftVersion ?? { before: "x", after: "y" });
    },
    attach_staged_receipt_file: () => ({
      filename: "kuitti.pdf",
      draft_version: clone(opts.draftVersion ?? { before: "x", after: "y" }),
    }),
    // Like the backend: only the draft that the user saw is finalized.
    // Only refusals are faked.
    record_invoice_payment_cmd: () => {
      throw state.failPayment ?? "maksua ei voi kirjata testissä";
    },
    finalize_invoice_cmd: async ({ invoice }) => {
      if (state.finalizeGate) await state.finalizeGate;
      if (state.failFinalize) throw state.failFinalize;
      const draft = state.snapshot.invoices.find((i) => i.id === invoice.id);
      if (JSON.stringify(draft) !== JSON.stringify(invoice)) {
        throw `Laskuluonnos #${draft.invoice_number} on muuttunut, eikä sitä viimeistelty.`;
      }
      draft.status = "issued";
      return clone({ invoice: draft, voucher_number: null, staged_voucher_id: null, snapshot: state.snapshot });
    },
    update_organization_billing: () => clone(state.snapshot),
    check_invoice_finvoice_cmd: () => {
      if (state.finvoiceMissing) throw state.finvoiceMissing;
    },
    delete_invoice_draft: ({ ledgerPath, invoiceId }) => {
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui. Laskuluonnosta ei poistettu, yritä uudelleen.";
      }
      state.snapshot.invoices = state.snapshot.invoices.filter((i) => i.id !== invoiceId);
      return null;
    },
    delete_contact: ({ ledgerPath, contactId }) => {
      if (ledgerPath !== state.snapshot.file_path) {
        throw "Kirjanpito vaihtui. Asiakasta ei poistettu, yritä uudelleen.";
      }
      state.snapshot.contacts = state.snapshot.contacts.filter((c) => c.id !== contactId);
      return null;
    },
    check_integrity: () => ({
      ok: !state.integrityIssues?.length,
      issues: clone(state.integrityIssues ?? []),
      warnings: clone(state.integrityWarnings ?? []),
      triggers_verified: 0,
    }),
    // Like the backend, but simplified: the rates of the date are not checked.
    entry_line_vat: async ({ line, useDefaultCode, entryDate }) => {
      if (state.beforeLineVat) await state.beforeLineVat(line);
      const { accounts, vat_codes } = state.snapshot;
      const name = useDefaultCode
        ? accounts.find((a) => a.code === line.account_code)?.default_vat_code
        : line.vat_code;
      const wanted = useDefaultCode && name === "OSTO135" && entryDate < "2026" ? "OSTO14" : name;
      const code = vat_codes.find((v) => v.code === wanted);
      const cents = Math.round(Number(line.amount.replace(/\s/g, "").replace(",", ".")) * 100);
      return {
        vat_code: code?.code ?? null,
        vat_rate: code?.rate ?? null,
        vat_amount: code && cents > 0 ? lineVat(code, line.side, cents).toFixed(2) : null,
      };
    },
    post_entry_line_vat: async ({ line, otherLines, includesVat }) => {
      if (state.beforePostVat) await state.beforePostVat();
      if (state.failPostVat) throw state.failPostVat;
      const code = state.snapshot.vat_codes.find((v) => v.code === line.vat_code);
      if (otherLines.some((l) => l.account_code === "1763")) throw "Tämä ALV on jo kirjattu ALV-tilille.";
      const gross = Number(line.amount.replace(/\s/g, "").replace(",", "."));
      const reverse = code.direction === "reverse_charge";
      const split = includesVat && !reverse;
      const vat = line.vat_amount !== null
        ? Math.abs(Number(line.vat_amount.replace(",", ".")))
        : split
        ? Math.round((gross * 100 * code.rate) / (100 + Number(code.rate))) / 100
        : Math.abs(lineVat(code, line.side, Math.round(gross * 100)));
      const sign = lineVat(code, line.side, Math.round(gross * 100)) < 0 ? "-" : "";
      const row = (account_code, side) => ({ account_code, side, amount: vat.toFixed(2) });
      return {
        amount: (split ? gross - vat : gross).toFixed(2),
        vat_amount: `${sign}${vat.toFixed(2)}`,
        vat_lines: reverse
          ? [row("1763", line.side), row(code.vat_account_code, opposite(line.side))]
          : [row(code.vat_account_code, line.side)],
      };
    },
    check_voucher_vat: () => clone(state.vatWarnings ?? []),
    check_csv_events_vat: () => clone(state.vatWarnings ?? []),
    travel_claim_accounts: () => ({ allowances: "7810", costs: "7800", payable: "2960" }),
    // Not a calculation: a fixed answer for a trip whose start and end have been typed. The Rust
    // tests check the rules.
    calculate_travel_claim: async ({ claim }) => {
      if (state.beforeTravelCalculation) await state.beforeTravelCalculation(claim);
      if (!claim.start_date) throw "Matkan alku: päivä puuttuu.";
      if (!claim.end_time) throw "Matkan loppu: kellonaika puuttuu.";
      if (claim.costs.some((c) => !c.amount)) throw "Kulun 1 summa puuttuu.";
      const [first] = claim.free_meals;
      const halved = Number(first || 0) >= 2;
      return {
        car: claim.kilometres ? { kilometres: "120.5", count: 1, rate: "0.55", amount: "66.28" } : null,
        passengers: claim.passengers ? { kilometres: "120.5", count: Number(claim.passengers), rate: "0.04", amount: "4.82" } : null,
        mileage_total: "71.10",
        days: claim.per_diem ? [
          { start: "2026-03-03T08:00:00", end: "2026-03-04T08:00:00", kind: "full", rate: "54.00", free_meals: 0, is_halved: halved, amount: halved ? "27.00" : "54.00" },
          { start: "2026-03-04T08:00:00", end: "2026-03-04T09:00:00", kind: null, rate: "0", free_meals: 0, is_halved: false, amount: "0" },
        ] : [],
        per_diem_total: halved ? "27.00" : "54.00",
        cost_total: claim.costs.length ? "113.50" : "0.00",
        total: "1238.60",
      };
    },
    save_travel_claim: async ({ claim }) => {
      if (state.beforeSaveTravel) await state.beforeSaveTravel();
      if (state.failTravelClaim) throw state.failTravelClaim;
      return { id: "draft-travel", fiscal_year_id: state.snapshot.active_fiscal_year_id, description: claim.purpose };
    },
    save_staged_voucher: async ({ draftId, input }) => {
      if (state.beforeSaveDraft) await state.beforeSaveDraft();
      return {
        ...clone(input),
        id: draftId ?? "draft-test",
        updated_at: "2026-03-02T09:00:00Z",
      };
    },
    // Like the backend: a voucher is reversed only once. `opts.reversalSuggestion` stands for
    // locked periods.
    suggest_reversal_date: async ({ voucherId }) => {
      if (state.beforeSuggest) await state.beforeSuggest();
      const { vouchers } = state.snapshot;
      if (isReversed(voucherId)) {
        throw "Tosite on jo peruttu korjaustositteella.";
      }
      const own = { date: vouchers.find((v) => v.id === voucherId).entry_date, reason: null, invoices: [] };
      return clone({ ...own, ...opts.reversalSuggestion });
    },
    reverse_voucher: async ({ ledgerPath, voucherId, reversalDate }) => {
      // Like the backend: the ledger is chosen at the start. Another one opened while the booking
      // runs becomes the active one, and stays so.
      const ledger = state.snapshot;
      if (ledgerPath !== ledger.file_path) {
        throw "Kirjanpito vaihtui. Korjaustositetta ei kirjattu, yritä uudelleen.";
      }
      if (state.beforeReverse) await state.beforeReverse();
      if (state.failReverse) throw state.failReverse;
      const { vouchers } = ledger;
      if (isReversed(voucherId, ledger)) {
        throw "Tosite on jo peruttu korjaustositteella.";
      }
      const original = vouchers.find((v) => v.id === voucherId);
      const rev = {
        ...clone(original),
        lines: original.lines.map((l) => ({ ...clone(l), side: opposite(l.side) })),
        id: `v-test-${state.nextNumber}`,
        voucher_number: state.nextNumber++,
        entry_date: reversalDate,
        fiscal_year_id: ledger.fiscal_years.find(
          (f) => f.start_date <= reversalDate && reversalDate <= f.end_date,
        ).id,
        corrects_voucher_id: voucherId,
      };
      vouchers.push(rev);
      return clone(rev);
    },
    // `state.refuseDrafts` maps a draft id to the error its approval gives.
    commit_all_staged_vouchers: ({ drafts }) => {
      const result = { committed: [], refused: [], invoice_changes: clone(state.bulkInvoiceChanges ?? []) };
      state.snapshot.staged_vouchers = state.snapshot.staged_vouchers.filter(({ draft }) => {
        if (!drafts.some((d) => d.id === draft.id && d.updated_at === draft.updated_at)) return true;
        const error = state.refuseDrafts?.[draft.id];
        const { entry_date, description } = draft;
        if (error) result.refused.push({ entry_date, description, error });
        else result.committed.push(clone(draft));
        return Boolean(error);
      });
      return result;
    },
    // `state.approvedDraft` is the voucher an approval gives.
    commit_staged_voucher: () => {
      if (state.approvedDraft) return clone(state.approvedDraft);
      throw "fake backend: approval refused";
    },
    commit_voucher: ({ draft }) => {
      // Same rule as kirja-core: debits equal credits (compared in cents, as strings).
      const cents = (amount) => {
        const negative = amount.startsWith("-");
        const [int, frac = ""] = amount.replace("-", "").split(".");
        const value = BigInt(int || "0") * 100n + BigInt((frac + "00").slice(0, 2));
        return negative ? -value : value;
      };
      const sum = (side) =>
        draft.lines.filter((l) => l.side === side).reduce((t, l) => t + cents(l.amount), 0n);
      if (sum("debit") !== sum("credit")) {
        throw "Tosite ei täsmää: debet ja kredit eroavat";
      }
      const id = `v-test-${state.nextNumber}`;
      const voucher = {
        ...draft,
        id,
        voucher_number: state.nextNumber++,
        committed_at: "2026-03-01T09:00:00Z",
        lines: draft.lines.map((l, i) => ({ ...l, id: `${id}-l${i}`, voucher_id: id })),
      };
      state.snapshot.vouchers.push(voucher);
      return clone(voucher);
    },
  };
  window.__kirjaTest = state;
  window.__TAURI__ = {
    core: {
      invoke: async (cmd, args = {}) => {
        state.calls.push({ cmd, args: clone(args) });
        const handler = handlers[cmd];
        if (!handler) throw `fake backend: no handler for '${cmd}'`;
        // Like the backend: a change is made only in the ledger that is on screen. The import of
        // receipt packages has its own message.
        if (state.active && cmd !== "import_captures" && args.ledgerPath && args.ledgerPath !== state.snapshot.file_path) {
          throw "Kirjanpito vaihtui. Muutosta ei tehty, yritä uudelleen.";
        }
        return handler(args);
      },
      convertFileSrc: (p, protocol) => `${protocol}://localhost/${p}`,
    },
    webview: {
      getCurrentWebview: () => ({
        setZoom: async (value) => { state.calls.push({ cmd: "setZoom", args: { value } }); },
      }),
    },
    event: {
      listen: async (event, handler) => {
        if (!state.listeners.has(event)) state.listeners.set(event, []);
        state.listeners.get(event).push(handler);
        return () => {
          const list = state.listeners.get(event);
          if (!list) return;
          const idx = list.indexOf(handler);
          if (idx >= 0) list.splice(idx, 1);
        };
      },
    },
  };
}

export const test = base.extend({
  /** Options for the fake backend; override with `test.use({ backend: {...} })`. */
  backend: [{}, { option: true }],

  app: async ({ page, backend }, use) => {
    const errors = [];
    page.on("pageerror", (e) => errors.push(String(e)));
    page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
    // Serve the UI from disk under a fake origin; anything else is blocked, as the CSP
    // would in the app.
    await page.route("**/*", async (route) => {
      const url = new URL(route.request().url());
      if (url.host !== "kirja.test") return route.abort();
      const rel = decodeURIComponent(url.pathname === "/" ? "/index.html" : url.pathname);
      const file = path.resolve(uiDir, "." + rel);
      if (!file.startsWith(uiDir + path.sep)) return route.abort();
      try {
        const body = await readFile(file);
        await route.fulfill({ body, contentType: MIME[path.extname(file)] ?? "application/octet-stream" });
      } catch {
        await route.fulfill({ status: 404, body: "not found" });
      }
    });
    const snapshot = JSON.parse(await readFile(fixturePath, "utf8"));
    await page.addInitScript(installFakeTauri, { snapshot, opts: backend });
    await page.goto("/");

    const app = {
      page,
      errors,
      /** All recorded invoke calls, optionally filtered by command. */
      calls: async (cmd) => {
        const all = await page.evaluate(() => window.__kirjaTest.calls);
        return cmd ? all.filter((c) => c.cmd === cmd) : all;
      },
      snapshot,
    };
    await use(app);
    expect(errors, "page errors / console errors").toEqual([]);
  },
});

export { expect };
