import { expect, test } from "@playwright/test";
import { openApp, openSidebar, resetE2eServer } from "./helpers.ts";

test.describe("Sidebar theme toggle", () => {
  test.beforeEach(async ({ page, request }) => {
    await resetE2eServer(request);
    await openApp(page);
    await openSidebar(page);
  });

  test("flips light and dark and keeps data-lg-theme in step", async ({ page }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "light");
    });
    await page.reload();
    await openSidebar(page);
    await page.getByTestId("app-account-trigger").click();
    const toggle = page.getByTestId("theme-toggle");
    await toggle.scrollIntoViewIfNeeded();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect(page.locator("html")).toHaveAttribute("data-lg-theme", "light");

    await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect(page.locator("html")).toHaveAttribute("data-lg-theme", "dark");
    await expect(toggle).toHaveAttribute("aria-label", "Switch to light");

    await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect(page.locator("html")).toHaveAttribute("data-lg-theme", "light");
  });

  test("flips the glass family and does not leave high contrast on click", async ({ page }) => {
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

    await page.getByTestId("theme-menu").click();
    await page.getByRole("menuitemradio", { name: "High-contrast theme" }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "high-contrast");
    await expect(page.locator("html")).toHaveAttribute("data-lg-theme", "light");

    // The control stays focusable so the reason can be read, and the click is a no-op.
    await toggle.click({ force: true });
    await expect(page.locator("html")).toHaveAttribute("data-theme", "high-contrast");
  });
});
