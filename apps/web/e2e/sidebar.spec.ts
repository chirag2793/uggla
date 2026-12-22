import { expect, test } from "@playwright/test";
import { openAccountMenu, openApp } from "./helpers";

test("the pages in the account menu stay clickable on a short window", async ({
  page,
  isMobile,
}) => {
  test.skip(isMobile, "On a phone the sidebar is a menu that scrolls as a whole.");
  await page.setViewportSize({ width: 1280, height: 600 });
  await openApp(page);

  const nav = page.getByRole("navigation", { name: /primary|main navigation/i });
  // Conversations keep a usable share of the column instead of being squeezed out.
  await expect(
    nav.getByRole("list", { name: "Conversations" }).getByRole("listitem").first(),
  ).toBeInViewport({ ratio: 1 });
  const menu = await openAccountMenu(page);
  for (const name of [/^chat$/i, /^approvals/i]) {
    // A trial click fails when something else is drawn over the link.
    await menu.getByRole("link", { name }).first().click({ trial: true, timeout: 5000 });
  }
});
