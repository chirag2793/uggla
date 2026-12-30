//! Sandbox driver traits, host-guest CBOR protocol, container driver, egress proxy, and telemetry scrubber.

pub mod browser_logs;
#[cfg(feature = "driver")]
pub mod browser_output;
pub mod browser_qa;
#[cfg(feature = "driver")]
mod calls;
pub mod cdp;
pub mod child_env;
#[cfg(feature = "driver")]
pub mod computer;
#[cfg(feature = "driver")]
pub mod container;
pub mod derived_creds;
#[cfg(feature = "driver")]
pub mod driver;
#[cfg(feature = "driver")]
pub mod egress;
pub mod gpu;
#[cfg(feature = "driver")]
pub mod host_channel;
pub mod microvm_boot;
#[cfg(feature = "mux")]
pub mod mux;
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
