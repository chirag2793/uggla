import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { beforeAll, describe, expect, it, vi } from "vitest";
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
  can_sign_in: true,
  account: "Google AI Pro · Trial",
};

const CLAUDE_HARNESS: HarnessInfo = {
  id: "claude-code",
  name: "Claude Code",
  status: "unauthenticated",
  models: [],
  auth_hint: "Claude Code runs here with an Anthropic API key only.",
  install_command: "npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp",
  api_key_env: "ANTHROPIC_API_KEY",
  api_key_configured: false,
  can_sign_in: false,
};

// Antigravity before any sign-in: no plan known yet.
const SIGNED_OUT_AGY: HarnessInfo = {
  id: AGY_HARNESS.id,
  name: AGY_HARNESS.name,
  status: "unauthenticated",
  models: [],
  install_command: AGY_HARNESS.install_command,
  api_key_env: AGY_HARNESS.api_key_env,
  api_key_configured: false,
  can_sign_in: true,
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

describe("HarnessSelector", () => {
  it("shows the signed-in plan, and offers no Claude sign-in, only an API key", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listHarnesses").mockResolvedValue(BASE_VIEW);
    const { container } = mount(api);

    expect(await screen.findByText("Antigravity")).toBeInTheDocument();
    expect(screen.getByText("In use")).toBeInTheDocument();
    expect(screen.getByText("Google AI Pro · Trial")).toBeInTheDocument();
    expect(screen.getByText("Claude Code")).toBeInTheDocument();
    expect(screen.getByText("Needs ANTHROPIC_API_KEY")).toBeInTheDocument();
    // Anthropic does not allow Claude subscription sign-in in third-party apps.
    expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();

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

  it("chooses the model and keeps the effort, and can go back to the agent's own", async () => {
    const user = userEvent.setup();
    const api = createApiClient();
    const agy: HarnessInfo = {
      ...AGY_HARNESS,
      models: [{ id: "small", name: "Small" }, { id: "big" }],
      model: "small",
      effort: "low",
      efforts: ["low", "high"],
      can_choose_model: true,
    };
    vi.spyOn(api, "listHarnesses").mockResolvedValue({ ...BASE_VIEW, harnesses: [agy] });
    const choose = vi
      .spyOn(api, "chooseHarnessModel")
      .mockResolvedValueOnce({ ...BASE_VIEW, harnesses: [{ ...agy, model: "big" }] })
      .mockRejectedValueOnce(new Error("not offered"));
    mount(api);

    const model = await screen.findByRole("combobox", { name: "Model" });
    expect(model).toHaveTextContent("Small");
    await user.click(model);
    await user.click(await screen.findByRole("option", { name: "big" }));
    expect(choose).toHaveBeenLastCalledWith("antigravity", { model: "big", effort: "low" });
    await waitFor(() => {
      expect(screen.getByRole("combobox", { name: "Model" })).toHaveTextContent("big");
    });

    await user.click(screen.getByRole("combobox", { name: "Reasoning effort" }));
    await user.click(await screen.findByRole("option", { name: "Chosen by the agent" }));
    expect(choose).toHaveBeenLastCalledWith("antigravity", { model: "big" });
    expect(await screen.findByText("not offered")).toBeInTheDocument();
  });

  it("says why Claude Code needs a key although Claude is signed in here", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listHarnesses").mockResolvedValue(BASE_VIEW);
    mount(api);
    const card = (await screen.findByText("Needs ANTHROPIC_API_KEY")).closest("[role=listitem]");
    expect(card).toHaveTextContent("not your Claude login. Set ANTHROPIC_API_KEY for the Uggla");
    expect(screen.getAllByText(/not your Claude login/)).toHaveLength(1);
  });

  describe("with the person's own Claude sign-in", () => {
    const OWN: HarnessInfo = {
      ...CLAUDE_HARNESS,
      install_command: "npm install -g @anthropic-ai/claude-code",
      sign_in_command: "claude auth login",
      confinement: "none",
    };
    const show = (harness: HarnessInfo, shared = false) => {
      const api = createApiClient();
      const list = vi.spyOn(api, "listHarnesses").mockResolvedValue({
        shared_server_mode: shared,
        harnesses: [harness],
      });
      return { ...mount(api), api, list };
    };
    const current = () => screen.getAllByRole("listitem").find((li) => li.ariaCurrent === "step");

    it("leads from install over sign-in to ready and says who pays", async () => {
      const user = userEvent.setup();
      const { container, api, list } = show({ ...OWN, status: "not_installed" });
      const login = vi.spyOn(api, "loginHarness");
      expect(await screen.findByText("npm install -g @anthropic-ai/claude-code")).toBeVisible();
      expect(current()).toHaveTextContent(/^Install/);
      expect(screen.queryByText("claude auth login")).toBeNull();

      list.mockResolvedValue({ shared_server_mode: false, harnesses: [OWN] });
      await user.click(screen.getByRole("button", { name: "Check again" }));
      expect(await screen.findByText("claude auth login")).toBeVisible();
      expect(current()).toHaveTextContent(/^Sign in/);
      expect(screen.getByText("Signed out")).toBeInTheDocument();
      // Uggla signs nobody in, and asks for no key here.
      expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();
      expect(screen.queryByText(/ANTHROPIC_API_KEY/)).toBeNull();
      expect(screen.getByText(/Anthropic bills you per use/)).toBeInTheDocument();
      const results = await axe.run(container);
      expect(results.violations).toEqual([]);

      await user.click(screen.getByRole("button", { name: "Copy command" }));
      expect(await screen.findByText("Copied")).toBeInTheDocument();
      expect(await navigator.clipboard.readText()).toBe("claude auth login");

      list.mockResolvedValue({
        shared_server_mode: false,
        harnesses: [{ ...OWN, status: "ready", account: "Claude max" }],
      });
      await user.click(screen.getByRole("button", { name: "Check again" }));
      expect(await screen.findByRole("button", { name: "Use" })).toBeInTheDocument();
      expect(screen.getByText("Claude max")).toBeInTheDocument();
      expect(screen.getByText("Runs without a sandbox on this computer")).toBeInTheDocument();
      expect(screen.getAllByText("Done")).toHaveLength(3);
      expect(current()).toBeUndefined();
      expect(login).not.toHaveBeenCalled();
    });

    it("says what is wrong and lets the person look again", async () => {
      show({ ...OWN, status: "error", error: "cannot be shut in" });
      expect(await screen.findByText("cannot be shut in")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Check again" })).toBeInTheDocument();
    });

    it("shows no steps on a shared server", async () => {
      show({ ...OWN, status: "error", error: "turned off" }, true);
      expect(await screen.findByText("turned off")).toBeInTheDocument();
      expect(screen.queryByText(/Anthropic bills you per use/)).toBeNull();
    });
  });

  it("offers no model where the harness has none to choose", async () => {
    const api = createApiClient();
    vi.spyOn(api, "listHarnesses").mockResolvedValue(BASE_VIEW);
    mount(api);
    expect(await screen.findByText("In use")).toBeInTheDocument();
    expect(screen.queryByRole("combobox")).toBeNull();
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

  it("signs in to a signed-out Antigravity and reloads the cards", async () => {
    const user = userEvent.setup();
    const api = createApiClient();
    const listSpy = vi.spyOn(api, "listHarnesses").mockResolvedValue({
      shared_server_mode: false,
      harnesses: [SIGNED_OUT_AGY, CLAUDE_HARNESS],
    });
    const loginSpy = vi.spyOn(api, "loginHarness").mockResolvedValue({
      ok: true,
      id: "antigravity",
      message: "Signed in (Google AI Pro · Trial).",
    });
    mount(api);

    expect(await screen.findByText("Signed out")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() => {
      expect(loginSpy).toHaveBeenCalledWith("antigravity");
    });
    expect(await screen.findByText("Signed in (Google AI Pro · Trial).")).toBeInTheDocument();
    expect(listSpy).toHaveBeenCalledTimes(2);
  });

  it("reloads the cards after a failed sign-in too", async () => {
    const user = userEvent.setup();
    const api = createApiClient();
    const listSpy = vi.spyOn(api, "listHarnesses").mockResolvedValue({
      ...BASE_VIEW,
      harnesses: [{ ...AGY_HARNESS, status: "unauthenticated" }],
    });
    vi.spyOn(api, "loginHarness").mockResolvedValue({
      ok: false,
      id: "antigravity",
      message: "Authentication required",
    });
    mount(api);

    await user.click(await screen.findByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("Authentication required")).toBeInTheDocument();
    expect(listSpy).toHaveBeenCalledTimes(2);
  });

  it("stops using the harness, so chat goes back to the model", async () => {
    const api = createApiClient();
    const ready: HarnessInfo = { ...AGY_HARNESS, status: "ready" };
    const list = vi
      .spyOn(api, "listHarnesses")
      .mockResolvedValueOnce(BASE_VIEW)
      .mockResolvedValue({ shared_server_mode: false, harnesses: [ready, CLAUDE_HARNESS] });
    const clear = vi.spyOn(api, "clearActiveHarness").mockResolvedValue({});
    const announced = vi.fn();
    window.addEventListener("uggla:models-changed", announced);
    mount(api);

    await userEvent.click(await screen.findByRole("button", { name: "Stop using" }));

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Use" })).toBeInTheDocument();
    });
    expect(clear).toHaveBeenCalledTimes(1);
    expect(list).toHaveBeenCalledTimes(2);
    expect(screen.queryByText("In use")).toBeNull();
    // The open chat hears of it and stops showing the harness.
    expect(announced).toHaveBeenCalled();
    window.removeEventListener("uggla:models-changed", announced);
  });
});
