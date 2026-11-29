// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The small part of CBOR (RFC 8949) that CTAP2 uses: unsigned and negative integers,
//! byte and text strings, arrays, maps, booleans and null. Definite lengths only.
//!
//! [`Value::encode`] writes maps in the order given; CTAP2 wants canonical order (integer
//! keys ascending, then text keys shorter first), so builders here list keys that way.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Error, Result};

/// Nesting deeper than this is refused (CTAP2 messages are at most four levels deep).
const MAX_DEPTH: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Uint(u64),
    /// A negative integer: the value is `-1 - n`.
    Neg(u64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Bool(bool),
    Null,
}

impl Value {
    pub fn int(v: i64) -> Value {
        if v >= 0 { Value::Uint(v as u64) } else { Value::Neg((-1 - v) as u64) }
    }
    pub fn text(s: &str) -> Value { Value::Text(String::from(s)) }
    pub fn bytes(b: &[u8]) -> Value { Value::Bytes(b.to_vec()) }

    pub fn as_int(&self) -> Option<i64> {
        match *self {
            Value::Uint(v) if v <= i64::MAX as u64 => Some(v as i64),
            Value::Neg(n) if n <= i64::MAX as u64 => Some(-1 - n as i64),
            _ => None,
        }
    }
    pub fn as_bytes(&self) -> Option<&[u8]> {
        if let Value::Bytes(b) = self { Some(b) } else { None }
    }
    pub fn as_text(&self) -> Option<&str> {
        if let Value::Text(s) = self { Some(s) } else { None }
    }
    pub fn as_bool(&self) -> Option<bool> {
        if let Value::Bool(b) = self { Some(*b) } else { None }
    }
    pub fn as_array(&self) -> Option<&[Value]> {
        if let Value::Array(a) = self { Some(a) } else { None }
    }
    pub fn as_map(&self) -> Option<&[(Value, Value)]> {
        if let Value::Map(m) = self { Some(m) } else { None }
    }
    /// The value under integer key `k` of a map.
    pub fn get(&self, k: i64) -> Option<&Value> {
        self.as_map()?.iter().find(|(key, _)| key.as_int() == Some(k)).map(|(_, v)| v)
    }
    /// The value under text key `k` of a map.
    pub fn get_text(&self, k: &str) -> Option<&Value> {
        self.as_map()?.iter().find(|(key, _)| key.as_text() == Some(k)).map(|(_, v)| v)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            Value::Uint(v) => head(out, 0, *v),
            Value::Neg(n) => head(out, 1, *n),
            Value::Bytes(b) => { head(out, 2, b.len() as u64); out.extend_from_slice(b) }
            Value::Text(s) => { head(out, 3, s.len() as u64); out.extend_from_slice(s.as_bytes()) }
            Value::Array(a) => { head(out, 4, a.len() as u64); a.iter().for_each(|v| v.encode_into(out)) }
            Value::Map(m) => {
                head(out, 5, m.len() as u64);
                for (k, v) in m { k.encode_into(out); v.encode_into(out) }
            }
            Value::Bool(false) => out.push(0xF4),
            Value::Bool(true) => out.push(0xF5),
            Value::Null => out.push(0xF6),
        }
    }

    /// Decodes exactly one value that fills `bytes`.
    pub fn decode(bytes: &[u8]) -> Result<Value> {
        let (v, rest) = Value::decode_prefix(bytes)?;
        if !rest.is_empty() { return Err(Error::Malformed) }
        Ok(v)
    }

    /// Decodes one value from the front of `bytes`; returns it and what follows.
    pub fn decode_prefix(bytes: &[u8]) -> Result<(Value, &[u8])> {
        let mut r = Reader { b: bytes, at: 0 };
        let v = r.value(0)?;
        Ok((v, &bytes[r.at..]))
    }
}

fn head(out: &mut Vec<u8>, major: u8, v: u64) {
    let m = major << 5;
    if v < 24 { out.push(m | v as u8) }
    else if v <= 0xFF { out.push(m | 24); out.push(v as u8) }
    else if v <= 0xFFFF { out.push(m | 25); out.extend_from_slice(&(v as u16).to_be_bytes()) }
    else if v <= 0xFFFF_FFFF { out.push(m | 26); out.extend_from_slice(&(v as u32).to_be_bytes()) }
    else { out.push(m | 27); out.extend_from_slice(&v.to_be_bytes()) }
}

struct Reader<'a> { b: &'a [u8], at: usize }

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).ok_or(Error::Malformed)?;
        let s = self.b.get(self.at..end).ok_or(Error::Malformed)?;
        self.at = end;
        Ok(s)
    }
    fn byte(&mut self) -> Result<u8> { Ok(self.take(1)?[0]) }
    fn arg(&mut self, info: u8) -> Result<u64> {
        Ok(match info {
            0..=23 => info as u64,
            24 => self.byte()? as u64,
            25 => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as u64,
            26 => u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as u64,
            27 => u64::from_be_bytes(self.take(8)?.try_into().unwrap()),
            _ => return Err(Error::Malformed), // indefinite lengths and reserved values
        })
    }
    fn len(&mut self, info: u8) -> Result<usize> {
        let n = self.arg(info)?;
        // Every element takes at least one byte, so a count beyond what is left is a lie.
        if n > (self.b.len() - self.at) as u64 { return Err(Error::Malformed) }
        Ok(n as usize)
    }
    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH { return Err(Error::Malformed) }
        let ib = self.byte()?;
        let (major, info) = (ib >> 5, ib & 0x1F);
        Ok(match major {
            0 => Value::Uint(self.arg(info)?),
            1 => Value::Neg(self.arg(info)?),
            2 => { let n = self.len(info)?; Value::Bytes(self.take(n)?.to_vec()) }
            3 => {
                let n = self.len(info)?;
                let s = core::str::from_utf8(self.take(n)?).map_err(|_| Error::Malformed)?;
                Value::Text(String::from(s))
            }
            4 => {
                let n = self.len(info)?;
                let mut a = Vec::with_capacity(n);
                for _ in 0..n { a.push(self.value(depth + 1)?) }
                Value::Array(a)
            }
            5 => {
                let n = self.len(info)?;
                let mut m = Vec::with_capacity(n);
                for _ in 0..n {
                    let k = self.value(depth + 1)?;
                    let v = self.value(depth + 1)?;
                    if m.iter().any(|(old, _)| *old == k) { return Err(Error::Malformed) }
                    m.push((k, v));
                }
                Value::Map(m)
            }
            6 => { self.arg(info)?; self.value(depth + 1)? } // tags: keep the tagged value
            7 => match info {
                20 => Value::Bool(false),
                21 => Value::Bool(true),
                22 => Value::Null,
                _ => return Err(Error::Malformed),
            },
            _ => unreachable!(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn rfc8949_examples() {
        assert_eq!(Value::Uint(0).encode(), [0x00]);
        assert_eq!(Value::Uint(24).encode(), [0x18, 0x18]);
        assert_eq!(Value::Uint(1000).encode(), [0x19, 0x03, 0xe8]);
        assert_eq!(Value::Uint(1_000_000_000_000).encode(), [0x1b, 0, 0, 0, 0xe8, 0xd4, 0xa5, 0x10, 0]);
        assert_eq!(Value::int(-1).encode(), [0x20]);
        assert_eq!(Value::int(-1000).encode(), [0x39, 0x03, 0xe7]);
        assert_eq!(Value::text("IETF").encode(), [0x64, 0x49, 0x45, 0x54, 0x46]);
        let m = Value::Map(vec![(Value::Uint(1), Value::Uint(2)), (Value::Uint(3), Value::Uint(4))]);
        assert_eq!(m.encode(), [0xa2, 0x01, 0x02, 0x03, 0x04]);
        assert_eq!(Value::decode(&m.encode()).unwrap(), m);
    }

    #[test]
    fn refuses_truncated_indefinite_and_duplicate_keys() {
        assert!(Value::decode(&[0x42, 0x01]).is_err());
        assert!(Value::decode(&[0x5f, 0xff]).is_err());
        assert!(Value::decode(&[0xa2, 0x01, 0x02, 0x01, 0x03]).is_err());
        assert!(Value::decode(&[0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(Value::decode(&[0x01, 0x01]).is_err());
    }
}
