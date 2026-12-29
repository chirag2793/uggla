use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{Row, postgres::PgRow};
use uggla_core::{OrgId, SubjectId};
use uggla_store::audit;
use uggla_store::{
    ApprovalRecord, ApprovalRepo, BudgetRecord, BudgetRepo, BudgetReservationRecord,
    DekEnvelopeRecord, DekEnvelopeRepo, ErasureRepo, ErasureRequestRecord, MediaArtifactRecord,
    MediaArtifactRepo, NewSecretRecord, PolicyRuleRecord, PolicyRuleRepo, SecretGrantRecord,
    SecretGrantRepo, SecretMetadataRecord, SecretRepo, StoreError, TokenMapRecord, TokenMapRepo,
};
use uuid::Uuid;

use crate::{PgOrgScope, begin_scoped_tx, map_sqlx_error};

fn parse_dek_envelope(r: &PgRow) -> DekEnvelopeRecord {
    let sub: Option<Uuid> = r.get("subject_id");
    let shred: Option<DateTime<Utc>> = r.get("shredded_at");
    DekEnvelopeRecord {
        key_id: r.get("key_id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        scope: r.get("scope"),
        subject_id: sub.map(SubjectId::from_uuid),
        wrapped_dek: r.get("wrapped_dek"),
        kek_ref: r.get("kek_ref"),
        state: r.get("state"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
        shredded_at: shred.map(audit::normalize_timestamp),
    }
}

fn parse_secret_meta(r: &PgRow) -> SecretMetadataRecord {
    SecretMetadataRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        handle: r.get("handle"),
        kind: r.get("kind"),
        key_id: r.get("key_id"),
        origin_pattern: r.get("origin_pattern"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    }
}

fn parse_secret_grant(r: &PgRow) -> SecretGrantRecord {
    let rev: Option<DateTime<Utc>> = r.get("revoked_at");
    SecretGrantRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        secret_id: r.get("secret_id"),
        bot_id: r.get("bot_id"),
        granted_by: SubjectId::from_uuid(r.get("granted_by")),
        any_field: r.get("any_field"),
        revoked_at: rev.map(audit::normalize_timestamp),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    }
}

fn parse_policy_rule(r: &PgRow) -> PolicyRuleRecord {
    let exp: Option<DateTime<Utc>> = r.get("expires_at");
    PolicyRuleRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        bot_id: r.get("bot_id"),
        tool_glob: r.get("tool_glob"),
        risk_class: r.get("risk_class"),
        origin_matcher: r.get("origin_matcher"),
        taint_condition: r.get("taint_condition"),
        effect: r.get("effect"),
        taint_safe: r.get("taint_safe"),
        scope: r.get("scope"),
        expires_at: exp.map(audit::normalize_timestamp),
        created_by: SubjectId::from_uuid(r.get("created_by")),
        version: r.get("version"),
    }
}

fn parse_approval(r: &PgRow) -> Result<ApprovalRecord, StoreError> {
    let hash_vec: Vec<u8> = r.get("request_hash");
    let request_hash: [u8; 32] = hash_vec
        .try_into()
        .map_err(|_| StoreError::Backend("invalid request_hash length".into()))?;
    let dec_by: Option<Uuid> = r.get("decided_by");
    let dec_at: Option<DateTime<Utc>> = r.get("decided_at");
    Ok(ApprovalRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        run_id: r.get("run_id"),
        step_no: r.get("step_no"),
        request_hash,
        tool_name: r.get("tool_name"),
        summary: r.get("summary"),
        risk_class: r.get("risk_class"),
        origin: r.get("origin"),
        tainted: r.get("tainted"),
        state: r.get("state"),
        expires_at: audit::normalize_timestamp(r.get("expires_at")),
        decided_by: dec_by.map(SubjectId::from_uuid),
        decided_at: dec_at.map(audit::normalize_timestamp),
        decision_scope: r.get("decision_scope"),
        decision_sig: r.get("decision_sig"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    })
}

fn parse_budget(r: &PgRow) -> BudgetRecord {
    BudgetRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        scope: r.get("scope"),
        scope_id: r.get("scope_id"),
        period: r.get("period"),
        cap_micro_eur: r.get("cap_micro_eur"),
        spent_micro_eur: r.get("spent_micro_eur"),
        reserved_micro_eur: r.get("reserved_micro_eur"),
        on_cap: r.get("on_cap"),
    }
}

fn parse_reservation(r: &PgRow) -> BudgetReservationRecord {
    BudgetReservationRecord {
        id: r.get("id"),
        budget_id: r.get("budget_id"),
        run_id: r.get("run_id"),
        amount_micro_eur: r.get("amount_micro_eur"),
        state: r.get("state"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    }
}

fn parse_erasure(r: &PgRow) -> ErasureRequestRecord {
    let comp: Option<DateTime<Utc>> = r.get("completed_at");
    ErasureRequestRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        subject_id: SubjectId::from_uuid(r.get("subject_id")),
        requested_by: SubjectId::from_uuid(r.get("requested_by")),
        state: r.get("state"),
        tombstone_key: r.get("tombstone_key"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
        completed_at: comp.map(audit::normalize_timestamp),
    }
}

#[async_trait]
impl DekEnvelopeRepo for PgOrgScope {
    async fn upsert(&self, record: DekEnvelopeRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO dek_envelopes
               (key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (key_id) DO UPDATE
               SET wrapped_dek = EXCLUDED.wrapped_dek,
                   kek_ref = EXCLUDED.kek_ref,
                   state = EXCLUDED.state,
                   shredded_at = EXCLUDED.shredded_at",
        )
        .bind(record.key_id)
        .bind(record.org_id.as_uuid())
        .bind(&record.scope)
        .bind(record.subject_id.map(|s| s.as_uuid()))
        .bind(&record.wrapped_dek)
        .bind(&record.kek_ref)
        .bind(&record.state)
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(record.shredded_at.map(audit::normalize_timestamp))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, key_id: Uuid) -> Result<Option<DekEnvelopeRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
             FROM dek_envelopes WHERE key_id = $1",
        )
        .bind(key_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_dek_envelope))
    }

    async fn get_active_for_scope(
        &self,
        scope: &str,
        subject_id: Option<SubjectId>,
    ) -> Result<Option<DekEnvelopeRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = if let Some(sub) = subject_id {
            sqlx::query(
                "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
                 FROM dek_envelopes WHERE scope = $1 AND subject_id = $2 AND state = 'active'
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(scope)
            .bind(sub.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
                 FROM dek_envelopes WHERE scope = $1 AND subject_id IS NULL AND state = 'active'
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(scope)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_dek_envelope))
    }

    async fn list_by_subject(
        &self,
        subject_id: SubjectId,
    ) -> Result<Vec<DekEnvelopeRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
             FROM dek_envelopes WHERE subject_id = $1 ORDER BY created_at ASC",
        )
        .bind(subject_id.as_uuid())
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_dek_envelope).collect())
    }

    async fn shred_subject_keys(
        &self,
        subject_id: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, StoreError> {
        let norm_now = audit::normalize_timestamp(now);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "UPDATE dek_envelopes
             SET wrapped_dek = ''::bytea, state = 'shredded', shredded_at = COALESCE(shredded_at, $2)
             WHERE subject_id = $1
             RETURNING key_id",
        )
        .bind(subject_id.as_uuid())
        .bind(norm_now)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        sqlx::query("DELETE FROM subject_keys WHERE subject_id = $1")
            .bind(subject_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.into_iter().map(|r| r.get("key_id")).collect())
    }

    async fn delete_resurrected_dek(
        &self,
        key_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let norm_now = audit::normalize_timestamp(now);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "UPDATE dek_envelopes
             SET wrapped_dek = ''::bytea, state = 'shredded', shredded_at = COALESCE(shredded_at, $2)
             WHERE key_id = $1 AND state = 'active'
             RETURNING subject_id",
        )
        .bind(key_id)
        .bind(norm_now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        if let Some(r) = row {
            let sub: Option<Uuid> = r.get("subject_id");
            if let Some(sub_id) = sub {
                sqlx::query("DELETE FROM subject_keys WHERE subject_id = $1")
                    .bind(sub_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
            }
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(true);
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(false)
    }
}

#[async_trait]
impl SecretRepo for PgOrgScope {
    async fn put_sealed(
        &self,
        record: NewSecretRecord,
    ) -> Result<SecretMetadataRecord, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let created_at = audit::normalize_timestamp(record.created_at);
        let row = sqlx::query(
            "INSERT INTO secrets (id, org_id, handle, kind, value_enc, key_id, origin_pattern, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (org_id, handle) DO UPDATE
               SET kind = EXCLUDED.kind,
                   value_enc = EXCLUDED.value_enc,
                   key_id = EXCLUDED.key_id,
                   origin_pattern = EXCLUDED.origin_pattern
             RETURNING id, org_id, handle, kind, key_id, origin_pattern, created_at",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(&record.handle)
        .bind(&record.kind)
        .bind(&record.value_enc)
        .bind(record.key_id)
        .bind(&record.origin_pattern)
        .bind(created_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(parse_secret_meta(&row))
    }

    async fn get_by_handle(
        &self,
        handle: &str,
    ) -> Result<Option<SecretMetadataRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at
             FROM secrets WHERE handle = $1",
        )
        .bind(handle)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_secret_meta))
    }

    async fn get(&self, id: Uuid) -> Result<Option<SecretMetadataRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at
             FROM secrets WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_secret_meta))
    }

    async fn list(&self) -> Result<Vec<SecretMetadataRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at
             FROM secrets ORDER BY handle ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_secret_meta).collect())
    }

    async fn list_granted_to_bot(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<SecretMetadataRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT s.id, s.org_id, s.handle, s.kind, s.key_id, s.origin_pattern, s.created_at
             FROM secrets s
             WHERE EXISTS (SELECT 1 FROM secret_grants g
                           WHERE g.secret_id = s.id AND g.bot_id = $1 AND g.revoked_at IS NULL)
             ORDER BY s.handle ASC",
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_secret_meta).collect())
    }

    async fn delete(&self, id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM secrets WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn release_for_fill_ciphertext(
        &self,
        handle: &str,
        bot_id: Uuid,
    ) -> Result<Option<(SecretMetadataRecord, Vec<u8>)>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT s.id, s.org_id, s.handle, s.kind, s.key_id, s.origin_pattern, s.created_at, s.value_enc
             FROM secrets s
             INNER JOIN secret_grants g ON g.secret_id = s.id
             WHERE s.handle = $1 AND g.bot_id = $2 AND g.revoked_at IS NULL
             ORDER BY g.created_at DESC LIMIT 1",
        )
        .bind(handle)
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| {
            let meta = parse_secret_meta(&r);
            let value_enc: Vec<u8> = r.get("value_enc");
            (meta, value_enc)
        }))
    }

    async fn get_sealed_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<(SecretMetadataRecord, Vec<u8>)>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at, value_enc
             FROM secrets WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| {
            let meta = parse_secret_meta(&r);
            let value_enc: Vec<u8> = r.get("value_enc");
            (meta, value_enc)
        }))
    }
}

#[async_trait]
impl SecretGrantRepo for PgOrgScope {
    async fn grant(&self, record: SecretGrantRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO secret_grants (id, org_id, secret_id, bot_id, granted_by, revoked_at, created_at, any_field)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.secret_id)
        .bind(record.bot_id)
        .bind(record.granted_by.as_uuid())
        .bind(record.revoked_at.map(audit::normalize_timestamp))
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(record.any_field)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_active(
        &self,
        secret_id: Uuid,
        bot_id: Uuid,
    ) -> Result<Option<SecretGrantRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, secret_id, bot_id, granted_by, revoked_at, created_at, any_field
             FROM secret_grants
             WHERE secret_id = $1 AND bot_id = $2 AND revoked_at IS NULL
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(secret_id)
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_secret_grant))
    }

    async fn list_for_secret(&self, secret_id: Uuid) -> Result<Vec<SecretGrantRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, secret_id, bot_id, granted_by, revoked_at, created_at, any_field
             FROM secret_grants WHERE secret_id = $1 ORDER BY created_at ASC",
        )
        .bind(secret_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_secret_grant).collect())
    }

    async fn revoke(&self, grant_id: Uuid, now: DateTime<Utc>) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE secret_grants SET revoked_at = $2 WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(grant_id)
        .bind(audit::normalize_timestamp(now))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl PolicyRuleRepo for PgOrgScope {
    async fn upsert(&self, record: PolicyRuleRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO policy_rules
               (id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                effect, taint_safe, scope, expires_at, created_by, version)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
             ON CONFLICT (id) DO UPDATE
               SET bot_id = EXCLUDED.bot_id,
                   tool_glob = EXCLUDED.tool_glob,
                   risk_class = EXCLUDED.risk_class,
                   origin_matcher = EXCLUDED.origin_matcher,
                   taint_condition = EXCLUDED.taint_condition,
                   effect = EXCLUDED.effect,
                   taint_safe = EXCLUDED.taint_safe,
                   scope = EXCLUDED.scope,
                   expires_at = EXCLUDED.expires_at,
                   version = EXCLUDED.version",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.bot_id)
        .bind(&record.tool_glob)
        .bind(&record.risk_class)
        .bind(&record.origin_matcher)
        .bind(&record.taint_condition)
        .bind(&record.effect)
        .bind(record.taint_safe)
        .bind(&record.scope)
        .bind(record.expires_at.map(audit::normalize_timestamp))
        .bind(record.created_by.as_uuid())
        .bind(record.version)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_applicable(
        &self,
        bot_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Vec<PolicyRuleRecord>, StoreError> {
        let norm_now = audit::normalize_timestamp(now);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = if let Some(bid) = bot_id {
            sqlx::query(
                "SELECT id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                        effect, taint_safe, scope, expires_at, created_by, version
                 FROM policy_rules
                 WHERE (bot_id IS NULL OR bot_id = $1)
                   AND (expires_at IS NULL OR expires_at > $2)
                 ORDER BY version DESC, id ASC",
            )
            .bind(bid)
            .bind(norm_now)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                        effect, taint_safe, scope, expires_at, created_by, version
                 FROM policy_rules
                 WHERE bot_id IS NULL
                   AND (expires_at IS NULL OR expires_at > $1)
                 ORDER BY version DESC, id ASC",
            )
            .bind(norm_now)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_policy_rule).collect())
    }

    async fn list(&self) -> Result<Vec<PolicyRuleRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                    effect, taint_safe, scope, expires_at, created_by, version
             FROM policy_rules ORDER BY version DESC, id ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_policy_rule).collect())
    }

    async fn delete(&self, id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM policy_rules WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl ApprovalRepo for PgOrgScope {
    async fn create(&self, record: ApprovalRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO approvals
               (id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.run_id)
        .bind(record.step_no)
        .bind(record.request_hash.as_slice())
        .bind(&record.summary)
        .bind(&record.risk_class)
        .bind(&record.origin)
        .bind(record.tainted)
        .bind(&record.state)
        .bind(audit::normalize_timestamp(record.expires_at))
        .bind(record.decided_by.map(|s| s.as_uuid()))
        .bind(record.decided_at.map(audit::normalize_timestamp))
        .bind(&record.decision_scope)
        .bind(&record.decision_sig)
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(&record.tool_name)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<ApprovalRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_approval).transpose()
    }

    async fn list_pending(&self) -> Result<Vec<ApprovalRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals WHERE state = 'pending' ORDER BY created_at ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_approval).collect()
    }

    async fn list_by_run(&self, run_id: Uuid) -> Result<Vec<ApprovalRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals WHERE run_id = $1 ORDER BY step_no ASC, created_at ASC",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_approval).collect()
    }

    async fn list_decided_since(
        &self,
        since: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ApprovalRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals
             WHERE decided_at IS NOT NULL AND decided_at >= $1
             ORDER BY decided_at DESC LIMIT $2",
        )
        .bind(audit::normalize_timestamp(since))
        .bind(i64::from(limit))
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_approval).collect()
    }

    async fn decide(
        &self,
        id: Uuid,
        state: &str,
        decided_by: SubjectId,
        decided_at: DateTime<Utc>,
        decision_scope: &str,
        decision_sig: &[u8],
        expected_request_hash: &[u8; 32],
    ) -> Result<ApprovalRecord, StoreError> {
        let norm_at = audit::normalize_timestamp(decided_at);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "UPDATE approvals
             SET state = $2,
                 decided_by = $3,
                 decided_at = $4,
                 decision_scope = $5,
                 decision_sig = $6
             WHERE id = $1
               AND state = 'pending'
               AND request_hash = $7
               AND expires_at > $4
             RETURNING id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                       state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name",
        )
        .bind(id)
        .bind(state)
        .bind(decided_by.as_uuid())
        .bind(norm_at)
        .bind(decision_scope)
        .bind(decision_sig)
        .bind(expected_request_hash.as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(r) = row else {
            return Err(StoreError::Conflict(
                "approval is not pending, expired, or request_hash mismatched".into(),
            ));
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        parse_approval(&r)
    }

    async fn expire_overdue(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE approvals SET state = 'expired' WHERE state = 'pending' AND expires_at <= $1",
        )
        .bind(audit::normalize_timestamp(now))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}

#[async_trait]
impl TokenMapRepo for PgOrgScope {
    async fn upsert(&self, record: TokenMapRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO token_maps (run_id, org_id, map_enc, key_id, expires_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (run_id) DO UPDATE
               SET map_enc = EXCLUDED.map_enc,
                   key_id = EXCLUDED.key_id,
                   expires_at = EXCLUDED.expires_at",
        )
        .bind(record.run_id)
        .bind(record.org_id.as_uuid())
        .bind(&record.map_enc)
        .bind(record.key_id)
        .bind(audit::normalize_timestamp(record.expires_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, run_id: Uuid) -> Result<Option<TokenMapRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT run_id, org_id, map_enc, key_id, expires_at FROM token_maps WHERE run_id = $1",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| TokenMapRecord {
            run_id: r.get("run_id"),
            org_id: OrgId::from_uuid(r.get("org_id")),
            map_enc: r.get("map_enc"),
            key_id: r.get("key_id"),
            expires_at: audit::normalize_timestamp(r.get("expires_at")),
        }))
    }

    async fn purge_expired(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM token_maps WHERE expires_at <= $1")
            .bind(audit::normalize_timestamp(now))
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}

impl PgOrgScope {
    /// Holds money on a budget; `over_cap` allows passing its cap.
    #[allow(clippy::too_many_arguments)]
    async fn hold_budget(
        &self,
        budget_id: Uuid,
        run_id: Uuid,
        reservation_id: Uuid,
        amount_micro_eur: i64,
        now: DateTime<Utc>,
        over_cap: bool,
    ) -> Result<BudgetReservationRecord, StoreError> {
        if amount_micro_eur < 0 {
            return Err(StoreError::Constraint("negative budget reservation".into()));
        }
        let norm_now = audit::normalize_timestamp(now);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let upd = sqlx::query(
            "UPDATE budgets
             SET reserved_micro_eur = reserved_micro_eur + $2
             WHERE id = $1
               AND ($3 OR spent_micro_eur + reserved_micro_eur + $2 <= cap_micro_eur)",
        )
        .bind(budget_id)
        .bind(amount_micro_eur)
        .bind(over_cap)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        if upd.rows_affected() == 0 {
            return Err(if over_cap {
                StoreError::NotFound
            } else {
                StoreError::Conflict("budget_cap_exceeded".into())
            });
        }

        let row = sqlx::query(
            "INSERT INTO budget_reservations (id, budget_id, run_id, amount_micro_eur, state, created_at)
             VALUES ($1, $2, $3, $4, 'held', $5)
             RETURNING id, budget_id, run_id, amount_micro_eur, state, created_at",
        )
        .bind(reservation_id)
        .bind(budget_id)
        .bind(run_id)
        .bind(amount_micro_eur)
        .bind(norm_now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(parse_reservation(&row))
    }
}

#[async_trait]
impl BudgetRepo for PgOrgScope {
    async fn upsert(&self, record: BudgetRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO budgets
               (id, org_id, scope, scope_id, period, cap_micro_eur, spent_micro_eur, reserved_micro_eur, on_cap)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (id) DO UPDATE
               SET cap_micro_eur = EXCLUDED.cap_micro_eur,
                   on_cap = EXCLUDED.on_cap",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(&record.scope)
        .bind(record.scope_id)
        .bind(&record.period)
        .bind(record.cap_micro_eur)
        .bind(record.spent_micro_eur)
        .bind(record.reserved_micro_eur)
        .bind(&record.on_cap)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<BudgetRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, scope, scope_id, period, cap_micro_eur, spent_micro_eur, reserved_micro_eur, on_cap
             FROM budgets WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_budget))
    }

    async fn list(&self) -> Result<Vec<BudgetRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, scope, scope_id, period, cap_micro_eur, spent_micro_eur, reserved_micro_eur, on_cap
             FROM budgets ORDER BY id ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_budget).collect())
    }

    async fn reserve(
        &self,
        budget_id: Uuid,
        run_id: Uuid,
        reservation_id: Uuid,
        amount_micro_eur: i64,
        now: DateTime<Utc>,
    ) -> Result<BudgetReservationRecord, StoreError> {
        self.hold_budget(
            budget_id,
            run_id,
            reservation_id,
            amount_micro_eur,
            now,
            false,
        )
        .await
    }

    async fn reserve_over_cap(
        &self,
        budget_id: Uuid,
        run_id: Uuid,
        reservation_id: Uuid,
        amount_micro_eur: i64,
        now: DateTime<Utc>,
    ) -> Result<BudgetReservationRecord, StoreError> {
        self.hold_budget(
            budget_id,
            run_id,
            reservation_id,
            amount_micro_eur,
            now,
            true,
        )
        .await
    }

    async fn settle(
        &self,
        reservation_id: Uuid,
        actual_micro_eur: i64,
    ) -> Result<BudgetReservationRecord, StoreError> {
        if actual_micro_eur < 0 {
            return Err(StoreError::Constraint("negative actual spend".into()));
        }
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res_row = sqlx::query(
            "UPDATE budget_reservations
             SET state = 'settled'
             WHERE id = $1 AND state = 'held'
             RETURNING id, budget_id, run_id, amount_micro_eur, state, created_at",
        )
        .bind(reservation_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(r) = res_row else {
            return Err(StoreError::Conflict(
                "reservation not found or already settled/released".into(),
            ));
        };
        let rec = parse_reservation(&r);
        sqlx::query(
            "UPDATE budgets
             SET reserved_micro_eur = GREATEST(0, reserved_micro_eur - $2),
                 spent_micro_eur = spent_micro_eur + $3
             WHERE id = $1",
        )
        .bind(rec.budget_id)
        .bind(rec.amount_micro_eur)
        .bind(actual_micro_eur)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rec)
    }

    async fn release(&self, reservation_id: Uuid) -> Result<BudgetReservationRecord, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res_row = sqlx::query(
            "UPDATE budget_reservations
             SET state = 'released'
             WHERE id = $1 AND state = 'held'
             RETURNING id, budget_id, run_id, amount_micro_eur, state, created_at",
        )
        .bind(reservation_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(r) = res_row else {
            return Err(StoreError::Conflict(
                "reservation not found or not held".into(),
            ));
        };
        let rec = parse_reservation(&r);
        sqlx::query(
            "UPDATE budgets
             SET reserved_micro_eur = GREATEST(0, reserved_micro_eur - $2)
             WHERE id = $1",
        )
        .bind(rec.budget_id)
        .bind(rec.amount_micro_eur)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rec)
    }

    async fn list_reservations(
        &self,
        budget_id: Uuid,
    ) -> Result<Vec<BudgetReservationRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, budget_id, run_id, amount_micro_eur, state, created_at
             FROM budget_reservations WHERE budget_id = $1 ORDER BY created_at ASC",
        )
        .bind(budget_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_reservation).collect())
    }
}

#[async_trait]
impl ErasureRepo for PgOrgScope {
    async fn create(&self, record: ErasureRequestRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO erasure_requests
               (id, org_id, subject_id, requested_by, state, tombstone_key, created_at, completed_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.subject_id.as_uuid())
        .bind(record.requested_by.as_uuid())
        .bind(&record.state)
        .bind(&record.tombstone_key)
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(record.completed_at.map(audit::normalize_timestamp))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<ErasureRequestRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, subject_id, requested_by, state, tombstone_key, created_at, completed_at
             FROM erasure_requests WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_erasure))
    }

    async fn update_state(
        &self,
        id: Uuid,
        state: &str,
        tombstone_key: Option<&str>,
        completed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE erasure_requests
             SET state = $2,
                 tombstone_key = COALESCE($3, tombstone_key),
                 completed_at = COALESCE($4, completed_at)
             WHERE id = $1",
        )
        .bind(id)
        .bind(state)
        .bind(tombstone_key)
        .bind(completed_at.map(audit::normalize_timestamp))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_incomplete(&self) -> Result<Vec<ErasureRequestRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, subject_id, requested_by, state, tombstone_key, created_at, completed_at
             FROM erasure_requests WHERE state != 'done' ORDER BY created_at ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows.iter().map(parse_erasure).collect())
    }

    async fn mark_subject_tombstoned(
        &self,
        subject_id: SubjectId,
    ) -> Result<(u64, u64, u64), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let m = sqlx::query("UPDATE messages SET tombstoned = true WHERE subject_id = $1")
            .bind(subject_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .rows_affected();
        let s = sqlx::query("UPDATE sessions SET tombstoned = true WHERE subject_id = $1")
            .bind(subject_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .rows_affected();
        let a = sqlx::query("UPDATE media_artifacts SET tombstoned = true WHERE subject_id = $1")
            .bind(subject_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .rows_affected();
        sqlx::query(
            "DELETE FROM background_tasks WHERE parent_session_id IN
             (SELECT id FROM sessions WHERE subject_id = $1)",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let _mem = sqlx::query(
            "UPDATE memories SET tombstoned = true, status = 'deleted', embedding = NULL WHERE subject_id = $1",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok((m, s, a))
    }

    async fn compact_tombstoned(
        &self,
        subject_id: SubjectId,
        batch_limit: u32,
    ) -> Result<u64, StoreError> {
        let limit = batch_limit.max(1) as i64;
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let mut deleted = 0u64;

        deleted += sqlx::query(
            "DELETE FROM token_maps WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM media_artifacts WHERE id IN (
               SELECT id FROM media_artifacts
               WHERE subject_id = $1 AND tombstoned = true
               LIMIT $2
             )",
        )
        .bind(subject_id.as_uuid())
        .bind(limit)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM messages WHERE id IN (
               SELECT id FROM messages
               WHERE subject_id = $1 AND tombstoned = true
               LIMIT $2
             )",
        )
        .bind(subject_id.as_uuid())
        .bind(limit)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        // Remove dependent run child rows + runs + sessions for tombstoned sessions with no remaining messages
        deleted += sqlx::query(
            "DELETE FROM session_notes WHERE session_id IN (
               SELECT s.id FROM sessions s WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM run_steps WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM approvals WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM budget_reservations WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE usage_records SET run_id = NULL WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE routine_fires SET run_id = NULL WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE event_deliveries SET run_id = NULL WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE memories SET source_run = NULL WHERE source_run IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.subject_id = $1 AND s.tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM memories WHERE id IN (
               SELECT id FROM memories
               WHERE subject_id = $1 AND tombstoned = true
               LIMIT $2
             )",
        )
        .bind(subject_id.as_uuid())
        .bind(limit)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query("DELETE FROM teach_recordings WHERE recorded_by = $1")
            .bind(subject_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM runs WHERE session_id IN (
               SELECT id FROM sessions WHERE subject_id = $1 AND tombstoned = true
             )",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM sessions
             WHERE subject_id = $1 AND tombstoned = true
               AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.session_id = sessions.id)",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(deleted)
    }
}

#[async_trait]
impl MediaArtifactRepo for PgOrgScope {
    async fn insert(&self, record: MediaArtifactRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO media_artifacts
               (id, org_id, subject_id, session_id, s3_key, resource_kind, created_at, tombstoned)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.subject_id.as_uuid())
        .bind(record.session_id)
        .bind(&record.s3_key)
        .bind(&record.resource_kind)
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(record.tombstoned)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_expired(
        &self,
        resource_kind: &str,
        cutoff: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<MediaArtifactRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, subject_id, session_id, s3_key, resource_kind, created_at, tombstoned
             FROM media_artifacts
             WHERE resource_kind = $1 AND created_at <= $2
             ORDER BY created_at ASC LIMIT $3",
        )
        .bind(resource_kind)
        .bind(audit::normalize_timestamp(cutoff))
        .bind(limit.max(1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| MediaArtifactRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                subject_id: SubjectId::from_uuid(r.get("subject_id")),
                session_id: r.get("session_id"),
                s3_key: r.get("s3_key"),
                resource_kind: r.get("resource_kind"),
                created_at: audit::normalize_timestamp(r.get("created_at")),
                tombstoned: r.get("tombstoned"),
            })
            .collect())
    }

    async fn delete_by_ids(&self, ids: &[Uuid]) -> Result<u64, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM media_artifacts WHERE id = ANY($1)")
            .bind(ids)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}
