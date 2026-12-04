// SPDX-License-Identifier: GPL-3.0-only
//! Virtio GPU §5.7.6, GET_CAPSET_INFO. Only metadata is needed for discovery.
pub const REQUEST: u32 = 0x0108;
pub const RESPONSE: u32 = 0x1102;
const MAX_ENTRIES: usize = 16;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Capset {
    pub id: u32,
    pub max_version: u32,
    pub max_size: u32,
}

#[derive(Default)]
pub struct Inventory {
    pub advertised: u32,
    pub queried: u32,
    pub entries: [Option<Capset>; MAX_ENTRIES],
}

impl Inventory {
    /// A refusal or short reply affects only its index. A transport error leaves
    /// a descriptor in flight, so callers must stop using the queue.
    pub fn probe<E>(advertised: u32, mut query: impl FnMut(u32) -> Result<Option<Capset>, E>) -> Result<Self, E> {
        let mut inventory = Self { advertised, ..Self::default() };
        for i in 0..advertised.min(MAX_ENTRIES as u32) {
            inventory.entries[i as usize] = query(i)?;
            inventory.queried += 1;
        }
        Ok(inventory)
    }
}

pub fn decode(kind: u32, length: u32, read: impl Fn(u64) -> u32) -> Option<Capset> {
    // 24-byte ctrl_hdr followed by three le32 values and four padding bytes.
    if kind != RESPONSE || length < 40 { return None; }
    let id = read(24);
    if id == 0 { return None; }
    Some(Capset { id, max_version: read(28), max_size: read(32) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_d_skips_queue_and_count_is_bounded() {
        assert_eq!(Inventory::probe::<()>(0, |_| unreachable!()).unwrap().queried, 0);
        let cap = Capset { id: 2, max_version: 2, max_size: 1024 };
        let result = Inventory::probe::<()>(u32::MAX, |i| Ok((i != 1).then_some(cap))).unwrap();
        assert_eq!(result.queried, MAX_ENTRIES as u32);
        assert_eq!(result.advertised, u32::MAX);
        assert_eq!(&result.entries[..3], &[Some(cap), None, Some(cap)]);
    }

    #[test]
    fn validates_response_before_reading_fields() {
        for (kind, length) in [(RESPONSE, 39), (0x1200, 40)] {
            assert_eq!(decode(kind, length, |_| unreachable!()), None);
        }
        assert_eq!(decode(RESPONSE, 40, |_| 0), None);
        let read = |offset| match offset { 24 => 4, 28 => 0, 32 => 88, _ => panic!() };
        assert_eq!(decode(RESPONSE, 40, read), Some(Capset { id: 4, max_version: 0, max_size: 88 }));
    }

    #[test]
    fn stops_on_transport_failure() {
        assert!(Inventory::probe(3, |i| match i { 0 => Ok(None), 1 => Err("timeout"), _ => panic!() }).is_err());
    }
}
