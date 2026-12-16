use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use secrecy::SecretString;
use tempfile::tempdir;
use uggla_core::{OrgId, SubjectId};
use uggla_vault::{
    DekEnvelope, DekScope, DekState, LocalKeySource, LocalKeychainBackend, PlaintextDek,
    SecretBytes, SecretsBackend, VaultError, generate_dek, open_with_dek, seal_with_dek,
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

#[test]
fn envelope_roundtrip_wrong_key_aad_and_nonce_uniqueness() {
    let dek_a = generate_dek();
    let dek_b = generate_dek();
    let key_id = Uuid::new_v4();
    let aad = b"org:123|secret:login";
    let canary = b"CANARY_SECRET_VALUE_991122";

    let env1 = seal_with_dek(&dek_a, key_id, aad, canary).expect("seal 1");
    let env2 = seal_with_dek(&dek_a, key_id, aad, canary).expect("seal 2");

    // Nonce uniqueness across encryptions of identical plaintext
    assert_ne!(env1.nonce, env2.nonce);
    assert_ne!(env1.ciphertext, env2.ciphertext);

    let mut nonces = HashSet::new();
    for _ in 0..256 {
        let e = seal_with_dek(&dek_a, key_id, aad, b"test").unwrap();
        assert!(nonces.insert(e.nonce), "duplicate XNonce detected");
    }

    // Round-trip via binary encoding
    let wire = env1.to_bytes();
    let decoded = uggla_vault::Envelope::from_bytes(&wire).expect("decode envelope");
    let opened = open_with_dek(&dek_a, aad, &decoded).expect("open valid");
    assert_eq!(opened.expose_bytes(), canary);

    // Wrong DEK fails closed
    assert!(matches!(
        open_with_dek(&dek_b, aad, &decoded),
        Err(VaultError::WrongKey)
    ));

    // Wrong AAD fails closed
    assert!(matches!(
        open_with_dek(&dek_a, b"org:other|secret:login", &decoded),
        Err(VaultError::WrongKey)
    ));

    // Tampered ciphertext fails closed
    let mut tampered = decoded.clone();
    tampered.ciphertext[0] ^= 0xFF;
    assert!(matches!(
        open_with_dek(&dek_a, aad, &tampered),
        Err(VaultError::WrongKey)
    ));
}

#[test]
fn zeroize_and_debug_redaction_on_vault_types() {
    let canary_secret = "CANARY_SECRET_XYZ_001";
    let canary_pass = "CANARY_ARGON2_PASS_002";

    let dek = PlaintextDek::from_bytes([0xABu8; 32]);
    let dek_dbg = format!("{dek:?}");
    assert!(dek_dbg.contains("REDACTED"));
    // 0xAB is 171. Look for the byte pattern a leaked array would print, not the bare number.
    assert!(!dek_dbg.contains("171, 171"));

    let sec = SecretBytes::from_vec(canary_secret.as_bytes().to_vec());
    let sec_dbg = format!("{sec:?}");
    assert!(sec_dbg.contains("REDACTED"));
    assert!(!sec_dbg.contains(canary_secret));

    let env_rec = DekEnvelope {
        key_id: Uuid::new_v4(),
        org_id: OrgId::new(),
        scope: DekScope::Subject(SubjectId::new()),
        wrapped_dek: vec![0xCD; 64],
        kek_ref: "local://kek".into(),
        state: DekState::Active,
        created_at: chrono::Utc::now(),
        shredded_at: None,
    };
    let env_dbg = format!("{env_rec:?}");
    assert!(env_dbg.contains("REDACTED"));
    // 0xCD is 205. The Debug output also holds a random Uuid and a timestamp, which can contain a
    // bare "205" by chance, so look for the byte pattern a leaked Vec<u8> would print.
    assert!(!env_dbg.contains("205, 205"));

    let src = LocalKeySource::Passphrase {
        passphrase: SecretString::from(canary_pass.to_string()),
        salt_path: PathBuf::from("/tmp/vault.salt"),
    };
    let src_dbg = format!("{src:?}");
    assert!(src_dbg.contains("REDACTED"));
    assert!(!src_dbg.contains(canary_pass));

    let mut raw = canary_secret.as_bytes().to_vec();
    raw.zeroize();
    assert!(raw.iter().all(|&b| b == 0));
}

#[tokio::test]
async fn local_argon2id_backend_wrap_unwrap_and_wrong_passphrase() {
    let dir = tempdir().unwrap();
    let salt_path = dir.path().join("vault_kek.salt");

    let backend = LocalKeychainBackend::new(LocalKeySource::Passphrase {
        passphrase: SecretString::from("correct-vault-passphrase".to_string()),
        salt_path: salt_path.clone(),
    })
    .expect("init local backend");

    let dek = generate_dek();
    let mut ctx = BTreeMap::new();
    ctx.insert("org_id".into(), OrgId::new().to_string());
    ctx.insert("scope".into(), "subject".into());

    let wrapped = backend
        .wrap_dek("local://default", &dek, &ctx)
        .await
        .expect("wrap");
    let unwrapped = backend
        .unwrap_dek("local://default", &wrapped, &ctx)
        .await
        .expect("unwrap");
    assert_eq!(unwrapped.as_bytes(), dek.as_bytes());

    // Wrong context fails closed
    let mut wrong_ctx = ctx.clone();
    wrong_ctx.insert("scope".into(), "org".into());
    assert!(matches!(
        backend
            .unwrap_dek("local://default", &wrapped, &wrong_ctx)
            .await,
        Err(VaultError::WrongKey)
    ));

    // Wrong passphrase fails closed
    let wrong_backend = LocalKeychainBackend::new(LocalKeySource::Passphrase {
        passphrase: SecretString::from("wrong-vault-passphrase".to_string()),
        salt_path,
    })
    .expect("init wrong backend");
    assert!(matches!(
        wrong_backend
            .unwrap_dek("local://default", &wrapped, &ctx)
            .await,
        Err(VaultError::WrongKey)
    ));

    // Raw key backend also roundtrips
    let raw_backend =
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x55u8; 32])))
            .expect("init raw backend");
    let w2 = raw_backend
        .wrap_dek("local://raw", &dek, &ctx)
        .await
        .unwrap();
    let u2 = raw_backend
        .unwrap_dek("local://raw", &w2, &ctx)
        .await
        .unwrap();
    assert_eq!(u2.as_bytes(), dek.as_bytes());

    // Exact Envelope::from_bytes length boundary (1 + 16 + 24 + 16 = 57 bytes for empty plaintext)
    let empty_sealed = uggla_vault::seal_with_dek(&dek, Uuid::new_v4(), b"aad", b"").unwrap();
    let encoded = empty_sealed.to_bytes();
    assert_eq!(encoded.len(), 57);
    assert!(uggla_vault::Envelope::from_bytes(&encoded).is_ok());
    assert!(matches!(
        uggla_vault::Envelope::from_bytes(&encoded[..56]),
        Err(VaultError::WrongKey)
    ));
}
