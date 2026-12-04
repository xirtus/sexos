// SPDX-License-Identifier: GPL-3.0-only
//! OS-wide Markdown AI Skills and Mix-and-Match Model Router for Vegavis.
//!
//! Brings Scarlet's portable `.md` skill pattern into Vegavis:
//! - YAML-like frontmatter (`name`, `trigger`, `model`, `rights`, `description`)
//! - Ordered prompt and tool steps parsed from the Markdown body
//! - Built-in starter skills (`/explain-error`, `/clean-downloads`, `/daily-brief`, `/review-diff`)
//! - [`ModelRouter`] choosing local `Zebra` vs remote models (`Claude`, `Gemini`, `OpenAi`)
//!   with explicit **Collar** capability-rights gating.

use std::collections::BTreeSet;
use std::path::Path;

use vegavis_core::provider::Kind;

use crate::store::{Provider, DEFAULT_ENDPOINT};

/// Target model family requested by a Markdown skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelTarget {
    /// Local Zebra inference server (requires no network right).
    Local,
    /// Anthropic Claude via configured remote provider.
    Claude,
    /// Google Gemini via configured remote provider.
    Gemini,
    /// OpenAI via configured remote provider.
    OpenAi,
    /// Let the router pick the best available model under current Collar grants.
    Auto,
}

impl ModelTarget {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local" | "zebra" | "offline" => Self::Local,
            "claude" | "anthropic" => Self::Claude,
            "gemini" | "google" => Self::Gemini,
            "openai" | "gpt" => Self::OpenAi,
            _ => Self::Auto,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::OpenAi => "openai",
            Self::Auto => "auto",
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Claude | Self::Gemini | Self::OpenAi)
    }
}

/// Collar capability right required by a skill or model route.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CollarRight {
    Files,
    Network,
    Shell,
    Clipboard,
    Notifications,
    Custom(String),
}

impl CollarRight {
    pub fn parse(raw: &str) -> Option<Self> {
        let norm = raw.trim().trim_matches(|c| c == '"' || c == '\'' || c == '[' || c == ']').to_ascii_lowercase();
        if norm.is_empty() {
            return None;
        }
        Some(match norm.as_str() {
            "files" | "fs" | "filesystem" => Self::Files,
            "network" | "net" | "web" => Self::Network,
            "shell" | "spindle" | "qlue" => Self::Shell,
            "clipboard" => Self::Clipboard,
            "notifications" | "bell" => Self::Notifications,
            other => Self::Custom(other.to_string()),
        })
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Files => "files",
            Self::Network => "network",
            Self::Shell => "shell",
            Self::Clipboard => "clipboard",
            Self::Notifications => "notifications",
            Self::Custom(s) => s.as_str(),
        }
    }
}

/// Active Collar capability grants held by the current Vegavis session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollarGrant {
    rights: BTreeSet<CollarRight>,
}

impl CollarGrant {
    pub fn empty() -> Self {
        Self { rights: BTreeSet::new() }
    }

    /// Local-only default grants: filesystem + shell, no outbound network.
    pub fn local_default() -> Self {
        Self::from_rights([CollarRight::Files, CollarRight::Shell])
    }

    /// Standard grants including outbound network for remote model providers.
    pub fn with_network() -> Self {
        Self::from_rights([CollarRight::Files, CollarRight::Shell, CollarRight::Network])
    }

    pub fn from_rights<I: IntoIterator<Item = CollarRight>>(iter: I) -> Self {
        Self { rights: iter.into_iter().collect() }
    }

    pub fn grant(&mut self, right: CollarRight) {
        self.rights.insert(right);
    }

    pub fn revoke(&mut self, right: &CollarRight) {
        self.rights.remove(right);
    }

    pub fn has(&self, right: &CollarRight) -> bool {
        self.rights.contains(right)
    }

    pub fn missing(&self, required: &[CollarRight]) -> Vec<CollarRight> {
        required.iter().filter(|r| !self.has(r)).cloned().collect()
    }
}

/// One ordered instruction or tool step extracted from a Markdown skill body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillStep {
    pub index: usize,
    pub instruction: String,
    pub tool: Option<String>,
}

/// A parsed OS-wide Markdown AI Skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownSkill {
    pub name: String,
    pub trigger: String,
    pub model: ModelTarget,
    pub rights: Vec<CollarRight>,
    pub description: String,
    pub steps: Vec<SkillStep>,
    pub body: String,
    pub builtin: bool,
}

/// Errors returned when parsing a Markdown skill file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillParseError {
    MissingFrontmatter,
    MissingName,
}

impl std::fmt::Display for SkillParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingFrontmatter => write!(f, "skill markdown is missing `---` YAML frontmatter"),
            Self::MissingName => write!(f, "skill frontmatter is missing a `name` field"),
        }
    }
}

/// Parses a Markdown skill file with YAML-like frontmatter and ordered steps.
pub fn parse_markdown_skill(src: &str, builtin: bool) -> Result<MarkdownSkill, SkillParseError> {
    let trimmed = src.trim_start_matches('\u{feff}');
    let mut lines = trimmed.lines();
    let first = lines.next().map(str::trim).unwrap_or("");
    if first != "---" {
        return Err(SkillParseError::MissingFrontmatter);
    }

    let mut name = String::new();
    let mut trigger = String::new();
    let mut model = ModelTarget::Auto;
    let mut rights = Vec::new();
    let mut description = String::new();
    let mut in_rights_list = false;
    let mut closed = false;
    let mut body_lines = Vec::new();

    for line in lines {
        if !closed {
            let t = line.trim();
            if t == "---" {
                closed = true;
                continue;
            }
            if in_rights_list && t.starts_with('-') {
                if let Some(r) = CollarRight::parse(t.trim_start_matches('-')) {
                    if !rights.contains(&r) {
                        rights.push(r);
                    }
                }
                continue;
            }
            in_rights_list = false;
            if let Some((k, v)) = t.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val = unquote(v.trim());
                match key.as_str() {
                    "name" => name = val.to_string(),
                    "trigger" => trigger = normalize_trigger(val),
                    "model" => model = ModelTarget::parse(val),
                    "description" => description = val.to_string(),
                    "rights" => {
                        if val.is_empty() {
                            in_rights_list = true;
                        } else {
                            for part in val.trim_matches(|c| c == '[' || c == ']').split(',') {
                                if let Some(r) = CollarRight::parse(part) {
                                    if !rights.contains(&r) {
                                        rights.push(r);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else {
            body_lines.push(line);
        }
    }

    if !closed {
        return Err(SkillParseError::MissingFrontmatter);
    }
    if name.trim().is_empty() {
        return Err(SkillParseError::MissingName);
    }
    if trigger.is_empty() {
        trigger = normalize_trigger(&name);
    }

    let body = body_lines.join("\n").trim().to_string();
    let steps = parse_steps(&body);

    Ok(MarkdownSkill {
        name,
        trigger,
        model,
        rights,
        description,
        steps,
        body,
        builtin,
    })
}

fn unquote(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn normalize_trigger(raw: &str) -> String {
    let t = raw.trim().to_ascii_lowercase();
    if t.is_empty() {
        String::new()
    } else if t.starts_with('/') {
        t
    } else {
        format!("/{t}")
    }
}

/// Extracts ordered steps (`1. ...`, `2. ...` or `- ...` under a Steps section) and optional
/// `[tool:name]` / `` `tool:name` `` annotations.
fn parse_steps(body: &str) -> Vec<SkillStep> {
    let mut steps = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        let rest = if let Some(dot) = t.find('.') {
            let num = &t[..dot];
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                Some(t[dot + 1..].trim())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(instr) = rest {
            if !instr.is_empty() {
                let tool = extract_tool_hint(instr);
                steps.push(SkillStep {
                    index: steps.len() + 1,
                    instruction: instr.to_string(),
                    tool,
                });
            }
        }
    }
    steps
}

fn extract_tool_hint(line: &str) -> Option<String> {
    for marker in ["[tool:", "`tool:"] {
        if let Some(start) = line.find(marker) {
            let after = &line[start + marker.len()..];
            let end_char = if marker.starts_with('[') { ']' } else { '`' };
            if let Some(end) = after.find(end_char) {
                let name = after[..end].trim();
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

impl MarkdownSkill {
    /// Interpolates `{{args}}`, `{{cwd}}`, and `{{last_output}}` into the skill prompt.
    pub fn render_prompt(&self, args: &str, cwd: &str, last_output: &str) -> String {
        let mut out = format!(
            "Execute skill `{}` ({}).\n\n{}",
            self.name, self.trigger, self.body
        );
        out = out
            .replace("{{args}}", args)
            .replace("{{cwd}}", cwd)
            .replace("{{last_output}}", last_output);
        if !args.is_empty() && !self.body.contains("{{args}}") {
            out.push_str("\n\nInput:\n");
            out.push_str(args);
        }
        out
    }
}

/// Built-in starter Markdown skills shipped OS-wide with Vegavis.
pub fn starter_skills() -> Vec<MarkdownSkill> {
    const STARTERS: &[&str] = &[
        r#"---
name: explain-error
trigger: /explain-error
model: local
rights: files
description: Explain a compiler, runtime, or SexOS service error step by step and suggest a minimal fix.
---
1. Parse the error message, file paths, and symbols from `{{args}}`.
2. [tool:read_file] Inspect any referenced local files in `{{cwd}}` to confirm context.
3. Explain the root cause plainly in 2-4 sentences.
4. Propose the smallest safe fix and note how to verify it.
"#,
        r#"---
name: clean-downloads
trigger: /clean-downloads
model: local
rights: files
description: Audit a downloads folder, group old or duplicate files, and draft a safe prune plan.
---
1. [tool:list_folder] Inspect `{{args}}` (or `Downloads` in `{{cwd}}` if empty).
2. Group files by kind (archives, installers, media, documents) and highlight duplicates or large items.
3. Present a concise prune/archive plan and wait for explicit consent before deleting or moving anything.
"#,
        r#"---
name: daily-brief
trigger: /daily-brief
model: claude
rights: files,network
description: Build a focused daily brief from local notes, recent changes, and current priorities.
---
1. [tool:search_files] Scan recent notes or open tasks in `{{cwd}}`.
2. Combine any extra focus topics from `{{args}}` and recent shell output `{{last_output}}`.
3. Produce a crisp brief with sections: Top 3 Priorities, In-Flight Work, and Quick Wins.
"#,
        r#"---
name: review-diff
trigger: /review-diff
model: claude
rights: files
description: Review a code diff for bugs, capability safety, and SexOS design guardrails.
---
1. [tool:qlue] Gather the current diff or inspect the patch supplied in `{{args}}`.
2. Check for correctness regressions, panics, missing tests, and SexOS guardrail violations (graft/prune/hotswap/Reboot naming).
3. Output concrete findings ordered by severity with exact file/line references and minimal fixes.
"#,
    ];

    STARTERS
        .iter()
        .filter_map(|raw| parse_markdown_skill(raw, true).ok())
        .collect()
}

/// Registry holding built-in starter skills plus user/project `.md` skills.
#[derive(Clone, Debug, Default)]
pub struct SkillRegistry {
    skills: Vec<MarkdownSkill>,
}

impl SkillRegistry {
    pub fn new() -> Self {
        Self { skills: Vec::new() }
    }

    pub fn with_starters() -> Self {
        Self {
            skills: starter_skills(),
        }
    }

    /// Registers a parsed skill, replacing any existing skill with the same trigger.
    pub fn register(&mut self, skill: MarkdownSkill) {
        if let Some(slot) = self
            .skills
            .iter_mut()
            .find(|s| s.trigger.eq_ignore_ascii_case(&skill.trigger))
        {
            *slot = skill;
        } else {
            self.skills.push(skill);
        }
    }

    /// Parses and registers a Markdown skill string.
    pub fn load_markdown(&mut self, src: &str) -> Result<&MarkdownSkill, SkillParseError> {
        let skill = parse_markdown_skill(src, false)?;
        let trigger = skill.trigger.clone();
        self.register(skill);
        Ok(self.find_by_trigger(&trigger).unwrap())
    }

    /// Loads all `*.md` skill files from `dir` (and `dir/<subdir>/SKILL.md`), ignoring invalid files.
    pub fn load_dir(&mut self, dir: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut loaded = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if self.load_markdown(&text).is_ok() {
                        loaded += 1;
                    }
                }
            } else if path.is_dir() {
                let nested = path.join("SKILL.md");
                if let Ok(text) = std::fs::read_to_string(&nested) {
                    if self.load_markdown(&text).is_ok() {
                        loaded += 1;
                    }
                }
            }
        }
        loaded
    }

    pub fn all(&self) -> &[MarkdownSkill] {
        &self.skills
    }

    pub fn find_by_trigger(&self, trigger: &str) -> Option<&MarkdownSkill> {
        let norm = normalize_trigger(trigger);
        self.skills
            .iter()
            .find(|s| s.trigger.eq_ignore_ascii_case(&norm))
    }

    pub fn find_by_name(&self, name: &str) -> Option<&MarkdownSkill> {
        self.skills
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Matches a composer line like `/review-diff crates/spindle-shell` against registered skills.
    pub fn match_invocation<'a>(&'a self, input: &'a str) -> Option<(&'a MarkdownSkill, &'a str)> {
        let trimmed = input.trim();
        if !trimmed.starts_with('/') {
            return None;
        }
        let (head, rest) = match trimmed.find(char::is_whitespace) {
            Some(i) => (&trimmed[..i], trimmed[i..].trim()),
            None => (trimmed, ""),
        };
        let skill = self.find_by_trigger(head)?;
        Some((skill, rest))
    }

    /// Returns skills whose trigger starts with `prefix` (for `/` autocomplete).
    pub fn autocomplete(&self, prefix: &str) -> Vec<&MarkdownSkill> {
        let trimmed = prefix.trim_start();
        if !trimmed.starts_with('/') || trimmed.contains(char::is_whitespace) {
            return Vec::new();
        }
        let needle = trimmed.to_ascii_lowercase();
        self.skills
            .iter()
            .filter(|s| s.trigger.starts_with(&needle))
            .collect()
    }
}

/// Outcome of routing a skill through [`ModelRouter`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteDecision {
    /// Route to local Zebra inference server.
    LocalZebra {
        endpoint: String,
        model: String,
        reason: String,
    },
    /// Route to a configured remote model provider.
    RemoteProvider {
        target: ModelTarget,
        provider_name: String,
        endpoint: String,
        model: String,
        reason: String,
    },
    /// Blocked by Collar rights or missing provider configuration.
    Denied {
        missing_rights: Vec<CollarRight>,
        reason: String,
    },
}

/// Mix-and-Match Model Router that picks local `Zebra` vs remote models with Collar-rights gating.
#[derive(Clone, Debug)]
pub struct ModelRouter {
    pub local_endpoint: String,
    pub local_model: String,
    pub local_available: bool,
    pub providers: Vec<Provider>,
    pub allow_local_fallback: bool,
}

impl Default for ModelRouter {
    fn default() -> Self {
        Self {
            local_endpoint: DEFAULT_ENDPOINT.to_string(),
            local_model: String::new(),
            local_available: true,
            providers: Vec::new(),
            allow_local_fallback: true,
        }
    }
}

impl ModelRouter {
    pub fn new(
        local_endpoint: impl Into<String>,
        local_model: impl Into<String>,
        local_available: bool,
        providers: Vec<Provider>,
    ) -> Self {
        Self {
            local_endpoint: local_endpoint.into(),
            local_model: local_model.into(),
            local_available,
            providers,
            allow_local_fallback: true,
        }
    }

    /// Routes `skill` under the active `grant`, enforcing Collar rights before selecting a model.
    pub fn route(&self, skill: &MarkdownSkill, grant: &CollarGrant) -> RouteDecision {
        // 1. Enforce all explicit Collar rights declared by the skill.
        let missing = grant.missing(&skill.rights);
        if !missing.is_empty() {
            let names = missing
                .iter()
                .map(CollarRight::label)
                .collect::<Vec<_>>()
                .join(", ");
            return RouteDecision::Denied {
                missing_rights: missing,
                reason: format!(
                    "Collar denied skill `{}`: missing required rights ({names}).",
                    skill.name
                ),
            };
        }

        // 2. Choose local Zebra vs remote provider.
        match skill.model {
            ModelTarget::Local => self.route_local("Skill requested local Zebra model."),
            ModelTarget::Claude | ModelTarget::Gemini | ModelTarget::OpenAi => {
                self.route_remote(skill.model, grant)
            }
            ModelTarget::Auto => {
                if self.local_available {
                    self.route_local("Auto-routed to local Zebra for private offline execution.")
                } else if grant.has(&CollarRight::Network) {
                    if let Some(p) = self.providers.iter().find(|p| p.enabled) {
                        RouteDecision::RemoteProvider {
                            target: infer_target(p),
                            provider_name: p.name.clone(),
                            endpoint: p.url.clone(),
                            model: default_model_for(infer_target(p)).to_string(),
                            reason: format!(
                                "Local Zebra unavailable; auto-routed to enabled provider `{}`.",
                                p.name
                            ),
                        }
                    } else {
                        RouteDecision::Denied {
                            missing_rights: Vec::new(),
                            reason: "No local Zebra server or enabled remote provider is available.".into(),
                        }
                    }
                } else {
                    RouteDecision::Denied {
                        missing_rights: vec![CollarRight::Network],
                        reason: "Local Zebra is unavailable and Collar denied `network` right for remote providers.".into(),
                    }
                }
            }
        }
    }

    fn route_local(&self, reason: &str) -> RouteDecision {
        if self.local_available {
            RouteDecision::LocalZebra {
                endpoint: self.local_endpoint.clone(),
                model: if self.local_model.is_empty() {
                    "zebra-local".to_string()
                } else {
                    self.local_model.clone()
                },
                reason: reason.to_string(),
            }
        } else {
            RouteDecision::Denied {
                missing_rights: Vec::new(),
                reason: "Local Zebra server is not available.".to_string(),
            }
        }
    }

    fn route_remote(&self, target: ModelTarget, grant: &CollarGrant) -> RouteDecision {
        if !grant.has(&CollarRight::Network) {
            if self.allow_local_fallback && self.local_available {
                return RouteDecision::LocalZebra {
                    endpoint: self.local_endpoint.clone(),
                    model: if self.local_model.is_empty() {
                        "zebra-local".to_string()
                    } else {
                        self.local_model.clone()
                    },
                    reason: format!(
                        "Collar denied `network` right for `{}`; fell back to local Zebra.",
                        target.as_str()
                    ),
                };
            }
            return RouteDecision::Denied {
                missing_rights: vec![CollarRight::Network],
                reason: format!(
                    "Collar denied remote model `{}`: missing `network` right.",
                    target.as_str()
                ),
            };
        }

        if let Some(p) = self.find_provider(target) {
            return RouteDecision::RemoteProvider {
                target,
                provider_name: p.name.clone(),
                endpoint: p.url.clone(),
                model: default_model_for(target).to_string(),
                reason: format!(
                    "Routed `{}` to configured provider `{}` (Collar `network` granted).",
                    target.as_str(),
                    p.name
                ),
            };
        }

        if self.allow_local_fallback && self.local_available {
            RouteDecision::LocalZebra {
                endpoint: self.local_endpoint.clone(),
                model: if self.local_model.is_empty() {
                    "zebra-local".to_string()
                } else {
                    self.local_model.clone()
                },
                reason: format!(
                    "No enabled `{}` provider configured; fell back to local Zebra.",
                    target.as_str()
                ),
            }
        } else {
            RouteDecision::Denied {
                missing_rights: Vec::new(),
                reason: format!("No enabled `{}` provider configured in Settings.", target.as_str()),
            }
        }
    }

    fn find_provider(&self, target: ModelTarget) -> Option<&Provider> {
        self.providers.iter().find(|p| {
            if !p.enabled {
                return false;
            }
            let name = p.name.to_ascii_lowercase();
            let url = p.url.to_ascii_lowercase();
            match target {
                ModelTarget::Claude => {
                    p.kind == Kind::Anthropic || name.contains("claude") || name.contains("anthropic") || url.contains("anthropic")
                }
                ModelTarget::Gemini => {
                    name.contains("gemini") || name.contains("google") || url.contains("generativelanguage") || url.contains("gemini")
                }
                ModelTarget::OpenAi => {
                    (p.kind == Kind::OpenAi && (name.contains("openai") || url.contains("openai.com")))
                        || name == "openai"
                }
                ModelTarget::Local | ModelTarget::Auto => false,
            }
        })
    }
}

fn infer_target(p: &Provider) -> ModelTarget {
    let name = p.name.to_ascii_lowercase();
    let url = p.url.to_ascii_lowercase();
    if p.kind == Kind::Anthropic || name.contains("claude") || url.contains("anthropic") {
        ModelTarget::Claude
    } else if name.contains("gemini") || url.contains("gemini") || url.contains("generativelanguage") {
        ModelTarget::Gemini
    } else {
        ModelTarget::OpenAi
    }
}

fn default_model_for(target: ModelTarget) -> &'static str {
    match target {
        ModelTarget::Local | ModelTarget::Auto => "zebra-local",
        ModelTarget::Claude => "claude-sonnet-4-5",
        ModelTarget::Gemini => "gemini-2.5-pro",
        ModelTarget::OpenAi => "gpt-4o",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_providers() -> Vec<Provider> {
        vec![
            Provider {
                name: "Anthropic".into(),
                kind: Kind::Anthropic,
                url: "https://api.anthropic.com/v1".into(),
                key: "sk-ant-test".into(),
                enabled: true,
            },
            Provider {
                name: "Google Gemini".into(),
                kind: Kind::OpenAi,
                url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
                key: "gm-test".into(),
                enabled: true,
            },
            Provider {
                name: "OpenAI".into(),
                kind: Kind::OpenAi,
                url: "https://api.openai.com/v1".into(),
                key: "sk-openai-test".into(),
                enabled: true,
            },
        ]
    }

    #[test]
    fn parses_markdown_skill_frontmatter_and_ordered_steps() {
        let md = r#"---
name: summarize-notes
trigger: /summarize
model: gemini
rights: files, network
description: Summarize local notes and verify links.
---
1. [tool:read_file] Read `{{args}}` in `{{cwd}}`.
2. Distill into 5 bullet points.
3. Highlight action items from `{{last_output}}`.
"#;
        let skill = parse_markdown_skill(md, false).expect("parse");
        assert_eq!(skill.name, "summarize-notes");
        assert_eq!(skill.trigger, "/summarize");
        assert_eq!(skill.model, ModelTarget::Gemini);
        assert_eq!(skill.rights, vec![CollarRight::Files, CollarRight::Network]);
        assert_eq!(skill.description, "Summarize local notes and verify links.");
        assert_eq!(skill.steps.len(), 3);
        assert_eq!(skill.steps[0].index, 1);
        assert_eq!(skill.steps[0].tool.as_deref(), Some("read_file"));
        assert_eq!(skill.steps[1].tool, None);

        let rendered = skill.render_prompt("README.md", "/work/sexos", "exit 0");
        assert!(rendered.contains("README.md"));
        assert!(rendered.contains("/work/sexos"));
        assert!(rendered.contains("exit 0"));
    }

    #[test]
    fn starter_skills_are_loaded_and_matchable() {
        let reg = SkillRegistry::with_starters();
        for trigger in ["/explain-error", "/clean-downloads", "/daily-brief", "/review-diff"] {
            assert!(
                reg.find_by_trigger(trigger).is_some(),
                "missing starter skill {trigger}"
            );
        }

        let (skill, args) = reg
            .match_invocation("/explain-error E0382 borrow of moved value")
            .expect("match");
        assert_eq!(skill.name, "explain-error");
        assert_eq!(args, "E0382 borrow of moved value");
        assert_eq!(skill.model, ModelTarget::Local);
        assert!(skill.steps.len() >= 3);

        let hits = reg.autocomplete("/cl");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].trigger, "/clean-downloads");
    }

    #[test]
    fn model_router_enforces_collar_rights_and_routes_local_vs_remote() {
        let reg = SkillRegistry::with_starters();
        let explain = reg.find_by_trigger("/explain-error").unwrap();
        let brief = reg.find_by_trigger("/daily-brief").unwrap();
        let review = reg.find_by_trigger("/review-diff").unwrap();

        let mut router = ModelRouter::new(
            DEFAULT_ENDPOINT,
            "qwen3-8b-q4_k_m",
            true,
            sample_providers(),
        );

        // Local skill works with local_default (files, no network).
        let local_grant = CollarGrant::local_default();
        match router.route(explain, &local_grant) {
            RouteDecision::LocalZebra { model, .. } => assert_eq!(model, "qwen3-8b-q4_k_m"),
            other => panic!("expected LocalZebra, got {other:?}"),
        }

        // Skill requiring `files,network` is denied when Collar lacks `network`.
        match router.route(brief, &local_grant) {
            RouteDecision::Denied { missing_rights, .. } => {
                assert_eq!(missing_rights, vec![CollarRight::Network]);
            }
            other => panic!("expected Denied for missing network right, got {other:?}"),
        }

        // Skill requesting Claude (only `files` declared) falls back to Zebra when `network` is not granted.
        match router.route(review, &local_grant) {
            RouteDecision::LocalZebra { reason, .. } => {
                assert!(reason.contains("fell back to local Zebra"));
            }
            other => panic!("expected fallback to LocalZebra, got {other:?}"),
        }

        // With strict fallback off, remote model without `network` right is denied.
        router.allow_local_fallback = false;
        match router.route(review, &local_grant) {
            RouteDecision::Denied { missing_rights, .. } => {
                assert_eq!(missing_rights, vec![CollarRight::Network]);
            }
            other => panic!("expected Denied when fallback disabled, got {other:?}"),
        }

        // With Collar network granted, Claude skill routes to Anthropic provider.
        let net_grant = CollarGrant::with_network();
        match router.route(brief, &net_grant) {
            RouteDecision::RemoteProvider {
                target,
                provider_name,
                ..
            } => {
                assert_eq!(target, ModelTarget::Claude);
                assert_eq!(provider_name, "Anthropic");
            }
            other => panic!("expected RemoteProvider(Claude), got {other:?}"),
        }

        // Empty Collar grant denies even local skill that requires `files`.
        match router.route(explain, &CollarGrant::empty()) {
            RouteDecision::Denied { missing_rights, .. } => {
                assert_eq!(missing_rights, vec![CollarRight::Files]);
            }
            other => panic!("expected Denied for missing files right, got {other:?}"),
        }
    }

    #[test]
    fn loads_custom_markdown_skills_from_directory() {
        let dir = std::env::temp_dir().join(format!("vegavis-skills-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        std::fs::write(
            dir.join("triage.md"),
            "---\nname: triage\ntrigger: /triage\nmodel: openai\nrights: files,network\ndescription: Triage issues\n---\n1. Inspect `{{args}}`.\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("nested/SKILL.md"),
            "---\nname: release\ntrigger: /release\nmodel: local\nrights: files\ndescription: Draft release notes\n---\n1. Read changelog.\n",
        )
        .unwrap();

        let mut reg = SkillRegistry::with_starters();
        let count = reg.load_dir(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(count, 2);
        assert_eq!(reg.find_by_trigger("/triage").unwrap().model, ModelTarget::OpenAi);
        assert_eq!(reg.find_by_name("release").unwrap().model, ModelTarget::Local);
        assert!(ModelTarget::OpenAi.is_remote());
        assert!(!ModelTarget::Local.is_remote());
        assert_eq!(reg.all().len(), 6);

        let custom_reg = SkillRegistry::new();
        assert!(custom_reg.all().is_empty());
        let mut g = CollarGrant::empty();
        g.grant(CollarRight::Files);
        assert!(g.has(&CollarRight::Files));
        g.revoke(&CollarRight::Files);
        assert!(!g.has(&CollarRight::Files));
    }
}
