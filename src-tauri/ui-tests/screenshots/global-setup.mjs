// Builds the demo ledger and starts the real desktop backend (an ignored Rust test that
// serves the commands over HTTP on 127.0.0.1) for the screenshot run.

import { execFileSync, spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildDemoLedger } from "./demo-ledger.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");

export default async function globalSetup() {
  execFileSync("cargo", ["build", "-q", "-p", "kirja-cli"], { cwd: repo, stdio: "inherit" });
  const { dir } = buildDemoLedger(path.join(here, ".demo"));

  const backend = spawn(
    "cargo",
    ["test", "-q", "-p", "kirja-desktop", "--lib", "ipc_tests::screenshot_backend", "--", "--ignored", "--exact", "--nocapture"],
    { cwd: repo, env: { ...process.env, KIRJA_SCREENSHOT_DIR: dir }, stdio: ["ignore", "pipe", "inherit"], detached: true },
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
  // `cargo test` runs the backend as its child, so stop the whole process group.
  return () => {
    backend.removeAllListeners("exit");
    backend.stdout.destroy();
    process.kill(-backend.pid, "SIGTERM");
  };
}
