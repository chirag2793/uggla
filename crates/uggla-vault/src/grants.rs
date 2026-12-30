use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Serialize;
use uggla_core::origin::normalize_origin;
use uggla_core::{ActorId, OrgId, SubjectId};
use uggla_store::{
    DekEnvelopeRecord, NewAudit, NewSecretRecord, OrgScope, SecretGrantRecord,
    SecretMetadataRecord, audit,
};
use uuid::Uuid;

use crate::backend::SecretsBackend;
use crate::dek::{DekScope, DekState, generate_dek};
use crate::envelope::{Envelope, PlaintextDek, SecretBytes, open_with_dek, seal_with_dek};
use crate::error::VaultError;

#[derive(Serialize)]
struct VaultAuditPayload<'a> {
    action: &'a str,
    target_id: Uuid,
    bot_id: Option<Uuid>,
}

pub(crate) async fn vault_audit_hmac(
    scope: &dyn OrgScope,
    action: &str,
    target_id: Uuid,
    bot_id: Option<Uuid>,
) -> Result<[u8; 32], VaultError> {
    audit::scoped_payload_hmac(
        scope.audit(),
        &VaultAuditPayload {
            action,
            target_id,
            bot_id,
        },
    )
    .await
    .map_err(VaultError::Store)
}

pub(crate) fn dek_context(
    org_id: OrgId,
    scope: &str,
    subject_id: Option<SubjectId>,
    key_id: Uuid,
) -> BTreeMap<String, String> {
    let mut ctx = BTreeMap::new();
    ctx.insert("org_id".into(), org_id.to_string());
    ctx.insert("scope".into(), scope.to_string());
    ctx.insert("key_id".into(), key_id.to_string());
    if let Some(sub) = subject_id {
        ctx.insert("subject_id".into(), sub.to_string());
    }
    ctx
}

pub(crate) fn secret_aad(org_id: OrgId, handle: &str, normalized_origin: &str) -> Vec<u8> {
    format!("{org_id}|{handle}|{normalized_origin}").into_bytes()
}

/// Control-plane credential vault managing DEKs, encrypted secrets, per-bot grants, and fills.
#[derive(Clone)]
pub struct VaultService {
    backend: Arc<dyn SecretsBackend>,
    kek_ref: String,
}

impl VaultService {
    #[must_use]
    pub fn new(backend: Arc<dyn SecretsBackend>, kek_ref: impl Into<String>) -> Self {
        Self {
            backend,
            kek_ref: kek_ref.into(),
        }
    }

    #[must_use]
    pub fn backend(&self) -> &dyn SecretsBackend {
        self.backend.as_ref()
    }

    #[must_use]
    pub fn kek_ref(&self) -> &str {
        &self.kek_ref
    }

    pub async fn unwrap_envelope(
        &self,
        rec: &DekEnvelopeRecord,
    ) -> Result<PlaintextDek, VaultError> {
        if rec.state != DekState::Active.as_db_str() {
            return Err(VaultError::KeyShredded(rec.key_id));
        }
        let ctx = dek_context(rec.org_id, &rec.scope, rec.subject_id, rec.key_id);
        self.backend
            .unwrap_dek(&rec.kek_ref, &rec.wrapped_dek, &ctx)
            .await
    }

    pub async fn ensure_dek(
        &self,
        scope: &dyn OrgScope,
        key_scope: DekScope,
        now: DateTime<Utc>,
    ) -> Result<(DekEnvelopeRecord, PlaintextDek), VaultError> {
        let (scope_str, subject_opt) = match key_scope {
            DekScope::Org => ("org", None),
            DekScope::Subject(s) => ("subject", Some(s)),
        };

        if let Some(rec) = scope
            .dek_envelopes()
            .get_active_for_scope(scope_str, subject_opt)
            .await?
        {
            if rec.state != DekState::Active.as_db_str() {
                return Err(VaultError::KeyShredded(rec.key_id));
            }
            let ctx = dek_context(scope.org_id(), scope_str, subject_opt, rec.key_id);
            let plain = self
                .backend
                .unwrap_dek(&rec.kek_ref, &rec.wrapped_dek, &ctx)
                .await?;
            return Ok((rec, plain));
        }

        let key_id = Uuid::new_v4();
        let plain = generate_dek();
        let ctx = dek_context(scope.org_id(), scope_str, subject_opt, key_id);
        let wrapped = self.backend.wrap_dek(&self.kek_ref, &plain, &ctx).await?;
        let rec = DekEnvelopeRecord {
            key_id,
            org_id: scope.org_id(),
            scope: scope_str.into(),
            subject_id: subject_opt,
            wrapped_dek: wrapped,
            kek_ref: self.kek_ref.clone(),
            state: DekState::Active.as_db_str().into(),
            created_at: audit::normalize_timestamp(now),
            shredded_at: None,
        };
        scope.dek_envelopes().upsert(rec.clone()).await?;
        Ok((rec, plain))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn put_secret(
        &self,
        scope: &dyn OrgScope,
        handle: &str,
        kind: &str,
        value: &SecretBytes,
        origin_pattern: &str,
        key_scope: DekScope,
        actor: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<SecretMetadataRecord, VaultError> {
        if handle.trim().is_empty() || handle.chars().any(char::is_control) {
            return Err(VaultError::InvalidInput("invalid secret handle".into()));
        }
        let norm_origin = normalize_origin(origin_pattern)
            .map_err(|e| VaultError::InvalidInput(format!("invalid origin_pattern: {e}")))?;

        let (dek_rec, plain_dek) = self.ensure_dek(scope, key_scope, now).await?;
        let aad = secret_aad(scope.org_id(), handle, norm_origin.as_str());
        let env = seal_with_dek(&plain_dek, dek_rec.key_id, &aad, value.expose_bytes())?;
        let norm_now = audit::normalize_timestamp(now);
        let secret_id = Uuid::new_v4();

        let meta = scope
            .secrets()
            .put_sealed(NewSecretRecord {
                id: secret_id,
                org_id: scope.org_id(),
                handle: handle.to_string(),
                kind: kind.to_string(),
                value_enc: env.to_bytes(),
                key_id: dek_rec.key_id,
                origin_pattern: norm_origin.as_str().to_string(),
                created_at: norm_now,
            })
            .await?;

        let phmac = vault_audit_hmac(scope, "vault.secret.put", meta.id, None).await?;
        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::from_uuid(actor.as_uuid()),
                action_class: "vault.secret.put".into(),
                payload_hmac: phmac,
                created_at: Some(norm_now),
            })
            .await?;

        Ok(meta)
    }

    pub async fn grant_secret(
        &self,
        scope: &dyn OrgScope,
        secret_id: Uuid,
        bot_id: Uuid,
        granted_by: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<SecretGrantRecord, VaultError> {
        self.grant_secret_for(scope, secret_id, bot_id, granted_by, false, now)
            .await
    }

    /// [`Self::grant_secret`], saying whether the bot may type the secret into fields that show
    /// it.
    pub async fn grant_secret_for(
        &self,
        scope: &dyn OrgScope,
        secret_id: Uuid,
        bot_id: Uuid,
        granted_by: SubjectId,
        any_field: bool,
        now: DateTime<Utc>,
    ) -> Result<SecretGrantRecord, VaultError> {
        let norm_now = audit::normalize_timestamp(now);
        let rec = SecretGrantRecord {
            id: Uuid::new_v4(),
            org_id: scope.org_id(),
            secret_id,
            bot_id,
            granted_by,
            revoked_at: None,
            created_at: norm_now,
            any_field,
        };
        scope.secret_grants().grant(rec.clone()).await?;
        let phmac = vault_audit_hmac(scope, "vault.grant.create", rec.id, Some(bot_id)).await?;
        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::from_uuid(granted_by.as_uuid()),
                action_class: "vault.grant.create".into(),
                payload_hmac: phmac,
                created_at: Some(norm_now),
            })
            .await?;
        Ok(rec)
    }

    pub async fn revoke_secret(
        &self,
        scope: &dyn OrgScope,
        grant_id: Uuid,
        actor: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<bool, VaultError> {
        let norm_now = audit::normalize_timestamp(now);
        let revoked = scope.secret_grants().revoke(grant_id, norm_now).await?;
        if revoked {
            let phmac = vault_audit_hmac(scope, "vault.grant.revoke", grant_id, None).await?;
            scope
                .audit()
                .append(NewAudit {
                    id: None,
                    actor_uuid: ActorId::from_uuid(actor.as_uuid()),
                    action_class: "vault.grant.revoke".into(),
                    payload_hmac: phmac,
                    created_at: Some(norm_now),
                })
                .await?;
        }
        Ok(revoked)
    }

    pub async fn open_secret_by_id(
        &self,
        scope: &dyn OrgScope,
        secret_id: Uuid,
        actor: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<(SecretMetadataRecord, SecretBytes), VaultError> {
        let norm_now = audit::normalize_timestamp(now);
        let (meta, value_enc) = scope
            .secrets()
            .get_sealed_by_id(secret_id)
            .await?
            .ok_or(VaultError::NotFound)?;

        let dek_rec = scope
            .dek_envelopes()
            .get(meta.key_id)
            .await?
            .ok_or(VaultError::NotFound)?;
        if dek_rec.state != DekState::Active.as_db_str() {
            return Err(VaultError::KeyShredded(dek_rec.key_id));
        }

        let ctx = dek_context(
            scope.org_id(),
            &dek_rec.scope,
            dek_rec.subject_id,
            dek_rec.key_id,
        );
        let plain_dek = self
            .backend
            .unwrap_dek(&dek_rec.kek_ref, &dek_rec.wrapped_dek, &ctx)
            .await?;

        let env = Envelope::from_bytes(&value_enc)?;
        if env.key_id != dek_rec.key_id {
            return Err(VaultError::WrongKey);
        }
        let aad = secret_aad(scope.org_id(), &meta.handle, &meta.origin_pattern);
        let secret = open_with_dek(&plain_dek, &aad, &env)?;

        let phmac = vault_audit_hmac(scope, "vault.secret.open", meta.id, None).await?;
        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::from_uuid(actor.as_uuid()),
                action_class: "vault.secret.open".into(),
                payload_hmac: phmac,
                created_at: Some(norm_now),
            })
            .await?;

        Ok((meta, secret))
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    #[test]
    fn dek_context_binds_org_scope_key_and_subject() {
        let (org, sub, key) = (OrgId::new(), SubjectId::new(), Uuid::new_v4());

        let with_subject = dek_context(org, "subject", Some(sub), key);
        assert_eq!(
            with_subject,
            BTreeMap::from([
                ("org_id".to_string(), org.to_string()),
                ("scope".to_string(), "subject".to_string()),
                ("key_id".to_string(), key.to_string()),
                ("subject_id".to_string(), sub.to_string()),
            ])
        );

        let org_wide = dek_context(org, "org", None, key);
        assert_eq!(
            org_wide,
            BTreeMap::from([
                ("org_id".to_string(), org.to_string()),
                ("scope".to_string(), "org".to_string()),
                ("key_id".to_string(), key.to_string()),
            ])
        );
    }

    #[test]
    fn secret_aad_binds_org_handle_and_origin_in_order() {
        let org = OrgId::new();
        let aad = secret_aad(org, "github-token", "https://github.com");
        assert_eq!(
            aad,
            format!("{org}|github-token|https://github.com").into_bytes()
        );
        assert_ne!(aad, secret_aad(org, "https://github.com", "github-token"));
    }
}
