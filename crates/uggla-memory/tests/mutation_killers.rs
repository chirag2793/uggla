//! Tests written to kill mutants that the nightly mutation run (cargo-mutants on `uggla-memory`)
//! reported as missed: the embedder, cosine similarity, hybrid ranking, text sanitising and the
//! pipeline's index bookkeeping. Numbers are checked against an independent calculation.

use std::sync::Arc;

use chrono::Utc;
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_memory::embed::{
    Embedder, LocalHashEmbedder, cosine_similarity, decode_embedding, encode_embedding,
};
use uggla_memory::extract::{
    ExtractionSource, contains_instruction_smuggling, extract_candidate_fact, sanitize_memory_text,
};
use uggla_memory::recall::rank_hybrid_memories;
use uggla_memory::store::MemoryPipeline;
use uggla_store::{BotRecord, BotState, MemoryStatus, OrgScope, Store, audit};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::{LocalKeySource, LocalKeychainBackend, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

const EPS: f32 = 1e-5;

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < EPS,
        "{what}: got {actual}, expected {expected}"
    );
}

// ---- LocalHashEmbedder -------------------------------------------------------------------

/// The embedding written out step by step: every word adds +1 or -1 at a hashed slot (the sign
/// comes from the hash), every three-letter window of the word adds 0.5 at its own slot, and
/// the result is scaled to length 1.
fn reference_embedding(text: &str, dim: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; dim];
    let lower = text.to_ascii_lowercase();
    for word in lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let d = Sha256::digest(word.as_bytes());
        let slot = u32::from_le_bytes([d[0], d[1], d[2], d[3]]) as usize % dim;
        v[slot] += if d[4] % 2 == 0 { 1.0 } else { -1.0 };
        for window in word.as_bytes().windows(3) {
            let t = Sha256::digest(window);
            let slot = u32::from_le_bytes([t[0], t[1], t[2], t[3]]) as usize % dim;
            v[slot] += 0.5;
        }
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

#[test]
fn embedder_reports_its_model_and_dimension() {
    let e = LocalHashEmbedder::new(64);
    assert_eq!(e.model_id(), "local-hash-trigram-v1");
    assert_eq!(e.dim(), 64);
    // Below the floor of 16 the dimension is raised to 16.
    assert_eq!(LocalHashEmbedder::new(4).dim(), 16);
    assert_eq!(LocalHashEmbedder::new(0).dim(), 16);
    assert_eq!(LocalHashEmbedder::new(16).dim(), 16);
}

#[tokio::test]
async fn text_without_words_embeds_to_the_zero_vector() {
    let e = LocalHashEmbedder::new(32);
    for text in ["", "   ", "!!! ... ---", "\n\t"] {
        assert_eq!(e.embed(text).await.unwrap(), vec![0.0f32; 32], "{text:?}");
    }
}

#[tokio::test]
async fn embeddings_match_the_reference_for_words_of_both_signs_and_trigrams() {
    for dim in [16usize, 64, 128] {
        let e = LocalHashEmbedder::new(dim);
        for text in [
            "a",
            "b",
            "go",
            "cat",
            "Hello, World hello",
            "the deploy region is Frankfurt",
            "Résumé of 2024 plans: alpha-beta gamma_delta",
            "x y z q r s t u v w",
        ] {
            let got = e.embed(text).await.unwrap();
            let want = reference_embedding(text, dim);
            assert_eq!(got.len(), dim);
            for (i, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_close(*g, *w, &format!("dim {dim}, {text:?}, slot {i}"));
            }
            let norm = got.iter().map(|x| x * x).sum::<f32>().sqrt();
            assert_close(norm, 1.0, "length of a non-empty embedding");
        }
    }
}

#[tokio::test]
async fn both_word_signs_occur_and_single_short_words_embed_to_plus_or_minus_one() {
    let e = LocalHashEmbedder::new(64);
    let (mut plus, mut minus) = (0, 0);
    for word in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"] {
        let got = e.embed(word).await.unwrap();
        let nonzero: Vec<f32> = got.iter().copied().filter(|x| *x != 0.0).collect();
        assert_eq!(nonzero.len(), 1, "{word}");
        let digest = Sha256::digest(word.as_bytes());
        let expected = if digest[4] & 1 == 0 { 1.0 } else { -1.0 };
        assert_close(nonzero[0], expected, word);
        if expected > 0.0 {
            plus += 1;
        } else {
            minus += 1;
        }
    }
    assert!(plus > 0 && minus > 0, "the sample must cover both signs");
}

#[tokio::test]
async fn embedding_is_case_insensitive_and_deterministic() {
    let e = LocalHashEmbedder::new(64);
    assert_eq!(
        e.embed("Hello World").await.unwrap(),
        e.embed("hello world").await.unwrap()
    );
    assert_eq!(
        e.embed("hello, world!").await.unwrap(),
        e.embed("hello world").await.unwrap()
    );
    assert_ne!(
        e.embed("hello world").await.unwrap(),
        e.embed("goodbye moon").await.unwrap()
    );
}

// ---- encode / decode / cosine ------------------------------------------------------------

#[test]
fn embedding_bytes_round_trip_exactly() {
    let v = [0.5f32, -2.0, 3.25, 0.0, 1.0e-3];
    let bytes = encode_embedding(&v);
    assert_eq!(bytes.len(), v.len() * 4);
    assert_eq!(&bytes[..4], &0.5f32.to_le_bytes());
    assert_eq!(decode_embedding(&bytes).unwrap(), v.to_vec());
    assert_eq!(decode_embedding(&[]).unwrap(), Vec::<f32>::new());
    assert!(decode_embedding(&[1, 2, 3]).is_err());
    assert!(decode_embedding(&[0; 5]).is_err());
}

#[test]
fn cosine_similarity_matches_the_formula() {
    let a = [1.0f32, 2.0, 3.0];
    let b = [4.0f32, 5.0, 6.0];
    let expected = 32.0 / ((14.0f32 * 77.0).sqrt());
    assert_close(cosine_similarity(&a, &b), expected, "general case");
    assert_close(cosine_similarity(&b, &a), expected, "symmetric");

    // Uneven lengths use the shared prefix; none shared means 0.
    assert_close(
        cosine_similarity(&[1.0, 2.0, 99.0], &[4.0, 5.0]),
        14.0 / (5.0f32.sqrt() * 41.0f32.sqrt()),
        "prefix",
    );
    assert_close(cosine_similarity(&[], &[1.0]), 0.0, "empty");

    // Length does not matter, only direction.
    assert_close(
        cosine_similarity(&[2.0, 4.0, 6.0], &a),
        1.0,
        "same direction, other length",
    );
    assert_close(cosine_similarity(&a, &[-1.0, -2.0, -3.0]), -1.0, "opposite");
    assert_close(
        cosine_similarity(&[3.0, 0.0], &[0.0, 4.0]),
        0.0,
        "orthogonal",
    );
    assert_close(
        cosine_similarity(&[3.0, 4.0], &[3.0, 4.0]),
        1.0,
        "identical",
    );
    assert_close(
        cosine_similarity(&[0.0, 0.0], &[1.0, 1.0]),
        0.0,
        "zero vector",
    );
    assert_close(
        cosine_similarity(&[1.0, 1.0], &[0.0, 0.0]),
        0.0,
        "zero vector, other side",
    );
    assert_close(
        cosine_similarity(&[3.0, 4.0], &[6.0, 8.0]),
        1.0,
        "unequal norms",
    );
    assert_close(
        cosine_similarity(&[1.0, 0.0], &[1.0, 1.0]),
        0.5f32.sqrt(),
        "45 degrees",
    );
}

// ---- hybrid ranking ----------------------------------------------------------------------

fn uid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

#[test]
fn ranking_scores_words_by_overlap_with_the_query() {
    let candidates = vec![
        (uid(3), "zzz unrelated".to_string(), None),
        (uid(2), "alpha gamma".to_string(), None),
        (uid(1), "Alpha, BETA!".to_string(), None),
    ];
    let ranked = rank_hybrid_memories("alpha beta", &[], &candidates, 10);
    let ids: Vec<Uuid> = ranked.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![uid(1), uid(2), uid(3)]);
    assert_close(ranked[0].score, 0.45, "both words");
    assert_close(ranked[1].score, 0.225, "one of two words");
    assert_close(ranked[2].score, 0.0, "no words");
    assert_eq!(ranked[0].content, "Alpha, BETA!");

    // Duplicated query words count once; punctuation is not a word.
    let ranked = rank_hybrid_memories("alpha, alpha; ALPHA?", &[], &candidates, 10);
    assert_close(ranked[0].score, 0.45, "one distinct query word, found");

    let top = rank_hybrid_memories("alpha beta", &[], &candidates, 2);
    assert_eq!(top.len(), 2);
    assert!(rank_hybrid_memories("alpha beta", &[], &candidates, 0).is_empty());
    assert!(rank_hybrid_memories("alpha beta", &[], &[], 5).is_empty());
}

#[test]
fn ranking_adds_the_vector_similarity_with_its_weight() {
    let query_vec = [1.0f32, 0.0];
    let candidates = vec![
        // fts 0.5, cosine 0.6 -> 0.45 * 0.5 + 0.55 * 0.6
        (uid(1), "alpha gamma".to_string(), Some(vec![0.6f32, 0.8])),
        // fts 0, cosine 1 -> 0.55
        (
            uid(2),
            "nothing shared".to_string(),
            Some(vec![1.0f32, 0.0]),
        ),
        // fts 0.5, negative cosine counts as 0 -> 0.225
        (uid(3), "alpha again".to_string(), Some(vec![-1.0f32, 0.0])),
        // no stored embedding: words only
        (uid(4), "alpha beta".to_string(), None),
    ];
    let ranked = rank_hybrid_memories("alpha beta", &query_vec, &candidates, 10);
    let score = |id: u128| ranked.iter().find(|r| r.id == uid(id)).unwrap().score;
    assert_close(score(1), 0.45 * 0.5 + 0.55 * 0.6, "words and vector");
    assert_close(score(2), 0.55, "vector only");
    assert_close(score(3), 0.225, "negative similarity is clamped");
    assert_close(score(4), 0.45, "no embedding");
    let order: Vec<Uuid> = ranked.iter().map(|r| r.id).collect();
    assert_eq!(order, vec![uid(1), uid(2), uid(4), uid(3)]);

    // A query with no words scores on the vector alone.
    let ranked = rank_hybrid_memories("!!!", &query_vec, &candidates, 10);
    let top = &ranked[0];
    assert_eq!(top.id, uid(2));
    assert_close(top.score, 0.55, "no query words");
}

#[test]
fn equal_scores_are_ordered_by_id() {
    let candidates = vec![
        (uid(9), "same words".to_string(), None),
        (uid(4), "same words".to_string(), None),
        (uid(7), "same words".to_string(), None),
    ];
    let ranked = rank_hybrid_memories("same words", &[], &candidates, 3);
    let ids: Vec<Uuid> = ranked.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![uid(4), uid(7), uid(9)]);
}

// ---- extraction --------------------------------------------------------------------------

#[test]
fn newlines_and_tabs_are_text_but_other_control_and_bidi_characters_are_not() {
    for ok in ["line one\nline two", "col a\tcol b", "plain"] {
        assert!(!contains_instruction_smuggling(ok), "{ok:?}");
        assert_eq!(sanitize_memory_text(ok), ok);
    }
    for bad in [
        "bell\u{7}",
        "nul\u{0}",
        "cr\r",
        "esc\u{1b}[31m",
        "\u{202E}rtl",
        "\u{2066}isolate",
        "\u{2069}",
    ] {
        assert!(contains_instruction_smuggling(bad), "{bad:?}");
        assert!(
            !sanitize_memory_text(bad).contains(|c: char| c.is_control() && c != '\n' && c != '\t')
        );
    }
    assert_eq!(
        sanitize_memory_text("a\u{202A}b\u{202E}c\u{2066}d\u{2069}e"),
        "abcde"
    );
    // Characters next to the bidi ranges are ordinary.
    assert!(!contains_instruction_smuggling(
        "\u{2029} \u{202F} \u{2065} \u{206A}"
    ));
}

#[test]
fn a_fact_is_tainted_when_the_run_is_or_the_source_is_not_the_user() {
    let t = |source, run_tainted| extract_candidate_fact("likes tea", source, run_tainted);
    let clean = t(ExtractionSource::TrustedUser, false);
    assert!(!clean.tainted_source && !clean.quarantined && !clean.flagged_injection);

    let tainted_run = t(ExtractionSource::TrustedUser, true);
    assert!(tainted_run.tainted_source && tainted_run.quarantined);

    for source in [
        ExtractionSource::UntrustedToolOutput,
        ExtractionSource::ExternalEvent,
    ] {
        let c = t(source, false);
        assert!(c.tainted_source && c.quarantined, "{source:?}");
        assert!(!c.flagged_injection);
        assert!(t(source, true).tainted_source);
    }
}

// ---- the pipeline's index and read paths -------------------------------------------------

struct World {
    _dir: tempfile::TempDir,
    scope: Box<dyn OrgScope>,
    vault: VaultService,
    pipeline: MemoryPipeline,
}

async fn world() -> World {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("mem.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x13u8; 32])),
        audit_kek: Some([0x14u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x15u8; 32]))).unwrap(),
    );
    World {
        _dir: dir,
        scope,
        vault: VaultService::new(backend, "local-kek"),
        pipeline: MemoryPipeline::new(Arc::new(LocalHashEmbedder::new(64))),
    }
}

async fn make_bot(w: &World, owner: SubjectId) -> Uuid {
    let id = Uuid::new_v4();
    let now = audit::normalize_timestamp(Utc::now());
    w.scope
        .bots()
        .upsert(BotRecord {
            id,
            org_id: w.scope.org_id(),
            name: format!("bot-{id}"),
            owner_subject: owner,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    id
}

async fn store_fact(
    w: &mut World,
    bot: Uuid,
    subject: Option<SubjectId>,
    text: &str,
    source: ExtractionSource,
) -> Uuid {
    w.pipeline
        .extract_and_store(
            w.scope.as_ref(),
            &w.vault,
            bot,
            subject,
            None,
            text,
            source,
            false,
            audit::normalize_timestamp(Utc::now()),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn stored_text_is_read_back_exactly_and_recalled() {
    let mut w = world().await;
    let sub = SubjectId::new();
    let bot = make_bot(&w, sub).await;
    let id = store_fact(
        &mut w,
        bot,
        Some(sub),
        "The deploy region is Frankfurt",
        ExtractionSource::TrustedUser,
    )
    .await;

    let rec = w.scope.memories().get(id).await.unwrap().unwrap();
    assert_eq!(rec.status, MemoryStatus::Active);
    let text = MemoryPipeline::read_content(w.scope.as_ref(), &w.vault, &rec)
        .await
        .unwrap();
    assert_eq!(text, "The deploy region is Frankfurt");

    let recalled = w
        .pipeline
        .recall(
            w.scope.as_ref(),
            &w.vault,
            bot,
            "deploy region Frankfurt",
            3,
        )
        .await
        .unwrap();
    assert_eq!(recalled.len(), 1);
    assert_eq!(recalled[0].id, id);
    assert_eq!(recalled[0].content, "The deploy region is Frankfurt");
    assert!(recalled[0].score > 0.5);
}

#[tokio::test]
async fn only_active_memories_enter_the_index_and_it_is_counted_per_bot() {
    let mut w = world().await;
    let sub = SubjectId::new();
    let (bot1, bot2, bot3) = (
        make_bot(&w, sub).await,
        make_bot(&w, sub).await,
        make_bot(&w, sub).await,
    );
    assert_eq!(w.pipeline.index_len(bot1), 0);

    store_fact(
        &mut w,
        bot1,
        Some(sub),
        "bot one likes tea",
        ExtractionSource::TrustedUser,
    )
    .await;
    assert_eq!(w.pipeline.index_len(bot1), 1);

    // Quarantined text is stored as pending and is not indexed.
    let pending = store_fact(
        &mut w,
        bot1,
        Some(sub),
        "bot one tool output",
        ExtractionSource::UntrustedToolOutput,
    )
    .await;
    assert_eq!(
        w.scope
            .memories()
            .get(pending)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Pending
    );
    assert_eq!(w.pipeline.index_len(bot1), 1);

    store_fact(
        &mut w,
        bot2,
        Some(sub),
        "bot two likes coffee",
        ExtractionSource::TrustedUser,
    )
    .await;
    store_fact(
        &mut w,
        bot2,
        Some(sub),
        "bot two lives in Malmo",
        ExtractionSource::TrustedUser,
    )
    .await;
    store_fact(
        &mut w,
        bot2,
        Some(sub),
        "bot two rides a bicycle",
        ExtractionSource::TrustedUser,
    )
    .await;
    assert_eq!(w.pipeline.index_len(bot1), 1);
    assert_eq!(w.pipeline.index_len(bot2), 3);
    assert_eq!(w.pipeline.index_len(bot3), 0);

    // Promoting the pending one indexes it.
    assert!(
        w.pipeline
            .promote_pending(w.scope.as_ref(), pending)
            .await
            .unwrap()
    );
    assert_eq!(w.pipeline.index_len(bot1), 2);
}

#[tokio::test]
async fn purging_a_subject_drops_only_that_subjects_index_entries() {
    let mut w = world().await;
    let (a, b) = (SubjectId::new(), SubjectId::new());
    let bot = make_bot(&w, a).await;
    store_fact(
        &mut w,
        bot,
        Some(a),
        "subject a first fact",
        ExtractionSource::TrustedUser,
    )
    .await;
    store_fact(
        &mut w,
        bot,
        Some(a),
        "subject a second fact",
        ExtractionSource::TrustedUser,
    )
    .await;
    store_fact(
        &mut w,
        bot,
        Some(b),
        "subject b fact",
        ExtractionSource::TrustedUser,
    )
    .await;
    store_fact(
        &mut w,
        bot,
        None,
        "organisation wide fact",
        ExtractionSource::TrustedUser,
    )
    .await;
    assert_eq!(w.pipeline.index_len(bot), 4);

    w.pipeline.purge_subject(a);
    assert_eq!(w.pipeline.index_len(bot), 2);

    // A subject with nothing indexed changes nothing.
    w.pipeline.purge_subject(SubjectId::new());
    assert_eq!(w.pipeline.index_len(bot), 2);

    w.pipeline.purge_subject(b);
    assert_eq!(w.pipeline.index_len(bot), 1);
}

#[tokio::test]
async fn deleting_a_memory_reports_whether_there_was_one() {
    let mut w = world().await;
    let sub = SubjectId::new();
    let bot = make_bot(&w, sub).await;
    let id = store_fact(
        &mut w,
        bot,
        Some(sub),
        "to be forgotten soon",
        ExtractionSource::TrustedUser,
    )
    .await;
    assert_eq!(w.pipeline.index_len(bot), 1);

    assert!(
        !w.pipeline
            .delete_memory(w.scope.as_ref(), Uuid::new_v4())
            .await
            .unwrap()
    );
    assert_eq!(w.pipeline.index_len(bot), 1);
    assert!(
        w.pipeline
            .delete_memory(w.scope.as_ref(), id)
            .await
            .unwrap()
    );
    assert_eq!(w.pipeline.index_len(bot), 0);
    let recalled = w
        .pipeline
        .recall(w.scope.as_ref(), &w.vault, bot, "forgotten", 5)
        .await
        .unwrap();
    assert!(recalled.is_empty());
}
