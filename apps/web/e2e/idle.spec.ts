import { expect, test } from "@playwright/test";
import { openApp, resetE2eServer } from "./helpers.ts";

/**
 * An idle page must not keep the compositor busy. A wallpaper that moves makes the browser
 * re-blur every frosted pane over it on every frame, so it stays still.
 */
test.describe("Idle glass", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const theme of ["glass-light", "glass-dark"] as const) {
    test(`${theme}: the wallpaper behind the glass does not move`, async ({ page }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await page.setViewportSize({ width: 1440, height: 900 });
      await openApp(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      const animationName = await page.evaluate(
        () => getComputedStyle(document.body, "::before").animationName,
      );
      expect(animationName).toBe("none");
    });
  }
});
