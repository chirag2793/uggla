import type { RunState, UsageSummary, WsServerFrame } from "./types";

export interface ToolCallEntry {
  readonly callId: string;
  readonly runId: string;
  readonly tool: string;
  readonly argsRedacted: string;
  readonly summaryRedacted: string | null;
  readonly tainted: boolean;
  readonly status: "pending" | "completed";
}

/** The order in which a run said and did things. */
export type RunSegment =
  | { readonly kind: "note"; readonly text: string }
  | { readonly kind: "tool"; readonly callId: string };

export interface RunStreamState {
  readonly runId: string;
  readonly sessionId: string;
  readonly text: string;
  readonly state: RunState;
  readonly reason: string | null;
  /** The model that answered, when the one asked could not. */
  readonly answeredBy: string | null;
  readonly tainted: boolean;
  readonly toolCalls: Readonly<Record<string, ToolCallEntry>>;
  readonly toolCallOrder: readonly string[];
  readonly segments: readonly RunSegment[];
  readonly usage: UsageSummary | null;
  readonly error: string | null;
}

export interface SandboxLeaseState {
  readonly sandboxId: string;
  readonly leaseId: string | null;
  readonly holderSubject: string | null;
  readonly expiresAt: string | null;
}

export interface SessionErrorEntry {
  readonly runId: string;
  readonly message: string;
  readonly eventSeq: number;
}

export interface SessionEventState {
  readonly sessionId: string;
  readonly lastSeq: number;
  readonly runs: Readonly<Record<string, RunStreamState>>;
  readonly runOrder: readonly string[];
  readonly leases: Readonly<Record<string, SandboxLeaseState>>;
  readonly errors: readonly SessionErrorEntry[];
}

export interface AgentEventStoreState {
  readonly sessions: Readonly<Record<string, SessionEventState>>;
}

const NIL_UUID = "00000000-0000-0000-0000-000000000000";

export function createInitialAgentEventState(): AgentEventStoreState {
  return { sessions: {} };
}

function createEmptySessionState(sessionId: string): SessionEventState {
  return {
    sessionId,
    lastSeq: 0,
    runs: {},
    runOrder: [],
    leases: {},
    errors: [],
  };
}

/** How the server marks, in a running run's reason, that another model took over. */
const ANSWERED_BY = "answered_by: ";

/** Who is answering after this change: another model, or (null) the usual one. */
function answeredByAfter(
  change: { readonly state: string; readonly reason: string | null },
  before: string | null,
): string | null {
  if (change.reason?.startsWith(ANSWERED_BY)) {
    return change.reason.slice(ANSWERED_BY.length);
  }
  // Running with nothing to explain: the usual model is (back) at work.
  return change.state === "running" && change.reason === null ? null : before;
}

function createEmptyRunState(sessionId: string, runId: string): RunStreamState {
  return {
    runId,
    sessionId,
    text: "",
    state: "running",
    reason: null,
    answeredBy: null,
    tainted: false,
    toolCalls: {},
    toolCallOrder: [],
    segments: [],
    usage: null,
    error: null,
  };
}

function appendText(segments: readonly RunSegment[], text: string): readonly RunSegment[] {
  const last = segments.at(-1);
  return last?.kind === "note"
    ? [...segments.slice(0, -1), { kind: "note", text: `${last.text}${text}` }]
    : [...segments, { kind: "note", text }];
}

function appendTool(segments: readonly RunSegment[], callId: string): readonly RunSegment[] {
  return segments.some((s) => s.kind === "tool" && s.callId === callId)
    ? segments
    : [...segments, { kind: "tool", callId }];
}

function withUpdatedRun(
  session: SessionEventState,
  eventSeq: number,
  runId: string,
  updater: (run: RunStreamState) => RunStreamState,
): SessionEventState {
  const existing = session.runs[runId] ?? createEmptyRunState(session.sessionId, runId);
  const updated = updater(existing);
  const runOrder = session.runOrder.includes(runId)
    ? session.runOrder
    : [...session.runOrder, runId];

  return {
    ...session,
    lastSeq: eventSeq,
    runOrder,
    runs: {
      ...session.runs,
      [runId]: updated,
    },
  };
}

export function reduceAgentEvent(
  state: AgentEventStoreState,
  frame: WsServerFrame,
): AgentEventStoreState {
  const session = state.sessions[frame.session_id] ?? createEmptySessionState(frame.session_id);

  // Idempotent guard: ignore duplicate or out-of-order frames with event_seq <= lastSeq.
  if (frame.event_seq <= session.lastSeq) {
    return state;
  }

  let nextSession: SessionEventState;

  if ("delta" in frame) {
    nextSession = withUpdatedRun(session, frame.event_seq, frame.delta.run_id, (run) => ({
      ...run,
      text: `${run.text}${frame.delta.text}`,
      segments: appendText(run.segments, frame.delta.text),
    }));
  } else if ("tool_call" in frame) {
    const call = frame.tool_call;
    nextSession = withUpdatedRun(session, frame.event_seq, call.run_id, (run) => {
      const existing = run.toolCalls[call.call_id];
      const entry: ToolCallEntry = {
        callId: call.call_id,
        runId: call.run_id,
        tool: call.tool,
        argsRedacted: call.args_redacted,
        summaryRedacted: existing?.summaryRedacted ?? null,
        tainted: existing?.tainted ?? false,
        status: existing?.status ?? "pending",
      };
      const toolCallOrder = run.toolCallOrder.includes(call.call_id)
        ? run.toolCallOrder
        : [...run.toolCallOrder, call.call_id];
      return {
        ...run,
        segments: appendTool(run.segments, call.call_id),
        toolCallOrder,
        toolCalls: {
          ...run.toolCalls,
          [call.call_id]: entry,
        },
      };
    });
  } else if ("tool_result" in frame) {
    const res = frame.tool_result;
    nextSession = withUpdatedRun(session, frame.event_seq, res.run_id, (run) => {
      const existing = run.toolCalls[res.call_id];
      const tainted = (existing?.tainted ?? false) || res.tainted;
      const entry: ToolCallEntry = {
        callId: res.call_id,
        runId: res.run_id,
        tool: res.tool,
        argsRedacted: existing?.argsRedacted ?? "",
        summaryRedacted: res.summary_redacted,
        tainted,
        status: "completed",
      };
      const toolCallOrder = run.toolCallOrder.includes(res.call_id)
        ? run.toolCallOrder
        : [...run.toolCallOrder, res.call_id];
      return {
        ...run,
        tainted: run.tainted || tainted,
        segments: appendTool(run.segments, res.call_id),
        toolCallOrder,
        toolCalls: {
          ...run.toolCalls,
          [res.call_id]: entry,
        },
      };
    });
  } else if ("run_state" in frame) {
    const rs = frame.run_state;
    nextSession = withUpdatedRun(session, frame.event_seq, rs.run_id, (run) => ({
      ...run,
      state: rs.state,
      reason: rs.reason,
      answeredBy: answeredByAfter(rs, run.answeredBy),
    }));
  } else if ("lease_state" in frame) {
    const ls = frame.lease_state;
    nextSession = {
      ...session,
      lastSeq: frame.event_seq,
      leases: {
        ...session.leases,
        [ls.sandbox_id]: {
          sandboxId: ls.sandbox_id,
          leaseId: ls.lease_id,
          holderSubject: ls.holder_subject,
          expiresAt: ls.expires_at,
        },
      },
    };
  } else if ("usage" in frame) {
    const u = frame.usage;
    nextSession = withUpdatedRun(session, frame.event_seq, u.run_id, (run) => ({
      ...run,
      usage: u.summary,
    }));
  } else {
    const err = frame.error;
    const baseSession: SessionEventState = {
      ...session,
      lastSeq: frame.event_seq,
      errors: [
        ...session.errors,
        {
          runId: err.run_id,
          message: err.message,
          eventSeq: frame.event_seq,
        },
      ],
    };
    if (err.run_id.length > 0 && err.run_id !== NIL_UUID) {
      nextSession = withUpdatedRun(baseSession, frame.event_seq, err.run_id, (run) => ({
        ...run,
        error: err.message,
      }));
    } else {
      nextSession = baseSession;
    }
  }

  return {
    ...state,
    sessions: {
      ...state.sessions,
      [frame.session_id]: nextSession,
    },
  };
}

export function selectActiveLease(
  state: AgentEventStoreState,
  sessionId: string,
  sandboxId: string,
): SandboxLeaseState | null {
  const lease = state.sessions[sessionId]?.leases[sandboxId];
  if (!lease || lease.leaseId === null) {
    return null;
  }
  return lease;
}

export function selectRunStream(
  state: AgentEventStoreState,
  sessionId: string,
  runId: string,
): RunStreamState | null {
  return state.sessions[sessionId]?.runs[runId] ?? null;
}

export function selectToolCalls(
  state: AgentEventStoreState,
  sessionId: string,
  runId: string,
): readonly ToolCallEntry[] {
  const run = selectRunStream(state, sessionId, runId);
  if (!run) {
    return [];
  }
  const entries: ToolCallEntry[] = [];
  for (const callId of run.toolCallOrder) {
    const entry = run.toolCalls[callId];
    if (entry !== undefined) {
      entries.push(entry);
    }
  }
  return entries;
}
