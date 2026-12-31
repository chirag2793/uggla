use async_trait::async_trait;
use sqlx::Row;
use uggla_core::OrgId;
use uggla_store::audit;
use uggla_store::{
    BotEgressRuleRecord, BotFileDirection, BotFileRecord, BrowserProfileRecord, ComputerRepo,
    EgressRuleEffect, HelpRequestReason, HelpRequestRecord, HelpRequestState, StoreError,
};
use uuid::Uuid;

use crate::{PgOrgScope, begin_scoped_tx, map_sqlx_error};

fn parse_bytes32(bytes: Vec<u8>, field: &str) -> Result<[u8; 32], StoreError> {
    bytes
        .try_into()
        .map_err(|_| StoreError::Backend(format!("invalid {field} length")))
}

#[async_trait]
impl ComputerRepo for PgOrgScope {
    async fn upsert_browser_profile(&self, rec: BrowserProfileRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO browser_profiles (bot_id, org_id, object_ref, key_id, size_bytes, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (bot_id) DO UPDATE
               SET object_ref = EXCLUDED.object_ref,
                   key_id = EXCLUDED.key_id,
                   size_bytes = EXCLUDED.size_bytes,
                   updated_at = EXCLUDED.updated_at",
        )
        .bind(rec.bot_id)
        .bind(rec.org_id.as_uuid())
        .bind(&rec.object_ref)
        .bind(rec.key_id)
        .bind(rec.size_bytes)
        .bind(audit::normalize_timestamp(rec.updated_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_browser_profile(
        &self,
        bot_id: Uuid,
    ) -> Result<Option<BrowserProfileRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT bot_id, org_id, object_ref, key_id, size_bytes, updated_at
             FROM browser_profiles WHERE org_id = $1 AND bot_id = $2",
        )
        .bind(self.org_id.as_uuid())
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(row.map(|r| BrowserProfileRecord {
            bot_id: r.get("bot_id"),
            org_id: OrgId::from_uuid(r.get("org_id")),
            object_ref: r.get("object_ref"),
            key_id: r.get("key_id"),
            size_bytes: r.get("size_bytes"),
            updated_at: audit::normalize_timestamp(r.get("updated_at")),
        }))
    }

    async fn delete_browser_profile(&self, bot_id: Uuid) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM browser_profiles WHERE org_id = $1 AND bot_id = $2")
            .bind(self.org_id.as_uuid())
            .bind(bot_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_help_request(&self, rec: HelpRequestRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO help_requests (id, org_id, run_id, reason, state, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(rec.id)
        .bind(rec.org_id.as_uuid())
        .bind(rec.run_id)
        .bind(rec.reason.as_db_str())
        .bind(rec.state.as_db_str())
        .bind(audit::normalize_timestamp(rec.created_at))
        .bind(audit::normalize_timestamp(rec.expires_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_help_request(&self, id: Uuid) -> Result<Option<HelpRequestRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, run_id, reason, state, created_at, expires_at
             FROM help_requests WHERE org_id = $1 AND id = $2",
        )
        .bind(self.org_id.as_uuid())
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.map(|r| {
            let reason_s: String = r.get("reason");
            let state_s: String = r.get("state");
            Ok(HelpRequestRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                run_id: r.get("run_id"),
                reason: HelpRequestReason::from_db_str(&reason_s).ok_or_else(|| {
                    StoreError::Backend(format!("invalid help reason {reason_s}"))
                })?,
                state: HelpRequestState::from_db_str(&state_s)
                    .ok_or_else(|| StoreError::Backend(format!("invalid help state {state_s}")))?,
                created_at: audit::normalize_timestamp(r.get("created_at")),
                expires_at: audit::normalize_timestamp(r.get("expires_at")),
            })
        })
        .transpose()
    }

    async fn list_help_requests_for_run(
        &self,
        run_id: Uuid,
    ) -> Result<Vec<HelpRequestRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, run_id, reason, state, created_at, expires_at
             FROM help_requests WHERE org_id = $1 AND run_id = $2 ORDER BY created_at ASC, id ASC",
        )
        .bind(self.org_id.as_uuid())
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let reason_s: String = r.get("reason");
                let state_s: String = r.get("state");
                Ok(HelpRequestRecord {
                    id: r.get("id"),
                    org_id: OrgId::from_uuid(r.get("org_id")),
                    run_id: r.get("run_id"),
                    reason: HelpRequestReason::from_db_str(&reason_s).ok_or_else(|| {
                        StoreError::Backend(format!("invalid help reason {reason_s}"))
                    })?,
                    state: HelpRequestState::from_db_str(&state_s).ok_or_else(|| {
                        StoreError::Backend(format!("invalid help state {state_s}"))
                    })?,
                    created_at: audit::normalize_timestamp(r.get("created_at")),
                    expires_at: audit::normalize_timestamp(r.get("expires_at")),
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
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "UPDATE help_requests SET state = $1 WHERE org_id = $2 AND id = $3 AND state = $4",
        )
        .bind(to.as_db_str())
        .bind(self.org_id.as_uuid())
        .bind(id)
        .bind(from.as_db_str())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }

    async fn record_bot_file(&self, rec: BotFileRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO bot_files (id, org_id, bot_id, run_id, name, size_bytes, digest, direction, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(rec.id)
        .bind(rec.org_id.as_uuid())
        .bind(rec.bot_id)
        .bind(rec.run_id)
        .bind(&rec.name)
        .bind(rec.size_bytes)
        .bind(rec.digest.as_slice())
        .bind(rec.direction.as_db_str())
        .bind(audit::normalize_timestamp(rec.created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_bot_file(&self, id: Uuid) -> Result<Option<BotFileRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let row = sqlx::query(
            "SELECT id, org_id, bot_id, run_id, name, size_bytes, digest, direction, created_at
             FROM bot_files WHERE org_id = $1 AND id = $2",
        )
        .bind(self.org_id.as_uuid())
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        row.map(|r| {
            let dir_s: String = r.get("direction");
            Ok(BotFileRecord {
                id: r.get("id"),
                org_id: OrgId::from_uuid(r.get("org_id")),
                bot_id: r.get("bot_id"),
                run_id: r.get("run_id"),
                name: r.get("name"),
                size_bytes: r.get("size_bytes"),
                digest: parse_bytes32(r.get("digest"), "digest")?,
                direction: BotFileDirection::from_db_str(&dir_s).ok_or_else(|| {
                    StoreError::Backend(format!("invalid file direction {dir_s}"))
                })?,
                created_at: audit::normalize_timestamp(r.get("created_at")),
            })
        })
        .transpose()
    }

    async fn list_bot_files(&self, bot_id: Uuid) -> Result<Vec<BotFileRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT id, org_id, bot_id, run_id, name, size_bytes, digest, direction, created_at
             FROM bot_files WHERE org_id = $1 AND bot_id = $2 ORDER BY created_at ASC, id ASC",
        )
        .bind(self.org_id.as_uuid())
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let dir_s: String = r.get("direction");
                Ok(BotFileRecord {
                    id: r.get("id"),
                    org_id: OrgId::from_uuid(r.get("org_id")),
                    bot_id: r.get("bot_id"),
                    run_id: r.get("run_id"),
                    name: r.get("name"),
                    size_bytes: r.get("size_bytes"),
                    digest: parse_bytes32(r.get("digest"), "digest")?,
                    direction: BotFileDirection::from_db_str(&dir_s).ok_or_else(|| {
                        StoreError::Backend(format!("invalid file direction {dir_s}"))
                    })?,
                    created_at: audit::normalize_timestamp(r.get("created_at")),
                })
            })
            .collect()
    }

    async fn delete_bot_files_for_bot(&self, bot_id: Uuid) -> Result<u64, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query("DELETE FROM bot_files WHERE org_id = $1 AND bot_id = $2")
            .bind(self.org_id.as_uuid())
            .bind(bot_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected())
    }

    async fn upsert_egress_rule(&self, rec: BotEgressRuleRecord) -> Result<(), StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        sqlx::query(
            "INSERT INTO bot_egress_rules (bot_id, org_id, suffix, effect, limits_bot)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (bot_id, suffix)
             DO UPDATE SET effect = EXCLUDED.effect, limits_bot = EXCLUDED.limits_bot",
        )
        .bind(rec.bot_id)
        .bind(rec.org_id.as_uuid())
        .bind(&rec.suffix)
        .bind(rec.effect.as_db_str())
        .bind(rec.limits_bot)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn list_egress_rules(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<BotEgressRuleRecord>, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let rows = sqlx::query(
            "SELECT bot_id, org_id, suffix, effect, limits_bot
             FROM bot_egress_rules WHERE org_id = $1 AND bot_id = $2 ORDER BY suffix ASC",
        )
        .bind(self.org_id.as_uuid())
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|r| {
                let eff_s: String = r.get("effect");
                Ok(BotEgressRuleRecord {
                    bot_id: r.get("bot_id"),
                    org_id: OrgId::from_uuid(r.get("org_id")),
                    suffix: r.get("suffix"),
                    effect: EgressRuleEffect::from_db_str(&eff_s)
                        .ok_or_else(|| StoreError::Backend(format!("invalid effect {eff_s}")))?,
                    limits_bot: r.get("limits_bot"),
                })
            })
            .collect()
    }

    async fn delete_egress_rule(&self, bot_id: Uuid, suffix: &str) -> Result<bool, StoreError> {
        let mut tx = begin_scoped_tx(&self.app_pool, self.org_id).await?;
        let res = sqlx::query(
            "DELETE FROM bot_egress_rules WHERE org_id = $1 AND bot_id = $2 AND suffix = $3",
        )
        .bind(self.org_id.as_uuid())
        .bind(bot_id)
        .bind(suffix)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}
