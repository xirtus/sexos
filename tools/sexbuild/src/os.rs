// SPDX-License-Identifier: GPL-3.0-only
//! Minimal OS boundary for `sexbuild`.
//!
//! All process spawning (`cargo`, `rustc`), environment variable inspection,
//! read-only file sealing, symlink/hardlink handling, and wall-clock queries
//! live in this one module so building `sexbuild` on Linux, macOS, and
//! `x86_64-sex-std` requires zero platform-specific code anywhere else.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Captured output of a spawned tool (`cargo` or `rustc`).
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub status_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ToolOutput {
    pub fn success(&self) -> bool {
        self.status_code == 0
    }

    pub fn stdout_utf8_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_utf8_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Spawn an external tool (`cargo`, `rustc`, or an explicit `--run-host` gate)
/// and capture its stdout and stderr.
pub fn run_tool_capture(
    program: &str,
    args: &[&str],
    cwd: &Path,
    env_set: &[(&str, &str)],
    env_unset: &[&str],
) -> io::Result<ToolOutput> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    for key in env_unset {
        cmd.env_remove(key);
    }
    for (key, val) in env_set {
        cmd.env(key, val);
    }
    let out = cmd.output()?;
    let status_code = out.status.code().unwrap_or(1);
    Ok(ToolOutput {
        status_code,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

/// Spawn a tool with combined stdout+stderr captured into a single byte buffer
/// (used by `--run-host` architectural truth checks).
pub fn run_tool_combined(
    program: &str,
    args: &[&str],
    cwd: &Path,
    env_set: &[(&str, &str)],
    env_unset: &[&str],
) -> io::Result<(i32, Vec<u8>)> {
    // Capture stdout and stderr concurrently via threads to avoid pipe deadlocks.
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in env_unset {
        cmd.env_remove(key);
    }
    for (key, val) in env_set {
        cmd.env(key, val);
    }
    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let t_out = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout {
            let _ = io::Read::read_to_end(r, &mut buf);
        }
        buf
    });
    let t_err = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr {
            let _ = io::Read::read_to_end(r, &mut buf);
        }
        buf
    });
    let status = child.wait()?;
    let mut combined = t_out.join().unwrap_or_default();
    let err_bytes = t_err.join().unwrap_or_default();
    combined.extend_from_slice(&err_bytes);
    Ok((status.code().unwrap_or(1), combined))
}

/// Spawn an interactive/streaming build command (`cargo build`), inheriting
/// stdout/stderr so build progress streams live exactly like `sexos_build_trace.sh`.
pub fn run_tool_streaming(
    program: &str,
    args: &[&str],
    cwd: &Path,
    env_set: &[(&str, &str)],
    env_unset: &[&str],
) -> io::Result<i32> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    for key in env_unset {
        cmd.env_remove(key);
    }
    for (key, val) in env_set {
        cmd.env(key, val);
    }
    let status = cmd.status()?;
    Ok(status.code().unwrap_or(1))
}

/// Snapshot all current process environment variables as `(key, value)` pairs.
pub fn env_vars() -> Vec<(String, String)> {
    env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// Read one environment variable as UTF-8/lossy string if set.
pub fn env_var(key: &str) -> Option<String> {
    env::var_os(key).map(|v| v.to_string_lossy().into_owned())
}

/// Seal a snapshot file read-only (`0444` on Unix, `readonly` elsewhere).
pub fn set_readonly(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o444))
    }
    #[cfg(not(unix))]
    {
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms)
    }
}

/// Make a file writable before removing or replacing it if it was sealed `0444`.
pub fn remove_file_force(path: &Path) -> io::Result<()> {
    if !path.exists() && fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(path) {
            if !meta.file_type().is_symlink() {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
            }
        }
    }
    #[cfg(not(unix))]
    {
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
            }
        }
    }
    fs::remove_file(path)
}

/// Return whether `path` is a symbolic link (without following it).
pub fn is_symlink(path: &Path) -> io::Result<bool> {
    Ok(fs::symlink_metadata(path)?.file_type().is_symlink())
}

/// Return Unix permission mode bits for ISO9660 Rock Ridge rationalized entries,
/// or sensible defaults (`0o755` for dirs/ELF executables, `0o644` for data files).
pub fn file_mode(path: &Path, is_dir: bool) -> u32 {
    if is_dir {
        return 0o755;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mode = meta.permissions().mode() & 0o777;
            // Rationalized Rock Ridge (-r): read for all, execute for all if any execute bit set.
            return if mode & 0o111 != 0 { 0o555 } else { 0o444 };
        }
    }
    0o444
}

/// Modification timestamp of `path` in Unix seconds since 1970-01-01 UTC.
pub fn file_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(1_762_689_600) // 2025-11-09 fallback
}

/// Current wall-clock time in Unix seconds since 1970-01-01 UTC.
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_762_689_600)
}

/// Recursively hardlink (falling back to byte copy across filesystems) `src` to `dst`,
/// preserving symlinks where supported. Replaces `cp -al` / `shutil.copytree(..., symlinks=True)`.
pub fn link_or_copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            link_or_copy_tree(&src_path, &dst_path)?;
        } else if file_type.is_symlink() {
            copy_symlink_or_target(&src_path, &dst_path)?;
        } else if fs::hard_link(&src_path, &dst_path).is_err() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn copy_symlink_or_target(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)
    }
    #[cfg(not(unix))]
    {
        if src.is_dir() {
            link_or_copy_tree(src, dst)
        } else {
            fs::copy(src, dst).map(|_| ())
        }
    }
}

/// Resolve `root / relative` and ensure it stays strictly inside `root` without
/// `..` traversal or external symlink escapes.
pub fn resolve_repo_file(root: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.trim().is_empty() {
        return Err("empty path".to_string());
    }
    let rel = Path::new(relative);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(format!("path must be repository relative: {relative}"));
    }
    let canon_root = fs::canonicalize(root)
        .map_err(|e| format!("cannot resolve root {}: {e}", root.display()))?;
    let joined = canon_root.join(rel);
    if !joined.exists() {
        return Err(format!("missing file: {relative}"));
    }
    let canon_target =
        fs::canonicalize(&joined).map_err(|_| format!("missing file: {relative}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(format!("path escapes repository: {relative}"));
    }
    if !canon_target.is_file() {
        return Err(format!("missing file: {relative}"));
    }
    Ok(canon_target)
}
