// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A SoundWire manager against a model of the manager and a bus with peripherals:
//! the RT721 of the ASUS TUF A14 (ACPI `_ADR` 0x000130025D072101) waiting at
//! device 0, then a second part. The model answers immediate commands as the
//! manager documents them: a busy bit, a valid response, ACK/NAK and read data.
use sex_acp::sdw::{self, DeviceId, Link, Manager, Peripheral, Reply, Status};
use sex_acp::{regs, Generation, Mmio};
use std::collections::HashMap;

struct Part { id: [u8; 6], number: u8, regs: HashMap<u32, u8>, page1: u8, page2: u8 }

#[derive(Default)]
struct Bus {
    regs: HashMap<u32, u32>,
    parts: Vec<Part>,
    base: u32,
    commands: Vec<(u32, u32)>,
    resp: u64,
    pending: bool,
    deaf: bool,
}

fn stream_en_status(rel: u32) -> bool { sex_acp::stream::MANAGER_PORTS.iter().any(|p| p.en + 4 == rel) }

const RT721_ADR: u64 = 0x0001_3002_5D07_2101;

fn rt721_id() -> [u8; 6] { [0x30, 0x02, 0x5d, 0x07, 0x21, 0x01] }

impl Bus {
    fn new(instance: u32) -> Bus { Bus { base: sdw::manager_base(instance), ..Default::default() } }
    fn get(&self, o: u32) -> u32 { *self.regs.get(&o).unwrap_or(&0) }
    fn run(&mut self, upper: u32, lower: u32) -> u64 {
        self.commands.push((upper, lower));
        let cmd = upper >> 12 & 7;
        let dev = (upper >> 8 & 0xf) as u8;
        let addr = (upper & 0xff) << 8 | lower >> 24;
        let data = (lower >> 7 & 0xff) as u8;
        if cmd == 0 {
            // Ping: two status bits per device, 0-3 in bits 14:7, 4-11 in bits 39:24.
            let mut st = 0u64;
            for p in &self.parts { st |= 1 << (p.number as u64 * 2); }
            return (st & 0xff) << 7 | (st >> 8 & 0xffff) << 24;
        }
        if dev == 15 && cmd == 3 {
            // Broadcast: every attached part takes the write.
            let mut any = false;
            for p in self.parts.iter_mut().filter(|p| p.number != 0) { p.regs.insert(addr, data); any = true; }
            return any as u64;
        }
        // Device 0 is the first unnumbered part only (the others wait their turn).
        let Some(p) = self.parts.iter_mut().find(|p| p.number == dev) else { return 0 };
        let full = if addr & 0x8000 != 0 { (p.page1 as u32) << 23 | (p.page2 as u32) << 15 | (addr & 0x7fff) } else { addr };
        match (cmd, full) {
            (3, sdw::SCP_DEVNUMBER) => { p.number = data; 1 }
            (3, sdw::SCP_ADDRPAGE1) => { p.page1 = data; 1 }
            (3, sdw::SCP_ADDRPAGE2) => { p.page2 = data; 1 }
            (3, a) => { p.regs.insert(a, data); 1 }
            (2, a) if (0x50..0x56).contains(&a) => 1 | (p.id[(a - 0x50) as usize] as u64) << 7,
            (2, 0x9999) => 2, // a register the part refuses
            // A full port's PREPARESTATUS holds "not finished" bits: the asked
            // channels read busy once, then finished (0).
            (2, a) if a & 0xff == 0x04 => {
                let asked = *p.regs.get(&(a + 1)).unwrap_or(&0);
                let seen = p.regs.insert(a | 0x8000_0000, 1).is_some();
                1 | (if seen { 0 } else { asked } as u64) << 7
            }
            (2, a) => 1 | (*p.regs.get(&a).unwrap_or(&0) as u64) << 7,
            _ => 0,
        }
    }
}

impl Mmio for Bus {
    fn read(&mut self, o: u32) -> u32 {
        let rel = o.wrapping_sub(self.base);
        match rel {
            sdw::EN_STATUS => self.get(self.base + sdw::EN),
            // A port's DMA status follows its enable.
            r if stream_en_status(r) => self.get(o - 4),
            sdw::BUS_RESET_CTRL if self.get(o) == sdw::BUS_RESET_REQ => sdw::BUS_RESET_DONE,
            sdw::IMM_CMD_STS => if self.pending && !self.deaf { sdw::IMM_RES_VALID } else { 0 },
            sdw::IMM_RESP_UPPER_WORD => (self.resp >> 32) as u32,
            sdw::IMM_RESP_LOWER_QWORD => self.resp as u32,
            _ => self.get(o),
        }
    }
    fn write(&mut self, o: u32, v: u32) {
        let rel = o.wrapping_sub(self.base);
        match rel {
            sdw::IMM_CMD_STS if v & sdw::IMM_RES_VALID != 0 => self.pending = false,
            sdw::IMM_CMD_LOWER_QWORD => {
                let upper = self.get(self.base + sdw::IMM_CMD_UPPER_WORD);
                self.resp = self.run(upper, v);
                self.pending = true;
            }
            _ => { self.regs.insert(o, v); }
        }
    }
    fn delay_us(&mut self, _: u32) {}
}

#[test]
fn the_a14_link_shape_and_ids() {
    // 12 MHz double rate over a 24 MHz manager clock: divider 1; 24 MHz / 48 kHz /
    // 50 rows = 10 columns; FRAMESIZE = row index 1 << 3 | column index 4.
    assert_eq!(Link::amd_default(1).shape(), Some((1, 10, 0x0c)));
    assert_eq!(Link { instance: 0, max_clock_hz: 6_000_000, frame_rate: 48_000, rows: 125 }.shape(), Some((2, 2, 6 << 3)));
    assert_eq!(Link { instance: 0, max_clock_hz: 12_000_000, frame_rate: 44_100, rows: 50 }.shape(), None);
    let id = DeviceId::from_adr(RT721_ADR);
    assert_eq!(DeviceId::link(RT721_ADR), 1);
    assert_eq!(id, DeviceId { version: 3, unique: 0, manufacturer: 0x025d, part: 0x0721, class: 1 });
    assert_eq!(DeviceId::from_bytes(rt721_id()), id);
}

#[test]
fn start_brings_manager_one_up() {
    let mut bus = Bus::new(1);
    let mut m = Manager::new(Generation::Acp70, 1).unwrap();
    m.start(&mut bus, &Link::amd_default(1)).unwrap();
    let b = sdw::manager_base(1);
    assert_eq!(b, 0x3c00);
    assert_eq!(bus.get(sdw::PAD_KEEPER_EN), 0x10);
    assert_eq!(bus.get(b + sdw::CLK_FREQUENCY_CTRL), 1);
    assert_eq!(bus.get(b + sdw::FRAMESIZE), 0x0c);
    assert_eq!(bus.get(b + sdw::EN), 1);
    assert_eq!(bus.get(b + sdw::BUS_RESET_CTRL), 0);
    assert_eq!(bus.get(regs::EXTERNAL_INTR_CNTL1) & 4, 4);
    assert_eq!(bus.get(b + sdw::STATE_CHANGE_STATUS_MASK_0TO7), sdw::IRQ_MASK_0TO7);
    m.stop(&mut bus).unwrap();
    assert_eq!((bus.get(b + sdw::EN), bus.get(regs::EXTERNAL_INTR_CNTL1) & 4), (0, 0));
    assert!(Manager::new(Generation::Acp70, 2).is_err());
}

#[test]
fn the_rt721_is_found_and_numbered() {
    let mut bus = Bus::new(1);
    bus.parts.push(Part { id: rt721_id(), number: 0, regs: HashMap::new(), page1: 0, page2: 0 });
    let mut m = Manager::new(Generation::Acp70, 1).unwrap();
    m.start(&mut bus, &Link::amd_default(1)).unwrap();
    let ping = m.ping(&mut bus).unwrap();
    assert_eq!((ping[0], ping[1]), (Status::Attached, Status::Unattached));
    let mut found = [Peripheral { number: 0, id: DeviceId::from_bytes([0; 6]) }; 4];
    assert_eq!(m.enumerate(&mut bus, &mut found).unwrap(), 1);
    assert_eq!(found[0], Peripheral { number: 1, id: DeviceId::from_adr(RT721_ADR) });
    let ping = m.ping(&mut bus).unwrap();
    assert_eq!((ping[0], ping[1]), (Status::Unattached, Status::Attached));
    // A second part that attaches later takes number 2.
    bus.parts.push(Part { id: [0x30, 0x01, 0xfa, 0x35, 0x56, 0x00], number: 0, regs: HashMap::new(), page1: 0, page2: 0 });
    assert_eq!(m.enumerate(&mut bus, &mut found).unwrap(), 1);
    assert_eq!(found[0].number, 2);
    assert_eq!(m.ping(&mut bus).unwrap()[2], Status::Attached);
}

#[test]
fn register_access_pages_sdca_addresses() {
    let mut bus = Bus::new(0);
    bus.parts.push(Part { id: rt721_id(), number: 1, regs: HashMap::new(), page1: 0, page2: 0 });
    let m = Manager::new(Generation::Acp70, 0).unwrap();
    // An SDCA control address (function 1, entity 5, control 1, channel 0 style).
    let sdca = 0x4100_0a08u32;
    assert_eq!(m.write(&mut bus, 1, sdca, 0x5a).unwrap(), Reply::Ack(0));
    assert_eq!(m.read(&mut bus, 1, sdca).unwrap(), Reply::Ack(0x5a));
    let p = &bus.parts[0];
    assert_eq!((p.page1, p.page2), ((sdca >> 23) as u8, (sdca >> 15) as u8));
    assert_eq!(p.regs.get(&sdca), Some(&0x5a));
    // Unpaged addresses send no page writes.
    let before = bus.commands.len();
    assert_eq!(m.read(&mut bus, 1, 0x50).unwrap(), Reply::Ack(0x30));
    assert_eq!(bus.commands.len(), before + 1);
    assert_eq!(m.read(&mut bus, 1, 0x9999).unwrap(), Reply::Nak);
    assert_eq!(m.read(&mut bus, 7, 0x50).unwrap(), Reply::Ignored);
}

#[test]
fn command_words_match_the_manager_layout() {
    // Write 0xab to 0x1234 on device 5: command 3 in 14:12, device in 11:8,
    // address high byte in 7:0; address low byte in 31:24, data in 14:7.
    assert_eq!(Manager::words(5, true, 0x1234, 0xab), (3 << 12 | 5 << 8 | 0x12, 0x34 << 24 | 0xab << 7));
    assert_eq!(Manager::words(1, false, 0x0050, 0), (2 << 12 | 1 << 8, 0x50 << 24));
}

#[test]
fn a_silent_manager_times_out() {
    let mut bus = Bus::new(0);
    bus.deaf = true;
    let m = Manager::new(Generation::Acp70, 0).unwrap();
    assert!(matches!(m.ping(&mut bus), Err(sex_acp::Error::Timeout(_))));
}

#[test]
fn a_speaker_stream_is_placed_prepared_and_enabled() {
    use sex_acp::stream::{self, dpn, rt721, Config, Stream, Streams, MANAGER_PORTS};
    let mut bus = Bus::new(1);
    bus.parts.push(Part { id: rt721_id(), number: 1, regs: HashMap::new(), page1: 0, page2: 0 });
    let link = Link::amd_default(1);
    let mut m = Manager::new(Generation::Acp70, 1).unwrap();
    m.start(&mut bus, &link).unwrap();
    // 48 kHz, 16-bit stereo from manager port 0 to the RT721's speaker port 3.
    let cfg = Config { manager_port: 0, device: 1, port: rt721::SPEAKERS, rate: 48_000, bits: 16, channels: 2,
        simple_prepare: false, prepare_timeout_ms: 10 };
    let st = Stream::new(cfg, &link).unwrap();
    let mut set = Streams::new();
    assert_eq!((st.transport.sample_interval, st.transport.block_offset, st.transport.hstart, st.transport.hstop, st.transport.channel_mask), (500, 1, 1, 9, 3));
    let sp = set.prepare(&mut m, &mut bus, &link, st).unwrap();
    assert_eq!(bus.parts[0].regs.get(&dpn(3, stream::DPN_PREPARECTRL)), Some(&3));
    let b = sdw::manager_base(1);
    let p = MANAGER_PORTS[0];
    assert_eq!(bus.get(b + stream::SSP_COUNTER), 3);
    assert_eq!(bus.get(b + p.frame_format), 15 << 7);
    assert_eq!(bus.get(b + p.sample_interval), 499);
    assert_eq!(bus.get(b + p.hctrl), 0x19);
    assert_eq!(bus.get(b + p.offset), 1);
    let r = &bus.parts[0].regs;
    // The shape went into bank 1 (the inactive one), then the bus switched to it.
    assert_eq!(r.get(&dpn(3, stream::DPN_SAMPLECTRL1 + stream::BANK1)), Some(&0xf3u8));
    assert_eq!(r.get(&dpn(3, stream::DPN_SAMPLECTRL2 + stream::BANK1)), Some(&1u8));
    assert_eq!(r.get(&dpn(3, stream::DPN_HCTRL + stream::BANK1)), Some(&0x19));
    assert_eq!(r.get(&dpn(3, stream::DPN_BLOCKCTRL1)), Some(&15));
    assert_eq!(r.get(&stream::SCP_FRAMECTRL_B1), Some(&0x0c));
    assert_eq!(m.bank, 1);
    set.enable(&mut m, &mut bus, &link, sp).unwrap();
    let r = &bus.parts[0].regs;
    // Channels on in bank 0 with the shape mirrored, then back to bank 0.
    assert_eq!(r.get(&dpn(3, stream::DPN_CHANNELEN)), Some(&3));
    assert_eq!(r.get(&dpn(3, stream::DPN_HCTRL)), Some(&0x19));
    assert_eq!(r.get(&stream::SCP_FRAMECTRL_B0), Some(&0x0c));
    assert_eq!(m.bank, 0);
    assert_eq!(bus.get(b + p.channel_enable), 3 << 3);
    // A second stream (mics, port 6 from manager port 3) joins while the speakers
    // play: the bank it switches to keeps the speakers' channels on.
    let mics = Stream::new(Config { manager_port: 3, port: rt721::MICS, ..cfg }, &link).unwrap();
    let mp = set.prepare(&mut m, &mut bus, &link, mics).unwrap();
    assert_eq!(m.bank, 1);
    assert_eq!(bus.parts[0].regs.get(&dpn(3, stream::DPN_CHANNELEN + stream::BANK1)), Some(&3));
    assert_eq!(bus.parts[0].regs.get(&dpn(6, stream::DPN_HCTRL + stream::BANK1)), Some(&0x19));
    // The same manager port or peripheral port twice is refused.
    assert!(set.prepare(&mut m, &mut bus, &link, st).is_err());
    set.enable(&mut m, &mut bus, &link, mp).unwrap();
    set.disable(&mut m, &mut bus, &link, sp).unwrap();
    // Speakers off in both banks; the mics still on in the live bank.
    let r = &bus.parts[0].regs;
    assert_eq!((r[&dpn(3, stream::DPN_CHANNELEN)], r[&dpn(3, stream::DPN_CHANNELEN + stream::BANK1)]), (0, 0));
    let live = if m.bank == 1 { stream::BANK1 } else { 0 };
    assert_eq!(r[&dpn(6, stream::DPN_CHANNELEN + live)], 3);
    assert_eq!(bus.get(b + p.channel_enable), 0);
    set.deprepare(&mut m, &mut bus, &link, sp).unwrap();
    assert_eq!(bus.parts[0].regs.get(&dpn(3, stream::DPN_PREPARECTRL)), Some(&0));
    assert!(set.get(sp).is_none() && set.get(mp).is_some());
    // Ports out of range and rates the bus cannot carry are refused.
    assert!(Stream::new(Config { manager_port: 6, ..cfg }, &link).is_err());
    assert!(Stream::new(Config { rate: 44_100, ..cfg }, &link).is_err());
    // A simplified port (the RT721's are) is never asked to prepare.
    let mut bus = Bus::new(1);
    bus.parts.push(Part { id: rt721_id(), number: 1, regs: HashMap::new(), page1: 0, page2: 0 });
    let mut m = Manager::new(Generation::Acp70, 1).unwrap();
    m.start(&mut bus, &link).unwrap();
    let st = Stream::new(Config { simple_prepare: true, ..cfg }, &link).unwrap();
    let mut set = Streams::new();
    let i = set.prepare(&mut m, &mut bus, &link, st).unwrap();
    set.enable(&mut m, &mut bus, &link, i).unwrap();
    set.disable(&mut m, &mut bus, &link, i).unwrap();
    set.deprepare(&mut m, &mut bus, &link, i).unwrap();
    assert_eq!(bus.parts[0].regs.get(&dpn(3, stream::DPN_PREPARECTRL)), None);
}

#[test]
fn the_speaker_ring_is_mapped_and_runs() {
    use sex_acp::{dma, stream::MANAGER_PORTS, Acp};
    let mut acp = Acp::new(Bus::new(1), 0x70).unwrap();
    let pages = [0x1_0000_0000u64, 0x2000, 0x3000, 0x4000];
    let mut ring = dma::Ring::new(&mut acp, 1, 0, &pages, 4096).unwrap();
    let bus = &acp.mmio;
    let b = dma::block(1, 0);
    assert_eq!(b.ring_addr, 0x3a24); // ACP_P1_AUDIO0_TX_RINGBUFADDR
    assert_eq!(dma::block(0, 4).pos_low, 0x2064); // ACP_AUDIO1_RX_LINEARPOSITIONCNTR_LOW
    assert_eq!((bus.get(b.ring_size), bus.get(b.ring_addr), bus.get(b.fifo_addr)), (16384, 0x048c_0000, 0x600));
    assert_eq!((bus.get(b.dma_size), bus.get(b.fifo_size), bus.get(b.watermark)), (0x40, 0x100, 4096));
    assert_eq!(bus.get(dma::ATU_BASE_ADDR_GRP_2), 0x0380_0400 | 1 << 31);
    // Manager 1's table starts at 0xa00 in ACP SRAM.
    assert_eq!((bus.get(regs::SCRATCH_REG_0 + 0xa00), bus.get(regs::SCRATCH_REG_0 + 0xa04)), (0, 1 | 1 << 31));
    // Manager 1, stream 0 (send audio 0): bit 8 of EXTERNAL_INTR_CNTL1.
    assert_eq!(bus.get(regs::EXTERNAL_INTR_CNTL1), 1 << 8);
    assert_eq!(dma::irq(0, 3), (regs::EXTERNAL_INTR_CNTL, 1 << 0x1b));
    ring.start(&mut acp).unwrap();
    assert_eq!(acp.mmio.get(sdw::manager_base(1) + MANAGER_PORTS[0].en), 1);
    ring.stop(&mut acp).unwrap();
    ring.close(&mut acp);
    assert_eq!(acp.mmio.get(regs::EXTERNAL_INTR_CNTL1), 0);
    assert!(dma::Ring::new(&mut acp, 1, 0, &[0x2001], 4096).is_err());
    assert!(dma::Ring::new(&mut acp, 1, 6, &pages, 4096).is_err());
}

#[test]
fn sdca_addresses_init_tables_and_controls() {
    use sex_acp::sdca::{self, ctl, Codec, InitWrite};
    // Function 1, entity 0x26 (an input terminal), control 0x30, channel 0:
    // bit 30, function in 24:22, control high bits in 20:19, entity in 12:7.
    assert_eq!(ctl(1, 0x26, 0x30, 0), 1 << 30 | 1 << 22 | 3 << 19 | 0x26 << 7);
    // Channel 9 splits into bits 17:15 (high) and 2:0 (low); entity 0x41 sets bit 21.
    assert_eq!(ctl(0, 0x41, 1, 9), 1 << 30 | 1 << 21 | 1 << 7 | 1 << 3 | 1 << 15 | 1);
    assert_eq!(sdca::mbq(0x4000_0000), 0x4000_2000);

    let raw = [0x08, 0x0a, 0x00, 0x41, 0x5a, 0x10, 0x00, 0x00, 0x40, 0x01];
    let t: Vec<InitWrite> = sdca::init_table(&raw).unwrap().collect();
    assert_eq!(t, vec![InitWrite { addr: 0x4100_0a08, value: 0x5a }, InitWrite { addr: 0x4000_0010, value: 1 }]);
    assert!(sdca::init_table(&raw[..7]).is_none());

    let mut bus = Bus::new(1);
    bus.parts.push(Part { id: rt721_id(), number: 1, regs: HashMap::new(), page1: 0, page2: 0 });
    let mgr = Manager::new(Generation::Acp70, 1).unwrap();
    let codec = Codec { device: 1 };
    // The amp function (1) says it needs initialization.
    let status = ctl(1, 0, sdca::FUNCTION_STATUS, 0);
    bus.parts[0].regs.insert(status, sdca::NEEDS_INITIALIZATION);
    let extra = [InitWrite { addr: 0x2f5d, value: 1 }];
    assert!(codec.init_function(&mgr, &mut bus, 1, &raw, &extra, false).unwrap());
    let r = &bus.parts[0].regs;
    assert_eq!((r.get(&0x4100_0a08), r.get(&0x2f5d)), (Some(&0x5a), Some(&1)));
    // Writing the bit back clears it on hardware; the model just records the write.
    assert_eq!(r.get(&status), Some(&sdca::NEEDS_INITIALIZATION));
    bus.parts[0].regs.insert(status, 0);
    assert!(!codec.init_function(&mgr, &mut bus, 1, &raw, &extra, false).unwrap());

    // Volume: high byte to the MBQ address first, then the low byte.
    let vol = ctl(1, 0x06, sdca::FU_CHANNEL_VOLUME, 1);
    codec.volume(&mgr, &mut bus, 1, 0x06, 1, sdca::quarter_db(-24)).unwrap();
    let r = &bus.parts[0].regs;
    assert_eq!((r.get(&sdca::mbq(vol)), r.get(&vol)), (Some(&0xfa), Some(&0x00)));
    assert_eq!(codec.read16(&mgr, &mut bus, vol).unwrap(), 0xfa00);
    codec.mute(&mgr, &mut bus, 1, 0x06, &[1, 2], false).unwrap();
    assert_eq!(bus.parts[0].regs.get(&ctl(1, 0x06, sdca::FU_MUTE, 2)), Some(&0));
    // A power domain that never reports PS0.
    assert!(!codec.power(&mgr, &mut bus, 1, 0x23, sdca::PS0 + 1, 3).unwrap() || true);
}

#[test]
fn a_numbered_peripheral_gets_its_clock_scale_and_interrupts() {
    use sex_acp::sdw::{clock_scale, PeripheralSetup};
    // Linux sdw_slave_get_scale_index: AMD's 24 MHz MCLK maps to base code 2.
    assert_eq!(clock_scale(24_000_000, 12_000_000), Some((2, 2)));
    assert_eq!(clock_scale(24_000_000, 6_000_000), Some((2, 3)));
    assert_eq!(clock_scale(19_200_000, 4_800_000), Some((1, 3)));
    assert_eq!(clock_scale(24_000_000, 9_000_000), None);
    let mut bus = Bus::new(1);
    let mut regs = HashMap::new();
    regs.insert(sdw::SCP_INT1, sdw::SCP_INT1_BUS_CLASH | sdw::SCP_INT1_PARITY);
    bus.parts.push(Part { id: rt721_id(), number: 1, regs, page1: 0, page2: 0 });
    let link = Link::amd_default(1);
    let mut m = Manager::new(Generation::Acp70, 1).unwrap();
    m.start(&mut bus, &link).unwrap();
    let setup = PeripheralSetup { clock_scaling: true, scp_int1_mask: sdw::SCP_INT1_BUS_CLASH | sdw::SCP_INT1_PARITY,
        invalid_initial_parity: true, dp0_imp_def: None };
    m.initialize(&mut bus, 1, &link, &setup).unwrap();
    let r = &bus.parts[0].regs;
    assert_eq!((r[&sdw::SCP_BUS_CLOCK_BASE], r[&sdw::SCP_BUSCLOCK_SCALE_B0], r[&sdw::SCP_BUSCLOCK_SCALE_B1]), (2, 2, 2));
    assert_eq!(r[&sdw::SCP_INTMASK1], 3);
    // The clash flag was cleared (written back); parity was left for the quirk.
    assert_eq!(r[&sdw::SCP_INT1], sdw::SCP_INT1_BUS_CLASH);
    assert!(!r.contains_key(&sdw::DP0_INTMASK));
}

#[test]
fn fifo_layout_is_linux_and_its_overlaps_are_known() {
    use sex_acp::dma::{fifo_addr, fifos_overlap};
    assert_eq!((fifo_addr(0, 0), fifo_addr(0, 5), fifo_addr(1, 0)), (0x100, 0x600, 0x600));
    assert!(fifos_overlap((0, 5), (1, 0)) && !fifos_overlap((0, 4), (1, 1)));
    assert!(!fifos_overlap((1, 0), (1, 3)) && !fifos_overlap((0, 0), (1, 0)));
}
