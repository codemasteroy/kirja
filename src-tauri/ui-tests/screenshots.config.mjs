import { defineConfig, devices } from "@playwright/test";

// Takes the website and README screenshots: `npm run screenshots`. Not part of
// `npx playwright test`, which only runs ./tests. See README.md.
export default defineConfig({
  testDir: "./screenshots",
  globalSetup: "./screenshots/global-setup.mjs",
  workers: 1,
  timeout: 60_000,
  reporter: "list",
  use: {
    baseURL: "http://kirja.test/",
    // The macOS app runs in WebKit.
    ...devices["Desktop Safari"],
    locale: "fi-FI",
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 2,
  },
});
