//! Core MCP-first connector framework (`uggla-mcp`).
//!
//! Provides:
//! - [`Connector`] trait & [`RmcpConnectorAdapter`] wrapping `rmcp`
//! - [`ConnectorManifest`] TOML parser, canonicalizer, SHA-256 digest & Ed25519 signature/countersignature verification
//! - OAuth 2.1 + PKCE (`S256`), RFC 9728 discovery, CIMD, BYO OAuth config, and Vault-only token storage
//! - Per-tool risk classification (R4) & 003 policy/grant/audit authorization
//! - Untrusted tool-description sanitization (R5) & output size capping
//! - Per-connector egress allowlists (`ConnectorEgressGuard`) & sandboxed stdio runner (`StdioSandboxRunner`)
//! - Per `(OrgId, connector_id, tool)` rate limiter + circuit breaker (`ConnectorRateLimiter`)
//! - Marketplace catalog, digest-pinned org installs, `EnterprisePolicyLock`, and update proposals

pub mod connector;
pub mod custom;
pub mod egress;
pub mod error;
pub mod manifest;
pub mod marketplace;
pub mod oauth;
pub mod ratelimit;
pub mod risk;
pub mod rmcp_adapter;
pub mod sanitize;
pub mod stdio_sandbox;

pub use connector::{Connector, ConnectorContext, ConnectorOutput, ToolSpec};
pub use custom::{RemoteMcpConnector, is_owner_added};
pub use egress::ConnectorEgressGuard;
pub use error::McpError;
pub use manifest::{
    AuthKind, ConnectorManifest, ManifestSignature, SemVer, SignedManifestEnvelope, TransportKind,
    TrustRootManager, VerificationOutcome, countersign_manifest, sign_manifest,
    verify_manifest_against_installed, verify_manifest_signatures,
};
pub use marketplace::{
    UpdateProposal, apply_update_proposal, grant_bot_tools, install_connector, list_catalog,
    propose_update, publish_listing, revoke_bot_grant,
};
pub use oauth::{
    AuthorizationServerMetadata, ByoOAuthConfig, ClientIdMetadataDocument, OAuthAppRef,
    OAuthCallback, OAuthPendingAuth, OAuthTokenBundle, PkceChallenge, ProtectedResourceMetadata,
    build_authorization_url, discover_authorization_server, discover_protected_resource,
    exchange_authorization_code, load_oauth_tokens, refresh_oauth_token, store_oauth_tokens,
    verify_oauth_callback,
};
pub use ratelimit::{
    CircuitBreaker, ConnectorRateLimiter, RateLimitConfig, RateLimitKey, parse_retry_after,
};
pub use risk::{ClassifiedToolRisk, authorize_and_audit_tool_call, classify_tool_risk};
pub use rmcp_adapter::{RmcpConnectorAdapter, into_shared_connector};
pub use sanitize::{
    MAX_TOOL_DESCRIPTION_CHARS, SanitizedDescription, cap_tool_output, sanitize_tool_description,
};
pub use stdio_sandbox::{PreparedStdioSandbox, StdioSandboxConfig, StdioSandboxRunner};
