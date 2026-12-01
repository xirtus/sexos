// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Firmware-described digital paths in NVIDIA's Device Control Block 4.x.
//! Parses only the cached first PCI ROM image. A path describes board wiring;
//! GA104 can sample an internal hotplug GPIO without selecting a head.
extern crate alloc;

use alloc::vec::Vec;
use crate::{rd16, rd32, vbios::Vbios, Error, Mmio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigitalPath {
    pub dcb_index: u8,
    pub output_type: u8,
    pub connector_index: u8,
    pub connector_type: u8,
    pub edid_port: u8,
    /// Board-declared internal hotplug GPIO, if unambiguous and decodable.
    pub hpd_gpio: Option<HpdGpio>,
    pub possible_heads: u8,
    /// Version 4.1 digital paths specify pad macros and pad links here.
    /// Version 4.0 uses output resources and sublinks.
    pub assignment_mask: u8,
    pub link_mask: u8,
    pub hdmi_enabled: bool,
}

impl DigitalPath {
    /// Physical HDMI connector with a board-described TMDS path.
    pub fn is_hdmi_tmds(self) -> bool {
        self.hdmi_enabled && self.output_type == 0x02
            && matches!(self.connector_type, 0x60 | 0x61 | 0x63)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HpdGpio {
    pin: u8,
    active_high: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HpdSample {
    pub register: u32,
    pub raw: u32,
    pub asserted: Option<bool>,
}

impl HpdGpio {
    pub fn pin(self) -> u8 { self.pin }

    /// GA104 uses Nouveau's ga102_gpio_sense register and input bit.
    pub fn sample_ga104(self, mmio: &mut impl Mmio) -> HpdSample {
        let register = 0x021200 + u32::from(self.pin) * 4;
        let raw = mmio.read(register);
        let asserted = (raw != u32::MAX).then_some((raw & (1 << 14) != 0) == self.active_high);
        HpdSample { register, raw, asserted }
    }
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

// Nouveau connEp, nvkm_conn_new and dcb_gpio_parse. XPIO and ambiguous
// descriptors are deliberately outside this internal-GPIO diagnostic.
fn hpd_gpio(image: &[u8], dcb: &[u8], connector: &[u8]) -> Option<HpdGpio> {
    let mut mask = (connector[1] >> 4) & 3;
    if connector.len() >= 4 {
        mask |= ((connector[2] & 3) << 2) | ((connector[3] & 7) << 4);
    }
    if !mask.is_power_of_two() { return None; }
    let tag = [0x07,0x08,0x51,0x52,0x5e,0x5f,0x60][mask.trailing_zeros() as usize];
    let ptr = rd16(dcb, 0x0a).filter(|p| *p != 0)?;
    let gpio = image.get(usize::from(ptr)..)?;
    let (stride, line_mask) = match gpio.first()? {
        0x40 => (4, 0x1f), 0x41 => (5, 0x3f), _ => return None,
    };
    let mut matches = records(gpio,4,stride).ok()?.filter(|entry| entry[1] == tag);
    let entry = matches.next()?;
    let pin = entry[0] & line_mask;
    // Nouveau dcb_gpio_parse + nvkm_gpio_get compare the input level to log[1] bit 0.
    let active_high = match stride {
        4 => entry[3] & (1 << 5) != 0,
        _ => entry[4] & (1 << 6) != 0,
    };
    matches.next().is_none().then_some(HpdGpio { pin, active_high })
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
                hpd_gpio: hpd_gpio(image, table, connector),
                edid_port: ((word >> 4) & 0xf) as u8, possible_heads: ((word >> 8) & 0xf) as u8,
                assignment_mask: ((word >> 24) & 0xf) as u8, link_mask: ((conf >> 4) & 3) as u8,
                hdmi_enabled: conf & (1 << 17) != 0,
            });
        }
        Ok(DigitalTopology { dcb_version: version, paths })
    }
}
