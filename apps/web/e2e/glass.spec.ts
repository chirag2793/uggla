import { expect, test } from "@playwright/test";
import { openApp, resetE2eServer, runAxeAudit } from "./helpers.ts";

/**
 * The glass themes have to meet the same axe bar as the rest of the app, and a keyboard user
 * has to see where focus is. Blur and colour live in CSS; this checks the result in a browser.
 */
const THEMES = ["glass-light", "glass-dark"] as const;

test.describe("Glass themes", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const theme of THEMES) {
    test(`${theme}: chat and settings pass axe, and keyboard focus stays visible`, async ({
      page,
    }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await page.setViewportSize({ width: 1440, height: 900 });
      await openApp(page);
      await expect(page.getByRole("textbox", { name: /message input/i })).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      // The empty chat rises in over about 600ms. Axe during that fade reads the text as
      // washed out. Wait until the entrance has finished, then check the resting colours.
      await page.evaluate(() => document.fonts.ready);
      await page.waitForTimeout(800);
      await runAxeAudit(page, `${theme} chat`);

      let focusVisible = false;
      for (let step = 0; step < 15; step += 1) {
        await page.keyboard.press("Tab");
        focusVisible = await page.evaluate(() => {
          const el = document.activeElement;
          if (el === null || el === document.body) {
            return false;
          }
          const style = getComputedStyle(el);
          const width = Number.parseFloat(style.outlineWidth);
          return style.outlineStyle !== "none" && width >= 2;
        });
        if (focusVisible) {
          break;
        }
      }
      expect(focusVisible).toBe(true);

      await page.goto("/settings");
      await expect(page.getByTestId("app-nav")).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await page.evaluate(() => document.fonts.ready);
      await page.waitForTimeout(800);
      await runAxeAudit(page, `${theme} settings`);
    });
  }

  for (const theme of THEMES) {
    test(`${theme}: the Create bot window stays a window`, async ({ page }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await page.setViewportSize({ width: 1440, height: 900 });
      await openApp(page);
      await page.getByRole("button", { name: /create bot/i }).click();
      const dialog = page.getByRole("dialog");
      await expect(dialog).toBeVisible();
      // Glassy's own width cap is lifted for Uggla's dialogs, so without one it fills the screen.
      await expect.poll(async () => (await dialog.boundingBox())?.width).toBeLessThanOrEqual(520);
    });
  }
});
