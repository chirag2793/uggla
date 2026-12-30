#![no_main]

use chrono::Utc;
use libfuzzer_sys::fuzz_target;
use uggla_approvals::decision::{compute_request_hash, verify_decision_signature};
use uggla_core::{OrgId, SubjectId};
use uggla_store::ApprovalRecord;
use uuid::Uuid;

fuzz_target!(|data: &[u8]| {
    let run_id = Uuid::new_v4();
    let req_hash = compute_request_hash(run_id, 1, "http_post", data, Some("https://example.com"), true);
    let rec = ApprovalRecord {
        id: Uuid::new_v4(),
        org_id: OrgId::new(),
        run_id,
        step_no: 1,
        request_hash: req_hash,
        tool_name: Some("http_post".into()),
        summary: "fuzz".into(),
        risk_class: "send".into(),
        origin: Some("https://example.com".into()),
        tainted: true,
        state: "approved".into(),
        expires_at: Utc::now(),
        decided_by: Some(SubjectId::new()),
        decided_at: Some(Utc::now()),
        decision_scope: Some("once".into()),
        decision_sig: Some(data.to_vec()),
        created_at: Utc::now(),
    };
    let vk = if data.len() >= 32 { &data[..32] } else { &[0u8; 32] };
    let _ = verify_decision_signature(vk, &rec);
});
