// Builds the demo ledger and starts the real desktop backend (an ignored Rust test that
// serves the commands over HTTP on 127.0.0.1) for the screenshot run.

import { execFileSync, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { rmSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildDemoLedger } from "./demo-ledger.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");

export default async function globalSetup() {
  execFileSync("cargo", ["build", "-q", "-p", "kirja-cli"], { cwd: repo, stdio: "inherit" });
  const demoDir = path.join(here, ".demo");
  rmSync(demoDir, { recursive: true, force: true });
  const { dir } = buildDemoLedger(demoDir);
  const token = randomUUID();

  // The backend stops when its stdin closes, so it cannot outlive this process. It stays in
  // our process group, so Ctrl+C also stops a build in progress.
  const backend = spawn(
    "cargo",
    ["test", "-q", "-p", "kirja-desktop", "--lib", "ipc_tests::screenshot_backend", "--", "--ignored", "--exact", "--nocapture"],
    { cwd: repo, env: { ...process.env, KIRJA_SCREENSHOT_DIR: dir, KIRJA_SCREENSHOT_TOKEN: token }, stdio: ["pipe", "pipe", "inherit"] },
  );
  const url = await new Promise((resolve, reject) => {
    let out = "";
    backend.stdout.on("data", (chunk) => {
      out += chunk;
      const m = out.match(/KIRJA_SCREENSHOT_BACKEND=(\S+)/);
      if (m) resolve(m[1]);
    });
    backend.on("exit", (code) => reject(new Error(`screenshot backend exited (${code})`)));
  });
  process.env.KIRJA_SCREENSHOT_BACKEND = url;
  process.env.KIRJA_SCREENSHOT_TOKEN = token;
  return async () => {
    backend.removeAllListeners("exit");
    const exited = new Promise((resolve) => backend.once("exit", resolve));
    backend.stdin.end();
    await exited;
  };
}
