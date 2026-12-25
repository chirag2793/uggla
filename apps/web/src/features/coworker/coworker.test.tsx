import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type * as React from "react";
import { IntlProvider } from "react-intl";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { createApiClient, type UgglaApiClient } from "../../api/client";
import type { BotRecord, LabelledBudgetView, RoutineView, UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketLike } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import { NewRoutineForm } from "../routines/NewRoutineForm";
import { WorkView } from "../work/WorkView";
import { AllowSiteCard, parseBlockedSite } from "./AllowSiteCard";
import { CoworkerTab, budgetLevel } from "./CoworkerTab";
import { OAuthSetupGuide, providerOf } from "./OAuthSetupGuide";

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

const BOT = { id: "bot-1", name: "Atlas" } as unknown as BotRecord;

function mount(api: UgglaApiClient, ui: React.ReactElement): void {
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
        {ui}
      </UgglaAppProvider>
    </IntlProvider>,
  );
}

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

afterEach(() => {
  vi.restoreAllMocks();
});

describe("coworker helpers", () => {
  it("reads a blocked site from a step result", () => {
    expect(
      parseBlockedSite(
        "HTTP 403 Blocked by Uggla's network filter: en.wikipedia.org (not allowed by this bot's site list: blocked, or not on the allowlist).",
      ),
    ).toEqual({ host: "en.wikipedia.org", byRule: true });
    expect(
      parseBlockedSite(
        "Blocked by Uggla's network filter: x.com (resolved to a non-public address)",
      ),
    ).toEqual({ host: "x.com", byRule: false });
    expect(
      parseBlockedSite(
        "exit 56: curl: (56) CONNECT tunnel failed, response 403",
        '{"command":"curl -sS https://en.wikipedia.org/wiki/Owl"}',
      ),
    ).toEqual({ host: "en.wikipedia.org", byRule: true });
    expect(parseBlockedSite("ok")).toBeNull();
  });

  it("warns at 80% and pauses at 100%", () => {
    expect(budgetLevel(10, 100)).toBe("ok");
    expect(budgetLevel(80, 100)).toBe("warning");
    expect(budgetLevel(100, 100)).toBe("paused");
    expect(budgetLevel(5, 0)).toBe("ok");
  });

  it("maps connectors to OAuth providers", () => {
    expect(providerOf("gmail")).toBe("google");
    expect(providerOf("slack")).toBe("slack");
    expect(providerOf("notion")).toBeNull();
  });
});

describe("AllowSiteCard", () => {
  it("allows a site for the bot", async () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    const allow = vi
      .spyOn(api, "allowSite")
      .mockResolvedValue({ changed: true, suffix: "wikipedia.org" });
    mount(api, <AllowSiteCard botId="bot-1" host="en.wikipedia.org" byRule />);
    await userEvent.click(screen.getByRole("button", { name: "Allow en.wikipedia.org" }));
    expect(allow).toHaveBeenCalledWith("bot-1", "en.wikipedia.org");
    expect(await screen.findByText(/Allowed wikipedia.org/)).toBeTruthy();
  });

  it("explains an address refusal without an Allow button", () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    mount(api, <AllowSiteCard botId="bot-1" host="x.com" byRule={false} />);
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.getByText(/never allows/)).toBeTruthy();
  });
});

describe("CoworkerTab", () => {
  it("saves the role and a monthly cap, and shows the 80% warning", async () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    vi.spyOn(api, "getBotRole").mockResolvedValue({ job: "", owns: "", escalate_to: "" });
    const budget = {
      id: "b1",
      scope: "bot",
      scope_id: "bot-1",
      period: "monthly",
      cap_micro_eur: 5_000_000,
      spent_micro_eur: 4_200_000,
      on_cap: "stop",
    } as unknown as LabelledBudgetView;
    vi.spyOn(api, "listBudgets").mockResolvedValue([budget]);
    vi.spyOn(api, "listBotEgressRules").mockResolvedValue([]);
    const putRole = vi.spyOn(api, "putBotRole").mockImplementation((_b, r) => Promise.resolve(r));
    const upsert = vi.spyOn(api, "upsertBudget").mockResolvedValue(budget);
    mount(api, <CoworkerTab botId="bot-1" />);
    expect(await screen.findByText(/84% of the monthly cap is used/)).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Job description"), "Support triage");
    await userEvent.click(screen.getByRole("button", { name: "Save role" }));
    expect(putRole).toHaveBeenCalledWith("bot-1", {
      job: "Support triage",
      owns: "",
      escalate_to: "",
    });
    await userEvent.click(screen.getByRole("button", { name: "Save cap" }));
    expect(upsert).toHaveBeenCalledWith(
      expect.objectContaining({ scope: "bot", scope_id: "bot-1", on_cap: "stop" }),
    );
  });
});

describe("WorkView", () => {
  it("lists notifications, tasks and the digest", async () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    vi.spyOn(api, "listNotifications").mockResolvedValue([
      {
        id: "n1",
        bot_id: "bot-1",
        bot_name: "Atlas",
        title: "Report ready",
        message: "Done",
        created_at: "2026-12-12T10:00:00Z",
        read: false,
        delivered: ["app", "slack"],
      },
    ]);
    vi.spyOn(api, "listWorkItems").mockResolvedValue([
      {
        id: "w1",
        bot_id: "bot-1",
        title: "Follow up on Q4",
        status: "waiting",
        waiting_on: "Finance",
        created_at: "2026-12-12T10:00:00Z",
        updated_at: "2026-12-12T10:00:00Z",
      },
    ]);
    vi.spyOn(api, "getChannels").mockResolvedValue({ slack_webhook_url: "\u2026abcd" });
    vi.spyOn(api, "listBots").mockResolvedValue([BOT]);
    vi.spyOn(api, "getBotDigest").mockResolvedValue({
      bot_id: "bot-1",
      since: "2026-12-12T00:00:00Z",
      conversations: ["Q4 report"],
      runs: 3,
      runs_succeeded: 2,
      runs_failed: 1,
      tool_calls: 9,
      cost_micro_eur: 120_000,
      tasks: [],
      notifications: [],
      text: "",
    });
    const send = vi.spyOn(api, "sendBotDigest").mockResolvedValue({ delivered: ["app"] });
    mount(api, <WorkView />);
    expect(await screen.findByText(/Atlas: Report ready/)).toBeTruthy();
    expect(screen.getByText("Follow up on Q4")).toBeTruthy();
    expect(await screen.findByText(/Chats: Q4 report/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Send digest to my channels" }));
    expect(send).toHaveBeenCalledWith("bot-1");
    expect(await screen.findByText("Digest sent to: app")).toBeTruthy();
  });
});

describe("OAuthSetupGuide", () => {
  it("shows the redirect URL and a bundled-app button when the server has one", async () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    vi.spyOn(api, "oauthDefaults").mockResolvedValue({ google: true });
    const use = vi.fn();
    mount(api, <OAuthSetupGuide connectorId="gmail" onUseBundled={use} />);
    expect(screen.getByText("http://api.test/v1/oauth/callback")).toBeTruthy();
    await userEvent.click(
      await screen.findByRole("button", { name: "Connect with the bundled app" }),
    );
    expect(use).toHaveBeenCalled();
  });
});

describe("NewRoutineForm chain", () => {
  it("starts after another routine, stays quiet and names what it hands over", async () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    vi.spyOn(api, "listBots").mockResolvedValue([BOT]);
    const create = vi
      .spyOn(api, "createRoutine")
      .mockResolvedValue({ id: "r2", name: "Tell me" } as unknown as RoutineView);
    const before = { id: "r1", name: "Watch mail" } as unknown as RoutineView;
    const done = vi.fn();
    mount(api, <NewRoutineForm routines={[before]} onCreated={done} onCancel={vi.fn()} />);
    await userEvent.type(screen.getByLabelText("Name"), "Tell me");
    await userEvent.type(screen.getByLabelText("What should the bot do?"), "Write it up");
    await userEvent.click(screen.getByRole("combobox", { name: /^Runs/ }));
    await userEvent.click(await screen.findByRole("option", { name: "After another routine" }));
    const submit = screen.getByRole("button", { name: "Create routine" });
    expect(submit).toHaveProperty("disabled", true);
    await userEvent.click(screen.getByRole("switch", { name: "Watch mail" }));
    await userEvent.click(screen.getByRole("switch", { name: /Stay quiet/ }));
    await userEvent.click(screen.getByText(/Fields for the next routine/));
    await userEvent.click(screen.getByRole("button", { name: "Add a field" }));
    expect(submit).toHaveProperty("disabled", true);
    await userEvent.type(screen.getByLabelText("Name of field 1"), "Mail Count");
    await userEvent.click(submit);
    await waitFor(() => {
      expect(done).toHaveBeenCalled();
    });
    expect(create).toHaveBeenCalledWith(
      expect.objectContaining({
        trigger: {
          kind: "after",
          routines: ["r1"],
          when: "success",
          join: "any",
          quiet: true,
          output: [{ name: "mail_count", type: "text" }],
        },
      }),
    );
  });
});

describe("NewRoutineForm webhook", () => {
  it("creates a webhook routine and shows its URL with the secret hidden", async () => {
    const api = createApiClient({ baseUrl: "http://api.test" });
    vi.spyOn(api, "listBots").mockResolvedValue([BOT]);
    const create = vi
      .spyOn(api, "createRoutine")
      .mockResolvedValue({ id: "r1", name: "On deploy" } as unknown as RoutineView);
    vi.spyOn(api, "getRoutineWebhook").mockResolvedValue({
      path: "/v1/hooks/r1",
      secret: "s3cr3t-value",
    });
    const done = vi.fn();
    mount(api, <NewRoutineForm routines={[]} onCreated={done} onCancel={vi.fn()} />);
    await userEvent.type(screen.getByLabelText("Name"), "On deploy");
    await userEvent.type(screen.getByLabelText("What should the bot do?"), "Check the deploy");
    await waitFor(() => {
      expect(screen.getByRole("combobox", { name: /Runs/ })).toBeTruthy();
    });
    await userEvent.click(screen.getByRole("combobox", { name: /Runs/ }));
    await userEvent.click(await screen.findByRole("option", { name: "When a webhook is called" }));
    await userEvent.click(screen.getByRole("button", { name: "Create routine" }));
    expect(create).toHaveBeenCalledWith(expect.objectContaining({ trigger: { kind: "webhook" } }));
    expect(await screen.findByTestId("webhook-url")).toHaveProperty(
      "textContent",
      "http://api.test/v1/hooks/r1",
    );
    expect(screen.getByTestId("webhook-secret").textContent).not.toContain("s3cr3t");
    await userEvent.click(screen.getByRole("button", { name: "Show secret" }));
    expect(screen.getByTestId("webhook-secret").textContent).toBe("s3cr3t-value");
    await userEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(done).toHaveBeenCalled();
  });
});

describe("WorkView actions", () => {
  function stubbed(): UgglaApiClient {
    const api = createApiClient({ baseUrl: "http://api.test" });
    vi.spyOn(api, "listNotifications").mockResolvedValue([
      {
        id: "n1",
        bot_name: "Atlas",
        title: "Deployed",
        message: "web-shop is live",
        created_at: "2026-12-13T09:00:00Z",
        delivered: ["app"],
        read: false,
      },
    ] as never);
    vi.spyOn(api, "listWorkItems").mockResolvedValue([
      { id: "w1", title: "Chase the invoice", status: "open" },
    ] as never);
    vi.spyOn(api, "getChannels").mockResolvedValue({});
    // The digest card on the page asks for the bots; it has its own tests.
    vi.spyOn(api, "listBots").mockResolvedValue([]);
    return api;
  }

  it("marks a notification read and a task done", async () => {
    const api = stubbed();
    const read = vi.spyOn(api, "markNotificationRead").mockResolvedValue({});
    const update = vi.spyOn(api, "updateWorkItem").mockResolvedValue({} as never);
    mount(api, <WorkView />);
    await userEvent.click(await screen.findByRole("button", { name: "Mark read" }));
    expect(read).toHaveBeenCalledWith("n1");
    await userEvent.click(screen.getByRole("button", { name: "Mark done" }));
    expect(update).toHaveBeenCalledWith("w1", { status: "done" });
  });

  it("saves the email channel and sends a test", async () => {
    const api = stubbed();
    const save = vi.spyOn(api, "putChannels").mockImplementation((s) => Promise.resolve(s));
    vi.spyOn(api, "testNotification").mockResolvedValue({ id: "t1", delivered: ["app", "email"] });
    mount(api, <WorkView />);
    await userEvent.type(await screen.findByLabelText("Email SMTP host"), "localhost");
    await userEvent.click(screen.getByRole("button", { name: "Save channels" }));
    expect(save).toHaveBeenCalledWith({
      email: { host: "localhost", port: 25, from: "", to: "" },
    });
    expect(await screen.findByText("Saved.")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Send a test" }));
    expect(await screen.findByText("Test sent to: app, email")).toBeTruthy();
  });

  it("says why the channels could not be saved", async () => {
    const api = stubbed();
    vi.spyOn(api, "putChannels").mockRejectedValue(new Error("webhook must be https"));
    mount(api, <WorkView />);
    await userEvent.click(await screen.findByRole("button", { name: "Save channels" }));
    expect(await screen.findByText("webhook must be https")).toBeTruthy();
  });
});
