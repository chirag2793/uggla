//! Folders on the person's own computer that they chose to share with a bot (spec 011 US3).
//!
//! The person turns the surface on, then grants a bot one folder at a time, read-only or
//! read-write. The bot reaches those folders, and nothing else, through four tools. Every call
//! goes through the run's approvals (see [`require_asking`] and [`classify`]): reading and
//! creating can be allowed for good, overwriting and deleting are approved one at a time
//! (`tool_registry::allowed_scopes`). Revoking a folder stops a read or write already under way.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use rand::RngCore;
use serde_json::{Value, json};
use uggla_approvals::policy::{PolicyDecision, PolicyEffect, RiskClass};
use uggla_core::OrgId;
use uggla_core::policy::{EnterprisePolicyLock, Surface};
use uggla_llm::{ToolCall, ToolDefinition};
use uggla_localpc::{
    ApprovalDecision, ConsentAction, ConsentVerifier, GrantMode, LocalPcEngine, LocalPcError,
    LocalPcOpRequest, RootGrant, hmac_path, resolve_confined_path,
};
use uggla_store::{LocalPcGrantMode, LocalPcGrantRecord, OrgScope};
use uuid::Uuid;

use crate::agent_loop::{ToolExecutor, ToolOutput};
use uggla_agent_types::error::AgentError;

pub const LIST_TOOL: &str = "local_files_list";
pub const READ_TOOL: &str = "local_files_read";
pub const WRITE_TOOL: &str = "local_files_write";
pub const DELETE_TOOL: &str = "local_files_delete";
/// Copies a file from a shared folder into the bot's own workspace.
pub const IMPORT_TOOL: &str = "local_files_import";
/// Copies a file from the bot's workspace into a shared folder, with the same approval, preview
/// and undo as writing it there.
pub const EXPORT_TOOL: &str = "local_files_export";

/// The most of one file the bot reads at a time.
const MAX_READ_BYTES: usize = 256 * 1024;
/// The largest file the bot writes in one call.
const MAX_WRITE_BYTES: usize = 4 * 1024 * 1024;
/// Entries listed from one folder; the rest are counted.
const MAX_LIST_ENTRIES: usize = 500;

#[must_use]
pub fn is_local_files_tool(name: &str) -> bool {
    crate::tool_registry::find(name)
        .is_some_and(|t| t.judged == crate::tool_registry::Judged::ByFolder)
}

/// The run's approval check already asked the person, or found their standing rule, before the
/// tool runs; the engine's own consent hook only records that.
struct ApprovedByRunPolicy;

#[async_trait]
impl ConsentVerifier for ApprovedByRunPolicy {
    async fn request_approval(&self, _action: &ConsentAction) -> Result<ApprovalDecision, String> {
        Ok(ApprovalDecision::ApprovedOnce)
    }
}

/// One engine for the server, so a revoke reaches every call in flight.
pub struct LocalFiles {
    engine: LocalPcEngine,
    audit_key: [u8; 32],
    /// What a write or delete would do, by approval request hash, for the person to read before
    /// they approve. Memory only: it holds the text of their files, which is never stored.
    previews: std::sync::Mutex<std::collections::VecDeque<([u8; 32], String)>>,
    /// What each overwrite or delete replaced, so it can be put back. None when no private
    /// folder could be made for it: writes still happen, they just cannot be undone.
    undo: Option<uggla_computer::undo_journal::UndoJournal>,
    /// Where the bots' workspaces are on this machine, to read a file a bot wants to export.
    /// None until the server says, so nothing is read from a shared, guessable folder.
    workspaces: std::sync::Mutex<Option<std::path::PathBuf>>,
}

/// Previews kept at once, and the largest file whose old content is kept for undoing.
const MAX_PREVIEWS: usize = 64;
const MAX_UNDO_BYTES: u64 = 1 << 20;
/// Lines shown when a preview is of a file that does not exist yet.
const NEW_FILE_PREVIEW_LINES: usize = 40;

impl Default for LocalFiles {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalFiles {
    /// With undo entries kept in a new private folder of this process's own (made with a
    /// unique name and owner-only access), which does not survive a restart. The server uses
    /// [`Self::with_undo_dir`] so an undo survives one.
    #[must_use]
    pub fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("uggla-local-undo-")
            .tempdir()
            .map(tempfile::TempDir::keep);
        match dir {
            Ok(dir) => Self::with_undo_dir(dir),
            Err(err) => {
                tracing::warn!(%err, "no folder for undoing changes to local files");
                Self::build(None)
            }
        }
    }

    #[must_use]
    pub fn with_undo_dir(dir: std::path::PathBuf) -> Self {
        Self::build(Some(uggla_computer::undo_journal::UndoJournal::new(
            dir, 20,
        )))
    }

    fn build(undo: Option<uggla_computer::undo_journal::UndoJournal>) -> Self {
        // Paths are never written to the audit log, only their keyed digests. A key made fresh
        // at start keeps even those from being matched across restarts.
        let mut audit_key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut audit_key);
        Self {
            engine: LocalPcEngine::new(
                audit_key,
                EnterprisePolicyLock::default(),
                uggla_core::policy::LocalSurfaceSettings::default(),
                Arc::new(ApprovedByRunPolicy),
            ),
            audit_key,
            previews: std::sync::Mutex::new(std::collections::VecDeque::new()),
            undo,
            workspaces: std::sync::Mutex::new(None),
        }
    }

    /// Tells it where the bots' workspaces live (one folder per bot id).
    pub fn set_workspaces_root(&self, root: std::path::PathBuf) {
        *self
            .workspaces
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(root);
    }

    /// A file in a bot's workspace on this machine, if `rel` stays inside it.
    fn workspace_file(&self, bot_id: Uuid, rel: &str) -> Option<std::path::PathBuf> {
        let rel = clean_workspace_path(rel).ok()?;
        let root = self
            .workspaces
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()?
            .join(bot_id.to_string());
        let root = std::fs::canonicalize(root).ok()?;
        let file = std::fs::canonicalize(root.join(rel)).ok()?;
        (file.starts_with(&root) && file.is_file()).then_some(file)
    }

    /// Works out what a write or delete would do and keeps it for the approval to show. Anything
    /// that cannot be worked out is left out: a missing preview never blocks the approval.
    pub async fn remember_preview(
        &self,
        scope: &dyn OrgScope,
        bot_id: Uuid,
        tool: &str,
        args_json: &str,
        request_hash: [u8; 32],
    ) {
        if !matches!(tool, WRITE_TOOL | DELETE_TOOL | EXPORT_TOOL) {
            return;
        }
        let args = serde_json::from_str::<Value>(args_json).unwrap_or(Value::Null);
        let Ok(grants) = active_grants(scope, bot_id).await else {
            return;
        };
        let Ok(grant) = pick_grant(&grants, str_arg(&args, "folder")) else {
            return;
        };
        let rel = rel_path_in_root(&args, &grant.canonical_root);
        let Ok(path) = resolve_confined_path(Path::new(&grant.canonical_root), &rel, false) else {
            return;
        };
        let new_content = match tool {
            WRITE_TOOL => Some(str_arg(&args, "content").unwrap_or_default().to_string()),
            EXPORT_TOOL => {
                let Some(file) = str_arg(&args, "workspace_path")
                    .and_then(|from| self.workspace_file(bot_id, from))
                else {
                    return;
                };
                let Some(text) = std::fs::read(file)
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                else {
                    return;
                };
                Some(text)
            }
            _ => None,
        };
        let text = describe_change(&rel, &path, new_content.as_deref());
        let mut previews = self
            .previews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        previews.retain(|(hash, _)| *hash != request_hash);
        previews.push_back((request_hash, text));
        while previews.len() > MAX_PREVIEWS {
            previews.pop_front();
        }
    }

    /// The preview kept for an approval, if any.
    #[must_use]
    pub fn preview(&self, request_hash: &[u8; 32]) -> Option<String> {
        self.previews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(hash, _)| hash == request_hash)
            .map(|(_, text)| text.clone())
    }

    /// Puts back what an overwrite or delete replaced, or removes a file the bot created. Needs
    /// the folder to still be shared with write access, and the surface to still be on.
    pub async fn restore(
        &self,
        scope: &dyn OrgScope,
        bot_id: Uuid,
        undo_id: Uuid,
        lock: EnterprisePolicyLock,
    ) -> Result<(), String> {
        let enabled = surface_enabled(scope, &lock)
            .await
            .map_err(|e| e.to_string())?;
        self.engine.sync(lock, enabled).await;
        let undo = self.undo.as_ref().ok_or("nothing to undo")?;
        let entry = undo.take(bot_id, undo_id).await.ok_or("nothing to undo")?;
        let result = self.apply_restore(scope, bot_id, &entry).await;
        if result.is_err() {
            // A failed attempt must not use up the person's one chance.
            undo.remember(bot_id, &entry.path, entry.previous.clone())
                .await;
        }
        result
    }

    async fn apply_restore(
        &self,
        scope: &dyn OrgScope,
        bot_id: Uuid,
        entry: &uggla_computer::undo_journal::UndoEntry,
    ) -> Result<(), String> {
        let (grant_id, rel) = entry
            .path
            .split_once('/')
            .and_then(|(id, rel)| Uuid::parse_str(id).ok().map(|id| (id, rel.to_string())))
            .ok_or("that undo is not for a shared folder")?;
        let grants = active_grants(scope, bot_id)
            .await
            .map_err(|e| e.to_string())?;
        let grant = grants
            .iter()
            .find(|g| g.id == grant_id)
            .ok_or("the folder is no longer shared")?;
        if grant.mode != LocalPcGrantMode::ReadWrite {
            return Err("the folder is shared read-only".into());
        }
        let root = RootGrant::new(
            grant.id,
            bot_id,
            &grant.canonical_root,
            GrantMode::ReadWrite,
        )
        .map_err(|e| format!("the folder is not available: {e}"))?;
        self.engine.ensure_grant(root).await.map_err(explain)?;
        let request = match &entry.previous {
            Some(bytes) => LocalPcOpRequest::WriteFile {
                rel_path: rel,
                bytes: bytes.clone(),
                requested_scope: None,
            },
            None => LocalPcOpRequest::DeleteFile {
                rel_path: rel,
                requested_scope: None,
            },
        };
        self.engine
            .execute(grant.id, request)
            .await
            .map(|_| ())
            .map_err(explain)
    }

    /// The digest that stands in for a path in the audit log.
    #[must_use]
    pub fn audit_digest(&self, path: &str) -> String {
        hex::encode(hmac_path(&self.audit_key, path))
    }

    /// Stops a folder's access now, including a read or write under way.
    pub async fn revoke(&self, grant_id: Uuid) {
        self.engine.revoke_grant(grant_id).await;
    }

    pub async fn sync(&self, lock: EnterprisePolicyLock, enabled: bool) {
        self.engine.sync(lock, enabled).await;
    }
}

/// A path inside a bot's workspace: relative, no `..`, nothing hidden.
fn clean_workspace_path(path: &str) -> Result<std::path::PathBuf, String> {
    let mut out = std::path::PathBuf::new();
    for part in Path::new(path.trim()).components() {
        match part {
            std::path::Component::Normal(p) if !p.to_string_lossy().starts_with('.') => {
                out.push(p);
            }
            _ => return Err("`workspace_path` must be a plain path inside your workspace".into()),
        }
    }
    if out.as_os_str().is_empty() {
        return Err("give the `workspace_path`".into());
    }
    Ok(out)
}

/// A short account of what a write or delete would do to the file at `path`.
fn describe_change(rel: &str, path: &Path, new_content: Option<&str>) -> String {
    let existing = std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len());
    match (existing, new_content) {
        (None, None) => format!("{rel} does not exist."),
        (None, Some(new)) => {
            let shown: Vec<String> = new
                .lines()
                .take(NEW_FILE_PREVIEW_LINES)
                .map(|l| format!("+{l}"))
                .collect();
            let more = new.lines().count().saturating_sub(NEW_FILE_PREVIEW_LINES);
            let tail = if more > 0 {
                format!("\n… {more} more lines")
            } else {
                String::new()
            };
            format!(
                "Creates {rel} ({} bytes):\n{}{tail}",
                new.len(),
                shown.join("\n")
            )
        }
        (Some(size), None) => {
            format!("Deletes {rel} ({size} bytes). It can be restored afterwards.")
        }
        (Some(size), Some(new)) => {
            if size > MAX_READ_BYTES as u64 {
                return format!(
                    "Replaces {rel} ({size} bytes, too large to compare) with {} bytes.",
                    new.len()
                );
            }
            match std::fs::read(path)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
            {
                Some(old) => format!(
                    "Changes {rel}:\n{}",
                    crate::text_diff::preview_change(&old, new)
                ),
                None => format!(
                    "Replaces {rel}, which is not plain text ({size} bytes), with {} bytes.",
                    new.len()
                ),
            }
        }
    }
}

/// What a write or delete is about to replace, kept so it can be undone. `Some(None)` means the
/// file does not exist yet; `None` means it cannot be kept (too large or unreadable), so the
/// change goes ahead without an undo rather than pretending the file was new.
fn previous_content(path: &Path) -> Option<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(None),
        Ok(meta) if meta.is_file() && meta.len() <= MAX_UNDO_BYTES => {
            std::fs::read(path).ok().map(Some)
        }
        _ => None,
    }
}

/// Whether the person has turned the surface on and policy allows it. The stored setting is the
/// one that counts, so it holds across restarts.
pub async fn surface_enabled(
    scope: &dyn OrgScope,
    lock: &EnterprisePolicyLock,
) -> Result<bool, AgentError> {
    if lock.disable_local_pc {
        return Ok(false);
    }
    Ok(scope
        .extra_surfaces()
        .get_surface_enablement(
            Uuid::nil(),
            Surface::LocalPc.as_db_str().unwrap_or("local_pc"),
        )
        .await?
        .is_some_and(|rec| rec.enabled && !rec.locked_by_policy))
}

/// The folders a bot may use now.
pub async fn active_grants(
    scope: &dyn OrgScope,
    bot_id: Uuid,
) -> Result<Vec<LocalPcGrantRecord>, AgentError> {
    Ok(scope
        .extra_surfaces()
        .list_local_pc_grants(bot_id)
        .await?
        .into_iter()
        .filter(|g| g.revoked_at.is_none())
        .collect())
}

/// Refuses folders that amount to the whole disk or the whole home folder.
pub fn too_broad(canonical: &Path) -> bool {
    if canonical.parent().is_none() {
        return true;
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .and_then(|h| std::fs::canonicalize(h).ok());
    home.is_some_and(|h| h == canonical)
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// The grant a call names: by its full path, or by the folder's own name when that is unique.
fn pick_grant<'a>(
    grants: &'a [LocalPcGrantRecord],
    folder: Option<&str>,
) -> Result<&'a LocalPcGrantRecord, String> {
    match folder.map(str::trim).filter(|f| !f.is_empty()) {
        None if grants.len() == 1 => Ok(&grants[0]),
        None => Err("Say which `folder` to use; you have more than one.".into()),
        Some(wanted) => {
            let wanted = wanted.trim_end_matches(['/', '\\']);
            if let Some(g) = grants.iter().find(|g| g.canonical_root == wanted) {
                return Ok(g);
            }
            let by_name: Vec<_> = grants
                .iter()
                .filter(|g| {
                    Path::new(&g.canonical_root)
                        .file_name()
                        .and_then(|n| n.to_str())
                        == Some(wanted)
                })
                .collect();
            match by_name.as_slice() {
                [one] => Ok(one),
                [] => Err(format!(
                    "`{wanted}` is not one of the folders you were given."
                )),
                _ => Err(format!(
                    "More than one folder is called `{wanted}`; give its full path."
                )),
            }
        }
    }
}

fn rel_path_in_root(args: &Value, canonical_root: &str) -> String {
    let mut raw = str_arg(args, "path").unwrap_or("").trim();
    let root = canonical_root.trim_end_matches('/');
    if !root.is_empty() && raw.trim_end_matches('/') == root {
        return String::new();
    }
    if !root.is_empty()
        && let Some(after) = raw.strip_prefix(root)
        && let Some(rest) = after.strip_prefix('/')
    {
        raw = rest;
    }
    while let Some(rest) = raw.strip_prefix("./") {
        raw = rest;
    }
    if raw.is_empty() || raw == "." {
        return String::new();
    }
    if raw.ends_with('/') {
        // Only trim trailing slashes when the path is otherwise relative, so "/" is never
        // turned into the root directory.
        let trimmed = raw.trim_end_matches('/');
        if !trimmed.is_empty() {
            raw = trimmed;
        }
    }
    raw.into()
}

/// The risk of a call, for the approval rules. Creating a file is a write; replacing one that
/// exists, or deleting, cannot be undone and is held to the strictest rule.
pub async fn classify(scope: &dyn OrgScope, bot_id: Uuid, tool: &str, args: &Value) -> RiskClass {
    match tool {
        LIST_TOOL | READ_TOOL | IMPORT_TOOL => RiskClass::Read,
        DELETE_TOOL => RiskClass::Irreversible,
        WRITE_TOOL | EXPORT_TOOL => {
            let Ok(grants) = active_grants(scope, bot_id).await else {
                return RiskClass::Irreversible;
            };
            let Ok(grant) = pick_grant(&grants, str_arg(args, "folder")) else {
                // The tool reports the mistake; nothing is written.
                return RiskClass::ExternalWrite;
            };
            let exists = resolve_confined_path(
                Path::new(&grant.canonical_root),
                &rel_path_in_root(args, &grant.canonical_root),
                false,
            )
            .map(|p| std::fs::symlink_metadata(p).is_ok())
            // A path the engine will refuse is not a plain create either.
            .unwrap_or(true);
            if exists {
                RiskClass::Irreversible
            } else {
                RiskClass::ExternalWrite
            }
        }
        _ => RiskClass::Unknown,
    }
}

/// Every action on the person's files asks, unless they set a rule that allows it. Reads are
/// otherwise allowed by default everywhere, so they are turned back into a question here.
#[must_use]
pub fn require_asking(tool: &str, dec: PolicyDecision) -> PolicyDecision {
    if is_local_files_tool(tool)
        && dec.effect == PolicyEffect::Allow
        && dec.matched_rule_ids.is_empty()
    {
        return PolicyDecision {
            effect: PolicyEffect::Ask,
            reason: "actions on your own files ask first".into(),
            ..dec
        };
    }
    dec
}

/// Wraps a run's tools with the folder tools, when the bot has folders it may use.
pub struct LocalFilesTools {
    inner: Arc<dyn ToolExecutor>,
    files: Arc<LocalFiles>,
    store: Arc<dyn uggla_store::Store>,
    org_id: OrgId,
    bot_id: Uuid,
    lock: EnterprisePolicyLock,
    grants: Vec<LocalPcGrantRecord>,
}

impl LocalFilesTools {
    /// Leaves `inner` as it is when the surface is off or the bot has no folders.
    pub async fn wrap(
        inner: Arc<dyn ToolExecutor>,
        files: Arc<LocalFiles>,
        store: Arc<dyn uggla_store::Store>,
        org_id: OrgId,
        bot_id: Uuid,
        lock: EnterprisePolicyLock,
    ) -> Arc<dyn ToolExecutor> {
        let Ok(scope) = store.scope(org_id).await else {
            return inner;
        };
        let enabled = surface_enabled(&*scope, &lock).await.unwrap_or(false);
        files.sync(lock, enabled).await;
        if !enabled {
            return inner;
        }
        let grants = active_grants(&*scope, bot_id).await.unwrap_or_default();
        if grants.is_empty() {
            return inner;
        }
        Arc::new(Self {
            inner,
            files,
            store,
            org_id,
            bot_id,
            lock,
            grants,
        })
    }

    fn folder_list(&self) -> String {
        self.grants
            .iter()
            .map(|g| {
                format!(
                    "- {} ({})",
                    g.canonical_root,
                    match g.mode {
                        LocalPcGrantMode::Read => "read only",
                        LocalPcGrantMode::ReadWrite => "read and write",
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The text of the workspace file an export names: read from this machine when the workspace
    /// is here, else through the bot's own `read_file`.
    async fn workspace_text(&self, args: &Value, call: &ToolCall) -> Result<String, String> {
        let from = str_arg(args, "workspace_path").ok_or("Give the `workspace_path` to copy.")?;
        let rel = clean_workspace_path(from)?;
        if let Some(file) = self.files.workspace_file(self.bot_id, from) {
            let bytes = std::fs::read(file).map_err(|e| format!("Could not read {from}: {e}"))?;
            return String::from_utf8(bytes)
                .map_err(|_| format!("{from} is not plain text; only text files can be copied."));
        }
        let read = ToolCall {
            id: format!("{}-read", call.id),
            name: "read_file".into(),
            arguments_json: json!({ "path": rel.to_string_lossy() }).to_string(),
        };
        self.inner
            .execute(&read, &format!("export-read-{}", call.id))
            .await
            .map(|out| out.summary)
            .map_err(|e| format!("Could not read {from}: {e}"))
    }

    /// Copies one text file from a shared folder into the bot's workspace.
    async fn import(
        &self,
        grant: &LocalPcGrantRecord,
        rel: &str,
        args: &Value,
        call: &ToolCall,
    ) -> Result<String, String> {
        let bytes = match self
            .files
            .engine
            .execute(
                grant.id,
                LocalPcOpRequest::ReadFile {
                    rel_path: rel.to_string(),
                    max_bytes: MAX_WRITE_BYTES + 1,
                },
            )
            .await
            .map_err(explain)?
        {
            uggla_localpc::LocalPcOpResult::Bytes(b) => b,
            _ => return Err("That is not a file.".into()),
        };
        if bytes.len() > MAX_WRITE_BYTES {
            return Err(format!(
                "That is more than {} MiB; copy a smaller file.",
                MAX_WRITE_BYTES >> 20
            ));
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| "That is not plain text; only text files can be copied.".to_string())?;
        let dest = match str_arg(args, "workspace_path") {
            Some(given) => clean_workspace_path(given)?,
            None => clean_workspace_path(
                Path::new(rel)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("Name the `workspace_path` to copy to.")?,
            )?,
        };
        let dest = dest.to_string_lossy().into_owned();
        let write = ToolCall {
            id: format!("{}-write", call.id),
            name: "write_file".into(),
            arguments_json: json!({ "path": dest, "content": text }).to_string(),
        };
        self.inner
            .execute(&write, &format!("import-write-{}", call.id))
            .await
            .map_err(|e| format!("Could not save it in your workspace: {e}"))?;
        Ok(format!(
            "Copied {}/{rel} into your workspace as {dest} ({} bytes). Your copy is separate: \
             changes to it do not reach the original until you export it.",
            grant.canonical_root,
            text.len()
        ))
    }

    async fn run(&self, call: &ToolCall) -> Result<String, String> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let scope = self
            .store
            .scope(self.org_id)
            .await
            .map_err(|e| e.to_string())?;
        // Checked again at the moment of use: the person may have switched off or revoked since
        // the run began.
        let enabled = surface_enabled(&*scope, &self.lock)
            .await
            .map_err(|e| e.to_string())?;
        self.files.sync(self.lock, enabled).await;
        if !enabled {
            return Err("Your access to the person's folders has been switched off.".into());
        }
        let grants = active_grants(&*scope, self.bot_id)
            .await
            .map_err(|e| e.to_string())?;
        let grant = pick_grant(&grants, str_arg(&args, "folder"))?;
        let mode = match grant.mode {
            LocalPcGrantMode::Read => GrantMode::Read,
            LocalPcGrantMode::ReadWrite => GrantMode::ReadWrite,
        };
        let root = RootGrant::new(grant.id, self.bot_id, &grant.canonical_root, mode)
            .map_err(|e| format!("The folder is not available: {e}"))?;
        // The folder must still be the one that was granted, not something moved into its place.
        if root.canonical_root.to_string_lossy() != grant.canonical_root {
            return Err("The folder has moved since it was shared; ask for it again.".into());
        }
        self.files
            .engine
            .ensure_grant(root)
            .await
            .map_err(explain)?;
        let rel = rel_path_in_root(&args, &grant.canonical_root);
        if call.name == IMPORT_TOOL {
            return self.import(grant, &rel, &args, call).await;
        }
        let request = match call.name.as_str() {
            LIST_TOOL => LocalPcOpRequest::ListDir {
                rel_path: rel.clone(),
            },
            READ_TOOL => LocalPcOpRequest::ReadFile {
                rel_path: rel.clone(),
                max_bytes: MAX_READ_BYTES + 1,
            },
            WRITE_TOOL | EXPORT_TOOL => {
                let content = if call.name == EXPORT_TOOL {
                    self.workspace_text(&args, call).await?
                } else {
                    str_arg(&args, "content")
                        .ok_or("Give the file's `content`.")?
                        .to_string()
                };
                if content.len() > MAX_WRITE_BYTES {
                    return Err(format!(
                        "That is more than {} MiB; write it in parts.",
                        MAX_WRITE_BYTES >> 20
                    ));
                }
                LocalPcOpRequest::WriteFile {
                    rel_path: rel.clone(),
                    bytes: content.into_bytes(),
                    requested_scope: None,
                }
            }
            DELETE_TOOL => LocalPcOpRequest::DeleteFile {
                rel_path: rel.clone(),
                requested_scope: None,
            },
            other => return Err(format!("unknown tool `{other}`")),
        };
        let previous = matches!(call.name.as_str(), WRITE_TOOL | DELETE_TOOL | EXPORT_TOOL)
            .then(|| {
                resolve_confined_path(Path::new(&grant.canonical_root), &rel, false)
                    .ok()
                    .and_then(|p| previous_content(&p))
            })
            .flatten();
        let result = self
            .files
            .engine
            .execute(grant.id, request)
            .await
            .map_err(explain)?;
        let mut text = render(&grant.canonical_root, &rel, result);
        if let (Some(previous), Some(undo)) = (previous, self.files.undo.as_ref()) {
            let undo_id = undo
                .remember(self.bot_id, &format!("{}/{rel}", grant.id), previous)
                .await;
            text.push_str(&format!("\nundo_id: {undo_id}"));
        }
        Ok(text)
    }
}

/// What went wrong, in words the bot can act on. Never repeats a path outside the folder.
fn explain(err: LocalPcError) -> String {
    match err {
        LocalPcError::PolicyLocked => "Your organisation's policy does not allow this.".into(),
        LocalPcError::NotEnabled => "Access to the person's folders is switched off.".into(),
        LocalPcError::Revoked | LocalPcError::GrantNotFound(_) => {
            "The person stopped sharing this folder.".into()
        }
        LocalPcError::ReadOnlyGrant => "This folder is shared read-only.".into(),
        LocalPcError::ApprovalDenied(_) => "The person did not approve this.".into(),
        LocalPcError::PathEscape(_)
        | LocalPcError::SymlinkEscape(_)
        | LocalPcError::JunctionEscape(_) => {
            "That path leads outside the shared folder, so it is refused.".into()
        }
        LocalPcError::ToctouDetected => {
            "The file changed while it was being opened; try again.".into()
        }
        LocalPcError::InvalidRoot(_) => "The folder is not available.".into(),
        LocalPcError::Io(e) => format!("Could not do that: {e}"),
    }
}

fn render(root: &str, rel: &str, result: uggla_localpc::LocalPcOpResult) -> String {
    use uggla_localpc::LocalPcOpResult as R;
    let shown = if rel.is_empty() || rel == "." {
        root.to_string()
    } else {
        format!("{root}/{rel}")
    };
    match result {
        R::DirEntries(entries) => {
            if entries.is_empty() {
                return format!("{shown} is empty.");
            }
            let total = entries.len();
            let mut out: Vec<String> = entries
                .into_iter()
                .take(MAX_LIST_ENTRIES)
                .map(|e| {
                    if e.is_dir {
                        format!("{}/", e.name)
                    } else {
                        format!("{} ({} bytes)", e.name, e.size_bytes)
                    }
                })
                .collect();
            if total > MAX_LIST_ENTRIES {
                out.push(format!("… and {} more", total - MAX_LIST_ENTRIES));
            }
            format!("{shown}:\n{}", out.join("\n"))
        }
        R::Bytes(bytes) => {
            let cut = bytes.len() > MAX_READ_BYTES;
            let bytes = &bytes[..bytes.len().min(MAX_READ_BYTES)];
            if bytes.contains(&0) {
                return format!(
                    "{shown} is a binary file ({} bytes read); it is not shown.",
                    bytes.len()
                );
            }
            let text = String::from_utf8_lossy(bytes);
            if cut {
                format!("{text}\n[… cut at {} KiB]", MAX_READ_BYTES >> 10)
            } else {
                text.into_owned()
            }
        }
        R::Written(n) => format!("Wrote {n} bytes to {shown}."),
        R::Deleted => format!("Deleted {shown}."),
    }
}

#[async_trait]
impl ToolExecutor for LocalFilesTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        let folders = self.folder_list();
        let folder = json!({
            "type": "string",
            "description": "Which shared folder: its full path, or its name if unique. May be left out when there is only one."
        });
        let path =
            json!({ "type": "string", "description": "Path inside the folder, relative to it." });
        defs.push(ToolDefinition {
            name: LIST_TOOL.into(),
            description: format!(
                "List a folder on the person's own computer that they shared with you. These are \
                 their real files, not your workspace. Shared folders:\n{folders}"
            ),
            input_schema: json!({ "type": "object", "properties": { "folder": folder, "path": path }, "required": [] }),
        });
        defs.push(ToolDefinition {
            name: READ_TOOL.into(),
            description: format!(
                "Read a text file in a folder the person shared with you (up to {} KiB). Shared folders:\n{folders}",
                MAX_READ_BYTES >> 10
            ),
            input_schema: json!({ "type": "object", "properties": { "folder": folder, "path": path }, "required": ["path"] }),
        });
        let workspace_path = json!({
            "type": "string",
            "description": "Path inside your own workspace."
        });
        defs.push(ToolDefinition {
            name: IMPORT_TOOL.into(),
            description: format!(
                "Copy a text file from a folder the person shared into your own workspace, to \
                 work on it there without touching their copy. `workspace_path` defaults to the \
                 file's name. Shared folders:\n{folders}"
            ),
            input_schema: json!({
                "type": "object",
                "properties": { "folder": folder, "path": path, "workspace_path": workspace_path },
                "required": ["path"]
            }),
        });
        if self
            .grants
            .iter()
            .any(|g| g.mode == LocalPcGrantMode::ReadWrite)
        {
            defs.push(ToolDefinition {
                name: EXPORT_TOOL.into(),
                description: "Copy a text file from your own workspace into a folder the person \
                              shared for writing, for example a finished draft. They see what \
                              would change and approve it, and can undo it afterwards."
                    .into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "folder": folder, "path": path, "workspace_path": workspace_path },
                    "required": ["path", "workspace_path"]
                }),
            });
            defs.push(ToolDefinition {
                name: WRITE_TOOL.into(),
                description: "Create or replace a file in a folder the person shared with you for \
                              writing. They approve each write; replacing a file that exists is \
                              approved one file at a time, so prefer writing to your own \
                              workspace for drafts."
                    .into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "folder": folder, "path": path, "content": { "type": "string" } },
                    "required": ["path", "content"]
                }),
            });
            defs.push(ToolDefinition {
                name: DELETE_TOOL.into(),
                description: "Delete a file in a folder the person shared with you for writing. \
                              They approve every deletion."
                    .into(),
                input_schema: json!({ "type": "object", "properties": { "folder": folder, "path": path }, "required": ["path"] }),
            });
        }
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        matches!(tool_name, LIST_TOOL | READ_TOOL) || self.inner.is_idempotent(tool_name)
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        if !is_local_files_tool(&call.name) {
            return self.inner.execute(call, idempotency_key).await;
        }
        let (summary, ok) = match self.run(call).await {
            Ok(text) => (text, true),
            Err(why) => (why, false),
        };
        Ok(ToolOutput {
            summary,
            raw_json: json!({ "ok": ok }),
            idempotent: matches!(call.name.as_str(), LIST_TOOL | READ_TOOL),
            // The person's own files, in folders they chose; not content from the web.
            tainted: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uggla_core::SubjectId;

    fn grant(root: &str, mode: LocalPcGrantMode) -> LocalPcGrantRecord {
        LocalPcGrantRecord {
            id: Uuid::new_v4(),
            org_id: OrgId::from_uuid(Uuid::nil()),
            bot_id: Uuid::nil(),
            root_path: root.into(),
            canonical_root: root.into(),
            mode,
            granted_by: SubjectId::from_uuid(Uuid::nil()),
            revoked_at: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn workspace_paths_stay_inside_the_workspace() {
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            ".secret",
            "a/.hidden/b",
        ] {
            assert!(clean_workspace_path(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            clean_workspace_path(" work/report.txt ").unwrap(),
            std::path::PathBuf::from("work/report.txt")
        );
    }

    #[test]
    fn a_folder_is_named_by_path_or_unique_name() {
        let grants = vec![
            grant("/home/a/project", LocalPcGrantMode::Read),
            grant("/home/a/notes", LocalPcGrantMode::ReadWrite),
            grant("/work/notes", LocalPcGrantMode::Read),
        ];
        assert_eq!(
            pick_grant(&grants, Some("project")).unwrap().canonical_root,
            "/home/a/project"
        );
        assert_eq!(
            pick_grant(&grants, Some("/work/notes/"))
                .unwrap()
                .canonical_root,
            "/work/notes"
        );
        assert!(
            pick_grant(&grants, Some("notes"))
                .unwrap_err()
                .contains("More than one")
        );
        assert!(pick_grant(&grants, Some("/etc")).is_err());
        assert!(pick_grant(&grants, None).is_err());
        assert!(pick_grant(&grants[..1], None).is_ok());
    }

    #[test]
    fn reads_ask_unless_a_rule_allows_them() {
        let allow = |rules: Vec<Uuid>| PolicyDecision {
            effect: PolicyEffect::Allow,
            risk_class: RiskClass::Read,
            matched_rule_ids: rules,
            reason: String::new(),
        };
        assert_eq!(
            require_asking(READ_TOOL, allow(vec![])).effect,
            PolicyEffect::Ask
        );
        assert_eq!(
            require_asking(READ_TOOL, allow(vec![Uuid::new_v4()])).effect,
            PolicyEffect::Allow
        );
        assert_eq!(
            require_asking("read_file", allow(vec![])).effect,
            PolicyEffect::Allow
        );
    }

    #[test]
    fn the_whole_disk_or_home_folder_is_too_broad() {
        assert!(too_broad(Path::new("/")));
        if let Some(home) = std::env::var_os("HOME").and_then(|h| std::fs::canonicalize(h).ok()) {
            assert!(too_broad(&home));
            assert!(!too_broad(&home.join("project")));
        }
    }

    #[test]
    fn listings_and_reads_are_shown_plainly() {
        use uggla_localpc::{ConfinedDirEntry, LocalPcOpResult};
        let out = render(
            "/p",
            ".",
            LocalPcOpResult::DirEntries(vec![
                ConfinedDirEntry {
                    name: "src".into(),
                    is_dir: true,
                    size_bytes: 0,
                },
                ConfinedDirEntry {
                    name: "a.txt".into(),
                    is_dir: false,
                    size_bytes: 3,
                },
            ]),
        );
        assert_eq!(out, "/p:\nsrc/\na.txt (3 bytes)");
        assert!(render("/p", "x.bin", LocalPcOpResult::Bytes(vec![0, 1])).contains("binary"));
        let long = vec![b'a'; MAX_READ_BYTES + 1];
        assert!(render("/p", "big.txt", LocalPcOpResult::Bytes(long)).ends_with("KiB]"));
        assert_eq!(
            render("/p", "", LocalPcOpResult::DirEntries(vec![])),
            "/p is empty."
        );
    }

    struct NoInnerTools;

    #[async_trait]
    impl ToolExecutor for NoInnerTools {
        fn definitions(&self) -> Vec<ToolDefinition> {
            Vec::new()
        }
        fn is_idempotent(&self, _tool_name: &str) -> bool {
            true
        }
        async fn execute(&self, call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
            Err(AgentError::ToolFailed(format!("no tool `{}`", call.name)))
        }
    }

    async fn setup_local_files(root: &Path) -> (Arc<dyn ToolExecutor>, String, tempfile::TempDir) {
        use uggla_store::Store;
        let db_dir = tempfile::tempdir().unwrap();
        let sqlite = uggla_store_sqlite::SqliteStore::open(uggla_store_sqlite::SqliteStoreConfig {
            db_path: db_dir.path().join("test.sqlite"),
            key_source: uggla_store_sqlite::SqliteKeySource::RawKey(zeroize::Zeroizing::new(
                [0x31u8; 32],
            )),
            audit_kek: Some([0x32u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap();
        sqlite.migrate().await.unwrap();
        let org_id = OrgId::new();
        sqlite
            .ensure_org(org_id, uggla_core::OrgResidency::Eu)
            .await
            .unwrap();
        let store: Arc<dyn Store> = Arc::new(sqlite);
        let subject_id = SubjectId::new();
        let bot_id = Uuid::new_v4();
        let now = Utc::now();
        let scope = store.scope(org_id).await.unwrap();
        scope
            .bots()
            .upsert(uggla_store::BotRecord {
                id: bot_id,
                org_id,
                name: "Coder".into(),
                owner_subject: subject_id,
                config: json!({}),
                state: uggla_store::BotState::Active,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        scope
            .extra_surfaces()
            .upsert_surface_enablement(uggla_store::SurfaceEnablementRecord {
                org_id,
                bot_id: Uuid::nil(),
                surface: Surface::LocalPc.as_db_str().unwrap_or("local_pc").into(),
                enabled: true,
                locked_by_policy: false,
                enabled_by: Some(subject_id),
                enabled_at: Some(now),
            })
            .await
            .unwrap();
        let canonical = std::fs::canonicalize(root).unwrap();
        let canonical_str = canonical.to_string_lossy().into_owned();
        scope
            .extra_surfaces()
            .insert_local_pc_grant(LocalPcGrantRecord {
                id: Uuid::new_v4(),
                org_id,
                bot_id,
                root_path: canonical_str.clone(),
                canonical_root: canonical_str.clone(),
                mode: LocalPcGrantMode::ReadWrite,
                granted_by: subject_id,
                revoked_at: None,
                created_at: now,
            })
            .await
            .unwrap();
        let files = Arc::new(LocalFiles::new());
        let wrapped = LocalFilesTools::wrap(
            Arc::new(NoInnerTools),
            files,
            store,
            org_id,
            bot_id,
            EnterprisePolicyLock::default(),
        )
        .await;
        (wrapped, canonical_str, db_dir)
    }

    async fn call_list(tools: &dyn ToolExecutor, args: Value) -> ToolOutput {
        tools
            .execute(
                &ToolCall {
                    id: Uuid::new_v4().to_string(),
                    name: LIST_TOOL.into(),
                    arguments_json: args.to_string(),
                },
                "k",
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn listing_the_shared_root_works_and_escapes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("calc.py"), "print(42)").unwrap();
        let sub = dir.path().join("src");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("lib.rs"), "pub fn ok() {}").unwrap();
        std::fs::write(outside.path().join("secret.txt"), "nope").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link_out")).unwrap();

        let (tools, canonical_root, _db_dir) = setup_local_files(dir.path()).await;

        // Listing the root by "", ".", "./", omitted path, and the full canonical path all work.
        for args in [
            json!({ "path": "" }),
            json!({ "path": "." }),
            json!({ "path": "./" }),
            json!({}),
            json!({ "path": canonical_root }),
            json!({ "path": format!("{canonical_root}/") }),
        ] {
            let out = call_list(tools.as_ref(), args.clone()).await;
            assert_eq!(out.raw_json["ok"], true, "args={args}: {}", out.summary);
            assert!(
                out.summary.contains("calc.py"),
                "args={args}: {}",
                out.summary
            );
            assert!(out.summary.contains("src/"), "args={args}: {}", out.summary);
        }

        // Listing a subfolder works (relative, with trailing slash, and with full path).
        for path in [
            "src".to_string(),
            "src/".to_string(),
            format!("{canonical_root}/src"),
        ] {
            let out = call_list(tools.as_ref(), json!({ "path": path })).await;
            assert_eq!(out.raw_json["ok"], true, "path={path}: {}", out.summary);
            assert!(
                out.summary.contains("lib.rs"),
                "path={path}: {}",
                out.summary
            );
        }

        // Traversal and absolute paths outside the root are still refused.
        let refused = "That path leads outside the shared folder, so it is refused.";
        for bad in [
            "../x".to_string(),
            "src/../../x".to_string(),
            "/etc/passwd".to_string(),
            "~/.ssh".to_string(),
            "/".to_string(),
            format!("{canonical_root}-evil"),
            format!("{canonical_root}/../x"),
        ] {
            let out = call_list(tools.as_ref(), json!({ "path": bad })).await;
            assert_eq!(out.raw_json["ok"], false, "bad={bad}: {}", out.summary);
            assert_eq!(out.summary, refused, "bad={bad}");
        }

        // A symlink inside the root pointing outside is refused with the same message.
        #[cfg(unix)]
        {
            let out = call_list(tools.as_ref(), json!({ "path": "link_out" })).await;
            assert_eq!(out.raw_json["ok"], false, "{}", out.summary);
            assert_eq!(out.summary, refused);
        }
    }
}
