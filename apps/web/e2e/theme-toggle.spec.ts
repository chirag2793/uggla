import { expect, test } from "@playwright/test";
import { openApp, openSidebar, resetE2eServer } from "./helpers.ts";

test.describe("Sidebar theme toggle", () => {
  test.beforeEach(async ({ page, request }) => {
    await resetE2eServer(request);
    await openApp(page);
    await openSidebar(page);
  });

  test("flips light and dark, keeps data-lg-theme in step, and leaves high contrast alone", async ({
    page,
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "glass-light");
    });
    await page.reload();
    await openSidebar(page);
    await page.getByTestId("app-account-trigger").click();
    const toggle = page.getByTestId("theme-toggle");
    await toggle.scrollIntoViewIfNeeded();
    await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "glass-dark");
    await expect(page.locator("html")).toHaveAttribute("data-lg-theme", "dark");

    await expect(toggle).toHaveAttribute("aria-label", "Switch to light");

    await page.evaluate(() => {
      window.localStorage.setItem("uggla.theme", "high-contrast");
    });
    // A second init script, so the reload keeps high contrast rather than the first script's theme.
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "high-contrast");
    });
    await page.reload();
    await openSidebar(page);
    await page.getByTestId("app-account-trigger").click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "high-contrast");
    await expect(page.locator("html")).toHaveAttribute("data-lg-theme", "light");

    // The control stays focusable so the reason can be read, and the click is a no-op.
    await toggle.click({ force: true });
    await expect(page.locator("html")).toHaveAttribute("data-theme", "high-contrast");
  });
});
