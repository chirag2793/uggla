use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use argon2::{Algorithm, Argon2, Params, Version};
use async_trait::async_trait;
use aws_credential_types::Credentials;
use aws_sdk_kms::config::{BehaviorVersion, Region};
use aws_smithy_runtime_api::client::http::{
    HttpConnector, HttpConnectorFuture, SharedHttpClient, SharedHttpConnector, http_client_fn,
};
use aws_smithy_runtime_api::client::orchestrator::HttpRequest;
use aws_smithy_runtime_api::client::result::ConnectorError;
use aws_smithy_runtime_api::http::Response as SmithyResponse;
use aws_smithy_types::Blob;
use aws_smithy_types::body::SdkBody;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::envelope::PlaintextDek;
use crate::error::VaultError;

const ARGON2_MEMORY_KIB: u32 = 65_536;
const ARGON2_ITERATIONS: u32 = 3;
const ARGON2_PARALLELISM: u32 = 4;

/// Backend responsible for wrapping/unwrapping 256-bit DEKs and destroying key material.
#[async_trait]
pub trait SecretsBackend: Send + Sync {
    fn backend_id(&self) -> &'static str;

    async fn wrap_dek(
        &self,
        kek_ref: &str,
        plaintext_dek: &PlaintextDek,
        context: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>, VaultError>;

    async fn unwrap_dek(
        &self,
        kek_ref: &str,
        wrapped_dek: &[u8],
        context: &BTreeMap<String, String>,
    ) -> Result<PlaintextDek, VaultError>;

    async fn destroy_key(&self, kek_ref: &str, key_id: Uuid) -> Result<(), VaultError>;
}

/// Source for the local edition's KEK (OS keychain with Argon2id passphrase fallback).
#[derive(Clone)]
pub enum LocalKeySource {
    KeychainOrPassphrase {
        service: String,
        account: String,
        passphrase: Option<SecretString>,
        salt_path: PathBuf,
    },
    Passphrase {
        passphrase: SecretString,
        salt_path: PathBuf,
    },
    RawKek(Zeroizing<[u8; 32]>),
}

impl fmt::Debug for LocalKeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeychainOrPassphrase {
                service,
                account,
                passphrase,
                salt_path,
            } => f
                .debug_struct("KeychainOrPassphrase")
                .field("service", service)
                .field("account", account)
                .field("passphrase", &passphrase.as_ref().map(|_| "[REDACTED]"))
                .field("salt_path", salt_path)
                .finish(),
            Self::Passphrase { salt_path, .. } => f
                .debug_struct("Passphrase")
                .field("passphrase", &"[REDACTED]")
                .field("salt_path", salt_path)
                .finish(),
            Self::RawKek(_) => f
                .debug_struct("RawKek")
                .field("kek", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Local edition `SecretsBackend` backed by OS keychain or Argon2id-derived KEK.
pub struct LocalKeychainBackend {
    kek: Zeroizing<[u8; 32]>,
}

impl fmt::Debug for LocalKeychainBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalKeychainBackend")
            .field("kek", &"[REDACTED]")
            .finish()
    }
}

impl LocalKeychainBackend {
    pub fn new(source: LocalKeySource) -> Result<Self, VaultError> {
        let kek = resolve_local_kek(&source)?;
        Ok(Self { kek })
    }

    fn context_aad(kek_ref: &str, context: &BTreeMap<String, String>) -> Vec<u8> {
        let mut hasher = Sha256::new();
        hasher.update(kek_ref.as_bytes());
        hasher.update([0]);
        for (k, v) in context {
            hasher.update((k.len() as u32).to_be_bytes());
            hasher.update(k.as_bytes());
            hasher.update((v.len() as u32).to_be_bytes());
            hasher.update(v.as_bytes());
        }
        hasher.finalize().to_vec()
    }
}

#[async_trait]
impl SecretsBackend for LocalKeychainBackend {
    fn backend_id(&self) -> &'static str {
        "local-keychain"
    }

    async fn wrap_dek(
        &self,
        kek_ref: &str,
        plaintext_dek: &PlaintextDek,
        context: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>, VaultError> {
        let cipher = XChaCha20Poly1305::new_from_slice(&*self.kek)
            .map_err(|e| VaultError::Crypto(format!("local kek init: {e}")))?;
        let nonce: [u8; 24] = rand::random();
        let aad = Self::context_aad(kek_ref, context);
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext_dek.as_bytes(),
                    aad: &aad,
                },
            )
            .map_err(|e| VaultError::Crypto(format!("local wrap_dek: {e}")))?;
        let mut out = Vec::with_capacity(24 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    async fn unwrap_dek(
        &self,
        kek_ref: &str,
        wrapped_dek: &[u8],
        context: &BTreeMap<String, String>,
    ) -> Result<PlaintextDek, VaultError> {
        if wrapped_dek.len() < 24 + 16 {
            return Err(VaultError::WrongKey);
        }
        let (nonce, ct) = wrapped_dek.split_at(24);
        let cipher = XChaCha20Poly1305::new_from_slice(&*self.kek)
            .map_err(|e| VaultError::Crypto(format!("local kek init: {e}")))?;
        let aad = Self::context_aad(kek_ref, context);
        let plain = Zeroizing::new(
            cipher
                .decrypt(XNonce::from_slice(nonce), Payload { msg: ct, aad: &aad })
                .map_err(|_| VaultError::WrongKey)?,
        );
        if plain.len() != 32 {
            return Err(VaultError::WrongKey);
        }
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&plain);
        let dek = PlaintextDek::from_bytes(bytes);
        zeroize::Zeroize::zeroize(&mut bytes);
        Ok(dek)
    }

    async fn destroy_key(&self, _kek_ref: &str, _key_id: Uuid) -> Result<(), VaultError> {
        // Local edition shreds the wrapped DEK row + writes S3/local tombstone via Erasure service (R1).
        Ok(())
    }
}

fn resolve_local_kek(source: &LocalKeySource) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    match source {
        LocalKeySource::RawKek(k) => Ok(k.clone()),
        LocalKeySource::Passphrase {
            passphrase,
            salt_path,
        } => derive_argon2id_kek(passphrase.expose_secret().as_bytes(), salt_path),
        LocalKeySource::KeychainOrPassphrase {
            service,
            account,
            passphrase,
            salt_path,
        } => {
            if let Ok(entry) = keyring::Entry::new(service, account) {
                match entry.get_password() {
                    Ok(hex_key) => return decode_hex_32(&hex_key),
                    Err(keyring::Error::NoEntry) => {
                        let mut key = Zeroizing::new([0u8; 32]);
                        rand::thread_rng().fill_bytes(&mut *key);
                        let hex_str = Zeroizing::new(hex::encode(*key));
                        if entry.set_password(&hex_str).is_ok() {
                            return Ok(key);
                        }
                    }
                    Err(_) => {}
                }
            }
            if let Some(pass) = passphrase {
                return derive_argon2id_kek(pass.expose_secret().as_bytes(), salt_path);
            }
            Err(VaultError::BackendUnavailable(
                "OS keychain unavailable and no passphrase fallback provided".into(),
            ))
        }
    }
}

fn decode_hex_32(hex_str: &str) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    let bytes = Zeroizing::new(hex::decode(hex_str.trim()).map_err(|_| VaultError::WrongKey)?);
    if bytes.len() != 32 {
        return Err(VaultError::WrongKey);
    }
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&bytes);
    Ok(out)
}

fn derive_argon2id_kek(
    passphrase: &[u8],
    salt_path: &Path,
) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    let salt = load_or_create_salt(salt_path)?;
    let params = Params::new(
        ARGON2_MEMORY_KIB,
        ARGON2_ITERATIONS,
        ARGON2_PARALLELISM,
        Some(32),
    )
    .map_err(|e| VaultError::Crypto(format!("argon2 params: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(passphrase, &salt, &mut *out)
        .map_err(|e| VaultError::Crypto(format!("argon2 hash: {e}")))?;
    Ok(out)
}

fn load_or_create_salt(salt_path: &Path) -> Result<[u8; 16], VaultError> {
    if salt_path.exists() {
        let bytes = fs::read(salt_path).map_err(|e| {
            VaultError::BackendUnavailable(format!("read salt {}: {e}", salt_path.display()))
        })?;
        if bytes.len() != 16 {
            return Err(VaultError::WrongKey);
        }
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&bytes);
        return Ok(salt);
    }
    if let Some(parent) = salt_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| VaultError::BackendUnavailable(format!("create salt dir: {e}")))?;
    }
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    fs::write(salt_path, salt).map_err(|e| {
        VaultError::BackendUnavailable(format!("write salt {}: {e}", salt_path.display()))
    })?;
    Ok(salt)
}

/// Configuration for [`AwsKmsBackend`].
#[derive(Clone)]
pub struct AwsKmsConfig {
    pub region: String,
    pub endpoint_url: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    pub session_token: Option<String>,
}

impl fmt::Debug for AwsKmsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsKmsConfig")
            .field("region", &self.region)
            .field("endpoint_url", &self.endpoint_url)
            .field(
                "access_key_id",
                &self.access_key_id.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "secret_access_key",
                &self.secret_access_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Hosted AWS KMS backend using `aws-sdk-kms` over a `reqwest` (`rustls` TLS 1.3 + `ring`) HTTP client.
#[derive(Clone)]
pub struct AwsKmsBackend {
    client: aws_sdk_kms::Client,
}

impl fmt::Debug for AwsKmsBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsKmsBackend").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
struct ReqwestConnector {
    client: reqwest::Client,
}

impl HttpConnector for ReqwestConnector {
    fn call(&self, request: HttpRequest) -> HttpConnectorFuture {
        let client = self.client.clone();
        HttpConnectorFuture::new(async move {
            let http_req = request.try_into_http1x().map_err(|e| {
                ConnectorError::user(Box::new(std::io::Error::other(format!(
                    "convert smithy request: {e}"
                ))))
            })?;
            let (parts, body) = http_req.into_parts();
            let body_bytes = body.bytes().unwrap_or_default().to_vec();
            let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
                .map_err(|e| ConnectorError::user(Box::new(e)))?;
            let mut builder = client.request(method, parts.uri.to_string());
            for (k, v) in &parts.headers {
                builder = builder.header(k.as_str(), v.as_bytes());
            }
            let resp = builder
                .body(body_bytes)
                .send()
                .await
                .map_err(|e| ConnectorError::io(Box::new(e)))?;

            let status = http::StatusCode::from_u16(resp.status().as_u16())
                .map_err(|e| ConnectorError::other(Box::new(e), None))?;
            let mut resp_builder = http::Response::builder().status(status);
            for (k, v) in resp.headers() {
                resp_builder = resp_builder.header(k.as_str(), v.as_bytes());
            }
            let resp_bytes = resp
                .bytes()
                .await
                .map_err(|e| ConnectorError::io(Box::new(e)))?;
            let http_resp = resp_builder
                .body(SdkBody::from(resp_bytes))
                .map_err(|e| ConnectorError::other(Box::new(e), None))?;
            SmithyResponse::try_from(http_resp)
                .map_err(|e| ConnectorError::other(Box::new(e), None))
        })
    }
}

pub fn build_smithy_reqwest_http_client() -> Result<SharedHttpClient, VaultError> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls_cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| VaultError::BackendUnavailable(format!("tls13 config: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();

    let reqwest_client = reqwest::Client::builder()
        .use_preconfigured_tls(tls_cfg)
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| VaultError::BackendUnavailable(format!("build reqwest client: {e}")))?;
    let connector = Arc::new(ReqwestConnector {
        client: reqwest_client,
    });
    Ok(http_client_fn(move |_settings, _components| {
        SharedHttpConnector::new((*connector).clone())
    }))
}

impl AwsKmsBackend {
    pub fn new(cfg: AwsKmsConfig) -> Result<Self, VaultError> {
        let http_client = build_smithy_reqwest_http_client()?;
        let mut builder = aws_sdk_kms::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new(cfg.region))
            .http_client(http_client);

        if let Some(ep) = cfg.endpoint_url {
            builder = builder.endpoint_url(ep);
        }
        if let (Some(ak), Some(sk)) = (cfg.access_key_id, cfg.secret_access_key) {
            builder = builder.credentials_provider(Credentials::new(
                ak,
                sk,
                cfg.session_token,
                None,
                "uggla-vault-static",
            ));
        }

        let client = aws_sdk_kms::Client::from_conf(builder.build());
        Ok(Self { client })
    }
}

#[async_trait]
impl SecretsBackend for AwsKmsBackend {
    fn backend_id(&self) -> &'static str {
        "aws-kms"
    }

    async fn wrap_dek(
        &self,
        kek_ref: &str,
        plaintext_dek: &PlaintextDek,
        context: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>, VaultError> {
        let mut req = self
            .client
            .encrypt()
            .key_id(kek_ref)
            .plaintext(Blob::new(plaintext_dek.as_bytes().as_slice()));
        for (k, v) in context {
            req = req.encryption_context(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| VaultError::BackendUnavailable(format!("kms encrypt failed: {e}")))?;
        let blob = resp.ciphertext_blob().ok_or_else(|| {
            VaultError::BackendUnavailable("kms encrypt returned empty ciphertext".into())
        })?;
        Ok(blob.as_ref().to_vec())
    }

    async fn unwrap_dek(
        &self,
        kek_ref: &str,
        wrapped_dek: &[u8],
        context: &BTreeMap<String, String>,
    ) -> Result<PlaintextDek, VaultError> {
        let mut req = self
            .client
            .decrypt()
            .key_id(kek_ref)
            .ciphertext_blob(Blob::new(wrapped_dek));
        for (k, v) in context {
            req = req.encryption_context(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| VaultError::BackendUnavailable(format!("kms decrypt failed: {e}")))?;
        let plain = resp.plaintext().ok_or_else(|| {
            VaultError::BackendUnavailable("kms decrypt returned empty plaintext".into())
        })?;
        let bytes_ref = plain.as_ref();
        if bytes_ref.len() != 32 {
            return Err(VaultError::WrongKey);
        }
        let mut raw = [0u8; 32];
        raw.copy_from_slice(bytes_ref);
        let dek = PlaintextDek::from_bytes(raw);
        zeroize::Zeroize::zeroize(&mut raw);
        Ok(dek)
    }

    async fn destroy_key(&self, kek_ref: &str, key_id: Uuid) -> Result<(), VaultError> {
        // Verify KMS reachability (fail-closed if KMS is unreachable during erasure).
        // Per R1/R2, DEK destruction shreds the wrapped DEK row + writes the S3 Object Lock tombstone;
        // shared org/platform CMKs are never scheduled for deletion during single-subject erasure.
        self.client
            .describe_key()
            .key_id(kek_ref)
            .send()
            .await
            .map_err(|e| {
                VaultError::BackendUnavailable(format!(
                    "kms describe_key failed while destroying DEK {key_id}: {e}"
                ))
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_hex_32_accepts_exactly_32_bytes_and_trims() {
        let bytes: [u8; 32] = std::array::from_fn(|i| i as u8 + 1);
        let hex_str = hex::encode(bytes);
        assert_eq!(*decode_hex_32(&hex_str).unwrap(), bytes);
        assert_eq!(*decode_hex_32(&format!("  {hex_str}\n")).unwrap(), bytes);

        for bad in [
            hex::encode(&bytes[..31]),
            hex::encode([bytes.as_slice(), &[0]].concat()),
            String::new(),
            "not hex".to_string(),
            format!("{hex_str}zz"),
        ] {
            assert!(
                matches!(decode_hex_32(&bad), Err(VaultError::WrongKey)),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn salt_is_created_with_its_directories_then_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/deeper/vault.salt");

        // The parent directories do not exist yet: they have to be created.
        let salt = load_or_create_salt(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), salt.to_vec());
        assert_ne!(salt, [0u8; 16]);
        assert_ne!(salt, [1u8; 16]);
        assert_eq!(load_or_create_salt(&path).unwrap(), salt);

        // An existing salt is returned as it is on disk.
        fs::write(&path, [9u8; 16]).unwrap();
        assert_eq!(load_or_create_salt(&path).unwrap(), [9u8; 16]);

        // A salt of the wrong size is an error, not something to pad or truncate.
        fs::write(&path, [9u8; 15]).unwrap();
        assert!(matches!(
            load_or_create_salt(&path),
            Err(VaultError::WrongKey)
        ));
    }
}
