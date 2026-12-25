//! A run as OpenTelemetry spans (spec 018), in the OTLP/JSON trace format, so any collector or
//! tracing backend can show it. Attributes follow the GenAI semantic conventions where they fit
//! (`gen_ai.operation.name`, `gen_ai.request.model`, `gen_ai.tool.name`, usage tokens).
//!
//! Spans carry metadata only: step kinds, tool and model names, timings, goal-check decisions
//! and token counts. Never message text, tool arguments or tool output.
//!
//! Set `UGGLA_OTLP_TRACES_ENDPOINT` (for example `http://localhost:4318/v1/traces`) to send each
//! finished run there; `UGGLA_OTLP_AUTH_HEADER` is sent as the `Authorization` header if set.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uggla_store::{OrgScope, RunRecord};
use uuid::Uuid;

use super::gate::{VERIFY_STEP_KIND, verdict_of};
use crate::checkpoint::{StepIntent, StepKind, StepResult};
use crate::error::AgentError;

const SCOPE_NAME: &str = "uggla.agent";

fn nanos(at: DateTime<Utc>) -> String {
    at.timestamp_nanos_opt().unwrap_or_default().to_string()
}

fn span_id(run_id: Uuid, step: u32) -> String {
    let mut h = Sha256::new();
    h.update(run_id.as_bytes());
    h.update(step.to_be_bytes());
    hex::encode(&h.finalize()[..8])
}

fn attr(key: &str, value: Value) -> Value {
    let any = match value {
        Value::Bool(b) => json!({ "boolValue": b }),
        Value::Number(n) if n.is_i64() || n.is_u64() => json!({ "intValue": n.to_string() }),
        Value::Number(n) => json!({ "doubleValue": n.as_f64() }),
        other => {
            json!({ "stringValue": other.as_str().map_or_else(|| other.to_string(), str::to_string) })
        }
    };
    json!({ "key": key, "value": any })
}

/// Builds the OTLP/JSON `ExportTraceServiceRequest` for one run.
pub async fn run_trace(scope: &dyn OrgScope, run: &RunRecord) -> Result<Value, AgentError> {
    let trace_id = hex::encode(run.id.as_bytes());
    let root_id = span_id(run.id, 0);
    let end = run.finished_at.unwrap_or_else(Utc::now);
    let mut spans = Vec::new();

    let usage = scope.usage().list_by_run(run.id).await?;
    let input: i64 = usage.iter().filter_map(|u| u.input_tokens).sum();
    let output: i64 = usage.iter().filter_map(|u| u.output_tokens).sum();
    let cost: i64 = usage.iter().filter_map(|u| u.cost_micro_eur).sum();

    for step in scope.steps().list_steps(run.id).await? {
        let intent: Option<StepIntent> = scope
            .unseal_interim(&step.intent_enc)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let mut attrs = vec![
            attr("uggla.step.no", json!(step.step_no)),
            attr("uggla.step.kind", json!(step.kind)),
        ];
        let name = match intent.as_ref().map(|i| i.kind) {
            Some(StepKind::LlmCall) => {
                let model = intent.as_ref().map(|i| i.model.clone()).unwrap_or_default();
                attrs.push(attr("gen_ai.operation.name", json!("chat")));
                attrs.push(attr("gen_ai.request.model", json!(model)));
                format!("chat {model}")
            }
            Some(StepKind::ToolCall) => {
                let tool = intent
                    .as_ref()
                    .and_then(|i| i.tool_call.as_ref())
                    .map(|t| t.name.clone())
                    .unwrap_or_default();
                attrs.push(attr("gen_ai.operation.name", json!("execute_tool")));
                attrs.push(attr("gen_ai.tool.name", json!(tool)));
                format!("execute_tool {tool}")
            }
            Some(StepKind::Verify) => "goal_check".to_string(),
            Some(StepKind::Compact) => "context_compaction".to_string(),
            Some(StepKind::Failed) => "run_failed".to_string(),
            None => step.kind.clone(),
        };
        let mut error = false;
        if step.kind == VERIFY_STEP_KIND
            && let Some(enc) = &step.result_enc
            && let Ok(bytes) = scope.unseal_interim(enc)
            && let Ok(res) = serde_json::from_slice::<StepResult>(&bytes)
            && let Some(v) = verdict_of(&res)
        {
            attrs.push(attr("uggla.goal.round", json!(v.round)));
            attrs.push(attr(
                "uggla.goal.decision",
                json!(format!("{:?}", v.decision).to_lowercase()),
            ));
            if let Some(score) = v.score {
                attrs.push(attr("uggla.goal.score", json!(score)));
            }
            error = v.decision == super::gate::Decision::GiveUp;
        }
        if step.result_enc.is_none() {
            attrs.push(attr("uggla.step.unfinished", json!(true)));
        }
        spans.push(json!({
            "traceId": trace_id,
            "spanId": span_id(run.id, step.step_no),
            "parentSpanId": root_id,
            "name": name,
            "kind": 1,
            "startTimeUnixNano": nanos(step.started_at),
            "endTimeUnixNano": nanos(step.finished_at.unwrap_or(step.started_at)),
            "attributes": attrs,
            "status": { "code": if error { 2 } else { 0 } },
        }));
    }

    let state = run.state.as_db_str();
    spans.insert(
        0,
        json!({
            "traceId": trace_id,
            "spanId": root_id,
            "name": "invoke_agent",
            "kind": 1,
            "startTimeUnixNano": nanos(run.created_at),
            "endTimeUnixNano": nanos(end),
            "attributes": [
                attr("gen_ai.operation.name", json!("invoke_agent")),
                attr("gen_ai.agent.id", json!(run.bot_id.to_string())),
                attr("uggla.run.id", json!(run.id.to_string())),
                attr("uggla.run.state", json!(state)),
                attr("uggla.run.tainted", json!(run.tainted)),
                attr("gen_ai.usage.input_tokens", json!(input)),
                attr("gen_ai.usage.output_tokens", json!(output)),
                attr("uggla.cost.micro_eur", json!(cost)),
            ],
            "status": { "code": if state == "failed" { 2 } else { 0 } },
        }),
    );

    Ok(json!({
        "resourceSpans": [{
            "resource": { "attributes": [
                attr("service.name", json!("uggla")),
                attr("service.version", json!(env!("CARGO_PKG_VERSION"))),
                attr("uggla.org.id", json!(scope.org_id().as_uuid().to_string())),
            ]},
            "scopeSpans": [{
                "scope": { "name": SCOPE_NAME, "version": env!("CARGO_PKG_VERSION") },
                "spans": spans,
            }],
        }],
    }))
}

/// Sends a finished run's trace to `UGGLA_OTLP_TRACES_ENDPOINT`, if set. Logs instead of failing.
pub async fn export_if_configured(scope: &dyn OrgScope, run_id: Uuid) {
    let Some(endpoint) = std::env::var("UGGLA_OTLP_TRACES_ENDPOINT")
        .ok()
        .filter(|e| e.starts_with("http://") || e.starts_with("https://"))
    else {
        return;
    };
    let Ok(Some(run)) = scope.runs().get(run_id).await else {
        return;
    };
    let body = match run_trace(scope, &run).await {
        Ok(b) => b,
        Err(err) => {
            tracing::warn!(%run_id, %err, "could not build the run trace");
            return;
        }
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build();
    let Ok(client) = client else {
        return;
    };
    let mut req = client.post(&endpoint).json(&body);
    if let Ok(auth) = std::env::var("UGGLA_OTLP_AUTH_HEADER") {
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => tracing::warn!(%run_id, status = %resp.status(), "trace export refused"),
        Err(err) => tracing::warn!(%run_id, %err, "trace export failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_ids_are_stable_and_otlp_sized() {
        let run = Uuid::new_v4();
        assert_eq!(span_id(run, 3), span_id(run, 3));
        assert_ne!(span_id(run, 3), span_id(run, 4));
        assert_eq!(span_id(run, 0).len(), 16);
        assert_eq!(hex::encode(run.as_bytes()).len(), 32);
    }

    #[test]
    fn attributes_use_otlp_any_values() {
        assert_eq!(attr("a", json!(3))["value"]["intValue"], "3");
        assert_eq!(attr("a", json!(true))["value"]["boolValue"], true);
        assert_eq!(attr("a", json!("x"))["value"]["stringValue"], "x");
        assert_eq!(attr("a", json!(1.5))["value"]["doubleValue"], 1.5);
    }
}
