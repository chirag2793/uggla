import { expect, test } from "@playwright/test";
import { openApp, resetE2eServer, runAxeAudit, waitForMotionToSettle } from "./helpers.ts";

test.describe("Harness selector in Settings", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("signs in to Antigravity, offers no Claude sign-in, and passes axe", async ({ page }) => {
    await openApp(page);
    await page.goto("/settings?section=models");
    const selector = page.getByTestId("harness-selector");
    await expect(selector).toBeVisible();
    await expect(selector.getByText("Antigravity")).toBeVisible();
    await expect(selector.getByText("Claude Code")).toBeVisible();
    await expect(selector.getByText("Needs ANTHROPIC_API_KEY")).toBeVisible();

    await waitForMotionToSettle(page);
    await runAxeAudit(page, "settings-harness");

    // Only Antigravity has a Sign in button: Claude Code runs with an API key only.
    const signInBtn = selector.getByRole("button", { name: "Sign in" });
    await expect(signInBtn).toHaveCount(1);
    await signInBtn.click();
    await expect(selector.getByText("Signed in (Google AI Pro · Trial).")).toBeVisible();
  });
});
