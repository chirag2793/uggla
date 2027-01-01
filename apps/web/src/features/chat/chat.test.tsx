import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi, beforeAll } from "vitest";
import { ApiError, createApiClient } from "../../api/client";
import type {
  BotRecord,
  MessageView,
  PostMessageResp,
  RunRecord,
  SessionRecord,
  UiSession,
} from "../../api/types";
import { UgglaWsClient, type WebSocketLike } from "../../api/wsClient";
import {
  resetPlatformAdapterForTest,
  setPlatformAdapterForTest,
  type PlatformCapabilities,
  type VoiceTranscriptListener,
} from "../../platform";
import { setInterfaceMode } from "../../state/interfaceMode";
import { announceModelsChanged } from "../../state/modelsChanged";
import { UgglaAppProvider } from "../../state/sessionStore";
import { BotsAndChatView } from "./BotsAndChatView";
import { ConversationList } from "./ConversationList";
import { WorkspaceProvider } from "./workspace";

class MockWebSocket implements WebSocketLike {
  readyState = 0;
  readonly sent: string[] = [];
  onopen: ((event: unknown) => void) | null = null;
  onclose: ((event: unknown) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;

  constructor(readonly url: string) {}

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    this.readyState = 3;
    this.onclose?.({});
  }

  simulateOpen(): void {
    this.readyState = 1;
    this.onopen?.({});
  }

  simulateMessage(payload: unknown): void {
    this.onmessage?.({
      data: typeof payload === "string" ? payload : JSON.stringify(payload),
    });
  }

  simulateDrop(): void {
    this.readyState = 3;
    this.onclose?.({});
  }
}

const TEST_SESSION: UiSession = {
  authenticated: true,
  edition: "local",
  subject_id: "user-owner-1",
  org_id: "org-1",
  display_name: "Owner",
  roles: ["owner"],
  device_id: "device-1",
  device_bound: true,
  csrf_token: "csrf-test",
  expires_at: "2030-01-01T00:00:00Z",
};

const BOT_1: BotRecord = {
  id: "bot-1",
  org_id: "org-1",
  name: "Research Bot",
  owner_subject: "user-owner-1",
  config: { model: "claude-sonnet-4-20250514", system_prompt: "Be concise." },
  state: "active",
  created_at: "2026-01-10T10:00:00Z",
  updated_at: "2026-01-10T10:00:00Z",
};

const SESSION_1: SessionRecord = {
  id: "sess-1",
  org_id: "org-1",
  bot_id: "bot-1",
  subject_id: "user-owner-1",
  title: "Initial Thread",
  created_at: "2026-01-10T10:05:00Z",
};

function createTestHarness(options?: {
  bots?: BotRecord[];
  sessions?: SessionRecord[];
  messages?: MessageView[];
}) {
  const sockets: MockWebSocket[] = [];
  const ws = new UgglaWsClient({
    url: "wss://uggla.local/v1/ws",
    baseDelayMs: 50,
    maxDelayMs: 200,
    jitterFactor: 0,
    webSocketFactory: (url) => {
      const sock = new MockWebSocket(url);
      sockets.push(sock);
      return sock;
    },
  });

  const api = createApiClient({
    fetchImpl: () => Promise.resolve(new Response("{}", { status: 200 })),
  });

  let botsState: BotRecord[] = [...(options?.bots ?? [BOT_1])];
  let sessionsState: SessionRecord[] = [...(options?.sessions ?? [SESSION_1])];
  const messagesState: MessageView[] = [...(options?.messages ?? [])];

  vi.spyOn(api, "listBots").mockImplementation(() => Promise.resolve([...botsState]));
  const createBotSpy = vi.spyOn(api, "createBot").mockImplementation((req) => {
    const created: BotRecord = {
      id: `bot-${String(botsState.length + 1)}`,
      org_id: "org-1",
      name: req.name,
      owner_subject: "user-owner-1",
      config: {
        ...(req.config ?? {}),
        ...(req.model ? { model: req.model } : {}),
      },
      state: "active",
      created_at: "2026-01-10T11:00:00Z",
      updated_at: "2026-01-10T11:00:00Z",
    };
    botsState = [...botsState, created];
    return Promise.resolve(created);
  });
  const updateBotSpy = vi.spyOn(api, "updateBot").mockImplementation((botId, req) => {
    const existing = botsState.find((b) => b.id === botId);
    if (!existing) {
      return Promise.reject(new ApiError(404, "Not found", "NOT_FOUND"));
    }
    const updated: BotRecord = {
      ...existing,
      name: req.name ?? existing.name,
      config: req.config ?? existing.config,
      state: req.state ?? existing.state,
      updated_at: "2026-01-10T12:00:00Z",
    };
    botsState = botsState.map((b) => (b.id === botId ? updated : b));
    return Promise.resolve(updated);
  });
  const deleteBotSpy = vi.spyOn(api, "deleteBot").mockImplementation((botId) => {
    botsState = botsState.filter((b) => b.id !== botId);
    return Promise.resolve();
  });
  vi.spyOn(api, "listBotSessions").mockImplementation((botId) =>
    Promise.resolve(sessionsState.filter((s) => s.bot_id === botId)),
  );
  const createBotSessionSpy = vi.spyOn(api, "createBotSession").mockImplementation((botId, req) => {
    const created: SessionRecord = {
      id: `sess-${String(sessionsState.length + 1)}`,
      org_id: "org-1",
      bot_id: botId,
      subject_id: "user-owner-1",
      title: req?.title ?? null,
      created_at: "2026-01-10T12:15:00Z",
    };
    sessionsState = [...sessionsState, created];
    return Promise.resolve(created);
  });
  vi.spyOn(api, "listMessages").mockImplementation(() => Promise.resolve([...messagesState]));
  const postMessageSpy = vi
    .spyOn(api, "postMessage")
    .mockImplementation((_sessionId, req): Promise<PostMessageResp> => {
      const seq = messagesState.length + 1;
      messagesState.push({
        id: `msg-${String(seq)}`,
        seq,
        role: "user",
        content: req.content,
        tainted: false,
      });
      return Promise.resolve({
        message_id: `msg-${String(seq)}`,
        run_id: `run-${String(seq)}`,
        seq,
      });
    });
  const cancelRunSpy = vi
    .spyOn(api, "cancelRun")
    .mockImplementation((runId): Promise<RunRecord> => {
      return Promise.resolve({
        id: runId,
        org_id: "org-1",
        session_id: SESSION_1.id,
        bot_id: BOT_1.id,
        state: "cancelled",
        claimed_by: null,
        claim_expires_at: null,
        tainted: false,
        created_at: "2026-01-10T12:00:00Z",
        finished_at: "2026-01-10T12:01:00Z",
      });
    });

  return {
    api,
    ws,
    sockets,
    spies: {
      createBot: createBotSpy,
      updateBot: updateBotSpy,
      deleteBot: deleteBotSpy,
      createBotSession: createBotSessionSpy,
      postMessage: postMessageSpy,
      cancelRun: cancelRunSpy,
    },
  };
}

function renderChatView(
  harness: ReturnType<typeof createTestHarness>,
  props?: { initialBotId?: string; initialSessionId?: string },
): ReturnType<typeof render> {
  return render(
    <UgglaAppProvider
      apiClient={harness.api}
      wsClient={harness.ws}
      initialSession={TEST_SESSION}
      initialPolicyLock={null}
    >
      <WorkspaceProvider {...props}>
        <nav aria-label="Conversations nav">
          <ConversationList />
        </nav>
        <main id="main-content">
          <BotsAndChatView />
        </main>
      </WorkspaceProvider>
    </UgglaAppProvider>,
  );
}

describe("BotsAndChatView", () => {
  beforeAll(() => {
    // Radix Select needs these in jsdom.
    if (typeof HTMLElement.prototype.hasPointerCapture !== "function") {
      HTMLElement.prototype.hasPointerCapture = () => false;
    }
    if (typeof HTMLElement.prototype.releasePointerCapture !== "function") {
      HTMLElement.prototype.releasePointerCapture = vi.fn();
    }
    if (typeof HTMLElement.prototype.scrollIntoView !== "function") {
      HTMLElement.prototype.scrollIntoView = vi.fn();
    }
  });

  beforeEach(() => {
    resetPlatformAdapterForTest();
  });

  afterEach(() => {
    setInterfaceMode("simple");
    resetPlatformAdapterForTest();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("offers the models detected from the provider and starts a new bot on its default", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    vi.spyOn(harness.api, "listModels").mockResolvedValue({
      provider: "deepseek",
      detected: true,
      default_model: "deepseek-chat",
      models: [{ id: "deepseek-chat" }, { id: "deepseek-reasoner", name: "DeepSeek Reasoner" }],
    });
    renderChatView(harness);
    await within(screen.getByRole("navigation")).findByRole("button", { name: /^Research Bot/ });

    await user.click(screen.getByRole("button", { name: /create bot/i }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText(/bot name/i), "Ops Bot");
    const picker = await within(dialog).findByRole("combobox", { name: /primary model/i });
    expect(picker).toHaveTextContent("deepseek-chat");
    await user.click(picker);
    await user.click(screen.getByRole("option", { name: "DeepSeek Reasoner (deepseek-reasoner)" }));
    await user.click(within(dialog).getByRole("button", { name: /create bot/i }));

    expect(harness.spies.createBot).toHaveBeenCalledWith(
      expect.objectContaining({ name: "Ops Bot", model: "deepseek-reasoner" }),
    );
  });

  it("lists a provider chosen in Settings without a reload", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    const listModels = vi
      .spyOn(harness.api, "listModels")
      .mockResolvedValueOnce({
        provider: "deepseek",
        detected: true,
        default_model: "deepseek-chat",
        models: [{ id: "deepseek-chat" }],
      })
      .mockResolvedValue({
        provider: "openai_compat",
        detected: true,
        default_model: "qwen3-coder",
        models: [{ id: "qwen3-coder" }],
      });
    renderChatView(harness);
    await within(screen.getByRole("navigation")).findByRole("button", { name: /^Research Bot/ });
    await waitFor(() => {
      expect(listModels).toHaveBeenCalledTimes(1);
    });

    // A local model server saved in Settings.
    act(() => {
      announceModelsChanged();
    });
    await waitFor(() => {
      expect(listModels).toHaveBeenCalledTimes(2);
    });

    await user.click(screen.getByRole("button", { name: /create bot/i }));
    const dialog = await screen.findByRole("dialog");
    const picker = await within(dialog).findByRole("combobox", { name: /primary model/i });
    expect(picker).toHaveTextContent("qwen3-coder");
  });

  it("shows other bots and ready-made ones on an empty chat, and a template fills the new bot's form", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness({
      bots: [BOT_1, { ...BOT_1, id: "bot-2", name: "Meeting follow-up" }],
      sessions: [],
    });
    vi.spyOn(harness.api, "listModels").mockResolvedValue({
      provider: "deepseek",
      detected: true,
      default_model: "deepseek-chat",
      models: [{ id: "deepseek-chat" }],
    });
    renderChatView(harness, { initialBotId: "bot-1" });

    const explore = await screen.findByRole("region", { name: "Explore bots" });
    // The other bot is there to open; its template is not offered again.
    expect(within(explore).getByText("Meeting follow-up")).toBeInTheDocument();
    expect(within(explore).queryByRole("button", { name: /^Meeting follow-up.*New/ })).toBeNull();
    await user.click(within(explore).getByRole("button", { name: /^Research brief/ }));

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByLabelText(/bot name/i)).toHaveValue("Research brief");
    expect(within(dialog).getByLabelText<HTMLTextAreaElement>(/instructions/i).value).toMatch(
      /one-page brief/,
    );
    await user.click(within(dialog).getByRole("button", { name: "Feedback digest" }));
    expect(within(dialog).getByLabelText(/bot name/i)).toHaveValue("Feedback digest");
    await user.click(within(dialog).getByRole("button", { name: /create bot/i }));
    expect(harness.spies.createBot).toHaveBeenCalledWith(
      expect.objectContaining({
        name: "Feedback digest",
        config: expect.objectContaining({
          system_prompt: expect.stringContaining("recurring themes") as unknown,
        }) as unknown,
      }),
    );
  });

  it("offers other bots when a message starts with @ and completes the name", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness({
      bots: [BOT_1, { ...BOT_1, id: "bot-2", name: "Meeting follow-up" }],
      sessions: [],
    });
    renderChatView(harness, { initialBotId: "bot-1" });

    const box = await screen.findByRole("textbox");
    await user.type(box, "@mee");
    const option = await screen.findByRole("option", { name: "Meeting follow-up" });
    expect(option).toBeInTheDocument();
    expect(screen.getByRole("combobox")).toHaveAttribute("aria-controls", "mention-menu");
    await user.keyboard("{Enter}");
    expect(screen.getByRole("textbox")).toHaveValue("@Meeting follow-up ");
    expect(screen.queryByRole("listbox")).toBeNull();
    // The bot it goes to is shown with its owl beside the box.
    expect(document.querySelector(".composer__to .mention-chip")).toHaveTextContent(
      "Meeting follow-up",
    );

    // A mention that is not at the start is plain text.
    await user.clear(screen.getByRole("textbox"));
    await user.type(screen.getByRole("textbox"), "hello @mee");
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it.each([
    ["a model", {}],
    ["a coding agent", { active_id: "antigravity", name: "Antigravity" }],
  ])("lets the person choose how freely the bot works when %s answers", async (_, active) => {
    const harness = createTestHarness({ bots: [BOT_1], sessions: [] });
    vi.spyOn(harness.api, "getActiveHarness").mockResolvedValue(active);
    vi.spyOn(harness.api, "getBotFlight").mockResolvedValue({ level: "glide" });
    renderChatView(harness, { initialBotId: "bot-1" });
    expect(await screen.findByRole("button", { name: /works: glide/i })).toBeVisible();
  });

  it("folds and unfolds the open bot's chats when its row is clicked again", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness({
      sessions: [SESSION_1, { ...SESSION_1, id: "session-2", title: "Second chat" }],
    });
    renderChatView(harness, { initialBotId: "bot-1" });

    const nav = within(await screen.findByRole("navigation", { name: "Conversations nav" }));
    expect(await nav.findByText("Second chat")).toBeInTheDocument();
    const row = nav.getByRole("button", { expanded: true });
    expect(row).toHaveTextContent("2 conversations");
    await user.click(row);
    expect(nav.queryByText("Second chat")).toBeNull();
    expect(row).toHaveAttribute("aria-expanded", "false");
    await user.click(row);
    expect(await nav.findByText("Second chat")).toBeInTheDocument();
  });

  it("deletes one of a bot's chats after it is confirmed, and keeps the others", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness({
      sessions: [SESSION_1, { ...SESSION_1, id: "session-2", title: "Second chat" }],
    });
    const deleteSession = vi.spyOn(harness.api, "deleteSession").mockResolvedValue(undefined);
    renderChatView(harness, { initialBotId: "bot-1", initialSessionId: "session-2" });

    const nav = within(await screen.findByRole("navigation", { name: "Conversations nav" }));
    await user.click(await nav.findByRole("button", { name: "Delete chat Second chat" }));
    const dialog = await screen.findByRole("dialog");
    expect(deleteSession).not.toHaveBeenCalled();
    await user.click(within(dialog).getByRole("button", { name: "Delete chat" }));

    await waitFor(() => {
      expect(nav.queryByText("Second chat")).toBeNull();
    });
    expect(deleteSession).toHaveBeenCalledWith("session-2");
    expect(nav.getByText(SESSION_1.title ?? "")).toBeInTheDocument();
  });

  it("keeps a chat the server would not delete", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness({
      sessions: [SESSION_1, { ...SESSION_1, id: "session-2", title: "Second chat" }],
    });
    vi.spyOn(harness.api, "deleteSession").mockRejectedValue(
      new ApiError(409, "a run in this chat has not finished; stop it first", "CONFLICT"),
    );
    renderChatView(harness, { initialBotId: "bot-1" });

    const nav = within(await screen.findByRole("navigation", { name: "Conversations nav" }));
    await user.click(await nav.findByRole("button", { name: "Delete chat Second chat" }));
    await user.click(
      within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete chat" }),
    );

    expect(await screen.findByText(/has not finished/)).toBeInTheDocument();
    expect(nav.getByText("Second chat")).toBeInTheDocument();
  });

  it("makes a group from two bots, opens its conversation and lists only members to mention", async () => {
    const user = userEvent.setup();
    const bot2 = { ...BOT_1, id: "bot-2", name: "Scribe" };
    const bot3 = { ...BOT_1, id: "bot-3", name: "Outsider" };
    const harness = createTestHarness({ bots: [BOT_1, bot2, bot3], sessions: [SESSION_1] });
    const groupSession = { ...SESSION_1, id: "session-group", title: "Group: Writers" };
    const group = {
      id: "group-1",
      name: "Writers",
      lead: BOT_1.id,
      members: [BOT_1.id, bot2.id],
      session_id: groupSession.id,
      created_at: "2026-01-10T11:00:00Z",
    };
    const create = vi.spyOn(harness.api, "createGroup").mockResolvedValue(group);
    vi.spyOn(harness.api, "listBotSessions").mockImplementation((id) =>
      Promise.resolve(id === BOT_1.id ? [SESSION_1, groupSession] : []),
    );
    renderChatView(harness, { initialBotId: "bot-1" });

    const nav = within(await screen.findByRole("navigation", { name: "Conversations nav" }));
    await user.click(await nav.findByRole("button", { name: "New group" }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText(/group name/i), "Writers");
    expect(within(dialog).getByRole("button", { name: "Create group" })).toBeDisabled();
    await user.click(within(dialog).getByRole("checkbox", { name: /Research Bot/ }));
    await user.click(within(dialog).getByRole("checkbox", { name: /Scribe/ }));
    await user.click(within(dialog).getByRole("button", { name: "Create group" }));
    expect(create).toHaveBeenCalledWith({ name: "Writers", members: [BOT_1.id, bot2.id] });

    const groupList = within(await nav.findByRole("list", { name: "Groups" }));
    expect(groupList.getByRole("button", { name: /^Writers/ })).toBeInTheDocument();
    await user.type(await screen.findByRole("textbox"), "@");
    const options = await screen.findAllByRole("option");
    expect(options.map((o) => o.textContent)).toEqual(["Scribe"]);
  });

  it("shows and opens a bot's newest chat, though the server lists the oldest first", async () => {
    const user = userEvent.setup();
    const bot2 = { ...BOT_1, id: "bot-2", name: "Scribe" };
    const chat = (id: string, title: string, created_at: string): SessionRecord => ({
      ...SESSION_1,
      id,
      bot_id: bot2.id,
      title,
      created_at,
    });
    const harness = createTestHarness({
      bots: [BOT_1, bot2],
      sessions: [
        SESSION_1,
        chat("old", "First words", "2026-01-02T10:00:00Z"),
        chat("new", "Latest words", "2026-01-09T10:00:00Z"),
      ],
    });
    renderChatView(harness, { initialBotId: "bot-1" });

    const list = within(await screen.findByRole("list", { name: "Conversations" }));
    const row = await list.findByRole("button", { name: /^Scribe/ });
    expect(row).toHaveTextContent("Latest words");
    expect(row.querySelector("time")).toHaveAttribute("datetime", "2026-01-09T10:00:00Z");

    await user.click(row);
    const chats = list.getAllByRole("button", { name: /^(First|Latest) words$/ });
    expect(chats.map((c) => c.textContent)).toEqual(["Latest words", "First words"]);
    expect(chats[0]).toHaveAttribute("aria-current", "true");
  });

  it("shows what a mentioned bot answered without a reload", async () => {
    const user = userEvent.setup();
    const helper = { ...BOT_1, id: "bot-2", name: "Helper Bot" };
    const messages: MessageView[] = [];
    const harness = createTestHarness({ bots: [BOT_1, helper], sessions: [SESSION_1] });
    vi.spyOn(harness.api, "listMessages").mockImplementation(() => Promise.resolve([...messages]));
    const tasks = vi.spyOn(harness.api, "listSessionTasks").mockResolvedValue([]);
    // The other bot is done before anybody looks, and no event says so.
    harness.spies.postMessage.mockImplementation((_session, req) => {
      messages.push(
        { id: "m-1", seq: 1, role: "user", content: req.content, tainted: false },
        { id: "m-2", seq: 2, role: "assistant", content: "Helper says hi.", tainted: false },
      );
      const now = new Date().toISOString();
      tasks.mockResolvedValue([
        {
          run_id: "run-helper",
          bot_id: helper.id,
          bot_name: helper.name,
          kind: "thread",
          title: "hi",
          instructions: "hi",
          state: "completed",
          reply: "Helper says hi.",
          failure: null,
          tainted: false,
          created_at: now,
          finished_at: now,
          task_session_id: "session-helper",
          waiting: false,
          paused: false,
          stalled: false,
          last_progress_at: now,
          cost_micro_eur: 0,
        },
      ]);
      return Promise.resolve({ message_id: "m-1", run_id: "run-1", seq: 1 });
    });
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });
    await waitFor(() => {
      expect(tasks).toHaveBeenCalled();
    });

    await user.type(await screen.findByRole("textbox"), "@Helper Bot say hi{Escape}{Enter}");
    await waitFor(() => {
      expect(harness.spies.postMessage).toHaveBeenCalled();
    });
    const log = document.querySelector("main") as HTMLElement;
    expect((await within(log).findAllByText("Helper says hi.")).length).toBeGreaterThan(0);
  });

  it("shows a bot's answer in a group under its own avatar, and the lead's words under the lead's", async () => {
    const helper = { ...BOT_1, id: "bot-2", name: "Math Bot" };
    const say = (seq: number, role: "user" | "assistant", content: string): MessageView => ({
      id: `m-${String(seq)}`,
      seq,
      role,
      content,
      tainted: false,
    });
    const harness = createTestHarness({ bots: [BOT_1, helper], sessions: [SESSION_1] });
    vi.spyOn(harness.api, "listMessages").mockResolvedValue([
      say(1, "user", "@Math Bot what is 19 * 21?"),
      say(2, "assistant", "**Reply from Math Bot**\n\n399"),
      say(3, "assistant", "Doubled, that is 798."),
      say(4, "assistant", "Anything else?"),
      say(5, "assistant", "**Reply from Deleted Bot**\n\nAn old answer."),
      say(6, "assistant", "I noted **Reply from Math Bot** in the log."),
    ]);
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });
    await screen.findByText("Doubled, that is 798.");

    const authors = [...document.querySelectorAll(".turn--assistant .turn__avatar")].map(
      (el) => el.querySelector(".sr-only")?.textContent ?? null,
    );
    expect(authors).toEqual([
      "Math Bot",
      BOT_1.name, // Its own words again, so its own avatar.
      null, // The rest of a run of replies lines up under the first one.
      null,
      null,
    ]);
  });

  it("opens a bot panel whose Threads tab lists conversations other bots started", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness({
      sessions: [
        SESSION_1,
        { ...SESSION_1, id: "session-thread", title: "Thread: summarise the video" },
      ],
    });
    renderChatView(harness);
    await within(screen.getByRole("navigation")).findByRole("button", { name: /^Research Bot/ });

    await user.click(await screen.findByRole("button", { name: /configure bot/i }));
    expect(await screen.findByRole("tab", { name: "Settings" })).toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: "Threads" }));
    expect(await screen.findByText("summarise the video")).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Pages" })).toBeInTheDocument();
  });

  it("loads bots and supports create, configure/update, and delete behind ConfirmDialog with audit feedback", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    const { container } = renderChatView(harness);

    expect(
      await within(screen.getByRole("navigation")).findByRole("button", { name: /^Research Bot/ }),
    ).toBeInTheDocument();

    // Create a new bot
    await user.click(screen.getByRole("button", { name: /create bot/i }));
    await user.type(screen.getByLabelText(/bot name/i), "Ops Bot");
    await user.type(screen.getByLabelText(/primary model/i), "gpt-4.1");
    await user.click(screen.getByRole("radio", { name: "Barn" }));
    await user.click(screen.getByRole("radio", { name: "Coral" }));
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: /create bot/i }),
    );

    expect(harness.spies.createBot).toHaveBeenCalledWith({
      name: "Ops Bot",
      model: "gpt-4.1",
      config: { avatar: { shape: "barn", color: "coral" } },
    });
    expect(
      await within(screen.getByRole("navigation")).findByRole("button", { name: /^Ops Bot/ }),
    ).toBeInTheDocument();

    // Configure / Update bot
    await user.click(screen.getByRole("button", { name: /configure bot/i }));
    const editNameInput = screen.getByLabelText(/edit bot name/i);
    await user.clear(editNameInput);
    await user.type(editNameInput, "Ops Bot v2");
    await user.click(screen.getByRole("button", { name: /update bot/i }));

    expect(harness.spies.updateBot).toHaveBeenCalledWith(
      "bot-2",
      expect.objectContaining({
        name: "Ops Bot v2",
      }),
    );
    expect(
      await within(screen.getByRole("navigation")).findByRole("button", { name: /^Ops Bot v2/ }),
    ).toBeInTheDocument();

    // Delete behind ConfirmDialog, straight from the sidebar
    await user.click(screen.getByRole("button", { name: "Delete Ops Bot v2" }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /^confirm$/i }));

    expect(harness.spies.deleteBot).toHaveBeenCalledWith("bot-2");
    const auditBanner = await screen.findByText(/deleted\/archived bot ops bot v2/i);
    expect(auditBanner.closest("[role='status']")).not.toBeNull();

    // The first message of a new chat creates and names the session
    await user.click(screen.getByRole("button", { name: /new chat/i }));
    await user.type(screen.getByLabelText(/message input/i), "Incident Triage{Enter}");
    await waitFor(() => {
      expect(harness.spies.createBotSession).toHaveBeenCalledWith("bot-1", {
        title: "Incident Triage",
      });
    });
    expect(await screen.findAllByRole("button", { name: /Incident Triage$/ })).not.toHaveLength(0);

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  }, 15_000);

  it("renders SafeMarkdown, explicit timestamps, taint badges, live WS deltas, collapsible tool trace, and Cancel Run", async () => {
    // The full trace of a step is an Advanced detail.
    setInterfaceMode("advanced");
    const user = userEvent.setup();
    const harness = createTestHarness({
      messages: [
        {
          id: "m-1",
          seq: 1,
          role: "assistant",
          content: "Hello **operator** <script>alert(1)</script> [bad](javascript:alert(1))",
          tainted: true,
        },
      ],
    });
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    // Wait for initial message and WS connection
    expect(await screen.findByText("operator")).toBeInTheDocument();
    expect(document.querySelector("script")).toBeNull();
    expect(screen.getByText(/untrusted content/i)).toBeInTheDocument();
    expect(screen.getByText(/UTC/)).toBeInTheDocument();

    await waitFor(() => {
      expect(harness.sockets).toHaveLength(1);
    });
    const sock = harness.sockets[0];
    if (!sock) {
      throw new Error("Expected WebSocket");
    }
    act(() => {
      sock.simulateOpen();
    });

    expect(sock.sent).toContainEqual(
      JSON.stringify({ type: "subscribe", session_id: SESSION_1.id, last_seq: 0 }),
    );

    // Send a message
    const composer = screen.getByLabelText(/message input/i);
    await user.type(composer, "Inspect workspace");
    await user.click(screen.getByRole("button", { name: /^send$/i }));

    expect(harness.spies.postMessage).toHaveBeenCalledWith(SESSION_1.id, {
      content: "Inspect workspace",
      model: "claude-sonnet-4-20250514",
    });

    // Stream delta tokens, tool_call, and tainted tool_result
    act(() => {
      sock.simulateMessage({
        event_seq: 1,
        session_id: SESSION_1.id,
        delta: { run_id: "run-2", text: "Checking " },
      });
      sock.simulateMessage({
        event_seq: 2,
        session_id: SESSION_1.id,
        delta: { run_id: "run-2", text: "files now." },
      });
      sock.simulateMessage({
        event_seq: 3,
        session_id: SESSION_1.id,
        tool_call: {
          run_id: "run-2",
          call_id: "call-1",
          tool: "fetch_url",
          args_redacted: '{"url":"https://example.com","token":"[REDACTED]"}',
        },
      });
      sock.simulateMessage({
        event_seq: 4,
        session_id: SESSION_1.id,
        tool_result: {
          run_id: "run-2",
          call_id: "call-1",
          tool: "fetch_url",
          summary_redacted: "200 OK (external HTML)",
          tainted: true,
        },
      });
    });

    expect(await screen.findByText(/Checking files now\./)).toBeInTheDocument();

    // Collapsible <details> tool trace
    const detailsEl = document.querySelector("details");
    if (!detailsEl) {
      throw new Error("Expected <details> tool trace");
    }
    expect(within(detailsEl).getByText(/fetch_url/)).toBeInTheDocument();
    expect(within(detailsEl).getByText(/\[REDACTED\]/)).toBeInTheDocument();
    expect(within(detailsEl).getByText(/200 OK \(external HTML\)/)).toBeInTheDocument();

    // Cancel Run
    const cancelButton = screen.getByRole("button", { name: /cancel run/i });
    await user.click(cancelButton);
    expect(harness.spies.cancelRun).toHaveBeenCalledWith("run-2");
    expect(sock.sent).toContainEqual(JSON.stringify({ type: "cancel", run_id: "run-2" }));
  });

  it("shows reconnecting banner and resumes streaming seamlessly after mid-stream WS reconnect", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const harness = createTestHarness();
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    await waitFor(() => {
      expect(harness.sockets).toHaveLength(1);
    });
    const sock1 = harness.sockets[0];
    if (!sock1) {
      throw new Error("Expected first WebSocket");
    }
    act(() => {
      sock1.simulateOpen();
      sock1.simulateMessage({
        event_seq: 1,
        session_id: SESSION_1.id,
        delta: { run_id: "run-reconnect", text: "Part 1 " },
      });
    });

    expect(await screen.findByText(/Part 1/)).toBeInTheDocument();

    // Drop connection -> banner appears
    act(() => {
      sock1.simulateDrop();
    });
    expect(await screen.findByText(/reconnecting/i)).toBeInTheDocument();

    // Advance timer for reconnect
    act(() => {
      vi.advanceTimersByTime(100);
    });
    expect(harness.sockets).toHaveLength(2);
    const sock2 = harness.sockets[1];
    if (!sock2) {
      throw new Error("Expected second WebSocket");
    }

    act(() => {
      sock2.simulateOpen();
      // Duplicate seq 1 should be ignored, seq 2 should append cleanly
      sock2.simulateMessage({
        event_seq: 1,
        session_id: SESSION_1.id,
        delta: { run_id: "run-reconnect", text: "Part 1 " },
      });
      sock2.simulateMessage({
        event_seq: 2,
        session_id: SESSION_1.id,
        delta: { run_id: "run-reconnect", text: "Part 2" },
      });
    });

    // The newly arrived part is wrapped while it fades in, so read the reply as a whole.
    await waitFor(() => {
      expect(document.querySelector(".turn__body--streaming")?.textContent).toContain(
        "Part 1 Part 2",
      );
    });
  });

  // Drawing 1200 messages is slow under coverage, so this test gets 20 s; the 100 ms check on
  // a streamed update is the real gate.
  it("draws the newest messages first for 1200+ messages with <100ms streaming delta frame update", async () => {
    const bulkMessages: MessageView[] = Array.from({ length: 1200 }, (_, idx) => ({
      id: `bulk-${String(idx + 1)}`,
      seq: idx + 1,
      role: idx % 2 === 0 ? "user" : "assistant",
      content: `Historical message #${String(idx + 1)}`,
      tainted: false,
    }));

    const harness = createTestHarness({ messages: bulkMessages });
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    const timeline = await screen.findByRole("log", { name: /chat timeline/i });
    await waitFor(() => {
      expect(timeline.getAttribute("data-total-count")).toBe("1200");
    });

    // Only the newest page is drawn; earlier ones are one click away.
    const renderedItems = timeline.querySelectorAll("[data-timeline-item='true']");
    expect(renderedItems.length).toBe(150);
    expect(screen.getByText(/Historical message #1200/)).toBeInTheDocument();
    expect(screen.queryByText(/Historical message #1$/)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /show 1050 earlier messages/i }));
    expect(timeline.querySelectorAll("[data-timeline-item='true']").length).toBe(300);

    // Measure streaming delta update latency
    const sock = harness.sockets[0];
    if (!sock) {
      throw new Error("Expected WebSocket");
    }
    act(() => {
      sock.simulateOpen();
    });

    // The full suite runs many test files in parallel, so one wall-clock sample can include a
    // scheduling stall that has nothing to do with drawing. Time five updates in a row and gate
    // on the fastest: a change that makes every update slow still fails the 100 ms limit.
    const samplesMs: number[] = [];
    for (let n = 1; n <= 5; n += 1) {
      const t0 = performance.now();
      act(() => {
        sock.simulateMessage({
          event_seq: n,
          session_id: SESSION_1.id,
          delta: {
            run_id: "run-perf",
            text: n === 1 ? "Fast streaming token" : ` token ${String(n)}`,
          },
        });
      });
      samplesMs.push(performance.now() - t0);
    }
    const elapsedMs = Math.min(...samplesMs);

    expect(screen.getByText(/Fast streaming token/)).toBeInTheDocument();
    expect(
      elapsedMs,
      `update times (ms): ${samplesMs.map((s) => s.toFixed(1)).join(", ")}`,
    ).toBeLessThan(100);

    // Scrolling up does not redraw anything: the rows stay put and earlier ones come from the button.
    fireEvent.scroll(timeline, { target: { scrollTop: 0 } });
    expect(timeline.querySelectorAll("[data-timeline-item='true']").length).toBeGreaterThanOrEqual(
      300,
    );
    expect(screen.queryByText(/Historical message #1$/)).not.toBeInTheDocument();
    for (let i = 0; i < 10; i += 1) {
      const more = screen.queryByRole("button", { name: /earlier messages/i });
      if (!more) {
        break;
      }
      fireEvent.click(more);
    }
    expect(screen.getByText(/Historical message #1$/)).toBeInTheDocument();
  }, 20_000);

  it("inserts voice transcript into composer via deliverVoiceTranscript without auto-sending", async () => {
    const user = userEvent.setup();
    let voiceListener: VoiceTranscriptListener | null = null;

    const mockPlatform: PlatformCapabilities = {
      kind: "tauri-desktop",
      onVoiceTranscript(cb) {
        voiceListener = cb;
        return () => {
          voiceListener = null;
        };
      },
      requestBiometricConfirm: () => Promise.resolve({ confirmed: false, method: "unsupported" }),
      registerPushNotifications: () => Promise.resolve({ supported: false, granted: false }),
      registerHotkeys: () =>
        Promise.resolve({ supported: false, registeredIds: [], unsubscribe: () => {} }),
    };
    setPlatformAdapterForTest(mockPlatform);

    const harness = createTestHarness();
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    const composer = await screen.findByLabelText<HTMLTextAreaElement>(/message input/i);
    await user.type(composer, "Draft:");

    expect(voiceListener).not.toBeNull();
    act(() => {
      voiceListener?.({
        text: "please summarize today's logs",
        isFinal: true,
        source: "whisper",
        autoSubmit: false,
      });
    });

    expect(composer.value).toBe("Draft: please summarize today's logs");
    expect(harness.spies.postMessage).not.toHaveBeenCalled();
    expect(screen.getByText(/voice transcript inserted/i)).toBeInTheDocument();
  });

  it("shows an attached file as a card, and sends it with the message as a card", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    const upload = vi.spyOn(harness.api, "uploadBotFile").mockResolvedValue({
      id: "file-1",
      org_id: "org-1",
      bot_id: BOT_1.id,
      name: "notes.txt",
      size_bytes: 5,
      digest: [],
      direction: "from_user",
      tainted: true,
      created_at: "2026-01-10T12:00:00Z",
    });
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    const composer = await screen.findByLabelText<HTMLTextAreaElement>(/message input/i);
    await user.type(composer, "Read this:");
    const input = screen.getByLabelText<HTMLInputElement>(/attach a file/i, { selector: "input" });
    await user.upload(input, new File(["hello"], "notes.txt", { type: "text/plain" }));

    await waitFor(() => {
      expect(upload).toHaveBeenCalledWith(BOT_1.id, {
        filename: "notes.txt",
        content_base64: "aGVsbG8=",
      });
    });
    // A card above the text box, not text in it; nothing is sent yet.
    const card = await screen.findByRole("list", { name: /attached files/i });
    expect(await within(card).findByText("5 B")).toBeTruthy();
    expect(within(card).getByText("notes.txt")).toBeTruthy();
    expect(composer.value).toBe("Read this:");
    expect(harness.spies.postMessage).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: /^send$/i }));
    await waitFor(() => {
      expect(harness.spies.postMessage).toHaveBeenCalledWith(
        SESSION_1.id,
        expect.objectContaining({ content: "Read this:\n[Attached file: notes.txt]" }),
      );
    });
    // The sent message shows the file as a card, not the note text.
    const sent = await screen.findByRole("list", { name: /attached files/i });
    expect(within(sent).getByText("notes.txt")).toBeTruthy();
    expect(screen.queryByText(/\[Attached file:/)).toBeNull();
  });

  it("lets a file be taken off before sending", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    vi.spyOn(harness.api, "uploadBotFile").mockResolvedValue({
      id: "file-2",
      org_id: "org-1",
      bot_id: BOT_1.id,
      name: "draft.md",
      size_bytes: 2048,
      digest: [],
      direction: "from_user",
      tainted: true,
      created_at: "2026-01-10T12:00:00Z",
    });
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });
    await screen.findByLabelText(/message input/i);
    const input = screen.getByLabelText<HTMLInputElement>(/attach a file/i, { selector: "input" });
    await user.upload(input, new File(["x".repeat(2048)], "draft.md"));
    await user.click(await screen.findByRole("button", { name: /remove draft\.md/i }));
    expect(screen.queryByRole("list", { name: /attached files/i })).toBeNull();
    expect(screen.getByRole("button", { name: /^send$/i })).toBeDisabled();
  });

  it("refuses a file over 10 MiB without calling the API", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    const upload = vi.spyOn(harness.api, "uploadBotFile");
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    await screen.findByLabelText(/message input/i);
    const input = screen.getByLabelText<HTMLInputElement>(/attach a file/i, { selector: "input" });
    const big = new File(["x"], "big.bin");
    Object.defineProperty(big, "size", { value: 10 * 1024 * 1024 + 1 });
    await user.upload(input, big);

    expect(await screen.findByText(/too large/i)).toBeInTheDocument();
    expect(upload).not.toHaveBeenCalled();
  });

  it("folds a long message you sent and opens it on request", async () => {
    const user = userEvent.setup();
    const long = `Task: ${"word ".repeat(200)}`;
    const harness = createTestHarness({
      messages: [
        {
          id: "m1",
          seq: 1,
          role: "user",
          content: long,
          tainted: false,
          created_at: "2026-01-10T12:00:00Z",
        },
      ],
    });
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    const more = await screen.findByRole("button", { name: "Show more" });
    expect(more).toHaveAttribute("aria-expanded", "false");
    await user.click(more);
    expect(screen.getByRole("button", { name: "Show less" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
  });

  it("names the model on the message box and opens the bot's settings from it", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    await user.click(await screen.findByRole("button", { name: /Model: .*Change it/ }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  it("offers Copy and, on the newest message of the person, Retry that sends it again", async () => {
    const at = (s: number) => `2026-01-10T12:00:0${String(s)}Z`;
    const harness = createTestHarness({
      messages: [
        { id: "m1", seq: 1, role: "user", content: "first", tainted: false, created_at: at(0) },
        { id: "m2", seq: 2, role: "user", content: "check it", tainted: false, created_at: at(1) },
      ],
    });
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    await screen.findByText("check it");
    // Only the newest message of the person can be retried.
    expect(screen.getAllByRole("button", { name: /Copy/ })).toHaveLength(2);
    const retry = screen.getByRole("button", { name: "Retry" });
    fireEvent.click(retry);
    await waitFor(() => {
      expect(harness.spies.postMessage).toHaveBeenCalledWith(SESSION_1.id, {
        content: "check it",
        model: "claude-sonnet-4-20250514",
      });
    });
  });

  it("restores a reply's steps from storage and hides raw tool messages (FR-014)", async () => {
    const at = (s: number) => `2026-01-10T12:00:0${String(s)}Z`;
    const harness = createTestHarness({
      messages: [
        { id: "m1", seq: 1, role: "user", content: "check it", tainted: false, created_at: at(0) },
        {
          id: "m2",
          seq: 2,
          role: "tool",
          content: "raw tool text",
          tainted: true,
          created_at: at(2),
        },
        {
          id: "m3",
          seq: 3,
          role: "assistant",
          content: "All good.",
          tainted: false,
          created_at: at(3),
        },
      ],
    });
    vi.spyOn(harness.api, "listSessionRuns").mockResolvedValue([
      {
        run_id: "run-old",
        state: "completed",
        tainted: false,
        created_at: at(1),
        steps: [
          { kind: "note", text: "Looking now." },
          { kind: "tool", call_id: "c1", tool: "read_file", status: "completed" },
        ],
        reply: "All good.",
        outputs: [],
        links: [],
      },
    ]);
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    expect(await screen.findByText("Reviewed files")).toBeTruthy();
    expect(screen.getByText("Looking now.")).toBeTruthy();
    await waitFor(() => {
      expect(screen.getAllByText("All good.")).toHaveLength(1);
    });
    expect(screen.queryByText("raw tool text")).toBeNull();
  });

  it("says why a stored reply failed, also when it never took a step", async () => {
    const harness = createTestHarness({ messages: [] });
    const failed = {
      state: "failed" as const,
      tainted: false,
      steps: [],
      reply: null,
      outputs: [],
      links: [],
    };
    vi.spyOn(harness.api, "listSessionRuns").mockResolvedValue([
      {
        ...failed,
        run_id: "run-1",
        created_at: "2026-01-10T12:00:01Z",
        failure: "step limit reached (100 steps) without a final answer",
      },
      { ...failed, run_id: "run-2", created_at: "2026-01-10T12:00:02Z" },
    ]);
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    expect(await screen.findByText(/step limit reached \(100 steps\)/)).toBeTruthy();
    expect(screen.getAllByText(/without a reason from the bot/)).toHaveLength(1);
  });

  it("says when another model answered, also for a reply without steps", async () => {
    const harness = createTestHarness({ messages: [] });
    vi.spyOn(harness.api, "listSessionRuns").mockResolvedValue([
      {
        run_id: "run-1",
        state: "completed",
        tainted: false,
        created_at: "2026-01-10T12:00:01Z",
        steps: [],
        reply: "Here it is.",
        answered_by: "other-model",
        outputs: [],
        links: [],
      },
    ]);
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    expect(await screen.findByText(/Answered by other-model/)).toBeTruthy();
  });

  it("draws nothing for a note of only line breaks", async () => {
    const harness = createTestHarness();
    vi.spyOn(harness.api, "listSessionRuns").mockResolvedValue([
      {
        run_id: "run-blank",
        state: "completed",
        tainted: false,
        created_at: "2026-01-10T12:00:01Z",
        steps: [{ kind: "note", text: "\n\n" }],
        reply: "Which topic?",
        outputs: [],
        links: [],
      },
    ]);
    renderChatView(harness, { initialBotId: BOT_1.id, initialSessionId: SESSION_1.id });

    expect(await screen.findByText("Which topic?")).toBeTruthy();
    expect(document.querySelector(".turn__activity")).toBeNull();
  });

  it("keeps what the bot says and does in order while streaming", async () => {
    const harness = createTestHarness();
    const { container } = renderChatView(harness, {
      initialBotId: BOT_1.id,
      initialSessionId: SESSION_1.id,
    });
    await waitFor(() => {
      expect(harness.sockets.length).toBeGreaterThan(0);
    });
    const socket = harness.sockets[0] as MockWebSocket;
    const base = { session_id: SESSION_1.id };
    act(() => {
      socket.simulateOpen();
      socket.simulateMessage({ ...base, event_seq: 1, delta: { run_id: "r1", text: "First. " } });
      socket.simulateMessage({
        ...base,
        event_seq: 2,
        tool_call: { run_id: "r1", call_id: "c1", tool: "shell_exec", args_redacted: "{}" },
      });
      socket.simulateMessage({ ...base, event_seq: 3, delta: { run_id: "r1", text: "Second." } });
    });
    // The same step is also named on the live line above the composer.
    await screen.findAllByText("Running a command");
    const turn = container.querySelector('[data-run-id="r1"]')?.textContent ?? "";
    expect(turn.indexOf("First.")).toBeLessThan(turn.indexOf("Running a command"));
    expect(turn.indexOf("Running a command")).toBeLessThan(turn.indexOf("Second."));
  });

  it("keeps a run in place when a message sent while it works joins it", async () => {
    const user = userEvent.setup();
    const harness = createTestHarness();
    const { container } = renderChatView(harness, {
      initialBotId: BOT_1.id,
      initialSessionId: SESSION_1.id,
    });
    await waitFor(() => {
      expect(harness.sockets.length).toBeGreaterThan(0);
    });
    const socket = harness.sockets[0] as MockWebSocket;
    act(() => {
      socket.simulateOpen();
    });

    const composer = screen.getByLabelText(/message input/i);
    await user.type(composer, "Make a palindrome image");
    await user.click(screen.getByRole("button", { name: /^send$/i }));
    await screen.findByText("Make a palindrome image");
    act(() => {
      socket.simulateMessage({
        session_id: SESSION_1.id,
        event_seq: 1,
        tool_call: { run_id: "run-1", call_id: "c1", tool: "shell_exec", args_redacted: "{}" },
      });
    });
    await screen.findAllByText("Running a command");

    // The server steers the second message into the run already going and returns its id.
    const steer = harness.spies.postMessage.getMockImplementation();
    harness.spies.postMessage.mockImplementationOnce(async (sessionId, req) => {
      const resp = await steer?.(sessionId, req);
      return { ...(resp as PostMessageResp), run_id: "run-1" };
    });
    await new Promise((resolve) => setTimeout(resolve, 5));
    await user.type(composer, "Also write it in C");
    await user.click(screen.getByRole("button", { name: /^send$/i }));
    await screen.findByText("Also write it in C");

    const order = Array.from(container.querySelectorAll("[data-timeline-item='true']")).map(
      (el) => el.getAttribute("data-run-id") ?? el.textContent,
    );
    const runAt = order.indexOf("run-1");
    const firstAt = order.findIndex((text) => text.includes("Make a palindrome image"));
    const secondAt = order.findIndex((text) => text.includes("Also write it in C"));
    expect(firstAt).toBeLessThan(runAt);
    expect(runAt).toBeLessThan(secondAt);
  });

  it("does not hide an earlier identical assistant reply when a later run outputs the same text", async () => {
    const harness = createTestHarness({
      messages: [
        {
          id: "m1",
          seq: 1,
          role: "user",
          content: "Check step 1",
          tainted: false,
          created_at: "2026-12-07T09:00:00Z",
        },
        {
          id: "m2",
          seq: 2,
          role: "assistant",
          content: "Done.",
          tainted: false,
          created_at: "2026-12-07T09:00:05Z",
        },
        {
          id: "m3",
          seq: 3,
          role: "user",
          content: "Check step 2",
          tainted: false,
          created_at: "2026-12-07T10:00:00Z",
        },
        {
          id: "m4",
          seq: 4,
          role: "assistant",
          content: "Done.",
          tainted: false,
          created_at: "2026-12-07T10:00:05Z",
        },
      ],
    });
    vi.spyOn(harness.api, "listSessionRuns").mockResolvedValue([
      {
        run_id: "run-2",
        state: "completed",
        tainted: false,
        created_at: "2026-12-07T10:00:01Z",
        finished_at: "2026-12-07T10:00:05Z",
        steps: [
          {
            kind: "tool",
            call_id: "c1",
            tool: "shell_exec",
            status: "completed",
            args_redacted: "{}",
          },
        ],
        reply: "Done.",
        outputs: [],
        links: [],
      },
    ]);

    renderChatView(harness, {
      initialBotId: BOT_1.id,
      initialSessionId: SESSION_1.id,
    });

    const matches = await screen.findAllByText("Done.");
    expect(matches).toHaveLength(2);
  });
});
