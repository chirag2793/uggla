use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use uggla_core::{OrgId, SubjectId};
use uggla_store::{OrgScope, TokenMapRecord, audit};
use uggla_vault::{DekScope, Envelope, SecretBytes, VaultService, open_with_dek, seal_with_dek};
use uuid::Uuid;
use zeroize::Zeroize;

use crate::error::ToolsError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PiiKind {
    ApiKey,
    Iban,
    CreditCard,
    Email,
    Phone,
}

impl PiiKind {
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::ApiKey => "API_KEY",
            Self::Iban => "IBAN",
            Self::CreditCard => "CARD",
            Self::Email => "EMAIL",
            Self::Phone => "PHONE",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiiMatch {
    pub kind: PiiKind,
    pub start: usize,
    pub end: usize,
}

static RE_EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[A-Za-z0-9._%+\-]{1,64}@[A-Za-z0-9.\-]{1,253}\.[A-Za-z]{2,24}\b").unwrap()
});
static RE_IBAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Z]{2}[0-9]{2}(?:[\s\-]?[A-Z0-9]){11,30}\b").unwrap());
static RE_CARD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:\d[\s\-]?){13,19}\b").unwrap());
static RE_PHONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\+\d{1,3}[\s\-.]?)(?:\(?\d{2,4}\)?[\s\-.]?){2,4}\d{2,6}").unwrap()
});
static RE_API_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:sk-[A-Za-z0-9_\-]{12,}|rk-[A-Za-z0-9_\-]{12,}|AKIA[0-9A-Z]{16}|ghp_[A-Za-z0-9]{20,}|xox[baprs]-[A-Za-z0-9\-]{10,})\b",
    )
    .unwrap()
});

#[must_use]
pub fn passes_luhn(candidate: &str) -> bool {
    let digits: Vec<u32> = candidate
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| u32::from(b - b'0'))
        .collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let mut sum = 0u32;
    for (idx, &d) in digits.iter().rev().enumerate() {
        if idx % 2 == 1 {
            let dbl = d * 2;
            sum += if dbl > 9 { dbl - 9 } else { dbl };
        } else {
            sum += d;
        }
    }
    sum.is_multiple_of(10)
}

#[must_use]
pub fn passes_iban_mod97(candidate: &str) -> bool {
    let compact: String = candidate
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if !(15..=34).contains(&compact.len()) {
        return false;
    }
    let bytes = compact.as_bytes();
    if !bytes[0].is_ascii_uppercase()
        || !bytes[1].is_ascii_uppercase()
        || !bytes[2].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
    {
        return false;
    }
    let mut rem: u32 = 0;
    for &b in bytes[4..].iter().chain(&bytes[..4]) {
        if b.is_ascii_digit() {
            rem = (rem * 10 + u32::from(b - b'0')) % 97;
        } else if b.is_ascii_uppercase() {
            let val = u32::from(b - b'A') + 10;
            rem = (rem * 100 + val) % 97;
        } else {
            return false;
        }
    }
    rem == 1
}

/// Detects non-overlapping PII & secret spans in `text` (safe on arbitrary UTF-8 fuzz input).
#[must_use]
pub fn detect_pii_spans(text: &str) -> Vec<PiiMatch> {
    let mut candidates: Vec<PiiMatch> = Vec::new();

    for m in RE_API_KEY.find_iter(text) {
        candidates.push(PiiMatch {
            kind: PiiKind::ApiKey,
            start: m.start(),
            end: m.end(),
        });
    }
    for m in RE_EMAIL.find_iter(text) {
        candidates.push(PiiMatch {
            kind: PiiKind::Email,
            start: m.start(),
            end: m.end(),
        });
    }
    for m in RE_IBAN.find_iter(text) {
        if passes_iban_mod97(m.as_str()) {
            candidates.push(PiiMatch {
                kind: PiiKind::Iban,
                start: m.start(),
                end: m.end(),
            });
        }
    }
    for m in RE_CARD.find_iter(text) {
        if passes_luhn(m.as_str()) {
            candidates.push(PiiMatch {
                kind: PiiKind::CreditCard,
                start: m.start(),
                end: m.end(),
            });
        }
    }
    for m in RE_PHONE.find_iter(text) {
        let digits = m.as_str().bytes().filter(u8::is_ascii_digit).count();
        if digits >= 8 {
            candidates.push(PiiMatch {
                kind: PiiKind::Phone,
                start: m.start(),
                end: m.end(),
            });
        }
    }

    // Sort by start asc, longest match first, and drop overlaps cleanly.
    candidates.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then_with(|| (b.end - b.start).cmp(&(a.end - a.start)))
            .then_with(|| a.kind.cmp(&b.kind))
    });

    let mut out: Vec<PiiMatch> = Vec::with_capacity(candidates.len());
    let mut cursor = 0usize;
    for c in candidates {
        if c.start >= cursor && c.end > c.start {
            cursor = c.end;
            out.push(c);
        }
    }
    out
}

/// Session-scoped bidirectional PII token map (`R6`).
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SessionTokenMap {
    forward: BTreeMap<String, String>,
    reverse: BTreeMap<String, String>,
    counters: BTreeMap<String, u32>,
}

impl Drop for SessionTokenMap {
    fn drop(&mut self) {
        for v in self.forward.values_mut() {
            v.zeroize();
        }
        for v in self.reverse.values_mut() {
            v.zeroize();
        }
        self.forward.clear();
        self.reverse.clear();
        self.counters.clear();
    }
}

impl fmt::Debug for SessionTokenMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionTokenMap")
            .field("entry_count", &self.reverse.len())
            .field("entries", &"[REDACTED]")
            .finish()
    }
}

impl SessionTokenMap {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces detected PII/secret spans in `text` deterministically within this session.
    pub fn tokenize(&mut self, text: &str) -> String {
        let spans = detect_pii_spans(text);
        if spans.is_empty() {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut pos = 0usize;
        for m in spans {
            out.push_str(&text[pos..m.start]);
            let raw = &text[m.start..m.end];
            let token = self.get_or_insert(m.kind, raw);
            out.push_str(&token);
            pos = m.end;
        }
        out.push_str(&text[pos..]);
        out
    }

    fn get_or_insert(&mut self, kind: PiiKind, raw: &str) -> String {
        if let Some(tok) = self.forward.get(raw) {
            return tok.clone();
        }
        let prefix = kind.prefix().to_string();
        let next = self.counters.entry(prefix.clone()).or_insert(0);
        *next += 1;
        let token = format!("[{prefix}_{}]", *next);
        self.forward.insert(raw.to_string(), token.clone());
        self.reverse.insert(token.clone(), raw.to_string());
        token
    }

    #[must_use]
    pub fn rehydrate(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (token, raw) in &self.reverse {
            if out.contains(token) {
                out = out.replace(token, raw);
            }
        }
        out
    }
}

fn token_map_aad(org_id: OrgId, run_id: Uuid) -> Vec<u8> {
    format!("token_map|{org_id}|{run_id}").into_bytes()
}

pub struct Tokenizer;

impl Tokenizer {
    pub async fn load_map(
        scope: &dyn OrgScope,
        vault: &VaultService,
        run_id: Uuid,
    ) -> Result<Option<(SessionTokenMap, Uuid)>, ToolsError> {
        let Some(rec) = scope.token_maps().get(run_id).await? else {
            return Ok(None);
        };
        let Some(dek_rec) = scope.dek_envelopes().get(rec.key_id).await? else {
            return Err(ToolsError::TokenMapMissing);
        };
        if dek_rec.state != "active" {
            return Err(ToolsError::TokenMapMissing);
        }
        let mut ctx = BTreeMap::new();
        ctx.insert("org_id".into(), scope.org_id().to_string());
        ctx.insert("scope".into(), dek_rec.scope.clone());
        ctx.insert("key_id".into(), dek_rec.key_id.to_string());
        if let Some(sub) = dek_rec.subject_id {
            ctx.insert("subject_id".into(), sub.to_string());
        }
        let plain_dek = vault
            .backend()
            .unwrap_dek(&dek_rec.kek_ref, &dek_rec.wrapped_dek, &ctx)
            .await?;
        let env = Envelope::from_bytes(&rec.map_enc)?;
        let aad = token_map_aad(scope.org_id(), run_id);
        let bytes = open_with_dek(&plain_dek, &aad, &env)?;
        let map: SessionTokenMap = serde_json::from_slice(bytes.expose_bytes())
            .map_err(|e| ToolsError::Codec(e.to_string()))?;
        Ok(Some((map, rec.key_id)))
    }

    /// Loads a run's token map once, for any number of texts. [`TokenSession::save`] stores it.
    pub async fn open(
        scope: &dyn OrgScope,
        vault: &VaultService,
        run_id: Uuid,
    ) -> Result<TokenSession, ToolsError> {
        let stored_until = scope.token_maps().get(run_id).await?.map(|r| r.expires_at);
        let map = match Self::load_map(scope, vault, run_id).await? {
            Some((map, _)) => map,
            None => SessionTokenMap::new(),
        };
        Ok(TokenSession {
            run_id,
            stored: map.reverse.len(),
            stored_until,
            map,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn tokenize_and_persist(
        scope: &dyn OrgScope,
        vault: &VaultService,
        run_id: Uuid,
        subject_id: SubjectId,
        text: &str,
        expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<String, ToolsError> {
        let mut session = Self::open(scope, vault, run_id).await?;
        let tokenized = session.tokenize(text);
        session
            .save(scope, vault, subject_id, expires_at, now)
            .await?;
        Ok(tokenized)
    }
}

/// A run's token map, held while several texts go through it.
pub struct TokenSession {
    run_id: Uuid,
    map: SessionTokenMap,
    /// Entries in the stored map.
    stored: usize,
    stored_until: Option<DateTime<Utc>>,
}

impl TokenSession {
    pub fn tokenize(&mut self, text: &str) -> String {
        self.map.tokenize(text)
    }

    /// Stores the map if it gained entries, or if the stored one is more than half way to being
    /// thrown away.
    pub async fn save(
        &mut self,
        scope: &dyn OrgScope,
        vault: &VaultService,
        subject_id: SubjectId,
        expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<(), ToolsError> {
        let entries = self.map.reverse.len();
        let fresh = self
            .stored_until
            .is_some_and(|until| until - now > (expires_at - now) / 2);
        if fresh && entries == self.stored {
            return Ok(());
        }
        let (dek_rec, plain_dek) = vault
            .ensure_dek(scope, DekScope::Subject(subject_id), now)
            .await?;
        let aad = token_map_aad(scope.org_id(), self.run_id);
        let json_bytes = SecretBytes::from_vec(
            serde_json::to_vec(&self.map).map_err(|e| ToolsError::Codec(e.to_string()))?,
        );
        let env = seal_with_dek(&plain_dek, dek_rec.key_id, &aad, json_bytes.expose_bytes())?;
        scope
            .token_maps()
            .upsert(TokenMapRecord {
                run_id: self.run_id,
                org_id: scope.org_id(),
                map_enc: env.to_bytes(),
                key_id: dek_rec.key_id,
                expires_at: audit::normalize_timestamp(expires_at),
            })
            .await?;
        self.stored = entries;
        self.stored_until = Some(expires_at);
        Ok(())
    }
}
