use chrono::{DateTime, Utc};
use uggla_core::{ActorId, SandboxId, SubjectId};
use uggla_store::{AuditRepo, ControlLeaseRecord, NewAudit, OrgScope, StoreError, audit};
use uuid::Uuid;

use uggla_agent_types::error::AgentError;

pub const DEFAULT_LEASE_TTL_SECS: i64 = 30;

async fn lease_audit_hmac(
    audit: &dyn AuditRepo,
    sandbox_id: SandboxId,
    detail: &str,
) -> Result<[u8; 32], StoreError> {
    audit::scoped_payload_hmac(audit, &("lease", sandbox_id.as_uuid(), detail)).await
}

pub struct ControlLeaseService;

impl ControlLeaseService {
    pub async fn acquire(
        scope: &dyn OrgScope,
        sandbox_id: SandboxId,
        holder_subject: SubjectId,
        actor: ActorId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, AgentError> {
        let lease = scope
            .leases()
            .try_acquire(sandbox_id, holder_subject, now, ttl_secs)
            .await
            .map_err(|e| AgentError::LeaseConflict(e.to_string()))?;

        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: actor,
                action_class: "lease.acquired".into(),
                payload_hmac: lease_audit_hmac(scope.audit(), sandbox_id, &lease.id.to_string())
                    .await?,
                created_at: Some(now),
            })
            .await?;

        Ok(lease)
    }

    pub async fn heartbeat(
        scope: &dyn OrgScope,
        lease_id: Uuid,
        holder_subject: SubjectId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, AgentError> {
        if ttl_secs <= 0 {
            return Err(AgentError::LeaseConflict(
                "lease ttl_secs must be positive".into(),
            ));
        }
        let lease = scope
            .leases()
            .heartbeat(lease_id, holder_subject, now, ttl_secs)
            .await
            .map_err(|e| AgentError::LeaseConflict(e.to_string()))?;

        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId(holder_subject.0),
                action_class: "lease.heartbeat".into(),
                payload_hmac: lease_audit_hmac(
                    scope.audit(),
                    lease.sandbox_id,
                    &lease.id.to_string(),
                )
                .await?,
                created_at: Some(now),
            })
            .await?;

        Ok(lease)
    }

    pub async fn release(
        scope: &dyn OrgScope,
        lease_id: Uuid,
        sandbox_id: SandboxId,
        holder_subject: SubjectId,
        actor: ActorId,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AgentError> {
        let Some(active) = scope.leases().active_for_sandbox(sandbox_id, now).await? else {
            return Ok(false);
        };
        if active.id != lease_id || active.holder_subject != holder_subject {
            return Ok(false);
        }
        let released = scope
            .leases()
            .release(lease_id, holder_subject, reason, now)
            .await?;
        if released {
            scope
                .audit()
                .append(NewAudit {
                    id: None,
                    actor_uuid: actor,
                    action_class: "lease.released".into(),
                    payload_hmac: lease_audit_hmac(scope.audit(), sandbox_id, reason).await?,
                    created_at: Some(now),
                })
                .await?;
        }
        Ok(released)
    }

    pub async fn is_active(
        scope: &dyn OrgScope,
        sandbox_id: SandboxId,
        now: DateTime<Utc>,
    ) -> Result<bool, AgentError> {
        Ok(scope
            .leases()
            .active_for_sandbox(sandbox_id, now)
            .await?
            .is_some())
    }

    pub async fn active_holder(
        scope: &dyn OrgScope,
        sandbox_id: SandboxId,
        now: DateTime<Utc>,
    ) -> Result<Option<ControlLeaseRecord>, AgentError> {
        Ok(scope.leases().active_for_sandbox(sandbox_id, now).await?)
    }

    pub async fn expire_if_stale(
        scope: &dyn OrgScope,
        sandbox_id: SandboxId,
        actor: ActorId,
        now: DateTime<Utc>,
    ) -> Result<bool, AgentError> {
        let Some(unreleased) = scope
            .leases()
            .active_for_sandbox(sandbox_id, DateTime::UNIX_EPOCH)
            .await?
        else {
            return Ok(false);
        };
        if unreleased.expires_at > now {
            return Ok(false);
        }
        let released = scope
            .leases()
            .release(unreleased.id, unreleased.holder_subject, "expired", now)
            .await?;
        if released {
            scope
                .audit()
                .append(NewAudit {
                    id: None,
                    actor_uuid: actor,
                    action_class: "lease.expired".into(),
                    payload_hmac: lease_audit_hmac(
                        scope.audit(),
                        sandbox_id,
                        &unreleased.id.to_string(),
                    )
                    .await?,
                    created_at: Some(now),
                })
                .await?;
        }
        Ok(released)
    }
}
