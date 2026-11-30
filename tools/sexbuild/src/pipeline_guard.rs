// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust port of `scripts/sexos_pipeline.sh` (ABI / PKRU / FSM source guard).
//!
//! Walks `kernel/`, `crates/`, `servers/`, and `apps/` directly in Rust (replacing
//! `rg -n --hidden -S` and its glob exclusions) and enforces all 10 IPC/ABI invariants.

use std::fs;
use std::path::{Path, PathBuf};

use crate::os;

const SCAN_DIRS: &[&str] = &["kernel", "crates", "servers", "apps"];
const EXCLUDED_DIRS: &[&str] = &[".git", "target", "upstream-linux", "upstream-mesa"];
const EXCLUDED_EXTS: &[&str] = &["md", "bak", "log"];

#[derive(Debug, Clone)]
pub struct MatchHit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

/// Collect all live source files scanned by `sexos_pipeline.sh`, sorted for determinism.
fn collect_scan_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for dir_name in SCAN_DIRS {
        let base = root.join(dir_name);
        if base.is_dir() {
            walk_dir(root, &base, &mut out);
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn walk_dir(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        if ft.is_dir() {
            if EXCLUDED_DIRS.contains(&name_str.as_ref()) {
                continue;
            }
            walk_dir(root, &path, out);
        } else if ft.is_file() {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if EXCLUDED_EXTS.iter().any(|x| x.eq_ignore_ascii_case(ext)) {
                    continue;
                }
            }
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}

// ── Pattern Predicates (exact equivalents of `sexos_pipeline.sh` regexes) ───

fn starts_with_ws_then(s: &str, require_ws: bool, next: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if require_ws && i == 0 {
        return None;
    }
    if s[i..].starts_with(next) {
        Some(i + next.len())
    } else {
        None
    }
}

/// Matches `<a_lit>\s*<b_lit>` (or `\s+` when `req_ws` is true) anywhere in `line`,
/// optionally case-insensitively (`rg -S` smart case: insensitive when pattern has no uppercase).
fn match_two_tokens(line: &str, a: &str, req_ws: bool, b: &str, ignore_case: bool) -> bool {
    let hay = if ignore_case {
        line.to_ascii_lowercase()
    } else {
        line.to_string()
    };
    let a_pat = if ignore_case {
        a.to_ascii_lowercase()
    } else {
        a.to_string()
    };
    let b_pat = if ignore_case {
        b.to_ascii_lowercase()
    } else {
        b.to_string()
    };
    let mut start = 0;
    while let Some(idx) = hay[start..].find(&a_pat) {
        let after = start + idx + a_pat.len();
        if starts_with_ws_then(&hay[after..], req_ws, &b_pat).is_some() {
            return true;
        }
        start += idx + 1;
    }
    false
}

fn match_three_tokens(
    line: &str,
    a: &str,
    req1: bool,
    b: &str,
    req2: bool,
    c: &str,
    ignore_case: bool,
) -> bool {
    let hay = if ignore_case {
        line.to_ascii_lowercase()
    } else {
        line.to_string()
    };
    let a_pat = if ignore_case {
        a.to_ascii_lowercase()
    } else {
        a.to_string()
    };
    let b_pat = if ignore_case {
        b.to_ascii_lowercase()
    } else {
        b.to_string()
    };
    let c_pat = if ignore_case {
        c.to_ascii_lowercase()
    } else {
        c.to_string()
    };
    let mut start = 0;
    while let Some(idx) = hay[start..].find(&a_pat) {
        let after_a = start + idx + a_pat.len();
        if let Some(rel_b) = starts_with_ws_then(&hay[after_a..], req1, &b_pat) {
            let after_b = after_a + rel_b;
            if starts_with_ws_then(&hay[after_b..], req2, &c_pat).is_some() {
                return true;
            }
        }
        start += idx + 1;
    }
    false
}

fn scan_lines(files: &[(String, String)], pred: impl Fn(&str) -> bool) -> Vec<MatchHit> {
    let mut hits = Vec::new();
    for (rel, content) in files {
        for (idx, line) in content.lines().enumerate() {
            if pred(line) {
                hits.push(MatchHit {
                    path: rel.clone(),
                    line: idx + 1,
                    text: line.to_string(),
                });
            }
        }
    }
    hits
}

/// Run the full `sexos_pipeline.sh` ABI/PKRU/FSM source guard.
/// When `run_optional_cargo_check` is true, also executes the best-effort
/// `[6/6] cargo check --locked -p sex-pdx --target x86_64-unknown-none`.
pub fn run_pipeline_guard(root: &Path, run_optional_cargo_check: bool) -> Result<(), String> {
    println!("[SEXOS PIPELINE] ABI/PKRU/FSM guard start");

    let contract = root.join("sexos_contract.toml");
    if !contract.is_file() {
        return Err("[FAIL] missing contract file: sexos_contract.toml".to_string());
    }

    // Load all UTF-8-eligible source files once (skip binary files containing NUL bytes,
    // matching `rg` default binary-file skipping).
    let file_paths = collect_scan_files(root);
    let mut loaded: Vec<(String, String)> = Vec::with_capacity(file_paths.len());
    for (rel, path) in file_paths {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        loaded.push((rel, text));
    }

    let check_no_matches = |label: &str, pred: &dyn Fn(&str) -> bool| -> Result<(), String> {
        let hits = scan_lines(&loaded, pred);
        if !hits.is_empty() {
            eprintln!("[FAIL] {label}");
            for h in &hits {
                eprintln!("{}:{}:{}", h.path, h.line, h.text);
            }
            return Err(format!("[FAIL] {label}"));
        }
        println!("[PASS] {label}");
        Ok(())
    };

    let check_has_match =
        |label: &str, pat_desc: &str, pred: &dyn Fn(&str) -> bool| -> Result<(), String> {
            let hits = scan_lines(&loaded, pred);
            if hits.is_empty() {
                return Err(format!("[FAIL] {label} (pattern missing: {pat_desc})"));
            }
            println!("[PASS] {label}");
            Ok(())
        };

    println!("[1/6] forbid legacy listen ABI");
    check_no_matches("No PdxListenResult in live code", &|line| {
        // Contains uppercase -> case-sensitive under rg -S
        line.contains("PdxListenResult")
    })?;

    println!("[2/6] forbid r9 in IPC surfaces");
    check_no_matches("No r9 register use in kernel or sex-pdx", &|line| {
        // All lowercase -> case-insensitive under rg -S:
        // in\("r9"\)|let\s+r9\s*=|regs\.r9
        let lower = line.to_ascii_lowercase();
        lower.contains("in(\"r9\")")
            || lower.contains("regs.r9")
            || match_three_tokens(&lower, "let", true, "r9", false, "=", false)
    })?;

    println!("[3/6] forbid struct pointer IPC return marshalling");
    check_no_matches("No pointer-marshalled IPC response structs", &|line| {
        // Has uppercase (`PdxResponse`) -> case-sensitive under rg -S:
        // \*mut\s+sex_pdx::PdxResponse|resp_ptr\s*=\s*r9
        match_two_tokens(line, "*mut", true, "sex_pdx::PdxResponse", false)
            || match_three_tokens(line, "resp_ptr", false, "=", false, "r9", false)
    })?;

    println!("[4/6] enforce register return contract presence");
    check_has_match(
        "Kernel sets RSI value return for pdx_call",
        "regs\\.rsi\\s*=\\s*value",
        &|line| match_three_tokens(line, "regs.rsi", false, "=", false, "value", true),
    )?;
    check_has_match(
        "sex-pdx pdx_call lateout status (RAX)",
        "lateout\\(\"rax\"\\)\\s*status",
        &|line| match_two_tokens(line, "lateout(\"rax\")", false, "status", true),
    )?;
    check_has_match(
        "sex-pdx pdx_call lateout value (RSI)",
        "lateout\\(\"rsi\"\\)\\s*value",
        &|line| match_two_tokens(line, "lateout(\"rsi\")", false, "value", true),
    )?;

    println!("[5/6] enforce listen-path register decode presence");
    check_has_match(
        "sex-pdx listen syscall number present",
        "in\\(\"rax\"\\)\\s*28u64",
        &|line| match_two_tokens(line, "in(\"rax\")", false, "28u64", true),
    )?;
    check_has_match(
        "sex-pdx listen lateout type_id (RAX)",
        "lateout\\(\"rax\"\\)\\s*type_id",
        &|line| match_two_tokens(line, "lateout(\"rax\")", false, "type_id", true),
    )?;
    check_has_match(
        "sex-pdx listen lateout caller_pd (RSI)",
        "lateout\\(\"rsi\"\\)\\s*caller_pd",
        &|line| match_two_tokens(line, "lateout(\"rsi\")", false, "caller_pd", true),
    )?;
    check_has_match(
        "kernel syscall-28 has no response pointer write path",
        "28\\s*=>\\s*\\{",
        &|line| match_three_tokens(line, "28", false, "=>", false, "{", true),
    )?;

    println!("[6/6] optional build gate (best-effort in host env)");
    if run_optional_cargo_check {
        match os::run_tool_combined(
            "cargo",
            &[
                "check",
                "--locked",
                "-p",
                "sex-pdx",
                "--target",
                "x86_64-unknown-none",
            ],
            root,
            &[],
            &[],
        ) {
            Ok((0, _)) => {
                println!("[PASS] cargo check -p sex-pdx --target x86_64-unknown-none");
            }
            Ok((_, out)) => {
                println!("[WARN] cargo check -p sex-pdx failed in current env");
                for line in String::from_utf8_lossy(&out).lines().take(60) {
                    println!("{line}");
                }
            }
            Err(e) => {
                println!("[WARN] cargo check -p sex-pdx failed in current env: {e}");
            }
        }
    }

    println!("[SEXOS PIPELINE] guard complete");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_guard_passes_on_real_repo() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        run_pipeline_guard(&repo, false).expect("pipeline guard must pass on repo");
    }
}
