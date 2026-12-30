import { expect, test, type Page } from "@playwright/test";
import { openApp, resetE2eServer } from "./helpers.ts";

/** The names of the CSS animations that have started since the reply was asked for. */
async function animationsSeen(page: Page): Promise<readonly string[]> {
  return page.evaluate(() => [
    ...(window as unknown as { seenAnimations: Set<string> }).seenAnimations,
  ]);
}

/** Asks for a reply that takes a few seconds and waits until it is written. */
async function watchReply(page: Page): Promise<void> {
  await openApp(page);
  // Recorded from the browser's own `animationstart` events, and by asking which animations exist
  // after every change to the page. Sampling frames would miss a short one, and so do the events
  // alone: they are sent with a frame, and WebKit without a GPU can go seconds without drawing one
  // over the glass, so the card's glow has come and gone before its event is due.
  await page.evaluate(() => {
    const seen = new Set<string>();
    Object.assign(window, { seenAnimations: seen });
    document.addEventListener(
      "animationstart",
      (event) => {
        seen.add(event.animationName);
      },
      true,
    );
    new MutationObserver(() => {
      for (const animation of document.getAnimations()) {
        if (animation instanceof CSSAnimation) {
          seen.add(animation.animationName);
        }
      }
    }).observe(document.body, { attributes: true, childList: true, subtree: true });
  });
  const box = page.getByRole("textbox", { name: /message input/i });
  await box.fill("please inspect the workspace, unhurried");
  await box.press("Enter");
  await expect(page.getByText("Here is your streamed reply.")).toBeVisible();
}

const MOTION = ["ug-card-glow", "ug-fresh-in", "ug-tick-pop", "ug-turn-settle"];

test.describe("Motion while a reply is written", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const theme of ["glass-light", "glass-dark"]) {
    test(`${theme}: the card glows, text fades in, the step ticks and the owl nods`, async ({
      page,
    }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await watchReply(page);
      await expect
        .poll(() => animationsSeen(page), { timeout: 10_000 })
        .toEqual(expect.arrayContaining(MOTION));
    });
  }

  /** The length of the newest reply as drawn, noted every frame while it is written. */
  async function lengthsWhileReplying(page: Page): Promise<readonly number[]> {
    await openApp(page);
    await page.evaluate(() => {
      const lengths: number[] = [];
      Object.assign(window, { replyLengths: lengths });
      const record = (): void => {
        const body = [...document.querySelectorAll(".turn--assistant .turn__body")].at(-1);
        const length = body?.textContent.length ?? 0;
        if (length > 0 && lengths.at(-1) !== length) {
          lengths.push(length);
        }
        requestAnimationFrame(record);
      };
      record();
    });
    const box = page.getByRole("textbox", { name: /message input/i });
    await box.fill("write a long streamed answer");
    await box.press("Enter");
    await expect(page.getByText("Finalizing output.")).toBeVisible();
    await page.waitForTimeout(500);
    return page.evaluate(() => (window as unknown as { replyLengths: number[] }).replyLengths);
  }

  for (const theme of ["glass-light", "glass-dark", "high-contrast"]) {
    test(`${theme}: the reply is drawn a little at a time, in order, and ends whole`, async ({
      page,
      browserName,
    }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      const lengths = await lengthsWhileReplying(page);
      // Only ever longer, never a jump back.
      expect([...lengths].sort((a, b) => a - b)).toEqual(lengths);
      const last = lengths.at(-1) ?? 0;
      expect(last).toBeGreaterThanOrEqual("Finalizing output.".length);
      // The server sends 7 pieces. Drawn as they arrive, the reply would grow in 7 steps; it
      // grows in more. (How many more depends on how fast the browser draws frames: Chromium
      // shows 10 or more, Firefox and WebKit on a busy CI runner as few as 8.)
      expect(lengths.length).toBeGreaterThan(browserName === "chromium" ? 9 : 7);
      await expect(page.locator(".turn--assistant .turn__body").last()).toContainText(
        "Finalizing output.",
      );
    });
  }

  test("nothing of it moves when the person asked for less motion", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await watchReply(page);
    await page.waitForTimeout(500);
    const seen = await animationsSeen(page);
    expect(seen.filter((name) => name.startsWith("ug-"))).toEqual([]);
  });
});
