use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .to_path_buf()
}

#[test]
fn release_workflow_requires_gates_before_attestation_sboms_and_publish() {
    let root = repo_root();
    let release =
        fs::read_to_string(root.join(".github/workflows/release.yml")).expect("read release.yml");
    let signing_doc =
        fs::read_to_string(root.join("docs/release-signing.md")).expect("read release-signing.md");

    assert!(release.contains("actions/attest-build-provenance"));
    assert!(release.contains("cargo sbom --output-format cyclone_dx_json_1_4"));
    assert!(release.contains("spdx-json"));
    assert!(release.contains("needs: [verify-gates]"));
    // Publishing waits for every package, the Windows installers included.
    assert!(release.contains(
        "needs: [verify-gates, guest-image, linux-packages, build-and-attest, vm-matrix, windows-installers]"
    ));
    // The Windows installers are installed and uninstalled on a clean runner before release,
    // and are never published unsigned unless the owner says so.
    assert!(release.contains("scripts/windows/smoke-test.ps1"));
    assert!(release.contains("UGGLA_ALLOW_UNSIGNED_WINDOWS"));
    // Updating is mandatory: the release builds the public key in, signs the feed and publishes it.
    assert!(release.contains("UGGLA_UPDATE_PUBKEY"));
    assert!(release.contains("UGGLA_UPDATE_SIGNING_KEY"));
    assert!(release.contains("update-windows.json"));
    // A release is only published signed, and its packages are installed and run first.
    assert!(release.contains("UGGLA_RELEASE_SIGNING_KEY is not set; a release must be signed"));
    assert!(release.contains("sudo apt-get install -y ./dist-out/uggla_*.deb"));
    assert!(release.contains("scripts/check-version.sh"));
    assert!(release.contains("cosign sign"));
    assert!(signing_doc.contains("gh attestation verify"));
}
