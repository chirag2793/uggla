import fs from "node:fs";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { WALLPAPER_IDS } from "../src/tokens/wallpapers.ts";
import { assertNoHorizontalOverflow, openApp, resetE2eServer, runAxeAudit } from "./helpers.ts";

/**
 * Review screenshots of the main screens in every theme, for pull requests that change how the
 * app looks. Off unless `UGGLA_SCREENSHOTS` names a folder to write into, so the normal E2E run
 * stays fast. `UGGLA_SCREENSHOTS_LOGIN=1` takes the sign-in page instead; that needs a build with
 * `VITE_LOGIN_ENABLED=1` and a server started with `E2E_REQUIRE_LOGIN=1`.
 */
const OUT_DIR = process.env["UGGLA_SCREENSHOTS"];
const LOGIN_ONLY = process.env["UGGLA_SCREENSHOTS_LOGIN"] === "1";
/** The classic themes are taken once, to show they are unchanged; glass over two wallpapers. */
const SHOTS = [
  { theme: "light" },
  { theme: "dark" },
  { theme: "high-contrast" },
  ...(["glass-light", "glass-dark"] as const).flatMap((theme) =>
    (["arctic", "orchid"] as const).map((wallpaper) => ({ theme, wallpaper })),
  ),
] as const satisfies readonly { theme: string; wallpaper?: string }[];

async function useLook(page: Page, theme: string, wallpaper?: string): Promise<void> {
  await page.addInitScript(
    ([name, picture]) => {
      window.localStorage.setItem("uggla.theme", name);
      if (picture !== "") {
        window.localStorage.setItem("uggla.wallpaper", picture);
      }
    },
    [theme, wallpaper ?? ""] as const,
  );
}

async function capture(page: Page, name: string): Promise<void> {
  if (OUT_DIR === undefined) {
    return;
  }
  fs.mkdirSync(OUT_DIR, { recursive: true });
  // Let fonts settle and the theme fade (350 ms) finish before the picture.
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(OUT_DIR, `${name}.png`) });
}

test.describe("Review screenshots", () => {
  test.skip(OUT_DIR === undefined, "Set UGGLA_SCREENSHOTS to a folder to take them.");

  test.beforeEach(async ({ page, request }) => {
    await resetE2eServer(request);
    await page.setViewportSize({ width: 1440, height: 900 });
  });

  for (const shot of SHOTS) {
    const wallpaper = "wallpaper" in shot ? shot.wallpaper : undefined;
    const name = wallpaper === undefined ? shot.theme : `${shot.theme}-${wallpaper}`;
    test(`${name}: ${LOGIN_ONLY ? "sign-in" : "chat and settings"}`, async ({ page }) => {
      await useLook(page, shot.theme, wallpaper);
      if (LOGIN_ONLY) {
        await page.goto("/");
        await expect(page.locator(".signin__submit").first()).toBeVisible();
        await expect(page.locator("html")).toHaveAttribute("data-theme", shot.theme);
        await capture(page, `login-${name}`);
        return;
      }
      await openApp(page);
      await expect(page.getByRole("textbox", { name: /message input/i })).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute("data-theme", shot.theme);
      await capture(page, `chat-${name}`);
      await page.goto("/settings");
      await expect(page.getByTestId("app-nav")).toBeVisible();
      await capture(page, `settings-${name}`);
    });
  }

  // The sign-in page is only reachable in the build with sign-in switched on, which is this job.
  // Every wallpaper, both glass themes, at the clearest glass, the worst case for contrast.
  for (const theme of ["glass-light", "glass-dark"] as const) {
    for (const wallpaper of WALLPAPER_IDS) {
      test(`${theme} over ${wallpaper} at the clearest glass: sign-in passes axe`, async ({
        page,
      }) => {
        test.skip(!LOGIN_ONLY, "Needs the build with sign-in switched on.");
        await page.emulateMedia({ reducedMotion: "reduce" });
        await useLook(page, theme, wallpaper);
        await page.addInitScript(() => {
          window.localStorage.setItem("uggla.glass-strength", "1");
        });
        await page.goto("/");
        await expect(page.locator(".signin__submit").first()).toBeVisible();
        await expect(page.locator("html")).toHaveAttribute("data-wallpaper", wallpaper);
        await page.evaluate(() => document.fonts.ready);
        await runAxeAudit(page, `${theme} sign-in over ${wallpaper}`);
        await page.setViewportSize({ width: 360, height: 780 });
        await expect(page.locator(".signin__submit").first()).toBeVisible();
        await assertNoHorizontalOverflow(page);
        await runAxeAudit(page, `${theme} sign-in on a phone over ${wallpaper}`);
      });
    }
  }

  /*
   * Frame times while a long chat scrolls, with the glass lens off and on, for the pull request.
   * Nothing is asserted about the numbers: CI machines draw without a graphics card, so they show
   * the lens's relative cost, not what a person's computer will do.
   */
  test("glass lens frame times on a long chat", async ({ page, browserName }) => {
    test.skip(LOGIN_ONLY || browserName !== "chromium", "Chromium draws the lens; chat build.");
    test.setTimeout(120_000);
    const total = 1500;
    await page.route("**/v1/sessions/*/messages*", async (route) => {
      if (route.request().method() !== "GET") {
        await route.fallback();
        return;
      }
      const url = new URL(route.request().url());
      const after = Number(url.searchParams.get("after_seq") ?? 0);
      // The chat asks without a limit and gets the whole history, as the server sends it.
      const limit = Number(url.searchParams.get("limit") ?? total);
      const messages = Array.from({ length: total }, (_, index) => ({
        id: `00000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
        seq: index + 1,
        role: index % 2 === 0 ? "user" : "assistant",
        content: `Message ${String(index + 1)}. ${"A line of ordinary chat text to fill the row. ".repeat(4)}`,
        tainted: false,
      }));
      await route.fulfill({
        json: messages.filter((m) => m.seq > after).slice(0, limit),
      });
    });

    const results: Record<string, unknown>[] = [];
    for (const lens of ["off", "on"] as const) {
      await page.addInitScript(
        ([value]) => {
          window.localStorage.setItem("uggla.theme", "glass-light");
          window.localStorage.setItem("uggla.glass-lens", value);
        },
        [lens] as const,
      );
      await openApp(page);
      const timeline = page.getByRole("log", { name: /chat timeline/i });
      await expect(timeline).toHaveAttribute("data-total-count", String(total));
      await page
        .getByRole("button", { name: /earlier messages/i })
        .first()
        .click();
      const nav = page.getByTestId("app-nav");
      if (lens === "on") {
        await expect(nav).toHaveAttribute("data-glass-lens", "active");
      } else {
        await expect(nav).not.toHaveAttribute("data-glass-lens");
      }
      for (const run of [1, 2]) {
        const frames = await timeline.evaluate(async (log) => {
          log.scrollTop = log.scrollHeight;
          const gaps: number[] = [];
          await new Promise<void>((resolve) => {
            let last = performance.now();
            let count = 0;
            const step = (now: number): void => {
              gaps.push(now - last);
              last = now;
              log.scrollTop -= 40;
              count += 1;
              if (count < 300) {
                requestAnimationFrame(step);
              } else {
                resolve();
              }
            };
            requestAnimationFrame(step);
          });
          gaps.shift();
          gaps.sort((a, b) => a - b);
          const at = (q: number): number =>
            Math.round((gaps[Math.min(gaps.length - 1, Math.floor(q * gaps.length))] ?? 0) * 10) /
            10;
          return {
            frames: gaps.length,
            medianMs: at(0.5),
            p95Ms: at(0.95),
            over20Ms: gaps.filter((gap) => gap > 20).length,
          };
        });
        results.push({ lens, run, ...frames });
      }
    }
    console.log(`glass lens frame times: ${JSON.stringify(results)}`);
    if (OUT_DIR !== undefined) {
      fs.mkdirSync(OUT_DIR, { recursive: true });
      fs.writeFileSync(path.join(OUT_DIR, "lens-frames.json"), JSON.stringify(results, null, 2));
    }
  });
});
