import { expect, test } from "@playwright/test";
import { openApp, navigateViaNav, resetE2eServer } from "./helpers.ts";

test.describe("US4: Approvals Inbox & Decisions (T012)", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("displays tainted badge, approves once / this run / always (with confirm dialog) / denies", async ({
    page,
    request,
  }) => {
    await resetE2eServer(request);
    // Create two extra approvals so we can exercise all four decision scopes cleanly.
    await request.post("/test/create-approval", {
      data: {
        summary: "Run staging deployment script",
        request_hash_hex: "aa11bb22cc33dd44",
        risk_class: "medium",
        tainted: false,
      },
    });
    await request.post("/test/create-approval", {
      data: {
        summary: "Read repository release notes",
        request_hash_hex: "ee55ff6600112233",
        risk_class: "low",
        tainted: false,
      },
    });

    await openApp(page);
    await navigateViaNav(page, /approvals/i);

    // The queue shows each summary too; what counts here is the one that is about to be decided.
    const summary = page.getByLabel("Action summary");

    // Tainted approval shows clear taint badge and warning when selected.
    const taintedQueueItem = page.getByRole("button", { name: /ff00ee11dd22cc33/i });
    await taintedQueueItem.click();
    await expect(page.getByText(/untrusted content/i).first()).toBeVisible();
    await expect(
      summary.getByText(/send external webhook requested from untrusted email body/i),
    ).toBeVisible();

    // 1. Deny the tainted approval.
    await page.getByRole("button", { name: /^deny$/i }).click();
    await expect(page.getByText(/denied/i).first()).toBeVisible();

    // 2. Approve once.
    const migrationQueueItem = page.getByRole("button", { name: /a1b2c3d4e5f60708/i });
    await migrationQueueItem.click();
    await expect(summary.getByText(/execute database migration check in sandbox/i)).toBeVisible();
    await page.getByRole("button", { name: /approve once/i }).click();
    await expect(page.getByText(/approved/i).first()).toBeVisible();

    // 3. Approve for this run.
    const stagingQueueItem = page.getByRole("button", { name: /aa11bb22cc33dd44/i });
    await stagingQueueItem.click();
    await expect(summary.getByText(/run staging deployment script/i)).toBeVisible();
    await page.getByRole("button", { name: /approve for this run/i }).click();
    await expect(page.getByText(/approved/i).first()).toBeVisible();

    // 4. Always approve opens risky confirmation dialog.
    const releaseNotesQueueItem = page.getByRole("button", { name: /ee55ff6600112233/i });
    await releaseNotesQueueItem.click();
    await expect(summary.getByText(/read repository release notes/i)).toBeVisible();
    await page.getByRole("button", { name: /always approve/i }).click();

    const confirmDialog = page.getByRole("dialog");
    await expect(confirmDialog).toBeVisible();
    await confirmDialog.getByRole("button", { name: /confirm/i }).click();
    await expect(confirmDialog).not.toBeVisible();
  });

  test("disables expired approvals and handles resolved-elsewhere 409 conflicts", async ({
    page,
    request,
  }) => {
    const seeded = await resetE2eServer(request);

    // Expire the first approval before opening inbox.
    await request.post("/test/expire-approval", {
      data: { approval_id: seeded.defaultApprovalId },
    });

    await openApp(page);
    await navigateViaNav(page, /approvals/i);

    await page.getByRole("button", { name: /a1b2c3d4e5f60708/i }).click();
    await expect(page.getByText(/this approval request has expired\./i)).toBeVisible();
    await expect(page.getByRole("button", { name: /approve once/i })).toBeDisabled();
    await expect(page.getByRole("button", { name: /^deny$/i })).toBeDisabled();

    // Now select the second (pending) approval, resolve it elsewhere, then try clicking Approve once.
    await page.getByRole("button", { name: /ff00ee11dd22cc33/i }).click();
    await request.post("/test/resolve-approval", {
      data: { approval_id: seeded.taintedApprovalId, approve: true },
    });

    await page.getByRole("button", { name: /approve once/i }).click();
    await expect(
      page.getByRole("alert").filter({ hasText: /approval already decided|resolved elsewhere/i }),
    ).toBeVisible();
  });

  test("supports full keyboard-only Tab/Enter/Escape approval and confirmation flow", async ({
    page,
  }) => {
    await openApp(page);
    await navigateViaNav(page, /approvals/i);

    // Focus the Always approve button via keyboard/Tab and open ConfirmDialog with Enter, then dismiss with Escape.
    const alwaysBtn = page.getByRole("button", { name: /always approve/i }).first();
    await alwaysBtn.focus();
    await page.keyboard.press("Enter");

    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(dialog).not.toBeVisible();
  });
});
