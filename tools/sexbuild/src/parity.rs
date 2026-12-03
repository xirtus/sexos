// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust parity verifier (`sexbuild verify-parity <shell_dir> <sexbuild_dir>`).
//!
//! Proves equivalence between a build produced by `scripts/entrypoint_build.sh`
//! (`mtools` + `xorriso` + C `limine`) and one produced by `sexbuild`:
//! 1. Every file under `iso_root` (except `boot.img`) is compared byte-for-byte
//!    (identical directory/file tree, lengths, and SHA-256 hashes).
//! 2. `iso_root/boot.img` is opened via `FatVolume::open` on both sides; the
//!    complete recursive FAT directory/file tree and every file's byte contents
//!    are verified identical.
//! 3. `sexos-v1.0.0.iso` is opened via `iso9660::inspect_iso` on both sides;
//!    the complete Rock Ridge tree, Joliet tree, El Torito Boot Catalog (BIOS +
//!    UEFI entries and `boot-info-table` checksum), Protective MBR, Hybrid GPT
//!    `EFI System` partition, and Limine BIOS Stage 1 bootsector are verified!

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::fat::FatVolume;
use crate::iso9660::inspect_iso;
use crate::sha256::sha256_hex;

fn collect_fs_tree(base: &Path) -> Result<BTreeMap<String, Option<Vec<u8>>>, String> {
    let mut out = BTreeMap::new();
    fn walk(
        base: &Path,
        cur: &Path,
        out: &mut BTreeMap<String, Option<Vec<u8>>>,
    ) -> Result<(), String> {
        let mut entries: Vec<_> = fs::read_dir(cur)
            .map_err(|e| format!("readdir {}: {e}", cur.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        entries.sort_by_key(|e| e.file_name());
        for ent in entries {
            let p = ent.path();
            let ft = ent.file_type().map_err(|e| e.to_string())?;
            let rel = format!(
                "/{}",
                p.strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            );
            if ft.is_dir() {
                out.insert(rel, None);
                walk(base, &p, out)?;
            } else if ft.is_file() {
                let bytes = fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
                out.insert(rel, Some(bytes));
            }
        }
        Ok(())
    }
    walk(base, base, &mut out)?;
    Ok(out)
}

pub fn verify_parity(shell_dir: &Path, sexbuild_dir: &Path) -> Result<(), String> {
    let shell_iso_root = shell_dir.join("iso_root");
    let rust_iso_root = sexbuild_dir.join("iso_root");
    if !shell_iso_root.is_dir() {
        return Err(format!("missing {}", shell_iso_root.display()));
    }
    if !rust_iso_root.is_dir() {
        return Err(format!("missing {}", rust_iso_root.display()));
    }

    // 1. Compare `iso_root` file sets and byte-for-byte contents (excluding `boot.img`,
    //    which is compared via full FAT filesystem mount in step 2).
    let mut shell_tree = collect_fs_tree(&shell_iso_root)?;
    let mut rust_tree = collect_fs_tree(&rust_iso_root)?;

    let shell_boot_img = shell_tree
        .remove("/boot.img")
        .flatten()
        .ok_or_else(|| "shell iso_root missing /boot.img".to_string())?;
    let rust_boot_img = rust_tree
        .remove("/boot.img")
        .flatten()
        .ok_or_else(|| "sexbuild iso_root missing /boot.img".to_string())?;

    let shell_keys: Vec<_> = shell_tree.keys().cloned().collect();
    let rust_keys: Vec<_> = rust_tree.keys().cloned().collect();
    if shell_keys != rust_keys {
        return Err(format!(
            "iso_root entry list mismatch:\n  shell count={}\n  sexbuild count={}",
            shell_keys.len(),
            rust_keys.len()
        ));
    }

    let mut checked_files = 0usize;
    for key in &shell_keys {
        match (&shell_tree[key], &rust_tree[key]) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                if a != b {
                    return Err(format!(
                        "iso_root file byte mismatch at {key}: shell=({} B, {}) vs sexbuild=({} B, {})",
                        a.len(),
                        sha256_hex(a),
                        b.len(),
                        sha256_hex(b)
                    ));
                }
                checked_files += 1;
            }
            _ => return Err(format!("iso_root kind mismatch (dir vs file) at {key}")),
        }
    }
    println!("[parity.iso_root] PASS: {checked_files} non-boot.img files identical byte-for-byte");

    // 2. Compare `iso_root/boot.img` FAT volumes recursively (file/dir list + exact bytes).
    if shell_boot_img.len() != rust_boot_img.len() {
        return Err(format!(
            "boot.img total byte size mismatch: shell={} vs sexbuild={}",
            shell_boot_img.len(),
            rust_boot_img.len()
        ));
    }
    let shell_fat =
        FatVolume::open(shell_boot_img.clone()).map_err(|e| format!("open shell boot.img: {e}"))?;
    let rust_fat = FatVolume::open(rust_boot_img.clone())
        .map_err(|e| format!("open sexbuild boot.img: {e}"))?;
    let shell_fat_snap = shell_fat.snapshot_tree()?;
    let rust_fat_snap = rust_fat.snapshot_tree()?;
    if shell_fat_snap.keys().collect::<Vec<_>>() != rust_fat_snap.keys().collect::<Vec<_>>() {
        return Err(format!(
            "boot.img FAT file tree mismatch:\n  shell={:?}\n  sexbuild={:?}",
            shell_fat_snap.keys().collect::<Vec<_>>(),
            rust_fat_snap.keys().collect::<Vec<_>>()
        ));
    }
    let mut fat_files = 0usize;
    for (path, s_val) in &shell_fat_snap {
        let r_val = &rust_fat_snap[path];
        if s_val != r_val {
            return Err(format!("boot.img FAT file content mismatch at {path}"));
        }
        if s_val.is_some() {
            fat_files += 1;
        }
    }
    println!(
        "[parity.boot_img] PASS: {} bytes, {fat_files} FAT files identical byte-for-byte",
        rust_boot_img.len()
    );

    // 3. Compare `sexos-v1.0.0.iso` (Rock Ridge, Joliet, El Torito, Protective MBR/GPT, Limine BIOS).
    let shell_iso_path = shell_dir.join("sexos-v1.0.0.iso");
    let rust_iso_path = sexbuild_dir.join("sexos-v1.0.0.iso");
    let shell_iso_bytes =
        fs::read(&shell_iso_path).map_err(|e| format!("read {}: {e}", shell_iso_path.display()))?;
    let rust_iso_bytes =
        fs::read(&rust_iso_path).map_err(|e| format!("read {}: {e}", rust_iso_path.display()))?;

    let shell_iso = inspect_iso(&shell_iso_bytes).map_err(|e| format!("inspect shell ISO: {e}"))?;
    let rust_iso =
        inspect_iso(&rust_iso_bytes).map_err(|e| format!("inspect sexbuild ISO: {e}"))?;

    for (ns_name, mut s_map, mut r_map) in [
        (
            "RockRidge",
            shell_iso.rock_ridge_tree,
            rust_iso.rock_ridge_tree,
        ),
        ("Joliet", shell_iso.joliet_tree, rust_iso.joliet_tree),
    ] {
        s_map.remove("/boot.catalog");
        r_map.remove("/boot.catalog");

        // Verify each ISO's `/boot.img` matches its own `iso_root/boot.img` byte-for-byte
        if s_map.remove("/boot.img").flatten().as_ref() != Some(&shell_boot_img) {
            return Err(format!(
                "shell ISO {ns_name} /boot.img differs from shell iso_root/boot.img"
            ));
        }
        if r_map.remove("/boot.img").flatten().as_ref() != Some(&rust_boot_img) {
            return Err(format!(
                "sexbuild ISO {ns_name} /boot.img differs from sexbuild iso_root/boot.img"
            ));
        }

        // Normalize LBA-dependent bytes 12..16 and 20..24 inside `limine-bios-cd.bin`
        // (whose El Torito boot-info-table was already validated by `inspect_iso`)
        for m in [&mut s_map, &mut r_map] {
            if let Some(Some(bios)) = m.get_mut("/boot/limine/limine-bios-cd.bin") {
                if bios.len() >= 24 {
                    bios[12..16].fill(0);
                    bios[20..24].fill(0);
                }
            }
        }

        if s_map.keys().collect::<Vec<_>>() != r_map.keys().collect::<Vec<_>>() {
            return Err(format!("ISO {ns_name} path list mismatch"));
        }
        for (k, sv) in &s_map {
            if &r_map[k] != sv {
                return Err(format!("ISO {ns_name} file byte mismatch at {k}"));
            }
        }
    }

    if shell_iso.el_torito != rust_iso.el_torito {
        return Err("ISO El Torito boot catalog / boot image mismatch".to_string());
    }
    if !rust_iso.has_protective_mbr || rust_iso.gpt_esp_bytes != shell_iso.gpt_esp_bytes {
        return Err("ISO Protective MBR or Hybrid GPT EFI System Partition mismatch".to_string());
    }
    // Verify Limine BIOS stage 1 boot code in MBR (bytes 0..218) matches C `limine bios-install`!
    if shell_iso_bytes[..218] != rust_iso_bytes[..218] {
        return Err("ISO MBR Limine BIOS stage 1 bootcode mismatch".to_string());
    }

    println!(
        "[parity.iso] PASS: Rock Ridge, Joliet, El Torito (BIOS+UEFI), Hybrid GPT ESP, and Limine Stage 1 verified"
    );
    println!("[parity] ALL CHECKS PASSED");
    Ok(())
}
