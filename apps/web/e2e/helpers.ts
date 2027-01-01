import AxeBuilder from "@axe-core/playwright";
import { expect, type APIRequestContext, type Locator, type Page } from "@playwright/test";
import type { Edition, PolicyLockState } from "../src/api/types.ts";
import { assertStorageClean, scanForCanary, type StorageLike } from "../src/security/canary.ts";
import { validateUrlHasNoTokens } from "../src/security/csp.ts";

export interface ResetStateResult {
  readonly ok: boolean;
  readonly edition: Edition;
  readonly localInstallToken: string;
  readonly defaultBotId: string;
  readonly defaultSessionId: string;
  readonly defaultSandboxId: string;
  readonly defaultRoutineId: string;
  readonly defaultRoutineRunId: string;
  readonly defaultApprovalId: string;
  readonly taintedApprovalId: string;
}

export interface CanaryMonitor {
  readonly networkResponses: string[];
  readonly consoleLines: string[];
}

export async function resetE2eServer(
  request: APIRequestContext,
  overrides?: {
    readonly edition?: Edition;
    readonly policyLock?: PolicyLockState;
  },
): Promise<ResetStateResult> {
  const resp = await request.post("/test/reset", {
    data: overrides ?? {},
  });
  expect(resp.ok()).toBe(true);
  return (await resp.json()) as ResetStateResult;
}

/** There is no login during testing: opening the app is enough. */
export async function openApp(page: Page): Promise<void> {
  // The specs cover every page, including those listed only in advanced mode.
  await page.addInitScript(() => {
    window.localStorage.setItem("uggla.interface-mode", "advanced");
  });
  await page.goto("/");
  await expect(page.getByTestId("app-nav")).toBeVisible();
}

export async function loginAsLocalOwner(page: Page, installToken: string): Promise<void> {
  await page.goto("/");
  const tokenInput = page.getByLabel("Install token");
  await expect(tokenInput).toBeVisible();
  await tokenInput.fill(installToken);

  const localLoginBtn = page.getByRole("button", { name: "Sign in", exact: true });
  await localLoginBtn.click();

  expect(validateUrlHasNoTokens(page.url())).toBe(true);
  await expect(page.getByTestId("app-nav")).toBeVisible();
}

/** Opens the sidebar on narrow screens, where it starts closed. */
export async function openSidebar(page: Page): Promise<void> {
  const menu = page.getByRole("button", { name: /open navigation menu/i });
  if (await menu.isVisible()) {
    await menu.click();
    return;
  }
  const expand = page.getByRole("button", { name: /show the side panel/i });
  if (await expand.isVisible()) {
    await expand.click();
  }
}

/** The pages behind another one, and the rail's item that leads there. */
const SECTION_OF: Readonly<Record<string, string>> = {
  routines: "Work",
  files: "Library",
  pages: "Library",
  memory: "Knowledge",
  skills: "Knowledge",
};
const IN_SETTINGS = ["usage & limits", "vault", "connectors"];

/** Goes to a page the way a person does: the rail, then a tab, Settings, or the chat's computer. */
export async function navigateViaNav(page: Page, linkName: RegExp): Promise<void> {
  await openSidebar(page);
  const rail = page.getByRole("navigation", { name: "Primary" });
  const main = page.locator("#main-content");
  if (linkName.test("settings") || IN_SETTINGS.some((name) => linkName.test(name))) {
    const menu = await openAccountMenu(page);
    await menu.getByRole("link", { name: "Settings", exact: true }).click();
    if (!linkName.test("settings")) {
      await main.getByRole("link", { name: linkName }).click();
    }
    return;
  }
  if (linkName.test("live view")) {
    await rail.getByRole("link", { name: "Chats" }).click();
    const show = page.getByRole("button", { name: "Show computer" });
    await show.or(page.getByTestId("open-liveview")).first().waitFor();
    if (await show.isVisible()) {
      await show.click();
    }
    await page.getByTestId("open-liveview").click();
    return;
  }
  const section = Object.entries(SECTION_OF).find(([name]) => linkName.test(name))?.[1];
  if (section !== undefined) {
    await rail.getByRole("link", { name: section }).click();
    await main.getByRole("link", { name: linkName }).click();
    return;
  }
  await rail.getByRole("link", { name: linkName }).first().click();
}

/** Opens the account menu at the foot of the rail: Settings, the theme and Log out. */
export async function openAccountMenu(page: Page): Promise<Locator> {
  const menu = page.getByTestId("app-account-menu");
  if (!(await menu.isVisible())) {
    await page.getByTestId("app-account-trigger").click();
  }
  await expect(menu).toBeVisible();
  return menu;
}

export function attachCanaryMonitors(page: Page): CanaryMonitor {
  const monitor: CanaryMonitor = {
    networkResponses: [],
    consoleLines: [],
  };

  page.on("response", (response) => {
    const contentType = response.headers()["content-type"] ?? "";
    if (contentType.includes("json") || contentType.includes("text")) {
      void response
        .text()
        .then((body) => {
          monitor.networkResponses.push(body);
        })
        .catch(() => {
          // Ignore aborted/redirect responses without readable bodies.
        });
    }
  });

  page.on("console", (msg) => {
    monitor.consoleLines.push(`[${msg.type()}] ${msg.text()}`);
  });

  page.on("pageerror", (err) => {
    monitor.consoleLines.push(`[pageerror] ${err.message}`);
  });

  return monitor;
}

function toStorageLike(entries: ReadonlyArray<readonly [string, string]>): StorageLike {
  return {
    get length(): number {
      return entries.length;
    },
    key(index: number): string | null {
      return entries[index]?.[0] ?? null;
    },
    getItem(key: string): string | null {
      const found = entries.find(([k]) => k === key);
      return found ? found[1] : null;
    },
  };
}

export async function assertPageCleanOfCanary(
  page: Page,
  canary: string,
  monitor: CanaryMonitor,
): Promise<void> {
  const snapshot = await page.evaluate(() => {
    const readStorage = (s: Storage): Array<[string, string]> => {
      const pairs: Array<[string, string]> = [];
      for (let i = 0; i < s.length; i += 1) {
        const k = s.key(i);
        if (k !== null) {
          pairs.push([k, s.getItem(k) ?? ""]);
        }
      }
      return pairs;
    };

    return {
      innerHTML: document.body.innerHTML,
      textContent: document.body.textContent,
      localStorageEntries: readStorage(window.localStorage),
      sessionStorageEntries: readStorage(window.sessionStorage),
    };
  });

  const localStorageLike = toStorageLike(snapshot.localStorageEntries);
  const sessionStorageLike = toStorageLike(snapshot.sessionStorageEntries);

  const result = scanForCanary(canary, {
    domRoots: [{ innerHTML: snapshot.innerHTML, textContent: snapshot.textContent }],
    localStorage: localStorageLike,
    sessionStorage: sessionStorageLike,
    networkResponses: monitor.networkResponses,
    consoleLines: monitor.consoleLines,
  });

  expect(result.findings).toEqual([]);
  expect(result.clean).toBe(true);

  assertStorageClean({
    localStorage: localStorageLike,
    sessionStorage: sessionStorageLike,
  });
}

export async function assertNoHorizontalOverflow(page: Page): Promise<void> {
  const metrics = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.innerWidth + 1);
}

/**
 * Wait until every entrance animation and colour transition on the page has finished.
 * The sidebar rows slide in only once the session list has loaded, so a fixed sleep after the
 * page appears can end while they are still fading, and axe then reads washed-out text.
 * Looping animations (the owl blinking) never finish, so they are left out.
 */
export async function waitForMotionToSettle(page: Page): Promise<void> {
  await page.evaluate(() => document.fonts.ready);
  await page.waitForFunction(
    () =>
      document
        .getAnimations()
        .every(
          (animation) =>
            animation.playState === "finished" ||
            animation.effect?.getComputedTiming().iterations === Number.POSITIVE_INFINITY,
        ),
    undefined,
    { timeout: 10_000 },
  );
  // One more frame, so the finished values are what has been painted.
  await page.evaluate(
    () =>
      new Promise((done) =>
        requestAnimationFrame(() => {
          done(null);
        }),
      ),
  );
}

export async function runAxeAudit(page: Page, contextLabel: string): Promise<void> {
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
    .analyze();

  const seriousOrCritical = results.violations.filter(
    (v) => v.impact === "critical" || v.impact === "serious",
  );

  expect(
    seriousOrCritical,
    `Axe critical/serious violations on ${contextLabel}: ${JSON.stringify(
      seriousOrCritical.map((v) => ({
        id: v.id,
        impact: v.impact,
        description: v.description,
        nodes: v.nodes.map((n) => n.html),
      })),
      null,
      2,
    )}`,
  ).toEqual([]);
}
