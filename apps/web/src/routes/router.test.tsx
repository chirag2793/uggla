import { setInterfaceMode } from "../state/interfaceMode";
import type * as React from "react";
import { RouterProvider, createMemoryHistory } from "@tanstack/react-router";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { createApiClient, type FetchLike } from "../api/client";
import type { PolicyLockState, UiSession } from "../api/types";
import { UgglaWsClient, type WebSocketFactory, type WebSocketLike } from "../api/wsClient";
import { UgglaAppProvider, useUgglaApp } from "../state/sessionStore";
import { createAppRouter } from "./router";

const UNAUTHENTICATED_SESSION: UiSession = {
  authenticated: false,
  edition: "local",
  subject_id: null,
  org_id: null,
  display_name: null,
  roles: [],
  device_id: null,
  device_bound: false,
  csrf_token: null,
  expires_at: null,
};

const ADMIN_SESSION: UiSession = {
  authenticated: true,
  edition: "hosted",
  subject_id: "00000000-0000-0000-0000-000000000101",
  org_id: "00000000-0000-0000-0000-000000000202",
  display_name: "Ada Lovelace",
  roles: ["admin", "operator"],
  device_id: "dev-macbook-01",
  device_bound: true,
  csrf_token: "csrf-router-123",
  expires_at: "2026-12-08T00:00:00Z",
};

const VIEWER_SESSION: UiSession = {
  authenticated: true,
  edition: "hosted",
  subject_id: "00000000-0000-0000-0000-000000000102",
  org_id: "00000000-0000-0000-0000-000000000202",
  display_name: "Grace Viewer",
  roles: ["viewer"],
  device_id: "dev-linux-02",
  device_bound: true,
  csrf_token: "csrf-viewer-456",
  expires_at: "2026-12-08T00:00:00Z",
};

const DEFAULT_POLICY_LOCK: PolicyLockState = {
  lock: {
    disable_local_pc: false,
    disable_chrome_ext: false,
    require_verified_marketplace: false,
    disable_cloud_stt: false,
  },
  settings: {
    local_pc_enabled: true,
    chrome_ext_enabled: true,
    cloud_stt_enabled: false,
  },
};

class MockWsSocket implements WebSocketLike {
  readyState = 3;
  send = vi.fn();
  close = vi.fn();
  onopen: ((event: unknown) => void) | null = null;
  onclose: ((event: unknown) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
}

function createControllableWsClient(): {
  wsClient: UgglaWsClient;
  getSockets: () => MockWsSocket[];
} {
  const sockets: MockWsSocket[] = [];
  const webSocketFactory: WebSocketFactory = () => {
    const sock = new MockWsSocket();
    sockets.push(sock);
    return sock;
  };
  const wsClient = new UgglaWsClient({
    url: "ws://localhost/v1/ws",
    baseDelayMs: 60_000,
    webSocketFactory,
  });
  return { wsClient, getSockets: () => sockets };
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

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function createMockFetch(options: { force401OnBots?: boolean } = {}): FetchLike {
  return vi.fn<FetchLike>((input, init) => {
    const url = getRequestUrl(input);
    if (url.endsWith("/auth/session")) {
      return Promise.resolve(jsonResponse(ADMIN_SESSION));
    }
    if (url.endsWith("/auth/logout") && init?.method === "POST") {
      return Promise.resolve(jsonResponse({ revoked: true }));
    }
    if (url.endsWith("/v1/policy/lock")) {
      return Promise.resolve(jsonResponse(DEFAULT_POLICY_LOCK));
    }
    if (url.endsWith("/v1/bots")) {
      if (options.force401OnBots) {
        return Promise.resolve(jsonResponse({ error: "Session expired" }, 401));
      }
      return Promise.resolve(jsonResponse([]));
    }
    if (url.endsWith("/v1/approvals")) {
      return Promise.resolve(jsonResponse([]));
    }
    if (url.endsWith("/v1/routines")) {
      return Promise.resolve(jsonResponse([]));
    }
    if (url.endsWith("/v1/usage")) {
      return Promise.resolve(jsonResponse([]));
    }
    if (url.endsWith("/v1/usage/limits")) {
      return Promise.resolve(
        jsonResponse({
          budgets: [],
          usage_summary: {
            total_records: 0,
            total_cost_micro_eur: 0,
            cost_figure_kind: "provider_reported",
          },
          fallback_chain: { user_approved: false, chain: [] },
        }),
      );
    }
    if (url.endsWith("/v1/secrets")) {
      return Promise.resolve(jsonResponse([]));
    }
    if (url.endsWith("/v1/connectors")) {
      return Promise.resolve(jsonResponse([]));
    }
    return Promise.resolve(jsonResponse([]));
  });
}

class StubGlobalWebSocket {
  readyState = 3;
  onopen: ((ev: unknown) => void) | null = null;
  onclose: ((ev: unknown) => void) | null = null;
  onerror: ((ev: unknown) => void) | null = null;
  onmessage: ((ev: { data: unknown }) => void) | null = null;
  send(): void {}
  close(): void {
    this.readyState = 3;
  }
}

describe("AppShell and createAppRouter", () => {
  beforeEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    vi.stubGlobal("WebSocket", StubGlobalWebSocket);
    vi.stubGlobal("scrollTo", vi.fn());
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("shows only the sign-in page when unauthenticated, with no app header", async () => {
    const { wsClient } = createControllableWsClient();
    const apiClient = createApiClient({ fetchImpl: createMockFetch() });
    const history = createMemoryHistory({ initialEntries: ["/"] });

    render(
      <App
        history={history}
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={UNAUTHENTICATED_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      />,
    );

    expect(await screen.findByRole("heading", { name: /^sign in$/i })).toBeInTheDocument();
    expect(screen.queryByText("Signed out")).not.toBeInTheDocument();
    expect(screen.queryByTestId("sign-out-button")).not.toBeInTheDocument();
  });

  it("renders Primary navigation, WS status transitions, mobile menu toggle, and sign-out", async () => {
    const user = userEvent.setup();
    const { wsClient, getSockets } = createControllableWsClient();
    const fetchImpl = createMockFetch();
    const apiClient = createApiClient({ fetchImpl });
    const history = createMemoryHistory({ initialEntries: ["/"] });

    render(
      <App
        history={history}
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={ADMIN_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      />,
    );

    expect(await screen.findByRole("navigation", { name: "Primary" })).toBeInTheDocument();
    expect(screen.getByText("Ada Lovelace")).toBeInTheDocument();
    expect(screen.getByTestId("ws-status-badge")).toHaveTextContent(/Connecting|Disconnected/);

    // Transition through connecting -> connected -> reconnecting -> disconnected
    act(() => {
      wsClient.connect();
    });
    expect(screen.getByTestId("ws-status-badge")).toHaveTextContent("Connecting");

    act(() => {
      const sock = getSockets()[0];
      if (sock) {
        sock.readyState = 1;
        sock.onopen?.({});
      }
    });
    expect(screen.getByTestId("ws-status-badge")).toHaveTextContent("Connected");

    act(() => {
      const sock = getSockets()[0];
      if (sock) {
        sock.readyState = 3;
        sock.onclose?.({});
      }
    });
    expect(screen.getByTestId("ws-status-badge")).toHaveTextContent("Reconnecting");

    act(() => {
      wsClient.disconnect();
    });
    expect(screen.getByTestId("ws-status-badge")).toHaveTextContent("Disconnected");

    // Mobile menu toggle
    const navEl = document.getElementById("primary-navigation");
    expect(navEl).toHaveAttribute("data-mobile-open", "false");

    const menuButton = screen.getByRole("button", { name: /open navigation menu/i });
    expect(menuButton).toHaveAttribute("aria-expanded", "false");
    await user.click(menuButton);
    expect(menuButton).toHaveAttribute("aria-expanded", "true");
    expect(navEl).toHaveAttribute("data-mobile-open", "true");

    // The dimmed page beside the drawer closes it, and so does Escape.
    await user.click(screen.getByRole("button", { name: /close navigation menu/i }));
    expect(menuButton).toHaveAttribute("aria-expanded", "false");
    await user.click(menuButton);
    await user.keyboard("{Escape}");
    expect(menuButton).toHaveAttribute("aria-expanded", "false");
    await user.click(menuButton);

    // Clicking a nav link closes the mobile menu
    await user.click(screen.getByTestId("app-account-trigger"));
    await user.click(screen.getByTestId("nav-settings"));
    await waitFor(() => {
      expect(menuButton).toHaveAttribute("aria-expanded", "false");
    });

    // Clicking brand link also closes mobile menu
    await user.click(menuButton);
    expect(menuButton).toHaveAttribute("aria-expanded", "true");
    await user.click(screen.getByRole("link", { name: "Uggla" }));
    expect(menuButton).toHaveAttribute("aria-expanded", "false");

    // Sign out
    const accountButton = screen.getByTestId("app-account-trigger");
    await user.click(accountButton);
    expect(screen.getByTestId("sign-out-button")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(accountButton.closest("details")).not.toHaveAttribute("open");
    await user.click(accountButton);
    const signOutBtn = screen.getByTestId("sign-out-button");
    await user.click(signOutBtn);
    expect(await screen.findByRole("heading", { name: /^sign in$/i })).toBeInTheDocument();
  });

  it("opens notifications panel, displays pushed notifications, navigates via route, and dismisses", async () => {
    const user = userEvent.setup();
    const { wsClient } = createControllableWsClient();
    const apiClient = createApiClient({ fetchImpl: createMockFetch() });
    const router = createAppRouter(createMemoryHistory({ initialEntries: ["/work"] }));

    function NotificationHarness(): React.ReactElement {
      const { pushNotification } = useUgglaApp();
      return (
        <button
          type="button"
          data-testid="push-note-btn"
          onClick={() => {
            pushNotification({
              title: "Budget Alert",
              detail: "Monthly cap reached 90%",
              severity: "warning",
              route: "/usage",
            });
            pushNotification({
              title: "System Info",
              detail: "Worker heartbeat healthy",
              severity: "info",
            });
          }}
        >
          Push notifications
        </button>
      );
    }

    render(
      <UgglaAppProvider
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={ADMIN_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      >
        <RouterProvider router={router} />
        <NotificationHarness />
      </UgglaAppProvider>,
    );

    const toggleBtn = await screen.findByRole("button", { name: /notifications \(0\)/i });
    expect(toggleBtn).toHaveAttribute("aria-expanded", "false");

    // Open empty notifications panel and close it
    await user.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("No notifications.")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /^close$/i }));
    expect(toggleBtn).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("No notifications.")).not.toBeInTheDocument();

    // Push two notifications and open panel
    await user.click(screen.getByTestId("push-note-btn"));
    const updatedToggle = screen.getByRole("button", { name: /notifications \(2\)/i });
    await user.click(updatedToggle);

    expect(screen.getByText("Budget Alert")).toBeInTheDocument();
    expect(screen.getByText("System Info")).toBeInTheDocument();

    // Dismiss one notification
    const dismissButtons = screen.getAllByRole("button", { name: /^dismiss$/i });
    expect(dismissButtons).toHaveLength(2);
    if (dismissButtons[0]) {
      await user.click(dismissButtons[0]);
    }
    expect(screen.getByRole("button", { name: /notifications \(1\)/i })).toBeInTheDocument();

    // Click Open on remaining notification with route -> navigates to /usage and closes panel
    await user.click(screen.getByRole("link", { name: /^open$/i }));
    await waitFor(() => {
      expect(router.state.location.pathname).toBe("/usage");
    });
    expect(screen.queryByRole("region", { name: "Notifications" })).not.toBeInTheDocument();
  });

  it("displays sessionExpired banner on 401 and hides it on /auth", async () => {
    const user = userEvent.setup();
    const { wsClient } = createControllableWsClient();
    const apiClient = createApiClient({
      fetchImpl: createMockFetch({ force401OnBots: true }),
    });
    const router = createAppRouter(createMemoryHistory({ initialEntries: ["/settings"] }));

    function ExpireTrigger(): React.ReactElement {
      const { api } = useUgglaApp();
      return (
        <button
          type="button"
          data-testid="trigger-401"
          onClick={() => {
            void api.listBots().catch(() => {});
          }}
        >
          Trigger 401
        </button>
      );
    }

    render(
      <UgglaAppProvider
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={ADMIN_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      >
        <RouterProvider router={router} />
        <ExpireTrigger />
      </UgglaAppProvider>,
    );

    // The sidebar loads bots on mount, so the 401 can land before the click.
    await user.click(screen.getByTestId("trigger-401"));
    const banners = await screen.findAllByTestId("session-expired-banner");
    expect(banners.length).toBeGreaterThanOrEqual(1);
    expect(banners[0]).toHaveTextContent(/your session has expired/i);

    // Navigating to /auth via the banner link hides the AppShell session-expired banner
    await user.click(screen.getByRole("link", { name: /^sign in$/i }));
    await waitFor(() => {
      expect(screen.getAllByTestId("session-expired-banner")).toHaveLength(1);
    });
  });

  it("renders role-restricted nav badges when role is viewer", async () => {
    // The restricted pages are Advanced ones, which Simple mode leaves out of the nav.
    setInterfaceMode("advanced");
    const { wsClient } = createControllableWsClient();
    const apiClient = createApiClient({ fetchImpl: createMockFetch() });
    const history = createMemoryHistory({ initialEntries: ["/bots"] });

    render(
      <App
        history={history}
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={VIEWER_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      />,
    );

    await screen.findByRole("navigation", { name: "Primary" });
    // Approvals in the rail; Usage and Vault in Settings.
    expect(screen.getAllByLabelText("Role restricted")).toHaveLength(1);
    act(() => {
      history.push("/settings");
    });
    await waitFor(() => {
      expect(screen.getAllByLabelText("Role restricted")).toHaveLength(3);
    });
    setInterfaceMode("simple");
  });

  it("folds the side panel away and brings it back", async () => {
    const user = userEvent.setup();
    const { wsClient } = createControllableWsClient();
    const apiClient = createApiClient({ fetchImpl: createMockFetch() });
    const history = createMemoryHistory({ initialEntries: ["/bots"] });

    const { container } = render(
      <App
        history={history}
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={VIEWER_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      />,
    );

    await screen.findByRole("navigation", { name: "Primary" });
    const shell = container.querySelector(".app-shell");
    expect(shell?.getAttribute("data-nav")).toBe("open");
    await user.click(screen.getByRole("button", { name: "Hide the side panel" }));
    expect(shell?.getAttribute("data-nav")).toBe("collapsed");
    await user.click(screen.getByRole("button", { name: "Show the side panel" }));
    expect(shell?.getAttribute("data-nav")).toBe("open");
  });

  it("closes the account menu once a page is picked, folded panel too", async () => {
    const user = userEvent.setup();
    const { wsClient } = createControllableWsClient();
    const apiClient = createApiClient({ fetchImpl: createMockFetch() });
    const history = createMemoryHistory({ initialEntries: ["/usage"] });
    setInterfaceMode("advanced");

    const { container } = render(
      <App
        history={history}
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={ADMIN_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      />,
    );

    await screen.findByRole("navigation", { name: "Primary" });
    await user.click(screen.getByRole("button", { name: "Hide the side panel" }));
    const account = container.querySelector<HTMLDetailsElement>("details.app-nav__account");
    await user.click(screen.getByTestId("app-account-trigger"));
    expect(account?.open).toBe(true);
    // Settings, the theme and Log out: the pages themselves are in the rail.
    expect(within(screen.getByTestId("app-account-menu")).getAllByRole("link")).toHaveLength(2);
    await user.click(screen.getByTestId("nav-settings"));
    expect(account?.open).toBe(false);
    expect(await screen.findByRole("link", { name: /Usage/ })).toBeInTheDocument();
    setInterfaceMode("simple");
  });

  it("navigates across all application routes and handles unknown routes", async () => {
    const { wsClient } = createControllableWsClient();
    const apiClient = createApiClient({ fetchImpl: createMockFetch() });
    const router = createAppRouter(createMemoryHistory({ initialEntries: ["/settings"] }));

    render(
      <UgglaAppProvider
        apiClient={apiClient}
        wsClient={wsClient}
        initialSession={ADMIN_SESSION}
        initialPolicyLock={DEFAULT_POLICY_LOCK}
        loginEnabled
      >
        <RouterProvider router={router} />
      </UgglaAppProvider>,
    );

    const routesToVisit: Array<{ path: string; testId: string }> = [
      { path: "/settings", testId: "nav-settings" },
      { path: "/usage", testId: "nav-usage" },
      { path: "/vault", testId: "nav-vault" },
      { path: "/connectors", testId: "nav-connectors" },
      { path: "/approvals", testId: "nav-approvals" },
      { path: "/routines", testId: "nav-routines" },
      { path: "/pages", testId: "nav-pages" },
      { path: "/files", testId: "nav-files" },
      { path: "/memory", testId: "nav-memory" },
      { path: "/skills", testId: "nav-skills" },
      { path: "/bots", testId: "nav-chat" },
      { path: "/chat", testId: "nav-chat" },
      { path: "/liveview", testId: "nav-chat" },
    ];

    for (const entry of routesToVisit) {
      await act(async () => {
        await router.navigate({ to: entry.path });
      });
      await waitFor(() => {
        expect(router.state.location.pathname).toBe(entry.path);
        expect(screen.getByTestId(entry.testId)).toHaveAttribute("aria-current", "page");
      });
    }

    await act(async () => {
      await router.navigate({ to: "/unknown-route-404" });
    });
    expect(
      await screen.findByText(/the requested resource could not be found/i),
    ).toBeInTheDocument();
  });

  it("defaults createAppRouter() to browser history in DOM environment", () => {
    const defaultRouter = createAppRouter();
    expect(defaultRouter).toBeDefined();
  });
});
