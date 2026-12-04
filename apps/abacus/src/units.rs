// SPDX-License-Identifier: GPL-3.0-only
//! Dimension-checked unit converter and programmer bitfield inspector (`#![no_std]`-compatible).
//!
//! Unit conversion syntax: `VALUE FROM to TO`, e.g. `32 F to C`.
//! Temperature conversions include offsets; physical absolute zero is enforced.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Supported physical unit categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitCategory {
    Length,
    Mass,
    Time,
    Temperature,
    Data,
}

#[derive(Clone, Copy)]
struct Unit {
    symbol: &'static str,
    category: UnitCategory,
    scale: f64,
    offset: f64,
}

const UNITS: &[Unit] = &[
    // Length (base: m)
    Unit {
        symbol: "mm",
        category: UnitCategory::Length,
        scale: 0.001,
        offset: 0.,
    },
    Unit {
        symbol: "cm",
        category: UnitCategory::Length,
        scale: 0.01,
        offset: 0.,
    },
    Unit {
        symbol: "m",
        category: UnitCategory::Length,
        scale: 1.,
        offset: 0.,
    },
    Unit {
        symbol: "km",
        category: UnitCategory::Length,
        scale: 1000.,
        offset: 0.,
    },
    Unit {
        symbol: "in",
        category: UnitCategory::Length,
        scale: 0.0254,
        offset: 0.,
    },
    Unit {
        symbol: "ft",
        category: UnitCategory::Length,
        scale: 0.3048,
        offset: 0.,
    },
    Unit {
        symbol: "mi",
        category: UnitCategory::Length,
        scale: 1609.344,
        offset: 0.,
    },
    // Mass (base: kg)
    Unit {
        symbol: "mg",
        category: UnitCategory::Mass,
        scale: 0.000_001,
        offset: 0.,
    },
    Unit {
        symbol: "g",
        category: UnitCategory::Mass,
        scale: 0.001,
        offset: 0.,
    },
    Unit {
        symbol: "kg",
        category: UnitCategory::Mass,
        scale: 1.,
        offset: 0.,
    },
    Unit {
        symbol: "oz",
        category: UnitCategory::Mass,
        scale: 0.028349523125,
        offset: 0.,
    },
    Unit {
        symbol: "lb",
        category: UnitCategory::Mass,
        scale: 0.45359237,
        offset: 0.,
    },
    // Time (base: s)
    Unit {
        symbol: "ns",
        category: UnitCategory::Time,
        scale: 1e-9,
        offset: 0.,
    },
    Unit {
        symbol: "us",
        category: UnitCategory::Time,
        scale: 1e-6,
        offset: 0.,
    },
    Unit {
        symbol: "ms",
        category: UnitCategory::Time,
        scale: 0.001,
        offset: 0.,
    },
    Unit {
        symbol: "s",
        category: UnitCategory::Time,
        scale: 1.,
        offset: 0.,
    },
    Unit {
        symbol: "min",
        category: UnitCategory::Time,
        scale: 60.,
        offset: 0.,
    },
    Unit {
        symbol: "hr",
        category: UnitCategory::Time,
        scale: 3600.,
        offset: 0.,
    },
    Unit {
        symbol: "h",
        category: UnitCategory::Time,
        scale: 3600.,
        offset: 0.,
    },
    Unit {
        symbol: "day",
        category: UnitCategory::Time,
        scale: 86400.,
        offset: 0.,
    },
    // Temperature (base: K)
    Unit {
        symbol: "K",
        category: UnitCategory::Temperature,
        scale: 1.,
        offset: 0.,
    },
    Unit {
        symbol: "C",
        category: UnitCategory::Temperature,
        scale: 1.,
        offset: 273.15,
    },
    Unit {
        symbol: "F",
        category: UnitCategory::Temperature,
        scale: 5. / 9.,
        offset: 255.3722222222222,
    },
    // Data (base: B)
    Unit {
        symbol: "B",
        category: UnitCategory::Data,
        scale: 1.,
        offset: 0.,
    },
    Unit {
        symbol: "KB",
        category: UnitCategory::Data,
        scale: 1_000.,
        offset: 0.,
    },
    Unit {
        symbol: "kB",
        category: UnitCategory::Data,
        scale: 1_000.,
        offset: 0.,
    },
    Unit {
        symbol: "MB",
        category: UnitCategory::Data,
        scale: 1_000_000.,
        offset: 0.,
    },
    Unit {
        symbol: "GB",
        category: UnitCategory::Data,
        scale: 1_000_000_000.,
        offset: 0.,
    },
    Unit {
        symbol: "KiB",
        category: UnitCategory::Data,
        scale: 1_024.,
        offset: 0.,
    },
    Unit {
        symbol: "MiB",
        category: UnitCategory::Data,
        scale: 1_048_576.,
        offset: 0.,
    },
    Unit {
        symbol: "GiB",
        category: UnitCategory::Data,
        scale: 1_073_741_824.,
        offset: 0.,
    },
    Unit {
        symbol: "TiB",
        category: UnitCategory::Data,
        scale: 1_099_511_627_776.,
        offset: 0.,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Syntax,
    Unknown,
    Dimension,
    Range,
}

/// Dimension-checked unit converter covering Length, Mass, Temperature, Data, and Time.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnitConverter;

impl UnitConverter {
    pub const fn new() -> Self {
        Self
    }

    /// Converts `value` from unit `from` to unit `to`.
    pub fn convert(value: f64, from: &str, to: &str) -> Result<f64, Error> {
        convert(value, from, to)
    }

    /// Evaluates a conversion expression of the form `VALUE FROM to TO`.
    pub fn eval(text: &str) -> Result<String, Error> {
        eval(text)
    }

    /// Returns the category for a unit symbol, if known.
    pub fn category(symbol: &str) -> Option<UnitCategory> {
        UNITS.iter().find(|u| u.symbol == symbol).map(|u| u.category)
    }

    /// Returns `true` if `symbol` is a supported unit.
    pub fn is_supported(symbol: &str) -> bool {
        Self::category(symbol).is_some()
    }

    /// Lists all supported unit symbols in `category`.
    pub fn units_in(category: UnitCategory) -> Vec<&'static str> {
        UNITS
            .iter()
            .filter(|u| u.category == category)
            .map(|u| u.symbol)
            .collect()
    }
}

pub fn convert(value: f64, from: &str, to: &str) -> Result<f64, Error> {
    if !value.is_finite() {
        return Err(Error::Range);
    }
    let from = UNITS
        .iter()
        .find(|u| u.symbol == from)
        .ok_or(Error::Unknown)?;
    let to = UNITS
        .iter()
        .find(|u| u.symbol == to)
        .ok_or(Error::Unknown)?;
    if from.category != to.category {
        return Err(Error::Dimension);
    }
    let base = value * from.scale + from.offset;
    if from.category == UnitCategory::Temperature && base < -1e-10 {
        return Err(Error::Range);
    }
    let result = if from.symbol == to.symbol {
        value
    } else {
        (base - to.offset) / to.scale
    };
    if !result.is_finite() {
        return Err(Error::Range);
    }
    let abs_result = if result < 0.0 { -result } else { result };
    Ok(
        if from.category == UnitCategory::Temperature
            && from.symbol != to.symbol
            && (from.offset != 0. || to.offset != 0.)
            && abs_result < 1e-12
        {
            0.
        } else {
            result
        },
    )
}

pub fn eval(text: &str) -> Result<String, Error> {
    let mut words = text.split_whitespace();
    let value = words
        .next()
        .ok_or(Error::Syntax)?
        .parse::<f64>()
        .map_err(|_| Error::Syntax)?;
    let from = words.next().ok_or(Error::Syntax)?;
    if words.next() != Some("to") {
        return Err(Error::Syntax);
    }
    let to = words.next().ok_or(Error::Syntax)?;
    if words.next().is_some() {
        return Err(Error::Syntax);
    }
    Ok(format!(
        "{} {to}",
        crate::calc::format(convert(value, from, to)?)
    ))
}

/// Interactive programmer bitfield inspector supporting 8/16/32/64-bit word widths,
/// hex/dec/oct/bin formatting, bit toggling, signed/unsigned views, shifts, rotates,
/// and endian byte-swapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitfieldInspector {
    value: u64,
    width: u8,
}

impl BitfieldInspector {
    /// Creates a 64-bit inspector initialized to `value`.
    pub const fn new(value: u64) -> Self {
        Self { value, width: 64 }
    }

    /// Creates an inspector with word width `8`, `16`, `32`, or `64`.
    pub fn with_width(value: u64, width: u8) -> Result<Self, Error> {
        let m = Self::mask_for(width)?;
        Ok(Self {
            value: value & m,
            width,
        })
    }

    const fn mask_for(width: u8) -> Result<u64, Error> {
        match width {
            8 | 16 | 32 => Ok((1u64 << width) - 1),
            64 => Ok(u64::MAX),
            _ => Err(Error::Range),
        }
    }

    const fn mask(&self) -> u64 {
        match self.width {
            8 => 0xFF,
            16 => 0xFFFF,
            32 => 0xFFFF_FFFF,
            _ => u64::MAX,
        }
    }

    pub const fn width(&self) -> u8 {
        self.width
    }

    pub fn set_width(&mut self, width: u8) -> Result<u64, Error> {
        let m = Self::mask_for(width)?;
        self.width = width;
        self.value &= m;
        Ok(self.value)
    }

    pub const fn unsigned(&self) -> u64 {
        self.value
    }

    /// Sign-extends the current word width to `i64`.
    pub const fn signed(&self) -> i64 {
        match self.width {
            8 => (self.value as u8) as i8 as i64,
            16 => (self.value as u16) as i16 as i64,
            32 => (self.value as u32) as i32 as i64,
            _ => self.value as i64,
        }
    }

    pub fn hex(&self) -> String {
        format!("0x{:X}", self.value)
    }

    pub fn dec(&self) -> String {
        format!("{}", self.value)
    }

    pub fn signed_dec(&self) -> String {
        format!("{}", self.signed())
    }

    pub fn oct(&self) -> String {
        format!("0o{:o}", self.value)
    }

    pub fn bin(&self) -> String {
        format!("0b{:b}", self.value)
    }

    /// Formats the full `width`-bit binary representation grouped into 4-bit nibbles.
    pub fn bin_grouped(&self) -> String {
        let bits = self.width as usize;
        let mut out = String::with_capacity(bits + bits / 4);
        for i in (0..bits).rev() {
            if i != bits - 1 && (i + 1) % 4 == 0 {
                out.push('_');
            }
            let ch = if (self.value >> i) & 1 == 1 { '1' } else { '0' };
            out.push(ch);
        }
        out
    }

    pub fn get_bit(&self, bit: u8) -> Result<bool, Error> {
        if bit >= self.width {
            return Err(Error::Range);
        }
        Ok(((self.value >> bit) & 1) == 1)
    }

    pub fn set_bit(&mut self, bit: u8, on: bool) -> Result<u64, Error> {
        if bit >= self.width {
            return Err(Error::Range);
        }
        if on {
            self.value |= 1u64 << bit;
        } else {
            self.value &= !(1u64 << bit);
        }
        self.value &= self.mask();
        Ok(self.value)
    }

    pub fn toggle_bit(&mut self, bit: u8) -> Result<u64, Error> {
        if bit >= self.width {
            return Err(Error::Range);
        }
        self.value ^= 1u64 << bit;
        self.value &= self.mask();
        Ok(self.value)
    }

    /// Extracts inclusive bit range `lo..=hi` shifted down to bit 0.
    pub fn bit_slice(&self, lo: u8, hi: u8) -> Result<u64, Error> {
        if lo > hi || hi >= self.width {
            return Err(Error::Range);
        }
        let span = (hi - lo + 1) as u32;
        let slice_mask = if span == 64 {
            u64::MAX
        } else {
            (1u64 << span) - 1
        };
        Ok((self.value >> lo) & slice_mask)
    }

    pub const fn popcount(&self) -> u32 {
        self.value.count_ones()
    }

    /// Logical shift left within the current word width.
    pub fn shift_left(&mut self, n: u32) -> u64 {
        if n >= self.width as u32 {
            self.value = 0;
        } else {
            self.value = (self.value << n) & self.mask();
        }
        self.value
    }

    /// Logical (unsigned) shift right within the current word width.
    pub fn shift_right_logical(&mut self, n: u32) -> u64 {
        if n >= self.width as u32 {
            self.value = 0;
        } else {
            self.value >>= n;
        }
        self.value
    }

    /// Arithmetic (sign-preserving) shift right within the current word width.
    pub fn shift_right_arithmetic(&mut self, n: u32) -> u64 {
        let s = self.signed();
        let shifted = if n >= self.width as u32 {
            if s < 0 { -1i64 } else { 0i64 }
        } else {
            s >> n
        };
        self.value = (shifted as u64) & self.mask();
        self.value
    }

    /// Rotate left within the current word width.
    pub fn rotate_left(&mut self, n: u32) -> u64 {
        let w = self.width as u32;
        let r = n % w;
        self.value = match self.width {
            8 => (self.value as u8).rotate_left(r) as u64,
            16 => (self.value as u16).rotate_left(r) as u64,
            32 => (self.value as u32).rotate_left(r) as u64,
            _ => self.value.rotate_left(r),
        };
        self.value
    }

    /// Rotate right within the current word width.
    pub fn rotate_right(&mut self, n: u32) -> u64 {
        let w = self.width as u32;
        let r = n % w;
        self.value = match self.width {
            8 => (self.value as u8).rotate_right(r) as u64,
            16 => (self.value as u16).rotate_right(r) as u64,
            32 => (self.value as u32).rotate_right(r) as u64,
            _ => self.value.rotate_right(r),
        };
        self.value
    }

    /// Reverses byte order (endian swap) for the active word width.
    pub fn swap_endian(&mut self) -> u64 {
        self.value = match self.width {
            8 => self.value,
            16 => (self.value as u16).swap_bytes() as u64,
            32 => (self.value as u32).swap_bytes() as u64,
            _ => self.value.swap_bytes(),
        };
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64, tol: f64) {
        let diff = if actual > expected {
            actual - expected
        } else {
            expected - actual
        };
        assert!(
            diff <= tol,
            "expected {expected} (+/- {tol}), got {actual} (diff {diff})"
        );
    }

    #[test]
    fn unit_converter_covers_all_five_categories() {
        // Length: mm/cm/m/km/in/ft/mi
        assert_close(UnitConverter::convert(1000.0, "mm", "m").unwrap(), 1.0, 1e-12);
        assert_close(UnitConverter::convert(2.54, "cm", "in").unwrap(), 1.0, 1e-12);
        assert_close(UnitConverter::convert(1.0, "ft", "in").unwrap(), 12.0, 1e-12);
        assert_close(UnitConverter::convert(1.0, "mi", "km").unwrap(), 1.609344, 1e-12);

        // Mass: mg/g/kg/oz/lb
        assert_close(UnitConverter::convert(1_000_000.0, "mg", "kg").unwrap(), 1.0, 1e-12);
        assert_close(UnitConverter::convert(500.0, "mg", "g").unwrap(), 0.5, 1e-12);
        assert_close(UnitConverter::convert(1.0, "lb", "oz").unwrap(), 16.0, 1e-12);

        // Temperature: C/F/K
        assert_close(UnitConverter::convert(0.0, "C", "F").unwrap(), 32.0, 1e-12);
        assert_close(UnitConverter::convert(212.0, "F", "C").unwrap(), 100.0, 1e-12);
        assert_close(UnitConverter::convert(-273.15, "C", "K").unwrap(), 0.0, 1e-12);
        assert_eq!(UnitConverter::convert(-274.0, "C", "K"), Err(Error::Range));

        // Data: B/KiB/MiB/GiB/TiB/KB/MB/GB
        assert_close(UnitConverter::convert(1.0, "TiB", "GiB").unwrap(), 1024.0, 1e-12);
        assert_close(UnitConverter::convert(1.0, "GiB", "MiB").unwrap(), 1024.0, 1e-12);
        assert_close(UnitConverter::convert(1.0, "MiB", "KiB").unwrap(), 1024.0, 1e-12);
        assert_close(UnitConverter::convert(1.0, "KB", "B").unwrap(), 1000.0, 1e-12);
        assert_close(UnitConverter::convert(1.0, "GB", "MB").unwrap(), 1000.0, 1e-12);

        // Time: ns/us/ms/s/min/hr/day
        assert_close(UnitConverter::convert(1_000_000.0, "ns", "ms").unwrap(), 1.0, 1e-12);
        assert_close(UnitConverter::convert(1_000.0, "us", "ms").unwrap(), 1.0, 1e-12);
        assert_close(UnitConverter::convert(24.0, "hr", "day").unwrap(), 1.0, 1e-12);
        assert_close(UnitConverter::convert(90.0, "min", "hr").unwrap(), 1.5, 1e-12);

        // Cross-category error & category lookup
        assert_eq!(UnitConverter::convert(1.0, "mg", "ns"), Err(Error::Dimension));
        assert_eq!(UnitConverter::category("TiB"), Some(UnitCategory::Data));
        assert_eq!(UnitConverter::category("hr"), Some(UnitCategory::Time));
        assert!(UnitConverter::units_in(UnitCategory::Mass).contains(&"mg"));
    }

    #[test]
    fn bitfield_inspector_formatting_toggle_signed_shift_rotate_endian() {
        let mut bf = BitfieldInspector::new(0x0123_4567_89AB_CDEF);
        assert_eq!(bf.hex(), "0x123456789ABCDEF");
        assert_eq!(bf.dec(), "81985529216486895");
        assert_eq!(bf.oct(), "0o4432126361152746757");
        assert!(bf.bin().starts_with("0b100100011"));

        // Endian swap on 64-bit
        assert_eq!(bf.swap_endian(), 0xEFCD_AB89_6745_2301);
        assert_eq!(bf.swap_endian(), 0x0123_4567_89AB_CDEF);

        // 8-bit signed/unsigned, bit toggle, grouped binary, shifts & rotates
        let mut b8 = BitfieldInspector::with_width(0x80, 8).unwrap();
        assert_eq!(b8.unsigned(), 128);
        assert_eq!(b8.signed(), -128);
        assert_eq!(b8.signed_dec(), "-128");
        assert_eq!(b8.bin_grouped(), "1000_0000");

        assert_eq!(b8.toggle_bit(0).unwrap(), 0x81);
        assert!(b8.get_bit(0).unwrap());
        assert_eq!(b8.popcount(), 2);
        assert_eq!(b8.toggle_bit(8), Err(Error::Range));

        // Arithmetic vs logical shift right on 0x81 (1000_0001)
        let mut arith = b8;
        assert_eq!(arith.shift_right_arithmetic(1), 0xC0);
        let mut logic = b8;
        assert_eq!(logic.shift_right_logical(1), 0x40);

        // Rotate left/right on 8-bit 0x81
        assert_eq!(b8.rotate_left(1), 0x03);
        assert_eq!(b8.rotate_right(1), 0x81);

        // Shift left wraps/masks at width
        assert_eq!(b8.shift_left(1), 0x02);

        // 32-bit endian swap & bit slice
        let mut b32 = BitfieldInspector::with_width(0x1234_5678, 32).unwrap();
        assert_eq!(b32.bit_slice(8, 15).unwrap(), 0x56);
        assert_eq!(b32.swap_endian(), 0x7856_3412);
    }
}
