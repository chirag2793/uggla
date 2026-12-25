import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { createApiClient } from "../../api/client";
import type { BotRecord, SkillProposal, SkillSummary } from "../../api/types";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { SkillsView } from "./SkillsView";

const BOT = { id: "22222222-2222-4222-8222-222222222222", name: "Researcher" } as BotRecord;
const SKILL: SkillSummary = {
  id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
  name: "weekly-report",
  versions: [
    { id: "v1", version: 1, digest_hex: "00", created_at: "2026-12-01T09:00:00Z" },
    { id: "v2", version: 2, digest_hex: "11", created_at: "2026-12-05T09:00:00Z" },
  ],
};

function mount(api: ReturnType<typeof createApiClient>): void {
  vi.spyOn(api, "listBots").mockResolvedValue([BOT]);
  render(
    <AppIntlProvider>
      <UgglaAppProvider apiClient={api} initialSession={null} initialPolicyLock={null}>
        <SkillsView />
      </UgglaAppProvider>
    </AppIntlProvider>,
  );
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("skills", () => {
  it("allows the latest version of a library skill for the bot", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSkills").mockResolvedValue([SKILL]);
    vi.spyOn(api, "listBotSkills").mockResolvedValue([]);
    vi.spyOn(api, "listSkillProposals").mockResolvedValue([]);
    const allow = vi.spyOn(api, "allowBotSkill").mockResolvedValue(undefined);
    mount(api);

    expect(await screen.findByText("2 versions")).toBeTruthy();
    expect(screen.getByText("Off")).toBeTruthy();
    fireEvent.click(screen.getByRole("switch", { name: "Allow weekly-report for Researcher" }));
    await waitFor(() => {
      expect(allow).toHaveBeenCalledWith(BOT.id, SKILL.id, "v2");
    });
  });

  it("shows the pinned version and removes a skill", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSkills").mockResolvedValue([SKILL]);
    vi.spyOn(api, "listBotSkills").mockResolvedValue([
      { skill_id: SKILL.id, name: "weekly-report", version_id: "v1" },
    ]);
    vi.spyOn(api, "listSkillProposals").mockResolvedValue([]);
    const revoke = vi.spyOn(api, "revokeBotSkill").mockResolvedValue(undefined);
    mount(api);

    expect(await screen.findByText("Version 1")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Use latest version (v2)" })).toBeTruthy();
    fireEvent.click(screen.getByRole("switch", { name: "Allow weekly-report for Researcher" }));
    await waitFor(() => {
      expect(revoke).toHaveBeenCalledWith(BOT.id, SKILL.id);
    });
  });

  it("shows what a skill is for and a way to write the first one when there are none", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSkills").mockResolvedValue([]);
    vi.spyOn(api, "listBotSkills").mockResolvedValue([]);
    vi.spyOn(api, "listSkillProposals").mockResolvedValue([]);
    mount(api);
    expect(await screen.findByText("No skills yet")).toBeTruthy();
    expect(screen.getByText(/A skill is a set of steps Researcher follows/)).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "New skill" })).toHaveLength(2);
  });

  it("writes a new skill, shows what the bot will see, saves it and allows it", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSkills").mockResolvedValue([]);
    vi.spyOn(api, "listBotSkills").mockResolvedValue([]);
    vi.spyOn(api, "listSkillProposals").mockResolvedValue([]);
    const publish = vi.spyOn(api, "publishSkill").mockResolvedValue({
      skill_id: "s1",
      version_id: "sv1",
      version: 1,
      digest_hex: "00",
    });
    const allow = vi.spyOn(api, "allowBotSkill").mockResolvedValue(undefined);
    mount(api);

    fireEvent.click(
      (await screen.findAllByRole("button", { name: "New skill" }))[0] as HTMLElement,
    );
    const dialog = await screen.findByRole("dialog");
    const save = within(dialog).getByRole<HTMLButtonElement>("button", { name: "Save skill" });
    expect(save.disabled).toBe(true);
    fireEvent.change(within(dialog).getByLabelText(/^Name/), {
      target: { value: "  weekly-report " },
    });
    fireEvent.change(within(dialog).getByLabelText(/^When to use it/), {
      target: { value: "Every Friday" },
    });
    fireEvent.change(within(dialog).getByLabelText(/^Steps/), {
      target: { value: "1. Collect the numbers\n2. Write the summary" },
    });
    expect(within(dialog).getByTestId("skill-preview").textContent).toBe(
      "weekly-report\nEvery Friday\n\n1. Collect the numbers\n2. Write the summary",
    );
    fireEvent.click(save);
    await waitFor(() => {
      expect(publish).toHaveBeenCalledWith({
        manifest: {
          name: "weekly-report",
          version_label: "1.0",
          description: "Every Friday",
          declared_permissions: {},
        },
        instructions: "1. Collect the numbers\n2. Write the summary",
      });
    });
    await waitFor(() => {
      expect(allow).toHaveBeenCalledWith(BOT.id, "s1", "sv1");
    });
  });

  it("turns learning on, and shows what a suggested change takes out and adds", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listSkills").mockResolvedValue([SKILL]);
    vi.spyOn(api, "listBotSkills").mockResolvedValue([]);
    vi.spyOn(api, "getBotLearning").mockResolvedValue({ on: false, last: null });
    const set = vi.spyOn(api, "setBotLearning").mockResolvedValue({
      on: true,
      last: { at: "2026-12-20T09:00:00Z", facts: 2, skill: null, refused: "it was too long" },
    });
    vi.spyOn(api, "listSkillProposals").mockResolvedValue([
      {
        id: "p2",
        kind: "skill_update",
        bot_id: BOT.id,
        tainted: false,
        state: "open",
        created_at: "2026-12-20T09:00:00Z",
        bundle: { manifest: { name: "weekly-report" }, instructions: "1. New" },
        change: {
          base_version: 2,
          dropped_percent: 10,
          removed: ["1. Old"],
          added: ["1. New"],
          why: "You corrected me.",
        },
      },
    ]);
    mount(api);
    expect((await screen.findByTestId("skill-diff")).textContent).toBe("- 1. Old\n+ 1. New");
    expect(screen.getByText("You corrected me.")).toBeTruthy();
    fireEvent.click(
      await screen.findByRole("switch", { name: "Let Researcher suggest what to remember" }),
    );
    expect(await screen.findByText(/2 facts\./)).toBeTruthy();
    expect(screen.getByText(/because it was too long/)).toBeTruthy();
    expect(set).toHaveBeenCalledWith(BOT.id, true);
  });

  it("holds a taught skill for approval and shows what it would do", async () => {
    const api = createApiClient();
    const proposal: SkillProposal = {
      id: "p1",
      kind: "teach_skill",
      bot_id: BOT.id,
      tainted: true,
      state: "open",
      created_at: "2026-12-08T09:00:00Z",
      bundle: {
        manifest: { name: "file-expenses", description: "Files an expense" },
        instructions: "1. Open the portal\n2. Click <b>Submit</b>",
      },
    };
    vi.spyOn(api, "listSkills").mockResolvedValue([]);
    vi.spyOn(api, "listBotSkills").mockResolvedValue([]);
    vi.spyOn(api, "listSkillProposals").mockResolvedValue([
      proposal,
      { ...proposal, id: "other", bot_id: "someone-else" },
    ]);
    const decide = vi.spyOn(api, "decideSkillProposal").mockResolvedValue(undefined);
    mount(api);

    expect(await screen.findByText("file-expenses")).toBeTruthy();
    expect(screen.getAllByText("file-expenses")).toHaveLength(1);
    expect(screen.getByText(/Recorded from page content/)).toBeTruthy();
    // Steps are shown as text, never as markup.
    expect(screen.getByText(/Click <b>Submit<\/b>/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Reject" }));
    await waitFor(() => {
      expect(decide).toHaveBeenCalledWith("p1", false);
    });
  });

  it("shows that it is loading, then an error with a way to try again", async () => {
    const api = createApiClient();
    let fail: (reason: Error) => void = () => {};
    const firstLoad = new Promise<never>((_, reject) => {
      fail = reject;
    });
    // The view handles the failure; this only stops Vitest from also reporting it as unhandled.
    firstLoad.catch(() => {});
    vi.spyOn(api, "listSkills").mockReturnValueOnce(firstLoad).mockResolvedValue([SKILL]);
    vi.spyOn(api, "listBotSkills").mockResolvedValue([]);
    vi.spyOn(api, "listSkillProposals").mockResolvedValue([]);
    mount(api);

    expect(await screen.findByRole("status")).toHaveTextContent("Loading...");
    fail(new Error("skills are unavailable"));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("skills are unavailable");
    expect(screen.queryByText("Loading...")).toBeNull();
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("2 versions")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});
