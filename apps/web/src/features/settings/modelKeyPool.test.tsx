import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import * as React from "react";
import { createApiClient, type FetchLike } from "../../api/client";
import type { ModelSettingsView, UiSession } from "../../api/types";
import { UgglaWsClient } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import { ModelKeyPool } from "./ModelKeyPool";

const SESSION: UiSession = {
  authenticated: true,
  edition: "local",
  subject_id: "u",
  org_id: "o",
  display_name: "owner",
  roles: ["owner"],
  device_id: null,
  device_bound: false,
  csrf_token: "c",
  expires_at: null,
};

const FIRST = { id: null, hint: "…1111", state: "ready", until: null } as const;
const EXTRA = "018f0000-0000-7000-8000-000000000001";

const VIEW: ModelSettingsView = {
  source: "saved",
  provider: "anthropic",
  base_url: null,
  has_key: true,
  key_hint: "…1111",
  providers: ["anthropic", "openai"],
  residency: "eu",
  residency_waiver_at: "2026-12-01T10:00:00Z",
  keys: [FIRST],
  backup: null,
};

function Harness({ start }: { readonly start: ModelSettingsView }): React.ReactElement {
  const [view, setView] = React.useState(start);
  return <ModelKeyPool view={view} onView={setView} />;
}

function show(fetchImpl: FetchLike, start: ModelSettingsView): void {
  const wsClient = new UgglaWsClient({
    url: "ws://localhost/ws",
    webSocketFactory: () => ({
      readyState: 3,
      send: vi.fn(),
      close: vi.fn(),
      onopen: null,
      onclose: null,
      onerror: null,
      onmessage: null,
    }),
  });
  render(
    <UgglaAppProvider
      apiClient={createApiClient({ fetchImpl })}
      wsClient={wsClient}
      initialSession={SESSION}
    >
      <Harness start={start} />
    </UgglaAppProvider>,
  );
}

function answering(body: unknown): { calls: string[]; fetchImpl: FetchLike } {
  const calls: string[] = [];
  const fetchImpl: FetchLike = (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    calls.push(`${init?.method ?? "GET"} ${url.replace(/^.*\/v1/, "/v1")}`);
    return Promise.resolve(
      new Response(JSON.stringify(body), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );
  };
  return { calls, fetchImpl };
}

describe("more keys and a backup provider", () => {
  it("adds a key, empties the box and shows how each key stands", async () => {
    const user = userEvent.setup();
    const keys = [
      { ...FIRST, state: "limited", until: "2026-12-25T10:00:00Z" },
      { id: EXTRA, hint: "…2222", state: "ready", until: null },
    ];
    const { calls, fetchImpl } = answering({
      settings: { ...VIEW, keys },
      verified: true,
      detail: null,
    });
    show(fetchImpl, VIEW);
    const add = screen.getByRole("button", { name: "Add key" });
    expect(add).toBeDisabled();
    await user.type(screen.getByLabelText("Another key"), "sk-canary-2222");
    await user.click(add);
    expect(await screen.findByText("…2222")).toBeInTheDocument();
    expect(screen.getByText(/Rate limit reached, back at/)).toBeInTheDocument();
    expect(screen.getByLabelText("Another key")).toHaveValue("");
    await user.click(screen.getByRole("button", { name: "Remove key …2222" }));
    await waitFor(() => {
      expect(calls).toContain(`DELETE /v1/settings/model/keys/${EXTRA}`);
    });
  });

  it("asks an owner of an EU server to accept the backup provider on its own", async () => {
    const user = userEvent.setup();
    const backup = {
      provider: "openai",
      base_url: null,
      model: "m",
      key_hint: "…3333",
      residency_waiver_at: null,
    };
    const { calls, fetchImpl } = answering({
      ...VIEW,
      backup: { ...backup, residency_waiver_at: "2026-12-25T10:00:00Z" },
    });
    show(fetchImpl, { ...VIEW, backup });
    await user.click(screen.getByRole("button", { name: "Accept and use it" }));
    await waitFor(() => {
      expect(screen.queryByText("The backup can't be used yet")).not.toBeInTheDocument();
    });
    expect(calls).toContain("PUT /v1/settings/model/residency-waiver?backup=true");
  });
});
