// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust USB HID 1.11 Report Descriptor parser & bitfield extractor (`#![no_std]`, zero-heap).
//!
//! Decodes USB HID 1.11 Main (`Input`, `Output`, `Feature`, `Collection`, `EndCollection`),
//! Global (`UsagePage`, `LogicalMin`, `LogicalMax`, `ReportSize`, `ReportCount`, `ReportId`,
//! `Push`, `Pop`), and Local (`Usage`, `UsageMin`, `UsageMax`) items with bounded stack depth,
//! extracting bit-accurate [`HidField`] layouts into [`HidReportLayout`] and providing a
//! bounds-checked signed/unsigned [`extract_field_value`] reader.
//!
//! Pure, dependency-free `#![no_std]` logic so host tests run directly via
//! `rustc --edition=2021 --test servers/sexusb/src/hid_descriptor.rs`.

#![cfg_attr(not(test), allow(dead_code))]

/// Maximum nesting depth for Global `Push` / `Pop` stack.
pub const MAX_GLOBAL_STACK: usize = 8;

/// Maximum nesting depth for `Collection` / `EndCollection`.
pub const MAX_COLLECTION_DEPTH: usize = 8;

/// Maximum queued Local `Usage` declarations per Main item.
pub const MAX_LOCAL_USAGES: usize = 64;

/// Maximum extracted [`HidField`] entries in a single [`HidReportLayout`].
pub const MAX_FIELDS: usize = 128;

/// Maximum distinct `(ReportKind, report_id)` bit-offset trackers.
pub const MAX_REPORT_TRACKERS: usize = 32;

/// Report direction / category for Main data items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportKind {
    Input,
    Output,
    Feature,
}

/// Decoded flags from a Main `Input` / `Output` / `Feature` item (HID 1.11 §6.2.2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemFlags {
    pub raw: u32,
}

impl ItemFlags {
    pub const fn new(raw: u32) -> Self {
        Self { raw }
    }

    /// Bit 0: `true` = Constant (padding), `false` = Data.
    pub const fn is_constant(self) -> bool {
        (self.raw & (1 << 0)) != 0
    }

    /// Bit 1: `true` = Variable, `false` = Array.
    pub const fn is_variable(self) -> bool {
        (self.raw & (1 << 1)) != 0
    }

    /// Bit 2: `true` = Relative, `false` = Absolute.
    pub const fn is_relative(self) -> bool {
        (self.raw & (1 << 2)) != 0
    }

    /// Bit 3: `true` = Wrap.
    pub const fn is_wrap(self) -> bool {
        (self.raw & (1 << 3)) != 0
    }

    /// Bit 6: `true` = Null state.
    pub const fn has_null_state(self) -> bool {
        (self.raw & (1 << 6)) != 0
    }
}

/// One extracted data field inside a HID report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidField {
    pub kind: ReportKind,
    /// Report ID (`0` when the descriptor does not use Report IDs).
    pub report_id: u8,
    /// Global Usage Page (e.g. `0x01` Generic Desktop, `0x07` Keyboard, `0x09` Button).
    pub usage_page: u16,
    /// Resolved usage for this field (for Variable items) or `usage_min` (for Array items).
    pub usage: u32,
    pub usage_min: u32,
    pub usage_max: u32,
    /// Bit offset within the report payload (excluding any leading Report ID byte).
    pub bit_offset: u16,
    /// Field width in bits (`1..=32`).
    pub bit_size: u8,
    pub logical_min: i32,
    pub logical_max: i32,
    pub flags: ItemFlags,
    /// Collection nesting depth at which this field was declared.
    pub collection_depth: u8,
    /// Top-level Application collection usage page (if declared).
    pub app_usage_page: u16,
    /// Top-level Application collection usage (if declared).
    pub app_usage: u16,
}

impl HidField {
    const fn empty() -> Self {
        Self {
            kind: ReportKind::Input,
            report_id: 0,
            usage_page: 0,
            usage: 0,
            usage_min: 0,
            usage_max: 0,
            bit_offset: 0,
            bit_size: 0,
            logical_min: 0,
            logical_max: 0,
            flags: ItemFlags::new(0),
            collection_depth: 0,
            app_usage_page: 0,
            app_usage: 0,
        }
    }

    /// Per HID 1.11 §6.2.2.7, a field is signed iff `logical_min < 0`.
    pub const fn is_signed(&self) -> bool {
        self.logical_min < 0
    }
}

/// Bit-length entry for one `(ReportKind, report_id)` pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReportBitLen {
    kind: ReportKind,
    report_id: u8,
    bits: u16,
}

impl ReportBitLen {
    const fn empty() -> Self {
        Self {
            kind: ReportKind::Input,
            report_id: 0,
            bits: 0,
        }
    }
}

/// Parsed layout of all Input, Output, and Feature fields in a HID Report Descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidReportLayout {
    fields: [HidField; MAX_FIELDS],
    field_count: usize,
    report_lens: [ReportBitLen; MAX_REPORT_TRACKERS],
    report_len_count: usize,
    pub uses_report_ids: bool,
    pub application_usage_page: u16,
    pub application_usage: u16,
}

impl HidReportLayout {
    const fn new() -> Self {
        Self {
            fields: [HidField::empty(); MAX_FIELDS],
            field_count: 0,
            report_lens: [ReportBitLen::empty(); MAX_REPORT_TRACKERS],
            report_len_count: 0,
            uses_report_ids: false,
            application_usage_page: 0,
            application_usage: 0,
        }
    }

    /// Slice of all extracted non-constant data fields.
    pub fn fields(&self) -> &[HidField] {
        &self.fields[..self.field_count]
    }

    /// Number of extracted fields.
    pub const fn field_count(&self) -> usize {
        self.field_count
    }

    /// Find the first field matching `(kind, report_id, usage_page, usage)`.
    pub fn find_field(
        &self,
        kind: ReportKind,
        report_id: u8,
        usage_page: u16,
        usage: u32,
    ) -> Option<&HidField> {
        self.fields().iter().find(|f| {
            f.kind == kind
                && f.report_id == report_id
                && f.usage_page == usage_page
                && f.usage == usage
        })
    }

    /// Total payload bit length for `(kind, report_id)` (excluding any Report ID byte).
    pub fn report_bit_len(&self, kind: ReportKind, report_id: u8) -> u16 {
        for entry in &self.report_lens[..self.report_len_count] {
            if entry.kind == kind && entry.report_id == report_id {
                return entry.bits;
            }
        }
        0
    }

    /// Total wire byte length for `(kind, report_id)`, including the 1-byte Report ID
    /// prefix when `self.uses_report_ids && report_id != 0`.
    pub fn report_byte_len(&self, kind: ReportKind, report_id: u8) -> u16 {
        let bits = self.report_bit_len(kind, report_id);
        if bits == 0 {
            return 0;
        }
        let payload_bytes = bits.div_ceil(8);
        if self.uses_report_ids && report_id != 0 {
            payload_bytes.saturating_add(1)
        } else {
            payload_bytes
        }
    }

    fn get_or_insert_bit_offset(
        &mut self,
        kind: ReportKind,
        report_id: u8,
    ) -> Result<&mut u16, HidParseError> {
        for i in 0..self.report_len_count {
            if self.report_lens[i].kind == kind && self.report_lens[i].report_id == report_id {
                return Ok(&mut self.report_lens[i].bits);
            }
        }
        if self.report_len_count >= MAX_REPORT_TRACKERS {
            return Err(HidParseError::ReportTableOverflow);
        }
        let idx = self.report_len_count;
        self.report_lens[idx] = ReportBitLen {
            kind,
            report_id,
            bits: 0,
        };
        self.report_len_count += 1;
        Ok(&mut self.report_lens[idx].bits)
    }

    fn push_field(&mut self, field: HidField) -> Result<(), HidParseError> {
        if self.field_count >= MAX_FIELDS {
            return Err(HidParseError::FieldTableOverflow);
        }
        self.fields[self.field_count] = field;
        self.field_count += 1;
        Ok(())
    }
}

/// Errors returned by [`parse_hid_report_descriptor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidParseError {
    EmptyDescriptor,
    TruncatedItem { offset: usize },
    GlobalStackOverflow,
    GlobalStackUnderflow,
    CollectionStackOverflow,
    CollectionStackUnderflow,
    UnclosedCollection { remaining: usize },
    FieldTableOverflow,
    InvalidFieldGeometry,
    ReportTableOverflow,
}

#[derive(Clone, Copy, Debug, Default)]
struct GlobalState {
    usage_page: u16,
    logical_min: i32,
    logical_max: i32,
    report_size: u32,
    report_count: u32,
    report_id: u8,
}

#[derive(Clone, Copy, Debug)]
struct LocalState {
    usages: [u32; MAX_LOCAL_USAGES],
    usage_count: usize,
    usage_min: Option<u32>,
    usage_max: Option<u32>,
}

impl LocalState {
    const fn new() -> Self {
        Self {
            usages: [0; MAX_LOCAL_USAGES],
            usage_count: 0,
            usage_min: None,
            usage_max: None,
        }
    }

    fn clear(&mut self) {
        self.usage_count = 0;
        self.usage_min = None;
        self.usage_max = None;
    }

    fn push_usage(&mut self, usage: u32) {
        if self.usage_count < MAX_LOCAL_USAGES {
            self.usages[self.usage_count] = usage;
            self.usage_count += 1;
        }
    }

    /// Resolve the usage for the `idx`-th field in a Main item.
    fn resolve_usage(&self, idx: usize) -> (u32, u32, u32) {
        if let (Some(umin), Some(umax)) = (self.usage_min, self.usage_max) {
            let u = umin.saturating_add(idx as u32).min(umax);
            (u, umin, umax)
        } else if self.usage_count > 0 {
            // Per HID 1.11 §6.2.2.8, if fewer usages than report_count are listed,
            // the last listed usage repeats for remaining fields.
            let u = if idx < self.usage_count {
                self.usages[idx]
            } else {
                self.usages[self.usage_count - 1]
            };
            (u, u, u)
        } else {
            (0, 0, 0)
        }
    }
}

/// Sign-extend a 0/1/2/4-byte HID item payload into `i32`.
#[inline]
fn decode_signed(raw: u32, len: usize) -> i32 {
    match len {
        0 => 0,
        1 => (raw as u8 as i8) as i32,
        2 => (raw as u16 as i16) as i32,
        _ => raw as i32,
    }
}

/// Parse a raw USB HID 1.11 Report Descriptor into a [`HidReportLayout`].
pub fn parse_hid_report_descriptor(desc: &[u8]) -> Result<HidReportLayout, HidParseError> {
    if desc.is_empty() {
        return Err(HidParseError::EmptyDescriptor);
    }

    let mut layout = HidReportLayout::new();
    let mut global = GlobalState::default();
    let mut global_stack = [GlobalState::default(); MAX_GLOBAL_STACK];
    let mut global_sp = 0usize;

    let mut local = LocalState::new();
    let mut collection_depth = 0usize;
    let mut current_app_page: u16 = 0;
    let mut current_app_usage: u16 = 0;

    let mut i = 0usize;
    while i < desc.len() {
        let item_offset = i;
        let prefix = desc[i];

        // Long item format (HID 1.11 §6.2.2.3): 0xFE, bDataSize, bLongItemTag, data[bDataSize]
        if prefix == 0xFE {
            if i + 2 >= desc.len() {
                return Err(HidParseError::TruncatedItem { offset: item_offset });
            }
            let data_len = desc[i + 1] as usize;
            let next = i
                .checked_add(3)
                .and_then(|v| v.checked_add(data_len))
                .ok_or(HidParseError::TruncatedItem { offset: item_offset })?;
            if next > desc.len() {
                return Err(HidParseError::TruncatedItem { offset: item_offset });
            }
            i = next;
            continue;
        }

        // Short item format (HID 1.11 §6.2.2.2):
        // bits 1:0 = bSize (0->0, 1->1, 2->2, 3->4 bytes)
        // bits 3:2 = bType (0=Main, 1=Global, 2=Local, 3=Reserved)
        // bits 7:4 = bTag
        let data_len = match prefix & 0x03 {
            3 => 4usize,
            n => n as usize,
        };
        let next = i
            .checked_add(1 + data_len)
            .ok_or(HidParseError::TruncatedItem { offset: item_offset })?;
        if next > desc.len() {
            return Err(HidParseError::TruncatedItem { offset: item_offset });
        }

        let mut raw = 0u32;
        for b in (0..data_len).rev() {
            raw = (raw << 8) | (desc[i + 1 + b] as u32);
        }
        let signed = decode_signed(raw, data_len);
        let item_type = (prefix >> 2) & 0x03;
        let tag = prefix >> 4;
        i = next;

        match (item_type, tag) {
            // --- Global items (bType = 1) ---
            (1, 0x0) => global.usage_page = (raw & 0xFFFF) as u16,
            (1, 0x1) => global.logical_min = signed,
            (1, 0x2) => {
                // Handle common real-world descriptors where LogicalMin >= 0 and
                // LogicalMax is encoded as an unsigned 1- or 2-byte value (e.g. 0x25, 0xFF).
                global.logical_max = if global.logical_min >= 0 && signed < 0 && data_len < 4 {
                    raw as i32
                } else {
                    signed
                };
            }
            (1, 0x7) => global.report_size = raw,
            (1, 0x8) => {
                global.report_id = (raw & 0xFF) as u8;
                if global.report_id != 0 {
                    layout.uses_report_ids = true;
                }
            }
            (1, 0x9) => global.report_count = raw,
            (1, 0xA) => {
                // Push
                if global_sp >= MAX_GLOBAL_STACK {
                    return Err(HidParseError::GlobalStackOverflow);
                }
                global_stack[global_sp] = global;
                global_sp += 1;
            }
            (1, 0xB) => {
                // Pop
                if global_sp == 0 {
                    return Err(HidParseError::GlobalStackUnderflow);
                }
                global_sp -= 1;
                global = global_stack[global_sp];
            }

            // --- Local items (bType = 2) ---
            (2, 0x0) => local.push_usage(raw),
            (2, 0x1) => local.usage_min = Some(raw),
            (2, 0x2) => local.usage_max = Some(raw),

            // --- Main items (bType = 0) ---
            (0, 0xA) => {
                // Collection
                if collection_depth >= MAX_COLLECTION_DEPTH {
                    return Err(HidParseError::CollectionStackOverflow);
                }
                if collection_depth == 0 && (raw & 0xFF) == 0x01 {
                    // Application collection
                    current_app_page = global.usage_page;
                    current_app_usage = if local.usage_count > 0 {
                        (local.usages[0] & 0xFFFF) as u16
                    } else {
                        0
                    };
                    if layout.application_usage_page == 0 && layout.application_usage == 0 {
                        layout.application_usage_page = current_app_page;
                        layout.application_usage = current_app_usage;
                    }
                }
                collection_depth += 1;
                local.clear();
            }
            (0, 0xC) => {
                // End Collection
                if collection_depth == 0 {
                    return Err(HidParseError::CollectionStackUnderflow);
                }
                collection_depth -= 1;
                if collection_depth == 0 {
                    current_app_page = 0;
                    current_app_usage = 0;
                }
                local.clear();
            }
            (0, 0x8) | (0, 0x9) | (0, 0xB) => {
                let kind = match tag {
                    0x8 => ReportKind::Input,
                    0x9 => ReportKind::Output,
                    _ => ReportKind::Feature,
                };
                let flags = ItemFlags::new(raw);

                // Validate total bit count to prevent overflow.
                let total_bits = global
                    .report_size
                    .checked_mul(global.report_count)
                    .ok_or(HidParseError::InvalidFieldGeometry)?;
                if total_bits > u16::MAX as u32 {
                    return Err(HidParseError::InvalidFieldGeometry);
                }

                let start_bit = {
                    let bit_slot = layout.get_or_insert_bit_offset(kind, global.report_id)?;
                    let start = *bit_slot;
                    *bit_slot = start
                        .checked_add(total_bits as u16)
                        .ok_or(HidParseError::InvalidFieldGeometry)?;
                    start
                };

                // Constant items are padding: advance bit offset, do not emit data fields.
                if !flags.is_constant() && global.report_count > 0 {
                    if global.report_size == 0 || global.report_size > 32 {
                        return Err(HidParseError::InvalidFieldGeometry);
                    }
                    let count = global.report_count as usize;
                    let size = global.report_size as u8;
                    for idx in 0..count {
                        let (usage, umin, umax) = if flags.is_variable() {
                            local.resolve_usage(idx)
                        } else {
                            // Array items share the full usage range across each element slot.
                            let (_, lo, hi) = local.resolve_usage(0);
                            (lo, lo, hi)
                        };
                        let field_bit = start_bit
                            .checked_add((idx as u16).saturating_mul(size as u16))
                            .ok_or(HidParseError::InvalidFieldGeometry)?;
                        layout.push_field(HidField {
                            kind,
                            report_id: global.report_id,
                            usage_page: global.usage_page,
                            usage,
                            usage_min: umin,
                            usage_max: umax,
                            bit_offset: field_bit,
                            bit_size: size,
                            logical_min: global.logical_min,
                            logical_max: global.logical_max,
                            flags,
                            collection_depth: collection_depth as u8,
                            app_usage_page: current_app_page,
                            app_usage: current_app_usage,
                        })?;
                    }
                }
                local.clear();
            }

            // Other valid Global/Local/Main tags are safely ignored.
            _ => {}
        }
    }

    if collection_depth != 0 {
        return Err(HidParseError::UnclosedCollection {
            remaining: collection_depth,
        });
    }

    Ok(layout)
}

/// Safely extract a signed or unsigned integer field value from a raw HID report buffer.
///
/// - If `has_report_id` is `true`, verifies that `report[0] == field.report_id` and
///   extracts bits from `&report[1..]`.
/// - If `has_report_id` is `false`, extracts bits directly from `report`.
/// - Returns `None` if the report ID mismatches, `field.bit_size` is not in `1..=32`,
///   or the bit range exceeds the buffer length.
pub fn extract_field_value(report: &[u8], field: &HidField, has_report_id: bool) -> Option<i32> {
    if field.bit_size == 0 || field.bit_size > 32 {
        return None;
    }
    let payload = if has_report_id && field.report_id != 0 {
        if report.first().copied() != Some(field.report_id) {
            return None;
        }
        &report[1..]
    } else {
        report
    };

    let start_bit = field.bit_offset as usize;
    let width = field.bit_size as usize;
    let end_bit = start_bit.checked_add(width)?;
    if end_bit > payload.len().saturating_mul(8) {
        return None;
    }

    let mut raw: u32 = 0;
    for bit_idx in 0..width {
        let abs_bit = start_bit + bit_idx;
        let byte = payload[abs_bit / 8];
        if (byte & (1u8 << (abs_bit % 8))) != 0 {
            raw |= 1u32 << bit_idx;
        }
    }

    if field.is_signed() && width < 32 {
        let sign_bit = 1u32 << (width - 1);
        if (raw & sign_bit) != 0 {
            let mask = !0u32 << width;
            return Some((raw | mask) as i32);
        }
    }

    Some(raw as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Standard 3-button + wheel USB HID Mouse descriptor.
    const MOUSE_DESC: &[u8] = &[
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x02, // Usage (Mouse)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x01, //   Usage (Pointer)
        0xA1, 0x00, //   Collection (Physical)
        0x05, 0x09, //     Usage Page (Button)
        0x19, 0x01, //     Usage Minimum (1)
        0x29, 0x03, //     Usage Maximum (3)
        0x15, 0x00, //     Logical Minimum (0)
        0x25, 0x01, //     Logical Maximum (1)
        0x95, 0x03, //     Report Count (3)
        0x75, 0x01, //     Report Size (1)
        0x81, 0x02, //     Input (Data, Var, Abs)
        0x95, 0x01, //     Report Count (1)
        0x75, 0x05, //     Report Size (5)
        0x81, 0x03, //     Input (Const, Var, Abs) - 5-bit padding
        0x05, 0x01, //     Usage Page (Generic Desktop)
        0x09, 0x30, //     Usage (X)
        0x09, 0x31, //     Usage (Y)
        0x09, 0x38, //     Usage (Wheel)
        0x15, 0x81, //     Logical Minimum (-127)
        0x25, 0x7F, //     Logical Maximum (127)
        0x75, 0x08, //     Report Size (8)
        0x95, 0x03, //     Report Count (3)
        0x81, 0x06, //     Input (Data, Var, Rel)
        0xC0, //           End Collection (Physical)
        0xC0, //         End Collection (Application)
    ];

    /// Standard USB HID Boot Keyboard descriptor (modifiers + reserved + LEDs + 6-key array).
    const KEYBOARD_DESC: &[u8] = &[
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x06, // Usage (Keyboard)
        0xA1, 0x01, // Collection (Application)
        0x05, 0x07, //   Usage Page (Keyboard/Keypad)
        0x19, 0xE0, //   Usage Minimum (224 - Left Control)
        0x29, 0xE7, //   Usage Maximum (231 - Right GUI)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0x01, //   Logical Maximum (1)
        0x75, 0x01, //   Report Size (1)
        0x95, 0x08, //   Report Count (8)
        0x81, 0x02, //   Input (Data, Var, Abs) - 8 modifier bits
        0x95, 0x01, //   Report Count (1)
        0x75, 0x08, //   Report Size (8)
        0x81, 0x01, //   Input (Const) - 1 reserved byte
        0x95, 0x05, //   Report Count (5)
        0x75, 0x01, //   Report Size (1)
        0x05, 0x08, //   Usage Page (LEDs)
        0x19, 0x01, //   Usage Minimum (1 - Num Lock)
        0x29, 0x05, //   Usage Maximum (5 - Kana)
        0x91, 0x02, //   Output (Data, Var, Abs) - 5 LEDs
        0x95, 0x01, //   Report Count (1)
        0x75, 0x03, //   Report Size (3)
        0x91, 0x01, //   Output (Const) - 3-bit LED padding
        0x95, 0x06, //   Report Count (6)
        0x75, 0x08, //   Report Size (8)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0x65, //   Logical Maximum (101)
        0x05, 0x07, //   Usage Page (Keyboard/Keypad)
        0x19, 0x00, //   Usage Minimum (0)
        0x29, 0x65, //   Usage Maximum (101)
        0x81, 0x00, //   Input (Data, Array) - 6 key slots
        0xC0, //         End Collection
    ];

    /// Gamepad descriptor with Report ID, Push/Pop, 12-bit signed sticks, 4-bit hat, and 4 buttons.
    const GAMEPAD_DESC: &[u8] = &[
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x05, // Usage (Game Pad)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x02, //   Report ID (2)
        0xA4, //         Push (saves Usage Page = Generic Desktop, Report ID = 2)
        0x05, 0x09, //   Usage Page (Button)
        0x19, 0x01, //   Usage Minimum (1)
        0x29, 0x04, //   Usage Maximum (4)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0x01, //   Logical Maximum (1)
        0x75, 0x01, //   Report Size (1)
        0x95, 0x04, //   Report Count (4)
        0x81, 0x02, //   Input (Data, Var, Abs) - bits 0..4
        0xB4, //         Pop (restores Usage Page = Generic Desktop, Report ID = 2)
        0x09, 0x39, //   Usage (Hat switch)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0x07, //   Logical Maximum (7)
        0x75, 0x04, //   Report Size (4)
        0x95, 0x01, //   Report Count (1)
        0x81, 0x42, //   Input (Data, Var, Abs, Null) - bits 4..8
        0x09, 0x30, //   Usage (X)
        0x09, 0x31, //   Usage (Y)
        0x16, 0x00, 0xF8, // Logical Minimum (-2048)
        0x26, 0xFF, 0x07, // Logical Maximum (2047)
        0x75, 0x0C, //   Report Size (12)
        0x95, 0x02, //   Report Count (2)
        0x81, 0x02, //   Input (Data, Var, Abs) - X: bits 8..20, Y: bits 20..32
        0xC0, //         End Collection
    ];

    #[test]
    fn parse_mouse_descriptor_and_extract_signed_axes() {
        let layout = parse_hid_report_descriptor(MOUSE_DESC).unwrap();
        assert!(!layout.uses_report_ids);
        assert_eq!(layout.application_usage_page, 0x01);
        assert_eq!(layout.application_usage, 0x02); // Mouse
        assert_eq!(layout.report_bit_len(ReportKind::Input, 0), 32);
        assert_eq!(layout.report_byte_len(ReportKind::Input, 0), 4);
        assert_eq!(layout.field_count(), 6); // 3 buttons + X + Y + Wheel

        let btn1 = layout.find_field(ReportKind::Input, 0, 0x09, 1).unwrap();
        let btn2 = layout.find_field(ReportKind::Input, 0, 0x09, 2).unwrap();
        let btn3 = layout.find_field(ReportKind::Input, 0, 0x09, 3).unwrap();
        let x = layout.find_field(ReportKind::Input, 0, 0x01, 0x30).unwrap();
        let y = layout.find_field(ReportKind::Input, 0, 0x01, 0x31).unwrap();
        let wheel = layout.find_field(ReportKind::Input, 0, 0x01, 0x38).unwrap();

        assert_eq!(x.bit_offset, 8);
        assert_eq!(y.bit_offset, 16);
        assert_eq!(wheel.bit_offset, 24);
        assert!(x.is_signed());
        assert!(x.flags.is_relative());

        // Report: btn1 + btn3 pressed (0b101 = 5), X = -12, Y = +45, Wheel = -1
        let report: [u8; 4] = [0x05, (-12i8) as u8, 45u8, (-1i8) as u8];
        assert_eq!(extract_field_value(&report, btn1, false), Some(1));
        assert_eq!(extract_field_value(&report, btn2, false), Some(0));
        assert_eq!(extract_field_value(&report, btn3, false), Some(1));
        assert_eq!(extract_field_value(&report, x, false), Some(-12));
        assert_eq!(extract_field_value(&report, y, false), Some(45));
        assert_eq!(extract_field_value(&report, wheel, false), Some(-1));
    }

    #[test]
    fn parse_keyboard_descriptor_input_and_output_reports() {
        let layout = parse_hid_report_descriptor(KEYBOARD_DESC).unwrap();
        assert_eq!(layout.application_usage, 0x06); // Keyboard
        assert_eq!(layout.report_byte_len(ReportKind::Input, 0), 8);
        assert_eq!(layout.report_byte_len(ReportKind::Output, 0), 1);

        // Left Shift is usage 0xE1 (bit 1 of byte 0).
        let lshift = layout.find_field(ReportKind::Input, 0, 0x07, 0xE1).unwrap();
        assert_eq!(lshift.bit_offset, 1);
        assert_eq!(lshift.bit_size, 1);

        // Caps Lock LED is Output usage page 0x08, usage 2 (bit 1).
        let caps_led = layout.find_field(ReportKind::Output, 0, 0x08, 2).unwrap();
        assert_eq!(caps_led.bit_offset, 1);

        // 6-key rollover array starts at bit 16 (byte 2).
        let array_fields: Vec<&HidField> = layout
            .fields()
            .iter()
            .filter(|f| f.kind == ReportKind::Input && !f.flags.is_variable())
            .collect();
        assert_eq!(array_fields.len(), 6);
        assert_eq!(array_fields[0].bit_offset, 16);
        assert_eq!(array_fields[5].bit_offset, 56);

        let kbd_report: [u8; 8] = [0x02, 0x00, 0x04, 0x1E, 0, 0, 0, 0]; // LShift + 'a' + '1'
        assert_eq!(extract_field_value(&kbd_report, lshift, false), Some(1));
        assert_eq!(extract_field_value(&kbd_report, array_fields[0], false), Some(0x04));
        assert_eq!(extract_field_value(&kbd_report, array_fields[1], false), Some(0x1E));
    }

    #[test]
    fn parse_gamepad_push_pop_report_id_and_12bit_signed_bitfields() {
        let layout = parse_hid_report_descriptor(GAMEPAD_DESC).unwrap();
        assert!(layout.uses_report_ids);
        assert_eq!(layout.application_usage, 0x05); // Game Pad
        assert_eq!(layout.report_bit_len(ReportKind::Input, 2), 32);
        // 4 payload bytes + 1 Report ID byte = 5 bytes on the wire.
        assert_eq!(layout.report_byte_len(ReportKind::Input, 2), 5);

        let hat = layout.find_field(ReportKind::Input, 2, 0x01, 0x39).unwrap();
        let x = layout.find_field(ReportKind::Input, 2, 0x01, 0x30).unwrap();
        let y = layout.find_field(ReportKind::Input, 2, 0x01, 0x31).unwrap();
        assert_eq!(hat.bit_offset, 4);
        assert_eq!(hat.bit_size, 4);
        assert!(hat.flags.has_null_state());
        assert_eq!(x.bit_offset, 8);
        assert_eq!(x.bit_size, 12);
        assert_eq!(y.bit_offset, 20);
        assert_eq!(y.bit_size, 12);

        // Construct payload:
        // buttons = 0b1010 (10), hat = 5 -> byte 0 = 0x5A
        // X = -500 (12-bit two's complement = 0xE0C)
        // Y = +1023 (12-bit = 0x3FF)
        // Packed 24 bits for X(low 12) + Y(high 12): (0x3FF << 12) | 0xE0C = 0x3FFE0C
        // Little-endian bytes: 0x0C, 0xFE, 0x3F
        let report: [u8; 5] = [0x02, 0x5A, 0x0C, 0xFE, 0x3F];
        assert_eq!(extract_field_value(&report, hat, true), Some(5));
        assert_eq!(extract_field_value(&report, x, true), Some(-500));
        assert_eq!(extract_field_value(&report, y, true), Some(1023));

        // Wrong report ID returns None.
        let wrong_id: [u8; 5] = [0x03, 0x5A, 0x0C, 0xFE, 0x3F];
        assert_eq!(extract_field_value(&wrong_id, x, true), None);

        // Truncated report buffer returns None instead of panicking.
        assert_eq!(extract_field_value(&report[..3], y, true), None);
    }

    #[test]
    fn malformed_and_truncated_descriptors_return_errors_safely() {
        assert_eq!(
            parse_hid_report_descriptor(&[]),
            Err(HidParseError::EmptyDescriptor)
        );
        // Truncated 2-byte short item (bSize=2, only 1 byte follows)
        assert_eq!(
            parse_hid_report_descriptor(&[0x16, 0x00]),
            Err(HidParseError::TruncatedItem { offset: 0 })
        );
        // Truncated long item (0xFE, len=10, missing payload)
        assert_eq!(
            parse_hid_report_descriptor(&[0xFE, 0x0A, 0x01, 0x00]),
            Err(HidParseError::TruncatedItem { offset: 0 })
        );
        // Pop without Push
        assert_eq!(
            parse_hid_report_descriptor(&[0xB4]),
            Err(HidParseError::GlobalStackUnderflow)
        );
        // Push overflow (> MAX_GLOBAL_STACK = 8)
        assert_eq!(
            parse_hid_report_descriptor(&[0xA4; MAX_GLOBAL_STACK + 1]),
            Err(HidParseError::GlobalStackOverflow)
        );
        // EndCollection without Collection
        assert_eq!(
            parse_hid_report_descriptor(&[0xC0]),
            Err(HidParseError::CollectionStackUnderflow)
        );
        // Unclosed Collection
        assert_eq!(
            parse_hid_report_descriptor(&[0xA1, 0x01]),
            Err(HidParseError::UnclosedCollection { remaining: 1 })
        );
        // Invalid field geometry (ReportSize = 64 for a non-constant Data item)
        assert_eq!(
            parse_hid_report_descriptor(&[0x75, 0x40, 0x95, 0x01, 0x81, 0x02]),
            Err(HidParseError::InvalidFieldGeometry)
        );
    }
}
