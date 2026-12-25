# Loops

Uggla runs five loops around the agent loop. Each one is optional, has a fixed limit, and never
changes policy or bot settings without a person approving the change.

| Loop | What it does | Where it lives |
|---|---|---|
| Verification | Checks the final answer against a goal before delivering it | `loops/gate.rs`, `loops/checks.rs` |
| Event driven | A routine's goal is copied to every run the routine starts | `loops/goal.rs`, `automation/scheduler.rs` |
| Hill climbing, within a run | Retries toward a numeric target and keeps the best attempt | `loops/gate.rs` |
| Policy | Suggests rules from repeated approvals, reports unused rules and rule changes | `loops/policy.rs` |
| Hill climbing, across runs | Tests changes to a bot's prompt or model on recorded runs | `loops/evals.rs`, `loops/experiments.rs` |

## Goals and the verification loop

A goal can be set in any of these ways:

- as `goal` on `POST /v1/sessions/{id}/messages`,
- with `PUT /v1/runs/{id}/goal` or `PUT /v1/routines/{id}/goal`,
- as `goal` on `start_background_task` or `delegate_to_bot`.

```json
{
  "goal": "The plan names a date and a venue",
  "checks": [
    {"kind": "tool_output_matches", "tool": "run_tests", "pattern": "\\b0 failed"},
    {"kind": "metric", "from": "answer", "pattern": "score: (\\d+)", "target": 90, "direction": "at_least"}
  ],
  "max_attempts": 3,
  "evaluator_model": "cheap-model",
  "review": {"reviewer_bot": "<bot id>", "max_rounds": 1},
  "skill_checks": true
}
```

When the agent gives its final answer, the checks run in this order:

1. **Checks.** Deterministic checks run first and cost nothing. A skill can carry its own
   `checks` in its manifest. With `skill_checks` set, these run for every skill the bot uses.
2. **Evaluator.** Runs only when the goal has text and every check passed. It is one call to the
   model with no tools. It sees the goal and the answer, and returns `met`, `reason` and `next`.
3. **Reviewer.** Runs only when `review` is set. The reviewer bot sees only the goal and the
   answer, not the conversation, and returns `pass` or `rework`.

If a check fails, the agent is sent back with feedback and gets 8 more steps. This repeats until
`max_attempts` is used up (at most 10). Then the run delivers its answer anyway, with a
"Goal check: not met" note. If the goal has a metric, the run delivers its best attempt so far
instead of its last one.

Each verdict is saved as a `verify` step and written to the audit log (`goal.met`, `goal.rework`,
`goal.unmet` or `goal.unverified`). It is also sent as a `Verification` event.
`GET /v1/runs/{id}/verification` lists the verdicts.

## Traces

`GET /v1/runs/{id}/trace` returns the run as OTLP/JSON spans using the OpenTelemetry GenAI names
(`invoke_agent`, `chat {model}`, `execute_tool {tool}`, `goal_check`). Spans hold metadata only:
no message text and no tool output. If `UGGLA_OTLP_TRACES_ENDPOINT` is set, each finished run is
posted there. `UGGLA_OTLP_AUTH_HEADER` sets the request's `Authorization` header.

## Policy suggestions

`GET /v1/policy/suggestions` reports three things:

- **Suggestions.** The same tool approved at least 3 times, across at least 2 runs, in the last
  30 days. Only untainted approvals with "once" or "run" scope count. Irreversible, credential and
  unknown risk classes never count.
- **Unused rules.** Rules that have not matched anything for 30 days.
- **Drift.** Rules added or removed since the last `POST /v1/policy/reviewed`.

`POST /v1/policy/suggestions/{id}/accept` adds an allow rule. The rule applies only to
untainted runs, is never taint-safe, and expires after 90 days. `.../dismiss` hides the
suggestion for good.

## Learning from finished work

Off until you switch on **Let {bot} suggest what to remember** under **Skills**. After longer work
the bot looks back once, off the reply path and with the cheaper model, and may suggest a few facts
and at most one skill, new or improved (`automation/review.rs`).

- It only suggests. A fact is stored as pending and a skill as a proposal. Neither reaches a prompt
  until you approve it.
- A suggested change that would drop more than a quarter of a skill's instructions is refused.
- It is skipped when a budget is at its cap.
- Only runs of Uggla's own loop are looked at, not the answers of a harness.

## Quiet routines and routines that follow each other

- **Quiet.** A routine marked quiet may end its run with "nothing to report". That run stays out of
  the conversation list, sends no notification and starts nothing after it. It is still in the
  routine's history.
- **After another routine.** A routine can start when others finish: after success, failure or
  either, and after any or all of them. Circles are refused, at most 8 can lead into one, and a
  chain is at most 10 long.
- **What is passed on** is the earlier answer. If the earlier routine names its output fields, the
  bot fills them in and the server checks each one's type, so the next routine gets data, not prose.
- If the earlier run read untrusted content, so did the next one: its writes ask first.

## Evaluations and experiments

`POST /v1/evals/replay` reruns recorded runs of a bot and scores them against their goals. By
default only the deterministic checks run. Set `with_model` to run the evaluator too.

`POST /v1/experiments` tests up to 4 variants of a bot's system prompt or model, on 3 to 12
recorded runs:

- Every third run is held out. The best variant must also beat the current settings on the held-out
  runs before it is recommended.
- The proposer may write new variants for up to 3 rounds.
- Evaluation runs have no tools, so they cannot act on anything.
- The experiment stops when it reaches its cost cap (at most €20).

An experiment never changes the bot by itself. `POST /v1/experiments/{id}/promote` applies the
recommended variant. It writes only the bot's `system_prompt` and `model`, never policy.
Evaluation sessions are hidden from the session list.
