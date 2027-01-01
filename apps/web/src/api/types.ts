import type { components } from "./generated/schema";

type Schemas = components["schemas"];

export type Edition = Schemas["Edition"];
export type HealthResponse = Schemas["HealthResponse"];
export type ApiErrorBody = Schemas["ApiErrorBody"];

export type UiSession = Schemas["UiSession"];
export type OidcStartReq = Schemas["OidcStartReq"];
export type OidcStartResp = Schemas["OidcStartResp"];
export type LocalLoginReq = Schemas["LocalLoginReq"];
export type PasswordLoginReq = Schemas["PasswordLoginReq"];
export type SetupOwnerReq = Schemas["SetupOwnerReq"];
export type PasswordChangeReq = Schemas["PasswordChangeReq"];
export type LogoutResp = Schemas["LogoutResp"];

export type BotState = Schemas["BotState"];
export type BotRecord = Schemas["BotRecord"];
export type CreateBotReq = Schemas["CreateBotReq"];
export type UpdateBotReq = Schemas["UpdateBotReq"];

export type SessionRecord = Schemas["SessionRecord"];
export type CreateSessionReq = Schemas["CreateSessionReq"];

export type MessageRole = Schemas["MessageRole"];
export type MessageView = Schemas["MessageView"];
export type PostMessageReq = Schemas["PostMessageReq"];
export type PostMessageResp = Schemas["PostMessageResp"];

export type RunState = Schemas["RunState"];
export type RunRecord = Schemas["RunRecord"];
export type ActivityStep = Schemas["ActivityStep"];
export type RunActivity = Schemas["RunActivity"];
export type BackgroundTask = Schemas["BackgroundTask"];
export type JobOutput = Schemas["JobOutput"];
export type PauseState = Schemas["PauseState"];
export type RestartState = Schemas["RestartState"];
export type RunProgress = Schemas["RunProgress"];
export type BudgetUse = Schemas["BudgetUse"];
export type JobForecast = Schemas["JobForecast"];
export type SessionMemory = Schemas["SessionMemory"];
export type SearchHit = Schemas["SearchHit"];
export type TimelineEntry = Schemas["TimelineEntry"];
export type PageSummary = Schemas["PageSummary"];
export type PageView = Schemas["PageView"];

export type ApprovalView = Schemas["ApprovalView"];
export type DecideApprovalReq = Schemas["DecideApprovalReq"];

export type FigureKind = Schemas["FigureKind"];
export type ProviderKind = Schemas["ProviderKind"];
export type TokenUsage = Schemas["TokenUsage"];
export type LabelledFigure = Schemas["LabelledFigure"];
export type UsageSummary = Schemas["UsageSummary"];
export type UsageRecord = Schemas["UsageRecord"];
export type LabelledBudgetView = Schemas["LabelledBudgetView"];
export type UpsertBudgetReq = Schemas["UpsertBudgetReq"];
export type StoredFallbackEntry = Schemas["StoredFallbackEntry"];
export type StoredFallbackChain = Schemas["StoredFallbackChain"];
export type UsageSummaryTotals = Schemas["UsageSummaryTotals"];
export type UsageLimitsView = Schemas["UsageLimitsView"];

/** Metadata-only projection of a Vault secret. Never exposes a plaintext or encrypted value. */
export type SecretMetadataRecord = Schemas["SecretMetadataRecord"];
export type PutSecretReq = Schemas["PutSecretReq"];
export type SecretGrantRecord = Schemas["SecretGrantRecord"];
export type GrantSecretReq = Schemas["GrantSecretReq"];

export type RequestErasureBody = Schemas["RequestErasureBody"];
export type ErasureReceipt = Schemas["ErasureReceipt"];

export type ControlLeaseRecord = Schemas["ControlLeaseRecord"];
export type AcquireLeaseReq = Schemas["AcquireLeaseReq"];

export type RoutineTriggerKind = Schemas["RoutineTriggerKind"];
export type RoutineView = Schemas["RoutineView"];
export type ToggleRoutineReq = Schemas["ToggleRoutineReq"];
export type RoutineRunState = Schemas["RoutineRunState"];
export type RoutineOutputField = Schemas["RoutineOutputField"];
export type RoutineRunView = Schemas["RoutineRunView"];
export type RoutineReceiptView = Schemas["RoutineReceiptView"];

export type ConnectorTrust = Schemas["ConnectorTrust"];
export type ConnectorInstallState = Schemas["ConnectorInstallState"];
export type ConnectorReviewStatus = Schemas["ConnectorReviewStatus"];
export type ConnectorListingView = Schemas["ConnectorListingView"];

/** An MCP server added by URL, as returned by `/v1/mcp-servers`. */
export interface McpServerView {
  readonly install_id: string;
  readonly connector_id: string;
  readonly tools: readonly { name: string; description: string; read_only: boolean }[];
  /** Tools added or changed by a refresh. */
  readonly changed: readonly string[];
}
export type ModelsView = Schemas["ModelsView"];
export type ModelInfo = Schemas["ModelInfo"];
export type OAuthStartReq = Schemas["OAuthStartReq"];
export type OAuthStartResp = Schemas["OAuthStartResp"];
export type GrantConnectorReq = Schemas["GrantConnectorReq"];
export type ConnectorGrantView = Schemas["ConnectorGrantView"];

export type EnterprisePolicyLock = Schemas["EnterprisePolicyLock"];
export type LocalSurfaceSettings = Schemas["LocalSurfaceSettings"];
export type PolicyLockState = Schemas["PolicyLockState"];
export type PolicyRuleView = Schemas["PolicyRuleView"];

/** Mirrors `crates/uggla-agent/src/ws.rs::WsClientFrame`. */
export type WsClientFrame =
  | { type: "subscribe"; session_id: string; last_seq: number }
  | { type: "message"; session_id: string; content: string }
  | { type: "cancel"; run_id: string }
  | { type: "lease.acquire"; sandbox_id: string }
  | { type: "lease.release"; sandbox_id: string; lease_id: string }
  | { type: "input"; sandbox_id: string; payload: Record<string, unknown> };

export interface AgentEventDeltaPayload {
  run_id: string;
  text: string;
}

export interface AgentEventToolCallPayload {
  run_id: string;
  call_id: string;
  tool: string;
  args_redacted: string;
}

export interface AgentEventToolResultPayload {
  run_id: string;
  call_id: string;
  tool: string;
  summary_redacted: string;
  tainted: boolean;
}

export interface AgentEventRunStatePayload {
  run_id: string;
  state: RunState;
  reason: string | null;
}

export interface AgentEventLeaseStatePayload {
  sandbox_id: string;
  lease_id: string | null;
  holder_subject: string | null;
  expires_at: string | null;
}

export interface AgentEventUsagePayload {
  run_id: string;
  summary: UsageSummary;
}

export interface AgentEventErrorPayload {
  run_id: string;
  message: string;
}

/**
 * Mirrors `crates/uggla-runtime/src/context.rs::AgentEvent`
 * (externally tagged serde enum with `snake_case` variant keys).
 */
export type AgentEvent =
  | { delta: AgentEventDeltaPayload }
  | { tool_call: AgentEventToolCallPayload }
  | { tool_result: AgentEventToolResultPayload }
  | { run_state: AgentEventRunStatePayload }
  | { lease_state: AgentEventLeaseStatePayload }
  | { usage: AgentEventUsagePayload }
  | { error: AgentEventErrorPayload };

/** Mirrors `crates/uggla-agent/src/ws.rs::WsServerFrame` (`#[serde(flatten)]` on `event`). */
export type WsServerFrame = {
  event_seq: number;
  session_id: string;
} & AgentEvent;

/** Mirrors `crates/uggla-sandbox/src/stream.rs::StreamClientMessage`. */
export type StreamClientMessage =
  | { type: "ping" }
  | { type: "pointer"; x: number; y: number; button: number }
  | { type: "key"; key: string; pressed: boolean }
  | { type: "scroll"; dx: number; dy: number }
  | { type: "terminal_input"; session_id: string; data: number[] }
  /** Which screen to watch; `null` lets the server pick. Not input: view-only may send it. */
  | { type: "show_screen"; source: "browser" | "desktop" | null }
  | { type: "close" };

/**
 * Mirrors `crates/uggla-sandbox/src/stream.rs::StreamServerMessage`. Screen frames are not JSON:
 * they arrive as binary messages (see `features/liveview/screenFrame.ts`).
 */
export type StreamServerMessage =
  | { type: "pong" }
  | { type: "status_line"; text: string }
  | { type: "terminal_output"; session_id: string; data: number[] }
  | { type: "error"; message: string };

export interface HelpRequestRecord {
  readonly id: string;
  readonly org_id: string;
  readonly run_id: string;
  readonly bot_id: string;
  readonly reason: string;
  readonly state: string;
  readonly resolved_at?: string | null;
  readonly created_at: string;
}

/** The call a run was making when it was cut off. */
export interface InterruptedStepView {
  readonly step_no: number;
  readonly tool: string;
  /** JSON text with secrets and personal data masked. */
  readonly arguments: string;
  readonly started_at: string;
}

export type InterruptedChoice = "again" | "skip";

export interface DecideInterruptedReq {
  readonly step_no: number;
  readonly choice: InterruptedChoice;
}

export interface ResolveHelpReq {
  readonly help_request_id?: string;
  readonly accept?: boolean;
}

export interface BotFileRecord {
  readonly id: string;
  readonly org_id: string;
  readonly bot_id: string;
  readonly run_id?: string | null;
  readonly name: string;
  readonly size_bytes: number;
  readonly digest: number[];
  readonly direction: "from_user" | "from_bot" | "FromUser" | "FromBot";
  readonly tainted: boolean;
  readonly created_at: string;
}

export interface UploadBotFileReq {
  readonly filename: string;
  readonly content_base64: string;
  readonly run_id?: string;
}

export type BotEgressRuleRecord = Schemas["BotEgressRuleRecord"];
export type UpsertEgressRuleReq = Schemas["UpsertEgressRuleReq"];
export type AllowSiteResult = Schemas["AllowSiteResult"];

export type ModelSettingsView = Schemas["ModelSettingsView"];
export type SaveModelReq = Schemas["SaveModelReq"];
export type SaveModelResult = Schemas["SaveModelResult"];
export type ModelKeyView = Schemas["ModelKeyView"];
export type SaveModelBackupReq = Schemas["SaveModelBackupReq"];
export type ComputerStatus = Schemas["ComputerStatus"];

export type HarnessStatus = "not_installed" | "unauthenticated" | "ready" | "in_use" | "error";

export interface HarnessModel {
  readonly id: string;
  readonly name?: string;
}

export interface HarnessInfo {
  readonly id: string;
  readonly name: string;
  readonly status: HarnessStatus;
  readonly models: readonly HarnessModel[];
  /** The model and reasoning effort chosen here; without one, the harness's own. */
  readonly model?: string;
  readonly effort?: string;
  /** The reasoning efforts it offers. Absent, like the next one, on an older server. */
  readonly efforts?: readonly string[];
  readonly can_choose_model?: boolean;
  readonly error?: string;
  readonly auth_hint?: string;
  readonly install_command: string;
  readonly api_key_env: string;
  readonly api_key_configured: boolean;
  /** False when Uggla never starts this harness's sign-in (Claude Code: API key only). */
  readonly can_sign_in: boolean;
  /** The plan the harness reported at the last sign-in, such as "Google AI Pro". */
  readonly account?: string;
  /** What the person types in their own terminal to sign in, where Uggla has no part in it. */
  readonly sign_in_command?: string;
  /** How this computer shuts the program in; "none" means it does not. */
  readonly confinement?: "bubblewrap" | "seatbelt" | "own" | "none";
}

export interface HarnessesView {
  readonly shared_server_mode: boolean;
  readonly active_id?: string;
  readonly harnesses: readonly HarnessInfo[];
}

export type HarnessModelReq = Schemas["HarnessModelReq"];

/** How much a bot's coding agent does without asking. */
export type FlightLevel = Schemas["FlightLevel"];

/** Which harness answers chat in place of Uggla's own model, if any. */
export interface ActiveHarness {
  readonly active_id?: string;
  readonly name?: string;
}

export interface HarnessLoginResp {
  readonly ok: boolean;
  readonly id: string;
  readonly message?: string;
  /** Where the person finishes the sign-in; it is not done yet. */
  readonly url?: string;
  /** The code to type there. */
  readonly code?: string;
}

/** A folder on the person's own computer shared with one bot (spec 011). */
export type LocalPcGrantMode = "read" | "read_write";

export interface LocalPcGrant {
  readonly id: string;
  readonly bot_id: string;
  /** The folder as the server resolved it: the real path, never a link. */
  readonly canonical_root: string;
  readonly mode: LocalPcGrantMode;
  readonly revoked_at: string | null;
  readonly created_at: string;
}

/** Switches the person turns on for the whole install (spec 011). */
export type SurfaceName = "local_pc" | "cloud_stt";

export interface LocalBrowserStatus {
  readonly available: boolean;
  readonly active: boolean;
  readonly expires_at: string | null;
  readonly browser: string | null;
}

/** What a bot remembers. `pending` memories came from untrusted content and wait for approval. */
export type MemoryStatus = "active" | "pending" | "superseded" | "deleted";
export interface MemoryItem {
  readonly id: string;
  readonly bot_id: string;
  readonly content: string;
  readonly status: MemoryStatus;
  readonly tainted_source: boolean;
  readonly source_run: string | null;
  readonly created_at: string;
}

export interface SkillVersionSummary {
  readonly id: string;
  readonly version: number;
  readonly digest_hex: string;
  readonly created_at: string;
}
export interface SkillSummary {
  readonly id: string;
  readonly name: string;
  readonly versions: readonly SkillVersionSummary[];
}
/** What a new skill is written as: a name, what it is for, and the steps to follow. */
export interface SkillBundleReq {
  readonly manifest: {
    readonly name: string;
    readonly version_label: string;
    readonly description: string;
    readonly declared_permissions: Record<string, never>;
  };
  readonly instructions: string;
}
/** The version a new skill was saved as. */
export interface PublishedSkill {
  readonly skill_id: string;
  readonly version_id: string;
  readonly version: number;
  readonly digest_hex: string;
}
/** A skill a bot may use, pinned to one version. */
export interface BotSkill {
  readonly skill_id: string;
  readonly name: string | null;
  readonly version_id: string;
}
/** A skill the bot learned from being shown a task, waiting for a person to approve it. */
export interface SkillProposal {
  readonly id: string;
  readonly kind: string;
  readonly bot_id: string;
  readonly tainted: boolean;
  readonly state: string;
  readonly created_at: string;
  readonly bundle: {
    readonly manifest?: { readonly name?: string; readonly description?: string };
    readonly instructions?: string;
  } | null;
  /** Set when the bot suggested it itself: what it changes, and why. */
  readonly change?: SkillChange | null;
}

export interface SkillChange {
  /** The version it was written against; null for a new skill. */
  readonly base_version: number | null;
  readonly dropped_percent: number;
  readonly removed: readonly string[];
  readonly added: readonly string[];
  readonly why: string | null;
}

/** Whether a bot may suggest memories and skills, and what the last look back came to. */
export interface BotLearning {
  readonly on: boolean;
  readonly last: {
    readonly at: string;
    readonly facts: number;
    readonly skill: string | null;
    readonly refused: string | null;
  } | null;
}

/** Whether a newer release exists. The server only informs; it never installs. */
export interface UpdateStatus {
  readonly enabled: boolean;
  readonly current: string;
  readonly available: boolean;
  readonly latest: string | null;
  readonly notes: string | null;
  readonly url: string | null;
  readonly check_failed: boolean;
}

export type ArtifactKind =
  | "document"
  | "spreadsheet"
  | "presentation"
  | "pdf"
  | "image"
  | "markdown"
  | "text"
  | "code"
  | "archive"
  | "other";
/** A file a bot produced in its workspace. */
export interface Artifact {
  readonly path: string;
  readonly name: string;
  readonly kind: ArtifactKind;
  readonly size: number;
  readonly modified_at: string;
  readonly previewable: boolean;
}
export interface ArtifactPreview {
  readonly path: string;
  readonly text: string;
  readonly truncated: boolean;
}
/** An earlier version of a file that can be restored. */
export interface ArtifactVersion {
  readonly id: string;
  readonly saved_at: string;
  readonly existed: boolean;
  readonly size: number;
}

/** Several bots working together; the conversation is a chat with the first, the lead. */
export interface BotGroup {
  readonly id: string;
  readonly name: string;
  readonly lead: string;
  readonly members: readonly string[];
  readonly session_id: string;
  readonly created_at: string;
}

export interface BotGroupReq {
  readonly name: string;
  /** Bot ids; the first leads. */
  readonly members: readonly string[];
}
