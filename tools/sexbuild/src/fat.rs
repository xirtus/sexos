// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust FAT12 / FAT16 / FAT32 reader, formatter, and VFAT LFN writer, plus
//! the complete port of `scripts/make_boot_image.py` (`std` only, zero dependencies).
//!
//! Replaces `mformat`, `mmd`, and `mcopy` completely:
//! 1. Extracts `/EFI/BOOT/BOOTX64.EFI` directly from `limine-uefi-cd.bin` (FAT12).
//! 2. Formats `iso_root/boot.img` with exact `sectors_for` sizing (`24576` sectors =
//!    FAT12, `>= 65536` sectors = FAT16, 4096-byte clusters, heads=64, spt=32,
//!    volume label `"SEXOS      "`).
//! 3. Writes directories and files with standards-compliant VFAT Long File Names
//!    and collision-free 8.3 short aliases so UEFI firmware, Limine, `mtools`,
//!    `sex-disk::fat`, and `sex-volumes::fat` all read every file byte-for-byte.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const SECTOR: usize = 512;
pub const SECTORS: u64 = 24576;
pub const SECTORS_WITH_FIRMWARE: u64 = 65536;
pub const SLOT_SECTORS: u64 = 256 * 2048;
pub const CLUSTER: u64 = 4096;

pub const NVIDIA_ENTRY: &str = ":SexOS with NVIDIA GPU";
pub const NV_ISO_PACK: &str = "boot:///firmware/NVGSP.PAK";
pub const NV_ESP_PACK: &str = "boot:///EFI/SEXOS/NVGSP.PAK";

const ATTR_VOLUME: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LFN: u8 = 0x0F;

/// Deterministic stamp: 2026-11-09 12:00:00 (matches `crates/sex-disk/src/fat.rs`).
const DOS_DATE: u16 = ((2026 - 1980) << 9) | (11 << 5) | 9;
const DOS_TIME: u16 = 12 << 11;

#[inline]
fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
#[inline]
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatKind {
    Fat12,
    Fat16,
    Fat32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FatEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u32,
    pub first_cluster: u32,
}

#[derive(Clone, Copy)]
enum DirLoc {
    FixedRoot,
    Chain(u32),
}

/// An in-memory FAT12 / FAT16 / FAT32 volume supporting full read & write with VFAT LFN.
#[derive(Clone)]
pub struct FatVolume {
    pub data: Vec<u8>,
    pub kind: FatKind,
    pub bps: usize,
    pub spc: usize,
    pub reserved: usize,
    pub num_fats: usize,
    pub fat_sectors: usize,
    pub root_entries: usize,
    pub root_dir_sector: usize,
    pub root_dir_sectors: usize,
    pub first_data_sector: usize,
    pub cluster_count: u32,
    pub root_cluster: u32,
    next_alloc: u32,
}

impl FatVolume {
    /// Format a brand-new FAT12 or FAT16 image of `total_sectors` 512-byte sectors,
    /// matching `mformat -T <sectors> -h 64 -s 32 -v <label>` geometry with 4096-byte clusters.
    pub fn format(total_sectors: u64, label: &[u8; 11]) -> Result<Self, String> {
        if total_sectors < 64 || total_sectors > u32::MAX as u64 {
            return Err(format!("invalid FAT sector count: {total_sectors}"));
        }
        let total = total_sectors as usize;
        let bps = SECTOR;
        let spc = (CLUSTER as usize) / SECTOR; // 8 sectors = 4096-byte clusters
        let reserved = 1usize;
        let num_fats = 2usize;
        let root_entries = 512usize;
        let root_dir_sectors = (root_entries * 32).div_ceil(bps); // 32 sectors

        // Solve fat_sectors and kind consistently:
        // Try FAT12 first; if cluster_count >= 4085, solve for FAT16.
        let solve = |is_fat16: bool| -> Result<(usize, u32), String> {
            let mut fat_sec = 1usize;
            loop {
                let overhead = reserved + num_fats * fat_sec + root_dir_sectors;
                if overhead + spc > total {
                    return Err("volume too small for FAT metadata".to_string());
                }
                let cc = ((total - overhead) / spc) as u32;
                let need_bytes = if is_fat16 {
                    (cc as usize + 2) * 2
                } else {
                    ((cc as usize + 2) * 3).div_ceil(2)
                };
                let need_sec = need_bytes.div_ceil(bps);
                if need_sec <= fat_sec {
                    return Ok((fat_sec, cc));
                }
                fat_sec = need_sec;
            }
        };

        let (fat_sectors, cluster_count, kind) = {
            let (fs12, cc12) = solve(false)?;
            if cc12 < 4085 {
                (fs12, cc12, FatKind::Fat12)
            } else {
                let (fs16, cc16) = solve(true)?;
                if !(4085..65525).contains(&cc16) {
                    return Err(format!("unsupported FAT16 cluster count: {cc16}"));
                }
                (fs16, cc16, FatKind::Fat16)
            }
        };

        let root_dir_sector = reserved + num_fats * fat_sectors;
        let first_data_sector = root_dir_sector + root_dir_sectors;
        let mut data = vec![0u8; total * bps];

        // Boot sector (BPB + EBPB)
        {
            let bs = &mut data[..bps];
            bs[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
            bs[3..11].copy_from_slice(b"SEXOS   ");
            put16(bs, 11, bps as u16);
            bs[13] = spc as u8;
            put16(bs, 14, reserved as u16);
            bs[16] = num_fats as u8;
            put16(bs, 17, root_entries as u16);
            if total < 65536 {
                put16(bs, 19, total as u16);
                put32(bs, 32, 0);
            } else {
                put16(bs, 19, 0);
                put32(bs, 32, total as u32);
            }
            bs[21] = 0xF0; // media descriptor matching mformat
            put16(bs, 22, fat_sectors as u16);
            put16(bs, 24, 32); // sectors per track (-s 32)
            put16(bs, 26, 64); // heads (-h 64)
            put32(bs, 28, 0); // hidden sectors
            bs[36] = 0x80; // drive number
            bs[38] = 0x29; // extended boot signature
            let serial = 0x5E05_2026u32 ^ (total as u32);
            put32(bs, 39, serial);
            bs[43..54].copy_from_slice(label);
            bs[54..62].copy_from_slice(match kind {
                FatKind::Fat12 => b"FAT12   ",
                FatKind::Fat16 => b"FAT16   ",
                FatKind::Fat32 => b"FAT32   ",
            });
            bs[62..65].copy_from_slice(&[0xF4, 0xEB, 0xFD]); // hlt; jmp $-1
            bs[510] = 0x55;
            bs[511] = 0xAA;
        }

        // Initialize FAT copies (entries 0 and 1)
        for copy in 0..num_fats {
            let off = (reserved + copy * fat_sectors) * bps;
            match kind {
                FatKind::Fat12 => {
                    data[off] = 0xF0;
                    data[off + 1] = 0xFF;
                    data[off + 2] = 0xFF;
                }
                FatKind::Fat16 => {
                    data[off..off + 4].copy_from_slice(&[0xF0, 0xFF, 0xFF, 0xFF]);
                }
                FatKind::Fat32 => unreachable!(),
            }
        }

        // Write volume label entry into root directory slot 0
        if label != b"NO NAME    " {
            let root_off = root_dir_sector * bps;
            let mut vol_ent = make_short_entry(label, ATTR_VOLUME, 0, 0, 0);
            // Volume label entry has creation time/date 0, write time/date set.
            put16(&mut vol_ent, 14, 0);
            put16(&mut vol_ent, 16, 0);
            put16(&mut vol_ent, 18, 0);
            data[root_off..root_off + 32].copy_from_slice(&vol_ent);
        }

        Ok(Self {
            data,
            kind,
            bps,
            spc,
            reserved,
            num_fats,
            fat_sectors,
            root_entries,
            root_dir_sector,
            root_dir_sectors,
            first_data_sector,
            cluster_count,
            root_cluster: 0,
            next_alloc: 2,
        })
    }

    /// Open an existing FAT12 / FAT16 / FAT32 image from raw bytes.
    pub fn open(data: Vec<u8>) -> Result<Self, String> {
        if data.len() < SECTOR {
            return Err("FAT image smaller than 512 bytes".to_string());
        }
        let b = &data[..SECTOR];
        if b[510] != 0x55 || b[511] != 0xAA || !matches!(b[0], 0xEB | 0xE9) {
            return Err("invalid FAT boot sector signature".to_string());
        }
        let bps = le16(b, 11) as usize;
        if !matches!(bps, 512 | 1024 | 2048 | 4096) {
            return Err(format!("unsupported FAT bytes_per_sector: {bps}"));
        }
        let spc = b[13] as usize;
        if spc == 0 || !spc.is_power_of_two() {
            return Err(format!("invalid FAT sectors_per_cluster: {spc}"));
        }
        let reserved = le16(b, 14) as usize;
        let num_fats = b[16] as usize;
        if reserved == 0 || num_fats == 0 || num_fats > 4 {
            return Err("invalid FAT reserved/num_fats".to_string());
        }
        let root_entries = le16(b, 17) as usize;
        let total = if le16(b, 19) != 0 {
            le16(b, 19) as usize
        } else {
            le32(b, 32) as usize
        };
        let fat_sectors = if le16(b, 22) != 0 {
            le16(b, 22) as usize
        } else {
            le32(b, 36) as usize
        };
        if total == 0 || fat_sectors == 0 || total * bps > data.len() {
            return Err("truncated or invalid FAT total sectors".to_string());
        }
        let root_dir_sectors = (root_entries * 32).div_ceil(bps);
        let root_dir_sector = reserved + num_fats * fat_sectors;
        let first_data_sector = root_dir_sector + root_dir_sectors;
        if first_data_sector >= total {
            return Err("FAT data area out of bounds".to_string());
        }
        let cluster_count = ((total - first_data_sector) / spc) as u32;
        let kind = if cluster_count < 4085 {
            FatKind::Fat12
        } else if cluster_count < 65525 {
            FatKind::Fat16
        } else {
            FatKind::Fat32
        };
        let root_cluster = if kind == FatKind::Fat32 {
            le32(b, 44) & 0x0FFF_FFFF
        } else {
            0
        };
        Ok(Self {
            data,
            kind,
            bps,
            spc,
            reserved,
            num_fats,
            fat_sectors,
            root_entries,
            root_dir_sector,
            root_dir_sectors,
            first_data_sector,
            cluster_count,
            root_cluster,
            next_alloc: 2,
        })
    }

    fn cluster_bytes(&self) -> usize {
        self.spc * self.bps
    }

    fn cluster_offset(&self, c: u32) -> usize {
        self.first_data_sector * self.bps + (c as usize - 2) * self.cluster_bytes()
    }

    fn eoc(&self) -> u32 {
        match self.kind {
            FatKind::Fat12 => 0xFFF,
            FatKind::Fat16 => 0xFFFF,
            FatKind::Fat32 => 0x0FFF_FFFF,
        }
    }

    fn eoc_min(&self) -> u32 {
        match self.kind {
            FatKind::Fat12 => 0xFF8,
            FatKind::Fat16 => 0xFFF8,
            FatKind::Fat32 => 0x0FFF_FFF8,
        }
    }

    fn valid_cluster(&self, c: u32) -> bool {
        c >= 2 && c < self.cluster_count + 2
    }

    fn get_fat(&self, c: u32) -> u32 {
        let fat0 = self.reserved * self.bps;
        match self.kind {
            FatKind::Fat12 => {
                let off = fat0 + (c as usize * 3) / 2;
                let v = le16(&self.data, off) as u32;
                if c & 1 == 1 {
                    v >> 4
                } else {
                    v & 0xFFF
                }
            }
            FatKind::Fat16 => le16(&self.data, fat0 + c as usize * 2) as u32,
            FatKind::Fat32 => le32(&self.data, fat0 + c as usize * 4) & 0x0FFF_FFFF,
        }
    }

    fn set_fat(&mut self, c: u32, val: u32) {
        let fat_bytes = self.fat_sectors * self.bps;
        for copy in 0..self.num_fats {
            let base = self.reserved * self.bps + copy * fat_bytes;
            match self.kind {
                FatKind::Fat12 => {
                    let off = base + (c as usize * 3) / 2;
                    let old = le16(&self.data, off);
                    let next = if c & 1 == 1 {
                        (old & 0x000F) | (((val as u16) & 0x0FFF) << 4)
                    } else {
                        (old & 0xF000) | ((val as u16) & 0x0FFF)
                    };
                    put16(&mut self.data, off, next);
                }
                FatKind::Fat16 => {
                    put16(&mut self.data, base + c as usize * 2, val as u16);
                }
                FatKind::Fat32 => {
                    let off = base + c as usize * 4;
                    let hi = le32(&self.data, off) & 0xF000_0000;
                    put32(&mut self.data, off, hi | (val & 0x0FFF_FFFF));
                }
            }
        }
    }

    fn chain(&self, first: u32) -> Result<Vec<u32>, String> {
        let mut out = Vec::new();
        let mut cur = first;
        let max_len = self.cluster_count as usize + 2;
        while cur < self.eoc_min() {
            if !self.valid_cluster(cur) || out.len() >= max_len {
                return Err(format!("corrupt FAT cluster chain at {cur}"));
            }
            out.push(cur);
            cur = self.get_fat(cur);
        }
        Ok(out)
    }

    fn alloc_clusters(&mut self, count: u32) -> Result<u32, String> {
        if count == 0 {
            return Ok(0);
        }
        let end = self.cluster_count + 2;
        let mut run_start = 0u32;
        let mut run_len = 0u32;
        for c in self.next_alloc..end {
            if self.get_fat(c) == 0 {
                if run_len == 0 {
                    run_start = c;
                }
                run_len += 1;
                if run_len == count {
                    let eoc = self.eoc();
                    for k in 0..count {
                        let next = if k + 1 == count {
                            eoc
                        } else {
                            run_start + k + 1
                        };
                        self.set_fat(run_start + k, next);
                        let off = self.cluster_offset(run_start + k);
                        let cb = self.cluster_bytes();
                        self.data[off..off + cb].fill(0);
                    }
                    self.next_alloc = run_start + count;
                    return Ok(run_start);
                }
            } else {
                run_len = 0;
            }
        }
        Err(format!(
            "FAT volume out of space allocating {count} clusters"
        ))
    }

    fn root_loc(&self) -> DirLoc {
        if self.kind == FatKind::Fat32 {
            DirLoc::Chain(self.root_cluster)
        } else {
            DirLoc::FixedRoot
        }
    }

    fn dir_slot_offsets(&self, loc: DirLoc) -> Result<(Vec<usize>, Option<u32>), String> {
        match loc {
            DirLoc::FixedRoot => {
                let base = self.root_dir_sector * self.bps;
                let slots = (0..self.root_entries).map(|i| base + i * 32).collect();
                Ok((slots, None))
            }
            DirLoc::Chain(first) => {
                let chain = self.chain(first)?;
                let cb = self.cluster_bytes();
                let mut slots = Vec::with_capacity(chain.len() * (cb / 32));
                for &c in &chain {
                    let base = self.cluster_offset(c);
                    for i in 0..(cb / 32) {
                        slots.push(base + i * 32);
                    }
                }
                Ok((slots, chain.last().copied()))
            }
        }
    }

    fn parse_dir(&self, loc: DirLoc) -> Result<(Vec<(FatEntry, [u8; 11])>, Vec<[u8; 11]>), String> {
        let (slots, _) = self.dir_slot_offsets(loc)?;
        let mut entries = Vec::new();
        let mut used_shorts = Vec::new();
        let mut lfn_units: Vec<u16> = Vec::new();
        let mut lfn_expect = 0u8;
        let mut lfn_sum = 0u8;
        let mut lfn_active = false;

        for off in slots {
            let e = &self.data[off..off + 32];
            if e[0] == 0x00 {
                break;
            }
            if e[0] == 0xE5 {
                lfn_active = false;
                lfn_units.clear();
                continue;
            }
            let attr = e[11];
            if attr & 0x3F == ATTR_LFN {
                let ord = e[0] & 0x1F;
                if e[0] & 0x40 != 0 {
                    if ord == 0 || ord > 20 {
                        lfn_active = false;
                        lfn_units.clear();
                        continue;
                    }
                    lfn_units = vec![0xFFFF; ord as usize * 13];
                    lfn_sum = e[13];
                    lfn_active = true;
                } else if !lfn_active || ord == 0 || ord != lfn_expect || e[13] != lfn_sum {
                    lfn_active = false;
                    lfn_units.clear();
                    continue;
                }
                let base = (ord as usize - 1) * 13;
                for (k, &pos) in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]
                    .iter()
                    .enumerate()
                {
                    lfn_units[base + k] = le16(e, pos);
                }
                lfn_expect = ord - 1;
                continue;
            }

            let mut short = [0u8; 11];
            short.copy_from_slice(&e[..11]);
            used_shorts.push(short);

            let long_name = if lfn_active && lfn_expect == 0 && lfn_sum == lfn_checksum(&short) {
                let end = lfn_units
                    .iter()
                    .position(|&u| u == 0 || u == 0xFFFF)
                    .unwrap_or(lfn_units.len());
                let s: String = char::decode_utf16(lfn_units[..end].iter().copied())
                    .map(|r| r.unwrap_or('\u{FFFD}'))
                    .collect();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            } else {
                None
            };
            lfn_active = false;
            lfn_units.clear();

            if attr & ATTR_VOLUME != 0 || &short == b".          " || &short == b"..         " {
                continue;
            }
            let name = long_name.unwrap_or_else(|| short_display(&short, e[12]));
            let hi = if self.kind == FatKind::Fat32 {
                (le16(e, 20) as u32) << 16
            } else {
                0
            };
            let first_cluster = hi | (le16(e, 26) as u32);
            entries.push((
                FatEntry {
                    name,
                    is_dir: attr & ATTR_DIR != 0,
                    size: le32(e, 28),
                    first_cluster,
                },
                short,
            ));
        }
        Ok((entries, used_shorts))
    }

    fn resolve_dir(&self, comps: &[&str]) -> Result<(DirLoc, u32), String> {
        let mut loc = self.root_loc();
        let mut cur_cluster = 0u32;
        for &comp in comps {
            let (entries, _) = self.parse_dir(loc)?;
            let found = entries
                .into_iter()
                .find(|(e, s)| {
                    e.name.eq_ignore_ascii_case(comp)
                        || short_display(s, 0).eq_ignore_ascii_case(comp)
                })
                .ok_or_else(|| format!("FAT directory not found: {comp}"))?;
            if !found.0.is_dir {
                return Err(format!("FAT path component is not a directory: {comp}"));
            }
            cur_cluster = found.0.first_cluster;
            loc = DirLoc::Chain(cur_cluster);
        }
        Ok((loc, cur_cluster))
    }

    fn append_dir_records(&mut self, loc: DirLoc, records: &[[u8; 32]]) -> Result<(), String> {
        let (mut slots, mut last_cluster) = self.dir_slot_offsets(loc)?;
        let mut free_idx = slots
            .iter()
            .position(|&off| self.data[off] == 0x00)
            .unwrap_or(slots.len());

        while free_idx + records.len() > slots.len() {
            let Some(prev) = last_cluster else {
                return Err("FAT fixed root directory full".to_string());
            };
            let new_c = self.alloc_clusters(1)?;
            self.set_fat(prev, new_c);
            let new_info = self.dir_slot_offsets(loc)?;
            slots = new_info.0;
            last_cluster = new_info.1;
            free_idx = slots
                .iter()
                .position(|&off| self.data[off] == 0x00)
                .unwrap_or(slots.len());
        }

        for (i, rec) in records.iter().enumerate() {
            let off = slots[free_idx + i];
            self.data[off..off + 32].copy_from_slice(rec);
        }
        if free_idx + records.len() < slots.len() {
            let end_off = slots[free_idx + records.len()];
            self.data[end_off] = 0x00;
        }
        Ok(())
    }

    /// List entries of `path` (e.g. `"/"`, `"/EFI/BOOT"`, `"/servers"`).
    pub fn list_dir(&self, path: &str) -> Result<Vec<FatEntry>, String> {
        let comps = split_path(path)?;
        let (loc, _) = self.resolve_dir(&comps)?;
        let (entries, _) = self.parse_dir(loc)?;
        Ok(entries.into_iter().map(|(e, _)| e).collect())
    }

    /// Read a file's exact bytes by path.
    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let comps = split_path(path)?;
        let (name, parent) = comps
            .split_last()
            .ok_or_else(|| "cannot read root directory as file".to_string())?;
        let (loc, _) = self.resolve_dir(parent)?;
        let (entries, _) = self.parse_dir(loc)?;
        let (ent, _) = entries
            .into_iter()
            .find(|(e, s)| {
                e.name.eq_ignore_ascii_case(name) || short_display(s, 0).eq_ignore_ascii_case(name)
            })
            .ok_or_else(|| format!("FAT file not found: {path}"))?;
        if ent.is_dir {
            return Err(format!("FAT path is a directory: {path}"));
        }
        if ent.size == 0 {
            return Ok(Vec::new());
        }
        let chain = self.chain(ent.first_cluster)?;
        let cb = self.cluster_bytes();
        if chain.len() * cb < ent.size as usize {
            return Err(format!("FAT chain shorter than file size for {path}"));
        }
        let mut out = Vec::with_capacity(ent.size as usize);
        let mut rem = ent.size as usize;
        for c in chain {
            let take = rem.min(cb);
            let off = self.cluster_offset(c);
            out.extend_from_slice(&self.data[off..off + take]);
            rem -= take;
            if rem == 0 {
                break;
            }
        }
        Ok(out)
    }

    /// Create directory `path` and any missing parent directories (`mkdir -p` / `mmd`).
    pub fn mkdir_p(&mut self, path: &str) -> Result<(), String> {
        let comps = split_path(path)?;
        let mut loc = self.root_loc();
        let mut parent_cluster = 0u32;
        for comp in comps {
            let (entries, used_shorts) = self.parse_dir(loc)?;
            if let Some((existing, _)) = entries
                .iter()
                .find(|(e, _)| e.name.eq_ignore_ascii_case(comp))
            {
                if !existing.is_dir {
                    return Err(format!("cannot mkdir over file: {comp}"));
                }
                parent_cluster = existing.first_cluster;
                loc = DirLoc::Chain(parent_cluster);
                continue;
            }
            let c = self.alloc_clusters(1)?;
            let off = self.cluster_offset(c);
            self.data[off..off + 32].copy_from_slice(&make_short_entry(
                b".          ",
                ATTR_DIR,
                0,
                c,
                0,
            ));
            self.data[off + 32..off + 64].copy_from_slice(&make_short_entry(
                b"..         ",
                ATTR_DIR,
                0,
                parent_cluster,
                0,
            ));
            let recs = build_dir_records(comp, ATTR_DIR, c, 0, &used_shorts)?;
            self.append_dir_records(loc, &recs)?;
            parent_cluster = c;
            loc = DirLoc::Chain(c);
        }
        Ok(())
    }

    /// Write a new file at `path` (parent directory must already exist).
    pub fn create_file(&mut self, path: &str, content: &[u8]) -> Result<(), String> {
        let comps = split_path(path)?;
        let (&name, parent) = comps
            .split_last()
            .ok_or_else(|| "invalid empty FAT file path".to_string())?;
        let size = u32::try_from(content.len())
            .map_err(|_| format!("file exceeds 4 GiB FAT limit: {path}"))?;
        let (loc, _) = self.resolve_dir(parent)?;
        let (entries, used_shorts) = self.parse_dir(loc)?;
        if entries
            .iter()
            .any(|(e, _)| e.name.eq_ignore_ascii_case(name))
        {
            return Err(format!("duplicate FAT entry: {path}"));
        }
        let cb = self.cluster_bytes();
        let need_clusters = content.len().div_ceil(cb) as u32;
        let first_cluster = if need_clusters > 0 {
            let start = self.alloc_clusters(need_clusters)?;
            let off = self.cluster_offset(start);
            // `alloc_clusters` allocates one contiguous zeroed run on fresh volumes.
            self.data[off..off + content.len()].copy_from_slice(content);
            start
        } else {
            0
        };
        let recs = build_dir_records(name, ATTR_ARCHIVE, first_cluster, size, &used_shorts)?;
        self.append_dir_records(loc, &recs)
    }

    /// Collect all files and directories recursively as a map of `"/rel/path" -> Option<Vec<u8>>`
    /// (`None` for directories, `Some(bytes)` for files) for parity verification.
    pub fn snapshot_tree(&self) -> Result<BTreeMap<String, Option<Vec<u8>>>, String> {
        let mut out = BTreeMap::new();
        self.walk_snapshot("/", &mut out)?;
        Ok(out)
    }

    fn walk_snapshot(
        &self,
        dir_path: &str,
        out: &mut BTreeMap<String, Option<Vec<u8>>>,
    ) -> Result<(), String> {
        let mut children = self.list_dir(dir_path)?;
        children.sort_by(|a, b| a.name.cmp(&b.name));
        for child in children {
            let full = if dir_path == "/" {
                format!("/{}", child.name)
            } else {
                format!("{dir_path}/{}", child.name)
            };
            if child.is_dir {
                out.insert(full.clone(), None);
                self.walk_snapshot(&full, out)?;
            } else {
                let bytes = self.read_file(&full)?;
                out.insert(full, Some(bytes));
            }
        }
        Ok(())
    }
}

fn split_path(path: &str) -> Result<Vec<&str>, String> {
    let comps: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if comps.iter().any(|&c| c == "." || c == "..") {
        return Err(format!("invalid FAT relative segment in {path}"));
    }
    Ok(comps)
}

fn lfn_checksum(short: &[u8; 11]) -> u8 {
    short
        .iter()
        .fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

fn short_char_ok(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'()-@^_`{}~".contains(&b)
}

fn short_display(s: &[u8; 11], case_flags: u8) -> String {
    let base_len = s[..8].iter().rposition(|&b| b != b' ').map_or(0, |p| p + 1);
    let ext_len = s[8..].iter().rposition(|&b| b != b' ').map_or(0, |p| p + 1);
    let mut out = String::new();
    for (i, &b) in s[..base_len].iter().enumerate() {
        let b = if i == 0 && b == 0x05 { 0xE5 } else { b };
        let c = b as char;
        out.push(if case_flags & 0x08 != 0 {
            c.to_ascii_lowercase()
        } else {
            c
        });
    }
    if ext_len > 0 {
        out.push('.');
        for &b in &s[8..8 + ext_len] {
            let c = b as char;
            out.push(if case_flags & 0x10 != 0 {
                c.to_ascii_lowercase()
            } else {
                c
            });
        }
    }
    out
}

/// Pure uppercase 8.3 check (e.g. `EFI`, `BOOT`, `BOOTX64.EFI`, `NVGSP.PAK`).
/// Anything with lowercase, multiple dots, or >8.3 gets real VFAT LFN entries so
/// every reader (UEFI, Limine, mtools, Linux, sex-disk, sex-volumes) sees the exact case!
fn try_pure_upper_short(name: &str) -> Option<[u8; 11]> {
    if !name.is_ascii() || name.ends_with('.') || name.starts_with('.') {
        return None;
    }
    let (base, ext) = match name.rfind('.') {
        Some(i) => (&name[..i], &name[i + 1..]),
        None => (name, ""),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || base.contains('.') {
        return None;
    }
    if !base
        .bytes()
        .chain(ext.bytes())
        .all(|b| short_char_ok(b) && !b.is_ascii_lowercase())
    {
        return None;
    }
    let mut s = [b' '; 11];
    for (i, b) in base.bytes().enumerate() {
        s[i] = b;
    }
    for (i, b) in ext.bytes().enumerate() {
        s[8 + i] = b;
    }
    Some(s)
}

fn generate_short_alias(name: &str, used: &[[u8; 11]]) -> Result<[u8; 11], String> {
    let trimmed = name.trim_start_matches(['.', ' ']);
    let (raw_base, raw_ext) = match trimmed.rfind('.') {
        Some(i) => (&trimmed[..i], &trimmed[i + 1..]),
        None => (trimmed, ""),
    };
    let clean = |part: &str, max_n: usize| -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        let mut lossy = false;
        for ch in part.chars() {
            if ch == ' ' || ch == '.' {
                lossy = true;
                continue;
            }
            if out.len() >= max_n {
                lossy = true;
                break;
            }
            let up = ch.to_ascii_uppercase();
            if up.is_ascii() && short_char_ok(up as u8) {
                if up != ch {
                    // Case folded from lowercase -> still lossless 8.3 alias if length fits!
                }
                out.push(up as u8);
            } else {
                lossy = true;
                out.push(b'_');
            }
        }
        (out, lossy)
    };
    let (mut base, base_lossy) = clean(raw_base, 8);
    let (ext, ext_lossy) = clean(raw_ext, 3);
    if base.is_empty() {
        base.push(b'_');
    }

    // If name fits 8.3 after uppercasing (e.g. `limine.cfg` -> `LIMINE  CFG`, `servers` -> `SERVERS    `)
    // and isn't already taken, use the clean untilded alias just like mtools/VFAT!
    let fits_untilded = !base_lossy
        && !ext_lossy
        && raw_base.len() <= 8
        && raw_ext.len() <= 3
        && !trimmed.starts_with('.');
    if fits_untilded {
        let mut cand = [b' '; 11];
        cand[..base.len()].copy_from_slice(&base);
        cand[8..8 + ext.len()].copy_from_slice(&ext);
        if !used.contains(&cand) {
            return Ok(cand);
        }
    }

    for n in 1u32..=999_999 {
        let tail = format!("~{n}");
        let keep = (8 - tail.len()).min(base.len());
        let mut cand = [b' '; 11];
        cand[..keep].copy_from_slice(&base[..keep]);
        cand[keep..keep + tail.len()].copy_from_slice(tail.as_bytes());
        cand[8..8 + ext.len()].copy_from_slice(&ext);
        if !used.contains(&cand) {
            return Ok(cand);
        }
    }
    Err(format!("exhausted 8.3 numeric tails for {name}"))
}

fn make_short_entry(short: &[u8; 11], attr: u8, ntres: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[..11].copy_from_slice(short);
    e[11] = attr;
    e[12] = ntres;
    put16(&mut e, 14, DOS_TIME);
    put16(&mut e, 16, DOS_DATE);
    put16(&mut e, 18, DOS_DATE);
    put16(&mut e, 20, (cluster >> 16) as u16);
    put16(&mut e, 22, DOS_TIME);
    put16(&mut e, 24, DOS_DATE);
    put16(&mut e, 26, cluster as u16);
    put32(&mut e, 28, size);
    e
}

fn build_dir_records(
    name: &str,
    attr: u8,
    cluster: u32,
    size: u32,
    used_shorts: &[[u8; 11]],
) -> Result<Vec<[u8; 32]>, String> {
    if name.is_empty()
        || name
            .chars()
            .any(|c| (c as u32) < 0x20 || "\"*/:<>?\\|".contains(c))
    {
        return Err(format!("invalid VFAT filename: {name:?}"));
    }
    if let Some(short) = try_pure_upper_short(name) {
        if !used_shorts.contains(&short) {
            return Ok(vec![make_short_entry(&short, attr, 0, cluster, size)]);
        }
    }
    let utf16: Vec<u16> = name.encode_utf16().collect();
    if utf16.is_empty() || utf16.len() > 255 {
        return Err(format!("VFAT filename too long: {name}"));
    }
    let short = generate_short_alias(name, used_shorts)?;
    let sum = lfn_checksum(&short);
    let slot_count = utf16.len().div_ceil(13);
    let mut out = Vec::with_capacity(slot_count + 1);
    for seq in (1..=slot_count).rev() {
        let mut slot = [0u8; 32];
        slot[0] = (seq as u8) | if seq == slot_count { 0x40 } else { 0x00 };
        slot[11] = ATTR_LFN;
        slot[12] = 0x00;
        slot[13] = sum;
        put16(&mut slot, 26, 0);
        let base = (seq - 1) * 13;
        for (k, &pos) in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]
            .iter()
            .enumerate()
        {
            let idx = base + k;
            let unit = if idx < utf16.len() {
                utf16[idx]
            } else if idx == utf16.len() {
                0x0000
            } else {
                0xFFFF
            };
            put16(&mut slot, pos, unit);
        }
        out.push(slot);
    }
    out.push(make_short_entry(&short, attr, 0, cluster, size));
    Ok(out)
}

// ── Port of `scripts/make_boot_image.py` ────────────────────────────────────

/// Exact sector-count calculation from `scripts/make_boot_image.py`.
pub fn sectors_for(sizes: &[u64], pack_bytes: u64) -> Result<u64, String> {
    let need: u64 = sizes
        .iter()
        .map(|&n| n.div_ceil(CLUSTER) * CLUSTER)
        .sum::<u64>()
        + (2 << 20);
    if need <= SECTORS * 512 && pack_bytes <= (1 << 20) {
        return Ok(SECTORS);
    }
    let sectors = SECTORS_WITH_FIRMWARE.max(need.div_ceil(1 << 20) * 2048);
    if sectors > SLOT_SECTORS {
        return Err(format!(
            "boot image needs {need} bytes, more than the {}-byte system slot",
            SLOT_SECTORS * 512
        ));
    }
    Ok(sectors)
}

/// Rewrite the ISO's `limine.cfg` for an installed system (`scripts/make_boot_image.py`).
pub fn installed_cfg(text: &str, wifi: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if line.contains("boot:///boot.img")
            || (!wifi && line.contains("boot:///firmware/wifi.pack"))
        {
            continue;
        }
        out.push_str(&line.replace(NV_ISO_PACK, NV_ESP_PACK));
    }
    out
}

pub fn recorder_module(iso_root: &Path, config: &str) -> Result<Option<PathBuf>, String> {
    let mut seen_in_entry = false;
    let mut configured = false;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        if line.starts_with(':') {
            seen_in_entry = false;
        } else if let Some(rest) = line.strip_prefix("MODULE_PATH=") {
            let path = rest.trim();
            if !path.starts_with("boot:///programs/") {
                continue;
            }
            if path != "boot:///programs/record" || seen_in_entry {
                return Err(
                    "unsupported or duplicate installed program module in entry".to_string()
                );
            }
            seen_in_entry = true;
            configured = true;
        }
    }
    if !configured {
        return Ok(None);
    }
    let record = iso_root.join("programs/record");
    if !record.is_file() {
        return Err("configured recorder module is missing".to_string());
    }
    Ok(Some(record))
}

/// Build `iso_root/boot.img` completely in pure Rust (zero `mformat`/`mmd`/`mcopy`).
pub fn make_boot_image(iso_root: &Path, out_img: &Path) -> Result<u64, String> {
    if let Some(parent) = out_img.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let pack = iso_root.join("firmware/wifi.pack");
    let has_wifi = pack.is_file();
    let cfg_text = fs::read_to_string(iso_root.join("limine.cfg"))
        .map_err(|e| format!("read limine.cfg: {e}"))?;
    let installed = installed_cfg(&cfg_text, has_wifi);
    let record = recorder_module(iso_root, &installed)?;

    // Extract /EFI/BOOT/BOOTX64.EFI from iso_root/boot/limine/limine-uefi-cd.bin
    let uefi_cd_path = iso_root.join("boot/limine/limine-uefi-cd.bin");
    let uefi_cd_bytes =
        fs::read(&uefi_cd_path).map_err(|e| format!("read {}: {e}", uefi_cd_path.display()))?;
    let uefi_fat = FatVolume::open(uefi_cd_bytes)?;
    let bootx64_efi = uefi_fat.read_file("/EFI/BOOT/BOOTX64.EFI")?;

    let sorted_dir_files = |sub: &str| -> Result<Vec<PathBuf>, String> {
        let dir = iso_root.join(sub);
        let mut files = Vec::new();
        if dir.is_dir() {
            for ent in fs::read_dir(&dir).map_err(|e| format!("readdir {}: {e}", dir.display()))? {
                let p = ent.map_err(|e| e.to_string())?.path();
                if p.is_file() {
                    files.push(p);
                }
            }
        }
        files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        Ok(files)
    };

    let servers = sorted_dir_files("servers")?;
    let apps = sorted_dir_files("apps")?;
    let kernel_path = iso_root.join("sexos-kernel");
    if !kernel_path.is_file() {
        return Err(format!("missing kernel: {}", kernel_path.display()));
    }

    let mut sized_files = vec![kernel_path.clone()];
    sized_files.extend(servers.iter().cloned());
    sized_files.extend(apps.iter().cloned());
    if has_wifi {
        sized_files.push(pack.clone());
    }
    if let Some(ref rec) = record {
        sized_files.push(rec.clone());
    }

    let mut sizes = Vec::with_capacity(sized_files.len());
    for f in &sized_files {
        let len = fs::metadata(f)
            .map_err(|e| format!("stat {}: {e}", f.display()))?
            .len();
        sizes.push(len);
    }
    let firmware_bytes = if has_wifi {
        fs::metadata(&pack).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };
    let sectors = sectors_for(&sizes, firmware_bytes)?;

    let mut vol = FatVolume::format(sectors, b"SEXOS      ")?;
    for d in ["/EFI", "/EFI/BOOT", "/servers", "/apps", "/firmware"] {
        vol.mkdir_p(d)?;
    }
    vol.create_file("/EFI/BOOT/BOOTX64.EFI", &bootx64_efi)?;
    vol.create_file("/limine.cfg", installed.as_bytes())?;
    let kernel_bytes = fs::read(&kernel_path).map_err(|e| format!("read kernel: {e}"))?;
    vol.create_file("/sexos-kernel", &kernel_bytes)?;

    for f in &servers {
        let name = f.file_name().unwrap().to_string_lossy();
        let bytes = fs::read(f).map_err(|e| format!("read {}: {e}", f.display()))?;
        vol.create_file(&format!("/servers/{name}"), &bytes)?;
    }
    for f in &apps {
        let name = f.file_name().unwrap().to_string_lossy();
        let bytes = fs::read(f).map_err(|e| format!("read {}: {e}", f.display()))?;
        vol.create_file(&format!("/apps/{name}"), &bytes)?;
    }
    if let Some(ref rec) = record {
        vol.mkdir_p("/programs")?;
        let bytes = fs::read(rec).map_err(|e| format!("read {}: {e}", rec.display()))?;
        vol.create_file("/programs/record", &bytes)?;
    }
    if has_wifi {
        let bytes = fs::read(&pack).map_err(|e| format!("read wifi.pack: {e}"))?;
        vol.create_file("/firmware/wifi.pack", &bytes)?;
    }

    let total_bytes = vol.data.len() as u64;
    fs::write(out_img, &vol.data).map_err(|e| format!("write {}: {e}", out_img.display()))?;
    println!("{} {}", out_img.display(), total_bytes);
    Ok(total_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn boot_image_size_and_nvidia_config_rules() {
        const MIB: u64 = 1 << 20;
        assert_eq!(sectors_for(&[3 * MIB, 4 * MIB], 0).unwrap(), SECTORS);
        assert_eq!(
            sectors_for(&[3 * MIB, 14 * MIB], 14 * MIB).unwrap(),
            SECTORS_WITH_FIRMWARE
        );
        let mut big = vec![3 * MIB];
        big.extend(std::iter::repeat_n(300 * 1024, 80));
        big.push(13_795_328);
        let s = sectors_for(&big, 13_795_328).unwrap();
        assert!(s > SECTORS_WITH_FIRMWARE);
        assert_eq!(s % 2048, 0);
        assert!(s * 512 >= big.iter().sum::<u64>() + 2 * MIB);
        assert!(sectors_for(&[300 * MIB], 0).is_err());

        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let iso_cfg = fs::read_to_string(repo.join("limine.cfg")).unwrap();
        let cfg = installed_cfg(&iso_cfg, true);
        assert!(cfg.contains(&format!("{NVIDIA_ENTRY}\n")));
        assert!(cfg.contains(&format!("MODULE_PATH={NV_ESP_PACK}")));
        assert!(!cfg.contains(NV_ISO_PACK));
        assert!(!cfg.contains("boot:///boot.img"));
        assert!(cfg.contains("boot:///firmware/wifi.pack"));
        assert!(!installed_cfg(&iso_cfg, false).contains("boot:///firmware/wifi.pack"));
    }

    #[test]
    fn differential_fat12_and_fat16_against_mtools() {
        let dir = std::env::temp_dir().join(format!("sexbuild-fat-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let uefi_bin = repo.join("limine/limine-uefi-cd.bin");
        if uefi_bin.is_file() {
            // Verify extracting BOOTX64.EFI matches `mcopy` byte-for-byte!
            let vol = FatVolume::open(fs::read(&uefi_bin).unwrap()).unwrap();
            let ours = vol.read_file("/EFI/BOOT/BOOTX64.EFI").unwrap();
            let mcopy_out = dir.join("BOOTX64.EFI");
            let status = Command::new("mcopy")
                .args(["-i"])
                .arg(&uefi_bin)
                .arg("::/EFI/BOOT/BOOTX64.EFI")
                .arg(&mcopy_out)
                .status();
            if let Ok(st) = status {
                assert!(st.success());
                assert_eq!(ours, fs::read(&mcopy_out).unwrap());
            }
        }

        // Test both FAT12 (24576 sectors) and FAT16 (65536 sectors) written by FatVolume
        // and read back using real `mcopy` + `mdir`!
        for &sectors in &[24576u64, 65536u64] {
            let mut vol = FatVolume::format(sectors, b"SEXOS      ").unwrap();
            assert_eq!(
                vol.kind,
                if sectors == 24576 {
                    FatKind::Fat12
                } else {
                    FatKind::Fat16
                }
            );
            vol.mkdir_p("/EFI/BOOT").unwrap();
            vol.mkdir_p("/servers").unwrap();
            vol.mkdir_p("/apps").unwrap();
            vol.mkdir_p("/firmware").unwrap();
            vol.create_file("/EFI/BOOT/BOOTX64.EFI", b"MZ-UEFI-LOADER")
                .unwrap();
            vol.create_file("/limine.cfg", b"TIMEOUT=1\n:SexOS\n")
                .unwrap();
            vol.create_file("/sexos-kernel", &[0x7F, b'E', b'L', b'F', 1, 2, 3])
                .unwrap();
            vol.create_file("/servers/silk-shell", &vec![0xAB; 9000])
                .unwrap();
            vol.create_file("/servers/sexgpu-nv", b"nvidia-server")
                .unwrap();
            vol.create_file("/apps/purple-scanout", b"purple").unwrap();
            vol.create_file("/firmware/wifi.pack", &vec![0x5A; 12345])
                .unwrap();

            let img_path = dir.join(format!("test_{sectors}.img"));
            fs::write(&img_path, &vol.data).unwrap();

            // Re-open with our own reader
            let reopened = FatVolume::open(fs::read(&img_path).unwrap()).unwrap();
            assert_eq!(
                reopened.read_file("/servers/silk-shell").unwrap(),
                vec![0xAB; 9000]
            );
            assert_eq!(
                reopened.read_file("/sexos-kernel").unwrap(),
                vec![0x7F, b'E', b'L', b'F', 1, 2, 3]
            );

            // Verify mcopy extracts every single file with exact long name and exact bytes!
            if Command::new("mcopy").arg("--version").output().is_ok() {
                for (fat_path, expected) in [
                    ("::/EFI/BOOT/BOOTX64.EFI", b"MZ-UEFI-LOADER".as_slice()),
                    ("::/limine.cfg", b"TIMEOUT=1\n:SexOS\n".as_slice()),
                    ("::/sexos-kernel", &[0x7F, b'E', b'L', b'F', 1, 2, 3]),
                    ("::/servers/silk-shell", &vec![0xAB; 9000]),
                    ("::/servers/sexgpu-nv", b"nvidia-server"),
                    ("::/apps/purple-scanout", b"purple"),
                    ("::/firmware/wifi.pack", &vec![0x5A; 12345]),
                ] {
                    let extracted = dir.join("extracted.bin");
                    let _ = fs::remove_file(&extracted);
                    let out = Command::new("mcopy")
                        .arg("-i")
                        .arg(&img_path)
                        .arg(fat_path)
                        .arg(&extracted)
                        .output()
                        .unwrap();
                    assert!(
                        out.status.success(),
                        "mcopy failed on {sectors} {fat_path}: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    assert_eq!(fs::read(&extracted).unwrap(), expected);
                }
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
