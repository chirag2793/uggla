import { expect, test, type Page } from "@playwright/test";
import { WALLPAPER_IDS } from "../src/tokens/wallpapers.ts";
import { openApp, openSidebar, resetE2eServer, runAxeAudit } from "./helpers.ts";

/**
 * The glass themes have to meet the same axe bar as the rest of the app, and a keyboard user
 * has to see where focus is. Blur and colour live in CSS; this checks the result in a browser.
 */
const THEMES = ["glass-light", "glass-dark"] as const;

/**
 * Wait until every entrance animation and colour transition on the page has finished.
 * The sidebar rows slide in only once the session list has loaded, so a fixed sleep after the
 * page appears can end while they are still fading, and axe then reads washed-out text.
 * Looping animations (the owl blinking) never finish, so they are left out.
 */
async function waitForMotionToSettle(page: Page): Promise<void> {
  await page.evaluate(() => document.fonts.ready);
  await page.waitForFunction(
    () =>
      document
        .getAnimations()
        .every(
          (animation) =>
            animation.playState === "finished" ||
            animation.effect?.getComputedTiming().iterations === Number.POSITIVE_INFINITY,
        ),
    undefined,
    { timeout: 10_000 },
  );
  // One more frame, so the finished values are what has been painted.
  await page.evaluate(
    () =>
      new Promise((done) =>
        requestAnimationFrame(() => {
          done(null);
        }),
      ),
  );
}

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

  test("your own wallpaper stays in the browser, comes back after a reload, and goes on Remove", async ({
    page,
  }) => {
    // A 1 by 1 PNG.
    const png = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
      "base64",
    );
    // Every request the page sends from here on: none may carry the picture.
    const bodies: Buffer[] = [];
    page.on("request", (request) => {
      const body = request.postDataBuffer();
      if (body !== null) {
        bodies.push(body);
      }
    });
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "glass-light");
    });
    await openApp(page);
    await page.goto("/settings");
    const html = page.locator("html");

    await page.getByTestId("settings-wallpaper-file").setInputFiles({
      name: "logo.svg",
      mimeType: "image/svg+xml",
      buffer: Buffer.from("<svg/>"),
    });
    await expect(page.getByTestId("settings-wallpaper-problem")).toContainText("SVG");

    await page
      .getByTestId("settings-wallpaper-file")
      .setInputFiles({ name: "me.png", mimeType: "image/png", buffer: png });
    // The SVG's problem goes once the picture is checked. Wait for it to go, not for its text to
    // differ: `not.toContainText` fails with "element(s) not found" once the banner is gone,
    // which is the state wanted here. A problem that stays (or a new one) is read back, so a
    // failure shows the reason the picture wasn't kept.
    const problem = page.getByTestId("settings-wallpaper-problem");
    await expect.poll(async () => (await problem.allInnerTexts()).join(" ")).toBe("");
    await expect(page.getByRole("radio", { name: "Your picture" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expect(html).toHaveAttribute("data-wallpaper", "custom");

    await page.reload();
    await expect(html).toHaveAttribute("data-wallpaper", "custom");
    await expect
      .poll(() => html.evaluate((el) => el.style.getPropertyValue("--glass-custom-picture")))
      .toMatch(/^url\("blob:/);
    const scene = await page
      .locator("body")
      .evaluate((el) => getComputedStyle(el, "::before").backgroundImage);
    expect(scene).toContain("blob:");

    await page.getByRole("button", { name: "Remove" }).click();
    await expect(page.getByRole("radio", { name: "Your picture" })).toHaveCount(0);
    await expect(html).not.toHaveAttribute("data-wallpaper", "custom");
    await page.reload();
    await expect(html).not.toHaveAttribute("data-wallpaper", "custom");

    const marker = png.subarray(0, 8);
    expect(bodies.filter((body) => body.includes(marker))).toEqual([]);
  });

  test("Glass strength changes the panes, and Glass menus frosts the menus", async ({
    page,
    isMobile,
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "glass-light");
    });
    await openApp(page);
    await page.goto("/settings");
    const pane = page.locator(".app-content");
    const alpha = () =>
      pane.evaluate((el) => {
        const match = /rgba?\([^)]*[,/]\s*([\d.]+)\)/.exec(getComputedStyle(el).backgroundColor);
        return match ? Number(match[1]) : 1;
      });

    const slider = page.getByRole("slider", { name: "Glass strength" });
    await slider.fill("100");
    const clearest = await alpha();
    await slider.fill("0");
    const frosted = await alpha();
    // 0.56 at the clearest is the floor that keeps text at 4.5:1 (tokens.css).
    expect(clearest).toBeCloseTo(0.56, 2);
    expect(frosted).toBeCloseTo(0.92, 2);
    await page.reload();
    await expect(page.getByRole("slider", { name: "Glass strength" })).toHaveValue("0");

    test.skip(isMobile, "The theme menu sits in the side panel, folded away on a phone.");
    const menuFilter = async () => {
      await page.getByTestId("theme-menu").click();
      const menu = page.getByRole("menu");
      await expect(menu).toBeVisible();
      const filter = await menu.evaluate((el) => getComputedStyle(el).backdropFilter);
      await page.keyboard.press("Escape");
      return filter;
    };
    expect(await menuFilter()).toContain("blur");
    await page.getByRole("switch", { name: "Glass menus" }).click();
    await expect(page.locator("html")).toHaveAttribute("data-glass-menus", "off");
    expect(await menuFilter()).toBe("none");
  });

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
        await expect(page.locator("html")).toHaveAttribute("data-look", "arctic");
        await expect(page.locator("html")).toHaveAttribute("data-wallpaper", "arctic");
        const seen = await themesSeen(page);
        // Set once, before <body> was parsed, and never anything else: no flash of the old theme.
        expect(seen.length).toBeGreaterThan(0);
        expect(seen[0]).toEqual({ theme: expected, body: false });
        expect(seen.filter((entry) => entry.theme !== expected)).toEqual([]);
        expect(await page.evaluate(() => window.localStorage.getItem("uggla.theme"))).toBeNull();
      });
    }

    test("a theme someone already picked is kept, from the first paint", async ({ page }) => {
      await page.emulateMedia({ colorScheme: "dark" });
      await page.addInitScript(() => {
        window.localStorage.setItem("uggla.theme", "light");
      });
      await recordThemes(page);
      await openApp(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
      const seen = await themesSeen(page);
      expect(seen[0]).toEqual({ theme: "light", body: false });
      expect(seen.filter((entry) => entry.theme !== "light")).toEqual([]);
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

  /*
   * The worst case for contrast: every wallpaper, in both glass themes, with Glass strength at its
   * clearest end (the least glass between text and wallpaper, 1 in storage). Motion is reduced so
   * axe reads resting colours, not an entrance fade.
   */
  for (const theme of THEMES) {
    for (const wallpaper of WALLPAPER_IDS) {
      test(`${theme} over ${wallpaper} at the clearest glass: chat and Settings pass axe`, async ({
        page,
      }) => {
        await page.emulateMedia({ reducedMotion: "reduce" });
        await page.addInitScript(
          ([name, picture]) => {
            window.localStorage.setItem("uggla.theme", name);
            window.localStorage.setItem("uggla.wallpaper", picture);
            window.localStorage.setItem("uggla.glass-strength", "1");
          },
          [theme, wallpaper] as const,
        );
        await openApp(page);
        const html = page.locator("html");
        await expect(page.getByRole("textbox", { name: /message input/i })).toBeVisible();
        await expect(html).toHaveAttribute("data-theme", theme);
        await expect(html).toHaveAttribute("data-wallpaper", wallpaper);
        expect(await html.evaluate((el) => el.style.getPropertyValue("--glass-strength"))).toBe(
          "1",
        );
        await waitForMotionToSettle(page);
        await runAxeAudit(page, `${theme} chat over ${wallpaper}`);

        await page.goto("/settings");
        await expect(page.getByRole("slider", { name: "Glass strength" })).toHaveValue("100");
        await waitForMotionToSettle(page);
        await runAxeAudit(page, `${theme} settings over ${wallpaper}`);
      });
    }
  }

  test("Glass lens shows only where the browser can draw it, and reduced motion turns it off", async ({
    page,
    browserName,
    isMobile,
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "glass-light");
    });
    await openApp(page);
    await page.goto("/settings");
    await expect(page.getByRole("switch", { name: "Glass menus" })).toBeVisible();
    const toggle = page.getByRole("switch", { name: "Glass lens" });
    if (browserName !== "chromium") {
      // WebKit and Gecko drop an SVG filter in backdrop-filter, so the setting is not offered.
      await expect(toggle).toHaveCount(0);
      return;
    }
    await expect(toggle).not.toBeChecked();
    const nav = page.getByTestId("app-nav");
    await expect(nav).not.toHaveAttribute("data-glass-lens");
    await toggle.click();
    await expect(toggle).toBeChecked();
    await expect
      .poll(() => page.evaluate(() => window.localStorage.getItem("uggla.glass-lens")))
      .toBe("on");
    if (!isMobile) {
      await expect(nav).toHaveAttribute("data-glass-lens", "active");
      expect(await nav.evaluate((el) => getComputedStyle(el).backdropFilter)).toContain("blur(");
      await runAxeAudit(page, "settings with the glass lens");
    }

    await page.emulateMedia({ reducedMotion: "reduce" });
    await expect(toggle).toBeDisabled();
    await expect(toggle).not.toBeChecked();
    await expect(nav).not.toHaveAttribute("data-glass-lens");
  });
});
