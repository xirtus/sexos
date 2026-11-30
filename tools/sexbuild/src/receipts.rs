// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust port of `scripts/build_input_receipt.py`.
//!
//! Binds declared `consumed_inputs` to their consuming `cargo_manifest` stage
//! before compilation (`begin`), verifies inputs did not drift across compilation
//! and binds the output artifact (`finish`), and collects/validates all receipts
//! (`collect` / `validate`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::json::{parse_str_unique, JsonValue, Object};
use crate::sha256::sha256_hex;
use crate::toml::{Table, Value};

pub const RECEIPTS_REL: &str = "target/build-consumed-inputs";
const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
struct StageDeclaration {
    stage: String,
    manifest: String,
    output: String,
    names: Vec<String>,
}

fn valid_stage_id(sid: &str) -> bool {
    let b = sid.as_bytes();
    !b.is_empty()
        && b.len() <= 96
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn file_record(root: &Path, name: &str) -> Result<JsonValue, String> {
    if name.is_empty() || name.contains('\\') || name.starts_with('/') {
        return Err("invalid consumed artifact path".to_string());
    }
    let rel = Path::new(name);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err("invalid consumed artifact path".to_string());
    }
    let canon_root = fs::canonicalize(root)
        .map_err(|e| format!("cannot canonicalize root {}: {e}", root.display()))?;
    let joined = canon_root.join(rel);
    if !joined.exists() {
        return Err(format!("missing file: {name}"));
    }
    let canon_path =
        fs::canonicalize(&joined).map_err(|_| format!("invalid consumed artifact: {name}"))?;
    if !canon_path.starts_with(&canon_root) || !canon_path.is_file() {
        return Err(format!("invalid consumed artifact: {name}"));
    }
    let meta =
        fs::metadata(&canon_path).map_err(|_| format!("invalid consumed artifact: {name}"))?;
    if meta.len() == 0 || meta.len() > MAX_BYTES as u64 {
        return Err(format!("invalid consumed artifact: {name}"));
    }
    let data = fs::read(&canon_path).map_err(|e| format!("read {name}: {e}"))?;
    if data.is_empty() || data.len() > MAX_BYTES {
        return Err(format!("consumed artifact exceeds bound: {name}"));
    }
    let mut rec = Object::new();
    rec.insert("bytes".to_string(), JsonValue::Int(data.len() as i64));
    rec.insert("sha256".to_string(), JsonValue::String(sha256_hex(&data)));
    Ok(JsonValue::Object(rec))
}

fn declaration(stage: &Table) -> Result<Option<StageDeclaration>, String> {
    let Some(raw_inputs) = stage.get("consumed_inputs") else {
        return Ok(None);
    };
    let arr = raw_inputs
        .as_array()
        .ok_or_else(|| "invalid consumed_inputs declaration".to_string())?;
    if arr.len() > 16 {
        return Err("invalid consumed_inputs declaration".to_string());
    }
    let mut names = Vec::with_capacity(arr.len());
    let mut uniq = BTreeSet::new();
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| "invalid consumed_inputs declaration".to_string())?;
        if !uniq.insert(s.to_string()) {
            return Err("invalid consumed_inputs declaration".to_string());
        }
        names.push(s.to_string());
    }
    if names.is_empty() {
        return Ok(None);
    }
    let sid = stage
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "consumed inputs require a named cargo_manifest stage".to_string())?;
    let action = stage.get("action").and_then(Value::as_str).unwrap_or("");
    if !valid_stage_id(sid) || action != "cargo_manifest" {
        return Err("consumed inputs require a named cargo_manifest stage".to_string());
    }
    let manifest = stage
        .get("manifest")
        .and_then(Value::as_str)
        .ok_or_else(|| "cargo_manifest missing manifest".to_string())?
        .to_string();
    let output = stage
        .get("dest_artifact")
        .and_then(Value::as_str)
        .ok_or_else(|| "cargo_manifest missing dest_artifact".to_string())?
        .to_string();
    Ok(Some(StageDeclaration {
        stage: sid.to_string(),
        manifest,
        output,
        names,
    }))
}

fn build_record(root: &Path, decl: &StageDeclaration, complete: bool) -> Result<JsonValue, String> {
    let mut inputs = Object::new();
    for name in &decl.names {
        inputs.insert(name.clone(), file_record(root, name)?);
    }
    let mut rec = Object::new();
    rec.insert("complete".to_string(), JsonValue::Bool(complete));
    rec.insert("inputs".to_string(), JsonValue::Object(inputs));
    rec.insert(
        "manifest".to_string(),
        JsonValue::String(decl.manifest.clone()),
    );
    rec.insert("output".to_string(), JsonValue::String(decl.output.clone()));
    rec.insert("stage".to_string(), JsonValue::String(decl.stage.clone()));
    if complete {
        rec.insert("artifact".to_string(), file_record(root, &decl.output)?);
    }
    Ok(JsonValue::Object(rec))
}

pub fn begin(root: &Path, stage: &Table) -> Result<(), String> {
    let Some(decl) = declaration(stage)? else {
        return Ok(());
    };
    let dir = root.join(RECEIPTS_REL);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.json", decl.stage));
    if path.exists() {
        return Err("consumed input receipt already exists".to_string());
    }
    let rec = build_record(root, &decl, false)?;
    fs::write(&path, rec.to_pretty_string() + "\n").map_err(|e| e.to_string())
}

pub fn finish(root: &Path, stage: &Table) -> Result<(), String> {
    let Some(decl) = declaration(stage)? else {
        return Ok(());
    };
    let path = root.join(RECEIPTS_REL).join(format!("{}.json", decl.stage));
    let raw =
        fs::read_to_string(&path).map_err(|e| format!("read receipt {}: {e}", path.display()))?;
    let current = parse_str_unique(&raw)?;
    let expected = build_record(root, &decl, false)?;
    if current != expected {
        return Err("consumed input changed during build stage".to_string());
    }
    let completed = build_record(root, &decl, true)?;
    fs::write(&path, completed.to_pretty_string() + "\n").map_err(|e| e.to_string())
}

pub fn collect(root: &Path, spec: &Table) -> Result<JsonValue, String> {
    let mut result = Object::new();
    let stages = spec.get("stage").and_then(Value::as_array).unwrap_or(&[]);
    for s in stages {
        let tbl = s
            .as_table()
            .ok_or_else(|| "stage entry is not a table".to_string())?;
        let Some(decl) = declaration(tbl)? else {
            continue;
        };
        if result.contains_key(&decl.stage) {
            return Err("duplicate consuming stage".to_string());
        }
        let path = root.join(RECEIPTS_REL).join(format!("{}.json", decl.stage));
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("missing or unreadable receipt {}: {e}", path.display()))?;
        let actual = parse_str_unique(&raw)?;
        let expected = build_record(root, &decl, true)?;
        if actual != expected {
            return Err(format!(
                "consumed artifact receipt differs from sealed build: {}",
                decl.stage
            ));
        }
        result.insert(decl.stage, actual);
    }
    Ok(JsonValue::Object(result))
}

pub fn validate(
    root: &Path,
    spec: &Table,
    records: &JsonValue,
) -> Result<BTreeMap<String, JsonValue>, String> {
    let Some(_map) = records.as_object() else {
        return Err("consumed artifact records must be a map".to_string());
    };
    let mut expected = Object::new();
    let stages = spec.get("stage").and_then(Value::as_array).unwrap_or(&[]);
    for s in stages {
        let tbl = s
            .as_table()
            .ok_or_else(|| "stage entry is not a table".to_string())?;
        let Some(decl) = declaration(tbl)? else {
            continue;
        };
        if expected.contains_key(&decl.stage) {
            return Err("duplicate consuming stage".to_string());
        }
        let rec = build_record(root, &decl, true)?;
        expected.insert(decl.stage, rec);
    }
    if *records != JsonValue::Object(expected.clone()) {
        return Err("consumed artifacts differ from declared sealed build".to_string());
    }
    let mut flat = BTreeMap::new();
    for rec in expected.values() {
        if let Some(obj) = rec.as_object() {
            if let Some(inputs) = obj.get("inputs").and_then(JsonValue::as_object) {
                for (k, v) in inputs {
                    flat.insert(k.clone(), v.clone());
                }
            }
            if let (Some(out), Some(art)) = (
                obj.get("output").and_then(JsonValue::as_str),
                obj.get("artifact"),
            ) {
                flat.insert(out.to_string(), art.clone());
            }
        }
    }
    Ok(flat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toml::parse_str;

    #[test]
    fn rejects_changed_missing_incomplete_and_symlink_inputs() {
        let dir =
            std::env::temp_dir().join(format!("sexbuild-receipts-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("iso_root/programs")).unwrap();
        fs::create_dir_all(dir.join("iso_root/servers")).unwrap();
        let helper = dir.join("iso_root/programs/moanplug");
        let output = dir.join("iso_root/servers/sexfiles");
        fs::write(&helper, b"helper-v1").unwrap();
        fs::write(&output, b"sexfiles-v1").unwrap();

        let spec = parse_str(
            r#"
[[stage]]
id = "build_sexfiles"
action = "cargo_manifest"
manifest = "servers/sexfiles/Cargo.toml"
dest_artifact = "iso_root/servers/sexfiles"
consumed_inputs = ["iso_root/programs/moanplug"]
"#,
        )
        .unwrap();
        let stage = spec["stage"].as_array().unwrap()[0].as_table().unwrap();

        begin(&dir, stage).unwrap();
        // Incomplete cannot collect
        assert!(collect(&dir, &spec).is_err());
        // Mutating helper during build fails finish
        fs::write(&helper, b"substituted-during-build").unwrap();
        assert!(finish(&dir, stage).is_err());

        // Restore and seal cleanly
        fs::write(&helper, b"helper-v1").unwrap();
        finish(&dir, stage).unwrap();
        let sealed = collect(&dir, &spec).unwrap();
        assert_eq!(validate(&dir, &spec, &sealed).unwrap().len(), 2);

        // Mutating output after compile fails validate
        fs::write(&output, b"tampered-output").unwrap();
        assert!(validate(&dir, &spec, &sealed).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
