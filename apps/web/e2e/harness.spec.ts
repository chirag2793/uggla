import { expect, test } from "@playwright/test";
import { openApp, resetE2eServer, runAxeAudit } from "./helpers.ts";

test.describe("Harness selector in Settings", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("renders Antigravity and Claude Code cards, switches active harness, and passes axe", async ({
    page,
  }) => {
    await openApp(page);
    await page.goto("/settings?section=models");
    const selector = page.getByTestId("harness-selector");
    await expect(selector).toBeVisible();
    await expect(selector.getByText("Antigravity")).toBeVisible();
    await expect(selector.getByText("Claude Code")).toBeVisible();
    await expect(selector.getByText("In use")).toBeVisible();

    await runAxeAudit(page, "settings-harness");

    const signInBtn = selector.getByRole("button", { name: "Sign in" });
    await expect(signInBtn).toBeVisible();
    await signInBtn.click();
    await expect(selector.getByText(/Sign-in flow started|Complete login/i)).toBeVisible();
  });
});
