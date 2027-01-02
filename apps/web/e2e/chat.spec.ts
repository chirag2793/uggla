import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";
import { VOICE_TRANSCRIPT_DOM_EVENT } from "../src/platform.ts";
import { openApp, navigateViaNav, resetE2eServer, openSidebar } from "./helpers.ts";

test.describe("US2: Bots & Streaming Chat (T007)", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("creates a bot, sends a message, streams reply, and shows collapsible tool trace with secret redaction", async ({
    page,
  }) => {
    // The raw trace of a step is part of Advanced.
    await page.addInitScript(() => {
      localStorage.setItem("uggla.interface-mode", "advanced");
    });
    await openApp(page);
    await navigateViaNav(page, /chat/i);

    await openSidebar(page);
    await page.getByRole("button", { name: /create bot/i }).click();
    await page.getByLabel(/bot name/i).fill("Security Reviewer Bot");
    const modelInput = page.getByLabel(/primary model/i);
    if (await modelInput.isVisible().catch(() => false)) {
      await modelInput.fill("claude-3-7-sonnet");
    }
    await page
      .getByRole("button", { name: /save|create/i })
      .last()
      .click();

    await expect(page.locator(".side-bot", { hasText: "Security Reviewer Bot" })).toBeVisible();

    // Open chat for the newly created bot (or navigate to Chat).
    await navigateViaNav(page, /chat/i);

    const messageBox = page.getByRole("textbox", { name: /message input/i });
    await expect(messageBox).toBeVisible();
    await messageBox.fill("Check secret handling in workspace");
    await page.getByRole("button", { name: "Send", exact: true }).click();

    await expect(page.getByText(/here is your streamed reply\./i)).toBeVisible();

    // Collapsible tool trace shows redacted arguments and output (never raw sk-* secrets).
    const traceToggle = page.locator("details summary", { hasText: /workspace\.inspect/i }).first();
    await expect(traceToggle).toBeVisible();
    await traceToggle.click();

    await expect(page.getByText(/workspace\.inspect/i)).toBeVisible();
    await expect(page.getByText(/\[REDACTED\]/).first()).toBeVisible();
    const pageText = await page.evaluate(() => document.body.textContent);
    expect(pageText).not.toContain("sk-live-supersecret123456");
    expect(pageText).not.toContain("sk-test-99999999");
  });

  test("a bot a model answers for can be set to ask first, and the choice is kept", async ({
    page,
    browserName,
  }) => {
    await openApp(page);
    await page.getByRole("button", { name: /works: glide/i }).click();
    const panel = page.locator(".flight__panel");
    await expect(panel).toBeInViewport({ ratio: 1 });
    await expect(panel.getByText(/folders you shared/i)).toBeVisible();
    await panel.getByRole("radio", { name: "Perch" }).click();
    await expect(page.getByRole("button", { name: /works: perch/i })).toBeVisible();
    await page.waitForTimeout(400);
    // Not in Firefox: once the picker has been open, axe crashes its page (a Firefox bug, also seen
    // with an open tooltip). Without axe the picker works there, which the rest of this test checks.
    if (browserName !== "firefox") {
      const audit = await new AxeBuilder({ page }).include(".chat-dock").analyze();
      expect(audit.violations).toEqual([]);
    }
    await page.reload();
    await expect(page.getByRole("button", { name: /works: perch/i })).toBeVisible();
  });

  test("cancels an in-flight streaming run", async ({ page }) => {
    await openApp(page);
    await navigateViaNav(page, /chat/i);

    const messageBox = page.getByRole("textbox", { name: /message input/i });
    await messageBox.fill("Run a slow streaming analysis");
    await page.getByRole("button", { name: "Send", exact: true }).click();

    const cancelBtn = page.getByRole("button", { name: /cancel|stop generating/i });
    await expect(cancelBtn).toBeVisible();
    await cancelBtn.click();

    await expect(page.getByText(/cancelled/i)).toBeVisible();
  });

  test("reconnects WebSocket mid-stream and replays missed deltas without dropping text", async ({
    page,
  }) => {
    await openApp(page);
    await navigateViaNav(page, /chat/i);

    const messageBox = page.getByRole("textbox", { name: /message input/i });
    await messageBox.fill("Run a slow long stream for reconnect verification");
    await page.getByRole("button", { name: "Send", exact: true }).click();

    // Wait for first delta to arrive, then drop WS mid-stream on the server.
    await expect(page.getByText(/analyzing your request/i)).toBeVisible();
    const dropResp = await page.request.post("/test/ws-drop", { data: {} });
    expect(dropResp.ok()).toBe(true);

    // Client reconnects with last_seq and receives remaining deltas seamlessly.
    await expect(
      page.getByText(
        /analyzing your request\.\.\. checking sandbox state\.\.\. verifying policy constraints\.\.\. compiling response part 1\.\.\. compiling response part 2\.\.\. compiling response part 3\.\.\. finalizing output\./i,
      ),
    ).toBeVisible({ timeout: 15_000 });
  });

  test("neutralizes XSS payloads in tainted tool output via SafeMarkdown", async ({ page }) => {
    // The raw trace of a step is part of Advanced.
    await page.addInitScript(() => {
      localStorage.setItem("uggla.interface-mode", "advanced");
    });
    await openApp(page);
    await navigateViaNav(page, /chat/i);

    const messageBox = page.getByRole("textbox", { name: /message input/i });
    await messageBox.fill("Inspect xss payload");
    await page.getByRole("button", { name: "Send", exact: true }).click();

    await expect(page.getByText(/here is your streamed reply\./i)).toBeVisible();

    const traceToggle = page.locator("details summary", { hasText: /workspace\.inspect/i }).first();
    await expect(traceToggle).toBeVisible();
    await traceToggle.click();

    await expect(page.getByText(/safe bold/i)).toBeVisible();

    const xssCheck = await page.evaluate(() => {
      const win = window as unknown as { __xss?: unknown };
      const scripts = document.querySelectorAll("script[src=''], main script").length;
      const onerrorNodes = document.querySelectorAll("[onerror]").length;
      const jsLinks = Array.from(document.querySelectorAll("a[href]")).filter((a) =>
        /^\s*(javascript|data|vbscript):/i.test(a.getAttribute("href") ?? ""),
      ).length;
      return {
        xssGlobal: win.__xss ?? null,
        scripts,
        onerrorNodes,
        jsLinks,
      };
    });

    expect(xssCheck.xssGlobal).toBeNull();
    expect(xssCheck.scripts).toBe(0);
    expect(xssCheck.onerrorNodes).toBe(0);
    expect(xssCheck.jsLinks).toBe(0);
  });

  test("inserts voice transcript into draft input without auto-submitting", async ({ page }) => {
    await openApp(page);
    await navigateViaNav(page, /chat/i);

    const messageBox = page.getByRole("textbox", { name: /message input/i });
    await expect(messageBox).toBeVisible();

    await page.evaluate((eventName) => {
      window.dispatchEvent(
        new CustomEvent(eventName, {
          detail: {
            text: "Summarize today's audit log",
            isFinal: true,
            autoSubmit: false,
          },
        }),
      );
    }, VOICE_TRANSCRIPT_DOM_EVENT);

    await expect(messageBox).toHaveValue("Summarize today's audit log");
    // Confirm the transcript was NOT auto-sent.
    await expect(page.getByText(/here is your streamed reply\./i)).not.toBeVisible();
  });

  test("hands work to a background task, shows its activity and cancels it (US11)", async ({
    page,
  }) => {
    await openApp(page);
    await navigateViaNav(page, /chat/i);
    await page
      .getByRole("textbox", { name: /message input/i })
      .fill("Check the containers in the background");
    await page.getByRole("button", { name: "Send", exact: true }).click();

    const pill = page.getByRole("button", { name: /1 task running in the background/i });
    await pill.click();
    await page.getByRole("button", { name: /check container updates/i }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText(/Review(ing|ed) files/)).toBeVisible();
    await expect(dialog.getByText("Found the compose file.")).toBeVisible();
    const results = await new AxeBuilder({ page }).include(".task-dialog").analyze();
    expect(results.violations).toEqual([]);

    await dialog.getByRole("button", { name: "Cancel task" }).click();
    await expect(dialog.getByRole("button", { name: "Cancel task" })).toHaveCount(0);
  });
});
