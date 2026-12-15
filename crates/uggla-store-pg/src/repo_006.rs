use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use sqlx::{Row, postgres::PgRow};
use uggla_core::{OrgId, SubjectId};
use uggla_store::audit;
use uggla_store::{
    BotSkillAllowRecord, EventDeliveryRecord, EventDeliveryState, EventRepo,
    EventSubscriptionRecord, MemoryRecord, MemoryRepo, MemoryStatus, ProposalKind, ProposalRecord,
    ProposalRepo, ProposalState, ReceiptRecord, ReceiptRepo, RoutineAutonomy, RoutineCatchup,
    RoutineDeletion, RoutineFireRecord, RoutineFireState, RoutineRecord, RoutineRepo, RunState,
    SkillRecord, SkillRepo, SkillVersionRecord, StoreError, TeachRecordingRecord,
};
use uuid::Uuid;

use crate::{PgOrgScope, begin_scoped_tx, map_sqlx_error};

fn parse_digest32(bytes: Vec<u8>, field: &str) -> Result<[u8; 32], StoreError> {
    bytes
        .try_into()
        .map_err(|_| StoreError::Backend(format!("invalid {field} length")))
}

fn parse_routine(r: &PgRow) -> Result<RoutineRecord, StoreError> {
    let aut_s: String = r.get("autonomy");
    let cat_s: String = r.get("catchup");
    Ok(RoutineRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        bot_id: r.get("bot_id"),
        name: r.get("name"),
        trigger: r.get("trigger"),
        tz: r.get("tz"),
        prompt: r.get("prompt"),
        skill_ids: r.get("skill_ids"),
        autonomy: RoutineAutonomy::from_db_str(&aut_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid autonomy {aut_s}")))?,
        catchup: RoutineCatchup::from_db_str(&cat_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid catchup {cat_s}")))?,
        catchup_max: r.get("catchup_max"),
        max_concurrent: r.get("max_concurrent"),
        retry: r.get("retry"),
        budget_id: r.get("budget_id"),
        enabled: r.get("enabled"),
        version: r.get("version"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    })
}

fn parse_fire(r: &PgRow) -> Result<RoutineFireRecord, StoreError> {
    let st_s: String = r.get("state");
    let exp: Option<DateTime<Utc>> = r.get("claim_expires_at");
    let next_at: Option<DateTime<Utc>> = r.get("next_attempt_at");
    Ok(RoutineFireRecord {
        routine_id: r.get("routine_id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        due_at: audit::normalize_timestamp(r.get("due_at")),
        run_id: r.get("run_id"),
        state: RoutineFireState::from_db_str(&st_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid fire state {st_s}")))?,
        attempt: r.get("attempt"),
        claimed_by: r.get("claimed_by"),
        claim_expires_at: exp.map(audit::normalize_timestamp),
        next_attempt_at: next_at.map(audit::normalize_timestamp),
    })
}

fn parse_memory(r: &PgRow) -> Result<MemoryRecord, StoreError> {
    let st_s: String = r.get("status");
    let sub: Option<Uuid> = r.get("subject_id");
    Ok(MemoryRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        bot_id: r.get("bot_id"),
        subject_id: sub.map(SubjectId::from_uuid),
        content_enc: r.get("content_enc"),
        key_id: r.get("key_id"),
        embedding: r.get("embedding"),
        status: MemoryStatus::from_db_str(&st_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid memory status {st_s}")))?,
        source_run: r.get("source_run"),
        tainted_source: r.get("tainted_source"),
        version: r.get("version"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
        tombstoned: r.get("tombstoned"),
    })
}

fn parse_skill_version(r: &PgRow) -> Result<SkillVersionRecord, StoreError> {
    Ok(SkillVersionRecord {
        id: r.get("id"),
        skill_id: r.get("skill_id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        version: r.get("version"),
        digest: parse_digest32(r.get("digest"), "skill digest")?,
        content_ref: r.get("content_ref"),
        permissions_declared: r.get("permissions_declared"),
        created_by: SubjectId::from_uuid(r.get("created_by")),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    })
}

fn parse_receipt(r: &PgRow) -> Result<ReceiptRecord, StoreError> {
    Ok(ReceiptRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        run_id: r.get("run_id"),
        entries_hash: parse_digest32(r.get("entries_hash"), "entries_hash")?,
        final_hash: parse_digest32(r.get("final_hash"), "final_hash")?,
        signature: r.get("signature"),
        key_id: r.get("key_id"),
        algo: r.get("algo"),
        body: r.get("body"),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    })
}

fn parse_proposal(r: &PgRow) -> Result<ProposalRecord, StoreError> {
    let k_s: String = r.get("kind");
    let st_s: String = r.get("state");
    let dec_by: Option<Uuid> = r.get("decided_by");
    let dec_at: Option<DateTime<Utc>> = r.get("decided_at");
    Ok(ProposalRecord {
        id: r.get("id"),
        org_id: OrgId::from_uuid(r.get("org_id")),
        kind: ProposalKind::from_db_str(&k_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid proposal kind {k_s}")))?,
        target_id: r.get("target_id"),
        diff_enc: r.get("diff_enc"),
        evidence: r.get("evidence"),
        tainted: r.get("tainted"),
        state: ProposalState::from_db_str(&st_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid proposal state {st_s}")))?,
        decided_by: dec_by.map(SubjectId::from_uuid),
        decided_at: dec_at.map(audit::normalize_timestamp),
        created_at: audit::normalize_timestamp(r.get("created_at")),
    })
}

#[async_trait]
impl RoutineRepo for PgOrgScope {
    async fn upsert(&self, record: RoutineRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO routines
               (id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
             ON CONFLICT (id) DO UPDATE
               SET name = EXCLUDED.name,
                   trigger = EXCLUDED.trigger,
                   tz = EXCLUDED.tz,
                   prompt = EXCLUDED.prompt,
                   skill_ids = EXCLUDED.skill_ids,
                   autonomy = EXCLUDED.autonomy,
                   catchup = EXCLUDED.catchup,
                   catchup_max = EXCLUDED.catchup_max,
                   max_concurrent = EXCLUDED.max_concurrent,
                   retry = EXCLUDED.retry,
                   budget_id = EXCLUDED.budget_id,
                   enabled = EXCLUDED.enabled,
                   version = EXCLUDED.version",
        )
        .bind(record.id)
        .bind(self.org_id.as_uuid())
        .bind(record.bot_id)
        .bind(&record.name)
        .bind(&record.trigger)
        .bind(&record.tz)
        .bind(&record.prompt)
        .bind(&record.skill_ids)
        .bind(record.autonomy.as_db_str())
        .bind(record.catchup.as_db_str())
        .bind(record.catchup_max)
        .bind(record.max_concurrent)
        .bind(&record.retry)
        .bind(record.budget_id)
        .bind(record.enabled)
        .bind(record.version)
        .bind(audit::normalize_timestamp(record.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<RoutineRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                    catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at
             FROM routines WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_routine).transpose()
    }

    async fn list(&self, enabled_only: bool) -> Result<Vec<RoutineRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = if enabled_only {
            sqlx::query(
                "SELECT id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                        catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at
                 FROM routines WHERE enabled = true ORDER BY created_at ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                        catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at
                 FROM routines ORDER BY created_at ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_routine).collect()
    }

    async fn set_enabled(&self, id: Uuid, enabled: bool) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("UPDATE routines SET enabled = $1 WHERE id = $2")
            .bind(enabled)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete(&self, id: Uuid, now: DateTime<Utc>) -> Result<RoutineDeletion, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        // Lock the fires first: a claim skips locked rows, so none can start under us.
        sqlx::query("SELECT 1 FROM routine_fires WHERE routine_id = $1 FOR UPDATE")
            .bind(id)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let busy: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM routine_fires rf
             LEFT JOIN runs r ON r.id = rf.run_id
             WHERE rf.routine_id = $1
               AND (r.state IN ('queued','running','paused_lease','suspended_approval','needs_attention')
                    OR (rf.state = 'pending' AND rf.claim_expires_at > $2))",
        )
        .bind(id)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if busy > 0 {
            return Ok(RoutineDeletion::Busy);
        }
        for sql in [
            "DELETE FROM event_deliveries WHERE subscription_id IN
               (SELECT id FROM event_subscriptions WHERE routine_id = $1)",
            "DELETE FROM event_subscriptions WHERE routine_id = $1",
            "DELETE FROM webhook_deliveries WHERE routine_id = $1",
            "DELETE FROM routine_fires WHERE routine_id = $1",
        ] {
            sqlx::query(sql)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        }
        let res = sqlx::query("DELETE FROM routines WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(if res.rows_affected() > 0 {
            RoutineDeletion::Deleted
        } else {
            RoutineDeletion::NotFound
        })
    }

    async fn record_fire(&self, fire: RoutineFireRecord) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "INSERT INTO routine_fires
               (routine_id, org_id, due_at, run_id, state, attempt, claimed_by, claim_expires_at, next_attempt_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (routine_id, due_at) DO NOTHING",
        )
        .bind(fire.routine_id)
        .bind(self.org_id.as_uuid())
        .bind(audit::normalize_timestamp(fire.due_at))
        .bind(fire.run_id)
        .bind(fire.state.as_db_str())
        .bind(fire.attempt)
        .bind(&fire.claimed_by)
        .bind(fire.claim_expires_at.map(audit::normalize_timestamp))
        .bind(fire.next_attempt_at.map(audit::normalize_timestamp))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn claim_next_fire(
        &self,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<Option<RoutineFireRecord>, StoreError> {
        let now = audit::normalize_timestamp(now);
        let new_exp = audit::normalize_timestamp(now + Duration::seconds(lease_ttl_secs));
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;

        let candidate: Option<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            "SELECT rf.routine_id, rf.due_at
             FROM routine_fires rf
             INNER JOIN routines r ON r.id = rf.routine_id
             WHERE r.enabled = true
               AND rf.due_at <= $1
               AND (
                    (rf.state = 'pending' AND (rf.claim_expires_at IS NULL OR rf.claim_expires_at <= $1))
                 OR (rf.state = 'failed' AND rf.next_attempt_at IS NOT NULL AND rf.next_attempt_at <= $1
                     AND (rf.claim_expires_at IS NULL OR rf.claim_expires_at <= $1))
               )
             ORDER BY rf.due_at ASC, rf.routine_id ASC
             LIMIT 1
             FOR UPDATE OF rf SKIP LOCKED",
        )
        .bind(now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some((routine_id, due_at)) = candidate else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };

        let row = sqlx::query(
            "UPDATE routine_fires
             SET claimed_by = $1, claim_expires_at = $2, state = 'pending', next_attempt_at = NULL
             WHERE routine_id = $3 AND due_at = $4
             RETURNING routine_id, org_id, due_at, run_id, state, attempt, claimed_by, claim_expires_at, next_attempt_at",
        )
        .bind(worker_id)
        .bind(new_exp)
        .bind(routine_id)
        .bind(due_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        parse_fire(&row).map(Some)
    }

    async fn mark_fire_started(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        worker_id: &str,
        run_id: Uuid,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'started', run_id = $1, claimed_by = NULL, claim_expires_at = NULL, next_attempt_at = NULL
             WHERE routine_id = $2 AND due_at = $3 AND claimed_by = $4 AND state = 'pending'",
        )
        .bind(run_id)
        .bind(routine_id)
        .bind(audit::normalize_timestamp(due_at))
        .bind(worker_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn schedule_fire_retry(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        worker_id: &str,
        next_attempt: i32,
        next_attempt_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'failed', attempt = $1, next_attempt_at = $2, claimed_by = NULL, claim_expires_at = NULL
             WHERE routine_id = $3 AND due_at = $4 AND (claimed_by = $5 OR claimed_by IS NULL)",
        )
        .bind(next_attempt)
        .bind(audit::normalize_timestamp(next_attempt_at))
        .bind(routine_id)
        .bind(audit::normalize_timestamp(due_at))
        .bind(worker_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn mark_fire_skipped(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'skipped', claimed_by = NULL, claim_expires_at = NULL, next_attempt_at = NULL
             WHERE routine_id = $1 AND due_at = $2",
        )
        .bind(routine_id)
        .bind(audit::normalize_timestamp(due_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn mark_fire_failed(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        attempt: i32,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'failed', attempt = $1, next_attempt_at = NULL, claimed_by = NULL, claim_expires_at = NULL
             WHERE routine_id = $2 AND due_at = $3",
        )
        .bind(attempt)
        .bind(routine_id)
        .bind(audit::normalize_timestamp(due_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_fires(&self, routine_id: Uuid) -> Result<Vec<RoutineFireRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT routine_id, org_id, due_at, run_id, state, attempt, claimed_by, claim_expires_at, next_attempt_at
             FROM routine_fires WHERE routine_id = $1 ORDER BY due_at ASC",
        )
        .bind(routine_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_fire).collect()
    }

    async fn count_active_runs_for_routine(&self, routine_id: Uuid) -> Result<u64, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM routine_fires rf
             INNER JOIN runs r ON r.id = rf.run_id
             WHERE rf.routine_id = $1
               AND r.state IN ('queued','running','paused_lease','suspended_approval')",
        )
        .bind(routine_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(cnt.max(0) as u64)
    }

    async fn get_fire_by_run(&self, run_id: Uuid) -> Result<Option<RoutineFireRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT rf.routine_id, rf.org_id, rf.due_at, rf.run_id, rf.state, rf.attempt, rf.claimed_by, rf.claim_expires_at, rf.next_attempt_at
             FROM routine_fires rf WHERE rf.run_id = $1",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_fire).transpose()
    }

    async fn list_fires_by_run_state(
        &self,
        state: RunState,
    ) -> Result<Vec<RoutineFireRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT rf.routine_id, rf.org_id, rf.due_at, rf.run_id, rf.state, rf.attempt, rf.claimed_by, rf.claim_expires_at, rf.next_attempt_at
             FROM routine_fires rf
             INNER JOIN runs r ON r.id = rf.run_id
             WHERE rf.state = 'started' AND r.state = $1
             ORDER BY rf.due_at ASC",
        )
        .bind(state.as_db_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_fire).collect()
    }

    async fn latest_fire_due(&self, routine_id: Uuid) -> Result<Option<DateTime<Utc>>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let due: Option<DateTime<Utc>> =
            sqlx::query_scalar("SELECT MAX(due_at) FROM routine_fires WHERE routine_id = $1")
                .bind(routine_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(due)
    }

    async fn record_webhook_delivery(
        &self,
        routine_id: Uuid,
        idempotency_key: &str,
        received_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "INSERT INTO webhook_deliveries (routine_id, org_id, idempotency_key, received_at)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (routine_id, idempotency_key) DO NOTHING",
        )
        .bind(routine_id)
        .bind(self.org_id.as_uuid())
        .bind(idempotency_key)
        .bind(audit::normalize_timestamp(received_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl MemoryRepo for PgOrgScope {
    async fn insert(&self, record: MemoryRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO memories
               (id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                status, source_run, tainted_source, version, created_at, tombstoned)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        )
        .bind(record.id)
        .bind(self.org_id.as_uuid())
        .bind(record.bot_id)
        .bind(record.subject_id.map(|s| s.as_uuid()))
        .bind(&record.content_enc)
        .bind(record.key_id)
        .bind(&record.embedding)
        .bind(record.status.as_db_str())
        .bind(record.source_run)
        .bind(record.tainted_source)
        .bind(record.version)
        .bind(audit::normalize_timestamp(record.created_at))
        .bind(record.tombstoned)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<MemoryRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                    status, source_run, tainted_source, version, created_at, tombstoned
             FROM memories WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_memory).transpose()
    }

    async fn list_by_bot(
        &self,
        bot_id: Uuid,
        status: Option<MemoryStatus>,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = if let Some(st) = status {
            sqlx::query(
                "SELECT id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                        status, source_run, tainted_source, version, created_at, tombstoned
                 FROM memories
                 WHERE bot_id = $1 AND status = $2 AND tombstoned = false
                 ORDER BY created_at ASC",
            )
            .bind(bot_id)
            .bind(st.as_db_str())
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                        status, source_run, tainted_source, version, created_at, tombstoned
                 FROM memories
                 WHERE bot_id = $1 AND tombstoned = false
                 ORDER BY created_at ASC",
            )
            .bind(bot_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_memory).collect()
    }

    async fn promote_pending(&self, id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE memories SET status = 'active', version = version + 1
             WHERE id = $1 AND status = 'pending' AND tombstoned = false",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn update_content(
        &self,
        id: Uuid,
        content_enc: Vec<u8>,
        embedding: Option<Vec<u8>>,
        expected_version: i32,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE memories
             SET content_enc = $1, embedding = $2, version = version + 1
             WHERE id = $3 AND version = $4 AND tombstoned = false",
        )
        .bind(&content_enc)
        .bind(&embedding)
        .bind(id)
        .bind(expected_version)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn supersede(&self, id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE memories SET status = 'superseded' WHERE id = $1 AND tombstoned = false",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn mark_deleted(&self, id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res =
            sqlx::query("UPDATE memories SET status = 'deleted', embedding = NULL WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn tombstone_by_subject(&self, subject_id: SubjectId) -> Result<u64, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE memories
             SET tombstoned = true, status = 'deleted', embedding = NULL
             WHERE subject_id = $1 AND tombstoned = false",
        )
        .bind(subject_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}

#[async_trait]
impl SkillRepo for PgOrgScope {
    async fn create_or_get_skill(&self, id: Uuid, name: &str) -> Result<SkillRecord, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO skills (id, org_id, name) VALUES ($1, $2, $3)
             ON CONFLICT (org_id, name) DO NOTHING",
        )
        .bind(id)
        .bind(self.org_id.as_uuid())
        .bind(name)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let row = sqlx::query("SELECT id, org_id, name FROM skills WHERE name = $1")
            .bind(name)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(SkillRecord {
            id: row.get("id"),
            org_id: OrgId::from_uuid(row.get("org_id")),
            name: row.get("name"),
        })
    }

    async fn get_skill_by_name(&self, name: &str) -> Result<Option<SkillRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query("SELECT id, org_id, name FROM skills WHERE name = $1")
            .bind(name)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| SkillRecord {
            id: r.get("id"),
            org_id: OrgId::from_uuid(r.get("org_id")),
            name: r.get("name"),
        }))
    }

    async fn list_skills(&self) -> Result<Vec<SkillRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query("SELECT id, org_id, name FROM skills ORDER BY name ASC")
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| SkillRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                name: r.get("name"),
            })
            .collect())
    }

    async fn publish_version(&self, version: SkillVersionRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO skill_versions
               (id, skill_id, org_id, version, digest, content_ref, permissions_declared, created_by, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(version.id)
        .bind(version.skill_id)
        .bind(self.org_id.as_uuid())
        .bind(version.version)
        .bind(version.digest.as_slice())
        .bind(&version.content_ref)
        .bind(&version.permissions_declared)
        .bind(version.created_by.as_uuid())
        .bind(audit::normalize_timestamp(version.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_version(&self, id: Uuid) -> Result<Option<SkillVersionRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, skill_id, org_id, version, digest, content_ref, permissions_declared, created_by, created_at
             FROM skill_versions WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_skill_version).transpose()
    }

    async fn list_versions(&self, skill_id: Uuid) -> Result<Vec<SkillVersionRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, skill_id, org_id, version, digest, content_ref, permissions_declared, created_by, created_at
             FROM skill_versions WHERE skill_id = $1 ORDER BY version ASC",
        )
        .bind(skill_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_skill_version).collect()
    }

    async fn allow_bot_skill(&self, allow: BotSkillAllowRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO bot_skill_allow (bot_id, org_id, skill_id, pinned_version_id)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (bot_id, skill_id) DO UPDATE
               SET pinned_version_id = EXCLUDED.pinned_version_id",
        )
        .bind(allow.bot_id)
        .bind(self.org_id.as_uuid())
        .bind(allow.skill_id)
        .bind(allow.pinned_version_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn revoke_bot_skill(&self, bot_id: Uuid, skill_id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM bot_skill_allow WHERE bot_id = $1 AND skill_id = $2")
            .bind(bot_id)
            .bind(skill_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_bot_allowed_skills(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<BotSkillAllowRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT bot_id, org_id, skill_id, pinned_version_id
             FROM bot_skill_allow WHERE bot_id = $1 ORDER BY skill_id ASC",
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| BotSkillAllowRecord {
                bot_id: r.get("bot_id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                skill_id: r.get("skill_id"),
                pinned_version_id: r.get("pinned_version_id"),
            })
            .collect())
    }
}

#[async_trait]
impl ReceiptRepo for PgOrgScope {
    async fn insert(&self, record: ReceiptRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO receipts
               (id, org_id, run_id, entries_hash, final_hash, signature, key_id, algo, body, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(record.id)
        .bind(self.org_id.as_uuid())
        .bind(record.run_id)
        .bind(record.entries_hash.as_slice())
        .bind(record.final_hash.as_slice())
        .bind(&record.signature)
        .bind(&record.key_id)
        .bind(&record.algo)
        .bind(&record.body)
        .bind(audit::normalize_timestamp(record.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_by_run(&self, run_id: Uuid) -> Result<Option<ReceiptRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, run_id, entries_hash, final_hash, signature, key_id, algo, body, created_at
             FROM receipts WHERE run_id = $1",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_receipt).transpose()
    }

    async fn list(&self) -> Result<Vec<ReceiptRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, entries_hash, final_hash, signature, key_id, algo, body, created_at
             FROM receipts ORDER BY created_at ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_receipt).collect()
    }
}

#[async_trait]
impl EventRepo for PgOrgScope {
    async fn upsert_subscription(&self, sub: EventSubscriptionRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO event_subscriptions
               (id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (id) DO UPDATE
               SET filter = EXCLUDED.filter,
                   cursor = COALESCE(EXCLUDED.cursor, event_subscriptions.cursor),
                   max_per_hour = EXCLUDED.max_per_hour,
                   enabled = EXCLUDED.enabled",
        )
        .bind(sub.id)
        .bind(self.org_id.as_uuid())
        .bind(sub.routine_id)
        .bind(&sub.connector)
        .bind(&sub.event_kind)
        .bind(&sub.filter)
        .bind(&sub.cursor)
        .bind(sub.max_per_hour)
        .bind(sub.enabled)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_subscription(
        &self,
        id: Uuid,
    ) -> Result<Option<EventSubscriptionRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled
             FROM event_subscriptions WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| EventSubscriptionRecord {
            id: r.get("id"),
            org_id: OrgId::from_uuid(r.get("org_id")),
            routine_id: r.get("routine_id"),
            connector: r.get("connector"),
            event_kind: r.get("event_kind"),
            filter: r.get("filter"),
            cursor: r.get("cursor"),
            max_per_hour: r.get("max_per_hour"),
            enabled: r.get("enabled"),
        }))
    }

    async fn list_subscriptions(
        &self,
        enabled_only: bool,
    ) -> Result<Vec<EventSubscriptionRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = if enabled_only {
            sqlx::query(
                "SELECT id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled
                 FROM event_subscriptions WHERE enabled = true ORDER BY id ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled
                 FROM event_subscriptions ORDER BY id ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|r| EventSubscriptionRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                routine_id: r.get("routine_id"),
                connector: r.get("connector"),
                event_kind: r.get("event_kind"),
                filter: r.get("filter"),
                cursor: r.get("cursor"),
                max_per_hour: r.get("max_per_hour"),
                enabled: r.get("enabled"),
            })
            .collect())
    }

    async fn update_cursor(
        &self,
        subscription_id: Uuid,
        cursor: Option<&str>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("UPDATE event_subscriptions SET cursor = $1 WHERE id = $2")
            .bind(cursor)
            .bind(subscription_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn record_delivery(&self, delivery: EventDeliveryRecord) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "INSERT INTO event_deliveries (subscription_id, org_id, event_id, run_id, state, received_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (subscription_id, event_id) DO NOTHING",
        )
        .bind(delivery.subscription_id)
        .bind(self.org_id.as_uuid())
        .bind(&delivery.event_id)
        .bind(delivery.run_id)
        .bind(delivery.state.as_db_str())
        .bind(audit::normalize_timestamp(delivery.received_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn has_delivery(
        &self,
        subscription_id: Uuid,
        event_id: &str,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM event_deliveries WHERE subscription_id = $1 AND event_id = $2)",
        )
        .bind(subscription_id)
        .bind(event_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(exists)
    }

    async fn count_started_since(
        &self,
        subscription_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<u64, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM event_deliveries
             WHERE subscription_id = $1 AND state = 'started' AND received_at >= $2",
        )
        .bind(subscription_id)
        .bind(audit::normalize_timestamp(since))
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(cnt.max(0) as u64)
    }

    async fn list_deliveries(
        &self,
        subscription_id: Uuid,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<EventDeliveryRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = if let Some(s) = since {
            sqlx::query(
                "SELECT subscription_id, org_id, event_id, run_id, state, received_at
                 FROM event_deliveries
                 WHERE subscription_id = $1 AND received_at >= $2
                 ORDER BY received_at ASC",
            )
            .bind(subscription_id)
            .bind(audit::normalize_timestamp(s))
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT subscription_id, org_id, event_id, run_id, state, received_at
                 FROM event_deliveries
                 WHERE subscription_id = $1
                 ORDER BY received_at ASC",
            )
            .bind(subscription_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let st_s: String = r.get("state");
                Ok(EventDeliveryRecord {
                    subscription_id: r.get("subscription_id"),
                    org_id: OrgId::from_uuid(r.get("org_id")),
                    event_id: r.get("event_id"),
                    run_id: r.get("run_id"),
                    state: EventDeliveryState::from_db_str(&st_s)
                        .ok_or_else(|| StoreError::Backend(format!("invalid state {st_s}")))?,
                    received_at: audit::normalize_timestamp(r.get("received_at")),
                })
            })
            .collect()
    }
}

#[async_trait]
impl ProposalRepo for PgOrgScope {
    async fn create_proposal(&self, proposal: ProposalRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO proposals
               (id, org_id, kind, target_id, diff_enc, evidence, tainted, state, decided_by, decided_at, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(proposal.id)
        .bind(self.org_id.as_uuid())
        .bind(proposal.kind.as_db_str())
        .bind(proposal.target_id)
        .bind(&proposal.diff_enc)
        .bind(&proposal.evidence)
        .bind(proposal.tainted)
        .bind(proposal.state.as_db_str())
        .bind(proposal.decided_by.map(|s| s.as_uuid()))
        .bind(proposal.decided_at.map(audit::normalize_timestamp))
        .bind(audit::normalize_timestamp(proposal.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_proposal(&self, id: Uuid) -> Result<Option<ProposalRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, kind, target_id, diff_enc, evidence, tainted, state, decided_by, decided_at, created_at
             FROM proposals WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.as_ref().map(parse_proposal).transpose()
    }

    async fn list_proposals(
        &self,
        kind: Option<ProposalKind>,
        state: Option<ProposalState>,
    ) -> Result<Vec<ProposalRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, kind, target_id, diff_enc, evidence, tainted, state, decided_by, decided_at, created_at
             FROM proposals
             WHERE ($1::text IS NULL OR kind = $1)
               AND ($2::text IS NULL OR state = $2)
             ORDER BY created_at ASC",
        )
        .bind(kind.map(|k| k.as_db_str().to_string()))
        .bind(state.map(|s| s.as_db_str().to_string()))
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.iter().map(parse_proposal).collect()
    }

    async fn decide_proposal(
        &self,
        id: Uuid,
        state: ProposalState,
        decided_by: SubjectId,
        decided_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE proposals
             SET state = $1, decided_by = $2, decided_at = $3
             WHERE id = $4 AND state = 'open'",
        )
        .bind(state.as_db_str())
        .bind(decided_by.as_uuid())
        .bind(audit::normalize_timestamp(decided_at))
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_teach_recording(&self, rec: TeachRecordingRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO teach_recordings
               (id, org_id, bot_id, recorded_by, events_enc, key_id, proposal_id, expires_at, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(rec.id)
        .bind(self.org_id.as_uuid())
        .bind(rec.bot_id)
        .bind(rec.recorded_by.as_uuid())
        .bind(&rec.events_enc)
        .bind(rec.key_id)
        .bind(rec.proposal_id)
        .bind(audit::normalize_timestamp(rec.expires_at))
        .bind(audit::normalize_timestamp(rec.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_teach_recording(
        &self,
        id: Uuid,
    ) -> Result<Option<TeachRecordingRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, recorded_by, events_enc, key_id, proposal_id, expires_at, created_at
             FROM teach_recordings WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| TeachRecordingRecord {
            id: r.get("id"),
            org_id: OrgId::from_uuid(r.get("org_id")),
            bot_id: r.get("bot_id"),
            recorded_by: SubjectId::from_uuid(r.get("recorded_by")),
            events_enc: r.get("events_enc"),
            key_id: r.get("key_id"),
            proposal_id: r.get("proposal_id"),
            expires_at: audit::normalize_timestamp(r.get("expires_at")),
            created_at: audit::normalize_timestamp(r.get("created_at")),
        }))
    }

    async fn purge_expired_teach_recordings(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM teach_recordings WHERE expires_at <= $1")
            .bind(audit::normalize_timestamp(now))
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}
