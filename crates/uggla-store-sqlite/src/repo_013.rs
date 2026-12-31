use async_trait::async_trait;
use sqlx::Row;
use uggla_core::OrgId;
use uggla_store::audit;
use uggla_store::{
    BotEgressRuleRecord, BotFileDirection, BotFileRecord, BrowserProfileRecord, ComputerRepo,
    EgressRuleEffect, HelpRequestReason, HelpRequestRecord, HelpRequestState, StoreError,
};
use uuid::Uuid;

use crate::{SqliteOrgScope, map_sqlx_error, parse_rfc3339_utc, parse_uuid_blob};

fn parse_bytes32(bytes: Vec<u8>, field: &str) -> Result<[u8; 32], StoreError> {
    bytes
        .try_into()
        .map_err(|_| StoreError::Backend(format!("invalid {field} length")))
}

fn parse_opt_uuid(bytes: Option<Vec<u8>>) -> Result<Option<Uuid>, StoreError> {
    bytes.as_deref().map(parse_uuid_blob).transpose()
}

#[async_trait]
impl ComputerRepo for SqliteOrgScope {
    async fn upsert_browser_profile(&self, rec: BrowserProfileRecord) -> Result<(), StoreError> {
        let upd = audit::format_timestamp_rfc3339(audit::normalize_timestamp(rec.updated_at));
        sqlx::query(
            "INSERT INTO browser_profiles (bot_id, org_id, object_ref, key_id, size_bytes, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (bot_id) DO UPDATE
               SET object_ref = excluded.object_ref,
                   key_id = excluded.key_id,
                   size_bytes = excluded.size_bytes,
                   updated_at = excluded.updated_at",
        )
        .bind(rec.bot_id.as_bytes().as_slice())
        .bind(rec.org_id.as_uuid().as_bytes().as_slice())
        .bind(&rec.object_ref)
        .bind(rec.key_id.as_bytes().as_slice())
        .bind(rec.size_bytes)
        .bind(&upd)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_browser_profile(
        &self,
        bot_id: Uuid,
    ) -> Result<Option<BrowserProfileRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT bot_id, org_id, object_ref, key_id, size_bytes, updated_at
             FROM browser_profiles WHERE org_id = ?1 AND bot_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let bot_b: Vec<u8> = r.get("bot_id");
            let org_b: Vec<u8> = r.get("org_id");
            let key_b: Vec<u8> = r.get("key_id");
            let upd_s: String = r.get("updated_at");
            Ok(BrowserProfileRecord {
                bot_id: parse_uuid_blob(&bot_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                object_ref: r.get("object_ref"),
                key_id: parse_uuid_blob(&key_b)?,
                size_bytes: r.get("size_bytes"),
                updated_at: parse_rfc3339_utc(&upd_s)?,
            })
        })
        .transpose()
    }

    async fn delete_browser_profile(&self, bot_id: Uuid) -> Result<bool, StoreError> {
        let res = sqlx::query("DELETE FROM browser_profiles WHERE org_id = ?1 AND bot_id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(bot_id.as_bytes().as_slice())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_help_request(&self, rec: HelpRequestRecord) -> Result<(), StoreError> {
        let cr_s = audit::format_timestamp_rfc3339(audit::normalize_timestamp(rec.created_at));
        let exp_s = audit::format_timestamp_rfc3339(audit::normalize_timestamp(rec.expires_at));
        sqlx::query(
            "INSERT INTO help_requests (id, org_id, run_id, reason, state, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(rec.id.as_bytes().as_slice())
        .bind(rec.org_id.as_uuid().as_bytes().as_slice())
        .bind(rec.run_id.as_bytes().as_slice())
        .bind(rec.reason.as_db_str())
        .bind(rec.state.as_db_str())
        .bind(&cr_s)
        .bind(&exp_s)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_help_request(&self, id: Uuid) -> Result<Option<HelpRequestRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, run_id, reason, state, created_at, expires_at
             FROM help_requests WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let id_b: Vec<u8> = r.get("id");
            let org_b: Vec<u8> = r.get("org_id");
            let run_b: Vec<u8> = r.get("run_id");
            let reason_s: String = r.get("reason");
            let state_s: String = r.get("state");
            let cr_s: String = r.get("created_at");
            let exp_s: String = r.get("expires_at");
            Ok(HelpRequestRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                run_id: parse_uuid_blob(&run_b)?,
                reason: HelpRequestReason::from_db_str(&reason_s).ok_or_else(|| {
                    StoreError::Backend(format!("invalid help reason {reason_s}"))
                })?,
                state: HelpRequestState::from_db_str(&state_s)
                    .ok_or_else(|| StoreError::Backend(format!("invalid help state {state_s}")))?,
                created_at: parse_rfc3339_utc(&cr_s)?,
                expires_at: parse_rfc3339_utc(&exp_s)?,
            })
        })
        .transpose()
    }

    async fn list_help_requests_for_run(
        &self,
        run_id: Uuid,
    ) -> Result<Vec<HelpRequestRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, reason, state, created_at, expires_at
             FROM help_requests WHERE org_id = ?1 AND run_id = ?2 ORDER BY created_at ASC, id ASC",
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
                let run_b: Vec<u8> = r.get("run_id");
                let reason_s: String = r.get("reason");
                let state_s: String = r.get("state");
                let cr_s: String = r.get("created_at");
                let exp_s: String = r.get("expires_at");
                Ok(HelpRequestRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    run_id: parse_uuid_blob(&run_b)?,
                    reason: HelpRequestReason::from_db_str(&reason_s).ok_or_else(|| {
                        StoreError::Backend(format!("invalid help reason {reason_s}"))
                    })?,
                    state: HelpRequestState::from_db_str(&state_s).ok_or_else(|| {
                        StoreError::Backend(format!("invalid help state {state_s}"))
                    })?,
                    created_at: parse_rfc3339_utc(&cr_s)?,
                    expires_at: parse_rfc3339_utc(&exp_s)?,
                })
            })
            .collect()
    }

    async fn transition_help_request(
        &self,
        id: Uuid,
        from: HelpRequestState,
        to: HelpRequestState,
    ) -> Result<bool, StoreError> {
        let res = sqlx::query(
            "UPDATE help_requests SET state = ?1 WHERE org_id = ?2 AND id = ?3 AND state = ?4",
        )
        .bind(to.as_db_str())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .bind(from.as_db_str())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn record_bot_file(&self, rec: BotFileRecord) -> Result<(), StoreError> {
        let cr_s = audit::format_timestamp_rfc3339(audit::normalize_timestamp(rec.created_at));
        sqlx::query(
            "INSERT INTO bot_files (id, org_id, bot_id, run_id, name, size_bytes, digest, direction, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(rec.id.as_bytes().as_slice())
        .bind(rec.org_id.as_uuid().as_bytes().as_slice())
        .bind(rec.bot_id.as_bytes().as_slice())
        .bind(rec.run_id.as_ref().map(|u| u.as_bytes().to_vec()))
        .bind(&rec.name)
        .bind(rec.size_bytes)
        .bind(rec.digest.as_slice())
        .bind(rec.direction.as_db_str())
        .bind(&cr_s)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_bot_file(&self, id: Uuid) -> Result<Option<BotFileRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, run_id, name, size_bytes, digest, direction, created_at
             FROM bot_files WHERE org_id = ?1 AND id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(id.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|r| {
            let id_b: Vec<u8> = r.get("id");
            let org_b: Vec<u8> = r.get("org_id");
            let bot_b: Vec<u8> = r.get("bot_id");
            let run_b: Option<Vec<u8>> = r.get("run_id");
            let dir_s: String = r.get("direction");
            let cr_s: String = r.get("created_at");
            Ok(BotFileRecord {
                id: parse_uuid_blob(&id_b)?,
                org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                bot_id: parse_uuid_blob(&bot_b)?,
                run_id: parse_opt_uuid(run_b)?,
                name: r.get("name"),
                size_bytes: r.get("size_bytes"),
                digest: parse_bytes32(r.get("digest"), "digest")?,
                direction: BotFileDirection::from_db_str(&dir_s).ok_or_else(|| {
                    StoreError::Backend(format!("invalid file direction {dir_s}"))
                })?,
                created_at: parse_rfc3339_utc(&cr_s)?,
            })
        })
        .transpose()
    }

    async fn list_bot_files(&self, bot_id: Uuid) -> Result<Vec<BotFileRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, run_id, name, size_bytes, digest, direction, created_at
             FROM bot_files WHERE org_id = ?1 AND bot_id = ?2 ORDER BY created_at ASC, id ASC",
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
                let run_b: Option<Vec<u8>> = r.get("run_id");
                let dir_s: String = r.get("direction");
                let cr_s: String = r.get("created_at");
                Ok(BotFileRecord {
                    id: parse_uuid_blob(&id_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    bot_id: parse_uuid_blob(&bot_b)?,
                    run_id: parse_opt_uuid(run_b)?,
                    name: r.get("name"),
                    size_bytes: r.get("size_bytes"),
                    digest: parse_bytes32(r.get("digest"), "digest")?,
                    direction: BotFileDirection::from_db_str(&dir_s).ok_or_else(|| {
                        StoreError::Backend(format!("invalid file direction {dir_s}"))
                    })?,
                    created_at: parse_rfc3339_utc(&cr_s)?,
                })
            })
            .collect()
    }

    async fn delete_bot_files_for_bot(&self, bot_id: Uuid) -> Result<u64, StoreError> {
        let res = sqlx::query("DELETE FROM bot_files WHERE org_id = ?1 AND bot_id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(bot_id.as_bytes().as_slice())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }

    async fn upsert_egress_rule(&self, rec: BotEgressRuleRecord) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bot_egress_rules (bot_id, org_id, suffix, effect, limits_bot)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (bot_id, suffix)
             DO UPDATE SET effect = excluded.effect, limits_bot = excluded.limits_bot",
        )
        .bind(rec.bot_id.as_bytes().as_slice())
        .bind(rec.org_id.as_uuid().as_bytes().as_slice())
        .bind(&rec.suffix)
        .bind(rec.effect.as_db_str())
        .bind(rec.limits_bot)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_egress_rules(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<BotEgressRuleRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT bot_id, org_id, suffix, effect, limits_bot
             FROM bot_egress_rules WHERE org_id = ?1 AND bot_id = ?2 ORDER BY suffix ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let bot_b: Vec<u8> = r.get("bot_id");
                let org_b: Vec<u8> = r.get("org_id");
                let eff_s: String = r.get("effect");
                Ok(BotEgressRuleRecord {
                    bot_id: parse_uuid_blob(&bot_b)?,
                    org_id: OrgId::from_uuid(parse_uuid_blob(&org_b)?),
                    suffix: r.get("suffix"),
                    effect: EgressRuleEffect::from_db_str(&eff_s)
                        .ok_or_else(|| StoreError::Backend(format!("invalid effect {eff_s}")))?,
                    limits_bot: r.get("limits_bot"),
                })
            })
            .collect()
    }

    async fn delete_egress_rule(&self, bot_id: Uuid, suffix: &str) -> Result<bool, StoreError> {
        let res = sqlx::query(
            "DELETE FROM bot_egress_rules WHERE org_id = ?1 AND bot_id = ?2 AND suffix = ?3",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(bot_id.as_bytes().as_slice())
        .bind(suffix)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}
