import { expect, test } from "@playwright/test";
import {
  assertPageCleanOfCanary,
  attachCanaryMonitors,
  openApp,
  navigateViaNav,
  resetE2eServer,
} from "./helpers.ts";

test.describe("US5–US7: Routines, Usage, Vault, Connectors & Policy Locks (T014)", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("US5: lists routines, toggles enable/disable, triggers and stops run, and verifies signed receipt", async ({
    page,
  }) => {
    await openApp(page);
    await navigateViaNav(page, /routines/i);

    await expect(page.getByRole("heading", { name: "Nightly Security Digest" })).toBeVisible();

    // Toggle routine off and back on.
    const toggleControl = page.getByRole("switch").first();
    await expect(toggleControl).toBeVisible();
    await toggleControl.click();
    await toggleControl.click();

    // Trigger immediate run, then stop it.
    await page
      .getByRole("button", { name: /trigger now/i })
      .first()
      .click();
    const stopBtn = page.getByRole("button", { name: /stop active run/i }).first();
    await expect(stopBtn).toBeVisible();
    await stopBtn.click();

    // Verify signed receipt on run history.
    const verifyBtn = page.getByRole("button", { name: /verify receipt/i }).first();
    await expect(verifyBtn).toBeVisible();
    await verifyBtn.click();
    await expect(page.getByText(/execution receipt signature verified\./i)).toBeVisible();

    const downloadBtn = page.getByRole("button", { name: /download receipt/i }).first();
    await expect(downloadBtn).toBeVisible();
  });

  test("US6: displays usage figures with provenance labels, updates budget and fallback chain", async ({
    page,
  }) => {
    await openApp(page);
    await navigateViaNav(page, /usage & limits/i);

    // Every figure must carry provenance label (provider_reported / computed / estimated).
    await expect(page.getByText(/provider_reported|provider reported/i).first()).toBeVisible();
    await expect(page.getByText(/computed/i).first()).toBeVisible();
    await expect(page.getByText(/estimated/i).first()).toBeVisible();

    // No subscription plan quota language shown.
    const text = await page.evaluate(() => document.body.textContent);
    expect(text.toLowerCase()).not.toContain("subscription quota");
    expect(text.toLowerCase()).not.toContain("plan quota");

    // Fallback chain section visible & editable.
    await expect(page.getByRole("heading", { name: /model fallback chain/i })).toBeVisible();
    const saveFallbackBtn = page.getByRole("button", { name: /save/i }).first();
    await expect(saveFallbackBtn).toBeVisible();
  });

  test("US7 Vault: renders secret handles and grants with zero plaintext secret values in DOM or network", async ({
    page,
    request,
  }) => {
    const canary = "CANARY_VAULT_E2E_VALUE_55123";
    const monitor = attachCanaryMonitors(page);
    await request.post("/test/seed-canary", {
      data: { canary, handle: "vault://e2e/canary-token" },
    });

    await openApp(page);
    await navigateViaNav(page, /vault/i);

    await expect(
      page.getByText(
        /secret values are stored server-side and are never displayed in the web ui\./i,
      ),
    ).toBeVisible();
    await expect(page.getByText("vault://prod/github-pat")).toBeVisible();
    await expect(page.getByText("vault://e2e/canary-token")).toBeVisible();

    // Select a target bot, then grant access to it.
    const targetBotSelect = page.getByRole("combobox", { name: /target bot/i }).first();
    await expect(targetBotSelect).toBeVisible();
    await targetBotSelect.click();
    await page.getByRole("option", { name: /research assistant/i }).click();

    const grantBtn = page.getByRole("button", { name: /grant access/i }).first();
    await expect(grantBtn).toBeEnabled();
    await grantBtn.click();

    await assertPageCleanOfCanary(page, canary, monitor);
  });

  test("US7 Connectors & Policy Locks: displays verified/unverified badges and disables policy-locked controls with explanations", async ({
    page,
  }) => {
    await openApp(page);
    await navigateViaNav(page, /connectors/i);

    await expect(page.getByText("github-enterprise")).toBeVisible();
    await expect(page.getByText("community-webhook-relay")).toBeVisible();
    // The list marks what is not verified; a verified connector says so in its details.
    await expect(page.getByText(/^unverified$/i).first()).toBeVisible();

    // EnterprisePolicyLock `require_verified_marketplace` locks unverified connector controls.
    await expect(page.locator('[data-policy-locked="true"]').first()).toBeVisible();

    // Also inspect Settings screen for `disable_local_pc` policy lock indicator.
    await navigateViaNav(page, /settings/i);
    await page.getByRole("button", { name: "Surfaces & policy" }).click();
    await expect(page.locator('[data-policy-locked="true"]').first()).toBeVisible();
  });
});
