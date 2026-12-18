import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createApiClient } from "../../api/client";
import type { PageSummary, PageView } from "../../api/types";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { PagesView } from "./PagesView";

function summary(over: Partial<PageSummary> = {}): PageSummary {
  return {
    id: "11111111-1111-4111-8111-111111111111",
    bot_id: "22222222-2222-4222-8222-222222222222",
    bot_name: "Researcher",
    slug: "weekly",
    title: "Weekly report",
    version: 3,
    tainted: false,
    created_at: "2026-12-01T09:00:00Z",
    updated_at: "2026-12-08T09:00:00Z",
    ...over,
  };
}

function mount(api: ReturnType<typeof createApiClient>): void {
  render(
    <AppIntlProvider>
      <UgglaAppProvider apiClient={api} initialSession={null} initialPolicyLock={null}>
        <PagesView />
      </UgglaAppProvider>
    </AppIntlProvider>,
  );
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("pages", () => {
  it("says so when no bot has written a page", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listPages").mockResolvedValue([]);
    mount(api);
    expect(await screen.findByText(/No pages yet/)).toBeTruthy();
  });

  it("lists pages with their bot and version, and reads one as safe text", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listPages").mockResolvedValue([summary()]);
    const view: PageView = {
      ...summary({ tainted: true }),
      content: "# Week 3\n\nAll quiet.\n\n<script>alert(1)</script>",
    };
    vi.spyOn(api, "getPage").mockResolvedValue(view);
    mount(api);

    fireEvent.click(await screen.findByRole("button", { name: /Weekly report/ }));
    expect(await screen.findByText("All quiet.")).toBeTruthy();
    expect(screen.getByText(/Researcher · v3/)).toBeTruthy();
    expect(screen.getByText(/Written after reading untrusted content/)).toBeTruthy();
    expect(document.querySelector("script")).toBeNull();
  });

  it("auto-selects the most recent page and filters the list by search query", async () => {
    const api = createApiClient();
    const older = summary({
      id: "11111111-1111-4111-8111-111111111111",
      title: "Older summary",
      bot_name: "Planner",
      updated_at: "2026-12-01T09:00:00Z",
    });
    const newer = summary({
      id: "33333333-3333-4333-8333-333333333333",
      title: "Latest energy digest",
      bot_name: "Researcher",
      updated_at: "2026-12-10T09:00:00Z",
    });
    vi.spyOn(api, "listPages").mockResolvedValue([older, newer]);
    vi.spyOn(api, "getPage").mockImplementation((id) =>
      Promise.resolve({
        ...(id === newer.id ? newer : older),
        content: id === newer.id ? "Newest body" : "Older body",
      }),
    );
    mount(api);

    expect(await screen.findByText("Newest body")).toBeTruthy();
    const search = screen.getByRole("searchbox", { name: /Search pages/ });
    fireEvent.change(search, { target: { value: "Older" } });
    expect(screen.queryByRole("button", { name: /Latest energy digest/ })).toBeNull();
    expect(screen.getByRole("button", { name: /Older summary/ })).toBeTruthy();
  });

  it("deletes a page and refreshes the list", async () => {
    const api = createApiClient();
    const list = vi.spyOn(api, "listPages").mockResolvedValue([summary()]);
    vi.spyOn(api, "getPage").mockResolvedValue({ ...summary(), content: "x" });
    const del = vi.spyOn(api, "deletePage").mockResolvedValue(undefined);
    mount(api);

    fireEvent.click(await screen.findByRole("button", { name: /Weekly report/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Delete" }));
    await waitFor(() => {
      expect(del).toHaveBeenCalledWith(summary().id);
    });
    await waitFor(() => {
      expect(list).toHaveBeenCalledTimes(2);
    });
  });
});
