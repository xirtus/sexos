// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Display-common inventory controls from NVIDIA 535.113.01 ctrl0073system.h
//! and ctrl0073specific.h. Call after display instance memory is registered.
use crate::rm::{Session, CLIENT, CONTROL_HDR, DEVICE};
use crate::{rd32, wr32, wr64, Clock, Error, Mmio};

pub const WRITE_INST_MEM: u32 = 0x2080_0a49;
const DISPLAY_COMMON: u32 = 0x0073_0000;
const NV04_DISPLAY_COMMON: u32 = 0x73;
const GET_SUPPORTED: u32 = 0x0073_0120;
const GET_CONNECT_STATE: u32 = 0x0073_0122;
const GET_EDID_V2: u32 = 0x0073_0245;
const GET_CONNECTOR_DATA: u32 = 0x0073_0250;

/// Encode the R535 internal subdevice control for a planned, held extent.
pub fn instance_memory_params(instance: &crate::display_vram::DisplayInstance) -> [u8; 24] {
    let extent = instance.extent();
    let mut params = [0; 24];
    wr64(&mut params, 0, extent.addr);
    wr64(&mut params, 8, extent.size);
    wr32(&mut params, 16, 2); // ADDR_FBMEM
    wr32(&mut params, 20, 2); // NV_MEMORY_WRITECOMBINED
    params
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Connector {
    pub index: u32,
    pub kind: u32,
    pub location: u32,
}

#[derive(Debug)]
pub struct ConnectorData {
    pub flags: u32,
    pub ddc_partners: u32,
    pub platform: u32,
    entries: [Connector; 4],
    count: usize,
}

impl ConnectorData {
    pub fn entries(&self) -> &[Connector] { &self.entries[..self.count] }
}

fn display_params<const N: usize>(display_id: u32, offset: usize) -> Result<[u8; N], Error> {
    if !display_id.is_power_of_two() { return Err(Error::Gsp("expected one display ID")); }
    let mut params = [0; N];
    wr32(&mut params, offset, display_id);
    Ok(params)
}

impl Session<'_, '_> {
    /// Allocate the display-common object under the driver's already-open device.
    pub fn open_display_common(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        self.alloc(m, c, CLIENT, DEVICE, DISPLAY_COMMON, NV04_DISPLAY_COMMON, &[])
    }

    pub fn supported_display_mask(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<u32, Error> {
        let reply = self.control(m, c, CLIENT, DISPLAY_COMMON, GET_SUPPORTED, &[0; 12])?;
        Ok(rd32(reply, 4).unwrap())
    }

    pub fn display_connected(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32) -> Result<bool, Error> {
        let params = display_params::<16>(id, 8)?;
        let reply = self.control(m, c, CLIENT, DISPLAY_COMMON, GET_CONNECT_STATE, &params)?;
        Ok(rd32(reply, 8).unwrap() & id != 0)
    }

    /// Query a TMDS/HDMI display ID. A disconnected output has no EDID.
    /// R535 reads HDMI through DDC with zero flags; DisplayPort uses AUX.
    pub fn tmds_monitor(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32)
        -> Result<Option<sex_kms::edid::Edid>, Error>
    {
        use sex_kms::edid::{total_len, Edid, EdidError, BLOCK};
        if !self.display_connected(m, c, id)? { return Ok(None); }
        const EDID_HDR: usize = 16;
        const MAX_EDID: usize = 2048;
        let mut frame = [0; CONTROL_HDR + EDID_HDR + MAX_EDID];
        wr32(&mut frame, CONTROL_HDR + 4, id);
        let reply = self.control_frame(m, c, CLIENT, DISPLAY_COMMON, GET_EDID_V2, &mut frame)?;
        let size = rd32(reply, 8).unwrap() as usize;
        let bytes = reply[EDID_HDR..].get(..size).ok_or(Error::Gsp("oversized TMDS EDID"))?;
        if size % BLOCK != 0 || size < total_len(bytes) {
            return Err(Error::Gsp("incomplete TMDS EDID"));
        }
        Edid::parse(bytes).map(Some).map_err(|error| Error::Gsp(match error {
            EdidError::TooShort => "short TMDS EDID",
            EdidError::BadHeader => "invalid TMDS EDID header",
            EdidError::BadChecksum => "invalid TMDS EDID checksum",
        }))
    }

    pub fn connector_data(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32) -> Result<ConnectorData, Error> {
        let params = display_params::<72>(id, 4)?;
        let reply = self.control(m, c, CLIENT, DISPLAY_COMMON, GET_CONNECTOR_DATA, &params)?;
        let count = rd32(reply, 16).unwrap() as usize;
        let mut entries = [Connector::default(); 4];
        let valid = entries.get_mut(..count).ok_or(Error::Gsp("too many display connectors"))?;
        for (entry, record) in valid.iter_mut().zip(reply[20..68].chunks_exact(12)) {
            *entry = Connector {
                index: rd32(record, 0).unwrap(),
                kind: rd32(record, 4).unwrap(),
                location: rd32(record, 8).unwrap(),
            };
        }
        Ok(ConnectorData {
            flags: rd32(reply, 8).unwrap(),
            ddc_partners: rd32(reply, 12).unwrap(),
            platform: rd32(reply, 68).unwrap(),
            entries, count,
        })
    }
}
