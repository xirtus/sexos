// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Firmware-described digital paths in NVIDIA's Device Control Block 4.x.
//! Parses only the cached first PCI ROM image. A path describes board wiring;
//! plug state and the currently selected head require separate RM controls.
extern crate alloc;

use alloc::vec::Vec;
use crate::{rd16, rd32, vbios::Vbios, Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigitalPath {
    pub dcb_index: u8,
    pub output_type: u8,
    pub connector_index: u8,
    pub connector_type: u8,
    pub edid_port: u8,
    pub possible_heads: u8,
    /// Version 4.1 digital paths specify pad macros and pad links here.
    /// Version 4.0 uses output resources and sublinks.
    pub assignment_mask: u8,
    pub link_mask: u8,
    pub hdmi_enabled: bool,
}

#[derive(Debug)]
pub struct DigitalTopology {
    pub dcb_version: u8,
    pub paths: Vec<DigitalPath>,
}

fn records(table: &[u8], min_header: usize, min_stride: usize) -> Result<core::slice::ChunksExact<'_, u8>, Error> {
    let hdr = table.get(..4).ok_or(Error::BadFirmware("DCB table header truncated"))?;
    let (start, count, stride) = (hdr[1] as usize, hdr[2] as usize, hdr[3] as usize);
    if start < min_header || stride < min_stride { return Err(Error::BadFirmware("invalid DCB table dimensions")); }
    let data = table.get(start..start + count * stride).ok_or(Error::BadFirmware("DCB entries truncated"))?;
    Ok(data.chunks_exact(stride))
}

impl Vbios<'_> {
    /// Multiple output paths may share a physical connector. Return complete
    /// results, preserving DCB indices independently of RM display IDs.
    pub fn digital_topology(&self) -> Result<DigitalTopology, Error> {
        let image = self.data.get(..self.image0_size as usize).ok_or(Error::BadFirmware("first PCI image truncated"))?;
        let dcb_ptr = rd16(image, 0x36).filter(|&p| p != 0).ok_or(Error::BadFirmware("DCB pointer missing"))?;
        let table = image.get(dcb_ptr as usize..).ok_or(Error::BadFirmware("DCB outside PCI image"))?;
        let &version = table.first().ok_or(Error::BadFirmware("empty DCB header"))?;
        if !matches!(version, 0x40 | 0x41) || rd32(table, 6) != Some(0x4edc_bdcb) {
            return Err(Error::BadFirmware("unsupported DCB version or signature"));
        }
        let outputs = records(table, 0x16, 8)?;
        let conn_ptr = rd16(table, 0x14).filter(|&p| p != 0).ok_or(Error::BadFirmware("DCB connector pointer missing"))?;
        let conn = image.get(conn_ptr as usize..).ok_or(Error::BadFirmware("connector table outside PCI image"))?;
        if conn.first() != Some(&0x40) { return Err(Error::BadFirmware("unsupported DCB connector table version")); }
        let connectors = records(conn, 5, 2)?;
        let mut paths = Vec::new();
        for (index, entry) in outputs.enumerate() {
            let word = rd32(entry, 0).unwrap();
            let output_type = (word & 0xf) as u8;
            if word == 0 || word == u32::MAX || output_type == 0xe { break; }
            if !matches!(output_type, 2 | 3 | 5 | 6) || word & (1 << 28) != 0 { continue; }
            let connector_index = ((word >> 12) & 0xf) as u8;
            let connector = connectors.clone().nth(connector_index as usize)
                .ok_or(Error::BadFirmware("DCB connector index outside table"))?;
            if connector[0] == 0xff { continue; }
            let conf = rd32(entry, 4).unwrap();
            paths.push(DigitalPath {
                dcb_index: index as u8, output_type, connector_index, connector_type: connector[0],
                edid_port: ((word >> 4) & 0xf) as u8, possible_heads: ((word >> 8) & 0xf) as u8,
                assignment_mask: ((word >> 24) & 0xf) as u8, link_mask: ((conf >> 4) & 3) as u8,
                hdmi_enabled: conf & (1 << 17) != 0,
            });
        }
        Ok(DigitalTopology { dcb_version: version, paths })
    }
}
