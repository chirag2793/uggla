import { QueryClient } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { UgglaApiClient } from "../../api/client";
import type {
  BotRecord,
  ConnectorGrantView,
  ConnectorListingView,
  PolicyLockState,
  UiSession,
} from "../../api/types";
import { UgglaAppProvider } from "../../state/sessionStore";
import { ConnectorsView } from "./ConnectorsView";

beforeAll(() => {
  if (typeof HTMLElement.prototype.scrollIntoView !== "function") {
    HTMLElement.prototype.scrollIntoView = vi.fn();
  }
  if (typeof HTMLElement.prototype.hasPointerCapture !== "function") {
    HTMLElement.prototype.hasPointerCapture = () => false;
  }
  if (typeof HTMLElement.prototype.releasePointerCapture !== "function") {
    HTMLElement.prototype.releasePointerCapture = vi.fn();
  }
});

const TEST_SESSION: UiSession = {
  authenticated: true,
  edition: "hosted",
  subject_id: "11111111-1111-1111-1111-111111111111",
  org_id: "22222222-2222-2222-2222-222222222222",
  display_name: "Ada Lovelace",
  roles: ["admin"],
  device_id: "dev-1",
  device_bound: true,
  csrf_token: "csrf-test-token",
  expires_at: "2026-12-08T00:00:00Z",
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
    chrome_ext_enabled: true,
    cloud_stt_enabled: true,
  },
};

const LOCKED_MARKETPLACE_POLICY: PolicyLockState = {
  lock: {
    disable_local_pc: false,
    disable_chrome_ext: false,
    require_verified_marketplace: true,
    disable_cloud_stt: false,
  },
  settings: {
    local_pc_enabled: true,
    chrome_ext_enabled: true,
    cloud_stt_enabled: true,
  },
};

const SAMPLE_CONNECTORS: ConnectorListingView[] = [
  {
    id: "conn-verified-1",
    connector_id: "github",
    version: "1.4.0",
    publisher: "Uggla Verified",
    review_status: "verified",
    visibility: "first_party",
    trust: "verified",
    install_state: "connected",
    permissions: ["repo:read", "issues:write"],
    tools: ["get_issue", "create_issue"],
    created_at: "2026-12-01T12:00:00Z",
  },
  {
    id: "conn-unverified-2",
    install_id: "install-2",
    connector_id: "community-webhook-relay",
    version: "0.3.1",
    publisher: "Community Publisher",
    review_status: "unreviewed",
    visibility: "public",
    trust: "unverified",
    install_state: "installed",
    permissions: ["net:egress"],
    tools: ["send_webhook"],
    created_at: "2026-12-05T15:00:00Z",
  },
];

const SAMPLE_BOTS: BotRecord[] = [
  {
    id: "bot-1111-1111-1111-111111111111",
    org_id: "22222222-2222-2222-2222-222222222222",
    name: "TriageBot",
    owner_subject: "11111111-1111-1111-1111-111111111111",
    config: {},
    state: "active",
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T00:00:00Z",
  },
];

function renderConnectorsView(
  apiClient: UgglaApiClient,
  policyLock: PolicyLockState = UNLOCKED_POLICY,
): ReturnType<typeof render> {
  const queryClient = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
    },
  });

  return render(
    <UgglaAppProvider
      apiClient={apiClient}
      initialSession={TEST_SESSION}
      initialPolicyLock={policyLock}
      queryClient={queryClient}
    >
      <ConnectorsView />
    </UgglaAppProvider>,
  );
}

describe("ConnectorsView", () => {
  it("shows a catalog of app cards with names, a connected count, and categories", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listConnectors").mockResolvedValue(SAMPLE_CONNECTORS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);

    const { container } = renderConnectorsView(api);

    expect(await screen.findByRole("heading", { name: "GitHub" })).toBeInTheDocument();
    // Connectors this build does not know get a readable name from their id.
    expect(screen.getByRole("heading", { name: "Community Webhook Relay" })).toBeInTheDocument();
    expect(screen.getByText("1 connected")).toBeInTheDocument();
    // Apps are grouped by what they do.
    expect(screen.getByRole("heading", { name: "Developer tools" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Manage GitHub" })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Connect Community Webhook Relay" }),
    ).toBeInTheDocument();

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  });

  it("filters by search and category", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listConnectors").mockResolvedValue(SAMPLE_CONNECTORS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    const user = userEvent.setup();
    renderConnectorsView(api);

    await screen.findByRole("heading", { name: "GitHub" });
    await user.type(screen.getByRole("searchbox", { name: /Search apps/i }), "webhook");
    expect(screen.queryByRole("heading", { name: "GitHub" })).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Community Webhook Relay" })).toBeInTheDocument();

    await user.clear(screen.getByRole("searchbox", { name: /Search apps/i }));
    await user.click(screen.getByRole("button", { name: "Design & Creative" }));
    expect(screen.queryByRole("heading", { name: "GitHub" })).not.toBeInTheDocument();
    expect(screen.getByText(/No connectors available/i)).toBeInTheDocument();
  });

  it("can show only the apps that are connected", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listConnectors").mockResolvedValue(SAMPLE_CONNECTORS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    const user = userEvent.setup();
    renderConnectorsView(api);

    await screen.findByRole("heading", { name: "Community Webhook Relay" });
    await user.click(screen.getByRole("switch", { name: "Connected only" }));
    expect(screen.getByRole("heading", { name: "GitHub" })).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: "Community Webhook Relay" }),
    ).not.toBeInTheDocument();
  });

  it("shows trust, review status, install state and permissions in the detail dialog", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listConnectors").mockResolvedValue(SAMPLE_CONNECTORS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    const user = userEvent.setup();
    renderConnectorsView(api);

    await user.click(
      await screen.findByRole("button", { name: "Connect Community Webhook Relay" }),
    );
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("net:egress")).toBeInTheDocument();
    expect(within(dialog).getByText("Unverified")).toBeInTheDocument();
    expect(within(dialog).getByText(/unreviewed/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/installed/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/not verified by Uggla/i)).toBeInTheDocument();
  });

  it("starts one-click OAuth with the client id and opens the provider", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listConnectors").mockResolvedValue(SAMPLE_CONNECTORS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    const installSpy = vi.spyOn(api, "installConnector");
    const startSpy = vi.spyOn(api, "startConnectorOAuth").mockResolvedValue({
      authorization_url: "https://github.com/login/oauth/authorize?state=x",
      redirect_uri: "http://127.0.0.1:8081/v1/oauth/callback",
    });
    const openSpy = vi.spyOn(window, "open").mockReturnValue(null);
    const user = userEvent.setup();
    renderConnectorsView(api);

    await user.click(
      await screen.findByRole("button", { name: "Connect Community Webhook Relay" }),
    );
    const dialog = await screen.findByRole("dialog");
    const connect = within(dialog).getByRole("button", { name: "Connect" });
    expect(connect).toBeDisabled();
    await user.type(within(dialog).getByLabelText(/OAuth client ID/i), "my-client");
    await user.type(within(dialog).getByLabelText(/Client secret/i), "s3cret");
    await user.click(connect);

    await waitFor(() => {
      expect(startSpy).toHaveBeenCalledWith("install-2", {
        client_id: "my-client",
        client_secret: "s3cret",
      });
    });
    // Already installed: no second install.
    expect(installSpy).not.toHaveBeenCalled();
    expect(openSpy).toHaveBeenCalledWith(
      "https://github.com/login/oauth/authorize?state=x",
      "_blank",
      "noopener",
    );
  });

  it("disables unverified connectors with a visible policy lock when require_verified_marketplace is true", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listConnectors").mockResolvedValue(SAMPLE_CONNECTORS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);

    const { container } = renderConnectorsView(api, LOCKED_MARKETPLACE_POLICY);

    await screen.findByRole("heading", { name: "Community Webhook Relay" });
    const unverifiedCard = screen
      .getByRole("heading", { name: "Community Webhook Relay" })
      .closest("article");
    if (!unverifiedCard) {
      throw new Error("Expected unverified connector card");
    }
    expect(
      within(unverifiedCard).getByRole("button", { name: /Connect Community Webhook Relay/i }),
    ).toBeDisabled();
    expect(within(unverifiedCard).getByText(/Locked by policy:/i)).toBeInTheDocument();
    expect(within(unverifiedCard).getByText(/enforced server-side/i)).toBeInTheDocument();

    expect(screen.getByRole("button", { name: "Manage GitHub" })).toBeEnabled();

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  });

  it("grants connector access to a bot and revokes via ConfirmDialog", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listConnectors").mockResolvedValue(SAMPLE_CONNECTORS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);

    const grantView: ConnectorGrantView = {
      id: "cgrant-1",
      org_id: "22222222-2222-2222-2222-222222222222",
      install_id: "conn-verified-1",
      bot_id: "bot-1111-1111-1111-111111111111",
      tools_allowed: ["get_issue", "create_issue"],
      granted_by: "11111111-1111-1111-1111-111111111111",
      revoked_at: null,
      created_at: "2026-12-07T10:40:00Z",
    };

    const grantSpy = vi.spyOn(api, "grantConnector").mockResolvedValue(grantView);
    const revokeSpy = vi.spyOn(api, "revokeConnectorGrant").mockResolvedValue(undefined);

    const user = userEvent.setup();
    renderConnectorsView(api);

    await user.click(await screen.findByRole("button", { name: "Manage GitHub" }));
    const detail = await screen.findByRole("dialog");

    await user.click(within(detail).getByRole("combobox", { name: /Target bot/i }));
    await user.click(screen.getByRole("option", { name: "TriageBot" }));
    await user.click(within(detail).getByRole("button", { name: /Grant access/i }));

    await waitFor(() => {
      expect(grantSpy).toHaveBeenCalledWith("conn-verified-1", {
        bot_id: "bot-1111-1111-1111-111111111111",
        tools_allowed: ["get_issue", "create_issue"],
      });
    });

    expect((await screen.findAllByText(/cgrant-1/)).length).toBeGreaterThanOrEqual(1);

    // Revoke requires confirmation.
    await user.click(screen.getByRole("button", { name: /Revoke access/i }));
    expect(revokeSpy).not.toHaveBeenCalled();

    const dialogs = await screen.findAllByRole("dialog");
    const confirm = dialogs[dialogs.length - 1];
    if (!confirm) {
      throw new Error("Expected confirm dialog");
    }
    await user.click(within(confirm).getByRole("button", { name: /Confirm/i }));

    await waitFor(() => {
      expect(revokeSpy).toHaveBeenCalledWith("conn-verified-1", "cgrant-1");
    });

    expect(await screen.findByText(/Connector grant revoked/i)).toBeInTheDocument();
  });

  it("adds a server by URL and then manages it by its own name", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    const added: ConnectorListingView = {
      id: "listing-9",
      install_id: "install-9",
      connector_id: "custom-notes-1a2b",
      name: "My Notes",
      added_by_you: true,
      version: "1.0.0",
      publisher: "added-by-owner",
      review_status: "unreviewed",
      visibility: "org",
      trust: "unverified",
      install_state: "installed",
      permissions: [],
      tools: ["list_notes", "write_note"],
      created_at: "2026-12-05T15:00:00Z",
    };
    vi.spyOn(api, "listConnectors").mockResolvedValueOnce([]).mockResolvedValue([added]);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    const view = {
      install_id: "install-9",
      connector_id: "custom-notes-1a2b",
      tools: [
        { name: "list_notes", description: "List", read_only: true },
        { name: "write_note", description: "Write", read_only: false },
      ],
      changed: ["write_note"],
    };
    const add = vi.spyOn(api, "addMcpServer").mockResolvedValue(view);
    const refresh = vi.spyOn(api, "refreshMcpServer").mockResolvedValue(view);
    const remove = vi.spyOn(api, "removeConnector").mockResolvedValue({});
    const user = userEvent.setup();
    render(
      <UgglaAppProvider
        apiClient={api}
        initialSession={{ ...TEST_SESSION, edition: "local" }}
        initialPolicyLock={UNLOCKED_POLICY}
        queryClient={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <ConnectorsView />
      </UgglaAppProvider>,
    );

    await user.click(await screen.findByRole("button", { name: "Add your own server" }));
    const form = await screen.findByRole("dialog");
    // Too long is said, not silently cut.
    await user.type(within(form).getByLabelText("Name"), "n".repeat(41));
    await user.type(within(form).getByLabelText("Server URL"), "https://notes.example.com/mcp");
    expect(within(form).getByText("Use at most 40 characters.")).toBeInTheDocument();
    expect(within(form).getByRole("button", { name: "Add server" })).toBeDisabled();
    await user.clear(within(form).getByLabelText("Name"));
    await user.clear(within(form).getByLabelText("Server URL"));
    await user.type(within(form).getByLabelText("Name"), "My Notes");
    await user.type(within(form).getByLabelText("Server URL"), "https://notes.example.com/mcp");
    await user.type(within(form).getByLabelText(/Access token/), "tok");
    await user.click(within(form).getByRole("button", { name: "Add server" }));
    await waitFor(() => {
      expect(add).toHaveBeenCalledWith({
        name: "My Notes",
        url: "https://notes.example.com/mcp",
        token: "tok",
      });
    });
    expect(await screen.findByText(/Added My Notes with 2 tools/)).toBeInTheDocument();

    await user.click(await screen.findByRole("button", { name: "Manage My Notes" }));
    let dialog = await screen.findByRole("dialog");
    expect(within(dialog).queryByLabelText(/OAuth client ID/)).not.toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Refresh tools" }));
    expect(await screen.findByText("1 tool accepted as changed.")).toBeInTheDocument();
    expect(refresh).toHaveBeenCalledWith("install-9");

    await user.click(screen.getByRole("button", { name: "Manage My Notes" }));
    dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Remove server" }));
    await waitFor(() => {
      expect(remove).toHaveBeenCalledWith("install-9");
    });
  });
});
