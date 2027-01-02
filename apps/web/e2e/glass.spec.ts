import { expect, test, type Page } from "@playwright/test";
import {
  openApp,
  openSidebar,
  resetE2eServer,
  runAxeAudit,
  openAccountMenu,
  waitForMotionToSettle,
} from "./helpers.ts";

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
      await waitForMotionToSettle(page);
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
      await waitForMotionToSettle(page);
      await runAxeAudit(page, `${theme} settings`);
    });
  }

  for (const theme of THEMES) {
    test(`${theme}: the menu, the chat and a page are panes of glass over the wallpaper`, async ({
      page,
      isMobile,
    }) => {
      test.skip(isMobile, "On a phone the page fills the screen and the menu is a solid drawer.");
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await openApp(page);
      const look = (selector: string) =>
        page.locator(selector).evaluate((el) => {
          const style = getComputedStyle(el);
          const alpha = /(?:\/|,[^,]+,[^,]+,)\s*([\d.]+)\)$/.exec(style.backgroundColor)?.[1];
          return {
            seeThrough: alpha !== undefined && Number(alpha) > 0.5 && Number(alpha) < 1,
            // An inset shadow, or a line of the background where a shadow costs too much.
            lit:
              style.boxShadow.includes("inset") ||
              (style.backgroundImage.startsWith("linear-gradient") &&
                style.backgroundSize.startsWith("100% 1px")),
            apart: el.getBoundingClientRect().top >= 8,
          };
        });
      const glass = { seeThrough: true, lit: true, apart: true };
      expect(await look(".app-nav")).toEqual(glass);
      expect(await look(".chat-main")).toEqual(glass);
      await page.goto("/approvals");
      await expect(page.getByRole("heading", { name: "Approvals", level: 1 })).toBeVisible();
      expect(await look(".app-content")).toEqual(glass);
      await waitForMotionToSettle(page);
      await runAxeAudit(page, `${theme} approvals`);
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

  for (const theme of ["glass-light", "glass-dark", "high-contrast"]) {
    test(`${theme}: a dialog opens in the window, not below the page`, async ({
      page,
      request,
    }) => {
      await resetE2eServer(request, {
        policyLock: {
          lock: {
            disable_local_pc: false,
            disable_chrome_ext: false,
            require_verified_marketplace: false,
            disable_cloud_stt: false,
          },
          settings: { local_pc_enabled: true, chrome_ext_enabled: true, cloud_stt_enabled: true },
        },
      });
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await openApp(page);
      await page.goto("/connectors");
      await page.getByRole("button", { name: "Add your own server" }).click();
      const dialog = page.getByRole("dialog");
      await expect(dialog).toBeInViewport({ ratio: 1 });
      const close = dialog.getByRole("button", { name: "Close dialog" });
      await expect(close).toBeInViewport({ ratio: 1 });
      await close.click();
      await expect(dialog).toHaveCount(0);
    });
  }

  for (const theme of ["glass-light", "glass-dark", "high-contrast"]) {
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

  for (const theme of ["glass-light", "high-contrast"]) {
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
      await waitForMotionToSettle(page);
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
      await openAccountMenu(page);
      const link = page.getByTestId("nav-settings");
      await expect(link).toBeVisible();
      // What a click at the far end of the row would hit: the chat pane, if it is on top.
      const onTop = await link.evaluate((el) => {
        const box = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(box.right - 4, box.top + box.height / 2));
      });
      expect(onTop).toBe(true);
    });
  }

  test.describe("glass by default", () => {
    /** Every value <html> data-theme takes while the page loads, and whether <body> existed yet. */
    async function recordThemes(page: Page): Promise<void> {
      await page.addInitScript(() => {
        const seen: { theme: string | null; body: boolean }[] = [];
        (window as unknown as { __themes: typeof seen }).__themes = seen;
        new MutationObserver((records) => {
          for (const record of records) {
            if (record.target === document.documentElement) {
              seen.push({
                theme: document.documentElement.getAttribute("data-theme"),
                body: document.querySelector("body") !== null,
              });
            }
          }
        }).observe(document, { subtree: true, attributes: true, attributeFilter: ["data-theme"] });
      });
    }

    async function themesSeen(page: Page): Promise<{ theme: string | null; body: boolean }[]> {
      return page.evaluate(
        () =>
          (window as unknown as { __themes: { theme: string | null; body: boolean }[] }).__themes,
      );
    }

    for (const scheme of ["light", "dark"] as const) {
      test(`someone new gets glass ${scheme}, set before the page is drawn`, async ({ page }) => {
        await page.emulateMedia({ colorScheme: scheme });
        await recordThemes(page);
        await openApp(page);
        const expected = `glass-${scheme}`;
        await expect(page.locator("html")).toHaveAttribute("data-theme", expected);
        const seen = await themesSeen(page);
        // Set once, before <body> was parsed, and never anything else: no flash of the old theme.
        expect(seen.length).toBeGreaterThan(0);
        expect(seen[0]).toEqual({ theme: expected, body: false });
        expect(seen.filter((entry) => entry.theme !== expected)).toEqual([]);
        expect(await page.evaluate(() => window.localStorage.getItem("uggla.theme"))).toBeNull();
      });
    }

    test("a classic theme picked earlier becomes the same tone in glass, from the first paint", async ({
      page,
    }) => {
      await page.emulateMedia({ colorScheme: "dark" });
      await page.addInitScript(() => {
        window.localStorage.setItem("uggla.theme", "light");
      });
      await recordThemes(page);
      await openApp(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", "glass-light");
      const seen = await themesSeen(page);
      expect(seen[0]).toEqual({ theme: "glass-light", body: false });
      expect(seen.filter((entry) => entry.theme !== "glass-light")).toEqual([]);
    });

    test("high contrast from the system still wins over glass", async ({ page }) => {
      await page.emulateMedia({ colorScheme: "dark", contrast: "more" });
      await recordThemes(page);
      await openApp(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", "high-contrast");
      const seen = await themesSeen(page);
      expect(seen[0]).toEqual({ theme: "high-contrast", body: false });
      expect(seen.filter((entry) => entry.theme !== "high-contrast")).toEqual([]);
    });
  });

  test("the High contrast switch in Settings turns it on and off, and it is kept", async ({
    page,
  }) => {
    await openApp(page);
    await page.goto("/settings");
    const html = page.locator("html");
    const highContrast = page.getByRole("switch", { name: "High contrast" });
    await expect(highContrast).not.toBeChecked();
    await highContrast.click();
    await expect(html).toHaveAttribute("data-theme", "high-contrast");
    await page.reload();
    await expect(html).toHaveAttribute("data-theme", "high-contrast");
    await highContrast.click();
    await expect(html).toHaveAttribute("data-theme", "glass-light");
    // Audited last and on a fresh load: Firefox's page crashes when axe reads a page whose theme
    // has changed since it loaded, or the theme changes after axe read it. Without axe it doesn't.
    await highContrast.click();
    await expect(html).toHaveAttribute("data-theme", "high-contrast");
    await page.reload();
    await expect(html).toHaveAttribute("data-theme", "high-contrast");
    await waitForMotionToSettle(page);
    await runAxeAudit(page, "settings in high contrast");
  });

  test("what the removed looks left in the browser is deleted", async ({ page }) => {
    await openApp(page);
    await page.evaluate(async () => {
      window.localStorage.setItem("uggla.look", "iris");
      window.localStorage.setItem("uggla.wallpaper", "custom");
      await new Promise<void>((resolve, reject) => {
        const open = indexedDB.open("uggla-wallpaper");
        open.onsuccess = () => {
          open.result.close();
          resolve();
        };
        open.onerror = () => {
          reject(new Error("could not make the old database"));
        };
      });
    });
    await page.reload();
    await expect(page.getByTestId("app-nav")).toBeAttached();
    await expect
      .poll(() =>
        page.evaluate(async () => ({
          keys: ["uggla.look", "uggla.wallpaper"].filter(
            (key) => window.localStorage.getItem(key) !== null,
          ),
          databases: (await indexedDB.databases())
            .map((db) => db.name)
            .filter((name) => name === "uggla-wallpaper"),
        })),
      )
      .toEqual({ keys: [], databases: [] });
  });
});
