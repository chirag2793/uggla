//! Sandbox driver traits, host-guest CBOR protocol, container driver, egress proxy, and telemetry scrubber.

pub mod browser_logs;
#[cfg(feature = "driver")]
pub mod browser_output;
pub mod browser_qa;
pub mod cdp;
// The container driver and its host channel use Unix domain sockets, so they are Unix-only.
// Elsewhere a stand-in with the same API that can never be constructed keeps the host
// building: bot computers report themselves unavailable instead of running unsandboxed.
#[cfg(all(feature = "driver", unix))]
pub mod container;
#[cfg(all(feature = "driver", not(unix)))]
#[path = "container_unavailable.rs"]
pub mod container;
pub mod derived_creds;
#[cfg(feature = "driver")]
pub mod driver;
#[cfg(feature = "driver")]
pub mod egress;
pub mod gpu;
#[cfg(all(feature = "driver", unix))]
pub mod host_channel;
pub mod microvm_boot;
pub mod protocol;
pub mod seccomp_chromium;
#[cfg(feature = "driver")]
pub mod stream;
#[cfg(feature = "driver")]
pub mod telemetry;
pub mod term;

#[cfg(feature = "driver")]
pub mod drivers;
#[cfg(feature = "driver")]
pub mod guest_catalog;

pub const CORE_CRATE: &str = uggla_core::CRATE_NAME;
