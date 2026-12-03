// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Semantic Spotlight & Natural-Language
//! Action Router for Silk Shell.
//!
//! Blends three retrieval/routing channels with pure integer arithmetic (no FPU/SSE):
//! 1. Natural-language OS intent parsing (`parse_nl_intent`) with confidence scoring
//!    and Collar-safe confirmation flags for destructive/system intents.
//! 2. Exact and fuzzy lexical hits from `CommandPalette` (`universal_palette.rs`).
//! 3. Local semantic character trigram/n-gram cosine recall (`trigram_cosine_permille`)
//!    so typos and paraphrases still surface relevant actions and windows.
//!
//! Canonical SexOS terminology is enforced on all user-facing strings:
//! `graft`, `prune`, `hotswap`, `Reboot`.

#![allow(dead_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::command_palette::{
    CommandPalette, PaletteAction, PaletteCategory, PaletteEntry, SystemActionKind,
};
use super::quick_settings::PowerProfile;
use super::HubAction;

/// Default minimum trigram cosine similarity (permille, `0..=1000`) required for
/// semantic-only recall when lexical subsequence matching fails.
pub const DEFAULT_MIN_SEMANTIC_PERMILLE: u16 = 220;
/// Default maximum number of ranked spotlight hits returned.
pub const DEFAULT_MAX_RESULTS: usize = 12;
/// Default weight applied to semantic cosine permille when blending with lexical score.
pub const DEFAULT_SEMANTIC_WEIGHT_PERMILLE: u16 = 400;

/// Structured natural-language OS intent parsed from a Spotlight query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NlIntent {
    MuteMic,
    SetVolume(u8),
    ToggleDnd,
    ToggleNightShift,
    SwitchPowerProfile(PowerProfile),
    GraftPackage(String),
    PrunePackage(String),
    HotswapSystem,
    RebootSystem,
    LockScreen,
    FindFiles(String),
}

impl NlIntent {
    /// Returns `true` when executing this intent requires explicit Collar confirmation
    /// (destructive or privileged system/package operations).
    pub fn requires_collar_confirmation(&self) -> bool {
        matches!(
            self,
            Self::GraftPackage(_)
                | Self::PrunePackage(_)
                | Self::HotswapSystem
                | Self::RebootSystem
        )
    }

    /// Returns `true` for destructive or disruptive system operations.
    pub fn is_destructive(&self) -> bool {
        matches!(
            self,
            Self::PrunePackage(_) | Self::HotswapSystem | Self::RebootSystem
        )
    }

    /// Canonical SexOS verb associated with Collar-confirmed system intents.
    pub const fn collar_verb(&self) -> Option<&'static str> {
        match self {
            Self::GraftPackage(_) => Some("graft"),
            Self::PrunePackage(_) => Some("prune"),
            Self::HotswapSystem => Some("hotswap"),
            Self::RebootSystem => Some("Reboot"),
            _ => None,
        }
    }

    /// Stable synthetic hit identifier for this intent.
    pub fn hit_id(&self) -> String {
        match self {
            Self::MuteMic => String::from("nl:mute-mic"),
            Self::SetVolume(v) => format!("nl:set-volume:{}", v),
            Self::ToggleDnd => String::from("nl:toggle-dnd"),
            Self::ToggleNightShift => String::from("nl:toggle-night-shift"),
            Self::SwitchPowerProfile(p) => format!("nl:power-profile:{}", p.short_badge()),
            Self::GraftPackage(pkg) => format!("nl:graft:{}", pkg),
            Self::PrunePackage(pkg) => format!("nl:prune:{}", pkg),
            Self::HotswapSystem => String::from("nl:hotswap-system"),
            Self::RebootSystem => String::from("nl:reboot-system"),
            Self::LockScreen => String::from("nl:lock-screen"),
            Self::FindFiles(q) => format!("nl:find-files:{}", q),
        }
    }

    /// Canonical user-facing title for this intent.
    pub fn display_title(&self) -> String {
        match self {
            Self::MuteMic => String::from("Mute Microphone"),
            Self::SetVolume(v) => format!("Set Volume to {}%", v),
            Self::ToggleDnd => String::from("Toggle Do Not Disturb"),
            Self::ToggleNightShift => String::from("Toggle Night Shift"),
            Self::SwitchPowerProfile(p) => format!("Switch Power Profile: {}", p.label()),
            Self::GraftPackage(pkg) => format!("Graft {}", pkg),
            Self::PrunePackage(pkg) => format!("Prune {}", pkg),
            Self::HotswapSystem => String::from("Hotswap System"),
            Self::RebootSystem => String::from("Reboot System"),
            Self::LockScreen => String::from("Lock Screen"),
            Self::FindFiles(q) => format!("Find Files: {}", q),
        }
    }

    /// Canonical user-facing subtitle describing the action and Collar confirmation requirement.
    pub fn display_subtitle(&self) -> String {
        match self {
            Self::MuteMic => String::from("Silence active microphone input in Quick Settings"),
            Self::SetVolume(v) => format!("Set master audio output volume to {}%", v),
            Self::ToggleDnd => String::from("Toggle Do Not Disturb notification silence"),
            Self::ToggleNightShift => String::from("Toggle warm Night Shift display filter"),
            Self::SwitchPowerProfile(p) => {
                format!("Activate {} power profile in Quick Settings", p.label())
            }
            Self::GraftPackage(pkg) => {
                format!("Collar confirmation required: graft package '{}'", pkg)
            }
            Self::PrunePackage(pkg) => {
                format!("Collar confirmation required: prune package '{}'", pkg)
            }
            Self::HotswapSystem => {
                String::from("Collar confirmation required: live-update system (hotswap)")
            }
            Self::RebootSystem => {
                String::from("Collar confirmation required: Reboot SexOS cleanly")
            }
            Self::LockScreen => String::from("Lock the active Silk Shell desktop session"),
            Self::FindFiles(q) => format!("Search local files matching '{}'", q),
        }
    }
}

/// Output of `parse_nl_intent`, pairing the parsed intent with confidence and Collar gating metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedIntent {
    pub intent: NlIntent,
    /// Confidence score in permille (`0..=1000`).
    pub confidence_permille: u16,
    /// `true` when Collar confirmation must be obtained before execution.
    pub requires_confirmation: bool,
    /// Canonical SexOS Collar verb when confirmation is required.
    pub confirmation_verb: Option<&'static str>,
}

impl ParsedIntent {
    fn new(intent: NlIntent, confidence_permille: u16) -> Self {
        let requires_confirmation = intent.requires_collar_confirmation();
        let confirmation_verb = intent.collar_verb();
        Self {
            intent,
            confidence_permille: confidence_permille.min(1000),
            requires_confirmation,
            confirmation_verb,
        }
    }
}

/// Retrieval channel that produced a `SpotlightHit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotlightSource {
    /// Matched by natural-language intent parser (`parse_nl_intent`).
    NlIntent,
    /// Matched by both `CommandPalette` fuzzy search and semantic trigram cosine recall.
    Blended,
    /// Matched by `CommandPalette` lexical/fuzzy search only.
    LexicalPalette,
    /// Recalled by local trigram cosine similarity when lexical subsequence search missed.
    SemanticRecall,
}

impl SpotlightSource {
    const fn tie_rank(self) -> u8 {
        match self {
            Self::NlIntent => 0,
            Self::Blended => 1,
            Self::LexicalPalette => 2,
            Self::SemanticRecall => 3,
        }
    }
}

/// Unified ranked search result returned by `SemanticSpotlight::search`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotlightHit {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub source: SpotlightSource,
    /// Lexical fuzzy + frecency score from `CommandPalette` (`0` for NL-only or semantic-only hits).
    pub lexical_score: u32,
    /// Semantic character trigram cosine similarity in permille (`0..=1000`).
    pub semantic_permille: u16,
    /// Natural-language intent confidence in permille (`0..=1000`, `0` if non-intent).
    pub intent_confidence_permille: u16,
    /// Final blended score used to rank hits descending.
    pub blended_score: u32,
    /// Collar-safe confirmation flag for destructive/system actions.
    pub requires_confirmation: bool,
    /// Parsed natural-language intent payload (present for `SpotlightSource::NlIntent`).
    pub intent: Option<NlIntent>,
    /// Underlying `CommandPalette` action payload (present for palette-backed hits).
    pub palette_action: Option<PaletteAction>,
}

/// Outcome of executing a parsed `NlIntent` through `DesktopHub::execute_spotlight_intent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpotlightExecution {
    /// Execution was blocked because the desktop session is locked.
    BlockedLocked,
    /// Execution was gated pending explicit Collar confirmation.
    ConfirmationRequired {
        verb: &'static str,
        intent: NlIntent,
    },
    /// Safe local desktop intent was applied directly to `DesktopHub`.
    Applied(HubAction),
    /// Local file search query was dispatched.
    FileSearchDispatched(String),
    /// Confirmed destructive/system intent cleared Collar confirmation for IPC dispatch.
    SystemActionConfirmed {
        verb: &'static str,
        intent: NlIntent,
    },
}

// ── Integer Math & Trigram Cosine Recall ─────────────────────────────────────

/// Pure integer floor square root (`u128 -> u128`, no FPU/SSE instructions).
fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = (128 - n.leading_zeros() + 1) / 2;
    let mut x = 1u128 << shift;
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Normalize text to lowercase ASCII alphanumeric + single spaces.
fn normalize_ascii(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + 2);
    let mut prev_space = true;
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b.to_ascii_lowercase());
            prev_space = false;
        } else if !prev_space {
            out.push(b' ');
            prev_space = true;
        }
    }
    if out.last() == Some(&b' ') {
        out.pop();
    }
    out
}

/// Extract sorted `(trigram_key, count)` frequency vector from normalized text.
///
/// Pads with leading/trailing space so word boundaries contribute trigrams, and
/// falls back to bigrams/unigrams for very short (< 3 byte) inputs.
fn extract_ngram_counts(input: &str) -> Vec<(u32, u32)> {
    let norm = normalize_ascii(input);
    if norm.is_empty() {
        return Vec::new();
    }

    let mut padded = Vec::with_capacity(norm.len() + 2);
    padded.push(b' ');
    padded.extend_from_slice(&norm);
    padded.push(b' ');

    let mut keys: Vec<u32> = Vec::with_capacity(padded.len());
    if padded.len() >= 3 {
        for w in padded.windows(3) {
            let key = ((w[0] as u32) << 16) | ((w[1] as u32) << 8) | (w[2] as u32);
            keys.push(key);
        }
    } else {
        for &b in &norm {
            keys.push(b as u32);
        }
    }

    keys.sort_unstable();

    let mut freqs: Vec<(u32, u32)> = Vec::with_capacity(keys.len());
    for k in keys {
        if let Some(last) = freqs.last_mut() {
            if last.0 == k {
                last.1 = last.1.saturating_add(1);
                continue;
            }
        }
        freqs.push((k, 1));
    }
    freqs
}

/// Compute local character trigram/n-gram cosine similarity in permille (`0..=1000`).
///
/// Uses pure integer arithmetic (`u128` dot product + `isqrt_u128`), requiring zero
/// floating-point or SSE instructions.
pub fn trigram_cosine_permille(a: &str, b: &str) -> u16 {
    let va = extract_ngram_counts(a);
    let vb = extract_ngram_counts(b);
    if va.is_empty() || vb.is_empty() {
        return 0;
    }

    let mut norm_a_sq: u128 = 0;
    for &(_, ca) in &va {
        norm_a_sq += (ca as u128) * (ca as u128);
    }
    let mut norm_b_sq: u128 = 0;
    for &(_, cb) in &vb {
        norm_b_sq += (cb as u128) * (cb as u128);
    }

    let mut dot: u128 = 0;
    let (mut i, mut j) = (0usize, 0usize);
    while i < va.len() && j < vb.len() {
        if va[i].0 == vb[j].0 {
            dot += (va[i].1 as u128) * (vb[j].1 as u128);
            i += 1;
            j += 1;
        } else if va[i].0 < vb[j].0 {
            i += 1;
        } else {
            j += 1;
        }
    }

    if dot == 0 {
        return 0;
    }

    let denom = isqrt_u128(norm_a_sq.saturating_mul(norm_b_sq));
    if denom == 0 {
        return 0;
    }
    ((dot.saturating_mul(1000)) / denom).min(1000) as u16
}

// ── Natural-Language OS Intent Parser ────────────────────────────────────────

/// Lowercase ASCII copy of `s` for deterministic `#![no_std]` matching.
fn to_ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

/// Strip surrounding punctuation from a token while preserving `-`, `_`, `.`, `/`, `%`.
fn clean_token(tok: &str) -> &str {
    tok.trim_matches(|c: char| matches!(c, '?' | '!' | ',' | ';' | ':' | '"' | '\'' | '(' | ')'))
}

/// Tokenize normalized query into cleaned lowercase words.
fn tokenize_lower(lower: &str) -> Vec<&str> {
    lower
        .split_whitespace()
        .map(clean_token)
        .filter(|t| !t.is_empty())
        .collect()
}

fn has_any_token(tokens: &[&str], candidates: &[&str]) -> bool {
    tokens.iter().any(|t| candidates.contains(t))
}

fn contains_phrase(lower: &str, phrase: &str) -> bool {
    lower.contains(phrase)
}

/// Extract a volume percentage `0..=100` from tokens (accepts `"40%"`, `"40"`, `"120%"`).
fn parse_percentage_token(tokens: &[&str]) -> Option<u8> {
    for &tok in tokens {
        let stripped = tok.strip_suffix('%').unwrap_or(tok);
        if !stripped.is_empty() && stripped.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(val) = stripped.parse::<u32>() {
                return Some(val.min(100) as u8);
            }
        }
    }
    None
}

/// Extract the target argument following a verb token, skipping filler words.
fn extract_target_after(tokens: &[&str], verbs: &[&str], fillers: &[&str]) -> Option<String> {
    let verb_pos = tokens.iter().position(|t| verbs.contains(t))?;
    let mut collected: Vec<&str> = Vec::new();
    let mut started = false;
    for &tok in &tokens[verb_pos + 1..] {
        if !started && fillers.contains(&tok) {
            continue;
        }
        started = true;
        collected.push(tok);
    }
    if collected.is_empty() {
        None
    } else {
        Some(collected.join(" "))
    }
}

/// Parse a natural-language user query into a structured `NlIntent` with confidence score
/// and Collar-safe confirmation metadata.
///
/// Recognizes natural phrases across all 11 `NlIntent` variants, such as:
/// - `"mute my microphone"` -> `NlIntent::MuteMic`
/// - `"set volume to 40%"` -> `NlIntent::SetVolume(40)`
/// - `"turn on do not disturb"` -> `NlIntent::ToggleDnd`
/// - `"enable night shift"` -> `NlIntent::ToggleNightShift`
/// - `"switch to battery saver"` -> `NlIntent::SwitchPowerProfile(PowerProfile::BatterySaver)`
/// - `"graft polyamour"` -> `NlIntent::GraftPackage("polyamour")` (Collar confirmation required)
/// - `"prune legacy-app"` -> `NlIntent::PrunePackage("legacy-app")` (Collar confirmation required)
/// - `"hotswap system"` -> `NlIntent::HotswapSystem` (Collar confirmation required)
/// - `"reboot system"` -> `NlIntent::RebootSystem` (Collar confirmation required)
/// - `"lock screen"` -> `NlIntent::LockScreen`
/// - `"find tax pdf"` -> `NlIntent::FindFiles("tax pdf")`
pub fn parse_nl_intent(query: &str) -> Option<ParsedIntent> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = to_ascii_lower(trimmed);
    let tokens = tokenize_lower(&lower);
    if tokens.is_empty() {
        return None;
    }

    // 1. Mute Microphone
    let mentions_mic = has_any_token(&tokens, &["mic", "microphone", "microphones"]);
    if mentions_mic
        && (has_any_token(&tokens, &["mute", "silence", "quiet", "disable"])
            || contains_phrase(&lower, "turn off"))
    {
        let conf = if has_any_token(&tokens, &["mute", "silence"]) {
            950
        } else {
            880
        };
        return Some(ParsedIntent::new(NlIntent::MuteMic, conf));
    }

    // 2. Set Volume (0..=100%)
    let mentions_volume = has_any_token(&tokens, &["volume", "vol", "sound", "audio"]);
    if mentions_volume {
        if let Some(level) = parse_percentage_token(&tokens) {
            let conf = if has_any_token(&tokens, &["volume", "vol"]) {
                950
            } else {
                890
            };
            return Some(ParsedIntent::new(NlIntent::SetVolume(level), conf));
        }
        if has_any_token(&tokens, &["mute", "silence"]) {
            return Some(ParsedIntent::new(NlIntent::SetVolume(0), 880));
        }
    }

    // 3. Toggle Do Not Disturb
    if contains_phrase(&lower, "do not disturb")
        || contains_phrase(&lower, "don't disturb")
        || has_any_token(&tokens, &["dnd"])
    {
        return Some(ParsedIntent::new(NlIntent::ToggleDnd, 950));
    }
    if (contains_phrase(&lower, "silence") || contains_phrase(&lower, "mute"))
        && contains_phrase(&lower, "notification")
    {
        return Some(ParsedIntent::new(NlIntent::ToggleDnd, 880));
    }

    // 4. Toggle Night Shift
    if contains_phrase(&lower, "night shift") || has_any_token(&tokens, &["nightshift"]) {
        return Some(ParsedIntent::new(NlIntent::ToggleNightShift, 950));
    }
    if contains_phrase(&lower, "night light") || contains_phrase(&lower, "blue light") {
        return Some(ParsedIntent::new(NlIntent::ToggleNightShift, 880));
    }

    // 5. Switch Power Profile
    if contains_phrase(&lower, "battery saver")
        || contains_phrase(&lower, "power saver")
        || contains_phrase(&lower, "low power")
        || contains_phrase(&lower, "save battery")
        || contains_phrase(&lower, "eco mode")
    {
        let conf = if contains_phrase(&lower, "battery saver") {
            950
        } else {
            890
        };
        return Some(ParsedIntent::new(
            NlIntent::SwitchPowerProfile(PowerProfile::BatterySaver),
            conf,
        ));
    }
    if contains_phrase(&lower, "performance mode")
        || contains_phrase(&lower, "high performance")
        || contains_phrase(&lower, "max performance")
        || (has_any_token(&tokens, &["switch", "set", "enable", "power", "profile"])
            && has_any_token(&tokens, &["performance"]))
    {
        return Some(ParsedIntent::new(
            NlIntent::SwitchPowerProfile(PowerProfile::Performance),
            930,
        ));
    }
    if contains_phrase(&lower, "balanced mode")
        || contains_phrase(&lower, "balanced power")
        || contains_phrase(&lower, "balanced profile")
        || (has_any_token(&tokens, &["switch", "set", "enable", "power", "profile"])
            && has_any_token(&tokens, &["balanced"]))
    {
        return Some(ParsedIntent::new(
            NlIntent::SwitchPowerProfile(PowerProfile::Balanced),
            920,
        ));
    }

    // 6. Graft Package (Collar-confirmed)
    if has_any_token(&tokens, &["graft", "install"]) {
        if let Some(target) = extract_target_after(
            &tokens,
            &["graft", "install"],
            &["package", "pkg", "app", "the", "a", "please"],
        ) {
            let conf = if has_any_token(&tokens, &["graft"]) {
                960
            } else {
                860
            };
            return Some(ParsedIntent::new(NlIntent::GraftPackage(target), conf));
        }
    }

    // 7. Prune Package (Collar-confirmed)
    if has_any_token(&tokens, &["prune", "uninstall"])
        || (has_any_token(&tokens, &["remove"])
            && has_any_token(&tokens, &["package", "pkg", "app"]))
    {
        if let Some(target) = extract_target_after(
            &tokens,
            &["prune", "uninstall", "remove"],
            &["package", "pkg", "app", "the", "a", "please"],
        ) {
            let conf = if has_any_token(&tokens, &["prune"]) {
                960
            } else {
                860
            };
            return Some(ParsedIntent::new(NlIntent::PrunePackage(target), conf));
        }
    }

    // 8. Hotswap System (Collar-confirmed)
    if has_any_token(&tokens, &["hotswap"])
        || contains_phrase(&lower, "hot swap")
        || contains_phrase(&lower, "live update")
        || contains_phrase(&lower, "live-update")
    {
        let conf = if has_any_token(&tokens, &["hotswap"]) {
            950
        } else {
            870
        };
        return Some(ParsedIntent::new(NlIntent::HotswapSystem, conf));
    }

    // 9. Reboot System (Collar-confirmed)
    if has_any_token(&tokens, &["reboot"])
        || contains_phrase(&lower, "power cycle")
        || (has_any_token(&tokens, &["restart"])
            && has_any_token(&tokens, &["system", "computer", "machine", "os", "now"]))
    {
        let conf = if has_any_token(&tokens, &["reboot"]) {
            960
        } else {
            880
        };
        return Some(ParsedIntent::new(NlIntent::RebootSystem, conf));
    }

    // 10. Lock Screen
    if contains_phrase(&lower, "lock screen")
        || contains_phrase(&lower, "lock my screen")
        || contains_phrase(&lower, "lock session")
        || contains_phrase(&lower, "lock desktop")
        || contains_phrase(&lower, "lock computer")
        || (tokens.len() == 1 && tokens[0] == "lock")
    {
        return Some(ParsedIntent::new(NlIntent::LockScreen, 950));
    }

    // 11. Find Files
    if has_any_token(&tokens, &["find", "locate"])
        || contains_phrase(&lower, "search for")
        || contains_phrase(&lower, "look for")
    {
        let fillers = &[
            "file", "files", "document", "documents", "my", "the", "a", "an", "for", "me",
        ];
        if let Some(target) =
            extract_target_after(&tokens, &["find", "locate", "search", "look"], fillers)
        {
            let conf = if has_any_token(&tokens, &["find", "locate"]) {
                920
            } else {
                860
            };
            return Some(ParsedIntent::new(NlIntent::FindFiles(target), conf));
        }
    }

    None
}

// ── Semantic Spotlight Blended Router ────────────────────────────────────────

fn palette_action_requires_confirmation(action: &PaletteAction) -> bool {
    matches!(
        action,
        PaletteAction::System(
            SystemActionKind::Graft
                | SystemActionKind::Prune
                | SystemActionKind::Hotswap
                | SystemActionKind::Reboot
        )
    )
}

fn entry_semantic_document(entry: &PaletteEntry) -> String {
    let mut doc = String::with_capacity(entry.title.len() + entry.subtitle.len() + 32);
    doc.push_str(&entry.title);
    doc.push(' ');
    doc.push_str(&entry.subtitle);
    for kw in &entry.keywords {
        doc.push(' ');
        doc.push_str(kw);
    }
    doc
}

/// Unified Semantic Spotlight & Natural-Language Action Router.
///
/// Blends `CommandPalette` lexical/fuzzy search with `parse_nl_intent` and local
/// trigram cosine recall (`trigram_cosine_permille`).
#[derive(Clone, Debug)]
pub struct SemanticSpotlight {
    min_semantic_permille: u16,
    semantic_weight_permille: u16,
    max_results: usize,
}

impl Default for SemanticSpotlight {
    fn default() -> Self {
        Self::new()
    }
}

impl SemanticSpotlight {
    pub const fn new() -> Self {
        Self {
            min_semantic_permille: DEFAULT_MIN_SEMANTIC_PERMILLE,
            semantic_weight_permille: DEFAULT_SEMANTIC_WEIGHT_PERMILLE,
            max_results: DEFAULT_MAX_RESULTS,
        }
    }

    pub fn set_min_semantic_permille(&mut self, permille: u16) {
        self.min_semantic_permille = permille.min(1000);
    }

    pub fn set_semantic_weight_permille(&mut self, weight: u16) {
        self.semantic_weight_permille = weight.min(1000);
    }

    pub fn set_max_results(&mut self, max_results: usize) {
        self.max_results = max_results.max(1);
    }

    /// Search across natural-language intents, `CommandPalette` lexical/fuzzy matches,
    /// and local trigram cosine semantic recall, returning deterministically ranked hits.
    pub fn search(
        &self,
        palette: &CommandPalette,
        query: &str,
        now_ms: u64,
    ) -> Vec<SpotlightHit> {
        let trimmed = query.trim();
        let mut hits: Vec<SpotlightHit> = Vec::new();

        // Empty query: surface frecency-ranked CommandPalette entries directly.
        if trimmed.is_empty() {
            for m in palette.search_query("", now_ms) {
                let requires_confirmation = palette_action_requires_confirmation(&m.action);
                hits.push(SpotlightHit {
                    id: m.id,
                    title: m.title,
                    subtitle: m.subtitle,
                    source: SpotlightSource::LexicalPalette,
                    lexical_score: m.total_score,
                    semantic_permille: 0,
                    intent_confidence_permille: 0,
                    blended_score: m.total_score,
                    requires_confirmation,
                    intent: None,
                    palette_action: Some(m.action),
                });
            }
            hits.truncate(self.max_results);
            return hits;
        }

        // 1. Natural-language OS intent channel.
        if let Some(parsed) = parse_nl_intent(trimmed) {
            let title = parsed.intent.display_title();
            let subtitle = parsed.intent.display_subtitle();
            let id = parsed.intent.hit_id();
            let sem = trigram_cosine_permille(trimmed, &title);
            let blended_score = (parsed.confidence_permille as u32).saturating_add(200);
            hits.push(SpotlightHit {
                id,
                title,
                subtitle,
                source: SpotlightSource::NlIntent,
                lexical_score: 0,
                semantic_permille: sem,
                intent_confidence_permille: parsed.confidence_permille,
                blended_score,
                requires_confirmation: parsed.requires_confirmation,
                intent: Some(parsed.intent),
                palette_action: None,
            });
        }

        // 2. Lexical / fuzzy CommandPalette channel + semantic boost.
        let lexical_matches = palette.search_query(trimmed, now_ms);
        let mut seen_ids: Vec<String> = Vec::with_capacity(lexical_matches.len());

        for m in lexical_matches {
            seen_ids.push(m.id.clone());
            let sem = if let Some(entry) = palette.entries().iter().find(|e| e.id == m.id) {
                let doc = entry_semantic_document(entry);
                let title_sem = trigram_cosine_permille(trimmed, &entry.title);
                let doc_sem = trigram_cosine_permille(trimmed, &doc);
                title_sem.max(doc_sem)
            } else {
                trigram_cosine_permille(trimmed, &m.title)
            };

            let sem_boost = ((sem as u32).saturating_mul(self.semantic_weight_permille as u32)) / 1000;
            let blended_score = m.total_score.saturating_add(sem_boost);
            let source = if sem >= self.min_semantic_permille {
                SpotlightSource::Blended
            } else {
                SpotlightSource::LexicalPalette
            };
            let requires_confirmation = palette_action_requires_confirmation(&m.action);

            hits.push(SpotlightHit {
                id: m.id,
                title: m.title,
                subtitle: m.subtitle,
                source,
                lexical_score: m.total_score,
                semantic_permille: sem,
                intent_confidence_permille: 0,
                blended_score,
                requires_confirmation,
                intent: None,
                palette_action: Some(m.action),
            });
        }

        // 3. Semantic trigram cosine recall for palette entries missed by strict fuzzy subsequence.
        let cat_filter: Option<PaletteCategory> = palette.category_filter();
        for entry in palette.entries() {
            if let Some(filter) = cat_filter {
                if entry.category != filter {
                    continue;
                }
            }
            if seen_ids.iter().any(|id| id == &entry.id) {
                continue;
            }

            let doc = entry_semantic_document(entry);
            let title_sem = trigram_cosine_permille(trimmed, &entry.title);
            let doc_sem = trigram_cosine_permille(trimmed, &doc);
            let sem = title_sem.max(doc_sem);

            if sem >= self.min_semantic_permille {
                let frec = palette.frecency_bonus(&entry.id, now_ms);
                let sem_score =
                    ((sem as u32).saturating_mul(self.semantic_weight_permille as u32)) / 1000;
                let blended_score = sem_score.saturating_add(frec);
                let requires_confirmation = palette_action_requires_confirmation(&entry.action);

                hits.push(SpotlightHit {
                    id: entry.id.clone(),
                    title: entry.title.clone(),
                    subtitle: entry.subtitle.clone(),
                    source: SpotlightSource::SemanticRecall,
                    lexical_score: 0,
                    semantic_permille: sem,
                    intent_confidence_permille: 0,
                    blended_score,
                    requires_confirmation,
                    intent: None,
                    palette_action: Some(entry.action.clone()),
                });
            }
        }

        hits.sort_by(|a, b| {
            b.blended_score
                .cmp(&a.blended_score)
                .then_with(|| a.source.tie_rank().cmp(&b.source.tie_rank()))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.id.cmp(&b.id))
        });

        hits.truncate(self.max_results);
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{DesktopHub, DesktopWindow, DndMode, QuickSlider, QuickTile};

    #[test]
    fn parse_nl_intent_covers_all_eleven_variants() {
        // 1. MuteMic
        let p = parse_nl_intent("mute my microphone").expect("MuteMic");
        assert_eq!(p.intent, NlIntent::MuteMic);
        assert!(p.confidence_permille >= 900);
        assert!(!p.requires_confirmation);

        // 2. SetVolume
        let p = parse_nl_intent("set volume to 40%").expect("SetVolume");
        assert_eq!(p.intent, NlIntent::SetVolume(40));
        assert!(p.confidence_permille >= 900);
        assert!(!p.requires_confirmation);

        // Volume clamps above 100%
        let p_clamp = parse_nl_intent("volume 180%").expect("SetVolume clamped");
        assert_eq!(p_clamp.intent, NlIntent::SetVolume(100));

        // 3. ToggleDnd
        let p = parse_nl_intent("turn on do not disturb").expect("ToggleDnd");
        assert_eq!(p.intent, NlIntent::ToggleDnd);
        assert!(!p.requires_confirmation);

        // 4. ToggleNightShift
        let p = parse_nl_intent("enable night shift").expect("ToggleNightShift");
        assert_eq!(p.intent, NlIntent::ToggleNightShift);
        assert!(!p.requires_confirmation);

        // 5. SwitchPowerProfile (all three profiles)
        let p = parse_nl_intent("switch to battery saver").expect("BatterySaver");
        assert_eq!(
            p.intent,
            NlIntent::SwitchPowerProfile(PowerProfile::BatterySaver)
        );
        assert!(!p.requires_confirmation);

        let p = parse_nl_intent("enable performance mode").expect("Performance");
        assert_eq!(
            p.intent,
            NlIntent::SwitchPowerProfile(PowerProfile::Performance)
        );

        let p = parse_nl_intent("switch to balanced mode").expect("Balanced");
        assert_eq!(
            p.intent,
            NlIntent::SwitchPowerProfile(PowerProfile::Balanced)
        );

        // 6. GraftPackage
        let p = parse_nl_intent("graft polyamour").expect("GraftPackage");
        assert_eq!(p.intent, NlIntent::GraftPackage(String::from("polyamour")));
        assert!(p.requires_confirmation);
        assert_eq!(p.confirmation_verb, Some("graft"));

        // 7. PrunePackage
        let p = parse_nl_intent("prune old-editor").expect("PrunePackage");
        assert_eq!(p.intent, NlIntent::PrunePackage(String::from("old-editor")));
        assert!(p.requires_confirmation);
        assert_eq!(p.confirmation_verb, Some("prune"));

        // 8. HotswapSystem
        let p = parse_nl_intent("hotswap system").expect("HotswapSystem");
        assert_eq!(p.intent, NlIntent::HotswapSystem);
        assert!(p.requires_confirmation);
        assert_eq!(p.confirmation_verb, Some("hotswap"));

        // 9. RebootSystem
        let p = parse_nl_intent("reboot now").expect("RebootSystem");
        assert_eq!(p.intent, NlIntent::RebootSystem);
        assert!(p.requires_confirmation);
        assert_eq!(p.confirmation_verb, Some("Reboot"));

        // 10. LockScreen
        let p = parse_nl_intent("lock my screen").expect("LockScreen");
        assert_eq!(p.intent, NlIntent::LockScreen);
        assert!(!p.requires_confirmation);

        // 11. FindFiles
        let p = parse_nl_intent("find tax pdf").expect("FindFiles");
        assert_eq!(p.intent, NlIntent::FindFiles(String::from("tax pdf")));
        assert!(!p.requires_confirmation);
    }

    #[test]
    fn trigram_cosine_recalls_typos_and_paraphrases_without_fpu() {
        assert_eq!(trigram_cosine_permille("Kaleidoscope", "kaleidoscope"), 1000);
        assert_eq!(trigram_cosine_permille("", "anything"), 0);
        assert_eq!(trigram_cosine_permille("zzzz", "aaaa"), 0);

        // Transposed typo where strict subsequence fuzzy_score returns None.
        let typo_sim = trigram_cosine_permille("kaliedoscope", "Kaleidoscope");
        assert!(
            typo_sim >= 500,
            "expected high trigram cosine for transposed typo, got {typo_sim}"
        );

        let unrelated_sim = trigram_cosine_permille("kaliedoscope", "Battery Saver");
        assert!(typo_sim > unrelated_sim);
    }

    #[test]
    fn blended_lexical_and_semantic_ranking_surfaces_intents_and_typo_recall() {
        let mut palette = CommandPalette::new();
        palette.upsert_entry(
            PaletteEntry::new(
                "app:kaleidoscope",
                PaletteCategory::App,
                "Kaleidoscope",
                "Privacy web browser",
                PaletteAction::LaunchApp(String::from("Kaleidoscope")),
            )
            .with_keywords(&["browser", "web"]),
        );
        palette.upsert_entry(
            PaletteEntry::new(
                "app:spindle",
                PaletteCategory::App,
                "Spindle",
                "GPU terminal emulator",
                PaletteAction::LaunchApp(String::from("Spindle")),
            )
            .with_keywords(&["terminal", "shell"]),
        );

        let spotlight = SemanticSpotlight::new();

        // Typo ("kaliedoscope") fails strict subsequence fuzzy_score, yet SemanticRecall catches it!
        assert!(palette.search_query("kaliedoscope", 1_000).is_empty());
        let typo_hits = spotlight.search(&palette, "kaliedoscope", 1_000);
        assert!(!typo_hits.is_empty());
        assert_eq!(typo_hits[0].id, "app:kaleidoscope");
        assert_eq!(typo_hits[0].source, SpotlightSource::SemanticRecall);
        assert!(typo_hits[0].semantic_permille >= 500);

        // Exact/fuzzy query blends lexical + semantic boost.
        let blended_hits = spotlight.search(&palette, "spindle", 1_000);
        assert_eq!(blended_hits[0].id, "app:spindle");
        assert_eq!(blended_hits[0].source, SpotlightSource::Blended);
        assert!(blended_hits[0].blended_score > blended_hits[0].lexical_score);

        // Natural-language query ranks the NL intent at the top with Collar confirmation metadata.
        let graft_hits = spotlight.search(&palette, "graft polyamour", 1_000);
        assert!(!graft_hits.is_empty());
        assert_eq!(graft_hits[0].source, SpotlightSource::NlIntent);
        assert_eq!(
            graft_hits[0].intent,
            Some(NlIntent::GraftPackage(String::from("polyamour")))
        );
        assert!(graft_hits[0].requires_confirmation);
    }

    #[test]
    fn destructive_and_system_intents_require_collar_confirmation() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);

        let gated_intents = [
            (NlIntent::GraftPackage(String::from("polyamour")), "graft"),
            (NlIntent::PrunePackage(String::from("legacy")), "prune"),
            (NlIntent::HotswapSystem, "hotswap"),
            (NlIntent::RebootSystem, "Reboot"),
        ];

        for (intent, expected_verb) in gated_intents {
            assert!(intent.requires_collar_confirmation());
            // Without Collar confirmation, DesktopHub refuses direct execution.
            let unconfirmed = hub.execute_spotlight_intent(&intent, false, 1_100);
            assert_eq!(
                unconfirmed,
                SpotlightExecution::ConfirmationRequired {
                    verb: expected_verb,
                    intent: intent.clone(),
                }
            );

            // With Collar confirmation, DesktopHub authorizes IPC dispatch.
            let confirmed = hub.execute_spotlight_intent(&intent, true, 1_200);
            assert_eq!(
                confirmed,
                SpotlightExecution::SystemActionConfirmed {
                    verb: expected_verb,
                    intent,
                }
            );
        }
    }

    #[test]
    fn desktop_hub_spotlight_integration_executes_safe_intents_and_respects_lock() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        hub.register_window(
            DesktopWindow::tiled(701, 1, "Quil", "Tax Return Notes", 0, 1280, 720),
            true,
        );

        // 1. Mute microphone via NL intent.
        assert!(!hub.quick_settings.is_mic_muted());
        let hits = hub.spotlight_search("mute my microphone", 1_100);
        let mic_intent = hits[0].intent.clone().expect("MuteMic intent");
        assert_eq!(mic_intent, NlIntent::MuteMic);
        let res = hub.execute_spotlight_intent(&mic_intent, false, 1_100);
        assert_eq!(res, SpotlightExecution::Applied(HubAction::None));
        assert!(hub.quick_settings.is_mic_muted());

        // 2. Set volume to 40%.
        let hits = hub.spotlight_search("set volume to 40%", 1_200);
        let vol_intent = hits[0].intent.clone().expect("SetVolume intent");
        assert_eq!(vol_intent, NlIntent::SetVolume(40));
        hub.execute_spotlight_intent(&vol_intent, false, 1_200);
        assert_eq!(hub.quick_settings.slider_value(QuickSlider::Volume), 40);

        // 3. Turn on Do Not Disturb (updates both NotificationCenter and QuickSettings).
        let hits = hub.spotlight_search("turn on do not disturb", 1_300);
        let dnd_intent = hits[0].intent.clone().expect("ToggleDnd intent");
        let res = hub.execute_spotlight_intent(&dnd_intent, false, 1_300);
        assert_eq!(
            res,
            SpotlightExecution::Applied(HubAction::DndToggled {
                mode: DndMode::Manual
            })
        );
        assert_eq!(hub.notifications.dnd_mode(), DndMode::Manual);
        assert!(hub.quick_settings.tile_enabled(QuickTile::DoNotDisturb));

        // 4. Toggle Night Shift.
        let hits = hub.spotlight_search("turn on night shift", 1_400);
        let ns_intent = hits[0].intent.clone().expect("ToggleNightShift intent");
        hub.execute_spotlight_intent(&ns_intent, false, 1_400);
        assert!(hub.quick_settings.tile_enabled(QuickTile::NightShift));

        // 5. Switch to Battery Saver power profile.
        let hits = hub.spotlight_search("switch to battery saver", 1_500);
        let pp_intent = hits[0].intent.clone().expect("SwitchPowerProfile intent");
        hub.execute_spotlight_intent(&pp_intent, false, 1_500);
        assert_eq!(hub.quick_settings.power_profile(), PowerProfile::BatterySaver);

        // 6. Find files dispatches query while also recalling matching windows.
        let hits = hub.spotlight_search("find tax pdf", 1_600);
        let ff_intent = hits[0].intent.clone().expect("FindFiles intent");
        assert_eq!(ff_intent, NlIntent::FindFiles(String::from("tax pdf")));
        assert_eq!(
            hub.execute_spotlight_intent(&ff_intent, false, 1_600),
            SpotlightExecution::FileSearchDispatched(String::from("tax pdf"))
        );

        // 7. Lock screen via NL intent fences subsequent spotlight executions.
        let hits = hub.spotlight_search("lock screen", 1_700);
        let lock_intent = hits[0].intent.clone().expect("LockScreen intent");
        assert_eq!(
            hub.execute_spotlight_intent(&lock_intent, false, 1_700),
            SpotlightExecution::Applied(HubAction::Locked)
        );
        assert!(hub.is_locked());
        assert_eq!(
            hub.execute_spotlight_intent(&NlIntent::SetVolume(80), false, 1_800),
            SpotlightExecution::BlockedLocked
        );
    }
}
