//! What a bot has produced: the files in its workspace, grouped by what they are, with a text
//! preview, a safe download and the earlier versions that can be restored. The list comes from
//! the workspace on disk, so it covers everything a bot wrote however it wrote it.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::Router;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, GovernanceHandles, authenticate};

const MAX_ENTRIES: usize = 500;
const MAX_DEPTH: usize = 6;
const MAX_PREVIEW_BYTES: usize = 64 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;
/// Folders that hold tools and caches, not work a person asked for.
const SKIPPED_DIRS: &[&str] = &["node_modules", "__pycache__", "target", "venv"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Document,
    Spreadsheet,
    Presentation,
    Pdf,
    Image,
    Markdown,
    Text,
    Code,
    Archive,
    Other,
}

impl ArtifactKind {
    /// What a file is, from its name. The content is never inspected.
    #[must_use]
    pub fn of(name: &str) -> Self {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "docx" | "doc" | "odt" | "rtf" => Self::Document,
            "xlsx" | "xls" | "xlsm" | "ods" | "csv" | "tsv" => Self::Spreadsheet,
            "pptx" | "ppt" | "odp" => Self::Presentation,
            "pdf" => Self::Pdf,
            "png" | "jpg" | "jpeg" | "gif" | "webp" => Self::Image,
            "md" | "markdown" => Self::Markdown,
            "txt" | "log" | "json" | "yaml" | "yml" | "toml" | "xml" | "html" => Self::Text,
            "py" | "js" | "ts" | "tsx" | "jsx" | "rs" | "go" | "java" | "c" | "cpp" | "sh"
            | "sql" | "css" => Self::Code,
            "zip" | "tar" | "gz" | "tgz" => Self::Archive,
            _ => Self::Other,
        }
    }

    /// Whether the content is plain text that can be shown as it is.
    #[must_use]
    pub fn is_text(self) -> bool {
        matches!(self, Self::Markdown | Self::Text | Self::Code)
    }

    /// The type a download is sent as. Anything a browser could run or render as a page is sent
    /// as plain bytes, so a bot's file can never act as part of this site.
    fn content_type(self, name: &str) -> &'static str {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "pdf" => "application/pdf",
            "csv" => "text/csv; charset=utf-8",
            _ if self.is_text() && !matches!(ext.as_str(), "html" | "xml") => {
                "text/plain; charset=utf-8"
            }
            _ => "application/octet-stream",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ArtifactView {
    /// Path inside the workspace, with `/` separators.
    pub path: String,
    pub name: String,
    pub kind: ArtifactKind,
    pub size: u64,
    pub modified_at: DateTime<Utc>,
    pub previewable: bool,
}

/// A workspace path that cannot leave the workspace: relative, no `..`, no empty parts.
fn clean_relative(path: &str) -> Result<PathBuf, ApiError> {
    let candidate = Path::new(path);
    if path.is_empty() || path.contains('\0') || candidate.is_absolute() {
        return Err(ApiError::bad_request("invalid file path"));
    }
    let mut out = PathBuf::new();
    for part in candidate.components() {
        match part {
            Component::Normal(p) => out.push(p),
            _ => return Err(ApiError::bad_request("invalid file path")),
        }
    }
    Ok(out)
}

/// The files under `root`, newest first. Hidden files and folders, tool folders and links are
/// left out, and the walk is bounded in depth and count.
#[must_use]
pub fn list_artifacts(root: &Path) -> Vec<ArtifactView> {
    let mut found = Vec::new();
    walk(root, root, 0, &mut found);
    found.sort_by(|a, b| b.modified_at.cmp(&a.modified_at).then(a.path.cmp(&b.path)));
    found.truncate(MAX_ENTRIES);
    found
}

fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<ArtifactView>) {
    if depth > MAX_DEPTH || out.len() >= MAX_ENTRIES * 2 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // `file_type` does not follow links, so a link out of the workspace is never listed.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if name.starts_with('.') || kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            if !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(root, &path, depth + 1, out);
            }
        } else if kind.is_file()
            && let Ok(meta) = entry.metadata()
            && let Ok(relative) = path.strip_prefix(root)
        {
            let artifact_kind = ArtifactKind::of(&name);
            out.push(ArtifactView {
                path: relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
                name,
                kind: artifact_kind,
                size: meta.len(),
                modified_at: meta.modified().map_or_else(|_| Utc::now(), DateTime::from),
                previewable: artifact_kind.is_text() || artifact_kind == ArtifactKind::Image,
            });
        }
    }
}

/// [`clean_relative`], and no hidden file or folder: those are as unreadable here as unlisted.
fn visible_relative(path: &str) -> Result<PathBuf, ApiError> {
    let relative = clean_relative(path)?;
    if relative
        .components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
    {
        return Err(ApiError::not_found("file not found"));
    }
    Ok(relative)
}

/// The real path of a listed file, refusing anything that resolves outside `root`.
fn resolve_file(root: &Path, path: &str) -> Result<PathBuf, ApiError> {
    let relative = visible_relative(path)?;
    let canonical_root =
        std::fs::canonicalize(root).map_err(|_| ApiError::not_found("file not found"))?;
    let canonical = std::fs::canonicalize(canonical_root.join(&relative))
        .map_err(|_| ApiError::not_found("file not found"))?;
    if !canonical.starts_with(&canonical_root) || !canonical.is_file() {
        return Err(ApiError::not_found("file not found"));
    }
    Ok(canonical)
}

#[derive(Debug, Deserialize)]
struct PathQuery {
    path: String,
}

#[derive(Serialize)]
struct PreviewView {
    path: String,
    text: String,
    truncated: bool,
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/bots/{id}/artifacts", get(list))
        .route("/v1/bots/{id}/artifacts/preview", get(preview))
        .route("/v1/bots/{id}/artifacts/file", get(download))
        .route("/v1/bots/{id}/artifacts/history", get(history))
}

/// What the guest reports about a workspace this machine cannot see, as the same list.
fn from_guest(files: Vec<crate::sandbox::GuestFile>) -> Vec<ArtifactView> {
    let mut found: Vec<ArtifactView> = files
        .into_iter()
        .filter(|f| visible_relative(&f.path).is_ok())
        .map(|f| {
            let name = f.path.rsplit('/').next().unwrap_or_default().to_string();
            let kind = ArtifactKind::of(&name);
            ArtifactView {
                path: f.path,
                name,
                kind,
                size: f.size,
                modified_at: f.modified_at,
                previewable: kind.is_text() || kind == ArtifactKind::Image,
            }
        })
        .collect();
    found.sort_by(|a, b| b.modified_at.cmp(&a.modified_at).then(a.path.cmp(&b.path)));
    found.truncate(MAX_ENTRIES);
    found
}

/// Reads a file only the guest can see.
async fn read_from_guest(
    manager: &crate::sandbox::SandboxManager,
    scope: &dyn uggla_store::OrgScope,
    bot_id: Uuid,
    path: &str,
) -> Result<Vec<u8>, ApiError> {
    visible_relative(path)?;
    manager
        .read_file(scope, bot_id, path)
        .await
        .map_err(crate::computer_api::computer_unavailable)
}

async fn require_bot(
    state: &ApiState,
    headers: &HeaderMap,
    bot_id: Uuid,
) -> Result<Box<dyn uggla_store::OrgScope>, ApiError> {
    let (_principal, scope) = authenticate(state, headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    Ok(scope)
}

async fn list(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<Json<Vec<ArtifactView>>, ApiError> {
    let scope = require_bot(&state, &headers, bot_id).await?;
    if let Some(manager) = crate::computer_api::guest_only_files(&gov) {
        let files = manager
            .list_files(&*scope, bot_id, SKIPPED_DIRS, MAX_DEPTH + 1)
            .await
            .map_err(crate::computer_api::computer_unavailable)?;
        return Ok(Json(from_guest(files)));
    }
    let root = crate::computer_api::host_workspace_dir(&gov, bot_id)?;
    let files = tokio::task::spawn_blocking(move || list_artifacts(&root))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(files))
}

async fn preview(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
    Query(q): Query<PathQuery>,
) -> Result<Json<PreviewView>, ApiError> {
    let scope = require_bot(&state, &headers, bot_id).await?;
    if !ArtifactKind::of(&q.path).is_text() {
        return Err(ApiError::bad_request("only text files have a text preview"));
    }
    let bytes = if let Some(manager) = crate::computer_api::guest_only_files(&gov) {
        read_from_guest(manager, &*scope, bot_id, &q.path).await?
    } else {
        let root = crate::computer_api::host_workspace_dir(&gov, bot_id)?;
        let file = resolve_file(&root, &q.path)?;
        tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            std::fs::File::open(file)?
                .take(MAX_PREVIEW_BYTES as u64 + 1)
                .read_to_end(&mut buf)?;
            Ok::<_, std::io::Error>(buf)
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|_| ApiError::not_found("file not found"))?
    };
    let truncated = bytes.len() > MAX_PREVIEW_BYTES;
    let shown = &bytes[..bytes.len().min(MAX_PREVIEW_BYTES)];
    Ok(Json(PreviewView {
        path: q.path,
        text: String::from_utf8_lossy(shown).into_owned(),
        truncated,
    }))
}

async fn download(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
    Query(q): Query<PathQuery>,
) -> Result<Response, ApiError> {
    let scope = require_bot(&state, &headers, bot_id).await?;
    let too_large = || {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the file is too large to download here",
        )
    };
    let bytes = if let Some(manager) = crate::computer_api::guest_only_files(&gov) {
        read_from_guest(manager, &*scope, bot_id, &q.path).await?
    } else {
        let root = crate::computer_api::host_workspace_dir(&gov, bot_id)?;
        let file = resolve_file(&root, &q.path)?;
        if std::fs::metadata(&file).map_or(0, |m| m.len()) > MAX_DOWNLOAD_BYTES {
            return Err(too_large());
        }
        tokio::fs::read(&file)
            .await
            .map_err(|_| ApiError::not_found("file not found"))?
    };
    if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
        return Err(too_large());
    }
    let name = q.path.rsplit('/').next().unwrap_or_default().to_string();
    let kind = ArtifactKind::of(&name);
    // Only plain characters go into the header, so a file name cannot add headers or quotes.
    let safe_name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(kind.content_type(&name)),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"{safe_name}\""))
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn history(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
    Query(q): Query<PathQuery>,
) -> Result<Json<Vec<crate::undo_journal::VersionInfo>>, ApiError> {
    require_bot(&state, &headers, bot_id).await?;
    let path = clean_relative(&q.path)?.to_string_lossy().into_owned();
    let versions = match gov.sandboxes.as_ref() {
        Some(manager) => manager.file_versions(bot_id, &path).await,
        None => Vec::new(),
    };
    Ok(Json(versions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_classified_by_name() {
        for (name, kind) in [
            ("Report.DOCX", ArtifactKind::Document),
            ("budget.xlsx", ArtifactKind::Spreadsheet),
            ("data.csv", ArtifactKind::Spreadsheet),
            ("deck.pptx", ArtifactKind::Presentation),
            ("a.pdf", ArtifactKind::Pdf),
            ("shot.png", ArtifactKind::Image),
            ("notes.md", ArtifactKind::Markdown),
            ("run.py", ArtifactKind::Code),
            ("x.zip", ArtifactKind::Archive),
            ("noextension", ArtifactKind::Other),
        ] {
            assert_eq!(ArtifactKind::of(name), kind, "{name}");
        }
    }

    #[test]
    fn downloads_never_carry_a_type_a_browser_would_render_as_a_page() {
        for name in ["a.html", "a.xml", "a.svg", "a.exe", "a.docx"] {
            let kind = ArtifactKind::of(name);
            assert_eq!(
                kind.content_type(name),
                "application/octet-stream",
                "{name}"
            );
        }
        assert_eq!(
            ArtifactKind::of("a.md").content_type("a.md"),
            "text/plain; charset=utf-8"
        );
    }

    #[test]
    fn paths_cannot_leave_the_workspace() {
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a/./b/../../../x",
            "a\0b",
        ] {
            assert!(clean_relative(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            clean_relative("reports/q3.docx").ok().unwrap(),
            PathBuf::from("reports/q3.docx")
        );
    }

    #[test]
    fn listing_skips_hidden_tool_and_linked_files_and_orders_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("reports")).unwrap();
        std::fs::create_dir_all(root.join(".chrome-profile")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::write(root.join("reports/q3.docx"), "d").unwrap();
        std::fs::write(root.join("notes.md"), "hello").unwrap();
        std::fs::write(root.join(".secret"), "s").unwrap();
        std::fs::write(root.join(".chrome-profile/Cookies"), "c").unwrap();
        std::fs::write(root.join("node_modules/x/index.js"), "j").unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "top secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("link.txt"))
            .unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(root.join("notes.md"))
            .unwrap()
            .set_modified(later)
            .unwrap();

        let files = list_artifacts(root);
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["notes.md", "reports/q3.docx"]);
        assert!(files[0].previewable && !files[1].previewable);
        assert_eq!(files[1].kind, ArtifactKind::Document);
    }

    #[test]
    fn a_file_is_resolved_only_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("ok.txt"), "x").unwrap();
        std::fs::write(root.join(".hidden"), "x").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("link.txt")).unwrap();
        assert!(resolve_file(&root, "ok.txt").is_ok());
        assert!(resolve_file(&root, "../outside.txt").is_err());
        assert!(resolve_file(&root, ".hidden").is_err());
        assert!(resolve_file(&root, "missing.txt").is_err());
        #[cfg(unix)]
        assert!(resolve_file(&root, "link.txt").is_err());
    }
}
