//! `rmcp` client adapter implementing [`Connector`] with R4 risk classification,
//! R5 description sanitization, JSON Schema input validation, and taint enforcement.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientConfig, ProtocolVersion, Tool as RmcpTool,
};
use rmcp::service::{RoleClient, RunningService, serve_client};
use rmcp::transport::IntoTransport;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use uggla_store::ConnectorTrust;

use crate::connector::{Connector, ConnectorContext, ConnectorOutput, ToolSpec};
use crate::egress::ConnectorEgressGuard;
use crate::error::McpError;
use crate::manifest::ConnectorManifest;
use crate::risk::classify_tool_risk;
use crate::sanitize::sanitize_tool_description;

/// Default maximum serialized bytes preserved per MCP tool output (256 KiB).
pub const DEFAULT_MAX_TOOL_OUTPUT_BYTES: usize = 256 * 1024;

/// Asks for the newest protocol version that starts with `initialize`. The library's default
/// is newer than that handshake allows, and servers refuse it.
fn client_config() -> ClientConfig {
    let mut config = ClientConfig::default();
    config.protocol_version = ProtocolVersion::LATEST_WITH_INITIALIZE;
    config
}

struct AdapterToolEntry {
    spec: ToolSpec,
    validator: Option<jsonschema::Validator>,
}

/// Wraps a running `rmcp` client session behind the [`Connector`] trait (`FR-001`).
pub struct RmcpConnectorAdapter {
    id: String,
    service: Mutex<RunningService<RoleClient, ClientConfig>>,
    tools: Vec<ToolSpec>,
    tool_index: HashMap<String, AdapterToolEntry>,
    max_output_bytes: usize,
}

impl RmcpConnectorAdapter {
    /// Connects to an MCP server over any `rmcp` transport (including duplex `AsyncRead + AsyncWrite`
    /// streams or `StreamableHttpClientTransport`), lists all tools, applies R4 risk classification
    /// and R5 description sanitization, and compiles JSON Schema validators.
    pub async fn from_transport<T, E, A>(
        id: impl Into<String>,
        manifest: Option<&ConnectorManifest>,
        trust: ConnectorTrust,
        transport: T,
    ) -> Result<Self, McpError>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let service = serve_client(client_config(), transport)
            .await
            .map_err(|e| McpError::Transport(format!("rmcp client initialize failed: {e}")))?;

        let raw_tools = service
            .list_all_tools()
            .await
            .map_err(|e| McpError::Transport(format!("rmcp list_all_tools failed: {e}")))?;

        Self::from_running_service(id, manifest, trust, service, raw_tools)
    }

    /// Connects to a remote MCP endpoint over Streamable HTTP after validating the URL against
    /// `egress` and constructing a TLS 1.3 `reqwest::Client`.
    pub async fn from_streamable_http(
        id: impl Into<String>,
        manifest: &ConnectorManifest,
        trust: ConnectorTrust,
        egress: &ConnectorEgressGuard,
        bearer_token: Option<&str>,
    ) -> Result<Self, McpError> {
        let endpoint = manifest.transport.endpoint.as_deref().ok_or_else(|| {
            McpError::InvalidManifest(
                "streamable http connector requires transport.endpoint".into(),
            )
        })?;
        let (validated_url, _) = egress.validate_url(endpoint).await?;
        let http_client = egress.build_tls13_client()?;

        let mut cfg = StreamableHttpClientTransportConfig::with_uri(validated_url.as_str());
        if let Some(tok) = bearer_token {
            cfg = cfg.auth_header(tok.to_string());
        }
        let transport = StreamableHttpClientTransport::with_client(http_client, cfg);
        Self::from_transport(id, Some(manifest), trust, transport).await
    }

    fn from_running_service(
        id: impl Into<String>,
        manifest: Option<&ConnectorManifest>,
        trust: ConnectorTrust,
        service: RunningService<RoleClient, ClientConfig>,
        raw_tools: Vec<RmcpTool>,
    ) -> Result<Self, McpError> {
        let mut specs = Vec::with_capacity(raw_tools.len());
        let mut index = HashMap::with_capacity(raw_tools.len());

        for raw in raw_tools {
            let name = raw.name.to_string();
            let manifest_tool = manifest.and_then(|m| m.find_tool(&name));
            let mcp_read_only = raw.annotations.as_ref().and_then(|a| a.read_only_hint);
            let classified = classify_tool_risk(manifest_tool, mcp_read_only, trust);
            let description = sanitize_tool_description(raw.description.as_deref().unwrap_or(""));
            let input_schema = raw.schema_as_json_value();

            let validator = compile_schema_validator(&name, &input_schema)?;

            let spec = ToolSpec {
                name: name.clone(),
                description,
                input_schema,
                risk_class: classified.risk_class,
                idempotent: classified.idempotent,
                read_only_hint: mcp_read_only,
            };
            specs.push(spec.clone());
            index.insert(name, AdapterToolEntry { spec, validator });
        }

        Ok(Self {
            id: id.into(),
            service: Mutex::new(service),
            tools: specs,
            tool_index: index,
            max_output_bytes: DEFAULT_MAX_TOOL_OUTPUT_BYTES,
        })
    }

    /// Overrides the maximum byte cap applied to tool outputs.
    #[must_use]
    pub fn with_max_output_bytes(mut self, max_bytes: usize) -> Self {
        self.max_output_bytes = max_bytes;
        self
    }

    /// Returns the classified [`ToolSpec`] for a given tool name, if present.
    #[must_use]
    pub fn tool_spec(&self, name: &str) -> Option<&ToolSpec> {
        self.tool_index.get(name).map(|e| &e.spec)
    }

    /// Gracefully closes the underlying `rmcp` client session.
    pub async fn shutdown(self) -> Result<(), McpError> {
        let service = self.service.into_inner();
        service
            .cancel()
            .await
            .map_err(|e| McpError::Transport(format!("rmcp shutdown failed: {e}")))?;
        Ok(())
    }
}

fn compile_schema_validator(
    tool_name: &str,
    schema: &Value,
) -> Result<Option<jsonschema::Validator>, McpError> {
    let Some(obj) = schema.as_object() else {
        return Ok(None);
    };
    if obj.is_empty() {
        return Ok(None);
    }
    let validator = jsonschema::validator_for(schema).map_err(|e| {
        McpError::SchemaValidation(format!("invalid input schema for tool `{tool_name}`: {e}"))
    })?;
    Ok(Some(validator))
}

fn extract_output(result: &CallToolResult) -> (String, Value) {
    let text_parts: Vec<&str> = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let content = text_parts.join("\n");
    let raw_json = match &result.structured_content {
        Some(sc) => sc.clone(),
        None => serde_json::to_value(&result.content).unwrap_or(Value::Null),
    };
    (content, raw_json)
}

#[async_trait]
impl Connector for RmcpConnectorAdapter {
    fn id(&self) -> &str {
        &self.id
    }

    fn tools(&self) -> Vec<ToolSpec> {
        self.tools.clone()
    }

    async fn call(
        &self,
        _ctx: &ConnectorContext,
        tool: &str,
        args: Value,
    ) -> Result<ConnectorOutput, McpError> {
        let entry = self
            .tool_index
            .get(tool)
            .ok_or_else(|| McpError::ToolNotFound {
                tool: tool.to_string(),
            })?;

        if let Some(ref validator) = entry.validator
            && let Err(err) = validator.validate(&args)
        {
            return Err(McpError::SchemaValidation(format!(
                "tool `{tool}` arguments failed schema validation: {err}"
            )));
        }

        let args_obj: Option<Map<String, Value>> = match args {
            Value::Object(map) => Some(map),
            Value::Null => None,
            other => {
                return Err(McpError::SchemaValidation(format!(
                    "tool `{tool}` arguments must be a JSON object or null, got {other}"
                )));
            }
        };

        let mut params = CallToolRequestParams::new(tool.to_string());
        if let Some(map) = args_obj {
            params = params.with_arguments(map);
        }

        let result = {
            let guard = self.service.lock().await;
            guard
                .call_tool(params)
                .await
                .map_err(|e| McpError::Transport(format!("rmcp call_tool `{tool}` failed: {e}")))?
        };

        let (content, raw_json) = extract_output(&result);
        if result.is_error == Some(true) {
            return Err(McpError::Transport(format!(
                "mcp tool `{tool}` returned error: {content}"
            )));
        }

        let (output, _truncated) = ConnectorOutput::new_capped(
            content,
            raw_json,
            entry.spec.idempotent,
            self.max_output_bytes,
        );
        Ok(output)
    }

    async fn health(&self) -> Result<(), McpError> {
        let guard = self.service.lock().await;
        if guard.is_closed() {
            return Err(McpError::Transport("rmcp session closed".into()));
        }
        guard
            .list_tools(None)
            .await
            .map_err(|e| McpError::Transport(format!("rmcp health check failed: {e}")))?;
        Ok(())
    }
}

/// Helper to create an [`Arc<RmcpConnectorAdapter>`] boxed as `Arc<dyn Connector>`.
pub fn into_shared_connector(adapter: RmcpConnectorAdapter) -> Arc<dyn Connector> {
    Arc::new(adapter)
}
