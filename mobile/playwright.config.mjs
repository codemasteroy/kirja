import { defineConfig, devices } from "@playwright/test";

// Android shows the app in Chromium and iOS in WebKit.
export default defineConfig({
  testDir: "./ui-tests",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: "list",
  use: { baseURL: "http://kuitti.test/", timezoneId: "Europe/Helsinki", locale: "fi-FI" },
  projects: [
    { name: "android", use: { ...devices["Pixel 7"] } },
    { name: "ios", use: { ...devices["iPhone 15"] } },
  ],
});
