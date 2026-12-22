import fs from "node:fs";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { assertNoHorizontalOverflow, openApp, resetE2eServer, runAxeAudit } from "./helpers.ts";

/**
 * Review screenshots of the main screens in every theme, for pull requests that change how the
 * app looks. Off unless `UGGLA_SCREENSHOTS` names a folder to write into, so the normal E2E run
 * stays fast. `UGGLA_SCREENSHOTS_LOGIN=1` takes the sign-in page instead; that needs a build with
 * `VITE_LOGIN_ENABLED=1` and a server started with `E2E_REQUIRE_LOGIN=1`.
 */
const OUT_DIR = process.env["UGGLA_SCREENSHOTS"];
const LOGIN_ONLY = process.env["UGGLA_SCREENSHOTS_LOGIN"] === "1";
const THEMES = ["glass-light", "glass-dark", "high-contrast"] as const;

async function useTheme(page: Page, theme: string): Promise<void> {
  await page.addInitScript((name) => {
    window.localStorage.setItem("uggla.theme", name);
  }, theme);
}

async function capture(page: Page, name: string): Promise<void> {
  if (OUT_DIR === undefined) {
    return;
  }
  fs.mkdirSync(OUT_DIR, { recursive: true });
  // Let fonts settle and the theme fade (350 ms) finish before the picture.
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(OUT_DIR, `${name}.png`) });
}

test.describe("Review screenshots", () => {
  test.skip(OUT_DIR === undefined, "Set UGGLA_SCREENSHOTS to a folder to take them.");

  test.beforeEach(async ({ page, request }) => {
    await resetE2eServer(request);
    await page.setViewportSize({ width: 1440, height: 900 });
  });

  for (const theme of THEMES) {
    test(`${theme}: ${LOGIN_ONLY ? "sign-in" : "chat and settings"}`, async ({ page }) => {
      await useTheme(page, theme);
      if (LOGIN_ONLY) {
        await page.goto("/");
        await expect(page.locator(".signin__submit").first()).toBeVisible();
        await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
        await capture(page, `login-${theme}`);
        return;
      }
      await openApp(page);
      await expect(page.getByRole("textbox", { name: /message input/i })).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await capture(page, `chat-${theme}`);
      await page.goto("/settings");
      await expect(page.getByTestId("app-nav")).toBeVisible();
      await capture(page, `settings-${theme}`);
    });
  }

  // The sign-in page is only reachable in the build with sign-in switched on, which is this job.
  for (const theme of THEMES) {
    test(`${theme}: sign-in passes axe`, async ({ page }) => {
      test.skip(!LOGIN_ONLY, "Needs the build with sign-in switched on.");
      await page.emulateMedia({ reducedMotion: "reduce" });
      await useTheme(page, theme);
      await page.goto("/");
      await expect(page.locator(".signin__submit").first()).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await page.evaluate(() => document.fonts.ready);
      await runAxeAudit(page, `${theme} sign-in`);
      await page.setViewportSize({ width: 360, height: 780 });
      await expect(page.locator(".signin__submit").first()).toBeVisible();
      await assertNoHorizontalOverflow(page);
      await runAxeAudit(page, `${theme} sign-in on a phone`);
    });
  }
});
