// SPDX-License-Identifier: GPL-3.0-only
//! Mix-and-match AI model router, Markdown skill parser, and mid-edit redirect queue.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - [`AiModelRouter`]: routes each [`EditJob`] (`Transcribe`, `RoughCut`, `ColorLook`,
//!   `ShortsExtract`, `MotionGfx`, `Chapters`) to local (`Zebra`, `WhisperLocal`, `Ollama`)
//!   or remote (`Claude`, `Gemini`, `OpenAI`) [`ModelEndpoint`]s with fallback chains and
//!   offline/local-only enforcement.
//! - [`parse_markdown_skill`] & [`SkillRegistry`]: parses `.md` skill files with YAML
//!   frontmatter (`name`, `trigger`, `model`, optional `job`, `description`) and ordered
//!   prompt steps (e.g., `/dialogue-pass`, `/shorts-pack`).
//! - [`AiJobSession`] & [`RedirectDirective`]: mid-edit steering queue that interrupts or
//!   redirects a running AI job without discarding already completed non-destructive cuts.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::ai_index::{EditCut, EditCutList};

/// Distinct editorial AI jobs that can be routed to different models.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EditJob {
    Transcribe,
    RoughCut,
    ColorLook,
    ShortsExtract,
    MotionGfx,
    Chapters,
}

impl EditJob {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "transcribe" => Some(Self::Transcribe),
            "rough_cut" | "roughcut" | "rough-cut" => Some(Self::RoughCut),
            "color_look" | "colorlook" | "color-look" => Some(Self::ColorLook),
            "shorts_extract" | "shortsextract" | "shorts-extract" | "shorts" => {
                Some(Self::ShortsExtract)
            }
            "motion_gfx" | "motiongfx" | "motion-gfx" => Some(Self::MotionGfx),
            "chapters" => Some(Self::Chapters),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transcribe => "transcribe",
            Self::RoughCut => "rough_cut",
            Self::ColorLook => "color_look",
            Self::ShortsExtract => "shorts_extract",
            Self::MotionGfx => "motion_gfx",
            Self::Chapters => "chapters",
        }
    }
}

/// Local or remote AI model provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModelProvider {
    /// Local SexOS Zebra neural runtime.
    Zebra,
    /// Local Whisper speech-to-text engine.
    WhisperLocal,
    /// Remote Anthropic Claude API.
    Claude,
    /// Remote Google Gemini API.
    Gemini,
    /// Remote OpenAI API.
    OpenAI,
    /// Local/LAN Ollama inference server.
    Ollama,
}

impl ModelProvider {
    pub const fn is_local(self) -> bool {
        matches!(self, Self::Zebra | Self::WhisperLocal | Self::Ollama)
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "zebra" => Some(Self::Zebra),
            "whisper" | "whisper_local" | "whisper-local" | "whisperlocal" => {
                Some(Self::WhisperLocal)
            }
            "claude" | "anthropic" => Some(Self::Claude),
            "gemini" | "google" => Some(Self::Gemini),
            "openai" | "gpt" => Some(Self::OpenAI),
            "ollama" => Some(Self::Ollama),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zebra => "zebra",
            Self::WhisperLocal => "whisper_local",
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::OpenAI => "openai",
            Self::Ollama => "ollama",
        }
    }
}

/// Concrete model endpoint binding a provider + model identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelEndpoint {
    pub provider: ModelProvider,
    pub model_id: String,
    pub max_context_tokens: u32,
}

impl ModelEndpoint {
    pub fn new(provider: ModelProvider, model_id: &str, max_context_tokens: u32) -> Self {
        Self {
            provider,
            model_id: model_id.to_string(),
            max_context_tokens,
        }
    }

    pub const fn is_local(&self) -> bool {
        self.provider.is_local()
    }

    /// Parse a compact `"provider/model_id"` or `"provider:model_id"` spec.
    pub fn parse_spec(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        let (prov_str, model_str) = trimmed
            .split_once('/')
            .or_else(|| trimmed.split_once(':'))
            .unwrap_or((trimmed, "default"));
        let provider = ModelProvider::parse(prov_str)?;
        Some(Self::new(provider, model_str.trim(), 128_000))
    }
}

/// Route table entry for one [`EditJob`] with ordered fallback endpoints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRoute {
    pub primary: ModelEndpoint,
    pub fallbacks: Vec<ModelEndpoint>,
}

/// Mix-and-match AI model router mapping each [`EditJob`] to local or remote models.
#[derive(Clone, Debug)]
pub struct AiModelRouter {
    routes: BTreeMap<EditJob, JobRoute>,
    /// When `true`, only local providers (`Zebra`, `WhisperLocal`, `Ollama`) are eligible.
    pub local_only: bool,
}

impl Default for AiModelRouter {
    fn default() -> Self {
        Self::scarlet_default()
    }
}

impl AiModelRouter {
    /// Default Splicy × Scarlet hybrid profile: local Whisper + Zebra for fast low-latency
    /// media tasks, frontier remote models for editorial reasoning, with local fallbacks.
    pub fn scarlet_default() -> Self {
        let mut r = Self {
            routes: BTreeMap::new(),
            local_only: false,
        };
        r.set_route(
            EditJob::Transcribe,
            ModelEndpoint::new(ModelProvider::WhisperLocal, "whisper-large-v3-turbo", 32_000),
            alloc::vec![ModelEndpoint::new(
                ModelProvider::Zebra,
                "zebra-asr-v2",
                32_000
            )],
        );
        r.set_route(
            EditJob::RoughCut,
            ModelEndpoint::new(ModelProvider::Claude, "claude-sonnet-4-5", 200_000),
            alloc::vec![
                ModelEndpoint::new(ModelProvider::Gemini, "gemini-2.5-pro", 1_000_000),
                ModelEndpoint::new(ModelProvider::Zebra, "zebra-editor-7b", 64_000),
            ],
        );
        r.set_route(
            EditJob::ColorLook,
            ModelEndpoint::new(ModelProvider::Gemini, "gemini-2.5-flash", 256_000),
            alloc::vec![ModelEndpoint::new(
                ModelProvider::Zebra,
                "zebra-color-v1",
                16_000
            )],
        );
        r.set_route(
            EditJob::ShortsExtract,
            ModelEndpoint::new(ModelProvider::OpenAI, "gpt-4.1", 128_000),
            alloc::vec![ModelEndpoint::new(
                ModelProvider::Ollama,
                "qwen2.5:14b",
                64_000
            )],
        );
        r.set_route(
            EditJob::MotionGfx,
            ModelEndpoint::new(ModelProvider::Claude, "claude-sonnet-4-5", 200_000),
            alloc::vec![ModelEndpoint::new(
                ModelProvider::Zebra,
                "zebra-gfx-v1",
                32_000
            )],
        );
        r.set_route(
            EditJob::Chapters,
            ModelEndpoint::new(ModelProvider::Zebra, "zebra-chapters-3b", 64_000),
            alloc::vec![ModelEndpoint::new(
                ModelProvider::Ollama,
                "llama3.2:8b",
                32_000
            )],
        );
        r
    }

    pub fn set_route(
        &mut self,
        job: EditJob,
        primary: ModelEndpoint,
        fallbacks: Vec<ModelEndpoint>,
    ) {
        self.routes.insert(job, JobRoute { primary, fallbacks });
    }

    /// Resolve the best eligible endpoint for `job`, honoring `local_only`.
    pub fn resolve(&self, job: EditJob) -> Option<&ModelEndpoint> {
        let route = self.routes.get(&job)?;
        if !self.local_only || route.primary.is_local() {
            return Some(&route.primary);
        }
        route.fallbacks.iter().find(|ep| ep.is_local())
    }

    /// Resolve an endpoint for `job`, preferring an explicit skill `model` hint if valid
    /// and allowed under `local_only`.
    pub fn resolve_with_skill_hint(
        &self,
        job: EditJob,
        model_hint: Option<&str>,
    ) -> Option<ModelEndpoint> {
        if let Some(hint) = model_hint {
            if let Some(ep) = ModelEndpoint::parse_spec(hint) {
                if !self.local_only || ep.is_local() {
                    return Some(ep);
                }
            }
        }
        self.resolve(job).cloned()
    }
}

/// Errors produced when parsing a Markdown editorial skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillParseError {
    MissingFrontmatter,
    UnterminatedFrontmatter,
    MissingField(&'static str),
    EmptySteps,
}

/// Parsed Markdown editorial skill (frontmatter + ordered prompt steps).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownSkill {
    pub name: String,
    pub trigger: String,
    pub model: Option<String>,
    pub description: String,
    pub job: Option<EditJob>,
    pub steps: Vec<String>,
    pub raw_body: String,
}

fn strip_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn parse_step_line(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
        let step = rest.trim();
        return if step.is_empty() { None } else { Some(step) };
    }
    // Numbered list: "1. Do X" or "12) Do Y"
    let digit_end = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_end > 0 {
        let rest = &t[digit_end..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            let step = after.trim();
            return if step.is_empty() { None } else { Some(step) };
        }
    }
    None
}

/// Parse a Markdown skill document with `---` YAML frontmatter (`name`, `trigger`, `model`)
/// and prompt steps in the markdown body.
pub fn parse_markdown_skill(src: &str) -> Result<MarkdownSkill, SkillParseError> {
    let mut lines = src.lines();
    let first = lines.next().map(|l| l.trim()).unwrap_or("");
    if first != "---" {
        return Err(SkillParseError::MissingFrontmatter);
    }

    let mut name: Option<String> = None;
    let mut trigger: Option<String> = None;
    let mut model: Option<String> = None;
    let mut description = String::new();
    let mut job: Option<EditJob> = None;
    let mut closed = false;

    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = strip_quotes(v);
            match key.as_str() {
                "name" if !val.is_empty() => name = Some(val.to_string()),
                "trigger" if !val.is_empty() => trigger = Some(val.to_string()),
                "model" if !val.is_empty() => model = Some(val.to_string()),
                "description" => description = val.to_string(),
                "job" => job = EditJob::parse(val),
                _ => {}
            }
        }
    }

    if !closed {
        return Err(SkillParseError::UnterminatedFrontmatter);
    }

    let name = name.ok_or(SkillParseError::MissingField("name"))?;
    let trigger = trigger.ok_or(SkillParseError::MissingField("trigger"))?;

    let mut body_lines = Vec::new();
    let mut steps = Vec::new();
    for line in lines {
        body_lines.push(line);
        if let Some(step) = parse_step_line(line) {
            steps.push(step.to_string());
        }
    }
    let raw_body = body_lines.join("\n").trim().to_string();

    if steps.is_empty() {
        // Fallback: treat non-empty non-heading lines as steps.
        for line in raw_body.lines() {
            let t = line.trim();
            if !t.is_empty() && !t.starts_with('#') {
                steps.push(t.to_string());
            }
        }
    }
    if steps.is_empty() {
        return Err(SkillParseError::EmptySteps);
    }

    Ok(MarkdownSkill {
        name,
        trigger,
        model,
        description,
        job,
        steps,
        raw_body,
    })
}

/// Built-in `/dialogue-pass` Markdown skill.
pub const BUILTIN_DIALOGUE_PASS_MD: &str = "\
---
name: Dialogue Pass
trigger: /dialogue-pass
model: claude/claude-sonnet-4-5
job: rough_cut
description: Remove dead air, filler words, and abandoned retakes while preserving cadence.
---
1. Index word-timed speech segments and detect dead-air spans longer than 800ms.
2. Flag filler words (um, uh, like, you know) and false-start retakes for removal.
3. Emit non-destructive EditCutList deletions with 150ms breathing margins.
";

/// Built-in `/shorts-pack` Markdown skill.
pub const BUILTIN_SHORTS_PACK_MD: &str = "\
---
name: Shorts Pack
trigger: /shorts-pack
model: openai/gpt-4.1
job: shorts_extract
description: Extract top 15-60s viral highlights and generate 9:16 dynamic crops.
---
1. Score transcript hooks and audio energy peaks for 15-60s highlight windows.
2. Select top non-overlapping candidates and generate active-word captions.
3. Run critically-damped 9:16 subject reframing across each short.
";

/// Registry of loaded Markdown editorial skills keyed by trigger (e.g. `"/dialogue-pass"`).
#[derive(Clone, Debug, Default)]
pub struct SkillRegistry {
    skills: BTreeMap<String, MarkdownSkill>,
}

impl SkillRegistry {
    pub fn with_builtins() -> Self {
        let mut reg = Self::default();
        let _ = reg.register_markdown(BUILTIN_DIALOGUE_PASS_MD);
        let _ = reg.register_markdown(BUILTIN_SHORTS_PACK_MD);
        reg
    }

    pub fn register(&mut self, skill: MarkdownSkill) {
        self.skills.insert(skill.trigger.clone(), skill);
    }

    pub fn register_markdown(&mut self, src: &str) -> Result<&MarkdownSkill, SkillParseError> {
        let skill = parse_markdown_skill(src)?;
        let key = skill.trigger.clone();
        self.skills.insert(key.clone(), skill);
        Ok(&self.skills[&key])
    }

    pub fn get_by_trigger(&self, trigger: &str) -> Option<&MarkdownSkill> {
        self.skills.get(trigger.trim())
    }

    pub fn len(&self) -> usize {
        self.skills.len()
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }
}

/// Steering instruction queued while an AI editorial job is mid-execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedirectDirective {
    pub id: u64,
    pub instruction: String,
    pub issued_at_ms: u64,
    /// When `true` (default), completed non-destructive cuts are preserved across the redirect.
    pub keep_completed_cuts: bool,
    /// Optional provider override for subsequent steps.
    pub override_provider: Option<ModelProvider>,
}

/// Execution state of an active AI editorial session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobSessionStatus {
    Pending,
    Running,
    Redirected,
    Completed,
    Cancelled,
}

/// Stateful AI editorial job session supporting mid-edit redirects without losing cuts.
#[derive(Clone, Debug)]
pub struct AiJobSession {
    pub job: EditJob,
    pub active_endpoint: ModelEndpoint,
    pub steps: Vec<String>,
    pub completed_steps: usize,
    pub completed_cuts: EditCutList,
    pub redirect_queue: VecDeque<RedirectDirective>,
    pub applied_redirects: Vec<RedirectDirective>,
    pub status: JobSessionStatus,
}

impl AiJobSession {
    pub fn start(
        job: EditJob,
        endpoint: ModelEndpoint,
        steps: Vec<String>,
        media_id: u32,
        total_duration_ms: u64,
    ) -> Self {
        Self {
            job,
            active_endpoint: endpoint,
            steps,
            completed_steps: 0,
            completed_cuts: EditCutList::new(media_id, total_duration_ms),
            redirect_queue: VecDeque::new(),
            applied_redirects: Vec::new(),
            status: JobSessionStatus::Running,
        }
    }

    /// Commit non-destructive cuts emitted by the current completed step.
    pub fn commit_step_cuts(&mut self, cuts: &[EditCut]) {
        for c in cuts {
            self.completed_cuts.push(c.clone());
        }
        self.completed_cuts.normalize_and_merge();
        self.completed_steps = self.completed_steps.saturating_add(1);
        if self.completed_steps >= self.steps.len() && self.redirect_queue.is_empty() {
            self.status = JobSessionStatus::Completed;
        }
    }

    /// Queue a mid-edit steering directive while the AI job is running.
    pub fn enqueue_redirect(&mut self, directive: RedirectDirective) {
        self.redirect_queue.push_back(directive);
    }

    /// Apply the next queued redirect directive.
    ///
    /// Preserves all `completed_cuts` when `directive.keep_completed_cuts == true`,
    /// replaces remaining unexecuted steps with the steered instruction, and optionally
    /// switches `active_endpoint.provider` if `override_provider` is set.
    pub fn apply_next_redirect(&mut self) -> Option<RedirectDirective> {
        let dir = self.redirect_queue.pop_front()?;
        if !dir.keep_completed_cuts {
            self.completed_cuts.cuts.clear();
        }
        if let Some(provider) = dir.override_provider {
            self.active_endpoint.provider = provider;
        }
        // Keep completed steps in history, replace unexecuted tail with the new directive.
        self.steps.truncate(self.completed_steps);
        self.steps.push(dir.instruction.clone());
        self.status = JobSessionStatus::Redirected;
        self.applied_redirects.push(dir.clone());
        Some(dir)
    }

    /// Next step prompt waiting to execute, if any.
    pub fn next_step(&self) -> Option<&str> {
        self.steps.get(self.completed_steps).map(|s| s.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_index::CutReason;
    use alloc::vec;

    #[test]
    fn model_router_mixes_local_and_remote_and_enforces_local_only_fallback() {
        let mut router = AiModelRouter::scarlet_default();
        assert_eq!(
            router.resolve(EditJob::Transcribe).unwrap().provider,
            ModelProvider::WhisperLocal
        );
        assert_eq!(
            router.resolve(EditJob::RoughCut).unwrap().provider,
            ModelProvider::Claude
        );
        assert_eq!(
            router.resolve(EditJob::ColorLook).unwrap().provider,
            ModelProvider::Gemini
        );
        assert_eq!(
            router.resolve(EditJob::ShortsExtract).unwrap().provider,
            ModelProvider::OpenAI
        );

        // Switch to offline/local-only mode: RoughCut falls back to Zebra, ShortsExtract to Ollama.
        router.local_only = true;
        assert_eq!(
            router.resolve(EditJob::RoughCut).unwrap().provider,
            ModelProvider::Zebra
        );
        assert_eq!(
            router.resolve(EditJob::ShortsExtract).unwrap().provider,
            ModelProvider::Ollama
        );
        // Skill hint pointing to remote Claude is ignored under local_only.
        let ep = router
            .resolve_with_skill_hint(EditJob::RoughCut, Some("claude/claude-sonnet-4-5"))
            .unwrap();
        assert_eq!(ep.provider, ModelProvider::Zebra);
    }

    #[test]
    fn markdown_skill_parser_reads_frontmatter_and_prompt_steps() {
        let reg = SkillRegistry::with_builtins();
        assert_eq!(reg.len(), 2);

        let dp = reg.get_by_trigger("/dialogue-pass").unwrap();
        assert_eq!(dp.name, "Dialogue Pass");
        assert_eq!(dp.model.as_deref(), Some("claude/claude-sonnet-4-5"));
        assert_eq!(dp.job, Some(EditJob::RoughCut));
        assert_eq!(dp.steps.len(), 3);

        let sp = reg.get_by_trigger("/shorts-pack").unwrap();
        assert_eq!(sp.name, "Shorts Pack");
        assert_eq!(sp.job, Some(EditJob::ShortsExtract));
        assert_eq!(sp.steps.len(), 3);

        assert_eq!(
            parse_markdown_skill("no frontmatter here"),
            Err(SkillParseError::MissingFrontmatter)
        );
        assert_eq!(
            parse_markdown_skill("---\nname: Incomplete\n---\n"),
            Err(SkillParseError::MissingField("trigger"))
        );
    }

    #[test]
    fn mid_edit_redirect_queue_steers_job_without_losing_completed_cuts() {
        let router = AiModelRouter::scarlet_default();
        let ep = router.resolve(EditJob::RoughCut).unwrap().clone();
        let mut session = AiJobSession::start(
            EditJob::RoughCut,
            ep,
            vec![
                "Cut dead air".to_string(),
                "Cut all filler words".to_string(),
                "Tighten outro".to_string(),
            ],
            1,
            60_000,
        );

        // Step 1 completes and commits a non-destructive cut.
        session.commit_step_cuts(&[EditCut {
            start_ms: 1_000,
            end_ms: 2_400,
            reason: CutReason::DeadAir,
            label: "Dead air".to_string(),
            confidence: 0.95,
        }]);
        assert_eq!(session.completed_cuts.cuts.len(), 1);
        assert_eq!(session.completed_steps, 1);

        // Editor steers mid-job: keep completed dead-air cut, pivot to keeping "like" intact, switch to Zebra.
        session.enqueue_redirect(RedirectDirective {
            id: 42,
            instruction: "Keep natural 'like' pauses and only cut retakes".to_string(),
            issued_at_ms: 12_345,
            keep_completed_cuts: true,
            override_provider: Some(ModelProvider::Zebra),
        });

        let applied = session.apply_next_redirect().unwrap();
        assert_eq!(applied.id, 42);
        assert_eq!(session.status, JobSessionStatus::Redirected);
        assert_eq!(session.active_endpoint.provider, ModelProvider::Zebra);
        // Completed cut is preserved!
        assert_eq!(session.completed_cuts.cuts.len(), 1);
        assert_eq!(session.completed_cuts.cuts[0].start_ms, 1_000);
        // Next step is the redirected instruction.
        assert_eq!(
            session.next_step(),
            Some("Keep natural 'like' pauses and only cut retakes")
        );
    }
}
