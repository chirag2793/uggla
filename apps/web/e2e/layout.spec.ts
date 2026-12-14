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
    await expect(settings).toBeVisible();
    await expect.poll(() => onTop(settings)).toBe(true);
  });

  test("a group keeps its row on a short window", async ({ page, isMobile }) => {
    test.skip(isMobile, "The sidebar is a drop-down menu on a phone.");
    await page.route("**/v1/groups", async (route) => {
      const bot = { id: "b1", name: "Scout" };
      await route.fulfill({
        json: [{ id: "g1", name: "Launch Team", session_id: "s1", lead: bot, members: [bot] }],
      });
    });
    await page.setViewportSize({ width: 1440, height: 600 });
    await openApp(page);
    const remove = page.getByRole("button", { name: "Delete group Launch Team" });
    await remove.scrollIntoViewIfNeeded();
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
    test.skip(!isMobile, "Only a phone has the drop-down menu.");
    await openApp(page);
    const main = page.locator(".app-main");
    const before = await main.boundingBox();
    await openSidebar(page);
    await expect(page.locator(".app-nav__menu")).toBeVisible();
    expect((await main.boundingBox())?.y).toBe(before?.y);
  });

  test("on a phone Show computer brings the computer into view", async ({ page, isMobile }) => {
    test.skip(!isMobile, "A wide window shows it beside the chat.");
    await openApp(page);
    await page.getByRole("button", { name: "Show computer" }).click();
    await expect(page.locator(".chat-computer")).toBeInViewport();
  });
});
