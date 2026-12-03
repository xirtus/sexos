// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust hybrid ISO 9660 + Rock Ridge (`-R -r`) + Joliet (`-J`) + El Torito
//! (BIOS + UEFI) + Protective MBR / Hybrid GPT builder and reader (`std` only).
//!
//! Replaces:
//! ```text
//! xorriso -as mkisofs -R -r -J \
//!   -b boot/limine/limine-bios-cd.bin -no-emul-boot -boot-load-size 4 -boot-info-table \
//!   --efi-boot boot/limine/limine-uefi-cd.bin -efi-boot-part --efi-boot-image \
//!   --protective-msdos-label iso_root -o sexos-v1.0.0.iso
//! ```
//!
//! System Area & Hybrid GPT layout (designed for exact compatibility with both
//! UEFI firmware on USB/CD and `./limine/limine bios-install`):
//! - Bytes `0..32768` (ISO LBAs `0..16`, 512-byte LBAs `0..64`):
//!   - 512-LBA `0`: Protective MBR (`0xEE` covering `1 .. total_512 - 1`)
//!   - 512-LBA `1`: Primary GPT Header (`partition_entry_lba = 2`, `128` entries of `128` bytes,
//!     `first_usable_lba = 64`, `last_usable_lba = total_512 - 34`)
//!   - 512-LBAs `2..34`: Primary GPT Partition Entry Array (`32` 512-byte sectors — Limine
//!     `bios-install` embeds Stage 2 half A into the unused tail of these 32 sectors!)
//! - ISO LBAs `16..20`:
//!   - LBA `16`: Primary Volume Descriptor (PVD, ISO 9660 + Rock Ridge)
//!   - LBA `17`: El Torito Boot Record Volume Descriptor (`EL TORITO SPECIFICATION`)
//!   - LBA `18`: Supplementary Volume Descriptor (SVD, Joliet UCS-2 Level 3 `%/@` `25 2F 45`)
//!   - LBA `19`: Volume Descriptor Set Terminator (`255`)
//!   - LBA `20`: Rock Ridge Continuation Sector holding the root `.` `ER` (`IEEE_P1282`) entry
//! - Path tables + PVD/RR directory extents + Joliet directory extents + Boot Catalog
//!   + `limine-uefi-cd.bin` + `limine-bios-cd.bin` (with El Torito `boot-info-table` patched!)
//!   + all remaining file extents
//! - Trailing 9 ISO sectors (`36` 512-byte LBAs, keeping image size a multiple of 2048 bytes):
//!   - 512-LBAs `total_512 - 33 .. total_512 - 1`: Secondary GPT Partition Entry Array (`32`
//!     sectors — Limine `bios-install` embeds Stage 2 half B into the unused tail here!)
//!   - 512-LBA `total_512 - 1`: Secondary GPT Header!

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::crc32::crc32;
use crate::os;
use crate::sha256::sha256_bytes;

pub const ISO_SECTOR: usize = 2048;
const DISK_SECTOR: usize = 512;

const BIOS_BOOT_REL: &str = "boot/limine/limine-bios-cd.bin";
const UEFI_BOOT_REL: &str = "boot/limine/limine-uefi-cd.bin";

/// GPT Partition Type GUIDs (mixed-endian on disk)
const GPT_TYPE_ESP: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];
const GPT_TYPE_BASIC_DATA: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];

#[inline]
fn put_both16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    b[o + 2..o + 4].copy_from_slice(&v.to_be_bytes());
}

#[inline]
fn put_both32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    b[o + 4..o + 8].copy_from_slice(&v.to_be_bytes());
}

#[inline]
fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

#[inline]
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[derive(Clone)]
struct FileNode {
    name: String,
    rel_path: String,
    src_path: Option<PathBuf>, // None for synthetic `/boot.catalog`
    size: u32,
    mode: u32,
    mtime: u64,
    iso_name: Vec<u8>,
    joliet_name: Vec<u8>,
    data_lba: u32,
}

#[derive(Clone)]
struct DirNode {
    name: String,
    rel_path: String,
    mode: u32,
    mtime: u64,
    iso_name: Vec<u8>,
    joliet_name: Vec<u8>,
    parent_idx: usize,
    self_idx: usize,
    subdirs: Vec<usize>,
    files: Vec<FileNode>,
    pvd_lba: u32,
    pvd_len: u32,
    joliet_lba: u32,
    joliet_len: u32,
    ce_blocks: Vec<(u32, Vec<u8>)>, // Optional SUSP continuation sectors
}

/// Build the complete bootable hybrid ISO image from `iso_root` into `out_iso`.
pub fn build_iso(iso_root: &Path, out_iso: &Path) -> Result<(), String> {
    if !iso_root.is_dir() {
        return Err(format!(
            "missing iso_root directory: {}",
            iso_root.display()
        ));
    }
    if out_iso.exists() {
        let _ = fs::remove_file(out_iso);
    }
    if let Some(parent) = out_iso.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }

    let mut dirs: Vec<DirNode> = Vec::new();
    collect_tree(iso_root, iso_root, "", 0, &mut dirs)?;

    // Inject `/boot.catalog` into root directory (matching `xorriso -as mkisofs`)
    let root_mtime = dirs[0].mtime;
    dirs[0].files.push(FileNode {
        name: "boot.catalog".to_string(),
        rel_path: "boot.catalog".to_string(),
        src_path: None,
        size: ISO_SECTOR as u32,
        mode: 0o444,
        mtime: root_mtime,
        iso_name: Vec::new(),
        joliet_name: encode_joliet_name("boot.catalog", false),
        data_lba: 0,
    });

    // Assign collision-free ISO 9660 Level 1 names per directory and sort entries.
    assign_iso_and_joliet_names(&mut dirs);

    // Verify both El Torito boot files exist in tree.
    let mut found_bios = false;
    let mut found_uefi = false;
    for d in &dirs {
        for f in &d.files {
            if f.rel_path == BIOS_BOOT_REL {
                found_bios = true;
            }
            if f.rel_path == UEFI_BOOT_REL {
                found_uefi = true;
            }
        }
    }
    if !found_bios {
        return Err(format!(
            "missing BIOS boot image in iso_root: {BIOS_BOOT_REL}"
        ));
    }
    if !found_uefi {
        return Err(format!(
            "missing UEFI boot image in iso_root: {UEFI_BOOT_REL}"
        ));
    }

    // Layout LBAs (2048-byte ISO sectors):
    // 0..16: System Area (MBR + Primary GPT)
    // 16: PVD
    // 17: El Torito Boot Record
    // 18: Joliet SVD
    // 19: VDST
    // 20: Root Rock Ridge ER continuation sector
    let rr_er_lba = 20u32;
    let mut cur_lba = 21u32;

    // Build path tables in breadth-first order (required by ECMA-119 §6.9)
    let bfs_order = bfs_dir_indices(&dirs);

    // Reserve LBA space for PVD L-path, PVD M-path, Joliet L-path, Joliet M-path
    let pvd_pt_size = calc_path_table_len(&dirs, &bfs_order, false);
    let pvd_pt_secs = pvd_pt_size.div_ceil(ISO_SECTOR) as u32;
    let pvd_lpt_lba = cur_lba;
    cur_lba += pvd_pt_secs;
    let pvd_mpt_lba = cur_lba;
    cur_lba += pvd_pt_secs;

    let jol_pt_size = calc_path_table_len(&dirs, &bfs_order, true);
    let jol_pt_secs = jol_pt_size.div_ceil(ISO_SECTOR) as u32;
    let jol_lpt_lba = cur_lba;
    cur_lba += jol_pt_secs;
    let jol_mpt_lba = cur_lba;
    cur_lba += jol_pt_secs;

    // Allocate Boot Catalog LBA and UEFI + BIOS boot images early (low LBAs, just like xorriso!)
    let boot_cat_lba = cur_lba;
    cur_lba += 1;

    let mut uefi_boot_lba = 0u32;
    let mut uefi_boot_bytes_len = 0u32;
    let mut bios_boot_lba = 0u32;
    let mut bios_boot_bytes_len = 0u32;

    // First allocate UEFI & BIOS boot files so firmware sees low LBA addresses
    for d in &mut dirs {
        for f in &mut d.files {
            if f.rel_path == "boot.catalog" {
                f.data_lba = boot_cat_lba;
            } else if f.rel_path == UEFI_BOOT_REL {
                f.data_lba = cur_lba;
                uefi_boot_lba = cur_lba;
                uefi_boot_bytes_len = f.size;
                cur_lba += (f.size as usize).div_ceil(ISO_SECTOR) as u32;
            } else if f.rel_path == BIOS_BOOT_REL {
                f.data_lba = cur_lba;
                bios_boot_lba = cur_lba;
                bios_boot_bytes_len = f.size;
                cur_lba += (f.size as usize).div_ceil(ISO_SECTOR) as u32;
            }
        }
    }

    // Two-pass directory sizing: first compute exact PVD (with RR + any CE sectors) and Joliet directory sizes,
    // then allocate all remaining file data LBAs, then serialize the final directory sectors!
    for &idx in &bfs_order {
        let (dir_secs, ce_count) = measure_pvd_dir(&dirs, idx, rr_er_lba);
        dirs[idx].pvd_lba = cur_lba;
        dirs[idx].pvd_len = dir_secs * (ISO_SECTOR as u32);
        cur_lba += dir_secs;
        let mut ce_blocks = Vec::with_capacity(ce_count);
        for _ in 0..ce_count {
            ce_blocks.push((cur_lba, vec![0u8; ISO_SECTOR]));
            cur_lba += 1;
        }
        dirs[idx].ce_blocks = ce_blocks;
    }

    for &idx in &bfs_order {
        let jol_secs = measure_joliet_dir(&dirs, idx);
        dirs[idx].joliet_lba = cur_lba;
        dirs[idx].joliet_len = jol_secs * (ISO_SECTOR as u32);
        cur_lba += jol_secs;
    }

    // Allocate LBAs for all remaining non-empty files
    for d in &mut dirs {
        for f in &mut d.files {
            if f.rel_path == "boot.catalog"
                || f.rel_path == UEFI_BOOT_REL
                || f.rel_path == BIOS_BOOT_REL
            {
                continue;
            }
            if f.size == 0 {
                f.data_lba = 0;
            } else {
                f.data_lba = cur_lba;
                cur_lba += (f.size as usize).div_ceil(ISO_SECTOR) as u32;
            }
        }
    }

    // Add 9 ISO sectors (36 512-byte sectors = 18 KiB) at the end for the Secondary GPT
    // Partition Entry Array (32 512-byte sectors) + Secondary GPT Header (1 512-byte sector),
    // keeping total image byte length an exact multiple of 2048!
    let gpt_tail_iso_sectors = 9u32;
    let total_iso_sectors = cur_lba + gpt_tail_iso_sectors;

    let mut image = vec![0u8; (total_iso_sectors as usize) * ISO_SECTOR];

    // Write LBA 20: Root Rock Ridge ER entry (`IEEE_P1282` / `RRIP_1991A`)
    let er_bytes = build_rr_er_entry();
    image[rr_er_lba as usize * ISO_SECTOR..rr_er_lba as usize * ISO_SECTOR + er_bytes.len()]
        .copy_from_slice(&er_bytes);

    // Write Volume Descriptors (LBAs 16..=19)
    let pvd = build_volume_descriptor(
        1,
        "SEXOS",
        total_iso_sectors,
        pvd_pt_size as u32,
        pvd_lpt_lba,
        pvd_mpt_lba,
        dirs[0].pvd_lba,
        dirs[0].pvd_len,
        dirs[0].mtime,
        false,
    );
    image[16 * ISO_SECTOR..17 * ISO_SECTOR].copy_from_slice(&pvd);

    let brvd = build_el_torito_brvd(boot_cat_lba);
    image[17 * ISO_SECTOR..18 * ISO_SECTOR].copy_from_slice(&brvd);

    let svd = build_volume_descriptor(
        2,
        "SEXOS",
        total_iso_sectors,
        jol_pt_size as u32,
        jol_lpt_lba,
        jol_mpt_lba,
        dirs[0].joliet_lba,
        dirs[0].joliet_len,
        dirs[0].mtime,
        true,
    );
    image[18 * ISO_SECTOR..19 * ISO_SECTOR].copy_from_slice(&svd);

    // LBA 19: Terminator
    image[19 * ISO_SECTOR] = 255;
    image[19 * ISO_SECTOR + 1..19 * ISO_SECTOR + 6].copy_from_slice(b"CD001");
    image[19 * ISO_SECTOR + 6] = 1;

    // Write Path Tables
    let pvd_lpt = encode_path_table(&dirs, &bfs_order, false, false);
    let pvd_mpt = encode_path_table(&dirs, &bfs_order, false, true);
    image[pvd_lpt_lba as usize * ISO_SECTOR..pvd_lpt_lba as usize * ISO_SECTOR + pvd_lpt.len()]
        .copy_from_slice(&pvd_lpt);
    image[pvd_mpt_lba as usize * ISO_SECTOR..pvd_mpt_lba as usize * ISO_SECTOR + pvd_mpt.len()]
        .copy_from_slice(&pvd_mpt);

    let jol_lpt = encode_path_table(&dirs, &bfs_order, true, false);
    let jol_mpt = encode_path_table(&dirs, &bfs_order, true, true);
    image[jol_lpt_lba as usize * ISO_SECTOR..jol_lpt_lba as usize * ISO_SECTOR + jol_lpt.len()]
        .copy_from_slice(&jol_lpt);
    image[jol_mpt_lba as usize * ISO_SECTOR..jol_mpt_lba as usize * ISO_SECTOR + jol_mpt.len()]
        .copy_from_slice(&jol_mpt);

    // Write PVD + Rock Ridge Directory Extents
    for &idx in &bfs_order {
        let (dir_bytes, ce_filled) = encode_pvd_dir(&dirs, idx, rr_er_lba, er_bytes.len() as u32);
        let at = dirs[idx].pvd_lba as usize * ISO_SECTOR;
        image[at..at + dir_bytes.len()].copy_from_slice(&dir_bytes);
        for (ce_lba, ce_data) in ce_filled {
            let cat = ce_lba as usize * ISO_SECTOR;
            image[cat..cat + ce_data.len()].copy_from_slice(&ce_data);
        }
    }

    // Write Joliet Directory Extents
    for &idx in &bfs_order {
        let dir_bytes = encode_joliet_dir(&dirs, idx);
        let at = dirs[idx].joliet_lba as usize * ISO_SECTOR;
        image[at..at + dir_bytes.len()].copy_from_slice(&dir_bytes);
    }

    // Write El Torito Boot Catalog (at `boot_cat_lba`)
    let efi_512_sectors = uefi_boot_bytes_len.div_ceil(DISK_SECTOR as u32);
    let efi_load_count = u16::try_from(efi_512_sectors).unwrap_or(0xFFFF);
    let boot_cat = build_boot_catalog(bios_boot_lba, 4, uefi_boot_lba, efi_load_count);
    image[boot_cat_lba as usize * ISO_SECTOR..(boot_cat_lba as usize + 1) * ISO_SECTOR]
        .copy_from_slice(&boot_cat);

    // Write all file contents (patching El Torito boot-info-table into `limine-bios-cd.bin`!)
    for d in &dirs {
        for f in &d.files {
            if f.rel_path == "boot.catalog" || f.size == 0 {
                continue;
            }
            let src = f.src_path.as_ref().unwrap();
            let mut content = fs::read(src).map_err(|e| format!("read {}: {e}", src.display()))?;
            if content.len() != f.size as usize {
                return Err(format!(
                    "file size changed during ISO build: {}",
                    src.display()
                ));
            }
            if f.rel_path == BIOS_BOOT_REL {
                patch_boot_info_table(&mut content, bios_boot_lba, bios_boot_bytes_len)?;
            }
            let dst_off = f.data_lba as usize * ISO_SECTOR;
            image[dst_off..dst_off + content.len()].copy_from_slice(&content);
        }
    }

    // Write Protective MBR + Hybrid GPT (`Gap0`, `EFI boot partition`, `Gap1`)
    write_hybrid_gpt(&mut image, uefi_boot_lba, efi_512_sectors)?;

    fs::write(out_iso, &image).map_err(|e| format!("write {}: {e}", out_iso.display()))
}

fn collect_tree(
    iso_root: &Path,
    dir_path: &Path,
    rel_prefix: &str,
    parent_idx: usize,
    dirs: &mut Vec<DirNode>,
) -> Result<usize, String> {
    let self_idx = dirs.len();
    let dir_name = if rel_prefix.is_empty() {
        String::new()
    } else {
        dir_path.file_name().unwrap().to_string_lossy().into_owned()
    };
    dirs.push(DirNode {
        name: dir_name.clone(),
        rel_path: rel_prefix.to_string(),
        mode: os::file_mode(dir_path, true),
        mtime: os::file_mtime_secs(dir_path),
        iso_name: Vec::new(),
        joliet_name: if rel_prefix.is_empty() {
            vec![0]
        } else {
            encode_joliet_name(&dir_name, true)
        },
        parent_idx,
        self_idx,
        subdirs: Vec::new(),
        files: Vec::new(),
        pvd_lba: 0,
        pvd_len: 0,
        joliet_lba: 0,
        joliet_len: 0,
        ce_blocks: Vec::new(),
    });

    let mut raw_entries = Vec::new();
    for ent in fs::read_dir(dir_path).map_err(|e| format!("readdir {}: {e}", dir_path.display()))? {
        let ent = ent.map_err(|e| e.to_string())?;
        raw_entries.push(ent);
    }
    raw_entries.sort_by_key(|e| e.file_name());

    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    for ent in raw_entries {
        let ft = ent.file_type().map_err(|e| e.to_string())?;
        let name = ent.file_name().to_string_lossy().into_owned();
        let path = ent.path();
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if ft.is_dir() {
            let child_idx = collect_tree(iso_root, &path, &rel, self_idx, dirs)?;
            subdirs.push(child_idx);
        } else if ft.is_file() {
            let len = fs::metadata(&path)
                .map_err(|e| format!("stat {}: {e}", path.display()))?
                .len();
            let size = u32::try_from(len)
                .map_err(|_| format!("ISO file > 4 GiB unsupported in single extent: {rel}"))?;
            files.push(FileNode {
                iso_name: Vec::new(),
                joliet_name: encode_joliet_name(&name, false),
                mode: os::file_mode(&path, false),
                mtime: os::file_mtime_secs(&path),
                name,
                rel_path: rel,
                src_path: Some(path),
                size,
                data_lba: 0,
            });
        }
    }
    dirs[self_idx].subdirs = subdirs;
    dirs[self_idx].files = files;
    Ok(self_idx)
}

fn assign_iso_and_joliet_names(dirs: &mut [DirNode]) {
    let n = dirs.len();
    for i in 0..n {
        let mut used: Vec<Vec<u8>> = Vec::new();
        let sub_indices = dirs[i].subdirs.clone();
        for &sub_idx in &sub_indices {
            let iso = make_unique_iso_id(&dirs[sub_idx].name, true, &used);
            used.push(iso.clone());
            dirs[sub_idx].iso_name = iso;
        }
        for f in &mut dirs[i].files {
            let iso = make_unique_iso_id(&f.name, false, &used);
            used.push(iso.clone());
            f.iso_name = iso;
        }
        // Sort subdirs and files consistently
        let mut sub_sorted = dirs[i].subdirs.clone();
        sub_sorted.sort_by(|&a, &b| dirs[a].iso_name.cmp(&dirs[b].iso_name));
        dirs[i].subdirs = sub_sorted;
        dirs[i].files.sort_by(|a, b| a.iso_name.cmp(&b.iso_name));
    }
}

fn sanitize_iso_chars(s: &str, max_len: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for ch in s.chars() {
        if out.len() >= max_len {
            break;
        }
        let up = ch.to_ascii_uppercase();
        if up.is_ascii_uppercase() || up.is_ascii_digit() || up == '_' {
            out.push(up as u8);
        } else {
            out.push(b'_');
        }
    }
    out
}

fn make_unique_iso_id(name: &str, is_dir: bool, used: &[Vec<u8>]) -> Vec<u8> {
    if is_dir {
        let mut base = sanitize_iso_chars(name, 8);
        if base.is_empty() {
            base.push(b'_');
        }
        if !used.contains(&base) {
            return base;
        }
        for idx in 1u32..100_000 {
            let suf = format!("_{idx}");
            let keep = 8usize.saturating_sub(suf.len()).min(base.len());
            let mut cand = base[..keep].to_vec();
            cand.extend_from_slice(suf.as_bytes());
            if !used.contains(&cand) {
                return cand;
            }
        }
        unreachable!()
    } else {
        let (raw_b, raw_e) = match name.rfind('.') {
            Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
            _ => (name, ""),
        };
        let mut base = sanitize_iso_chars(raw_b, 8);
        if base.is_empty() {
            base.push(b'_');
        }
        let ext = sanitize_iso_chars(raw_e, 3);
        let format_file = |b: &[u8], e: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(b.len() + 1 + e.len() + 2);
            v.extend_from_slice(b);
            v.push(b'.');
            v.extend_from_slice(e);
            v.extend_from_slice(b";1");
            v
        };
        let first = format_file(&base, &ext);
        if !used.contains(&first) {
            return first;
        }
        for idx in 1u32..100_000 {
            let suf = format!("_{idx}");
            let keep = 8usize.saturating_sub(suf.len()).min(base.len());
            let mut b2 = base[..keep].to_vec();
            b2.extend_from_slice(suf.as_bytes());
            let cand = format_file(&b2, &ext);
            if !used.contains(&cand) {
                return cand;
            }
        }
        unreachable!()
    }
}

fn encode_joliet_name(name: &str, is_dir: bool) -> Vec<u8> {
    let mut units: Vec<u16> = name.encode_utf16().take(64).collect();
    if !is_dir {
        units.push(b';' as u16);
        units.push(b'1' as u16);
    }
    let mut out = Vec::with_capacity(units.len() * 2);
    for u in units {
        out.extend_from_slice(&u.to_be_bytes());
    }
    out
}

fn bfs_dir_indices(dirs: &[DirNode]) -> Vec<usize> {
    let mut order = vec![0usize];
    let mut head = 0usize;
    while head < order.len() {
        let cur = order[head];
        head += 1;
        for &sub in &dirs[cur].subdirs {
            order.push(sub);
        }
    }
    order
}

fn calc_path_table_len(dirs: &[DirNode], bfs: &[usize], joliet: bool) -> usize {
    let mut total = 0usize;
    for &idx in bfs {
        let id_len = if idx == 0 {
            1
        } else if joliet {
            dirs[idx].joliet_name.len()
        } else {
            dirs[idx].iso_name.len()
        };
        total += 8 + id_len + (id_len & 1);
    }
    total
}

fn encode_path_table(dirs: &[DirNode], bfs: &[usize], joliet: bool, big_endian: bool) -> Vec<u8> {
    let mut rank_of = vec![0u16; dirs.len()];
    for (pos, &idx) in bfs.iter().enumerate() {
        rank_of[idx] = (pos + 1) as u16;
    }
    let mut out = Vec::new();
    for &idx in bfs {
        let name_bytes: &[u8] = if idx == 0 {
            &[0u8]
        } else if joliet {
            &dirs[idx].joliet_name
        } else {
            &dirs[idx].iso_name
        };
        let lba = if joliet {
            dirs[idx].joliet_lba
        } else {
            dirs[idx].pvd_lba
        };
        let parent_num = rank_of[dirs[idx].parent_idx];
        out.push(name_bytes.len() as u8);
        out.push(0); // extended attr len
        if big_endian {
            out.extend_from_slice(&lba.to_be_bytes());
            out.extend_from_slice(&parent_num.to_be_bytes());
        } else {
            out.extend_from_slice(&lba.to_le_bytes());
            out.extend_from_slice(&parent_num.to_le_bytes());
        }
        out.extend_from_slice(name_bytes);
        if name_bytes.len() % 2 == 1 {
            out.push(0);
        }
    }
    out
}

// ── Rock Ridge SUSP Entries ─────────────────────────────────────────────────

fn rr_sp() -> [u8; 7] {
    [b'S', b'P', 7, 1, 0xBE, 0xEF, 0x00]
}

fn rr_px(mode: u32, is_dir: bool, nlink: u32) -> [u8; 36] {
    let full_mode = (mode & 0o7777) | if is_dir { 0o040000 } else { 0o100000 };
    let mut b = [0u8; 36];
    b[0] = b'P';
    b[1] = b'X';
    b[2] = 36;
    b[3] = 1;
    put_both32(&mut b, 4, full_mode);
    put_both32(&mut b, 12, nlink);
    put_both32(&mut b, 20, 0); // uid 0 (-r rationalized)
    put_both32(&mut b, 28, 0); // gid 0 (-r rationalized)
    b
}

fn rr_tf(unix_secs: u64) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0] = b'T';
    b[1] = b'F';
    b[2] = 12;
    b[3] = 1;
    b[4] = 0x02; // MODIFY timestamp present (7-byte format)
    b[5..12].copy_from_slice(&iso_time7(unix_secs));
    b
}

fn rr_nm(name: &str) -> Vec<u8> {
    let nb = name.as_bytes();
    let mut b = Vec::with_capacity(5 + nb.len());
    b.push(b'N');
    b.push(b'M');
    b.push((5 + nb.len()) as u8);
    b.push(1);
    b.push(0); // flags = 0 (complete name)
    b.extend_from_slice(nb);
    b
}

fn rr_ce(block_lba: u32, offset: u32, length: u32) -> [u8; 28] {
    let mut b = [0u8; 28];
    b[0] = b'C';
    b[1] = b'E';
    b[2] = 28;
    b[3] = 1;
    put_both32(&mut b, 4, block_lba);
    put_both32(&mut b, 12, offset);
    put_both32(&mut b, 20, length);
    b
}

fn build_rr_er_entry() -> Vec<u8> {
    const ID: &[u8] = b"IEEE_P1282";
    const DESC: &[u8] =
        b"THE IEEE P1282 PROTOCOL PROVIDES SUPPORT FOR POSIX FILE SYSTEM SEMANTICS.";
    const SRC: &[u8] = b"PLEASE SEE THE IEEE P1282 SPECIFICATION AVAILABLE FROM THE IEEE.";
    let total = 8 + ID.len() + DESC.len() + SRC.len();
    let mut b = Vec::with_capacity(total);
    b.push(b'E');
    b.push(b'R');
    b.push(total as u8);
    b.push(1);
    b.push(ID.len() as u8);
    b.push(DESC.len() as u8);
    b.push(SRC.len() as u8);
    b.push(1); // ext_ver
    b.extend_from_slice(ID);
    b.extend_from_slice(DESC);
    b.extend_from_slice(SRC);
    b
}

#[derive(Clone)]
struct RawDirRec {
    extent_lba: u32,
    data_len: u32,
    mtime: u64,
    is_dir: bool,
    ident: Vec<u8>,
    su_inline: Vec<u8>,
    su_ce_payload: Option<Vec<u8>>,
}

fn build_pvd_raw_records(
    dirs: &[DirNode],
    idx: usize,
    rr_er_lba: u32,
    er_len: u32,
) -> Vec<RawDirRec> {
    let d = &dirs[idx];
    let parent = &dirs[d.parent_idx];
    let self_nlink = 2 + d.subdirs.len() as u32;
    let parent_nlink = 2 + parent.subdirs.len() as u32;

    let mut recs = Vec::with_capacity(2 + d.subdirs.len() + d.files.len());

    // "." record
    let mut dot_su = Vec::new();
    if idx == 0 {
        dot_su.extend_from_slice(&rr_sp());
    }
    dot_su.extend_from_slice(&rr_px(d.mode, true, self_nlink));
    dot_su.extend_from_slice(&rr_tf(d.mtime));
    if idx == 0 {
        dot_su.extend_from_slice(&rr_ce(rr_er_lba, 0, er_len));
    }
    recs.push(RawDirRec {
        extent_lba: d.pvd_lba,
        data_len: d.pvd_len,
        mtime: d.mtime,
        is_dir: true,
        ident: vec![0x00],
        su_inline: dot_su,
        su_ce_payload: None,
    });

    // ".." record
    let mut dotdot_su = Vec::new();
    dotdot_su.extend_from_slice(&rr_px(parent.mode, true, parent_nlink));
    dotdot_su.extend_from_slice(&rr_tf(parent.mtime));
    recs.push(RawDirRec {
        extent_lba: parent.pvd_lba,
        data_len: parent.pvd_len,
        mtime: parent.mtime,
        is_dir: true,
        ident: vec![0x01],
        su_inline: dotdot_su,
        su_ce_payload: None,
    });

    // Merge subdirs and files sorted by ISO 9660 identifier (ECMA-119 §9.3)
    enum Child<'a> {
        Dir(&'a DirNode),
        File(&'a FileNode),
    }
    let mut children: Vec<Child<'_>> = Vec::with_capacity(d.subdirs.len() + d.files.len());
    for &sidx in &d.subdirs {
        children.push(Child::Dir(&dirs[sidx]));
    }
    for f in &d.files {
        children.push(Child::File(f));
    }
    children.sort_by(|a, b| {
        let ia = match a {
            Child::Dir(x) => &x.iso_name,
            Child::File(x) => &x.iso_name,
        };
        let ib = match b {
            Child::Dir(x) => &x.iso_name,
            Child::File(x) => &x.iso_name,
        };
        ia.cmp(ib)
    });

    for ch in children {
        match ch {
            Child::Dir(sub) => {
                let nlink = 2 + sub.subdirs.len() as u32;
                let (su_inline, su_ce) =
                    pack_child_su(&sub.iso_name, sub.mode, true, nlink, sub.mtime, &sub.name);
                recs.push(RawDirRec {
                    extent_lba: sub.pvd_lba,
                    data_len: sub.pvd_len,
                    mtime: sub.mtime,
                    is_dir: true,
                    ident: sub.iso_name.clone(),
                    su_inline,
                    su_ce_payload: su_ce,
                });
            }
            Child::File(f) => {
                let (su_inline, su_ce) =
                    pack_child_su(&f.iso_name, f.mode, false, 1, f.mtime, &f.name);
                recs.push(RawDirRec {
                    extent_lba: f.data_lba,
                    data_len: f.size,
                    mtime: f.mtime,
                    is_dir: false,
                    ident: f.iso_name.clone(),
                    su_inline,
                    su_ce_payload: su_ce,
                });
            }
        }
    }
    recs
}

fn pack_child_su(
    ident: &[u8],
    mode: u32,
    is_dir: bool,
    nlink: u32,
    mtime: u64,
    name: &str,
) -> (Vec<u8>, Option<Vec<u8>>) {
    let base_len = 33 + ident.len() + (1 - ident.len() % 2);
    let mut su = Vec::new();
    su.extend_from_slice(&rr_px(mode, is_dir, nlink));
    su.extend_from_slice(&rr_tf(mtime));
    let nm = rr_nm(name);
    let total_with_nm = base_len + su.len() + nm.len() + ((base_len + su.len() + nm.len()) & 1);
    if total_with_nm <= 254 && nm.len() <= 255 {
        su.extend_from_slice(&nm);
        (su, None)
    } else {
        // Long filename: place NM in a continuation area (`CE`)
        (su, Some(nm))
    }
}

fn measure_pvd_dir(dirs: &[DirNode], idx: usize, rr_er_lba: u32) -> (u32, usize) {
    let recs = build_pvd_raw_records(dirs, idx, rr_er_lba, 160);
    let mut sector_count = 1u32;
    let mut offset_in_sec = 0usize;
    let mut ce_bytes = 0usize;
    let mut ce_sectors = 0usize;
    for r in &recs {
        let extra_ce = if let Some(ref payload) = r.su_ce_payload {
            if ce_sectors == 0 || ce_bytes + payload.len() > ISO_SECTOR {
                ce_sectors += 1;
                ce_bytes = 0;
            }
            ce_bytes += payload.len();
            28usize
        } else {
            0usize
        };
        let base = 33 + r.ident.len() + (1 - r.ident.len() % 2);
        let mut rlen = base + r.su_inline.len() + extra_ce;
        rlen += rlen & 1;
        if offset_in_sec + rlen > ISO_SECTOR {
            sector_count += 1;
            offset_in_sec = 0;
        }
        offset_in_sec += rlen;
    }
    (sector_count, ce_sectors)
}

fn encode_pvd_dir(
    dirs: &[DirNode],
    idx: usize,
    rr_er_lba: u32,
    er_len: u32,
) -> (Vec<u8>, Vec<(u32, Vec<u8>)>) {
    let recs = build_pvd_raw_records(dirs, idx, rr_er_lba, er_len);
    let mut ce_blocks = dirs[idx].ce_blocks.clone();
    let mut ce_cur_idx = 0usize;
    let mut ce_cur_off = 0usize;

    let mut out = vec![0u8; dirs[idx].pvd_len as usize];
    let mut sec = 0usize;
    let mut pos_in_sec = 0usize;

    for mut r in recs {
        if let Some(payload) = r.su_ce_payload.take() {
            if ce_cur_off + payload.len() > ISO_SECTOR {
                ce_cur_idx += 1;
                ce_cur_off = 0;
            }
            let (ce_lba, ref mut ce_buf) = ce_blocks[ce_cur_idx];
            ce_buf[ce_cur_off..ce_cur_off + payload.len()].copy_from_slice(&payload);
            r.su_inline
                .extend_from_slice(&rr_ce(ce_lba, ce_cur_off as u32, payload.len() as u32));
            ce_cur_off += payload.len();
        }
        let encoded = serialize_iso_record(&r);
        if pos_in_sec + encoded.len() > ISO_SECTOR {
            sec += 1;
            pos_in_sec = 0;
        }
        let abs = sec * ISO_SECTOR + pos_in_sec;
        out[abs..abs + encoded.len()].copy_from_slice(&encoded);
        pos_in_sec += encoded.len();
    }
    (out, ce_blocks)
}

fn build_joliet_raw_records(dirs: &[DirNode], idx: usize) -> Vec<RawDirRec> {
    let d = &dirs[idx];
    let parent = &dirs[d.parent_idx];
    let mut recs = Vec::with_capacity(2 + d.subdirs.len() + d.files.len());
    recs.push(RawDirRec {
        extent_lba: d.joliet_lba,
        data_len: d.joliet_len,
        mtime: d.mtime,
        is_dir: true,
        ident: vec![0x00],
        su_inline: Vec::new(),
        su_ce_payload: None,
    });
    recs.push(RawDirRec {
        extent_lba: parent.joliet_lba,
        data_len: parent.joliet_len,
        mtime: parent.mtime,
        is_dir: true,
        ident: vec![0x01],
        su_inline: Vec::new(),
        su_ce_payload: None,
    });

    enum JChild<'a> {
        Dir(&'a DirNode),
        File(&'a FileNode),
    }
    let mut children: Vec<JChild<'_>> = Vec::with_capacity(d.subdirs.len() + d.files.len());
    for &sidx in &d.subdirs {
        children.push(JChild::Dir(&dirs[sidx]));
    }
    for f in &d.files {
        children.push(JChild::File(f));
    }
    children.sort_by(|a, b| {
        let ia = match a {
            JChild::Dir(x) => &x.joliet_name,
            JChild::File(x) => &x.joliet_name,
        };
        let ib = match b {
            JChild::Dir(x) => &x.joliet_name,
            JChild::File(x) => &x.joliet_name,
        };
        ia.cmp(ib)
    });

    for ch in children {
        match ch {
            JChild::Dir(sub) => recs.push(RawDirRec {
                extent_lba: sub.joliet_lba,
                data_len: sub.joliet_len,
                mtime: sub.mtime,
                is_dir: true,
                ident: sub.joliet_name.clone(),
                su_inline: Vec::new(),
                su_ce_payload: None,
            }),
            JChild::File(f) => recs.push(RawDirRec {
                extent_lba: f.data_lba,
                data_len: f.size,
                mtime: f.mtime,
                is_dir: false,
                ident: f.joliet_name.clone(),
                su_inline: Vec::new(),
                su_ce_payload: None,
            }),
        }
    }
    recs
}

fn measure_joliet_dir(dirs: &[DirNode], idx: usize) -> u32 {
    let recs = build_joliet_raw_records(dirs, idx);
    let mut secs = 1u32;
    let mut pos = 0usize;
    for r in &recs {
        let base = 33 + r.ident.len() + (1 - r.ident.len() % 2);
        let rlen = base + (base & 1);
        if pos + rlen > ISO_SECTOR {
            secs += 1;
            pos = 0;
        }
        pos += rlen;
    }
    secs
}

fn encode_joliet_dir(dirs: &[DirNode], idx: usize) -> Vec<u8> {
    let recs = build_joliet_raw_records(dirs, idx);
    let mut out = vec![0u8; dirs[idx].joliet_len as usize];
    let mut sec = 0usize;
    let mut pos_in_sec = 0usize;
    for r in recs {
        let encoded = serialize_iso_record(&r);
        if pos_in_sec + encoded.len() > ISO_SECTOR {
            sec += 1;
            pos_in_sec = 0;
        }
        let abs = sec * ISO_SECTOR + pos_in_sec;
        out[abs..abs + encoded.len()].copy_from_slice(&encoded);
        pos_in_sec += encoded.len();
    }
    out
}

fn serialize_iso_record(r: &RawDirRec) -> Vec<u8> {
    let base = 33 + r.ident.len() + (1 - r.ident.len() % 2);
    let mut total = base + r.su_inline.len();
    total += total & 1;
    let mut buf = vec![0u8; total];
    buf[0] = total as u8;
    buf[1] = 0; // ext attr len
    put_both32(&mut buf, 2, r.extent_lba);
    put_both32(&mut buf, 10, r.data_len);
    buf[18..25].copy_from_slice(&iso_time7(r.mtime));
    buf[25] = if r.is_dir { 0x02 } else { 0x00 };
    buf[26] = 0; // file unit size
    buf[27] = 0; // interleave gap
    put_both16(&mut buf, 28, 1); // volume sequence number
    buf[32] = r.ident.len() as u8;
    buf[33..33 + r.ident.len()].copy_from_slice(&r.ident);
    buf[base..base + r.su_inline.len()].copy_from_slice(&r.su_inline);
    buf
}

fn build_volume_descriptor(
    vd_type: u8,
    vol_id: &str,
    total_sectors: u32,
    path_table_bytes: u32,
    lpt_lba: u32,
    mpt_lba: u32,
    root_lba: u32,
    root_len: u32,
    mtime: u64,
    joliet: bool,
) -> [u8; ISO_SECTOR] {
    let mut vd = [0u8; ISO_SECTOR];
    vd[0] = vd_type;
    vd[1..6].copy_from_slice(b"CD001");
    vd[6] = 1;

    if joliet {
        put_joliet_padded(&mut vd[8..40], "");
        put_joliet_padded(&mut vd[40..72], vol_id);
        // UCS-2 Level 3 escape sequence `%/@`
        vd[88..91].copy_from_slice(&[0x25, 0x2F, 0x45]);
    } else {
        vd[8..40].fill(b' ');
        let mut vid = [b' '; 32];
        let vb = vol_id.as_bytes();
        vid[..vb.len().min(32)].copy_from_slice(&vb[..vb.len().min(32)]);
        vd[40..72].copy_from_slice(&vid);
    }

    put_both32(&mut vd, 80, total_sectors);
    put_both16(&mut vd, 120, 1); // volume set size
    put_both16(&mut vd, 124, 1); // volume sequence number
    put_both16(&mut vd, 128, ISO_SECTOR as u16); // logical block size
    put_both32(&mut vd, 132, path_table_bytes);
    vd[140..144].copy_from_slice(&lpt_lba.to_le_bytes());
    vd[148..152].copy_from_slice(&mpt_lba.to_be_bytes());

    // 34-byte root directory record at 156..190
    let root_rec = serialize_iso_record(&RawDirRec {
        extent_lba: root_lba,
        data_len: root_len,
        mtime,
        is_dir: true,
        ident: vec![0x00],
        su_inline: Vec::new(),
        su_ce_payload: None,
    });
    vd[156..190].copy_from_slice(&root_rec[..34]);

    if joliet {
        put_joliet_padded(&mut vd[190..318], "");
        put_joliet_padded(&mut vd[318..446], "");
        put_joliet_padded(&mut vd[446..574], "SEXBUILD");
        put_joliet_padded(&mut vd[574..702], "");
        vd[702..813].fill(b' ');
    } else {
        vd[190..813].fill(b' ');
        vd[574..582].copy_from_slice(b"SEXBUILD");
    }

    let dt17 = iso_time17(mtime);
    vd[813..830].copy_from_slice(&dt17); // creation
    vd[830..847].copy_from_slice(&dt17); // modification
    vd[847..864].copy_from_slice(&iso_time17_zero()); // expiration
    vd[864..881].copy_from_slice(&iso_time17_zero()); // effective
    vd[881] = 1; // file structure version
    vd
}

fn put_joliet_padded(dst: &mut [u8], text: &str) {
    let mut pos = 0usize;
    for u in text.encode_utf16() {
        if pos + 2 > dst.len() {
            break;
        }
        dst[pos..pos + 2].copy_from_slice(&u.to_be_bytes());
        pos += 2;
    }
    while pos + 2 <= dst.len() {
        dst[pos..pos + 2].copy_from_slice(&0x0020u16.to_be_bytes());
        pos += 2;
    }
}

fn build_el_torito_brvd(catalog_lba: u32) -> [u8; ISO_SECTOR] {
    let mut b = [0u8; ISO_SECTOR];
    b[0] = 0; // Boot Record
    b[1..6].copy_from_slice(b"CD001");
    b[6] = 1;
    b[7..30].copy_from_slice(b"EL TORITO SPECIFICATION");
    b[0x47..0x4B].copy_from_slice(&catalog_lba.to_le_bytes());
    b
}

fn build_boot_catalog(
    bios_lba: u32,
    bios_load_sectors: u16,
    uefi_lba: u32,
    uefi_load_sectors: u16,
) -> [u8; ISO_SECTOR] {
    let mut cat = [0u8; ISO_SECTOR];

    // Entry 0 (0..32): Validation Entry (platform 0 = 80x86 BIOS)
    cat[0] = 0x01; // Header ID
    cat[1] = 0x00; // Platform ID: 80x86
    cat[30] = 0x55;
    cat[31] = 0xAA;
    let sum: u16 = (0..16)
        .filter(|&i| i != 14)
        .fold(0u16, |acc, i| acc.wrapping_add(le16(&cat, i * 2)));
    let checksum = 0u16.wrapping_sub(sum);
    cat[28..30].copy_from_slice(&checksum.to_le_bytes());

    // Entry 1 (32..64): Initial/Default Entry (BIOS CD boot)
    cat[32] = 0x88; // Bootable
    cat[33] = 0x00; // No emulation
    cat[38..40].copy_from_slice(&bios_load_sectors.to_le_bytes());
    cat[40..44].copy_from_slice(&bios_lba.to_le_bytes());

    // Entry 2 (64..96): Section Header Entry (Final section `0x91`, platform `0xEF` = UEFI)
    cat[64] = 0x91;
    cat[65] = 0xEF;
    cat[66..68].copy_from_slice(&1u16.to_le_bytes()); // 1 section entry follows

    // Entry 3 (96..128): Section Entry (UEFI `limine-uefi-cd.bin`)
    cat[96] = 0x88; // Bootable
    cat[97] = 0x00; // No emulation
    cat[102..104].copy_from_slice(&uefi_load_sectors.to_le_bytes());
    cat[104..108].copy_from_slice(&uefi_lba.to_le_bytes());

    cat
}

/// Patch the El Torito `boot-info-table` at bytes `8..64` of `limine-bios-cd.bin`
/// (exact match to `xorriso -boot-info-table`).
pub fn patch_boot_info_table(
    bios_cd_bin: &mut [u8],
    bios_lba: u32,
    bios_byte_len: u32,
) -> Result<(), String> {
    if bios_cd_bin.len() < 64 || bios_cd_bin.len() % 4 != 0 {
        return Err(format!(
            "limine-bios-cd.bin invalid size ({}) for El Torito boot-info-table",
            bios_cd_bin.len()
        ));
    }
    let mut checksum = 0u32;
    for chunk in bios_cd_bin[64..].chunks_exact(4) {
        let w = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        checksum = checksum.wrapping_add(w);
    }
    bios_cd_bin[8..12].copy_from_slice(&16u32.to_le_bytes()); // PVD LBA = 16
    bios_cd_bin[12..16].copy_from_slice(&bios_lba.to_le_bytes());
    bios_cd_bin[16..20].copy_from_slice(&bios_byte_len.to_le_bytes());
    bios_cd_bin[20..24].copy_from_slice(&checksum.to_le_bytes());
    bios_cd_bin[24..64].fill(0);
    Ok(())
}

/// Write Protective MBR + Primary & Secondary Hybrid GPT matching
/// `xorriso -efi-boot-part --efi-boot-image --protective-msdos-label`, so BOTH:
/// 1. UEFI firmware finds the `EFI System` partition pointing to `limine-uefi-cd.bin`
/// 2. `./limine/limine bios-install` embeds BIOS Stage 2 cleanly into the unused tail
///    of the 32-sector primary (`LBA 2..34`) and secondary (`last_lba - 32..last_lba`) GPT arrays!
fn write_hybrid_gpt(
    image: &mut [u8],
    uefi_iso_lba: u32,
    uefi_512_sectors: u32,
) -> Result<(), String> {
    let total_512 = (image.len() / DISK_SECTOR) as u64;
    if total_512 < 128 {
        return Err("ISO image too small for hybrid GPT".to_string());
    }
    let last_lba = total_512 - 1;
    let first_usable = 64u64; // ISO LBA 16 = 32768 bytes = 512-byte LBA 64
    let backup_entries_lba = last_lba - 32; // 32 512-byte sectors right before secondary header
    let last_usable = backup_entries_lba - 1;

    let efi_start = (uefi_iso_lba as u64) * 4;
    let efi_end = efi_start + (uefi_512_sectors as u64) - 1;
    if efi_start < first_usable || efi_end > last_usable {
        return Err("UEFI boot image falls outside GPT usable LBA bounds".to_string());
    }

    // Deterministic version-4 GUIDs derived from the ISO's PVD + Boot Catalog digest
    let seed = sha256_bytes(&image[16 * ISO_SECTOR..20 * ISO_SECTOR]);
    let make_guid = |tag: u8| -> [u8; 16] {
        let mut g = [0u8; 16];
        g.copy_from_slice(&seed[..16]);
        g[0] ^= tag;
        g[7] = (g[7] & 0x0F) | 0x40;
        g[8] = (g[8] & 0x3F) | 0x80;
        g
    };
    let disk_guid = make_guid(0x00);

    // 128 entries * 128 bytes = 16,384 bytes = 32 512-byte sectors
    let entry_count = 128u32;
    let entry_size = 128u32;
    let mut entries_raw = vec![0u8; (entry_count * entry_size) as usize];
    let mut slot = 0usize;

    let mut push_part =
        |type_guid: [u8; 16], part_guid: [u8; 16], start: u64, end: u64, flags: u64, name: &str| {
            let e = &mut entries_raw[slot * 128..(slot + 1) * 128];
            e[0..16].copy_from_slice(&type_guid);
            e[16..32].copy_from_slice(&part_guid);
            e[32..40].copy_from_slice(&start.to_le_bytes());
            e[40..48].copy_from_slice(&end.to_le_bytes());
            e[48..56].copy_from_slice(&flags.to_le_bytes());
            for (i, u) in name.encode_utf16().take(36).enumerate() {
                e[56 + i * 2..58 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            slot += 1;
        };

    // Match xorriso's Gap0 + EFI boot partition + Gap1 layout
    let part_flags = 0x1000_0000_0000_0001u64;
    if efi_start > first_usable {
        push_part(
            GPT_TYPE_BASIC_DATA,
            make_guid(0x01),
            first_usable,
            efi_start - 1,
            part_flags,
            "Gap0",
        );
    }
    push_part(
        GPT_TYPE_ESP,
        make_guid(0x02),
        efi_start,
        efi_end,
        part_flags,
        "EFI boot partition",
    );
    if efi_end < last_usable {
        push_part(
            GPT_TYPE_BASIC_DATA,
            make_guid(0x03),
            efi_end + 1,
            last_usable,
            part_flags,
            "Gap1",
        );
    }

    let entries_crc = crc32(&entries_raw);

    let encode_gpt_hdr = |my_lba: u64, alt_lba: u64, entries_lba: u64| -> [u8; DISK_SECTOR] {
        let mut h = [0u8; DISK_SECTOR];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&my_lba.to_le_bytes());
        h[32..40].copy_from_slice(&alt_lba.to_le_bytes());
        h[40..48].copy_from_slice(&first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&last_usable.to_le_bytes());
        h[56..72].copy_from_slice(&disk_guid);
        h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        h[80..84].copy_from_slice(&entry_count.to_le_bytes());
        h[84..88].copy_from_slice(&entry_size.to_le_bytes());
        h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        let hdr_crc = crc32(&h[..92]);
        h[16..20].copy_from_slice(&hdr_crc.to_le_bytes());
        h
    };

    // Protective MBR at LBA 0
    {
        let mbr = &mut image[0..DISK_SECTOR];
        mbr.fill(0);
        // Deterministic disk signature at 440..444
        mbr[440..444].copy_from_slice(&seed[16..20]);
        let p1 = &mut mbr[446..462];
        p1[0] = 0x00;
        p1[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
        p1[4] = 0xEE;
        p1[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        p1[8..12].copy_from_slice(&1u32.to_le_bytes());
        p1[12..16].copy_from_slice(&(last_lba.min(0xFFFF_FFFF) as u32).to_le_bytes());
        mbr[510] = 0x55;
        mbr[511] = 0xAA;
    }

    // Primary GPT Header (LBA 1) + Primary Entry Array (LBAs 2..34)
    let pri_hdr = encode_gpt_hdr(1, last_lba, 2);
    image[DISK_SECTOR..2 * DISK_SECTOR].copy_from_slice(&pri_hdr);
    image[2 * DISK_SECTOR..34 * DISK_SECTOR].copy_from_slice(&entries_raw);

    // Secondary Entry Array (last_lba - 32 .. last_lba) + Secondary GPT Header (last_lba)
    let sec_ent_off = (backup_entries_lba as usize) * DISK_SECTOR;
    image[sec_ent_off..sec_ent_off + entries_raw.len()].copy_from_slice(&entries_raw);
    let sec_hdr = encode_gpt_hdr(last_lba, 1, backup_entries_lba);
    let sec_hdr_off = (last_lba as usize) * DISK_SECTOR;
    image[sec_hdr_off..sec_hdr_off + DISK_SECTOR].copy_from_slice(&sec_hdr);

    Ok(())
}

// ── Timestamps ──────────────────────────────────────────────────────────────

fn unix_to_ymdhms(unix_secs: u64) -> (i32, u8, u8, u8, u8, u8) {
    let days = (unix_secs / 86400) as i64;
    let rem = unix_secs % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    let y = y.clamp(1970, 2155) as i32;
    (
        y,
        m as u8,
        d as u8,
        (rem / 3600) as u8,
        ((rem % 3600) / 60) as u8,
        (rem % 60) as u8,
    )
}

fn iso_time7(unix_secs: u64) -> [u8; 7] {
    let (y, m, d, hh, mm, ss) = unix_to_ymdhms(unix_secs);
    [(y - 1900) as u8, m, d, hh, mm, ss, 0]
}

fn iso_time17(unix_secs: u64) -> [u8; 17] {
    let (y, m, d, hh, mm, ss) = unix_to_ymdhms(unix_secs);
    let s = format!("{y:04}{m:02}{d:02}{hh:02}{mm:02}{ss:02}00");
    let mut out = [0u8; 17];
    out[..16].copy_from_slice(s.as_bytes());
    out[16] = 0; // GMT offset 0
    out
}

fn iso_time17_zero() -> [u8; 17] {
    let mut out = [b'0'; 17];
    out[16] = 0;
    out
}

// ── Pure-Rust ISO 9660 + Rock Ridge + Joliet + El Torito Reader (for Parity) ─

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElToritoSummary {
    pub bios_bootable: bool,
    pub bios_media_type: u8,
    pub bios_load_sectors: u16,
    pub bios_image_bytes: Vec<u8>,
    pub uefi_bootable: bool,
    pub uefi_media_type: u8,
    pub uefi_load_sectors: u16,
    pub uefi_image_bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct IsoInspection {
    /// Complete recursive Rock Ridge file/dir tree (`None` = dir, `Some(bytes)` = file)
    pub rock_ridge_tree: BTreeMap<String, Option<Vec<u8>>>,
    /// Complete recursive Joliet file/dir tree (`None` = dir, `Some(bytes)` = file)
    pub joliet_tree: BTreeMap<String, Option<Vec<u8>>>,
    pub el_torito: ElToritoSummary,
    pub has_protective_mbr: bool,
    pub gpt_esp_bytes: Option<Vec<u8>>,
}

/// Inspect an ISO 9660 image across Rock Ridge, Joliet, El Torito, and Hybrid GPT.
pub fn inspect_iso(iso_bytes: &[u8]) -> Result<IsoInspection, String> {
    if iso_bytes.len() < 20 * ISO_SECTOR {
        return Err("ISO image too small".to_string());
    }
    let mut pvd: Option<&[u8]> = None;
    let mut joliet: Option<&[u8]> = None;
    let mut boot_cat_lba: Option<u32> = None;

    for lba in 16..80 {
        let off = lba * ISO_SECTOR;
        if off + ISO_SECTOR > iso_bytes.len() {
            break;
        }
        let vd = &iso_bytes[off..off + ISO_SECTOR];
        if &vd[1..6] != b"CD001" {
            break;
        }
        match vd[0] {
            0 if &vd[7..30] == b"EL TORITO SPECIFICATION" => {
                boot_cat_lba = Some(le32(vd, 0x47));
            }
            1 if pvd.is_none() => pvd = Some(vd),
            2 if joliet.is_none()
                && vd[88] == 0x25
                && vd[89] == 0x2F
                && matches!(vd[90], 0x40 | 0x43 | 0x45) =>
            {
                joliet = Some(vd);
            }
            255 => break,
            _ => {}
        }
    }

    let pvd = pvd.ok_or_else(|| "missing ISO Primary Volume Descriptor".to_string())?;
    let joliet = joliet.ok_or_else(|| "missing ISO Joliet Volume Descriptor".to_string())?;
    let cat_lba = boot_cat_lba.ok_or_else(|| "missing El Torito Boot Record".to_string())?;

    let pvd_root_lba = le32(pvd, 156 + 2) as usize;
    let pvd_root_len = le32(pvd, 156 + 10) as usize;
    let rr_skip = detect_rr_skip(iso_bytes, pvd_root_lba, pvd_root_len)
        .ok_or_else(|| "ISO missing Rock Ridge SP signature".to_string())?;

    let mut rock_ridge_tree = BTreeMap::new();
    walk_iso_dir(
        iso_bytes,
        pvd_root_lba,
        pvd_root_len,
        Some(rr_skip),
        false,
        "",
        &mut rock_ridge_tree,
    )?;

    let jol_root_lba = le32(joliet, 156 + 2) as usize;
    let jol_root_len = le32(joliet, 156 + 10) as usize;
    let mut joliet_tree = BTreeMap::new();
    walk_iso_dir(
        iso_bytes,
        jol_root_lba,
        jol_root_len,
        None,
        true,
        "",
        &mut joliet_tree,
    )?;

    let el_torito = parse_el_torito(iso_bytes, cat_lba as usize)?;
    let (has_protective_mbr, gpt_esp_bytes) = parse_hybrid_gpt_esp(iso_bytes)?;

    Ok(IsoInspection {
        rock_ridge_tree,
        joliet_tree,
        el_torito,
        has_protective_mbr,
        gpt_esp_bytes,
    })
}

fn detect_rr_skip(iso: &[u8], root_lba: usize, root_len: usize) -> Option<usize> {
    let at = root_lba * ISO_SECTOR;
    let d = iso.get(at..at + root_len.min(ISO_SECTOR))?;
    let rl = *d.first()? as usize;
    if rl < 34 || rl > d.len() {
        return None;
    }
    let su = &d[34..rl];
    if su.len() >= 7 && &su[0..2] == b"SP" && su[4] == 0xBE && su[5] == 0xEF {
        Some(su[6] as usize)
    } else {
        None
    }
}

fn walk_iso_dir(
    iso: &[u8],
    lba: usize,
    len: usize,
    rr_skip: Option<usize>,
    joliet: bool,
    prefix: &str,
    out: &mut BTreeMap<String, Option<Vec<u8>>>,
) -> Result<(), String> {
    let start = lba * ISO_SECTOR;
    let data = iso
        .get(start..start + len)
        .ok_or_else(|| "ISO directory extent out of bounds".to_string())?;
    let mut pos = 0usize;
    while pos < data.len() {
        let rl = data[pos] as usize;
        let sec_end = (pos / ISO_SECTOR + 1) * ISO_SECTOR;
        if rl == 0 {
            pos = sec_end;
            continue;
        }
        if rl < 34 || pos + rl > sec_end.min(data.len()) {
            return Err("corrupt ISO directory record".to_string());
        }
        let rec = &data[pos..pos + rl];
        pos += rl;
        let nl = rec[32] as usize;
        let raw_name = &rec[33..33 + nl];
        if nl == 1 && raw_name[0] <= 1 {
            continue;
        }
        let flags = rec[25];
        let ext_lba = le32(rec, 2) as usize;
        let ext_len = le32(rec, 10) as usize;

        let name = if let Some(skip) = rr_skip {
            let su_start = 33 + nl + (1 - nl % 2) + skip;
            let su = rec.get(su_start.min(rl)..).unwrap_or(&[]);
            read_rr_name(iso, su)?
                .unwrap_or_else(|| strip_iso_ver(&String::from_utf8_lossy(raw_name)))
        } else if joliet {
            let mut u16s = Vec::with_capacity(raw_name.len() / 2);
            for c in raw_name.chunks_exact(2) {
                u16s.push(u16::from_be_bytes([c[0], c[1]]));
            }
            let s: String = char::decode_utf16(u16s)
                .map(|r| r.unwrap_or('\u{FFFD}'))
                .collect();
            strip_iso_ver(&s)
        } else {
            strip_iso_ver(&String::from_utf8_lossy(raw_name))
        };

        let full = format!("{prefix}/{name}");
        if flags & 0x02 != 0 {
            out.insert(full.clone(), None);
            walk_iso_dir(iso, ext_lba, ext_len, rr_skip, joliet, &full, out)?;
        } else {
            let bytes = if ext_len == 0 {
                Vec::new()
            } else {
                let foff = ext_lba * ISO_SECTOR;
                iso.get(foff..foff + ext_len)
                    .ok_or_else(|| format!("ISO file extent out of bounds: {full}"))?
                    .to_vec()
            };
            out.insert(full, Some(bytes));
        }
    }
    Ok(())
}

fn read_rr_name(iso: &[u8], first_su: &[u8]) -> Result<Option<String>, String> {
    let mut su = first_su.to_vec();
    let mut name: Option<String> = None;
    for _ in 0..16 {
        let mut next_ce: Option<(usize, usize, usize)> = None;
        let mut p = 0usize;
        while p + 4 <= su.len() {
            let sig = [su[p], su[p + 1]];
            let sl = su[p + 2] as usize;
            if sl < 4 || p + sl > su.len() {
                break;
            }
            let e = &su[p..p + sl];
            match &sig {
                b"NM" if sl >= 5 && e[4] & 0x06 == 0 => {
                    name.get_or_insert_with(String::new)
                        .push_str(&String::from_utf8_lossy(&e[5..]));
                }
                b"CE" if sl >= 28 => {
                    next_ce = Some((
                        le32(e, 4) as usize,
                        le32(e, 12) as usize,
                        le32(e, 20) as usize,
                    ));
                }
                b"ST" => break,
                _ => {}
            }
            p += sl;
        }
        if let Some((blk, off, len)) = next_ce {
            let at = blk * ISO_SECTOR + off;
            su = iso
                .get(at..at + len)
                .ok_or_else(|| "Rock Ridge CE out of bounds".to_string())?
                .to_vec();
        } else {
            break;
        }
    }
    Ok(name.filter(|s| !s.is_empty()))
}

fn strip_iso_ver(s: &str) -> String {
    let base = match s.rfind(';') {
        Some(i) if s[i + 1..].bytes().all(|b| b.is_ascii_digit()) => &s[..i],
        _ => s,
    };
    base.strip_suffix('.').unwrap_or(base).to_string()
}

fn parse_el_torito(iso: &[u8], cat_lba: usize) -> Result<ElToritoSummary, String> {
    let at = cat_lba * ISO_SECTOR;
    let cat = iso
        .get(at..at + ISO_SECTOR)
        .ok_or_else(|| "El Torito catalog out of bounds".to_string())?;
    if cat[0] != 1 || cat[30] != 0x55 || cat[31] != 0xAA {
        return Err("invalid El Torito validation entry".to_string());
    }
    let sum = (0..16).fold(0u16, |acc, i| acc.wrapping_add(le16(cat, i * 2)));
    if sum != 0 {
        return Err("invalid El Torito validation checksum".to_string());
    }
    let bios_e = &cat[32..64];
    let bios_bootable = bios_e[0] == 0x88;
    let bios_media_type = bios_e[1];
    let bios_load_sectors = le16(bios_e, 6);
    let bios_rba = le32(bios_e, 8) as usize;

    // Verify El Torito boot-info-table on the BIOS image!
    let bios_off = bios_rba * ISO_SECTOR;
    if bios_off + 64 > iso.len() {
        return Err("BIOS boot image RBA out of bounds".to_string());
    }
    let pvd_lba = le32(iso, bios_off + 8);
    let recorded_lba = le32(iso, bios_off + 12) as usize;
    let recorded_len = le32(iso, bios_off + 16) as usize;
    let recorded_csum = le32(iso, bios_off + 20);
    if pvd_lba != 16 || recorded_lba != bios_rba || bios_off + recorded_len > iso.len() {
        return Err("invalid El Torito boot-info-table header in BIOS image".to_string());
    }
    let bios_full = &iso[bios_off..bios_off + recorded_len];
    let mut calc = 0u32;
    for chunk in bios_full[64..].chunks_exact(4) {
        calc = calc.wrapping_add(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    if calc != recorded_csum {
        return Err("El Torito boot-info-table checksum mismatch".to_string());
    }
    // Zero out the LBA-dependent field (`12..16`) when comparing BIOS image payload across tools,
    // since PVD=16, len, and checksum of `64..end` are identical!
    let mut bios_normalized = bios_full.to_vec();
    bios_normalized[12..16].fill(0);

    // Section header at 64..96 (EFI = 0xEF)
    let sh = &cat[64..96];
    if !matches!(sh[0], 0x90 | 0x91) || sh[1] != 0xEF || le16(sh, 2) < 1 {
        return Err("missing El Torito UEFI (0xEF) section header".to_string());
    }
    let uefi_e = &cat[96..128];
    let uefi_bootable = uefi_e[0] == 0x88;
    let uefi_media_type = uefi_e[1];
    let uefi_load_sectors = le16(uefi_e, 6);
    let uefi_rba = le32(uefi_e, 8) as usize;
    let uefi_off = uefi_rba * ISO_SECTOR;
    let uefi_len = (uefi_load_sectors as usize) * DISK_SECTOR;
    let uefi_image_bytes = iso
        .get(uefi_off..uefi_off + uefi_len)
        .ok_or_else(|| "UEFI boot image RBA out of bounds".to_string())?
        .to_vec();

    Ok(ElToritoSummary {
        bios_bootable,
        bios_media_type,
        bios_load_sectors,
        bios_image_bytes: bios_normalized,
        uefi_bootable,
        uefi_media_type,
        uefi_load_sectors,
        uefi_image_bytes,
    })
}

fn parse_hybrid_gpt_esp(iso: &[u8]) -> Result<(bool, Option<Vec<u8>>), String> {
    if iso.len() < 34 * DISK_SECTOR {
        return Ok((false, None));
    }
    let mbr = &iso[..DISK_SECTOR];
    let has_sig = mbr[510] == 0x55 && mbr[511] == 0xAA;
    let has_ee = (0..4).any(|i| mbr[446 + i * 16 + 4] == 0xEE);
    if !has_sig || !has_ee {
        return Ok((false, None));
    }
    let hdr = &iso[DISK_SECTOR..2 * DISK_SECTOR];
    if &hdr[..8] != b"EFI PART" {
        return Ok((true, None));
    }
    let entries_lba = u64::from_le_bytes(hdr[72..80].try_into().unwrap()) as usize;
    let entry_count = le32(hdr, 80) as usize;
    let entry_size = le32(hdr, 84) as usize;
    let arr_off = entries_lba * DISK_SECTOR;
    let arr = iso
        .get(arr_off..arr_off + entry_count * entry_size)
        .ok_or_else(|| "GPT entry array out of bounds".to_string())?;
    for i in 0..entry_count {
        let e = &arr[i * entry_size..(i + 1) * entry_size];
        if e[0..16] == GPT_TYPE_ESP {
            let first = u64::from_le_bytes(e[32..40].try_into().unwrap()) as usize;
            let last = u64::from_le_bytes(e[40..48].try_into().unwrap()) as usize;
            let byte_off = first * DISK_SECTOR;
            let byte_end = (last + 1) * DISK_SECTOR;
            let esp = iso
                .get(byte_off..byte_end)
                .ok_or_else(|| "GPT ESP range out of bounds".to_string())?
                .to_vec();
            return Ok((true, Some(esp)));
        }
    }
    Ok((true, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn differential_iso_against_xorriso() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let limine_dir = repo.join("limine");
        if !limine_dir.join("limine-bios-cd.bin").is_file() {
            return;
        }

        let dir = std::env::temp_dir().join(format!("sexbuild-iso-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let iso_root = dir.join("iso_root");
        fs::create_dir_all(iso_root.join("boot/limine")).unwrap();
        fs::create_dir_all(iso_root.join("servers")).unwrap();
        fs::create_dir_all(iso_root.join("apps")).unwrap();
        fs::create_dir_all(iso_root.join("programs")).unwrap();
        fs::create_dir_all(iso_root.join("firmware")).unwrap();

        for name in [
            "limine-bios-cd.bin",
            "limine-uefi-cd.bin",
            "limine-bios.sys",
        ] {
            fs::copy(
                limine_dir.join(name),
                iso_root.join("boot/limine").join(name),
            )
            .unwrap();
        }
        fs::write(
            iso_root.join("limine.cfg"),
            "TIMEOUT=1\n:SexOS\n    PROTOCOL=limine\n    KERNEL_PATH=boot:///sexos-kernel\n",
        )
        .unwrap();
        fs::write(iso_root.join("sexos-kernel"), vec![0x7F; 12_345]).unwrap();
        fs::write(iso_root.join("servers/silk-shell"), b"silk-shell-elf").unwrap();
        fs::write(iso_root.join("servers/sexgpu-nv"), b"sexgpu-nv-elf").unwrap();
        fs::write(iso_root.join("apps/purple-scanout"), b"purple-elf").unwrap();
        fs::write(iso_root.join("programs/stdhello"), b"stdhello-elf").unwrap();
        fs::write(iso_root.join("firmware/NVGSP.PAK"), b"SEXNVFW1-dummy").unwrap();

        let ours_iso = dir.join("ours.iso");
        build_iso(&iso_root, &ours_iso).unwrap();

        // Inspect with our own reader
        let ours_bytes = fs::read(&ours_iso).unwrap();
        let ours_info = inspect_iso(&ours_bytes).unwrap();
        assert!(ours_info.has_protective_mbr);
        assert!(ours_info.gpt_esp_bytes.is_some());

        // Compare against real `xorriso` on macOS/Linux!
        if Command::new("xorriso").arg("-version").output().is_ok() {
            // Verify xorriso itself accepts our generated ISO without any error/warning
            // and recognizes El Torito BIOS + UEFI + GPT ESP!
            let rep = Command::new("xorriso")
                .args(["-indev"])
                .arg(&ours_iso)
                .args(["-report_el_torito", "plain", "-report_system_area", "plain"])
                .output()
                .unwrap();
            let rep_text = String::from_utf8_lossy(&rep.stdout);
            assert!(
                rep.status.success(),
                "xorriso rejected our ISO: {}",
                String::from_utf8_lossy(&rep.stderr)
            );
            assert!(rep_text.contains("El Torito boot img :   1  BIOS  y   none"));
            assert!(rep_text.contains("El Torito boot img :   2  UEFI  y   none"));
            assert!(rep_text.contains("boot-info-table"));
            assert!(rep_text.contains("EFI boot partition"));

            // Also build reference ISO with xorriso and compare every file + boot record!
            let ref_iso = dir.join("ref.iso");
            let st = Command::new("xorriso")
                .args([
                    "-as",
                    "mkisofs",
                    "-R",
                    "-r",
                    "-J",
                    "-b",
                    "boot/limine/limine-bios-cd.bin",
                    "-no-emul-boot",
                    "-boot-load-size",
                    "4",
                    "-boot-info-table",
                    "--efi-boot",
                    "boot/limine/limine-uefi-cd.bin",
                    "-efi-boot-part",
                    "--efi-boot-image",
                    "--protective-msdos-label",
                ])
                .arg(&iso_root)
                .arg("-o")
                .arg(&ref_iso)
                .output()
                .unwrap();
            assert!(st.status.success());

            let ref_info = inspect_iso(&fs::read(&ref_iso).unwrap()).unwrap();
            // Every non-catalog file & directory in Rock Ridge and Joliet must match byte-for-byte!
            let strip_cat = |mut m: BTreeMap<String, Option<Vec<u8>>>| {
                m.remove("/boot.catalog");
                // Normalize boot-info-table LBA bytes 12..16 inside limine-bios-cd.bin
                if let Some(Some(b)) = m.get_mut("/boot/limine/limine-bios-cd.bin") {
                    b[12..16].fill(0);
                    b[20..24].fill(0);
                }
                m
            };
            assert_eq!(
                strip_cat(ours_info.rock_ridge_tree),
                strip_cat(ref_info.rock_ridge_tree)
            );
            assert_eq!(
                strip_cat(ours_info.joliet_tree),
                strip_cat(ref_info.joliet_tree)
            );
            assert_eq!(ours_info.el_torito, ref_info.el_torito);
            assert_eq!(ours_info.gpt_esp_bytes, ref_info.gpt_esp_bytes);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
