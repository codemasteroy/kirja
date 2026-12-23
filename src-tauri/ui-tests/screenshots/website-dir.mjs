// Where the website's screenshots go. The website has its own repository, expected in
// ../kirjanpito.work next to this one. Set KIRJA_WEBSITE_DIR to use another folder.

import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const checkout = path.resolve(process.env.KIRJA_WEBSITE_DIR || path.join(repo, "../kirjanpito.work"));

export const websiteScreenshots = path.join(checkout, "public/assets/screenshots");

/** Whether the folder is the website repository, so that images elsewhere are never overwritten. */
function isWebsite() {
  try {
    return JSON.parse(readFileSync(path.join(checkout, "package.json"), "utf8")).name === "kirjanpito.work";
  } catch {
    return false;
  }
}

if (!isWebsite() || !existsSync(websiteScreenshots)) {
  throw new Error(`${checkout} is not a checkout of the website repository. Set KIRJA_WEBSITE_DIR to one.`);
}
