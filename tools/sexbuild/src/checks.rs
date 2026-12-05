// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust ports of the three pre-compile verification gates:
//! 1. `scripts/check_architectural_truth.py` (`check_architectural_truth`)
//! 2. `scripts/check_nonunix_target.py` (`check_nonunix_target`)
//! 3. `scripts/check_tls_platform.py` (`check_tls_platform`)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::json::{parse_json_string_literal, parse_str_unique, JsonValue, Object};
use crate::os;
use crate::sha256::sha256_hex;
use crate::toml::{parse_str as parse_toml, Table, Value as TomlValue};

// ═════════════════════════════════════════════════════════════════════════════
// 1. Port of `scripts/check_architectural_truth.py`
// ═════════════════════════════════════════════════════════════════════════════

const SUBSYSTEMS: &[&str] = &[
    "architecture",
    "pdx",
    "scheduler",
    "memory",
    "diskfs",
    "uiir",
];
const CORE_INVARIANTS: &[&str] = &[
    "GLOBAL_VAS_ADDRESSING",
    "PDX_SOLE_AUTHORITY",
    "PKU_ENFORCEMENT_ONLY",
    "CAPABILITY_GENESIS",
    "NO_AMBIENT_AUTHORITY",
    "DETERMINISTIC_REPLAY",
    "EPOCH_COMMIT",
    "NO_PER_PROCESS_TABLES",
    "USERLAND_MEMORY_AUTHORITY",
    "CAUSAL_DOMAIN_ORDER",
];

#[derive(Debug, Clone)]
pub struct CheckDef {
    pub id: String,
    pub kind: String,
    pub argv: Vec<String>,
    pub scope: String,
}

#[derive(Debug, Clone)]
pub struct InvariantDef {
    pub id: String,
    pub status: String,
    pub depends_on: Vec<String>,
}

#[derive(Debug)]
pub struct LoadedTruthSpecs {
    pub checks: Vec<CheckDef>,
    pub invariants: BTreeMap<String, InvariantDef>,
    pub bindings: BTreeSet<String>,
}

fn nonempty_json_str(v: Option<&JsonValue>) -> Option<&str> {
    let s = v?.as_str()?;
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

fn require_exact_keys(obj: &Object, expected: &[&str], label: &str) -> Result<(), String> {
    let actual: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
    let exp: BTreeSet<&str> = expected.iter().copied().collect();
    if actual != exp {
        return Err(format!("{label}: wrong fields"));
    }
    Ok(())
}

fn require_string_list(
    v: Option<&JsonValue>,
    label: &str,
    allow_empty: bool,
) -> Result<Vec<String>, String> {
    let arr = v
        .and_then(JsonValue::as_array)
        .ok_or_else(|| format!("{label}: expected list"))?;
    if !allow_empty && arr.is_empty() {
        return Err(format!("{label}: empty"));
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = BTreeSet::new();
    for item in arr {
        let Some(s) = nonempty_json_str(Some(item)) else {
            return Err(format!("{label}: invalid string"));
        };
        if !seen.insert(s.to_string()) {
            return Err(format!("{label}: duplicates"));
        }
        out.push(s.to_string());
    }
    Ok(out)
}

fn valid_check_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

pub fn load_truth_specs(root: &Path) -> Result<LoadedTruthSpecs, String> {
    let spec_dir = root.join("spec");
    if !spec_dir.is_dir() {
        return Err("expected exactly six subsystem specs".to_string());
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(&spec_dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("sexspec"))
        .collect();
    paths.sort();

    let stems: BTreeSet<String> = paths
        .iter()
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(String::from))
        .collect();
    let expected_subsystems: BTreeSet<String> =
        SUBSYSTEMS.iter().map(|s| (*s).to_string()).collect();
    if stems != expected_subsystems || paths.len() != SUBSYSTEMS.len() {
        return Err("expected exactly six subsystem specs".to_string());
    }

    let mut docs: BTreeMap<String, Object> = BTreeMap::new();
    let mut bindings = BTreeSet::new();

    for path in &paths {
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let doc_val = parse_str_unique(&raw)?;
        let doc = doc_val
            .as_object()
            .ok_or_else(|| format!("{}: expected object", path.display()))?
            .clone();

        if stem == "architecture" {
            require_exact_keys(
                &doc,
                &[
                    "schema_version",
                    "subsystem",
                    "invariants",
                    "transitions",
                    "constitution",
                    "state_model",
                    "checks",
                ],
                &path.display().to_string(),
            )?;
        } else {
            require_exact_keys(
                &doc,
                &["schema_version", "subsystem", "invariants", "transitions"],
                &path.display().to_string(),
            )?;
        }
        if doc.get("schema_version") != Some(&JsonValue::Int(1)) {
            return Err(format!(
                "{}: unsupported schema",
                path.file_name().unwrap().to_string_lossy()
            ));
        }
        if doc.get("subsystem").and_then(JsonValue::as_str) != Some(stem.as_str()) {
            return Err(format!(
                "{}: subsystem mismatch",
                path.file_name().unwrap().to_string_lossy()
            ));
        }
        if doc
            .get("invariants")
            .and_then(JsonValue::as_array)
            .is_none_or(|a| a.is_empty())
        {
            return Err(format!(
                "{}: missing obligations",
                path.file_name().unwrap().to_string_lossy()
            ));
        }
        if doc
            .get("transitions")
            .and_then(JsonValue::as_array)
            .is_none()
        {
            return Err(format!(
                "{}: transitions not a list",
                path.file_name().unwrap().to_string_lossy()
            ));
        }
        bindings.insert(format!("spec/{stem}.sexspec"));
        docs.insert(stem, doc);
    }

    let arch = &docs["architecture"];
    let constitution = arch
        .get("constitution")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| "constitution: expected object".to_string())?;
    require_exact_keys(constitution, &["path", "sha256"], "constitution")?;
    if constitution.get("path").and_then(JsonValue::as_str) != Some("ARCHITECTURE.md") {
        return Err("wrong constitutional authority".to_string());
    }
    let const_file = os::resolve_repo_file(root, "ARCHITECTURE.md")?;
    let const_bytes = fs::read(&const_file).map_err(|e| e.to_string())?;
    if Some(sha256_hex(&const_bytes).as_str())
        != constitution.get("sha256").and_then(JsonValue::as_str)
    {
        return Err(
            "constitution changed: review obligations before updating its pinned SHA-256"
                .to_string(),
        );
    }
    bindings.insert("ARCHITECTURE.md".to_string());

    let state_model = arch
        .get("state_model")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| "state model: expected object".to_string())?;
    require_exact_keys(
        state_model,
        &["equation", "state", "input", "capability_graph", "boundary"],
        "state model",
    )?;
    if state_model.get("equation").and_then(JsonValue::as_str) != Some("S[n+1] = T(S[n], I[n], C)")
    {
        return Err("transition equation changed".to_string());
    }
    let expected_boundary = vec![
        JsonValue::String("snapshot".to_string()),
        JsonValue::String("transform".to_string()),
        JsonValue::String("swap".to_string()),
        JsonValue::String("commit".to_string()),
    ];
    if state_model.get("boundary").and_then(JsonValue::as_array)
        != Some(expected_boundary.as_slice())
    {
        return Err("epoch boundary order changed".to_string());
    }
    for k in ["state", "input", "capability_graph"] {
        if nonempty_json_str(state_model.get(k)).is_none() {
            return Err(format!("state model: missing {k}"));
        }
    }

    let raw_checks = arch
        .get("checks")
        .and_then(JsonValue::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "missing check registry".to_string())?;

    let mut checks_vec = Vec::with_capacity(raw_checks.len());
    let mut check_ids = BTreeSet::new();
    for item in raw_checks {
        let chk = item
            .as_object()
            .ok_or_else(|| "check: expected object".to_string())?;
        require_exact_keys(chk, &["id", "kind", "argv", "scope"], "check")?;
        let Some(id) = nonempty_json_str(chk.get("id")) else {
            return Err("missing/duplicate check ID".to_string());
        };
        if !check_ids.insert(id.to_string()) {
            return Err("missing/duplicate check ID".to_string());
        }
        if !valid_check_id(id) {
            return Err("check ID must be a safe lowercase identifier".to_string());
        }
        let kind = chk.get("kind").and_then(JsonValue::as_str).unwrap_or("");
        if !matches!(kind, "static" | "host" | "runtime") {
            return Err("invalid check kind".to_string());
        }
        let Some(scope) = nonempty_json_str(chk.get("scope")) else {
            return Err("check must describe evidence limits".to_string());
        };
        let argv_arr = chk
            .get("argv")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "check must be a literal bash script invocation".to_string())?;
        if argv_arr.len() != 2 || argv_arr[0].as_str() != Some("bash") {
            return Err("check must be a literal bash script invocation".to_string());
        }
        let script = argv_arr[1]
            .as_str()
            .ok_or_else(|| "check must be a literal bash script invocation".to_string())?;
        os::resolve_repo_file(root, script)?;
        if !script.starts_with("scripts/") || !script.ends_with(".sh") {
            return Err("invalid gate path".to_string());
        }
        bindings.insert(script.to_string());
        checks_vec.push(CheckDef {
            id: id.to_string(),
            kind: kind.to_string(),
            argv: vec!["bash".to_string(), script.to_string()],
            scope: scope.to_string(),
        });
    }

    let mut invariants = BTreeMap::new();
    let mut references = Vec::new();
    let mut used_checks = BTreeSet::new();
    // Cache read source files so repeated anchors in the same file don't re-read disk
    let mut file_cache: BTreeMap<String, String> = BTreeMap::new();

    for (sub_name, doc) in &docs {
        for item in doc["invariants"].as_array().unwrap() {
            let inv = item
                .as_object()
                .ok_or_else(|| "invariant: expected object".to_string())?;
            require_exact_keys(
                inv,
                &[
                    "id",
                    "requirement",
                    "status",
                    "sources",
                    "checks",
                    "gaps",
                    "depends_on",
                ],
                "invariant",
            )?;
            let Some(id) = nonempty_json_str(inv.get("id")) else {
                return Err("missing/duplicate invariant ID".to_string());
            };
            if invariants.contains_key(id) {
                return Err("missing/duplicate invariant ID".to_string());
            }
            if nonempty_json_str(inv.get("requirement")).is_none() {
                return Err(format!("{id}: missing requirement"));
            }
            let status = inv.get("status").and_then(JsonValue::as_str).unwrap_or("");
            if !matches!(status, "open" | "partial") {
                return Err(format!("{id}: unsupported proof claim"));
            }
            let inv_checks = require_string_list(inv.get("checks"), &format!("{id} checks"), true)?;
            if (status == "partial") != (!inv_checks.is_empty()) {
                return Err(format!("{id}: status/check coverage mismatch"));
            }
            let _gaps = require_string_list(inv.get("gaps"), &format!("{id} gaps"), false)?;
            let deps =
                require_string_list(inv.get("depends_on"), &format!("{id} dependencies"), true)?;
            let sources = inv
                .get("sources")
                .and_then(JsonValue::as_array)
                .filter(|a| !a.is_empty())
                .ok_or_else(|| format!("{id}: no source anchors"))?;

            for src_val in sources {
                let src = src_val
                    .as_object()
                    .ok_or_else(|| "source: expected object".to_string())?;
                require_exact_keys(src, &["path", "anchor"], "source")?;
                let rel_path = nonempty_json_str(src.get("path"))
                    .ok_or_else(|| "empty source/check path".to_string())?;
                let anchor = nonempty_json_str(src.get("anchor"))
                    .ok_or_else(|| format!("{id}: empty source anchor"))?;
                if !file_cache.contains_key(rel_path) {
                    let target = os::resolve_repo_file(root, rel_path)?;
                    let content =
                        fs::read_to_string(&target).map_err(|e| format!("read {rel_path}: {e}"))?;
                    file_cache.insert(rel_path.to_string(), content);
                }
                if !file_cache[rel_path].contains(anchor) {
                    return Err(format!(
                        "{id}: missing source anchor {rel_path} :: {anchor}"
                    ));
                }
                bindings.insert(rel_path.to_string());
            }

            for dep in &deps {
                references.push((id.to_string(), dep.clone()));
            }
            for c in inv_checks {
                used_checks.insert(c);
            }
            invariants.insert(
                id.to_string(),
                InvariantDef {
                    id: id.to_string(),
                    status: status.to_string(),
                    depends_on: deps,
                },
            );
        }

        let mut events = BTreeSet::new();
        for tval in doc["transitions"].as_array().unwrap() {
            let tr = tval
                .as_object()
                .ok_or_else(|| "transition: expected object".to_string())?;
            require_exact_keys(
                tr,
                &["event", "preconditions", "effects", "forbidden", "checks"],
                "transition",
            )?;
            let Some(ev) = nonempty_json_str(tr.get("event")) else {
                return Err(format!("{sub_name}: missing/duplicate transition"));
            };
            if !events.insert(ev.to_string()) {
                return Err(format!("{sub_name}: missing/duplicate transition"));
            }
            for field in ["preconditions", "effects", "forbidden"] {
                require_string_list(tr.get(field), &format!("{sub_name}:{ev} {field}"), false)?;
            }
            let tchecks = require_string_list(tr.get("checks"), "transition checks", true)?;
            for c in tchecks {
                used_checks.insert(c);
            }
        }
    }

    let arch_inv_ids: BTreeSet<String> = docs["architecture"]["invariants"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i.get("id").and_then(JsonValue::as_str).map(String::from))
        .collect();
    for &core_id in CORE_INVARIANTS {
        if !arch_inv_ids.contains(core_id) {
            return Err("missing constitutional obligations".to_string());
        }
    }

    let unknown: Vec<_> = used_checks.difference(&check_ids).cloned().collect();
    if !unknown.is_empty() {
        return Err(format!("unknown check IDs: {unknown:?}"));
    }
    let orphaned: Vec<_> = check_ids.difference(&used_checks).cloned().collect();
    if !orphaned.is_empty() {
        return Err(format!("orphaned check IDs: {orphaned:?}"));
    }

    for (owner, dep) in &references {
        if !invariants.contains_key(dep) || dep == owner {
            return Err(format!("{owner}: invalid dependency {dep}"));
        }
    }

    // Cycle check via DFS
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    fn visit(
        id: &str,
        invariants: &BTreeMap<String, InvariantDef>,
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
    ) -> Result<(), String> {
        if visiting.contains(id) {
            return Err(format!("dependency cycle at {id}"));
        }
        if visited.contains(id) {
            return Ok(());
        }
        visiting.insert(id.to_string());
        for dep in &invariants[id].depends_on {
            visit(dep, invariants, visiting, visited)?;
        }
        visiting.remove(id);
        visited.insert(id.to_string());
        Ok(())
    }
    for id in invariants.keys() {
        visit(id, &invariants, &mut visiting, &mut visited)?;
    }

    Ok(LoadedTruthSpecs {
        checks: checks_vec,
        invariants,
        bindings,
    })
}

fn collect_truth_source_manifest(
    root: &Path,
    bindings: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut files = bindings.clone();
    files.insert("scripts/check_architectural_truth.py".to_string());
    files.insert("limine.cfg".to_string());
    if let Ok(rd) = fs::read_dir(root.join("scripts")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("py") {
                files.insert(format!(
                    "scripts/{}",
                    p.file_name().unwrap().to_string_lossy()
                ));
            }
        }
    }

    fn walk_source_dir(
        root: &Path,
        dir: &Path,
        include_all_files: bool,
        out: &mut BTreeSet<String>,
    ) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name();
            if name == "__pycache__" {
                continue;
            }
            if p.is_dir() {
                walk_source_dir(root, &p, include_all_files, out);
            } else if p.is_file() {
                let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
                if include_all_files || matches!(ext, "rs" | "py") {
                    if let Ok(rel) = p.strip_prefix(root) {
                        out.insert(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
    }

    for directory in [
        "kernel/src",
        "tests",
        "scripts/tests",
        "crates/sex-pdx/src",
        "servers/sexfiles/src",
        "servers/quil/src",
        "sex-rt/src",
        "sex-src/lib/libsys/src",
        "crates/sex-tls",
        "crates/sex-trust-config",
        "apps/sexdrive/src",
        "servers/sexusb/src",
        "servers/sexnet/src",
        "servers/sext/src",
        "apps/kaleidoscope/src",
        "apps/spindle/src",
        "servers/sexbell/src",
        "servers/silk-shell/src",
        "servers/linen/src",
        "servers/sexdisplay/src",
    ] {
        let d = root.join(directory);
        if d.is_dir() {
            walk_source_dir(root, &d, directory == "tests", &mut files);
        }
    }
    let fixtures = root.join("scripts/tests/fixtures");
    if fixtures.is_dir() {
        walk_source_dir(root, &fixtures, true, &mut files);
    }

    let vendor = root.join("vendor/embedded-tls-0.19.0");
    if vendor.join("UPSTREAM.toml").is_file() {
        files.insert("vendor/embedded-tls-0.19.0/UPSTREAM.toml".to_string());
        let up_text =
            fs::read_to_string(vendor.join("UPSTREAM.toml")).map_err(|e| e.to_string())?;
        let up = parse_toml(&up_text)?;
        if let Some(arr) = up.get("files").and_then(TomlValue::as_array) {
            let canon_vendor = fs::canonicalize(&vendor).map_err(|e| e.to_string())?;
            for entry in arr {
                if let Some(rel_p) = entry.get("path").and_then(TomlValue::as_str) {
                    let target = fs::canonicalize(vendor.join(rel_p))
                        .map_err(|_| "vendor host input escapes source".to_string())?;
                    if !target.starts_with(&canon_vendor) || !target.is_file() {
                        return Err("vendor host input escapes source".to_string());
                    }
                    files.insert(format!("vendor/embedded-tls-0.19.0/{rel_p}"));
                }
            }
        }
    }

    for name in [
        "Cargo.toml",
        "Cargo.lock",
        "apps/kaleidoscope/Cargo.toml",
        "crates/sex-tls/Cargo.toml",
        "crates/sex-trust-config/Cargo.toml",
        "sex-src/lib/libsys/Cargo.toml",
        "sexos_build_spec.toml",
        "x86_64-sex.json",
        "rust-toolchain.toml",
    ] {
        if root.join(name).is_file() {
            files.insert(name.to_string());
        }
    }

    let mut manifest = BTreeMap::new();
    for rel in files {
        let p = root.join(&rel);
        if p.is_file() {
            let bytes = fs::read(&p).map_err(|e| format!("read {rel}: {e}"))?;
            manifest.insert(rel, sha256_hex(&bytes));
        }
    }
    Ok(manifest)
}

/// Run the architectural truth inventory check (and optional `--run-host` sharded suite).
pub fn check_architectural_truth(
    root: &Path,
    run_host: bool,
    evidence_dir: Option<&Path>,
    shard: (usize, usize),
) -> Result<(), String> {
    if run_host && evidence_dir.is_none() {
        return Err("--run-host requires --evidence-dir".to_string());
    }
    let (shard_index, shard_count) = shard;
    if shard_count == 0 || shard_index >= shard_count {
        return Err("--shard must be I/N with 0 <= I < N".to_string());
    }

    let mut report = Object::new();
    report.insert("checks".to_string(), JsonValue::Array(Vec::new()));
    report.insert("inventory_valid".to_string(), JsonValue::Bool(false));
    report.insert(
        "run_status".to_string(),
        JsonValue::String("started".to_string()),
    );
    report.insert(
        "runtime_checks_executed".to_string(),
        JsonValue::Bool(false),
    );
    report.insert("system_proven".to_string(), JsonValue::Bool(false));

    let save_report = |rep: &Object| {
        if let Some(ev) = evidence_dir {
            let _ = fs::create_dir_all(ev);
            let tmp = ev.join(".report.json.tmp");
            let dst = ev.join("report.json");
            if fs::write(
                &tmp,
                JsonValue::Object(rep.clone()).to_pretty_string() + "\n",
            )
            .is_ok()
            {
                let _ = fs::rename(&tmp, &dst);
            }
        }
    };

    save_report(&report);

    let specs = match load_truth_specs(root) {
        Ok(s) => s,
        Err(err) => {
            report.insert(
                "run_status".to_string(),
                JsonValue::String("inventory_failed".to_string()),
            );
            report.insert("error".to_string(), JsonValue::String(err.clone()));
            save_report(&report);
            eprintln!("[architectural_truth.inventory] FAIL: {err}");
            return Err(err);
        }
    };

    let mut obligations_obj = Object::new();
    let mut open_count = 0usize;
    let mut partial_count = 0usize;
    for (k, inv) in &specs.invariants {
        if inv.status == "open" {
            open_count += 1;
        } else if inv.status == "partial" {
            partial_count += 1;
        }
        obligations_obj.insert(k.clone(), JsonValue::String(inv.status.clone()));
    }
    report.insert("inventory_valid".to_string(), JsonValue::Bool(true));
    report.insert(
        "obligations".to_string(),
        JsonValue::Object(obligations_obj),
    );

    let mut failed = false;
    if run_host {
        let ev = evidence_dir.unwrap();
        let initial_sources = collect_truth_source_manifest(root, &specs.bindings)?;
        let mut src_json = Object::new();
        for (k, v) in &initial_sources {
            src_json.insert(k.clone(), JsonValue::String(v.clone()));
        }
        report.insert("source_sha256".to_string(), JsonValue::Object(src_json));

        let mut check_rows = Vec::new();
        let mut host_pos = 0usize;
        for chk in &specs.checks {
            if chk.kind == "runtime" {
                continue;
            }
            let my_pos = host_pos;
            host_pos += 1;
            if my_pos % shard_count != shard_index {
                continue;
            }
            report.insert(
                "run_status".to_string(),
                JsonValue::String("running".to_string()),
            );
            report.insert(
                "active_check".to_string(),
                JsonValue::String(chk.id.clone()),
            );
            save_report(&report);

            let started = Instant::now();
            let args_refs: Vec<&str> = chk.argv[1..].iter().map(String::as_str).collect();
            let (rc, output, launch_err) =
                match os::run_tool_combined(&chk.argv[0], &args_refs, root, &[], &[]) {
                    Ok((code, out)) => (code, out, None),
                    Err(e) => {
                        let msg = e.to_string();
                        (127, format!("{msg}\n").into_bytes(), Some(msg))
                    }
                };
            let log_path = ev.join(format!("{}.log", chk.id));
            let _ = fs::write(&log_path, &output);

            let mut row = Object::new();
            row.insert(
                "argv".to_string(),
                JsonValue::Array(chk.argv.iter().cloned().map(JsonValue::String).collect()),
            );
            row.insert("exit_code".to_string(), JsonValue::Int(rc as i64));
            row.insert("id".to_string(), JsonValue::String(chk.id.clone()));
            row.insert("kind".to_string(), JsonValue::String(chk.kind.clone()));
            row.insert(
                "log".to_string(),
                JsonValue::String(log_path.display().to_string()),
            );
            row.insert("scope".to_string(), JsonValue::String(chk.scope.clone()));
            if let Some(le) = launch_err {
                row.insert("launch_error".to_string(), JsonValue::String(le));
            }
            check_rows.push(JsonValue::Object(row));
            report.insert("checks".to_string(), JsonValue::Array(check_rows.clone()));
            save_report(&report);

            println!(
                "[architectural_truth.check] {} {} {:.0}s",
                chk.id,
                if rc == 0 { "PASS" } else { "FAIL" },
                started.elapsed().as_secs_f64()
            );
            if rc != 0 {
                failed = true;
                let text = String::from_utf8_lossy(&output);
                let tail_start = text.len().saturating_sub(6000);
                eprintln!("{}", &text[tail_start..]);
            }
        }

        let drift: Vec<String> = match collect_truth_source_manifest(root, &specs.bindings) {
            Ok(final_sources) => {
                let all_keys: BTreeSet<&String> =
                    initial_sources.keys().chain(final_sources.keys()).collect();
                all_keys
                    .into_iter()
                    .filter(|k| initial_sources.get(*k) != final_sources.get(*k))
                    .cloned()
                    .collect()
            }
            Err(e) => vec![e],
        };
        report.insert(
            "sources_unchanged_during_checks".to_string(),
            JsonValue::Bool(drift.is_empty()),
        );
        report.insert(
            "source_drift".to_string(),
            JsonValue::Array(drift.iter().cloned().map(JsonValue::String).collect()),
        );
        if !drift.is_empty() {
            failed = true;
            eprintln!(
                "[architectural_truth.sources] FAIL changed during checks: {}",
                drift.join(", ")
            );
        }
    }

    report.remove("active_check");
    report.insert(
        "run_status".to_string(),
        JsonValue::String("complete".to_string()),
    );
    report.insert(
        "checks_passed".to_string(),
        if run_host {
            JsonValue::Bool(!failed)
        } else {
            JsonValue::Null
        },
    );
    save_report(&report);

    println!(
        "[architectural_truth.inventory] PASS obligations={} open={} partial={}",
        specs.invariants.len(),
        open_count,
        partial_count
    );
    println!(
        "[architectural_truth.system_proof] NOT_ESTABLISHED (inventory/host checks are scoped evidence)"
    );
    if failed {
        Err("architectural truth host checks failed".to_string())
    } else {
        Ok(())
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// 2. Port of `scripts/check_nonunix_target.py`
// ═════════════════════════════════════════════════════════════════════════════

const NONUNIX_SCOPE: &str = "Active x86_64-sex.json and pinned compiler default cfg only; legacy sex-src/targets is historical. No capability, containment, SMP, runtime or whole-workspace proof; downstream codegen overrides require separate checks.";

pub fn check_target_source_json(spec: &JsonValue) -> Vec<String> {
    let Some(obj) = spec.as_object() else {
        return vec!["target JSON must be an object".to_string()];
    };
    let mut errors = Vec::new();
    let expected: &[(&str, JsonValue)] = &[
        (
            "llvm-target",
            JsonValue::String("x86_64-unknown-none".to_string()),
        ),
        ("arch", JsonValue::String("x86_64".to_string())),
        ("target-endian", JsonValue::String("little".to_string())),
        ("target-pointer-width", JsonValue::Int(64)),
        ("target-c-int-width", JsonValue::Int(32)),
        ("os", JsonValue::String("none".to_string())),
        ("env", JsonValue::String(String::new())),
        ("target-family", JsonValue::Array(Vec::new())),
        ("rustc-abi", JsonValue::String("softfloat".to_string())),
        ("disable-redzone", JsonValue::Bool(true)),
        ("panic-strategy", JsonValue::String("abort".to_string())),
        ("relocation-model", JsonValue::String("static".to_string())),
        ("has-rpath", JsonValue::Bool(false)),
        ("executables", JsonValue::Bool(true)),
        ("linker-flavor", JsonValue::String("ld.lld".to_string())),
        ("linker", JsonValue::String("rust-lld".to_string())),
        ("code-model", JsonValue::String("kernel".to_string())),
    ];
    for (k, exp) in expected {
        if obj.get(*k) != Some(exp) {
            errors.push(format!("noncanonical target field: {k}"));
        }
    }
    match obj.get("features").and_then(JsonValue::as_str) {
        None => errors.push("missing target feature policy".to_string()),
        Some(features) => {
            let tokens: Vec<&str> = features.split(',').collect();
            let uniq: BTreeSet<&str> = tokens.iter().copied().collect();
            let valid_token = |t: &str| -> bool {
                let b = t.as_bytes();
                b.len() >= 2
                    && matches!(b[0], b'+' | b'-')
                    && b[1..]
                        .iter()
                        .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
            };
            if tokens.len() != uniq.len() || tokens.iter().any(|t| !valid_token(t)) {
                errors.push("malformed or duplicate target features".to_string());
            }
            for req in ["-mmx", "-sse", "-sse2", "+soft-float"] {
                if !uniq.contains(req) {
                    errors.push("missing scalar softfloat baseline".to_string());
                    break;
                }
            }
            if tokens
                .iter()
                .any(|t| t.starts_with("+sse") || t.starts_with("+avx"))
            {
                errors.push("enabled SSE/AVX target feature".to_string());
            }
        }
    }
    match obj.get("data-layout").and_then(JsonValue::as_str) {
        Some(dl) if dl.contains("n8:16:32:64") => {}
        _ => errors.push("missing 64-bit integer data layout".to_string()),
    }
    errors
}

pub fn check_compiler_cfg_text(text: &str) -> (Vec<String>, Object) {
    let mut errors = Vec::new();
    let mut flags = BTreeSet::new();
    let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let is_ident = |s: &str| -> bool {
        let b = s.as_bytes();
        !b.is_empty()
            && (b[0].is_ascii_alphabetic() || b[0] == b'_')
            && b[1..]
                .iter()
                .all(|&c| c.is_ascii_alphanumeric() || c == b'_')
    };

    for line in text.lines() {
        if is_ident(line) {
            flags.insert(line.to_string());
            continue;
        }
        if let Some((key, rest)) = line.split_once('=') {
            if is_ident(key) && rest.starts_with('"') && rest.ends_with('"') {
                match parse_json_string_literal(rest) {
                    Ok(val) => {
                        values.entry(key.to_string()).or_default().push(val);
                        continue;
                    }
                    Err(_) => {
                        errors.push("invalid compiler cfg value".to_string());
                        continue;
                    }
                }
            }
        }
        errors.push("malformed compiler cfg line".to_string());
    }

    for (key, exp) in [
        ("target_os", "none"),
        ("target_env", ""),
        ("target_arch", "x86_64"),
        ("target_pointer_width", "64"),
        ("target_endian", "little"),
        ("panic", "abort"),
    ] {
        if values.get(key).map(|v| v.as_slice()) != Some(&[exp.to_string()]) {
            errors.push(format!("compiler cfg mismatch: {key}"));
        }
    }
    if flags.contains("unix")
        || flags.contains("windows")
        || values.get("target_family").is_some_and(|f| !f.is_empty())
    {
        errors.push("compiler exposes an OS target family".to_string());
    }
    let mut features = values.get("target_feature").cloned().unwrap_or_default();
    features.sort();
    if features
        .iter()
        .any(|f| f.starts_with("sse") || f.starts_with("avx"))
    {
        errors.push("compiler enables SSE/AVX".to_string());
    }

    let vec_to_json = |opt: Option<&Vec<String>>| -> JsonValue {
        match opt {
            Some(v) => JsonValue::Array(v.iter().cloned().map(JsonValue::String).collect()),
            None => JsonValue::Null,
        }
    };
    let mut cfg_obj = Object::new();
    cfg_obj.insert("arch".to_string(), vec_to_json(values.get("target_arch")));
    cfg_obj.insert("env".to_string(), vec_to_json(values.get("target_env")));
    cfg_obj.insert(
        "families".to_string(),
        JsonValue::Array(
            values
                .get("target_family")
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(JsonValue::String)
                .collect(),
        ),
    );
    cfg_obj.insert(
        "features".to_string(),
        JsonValue::Array(features.into_iter().map(JsonValue::String).collect()),
    );
    cfg_obj.insert("os".to_string(), vec_to_json(values.get("target_os")));
    cfg_obj.insert(
        "pointer_width".to_string(),
        vec_to_json(values.get("target_pointer_width")),
    );
    cfg_obj.insert(
        "sha256".to_string(),
        JsonValue::String(sha256_hex(text.as_bytes())),
    );
    cfg_obj.insert("unix".to_string(), JsonValue::Bool(flags.contains("unix")));
    (errors, cfg_obj)
}

pub fn inspect_nonunix_target(
    root: &Path,
    cfg_override: Option<&str>,
    compiler_override: Option<&str>,
) -> Object {
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let target = canon_root.join("x86_64-sex.json");
    let mut errors = Vec::new();
    let mut report = Object::new();
    report.insert("ok".to_string(), JsonValue::Bool(false));
    report.insert(
        "scope".to_string(),
        JsonValue::String(NONUNIX_SCOPE.to_string()),
    );
    report.insert(
        "target".to_string(),
        JsonValue::String(target.display().to_string()),
    );

    let mut run = || -> Result<(), String> {
        let raw = fs::read(&target).map_err(|e| format!("OSError: {e}"))?;
        report.insert(
            "target_sha256".to_string(),
            JsonValue::String(sha256_hex(&raw)),
        );
        let raw_str = String::from_utf8(raw).map_err(|e| format!("ValueError: {e}"))?;
        let parsed = parse_str_unique(&raw_str).map_err(|e| format!("ValueError: {e}"))?;
        errors.extend(check_target_source_json(&parsed));

        let tc_text = fs::read_to_string(canon_root.join("rust-toolchain.toml"))
            .map_err(|e| format!("OSError: {e}"))?;
        let tc = parse_toml(&tc_text).map_err(|e| format!("ValueError: {e}"))?;
        let channel = tc
            .get("toolchain")
            .and_then(|t| t.get("channel"))
            .and_then(TomlValue::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "ValueError: missing pinned toolchain channel".to_string())?;
        report.insert(
            "toolchain".to_string(),
            JsonValue::String(channel.to_string()),
        );

        if errors.is_empty() {
            let target_str = target.display().to_string();
            let cmd = [
                "rustc",
                "-Z",
                "unstable-options",
                "--print",
                "cfg",
                "--target",
                &target_str,
            ];
            let cfg_out = match cfg_override {
                Some(s) => s.to_string(),
                None => {
                    let out = os::run_tool_capture(
                        cmd[0],
                        &cmd[1..],
                        &canon_root,
                        &[],
                        &["RUSTUP_TOOLCHAIN"],
                    )
                    .map_err(|e| format!("SubprocessError: {e}"))?;
                    if !out.success() {
                        return Err(format!(
                            "SubprocessError: rustc --print cfg exited {}",
                            out.status_code
                        ));
                    }
                    out.stdout_utf8_lossy()
                }
            };
            let comp_out = match compiler_override {
                Some(s) => s.to_string(),
                None => {
                    let out = os::run_tool_capture(
                        "rustc",
                        &["--version", "--verbose"],
                        &canon_root,
                        &[],
                        &["RUSTUP_TOOLCHAIN"],
                    )
                    .map_err(|e| format!("SubprocessError: {e}"))?;
                    if !out.success() {
                        return Err(format!(
                            "SubprocessError: rustc --version exited {}",
                            out.status_code
                        ));
                    }
                    out.stdout_utf8_lossy()
                }
            };
            if comp_out.trim().is_empty() {
                errors.push("missing compiler identity".to_string());
            }
            let (cfg_errs, cfg_obj) = check_compiler_cfg_text(&cfg_out);
            errors.extend(cfg_errs);
            report.insert(
                "command".to_string(),
                JsonValue::Array(
                    cmd.iter()
                        .map(|s| JsonValue::String((*s).to_string()))
                        .collect(),
                ),
            );
            report.insert(
                "compiler".to_string(),
                JsonValue::String(comp_out.trim().to_string()),
            );
            report.insert("cfg".to_string(), JsonValue::Object(cfg_obj));
        }
        Ok(())
    };

    if let Err(e) = run() {
        errors.push(e);
    }
    report.insert("ok".to_string(), JsonValue::Bool(errors.is_empty()));
    report.insert(
        "errors".to_string(),
        JsonValue::Array(errors.into_iter().map(JsonValue::String).collect()),
    );
    report
}

pub fn check_nonunix_target(root: &Path) -> Result<(), String> {
    let rep = inspect_nonunix_target(root, None, None);
    let ok = rep.get("ok").and_then(JsonValue::as_bool) == Some(true);
    println!("{}", JsonValue::Object(rep).to_pretty_string());
    if ok {
        Ok(())
    } else {
        Err("check_nonunix_target failed".to_string())
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// 3. Port of `scripts/check_tls_platform.py`
// ═════════════════════════════════════════════════════════════════════════════

const TLS_SCOPE: &str = "Dependency metadata, effective bare-metal Cargo graph and declared scalar backend flags only. No instruction-level crypto, certificate trust, entropy quality, runtime enforcement or authenticated-connection proof.";

const TLS_PINS: &[(&str, &str)] = &[
    ("embedded-tls", "0.19.0"),
    ("embedded-io", "0.7.1"),
    ("embedded-io-async", "0.7.0"),
    ("rand_chacha", "0.3.1"),
    ("rand_core", "0.6.4"),
    ("sha2", "0.10.9"),
    ("p256", "0.13.2"),
    ("webpki", "0.103.16"),
    ("rustls-pki-types", "1.14.0"),
];

const TLS_OPEN_WEB: &[(&str, &str)] = &[
    ("rsa", "0.9.8"),
    ("p384", "0.13.1"),
    ("webpki-roots", "1.0.4"),
    ("rustls", "0.23.46"),
    ("aes-gcm", "0.10.3"),
    ("chacha20poly1305", "0.10.1"),
    ("hmac", "0.12.1"),
    ("fiat-crypto", "0.2.9"),
];

const TLS_VENDOR: &str = "vendor/embedded-tls-0.19.0";
const VENDOR_PROVENANCE_SHA256: &str =
    "7f2667fe7ac3587045b8a22b843eb7412afd562f212e4d7c7ba3cd690b50a4c9";
const VENDOR_MANIFEST_SHA256: &str =
    "716f06505dab9054a1438a69b8848bdf7a390f652eda1c7435fbea87ddba525c";
const UPSTREAM_MANIFEST_SHA256: &str =
    "2a061a6ea8ef71879f5e4985cb453c1a5f83fc18419f8d4884bb5f4e1f9a6c7a";
const UPSTREAM_ARCHIVE_SHA256: &str =
    "6ff3c16c9cedcab3ef5c79fd46349152adbb98f997b937cb1ead7655f5c07e43";

const BLOCKED_PKGS: &[&str] = &[
    "libc",
    "getrandom",
    "rand_os",
    "rustix",
    "nix",
    "ring",
    "openssl",
    "openssl-sys",
    "native-tls",
    "rustls-native-certs",
    "security-framework",
    "security-framework-sys",
    "schannel",
    "winapi",
    "wasi",
    "wasip2",
    "wasip3",
    "r-efi",
    "linux-raw-sys",
    "redox_syscall",
    "relibc",
];

pub fn check_tls_manifests(
    tls: &Table,
    workspace: &Table,
    app: &Table,
    trust: Option<&Table>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut deps = tls
        .get("dependencies")
        .and_then(TomlValue::as_table)
        .cloned()
        .unwrap_or_default();

    for &(name, ver) in TLS_OPEN_WEB {
        let Some(TomlValue::Table(dep)) = deps.remove(name) else {
            errors.push(format!("noncanonical open-web dependency policy: {name}"));
            continue;
        };
        let mut exp = Table::new();
        exp.insert("version".to_string(), TomlValue::String(format!("={ver}")));
        exp.insert("optional".to_string(), TomlValue::Bool(true));
        exp.insert("default-features".to_string(), TomlValue::Bool(false));
        let features: &[&str] = match name {
            "rsa" => &["sha2"],
            "p384" => &["ecdsa"],
            "rustls" => &["tls12"],
            "aes-gcm" => &["aes"],
            _ => &[],
        };
        if !features.is_empty() {
            exp.insert(
                "features".to_string(),
                TomlValue::Array(
                    features
                        .iter()
                        .map(|feature| TomlValue::String((*feature).to_string()))
                        .collect(),
                ),
            );
        }
        if dep != exp {
            errors.push(format!("noncanonical open-web dependency policy: {name}"));
        }
    }

    let mut exp_open_web: Vec<TomlValue> = TLS_OPEN_WEB
        .iter()
        .map(|(n, _)| TomlValue::String(format!("dep:{n}")))
        .collect();
    exp_open_web.push(TomlValue::String("p384/ecdh".to_string()));
    exp_open_web.push(TomlValue::String("p256/ecdh".to_string()));
    let mut exp_features = Table::new();
    exp_features.insert("open-web".to_string(), TomlValue::Array(exp_open_web));
    let actual_features = tls
        .get("features")
        .and_then(TomlValue::as_table)
        .cloned()
        .unwrap_or_default();
    if actual_features != exp_features {
        errors.push(
            "open-web must be the only TLS feature and only add its reviewed dependencies"
                .to_string(),
        );
    }

    let expected_keys: BTreeSet<String> = TLS_PINS
        .iter()
        .map(|(n, _)| (*n).to_string())
        .chain(["sex-trust-config".to_string(), "sex-http".to_string()])
        .collect();
    let actual_keys: BTreeSet<String> = deps.keys().cloned().collect();
    if actual_keys != expected_keys {
        errors.push("TLS direct dependency set changed; review backend policy".to_string());
    }

    for &(name, ver) in TLS_PINS {
        let Some(TomlValue::Table(dep)) = deps.get(name) else {
            errors.push(format!("missing explicit TLS dependency policy: {name}"));
            continue;
        };
        let mut exp = Table::new();
        exp.insert("version".to_string(), TomlValue::String(format!("={ver}")));
        exp.insert("default-features".to_string(), TomlValue::Bool(false));
        if name == "sha2" {
            exp.insert(
                "features".to_string(),
                TomlValue::Array(vec![TomlValue::String("force-soft".to_string())]),
            );
        } else if name == "p256" {
            exp.insert(
                "features".to_string(),
                TomlValue::Array(vec![TomlValue::String("ecdsa".to_string())]),
            );
        }
        if name == "webpki" {
            exp.insert(
                "package".to_string(),
                TomlValue::String("rustls-webpki".to_string()),
            );
        }
        if name == "embedded-tls" {
            exp.insert(
                "path".to_string(),
                TomlValue::String(format!("../../{TLS_VENDOR}")),
            );
        }
        if *dep != exp {
            errors.push(format!("noncanonical TLS dependency policy: {name}"));
        }
    }

    for (name, rel) in [
        ("sex-trust-config", "../sex-trust-config"),
        ("sex-http", "../sex-http"),
    ] {
        let mut exp = Table::new();
        exp.insert("path".to_string(), TomlValue::String(rel.to_string()));
        if deps.get(name) != Some(&TomlValue::Table(exp)) {
            errors.push(format!("noncanonical local TLS policy dependency: {name}"));
        }
    }

    let members: Vec<&str> = workspace
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(TomlValue::as_array)
        .map(|a| a.iter().filter_map(TomlValue::as_str).collect())
        .unwrap_or_default();
    for m in [
        "crates/sex-tls",
        "crates/sex-trust-config",
        "crates/sex-http",
    ] {
        if !members.contains(&m) {
            errors.push(format!("TLS policy crate missing from workspace: {m}"));
        }
    }

    if let Some(t) = trust {
        let pkg = t.get("package").and_then(TomlValue::as_table);
        let name_ok =
            pkg.and_then(|p| p.get("name")).and_then(TomlValue::as_str) == Some("sex-trust-config");
        let ver_ok = pkg
            .and_then(|p| p.get("version"))
            .and_then(TomlValue::as_str)
            == Some("0.1.0");
        let extra = [
            "dependencies",
            "build-dependencies",
            "target",
            "features",
            "patch",
            "replace",
        ]
        .iter()
        .any(|k| match t.get(*k) {
            None => false,
            Some(TomlValue::Table(m)) => !m.is_empty(),
            Some(TomlValue::Array(a)) => !a.is_empty(),
            Some(_) => true,
        });
        if !name_ok || !ver_ok || extra {
            errors.push(
                "immutable trust config must have no provider dependencies or features".to_string(),
            );
        }
    }

    let mut exp_app_tls = Table::new();
    exp_app_tls.insert(
        "path".to_string(),
        TomlValue::String("../../crates/sex-tls".to_string()),
    );
    if app.get("dependencies").and_then(|d| d.get("sex-tls"))
        != Some(&TomlValue::Table(exp_app_tls))
    {
        errors.push("Kaleidoscope must consume the reviewed workspace TLS crate".to_string());
    }

    if tls
        .get("target")
        .is_some_and(|v| v.as_table().is_none_or(|t| !t.is_empty()))
    {
        errors.push("unreviewed target-specific TLS dependencies".to_string());
    }

    if let Some(patch_val) = workspace.get("patch") {
        let (p1, p2) = build_reviewed_workspace_patches();
        if *patch_val != p1 && *patch_val != p2 {
            errors.push(
                "workspace dependency replacement needs TLS policy review: patch".to_string(),
            );
        }
    }
    if workspace.get("replace").is_some() {
        errors
            .push("workspace dependency replacement needs TLS policy review: replace".to_string());
    }
    errors
}

fn build_reviewed_workspace_patches() -> (TomlValue, TomlValue) {
    let path_dep = |p: &str| -> TomlValue {
        let mut t = Table::new();
        t.insert("path".to_string(), TomlValue::String(p.to_string()));
        TomlValue::Table(t)
    };
    let git_dep = |url: &str, rev: &str| -> TomlValue {
        let mut t = Table::new();
        t.insert("git".to_string(), TomlValue::String(url.to_string()));
        t.insert("rev".to_string(), TomlValue::String(rev.to_string()));
        TomlValue::Table(t)
    };
    let mut crates_io = Table::new();
    for (k, p) in [
        ("pp-rs", "vendor/pp-rs-0.2.1"),
        ("virtio-drivers", "vendor/virtio-drivers-0.13.0"),
        ("acpi", "vendor/acpi-6.1.1"),
        ("ignore", "vendor/ignore-0.4.34"),
        ("console", "vendor/console-0.16.6"),
        ("path_abs", "vendor/path_abs-0.5.1"),
        ("clircle", "vendor/clircle-0.6.1"),
        ("keepass", "vendor/keepass-0.17.0"),
        ("rust-argon2", "vendor/rust-argon2-3.0.0"),
        ("filetime", "vendor/filetime-0.2.29"),
        ("tar", "vendor/tar-0.4.46"),
    ] {
        crates_io.insert(k.to_string(), path_dep(p));
    }
    crates_io.insert(
        "krilla".to_string(),
        git_dep(
            "https://github.com/storytold/craft-libs",
            "6e03f65bf45181db77ba6229716e6624db9eb25b",
        ),
    );
    for k in ["hayro-syntax", "hayro-interpret", "hayro-jbig2"] {
        crates_io.insert(
            k.to_string(),
            git_dep(
                "https://github.com/storytold/craft-libs",
                "9be9a63782298ab59cd9b7a42ee9cba4f42a5ccb",
            ),
        );
    }
    crates_io.insert(
        "linesweeper".to_string(),
        git_dep(
            "https://github.com/storytold/craft-libs",
            "481f66d287b2a06845f3667a19daf35f0fe958ed",
        ),
    );

    let mut crates_io_with_smoltcp = crates_io.clone();
    crates_io_with_smoltcp.insert("smoltcp".to_string(), path_dep("vendor/smoltcp-0.14.0"));

    // Sexport (github.com/xirtus/sexport) names these SexOS crates by git address;
    // inside this tree they are this tree's own. No TLS provider changes.
    let mut sexos = Table::new();
    for (k, p) in [("weft", "crates/weft"), ("sex-archive", "crates/sex-archive"), ("sex-fetch", "crates/sex-fetch")] {
        sexos.insert(k.to_string(), path_dep(p));
    }

    let mut p1 = Table::new();
    p1.insert("crates-io".to_string(), TomlValue::Table(crates_io));
    let mut p2 = Table::new();
    p2.insert(
        "crates-io".to_string(),
        TomlValue::Table(crates_io_with_smoltcp),
    );
    for p in [&mut p1, &mut p2] {
        p.insert("https://github.com/Xaebia/sexos".to_string(), TomlValue::Table(sexos.clone()));
    }
    (TomlValue::Table(p1), TomlValue::Table(p2))
}

/// POSIX `shlex.split` equivalent for Rustflags tokenization.
fn shlex_split(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            c if c.is_ascii_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            '\'' => {
                in_token = true;
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '\'' {
                        closed = true;
                        break;
                    }
                    cur.push(c);
                }
                if !closed {
                    return Err("unclosed single quote".to_string());
                }
            }
            '"' => {
                in_token = true;
                let mut closed = false;
                while let Some(c) = chars.next() {
                    if c == '"' {
                        closed = true;
                        break;
                    } else if c == '\\' {
                        let Some(nx) = chars.next() else {
                            return Err("trailing backslash".to_string());
                        };
                        if matches!(nx, '$' | '`' | '"' | '\\' | '\n') {
                            cur.push(nx);
                        } else {
                            cur.push('\\');
                            cur.push(nx);
                        }
                    } else {
                        cur.push(c);
                    }
                }
                if !closed {
                    return Err("unclosed double quote".to_string());
                }
            }
            '\\' => {
                in_token = true;
                let Some(nx) = chars.next() else {
                    return Err("trailing backslash".to_string());
                };
                cur.push(nx);
            }
            c => {
                in_token = true;
                cur.push(c);
            }
        }
    }
    if in_token {
        tokens.push(cur);
    }
    Ok(tokens)
}

pub fn check_tls_flags(spec: &Table) -> Vec<String> {
    let mut errors = Vec::new();
    let stages = spec
        .get("stage")
        .and_then(TomlValue::as_array)
        .unwrap_or(&[]);
    for (stage_id, manifest, force) in [
        (
            "build_kaleidoscope",
            "apps/kaleidoscope/Cargo.toml",
            &["aes_force_soft", "polyval_force_soft"][..],
        ),
        (
            "build_sexnet",
            "servers/sexnet/Cargo.toml",
            &[
                "aes_force_soft",
                "polyval_force_soft",
                "chacha20_force_soft",
                "poly1305_force_soft",
            ][..],
        ),
    ] {
        let matching: Vec<&Table> = stages
            .iter()
            .filter_map(TomlValue::as_table)
            .filter(|s| s.get("id").and_then(TomlValue::as_str) == Some(stage_id))
            .collect();
        if matching.len() != 1 {
            errors.push(format!("missing or duplicate build stage: {stage_id}"));
            continue;
        }
        errors.extend(check_single_stage_flags(matching[0], manifest, force));
    }
    errors
}

fn check_single_stage_flags(stage: &Table, manifest: &str, force: &[&str]) -> Vec<String> {
    let mut errors = Vec::new();
    if stage.get("action").and_then(TomlValue::as_str) != Some("cargo_manifest")
        || stage.get("manifest").and_then(TomlValue::as_str) != Some(manifest)
    {
        errors.push(format!("unexpected build action or manifest: {manifest}"));
    }
    let rf_str = match stage.get("rustflags") {
        None => "",
        Some(TomlValue::String(s)) => s.as_str(),
        Some(_) => {
            errors.push(format!("malformed Rust flags: {manifest}"));
            return errors;
        }
    };
    let Ok(tokens) = shlex_split(rf_str) else {
        errors.push(format!("malformed Rust flags: {manifest}"));
        return errors;
    };
    let mut cfg = Vec::new();
    let mut codegen = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if matches!(tok.as_str(), "--cfg" | "-C" | "--codegen") {
            if i + 1 == tokens.len() {
                errors.push("missing Rust flag argument".to_string());
                break;
            }
            i += 1;
            if tok == "--cfg" {
                cfg.push(tokens[i].clone());
            } else {
                codegen.push(tokens[i].clone());
            }
        } else if let Some(rest) = tok.strip_prefix("--cfg=") {
            cfg.push(rest.to_string());
        } else if let Some(rest) = tok.strip_prefix("-C") {
            codegen.push(rest.to_string());
        } else if let Some(rest) = tok.strip_prefix("--codegen=") {
            codegen.push(rest.to_string());
        }
        i += 1;
    }
    for &name in force {
        if cfg.iter().filter(|x| x.as_str() == name).count() != 1 {
            errors.push(format!("missing or duplicate scalar crypto cfg: {name}"));
        }
    }
    for setting in &codegen {
        if setting.starts_with("target-cpu=") && setting != "target-cpu=generic" {
            errors.push("CPU override may enable an unpreserved vector backend".to_string());
        }
        if let Some(feats) = setting.strip_prefix("target-feature=") {
            if feats.split(',').any(|f| {
                ["+sse", "+avx", "+aes", "+pclmul", "+sha", "+mmx", "+fma"]
                    .iter()
                    .any(|p| f.starts_with(p))
            }) {
                errors.push("enabled vector/crypto instruction override".to_string());
            }
        }
    }
    errors
}

pub fn check_tls_vendor(root: &Path) -> Result<(Vec<String>, BTreeMap<String, String>), String> {
    let canon_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let base = canon_root.join(TLS_VENDOR);
    let mut errors = Vec::new();
    let mut inputs = BTreeMap::new();

    if os::is_symlink(&base).unwrap_or(true) || fs::canonicalize(&base).ok().as_ref() != Some(&base)
    {
        return Ok((
            vec!["TLS vendor path must be a canonical repository directory".to_string()],
            inputs,
        ));
    }
    let prov_path = base.join("UPSTREAM.toml");
    let raw = fs::read(&prov_path).map_err(|e| e.to_string())?;
    let prov_sha = sha256_hex(&raw);
    inputs.insert(format!("{TLS_VENDOR}/UPSTREAM.toml"), prov_sha.clone());
    if prov_sha != VENDOR_PROVENANCE_SHA256 {
        return Ok((
            vec!["TLS vendor provenance changed; explicit source review required".to_string()],
            inputs,
        ));
    }
    let prov_str = String::from_utf8(raw).map_err(|e| e.to_string())?;
    let prov = parse_toml(&prov_str)?;
    if prov.get("archive_sha256").and_then(TomlValue::as_str) != Some(UPSTREAM_ARCHIVE_SHA256)
        || prov.get("name").and_then(TomlValue::as_str) != Some("embedded-tls")
        || prov.get("version").and_then(TomlValue::as_str) != Some("0.19.0")
        || prov.get("original_members").and_then(TomlValue::as_i64) != Some(96)
        || prov.get("schema").and_then(TomlValue::as_i64) != Some(1)
    {
        errors.push("noncanonical TLS upstream provenance".to_string());
    }

    let mut expected = BTreeSet::new();
    expected.insert("UPSTREAM.toml".to_string());
    let mut originals = 0usize;
    if let Some(records) = prov.get("files").and_then(TomlValue::as_array) {
        for rec_val in records {
            let Some(rec) = rec_val.as_table() else {
                errors.push("noncanonical or duplicate TLS vendor source path".to_string());
                continue;
            };
            let name = rec.get("path").and_then(TomlValue::as_str).unwrap_or("");
            let rel = Path::new(name);
            if name.is_empty()
                || rel.is_absolute()
                || rel
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                || !expected.insert(name.to_string())
            {
                errors.push("noncanonical or duplicate TLS vendor source path".to_string());
                continue;
            }
            let path = base.join(rel);
            if os::is_symlink(&path).unwrap_or(true)
                || fs::canonicalize(&path).ok().as_ref() != Some(&path)
            {
                errors.push(format!("TLS vendor source symlink is not reviewed: {name}"));
                continue;
            }
            let payload = fs::read(&path).map_err(|e| e.to_string())?;
            let digest = sha256_hex(&payload);
            inputs.insert(format!("{TLS_VENDOR}/{name}"), digest.clone());
            if Some(digest.as_str()) != rec.get("sha256").and_then(TomlValue::as_str)
                || Some(payload.len() as i64) != rec.get("bytes").and_then(TomlValue::as_i64)
            {
                errors.push(format!(
                    "TLS vendor source differs from reviewed patch: {name}"
                ));
            }
            if rec.contains_key("upstream_sha256") {
                originals += 1;
            }
        }
    }

    let mut actual = BTreeSet::new();
    fn walk_vendor(base: &Path, dir: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
        for e in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let p = e.path();
            let ft = e.file_type().map_err(|e| e.to_string())?;
            if ft.is_symlink() || ft.is_file() {
                let rel = p
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel);
            } else if ft.is_dir() {
                walk_vendor(base, &p, out)?;
            }
        }
        Ok(())
    }
    walk_vendor(&base, &base, &mut actual)?;
    if actual != expected || originals != 96 {
        errors.push(
            "TLS vendor source closure changed; no extra or missing files allowed".to_string(),
        );
    }

    for (name, digest) in [
        ("Cargo.toml", VENDOR_MANIFEST_SHA256),
        ("Cargo.toml.upstream", UPSTREAM_MANIFEST_SHA256),
    ] {
        if inputs
            .get(&format!("{TLS_VENDOR}/{name}"))
            .map(String::as_str)
            != Some(digest)
        {
            errors.push(format!("TLS vendor manifest changed: {name}"));
        }
    }

    let effective =
        parse_toml(&fs::read_to_string(base.join("Cargo.toml")).map_err(|e| e.to_string())?)?;
    let mut original = parse_toml(
        &fs::read_to_string(base.join("Cargo.toml.upstream")).map_err(|e| e.to_string())?,
    )?;
    original.remove("test");
    original.remove("dev-dependencies");
    if effective != original {
        errors
            .push("TLS vendor normalization altered runtime dependencies or features".to_string());
    }
    Ok((errors, inputs))
}

pub fn check_tls_tree(output: &str, root: Option<&Path>) -> (Vec<String>, Object) {
    let mut errors = Vec::new();
    let mut packages: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let expected_vendor_loc = root.and_then(|r| fs::canonicalize(r.join(TLS_VENDOR)).ok());

    for raw_line in output.lines() {
        let line = raw_line.trim();
        let Some((pkg_part, after_name)) = line.split_once(" v") else {
            errors.push("malformed effective Cargo graph line".to_string());
            continue;
        };
        if pkg_part.is_empty()
            || !pkg_part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            errors.push("malformed effective Cargo graph line".to_string());
            continue;
        }
        let (ver, rest) = match after_name.split_once(' ') {
            Some((v, r)) => (v, r),
            None => (after_name, ""),
        };
        if ver.is_empty() {
            errors.push("malformed effective Cargo graph line".to_string());
            continue;
        }
        let (location, feat_raw) = if let Some(after_paren) = rest.strip_prefix('(') {
            match after_paren.split_once(')') {
                Some((loc, tail)) => (Some(loc), tail.trim()),
                None => {
                    errors.push("malformed effective Cargo graph line".to_string());
                    continue;
                }
            }
        } else {
            (None, rest.trim())
        };

        if pkg_part == "embedded-tls" {
            if let Some(ref exp_loc) = expected_vendor_loc {
                if location != Some(exp_loc.to_string_lossy().as_ref()) {
                    errors.push(
                        "effective TLS graph must use the exact reviewed vendor path".to_string(),
                    );
                }
            }
        }

        let cleaned = feat_raw.strip_suffix("(*)").unwrap_or(feat_raw).trim();
        let feats: BTreeSet<String> = cleaned
            .split(',')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();

        let entry = packages.entry(pkg_part.to_string()).or_default();
        entry.0.insert(ver.to_string());
        entry.1.extend(feats.iter().cloned());

        if BLOCKED_PKGS.contains(&pkg_part)
            || pkg_part.starts_with("windows-")
            || pkg_part.starts_with("aws-lc-")
            || pkg_part.starts_with("openssl-")
        {
            errors.push(format!(
                "OS or unreviewed crypto provider in effective graph: {pkg_part}"
            ));
        }
        if feats.iter().any(|f| {
            matches!(
                f.as_str(),
                "std" | "alloc" | "getrandom" | "os_rng" | "system-verification" | "native-certs"
            )
        }) {
            errors.push(format!(
                "OS/provider feature in effective graph: {pkg_part}"
            ));
        }
    }

    for (alias, ver) in TLS_PINS
        .iter()
        .copied()
        .chain([("sex-trust-config", "0.1.0")])
    {
        let pkg = if alias == "webpki" {
            "rustls-webpki"
        } else {
            alias
        };
        let mut exp_v = BTreeSet::new();
        exp_v.insert(ver.to_string());
        if packages.get(pkg).map(|p| &p.0) != Some(&exp_v) {
            errors.push(format!("effective dependency version mismatch: {pkg}"));
        }
    }
    if !packages.contains_key("sex-tls") {
        errors.push("missing TLS graph root".to_string());
    }

    let expected_effective: &[(&str, &[&str])] = &[
        ("embedded-tls", &[]),
        ("embedded-io", &[]),
        ("embedded-io-async", &[]),
        ("rand_chacha", &[]),
        ("rand_core", &[]),
        ("sha2", &["force-soft"]),
        ("rustls-webpki", &[]),
        ("rustls-pki-types", &[]),
        ("sex-trust-config", &[]),
        ("sex-http", &[]),
        ("sex-net-config", &[]),
        (
            "p256",
            &[
                "arithmetic",
                "digest",
                "ecdh",
                "ecdsa",
                "ecdsa-core",
                "sha2",
                "sha256",
            ],
        ),
    ];
    for &(pkg, feats) in expected_effective {
        let exp: BTreeSet<String> = feats.iter().map(|s| (*s).to_string()).collect();
        if packages.get(pkg).map(|p| &p.1) != Some(&exp) {
            errors.push(format!("unexpected effective provider features: {pkg}"));
        }
    }

    let mut summary = Object::new();
    for (name, (vers, feats)) in packages {
        let mut p = Object::new();
        p.insert(
            "features".to_string(),
            JsonValue::Array(feats.into_iter().map(JsonValue::String).collect()),
        );
        p.insert(
            "versions".to_string(),
            JsonValue::Array(vers.into_iter().map(JsonValue::String).collect()),
        );
        summary.insert(name, JsonValue::Object(p));
    }
    (errors, summary)
}

pub fn inspect_tls_platform(root: &Path, tree_override: Option<&str>) -> Object {
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut report = Object::new();
    report.insert("ok".to_string(), JsonValue::Bool(false));
    report.insert(
        "scope".to_string(),
        JsonValue::String(TLS_SCOPE.to_string()),
    );
    let mut errors = Vec::new();

    let mut run = || -> Result<(), String> {
        let paths = [
            "crates/sex-tls/Cargo.toml",
            "Cargo.toml",
            "apps/kaleidoscope/Cargo.toml",
            "sexos_build_spec.toml",
            "Cargo.lock",
            "x86_64-sex.json",
            "crates/sex-trust-config/Cargo.toml",
            "crates/sex-trust-config/src/lib.rs",
        ];
        let mut inputs = Object::new();
        let mut raw_texts = BTreeMap::new();
        for p in paths {
            let bytes = fs::read(canon_root.join(p)).map_err(|e| format!("OSError: {e}"))?;
            inputs.insert(p.to_string(), JsonValue::String(sha256_hex(&bytes)));
            raw_texts.insert(
                p,
                String::from_utf8(bytes).map_err(|e| format!("ValueError: {e}"))?,
            );
        }

        let tls_toml = parse_toml(&raw_texts["crates/sex-tls/Cargo.toml"])?;
        let ws_toml = parse_toml(&raw_texts["Cargo.toml"])?;
        let app_toml = parse_toml(&raw_texts["apps/kaleidoscope/Cargo.toml"])?;
        let spec_toml = parse_toml(&raw_texts["sexos_build_spec.toml"])?;
        let trust_toml = parse_toml(&raw_texts["crates/sex-trust-config/Cargo.toml"])?;

        errors.extend(check_tls_manifests(
            &tls_toml,
            &ws_toml,
            &app_toml,
            Some(&trust_toml),
        ));
        errors.extend(check_tls_flags(&spec_toml));
        let (vendor_errs, vendor_inputs) = check_tls_vendor(&canon_root)?;
        errors.extend(vendor_errs);
        for (k, v) in vendor_inputs {
            inputs.insert(k, JsonValue::String(v));
        }
        report.insert("inputs".to_string(), JsonValue::Object(inputs));

        if errors.is_empty() {
            let target_str = canon_root.join("x86_64-sex.json").display().to_string();
            let cmd = [
                "cargo",
                "tree",
                "--locked",
                "-p",
                "sex-tls",
                "--target",
                &target_str,
                "-e",
                "normal,build",
                "--prefix",
                "none",
                "--format",
                "{p} {f}",
            ];
            let tree_out = match tree_override {
                Some(s) => s.to_string(),
                None => {
                    let out = os::run_tool_capture(
                        cmd[0],
                        &cmd[1..],
                        &canon_root,
                        &[("CARGO_TERM_COLOR", "never")],
                        &["RUSTUP_TOOLCHAIN"],
                    )
                    .map_err(|e| format!("SubprocessError: {e}"))?;
                    if !out.success() {
                        return Err(format!(
                            "SubprocessError: cargo tree exited {}",
                            out.status_code
                        ));
                    }
                    out.stdout_utf8_lossy()
                }
            };
            let (tree_errs, pkgs) = check_tls_tree(&tree_out, Some(&canon_root));
            errors.extend(tree_errs);
            report.insert(
                "command".to_string(),
                JsonValue::Array(
                    cmd.iter()
                        .map(|s| JsonValue::String((*s).to_string()))
                        .collect(),
                ),
            );
            report.insert("packages".to_string(), JsonValue::Object(pkgs));
            report.insert(
                "graph_sha256".to_string(),
                JsonValue::String(sha256_hex(tree_out.as_bytes())),
            );
        }
        Ok(())
    };

    if let Err(e) = run() {
        errors.push(e);
    }
    report.insert("ok".to_string(), JsonValue::Bool(errors.is_empty()));
    report.insert(
        "errors".to_string(),
        JsonValue::Array(errors.into_iter().map(JsonValue::String).collect()),
    );
    report
}

pub fn check_tls_platform(root: &Path) -> Result<(), String> {
    let rep = inspect_tls_platform(root, None);
    let ok = rep.get("ok").and_then(JsonValue::as_bool) == Some(true);
    println!("{}", JsonValue::Object(rep).to_pretty_string());
    if ok {
        Ok(())
    } else {
        Err("check_tls_platform failed".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_three_checks_pass_on_real_repository() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        check_architectural_truth(&repo, false, None, (0, 1)).expect("truth inventory");
        check_nonunix_target(&repo).expect("nonunix target");
        check_tls_platform(&repo).expect("tls platform");
    }
}
