use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{Row, sqlite::SqliteRow};
use uggla_core::{OrgId, SubjectId};
use uggla_store::audit;
use uggla_store::{
    ApprovalRecord, ApprovalRepo, BudgetRecord, BudgetRepo, BudgetReservationRecord,
    DekEnvelopeRecord, DekEnvelopeRepo, ErasureRepo, ErasureRequestRecord, MediaArtifactRecord,
    MediaArtifactRepo, NewSecretRecord, PolicyRuleRecord, PolicyRuleRepo, SecretGrantRecord,
    SecretGrantRepo, SecretMetadataRecord, SecretRepo, StoreError, TokenMapRecord, TokenMapRepo,
};
use uuid::Uuid;

use crate::{SqliteOrgScope, map_sqlx_error, parse_rfc3339_utc, parse_uuid_blob};

fn parse_opt_uuid(bytes: Option<Vec<u8>>) -> Result<Option<Uuid>, StoreError> {
    bytes.as_deref().map(parse_uuid_blob).transpose()
}

fn parse_dek_envelope(r: &SqliteRow) -> Result<DekEnvelopeRecord, StoreError> {
    let key_b: Vec<u8> = r.get("key_id");
    let org_b: Vec<u8> = r.get("org_id");
    let sub_b: Option<Vec<u8>> = r.get("subject_id");
    let cr_s: String = r.get("created_at");
    let sh_s: Option<String> = r.get("shredded_at");
    Ok(DekEnvelopeRecord {
        key_id: parse_uuid_blob(&key_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        scope: r.get("scope"),
        subject_id: parse_opt_uuid(sub_b)?.map(SubjectId::from_uuid),
        wrapped_dek: r.get("wrapped_dek"),
        kek_ref: r.get("kek_ref"),
        state: r.get("state"),
        created_at: parse_rfc3339_utc(&cr_s)?,
        shredded_at: sh_s.as_deref().map(parse_rfc3339_utc).transpose()?,
    })
}

fn parse_secret_meta(r: &SqliteRow) -> Result<SecretMetadataRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let key_b: Vec<u8> = r.get("key_id");
    let cr_s: String = r.get("created_at");
    Ok(SecretMetadataRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        handle: r.get("handle"),
        kind: r.get("kind"),
        key_id: parse_uuid_blob(&key_b)?,
        origin_pattern: r.get("origin_pattern"),
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

fn parse_secret_grant(r: &SqliteRow) -> Result<SecretGrantRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let sec_b: Vec<u8> = r.get("secret_id");
    let bot_b: Vec<u8> = r.get("bot_id");
    let gb_b: Vec<u8> = r.get("granted_by");
    let rev_s: Option<String> = r.get("revoked_at");
    let cr_s: String = r.get("created_at");
    Ok(SecretGrantRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        secret_id: parse_uuid_blob(&sec_b)?,
        bot_id: parse_uuid_blob(&bot_b)?,
        granted_by: SubjectId::from_uuid(parse_uuid_blob(&gb_b)?),
        any_field: r.get("any_field"),
        revoked_at: rev_s.as_deref().map(parse_rfc3339_utc).transpose()?,
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

fn parse_policy_rule(r: &SqliteRow) -> Result<PolicyRuleRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let bot_b: Option<Vec<u8>> = r.get("bot_id");
    let cb_b: Vec<u8> = r.get("created_by");
    let ts_i: i64 = r.get("taint_safe");
    let exp_s: Option<String> = r.get("expires_at");
    let ver_i: i64 = r.get("version");
    Ok(PolicyRuleRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        bot_id: parse_opt_uuid(bot_b)?,
        tool_glob: r.get("tool_glob"),
        risk_class: r.get("risk_class"),
        origin_matcher: r.get("origin_matcher"),
        taint_condition: r.get("taint_condition"),
        effect: r.get("effect"),
        taint_safe: ts_i != 0,
        scope: r.get("scope"),
        expires_at: exp_s.as_deref().map(parse_rfc3339_utc).transpose()?,
        created_by: SubjectId::from_uuid(parse_uuid_blob(&cb_b)?),
        version: ver_i as i32,
    })
}

fn parse_approval(r: &SqliteRow) -> Result<ApprovalRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let run_b: Vec<u8> = r.get("run_id");
    let step_i: i64 = r.get("step_no");
    let hash_vec: Vec<u8> = r.get("request_hash");
    let request_hash: [u8; 32] = hash_vec
        .try_into()
        .map_err(|_| StoreError::Backend("invalid request_hash length".into()))?;
    let tainted_i: i64 = r.get("tainted");
    let exp_s: String = r.get("expires_at");
    let dec_by_b: Option<Vec<u8>> = r.get("decided_by");
    let dec_at_s: Option<String> = r.get("decided_at");
    let cr_s: String = r.get("created_at");
    Ok(ApprovalRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        run_id: parse_uuid_blob(&run_b)?,
        step_no: step_i as i32,
        request_hash,
        tool_name: r.get("tool_name"),
        summary: r.get("summary"),
        risk_class: r.get("risk_class"),
        origin: r.get("origin"),
        tainted: tainted_i != 0,
        state: r.get("state"),
        expires_at: parse_rfc3339_utc(&exp_s)?,
        decided_by: parse_opt_uuid(dec_by_b)?.map(SubjectId::from_uuid),
        decided_at: dec_at_s.as_deref().map(parse_rfc3339_utc).transpose()?,
        decision_scope: r.get("decision_scope"),
        decision_sig: r.get("decision_sig"),
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

fn parse_budget(r: &SqliteRow) -> Result<BudgetRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let scope_b: Option<Vec<u8>> = r.get("scope_id");
    Ok(BudgetRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        scope: r.get("scope"),
        scope_id: parse_opt_uuid(scope_b)?,
        period: r.get("period"),
        cap_micro_eur: r.get("cap_micro_eur"),
        spent_micro_eur: r.get("spent_micro_eur"),
        reserved_micro_eur: r.get("reserved_micro_eur"),
        on_cap: r.get("on_cap"),
    })
}

fn parse_reservation(r: &SqliteRow) -> Result<BudgetReservationRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let bud_b: Vec<u8> = r.get("budget_id");
    let run_b: Vec<u8> = r.get("run_id");
    let cr_s: String = r.get("created_at");
    Ok(BudgetReservationRecord {
        id: parse_uuid_blob(&id_b)?,
        budget_id: parse_uuid_blob(&bud_b)?,
        run_id: parse_uuid_blob(&run_b)?,
        amount_micro_eur: r.get("amount_micro_eur"),
        state: r.get("state"),
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

fn parse_erasure(r: &SqliteRow) -> Result<ErasureRequestRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let sub_b: Vec<u8> = r.get("subject_id");
    let req_b: Vec<u8> = r.get("requested_by");
    let cr_s: String = r.get("created_at");
    let comp_s: Option<String> = r.get("completed_at");
    Ok(ErasureRequestRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        subject_id: SubjectId::from_uuid(parse_uuid_blob(&sub_b)?),
        requested_by: SubjectId::from_uuid(parse_uuid_blob(&req_b)?),
        state: r.get("state"),
        tombstone_key: r.get("tombstone_key"),
        created_at: parse_rfc3339_utc(&cr_s)?,
        completed_at: comp_s.as_deref().map(parse_rfc3339_utc).transpose()?,
    })
}

#[async_trait]
impl DekEnvelopeRepo for SqliteOrgScope {
    async fn upsert(&self, record: DekEnvelopeRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO dek_envelopes
               (key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (key_id) DO UPDATE
               SET wrapped_dek = excluded.wrapped_dek,
                   kek_ref = excluded.kek_ref,
                   state = excluded.state,
                   shredded_at = excluded.shredded_at",
        )
        .bind(record.key_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.scope)
        .bind(record.subject_id.map(|s| s.as_uuid().as_bytes().to_vec()))
        .bind(&record.wrapped_dek)
        .bind(&record.kek_ref)
        .bind(&record.state)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(record.shredded_at.map(audit::format_timestamp_rfc3339))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, key_id: Uuid) -> Result<Option<DekEnvelopeRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
             FROM dek_envelopes WHERE org_id = ?1 AND key_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(key_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_dek_envelope).transpose()
    }

    async fn get_active_for_scope(
        &self,
        scope: &str,
        subject_id: Option<SubjectId>,
    ) -> Result<Option<DekEnvelopeRecord>, StoreError> {
        let row = if let Some(sub) = subject_id {
            sqlx::query(
                "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
                 FROM dek_envelopes
                 WHERE org_id = ?1 AND scope = ?2 AND subject_id = ?3 AND state = 'active'
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(scope)
            .bind(sub.as_uuid().as_bytes().as_slice())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
                 FROM dek_envelopes
                 WHERE org_id = ?1 AND scope = ?2 AND subject_id IS NULL AND state = 'active'
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(scope)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        };
        row.as_ref().map(parse_dek_envelope).transpose()
    }

    async fn list_by_subject(
        &self,
        subject_id: SubjectId,
    ) -> Result<Vec<DekEnvelopeRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT key_id, org_id, scope, subject_id, wrapped_dek, kek_ref, state, created_at, shredded_at
             FROM dek_envelopes WHERE org_id = ?1 AND subject_id = ?2 ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_dek_envelope).collect()
    }

    async fn shred_subject_keys(
        &self,
        subject_id: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, StoreError> {
        let _guard = self.append_lock.lock().await;
        let now_str = audit::format_timestamp_rfc3339(now);
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let rows =
            sqlx::query("SELECT key_id FROM dek_envelopes WHERE org_id = ?1 AND subject_id = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(subject_id.as_uuid().as_bytes().as_slice())
                .fetch_all(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;

        sqlx::query(
            "UPDATE dek_envelopes
             SET wrapped_dek = X'', state = 'shredded', shredded_at = COALESCE(shredded_at, ?3)
             WHERE org_id = ?1 AND subject_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        sqlx::query("DELETE FROM subject_keys WHERE org_id = ?1 AND subject_id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(subject_id.as_uuid().as_bytes().as_slice())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

        tx.commit().await.map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let b: Vec<u8> = r.get("key_id");
                parse_uuid_blob(&b)
            })
            .collect()
    }

    async fn delete_resurrected_dek(
        &self,
        key_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let now_str = audit::format_timestamp_rfc3339(now);
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let row = sqlx::query(
            "SELECT subject_id FROM dek_envelopes WHERE org_id = ?1 AND key_id = ?2 AND state = 'active'",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(key_id.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(r) = row else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(false);
        };
        let sub_b: Option<Vec<u8>> = r.get("subject_id");
        sqlx::query(
            "UPDATE dek_envelopes
             SET wrapped_dek = X'', state = 'shredded', shredded_at = COALESCE(shredded_at, ?3)
             WHERE org_id = ?1 AND key_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(key_id.as_bytes().as_slice())
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        if let Some(sb) = sub_b {
            sqlx::query("DELETE FROM subject_keys WHERE org_id = ?1 AND subject_id = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(sb.as_slice())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }
}

#[async_trait]
impl SecretRepo for SqliteOrgScope {
    async fn put_sealed(
        &self,
        record: NewSecretRecord,
    ) -> Result<SecretMetadataRecord, StoreError> {
        let _guard = self.append_lock.lock().await;
        let created_str = audit::format_timestamp_rfc3339(record.created_at);
        sqlx::query(
            "INSERT INTO secrets (id, org_id, handle, kind, value_enc, key_id, origin_pattern, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (org_id, handle) DO UPDATE
               SET kind = excluded.kind,
                   value_enc = excluded.value_enc,
                   key_id = excluded.key_id,
                   origin_pattern = excluded.origin_pattern",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.handle)
        .bind(&record.kind)
        .bind(&record.value_enc)
        .bind(record.key_id.as_bytes().as_slice())
        .bind(&record.origin_pattern)
        .bind(&created_str)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        self.get_by_handle(&record.handle)
            .await?
            .ok_or(StoreError::NotFound)
    }

    async fn get_by_handle(
        &self,
        handle: &str,
    ) -> Result<Option<SecretMetadataRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at
             FROM secrets WHERE org_id = ?1 AND handle = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(handle)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_secret_meta).transpose()
    }

    async fn get(&self, id: Uuid) -> Result<Option<SecretMetadataRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at
             FROM secrets WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_secret_meta).transpose()
    }

    async fn list(&self) -> Result<Vec<SecretMetadataRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at
             FROM secrets WHERE org_id = ?1 ORDER BY handle ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_secret_meta).collect()
    }

    async fn list_granted_to_bot(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<SecretMetadataRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT s.id, s.org_id, s.handle, s.kind, s.key_id, s.origin_pattern, s.created_at
             FROM secrets s
             WHERE s.org_id = ?1
               AND EXISTS (SELECT 1 FROM secret_grants g
                           WHERE g.secret_id = s.id AND g.org_id = ?1
                             AND g.bot_id = ?2 AND g.revoked_at IS NULL)
             ORDER BY s.handle ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_secret_meta).collect()
    }

    async fn delete(&self, id: Uuid) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query("DELETE FROM secrets WHERE org_id = ?1 AND id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(id.as_bytes().as_slice())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn release_for_fill_ciphertext(
        &self,
        handle: &str,
        bot_id: Uuid,
    ) -> Result<Option<(SecretMetadataRecord, Vec<u8>)>, StoreError> {
        let row = sqlx::query(
            "SELECT s.id, s.org_id, s.handle, s.kind, s.key_id, s.origin_pattern, s.created_at, s.value_enc
             FROM secrets s
             INNER JOIN secret_grants g ON g.secret_id = s.id
             WHERE s.org_id = ?1 AND s.handle = ?2 AND g.org_id = ?1 AND g.bot_id = ?3 AND g.revoked_at IS NULL
             ORDER BY g.created_at DESC LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(handle)
        .bind(bot_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let meta = parse_secret_meta(&r)?;
            let value_enc: Vec<u8> = r.get("value_enc");
            Ok((meta, value_enc))
        })
        .transpose()
    }

    async fn get_sealed_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<(SecretMetadataRecord, Vec<u8>)>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, handle, kind, key_id, origin_pattern, created_at, value_enc
             FROM secrets WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let meta = parse_secret_meta(&r)?;
            let value_enc: Vec<u8> = r.get("value_enc");
            Ok((meta, value_enc))
        })
        .transpose()
    }
}

#[async_trait]
impl SecretGrantRepo for SqliteOrgScope {
    async fn grant(&self, record: SecretGrantRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO secret_grants (id, org_id, secret_id, bot_id, granted_by, revoked_at, created_at, any_field)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.secret_id.as_bytes().as_slice())
        .bind(record.bot_id.as_bytes().as_slice())
        .bind(record.granted_by.as_uuid().as_bytes().as_slice())
        .bind(record.revoked_at.map(audit::format_timestamp_rfc3339))
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(record.any_field)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_active(
        &self,
        secret_id: Uuid,
        bot_id: Uuid,
    ) -> Result<Option<SecretGrantRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, secret_id, bot_id, granted_by, revoked_at, created_at, any_field
             FROM secret_grants
             WHERE org_id = ?1 AND secret_id = ?2 AND bot_id = ?3 AND revoked_at IS NULL
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(secret_id.as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_secret_grant).transpose()
    }

    async fn list_for_secret(&self, secret_id: Uuid) -> Result<Vec<SecretGrantRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, secret_id, bot_id, granted_by, revoked_at, created_at, any_field
             FROM secret_grants WHERE org_id = ?1 AND secret_id = ?2 ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(secret_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_secret_grant).collect()
    }

    async fn revoke(&self, grant_id: Uuid, now: DateTime<Utc>) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE secret_grants SET revoked_at = ?3 WHERE org_id = ?1 AND id = ?2 AND revoked_at IS NULL",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(grant_id.as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(now))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl PolicyRuleRepo for SqliteOrgScope {
    async fn upsert(&self, record: PolicyRuleRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO policy_rules
               (id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                effect, taint_safe, scope, expires_at, created_by, version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (id) DO UPDATE
               SET bot_id = excluded.bot_id,
                   tool_glob = excluded.tool_glob,
                   risk_class = excluded.risk_class,
                   origin_matcher = excluded.origin_matcher,
                   taint_condition = excluded.taint_condition,
                   effect = excluded.effect,
                   taint_safe = excluded.taint_safe,
                   scope = excluded.scope,
                   expires_at = excluded.expires_at,
                   version = excluded.version",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.bot_id.map(|b| b.as_bytes().to_vec()))
        .bind(&record.tool_glob)
        .bind(&record.risk_class)
        .bind(&record.origin_matcher)
        .bind(&record.taint_condition)
        .bind(&record.effect)
        .bind(i64::from(record.taint_safe))
        .bind(&record.scope)
        .bind(record.expires_at.map(audit::format_timestamp_rfc3339))
        .bind(record.created_by.as_uuid().as_bytes().as_slice())
        .bind(i64::from(record.version))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_applicable(
        &self,
        bot_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Vec<PolicyRuleRecord>, StoreError> {
        let now_str = audit::format_timestamp_rfc3339(now);
        let rows = if let Some(bid) = bot_id {
            sqlx::query(
                "SELECT id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                        effect, taint_safe, scope, expires_at, created_by, version
                 FROM policy_rules
                 WHERE org_id = ?1 AND (bot_id IS NULL OR bot_id = ?2)
                   AND (expires_at IS NULL OR expires_at > ?3)
                 ORDER BY version DESC, id ASC",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(bid.as_bytes().as_slice())
            .bind(&now_str)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                        effect, taint_safe, scope, expires_at, created_by, version
                 FROM policy_rules
                 WHERE org_id = ?1 AND bot_id IS NULL
                   AND (expires_at IS NULL OR expires_at > ?2)
                 ORDER BY version DESC, id ASC",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(&now_str)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        };
        rows.iter().map(parse_policy_rule).collect()
    }

    async fn list(&self) -> Result<Vec<PolicyRuleRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, tool_glob, risk_class, origin_matcher, taint_condition,
                    effect, taint_safe, scope, expires_at, created_by, version
             FROM policy_rules WHERE org_id = ?1 ORDER BY version DESC, id ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_policy_rule).collect()
    }

    async fn delete(&self, id: Uuid) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query("DELETE FROM policy_rules WHERE org_id = ?1 AND id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(id.as_bytes().as_slice())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl ApprovalRepo for SqliteOrgScope {
    async fn create(&self, record: ApprovalRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO approvals
               (id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.run_id.as_bytes().as_slice())
        .bind(i64::from(record.step_no))
        .bind(record.request_hash.as_slice())
        .bind(&record.summary)
        .bind(&record.risk_class)
        .bind(&record.origin)
        .bind(i64::from(record.tainted))
        .bind(&record.state)
        .bind(audit::format_timestamp_rfc3339(record.expires_at))
        .bind(record.decided_by.map(|s| s.as_uuid().as_bytes().to_vec()))
        .bind(record.decided_at.map(audit::format_timestamp_rfc3339))
        .bind(&record.decision_scope)
        .bind(&record.decision_sig)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(&record.tool_name)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<ApprovalRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_approval).transpose()
    }

    async fn list_pending(&self) -> Result<Vec<ApprovalRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals WHERE org_id = ?1 AND state = 'pending' ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_approval).collect()
    }

    async fn list_by_run(&self, run_id: Uuid) -> Result<Vec<ApprovalRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals WHERE org_id = ?1 AND run_id = ?2 ORDER BY step_no ASC, created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_approval).collect()
    }

    async fn list_decided_since(
        &self,
        since: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ApprovalRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, step_no, request_hash, summary, risk_class, origin, tainted,
                    state, expires_at, decided_by, decided_at, decision_scope, decision_sig, created_at, tool_name
             FROM approvals
             WHERE org_id = ?1 AND decided_at IS NOT NULL AND decided_at >= ?2
             ORDER BY decided_at DESC LIMIT ?3",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(audit::normalize_timestamp(since)))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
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
        let _guard = self.append_lock.lock().await;
        let at_str = audit::format_timestamp_rfc3339(decided_at);
        let res = sqlx::query(
            "UPDATE approvals
             SET state = ?3,
                 decided_by = ?4,
                 decided_at = ?5,
                 decision_scope = ?6,
                 decision_sig = ?7
             WHERE org_id = ?1
               AND id = ?2
               AND state = 'pending'
               AND request_hash = ?8
               AND expires_at > ?5",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .bind(state)
        .bind(decided_by.as_uuid().as_bytes().as_slice())
        .bind(&at_str)
        .bind(decision_scope)
        .bind(decision_sig)
        .bind(expected_request_hash.as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        if res.rows_affected() == 0 {
            return Err(StoreError::Conflict(
                "approval is not pending, expired, or request_hash mismatched".into(),
            ));
        }
        ApprovalRepo::get(self, id)
            .await?
            .ok_or(StoreError::NotFound)
    }

    async fn expire_overdue(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE approvals SET state = 'expired'
             WHERE org_id = ?1 AND state = 'pending' AND expires_at <= ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(now))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}

#[async_trait]
impl TokenMapRepo for SqliteOrgScope {
    async fn upsert(&self, record: TokenMapRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO token_maps (run_id, org_id, map_enc, key_id, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (run_id) DO UPDATE
               SET map_enc = excluded.map_enc,
                   key_id = excluded.key_id,
                   expires_at = excluded.expires_at",
        )
        .bind(record.run_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.map_enc)
        .bind(record.key_id.as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(record.expires_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, run_id: Uuid) -> Result<Option<TokenMapRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT run_id, org_id, map_enc, key_id, expires_at
             FROM token_maps WHERE org_id = ?1 AND run_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let run_b: Vec<u8> = r.get("run_id");
            let org_b: Vec<u8> = r.get("org_id");
            let key_b: Vec<u8> = r.get("key_id");
            let exp_s: String = r.get("expires_at");
            Ok(TokenMapRecord {
                run_id: parse_uuid_blob(&run_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                map_enc: r.get("map_enc"),
                key_id: parse_uuid_blob(&key_b)?,
                expires_at: parse_rfc3339_utc(&exp_s)?,
            })
        })
        .transpose()
    }

    async fn purge_expired(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query("DELETE FROM token_maps WHERE org_id = ?1 AND expires_at <= ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(audit::format_timestamp_rfc3339(now))
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}

impl SqliteOrgScope {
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
        let _guard = self.append_lock.lock().await;
        let now_str = audit::format_timestamp_rfc3339(now);
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let upd = sqlx::query(
            "UPDATE budgets
             SET reserved_micro_eur = reserved_micro_eur + ?3
             WHERE org_id = ?1 AND id = ?2
               AND (?4 OR spent_micro_eur + reserved_micro_eur + ?3 <= cap_micro_eur)",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(budget_id.as_bytes().as_slice())
        .bind(amount_micro_eur)
        .bind(over_cap)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        if upd.rows_affected() == 0 {
            let _ = tx.rollback().await;
            return Err(if over_cap {
                StoreError::NotFound
            } else {
                StoreError::Conflict("budget_cap_exceeded".into())
            });
        }

        sqlx::query(
            "INSERT INTO budget_reservations (id, budget_id, run_id, amount_micro_eur, state, created_at)
             VALUES (?1, ?2, ?3, ?4, 'held', ?5)",
        )
        .bind(reservation_id.as_bytes().as_slice())
        .bind(budget_id.as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .bind(amount_micro_eur)
        .bind(&now_str)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;

        Ok(BudgetReservationRecord {
            id: reservation_id,
            budget_id,
            run_id,
            amount_micro_eur,
            state: "held".into(),
            created_at: audit::normalize_timestamp(now),
        })
    }
}

#[async_trait]
impl BudgetRepo for SqliteOrgScope {
    async fn upsert(&self, record: BudgetRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO budgets
               (id, org_id, scope, scope_id, period, cap_micro_eur, spent_micro_eur, reserved_micro_eur, on_cap)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (id) DO UPDATE
               SET cap_micro_eur = excluded.cap_micro_eur,
                   on_cap = excluded.on_cap",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.scope)
        .bind(record.scope_id.map(|s| s.as_bytes().to_vec()))
        .bind(&record.period)
        .bind(record.cap_micro_eur)
        .bind(record.spent_micro_eur)
        .bind(record.reserved_micro_eur)
        .bind(&record.on_cap)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<BudgetRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, scope, scope_id, period, cap_micro_eur, spent_micro_eur, reserved_micro_eur, on_cap
             FROM budgets WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_budget).transpose()
    }

    async fn list(&self) -> Result<Vec<BudgetRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, scope, scope_id, period, cap_micro_eur, spent_micro_eur, reserved_micro_eur, on_cap
             FROM budgets WHERE org_id = ?1 ORDER BY id ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_budget).collect()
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
        let _guard = self.append_lock.lock().await;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let row = sqlx::query(
            "SELECT r.id, r.budget_id, r.run_id, r.amount_micro_eur, r.state, r.created_at
             FROM budget_reservations r
             INNER JOIN budgets b ON b.id = r.budget_id
             WHERE b.org_id = ?1 AND r.id = ?2 AND r.state = 'held'",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(reservation_id.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(r) = row else {
            let _ = tx.rollback().await;
            return Err(StoreError::Conflict(
                "reservation not found or already settled/released".into(),
            ));
        };
        let mut rec = parse_reservation(&r)?;
        rec.state = "settled".into();

        sqlx::query("UPDATE budget_reservations SET state = 'settled' WHERE id = ?1")
            .bind(reservation_id.as_bytes().as_slice())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

        sqlx::query(
            "UPDATE budgets
             SET reserved_micro_eur = MAX(0, reserved_micro_eur - ?2),
                 spent_micro_eur = spent_micro_eur + ?3
             WHERE id = ?1",
        )
        .bind(rec.budget_id.as_bytes().as_slice())
        .bind(rec.amount_micro_eur)
        .bind(actual_micro_eur)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rec)
    }

    async fn release(&self, reservation_id: Uuid) -> Result<BudgetReservationRecord, StoreError> {
        let _guard = self.append_lock.lock().await;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let row = sqlx::query(
            "SELECT r.id, r.budget_id, r.run_id, r.amount_micro_eur, r.state, r.created_at
             FROM budget_reservations r
             INNER JOIN budgets b ON b.id = r.budget_id
             WHERE b.org_id = ?1 AND r.id = ?2 AND r.state = 'held'",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(reservation_id.as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(r) = row else {
            let _ = tx.rollback().await;
            return Err(StoreError::Conflict(
                "reservation not found or not held".into(),
            ));
        };
        let mut rec = parse_reservation(&r)?;
        rec.state = "released".into();

        sqlx::query("UPDATE budget_reservations SET state = 'released' WHERE id = ?1")
            .bind(reservation_id.as_bytes().as_slice())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

        sqlx::query(
            "UPDATE budgets
             SET reserved_micro_eur = MAX(0, reserved_micro_eur - ?2)
             WHERE id = ?1",
        )
        .bind(rec.budget_id.as_bytes().as_slice())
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
        let rows = sqlx::query(
            "SELECT r.id, r.budget_id, r.run_id, r.amount_micro_eur, r.state, r.created_at
             FROM budget_reservations r
             INNER JOIN budgets b ON b.id = r.budget_id
             WHERE b.org_id = ?1 AND r.budget_id = ?2 ORDER BY r.created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(budget_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_reservation).collect()
    }
}

#[async_trait]
impl ErasureRepo for SqliteOrgScope {
    async fn create(&self, record: ErasureRequestRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO erasure_requests
               (id, org_id, subject_id, requested_by, state, tombstone_key, created_at, completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.subject_id.as_uuid().as_bytes().as_slice())
        .bind(record.requested_by.as_uuid().as_bytes().as_slice())
        .bind(&record.state)
        .bind(&record.tombstone_key)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(record.completed_at.map(audit::format_timestamp_rfc3339))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<ErasureRequestRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, subject_id, requested_by, state, tombstone_key, created_at, completed_at
             FROM erasure_requests WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_erasure).transpose()
    }

    async fn update_state(
        &self,
        id: Uuid,
        state: &str,
        tombstone_key: Option<&str>,
        completed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE erasure_requests
             SET state = ?3,
                 tombstone_key = COALESCE(?4, tombstone_key),
                 completed_at = COALESCE(?5, completed_at)
             WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .bind(state)
        .bind(tombstone_key)
        .bind(completed_at.map(audit::format_timestamp_rfc3339))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_incomplete(&self) -> Result<Vec<ErasureRequestRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, subject_id, requested_by, state, tombstone_key, created_at, completed_at
             FROM erasure_requests WHERE org_id = ?1 AND state != 'done' ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_erasure).collect()
    }

    async fn mark_subject_tombstoned(
        &self,
        subject_id: SubjectId,
    ) -> Result<(u64, u64, u64), StoreError> {
        let _guard = self.append_lock.lock().await;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let m =
            sqlx::query("UPDATE messages SET tombstoned = 1 WHERE org_id = ?1 AND subject_id = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(subject_id.as_uuid().as_bytes().as_slice())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .rows_affected();
        let s =
            sqlx::query("UPDATE sessions SET tombstoned = 1 WHERE org_id = ?1 AND subject_id = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(subject_id.as_uuid().as_bytes().as_slice())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .rows_affected();
        let a = sqlx::query(
            "UPDATE media_artifacts SET tombstoned = 1 WHERE org_id = ?1 AND subject_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();
        sqlx::query(
            "DELETE FROM background_tasks WHERE org_id = ?1 AND parent_session_id IN
             (SELECT id FROM sessions WHERE org_id = ?1 AND subject_id = ?2)",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let _mem = sqlx::query(
            "UPDATE memories SET tombstoned = 1, status = 'deleted', embedding = NULL WHERE org_id = ?1 AND subject_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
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
        let _guard = self.append_lock.lock().await;
        let limit = i64::from(batch_limit.max(1));
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let mut deleted = 0u64;

        deleted += sqlx::query(
            "DELETE FROM token_maps WHERE org_id = ?1 AND run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM media_artifacts WHERE id IN (
               SELECT id FROM media_artifacts
               WHERE org_id = ?1 AND subject_id = ?2 AND tombstoned = 1
               LIMIT ?3
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .bind(limit)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM messages WHERE id IN (
               SELECT id FROM messages
               WHERE org_id = ?1 AND subject_id = ?2 AND tombstoned = 1
               LIMIT ?3
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .bind(limit)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM session_notes WHERE org_id = ?1 AND session_id IN (
               SELECT s.id FROM sessions s
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM run_steps WHERE org_id = ?1 AND run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM approvals WHERE org_id = ?1 AND run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM budget_reservations WHERE run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE usage_records SET run_id = NULL WHERE org_id = ?1 AND run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE routine_fires SET run_id = NULL WHERE org_id = ?1 AND run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE event_deliveries SET run_id = NULL WHERE org_id = ?1 AND run_id IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "UPDATE memories SET source_run = NULL WHERE org_id = ?1 AND source_run IN (
               SELECT r.id FROM runs r
               INNER JOIN sessions s ON s.id = r.session_id
               WHERE s.org_id = ?1 AND s.subject_id = ?2 AND s.tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM memories WHERE id IN (
               SELECT id FROM memories
               WHERE org_id = ?1 AND subject_id = ?2 AND tombstoned = 1
               LIMIT ?3
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .bind(limit)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted +=
            sqlx::query("DELETE FROM teach_recordings WHERE org_id = ?1 AND recorded_by = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(subject_id.as_uuid().as_bytes().as_slice())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM runs WHERE org_id = ?1 AND session_id IN (
               SELECT id FROM sessions WHERE org_id = ?1 AND subject_id = ?2 AND tombstoned = 1
             )",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        deleted += sqlx::query(
            "DELETE FROM sessions
             WHERE org_id = ?1 AND subject_id = ?2 AND tombstoned = 1
               AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.session_id = sessions.id)",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(deleted)
    }
}

#[async_trait]
impl MediaArtifactRepo for SqliteOrgScope {
    async fn insert(&self, record: MediaArtifactRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO media_artifacts
               (id, org_id, subject_id, session_id, s3_key, resource_kind, created_at, tombstoned)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.subject_id.as_uuid().as_bytes().as_slice())
        .bind(record.session_id.map(|s| s.as_bytes().to_vec()))
        .bind(&record.s3_key)
        .bind(&record.resource_kind)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(i64::from(record.tombstoned))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_expired(
        &self,
        resource_kind: &str,
        cutoff: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<MediaArtifactRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, subject_id, session_id, s3_key, resource_kind, created_at, tombstoned
             FROM media_artifacts
             WHERE org_id = ?1 AND resource_kind = ?2 AND created_at <= ?3
             ORDER BY created_at ASC LIMIT ?4",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(resource_kind)
        .bind(audit::format_timestamp_rfc3339(cutoff))
        .bind(i64::from(limit.max(1)))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let org_b: Vec<u8> = r.get("org_id");
                let sub_b: Vec<u8> = r.get("subject_id");
                let sess_b: Option<Vec<u8>> = r.get("session_id");
                let cr_s: String = r.get("created_at");
                let t_i: i64 = r.get("tombstoned");
                Ok(MediaArtifactRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    subject_id: SubjectId::from_uuid(parse_uuid_blob(&sub_b)?),
                    session_id: parse_opt_uuid(sess_b)?,
                    s3_key: r.get("s3_key"),
                    resource_kind: r.get("resource_kind"),
                    created_at: parse_rfc3339_utc(&cr_s)?,
                    tombstoned: t_i != 0,
                })
            })
            .collect()
    }

    async fn delete_by_ids(&self, ids: &[Uuid]) -> Result<u64, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let _guard = self.append_lock.lock().await;
        let mut total = 0u64;
        for id in ids {
            let res = sqlx::query("DELETE FROM media_artifacts WHERE org_id = ?1 AND id = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(id.as_bytes().as_slice())
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            total += res.rows_affected();
        }
        Ok(total)
    }
}
