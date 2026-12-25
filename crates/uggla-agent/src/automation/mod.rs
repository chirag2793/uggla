//! Connects the 006 libraries (routines, receipts, memory, skills) to the running server.

pub(crate) mod api;
pub(crate) mod coworker;
pub(crate) mod events;
pub(crate) mod flow;
pub(crate) mod receipts;
pub(crate) mod relay;
pub(crate) mod review;
pub(crate) mod run_context;
pub(crate) mod scheduler;

use std::sync::Arc;

use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use uggla_core::OrgId;
use uggla_memory::{LocalHashEmbedder, MemoryPipeline};
use uggla_receipts::InMemoryReceiptKeyring;
use uuid::Uuid;
use zeroize::Zeroizing;

const EMBEDDING_DIM: usize = 256;

/// Keys and shared state for automation. The keys are derived from the same persistent
/// material as the approval signer, so receipts and webhook secrets survive a restart.
pub struct Automation {
    pub(crate) receipts: InMemoryReceiptKeyring,
    pub(crate) receipt_public_key: [u8; 32],
    pub(crate) receipt_key_id: String,
    webhook_root: Zeroizing<[u8; 32]>,
    pub(crate) memory: Mutex<MemoryPipeline>,
}

fn derive_key(label: &[u8], material: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(
        Sha256::new()
            .chain_update(label)
            .chain_update(material)
            .finalize()
            .into(),
    )
}

impl Automation {
    #[must_use]
    pub fn derive(material: &[u8; 32]) -> Self {
        let seed = derive_key(b"uggla-receipt-signer-v1", material);
        let verifying = ed25519_public(&seed);
        let key_id = format!("receipt-{}", hex::encode(&verifying[..8]));
        Self {
            receipts: InMemoryReceiptKeyring::from_secret_seed(key_id.clone(), *seed),
            receipt_public_key: verifying,
            receipt_key_id: key_id,
            webhook_root: derive_key(b"uggla-webhook-root-v1", material),
            memory: Mutex::new(MemoryPipeline::new(Arc::new(LocalHashEmbedder::new(
                EMBEDDING_DIM,
            )))),
        }
    }

    /// Keys that last as long as this process, for routers built without persistent keys.
    #[must_use]
    pub fn ephemeral() -> Self {
        let mut material = Zeroizing::new([0u8; 32]);
        rand::thread_rng().fill_bytes(&mut *material);
        Self::derive(&material)
    }

    /// The secret a caller signs webhook deliveries with. Derived, so nothing is stored.
    pub(crate) fn webhook_secret(&self, org_id: OrgId, routine_id: Uuid) -> Zeroizing<String> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*self.webhook_root)
            .expect("32-byte key is valid");
        mac.update(org_id.as_uuid().as_bytes());
        mac.update(routine_id.as_bytes());
        Zeroizing::new(hex::encode(mac.finalize().into_bytes()))
    }
}

fn ed25519_public(seed: &[u8; 32]) -> [u8; 32] {
    InMemoryReceiptKeyring::from_secret_seed("probe", *seed)
        .verifying_key_bytes("probe")
        .expect("the key was just inserted")
}

/// A stable id for something derived from other ids, so a repeat finds the same row.
pub(crate) fn derived_id(domain: &[u8], parts: &[&[u8]]) -> Uuid {
    let mut hasher = Sha256::new().chain_update(domain);
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}

/// Text somebody else wrote, marked so that the model does not take it for the person's words.
pub(crate) fn external(source: &str, text: &str) -> String {
    let source = source.replace(['"', '<', '>', '\n'], "'");
    let text = text.replace("</external_event", "<\\/external_event");
    format!("<external_event source=\"{source}\" trust=\"untrusted\">\n{text}\n</external_event>")
}

pub use relay::run_relays_once;

/// One pass of the background loop: due schedules, retries, expired approvals, queued
/// fires and, when asked, connected apps. The server calls this on a timer.
pub async fn run_due_work(
    state: &crate::api::ApiState,
    gov: &Arc<crate::api::GovernanceHandles>,
    poll_events: bool,
) {
    scheduler::tick(state, gov, poll_events).await;
}
