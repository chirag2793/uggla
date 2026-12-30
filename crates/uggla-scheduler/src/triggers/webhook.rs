use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uggla_store::{OrgScope, audit};
use uuid::Uuid;

use crate::error::SchedulerError;
use crate::triggers::cron::enqueue_fire_at;

type HmacSha256 = Hmac<Sha256>;

/// The delivery id is signed too: it is what repeats are recognised by, so a captured request
/// must not work again under a new one. `v1` left it out and is no longer accepted.
fn signing_input(timestamp_secs: i64, delivery_id: &str, body: &[u8]) -> Vec<u8> {
    let prefix = format!("v2:{timestamp_secs}:{delivery_id}:");
    let mut out = Vec::with_capacity(prefix.len() + body.len());
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(body);
    out
}

/// Whether `id` can be a delivery id. A `:` would let part of the id pass for part of the body.
#[must_use]
pub fn valid_delivery_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && !id.contains(':')
}

/// Computes `sha256=<hex>` HMAC over `v2:{timestamp_secs}:{delivery_id}:{body}`.
#[must_use]
pub fn sign_webhook_payload(
    secret: &[u8],
    timestamp_secs: i64,
    delivery_id: &str,
    body: &[u8],
) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC handles arbitrary key size");
    mac.update(&signing_input(timestamp_secs, delivery_id, body));
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// Verifies webhook HMAC header and timestamp skew using constant-time comparison.
pub fn verify_webhook_signature(
    secret: &[u8],
    timestamp_secs: i64,
    delivery_id: &str,
    body: &[u8],
    header_sig: &str,
    now_secs: i64,
    max_skew_secs: i64,
) -> Result<(), SchedulerError> {
    if secret.is_empty()
        || !valid_delivery_id(delivery_id)
        || (now_secs - timestamp_secs).abs() > max_skew_secs.max(0)
    {
        return Err(SchedulerError::WebhookAuthFailed);
    }
    let hex_part = header_sig
        .trim()
        .strip_prefix("sha256=")
        .ok_or(SchedulerError::WebhookAuthFailed)?;
    let provided = hex::decode(hex_part).map_err(|_| SchedulerError::WebhookAuthFailed)?;
    if provided.len() != 32 {
        return Err(SchedulerError::WebhookAuthFailed);
    }
    let mut mac =
        HmacSha256::new_from_slice(secret).map_err(|_| SchedulerError::WebhookAuthFailed)?;
    mac.update(&signing_input(timestamp_secs, delivery_id, body));
    let expected = mac.finalize().into_bytes();
    if expected.as_slice().ct_eq(provided.as_slice()).unwrap_u8() != 1 {
        return Err(SchedulerError::WebhookAuthFailed);
    }
    Ok(())
}

/// Authenticates and deduplicates a delivery (`R1` idempotency key table). Returns the due
/// time to enqueue, or `None` for a duplicate or a disabled routine.
#[allow(clippy::too_many_arguments)]
pub async fn accept_webhook(
    scope: &dyn OrgScope,
    routine_id: Uuid,
    idempotency_key: &str,
    secret: &[u8],
    timestamp_secs: i64,
    body: &[u8],
    header_sig: &str,
    now: DateTime<Utc>,
    max_skew_secs: i64,
) -> Result<Option<DateTime<Utc>>, SchedulerError> {
    verify_webhook_signature(
        secret,
        timestamp_secs,
        idempotency_key,
        body,
        header_sig,
        now.timestamp(),
        max_skew_secs,
    )?;

    let routine = scope
        .routines()
        .get(routine_id)
        .await?
        .ok_or(SchedulerError::NotFound)?;
    if !routine.enabled {
        return Ok(None);
    }

    let norm_now = audit::normalize_timestamp(now);
    let fresh = scope
        .routines()
        .record_webhook_delivery(routine_id, idempotency_key, norm_now)
        .await?;
    Ok(fresh.then_some(norm_now))
}

/// [`accept_webhook`] followed by enqueueing the fire.
#[allow(clippy::too_many_arguments)]
pub async fn ingest_webhook(
    scope: &dyn OrgScope,
    routine_id: Uuid,
    idempotency_key: &str,
    secret: &[u8],
    timestamp_secs: i64,
    body: &[u8],
    header_sig: &str,
    now: DateTime<Utc>,
    max_skew_secs: i64,
) -> Result<Option<DateTime<Utc>>, SchedulerError> {
    let Some(due) = accept_webhook(
        scope,
        routine_id,
        idempotency_key,
        secret,
        timestamp_secs,
        body,
        header_sig,
        now,
        max_skew_secs,
    )
    .await?
    else {
        return Ok(None);
    };
    let inserted = enqueue_fire_at(scope, routine_id, due).await?;
    Ok(inserted.then_some(due))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_good_for_one_delivery_id_only() {
        let (secret, at, body) = (b"secret".as_slice(), 1_000, br#"{"a":1}"#.as_slice());
        let sig = sign_webhook_payload(secret, at, "d-1", body);
        let check = |id: &str, body: &[u8]| {
            verify_webhook_signature(secret, at, id, body, &sig, at, 300).is_ok()
        };
        assert!(check("d-1", body));
        assert!(!check("d-2", body), "replayed under a new id");
        assert!(!check("", body));
        // The same signed bytes, split elsewhere.
        assert!(!check("d-1:{\"a\"", b"1}"));
    }
}
