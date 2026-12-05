// SPDX-License-Identifier: GPL-3.0-only
//! Lightweight `no_std` + `alloc` Markdown AI Skill registry and `/skill-name [args]`
//! argument interpolator for Spindle.
//!
//! Enables Spindle users to invoke reusable OS-wide Markdown AI skills (shared with
//! Vegavis) right from the structured shell, interpolating `{{args}}`, `{{cwd}}`, and
//! `{{last_output}}` into the skill prompt and ordered steps.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// A reusable Markdown AI skill parsed from YAML-like frontmatter + Markdown body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiSkill {
    pub name: String,
    pub trigger: String,
    pub model: String,
    pub rights: Vec<String>,
    pub description: String,
    pub steps: Vec<String>,
    pub body: String,
}

/// Runtime context interpolated into a skill's template variables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillContext {
    pub args: String,
    pub cwd: String,
    pub last_output: String,
}

impl SkillContext {
    pub fn new(
        args: impl Into<String>,
        cwd: impl Into<String>,
        last_output: impl Into<String>,
    ) -> Self {
        Self {
            args: args.into(),
            cwd: cwd.into(),
            last_output: last_output.into(),
        }
    }
}

/// Result of resolving and interpolating a `/skill-name [args]` invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillInvocation {
    pub trigger: String,
    pub name: String,
    pub model: String,
    pub rights: Vec<String>,
    pub args: String,
    pub rendered_prompt: String,
    pub rendered_steps: Vec<String>,
}

/// Errors returned when parsing a Markdown AI skill document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillParseError {
    MissingFrontmatter,
    MissingName,
}

impl fmt::Display for SkillParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingFrontmatter => f.write_str("skill markdown is missing `---` frontmatter"),
            Self::MissingName => f.write_str("skill frontmatter is missing `name`"),
        }
    }
}

/// Normalizes a trigger to lowercase with a single leading `/`.
pub fn normalize_trigger(raw: &str) -> String {
    let t = raw.trim().to_ascii_lowercase();
    if t.is_empty() {
        String::new()
    } else if t.starts_with('/') {
        t
    } else {
        format!("/{t}")
    }
}

fn unquote(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2 && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'')) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Parses a Markdown skill with YAML-like frontmatter (`name`, `trigger`, `model`,
/// `rights`, `description`) and ordered numbered steps.
pub fn parse_markdown_skill(src: &str) -> Result<AiSkill, SkillParseError> {
    let trimmed = src.trim_start_matches('\u{feff}');
    let mut lines = trimmed.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Err(SkillParseError::MissingFrontmatter);
    }

    let mut name = String::new();
    let mut trigger = String::new();
    let mut model = String::from("local");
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
                let r = t.trim_start_matches('-').trim().to_ascii_lowercase();
                if !r.is_empty() && !rights.contains(&r) {
                    rights.push(r);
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
                    "model" => {
                        if !val.is_empty() {
                            model = val.to_ascii_lowercase();
                        }
                    }
                    "description" => description = val.to_string(),
                    "rights" => {
                        if val.is_empty() {
                            in_rights_list = true;
                        } else {
                            for part in val.trim_matches(|c| c == '[' || c == ']').split(',') {
                                let r = unquote(part.trim()).to_ascii_lowercase();
                                if !r.is_empty() && !rights.contains(&r) {
                                    rights.push(r);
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

    Ok(AiSkill {
        name,
        trigger,
        model,
        rights,
        description,
        steps,
        body,
    })
}

fn parse_steps(body: &str) -> Vec<String> {
    let mut steps = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if let Some(dot) = t.find('.') {
            let prefix = &t[..dot];
            if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()) {
                let rest = t[dot + 1..].trim();
                if !rest.is_empty() {
                    steps.push(rest.to_string());
                }
            }
        }
    }
    steps
}

/// Interpolates `{{args}}`, `{{cwd}}`, and `{{last_output}}` (including whitespace-padded
/// variants such as `{{ args }}`) into `template`.
pub fn interpolate(template: &str, ctx: &SkillContext) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        if let Some(close) = after_open.find("}}") {
            let key = after_open[..close].trim();
            match key {
                "args" => out.push_str(&ctx.args),
                "cwd" => out.push_str(&ctx.cwd),
                "last_output" => out.push_str(&ctx.last_output),
                _ => {
                    out.push_str("{{");
                    out.push_str(&after_open[..close]);
                    out.push_str("}}");
                }
            }
            rest = &after_open[close + 2..];
        } else {
            out.push_str(&rest[open..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Parses a Spindle line invoking a skill:
/// - `/explain-error E0382 moved value` -> `("/explain-error", "E0382 moved value")`
/// - `/skill explain-error E0382 moved value` -> `("/explain-error", "E0382 moved value")`
///
/// Rejects filesystem paths containing additional `/` segments (such as `/bin/ls`).
pub fn parse_skill_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let (head, rest) = match trimmed.find(char::is_whitespace) {
        Some(i) => (&trimmed[..i], trimmed[i..].trim()),
        None => (trimmed, ""),
    };
    if head.eq_ignore_ascii_case("/skill") {
        if rest.is_empty() {
            return None;
        }
        let (name, args) = match rest.find(char::is_whitespace) {
            Some(i) => (&rest[..i], rest[i..].trim()),
            None => (rest, ""),
        };
        let trigger = normalize_trigger(name);
        if trigger.len() <= 1 || trigger[1..].contains('/') {
            return None;
        }
        return Some((trigger, args.to_string()));
    }
    if head.len() <= 1 || head[1..].contains('/') {
        return None;
    }
    Some((head.to_ascii_lowercase(), rest.to_string()))
}

impl AiSkill {
    /// Renders this skill into a [`SkillInvocation`] using `ctx`.
    pub fn render(&self, ctx: &SkillContext) -> SkillInvocation {
        let mut rendered_prompt = interpolate(&self.body, ctx);
        if !ctx.args.is_empty() && !self.body.contains("args") {
            rendered_prompt.push_str("\n\nArgs: ");
            rendered_prompt.push_str(&ctx.args);
        }
        let rendered_steps = self.steps.iter().map(|s| interpolate(s, ctx)).collect();
        SkillInvocation {
            trigger: self.trigger.clone(),
            name: self.name.clone(),
            model: self.model.clone(),
            rights: self.rights.clone(),
            args: ctx.args.clone(),
            rendered_prompt,
            rendered_steps,
        }
    }
}

/// In-memory `no_std` registry of Spindle Markdown AI skills.
#[derive(Clone, Debug, Default)]
pub struct SkillRegistry {
    skills: BTreeMap<String, AiSkill>,
}

impl SkillRegistry {
    pub fn new() -> Self {
        Self {
            skills: BTreeMap::new(),
        }
    }

    /// Creates a registry preloaded with the OS-wide starter Markdown skills.
    pub fn with_builtins() -> Self {
        let mut reg = Self::new();
        for md in BUILTIN_SKILLS {
            if let Ok(skill) = parse_markdown_skill(md) {
                reg.register(skill);
            }
        }
        reg
    }

    pub fn register(&mut self, skill: AiSkill) {
        self.skills.insert(skill.trigger.to_ascii_lowercase(), skill);
    }

    pub fn register_markdown(&mut self, src: &str) -> Result<&AiSkill, SkillParseError> {
        let skill = parse_markdown_skill(src)?;
        let key = skill.trigger.to_ascii_lowercase();
        self.skills.insert(key.clone(), skill);
        Ok(&self.skills[&key])
    }

    pub fn get_by_trigger(&self, trigger: &str) -> Option<&AiSkill> {
        let norm = normalize_trigger(trigger);
        self.skills.get(&norm)
    }

    pub fn get_by_name(&self, name: &str) -> Option<&AiSkill> {
        let needle = name.trim();
        self.skills
            .values()
            .find(|s| s.name.eq_ignore_ascii_case(needle))
    }

    pub fn list(&self) -> Vec<&AiSkill> {
        self.skills.values().collect()
    }

    pub fn len(&self) -> usize {
        self.skills.len()
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// Autocomplete triggers starting with `prefix` (e.g. `"/ex"` -> `["/explain-error"]`).
    pub fn complete(&self, prefix: &str) -> Vec<&AiSkill> {
        let trimmed = prefix.trim_start();
        if !trimmed.starts_with('/') || trimmed.contains(char::is_whitespace) {
            return Vec::new();
        }
        let needle = trimmed.to_ascii_lowercase();
        self.skills
            .values()
            .filter(|s| s.trigger.starts_with(&needle))
            .collect()
    }

    /// Resolves a Spindle `/skill-name [args]` (or `/skill <name> [args]`) line and
    /// interpolates `{{args}}`, `{{cwd}}`, and `{{last_output}}`.
    pub fn invoke(&self, line: &str, cwd: &str, last_output: &str) -> Option<SkillInvocation> {
        let (trigger, args) = parse_skill_line(line)?;
        let skill = self.skills.get(&trigger)?;
        let ctx = SkillContext::new(args, cwd, last_output);
        Some(skill.render(&ctx))
    }
}

const BUILTIN_SKILLS: &[&str] = &[
    r#"---
name: explain-error
trigger: /explain-error
model: local
rights: files
description: Explain a compiler, runtime, or SexOS service error and suggest a minimal fix.
---
1. Analyze error `{{args}}` (or recent output: `{{last_output}}`).
2. Inspect referenced files under `{{cwd}}`.
3. Explain the root cause and propose the smallest safe fix.
"#,
    r#"---
name: clean-downloads
trigger: /clean-downloads
model: local
rights: files
description: Audit a downloads folder and draft a safe prune plan.
---
1. Inspect `{{args}}` in `{{cwd}}`.
2. Group old, large, or duplicate items.
3. Propose a safe prune/archive plan requiring confirmation.
"#,
    r#"---
name: daily-brief
trigger: /daily-brief
model: claude
rights: files,network
description: Summarize local tasks, notes, and recent output into a daily brief.
---
1. Review notes in `{{cwd}}` and context `{{args}}`.
2. Fold in recent shell output: `{{last_output}}`.
3. Present Top 3 Priorities, In-Flight Work, and Quick Wins.
"#,
    r#"---
name: review-diff
trigger: /review-diff
model: claude
rights: files
description: Review a diff for bugs, capability safety, and SexOS guardrails.
---
1. Review diff for `{{args}}` in `{{cwd}}` (`{{last_output}}`).
2. Check correctness, panic safety, and SexOS naming guardrails.
3. Report findings ordered by severity with minimal fixes.
"#,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_skill_and_interpolates_context_variables() {
        let md = r#"---
name: summarize-log
trigger: /summarize-log
model: local
rights: files, shell
description: Summarize the last shell output and target log.
---
1. Read `{{args}}` relative to `{{cwd}}`.
2. Cross-check against last output: `{{ last_output }}`.
3. Keep unknown placeholders like `{{keep_me}}` untouched.
"#;
        let mut reg = SkillRegistry::new();
        let skill = reg.register_markdown(md).expect("register");
        assert_eq!(skill.name, "summarize-log");
        assert_eq!(skill.trigger, "/summarize-log");
        assert_eq!(skill.model, "local");
        assert_eq!(skill.rights, alloc::vec!["files", "shell"]);
        assert_eq!(skill.steps.len(), 3);

        let inv = reg
            .invoke("/summarize-log boot.log", "/var/log", "kernel panic at 0x10")
            .expect("invoke");
        assert_eq!(inv.name, "summarize-log");
        assert_eq!(inv.args, "boot.log");
        assert!(inv.rendered_prompt.contains("Read `boot.log` relative to `/var/log`."));
        assert!(inv.rendered_prompt.contains("kernel panic at 0x10"));
        assert!(inv.rendered_prompt.contains("{{keep_me}}"));
        assert_eq!(inv.rendered_steps.len(), 3);
        assert_eq!(inv.rendered_steps[0], "Read `boot.log` relative to `/var/log`.");
    }

    #[test]
    fn supports_direct_trigger_and_explicit_skill_prefix_without_capturing_paths() {
        let reg = SkillRegistry::with_builtins();
        assert_eq!(reg.len(), 4);

        let direct = reg
            .invoke("/explain-error E0502 mutable borrow", "/work/sexos", "cargo check failed")
            .expect("direct");
        assert_eq!(direct.trigger, "/explain-error");
        assert!(direct.rendered_prompt.contains("E0502 mutable borrow"));
        assert!(direct.rendered_prompt.contains("/work/sexos"));
        assert!(direct.rendered_prompt.contains("cargo check failed"));

        let explicit = reg
            .invoke("/skill review-diff crates/spindle-shell", "/work/sexos", "3 files changed")
            .expect("explicit /skill");
        assert_eq!(explicit.trigger, "/review-diff");
        assert_eq!(explicit.model, "claude");
        assert!(explicit.rendered_prompt.contains("crates/spindle-shell"));
        assert!(explicit.rendered_prompt.contains("3 files changed"));

        // Filesystem paths must never be mistaken for skill triggers.
        assert!(parse_skill_line("/bin/ls -la").is_none());
        assert!(reg.invoke("/bin/ls -la", "/", "").is_none());
        assert!(reg.invoke("ls | where size > 1mb", "/", "").is_none());
    }

    #[test]
    fn autocompletes_registered_skill_triggers() {
        let reg = SkillRegistry::with_builtins();
        let all = reg.complete("/");
        assert_eq!(all.len(), 4);
        let d = reg.complete("/da");
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].trigger, "/daily-brief");
        assert!(reg.complete("/daily-brief extra").is_empty());
        assert!(reg.complete("daily").is_empty());
    }

    #[test]
    fn engine_invokes_registered_skill_with_host_cwd() {
        use crate::Host;
        let engine = crate::Engine::new();
        let mut host = crate::MemHost::new();
        host.make_dir("/projects").unwrap();
        host.make_dir("/projects/sexos").unwrap();
        host.set_cwd("/projects/sexos").unwrap();
        let inv = engine
            .invoke_skill("/explain-error E0382", &host, "error[E0382]: borrow of moved value")
            .expect("invoke via engine");
        assert_eq!(inv.name, "explain-error");
        assert!(inv.rendered_prompt.contains("/projects/sexos"));
        assert!(inv.rendered_prompt.contains("E0382"));
        assert!(inv.rendered_prompt.contains("borrow of moved value"));
    }
}
