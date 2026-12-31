import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { createApiClient } from "../../api/client";
import type { ActivityStep, BackgroundTask, RunActivity } from "../../api/types";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { ActivityTimeline, AnswerContext, RunSteps } from "./ActivityTimeline";
import { BackgroundTasks, isTaskActive } from "./BackgroundTasks";

const SESSION = "11111111-1111-4111-8111-111111111111";

function task(over: Partial<BackgroundTask> = {}): BackgroundTask {
  return {
    run_id: "22222222-2222-4222-8222-222222222222",
    bot_id: "33333333-3333-4333-8333-333333333333",
    bot_name: "",
    kind: "task",
    title: "Check container updates",
    instructions: `TASK ${"look at every image and report. ".repeat(12)}`,
    state: "running",
    tainted: false,
    created_at: new Date(Date.now() - 125_000).toISOString(),
    finished_at: null,
    task_session_id: "44444444-4444-4444-8444-444444444444",
    waiting: false,
    paused: false,
    stalled: false,
    last_progress_at: new Date(Date.now() - 5_000).toISOString(),
    cost_micro_eur: 0,
    ...over,
  };
}

const activity: RunActivity = {
  run_id: task().run_id,
  state: "running",
  tainted: false,
  created_at: task().created_at,
  outputs: [],
  links: [],
  steps: [
    { kind: "note", text: "Found the compose file." },
    {
      kind: "tool",
      call_id: "c1",
      tool: "shell_exec",
      args_redacted: "{}",
      summary_redacted: "ok",
      tainted: true,
      status: "completed",
    },
  ],
  reply: null,
};

function mount(
  api: ReturnType<typeof createApiClient>,
  props: Partial<React.ComponentProps<typeof BackgroundTasks>> = {},
) {
  const onFinished = vi.fn();
  const onTasks = vi.fn();
  const node = (refreshKey: string) => (
    <AppIntlProvider>
      <UgglaAppProvider apiClient={api} initialSession={null} initialPolicyLock={null}>
        <BackgroundTasks
          sessionId={SESSION}
          refreshKey={refreshKey}
          onFinished={onFinished}
          onTasks={onTasks}
          {...props}
        />
      </UgglaAppProvider>
    </AppIntlProvider>
  );
  const view = render(node("a"));
  return {
    onFinished,
    onTasks,
    refresh: (key: string) => {
      view.rerender(node(key));
    },
  };
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("background tasks", () => {
  it("shows nothing when a conversation has no tasks", async () => {
    const api = createApiClient();
    const list = vi.spyOn(api, "listSessionTasks").mockResolvedValue([]);
    mount(api);
    await waitFor(() => {
      expect(list).toHaveBeenCalled();
    });
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("counts running tasks, lists them with elapsed time and cancels one", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSessionTasks").mockResolvedValue([task()]);
    const cancel = vi.spyOn(api, "cancelRun").mockResolvedValue({} as never);
    const { onTasks } = mount(api);

    const pill = await screen.findByRole("button", { name: /1 task running in the background/ });
    expect(onTasks).toHaveBeenCalledWith([task().run_id]);
    fireEvent.click(pill);
    expect(screen.getByText("Check container updates")).toBeTruthy();
    expect(screen.getByText(/2 min/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(cancel).toHaveBeenCalledWith(task().run_id);
    });
  });

  it("names the bot doing each piece of work and shows what it answered", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSessionTasks").mockResolvedValue([
      task({
        bot_name: "Researcher",
        kind: "thread",
        state: "completed",
        finished_at: new Date().toISOString(),
        reply: "It is four.",
      }),
    ]);
    mount(api);

    fireEvent.click(await screen.findByRole("button", { name: /Task history/ }));
    expect(screen.getByText("Researcher")).toBeTruthy();
    expect(screen.getByText(/Conversation/)).toBeTruthy();
    expect(screen.getByText("It is four.")).toBeTruthy();
  });

  it("shows why a task failed and opens its conversation", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSessionTasks").mockResolvedValue([
      task({
        state: "failed",
        finished_at: new Date().toISOString(),
        failure: "Stopped: provider returned 401",
      }),
    ]);
    const onOpenSession = vi.fn().mockReturnValue(true);
    mount(api, { onOpenSession });

    fireEvent.click(await screen.findByRole("button", { name: /Task history/ }));
    expect(screen.getByText(/provider returned 401/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(onOpenSession).toHaveBeenCalledWith("44444444-4444-4444-8444-444444444444");
  });

  it("says when a handoff is waiting for a free slot", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSessionTasks").mockResolvedValue([task({ state: "queued", waiting: true })]);
    mount(api);

    fireEvent.click(await screen.findByRole("button", { name: /task/ }));
    expect(screen.getByText(/Waiting for a free slot/)).toBeTruthy();
  });

  it("opens a task window with instructions, plain-language steps and cancel", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSessionTasks").mockResolvedValue([task()]);
    vi.spyOn(api, "getRunActivity").mockResolvedValue(activity);
    const cancel = vi.spyOn(api, "cancelRun").mockRejectedValue(new Error("no connection"));
    mount(api);

    fireEvent.click(await screen.findByRole("button", { name: /running in the background/ }));
    fireEvent.click(screen.getByRole("button", { name: /Check container updates/ }));
    const dialog = await screen.findByRole("dialog");
    expect(await within(dialog).findByText("Ran a command")).toBeTruthy();
    expect(within(dialog).getByText("Found the compose file.")).toBeTruthy();
    expect(within(dialog).getByText("Running")).toBeTruthy();

    const more = within(dialog).getByRole("button", { name: "Show more" });
    fireEvent.click(more);
    expect(within(dialog).getByRole("button", { name: "Show less" })).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel task" }));
    await waitFor(() => {
      expect(cancel).toHaveBeenCalled();
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Close dialog" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(await screen.findByText("no connection")).toBeTruthy();
  });

  it("tells the conversation once when a running task ends", async () => {
    const api = createApiClient();
    const list = vi.spyOn(api, "listSessionTasks").mockResolvedValue([task()]);
    const { onFinished, refresh } = mount(api);
    await screen.findByRole("button", { name: /running in the background/ });
    expect(onFinished).not.toHaveBeenCalled();

    list.mockResolvedValue([task({ state: "completed", finished_at: new Date().toISOString() })]);
    refresh("b");
    await screen.findByRole("button", { name: /Task history/ });
    refresh("c");
    await waitFor(() => {
      expect(list).toHaveBeenCalledTimes(3);
    });
    expect(onFinished).toHaveBeenCalledTimes(1);
  });

  it("tells the conversation of a task that started and ended between two looks", async () => {
    const api = createApiClient();
    const list = vi.spyOn(api, "listSessionTasks").mockResolvedValue([]);
    const { onFinished, refresh } = mount(api);
    await waitFor(() => {
      expect(list).toHaveBeenCalledTimes(1);
    });
    list.mockResolvedValue([task({ state: "completed", finished_at: new Date().toISOString() })]);
    refresh("b");
    await waitFor(() => {
      expect(onFinished).toHaveBeenCalledTimes(1);
    });
  });

  it("on the first look tells only of a task that has just ended", async () => {
    for (const [ago, times] of [
      [3_600_000, 0],
      [1_000, 1],
    ] as const) {
      const api = createApiClient();
      const ended = new Date(Date.now() - ago).toISOString();
      vi.spyOn(api, "listSessionTasks").mockResolvedValue([
        task({ state: "completed", finished_at: ended }),
      ]);
      const { onFinished } = mount(api);
      await screen.findAllByRole("button", { name: /Task history/ });
      expect(onFinished).toHaveBeenCalledTimes(times);
      cleanup();
    }
  });

  it("treats only finished states as inactive", () => {
    expect(
      ["queued", "running", "suspended_approval"].map((s) => isTaskActive(s as never)),
    ).toEqual([true, true, true]);
    expect(["completed", "failed", "cancelled"].map((s) => isTaskActive(s as never))).toEqual([
      false,
      false,
      false,
    ]);
  });
});

describe("activity timeline", () => {
  it("names steps from the tool, never from model text", () => {
    const step = (tool: string) => ({ kind: "tool" as const, call_id: tool, tool });
    render(
      <AppIntlProvider>
        <ActivityTimeline
          steps={[
            step("read_file"),
            step("write_file"),
            step("web_search"),
            step("memory_remember"),
            step("start_background_task"),
            step("github:list_issues"),
            step("something_else"),
          ]}
        />
      </AppIntlProvider>,
    );
    for (const label of [
      "Reviewing files",
      "Updating files",
      "Searching the web",
      "Saving to memory",
      "Starting a background task",
      "Using github",
      "Using a tool",
    ]) {
      expect(screen.getAllByText(label).length).toBeGreaterThan(0);
    }
  });

  it("folds steps in a row into one line and keeps notes between them apart", () => {
    const step = (id: string, tool: string, tainted = false) => ({
      kind: "tool" as const,
      call_id: id,
      tool,
      status: "completed" as const,
      tainted,
    });
    const { container } = render(
      <AppIntlProvider>
        <ActivityTimeline
          steps={[
            step("a", "shell_exec"),
            step("b", "write_file", true),
            step("c", "shell_exec"),
            { kind: "note", text: "Halfway there." },
            step("d", "shell_exec"),
          ]}
        />
      </AppIntlProvider>,
    );
    const groups = container.querySelectorAll(".tool-group");
    expect(groups).toHaveLength(1);
    const summary = groups[0]?.querySelector("summary");
    expect(summary?.textContent).toContain("3 steps");
    expect(summary?.textContent).toContain("Ran a command · Updated files");
    // A tainted write inside the bot's own computer is not labelled as outside content.
    expect(summary?.querySelectorAll("[aria-label='Untrusted content']")).toHaveLength(0);
    expect(groups[0]?.hasAttribute("open")).toBe(false);
    // The single step after the note stands alone.
    expect(screen.getByText("Halfway there.")).toBeTruthy();
    expect(container.querySelectorAll(".tool-group__steps .tool-line")).toHaveLength(3);
  });
});

describe("how a finished step reads", () => {
  const tool = (id: string, status: "pending" | "completed" | "failed" | "stopped") => ({
    kind: "tool" as const,
    call_id: id,
    tool: "shell_exec",
    status,
  });

  it("says what it did once done, and marks a failed or stopped step", () => {
    render(
      <AppIntlProvider>
        <ActivityTimeline steps={[tool("a", "completed")]} />
      </AppIntlProvider>,
    );
    expect(screen.getByText("Ran a command")).toBeTruthy();
    expect(screen.queryByText("Running a command")).toBeNull();
    cleanup();

    const { container } = render(
      <AppIntlProvider>
        <ActivityTimeline
          steps={[tool("a", "completed"), tool("b", "failed"), tool("c", "stopped")]}
        />
      </AppIntlProvider>,
    );
    const summary = container.querySelector(".tool-group > summary");
    expect(summary?.textContent).toContain("1 failed");
    expect(container.querySelector(".tool-group")?.getAttribute("data-status")).toBe("failed");
    expect(screen.getByText("Failed")).toBeTruthy();
    expect(screen.getByText("Stopped")).toBeTruthy();
  });

  it("keeps the present tense while a step is still running", () => {
    render(
      <AppIntlProvider>
        <ActivityTimeline steps={[tool("a", "pending")]} />
      </AppIntlProvider>,
    );
    expect(screen.getByText("Running a command")).toBeTruthy();
  });
});

describe("a finished run's activity", () => {
  const tool = (id: string, status: "pending" | "completed" | "failed") => ({
    kind: "tool" as const,
    call_id: id,
    tool: "shell_exec",
    status,
    tainted: true,
  });

  it("folds into one closed line once the run has finished", () => {
    const { container } = render(
      <AppIntlProvider>
        <RunSteps
          finished
          steps={[
            tool("a", "completed"),
            { kind: "note", text: "Captions downloaded." },
            tool("b", "completed"),
            tool("c", "failed"),
          ]}
        />
      </AppIntlProvider>,
    );
    const folded = container.querySelector("details.run-activity");
    expect(folded).not.toBeNull();
    expect(folded?.hasAttribute("open")).toBe(false);
    const summary = folded?.querySelector(":scope > summary");
    expect(summary?.textContent).toContain("Worked through 3 steps");
    expect(summary?.textContent).toContain("1 failed");
    // Tainted output of the bot's own shell is not labelled as outside content.
    expect(summary?.querySelectorAll("[aria-label='Untrusted content']")).toHaveLength(0);
  });

  it("shows every step as it happens while the run works", () => {
    const { container } = render(
      <AppIntlProvider>
        <RunSteps finished={false} steps={[tool("a", "completed"), tool("b", "pending")]} />
      </AppIntlProvider>,
    );
    expect(container.querySelector("details.run-activity")).toBeNull();
    expect(screen.getAllByText("Running a command").length).toBeGreaterThan(0);
  });
});

describe("undoing a file write", () => {
  const UNDO = "44444444-4444-4444-8444-444444444444";
  const BOT = "33333333-3333-4333-8333-333333333333";
  const write = {
    kind: "tool" as const,
    call_id: "w1",
    tool: "write_file",
    status: "completed" as const,
    summary_redacted: `wrote 12 bytes\nundo_id: ${UNDO}`,
  };

  function renderTimeline(api: ReturnType<typeof createApiClient>, botId?: string) {
    return render(
      <AppIntlProvider>
        <UgglaAppProvider apiClient={api}>
          <ActivityTimeline steps={[write]} {...(botId ? { botId } : {})} />
        </UgglaAppProvider>
      </AppIntlProvider>,
    );
  }

  it("offers Undo for a write and puts the file back once", async () => {
    const api = createApiClient({ fetchImpl: () => Promise.resolve(new Response("{}")) });
    const undo = vi.spyOn(api, "undoWrite").mockResolvedValue(undefined);
    renderTimeline(api, BOT);
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => {
      expect(undo).toHaveBeenCalledWith(BOT, UNDO);
    });
    expect(await screen.findByText("Undone")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("says so when the write cannot be undone", async () => {
    const api = createApiClient({ fetchImpl: () => Promise.resolve(new Response("{}")) });
    vi.spyOn(api, "undoWrite").mockRejectedValue(new Error("nothing to undo"));
    renderTimeline(api, BOT);
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't undo this write.");
  });

  it("has no Undo without a bot to undo it on", () => {
    const api = createApiClient({ fetchImpl: () => Promise.resolve(new Response("{}")) });
    renderTimeline(api);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });
});

describe("undoing writes made by the other file tools", () => {
  it("offers Undo for an edit and for a change to the person's own files", () => {
    const api = createApiClient({ fetchImpl: () => Promise.resolve(new Response("{}")) });
    for (const tool of [
      "edit_file",
      "local_files_write",
      "local_files_delete",
      "local_files_export",
    ]) {
      const step: ActivityStep = {
        kind: "tool",
        call_id: tool,
        tool,
        status: "completed",
        summary_redacted: "done\nundo_id: 99999999-9999-4999-8999-999999999999",
      };
      const view = render(
        <AppIntlProvider>
          <UgglaAppProvider apiClient={api}>
            <ActivityTimeline steps={[step]} botId="bot-1" />
          </UgglaAppProvider>
        </AppIntlProvider>,
      );
      expect(screen.getByRole("button", { name: "Undo" }), tool).toBeTruthy();
      view.unmount();
    }
  });

  it("offers no Undo for a tool that has nothing to undo", () => {
    const api = createApiClient({ fetchImpl: () => Promise.resolve(new Response("{}")) });
    const step: ActivityStep = {
      kind: "tool",
      call_id: "r",
      tool: "read_file",
      status: "completed",
      summary_redacted: "undo_id: 99999999-9999-4999-8999-999999999999",
    };
    render(
      <AppIntlProvider>
        <UgglaAppProvider apiClient={api}>
          <ActivityTimeline steps={[step]} botId="bot-1" />
        </UgglaAppProvider>
      </AppIntlProvider>,
    );
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });
});

describe("a question from the bot", () => {
  const asked = (args: string): ActivityStep => ({
    kind: "tool",
    call_id: "q1",
    tool: "ask_user",
    status: "completed",
    args_redacted: args,
  });

  function renderQuestion(args: string, answer: ((text: string) => void) | null) {
    const api = createApiClient({ fetchImpl: () => Promise.resolve(new Response("{}")) });
    return render(
      <AppIntlProvider>
        <UgglaAppProvider apiClient={api}>
          <AnswerContext.Provider value={answer}>
            <ActivityTimeline steps={[asked(args)]} />
          </AnswerContext.Provider>
        </UgglaAppProvider>
      </AppIntlProvider>,
    );
  }

  it("shows the question with its choices and sends the one picked, once", () => {
    const answer = vi.fn();
    renderQuestion('{"question":"Which file?","options":["a.csv","b.csv"]}', answer);
    expect(screen.getByText("Which file?")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "b.csv" }));
    expect(answer).toHaveBeenCalledExactlyOnceWith("b.csv");
    // The other choices are closed once one is made.
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "a.csv" }).disabled).toBe(true);
  });

  it("shows a free question as text, never as markup", () => {
    renderQuestion('{"question":"Is <b>this</b> ok?"}', vi.fn());
    expect(screen.getByText("Is <b>this</b> ok?")).toBeTruthy();
    expect(document.querySelector("b")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("falls back to the plain tool line when the arguments are not a question", () => {
    renderQuestion("not json", vi.fn());
    expect(screen.getByText("Asked you a question")).toBeTruthy();
  });

  it("cannot be answered where the chat gave no way to", () => {
    renderQuestion('{"question":"Which?","options":["x"]}', null);
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "x" }).disabled).toBe(true);
  });
});

describe("the bot's task list", () => {
  it("shows an update_plan call as a checklist, not as raw arguments", () => {
    const items = [
      { text: "Find the notes", status: "done" },
      { text: "Summarise <b>them</b>", status: "in_progress" },
      { text: "Reply", status: "pending" },
    ];
    render(
      <AppIntlProvider>
        <ActivityTimeline
          steps={[
            {
              kind: "tool",
              call_id: "p1",
              tool: "update_plan",
              args_redacted: JSON.stringify({ items }),
              summary_redacted: "Plan updated: 1 of 3 done.",
              tainted: false,
              status: "completed",
            },
          ]}
        />
      </AppIntlProvider>,
    );
    const list = screen.getByRole("list", { name: "Task list" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(3);
    // Text from the model is shown as text, never as markup.
    expect(within(list).getByText("Summarise <b>them</b>")).toBeTruthy();
    expect(screen.queryByText("Args (redacted):")).toBeNull();
  });

  it("falls back to the plain tool line when the arguments are not a plan", () => {
    render(
      <AppIntlProvider>
        <ActivityTimeline
          steps={[
            {
              kind: "tool",
              call_id: "p2",
              tool: "update_plan",
              args_redacted: "not json",
              tainted: false,
              status: "completed",
            },
          ]}
        />
      </AppIntlProvider>,
    );
    expect(screen.queryByRole("list", { name: "Task list" })).toBeNull();
    expect(screen.getByText("Updated its task list")).toBeTruthy();
  });
});
