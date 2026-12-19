import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createApiClient, type BotDigest } from "../../api/client";
import type { BotRecord, UiSession } from "../../api/types";
import { UgglaAppProvider } from "../../state/sessionStore";
import { DigestCard } from "./DigestCard";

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

const DIGEST: BotDigest = {
  bot_id: "bot-1",
  since: "2026-12-12T00:00:00Z",
  conversations: ["Q4 report"],
  runs: 1,
  runs_succeeded: 1,
  runs_failed: 0,
  tool_calls: 9,
  cost_micro_eur: 120_000,
  tasks: [{ title: "Follow up", status: "waiting", waiting_on: "Finance" }],
  notifications: [],
  text: "",
};

function mount(locale: "en" | "de"): HTMLElement {
  const api = createApiClient({ baseUrl: "http://api.test" });
  vi.spyOn(api, "listBots").mockResolvedValue([{ id: "bot-1", name: "Atlas" } as BotRecord]);
  vi.spyOn(api, "getBotDigest").mockResolvedValue(DIGEST);
  vi.spyOn(api, "sendBotDigest").mockResolvedValue({ delivered: ["app", "slack"] });
  // UgglaAppProvider reads the language from this browser's storage, as the app does.
  window.localStorage.setItem("uggla.locale", locale);
  return render(
    <UgglaAppProvider apiClient={api} initialSession={SESSION} initialPolicyLock={null}>
      <DigestCard />
    </UgglaAppProvider>,
  ).container;
}

afterEach(() => {
  window.localStorage.removeItem("uggla.locale");
  vi.restoreAllMocks();
});

describe("DigestCard", () => {
  it("is written in German for a German reader, plurals included", async () => {
    const container = mount("de");
    expect(await screen.findByText("Was ich heute getan habe")).toBeInTheDocument();
    expect(await screen.findByTestId("digest")).toHaveTextContent(
      "1 Lauf (1 abgeschlossen, 0 fehlgeschlagen), 9 Werkzeugaufrufe, Kosten EUR 0.12",
    );
    expect(screen.getByText(/Aufgabe „Follow up“: waiting \(wartet auf Finance\)/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Digest an meine Kanäle senden" })).toBeVisible();
    expect(container.textContent).not.toMatch(/What I did today|Send digest/);
  });

  it("keeps the English wording, with the singular where there is one", async () => {
    mount("en");
    expect(await screen.findByTestId("digest")).toHaveTextContent(
      "1 run (1 finished, 0 failed), 9 tool calls, spend EUR 0.12 in the last 24 hours.",
    );
  });

  it("styles its own markup through classes, not inline styles", async () => {
    const container = mount("en");
    const digest = await screen.findByTestId("digest");
    expect(digest.hasAttribute("style")).toBe(false);
    expect(digest.querySelectorAll("[style]")).toHaveLength(0);
    expect(container.querySelector(".digest__bot")?.hasAttribute("style")).toBe(false);
    expect(digest.querySelector(".digest__tasks")).not.toBeNull();
  });
});
