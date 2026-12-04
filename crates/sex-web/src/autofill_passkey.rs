// SPDX-License-Identifier: GPL-3.0-only
//! Unified Chastity/Passkey autofill coordinator (`#![no_std]` + `alloc`):
//! - Strict same-origin + secure-context enforcement (`https://`, plus optional `http://localhost`)
//! - Phishing / lookalike punycode (`xn--`), non-ASCII homoglyph, and confusable-skeleton warning gate
//! - Explicit user-gesture requirement with zero silent cross-origin or hidden-field autofill
//! - Conditional-UI Passkey + Chastity password candidate ranking (passkey-first, exact-origin,
//!   pinned, recency, and usage frequency)

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::webauthn::{validate_rp_id, PasskeyVault};

/// Classification of an HTML form input eligible (or ineligible) for autofill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFieldKind {
    /// Standard username / email input (`autocomplete="username"`).
    Username,
    /// Current password input (`autocomplete="current-password"`).
    Password,
    /// New password creation input (`autocomplete="new-password"`).
    NewPassword,
    /// One-time TOTP / verification code input (`autocomplete="one-time-code"`).
    OneTimeCode,
    /// WebAuthn Conditional UI input (`autocomplete="username webauthn"`).
    PasskeyConditional,
}

/// Security and UX policy governing [`AutofillController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutofillPolicy {
    /// Require a secure context (`https://`, or `http://localhost` when `allow_localhost_http` is set).
    pub require_secure_context: bool,
    /// Permit `http://localhost` and `http://*.localhost` as secure contexts (W3C Secure Contexts).
    pub allow_localhost_http: bool,
    /// Require an explicit user gesture before any credential fill occurs.
    pub require_user_gesture: bool,
    /// Reject hidden, offscreen, zero-opacity, readonly, or disabled fields.
    pub block_hidden_fields: bool,
    /// Reject fields hosted in a cross-origin iframe relative to the top-level document.
    pub block_cross_origin_frames: bool,
    /// Reject forms whose `action` submits credentials to a different origin.
    pub block_cross_origin_form_action: bool,
    /// Gate autofill behind an explicit phishing warning on punycode (`xn--`) or non-ASCII hosts.
    pub warn_on_punycode: bool,
    /// Gate autofill behind an explicit phishing warning when the host is a confusable lookalike
    /// of a stored credential's host.
    pub warn_on_lookalike: bool,
    /// Rank Passkeys ahead of passwords in conditional UI and username prompts.
    pub prefer_passkeys: bool,
    /// Allow Passkey candidates to appear in `Username` / `PasskeyConditional` prompts.
    pub enable_conditional_ui: bool,
}

impl Default for AutofillPolicy {
    fn default() -> Self {
        Self {
            require_secure_context: true,
            allow_localhost_http: true,
            require_user_gesture: true,
            block_hidden_fields: true,
            block_cross_origin_frames: true,
            block_cross_origin_form_action: true,
            warn_on_punycode: true,
            warn_on_lookalike: true,
            prefer_passkeys: true,
            enable_conditional_ui: true,
        }
    }
}

/// Phishing or lookalike warning attached to an origin before autofill is permitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhishingWarning {
    /// Host contains an ACE punycode IDN label (`xn--...`).
    PunycodeLabel { host: String },
    /// Host contains non-ASCII / potential homoglyph characters.
    NonAsciiHomoglyph { host: String },
    /// Host is a visual lookalike / confusable skeleton match of a saved credential host.
    ConfusableLookalike { host: String, similar_to: String },
}

/// Errors returned when an autofill query or fill is rejected by security gates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutofillError {
    InvalidOrigin,
    InsecureContext,
    CrossOriginFrame {
        top_level: String,
        frame: String,
    },
    CrossOriginFormAction {
        page_origin: String,
        action_origin: String,
    },
    HiddenOrInertField,
    UserGestureRequired,
    PhishingWarningUnacknowledged(Vec<PhishingWarning>),
    CredentialNotFound,
    FieldKindMismatch,
    UserVerificationRequired,
    RpIdMismatch,
}

/// Metadata describing a target DOM input field for autofill validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFieldDescriptor {
    pub field_id: String,
    pub kind: FormFieldKind,
    pub visible: bool,
    pub offscreen: bool,
    pub opacity_zero: bool,
    pub readonly: bool,
    pub disabled: bool,
    pub frame_origin: String,
    pub form_action_origin: Option<String>,
}

impl FormFieldDescriptor {
    /// Creates a visible, interactive, same-origin form field descriptor.
    pub fn visible(
        field_id: impl Into<String>,
        kind: FormFieldKind,
        frame_origin: impl Into<String>,
    ) -> Self {
        Self {
            field_id: field_id.into(),
            kind,
            visible: true,
            offscreen: false,
            opacity_zero: false,
            readonly: false,
            disabled: false,
            frame_origin: frame_origin.into(),
            form_action_origin: None,
        }
    }

    /// Returns `true` if the field is hidden, offscreen, zero-opacity, readonly, or disabled.
    #[inline]
    pub const fn is_hidden_or_inert(&self) -> bool {
        !self.visible || self.offscreen || self.opacity_zero || self.readonly || self.disabled
    }
}

/// A password / OTP credential stored in the Chastity vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordCredential {
    pub id: String,
    pub origin: String,
    pub username: String,
    pub password: String,
    pub display_name: String,
    pub totp_code: Option<String>,
    pub last_used_ms: u64,
    pub use_count: u32,
    pub pinned: bool,
}

/// Candidate payload surfaced in the autofill / conditional-UI picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateKind {
    Passkey {
        credential_id: Vec<u8>,
        rp_id: String,
        user_name: String,
        user_display_name: String,
        exact_origin_match: bool,
    },
    Password {
        credential_id: String,
        origin: String,
        username: String,
        display_name: String,
    },
    OneTimeCode {
        credential_id: String,
        origin: String,
        username: String,
    },
}

/// Ranked autofill suggestion returned by [`AutofillController::query_candidates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutofillCandidate {
    pub kind: CandidateKind,
    pub score: u32,
    pub last_used_ms: u64,
}

/// Result of querying autofill candidates for a focused form field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateQueryResult {
    pub canonical_origin: String,
    pub warnings: Vec<PhishingWarning>,
    pub candidates: Vec<AutofillCandidate>,
}

/// Request context for executing an autofill action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutofillFillRequest {
    pub top_level_origin: String,
    pub field: FormFieldDescriptor,
    pub user_gesture: bool,
    pub user_verified: bool,
    pub acknowledged_warning: bool,
    pub now_ms: u64,
}

/// Outcome of a permitted autofill action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutofillFillOutcome {
    FilledText {
        field_id: String,
        value: String,
        credential_id: String,
    },
    PasskeySelected {
        field_id: String,
        credential_id: Vec<u8>,
        rp_id: String,
        user_name: String,
    },
}

/// Telemetry counters for [`AutofillController`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutofillStats {
    pub queries_evaluated: u64,
    pub fills_completed: u64,
    pub passkey_fills: u64,
    pub password_fills: u64,
    pub otp_fills: u64,
    pub blocked_insecure: u64,
    pub blocked_cross_origin: u64,
    pub blocked_hidden_field: u64,
    pub blocked_no_gesture: u64,
    pub blocked_phishing_warning: u64,
}

/// Parsed canonical origin tuple `(scheme, host, port)` with default-port normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedOrigin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl ParsedOrigin {
    fn parse(input: &str) -> Result<Self, AutofillError> {
        let trimmed = input.trim();
        if trimmed.is_empty()
            || trimmed
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(AutofillError::InvalidOrigin);
        }
        let (scheme_raw, rest) = trimmed
            .split_once("://")
            .ok_or(AutofillError::InvalidOrigin)?;
        if scheme_raw.is_empty()
            || !scheme_raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return Err(AutofillError::InvalidOrigin);
        }
        let scheme = scheme_raw.to_ascii_lowercase();
        let authority = rest
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err(AutofillError::InvalidOrigin);
        }
        let (host_raw, port) = if let Some(after_open) = authority.strip_prefix('[') {
            let (ipv6, tail) = after_open
                .split_once(']')
                .ok_or(AutofillError::InvalidOrigin)?;
            if ipv6.is_empty() {
                return Err(AutofillError::InvalidOrigin);
            }
            let port = if tail.is_empty() {
                None
            } else if let Some(p_str) = tail.strip_prefix(':') {
                Some(p_str.parse::<u16>().map_err(|_| AutofillError::InvalidOrigin)?)
            } else {
                return Err(AutofillError::InvalidOrigin);
            };
            (ipv6, port)
        } else if let Some((h, p_str)) = authority.rsplit_once(':') {
            let port = p_str.parse::<u16>().map_err(|_| AutofillError::InvalidOrigin)?;
            (h, Some(port))
        } else {
            (authority, None)
        };

        let host = host_raw.trim_matches('.').to_ascii_lowercase();
        if host.is_empty() || host.len() > 253 {
            return Err(AutofillError::InvalidOrigin);
        }
        // Normalize default ports so `https://example.com:443` == `https://example.com`.
        let normalized_port = match (scheme.as_str(), port) {
            ("https", Some(443)) | ("http", Some(80)) => None,
            _ => port,
        };
        Ok(Self {
            scheme,
            host,
            port: normalized_port,
        })
    }

    fn canonical(&self) -> String {
        let mut out = String::with_capacity(self.scheme.len() + 3 + self.host.len() + 6);
        out.push_str(&self.scheme);
        out.push_str("://");
        if self.host.contains(':') {
            out.push('[');
            out.push_str(&self.host);
            out.push(']');
        } else {
            out.push_str(&self.host);
        }
        if let Some(p) = self.port {
            out.push(':');
            push_u16(&mut out, p);
        }
        out
    }

    fn is_secure(&self, allow_localhost_http: bool) -> bool {
        if self.scheme == "https" {
            return true;
        }
        if allow_localhost_http
            && self.scheme == "http"
            && (self.host == "localhost"
                || self.host.ends_with(".localhost")
                || self.host == "127.0.0.1"
                || self.host == "::1")
        {
            return true;
        }
        false
    }
}

fn push_u16(out: &mut String, mut n: u16) {
    let mut buf = [0u8; 5];
    let mut i = 0;
    if n == 0 {
        out.push('0');
        return;
    }
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i += 1;
    }
    while i > 0 {
        i -= 1;
        out.push(buf[i] as char);
    }
}

/// Returns `true` if any DNS label starts with the ACE punycode prefix `xn--`.
pub fn has_punycode_label(host: &str) -> bool {
    host.split('.').any(|label| {
        label.len() >= 4 && label.as_bytes()[..4].eq_ignore_ascii_case(b"xn--")
    })
}

/// Returns `true` if `host` contains any non-ASCII character (potential IDN homoglyph).
pub fn has_non_ascii_host(host: &str) -> bool {
    !host.is_ascii()
}

/// Maps common ASCII lookalike digits/characters and Cyrillic/Greek homoglyphs to a
/// canonical Latin skeleton for phishing detection (e.g. `paypa1` -> `paypal`, `g00gle` -> `google`).
fn confusable_skeleton(host: &str) -> String {
    let mut out = String::with_capacity(host.len());
    for ch in host.chars() {
        let mapped = match ch.to_ascii_lowercase() {
            '0' => 'o',
            '1' | 'l' | 'i' => 'l',
            '5' => 's',
            '3' => 'e',
            '4' => 'a',
            // Common Cyrillic homoglyphs
            '\u{0430}' | '\u{0410}' => 'a', // а / А
            '\u{0435}' | '\u{0415}' => 'e', // е / Е
            '\u{043E}' | '\u{041E}' => 'o', // о / О
            '\u{0440}' | '\u{0420}' => 'p', // р / Р
            '\u{0441}' | '\u{0421}' => 'c', // с / С
            '\u{0443}' | '\u{0423}' => 'y', // у / У
            '\u{0445}' | '\u{0425}' => 'x', // х / Х
            '\u{0456}' | '\u{0406}' => 'l', // і / І
            // Common Greek homoglyphs
            '\u{03B1}' | '\u{0391}' => 'a', // α / Α
            '\u{03BF}' | '\u{039F}' => 'o', // ο / Ο
            '\u{03C1}' | '\u{03A1}' => 'p', // ρ / Ρ
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Computes bounded Levenshtein edit distance (capped at `max_dist + 1`) between two ASCII slices.
fn bounded_edit_distance(a: &[u8], b: &[u8], max_dist: usize) -> usize {
    if a.len().abs_diff(b.len()) > max_dist {
        return max_dist + 1;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = alloc::vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        let mut row_min = curr[0];
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let del = prev[j + 1] + 1;
            let ins = curr[j] + 1;
            let sub = prev[j] + cost;
            let v = del.min(ins).min(sub);
            curr[j + 1] = v;
            if v < row_min {
                row_min = v;
            }
        }
        if row_min > max_dist {
            return max_dist + 1;
        }
        prev.copy_from_slice(&curr);
    }
    prev[b.len()]
}

/// Checks if `candidate_host` is a suspicious lookalike of `known_host` (different hosts whose
/// confusable skeletons match or are within edit distance 1 on a >= 6-char host).
fn is_lookalike_host(candidate_host: &str, known_host: &str) -> bool {
    if candidate_host == known_host {
        return false;
    }
    // Ignore legitimate subdomain relationships (e.g. `login.example.com` vs `example.com`).
    if candidate_host.ends_with(known_host)
        && candidate_host.len() > known_host.len() + 1
        && candidate_host.as_bytes()[candidate_host.len() - known_host.len() - 1] == b'.'
    {
        return false;
    }
    if known_host.ends_with(candidate_host)
        && known_host.len() > candidate_host.len() + 1
        && known_host.as_bytes()[known_host.len() - candidate_host.len() - 1] == b'.'
    {
        return false;
    }
    let skel_a = confusable_skeleton(candidate_host);
    let skel_b = confusable_skeleton(known_host);
    if skel_a == skel_b {
        return true;
    }
    if skel_a.len() >= 6
        && skel_b.len() >= 6
        && bounded_edit_distance(skel_a.as_bytes(), skel_b.as_bytes(), 1) == 1
    {
        return true;
    }
    false
}

/// Unified Chastity password & Passkey autofill coordinator.
#[derive(Debug, Clone, Default)]
pub struct AutofillController {
    policy: AutofillPolicy,
    passwords: Vec<PasswordCredential>,
    passkeys: PasskeyVault,
    stats: AutofillStats,
}

impl AutofillController {
    /// Creates a new controller with the default hardened [`AutofillPolicy`].
    pub fn new() -> Self {
        Self {
            policy: AutofillPolicy::default(),
            passwords: Vec::new(),
            passkeys: PasskeyVault::new(),
            stats: AutofillStats::default(),
        }
    }

    /// Creates a new controller with an explicit [`AutofillPolicy`].
    pub fn with_policy(policy: AutofillPolicy) -> Self {
        Self {
            policy,
            passwords: Vec::new(),
            passkeys: PasskeyVault::new(),
            stats: AutofillStats::default(),
        }
    }

    #[inline]
    pub const fn policy(&self) -> AutofillPolicy {
        self.policy
    }

    #[inline]
    pub fn set_policy(&mut self, policy: AutofillPolicy) {
        self.policy = policy;
    }

    #[inline]
    pub const fn stats(&self) -> AutofillStats {
        self.stats
    }

    #[inline]
    pub fn passkey_vault(&self) -> &PasskeyVault {
        &self.passkeys
    }

    #[inline]
    pub fn passkey_vault_mut(&mut self) -> &mut PasskeyVault {
        &mut self.passkeys
    }

    /// Stores or updates a Chastity password credential after canonicalizing its origin.
    pub fn add_password(&mut self, mut cred: PasswordCredential) -> Result<(), AutofillError> {
        let parsed = ParsedOrigin::parse(&cred.origin)?;
        cred.origin = parsed.canonical();
        if let Some(existing) = self.passwords.iter_mut().find(|c| c.id == cred.id) {
            *existing = cred;
        } else {
            self.passwords.push(cred);
        }
        Ok(())
    }

    /// Removes a stored password credential by `id`. Returns `true` if removed.
    pub fn remove_password(&mut self, id: &str) -> bool {
        let before = self.passwords.len();
        self.passwords.retain(|c| c.id != id);
        self.passwords.len() != before
    }

    /// Inspects `origin` for punycode (`xn--`), non-ASCII homoglyphs, and confusable lookalike
    /// similarity against all saved Chastity origins.
    pub fn inspect_phishing_warnings(&self, origin: &str) -> Result<Vec<PhishingWarning>, AutofillError> {
        let parsed = ParsedOrigin::parse(origin)?;
        let mut warnings = Vec::new();
        if self.policy.warn_on_punycode {
            if has_punycode_label(&parsed.host) {
                warnings.push(PhishingWarning::PunycodeLabel {
                    host: parsed.host.clone(),
                });
            }
            if has_non_ascii_host(&parsed.host) {
                warnings.push(PhishingWarning::NonAsciiHomoglyph {
                    host: parsed.host.clone(),
                });
            }
        }
        if self.policy.warn_on_lookalike {
            for cred in &self.passwords {
                if let Ok(saved) = ParsedOrigin::parse(&cred.origin) {
                    if is_lookalike_host(&parsed.host, &saved.host)
                        && !warnings.iter().any(|w| {
                            matches!(
                                w,
                                PhishingWarning::ConfusableLookalike { similar_to, .. }
                                    if similar_to == &saved.host
                            )
                        })
                    {
                        warnings.push(PhishingWarning::ConfusableLookalike {
                            host: parsed.host.clone(),
                            similar_to: saved.host,
                        });
                    }
                }
            }
        }
        Ok(warnings)
    }

    /// Validates origin, secure context, same-origin frame, form action, and field visibility.
    fn validate_context(
        &mut self,
        top_level_origin: &str,
        field: &FormFieldDescriptor,
    ) -> Result<ParsedOrigin, AutofillError> {
        let top = ParsedOrigin::parse(top_level_origin)?;
        if self.policy.require_secure_context && !top.is_secure(self.policy.allow_localhost_http) {
            self.stats.blocked_insecure = self.stats.blocked_insecure.saturating_add(1);
            return Err(AutofillError::InsecureContext);
        }

        let frame = ParsedOrigin::parse(&field.frame_origin)?;
        if self.policy.require_secure_context && !frame.is_secure(self.policy.allow_localhost_http) {
            self.stats.blocked_insecure = self.stats.blocked_insecure.saturating_add(1);
            return Err(AutofillError::InsecureContext);
        }

        if self.policy.block_cross_origin_frames && frame != top {
            self.stats.blocked_cross_origin = self.stats.blocked_cross_origin.saturating_add(1);
            return Err(AutofillError::CrossOriginFrame {
                top_level: top.canonical(),
                frame: frame.canonical(),
            });
        }

        if self.policy.block_cross_origin_form_action {
            if let Some(ref action_raw) = field.form_action_origin {
                let action = ParsedOrigin::parse(action_raw)?;
                if action != top {
                    self.stats.blocked_cross_origin =
                        self.stats.blocked_cross_origin.saturating_add(1);
                    return Err(AutofillError::CrossOriginFormAction {
                        page_origin: top.canonical(),
                        action_origin: action.canonical(),
                    });
                }
            }
        }

        if self.policy.block_hidden_fields && field.is_hidden_or_inert() {
            self.stats.blocked_hidden_field = self.stats.blocked_hidden_field.saturating_add(1);
            return Err(AutofillError::HiddenOrInertField);
        }

        Ok(top)
    }

    /// Queries and ranks Passkey + Chastity password candidates for `field` on `top_level_origin`.
    ///
    /// Never fills silently; callers must still invoke [`Self::fill_password`],
    /// [`Self::fill_one_time_code`], or [`Self::fill_passkey`] with an explicit user gesture.
    pub fn query_candidates(
        &mut self,
        top_level_origin: &str,
        field: &FormFieldDescriptor,
    ) -> Result<CandidateQueryResult, AutofillError> {
        self.stats.queries_evaluated = self.stats.queries_evaluated.saturating_add(1);
        let top = self.validate_context(top_level_origin, field)?;
        let canonical = top.canonical();
        let warnings = self.inspect_phishing_warnings(&canonical)?;

        let mut candidates = Vec::new();
        let include_passkeys = self.policy.enable_conditional_ui
            && matches!(
                field.kind,
                FormFieldKind::PasskeyConditional | FormFieldKind::Username
            );
        let include_passwords = matches!(
            field.kind,
            FormFieldKind::Username | FormFieldKind::Password | FormFieldKind::PasskeyConditional
        );
        let include_otp = field.kind == FormFieldKind::OneTimeCode;

        if include_passkeys {
            for rp_candidate in candidate_rp_ids_for_host(&top.host) {
                if validate_rp_id(&canonical, Some(&rp_candidate)).is_ok() {
                    let exact = rp_candidate == top.host;
                    for rec in self.passkeys.discover_for_rp(&rp_candidate) {
                        let base = if self.policy.prefer_passkeys { 10_000 } else { 5_000 };
                        let exact_bonus = if exact { 1_000 } else { 0 };
                        let recency_bonus = recency_score(rec.last_used_ms);
                        candidates.push(AutofillCandidate {
                            kind: CandidateKind::Passkey {
                                credential_id: rec.credential_id.clone(),
                                rp_id: rec.rp_id.clone(),
                                user_name: rec.user_name.clone(),
                                user_display_name: rec.user_display_name.clone(),
                                exact_origin_match: exact,
                            },
                            score: base + exact_bonus + recency_bonus,
                            last_used_ms: rec.last_used_ms,
                        });
                    }
                }
            }
        }

        if include_passwords {
            for cred in &self.passwords {
                if cred.origin != canonical {
                    continue;
                }
                let base = if self.policy.prefer_passkeys { 5_000 } else { 8_000 };
                let pin_bonus = if cred.pinned { 1_500 } else { 0 };
                let freq_bonus = cred.use_count.min(500);
                let recency_bonus = recency_score(cred.last_used_ms);
                candidates.push(AutofillCandidate {
                    kind: CandidateKind::Password {
                        credential_id: cred.id.clone(),
                        origin: cred.origin.clone(),
                        username: cred.username.clone(),
                        display_name: cred.display_name.clone(),
                    },
                    score: base + pin_bonus + freq_bonus + recency_bonus,
                    last_used_ms: cred.last_used_ms,
                });
            }
        }

        if include_otp {
            for cred in &self.passwords {
                if cred.origin != canonical || cred.totp_code.is_none() {
                    continue;
                }
                let pin_bonus = if cred.pinned { 500 } else { 0 };
                let recency_bonus = recency_score(cred.last_used_ms);
                candidates.push(AutofillCandidate {
                    kind: CandidateKind::OneTimeCode {
                        credential_id: cred.id.clone(),
                        origin: cred.origin.clone(),
                        username: cred.username.clone(),
                    },
                    score: 7_000 + pin_bonus + recency_bonus,
                    last_used_ms: cred.last_used_ms,
                });
            }
        }

        // Deterministic sort: highest score -> most recently used -> stable tie-break by label.
        candidates.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.last_used_ms.cmp(&a.last_used_ms))
                .then_with(|| candidate_sort_key(&a.kind).cmp(candidate_sort_key(&b.kind)))
        });

        Ok(CandidateQueryResult {
            canonical_origin: canonical,
            warnings,
            candidates,
        })
    }

    /// Executes an autofill fill for a Chastity password/username credential after enforcing
    /// all security gates (same-origin, secure context, visible field, user gesture, phishing gate).
    pub fn fill_password(
        &mut self,
        req: &AutofillFillRequest,
        credential_id: &str,
    ) -> Result<AutofillFillOutcome, AutofillError> {
        if !matches!(
            req.field.kind,
            FormFieldKind::Username | FormFieldKind::Password | FormFieldKind::PasskeyConditional
        ) {
            return Err(AutofillError::FieldKindMismatch);
        }
        let canonical = self.enforce_fill_gates(req)?;
        let cred = self
            .passwords
            .iter_mut()
            .find(|c| c.id == credential_id && c.origin == canonical)
            .ok_or(AutofillError::CredentialNotFound)?;

        cred.last_used_ms = req.now_ms;
        cred.use_count = cred.use_count.saturating_add(1);

        let value = match req.field.kind {
            FormFieldKind::Password => cred.password.clone(),
            _ => cred.username.clone(),
        };
        let id = cred.id.clone();

        self.stats.fills_completed = self.stats.fills_completed.saturating_add(1);
        self.stats.password_fills = self.stats.password_fills.saturating_add(1);

        Ok(AutofillFillOutcome::FilledText {
            field_id: req.field.field_id.clone(),
            value,
            credential_id: id,
        })
    }

    /// Executes an autofill fill for a one-time verification code (`FormFieldKind::OneTimeCode`).
    pub fn fill_one_time_code(
        &mut self,
        req: &AutofillFillRequest,
        credential_id: &str,
    ) -> Result<AutofillFillOutcome, AutofillError> {
        if req.field.kind != FormFieldKind::OneTimeCode {
            return Err(AutofillError::FieldKindMismatch);
        }
        let canonical = self.enforce_fill_gates(req)?;
        let cred = self
            .passwords
            .iter_mut()
            .find(|c| c.id == credential_id && c.origin == canonical)
            .ok_or(AutofillError::CredentialNotFound)?;

        let code = cred
            .totp_code
            .clone()
            .ok_or(AutofillError::CredentialNotFound)?;
        cred.last_used_ms = req.now_ms;
        cred.use_count = cred.use_count.saturating_add(1);
        let id = cred.id.clone();

        self.stats.fills_completed = self.stats.fills_completed.saturating_add(1);
        self.stats.otp_fills = self.stats.otp_fills.saturating_add(1);

        Ok(AutofillFillOutcome::FilledText {
            field_id: req.field.field_id.clone(),
            value: code,
            credential_id: id,
        })
    }

    /// Executes a Conditional-UI Passkey selection after enforcing all security gates and
    /// user verification (`req.user_verified`).
    pub fn fill_passkey(
        &mut self,
        req: &AutofillFillRequest,
        rp_id: &str,
        credential_id: &[u8],
    ) -> Result<AutofillFillOutcome, AutofillError> {
        if !matches!(
            req.field.kind,
            FormFieldKind::PasskeyConditional | FormFieldKind::Username
        ) {
            return Err(AutofillError::FieldKindMismatch);
        }
        let canonical = self.enforce_fill_gates(req)?;
        if !req.user_verified {
            return Err(AutofillError::UserVerificationRequired);
        }
        let validated_rp =
            validate_rp_id(&canonical, Some(rp_id)).map_err(|_| AutofillError::RpIdMismatch)?;
        let rec = self
            .passkeys
            .get(&validated_rp, credential_id)
            .ok_or(AutofillError::CredentialNotFound)?;
        let user_name = rec.user_name.clone();
        let cred_id = rec.credential_id.clone();

        self.stats.fills_completed = self.stats.fills_completed.saturating_add(1);
        self.stats.passkey_fills = self.stats.passkey_fills.saturating_add(1);

        Ok(AutofillFillOutcome::PasskeySelected {
            field_id: req.field.field_id.clone(),
            credential_id: cred_id,
            rp_id: validated_rp,
            user_name,
        })
    }

    fn enforce_fill_gates(&mut self, req: &AutofillFillRequest) -> Result<String, AutofillError> {
        let top = self.validate_context(&req.top_level_origin, &req.field)?;
        if self.policy.require_user_gesture && !req.user_gesture {
            self.stats.blocked_no_gesture = self.stats.blocked_no_gesture.saturating_add(1);
            return Err(AutofillError::UserGestureRequired);
        }
        let canonical = top.canonical();
        let warnings = self.inspect_phishing_warnings(&canonical)?;
        if !warnings.is_empty() && !req.acknowledged_warning {
            self.stats.blocked_phishing_warning =
                self.stats.blocked_phishing_warning.saturating_add(1);
            return Err(AutofillError::PhishingWarningUnacknowledged(warnings));
        }
        Ok(canonical)
    }
}

/// Enumerates `host` and each parent suffix (`a.b.c` -> `a.b.c`, `b.c`) for RP ID discovery.
fn candidate_rp_ids_for_host(host: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = host;
    loop {
        if !current.is_empty() {
            out.push(current.to_string());
        }
        match current.find('.') {
            Some(idx) => current = &current[idx + 1..],
            None => break,
        }
    }
    out
}

/// Maps `last_used_ms` into a bounded `0..=1000` recency bonus.
const fn recency_score(last_used_ms: u64) -> u32 {
    if last_used_ms == 0 {
        return 0;
    }
    // Saturating bucketed score preserving monotonic order for typical epoch-ms timestamps.
    let scaled = last_used_ms / 1_000;
    if scaled > 1_000 {
        1_000
    } else {
        scaled as u32
    }
}

fn candidate_sort_key(kind: &CandidateKind) -> &str {
    match kind {
        CandidateKind::Passkey { user_name, .. } => user_name.as_str(),
        CandidateKind::Password { username, .. } => username.as_str(),
        CandidateKind::OneTimeCode { username, .. } => username.as_str(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webauthn::{
        AuthenticatorSelectionCriteria, CoseAlgorithm, PublicKeyCredentialCreationOptions,
        PublicKeyCredentialParameters, PublicKeyCredentialRpEntity, PublicKeyCredentialUserEntity,
        ResidentKeyRequirement, UserVerificationRequirement,
    };

    fn sample_cose_key() -> Vec<u8> {
        alloc::vec![0xA2, 0x01, 0x02, 0x03, 0x26]
    }

    fn register_sample_passkey(
        ctrl: &mut AutofillController,
        origin: &str,
        rp_id: &str,
        user_name: &str,
        cred_id: Vec<u8>,
        now_ms: u64,
    ) {
        let opts = PublicKeyCredentialCreationOptions {
            rp: PublicKeyCredentialRpEntity {
                id: Some(rp_id.into()),
                name: "Test RP".into(),
            },
            user: PublicKeyCredentialUserEntity {
                id: user_name.as_bytes().to_vec(),
                name: user_name.into(),
                display_name: user_name.into(),
            },
            challenge: alloc::vec![0x42; 32],
            pub_key_cred_params: alloc::vec![PublicKeyCredentialParameters {
                alg: CoseAlgorithm::Es256,
            }],
            timeout_ms: Some(30_000),
            exclude_credentials: Vec::new(),
            authenticator_selection: AuthenticatorSelectionCriteria {
                resident_key: ResidentKeyRequirement::Required,
                user_verification: UserVerificationRequirement::Preferred,
            },
        };
        ctrl.passkey_vault_mut()
            .register(origin, &opts, cred_id, sample_cose_key(), [0x11; 16], true, now_ms)
            .expect("register passkey");
    }

    fn sample_password(id: &str, origin: &str, user: &str, pass: &str, last_used_ms: u64) -> PasswordCredential {
        PasswordCredential {
            id: id.into(),
            origin: origin.into(),
            username: user.into(),
            password: pass.into(),
            display_name: user.into(),
            totp_code: Some("482910".into()),
            last_used_ms,
            use_count: 1,
            pinned: false,
        }
    }

    #[test]
    fn enforces_same_origin_and_https_secure_context() {
        let mut ctrl = AutofillController::new();
        ctrl.add_password(sample_password(
            "cred-1",
            "https://login.example.com:443",
            "alice@example.com",
            "s3cr3t!",
            500,
        ))
        .unwrap();

        // Plain HTTP non-localhost rejected.
        let http_field =
            FormFieldDescriptor::visible("pwd", FormFieldKind::Password, "http://login.example.com");
        assert_eq!(
            ctrl.query_candidates("http://login.example.com", &http_field),
            Err(AutofillError::InsecureContext)
        );
        assert_eq!(ctrl.stats().blocked_insecure, 1);

        // HTTPS default port 443 normalizes cleanly to match stored credential.
        let https_field =
            FormFieldDescriptor::visible("pwd", FormFieldKind::Password, "https://login.example.com");
        let res = ctrl
            .query_candidates("https://login.example.com", &https_field)
            .expect("same-origin https allowed");
        assert_eq!(res.candidates.len(), 1);

        // Different subdomain does NOT match exact-origin password credential.
        let other_sub =
            FormFieldDescriptor::visible("pwd", FormFieldKind::Password, "https://app.example.com");
        let res_sub = ctrl
            .query_candidates("https://app.example.com", &other_sub)
            .expect("query succeeds with empty list");
        assert!(res_sub.candidates.is_empty());

        // Localhost HTTP exception allowed by default.
        ctrl.add_password(sample_password(
            "cred-local",
            "http://localhost:8080",
            "dev",
            "localpass",
            100,
        ))
        .unwrap();
        let local_field =
            FormFieldDescriptor::visible("pwd", FormFieldKind::Password, "http://localhost:8080");
        let local_res = ctrl
            .query_candidates("http://localhost:8080", &local_field)
            .expect("localhost http allowed");
        assert_eq!(local_res.candidates.len(), 1);
    }

    #[test]
    fn rejects_hidden_fields_cross_origin_iframes_form_actions_and_missing_gesture() {
        let mut ctrl = AutofillController::new();
        ctrl.add_password(sample_password(
            "cred-1",
            "https://bank.example.com",
            "alice",
            "hunter2",
            1000,
        ))
        .unwrap();

        // 1. Hidden / opacity-zero / offscreen fields rejected.
        let mut hidden =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://bank.example.com");
        hidden.visible = false;
        assert_eq!(
            ctrl.query_candidates("https://bank.example.com", &hidden),
            Err(AutofillError::HiddenOrInertField)
        );

        let mut opacity_zero =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://bank.example.com");
        opacity_zero.opacity_zero = true;
        assert_eq!(
            ctrl.query_candidates("https://bank.example.com", &opacity_zero),
            Err(AutofillError::HiddenOrInertField)
        );

        // 2. Cross-origin iframe rejected.
        let xorigin_iframe = FormFieldDescriptor::visible(
            "pw",
            FormFieldKind::Password,
            "https://evil-widget.example.net",
        );
        assert!(matches!(
            ctrl.query_candidates("https://bank.example.com", &xorigin_iframe),
            Err(AutofillError::CrossOriginFrame { .. })
        ));

        // 3. Cross-origin form action rejected.
        let mut xorigin_action =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://bank.example.com");
        xorigin_action.form_action_origin = Some("https://phish.attacker.org".into());
        assert!(matches!(
            ctrl.query_candidates("https://bank.example.com", &xorigin_action),
            Err(AutofillError::CrossOriginFormAction { .. })
        ));

        // 4. Explicit user gesture required on fill (zero silent autofill).
        let valid_field =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://bank.example.com");
        let silent_req = AutofillFillRequest {
            top_level_origin: "https://bank.example.com".into(),
            field: valid_field.clone(),
            user_gesture: false,
            user_verified: false,
            acknowledged_warning: false,
            now_ms: 2000,
        };
        assert_eq!(
            ctrl.fill_password(&silent_req, "cred-1"),
            Err(AutofillError::UserGestureRequired)
        );
        assert_eq!(ctrl.stats().blocked_no_gesture, 1);

        // With explicit user gesture, fill succeeds.
        let gesture_req = AutofillFillRequest {
            user_gesture: true,
            ..silent_req
        };
        assert_eq!(
            ctrl.fill_password(&gesture_req, "cred-1"),
            Ok(AutofillFillOutcome::FilledText {
                field_id: "pw".into(),
                value: "hunter2".into(),
                credential_id: "cred-1".into(),
            })
        );
        assert_eq!(ctrl.stats().password_fills, 1);
    }

    #[test]
    fn punycode_and_lookalike_phishing_warning_gate() {
        let mut ctrl = AutofillController::new();
        ctrl.add_password(sample_password(
            "cred-paypal",
            "https://paypal.com",
            "alice@paypal.com",
            "pw1",
            1000,
        ))
        .unwrap();
        ctrl.add_password(sample_password(
            "cred-puny",
            "https://xn--pple-43d.com",
            "alice",
            "pw2",
            1000,
        ))
        .unwrap();
        ctrl.add_password(sample_password(
            "cred-lookalike",
            "https://paypa1.com",
            "alice",
            "pw3",
            1000,
        ))
        .unwrap();

        // Punycode label triggers warning and blocks unacknowledged fill.
        let puny_field = FormFieldDescriptor::visible(
            "u",
            FormFieldKind::Username,
            "https://xn--pple-43d.com",
        );
        let puny_req = AutofillFillRequest {
            top_level_origin: "https://xn--pple-43d.com".into(),
            field: puny_field,
            user_gesture: true,
            user_verified: false,
            acknowledged_warning: false,
            now_ms: 2000,
        };
        let err = ctrl.fill_password(&puny_req, "cred-puny").unwrap_err();
        assert!(matches!(err, AutofillError::PhishingWarningUnacknowledged(ref w) if w.iter().any(|x| matches!(x, PhishingWarning::PunycodeLabel { .. }))));

        // Confusable lookalike (`paypa1.com` vs `paypal.com`) triggers ConfusableLookalike warning.
        let lookalike_field =
            FormFieldDescriptor::visible("u", FormFieldKind::Username, "https://paypa1.com");
        let lookalike_req = AutofillFillRequest {
            top_level_origin: "https://paypa1.com".into(),
            field: lookalike_field,
            user_gesture: true,
            user_verified: false,
            acknowledged_warning: false,
            now_ms: 2000,
        };
        let err2 = ctrl.fill_password(&lookalike_req, "cred-lookalike").unwrap_err();
        assert!(matches!(
            err2,
            AutofillError::PhishingWarningUnacknowledged(ref w)
                if w.iter().any(|x| matches!(x, PhishingWarning::ConfusableLookalike { similar_to, .. } if similar_to == "paypal.com"))
        ));

        // Explicit user acknowledgement allows proceeding.
        let ack_req = AutofillFillRequest {
            acknowledged_warning: true,
            ..lookalike_req
        };
        assert!(ctrl.fill_password(&ack_req, "cred-lookalike").is_ok());
    }

    #[test]
    fn conditional_ui_ranks_passkeys_ahead_of_passwords_and_respects_new_password_and_otp() {
        let mut ctrl = AutofillController::new();
        ctrl.add_password(sample_password(
            "pw-old",
            "https://auth.example.com",
            "bob@example.com",
            "oldpass",
            10_000,
        ))
        .unwrap();
        let mut pinned_pw = sample_password(
            "pw-pinned",
            "https://auth.example.com",
            "alice@example.com",
            "newpass",
            5_000,
        );
        pinned_pw.pinned = true;
        ctrl.add_password(pinned_pw).unwrap();

        // Register two passkeys: one exact-origin (`auth.example.com`) and one parent RP (`example.com`).
        register_sample_passkey(
            &mut ctrl,
            "https://auth.example.com",
            "example.com",
            "parent-pk@example.com",
            alloc::vec![1, 2, 3],
            20_000,
        );
        register_sample_passkey(
            &mut ctrl,
            "https://auth.example.com",
            "auth.example.com",
            "exact-pk@example.com",
            alloc::vec![4, 5, 6],
            15_000,
        );

        let cond_field = FormFieldDescriptor::visible(
            "login-user",
            FormFieldKind::PasskeyConditional,
            "https://auth.example.com",
        );
        let res = ctrl
            .query_candidates("https://auth.example.com", &cond_field)
            .expect("query conditional UI");
        assert_eq!(res.candidates.len(), 4);
        // 1st: exact-origin passkey, 2nd: parent RP passkey, 3rd: pinned password, 4th: unpinned password.
        assert!(matches!(
            &res.candidates[0].kind,
            CandidateKind::Passkey { user_name, exact_origin_match: true, .. } if user_name == "exact-pk@example.com"
        ));
        assert!(matches!(
            &res.candidates[1].kind,
            CandidateKind::Passkey { user_name, exact_origin_match: false, .. } if user_name == "parent-pk@example.com"
        ));
        assert!(matches!(
            &res.candidates[2].kind,
            CandidateKind::Password { credential_id, .. } if credential_id == "pw-pinned"
        ));
        assert!(matches!(
            &res.candidates[3].kind,
            CandidateKind::Password { credential_id, .. } if credential_id == "pw-old"
        ));

        // NewPassword returns no existing credentials.
        let new_pw_field = FormFieldDescriptor::visible(
            "new-pw",
            FormFieldKind::NewPassword,
            "https://auth.example.com",
        );
        let new_res = ctrl
            .query_candidates("https://auth.example.com", &new_pw_field)
            .unwrap();
        assert!(new_res.candidates.is_empty());

        // OneTimeCode returns OTP candidates and fills code with gesture.
        let otp_field = FormFieldDescriptor::visible(
            "otp",
            FormFieldKind::OneTimeCode,
            "https://auth.example.com",
        );
        let otp_res = ctrl
            .query_candidates("https://auth.example.com", &otp_field)
            .unwrap();
        assert_eq!(otp_res.candidates.len(), 2);
        let otp_fill = ctrl
            .fill_one_time_code(
                &AutofillFillRequest {
                    top_level_origin: "https://auth.example.com".into(),
                    field: otp_field,
                    user_gesture: true,
                    user_verified: false,
                    acknowledged_warning: false,
                    now_ms: 30_000,
                },
                "pw-pinned",
            )
            .expect("otp fill");
        assert_eq!(
            otp_fill,
            AutofillFillOutcome::FilledText {
                field_id: "otp".into(),
                value: "482910".into(),
                credential_id: "pw-pinned".into(),
            }
        );

        // Passkey fill requires user verification.
        let pk_req_no_uv = AutofillFillRequest {
            top_level_origin: "https://auth.example.com".into(),
            field: cond_field,
            user_gesture: true,
            user_verified: false,
            acknowledged_warning: false,
            now_ms: 31_000,
        };
        assert_eq!(
            ctrl.fill_passkey(&pk_req_no_uv, "auth.example.com", &[4, 5, 6]),
            Err(AutofillError::UserVerificationRequired)
        );
        let pk_req_uv = AutofillFillRequest {
            user_verified: true,
            ..pk_req_no_uv
        };
        assert_eq!(
            ctrl.fill_passkey(&pk_req_uv, "auth.example.com", &[4, 5, 6]),
            Ok(AutofillFillOutcome::PasskeySelected {
                field_id: "login-user".into(),
                credential_id: alloc::vec![4, 5, 6],
                rp_id: "auth.example.com".into(),
                user_name: "exact-pk@example.com".into(),
            })
        );
    }
}
