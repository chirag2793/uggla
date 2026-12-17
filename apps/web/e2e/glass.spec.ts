import { expect, test } from "@playwright/test";
import { openApp, openSidebar, resetE2eServer, runAxeAudit } from "./helpers.ts";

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

  for (const theme of ["glass-light", "glass-dark", "light"]) {
    test(`${theme}: a dropdown inside a dialog opens above it and can be used`, async ({
      page,
    }) => {
      await page.route("**/v1/models*", (route) =>
        route.fulfill({
          json: {
            provider: "deepseek",
            detected: true,
            default_model: "deepseek-flash",
            models: [{ id: "deepseek-flash" }, { id: "deepseek-pro" }],
          },
        }),
      );
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await openApp(page);
      await openSidebar(page);
      await page.getByRole("button", { name: /create bot/i }).click();
      const model = page.getByRole("dialog").getByRole("combobox", { name: /primary model/i });
      await model.scrollIntoViewIfNeeded();
      await model.click();
      const option = page.getByRole("option", { name: "deepseek-pro" });
      await expect(option).toBeVisible();
      // The list is on top: the point under the option belongs to the list, not the overlay.
      const onTop = await option.evaluate((el) => {
        const r = el.getBoundingClientRect();
        const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        return hit !== null && el.contains(hit);
      });
      expect(onTop).toBe(true);
      await option.click();
      await expect(model).toHaveText(/deepseek-pro/);
    });
  }

  for (const theme of ["glass-light", "light"]) {
    test(`${theme}: the Configure bot tabs do not run into each other`, async ({ page }) => {
      // Without this, WebKit on a busy runner can audit a tab while its colour is still changing.
      await page.emulateMedia({ reducedMotion: "reduce" });
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await openApp(page);
      await page.getByRole("button", { name: /configure bot/i }).click();
      const tabs = page.getByRole("dialog").getByRole("tab");
      await expect(tabs).toHaveCount(8);
      const spilling = await tabs.evaluateAll((all) =>
        all.filter((tab) => tab.scrollWidth > tab.clientWidth + 1).map((tab) => tab.textContent),
      );
      expect(spilling).toEqual([]);
      // The drawer fades in. Axe during that fade reads its text as washed out.
      await page.waitForTimeout(800);
      await runAxeAudit(page, `${theme} configure bot`);
    });
  }

  test("the Configure bot buttons share a row beside a scrollbar", async ({ page, isMobile }) => {
    test.skip(isMobile, "A phone is too narrow for one row.");
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "glass-light");
    });
    await openApp(page);
    await page.getByRole("button", { name: /configure bot/i }).click();
    const dialog = page.getByRole("dialog");
    // Headless browsers hide scrollbars; a desktop one takes its width out of the drawer.
    await dialog.evaluate((el) => {
      el.style.paddingInlineEnd = `${String(Number.parseFloat(getComputedStyle(el).paddingInlineEnd) + 17)}px`;
    });
    // The drawer slides and scales in. Wait, then read all three in one go.
    await page.waitForTimeout(800);
    const tops = await dialog.evaluate((el) =>
      Array.from(el.querySelectorAll(".bot-form__footer button"), (button) =>
        Math.round(button.getBoundingClientRect().top),
      ),
    );
    expect(tops).toHaveLength(3);
    expect(Math.max(...tops) - Math.min(...tops)).toBeLessThan(8);
  });

  for (const theme of THEMES) {
    test(`${theme}: the folded sidebar's menu is drawn over the chat`, async ({
      page,
      isMobile,
    }) => {
      test.skip(isMobile, "The sidebar folds to a rail only on wide screens.");
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await openApp(page);
      await page.getByRole("button", { name: /hide the side panel/i }).click();
      await page.locator(".app-nav__manage summary").click();
      const link = page.getByRole("link", { name: "Settings" });
      await expect(link).toBeVisible();
      // What a click at the far end of the row would hit: the chat pane, if it is on top.
      const onTop = await link.evaluate((el) => {
        const box = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(box.right - 4, box.top + box.height / 2));
      });
      expect(onTop).toBe(true);
    });
  }
});
