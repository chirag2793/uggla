use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use secrecy::{ExposeSecret, SecretString};
use sqlx::{Row, postgres::PgRow};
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

use crate::{PgOrgScope, begin_scoped_tx, map_sqlx_error};

fn parse_bot(r: &PgRow) -> Result<BotRecord, StoreError> {
    let state_str: String = r.get("state");
    Ok(BotRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        name: r.get("name"),
        owner_subject: SubjectId::from_uuid(r.get("owner_subject")),
        config: r.get("config"),
        state: BotState::from_db_str(&state_str)
            .ok_or_else(|| StoreError::Backend(format!("invalid bot state {state_str}")))?,
        created_at: audit::normalize_timestamp(r.get("created_at")),
        updated_at: audit::normalize_timestamp(r.get("updated_at")),
    })
}

fn parse_run(r: &PgRow) -> Result<RunRecord, StoreError> {
    let state_str: String = r.get("state");
    let exp: Option<DateTime<Utc>> = r.get("claim_expires_at");
    let fin: Option<DateTime<Utc>> = r.get("finished_at");
    Ok(RunRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        session_id: r.get("session_id"),
        bot_id: r.get("bot_id"),
        state: RunState::from_db_str(&state_str)
            .ok_or_else(|| StoreError::Backend(format!("invalid run state {state_str}")))?,
        claimed_by: r.get("claimed_by"),
        claim_expires_at: exp.map(audit::normalize_timestamp),
        tainted: r.get("tainted"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
        finished_at: fin.map(audit::normalize_timestamp),
    })
}

fn parse_lease(r: &PgRow) -> ControlLeaseRecord {
    let rel: Option<DateTime<Utc>> = r.get("released_at");
    ControlLeaseRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        sandbox_id: SandboxId::from_uuid(r.get("sandbox_id")),
        holder_subject: SubjectId::from_uuid(r.get("holder_subject")),
        acquired_at: audit::normalize_timestamp(r.get("acquired_at")),
        heartbeat_at: audit::normalize_timestamp(r.get("heartbeat_at")),
        expires_at: audit::normalize_timestamp(r.get("expires_at")),
        released_at: rel.map(audit::normalize_timestamp),
        release_reason: r.get("release_reason"),
    }
}

#[async_trait]
impl BotRepo for PgOrgScope {
    async fn upsert(&self, record: BotRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO bots (id, org_id, name, owner_subject, config, state, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (id) DO UPDATE
               SET name = EXCLUDED.name,
                   config = EXCLUDED.config,
                   state = EXCLUDED.state,
                   updated_at = EXCLUDED.updated_at",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(&record.name)
        .bind(record.owner_subject.as_uuid())
        .bind(&record.config)
        .bind(record.state.as_db_str())
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(audit::normalize_timestamp(record.updated_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, bot_id: Uuid) -> Result<Option<BotRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, name, owner_subject, config, state, created_at, updated_at
             FROM bots WHERE id = $1",
        )
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_bot).transpose()
    }

    async fn list(&self, include_archived: bool) -> Result<Vec<BotRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let sql = if include_archived {
            "SELECT id, org_id, name, owner_subject, config, state, created_at, updated_at
             FROM bots WHERE state != 'deleting' ORDER BY created_at ASC"
        } else {
            "SELECT id, org_id, name, owner_subject, config, state, created_at, updated_at
             FROM bots WHERE state = 'active' ORDER BY created_at ASC"
        };
        let rows = sqlx::query(sql)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_bot).collect()
    }

    async fn set_state(&self, bot_id: Uuid, state: BotState) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("UPDATE bots SET state = $1, updated_at = $2 WHERE id = $3")
            .bind(state.as_db_str())
            .bind(audit::normalize_timestamp(Utc::now()))
            .bind(bot_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl SandboxRepo for PgOrgScope {
    async fn upsert(&self, record: SandboxRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO sandboxes (id, org_id, bot_id, driver, state, host_ref, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (id) DO UPDATE
               SET state = EXCLUDED.state, host_ref = EXCLUDED.host_ref",
        )
        .bind(record.id.as_uuid())
        .bind(record.org_id.as_uuid())
        .bind(record.bot_id)
        .bind(&record.driver)
        .bind(&record.state)
        .bind(&record.host_ref)
        .bind(audit::normalize_timestamp(record.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, sandbox_id: SandboxId) -> Result<Option<SandboxRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, driver, state, host_ref, created_at
             FROM sandboxes WHERE id = $1",
        )
        .bind(sandbox_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| SandboxRecord {
            id: SandboxId::from_uuid(r.get("id")),
            org_id: OrgId::from_uuid(r.get("org_id")),
            bot_id: r.get("bot_id"),
            driver: r.get("driver"),
            state: r.get("state"),
            host_ref: r.get("host_ref"),
            created_at: audit::normalize_timestamp(r.get("created_at")),
        }))
    }

    async fn list_by_bot(&self, bot_id: Uuid) -> Result<Vec<SandboxRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, driver, state, host_ref, created_at
             FROM sandboxes WHERE bot_id = $1 ORDER BY created_at ASC",
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| SandboxRecord {
                id: SandboxId::from_uuid(r.get("id")),
                org_id: OrgId::from_uuid(r.get("org_id")),
                bot_id: r.get("bot_id"),
                driver: r.get("driver"),
                state: r.get("state"),
                host_ref: r.get("host_ref"),
                created_at: audit::normalize_timestamp(r.get("created_at")),
            })
            .collect())
    }
}

#[async_trait]
impl SessionRepo for PgOrgScope {
    async fn create(&self, record: SessionRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO sessions (id, org_id, bot_id, subject_id, title, created_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.bot_id)
        .bind(record.subject_id.as_uuid())
        .bind(&record.title)
        .bind(audit::normalize_timestamp(record.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, session_id: Uuid) -> Result<Option<SessionRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, subject_id, title, created_at
             FROM sessions WHERE id = $1 AND NOT tombstoned",
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| SessionRecord {
            id: r.get("id"),
            org_id: OrgId::from_uuid(r.get("org_id")),
            bot_id: r.get("bot_id"),
            subject_id: SubjectId::from_uuid(r.get("subject_id")),
            title: r.get("title"),
            created_at: audit::normalize_timestamp(r.get("created_at")),
        }))
    }

    async fn list_by_bot(
        &self,
        bot_id: Uuid,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SessionRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, subject_id, title, created_at
             FROM sessions WHERE bot_id = $1 AND NOT tombstoned
             ORDER BY created_at ASC LIMIT $2 OFFSET $3",
        )
        .bind(bot_id)
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| SessionRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                bot_id: r.get("bot_id"),
                subject_id: SubjectId::from_uuid(r.get("subject_id")),
                title: r.get("title"),
                created_at: audit::normalize_timestamp(r.get("created_at")),
            })
            .collect())
    }

    async fn delete(&self, session_id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let changed =
            sqlx::query("UPDATE sessions SET tombstoned = true WHERE id = $1 AND NOT tombstoned")
                .bind(session_id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .rows_affected();
        if changed == 0 {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        }
        sqlx::query("UPDATE messages SET tombstoned = true WHERE session_id = $1")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }
}

impl PgOrgScope {
    /// Adds a message at the end of its conversation.
    #[allow(clippy::too_many_arguments)]
    async fn insert_message(
        &self,
        tx: &mut sqlx::PgConnection,
        session_id: Uuid,
        subject_id: SubjectId,
        role: MessageRole,
        content_enc: Vec<u8>,
        content_key_ref: &str,
        tainted: bool,
    ) -> Result<MessageRecord, StoreError> {
        sqlx::query("SELECT id FROM sessions WHERE id = $1 FOR UPDATE")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let last_seq: Option<i64> =
            sqlx::query_scalar("SELECT MAX(seq) FROM messages WHERE session_id = $1")
                .bind(session_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        let next_seq = last_seq.unwrap_or(0) + 1;
        let id = Uuid::new_v4();
        let created_at = audit::normalize_timestamp(Utc::now());

        sqlx::query(
            "INSERT INTO messages
             (id, org_id, session_id, subject_id, seq, role, content_enc, content_key_ref, tainted, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(id)
        .bind(self.org_id.as_uuid())
        .bind(session_id)
        .bind(subject_id.as_uuid())
        .bind(next_seq)
        .bind(role.as_db_str())
        .bind(&content_enc)
        .bind(content_key_ref)
        .bind(tainted)
        .bind(created_at)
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
impl MessageRepo for PgOrgScope {
    async fn append(
        &self,
        session_id: Uuid,
        subject_id: SubjectId,
        role: MessageRole,
        content_enc: Vec<u8>,
        content_key_ref: &str,
        tainted: bool,
    ) -> Result<MessageRecord, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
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
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, session_id, subject_id, seq, role, content_enc, content_key_ref, tainted, created_at
             FROM messages WHERE session_id = $1 AND seq > $2 ORDER BY seq ASC LIMIT $3",
        )
        .bind(session_id)
        .bind(after_seq as i64)
        .bind(limit as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let role_s: String = r.get("role");
            let seq: i64 = r.get("seq");
            out.push(MessageRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                session_id: r.get("session_id"),
                subject_id: SubjectId::from_uuid(r.get("subject_id")),
                seq: seq as u64,
                role: MessageRole::from_db_str(&role_s)
                    .ok_or_else(|| StoreError::Backend(format!("invalid message role {role_s}")))?,
                content_enc: r.get("content_enc"),
                content_key_ref: r.get("content_key_ref"),
                tainted: r.get("tainted"),
                created_at: audit::normalize_timestamp(r.get("created_at")),
            });
        }
        Ok(out)
    }
}

#[async_trait]
impl RunRepo for PgOrgScope {
    async fn create(&self, record: RunRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO runs
             (id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.session_id)
        .bind(record.bot_id)
        .bind(record.state.as_db_str())
        .bind(&record.claimed_by)
        .bind(record.claim_expires_at.map(audit::normalize_timestamp))
        .bind(record.tainted)
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(record.finished_at.map(audit::normalize_timestamp))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, run_id: Uuid) -> Result<Option<RunRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at
             FROM runs WHERE id = $1",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_run).transpose()
    }

    async fn claim_next(
        &self,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<Option<RunRecord>, StoreError> {
        let now = audit::normalize_timestamp(now);
        let new_exp = audit::normalize_timestamp(now + Duration::seconds(lease_ttl_secs));
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let candidate: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM runs
             WHERE ((state = 'queued' AND (claim_expires_at IS NULL OR claim_expires_at <= $1))
                OR (state = 'running' AND claim_expires_at IS NOT NULL AND claim_expires_at <= $1)
                OR (state = 'paused_lease' AND NOT EXISTS (
                    SELECT 1 FROM control_leases l
                    WHERE l.sandbox_id = runs.bot_id AND l.released_at IS NULL
                      AND l.expires_at > $1)))
               AND NOT EXISTS (SELECT 1 FROM run_pauses p WHERE p.run_id = runs.id)
             ORDER BY created_at ASC
             LIMIT 1
             FOR UPDATE SKIP LOCKED",
        )
        .bind(now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(run_id) = candidate else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };

        let row = sqlx::query(
            "UPDATE runs
             SET state = 'running', claimed_by = $1, claim_expires_at = $2,
                 recoveries = CASE
                   WHEN state <> 'running' THEN recoveries
                   WHEN recovered_steps = (SELECT COUNT(*) FROM run_steps s
                        WHERE s.run_id = runs.id AND s.result_enc IS NOT NULL) THEN recoveries + 1
                   ELSE 1 END,
                 recovered_steps = CASE
                   WHEN state <> 'running' THEN recovered_steps
                   ELSE (SELECT COUNT(*) FROM run_steps s
                        WHERE s.run_id = runs.id AND s.result_enc IS NOT NULL) END
             WHERE id = $3
             RETURNING id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at",
        )
        .bind(worker_id)
        .bind(new_exp)
        .bind(run_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        parse_run(&row).map(Some)
    }

    async fn recoveries(&self, run_id: Uuid) -> Result<u32, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let n: Option<i32> = sqlx::query_scalar("SELECT recoveries FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(n.and_then(|n| u32::try_from(n).ok()).unwrap_or(0))
    }

    async fn claim(
        &self,
        run_id: Uuid,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<bool, StoreError> {
        let now = audit::normalize_timestamp(now);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE runs SET claimed_by = $1, claim_expires_at = $2
             WHERE id = $3 AND finished_at IS NULL
               AND (claimed_by IS NULL OR claimed_by = $1
                    OR claim_expires_at IS NULL OR claim_expires_at <= $4)",
        )
        .bind(worker_id)
        .bind(now + Duration::seconds(lease_ttl_secs))
        .bind(run_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn update_state(
        &self,
        run_id: Uuid,
        state: RunState,
        tainted: bool,
        finished_at: Option<DateTime<Utc>>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res =
            sqlx::query("UPDATE runs SET state = $1, tainted = $2, finished_at = $3 WHERE id = $4")
                .bind(state.as_db_str())
                .bind(tainted)
                .bind(finished_at.map(audit::normalize_timestamp))
                .bind(run_id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn complete(
        &self,
        run_id: Uuid,
        reply: Option<NewReply>,
        tainted: bool,
        finished_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let ended = sqlx::query(
            "UPDATE runs SET state = 'completed', tainted = $1, finished_at = $2
             WHERE id = $3 AND state <> 'cancelled'",
        )
        .bind(tainted)
        .bind(audit::normalize_timestamp(finished_at))
        .bind(run_id)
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
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE runs SET state = 'cancelled', finished_at = $1
             WHERE id = $2 AND state NOT IN ('completed', 'failed', 'cancelled')",
        )
        .bind(audit::normalize_timestamp(finished_at))
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_by_session(&self, session_id: Uuid) -> Result<Vec<RunRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, session_id, bot_id, state, claimed_by, claim_expires_at, tainted, created_at, finished_at
             FROM runs WHERE session_id = $1 ORDER BY created_at ASC",
        )
        .bind(session_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_run).collect()
    }
}

#[async_trait]
impl StepRepo for PgOrgScope {
    async fn record_intent(&self, step: RunStepRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO run_steps
             (run_id, org_id, step_no, kind, idempotency_key, idempotent, intent_enc, result_enc, started_at, finished_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(step.run_id)
        .bind(step.org_id.as_uuid())
        .bind(step.step_no as i32)
        .bind(&step.kind)
        .bind(&step.idempotency_key)
        .bind(step.idempotent)
        .bind(&step.intent_enc)
        .bind(&step.result_enc)
        .bind(audit::normalize_timestamp(step.started_at))
        .bind(step.finished_at.map(audit::normalize_timestamp))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn record_result(
        &self,
        run_id: Uuid,
        step_no: u32,
        result_enc: Vec<u8>,
        finished_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "UPDATE run_steps SET result_enc = $1, finished_at = $2 WHERE run_id = $3 AND step_no = $4",
        )
        .bind(&result_enc)
        .bind(audit::normalize_timestamp(finished_at))
        .bind(run_id)
        .bind(step_no as i32)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn restart_step(
        &self,
        run_id: Uuid,
        step_no: u32,
        started_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "UPDATE run_steps SET started_at = $1
             WHERE run_id = $2 AND step_no = $3 AND result_enc IS NULL",
        )
        .bind(audit::normalize_timestamp(started_at))
        .bind(run_id)
        .bind(step_no as i32)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn discard_open_step(&self, run_id: Uuid, step_no: u32) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "DELETE FROM run_steps WHERE run_id = $1 AND step_no = $2 AND result_enc IS NULL",
        )
        .bind(run_id)
        .bind(step_no as i32)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_steps(&self, run_id: Uuid) -> Result<Vec<RunStepRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT run_id, org_id, step_no, kind, idempotency_key, idempotent, intent_enc, result_enc, started_at, finished_at
             FROM run_steps WHERE run_id = $1 ORDER BY step_no ASC",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let step_no: i32 = r.get("step_no");
                let fin: Option<DateTime<Utc>> = r.get("finished_at");
                RunStepRecord {
                    run_id: r.get("run_id"),
                    org_id: OrgId::from_uuid(r.get("org_id")),
                    step_no: step_no as u32,
                    kind: r.get("kind"),
                    idempotency_key: r.get("idempotency_key"),
                    idempotent: r.get("idempotent"),
                    intent_enc: r.get("intent_enc"),
                    result_enc: r.get("result_enc"),
                    started_at: audit::normalize_timestamp(r.get("started_at")),
                    finished_at: fin.map(audit::normalize_timestamp),
                }
            })
            .collect())
    }
}

#[async_trait]
impl ProviderConnectionRepo for PgOrgScope {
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
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "INSERT INTO provider_connections (id, org_id, provider, base_url, key_enc, key_ref, label, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (id) DO UPDATE
               SET provider = EXCLUDED.provider,
                   base_url = EXCLUDED.base_url,
                   key_enc = EXCLUDED.key_enc,
                   key_ref = EXCLUDED.key_ref,
                   label = EXCLUDED.label
             RETURNING id, org_id, provider, base_url, key_enc, key_ref, label, created_at",
        )
        .bind(id)
        .bind(self.org_id.as_uuid())
        .bind(provider)
        .bind(base_url)
        .bind(&key_enc)
        .bind(key_ref)
        .bind(label)
        .bind(created_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;

        Ok(ProviderConnectionRecord {
            id: row.get("id"),
            org_id: OrgId::from_uuid(row.get("org_id")),
            provider: row.get("provider"),
            base_url: row.get("base_url"),
            key_enc: row.get("key_enc"),
            key_ref: row.get("key_ref"),
            label: row.get("label"),
            created_at: audit::normalize_timestamp(row.get("created_at")),
        })
    }

    async fn get_decrypted(
        &self,
        id: Uuid,
    ) -> Result<Option<(ProviderConnectionRecord, Option<Zeroizing<String>>)>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, provider, base_url, key_enc, key_ref, label, created_at
             FROM provider_connections WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;

        let Some(r) = row else {
            return Ok(None);
        };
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
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                provider: r.get("provider"),
                base_url: r.get("base_url"),
                key_enc,
                key_ref: r.get("key_ref"),
                label: r.get("label"),
                created_at: audit::normalize_timestamp(r.get("created_at")),
            },
            decrypted,
        )))
    }

    async fn list(&self) -> Result<Vec<ProviderConnectionRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, provider, base_url, key_enc, key_ref, label, created_at
             FROM provider_connections ORDER BY created_at ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| ProviderConnectionRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                provider: r.get("provider"),
                base_url: r.get("base_url"),
                key_enc: r.get("key_enc"),
                key_ref: r.get("key_ref"),
                label: r.get("label"),
                created_at: audit::normalize_timestamp(r.get("created_at")),
            })
            .collect())
    }

    async fn delete(&self, id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM provider_connections WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl UsageRepo for PgOrgScope {
    async fn record(&self, record: UsageRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO usage_records
             (id, org_id, run_id, provider, model, input_tokens, output_tokens, cached_tokens, figure_kind, cost_micro_eur, reported_cost_micro, reported_currency, price_table_version, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(record.id)
        .bind(record.org_id.as_uuid())
        .bind(record.run_id)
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
        .bind(audit::normalize_timestamp(record.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_by_run(&self, run_id: Uuid) -> Result<Vec<UsageRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, provider, model, input_tokens, output_tokens, cached_tokens, figure_kind, cost_micro_eur, reported_cost_micro, reported_currency, price_table_version, created_at
             FROM usage_records WHERE run_id = $1 ORDER BY created_at ASC",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| UsageRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                run_id: r.get("run_id"),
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
                created_at: audit::normalize_timestamp(r.get("created_at")),
            })
            .collect())
    }

    async fn list_org(&self, limit: u32) -> Result<Vec<UsageRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, provider, model, input_tokens, output_tokens, cached_tokens, figure_kind, cost_micro_eur, reported_cost_micro, reported_currency, price_table_version, created_at
             FROM (SELECT * FROM usage_records ORDER BY created_at DESC LIMIT $1) newest
             ORDER BY created_at ASC",
        )
        .bind(limit as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| UsageRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                run_id: r.get("run_id"),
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
                created_at: audit::normalize_timestamp(r.get("created_at")),
            })
            .collect())
    }

    async fn totals(&self) -> Result<UsageTotals, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT COUNT(*)::bigint AS n, COALESCE(SUM(cost_micro_eur), 0)::bigint AS cost
             FROM usage_records",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(UsageTotals {
            total_records: row.get("n"),
            total_cost_micro_eur: row.get("cost"),
        })
    }
}

#[async_trait]
impl LeaseRepo for PgOrgScope {
    async fn try_acquire(
        &self,
        sandbox_id: SandboxId,
        holder_subject: SubjectId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, StoreError> {
        let now = audit::normalize_timestamp(now);
        let expires_at = audit::normalize_timestamp(now + Duration::seconds(ttl_secs));
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;

        sqlx::query(
            "UPDATE control_leases SET released_at = $1, release_reason = 'expired'
             WHERE sandbox_id = $2 AND released_at IS NULL AND expires_at <= $1",
        )
        .bind(now)
        .bind(sandbox_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let id = Uuid::new_v4();
        let row = sqlx::query(
            "INSERT INTO control_leases
             (id, org_id, sandbox_id, holder_subject, acquired_at, heartbeat_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $5, $6)
             RETURNING id, org_id, sandbox_id, holder_subject, acquired_at, heartbeat_at, expires_at, released_at, release_reason",
        )
        .bind(id)
        .bind(self.org_id.as_uuid())
        .bind(sandbox_id.as_uuid())
        .bind(holder_subject.as_uuid())
        .bind(now)
        .bind(expires_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;

        Ok(parse_lease(&row))
    }

    async fn heartbeat(
        &self,
        lease_id: Uuid,
        holder_subject: SubjectId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, StoreError> {
        let now = audit::normalize_timestamp(now);
        let expires_at = audit::normalize_timestamp(now + Duration::seconds(ttl_secs));
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "UPDATE control_leases
             SET heartbeat_at = $1, expires_at = $2
             WHERE id = $3 AND holder_subject = $4 AND released_at IS NULL AND expires_at > $1
             RETURNING id, org_id, sandbox_id, holder_subject, acquired_at, heartbeat_at, expires_at, released_at, release_reason",
        )
        .bind(now)
        .bind(expires_at)
        .bind(lease_id)
        .bind(holder_subject.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;

        row.as_ref()
            .map(parse_lease)
            .ok_or_else(|| StoreError::Conflict("lease not active or owned by holder".into()))
    }

    async fn release(
        &self,
        lease_id: Uuid,
        holder_subject: SubjectId,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let now = audit::normalize_timestamp(now);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE control_leases
             SET released_at = $1, release_reason = $2
             WHERE id = $3 AND holder_subject = $4 AND released_at IS NULL",
        )
        .bind(now)
        .bind(reason)
        .bind(lease_id)
        .bind(holder_subject.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn active_for_sandbox(
        &self,
        sandbox_id: SandboxId,
        now: DateTime<Utc>,
    ) -> Result<Option<ControlLeaseRecord>, StoreError> {
        let now = audit::normalize_timestamp(now);
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, sandbox_id, holder_subject, acquired_at, heartbeat_at, expires_at, released_at, release_reason
             FROM control_leases
             WHERE sandbox_id = $1 AND released_at IS NULL AND expires_at > $2",
        )
        .bind(sandbox_id.as_uuid())
        .bind(now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.as_ref().map(parse_lease))
    }
}
