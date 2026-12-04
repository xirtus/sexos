// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The board's display wiring, from the video BIOS (slice A4).
//!
//! UEFI publishes each GPU's VBIOS image in the ACPI VFCT table; BOOT copies
//! the one for the leased Radeon into Display. Inside it the AtomBIOS data
//! tables say what the board wires to each PHY: the display object table
//! lists every connector (eDP, HDMI, DisplayPort, USB-C) with its encoder
//! (UNIPHY A..F = DIG transmitter), and records that name its hot-plug pin
//! and DDC/AUX line through the GPIO pin table.
//!
//! Layouts from AMD's MIT-licensed `atomfirmware.h` and `displayobject.h`.
//! Every read is bounds-checked; a damaged image yields an error, never a panic.

/// "VFCT": the ACPI table carrying VBIOS images.
pub const VFCT_SIGNATURE: &[u8; 4] = b"VFCT";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VbiosError { Short, NoImage, NotRom, NotAtom, NoTable(&'static str), Revision(u8, u8), Malformed }

fn u8_at(b: &[u8], o: usize) -> Result<u8, VbiosError> { b.get(o).copied().ok_or(VbiosError::Short) }
fn u16_at(b: &[u8], o: usize) -> Result<u16, VbiosError> {
    Ok(u16::from_le_bytes(b.get(o..o.checked_add(2).ok_or(VbiosError::Short)?).ok_or(VbiosError::Short)?.try_into().unwrap()))
}
fn u32_at(b: &[u8], o: usize) -> Result<u32, VbiosError> {
    Ok(u32::from_le_bytes(b.get(o..o.checked_add(4).ok_or(VbiosError::Short)?).ok_or(VbiosError::Short)?.try_into().unwrap()))
}

/// VFCT: ACPI header (36), table UUID (16), VBIOS image offset, Lib1 offset, 4 reserved
/// dwords; then images, each behind a 28-byte header (PCI bus, device, function as
/// dwords, vendor, device, subsystem vendor, subsystem, revision, image length).
const VFCT_IMAGE_OFFSET: usize = 52;
const VFCT_IMAGE_HEADER: usize = 28;

/// The byte range inside a VFCT table of the image for PCI `bus:dev.func`
/// `vendor:device`. A bus/dev/func of `u32::MAX` matches any (single-GPU boards).
pub fn vfct_image(t: &[u8], bus: u32, dev: u32, func: u32, vendor: u16, device: u16) -> Result<core::ops::Range<usize>, VbiosError> {
    if t.get(0..4) != Some(VFCT_SIGNATURE) { return Err(VbiosError::NoImage); }
    let len = (u32_at(t, 4)? as usize).min(t.len());
    let mut at = u32_at(t, VFCT_IMAGE_OFFSET)? as usize;
    for _ in 0..16 {
        if at.checked_add(VFCT_IMAGE_HEADER).map_or(true, |e| e > len) { break; }
        let (b, d, f) = (u32_at(t, at)?, u32_at(t, at + 4)?, u32_at(t, at + 8)?);
        let (v, id) = (u16_at(t, at + 12)?, u16_at(t, at + 14)?);
        let size = u32_at(t, at + 24)? as usize;
        let start = at + VFCT_IMAGE_HEADER;
        let end = start.checked_add(size).ok_or(VbiosError::Malformed)?;
        if end > len { return Err(VbiosError::Malformed); }
        // amdgpu (`amdgpu_acpi_vfct_bios`) steps over an empty entry to the next.
        if size == 0 { at = end; continue; }
        let here = |want: u32, got: u32| want == u32::MAX || want == got;
        if v == vendor && id == device && here(bus, b) && here(dev, d) && here(func, f) { return Ok(start..end); }
        at = end;
    }
    Err(VbiosError::NoImage)
}

/// The AtomBIOS image and where its data tables are.
#[derive(Clone, Copy, Debug)]
pub struct Rom<'a> { pub bytes: &'a [u8], master_data: usize, master_commands: usize }

/// Master data table entries SexOS reads (u16 indexes after the 4-byte header).
const DT_FIRMWARE_INFO: usize = 4;
const DT_LCD_INFO: usize = 6;
const DT_GPIO_PIN_LUT: usize = 12;
const DT_DISPLAY_OBJECT_INFO: usize = 22;

impl<'a> Rom<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Rom<'a>, VbiosError> {
        if bytes.get(0..2) != Some(&[0x55, 0xAA]) { return Err(VbiosError::NotRom); }
        let header = u16_at(bytes, 0x48)? as usize;
        if bytes.get(header + 4..header + 8) != Some(b"ATOM") { return Err(VbiosError::NotAtom); }
        // ROM header: master command table offset at +0x1E, master data table at +0x20.
        let master_commands = u16_at(bytes, header + 0x1E)? as usize;
        let master_data = u16_at(bytes, header + 0x20)? as usize;
        u16_at(bytes, master_data)?;
        Ok(Rom { bytes, master_data, master_commands })
    }
    /// A data table's offset in the image and its (format, content) revision.
    pub fn table(&self, index: usize, name: &'static str) -> Result<(usize, u8, u8), VbiosError> {
        let at = u16_at(self.bytes, self.master_data + 4 + index * 2)? as usize;
        if at == 0 { return Err(VbiosError::NoTable(name)); }
        let size = u16_at(self.bytes, at)? as usize;
        if size < 4 || at + size > self.bytes.len() { return Err(VbiosError::Malformed); }
        Ok((at, u8_at(self.bytes, at + 2)?, u8_at(self.bytes, at + 3)?))
    }
    /// (master command table, master data table) offsets, for the interpreter.
    pub fn master_tables(&self) -> (usize, usize) { (self.master_commands, self.master_data) }
    pub fn has_firmware_info(&self) -> bool { self.table(DT_FIRMWARE_INFO, "firmwareinfo").is_ok() }
    pub fn has_lcd_info(&self) -> bool { self.table(DT_LCD_INFO, "lcd_info").is_ok() }

    /// One GPIO pin by its id: (register dword index, bit shift).
    pub fn gpio_pin(&self, id: u8) -> Result<(u32, u8), VbiosError> {
        let (at, _, _) = self.table(DT_GPIO_PIN_LUT, "gpio_pin_lut")?;
        let size = u16_at(self.bytes, at)? as usize;
        let mut o = at + 4;
        while o + 8 <= at + size {
            if u8_at(self.bytes, o + 6)? == id { return Ok((u32_at(self.bytes, o)?, u8_at(self.bytes, o + 4)?)); }
            o += 8;
        }
        Err(VbiosError::NoTable("gpio_pin"))
    }

    /// Every display path the board wires, in the VBIOS's priority order.
    pub fn paths(&self, out: &mut [Path]) -> Result<usize, VbiosError> {
        let (at, frev, crev) = self.table(DT_DISPLAY_OBJECT_INFO, "displayobjectinfo")?;
        if frev != 1 || !(crev == 4 || crev == 5) { return Err(VbiosError::Revision(frev, crev)); }
        let count = u8_at(self.bytes, at + 6)? as usize;
        let mut n = 0;
        for i in 0..count {
            // v1.4 path: object, record offset, encoder, ext encoder, encoder records,
            // ext encoder records, device tag, priority. v1.5: object, record offset,
            // encoder, 3 reserved, device tag, reserved. Both 16 bytes.
            let p = at + 8 + i * 16;
            let object = u16_at(self.bytes, p)?;
            let records = u16_at(self.bytes, p + 2)? as usize;
            let encoder = u16_at(self.bytes, p + 4)?;
            let tag = u16_at(self.bytes, p + 12)?;
            if n == out.len() { break; }
            let mut path = Path { connector: Connector::from_object(object), object, encoder, device_tag: tag,
                transmitter: transmitter(encoder), hpd_pin: None, ddc_pin: None, internal: false, backlight: false, usb_c: false,
                hpd: None, ddc: None };
            self.records(at + records, &mut path)?;
            out[n] = path;
            n += 1;
        }
        Ok(n)
    }

    fn records(&self, mut o: usize, p: &mut Path) -> Result<(), VbiosError> {
        for _ in 0..32 {
            let (kind, size) = (u8_at(self.bytes, o)?, u8_at(self.bytes, o + 1)? as usize);
            if kind == 0xFF || size == 0 { return Ok(()); }
            match kind {
                1 => p.ddc_pin = Some(u8_at(self.bytes, o + 2)?),   // I2C record: i2c id
                2 => p.hpd_pin = Some(u8_at(self.bytes, o + 2)?),   // HPD record: pin id
                3 => { let caps = u16_at(self.bytes, o + 2)?; p.internal |= caps & 1 != 0; p.backlight |= caps & 2 != 0; }
                23 => { let caps = u32_at(self.bytes, o + 2)?; p.internal |= caps & 1 != 0; p.backlight |= caps & 2 != 0; }
                20 => p.usb_c |= u32_at(self.bytes, o + 2)? & 0x100 != 0, // encoder caps: USB-C
                _ => {}
            }
            o += size;
        }
        Err(VbiosError::Malformed)
    }

    /// Paths with their HPD block and DDC/AUX line resolved through the GPIO table
    /// against the registers `seg2` (DCN segment 2 base, dwords) puts them at.
    pub fn wiring(&self, seg2: u32, out: &mut [Path]) -> Result<usize, VbiosError> {
        let n = self.paths(out)?;
        for p in out[..n].iter_mut() {
            if let Some(pin) = p.hpd_pin { p.hpd = self.gpio_pin(pin).ok().and_then(|(reg, shift)| hpd_of(seg2, reg, shift)); }
            if let Some(pin) = p.ddc_pin { p.ddc = self.gpio_pin(pin).ok().and_then(|(reg, _)| ddc_of(seg2, reg)); }
        }
        Ok(n)
    }
}

/// Connector kinds the display object table names (`displayobject.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connector { Edp, Hdmi, DisplayPort, Dvi, Lvds, Other(u8) }
impl Connector {
    pub fn from_object(object: u16) -> Connector {
        if object >> 12 != 3 { return Connector::Other(0); }
        match object as u8 { 6 => Connector::Edp, 3 => Connector::Hdmi, 5 => Connector::DisplayPort,
            1 | 2 => Connector::Dvi, 4 => Connector::Lvds, o => Connector::Other(o) }
    }
    pub fn name(&self) -> &'static str {
        match self { Connector::Edp => "eDP", Connector::Hdmi => "HDMI", Connector::DisplayPort => "DP",
            Connector::Dvi => "DVI", Connector::Lvds => "LVDS", Connector::Other(_) => "other" }
    }
}

/// The DIG transmitter (PHY A = 0 .. F = 5) an internal UNIPHY encoder object names.
pub fn transmitter(encoder: u16) -> Option<u8> {
    let (kind, id, e) = (encoder >> 12, encoder as u8, ((encoder >> 8) & 0xF) as u8);
    (kind == 2 && (1..=3).contains(&id) && (1..=2).contains(&e)).then(|| (id - 1) * 2 + (e - 1))
}

/// DC_GPIO_HPD_A and DC_GPIO_DDCn_A (segment 2 dword offsets, DCN 2.0 to 3.5.1).
pub const DC_GPIO_HPD_A: u32 = 0x28F5;
pub const DC_GPIO_DDC1_A: u32 = 0x28D1;
pub const DC_GPIO_DDC_STRIDE: u32 = 4;

/// HPD block (0-based: HPD1 pin = block 0) from the GPIO register and bit.
pub fn hpd_of(seg2: u32, reg: u32, shift: u8) -> Option<u8> {
    if reg != seg2 + DC_GPIO_HPD_A { return None; }
    // DC_GPIO_HPD_A: HPD1..HPD4 at bits 0, 8, 16, 24; HPD5, HPD6 at 26, 28.
    match shift { 0 => Some(0), 8 => Some(1), 16 => Some(2), 24 => Some(3), 26 => Some(4), 28 => Some(5), _ => None }
}

/// DDC line (0-based: DDC1 = AUX engine 0) from the GPIO register.
pub fn ddc_of(seg2: u32, reg: u32) -> Option<u8> {
    let off = reg.checked_sub(seg2 + DC_GPIO_DDC1_A)?;
    (off % DC_GPIO_DDC_STRIDE == 0 && off / DC_GPIO_DDC_STRIDE < 5).then(|| (off / DC_GPIO_DDC_STRIDE) as u8)
}

/// One connector as the board wires it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path {
    pub connector: Connector,
    pub object: u16,
    pub encoder: u16,
    pub device_tag: u16,
    pub transmitter: Option<u8>,
    pub hpd_pin: Option<u8>,
    pub ddc_pin: Option<u8>,
    /// The built-in panel (connector caps), and whether the GPU drives its backlight.
    pub internal: bool,
    pub backlight: bool,
    pub usb_c: bool,
    /// Resolved HPD block and DDC/AUX line.
    pub hpd: Option<u8>,
    pub ddc: Option<u8>,
}
impl Path {
    pub const EMPTY: Path = Path { connector: Connector::Other(0), object: 0, encoder: 0, device_tag: 0, transmitter: None,
        hpd_pin: None, ddc_pin: None, internal: false, backlight: false, usb_c: false, hpd: None, ddc: None };
    /// eDP, or a connector the board marks internal.
    pub fn is_panel(&self) -> bool { self.connector == Connector::Edp || self.internal }
}
