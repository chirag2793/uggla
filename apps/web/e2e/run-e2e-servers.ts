import { randomBytes, randomUUID } from "node:crypto";
import { existsSync, readFileSync, statSync } from "node:fs";
import http, { type IncomingMessage, type ServerResponse } from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Duplex } from "node:stream";
import { crc32, deflateSync } from "node:zlib";
import { WebSocketServer, type WebSocket } from "ws";
import type {
  AcquireLeaseReq,
  AgentEvent,
  ApprovalView,
  BotRecord,
  ConnectorGrantView,
  ConnectorListingView,
  ControlLeaseRecord,
  CreateBotReq,
  CreateSessionReq,
  DecideApprovalReq,
  Edition,
  ErasureReceipt,
  GrantConnectorReq,
  GrantSecretReq,
  LabelledBudgetView,
  LocalLoginReq,
  MessageView,
  OidcStartReq,
  PolicyLockState,
  PostMessageReq,
  PutSecretReq,
  RequestErasureBody,
  RoutineReceiptView,
  RoutineRunView,
  RoutineView,
  RunRecord,
  SecretGrantRecord,
  SecretMetadataRecord,
  SessionRecord,
  StoredFallbackChain,
  StreamClientMessage,
  StreamServerMessage,
  ToggleRoutineReq,
  UiSession,
  UpdateBotReq,
  UpsertBudgetReq,
  UsageLimitsView,
  UsageRecord,
  WsClientFrame,
  WsServerFrame,
} from "../src/api/types.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(__dirname, "..");
const DIST_DIR = path.join(WEB_ROOT, "dist");
const ASSETS = path.resolve(WEB_ROOT, "../../crates/uggla-agent/assets");
const CSP_PATH = path.join(ASSETS, "csp.json");
const OPENAPI_PATH = path.join(ASSETS, "openapi.json");

const OPEN_MODE = process.env["E2E_REQUIRE_LOGIN"] !== "1";
const OPEN_SESSION_ID = "open-testing-session";
const DEFAULT_PORT = Number(process.env["E2E_PORT"] ?? 4173);
const HOST = "127.0.0.1";
const SESSION_COOKIE_NAME = "uggla_session";
const DEFAULT_LOCAL_INSTALL_TOKEN = process.env["E2E_INSTALL_TOKEN"] ?? "uggla-local-install-token";
// Sign-in the mock offers: the install token only (default), or username and password, with
// no account yet when E2E_FIRST_RUN=1. E2E_LISTEN_ADDR pretends a different bind address.
const PASSWORD_SIGN_IN = process.env["E2E_PASSWORD_SIGNIN"] === "1";
const E2E_OWNER = { username: "owner", password: "correct-horse-battery" };
const LISTEN_ADDR = process.env["E2E_LISTEN_ADDR"] ?? "127.0.0.1:8081";

const ORG_ID = "11111111-1111-4111-8111-111111111111";
const USER_SUBJECT_ID = "22222222-2222-4222-8222-222222222222";
const OTHER_SUBJECT_ID = "33333333-3333-4333-8333-333333333333";
const DEFAULT_BOT_ID = "44444444-4444-4444-8444-444444444444";
const DEFAULT_SESSION_ID = "55555555-5555-4555-8555-555555555555";
const DEFAULT_SANDBOX_ID = "66666666-6666-4666-8666-666666666666";
const DEFAULT_ROUTINE_ID = "77777777-7777-4777-8777-777777777777";
const DEFAULT_ROUTINE_RUN_ID = "88888888-8888-4888-8888-888888888888";
const DEFAULT_APPROVAL_ID = "99999999-9999-4999-8999-999999999999";
const TAINTED_APPROVAL_ID = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const DEFAULT_SECRET_ID = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const DEFAULT_CONNECTOR_VERIFIED_ID = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const DEFAULT_CONNECTOR_UNVERIFIED_ID = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

interface CspConfigFile {
  readonly profiles: {
    readonly web: Readonly<Record<string, readonly string[]>>;
    readonly tauri: Readonly<Record<string, readonly string[]>>;
  };
  readonly headers: Readonly<Record<string, string>>;
}

function loadSecurityHeaders(): Readonly<Record<string, string>> {
  const raw = readFileSync(CSP_PATH, "utf8");
  const parsed = JSON.parse(raw) as CspConfigFile;
  const cspHeader = Object.entries(parsed.profiles.web)
    .map(([directive, sources]) =>
      sources.length > 0 ? `${directive} ${sources.join(" ")}` : directive,
    )
    .join("; ");
  return {
    ...parsed.headers,
    "Content-Security-Policy": cspHeader,
  };
}

const SECURITY_HEADERS = loadSecurityHeaders();
const OPENAPI_RAW = readFileSync(OPENAPI_PATH, "utf8");

interface ServerSessionEntry {
  readonly cookieId: string;
  session: UiSession;
  expired: boolean;
  revoked: boolean;
}

interface PendingOidcFlow {
  readonly state: string;
  readonly redirectUri: string;
  readonly createdAtMs: number;
}

interface StoredSecretEntry {
  readonly metadata: SecretMetadataRecord;
  // Intentionally stored only in private server memory; never serialized in any API response.
  readonly sealedValue: string;
}

interface ActiveRunTimers {
  timers: ReturnType<typeof setTimeout>[];
}

interface WsClientSubscription {
  readonly ws: WebSocket;
  readonly subjectId: string;
  readonly sessions: Set<string>;
}

interface SandboxWsClient {
  readonly ws: WebSocket;
  readonly sandboxId: string;
  readonly subjectId: string;
  readonly kind: "stream" | "terminal";
  /** The screen this viewer chose, or null to let the server pick (the desktop when running). */
  wanted: "desktop" | "browser" | null;
}

interface ServerState {
  edition: Edition;
  localInstallToken: string;
  accountExists: boolean;
  sessions: Map<string, ServerSessionEntry>;
  pendingOidc: Map<string, PendingOidcFlow>;
  bots: Map<string, BotRecord>;
  /** How freely each bot works; Glide when nothing was chosen. */
  flight: Map<string, string>;
  chatSessions: Map<string, SessionRecord>;
  messagesBySession: Map<string, MessageView[]>;
  runs: Map<string, RunRecord>;
  /** Background tasks by run id, with the conversation that started each. */
  tasks: Map<string, { sessionId: string; title: string; instructions: string }>;
  runTimers: Map<string, ActiveRunTimers>;
  wsReplayBySession: Map<string, WsServerFrame[]>;
  wsSeqBySession: Map<string, number>;
  approvals: Map<string, ApprovalView>;
  routines: Map<string, RoutineView>;
  routineRuns: Map<string, RoutineRunView>;
  routineReceipts: Map<string, RoutineReceiptView>;
  usageRecords: UsageRecord[];
  budgets: Map<string, LabelledBudgetView>;
  fallbackChain: StoredFallbackChain;
  secrets: Map<string, StoredSecretEntry>;
  secretGrants: Map<string, SecretGrantRecord>;
  canaryValues: Set<string>;
  connectors: Map<string, ConnectorListingView>;
  connectorGrants: Map<string, ConnectorGrantView>;
  leases: Map<string, ControlLeaseRecord>;
  policyLock: PolicyLockState;
  recordedTerminalInputs: Array<{ sandboxId: string; subjectId: string; text: string }>;
  recordedPointerEvents: Array<{ sandboxId: string; x: number; y: number; button: number }>;
  recordedKeyEvents: Array<{ sandboxId: string; key: string; pressed: boolean }>;
  recordedScreenChoices: Array<{ sandboxId: string; source: "desktop" | "browser" | null }>;
  /** Whether the bot computer has a desktop running; when not, it shows only the browser page. */
  desktopRunning: boolean;
}

function nowIso(offsetMs = 0): string {
  return new Date(Date.now() + offsetMs).toISOString();
}

function createInitialState(overrides?: {
  edition?: Edition;
  policyLock?: PolicyLockState;
}): ServerState {
  const createdAt = nowIso(-600_000);
  const bots = new Map<string, BotRecord>();
  bots.set(DEFAULT_BOT_ID, {
    id: DEFAULT_BOT_ID,
    org_id: ORG_ID,
    name: "Research Assistant",
    owner_subject: USER_SUBJECT_ID,
    config: {
      model: "claude-3-7-sonnet",
      system_prompt: "You are a helpful security-conscious assistant.",
    },
    state: "active",
    created_at: createdAt,
    updated_at: createdAt,
  });

  const chatSessions = new Map<string, SessionRecord>();
  chatSessions.set(DEFAULT_SESSION_ID, {
    id: DEFAULT_SESSION_ID,
    org_id: ORG_ID,
    bot_id: DEFAULT_BOT_ID,
    subject_id: USER_SUBJECT_ID,
    title: "Initial Session",
    created_at: createdAt,
  });

  const messagesBySession = new Map<string, MessageView[]>();
  messagesBySession.set(DEFAULT_SESSION_ID, []);

  const approvals = new Map<string, ApprovalView>();
  approvals.set(DEFAULT_APPROVAL_ID, {
    id: DEFAULT_APPROVAL_ID,
    run_id: "12121212-1212-4121-8121-121212121212",
    step_no: 1,
    request_hash_hex: "a1b2c3d4e5f60708",
    summary: "Execute database migration check in sandbox",
    risk_class: "medium",
    origin: "workspace://scripts/check-schema.sh",
    tainted: false,
    state: "pending",
    decision_scope: null,
    expires_at: nowIso(3_600_000),
    allowed_scopes: ["once", "run", "always"],
    changes_files: false,
  });
  approvals.set(TAINTED_APPROVAL_ID, {
    id: TAINTED_APPROVAL_ID,
    run_id: "13131313-1313-4131-8131-131313131313",
    step_no: 2,
    request_hash_hex: "ff00ee11dd22cc33",
    summary: "Send external webhook requested from untrusted email body",
    risk_class: "high",
    origin: "https://untrusted.example.invalid/webhook-payload",
    tainted: true,
    state: "pending",
    decision_scope: null,
    expires_at: nowIso(3_600_000),
    allowed_scopes: ["once", "run"],
    changes_files: false,
  });

  const routines = new Map<string, RoutineView>();
  routines.set(DEFAULT_ROUTINE_ID, {
    id: DEFAULT_ROUTINE_ID,
    org_id: ORG_ID,
    bot_id: DEFAULT_BOT_ID,
    name: "Nightly Security Digest",
    trigger_kind: "cron",
    trigger: { cron: "0 2 * * *" },
    tz: "UTC",
    autonomy: "supervised",
    enabled: true,
    version: 1,
    created_at: createdAt,
  });

  const routineRuns = new Map<string, RoutineRunView>();
  routineRuns.set(DEFAULT_ROUTINE_RUN_ID, {
    id: DEFAULT_ROUTINE_RUN_ID,
    routine_id: DEFAULT_ROUTINE_ID,
    run_id: DEFAULT_ROUTINE_RUN_ID,
    state: "completed",
    due_at: nowIso(-120_000),
    started_at: nowIso(-115_000),
    finished_at: nowIso(-100_000),
    attempt: 1,
    error: null,
  });

  const routineReceipts = new Map<string, RoutineReceiptView>();
  routineReceipts.set(DEFAULT_ROUTINE_RUN_ID, {
    id: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    org_id: ORG_ID,
    run_id: DEFAULT_ROUTINE_RUN_ID,
    entries_hash_hex: "0123456789abcdef0123456789abcdef",
    final_hash_hex: "fedcba9876543210fedcba9876543210",
    signature_hex: "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
    key_id: "key-uggla-ed25519-01",
    algo: "ed25519",
    verified: true,
    body: {
      routine_id: DEFAULT_ROUTINE_ID,
      steps: 3,
      outcome: "completed",
    },
    created_at: nowIso(-100_000),
  });

  const usageRecords: UsageRecord[] = [
    {
      id: "14141414-1414-4141-8141-141414141414",
      org_id: ORG_ID,
      run_id: "12121212-1212-4121-8121-121212121212",
      provider: "anthropic",
      model: "claude-3-7-sonnet",
      input_tokens: 1200,
      output_tokens: 450,
      figure_kind: "provider_reported",
      cached_tokens: null,
      cost_micro_eur: 14_500,
      reported_cost_micro: null,
      reported_currency: null,
      price_table_version: "2026-12-01",
      created_at: nowIso(-300_000),
    },
    {
      id: "15151515-1515-4151-8151-151515151515",
      org_id: ORG_ID,
      run_id: "13131313-1313-4131-8131-131313131313",
      provider: "openai",
      model: "gpt-4o",
      input_tokens: 800,
      output_tokens: 200,
      figure_kind: "computed",
      cached_tokens: null,
      cost_micro_eur: 6_200,
      reported_cost_micro: null,
      reported_currency: null,
      price_table_version: "2026-12-01",
      created_at: nowIso(-200_000),
    },
    {
      id: "16161616-1616-4161-8161-161616161616",
      org_id: ORG_ID,
      run_id: null,
      provider: "openai_compat",
      model: "local-llama-3",
      input_tokens: 500,
      output_tokens: 120,
      figure_kind: "estimated",
      cached_tokens: null,
      cost_micro_eur: 900,
      reported_cost_micro: null,
      reported_currency: null,
      price_table_version: "2026-12-01",
      created_at: nowIso(-100_000),
    },
  ];

  const budgets = new Map<string, LabelledBudgetView>();
  budgets.set("17171717-1717-4171-8171-171717171717", {
    id: "17171717-1717-4171-8171-171717171717",
    org_id: ORG_ID,
    scope: "org",
    scope_id: ORG_ID,
    period: "monthly",
    cap_micro_eur: 50_000_000,
    cap_figure_kind: "computed",
    spent_micro_eur: 21_600,
    spent_figure_kind: "provider_reported",
    reserved_micro_eur: 1_000,
    remaining_micro_eur: 49_977_400,
    on_cap: "ask",
  });

  const secrets = new Map<string, StoredSecretEntry>();
  secrets.set(DEFAULT_SECRET_ID, {
    metadata: {
      id: DEFAULT_SECRET_ID,
      org_id: ORG_ID,
      handle: "vault://prod/github-pat",
      kind: "api_token",
      key_id: "18181818-1818-4181-8181-181818181818",
      origin_pattern: "https://api.github.com/*",
      created_at: createdAt,
    },
    sealedValue: "SEEDED_INTERNAL_ONLY_SECRET_VALUE",
  });

  const connectors = new Map<string, ConnectorListingView>();
  connectors.set(DEFAULT_CONNECTOR_VERIFIED_ID, {
    id: DEFAULT_CONNECTOR_VERIFIED_ID,
    connector_id: "github-enterprise",
    version: "1.4.0",
    publisher: "Uggla Verified",
    review_status: "verified",
    visibility: "first_party",
    trust: "verified",
    install_state: "installed",
    permissions: ["repo:read", "issues:write"],
    tools: ["github.list_prs", "github.create_comment"],
    created_at: createdAt,
  });
  connectors.set(DEFAULT_CONNECTOR_UNVERIFIED_ID, {
    id: DEFAULT_CONNECTOR_UNVERIFIED_ID,
    connector_id: "community-webhook-relay",
    version: "0.3.2",
    publisher: "Community Contributor",
    review_status: "unreviewed",
    visibility: "public",
    trust: "unverified",
    install_state: "installed",
    permissions: ["network:outbound"],
    tools: ["relay.post_json"],
    created_at: createdAt,
  });

  return {
    edition: overrides?.edition ?? "hosted",
    localInstallToken: DEFAULT_LOCAL_INSTALL_TOKEN,
    accountExists: process.env["E2E_FIRST_RUN"] !== "1",
    sessions: new Map(),
    pendingOidc: new Map(),
    bots,
    flight: new Map(),
    chatSessions,
    messagesBySession,
    runs: new Map(),
    tasks: new Map(),
    runTimers: new Map(),
    wsReplayBySession: new Map(),
    wsSeqBySession: new Map(),
    approvals,
    routines,
    routineRuns,
    routineReceipts,
    usageRecords,
    budgets,
    fallbackChain: {
      user_approved: true,
      chain: [
        { provider: "anthropic", model: "claude-3-7-sonnet" },
        { provider: "openai", model: "gpt-4o" },
      ],
    },
    secrets,
    secretGrants: new Map(),
    canaryValues: new Set(),
    connectors,
    connectorGrants: new Map(),
    leases: new Map(),
    policyLock: overrides?.policyLock ?? {
      lock: {
        disable_local_pc: true,
        disable_chrome_ext: false,
        require_verified_marketplace: true,
        disable_cloud_stt: false,
      },
      settings: {
        local_pc_enabled: false,
        chrome_ext_enabled: true,
        cloud_stt_enabled: true,
      },
    },
    recordedTerminalInputs: [],
    recordedPointerEvents: [],
    recordedKeyEvents: [],
    recordedScreenChoices: [],
    desktopRunning: true,
  };
}

let state: ServerState = createInitialState();
const wsClients = new Set<WsClientSubscription>();
const sandboxWsClients = new Set<SandboxWsClient>();

function clearAllRunTimers(): void {
  for (const entry of state.runTimers.values()) {
    for (const timer of entry.timers) {
      clearTimeout(timer);
    }
  }
  state.runTimers.clear();
}

function redactText(input: string): string {
  let out = input
    .replace(/\bsk-[A-Za-z0-9_-]{6,}/g, "[REDACTED]")
    .replace(/\bgh[pousr]_[A-Za-z0-9]{6,}/g, "[REDACTED]")
    .replace(/\bgithub_pat_[A-Za-z0-9_]{10,}/g, "[REDACTED]")
    .replace(/\bAKIA[0-9A-Za-z]{8,}/g, "[REDACTED]")
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{6,}/gi, "Bearer [REDACTED]");
  for (const canary of state.canaryValues) {
    if (canary.length > 0) {
      out = out.split(canary).join("[REDACTED]");
    }
  }
  return out;
}

function parseCookies(cookieHeader: string | undefined): Record<string, string> {
  const result: Record<string, string> = {};
  if (!cookieHeader) {
    return result;
  }
  for (const part of cookieHeader.split(";")) {
    const idx = part.indexOf("=");
    if (idx <= 0) {
      continue;
    }
    const key = part.slice(0, idx).trim();
    const val = part.slice(idx + 1).trim();
    result[key] = decodeURIComponent(val);
  }
  return result;
}

/** The UI has no login during testing, so the mock treats cookieless requests as the owner. */
function openSession(): ServerSessionEntry {
  const existing = state.sessions.get(OPEN_SESSION_ID);
  if (existing) {
    return existing;
  }
  const entry = createAuthenticatedSession({
    edition: "local",
    displayName: "Local testing",
    roles: ["owner"],
  });
  state.sessions.delete(entry.cookieId);
  const open = { ...entry, cookieId: OPEN_SESSION_ID };
  state.sessions.set(OPEN_SESSION_ID, open);
  return open;
}

function getSessionFromRequest(req: IncomingMessage): ServerSessionEntry | null {
  const cookies = parseCookies(req.headers.cookie);
  const cookieId = cookies[SESSION_COOKIE_NAME];
  if (!cookieId) {
    return OPEN_MODE ? openSession() : null;
  }
  const entry = state.sessions.get(cookieId);
  if (!entry || entry.revoked) {
    return null;
  }
  if (entry.expired) {
    return entry;
  }
  if (entry.session.expires_at && Date.parse(entry.session.expires_at) <= Date.now()) {
    entry.expired = true;
  }
  return entry;
}

function createUnauthenticatedSession(): UiSession {
  return {
    authenticated: false,
    edition: state.edition,
    subject_id: null,
    org_id: null,
    display_name: null,
    roles: [],
    device_id: null,
    device_bound: false,
    csrf_token: null,
    expires_at: null,
    password_sign_in: PASSWORD_SIGN_IN,
    account_exists: PASSWORD_SIGN_IN ? state.accountExists : null,
    listen_addr: LISTEN_ADDR,
    listen_exposed: !/^(127\.|\[::1\]|localhost)/.test(LISTEN_ADDR),
    server_version: "0.1.0",
  };
}

function createAuthenticatedSession(params: {
  edition: Edition;
  displayName: string;
  roles: string[];
  subjectId?: string;
}): ServerSessionEntry {
  const cookieId = randomBytes(24).toString("hex");
  const csrfToken = randomBytes(24).toString("hex");
  const session: UiSession = {
    authenticated: true,
    edition: params.edition,
    subject_id: params.subjectId ?? USER_SUBJECT_ID,
    org_id: ORG_ID,
    display_name: params.displayName,
    roles: params.roles,
    device_id: `dev-${cookieId.slice(0, 8)}`,
    device_bound: true,
    csrf_token: csrfToken,
    expires_at: nowIso(3_600_000),
  };
  const entry: ServerSessionEntry = {
    cookieId,
    session,
    expired: false,
    revoked: false,
  };
  state.sessions.set(cookieId, entry);
  return entry;
}

function writeSecurityHeaders(res: ServerResponse): void {
  for (const [k, v] of Object.entries(SECURITY_HEADERS)) {
    res.setHeader(k, v);
  }
}

function sendJson(
  res: ServerResponse,
  status: number,
  body: unknown,
  extraHeaders?: Record<string, string | string[]>,
): void {
  writeSecurityHeaders(res);
  res.setHeader("Content-Type", "application/json; charset=utf-8");
  res.setHeader("Cache-Control", "no-store");
  if (extraHeaders) {
    for (const [k, v] of Object.entries(extraHeaders)) {
      res.setHeader(k, v);
    }
  }
  res.writeHead(status);
  res.end(JSON.stringify(body));
}

function sendNoContent(res: ServerResponse, status = 204): void {
  writeSecurityHeaders(res);
  res.setHeader("Cache-Control", "no-store");
  res.writeHead(status);
  res.end();
}

function sendError(res: ServerResponse, status: number, error: string, code: string): void {
  sendJson(res, status, { error, code });
}

async function readBodyRaw(req: IncomingMessage): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of req) {
    chunks.push(typeof chunk === "string" ? Buffer.from(chunk) : (chunk as Buffer));
  }
  return Buffer.concat(chunks).toString("utf8");
}

async function readJsonBody<T>(req: IncomingMessage): Promise<T | null> {
  const raw = await readBodyRaw(req);
  if (raw.trim().length === 0) {
    return {} as T;
  }
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

function isAllowedOrigin(origin: string | undefined, port: number): boolean {
  if (!origin) {
    return false;
  }
  const allowed = new Set([
    `http://127.0.0.1:${String(port)}`,
    `http://localhost:${String(port)}`,
    `http://127.0.0.1:5173`,
    `http://localhost:5173`,
  ]);
  return allowed.has(origin);
}

function requireAuthAndCsrf(
  req: IncomingMessage,
  res: ServerResponse,
  port: number,
  requireCsrf: boolean,
): ServerSessionEntry | null {
  const entry = getSessionFromRequest(req);
  if (!entry) {
    sendError(res, 401, "Authentication required", "UNAUTHORIZED");
    return null;
  }
  if (entry.expired) {
    sendError(res, 401, "Session has expired", "SESSION_EXPIRED");
    return null;
  }
  if (requireCsrf && entry.cookieId !== OPEN_SESSION_ID) {
    const originHeader = req.headers.origin;
    if (originHeader !== undefined && !isAllowedOrigin(originHeader, port)) {
      sendError(res, 403, "Invalid request origin", "ORIGIN_INVALID");
      return null;
    }
    const csrfHeader = req.headers["x-csrf-token"];
    const token = Array.isArray(csrfHeader) ? csrfHeader[0] : csrfHeader;
    if (!token || token !== entry.session.csrf_token) {
      sendError(res, 403, "Invalid or missing CSRF token", "CSRF_INVALID");
      return null;
    }
  }
  return entry;
}

function emitSessionEvent(sessionId: string, event: AgentEvent): WsServerFrame {
  const prevSeq = state.wsSeqBySession.get(sessionId) ?? 0;
  const nextSeq = prevSeq + 1;
  state.wsSeqBySession.set(sessionId, nextSeq);

  const frame: WsServerFrame = {
    event_seq: nextSeq,
    session_id: sessionId,
    ...event,
  };

  const replay = state.wsReplayBySession.get(sessionId) ?? [];
  replay.push(frame);
  if (replay.length > 500) {
    replay.splice(0, replay.length - 500);
  }
  state.wsReplayBySession.set(sessionId, replay);

  const serialized = JSON.stringify(frame);
  for (const client of wsClients) {
    if (client.sessions.has(sessionId) && client.ws.readyState === 1) {
      client.ws.send(serialized);
    }
  }
  return frame;
}

function emitLeaseStateEvent(leaseState: Extract<AgentEvent, { lease_state: unknown }>): void {
  for (const sessionId of state.chatSessions.keys()) {
    emitSessionEvent(sessionId, leaseState);
  }
  const broadcastFrame: WsServerFrame = {
    event_seq: 0,
    session_id: DEFAULT_SESSION_ID,
    ...leaseState,
  };
  const serialized = JSON.stringify(broadcastFrame);
  for (const client of wsClients) {
    if (client.sessions.size === 0 && client.ws.readyState === 1) {
      client.ws.send(serialized);
    }
  }
}

function getActiveLease(sandboxId: string): ControlLeaseRecord | null {
  const lease = state.leases.get(sandboxId);
  if (!lease) {
    return null;
  }
  if (lease.released_at !== null) {
    return null;
  }
  if (Date.parse(lease.expires_at) <= Date.now()) {
    const expiredLease: ControlLeaseRecord = {
      ...lease,
      released_at: nowIso(),
      release_reason: "expired",
    };
    state.leases.set(sandboxId, expiredLease);
    for (const sessionId of state.chatSessions.keys()) {
      emitSessionEvent(sessionId, {
        lease_state: {
          sandbox_id: sandboxId,
          lease_id: null,
          holder_subject: null,
          expires_at: null,
        },
      });
    }
    return null;
  }
  return lease;
}

function cancelRunInternal(runId: string, reason: string): RunRecord | null {
  const run = state.runs.get(runId);
  if (!run) {
    return null;
  }
  const timerGroup = state.runTimers.get(runId);
  if (timerGroup) {
    for (const timer of timerGroup.timers) {
      clearTimeout(timer);
    }
    state.runTimers.delete(runId);
  }
  const updated: RunRecord = {
    ...run,
    state: "cancelled",
    finished_at: nowIso(),
  };
  state.runs.set(runId, updated);
  emitSessionEvent(run.session_id, {
    run_state: {
      run_id: runId,
      state: "cancelled",
      reason,
    },
  });
  return updated;
}

function startSimulatedRun(
  session: SessionRecord,
  userContent: string,
  model: string,
): { message: MessageView; run: RunRecord } {
  const messages = state.messagesBySession.get(session.id) ?? [];
  const nextMessageSeq = messages.length + 1;
  const userMessage: MessageView = {
    id: randomUUID(),
    seq: nextMessageSeq,
    role: "user",
    content: userContent,
    tainted: false,
  };
  messages.push(userMessage);
  state.messagesBySession.set(session.id, messages);

  const runId = randomUUID();
  const run: RunRecord = {
    id: runId,
    org_id: ORG_ID,
    session_id: session.id,
    bot_id: session.bot_id,
    state: "running",
    claimed_by: "e2e-worker-1",
    claim_expires_at: nowIso(60_000),
    tainted: false,
    created_at: nowIso(),
    finished_at: null,
  };
  state.runs.set(runId, run);

  const lower = userContent.toLowerCase();
  if (lower.includes("in the background")) {
    // A task that stays running until someone cancels it.
    const taskRunId = randomUUID();
    state.runs.set(taskRunId, { ...run, id: taskRunId, session_id: randomUUID() });
    state.tasks.set(taskRunId, {
      sessionId: session.id,
      title: "Check container updates",
      instructions: "Look for newer images of the watched containers.",
    });
  }
  const isSlow = lower.includes("slow") || lower.includes("stream") || lower.includes("long");
  const hasXss = lower.includes("xss");
  const hasTaint = hasXss || lower.includes("taint");
  // A real bot takes seconds. At 25 ms a step, a slow browser gets the whole reply before it has
  // drawn one frame, and never shows that the bot is working.
  const stepMs = lower.includes("unhurried") ? 400 : isSlow ? 120 : 25;

  const callId = `call-${runId.slice(0, 8)}`;
  const rawArgs = lower.includes("secret")
    ? '{"token":"sk-live-supersecret123456","query":"status"}'
    : `{"query":"${userContent.slice(0, 40).replace(/"/g, "'")}"}`;
  const rawSummary = hasXss
    ? 'Fetched output: <script>window.__xss=1</script><img src=x onerror="window.__xss=2" /> [unsafe](javascript:alert(1)) **safe bold**'
    : "Tool completed with redacted token sk-test-99999999";

  const chunks = isSlow
    ? [
        "Analyzing your request... ",
        "Checking sandbox state... ",
        "Verifying policy constraints... ",
        "Compiling response part 1... ",
        "Compiling response part 2... ",
        "Compiling response part 3... ",
        "Finalizing output.",
      ]
    : ["Here ", "is ", "your ", "streamed ", "reply."];

  const timers: ReturnType<typeof setTimeout>[] = [];
  let delay = 15;

  timers.push(
    setTimeout(() => {
      emitSessionEvent(session.id, {
        run_state: { run_id: runId, state: "running", reason: null },
      });
    }, delay),
  );
  delay += stepMs;

  timers.push(
    setTimeout(() => {
      emitSessionEvent(session.id, {
        tool_call: {
          run_id: runId,
          call_id: callId,
          tool: "workspace.inspect",
          args_redacted: redactText(rawArgs),
        },
      });
    }, delay),
  );
  delay += stepMs;

  timers.push(
    setTimeout(() => {
      const currentRun = state.runs.get(runId);
      if (currentRun && hasTaint) {
        state.runs.set(runId, { ...currentRun, tainted: true });
      }
      emitSessionEvent(session.id, {
        tool_result: {
          run_id: runId,
          call_id: callId,
          tool: "workspace.inspect",
          summary_redacted: redactText(rawSummary),
          tainted: hasTaint,
        },
      });
    }, delay),
  );
  delay += stepMs;

  for (const chunk of chunks) {
    const chunkDelay = delay;
    timers.push(
      setTimeout(() => {
        const activeRun = state.runs.get(runId);
        if (!activeRun || activeRun.state === "cancelled") {
          return;
        }
        emitSessionEvent(session.id, {
          delta: { run_id: runId, text: redactText(chunk) },
        });
      }, chunkDelay),
    );
    delay += stepMs;
  }

  timers.push(
    setTimeout(() => {
      const activeRun = state.runs.get(runId);
      if (!activeRun || activeRun.state === "cancelled") {
        return;
      }
      emitSessionEvent(session.id, {
        usage: {
          run_id: runId,
          summary: {
            provider: "fake",
            model,
            usage: { input_tokens: 120, output_tokens: 45, cached_tokens: 0 },
            cost_micro_eur: 450,
            price_table_version: "2026-12-01",
            figures: [
              {
                kind: "provider_reported",
                metric: "input_tokens",
                value: 120,
                unit: "tokens",
                price_table_version: null,
              },
              {
                kind: "computed",
                metric: "cost_micro_eur",
                value: 450,
                unit: "micro_eur",
                price_table_version: "2026-12-01",
              },
            ],
          },
        },
      });

      const assistantContent = redactText(chunks.join(""));
      const msgList = state.messagesBySession.get(session.id) ?? [];
      msgList.push({
        id: randomUUID(),
        seq: msgList.length + 1,
        role: "assistant",
        content: assistantContent,
        tainted: hasTaint,
      });
      state.messagesBySession.set(session.id, msgList);

      state.runs.set(runId, {
        ...activeRun,
        state: "completed",
        finished_at: nowIso(),
      });
      emitSessionEvent(session.id, {
        run_state: { run_id: runId, state: "completed", reason: null },
      });
      state.runTimers.delete(runId);
    }, delay),
  );

  state.runTimers.set(runId, { timers });
  return { message: userMessage, run };
}

function escapeHtml(text: string): string {
  return text
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function getMimeType(filePath: string): string {
  const ext = path.extname(filePath).toLowerCase();
  switch (ext) {
    case ".html":
      return "text/html; charset=utf-8";
    case ".js":
    case ".mjs":
      return "application/javascript; charset=utf-8";
    case ".css":
      return "text/css; charset=utf-8";
    case ".json":
      return "application/json; charset=utf-8";
    case ".svg":
      return "image/svg+xml";
    case ".png":
      return "image/png";
    case ".woff2":
      return "font/woff2";
    case ".txt":
      return "text/plain; charset=utf-8";
    default:
      return "application/octet-stream";
  }
}

function serveStaticDist(reqPath: string, res: ServerResponse): void {
  if (!existsSync(DIST_DIR)) {
    writeSecurityHeaders(res);
    res.setHeader("Content-Type", "text/plain; charset=utf-8");
    res.writeHead(503);
    res.end("dist/ not built. Run `pnpm --dir apps/web build` or set E2E_DEV=1.");
    return;
  }

  const normalized = reqPath === "/" ? "/index.html" : reqPath;
  const safeRelative = path.normalize(normalized).replace(/^(\.\.(\/|\\|$))+/, "");
  const candidate = path.resolve(
    DIST_DIR,
    `.${safeRelative.startsWith("/") ? "" : "/"}${safeRelative}`,
  );

  if (!candidate.startsWith(DIST_DIR)) {
    sendError(res, 403, "Forbidden", "FORBIDDEN");
    return;
  }

  let fileToServe = candidate;
  if (!existsSync(fileToServe) || statSync(fileToServe).isDirectory()) {
    // Do not fall back to index.html for asset requests with extensions.
    if (path.extname(safeRelative).length > 0 && safeRelative !== "/index.html") {
      writeSecurityHeaders(res);
      res.writeHead(404);
      res.end("Not Found");
      return;
    }
    fileToServe = path.join(DIST_DIR, "index.html");
  }

  if (!existsSync(fileToServe)) {
    writeSecurityHeaders(res);
    res.writeHead(404);
    res.end("index.html not found in dist/");
    return;
  }

  const content = readFileSync(fileToServe);
  writeSecurityHeaders(res);
  res.setHeader("Content-Type", getMimeType(fileToServe));
  res.writeHead(200);
  res.end(content);
}

async function handleApiRequest(
  req: IncomingMessage,
  res: ServerResponse,
  url: URL,
  port: number,
): Promise<boolean> {
  const method = (req.method ?? "GET").toUpperCase();
  const pathname = url.pathname;

  // --- Health & OpenAPI ---
  if (method === "GET" && pathname === "/healthz") {
    sendJson(res, 200, { status: "ok", edition: state.edition });
    return true;
  }
  const taskList = /^\/v1\/sessions\/([^/]+)\/(tasks|runs)$/.exec(pathname);
  const runActivity = /^\/v1\/runs\/([^/]+)\/activity$/.exec(pathname);
  if (method === "GET" && (taskList || runActivity)) {
    if (!getSessionFromRequest(req)) {
      sendError(res, 401, "unauthorized", "UNAUTHORIZED");
      return true;
    }
    if (taskList) {
      const found = [...state.tasks].filter(
        ([, task]) => taskList[2] === "tasks" && task.sessionId === taskList[1],
      );
      sendJson(
        res,
        200,
        found.map(([runId, task]) => {
          const run = state.runs.get(runId);
          return {
            run_id: runId,
            title: task.title,
            instructions: task.instructions,
            state: run?.state ?? "failed",
            tainted: false,
            created_at: run?.created_at ?? nowIso(),
            finished_at: run?.finished_at ?? null,
          };
        }),
      );
      return true;
    }
    const run = state.runs.get(runActivity?.[1] ?? "");
    if (!run) {
      sendError(res, 404, "run not found", "NOT_FOUND");
      return true;
    }
    sendJson(res, 200, {
      run_id: run.id,
      state: run.state,
      tainted: false,
      created_at: run.created_at,
      steps: [
        { kind: "note", text: "Found the compose file." },
        { kind: "tool", call_id: "e2e-1", tool: "read_file", status: "completed" },
      ],
      reply: null,
      outputs: [],
      links: [],
    });
    return true;
  }

  if (method === "GET" && pathname === "/v1/openapi.json") {
    writeSecurityHeaders(res);
    res.setHeader("Content-Type", "application/json; charset=utf-8");
    res.writeHead(200);
    res.end(OPENAPI_RAW);
    return true;
  }

  // --- Test Control Endpoints (/test/*) ---
  if (pathname.startsWith("/test/")) {
    if (method === "POST" && pathname === "/test/reset") {
      const body = await readJsonBody<{
        edition?: Edition;
        policyLock?: PolicyLockState;
      }>(req);
      clearAllRunTimers();
      state = createInitialState({
        ...(body?.edition ? { edition: body.edition } : {}),
        ...(body?.policyLock ? { policyLock: body.policyLock } : {}),
      });
      sendJson(res, 200, {
        ok: true,
        edition: state.edition,
        localInstallToken: state.localInstallToken,
        defaultBotId: DEFAULT_BOT_ID,
        defaultSessionId: DEFAULT_SESSION_ID,
        defaultSandboxId: DEFAULT_SANDBOX_ID,
        defaultRoutineId: DEFAULT_ROUTINE_ID,
        defaultRoutineRunId: DEFAULT_ROUTINE_RUN_ID,
        defaultApprovalId: DEFAULT_APPROVAL_ID,
        taintedApprovalId: TAINTED_APPROVAL_ID,
      });
      return true;
    }

    if (method === "POST" && pathname === "/test/expire-session") {
      const current = getSessionFromRequest(req);
      if (current) {
        current.expired = true;
      } else {
        for (const entry of state.sessions.values()) {
          entry.expired = true;
        }
      }
      sendJson(res, 200, { ok: true });
      return true;
    }

    if (method === "POST" && pathname === "/test/seed-canary") {
      const body = await readJsonBody<{ canary?: string; handle?: string }>(req);
      const canary = body?.canary ?? "CANARY_E2E_SECRET_NEVER_EXPOSE_9876";
      const handle = body?.handle ?? "vault://e2e/canary-secret";
      const id = randomUUID();
      const metadata: SecretMetadataRecord = {
        id,
        org_id: ORG_ID,
        handle,
        kind: "api_token",
        key_id: randomUUID(),
        origin_pattern: "https://canary.example.invalid/*",
        created_at: nowIso(),
      };
      state.canaryValues.add(canary);
      state.secrets.set(id, { metadata, sealedValue: canary });
      // Never include canary plaintext in the response!
      sendJson(res, 201, { ok: true, secret: metadata });
      return true;
    }

    if (method === "POST" && pathname === "/test/contest-lease") {
      const body = await readJsonBody<{ sandbox_id?: string; holder_subject?: string }>(req);
      const sandboxId = body?.sandbox_id ?? DEFAULT_SANDBOX_ID;
      const holder = body?.holder_subject ?? OTHER_SUBJECT_ID;
      const lease: ControlLeaseRecord = {
        id: randomUUID(),
        org_id: ORG_ID,
        sandbox_id: sandboxId,
        holder_subject: holder,
        acquired_at: nowIso(),
        heartbeat_at: nowIso(),
        expires_at: nowIso(300_000),
        released_at: null,
        release_reason: null,
      };
      state.leases.set(sandboxId, lease);
      emitLeaseStateEvent({
        lease_state: {
          sandbox_id: sandboxId,
          lease_id: lease.id,
          holder_subject: holder,
          expires_at: lease.expires_at,
        },
      });
      sendJson(res, 200, lease);
      return true;
    }

    if (method === "POST" && pathname === "/test/expire-lease") {
      const body = await readJsonBody<{ sandbox_id?: string }>(req);
      const sandboxId = body?.sandbox_id ?? DEFAULT_SANDBOX_ID;
      const existing = state.leases.get(sandboxId);
      if (existing) {
        state.leases.set(sandboxId, {
          ...existing,
          expires_at: nowIso(-1_000),
          released_at: nowIso(),
          release_reason: "expired",
        });
      }
      emitLeaseStateEvent({
        lease_state: {
          sandbox_id: sandboxId,
          lease_id: null,
          holder_subject: null,
          expires_at: null,
        },
      });
      sendJson(res, 200, { ok: true });
      return true;
    }

    if (method === "POST" && pathname === "/test/expire-approval") {
      const body = await readJsonBody<{ approval_id?: string }>(req);
      const approvalId = body?.approval_id ?? DEFAULT_APPROVAL_ID;
      const approval = state.approvals.get(approvalId);
      if (!approval) {
        sendError(res, 404, "Approval not found", "NOT_FOUND");
        return true;
      }
      const updated: ApprovalView = {
        ...approval,
        state: "expired",
        expires_at: nowIso(-5_000),
      };
      state.approvals.set(approvalId, updated);
      sendJson(res, 200, updated);
      return true;
    }

    if (method === "POST" && pathname === "/test/resolve-approval") {
      const body = await readJsonBody<{ approval_id?: string; approve?: boolean }>(req);
      const approvalId = body?.approval_id ?? DEFAULT_APPROVAL_ID;
      const approval = state.approvals.get(approvalId);
      if (!approval) {
        sendError(res, 404, "Approval not found", "NOT_FOUND");
        return true;
      }
      const approve = body?.approve ?? true;
      const updated: ApprovalView = {
        ...approval,
        state: approve ? "approved" : "denied",
        decision_scope: approve ? "once" : "deny",
      };
      state.approvals.set(approvalId, updated);
      sendJson(res, 200, updated);
      return true;
    }

    if (method === "POST" && pathname === "/test/create-approval") {
      const body = await readJsonBody<Partial<ApprovalView>>(req);
      const id = body?.id ?? randomUUID();
      const created: ApprovalView = {
        id,
        run_id: body?.run_id ?? randomUUID(),
        step_no: body?.step_no ?? 1,
        request_hash_hex: body?.request_hash_hex ?? "deadbeef00112233",
        summary: body?.summary ?? "Execute privileged action",
        risk_class: body?.risk_class ?? "high",
        origin: body?.origin ?? "https://external.example.invalid/task",
        tainted: body?.tainted ?? false,
        state: body?.state ?? "pending",
        decision_scope: body?.decision_scope ?? null,
        expires_at: body?.expires_at ?? nowIso(3_600_000),
        allowed_scopes: body?.allowed_scopes ?? ["once", "run", "always"],
        changes_files: body?.changes_files ?? false,
      };
      state.approvals.set(id, created);
      sendJson(res, 201, created);
      return true;
    }

    if (method === "POST" && pathname === "/test/ws-drop") {
      const body = await readJsonBody<{ session_id?: string; code?: number }>(req);
      const targetSession = body?.session_id;
      const code = body?.code ?? 1011;
      let dropped = 0;
      for (const client of wsClients) {
        if (!targetSession || client.sessions.has(targetSession)) {
          client.ws.close(code, "simulated_ws_drop");
          dropped += 1;
        }
      }
      sendJson(res, 200, { ok: true, dropped });
      return true;
    }

    if (method === "POST" && pathname === "/test/desktop") {
      const body = await readJsonBody<{ running?: boolean }>(req);
      state.desktopRunning = body?.running !== false;
      for (const client of sandboxWsClients) {
        if (client.kind === "stream") {
          sendCurrentScreen(client);
        }
      }
      sendJson(res, 200, { ok: true, running: state.desktopRunning });
      return true;
    }

    if (method === "POST" && pathname === "/test/set-policy-lock") {
      const body = await readJsonBody<Partial<PolicyLockState>>(req);
      state.policyLock = {
        lock: { ...state.policyLock.lock, ...(body?.lock ?? {}) },
        settings: { ...state.policyLock.settings, ...(body?.settings ?? {}) },
      };
      sendJson(res, 200, state.policyLock);
      return true;
    }

    if (method === "GET" && pathname === "/test/state") {
      sendJson(res, 200, {
        edition: state.edition,
        activeSessionCount: state.sessions.size,
        recordedTerminalInputs: state.recordedTerminalInputs,
        recordedPointerEvents: state.recordedPointerEvents,
        recordedKeyEvents: state.recordedKeyEvents,
        recordedScreenChoices: state.recordedScreenChoices,
        leases: Array.from(state.leases.values()),
        runs: Array.from(state.runs.values()),
        policyLock: state.policyLock,
      });
      return true;
    }

    sendError(res, 404, "Unknown test endpoint", "NOT_FOUND");
    return true;
  }

  // --- Mock OIDC IdP ---
  if (method === "GET" && pathname === "/mock-idp/authorize") {
    const oidcState = url.searchParams.get("state") ?? "";
    const flow = state.pendingOidc.get(oidcState);
    if (!flow) {
      writeSecurityHeaders(res);
      res.setHeader("Content-Type", "text/html; charset=utf-8");
      res.writeHead(400);
      res.end("<html><body><h1>Invalid OIDC state</h1></body></html>");
      return true;
    }
    writeSecurityHeaders(res);
    res.setHeader("Content-Type", "text/html; charset=utf-8");
    res.setHeader("Cache-Control", "no-store");
    res.writeHead(200);
    res.end(`<!doctype html>
<html lang="en">
<head><meta charset="UTF-8" /><title>Mock OIDC IdP</title></head>
<body>
  <main>
    <h1>Acme Organization SSO (Mock IdP)</h1>
    <p>Authorize sign-in to Uggla as Ada Lovelace (owner).</p>
    <form method="POST" action="/mock-idp/authorize">
      <input type="hidden" name="state" value="${escapeHtml(oidcState)}" />
      <label for="idp-user">Account</label>
      <input id="idp-user" name="display_name" value="Ada Lovelace" />
      <label for="idp-role">Role</label>
      <select id="idp-role" name="role">
        <option value="owner" selected>owner</option>
        <option value="admin">admin</option>
        <option value="member">member</option>
      </select>
      <button type="submit">Continue to Uggla</button>
    </form>
  </main>
</body>
</html>`);
    return true;
  }

  if (method === "POST" && pathname === "/mock-idp/authorize") {
    const raw = await readBodyRaw(req);
    const params = new URLSearchParams(raw);
    const oidcState = params.get("state") ?? "";
    const displayName = params.get("display_name") ?? "Ada Lovelace";
    const role = params.get("role") ?? "owner";
    const flow = state.pendingOidc.get(oidcState);
    if (!flow) {
      sendError(res, 400, "Invalid OIDC state", "INVALID_STATE");
      return true;
    }
    const code = Buffer.from(JSON.stringify({ displayName, role }), "utf8").toString("base64url");
    writeSecurityHeaders(res);
    res.setHeader(
      "Location",
      `/auth/oidc/callback?code=${encodeURIComponent(code)}&state=${encodeURIComponent(oidcState)}`,
    );
    res.writeHead(302);
    res.end();
    return true;
  }

  // --- BFF Auth Endpoints ---
  if (method === "GET" && pathname === "/auth/session") {
    const entry = getSessionFromRequest(req);
    if (!entry || entry.expired) {
      sendJson(res, 200, createUnauthenticatedSession());
      return true;
    }
    sendJson(res, 200, entry.session);
    return true;
  }

  if (method === "POST" && pathname === "/auth/oidc/start") {
    const body = await readJsonBody<OidcStartReq>(req);
    const oidcState = randomBytes(16).toString("hex");
    const redirectUri =
      body?.redirect_uri && body.redirect_uri.startsWith("/") ? body.redirect_uri : "/";
    state.pendingOidc.set(oidcState, {
      state: oidcState,
      redirectUri,
      createdAtMs: Date.now(),
    });
    const authorizationUrl = `http://${HOST}:${String(port)}/mock-idp/authorize?state=${encodeURIComponent(oidcState)}`;
    sendJson(res, 200, {
      authorization_url: authorizationUrl,
      state: oidcState,
      code_challenge_method: "S256",
    });
    return true;
  }

  if (method === "GET" && pathname === "/auth/oidc/callback") {
    const oidcState = url.searchParams.get("state") ?? "";
    const code = url.searchParams.get("code") ?? "";
    const flow = state.pendingOidc.get(oidcState);
    if (!flow || !code) {
      sendError(res, 400, "Invalid OIDC callback parameters", "OIDC_CALLBACK_INVALID");
      return true;
    }
    state.pendingOidc.delete(oidcState);
    let displayName = "Ada Lovelace";
    let role = "owner";
    try {
      const decoded = JSON.parse(Buffer.from(code, "base64url").toString("utf8")) as {
        displayName?: string;
        role?: string;
      };
      if (decoded.displayName) displayName = decoded.displayName;
      if (decoded.role) role = decoded.role;
    } catch {
      // Fallback to default hosted identity.
    }
    state.edition = "hosted";
    const entry = createAuthenticatedSession({
      edition: "hosted",
      displayName,
      roles: [role],
    });
    writeSecurityHeaders(res);
    res.setHeader(
      "Set-Cookie",
      `${SESSION_COOKIE_NAME}=${encodeURIComponent(entry.cookieId)}; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600`,
    );
    res.setHeader("Location", flow.redirectUri);
    res.setHeader("Cache-Control", "no-store");
    res.writeHead(302);
    res.end();
    return true;
  }

  if (method === "POST" && pathname === "/auth/local/login") {
    const body = await readJsonBody<LocalLoginReq>(req);
    if (!body || typeof body.token !== "string" || body.token !== state.localInstallToken) {
      sendError(res, 401, "Invalid local install token", "INVALID_CREDENTIALS");
      return true;
    }
    state.edition = "local";
    const entry = createAuthenticatedSession({
      edition: "local",
      displayName: "Local Owner",
      roles: ["owner"],
    });
    sendJson(res, 200, entry.session, {
      "Set-Cookie": `${SESSION_COOKIE_NAME}=${encodeURIComponent(entry.cookieId)}; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600`,
    });
    return true;
  }

  if (PASSWORD_SIGN_IN && method === "POST" && pathname === "/auth/password/login") {
    const body = await readJsonBody<{ username?: string; password?: string }>(req);
    if (
      !state.accountExists ||
      body?.username !== E2E_OWNER.username ||
      body.password !== E2E_OWNER.password
    ) {
      sendError(res, 401, "Wrong username or password.", "INVALID_CREDENTIALS");
      return true;
    }
    const entry = createAuthenticatedSession({
      edition: "local",
      displayName: E2E_OWNER.username,
      roles: ["owner"],
    });
    sendJson(res, 200, entry.session, {
      "Set-Cookie": `${SESSION_COOKIE_NAME}=${encodeURIComponent(entry.cookieId)}; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600`,
    });
    return true;
  }

  if (PASSWORD_SIGN_IN && method === "POST" && pathname === "/auth/setup") {
    const body = await readJsonBody<{ token?: string; username?: string; password?: string }>(req);
    if (state.accountExists) {
      sendError(res, 409, "An account already exists. Sign in instead.", "CONFLICT");
      return true;
    }
    if (body?.token?.trim() !== state.localInstallToken) {
      sendError(res, 401, "That install token is not right.", "INVALID_CREDENTIALS");
      return true;
    }
    if ((body.password ?? "").length < 10) {
      sendError(res, 422, "Use at least 10 characters.", "WEAK_PASSWORD");
      return true;
    }
    state.accountExists = true;
    const entry = createAuthenticatedSession({
      edition: "local",
      displayName: body.username ?? "owner",
      roles: ["owner"],
    });
    sendJson(res, 200, entry.session, {
      "Set-Cookie": `${SESSION_COOKIE_NAME}=${encodeURIComponent(entry.cookieId)}; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600`,
    });
    return true;
  }

  if (method === "POST" && pathname === "/auth/logout") {
    const entry = requireAuthAndCsrf(req, res, port, true);
    if (!entry) return true;
    entry.revoked = true;
    state.sessions.delete(entry.cookieId);
    sendJson(
      res,
      200,
      { revoked: true },
      {
        "Set-Cookie": `${SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0`,
      },
    );
    return true;
  }

  // --- Protected /v1/* Endpoints ---
  if (!pathname.startsWith("/v1/")) {
    return false;
  }

  const isMutation = !["GET", "HEAD"].includes(method);
  const auth = requireAuthAndCsrf(req, res, port, isMutation);
  if (!auth) {
    return true;
  }

  // Files, memory and skills: a little sample content so these pages can be looked at.
  {
    const parts = pathname.split("/");
    const isBotPage =
      parts.length >= 5 &&
      parts.length <= 6 &&
      parts[1] === "v1" &&
      parts[2] === "bots" &&
      ["artifacts", "memories", "skills"].includes(parts[4] ?? "");
    const bot = isBotPage
      ? [pathname, parts[3] ?? "", parts[4], parts[5] ? `/${parts[5]}` : undefined]
      : null;
    if (bot && method === "GET") {
      const what = bot[2];
      const sub = bot[3];
      if (what === "artifacts" && sub === "/preview") {
        sendJson(res, 200, {
          path: "summary.md",
          text: "# Q3 summary\n\nRevenue grew by ten percent.",
          truncated: false,
        });
      } else if (what === "artifacts" && sub === "/history") {
        sendJson(res, 200, [
          { id: "h2", saved_at: "2026-12-09T09:00:00Z", existed: true, size: 1800 },
          { id: "h1", saved_at: "2026-12-08T09:00:00Z", existed: false, size: 0 },
        ]);
      } else if (what === "artifacts") {
        sendJson(res, 200, [
          {
            path: "summary.md",
            name: "summary.md",
            kind: "markdown",
            size: 2048,
            modified_at: "2026-12-10T09:00:00Z",
            previewable: true,
          },
          {
            path: "reports/q3.docx",
            name: "q3.docx",
            kind: "document",
            size: 48200,
            modified_at: "2026-12-09T15:00:00Z",
            previewable: false,
          },
          {
            path: "budget.xlsx",
            name: "budget.xlsx",
            kind: "spreadsheet",
            size: 91000,
            modified_at: "2026-12-08T11:00:00Z",
            previewable: false,
          },
          {
            path: "deck.pptx",
            name: "deck.pptx",
            kind: "presentation",
            size: 1200000,
            modified_at: "2026-12-07T11:00:00Z",
            previewable: false,
          },
        ]);
      } else if (what === "memories") {
        sendJson(res, 200, [
          {
            id: "m1",
            bot_id: bot[1],
            content: "Prefers weekly summaries on Monday morning.",
            status: "active",
            tainted_source: false,
            source_run: null,
            created_at: "2026-12-01T09:00:00Z",
          },
          {
            id: "m2",
            bot_id: bot[1],
            content: "Works in euros and uses metric units.",
            status: "active",
            tainted_source: false,
            source_run: "run-1",
            created_at: "2026-12-03T09:00:00Z",
          },
          {
            id: "m3",
            bot_id: bot[1],
            content: "The vendor portal needs a code sent by email.",
            status: "pending",
            tainted_source: true,
            source_run: "run-2",
            created_at: "2026-12-05T09:00:00Z",
          },
        ]);
      } else {
        sendJson(res, 200, [{ skill_id: "s1", name: "weekly-report", version_id: "v1" }]);
      }
      return true;
    }
  }
  if (pathname === "/v1/skills" && method === "GET") {
    sendJson(res, 200, [
      {
        id: "s1",
        name: "weekly-report",
        versions: [
          { id: "v1", version: 1, digest_hex: "00", created_at: "2026-12-01T09:00:00Z" },
          { id: "v2", version: 2, digest_hex: "11", created_at: "2026-12-05T09:00:00Z" },
        ],
      },
      {
        id: "s2",
        name: "file-expenses",
        versions: [{ id: "w1", version: 1, digest_hex: "22", created_at: "2026-12-02T09:00:00Z" }],
      },
    ]);
    return true;
  }
  if (pathname === "/v1/proposals" && method === "GET") {
    sendJson(res, 200, []);
    return true;
  }

  // Bots
  if (pathname === "/v1/bots" && method === "GET") {
    sendJson(
      res,
      200,
      Array.from(state.bots.values()).filter((b) => b.state !== "deleting"),
    );
    return true;
  }
  if (pathname === "/v1/bots" && method === "POST") {
    const body = await readJsonBody<CreateBotReq>(req);
    if (!body || typeof body.name !== "string" || body.name.trim().length === 0) {
      sendError(res, 400, "Bot name is required", "VALIDATION_ERROR");
      return true;
    }
    const id = randomUUID();
    const createdAt = nowIso();
    const config: Record<string, unknown> = {
      ...(body.config ?? {}),
      ...(body.model ? { model: body.model } : {}),
    };
    const record: BotRecord = {
      id,
      org_id: ORG_ID,
      name: body.name.trim(),
      owner_subject: auth.session.subject_id ?? USER_SUBJECT_ID,
      config,
      state: "active",
      created_at: createdAt,
      updated_at: createdAt,
    };
    state.bots.set(id, record);
    // Also create an initial session for convenience if requested by UI flows.
    const sessionId = randomUUID();
    state.chatSessions.set(sessionId, {
      id: sessionId,
      org_id: ORG_ID,
      bot_id: id,
      subject_id: auth.session.subject_id ?? USER_SUBJECT_ID,
      title: `${record.name} session`,
      created_at: createdAt,
    });
    state.messagesBySession.set(sessionId, []);
    sendJson(res, 201, record);
    return true;
  }

  const botMatch = /^\/v1\/bots\/([^/]+)$/.exec(pathname);
  if (botMatch) {
    const botId = decodeURIComponent(botMatch[1] ?? "");
    const bot = state.bots.get(botId);
    if (!bot) {
      sendError(res, 404, "Bot not found", "NOT_FOUND");
      return true;
    }
    if (method === "GET") {
      sendJson(res, 200, bot);
      return true;
    }
    if (method === "PATCH") {
      const body = await readJsonBody<UpdateBotReq>(req);
      const updated: BotRecord = {
        ...bot,
        name: body?.name ? body.name : bot.name,
        config: body?.config ? { ...bot.config, ...body.config } : bot.config,
        state: body?.state ?? bot.state,
        updated_at: nowIso(),
      };
      state.bots.set(botId, updated);
      sendJson(res, 200, updated);
      return true;
    }
    if (method === "DELETE") {
      state.bots.set(botId, { ...bot, state: "deleting", updated_at: nowIso() });
      sendNoContent(res, 204);
      return true;
    }
  }

  const flightMatch = /^\/v1\/bots\/([^/]+)\/flight$/.exec(pathname);
  if (flightMatch) {
    const botId = decodeURIComponent(flightMatch[1] ?? "");
    if (method === "PUT") {
      const body = await readJsonBody<{ level: string }>(req);
      state.flight.set(botId, body?.level ?? "glide");
    }
    sendJson(res, 200, { level: state.flight.get(botId) ?? "glide" });
    return true;
  }

  const deleteSessionMatch = /^\/v1\/sessions\/([^/]+)$/.exec(pathname);
  if (deleteSessionMatch && method === "DELETE") {
    const sessionId = decodeURIComponent(deleteSessionMatch[1] ?? "");
    if (!state.chatSessions.delete(sessionId)) {
      sendError(res, 404, "Session not found", "NOT_FOUND");
      return true;
    }
    state.messagesBySession.delete(sessionId);
    sendNoContent(res, 204);
    return true;
  }

  const botSessionsMatch = /^\/v1\/bots\/([^/]+)\/sessions$/.exec(pathname);
  if (botSessionsMatch) {
    const botId = decodeURIComponent(botSessionsMatch[1] ?? "");
    if (!state.bots.has(botId)) {
      sendError(res, 404, "Bot not found", "NOT_FOUND");
      return true;
    }
    if (method === "GET") {
      const list = Array.from(state.chatSessions.values()).filter((s) => s.bot_id === botId);
      sendJson(res, 200, list);
      return true;
    }
    if (method === "POST") {
      const body = await readJsonBody<CreateSessionReq>(req);
      const session: SessionRecord = {
        id: randomUUID(),
        org_id: ORG_ID,
        bot_id: botId,
        subject_id: auth.session.subject_id ?? USER_SUBJECT_ID,
        title: body?.title ?? "New session",
        created_at: nowIso(),
      };
      state.chatSessions.set(session.id, session);
      state.messagesBySession.set(session.id, []);
      sendJson(res, 201, session);
      return true;
    }
  }

  // Messages & Runs
  const sessionMessagesMatch = /^\/v1\/sessions\/([^/]+)\/messages$/.exec(pathname);
  if (sessionMessagesMatch) {
    const sessionId = decodeURIComponent(sessionMessagesMatch[1] ?? "");
    const session = state.chatSessions.get(sessionId);
    if (!session) {
      sendError(res, 404, "Session not found", "NOT_FOUND");
      return true;
    }
    if (method === "GET") {
      const afterSeq = Number(url.searchParams.get("after_seq") ?? 0);
      const limit = Number(url.searchParams.get("limit") ?? 200);
      const list = (state.messagesBySession.get(sessionId) ?? [])
        .filter((m) => m.seq > afterSeq)
        .slice(0, limit);
      sendJson(res, 200, list);
      return true;
    }
    if (method === "POST") {
      const body = await readJsonBody<PostMessageReq>(req);
      if (!body || typeof body.content !== "string" || body.content.trim().length === 0) {
        sendError(res, 400, "Message content is required", "VALIDATION_ERROR");
        return true;
      }
      const model = body.model || "claude-3-7-sonnet";
      const { message, run } = startSimulatedRun(session, body.content, model);
      sendJson(res, 200, {
        message_id: message.id,
        run_id: run.id,
        seq: message.seq,
      });
      return true;
    }
  }

  const runMatch = /^\/v1\/runs\/([^/]+)$/.exec(pathname);
  if (runMatch && method === "GET") {
    const runId = decodeURIComponent(runMatch[1] ?? "");
    const run = state.runs.get(runId);
    if (!run) {
      sendError(res, 404, "Run not found", "NOT_FOUND");
      return true;
    }
    sendJson(res, 200, run);
    return true;
  }

  const cancelRunMatch = /^\/v1\/runs\/([^/]+)\/cancel$/.exec(pathname);
  if (cancelRunMatch && method === "POST") {
    const runId = decodeURIComponent(cancelRunMatch[1] ?? "");
    const cancelled = cancelRunInternal(runId, "cancelled_by_user");
    if (!cancelled) {
      sendError(res, 404, "Run not found", "NOT_FOUND");
      return true;
    }
    sendJson(res, 200, cancelled);
    return true;
  }

  // Approvals
  if (pathname === "/v1/approvals" && method === "GET") {
    sendJson(res, 200, Array.from(state.approvals.values()));
    return true;
  }

  const approvalMatch = /^\/v1\/approvals\/([^/]+)$/.exec(pathname);
  if (approvalMatch && method === "GET") {
    const id = decodeURIComponent(approvalMatch[1] ?? "");
    const approval = state.approvals.get(id);
    if (!approval) {
      sendError(res, 404, "Approval not found", "NOT_FOUND");
      return true;
    }
    sendJson(res, 200, approval);
    return true;
  }

  const decideApprovalMatch = /^\/v1\/approvals\/([^/]+)\/decide$/.exec(pathname);
  if (decideApprovalMatch && method === "POST") {
    const id = decodeURIComponent(decideApprovalMatch[1] ?? "");
    const approval = state.approvals.get(id);
    if (!approval) {
      sendError(res, 404, "Approval not found", "NOT_FOUND");
      return true;
    }
    if (approval.state === "expired" || Date.parse(approval.expires_at) <= Date.now()) {
      sendError(res, 409, "Approval request has expired", "APPROVAL_EXPIRED");
      return true;
    }
    if (approval.state !== "pending") {
      sendError(res, 409, "Approval already resolved elsewhere", "ALREADY_RESOLVED");
      return true;
    }
    const body = await readJsonBody<DecideApprovalReq>(req);
    if (!body || typeof body.approve !== "boolean") {
      sendError(res, 400, "Invalid decision payload", "VALIDATION_ERROR");
      return true;
    }
    if (body.request_hash_hex && body.request_hash_hex !== approval.request_hash_hex) {
      sendError(res, 400, "Request hash mismatch", "HASH_MISMATCH");
      return true;
    }
    const updated: ApprovalView = {
      ...approval,
      state: body.approve ? "approved" : "denied",
      decision_scope: body.scope ?? (body.approve ? "once" : "deny"),
    };
    state.approvals.set(id, updated);
    sendJson(res, 200, updated);
    return true;
  }

  // Usage & Budgets
  if (pathname === "/v1/usage" && method === "GET") {
    sendJson(res, 200, state.usageRecords);
    return true;
  }
  if (pathname === "/v1/budgets" && method === "GET") {
    sendJson(res, 200, Array.from(state.budgets.values()));
    return true;
  }
  if (pathname === "/v1/budgets" && method === "POST") {
    const body = await readJsonBody<UpsertBudgetReq>(req);
    if (!body || typeof body.cap_micro_eur !== "number") {
      sendError(res, 400, "Invalid budget payload", "VALIDATION_ERROR");
      return true;
    }
    const id = body.id ?? randomUUID();
    const existing = state.budgets.get(id);
    const spent = existing?.spent_micro_eur ?? 21_600;
    const reserved = existing?.reserved_micro_eur ?? 0;
    const budget: LabelledBudgetView = {
      id,
      org_id: ORG_ID,
      scope: body.scope,
      scope_id: body.scope_id ?? ORG_ID,
      period: body.period,
      cap_micro_eur: body.cap_micro_eur,
      cap_figure_kind: "computed",
      spent_micro_eur: spent,
      spent_figure_kind: "provider_reported",
      reserved_micro_eur: reserved,
      remaining_micro_eur: Math.max(0, body.cap_micro_eur - spent - reserved),
      on_cap: body.on_cap,
    };
    state.budgets.set(id, budget);
    sendJson(res, 201, budget);
    return true;
  }
  if (pathname === "/v1/usage/limits" && method === "GET") {
    const totalCost = state.usageRecords.reduce((sum, item) => sum + (item.cost_micro_eur ?? 0), 0);
    const limits: UsageLimitsView = {
      budgets: Array.from(state.budgets.values()),
      usage_summary: {
        total_records: state.usageRecords.length,
        total_cost_micro_eur: totalCost,
        cost_figure_kind: "computed",
      },
      fallback_chain: state.fallbackChain,
    };
    sendJson(res, 200, limits);
    return true;
  }
  if (pathname === "/v1/usage/limits/fallback" && method === "PUT") {
    const body = await readJsonBody<StoredFallbackChain>(req);
    if (!body || !Array.isArray(body.chain)) {
      sendError(res, 400, "Invalid fallback chain", "VALIDATION_ERROR");
      return true;
    }
    state.fallbackChain = body;
    sendJson(res, 200, state.fallbackChain);
    return true;
  }

  // Vault Secrets (NEVER expose value!) & Erasure
  if (pathname === "/v1/secrets" && method === "GET") {
    sendJson(
      res,
      200,
      Array.from(state.secrets.values()).map((entry) => entry.metadata),
    );
    return true;
  }
  if (pathname === "/v1/secrets" && method === "POST") {
    const body = await readJsonBody<PutSecretReq>(req);
    if (!body || !body.handle || !body.value || !body.origin_pattern) {
      sendError(res, 400, "handle, value, and origin_pattern are required", "VALIDATION_ERROR");
      return true;
    }
    const id = randomUUID();
    const metadata: SecretMetadataRecord = {
      id,
      org_id: ORG_ID,
      handle: body.handle,
      kind: body.kind ?? "api_token",
      key_id: randomUUID(),
      origin_pattern: body.origin_pattern,
      created_at: nowIso(),
    };
    state.canaryValues.add(body.value);
    state.secrets.set(id, { metadata, sealedValue: body.value });
    sendJson(res, 201, metadata);
    return true;
  }

  const secretGrantPostMatch = /^\/v1\/secrets\/([^/]+)\/grants$/.exec(pathname);
  if (secretGrantPostMatch && method === "POST") {
    const secretId = decodeURIComponent(secretGrantPostMatch[1] ?? "");
    if (!state.secrets.has(secretId)) {
      sendError(res, 404, "Secret not found", "NOT_FOUND");
      return true;
    }
    const body = await readJsonBody<GrantSecretReq>(req);
    if (!body?.bot_id) {
      sendError(res, 400, "bot_id is required", "VALIDATION_ERROR");
      return true;
    }
    const grant: SecretGrantRecord = {
      id: randomUUID(),
      org_id: ORG_ID,
      secret_id: secretId,
      bot_id: body.bot_id,
      granted_by: auth.session.subject_id ?? USER_SUBJECT_ID,
      revoked_at: null,
      created_at: nowIso(),
      any_field: body.any_field ?? false,
    };
    state.secretGrants.set(grant.id, grant);
    sendJson(res, 201, grant);
    return true;
  }

  const secretGrantDeleteMatch = /^\/v1\/secrets\/([^/]+)\/grants\/([^/]+)$/.exec(pathname);
  if (secretGrantDeleteMatch && method === "DELETE") {
    const grantId = decodeURIComponent(secretGrantDeleteMatch[2] ?? "");
    if (!state.secretGrants.has(grantId)) {
      sendError(res, 404, "Secret grant not found", "NOT_FOUND");
      return true;
    }
    state.secretGrants.delete(grantId);
    sendNoContent(res, 204);
    return true;
  }

  if (pathname === "/v1/erasure" && method === "POST") {
    const body = await readJsonBody<RequestErasureBody>(req);
    const receipt: ErasureReceipt = {
      request_id: randomUUID(),
      subject_id: body?.subject_id ?? auth.session.subject_id ?? USER_SUBJECT_ID,
      tombstone_key: `tombstone-${randomUUID().slice(0, 8)}`,
      shredded_key_ids: Array.from(state.secrets.values()).map((s) => s.metadata.key_id),
      tombstoned_counts: [state.secrets.size, state.messagesBySession.size, 0],
      state: "shredded",
    };
    sendJson(res, 202, receipt);
    return true;
  }

  // Sandbox Control Leases
  const leaseMatch = /^\/v1\/sandboxes\/([^/]+)\/lease$/.exec(pathname);
  if (leaseMatch) {
    const sandboxId = decodeURIComponent(leaseMatch[1] ?? "");
    const subjectId = auth.session.subject_id ?? USER_SUBJECT_ID;

    if (method === "POST") {
      const existing = getActiveLease(sandboxId);
      if (existing && existing.holder_subject !== subjectId) {
        sendError(
          res,
          409,
          "Control lease is currently held by another controller",
          "LEASE_CONFLICT",
        );
        return true;
      }
      const body = await readJsonBody<AcquireLeaseReq>(req);
      const ttlSecs = body?.ttl_secs ?? 300;
      const lease: ControlLeaseRecord = {
        id: existing?.id ?? randomUUID(),
        org_id: ORG_ID,
        sandbox_id: sandboxId,
        holder_subject: subjectId,
        acquired_at: existing?.acquired_at ?? nowIso(),
        heartbeat_at: nowIso(),
        expires_at: nowIso(ttlSecs * 1000),
        released_at: null,
        release_reason: null,
      };
      state.leases.set(sandboxId, lease);
      emitLeaseStateEvent({
        lease_state: {
          sandbox_id: sandboxId,
          lease_id: lease.id,
          holder_subject: lease.holder_subject,
          expires_at: lease.expires_at,
        },
      });
      sendJson(res, 200, lease);
      return true;
    }

    if (method === "DELETE") {
      const existing = getActiveLease(sandboxId);
      if (!existing) {
        sendError(res, 404, "No active control lease", "NOT_FOUND");
        return true;
      }
      if (existing.holder_subject !== subjectId) {
        sendError(res, 403, "Control lease held by another subject", "FORBIDDEN");
        return true;
      }
      state.leases.set(sandboxId, {
        ...existing,
        released_at: nowIso(),
        release_reason: "released_by_holder",
      });
      emitLeaseStateEvent({
        lease_state: {
          sandbox_id: sandboxId,
          lease_id: null,
          holder_subject: null,
          expires_at: null,
        },
      });
      sendNoContent(res, 204);
      return true;
    }
  }

  // Routines
  if (pathname === "/v1/routines" && method === "GET") {
    sendJson(res, 200, Array.from(state.routines.values()));
    return true;
  }

  const deleteRoutineMatch = /^\/v1\/routines\/([^/]+)$/.exec(pathname);
  if (deleteRoutineMatch && method === "DELETE") {
    if (!state.routines.delete(deleteRoutineMatch[1] ?? "")) {
      sendError(res, 404, "Routine not found", "NOT_FOUND");
      return true;
    }
    sendNoContent(res, 204);
    return true;
  }

  const toggleRoutineMatch = /^\/v1\/routines\/([^/]+)\/toggle$/.exec(pathname);
  if (toggleRoutineMatch && method === "POST") {
    const id = decodeURIComponent(toggleRoutineMatch[1] ?? "");
    const routine = state.routines.get(id);
    if (!routine) {
      sendError(res, 404, "Routine not found", "NOT_FOUND");
      return true;
    }
    const body = await readJsonBody<ToggleRoutineReq>(req);
    const updated: RoutineView = {
      ...routine,
      enabled: body?.enabled ?? !routine.enabled,
      version: routine.version + 1,
    };
    state.routines.set(id, updated);
    sendJson(res, 200, updated);
    return true;
  }

  const triggerRoutineMatch = /^\/v1\/routines\/([^/]+)\/trigger$/.exec(pathname);
  if (triggerRoutineMatch && method === "POST") {
    const id = decodeURIComponent(triggerRoutineMatch[1] ?? "");
    const routine = state.routines.get(id);
    if (!routine) {
      sendError(res, 404, "Routine not found", "NOT_FOUND");
      return true;
    }
    const runId = randomUUID();
    const run: RoutineRunView = {
      id: runId,
      routine_id: id,
      run_id: runId,
      state: "running",
      due_at: nowIso(),
      started_at: nowIso(),
      finished_at: null,
      attempt: 1,
      error: null,
    };
    state.routineRuns.set(runId, run);
    state.routineReceipts.set(runId, {
      id: randomUUID(),
      org_id: ORG_ID,
      run_id: runId,
      entries_hash_hex: "aaaabbbbccccddddeeeeffff00001111",
      final_hash_hex: "11110000ffffeeeeddddccccbbbbaaaa",
      signature_hex: `${runId.replaceAll("-", "")}${runId.replaceAll("-", "")}`,
      key_id: "key-uggla-ed25519-01",
      algo: "ed25519",
      verified: true,
      body: { routine_id: id, trigger: "manual" },
      created_at: nowIso(),
    });
    sendJson(res, 200, run);
    return true;
  }

  const stopRoutineMatch = /^\/v1\/routines\/([^/]+)\/runs\/([^/]+)\/stop$/.exec(pathname);
  if (stopRoutineMatch && method === "POST") {
    const runId = decodeURIComponent(stopRoutineMatch[2] ?? "");
    const run = state.routineRuns.get(runId);
    if (!run) {
      sendError(res, 404, "Routine run not found", "NOT_FOUND");
      return true;
    }
    const stopped: RoutineRunView = {
      ...run,
      state: "stopped",
      finished_at: nowIso(),
    };
    state.routineRuns.set(runId, stopped);
    sendJson(res, 200, stopped);
    return true;
  }

  const listRoutineRunsMatch = /^\/v1\/routines\/([^/]+)\/runs$/.exec(pathname);
  if (listRoutineRunsMatch && method === "GET") {
    const id = decodeURIComponent(listRoutineRunsMatch[1] ?? "");
    if (!state.routines.has(id)) {
      sendError(res, 404, "Routine not found", "NOT_FOUND");
      return true;
    }
    const runs = Array.from(state.routineRuns.values()).filter((r) => r.routine_id === id);
    sendJson(res, 200, runs);
    return true;
  }

  const receiptMatch = /^\/v1\/routines\/runs\/([^/]+)\/receipt$/.exec(pathname);
  if (receiptMatch && method === "GET") {
    const runId = decodeURIComponent(receiptMatch[1] ?? "");
    const receipt = state.routineReceipts.get(runId);
    if (!receipt) {
      sendError(res, 404, "Receipt not found", "NOT_FOUND");
      return true;
    }
    sendJson(res, 200, receipt);
    return true;
  }

  // Connectors
  if (pathname === "/v1/connectors" && method === "GET") {
    sendJson(res, 200, Array.from(state.connectors.values()));
    return true;
  }

  const grantConnectorMatch = /^\/v1\/connectors\/([^/]+)\/grants$/.exec(pathname);
  if (grantConnectorMatch && method === "POST") {
    const connectorUuid = decodeURIComponent(grantConnectorMatch[1] ?? "");
    const connector = state.connectors.get(connectorUuid);
    if (!connector) {
      sendError(res, 404, "Connector not found", "NOT_FOUND");
      return true;
    }
    if (state.policyLock.lock.require_verified_marketplace && connector.trust !== "verified") {
      sendError(
        res,
        403,
        "Enterprise policy requires verified marketplace connectors",
        "POLICY_LOCKED",
      );
      return true;
    }
    const body = await readJsonBody<GrantConnectorReq>(req);
    if (!body?.bot_id) {
      sendError(res, 400, "bot_id is required", "VALIDATION_ERROR");
      return true;
    }
    const grant: ConnectorGrantView = {
      id: randomUUID(),
      org_id: ORG_ID,
      install_id: connector.id,
      bot_id: body.bot_id,
      tools_allowed: body.tools_allowed,
      granted_by: auth.session.subject_id ?? USER_SUBJECT_ID,
      revoked_at: null,
      created_at: nowIso(),
    };
    state.connectorGrants.set(grant.id, grant);
    sendJson(res, 201, grant);
    return true;
  }

  const revokeConnectorMatch = /^\/v1\/connectors\/([^/]+)\/grants\/([^/]+)$/.exec(pathname);
  if (revokeConnectorMatch && method === "DELETE") {
    const grantId = decodeURIComponent(revokeConnectorMatch[2] ?? "");
    if (!state.connectorGrants.has(grantId)) {
      sendError(res, 404, "Connector grant not found", "NOT_FOUND");
      return true;
    }
    state.connectorGrants.delete(grantId);
    sendNoContent(res, 204);
    return true;
  }

  // Harnesses (ACP selector)
  if (pathname === "/v1/settings/harnesses" && method === "GET") {
    // As a fresh local server reports them: Antigravity installed but signed out, and Claude
    // Code waiting for an API key (it never signs in with a Claude account here).
    sendJson(res, 200, {
      shared_server_mode: false,
      harnesses: [
        {
          id: "antigravity",
          name: "Antigravity",
          status: "unauthenticated",
          models: [],
          auth_hint: "Sign in to Antigravity to use it.",
          install_command: "curl -fsSL https://antigravity.google/install.sh | sh",
          api_key_env: "GEMINI_API_KEY",
          api_key_configured: false,
          can_sign_in: true,
        },
        {
          id: "claude-code",
          name: "Claude Code",
          status: "unauthenticated",
          models: [],
          auth_hint: "Claude Code runs here with an Anthropic API key only.",
          install_command:
            "npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp",
          api_key_env: "ANTHROPIC_API_KEY",
          api_key_configured: false,
          can_sign_in: false,
        },
      ],
    });
    return true;
  }
  if (pathname === "/v1/settings/harnesses/select" && method === "POST") {
    sendJson(res, 200, {
      shared_server_mode: false,
      active_id: "claude-code",
      harnesses: [
        {
          id: "antigravity",
          name: "Antigravity",
          status: "ready",
          models: [{ id: "gemini-pro", name: "Gemini Pro" }],
          install_command: "curl -fsSL https://antigravity.google/install.sh | sh",
          api_key_env: "GEMINI_API_KEY",
          api_key_configured: false,
          can_sign_in: true,
        },
        {
          id: "claude-code",
          name: "Claude Code",
          status: "in_use",
          models: [{ id: "claude-sonnet", name: "Claude Sonnet" }],
          install_command:
            "npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp",
          api_key_env: "ANTHROPIC_API_KEY",
          api_key_configured: false,
          can_sign_in: false,
        },
      ],
    });
    return true;
  }
  const harnessLoginMatch = /^\/v1\/settings\/harnesses\/([^/]+)\/login$/.exec(pathname);
  if (harnessLoginMatch && method === "POST") {
    sendJson(res, 200, {
      ok: true,
      id: harnessLoginMatch[1],
      message: "Signed in (Google AI Pro · Trial).",
    });
    return true;
  }
  const harnessPrewarmMatch = /^\/v1\/settings\/harnesses\/([^/]+)\/prewarm$/.exec(pathname);
  if (harnessPrewarmMatch && method === "POST") {
    sendJson(res, 200, {
      ok: true,
      id: harnessPrewarmMatch[1],
      session_id: "mock-acp-session",
    });
    return true;
  }

  // Policy Lock
  if (pathname === "/v1/policy/lock" && method === "GET") {
    sendJson(res, 200, state.policyLock);
    return true;
  }

  sendError(res, 404, `Unhandled API route: ${method} ${pathname}`, "NOT_FOUND");
  return true;
}

/** A plain one-colour PNG, so Live View has a real picture of a known size to fit and click on. */
function solidPng(width: number, height: number, rgb: readonly [number, number, number]): Buffer {
  const chunk = (type: string, data: Buffer): Buffer => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(body));
    return Buffer.concat([len, body, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // truecolour
  const row = Buffer.alloc(1 + width * 3);
  for (let x = 0; x < width; x += 1) {
    row[1 + x * 3] = rgb[0];
    row[2 + x * 3] = rgb[1];
    row[3 + x * 3] = rgb[2];
  }
  const raw = Buffer.concat(Array.from({ length: height }, () => row));
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

// The desktop at the guest's own shape (1280x800 scaled down 10x), and a browser page.
const DESKTOP_PNG = solidPng(128, 80, [32, 74, 135]);
const BROWSER_PAGE_PNG = solidPng(120, 90, [240, 240, 240]);

/** One binary Live View frame: "USF1", source, format (0 PNG), width, height, image. */
function sendScreenFrame(ws: WebSocket, source: "desktop" | "browser", png: Buffer): void {
  if (ws.readyState !== 1) {
    return;
  }
  const header = Buffer.alloc(10);
  header.write("USF1", 0, "ascii");
  header[4] = source === "desktop" ? 1 : 0;
  header[5] = 0;
  header.writeUInt16BE(png.readUInt32BE(16), 6);
  header.writeUInt16BE(png.readUInt32BE(20), 8);
  ws.send(Buffer.concat([header, png]));
}

/** What this viewer sees: like the real server, the desktop when one runs unless they chose. */
function sendCurrentScreen(client: SandboxWsClient): void {
  if (client.wanted !== "browser" && state.desktopRunning) {
    sendScreenFrame(client.ws, "desktop", DESKTOP_PNG);
  } else {
    sendScreenFrame(client.ws, "browser", BROWSER_PAGE_PNG);
  }
}

function sendStreamMessage(ws: WebSocket, msg: StreamServerMessage): void {
  if (ws.readyState === 1) {
    ws.send(JSON.stringify(msg));
  }
}

function rejectUpgrade(socket: Duplex, statusCode: number, reason: string): void {
  socket.write(`HTTP/1.1 ${String(statusCode)} ${reason}\r\nConnection: close\r\n\r\n`);
  socket.destroy();
}

async function startServer(): Promise<void> {
  const useViteDev = process.env["E2E_DEV"] === "1";
  let viteMiddleware:
    ((req: IncomingMessage, res: ServerResponse, next: () => void) => void) | null = null;

  if (useViteDev) {
    const { createServer: createViteServer } = await import("vite");
    const vite = await createViteServer({
      root: WEB_ROOT,
      server: { middlewareMode: true },
      appType: "spa",
    });
    viteMiddleware = vite.middlewares;
  }

  const wss = new WebSocketServer({ noServer: true });

  const server = http.createServer((req, res) => {
    const reqUrl = new URL(req.url ?? "/", `http://${HOST}:${String(DEFAULT_PORT)}`);
    void handleApiRequest(req, res, reqUrl, DEFAULT_PORT).then((handled) => {
      if (handled) {
        return;
      }
      if (viteMiddleware) {
        writeSecurityHeaders(res);
        viteMiddleware(req, res, () => {
          serveStaticDist(reqUrl.pathname, res);
        });
      } else {
        serveStaticDist(reqUrl.pathname, res);
      }
    });
  });

  server.on("upgrade", (req, socket, head) => {
    const reqUrl = new URL(req.url ?? "/", `http://${HOST}:${String(DEFAULT_PORT)}`);
    const origin = req.headers.origin;
    if (!isAllowedOrigin(origin, DEFAULT_PORT)) {
      rejectUpgrade(socket, 403, "Forbidden");
      return;
    }

    const sessionEntry = getSessionFromRequest(req);
    if (!sessionEntry || sessionEntry.expired) {
      rejectUpgrade(socket, 401, "Unauthorized");
      return;
    }

    const subjectId = sessionEntry.session.subject_id ?? USER_SUBJECT_ID;

    if (reqUrl.pathname === "/v1/ws") {
      wss.handleUpgrade(req, socket, head, (ws) => {
        const sub: WsClientSubscription = {
          ws,
          subjectId,
          sessions: new Set(),
        };
        wsClients.add(sub);

        ws.on("message", (data) => {
          let frame: WsClientFrame;
          try {
            const text =
              typeof data === "string"
                ? data
                : Buffer.isBuffer(data)
                  ? data.toString("utf8")
                  : Array.isArray(data)
                    ? Buffer.concat(data).toString("utf8")
                    : Buffer.from(data).toString("utf8");
            frame = JSON.parse(text) as WsClientFrame;
          } catch {
            return;
          }

          if (frame.type === "subscribe") {
            sub.sessions.add(frame.session_id);
            const replay = state.wsReplayBySession.get(frame.session_id) ?? [];
            for (const buffered of replay) {
              if (buffered.event_seq > frame.last_seq && ws.readyState === 1) {
                ws.send(JSON.stringify(buffered));
              }
            }
          } else if (frame.type === "cancel") {
            cancelRunInternal(frame.run_id, "cancelled_via_ws");
          } else if (frame.type === "message") {
            const session = state.chatSessions.get(frame.session_id);
            if (session) {
              startSimulatedRun(session, frame.content, "claude-3-7-sonnet");
            }
          }
        });

        ws.on("close", () => {
          wsClients.delete(sub);
        });
      });
      return;
    }

    const sandboxMatch = /^\/v1\/sandboxes\/([^/]+)\/(stream|terminal)$/.exec(reqUrl.pathname);
    if (sandboxMatch) {
      const sandboxId = decodeURIComponent(sandboxMatch[1] ?? "");
      const kind = sandboxMatch[2] as "stream" | "terminal";
      wss.handleUpgrade(req, socket, head, (ws) => {
        const client: SandboxWsClient = { ws, sandboxId, subjectId, kind, wanted: null };
        sandboxWsClients.add(client);

        if (kind === "stream") {
          sendCurrentScreen(client);
        } else {
          const welcome = Array.from(Buffer.from("uggla-sandbox$ ready\r\n", "utf8"));
          sendStreamMessage(ws, {
            type: "terminal_output",
            session_id: sandboxId,
            data: welcome,
          });
        }

        ws.on("message", (data) => {
          let msg: StreamClientMessage;
          try {
            const text =
              typeof data === "string"
                ? data
                : Buffer.isBuffer(data)
                  ? data.toString("utf8")
                  : Array.isArray(data)
                    ? Buffer.concat(data).toString("utf8")
                    : Buffer.from(data).toString("utf8");
            msg = JSON.parse(text) as StreamClientMessage;
          } catch {
            return;
          }

          if (msg.type === "ping") {
            sendStreamMessage(ws, { type: "pong" });
            return;
          }
          if (msg.type === "close") {
            ws.close(1000, "client_close");
            return;
          }
          // Choosing what to watch is not input: allowed without control.
          if (msg.type === "show_screen") {
            client.wanted = msg.source;
            state.recordedScreenChoices.push({ sandboxId, source: msg.source });
            sendCurrentScreen(client);
            return;
          }

          // Lease-gated input check: pointer, key, terminal_input require active lease held by this subject.
          const activeLease = getActiveLease(sandboxId);
          if (!activeLease || activeLease.holder_subject !== subjectId) {
            sendStreamMessage(ws, {
              type: "error",
              message: "Control lease required to send input",
            });
            return;
          }

          if (msg.type === "pointer") {
            state.recordedPointerEvents.push({
              sandboxId,
              x: msg.x,
              y: msg.y,
              button: msg.button,
            });
            sendCurrentScreen(client);
          } else if (msg.type === "key") {
            state.recordedKeyEvents.push({ sandboxId, key: msg.key, pressed: msg.pressed });
          } else if (msg.type === "terminal_input") {
            const decoded = Buffer.from(msg.data).toString("utf8");
            state.recordedTerminalInputs.push({
              sandboxId,
              subjectId,
              text: decoded,
            });
            const echoed = Array.from(
              Buffer.from(`${decoded}\r\nexecuted: ${decoded.trim()}\r\n`, "utf8"),
            );
            sendStreamMessage(ws, {
              type: "terminal_output",
              session_id: sandboxId,
              data: echoed,
            });
          }
        });

        ws.on("close", () => {
          sandboxWsClients.delete(client);
        });
      });
      return;
    }

    rejectUpgrade(socket, 404, "Not Found");
  });

  server.listen(DEFAULT_PORT, HOST, () => {
    console.log(
      `[e2e-server] listening on http://${HOST}:${String(DEFAULT_PORT)} (dev=${String(useViteDev)})`,
    );
  });

  const shutdown = (): void => {
    clearAllRunTimers();
    wss.close();
    server.close(() => {
      process.exit(0);
    });
  };
  process.on("SIGINT", shutdown);
  process.on("SIGTERM", shutdown);
}

void startServer();
