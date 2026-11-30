// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust ELF64 executable instruction scanner (`scripts/key_bytes.py`) and
//! opt-in recorder staging stripper (`scripts/strip_recording_boot.py`).
//!
//! Parses ELF64 program headers (`PT_LOAD` with `PF_X`) and relocatable object
//! section headers (`SHT_PROGBITS` with `SHF_EXECINSTR`) directly in Rust —
//! zero `llvm-readelf` or `llvm-strip` subprocesses required.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::json::JsonValue;
use crate::os;
use crate::sha256::sha256_hex;

#[inline]
fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Exact instruction-byte refusal rule from `sex_pdx::program_code::refused`
/// and `scripts/key_bytes.py`:
/// - `0F 01 EF`: `WRPKRU`
/// - `0F AE /5` (memory form, `mod != 3`): `XRSTOR`
/// - `0F C7 /3` (memory form, `mod != 3`): `XRSTORS`
#[inline]
pub fn refused(b1: u8, b2: u8) -> bool {
    let reg = (b2 >> 3) & 7;
    let memory = (b2 >> 6) != 3;
    (b1 == 0x01 && b2 == 0xEF)
        || (b1 == 0xAE && reg == 5 && memory)
        || (b1 == 0xC7 && reg == 3 && memory)
}

pub fn hits_in_slice(data: &[u8]) -> Vec<usize> {
    if data.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for i in 0..data.len() - 2 {
        if data[i] == 0x0F && refused(data[i + 1], data[i + 2]) {
            out.push(i);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyHit {
    pub region: String,
    pub address_or_offset: u64,
}

/// Scan an ELF64 file (executable, PIE, kernel, or `.o` relocatable object) for
/// refused PKRU/XRSTOR instruction byte sequences.
/// Non-ELF fixture files return `Ok(vec![])` unless `strict_elf` is true.
pub fn scan_elf_bytes(data: &[u8], strict_elf: bool) -> Result<Vec<KeyHit>, String> {
    if data.len() < 64 || &data[0..4] != b"\x7fELF" {
        if strict_elf {
            return Err("not an ELF64 binary".to_string());
        }
        return Ok(Vec::new());
    }
    if data[4] != 2 || data[5] != 1 {
        return Err("expected 64-bit little-endian ELF".to_string());
    }
    let e_type = le16(data, 16);
    let mut found = Vec::new();

    if e_type == 1 {
        // ET_REL: scan SHT_PROGBITS (1) sections with SHF_EXECINSTR (0x4)
        let e_shoff = le64(data, 40) as usize;
        let e_shentsize = le16(data, 58) as usize;
        let e_shnum = le16(data, 60) as usize;
        let e_shstrndx = le16(data, 62) as usize;
        if e_shentsize < 64 || e_shoff.saturating_add(e_shentsize * e_shnum) > data.len() {
            return Err("truncated ELF64 section header table".to_string());
        }
        let shstrtab: &[u8] = if e_shstrndx < e_shnum {
            let s = &data[e_shoff + e_shstrndx * e_shentsize..][..e_shentsize];
            let off = le64(s, 24) as usize;
            let sz = le64(s, 32) as usize;
            data.get(off..off.saturating_add(sz)).unwrap_or(&[])
        } else {
            &[]
        };

        for idx in 0..e_shnum {
            let sh = &data[e_shoff + idx * e_shentsize..][..e_shentsize];
            let sh_name_off = le32(sh, 0) as usize;
            let sh_type = le32(sh, 4);
            let sh_flags = le64(sh, 8);
            let sh_offset = le64(sh, 24) as usize;
            let sh_size = le64(sh, 32) as usize;
            // SHT_PROGBITS = 1, SHF_EXECINSTR = 0x4
            if sh_type == 1 && (sh_flags & 0x4) != 0 {
                let sec_bytes = data
                    .get(sh_offset..sh_offset.saturating_add(sh_size))
                    .ok_or_else(|| "ELF section out of bounds".to_string())?;
                let name = read_cstr(shstrtab, sh_name_off);
                for rel in hits_in_slice(sec_bytes) {
                    found.push(KeyHit {
                        region: name.clone(),
                        address_or_offset: rel as u64,
                    });
                }
            }
        }
    } else {
        // Executable / shared / PIE: scan PT_LOAD (1) segments with PF_X (0x1)
        let e_phoff = le64(data, 32) as usize;
        let e_phentsize = le16(data, 54) as usize;
        let e_phnum = le16(data, 56) as usize;
        if e_phentsize < 56 || e_phoff.saturating_add(e_phentsize * e_phnum) > data.len() {
            return Err("truncated ELF64 program header table".to_string());
        }
        for idx in 0..e_phnum {
            let ph = &data[e_phoff + idx * e_phentsize..][..e_phentsize];
            let p_type = le32(ph, 0);
            let p_flags = le32(ph, 4);
            let p_offset = le64(ph, 8) as usize;
            let p_vaddr = le64(ph, 16);
            let p_filesz = le64(ph, 32) as usize;
            if p_type == 1 && (p_flags & 0x1) != 0 {
                let seg_bytes = data
                    .get(p_offset..p_offset.saturating_add(p_filesz))
                    .ok_or_else(|| "ELF PT_LOAD segment out of bounds".to_string())?;
                for rel in hits_in_slice(seg_bytes) {
                    let at = if p_vaddr != 0 {
                        p_vaddr.wrapping_add(rel as u64)
                    } else {
                        rel as u64
                    };
                    found.push(KeyHit {
                        region: "LOAD".to_string(),
                        address_or_offset: at,
                    });
                }
            }
        }
    }
    Ok(found)
}

pub fn scan_file(path: &Path, strict_elf: bool) -> Result<Vec<KeyHit>, String> {
    let data = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    scan_elf_bytes(&data, strict_elf)
}

/// CLI entrypoint matching `scripts/key_bytes.py FILE...`.
/// Returns `Ok(true)` if clean (0 hits), `Ok(false)` if any file had hits.
pub fn run_key_bytes_cli(paths: &[impl AsRef<Path>]) -> Result<bool, String> {
    let mut bad = false;
    for p in paths {
        let p = p.as_ref();
        for hit in scan_file(p, true)? {
            println!(
                "{}: {} {:#x}",
                p.display(),
                hit.region,
                hit.address_or_offset
            );
            bad = true;
        }
    }
    Ok(!bad)
}

fn read_cstr(tab: &[u8], off: usize) -> String {
    let Some(tail) = tab.get(off..) else {
        return String::new();
    };
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    String::from_utf8_lossy(&tail[..end]).into_owned()
}

// ── Port of `scripts/strip_recording_boot.py` ───────────────────────────────

fn mask_section_fields(data: &[u8], base_offset: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for (lo, hi) in [(40usize, 48usize), (58usize, 64usize)] {
        let start = lo.max(base_offset);
        let end = hi.min(base_offset + out.len());
        if start < end {
            out[start - base_offset..end - base_offset].fill(0);
        }
    }
    out
}

/// Pure-Rust ELF64 section stripper & segment verifier (`scripts/strip_recording_boot.py`).
fn strip_and_validate_elf64(before: &[u8]) -> Result<(Vec<u8>, Vec<JsonValue>), String> {
    if before.len() < 64 || &before[0..7] != b"\x7fELF\x02\x01\x01" {
        return Err("requires ELF64 little endian".to_string());
    }
    if le16(before, 18) != 62 {
        return Err("requires x86-64".to_string());
    }
    let phoff = le64(before, 32) as usize;
    let phentsize = le16(before, 54) as usize;
    let phnum = le16(before, 56) as usize;
    if phentsize != 56 || phnum == 0 || phnum > 128 || phoff + phentsize * phnum > before.len() {
        return Err("invalid program table".to_string());
    }

    let mut keep_end = (phoff + phentsize * phnum).max(64);
    for i in 0..phnum {
        let ph = &before[phoff + i * phentsize..][..56];
        let start = le64(ph, 8) as usize;
        let filesz = le64(ph, 32) as usize;
        if filesz > 0 {
            let end = start
                .checked_add(filesz)
                .ok_or_else(|| "segment overflow".to_string())?;
            if end > before.len() {
                return Err("truncated file-backed program segment".to_string());
            }
            keep_end = keep_end.max(end);
        }
    }

    let mut after = before[..keep_end].to_vec();
    // Zero e_shoff (40..48) and e_shentsize/e_shnum/e_shstrndx (58..64)
    after[40..48].fill(0);
    after[58..64].fill(0);

    // Exact validation from `strip_recording_boot.py`
    if mask_section_fields(&before[..64], 0) != mask_section_fields(&after[..64], 0) {
        return Err("runtime ELF header changed".to_string());
    }
    if before[phoff..phoff + phentsize * phnum] != after[phoff..phoff + phentsize * phnum] {
        return Err("program header changed".to_string());
    }

    let mut loaded = Vec::new();
    for i in 0..phnum {
        let ph = &before[phoff + i * phentsize..][..56];
        let kind = le32(ph, 0);
        let flags = le32(ph, 4);
        let start = le64(ph, 8) as usize;
        let va = le64(ph, 16);
        let length = le64(ph, 32) as usize;
        let memory = le64(ph, 40);
        if length == 0 {
            continue;
        }
        let orig_masked = mask_section_fields(&before[start..start + length], start);
        let after_masked = mask_section_fields(&after[start..start + length], start);
        if orig_masked != after_masked {
            return Err("file-backed program segment changed".to_string());
        }
        if kind != 1 {
            continue;
        }
        let mut row = BTreeMap::new();
        row.insert("file_bytes".to_string(), JsonValue::Int(length as i64));
        row.insert("flags".to_string(), JsonValue::Int(flags as i64));
        row.insert(
            "masked_sha256".to_string(),
            JsonValue::String(sha256_hex(&orig_masked)),
        );
        row.insert("memory_bytes".to_string(), JsonValue::Int(memory as i64));
        row.insert("va".to_string(), JsonValue::Int(va as i64));
        loaded.push(JsonValue::Object(row));
    }
    if loaded.is_empty() {
        return Err("no load segments".to_string());
    }
    Ok((after, loaded))
}

pub fn strip_recording_boot(iso_root: &Path, receipt_path: &Path) -> Result<(), String> {
    if os::env_var("SEXOS_RECORDER").as_deref() != Some("1") {
        return Err("only explicit recorder profile may compact staging".to_string());
    }
    let record_path = iso_root.join("programs/record");
    if !record_path.is_file() {
        return Err("missing iso_root/programs/record".to_string());
    }

    let collect_sorted = |sub: &str| -> Result<Vec<std::path::PathBuf>, String> {
        let mut out = Vec::new();
        let d = iso_root.join(sub);
        if d.is_dir() {
            for e in fs::read_dir(&d).map_err(|e| e.to_string())? {
                out.push(e.map_err(|e| e.to_string())?.path());
            }
        }
        out.sort();
        Ok(out)
    };

    let mut paths = collect_sorted("servers")?;
    paths.extend(collect_sorted("apps")?);
    paths.push(record_path.clone());

    let mut receipt = BTreeMap::new();
    receipt.insert("modules".to_string(), JsonValue::Array(Vec::new()));
    receipt.insert(
        "scope".to_string(),
        JsonValue::String(
            "staged server/app/record ELFs only; kernel, original targets and all firmware preserved"
                .to_string(),
        ),
    );
    receipt.insert(
        "status".to_string(),
        JsonValue::String("incomplete".to_string()),
    );

    let save = |r: &BTreeMap<String, JsonValue>| -> Result<(), String> {
        if let Some(p) = receipt_path.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        fs::write(
            receipt_path,
            JsonValue::Object(r.clone()).to_pretty_string() + "\n",
        )
        .map_err(|e| e.to_string())
    };
    save(&receipt)?;

    let run = || -> Result<(), String> {
        let mut modules = Vec::new();
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let before = fs::read(&path).map_err(|e| e.to_string())?;
            if !before.starts_with(b"\x7fELF") {
                continue;
            }
            let (after, loads) = strip_and_validate_elf64(&before)?;
            if path == record_path && !scan_elf_bytes(&after, true)?.is_empty() {
                return Err("stripped record binary holds refused key bytes".to_string());
            }
            let tmp = path.with_file_name(format!(
                "{}.stripped.tmp",
                path.file_name().unwrap().to_string_lossy()
            ));
            fs::write(&tmp, &after).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &path).map_err(|e| e.to_string())?;

            let rel = path
                .strip_prefix(iso_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let mut row = BTreeMap::new();
            row.insert(
                "after_bytes".to_string(),
                JsonValue::Int(after.len() as i64),
            );
            row.insert(
                "after_sha256".to_string(),
                JsonValue::String(sha256_hex(&after)),
            );
            row.insert(
                "before_bytes".to_string(),
                JsonValue::Int(before.len() as i64),
            );
            row.insert(
                "before_sha256".to_string(),
                JsonValue::String(sha256_hex(&before)),
            );
            row.insert("load_segments".to_string(), JsonValue::Array(loads));
            row.insert("path".to_string(), JsonValue::String(rel));
            modules.push(JsonValue::Object(row));
            receipt.insert("modules".to_string(), JsonValue::Array(modules.clone()));
            save(&receipt)?;
        }
        receipt.insert(
            "status".to_string(),
            JsonValue::String("verified".to_string()),
        );
        save(&receipt)
    };

    if let Err(err) = run() {
        receipt.insert("error".to_string(), JsonValue::String(err.clone()));
        let _ = save(&receipt);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_elf64(code: &[u8], vaddr: u64) -> Vec<u8> {
        let mut elf = vec![0u8; 4096 + code.len()];
        elf[0..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        elf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff = 64
        elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize = 56
        elf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum = 1
        let ph = &mut elf[64..120];
        ph[0..4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        ph[4..8].copy_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
        ph[8..16].copy_from_slice(&4096u64.to_le_bytes()); // p_offset
        ph[16..24].copy_from_slice(&vaddr.to_le_bytes()); // p_vaddr
        ph[32..40].copy_from_slice(&(code.len() as u64).to_le_bytes()); // p_filesz
        ph[40..48].copy_from_slice(&(code.len() as u64).to_le_bytes()); // p_memsz
        elf[4096..4096 + code.len()].copy_from_slice(code);
        elf
    }

    #[test]
    fn detects_wrpkru_xrstor_xrstors_and_allows_reg_forms() {
        // Clean code + LFENCE (`0f ae e8`, mod=3 reg=5 -> register form, NOT memory XRSTOR!)
        let clean = make_synthetic_elf64(&[0x90, 0x0F, 0xAE, 0xE8, 0xC3], 0x401000);
        assert!(scan_elf_bytes(&clean, true).unwrap().is_empty());

        // WRPKRU (`0f 01 ef`), XRSTOR mem (`0f ae 28`), XRSTORS mem (`0f c7 18`)
        let dirty = make_synthetic_elf64(
            &[0x90, 0x0F, 0x01, 0xEF, 0x0F, 0xAE, 0x28, 0x0F, 0xC7, 0x18],
            0x401000,
        );
        let hits = scan_elf_bytes(&dirty, true).unwrap();
        assert_eq!(
            hits,
            vec![
                KeyHit {
                    region: "LOAD".to_string(),
                    address_or_offset: 0x401001
                },
                KeyHit {
                    region: "LOAD".to_string(),
                    address_or_offset: 0x401004
                },
                KeyHit {
                    region: "LOAD".to_string(),
                    address_or_offset: 0x401007
                },
            ]
        );
    }
}
