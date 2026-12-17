import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import {
  assertNoHorizontalOverflow,
  navigateViaNav,
  openApp,
  resetE2eServer,
  runAxeAudit,
} from "./helpers.ts";

test.describe("US3: Live View & Control Lease (T010)", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("read-only mode blocks input until Take control acquires lease, allows terminal typing, and Hand back releases", async ({
    page,
  }) => {
    await openApp(page);
    await navigateViaNav(page, /live view/i);

    await expect(
      page.getByText(/read-only view\. take control to send keyboard or pointer input\./i),
    ).toBeVisible();

    // Switch to Terminal tab and verify input is disabled/blocked without lease.
    const terminalTab = page.getByRole("tab", { name: /terminal/i });
    await expect(terminalTab).toBeVisible();
    await terminalTab.click();

    const terminalInput = page.getByRole("textbox", { name: /terminal/i });
    if (await terminalInput.count()) {
      await expect(terminalInput).toBeDisabled();
    }

    // Acquire exclusive control lease.
    const takeControlBtn = page.getByRole("button", { name: /take control/i });
    await expect(takeControlBtn).toBeVisible();
    await takeControlBtn.click();

    await expect(page.getByText(/you hold control until/i)).toBeVisible();
    await expect(
      page.getByText(/keyboard and pointer input captured \(active lease\)\./i),
    ).toBeVisible();

    // Terminal typing now succeeds under the active lease.
    if (await terminalInput.count()) {
      await expect(terminalInput).toBeEnabled();
      await terminalInput.fill("ls -la");
      await terminalInput.press("Enter");
      await expect(page.getByText(/executed: ls -la/i)).toBeVisible();
    }

    // Verify server recorded terminal input only while lease was held.
    const stateResp = await page.request.get("/test/state");
    const serverState = (await stateResp.json()) as {
      recordedTerminalInputs: Array<{ text: string }>;
    };
    expect(serverState.recordedTerminalInputs.some((entry) => entry.text.includes("ls -la"))).toBe(
      true,
    );

    // Hand back control and confirm lease is released.
    const handBackBtn = page.getByRole("button", { name: /hand back/i });
    await expect(handBackBtn).toBeVisible();
    await handBackBtn.click();

    await expect(
      page.getByText(/read-only view\. take control to send keyboard or pointer input\./i),
    ).toBeVisible();
  });

  test("handles contested 409 control lease and lease expiry by disabling input", async ({
    page,
    request,
  }) => {
    await resetE2eServer(request);
    await openApp(page);
    await navigateViaNav(page, /live view/i);

    // The page shows the selected bot's computer, which has the bot's id.
    const [bot] = (await (await page.request.get("/v1/bots")).json()) as Array<{ id: string }>;
    const sandboxId = bot?.id ?? "";

    // Competing operator acquires lease first.
    const contestResp = await page.request.post("/test/contest-lease", {
      data: { sandbox_id: sandboxId },
    });
    expect(contestResp.ok()).toBe(true);

    // Attempting to take control yields 409 conflict banner.
    await page.getByRole("button", { name: /take control/i }).click();
    await expect(
      page.getByText(/controlled by .* \(contested\)|control lease is currently held by/i).first(),
    ).toBeVisible();

    // Expire competing lease, then acquire our own, then expire it mid-session.
    await page.request.post("/test/expire-lease", {
      data: { sandbox_id: sandboxId },
    });

    await page.getByRole("button", { name: /take control/i }).click();
    await expect(page.getByText(/you hold control until/i)).toBeVisible();

    await page.request.post("/test/expire-lease", {
      data: { sandbox_id: sandboxId },
    });

    // Attempting terminal or screen action after expiry disables input capture.
    const terminalTab = page.getByRole("tab", { name: /terminal/i });
    await terminalTab.click();
    await expect(page.getByText(/control lease expired|read-only view/i)).toBeVisible();
  });
});

interface LiveServerState {
  recordedKeyEvents: Array<{ key: string; pressed: boolean }>;
  recordedPointerEvents: Array<{ x: number; y: number; button: number }>;
  recordedScreenChoices: Array<{ source: "desktop" | "browser" | null }>;
}

async function serverState(page: Page): Promise<LiveServerState> {
  return (await (await page.request.get("/test/state")).json()) as LiveServerState;
}

/** Axe over the Live View screen crashes Firefox's page (a Firefox bug, also seen with an open
 *  tooltip), so it runs in Chromium and WebKit only. */
async function auditLiveView(page: Page, browserName: string, label: string): Promise<void> {
  if (browserName !== "firefox") {
    await runAxeAudit(page, label);
  }
}

async function openLiveView(page: Page): Promise<void> {
  await openApp(page);
  await navigateViaNav(page, /live view/i);
  await expect(page.getByTestId("liveview-surface")).toBeVisible();
}

test.describe("The bot computer's desktop in Live View", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  test("shows the desktop scaled to fit and switches between Desktop and Browser", async ({
    page,
    browserName,
  }) => {
    await openLiveView(page);
    const switchGroup = page.getByRole("group", { name: "Show" });
    const desktop = switchGroup.getByRole("button", { name: "Desktop" });
    const browser = switchGroup.getByRole("button", { name: "Browser" });

    const shot = page.getByTestId("liveview-surface").locator("img");
    await expect(shot).toHaveAttribute("data-screen-source", "desktop");
    await expect(desktop).toHaveAttribute("aria-pressed", "true");

    // Scaled to the panel, its shape kept: the mock desktop is 128x80, like 1280x800.
    const surfaceBox = await page.getByTestId("liveview-surface").boundingBox();
    const drawn = await shot.evaluate((img: HTMLImageElement) => {
      const r = img.getBoundingClientRect();
      const scale = Math.min(r.width / img.naturalWidth, r.height / img.naturalHeight);
      return { width: img.naturalWidth * scale, height: img.naturalHeight * scale };
    });
    expect(drawn.width).toBeGreaterThan(128);
    expect(drawn.width).toBeLessThanOrEqual((surfaceBox?.width ?? 0) + 1);
    expect(drawn.width / drawn.height).toBeCloseTo(1.6, 2);

    // View-only viewers may choose what to watch.
    await browser.click();
    await expect(browser).toHaveAttribute("aria-pressed", "true");
    await expect(shot).toHaveAttribute("data-screen-source", "browser");
    await expect
      .poll(async () => (await serverState(page)).recordedScreenChoices.map((c) => c.source))
      .toEqual(["browser"]);

    // No desktop running: choosing it says why the browser page is still shown.
    await page.request.post("/test/desktop", { data: { running: false } });
    await desktop.click();
    await expect(page.getByText(/no desktop is running yet/i)).toBeVisible();
    await auditLiveView(page, browserName, "live view with the Desktop/Browser switch");
  });

  test("take control captures keys and clicks, and Escape then Done hands back", async ({
    page,
    browserName,
  }) => {
    await openLiveView(page);
    const surface = page.getByTestId("liveview-surface");
    await page.getByRole("button", { name: /take control/i }).click();

    await expect(surface).toBeFocused();
    await expect(page.getByTestId("liveview-capture")).toContainText(
      /you have control\. keys and clicks go to the bot's computer/i,
    );
    // Let the banner's color change finish, as the theme tests below do, so axe reads the end state.
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(800);
    await auditLiveView(page, browserName, "live view in control");

    // Keys go to the bot computer, Tab and Ctrl+K included, and not to this page.
    await page.keyboard.type("hi");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Control+k");
    await expect(surface).toBeFocused();
    await expect(page.getByLabel("Jump to")).toHaveCount(0);
    await expect
      .poll(async () =>
        (await serverState(page)).recordedKeyEvents.filter((k) => k.pressed).map((k) => k.key),
      )
      .toEqual(["h", "i", "Tab", "Control", "k"]);

    // A click in the middle of the picture lands in the middle of the desktop.
    const shot = surface.locator("img");
    // A mouse click does not scroll, and on a short window the picture's middle can be below it.
    await shot.scrollIntoViewIfNeeded();
    const box = await shot.boundingBox();
    await page.mouse.click(
      (box?.x ?? 0) + (box?.width ?? 0) / 2,
      (box?.y ?? 0) + (box?.height ?? 0) / 2,
    );
    // Browsers round the pointer to whole CSS pixels, so the middle can land one desktop pixel short.
    await expect
      .poll(async () => {
        const last = (await serverState(page)).recordedPointerEvents.at(-1);
        return (
          last !== undefined &&
          last.button === 0 &&
          Math.abs(last.x - 64) <= 1 &&
          Math.abs(last.y - 40) <= 1
        );
      })
      .toBe(true);

    // Escape gives the keyboard back to the page and moves to "Done, hand back"; no Escape is sent.
    await surface.focus();
    await page.keyboard.press("Escape");
    const done = page.getByRole("button", { name: "Done, hand back" });
    await expect(done).toBeFocused();
    await expect(page.getByTestId("liveview-capture")).toContainText(
      /click the screen to type into it again/i,
    );
    expect((await serverState(page)).recordedKeyEvents.some((k) => k.key === "Escape")).toBe(false);
    await page.keyboard.press("Enter");
    await expect(
      page.getByText(/read-only view\. take control to send keyboard or pointer input\./i),
    ).toBeVisible();
    await expect(page.getByTestId("liveview-capture")).toHaveCount(0);
  });

  test("full screen fills the window, clicks still land, and Escape leaves it", async ({
    page,
    browserName,
  }) => {
    await openLiveView(page);
    const surface = page.getByTestId("liveview-surface");
    const shot = surface.locator("img");
    await expect(shot).toHaveAttribute("data-screen-source", "desktop");
    const drawnHeight = (): Promise<number> =>
      shot.evaluate((img: HTMLImageElement) => {
        const r = img.getBoundingClientRect();
        return (
          img.naturalHeight * Math.min(r.width / img.naturalWidth, r.height / img.naturalHeight)
        );
      });
    const before = await drawnHeight();

    await page.getByRole("button", { name: /take control/i }).click();
    await expect(surface).toBeFocused();
    await page.getByRole("button", { name: "Full screen" }).click();
    await expect
      .poll(() => page.evaluate(() => document.fullscreenElement?.getAttribute("data-testid")))
      .toBe("liveview-stage");
    const exit = page.getByRole("button", { name: "Exit full screen" });
    await expect(exit).toBeVisible();
    // The switch and the control bar stay on screen above the picture.
    await expect(page.getByRole("group", { name: "Show" })).toBeVisible();
    await expect(page.getByTestId("liveview-capture")).toBeVisible();
    await expect.poll(drawnHeight).toBeGreaterThan(before);
    await page.waitForTimeout(800);
    await auditLiveView(page, browserName, "live view in full screen");

    // A click in the middle of the bigger picture still lands in the middle of the desktop.
    const box = await shot.boundingBox();
    await page.mouse.click(
      (box?.x ?? 0) + (box?.width ?? 0) / 2,
      (box?.y ?? 0) + (box?.height ?? 0) / 2,
    );
    await expect
      .poll(async () => {
        const last = (await serverState(page)).recordedPointerEvents.at(-1);
        return (
          last !== undefined &&
          last.button === 0 &&
          Math.abs(last.x - 64) <= 1 &&
          Math.abs(last.y - 40) <= 1
        );
      })
      .toBe(true);

    // Escape on the screen leaves full screen, so "Done, hand back" can be reached. Chromium
    // passes that Escape to the page, which also moves to "Done, hand back". Firefox keeps it to
    // leave full screen, so the keyboard stays with the bot computer and a second Escape hands
    // it back. Neither sends Escape to the bot.
    await surface.focus();
    await page.keyboard.press("Escape");
    await expect.poll(() => page.evaluate(() => document.fullscreenElement === null)).toBe(true);
    const done = page.getByRole("button", { name: "Done, hand back" });
    const movedAtOnce = await expect(done)
      .toBeFocused({ timeout: 1500 })
      .then(() => true)
      .catch(() => false);
    if (!movedAtOnce) {
      await expect(surface).toBeFocused();
      await page.keyboard.press("Escape");
      await expect(done).toBeFocused();
    }
    expect((await serverState(page)).recordedKeyEvents.some((k) => k.key === "Escape")).toBe(false);
    await expect(page.getByRole("button", { name: "Full screen" })).toBeVisible();
  });

  test("fits a phone-sized screen", async ({ page }) => {
    await page.setViewportSize({ width: 360, height: 780 });
    await openLiveView(page);
    await page.getByRole("button", { name: /take control/i }).click();
    await expect(page.getByTestId("liveview-capture")).toBeVisible();
    await expect(page.getByRole("button", { name: "Done, hand back" })).toBeVisible();
    await expect(page.getByRole("group", { name: "Show" })).toBeVisible();
    const box = await page.getByTestId("liveview-surface").locator("img").boundingBox();
    expect(box?.width ?? 0).toBeLessThanOrEqual(360);
    await assertNoHorizontalOverflow(page);
  });

  for (const theme of ["light", "dark", "high-contrast", "glass-light", "glass-dark"] as const) {
    test(`${theme}: in control, passes axe and shows where focus is`, async ({
      page,
      browserName,
    }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await openLiveView(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      await page.getByRole("button", { name: /take control/i }).click();
      const surface = page.getByTestId("liveview-surface");
      await expect(surface).toBeFocused();
      await page.evaluate(() => document.fonts.ready);
      await page.waitForTimeout(800);
      await auditLiveView(page, browserName, `${theme} live view in control`);
      // Keyboard focus is drawn on the screen itself.
      await page.keyboard.press("Escape");
      for (let step = 0; step < 15; step += 1) {
        if (await surface.evaluate((el) => el === document.activeElement)) {
          break;
        }
        await page.keyboard.press("Tab");
      }
      await expect(surface).toBeFocused();
      const outline = await surface.evaluate((el) => {
        const style = getComputedStyle(el);
        return { style: style.outlineStyle, width: Number.parseFloat(style.outlineWidth) };
      });
      expect(outline.style).not.toBe("none");
      expect(outline.width).toBeGreaterThanOrEqual(2);
    });
  }
});
