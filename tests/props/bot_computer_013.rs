use proptest::prelude::*;
use serde_json::json;
use uggla_agent::sandbox::{SeenElement, classify_container_browser_risk, sanitize_bot_filename};
use uggla_approvals::policy::RiskClass;
use uggla_guest::browser::files::sanitize_file_name;
use uggla_sandbox::cdp::{AxNode, AxSnapshot, ElementRef, validate_element_ref};
use uggla_sandbox::egress::domain_permitted;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn browser_write_keywords_never_classify_as_read(
        verb in prop::sample::select(vec![
            "Buy now", "Pay invoice", "Delete account", "Remove item",
            "Change password", "Submit form", "Send message", "Publish post"
        ]),
    ) {
        let real = SeenElement { role: "button".into(), name: verb.into() };
        let risk = classify_container_browser_risk(
            "browser_click",
            &json!({ "role": "link", "name": "Next", "is_submit": false }),
            Some(&real),
        );
        prop_assert_ne!(risk, RiskClass::Read);
    }

    #[test]
    fn stale_snapshot_versions_always_rejected_by_validate_element_ref(
        cur_ver in 2u64..1000,
        node_id in 1i64..10000,
        delta in 1u64..100,
    ) {
        let node = AxNode {
            element_ref: ElementRef {
                page_id: "page-1".into(),
                frame_id: "main-frame".into(),
                backend_node_id: node_id,
                snapshot_version: cur_ver,
                role: "button".into(),
                name: "Click".into(),
            },
            bounds: None,
            interactive: true,
        };
        let snap = AxSnapshot {
            page_id: "page-1".into(),
            active_frame_ids: vec!["main-frame".into()],
            version: cur_ver,
            nodes: vec![node],
        };
        let stale_ref = ElementRef {
            snapshot_version: cur_ver.saturating_sub(delta),
            ..snap.nodes[0].element_ref.clone()
        };
        prop_assert!(validate_element_ref(&snap, &stale_ref).is_err());
        prop_assert!(validate_element_ref(&snap, &snap.nodes[0].element_ref).is_ok());
    }

    #[test]
    fn domain_blocklist_always_overrides_allowlist(
        sub in "[a-z]{1,8}",
        base in prop::sample::select(vec!["example.org", "docs.rs", "wikipedia.org"]),
    ) {
        let host = format!("{sub}.{base}");
        prop_assert!(domain_permitted(&host, &[base.to_string()], &[]));
        prop_assert!(!domain_permitted(&host, &[base.to_string()], &[base.to_string()]));
        prop_assert!(!domain_permitted(&host, &[base.to_string()], std::slice::from_ref(&host)));
    }

    #[test]
    fn agent_and_guest_filename_sanitizers_agree_on_traversal(
        prefix in prop::sample::select(vec!["..", "/", "\\", "a/b", "a\0b", "bad\nfile"]),
        suffix in "[a-z0-9]{1,8}",
    ) {
        let raw = format!("{prefix}{suffix}");
        prop_assert!(sanitize_bot_filename(&raw).is_err());
        prop_assert!(sanitize_file_name(&raw).is_err());
    }
}
