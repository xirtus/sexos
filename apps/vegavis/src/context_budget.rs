// SPDX-License-Identifier: GPL-3.0-only
//! Token-aware context budget manager for Vegavis multi-turn agent sessions.
//!
//! Keeps prompt payloads within a strict token ceiling (`used_tokens <= max_tokens`):
//! - Deterministic `O(n)` fast token estimator (UTF-8 safe, zero external crates)
//! - Pinned system prompt and pinned skill instruction protection
//! - Recent-turns protection window
//! - Salience-scored compaction: preserves tool errors, user goals, and pinned skill
//!   instructions while summarizing and pruning stale low-salience turns first

#![allow(dead_code)]

/// Fixed framing overhead (role header + separators) charged to every conversation turn.
pub const MESSAGE_OVERHEAD_TOKENS: usize = 4;

/// Semantic role of a turn managed by [`ContextBudgetManager`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextRole {
    /// Core system instructions (pinned by default).
    System,
    /// Active Markdown skill instructions (pinned by default).
    Skill,
    /// User prompt or goal statement.
    User,
    /// Assistant prose or reasoning reply.
    Assistant,
    /// Standard tool output payload.
    ToolOutput,
    /// Tool failure or diagnostic error (high salience for recovery).
    ToolError,
    /// Synthesized digest produced from compacted turns.
    Summary,
}

impl ContextRole {
    fn base_salience(self) -> u32 {
        match self {
            Self::System => 1_000,
            Self::Skill => 900,
            Self::ToolError => 720,
            Self::User => 500,
            Self::Summary => 380,
            Self::Assistant => 300,
            Self::ToolOutput => 200,
        }
    }

    fn default_pinned(self) -> bool {
        matches!(self, Self::System | Self::Skill)
    }
}

/// Deterministic, fast `O(n)` BPE-approximating token estimator.
///
/// - Empty text returns `0`.
/// - ASCII alphanumeric words contribute `ceil(len / 4)` tokens.
/// - Non-whitespace ASCII punctuation/symbols contribute `ceil(run_len / 2)` tokens.
/// - Non-ASCII scalar values (CJK, emoji, accented scripts) contribute `1` token each.
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }

    let mut tokens = 0usize;
    let mut word_len = 0usize;
    let mut punct_len = 0usize;

    let flush_word = |len: &mut usize, acc: &mut usize| {
        if *len > 0 {
            *acc += (*len).div_ceil(4);
            *len = 0;
        }
    };
    let flush_punct = |len: &mut usize, acc: &mut usize| {
        if *len > 0 {
            *acc += (*len).div_ceil(2);
            *len = 0;
        }
    };

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            flush_punct(&mut punct_len, &mut tokens);
            word_len += 1;
        } else if ch.is_ascii_whitespace() {
            flush_word(&mut word_len, &mut tokens);
            flush_punct(&mut punct_len, &mut tokens);
        } else if ch.is_ascii() {
            flush_word(&mut word_len, &mut tokens);
            punct_len += 1;
        } else {
            flush_word(&mut word_len, &mut tokens);
            flush_punct(&mut punct_len, &mut tokens);
            tokens += 1;
        }
    }

    flush_word(&mut word_len, &mut tokens);
    flush_punct(&mut punct_len, &mut tokens);

    // Non-empty whitespace-only text still occupies at least 1 token.
    tokens.max(1)
}

/// Estimates total prompt tokens for a single turn including framing overhead.
pub fn estimate_turn_tokens(content: &str) -> usize {
    MESSAGE_OVERHEAD_TOKENS + estimate_tokens(content)
}

/// One conversation turn tracked inside [`ContextBudgetManager`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextTurn {
    pub id: u64,
    pub role: ContextRole,
    pub content: String,
    pub pinned: bool,
    pub is_goal: bool,
    pub tokens: usize,
    pub compacted: bool,
}

impl ContextTurn {
    pub fn new(id: u64, role: ContextRole, content: impl Into<String>) -> Self {
        let content = content.into();
        let tokens = estimate_turn_tokens(&content);
        Self {
            id,
            role,
            content,
            pinned: role.default_pinned(),
            is_goal: false,
            tokens,
            compacted: false,
        }
    }

    pub fn with_pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    pub fn with_goal(mut self, is_goal: bool) -> Self {
        self.is_goal = is_goal;
        self
    }

    fn set_content(&mut self, new_content: String) {
        self.tokens = estimate_turn_tokens(&new_content);
        self.content = new_content;
    }
}

/// Configuration for [`ContextBudgetManager`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBudgetConfig {
    /// Hard maximum token budget (`used_tokens() <= max_tokens` after compaction).
    pub max_tokens: usize,
    /// Tokens reserved for the model's next completion (subtracted from prompt allowance).
    pub reserve_output_tokens: usize,
    /// Number of most recent non-pinned turns protected from eviction when possible.
    pub protect_recent_turns: usize,
    /// Maximum Unicode scalar characters kept in a compacted turn summary.
    pub summary_max_chars: usize,
}

impl ContextBudgetConfig {
    pub const fn new(max_tokens: usize) -> Self {
        Self {
            max_tokens,
            reserve_output_tokens: 0,
            protect_recent_turns: 4,
            summary_max_chars: 72,
        }
    }

    pub const fn with_reserve_output(mut self, reserve_output_tokens: usize) -> Self {
        self.reserve_output_tokens = reserve_output_tokens;
        self
    }

    pub const fn with_protect_recent(mut self, protect_recent_turns: usize) -> Self {
        self.protect_recent_turns = protect_recent_turns;
        self
    }

    pub const fn with_summary_max_chars(mut self, summary_max_chars: usize) -> Self {
        self.summary_max_chars = summary_max_chars;
        self
    }

    /// Effective token ceiling for stored context turns (`<= max_tokens`).
    pub const fn effective_max_tokens(&self) -> usize {
        self.max_tokens.saturating_sub(self.reserve_output_tokens)
    }
}

impl Default for ContextBudgetConfig {
    fn default() -> Self {
        Self::new(8_192)
            .with_reserve_output(1_024)
            .with_protect_recent(4)
            .with_summary_max_chars(80)
    }
}

/// Telemetry returned by [`ContextBudgetManager::compact`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompactionReport {
    pub before_tokens: usize,
    pub after_tokens: usize,
    pub summarized_ids: Vec<u64>,
    pub pruned_ids: Vec<u64>,
    pub truncated_ids: Vec<u64>,
}

/// Token-aware context window manager enforcing `used_tokens <= max_tokens`.
#[derive(Clone, Debug)]
pub struct ContextBudgetManager {
    config: ContextBudgetConfig,
    turns: Vec<ContextTurn>,
    next_id: u64,
}

impl ContextBudgetManager {
    pub fn new(config: ContextBudgetConfig) -> Self {
        Self {
            config,
            turns: Vec::new(),
            next_id: 1,
        }
    }

    pub fn config(&self) -> ContextBudgetConfig {
        self.config
    }

    pub fn turns(&self) -> &[ContextTurn] {
        &self.turns
    }

    /// Total estimated tokens across all currently retained turns.
    pub fn used_tokens(&self) -> usize {
        self.turns.iter().map(|t| t.tokens).sum()
    }

    /// Remaining prompt token allowance before compaction is required.
    pub fn remaining_tokens(&self) -> usize {
        self.config
            .effective_max_tokens()
            .saturating_sub(self.used_tokens())
    }

    /// Appends a turn without compacting yet; returns its assigned turn ID.
    pub fn push(&mut self, role: ContextRole, content: impl Into<String>) -> u64 {
        let id = self.alloc_id();
        self.turns.push(ContextTurn::new(id, role, content));
        id
    }

    /// Appends a pre-configured turn without compacting yet.
    pub fn push_turn(&mut self, mut turn: ContextTurn) -> u64 {
        if turn.id == 0 {
            turn.id = self.alloc_id();
        } else if turn.id >= self.next_id {
            self.next_id = turn.id + 1;
        }
        turn.tokens = estimate_turn_tokens(&turn.content);
        let id = turn.id;
        self.turns.push(turn);
        id
    }

    /// Appends a user goal turn (elevated salience so it survives routine pruning).
    pub fn push_goal(&mut self, content: impl Into<String>) -> u64 {
        let id = self.alloc_id();
        self.turns
            .push(ContextTurn::new(id, ContextRole::User, content).with_goal(true));
        id
    }

    /// Appends a turn and immediately compacts to uphold `used_tokens <= effective_max_tokens`.
    pub fn push_and_compact(
        &mut self,
        role: ContextRole,
        content: impl Into<String>,
    ) -> (u64, CompactionReport) {
        let id = self.push(role, content);
        let report = self.compact();
        (id, report)
    }

    /// Computes the salience score for the turn at `index`. Higher scores are kept longer.
    pub fn salience_score(&self, index: usize) -> u32 {
        let Some(turn) = self.turns.get(index) else {
            return 0;
        };
        let mut score = turn.role.base_salience();
        if turn.pinned {
            score += 1_000;
        }
        if turn.is_goal {
            score += 260;
        }
        if self.is_in_recent_window(index) {
            score += 600;
        }
        let total = self.turns.len().max(1);
        let recency = ((index + 1) * 100 / total) as u32;
        score + recency
    }

    /// Compacts, summarizes, and prunes turns until `used_tokens() <= effective_max_tokens()`.
    pub fn compact(&mut self) -> CompactionReport {
        let limit = self.config.effective_max_tokens();
        let before_tokens = self.used_tokens();
        let mut report = CompactionReport {
            before_tokens,
            after_tokens: before_tokens,
            summarized_ids: Vec::new(),
            pruned_ids: Vec::new(),
            truncated_ids: Vec::new(),
        };

        if before_tokens <= limit {
            return report;
        }

        // Pass 1: Summarize stale, unpinned, non-protected turns (lowest salience first).
        while self.used_tokens() > limit {
            let candidate = self.lowest_salience_index(|idx, turn, recent| {
                !turn.pinned
                    && !recent
                    && !turn.compacted
                    && self.summary_would_shrink(turn)
                    && idx < self.turns.len()
            });
            let Some(idx) = candidate else {
                break;
            };
            let id = self.turns[idx].id;
            let digest = summarize_text(&self.turns[idx].content, self.config.summary_max_chars);
            self.turns[idx].set_content(digest);
            self.turns[idx].compacted = true;
            report.summarized_ids.push(id);
        }

        // Pass 2: Prune stale, unpinned, non-protected turns (lowest salience first).
        while self.used_tokens() > limit {
            let candidate = self.lowest_salience_index(|_, turn, recent| !turn.pinned && !recent);
            let Some(idx) = candidate else {
                break;
            };
            let removed = self.turns.remove(idx);
            report.pruned_ids.push(removed.id);
        }

        // Pass 3: If still over budget, summarize then prune unpinned recent turns (lowest salience, oldest first).
        while self.used_tokens() > limit {
            if let Some(idx) = self.lowest_salience_index(|_, turn, _| {
                !turn.pinned && !turn.compacted && self.summary_would_shrink(turn)
            }) {
                let id = self.turns[idx].id;
                let digest =
                    summarize_text(&self.turns[idx].content, self.config.summary_max_chars);
                self.turns[idx].set_content(digest);
                self.turns[idx].compacted = true;
                report.summarized_ids.push(id);
                continue;
            }
            let candidate = self.lowest_salience_index(|_, turn, _| !turn.pinned);
            let Some(idx) = candidate else {
                break;
            };
            let removed = self.turns.remove(idx);
            report.pruned_ids.push(removed.id);
        }

        // Pass 4: Hard budget invariant enforcement when even pinned turns exceed `limit`.
        while self.used_tokens() > limit {
            if self.turns.is_empty() {
                break;
            }
            if limit < MESSAGE_OVERHEAD_TOKENS {
                // No single turn can fit within `limit`.
                while let Some(removed) = self.turns.pop() {
                    report.pruned_ids.push(removed.id);
                }
                break;
            }

            let excess = self.used_tokens() - limit;
            // Prefer trimming the largest non-System pinned turn first, then System.
            let target_idx = self
                .turns
                .iter()
                .enumerate()
                .filter(|(_, t)| !t.content.is_empty())
                .max_by_key(|(idx, t)| {
                    let non_sys = u8::from(t.role != ContextRole::System);
                    (non_sys, t.tokens, *idx)
                })
                .map(|(idx, _)| idx);

            if let Some(idx) = target_idx {
                let current_content_tokens =
                    self.turns[idx].tokens.saturating_sub(MESSAGE_OVERHEAD_TOKENS);
                let target_content_tokens = current_content_tokens.saturating_sub(excess);
                let truncated = truncate_to_token_limit(&self.turns[idx].content, target_content_tokens);
                if estimate_turn_tokens(&truncated) < self.turns[idx].tokens {
                    let id = self.turns[idx].id;
                    self.turns[idx].set_content(truncated);
                    self.turns[idx].compacted = true;
                    report.truncated_ids.push(id);
                    continue;
                }
            }

            // If all remaining turns already have empty content, drop the lowest-salience turn.
            if let Some(idx) = self.lowest_salience_index(|_, _, _| true) {
                let removed = self.turns.remove(idx);
                report.pruned_ids.push(removed.id);
            } else {
                break;
            }
        }

        report.after_tokens = self.used_tokens();
        debug_assert!(report.after_tokens <= limit);
        debug_assert!(report.after_tokens <= self.config.max_tokens);
        report
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Returns `true` if `index` belongs to the last `protect_recent_turns` unpinned turns.
    fn is_in_recent_window(&self, index: usize) -> bool {
        if self.config.protect_recent_turns == 0 {
            return false;
        }
        let Some(turn) = self.turns.get(index) else {
            return false;
        };
        if turn.pinned {
            return false;
        }
        let mut unpinned_after = 0usize;
        for later in &self.turns[index + 1..] {
            if !later.pinned {
                unpinned_after += 1;
            }
        }
        unpinned_after < self.config.protect_recent_turns
    }

    fn summary_would_shrink(&self, turn: &ContextTurn) -> bool {
        let digest = summarize_text(&turn.content, self.config.summary_max_chars);
        estimate_turn_tokens(&digest) < turn.tokens
    }

    fn lowest_salience_index<F>(&self, mut predicate: F) -> Option<usize>
    where
        F: FnMut(usize, &ContextTurn, bool) -> bool,
    {
        let mut best: Option<(u32, usize)> = None;
        for (idx, turn) in self.turns.iter().enumerate() {
            let recent = self.is_in_recent_window(idx);
            if !predicate(idx, turn, recent) {
                continue;
            }
            let score = self.salience_score(idx);
            match best {
                None => best = Some((score, idx)),
                Some((best_score, best_idx)) => {
                    // Prefer strictly lower salience; break ties by evicting older turns first.
                    if score < best_score || (score == best_score && idx < best_idx) {
                        best = Some((score, idx));
                    }
                }
            }
        }
        best.map(|(_, idx)| idx)
    }
}

fn summarize_text(text: &str, max_chars: usize) -> String {
    let single_line: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut snippet = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for ch in single_line.chars() {
        if count >= max_chars {
            truncated = true;
            break;
        }
        snippet.push(ch);
        count += 1;
    }
    if truncated {
        format!("[pruned summary] {snippet}...")
    } else {
        format!("[pruned summary] {snippet}")
    }
}

/// Truncates `text` along valid UTF-8 boundaries so `estimate_tokens(result) <= max_tokens`.
fn truncate_to_token_limit(text: &str, max_tokens: usize) -> String {
    if max_tokens == 0 || text.is_empty() {
        return String::new();
    }
    if estimate_tokens(text) <= max_tokens {
        return text.to_string();
    }
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut lo = 0usize;
    let mut hi = boundaries.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        let candidate = &text[..boundaries[mid]];
        if estimate_tokens(candidate) <= max_tokens {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    text[..boundaries[lo]].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_estimator_is_deterministic_and_monotonic() {
        assert_eq!(estimate_tokens(""), 0);
        let short = estimate_tokens("graft package");
        let longer = estimate_tokens("graft package and verify checksum with Collar");
        assert!(short > 0);
        assert!(longer > short);
        assert_eq!(
            estimate_tokens("fn plan() -> Result<(), PlanError>"),
            estimate_tokens("fn plan() -> Result<(), PlanError>")
        );
        // Non-ASCII characters are handled safely without panicking.
        assert!(estimate_tokens("日本語テスト") >= 6);
    }

    #[test]
    fn preserves_pinned_system_skill_goal_tool_errors_and_recent_turns() {
        let cfg = ContextBudgetConfig::new(220)
            .with_protect_recent(2)
            .with_summary_max_chars(32);
        let mut mgr = ContextBudgetManager::new(cfg);

        let sys_id = mgr.push(ContextRole::System, "You are Vegavis on SexOS.");
        let skill_id = mgr.push(
            ContextRole::Skill,
            "Skill /review-diff: inspect diff, check Collar grants, report issues.",
        );
        let goal_id = mgr.push_goal("Goal: fix the allocator deadlock without breaking boot.");

        // Stale low-salience turns (verbose tool output + assistant chatter).
        let stale_tool_1 = mgr.push(
            ContextRole::ToolOutput,
            "directory listing ".repeat(45),
        );
        let stale_asst_1 = mgr.push(
            ContextRole::Assistant,
            "Verbose intermediate notes about unrelated files ".repeat(25),
        );
        let err_id = mgr.push(
            ContextRole::ToolError,
            "error[E0308]: mismatched types in arena_alloc.rs:88",
        );
        let stale_tool_2 = mgr.push(
            ContextRole::ToolOutput,
            "build log line ok ".repeat(45),
        );

        // Recent protected turns.
        let recent_user = mgr.push(ContextRole::User, "Apply the fix and rerun tests.");
        let recent_asst = mgr.push(ContextRole::Assistant, "Running targeted unit tests now.");

        assert!(mgr.used_tokens() > cfg.max_tokens);
        let report = mgr.compact();

        assert!(mgr.used_tokens() <= cfg.max_tokens);
        assert_eq!(report.after_tokens, mgr.used_tokens());
        assert!(!report.summarized_ids.is_empty() || !report.pruned_ids.is_empty());

        let retained_ids: Vec<u64> = mgr.turns().iter().map(|t| t.id).collect();
        // High-salience and protected items must survive.
        assert!(retained_ids.contains(&sys_id));
        assert!(retained_ids.contains(&skill_id));
        assert!(retained_ids.contains(&goal_id));
        assert!(retained_ids.contains(&err_id));
        assert!(retained_ids.contains(&recent_user));
        assert!(retained_ids.contains(&recent_asst));

        // Low-salience stale chatter/outputs were pruned or compacted.
        let stale_pruned_or_compacted = [stale_tool_1, stale_asst_1, stale_tool_2]
            .iter()
            .all(|id| {
                !retained_ids.contains(id)
                    || mgr.turns().iter().any(|t| t.id == *id && t.compacted)
            });
        assert!(stale_pruned_or_compacted);
    }

    #[test]
    fn hard_budget_invariant_holds_under_extreme_pressure() {
        // Reserve 20 tokens out of 80 -> effective max = 60.
        let cfg = ContextBudgetConfig::new(80)
            .with_reserve_output(20)
            .with_protect_recent(3)
            .with_summary_max_chars(24);
        let mut mgr = ContextBudgetManager::new(cfg);

        // Oversized pinned system prompt + pinned skill + many turns.
        mgr.push(ContextRole::System, "system instruction ".repeat(60));
        mgr.push(ContextRole::Skill, "pinned skill rule ".repeat(40));
        for i in 0..12 {
            let (_, report) = mgr.push_and_compact(
                ContextRole::ToolOutput,
                format!("turn {i} payload {}", "data ".repeat(30)),
            );
            assert!(mgr.used_tokens() <= cfg.effective_max_tokens());
            assert!(mgr.used_tokens() <= cfg.max_tokens);
            assert_eq!(report.after_tokens, mgr.used_tokens());
        }

        // Even with a tiny 0-token budget, invariant holds without panic.
        let mut zero_mgr = ContextBudgetManager::new(ContextBudgetConfig::new(0));
        zero_mgr.push_and_compact(ContextRole::System, "cannot fit");
        assert_eq!(zero_mgr.used_tokens(), 0);
        assert!(zero_mgr.turns().is_empty());
    }

    #[test]
    fn compaction_preserves_chronological_order_and_summarizes_before_pruning() {
        let cfg = ContextBudgetConfig::new(110)
            .with_protect_recent(1)
            .with_summary_max_chars(20);
        let mut mgr = ContextBudgetManager::new(cfg);

        let sys_id = mgr.push(ContextRole::System, "Vegavis assistant.");
        let old_tool = mgr.push(
            ContextRole::ToolOutput,
            "long verbose listing output ".repeat(20),
        );
        let recent_user = mgr.push(ContextRole::User, "Summarize what changed.");

        let report = mgr.compact();
        assert!(mgr.used_tokens() <= cfg.max_tokens);
        assert!(report.summarized_ids.contains(&old_tool));

        // Chronological ID ordering is strictly preserved.
        let ids: Vec<u64> = mgr.turns().iter().map(|t| t.id).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        assert!(ids.contains(&sys_id));
        assert!(ids.contains(&recent_user));
    }
}
