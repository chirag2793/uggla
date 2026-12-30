//! Addresses a bot must not reach, however it is talked into asking for them.
//!
//! The rest of the prompt-injection suite runs the real agent loop with a model that obeys
//! instructions planted in what it reads, and checks which actions asked the person:
//! `planted_in_a_page_…` in `crates/uggla-agent/tests/approval_promises.rs`, `planted_in_a_webhook_…`
//! in `automation_api.rs` and `planted_in_a_forwarded_message_…` in `chat_relay.rs`.

use std::net::IpAddr;

use uggla_sandbox::egress::is_denied_ip;

#[test]
fn metadata_loopback_and_wrapped_private_addresses_are_denied() {
    for raw in [
        "169.254.169.254",
        "127.0.0.1",
        "::1",
        "::ffff:169.254.169.254",
        "64:ff9b::169.254.169.254",
        "2002:a9fe:a9fe::1",
    ] {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(is_denied_ip(ip, &[]), "SSRF target {ip} must be denied");
    }
}
