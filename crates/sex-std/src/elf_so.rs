// SPDX-License-Identifier: GPL-3.0-only
//! Reading an ELF shared object for [`crate::dl`]: where its segments go, its dynamic
//! table, its symbols and its relocations. Nothing here touches memory it was not
//! handed, so it runs in host tests as it runs in a program.
//!
//! What is admitted: x86_64 `ET_DYN` objects with `PT_LOAD`, `PT_DYNAMIC` and `PT_TLS`,
//! `RELA` and `RELR` relocations, `DT_HASH` or `DT_GNU_HASH`. What is refused, by name:
//! a segment both writable and executable, text relocations, `REL` tables, static TLS
//! (`R_X86_64_TPOFF64`, `DF_STATIC_TLS`), `IRELATIVE`, copy relocations, a program
//! interpreter, `DT_PREINIT_ARRAY`.
use core::ops::Range;

pub const PAGE: usize = 4096;
/// The largest image admitted: more than any compiler plugin, far less than an address
/// space.
pub const MAX_IMAGE: usize = 1 << 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not an object this loader reads, or one whose tables point outside it.
    Format(&'static str),
    /// A well-formed object that asks for what is refused here.
    Unsupported(&'static str),
}
impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self { Error::Format(what) => write!(f, "not a loadable shared object: {what}"), Error::Unsupported(what) => write!(f, "shared object needs {what}, which SexOS refuses") }
    }
}

#[derive(Debug, Clone)]
pub struct Load { pub file: Range<usize>, pub at: usize, pub len: usize, pub write: bool, pub exec: bool }
/// The thread-local template: `file_len` bytes at `at` in the image, then zeroes to `len`.
#[derive(Debug, Clone, Copy)]
pub struct Tls { pub at: usize, pub file_len: usize, pub len: usize, pub align: usize }
#[derive(Debug, Clone)]
pub struct Layout { pub loads: Vec<Load>, pub size: usize, pub dynamic: Range<usize>, pub tls: Option<Tls> }

fn u16_at(b: &[u8], at: usize) -> Option<u16> { Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?)) }
fn u32_at(b: &[u8], at: usize) -> Option<u32> { Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?)) }
fn u64_at(b: &[u8], at: usize) -> Option<u64> { Some(u64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?)) }
fn size_at(b: &[u8], at: usize) -> Option<usize> { usize::try_from(u64_at(b, at)?).ok() }

impl Layout {
    /// Reads the file's headers.
    pub fn read(file: &[u8]) -> Result<Layout, Error> {
        let bad = Error::Format;
        if file.get(..4) != Some(b"\x7fELF") { return Err(bad("no ELF magic")); }
        if file.get(4..6) != Some(&[2, 1]) { return Err(bad("not 64-bit little-endian")); }
        if u16_at(file, 16) != Some(3) { return Err(bad("not a shared object (ET_DYN)")); }
        if u16_at(file, 18) != Some(62) { return Err(bad("not x86_64")); }
        let (phoff, phentsize, phnum) = (size_at(file, 32).ok_or(bad("header"))?, u16_at(file, 54).ok_or(bad("header"))? as usize, u16_at(file, 56).ok_or(bad("header"))? as usize);
        if phentsize != 56 || phnum == 0 || phnum > 96 { return Err(bad("program headers")); }
        let (mut loads, mut dynamic, mut tls, mut size) = (Vec::new(), None, None, 0usize);
        for i in 0..phnum {
            let p = phoff.checked_add(i * 56).ok_or(bad("program headers"))?;
            let get = |at: usize| size_at(file, p + at).ok_or(bad("program headers"));
            let (kind, flags) = (u32_at(file, p).ok_or(bad("program headers"))?, u32_at(file, p + 4).ok_or(bad("program headers"))?);
            let (offset, vaddr, filesz, memsz, align) = (get(8)?, get(16)?, get(32)?, get(40)?, get(48)?);
            let end = vaddr.checked_add(memsz).filter(|e| *e <= MAX_IMAGE).ok_or(bad("a segment past the image limit"))?;
            match kind {
                1 => {
                    let file_end = offset.checked_add(filesz).filter(|e| *e <= file.len()).ok_or(bad("a segment past the file"))?;
                    if filesz > memsz { return Err(bad("a segment larger in the file than in memory")); }
                    let (write, exec) = (flags & 2 != 0, flags & 1 != 0);
                    if write && exec { return Err(Error::Unsupported("a segment both writable and executable")); }
                    loads.push(Load { file: offset..file_end, at: vaddr, len: memsz, write, exec });
                    size = size.max(end);
                }
                2 => dynamic = Some(vaddr..end),
                3 => return Err(Error::Unsupported("a program interpreter")),
                7 => {
                    if filesz > memsz || !align.max(1).is_power_of_two() || align > PAGE { return Err(bad("thread-local segment")); }
                    tls = Some(Tls { at: vaddr, file_len: filesz, len: memsz, align: align.max(1) });
                }
                _ => {}
            }
        }
        if loads.is_empty() { return Err(bad("nothing to load")); }
        let size = size.next_multiple_of(PAGE);
        let pages = |l: &Load| l.at / PAGE..(l.at + l.len).div_ceil(PAGE);
        // Code is sealed by the page: no page may hold code and anything written later.
        for (i, a) in loads.iter().enumerate() {
            for b in &loads[i + 1..] {
                let (pa, pb) = (pages(a), pages(b));
                let overlap = pa.start < pb.end && pb.start < pa.end && a.len > 0 && b.len > 0;
                if overlap && (a.exec != b.exec || a.at < b.at + b.len && b.at < a.at + a.len) { return Err(Error::Unsupported("code sharing a page with data")); }
            }
        }
        let dynamic = dynamic.ok_or(bad("no dynamic table"))?;
        let layout = Layout { loads, size, dynamic, tls };
        if let Some(t) = layout.tls { if !layout.holds(t.at, t.file_len) { return Err(bad("thread-local segment outside the image")); } }
        if !layout.holds(layout.dynamic.start, layout.dynamic.len()) { return Err(bad("dynamic table outside the image")); }
        Ok(layout)
    }
    /// Whether `len` bytes at `at` lie in one loaded segment.
    pub fn holds(&self, at: usize, len: usize) -> bool {
        self.loads.iter().any(|l| at >= l.at && at.checked_add(len).is_some_and(|e| e <= l.at + l.len))
    }
    /// Whether `len` bytes at `at` lie in a segment that is not code (a relocation's target).
    pub fn data(&self, at: usize, len: usize) -> bool {
        self.loads.iter().any(|l| !l.exec && at >= l.at && at.checked_add(len).is_some_and(|e| e <= l.at + l.len))
    }
    /// Copies the segments into `image` (`self.size` zeroed bytes).
    pub fn copy(&self, file: &[u8], image: &mut [u8]) {
        for l in &self.loads { image[l.at..l.at + l.file.len()].copy_from_slice(&file[l.file.clone()]); }
    }
}

/// The dynamic table, read from the loaded image. Offsets are from the image's start.
#[derive(Debug, Clone, Default)]
pub struct Dynamic {
    symtab: usize,
    strtab: Range<usize>,
    pub symbols: usize,
    rela: Range<usize>,
    jmprel: Range<usize>,
    relr: Range<usize>,
    pub init: Option<usize>,
    pub fini: Option<usize>,
    pub init_array: Range<usize>,
    pub fini_array: Range<usize>,
    needed: Vec<usize>,
    soname: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct Symbol<'a> { pub name: &'a [u8], pub value: usize, pub defined: bool, pub weak: bool, pub local: bool, pub tls: bool }

/// One relocation: where, and what goes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// The image's address plus this.
    Relative(usize),
    /// Symbol `symbol`'s address plus `addend`.
    Address { symbol: u32, addend: i64 },
    /// The module number of the thread-local block `symbol` is in (this object's, for 0).
    TlsModule { symbol: u32 },
    /// `symbol`'s offset in its thread-local block plus `addend`.
    TlsOffset { symbol: u32, addend: i64 },
}

impl Dynamic {
    pub fn read(image: &[u8], layout: &Layout) -> Result<Dynamic, Error> {
        let bad = Error::Format;
        let mut d = Dynamic::default();
        let (mut strsz, mut relasz, mut pltrelsz, mut relrsz, mut init_sz, mut fini_sz) = (0, 0, 0, 0, 0, 0);
        let (mut strtab, mut rela, mut jmprel, mut relr, mut init_at, mut fini_at) = (None, None, None, None, None, None);
        let (mut symtab, mut hash, mut gnu_hash) = (None, None, None);
        for at in layout.dynamic.clone().step_by(16) {
            let (tag, value) = (u64_at(image, at).ok_or(bad("dynamic table"))?, size_at(image, at + 8).ok_or(bad("dynamic table"))?);
            match tag {
                0 => break,
                1 => d.needed.push(value),
                2 => pltrelsz = value,
                4 => hash = Some(value),
                5 => strtab = Some(value),
                6 => symtab = Some(value),
                7 => rela = Some(value),
                8 => relasz = value,
                9 if value != 24 => return Err(bad("relocation entry size")),
                10 => strsz = value,
                11 if value != 24 => return Err(bad("symbol entry size")),
                12 => d.init = Some(value),
                13 => d.fini = Some(value),
                14 => d.soname = Some(value),
                17 | 18 | 19 => return Err(Error::Unsupported("REL relocations")),
                20 if value != 7 => return Err(Error::Unsupported("REL relocations")),
                22 => return Err(Error::Unsupported("text relocations")),
                23 => jmprel = Some(value),
                25 => init_at = Some(value),
                26 => fini_at = Some(value),
                27 => init_sz = value,
                28 => fini_sz = value,
                30 if value & 4 != 0 => return Err(Error::Unsupported("text relocations")),
                30 if value & 0x10 != 0 => return Err(Error::Unsupported("static thread-local storage (build with the global-dynamic TLS model)")),
                32 | 33 => return Err(Error::Unsupported("DT_PREINIT_ARRAY")),
                35 => relrsz = value,
                36 => relr = Some(value),
                37 if value != 8 => return Err(bad("RELR entry size")),
                0x6fff_fef5 => gnu_hash = Some(value),
                _ => {}
            }
        }
        let table = |at: Option<usize>, len: usize, entry: usize, what: &'static str| -> Result<Range<usize>, Error> {
            let Some(at) = at else { return Ok(0..0) };
            if len % entry != 0 || !layout.holds(at, len) { return Err(Error::Format(what)); }
            Ok(at..at + len)
        };
        d.strtab = table(strtab, strsz, 1, "string table")?;
        d.rela = table(rela, relasz, 24, "relocation table")?;
        d.jmprel = table(jmprel, pltrelsz, 24, "PLT relocation table")?;
        d.relr = table(relr, relrsz, 8, "RELR table")?;
        d.init_array = table(init_at, init_sz, 8, "constructor table")?;
        d.fini_array = table(fini_at, fini_sz, 8, "destructor table")?;
        for at in [d.init, d.fini].into_iter().flatten() { if !layout.holds(at, 1) { return Err(bad("DT_INIT or DT_FINI outside the image")); } }
        d.symtab = symtab.unwrap_or(0);
        // How many symbols: the hash table says; without one, the string table that
        // linkers put right after the symbols.
        d.symbols = if symtab.is_none() { 0 } else if let Some(h) = hash {
            u32_at(image, h + 4).ok_or(bad("hash table"))? as usize
        } else if let Some(g) = gnu_hash {
            gnu_count(image, g).ok_or(bad("GNU hash table"))?
        } else {
            d.strtab.start.checked_sub(d.symtab).map_or(0, |n| n / 24)
        };
        if d.symbols > 0 && !layout.holds(d.symtab, d.symbols.checked_mul(24).ok_or(bad("symbol table"))?) { return Err(bad("symbol table")); }
        Ok(d)
    }
    fn string<'a>(&self, image: &'a [u8], at: usize) -> Option<&'a [u8]> {
        let rest = image.get(self.strtab.clone())?.get(at..)?;
        Some(&rest[..rest.iter().position(|b| *b == 0)?])
    }
    pub fn symbol<'a>(&self, image: &'a [u8], index: u32) -> Result<Symbol<'a>, Error> {
        let bad = Error::Format("symbol");
        if index as usize >= self.symbols { return Err(bad); }
        let at = self.symtab + index as usize * 24;
        let name = self.string(image, u32_at(image, at).ok_or(bad.clone())? as usize).ok_or(bad.clone())?;
        let (info, shndx, value) = (*image.get(at + 4).ok_or(bad.clone())?, u16_at(image, at + 6).ok_or(bad.clone())?, size_at(image, at + 8).ok_or(bad)?);
        Ok(Symbol { name, value, defined: shndx != 0, weak: info >> 4 == 2, local: info >> 4 == 0, tls: info & 0xF == 6 })
    }
    /// The symbol this object gives others under `name`.
    pub fn export<'a>(&self, image: &'a [u8], name: &[u8]) -> Option<Symbol<'a>> {
        (1..self.symbols as u32).filter_map(|i| self.symbol(image, i).ok()).find(|s| s.defined && !s.local && s.name == name)
    }
    /// The libraries this object says it needs, by name.
    pub fn needed<'a>(&'a self, image: &'a [u8]) -> impl Iterator<Item = &'a [u8]> + 'a { self.needed.iter().filter_map(move |at| self.string(image, *at)) }
    pub fn soname<'a>(&self, image: &'a [u8]) -> Option<&'a [u8]> { self.string(image, self.soname?) }

    /// Every relocation: `visit(where, what)`. Each target is eight bytes of data inside
    /// the image, never code.
    pub fn relocations(&self, image: &[u8], layout: &Layout, mut visit: impl FnMut(usize, Fix) -> Result<(), Error>) -> Result<(), Error> {
        let target = |at: usize| if layout.data(at, 8) { Ok(at) } else { Err(Error::Format("a relocation outside the image's data")) };
        for table in [self.rela.clone(), self.jmprel.clone()] {
            for p in table.step_by(24) {
                let bad = Error::Format("relocation table");
                let (at, info, addend) = (size_at(image, p).ok_or(bad.clone())?, u64_at(image, p + 8).ok_or(bad.clone())?, u64_at(image, p + 16).ok_or(bad)? as i64);
                let symbol = (info >> 32) as u32;
                let fix = match info as u32 {
                    0 => continue,
                    1 => Fix::Address { symbol, addend },
                    6 | 7 => Fix::Address { symbol, addend: 0 },
                    8 => Fix::Relative(usize::try_from(addend).ok().filter(|a| *a <= layout.size).ok_or(Error::Format("a relative relocation outside the image"))?),
                    16 => Fix::TlsModule { symbol },
                    17 => Fix::TlsOffset { symbol, addend },
                    5 => return Err(Error::Unsupported("copy relocations")),
                    18 => return Err(Error::Unsupported("static thread-local storage (build with the global-dynamic TLS model)")),
                    37 => return Err(Error::Unsupported("IRELATIVE relocations")),
                    _ => return Err(Error::Unsupported("a relocation type outside the x86_64 dynamic set")),
                };
                visit(target(at)?, fix)?;
            }
        }
        // RELR: an address, then bitmaps of the 63 words after it; the addend is in place.
        let mut next = 0usize;
        for p in self.relr.clone().step_by(8) {
            let entry = u64_at(image, p).ok_or(Error::Format("RELR table"))?;
            let mut one = |at: usize| -> Result<(), Error> {
                let at = target(at)?;
                visit(at, Fix::Relative(size_at(image, at).filter(|a| *a <= layout.size).ok_or(Error::Format("a relative relocation outside the image"))?))
            };
            if entry & 1 == 0 {
                let at = usize::try_from(entry).map_err(|_| Error::Format("RELR table"))?;
                one(at)?;
                next = at + 8;
            } else {
                for bit in 0..63 { if entry >> (bit + 1) & 1 != 0 { one(next + bit * 8)?; } }
                next += 63 * 8;
            }
        }
        Ok(())
    }
}

/// How many symbols a `DT_GNU_HASH` table covers: one past the last in its last chain.
fn gnu_count(image: &[u8], at: usize) -> Option<usize> {
    let (buckets, first, bloom) = (u32_at(image, at)? as usize, u32_at(image, at + 4)? as usize, u32_at(image, at + 8)? as usize);
    let bucket_at = at.checked_add(16)?.checked_add(bloom.checked_mul(8)?)?;
    let chain_at = bucket_at.checked_add(buckets.checked_mul(4)?)?;
    let mut last = 0usize;
    for b in 0..buckets { last = last.max(u32_at(image, bucket_at + b * 4)? as usize); }
    if last < first { return Some(first); }
    loop {
        let hash = u32_at(image, chain_at.checked_add((last - first).checked_mul(4)?)?)?;
        if hash & 1 != 0 { return Some(last + 1); }
        last += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(b: &mut [u8], at: usize, v: u64, n: usize) { b[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]) }
    /// Headers, a read-only segment with the dynamic tables at 0, code at 0x1000, data at
    /// 0x2000 with one symbol `answer` (code), one import `host_add` and a TLS segment.
    fn object() -> Vec<u8> {
        let mut b = vec![0u8; 0x3000];
        b[..6].copy_from_slice(b"\x7fELF\x02\x01");
        put(&mut b, 16, 3, 2); put(&mut b, 18, 62, 2); put(&mut b, 32, 64, 8); put(&mut b, 54, 56, 2); put(&mut b, 56, 5, 2);
        let mut ph = |i: usize, kind: u64, flags: u64, off: u64, len: u64, memsz: u64| {
            let p = 64 + i * 56;
            put(&mut b, p, kind, 4); put(&mut b, p + 4, flags, 4); put(&mut b, p + 8, off, 8); put(&mut b, p + 16, off, 8);
            put(&mut b, p + 32, len, 8); put(&mut b, p + 40, memsz, 8); put(&mut b, p + 48, 8, 8);
        };
        ph(0, 1, 4, 0, 0x1000, 0x1000);
        ph(1, 1, 5, 0x1000, 0x1000, 0x1000);
        ph(2, 1, 6, 0x2000, 0x1000, 0x1800);
        ph(3, 2, 6, 0x400, 0x100, 0x100);
        ph(4, 7, 4, 0x2100, 8, 24);
        // Strings at 0x600, symbols at 0x500, hash at 0x6c0, relocations at 0x700.
        b[0x601..0x607].copy_from_slice(b"answer"); b[0x608..0x610].copy_from_slice(b"host_add"); b[0x611..0x618].copy_from_slice(b"libx.so");
        put(&mut b, 0x500 + 24, 1, 4); b[0x500 + 24 + 4] = 0x12; put(&mut b, 0x500 + 24 + 6, 2, 2); put(&mut b, 0x500 + 24 + 8, 0x1010, 8);
        put(&mut b, 0x500 + 48, 8, 4); b[0x500 + 48 + 4] = 0x10;
        put(&mut b, 0x6c0, 1, 4); put(&mut b, 0x6c4, 3, 4);
        let mut rela = |i: usize, at: u64, info: u64, addend: u64| { put(&mut b, 0x700 + i * 24, at, 8); put(&mut b, 0x708 + i * 24, info, 8); put(&mut b, 0x710 + i * 24, addend, 8); };
        rela(0, 0x2000, 8, 0x1010);
        rela(1, 0x2008, 2 << 32 | 6, 0);
        rela(2, 0x2010, 16, 0);
        rela(3, 0x2018, 17, 8);
        for (i, (tag, value)) in [(5u64, 0x600u64), (10, 0x40), (6, 0x500), (4, 0x6c0), (7, 0x700), (8, 96), (9, 24), (11, 24), (14, 0x11), (25, 0x2020), (27, 8), (0, 0)].iter().enumerate() {
            put(&mut b, 0x400 + i * 16, *tag, 8); put(&mut b, 0x408 + i * 16, *value, 8);
        }
        b
    }
    fn loaded(file: &[u8]) -> (Layout, Vec<u8>) {
        let layout = Layout::read(file).unwrap();
        let mut image = vec![0u8; layout.size];
        layout.copy(file, &mut image);
        (layout, image)
    }
    #[test]
    fn an_object_is_laid_out_and_read() {
        let file = object();
        let (layout, image) = loaded(&file);
        assert_eq!(layout.size, 0x4000);
        assert!(matches!(layout.tls, Some(Tls { at: 0x2100, file_len: 8, len: 24, align: 8 })));
        let d = Dynamic::read(&image, &layout).unwrap();
        assert_eq!(d.symbols, 3);
        assert_eq!(d.soname(&image), Some(&b"libx.so"[..]));
        assert_eq!(d.init_array, 0x2020..0x2028);
        let answer = d.export(&image, b"answer").unwrap();
        assert!(answer.defined && !answer.tls && answer.value == 0x1010);
        assert!(d.export(&image, b"host_add").is_none(), "an import is no export");
        let mut seen = Vec::new();
        d.relocations(&image, &layout, |at, fix| { seen.push((at, fix)); Ok(()) }).unwrap();
        assert_eq!(seen, [(0x2000, Fix::Relative(0x1010)), (0x2008, Fix::Address { symbol: 2, addend: 0 }), (0x2010, Fix::TlsModule { symbol: 0 }), (0x2018, Fix::TlsOffset { symbol: 0, addend: 8 })]);
        assert_eq!(d.symbol(&image, 2).unwrap().name, b"host_add");
    }
    #[test]
    fn what_is_refused_is_refused_by_name() {
        let file = object();
        let mut wx = file.clone(); put(&mut wx, 64 + 56 + 4, 7, 4);
        assert_eq!(Layout::read(&wx).err(), Some(Error::Unsupported("a segment both writable and executable")));
        let mut interp = file.clone(); put(&mut interp, 64 + 4 * 56, 3, 4);
        assert_eq!(Layout::read(&interp).err(), Some(Error::Unsupported("a program interpreter")));
        // A relocation aimed at code.
        let mut text = file.clone(); put(&mut text, 0x700, 0x1000, 8);
        let (layout, image) = loaded(&text);
        let d = Dynamic::read(&image, &layout).unwrap();
        assert!(d.relocations(&image, &layout, |_, _| Ok(())).is_err());
        // Static TLS.
        let mut tpoff = file.clone(); put(&mut tpoff, 0x708 + 72, 18, 8);
        let (layout, image) = loaded(&tpoff);
        let d = Dynamic::read(&image, &layout).unwrap();
        assert!(matches!(d.relocations(&image, &layout, |_, _| Ok(())), Err(Error::Unsupported(_))));
        let mut textrel = file.clone(); put(&mut textrel, 0x400 + 11 * 16, 22, 8);
        let (layout, image) = loaded(&textrel);
        assert_eq!(Dynamic::read(&image, &layout).err(), Some(Error::Unsupported("text relocations")));
    }
    #[test]
    fn broken_files_never_panic() {
        let file = object();
        for n in (0..file.len()).step_by(7) { let _ = Layout::read(&file[..n]); }
        for at in (0..0x800).step_by(3) {
            let mut b = file.clone();
            b[at] ^= 0xFF; b[at + 1] = 0xFF;
            if let Ok(layout) = Layout::read(&b) {
                let mut image = vec![0u8; layout.size];
                layout.copy(&b, &mut image);
                if let Ok(d) = Dynamic::read(&image, &layout) {
                    let _ = d.relocations(&image, &layout, |_, _| Ok(()));
                    let _ = d.export(&image, b"answer");
                    for i in 0..d.symbols as u32 { let _ = d.symbol(&image, i); }
                }
            }
        }
    }
    /// A real library, when one is at hand (SEX_DL_SO=path: apps/stdhello's libdltest.so).
    #[test]
    fn a_linked_library_reads() {
        let Ok(path) = std::env::var("SEX_DL_SO") else { return };
        let file = std::fs::read(path).unwrap();
        let (layout, image) = loaded(&file);
        // Cut inside its program headers, it cannot be laid out.
        assert!(Layout::read(&file[..100]).is_err() && Layout::read(&file[..63]).is_err());
        let d = Dynamic::read(&image, &layout).unwrap();
        assert!((d.export(&image, b"dl_add").is_some() || d.export(&image, b"rust_words").is_some()) && d.export(&image, b"host_twice").is_none());
        let mut fixes = Vec::new();
        d.relocations(&image, &layout, |at, fix| { fixes.push((at, fix)); Ok(()) }).unwrap();
        assert!(fixes.iter().any(|(_, f)| matches!(f, Fix::TlsModule { symbol: 0 })) && layout.tls.is_some());
        let imports: Vec<&[u8]> = fixes.iter().filter_map(|(_, f)| match f { Fix::Address { symbol, .. } => Some(d.symbol(&image, *symbol).unwrap()), _ => None }).filter(|s| !s.defined).map(|s| s.name).collect();
        assert!(imports.contains(&&b"__tls_get_addr"[..]) && imports.contains(&&b"sys_write"[..]), "{:?}", imports.iter().map(|n| String::from_utf8_lossy(n)).collect::<Vec<_>>());
        println!("symbols={} fixes={} init_array={:?} fini_array={:?}", d.symbols, fixes.len(), d.init_array, d.fini_array);
    }
    #[test]
    fn relr_words_and_bitmaps() {
        let mut file = object();
        // RELR at 0x7c0: the word at 0x2040, then bits for 0x2048 and 0x2058.
        put(&mut file, 0x7c0, 0x2040, 8); put(&mut file, 0x7c8, 1 | 1 << 1 | 1 << 3, 8);
        for (at, v) in [(0x2040u64, 0x1000u64), (0x2048, 0x1008), (0x2058, 0x2000)] { put(&mut file, at as usize, v, 8); }
        let at = 0x400 + 11 * 16;
        for (i, (tag, value)) in [(36u64, 0x7c0u64), (35, 16), (37, 8), (0, 0)].iter().enumerate() { put(&mut file, at + i * 16, *tag, 8); put(&mut file, at + 8 + i * 16, *value, 8); }
        put(&mut file, 64 + 3 * 56 + 32, 0x100, 8);
        let (layout, image) = loaded(&file);
        let d = Dynamic::read(&image, &layout).unwrap();
        let mut seen = Vec::new();
        d.relocations(&image, &layout, |at, fix| { if at >= 0x2040 { seen.push((at, fix)); } Ok(()) }).unwrap();
        assert_eq!(seen, [(0x2040, Fix::Relative(0x1000)), (0x2048, Fix::Relative(0x1008)), (0x2058, Fix::Relative(0x2000))]);
    }
}
