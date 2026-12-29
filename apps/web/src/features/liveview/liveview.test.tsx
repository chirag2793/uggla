import type * as React from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError, createApiClient, type UgglaApiClient } from "../../api/client";
import type { ControlLeaseRecord, UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketLike } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import { createDefaultLiveViewAdapter, LiveViewPanel, type LiveViewAdapter } from "./LiveViewPanel";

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

function createHarness(): {
  api: UgglaApiClient;
  ws: UgglaWsClient;
  wsSockets: MockWebSocket[];
  streamSockets: MockWebSocket[];
} {
  const wsSockets: MockWebSocket[] = [];
  const streamSockets: MockWebSocket[] = [];

  const ws = new UgglaWsClient({
    url: "wss://uggla.local/v1/ws",
    baseDelayMs: 50,
    maxDelayMs: 200,
    jitterFactor: 0,
    webSocketFactory: (url) => {
      const sock = new MockWebSocket(url);
      wsSockets.push(sock);
      return sock;
    },
  });

  const api = createApiClient({
    fetchImpl: () => Promise.resolve(new Response("{}", { status: 200 })),
  });

  return { api, ws, wsSockets, streamSockets };
}

describe("LiveViewPanel", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("renders with zero required props, defaults to View-only mode, and passes axe accessibility checks", async () => {
    const harness = createHarness();
    const { container } = render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <main id="main-content">
          <LiveViewPanel />
        </main>
      </UgglaAppProvider>,
    );

    const banner = await screen.findByRole("status");
    expect(banner).toHaveAttribute("data-variant", "control");
    expect(banner).toHaveTextContent(/view-only mode/i);
    expect(screen.getByRole("button", { name: /take control/i })).toBeInTheDocument();

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  }, 15_000);

  it("strictly gates pointer, key, and terminal input behind an active unexpired lease", async () => {
    const user = userEvent.setup();
    const harness = createHarness();
    const sentPointers: Array<{ x: number; y: number; button: number }> = [];
    const sentKeys: Array<{ key: string; pressed: boolean }> = [];
    const sentTerminal: Array<{ sessionId: string; data: number[] }> = [];

    const activeLease: ControlLeaseRecord = {
      id: "lease-1",
      org_id: "org-1",
      sandbox_id: "sbx-1",
      holder_subject: "user-owner-1",
      acquired_at: "2026-01-10T10:00:00Z",
      heartbeat_at: "2026-01-10T10:00:00Z",
      expires_at: new Date(Date.now() + 60_000).toISOString(),
      released_at: null,
      release_reason: null,
    };

    const acquireLeaseSpy = vi.spyOn(harness.api, "acquireLease").mockResolvedValue(activeLease);
    const releaseLeaseSpy = vi.spyOn(harness.api, "releaseLease").mockResolvedValue();

    let capturedCallbacks:
      | Parameters<
          NonNullable<React.ComponentProps<typeof LiveViewPanel>["streamAdapterFactory"]>
        >[0]["callbacks"]
      | null = null;

    render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <LiveViewPanel
          sandboxId="sbx-1"
          streamAdapterFactory={({ callbacks }): LiveViewAdapter => {
            capturedCallbacks = callbacks;
            return {
              transport: "ws-png",
              connect: () => {
                callbacks.onConnectionChange("connected");
              },
              disconnect: () => {
                callbacks.onConnectionChange("disconnected");
              },
              sendPointer: (x, y, button) => {
                sentPointers.push({ x, y, button });
                return true;
              },
              sendKey: (key, pressed) => {
                sentKeys.push({ key, pressed });
                return true;
              },
              sendTerminalInput: (sessionId, data) => {
                sentTerminal.push({ sessionId, data });
                return true;
              },
            };
          }}
        />
      </UgglaAppProvider>,
    );

    // Deliver PNG frame and terminal output
    act(() => {
      capturedCallbacks?.onScreenFrame({
        source: "browser",
        mimeType: "image/png",
        width: 0,
        height: 0,
        image: new Uint8Array([137, 80, 78, 71]),
      });
      capturedCallbacks?.onTerminalOutput("term-1", "uggla@sandbox:~$ ");
    });

    const canvas = screen.getByTestId("liveview-surface");
    // View-only mode MUST NOT capture or send pointer/key frames
    fireEvent.mouseDown(canvas, { clientX: 40, clientY: 60, button: 0 });
    fireEvent.keyDown(canvas, { key: "Enter" });
    expect(sentPointers).toHaveLength(0);
    expect(sentKeys).toHaveLength(0);

    // Switch to Terminal tab -> terminal input must be disabled in view-only mode
    await user.click(screen.getByRole("tab", { name: /terminal/i }));
    expect(screen.getByText(/uggla@sandbox:~\$/)).toBeInTheDocument();
    const termInput = screen.getByLabelText(/terminal command/i);
    expect(termInput).toBeDisabled();
    expect(sentTerminal).toHaveLength(0);

    // Switch back to Screen and Take control
    await user.click(screen.getByRole("tab", { name: /screen/i }));
    await user.click(screen.getByRole("button", { name: /take control/i }));

    expect(acquireLeaseSpy).toHaveBeenCalledWith("sbx-1");
    await waitFor(() => {
      expect(screen.getByText(/you hold control until/i)).toBeInTheDocument();
    });
    expect(screen.getByText(/UTC/)).toBeInTheDocument();

    // Now pointer and key events ARE sent
    const activeCanvas = screen.getByTestId("liveview-surface");
    fireEvent.mouseDown(activeCanvas, { clientX: 120, clientY: 80, button: 0 });
    fireEvent.keyDown(activeCanvas, { key: "a" });
    expect(sentPointers).toHaveLength(1);
    expect(sentKeys).toEqual([{ key: "a", pressed: true }]);

    // Terminal input is now enabled and sends terminal_input
    await user.click(screen.getByRole("tab", { name: /terminal/i }));
    const activeTermInput = screen.getByLabelText(/terminal command/i);
    expect(activeTermInput).toBeEnabled();
    await user.type(activeTermInput, "ls -la");
    await user.click(screen.getByRole("button", { name: /send command/i }));
    expect(sentTerminal).toHaveLength(1);

    // Hand back control
    await user.click(screen.getByRole("button", { name: /hand back/i }));
    expect(releaseLeaseSpy).toHaveBeenCalledWith("sbx-1", "lease-1");
    await waitFor(() => {
      expect(screen.getByText(/view-only mode/i)).toBeInTheDocument();
    });
    expect(screen.getByLabelText(/terminal command/i)).toBeDisabled();
  }, 15_000);

  it("handles 409 Conflict contested lease gracefully with error banner and disabled input", async () => {
    const user = userEvent.setup();
    const harness = createHarness();
    const sentTerminal: number[][] = [];

    vi.spyOn(harness.api, "acquireLease").mockRejectedValue(
      new ApiError(409, "Controlled by user-bob", "LEASE_CONFLICT"),
    );

    render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <LiveViewPanel
          sandboxId="sbx-contested"
          streamAdapterFactory={({ callbacks }): LiveViewAdapter => ({
            transport: "novnc",
            connect: () => {
              callbacks.onConnectionChange("connected");
            },
            disconnect: () => {
              callbacks.onConnectionChange("disconnected");
            },
            sendPointer: () => true,
            sendKey: () => true,
            sendTerminalInput: (_sid, data) => {
              sentTerminal.push(data);
              return true;
            },
            attachExternalSurface: () => () => {},
          })}
        />
      </UgglaAppProvider>,
    );

    await user.click(screen.getByRole("button", { name: /take control/i }));

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(/user-bob/i);
    });
    expect(screen.getByRole("status")).toHaveTextContent(/controlled by user-bob \(contested\)/i);

    await user.click(screen.getByRole("tab", { name: /terminal/i }));
    expect(screen.getByLabelText(/terminal command/i)).toBeDisabled();
    expect(sentTerminal).toHaveLength(0);
  });

  it("automatically disables input capture when lease expires and wires /v1/sandboxes/{id}/stream & /terminal WebSockets", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const now = Date.now();
    const harness = createHarness();
    const createdSockets: MockWebSocket[] = [];

    const expiringLease: ControlLeaseRecord = {
      id: "lease-expiring",
      org_id: "org-1",
      sandbox_id: "sbx-ws",
      holder_subject: "user-owner-1",
      acquired_at: new Date(now).toISOString(),
      heartbeat_at: new Date(now).toISOString(),
      expires_at: new Date(now + 4000).toISOString(),
      released_at: null,
      release_reason: null,
    };
    vi.spyOn(harness.api, "acquireLease").mockResolvedValue(expiringLease);

    render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <LiveViewPanel
          sandboxId="sbx-ws"
          webSocketFactory={(url) => {
            const s = new MockWebSocket(url);
            createdSockets.push(s);
            return s;
          }}
        />
      </UgglaAppProvider>,
    );

    await waitFor(() => {
      expect(createdSockets.some((s) => s.url.includes("/v1/sandboxes/sbx-ws/stream"))).toBe(true);
      expect(createdSockets.some((s) => s.url.includes("/v1/sandboxes/sbx-ws/terminal"))).toBe(
        true,
      );
    });

    const streamSock = createdSockets.find((s) => s.url.includes("/stream"));
    const termSock = createdSockets.find((s) => s.url.includes("/terminal"));
    if (!streamSock || !termSock) {
      throw new Error("Expected both stream and terminal sockets");
    }
    act(() => {
      streamSock.simulateOpen();
      termSock.simulateOpen();
      termSock.simulateMessage({
        type: "terminal_output",
        session_id: "term-1",
        data: Array.from(new TextEncoder().encode("ready\n")),
      });
    });

    // Acquire lease
    fireEvent.click(screen.getByRole("button", { name: /take control/i }));
    await waitFor(() => {
      expect(screen.getByText(/you hold control until/i)).toBeInTheDocument();
    });

    // Advance past 4s expiry
    act(() => {
      vi.advanceTimersByTime(4500);
    });

    await waitFor(() => {
      expect(screen.getByText(/view-only mode/i)).toBeInTheDocument();
    });

    // Sending key now MUST NOT emit a key frame
    const surface = screen.getByTestId("liveview-surface");
    const sentBefore = streamSock.sent.length;
    fireEvent.keyDown(surface, { key: "x" });
    expect(streamSock.sent).toHaveLength(sentBefore);
  });

  it("renders status line, gates scroll behind lease, resolves human help, and uploads files", async () => {
    const user = userEvent.setup();
    const harness = createHarness();
    const sentScrolls: Array<{ dx: number; dy: number }> = [];
    const activeLease: ControlLeaseRecord = {
      id: "lease-scroll",
      org_id: "org-1",
      sandbox_id: "sbx-bot-1",
      holder_subject: "user-owner-1",
      acquired_at: "2026-01-10T10:00:00Z",
      heartbeat_at: "2026-01-10T10:00:00Z",
      expires_at: new Date(Date.now() + 60_000).toISOString(),
      released_at: null,
      release_reason: null,
    };

    vi.spyOn(harness.api, "acquireLease").mockResolvedValue(activeLease);
    vi.spyOn(harness.api, "listBotFiles").mockResolvedValue([]);
    const resolveHelpSpy = vi.spyOn(harness.api, "resolveRunHelp").mockResolvedValue({
      id: "help-1",
      org_id: "org-1",
      run_id: "run-1",
      bot_id: "bot-1",
      reason: "SignIn",
      state: "done",
      resolved_at: "2026-01-10T10:01:00Z",
      created_at: "2026-01-10T10:00:00Z",
    });
    const uploadSpy = vi.spyOn(harness.api, "uploadBotFile").mockResolvedValue({
      id: "file-1",
      org_id: "org-1",
      bot_id: "bot-1",
      run_id: "run-1",
      name: "brief.txt",
      size_bytes: 5,
      digest: [1, 2, 3],
      direction: "from_user",
      tainted: false,
      created_at: "2026-01-10T10:00:00Z",
    });

    let callbacksRef:
      | Parameters<
          NonNullable<React.ComponentProps<typeof LiveViewPanel>["streamAdapterFactory"]>
        >[0]["callbacks"]
      | null = null;
    const onHelpResolved = vi.fn();

    render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <LiveViewPanel
          sandboxId="sbx-bot-1"
          botId="bot-1"
          runId="run-1"
          helpReason="Please sign in"
          onHelpResolved={onHelpResolved}
          streamAdapterFactory={({ callbacks }): LiveViewAdapter => {
            callbacksRef = callbacks;
            return {
              transport: "ws-png",
              connect: () => {
                callbacks.onConnectionChange("connected");
              },
              disconnect: () => {
                callbacks.onConnectionChange("disconnected");
              },
              sendPointer: () => true,
              sendKey: () => true,
              sendScroll: (dx, dy) => {
                sentScrolls.push({ dx, dy });
                return true;
              },
              sendTerminalInput: () => true,
            };
          }}
        />
      </UgglaAppProvider>,
    );

    act(() => {
      callbacksRef?.onStatusLine?.("Opened https://example.test");
    });
    expect(screen.getByTestId("liveview-status-line")).toHaveTextContent(
      "Opened https://example.test",
    );

    // Scroll blocked while view-only
    const surface = screen.getByTestId("liveview-surface");
    fireEvent.wheel(surface, { deltaX: 0, deltaY: 120 });
    expect(sentScrolls).toHaveLength(0);

    // Take control -> scroll forwarded
    await user.click(screen.getByRole("button", { name: /take control/i }));
    fireEvent.wheel(surface, { deltaX: 5, deltaY: 80 });
    expect(sentScrolls).toEqual([{ dx: 5, dy: 80 }]);

    // Resolve help banner
    expect(screen.getByText(/Please sign in/i)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /done — hand back/i }));
    expect(resolveHelpSpy).toHaveBeenCalledWith("run-1", { accept: true });
    expect(onHelpResolved).toHaveBeenCalledTimes(1);

    // Files tab -> upload file
    await user.click(screen.getByRole("tab", { name: /files/i }));
    await user.type(screen.getByLabelText(/upload file/i), "brief.txt");
    await user.type(screen.getByLabelText(/^content$/i), "hello");
    await user.click(screen.getByRole("button", { name: /upload file/i }));
    await waitFor(() => {
      expect(uploadSpy).toHaveBeenCalled();
      expect(screen.getByText("brief.txt")).toBeInTheDocument();
    });
  });
});

describe("the computer beside the chat (embedded)", () => {
  function showEmbedded(state: "asleep" | "awake"): ReturnType<typeof createHarness> {
    const harness = createHarness();
    vi.spyOn(harness.api, "getComputer").mockResolvedValue({ state, rootful: false });
    render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <LiveViewPanel
          embedded
          sandboxId="bot-1"
          botName="tinku"
          streamAdapterFactory={({ callbacks }): LiveViewAdapter => ({
            transport: "novnc",
            connect: () => {
              callbacks.onConnectionChange("connected");
              callbacks.onStatusLine?.(
                "Live view connected (view-only; take control to type or click)",
              );
            },
            disconnect: () => {
              callbacks.onConnectionChange("disconnected");
            },
            sendPointer: () => true,
            sendKey: () => true,
            sendTerminalInput: () => true,
            attachExternalSurface: () => () => {},
          })}
        />
      </UgglaAppProvider>,
    );
    return harness;
  }

  it("is just a status line while the computer sleeps", async () => {
    showEmbedded("asleep");
    expect(await screen.findByText("Asleep")).toBeInTheDocument();
    // The panel learns the state from the card, one render after the card shows it.
    expect(await screen.findByText(/wake the computer to watch/i)).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "Screen" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Take control" })).not.toBeInTheDocument();
    // No second, contradicting connection badge beside the computer's own state.
    expect(screen.queryByText("connected")).not.toBeInTheDocument();
  });

  it("says view-only once when awake, with tabs below", async () => {
    showEmbedded("awake");
    expect(await screen.findByText("Awake")).toBeInTheDocument();
    expect(await screen.findByText("View only")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Take control" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Screen" })).toBeInTheDocument();
    expect(screen.queryByText(/view-only; take control/)).not.toBeInTheDocument();
    expect(screen.queryByText(/read-only view/i)).not.toBeInTheDocument();
  });
});

describe("the desktop, the Desktop/Browser switch and taking control", () => {
  type Callbacks = Parameters<
    NonNullable<React.ComponentProps<typeof LiveViewPanel>["streamAdapterFactory"]>
  >[0]["callbacks"];

  function lease(): ControlLeaseRecord {
    return {
      id: "lease-desk",
      org_id: "org-1",
      sandbox_id: "sbx-desk",
      holder_subject: "user-owner-1",
      acquired_at: "2026-01-10T10:00:00Z",
      heartbeat_at: "2026-01-10T10:00:00Z",
      expires_at: new Date(Date.now() + 60_000).toISOString(),
      released_at: null,
      release_reason: null,
    };
  }

  function showDesktop(): {
    harness: ReturnType<typeof createHarness>;
    sentKeys: Array<{ key: string; pressed: boolean }>;
    shown: Array<string | null>;
    frame: (source: "desktop" | "browser") => void;
    container: HTMLElement;
  } {
    const harness = createHarness();
    const sentKeys: Array<{ key: string; pressed: boolean }> = [];
    const shown: Array<string | null> = [];
    let callbacks: Callbacks | null = null;
    const { container } = render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <main id="main-content">
          <LiveViewPanel
            sandboxId="sbx-desk"
            streamAdapterFactory={({ callbacks: cb }): LiveViewAdapter => {
              callbacks = cb;
              return {
                transport: "ws-png",
                connect: () => {
                  cb.onConnectionChange("connected");
                },
                disconnect: () => {
                  cb.onConnectionChange("disconnected");
                },
                sendPointer: () => true,
                sendKey: (key, pressed) => {
                  sentKeys.push({ key, pressed });
                  return true;
                },
                sendShowScreen: (source) => {
                  shown.push(source);
                  return true;
                },
                sendTerminalInput: () => true,
              };
            }}
          />
        </main>
      </UgglaAppProvider>,
    );
    const frame = (source: "desktop" | "browser"): void => {
      act(() => {
        callbacks?.onScreenFrame({
          source,
          mimeType: source === "desktop" ? "image/jpeg" : "image/png",
          width: 1280,
          height: 800,
          image: new Uint8Array([1, 2, 3]),
        });
      });
    };
    return { harness, sentKeys, shown, frame, container };
  }

  it("shows the desktop, and the switch asks for the browser page or the desktop", async () => {
    const user = userEvent.setup();
    const { shown, frame } = showDesktop();
    frame("desktop");

    const desktop = screen.getByRole("button", { name: "Desktop" });
    const browser = screen.getByRole("button", { name: "Browser" });
    expect(screen.getByRole("group", { name: "Show" })).toBeInTheDocument();
    expect(desktop).toHaveAttribute("aria-pressed", "true");
    expect(browser).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByAltText(/whole desktop/i)).toHaveClass("liveview__screen-img");

    await user.click(browser);
    expect(shown).toEqual(["browser"]);
    expect(browser).toHaveAttribute("aria-pressed", "true");
    frame("browser");

    // Back to the desktop, but none runs: the server keeps sending the browser page, and the
    // panel says why instead of looking stuck.
    await user.click(desktop);
    expect(shown).toEqual(["browser", "desktop"]);
    expect(screen.queryByText(/no desktop is running yet/i)).not.toBeInTheDocument();
    frame("browser");
    expect(screen.getByText(/no desktop is running yet/i)).toBeInTheDocument();
    frame("desktop");
    expect(screen.queryByText(/no desktop is running yet/i)).not.toBeInTheDocument();
  });

  it("view-only viewers can switch screens but never send keys", async () => {
    const user = userEvent.setup();
    const { shown, sentKeys, frame } = showDesktop();
    frame("desktop");
    await user.click(screen.getByRole("button", { name: "Browser" }));
    expect(shown).toEqual(["browser"]);
    const surface = screen.getByTestId("liveview-surface");
    expect(surface).toHaveAttribute("tabindex", "-1");
    fireEvent.keyDown(surface, { key: "a" });
    expect(sentKeys).toEqual([]);
    expect(screen.queryByTestId("liveview-capture")).not.toBeInTheDocument();
  });

  it("captures the keyboard in control, keeps keys from the rest of the app, and Escape hands it back", async () => {
    const user = userEvent.setup();
    const { harness, sentKeys, frame, container } = showDesktop();
    vi.spyOn(harness.api, "acquireLease").mockResolvedValue(lease());
    const release = vi.spyOn(harness.api, "releaseLease").mockResolvedValue();
    frame("desktop");

    // A shortcut elsewhere in the app, like the command palette's.
    const appShortcut = vi.fn();
    window.addEventListener("keydown", appShortcut);

    await user.click(screen.getByRole("button", { name: /take control/i }));
    const surface = screen.getByTestId("liveview-surface");
    await waitFor(() => {
      expect(surface).toHaveFocus();
    });
    expect(screen.getByTestId("liveview-capture")).toHaveTextContent(
      /you have control\. keys and clicks go to the bot's computer/i,
    );
    expect(surface).toHaveAttribute("data-control", "on");

    // Tab, Ctrl+K and letters all go to the bot computer, and none reach the app.
    await user.keyboard("{Tab}{Control>}k{/Control}x");
    expect(surface).toHaveFocus();
    expect(sentKeys.filter((k) => k.pressed).map((k) => k.key)).toEqual([
      "Tab",
      "Control",
      "k",
      "x",
    ]);
    expect(appShortcut).not.toHaveBeenCalled();

    // Accessible while in control too.
    const inControl = await axe.run(container);
    expect(inControl.violations).toEqual([]);

    // A key still held when the keyboard leaves is let go of on the bot computer.
    await user.keyboard("{Shift>}");
    sentKeys.length = 0;
    await user.keyboard("{Escape}");
    const handBack = screen.getByRole("button", { name: "Done, hand back" });
    expect(handBack).toHaveFocus();
    expect(sentKeys).toEqual([{ key: "Shift", pressed: false }]);
    expect(sentKeys.some((k) => k.key === "Escape")).toBe(false);
    expect(screen.getByTestId("liveview-capture")).toHaveTextContent(
      /click the screen to type into it again/i,
    );
    await user.keyboard("{/Shift}");

    // Escape can still reach the bot computer, on purpose.
    sentKeys.length = 0;
    await user.click(screen.getByRole("button", { name: "Send Escape" }));
    expect(sentKeys).toEqual([
      { key: "Escape", pressed: true },
      { key: "Escape", pressed: false },
    ]);

    // Escape, then the button.
    handBack.focus();
    await user.keyboard("{Enter}");
    expect(release).toHaveBeenCalledWith("sbx-desk", "lease-desk");
    await waitFor(() => {
      expect(screen.queryByTestId("liveview-capture")).not.toBeInTheDocument();
    });
    window.removeEventListener("keydown", appShortcut);
  });
});

describe("full screen", () => {
  // jsdom has no Fullscreen API: this stands in for the browser's.
  let fullscreenElement: Element | null = null;
  const requestFullscreen = vi.fn((element: Element) => {
    fullscreenElement = element;
    document.dispatchEvent(new Event("fullscreenchange"));
    return Promise.resolve();
  });
  const exitFullscreen = vi.fn(() => {
    fullscreenElement = null;
    document.dispatchEvent(new Event("fullscreenchange"));
    return Promise.resolve();
  });

  function supportFullScreen(): void {
    Object.defineProperty(document, "fullscreenEnabled", { configurable: true, value: true });
    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: () => fullscreenElement,
    });
    Object.defineProperty(document, "exitFullscreen", {
      configurable: true,
      value: exitFullscreen,
    });
    Object.defineProperty(HTMLElement.prototype, "requestFullscreen", {
      configurable: true,
      value: function (this: Element) {
        return requestFullscreen(this);
      },
    });
  }

  afterEach(() => {
    fullscreenElement = null;
    requestFullscreen.mockClear();
    exitFullscreen.mockClear();
    for (const name of ["fullscreenEnabled", "fullscreenElement", "exitFullscreen"]) {
      Reflect.deleteProperty(document, name);
    }
    Reflect.deleteProperty(HTMLElement.prototype, "requestFullscreen");
  });

  function renderPanel(): ReturnType<typeof createHarness> {
    const harness = createHarness();
    render(
      <UgglaAppProvider
        apiClient={harness.api}
        wsClient={harness.ws}
        initialSession={TEST_SESSION}
        initialPolicyLock={null}
      >
        <main id="main-content">
          <LiveViewPanel
            sandboxId="sbx-full"
            streamAdapterFactory={({ callbacks }): LiveViewAdapter => ({
              transport: "ws-png",
              connect: () => {
                callbacks.onConnectionChange("connected");
              },
              disconnect: () => {
                callbacks.onConnectionChange("disconnected");
              },
              sendPointer: () => true,
              sendKey: () => true,
              sendShowScreen: () => true,
              sendTerminalInput: () => true,
            })}
          />
        </main>
      </UgglaAppProvider>,
    );
    return harness;
  }

  it("offers no full-screen button where the browser cannot do it", () => {
    renderPanel();
    expect(screen.queryByRole("button", { name: "Full screen" })).not.toBeInTheDocument();
  });

  it("fills the monitor with the screen, its switch and control bar, and leaves again", async () => {
    supportFullScreen();
    const user = userEvent.setup();
    renderPanel();

    await user.click(screen.getByRole("button", { name: "Full screen" }));
    const stage = screen.getByTestId("liveview-stage");
    expect(requestFullscreen).toHaveBeenCalledTimes(1);
    expect(requestFullscreen).toHaveBeenCalledWith(stage);
    expect(stage).toContainElement(screen.getByTestId("liveview-surface"));
    expect(stage).toContainElement(screen.getByRole("group", { name: "Show" }));

    await user.click(screen.getByRole("button", { name: "Exit full screen" }));
    expect(exitFullscreen).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Full screen" })).toBeInTheDocument();

    // The browser can also leave full screen by itself (its own Escape or F11).
    await user.click(screen.getByRole("button", { name: "Full screen" }));
    act(() => {
      fullscreenElement = null;
      document.dispatchEvent(new Event("fullscreenchange"));
    });
    expect(screen.getByRole("button", { name: "Full screen" })).toBeInTheDocument();
  });

  it("in control, Escape leaves full screen so Done, hand back can be reached", async () => {
    supportFullScreen();
    const user = userEvent.setup();
    const harness = renderPanel();
    vi.spyOn(harness.api, "acquireLease").mockResolvedValue({
      id: "lease-full",
      org_id: "org-1",
      sandbox_id: "sbx-full",
      holder_subject: "user-owner-1",
      acquired_at: "2026-01-10T10:00:00Z",
      heartbeat_at: "2026-01-10T10:00:00Z",
      expires_at: new Date(Date.now() + 60_000).toISOString(),
      released_at: null,
      release_reason: null,
    });

    await user.click(screen.getByRole("button", { name: /take control/i }));
    const surface = screen.getByTestId("liveview-surface");
    await waitFor(() => {
      expect(surface).toHaveFocus();
    });
    await user.click(screen.getByRole("button", { name: "Full screen" }));
    surface.focus();
    await user.keyboard("{Escape}");
    expect(exitFullscreen).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Done, hand back" })).toHaveFocus();
    expect(screen.getByRole("button", { name: "Full screen" })).toBeInTheDocument();
  });
});

describe("the default stream adapter", () => {
  it("asks for the chosen screen when it opens, and again on each choice", () => {
    const sockets: MockWebSocket[] = [];
    const adapter = createDefaultLiveViewAdapter({
      sandboxId: "sbx-1",
      transport: "ws-png",
      screen: "browser",
      callbacks: {
        onScreenFrame: () => {},
        onTerminalOutput: () => {},
        onConnectionChange: () => {},
        onError: () => {},
      },
      webSocketFactory: (url) => {
        const sock = new MockWebSocket(url);
        sockets.push(sock);
        return sock;
      },
    });
    adapter.connect();
    const stream = sockets.find((s) => s.url.endsWith("/stream"));
    expect(stream).toBeDefined();
    stream?.simulateOpen();
    expect(stream?.sent).toEqual([JSON.stringify({ type: "show_screen", source: "browser" })]);
    expect(adapter.sendShowScreen?.("desktop")).toBe(true);
    expect(stream?.sent.at(-1)).toBe(JSON.stringify({ type: "show_screen", source: "desktop" }));
    adapter.disconnect();
  });
});
