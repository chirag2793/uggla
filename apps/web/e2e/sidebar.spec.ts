import { expect, test } from "@playwright/test";
import { openAccountMenu, openApp } from "./helpers";

test("the rail and the account menu stay clickable on a short window", async ({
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
  for (const name of ["Chats", "Approvals", "Work", "Library", "Knowledge"]) {
    const link = nav.getByRole("link", { name }).first();
    // Nothing to scroll, and a trial click fails when something else is drawn over the link.
    await expect(link).toBeInViewport({ ratio: 1 });
    await link.click({ trial: true, timeout: 5000 });
  }
  const menu = await openAccountMenu(page);
  await expect(menu).toBeInViewport({ ratio: 1 });
  await menu.getByRole("link", { name: "Settings" }).click({ trial: true, timeout: 5000 });
});
