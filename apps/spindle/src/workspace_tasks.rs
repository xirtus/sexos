// SPDX-License-Identifier: GPL-3.0-only
//! Workspace task manifest (`spindle.toml`) parser, DAG scheduler, and
//! content-hash incremental runner for Spindle.
//!
//! Designed for `#![no_std]` + `alloc` targets with pure integer arithmetic
//! (soft-float safe):
//! - `TaskManifest::parse`: parses lightweight `spindle.toml` `[tasks.<name>]`
//!   (and optional `[tasks.<name>.env]`) sections with `cmd`, `deps`, `inputs`,
//!   and `env`.
//! - `TaskGraph::from_manifest`: validates missing dependencies and cycles,
//!   computes deterministic topological order, and exposes parallel wave
//!   grouping (`ready_wave` / `execution_waves`).
//! - `TaskCache` + `TaskGraph::run_incremental`: skips up-to-date tasks via
//!   FNV-1a 64-bit content-hash caching over `cmd`, `env`, upstream dependency
//!   digests, and declared `inputs`.

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Specification for a single workspace task parsed from `[tasks.<name>]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSpec {
    pub name: String,
    pub cmd: String,
    pub deps: Vec<String>,
    pub inputs: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Parsed `spindle.toml` workspace task manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskManifest {
    pub tasks: BTreeMap<String, TaskSpec>,
}

/// Errors encountered while parsing a `spindle.toml` manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    SyntaxError { line: usize, detail: String },
    InvalidSection { line: usize, header: String },
    DuplicateTask { line: usize, name: String },
    UnknownField { line: usize, task: String, field: String },
    MissingCmd { task: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveSection {
    None,
    Task(String),
    TaskEnv(String),
}

impl TaskManifest {
    /// Parses a lightweight `spindle.toml` string containing `[tasks.<name>]`
    /// and optional `[tasks.<name>.env]` sections.
    pub fn parse(src: &str) -> Result<Self, ManifestError> {
        let mut tasks: BTreeMap<String, TaskSpec> = BTreeMap::new();
        let mut section = ActiveSection::None;

        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let stripped = strip_comment(raw_line).trim();
            if stripped.is_empty() {
                continue;
            }

            if stripped.starts_with('[') {
                if !stripped.ends_with(']') {
                    return Err(ManifestError::InvalidSection {
                        line: line_no,
                        header: String::from(stripped),
                    });
                }
                let header = stripped[1..stripped.len() - 1].trim();
                let Some(rest) = header.strip_prefix("tasks.") else {
                    return Err(ManifestError::InvalidSection {
                        line: line_no,
                        header: String::from(header),
                    });
                };

                if let Some(task_name) = rest.strip_suffix(".env") {
                    if !is_valid_ident(task_name) {
                        return Err(ManifestError::InvalidSection {
                            line: line_no,
                            header: String::from(header),
                        });
                    }
                    tasks
                        .entry(String::from(task_name))
                        .or_insert_with(|| TaskSpec {
                            name: String::from(task_name),
                            cmd: String::new(),
                            deps: Vec::new(),
                            inputs: Vec::new(),
                            env: BTreeMap::new(),
                        });
                    section = ActiveSection::TaskEnv(String::from(task_name));
                } else {
                    if !is_valid_ident(rest) {
                        return Err(ManifestError::InvalidSection {
                            line: line_no,
                            header: String::from(header),
                        });
                    }
                    if tasks.contains_key(rest) {
                        return Err(ManifestError::DuplicateTask {
                            line: line_no,
                            name: String::from(rest),
                        });
                    }
                    tasks.insert(
                        String::from(rest),
                        TaskSpec {
                            name: String::from(rest),
                            cmd: String::new(),
                            deps: Vec::new(),
                            inputs: Vec::new(),
                            env: BTreeMap::new(),
                        },
                    );
                    section = ActiveSection::Task(String::from(rest));
                }
                continue;
            }

            let Some(eq_idx) = stripped.find('=') else {
                return Err(ManifestError::SyntaxError {
                    line: line_no,
                    detail: String::from("expected `key = value` assignment"),
                });
            };
            let key = stripped[..eq_idx].trim();
            let val = stripped[eq_idx + 1..].trim();
            if key.is_empty() || val.is_empty() {
                return Err(ManifestError::SyntaxError {
                    line: line_no,
                    detail: String::from("empty key or value"),
                });
            }

            match &section {
                ActiveSection::None => {
                    return Err(ManifestError::SyntaxError {
                        line: line_no,
                        detail: String::from("key-value pair outside `[tasks.<name>]` section"),
                    });
                }
                ActiveSection::Task(task_name) => {
                    let spec = tasks.get_mut(task_name.as_str()).ok_or_else(|| {
                        ManifestError::SyntaxError {
                            line: line_no,
                            detail: String::from("internal missing task state"),
                        }
                    })?;
                    match key {
                        "cmd" => {
                            spec.cmd = parse_toml_string(val, line_no)?;
                        }
                        "deps" => {
                            spec.deps = parse_toml_string_array(val, line_no)?;
                        }
                        "inputs" => {
                            spec.inputs = parse_toml_string_array(val, line_no)?;
                        }
                        "env" => {
                            let pairs = parse_toml_inline_table(val, line_no)?;
                            for (k, v) in pairs {
                                spec.env.insert(k, v);
                            }
                        }
                        other => {
                            return Err(ManifestError::UnknownField {
                                line: line_no,
                                task: task_name.clone(),
                                field: String::from(other),
                            });
                        }
                    }
                }
                ActiveSection::TaskEnv(task_name) => {
                    let spec = tasks.get_mut(task_name.as_str()).ok_or_else(|| {
                        ManifestError::SyntaxError {
                            line: line_no,
                            detail: String::from("internal missing task env state"),
                        }
                    })?;
                    let parsed = parse_toml_string(val, line_no)?;
                    spec.env.insert(String::from(key), parsed);
                }
            }
        }

        for spec in tasks.values() {
            if spec.cmd.trim().is_empty() {
                return Err(ManifestError::MissingCmd {
                    task: spec.name.clone(),
                });
            }
        }

        Ok(Self { tasks })
    }

    /// Returns a task spec by name.
    pub fn get(&self, name: &str) -> Option<&TaskSpec> {
        self.tasks.get(name)
    }
}

fn is_valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Strips `# ...` comments outside single- or double-quoted strings.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' {
            return &line[..i];
        }
    }
    line
}

fn parse_toml_string(raw: &str, line: usize) -> Result<String, ManifestError> {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(other) => {
                        return Err(ManifestError::SyntaxError {
                            line,
                            detail: format!("unsupported escape `\\{}`", other),
                        });
                    }
                    None => {
                        return Err(ManifestError::SyntaxError {
                            line,
                            detail: String::from("trailing backslash in string"),
                        });
                    }
                }
            } else {
                out.push(c);
            }
        }
        Ok(out)
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        Ok(String::from(&s[1..s.len() - 1]))
    } else {
        Err(ManifestError::SyntaxError {
            line,
            detail: format!("expected quoted string, got `{}`", s),
        })
    }
}

fn parse_toml_string_array(raw: &str, line: usize) -> Result<Vec<String>, ManifestError> {
    let s = raw.trim();
    if !s.starts_with('[') || !s.ends_with(']') {
        return Err(ManifestError::SyntaxError {
            line,
            detail: String::from("expected `[...]` array"),
        });
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let parts = split_top_level_commas(inner, line)?;
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(parse_toml_string(trimmed, line)?);
    }
    Ok(out)
}

fn parse_toml_inline_table(raw: &str, line: usize) -> Result<Vec<(String, String)>, ManifestError> {
    let s = raw.trim();
    if !s.starts_with('{') || !s.ends_with('}') {
        return Err(ManifestError::SyntaxError {
            line,
            detail: String::from("expected `{ KEY = \"VAL\" }` inline table"),
        });
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let parts = split_top_level_commas(inner, line)?;
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(eq_idx) = trimmed.find('=') else {
            return Err(ManifestError::SyntaxError {
                line,
                detail: format!("expected `KEY = \"VAL\"` in inline table, got `{}`", trimmed),
            });
        };
        let k = trimmed[..eq_idx].trim();
        let v = trimmed[eq_idx + 1..].trim();
        if k.is_empty() {
            return Err(ManifestError::SyntaxError {
                line,
                detail: String::from("empty env key in inline table"),
            });
        }
        out.push((String::from(k), parse_toml_string(v, line)?));
    }
    Ok(out)
}

fn split_top_level_commas(input: &str, line: usize) -> Result<Vec<&str>, ManifestError> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b',' {
            out.push(&input[start..i]);
            start = i + 1;
        }
    }

    if in_double || in_single {
        return Err(ManifestError::SyntaxError {
            line,
            detail: String::from("unterminated string literal"),
        });
    }

    out.push(&input[start..]);
    Ok(out)
}

// ── DAG Validation, Topological Order & Parallel Waves ───────────────────────

/// Errors returned when validating a `TaskGraph`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphError {
    MissingDependency { task: String, dep: String },
    CycleDetected(Vec<String>),
}

/// Validated acyclic task dependency graph.
#[derive(Clone, Debug)]
pub struct TaskGraph {
    tasks: BTreeMap<String, TaskSpec>,
    topo_order: Vec<String>,
}

impl TaskGraph {
    /// Builds and validates a `TaskGraph` from a parsed `TaskManifest`.
    ///
    /// Checks that all dependencies exist and that the graph is acyclic,
    /// computing a deterministic topological execution order.
    pub fn from_manifest(manifest: &TaskManifest) -> Result<Self, GraphError> {
        // 1. Validate every dependency exists.
        for spec in manifest.tasks.values() {
            for dep in &spec.deps {
                if !manifest.tasks.contains_key(dep.as_str()) {
                    return Err(GraphError::MissingDependency {
                        task: spec.name.clone(),
                        dep: dep.clone(),
                    });
                }
            }
        }

        // 2. Kahn's algorithm with a BTreeSet ready queue for deterministic
        //    lexicographic topological ordering.
        let mut indegree: BTreeMap<String, usize> = BTreeMap::new();
        let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for name in manifest.tasks.keys() {
            indegree.insert(name.clone(), 0);
            dependents.insert(name.clone(), Vec::new());
        }

        for spec in manifest.tasks.values() {
            let mut unique_deps: BTreeSet<&str> = BTreeSet::new();
            for dep in &spec.deps {
                if unique_deps.insert(dep.as_str()) {
                    *indegree.get_mut(&spec.name).unwrap() += 1;
                    dependents
                        .get_mut(dep.as_str())
                        .unwrap()
                        .push(spec.name.clone());
                }
            }
        }

        let mut ready: BTreeSet<String> = indegree
            .iter()
            .filter_map(|(k, &deg)| if deg == 0 { Some(k.clone()) } else { None })
            .collect();

        let mut topo_order = Vec::with_capacity(manifest.tasks.len());
        while let Some(next) = ready.pop_first() {
            topo_order.push(next.clone());
            if let Some(children) = dependents.get(&next) {
                for child in children {
                    if let Some(deg) = indegree.get_mut(child) {
                        *deg -= 1;
                        if *deg == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }

        if topo_order.len() != manifest.tasks.len() {
            let cycle_nodes: Vec<String> = indegree
                .into_iter()
                .filter_map(|(k, deg)| if deg > 0 { Some(k) } else { None })
                .collect();
            return Err(GraphError::CycleDetected(cycle_nodes));
        }

        Ok(Self {
            tasks: manifest.tasks.clone(),
            topo_order,
        })
    }

    /// Returns the number of tasks in the graph.
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Returns `true` if the graph contains no tasks.
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Returns a task specification by name.
    pub fn task(&self, name: &str) -> Option<&TaskSpec> {
        self.tasks.get(name)
    }

    /// Returns a deterministic topological execution order of all tasks.
    pub fn topological_order(&self) -> &[String] {
        &self.topo_order
    }

    /// Returns all not-yet-completed tasks whose dependencies are all present
    /// in `completed`, sorted deterministically. Tasks in the returned wave
    /// have no mutual dependencies and can be executed in parallel.
    pub fn ready_wave(&self, completed: &BTreeSet<String>) -> Vec<String> {
        let mut wave = Vec::new();
        for (name, spec) in &self.tasks {
            if completed.contains(name) {
                continue;
            }
            if spec.deps.iter().all(|dep| completed.contains(dep)) {
                wave.push(name.clone());
            }
        }
        wave
    }

    /// Partitions the entire DAG into ordered parallel execution waves.
    pub fn execution_waves(&self) -> Vec<Vec<String>> {
        let mut completed: BTreeSet<String> = BTreeSet::new();
        let mut waves: Vec<Vec<String>> = Vec::new();

        while completed.len() < self.tasks.len() {
            let wave = self.ready_wave(&completed);
            if wave.is_empty() {
                break;
            }
            for task in &wave {
                completed.insert(task.clone());
            }
            waves.push(wave);
        }

        waves
    }

    /// Executes the DAG wave-by-wave, skipping up-to-date tasks whose content
    /// digest matches `cache`.
    ///
    /// - `read_input`: returns the raw bytes of an input file path, or `None`
    ///   if the input file does not exist.
    /// - `exec_task`: runs a task and returns `Ok(())` on success or
    ///   `Err(reason)` on failure.
    pub fn run_incremental<F, R>(
        &self,
        cache: &mut TaskCache,
        mut read_input: F,
        mut exec_task: R,
    ) -> TaskRunReport
    where
        F: FnMut(&str) -> Option<Vec<u8>>,
        R: FnMut(&TaskSpec) -> Result<(), String>,
    {
        let mut report = TaskRunReport::default();
        let mut completed: BTreeSet<String> = BTreeSet::new();
        let mut digests: BTreeMap<String, u64> = BTreeMap::new();

        while completed.len() < self.tasks.len() {
            let wave = self.ready_wave(&completed);
            if wave.is_empty() {
                break;
            }
            report.waves_executed += 1;

            for task_name in wave {
                let spec = &self.tasks[&task_name];
                let digest = compute_task_digest(spec, &digests, &mut read_input);

                let can_skip = !spec.inputs.is_empty() && cache.is_up_to_date(&spec.name, digest);
                if can_skip {
                    report.skipped.push(spec.name.clone());
                    digests.insert(spec.name.clone(), digest);
                    completed.insert(spec.name.clone());
                    continue;
                }

                match exec_task(spec) {
                    Ok(()) => {
                        cache.record_success(&spec.name, digest);
                        report.executed.push(spec.name.clone());
                        digests.insert(spec.name.clone(), digest);
                        completed.insert(spec.name.clone());
                    }
                    Err(err) => {
                        report.failed = Some((spec.name.clone(), err));
                        return report;
                    }
                }
            }
        }

        report
    }
}

// ── Content-Hash Caching ─────────────────────────────────────────────────────

/// Summary of an incremental DAG run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskRunReport {
    pub waves_executed: usize,
    pub executed: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Option<(String, String)>,
}

/// Content-hash cache storing the last successful input digest per task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskCache {
    digests: BTreeMap<String, u64>,
}

impl TaskCache {
    pub fn new() -> Self {
        Self {
            digests: BTreeMap::new(),
        }
    }

    /// Returns `true` if `task` was previously cached with the exact same digest.
    pub fn is_up_to_date(&self, task: &str, digest: u64) -> bool {
        self.digests.get(task).copied() == Some(digest)
    }

    /// Stores the latest successful digest for `task`.
    pub fn record_success(&mut self, task: &str, digest: u64) {
        self.digests.insert(String::from(task), digest);
    }

    /// Removes the cached digest for `task`.
    pub fn invalidate(&mut self, task: &str) {
        self.digests.remove(task);
    }

    /// Returns the stored digest for `task`, if any.
    pub fn get(&self, task: &str) -> Option<u64> {
        self.digests.get(task).copied()
    }
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Computes a 64-bit FNV-1a hash of `bytes`.
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    fnv1a_update(FNV_OFFSET_BASIS, bytes)
}

/// Computes a deterministic 64-bit content digest for a task from its `cmd`,
/// sorted `env` pairs, upstream dependency digests, and declared `inputs`.
pub fn compute_task_digest<F>(
    spec: &TaskSpec,
    dep_digests: &BTreeMap<String, u64>,
    read_input: &mut F,
) -> u64
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let mut h = FNV_OFFSET_BASIS;
    h = fnv1a_update(h, b"cmd:");
    h = fnv1a_update(h, spec.cmd.as_bytes());
    h = fnv1a_update(h, &[0]);

    for (k, v) in &spec.env {
        h = fnv1a_update(h, b"env:");
        h = fnv1a_update(h, k.as_bytes());
        h = fnv1a_update(h, b"=");
        h = fnv1a_update(h, v.as_bytes());
        h = fnv1a_update(h, &[0]);
    }

    let mut sorted_deps: Vec<&str> = spec.deps.iter().map(|s| s.as_str()).collect();
    sorted_deps.sort();
    for dep in sorted_deps {
        h = fnv1a_update(h, b"dep:");
        h = fnv1a_update(h, dep.as_bytes());
        if let Some(&d) = dep_digests.get(dep) {
            h = fnv1a_update(h, &d.to_le_bytes());
        }
        h = fnv1a_update(h, &[0]);
    }

    let mut sorted_inputs: Vec<&str> = spec.inputs.iter().map(|s| s.as_str()).collect();
    sorted_inputs.sort();
    for path in sorted_inputs {
        h = fnv1a_update(h, b"in:");
        h = fnv1a_update(h, path.as_bytes());
        h = fnv1a_update(h, &[0]);
        match read_input(path) {
            Some(bytes) => {
                h = fnv1a_update(h, &[1]);
                h = fnv1a_update(h, &(bytes.len() as u64).to_le_bytes());
                h = fnv1a_update(h, &bytes);
            }
            None => {
                h = fnv1a_update(h, &[0]);
            }
        }
    }

    h
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TOML: &str = r#"
# Spindle workspace tasks
[tasks.codegen]
cmd = "python3 tools/gen.py"
inputs = ["schema/ipc.idl"]

[tasks.lint]
cmd = "cargo clippy --locked -- -D warnings"
deps = ["codegen"]
inputs = ["apps/spindle/src/main.rs", "apps/spindle/Cargo.toml"]
env = { RUSTFLAGS = "-D warnings", CARGO_TERM_COLOR = "never" }

[tasks.test]
cmd = "cargo test --locked -p spindle"
deps = ["codegen"]
inputs = ["apps/spindle/src/main.rs"]

[tasks.test.env]
RUST_BACKTRACE = "1"

[tasks.package]
cmd = "tools/mkimg.sh"
deps = ["lint", "test"]
inputs = ["apps/spindle/Cargo.toml"]
"#;

    #[test]
    fn parse_spindle_toml_manifest() {
        let manifest = TaskManifest::parse(SAMPLE_TOML).expect("valid spindle.toml");
        assert_eq!(manifest.tasks.len(), 4);

        let lint = manifest.get("lint").expect("lint task");
        assert_eq!(lint.cmd, "cargo clippy --locked -- -D warnings");
        assert_eq!(lint.deps, alloc::vec![String::from("codegen")]);
        assert_eq!(
            lint.inputs,
            alloc::vec![
                String::from("apps/spindle/src/main.rs"),
                String::from("apps/spindle/Cargo.toml"),
            ]
        );
        assert_eq!(lint.env.get("RUSTFLAGS").map(String::as_str), Some("-D warnings"));
        assert_eq!(
            lint.env.get("CARGO_TERM_COLOR").map(String::as_str),
            Some("never")
        );

        let test = manifest.get("test").expect("test task");
        assert_eq!(
            test.env.get("RUST_BACKTRACE").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn dag_detects_cycles_and_missing_dependencies() {
        let cyclic_toml = r#"
[tasks.a]
cmd = "echo a"
deps = ["c"]

[tasks.b]
cmd = "echo b"
deps = ["a"]

[tasks.c]
cmd = "echo c"
deps = ["b"]
"#;
        let manifest = TaskManifest::parse(cyclic_toml).expect("valid syntax");
        let err = TaskGraph::from_manifest(&manifest).unwrap_err();
        assert_eq!(
            err,
            GraphError::CycleDetected(alloc::vec![
                String::from("a"),
                String::from("b"),
                String::from("c"),
            ])
        );

        // Self-cycle
        let self_cycle = r#"
[tasks.loop]
cmd = "echo loop"
deps = ["loop"]
"#;
        let m_self = TaskManifest::parse(self_cycle).expect("valid syntax");
        assert_eq!(
            TaskGraph::from_manifest(&m_self).unwrap_err(),
            GraphError::CycleDetected(alloc::vec![String::from("loop")])
        );

        // Missing dependency
        let missing_dep = r#"
[tasks.build]
cmd = "cargo build"
deps = ["nonexistent"]
"#;
        let m_missing = TaskManifest::parse(missing_dep).expect("valid syntax");
        assert_eq!(
            TaskGraph::from_manifest(&m_missing).unwrap_err(),
            GraphError::MissingDependency {
                task: String::from("build"),
                dep: String::from("nonexistent"),
            }
        );
    }

    #[test]
    fn dag_topological_order_and_parallel_wave_grouping() {
        let manifest = TaskManifest::parse(SAMPLE_TOML).expect("valid manifest");
        let graph = TaskGraph::from_manifest(&manifest).expect("acyclic DAG");

        assert_eq!(
            graph.topological_order(),
            &[
                String::from("codegen"),
                String::from("lint"),
                String::from("test"),
                String::from("package"),
            ]
        );

        let mut completed = BTreeSet::new();
        let w0 = graph.ready_wave(&completed);
        assert_eq!(w0, alloc::vec![String::from("codegen")]);
        completed.insert(String::from("codegen"));

        // `lint` and `test` both become ready in parallel once `codegen` completes.
        let w1 = graph.ready_wave(&completed);
        assert_eq!(w1, alloc::vec![String::from("lint"), String::from("test")]);
        completed.insert(String::from("lint"));
        completed.insert(String::from("test"));

        let w2 = graph.ready_wave(&completed);
        assert_eq!(w2, alloc::vec![String::from("package")]);

        // `execution_waves` produces all 3 waves in one call.
        let waves = graph.execution_waves();
        assert_eq!(
            waves,
            alloc::vec![
                alloc::vec![String::from("codegen")],
                alloc::vec![String::from("lint"), String::from("test")],
                alloc::vec![String::from("package")],
            ]
        );
    }

    #[test]
    fn incremental_run_skips_up_to_date_tasks_via_input_content_hash() {
        let manifest = TaskManifest::parse(SAMPLE_TOML).expect("valid manifest");
        let graph = TaskGraph::from_manifest(&manifest).expect("acyclic DAG");
        let mut cache = TaskCache::new();

        let mut fs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        fs.insert(String::from("schema/ipc.idl"), b"rpc ping() -> u32;".to_vec());
        fs.insert(
            String::from("apps/spindle/src/main.rs"),
            b"fn main() {}".to_vec(),
        );
        fs.insert(
            String::from("apps/spindle/Cargo.toml"),
            b"[package]\nname = \"spindle\"".to_vec(),
        );

        // Run 1: cold cache -> all 4 tasks execute across 3 waves.
        let r1 = graph.run_incremental(
            &mut cache,
            |p| fs.get(p).cloned(),
            |_spec| Ok(()),
        );
        assert_eq!(r1.waves_executed, 3);
        assert_eq!(r1.executed.len(), 4);
        assert!(r1.skipped.is_empty());
        assert!(r1.failed.is_none());

        // Run 2: no input changes -> all 4 tasks skipped!
        let r2 = graph.run_incremental(
            &mut cache,
            |p| fs.get(p).cloned(),
            |_spec| panic!("should not execute any task when cache is warm"),
        );
        assert_eq!(r2.executed.len(), 0);
        assert_eq!(r2.skipped.len(), 4);

        // Run 3: edit `apps/spindle/src/main.rs` -> `codegen` stays skipped,
        // `lint`, `test`, and downstream `package` re-execute!
        fs.insert(
            String::from("apps/spindle/src/main.rs"),
            b"fn main() { /* edited */ }".to_vec(),
        );
        let r3 = graph.run_incremental(
            &mut cache,
            |p| fs.get(p).cloned(),
            |_spec| Ok(()),
        );
        assert_eq!(r3.skipped, alloc::vec![String::from("codegen")]);
        assert_eq!(
            r3.executed,
            alloc::vec![
                String::from("lint"),
                String::from("test"),
                String::from("package"),
            ]
        );
    }

    #[test]
    fn manifest_errors_and_failed_task_halts_downstream_waves() {
        // Missing cmd
        let no_cmd = "[tasks.bad]\ndeps = []\n";
        assert_eq!(
            TaskManifest::parse(no_cmd).unwrap_err(),
            ManifestError::MissingCmd {
                task: String::from("bad"),
            }
        );

        // Duplicate task
        let dup = "[tasks.a]\ncmd = \"echo 1\"\n[tasks.a]\ncmd = \"echo 2\"\n";
        assert!(matches!(
            TaskManifest::parse(dup).unwrap_err(),
            ManifestError::DuplicateTask { .. }
        ));

        // Failure in wave 1 stops wave 2 (`package`) from running
        let manifest = TaskManifest::parse(SAMPLE_TOML).expect("valid manifest");
        let graph = TaskGraph::from_manifest(&manifest).expect("valid DAG");
        let mut cache = TaskCache::new();
        let report = graph.run_incremental(
            &mut cache,
            |_p| Some(b"data".to_vec()),
            |spec| {
                if spec.name == "lint" {
                    Err(String::from("clippy failed"))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(
            report.failed,
            Some((String::from("lint"), String::from("clippy failed")))
        );
        assert!(report.executed.contains(&String::from("codegen")));
        assert!(!report.executed.contains(&String::from("package")));
        assert!(cache.get("lint").is_none());
    }
}
