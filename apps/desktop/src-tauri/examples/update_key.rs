//! Release tooling for the Windows self-update (run by the release pipeline, or once by the owner
//! to create the key).
//!
//!   cargo run -p uggla-desktop --example update_key -- generate
//!       Prints a new update key pair: the SECRET (keep it in the repository secret
//!       UGGLA_UPDATE_SIGNING_KEY) and the PUBLIC half (the repository variable UGGLA_UPDATE_PUBKEY).
//!
//!   UGGLA_UPDATE_SIGNING_KEY=<secret hex> cargo run -p uggla-desktop --example update_key -- \
//!       sign --version 0.1.0-beta.4 --repo owner/uggla --nsis <setup.exe> --msi <file.msi> --out update-windows.json
//!       Writes the signed feed the app reads.

use std::path::PathBuf;

use chrono::Utc;
use ed25519_dalek::SigningKey;
use rand::RngCore as _;
use sha2::{Digest as _, Sha256};
use uggla_desktop::updater::{UpdateManifest, sign_update_manifest};
use uggla_store::UpdateChannel;

fn arg(args: &[String], name: &str) -> Result<String, String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .ok_or_else(|| format!("missing {name}"))
}

fn manifest_json(
    key: &SigningKey,
    version: &str,
    base: &str,
    file: &PathBuf,
) -> Result<serde_json::Value, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("file name")?;
    let manifest = sign_update_manifest(
        UpdateManifest {
            version: version.to_string(),
            channel: UpdateChannel::Beta,
            pub_date: Utc::now(),
            url: format!("{base}/{name}"),
            sha256: Sha256::digest(&bytes).into(),
            signature: vec![],
        },
        key,
    );
    Ok(serde_json::json!({
        "version": manifest.version,
        "channel": manifest.channel.as_db_str(),
        "pub_date": manifest.pub_date,
        "url": manifest.url,
        "sha256": hex::encode(manifest.sha256),
        "signature": hex::encode(&manifest.signature),
    }))
}

fn run() -> Result<(), String> {
    // nosemgrep: rust.lang.security.args.args -- release tooling run by the owner or CI, not a security decision.
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("generate") => {
            let mut seed = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut seed);
            let key = SigningKey::from_bytes(&seed);
            println!(
                "SECRET (repository secret UGGLA_UPDATE_SIGNING_KEY): {}",
                hex::encode(seed)
            );
            println!(
                "PUBLIC (repository variable UGGLA_UPDATE_PUBKEY):     {}",
                hex::encode(key.verifying_key().to_bytes())
            );
            Ok(())
        }
        Some("sign") => {
            let seed_hex = std::env::var("UGGLA_UPDATE_SIGNING_KEY")
                .map_err(|_| "UGGLA_UPDATE_SIGNING_KEY is not set".to_string())?;
            let seed: [u8; 32] = hex::decode(seed_hex.trim())
                .map_err(|_| "the signing key is not hex")?
                .try_into()
                .map_err(|_| "the signing key must be 32 bytes")?;
            let key = SigningKey::from_bytes(&seed);
            let version = arg(&args, "--version")?;
            // Normally this project's release downloads; a test may name another address.
            let base = arg(&args, "--base-url").unwrap_or_else(|_| {
                format!(
                    "https://github.com/{}/releases/download/v{version}",
                    arg(&args, "--repo").unwrap_or_default()
                )
            });
            let feed = serde_json::json!({
                "nsis": manifest_json(&key, &version, &base, &PathBuf::from(arg(&args, "--nsis")?))?,
                "msi": manifest_json(&key, &version, &base, &PathBuf::from(arg(&args, "--msi")?))?,
            });
            std::fs::write(
                arg(&args, "--out")?,
                serde_json::to_vec_pretty(&feed).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        }
        _ => Err(
            "usage: update_key generate | sign --version V --repo O/R --nsis F --msi F --out F"
                .into(),
        ),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("update_key: {e}");
        std::process::exit(2);
    }
}
