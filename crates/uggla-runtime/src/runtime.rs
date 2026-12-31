//! Wiring for the shipped binaries: real keys, model provider, connectors and maintenance.
//! Everything here fails closed: a missing or invalid setting stops startup or blocks the call.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use secrecy::SecretString;
use sha2::{Digest, Sha256};
use uggla_approvals::decision::ApprovalSigner;
use uggla_core::{Edition, OrgId, OrgResidency, ProviderZdrMetadata, Region, ZdrStatus};
use uggla_llm::adapters::{
    AdapterConfig, anthropic::AnthropicAdapter, deepseek::DeepSeekAdapter, gemini::GeminiAdapter,
    openai::OpenAiAdapter, openai_compat::OpenAiCompatAdapter,
};
use uggla_llm::pool::{DEFAULT_MARGIN_PERCENT, KeyPool};
use uggla_llm::{LlmProvider, ProviderKind};
use uggla_mcp::{Connector, ConnectorRateLimiter, RateLimitConfig};
use uggla_mcp_first::{CatalogConnectorAdapter, first_party_manifests, manifest_by_id};
use uggla_scheduler::reaper::NoopObjectPurger;
use uggla_scheduler::{ReaperConfig, ReaperService};
use uggla_search::SwappableSearchRegistry;
use uggla_store::{ConnectorTrust, Store};
use uggla_vault::{
    AwsKmsBackend, AwsKmsConfig, LocalKeySource, LocalKeychainBackend, S3TombstoneConfig,
    S3TombstoneStore, SecretsBackend, TombstoneStore, VaultService,
};
use zeroize::Zeroizing;

use crate::connector_dispatch::ConnectorDispatchContext;

/// Long-lived keys. They must be the same after a restart, or stored secrets and signed
/// approvals become unreadable.
pub struct RuntimeKeys {
    pub vault: Arc<VaultService>,
    pub signer: Arc<ApprovalSigner>,
    /// Key material for receipt signing and webhook secrets.
    pub automation_seed: Zeroizing<[u8; 32]>,
    /// Where erasure records go in the local edition.
    pub tombstone_file: Option<PathBuf>,
    /// Where bot workspaces go when the sandbox is switched on (local edition).
    pub sandbox_dir: Option<PathBuf>,
    /// Where the owner's username and password are kept (local edition). Without it the
    /// install token is the only way in.
    pub credentials_file: Option<PathBuf>,
    /// Where the model provider and sealed key chosen in the web app are kept.
    pub model_file: Option<PathBuf>,
    /// The local edition's database, which coding agents on this computer must not see. What is
    /// kept about them goes beside it.
    pub database_file: Option<PathBuf>,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// A secret setting: the variable itself, or the file named by `<NAME>_FILE`, which is
/// how a service manager passes credentials without putting them in the environment.
pub fn secret_env(name: &str) -> Option<String> {
    if let Some(value) = env(name) {
        return Some(value);
    }
    let path = env(&format!("{name}_FILE"))?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(text.trim().to_string()).filter(|v| !v.is_empty()),
        Err(err) => {
            tracing::warn!(%name, %err, "could not read the secret file");
            None
        }
    }
}

/// `reqwest` is built without a TLS provider, so one must be installed before any client.
pub fn install_crypto_provider() {
    #[allow(deprecated)] // the same provider the model adapters use
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn automation_seed(material: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(
        Sha256::new()
            .chain_update(b"uggla-automation-v1")
            .chain_update(material)
            .finalize()
            .into(),
    )
}

fn signer_from(material: &[u8; 32]) -> Result<ApprovalSigner, String> {
    let seed: [u8; 32] = Sha256::new()
        .chain_update(b"uggla-approval-signer-v1")
        .chain_update(material)
        .finalize()
        .into();
    ApprovalSigner::from_seed(&Zeroizing::new(seed)).map_err(|e| e.to_string())
}

/// Local edition: vault and signing keys derived from one persistent 32-byte key.
pub fn local_keys(kek: Zeroizing<[u8; 32]>) -> Result<RuntimeKeys, String> {
    let signer = signer_from(&kek)?;
    let seed = automation_seed(&kek);
    let backend =
        LocalKeychainBackend::new(LocalKeySource::RawKek(kek)).map_err(|e| e.to_string())?;
    Ok(RuntimeKeys {
        vault: Arc::new(VaultService::new(
            Arc::new(backend),
            "local://persistent-kek",
        )),
        signer: Arc::new(signer),
        automation_seed: seed,
        tombstone_file: None,
        sandbox_dir: None,
        credentials_file: None,
        model_file: None,
        database_file: None,
    })
}

/// Hosted edition: secrets are wrapped by AWS KMS. Credentials come from the standard
/// `AWS_*` variables; instance roles are not supported by the backend yet.
pub fn hosted_keys_from_env() -> Result<RuntimeKeys, String> {
    let key_id = env("UGGLA_KMS_KEY_ID").ok_or("UGGLA_KMS_KEY_ID must be set")?;
    let region = env("AWS_REGION").ok_or("AWS_REGION must be set")?;
    let seed_hex = Zeroizing::new(
        env("UGGLA_APPROVAL_SEED_HEX").ok_or("UGGLA_APPROVAL_SEED_HEX must be set")?,
    );
    let mut seed = Zeroizing::new([0u8; 32]);
    hex::decode_to_slice(seed_hex.as_bytes(), &mut *seed)
        .map_err(|_| "UGGLA_APPROVAL_SEED_HEX must be 64 hex characters")?;
    let backend: Arc<dyn SecretsBackend> = Arc::new(
        AwsKmsBackend::new(AwsKmsConfig {
            region,
            endpoint_url: env("UGGLA_KMS_ENDPOINT"),
            access_key_id: env("AWS_ACCESS_KEY_ID"),
            secret_access_key: env("AWS_SECRET_ACCESS_KEY"),
            session_token: env("AWS_SESSION_TOKEN"),
        })
        .map_err(|e| e.to_string())?,
    );
    Ok(RuntimeKeys {
        vault: Arc::new(VaultService::new(backend, key_id)),
        signer: Arc::new(signer_from(&seed)?),
        automation_seed: automation_seed(&seed),
        tombstone_file: None,
        sandbox_dir: None,
        credentials_file: None,
        model_file: None,
        database_file: None,
    })
}

/// Data residency of the organisation. EU unless explicitly set to `other`.
pub fn residency_from_env() -> OrgResidency {
    match env("UGGLA_ORG_RESIDENCY") {
        Some(v) if v.eq_ignore_ascii_case("other") => OrgResidency::Other,
        _ => OrgResidency::Eu,
    }
}

pub type ConfiguredProvider = (Arc<dyn LlmProvider>, ProviderKind);

/// Builds the model provider named by `UGGLA_LLM_PROVIDER`, or `None` when unset.
pub fn provider_from_env() -> Result<Option<ConfiguredProvider>, String> {
    let Some(name) = env("UGGLA_LLM_PROVIDER") else {
        return Ok(None);
    };
    let mut keys = vec![secret_env("UGGLA_LLM_API_KEY")];
    // More keys of the same owner for the same provider, one per line or separated by commas.
    if let Some(more) = secret_env("UGGLA_LLM_EXTRA_API_KEYS") {
        keys.extend(
            more.split([',', '\n'])
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(|k| Some(k.to_string())),
        );
    }
    let (pool, kind) = pool_from_parts(
        &name,
        env("UGGLA_LLM_BASE_URL").as_deref(),
        &keys,
        env("UGGLA_LLM_REGION").as_deref(),
    )?;
    Ok(Some((pool as Arc<dyn LlmProvider>, kind)))
}

/// One provider with every key it may use, in order.
pub fn pool_from_parts(
    name: &str,
    base_url: Option<&str>,
    keys: &[Option<String>],
    region: Option<&str>,
) -> Result<(Arc<KeyPool>, ProviderKind), String> {
    let (kind, _) = provider_kind(name)?;
    let members = keys
        .iter()
        .map(|key| {
            provider_from_parts(
                name,
                base_url.map(str::to_string),
                key.clone(),
                region.map(str::to_string),
            )
            .map(|(provider, _)| provider)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let margin = env("UGGLA_LLM_QUOTA_MARGIN_PERCENT")
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_MARGIN_PERCENT);
    let pool = KeyPool::new(members, margin).map_err(|e| e.to_string())?;
    Ok((Arc::new(pool), kind))
}

/// The provider to use when the first one has nothing left, named by `UGGLA_LLM_BACKUP_PROVIDER`
/// and `UGGLA_LLM_BACKUP_MODEL`.
pub fn backup_from_env() -> Result<Option<BackupProvider>, String> {
    let Some(name) = env("UGGLA_LLM_BACKUP_PROVIDER") else {
        return Ok(None);
    };
    let model = env("UGGLA_LLM_BACKUP_MODEL")
        .ok_or("UGGLA_LLM_BACKUP_MODEL must name the backup provider's model")?;
    let (provider, _) = pool_from_parts(
        &name,
        env("UGGLA_LLM_BACKUP_BASE_URL").as_deref(),
        &[secret_env("UGGLA_LLM_BACKUP_API_KEY")],
        env("UGGLA_LLM_BACKUP_REGION").as_deref(),
    )?;
    Ok(Some(BackupProvider { provider, model }))
}

/// Another provider and the model to ask it for.
#[derive(Clone)]
pub struct BackupProvider {
    pub provider: Arc<dyn LlmProvider>,
    pub model: String,
}

/// The providers a person can pick, by the name used in settings and the environment.
pub const PROVIDER_NAMES: [&str; 6] = [
    "anthropic",
    "openai",
    "gemini",
    "deepseek",
    "nvidia",
    "openai-compat",
];

/// NVIDIA's hosted model API (build.nvidia.com). It speaks the OpenAI chat format.
pub const NVIDIA_BASE_URL: &str = "https://integrate.api.nvidia.com/v1";

/// The adapter a provider name uses and its default address. Presets such as `nvidia` are an
/// OpenAI-compatible endpoint with a known address, so they need no adapter of their own.
pub fn provider_kind(name: &str) -> Result<(ProviderKind, Option<&'static str>), String> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "anthropic" => (ProviderKind::Anthropic, Some("https://api.anthropic.com")),
        "openai" => (ProviderKind::OpenAi, Some("https://api.openai.com/v1")),
        "gemini" => (
            ProviderKind::Gemini,
            Some("https://generativelanguage.googleapis.com"),
        ),
        "deepseek" => (ProviderKind::DeepSeek, Some("https://api.deepseek.com/v1")),
        "nvidia" => (ProviderKind::OpenAiCompat, Some(NVIDIA_BASE_URL)),
        "openai-compat" => (ProviderKind::OpenAiCompat, None),
        other => return Err(format!("unknown model provider `{other}`")),
    })
}

/// Builds a provider from its parts, so the environment and the settings page share one path.
pub fn provider_from_parts(
    name: &str,
    base_url: Option<String>,
    api_key: Option<String>,
    region: Option<String>,
) -> Result<ConfiguredProvider, String> {
    let (kind, default_url) = provider_kind(name)?;
    let base_url = base_url
        .or_else(|| default_url.map(str::to_string))
        .ok_or("a base URL is needed for an OpenAI-compatible provider")?;
    let cfg = AdapterConfig {
        api_key: api_key.map(SecretString::from),
        base_url,
        // A key supplied by the operator has unverified data retention. The residency
        // check uses this, so an EU organisation stays blocked without a waiver.
        zdr_metadata: Some(ProviderZdrMetadata {
            region: region.map_or(Region::Unknown, |r| Region::parse(&r)),
            zdr_status: ZdrStatus::ByoKeyUnverified,
        }),
        allow_insecure_localhost: true,
        extra_version_header: None,
    };
    let provider: Result<Arc<dyn LlmProvider>, _> = match kind {
        ProviderKind::Anthropic => AnthropicAdapter::new(cfg).map(|p| Arc::new(p) as _),
        ProviderKind::OpenAi => OpenAiAdapter::new(cfg).map(|p| Arc::new(p) as _),
        ProviderKind::Gemini => GeminiAdapter::new(cfg).map(|p| Arc::new(p) as _),
        ProviderKind::DeepSeek => DeepSeekAdapter::new(cfg).map(|p| Arc::new(p) as _),
        ProviderKind::OpenAiCompat => OpenAiCompatAdapter::new(cfg).map(|p| Arc::new(p) as _),
        ProviderKind::Fake => return Err("the fake provider is for tests only".to_string()),
    };
    Ok((provider.map_err(|e| e.to_string())?, kind))
}

/// Durable erasure records for the hosted edition. Without a bucket, erasure requests
/// are refused with 503 rather than recorded somewhere that a restart would lose.
pub fn tombstones_from_env(org_id: OrgId) -> Result<Option<Arc<dyn TombstoneStore>>, String> {
    let Some(bucket) = env("UGGLA_TOMBSTONE_BUCKET") else {
        return Ok(None);
    };
    let store = S3TombstoneStore::from_config(S3TombstoneConfig {
        bucket,
        region: env("AWS_REGION").ok_or("AWS_REGION must be set")?,
        endpoint_url: env("UGGLA_S3_ENDPOINT"),
        force_path_style: env("UGGLA_S3_ENDPOINT").is_some(),
        object_lock_compliance: true,
        org_id,
    })
    .map_err(|e| e.to_string())?;
    Ok(Some(Arc::new(store)))
}

/// Registers every built-in connector so installed ones can be called. Installation,
/// per-bot grants and policy still decide whether a call is allowed.
pub fn connector_dispatch(edition: Edition, vault: Arc<VaultService>) -> ConnectorDispatchContext {
    let limiter = Arc::new(ConnectorRateLimiter::new(RateLimitConfig::default()));
    let mut ctx = ConnectorDispatchContext::new(edition, Arc::clone(&limiter))
        .with_vault(vault)
        .with_search_registry(Arc::new(SwappableSearchRegistry::from_settings(|k| {
            std::env::var(k).ok()
        })));
    let mut ids: Vec<String> = [
        "github",
        "slack",
        "notion",
        "linear",
        "gmail",
        "google-calendar",
        "outlook",
        "calendly",
        "granola",
        "figma",
        "canva",
    ]
    .map(str::to_string)
    .to_vec();
    ids.extend(first_party_manifests().into_iter().map(|m| m.connector.id));
    for id in ids {
        let Some(manifest) = manifest_by_id(&id) else {
            continue;
        };
        match CatalogConnectorAdapter::from_http(manifest, ConnectorTrust::Unverified, None, None) {
            Ok(adapter) => ctx.register_connector(Arc::new(adapter) as Arc<dyn Connector>),
            Err(err) => tracing::warn!(connector = %id, %err, "connector not registered"),
        }
    }
    ctx
}

/// Runs erasure compaction and retention purge for every organisation, hourly.
pub fn spawn_maintenance(store: Arc<dyn Store>) {
    supervise("maintenance", move || maintenance_loop(Arc::clone(&store)));
}

/// The longest wait before a failed background loop is started again.
const LONGEST_REST: Duration = Duration::from_secs(60);

/// Runs a background loop, and starts it again if it panics, after a wait that doubles each
/// time. A loop that returns has nothing to do on this server and is left alone.
pub fn supervise<F, L>(name: &'static str, start: F)
where
    F: Fn() -> L + Send + 'static,
    L: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut rest = Duration::from_secs(1);
        loop {
            let started = tokio::time::Instant::now();
            match tokio::spawn(start()).await {
                Err(err) if err.is_panic() => {}
                _ => return,
            }
            if started.elapsed() > LONGEST_REST * 5 {
                rest = Duration::from_secs(1);
            }
            tracing::error!(
                name,
                wait_secs = rest.as_secs(),
                "a background loop failed; it starts again"
            );
            tokio::time::sleep(rest).await;
            rest = (rest * 2).min(LONGEST_REST);
        }
    });
}

async fn maintenance_loop(store: Arc<dyn Store>) {
    let mut ticks = tokio::time::interval(Duration::from_secs(3600));
    loop {
        ticks.tick().await;
        let orgs = match store.list_org_ids().await {
            Ok(orgs) => orgs,
            Err(err) => {
                tracing::warn!(%err, "maintenance: cannot list organisations");
                continue;
            }
        };
        for org in orgs {
            let Ok(scope) = store.scope(org).await else {
                continue;
            };
            if let Err(err) = ReaperService::run_once(
                scope.as_ref(),
                &NoopObjectPurger,
                &ReaperConfig::default(),
                Utc::now(),
            )
            .await
            {
                tracing::warn!(%err, "maintenance: retention run failed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_background_loop_that_panics_is_started_again() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let starts = Arc::new(std::sync::atomic::AtomicU32::new(0));
        supervise("test", move || {
            let (tx, starts) = (tx.clone(), Arc::clone(&starts));
            async move {
                let n = starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = tx.send(n);
                assert!(n >= 2, "fails twice, then ends by itself");
            }
        });
        let mut seen = Vec::new();
        while let Some(n) = rx.recv().await {
            seen.push(n);
        }
        assert_eq!(seen, [0, 1, 2]);
    }

    #[test]
    fn approval_signing_key_survives_a_restart() {
        let key = |kek: u8| {
            local_keys(Zeroizing::new([kek; 32]))
                .unwrap()
                .signer
                .verifying_key()
        };
        assert_eq!(key(1), key(1));
        assert_ne!(key(1), key(2));
    }

    #[test]
    fn every_listed_provider_name_resolves() {
        for name in PROVIDER_NAMES {
            assert!(provider_kind(name).is_ok(), "{name}");
        }
        assert!(provider_kind("nope").is_err());
    }

    #[test]
    fn nvidia_is_an_openai_compatible_preset_with_its_own_address() {
        assert_eq!(
            provider_kind("nvidia").unwrap(),
            (ProviderKind::OpenAiCompat, Some(NVIDIA_BASE_URL))
        );
        assert_eq!(provider_kind("NVIDIA").unwrap().1, Some(NVIDIA_BASE_URL));
        // Unlike plain `openai-compat`, it needs no address to build.
        install_crypto_provider();
        let built =
            provider_from_parts("nvidia", None, Some("nvapi-test".into()), None).map(|(_, k)| k);
        assert_eq!(built, Ok(ProviderKind::OpenAiCompat));
        assert!(provider_from_parts("openai-compat", None, Some("k".into()), None).is_err());
    }
}
