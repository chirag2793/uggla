import { expect, test, type Page } from "@playwright/test";
import { navigateViaNav, openApp, resetE2eServer } from "./helpers.ts";

/**
 * Forced colours and reduced transparency make the system (or the person) draw the surfaces, so
 * no blur may survive on any element, pseudo-elements included: `*` does not match ::before or
 * ::after, and a pseudo-element inside :is() is dropped, so both need to be spelled out.
 */
async function blurred(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    for (const el of document.querySelectorAll("*")) {
      for (const pseudo of [null, "::before", "::after"] as const) {
        const style = getComputedStyle(el, pseudo);
        if (style.backdropFilter !== "none" && style.backdropFilter !== "") {
          const name = `${el.tagName.toLowerCase()}.${el.getAttribute("class")?.split(" ")[0] ?? ""}`;
          out.push(`${name}${pseudo ?? ""}: ${style.backdropFilter}`);
        }
      }
    }
    return out;
  });
}

test.describe("Glass in accessibility modes", () => {
  test.beforeEach(async ({ request, page }) => {
    await resetE2eServer(request);
    await page.addInitScript(() => {
      window.localStorage.setItem("uggla.theme", "glass-light");
      // A collapsed sidebar draws its tooltips as ::after pseudo-elements with a blur.
      window.localStorage.setItem("uggla.nav-collapsed", "1");
    });
    await page.setViewportSize({ width: 1440, height: 900 });
  });

  test("glass blurs panes normally (a pseudo-element among them, so the checks below are not vacuous)", async ({
    page,
  }) => {
    await openApp(page);
    await expect(page.locator("html")).toHaveAttribute("data-theme", "glass-light");
    const found = await blurred(page);
    expect(found.some((line) => line.includes("::after"))).toBe(true);
  });

  test("forced colours: nothing is blurred, pseudo-elements included", async ({ page }) => {
    await page.emulateMedia({ forcedColors: "active" });
    await openApp(page);
    await navigateViaNav(page, /^settings$/i);
    expect(await blurred(page)).toEqual([]);
  });

  test("reduced transparency (Glassy UI's switch): nothing is blurred, pseudo-elements included", async ({
    page,
  }) => {
    await openApp(page);
    await page.evaluate(() => {
      document.documentElement.setAttribute("data-ug-reduce-transparency", "1");
    });
    expect(await blurred(page)).toEqual([]);
  });
});
