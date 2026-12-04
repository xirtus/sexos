// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! AMD IP discovery: the table every Radeon since Navi 1x (and every Ryzen APU
//! since Yellow Carp) carries, listing each hardware block (GC, DCN, SDMA,
//! VCN, PSP, SMU, ...) with its version and register base addresses.
//!
//! With it SexOS knows a new chip's display engine version and where its
//! registers sit without a per-chip table entry. That matters for Strix Halo
//! (Ryzen AI Max, Radeon 8060S), which amdgpu itself only finds this way.
//!
//! The binary layout is from AMD's MIT-licensed `include/discovery.h` and the
//! block ids from `include/soc15_hw_ip.h`; how the fields are read (header v2's
//! table list, the 64-bit base flag at every table version, base masking, VCN
//! capability bits, sub-revision only from table v3) was checked line by line
//! against amdgpu's `amdgpu_discovery.c` (docs/BRIDGE_LEDGER.md table 2). No
//! amdgpu code is used; the parser is written for SexOS. It takes the table as
//! bytes, wherever it came from (the top 64 KiB of VRAM or the APU carve-out,
//! a firmware file, or a test), and every read is bounds-checked: a damaged
//! or hostile table gives an error, never a panic or an out-of-range read.

/// First word of the binary: bytes 0x07 0x14 0x21 0x28.
pub const BINARY_SIGNATURE: u32 = 0x2821_1407;
/// First word of the IP discovery table: "IPDS".
pub const IP_TABLE_SIGNATURE: u32 = 0x5344_5049;
/// The table sits this far below the top of VRAM (or of the APU carve-out).
pub const TMR_OFFSET: u64 = 64 << 10;
/// The most dies a table can list.
pub const MAX_DIES: usize = 16;
/// The most base addresses SexOS keeps per block instance (amdgpu keeps 6; the
/// format allows 255, the rest are counted but not stored).
pub const MAX_BASES: usize = 8;

/// The v0/v1 header up to its first table entry, and v2's (`num_tables`, padding).
const BINARY_HEADER: usize = 12 + 8;
const BINARY_HEADER_V2: usize = 16 + 8;
const IP_HEADER: usize = 14 + MAX_DIES * 4 + 2;

/// Hardware block ids (`soc15_hw_ip.h`), the ones SexOS drivers look for.
pub mod hw {
    pub const MP1: u16 = 1; // SMU (power management firmware)
    pub const THM: u16 = 3;
    pub const SMUIO: u16 = 4;
    pub const GC: u16 = 11; // graphics and compute
    pub const UVD: u16 = 12; // also VCN (video codec)
    pub const ACP: u16 = 14; // audio co-processor
    pub const VPE: u16 = 21; // video processing engine
    pub const MMHUB: u16 = 34;
    pub const ATHUB: u16 = 35;
    pub const OSSSYS: u16 = 40; // interrupt handler (IH)
    pub const HDP: u16 = 41;
    pub const SDMA0: u16 = 42;
    pub const SDMA1: u16 = 43;
    pub const ISP: u16 = 44; // camera image signal processor
    pub const DF: u16 = 46; // data fabric
    pub const NBIF: u16 = 108; // NBIO
    pub const UMC: u16 = 150; // memory controller
    pub const MP0: u16 = 255; // PSP (security processor)
    pub const DMU: u16 = 271; // display (DCN)

    /// A short name for a block id, for receipts.
    pub fn name(id: u16) -> &'static str {
        match id {
            MP1 => "SMU", THM => "THM", SMUIO => "SMUIO", GC => "GC", UVD => "VCN", ACP => "ACP",
            VPE => "VPE", MMHUB => "MMHUB", ATHUB => "ATHUB", OSSSYS => "IH", HDP => "HDP",
            SDMA0 => "SDMA0", SDMA1 => "SDMA1", ISP => "ISP", DF => "DF", NBIF => "NBIO",
            UMC => "UMC", MP0 => "PSP", DMU => "DCN", _ => "?",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryError {
    /// Fewer bytes than a header (or an entry) needs.
    Truncated,
    /// The binary does not start with [`BINARY_SIGNATURE`].
    NotDiscovery,
    /// The binary's own checksum does not match its bytes.
    BinaryChecksum { want: u16, got: u16 },
    /// The IP table is missing or does not start with "IPDS".
    NoIpTable,
    /// The IP table's checksum does not match its bytes.
    TableChecksum { want: u16, got: u16 },
    /// A table version SexOS does not know (1, 3 and 4 are known).
    Version(u16),
    /// A binary header version SexOS does not know (0, 1 and 2 are known).
    HeaderVersion(u16),
    /// A die or entry points outside the binary.
    BadOffset,
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, DiscoveryError> {
    let s = b.get(at..at + 2).ok_or(DiscoveryError::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}
fn u32_at(b: &[u8], at: usize) -> Result<u32, DiscoveryError> {
    let s = b.get(at..at + 4).ok_or(DiscoveryError::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn u64_at(b: &[u8], at: usize) -> Result<u64, DiscoveryError> {
    Ok(u32_at(b, at)? as u64 | (u32_at(b, at + 4)? as u64) << 32)
}

/// AMD's checksum: the byte sum, wrapping at 16 bits.
pub fn checksum(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |s, &b| s.wrapping_add(b as u16))
}

/// One instance of one hardware block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ip {
    pub die: u16,
    pub hw_id: u16,
    pub instance: u8,
    pub major: u8,
    pub minor: u8,
    pub revision: u8,
    /// Table v3/v4 only (0 in v1).
    pub sub_revision: u8,
    pub variant: u8,
    /// Table v1 only: nonzero when this block is fused off.
    pub harvest: u8,
    /// VCN only: bits 7:6 of the table's revision byte, which carry the engine's
    /// capability (0b00 normal, 0b10 encode disabled, 0b01 decode disabled); amdgpu
    /// strips them from the revision, and so does [`Ip::revision`].
    pub vcn_config: u8,
    /// Register segment bases as the table gives them. 64-bit tables put
    /// chip-specific bits above bit 31: [`Ip::base`] gives the register base.
    pub bases: [u64; MAX_BASES],
    /// How many bases the table gave (may exceed [`MAX_BASES`]).
    pub num_bases: u8,
}

impl Ip {
    pub fn version(&self) -> (u8, u8, u8) { (self.major, self.minor, self.revision) }
    /// Segment `seg`'s register base in dwords (byte offset = base * 4), if the table
    /// gave one: the low 32 bits with the top two cleared, as amdgpu stores it.
    pub fn base(&self, seg: usize) -> Option<u32> {
        if seg < MAX_BASES && seg < self.num_bases as usize { Some(self.bases[seg] as u32 & 0x3FFF_FFFF) } else { None }
    }
}

/// A checked discovery binary.
#[derive(Clone, Copy, Debug)]
pub struct Discovery<'a> {
    bin: &'a [u8],
    /// IP table version: 1, 3 or 4.
    pub table_version: u16,
    /// Binary header version.
    pub binary_version: (u16, u16),
    base64: bool,
    dies: [(u16, u16); MAX_DIES],
    num_dies: usize,
}

impl<'a> Discovery<'a> {
    /// Check signatures and checksums and read the die list.
    pub fn parse(bin: &'a [u8]) -> Result<Self, DiscoveryError> {
        if bin.len() < BINARY_HEADER { return Err(DiscoveryError::Truncated); }
        if u32_at(bin, 0)? != BINARY_SIGNATURE { return Err(DiscoveryError::NotDiscovery); }
        let binary_version = (u16_at(bin, 4)?, u16_at(bin, 6)?);
        let want = u16_at(bin, 8)?;
        let size = u16_at(bin, 10)? as usize;
        let summed = bin.get(10..size).ok_or(DiscoveryError::Truncated)?;
        let got = checksum(summed);
        if got != want { return Err(DiscoveryError::BinaryChecksum { want, got }); }
        let bin = &bin[..size];

        // table_list[0] is the IP discovery table. Header v0/v1 lists tables from byte
        // 12; v2 (`binary_header_v2`) puts `num_tables` and padding first.
        let list = match binary_version.0 {
            0 | 1 => 12,
            2 if bin.len() >= BINARY_HEADER_V2 && u16_at(bin, 12)? >= 1 => 16,
            2 => return Err(DiscoveryError::NoIpTable),
            v => return Err(DiscoveryError::HeaderVersion(v)),
        };
        let off = u16_at(bin, list)? as usize;
        let table_sum = u16_at(bin, list + 2)?;
        if off == 0 || u32_at(bin, off)? != IP_TABLE_SIGNATURE { return Err(DiscoveryError::NoIpTable); }
        let table_version = u16_at(bin, off + 4)?;
        let table_size = u16_at(bin, off + 6)? as usize;
        let table = bin.get(off..off + table_size).ok_or(DiscoveryError::Truncated)?;
        let got = checksum(table);
        if got != table_sum { return Err(DiscoveryError::TableChecksum { want: table_sum, got }); }
        if !matches!(table_version, 1 | 3 | 4) { return Err(DiscoveryError::Version(table_version)); }
        if table_size < IP_HEADER { return Err(DiscoveryError::Truncated); }

        let num_dies = u16_at(bin, off + 12)? as usize;
        if num_dies == 0 || num_dies > MAX_DIES { return Err(DiscoveryError::BadOffset); }
        let mut dies = [(0u16, 0u16); MAX_DIES];
        for (i, d) in dies.iter_mut().enumerate().take(num_dies) {
            let at = off + 14 + i * 4;
            *d = (u16_at(bin, at)?, u16_at(bin, at + 2)?);
            if d.1 as usize + 4 > bin.len() { return Err(DiscoveryError::BadOffset); }
        }
        // amdgpu reads the flag at every table version (it is padding, so zero, before v4).
        let base64 = bin[off + 14 + MAX_DIES * 4] & 1 != 0;
        Ok(Self { bin, table_version, binary_version, base64, dies, num_dies })
    }

    /// Every block instance on every die, in table order. Stops at the first
    /// entry that would run past the binary.
    pub fn ips(&self) -> Ips<'_, 'a> {
        Ips { d: self, die: 0, left: 0, at: 0, started: false }
    }

    /// The block `hw_id`, instance `instance`, on any die.
    pub fn find(&self, hw_id: u16, instance: u8) -> Option<Ip> {
        self.ips().find(|ip| ip.hw_id == hw_id && ip.instance == instance)
    }

    /// The version of block `hw_id` (instance 0).
    pub fn version(&self, hw_id: u16) -> Option<(u8, u8, u8)> {
        self.find(hw_id, 0).map(|ip| ip.version())
    }

    /// How many instances of `hw_id` the table lists (e.g. SDMA engines, VCN).
    pub fn count(&self, hw_id: u16) -> usize {
        self.ips().filter(|ip| ip.hw_id == hw_id).count()
    }

    /// The display engine (DCN) version, if the chip has one.
    pub fn dcn(&self) -> Option<(u8, u8, u8)> { self.version(hw::DMU) }

    fn entry(&self, die: u16, at: usize) -> Result<(Ip, usize), DiscoveryError> {
        let b = self.bin;
        let hw_id = u16_at(b, at)?;
        let head = b.get(at + 2..at + 8).ok_or(DiscoveryError::Truncated)?;
        let num_bases = head[1];
        let width = if self.base64 { 8 } else { 4 };
        let len = 8 + num_bases as usize * width;
        if at + len > b.len() { return Err(DiscoveryError::Truncated); }
        let mut bases = [0u64; MAX_BASES];
        for (i, slot) in bases.iter_mut().enumerate().take(num_bases as usize) {
            let p = at + 8 + i * width;
            *slot = if self.base64 { u64_at(b, p)? } else { u32_at(b, p)? as u64 };
        }
        // amdgpu reads sub-revision and variant only from table v3 on.
        let (sub_revision, variant, harvest) = if self.table_version < 3 {
            (0, 0, head[5] & 0xF)
        } else {
            (head[5] & 0xF, head[5] >> 4, 0)
        };
        let (revision, vcn_config) = if hw_id == hw::UVD { (head[4] & !0xC0, head[4] & 0xC0) } else { (head[4], 0) };
        Ok((Ip { die, hw_id, instance: head[0], major: head[2], minor: head[3], revision, sub_revision, variant, harvest, vcn_config, bases, num_bases }, len))
    }
}

pub struct Ips<'d, 'a> { d: &'d Discovery<'a>, die: usize, left: u16, at: usize, started: bool }

impl Iterator for Ips<'_, '_> {
    type Item = Ip;
    fn next(&mut self) -> Option<Ip> {
        loop {
            if self.started && self.die >= self.d.num_dies { return None; }
            if !self.started || self.left == 0 {
                if self.started { self.die += 1; }
                self.started = true;
                if self.die >= self.d.num_dies { return None; }
                let off = self.d.dies[self.die].1 as usize;
                self.left = u16_at(self.d.bin, off + 2).ok()?;
                self.at = off + 4;
                continue;
            }
            let die = self.d.dies[self.die].0;
            match self.d.entry(die, self.at) {
                Ok((ip, len)) => { self.at += len; self.left -= 1; return Some(ip); }
                Err(_) => { self.die = self.d.num_dies; self.left = 0; return None; }
            }
        }
    }
}
