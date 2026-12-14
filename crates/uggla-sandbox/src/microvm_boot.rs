//! What a microVM guest learns about itself at boot, and how it finds the host.
//!
//! A microVM has no network interface and no shared folder, so the host hands the guest its
//! sandbox id and start token on a small read-only block device (the "boot config drive"),
//! and the guest dials the host over vsock. Both ends share this module: the host driver
//! writes the drive, `sandboxd` reads it.
//!
//! The drive is a fixed-size raw image: a JSON object followed by zero bytes. Nothing on it is
//! executable and the guest never writes to it.

use serde::{Deserialize, Serialize};
use uggla_core::SandboxId;

/// vsock context id of the host, as seen from inside any guest (fixed by the vsock spec).
pub const HOST_CID: u32 = 2;
/// vsock port the guest dials for the control channel and its egress tunnels.
pub const CHANNEL_VSOCK_PORT: u32 = 10_240;
/// Size of the boot config drive. Block devices want whole sectors; one page is plenty.
pub const BOOT_CONFIG_BYTES: usize = 4096;
/// Version of the drive's layout. A guest refuses a drive it does not understand.
pub const BOOT_CONFIG_VERSION: u32 = 1;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicroVmBootConfig {
    pub version: u32,
    pub sandbox_id: SandboxId,
    /// Hex of the 32-byte start token the guest proves in its `Hello`.
    pub start_token_hex: String,
    pub host_cid: u32,
    pub channel_port: u32,
    /// Block device holding the bot's writable workspace (ext4), mounted at `/workspace`.
    pub workspace_device: String,
}

impl std::fmt::Debug for MicroVmBootConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicroVmBootConfig")
            .field("version", &self.version)
            .field("sandbox_id", &self.sandbox_id)
            .field("start_token_hex", &"[REDACTED]")
            .field("host_cid", &self.host_cid)
            .field("channel_port", &self.channel_port)
            .field("workspace_device", &self.workspace_device)
            .finish()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BootConfigError {
    #[error("boot config does not fit in {BOOT_CONFIG_BYTES} bytes")]
    TooLarge,
    #[error("boot config is not valid: {0}")]
    Invalid(String),
    #[error("boot config version {0} is not supported (expected {BOOT_CONFIG_VERSION})")]
    Version(u32),
}

impl MicroVmBootConfig {
    #[must_use]
    pub fn new(sandbox_id: SandboxId, start_token: &[u8; 32]) -> Self {
        Self {
            version: BOOT_CONFIG_VERSION,
            sandbox_id,
            start_token_hex: hex::encode(start_token),
            host_cid: HOST_CID,
            channel_port: CHANNEL_VSOCK_PORT,
            workspace_device: "/dev/vdb".into(),
        }
    }

    /// The drive image: JSON padded with zeros to [`BOOT_CONFIG_BYTES`].
    pub fn encode(&self) -> Result<Vec<u8>, BootConfigError> {
        let mut out =
            serde_json::to_vec(self).map_err(|e| BootConfigError::Invalid(e.to_string()))?;
        if out.len() >= BOOT_CONFIG_BYTES {
            return Err(BootConfigError::TooLarge);
        }
        out.resize(BOOT_CONFIG_BYTES, 0);
        Ok(out)
    }

    /// Reads a drive image (or its first bytes) back. Trailing zeros are ignored.
    pub fn decode(raw: &[u8]) -> Result<Self, BootConfigError> {
        let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
        let cfg: Self = serde_json::from_slice(&raw[..end])
            .map_err(|e| BootConfigError::Invalid(e.to_string()))?;
        if cfg.version != BOOT_CONFIG_VERSION {
            return Err(BootConfigError::Version(cfg.version));
        }
        cfg.start_token()?;
        Ok(cfg)
    }

    pub fn start_token(&self) -> Result<[u8; 32], BootConfigError> {
        hex::decode(self.start_token_hex.trim())
            .ok()
            .and_then(|v| <[u8; 32]>::try_from(v).ok())
            .ok_or_else(|| BootConfigError::Invalid("start token must be 64 hex chars".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_a_padded_drive_image() {
        let id = SandboxId::new();
        let cfg = MicroVmBootConfig::new(id, &[9u8; 32]);
        let img = cfg.encode().unwrap();
        assert_eq!(img.len(), BOOT_CONFIG_BYTES);
        let back = MicroVmBootConfig::decode(&img).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(back.start_token().unwrap(), [9u8; 32]);
        assert_eq!(back.host_cid, HOST_CID);
    }

    #[test]
    fn refuses_other_versions_bad_tokens_and_garbage() {
        let mut cfg = MicroVmBootConfig::new(SandboxId::new(), &[1u8; 32]);
        cfg.version = 2;
        let img = cfg.encode().unwrap();
        assert_eq!(
            MicroVmBootConfig::decode(&img),
            Err(BootConfigError::Version(2))
        );
        let mut cfg = MicroVmBootConfig::new(SandboxId::new(), &[1u8; 32]);
        cfg.start_token_hex = "abcd".into();
        assert!(MicroVmBootConfig::decode(&cfg.encode().unwrap()).is_err());
        assert!(MicroVmBootConfig::decode(&[0u8; 16]).is_err());
        assert!(MicroVmBootConfig::decode(b"not json").is_err());
    }

    #[test]
    fn debug_never_shows_the_token() {
        let cfg = MicroVmBootConfig::new(SandboxId::new(), &[0xab; 32]);
        assert!(!format!("{cfg:?}").contains("abab"));
    }
}
