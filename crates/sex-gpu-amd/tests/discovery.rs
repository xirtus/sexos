// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! IP discovery parsing against tables built here in the format of AMD's
//! `discovery.h`: a Strix Halo-shaped v4 table (the Radeon 8060S block
//! versions published in the kernel's amdgpu hardware list), a v1 table with
//! a harvested block, 64-bit bases, and damaged tables that must give errors.
use sex_gpu_amd::discovery::{checksum, hw, Discovery, DiscoveryError, BINARY_SIGNATURE, IP_TABLE_SIGNATURE};
use sex_gpu_amd::{from_discovery, identify, Layout};

struct Entry { hw: u16, inst: u8, ver: (u8, u8, u8), byte7: u8, bases: Vec<u64> }
fn e(hw: u16, inst: u8, ver: (u8, u8, u8), bases: &[u64]) -> Entry { Entry { hw, inst, ver, byte7: 0, bases: bases.to_vec() } }

/// A discovery binary: header, IP table header, then one die's entries.
fn build(version: u16, base64: bool, dies: &[Vec<Entry>]) -> Vec<u8> { build_hdr(1, version, base64, dies) }

/// The same with binary header version `hv` (v2 lists tables after `num_tables`).
fn build_hdr(hv: u16, version: u16, base64: bool, dies: &[Vec<Entry>]) -> Vec<u8> {
    let ip_off = 72usize;
    let ip_header = 14 + 16 * 4 + 2;
    let mut die_blobs = Vec::new();
    for entries in dies {
        let mut d = Vec::new();
        d.extend_from_slice(&(die_blobs.len() as u16).to_le_bytes());
        d.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for x in entries {
            d.extend_from_slice(&x.hw.to_le_bytes());
            d.push(x.inst);
            d.push(x.bases.len() as u8);
            d.extend_from_slice(&[x.ver.0, x.ver.1, x.ver.2, x.byte7]);
            for &b in &x.bases {
                if base64 { d.extend_from_slice(&b.to_le_bytes()) } else { d.extend_from_slice(&(b as u32).to_le_bytes()) }
            }
        }
        die_blobs.push(d);
    }
    let table_size = ip_header + die_blobs.iter().map(Vec::len).sum::<usize>();
    let mut t = Vec::new();
    t.extend_from_slice(&IP_TABLE_SIGNATURE.to_le_bytes());
    t.extend_from_slice(&version.to_le_bytes());
    t.extend_from_slice(&(table_size as u16).to_le_bytes());
    t.extend_from_slice(&0u32.to_le_bytes());
    t.extend_from_slice(&(dies.len() as u16).to_le_bytes());
    let mut at = ip_off + ip_header;
    for (i, d) in die_blobs.iter().enumerate() {
        t.extend_from_slice(&(i as u16).to_le_bytes());
        t.extend_from_slice(&(at as u16).to_le_bytes());
        at += d.len();
    }
    t.resize(14 + 16 * 4, 0);
    t.push(if base64 { 1 } else { 0 });
    t.push(0);
    for d in &die_blobs { t.extend_from_slice(d); }
    assert_eq!(t.len(), table_size);

    let mut b = Vec::new();
    b.extend_from_slice(&BINARY_SIGNATURE.to_le_bytes());
    b.extend_from_slice(&hv.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes()); // binary checksum, filled below
    b.extend_from_slice(&((ip_off + table_size) as u16).to_le_bytes());
    if hv == 2 { b.extend_from_slice(&7u16.to_le_bytes()); b.extend_from_slice(&0u16.to_le_bytes()); }
    b.extend_from_slice(&(ip_off as u16).to_le_bytes());
    b.extend_from_slice(&checksum(&t).to_le_bytes());
    b.extend_from_slice(&(table_size as u16).to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.resize(ip_off, 0);
    b.extend_from_slice(&t);
    let sum = checksum(&b[10..]);
    b[8..10].copy_from_slice(&sum.to_le_bytes());
    // What follows the binary in the 64 KiB window is not part of it.
    b.extend_from_slice(&[0xAA; 32]);
    b
}

/// Strix Halo's published block versions (DCN 3.5.1, GC 11.5.1, VCN 4.0.6,
/// SDMA 6.1.1, MP0/MP1 14.0.1). Bases are made up except DCN segment 2,
/// which is the 0x34C0 every listed chip uses.
fn strix_halo() -> Vec<u8> {
    let mut gc = e(hw::GC, 0, (11, 5, 1), &[0x1260, 0xA000, 0x1C000, 0x2402C00]);
    gc.byte7 = 0x10; // variant 1, sub-revision 0
    build(4, false, &[vec![
        e(hw::MP1, 0, (14, 0, 1), &[0x16000, 0xDC00, 0xE000]),
        e(hw::MP0, 0, (14, 0, 1), &[0x16000, 0xDC00]),
        gc,
        e(hw::DMU, 0, (3, 5, 1), &[0x12, 0xC0, 0x34C0, 0x9000, 0x2403C00]),
        e(hw::SDMA0, 0, (6, 1, 1), &[0x1260, 0xA000]),
        e(hw::SDMA1, 0, (6, 1, 1), &[0x1860, 0xA000]),
        e(hw::UVD, 0, (4, 0, 6), &[0x7800, 0x7E00]),
        e(hw::ACP, 0, (7, 0, 0), &[0x2400000]),
        e(hw::NBIF, 0, (7, 11, 0), &[0, 0x14, 0xD20, 0x10400]),
    ]])
}

#[test]
fn strix_halo_table_gives_every_block_version() {
    let bin = strix_halo();
    let d = Discovery::parse(&bin).expect("parses");
    assert_eq!(d.table_version, 4);
    assert_eq!(d.dcn(), Some((3, 5, 1)));
    assert_eq!(d.version(hw::GC), Some((11, 5, 1)));
    assert_eq!(d.version(hw::UVD), Some((4, 0, 6)));
    assert_eq!(d.version(hw::SDMA0), Some((6, 1, 1)));
    assert_eq!(d.version(hw::MP0), Some((14, 0, 1)));
    assert_eq!(d.version(hw::MP1), Some((14, 0, 1)));
    assert_eq!(d.count(hw::NBIF), 1);
    assert_eq!(d.ips().count(), 9);
    let gc = d.find(hw::GC, 0).unwrap();
    assert_eq!((gc.variant, gc.sub_revision), (1, 0));
    let dcn = d.find(hw::DMU, 0).unwrap();
    assert_eq!(dcn.base(2), Some(0x34C0), "DCN segment 2 matches regs::SEG2");
    assert_eq!(dcn.base(5), None);
    assert_eq!(hw::name(dcn.hw_id), "DCN");
}

#[test]
fn strix_halo_is_known_and_discovery_confirms_its_layout() {
    let known = identify(0x1002, 0x1586).expect("Radeon 8060S in the table");
    assert_eq!((known.name, known.dcn, known.layout, known.apu), ("Strix Halo", (3, 5, 1), Layout::Dcn35, true));
    let bin = strix_halo();
    let d = Discovery::parse(&bin).unwrap();
    let a = from_discovery(0x1002, 0x1586, true, &d).unwrap();
    assert_eq!(a.layout, Layout::Dcn35);
    // An unlisted APU with a DCN 3.5 engine still gets a layout from its own table.
    let a = from_discovery(0x1002, 0x1234, true, &d).unwrap();
    assert_eq!((a.dcn, a.layout, a.confirmed), ((3, 5, 1), Layout::Dcn35, false));
    // Not AMD: nothing.
    assert!(from_discovery(0x8086, 0x1586, true, &d).is_none());
}

#[test]
fn unknown_dcn_versions_get_no_layout() {
    assert_eq!(Layout::for_dcn((4, 0, 1)), None);
    assert_eq!(Layout::for_dcn((1, 0, 0)), None);
    assert_eq!(Layout::for_dcn((3, 1, 4)), Some(Layout::Dcn31));
    let bin = build(4, false, &[vec![e(hw::DMU, 0, (4, 0, 1), &[0x12, 0xC0, 0x34C0])]]);
    let d = Discovery::parse(&bin).unwrap();
    assert!(from_discovery(0x1002, 0x7550, false, &d).is_none(), "DCN 4 must not be driven with a DCN 3 layout");
}

#[test]
fn v1_harvest_and_64_bit_bases() {
    let mut vcn1 = e(hw::UVD, 1, (2, 0, 0), &[0x7800]);
    vcn1.byte7 = 0x1; // harvested
    let bin = build(1, false, &[vec![e(hw::UVD, 0, (2, 0, 0), &[0x7800]), vcn1]]);
    let d = Discovery::parse(&bin).unwrap();
    assert_eq!(d.find(hw::UVD, 1).unwrap().harvest, 1);
    assert_eq!(d.find(hw::UVD, 0).unwrap().harvest, 0);

    let bin = build(4, true, &[vec![e(hw::GC, 0, (12, 0, 0), &[0x1_0000_1260, 0xA000])]]);
    let d = Discovery::parse(&bin).unwrap();
    let gc = d.find(hw::GC, 0).unwrap();
    assert_eq!(gc.bases[0], 0x1_0000_1260, "the raw value is kept");
    assert_eq!(gc.base(0), Some(0x1260), "register base = low 32 bits, top two cleared, as amdgpu");
    let bin = build(4, true, &[vec![e(hw::GC, 0, (12, 0, 0), &[0xC000_1260])]]);
    assert_eq!(Discovery::parse(&bin).unwrap().find(hw::GC, 0).unwrap().base(0), Some(0x1260));
}

#[test]
fn header_v2_lists_tables_after_their_count() {
    let entries = || vec![e(hw::DMU, 0, (3, 5, 1), &[0x12, 0xC0, 0x34C0])];
    let d2 = build_hdr(2, 4, false, &[entries()]);
    assert_eq!(Discovery::parse(&d2).unwrap().dcn(), Some((3, 5, 1)));
    assert_eq!(Discovery::parse(&d2).unwrap().binary_version.0, 2);
    let d3 = build_hdr(3, 4, false, &[entries()]);
    assert_eq!(Discovery::parse(&d3).unwrap_err(), DiscoveryError::HeaderVersion(3));
}

#[test]
fn vcn_capability_bits_are_not_part_of_its_revision() {
    // VCN 4.0.6 with encode disabled (0b10 in bits 7:6).
    let bin = build(4, false, &[vec![e(hw::UVD, 0, (4, 0, 6 | 0x80), &[0x7800])]]);
    let d = Discovery::parse(&bin).unwrap();
    let vcn = d.find(hw::UVD, 0).unwrap();
    assert_eq!((vcn.version(), vcn.vcn_config), ((4, 0, 6), 0x80));
    // Other blocks keep the whole byte.
    let bin = build(4, false, &[vec![e(hw::GC, 0, (11, 5, 0xC1), &[1])]]);
    assert_eq!(Discovery::parse(&bin).unwrap().version(hw::GC), Some((11, 5, 0xC1)));
}

#[test]
fn two_dies_are_both_listed() {
    let bin = build(3, false, &[
        vec![e(hw::GC, 0, (9, 4, 3), &[0x1260])],
        vec![e(hw::GC, 1, (9, 4, 3), &[0x1260]), e(hw::SDMA0, 0, (4, 4, 2), &[0x1260])],
    ]);
    let d = Discovery::parse(&bin).unwrap();
    let ips: Vec<_> = d.ips().map(|ip| (ip.die, ip.hw_id, ip.instance)).collect();
    assert_eq!(ips, vec![(0, hw::GC, 0), (1, hw::GC, 1), (1, hw::SDMA0, 0)]);
}

/// A 16-die table whose last entry claims more bases than the binary holds: the walk
/// stops there and every later call answers None instead of indexing past the dies.
#[test]
fn truncated_entry_on_the_last_die_ends_the_walk() {
    let dies: Vec<Vec<Entry>> = (0..16).map(|i| vec![e(hw::GC, i as u8, (11, 5, 1), &[0x1260])]).collect();
    let mut b = build(4, false, &dies);
    // The last entry's base count sits 3 bytes into it; its single base is the binary's
    // last 4 bytes before the trailing pad.
    let size = u16::from_le_bytes([b[10], b[11]]) as usize;
    b[size - 4 - 8 + 3] = 9;
    let off = u16::from_le_bytes([b[12], b[13]]) as usize;
    let ts = u16::from_le_bytes([b[off + 6], b[off + 7]]) as usize;
    let c = checksum(&b[off..off + ts]);
    b[14..16].copy_from_slice(&c.to_le_bytes());
    let c = checksum(&b[10..size]);
    b[8..10].copy_from_slice(&c.to_le_bytes());
    let d = Discovery::parse(&b).unwrap();
    let mut it = d.ips();
    assert_eq!(it.by_ref().count(), 15);
    for _ in 0..3 { assert!(it.next().is_none()); }
}

#[test]
fn damaged_tables_are_errors() {
    let good = strix_halo();
    assert_eq!(Discovery::parse(&good[..20]).unwrap_err(), DiscoveryError::Truncated);
    let mut b = good.clone();
    b[0] ^= 1;
    assert_eq!(Discovery::parse(&b).unwrap_err(), DiscoveryError::NotDiscovery);
    let mut b = good.clone();
    b[200] ^= 0x40;
    assert!(matches!(Discovery::parse(&b).unwrap_err(), DiscoveryError::BinaryChecksum { .. }));
    // Bytes past the binary's size are not checked.
    let mut b = good.clone();
    let n = b.len();
    b[n - 1] = 0;
    assert!(Discovery::parse(&b).is_ok());
    // An unknown table version, with consistent checksums.
    let b = build(2, false, &[vec![e(hw::GC, 0, (11, 0, 0), &[1])]]);
    assert_eq!(Discovery::parse(&b).unwrap_err(), DiscoveryError::Version(2));
}

/// Every truncation and every single-byte change of a real-shaped table
/// either parses or errors; iterating what parses never panics.
#[test]
fn no_input_panics() {
    let good = strix_halo();
    for n in 0..good.len() {
        if let Ok(d) = Discovery::parse(&good[..n]) { let _ = d.ips().count(); }
    }
    for i in 0..good.len() {
        for v in [0x00u8, 0xFF, 0x7F] {
            let mut b = good.clone();
            b[i] = v;
            // Re-seal the checksums so corruption reaches the entry walker.
            let size = u16::from_le_bytes([b[10], b[11]]) as usize;
            if size <= b.len() && size >= 60 {
                let off = u16::from_le_bytes([b[12], b[13]]) as usize;
                let ts = b.get(off + 6..off + 8).map(|s| u16::from_le_bytes([s[0], s[1]]) as usize);
                if let Some(ts) = ts { if let Some(t) = b.get(off..off + ts) { let c = checksum(t); b[14..16].copy_from_slice(&c.to_le_bytes()); } }
                let c = checksum(&b[10..size]);
                b[8..10].copy_from_slice(&c.to_le_bytes());
            }
            if let Ok(d) = Discovery::parse(&b) {
                for ip in d.ips() { let _ = ip.base(0); }
                let _ = d.dcn();
                // An exhausted iterator stays exhausted, however often it is asked.
                let mut it = d.ips();
                while it.next().is_some() {}
                for _ in 0..3 { assert!(it.next().is_none()); }
            }
        }
    }
}
