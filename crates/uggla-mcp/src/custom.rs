//! MCP servers the owner adds by URL (spec 015 US2).
//!
//! A server is stored as an ordinary connector listing whose manifest holds the tool list the
//! server reported when it was added. That list is pinned: a tool whose name, description,
//! schema or read-only mark later differs is refused until the owner refreshes the server
//! (FR-008). The server is never verified, so its read-only marks only decide whether a call
//! may run without asking; every other call waits for the owner's approval.

use std::time::Duration;

use async_trait::async_trait;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use sha2::{Digest, Sha256};
use uggla_store::{ConnectorListingRecord, ConnectorTrust, ConnectorVisibility};

use crate::connector::{Connector, ConnectorContext, ConnectorOutput, ToolSpec};
use crate::egress::ConnectorEgressGuard;
use crate::error::McpError;
use crate::manifest::{
    AuthKind, ConnectorManifest, ConnectorMetadata, ManifestAuth, ManifestEgress,
    ManifestPermissions, ManifestTool, ManifestTransport, TransportKind,
};
use crate::rmcp_adapter::RmcpConnectorAdapter;
use crate::sanitize::sanitize_tool_description;

/// Connector ids of owner-added servers start with this.
pub const CUSTOM_ID_PREFIX: &str = "custom-";
/// The publisher recorded for owner-added servers.
pub const CUSTOM_PUBLISHER: &str = "added-by-owner";

const MAX_TOOLS: usize = 128;
const MAX_SCHEMA_BYTES: usize = 16 * 1024;
/// Model providers accept tool names up to this long.
const MAX_WIRE_NAME: usize = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// True for a listing the owner added by URL.
#[must_use]
pub fn is_owner_added(listing: &ConnectorListingRecord) -> bool {
    listing.connector_id.starts_with(CUSTOM_ID_PREFIX)
        && listing.publisher == CUSTOM_PUBLISHER
        && listing.visibility == ConnectorVisibility::Org
}

/// The egress rule for a server URL: that one host, over HTTPS, at a public address.
pub fn egress_for(url: &str) -> Result<ConnectorEgressGuard, McpError> {
    let parsed = url::Url::parse(url)
        .map_err(|e| McpError::EgressDenied(format!("invalid server URL: {e}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(McpError::EgressDenied(
            "put the token in its own field, not in the URL".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| McpError::EgressDenied("server URL has no host".into()))?;
    Ok(ConnectorEgressGuard::new(vec![host.to_string()]))
}

/// Connects and returns the session. The address is resolved once and pinned, so a DNS
/// answer cannot change between the check and the connection.
async fn connect(
    id: &str,
    url: &str,
    egress: &ConnectorEgressGuard,
    token: Option<&str>,
) -> Result<RmcpConnectorAdapter, McpError> {
    let attempt = async {
        let resolver = uggla_sandbox::egress::HickoryDnsResolver::system_or_default();
        let (parsed, client) = egress.build_pinned_client_for_url(url, &resolver).await?;
        let mut config = StreamableHttpClientTransportConfig::with_uri(parsed.as_str());
        if let Some(token) = token {
            config = config.auth_header(token.to_string());
        }
        let transport = StreamableHttpClientTransport::with_client(client, config);
        RmcpConnectorAdapter::from_transport(id, None, ConnectorTrust::Unverified, transport).await
    };
    tokio::time::timeout(CONNECT_TIMEOUT, attempt)
        .await
        .map_err(|_| McpError::Transport("the server did not answer in time".into()))?
}

/// Lists a server's tools in the form that is stored and pinned.
pub async fn discover(
    id: &str,
    url: &str,
    egress: &ConnectorEgressGuard,
    token: Option<&str>,
) -> Result<Vec<ManifestTool>, McpError> {
    let session = connect(id, url, egress, token).await?;
    let tools = pinnable_tools(id, &session.tools());
    let _ = session.shutdown().await;
    Ok(tools)
}

/// Drops tools a model provider would refuse (bad or over-long name, oversized schema).
#[must_use]
pub fn pinnable_tools(id: &str, specs: &[ToolSpec]) -> Vec<ManifestTool> {
    specs
        .iter()
        .filter(|spec| {
            !spec.name.is_empty()
                && id.len() + 2 + spec.name.len() <= MAX_WIRE_NAME
                && spec
                    .name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && spec.input_schema.to_string().len() <= MAX_SCHEMA_BYTES
        })
        .take(MAX_TOOLS)
        .map(pin)
        .collect()
}

fn pin(spec: &ToolSpec) -> ManifestTool {
    let read = spec.read_only_hint == Some(true);
    ManifestTool {
        name: spec.name.clone(),
        description: spec.description.inner().to_string(),
        risk_class: if read { "read" } else { "external_write" }.into(),
        idempotent: read,
        read_only_hint: spec.read_only_hint,
        input_schema: Some(spec.input_schema.clone()),
    }
}

/// The manifest stored for a server.
pub fn manifest(
    id: &str,
    name: &str,
    url: &str,
    version: u64,
    has_token: bool,
    tools: Vec<ManifestTool>,
) -> Result<ConnectorManifest, McpError> {
    let egress = egress_for(url)?;
    Ok(ConnectorManifest {
        connector: ConnectorMetadata {
            id: id.into(),
            name: name.into(),
            publisher: CUSTOM_PUBLISHER.into(),
            version: format!("{version}.0.0"),
            category: "custom".into(),
            visibility: ConnectorVisibility::Org,
        },
        transport: ManifestTransport {
            kind: TransportKind::RemoteMcp,
            endpoint: Some(url.into()),
            command: None,
            args: Vec::new(),
        },
        auth: ManifestAuth {
            kind: if has_token {
                AuthKind::Bearer
            } else {
                AuthKind::None
            },
            scopes: Vec::new(),
            authorization_url: None,
            token_url: None,
            resource_metadata_url: None,
            cimd_supported: false,
            byo_oauth_supported: false,
        },
        egress: ManifestEgress {
            domains: egress.allowed_domains().to_vec(),
        },
        permissions: ManifestPermissions {
            scopes: Vec::new(),
            data_access: "Whatever the server does with the arguments the bot sends".into(),
            requires_user_approval_for_writes: true,
        },
        tool: tools,
    })
}

/// The fingerprint an added server is pinned by. Signed manifests are fingerprinted as TOML,
/// which cannot hold the `null` that real tool schemas contain; these are never signed.
pub fn digest(manifest: &ConnectorManifest) -> Result<[u8; 32], McpError> {
    let bytes = serde_json::to_vec(manifest)
        .map_err(|e| McpError::InvalidManifest(format!("cannot serialize server: {e}")))?;
    Ok(Sha256::digest(&bytes).into())
}

/// A [`Connector`] for a pinned server. It connects for each call, so nothing is opened at
/// start-up and a changed tool is noticed before it is used.
pub struct RemoteMcpConnector {
    manifest: ConnectorManifest,
    egress: ConnectorEgressGuard,
}

impl RemoteMcpConnector {
    /// `egress` is [`egress_for`] the server's URL.
    #[must_use]
    pub fn with_egress(manifest: ConnectorManifest, egress: ConnectorEgressGuard) -> Self {
        Self { manifest, egress }
    }
}

fn endpoint(manifest: &ConnectorManifest) -> Result<&str, McpError> {
    manifest
        .transport
        .endpoint
        .as_deref()
        .ok_or_else(|| McpError::InvalidManifest("server has no URL".into()))
}

#[async_trait]
impl Connector for RemoteMcpConnector {
    fn id(&self) -> &str {
        &self.manifest.connector.id
    }

    fn tools(&self) -> Vec<ToolSpec> {
        self.manifest
            .tool
            .iter()
            .map(|tool| ToolSpec {
                name: tool.name.clone(),
                description: sanitize_tool_description(&tool.description),
                input_schema: tool
                    .input_schema
                    .clone()
                    .unwrap_or_else(|| serde_json::json!({ "type": "object" })),
                risk_class: crate::risk::classify_tool_risk(
                    Some(tool),
                    tool.read_only_hint,
                    ConnectorTrust::Unverified,
                )
                .risk_class,
                idempotent: tool.idempotent,
                read_only_hint: tool.read_only_hint,
            })
            .collect()
    }

    async fn call(
        &self,
        ctx: &ConnectorContext,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<ConnectorOutput, McpError> {
        let pinned = self
            .manifest
            .find_tool(tool)
            .ok_or_else(|| McpError::ToolNotFound { tool: tool.into() })?;
        let token = ctx
            .oauth_token
            .as_ref()
            .map(|t| String::from_utf8_lossy(t.expose_bytes()).into_owned());
        let session = connect(
            self.id(),
            endpoint(&self.manifest)?,
            &self.egress,
            token.as_deref(),
        )
        .await?;
        let current = session.tool_spec(tool).map(pin);
        let result = if current.as_ref() == Some(pinned) {
            session.call(ctx, tool, args).await
        } else {
            Err(McpError::PolicyDenied(format!(
                "tool `{tool}` changed on the server since it was added; \
                 refresh the server on the Connectors page to accept the change"
            )))
        };
        let _ = session.shutdown().await;
        result
    }

    async fn health(&self) -> Result<(), McpError> {
        Ok(())
    }
}
