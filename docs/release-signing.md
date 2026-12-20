# Release Signing & Provenance

How Uggla releases are built, signed and verified (Constitution Principle IX). The workflow is
`.github/workflows/release.yml`; a `v*` tag publishes, a manual run is a dry run that builds and
install-tests everything without publishing.

## What a release contains

| Asset | Signed by | Verify with |
| --- | --- | --- |
| `uggla_<version>_amd64.deb` | release key (`.sig`), SHA-256 (`.sha256`), build provenance | `openssl dgst`, `sha256sum -c`, `gh attestation verify` |
| `uggla-local-<version>-linux-x86_64.tar.gz` | release key (`.sig`); inside, `SHA256SUMS` + `SHA256SUMS.sig` checked by `install.sh` | `openssl dgst`, `install.sh --pubkey` |
| `Uggla_<version>_x64-setup.exe`, `Uggla_<version>_x64_en-US.msi` | Azure Trusted Signing when configured (see windows.md section 9); SHA-256 (`.sha256`), build provenance | `sha256sum -c`, `gh attestation verify`, Windows file properties |
| `uggla-release.pub` | — | the public half of the release key |
| `sbom.cdx.json`, `sbom.spdx.json` | build provenance | `gh attestation verify` |
| Guest image `ghcr.io/<owner>/uggla-guest:<version>` | Sigstore Cosign, keyless | `cosign verify` |

Release versions come from `Cargo.toml` and must match the tag, the web app, the desktop config
and a `CHANGELOG.md` section (`scripts/check-version.sh`, run in CI and in the release). A version
with a hyphen (`0.1.0-beta.1`) is published as a GitHub pre-release.

## Gates before anything is signed

`verify-gates` runs formatting, Clippy, the workspace tests, `cargo-deny`, `cargo-audit`, Trivy,
signed-commit verification and the version check. Every later job needs it. `linux-packages` then
installs the built `.deb` on a clean Ubuntu 24.04 runner, waits for `/healthz` to report the
release version, stops the service (checking it drained), purges it, and does the same with the
tarball's `install.sh`. A package that does not install and serve is never published.

## The release key (tarball and `.deb`)

- An RSA-3072 or P-256 private key kept in the repository secret `UGGLA_RELEASE_SIGNING_KEY`
  (PEM). It never leaves the `linux-packages` job, which writes it to a `0600` temp file.
- A tag build without the secret fails: releases are never published unsigned. Dry runs without
  it build `--unsigned` bundles, which `install.sh` refuses unless given `--allow-unsigned`.
- `uggla-release.pub` is published with every release. Pin it out of band (for example in your
  configuration management) rather than trusting the copy next to the file you are checking.

Create a key:

```bash
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out uggla-release.key
gh secret set UGGLA_RELEASE_SIGNING_KEY < uggla-release.key
shred -u uggla-release.key   # keep an offline backup first
```

Verify a download:

```bash
sha256sum -c uggla_*_amd64.deb.sha256
openssl dgst -sha256 -verify uggla-release.pub \
  -signature uggla_*_amd64.deb.sig uggla_*_amd64.deb
```

## Build provenance and SBOMs

- SLSA build provenance for every asset via `actions/attest-build-provenance` (GitHub OIDC,
  `id-token: write`, `attestations: write`), produced on ephemeral GitHub-hosted runners.
- CycloneDX (`cargo-sbom`) and SPDX (Anchore Syft) SBOMs.
- Verification:
  ```bash
  gh attestation verify <artifact-path> --owner <org-or-user>
  ```

## The guest image (bot computers)

- Built once per release from `infra/docker/guest/Dockerfile`, pushed to GHCR and signed with
  **Sigstore Cosign keyless signing** (GitHub OIDC; no long-lived key).
- The release binary is built with `UGGLA_RELEASE_GUEST_IMAGE=<name>@sha256:<digest>`, so each
  Uggla release uses exactly that image. The server downloads it on first use, and only ever
  downloads images named by digest; a missing tag is reported instead of pulled.
- The Chromium version inside is recorded in the release notes.
- The GHCR package must be public for users to pull it without logging in.
- Verify:
  ```bash
  cosign verify ghcr.io/<owner>/uggla-guest@sha256:<digest> \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com \
    --certificate-identity-regexp '^https://github.com/<owner>/uggla/\.github/workflows/release\.yml@'
  ```

## Not yet (desktop and mobile)

There is no desktop app yet (spec 007), so there are no Windows or macOS installers and no
auto-updater. `tauri.conf.json` deliberately has no updater key or endpoint until real ones exist.
When they do:

- **macOS**: Developer ID Application & Installer certificates + `notarytool` notarization
  (hardware/HSM-backed release secrets).
- **Windows**: Authenticode EV / Azure Trusted Signing.
- **Updater**: Tauri updater with a minisign key generated for it, signed manifests and the
  downgrade/replay protection already in `apps/desktop/src-tauri/src/updater.rs`.
