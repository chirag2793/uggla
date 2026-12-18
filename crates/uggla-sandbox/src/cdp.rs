use serde::{Deserialize, Serialize};
use thiserror::Error;
use uggla_core::origin::origin_matches;

pub const MAX_CDP_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ELEMENT_REF_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ElementRef {
    pub page_id: String,
    pub frame_id: String,
    pub backend_node_id: i64,
    pub snapshot_version: u64,
    pub role: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxNode {
    pub element_ref: ElementRef,
    pub bounds: Option<(i32, i32, i32, i32)>,
    pub interactive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxSnapshot {
    pub page_id: String,
    pub active_frame_ids: Vec<String>,
    pub version: u64,
    pub nodes: Vec<AxNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CdpActionKind {
    Click,
    Type { text: String },
    Focus,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CdpError {
    #[error("invalid cdp payload: {0}")]
    InvalidPayload(String),
    #[error("no active snapshot for page")]
    NoSnapshot,
    #[error("origin mismatch on fill: expected {expected}, actual {actual}")]
    OriginMismatch { expected: String, actual: String },
    #[error(transparent)]
    RefInvalid(#[from] RefValidationError),
    /// The browser itself failed to carry out a validated action.
    #[error("browser action failed: {0}")]
    Browser(String),
    /// The element never became ready for the action within the wait (detached, hidden,
    /// disabled, moving or covered). The message says which, in words a bot can act on.
    #[error("{0}")]
    NotActionable(String),
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RefValidationError {
    #[error("page mismatch: expected {expected}, got {got}")]
    ForeignPage { expected: String, got: String },
    #[error("frame not active in current page: {frame_id}")]
    ForeignFrame { frame_id: String },
    #[error("stale snapshot version: current {current}, ref {got}")]
    StaleVersion { current: u64, got: u64 },
    #[error("unknown backend_node_id {backend_node_id} in snapshot")]
    UnknownNode { backend_node_id: i64 },
    #[error("element is not interactive: {backend_node_id}")]
    NotInteractive { backend_node_id: i64 },
}

#[derive(Debug, Deserialize)]
struct RawAxTree {
    #[serde(default)]
    nodes: Vec<RawAxNode>,
}

#[derive(Debug, Deserialize)]
struct RawAxNode {
    #[serde(rename = "backendDOMNodeId")]
    backend_dom_node_id: Option<i64>,
    #[serde(rename = "frameId")]
    frame_id: Option<String>,
    role: Option<RawAxValue>,
    name: Option<RawAxValue>,
}

#[derive(Debug, Deserialize)]
struct RawAxValue {
    value: Option<serde_json::Value>,
}

fn is_interactive_role(role: &str) -> bool {
    matches!(
        role.to_ascii_lowercase().as_str(),
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "checkbox"
            | "radio"
            | "combobox"
            | "listbox"
            | "menuitem"
            | "option"
            | "switch"
            | "tab"
    )
}

pub fn parse_element_ref_json(raw: &[u8]) -> Result<ElementRef, CdpError> {
    if raw.len() > MAX_ELEMENT_REF_BYTES {
        return Err(CdpError::InvalidPayload(
            "element ref exceeds max bytes".into(),
        ));
    }
    serde_json::from_slice(raw)
        .map_err(|e| CdpError::InvalidPayload(format!("invalid element ref json: {e}")))
}

pub fn extract_frame_ids(raw_cdp_json: &[u8]) -> Vec<String> {
    let Ok(tree) = serde_json::from_slice::<RawAxTree>(raw_cdp_json) else {
        return vec!["frame-main".into()];
    };
    let mut frames = Vec::new();
    for n in tree.nodes {
        if let Some(f) = n.frame_id
            && !frames.contains(&f)
        {
            frames.push(f);
        }
    }
    if frames.is_empty() {
        frames.push("frame-main".into());
    }
    frames
}

pub fn parse_cdp_ax_tree(
    page_id: &str,
    active_frames: &[String],
    version: u64,
    raw_cdp_json: &[u8],
) -> Result<AxSnapshot, CdpError> {
    if raw_cdp_json.len() > MAX_CDP_PAYLOAD_BYTES {
        return Err(CdpError::InvalidPayload(
            "cdp AX tree exceeds maximum bytes".into(),
        ));
    }
    let tree: RawAxTree = serde_json::from_slice(raw_cdp_json)
        .map_err(|e| CdpError::InvalidPayload(format!("invalid cdp AX JSON: {e}")))?;

    let mut nodes = Vec::new();
    let fallback_frame = active_frames
        .first()
        .cloned()
        .unwrap_or_else(|| "frame-main".into());
    for raw_node in tree.nodes {
        let Some(backend_node_id) = raw_node.backend_dom_node_id else {
            continue;
        };
        let frame_id = raw_node.frame_id.unwrap_or_else(|| fallback_frame.clone());
        let role = raw_node
            .role
            .and_then(|v| v.value)
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "generic".into());
        let name = raw_node
            .name
            .and_then(|v| v.value)
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_default();
        let interactive = is_interactive_role(&role);
        nodes.push(AxNode {
            element_ref: ElementRef {
                page_id: page_id.to_string(),
                frame_id,
                backend_node_id,
                snapshot_version: version,
                role,
                name,
            },
            bounds: None,
            interactive,
        });
    }

    Ok(AxSnapshot {
        page_id: page_id.to_string(),
        active_frame_ids: active_frames.to_vec(),
        version,
        nodes,
    })
}

pub fn validate_element_ref<'a>(
    snapshot: &'a AxSnapshot,
    element_ref: &ElementRef,
) -> Result<&'a AxNode, RefValidationError> {
    if element_ref.page_id != snapshot.page_id {
        return Err(RefValidationError::ForeignPage {
            expected: snapshot.page_id.clone(),
            got: element_ref.page_id.clone(),
        });
    }
    if !snapshot
        .active_frame_ids
        .iter()
        .any(|f| f == &element_ref.frame_id)
    {
        return Err(RefValidationError::ForeignFrame {
            frame_id: element_ref.frame_id.clone(),
        });
    }
    if element_ref.snapshot_version != snapshot.version {
        return Err(RefValidationError::StaleVersion {
            current: snapshot.version,
            got: element_ref.snapshot_version,
        });
    }
    let Some(node) = snapshot.nodes.iter().find(|n| {
        n.element_ref.backend_node_id == element_ref.backend_node_id
            && n.element_ref.frame_id == element_ref.frame_id
    }) else {
        return Err(RefValidationError::UnknownNode {
            backend_node_id: element_ref.backend_node_id,
        });
    };
    if !node.interactive {
        return Err(RefValidationError::NotInteractive {
            backend_node_id: element_ref.backend_node_id,
        });
    }
    Ok(node)
}

#[derive(Debug, Default)]
pub struct CdpBridge {
    next_version: u64,
    current_snapshot: Option<AxSnapshot>,
    page_origins: std::collections::BTreeMap<String, String>,
}

impl CdpBridge {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_page_origin(&mut self, page_id: impl Into<String>, origin: impl Into<String>) {
        self.page_origins.insert(page_id.into(), origin.into());
    }

    #[must_use]
    pub fn page_origin(&self, page_id: &str) -> Option<&str> {
        self.page_origins.get(page_id).map(String::as_str)
    }

    pub fn fill_secret(
        &self,
        element_ref: &ElementRef,
        bound_origin: &str,
        secret_utf8: &[u8],
    ) -> Result<(), CdpError> {
        let actual =
            self.page_origin(&element_ref.page_id)
                .ok_or_else(|| CdpError::OriginMismatch {
                    expected: bound_origin.to_string(),
                    actual: "<unset>".to_string(),
                })?;
        if !origin_matches(bound_origin, actual) {
            return Err(CdpError::OriginMismatch {
                expected: bound_origin.to_string(),
                actual: actual.to_string(),
            });
        }
        let snap = self.current_snapshot.as_ref().ok_or(CdpError::NoSnapshot)?;
        let _node = validate_element_ref(snap, element_ref)?;
        let _len = std::str::from_utf8(secret_utf8)
            .map_err(|_| CdpError::InvalidPayload("secret fill payload is not valid UTF-8".into()))?
            .len();
        Ok(())
    }

    pub fn ingest_snapshot(
        &mut self,
        page_id: &str,
        active_frames: &[String],
        raw_cdp_json: &[u8],
    ) -> Result<AxSnapshot, CdpError> {
        self.next_version = self.next_version.saturating_add(1);
        let snap = parse_cdp_ax_tree(page_id, active_frames, self.next_version, raw_cdp_json)?;
        self.current_snapshot = Some(snap.clone());
        Ok(snap)
    }

    /// Checks a reference against the latest snapshot (page, frame, version, interactive)
    /// without acting, for tools that act through other means than [`Self::act`].
    pub fn validate(&self, element_ref: &ElementRef) -> Result<(), CdpError> {
        let snap = self.current_snapshot.as_ref().ok_or(CdpError::NoSnapshot)?;
        validate_element_ref(snap, element_ref)?;
        Ok(())
    }

    pub fn act(
        &self,
        element_ref: &ElementRef,
        action: &CdpActionKind,
    ) -> Result<String, CdpError> {
        let snap = self.current_snapshot.as_ref().ok_or(CdpError::NoSnapshot)?;
        let node = validate_element_ref(snap, element_ref)?;
        Ok(match action {
            CdpActionKind::Click => format!(
                "clicked {} '{}' (node {})",
                node.element_ref.role, node.element_ref.name, node.element_ref.backend_node_id
            ),
            CdpActionKind::Type { text } => format!(
                "typed {} chars into {} '{}' (node {})",
                text.len(),
                node.element_ref.role,
                node.element_ref.name,
                node.element_ref.backend_node_id
            ),
            CdpActionKind::Focus => format!(
                "focused {} '{}' (node {})",
                node.element_ref.role, node.element_ref.name, node.element_ref.backend_node_id
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdp_bridge_tracks_origins_fills_secret_and_enforces_exact_max_payload() {
        let mut bridge = CdpBridge::new();
        assert_eq!(bridge.page_origin("p1"), None);
        bridge.set_page_origin("p1", "https://example.test");
        assert_eq!(bridge.page_origin("p1"), Some("https://example.test"));

        let raw = br#"{"nodes":[{"backendDOMNodeId":7,"frameId":"f1","role":{"value":"textbox"},"name":{"value":"Pw"}}]}"#;
        let snap = bridge.ingest_snapshot("p1", &["f1".into()], raw).unwrap();
        let el = snap.nodes[0].element_ref.clone();

        assert!(bridge.fill_secret(&el, "https://other.test", b"s").is_err());
        assert!(
            bridge
                .fill_secret(&el, "https://example.test", b"s")
                .is_ok()
        );

        // Exact MAX_CDP_PAYLOAD_BYTES passes; MAX_CDP_PAYLOAD_BYTES + 1 fails.
        let mut padded = raw.to_vec();
        padded.resize(MAX_CDP_PAYLOAD_BYTES, b' ');
        assert!(parse_cdp_ax_tree("p1", &["f1".into()], 1, &padded).is_ok());
        padded.push(b' ');
        assert!(parse_cdp_ax_tree("p1", &["f1".into()], 1, &padded).is_err());
    }
}
