#![no_main]
use libfuzzer_sys::fuzz_target;
use uggla_scheduler::triggers::webhook::verify_webhook_signature;

fuzz_target!(|data: &[u8]| {
    if let Ok(sig) = std::str::from_utf8(data) {
        // Once with a delivery id that is accepted, to get as far as the signature, and once with
        // the input as the id.
        for delivery in ["delivery-1", sig] {
            let _ = verify_webhook_signature(
                b"fuzz-secret",
                1_700_000_000,
                delivery,
                data,
                sig,
                1_700_000_010,
                300,
            );
        }
    }
});
