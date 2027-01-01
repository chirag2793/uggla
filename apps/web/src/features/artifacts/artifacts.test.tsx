import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createApiClient } from "../../api/client";
import type { Artifact, BotRecord } from "../../api/types";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { ArtifactsView } from "./ArtifactsView";

const BOT = { id: "22222222-2222-4222-8222-222222222222", name: "Researcher" } as BotRecord;

function file(over: Partial<Artifact> = {}): Artifact {
  return {
    path: "summary.md",
    name: "summary.md",
    kind: "markdown",
    size: 2048,
    modified_at: "2026-12-08T09:00:00Z",
    previewable: true,
    ...over,
  };
}

function mount(api: ReturnType<typeof createApiClient>, bots: BotRecord[] = [BOT]): void {
  vi.spyOn(api, "listBots").mockResolvedValue(bots);
  render(
    <AppIntlProvider>
      <UgglaAppProvider apiClient={api} initialSession={null} initialPolicyLock={null}>
        <ArtifactsView />
      </UgglaAppProvider>
    </AppIntlProvider>,
  );
}

// jsdom has neither, and the type and bot menus use both.
beforeAll(() => {
  HTMLElement.prototype.scrollIntoView = vi.fn();
  HTMLElement.prototype.hasPointerCapture = () => false;
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("files", () => {
  it("says so when a bot has made nothing", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listArtifacts").mockResolvedValue([]);
    mount(api);
    expect(await screen.findByText(/No files yet/)).toBeTruthy();
  });

  it("offers each kind as a filter and shows text as text, never as markup", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listArtifacts").mockResolvedValue([
      file(),
      file({ path: "reports/q3.docx", name: "q3.docx", kind: "document", previewable: false }),
    ]);
    const previewSpy = vi
      .spyOn(api, "previewArtifact")
      .mockResolvedValue({ path: "summary.md", text: "# Q3 <script>x</script>", truncated: true });
    vi.spyOn(api, "artifactHistory").mockResolvedValue([]);
    mount(api);

    await userEvent.click(await screen.findByRole("combobox", { name: "Type" }));
    expect(screen.getByRole("option", { name: "Documents" })).toBeTruthy();
    expect(screen.getByRole("option", { name: "Notes and reports" })).toBeTruthy();
    await userEvent.click(screen.getByRole("option", { name: "All types" }));
    fireEvent.click(screen.getByRole("button", { name: /summary\.md/ }));
    expect(await screen.findByText("# Q3 <script>x</script>")).toBeTruthy();
    expect(document.querySelector("script")).toBeNull();
    expect(screen.getByText(/Only the start is shown/)).toBeTruthy();
    expect(previewSpy).toHaveBeenCalledWith(BOT.id, "summary.md");
    const link = screen.getByRole("link", { name: "Download" });
    expect(link.getAttribute("href")).toContain(
      `/v1/bots/${BOT.id}/artifacts/file?path=summary.md`,
    );
  });

  it("narrows the files by type and by name, and closes the panel", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listArtifacts").mockResolvedValue([
      file(),
      file({ path: "q3.docx", name: "q3.docx", kind: "document", previewable: false }),
    ]);
    vi.spyOn(api, "previewArtifact").mockResolvedValue({
      path: "summary.md",
      text: "hello",
      truncated: false,
    });
    vi.spyOn(api, "artifactHistory").mockResolvedValue([]);
    mount(api);

    await screen.findByRole("button", { name: /summary\.md/ });
    await userEvent.click(screen.getByRole("combobox", { name: "Type" }));
    await userEvent.click(screen.getByRole("option", { name: "Documents" }));
    expect(screen.queryByRole("button", { name: /summary\.md/ })).toBeNull();
    expect(screen.getByRole("button", { name: /q3\.docx/ })).toBeTruthy();
    await userEvent.click(screen.getByRole("combobox", { name: "Type" }));
    await userEvent.click(screen.getByRole("option", { name: "All types" }));
    fireEvent.click(screen.getByRole("button", { name: "Search files" }));
    fireEvent.change(screen.getByRole("searchbox", { name: "Search files" }), {
      target: { value: "SUMM" },
    });
    expect(screen.queryByRole("button", { name: /q3\.docx/ })).toBeNull();
    fireEvent.change(screen.getByRole("searchbox", { name: "Search files" }), {
      target: { value: "zzz" },
    });
    expect(screen.getByText("No files match.")).toBeTruthy();
    fireEvent.change(screen.getByRole("searchbox", { name: "Search files" }), {
      target: { value: "" },
    });

    fireEvent.click(screen.getByRole("button", { name: /summary\.md/ }));
    expect(await screen.findByRole("complementary", { name: "summary.md" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("complementary", { name: "summary.md" })).toBeNull();
  });

  it("lists every bot's files together, newest first, and narrows them to one bot", async () => {
    const api = createApiClient();
    const writer = { id: "33333333-3333-4333-8333-333333333333", name: "Writer" } as BotRecord;
    vi.spyOn(api, "listArtifacts").mockImplementation((id) =>
      id === writer.id
        ? Promise.resolve([file({ path: "new.md", modified_at: "2026-12-09T09:00:00Z" })])
        : Promise.resolve([file({ path: "old.md" })]),
    );
    mount(api, [BOT, writer]);

    await screen.findByRole("button", { name: /old\.md/ });
    const rows = (): string[] =>
      within(screen.getByRole("list", { name: "Files" }))
        .getAllByRole("button")
        .map((row) => row.textContent);
    expect(rows()[0]).toContain("new.mdWriter");
    expect(rows()[1]).toContain("old.mdResearcher");

    await userEvent.click(screen.getByRole("combobox", { name: "Bot" }));
    await userEvent.click(screen.getByRole("option", { name: "Writer" }));
    expect(rows()).toHaveLength(1);
  });

  it("still shows the other bots' files when one bot cannot be read", async () => {
    const api = createApiClient();
    const broken = { id: "33333333-3333-4333-8333-333333333333", name: "Broken" } as BotRecord;
    vi.spyOn(api, "listArtifacts").mockImplementation((id) =>
      id === broken.id ? Promise.reject(new Error("no folder")) : Promise.resolve([file()]),
    );
    mount(api, [BOT, broken]);
    expect(await screen.findByRole("button", { name: /summary\.md/ })).toBeTruthy();
    expect(screen.getByRole("alert")).toHaveTextContent("no folder");
  });

  it("does not ask for a text preview of a binary file", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listArtifacts").mockResolvedValue([
      file({ path: "q3.docx", name: "q3.docx", kind: "document", previewable: false }),
    ]);
    const previewSpy = vi.spyOn(api, "previewArtifact");
    vi.spyOn(api, "artifactHistory").mockResolvedValue([]);
    mount(api);
    fireEvent.click(await screen.findByRole("button", { name: /q3\.docx/ }));
    await screen.findByRole("link", { name: "Download" });
    expect(previewSpy).not.toHaveBeenCalled();
  });

  it("restores an earlier version and refreshes", async () => {
    const api = createApiClient();
    const list = vi.spyOn(api, "listArtifacts").mockResolvedValue([file()]);
    vi.spyOn(api, "previewArtifact").mockResolvedValue({
      path: "summary.md",
      text: "v2",
      truncated: false,
    });
    vi.spyOn(api, "artifactHistory").mockResolvedValue([
      { id: "v1", saved_at: "2026-12-07T09:00:00Z", existed: true, size: 10 },
    ]);
    const restore = vi.spyOn(api, "restoreArtifactVersion").mockResolvedValue(undefined);
    mount(api);

    fireEvent.click(await screen.findByRole("button", { name: /summary\.md/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Restore" }));
    await waitFor(() => {
      expect(restore).toHaveBeenCalledWith(BOT.id, "v1");
    });
    await waitFor(() => {
      expect(list).toHaveBeenCalledTimes(2);
    });
  });
});
