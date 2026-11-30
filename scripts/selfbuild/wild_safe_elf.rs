// SPDX-License-Identifier: GPL-3.0-only
//! The native Wild output check. Match sex_pdx::program_code and key_bytes.py.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn refused(b1: u8, b2: u8) -> bool {
    let reg = (b2 >> 3) & 7;
    let memory = b2 >> 6 != 3;
    (b1 == 0x01 && b2 == 0xef)
        || (b1 == 0xae && reg == 5 && memory)
        || (b1 == 0xc7 && reg == 3 && memory)
}

/// First refused virtual address in an executable PT_LOAD. ET_REL is not loadable.
pub fn first_refused(path: &Path) -> io::Result<Option<u64>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len < 64 {
        return Err(invalid("short ELF header"));
    }
    let mut ehdr = [0; 64];
    file.read_exact(&mut ehdr)?;
    if &ehdr[..4] != b"\x7fELF" || ehdr[4] != 2 || ehdr[5] != 1 {
        return Err(invalid("expected little-endian ELF64"));
    }
    if u16_at(&ehdr, 16) == 1 {
        return Ok(None);
    }
    let phoff = u64_at(&ehdr, 32);
    let phentsize = u16_at(&ehdr, 54) as u64;
    let phnum = u16_at(&ehdr, 56) as u64;
    if phentsize < 56 || phoff.checked_add(phentsize.checked_mul(phnum).ok_or_else(|| invalid("program headers overflow"))?)
        .is_none_or(|end| end > len) {
        return Err(invalid("program headers outside ELF"));
    }
    for i in 0..phnum {
        file.seek(SeekFrom::Start(phoff + i * phentsize))?;
        let mut phdr = [0; 56];
        file.read_exact(&mut phdr)?;
        if u32_at(&phdr, 0) != PT_LOAD || u32_at(&phdr, 4) & PF_X == 0 {
            continue;
        }
        let off = u64_at(&phdr, 8);
        let va = u64_at(&phdr, 16);
        let size = u64_at(&phdr, 32);
        if off.checked_add(size).is_none_or(|end| end > len) || va.checked_add(size).is_none() {
            return Err(invalid("executable segment outside ELF"));
        }
        file.seek(SeekFrom::Start(off))?;
        let mut remaining = size;
        let mut pos = 0u64;
        let mut history = [0; 2];
        let mut seen = 0u64;
        let mut buf = [0; 65536];
        while remaining != 0 {
            let n = usize::try_from(remaining.min(buf.len() as u64)).unwrap();
            file.read_exact(&mut buf[..n])?;
            for &b in &buf[..n] {
                if seen >= 2 && history[0] == 0x0f && refused(history[1], b) {
                    return Ok(Some(va + pos - 2));
                }
                history = [history[1], b];
                seen += 1;
                pos += 1;
            }
            remaining -= n as u64;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(code: &[u8], kind: u16) -> Vec<u8> {
        let mut elf = vec![0u8; 0x10000 + code.len()];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[16..18].copy_from_slice(&kind.to_le_bytes());
        elf[32..40].copy_from_slice(&64u64.to_le_bytes());
        elf[54..56].copy_from_slice(&56u16.to_le_bytes());
        elf[56..58].copy_from_slice(&1u16.to_le_bytes());
        elf[64..68].copy_from_slice(&PT_LOAD.to_le_bytes());
        elf[68..72].copy_from_slice(&PF_X.to_le_bytes());
        elf[72..80].copy_from_slice(&0x10000u64.to_le_bytes());
        elf[80..88].copy_from_slice(&0x400000u64.to_le_bytes());
        elf[96..104].copy_from_slice(&(code.len() as u64).to_le_bytes());
        elf[0x10000..].copy_from_slice(code);
        elf
    }

    fn scan(bytes: &[u8]) -> io::Result<Option<u64>> {
        let path = std::env::temp_dir().join(format!("wild-safe-elf-{}-{}", std::process::id(), bytes.len()));
        std::fs::write(&path, bytes)?;
        let result = first_refused(&path);
        std::fs::remove_file(path)?;
        result
    }

    #[test]
    fn matches_loader_patterns_and_chunk_boundary() {
        let mut code = vec![0x90; 65539];
        code[65535..65538].copy_from_slice(&[0x0f, 0x01, 0xef]);
        assert_eq!(scan(&synthetic(&code, 3)).unwrap(), Some(0x400000 + 65535));
        assert_eq!(scan(&synthetic(&[0x0f, 0xae, 0x28], 3)).unwrap(), Some(0x400000));
        assert_eq!(scan(&synthetic(&[0x0f, 0xc7, 0x18], 3)).unwrap(), Some(0x400000));
        assert_eq!(scan(&synthetic(&[0x0f, 0xae, 0xe8], 3)).unwrap(), None);
        assert_eq!(scan(&synthetic(&[0x0f, 0xc7, 0xd8], 3)).unwrap(), None);
        assert_eq!(scan(&synthetic(&[0x0f, 0x01, 0xef], 1)).unwrap(), None);
        let mut nonexec = synthetic(&[0x0f, 0x01, 0xef], 3);
        nonexec[68..72].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(scan(&nonexec).unwrap(), None);
    }

    #[test]
    fn rejects_truncated_executable_segment() {
        let mut elf = synthetic(&[0x90], 3);
        elf[96..104].copy_from_slice(&2u64.to_le_bytes());
        assert_eq!(scan(&elf).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
