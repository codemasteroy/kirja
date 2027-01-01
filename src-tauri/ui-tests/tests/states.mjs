// The views and dialogs that the accessibility tests open, with enough data to show their parts.

import { expect } from "./harness.mjs";

const invoice = (n, more) => ({
  id: `inv-${n}`, invoice_number: 1000 + n, kind: "invoice", status: "issued", buyer_name: "Asiakas Oy",
  issue_date: "2026-02-01", due_date: "2026-02-15", reference_number: "12345678901234567894",
  virtual_barcode: "4".repeat(54), total_gross: "1255.00", open_gross: "1255.00", lines: [], ...more,
});
const receipt = (id) => ({ id, filename: `${id}-helmikuu-2026.pdf`, mime_type: "application/pdf", byte_size: 90000 });
const csvEvent = (row_number, more) => ({
  row_number, transaction_label: "Verkkokauppa Oy", direction: "DBIT", entry_date: "2026-02-12",
  gross_amount: "438.20", vat_rate: "25.5", source_account: "1910", target_account: "4000", vat_account: "1763",
  description: "Toimistotarvikkeet", ...more,
});
const duplicate = {
  row_number: 2, date: "2026-02-12", text: "Verkkokauppa Oy", amount: "-438.20", voucher: "MU-0001",
  voucher_description: "Toimistotarvikkeet",
};
const entry = (n, more) => ({
  entry_date: "2026-01-15", voucher_number: `MU-000${n}`, voucher_description: "Toimistotarvikkeet",
  line_description: "Paperia", reference: "10016", vat_code: "OSTO255", debit: "0.00", credit: "131.70",
  side: "credit", amount: "131.70", running_balance: "-131.70", receipt_count: 1, corrects_voucher_id: null, ...more,
});

export const backend = {
  model: {
    models: ["large", "small"], model: "large",
    is_available: true, unsuitable_reason: null, is_installed: true, reads_photos: false,
    is_downloading: false, downloaded_bytes: 2620370464, bytes: 2633239005,
  },
  pickedFile: "/tmp/tiliote.csv",
  csvInspection: {
    delimiter: ";", encoding: "UTF-8", has_header: true, headers: ["Pvm", "Summa"],
    sample_rows: [["12.02.2026", "-438,20"]], total_rows: 2, suggested_mapping: { date_column: 0, amount_column: 1 },
  },
  csvPreview: {
    events: [csvEvent(1, { direction: "CRDT" }), csvEvent(2, { possible_duplicate: duplicate })],
    skipped_rows: [], matched_invoice_count: 0, matched_payroll_count: 0, possible_duplicate_count: 1,
  },
  duplicates: [duplicate],
  tlkPlan: {
    title: "Demo", start_date: "2026-01-01", end_date: "2026-12-31", sort_order: "chronological",
    separate_opening_series: false, accounts_count: 2, accounts: [], warnings: ["Tiedostossa on tyhjä tosite."],
    ready_count: 1, needs_attention_count: 2,
    items: [["10.00", "commit"], ["9.00", "commit"], ["9.00", "skip"]].map(([credit, action], i) => ({
      row_id: i + 1, original_number: i + 1, reference: `TLK-${i + 1}`, series_code: "MU", entry_date: "2026-03-03",
      description: "Osto", action, status: "ready", issue: null,
      lines: [
        { account_code: "4000", side: "debit", amount: "10.00", description: null },
        { account_code: "1910", side: "credit", amount: credit, description: null },
      ],
    })),
  },
  accountLedger: {
    account: { code: "1910", name: "Pankkitili", account_type: "asset", is_active: true, default_vat_code: null },
    fiscal_year_name: "Tilikausi 2026", start_date: "2026-01-01", end_date: "2026-12-31",
    opening_balance: "10.00", total_debit: "0.00", total_credit: "263.40", closing_balance: "-253.40",
    entries: [entry(1), entry(2, { corrects_voucher_id: "v-1", running_balance: "-263.40" })],
  },
  update: {
    current_version: "0.0.0-test", latest_version: "0.10.0", published_at: "2026-07-23T07:14:43Z",
    security: false, update_available: true,
  },
};

/** Opens the ledger with invoices, receipts, contacts and notices. */
export async function fillLedger({ page, snapshot }) {
  await expect(page.locator("#org-subtitle")).toHaveText(snapshot.organization.name);
  const invoices = [
    invoice(5, { status: "draft" }), invoice(4), invoice(3, { status: "paid", open_gross: "0.00" }),
    invoice(2, { status: "credited", open_gross: "0.00" }), invoice(1, { open_gross: "255.00" }),
  ];
  await page.evaluate(async ({ invoices, receipts }) => {
    const s = window.__kirjaTest.snapshot;
    s.invoices = invoices;
    Object.assign(s.receivables, {
      open_count: 2, overdue_count: 1, total_open_gross: "1510.00", total_overdue_gross: "1255.00",
      aging: { not_due: "255.00", overdue_1_30: "1000.00", overdue_31_60: "0.00", overdue_61_plus: "255.00" },
      open_items: [{ invoice_id: "inv-4", days_overdue: 14, is_overdue: true }],
    });
    s.contacts = [{
      id: "c-1", name: "Asiakas Oy", business_id: "1234567-1", street_address: "Pitkäkatu 10 B", postal_code: "00100",
      city: "Helsinki", country: "FI", email: "laskut@asiakasyritys.example", einvoice_address: "003723456789",
    }];
    s.contact_issues = { "c-1": "Y-tunnuksen tarkistusnumero on väärä." };
    s.billing_issues = ["BIC-koodi '??' ei kelpaa."];
    s.voucher_receipts[s.vouchers[0].id] = receipts;
    const [ready] = s.staged_vouchers;
    s.staged_voucher_receipts[ready.draft.id] = receipts;
    const broken = structuredClone(ready);
    Object.assign(broken, { validation_error: "Debet ja kredit eivät täsmää", vat_warnings: ["ALV puuttuu."] });
    broken.draft.id = "draft-2";
    s.staged_vouchers.push(broken);
    s.accounts.find((a) => a.code === "1920" || (!a.is_heading && a.code > "1910")).is_active = false;
    s.opening_differences = [{
      from_fiscal_year_id: "fy-old", from_fiscal_year_name: "2025", to_fiscal_year_id: "fy-new",
      to_fiscal_year_name: "2026", opening_voucher_id: "v-opening",
      rows: [
        { account_code: "2280", account_name: "Edellisten tilikausien voitto", closing: "899.50", opened: "1000.00", difference: "-100.50" },
        { account_code: "2960", account_name: "Siirtovelat", closing: "100.50", opened: "0.00", difference: "100.50" },
      ],
      fix_date: "2026-01-01", obstacle: null, pending_draft_id: null,
    }];
    await refreshSnapshotIfChanged({ force: true });
    window.showToast("Tosite MU-0003 tallennettu pysyvästi.");
    clearTimeout(window.showToast._timer);
  }, { invoices, receipts: [receipt("kuitti-1")] });
}

const press = (...keys) => async (page) => {
  for (const key of keys) await page.keyboard.press(key);
};
const inFirstInvoice = (selector) => async (page) => {
  await page.keyboard.press("F9");
  await page.locator(selector).first().click();
};
const menu = (item) => async (page) => {
  await page.locator("#btn-ledger-menu").click();
  if (item) await page.locator(item).click();
};
const csvReview = async (page) => {
  await page.keyboard.press("F6");
  await page.locator("#btn-browse-csv").click();
  await page.locator("#btn-csv-preview").click();
  await page.locator(".csv-ev-lines").first().click();
  await expect(page.locator(".csv-editor-row .led-acc").first()).toBeVisible();
};

/** `[name, how to open it, what must be visible]` */
export const views = [
  ["entry (F2)", press("F2"), "#view-entry"],
  ["journal (F3)", press("F3"), "#view-journal .journal-entry"],
  ["accounts (F4)", press("F4"), "#view-accounts .account-row"],
  ["reports (F5)", press("F5"), "#view-reports"],
  ["import (F6)", press("F6"), "#view-import"],
  ["audit (F7)", press("F7"), "#view-audit #opening-differences .card"],
  ["drafts (F8)", press("F8"), "#view-drafts .draft-status-pill.invalid"],
  ["invoices (F9)", press("F9"), "#view-invoices .inv-badge-overdue"],
  ["settings (F10)", press("F10"), "#view-settings #model-card"],
  ["a draft in the entry form", async (page) => {
    await page.keyboard.press("F8");
    await page.locator(".btn-edit-draft").first().click();
  }, "#editing-draft-banner"],
  ["the events of an account", async (page) => {
    await page.keyboard.press("F4");
    await page.locator('.account-row[data-code="1910"]').click();
  }, "#ad-entries-tbody .entry-tag"],
  ["the CSV review", csvReview, "#csv-staging-section"],
  ["the CAMT import", async (page) => {
    await page.keyboard.press("F6");
    await page.locator('[data-import-tab="camt"]').click();
  }, "#btn-camt-preview"],
  ["the Tappio review", async (page) => {
    await page.keyboard.press("F6");
    await page.locator('[data-import-tab="tlk"]').click();
    await page.evaluate(() => (document.getElementById("imp-tlk-path").value = "/demo/a.tlk"));
    await page.locator("#btn-preview-tlk").click();
    await page.locator(".tlk-toggle-lines").first().click();
  }, "#tlk-review-tbody .led-acc"],
  ["the invoice editor", async (page) => {
    await page.keyboard.press("F9");
    await page.locator("#btn-new-invoice").click();
  }, "#invoice-editor-card .inv-l-desc"],
];

export const popups = [
  ["the file menu", menu(), "#ledger-menu-panel"],
  ["the export menu of the journal", async (page) => {
    await page.keyboard.press("F3");
    await page.locator('[data-dropdown="journal-export"] [data-dropdown-toggle]').click();
  }, '[data-dropdown="journal-export"] [data-dropdown-panel]'],
  ["the menu of reports", async (page) => {
    await page.keyboard.press("F5");
    await page.locator('[data-dropdown="report-export"] [data-dropdown-toggle]').click();
  }, '[data-dropdown="report-export"] [data-dropdown-panel]'],
  ["the menu of an invoice", inFirstInvoice(".inv-menu-toggle"), ".inv-menu"],
  ["the date picker", async (page) => {
    await page.keyboard.press("F2");
    await page.locator("#view-entry .fi-date-btn").click();
  }, "#fi-datepicker"],
  ["the account list", async (page) => {
    await page.keyboard.press("F2");
    await page.locator("#v-lines-body .line-account").first().click();
    await page.keyboard.press("ArrowDown");
  }, "#account-list"],
];

export const dialogs = [
  ["new ledger", menu("#btn-new-ledger"), "#new-ledger-dialog"],
  ["new fiscal year", menu("#btn-new-fy"), "#new-fy-dialog"],
  ["about", menu("#btn-about"), "#about-dialog"],
  ["account", async (page) => {
    await page.keyboard.press("F4");
    await page.locator("#btn-add-account").click();
  }, "#account-dialog"],
  ["own report", async (page) => {
    await page.keyboard.press("F5");
    await page.locator("#btn-new-template").click();
  }, "#template-dialog"],
  ["receipt preview", async (page) => {
    await page.evaluate(() => {
      window.buildReceiptPreviewUrl = () => "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='900' height='1200'/>";
      window.showReceiptPreviewModal(
        { id: "r-1", filename: "kuitti-helmikuu-2026.png", mime_type: "image/png", byte_size: 90000, sha256_hex: "ab".repeat(32) },
        "committed", true,
      );
    });
  }, "#receipt-preview-dialog"],
  ["billing details", inFirstInvoice("#btn-open-billing"), "#billing-dialog"],
  ["contacts", inFirstInvoice("#btn-open-contacts"), "#contacts-dialog"],
  ["finalize invoice", inFirstInvoice(".inv-act-finalize"), "#finalize-invoice-dialog"],
  ["invoice payment", inFirstInvoice(".inv-act-paid"), "#pay-invoice-dialog"],
  ["travel claim", async (page) => {
    await press("F2", "Alt+m")(page);
    await page.locator("#tr-start-date").fill("3.3.2026");
    await page.locator("#tr-end-time").fill("9.00");
    await page.locator("#tr-per-diem").check();
    await page.locator("#btn-tr-add-cost").click();
    await page.locator(".tr-cost-amount").fill("10");
    await expect(page.locator("#tr-result")).toContainText("113,50");
  }, "#travel-dialog"],
  ["correcting voucher", async (page) => {
    await page.keyboard.press("F3");
    await page.locator(".btn-reverse").first().click();
    await expect(page.locator("#reverse-submit")).toBeEnabled();
  }, "#reverse-voucher-dialog"],
  ["possible duplicates", async (page) => {
    await csvReview(page);
    await page.locator("#btn-csv-commit").click();
  }, "#duplicates-dialog"],
  ["missing Finvoice details", async (page) => {
    await page.evaluate(() => (window.__kirjaTest.finvoiceMissing = "Myyjän verkkolaskuosoite puuttuu.\nOstajan osoite puuttuu."));
    await inFirstInvoice(".inv-menu-toggle")(page);
    await page.locator(".inv-act-xml").first().click();
  }, "#finvoice-missing-dialog"],
];
