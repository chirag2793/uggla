import { expect, test, type Page } from "@playwright/test";
import { getSecurityHeaders, validateUrlHasNoTokens } from "../src/security/csp.ts";
import { assertStorageClean } from "../src/security/canary.ts";
import { loginAsLocalOwner, openAccountMenu, openApp, resetE2eServer } from "./helpers.ts";

/** The account page, behind the name at the top of the account menu. */
async function openAccountPage(page: Page): Promise<void> {
  await (await openAccountMenu(page)).getByTestId("nav-auth").click();
}

test.describe("US1: Authentication & Session Security (T005)", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("serves strict CSP and security headers from csp.json on app and API responses", async ({
    page,
  }) => {
    const response = await page.goto("/");
    expect(response).not.toBeNull();
    if (response === null) {
      return;
    }

    const expected = getSecurityHeaders("web");
    const headers = response.headers();
    expect(headers["content-security-policy"]).toBe(expected["Content-Security-Policy"]);
    expect(headers["x-content-type-options"]).toBe(expected["X-Content-Type-Options"]);
    expect(headers["referrer-policy"]).toBe(expected["Referrer-Policy"]);
    expect(headers["x-frame-options"]).toBe(expected["X-Frame-Options"]);
    expect(headers["cross-origin-opener-policy"]).toBe(expected["Cross-Origin-Opener-Policy"]);
    expect(headers["permissions-policy"]).toBe(expected["Permissions-Policy"]);
  });

  // Login is switched off during testing (T054); restore these with `LOGIN_ENABLED`.
  test("opens straight into chat with no login page", async ({ page }) => {
    await openApp(page);
    await expect(page.getByRole("textbox", { name: /message input/i })).toBeVisible();
    await expect(page.getByLabel("Install token")).toHaveCount(0);
    await expect(page.getByRole("button", { name: /log out/i })).toHaveCount(0);
  });

  test.skip("hosted session (seeded through the mock IdP) sets an HttpOnly cookie and shows device-bound session", async ({
    page,
    context,
  }) => {
    await openApp(page);
    await openAccountPage(page);

    await expect(page.getByText(/device-bound session active/i)).toBeVisible();
    await expect(page.getByText(/role:\s*owner/i)).toBeVisible();

    // Verify session cookie is HttpOnly and inaccessible to document.cookie.
    const cookies = await context.cookies();
    const sessionCookie = cookies.find((c) => c.name === "uggla_session");
    expect(sessionCookie).toBeDefined();
    expect(sessionCookie?.httpOnly).toBe(true);
    expect(sessionCookie?.sameSite).toBe("Lax");

    const docCookie = await page.evaluate(() => document.cookie);
    expect(docCookie).not.toContain("uggla_session");

    // Verify no tokens in URL or browser storage.
    expect(validateUrlHasNoTokens(page.url())).toBe(true);
    const storageSnapshot = await page.evaluate(() => ({
      local: Object.entries(window.localStorage),
      session: Object.entries(window.sessionStorage),
    }));
    expect(storageSnapshot.local.some(([k]) => /token|session|secret/i.test(k))).toBe(false);
    expect(storageSnapshot.session.some(([k]) => /token|session|secret/i.test(k))).toBe(false);
    assertStorageClean({ localStorage: null, sessionStorage: null });
  });

  test.skip("local owner login succeeds with install token and rejects invalid token", async ({
    page,
    request,
  }) => {
    const seeded = await resetE2eServer(request, { edition: "local" });

    await page.goto("/");
    const tokenInput = page.getByLabel("Install token");
    await tokenInput.fill("wrong-install-token");
    await page.getByRole("button", { name: "Sign in", exact: true }).click();

    await expect(page.getByRole("alert")).toBeVisible();
    await expect(
      page.getByRole("navigation", { name: /primary|main navigation/i }),
    ).not.toBeVisible();

    await loginAsLocalOwner(page, seeded.localInstallToken);
    await openAccountPage(page);
    await expect(page.getByText(/device-bound session active/i)).toBeVisible();
  });

  test.skip("sign-out revokes BFF session cookie and blocks subsequent protected API requests", async ({
    page,
    context,
  }) => {
    await openApp(page);

    const signOutBtn = page.getByRole("button", { name: /log out/i });
    await expect(signOutBtn).toBeVisible();
    await signOutBtn.click();

    await expect(page.getByLabel("Install token")).toBeVisible();
    await expect(page.getByRole("button", { name: /sso/i })).toHaveCount(0);

    const cookies = await context.cookies();
    const activeCookie = cookies.find((c) => c.name === "uggla_session" && c.value.length > 0);
    expect(activeCookie).toBeUndefined();

    const apiResp = await page.request.get("/v1/bots");
    expect(apiResp.status()).toBe(401);
  });

  test.skip("session expiry mid-use surfaces expiry banner and allows seamless re-authentication", async ({
    page,
    request,
  }) => {
    const seeded = await resetE2eServer(request);
    await openApp(page);
    await expect(page.getByRole("textbox", { name: /message input/i })).toBeEnabled();

    // Expire the active session server-side while user is signed in.
    const expireResp = await page.request.post("/test/expire-session");
    expect(expireResp.ok()).toBe(true);

    // The background approvals poll hits a protected API (401) with no user action.
    await expect(page.getByTestId("session-expired-banner").first()).toBeVisible({
      timeout: 15_000,
    });
    await expect(
      page.getByText(/your session has expired\. please sign in again\./i).first(),
    ).toBeVisible();

    // Re-authenticate as local owner and confirm the app becomes usable again.
    await page.getByLabel("Install token").fill(seeded.localInstallToken);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();

    await expect(page.getByTestId("app-nav")).toBeVisible();
  });
});
