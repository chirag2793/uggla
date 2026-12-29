//! Which bot computers hold something a person signed in to.
//!
//! The bot's shell and its browser are the same user in one container, so a command can read the
//! browser's cookies or drive its window. That matters once somebody has signed in there, so from
//! then on a run that has read untrusted content must ask before it uses the shell or the desktop
//! (see `agent_loop::authorize`). It is kept as an empty file per bot, on the host, where the bot
//! can't reach it. When this can't be read, the answer is yes.

use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

pub struct SignIns {
    dir: PathBuf,
}

impl SignIns {
    /// `existing` lists the bots that already have a browser profile. It is used once, the first
    /// time this runs: nobody can say who signed in to those, so they count as signed in.
    pub fn open(workspaces: &Path, existing: impl FnOnce() -> Vec<Uuid>) -> Self {
        let this = Self {
            dir: workspaces.join(".signed-in"),
        };
        if !this.dir.is_dir()
            && let Err(err) = this.adopt(workspaces, &existing())
        {
            tracing::error!(%err, "cannot record which bot computers hold sign-ins; all of them count as holding some");
        }
        this
    }

    /// Fills a folder beside the final one first, so a crash half way starts over.
    fn adopt(&self, workspaces: &Path, bots: &[Uuid]) -> io::Result<()> {
        let part = workspaces.join(".signed-in.part");
        std::fs::create_dir_all(&part)?;
        for bot in bots {
            std::fs::write(part.join(bot.simple().to_string()), b"")?;
        }
        std::fs::rename(&part, &self.dir)
    }

    fn file(&self, bot_id: Uuid) -> PathBuf {
        self.dir.join(bot_id.simple().to_string())
    }

    #[must_use]
    pub fn holds(&self, bot_id: Uuid) -> bool {
        !self.dir.is_dir() || self.file(bot_id).try_exists().unwrap_or(true)
    }

    /// Called before the sign-in can happen, so a failure stops it.
    pub fn mark(&self, bot_id: Uuid) -> io::Result<()> {
        if self.holds(bot_id) {
            return Ok(());
        }
        std::fs::write(self.file(bot_id), b"")
    }

    /// The saved logins are gone.
    pub fn clear(&self, bot_id: Uuid) {
        if let Err(err) = std::fs::remove_file(self.file(bot_id))
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%bot_id, %err, "this bot's computer still counts as signed in");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_lasts_until_the_logins_are_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let s = SignIns::open(dir.path(), Vec::new);
        assert!(!s.holds(a));
        s.mark(a).unwrap();
        s.mark(a).unwrap();
        let again = SignIns::open(dir.path(), || vec![b]);
        assert!(again.holds(a));
        assert!(!again.holds(b), "older profiles are taken over once only");
        again.clear(a);
        assert!(!again.holds(a));
    }

    #[test]
    fn profiles_from_before_count_as_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let old = Uuid::new_v4();
        assert!(SignIns::open(dir.path(), || vec![old]).holds(old));
    }

    #[test]
    fn when_it_cannot_be_read_the_answer_is_yes() {
        let dir = tempfile::tempdir().unwrap();
        let s = SignIns::open(dir.path(), Vec::new);
        std::fs::remove_dir_all(dir.path().join(".signed-in")).unwrap();
        assert!(s.holds(Uuid::new_v4()));
    }
}
