//! Per-tool risk classification (R4) and policy/grant/audit authorization (`FR-005`).

use chrono::{DateTime, Utc};
use serde::Serialize;
use uggla_approvals::policy::{
    InitiatorKind, PolicyDecision, PolicyEffect, PolicyInput, RiskClass, evaluate,
};
use uggla_core::{ActorId, SubjectId};
use uggla_store::{
    ConnectorInstallRecord, ConnectorInstallState, ConnectorListingRecord, ConnectorTrust,
    NewAudit, OrgScope, PolicyRuleRecord, audit,
};
use uuid::Uuid;

use crate::error::McpError;
use crate::manifest::{AuthKind, ConnectorManifest, ManifestTool};

#[derive(Serialize)]
struct ConnectorCallAuditPayload<'a> {
    action: &'a str,
    install_id: Uuid,
    connector_id: &'a str,
    bot_id: Uuid,
    tool: &'a str,
    risk_class: &'a str,
    effect: &'a str,
    tainted: bool,
}

/// Output of R4 risk classification for a connector tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedToolRisk {
    pub risk_class: RiskClass,
    pub idempotent: bool,
    pub annotation_mismatch: bool,
    pub reason: String,
}

/// Classifies a tool's [`RiskClass`] under Rule R4:
/// - Unknown tools (absent from manifest) default to [`RiskClass::ExternalWrite`] (`Ask`).
/// - [`RiskClass::Read`] is granted ONLY when manifest declares `"read"` AND
///   `mcp_read_only_hint != Some(false)` AND manifest `read_only_hint != Some(false)`.
/// - Any mismatch between manifest `"read"` and `readOnlyHint: false` upgrades to
///   [`RiskClass::ExternalWrite`] (`Ask`) and sets `annotation_mismatch = true`.
/// - `"spend"` -> [`RiskClass::Spend`], `"send"` -> [`RiskClass::Send`],
///   `"external_write"` -> [`RiskClass::ExternalWrite`], etc.
#[must_use]
pub fn classify_tool_risk(
    manifest_tool: Option<&ManifestTool>,
    mcp_read_only_hint: Option<bool>,
    install_trust: ConnectorTrust,
) -> ClassifiedToolRisk {
    let Some(mt) = manifest_tool else {
        return ClassifiedToolRisk {
            risk_class: RiskClass::ExternalWrite,
            idempotent: false,
            annotation_mismatch: mcp_read_only_hint == Some(true),
            reason: "unknown tool not declared in manifest; defaulted to external_write".into(),
        };
    };

    let _trust_tier = install_trust;
    match mt.risk_class.as_str() {
        "read" => {
            let mcp_contradicts = mcp_read_only_hint == Some(false);
            let manifest_contradicts = mt.read_only_hint == Some(false);
            if mcp_contradicts || manifest_contradicts {
                return ClassifiedToolRisk {
                    risk_class: RiskClass::ExternalWrite,
                    idempotent: false,
                    annotation_mismatch: true,
                    reason:
                        "manifest declared read but readOnlyHint=false; escalated to external_write"
                            .into(),
                };
            }
            ClassifiedToolRisk {
                risk_class: RiskClass::Read,
                idempotent: mt.idempotent,
                annotation_mismatch: false,
                reason: "manifest and MCP hints agree on read".into(),
            }
        }
        "external_write" => ClassifiedToolRisk {
            risk_class: RiskClass::ExternalWrite,
            idempotent: mt.idempotent,
            annotation_mismatch: mcp_read_only_hint == Some(true),
            reason: "manifest declared external_write".into(),
        },
        "send" => ClassifiedToolRisk {
            risk_class: RiskClass::Send,
            idempotent: mt.idempotent,
            annotation_mismatch: mcp_read_only_hint == Some(true),
            reason: "manifest declared send".into(),
        },
        "spend" => ClassifiedToolRisk {
            risk_class: RiskClass::Spend,
            idempotent: mt.idempotent,
            annotation_mismatch: mcp_read_only_hint == Some(true),
            reason: "manifest declared spend".into(),
        },
        "secret_use" => ClassifiedToolRisk {
            risk_class: RiskClass::SecretUse,
            idempotent: mt.idempotent,
            annotation_mismatch: mcp_read_only_hint == Some(true),
            reason: "manifest declared secret_use".into(),
        },
        "irreversible" => ClassifiedToolRisk {
            risk_class: RiskClass::Irreversible,
            idempotent: mt.idempotent,
            annotation_mismatch: mcp_read_only_hint == Some(true),
            reason: "manifest declared irreversible".into(),
        },
        "credential_change" => ClassifiedToolRisk {
            risk_class: RiskClass::CredentialChange,
            idempotent: mt.idempotent,
            annotation_mismatch: mcp_read_only_hint == Some(true),
            reason: "manifest declared credential_change".into(),
        },
        other => ClassifiedToolRisk {
            risk_class: RiskClass::ExternalWrite,
            idempotent: false,
            annotation_mismatch: true,
            reason: format!(
                "unrecognized manifest risk_class `{other}`; defaulted to external_write"
            ),
        },
    }
}

/// Authorizes a connector tool call against:
/// 1. Org ownership and pinned manifest digest (`install.pinned_digest == listing.manifest_digest`).
/// 2. Install activation state (`Connected`, or `Installed` when `auth.kind == none`).
/// 3. Unverified connector read-only enforcement (`ConnectorTrust::Unverified` blocks non-`Read`).
/// 4. Per-bot tool grant check (`scope.connector_grants().is_tool_granted` — immediate revocation).
/// 5. 003 policy engine evaluation (`uggla_approvals::policy::evaluate`).
/// 6. Zero-PII audit append (`connector.call`).
#[allow(clippy::too_many_arguments)]
pub async fn authorize_and_audit_tool_call(
    scope: &dyn OrgScope,
    install: &ConnectorInstallRecord,
    listing: &ConnectorListingRecord,
    bot_id: Uuid,
    actor: SubjectId,
    tool: &str,
    risk: RiskClass,
    tainted_run: bool,
    rules: &[PolicyRuleRecord],
    now: DateTime<Utc>,
) -> Result<PolicyDecision, McpError> {
    if install.org_id != scope.org_id() {
        return Err(McpError::PolicyDenied(
            "connector install belongs to a different org".into(),
        ));
    }
    if install.listing_id != listing.id || install.pinned_digest != listing.manifest_digest {
        return Err(McpError::DigestMismatch);
    }

    let manifest: ConnectorManifest = serde_json::from_value(listing.manifest.clone())
        .map_err(|e| McpError::InvalidManifest(format!("stored listing manifest invalid: {e}")))?;

    match install.state {
        ConnectorInstallState::Connected => {}
        ConnectorInstallState::Installed if manifest.auth.kind == AuthKind::None => {}
        ConnectorInstallState::NeedsReauth => {
            return Err(McpError::NeedsReauth(
                "connector requires re-authentication before calling tools".into(),
            ));
        }
        other => {
            return Err(McpError::InstallNotActive(other.as_db_str().to_string()));
        }
    }

    let owner_added = crate::custom::is_owner_added(listing);
    if install.trust == ConnectorTrust::Unverified && !owner_added {
        let manifest_allows_read = manifest
            .find_tool(tool)
            .is_some_and(|mt| mt.risk_class == "read" && mt.read_only_hint != Some(false));
        if risk != RiskClass::Read || !manifest_allows_read {
            append_call_audit(
                scope,
                install.id,
                &listing.connector_id,
                bot_id,
                actor,
                tool,
                risk,
                "deny_unverified_write",
                tainted_run,
                now,
            )
            .await?;
            return Err(McpError::PolicyDenied(
                "unverified connector installs are restricted to read-only tools".into(),
            ));
        }
    }

    let granted = scope
        .connector_grants()
        .is_tool_granted(install.id, bot_id, tool)
        .await?;
    if !granted {
        append_call_audit(
            scope,
            install.id,
            &listing.connector_id,
            bot_id,
            actor,
            tool,
            risk,
            "deny_grant_revoked",
            tainted_run,
            now,
        )
        .await?;
        return Err(McpError::GrantRevoked {
            bot_id,
            tool: tool.to_string(),
        });
    }

    let mut decision = evaluate(
        rules,
        &PolicyInput {
            org_id: scope.org_id(),
            bot_id,
            tool_name: tool.to_string(),
            risk_class: Some(risk),
            origin: manifest.transport.endpoint.clone(),
            tainted: tainted_run,
            initiator: InitiatorKind::Bot,
            now,
        },
    );

    // A server the owner added is unverified: no rule may let it write without asking.
    if owner_added && risk != RiskClass::Read && decision.effect == PolicyEffect::Allow {
        decision.effect = PolicyEffect::Ask;
        decision.reason = "a server you added needs your approval for every change".into();
    }

    let effect_label = match decision.effect {
        PolicyEffect::Allow => "allow",
        PolicyEffect::Ask => "ask",
        PolicyEffect::Deny => "deny",
    };
    append_call_audit(
        scope,
        install.id,
        &listing.connector_id,
        bot_id,
        actor,
        tool,
        decision.risk_class,
        effect_label,
        tainted_run,
        now,
    )
    .await?;

    match decision.effect {
        PolicyEffect::Allow => Ok(decision),
        PolicyEffect::Ask => Err(McpError::ApprovalRequired(decision.reason)),
        PolicyEffect::Deny => Err(McpError::PolicyDenied(decision.reason)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn append_call_audit(
    scope: &dyn OrgScope,
    install_id: Uuid,
    connector_id: &str,
    bot_id: Uuid,
    actor: SubjectId,
    tool: &str,
    risk: RiskClass,
    effect: &str,
    tainted: bool,
    now: DateTime<Utc>,
) -> Result<(), McpError> {
    let norm_now = audit::normalize_timestamp(now);
    let hmac = audit::scoped_payload_hmac(
        scope.audit(),
        &ConnectorCallAuditPayload {
            action: "connector.call",
            install_id,
            connector_id,
            bot_id,
            tool,
            risk_class: risk.as_db_str(),
            effect,
            tainted,
        },
    )
    .await?;
    scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::from_uuid(actor.as_uuid()),
            action_class: "connector.call".into(),
            payload_hmac: hmac,
            created_at: Some(norm_now),
        })
        .await?;
    Ok(())
}
