import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { createApiClient, type FetchLike } from "../../api/client";
import type { ModelSettingsView, UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketFactory, type WebSocketLike } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import { ModelKeyCard } from "./ModelKeyCard";
import { ModelKeyNudge } from "./ModelKeyNudge";
import { AboutCard } from "./AboutCard";

// The provider list is a Radix select, which jsdom has no pointer or scrolling support for.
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

const SESSION: UiSession = {
  authenticated: true,
  edition: "local",
  subject_id: "u",
  org_id: "o",
  display_name: "owner",
  roles: ["owner"],
  device_id: null,
  device_bound: false,
  csrf_token: "c",
  expires_at: null,
};

const NONE: ModelSettingsView = {
  source: "none",
  provider: null,
  base_url: null,
  has_key: false,
  key_hint: null,
  providers: ["anthropic", "openai", "gemini", "deepseek", "nvidia", "openai-compat"],
  residency: "other",
  residency_waiver_at: null,
  keys: [],
  backup: null,
};

function ws(): UgglaWsClient {
  const socket: WebSocketLike = {
    readyState: 3,
    send: vi.fn(),
    close: vi.fn(),
    onopen: null,
    onclose: null,
    onerror: null,
    onmessage: null,
  };
  const factory: WebSocketFactory = () => socket;
  return new UgglaWsClient({ url: "ws://localhost/ws", webSocketFactory: factory });
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function urlOf(input: RequestInfo | URL): string {
  if (typeof input === "string") return input;
  if (input instanceof URL) return input.toString();
  return input.url;
}

function app(fetchImpl: FetchLike, child: React.ReactElement): React.ReactElement {
  return (
    <UgglaAppProvider
      apiClient={createApiClient({ fetchImpl })}
      wsClient={ws()}
      initialSession={SESSION}
    >
      {child}
    </UgglaAppProvider>
  );
}

describe("model key settings", () => {
  it("saves a key, reports the check, and never shows the key back", async () => {
    const user = userEvent.setup();
    const sent: unknown[] = [];
    const fetchMock = vi.fn<FetchLike>((input, init) => {
      if (urlOf(input).endsWith("/v1/settings/model")) {
        if (init?.method === "PUT") {
          sent.push(JSON.parse(init.body as string));
          return Promise.resolve(
            json({
              settings: {
                ...NONE,
                source: "saved",
                provider: "anthropic",
                has_key: true,
                key_hint: "…1234",
              },
              verified: true,
              detail: null,
            }),
          );
        }
        return Promise.resolve(json(NONE));
      }
      return Promise.resolve(json({}, 404));
    });
    render(app(fetchMock, <ModelKeyCard />));

    expect(await screen.findByText("No key yet")).toBeInTheDocument();
    await user.type(screen.getByLabelText("API key"), "sk-ant-secret-1234");
    await user.click(screen.getByRole("button", { name: /save and check/i }));

    expect(await screen.findByText(/Saved\. Your bots use it/)).toBeInTheDocument();
    expect(screen.getByText("Key saved …1234")).toBeInTheDocument();
    expect(sent).toEqual([
      { provider: "anthropic", api_key: "sk-ant-secret-1234", base_url: null },
    ]);
    // The box is emptied, and the key is nowhere on the page.
    expect(screen.getByLabelText("API key")).toHaveValue("");
    expect(document.body.textContent).not.toContain("sk-ant-secret");
  });

  it("says so when the provider turns the key down", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn<FetchLike>((input, init) => {
      if (urlOf(input).endsWith("/v1/settings/model")) {
        return Promise.resolve(
          init?.method === "PUT"
            ? json({ settings: NONE, verified: false, detail: "401 invalid x-api-key" })
            : json(NONE),
        );
      }
      return Promise.resolve(json({}, 404));
    });
    render(app(fetchMock, <ModelKeyCard />));
    await user.type(await screen.findByLabelText("API key"), "wrong");
    await user.click(screen.getByRole("button", { name: /save and check/i }));
    expect(await screen.findByText("401 invalid x-api-key")).toBeInTheDocument();
  });

  it("offers NVIDIA with its key page and no server address to fill in", async () => {
    const user = userEvent.setup();
    const sent: unknown[] = [];
    const nvidia: ModelSettingsView = {
      ...NONE,
      source: "saved",
      provider: "nvidia",
      has_key: true,
      key_hint: "…abcd",
    };
    const fetchMock = vi.fn<FetchLike>((input, init) => {
      if (urlOf(input).endsWith("/v1/settings/model")) {
        if (init?.method === "PUT") {
          sent.push(JSON.parse(init.body as string));
          return Promise.resolve(json({ settings: nvidia, verified: true, detail: null }));
        }
        return Promise.resolve(json(nvidia));
      }
      return Promise.resolve(json({}, 404));
    });
    render(app(fetchMock, <ModelKeyCard />));

    expect(await screen.findByText("Get one at build.nvidia.com.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Server address")).not.toBeInTheDocument();
    await user.type(screen.getByLabelText("API key"), "nvapi-secret-abcd");
    await user.click(screen.getByRole("button", { name: /save and check/i }));
    expect(await screen.findByText(/Saved\. Your bots use it/)).toBeInTheDocument();
    expect(sent).toEqual([{ provider: "nvidia", api_key: "nvapi-secret-abcd", base_url: null }]);
  });

  it("does not send a local server's address along when the provider is changed to one that has its own", async () => {
    const user = userEvent.setup();
    const sent: unknown[] = [];
    const local: ModelSettingsView = {
      ...NONE,
      source: "saved",
      provider: "openai-compat",
      base_url: "http://127.0.0.1:8888/v1",
      has_key: false,
    };
    const fetchMock = vi.fn<FetchLike>((input, init) => {
      if (urlOf(input).endsWith("/v1/settings/model")) {
        if (init?.method === "PUT") {
          sent.push(JSON.parse(init.body as string));
          return Promise.resolve(
            json({
              settings: { ...local, provider: "deepseek", base_url: null, has_key: true },
              verified: true,
              detail: null,
            }),
          );
        }
        return Promise.resolve(json(local));
      }
      return Promise.resolve(json({}, 404));
    });
    render(app(fetchMock, <ModelKeyCard />));

    // The saved local server is shown while it is the provider.
    expect(await screen.findByLabelText("Server address")).toHaveValue("http://127.0.0.1:8888/v1");
    await user.click(screen.getByRole("combobox", { name: /provider/i }));
    await user.click(await screen.findByRole("option", { name: "DeepSeek" }));
    expect(screen.queryByLabelText("Server address")).not.toBeInTheDocument();
    await user.type(screen.getByLabelText("API key"), "sk-deepseek-1234");
    await user.click(screen.getByRole("button", { name: /save and check/i }));
    expect(await screen.findByText(/Saved\. Your bots use it/)).toBeInTheDocument();
    // The address is not on the form any more, so it must not be sent.
    expect(sent).toEqual([{ provider: "deepseek", api_key: "sk-deepseek-1234", base_url: null }]);
  });

  it("hides itself on a server that takes its model from the environment", async () => {
    const fetchMock = vi.fn<FetchLike>(() => Promise.resolve(json({ error: "nope" }, 404)));
    const { container } = render(app(fetchMock, <ModelKeyCard />));
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalled();
    });
    await waitFor(() => {
      expect(container.querySelector("form")).toBeNull();
    });
  });

  it("on an EU server, says the bots are blocked and lets the owner accept and withdraw", async () => {
    const user = userEvent.setup();
    const blocked: ModelSettingsView = {
      ...NONE,
      source: "saved",
      provider: "anthropic",
      has_key: true,
      key_hint: "…1234",
      residency: "eu",
    };
    const accepted: ModelSettingsView = {
      ...blocked,
      residency_waiver_at: "2026-12-11T09:00:00Z",
    };
    const calls: string[] = [];
    const fetchMock = vi.fn<FetchLike>((input, init) => {
      const url = urlOf(input);
      if (url.endsWith("/v1/settings/model/residency-waiver")) {
        calls.push(init?.method ?? "GET");
        return Promise.resolve(json(init?.method === "PUT" ? accepted : blocked));
      }
      if (url.endsWith("/v1/settings/model")) {
        return Promise.resolve(json(blocked));
      }
      return Promise.resolve(json({}, 404));
    });
    render(app(fetchMock, <ModelKeyCard />));

    const notice = await screen.findByTestId("residency-blocked");
    expect(notice).toHaveTextContent("Anthropic (Claude)");
    await user.click(screen.getByRole("button", { name: /accept and use it/i }));

    expect(await screen.findByTestId("residency-accepted")).toHaveTextContent("2026");
    expect(screen.queryByTestId("residency-blocked")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /withdraw/i }));
    expect(await screen.findByTestId("residency-blocked")).toBeInTheDocument();
    expect(calls).toEqual(["PUT", "DELETE"]);
  });

  it("asks nothing about residency on a server that is not EU-bound", async () => {
    const fetchMock = vi.fn<FetchLike>(() =>
      Promise.resolve(json({ ...NONE, source: "saved", provider: "anthropic", has_key: true })),
    );
    render(app(fetchMock, <ModelKeyCard />));
    expect(await screen.findByText(/Key saved/)).toBeInTheDocument();
    expect(screen.queryByTestId("residency-blocked")).not.toBeInTheDocument();
    expect(screen.queryByTestId("residency-accepted")).not.toBeInTheDocument();
  });
});

describe("about card", () => {
  it("shows the running server's version and edition", async () => {
    const fetchMock = vi.fn<FetchLike>((input) =>
      Promise.resolve(
        urlOf(input).endsWith("/healthz")
          ? json({ status: "ok", edition: "local", version: "0.1.0-beta.1" })
          : json({}, 404),
      ),
    );
    render(app(fetchMock, <AboutCard />));
    const details = await screen.findByTestId("about-details");
    await waitFor(() => {
      expect(details).toHaveTextContent("0.1.0-beta.1");
    });
    expect(details).toHaveTextContent("local");
  });
});

describe("model key nudge", () => {
  it("points a fresh install at the key page", async () => {
    const fetchMock = vi.fn<FetchLike>(() => Promise.resolve(json(NONE)));
    render(app(fetchMock, <ModelKeyNudge />));
    const link = await screen.findByRole("link", { name: /add your api key/i });
    expect(link).toHaveAttribute("href", "/settings?section=models");
  });

  it("stays quiet once a key is in place", async () => {
    const fetchMock = vi.fn<FetchLike>(() =>
      Promise.resolve(json({ ...NONE, source: "saved", has_key: true })),
    );
    render(app(fetchMock, <ModelKeyNudge />));
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalled();
    });
    expect(screen.queryByTestId("model-key-nudge")).not.toBeInTheDocument();
  });

  describe("Antigravity in the provider list", () => {
    const DEEPSEEK: ModelSettingsView = {
      ...NONE,
      source: "saved",
      provider: "deepseek",
      has_key: true,
      key_hint: "…9999",
    };

    function harnessServer(opts: { active: boolean; signInOk?: boolean }) {
      const calls: string[] = [];
      let active = opts.active;
      const fetchMock = vi.fn<FetchLike>((input, init) => {
        const url = urlOf(input);
        const method = init?.method ?? "GET";
        if (url.endsWith("/v1/settings/model")) {
          if (method === "PUT") {
            calls.push("PUT model");
            return Promise.resolve(json({ settings: DEEPSEEK, verified: true, detail: null }));
          }
          return Promise.resolve(json(DEEPSEEK));
        }
        if (url.endsWith("/v1/settings/harnesses/active")) {
          if (method === "DELETE") {
            calls.push("DELETE active");
            active = false;
          }
          return Promise.resolve(
            json(active ? { active_id: "antigravity", name: "Antigravity" } : {}),
          );
        }
        if (url.endsWith("/v1/settings/harnesses/antigravity/login")) {
          calls.push("login");
          return Promise.resolve(
            json(
              opts.signInOk === false
                ? { ok: false, id: "antigravity", message: "Sign in to Google in agy first." }
                : { ok: true, id: "antigravity", message: "Signed in (Google AI Pro)." },
            ),
          );
        }
        if (url.endsWith("/v1/settings/harnesses/select")) {
          calls.push("select");
          active = true;
          return Promise.resolve(json({ shared_server_mode: false, harnesses: [] }));
        }
        return Promise.resolve(json({}, 404));
      });
      return { fetchMock, calls };
    }

    it("is offered next to the key providers, needs no key, and switches chat to agy", async () => {
      const user = userEvent.setup();
      const { fetchMock, calls } = harnessServer({ active: false });
      render(app(fetchMock, <ModelKeyCard />));

      await user.click(await screen.findByRole("combobox", { name: /provider/i }));
      await user.click(
        await screen.findByRole("option", { name: "Antigravity (agy, your Google sign-in)" }),
      );
      // No API key for agy: it uses the person's own Google sign-in.
      expect(screen.queryByLabelText("API key")).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /save and check/i })).not.toBeInTheDocument();

      await user.click(screen.getByRole("button", { name: "Use Antigravity" }));
      expect(await screen.findByText("Chat now answers with Antigravity.")).toBeInTheDocument();
      expect(calls).toEqual(["login", "select"]);
      expect(screen.getByRole("button", { name: "Stop using Antigravity" })).toBeInTheDocument();
      expect(
        screen.getByText(/Background tasks and routines still use DeepSeek/),
      ).toBeInTheDocument();
    });

    it("says why when the agy sign-in fails, and does not switch", async () => {
      const user = userEvent.setup();
      const { fetchMock, calls } = harnessServer({ active: false, signInOk: false });
      render(app(fetchMock, <ModelKeyCard />));

      await user.click(await screen.findByRole("combobox", { name: /provider/i }));
      await user.click(
        await screen.findByRole("option", { name: "Antigravity (agy, your Google sign-in)" }),
      );
      await user.click(screen.getByRole("button", { name: "Use Antigravity" }));
      expect(await screen.findByText("Sign in to Google in agy first.")).toBeInTheDocument();
      expect(calls).toEqual(["login"]);
    });

    it("shows Antigravity while it answers, and saving DeepSeek again stops it", async () => {
      const user = userEvent.setup();
      const { fetchMock, calls } = harnessServer({ active: true });
      render(app(fetchMock, <ModelKeyCard />));

      expect(
        await screen.findByRole("button", { name: "Stop using Antigravity" }),
      ).toBeInTheDocument();
      await user.click(screen.getByRole("combobox", { name: /provider/i }));
      await user.click(await screen.findByRole("option", { name: "DeepSeek" }));
      // The saved key is kept when the box is left empty.
      await user.click(screen.getByRole("button", { name: /save and check/i }));
      expect(await screen.findByText(/Saved\. Your bots use it/)).toBeInTheDocument();
      expect(calls).toEqual(["PUT model", "DELETE active"]);
      expect(
        screen.queryByRole("button", { name: "Stop using Antigravity" }),
      ).not.toBeInTheDocument();
    });
  });
});
