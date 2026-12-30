// Builds the fictional "Koodipaja Oy" demo ledger used for the website and README
// screenshots, with the `kirja` CLI, plus the receipt, bank statement and Tappio files the
// screenshots open. All names, business ids and IBANs are made up.
//
//   node screenshots/demo-ledger.mjs <new or empty dir>
//
// Needs `cargo build -p kirja-cli` first (or KIRJA_BIN pointing at the binary).

import { execFileSync } from "node:child_process";
import { mkdirSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");

export const LEDGER_NAME = "koodipaja-2026.kirja";

/** A one-page PDF with the given lines of text, for demo receipts. */
function pdf(lines) {
  const text = lines
    .map((l, i) => `BT /F1 ${i === 0 ? 16 : 11} Tf 56 ${780 - i * 22} Td (${l.replace(/[()\\]/g, "\\$&")}) Tj ET`)
    .join("\n");
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    `<< /Length ${Buffer.byteLength(text, "latin1")} >>\nstream\n${text}\nendstream`,
  ];
  let out = "%PDF-1.4\n";
  const offsets = [];
  objects.forEach((body, i) => {
    offsets.push(Buffer.byteLength(out, "latin1"));
    out += `${i + 1} 0 obj\n${body}\nendobj\n`;
  });
  const xref = Buffer.byteLength(out, "latin1");
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  out += offsets.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, "latin1");
}

export function buildDemoLedger(dir) {
  const bin =
    process.env.KIRJA_BIN ??
    path.join(repo, "target", "debug", process.platform === "win32" ? "kirja.exe" : "kirja");
  mkdirSync(dir, { recursive: true });
  if (readdirSync(dir).length) throw new Error(`${dir} is not empty`);
  const ledger = path.join(dir, LEDGER_NAME);
  const file = (name, content) => {
    const p = path.join(dir, name);
    writeFileSync(p, content);
    return p;
  };
  const kirja = (...args) => execFileSync(bin, [...args, ledger], { encoding: "utf8" });
  const idOf = (out) => {
    const m = out.match(/\bid=([A-Za-z]+-[0-9a-f-]{36})/);
    if (!m) throw new Error(`no id in:\n${out}`);
    return m[1];
  };
  const voucher = (date, desc, lines, extra = []) =>
    kirja("voucher", "add", "--date", date, "--desc", desc, ...lines.flatMap((l) => ["--line", l]), ...extra);

  const receipts = {
    cloud: file("pilvipalvelut-2026-12.pdf", pdf(["Pilvipalvelu Hame Oy", "Lasku 2026-12", "Pilvipalvelut joulukuu 200,00", "ALV 25,5 % 51,00", "Yhteensa 251,00 EUR"])),
    cloudJan: file("pilvipalvelut-2026-01.pdf", pdf(["Pilvipalvelu Hame Oy", "Lasku 2026-01", "Pilvipalvelut tammikuu 80,00", "ALV 25,5 % 20,40", "Yhteensa 100,40 EUR"])),
    office: file("kuitti-toimistotarvikkeet.pdf", pdf(["Paperitalo Oy", "Kuitti 08.12.2026", "Toimistotarvikkeet 40,00", "ALV 25,5 % 10,20", "Yhteensa 50,20 EUR"])),
    phone: file("puhelinlasku-2026-12.pdf", pdf(["Verkkola Oy", "Puhelinlasku joulukuu 2026", "Liittymat 50,00", "ALV 25,5 % 12,75", "Yhteensa 62,75 EUR"])),
  };

  // Attached to the voucher typed in the voucher entry screenshot.
  file("konsultointilasku.pdf", pdf(["Koodipaja Oy", "Konsultointi joulukuu 1 000,00", "ALV 25,5 % 255,00", "Yhteensa 1 255,00 EUR"]));

  execFileSync(bin, ["init", "--org", "Koodipaja Oy", "--business-id", "1234567-1", "--domicile", "Helsinki", "--fy-start", "2026-01-01", "--fy-end", "2026-12-31", ledger]);
  kirja(
    "org", "update",
    "--street", "Ohjelmoijankatu 4 B", "--postal-code", "00100", "--city", "Helsinki",
    "--iban", "FI2112345600000785", "--bic", "NDEAFIHH",
    "--vat-id", "FI12345671", "--vat-registered", "true",
    "--email", "laskutus@koodipaja.example", "--payment-terms", "14",
  );

  const contact = (name, id, street, postal, city, email) =>
    idOf(
      kirja("contact", "add", "--name", name, "--business-id", id, "--street", street, "--postal-code", postal, "--city", city, "--email", email),
    );
  const pohjola = contact("Pohjola Digitaalipalvelut Oy", "1928374-1", "Kaivokatu 8", "00100", "Helsinki", "ostolaskut@pohjoladigi.example");
  const abo = contact("Asiakas Åbo Oy", "2345678-0", "Aurakatu 12", "20100", "Turku", "laskut@asiakasabo.example");
  const aurajoki = contact("Aurajoki Design Oy", "3456780-6", "Linnankatu 3", "20100", "Turku", "talous@aurajoki.example");
  const tammer = contact("Tammer Teollisuus Oy", "4567890-7", "Hämeenkatu 20", "33200", "Tampere", "ostot@tammer.example");

  const invoice = (contactId, date, terms, lines, extra = []) =>
    idOf(
      kirja("invoice", "create", "--contact", contactId, "--date", date, "--terms", String(terms), ...lines.flatMap((l) => ["--line", l]), ...extra),
    );
  const issue = (id) => kirja("invoice", "finalize", "--id", id, "--booking", "commit");

  voucher("2026-01-02", "Osakepääoma", ["1910:D:2500.00", "2001:C:2500.00"]);
  voucher("2026-01-20", "Pilvipalvelut", ["7750:D:80.00:OSTO255:20.40", "1763:D:20.40", "1910:C:100.40"], ["--receipt", receipts.cloudJan]);

  const inv1 = invoice(pohjola, "2026-10-20", 14, ["Ohjelmistokehitys lokakuu|25|h|100.00|ALV255|3000"], ["--your-ref", "Sprintti 12"]);
  issue(inv1);
  kirja("invoice", "pay", "--id", inv1, "--date", "2026-11-03");

  const inv2 = invoice(abo, "2026-11-09", 14, ["Konsultointi marraskuu|20|h|100.00|ALV255|3000"]);
  issue(inv2);

  const inv3 = invoice(aurajoki, "2026-11-20", 14, ["Käyttöliittymäsuunnittelu|7.5|h|100.00|ALV255|3000"], ["--ref-format", "rf"]);
  issue(inv3);
  kirja("invoice", "pay", "--id", inv2, "--date", "2026-11-23");

  voucher("2026-11-30", "Pankki — Palvelumaksu 11/2026", ["8420:D:14.50", "1910:C:14.50"]);

  voucher("2026-12-08", "Toimistotarvikkeet", ["8600:D:40.00:OSTO255:10.20", "1763:D:10.20", "1910:C:50.20"], ["--receipt", receipts.office]);
  voucher(
    "2026-12-11", "Puhelinlasku joulukuu — Verkkola Oy",
    ["8560:D:50.00:OSTO255:12.75", "1763:D:12.75", "1910:C:62.75"],
    ["--ref", "450091234", "--receipt", receipts.phone],
  );

  const inv4 = invoice(tammer, "2026-12-15", 14, ["Integraatiorajapinnan toteutus|1|kpl|2000.00|ALV255|3000"]);
  issue(inv4);

  invoice(
    pohjola, "2026-12-18", 14,
    ["Ohjelmistokehitys ja arkkitehtuuri|12.5|h|95.00|ALV255|3000"],
    ["--our-ref", "Matti Meikäläinen", "--your-ref", "Sprintti 14", "--notes", "Kiitos yhteistyöstä!"],
  );

  kirja(
    "draft", "add", "--source", "mcp", "--date", "2026-12-14",
    "--desc", "Pilvipalvelut joulukuu — Pilvipalvelu Häme Oy", "--ref", "123789",
    "--notes", "Sama toimittaja kuin tammikuussa (MU-0002), joten tili 7750 ja ALV 25,5 %.",
    "--line", "7750:D:200.00:OSTO255:51.00", "--line", "1763:D:51.00", "--line", "1910:C:251.00",
    "--receipt", receipts.cloud,
  );
  kirja(
    "draft", "add", "--source", "mcp", "--date", "2026-12-15",
    "--desc", "Verkkosivujen kuvat — Kuvaamo Valo Oy",
    "--notes", "Markkinointikulu, ALV 25,5 %. Kuitti puuttuu: pyydä lasku ennen hyväksyntää.",
    "--line", "8000:D:320.00:OSTO255:81.60", "--line", "1763:D:81.60", "--line", "1910:C:401.60",
  );

  // A bank statement with the payments of the two open invoices and two expenses.
  const refs = JSON.parse(kirja("invoice", "list", "--json"));
  const refOf = (id) => refs.find((i) => i.id === id)?.reference_number ?? "";
  file(
    "tiliote-2026-12.csv",
    [
      "Kirjauspäivä;Määrä EUROA;Saaja/Maksaja;Selitys;Viesti;Viite",
      `19.12.2026;2510,00;Tammer Teollisuus Oy;VIITESIIRTO;Lasku 1004;${refOf(inv4)}`,
      `19.12.2026;941,25;Aurajoki Design Oy;SEPA-VIITESIIRTO;Lasku 1003;${refOf(inv3)}`,
      "18.12.2026;-112,95;Konttorikaluste Saimaa Oy;TILISIIRTO;Työtuoli;7781203",
      "18.12.2026;-14,50;Pankki;PALVELUMAKSU;Palvelumaksu 12/2026;",
      "",
    ].join("\n"),
  );

  // Last year's books from Tappio, for the import review.
  file(
    "koodipaja-2025.tlk",
    `(identity "Tappio"
 version "versio 0.22"
 finances
 (fiscal-year
   "Koodipaja Oy — Tilikausi 2025"
   (date 2025 1 1)
   (date 2025 12 31)
   (
     (title 0 "VASTAAVAA")
     (asset "1910" "Pankkitili")
     (asset "1763" "Arvonlisäverosaaminen")
     (title 0 "VASTATTAVAA")
     (equity "2001" "Osakepääoma")
     (liability "2939" "Arvonlisäverovelka")
     (title 0 "TULOSLASKELMA")
     (income "3000" "Myynti 25,5 %")
     (expense "7750" "IT-laitteet ja ohjelmistopalvelut")
     (expense "8560" "Puhelin- ja tietoliikennekulut")
   )
   (
     (document 1 (date 2025 3 3) "Osakepääoma"
       (entry "1910" (money 250000))
       (entry "2001" (money -250000)))
     (document 2 (date 2025 4 14) "Lasku 1 — Pohjola Digitaalipalvelut Oy"
       (entry "1910" (money 156875))
       (entry "3000" (money -125000))
       (entry "2939" (money -31875)))
     (document 3 (date 2025 5 6) "Ohjelmistolisenssit"
       (entry "7750" (money 24000))
       (entry "1763" (money 6120))
       (entry "1910" (money -30120)))
     (document 4 (date 2025 6 2) "Puhelinlasku toukokuu"
       (entry "8560" (money 4800))
       (entry "1763" (money 1224))
       (entry "1910" (money -6024)))
     (document 5 (date 2025 9 30) "Kassan siirto (yksi rivi)"
       (entry "1910" (money 10000)))
   )))
`,
  );

  return { dir, ledger };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const dir = process.argv[2];
  if (!dir) {
    console.error("usage: node screenshots/demo-ledger.mjs <new or empty dir>");
    process.exit(2);
  }
  console.log(buildDemoLedger(path.resolve(dir)).ledger);
}
