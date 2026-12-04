// SPDX-License-Identifier: BSD-2-Clause
//
// Pure-Rust port of Limine's `bios-install` (`limine/limine.c`, v7.13.3) and
// SexOS's `scripts/patch_limine_bios.py`.
//
// Copyright (C) 2019-2024 mintsuki and contributors.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this
//    list of conditions and the following disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice,
//    this list of conditions and the following disclaimer in the documentation
//    and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
// ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
// WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
// FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
// CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
// OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::crc32::crc32;
use crate::deflate::{deflate_raw_best, inflate_gzip_at};
use crate::limine_hdd_data::BINARY_LIMINE_HDD_BIN_DATA;
use crate::sha256::sha256_hex;

const GPT_HEADER_BYTES: usize = 92;
const GPT_ENTRY_MIN_READ: usize = 128;
const UNINSTALL_DATA_MAX: usize = 256;

#[derive(Debug, Clone, Default)]
pub struct BiosInstallOptions {
    pub force_mbr: bool,
    pub uninstall: bool,
    pub uninstall_data_file: Option<PathBuf>,
    pub gpt_partition_index: Option<u32>, // 1-based, matching `limine bios-install <dev> [idx]`
    pub quiet: bool,
    pub custom_hdd_data: Option<Vec<u8>>,
}

#[derive(Clone)]
struct UninstallEntry {
    loc: u64,
    data: Vec<u8>,
}

struct BlockDevice {
    file: File,
    block_size: usize,
    cached_block: Option<u64>,
    cache_dirty: bool,
    cache: Vec<u8>,
    uninstalling: bool,
    uninstall_log: Vec<UninstallEntry>,
}

impl BlockDevice {
    fn open(path: &Path, quiet: bool) -> Result<Self, String> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("error: `{}`: {e}", path.display()))?;

        for &guess in &[512usize, 2048, 4096] {
            let mut cache = vec![0u8; guess];
            if file.seek(SeekFrom::Start(0)).is_ok() && file.read_exact(&mut cache).is_ok() {
                if !quiet {
                    eprintln!("Physical block size of {guess} bytes.");
                }
                return Ok(Self {
                    file,
                    block_size: guess,
                    cached_block: Some(0),
                    cache_dirty: false,
                    cache,
                    uninstalling: false,
                    uninstall_log: Vec::new(),
                });
            }
        }
        Err("error: device_init(): Couldn't determine block size of device.".to_string())
    }

    fn flush_cache(&mut self) -> Result<(), String> {
        if !self.cache_dirty {
            return Ok(());
        }
        let Some(blk) = self.cached_block else {
            return Ok(());
        };
        self.file
            .seek(SeekFrom::Start(blk * self.block_size as u64))
            .map_err(|e| format!("error: device_flush_cache(): seek(): {e}"))?;
        self.file
            .write_all(&self.cache)
            .map_err(|e| format!("error: device_flush_cache(): write(): {e}"))?;
        self.cache_dirty = false;
        Ok(())
    }

    fn cache_block(&mut self, block: u64) -> Result<(), String> {
        if self.cached_block == Some(block) {
            return Ok(());
        }
        if self.cache_dirty {
            self.flush_cache()?;
        }
        self.file
            .seek(SeekFrom::Start(block * self.block_size as u64))
            .map_err(|e| format!("error: device_cache_block(): seek(): {e}"))?;
        self.file
            .read_exact(&mut self.cache)
            .map_err(|e| format!("error: device_cache_block(): read(): {e}"))?;
        self.cached_block = Some(block);
        Ok(())
    }

    fn read_at(&mut self, loc: u64, out: &mut [u8]) -> Result<(), String> {
        let mut progress = 0usize;
        let bs = self.block_size as u64;
        while progress < out.len() {
            let cur = loc + progress as u64;
            let block = cur / bs;
            self.cache_block(block)?;
            let offset = (cur % bs) as usize;
            let chunk = (out.len() - progress).min(self.block_size - offset);
            out[progress..progress + chunk].copy_from_slice(&self.cache[offset..offset + chunk]);
            progress += chunk;
        }
        Ok(())
    }

    fn write_at(&mut self, loc: u64, buf: &[u8]) -> Result<(), String> {
        if !self.uninstalling {
            if self.uninstall_log.len() >= UNINSTALL_DATA_MAX {
                return Err("error: Too many uninstall data entries!".to_string());
            }
            let mut orig = vec![0u8; buf.len()];
            self.read_at(loc, &mut orig)?;
            self.uninstall_log.push(UninstallEntry { loc, data: orig });
        }
        let mut progress = 0usize;
        let bs = self.block_size as u64;
        while progress < buf.len() {
            let cur = loc + progress as u64;
            let block = cur / bs;
            self.cache_block(block)?;
            let offset = (cur % bs) as usize;
            let chunk = (buf.len() - progress).min(self.block_size - offset);
            self.cache[offset..offset + chunk].copy_from_slice(&buf[progress..progress + chunk]);
            self.cache_dirty = true;
            progress += chunk;
        }
        Ok(())
    }

    fn run_uninstall(&mut self, entries: &[UninstallEntry]) -> Result<(), String> {
        self.uninstalling = true;
        self.cache_dirty = false;
        self.cached_block = None;
        for e in entries {
            self.write_at(e.loc, &e.data)?;
        }
        self.flush_cache()
    }
}

fn store_uninstall_file(
    path: &Path,
    entries: &[UninstallEntry],
    quiet: bool,
) -> Result<(), String> {
    if !quiet {
        eprintln!("Storing uninstall data to file: `{}`...", path.display());
    }
    let mut f = File::create(path).map_err(|e| format!("error: `{}`: {e}", path.display()))?;
    f.write_all(&(entries.len() as u64).to_le_bytes())
        .map_err(|e| e.to_string())?;
    for e in entries {
        f.write_all(&e.loc.to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(&(e.data.len() as u64).to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(&e.data).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn load_uninstall_file(path: &Path, quiet: bool) -> Result<Vec<UninstallEntry>, String> {
    if !quiet {
        eprintln!("Loading uninstall data from file: `{}`...", path.display());
    }
    let mut f = File::open(path).map_err(|e| format!("error: `{}`: {e}", path.display()))?;
    let mut u8b = [0u8; 8];
    f.read_exact(&mut u8b).map_err(|e| e.to_string())?;
    let count = u64::from_le_bytes(u8b) as usize;
    if count > UNINSTALL_DATA_MAX {
        return Err("uninstall file exceeds UNINSTALL_DATA_MAX".to_string());
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        f.read_exact(&mut u8b).map_err(|e| e.to_string())?;
        let loc = u64::from_le_bytes(u8b);
        f.read_exact(&mut u8b).map_err(|e| e.to_string())?;
        let len = u64::from_le_bytes(u8b) as usize;
        let mut data = vec![0u8; len];
        f.read_exact(&mut data).map_err(|e| e.to_string())?;
        out.push(UninstallEntry { loc, data });
    }
    Ok(out)
}

#[derive(Clone, Copy)]
struct GptHeaderRaw {
    bytes: [u8; GPT_HEADER_BYTES],
}

impl GptHeaderRaw {
    fn read_from(dev: &mut BlockDevice, offset: u64) -> Result<Self, String> {
        let mut bytes = [0u8; GPT_HEADER_BYTES];
        dev.read_at(offset, &mut bytes)?;
        Ok(Self { bytes })
    }

    fn is_valid_sig(&self) -> bool {
        &self.bytes[0..8] == b"EFI PART"
    }

    fn alternate_lba(&self) -> u64 {
        u64::from_le_bytes(self.bytes[32..40].try_into().unwrap())
    }

    fn partition_entry_lba(&self) -> u64 {
        u64::from_le_bytes(self.bytes[72..80].try_into().unwrap())
    }

    fn number_of_partition_entries(&self) -> u32 {
        u32::from_le_bytes(self.bytes[80..84].try_into().unwrap())
    }

    fn size_of_partition_entry(&self) -> u32 {
        u32::from_le_bytes(self.bytes[84..88].try_into().unwrap())
    }

    fn update_entries_and_rehash(&mut self, new_count: u32, array_crc32: u32) {
        self.bytes[80..84].copy_from_slice(&new_count.to_le_bytes());
        self.bytes[88..92].copy_from_slice(&array_crc32.to_le_bytes());
        self.bytes[16..20].fill(0);
        let c = crc32(&self.bytes[..GPT_HEADER_BYTES]);
        self.bytes[16..20].copy_from_slice(&c.to_le_bytes());
    }
}

/// Load `limine/limine-bios-hdd.h` if present under `root`, else use the embedded
/// BSD-2-Clause `BINARY_LIMINE_HDD_BIN_DATA`.
pub fn load_hdd_bootloader_for_root(root: &Path) -> Result<Vec<u8>, String> {
    let hdr_path = root.join("limine/limine-bios-hdd.h");
    if hdr_path.is_file() {
        let text = fs::read_to_string(&hdr_path)
            .map_err(|e| format!("read {}: {e}", hdr_path.display()))?;
        return parse_c_hex_array(&text);
    }
    Ok(BINARY_LIMINE_HDD_BIN_DATA.to_vec())
}

pub fn bios_install_default(image_path: &Path, root: &Path) -> Result<(), String> {
    let hdd = load_hdd_bootloader_for_root(root)?;
    let opts = BiosInstallOptions {
        custom_hdd_data: Some(hdd),
        ..BiosInstallOptions::default()
    };
    bios_install(image_path, &opts)
}

/// Install Limine BIOS stages onto `image_path` (exact port of `bios_install()` in `limine.c`).
pub fn bios_install(image_path: &Path, opts: &BiosInstallOptions) -> Result<(), String> {
    let bootloader_img: &[u8] = match &opts.custom_hdd_data {
        Some(v) => v.as_slice(),
        None => &BINARY_LIMINE_HDD_BIN_DATA,
    };
    if bootloader_img.len() <= 512 {
        return Err("invalid Limine HDD bootloader image".to_string());
    }

    let mut dev = BlockDevice::open(image_path, opts.quiet)?;

    if opts.uninstall {
        let Some(ref uf) = opts.uninstall_data_file else {
            return Err(
                "error: Uninstall mode set but no --uninstall-data-file=... passed.".to_string(),
            );
        };
        let entries = load_uninstall_file(uf, opts.quiet)?;
        dev.run_uninstall(&entries)?;
        if !opts.quiet {
            eprintln!("Uninstall data restored successfully.");
        }
        return Ok(());
    }

    let res = bios_install_inner(&mut dev, bootloader_img, opts);
    let mut rev_entries = dev.uninstall_log.clone();
    rev_entries.reverse();

    match res {
        Ok(()) => {
            if let Some(ref uf) = opts.uninstall_data_file {
                store_uninstall_file(uf, &rev_entries, opts.quiet)?;
            }
            Ok(())
        }
        Err(err) => {
            eprintln!("sexbuild: Install failed, undoing work...");
            let _ = dev.run_uninstall(&rev_entries);
            Err(err)
        }
    }
}

fn bios_install_inner(
    dev: &mut BlockDevice,
    bootloader_img: &[u8],
    opts: &BiosInstallOptions,
) -> Result<(), String> {
    // Probe for GPT and logical block size (512 or 4096)
    let mut gpt = false;
    let mut lb_size = 0u64;
    let mut gpt_header = GptHeaderRaw {
        bytes: [0u8; GPT_HEADER_BYTES],
    };
    for &guess in &[512u64, 4096u64] {
        let hdr = GptHeaderRaw::read_from(dev, guess)?;
        if hdr.is_valid_sig() {
            lb_size = guess;
            if !opts.force_mbr {
                gpt = true;
                gpt_header = hdr;
                if !opts.quiet {
                    eprintln!("Installing to GPT. Logical block size of {guess} bytes.");
                }
            } else {
                return Err("error: Device has a valid GPT, refusing to force MBR.".to_string());
            }
            break;
        }
    }

    let mut secondary_gpt_header = GptHeaderRaw {
        bytes: [0u8; GPT_HEADER_BYTES],
    };
    if gpt {
        if !opts.quiet {
            eprintln!(
                "Secondary header at LBA 0x{:x}.",
                gpt_header.alternate_lba()
            );
        }
        secondary_gpt_header = GptHeaderRaw::read_from(dev, lb_size * gpt_header.alternate_lba())?;
        if secondary_gpt_header.is_valid_sig() {
            if !opts.quiet {
                eprintln!("Secondary header valid.");
            }
        } else {
            return Err("error: Secondary header not valid, aborting.".to_string());
        }
    }

    let mut mbr = false;
    if !gpt {
        mbr = true;
        let mut any_active = false;
        for &entry_off in &[446u64, 462, 478, 494] {
            let mut hint8 = [0u8; 1];
            dev.read_at(entry_off, &mut hint8)?;
            if hint8[0] != 0x00 && hint8[0] != 0x80 {
                if !opts.force_mbr {
                    mbr = false;
                } else {
                    hint8[0] &= 0x80;
                    dev.write_at(entry_off, &hint8)?;
                }
            }
            any_active = any_active || (hint8[0] & 0x80) != 0;

            dev.read_at(entry_off + 4, &mut hint8)?;
            if hint8[0] != 0x00 {
                let mut hint32 = [0u8; 4];
                dev.read_at(entry_off + 8, &mut hint32)?;
                if u32::from_le_bytes(hint32) < 63 {
                    return Err(
                        "error: A partition's start sector is less than 63, aborting.".to_string(),
                    );
                }
            }
        }

        // Check filesystem signatures that would indicate raw superfloppy instead of MBR
        let mut check_fs_sig = |off: u64, sig: &[u8], wipe_len: usize| -> Result<(), String> {
            let mut buf = vec![0u8; sig.len()];
            dev.read_at(off, &mut buf)?;
            if buf == sig {
                if !opts.force_mbr {
                    mbr = false;
                } else {
                    dev.write_at(off, &vec![0u8; wipe_len])?;
                }
            }
            Ok(())
        };
        check_fs_sig(4, b"_ECH_FS_", 8)?;
        check_fs_sig(3, b"NTFS", 4)?;
        check_fs_sig(54, b"FAT", 5)?;
        check_fs_sig(82, b"FAT", 5)?;
        check_fs_sig(3, b"FAT32", 5)?;

        let mut ext_magic = [0u8; 2];
        dev.read_at(1080, &mut ext_magic)?;
        if u16::from_le_bytes(ext_magic) == 0xEF53 {
            if !opts.force_mbr {
                mbr = false;
            } else {
                dev.write_at(1080, &[0u8; 2])?;
            }
        }

        if mbr && !any_active {
            if !opts.quiet {
                eprintln!("No active partition found, some systems may not boot.");
                eprintln!("Setting partition 1 as active to work around the issue...");
            }
            dev.write_at(446, &[0x80])?;
        }
    }

    if !gpt && !mbr {
        return Err(
            "error: Could not determine if the device has a valid partition table.".to_string(),
        );
    }

    let stage2_size = bootloader_img.len() - 512;
    let stage2_sects = stage2_size.div_ceil(512);
    let stage2_size_a: u16 =
        ((stage2_sects / 2) * 512 + if stage2_sects % 2 != 0 { 512 } else { 0 }) as u16;
    let stage2_size_b: u16 = ((stage2_sects / 2) * 512) as u16;

    // Default split of stage2 for MBR (consecutive in post-MBR gap)
    let mut stage2_loc_a: u64 = 512;
    let mut stage2_loc_b: u64 = stage2_loc_a + stage2_size_a as u64;

    if gpt {
        let entry_size = gpt_header.size_of_partition_entry() as u64;
        let num_entries = gpt_header.number_of_partition_entries();
        if entry_size < GPT_ENTRY_MIN_READ as u64 {
            return Err("error: Invalid GPT partition entry size.".to_string());
        }

        if let Some(part_1based) = opts.gpt_partition_index {
            let partition_num = part_1based.wrapping_sub(1);
            // Match `limine.c` line 890 exact comparison (`partition_num > number_of_partition_entries`,
            // plus reject out-of-bounds `>= number_of_partition_entries` cleanly if GUID empty)
            if partition_num > num_entries {
                return Err("error: Partition number is too large.".to_string());
            }
            let mut entry_raw = [0u8; GPT_ENTRY_MIN_READ];
            dev.read_at(
                gpt_header.partition_entry_lba() * lb_size + (partition_num as u64) * entry_size,
                &mut entry_raw,
            )?;
            if entry_raw[16..32].iter().all(|&b| b == 0) {
                return Err(format!("error: No such partition: `{part_1based}`."));
            }
            if !opts.quiet {
                eprintln!("GPT partition specified. Installing there instead of embedding.");
            }
            let starting_lba = u64::from_le_bytes(entry_raw[32..40].try_into().unwrap());
            stage2_loc_a = starting_lba * lb_size;
            stage2_loc_b = stage2_loc_a + stage2_size_a as u64;
            if stage2_loc_b & (lb_size - 1) != 0 {
                stage2_loc_b = (stage2_loc_b + lb_size) & !(lb_size - 1);
            }
        } else {
            if !opts.quiet {
                eprintln!("GPT partition NOT specified. Attempting GPT embedding.");
            }
            let mut max_partition_entry_used: i64 = -1;
            for i in 0..(num_entries as i64) {
                let mut entry_raw = [0u8; GPT_ENTRY_MIN_READ];
                dev.read_at(
                    gpt_header.partition_entry_lba() * lb_size + (i as u64) * entry_size,
                    &mut entry_raw,
                )?;
                if entry_raw[16..32].iter().any(|&b| b != 0) && i > max_partition_entry_used {
                    max_partition_entry_used = i;
                }
            }

            stage2_loc_a = (gpt_header.partition_entry_lba() + 32) * lb_size;
            stage2_loc_a -= stage2_size_a as u64;
            stage2_loc_a &= !(lb_size - 1);

            stage2_loc_b = (secondary_gpt_header.partition_entry_lba() + 32) * lb_size;
            stage2_loc_b -= stage2_size_b as u64;
            stage2_loc_b &= !(lb_size - 1);

            let partition_entries_per_lb = lb_size / entry_size;
            let new_partition_array_lba_size =
                (stage2_loc_a / lb_size).saturating_sub(gpt_header.partition_entry_lba());
            let new_partition_entry_count = new_partition_array_lba_size * partition_entries_per_lb;

            if (new_partition_entry_count as i64) <= max_partition_entry_used {
                return Err(
                    "error: Cannot embed because there are too many used partition entries."
                        .to_string(),
                );
            }

            if !opts.quiet {
                eprintln!("New maximum count of partition entries: {new_partition_entry_count}.");
            }

            // Zero out unused partitions in primary & secondary arrays
            let empty_pri = vec![0u8; entry_size as usize];
            let sec_entry_size = secondary_gpt_header.size_of_partition_entry() as u64;
            let empty_sec = vec![0u8; sec_entry_size as usize];
            let first_unused = (max_partition_entry_used + 1) as u64;
            for i in first_unused..new_partition_entry_count {
                dev.write_at(
                    gpt_header.partition_entry_lba() * lb_size + i * entry_size,
                    &empty_pri,
                )?;
            }
            for i in first_unused..new_partition_entry_count {
                dev.write_at(
                    secondary_gpt_header.partition_entry_lba() * lb_size + i * sec_entry_size,
                    &empty_sec,
                )?;
            }

            let array_bytes_len = (new_partition_entry_count * entry_size) as usize;
            let mut partition_array = vec![0u8; array_bytes_len];
            dev.read_at(
                gpt_header.partition_entry_lba() * lb_size,
                &mut partition_array,
            )?;
            let crc_part_array = crc32(&partition_array);

            gpt_header.update_entries_and_rehash(new_partition_entry_count as u32, crc_part_array);
            dev.write_at(lb_size, &gpt_header.bytes)?;

            secondary_gpt_header
                .update_entries_and_rehash(new_partition_entry_count as u32, crc_part_array);
            dev.write_at(
                lb_size * gpt_header.alternate_lba(),
                &secondary_gpt_header.bytes,
            )?;
        }
    } else if !opts.quiet {
        eprintln!("Installing to MBR.");
    }

    if !opts.quiet {
        eprintln!("Stage 2 to be located at 0x{stage2_loc_a:x} and 0x{stage2_loc_b:x}.");
    }

    // Save original timestamp (218..224) and MBR partition table (440..510)
    let mut timestamp = [0u8; 6];
    dev.read_at(218, &mut timestamp)?;
    let mut orig_mbr = [0u8; 70];
    dev.read_at(440, &mut orig_mbr)?;

    // Write stage 1 bootsector + stage 2 halves
    dev.write_at(0, &bootloader_img[0..512])?;
    dev.write_at(
        stage2_loc_a,
        &bootloader_img[512..512 + stage2_size_a as usize],
    )?;
    dev.write_at(
        stage2_loc_b,
        &bootloader_img[512 + stage2_size_a as usize..512 + stage2_size],
    )?;

    // Hardcode stage 2 locations in bootsector (`0x1a4..0x1b8`)
    dev.write_at(0x1a4, &stage2_size_a.to_le_bytes())?;
    dev.write_at(0x1a4 + 2, &stage2_size_b.to_le_bytes())?;
    dev.write_at(0x1a4 + 4, &stage2_loc_a.to_le_bytes())?;
    dev.write_at(0x1a4 + 12, &stage2_loc_b.to_le_bytes())?;

    // Restore original MBR timestamp and partition table
    dev.write_at(218, &timestamp)?;
    dev.write_at(440, &orig_mbr)?;

    dev.flush_cache()?;

    if !opts.quiet {
        eprintln!(
            "Reminder: Remember to copy the limine-bios.sys file in either\n          \
             the root, /boot, /limine, or /boot/limine directories of\n          \
             one of the partitions on the device, or boot will fail!"
        );
        eprintln!("Limine BIOS stages installed successfully!");
    }
    Ok(())
}

// ── Port of `scripts/patch_limine_bios.py` ──────────────────────────────────

const KNOWN_LIMINE_SYS: &str = "66f02e013fe044f3a954cb72474c29796f6541d990019c23269068100044f556";
const STAGE2_ORIG: &str = "fd61797d73ef6978a6ec1293efa8f2b3b7e43d4edf847e6ce80807b66225e3eb";
const STAGE2_FIXED: &str = "ae6637d17e6df239b442527dfa563b4f0d2715eb2df9572a83a63e9b230b6f76";
const GZIP_MAGIC: &[u8; 3] = &[0x1f, 0x8b, 0x08];

fn find_countdown_loop(code: &[u8]) -> Result<(usize, u8), String> {
    // Pattern: \x66\x39\x16 .. ([\x73\x74]) . \x66\x51\x66\x52\xb4\x01
    let mut hits = Vec::new();
    if code.len() >= 13 {
        for i in 0..=code.len() - 13 {
            if code[i] == 0x66
                && code[i + 1] == 0x39
                && code[i + 2] == 0x16
                && matches!(code[i + 5], 0x73 | 0x74)
                && &code[i + 7..i + 13] == b"\x66\x51\x66\x52\xb4\x01"
            {
                hits.push((i + 5, code[i + 5]));
            }
        }
    }
    if hits.len() != 1 {
        return Err(format!("expected one countdown loop, found {}", hits.len()));
    }
    Ok(hits[0])
}

fn fix_loop_bytes(code: &[u8]) -> Result<Vec<u8>, String> {
    let (at, _) = find_countdown_loop(code)?;
    let mut out = code.to_vec();
    out[at] = 0x73; // jae rel8
    Ok(out)
}

fn fix_gzip_stage2_stream(image: &[u8]) -> Result<Vec<u8>, String> {
    let mut gzip_positions = Vec::new();
    for i in 0..image.len().saturating_sub(2) {
        if &image[i..i + 3] == GZIP_MAGIC {
            gzip_positions.push(i);
        }
    }
    if gzip_positions.len() != 1 {
        return Err(format!(
            "expected one gzip stage 2 stream, found {}",
            gzip_positions.len()
        ));
    }
    let start = gzip_positions[0];
    let (stage2, orig_stream_size) = inflate_gzip_at(image, start)?;
    let digest = sha256_hex(&stage2);
    if digest == STAGE2_FIXED {
        return Ok(image.to_vec());
    }
    if digest != STAGE2_ORIG {
        return Err(format!("unknown stage 2 (sha256 {digest})"));
    }
    let fixed = fix_loop_bytes(&stage2)?;
    let deflated = deflate_raw_best(&fixed);
    let mut stream = Vec::with_capacity(orig_stream_size);
    stream.extend_from_slice(&image[start..start + 10]);
    stream.extend_from_slice(&deflated);
    stream.extend_from_slice(&crc32(&fixed).to_le_bytes());
    stream.extend_from_slice(&(fixed.len() as u32).to_le_bytes());
    if stream.len() > orig_stream_size {
        return Err(format!(
            "patched stage 2 does not fit ({} > {} bytes)",
            stream.len(),
            orig_stream_size
        ));
    }
    stream.resize(orig_stream_size, 0);

    let mut out = Vec::with_capacity(image.len());
    out.extend_from_slice(&image[..start]);
    out.extend_from_slice(&stream);
    out.extend_from_slice(&image[start + orig_stream_size..]);

    let (verify, _) = inflate_gzip_at(&out, start)?;
    if sha256_hex(&verify) != STAGE2_FIXED {
        return Err("patched stage 2 roundtrip verification failed".to_string());
    }
    Ok(out)
}

fn parse_c_hex_array(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        if bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let h1 = bytes[i + 2];
            let h2 = bytes[i + 3];
            if h1.is_ascii_hexdigit() && h2.is_ascii_hexdigit() {
                let s = &text[i + 2..i + 4];
                out.push(u8::from_str_radix(s, 16).map_err(|e| e.to_string())?);
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    if out.is_empty() {
        return Err("no hex bytes found in C array".to_string());
    }
    Ok(out)
}

fn format_c_hex_array(orig_text: &str, data: &[u8]) -> Result<String, String> {
    let brace = orig_text
        .find('{')
        .ok_or_else(|| "missing '{' in C array header".to_string())?;
    let mut out = String::with_capacity(orig_text.len());
    out.push_str(&orig_text[..=brace]);
    out.push('\n');
    for chunk in data.chunks(16) {
        out.push_str("    ");
        for (i, b) in chunk.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("0x{b:02x}"));
        }
        out.push_str(",\n");
    }
    out.push_str("};\n");
    Ok(out)
}

pub fn patch_limine_file(path: &Path) -> Result<&'static str, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let raw = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let new_bytes = match name {
        "limine-bios.sys" => {
            if let Ok((_, op)) = find_countdown_loop(&raw) {
                if op == 0x73 {
                    return Ok("already fixed");
                }
            }
            if sha256_hex(&raw) != KNOWN_LIMINE_SYS {
                return Err(format!(
                    "{}: unknown version; check the Limine pin",
                    path.display()
                ));
            }
            fix_loop_bytes(&raw)?
        }
        "limine-bios-cd.bin" => fix_gzip_stage2_stream(&raw)?,
        "limine-bios-hdd.h" => {
            let text = String::from_utf8(raw.clone()).map_err(|e| e.to_string())?;
            let data = parse_c_hex_array(&text)?;
            let fixed = fix_gzip_stage2_stream(&data)?;
            if fixed == data {
                raw.clone()
            } else {
                format_c_hex_array(&text, &fixed)?.into_bytes()
            }
        }
        _ => {
            return Err(format!(
                "{}: not a Limine BIOS file this knows",
                path.display()
            ))
        }
    };
    if new_bytes == raw {
        return Ok("already fixed");
    }
    fs::write(path, &new_bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok("fixed countdown je->jae")
}

pub fn patch_limine_paths(paths: &[PathBuf]) -> Result<(), String> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_dir() {
            for name in ["limine-bios.sys", "limine-bios-cd.bin", "limine-bios-hdd.h"] {
                let f = p.join(name);
                if f.exists() {
                    files.push(f);
                }
            }
        } else {
            files.push(p.clone());
        }
    }
    if files.is_empty() {
        return Err("no Limine BIOS files found".to_string());
    }
    for f in files {
        let status = patch_limine_file(&f)?;
        println!("[limine.patch] {}: {status}", f.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iso9660::build_iso;
    use std::process::Command;

    #[test]
    fn differential_bios_install_exact_bytes_against_c_limine() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let limine_c = repo.join("limine/limine.c");
        if !limine_c.is_file() {
            return;
        }

        let dir = std::env::temp_dir().join(format!("sexbuild-limine-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Compile `limine/limine.c` directly with `cc`!
        let c_bin = dir.join("limine_ref");
        let cc_out = Command::new("cc")
            .args(["-O2", "-std=c99", "-I"])
            .arg(repo.join("limine"))
            .arg(&limine_c)
            .arg("-o")
            .arg(&c_bin)
            .output()
            .unwrap();
        assert!(
            cc_out.status.success(),
            "cc limine.c failed: {}",
            String::from_utf8_lossy(&cc_out.stderr)
        );

        // Case 1: Hybrid GPT ISO produced by our `iso9660::build_iso`!
        let iso_root = dir.join("iso_root");
        fs::create_dir_all(iso_root.join("boot/limine")).unwrap();
        for name in [
            "limine-bios-cd.bin",
            "limine-uefi-cd.bin",
            "limine-bios.sys",
        ] {
            fs::copy(
                repo.join("limine").join(name),
                iso_root.join("boot/limine").join(name),
            )
            .unwrap();
        }
        fs::write(iso_root.join("limine.cfg"), "TIMEOUT=0\n").unwrap();
        fs::write(iso_root.join("sexos-kernel"), b"\x7fELFkernel").unwrap();

        let base_iso = dir.join("base.iso");
        build_iso(&iso_root, &base_iso).unwrap();
        let orig_iso_bytes = fs::read(&base_iso).unwrap();

        let iso_ours = dir.join("ours.iso");
        let iso_c = dir.join("c.iso");
        fs::write(&iso_ours, &orig_iso_bytes).unwrap();
        fs::write(&iso_c, &orig_iso_bytes).unwrap();

        let ud_ours = dir.join("ours.ud");
        bios_install(
            &iso_ours,
            &BiosInstallOptions {
                quiet: true,
                uninstall_data_file: Some(ud_ours.clone()),
                ..BiosInstallOptions::default()
            },
        )
        .unwrap();

        let c_run = Command::new(&c_bin)
            .arg("bios-install")
            .arg("--quiet")
            .arg(&iso_c)
            .output()
            .unwrap();
        assert!(
            c_run.status.success(),
            "c limine failed: {}",
            String::from_utf8_lossy(&c_run.stderr)
        );

        // BYTE-FOR-BYTE IDENTITY on GPT hybrid ISO!
        assert_eq!(fs::read(&iso_ours).unwrap(), fs::read(&iso_c).unwrap());

        // Verify `--uninstall` restores the exact original ISO bytes!
        bios_install(
            &iso_ours,
            &BiosInstallOptions {
                quiet: true,
                uninstall: true,
                uninstall_data_file: Some(ud_ours),
                ..BiosInstallOptions::default()
            },
        )
        .unwrap();
        assert_eq!(fs::read(&iso_ours).unwrap(), orig_iso_bytes);

        // Case 2: MBR image (inactive partition -> auto-marked 0x80 + post-MBR stage2)
        let mut mbr_img = vec![0u8; 2 * 1024 * 1024];
        mbr_img[440..444].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        mbr_img[446 + 4] = 0x83; // Linux partition
        mbr_img[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes()); // start >= 63
        mbr_img[446 + 12..446 + 16].copy_from_slice(&1024u32.to_le_bytes());
        mbr_img[510] = 0x55;
        mbr_img[511] = 0xAA;

        let mbr_ours = dir.join("mbr_ours.img");
        let mbr_c = dir.join("mbr_c.img");
        fs::write(&mbr_ours, &mbr_img).unwrap();
        fs::write(&mbr_c, &mbr_img).unwrap();

        bios_install(
            &mbr_ours,
            &BiosInstallOptions {
                quiet: true,
                ..BiosInstallOptions::default()
            },
        )
        .unwrap();
        assert!(Command::new(&c_bin)
            .args(["bios-install", "--quiet"])
            .arg(&mbr_c)
            .status()
            .unwrap()
            .success());
        // BYTE-FOR-BYTE IDENTITY on MBR disk!
        assert_eq!(fs::read(&mbr_ours).unwrap(), fs::read(&mbr_c).unwrap());

        // Case 3: Pure-Rust `patch_limine_file` on unpatched Limine 7.13.3 git HEAD blobs!
        if let Ok(unpatched_cd) = Command::new("git")
            .args(["-C"])
            .arg(repo.join("limine"))
            .args(["show", "HEAD:limine-bios-cd.bin"])
            .output()
        {
            if unpatched_cd.status.success() {
                let test_cd = dir.join("limine-bios-cd.bin");
                fs::write(&test_cd, &unpatched_cd.stdout).unwrap();
                assert_eq!(
                    patch_limine_file(&test_cd).unwrap(),
                    "fixed countdown je->jae"
                );
                assert_eq!(patch_limine_file(&test_cd).unwrap(), "already fixed");
                assert_eq!(fs::read(&test_cd).unwrap().len(), unpatched_cd.stdout.len());
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
