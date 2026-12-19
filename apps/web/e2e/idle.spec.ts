import { expect, test } from "@playwright/test";
import { openApp, resetE2eServer } from "./helpers.ts";

/**
 * An idle page must not keep the compositor busy. The wallpaper drift is a transform that never
 * ends; the browser re-blurs every frosted pane over it on every frame. It is opt-in now.
 */
test.describe("Idle glass", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const drift of [null, "on"] as const) {
    test(`glass light with the wallpaper drift ${drift === null ? "unset" : "on"}`, async ({
      page,
    }) => {
      await page.addInitScript((value) => {
        window.localStorage.setItem("uggla.theme", "glass-light");
        if (value !== null) {
          window.localStorage.setItem("uggla.wallpaper-drift", value);
        }
      }, drift);
      await page.setViewportSize({ width: 1440, height: 900 });
      await openApp(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", "glass-light");
      await expect(page.locator("html")).toHaveAttribute(
        "data-wallpaper-drift",
        drift === null ? "off" : "on",
      );
      await page.evaluate(() => document.fonts.ready);

      // The drift runs only at the high quality tier; a device the app rates lower (such as the
      // phone profile) keeps the wallpaper still even with the switch on.
      const quality = await page.locator("html").getAttribute("data-lg-quality");
      const drifts = drift !== null && quality === "high";

      const animationName = await page.evaluate(
        () => getComputedStyle(document.body, "::before").animationName,
      );
      expect(animationName).toBe(drifts ? "orc-wallpaper-drift" : "none");

      // No animation of the page's own is still running on the fixed wallpaper layer.
      const running = await page.evaluate(() =>
        document
          .getAnimations()
          .filter((a) => a.playState === "running")
          .map((a) => (a as CSSAnimation).animationName),
      );
      expect(running.includes("orc-wallpaper-drift")).toBe(drifts);
    });
  }
});
