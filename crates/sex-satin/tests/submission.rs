// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_satin::{
    ring::{Channel, Ring},
    submission::{CopyChannel, CopyMappings, RoundtripChannel, RoundtripMappings, Submit, Tracker},
};
use std::{cell::Cell, rc::Rc};

struct Pins {
    id: u64,
    fence: Rc<Cell<u32>>,
    payload: Rc<Cell<u32>>,
    drops: Rc<Cell<u32>>,
    bounce_owned: bool,
}
impl Drop for Pins {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}
unsafe impl CopyMappings for Pins {
    fn source(&self) -> u64 {
        0x1000
    }
    fn destination(&self) -> u64 {
        0x2000
    }
    fn fence_address(&self) -> u64 {
        0x3000
    }
    fn push_address(&self) -> u64 {
        0x4000
    }
    fn read_fence(&self) -> u32 {
        self.fence.get()
    }
    fn write_packet(&mut self, words: [u32; 13]) {
        self.payload.set(words[3]);
    }
}
unsafe impl RoundtripMappings for Pins {
    fn bounce(&self) -> u64 { 0x5000 }
    fn write_roundtrip(&mut self, words: [u32; 22]) {
        assert_eq!((words[2], words[4]), (0x1000, 0x5000));
        assert_eq!((words[15], words[17]), (0x5000, 0x2000));
        assert_eq!((words[6], words[19]), (64, 64));
        assert_eq!((words[8], words[21]), (0x0400_0186, 0x0400_018e));
        self.payload.set(words[12]);
    }
}
struct Mock {
    id: u64,
    notify_ok: bool,
    drops: Rc<Cell<u32>>,
    entry: Option<u64>,
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}
impl Channel for Mock {
    fn write_entry(&mut self, _: u32, entry: u64) { self.entry = Some(entry); }
    fn write_userd(&mut self, _: usize, _: u32) {}
    fn read_userd(&mut self, _: usize) -> Result<u32, sex_satin::ring::Error> {
        Ok(0)
    }
    fn doorbell(&mut self, _: u32) {}
    fn notify(&mut self, _: u32) -> bool {
        self.notify_ok
    }
    fn barrier(&mut self) {}
}
unsafe impl CopyChannel<Pins> for Mock {
    fn owns(&self, pins: &Pins, bytes: u32) -> bool {
        self.id == pins.id && bytes <= 4096
    }
}
unsafe impl RoundtripChannel<Pins> for Mock {
    fn owns_roundtrip(&self, pins: &Pins, bytes: u32) -> bool {
        self.owns(pins, bytes) && pins.bounce_owned
    }
}
fn pins(id: u64, initial: u32, drops: &Rc<Cell<u32>>) -> Pins {
    Pins {
        id,
        fence: Rc::new(Cell::new(initial)),
        payload: Rc::new(Cell::new(100)),
        drops: drops.clone(),
        bounce_owned: true,
    }
}
fn tracker<const N: usize>(id: u64, ok: bool, drops: &Rc<Cell<u32>>) -> Tracker<Mock, Pins, N> {
    unsafe {
        Tracker::new(
            Mock {
                id,
                notify_ok: ok,
                drops: drops.clone(),
                entry: None,
            },
            Ring::new(2, 7).unwrap(),
        )
    }
}

#[test]
fn roundtrip_publishes_one_entry_and_retires_only_at_final_fence() {
    let drops = Rc::new(Cell::new(0));
    let mut tracker = tracker::<1>(1, true, &drops);
    let mut p = pins(1, 7, &drops);
    p.bounce_owned = false;
    let Submit::Rejected(mut p) = tracker.submit_roundtrip(p, 64) else { panic!() };
    assert_eq!(p.payload.get(), 100);

    p.bounce_owned = true;
    let (fence, payload) = (p.fence.clone(), p.payload.clone());
    let Submit::Pending(ticket) = tracker.submit_roundtrip(p, 64) else { panic!() };
    assert_eq!(payload.get(), 8);
    assert!(tracker.completed(ticket).is_none());
    assert_eq!(drops.get(), 0);
    fence.set(8);
    drop(tracker.completed(ticket).unwrap());
    assert_eq!(drops.get(), 1);
    let device = unsafe { tracker.after_quiescence() };
    assert_eq!(device.entry, sex_satin::push::try_gp_entry(0x4000, 22));
}

#[test]
fn exact_fence_wrap_capacity_and_recreation() {
    let drops = Rc::new(Cell::new(0));
    let mut t = tracker::<1>(1, true, &drops);
    let p = pins(1, u32::MAX, &drops);
    let (word, payload) = (p.fence.clone(), p.payload.clone());
    let Submit::Pending(old) = t.submit(p, 64) else {
        panic!()
    };
    assert_eq!(payload.get(), 0);
    assert!(t.completed(old).is_none());
    word.set(1);
    assert!(t.completed(old).is_none());
    let Submit::Rejected(spare) = t.submit(pins(1, 5, &drops), 64) else {
        panic!()
    };
    drop(spare);
    word.set(0);
    drop(t.completed(old).unwrap());
    drop(unsafe { t.after_quiescence() });
    let mut t = tracker::<1>(2, true, &drops);
    assert!(matches!(
        t.submit(pins(1, 1, &drops), 64),
        Submit::Rejected(_)
    ));
    let p = pins(2, u32::MAX, &drops);
    let word = p.fence.clone();
    let Submit::Pending(new) = t.submit(p, 64) else {
        panic!()
    };
    word.set(0);
    assert!(t.completed(old).is_none());
    drop(t.completed(new).unwrap());
    drop(unsafe { t.after_quiescence() });
    assert_eq!(drops.get(), 6);
}

#[test]
fn full_ring_returns_pins_but_uncertain_notification_retains_them() {
    let drops = Rc::new(Cell::new(0));
    let mut t = tracker::<2>(1, true, &drops);
    assert!(matches!(
        t.submit(pins(1, 0, &drops), 64),
        Submit::Pending(_)
    ));
    assert!(matches!(
        t.submit(pins(1, 0, &drops), 64),
        Submit::Rejected(_)
    ));
    assert_eq!(drops.get(), 1);
    drop(unsafe { t.after_quiescence() });
    assert_eq!(drops.get(), 3);
    let mut t = tracker::<2>(2, false, &drops);
    let Submit::Uncertain(ticket) = t.submit(pins(2, 0, &drops), 64) else {
        panic!()
    };
    assert!(t.completed(ticket).is_none());
    assert!(matches!(
        t.submit(pins(2, 0, &drops), 64),
        Submit::Rejected(_)
    ));
    assert_eq!(drops.get(), 4);
    drop(t); // Without verified quiescence, even channel teardown must be suppressed.
    assert_eq!(drops.get(), 4);
}

#[test]
fn uncertain_work_can_complete_without_unlocking_the_channel() {
    let drops = Rc::new(Cell::new(0));
    let mut t = tracker::<1>(1, false, &drops);
    assert!(matches!(
        t.submit(pins(1, 0, &drops), 4097),
        Submit::Rejected(_)
    ));
    let p = pins(1, 17, &drops);
    let word = p.fence.clone();
    let Submit::Uncertain(ticket) = t.submit(p, 64) else {
        panic!()
    };
    word.set(18);
    drop(t.completed(ticket).unwrap());
    assert!(matches!(
        t.submit(pins(1, 0, &drops), 64),
        Submit::Rejected(_)
    ));
    drop(unsafe { t.after_quiescence() });
    assert_eq!(drops.get(), 4);
}
