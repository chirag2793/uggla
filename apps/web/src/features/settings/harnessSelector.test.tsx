import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { describe, expect, it, vi } from "vitest";
import { createApiClient } from "../../api/client";
import type { HarnessInfo, HarnessesView } from "../../api/types";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { HarnessSelector } from "./HarnessSelector";

const AGY_HARNESS: HarnessInfo = {
  id: "antigravity",
  name: "Antigravity",
  status: "in_use",
  models: [{ id: "gemini-pro", name: "Gemini Pro" }],
  install_command: "curl -fsSL https://antigravity.google/install.sh | sh",
  api_key_env: "GEMINI_API_KEY",
  api_key_configured: false,
};

const CLAUDE_HARNESS: HarnessInfo = {
  id: "claude-code",
  name: "Claude Code",
  status: "unauthenticated",
  models: [],
  auth_hint: "Sign in to Claude Code.",
  install_command: "npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp",
  api_key_env: "ANTHROPIC_API_KEY",
  api_key_configured: false,
};

const BASE_VIEW: HarnessesView = {
  shared_server_mode: false,
  active_id: "antigravity",
  harnesses: [AGY_HARNESS, CLAUDE_HARNESS],
};

function mount(api: ReturnType<typeof createApiClient>) {
  return render(
    <AppIntlProvider>
      <UgglaAppProvider apiClient={api} initialSession={null} initialPolicyLock={null}>
        <HarnessSelector />
      </UgglaAppProvider>
    </AppIntlProvider>,
  );
}

describe("HarnessSelector", () => {
  it("renders In use and Sign in states cleanly and passes axe", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listHarnesses").mockResolvedValue(BASE_VIEW);
    const { container } = mount(api);

    expect(await screen.findByText("Antigravity")).toBeInTheDocument();
    expect(screen.getByText("In use")).toBeInTheDocument();
    expect(screen.getByText("Claude Code")).toBeInTheDocument();
    expect(screen.getByText("Signed out")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();

    const results = await axe.run(container);
    expect(results.violations).toEqual([]);
  });

  it("switches to a ready harness and triggers login on an unauthenticated one", async () => {
    const user = userEvent.setup();
    const api = createApiClient();
    vi.spyOn(api, "listHarnesses").mockResolvedValue({
      ...BASE_VIEW,
      harnesses: [
        AGY_HARNESS,
        { ...CLAUDE_HARNESS, status: "ready", models: [{ id: "claude-sonnet" }] },
      ],
    });
    const selectSpy = vi.spyOn(api, "selectHarness").mockResolvedValue({
      ...BASE_VIEW,
      active_id: "claude-code",
      harnesses: [
        { ...AGY_HARNESS, status: "ready" },
        { ...CLAUDE_HARNESS, status: "in_use" },
      ],
    });
    mount(api);

    await user.click(await screen.findByRole("button", { name: "Use" }));
    await waitFor(() => {
      expect(selectSpy).toHaveBeenCalledWith("claude-code");
    });
  });

  it("opens install dialog for not_installed harness and displays shared server warning", async () => {
    const user = userEvent.setup();
    const api = createApiClient();
    vi.spyOn(api, "listHarnesses").mockResolvedValue({
      shared_server_mode: true,
      harnesses: [
        { ...AGY_HARNESS, status: "not_installed" },
        { ...CLAUDE_HARNESS, status: "error", error: "binary crashed" },
      ],
    });
    mount(api);

    expect(await screen.findByTestId("harness-shared-warning")).toBeInTheDocument();
    expect(screen.getByText("binary crashed")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add" }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(screen.getByText(/antigravity\.google\/install\.sh/)).toBeInTheDocument();
  });

  it("calls loginHarness when Sign in is clicked and displays returned auth link", async () => {
    const user = userEvent.setup();
    const api = createApiClient();
    vi.spyOn(api, "listHarnesses").mockResolvedValue(BASE_VIEW);
    const loginSpy = vi.spyOn(api, "loginHarness").mockResolvedValue({
      ok: true,
      id: "claude-code",
      message: "Complete login in browser.",
      url: "https://console.anthropic.com/login",
    });
    mount(api);

    await user.click(await screen.findByRole("button", { name: "Sign in" }));
    await waitFor(() => {
      expect(loginSpy).toHaveBeenCalledWith("claude-code");
    });
    expect(await screen.findByText("Complete login in browser.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "https://console.anthropic.com/login" })).toBeVisible();
  });
});
