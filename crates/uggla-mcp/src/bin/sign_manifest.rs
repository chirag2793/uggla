//! CLI tool for signing, countersigning, verifying, and rotating trust roots for
//! connector manifests (`sign-manifest`).

use std::fs;
use std::path::Path;
use std::process;

use chrono::Utc;
use ed25519_dalek::SigningKey;
use uggla_mcp::manifest::{
    ConnectorManifest, SignedManifestEnvelope, VerificationOutcome, countersign_manifest,
    sign_manifest, verify_manifest_signatures,
};
use uggla_store::TrustRootRecord;
use uuid::Uuid;

fn usage() -> ! {
    eprintln!(
        "Usage:
  sign-manifest sign --manifest <path> --key <hex-or-path> --key-id <uuid> --signer <name> [--seq <u64>] [--out <path>]
  sign-manifest countersign --envelope <path> --key <hex-or-path> --key-id <uuid> --signer <name> [--seq <u64>] [--out <path>]
  sign-manifest verify --envelope <path> --roots <path>
  sign-manifest rotate-root --roots <path> --old-id <uuid> --new-id <uuid> --new-name <name> --new-pubkey <hex> [--out <path>]"
    );
    process::exit(2);
}

fn flag_val(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn req_flag(args: &[String], name: &str) -> String {
    flag_val(args, name).unwrap_or_else(|| {
        eprintln!("missing required flag {name}");
        usage();
    })
}

fn load_signing_key(hex_or_path: &str) -> SigningKey {
    let raw_hex = if Path::new(hex_or_path).exists() {
        fs::read_to_string(hex_or_path)
            .expect("failed to read key file")
            .trim()
            .to_string()
    } else {
        hex_or_path.trim().to_string()
    };
    let bytes = hex::decode(raw_hex).expect("signing key must be 32-byte hex");
    let arr: [u8; 32] = bytes
        .try_into()
        .expect("signing key must be exactly 32 bytes");
    SigningKey::from_bytes(&arr)
}

fn write_output(out_path: Option<String>, content: &str) {
    match out_path {
        Some(path) => fs::write(path, content).expect("failed to write output file"),
        None => println!("{content}"),
    }
}

fn main() {
    // Flags for a command line tool; the program name is never read or trusted.
    // nosemgrep: rust.lang.security.args.args
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        usage();
    }
    let cmd = args[1].as_str();
    let rest = &args[2..];

    match cmd {
        "sign" => {
            let manifest_path = req_flag(rest, "--manifest");
            let key_arg = req_flag(rest, "--key");
            let key_id: Uuid = req_flag(rest, "--key-id")
                .parse()
                .expect("invalid --key-id UUID");
            let signer = req_flag(rest, "--signer");
            let seq: u64 = flag_val(rest, "--seq")
                .map(|s| s.parse().expect("invalid --seq u64"))
                .unwrap_or(1);
            let out = flag_val(rest, "--out");

            let raw = fs::read_to_string(&manifest_path).expect("failed to read manifest");
            let manifest = ConnectorManifest::from_toml_str(&raw).expect("invalid manifest");
            let digest = manifest.manifest_digest().expect("digest failed");
            let canonical_toml = String::from_utf8(manifest.canonical_bytes().expect("canonical"))
                .expect("utf8 canonical toml");
            let key = load_signing_key(&key_arg);
            let sig = sign_manifest(&manifest, &key, key_id, signer, seq, Utc::now())
                .expect("sign_manifest failed");

            let envelope = SignedManifestEnvelope {
                manifest_toml: canonical_toml,
                digest,
                signature: Some(sig),
                countersignature: None,
            };
            let json = serde_json::to_string_pretty(&envelope).expect("serialize envelope");
            write_output(out, &json);
        }
        "countersign" => {
            let env_path = req_flag(rest, "--envelope");
            let key_arg = req_flag(rest, "--key");
            let key_id: Uuid = req_flag(rest, "--key-id")
                .parse()
                .expect("invalid --key-id UUID");
            let signer = req_flag(rest, "--signer");
            let seq: u64 = flag_val(rest, "--seq")
                .map(|s| s.parse().expect("invalid --seq u64"))
                .unwrap_or(1);
            let out = flag_val(rest, "--out");

            let env_raw = fs::read_to_string(&env_path).expect("failed to read envelope");
            let mut envelope: SignedManifestEnvelope =
                serde_json::from_str(&env_raw).expect("invalid envelope json");
            let manifest = ConnectorManifest::from_toml_str(&envelope.manifest_toml)
                .expect("invalid manifest in envelope");
            let pub_sig = envelope
                .signature
                .as_ref()
                .expect("envelope must already contain publisher signature");
            let key = load_signing_key(&key_arg);
            let ctr =
                countersign_manifest(&manifest, pub_sig, &key, key_id, signer, seq, Utc::now())
                    .expect("countersign_manifest failed");
            envelope.countersignature = Some(ctr);
            let json = serde_json::to_string_pretty(&envelope).expect("serialize envelope");
            write_output(out, &json);
        }
        "verify" => {
            let env_path = req_flag(rest, "--envelope");
            let roots_path = req_flag(rest, "--roots");

            let env_raw = fs::read_to_string(&env_path).expect("failed to read envelope");
            let envelope: SignedManifestEnvelope =
                serde_json::from_str(&env_raw).expect("invalid envelope json");
            let roots_raw = fs::read_to_string(&roots_path).expect("failed to read trust roots");
            let roots: Vec<TrustRootRecord> =
                serde_json::from_str(&roots_raw).expect("invalid trust roots json");

            let manifest = ConnectorManifest::from_toml_str(&envelope.manifest_toml)
                .expect("invalid manifest");
            let outcome = verify_manifest_signatures(
                &manifest,
                envelope.signature.as_ref(),
                envelope.countersignature.as_ref(),
                &roots,
                Utc::now(),
            )
            .expect("verification failed");

            match outcome {
                VerificationOutcome::Verified {
                    digest,
                    publisher_key_id,
                    countersigner_key_id,
                    seq_or_version,
                } => {
                    println!(
                        "VERIFIED digest={} publisher_key={} countersigner_key={} seq={}",
                        hex::encode(digest),
                        publisher_key_id,
                        countersigner_key_id,
                        seq_or_version
                    );
                }
                VerificationOutcome::Unverified { digest } => {
                    println!("UNVERIFIED digest={}", hex::encode(digest));
                }
            }
        }
        "rotate-root" => {
            let roots_path = req_flag(rest, "--roots");
            let old_id: Uuid = req_flag(rest, "--old-id")
                .parse()
                .expect("invalid --old-id UUID");
            let new_id: Uuid = flag_val(rest, "--new-id")
                .map(|s| s.parse().expect("invalid --new-id UUID"))
                .unwrap_or_else(Uuid::new_v4);
            let new_name = req_flag(rest, "--new-name");
            let new_pubkey_hex = req_flag(rest, "--new-pubkey");
            let out = flag_val(rest, "--out").or_else(|| Some(roots_path.clone()));

            let pk_bytes = hex::decode(new_pubkey_hex.trim()).expect("invalid hex pubkey");
            if pk_bytes.len() != 32 {
                panic!("new public key must be 32 bytes");
            }

            let roots_raw = fs::read_to_string(&roots_path).expect("failed to read trust roots");
            let mut roots: Vec<TrustRootRecord> =
                serde_json::from_str(&roots_raw).expect("invalid trust roots json");
            let now = Utc::now();
            let old = roots
                .iter_mut()
                .find(|r| r.id == old_id && r.revoked_at.is_none())
                .expect("active old trust root not found");
            old.revoked_at = Some(now);

            roots.push(TrustRootRecord {
                id: new_id,
                name: new_name,
                public_key: pk_bytes,
                valid_from: now,
                revoked_at: None,
            });

            let json = serde_json::to_string_pretty(&roots).expect("serialize trust roots");
            write_output(out, &json);
        }
        _ => usage(),
    }
}
