//! Pure-Rust in-process x86-64 static-PIE ELF64 linker for SexOS (`target_os = "hermit"`).
//!
//! Produces position-independent (`ET_DYN`) executables conforming to
//! `sex_pdx::program_image::parse` and `sex_pdx::program_code::refused` (no W+X segments,
//! page-separated RO / RX / RW `PT_LOAD` segments, `R_X86_64_RELATIVE` relocations in
//! `PT_DYNAMIC`, optional `PT_TLS` and `PT_GNU_STACK`, and automatic section-order retry
//! if a displacement forms a PKU-privileged instruction sequence).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

use object::elf::{
    self, DT_NULL, DT_RELA, DT_RELAENT, DT_RELASZ, EM_X86_64, ET_DYN, PF_R, PF_W, PF_X,
    PT_DYNAMIC, PT_GNU_STACK, PT_LOAD, PT_TLS, R_X86_64_32, R_X86_64_32S, R_X86_64_64,
    R_X86_64_GOTPCREL, R_X86_64_GOTPCRELX, R_X86_64_GOTTPOFF, R_X86_64_PC32, R_X86_64_PC64,
    R_X86_64_PLT32, R_X86_64_RELATIVE, R_X86_64_REX_GOTPCRELX, R_X86_64_TLSGD, R_X86_64_TPOFF32,
    SHF_ALLOC, SHF_EXECINSTR, SHF_TLS, SHF_WRITE, SHN_ABS, SHN_COMMON, SHN_UNDEF, SHT_FINI_ARRAY,
    SHT_INIT_ARRAY, SHT_NOBITS, SHT_PREINIT_ARRAY, STB_LOCAL, STB_WEAK, STT_COMMON, STT_SECTION,
     STT_TLS,
};
use object::read::archive::ArchiveFile;
use object::read::elf::{ElfFile64, FileHeader as _, Rela as _, SectionHeader as _, Sym as _};
use object::{LittleEndian, Object as _, ObjectSection as _};

const PAGE: u64 = 4096;
const EHDR_SIZE: u64 = 64;
const PHDR_SIZE: u64 = 56;
const RELA_SIZE: u64 = 24;
const DYN_SIZE: u64 = 16;

#[derive(Clone)]
struct InputSection {
    name: Vec<u8>,
    data: Vec<u8>,
    size: u64,
    align: u64,
    flags: u64,
    sh_type: u32,
    relocs: Vec<InputReloc>,
}

#[derive(Clone, Copy)]
struct InputReloc {
    offset: u64,
    r_type: u32,
    sym_idx: usize,
    addend: i64,
}

#[derive(Clone)]
struct InputSym {
    name: Vec<u8>,
    bind: u8,
    st_type: u8,
    shndx: u16,
    section: Option<usize>,
    value: u64,
    size: u64,
}

struct InputObject {
    name: String,
    sections: Vec<Option<InputSection>>,
    symbols: Vec<InputSym>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SymTarget {
    Section { obj: usize, sec: usize, offset: u64 },
    Tls { obj: usize, sec: usize, offset: u64 },
    Common { idx: usize },
    Absolute(u64),
    EhdrStart,
    Dynamic,
    BssStart,
    End,
    UndefinedWeak,
}

#[derive(Clone, Copy)]
struct GlobalDef {
    target: SymTarget,
    weak: bool,
}

#[derive(Clone, Copy)]
struct CommonSym {
    size: u64,
    align: u64,
}

fn align_up(v: u64, align: u64) -> u64 {
    let a = align.max(1);
    (v + a - 1) & !(a - 1)
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Other, msg.into())
}

fn parse_object(name: String, bytes: &[u8]) -> io::Result<InputObject> {
    let elf = ElfFile64::<LittleEndian>::parse(bytes)
        .map_err(|e| err(format!("invalid ELF object {name}: {e}")))?;
    let endian = LittleEndian;
    let raw_header = elf.elf_header();
    if raw_header.e_machine(endian) != EM_X86_64 {
        return Err(err(format!("unsupported ELF machine in {name}")));
    }
    let sec_table = elf.elf_section_table();
    let sym_table = sec_table
        .symbols(endian, bytes, elf::SHT_SYMTAB)
        .map_err(|e| err(format!("symbol table in {name}: {e}")))?;

    let mut sections = vec![None; sec_table.len()];
    for (idx, shdr) in sec_table.iter().enumerate() {
        let flags = shdr.sh_flags(endian);
        let sh_type = shdr.sh_type(endian);
        if flags & u64::from(SHF_ALLOC) == 0 {
            continue;
        }
        let sec_name = sec_table.section_name(endian, shdr).unwrap_or(b"").to_vec();
        let size = shdr.sh_size(endian);
        let align = shdr.sh_addralign(endian).max(1);
        let data = if sh_type == SHT_NOBITS {
            Vec::new()
        } else {
            shdr.data(endian, bytes)
                .map_err(|e| err(format!("section data in {name}: {e}")))?
                .to_vec()
        };
        sections[idx] = Some(InputSection {
            name: sec_name,
            data,
            size,
            align,
            flags,
            sh_type,
            relocs: Vec::new(),
        });
    }

    for shdr in sec_table.iter() {
        if shdr.sh_type(endian) != elf::SHT_RELA {
            continue;
        }
        let target_sec = shdr.sh_info(endian) as usize;
        let Some(Some(sec)) = sections.get_mut(target_sec) else { continue };
        let relas: &[elf::Rela64<LittleEndian>] = shdr
            .data_as_array(endian, bytes)
            .map_err(|e| err(format!("rela section in {name}: {e}")))?;
        for rela in relas {
            sec.relocs.push(InputReloc {
                offset: rela.r_offset(endian),
                r_type: rela.r_type(endian, false),
                sym_idx: rela.r_sym(endian, false) as usize,
                addend: rela.r_addend(endian),
            });
        }
    }

    let mut symbols = Vec::with_capacity(sym_table.len());
    for (idx, sym) in sym_table.iter().enumerate() {
        let sym_name = if idx == 0 {
            Vec::new()
        } else {
            sym.name(endian, sym_table.strings()).unwrap_or(b"").to_vec()
        };
        let shndx = sym.st_shndx(endian);
        let section = sym_table
            .section(endian, sym, idx)
            .ok()
            .flatten()
            .map(|s| s.0);
        symbols.push(InputSym {
            name: sym_name,
            bind: sym.st_bind(),
            st_type: sym.st_type(),
            shndx,
            section,
            value: sym.st_value(endian),
            size: sym.st_size(endian),
        });
    }

    Ok(InputObject { name, sections, symbols })
}

struct ParsedArgs {
    inputs: Vec<(PathBuf, bool)>,
    lib_dirs: Vec<PathBuf>,
    libs: Vec<(String, bool)>,
    entry: Vec<u8>,
    stack_size: u64,
}

fn expand_args(raw: &[OsString], out: &mut Vec<String>) -> io::Result<()> {
    for os in raw {
        let s = os.to_string_lossy();
        if let Some(resp) = s.strip_prefix('@') {
            let content = fs::read_to_string(resp)?;
            for token in split_response(&content) {
                out.push(token);
            }
        } else {
            out.push(s.into_owned());
        }
    }
    Ok(())
}

fn split_response(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = None;
    let mut chars = content.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = in_quote {
            if c == '\\'
                && let Some(&next) = chars.peek()
            {
                cur.push(next);
                chars.next();
            } else if c == q {
                in_quote = None;
            } else {
                cur.push(c);
            }
        } else if c == '\'' || c == '"' {
            in_quote = Some(c);
        } else if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else if c == '\\'
            && let Some(&next) = chars.peek()
        {
            cur.push(next);
            chars.next();
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn parse_linker_args(raw: &[OsString]) -> io::Result<ParsedArgs> {
    let mut flat = Vec::new();
    expand_args(raw, &mut flat)?;

    let mut inputs = Vec::new();
    let mut lib_dirs = Vec::new();
    let mut libs = Vec::new();
    let mut entry = b"_start".to_vec();
    let mut stack_size = 1024 * 1024;
    let mut whole_archive = false;

    let mut i = 0;
    while i < flat.len() {
        let a = &flat[i];
        if a == "-flavor" || a == "-m" || a == "-o" || a == "-plugin" || a == "-soname" {
            i += 2;
            continue;
        }
        if a == "-L" {
            if i + 1 < flat.len() {
                lib_dirs.push(PathBuf::from(&flat[i + 1]));
            }
            i += 2;
            continue;
        }
        if let Some(dir) = a.strip_prefix("-L") {
            lib_dirs.push(PathBuf::from(dir));
            i += 1;
            continue;
        }
        if a == "-l" {
            if i + 1 < flat.len() {
                libs.push((flat[i + 1].clone(), whole_archive));
            }
            i += 2;
            continue;
        }
        if let Some(lib) = a.strip_prefix("-l") {
            libs.push((lib.to_owned(), whole_archive));
            i += 1;
            continue;
        }
        if a == "-e" || a == "--entry" {
            if i + 1 < flat.len() {
                entry = flat[i + 1].as_bytes().to_vec();
            }
            i += 2;
            continue;
        }
        if let Some(e) = a.strip_prefix("--entry=") {
            entry = e.as_bytes().to_vec();
            i += 1;
            continue;
        }
        if a == "-z" {
            if i + 1 < flat.len()
                && let Some(sz) = flat[i + 1].strip_prefix("stack-size=")
                && let Ok(n) = sz.parse::<u64>()
            {
                stack_size = n;
            }
            i += 2;
            continue;
        }
        if let Some(z) = a.strip_prefix("-z") {
            if let Some(sz) = z.strip_prefix("stack-size=")
                && let Ok(n) = sz.parse::<u64>()
            {
                stack_size = n;
            }
            i += 1;
            continue;
        }
        if a == "--whole-archive" {
            whole_archive = true;
            i += 1;
            continue;
        }
        if a == "--no-whole-archive" {
            whole_archive = false;
            i += 1;
            continue;
        }
        if a == "--version-script" || a == "--dynamic-list" || a == "-T" {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        inputs.push((PathBuf::from(a), whole_archive));
        i += 1;
    }

    Ok(ParsedArgs { inputs, lib_dirs, libs, entry, stack_size })
}

fn find_library(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let clean = name.strip_prefix("static=").or_else(|| name.strip_prefix("dylib=")).unwrap_or(name);
    let candidates = if let Some(exact) = clean.strip_prefix(':') {
        vec![exact.to_owned()]
    } else {
        vec![format!("lib{clean}.a"), format!("lib{clean}.rlib")]
    };
    for dir in dirs {
        for cand in &candidates {
            let p = dir.join(cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn is_builtin_sym(name: &[u8]) -> Option<SymTarget> {
    match name {
        b"__ehdr_start" => Some(SymTarget::EhdrStart),
        b"_DYNAMIC" => Some(SymTarget::Dynamic),
        b"__bss_start" | b"_edata" => Some(SymTarget::BssStart),
        b"_end" | b"end" => Some(SymTarget::End),
        _ => None,
    }
}

fn register_object(
    obj_idx: usize,
    obj: &InputObject,
    globals: &mut HashMap<Vec<u8>, GlobalDef>,
    commons: &mut Vec<CommonSym>,
    undef_strong: &mut HashSet<Vec<u8>>,
) -> io::Result<()> {
    for sym in &obj.symbols {
        if sym.bind == STB_LOCAL || sym.name.is_empty() {
            continue;
        }
        let weak = sym.bind == STB_WEAK;
        if sym.shndx == SHN_UNDEF {
            if !weak && !globals.contains_key(&sym.name) && is_builtin_sym(&sym.name).is_none() {
                undef_strong.insert(sym.name.clone());
            }
            continue;
        }
        let target = if sym.shndx == SHN_ABS {
            SymTarget::Absolute(sym.value)
        } else if sym.shndx == SHN_COMMON || sym.st_type == STT_COMMON {
            let idx = commons.len();
            commons.push(CommonSym { size: sym.size, align: sym.value.max(1) });
            SymTarget::Common { idx }
        } else if let Some(sec_idx) = sym.section {
            if obj.sections.get(sec_idx).and_then(|s| s.as_ref()).is_none() {
                continue;
            }
            let is_tls = sym.st_type == STT_TLS
                || obj.sections[sec_idx]
                    .as_ref()
                    .is_some_and(|s| s.flags & u64::from(SHF_TLS) != 0);
            if is_tls {
                SymTarget::Tls { obj: obj_idx, sec: sec_idx, offset: sym.value }
            } else {
                SymTarget::Section { obj: obj_idx, sec: sec_idx, offset: sym.value }
            }
        } else {
            continue;
        };

        undef_strong.remove(&sym.name);
        match globals.get(&sym.name) {
            None => {
                globals.insert(sym.name.clone(), GlobalDef { target, weak });
            }
            Some(prev) if prev.weak && !weak => {
                globals.insert(sym.name.clone(), GlobalDef { target, weak: false });
            }
            Some(_) if weak => {}
            Some(prev) => {
                if matches!(prev.target, SymTarget::Common { .. }) {
                    globals.insert(sym.name.clone(), GlobalDef { target, weak });
                }
            }
        }
    }

    // Any relocation from an allocatable section to a global symbol also marks it needed.
    for sec in obj.sections.iter().flatten() {
        for rel in &sec.relocs {
            if let Some(sym) = obj.symbols.get(rel.sym_idx)
                && sym.bind != STB_LOCAL
                && sym.shndx == SHN_UNDEF
                && sym.bind != STB_WEAK
                && !sym.name.is_empty()
                && !globals.contains_key(&sym.name)
                && is_builtin_sym(&sym.name).is_none()
            {
                undef_strong.insert(sym.name.clone());
            }
        }
    }
    Ok(())
}

fn member_defines_any(bytes: &[u8], needed: &HashSet<Vec<u8>>) -> bool {
    let Ok(elf) = ElfFile64::<LittleEndian>::parse(bytes) else { return false };
    let endian = LittleEndian;
    let sec_table = elf.elf_section_table();
    let Ok(sym_table) = sec_table.symbols(endian, bytes, elf::SHT_SYMTAB) else { return false };
    for sym in sym_table.iter() {
        if sym.st_bind() == STB_LOCAL || sym.st_shndx(endian) == SHN_UNDEF {
            continue;
        }
        if let Ok(name) = sym.name(endian, sym_table.strings())
            && needed.contains(name)
        {
            return true;
        }
    }
    false
}

/// Checks whether executable code bytes contain any PKU-privileged instruction sequence
/// (`WRPKRU`, `XRSTOR`, `XRSTORS`) refused by `sex_pdx::program_code::refused`.
pub fn has_refused_key_bytes(code: &[u8]) -> bool {
    for i in 0..code.len().saturating_sub(2) {
        if code[i] != 0x0F {
            continue;
        }
        let (b1, b2) = (code[i + 1], code[i + 2]);
        let (reg, memory) = ((b2 >> 3) & 7, (b2 >> 6) != 3);
        if (b1 == 0x01 && b2 == 0xEF)
            || (b1 == 0xAE && reg == 5 && memory)
            || (b1 == 0xC7 && reg == 3 && memory)
        {
            return true;
        }
    }
    false
}

fn shuffle_slice<T>(items: &mut [T], mut seed: u64) {
    if seed == 0 || items.len() < 2 {
        return;
    }
    for i in (1..items.len()).rev() {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let j = (seed >> 32) as usize % (i + 1);
        items.swap(i, j);
    }
}

pub fn link_elf64(args: &[OsString], out_filename: &Path) -> io::Result<()> {
    let parsed = parse_linker_args(args)?;
    let mut all_inputs = parsed.inputs.clone();
    for (lib, whole) in &parsed.libs {
        if let Some(p) = find_library(lib, &parsed.lib_dirs) {
            all_inputs.push((p, *whole));
        }
    }

    let mut objects: Vec<InputObject> = Vec::new();
    let mut archive_members: Vec<(String, Vec<u8>)> = Vec::new();
    let mut globals: HashMap<Vec<u8>, GlobalDef> = HashMap::new();
    let mut commons: Vec<CommonSym> = Vec::new();
    let mut undef_strong: HashSet<Vec<u8>> = HashSet::new();
    undef_strong.insert(parsed.entry.clone());

    for (path, whole) in &all_inputs {
        let data = fs::read(path)
            .map_err(|e| err(format!("failed to read {}: {e}", path.display())))?;
        if data.starts_with(b"\x7fELF") {
            let idx = objects.len();
            let obj = parse_object(path.display().to_string(), &data)?;
            register_object(idx, &obj, &mut globals, &mut commons, &mut undef_strong)?;
            objects.push(obj);
        } else if data.starts_with(b"!<arch>\n") {
            let archive = ArchiveFile::parse(data.as_slice())
                .map_err(|e| err(format!("invalid archive {}: {e}", path.display())))?;
            for member_res in archive.members() {
                let member = member_res
                    .map_err(|e| err(format!("archive member in {}: {e}", path.display())))?;
                let mname = String::from_utf8_lossy(member.name()).into_owned();
                if mname.ends_with(".rmeta") || mname == "/" || mname == "//" {
                    continue;
                }
                let mdata = member
                    .data(data.as_slice())
                    .map_err(|e| err(format!("archive data in {}: {e}", path.display())))?;
                if !mdata.starts_with(b"\x7fELF") {
                    continue;
                }
                let label = format!("{}({mname})", path.display());
                if *whole {
                    let idx = objects.len();
                    let obj = parse_object(label, mdata)?;
                    register_object(idx, &obj, &mut globals, &mut commons, &mut undef_strong)?;
                    objects.push(obj);
                } else {
                    archive_members.push((label, mdata.to_vec()));
                }
            }
        }
    }

    // Demand-load archive members until no more undefined strong symbols can be satisfied.
    let mut used_member = vec![false; archive_members.len()];
    loop {
        if undef_strong.is_empty() {
            break;
        }
        let mut progressed = false;
        for (i, (label, mdata)) in archive_members.iter().enumerate() {
            if used_member[i] {
                continue;
            }
            if member_defines_any(mdata, &undef_strong) {
                used_member[i] = true;
                let idx = objects.len();
                let obj = parse_object(label.clone(), mdata)?;
                register_object(idx, &obj, &mut globals, &mut commons, &mut undef_strong)?;
                objects.push(obj);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    let Some(&entry_def) = globals.get(&parsed.entry) else {
        return Err(err(format!(
            "entry symbol `{}` is undefined",
            String::from_utf8_lossy(&parsed.entry)
        )));
    };

    // Section GC starting from entry and init/fini arrays.
    let mut live_secs: HashSet<(usize, usize)> = HashSet::new();
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
    if let SymTarget::Section { obj, sec, .. } = entry_def.target {
        if live_secs.insert((obj, sec)) {
            queue.push_back((obj, sec));
        }
    }
    for (obj_idx, obj) in objects.iter().enumerate() {
        for (sec_idx, sec_opt) in obj.sections.iter().enumerate() {
            let Some(sec) = sec_opt else { continue };
            if matches!(sec.sh_type, SHT_INIT_ARRAY | SHT_FINI_ARRAY | SHT_PREINIT_ARRAY) {
                if live_secs.insert((obj_idx, sec_idx)) {
                    queue.push_back((obj_idx, sec_idx));
                }
            }
        }
    }

    let resolve_sym = |obj_idx: usize, sym_idx: usize| -> io::Result<SymTarget> {
        let sym = objects[obj_idx]
            .symbols
            .get(sym_idx)
            .ok_or_else(|| err("relocation symbol index out of range"))?;
        if sym.bind == STB_LOCAL {
            if sym.shndx == SHN_ABS {
                return Ok(SymTarget::Absolute(sym.value));
            }
            let sec_idx = sym
                .section
                .ok_or_else(|| err(format!("unresolvable local symbol in {}", objects[obj_idx].name)))?;
            let sec = objects[obj_idx].sections[sec_idx]
                .as_ref()
                .ok_or_else(|| err("relocation against non-alloc local section"))?;
            let offset = if sym.st_type == STT_SECTION { 0 } else { sym.value };
            if sym.st_type == STT_TLS || sec.flags & u64::from(SHF_TLS) != 0 {
                return Ok(SymTarget::Tls { obj: obj_idx, sec: sec_idx, offset });
            }
            return Ok(SymTarget::Section { obj: obj_idx, sec: sec_idx, offset });
        }
        if let Some(def) = globals.get(&sym.name) {
            return Ok(def.target);
        }
        if let Some(b) = is_builtin_sym(&sym.name) {
            return Ok(b);
        }
        if sym.bind == STB_WEAK {
            return Ok(SymTarget::UndefinedWeak);
        }
        Err(err(format!(
            "undefined symbol `{}` referenced by {}",
            String::from_utf8_lossy(&sym.name),
            objects[obj_idx].name
        )))
    };

    while let Some((obj_idx, sec_idx)) = queue.pop_front() {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        for rel in &sec.relocs {
            let target = resolve_sym(obj_idx, rel.sym_idx)?;
            if let SymTarget::Section { obj: tobj, sec: tsec, .. }
            | SymTarget::Tls { obj: tobj, sec: tsec, .. } = target
                && live_secs.insert((tobj, tsec))
            {
                queue.push_back((tobj, tsec));
            }
        }
    }

    let mut ro_list = Vec::new();
    let mut rx_list = Vec::new();
    let mut rw_list = Vec::new();
    let mut bss_list = Vec::new();
    let mut tdata_list = Vec::new();
    let mut tbss_list = Vec::new();

    for &(obj_idx, sec_idx) in &live_secs {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        if sec.flags & u64::from(SHF_TLS) != 0 {
            if sec.sh_type == SHT_NOBITS {
                tbss_list.push((obj_idx, sec_idx));
            } else {
                tdata_list.push((obj_idx, sec_idx));
            }
        } else if sec.flags & u64::from(SHF_EXECINSTR) != 0 {
            rx_list.push((obj_idx, sec_idx));
        } else if sec.flags & u64::from(SHF_WRITE) != 0 {
            if sec.sh_type == SHT_NOBITS {
                bss_list.push((obj_idx, sec_idx));
            } else {
                rw_list.push((obj_idx, sec_idx));
            }
        } else {
            ro_list.push((obj_idx, sec_idx));
        }
    }
    ro_list.sort_unstable();
    rx_list.sort_unstable();
    rw_list.sort_unstable();
    bss_list.sort_unstable();
    tdata_list.sort_unstable();
    tbss_list.sort_unstable();

    // Try up to 65 section orderings so no executable page ever contains WRPKRU/XRSTOR bytes.
    for seed in 0..=64u64 {
        let mut ro_order = ro_list.clone();
        let mut rx_order = rx_list.clone();
        shuffle_slice(&mut ro_order, seed);
        shuffle_slice(&mut rx_order, seed.wrapping_add(0x9e3779b97f4a7c15));

        let elf_bytes = build_elf_image(
            &objects,
            &commons,
            &resolve_sym,
            entry_def.target,
            parsed.stack_size,
            &ro_order,
            &rx_order,
            &rw_list,
            &bss_list,
            &tdata_list,
            &tbss_list,
        )?;
        let (rx_off, rx_len) = elf_bytes;
        if !has_refused_key_bytes(&rx_off.0[rx_off.1..rx_off.1 + rx_len]) {
            fs::write(out_filename, &rx_off.0)?;
            return Ok(());
        }
    }

    Err(err("linked binary contained refused PKU key bytes across all 65 section layouts"))
}

#[allow(clippy::too_many_arguments)]
fn build_elf_image<F>(
    objects: &[InputObject],
    commons: &[CommonSym],
    resolve_sym: &F,
    entry_target: SymTarget,
    stack_size: u64,
    ro_order: &[(usize, usize)],
    rx_order: &[(usize, usize)],
    rw_order: &[(usize, usize)],
    bss_order: &[(usize, usize)],
    tdata_order: &[(usize, usize)],
    tbss_order: &[(usize, usize)],
) -> io::Result<((Vec<u8>, usize), usize)>
where
    F: Fn(usize, usize) -> io::Result<SymTarget>,
{
    let has_tls = !tdata_order.is_empty() || !tbss_order.is_empty();

    // Pre-scan GOT entries and R_X86_64_RELATIVE count across all live sections.
    let mut got_index: HashMap<(SymTarget, bool), usize> = HashMap::new();
    let mut got_entries: Vec<(SymTarget, bool)> = Vec::new();
    let mut direct_relatives = 0usize;

    for &(obj_idx, sec_idx) in ro_order.iter().chain(rx_order).chain(rw_order).chain(tdata_order) {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        for rel in &sec.relocs {
            let target = resolve_sym(obj_idx, rel.sym_idx)?;
            match rel.r_type {
                R_X86_64_64 => {
                    if !matches!(target, SymTarget::Absolute(_) | SymTarget::UndefinedWeak) {
                        direct_relatives += 1;
                    }
                }
                R_X86_64_GOTPCREL | R_X86_64_GOTPCRELX | R_X86_64_REX_GOTPCRELX => {
                    got_index.entry((target, false)).or_insert_with(|| {
                        let i = got_entries.len();
                        got_entries.push((target, false));
                        i
                    });
                }
                R_X86_64_GOTTPOFF => {
                    got_index.entry((target, true)).or_insert_with(|| {
                        let i = got_entries.len();
                        got_entries.push((target, true));
                        i
                    });
                }
                _ => {}
            }
        }
    }

    let got_relatives = got_entries
        .iter()
        .filter(|&&(t, is_tpoff)| {
            !is_tpoff && !matches!(t, SymTarget::Absolute(_) | SymTarget::UndefinedWeak)
        })
        .count();
    let total_relatives = direct_relatives + got_relatives;
    let has_rw = !rw_order.is_empty()
        || !bss_order.is_empty()
        || !commons.is_empty()
        || !got_entries.is_empty();

    // Program headers:
    // 0: PT_LOAD (RO)
    // 1: PT_LOAD (RX)
    // [2]: PT_LOAD (RW, if has_rw)
    // + PT_DYNAMIC
    // [+ PT_TLS]
    // + PT_GNU_STACK
    let phnum = 2 + usize::from(has_rw) + 1 + usize::from(has_tls) + 1;
    let headers_end = EHDR_SIZE + (phnum as u64) * PHDR_SIZE;

    let mut sec_vaddr: HashMap<(usize, usize), u64> = HashMap::new();
    let mut tls_offset: HashMap<(usize, usize), u64> = HashMap::new();

    // Layout Segment 0 (RO) starting at vaddr 0 / file offset 0.
    let mut cursor = headers_end;
    for &(obj_idx, sec_idx) in ro_order {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        cursor = align_up(cursor, sec.align);
        sec_vaddr.insert((obj_idx, sec_idx), cursor);
        cursor += sec.size;
    }

    // TLS template image in RO (never written in place; copied per thread by sex_app::tls).
    let mut tls_align = 1u64;
    for &(obj_idx, sec_idx) in tdata_order.iter().chain(tbss_order) {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        tls_align = tls_align.max(sec.align);
    }
    cursor = align_up(cursor, tls_align);
    let tls_image_vaddr = cursor;
    let mut tls_cur = 0u64;
    for &(obj_idx, sec_idx) in tdata_order {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        tls_cur = align_up(tls_cur, sec.align);
        tls_offset.insert((obj_idx, sec_idx), tls_cur);
        sec_vaddr.insert((obj_idx, sec_idx), tls_image_vaddr + tls_cur);
        tls_cur += sec.size;
    }
    let tls_filesz = tls_cur;
    for &(obj_idx, sec_idx) in tbss_order {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        tls_cur = align_up(tls_cur, sec.align);
        tls_offset.insert((obj_idx, sec_idx), tls_cur);
        tls_cur += sec.size;
    }
    let tls_memsz = tls_cur;
    cursor += tls_filesz;

    cursor = align_up(cursor, 8);
    let rela_vaddr = cursor;
    let rela_bytes_len = (total_relatives as u64) * RELA_SIZE;
    cursor += rela_bytes_len;

    cursor = align_up(cursor, 8);
    let dynamic_vaddr = cursor;
    let dynamic_entries = if total_relatives > 0 { 4u64 } else { 1u64 };
    let dynamic_bytes_len = dynamic_entries * DYN_SIZE;
    cursor += dynamic_bytes_len;

    let ro_filesz = cursor;
    let ro_end_page = align_up(ro_filesz.max(1), PAGE);

    // Layout Segment 1 (RX), page-aligned both in file and memory.
    let rx_file_off = ro_end_page;
    let rx_vaddr_start = ro_end_page;
    let mut rx_cursor = rx_vaddr_start;
    for &(obj_idx, sec_idx) in rx_order {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        rx_cursor = align_up(rx_cursor, sec.align);
        sec_vaddr.insert((obj_idx, sec_idx), rx_cursor);
        rx_cursor += sec.size;
    }
    if rx_cursor == rx_vaddr_start {
        // Ensure non-empty executable segment if entry points to start.
        rx_cursor += 1;
    }
    let rx_size = rx_cursor - rx_vaddr_start;
    let rx_end_page = align_up(rx_cursor, PAGE);

    // Layout Segment 2 (RW + GOT + BSS).
    let rw_file_off = rx_file_off + align_up(rx_size, PAGE);
    let rw_vaddr_start = rx_end_page;
    let mut rw_cursor = rw_vaddr_start;
    for &(obj_idx, sec_idx) in rw_order {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        rw_cursor = align_up(rw_cursor, sec.align);
        sec_vaddr.insert((obj_idx, sec_idx), rw_cursor);
        rw_cursor += sec.size;
    }
    rw_cursor = align_up(rw_cursor, 8);
    let got_vaddr = rw_cursor;
    rw_cursor += (got_entries.len() as u64) * 8;
    let rw_filesz = rw_cursor - rw_vaddr_start;

    let bss_start_vaddr = rw_cursor;
    for &(obj_idx, sec_idx) in bss_order {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        rw_cursor = align_up(rw_cursor, sec.align);
        sec_vaddr.insert((obj_idx, sec_idx), rw_cursor);
        rw_cursor += sec.size;
    }
    let mut common_vaddr = vec![0u64; commons.len()];
    for (idx, c) in commons.iter().enumerate() {
        rw_cursor = align_up(rw_cursor, c.align);
        common_vaddr[idx] = rw_cursor;
        rw_cursor += c.size;
    }
    let bss_end_vaddr = rw_cursor;
    let rw_memsz = rw_cursor - rw_vaddr_start;

    let total_file_size = if has_rw { rw_file_off + rw_filesz } else { rx_file_off + rx_size };
    let mut out = vec![0u8; total_file_size as usize];

    let vaddr_to_file_off = |va: u64| -> usize {
        if va < ro_end_page {
            va as usize
        } else if va >= rx_vaddr_start && va < rx_end_page {
            (rx_file_off + (va - rx_vaddr_start)) as usize
        } else {
            (rw_file_off + (va - rw_vaddr_start)) as usize
        }
    };

    // Copy section bytes into output buffer.
    for &(obj_idx, sec_idx) in ro_order.iter().chain(rx_order).chain(rw_order).chain(tdata_order) {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        if sec.data.is_empty() {
            continue;
        }
        let va = sec_vaddr[&(obj_idx, sec_idx)];
        let off = vaddr_to_file_off(va);
        out[off..off + sec.data.len()].copy_from_slice(&sec.data);
    }

    let tls_below = align_up(tls_memsz, tls_align);
    let eval_target = |t: SymTarget| -> (u64, bool) {
        match t {
            SymTarget::Section { obj, sec, offset } => (sec_vaddr[&(obj, sec)] + offset, true),
            SymTarget::Tls { obj, sec, offset } => (tls_offset[&(obj, sec)] + offset, false),
            SymTarget::Common { idx } => (common_vaddr[idx], true),
            SymTarget::Absolute(v) => (v, false),
            SymTarget::EhdrStart => (0, true),
            SymTarget::Dynamic => (dynamic_vaddr, true),
            SymTarget::BssStart => (bss_start_vaddr, true),
            SymTarget::End => (bss_end_vaddr, true),
            SymTarget::UndefinedWeak => (0, false),
        }
    };

    let mut rela_list: Vec<(u64, u64)> = Vec::with_capacity(total_relatives);

    // Populate GOT slots.
    for (idx, &(target, is_tpoff)) in got_entries.iter().enumerate() {
        let slot_va = got_vaddr + (idx as u64) * 8;
        let slot_off = vaddr_to_file_off(slot_va);
        if is_tpoff {
            let (toff, _) = eval_target(target);
            let tpoff = (toff as i64 - tls_below as i64) as u64;
            out[slot_off..slot_off + 8].copy_from_slice(&tpoff.to_le_bytes());
        } else {
            let (val, relocatable) = eval_target(target);
            out[slot_off..slot_off + 8].copy_from_slice(&val.to_le_bytes());
            if relocatable {
                rela_list.push((slot_va, val));
            }
        }
    }

    // Apply section relocations.
    for &(obj_idx, sec_idx) in ro_order.iter().chain(rx_order).chain(rw_order).chain(tdata_order) {
        let sec = objects[obj_idx].sections[sec_idx].as_ref().unwrap();
        let sec_va = sec_vaddr[&(obj_idx, sec_idx)];
        let mut skip_next_plt = false;
        for (ri, rel) in sec.relocs.iter().enumerate() {
            if skip_next_plt {
                skip_next_plt = false;
                continue;
            }
            let p = sec_va + rel.offset;
            let p_off = vaddr_to_file_off(p);
            let target = resolve_sym(obj_idx, rel.sym_idx)?;
            let (s_val, relocatable) = eval_target(target);

            match rel.r_type {
                R_X86_64_64 => {
                    let v = (s_val as i64).wrapping_add(rel.addend) as u64;
                    out[p_off..p_off + 8].copy_from_slice(&v.to_le_bytes());
                    if relocatable {
                        rela_list.push((p, v));
                    }
                }
                R_X86_64_PC32 | R_X86_64_PLT32 => {
                    let disp = (s_val as i64).wrapping_add(rel.addend).wrapping_sub(p as i64);
                    let d32 = i32::try_from(disp)
                        .map_err(|_| err("PC32/PLT32 relocation overflow"))?;
                    out[p_off..p_off + 4].copy_from_slice(&d32.to_le_bytes());
                }
                R_X86_64_PC64 => {
                    let disp = (s_val as i64).wrapping_add(rel.addend).wrapping_sub(p as i64);
                    out[p_off..p_off + 8].copy_from_slice(&(disp as u64).to_le_bytes());
                }
                R_X86_64_32 => {
                    let v = (s_val as i64).wrapping_add(rel.addend);
                    let v32 = u32::try_from(v).map_err(|_| err("R_X86_64_32 overflow"))?;
                    out[p_off..p_off + 4].copy_from_slice(&v32.to_le_bytes());
                }
                R_X86_64_32S => {
                    let v = (s_val as i64).wrapping_add(rel.addend);
                    let v32 = i32::try_from(v).map_err(|_| err("R_X86_64_32S overflow"))?;
                    out[p_off..p_off + 4].copy_from_slice(&v32.to_le_bytes());
                }
                R_X86_64_GOTPCREL | R_X86_64_GOTPCRELX | R_X86_64_REX_GOTPCRELX => {
                    let slot = got_index[&(target, false)];
                    let slot_va = got_vaddr + (slot as u64) * 8;
                    let disp = (slot_va as i64).wrapping_add(rel.addend).wrapping_sub(p as i64);
                    let d32 = i32::try_from(disp).map_err(|_| err("GOTPCREL overflow"))?;
                    out[p_off..p_off + 4].copy_from_slice(&d32.to_le_bytes());
                }
                R_X86_64_TPOFF32 => {
                    let tpoff = (s_val as i64)
                        .wrapping_sub(tls_below as i64)
                        .wrapping_add(rel.addend);
                    let t32 = i32::try_from(tpoff).map_err(|_| err("TPOFF32 overflow"))?;
                    out[p_off..p_off + 4].copy_from_slice(&t32.to_le_bytes());
                }
                R_X86_64_GOTTPOFF => {
                    let slot = got_index[&(target, true)];
                    let slot_va = got_vaddr + (slot as u64) * 8;
                    let disp = (slot_va as i64).wrapping_add(rel.addend).wrapping_sub(p as i64);
                    let d32 = i32::try_from(disp).map_err(|_| err("GOTTPOFF overflow"))?;
                    out[p_off..p_off + 4].copy_from_slice(&d32.to_le_bytes());
                }
                R_X86_64_TLSGD => {
                    // Standard 16-byte x86-64 GD -> LE relaxation:
                    // `66 48 8d 3d <TLSGD> 66 66 48 e8 <__tls_get_addr>` ->
                    // `64 48 8b 04 25 00 00 00 00 48 8d 80 <tpoff32>`
                    if p_off >= 4 && p_off + 12 <= out.len() {
                        let tpoff = (s_val as i64).wrapping_sub(tls_below as i64);
                        let t32 = i32::try_from(tpoff).map_err(|_| err("TLSGD->LE overflow"))?;
                        let seq_start = p_off - 4;
                        out[seq_start..seq_start + 12].copy_from_slice(&[
                            0x64, 0x48, 0x8b, 0x04, 0x25, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x80,
                        ]);
                        out[seq_start + 12..seq_start + 16].copy_from_slice(&t32.to_le_bytes());
                        if sec.relocs.get(ri + 1).is_some_and(|n| n.offset == rel.offset + 8) {
                            skip_next_plt = true;
                        }
                    } else {
                        return Err(err("unexpected TLSGD instruction sequence"));
                    }
                }
                other => {
                    return Err(err(format!("unsupported x86_64 relocation type {other}")));
                }
            }
        }
    }

    assert_eq!(rela_list.len(), total_relatives);

    // Emit .rela.dyn.
    let mut rela_off = vaddr_to_file_off(rela_vaddr);
    for (r_offset, r_addend) in rela_list {
        out[rela_off..rela_off + 8].copy_from_slice(&r_offset.to_le_bytes());
        out[rela_off + 8..rela_off + 16]
            .copy_from_slice(&u64::from(R_X86_64_RELATIVE).to_le_bytes());
        out[rela_off + 16..rela_off + 24].copy_from_slice(&r_addend.to_le_bytes());
        rela_off += 24;
    }

    // Emit .dynamic.
    let mut dyn_off = vaddr_to_file_off(dynamic_vaddr);
    let mut push_dyn = |tag: u64, val: u64| {
        out[dyn_off..dyn_off + 8].copy_from_slice(&tag.to_le_bytes());
        out[dyn_off + 8..dyn_off + 16].copy_from_slice(&val.to_le_bytes());
        dyn_off += 16;
    };
    if total_relatives > 0 {
        push_dyn(DT_RELA as u64, rela_vaddr);
        push_dyn(DT_RELASZ as u64, rela_bytes_len);
        push_dyn(DT_RELAENT as u64, RELA_SIZE);
    }
    push_dyn(DT_NULL as u64, 0);

    // Emit ELF64 header and program headers.
    let (entry_va, _) = eval_target(entry_target);
    out[0..4].copy_from_slice(b"\x7fELF");
    out[4] = 2; // ELFCLASS64
    out[5] = 1; // ELFDATA2LSB
    out[6] = 1; // EV_CURRENT
    out[16..18].copy_from_slice(&ET_DYN.to_le_bytes());
    out[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
    out[20..24].copy_from_slice(&1u32.to_le_bytes());
    out[24..32].copy_from_slice(&entry_va.to_le_bytes());
    out[32..40].copy_from_slice(&EHDR_SIZE.to_le_bytes()); // e_phoff
    out[52..54].copy_from_slice(&(EHDR_SIZE as u16).to_le_bytes());
    out[54..56].copy_from_slice(&(PHDR_SIZE as u16).to_le_bytes());
    out[56..58].copy_from_slice(&(phnum as u16).to_le_bytes());

    let mut ph_off = EHDR_SIZE as usize;
    let mut push_phdr =
        |p_type: u32, p_flags: u32, p_offset: u64, p_vaddr: u64, p_filesz: u64, p_memsz: u64, p_align: u64| {
            out[ph_off..ph_off + 4].copy_from_slice(&p_type.to_le_bytes());
            out[ph_off + 4..ph_off + 8].copy_from_slice(&p_flags.to_le_bytes());
            out[ph_off + 8..ph_off + 16].copy_from_slice(&p_offset.to_le_bytes());
            out[ph_off + 16..ph_off + 24].copy_from_slice(&p_vaddr.to_le_bytes());
            out[ph_off + 24..ph_off + 32].copy_from_slice(&p_vaddr.to_le_bytes());
            out[ph_off + 32..ph_off + 40].copy_from_slice(&p_filesz.to_le_bytes());
            out[ph_off + 40..ph_off + 48].copy_from_slice(&p_memsz.to_le_bytes());
            out[ph_off + 48..ph_off + 56].copy_from_slice(&p_align.to_le_bytes());
            ph_off += PHDR_SIZE as usize;
        };

    push_phdr(PT_LOAD, PF_R, 0, 0, ro_filesz, ro_filesz, PAGE);
    push_phdr(PT_LOAD, PF_R | PF_X, rx_file_off, rx_vaddr_start, rx_size, rx_size, PAGE);
    if has_rw {
        push_phdr(PT_LOAD, PF_R | PF_W, rw_file_off, rw_vaddr_start, rw_filesz, rw_memsz, PAGE);
    }
    push_phdr(
        PT_DYNAMIC,
        PF_R,
        dynamic_vaddr,
        dynamic_vaddr,
        dynamic_bytes_len,
        dynamic_bytes_len,
        8,
    );
    if has_tls {
        push_phdr(PT_TLS, PF_R, tls_image_vaddr, tls_image_vaddr, tls_filesz, tls_memsz, tls_align);
    }
    push_phdr(PT_GNU_STACK, PF_R | PF_W, 0, 0, 0, stack_size, 16);

    Ok(((out, rx_file_off as usize), rx_size as usize))
}
