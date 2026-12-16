import type {
  AgentEvent,
  FigureKind,
  LabelledFigure,
  ProviderKind,
  RunState,
  TokenUsage,
  UsageSummary,
  WsClientFrame,
  WsServerFrame,
} from "./types";

export type WsConnectionState = "connecting" | "connected" | "reconnecting" | "disconnected";

export interface WebSocketLike {
  readonly readyState: number;
  /** Set to "arraybuffer" where binary messages are expected (browser WebSocket API). */
  binaryType?: string;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((event: unknown) => void) | null;
  onclose: ((event: unknown) => void) | null;
  onerror: ((event: unknown) => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
}

export type WebSocketFactory = (url: string) => WebSocketLike;

export interface UgglaWsClientOptions {
  url?: string | undefined;
  webSocketFactory?: WebSocketFactory | undefined;
  baseDelayMs?: number | undefined;
  maxDelayMs?: number | undefined;
  jitterFactor?: number | undefined;
  randomFn?: (() => number) | undefined;
  onMalformedFrame?: ((raw: unknown) => void) | undefined;
}

const WS_READY_STATE_OPEN = 1;

const VALID_RUN_STATES = new Set<RunState>([
  "queued",
  "running",
  "paused_lease",
  "suspended_approval",
  "needs_attention",
  "completed",
  "failed",
  "cancelled",
]);

const VALID_PROVIDERS = new Set<ProviderKind>([
  "anthropic",
  "openai",
  "gemini",
  "deepseek",
  "openai_compat",
  "fake",
]);

const VALID_FIGURE_KINDS = new Set<FigureKind>(["provider_reported", "computed", "estimated"]);

const AGENT_EVENT_KEYS = [
  "delta",
  "tool_call",
  "tool_result",
  "run_state",
  "lease_state",
  "usage",
  "error",
] as const;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

function isNullableString(value: unknown): value is string | null {
  return value === null || typeof value === "string";
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function parseTokenUsage(raw: unknown): TokenUsage | null {
  if (!isRecord(raw)) {
    return null;
  }
  const inputTokens = raw["input_tokens"];
  const outputTokens = raw["output_tokens"];
  const cachedTokens = raw["cached_tokens"];
  if (!isNonNegativeInt(inputTokens) || !isNonNegativeInt(outputTokens)) {
    return null;
  }
  if (cachedTokens !== undefined && cachedTokens !== null && !isNonNegativeInt(cachedTokens)) {
    return null;
  }
  return {
    input_tokens: inputTokens,
    output_tokens: outputTokens,
    cached_tokens: cachedTokens ?? null,
  };
}

function parseLabelledFigure(raw: unknown): LabelledFigure | null {
  if (!isRecord(raw)) {
    return null;
  }
  const kind = raw["kind"];
  const metric = raw["metric"];
  const value = raw["value"];
  const unit = raw["unit"];
  const priceTableVersion = raw["price_table_version"];
  if (
    typeof kind !== "string" ||
    !VALID_FIGURE_KINDS.has(kind as FigureKind) ||
    typeof metric !== "string" ||
    typeof value !== "number" ||
    !Number.isFinite(value) ||
    typeof unit !== "string"
  ) {
    return null;
  }
  if (priceTableVersion !== undefined && !isNullableString(priceTableVersion)) {
    return null;
  }
  return {
    kind: kind as FigureKind,
    metric,
    value,
    unit,
    price_table_version: priceTableVersion ?? null,
  };
}

function parseUsageSummary(raw: unknown): UsageSummary | null {
  if (!isRecord(raw)) {
    return null;
  }
  const provider = raw["provider"];
  const model = raw["model"];
  const usage = parseTokenUsage(raw["usage"]);
  const cost = raw["cost_micro_eur"];
  const priceTableVersion = raw["price_table_version"];
  const figuresRaw = raw["figures"];

  if (
    typeof provider !== "string" ||
    !VALID_PROVIDERS.has(provider as ProviderKind) ||
    typeof model !== "string" ||
    usage === null ||
    !Array.isArray(figuresRaw)
  ) {
    return null;
  }
  if (cost !== undefined && cost !== null && (typeof cost !== "number" || !Number.isFinite(cost))) {
    return null;
  }
  if (priceTableVersion !== undefined && !isNullableString(priceTableVersion)) {
    return null;
  }

  const figures: LabelledFigure[] = [];
  for (const item of figuresRaw) {
    const parsed = parseLabelledFigure(item);
    if (parsed === null) {
      return null;
    }
    figures.push(parsed);
  }

  return {
    provider: provider as ProviderKind,
    model,
    usage,
    cost_micro_eur: cost ?? null,
    price_table_version: priceTableVersion ?? null,
    figures,
  };
}

function parseAgentEvent(obj: Record<string, unknown>): AgentEvent | null {
  const presentKeys = AGENT_EVENT_KEYS.filter((k) => Object.prototype.hasOwnProperty.call(obj, k));
  if (presentKeys.length !== 1) {
    return null;
  }
  const variant = presentKeys[0];
  if (variant === undefined) {
    return null;
  }
  const payload = obj[variant];
  if (!isRecord(payload)) {
    return null;
  }

  switch (variant) {
    case "delta": {
      if (!isNonEmptyString(payload["run_id"]) || typeof payload["text"] !== "string") {
        return null;
      }
      return {
        delta: {
          run_id: payload["run_id"],
          text: payload["text"],
        },
      };
    }
    case "tool_call": {
      if (
        !isNonEmptyString(payload["run_id"]) ||
        !isNonEmptyString(payload["call_id"]) ||
        !isNonEmptyString(payload["tool"]) ||
        typeof payload["args_redacted"] !== "string"
      ) {
        return null;
      }
      return {
        tool_call: {
          run_id: payload["run_id"],
          call_id: payload["call_id"],
          tool: payload["tool"],
          args_redacted: payload["args_redacted"],
        },
      };
    }
    case "tool_result": {
      if (
        !isNonEmptyString(payload["run_id"]) ||
        !isNonEmptyString(payload["call_id"]) ||
        !isNonEmptyString(payload["tool"]) ||
        typeof payload["summary_redacted"] !== "string" ||
        typeof payload["tainted"] !== "boolean"
      ) {
        return null;
      }
      return {
        tool_result: {
          run_id: payload["run_id"],
          call_id: payload["call_id"],
          tool: payload["tool"],
          summary_redacted: payload["summary_redacted"],
          tainted: payload["tainted"],
        },
      };
    }
    case "run_state": {
      const state = payload["state"];
      const reason = payload["reason"];
      if (
        !isNonEmptyString(payload["run_id"]) ||
        typeof state !== "string" ||
        !VALID_RUN_STATES.has(state as RunState) ||
        (reason !== undefined && !isNullableString(reason))
      ) {
        return null;
      }
      return {
        run_state: {
          run_id: payload["run_id"],
          state: state as RunState,
          reason: reason ?? null,
        },
      };
    }
    case "lease_state": {
      const leaseId = payload["lease_id"];
      const holderSubject = payload["holder_subject"];
      const expiresAt = payload["expires_at"];
      if (
        !isNonEmptyString(payload["sandbox_id"]) ||
        (leaseId !== undefined && !isNullableString(leaseId)) ||
        (holderSubject !== undefined && !isNullableString(holderSubject)) ||
        (expiresAt !== undefined && !isNullableString(expiresAt))
      ) {
        return null;
      }
      return {
        lease_state: {
          sandbox_id: payload["sandbox_id"],
          lease_id: leaseId ?? null,
          holder_subject: holderSubject ?? null,
          expires_at: expiresAt ?? null,
        },
      };
    }
    case "usage": {
      const summary = parseUsageSummary(payload["summary"]);
      if (!isNonEmptyString(payload["run_id"]) || summary === null) {
        return null;
      }
      return {
        usage: {
          run_id: payload["run_id"],
          summary,
        },
      };
    }
    case "error": {
      if (typeof payload["run_id"] !== "string" || typeof payload["message"] !== "string") {
        return null;
      }
      return {
        error: {
          run_id: payload["run_id"],
          message: payload["message"],
        },
      };
    }
  }
}

export function parseWsServerFrame(raw: unknown): WsServerFrame | null {
  if (typeof raw !== "string") {
    return null;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isRecord(parsed)) {
    return null;
  }

  const eventSeq = parsed["event_seq"];
  const sessionId = parsed["session_id"];
  if (!isNonNegativeInt(eventSeq) || !isNonEmptyString(sessionId)) {
    return null;
  }

  const event = parseAgentEvent(parsed);
  if (event === null) {
    return null;
  }

  return {
    event_seq: eventSeq,
    session_id: sessionId,
    ...event,
  };
}

function resolveDefaultWsUrl(path = "/v1/ws"): string {
  if (typeof globalThis.location !== "undefined") {
    const loc = globalThis.location;
    const proto = loc.protocol === "https:" ? "wss:" : "ws:";
    return `${proto}//${loc.host}${path}`;
  }
  return `ws://127.0.0.1:8080${path}`;
}

export class UgglaWsClient {
  private readonly url: string;
  private readonly webSocketFactory: WebSocketFactory;
  private readonly baseDelayMs: number;
  private readonly maxDelayMs: number;
  private readonly jitterFactor: number;
  private readonly randomFn: () => number;
  private readonly onMalformedFrame: ((raw: unknown) => void) | undefined;

  private socket: WebSocketLike | null = null;
  private state: WsConnectionState = "disconnected";
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectAttempts = 0;
  private manualDisconnect = false;

  private readonly subscribedSessions = new Set<string>();
  private readonly lastSeqBySession = new Map<string, number>();
  private readonly frameListeners = new Set<(frame: WsServerFrame) => void>();
  private readonly stateListeners = new Set<(state: WsConnectionState) => void>();

  constructor(options: UgglaWsClientOptions = {}) {
    this.url = options.url ?? resolveDefaultWsUrl("/v1/ws");
    this.webSocketFactory =
      options.webSocketFactory ??
      ((wsUrl: string) => new WebSocket(wsUrl) as unknown as WebSocketLike);
    this.baseDelayMs = Math.max(10, options.baseDelayMs ?? 500);
    this.maxDelayMs = Math.max(this.baseDelayMs, options.maxDelayMs ?? 30_000);
    this.jitterFactor = Math.min(1, Math.max(0, options.jitterFactor ?? 0.2));
    this.randomFn = options.randomFn ?? Math.random;
    this.onMalformedFrame = options.onMalformedFrame;
  }

  get connectionState(): WsConnectionState {
    return this.state;
  }

  getLastSeq(sessionId: string): number {
    return this.lastSeqBySession.get(sessionId) ?? 0;
  }

  setLastSeq(sessionId: string, seq: number): void {
    if (!Number.isSafeInteger(seq) || seq < 0) {
      return;
    }
    const prev = this.lastSeqBySession.get(sessionId) ?? 0;
    if (seq > prev) {
      this.lastSeqBySession.set(sessionId, seq);
    }
  }

  connect(): void {
    if (this.socket !== null) {
      return;
    }
    this.manualDisconnect = false;
    this.clearReconnectTimer();
    this.setState(this.reconnectAttempts > 0 ? "reconnecting" : "connecting");
    this.openSocket();
  }

  disconnect(): void {
    this.manualDisconnect = true;
    this.clearReconnectTimer();
    this.reconnectAttempts = 0;
    if (this.socket !== null) {
      const ws = this.socket;
      this.socket = null;
      this.detachHandlers(ws);
      try {
        ws.close(1000, "client_disconnect");
      } catch {
        // Ignore close errors during explicit teardown.
      }
    }
    this.setState("disconnected");
  }

  subscribe(sessionId: string): void {
    this.subscribedSessions.add(sessionId);
    if (this.socket !== null && this.socket.readyState === WS_READY_STATE_OPEN) {
      this.sendSubscribe(sessionId);
    }
  }

  unsubscribe(sessionId: string): void {
    this.subscribedSessions.delete(sessionId);
  }

  send(frame: WsClientFrame): boolean {
    if (this.socket === null || this.socket.readyState !== WS_READY_STATE_OPEN) {
      return false;
    }
    try {
      this.socket.send(JSON.stringify(frame));
      return true;
    } catch {
      return false;
    }
  }

  onFrame(listener: (frame: WsServerFrame) => void): () => void {
    this.frameListeners.add(listener);
    return () => {
      this.frameListeners.delete(listener);
    };
  }

  onStateChange(listener: (state: WsConnectionState) => void): () => void {
    this.stateListeners.add(listener);
    return () => {
      this.stateListeners.delete(listener);
    };
  }

  computeReconnectDelayMs(attempt: number): number {
    const exp = Math.min(this.maxDelayMs, this.baseDelayMs * 2 ** attempt);
    const offset = exp * this.jitterFactor * (2 * this.randomFn() - 1);
    return Math.min(this.maxDelayMs, Math.max(0, Math.round(exp + offset)));
  }

  private openSocket(): void {
    const ws = this.webSocketFactory(this.url);
    this.socket = ws;

    ws.onopen = () => {
      if (this.socket !== ws || this.manualDisconnect) {
        return;
      }
      this.reconnectAttempts = 0;
      this.setState("connected");
      for (const sessionId of this.subscribedSessions) {
        this.sendSubscribe(sessionId);
      }
    };

    ws.onmessage = (event) => {
      if (this.socket !== ws || this.manualDisconnect) {
        return;
      }
      const frame = parseWsServerFrame(event.data);
      if (frame === null) {
        this.onMalformedFrame?.(event.data);
        return;
      }
      if (frame.event_seq > 0) {
        this.setLastSeq(frame.session_id, frame.event_seq);
      }
      for (const listener of this.frameListeners) {
        listener(frame);
      }
    };

    ws.onerror = () => {
      // Close event handles transition to reconnecting state.
    };

    ws.onclose = () => {
      if (this.socket !== ws) {
        return;
      }
      this.detachHandlers(ws);
      this.socket = null;
      if (this.manualDisconnect) {
        this.setState("disconnected");
        return;
      }
      this.scheduleReconnect();
    };
  }

  private sendSubscribe(sessionId: string): void {
    const lastSeq = this.getLastSeq(sessionId);
    this.send({
      type: "subscribe",
      session_id: sessionId,
      last_seq: lastSeq,
    });
  }

  private scheduleReconnect(): void {
    this.clearReconnectTimer();
    this.setState("reconnecting");
    const delay = this.computeReconnectDelayMs(this.reconnectAttempts);
    this.reconnectAttempts += 1;
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (this.manualDisconnect) {
        return;
      }
      this.openSocket();
    }, delay);
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private detachHandlers(ws: WebSocketLike): void {
    ws.onopen = null;
    ws.onclose = null;
    ws.onerror = null;
    ws.onmessage = null;
  }

  private setState(next: WsConnectionState): void {
    if (this.state === next) {
      return;
    }
    this.state = next;
    for (const listener of this.stateListeners) {
      listener(next);
    }
  }
}
