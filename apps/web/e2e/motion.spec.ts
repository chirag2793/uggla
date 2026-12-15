import { expect, test, type Page } from "@playwright/test";
import { openApp, resetE2eServer } from "./helpers.ts";

/** The names of the CSS animations seen on the newest reply while it arrives. */
async function animationsWhileReplying(page: Page): Promise<readonly string[]> {
  await openApp(page);
  // Recorded in the page, frame by frame: a short reply is over before polling would see it.
  await page.evaluate(() => {
    const seen = new Set<string>();
    Object.assign(window, { seenAnimations: seen });
    const record = (): void => {
      for (const animation of document.getAnimations()) {
        const name = (animation as CSSAnimation).animationName;
        if (name) {
          seen.add(name);
        }
      }
      requestAnimationFrame(record);
    };
    record();
  });
  const box = page.getByRole("textbox", { name: /message input/i });
  await box.fill("please inspect the workspace");
  await box.press("Enter");
  await expect(page.getByText("Here is your streamed reply.")).toBeVisible();
  await page.waitForTimeout(500);
  return page.evaluate(() => [
    ...(window as unknown as { seenAnimations: Set<string> }).seenAnimations,
  ]);
}

const MOTION = ["ug-card-glow", "ug-fresh-in", "ug-tick-pop", "ug-turn-settle"];

test.describe("Motion while a reply is written", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const theme of ["light", "glass-dark"]) {
    test(`${theme}: the card glows, text fades in, the step ticks and the owl nods`, async ({
      page,
    }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      expect(await animationsWhileReplying(page)).toEqual(expect.arrayContaining(MOTION));
    });
  }

  test("nothing of it moves when the person asked for less motion", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const seen = await animationsWhileReplying(page);
    expect(seen.filter((name) => name.startsWith("ug-"))).toEqual([]);
  });
});
