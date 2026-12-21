import { defineConfig, devices } from "@playwright/test";

// The real app runs in WebKit (macOS, Linux) or WebView2/Chromium (Windows), so the tests
// run in both engines.
export default defineConfig({
  testDir: "./tests",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : "list",
  use: {
    baseURL: "http://kirja.test/",
    trace: "retain-on-failure",
    viewport: { width: 1400, height: 900 },
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"], viewport: { width: 1400, height: 900 } } },
    { name: "webkit", use: { ...devices["Desktop Safari"], viewport: { width: 1400, height: 900 } } },
  ],
});
