// SPDX-License-Identifier: GPL-3.0-only
//! OS-wide Spotlight Recall: privacy-first hybrid semantic + lexical + recency ranker.
//!
//! Combines:
//! - Quantized Int8 HNSW [`SemanticIndex`] cosine similarity (`vector_index`)
//! - BM25-lite inverted-index lexical relevance (`k1 = 1.2, b = 0.75`)
//! - Exponential half-life recency decay
//! - Multi-source indexing across [`RecallSource`] (`File`, `PdfPage`, `CodeSymbol`,
//!   `Clipboard`, `SplicyTranscript`)
//! - Collar privacy exclusions ([`PrivacyPolicy`]) guaranteeing that private-browsing
//!   tabs and locked-vault paths are never indexed and are purged immediately on vault lock
//!
//! Pure `no_std` + `alloc` module; host-tested via `rustc --edition=2021 --test -D warnings`.

#![cfg_attr(not(test), allow(dead_code))]

#[cfg(test)]
extern crate alloc;

#[cfg(test)]
#[allow(dead_code)]
#[path = "vector_index.rs"]
mod vector_index;

#[cfg(not(test))]
use crate::vector_index;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use vector_index::{hash_ngrams_embed, HnswConfig, QuantizedVec, SemanticIndex, DEFAULT_EMBED_DIM};

// ---------------------------------------------------------------------------
// Pure no_std transcendental math (ln_f32, exp_f32) for BM25 IDF & recency
// ---------------------------------------------------------------------------

/// Pure `no_std` natural logarithm for `x > 0.0` via IEEE-754 range reduction
/// and Padé/odd-series expansion of `ln((1 + t) / (1 - t))`.
#[inline]
pub fn ln_f32(x: f32) -> f32 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    const LN2: f32 = core::f32::consts::LN_2;
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    // Normalize mantissa into [1.0, 2.0)
    let m = f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000);
    // Reduce to [sqrt(0.5), sqrt(2)] for rapid convergence
    let (m, exp) = if m > core::f32::consts::SQRT_2 {
        (m * 0.5, exp + 1)
    } else {
        (m, exp)
    };
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let series = t * (2.0 + t2 * (2.0 / 3.0 + t2 * (2.0 / 5.0 + t2 * (2.0 / 7.0))));
    (exp as f32) * LN2 + series
}

/// Pure `no_std` exponential `e^x` via range reduction `x = k*ln(2) + r`
/// with 5th-order Taylor polynomial on `|r| <= ln(2)/2`.
#[inline]
pub fn exp_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if x < -87.0 {
        return 0.0;
    }
    if x > 88.0 {
        return f32::MAX;
    }
    const LN2: f32 = core::f32::consts::LN_2;
    const INV_LN2: f32 = core::f32::consts::LOG2_E;
    let kf = x * INV_LN2;
    let k = if kf >= 0.0 {
        (kf + 0.5) as i32
    } else {
        (kf - 0.5) as i32
    };
    let r = x - (k as f32) * LN2;
    // 5th-order Horner evaluation of exp(r)
    let p = 1.0 + r * (1.0 + r * (0.5 + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0)))));
    let pow2 = f32::from_bits(((k + 127).clamp(1, 254) as u32) << 23);
    p * pow2
}

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Origin category for an indexed Spotlight Recall item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecallSource {
    File,
    PdfPage,
    CodeSymbol,
    Clipboard,
    SplicyTranscript,
}

/// Reason Collar's privacy gate rejected an item from indexing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExclusionReason {
    /// Item originates from a private/incognito browsing session or private tab URI.
    PrivateBrowsing,
    /// Item resides inside a locked vault or encrypted secret path.
    LockedVault,
    /// Item carries an explicit Collar do-not-index / confidential marker.
    SensitivePath,
}

/// Input document submitted to [`SpotlightRecall::ingest`].
#[derive(Clone, Debug, PartialEq)]
pub struct RecallItem {
    pub doc_id: u64,
    pub source: RecallSource,
    /// Path or URI identifying the item (e.g. `/home/docs/plan.md`, `pdf:///a.pdf#p4`).
    pub uri: String,
    pub title: String,
    pub body: String,
    /// Last-modified or captured Unix timestamp in seconds.
    pub timestamp_secs: u64,
    /// `true` if captured from a private-browsing tab or ephemeral session.
    pub is_private_tab: bool,
    /// Optional external embedding (e.g. from local LLM); if `None`, [`hash_ngrams_embed`] is used.
    pub embedding: Option<Vec<f32>>,
}

/// Tunable weights for hybrid semantic + lexical + recency scoring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RankWeights {
    pub semantic: f32,
    pub lexical: f32,
    pub recency: f32,
    /// Half-life in seconds for exponential recency decay (default: 7 days).
    pub recency_half_life_secs: f32,
}

impl Default for RankWeights {
    fn default() -> Self {
        Self {
            semantic: 0.50,
            lexical: 0.35,
            recency: 0.15,
            recency_half_life_secs: 7.0 * 86_400.0,
        }
    }
}

/// Ranked Spotlight Recall search hit with per-signal score breakdown.
#[derive(Clone, Debug, PartialEq)]
pub struct RecallHit {
    pub doc_id: u64,
    pub source: RecallSource,
    pub uri: String,
    pub title: String,
    pub snippet: String,
    pub timestamp_secs: u64,
    pub total_score: f32,
    pub semantic_score: f32,
    pub lexical_score: f32,
    pub recency_score: f32,
}

/// Summary statistics for [`SpotlightRecall`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecallStats {
    pub indexed_docs: usize,
    pub excluded_attempts: u64,
    pub purged_on_lock: u64,
    pub unique_terms: usize,
    pub vector_bytes: usize,
    pub f32_equivalent_bytes: usize,
}

// ---------------------------------------------------------------------------
// Collar Privacy Policy (private-browsing & locked-vault exclusions)
// ---------------------------------------------------------------------------

/// Collar privacy enforcement rules for Spotlight Recall.
///
/// Guarantees that private-browsing tabs, locked vaults, and sensitive credential
/// paths are never indexed or surfaced in OS-wide recall.
#[derive(Clone, Debug)]
pub struct PrivacyPolicy {
    /// Normalized path prefixes representing currently locked vaults.
    locked_vaults: BTreeSet<String>,
    /// Additional user-configured excluded path prefixes.
    excluded_prefixes: BTreeSet<String>,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        let mut locked_vaults = BTreeSet::new();
        locked_vaults.insert(String::from("/vault"));
        locked_vaults.insert(String::from("/home/.vault"));
        locked_vaults.insert(String::from("/.vault"));
        locked_vaults.insert(String::from("/run/collar/locked"));

        let mut excluded_prefixes = BTreeSet::new();
        excluded_prefixes.insert(String::from("/etc/shadow"));
        excluded_prefixes.insert(String::from("/home/.ssh"));
        excluded_prefixes.insert(String::from("/root/.ssh"));

        Self {
            locked_vaults,
            excluded_prefixes,
        }
    }
}

impl PrivacyPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a vault path prefix as locked.
    pub fn add_locked_vault(&mut self, prefix: &str) {
        let norm = normalize_prefix(prefix);
        if !norm.is_empty() {
            self.locked_vaults.insert(norm);
        }
    }

    /// Mark a previously locked vault prefix as unlocked.
    pub fn remove_locked_vault(&mut self, prefix: &str) -> bool {
        let norm = normalize_prefix(prefix);
        self.locked_vaults.remove(&norm)
    }

    /// Add an arbitrary excluded path prefix.
    pub fn add_excluded_prefix(&mut self, prefix: &str) {
        let norm = normalize_prefix(prefix);
        if !norm.is_empty() {
            self.excluded_prefixes.insert(norm);
        }
    }

    /// Check whether an item is excluded from indexing by Collar privacy rules.
    pub fn check_item(&self, item: &RecallItem) -> Result<(), ExclusionReason> {
        if item.is_private_tab {
            return Err(ExclusionReason::PrivateBrowsing);
        }
        self.check_uri(&item.uri)
    }

    /// Check whether a raw URI/path is excluded by Collar privacy rules.
    pub fn check_uri(&self, uri: &str) -> Result<(), ExclusionReason> {
        let lower = uri.to_ascii_lowercase();

        // 1. Private-browsing URI schemes / markers
        if lower.starts_with("private://")
            || lower.starts_with("incognito://")
            || lower.starts_with("about:private")
            || lower.contains("/private-browsing/")
            || lower.contains("/private-tab/")
            || lower.contains("?private=1")
        {
            return Err(ExclusionReason::PrivateBrowsing);
        }

        // Strip optional `file://` or `pdf://` scheme prefix for path matching
        let path = strip_uri_scheme(&lower);

        // 2. Locked-vault prefixes and encrypted vault extensions
        for vault in &self.locked_vaults {
            if path_matches_prefix(path, vault) {
                return Err(ExclusionReason::LockedVault);
            }
        }
        if path.contains("/.vault/")
            || path.ends_with(".sexvault")
            || path.ends_with(".kdbx")
            || path.ends_with(".age")
            || path.ends_with(".vault")
        {
            return Err(ExclusionReason::LockedVault);
        }

        // 3. Sensitive credential / Collar system paths
        for ex in &self.excluded_prefixes {
            if path_matches_prefix(path, ex) {
                return Err(ExclusionReason::SensitivePath);
            }
        }
        if path.contains("/.ssh/")
            || path.ends_with("/id_ed25519")
            || path.ends_with("/id_rsa")
            || path.contains("/.gnupg/private-keys")
        {
            return Err(ExclusionReason::SensitivePath);
        }

        Ok(())
    }
}

fn normalize_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim().to_ascii_lowercase();
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() && trimmed.starts_with('/') {
        String::from("/")
    } else {
        String::from(stripped)
    }
}

fn strip_uri_scheme(lower_uri: &str) -> &str {
    if let Some(pos) = lower_uri.find("://") {
        let rest = &lower_uri[pos + 3..];
        // Drop fragment (`#p4`) if present
        rest.split('#').next().unwrap_or(rest)
    } else {
        lower_uri.split('#').next().unwrap_or(lower_uri)
    }
}

fn path_matches_prefix(path: &str, prefix: &str) -> bool {
    if !path.starts_with(prefix) {
        return false;
    }
    if path.len() == prefix.len() {
        return true;
    }
    matches!(path.as_bytes().get(prefix.len()), Some(b'/') | Some(b'?'))
}

// ---------------------------------------------------------------------------
// BM25-lite lexical tokenizer & inverted index
// ---------------------------------------------------------------------------

fn tokenize_lexical(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
                tokens.push(cur);
                cur = String::new();
            }
            let lower = ch.to_ascii_lowercase();
            prev_lower = lower.is_ascii_lowercase();
            cur.push(lower);
        } else {
            if !cur.is_empty() {
                tokens.push(cur);
                cur = String::new();
            }
            prev_lower = false;
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn make_snippet(body: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_ws = false;
    for ch in body.chars() {
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                count += 1;
            }
            prev_ws = true;
        } else {
            out.push(ch);
            count += 1;
            prev_ws = false;
        }
    }
    out
}

#[derive(Clone, Debug)]
struct StoredDoc {
    doc_id: u64,
    source: RecallSource,
    uri: String,
    title: String,
    snippet: String,
    timestamp_secs: u64,
    /// Term -> frequency in `(title * 2 + body)`.
    term_freqs: BTreeMap<String, u32>,
    doc_len: u32,
}

// ---------------------------------------------------------------------------
// SpotlightRecall hybrid engine
// ---------------------------------------------------------------------------

/// OS-wide Spotlight Recall hybrid ranker combining Int8 HNSW semantic search,
/// BM25-lite lexical scoring, and exponential recency decay under Collar privacy.
#[derive(Clone, Debug)]
pub struct SpotlightRecall {
    vectors: SemanticIndex,
    docs: BTreeMap<u64, StoredDoc>,
    /// Inverted index: term -> set of doc_ids containing that term.
    postings: BTreeMap<String, BTreeSet<u64>>,
    total_tokens: u64,
    weights: RankWeights,
    policy: PrivacyPolicy,
    excluded_attempts: u64,
    purged_on_lock: u64,
}

impl SpotlightRecall {
    /// Create a new Spotlight Recall engine with default dimension (`128`),
    /// default hybrid weights, and default Collar [`PrivacyPolicy`].
    pub fn new() -> Self {
        Self::with_config(HnswConfig::new(DEFAULT_EMBED_DIM), RankWeights::default(), PrivacyPolicy::default())
    }

    /// Create a Spotlight Recall engine with custom HNSW, ranking, and privacy settings.
    pub fn with_config(hnsw: HnswConfig, weights: RankWeights, policy: PrivacyPolicy) -> Self {
        Self {
            vectors: SemanticIndex::with_config(hnsw),
            docs: BTreeMap::new(),
            postings: BTreeMap::new(),
            total_tokens: 0,
            weights,
            policy,
            excluded_attempts: 0,
            purged_on_lock: 0,
        }
    }

    pub fn policy(&self) -> &PrivacyPolicy {
        &self.policy
    }

    pub fn policy_mut(&mut self) -> &mut PrivacyPolicy {
        &mut self.policy
    }

    pub fn weights(&self) -> RankWeights {
        self.weights
    }

    pub fn set_weights(&mut self, weights: RankWeights) {
        self.weights = weights;
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    pub fn stats(&self) -> RecallStats {
        let vs = self.vectors.stats();
        RecallStats {
            indexed_docs: self.docs.len(),
            excluded_attempts: self.excluded_attempts,
            purged_on_lock: self.purged_on_lock,
            unique_terms: self.postings.len(),
            vector_bytes: vs.vector_bytes,
            f32_equivalent_bytes: vs.f32_equivalent_bytes,
        }
    }

    /// Lock a vault path prefix in Collar and immediately purge/tombstone any
    /// already-indexed items residing under that vault. Returns number of purged docs.
    pub fn lock_vault(&mut self, prefix: &str) -> usize {
        self.policy.add_locked_vault(prefix);
        let to_purge: Vec<u64> = self
            .docs
            .values()
            .filter(|d| self.policy.check_uri(&d.uri).is_err())
            .map(|d| d.doc_id)
            .collect();
        let count = to_purge.len();
        for id in to_purge {
            self.remove(id);
        }
        self.purged_on_lock = self.purged_on_lock.saturating_add(count as u64);
        count
    }

    /// Unlock a previously locked vault prefix so new ingests under it are allowed.
    pub fn unlock_vault(&mut self, prefix: &str) -> bool {
        self.policy.remove_locked_vault(prefix)
    }

    /// Ingest (insert or update) a [`RecallItem`] into both the Int8 semantic index
    /// and the BM25-lite lexical index.
    ///
    /// Enforces Collar [`PrivacyPolicy`]: private-browsing tabs and locked-vault paths
    /// are rejected with `Err(ExclusionReason)` and never stored.
    pub fn ingest(&mut self, item: RecallItem) -> Result<(), ExclusionReason> {
        if let Err(reason) = self.policy.check_item(&item) {
            self.excluded_attempts = self.excluded_attempts.saturating_add(1);
            // If an existing doc_id somehow became private/locked, purge it too.
            self.remove(item.doc_id);
            return Err(reason);
        }

        // Remove any prior version of this doc_id before re-indexing.
        self.remove(item.doc_id);

        // Compute or validate embedding.
        let dim = self.vectors.dim();
        let embedding = match item.embedding {
            Some(ref emb) if emb.len() == dim => emb.clone(),
            _ => {
                // Combine title (weighted twice) + body for local zero-network embedding.
                let mut combined = String::with_capacity(item.title.len() * 2 + item.body.len() + 2);
                combined.push_str(&item.title);
                combined.push(' ');
                combined.push_str(&item.title);
                combined.push(' ');
                combined.push_str(&item.body);
                hash_ngrams_embed(&combined, dim)
            }
        };

        self.vectors.upsert(item.doc_id, item.uri.clone(), &embedding);

        // Build BM25-lite term frequencies (title tokens get 2× term boost).
        let mut term_freqs: BTreeMap<String, u32> = BTreeMap::new();
        let mut doc_len = 0u32;
        for tok in tokenize_lexical(&item.title) {
            *term_freqs.entry(tok).or_insert(0) += 2;
            doc_len = doc_len.saturating_add(2);
        }
        for tok in tokenize_lexical(&item.body) {
            *term_freqs.entry(tok).or_insert(0) += 1;
            doc_len = doc_len.saturating_add(1);
        }

        for term in term_freqs.keys() {
            self.postings
                .entry(term.clone())
                .or_default()
                .insert(item.doc_id);
        }
        self.total_tokens = self.total_tokens.saturating_add(doc_len as u64);

        let snippet = make_snippet(&item.body, 120);
        self.docs.insert(
            item.doc_id,
            StoredDoc {
                doc_id: item.doc_id,
                source: item.source,
                uri: item.uri,
                title: item.title,
                snippet,
                timestamp_secs: item.timestamp_secs,
                term_freqs,
                doc_len,
            },
        );

        Ok(())
    }

    /// Remove a document by `doc_id` from both the HNSW index (tombstone) and BM25 index.
    pub fn remove(&mut self, doc_id: u64) -> bool {
        let Some(old) = self.docs.remove(&doc_id) else {
            return false;
        };
        self.total_tokens = self.total_tokens.saturating_sub(old.doc_len as u64);
        for term in old.term_freqs.keys() {
            let remove_term = if let Some(set) = self.postings.get_mut(term) {
                set.remove(&doc_id);
                set.is_empty()
            } else {
                false
            };
            if remove_term {
                self.postings.remove(term);
            }
        }
        self.vectors.delete(doc_id);
        true
    }

    /// Execute a hybrid Spotlight Recall search combining semantic cosine similarity,
    /// BM25-lite lexical score, and exponential recency decay.
    pub fn search(
        &self,
        query: &str,
        now_secs: u64,
        top_k: usize,
        source_filter: Option<&[RecallSource]>,
    ) -> Vec<RecallHit> {
        let emb = hash_ngrams_embed(query, self.vectors.dim());
        self.search_with_embedding(query, &emb, now_secs, top_k, source_filter)
    }

    /// Hybrid search using an explicit query embedding (e.g. from local LLM weights)
    /// alongside the raw query string for BM25-lite lexical matching.
    pub fn search_with_embedding(
        &self,
        query: &str,
        query_embedding: &[f32],
        now_secs: u64,
        top_k: usize,
        source_filter: Option<&[RecallSource]>,
    ) -> Vec<RecallHit> {
        if top_k == 0 || self.docs.is_empty() || query_embedding.len() != self.vectors.dim() {
            return Vec::new();
        }

        let query_q = QuantizedVec::from_f32(query_embedding);
        let query_terms = tokenize_lexical(query);

        // 1. Gather candidate union from semantic HNSW search + lexical postings.
        let mut candidate_ids: BTreeSet<u64> = BTreeSet::new();
        let sem_k = (top_k * 4).max(32);
        let sem_hits = self
            .vectors
            .search_quantized(&query_q, sem_k, self.vectors.config().ef_search.max(sem_k));
        let mut sem_score_cache: BTreeMap<u64, f32> = BTreeMap::new();
        for hit in sem_hits {
            candidate_ids.insert(hit.doc_id);
            sem_score_cache.insert(hit.doc_id, hit.score);
        }

        for term in &query_terms {
            if let Some(post) = self.postings.get(term) {
                for &id in post {
                    candidate_ids.insert(id);
                }
            }
        }

        // Precompute BM25 corpus stats.
        let n_docs = self.docs.len() as f32;
        let avg_dl = if !self.docs.is_empty() {
            (self.total_tokens as f32 / n_docs).max(1.0)
        } else {
            1.0
        };

        // Deduplicate query terms for BM25 summation.
        let unique_q_terms: BTreeSet<&str> = query_terms.iter().map(|s| s.as_str()).collect();
        let mut hits = Vec::with_capacity(candidate_ids.len());

        for doc_id in candidate_ids {
            let Some(doc) = self.docs.get(&doc_id) else {
                continue;
            };
            // Defense-in-depth Collar privacy check at query time.
            if self.policy.check_uri(&doc.uri).is_err() {
                continue;
            }
            if let Some(allowed) = source_filter {
                if !allowed.contains(&doc.source) {
                    continue;
                }
            }

            // Semantic signal in [0, 1]
            let raw_sem = sem_score_cache
                .get(&doc_id)
                .copied()
                .or_else(|| self.vectors.score_doc(doc_id, &query_q))
                .unwrap_or(0.0);
            let semantic_score = raw_sem.max(0.0);

            // BM25-lite lexical signal normalized to [0, 1)
            let raw_bm25 = self.bm25_score(doc, &unique_q_terms, n_docs, avg_dl);
            let lexical_score = if raw_bm25 > 0.0 {
                raw_bm25 / (raw_bm25 + 1.5)
            } else {
                0.0
            };

            // Require either a lexical match or meaningful semantic similarity so
            // unrelated recent documents never pollute Spotlight results.
            if lexical_score == 0.0 && semantic_score < 0.12 {
                continue;
            }

            // Exponential half-life recency decay in (0, 1]
            let recency_score = self.recency_score(doc.timestamp_secs, now_secs);

            let total_score = self.weights.semantic * semantic_score
                + self.weights.lexical * lexical_score
                + self.weights.recency * recency_score;

            hits.push(RecallHit {
                doc_id: doc.doc_id,
                source: doc.source,
                uri: doc.uri.clone(),
                title: doc.title.clone(),
                snippet: doc.snippet.clone(),
                timestamp_secs: doc.timestamp_secs,
                total_score,
                semantic_score,
                lexical_score,
                recency_score,
            });
        }

        hits.sort_by(|a, b| {
            b.total_score
                .total_cmp(&a.total_score)
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        hits.truncate(top_k);
        hits
    }

    fn bm25_score(
        &self,
        doc: &StoredDoc,
        unique_q_terms: &BTreeSet<&str>,
        n_docs: f32,
        avg_dl: f32,
    ) -> f32 {
        const K1: f32 = 1.2;
        const B: f32 = 0.75;
        let dl = (doc.doc_len as f32).max(1.0);
        let mut score = 0.0f32;

        for &term in unique_q_terms {
            let Some(&tf_u32) = doc.term_freqs.get(term) else {
                continue;
            };
            let tf = tf_u32 as f32;
            let df = self
                .postings
                .get(term)
                .map(|s| s.len() as f32)
                .unwrap_or(0.0);
            let idf = ln_f32(((n_docs - df + 0.5) / (df + 0.5)) + 1.0);
            let denom = tf + K1 * (1.0 - B + B * (dl / avg_dl));
            score += idf * (tf * (K1 + 1.0)) / denom;
        }
        score
    }

    fn recency_score(&self, item_ts: u64, now_secs: u64) -> f32 {
        if self.weights.recency_half_life_secs <= 0.0 {
            return 1.0;
        }
        let age = now_secs.saturating_sub(item_ts) as f32;
        exp_f32(-core::f32::consts::LN_2 * (age / self.weights.recency_half_life_secs))
    }
}

impl Default for SpotlightRecall {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        doc_id: u64,
        source: RecallSource,
        uri: &str,
        title: &str,
        body: &str,
        ts: u64,
    ) -> RecallItem {
        RecallItem {
            doc_id,
            source,
            uri: String::from(uri),
            title: String::from(title),
            body: String::from(body),
            timestamp_secs: ts,
            is_private_tab: false,
            embedding: None,
        }
    }

    #[test]
    fn hybrid_lexical_semantic_and_recency_ranking_across_sources() {
        let now = 1_750_000_000u64;
        let mut recall = SpotlightRecall::new();

        // Populate all 5 RecallSource variants
        recall
            .ingest(item(
                1,
                RecallSource::File,
                "/home/docs/gpu_roadmap.md",
                "GPU Compute Pipeline Roadmap",
                "vulkan spirv compute shader memory bandwidth optimization",
                now - 3600,
            ))
            .unwrap();
        recall
            .ingest(item(
                2,
                RecallSource::PdfPage,
                "pdf:///home/docs/spec.pdf#p12",
                "NVMe Queue Spec Page 12",
                "submission queue doorbell register dma scatter gather",
                now - 7200,
            ))
            .unwrap();
        recall
            .ingest(item(
                3,
                RecallSource::CodeSymbol,
                "code:///apps/files/src/vector_index.rs#SemanticIndex",
                "SemanticIndex::search_quantized",
                "hnsw navigable graph quantized int8 cosine similarity beam search",
                now - 120,
            ))
            .unwrap();
        recall
            .ingest(item(
                4,
                RecallSource::Clipboard,
                "clip://2026-12-02/entry-9",
                "Copied kernel panic trace",
                "page fault cr2 kernel stack overflow guard page",
                now - 60,
            ))
            .unwrap();
        recall
            .ingest(item(
                5,
                RecallSource::SplicyTranscript,
                "splicy://meeting-42/00:14:20",
                "Audio DSP Sync Transcript",
                "we should lower the reverb decay and enable quantized int8 voice search",
                now - 300,
            ))
            .unwrap();

        assert_eq!(recall.len(), 5);

        // Hybrid query matching CodeSymbol #3 both semantically and lexically
        let hits = recall.search("quantized int8 hnsw beam search", now, 3, None);
        assert_eq!(hits[0].doc_id, 3);
        assert_eq!(hits[0].source, RecallSource::CodeSymbol);
        assert!(hits[0].semantic_score > 0.2);
        assert!(hits[0].lexical_score > 0.3);
        assert!(hits[0].recency_score > 0.99);

        // Source-filtered query restricted to SplicyTranscript + PdfPage
        let filtered = recall.search(
            "quantized int8 voice",
            now,
            5,
            Some(&[RecallSource::SplicyTranscript, RecallSource::PdfPage]),
        );
        assert!(!filtered.is_empty());
        assert_eq!(filtered[0].doc_id, 5);
        assert!(filtered.iter().all(|h| {
            h.source == RecallSource::SplicyTranscript || h.source == RecallSource::PdfPage
        }));

        // Recency tie-break: two identical-content docs, newer one must rank higher
        recall
            .ingest(item(
                10,
                RecallSource::File,
                "/home/notes/old_budget.md",
                "Annual Budget Summary",
                "infrastructure cloud storage hardware allocation",
                now - 30 * 86_400, // 30 days old
            ))
            .unwrap();
        recall
            .ingest(item(
                11,
                RecallSource::File,
                "/home/notes/new_budget.md",
                "Annual Budget Summary",
                "infrastructure cloud storage hardware allocation",
                now - 60, // 1 minute old
            ))
            .unwrap();

        let recency_hits = recall.search("annual budget infrastructure", now, 2, None);
        assert_eq!(recency_hits[0].doc_id, 11);
        assert_eq!(recency_hits[1].doc_id, 10);
        assert!(recency_hits[0].recency_score > recency_hits[1].recency_score * 5.0);
    }

    #[test]
    fn collar_privacy_enforces_private_browsing_and_locked_vault_exclusions() {
        let now = 1_750_000_000u64;
        let mut recall = SpotlightRecall::new();

        // 1. Private-browsing tab flagged via `is_private_tab = true`
        let mut priv_tab = item(
            100,
            RecallSource::Clipboard,
            "https://example.org/medical",
            "Private Tab Snippet",
            "confidential medical diagnosis record",
            now,
        );
        priv_tab.is_private_tab = true;
        assert_eq!(recall.ingest(priv_tab), Err(ExclusionReason::PrivateBrowsing));

        // 2. Private-browsing URI scheme
        assert_eq!(
            recall.ingest(item(
                101,
                RecallSource::File,
                "private://tab-7/bank-login",
                "Bank Login",
                "account routing secret",
                now,
            )),
            Err(ExclusionReason::PrivateBrowsing)
        );

        // 3. Default locked-vault path (`/vault/...`, `/home/.vault/...`, `.sexvault`)
        assert_eq!(
            recall.ingest(item(
                102,
                RecallSource::File,
                "/vault/passwords.txt",
                "Master Passwords",
                "super secret passphrase alpha",
                now,
            )),
            Err(ExclusionReason::LockedVault)
        );
        assert_eq!(
            recall.ingest(item(
                103,
                RecallSource::File,
                "/home/alice/backup.sexvault",
                "Encrypted Vault",
                "seed phrase words",
                now,
            )),
            Err(ExclusionReason::LockedVault)
        );

        // 4. Sensitive SSH key path
        assert_eq!(
            recall.ingest(item(
                104,
                RecallSource::File,
                "/home/alice/.ssh/id_ed25519",
                "SSH Private Key",
                "BEGIN OPENSSH PRIVATE KEY",
                now,
            )),
            Err(ExclusionReason::SensitivePath)
        );

        assert_eq!(recall.len(), 0);
        assert_eq!(recall.stats().excluded_attempts, 5);
        assert!(recall.search("secret passphrase medical", now, 10, None).is_empty());

        // 5. Dynamic vault lock purges already-indexed items immediately!
        recall
            .ingest(item(
                200,
                RecallSource::File,
                "/home/alice/secrets/tax_2026.pdf",
                "2026 Tax Return",
                "adjusted gross income refund routing",
                now,
            ))
            .unwrap();
        recall
            .ingest(item(
                201,
                RecallSource::File,
                "/home/alice/public/readme.md",
                "Public Readme",
                "open source license gplv3",
                now,
            ))
            .unwrap();
        assert_eq!(recall.len(), 2);

        // Lock `/home/alice/secrets`: doc 200 must be purged immediately & blocked going forward.
        let purged = recall.lock_vault("/home/alice/secrets");
        assert_eq!(purged, 1);
        assert_eq!(recall.len(), 1);
        assert_eq!(recall.stats().purged_on_lock, 1);
        assert!(recall.search("tax return refund", now, 5, None).is_empty());

        assert_eq!(
            recall.ingest(item(
                202,
                RecallSource::File,
                "/home/alice/secrets/new_secret.txt",
                "New Secret",
                "cannot be indexed while locked",
                now,
            )),
            Err(ExclusionReason::LockedVault)
        );

        // Unlocking allows future indexing again.
        assert!(recall.unlock_vault("/home/alice/secrets"));
        assert!(recall
            .ingest(item(
                202,
                RecallSource::File,
                "/home/alice/secrets/new_secret.txt",
                "Unlocked Secret",
                "now searchable after explicit unlock",
                now,
            ))
            .is_ok());
        assert_eq!(recall.len(), 2);
    }

    #[test]
    fn no_std_math_helpers_ln_and_exp_are_accurate() {
        // ln(1) = 0, ln(e) ≈ 1, ln(10) ≈ 2.302585
        assert!(ln_f32(1.0).abs() < 1e-5);
        assert!((ln_f32(core::f32::consts::E) - 1.0).abs() < 1e-4);
        assert!((ln_f32(10.0) - 2.302_585).abs() < 1e-3);

        // exp(0) = 1, exp(-ln(2)) = 0.5, exp(1) ≈ e
        assert!((exp_f32(0.0) - 1.0).abs() < 1e-5);
        assert!((exp_f32(-core::f32::consts::LN_2) - 0.5).abs() < 1e-4);
        assert!((exp_f32(1.0) - core::f32::consts::E).abs() < 1e-4);
    }

    #[test]
    fn upsert_and_remove_keep_bm25_postings_and_vector_index_consistent() {
        let now = 1_750_000_000u64;
        let mut recall = SpotlightRecall::new();
        recall
            .ingest(item(
                1,
                RecallSource::File,
                "/home/docs/draft.md",
                "Draft",
                "alpha beta gamma",
                now,
            ))
            .unwrap();
        assert_eq!(recall.search("alpha", now, 5, None).len(), 1);

        // Upsert replaces old terms and vectors cleanly
        recall
            .ingest(item(
                1,
                RecallSource::File,
                "/home/docs/draft.md",
                "Final",
                "delta epsilon zeta",
                now,
            ))
            .unwrap();
        let old_term_hits = recall.search("alpha", now, 5, None);
        assert!(old_term_hits.is_empty() || old_term_hits[0].lexical_score == 0.0);
        let new_term_hits = recall.search("delta epsilon", now, 5, None);
        assert_eq!(new_term_hits.len(), 1);
        assert_eq!(new_term_hits[0].doc_id, 1);
        assert!(new_term_hits[0].lexical_score > 0.2);

        // Remove clears both semantic and lexical state
        assert!(recall.remove(1));
        assert!(recall.is_empty());
        assert_eq!(recall.stats().unique_terms, 0);
        assert!(recall.search("delta epsilon", now, 5, None).is_empty());
    }
}
