use std::fs;
use std::path::PathBuf;

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use uggla_memory::extract::{ExtractionSource, extract_candidate_fact};
use uggla_receipts::{CosignBundle, SignedReceipt, verify_cosign_bundle, verify_signed_receipt};
use uggla_scheduler::cron::CronSchedule;
use uggla_scheduler::events::AppEvent;
use uggla_scheduler::triggers::webhook::verify_webhook_signature;
use uggla_skills::bundle::SkillBundle;
use uggla_teach::recorder::RawTakeControlEvent;

fn corpus_dir(target: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("crates/uggla-scheduler/fuzz/corpus")
        .join(target)
}

fn fuzz_iterations() -> usize {
    std::env::var("UGGLA_FUZZ_ITERATIONS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(512)
}

fn mutate_bytes(rng: &mut StdRng, seed: &[u8]) -> Vec<u8> {
    let mut out = seed.to_vec();
    for _ in 0..rng.gen_range(1..=6) {
        if out.is_empty() || rng.gen_bool(0.25) {
            out.push(rng.r#gen());
        } else {
            let idx = rng.gen_range(0..out.len());
            out[idx] ^= rng.r#gen::<u8>().max(1);
        }
    }
    out
}

#[test]
fn fuzz_006_targets_never_panic_and_hold_security_invariants() {
    let mut rng = StdRng::seed_from_u64(0x0006_F022);
    let iters = fuzz_iterations();

    // 1. Webhook payloads + HMAC verification
    let wh_seed = fs::read(corpus_dir("webhook_payload").join("seed.json")).unwrap();
    for _ in 0..iters {
        let mut buf = mutate_bytes(&mut rng, &wh_seed);
        if buf.len() > 4096 {
            buf.truncate(4096);
        }
        let s = String::from_utf8_lossy(&buf);
        let _ =
            verify_webhook_signature(b"fuzz-key", 1_700_000_000, &s, &buf, &s, 1_700_000_005, 300);
    }

    // 2. Cron expressions
    let cron_seed = fs::read(corpus_dir("cron_expr").join("seed.txt")).unwrap();
    for _ in 0..iters {
        let buf = mutate_bytes(&mut rng, &cron_seed);
        let expr = String::from_utf8_lossy(&buf);
        if let Ok(sched) = CronSchedule::parse(&expr, "America/New_York") {
            let _ = sched.next_due(chrono::Utc::now());
        }
    }

    // 3. Skill bundle TOML parser
    let skill_seed = fs::read(corpus_dir("skill_bundle").join("seed.toml")).unwrap();
    for _ in 0..iters {
        let buf = mutate_bytes(&mut rng, &skill_seed);
        let raw = String::from_utf8_lossy(&buf);
        if let Ok(bundle) = SkillBundle::from_toml_str(&raw) {
            let g = bundle.effective_capability_grants();
            assert!(g.granted_tools.is_empty());
            assert!(g.granted_secrets.is_empty());
        }
    }

    // 4. Receipt JSON verifier
    let rec_seed = fs::read(corpus_dir("receipt_json").join("seed.json")).unwrap();
    let pk = [0xAAu8; 32];
    for _ in 0..iters {
        let buf = mutate_bytes(&mut rng, &rec_seed);
        if let Ok(r) = serde_json::from_slice::<SignedReceipt>(&buf) {
            let _ = verify_signed_receipt(&r, &pk);
        }
        if let Ok(b) = serde_json::from_slice::<CosignBundle>(&buf) {
            let _ = verify_cosign_bundle(&b, &pk);
        }
    }

    // 5. App event payloads (always tainted)
    let evt_seed = fs::read(corpus_dir("app_event").join("seed.json")).unwrap();
    for _ in 0..iters {
        let buf = mutate_bytes(&mut rng, &evt_seed);
        if let Ok(ev) = serde_json::from_slice::<AppEvent>(&buf) {
            let fact = extract_candidate_fact(&ev.summary, ExtractionSource::ExternalEvent, true);
            assert!(fact.quarantined);
        }
    }

    // 6. Teach recordings
    let teach_seed = fs::read(corpus_dir("teach_recording").join("seed.json")).unwrap();
    for _ in 0..iters {
        let buf = mutate_bytes(&mut rng, &teach_seed);
        let _ = serde_json::from_slice::<Vec<RawTakeControlEvent>>(&buf);
    }
}
