use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use secrecy::{ExposeSecret, SecretString};
use sqlx::{Row, sqlite::SqliteRow};
use uggla_core::{OrgId, SandboxId, SubjectId};
use uggla_store::audit;
use uggla_store::{
    BotRecord, BotRepo, BotState, ControlLeaseRecord, LeaseRepo, MessageRecord, MessageRepo,
    MessageRole, NewReply, ProviderConnectionRecord, ProviderConnectionRepo, RunRecord, RunRepo,
    RunState, RunStepRecord, SandboxRecord, SandboxRepo, SessionRecord, SessionRepo, StepRepo,
    StoreError, UsageRecord, UsageRepo, UsageTotals,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{SqliteOrgScope, map_sqlx_error, parse_rfc3339_utc, parse_uuid_blob};

fn parse_bot(r: &SqliteRow) -> Result<BotRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let owner_b: Vec<u8> = r.get("owner_subject");
    let cfg_s: String = r.get("config");
    let state_s: String = r.get("state");
    let created_s: String = r.get("created_at");
    let updated_s: String = r.get("updated_at");
    Ok(BotRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        name: r.get("name"),
        owner_subject: SubjectId::from_uuid(parse_uuid_blob(&owner_b)?),
        config: serde_json::from_str(&cfg_s)
            .map_err(|e| StoreError::Backend(format!("invalid bot config JSON: {e}")))?,
        state: BotState::from_db_str(&state_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid bot state {state_s}")))?,
        created_at: parse_rfc3339_utc(&created_s)?,
        updated_at: parse_rfc3339_utc(&updated_s)?,
    })
}

fn parse_run(r: &SqliteRow) -> Result<RunRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let sess_b: Vec<u8> = r.get("session_id");
    let bot_b: Vec<u8> = r.get("bot_id");
    let state_s: String = r.get("state");
    let exp_s: Option<String> = r.get("claim_expires_at");
    let tainted_i: i64 = r.get("tainted");
    let created_s: String = r.get("created_at");
    let fin_s: Option<String> = r.get("finished_at");
    Ok(RunRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        session_id: parse_uuid_blob(&sess_b)?,
        bot_id: parse_uuid_blob(&bot_b)?,
        state: RunState::from_db_str(&state_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid run state {state_s}")))?,
        claimed_by: r.get("claimed_by"),
        claim_expires_at: exp_s.as_deref().map(parse_rfc3339_utc).transpose()?,
        tainted: tainted_i != 0,
        created_at: parse_rfc3339_utc(&created_s)?,
        finished_at: fin_s.as_deref().map(parse_rfc3339_utc).transpose()?,
    })
}

fn parse_lease(r: &SqliteRow) -> Result<ControlLeaseRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let sbx_b: Vec<u8> = r.get("sandbox_id");
    let hold_b: Vec<u8> = r.get("holder_subject");
    let acq_s: String = r.get("acquired_at");
    let hb_s: String = r.get("heartbeat_at");
    let exp_s: String = r.get("expires_at");
    let rel_s: Option<String> = r.get("released_at");
    Ok(ControlLeaseRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        sandbox_id: SandboxId::from_uuid(parse_uuid_blob(&sbx_b)?),
        holder_subject: SubjectId::from_uuid(parse_uuid_blob(&hold_b)?),
        acquired_at: parse_rfc3339_utc(&acq_s)?,
        heartbeat_at: parse_rfc3339_utc(&hb_s)?,
        expires_at: parse_rfc3339_utc(&exp_s)?,
        released_at: rel_s.as_deref().map(parse_rfc3339_utc).transpose()?,
        release_reason: r.get("release_reason"),
    })
}

#[async_trait]
impl BotRepo for SqliteOrgScope {
    async fn upsert(&self, record: BotRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        let cfg_str = serde_json::to_string(&record.config)
            .map_err(|e| StoreError::Backend(format!("serialize bot config: {e}")))?;
        sqlx::query(
            "INSERT INTO bots (id, org_id, name, owner_subject, config, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE
               SET name = excluded.name,
                   config = excluded.config,
                   state = excluded.state,
                   updated_at = excluded.updated_at",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(record.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.name)
        .bind(record.owner_subject.as_uuid().as_bytes().as_slice())
        .bind(cfg_str)
        .bind(record.state.as_db_str())
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(audit::format_timestamp_rfc3339(record.updated_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, bot_id: Uuid) -> Result<Option<BotRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, name, owner_subject, config, state, created_at, updated_at
             FROM bots WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_bot).transpose()
    }

    async fn list(&self, include_archived: bool) -> Result<Vec<BotRecord>, StoreError> {
        let sql = if include_archived {
            "SELECT id, org_id, name, owner_subject, config, state, created_at, updated_at
             FROM bots WHERE org_id = ?1 AND state != 'deleting' ORDER BY created_at ASC"
        } else {
            "SELECT id, org_id, name, owner_subject, config, state, created_at, updated_at
             FROM bots WHERE org_id = ?1 AND state = 'active' ORDER BY created_at ASC"
        };
        let rows = sqlx::query(sql)
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        rows.iter().map(parse_bot).collect()
    }

    async fn set_state(&self, bot_id: Uuid, state: BotState) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE bots SET state = ?1, updated_at = ?2 WHERE org_id = ?3 AND id = ?4",
        )
        .bind(state.as_db_str())
        .bind(audit::format_timestamp_rfc3339(Utc::now()))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl SandboxRepo for SqliteOrgScope {
    async fn upsert(&self, record: SandboxRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO sandboxes (id, org_id, bot_id, driver, state, host_ref, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (id) DO UPDATE
               SET state = excluded.state, host_ref = excluded.host_ref",
        )
        .bind(record.id.as_uuid().as_bytes().as_slice())
        .bind(record.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.bot_id.as_bytes().as_slice())
        .bind(&record.driver)
        .bind(&record.state)
        .bind(&record.host_ref)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, sandbox_id: SandboxId) -> Result<Option<SandboxRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, driver, state, host_ref, created_at
             FROM sandboxes WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(sandbox_id.as_uuid().as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let id_b: Vec<u8> = r.get("id");
            let org_b: Vec<u8> = r.get("org_id");
            let bot_b: Vec<u8> = r.get("bot_id");
            let created_s: String = r.get("created_at");
            Ok(SandboxRecord {
                id: SandboxId::from_uuid(parse_uuid_blob(&id_b)?),
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                bot_id: parse_uuid_blob(&bot_b)?,
                driver: r.get("driver"),
                state: r.get("state"),
                host_ref: r.get("host_ref"),
                created_at: parse_rfc3339_utc(&created_s)?,
            })
        })
        .transpose()
    }

    async fn list_by_bot(&self, bot_id: Uuid) -> Result<Vec<SandboxRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, driver, state, host_ref, created_at
             FROM sandboxes WHERE org_id = ?1 AND bot_id = ?2 ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let org_b: Vec<u8> = r.get("org_id");
                let bot_b: Vec<u8> = r.get("bot_id");
                let created_s: String = r.get("created_at");
                Ok(SandboxRecord {
                    id: SandboxId::from_uuid(parse_uuid_blob(&id_b)?),
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    bot_id: parse_uuid_blob(&bot_b)?,
                    driver: r.get("driver"),
                    state: r.get("state"),
                    host_ref: r.get("host_ref"),
                    created_at: parse_rfc3339_utc(&created_s)?,
                })
            })
            .collect()
    }
}

#[async_trait]
impl SessionRepo for SqliteOrgScope {
    async fn create(&self, record: SessionRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO sessions (id, org_id, bot_id, subject_id, title, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(record.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.bot_id.as_bytes().as_slice())
        .bind(record.subject_id.as_uuid().as_bytes().as_slice())
        .bind(&record.title)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, session_id: Uuid) -> Result<Option<SessionRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, subject_id, title, created_at
             FROM sessions WHERE org_id = ?1 AND id = ?2 AND tombstoned = 0",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(session_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let id_b: Vec<u8> = r.get("id");
            let org_b: Vec<u8> = r.get("org_id");
            let bot_b: Vec<u8> = r.get("bot_id");
            let sub_b: Vec<u8> = r.get("subject_id");
            let created_s: String = r.get("created_at");
            Ok(SessionRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                bot_id: parse_uuid_blob(&bot_b)?,
                subject_id: SubjectId::from_uuid(parse_uuid_blob(&sub_b)?),
                title: r.get("title"),
                created_at: parse_rfc3339_utc(&created_s)?,
            })
        })
        .transpose()
    }

    async fn list_by_bot(
        &self,
        bot_id: Uuid,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SessionRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, subject_id, title, created_at
             FROM sessions WHERE org_id = ?1 AND bot_id = ?2 AND tombstoned = 0
             ORDER BY created_at ASC LIMIT ?3 OFFSET ?4",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let org_b: Vec<u8> = r.get("org_id");
                let bot_b: Vec<u8> = r.get("bot_id");
                let sub_b: Vec<u8> = r.get("subject_id");
                let created_s: String = r.get("created_at");
                Ok(SessionRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    bot_id: parse_uuid_blob(&bot_b)?,
                    subject_id: SubjectId::from_uuid(parse_uuid_blob(&sub_b)?),
                    title: r.get("title"),
                    created_at: parse_rfc3339_utc(&created_s)?,
                })
            })
            .collect()
    }

    async fn delete(&self, session_id: Uuid) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let changed = sqlx::query(
            "UPDATE sessions SET tombstoned = 1 WHERE org_id = ?1 AND id = ?2 AND tombstoned = 0",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(session_id.as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();
        if changed == 0 {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        }
        sqlx::query("UPDATE messages SET tombstoned = 1 WHERE org_id = ?1 AND session_id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(session_id.as_bytes().as_slice())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }
}

impl SqliteOrgScope {
    /// Adds a message at the end of its conversation.
    #[allow(clippy::too_many_arguments)]
    async fn insert_message(
        &self,
        tx: &mut sqlx::SqliteConnection,
        session_id: Uuid,
        subject_id: SubjectId,
        role: MessageRole,
        content_enc: Vec<u8>,
        content_key_ref: &str,
        tainted: bool,
    ) -> Result<MessageRecord, StoreError> {
        let last_seq: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(seq) FROM messages WHERE org_id = ?1 AND session_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(session_id.as_bytes().as_slice())
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let next_seq = last_seq.unwrap_or(0) + 1;
        let id = Uuid::new_v4();
        let created_at = audit::normalize_timestamp(Utc::now());

        sqlx::query(
            "INSERT INTO messages
             (id, org_id, session_id, subject_id, seq, role, content_enc, content_key_ref, tainted, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(session_id.as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .bind(next_seq)
        .bind(role.as_db_str())
        .bind(&content_enc)
        .bind(content_key_ref)
        .bind(i64::from(tainted))
        .bind(audit::format_timestamp_rfc3339(created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        Ok(MessageRecord {
            id,
            org_id: self.org_id,
            session_id,
            subject_id,
            seq: next_seq as u64,
            role,
            content_enc,
            content_key_ref: content_key_ref.to_string(),
            tainted,
            created_at,
        })
    }
}

#[async_trait]
impl MessageRepo for SqliteOrgScope {
    async fn append(
        &self,
        session_id: Uuid,
        subject_id: SubjectId,
        role: MessageRole,
        content_enc: Vec<u8>,
        content_key_ref: &str,
        tainted: bool,
    ) -> Result<MessageRecord, StoreError> {
        let _guard = self.append_lock.lock().await;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let record = self
            .insert_message(
                &mut tx,
                session_id,
                subject_id,
                role,
                content_enc,
                content_key_ref,
                tainted,
            )
            .await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn list_paginated(
        &self,
        session_id: Uuid,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<MessageRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, session_id, subject_id, seq, role, content_enc, content_key_ref, tainted, created_at
             FROM messages WHERE org_id = ?1 AND session_id = ?2 AND seq > ?3 ORDER BY seq ASC LIMIT ?4",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(session_id.as_bytes().as_slice())
        .bind(after_seq as i64)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let id_b: Vec<u8> = r.get("id");
            let org_b: Vec<u8> = r.get("org_id");
            let sess_b: Vec<u8> = r.get("session_id");
            let sub_b: Vec<u8> = r.get("subject_id");
            let seq: i64 = r.get("seq");
            let role_s: String = r.get("role");
            let tainted_i: i64 = r.get("tainted");
            let created_s: String = r.get("created_at");
            out.push(MessageRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                session_id: parse_uuid_blob(&sess_b)?,
                subject_id: SubjectId::from_uuid(parse_uuid_blob(&sub_b)?),
                seq: seq as u64,
                role: MessageRole::from_db_str(&role_s)
                    .ok_or_else(|| StoreError::Backend(format!("invalid message role {role_s}")))?,
                content_enc: r.get("content_enc"),
                content_key_ref: r.get("content_key_ref"),
                tainted: tainted_i != 0,
                created_at: parse_rfc3339_utc(&created_s)?,
            });
        }
        Ok(out)
    }
}

#[async_trait]
impl RunRepo for SqliteOrgScope {
    async fn create(&self, record: RunRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO runs
             (id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(record.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.session_id.as_bytes().as_slice())
        .bind(record.bot_id.as_bytes().as_slice())
        .bind(record.state.as_db_str())
        .bind(&record.claimed_by)
        .bind(record.claim_expires_at.map(audit::format_timestamp_rfc3339))
        .bind(i64::from(record.tainted))
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(record.finished_at.map(audit::format_timestamp_rfc3339))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, run_id: Uuid) -> Result<Option<RunRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at
             FROM runs WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_run).transpose()
    }

    async fn claim_next(
        &self,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<Option<RunRecord>, StoreError> {
        let _guard = self.append_lock.lock().await;
        let now_str = audit::format_timestamp_rfc3339(now);
        let exp_str = audit::format_timestamp_rfc3339(now + Duration::seconds(lease_ttl_secs));
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;

        let candidate: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT id FROM runs
             WHERE org_id = ?1
               AND ((state = 'queued' AND (claim_expires_at IS NULL OR claim_expires_at <= ?2))
                    OR (state = 'running' AND claim_expires_at IS NOT NULL AND claim_expires_at <= ?2)
                    OR (state = 'paused_lease' AND NOT EXISTS (
                        SELECT 1 FROM control_leases l
                        WHERE l.sandbox_id = runs.bot_id AND l.released_at IS NULL
                          AND l.expires_at > ?2)))
               AND NOT EXISTS (
                   SELECT 1 FROM run_pauses p WHERE p.org_id = runs.org_id AND p.run_id = runs.id)
             ORDER BY created_at ASC
             LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&now_str)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(id_bytes) = candidate else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };

        sqlx::query(
            "UPDATE runs
             SET state = 'running', claimed_by = ?1, claim_expires_at = ?2,
                 recoveries = CASE
                   WHEN state <> 'running' THEN recoveries
                   WHEN recovered_steps = (SELECT COUNT(*) FROM run_steps s
                        WHERE s.run_id = runs.id AND s.result_enc IS NOT NULL) THEN recoveries + 1
                   ELSE 1 END,
                 recovered_steps = CASE
                   WHEN state <> 'running' THEN recovered_steps
                   ELSE (SELECT COUNT(*) FROM run_steps s
                        WHERE s.run_id = runs.id AND s.result_enc IS NOT NULL) END
             WHERE id = ?3",
        )
        .bind(worker_id)
        .bind(&exp_str)
        .bind(&id_bytes)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let row = sqlx::query(
            "SELECT id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at
             FROM runs WHERE id = ?1",
        )
        .bind(&id_bytes)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        parse_run(&row).map(Some)
    }

    async fn recoveries(&self, run_id: Uuid) -> Result<u32, StoreError> {
        let n: Option<i64> =
            sqlx::query_scalar("SELECT recoveries FROM runs WHERE org_id = ?1 AND id = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(run_id.as_bytes().as_slice())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        Ok(n.and_then(|n| u32::try_from(n).ok()).unwrap_or(0))
    }

    async fn claim(
        &self,
        run_id: Uuid,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE runs SET claimed_by = ?1, claim_expires_at = ?2
             WHERE id = ?3 AND org_id = ?4 AND finished_at IS NULL
               AND (claimed_by IS NULL OR claimed_by = ?1
                    OR claim_expires_at IS NULL OR claim_expires_at <= ?5)",
        )
        .bind(worker_id)
        .bind(audit::format_timestamp_rfc3339(
            now + Duration::seconds(lease_ttl_secs),
        ))
        .bind(run_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(now))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn update_state(
        &self,
        run_id: Uuid,
        state: RunState,
        tainted: bool,
        finished_at: Option<DateTime<Utc>>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE runs SET state = ?1, tainted = ?2, finished_at = ?3 WHERE org_id = ?4 AND id = ?5",
        )
        .bind(state.as_db_str())
        .bind(i64::from(tainted))
        .bind(finished_at.map(audit::format_timestamp_rfc3339))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn complete(
        &self,
        run_id: Uuid,
        reply: Option<NewReply>,
        tainted: bool,
        finished_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let ended = sqlx::query(
            "UPDATE runs SET state = 'completed', tainted = ?1, finished_at = ?2
             WHERE org_id = ?3 AND id = ?4 AND state <> 'cancelled'",
        )
        .bind(i64::from(tainted))
        .bind(audit::format_timestamp_rfc3339(finished_at))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if ended.rows_affected() == 0 {
            return Ok(false);
        }
        if let Some(reply) = reply {
            self.insert_message(
                &mut tx,
                reply.session_id,
                reply.subject_id,
                MessageRole::Assistant,
                reply.content_enc,
                &reply.content_key_ref,
                tainted,
            )
            .await?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }

    async fn cancel(&self, run_id: Uuid, finished_at: DateTime<Utc>) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE runs SET state = 'cancelled', finished_at = ?1
             WHERE org_id = ?2 AND id = ?3 AND state NOT IN ('completed', 'failed', 'cancelled')",
        )
        .bind(audit::format_timestamp_rfc3339(finished_at))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_by_session(&self, session_id: Uuid) -> Result<Vec<RunRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at
             FROM runs WHERE org_id = ?1 AND session_id = ?2 ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(session_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_run).collect()
    }
}

#[async_trait]
impl StepRepo for SqliteOrgScope {
    async fn record_intent(&self, step: RunStepRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO run_steps
             (run_id, org_id, step_no, kind, idempotency_key, idempotent, intent_enc, result_enc, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(step.run_id.as_bytes().as_slice())
        .bind(step.org_id.as_uuid().as_bytes().as_slice())
        .bind(i64::from(step.step_no))
        .bind(&step.kind)
        .bind(&step.idempotency_key)
        .bind(i64::from(step.idempotent))
        .bind(&step.intent_enc)
        .bind(&step.result_enc)
        .bind(audit::format_timestamp_rfc3339(step.started_at))
        .bind(step.finished_at.map(audit::format_timestamp_rfc3339))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn record_result(
        &self,
        run_id: Uuid,
        step_no: u32,
        result_enc: Vec<u8>,
        finished_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "UPDATE run_steps SET result_enc = ?1, finished_at = ?2
             WHERE org_id = ?3 AND run_id = ?4 AND step_no = ?5",
        )
        .bind(&result_enc)
        .bind(audit::format_timestamp_rfc3339(finished_at))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .bind(i64::from(step_no))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn restart_step(
        &self,
        run_id: Uuid,
        step_no: u32,
        started_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "UPDATE run_steps SET started_at = ?1
             WHERE org_id = ?2 AND run_id = ?3 AND step_no = ?4 AND result_enc IS NULL",
        )
        .bind(audit::format_timestamp_rfc3339(started_at))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .bind(i64::from(step_no))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn discard_open_step(&self, run_id: Uuid, step_no: u32) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "DELETE FROM run_steps
             WHERE org_id = ?1 AND run_id = ?2 AND step_no = ?3 AND result_enc IS NULL",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .bind(i64::from(step_no))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_steps(&self, run_id: Uuid) -> Result<Vec<RunStepRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT run_id, org_id, step_no, kind, idempotency_key, idempotent, intent_enc, result_enc, started_at, finished_at
             FROM run_steps WHERE org_id = ?1 AND run_id = ?2 ORDER BY step_no ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let run_b: Vec<u8> = r.get("run_id");
                let org_b: Vec<u8> = r.get("org_id");
                let step_no: i64 = r.get("step_no");
                let idem_i: i64 = r.get("idempotent");
                let start_s: String = r.get("started_at");
                let fin_s: Option<String> = r.get("finished_at");
                Ok(RunStepRecord {
                    run_id: parse_uuid_blob(&run_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    step_no: step_no as u32,
                    kind: r.get("kind"),
                    idempotency_key: r.get("idempotency_key"),
                    idempotent: idem_i != 0,
                    intent_enc: r.get("intent_enc"),
                    result_enc: r.get("result_enc"),
                    started_at: parse_rfc3339_utc(&start_s)?,
                    finished_at: fin_s.as_deref().map(parse_rfc3339_utc).transpose()?,
                })
            })
            .collect()
    }
}

#[async_trait]
impl ProviderConnectionRepo for SqliteOrgScope {
    async fn upsert_encrypted(
        &self,
        id: Uuid,
        provider: &str,
        base_url: Option<&str>,
        api_key: Option<&SecretString>,
        key_ref: &str,
        label: Option<&str>,
    ) -> Result<ProviderConnectionRecord, StoreError> {
        let key_enc = match api_key {
            Some(s) => Some(
                self.key_wrapper
                    .encrypt_blob(s.expose_secret().as_bytes())?,
            ),
            None => None,
        };
        let created_at = audit::normalize_timestamp(Utc::now());
        sqlx::query(
            "INSERT INTO provider_connections (id, org_id, provider, base_url, key_enc, key_ref, label, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE
               SET provider = excluded.provider,
                   base_url = excluded.base_url,
                   key_enc = excluded.key_enc,
                   key_ref = excluded.key_ref,
                   label = excluded.label",
        )
        .bind(id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(provider)
        .bind(base_url)
        .bind(&key_enc)
        .bind(key_ref)
        .bind(label)
        .bind(audit::format_timestamp_rfc3339(created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(ProviderConnectionRecord {
            id,
            org_id: self.org_id,
            provider: provider.to_string(),
            base_url: base_url.map(ToString::to_string),
            key_enc,
            key_ref: key_ref.to_string(),
            label: label.map(ToString::to_string),
            created_at,
        })
    }

    async fn get_decrypted(
        &self,
        id: Uuid,
    ) -> Result<Option<(ProviderConnectionRecord, Option<Zeroizing<String>>)>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, provider, base_url, key_enc, key_ref, label, created_at
             FROM provider_connections WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let Some(r) = row else {
            return Ok(None);
        };
        let id_b: Vec<u8> = r.get("id");
        let org_b: Vec<u8> = r.get("org_id");
        let created_s: String = r.get("created_at");
        let key_enc: Option<Vec<u8>> = r.get("key_enc");
        let decrypted = match &key_enc {
            Some(blob) => {
                let bytes = self.key_wrapper.decrypt_blob(blob)?;
                let s = String::from_utf8(bytes.to_vec()).map_err(|_| StoreError::WrongKey)?;
                Some(Zeroizing::new(s))
            }
            None => None,
        };
        Ok(Some((
            ProviderConnectionRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                provider: r.get("provider"),
                base_url: r.get("base_url"),
                key_enc,
                key_ref: r.get("key_ref"),
                label: r.get("label"),
                created_at: parse_rfc3339_utc(&created_s)?,
            },
            decrypted,
        )))
    }

    async fn list(&self) -> Result<Vec<ProviderConnectionRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, provider, base_url, key_enc, key_ref, label, created_at
             FROM provider_connections WHERE org_id = ?1 ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let org_b: Vec<u8> = r.get("org_id");
                let created_s: String = r.get("created_at");
                Ok(ProviderConnectionRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    provider: r.get("provider"),
                    base_url: r.get("base_url"),
                    key_enc: r.get("key_enc"),
                    key_ref: r.get("key_ref"),
                    label: r.get("label"),
                    created_at: parse_rfc3339_utc(&created_s)?,
                })
            })
            .collect()
    }

    async fn delete(&self, id: Uuid) -> Result<bool, StoreError> {
        let res = sqlx::query("DELETE FROM provider_connections WHERE org_id = ?1 AND id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(id.as_bytes().as_slice())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl UsageRepo for SqliteOrgScope {
    async fn record(&self, record: UsageRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO usage_records
             (id, org_id, run_id, provider, model, input_tokens, output_tokens, cached_tokens, figure_kind, cost_micro_eur, reported_cost_micro, reported_currency, price_table_version, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(record.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.run_id.map(|u| u.as_bytes().to_vec()))
        .bind(&record.provider)
        .bind(&record.model)
        .bind(record.input_tokens)
        .bind(record.output_tokens)
        .bind(record.cached_tokens)
        .bind(&record.figure_kind)
        .bind(record.cost_micro_eur)
        .bind(record.reported_cost_micro)
        .bind(&record.reported_currency)
        .bind(&record.price_table_version)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_by_run(&self, run_id: Uuid) -> Result<Vec<UsageRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, provider, model, input_tokens, output_tokens, cached_tokens, figure_kind, cost_micro_eur, reported_cost_micro, reported_currency, price_table_version, created_at
             FROM usage_records WHERE org_id = ?1 AND run_id = ?2 ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let org_b: Vec<u8> = r.get("org_id");
                let run_b: Option<Vec<u8>> = r.get("run_id");
                let created_s: String = r.get("created_at");
                Ok(UsageRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    run_id: run_b.as_deref().map(parse_uuid_blob).transpose()?,
                    provider: r.get("provider"),
                    model: r.get("model"),
                    input_tokens: r.get("input_tokens"),
                    output_tokens: r.get("output_tokens"),
                    cached_tokens: r.get("cached_tokens"),
                    figure_kind: r.get("figure_kind"),
                    cost_micro_eur: r.get("cost_micro_eur"),
                    reported_cost_micro: r.get("reported_cost_micro"),
                    reported_currency: r.get("reported_currency"),
                    price_table_version: r.get("price_table_version"),
                    created_at: parse_rfc3339_utc(&created_s)?,
                })
            })
            .collect()
    }

    async fn list_org(&self, limit: u32) -> Result<Vec<UsageRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, provider, model, input_tokens, output_tokens, cached_tokens, figure_kind, cost_micro_eur, reported_cost_micro, reported_currency, price_table_version, created_at
             FROM (SELECT * FROM usage_records WHERE org_id = ?1 ORDER BY created_at DESC LIMIT ?2)
             ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let org_b: Vec<u8> = r.get("org_id");
                let run_b: Option<Vec<u8>> = r.get("run_id");
                let created_s: String = r.get("created_at");
                Ok(UsageRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    run_id: run_b.as_deref().map(parse_uuid_blob).transpose()?,
                    provider: r.get("provider"),
                    model: r.get("model"),
                    input_tokens: r.get("input_tokens"),
                    output_tokens: r.get("output_tokens"),
                    cached_tokens: r.get("cached_tokens"),
                    figure_kind: r.get("figure_kind"),
                    cost_micro_eur: r.get("cost_micro_eur"),
                    reported_cost_micro: r.get("reported_cost_micro"),
                    reported_currency: r.get("reported_currency"),
                    price_table_version: r.get("price_table_version"),
                    created_at: parse_rfc3339_utc(&created_s)?,
                })
            })
            .collect()
    }

    async fn totals(&self) -> Result<UsageTotals, StoreError> {
        let row = sqlx::query(
            "SELECT COUNT(*) AS n, COALESCE(SUM(cost_micro_eur), 0) AS cost
             FROM usage_records WHERE org_id = ?1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(UsageTotals {
            total_records: row.get("n"),
            total_cost_micro_eur: row.get("cost"),
        })
    }
}

#[async_trait]
impl LeaseRepo for SqliteOrgScope {
    async fn try_acquire(
        &self,
        sandbox_id: SandboxId,
        holder_subject: SubjectId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, StoreError> {
        let _guard = self.append_lock.lock().await;
        let now = audit::normalize_timestamp(now);
        let expires_at = audit::normalize_timestamp(now + Duration::seconds(ttl_secs));
        let now_s = audit::format_timestamp_rfc3339(now);
        let exp_s = audit::format_timestamp_rfc3339(expires_at);

        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        sqlx::query(
            "UPDATE control_leases SET released_at = ?1, release_reason = 'expired'
             WHERE org_id = ?2 AND sandbox_id = ?3 AND released_at IS NULL AND expires_at <= ?1",
        )
        .bind(&now_s)
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(sandbox_id.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO control_leases
             (id, org_id, sandbox_id, holder_subject, acquired_at, heartbeat_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(sandbox_id.as_uuid().as_bytes().as_slice())
        .bind(holder_subject.as_uuid().as_bytes().as_slice())
        .bind(&now_s)
        .bind(&exp_s)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;

        Ok(ControlLeaseRecord {
            id,
            org_id: self.org_id,
            sandbox_id,
            holder_subject,
            acquired_at: now,
            heartbeat_at: now,
            expires_at,
            released_at: None,
            release_reason: None,
        })
    }

    async fn heartbeat(
        &self,
        lease_id: Uuid,
        holder_subject: SubjectId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, StoreError> {
        let _guard = self.append_lock.lock().await;
        let now = audit::normalize_timestamp(now);
        let expires_at = audit::normalize_timestamp(now + Duration::seconds(ttl_secs));
        let now_s = audit::format_timestamp_rfc3339(now);
        let exp_s = audit::format_timestamp_rfc3339(expires_at);

        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let res = sqlx::query(
            "UPDATE control_leases
             SET heartbeat_at = ?1, expires_at = ?2
             WHERE org_id = ?3 AND id = ?4 AND holder_subject = ?5 AND released_at IS NULL AND expires_at > ?1",
        )
        .bind(&now_s)
        .bind(&exp_s)
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(lease_id.as_bytes().as_slice())
        .bind(holder_subject.as_uuid().as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if res.rows_affected() == 0 {
            return Err(StoreError::Conflict(
                "lease not active or owned by holder".into(),
            ));
        }
        let row = sqlx::query(
            "SELECT id, org_id, sandbox_id, holder_subject, acquired_at, heartbeat_at, expires_at, released_at, release_reason
             FROM control_leases WHERE id = ?1",
        )
        .bind(lease_id.as_bytes().as_slice())
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        parse_lease(&row)
    }

    async fn release(
        &self,
        lease_id: Uuid,
        holder_subject: SubjectId,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE control_leases
             SET released_at = ?1, release_reason = ?2
             WHERE org_id = ?3 AND id = ?4 AND holder_subject = ?5 AND released_at IS NULL",
        )
        .bind(audit::format_timestamp_rfc3339(now))
        .bind(reason)
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(lease_id.as_bytes().as_slice())
        .bind(holder_subject.as_uuid().as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn active_for_sandbox(
        &self,
        sandbox_id: SandboxId,
        now: DateTime<Utc>,
    ) -> Result<Option<ControlLeaseRecord>, StoreError> {
        let now_s = audit::format_timestamp_rfc3339(now);
        let row = sqlx::query(
            "SELECT id, org_id, sandbox_id, holder_subject, acquired_at, heartbeat_at, expires_at, released_at, release_reason
             FROM control_leases
             WHERE org_id = ?1 AND sandbox_id = ?2 AND released_at IS NULL AND expires_at > ?3",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(sandbox_id.as_uuid().as_bytes().as_slice())
        .bind(&now_s)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_lease).transpose()
    }
}
