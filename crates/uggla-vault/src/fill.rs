use std::fmt;

use chrono::{DateTime, Utc};
use uggla_core::origin::{normalize_origin, origin_matches};
use uggla_core::{ActorId, SubjectId};
use uggla_store::{NewAudit, OrgScope, audit};
use uuid::Uuid;

use crate::dek::DekState;
use crate::envelope::{Envelope, SecretBytes, open_with_dek};
use crate::error::VaultError;
use crate::grants::{VaultService, dek_context, secret_aad, vault_audit_hmac};

/// Single-use fill release holding the plaintext secret in `ZeroizeOnDrop` memory.
pub struct FillRelease {
    pub handle: String,
    pub bound_origin: String,
    pub nonce: [u8; 16],
    pub secret: SecretBytes,
    /// It may go into a field that shows what is typed. Otherwise only into a password field.
    pub any_field: bool,
}

impl fmt::Debug for FillRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FillRelease")
            .field("handle", &self.handle)
            .field("bound_origin", &self.bound_origin)
            .field("nonce", &hex::encode(self.nonce))
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl VaultService {
    /// Releases a single-use secret for origin-bound fill (`FR-002`, `R4`, `R5`).
    #[allow(clippy::too_many_arguments)]
    pub async fn release_for_fill(
        &self,
        scope: &dyn OrgScope,
        handle: &str,
        bot_id: Uuid,
        current_origin: &str,
        nonce: [u8; 16],
        actor: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<FillRelease, VaultError> {
        let norm_now = audit::normalize_timestamp(now);
        let norm_actual =
            normalize_origin(current_origin).map_err(|e| VaultError::OriginMismatch {
                expected: "valid origin".into(),
                actual: e.to_string(),
            })?;

        let Some((meta, value_enc)) = scope
            .secrets()
            .release_for_fill_ciphertext(handle, bot_id)
            .await?
        else {
            let phmac =
                vault_audit_hmac(scope, "vault.fill.denied_grant", Uuid::nil(), Some(bot_id))
                    .await?;
            let _ = scope
                .audit()
                .append(NewAudit {
                    id: None,
                    actor_uuid: ActorId::from_uuid(actor.as_uuid()),
                    action_class: "vault.fill.denied".into(),
                    payload_hmac: phmac,
                    created_at: Some(norm_now),
                })
                .await;
            return Err(VaultError::GrantDenied(format!(
                "bot {bot_id} has no active grant for handle `{handle}`"
            )));
        };

        if !origin_matches(&meta.origin_pattern, norm_actual.as_str()) {
            let phmac =
                vault_audit_hmac(scope, "vault.fill.denied_origin", meta.id, Some(bot_id)).await?;
            let _ = scope
                .audit()
                .append(NewAudit {
                    id: None,
                    actor_uuid: ActorId::from_uuid(actor.as_uuid()),
                    action_class: "vault.fill.denied".into(),
                    payload_hmac: phmac,
                    created_at: Some(norm_now),
                })
                .await;
            return Err(VaultError::OriginMismatch {
                expected: meta.origin_pattern,
                actual: norm_actual.as_str().to_string(),
            });
        }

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
            .backend()
            .unwrap_dek(&dek_rec.kek_ref, &dek_rec.wrapped_dek, &ctx)
            .await?;

        let env = Envelope::from_bytes(&value_enc)?;
        if env.key_id != dek_rec.key_id {
            return Err(VaultError::WrongKey);
        }
        let aad = secret_aad(scope.org_id(), &meta.handle, &meta.origin_pattern);
        let any_field = scope
            .secret_grants()
            .get_active(meta.id, bot_id)
            .await?
            .is_some_and(|g| g.any_field);
        let secret = open_with_dek(&plain_dek, &aad, &env)?;

        let phmac = vault_audit_hmac(scope, "vault.fill.release", meta.id, Some(bot_id)).await?;
        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::from_uuid(actor.as_uuid()),
                action_class: "vault.fill.release".into(),
                payload_hmac: phmac,
                created_at: Some(norm_now),
            })
            .await?;

        Ok(FillRelease {
            any_field,
            handle: meta.handle,
            bound_origin: meta.origin_pattern,
            nonce,
            secret,
        })
    }
}
