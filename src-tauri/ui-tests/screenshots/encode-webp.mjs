// Writes the 800, 1200 and 1760 px wide WebP versions of every website screenshot, but never
// one wider than the screenshot itself.
// Chromium does the scaling and encoding, so no image tools are needed.

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "@playwright/test";

const here = path.dirname(fileURLToPath(import.meta.url));
const dir = path.resolve(here, "../../../website/assets/screenshots");
const WIDTHS = [800, 1200, 1760];

const browser = await chromium.launch();
const page = await browser.newPage();
for (const name of readdirSync(dir).filter((f) => f.endsWith(".png"))) {
  const file = readFileSync(path.join(dir, name));
  const png = file.toString("base64");
  const naturalWidth = file.readUInt32BE(16); // IHDR
  for (const width of WIDTHS.filter((w) => w <= naturalWidth)) {
    const webp = await page.evaluate(
      async ({ png, width }) => {
        const img = new Image();
        img.src = `data:image/png;base64,${png}`;
        await img.decode();
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = Math.round((img.naturalHeight * width) / img.naturalWidth);
        const ctx = canvas.getContext("2d");
        ctx.imageSmoothingQuality = "high";
        ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
        const url = canvas.toDataURL("image/webp", 0.85);
        if (!url.startsWith("data:image/webp")) throw new Error("no WebP encoder");
        return url.split(",")[1];
      },
      { png, width },
    );
    writeFileSync(path.join(dir, `${path.parse(name).name}-${width}.webp`), Buffer.from(webp, "base64"));
  }
}
await browser.close();
