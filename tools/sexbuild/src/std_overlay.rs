// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust port of `scripts/sex_std_source.py`.
//!
//! Copies/hardlinks the pinned Rust toolchain's `library/` (`rust-src`) into
//! `target/sex-std-src/library` and applies `patches/rust-std/process_sexos.rs`
//! and `patches/rust-std/paths_sexos.rs`, plus the shared edits in
//! `patches/rust-std/std_edits.json`, without writing through sysroot hardlinks.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use crate::json::{JsonValue, parse_str_unique};
use crate::os;
use crate::sha256::Sha256;

const EDITS_FILE: &str = "patches/rust-std/std_edits.json";

const PROCESS_ANCHOR: &str =
    "    _ => {\n        mod unsupported;\n        use unsupported as imp;\n    }";
const PROCESS_ARM: &str = "    target_os = \"hermit\" => {\n        // SexOS (patches/rust-std/process_sexos.rs, scripts/sex_std_source.py).\n        mod sexos;\n        use sexos as imp;\n    }\n";

pub fn prepare_sex_std_source(root: &Path, custom_out: Option<&Path>) -> Result<PathBuf, String> {
    let out = match custom_out {
        Some(p) => p.to_path_buf(),
        None => root.join("target/sex-std-src"),
    };

    let sysroot_out = os::run_tool_capture("rustc", &["--print", "sysroot"], root, &[], &[])
        .map_err(|e| format!("failed to run rustc --print sysroot: {e}"))?;
    if !sysroot_out.success() {
        return Err(format!(
            "rustc --print sysroot failed: {}",
            sysroot_out.stderr_utf8_lossy()
        ));
    }
    let sysroot = sysroot_out.stdout_utf8_lossy().trim().to_string();
    let source = Path::new(&sysroot).join("lib/rustlib/src/rust/library");
    let process_mod = source.join("std/src/sys/process/mod.rs");
    if !process_mod.is_file() {
        return Err(format!(
            "rust-src is missing: {} (rustup component add rust-src)",
            process_mod.display()
        ));
    }

    let overlay_path = root.join("patches/rust-std/process_sexos.rs");
    let paths_overlay_path = root.join("patches/rust-std/paths_sexos.rs");
    let overlay =
        fs::read(&overlay_path).map_err(|e| format!("read {}: {e}", overlay_path.display()))?;
    let original = fs::read_to_string(&process_mod)
        .map_err(|e| format!("read {}: {e}", process_mod.display()))?;
    let paths_overlay = fs::read(&paths_overlay_path)
        .map_err(|e| format!("read {}: {e}", paths_overlay_path.display()))?;

    let edits_path = root.join(EDITS_FILE);
    let edits_data = fs::read_to_string(&edits_path)
        .map_err(|e| format!("read {}: {e}", edits_path.display()))?;
    let edits = parse_str_unique(&edits_data)
        .map_err(|e| format!("parse {}: {e}", edits_path.display()))?;
    let invalid_edit = || format!("invalid edit in {}", edits_path.display());
    let mut originals = BTreeMap::new();
    let mut patched = BTreeMap::new();
    for edit in edits.as_array().ok_or_else(invalid_edit)? {
        let name = edit
            .get("file")
            .and_then(JsonValue::as_str)
            .ok_or_else(invalid_edit)?;
        let relative = Path::new(name);
        if !relative.starts_with("std/src")
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(format!("invalid std edit path: {name}"));
        }
        let before = edit_text(edit, "before")
            .filter(|text| !text.is_empty())
            .ok_or_else(invalid_edit)?;
        let after = edit_text(edit, "after").ok_or_else(invalid_edit)?;
        let path = source.join(name);
        if !originals.contains_key(name) {
            let original =
                fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            originals.insert(name, original);
        }
        let text = patched.get(name).unwrap_or(&originals[name]);
        if text.matches(&before).count() != 1 {
            return Err(format!(
                "{}: std changed; update {EDITS_FILE} for this toolchain (no single match for {:?})",
                path.display(),
                before.lines().next().unwrap_or_default()
            ));
        }
        patched.insert(name, text.replacen(&before, &after, 1));
    }

    // Use the same stamp as the Python builder so both can reuse the overlay.
    let mut hasher = Sha256::new();
    hasher.update(source.to_string_lossy().as_bytes());
    hasher.update(original.as_bytes());
    hasher.update(&overlay);
    hasher.update(&paths_overlay);
    let script_path = root.join("scripts/sex_std_source.py");
    if let Ok(script_bytes) = fs::read(&script_path) {
        hasher.update(&script_bytes);
    } else {
        hasher.update(b"sexbuild-std-overlay-v1");
    }
    hasher.update(edits_data.as_bytes());
    for original in originals.values() {
        hasher.update(original.as_bytes());
    }
    let stamp = crate::sha256::hex_encode(&hasher.finalize());

    let library = out.join("library");
    let mark = out.join("stamp");
    if mark.is_file()
        && fs::read_to_string(&mark).ok().as_deref() == Some(stamp.as_str())
        && library.join("std/src/sys/process/sexos.rs").is_file()
    {
        return Ok(library);
    }

    if original.matches(PROCESS_ANCHOR).count() != 1 {
        return Err(format!(
            "{}: std changed; update std_overlay for this toolchain",
            process_mod.display()
        ));
    }
    match fs::remove_dir_all(&out) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(format!("remove {}: {e}", out.display())),
    }
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    os::link_or_copy_tree(&source, &library).map_err(|e| format!("copy rust-src library: {e}"))?;

    let patched_proc =
        original.replacen(PROCESS_ANCHOR, &format!("{PROCESS_ARM}{PROCESS_ANCHOR}"), 1);
    replace_link(
        &library.join("std/src/sys/process/mod.rs"),
        patched_proc.as_bytes(),
    )?;
    let process_overlay = library.join("std/src/sys/process/sexos.rs");
    fs::File::create_new(&process_overlay)
        .map_err(|e| format!("create {}: {e}", process_overlay.display()))?
        .write_all(&overlay)
        .map_err(|e| format!("write {}: {e}", process_overlay.display()))?;
    replace_link(&library.join("std/src/sys/paths/hermit.rs"), &paths_overlay)?;
    for (name, text) in patched {
        replace_link(&library.join(name), text.as_bytes())?;
    }

    fs::write(&mark, &stamp).map_err(|e| e.to_string())?;
    Ok(library)
}

fn edit_text(edit: &JsonValue, field: &str) -> Option<String> {
    let lines = edit.get(field)?.as_array()?;
    let lines = lines
        .iter()
        .map(JsonValue::as_str)
        .collect::<Option<Vec<_>>>()?;
    Some(lines.join("\n"))
}

// Unlink before writing so the toolchain's sysroot is never modified.
fn replace_link(path: &Path, contents: &[u8]) -> Result<(), String> {
    fs::remove_file(path).map_err(|e| format!("unlink {}: {e}", path.display()))?;
    fs::write(path, contents).map_err(|e| format!("write {}: {e}", path.display()))
}
