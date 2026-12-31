import type {
  AcquireLeaseReq,
  JobForecast,
  PauseState,
  RestartState,
  RunProgress,
  SearchHit,
  SessionMemory,
  TimelineEntry,
  ApprovalView,
  BackgroundTask,
  Artifact,
  ArtifactPreview,
  ArtifactVersion,
  ActiveHarness,
  HarnessesView,
  HarnessLoginResp,
  HarnessModelReq,
  FlightLevel,
  BotSkill,
  PublishedSkill,
  MemoryItem,
  PageSummary,
  SkillBundleReq,
  BotLearning,
  SkillProposal,
  SkillSummary,
  UpdateStatus,
  PageView,
  RunActivity,
  AllowSiteResult,
  BotEgressRuleRecord,
  LocalBrowserStatus,
  LocalPcGrant,
  LocalPcGrantMode,
  SurfaceName,
  ComputerStatus,
  ModelSettingsView,
  SaveModelReq,
  SaveModelBackupReq,
  SaveModelResult,
  UpsertEgressRuleReq,
  BotFileRecord,
  BotGroup,
  BotGroupReq,
  BotRecord,
  ConnectorGrantView,
  ConnectorListingView,
  ModelsView,
  OAuthStartReq,
  OAuthStartResp,
  ControlLeaseRecord,
  CreateBotReq,
  CreateSessionReq,
  DecideApprovalReq,
  DecideInterruptedReq,
  ErasureReceipt,
  GrantConnectorReq,
  GrantSecretReq,
  HealthResponse,
  HelpRequestRecord,
  InterruptedStepView,
  LabelledBudgetView,
  LocalLoginReq,
  LogoutResp,
  McpServerView,
  MessageView,
  OidcStartReq,
  OidcStartResp,
  PolicyLockState,
  PolicyRuleView,
  PostMessageReq,
  PostMessageResp,
  PutSecretReq,
  RequestErasureBody,
  ResolveHelpReq,
  RoutineReceiptView,
  RoutineOutputField,
  RoutineRunView,
  RoutineView,
  RunRecord,
  SecretGrantRecord,
  SecretMetadataRecord,
  SessionRecord,
  StoredFallbackChain,
  ToggleRoutineReq,
  UiSession,
  PasswordLoginReq,
  PasswordChangeReq,
  SetupOwnerReq,
  UpdateBotReq,
  UploadBotFileReq,
  UpsertBudgetReq,
  UsageLimitsView,
  UsageRecord,
} from "./types";

const SIGN_IN_PATHS = new Set([
  "/auth/session",
  "/auth/local/login",
  "/auth/password/login",
  "/auth/setup",
]);

/** How the earlier run must end for a chained routine to start. */
export type RoutineOutcome = "success" | "failure" | "always";

/** Body of POST /v1/routines (see CreateRoutineReq in crates/uggla-agent/src/automation/api.rs). */
export interface CreateRoutineReq {
  readonly bot_id: string;
  readonly name: string;
  readonly prompt: string;
  readonly trigger: (
    | { readonly kind: "cron"; readonly when?: string; readonly cron?: string }
    | { readonly kind: "webhook" }
    | { readonly kind: "event"; readonly connector: string }
    | {
        readonly kind: "after";
        readonly routines: readonly string[];
        readonly when?: RoutineOutcome;
        readonly join?: "any" | "all";
      }
  ) & {
    /** Runs that find nothing to report say nothing. */
    readonly quiet?: boolean;
    /** Fields handed to the routines after this one. */
    readonly output?: readonly RoutineOutputField[];
  };
  readonly tz?: string;
}

/** Answer of POST /v1/routines/schedule-preview. */
export interface SchedulePreview {
  readonly cron: string;
  readonly description: string;
  readonly tz: string;
  readonly next_runs: readonly string[];
}

export interface BotRole {
  job: string;
  owns: string;
  escalate_to: string;
}
export interface BotDigest {
  bot_id: string;
  since: string;
  conversations: string[];
  runs: number;
  runs_succeeded: number;
  runs_failed: number;
  tool_calls: number;
  cost_micro_eur: number;
  tasks: { title: string; status: string; waiting_on?: string | null }[];
  notifications: { title: string; at: string }[];
  text: string;
}
export interface RoutineWebhookInfo {
  path: string;
  secret: string;
}
export interface NotificationView {
  id: string;
  bot_id: string | null;
  bot_name: string;
  title: string;
  message: string;
  created_at: string;
  read: boolean;
  delivered: string[];
}
export interface ChannelSettings {
  slack_webhook_url?: string | null;
  email?: { host: string; port: number; from: string; to: string } | null;
}
export type ChatAppService = "telegram" | "slack" | "discord";
/** One chat app as the server knows it; never the token. */
export type ChatAppView =
  | { readonly service: ChatAppService; readonly connected: false }
  | {
      readonly service: ChatAppService;
      readonly connected: true;
      /** The bot's name on the service. */
      readonly account: string;
      readonly person: string | null;
      readonly api_url: string | null;
      readonly bot_id: string;
      readonly approvals: boolean;
      readonly notifications: boolean;
      readonly paired: boolean;
      /** To be sent to the bot from the owner's own account; null once paired or expired. */
      readonly code: string | null;
      readonly code_until: string | null;
      /** Something that was not the code arrived while waiting for it. */
      readonly missed?: boolean;
      readonly trouble: string | null;
    };
export interface SaveChatAppReq {
  readonly token?: string;
  readonly person?: string;
  readonly api_url?: string;
  readonly bot_id: string;
  readonly approvals: boolean;
  readonly notifications: boolean;
  readonly pair_again?: boolean;
}
export interface WorkItemView {
  id: string;
  bot_id: string;
  title: string;
  status: string;
  due?: string | null;
  waiting_on?: string | null;
  notes?: string | null;
  check_back_at?: string | null;
  created_at: string;
  updated_at: string;
}

export class ApiError extends Error {
  readonly status: number;
  readonly code: string | undefined;

  constructor(status: number, message: string, code?: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

export type FetchLike = (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;

export interface UgglaApiClientOptions {
  baseUrl?: string | undefined;
  fetchImpl?: FetchLike | undefined;
  csrfToken?: string | null | undefined;
  getCsrfToken?: (() => string | null | undefined) | undefined;
  onUnauthorized?: (() => void) | undefined;
}

export interface ListMessagesQuery {
  after_seq?: number | undefined;
  limit?: number | undefined;
}

const SAFE_METHODS = new Set(["GET", "HEAD"]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function encodeSegment(segment: string): string {
  const trimmed = segment.trim();
  if (trimmed.length === 0) {
    throw new ApiError(400, "Path parameter must not be empty", "INVALID_PARAM");
  }
  return encodeURIComponent(trimmed);
}

export class UgglaApiClient {
  private readonly baseUrl: string;
  private readonly fetchImpl: FetchLike;
  private csrfTokenValue: string | null;
  private readonly externalGetCsrfToken: (() => string | null | undefined) | undefined;
  private onUnauthorizedCallback: (() => void) | undefined;

  constructor(options: UgglaApiClientOptions = {}) {
    this.baseUrl = (options.baseUrl ?? "").replace(/\/+$/, "");
    this.fetchImpl =
      options.fetchImpl ??
      ((input: RequestInfo | URL, init?: RequestInit) => globalThis.fetch(input, init));
    this.csrfTokenValue = options.csrfToken ?? null;
    this.externalGetCsrfToken = options.getCsrfToken;
    this.onUnauthorizedCallback = options.onUnauthorized;
  }

  hasOnUnauthorized(): boolean {
    return this.onUnauthorizedCallback !== undefined;
  }

  setOnUnauthorized(callback: (() => void) | undefined): void {
    this.onUnauthorizedCallback = callback;
  }

  setCsrfToken(token: string | null): void {
    this.csrfTokenValue = token;
  }

  getCsrfToken(): string | null {
    const external = this.externalGetCsrfToken?.();
    if (typeof external === "string" && external.length > 0) {
      return external;
    }
    return this.csrfTokenValue;
  }

  private buildUrl(path: string, query?: Record<string, string | number | undefined>): string {
    const normalizedPath = path.startsWith("/") ? path : `/${path}`;
    const base = `${this.baseUrl}${normalizedPath}`;
    if (!query) {
      return base;
    }
    const params = new URLSearchParams();
    for (const [key, val] of Object.entries(query)) {
      if (val !== undefined) {
        params.set(key, String(val));
      }
    }
    const qs = params.toString();
    return qs.length > 0 ? `${base}?${qs}` : base;
  }

  private async executeRaw(
    method: "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE",
    path: string,
    options: {
      body?: unknown;
      query?: Record<string, string | number | undefined> | undefined;
    } = {},
  ): Promise<Response> {
    const url = this.buildUrl(path, options.query);
    const headers: Record<string, string> = {
      Accept: "application/json",
    };

    const isMutation = !SAFE_METHODS.has(method);
    if (isMutation) {
      headers["Content-Type"] = "application/json";
      const csrf = this.getCsrfToken();
      if (csrf !== null && csrf.length > 0) {
        headers["X-CSRF-Token"] = csrf;
      }
    } else if (options.body !== undefined) {
      headers["Content-Type"] = "application/json";
    }

    const init: RequestInit = {
      method,
      credentials: "include",
      headers,
    };

    if (options.body !== undefined && isMutation) {
      init.body = JSON.stringify(options.body);
    }

    let response: Response;
    try {
      response = await this.fetchImpl(url, init);
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Network request failed";
      throw new ApiError(0, msg, "NETWORK_ERROR");
    }

    if (!response.ok) {
      let message = response.statusText || `HTTP ${String(response.status)}`;
      let code: string | undefined;
      try {
        const rawText = await response.text();
        if (rawText.trim().length > 0) {
          const parsed: unknown = JSON.parse(rawText);
          if (isRecord(parsed)) {
            if (typeof parsed["error"] === "string" && parsed["error"].length > 0) {
              message = parsed["error"];
            }
            if (typeof parsed["code"] === "string" && parsed["code"].length > 0) {
              code = parsed["code"];
            }
          }
        }
      } catch {
        // Fail closed with HTTP status message when error payload is non-JSON.
      }
      const normalizedPath = path.startsWith("/") ? path : `/${path}`;
      // A wrong password or token on a sign-in route is not an expired session.
      if (response.status === 401 && !SIGN_IN_PATHS.has(normalizedPath)) {
        this.onUnauthorizedCallback?.();
      }
      throw new ApiError(response.status, message, code);
    }

    return response;
  }

  private async request<TResponse>(
    method: "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE",
    path: string,
    options: {
      body?: unknown;
      query?: Record<string, string | number | undefined> | undefined;
    } = {},
  ): Promise<TResponse> {
    const response = await this.executeRaw(method, path, options);

    if (response.status === 204) {
      throw new ApiError(
        response.status,
        "Unexpected 204 No Content for JSON endpoint",
        "INVALID_JSON",
      );
    }

    let rawBody: string;
    try {
      rawBody = await response.text();
    } catch {
      throw new ApiError(response.status, "Failed to read response body", "INVALID_BODY");
    }

    if (rawBody.trim().length === 0) {
      throw new ApiError(
        response.status,
        "Expected JSON response body but received empty payload",
        "INVALID_JSON",
      );
    }

    try {
      return JSON.parse(rawBody) as TResponse;
    } catch {
      throw new ApiError(response.status, "Malformed JSON response from server", "INVALID_JSON");
    }
  }

  private async requestNoContent(
    method: "POST" | "PUT" | "DELETE",
    path: string,
    options: {
      body?: unknown;
      query?: Record<string, string | number | undefined> | undefined;
    } = {},
  ): Promise<void> {
    await this.executeRaw(method, path, options);
  }

  // --- Health ---

  getHealth(): Promise<HealthResponse> {
    return this.request<HealthResponse>("GET", "/healthz");
  }

  // --- BFF Auth ---

  async getSession(): Promise<UiSession> {
    const session = await this.request<UiSession>("GET", "/auth/session");
    if (session.authenticated && session.csrf_token) {
      this.setCsrfToken(session.csrf_token);
    } else if (!session.authenticated) {
      this.setCsrfToken(null);
    }
    return session;
  }

  startOidc(req: OidcStartReq = {}): Promise<OidcStartResp> {
    return this.request<OidcStartResp>("POST", "/auth/oidc/start", {
      body: req,
    });
  }

  async localLogin(req: LocalLoginReq): Promise<UiSession> {
    const session = await this.request<UiSession>("POST", "/auth/local/login", {
      body: req,
    });
    if (session.csrf_token) {
      this.setCsrfToken(session.csrf_token);
    }
    return session;
  }

  async passwordLogin(req: PasswordLoginReq): Promise<UiSession> {
    const session = await this.request<UiSession>("POST", "/auth/password/login", {
      body: req,
    });
    if (session.csrf_token) {
      this.setCsrfToken(session.csrf_token);
    }
    return session;
  }

  /** Creates the owner's account on a fresh install, then signs in. */
  async setupOwner(req: SetupOwnerReq): Promise<UiSession> {
    const session = await this.request<UiSession>("POST", "/auth/setup", {
      body: req,
    });
    if (session.csrf_token) {
      this.setCsrfToken(session.csrf_token);
    }
    return session;
  }

  async changePassword(req: PasswordChangeReq): Promise<UiSession> {
    const session = await this.request<UiSession>("POST", "/auth/password/change", {
      body: req,
    });
    if (session.csrf_token) {
      this.setCsrfToken(session.csrf_token);
    }
    return session;
  }

  async logout(): Promise<LogoutResp> {
    const res = await this.request<LogoutResp>("POST", "/auth/logout", {
      body: {},
    });
    this.setCsrfToken(null);
    return res;
  }

  // --- Bots & Sessions ---

  listBots(): Promise<BotRecord[]> {
    return this.request<BotRecord[]>("GET", "/v1/bots");
  }

  createBot(req: CreateBotReq): Promise<BotRecord> {
    return this.request<BotRecord>("POST", "/v1/bots", { body: req });
  }

  listGroups(): Promise<BotGroup[]> {
    return this.request<BotGroup[]>("GET", "/v1/groups");
  }

  createGroup(req: BotGroupReq): Promise<BotGroup> {
    return this.request<BotGroup>("POST", "/v1/groups", { body: req });
  }

  deleteGroup(groupId: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/groups/${encodeSegment(groupId)}`);
  }

  async getBot(botId: string): Promise<BotRecord> {
    return this.request<BotRecord>("GET", `/v1/bots/${encodeSegment(botId)}`);
  }

  updateBot(botId: string, req: UpdateBotReq): Promise<BotRecord> {
    return this.request<BotRecord>("PATCH", `/v1/bots/${encodeSegment(botId)}`, { body: req });
  }

  deleteBot(botId: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/bots/${encodeSegment(botId)}`);
  }

  deleteSession(sessionId: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/sessions/${encodeSegment(sessionId)}`);
  }

  listBotSessions(botId: string): Promise<SessionRecord[]> {
    return this.request<SessionRecord[]>("GET", `/v1/bots/${encodeSegment(botId)}/sessions`);
  }

  createBotSession(botId: string, req: CreateSessionReq = {}): Promise<SessionRecord> {
    return this.request<SessionRecord>("POST", `/v1/bots/${encodeSegment(botId)}/sessions`, {
      body: req,
    });
  }

  // --- Messages & Runs ---

  listMessages(sessionId: string, query?: ListMessagesQuery): Promise<MessageView[]> {
    return this.request<MessageView[]>(
      "GET",
      `/v1/sessions/${encodeSegment(sessionId)}/messages`,
      query
        ? {
            query: {
              after_seq: query.after_seq,
              limit: query.limit,
            },
          }
        : {},
    );
  }

  postMessage(sessionId: string, req: PostMessageReq): Promise<PostMessageResp> {
    return this.request<PostMessageResp>(
      "POST",
      `/v1/sessions/${encodeSegment(sessionId)}/messages`,
      { body: req },
    );
  }

  listPages(): Promise<PageSummary[]> {
    return this.request<PageSummary[]>("GET", "/v1/pages");
  }

  getPage(id: string): Promise<PageView> {
    return this.request<PageView>("GET", `/v1/pages/${encodeSegment(id)}`);
  }

  deletePage(id: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/pages/${encodeSegment(id)}`);
  }

  listArtifacts(botId: string): Promise<Artifact[]> {
    return this.request<Artifact[]>("GET", `/v1/bots/${encodeSegment(botId)}/artifacts`);
  }

  previewArtifact(botId: string, path: string): Promise<ArtifactPreview> {
    return this.request<ArtifactPreview>(
      "GET",
      `/v1/bots/${encodeSegment(botId)}/artifacts/preview`,
      { query: { path } },
    );
  }

  /** A link that downloads the file with the signed-in session; the server sends it as an
   *  attachment, never as a page. */
  artifactDownloadUrl(botId: string, path: string): string {
    return this.buildUrl(`/v1/bots/${encodeSegment(botId)}/artifacts/file`, { path });
  }

  artifactHistory(botId: string, path: string): Promise<ArtifactVersion[]> {
    return this.request<ArtifactVersion[]>(
      "GET",
      `/v1/bots/${encodeSegment(botId)}/artifacts/history`,
      { query: { path } },
    );
  }

  restoreArtifactVersion(botId: string, versionId: string): Promise<void> {
    return this.requestNoContent(
      "POST",
      `/v1/bots/${encodeSegment(botId)}/undo/${encodeSegment(versionId)}`,
    );
  }

  getUpdates(): Promise<UpdateStatus> {
    return this.request<UpdateStatus>("GET", "/v1/updates");
  }

  listMemories(botId: string): Promise<MemoryItem[]> {
    return this.request<MemoryItem[]>("GET", `/v1/bots/${encodeSegment(botId)}/memories`);
  }

  addMemory(botId: string, content: string): Promise<MemoryItem> {
    return this.request<MemoryItem>("POST", `/v1/bots/${encodeSegment(botId)}/memories`, {
      body: { content },
    });
  }

  editMemory(id: string, content: string): Promise<MemoryItem> {
    return this.request<MemoryItem>("PATCH", `/v1/memories/${encodeSegment(id)}`, {
      body: { content },
    });
  }

  deleteMemory(id: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/memories/${encodeSegment(id)}`);
  }

  approveMemory(id: string): Promise<MemoryItem> {
    return this.request<MemoryItem>("POST", `/v1/memories/${encodeSegment(id)}/promote`, {
      body: {},
    });
  }

  listSkills(): Promise<SkillSummary[]> {
    return this.request<SkillSummary[]>("GET", "/v1/skills");
  }

  /** Saves a skill to the library. A name that exists already gets a new version. */
  publishSkill(bundle: SkillBundleReq): Promise<PublishedSkill> {
    return this.request<PublishedSkill>("POST", "/v1/skills", { body: bundle });
  }

  listBotSkills(botId: string): Promise<BotSkill[]> {
    return this.request<BotSkill[]>("GET", `/v1/bots/${encodeSegment(botId)}/skills`);
  }

  allowBotSkill(botId: string, skillId: string, versionId: string): Promise<void> {
    return this.requestNoContent("POST", `/v1/bots/${encodeSegment(botId)}/skills`, {
      body: { skill_id: skillId, version_id: versionId },
    });
  }

  revokeBotSkill(botId: string, skillId: string): Promise<void> {
    return this.requestNoContent(
      "DELETE",
      `/v1/bots/${encodeSegment(botId)}/skills/${encodeSegment(skillId)}`,
    );
  }

  getBotLearning(botId: string): Promise<BotLearning> {
    return this.request<BotLearning>("GET", `/v1/bots/${encodeSegment(botId)}/learning`);
  }

  setBotLearning(botId: string, on: boolean): Promise<BotLearning> {
    return this.request<BotLearning>("PUT", `/v1/bots/${encodeSegment(botId)}/learning`, {
      body: { on },
    });
  }

  listSkillProposals(): Promise<SkillProposal[]> {
    return this.request<SkillProposal[]>("GET", "/v1/proposals");
  }

  decideSkillProposal(id: string, approve: boolean): Promise<void> {
    return this.requestNoContent("POST", `/v1/proposals/${encodeSegment(id)}/decide`, {
      body: { approve },
    });
  }

  listSessionTasks(sessionId: string): Promise<BackgroundTask[]> {
    return this.request<BackgroundTask[]>("GET", `/v1/sessions/${encodeSegment(sessionId)}/tasks`);
  }

  listSessionRuns(sessionId: string): Promise<RunActivity[]> {
    return this.request<RunActivity[]>("GET", `/v1/sessions/${encodeSegment(sessionId)}/runs`);
  }

  getRunActivity(runId: string): Promise<RunActivity> {
    return this.request<RunActivity>("GET", `/v1/runs/${encodeSegment(runId)}/activity`);
  }

  getRun(runId: string): Promise<RunRecord> {
    return this.request<RunRecord>("GET", `/v1/runs/${encodeSegment(runId)}`);
  }

  cancelRun(runId: string): Promise<RunRecord> {
    return this.request<RunRecord>("POST", `/v1/runs/${encodeSegment(runId)}/cancel`, { body: {} });
  }

  // --- Long-running work (017) ---

  pauseRun(runId: string): Promise<PauseState> {
    return this.request<PauseState>("POST", `/v1/runs/${encodeSegment(runId)}/pause`, { body: {} });
  }

  resumeRun(runId: string): Promise<PauseState> {
    return this.request<PauseState>("POST", `/v1/runs/${encodeSegment(runId)}/resume`, {
      body: {},
    });
  }

  restartRun(runId: string): Promise<RestartState> {
    return this.request<RestartState>("POST", `/v1/runs/${encodeSegment(runId)}/restart`, {
      body: {},
    });
  }

  getInterruptedStep(runId: string): Promise<InterruptedStepView> {
    return this.request<InterruptedStepView>("GET", `/v1/runs/${encodeSegment(runId)}/interrupted`);
  }

  decideInterruptedStep(runId: string, req: DecideInterruptedReq): Promise<void> {
    return this.requestNoContent("POST", `/v1/runs/${encodeSegment(runId)}/interrupted`, {
      body: req,
    });
  }

  getRunProgress(runId: string): Promise<RunProgress> {
    return this.request<RunProgress>("GET", `/v1/runs/${encodeSegment(runId)}/progress`);
  }

  getBotForecast(botId: string): Promise<JobForecast> {
    return this.request<JobForecast>("GET", `/v1/bots/${encodeSegment(botId)}/forecast`);
  }

  getSessionMemory(sessionId: string): Promise<SessionMemory> {
    return this.request<SessionMemory>("GET", `/v1/sessions/${encodeSegment(sessionId)}/memory`);
  }

  putSessionSummary(sessionId: string, text: string): Promise<void> {
    return this.requestNoContent("PUT", `/v1/sessions/${encodeSegment(sessionId)}/summary`, {
      body: { text },
    });
  }

  putSessionNotes(sessionId: string, text: string): Promise<void> {
    return this.requestNoContent("PUT", `/v1/sessions/${encodeSegment(sessionId)}/notes`, {
      body: { text },
    });
  }

  branchSession(sessionId: string, upToSeq?: number): Promise<SessionRecord> {
    return this.request<SessionRecord>("POST", `/v1/sessions/${encodeSegment(sessionId)}/branch`, {
      body: upToSeq === undefined ? {} : { up_to_seq: upToSeq },
    });
  }

  handoverSession(sessionId: string, botId: string): Promise<SessionRecord> {
    return this.request<SessionRecord>(
      "POST",
      `/v1/sessions/${encodeSegment(sessionId)}/handover`,
      { body: { bot_id: botId } },
    );
  }

  async exportSession(sessionId: string): Promise<string> {
    const response = await this.executeRaw(
      "GET",
      `/v1/sessions/${encodeSegment(sessionId)}/export`,
    );
    return response.text();
  }

  getSessionTimeline(sessionId: string): Promise<TimelineEntry[]> {
    return this.request<TimelineEntry[]>(
      "GET",
      `/v1/sessions/${encodeSegment(sessionId)}/timeline`,
    );
  }

  searchMessages(q: string, botId?: string): Promise<SearchHit[]> {
    return this.request<SearchHit[]>("GET", "/v1/search", {
      query: { q, bot_id: botId },
    });
  }

  // --- Approvals ---

  listApprovals(): Promise<ApprovalView[]> {
    return this.request<ApprovalView[]>("GET", "/v1/approvals");
  }

  /** What approving would do to one of the person's own files, as a diff; null when none. */
  getApprovalPreview(approvalId: string): Promise<{ preview: string | null }> {
    return this.request<{ preview: string | null }>(
      "GET",
      `/v1/approvals/${encodeSegment(approvalId)}/preview`,
    );
  }

  getApproval(approvalId: string): Promise<ApprovalView> {
    return this.request<ApprovalView>("GET", `/v1/approvals/${encodeSegment(approvalId)}`);
  }

  decideApproval(approvalId: string, req: DecideApprovalReq): Promise<ApprovalView> {
    return this.request<ApprovalView>("POST", `/v1/approvals/${encodeSegment(approvalId)}/decide`, {
      body: req,
    });
  }

  // --- Usage & Budgets ---

  listUsage(): Promise<UsageRecord[]> {
    return this.request<UsageRecord[]>("GET", "/v1/usage");
  }

  listBudgets(): Promise<LabelledBudgetView[]> {
    return this.request<LabelledBudgetView[]>("GET", "/v1/budgets");
  }

  upsertBudget(req: UpsertBudgetReq): Promise<LabelledBudgetView> {
    return this.request<LabelledBudgetView>("POST", "/v1/budgets", {
      body: req,
    });
  }

  getUsageLimits(): Promise<UsageLimitsView> {
    return this.request<UsageLimitsView>("GET", "/v1/usage/limits");
  }

  setUsageFallback(chain: StoredFallbackChain): Promise<StoredFallbackChain> {
    return this.request<StoredFallbackChain>("PUT", "/v1/usage/limits/fallback", { body: chain });
  }

  // --- Vault Secrets (metadata only on read) & Erasure ---

  listSecrets(): Promise<SecretMetadataRecord[]> {
    return this.request<SecretMetadataRecord[]>("GET", "/v1/secrets");
  }

  putSecret(req: PutSecretReq): Promise<SecretMetadataRecord> {
    return this.request<SecretMetadataRecord>("POST", "/v1/secrets", {
      body: req,
    });
  }

  grantSecret(secretId: string, req: GrantSecretReq): Promise<SecretGrantRecord> {
    return this.request<SecretGrantRecord>(
      "POST",
      `/v1/secrets/${encodeSegment(secretId)}/grants`,
      { body: req },
    );
  }

  revokeSecretGrant(secretId: string, grantId: string): Promise<void> {
    return this.requestNoContent(
      "DELETE",
      `/v1/secrets/${encodeSegment(secretId)}/grants/${encodeSegment(grantId)}`,
    );
  }

  requestErasure(req: RequestErasureBody = {}): Promise<ErasureReceipt> {
    return this.request<ErasureReceipt>("POST", "/v1/erasure", { body: req });
  }

  // --- Sandbox Control Leases ---

  acquireLease(sandboxId: string, req: AcquireLeaseReq = {}): Promise<ControlLeaseRecord> {
    return this.request<ControlLeaseRecord>(
      "POST",
      `/v1/sandboxes/${encodeSegment(sandboxId)}/lease`,
      { body: req },
    );
  }

  releaseLease(sandboxId: string, leaseId?: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/sandboxes/${encodeSegment(sandboxId)}/lease`, {
      query: leaseId !== undefined ? { lease_id: leaseId } : undefined,
    });
  }

  // --- Routines (006 contract) ---

  listRoutines(): Promise<RoutineView[]> {
    return this.request<RoutineView[]>("GET", "/v1/routines");
  }

  deleteRoutine(routineId: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/routines/${encodeSegment(routineId)}`);
  }

  toggleRoutine(routineId: string, req: ToggleRoutineReq): Promise<RoutineView> {
    return this.request<RoutineView>("POST", `/v1/routines/${encodeSegment(routineId)}/toggle`, {
      body: req,
    });
  }

  listChatApps(): Promise<readonly ChatAppView[]> {
    return this.request<readonly ChatAppView[]>("GET", "/v1/settings/chat-apps");
  }

  saveChatApp(service: ChatAppService, req: SaveChatAppReq): Promise<ChatAppView> {
    return this.request<ChatAppView>("PUT", "/v1/settings/chat-apps/" + service, { body: req });
  }

  removeChatApp(service: ChatAppService): Promise<void> {
    return this.requestNoContent("DELETE", "/v1/settings/chat-apps/" + service);
  }

  /** Creates a routine. A cron trigger may carry a plain-English "when" the server turns into cron. */
  createRoutine(req: CreateRoutineReq): Promise<RoutineView> {
    return this.request<RoutineView>("POST", "/v1/routines", { body: req });
  }

  /** Where this client sends requests; the page's own origin when no base URL is set. */
  apiOrigin(): string {
    return this.baseUrl || window.location.origin;
  }

  getRoutineWebhook(routineId: string): Promise<RoutineWebhookInfo> {
    return this.request<RoutineWebhookInfo>(
      "GET",
      "/v1/routines/" + encodeURIComponent(routineId) + "/webhook",
    );
  }

  getBotRole(botId: string): Promise<BotRole> {
    return this.request<BotRole>("GET", "/v1/bots/" + encodeURIComponent(botId) + "/role");
  }

  putBotRole(botId: string, role: BotRole): Promise<BotRole> {
    return this.request<BotRole>("PUT", "/v1/bots/" + encodeURIComponent(botId) + "/role", {
      body: role,
    });
  }

  getBotDigest(botId: string, hours = 24): Promise<BotDigest> {
    return this.request<BotDigest>(
      "GET",
      "/v1/bots/" + encodeURIComponent(botId) + "/digest?hours=" + String(hours),
    );
  }

  sendBotDigest(botId: string, hours = 24): Promise<{ delivered: string[] }> {
    return this.request<{ delivered: string[] }>(
      "POST",
      "/v1/bots/" + encodeURIComponent(botId) + "/digest/send?hours=" + String(hours),
      { body: {} },
    );
  }

  oauthDefaults(): Promise<Record<string, boolean>> {
    return this.request<Record<string, boolean>>("GET", "/v1/oauth/defaults");
  }

  listNotifications(): Promise<NotificationView[]> {
    return this.request<NotificationView[]>("GET", "/v1/notifications");
  }

  markNotificationRead(id: string): Promise<unknown> {
    return this.request<unknown>("POST", "/v1/notifications/" + encodeURIComponent(id) + "/read");
  }

  testNotification(): Promise<{ id: string; delivered: string[] }> {
    return this.request<{ id: string; delivered: string[] }>("POST", "/v1/notifications/test", {
      body: {},
    });
  }

  getChannels(): Promise<ChannelSettings> {
    return this.request<ChannelSettings>("GET", "/v1/settings/channels");
  }

  putChannels(settings: ChannelSettings): Promise<ChannelSettings> {
    return this.request<ChannelSettings>("PUT", "/v1/settings/channels", { body: settings });
  }

  listWorkItems(): Promise<WorkItemView[]> {
    return this.request<WorkItemView[]>("GET", "/v1/work-items");
  }

  updateWorkItem(id: string, patch: Record<string, string>): Promise<WorkItemView> {
    return this.request<WorkItemView>("PATCH", "/v1/work-items/" + encodeURIComponent(id), {
      body: patch,
    });
  }

  allowSite(botId: string, host: string): Promise<AllowSiteResult> {
    return this.request("POST", "/v1/bots/" + encodeURIComponent(botId) + "/egress/allow", {
      body: { host },
    });
  }

  /** How a schedule sentence was understood, and its next three runs, before saving. */
  previewRoutineSchedule(when: string, tz: string): Promise<SchedulePreview> {
    return this.request<SchedulePreview>("POST", "/v1/routines/schedule-preview", {
      body: { when, tz },
    });
  }

  triggerRoutine(routineId: string): Promise<RoutineRunView> {
    return this.request<RoutineRunView>(
      "POST",
      `/v1/routines/${encodeSegment(routineId)}/trigger`,
      { body: {} },
    );
  }

  stopRoutineRun(routineId: string, runId: string): Promise<RoutineRunView> {
    return this.request<RoutineRunView>(
      "POST",
      `/v1/routines/${encodeSegment(routineId)}/runs/${encodeSegment(runId)}/stop`,
      { body: {} },
    );
  }

  listRoutineRuns(routineId: string): Promise<RoutineRunView[]> {
    return this.request<RoutineRunView[]>("GET", `/v1/routines/${encodeSegment(routineId)}/runs`);
  }

  getRoutineReceipt(runId: string): Promise<RoutineReceiptView> {
    return this.request<RoutineReceiptView>(
      "GET",
      `/v1/routines/runs/${encodeSegment(runId)}/receipt`,
    );
  }

  undoWrite(botId: string, undoId: string): Promise<void> {
    return this.requestNoContent(
      "POST",
      `/v1/bots/${encodeSegment(botId)}/undo/${encodeSegment(undoId)}`,
    );
  }

  listModels(refresh = false): Promise<ModelsView> {
    return this.request<ModelsView>("GET", refresh ? "/v1/models?refresh=true" : "/v1/models");
  }

  // --- Connectors (005 contract) ---

  listConnectors(): Promise<ConnectorListingView[]> {
    return this.request<ConnectorListingView[]>("GET", "/v1/connectors");
  }

  installConnector(listingId: string): Promise<{ id: string }> {
    return this.request<{ id: string }>(
      "POST",
      `/v1/connectors/${encodeSegment(listingId)}/install`,
    );
  }

  addMcpServer(req: { name: string; url: string; token?: string }): Promise<McpServerView> {
    return this.request<McpServerView>("POST", "/v1/mcp-servers", { body: req });
  }

  refreshMcpServer(installId: string): Promise<McpServerView> {
    return this.request<McpServerView>(
      "POST",
      `/v1/mcp-servers/${encodeSegment(installId)}/refresh`,
      { body: {} },
    );
  }

  removeConnector(installId: string): Promise<unknown> {
    return this.request<unknown>("POST", `/v1/connectors/${encodeSegment(installId)}/revoke`, {
      body: {},
    });
  }

  startConnectorOAuth(connectorId: string, req: OAuthStartReq): Promise<OAuthStartResp> {
    return this.request<OAuthStartResp>(
      "POST",
      `/v1/connectors/${encodeSegment(connectorId)}/oauth/start`,
      { body: req },
    );
  }

  grantConnector(connectorId: string, req: GrantConnectorReq): Promise<ConnectorGrantView> {
    return this.request<ConnectorGrantView>(
      "POST",
      `/v1/connectors/${encodeSegment(connectorId)}/grants`,
      { body: req },
    );
  }

  revokeConnectorGrant(connectorId: string, grantId: string): Promise<void> {
    return this.requestNoContent(
      "DELETE",
      `/v1/connectors/${encodeSegment(connectorId)}/grants/${encodeSegment(grantId)}`,
    );
  }

  // --- Enterprise Policy Lock (007/core contract) ---

  /** The standing rules that apply now, such as what "always approve" allowed. */
  listPolicyRules(): Promise<PolicyRuleView[]> {
    return this.request<PolicyRuleView[]>("GET", "/v1/policy/rules");
  }

  deletePolicyRule(ruleId: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/policy/rules/${encodeSegment(ruleId)}`);
  }

  getPolicyLock(): Promise<PolicyLockState> {
    return this.request<PolicyLockState>("GET", "/v1/policy/lock");
  }

  // --- Bot Computer (013 contract) ---

  listRunHelp(runId: string): Promise<HelpRequestRecord[]> {
    return this.request<HelpRequestRecord[]>("GET", `/v1/runs/${encodeSegment(runId)}/help`);
  }

  resolveRunHelp(runId: string, req: ResolveHelpReq = {}): Promise<HelpRequestRecord> {
    return this.request<HelpRequestRecord>(
      "POST",
      `/v1/runs/${encodeSegment(runId)}/help/resolve`,
      { body: req },
    );
  }

  listBotFiles(botId: string): Promise<BotFileRecord[]> {
    return this.request<BotFileRecord[]>("GET", `/v1/bots/${encodeSegment(botId)}/files`);
  }

  uploadBotFile(botId: string, req: UploadBotFileReq): Promise<BotFileRecord> {
    return this.request<BotFileRecord>("POST", `/v1/bots/${encodeSegment(botId)}/files`, {
      body: req,
    });
  }

  clearBotProfile(botId: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/bots/${encodeSegment(botId)}/profile`);
  }

  listBotEgressRules(botId: string): Promise<BotEgressRuleRecord[]> {
    return this.request<BotEgressRuleRecord[]>("GET", `/v1/bots/${encodeSegment(botId)}/egress`);
  }

  getModelSettings(): Promise<ModelSettingsView> {
    return this.request<ModelSettingsView>("GET", "/v1/settings/model");
  }

  saveModelSettings(req: SaveModelReq): Promise<SaveModelResult> {
    return this.request<SaveModelResult>("PUT", "/v1/settings/model", { body: req });
  }

  clearModelSettings(): Promise<ModelSettingsView> {
    return this.request<ModelSettingsView>("DELETE", "/v1/settings/model");
  }

  addModelKey(apiKey: string): Promise<SaveModelResult> {
    return this.request<SaveModelResult>("POST", "/v1/settings/model/keys", {
      body: { api_key: apiKey },
    });
  }

  removeModelKey(id: string): Promise<ModelSettingsView> {
    return this.request<ModelSettingsView>(
      "DELETE",
      `/v1/settings/model/keys/${encodeURIComponent(id)}`,
    );
  }

  saveModelBackup(req: SaveModelBackupReq): Promise<SaveModelResult> {
    return this.request<SaveModelResult>("PUT", "/v1/settings/model/backup", { body: req });
  }

  clearModelBackup(): Promise<ModelSettingsView> {
    return this.request<ModelSettingsView>("DELETE", "/v1/settings/model/backup");
  }

  /** `backup` is about the backup provider instead of the one in use. */
  acceptResidencyWaiver(backup = false): Promise<ModelSettingsView> {
    return this.request<ModelSettingsView>(
      "PUT",
      `/v1/settings/model/residency-waiver${backup ? "?backup=true" : ""}`,
    );
  }

  withdrawResidencyWaiver(backup = false): Promise<ModelSettingsView> {
    return this.request<ModelSettingsView>(
      "DELETE",
      `/v1/settings/model/residency-waiver${backup ? "?backup=true" : ""}`,
    );
  }

  getComputer(botId: string): Promise<ComputerStatus> {
    return this.request<ComputerStatus>("GET", `/v1/bots/${encodeSegment(botId)}/computer`);
  }

  wakeComputer(botId: string): Promise<ComputerStatus> {
    return this.request<ComputerStatus>("POST", `/v1/bots/${encodeSegment(botId)}/computer`, {
      body: {},
    });
  }

  getLocalBrowser(botId: string): Promise<LocalBrowserStatus> {
    return this.request<LocalBrowserStatus>(
      "GET",
      `/v1/bots/${encodeSegment(botId)}/local-browser`,
    );
  }

  enableLocalBrowser(botId: string, ttlMinutes?: number): Promise<LocalBrowserStatus> {
    return this.request<LocalBrowserStatus>(
      "POST",
      `/v1/bots/${encodeSegment(botId)}/local-browser`,
      { body: ttlMinutes === undefined ? {} : { ttl_minutes: ttlMinutes } },
    );
  }

  /** Raises the bot's browser window. `shown` is false until the window has opened. */
  focusLocalBrowser(botId: string): Promise<{ shown: boolean }> {
    return this.request<{ shown: boolean }>(
      "POST",
      `/v1/bots/${encodeSegment(botId)}/local-browser/focus`,
      { body: {} },
    );
  }

  revokeLocalBrowser(botId: string): Promise<void> {
    return this.requestNoContent("DELETE", `/v1/bots/${encodeSegment(botId)}/local-browser`);
  }

  /** Turns a surface on or off for the whole install; refused when policy locks it. */
  setSurface(surface: SurfaceName, enabled: boolean): Promise<void> {
    return this.request<unknown>("POST", "/v1/surfaces/enable", {
      body: { surface, enabled },
    }).then(() => undefined);
  }

  listLocalPcRoots(botId: string): Promise<LocalPcGrant[]> {
    return this.request<LocalPcGrant[]>("GET", `/v1/bots/${encodeSegment(botId)}/local-pc/roots`);
  }

  grantLocalPcRoot(botId: string, rootPath: string, mode: LocalPcGrantMode): Promise<LocalPcGrant> {
    return this.request<LocalPcGrant>("POST", `/v1/bots/${encodeSegment(botId)}/local-pc/roots`, {
      body: { root_path: rootPath, mode },
    });
  }

  revokeLocalPcRoot(botId: string, grantId: string): Promise<void> {
    return this.requestNoContent(
      "DELETE",
      `/v1/bots/${encodeSegment(botId)}/local-pc/roots/${encodeSegment(grantId)}`,
    );
  }

  upsertBotEgressRule(botId: string, req: UpsertEgressRuleReq): Promise<BotEgressRuleRecord> {
    return this.request<BotEgressRuleRecord>("PUT", `/v1/bots/${encodeSegment(botId)}/egress`, {
      body: req,
    });
  }

  deleteBotEgressRule(botId: string, suffix: string): Promise<void> {
    return this.requestNoContent(
      "DELETE",
      `/v1/bots/${encodeSegment(botId)}/egress/${encodeSegment(suffix)}`,
    );
  }

  listHarnesses(): Promise<HarnessesView> {
    return this.request<HarnessesView>("GET", "/v1/settings/harnesses");
  }

  selectHarness(id: string): Promise<HarnessesView> {
    return this.request<HarnessesView>("POST", "/v1/settings/harnesses/select", {
      body: { id },
    });
  }

  getActiveHarness(): Promise<ActiveHarness> {
    return this.request<ActiveHarness>("GET", "/v1/settings/harnesses/active");
  }

  clearActiveHarness(): Promise<ActiveHarness> {
    return this.request<ActiveHarness>("DELETE", "/v1/settings/harnesses/active");
  }

  loginHarness(id: string): Promise<HarnessLoginResp> {
    return this.request<HarnessLoginResp>(
      "POST",
      `/v1/settings/harnesses/${encodeSegment(id)}/login`,
      { body: {} },
    );
  }

  getBotFlight(botId: string): Promise<FlightLevel> {
    return this.request<FlightLevel>("GET", `/v1/bots/${encodeSegment(botId)}/flight`);
  }

  setBotFlight(botId: string, level: FlightLevel["level"]): Promise<FlightLevel> {
    return this.request<FlightLevel>("PUT", `/v1/bots/${encodeSegment(botId)}/flight`, {
      body: { level },
    });
  }

  /** The model and effort it answers with; one left out goes back to the harness's own. */
  chooseHarnessModel(id: string, choice: HarnessModelReq): Promise<HarnessesView> {
    return this.request<HarnessesView>("PUT", `/v1/settings/harnesses/${encodeSegment(id)}/model`, {
      body: choice,
    });
  }

  prewarmHarness(
    id: string,
    conversationId = "",
  ): Promise<{ readonly ok: boolean; readonly id: string; readonly session_id: string }> {
    return this.request("POST", `/v1/settings/harnesses/${encodeSegment(id)}/prewarm`, {
      body: { conversation_id: conversationId },
    });
  }
}

export function createApiClient(options?: UgglaApiClientOptions): UgglaApiClient {
  return new UgglaApiClient(options);
}
