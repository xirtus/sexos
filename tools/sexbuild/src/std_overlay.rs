// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust port of `scripts/sex_std_source.py`.
//!
//! Copies/hardlinks the pinned Rust toolchain's `library/` (`rust-src`) into
//! `target/sex-std-src/library` and applies `patches/rust-std/process_sexos.rs`
//! and `patches/rust-std/paths_sexos.rs` without ever writing through hardlinks
//! into the rustup sysroot.

use std::fs;
use std::path::{Path, PathBuf};

use crate::os;
use crate::sha256::Sha256;

const PATHS_ANCHOR: &str = "            pub use super::hermit::{getcwd, temp_dir};\n            pub use super::unsupported::{chdir, SplitPaths, split_paths, JoinPathsError, join_paths, current_exe, home_dir};";
const PATHS_ARM: &str = "            // SexOS: the working folder (patches/rust-std/paths_sexos.rs).\n            pub use super::hermit::{chdir, getcwd, temp_dir, SplitPaths, split_paths, JoinPathsError, join_paths};\n            pub use super::unsupported::{current_exe, home_dir};";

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
    let paths_mod = source.join("std/src/sys/paths/mod.rs");
    let paths_original =
        fs::read_to_string(&paths_mod).map_err(|e| format!("read {}: {e}", paths_mod.display()))?;
    let paths_overlay = fs::read(&paths_overlay_path)
        .map_err(|e| format!("read {}: {e}", paths_overlay_path.display()))?;

    // Compute the exact same stamp hash as `scripts/sex_std_source.py` when that script
    // is present so `target/sex-std-src` stays hot across both builders!
    let mut hasher = Sha256::new();
    hasher.update(source.to_string_lossy().as_bytes());
    hasher.update(original.as_bytes());
    hasher.update(&overlay);
    hasher.update(paths_original.as_bytes());
    hasher.update(&paths_overlay);
    let script_path = root.join("scripts/sex_std_source.py");
    if let Ok(script_bytes) = fs::read(&script_path) {
        hasher.update(&script_bytes);
    } else {
        hasher.update(b"sexbuild-std-overlay-v1");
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
    if paths_original.matches(PATHS_ANCHOR).count() != 1 {
        return Err(format!(
            "{}: std changed; update std_overlay for this toolchain",
            paths_mod.display()
        ));
    }

    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    os::link_or_copy_tree(&source, &library).map_err(|e| format!("copy rust-src library: {e}"))?;

    // Unlink hardlinked targets before writing so the toolchain's sysroot is never modified!
    let dst_proc_mod = library.join("std/src/sys/process/mod.rs");
    let _ = os::remove_file_force(&dst_proc_mod);
    let patched_proc =
        original.replacen(PROCESS_ANCHOR, &format!("{PROCESS_ARM}{PROCESS_ANCHOR}"), 1);
    fs::write(&dst_proc_mod, patched_proc).map_err(|e| e.to_string())?;
    fs::write(library.join("std/src/sys/process/sexos.rs"), &overlay).map_err(|e| e.to_string())?;

    let dst_paths_mod = library.join("std/src/sys/paths/mod.rs");
    let _ = os::remove_file_force(&dst_paths_mod);
    let patched_paths = paths_original.replacen(PATHS_ANCHOR, PATHS_ARM, 1);
    fs::write(&dst_paths_mod, patched_paths).map_err(|e| e.to_string())?;

    let dst_hermit = library.join("std/src/sys/paths/hermit.rs");
    let _ = os::remove_file_force(&dst_hermit);
    fs::write(&dst_hermit, &paths_overlay).map_err(|e| e.to_string())?;

    fs::write(&mark, &stamp).map_err(|e| e.to_string())?;
    Ok(library)
}

#[cfg(test)]
mod tests {
    use super::PATHS_ARM;

    #[test]
    fn hermit_path_exports_match_python_overlay() {
        let python = include_str!("../../../scripts/sex_std_source.py");
        let python_arm = python
            .split_once("PATHS_ARM='''")
            .expect("Python path arm")
            .1
            .split_once("'''")
            .expect("Python path arm terminator")
            .0;
        assert_eq!(PATHS_ARM, python_arm);
        assert!(PATHS_ARM.contains(
            "super::hermit::{chdir, getcwd, temp_dir, SplitPaths, split_paths, JoinPathsError, join_paths}"
        ));
        assert!(PATHS_ARM.contains("super::unsupported::{current_exe, home_dir}"));
    }
}
