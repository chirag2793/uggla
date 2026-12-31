import { createMemoryHistory } from "@tanstack/react-router";
import { act, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "../App";
import { createApiClient, type FetchLike } from "../api/client";
import type { UiSession } from "../api/types";
import { UgglaWsClient, type WebSocketLike } from "../api/wsClient";

const SESSION: UiSession = {
  authenticated: true,
  edition: "local",
  subject_id: "u1",
  org_id: "org-1",
  display_name: "Owner",
  roles: ["owner"],
  device_id: "d1",
  device_bound: true,
  csrf_token: "csrf",
  expires_at: "2030-01-01T00:00:00Z",
};

/** What a server with one bot and no model key answers; every other list is empty. */
const ANSWERS: ReadonlyArray<readonly [string, unknown]> = [
  ["/auth/session", SESSION],
  [
    "/v1/bots",
    [
      {
        id: "bot-1",
        org_id: "org-1",
        name: "Atlas",
        owner_subject: "u1",
        config: { model: "fake" },
        state: "active",
        created_at: "2026-12-12T00:00:00Z",
        updated_at: "2026-12-12T00:00:00Z",
      },
    ],
  ],
  [
    "/v1/bots/bot-1/digest",
    {
      bot_id: "bot-1",
      since: "2026-12-12T00:00:00Z",
      conversations: ["Q4 report"],
      runs: 2,
      runs_succeeded: 2,
      runs_failed: 0,
      tool_calls: 2,
      cost_micro_eur: 120_000,
      tasks: [],
      notifications: [],
      text: "",
    },
  ],
  [
    "/v1/usage/limits",
    {
      budgets: [],
      usage_summary: {
        total_records: 0,
        total_cost_micro_eur: 0,
        cost_figure_kind: "provider_reported",
      },
      fallback_chain: { user_approved: false, chain: [] },
    },
  ],
  ["/v1/settings/model", { source: "none", has_key: false, providers: [] }],
];

const fetchImpl: FetchLike = (input) => {
  const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
  const path = new URL(url, "http://api.test").pathname;
  const body = ANSWERS.find(([known]) => known === path)?.[1] ?? [];
  return Promise.resolve(Response.json(body));
};

beforeEach(() => {
  window.localStorage.clear();
  vi.stubGlobal("scrollTo", vi.fn());
});

afterEach(() => {
  vi.unstubAllGlobals();
});

// `test-setup.ts` fails a test in which React warns about keys. React warns once for each place, so
// this is one walk through the pages, in a file of its own.
it("draws every page without a React warning about keys", async () => {
  const history = createMemoryHistory({ initialEntries: ["/chat"] });
  const wsClient = new UgglaWsClient({
    url: "ws://x",
    webSocketFactory: () => ({ readyState: 0, send() {}, close() {} }) as unknown as WebSocketLike,
  });
  render(
    <App
      history={history}
      apiClient={createApiClient({ fetchImpl })}
      wsClient={wsClient}
      initialSession={SESSION}
      initialPolicyLock={null}
    />,
  );
  expect(await screen.findByTestId("model-key-nudge")).toBeInTheDocument();

  for (const page of ["/memory", "/skills", "/pages", "/files", "/work", "/usage", "/approvals"]) {
    act(() => {
      history.push(page);
    });
    await waitFor(() => {
      const titles = screen.getAllByRole("heading", { level: 1 });
      const title = page === "/usage" ? "/usage & limits" : page;
      expect(titles.map((h) => `/${h.textContent.toLowerCase()}`)).toEqual([title]);
    });
    if (page === "/work") {
      expect(await screen.findByTestId("digest")).toHaveTextContent("2 runs");
    }
  }
});
