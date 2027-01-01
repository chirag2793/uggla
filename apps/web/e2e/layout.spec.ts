import { expect, test, type Locator } from "@playwright/test";
import { openApp, openSidebar, resetE2eServer, runAxeAudit } from "./helpers.ts";

/** True when a click in the middle of the element would reach it, not something drawn over it. */
function onTop(target: Locator): Promise<boolean> {
  return target.evaluate((el) => {
    const box = el.getBoundingClientRect();
    return el.contains(
      document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2),
    );
  });
}

test.describe("Layout", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("a bot's Settings button is beside Delete, not under it", async ({ page }) => {
    await openApp(page);
    await openSidebar(page);
    const settings = page.locator(".side-bot__settings").first();
    // Both take the time's place while the pointer is on the row.
    await page.locator(".side-bot").first().hover();
    await expect(settings).toBeVisible();
    await expect.poll(() => onTop(settings)).toBe(true);
  });

  test("account controls open upward and close on Escape or outside click", async ({ page }) => {
    await openApp(page);
    await openSidebar(page);
    const trigger = page.getByTestId("app-account-trigger");
    const menu = page.getByTestId("app-account-menu");
    await expect(trigger).toBeVisible();
    await trigger.click();
    await expect(menu).toBeVisible();
    const triggerBox = await trigger.boundingBox();
    const menuBox = await menu.boundingBox();
    expect(triggerBox).not.toBeNull();
    expect(menuBox).not.toBeNull();
    expect((menuBox?.y ?? Infinity) + (menuBox?.height ?? 0)).toBeLessThanOrEqual(
      triggerBox?.y ?? 0,
    );

    await page.getByRole("switch", { name: "Dark theme" }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "glass-dark");
    await expect(menu).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(menu).toBeHidden();
    await trigger.click();
    const viewport = page.viewportSize();
    await page.mouse.click((viewport?.width ?? 1440) - 8, 100);
    await expect(menu).toBeHidden();
  });

  test("a group keeps its row on a short window", async ({ page, isMobile }) => {
    test.skip(isMobile, "The sidebar is a drawer on a phone.");
    await page.route("**/v1/groups", async (route) => {
      const bot = { id: "b1", name: "Scout" };
      await route.fulfill({
        json: [{ id: "g1", name: "Launch Team", session_id: "s1", lead: bot, members: [bot] }],
      });
    });
    await page.setViewportSize({ width: 1440, height: 600 });
    await openApp(page);
    const remove = page.getByRole("button", { name: "Delete group Launch Team" });
    await page.locator(".side-bot", { hasText: "Launch Team" }).hover();
    await expect.poll(() => onTop(remove)).toBe(true);
  });

  test("high contrast draws light text on black", async ({ page }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "high-contrast");
    });
    await openApp(page);
    await expect(page.locator("body")).toHaveCSS("background-color", "rgb(0, 0, 0)");
    await expect(page.locator("body")).toHaveCSS("color", "rgb(255, 255, 255)");
    await page.waitForTimeout(800);
    await runAxeAudit(page, "high-contrast chat");
  });

  test("on a phone the menu opens over the page", async ({ page, isMobile }) => {
    test.skip(!isMobile, "Only a phone has the drawer.");
    await openApp(page);
    const main = page.locator(".app-main");
    const before = await main.boundingBox();
    await openSidebar(page);
    await expect(page.locator(".app-nav__menu")).toBeVisible();
    expect((await main.boundingBox())?.y).toBe(before?.y);
    await expect(page.getByRole("button", { name: "New chat" })).toBeVisible();
    // The page behind it takes no clicks or focus, and a tap on it closes the menu.
    await expect(main).toHaveAttribute("inert", "");
    await page
      .getByRole("button", { name: /close navigation menu/i })
      .click({ position: { x: 340, y: 400 } });
    await expect(page.locator(".app-nav__menu")).toBeHidden();
  });

  test("on a phone Show computer brings the computer into view", async ({ page, isMobile }) => {
    test.skip(!isMobile, "A wide window shows it beside the chat.");
    await openApp(page);
    await page.getByRole("button", { name: "Show computer" }).click();
    await expect(page.locator(".chat-computer")).toBeInViewport();
  });
});

test.describe("Sidebar, tooltips and pages", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const height of [700, 900]) {
    test(`the footer stays on a ${String(height)}px window with threads and a group`, async ({
      page,
      isMobile,
    }) => {
      test.skip(isMobile, "The sidebar is a drawer on a phone.");
      await page.route("**/v1/groups", async (route) => {
        const bot = { id: "b1", name: "Scout" };
        await route.fulfill({
          json: [{ id: "g1", name: "Launch Team", session_id: "s1", lead: bot, members: [bot] }],
        });
      });
      await page.route("**/v1/bots/*/sessions", async (route) => {
        const list = (await (await route.fetch()).json()) as Array<Record<string, unknown>>;
        await route.fulfill({
          json: [1, 2, 3, 4].map((n) => ({
            ...list[0],
            id: `t${String(n)}`,
            title: `Thread ${String(n)}`,
          })),
        });
      });
      await page.setViewportSize({ width: 1440, height });
      await openApp(page);
      const remove = page.getByRole("button", { name: "Delete group Launch Team" });
      await page.locator(".side-bot", { hasText: "Launch Team" }).hover();
      await expect.poll(() => onTop(remove)).toBe(true);
      await expect(page.locator(".app-nav__footer")).toBeInViewport({ ratio: 1 });
      // Nothing to scroll: the menu as a whole fits, and its lists scroll inside it.
      const overflow = await page
        .locator(".app-nav__menu")
        .evaluate((el) => el.scrollHeight - el.clientHeight);
      expect(overflow).toBeLessThanOrEqual(0);
    });
  }

  test("an icon button's tooltip shows on focus and closes on Escape", async ({
    page,
    isMobile,
  }) => {
    test.skip(isMobile, "A phone has no keyboard focus or hover.");
    await openApp(page);
    await page.getByRole("button", { name: "Search conversations" }).focus();
    await page.keyboard.press("Tab");
    const tip = page.getByRole("tooltip");
    await expect(tip).toHaveText("New chat");
    await page.keyboard.press("Escape");
    await expect(tip).toHaveCount(0);
  });

  for (const theme of ["glass-light", "glass-dark", "high-contrast"]) {
    test(`a tooltip can be read in the ${theme} theme`, async ({ page, isMobile }) => {
      test.skip(isMobile, "A phone has no hover.");
      await page.addInitScript((t) => {
        window.localStorage.setItem("uggla.theme", t);
      }, theme);
      await openApp(page);
      await page.getByRole("button", { name: "Show computer" }).hover();
      const tip = page.locator(".ui-tooltip-content");
      await expect(tip).toBeVisible();
      await page.waitForTimeout(400);
      // Not axe: with a tooltip open it crashes Firefox's page. The old bug was text the colour
      // of its own box, so measure that. Glass panes are see-through; they only need to differ.
      const ratio = await tip.evaluate((el) => {
        const channels = (css: string): number[] =>
          (css.match(/[\d.]+/g) ?? []).slice(0, 3).map(Number);
        const luminance = (css: string): number => {
          const [r = 0, g = 0, b = 0] = channels(css).map((v) => {
            const c = v / 255;
            return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
          });
          return 0.2126 * r + 0.7152 * g + 0.0722 * b;
        };
        const style = getComputedStyle(el);
        const [a, b] = [luminance(style.color), luminance(style.backgroundColor)];
        return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      });
      expect(ratio).toBeGreaterThan(theme.startsWith("glass") ? 1.01 : 4.5);
    });
  }

  for (const path of ["/files", "/memory", "/skills"]) {
    test(`${path} has one main landmark`, async ({ page }) => {
      await openApp(page);
      await page.goto(path);
      await expect(page.locator("#main-content .work-page")).toBeVisible();
      await expect(page.locator("main")).toHaveCount(1);
    });
  }

  test("a thread under a bot can be deleted and stays gone", async ({ page, isMobile }) => {
    await openApp(page);
    const bots = (await (await page.request.get("/v1/bots")).json()) as Array<{ id: string }>;
    const made = await page.request.post(`/v1/bots/${bots[0]?.id ?? ""}/sessions`, {
      data: { title: "Side thread" },
    });
    expect(made.ok()).toBe(true);
    await page.reload();
    await openSidebar(page);
    const remove = page.getByRole("button", { name: "Delete chat Side thread" });
    await expect(remove).toBeVisible();
    if (!isMobile) {
      await page.locator(".side-bot", { hasText: "Side thread" }).last().hover();
      await remove.hover();
      await expect(page.getByRole("tooltip")).toHaveText("Delete chat Side thread");
    }
    await remove.click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete chat" }).click();
    await expect(remove).toHaveCount(0);
    await page.reload();
    await openSidebar(page);
    await expect(page.getByText("Side thread")).toHaveCount(0);
  });

  test("a routine can be deleted", async ({ page }) => {
    await openApp(page);
    await page.goto("/routines");
    const remove = page.getByRole("button", { name: /^Delete routine / }).first();
    const name = (await remove.getAttribute("aria-label"))?.replace("Delete routine ", "") ?? "";
    await remove.click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete routine" }).click();
    await expect(page.getByRole("heading", { name })).toHaveCount(0);
    await page.reload();
    await expect(page.getByRole("heading", { name: "Routines" }).first()).toBeVisible();
    await expect(page.getByRole("heading", { name })).toHaveCount(0);
  });
});
