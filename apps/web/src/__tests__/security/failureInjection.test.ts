import * as React from "react";
import { QueryClient } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, createApiClient, type UgglaApiClient } from "../../api/client";
import type { ApprovalView, ControlLeaseRecord, PolicyLockState, UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketLike } from "../../api/wsClient";
import { ApprovalsView } from "../../features/approvals/ApprovalsView";
import { LiveViewPanel, type LiveViewAdapter } from "../../features/liveview/LiveViewPanel";
import { VaultView } from "../../features/vault/VaultView";
import { UgglaAppProvider } from "../../state/sessionStore";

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

  simulateDrop(): void {
    this.readyState = 3;
    this.onerror?.(new Error("Connection reset"));
    this.onclose?.({});
  }

  simulateMessage(data: unknown): void {
    this.onmessage?.({ data });
  }
}

const TEST_SESSION: UiSession = {
  authenticated: true,
  edition: "hosted",
  subject_id: "11111111-1111-1111-1111-111111111111",
  org_id: "22222222-2222-2222-2222-222222222222",
  display_name: "Security Operator",
  roles: ["owner", "admin", "operator"],
  device_id: "dev-sec-1",
  device_bound: true,
  csrf_token: "csrf-sec-token",
  expires_at: "2030-01-01T00:00:00Z",
};

const TEST_POLICY_LOCK: PolicyLockState = {
  lock: {
    disable_local_pc: false,
    disable_chrome_ext: false,
    require_verified_marketplace: false,
    disable_cloud_stt: false,
  },
  settings: {
    local_pc_enabled: true,
    chrome_ext_enabled: true,
    cloud_stt_enabled: true,
  },
};

function makeQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false },
      mutations: { retry: false },
    },
  });
}

function makeApproval(overrides: Partial<ApprovalView> = {}): ApprovalView {
  return {
    id: "apr-fi-1",
    run_id: "run-fi-1",
    step_no: 2,
    request_hash_hex: "deadbeef12345678deadbeef12345678",
    allowed_scopes: ["once", "run", "always"],
    changes_files: false,
    summary: "Run read-only lookup",
    risk_class: "low",
    origin: "https://api.github.com",
    tainted: false,
    state: "pending",
    decision_scope: null,
    expires_at: "2099-12-08T00:00:00Z",
    ...overrides,
  };
}

describe("Security failure-injection suite (T030)", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  describe("UgglaApiClient fail-closed guarantees", () => {
    it("fails closed with typed ApiError on network rejections", async () => {
      const apiRejectError = createApiClient({
        fetchImpl: () => Promise.reject(new TypeError("Failed to fetch")),
      });

      await expect(apiRejectError.listSecrets()).rejects.toMatchObject({
        name: "ApiError",
        status: 0,
        code: "NETWORK_ERROR",
        message: "Failed to fetch",
      });

      const apiRejectNonError = createApiClient({
        fetchImpl: () => Promise.reject(new Error("ECONNRESET")),
      });
      await expect(apiRejectNonError.listApprovals()).rejects.toBeInstanceOf(ApiError);
    });

    it("fails closed with typed ApiError on HTTP 500 and 503 VaultError::BackendUnavailable", async () => {
      const api503 = createApiClient({
        fetchImpl: () =>
          Promise.resolve(
            new Response(
              JSON.stringify({
                error: "Vault KMS backend unavailable",
                code: "VaultError::BackendUnavailable",
              }),
              { status: 503, headers: { "Content-Type": "application/json" } },
            ),
          ),
      });

      await expect(api503.listSecrets()).rejects.toMatchObject({
        name: "ApiError",
        status: 503,
        code: "VaultError::BackendUnavailable",
        message: "Vault KMS backend unavailable",
      });

      const api500PlainText = createApiClient({
        fetchImpl: () =>
          Promise.resolve(
            new Response("Internal Server Error", {
              status: 500,
              statusText: "Internal Server Error",
            }),
          ),
      });

      await expect(api500PlainText.listBots()).rejects.toMatchObject({
        name: "ApiError",
        status: 500,
        message: "Internal Server Error",
      });
    });

    it("fails closed with INVALID_JSON on malformed JSON, empty bodies, and 204 on JSON endpoints", async () => {
      const truncatedJsonApi = createApiClient({
        fetchImpl: () => Promise.resolve(new Response('{"secrets":[', { status: 200 })),
      });
      await expect(truncatedJsonApi.listSecrets()).rejects.toMatchObject({
        name: "ApiError",
        status: 200,
        code: "INVALID_JSON",
      });

      const emptyBodyApi = createApiClient({
        fetchImpl: () => Promise.resolve(new Response("   ", { status: 200 })),
      });
      await expect(emptyBodyApi.listApprovals()).rejects.toMatchObject({
        name: "ApiError",
        status: 200,
        code: "INVALID_JSON",
      });

      const htmlBodyApi = createApiClient({
        fetchImpl: () => Promise.resolve(new Response("<html>bad gateway</html>", { status: 200 })),
      });
      await expect(htmlBodyApi.getSession()).rejects.toMatchObject({
        name: "ApiError",
        status: 200,
        code: "INVALID_JSON",
      });

      const noContentApi = createApiClient({
        fetchImpl: () => Promise.resolve(new Response(null, { status: 204 })),
      });
      await expect(noContentApi.listSecrets()).rejects.toMatchObject({
        name: "ApiError",
        status: 204,
        code: "INVALID_JSON",
      });
    });
  });

  describe("UgglaWsClient mid-stream disconnect and malformed frame resilience", () => {
    it("transitions to reconnecting on mid-stream drop, replays subscribe with last_seq, and drops malformed frames", () => {
      vi.useFakeTimers();
      const sockets: MockWebSocket[] = [];
      const malformedRaw: unknown[] = [];
      const receivedSeqs: number[] = [];
      const states: string[] = [];

      const ws = new UgglaWsClient({
        url: "wss://uggla.local/v1/ws",
        baseDelayMs: 100,
        maxDelayMs: 400,
        jitterFactor: 0,
        onMalformedFrame: (raw) => {
          malformedRaw.push(raw);
        },
        webSocketFactory: (url) => {
          const sock = new MockWebSocket(url);
          sockets.push(sock);
          return sock;
        },
      });

      ws.onStateChange((s) => {
        states.push(s);
      });
      ws.onFrame((f) => {
        receivedSeqs.push(f.event_seq);
      });

      ws.connect();
      ws.subscribe("sess-fi");
      expect(sockets).toHaveLength(1);
      const sock1 = sockets[0];
      if (!sock1) {
        throw new Error("Expected initial WebSocket");
      }

      sock1.simulateOpen();
      expect(ws.connectionState).toBe("connected");
      expect(JSON.parse(sock1.sent[0] ?? "{}")).toEqual({
        type: "subscribe",
        session_id: "sess-fi",
        last_seq: 0,
      });

      // Valid frame advances last_seq to 5
      sock1.simulateMessage(
        JSON.stringify({
          event_seq: 5,
          session_id: "sess-fi",
          delta: { run_id: "run-1", text: "chunk-5" },
        }),
      );
      expect(ws.getLastSeq("sess-fi")).toBe(5);
      expect(receivedSeqs).toEqual([5]);

      // Malformed frames mid-stream are dropped safely without changing last_seq
      sock1.simulateMessage("{truncated");
      sock1.simulateMessage(
        JSON.stringify({
          event_seq: -1,
          session_id: "sess-fi",
          delta: { run_id: "run-1", text: "bad-seq" },
        }),
      );
      sock1.simulateMessage(
        JSON.stringify({
          event_seq: 6,
          session_id: "sess-fi",
          unknown_variant: {},
        }),
      );
      sock1.simulateMessage(new Uint8Array([1, 2, 3]));

      expect(malformedRaw).toHaveLength(4);
      expect(ws.getLastSeq("sess-fi")).toBe(5);
      expect(receivedSeqs).toEqual([5]);

      // Mid-stream socket drop transitions to reconnecting and replays last_seq=5
      sock1.simulateDrop();
      expect(ws.connectionState).toBe("reconnecting");
      expect(states).toContain("reconnecting");

      vi.advanceTimersByTime(100);
      expect(sockets).toHaveLength(2);
      const sock2 = sockets[1];
      if (!sock2) {
        throw new Error("Expected reconnected WebSocket");
      }
      sock2.simulateOpen();

      expect(ws.connectionState).toBe("connected");
      expect(JSON.parse(sock2.sent[0] ?? "{}")).toEqual({
        type: "subscribe",
        session_id: "sess-fi",
        last_seq: 5,
      });

      ws.disconnect();
    });
  });

  describe("Feature views fail closed under 503, 409, clock skew, and expired state", () => {
    it("ApprovalsView fails closed on 503 BackendUnavailable, 409 Conflict, and clock-skewed expired approvals", async () => {
      // 1) 503 BackendUnavailable on initial load
      const api503 = {
        listApprovals: vi
          .fn()
          .mockRejectedValue(
            new ApiError(503, "Approval store unavailable", "VaultError::BackendUnavailable"),
          ),
        decideApproval: vi.fn(),
        listPolicyRules: vi.fn().mockResolvedValue([]),
      } as unknown as UgglaApiClient;

      const wsStub = {
        connectionState: "disconnected" as const,
        onStateChange: () => () => {},
        onFrame: () => () => {},
        disconnect: () => {},
      } as unknown as UgglaWsClient;

      const first = render(
        React.createElement(UgglaAppProvider, {
          apiClient: api503,
          wsClient: wsStub,
          initialSession: TEST_SESSION,
          initialPolicyLock: TEST_POLICY_LOCK,
          queryClient: makeQueryClient(),
          children: React.createElement(ApprovalsView),
        }),
      );

      expect(await screen.findByText(/Approval store unavailable/i)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Approve once/i })).toBeNull();
      expect(screen.getByRole("button", { name: /Retry/i })).toBeInTheDocument();
      first.unmount();

      // 2) Clock skew: approval expires_at is in the past relative to skewed Date.now()
      const skewedNow = Date.parse("2027-01-01T00:00:00Z");
      vi.spyOn(Date, "now").mockReturnValue(skewedNow);

      const expiredBySkew = makeApproval({
        id: "apr-skew",
        expires_at: "2026-12-31T23:59:59Z",
        request_hash_hex: "skewhash001",
      });
      const validApproval = makeApproval({
        id: "apr-race",
        expires_at: "2027-01-02T00:00:00Z",
        request_hash_hex: "racehash002",
      });

      const listApprovals = vi
        .fn()
        .mockResolvedValueOnce([expiredBySkew, validApproval])
        .mockResolvedValueOnce([
          expiredBySkew,
          makeApproval({
            id: "apr-race",
            state: "denied",
            decision_scope: "once",
            expires_at: "2027-01-02T00:00:00Z",
            request_hash_hex: "racehash002",
          }),
        ]);
      const decideApproval = vi
        .fn()
        .mockRejectedValueOnce(new ApiError(409, "Already decided", "CONFLICT"));

      const apiSkew = {
        listApprovals,
        decideApproval,
        listPolicyRules: vi.fn().mockResolvedValue([]),
      } as unknown as UgglaApiClient;

      const user = userEvent.setup();
      render(
        React.createElement(UgglaAppProvider, {
          apiClient: apiSkew,
          wsClient: wsStub,
          initialSession: TEST_SESSION,
          initialPolicyLock: TEST_POLICY_LOCK,
          queryClient: makeQueryClient(),
          children: React.createElement(ApprovalsView),
        }),
      );

      await user.click(await screen.findByRole("button", { name: /skewhash001/i }));
      await screen.findByText(/This approval request has expired\./i);
      expect(screen.getByRole("button", { name: /Approve once/i })).toBeDisabled();
      expect(screen.getByRole("button", { name: /Approve for this run/i })).toBeDisabled();
      expect(screen.getByRole("button", { name: /Always approve/i })).toBeDisabled();
      expect(screen.getByRole("button", { name: /^Deny$/i })).toBeDisabled();

      // 3) 409 Conflict on active approval refreshes state and surfaces conflict banner
      await user.click(screen.getByRole("button", { name: /racehash002/i }));
      await user.click(screen.getByRole("button", { name: /Approve once/i }));

      await waitFor(() => {
        expect(screen.getByText(/resolved elsewhere/i)).toBeInTheDocument();
      });
      expect(screen.getByText(/Audit reference: racehash002/i)).toBeInTheDocument();
    });

    it("VaultView fails closed on 503 VaultError::BackendUnavailable without leaking secret values", async () => {
      const api = createApiClient({ csrfToken: "csrf-sec-token" });
      vi.spyOn(api, "listSecrets").mockRejectedValue(
        new ApiError(503, "Vault backend unavailable", "VaultError::BackendUnavailable"),
      );
      vi.spyOn(api, "listBots").mockResolvedValue([]);
      vi.spyOn(api, "listApprovals").mockResolvedValue([]);
      vi.spyOn(api, "putSecret").mockRejectedValue(
        new ApiError(503, "Vault KMS sealed (503)", "VaultError::BackendUnavailable"),
      );

      const wsStub = {
        connectionState: "disconnected" as const,
        onStateChange: () => () => {},
        onFrame: () => () => {},
        disconnect: () => {},
      } as unknown as UgglaWsClient;

      const user = userEvent.setup();
      render(
        React.createElement(UgglaAppProvider, {
          apiClient: api,
          wsClient: wsStub,
          initialSession: TEST_SESSION,
          initialPolicyLock: TEST_POLICY_LOCK,
          queryClient: makeQueryClient(),
          children: React.createElement(VaultView),
        }),
      );

      expect(await screen.findByText(/Vault backend unavailable/i)).toBeInTheDocument();

      const handleInput = screen.getByRole("textbox", { name: /^Secret handle/i });
      const originInput = screen.getByRole("textbox", { name: /^Allowed origin pattern/i });
      const valueInput = screen.getByLabelText(/^Secret value \(write-only\)/i);

      await user.type(handleInput, "vault:fail-closed-secret");
      await user.type(originInput, "https://api.example.com/*");
      await user.type(valueInput, "sk-live-do-not-leak-in-dom");
      await user.click(screen.getByRole("button", { name: /Store secret/i }));

      // Input cleared immediately and plaintext never appears in DOM even when putSecret fails with 503
      expect(valueInput).toHaveValue("");
      await waitFor(() => {
        expect(screen.getByText(/Vault KMS sealed \(503\)/i)).toBeInTheDocument();
      });
      expect(document.body.innerHTML).not.toContain("sk-live-do-not-leak-in-dom");
    });

    it("LiveViewPanel fails closed on 503 lease error, lease expiry, and mid-stream WS disconnect without capturing input", async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
      const sentPointers: Array<{ x: number; y: number; button: number }> = [];
      const sentKeys: Array<{ key: string; pressed: boolean }> = [];
      const sentTerminal: Array<{ sessionId: string; data: number[] }> = [];

      const now = Date.now();
      const shortLease: ControlLeaseRecord = {
        id: "lease-fi-1",
        org_id: TEST_SESSION.org_id ?? "org-1",
        sandbox_id: "sbx-fi",
        holder_subject: TEST_SESSION.subject_id ?? "user-1",
        acquired_at: new Date(now).toISOString(),
        heartbeat_at: new Date(now).toISOString(),
        expires_at: new Date(now + 2000).toISOString(),
        released_at: null,
        release_reason: null,
      };

      const api = createApiClient({
        fetchImpl: () => Promise.resolve(new Response("{}", { status: 200 })),
      });
      const acquireSpy = vi
        .spyOn(api, "acquireLease")
        .mockRejectedValueOnce(
          new ApiError(
            503,
            "Sandbox lease coordinator unavailable",
            "VaultError::BackendUnavailable",
          ),
        )
        .mockResolvedValueOnce(shortLease);

      const wsStub = {
        connectionState: "disconnected" as const,
        onStateChange: () => () => {},
        onFrame: () => () => {},
        disconnect: () => {},
      } as unknown as UgglaWsClient;

      let adapterCallbacks:
        | Parameters<
            NonNullable<React.ComponentProps<typeof LiveViewPanel>["streamAdapterFactory"]>
          >[0]["callbacks"]
        | null = null;

      render(
        React.createElement(UgglaAppProvider, {
          apiClient: api,
          wsClient: wsStub,
          initialSession: TEST_SESSION,
          initialPolicyLock: TEST_POLICY_LOCK,
          queryClient: makeQueryClient(),
          children: React.createElement(LiveViewPanel, {
            sandboxId: "sbx-fi",
            streamAdapterFactory: ({ callbacks }): LiveViewAdapter => {
              adapterCallbacks = callbacks;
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
            },
          }),
        }),
      );

      // 1) 503 during acquireLease keeps view-only mode and blocks input capture
      fireEvent.click(screen.getByRole("button", { name: /take control/i }));
      await waitFor(() => {
        expect(screen.getByRole("alert")).toHaveTextContent(
          /Sandbox lease coordinator unavailable/i,
        );
      });

      const surface = screen.getByTestId("liveview-surface");
      fireEvent.mouseDown(surface, { clientX: 10, clientY: 20, button: 0 });
      fireEvent.keyDown(surface, { key: "a" });
      expect(sentPointers).toHaveLength(0);
      expect(sentKeys).toHaveLength(0);

      // 2) Second attempt acquires short lease, then expires via timer + mid-stream WS drop
      fireEvent.click(screen.getByRole("button", { name: /take control/i }));
      await waitFor(() => {
        expect(acquireSpy).toHaveBeenCalledTimes(2);
        expect(screen.getByText(/you hold control until/i)).toBeInTheDocument();
      });

      act(() => {
        adapterCallbacks?.onConnectionChange("disconnected");
        vi.advanceTimersByTime(2500);
      });

      await waitFor(() => {
        expect(screen.getByText(/view-only mode/i)).toBeInTheDocument();
        expect(screen.getByText(/control lease expired/i)).toBeInTheDocument();
      });

      // After expiry + disconnect, pointer/key/terminal inputs are blocked again
      fireEvent.mouseDown(screen.getByTestId("liveview-surface"), {
        clientX: 15,
        clientY: 25,
        button: 0,
      });
      fireEvent.keyDown(screen.getByTestId("liveview-surface"), { key: "Enter" });
      expect(sentPointers).toHaveLength(0);
      expect(sentKeys).toHaveLength(0);

      await user.click(screen.getByRole("tab", { name: /terminal/i }));
      expect(screen.getByLabelText(/terminal command/i)).toBeDisabled();
      expect(sentTerminal).toHaveLength(0);
    });
  });
});
