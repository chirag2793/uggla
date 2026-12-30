//! What a bot's recent file writes replaced, kept on disk so **Undo** still works after a
//! restart (spec 017 FR-001).
//!
//! The journal lives beside the bot workspaces, never inside one, so a bot cannot read or
//! forge an entry. Its folders are owner-only. Each entry is one file: a JSON header line with
//! the path and whether the file existed, then the previous bytes. File names start with a
//! time stamp, so the oldest entries are the first in name order and are the ones dropped.

use std::path::{Path, PathBuf};

use tokio::sync::Mutex;
use uuid::Uuid;

/// What a file held before a write replaced it. `previous` is `None` when the write created it.
#[derive(Debug, PartialEq, Eq)]
pub struct UndoEntry {
    pub id: Uuid,
    pub path: String,
    pub previous: Option<Vec<u8>>,
}

/// One earlier version of a file. `existed` is false when the write created the file, so
/// restoring it removes the file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VersionInfo {
    pub id: Uuid,
    pub saved_at: chrono::DateTime<chrono::Utc>,
    pub existed: bool,
    pub size: usize,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Header {
    path: String,
    existed: bool,
}

const SUFFIX: &str = ".undo";

pub struct UndoJournal {
    root: PathBuf,
    keep: usize,
    /// One writer at a time, so pruning never races a new entry.
    lock: Mutex<()>,
}

impl UndoJournal {
    #[must_use]
    pub fn new(root: PathBuf, keep: usize) -> Self {
        Self {
            root,
            keep: keep.max(1),
            lock: Mutex::new(()),
        }
    }

    fn bot_dir(&self, bot_id: Uuid) -> PathBuf {
        self.root.join(bot_id.to_string())
    }

    /// Keeps what a write replaced and returns the id that undoes it. Older entries past the
    /// limit are removed. A failure to write the journal is logged and the write still
    /// happens; it just cannot be undone.
    pub async fn remember(&self, bot_id: Uuid, path: &str, previous: Option<Vec<u8>>) -> Uuid {
        let id = Uuid::new_v4();
        let _guard = self.lock.lock().await;
        if let Err(err) = self
            .write_entry(bot_id, id, path, previous.as_deref())
            .await
        {
            tracing::warn!(%bot_id, %err, "could not keep an undo for a file write");
            return id;
        }
        self.prune(bot_id).await;
        id
    }

    async fn write_entry(
        &self,
        bot_id: Uuid,
        id: Uuid,
        path: &str,
        previous: Option<&[u8]>,
    ) -> std::io::Result<()> {
        let dir = self.bot_dir(bot_id);
        for d in [&self.root, &dir] {
            tokio::fs::create_dir_all(d).await?;
            restrict(d);
        }
        let header = serde_json::to_vec(&Header {
            path: path.to_string(),
            existed: previous.is_some(),
        })
        .map_err(std::io::Error::other)?;
        let mut body = Vec::with_capacity(header.len() + 1 + previous.map_or(0, <[u8]>::len));
        body.extend_from_slice(&header);
        body.push(b'\n');
        body.extend_from_slice(previous.unwrap_or_default());
        let stamp = chrono::Utc::now()
            .timestamp_nanos_opt()
            .unwrap_or_default()
            .max(0);
        let name = format!("{stamp:020}-{id}{SUFFIX}");
        let tmp = dir.join(format!(".{id}.tmp"));
        tokio::fs::write(&tmp, &body).await?;
        restrict(&tmp);
        tokio::fs::rename(&tmp, dir.join(name)).await
    }

    /// Entry file names for one bot, oldest first.
    async fn names(&self, bot_id: Uuid) -> Vec<String> {
        let mut names = Vec::new();
        let Ok(mut rd) = tokio::fs::read_dir(self.bot_dir(bot_id)).await else {
            return names;
        };
        while let Ok(Some(e)) = rd.next_entry().await {
            if let Some(n) = e.file_name().to_str()
                && n.ends_with(SUFFIX)
                && !n.starts_with('.')
            {
                names.push(n.to_string());
            }
        }
        names.sort();
        names
    }

    async fn prune(&self, bot_id: Uuid) {
        let names = self.names(bot_id).await;
        let extra = names.len().saturating_sub(self.keep);
        for n in &names[..extra] {
            let _ = tokio::fs::remove_file(self.bot_dir(bot_id).join(n)).await;
        }
    }

    /// How many writes of this bot can be undone.
    #[cfg(test)]
    pub async fn len(&self, bot_id: Uuid) -> usize {
        self.names(bot_id).await.len()
    }

    /// The kept versions of one file, newest first: what each write replaced. Reads headers and
    /// sizes only; nothing is removed.
    pub async fn history(&self, bot_id: Uuid, path: &str) -> Vec<VersionInfo> {
        let mut out = Vec::new();
        for name in self.names(bot_id).await.into_iter().rev() {
            let Ok(bytes) = tokio::fs::read(self.bot_dir(bot_id).join(&name)).await else {
                continue;
            };
            let Some(split) = bytes.iter().position(|b| *b == b'\n') else {
                continue;
            };
            let Ok(header) = serde_json::from_slice::<Header>(&bytes[..split]) else {
                continue;
            };
            let id = name
                .strip_suffix(SUFFIX)
                .and_then(|n| n.split_once('-'))
                .and_then(|(_, id)| Uuid::parse_str(id).ok());
            let saved_at = name
                .split_once('-')
                .and_then(|(stamp, _)| stamp.parse::<i64>().ok())
                .map(chrono::DateTime::from_timestamp_nanos);
            if header.path == path
                && let (Some(id), Some(saved_at)) = (id, saved_at)
            {
                out.push(VersionInfo {
                    id,
                    saved_at,
                    existed: header.existed,
                    size: bytes.len() - split - 1,
                });
            }
        }
        out
    }

    /// Removes and returns the entry, so each undo works once. `None` when it is not this
    /// bot's, was dropped as too old, or was already used.
    pub async fn take(&self, bot_id: Uuid, undo_id: Uuid) -> Option<UndoEntry> {
        let _guard = self.lock.lock().await;
        let wanted = format!("-{undo_id}{SUFFIX}");
        let name = self
            .names(bot_id)
            .await
            .into_iter()
            .find(|n| n.ends_with(&wanted))?;
        let file = self.bot_dir(bot_id).join(name);
        let bytes = tokio::fs::read(&file).await.ok()?;
        tokio::fs::remove_file(&file).await.ok()?;
        let split = bytes.iter().position(|b| *b == b'\n')?;
        let header: Header = serde_json::from_slice(&bytes[..split]).ok()?;
        Some(UndoEntry {
            id: undo_id,
            path: header.path,
            previous: header.existed.then(|| bytes[split + 1..].to_vec()),
        })
    }
}

fn restrict(path: &Path) {
    if let Err(err) = uggla_core::private_fs::restrict_to_owner(path) {
        tracing::warn!(path = %path.display(), %err, "could not make an undo file owner-only");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal(keep: usize) -> (tempfile::TempDir, UndoJournal) {
        let dir = tempfile::tempdir().unwrap();
        let j = UndoJournal::new(dir.path().join(".undo"), keep);
        (dir, j)
    }

    #[tokio::test]
    async fn history_lists_one_files_versions_newest_first_without_consuming_them() {
        let (_d, j) = journal(20);
        let bot = Uuid::new_v4();
        let first = j.remember(bot, "a.md", None).await;
        let other = j.remember(bot, "b.md", Some(b"b".to_vec())).await;
        let second = j.remember(bot, "a.md", Some(b"v1".to_vec())).await;
        let history = j.history(bot, "a.md").await;
        assert_eq!(
            history.iter().map(|v| v.id).collect::<Vec<_>>(),
            [second, first]
        );
        assert_eq!((history[0].existed, history[0].size), (true, 2));
        assert!(!history[1].existed);
        assert!(history[0].saved_at >= history[1].saved_at);
        assert!(j.history(bot, "c.md").await.is_empty());
        assert!(
            j.take(bot, other).await.is_some(),
            "listing consumed nothing else"
        );
        assert_eq!(j.history(bot, "a.md").await.len(), 2);
    }

    #[tokio::test]
    async fn an_entry_comes_back_once_with_what_the_file_held() {
        let (_d, j) = journal(20);
        let bot = Uuid::new_v4();
        let changed = j
            .remember(bot, "/workspace/a.txt", Some(b"old\nlines".to_vec()))
            .await;
        let created = j.remember(bot, "/workspace/new.txt", None).await;
        let e = j.take(bot, changed).await.unwrap();
        assert_eq!(e.path, "/workspace/a.txt");
        assert_eq!(e.previous.as_deref(), Some(&b"old\nlines"[..]));
        assert_eq!(j.take(bot, changed).await, None, "each undo works once");
        assert_eq!(j.take(bot, created).await.unwrap().previous, None);
    }

    #[tokio::test]
    async fn it_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let bot = Uuid::new_v4();
        let id = UndoJournal::new(dir.path().join(".undo"), 20)
            .remember(bot, "/workspace/a", Some(b"x".to_vec()))
            .await;
        let again = UndoJournal::new(dir.path().join(".undo"), 20);
        assert_eq!(
            again.take(bot, id).await.unwrap().previous,
            Some(b"x".to_vec())
        );
    }

    #[tokio::test]
    async fn only_the_most_recent_writes_are_kept() {
        let (_d, j) = journal(3);
        let bot = Uuid::new_v4();
        let mut ids = Vec::new();
        for n in 0..5 {
            ids.push(j.remember(bot, &format!("/workspace/f{n}"), None).await);
        }
        assert_eq!(j.len(bot).await, 3);
        assert_eq!(j.take(bot, ids[0]).await, None);
        assert!(j.take(bot, ids[4]).await.is_some());
    }

    #[tokio::test]
    async fn an_undo_belongs_to_one_bot() {
        let (_d, j) = journal(20);
        let (owner, other) = (Uuid::new_v4(), Uuid::new_v4());
        let id = j.remember(owner, "/workspace/a", None).await;
        assert_eq!(j.take(other, id).await, None);
        assert_eq!(j.len(owner).await, 1);
    }
}
