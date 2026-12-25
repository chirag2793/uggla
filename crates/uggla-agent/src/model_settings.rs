//! The model provider and key, set from the web app instead of the environment, so an installed
//! copy needs no shell. The key is sealed on disk with a key derived from the install's own key
//! and is never sent back to the browser.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uggla_core::{OrgResidency, ProviderZdrMetadata, Region, Waiver, ZdrStatus};
use uggla_llm::{
    CompletionRequest, DeltaStream, LabelledFigure, LlmError, LlmProvider, PriceTable,
    ProviderCapabilities, ProviderKind, UsageSummary,
};
use uggla_store::OrgScope;
use uggla_vault::{Envelope, PlaintextDek, open_with_dek, seal_with_dek};
use uuid::Uuid;

use uggla_llm::pool::{KeyPool, KeyState, KeyStatus};

use crate::runtime::{
    BackupProvider, PROVIDER_NAMES, pool_from_parts, provider_from_env, residency_from_env,
};

const AAD: &[u8] = b"uggla.model-key.v1";
const MAX_KEY_CHARS: usize = 512;
/// Keys beyond the first.
const MAX_EXTRA_KEYS: usize = 9;

/// The id a provider's residency policy and waiver are kept under: its adapter kind, the same
/// id the agent loop audits decisions with.
pub(crate) fn policy_id(kind: ProviderKind) -> String {
    serde_json::to_string(&kind)
        .unwrap_or_default()
        .trim_matches('"')
        .to_string()
}

/// The owner's recorded acceptance of this provider's unverified data retention, if any. Runs
/// carry it so the residency guard lets an EU organisation use a provider it chose to accept.
pub(crate) async fn stored_waiver(scope: &dyn OrgScope, kind: ProviderKind) -> Option<Waiver> {
    scope
        .provider_policies()
        .get(&policy_id(kind))
        .await
        .ok()
        .flatten()
        .and_then(|policy| policy.waiver)
}

/// The provider the runtime calls. Saving new settings swaps what is behind it, so runs started
/// afterwards use the new key without a restart.
pub struct SwitchableProvider {
    inner: RwLock<(Arc<dyn LlmProvider>, ProviderKind)>,
    meta: ProviderZdrMetadata,
}

impl SwitchableProvider {
    #[must_use]
    pub fn new(inner: Arc<dyn LlmProvider>, kind: ProviderKind) -> Arc<Self> {
        Arc::new(Self {
            inner: RwLock::new((inner, kind)),
            // Keys the person supplies have unverified data retention, wherever they come from.
            meta: ProviderZdrMetadata {
                region: std::env::var("UGGLA_LLM_REGION")
                    .ok()
                    .map_or(Region::Unknown, |r| Region::parse(&r)),
                zdr_status: ZdrStatus::ByoKeyUnverified,
            },
        })
    }

    fn current(&self) -> Arc<dyn LlmProvider> {
        match self.inner.read() {
            Ok(guard) => Arc::clone(&guard.0),
            Err(poisoned) => Arc::clone(&poisoned.into_inner().0),
        }
    }

    fn swap(&self, provider: Arc<dyn LlmProvider>, kind: ProviderKind) {
        match self.inner.write() {
            Ok(mut guard) => *guard = (provider, kind),
            Err(poisoned) => *poisoned.into_inner() = (provider, kind),
        }
    }
}

#[async_trait]
impl LlmProvider for SwitchableProvider {
    fn kind(&self) -> ProviderKind {
        self.current().kind()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.current().capabilities()
    }

    fn metadata(&self) -> Option<&ProviderZdrMetadata> {
        Some(&self.meta)
    }

    async fn stream(
        &self,
        req: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError> {
        self.current().stream(req, cancel).await
    }

    fn usage_of(
        &self,
        response: &serde_json::Value,
        model: &str,
        table: &PriceTable,
    ) -> UsageSummary {
        self.current().usage_of(response, model, table)
    }

    fn limits_of(&self, headers: &http::HeaderMap) -> Vec<LabelledFigure> {
        self.current().limits_of(headers)
    }

    async fn list_models(&self) -> Result<Vec<uggla_llm::ModelInfo>, LlmError> {
        self.current().list_models().await
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Saved {
    provider: String,
    base_url: Option<String>,
    /// `Envelope` bytes, base64.
    sealed_key: Option<String>,
    /// More keys for the same provider, used when the first is used up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extra_keys: Vec<SavedKey>,
    /// Another provider for when no key of the first can answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup: Option<SavedBackup>,
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedKey {
    id: Uuid,
    sealed_key: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedBackup {
    provider: String,
    base_url: Option<String>,
    sealed_key: Option<String>,
    model: String,
}

/// One key of the provider in use, as the settings page shows it.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct KeyView {
    /// `None` for the first key, which is changed by saving the provider.
    pub id: Option<Uuid>,
    pub hint: Option<String>,
    pub state: KeyState,
    /// When a key that is not ready is used again.
    pub until: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct BackupView {
    pub provider: String,
    pub base_url: Option<String>,
    pub model: String,
    pub key_hint: Option<String>,
    /// When an owner accepted this provider's unverified data retention.
    pub residency_waiver_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct AddKeyReq {
    pub api_key: String,
}

#[derive(Debug, Deserialize)]
pub struct SaveBackupReq {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
}

/// What the settings page shows. The key itself never leaves the server.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct ModelSettingsView {
    /// `saved`, `environment` or `none`.
    pub source: &'static str,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub has_key: bool,
    /// The last four characters, enough to tell keys apart.
    pub key_hint: Option<String>,
    pub providers: Vec<&'static str>,
    /// `eu` or `other`. With `eu`, a provider whose data retention is unverified (any key you
    /// bring) is blocked until an owner accepts it.
    pub residency: &'static str,
    /// When an owner accepted this provider's unverified data retention.
    pub residency_waiver_at: Option<DateTime<Utc>>,
    /// Every key saved here for this provider, in the order they are used.
    pub keys: Vec<KeyView>,
    pub backup: Option<BackupView>,
}

#[derive(Debug, Deserialize)]
pub struct SaveModelReq {
    pub provider: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SaveModelResult {
    pub settings: ModelSettingsView,
    /// Whether the provider accepted the key: `None` when it cannot list models to check.
    pub verified: Option<bool>,
    pub detail: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettingsError {
    Invalid(String),
    Storage,
}

pub struct ModelSettings {
    file: Option<PathBuf>,
    dek: PlaintextDek,
    switch: Arc<SwitchableProvider>,
    live: Mutex<Option<Live>>,
}

/// The saved settings and what was built from them.
struct Live {
    saved: Saved,
    /// The key behind `saved`, kept so a change of model alone keeps it.
    key: Option<String>,
    extra: Vec<String>,
    pool: Arc<KeyPool>,
    backup: Option<BackupProvider>,
    backup_key: Option<String>,
}

impl ModelSettings {
    /// Reads the saved settings, falling back to the environment. Returns the provider to put
    /// in the runtime state.
    pub fn load(
        file: Option<PathBuf>,
        seed: &[u8; 32],
        fallback: Arc<dyn LlmProvider>,
        fallback_kind: ProviderKind,
    ) -> (Arc<Self>, Arc<SwitchableProvider>) {
        let dek = PlaintextDek::from_bytes(
            Sha256::digest([b"uggla.model-key".as_slice(), seed].concat()).into(),
        );
        let switch = SwitchableProvider::new(fallback, fallback_kind);
        let mut settings = Self {
            file,
            dek,
            switch: Arc::clone(&switch),
            live: Mutex::new(None),
        };
        if let Some(found) = settings.read_file() {
            match settings.build(found) {
                Ok((live, kind)) => {
                    switch.swap(Arc::clone(&live.pool) as Arc<dyn LlmProvider>, kind);
                    settings.live = Mutex::new(Some(live));
                }
                Err(err) => tracing::warn!(%err, "saved model settings are not usable"),
            }
        }
        (Arc::new(settings), switch)
    }

    fn read_file(&self) -> Option<Saved> {
        let text = std::fs::read_to_string(self.file.as_deref()?).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn unseal(&self, sealed: &str) -> Option<String> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(sealed)
            .ok()?;
        let envelope = Envelope::from_bytes(&raw).ok()?;
        let plain = open_with_dek(&self.dek, AAD, &envelope).ok()?;
        plain.expose_utf8().ok().map(str::to_string)
    }

    fn seal(&self, key: &str) -> Result<String, SettingsError> {
        let envelope = seal_with_dek(&self.dek, Uuid::new_v4(), AAD, key.as_bytes())
            .map_err(|_| SettingsError::Storage)?;
        Ok(base64::engine::general_purpose::STANDARD.encode(envelope.to_bytes()))
    }

    /// Opens the sealed keys and builds the providers. A key that no longer opens is left out;
    /// a backup that can't be built does not take the first provider down with it.
    fn build(&self, mut saved: Saved) -> Result<(Live, ProviderKind), String> {
        let key = saved.sealed_key.as_deref().and_then(|k| self.unseal(k));
        let mut extra = Vec::new();
        saved
            .extra_keys
            .retain(|k| match self.unseal(&k.sealed_key) {
                Some(key) => {
                    extra.push(key);
                    true
                }
                None => false,
            });
        let keys: Vec<Option<String>> = std::iter::once(key.clone())
            .chain(extra.iter().cloned().map(Some))
            .collect();
        let (pool, kind) =
            pool_from_parts(&saved.provider, saved.base_url.as_deref(), &keys, None)?;
        let backup_key = saved
            .backup
            .as_ref()
            .and_then(|b| self.unseal(b.sealed_key.as_deref()?));
        let backup = match &saved.backup {
            Some(b) => match pool_from_parts(
                &b.provider,
                b.base_url.as_deref(),
                std::slice::from_ref(&backup_key),
                None,
            ) {
                Ok((provider, _)) => Some(BackupProvider {
                    provider,
                    model: b.model.clone(),
                }),
                Err(err) => {
                    tracing::warn!(%err, "the saved backup provider is not usable");
                    None
                }
            },
            None => None,
        };
        Ok((
            Live {
                saved,
                key,
                extra,
                pool,
                backup,
                backup_key,
            },
            kind,
        ))
    }

    /// Builds, stores and starts using `saved`.
    fn adopt(&self, live: &mut Option<Live>, saved: Saved) -> Result<(), SettingsError> {
        let (built, kind) = self.build(saved).map_err(SettingsError::Invalid)?;
        if let Some(file) = &self.file {
            let text =
                serde_json::to_string_pretty(&built.saved).map_err(|_| SettingsError::Storage)?;
            crate::credentials::write_private(file, &text).map_err(|_| SettingsError::Storage)?;
        }
        self.switch
            .swap(Arc::clone(&built.pool) as Arc<dyn LlmProvider>, kind);
        *live = Some(built);
        Ok(())
    }

    /// Whether a provider was chosen in the app, which then replaces the environment's.
    pub async fn is_saved(&self) -> bool {
        self.live.lock().await.is_some()
    }

    /// The backup provider chosen in the app.
    pub async fn backup(&self) -> Option<BackupProvider> {
        self.live.lock().await.as_ref()?.backup.clone()
    }

    pub async fn view(&self) -> ModelSettingsView {
        let mut view = ModelSettingsView {
            source: "none",
            provider: None,
            base_url: None,
            has_key: false,
            key_hint: None,
            providers: PROVIDER_NAMES.to_vec(),
            residency: residency_from_env().as_db_str(),
            residency_waiver_at: None,
            keys: Vec::new(),
            backup: None,
        };
        if let Some(live) = self.live.lock().await.as_ref() {
            view.source = "saved";
            view.provider = Some(live.saved.provider.clone());
            view.base_url.clone_from(&live.saved.base_url);
            view.has_key = live.key.is_some();
            view.key_hint = live.key.as_deref().map(hint);
            let shown = std::iter::once((None, live.key.as_deref())).chain(
                live.saved
                    .extra_keys
                    .iter()
                    .zip(&live.extra)
                    .map(|(saved, key)| (Some(saved.id), Some(key.as_str()))),
            );
            view.keys = shown
                .zip(live.pool.status())
                .map(|((id, key), KeyStatus { state, until })| KeyView {
                    id,
                    hint: key.map(hint),
                    state,
                    until,
                })
                .collect();
            view.backup = live.saved.backup.as_ref().map(|b| BackupView {
                provider: b.provider.clone(),
                base_url: b.base_url.clone(),
                model: b.model.clone(),
                key_hint: live.backup_key.as_deref().map(hint),
                residency_waiver_at: None,
            });
        } else if let Ok(Some(_)) = provider_from_env() {
            view.source = "environment";
            view.provider = std::env::var("UGGLA_LLM_PROVIDER").ok();
            view.base_url = std::env::var("UGGLA_LLM_BASE_URL").ok();
            view.has_key = crate::runtime::secret_env("UGGLA_LLM_API_KEY").is_some();
        }
        view
    }

    pub async fn save(&self, req: SaveModelReq) -> Result<SaveModelResult, SettingsError> {
        let (provider, base_url) = checked_provider(&req.provider, req.base_url)?;
        let typed = checked_key(req.api_key)?;
        let mut live = self.live.lock().await;
        // Leaving the key box empty keeps the one already saved.
        let key = typed.or_else(|| live.as_ref().and_then(|l| l.key.clone()));
        if key.is_none() && provider != "openai-compat" {
            return Err(SettingsError::Invalid("Paste your API key.".into()));
        }
        // The other keys only fit the provider they were added for.
        let before = live.as_ref().map(|l| &l.saved);
        let extra_keys = before
            .filter(|s| s.provider == provider && s.base_url == base_url)
            .map(|s| s.extra_keys.clone())
            .unwrap_or_default();
        let saved = Saved {
            sealed_key: key.as_deref().map(|k| self.seal(k)).transpose()?,
            extra_keys,
            backup: before.and_then(|s| s.backup.clone()),
            provider: provider.clone(),
            base_url: base_url.clone(),
        };
        self.adopt(&mut live, saved)?;
        drop(live);
        self.checked(&provider, base_url.as_deref(), key).await
    }

    /// Asks the provider for its models: a wrong key fails here, not in the middle of a chat.
    async fn checked(
        &self,
        provider: &str,
        base_url: Option<&str>,
        key: Option<String>,
    ) -> Result<SaveModelResult, SettingsError> {
        let (built, _) =
            pool_from_parts(provider, base_url, &[key], None).map_err(SettingsError::Invalid)?;
        let (verified, detail) =
            match tokio::time::timeout(Duration::from_secs(8), built.list_models()).await {
                Ok(Ok(models)) if models.is_empty() => (None, None),
                Ok(Ok(_)) => (Some(true), None),
                Ok(Err(err)) => (Some(false), Some(err.to_string())),
                Err(_) => (
                    Some(false),
                    Some("The provider did not answer in time.".into()),
                ),
            };
        Ok(SaveModelResult {
            settings: self.view().await,
            verified,
            detail,
        })
    }

    /// Adds another key for the provider in use.
    pub async fn add_key(&self, req: AddKeyReq) -> Result<SaveModelResult, SettingsError> {
        let key = checked_key(Some(req.api_key))?
            .ok_or_else(|| SettingsError::Invalid("Paste your API key.".into()))?;
        let mut live = self.live.lock().await;
        let now = live.as_ref().ok_or_else(save_provider_first)?;
        if now.key.as_ref() == Some(&key) || now.extra.contains(&key) {
            return Err(SettingsError::Invalid("That key is already saved.".into()));
        }
        if now.extra.len() >= MAX_EXTRA_KEYS {
            return Err(SettingsError::Invalid(format!(
                "At most {} keys can be saved.",
                MAX_EXTRA_KEYS + 1
            )));
        }
        let mut saved = now.saved.clone();
        saved.extra_keys.push(SavedKey {
            id: Uuid::new_v4(),
            sealed_key: self.seal(&key)?,
        });
        let (provider, base_url) = (saved.provider.clone(), saved.base_url.clone());
        self.adopt(&mut live, saved)?;
        drop(live);
        self.checked(&provider, base_url.as_deref(), Some(key))
            .await
    }

    pub async fn remove_key(&self, id: Uuid) -> Result<ModelSettingsView, SettingsError> {
        let mut live = self.live.lock().await;
        let mut saved = live.as_ref().ok_or_else(save_provider_first)?.saved.clone();
        saved.extra_keys.retain(|k| k.id != id);
        self.adopt(&mut live, saved)?;
        drop(live);
        Ok(self.view().await)
    }

    /// Chooses the provider to use when no key of the first one can answer.
    pub async fn save_backup(&self, req: SaveBackupReq) -> Result<SaveModelResult, SettingsError> {
        let (provider, base_url) = checked_provider(&req.provider, req.base_url)?;
        let model = req.model.trim().to_string();
        if model.is_empty() || model.chars().count() > 200 {
            return Err(SettingsError::Invalid(
                "Name the backup provider's model.".into(),
            ));
        }
        let typed = checked_key(req.api_key)?;
        let mut live = self.live.lock().await;
        let now = live.as_ref().ok_or_else(save_provider_first)?;
        let same = now
            .saved
            .backup
            .as_ref()
            .is_some_and(|b| b.provider == provider && b.base_url == base_url);
        let key = typed.or_else(|| now.backup_key.clone().filter(|_| same));
        if key.is_none() && provider != "openai-compat" {
            return Err(SettingsError::Invalid("Paste your API key.".into()));
        }
        let mut saved = now.saved.clone();
        saved.backup = Some(SavedBackup {
            provider: provider.clone(),
            base_url: base_url.clone(),
            sealed_key: key.as_deref().map(|k| self.seal(k)).transpose()?,
            model,
        });
        self.adopt(&mut live, saved)?;
        drop(live);
        self.checked(&provider, base_url.as_deref(), key).await
    }

    pub async fn clear_backup(&self) -> Result<ModelSettingsView, SettingsError> {
        let mut live = self.live.lock().await;
        let mut saved = live.as_ref().ok_or_else(save_provider_first)?.saved.clone();
        saved.backup = None;
        self.adopt(&mut live, saved)?;
        drop(live);
        Ok(self.view().await)
    }

    /// Forgets the saved keys and goes back to the environment, if it names a provider.
    pub async fn clear(
        &self,
        fallback: Arc<dyn LlmProvider>,
        fallback_kind: ProviderKind,
    ) -> Result<ModelSettingsView, SettingsError> {
        if let Some(file) = &self.file {
            match std::fs::remove_file(file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(SettingsError::Storage),
            }
        }
        *self.live.lock().await = None;
        match provider_from_env() {
            Ok(Some((p, k))) => self.switch.swap(p, k),
            _ => self.switch.swap(fallback, fallback_kind),
        }
        Ok(self.view().await)
    }
}

fn save_provider_first() -> SettingsError {
    SettingsError::Invalid("Save your model provider and key here first.".into())
}

fn checked_provider(
    name: &str,
    base_url: Option<String>,
) -> Result<(String, Option<String>), SettingsError> {
    let provider = name.trim().to_ascii_lowercase();
    if !PROVIDER_NAMES.contains(&provider.as_str()) {
        return Err(SettingsError::Invalid(
            "Choose one of the listed providers.".into(),
        ));
    }
    let base_url = base_url
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    if let Some(url) = &base_url
        && !(url.starts_with("https://") || url.starts_with("http://"))
    {
        return Err(SettingsError::Invalid(
            "The address must start with https:// or http://.".into(),
        ));
    }
    Ok((provider, base_url))
}

/// The key as typed, or `None` when the box was left empty.
fn checked_key(key: Option<String>) -> Result<Option<String>, SettingsError> {
    let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    if key
        .as_ref()
        .is_some_and(|k| k.chars().count() > MAX_KEY_CHARS)
    {
        return Err(SettingsError::Invalid("That key is too long.".into()));
    }
    Ok(key)
}

fn hint(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::HeaderMap;

use crate::api::{
    ApiError, ApiState, FailClosedProvider, GovernanceHandles, append_audit, authenticate,
};

fn settings_of(gov: &GovernanceHandles) -> Result<&Arc<ModelSettings>, ApiError> {
    gov.model_settings
        .as_ref()
        .ok_or_else(|| ApiError::not_found("model settings are set through the environment here"))
}

/// Adds the recorded residency waiver for the provider now in use.
async fn with_waiver(
    mut view: ModelSettingsView,
    scope: &dyn OrgScope,
    kind: ProviderKind,
) -> ModelSettingsView {
    if view.provider.is_some() {
        view.residency_waiver_at = stored_waiver(scope, kind).await.map(|w| w.signed_at);
    }
    if let Some(backup) = view.backup.as_mut()
        && let Ok((kind, _)) = crate::runtime::provider_kind(&backup.provider)
    {
        backup.residency_waiver_at = stored_waiver(scope, kind).await.map(|w| w.signed_at);
    }
    view
}

impl From<SettingsError> for ApiError {
    fn from(err: SettingsError) -> Self {
        match err {
            SettingsError::Invalid(why) => Self::bad_request(why),
            SettingsError::Storage => Self::internal("could not save the model settings"),
        }
    }
}

pub(crate) async fn get_model_settings(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.view().await;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

pub(crate) async fn put_model_settings(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<SaveModelReq>,
) -> Result<Json<SaveModelResult>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut result = settings_of(&gov)?.save(req).await?;
    // The list of models belonged to the old provider; the next request asks the new one.
    *gov.model_cache.lock().await = None;
    // The key is never written to the audit log, only that it changed.
    append_audit(&*scope, &principal, "settings.model.saved", "model").await?;
    result.settings = with_waiver(result.settings, &*scope, state.provider.kind()).await;
    Ok(Json(result))
}

pub(crate) async fn delete_model_settings(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?
        .clear(Arc::new(FailClosedProvider), ProviderKind::OpenAiCompat)
        .await
        .map_err(|_| ApiError::internal("could not remove the saved key"))?;
    *gov.model_cache.lock().await = None;
    append_audit(&*scope, &principal, "settings.model.cleared", "model").await?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

pub(crate) async fn post_model_key(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<AddKeyReq>,
) -> Result<Json<SaveModelResult>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut result = settings_of(&gov)?.add_key(req).await?;
    append_audit(&*scope, &principal, "settings.model.key_added", "model").await?;
    result.settings = with_waiver(result.settings, &*scope, state.provider.kind()).await;
    Ok(Json(result))
}

pub(crate) async fn delete_model_key(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.remove_key(id).await?;
    append_audit(&*scope, &principal, "settings.model.key_removed", "model").await?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

pub(crate) async fn put_model_backup(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<SaveBackupReq>,
) -> Result<Json<SaveModelResult>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut result = settings_of(&gov)?.save_backup(req).await?;
    append_audit(&*scope, &principal, "settings.model.backup_saved", "model").await?;
    result.settings = with_waiver(result.settings, &*scope, state.provider.kind()).await;
    Ok(Json(result))
}

pub(crate) async fn delete_model_backup(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.clear_backup().await?;
    append_audit(
        &*scope,
        &principal,
        "settings.model.backup_cleared",
        "model",
    )
    .await?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

/// Which provider an acceptance is about.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct WaiverFor {
    #[serde(default)]
    backup: bool,
}

/// The provider an acceptance is about: the one in use, or the backup.
async fn waiver_target(
    state: &ApiState,
    settings: &ModelSettings,
    about: &WaiverFor,
) -> Result<Arc<dyn LlmProvider>, ApiError> {
    if about.backup {
        return settings
            .backup()
            .await
            .map(|b| b.provider)
            .ok_or_else(|| ApiError::bad_request("Choose a backup provider first."));
    }
    Ok(Arc::clone(&state.provider))
}

/// An owner accepts that the provider in use has unverified data retention, so an EU
/// organisation's bots may use it. Recorded per provider type and audited as a ZDR waiver.
pub(crate) async fn put_residency_waiver(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    Query(about): Query<WaiverFor>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.view().await;
    if view.provider.is_none() {
        return Err(ApiError::bad_request("Choose a model provider first."));
    }
    if residency_from_env() != OrgResidency::Eu {
        return Err(ApiError::bad_request(
            "This server's data residency is not EU, so there is nothing to accept.",
        ));
    }
    let target = waiver_target(&state, settings_of(&gov)?, &about).await?;
    let kind = target.kind();
    let (region, zdr_status) = target.metadata().map_or_else(
        || ("unknown".to_string(), ZdrStatus::ByoKeyUnverified),
        |meta| (meta.region.as_str().to_string(), meta.zdr_status),
    );
    uggla_llm::residency::grant_zdr_waiver(
        &*scope,
        &policy_id(kind),
        &region,
        zdr_status,
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(|_| ApiError::internal("could not record the acceptance"))?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

/// Withdraws the acceptance: an EU organisation's runs are blocked again for this provider.
pub(crate) async fn delete_residency_waiver(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    Query(about): Query<WaiverFor>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.view().await;
    let kind = waiver_target(&state, settings_of(&gov)?, &about)
        .await?
        .kind();
    uggla_llm::residency::revoke_zdr_waiver(
        &*scope,
        &policy_id(kind),
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(|_| ApiError::internal("could not withdraw the acceptance"))?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}
