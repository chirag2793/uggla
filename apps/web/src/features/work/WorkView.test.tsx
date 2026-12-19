import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { IntlProvider } from "react-intl";
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from "vitest";
import { createApiClient, type NotificationView, type UgglaApiClient } from "../../api/client";
import type { UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketLike } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import { WorkView } from "./WorkView";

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

function note(id: string, title: string, read = false): NotificationView {
  return {
    id,
    bot_id: "bot-1",
    bot_name: "Atlas",
    title,
    message: "Done",
    created_at: "2026-12-12T10:00:00Z",
    read,
    delivered: ["app"],
  };
}

function mount(api: UgglaApiClient): void {
  const ws = new UgglaWsClient({
    url: "ws://x",
    webSocketFactory: () => ({ readyState: 0, send() {}, close() {} }) as unknown as WebSocketLike,
  });
  render(
    <IntlProvider locale="en">
      <UgglaAppProvider
        apiClient={api}
        wsClient={ws}
        initialSession={SESSION}
        initialPolicyLock={null}
      >
        <WorkView />
      </UgglaAppProvider>
    </IntlProvider>,
  );
}

/** The tab was hidden and comes back: the poller refetches (the jitter is pinned to 0). */
function comeBack(): void {
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

function stub(): {
  readonly api: UgglaApiClient;
  readonly listNotifications: MockInstance<UgglaApiClient["listNotifications"]>;
  readonly getChannels: MockInstance<UgglaApiClient["getChannels"]>;
} {
  const api = createApiClient({ baseUrl: "http://api.test" });
  const listNotifications = vi
    .spyOn(api, "listNotifications")
    .mockResolvedValue([note("n1", "First")]);
  vi.spyOn(api, "listWorkItems").mockResolvedValue([
    {
      id: "w1",
      bot_id: "bot-1",
      title: "Follow up",
      status: "waiting",
      created_at: "2026-12-12T10:00:00Z",
      updated_at: "2026-12-12T10:00:00Z",
    },
  ]);
  const getChannels = vi.spyOn(api, "getChannels").mockResolvedValue({});
  vi.spyOn(api, "listBots").mockResolvedValue([]);
  return { api, listNotifications, getChannels };
}

describe("WorkView reliability", () => {
  beforeEach(() => {
    vi.spyOn(Math, "random").mockReturnValue(0);
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("keeps unsaved edits in the channels form when it refetches", async () => {
    const { api, getChannels } = stub();
    mount(api);
    const host = await screen.findByLabelText("Email SMTP host");
    await userEvent.type(host, "smtp.example.com");

    comeBack();
    await waitFor(() => {
      expect(getChannels).toHaveBeenCalledTimes(2);
    });
    // The refetch landed (the other lists were replaced too) and left what was typed alone.
    await screen.findByText(/Atlas: First/);
    expect(screen.getByLabelText("Email SMTP host")).toHaveValue("smtp.example.com");
  });

  it("takes the server's channels again once the edits are saved", async () => {
    const { api, getChannels } = stub();
    vi.spyOn(api, "putChannels").mockResolvedValue({
      email: { host: "smtp.example.com", port: 25, from: "", to: "" },
    });
    mount(api);
    await userEvent.type(await screen.findByLabelText("Email SMTP host"), "smtp.example.com");
    await userEvent.click(screen.getByRole("button", { name: "Save channels" }));
    expect(await screen.findByText("Saved.")).toBeInTheDocument();

    getChannels.mockResolvedValue({
      email: { host: "from-server.example", port: 25, from: "", to: "" },
    });
    comeBack();
    await waitFor(() => {
      expect(screen.getByLabelText("Email SMTP host")).toHaveValue("from-server.example");
    });
  });

  it("drops an old answer that arrives after a newer one", async () => {
    const { api, listNotifications } = stub();
    let releaseOld: (value: NotificationView[]) => void = () => undefined;
    listNotifications
      .mockImplementationOnce(
        () =>
          new Promise<NotificationView[]>((resolve) => {
            releaseOld = resolve;
          }),
      )
      .mockResolvedValue([note("n2", "Newer")]);
    mount(api);
    comeBack(); // the second request overtakes the first
    expect(await screen.findByText(/Atlas: Newer/)).toBeInTheDocument();

    await act(async () => {
      releaseOld([note("n1", "Older")]);
      await Promise.resolve();
    });
    expect(screen.getByText(/Atlas: Newer/)).toBeInTheDocument();
    expect(screen.queryByText(/Atlas: Older/)).not.toBeInTheDocument();
  });

  it("says so when the test message, mark done or mark read fails, and does not throw", async () => {
    const { api } = stub();
    vi.spyOn(api, "testNotification").mockRejectedValue(new Error("SMTP refused"));
    vi.spyOn(api, "updateWorkItem").mockRejectedValue(new Error("Task is locked"));
    vi.spyOn(api, "markNotificationRead").mockRejectedValue(new Error("Offline"));
    mount(api);

    await userEvent.click(await screen.findByRole("button", { name: "Send a test" }));
    expect(await screen.findByText("SMTP refused")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Mark done" }));
    expect(await screen.findByText("Task is locked")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Mark read" }));
    expect(await screen.findByText("Offline")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Offline");
  });
});
