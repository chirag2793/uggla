use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .to_path_buf()
}

#[test]
fn web_lockfile_exists_and_is_non_empty() {
    let lockfile = repo_root().join("apps/web/pnpm-lock.yaml");
    assert!(
        lockfile.exists(),
        "apps/web/pnpm-lock.yaml must exist for deterministic web dependency resolution"
    );
    let content = fs::read_to_string(&lockfile).expect("read pnpm-lock.yaml");
    assert!(
        !content.trim().is_empty(),
        "apps/web/pnpm-lock.yaml must not be empty"
    );
}

#[test]
fn web_csp_forbids_unsafe_eval_and_frames() {
    let csp_path = repo_root().join("crates/uggla-agent/assets/csp.json");
    let raw = fs::read_to_string(&csp_path).expect("read crates/uggla-agent/assets/csp.json");
    assert!(
        !raw.contains("'unsafe-eval'"),
        "crates/uggla-agent/assets/csp.json must never permit 'unsafe-eval'"
    );

    let parsed: Value =
        serde_json::from_str(&raw).expect("parse crates/uggla-agent/assets/csp.json");
    let web_profile = parsed
        .get("profiles")
        .and_then(|p| p.get("web"))
        .expect("profiles.web in csp.json");

    let script_src = web_profile
        .get("script-src")
        .and_then(Value::as_array)
        .expect("profiles.web.script-src array");
    assert!(
        !script_src
            .iter()
            .any(|v| v.as_str() == Some("'unsafe-inline'")),
        "profiles.web.script-src must forbid 'unsafe-inline'"
    );
    assert!(
        !script_src
            .iter()
            .any(|v| v.as_str() == Some("'unsafe-eval'")),
        "profiles.web.script-src must forbid 'unsafe-eval'"
    );

    let frame_ancestors = web_profile
        .get("frame-ancestors")
        .and_then(Value::as_array)
        .expect("profiles.web.frame-ancestors array");
    assert_eq!(
        frame_ancestors
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>(),
        vec!["'none'"],
        "profiles.web.frame-ancestors must be ['\\'none\\'']"
    );
}

#[test]
fn openapi_secret_metadata_forbids_secret_values() {
    let openapi_path = repo_root().join("crates/uggla-agent/assets/openapi.json");
    let raw = fs::read_to_string(&openapi_path).expect("read uggla-api.openapi.json");
    let parsed: Value = serde_json::from_str(&raw).expect("parse uggla-api.openapi.json");

    let secret_schema = parsed
        .pointer("/components/schemas/SecretMetadataRecord")
        .expect("components.schemas.SecretMetadataRecord");

    assert_eq!(
        secret_schema
            .get("additionalProperties")
            .and_then(Value::as_bool),
        Some(false),
        "SecretMetadataRecord must set additionalProperties: false"
    );

    let props = secret_schema
        .get("properties")
        .and_then(Value::as_object)
        .expect("SecretMetadataRecord.properties object");

    for forbidden in ["value", "value_enc", "plaintext"] {
        assert!(
            !props.contains_key(forbidden),
            "SecretMetadataRecord must forbid '{forbidden}' property (FR-001)"
        );
    }
}

#[test]
fn ci_workflow_enforces_web_supply_chain_and_quality_gates() {
    let ci = fs::read_to_string(repo_root().join(".github/workflows/ci.yml")).expect("read ci.yml");

    for required in [
        "web-ci:",
        "web-e2e:",
        "pnpm --dir apps/web",
        "typecheck",
        "lint",
        "format:check",
        "check:openapi-drift",
        "check:licenses",
        "pnpm audit --audit-level=high",
        "vitest run --coverage",
        "vite build",
        "bench-web.mjs",
        "PLAYWRIGHT_ALL_BROWSERS=1",
        "test:e2e",
        "lighthouserc.json",
    ] {
        assert!(
            ci.contains(required),
            "ci.yml missing required web gate `{required}`"
        );
    }
}
