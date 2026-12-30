use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use sqlx::{Executor, Row, sqlite::SqliteRow};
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

use crate::{SqliteOrgScope, map_sqlx_error, parse_rfc3339_utc, parse_uuid_blob};

fn parse_digest32(bytes: Vec<u8>, field: &str) -> Result<[u8; 32], StoreError> {
    bytes
        .try_into()
        .map_err(|_| StoreError::Backend(format!("invalid {field} length")))
}

fn parse_opt_uuid(bytes: Option<Vec<u8>>) -> Result<Option<Uuid>, StoreError> {
    bytes.as_deref().map(parse_uuid_blob).transpose()
}

fn parse_routine(r: &SqliteRow) -> Result<RoutineRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let bot_b: Vec<u8> = r.get("bot_id");
    let trig_s: String = r.get("trigger");
    let skills_s: String = r.get("skill_ids");
    let aut_s: String = r.get("autonomy");
    let cat_s: String = r.get("catchup");
    let retry_s: String = r.get("retry");
    let bud_b: Option<Vec<u8>> = r.get("budget_id");
    let en_i: i64 = r.get("enabled");
    let cr_s: String = r.get("created_at");
    Ok(RoutineRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        bot_id: parse_uuid_blob(&bot_b)?,
        name: r.get("name"),
        trigger: serde_json::from_str(&trig_s)
            .map_err(|e| StoreError::Backend(format!("invalid trigger JSON: {e}")))?,
        tz: r.get("tz"),
        prompt: r.get("prompt"),
        skill_ids: serde_json::from_str(&skills_s)
            .map_err(|e| StoreError::Backend(format!("invalid skill_ids JSON: {e}")))?,
        autonomy: RoutineAutonomy::from_db_str(&aut_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid autonomy {aut_s}")))?,
        catchup: RoutineCatchup::from_db_str(&cat_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid catchup {cat_s}")))?,
        catchup_max: r.get::<i64, _>("catchup_max") as i32,
        max_concurrent: r.get::<i64, _>("max_concurrent") as i32,
        retry: serde_json::from_str(&retry_s)
            .map_err(|e| StoreError::Backend(format!("invalid retry JSON: {e}")))?,
        budget_id: parse_opt_uuid(bud_b)?,
        enabled: en_i != 0,
        version: r.get::<i64, _>("version") as i32,
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

fn parse_fire(r: &SqliteRow) -> Result<RoutineFireRecord, StoreError> {
    let r_b: Vec<u8> = r.get("routine_id");
    let o_b: Vec<u8> = r.get("org_id");
    let due_s: String = r.get("due_at");
    let run_b: Option<Vec<u8>> = r.get("run_id");
    let st_s: String = r.get("state");
    let exp_s: Option<String> = r.get("claim_expires_at");
    let next_s: Option<String> = r.get("next_attempt_at");
    Ok(RoutineFireRecord {
        routine_id: parse_uuid_blob(&r_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&o_b)?),
        due_at: parse_rfc3339_utc(&due_s)?,
        run_id: parse_opt_uuid(run_b)?,
        state: RoutineFireState::from_db_str(&st_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid fire state {st_s}")))?,
        attempt: r.get::<i64, _>("attempt") as i32,
        claimed_by: r.get("claimed_by"),
        claim_expires_at: exp_s.as_deref().map(parse_rfc3339_utc).transpose()?,
        next_attempt_at: next_s.as_deref().map(parse_rfc3339_utc).transpose()?,
    })
}

fn parse_memory(r: &SqliteRow) -> Result<MemoryRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let bot_b: Vec<u8> = r.get("bot_id");
    let sub_b: Option<Vec<u8>> = r.get("subject_id");
    let key_b: Vec<u8> = r.get("key_id");
    let st_s: String = r.get("status");
    let src_b: Option<Vec<u8>> = r.get("source_run");
    let tainted_i: i64 = r.get("tainted_source");
    let cr_s: String = r.get("created_at");
    let tomb_i: i64 = r.get("tombstoned");
    Ok(MemoryRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        bot_id: parse_uuid_blob(&bot_b)?,
        subject_id: parse_opt_uuid(sub_b)?.map(SubjectId::from_uuid),
        content_enc: r.get("content_enc"),
        key_id: parse_uuid_blob(&key_b)?,
        embedding: r.get("embedding"),
        status: MemoryStatus::from_db_str(&st_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid memory status {st_s}")))?,
        source_run: parse_opt_uuid(src_b)?,
        tainted_source: tainted_i != 0,
        version: r.get::<i64, _>("version") as i32,
        created_at: parse_rfc3339_utc(&cr_s)?,
        tombstoned: tomb_i != 0,
    })
}

fn parse_skill_version(r: &SqliteRow) -> Result<SkillVersionRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let sid_b: Vec<u8> = r.get("skill_id");
    let org_b: Vec<u8> = r.get("org_id");
    let dig_b: Vec<u8> = r.get("digest");
    let perm_s: String = r.get("permissions_declared");
    let cr_by_b: Vec<u8> = r.get("created_by");
    let cr_s: String = r.get("created_at");
    Ok(SkillVersionRecord {
        id: parse_uuid_blob(&id_b)?,
        skill_id: parse_uuid_blob(&sid_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        version: r.get::<i64, _>("version") as i32,
        digest: parse_digest32(dig_b, "skill digest")?,
        content_ref: r.get("content_ref"),
        permissions_declared: serde_json::from_str(&perm_s)
            .map_err(|e| StoreError::Backend(format!("invalid permissions JSON: {e}")))?,
        created_by: SubjectId::from_uuid(parse_uuid_blob(&cr_by_b)?),
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

fn parse_receipt(r: &SqliteRow) -> Result<ReceiptRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let run_b: Vec<u8> = r.get("run_id");
    let eh_b: Vec<u8> = r.get("entries_hash");
    let fh_b: Vec<u8> = r.get("final_hash");
    let body_s: String = r.get("body");
    let cr_s: String = r.get("created_at");
    Ok(ReceiptRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        run_id: parse_uuid_blob(&run_b)?,
        entries_hash: parse_digest32(eh_b, "entries_hash")?,
        final_hash: parse_digest32(fh_b, "final_hash")?,
        signature: r.get("signature"),
        key_id: r.get("key_id"),
        algo: r.get("algo"),
        body: serde_json::from_str(&body_s)
            .map_err(|e| StoreError::Backend(format!("invalid receipt body JSON: {e}")))?,
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

fn parse_proposal(r: &SqliteRow) -> Result<ProposalRecord, StoreError> {
    let id_b: Vec<u8> = r.get("id");
    let org_b: Vec<u8> = r.get("org_id");
    let k_s: String = r.get("kind");
    let tgt_b: Vec<u8> = r.get("target_id");
    let ev_s: String = r.get("evidence");
    let t_i: i64 = r.get("tainted");
    let st_s: String = r.get("state");
    let dec_by_b: Option<Vec<u8>> = r.get("decided_by");
    let dec_at_s: Option<String> = r.get("decided_at");
    let cr_s: String = r.get("created_at");
    Ok(ProposalRecord {
        id: parse_uuid_blob(&id_b)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
        kind: ProposalKind::from_db_str(&k_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid proposal kind {k_s}")))?,
        target_id: parse_uuid_blob(&tgt_b)?,
        diff_enc: r.get("diff_enc"),
        evidence: serde_json::from_str(&ev_s)
            .map_err(|e| StoreError::Backend(format!("invalid evidence JSON: {e}")))?,
        tainted: t_i != 0,
        state: ProposalState::from_db_str(&st_s)
            .ok_or_else(|| StoreError::Backend(format!("invalid proposal state {st_s}")))?,
        decided_by: parse_opt_uuid(dec_by_b)?.map(SubjectId::from_uuid),
        decided_at: dec_at_s.as_deref().map(parse_rfc3339_utc).transpose()?,
        created_at: parse_rfc3339_utc(&cr_s)?,
    })
}

#[async_trait]
impl RoutineRepo for SqliteOrgScope {
    async fn upsert(&self, record: RoutineRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        let trig_s = serde_json::to_string(&record.trigger)
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        let skills_s = serde_json::to_string(&record.skill_ids)
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        let retry_s =
            serde_json::to_string(&record.retry).map_err(|e| StoreError::Backend(e.to_string()))?;
        sqlx::query(
            "INSERT INTO routines
               (id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT (id) DO UPDATE
               SET name = excluded.name,
                   trigger = excluded.trigger,
                   tz = excluded.tz,
                   prompt = excluded.prompt,
                   skill_ids = excluded.skill_ids,
                   autonomy = excluded.autonomy,
                   catchup = excluded.catchup,
                   catchup_max = excluded.catchup_max,
                   max_concurrent = excluded.max_concurrent,
                   retry = excluded.retry,
                   budget_id = excluded.budget_id,
                   enabled = excluded.enabled,
                   version = excluded.version
             WHERE routines.org_id = ?2",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.bot_id.as_bytes().as_slice())
        .bind(&record.name)
        .bind(&trig_s)
        .bind(&record.tz)
        .bind(&record.prompt)
        .bind(&skills_s)
        .bind(record.autonomy.as_db_str())
        .bind(record.catchup.as_db_str())
        .bind(i64::from(record.catchup_max))
        .bind(i64::from(record.max_concurrent))
        .bind(&retry_s)
        .bind(record.budget_id.map(|b| b.as_bytes().to_vec()))
        .bind(i64::from(record.enabled))
        .bind(i64::from(record.version))
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<RoutineRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                    catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at
             FROM routines WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_routine).transpose()
    }

    async fn list(&self, enabled_only: bool) -> Result<Vec<RoutineRecord>, StoreError> {
        let sql = if enabled_only {
            "SELECT id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                    catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at
             FROM routines WHERE org_id = ?1 AND enabled = 1 ORDER BY created_at ASC"
        } else {
            "SELECT id, org_id, bot_id, name, trigger, tz, prompt, skill_ids, autonomy,
                    catchup, catchup_max, max_concurrent, retry, budget_id, enabled, version, created_at
             FROM routines WHERE org_id = ?1 ORDER BY created_at ASC"
        };
        let rows = sqlx::query(sql)
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        rows.iter().map(parse_routine).collect()
    }

    async fn set_enabled(&self, id: Uuid, enabled: bool) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query("UPDATE routines SET enabled = ?1 WHERE org_id = ?2 AND id = ?3")
            .bind(i64::from(enabled))
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(id.as_bytes().as_slice())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete(&self, id: Uuid, now: DateTime<Utc>) -> Result<RoutineDeletion, StoreError> {
        let _guard = self.append_lock.lock().await;
        let org = self.org_id.as_uuid().as_bytes().to_vec();
        let id = id.as_bytes().to_vec();
        // It reads before it writes, so it takes the write lock first: a write by somebody else in
        // between would make SQLite refuse this one at once, without waiting.
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let busy: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM routine_fires rf
             LEFT JOIN runs r ON r.id = rf.run_id
             WHERE rf.org_id = ?1 AND rf.routine_id = ?2
               AND (r.state IN ('queued','running','paused_lease','suspended_approval','needs_attention')
                    OR (rf.state = 'pending' AND rf.claim_expires_at > ?3))",
        )
        .bind(&org)
        .bind(&id)
        .bind(audit::format_timestamp_rfc3339(now))
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if busy > 0 {
            return Ok(RoutineDeletion::Busy);
        }
        for sql in [
            "DELETE FROM event_deliveries WHERE org_id = ?1 AND subscription_id IN
               (SELECT id FROM event_subscriptions WHERE org_id = ?1 AND routine_id = ?2)",
            "DELETE FROM event_subscriptions WHERE org_id = ?1 AND routine_id = ?2",
            "DELETE FROM webhook_deliveries WHERE org_id = ?1 AND routine_id = ?2",
            "DELETE FROM routine_fires WHERE org_id = ?1 AND routine_id = ?2",
        ] {
            sqlx::query(sql)
                .bind(&org)
                .bind(&id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        }
        let res = sqlx::query("DELETE FROM routines WHERE org_id = ?1 AND id = ?2")
            .bind(&org)
            .bind(&id)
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
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "INSERT INTO routine_fires
               (routine_id, org_id, due_at, run_id, state, attempt, claimed_by, claim_expires_at, next_attempt_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (routine_id, due_at) DO NOTHING",
        )
        .bind(fire.routine_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(fire.due_at))
        .bind(fire.run_id.map(|r| r.as_bytes().to_vec()))
        .bind(fire.state.as_db_str())
        .bind(i64::from(fire.attempt))
        .bind(&fire.claimed_by)
        .bind(fire.claim_expires_at.map(audit::format_timestamp_rfc3339))
        .bind(fire.next_attempt_at.map(audit::format_timestamp_rfc3339))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn claim_next_fire(
        &self,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<Option<RoutineFireRecord>, StoreError> {
        let _guard = self.append_lock.lock().await;
        let now_str = audit::format_timestamp_rfc3339(now);
        let exp_str = audit::format_timestamp_rfc3339(now + Duration::seconds(lease_ttl_secs));
        let mut conn = self.pool.acquire().await.map_err(map_sqlx_error)?;
        conn.execute("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;

        let candidate = sqlx::query(
            "SELECT rf.routine_id, rf.due_at
             FROM routine_fires rf
             INNER JOIN routines r ON r.id = rf.routine_id
             WHERE rf.org_id = ?1
               AND r.enabled = 1
               AND rf.due_at <= ?2
               AND (
                    (rf.state = 'pending' AND (rf.claim_expires_at IS NULL OR rf.claim_expires_at <= ?2))
                 OR (rf.state = 'failed' AND rf.next_attempt_at IS NOT NULL AND rf.next_attempt_at <= ?2
                     AND (rf.claim_expires_at IS NULL OR rf.claim_expires_at <= ?2))
               )
             ORDER BY rf.due_at ASC, rf.routine_id ASC
             LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&now_str)
        .fetch_optional(&mut *conn)
        .await;

        let candidate = match candidate {
            Ok(c) => c,
            Err(e) => {
                let _ = conn.execute("ROLLBACK").await;
                return Err(map_sqlx_error(e));
            }
        };

        let Some(cand_row) = candidate else {
            conn.execute("COMMIT").await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        let routine_b: Vec<u8> = cand_row.get("routine_id");
        let due_s: String = cand_row.get("due_at");

        let updated = sqlx::query(
            "UPDATE routine_fires
             SET claimed_by = ?1, claim_expires_at = ?2, state = 'pending', next_attempt_at = NULL
             WHERE org_id = ?3 AND routine_id = ?4 AND due_at = ?5
             RETURNING routine_id, org_id, due_at, run_id, state, attempt, claimed_by, claim_expires_at, next_attempt_at",
        )
        .bind(worker_id)
        .bind(&exp_str)
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&routine_b)
        .bind(&due_s)
        .fetch_one(&mut *conn)
        .await;

        match updated {
            Ok(row) => {
                conn.execute("COMMIT").await.map_err(map_sqlx_error)?;
                parse_fire(&row).map(Some)
            }
            Err(e) => {
                let _ = conn.execute("ROLLBACK").await;
                Err(map_sqlx_error(e))
            }
        }
    }

    async fn mark_fire_started(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        worker_id: &str,
        run_id: Uuid,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'started', run_id = ?1, claimed_by = NULL, claim_expires_at = NULL, next_attempt_at = NULL
             WHERE org_id = ?2 AND routine_id = ?3 AND due_at = ?4 AND claimed_by = ?5 AND state = 'pending'",
        )
        .bind(run_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(routine_id.as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(due_at))
        .bind(worker_id)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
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
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'failed', attempt = ?1, next_attempt_at = ?2, claimed_by = NULL, claim_expires_at = NULL
             WHERE org_id = ?3 AND routine_id = ?4 AND due_at = ?5 AND (claimed_by = ?6 OR claimed_by IS NULL)",
        )
        .bind(i64::from(next_attempt))
        .bind(audit::format_timestamp_rfc3339(next_attempt_at))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(routine_id.as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(due_at))
        .bind(worker_id)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn mark_fire_skipped(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'skipped', claimed_by = NULL, claim_expires_at = NULL, next_attempt_at = NULL
             WHERE org_id = ?1 AND routine_id = ?2 AND due_at = ?3",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(routine_id.as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(due_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn mark_fire_failed(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        attempt: i32,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE routine_fires
             SET state = 'failed', attempt = ?1, next_attempt_at = NULL, claimed_by = NULL, claim_expires_at = NULL
             WHERE org_id = ?2 AND routine_id = ?3 AND due_at = ?4",
        )
        .bind(i64::from(attempt))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(routine_id.as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(due_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_fires(&self, routine_id: Uuid) -> Result<Vec<RoutineFireRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT routine_id, org_id, due_at, run_id, state, attempt, claimed_by, claim_expires_at, next_attempt_at
             FROM routine_fires WHERE org_id = ?1 AND routine_id = ?2 ORDER BY due_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(routine_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_fire).collect()
    }

    async fn count_active_runs_for_routine(&self, routine_id: Uuid) -> Result<u64, StoreError> {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM routine_fires rf
             INNER JOIN runs r ON r.id = rf.run_id
             WHERE rf.org_id = ?1 AND rf.routine_id = ?2
               AND r.state IN ('queued','running','paused_lease','suspended_approval')",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(routine_id.as_bytes().as_slice())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(cnt.max(0) as u64)
    }

    async fn get_fire_by_run(&self, run_id: Uuid) -> Result<Option<RoutineFireRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT rf.routine_id, rf.org_id, rf.due_at, rf.run_id, rf.state, rf.attempt, rf.claimed_by, rf.claim_expires_at, rf.next_attempt_at
             FROM routine_fires rf WHERE rf.org_id = ?1 AND rf.run_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_fire).transpose()
    }

    async fn list_fires_by_run_state(
        &self,
        state: RunState,
    ) -> Result<Vec<RoutineFireRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT rf.routine_id, rf.org_id, rf.due_at, rf.run_id, rf.state, rf.attempt, rf.claimed_by, rf.claim_expires_at, rf.next_attempt_at
             FROM routine_fires rf
             INNER JOIN runs r ON r.id = rf.run_id
             WHERE rf.org_id = ?1 AND rf.state = 'started' AND r.state = ?2
             ORDER BY rf.due_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(state.as_db_str())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_fire).collect()
    }

    async fn latest_fire_due(&self, routine_id: Uuid) -> Result<Option<DateTime<Utc>>, StoreError> {
        let due: Option<String> = sqlx::query_scalar(
            "SELECT MAX(due_at) FROM routine_fires WHERE org_id = ?1 AND routine_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(routine_id.as_bytes().as_slice())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        due.as_deref().map(parse_rfc3339_utc).transpose()
    }

    async fn record_webhook_delivery(
        &self,
        routine_id: Uuid,
        idempotency_key: &str,
        received_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "INSERT INTO webhook_deliveries (routine_id, org_id, idempotency_key, received_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (routine_id, idempotency_key) DO NOTHING",
        )
        .bind(routine_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(idempotency_key)
        .bind(audit::format_timestamp_rfc3339(received_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl MemoryRepo for SqliteOrgScope {
    async fn insert(&self, record: MemoryRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO memories
               (id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                status, source_run, tainted_source, version, created_at, tombstoned)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.bot_id.as_bytes().as_slice())
        .bind(record.subject_id.map(|s| s.as_uuid().as_bytes().to_vec()))
        .bind(&record.content_enc)
        .bind(record.key_id.as_bytes().as_slice())
        .bind(&record.embedding)
        .bind(record.status.as_db_str())
        .bind(record.source_run.map(|r| r.as_bytes().to_vec()))
        .bind(i64::from(record.tainted_source))
        .bind(i64::from(record.version))
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .bind(i64::from(record.tombstoned))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<MemoryRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                    status, source_run, tainted_source, version, created_at, tombstoned
             FROM memories WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_memory).transpose()
    }

    async fn list_by_bot(
        &self,
        bot_id: Uuid,
        status: Option<MemoryStatus>,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        let rows = if let Some(st) = status {
            sqlx::query(
                "SELECT id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                        status, source_run, tainted_source, version, created_at, tombstoned
                 FROM memories
                 WHERE org_id = ?1 AND bot_id = ?2 AND status = ?3 AND tombstoned = 0
                 ORDER BY created_at ASC",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(bot_id.as_bytes().as_slice())
            .bind(st.as_db_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT id, org_id, bot_id, subject_id, content_enc, key_id, embedding,
                        status, source_run, tainted_source, version, created_at, tombstoned
                 FROM memories
                 WHERE org_id = ?1 AND bot_id = ?2 AND tombstoned = 0
                 ORDER BY created_at ASC",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(bot_id.as_bytes().as_slice())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        };
        rows.iter().map(parse_memory).collect()
    }

    async fn promote_pending(&self, id: Uuid) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE memories SET status = 'active', version = version + 1
             WHERE org_id = ?1 AND id = ?2 AND status = 'pending' AND tombstoned = 0",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn update_content(
        &self,
        id: Uuid,
        content_enc: Vec<u8>,
        embedding: Option<Vec<u8>>,
        expected_version: i32,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE memories
             SET content_enc = ?1, embedding = ?2, version = version + 1
             WHERE org_id = ?3 AND id = ?4 AND version = ?5 AND tombstoned = 0",
        )
        .bind(&content_enc)
        .bind(&embedding)
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .bind(i64::from(expected_version))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn supersede(&self, id: Uuid) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE memories SET status = 'superseded'
             WHERE org_id = ?1 AND id = ?2 AND tombstoned = 0",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn mark_deleted(&self, id: Uuid) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE memories SET status = 'deleted', embedding = NULL
             WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn tombstone_by_subject(&self, subject_id: SubjectId) -> Result<u64, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE memories
             SET tombstoned = 1, status = 'deleted', embedding = NULL
             WHERE org_id = ?1 AND subject_id = ?2 AND tombstoned = 0",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}

#[async_trait]
impl SkillRepo for SqliteOrgScope {
    async fn create_or_get_skill(&self, id: Uuid, name: &str) -> Result<SkillRecord, StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO skills (id, org_id, name) VALUES (?1, ?2, ?3)
             ON CONFLICT (org_id, name) DO NOTHING",
        )
        .bind(id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(name)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        let row =
            sqlx::query("SELECT id, org_id, name FROM skills WHERE org_id = ?1 AND name = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(name)
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        let id_b: Vec<u8> = row.get("id");
        let org_b: Vec<u8> = row.get("org_id");
        Ok(SkillRecord {
            id: parse_uuid_blob(&id_b)?,
            org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
            name: row.get("name"),
        })
    }

    async fn get_skill_by_name(&self, name: &str) -> Result<Option<SkillRecord>, StoreError> {
        let row =
            sqlx::query("SELECT id, org_id, name FROM skills WHERE org_id = ?1 AND name = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(name)
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        row.map(|r| {
            let id_b: Vec<u8> = r.get("id");
            let org_b: Vec<u8> = r.get("org_id");
            Ok(SkillRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                name: r.get("name"),
            })
        })
        .transpose()
    }

    async fn list_skills(&self) -> Result<Vec<SkillRecord>, StoreError> {
        let rows =
            sqlx::query("SELECT id, org_id, name FROM skills WHERE org_id = ?1 ORDER BY name ASC")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let org_b: Vec<u8> = r.get("org_id");
                Ok(SkillRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    name: r.get("name"),
                })
            })
            .collect()
    }

    async fn publish_version(&self, version: SkillVersionRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        let perm_s = serde_json::to_string(&version.permissions_declared)
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        sqlx::query(
            "INSERT INTO skill_versions
               (id, skill_id, org_id, version, digest, content_ref, permissions_declared, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(version.id.as_bytes().as_slice())
        .bind(version.skill_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(i64::from(version.version))
        .bind(version.digest.as_slice())
        .bind(&version.content_ref)
        .bind(&perm_s)
        .bind(version.created_by.as_uuid().as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(version.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_version(&self, id: Uuid) -> Result<Option<SkillVersionRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, skill_id, org_id, version, digest, content_ref, permissions_declared, created_by, created_at
             FROM skill_versions WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_skill_version).transpose()
    }

    async fn list_versions(&self, skill_id: Uuid) -> Result<Vec<SkillVersionRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, skill_id, org_id, version, digest, content_ref, permissions_declared, created_by, created_at
             FROM skill_versions WHERE org_id = ?1 AND skill_id = ?2 ORDER BY version ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(skill_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_skill_version).collect()
    }

    async fn allow_bot_skill(&self, allow: BotSkillAllowRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO bot_skill_allow (bot_id, org_id, skill_id, pinned_version_id)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (bot_id, skill_id) DO UPDATE
               SET pinned_version_id = excluded.pinned_version_id
             WHERE bot_skill_allow.org_id = ?2",
        )
        .bind(allow.bot_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(allow.skill_id.as_bytes().as_slice())
        .bind(allow.pinned_version_id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn revoke_bot_skill(&self, bot_id: Uuid, skill_id: Uuid) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "DELETE FROM bot_skill_allow WHERE org_id = ?1 AND bot_id = ?2 AND skill_id = ?3",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .bind(skill_id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_bot_allowed_skills(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<BotSkillAllowRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT bot_id, org_id, skill_id, pinned_version_id
             FROM bot_skill_allow WHERE org_id = ?1 AND bot_id = ?2 ORDER BY skill_id ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let b_b: Vec<u8> = r.get("bot_id");
                let o_b: Vec<u8> = r.get("org_id");
                let s_b: Vec<u8> = r.get("skill_id");
                let p_b: Vec<u8> = r.get("pinned_version_id");
                Ok(BotSkillAllowRecord {
                    bot_id: parse_uuid_blob(&b_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&o_b)?),
                    skill_id: parse_uuid_blob(&s_b)?,
                    pinned_version_id: parse_uuid_blob(&p_b)?,
                })
            })
            .collect()
    }
}

#[async_trait]
impl ReceiptRepo for SqliteOrgScope {
    async fn insert(&self, record: ReceiptRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        let body_s =
            serde_json::to_string(&record.body).map_err(|e| StoreError::Backend(e.to_string()))?;
        sqlx::query(
            "INSERT INTO receipts
               (id, org_id, run_id, entries_hash, final_hash, signature, key_id, algo, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(record.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(record.run_id.as_bytes().as_slice())
        .bind(record.entries_hash.as_slice())
        .bind(record.final_hash.as_slice())
        .bind(&record.signature)
        .bind(&record.key_id)
        .bind(&record.algo)
        .bind(&body_s)
        .bind(audit::format_timestamp_rfc3339(record.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_by_run(&self, run_id: Uuid) -> Result<Option<ReceiptRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, run_id, entries_hash, final_hash, signature, key_id, algo, body, created_at
             FROM receipts WHERE org_id = ?1 AND run_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(run_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_receipt).transpose()
    }

    async fn list(&self) -> Result<Vec<ReceiptRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, entries_hash, final_hash, signature, key_id, algo, body, created_at
             FROM receipts WHERE org_id = ?1 ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_receipt).collect()
    }
}

#[async_trait]
impl EventRepo for SqliteOrgScope {
    async fn upsert_subscription(&self, sub: EventSubscriptionRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        let filter_s =
            serde_json::to_string(&sub.filter).map_err(|e| StoreError::Backend(e.to_string()))?;
        sqlx::query(
            "INSERT INTO event_subscriptions
               (id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (id) DO UPDATE
               SET filter = excluded.filter,
                   cursor = COALESCE(excluded.cursor, event_subscriptions.cursor),
                   max_per_hour = excluded.max_per_hour,
                   enabled = excluded.enabled
             WHERE event_subscriptions.org_id = ?2",
        )
        .bind(sub.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(sub.routine_id.as_bytes().as_slice())
        .bind(&sub.connector)
        .bind(&sub.event_kind)
        .bind(&filter_s)
        .bind(&sub.cursor)
        .bind(i64::from(sub.max_per_hour))
        .bind(i64::from(sub.enabled))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_subscription(
        &self,
        id: Uuid,
    ) -> Result<Option<EventSubscriptionRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled
             FROM event_subscriptions WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let id_b: Vec<u8> = r.get("id");
            let o_b: Vec<u8> = r.get("org_id");
            let rt_b: Vec<u8> = r.get("routine_id");
            let fl_s: String = r.get("filter");
            let en_i: i64 = r.get("enabled");
            Ok(EventSubscriptionRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&o_b)?),
                routine_id: parse_uuid_blob(&rt_b)?,
                connector: r.get("connector"),
                event_kind: r.get("event_kind"),
                filter: serde_json::from_str(&fl_s)
                    .map_err(|e| StoreError::Backend(format!("invalid filter JSON: {e}")))?,
                cursor: r.get("cursor"),
                max_per_hour: r.get::<i64, _>("max_per_hour") as i32,
                enabled: en_i != 0,
            })
        })
        .transpose()
    }

    async fn list_subscriptions(
        &self,
        enabled_only: bool,
    ) -> Result<Vec<EventSubscriptionRecord>, StoreError> {
        let sql = if enabled_only {
            "SELECT id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled
             FROM event_subscriptions WHERE org_id = ?1 AND enabled = 1 ORDER BY id ASC"
        } else {
            "SELECT id, org_id, routine_id, connector, event_kind, filter, cursor, max_per_hour, enabled
             FROM event_subscriptions WHERE org_id = ?1 ORDER BY id ASC"
        };
        let rows = sqlx::query(sql)
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let id_b: Vec<u8> = r.get("id");
                let o_b: Vec<u8> = r.get("org_id");
                let rt_b: Vec<u8> = r.get("routine_id");
                let fl_s: String = r.get("filter");
                let en_i: i64 = r.get("enabled");
                Ok(EventSubscriptionRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&o_b)?),
                    routine_id: parse_uuid_blob(&rt_b)?,
                    connector: r.get("connector"),
                    event_kind: r.get("event_kind"),
                    filter: serde_json::from_str(&fl_s)
                        .map_err(|e| StoreError::Backend(format!("invalid filter JSON: {e}")))?,
                    cursor: r.get("cursor"),
                    max_per_hour: r.get::<i64, _>("max_per_hour") as i32,
                    enabled: en_i != 0,
                })
            })
            .collect()
    }

    async fn update_cursor(
        &self,
        subscription_id: Uuid,
        cursor: Option<&str>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res =
            sqlx::query("UPDATE event_subscriptions SET cursor = ?1 WHERE org_id = ?2 AND id = ?3")
                .bind(cursor)
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(subscription_id.as_bytes().as_slice())
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn record_delivery(&self, delivery: EventDeliveryRecord) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "INSERT INTO event_deliveries (subscription_id, org_id, event_id, run_id, state, received_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (subscription_id, event_id) DO NOTHING",
        )
        .bind(delivery.subscription_id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&delivery.event_id)
        .bind(delivery.run_id.map(|r| r.as_bytes().to_vec()))
        .bind(delivery.state.as_db_str())
        .bind(audit::format_timestamp_rfc3339(delivery.received_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn has_delivery(
        &self,
        subscription_id: Uuid,
        event_id: &str,
    ) -> Result<bool, StoreError> {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM event_deliveries WHERE org_id = ?1 AND subscription_id = ?2 AND event_id = ?3",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subscription_id.as_bytes().as_slice())
        .bind(event_id)
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(cnt > 0)
    }

    async fn count_started_since(
        &self,
        subscription_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<u64, StoreError> {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM event_deliveries
             WHERE org_id = ?1 AND subscription_id = ?2 AND state = 'started' AND received_at >= ?3",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subscription_id.as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(since))
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(cnt.max(0) as u64)
    }

    async fn list_deliveries(
        &self,
        subscription_id: Uuid,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<EventDeliveryRecord>, StoreError> {
        let rows = if let Some(s) = since {
            sqlx::query(
                "SELECT subscription_id, org_id, event_id, run_id, state, received_at
                 FROM event_deliveries
                 WHERE org_id = ?1 AND subscription_id = ?2 AND received_at >= ?3
                 ORDER BY received_at ASC",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(subscription_id.as_bytes().as_slice())
            .bind(audit::format_timestamp_rfc3339(s))
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        } else {
            sqlx::query(
                "SELECT subscription_id, org_id, event_id, run_id, state, received_at
                 FROM event_deliveries
                 WHERE org_id = ?1 AND subscription_id = ?2
                 ORDER BY received_at ASC",
            )
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(subscription_id.as_bytes().as_slice())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?
        };
        rows.into_iter()
            .map(|r| {
                let s_b: Vec<u8> = r.get("subscription_id");
                let o_b: Vec<u8> = r.get("org_id");
                let r_b: Option<Vec<u8>> = r.get("run_id");
                let st_s: String = r.get("state");
                let rec_s: String = r.get("received_at");
                Ok(EventDeliveryRecord {
                    subscription_id: parse_uuid_blob(&s_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&o_b)?),
                    event_id: r.get("event_id"),
                    run_id: parse_opt_uuid(r_b)?,
                    state: EventDeliveryState::from_db_str(&st_s)
                        .ok_or_else(|| StoreError::Backend(format!("invalid state {st_s}")))?,
                    received_at: parse_rfc3339_utc(&rec_s)?,
                })
            })
            .collect()
    }
}

#[async_trait]
impl ProposalRepo for SqliteOrgScope {
    async fn create_proposal(&self, proposal: ProposalRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        let ev_s = serde_json::to_string(&proposal.evidence)
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        sqlx::query(
            "INSERT INTO proposals
               (id, org_id, kind, target_id, diff_enc, evidence, tainted, state, decided_by, decided_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(proposal.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(proposal.kind.as_db_str())
        .bind(proposal.target_id.as_bytes().as_slice())
        .bind(&proposal.diff_enc)
        .bind(&ev_s)
        .bind(i64::from(proposal.tainted))
        .bind(proposal.state.as_db_str())
        .bind(proposal.decided_by.map(|s| s.as_uuid().as_bytes().to_vec()))
        .bind(proposal.decided_at.map(audit::format_timestamp_rfc3339))
        .bind(audit::format_timestamp_rfc3339(proposal.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_proposal(&self, id: Uuid) -> Result<Option<ProposalRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, kind, target_id, diff_enc, evidence, tainted, state, decided_by, decided_at, created_at
             FROM proposals WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.as_ref().map(parse_proposal).transpose()
    }

    async fn list_proposals(
        &self,
        kind: Option<ProposalKind>,
        state: Option<ProposalState>,
    ) -> Result<Vec<ProposalRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, kind, target_id, diff_enc, evidence, tainted, state, decided_by, decided_at, created_at
             FROM proposals
             WHERE org_id = ?1
               AND (?2 IS NULL OR kind = ?2)
               AND (?3 IS NULL OR state = ?3)
             ORDER BY created_at ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(kind.map(|k| k.as_db_str().to_string()))
        .bind(state.map(|s| s.as_db_str().to_string()))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.iter().map(parse_proposal).collect()
    }

    async fn decide_proposal(
        &self,
        id: Uuid,
        state: ProposalState,
        decided_by: SubjectId,
        decided_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res = sqlx::query(
            "UPDATE proposals
             SET state = ?1, decided_by = ?2, decided_at = ?3
             WHERE org_id = ?4 AND id = ?5 AND state = 'open'",
        )
        .bind(state.as_db_str())
        .bind(decided_by.as_uuid().as_bytes().as_slice())
        .bind(audit::format_timestamp_rfc3339(decided_at))
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_teach_recording(&self, rec: TeachRecordingRecord) -> Result<(), StoreError> {
        let _guard = self.append_lock.lock().await;
        sqlx::query(
            "INSERT INTO teach_recordings
               (id, org_id, bot_id, recorded_by, events_enc, key_id, proposal_id, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(rec.id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(rec.bot_id.as_bytes().as_slice())
        .bind(rec.recorded_by.as_uuid().as_bytes().as_slice())
        .bind(&rec.events_enc)
        .bind(rec.key_id.as_bytes().as_slice())
        .bind(rec.proposal_id.map(|p| p.as_bytes().to_vec()))
        .bind(audit::format_timestamp_rfc3339(rec.expires_at))
        .bind(audit::format_timestamp_rfc3339(rec.created_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_teach_recording(
        &self,
        id: Uuid,
    ) -> Result<Option<TeachRecordingRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, recorded_by, events_enc, key_id, proposal_id, expires_at, created_at
             FROM teach_recordings WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let id_b: Vec<u8> = r.get("id");
            let o_b: Vec<u8> = r.get("org_id");
            let b_b: Vec<u8> = r.get("bot_id");
            let rb_b: Vec<u8> = r.get("recorded_by");
            let k_b: Vec<u8> = r.get("key_id");
            let p_b: Option<Vec<u8>> = r.get("proposal_id");
            let exp_s: String = r.get("expires_at");
            let cr_s: String = r.get("created_at");
            Ok(TeachRecordingRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&o_b)?),
                bot_id: parse_uuid_blob(&b_b)?,
                recorded_by: SubjectId::from_uuid(parse_uuid_blob(&rb_b)?),
                events_enc: r.get("events_enc"),
                key_id: parse_uuid_blob(&k_b)?,
                proposal_id: parse_opt_uuid(p_b)?,
                expires_at: parse_rfc3339_utc(&exp_s)?,
                created_at: parse_rfc3339_utc(&cr_s)?,
            })
        })
        .transpose()
    }

    async fn purge_expired_teach_recordings(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let _guard = self.append_lock.lock().await;
        let res =
            sqlx::query("DELETE FROM teach_recordings WHERE org_id = ?1 AND expires_at <= ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(audit::format_timestamp_rfc3339(now))
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }
}
