import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { defineConfig, devices } from "@playwright/test";

function resolveChromiumExecutable(): string | undefined {
  if (process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH) {
    return process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH;
  }
  const cacheDir = path.join(os.homedir(), ".cache", "ms-playwright");
  if (!fs.existsSync(cacheDir)) {
    return undefined;
  }
  // If Playwright's exact expected revision is missing, reuse an existing local headless shell/chrome.
  const entries = fs.readdirSync(cacheDir).sort().reverse();
  for (const entry of entries) {
    const headless = path.join(
      cacheDir,
      entry,
      "chrome-headless-shell-linux64",
      "chrome-headless-shell",
    );
    if (entry.startsWith("chromium_headless_shell-") && fs.existsSync(headless)) {
      return headless;
    }
    const chrome = path.join(cacheDir, entry, "chrome-linux64", "chrome");
    if (entry.startsWith("chromium-") && fs.existsSync(chrome)) {
      return chrome;
    }
  }
  return undefined;
}

const chromiumExecutable = resolveChromiumExecutable();
const chromiumLaunchOptions = chromiumExecutable
  ? { launchOptions: { executablePath: chromiumExecutable } }
  : {};

const baseURL = process.env.E2E_BASE_URL ?? "http://127.0.0.1:4173";
const projects = [
  { name: "chromium", use: { ...devices["Desktop Chrome"], ...chromiumLaunchOptions } },
  ...(process.env.PLAYWRIGHT_ALL_BROWSERS === "1"
    ? [
        // Headless Firefox sometimes crashes its content process ("Page crashed") while axe reads
        // a full-screen glass page, a different test each run (seen on CI and on Windows), and
        // WebKit's animation timing wobbles on a busy runner. Neither is the app: retry more.
        { name: "firefox", retries: 3, use: { ...devices["Desktop Firefox"] } },
        { name: "webkit", retries: 3, use: { ...devices["Desktop Safari"] } },
      ]
    : []),
  {
    name: "mobile-360",
    use: {
      ...devices["Pixel 5"],
      viewport: { width: 360, height: 780 },
      ...chromiumLaunchOptions,
    },
  },
];

export default defineConfig({
  testDir: "./e2e",
  fullyParallel: false,
  forbidOnly: Boolean(process.env.CI),
  retries: process.env.CI ? 1 : 0,
  workers: 1,
  reporter: [["list"], ["html", { open: "never" }]],
  use: {
    baseURL,
    trace: "on-first-retry",
    screenshot: "only-on-failure",
  },
  projects,
  webServer: {
    command: "pnpm exec tsx e2e/run-e2e-servers.ts",
    url: `${baseURL}/healthz`,
    reuseExistingServer: !process.env.CI,
    timeout: 60_000,
  },
});
