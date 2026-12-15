/* eslint-disable security/detect-non-literal-fs-filename, security/detect-non-literal-regexp -- Reads the repo's own stylesheet and builds a pattern per theme name; no user input. */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createMemoryHistory } from "@tanstack/react-router";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { createApiClient, type FetchLike } from "../api/client";
import type { ApprovalView, UiSession } from "../api/types";
import { normalizeOrigin } from "../features/approvals/decision";

const css = readFileSync(resolve(process.cwd(), "src/tokens/tokens.css"), "utf8");
// The polish layer loads after tokens.css and overrides most colours, so the contrast check
// reads both, in that order, to test what people actually see.
const layers = [css, readFileSync(resolve(process.cwd(), "src/tokens/polish.css"), "utf8")];

function themeTokens(theme: "light" | "dark" | "high-contrast"): Map<string, string> {
  const tokens = new Map<string, string>();
  const read = (name: string): void => {
    // A block may be shared with the glass theme of the same tone:
    // [data-theme="light"],\n[data-theme="glass-light"] { ... }
    const pattern = new RegExp(
      `\\[data-theme="${name}"\\](?:\\s*,\\s*\\[data-theme="[\\w-]+"\\])*\\s*\\{([^}]*)\\}`,
      "g",
    );
    for (const layer of layers) {
      for (const block of layer.matchAll(pattern)) {
        for (const match of (block[1] ?? "").matchAll(/(--[\w-]+):\s*(#[0-9a-fA-F]{6})\s*;/g)) {
          tokens.set(match[1] ?? "", match[2] ?? "");
        }
      }
    }
  };
  read("light");
  if (theme !== "light") {
    read(theme);
  }
  return tokens;
}

function luminance(hex: string): number {
  const [r = 0, g = 0, b = 0] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

const PAIRS: ReadonlyArray<readonly [string, string]> = [
  ...["--bg-canvas", "--bg-surface", "--bg-subtle"].flatMap((bg) =>
    ["--text-primary", "--text-secondary", "--text-muted"].map((fg) => [fg, bg] as const),
  ),
  ["--accent-primary", "--bg-surface"],
  ["--accent-primary-text", "--accent-primary"],
  ["--accent-primary-text", "--accent-primary-hover"],
  ["--accent-subtle-text", "--accent-subtle"],
  ["--text-primary", "--accent-subtle"],
  ["--danger-solid-text", "--danger-solid"],
  ["--nav-text", "--nav-bg"],
  ["--nav-text-muted", "--nav-bg"],
  ["--nav-active-text", "--nav-active-bg"],
  ...["neutral", "info", "success", "warning", "danger", "taint", "control"].map(
    (s) => [`--status-${s}-text`, `--status-${s}-bg`] as const,
  ),
];

describe("Uggla palette tokens (FR-011)", () => {
  it.each(["light", "dark", "high-contrast"] as const)("meets 4.5:1 in %s", (theme) => {
    const tokens = themeTokens(theme);
    const failures = PAIRS.flatMap(([fg, bg]) => {
      const a = tokens.get(fg);
      const b = tokens.get(bg);
      if (!a || !b) {
        return [`${fg} on ${bg}: missing`];
      }
      const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
      const ratio = (hi + 0.05) / (lo + 0.05);
      return ratio >= 4.5 ? [] : [`${fg} on ${bg}: ${ratio.toFixed(2)}`];
    });
    expect(failures).toEqual([]);
  });

  it.each([
    ["glass-light", "light"],
    ["glass-dark", "dark"],
  ] as const)("meets 4.5:1 in %s, over every colour of its gradient", (glass, tone) => {
    const base = themeTokens(tone);
    // The glass block of tokens.css; the blocks it shares with its tone come first and are
    // already in `base`, so the last value of each name wins.
    const blocks = Array.from(
      css.matchAll(new RegExp(`\\[data-theme="${glass}"\\]\\s*\\{([^}]*)\\}`, "g")),
      (m) => m[1] ?? "",
    ).join("\n");
    const raw = (name: string): string =>
      Array.from(blocks.matchAll(new RegExp(`${name}:\\s*([^;]+);`, "g")))
        .at(-1)?.[1]
        ?.trim() ?? "";
    const rgba = (value: string): [number, number, number, number] => {
      const hex = /^#([0-9a-fA-F]{6})$/.exec(value)?.[1];
      if (hex) {
        return [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16)).concat(1) as [
          number,
          number,
          number,
          number,
        ];
      }
      const m = /rgb\((\d+) (\d+) (\d+) \/ ([\d.]+)\)/.exec(value);
      if (!m) {
        throw new Error(`unreadable colour ${value}`);
      }
      return [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])];
    };
    const over = (
      top: [number, number, number, number],
      under: [number, number, number, number],
    ): [number, number, number, number] => [
      top[0] * top[3] + under[0] * (1 - top[3]),
      top[1] * top[3] + under[1] * (1 - top[3]),
      top[2] * top[3] + under[2] * (1 - top[3]),
      1,
    ];
    const toHex = (c: [number, number, number, number]): string =>
      `#${c
        .slice(0, 3)
        .map((v) => Math.round(v).toString(16).padStart(2, "0"))
        .join("")}`;
    // The page behind the panes: the solid colour, and that colour under each glow.
    const solid = rgba(raw("--glass-scene-solid"));
    const backdrops = [
      solid,
      ...Array.from(raw("--glass-scene").matchAll(/rgb\([^)]*\)/g), (m) => over(rgba(m[0]), solid)),
    ];
    const panes = {
      "--glass-pane": rgba(raw("--glass-pane")),
      "--glass-pane-strong": rgba(raw("--glass-pane-strong")),
      "--nav-bg": rgba(raw("--nav-bg")),
    };
    const ratio = (fg: string, bg: string): number => {
      const [hi, lo] = [luminance(fg), luminance(bg)].sort((x, y) => y - x) as [number, number];
      return (hi + 0.05) / (lo + 0.05);
    };
    const failures = backdrops.flatMap((backdrop) => {
      const pane = (name: keyof typeof panes): string => toHex(over(panes[name], backdrop));
      const navActive = toHex(
        over(rgba(raw("--nav-active-bg")), over(panes["--nav-bg"], backdrop)),
      );
      const checks: Array<[string, string, string]> = [
        ...(["--glass-pane", "--glass-pane-strong"] as const).flatMap((p) =>
          ["--text-primary", "--text-secondary", "--text-muted", "--accent-primary"].map(
            (fg) => [fg, p, pane(p)] as [string, string, string],
          ),
        ),
        ["--nav-text", "--nav-bg", pane("--nav-bg")],
        ["--nav-text-muted", "--nav-bg", pane("--nav-bg")],
        ["--nav-active-text", "--nav-active-bg", navActive],
      ];
      return checks.flatMap(([fg, name, bg]) => {
        const colour = base.get(fg);
        if (!colour) {
          return [`${fg}: missing`];
        }
        const r = ratio(colour, bg);
        return r >= 4.5 ? [] : [`${fg} on ${name} (${bg}): ${r.toFixed(2)}`];
      });
    });
    expect(failures).toEqual([]);
  });

  it("closes the menu below 48rem and drops the toggle above it (FR-010)", () => {
    expect(css).toMatch(/\.app-nav__menu\s*\{[^}]*display:\s*none/);
    expect(css).toMatch(/\.app-nav__menu\[data-mobile-open="true"\]\s*\{[^}]*display:\s*flex/);
    expect(css).toMatch(/\.app-nav__toggle\.icon-button\s*\{\s*display:\s*none/);
  });
});

describe("shared layout utilities", () => {
  it.each([".stack", ".cluster", ".sr-only"])("still defines %s", (selector) => {
    expect(css).toContain(`\n${selector} {`);
  });
});

describe("normalizeOrigin", () => {
  it("keeps non-web origins instead of the string 'null'", () => {
    expect(normalizeOrigin("workspace://scripts/check.sh")).toBe("workspace://scripts/check.sh");
    expect(normalizeOrigin("https://Example.com/a")).toBe("https://example.com");
    expect(normalizeOrigin(null)).toBeNull();
  });
});

const SESSION: UiSession = {
  authenticated: true,
  edition: "local",
  subject_id: "user-1",
  org_id: "org-1",
  display_name: "Local Owner",
  roles: ["owner"],
  device_id: "dev-1",
  device_bound: true,
  csrf_token: "csrf",
  expires_at: "2099-01-01T00:00:00Z",
};

const APPROVAL: ApprovalView = {
  id: "appr-1",
  run_id: "run-1",
  step_no: 1,
  request_hash_hex: "a1b2c3",
  summary: "Send the weekly report",
  risk_class: "medium",
  origin: "https://mail.example.invalid",
  tainted: false,
  state: "pending",
  decision_scope: null,
  expires_at: "2099-01-01T00:00:00Z",
};

class ClosedWebSocket {
  readyState = 3;
  send(): void {}
  close(): void {}
}

function json(body: unknown): Promise<Response> {
  return Promise.resolve(
    new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } }),
  );
}

function renderApp(approvalSessionId = "sess-1") {
  const requests: Array<{ url: string; method: string; body: string }> = [];
  let pending: ApprovalView[] = [APPROVAL];
  const fetchImpl: FetchLike = (input, init) => {
    const url = input instanceof Request ? input.url : String(input);
    const method = init?.method ?? "GET";
    requests.push({ url, method, body: typeof init?.body === "string" ? init.body : "" });
    if (url.endsWith("/v1/bots")) {
      return json([{ id: "bot-1", name: "Reef", state: "active", config: {} }]);
    }
    if (url.endsWith("/v1/bots/bot-1/sessions")) {
      return json([{ id: "sess-1", bot_id: "bot-1", title: "Reports" }]);
    }
    if (url.endsWith("/v1/sessions/sess-1/messages")) {
      return method === "POST" ? json({ message_id: "m-1", run_id: "run-2", seq: 1 }) : json([]);
    }
    if (url.endsWith("/v1/runs/run-1")) {
      return json({ id: "run-1", session_id: approvalSessionId, bot_id: "bot-1" });
    }
    if (url.endsWith("/v1/approvals/appr-1/decide")) {
      pending = [];
      return json({ ...APPROVAL, state: "approved", decision_scope: "once" });
    }
    if (url.endsWith("/v1/approvals")) {
      return json(pending);
    }
    return json([]);
  };
  render(
    <App
      history={createMemoryHistory({ initialEntries: ["/"] })}
      apiClient={createApiClient({ fetchImpl })}
      initialSession={SESSION}
      initialPolicyLock={null}
    />,
  );
  return { requests };
}

describe("chat-first workspace (US9)", () => {
  beforeEach(() => {
    vi.stubGlobal("WebSocket", ClosedWebSocket);
    vi.stubGlobal("scrollTo", vi.fn());
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("lands on chat with conversations in the sidebar and no login (FR-008)", async () => {
    renderApp();
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    expect(within(nav).getByTestId("nav-chat")).toHaveAttribute("aria-current", "page");
    expect(await within(nav).findByRole("button", { name: /Reports$/ })).toBeInTheDocument();
    expect(within(nav).queryByRole("link", { name: /sign in|account/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /sign out/i })).not.toBeInTheDocument();
    await waitFor(() => {
      expect(within(nav).getByTestId("nav-approvals")).toHaveAccessibleDescription("1 pending");
    });
  });

  it("opens on chat even when the session endpoint is missing", async () => {
    render(
      <App
        history={createMemoryHistory({ initialEntries: ["/auth"] })}
        apiClient={createApiClient({
          fetchImpl: () => Promise.resolve(new Response("{}", { status: 404 })),
        })}
      />,
    );
    expect(await screen.findByRole("textbox", { name: /message input/i })).toBeInTheDocument();
    expect(screen.queryByLabelText(/install token/i)).not.toBeInTheDocument();
  });

  it("decides a pending approval inside the conversation (FR-009)", async () => {
    const user = userEvent.setup();
    const { requests } = renderApp();
    const region = await screen.findByRole("region", { name: "Waiting for your approval" });
    expect(within(region).getByText("Send the weekly report")).toBeInTheDocument();
    expect(within(region).queryByRole("button", { name: /always/i })).not.toBeInTheDocument();
    await user.click(within(region).getByRole("button", { name: "Approve once" }));
    expect(await screen.findByText(/approved\. reference a1b2c3/i)).toBeInTheDocument();
    const decide = requests.find((r) => r.url.endsWith("/decide"));
    expect(JSON.parse(decide?.body ?? "{}")).toMatchObject({
      approve: true,
      scope: "once",
      request_hash_hex: "a1b2c3",
    });
  });

  it("says a denied approval was denied", async () => {
    const user = userEvent.setup();
    const { requests } = renderApp();
    const region = await screen.findByRole("region", { name: "Waiting for your approval" });
    await user.click(within(region).getByRole("button", { name: "Deny" }));
    expect(await screen.findByText(/denied\. nothing was done/i)).toBeInTheDocument();
    expect(screen.queryByText(/approved\. reference/i)).not.toBeInTheDocument();
    const decide = requests.find((r) => r.url.endsWith("/decide"));
    expect(JSON.parse(decide?.body ?? "{}")).toMatchObject({ approve: false });
  });

  it("hides approvals that belong to another session", async () => {
    const { requests } = renderApp("sess-other");
    await waitFor(() => {
      expect(requests.some((r) => r.url.endsWith("/v1/runs/run-1"))).toBe(true);
    });
    expect(
      screen.queryByRole("region", { name: "Waiting for your approval" }),
    ).not.toBeInTheDocument();
  });

  it("opens the computer beside the chat", async () => {
    const user = userEvent.setup();
    renderApp();
    await user.click(await screen.findByRole("button", { name: "Show computer" }));
    expect(await screen.findByRole("complementary", { name: "Computer" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Hide computer" }));
    expect(screen.queryByRole("complementary", { name: "Computer" })).not.toBeInTheDocument();
  });

  it("sends on Enter and keeps Shift+Enter as a new line", async () => {
    const user = userEvent.setup();
    const { requests } = renderApp();
    const box = await screen.findByRole("textbox", { name: /message input/i });
    await waitFor(() => {
      expect(box).toBeEnabled();
    });
    await user.type(box, "one{Shift>}{Enter}{/Shift}two");
    expect(box).toHaveValue("one\ntwo");
    await user.type(box, "{Enter}");
    await waitFor(() => {
      const post = requests.find((r) => r.method === "POST" && r.url.endsWith("/messages"));
      expect(post?.body).toContain("one\\ntwo");
    });
  });
});
