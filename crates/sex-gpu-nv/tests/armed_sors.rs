use sex_gpu_nv::{head_state::HeadModes, Mmio};
struct Registers(u32, u32, u32);
impl Mmio for Registers {
    fn read(&mut self, offset: u32) -> u32 {
        match offset {
            0x610060 => self.0,
            0x610074 => self.1,
            0x688300 => 0x208,
            0x688340 => self.2,
            _ => panic!("unexpected read {offset:#x}"),
        }
    }
    fn write(&mut self, _: u32, _: u32) {
        panic!("unexpected write");
    }
}
#[test]
fn reads_only_present_armed_sors_and_checks_head_masks() {
    let modes = HeadModes {
        ip_version: 0x04010000,
        present: 0xf,
        sleep: 7,
        snooze: 0,
        awake: 8,
    };
    let mut registers = Registers(0x050f, 0x0404, 0x900);
    let s = modes.armed_sors(&mut registers).unwrap();
    assert_eq!(s.present, 5);
    assert_eq!(s.control, [0x208, 0, 0x900, 0]);
    for mut invalid in [
        Registers(0x051f, 0x0404, 0),
        Registers(0x050f, 0x0204, 0),
        Registers(0x050f, 0x0404, 0x110),
        Registers(0x050f, 0x0404, u32::MAX),
    ] {
        assert!(modes.armed_sors(&mut invalid).is_err());
    }
}

#[test]
fn retains_each_raw_word_on_decode_failure_and_none_on_inventory_failure() {
    let modes = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    for (caps, raw, expected) in [
        (0x050f, u32::MAX, [Some(0x208),None,Some(u32::MAX),None]),
        (0x050f, 0x110, [Some(0x208),None,Some(0x110),None]),
        (0x051f, 0, [None;4]),
    ] {
        let mut reads = [None;4];
        let mut registers = Registers(caps,0x0404,raw);
        assert!(modes.armed_sors_observed(&mut registers,|id,val| reads[id]=Some(val)).is_err());
        assert_eq!(reads,expected);
    }
}

#[test]
fn captures_privring_around_each_bank_without_accepting_assembly_as_armed() {
    use sex_gpu_nv::head_state::PrivRingHubFault;
    use sex_gpu_nv::Error;

    struct Ordered<'a>(&'a [(u32, u32)]);
    impl Mmio for Ordered<'_> {
        fn read(&mut self, offset: u32) -> u32 {
            let (&(expected, value), rest) = self.0.split_first().unwrap();
            assert_eq!(offset, expected);
            self.0 = rest;
            value
        }
        fn write(&mut self, _: u32, _: u32) { panic!("diagnostic must never write"); }
    }

    let modes = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    let reads = [
        (0x610060, 0x050f), (0x610074, 0x0404),
        (0x120058, 0), (0x12005c, 0), (0x120070, 2),
        (0x680300, 0), (0x680340, 0),
        (0x120058, 0x2200), (0x12005c, 0), (0x120070, 2),
        (0x122920, 0x680340), (0x122924, 1), (0x122928, 2),
        (0x688300, 0xfc426488), (0x688340, 0xb40d23e8),
        (0x120058, 0x100), (0x12005c, 0x20), (0x120070, 2),
        (0x122120, 0x688300), (0x122124, 3), (0x122128, 4),
    ];
    let mut registers = Ordered(&reads);
    let result = modes.diagnose_sor_banks(&mut registers).unwrap();
    assert!(registers.0.is_empty());
    assert_eq!(result.assembly, [0; 4]);
    assert_eq!(result.armed, [0xfc426488, 0, 0xb40d23e8, 0]);
    assert_eq!(result.before.hub, [None; 8]);
    assert_eq!(result.after_assembly.hub[1], Some(PrivRingHubFault {
        address: 0x680340, data: 1, status: 2,
    }));
    assert_eq!(result.after_assembly.hub.iter().flatten().count(), 1);
    assert_eq!(result.after_armed.hub[0], Some(PrivRingHubFault {
        address: 0x688300, data: 3, status: 4,
    }));
    assert_eq!(result.after_armed.intr1, 0x20);
    assert_eq!(result.decode_armed(), Err(Error::Gsp("invalid GA104 armed SOR owner mask")));
}

#[test]
fn rejects_v92_armed_words_with_owners_outside_the_head_inventory() {
    struct V92;
    impl Mmio for V92 {
        fn read(&mut self, offset: u32) -> u32 {
            match offset {
                0x610060 => 0x0f0f,
                0x610074 => 0x0404,
                0x688300 => 0xfc426488,
                0x688320 => 0x7e11a38e,
                0x688340 => 0xb40b23e0,
                0x688360 => 0x0c198de6,
                _ => panic!("unexpected read {offset:#x}"),
            }
        }
        fn write(&mut self, _: u32, _: u32) {
            panic!("unexpected write");
        }
    }

    let modes = HeadModes {
        ip_version: 0x04010000,
        present: 0xf,
        sleep: 0xf,
        snooze: 0,
        awake: 0,
    };
    assert_eq!(
        modes.armed_sors(&mut V92),
        Err(sex_gpu_nv::Error::Gsp("invalid GA104 armed SOR owner mask"))
    );
}

#[test]
fn rejects_x17_v104_armed_words_even_without_pending_privring_interrupts() {
    // x17 v104 cold boot with no monitor connected.
    const ASSEMBLY: [u32; 4] = [0xe50832e4, 0x8e94ab27, 0xd2a8634f, 0xd46ab83d];
    const ARMED: [u32; 4] = [0xfc426488, 0x7e11a38e, 0xb40d23e2, 0x0c198de6];

    struct V104;
    impl Mmio for V104 {
        fn read(&mut self, offset: u32) -> u32 {
            match offset {
                0x610060 => 0x0f0f,
                0x610074 => 0x0404,
                0x120058 | 0x12005c => 0,
                0x120070 => 0x100001,
                0x680300 | 0x680320 | 0x680340 | 0x680360 => {
                    ASSEMBLY[((offset - 0x680300) / 0x20) as usize]
                }
                0x688300 | 0x688320 | 0x688340 | 0x688360 => {
                    ARMED[((offset - 0x688300) / 0x20) as usize]
                }
                _ => panic!("unexpected read {offset:#x}"),
            }
        }
        fn write(&mut self, _: u32, _: u32) {
            panic!("unexpected write");
        }
    }

    let modes = HeadModes {
        ip_version: 0x04010000,
        present: 0xf,
        sleep: 0xf,
        snooze: 0,
        awake: 0,
    };
    let sample = modes.diagnose_sor_banks(&mut V104).unwrap();
    assert_eq!(sample.assembly, ASSEMBLY);
    assert_eq!(sample.armed, ARMED);
    for observation in [sample.before, sample.after_assembly, sample.after_armed] {
        assert_eq!((observation.intr0, observation.intr1), (0, 0));
        assert_eq!(observation.hub, [None; 8]);
    }
    assert_eq!(
        sample.decode_armed(),
        Err(sex_gpu_nv::Error::Gsp("invalid GA104 armed SOR owner mask"))
    );
}
