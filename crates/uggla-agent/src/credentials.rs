//! The local edition's username and password.
//!
//! There is no default account. Until the owner creates one, the web app shows a first-run
//! screen, and creating the account needs the install token, so whoever can reach the server
//! cannot claim it first. The password is kept as an Argon2id hash in a file next to the
//! database, readable only by its owner.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

pub const MIN_PASSWORD_CHARS: usize = 10;
const MAX_FIELD_CHARS: usize = 256;
const MAX_USERNAME_CHARS: usize = 64;
/// A backstop across every client: after this many wrong passwords in a row, sign-in pauses for
/// everyone. Each client is limited much sooner by the web layer, so one visitor cannot lock
/// the owner out.
/// (Lower in tests, where each Argon2 check is slow.)
const MAX_FAILURES: u32 = if cfg!(test) { 8 } else { 50 };
const LOCKOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    username: String,
    /// Argon2id, in the standard `$argon2id$...` text form.
    password_hash: String,
    /// Only older installs wrote `true`: the never-changed `admin` / `admin` default. Such a
    /// file is read as "no account yet", so the default stops working.
    #[serde(default)]
    must_change: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CredentialError {
    /// Wrong name or password, or no account yet.
    Invalid,
    /// Too many wrong attempts; try again shortly.
    Locked,
    /// The new name or password is not acceptable; the text says why.
    Weak(&'static str),
    /// An account exists already, so it cannot be created again.
    AlreadySetUp,
    Storage,
}

struct Inner {
    record: Option<Record>,
    failures: u32,
    locked_until: Option<Instant>,
}

/// The one owner's sign-in, shared by the web routes.
pub struct CredentialStore {
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
}

fn hash(password: &str) -> Result<String, CredentialError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| CredentialError::Storage)
}

fn matches(stored: &str, password: &str) -> bool {
    PasswordHash::new(stored)
        .map(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
        .unwrap_or(false)
}

/// A hash nobody knows the password for, checked when there is no account, so that case takes
/// as long as a wrong password.
fn stand_in_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| {
        let mut bytes = [0u8; 32];
        argon2::password_hash::rand_core::RngCore::fill_bytes(&mut OsRng, &mut bytes);
        hash(&hex::encode(bytes)).unwrap_or_default()
    })
}

/// The rules for a chosen name and password. `previous` is the password being replaced.
fn check_choice(
    username: &str,
    password: &str,
    previous: Option<&str>,
) -> Result<(), CredentialError> {
    if username.is_empty() {
        return Err(CredentialError::Weak("Choose a username."));
    }
    if username.chars().count() > MAX_USERNAME_CHARS || username.chars().any(char::is_control) {
        return Err(CredentialError::Weak(
            "Choose a shorter name without special characters.",
        ));
    }
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(CredentialError::Weak("Use at least 10 characters."));
    }
    if password.chars().count() > MAX_FIELD_CHARS {
        return Err(CredentialError::Weak("That password is too long."));
    }
    if previous == Some(password) {
        return Err(CredentialError::Weak(
            "Choose a password you have not used before.",
        ));
    }
    let lowered = password.to_lowercase();
    if lowered == username.to_lowercase()
        || lowered.contains("admin") && lowered.len() < 14
        || lowered.contains("password") && lowered.len() < 16
    {
        return Err(CredentialError::Weak("That password is too easy to guess."));
    }
    Ok(())
}

impl CredentialStore {
    /// Reads the saved account, if there is one. `None` keeps everything in memory, for tests.
    pub fn open(path: Option<PathBuf>) -> Result<Arc<Self>, CredentialError> {
        let record = match path.as_deref().filter(|p| p.exists()) {
            Some(existing) => {
                let text =
                    std::fs::read_to_string(existing).map_err(|_| CredentialError::Storage)?;
                let record: Record =
                    serde_json::from_str(&text).map_err(|_| CredentialError::Storage)?;
                (!record.must_change).then_some(record)
            }
            None => None,
        };
        Ok(Arc::new(Self {
            path,
            inner: Mutex::new(Inner {
                record,
                failures: 0,
                locked_until: None,
            }),
        }))
    }

    /// False until the owner has created their account.
    pub async fn account_exists(&self) -> bool {
        self.inner.lock().await.record.is_some()
    }

    fn save(&self, record: &Record) -> Result<(), CredentialError> {
        if let Some(target) = &self.path {
            let text =
                serde_json::to_string_pretty(record).map_err(|_| CredentialError::Storage)?;
            uggla_core::private_fs::write(target, &text).map_err(|_| CredentialError::Storage)?;
        }
        Ok(())
    }

    /// Creates the owner's account. Only works while there is none.
    pub async fn create_owner(
        &self,
        username: &str,
        password: &str,
    ) -> Result<(), CredentialError> {
        let mut inner = self.inner.lock().await;
        if inner.record.is_some() {
            return Err(CredentialError::AlreadySetUp);
        }
        let username = username.trim();
        check_choice(username, password, None)?;
        let record = Record {
            username: username.to_string(),
            password_hash: hash(password)?,
            must_change: false,
        };
        self.save(&record)?;
        inner.record = Some(record);
        inner.failures = 0;
        Ok(())
    }

    /// Checks a name and password. Every failure looks the same, whether the name, the
    /// password or the whole account is missing.
    pub async fn verify(&self, username: &str, password: &str) -> Result<(), CredentialError> {
        let mut inner = self.inner.lock().await;
        if let Some(until) = inner.locked_until {
            if Instant::now() < until {
                return Err(CredentialError::Locked);
            }
            inner.locked_until = None;
            inner.failures = 0;
        }
        if username.chars().count() > MAX_FIELD_CHARS || password.chars().count() > MAX_FIELD_CHARS
        {
            return Err(CredentialError::Invalid);
        }
        // The hash is always checked, so a wrong name takes as long as a wrong password.
        let (stored, expected) = match &inner.record {
            Some(r) => (r.password_hash.as_str(), Some(r.username.as_str())),
            None => (stand_in_hash(), None),
        };
        let password_ok = matches(stored, password);
        let name_ok = expected.is_some_and(|name| {
            subtle::ConstantTimeEq::ct_eq(username.trim().as_bytes(), name.as_bytes()).into()
        });
        if !(password_ok && name_ok) {
            inner.failures += 1;
            if inner.failures >= MAX_FAILURES {
                inner.locked_until = Some(Instant::now() + LOCKOUT);
            }
            return Err(CredentialError::Invalid);
        }
        inner.failures = 0;
        Ok(())
    }

    /// Replaces the password (and optionally the name) after checking the current one.
    pub async fn change(
        &self,
        current_password: &str,
        new_username: Option<&str>,
        new_password: &str,
    ) -> Result<(), CredentialError> {
        let mut inner = self.inner.lock().await;
        let Some(current) = inner.record.as_ref() else {
            return Err(CredentialError::Invalid);
        };
        if !matches(&current.password_hash, current_password) {
            return Err(CredentialError::Invalid);
        }
        let username = new_username
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&current.username)
            .to_string();
        check_choice(&username, new_password, Some(current_password))?;
        let record = Record {
            username,
            password_hash: hash(new_password)?,
            must_change: false,
        };
        self.save(&record)?;
        inner.record = Some(record);
        inner.failures = 0;
        Ok(())
    }

    /// The owner's name, or empty when there is no account yet.
    pub async fn username(&self) -> String {
        self.inner
            .lock()
            .await
            .record
            .as_ref()
            .map(|r| r.username.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "a-long-new-password";

    #[tokio::test]
    async fn a_fresh_install_has_no_account_and_no_default_password() {
        let store = CredentialStore::open(None).unwrap();
        assert!(!store.account_exists().await);
        for (name, pass) in [("admin", "admin"), ("", ""), ("owner", GOOD)] {
            assert_eq!(
                store.verify(name, pass).await,
                Err(CredentialError::Invalid)
            );
        }
    }

    #[tokio::test]
    async fn the_owner_is_created_once_with_a_strong_password() {
        let store = CredentialStore::open(None).unwrap();
        for weak in ["short", "admin"] {
            assert!(matches!(
                store.create_owner("chirag", weak).await,
                Err(CredentialError::Weak(_))
            ));
        }
        assert!(matches!(
            store.create_owner("  ", GOOD).await,
            Err(CredentialError::Weak(_))
        ));
        assert!(!store.account_exists().await);
        store.create_owner(" chirag ", GOOD).await.unwrap();
        assert!(store.account_exists().await);
        assert_eq!(store.verify("chirag", GOOD).await, Ok(()));
        assert_eq!(
            store
                .create_owner("someone-else", "another-long-password")
                .await,
            Err(CredentialError::AlreadySetUp)
        );
        assert_eq!(store.username().await, "chirag");
    }

    #[tokio::test]
    async fn the_password_can_be_changed_with_the_current_one() {
        let store = CredentialStore::open(None).unwrap();
        store.create_owner("chirag", GOOD).await.unwrap();
        assert_eq!(
            store.change("wrong", None, "another-long-password").await,
            Err(CredentialError::Invalid)
        );
        assert!(matches!(
            store.change(GOOD, None, GOOD).await,
            Err(CredentialError::Weak(_))
        ));
        store
            .change(GOOD, Some("owner"), "another-long-password")
            .await
            .unwrap();
        assert_eq!(
            store.verify("chirag", GOOD).await,
            Err(CredentialError::Invalid)
        );
        assert_eq!(store.verify("owner", "another-long-password").await, Ok(()));
    }

    #[tokio::test]
    async fn many_wrong_passwords_from_anywhere_pause_sign_in() {
        let store = CredentialStore::open(None).unwrap();
        store.create_owner("chirag", GOOD).await.unwrap();
        for _ in 0..MAX_FAILURES {
            let _ = store.verify("chirag", "nope").await;
        }
        assert_eq!(
            store.verify("chirag", GOOD).await,
            Err(CredentialError::Locked)
        );
    }

    #[tokio::test]
    async fn an_old_unchanged_default_file_counts_as_no_account() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let legacy = Record {
            username: "admin".into(),
            password_hash: hash("admin").unwrap(),
            must_change: true,
        };
        std::fs::write(&path, serde_json::to_string(&legacy).unwrap()).unwrap();
        let store = CredentialStore::open(Some(path)).unwrap();
        assert!(!store.account_exists().await);
        assert_eq!(
            store.verify("admin", "admin").await,
            Err(CredentialError::Invalid)
        );
        store.create_owner("chirag", GOOD).await.unwrap();
    }

    #[tokio::test]
    async fn the_account_survives_a_restart_and_the_file_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let first = CredentialStore::open(Some(path.clone())).unwrap();
        assert!(
            !path.exists(),
            "nothing is written before the owner chooses"
        );
        first.create_owner("chirag", GOOD).await.unwrap();
        let again = CredentialStore::open(Some(path.clone())).unwrap();
        assert!(again.account_exists().await);
        assert_eq!(again.verify("chirag", GOOD).await, Ok(()));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(GOOD));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
