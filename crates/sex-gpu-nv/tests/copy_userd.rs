// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::{channel::CopyChannel, copy_userd::CopyUserd, Error, Mmio};

fn plan() -> CopyChannel {
    CopyChannel {
        channel_id: 10, runqueue: 0, copy_engine_type: 9, va_space: 0x9000,
        ring_va: 0x400000..0x401000, aperture: sex_gpu_nv::pte::Aperture::LocalVideo, instance: 0x1ff000..0x200000,
        userd_page: 0x200000..0x201000, method_dma: 0x50000000..0x50001400,
        reported_method_bytes: 0x1400,
    }
}

#[derive(Default)]
struct Device {
    selector: u32,
    get: u32,
    put: u32,
    writes: Vec<(u32, u32)>,
    bad_put: bool,
    lose_after_bell: bool,
}

impl Mmio for Device {
    fn read(&mut self, address: u32) -> u32 {
        match address {
            0 if self.lose_after_bell && self.writes.last().is_some_and(|(reg, _)| *reg == 0xbb0090) => u32::MAX,
            0 => 0x1740_00a1,
            0x1700 => self.selector,
            0x700488 if self.selector == 0x20 => self.get,
            0x70048c if self.selector == 0x20 => self.put ^ u32::from(self.bad_put),
            _ => panic!("unexpected read {address:#x}"),
        }
    }

    fn write(&mut self, address: u32, value: u32) {
        self.writes.push((address, value));
        match address {
            0x1700 => self.selector = value,
            0x70048c if self.selector == 0x20 => self.put = value,
            0xbb0090 => assert_eq!(self.selector, 0x80),
            _ => panic!("unexpected write {address:#x}"),
        }
    }
}

#[test]
fn uses_the_channel_slot_and_publishes_before_the_opaque_doorbell() {
    let mut dev = Device { selector: 0x80, get: 7, ..Device::default() };
    let mut userd = unsafe { CopyUserd::new(&plan(), 0) }.unwrap();
    assert_eq!(userd.get(&mut dev), Ok(7));
    assert_eq!(dev.writes, [(0x1700, 0x20), (0x1700, 0x80)]);
    dev.writes.clear();
    assert!(unsafe { userd.publish_and_notify(&mut dev, 512) }.is_err());
    assert!(dev.writes.is_empty());
    unsafe { userd.publish_and_notify(&mut dev, 8) }.unwrap();
    assert_eq!(dev.writes, [(0x1700, 0x20), (0x70048c, 8), (0x1700, 0x80), (0xbb0090, 0)]);
}

#[test]
fn stops_on_gp_put_mismatch_or_device_loss_and_never_retries_a_publication() {
    for bad_put in [true, false] {
        let mut dev = Device { selector: 0x80, bad_put, lose_after_bell: !bad_put, ..Device::default() };
        let mut userd = unsafe { CopyUserd::new(&plan(), 0x12345678) }.unwrap();
        assert!(unsafe { userd.publish_and_notify(&mut dev, 1) }.is_err());
        assert_eq!(dev.selector, 0x80);
        assert_eq!(dev.writes.contains(&(0xbb0090, 0x12345678)), !bad_put);
        let writes = dev.writes.len();
        assert_eq!(userd.get(&mut dev), Err(Error::Gsp("copy notification is uncertain")));
        assert_eq!(unsafe { userd.publish_and_notify(&mut dev, 2) },
                   Err(Error::Gsp("copy notification is uncertain")));
        assert_eq!(dev.writes.len(), writes);
    }
}
