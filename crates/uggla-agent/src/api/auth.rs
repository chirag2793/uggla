//! Who is calling: principals, token verifiers, and the audit row each change leaves.

use std::collections::HashMap;
use std::sync::Arc;

use axum::http::{HeaderMap, HeaderValue, header};
use chrono::Utc;
use sha2::Sha256;
use uggla_core::{ActorId, Edition, OrgId, OrgResidency, SubjectId};
use uggla_store::{NewAudit, OrgScope, StoreError};
use uuid::Uuid;

use super::{ApiError, ApiState};

#[derive(Debug, Clone)]
pub struct AuthPrincipal {
    pub org_id: OrgId,
    pub subject_id: SubjectId,
    pub residency: OrgResidency,
}

pub trait AuthVerifier: Send + Sync {
    fn verify_bearer(&self, token: &str) -> Option<AuthPrincipal>;
}

#[derive(Default)]
pub struct StaticTokenVerifier {
    tokens: HashMap<String, AuthPrincipal>,
}

impl StaticTokenVerifier {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, token: impl Into<String>, principal: AuthPrincipal) {
        self.tokens.insert(token.into(), principal);
    }
}

impl AuthVerifier for StaticTokenVerifier {
    fn verify_bearer(&self, token: &str) -> Option<AuthPrincipal> {
        self.tokens.get(token).cloned()
    }
}

/// Builds a fail-closed default token verifier from `UGGLA_API_TOKEN` / `UGGLA_ORG_ID`.
#[must_use]
pub fn verifier_from_env(edition: Edition) -> Arc<dyn AuthVerifier> {
    let mut verifier = StaticTokenVerifier::new();
    if let Some(token) = crate::runtime::secret_env("UGGLA_API_TOKEN") {
        let org_id = token_org_id(edition);
        verifier.insert(
            token,
            AuthPrincipal {
                org_id,
                subject_id: owner_subject(org_id),
                residency: crate::runtime::residency_from_env(),
            },
        );
    }
    Arc::new(verifier)
}

/// Also accepts one more token, which only this process knows: what a signed-in browser
/// session uses once the owner has signed in with a password.
pub(super) struct WithInternalToken {
    pub(super) inner: Arc<dyn AuthVerifier>,
    pub(super) token: String,
    pub(super) principal: AuthPrincipal,
}

impl AuthVerifier for WithInternalToken {
    fn verify_bearer(&self, token: &str) -> Option<AuthPrincipal> {
        if subtle::ConstantTimeEq::ct_eq(token.as_bytes(), self.token.as_bytes()).into() {
            return Some(self.principal.clone());
        }
        self.inner.verify_bearer(token)
    }
}

pub(crate) fn token_org_id(edition: Edition) -> OrgId {
    std::env::var("UGGLA_ORG_ID")
        .ok()
        .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
        .map(OrgId)
        .unwrap_or(match edition {
            Edition::Local | Edition::Hosted => uggla_core::LOCAL_ORG_ID,
        })
}

/// The single token owner keeps the same subject across restarts, so their sessions,
/// grants and erasure requests still refer to them.
pub(crate) fn owner_subject(org_id: OrgId) -> SubjectId {
    let mut input = b"uggla-owner-subject-v1".to_vec();
    input.extend_from_slice(org_id.as_uuid().as_bytes());
    let digest = <Sha256 as sha2::Digest>::digest(&input);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    SubjectId::from_uuid(uuid::Builder::from_random_bytes(bytes).into_uuid())
}

pub(super) fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

pub(crate) async fn authenticate(
    state: &ApiState,
    headers: &HeaderMap,
) -> Result<(AuthPrincipal, Box<dyn OrgScope>), ApiError> {
    let token = extract_bearer(headers).ok_or_else(ApiError::unauthorized)?;
    let principal = state
        .auth
        .verify_bearer(token)
        .ok_or_else(ApiError::unauthorized)?;
    let scope = state.store.scope(principal.org_id).await?;
    Ok((principal, scope))
}

async fn metadata_hmac(
    audit: &dyn uggla_store::AuditRepo,
    org_id: OrgId,
    actor: ActorId,
    detail: &str,
) -> Result<[u8; 32], StoreError> {
    uggla_store::audit::scoped_payload_hmac(
        audit,
        &("api", org_id.as_uuid(), actor.as_uuid(), detail),
    )
    .await
}

pub(crate) async fn append_audit(
    scope: &dyn OrgScope,
    principal: &AuthPrincipal,
    action_class: &str,
    entity_ref: &str,
) -> Result<(), ApiError> {
    let actor = ActorId(principal.subject_id.0);
    scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: actor,
            action_class: action_class.to_string(),
            payload_hmac: metadata_hmac(scope.audit(), principal.org_id, actor, entity_ref).await?,
            created_at: Some(Utc::now()),
        })
        .await?;
    Ok(())
}

fn origin_allowed(origin_hdr: Option<&HeaderValue>, allowed: &[String]) -> bool {
    let Some(val) = origin_hdr.and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let normalized = val.trim().trim_end_matches('/');
    allowed.iter().any(|a| {
        a.trim()
            .trim_end_matches('/')
            .eq_ignore_ascii_case(normalized)
    })
}

pub(super) async fn authenticate_ws(
    state: &ApiState,
    headers: &HeaderMap,
) -> Result<AuthPrincipal, ApiError> {
    if !origin_allowed(headers.get(header::ORIGIN), &state.allowed_origins) {
        return Err(ApiError::forbidden("origin not permitted"));
    }
    let (principal, _scope) = authenticate(state, headers).await?;
    Ok(principal)
}
