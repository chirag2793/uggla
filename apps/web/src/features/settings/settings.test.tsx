import type * as React from "react";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createApiClient, type FetchLike } from "../../api/client";
import type { PolicyLockState, UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketFactory, type WebSocketLike } from "../../api/wsClient";
import { UgglaAppProvider, useUgglaApp } from "../../state/sessionStore";
import { SettingsView } from "./SettingsView";

const AUTHENTICATED_SESSION: UiSession = {
  authenticated: true,
  edition: "hosted",
  subject_id: "00000000-0000-0000-0000-000000000101",
  org_id: "00000000-0000-0000-0000-000000000202",
  display_name: "Ada Lovelace",
  roles: ["admin"],
  device_id: "dev-macbook-01",
  device_bound: true,
  csrf_token: "csrf-123",
  expires_at: "2026-12-07T18:30:00Z",
};

const UNLOCKED_POLICY: PolicyLockState = {
  lock: {
    disable_local_pc: false,
    disable_chrome_ext: false,
    require_verified_marketplace: false,
    disable_cloud_stt: false,
  },
  settings: {
    local_pc_enabled: true,
    chrome_ext_enabled: false,
    cloud_stt_enabled: true,
  },
};

const LOCKED_POLICY: PolicyLockState = {
  lock: {
    disable_local_pc: true,
    disable_chrome_ext: true,
    require_verified_marketplace: true,
    disable_cloud_stt: true,
  },
  settings: {
    local_pc_enabled: false,
    chrome_ext_enabled: false,
    cloud_stt_enabled: false,
  },
};

function createStubWsClient(): UgglaWsClient {
  const socket: WebSocketLike = {
    readyState: 3,
    send: vi.fn(),
    close: vi.fn(),
    onopen: null,
    onclose: null,
    onerror: null,
    onmessage: null,
  };
  const webSocketFactory: WebSocketFactory = () => socket;
  return new UgglaWsClient({ url: "ws://localhost/ws", webSocketFactory });
}

function SettingsStateProbe(): React.ReactElement {
  const { theme, density, timeZone } = useUgglaApp();
  return (
    <div data-testid="settings-probe">
      <span data-testid="probe-theme">{theme}</span>
      <span data-testid="probe-density">{density}</span>
      <span data-testid="probe-timezone">{timeZone}</span>
    </div>
  );
}

function getRequestUrl(input: RequestInfo | URL): string {
  if (typeof input === "string") {
    return input;
  }
  if (input instanceof URL) {
    return input.toString();
  }
  return input.url;
}

describe("SettingsView (T018)", () => {
  beforeAll(() => {
    // Radix Select calls pointer capture and scrollIntoView in DOM interactions.
    if (typeof Element !== "undefined") {
      if (typeof Element.prototype.hasPointerCapture !== "function") {
        Element.prototype.hasPointerCapture = () => false;
      }
      if (typeof Element.prototype.setPointerCapture !== "function") {
        Element.prototype.setPointerCapture = () => {};
      }
      if (typeof Element.prototype.releasePointerCapture !== "function") {
        Element.prototype.releasePointerCapture = () => {};
      }
      if (typeof Element.prototype.scrollIntoView !== "function") {
        Element.prototype.scrollIntoView = () => {};
      }
    }
  });

  beforeEach(() => {
    window.localStorage.clear();
    document.documentElement.removeAttribute("data-theme");
    document.documentElement.removeAttribute("data-density");
  });

  it("allows changing theme, density, and explicit time zone", async () => {
    const user = userEvent.setup();

    const { container } = render(
      <UgglaAppProvider
        wsClient={createStubWsClient()}
        initialSession={AUTHENTICATED_SESSION}
        initialPolicyLock={UNLOCKED_POLICY}
      >
        <SettingsView />
        <SettingsStateProbe />
      </UgglaAppProvider>,
    );

    expect(screen.getByTestId("probe-theme")).toHaveTextContent("light");
    expect(screen.getByTestId("probe-density")).toHaveTextContent("comfortable");
    expect(screen.getByTestId("probe-timezone")).toHaveTextContent("UTC");

    // Theme selector -> high-contrast
    const themeTrigger = screen.getByRole("combobox", { name: /theme/i });
    await user.click(themeTrigger);
    await user.click(await screen.findByRole("option", { name: /high-contrast/i }));

    await waitFor(() => {
      expect(screen.getByTestId("probe-theme")).toHaveTextContent("high-contrast");
    });
    expect(document.documentElement.getAttribute("data-theme")).toBe("high-contrast");

    // Density selector -> compact
    const densityTrigger = screen.getByRole("combobox", { name: /density/i });
    await user.click(densityTrigger);
    await user.click(await screen.findByRole("option", { name: /compact/i }));

    await waitFor(() => {
      expect(screen.getByTestId("probe-density")).toHaveTextContent("compact");
    });

    // Time zone selector -> America/New_York
    const tzTrigger = screen.getByRole("combobox", { name: /time zone/i });
    await user.click(tzTrigger);
    await user.click(await screen.findByRole("option", { name: /America\/New_York/i }));

    await waitFor(() => {
      expect(screen.getByTestId("probe-timezone")).toHaveTextContent("America/New_York");
    });
    expect(screen.getByTestId("timezone-preview")).toHaveTextContent(/\b(EST|EDT|GMT-[45])\b/);

    const results = await axe.run(container);
    expect(results.violations).toEqual([]);
  });

  it("renders enabled surface switches when policy locks are false and saves a change", async () => {
    const user = userEvent.setup();
    const sent: unknown[] = [];
    // The server remembers what was saved, as the real one does.
    let policy = UNLOCKED_POLICY;
    const fetchMock = vi.fn<FetchLike>((input, init) => {
      const url = getRequestUrl(input);
      if (url.endsWith("/v1/surfaces/enable")) {
        const body = JSON.parse(typeof init?.body === "string" ? init.body : "null") as {
          enabled: boolean;
        };
        sent.push(body);
        policy = { ...policy, settings: { ...policy.settings, local_pc_enabled: body.enabled } };
        return Promise.resolve(
          new Response(JSON.stringify({ surface: "local_pc", enabled: false }), {
            status: 200,
            headers: { "Content-Type": "application/json" },
          }),
        );
      }
      return Promise.resolve(
        new Response(JSON.stringify(policy), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      );
    });

    render(
      <UgglaAppProvider
        apiClient={createApiClient({ fetchImpl: fetchMock })}
        wsClient={createStubWsClient()}
        initialSession={AUTHENTICATED_SESSION}
        initialPolicyLock={UNLOCKED_POLICY}
      >
        <SettingsView />
      </UgglaAppProvider>,
    );

    await user.click(screen.getByRole("button", { name: /surfaces/i }));
    const localPcSwitch = screen.getByRole("switch", { name: /local pc/i });
    const cloudSttSwitch = screen.getByRole("switch", { name: /cloud speech-to-text/i });
    const verifiedMarketplaceSwitch = screen.getByRole("switch", {
      name: /require verified marketplace/i,
    });
    // Surfaces that are not built yet are not offered (spec 011 US1, US2, US4 deferred).
    expect(screen.queryByRole("switch", { name: /chrome extension/i })).toBeNull();
    expect(screen.queryByRole("switch", { name: /windows guest/i })).toBeNull();

    expect(localPcSwitch).not.toBeDisabled();
    expect(localPcSwitch).toBeChecked();
    expect(cloudSttSwitch).not.toBeDisabled();
    expect(cloudSttSwitch).toBeChecked();
    expect(verifiedMarketplaceSwitch).not.toBeDisabled();
    expect(verifiedMarketplaceSwitch).not.toBeChecked();

    await user.click(localPcSwitch);
    await waitFor(() => {
      expect(sent).toContainEqual({ surface: "local_pc", enabled: false });
    });
    await waitFor(() => {
      expect(localPcSwitch).not.toBeChecked();
    });
    expect(screen.queryByText(/Locked by policy: EnterprisePolicyLock/i)).not.toBeInTheDocument();
  });

  it("fetches GET /v1/policy/lock and disables locked switches with PolicyLockIndicator (T018)", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn<FetchLike>((input) => {
      const url = getRequestUrl(input);
      if (url.endsWith("/v1/policy/lock")) {
        return Promise.resolve(
          new Response(JSON.stringify(LOCKED_POLICY), {
            status: 200,
            headers: { "Content-Type": "application/json" },
          }),
        );
      }
      return Promise.resolve(new Response(JSON.stringify({ error: "Not found" }), { status: 404 }));
    });

    const api = createApiClient({ fetchImpl: fetchMock });

    const { container } = render(
      <UgglaAppProvider
        apiClient={api}
        wsClient={createStubWsClient()}
        initialSession={AUTHENTICATED_SESSION}
      >
        <SettingsView />
      </UgglaAppProvider>,
    );

    await user.click(screen.getByRole("button", { name: /surfaces/i }));
    const localPcSwitch = await screen.findByRole("switch", { name: /local pc/i });
    const cloudSttSwitch = screen.getByRole("switch", { name: /cloud speech-to-text/i });
    const verifiedMarketplaceSwitch = screen.getByRole("switch", {
      name: /require verified marketplace/i,
    });

    await waitFor(() => {
      expect(localPcSwitch).toBeDisabled();
    });
    expect(cloudSttSwitch).toBeDisabled();
    expect(verifiedMarketplaceSwitch).toBeDisabled();
    expect(verifiedMarketplaceSwitch).toBeChecked();

    const lockIndicators = screen.getAllByText(/Locked by policy: EnterprisePolicyLock/i);
    expect(lockIndicators).toHaveLength(3);

    // Attempting to click a locked switch must not enable or toggle it
    await user.click(localPcSwitch);
    expect(localPcSwitch).not.toBeChecked();

    const results = await axe.run(container);
    expect(results.violations).toEqual([]);
  });

  it("shows one section at a time and lists the bots and models", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn<FetchLike>((input) => {
      const url = getRequestUrl(input);
      const json = (body: unknown): Promise<Response> =>
        Promise.resolve(
          new Response(JSON.stringify(body), {
            status: 200,
            headers: { "Content-Type": "application/json" },
          }),
        );
      if (url.endsWith("/v1/bots")) {
        return json([
          {
            id: "11111111-1111-4111-8111-111111111111",
            org_id: "22222222-2222-4222-8222-222222222222",
            name: "Linger",
            state: "active",
            config: { model: "model-a" },
            created_at: "2026-12-09T10:00:00Z",
          },
        ]);
      }
      if (url.includes("/v1/models")) {
        return json({
          provider: "fake",
          models: [{ id: "model-a" }, { id: "model-b" }],
          default_model: "model-a",
          detected: true,
        });
      }
      return Promise.resolve(new Response(JSON.stringify({ error: "Not found" }), { status: 404 }));
    });
    const api = createApiClient({ fetchImpl: fetchMock });

    render(
      <UgglaAppProvider
        apiClient={api}
        wsClient={createStubWsClient()}
        initialSession={AUTHENTICATED_SESSION}
        initialPolicyLock={UNLOCKED_POLICY}
      >
        <SettingsView />
      </UgglaAppProvider>,
    );

    expect(screen.queryByRole("switch", { name: /local pc/i })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /computers/i }));
    expect((await screen.findAllByText("Linger")).length).toBeGreaterThan(0);
    expect(screen.getByText("Ready")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /^models/i }));
    expect(await screen.findByText("model-b")).toBeInTheDocument();
    expect(screen.getByText("Default")).toBeInTheDocument();
  });

  it("lets the user choose among the 4 unified appearance looks in Display & localization preferences", async () => {
    const user = userEvent.setup();
    const api = createApiClient({
      fetchImpl: () => Promise.resolve(new Response("{}", { status: 200 })),
    });

    render(
      <UgglaAppProvider
        apiClient={api}
        wsClient={createStubWsClient()}
        initialSession={AUTHENTICATED_SESSION}
        initialPolicyLock={UNLOCKED_POLICY}
      >
        <SettingsView />
      </UgglaAppProvider>,
    );

    const lookCombo = screen.getByRole("combobox", { name: /appearance look/i });
    await user.click(lookCombo);
    await user.click(await screen.findByRole("option", { name: /nordic fjord/i }));
    expect(document.documentElement).toHaveAttribute("data-look", "fjord");
    expect(document.documentElement).toHaveAttribute("data-wallpaper", "fjord");
    expect(localStorage.getItem("uggla.look")).toBe("fjord");

    await user.click(lookCombo);
    await user.click(await screen.findByRole("option", { name: /obsidian pearl/i }));
    expect(document.documentElement).toHaveAttribute("data-look", "obsidian");
    expect(document.documentElement).toHaveAttribute("data-wallpaper", "obsidian");
  });
});
