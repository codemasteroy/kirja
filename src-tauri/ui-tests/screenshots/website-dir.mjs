// Where the website's screenshots go. The website has its own repository, expected in
// ../kirjanpito.work next to this one. Set KIRJA_WEBSITE_DIR to use another folder.

import { existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const checkout = path.resolve(process.env.KIRJA_WEBSITE_DIR || path.join(repo, "../kirjanpito.work"));

export const websiteScreenshots = path.join(checkout, "public/assets/screenshots");

if (!existsSync(websiteScreenshots)) {
  throw new Error(`${websiteScreenshots} not found. Set KIRJA_WEBSITE_DIR to a checkout of the website repository.`);
}
