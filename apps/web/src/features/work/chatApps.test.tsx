import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { IntlProvider } from "react-intl";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, createApiClient, type ChatAppView, type UgglaApiClient } from "../../api/client";
import type { BotRecord, UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketLike } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import { ChatApps } from "./ChatApps";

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

function show(api: UgglaApiClient): HTMLElement {
  const ws = new UgglaWsClient({
    url: "ws://x",
    webSocketFactory: () => ({ readyState: 0, send() {}, close() {} }) as unknown as WebSocketLike,
  });
  return render(
    <IntlProvider locale="en">
      <UgglaAppProvider
        apiClient={api}
        wsClient={ws}
        initialSession={SESSION}
        initialPolicyLock={null}
      >
        <ChatApps />
      </UgglaAppProvider>
    </IntlProvider>,
  ).container;
}

const BOT = { id: "b1", name: "Pip" } as unknown as BotRecord;
const OFF: ChatAppView = { service: "telegram", connected: false };
const WAITING: ChatAppView = {
  service: "telegram",
  connected: true,
  account: "uggla_bot",
  person: null,
  api_url: null,
  bot_id: "b1",
  approvals: true,
  notifications: true,
  paired: false,
  code: "ABCDEFGH23",
  code_until: "2099-01-01T00:00:00Z",
  trouble: null,
};

function mount(first: ChatAppView): { api: UgglaApiClient; container: HTMLElement } {
  const api = createApiClient({ baseUrl: "http://api.test" });
  vi.spyOn(api, "listBots").mockResolvedValue([BOT]);
  vi.spyOn(api, "listChatApps").mockResolvedValue([first, { service: "slack", connected: false }]);
  return { api, container: show(api) };
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("ChatApps", () => {
  it("connects with a token and shows the code to send", async () => {
    const { api, container } = mount(OFF);
    const save = vi.spyOn(api, "saveChatApp").mockResolvedValue(WAITING);
    const card = within(await screen.findByTestId("chat-app-telegram"));
    await userEvent.click(card.getByText("Telegram"));
    const connect = card.getByRole("button", { name: "Connect" });
    expect(connect).toHaveProperty("disabled", true);
    await userEvent.type(card.getByLabelText("Bot token"), "1:CANARY");
    // Approving from a phone is a choice, not a default.
    const approve = card.getByRole("switch", { name: "Approve actions from this chat" });
    expect(approve.getAttribute("aria-checked")).toBe("false");
    await userEvent.click(approve);
    await userEvent.click(connect);
    expect(save).toHaveBeenCalledWith("telegram", {
      token: "1:CANARY",
      bot_id: "b1",
      approvals: true,
      notifications: true,
      pair_again: false,
    });
    expect(await card.findByText("ABCDEFGH23")).toBeTruthy();
    expect(card.getByLabelText("Bot token")).toHaveProperty("value", "");
    const { violations } = await axe.run(container, {
      rules: { "color-contrast": { enabled: false } },
    });
    expect(violations).toEqual([]);
  });

  it("leads through pairing: a link that brings the code, what went wrong, and the end", async () => {
    const user = userEvent.setup();
    const { api } = mount({ ...WAITING, missed: true });
    const card = within(await screen.findByTestId("chat-app-telegram"));
    expect(card.getByText("Waiting for the code in Telegram")).toBeTruthy();
    expect(card.getByRole("link", { name: "Open Telegram" }).getAttribute("href")).toBe(
      "https://t.me/uggla_bot?start=ABCDEFGH23",
    );
    expect(card.getByText(/it was not the code/)).toBeTruthy();
    await user.click(card.getByRole("button", { name: "Copy code" }));
    expect(await navigator.clipboard.readText()).toBe("ABCDEFGH23");

    vi.spyOn(api, "saveChatApp").mockResolvedValue({ ...WAITING, paired: true, code: null });
    await user.click(card.getByText("Change the settings"));
    await user.click(card.getByRole("button", { name: "Save" }));
    expect(await card.findByText(/Connected\. Write to/)).toBeTruthy();
    expect(card.queryByText("ABCDEFGH23")).toBeNull();
  });

  it("offers a new code when the old one is over", async () => {
    const { api } = mount({ ...WAITING, code: null, code_until: null });
    const save = vi.spyOn(api, "saveChatApp").mockResolvedValue(WAITING);
    const card = within(await screen.findByTestId("chat-app-telegram"));
    await userEvent.click(card.getByRole("button", { name: "Make a new code" }));
    expect(save).toHaveBeenCalledWith("telegram", expect.objectContaining({ pair_again: true }));
    expect(await card.findByText("ABCDEFGH23")).toBeTruthy();
  });

  it("asks Slack users for their member id, and says what went wrong", async () => {
    const { api } = mount(WAITING);
    vi.spyOn(api, "saveChatApp").mockRejectedValue(
      new ApiError(400, "the service does not accept the bot token"),
    );
    const card = within(await screen.findByTestId("chat-app-slack"));
    await userEvent.click(card.getByText("Slack"));
    await userEvent.type(card.getByLabelText("Bot token"), "xoxb-CANARY");
    const connect = card.getByRole("button", { name: "Connect" });
    expect(connect).toHaveProperty("disabled", true);
    await userEvent.type(card.getByLabelText("Your member id in Slack"), "U1");
    await userEvent.click(connect);
    expect((await card.findByRole("alert")).textContent).toContain("does not accept");
  });

  it("leaves the card out where the server has none", async () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    vi.spyOn(api, "listBots").mockResolvedValue([BOT]);
    const list = vi.spyOn(api, "listChatApps").mockRejectedValue(new ApiError(403, "no"));
    show(api);
    await waitFor(() => {
      expect(list).toHaveBeenCalled();
    });
    expect(screen.queryByText("Chat apps")).toBeNull();
  });
});
