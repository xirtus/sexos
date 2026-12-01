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
