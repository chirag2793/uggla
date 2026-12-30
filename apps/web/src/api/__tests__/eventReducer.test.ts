import { describe, expect, it } from "vitest";
import {
  createInitialAgentEventState,
  reduceAgentEvent,
  selectActiveLease,
  selectRunStream,
  selectToolCalls,
} from "../eventReducer";
import type { WsServerFrame } from "../types";

const SESSION_A = "11111111-1111-1111-1111-111111111111";
const SESSION_B = "22222222-2222-2222-2222-222222222222";
const RUN_1 = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const RUN_2 = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const SANDBOX_1 = "cccccccc-cccc-cccc-cccc-cccccccccccc";
const LEASE_1 = "dddddddd-dddd-dddd-dddd-dddddddddddd";
const SUBJECT_1 = "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee";

describe("reduceAgentEvent", () => {
  it("streams delta text and isolates state per session and run", () => {
    let state = createInitialAgentEventState();

    state = reduceAgentEvent(state, {
      event_seq: 1,
      session_id: SESSION_A,
      delta: { run_id: RUN_1, text: "Hello, " },
    });
    state = reduceAgentEvent(state, {
      event_seq: 2,
      session_id: SESSION_A,
      delta: { run_id: RUN_1, text: "world!" },
    });
    state = reduceAgentEvent(state, {
      event_seq: 1,
      session_id: SESSION_B,
      delta: { run_id: RUN_2, text: "Separate session" },
    });

    const run1 = selectRunStream(state, SESSION_A, RUN_1);
    const run2 = selectRunStream(state, SESSION_B, RUN_2);

    expect(run1?.text).toBe("Hello, world!");
    expect(run1?.state).toBe("running");
    expect(run2?.text).toBe("Separate session");
    expect(selectRunStream(state, SESSION_A, RUN_2)).toBeNull();
  });

  it("ignores duplicate and out-of-order frames idempotently", () => {
    let state = createInitialAgentEventState();

    const frame1: WsServerFrame = {
      event_seq: 1,
      session_id: SESSION_A,
      delta: { run_id: RUN_1, text: "first" },
    };
    const frame3: WsServerFrame = {
      event_seq: 3,
      session_id: SESSION_A,
      delta: { run_id: RUN_1, text: "-third" },
    };
    const staleFrame2: WsServerFrame = {
      event_seq: 2,
      session_id: SESSION_A,
      delta: { run_id: RUN_1, text: "-stale" },
    };
    const zeroFrame: WsServerFrame = {
      event_seq: 0,
      session_id: SESSION_A,
      error: { run_id: RUN_1, message: "should-be-ignored" },
    };

    state = reduceAgentEvent(state, frame1);
    state = reduceAgentEvent(state, frame3);

    const afterDuplicate = reduceAgentEvent(state, frame3);
    const afterOutOfOrder = reduceAgentEvent(state, staleFrame2);
    const afterZero = reduceAgentEvent(state, zeroFrame);

    expect(afterDuplicate).toBe(state);
    expect(afterOutOfOrder).toBe(state);
    expect(afterZero).toBe(state);
    expect(selectRunStream(state, SESSION_A, RUN_1)?.text).toBe("first-third");
  });

  it("pairs tool_call and tool_result with redaction and propagates taint", () => {
    let state = createInitialAgentEventState();

    state = reduceAgentEvent(state, {
      event_seq: 1,
      session_id: SESSION_A,
      tool_call: {
        run_id: RUN_1,
        call_id: "call-1",
        tool: "http_fetch",
        args_redacted: '{"url":"https://example.com","token":"[REDACTED]"}',
      },
    });

    let calls = selectToolCalls(state, SESSION_A, RUN_1);
    expect(calls).toHaveLength(1);
    expect(calls[0]).toEqual({
      callId: "call-1",
      runId: RUN_1,
      tool: "http_fetch",
      argsRedacted: '{"url":"https://example.com","token":"[REDACTED]"}',
      summaryRedacted: null,
      tainted: false,
      status: "pending",
    });
    expect(selectRunStream(state, SESSION_A, RUN_1)?.tainted).toBe(false);

    state = reduceAgentEvent(state, {
      event_seq: 2,
      session_id: SESSION_A,
      tool_result: {
        run_id: RUN_1,
        call_id: "call-1",
        tool: "http_fetch",
        summary_redacted: "200 OK (untrusted HTML body redacted)",
        tainted: true,
      },
    });

    state = reduceAgentEvent(state, {
      event_seq: 3,
      session_id: SESSION_A,
      tool_call: {
        run_id: RUN_1,
        call_id: "call-2",
        tool: "read_file",
        args_redacted: '{"path":"README.md"}',
      },
    });
    state = reduceAgentEvent(state, {
      event_seq: 4,
      session_id: SESSION_A,
      tool_result: {
        run_id: RUN_1,
        call_id: "call-2",
        tool: "read_file",
        summary_redacted: "Read 120 bytes",
        tainted: false,
      },
    });

    calls = selectToolCalls(state, SESSION_A, RUN_1);
    expect(calls).toHaveLength(2);
    expect(calls[0]).toMatchObject({
      callId: "call-1",
      status: "completed",
      tainted: true,
      summaryRedacted: "200 OK (untrusted HTML body redacted)",
    });
    expect(calls[1]).toMatchObject({
      callId: "call-2",
      status: "completed",
      tainted: false,
    });
    // Run stays tainted once tainted by any tool result.
    expect(selectRunStream(state, SESSION_A, RUN_1)?.tainted).toBe(true);
  });

  it("tracks lease_state acquire and release via selectActiveLease", () => {
    let state = createInitialAgentEventState();

    expect(selectActiveLease(state, SESSION_A, SANDBOX_1)).toBeNull();

    state = reduceAgentEvent(state, {
      event_seq: 1,
      session_id: SESSION_A,
      lease_state: {
        sandbox_id: SANDBOX_1,
        lease_id: LEASE_1,
        holder_subject: SUBJECT_1,
        expires_at: "2026-12-07T11:00:00Z",
      },
    });

    expect(selectActiveLease(state, SESSION_A, SANDBOX_1)).toEqual({
      sandboxId: SANDBOX_1,
      leaseId: LEASE_1,
      holderSubject: SUBJECT_1,
      expiresAt: "2026-12-07T11:00:00Z",
    });

    state = reduceAgentEvent(state, {
      event_seq: 2,
      session_id: SESSION_A,
      lease_state: {
        sandbox_id: SANDBOX_1,
        lease_id: null,
        holder_subject: null,
        expires_at: null,
      },
    });

    expect(selectActiveLease(state, SESSION_A, SANDBOX_1)).toBeNull();
  });

  it("handles usage, run_state cancellation, and error events", () => {
    let state = createInitialAgentEventState();

    state = reduceAgentEvent(state, {
      event_seq: 1,
      session_id: SESSION_A,
      usage: {
        run_id: RUN_1,
        summary: {
          provider: "anthropic",
          model: "claude-sonnet-4-5",
          usage: {
            input_tokens: 120,
            output_tokens: 45,
            cached_tokens: 20,
          },
          cost_micro_eur: 450,
          price_table_version: "v1",
          figures: [
            {
              kind: "provider_reported",
              metric: "input_tokens",
              value: 120,
              unit: "tokens",
              price_table_version: null,
            },
          ],
        },
      },
    });

    state = reduceAgentEvent(state, {
      event_seq: 2,
      session_id: SESSION_A,
      error: {
        run_id: RUN_1,
        message: "upstream timeout",
      },
    });

    state = reduceAgentEvent(state, {
      event_seq: 3,
      session_id: SESSION_A,
      run_state: {
        run_id: RUN_1,
        state: "cancelled",
        reason: "cancelled_by_user",
      },
    });

    const run = selectRunStream(state, SESSION_A, RUN_1);
    expect(run?.usage?.cost_micro_eur).toBe(450);
    expect(run?.error).toBe("upstream timeout");
    expect(run?.state).toBe("cancelled");
    expect(run?.reason).toBe("cancelled_by_user");
    expect(state.sessions[SESSION_A]?.errors).toEqual([
      { runId: RUN_1, message: "upstream timeout", eventSeq: 2 },
    ]);
  });

  it.each([
    ["remembers which model took over after the run has ended", [], "other-model"],
    ["forgets it once the usual model is back", [{ state: "running", reason: null }], null],
    [
      "keeps it while something else is explained",
      [{ state: "running", reason: "model_retry: temporary model error" }],
      "other-model",
    ],
  ] as const)("%s", (_, between, expected) => {
    const states = [
      { state: "running" as const, reason: "answered_by: other-model" },
      ...between,
      { state: "completed" as const, reason: null },
    ];
    const state = states.reduce(
      (acc, rs, i) =>
        reduceAgentEvent(acc, {
          event_seq: i + 1,
          session_id: SESSION_A,
          run_state: { run_id: RUN_1, ...rs },
        }),
      createInitialAgentEventState(),
    );
    expect(selectRunStream(state, SESSION_A, RUN_1)?.answeredBy ?? null).toBe(expected);
  });
});
