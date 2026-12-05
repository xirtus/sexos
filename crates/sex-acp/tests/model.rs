// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The ACP against a register model that behaves as the hardware is documented to:
//! power tiles that come up a few reads after being asked, a soft reset that
//! acknowledges, a PDM DMA whose "running" bit follows its enable, and a byte
//! counter that advances as the microphones record.
use sex_acp::{pdm, regs as r, Acp, Error, Generation, Mmio, Pins};
use std::collections::HashMap;

#[derive(Default)]
struct Model {
    regs: HashMap<u32, u32>,
    writes: Vec<(u32, u32)>,
    /// Reads of PGFSM_STATUS left before the tiles report on.
    power_reads: u32,
    reset_reads: u32,
    dma_reads: u32,
    /// Bytes the DMA records per counter read while running.
    rate: u64,
    counter: u64,
    dead: bool,
    stuck_reset: bool,
    slept_us: u64,
}

impl Model {
    fn new(revision: u8, pins: u32) -> Acp<Model> {
        let mut m = Model::default();
        m.regs.insert(r::PGFSM_STATUS, 0x1f);
        m.regs.insert(r::PIN_CONFIG, pins);
        m.power_reads = 3;
        Acp::new(m, revision).unwrap()
    }
    fn get(&self, o: u32) -> u32 { *self.regs.get(&o).unwrap_or(&0) }
    fn wrote(&self, o: u32) -> Vec<u32> { self.writes.iter().filter(|w| w.0 == o).map(|w| w.1).collect() }
}

impl Mmio for Model {
    fn read(&mut self, o: u32) -> u32 {
        if self.dead { return u32::MAX; }
        match o {
            r::PGFSM_STATUS if self.get(r::PGFSM_CONTROL) != 0 && self.get(o) != 0 => {
                if self.power_reads == 0 { self.regs.insert(o, 0); } else { self.power_reads -= 1; }
                self.get(o)
            }
            // A block that never takes the reset reads back nothing at all.
            r::SOFT_RESET if self.get(o) == 1 && self.stuck_reset => 0,
            r::SOFT_RESET if self.get(o) == 1 => {
                if self.reset_reads == 0 { r::SOFT_RESET_DONE | 1 } else { self.reset_reads -= 1; 1 }
            }
            r::WOV_PDM_DMA_ENABLE => {
                let v = self.get(o);
                if self.dma_reads > 0 { self.dma_reads -= 1; return v & r::PDM_DMA_RUN; }
                if v & r::PDM_DMA_RUN != 0 { r::PDM_DMA_RUN | r::PDM_DMA_RUNNING } else { 0 }
            }
            r::WOV_RX_LINEARPOSITIONCNTR_HIGH => {
                if self.get(r::WOV_PDM_DMA_ENABLE) & r::PDM_DMA_RUN != 0 { self.counter += self.rate; }
                (self.counter >> 32) as u32
            }
            r::WOV_RX_LINEARPOSITIONCNTR_LOW => self.counter as u32,
            _ => self.get(o),
        }
    }
    fn write(&mut self, o: u32, v: u32) {
        self.writes.push((o, v));
        match o {
            r::EXTERNAL_INTR_STAT | r::EXTERNAL_INTR_STAT1 => { let old = self.get(o); self.regs.insert(o, old & !v); }
            // Writing "running" alone stops the DMA.
            r::WOV_PDM_DMA_ENABLE if v == r::PDM_DMA_RUNNING => { self.regs.insert(o, 0); self.dma_reads = 2; }
            _ => { self.regs.insert(o, v); }
        }
    }
    fn delay_us(&mut self, us: u32) { self.slept_us += us as u64; }
}

#[test]
fn generations_come_from_the_pci_revision() {
    assert_eq!(Generation::from_revision(0x70), Ok(Generation::Acp70));
    assert_eq!(Generation::from_revision(0x71), Ok(Generation::Acp70));
    assert_eq!(Generation::from_revision(0x63), Ok(Generation::Acp63));
    assert_eq!(Generation::from_revision(0x01), Err(Error::Unsupported(1)));
}

#[test]
fn init_powers_up_resets_and_reports_the_pins() {
    let mut acp = Model::new(0x70, 5);
    acp.mmio.reset_reads = 2;
    let pins = acp.init().unwrap();
    assert_eq!(pins, Pins { config: 5, pdm: true, soundwire: false });
    let m = &acp.mmio;
    // ACP 7.0 asks for all five tiles, then host control, then reset raised and dropped.
    assert_eq!(m.wrote(r::PGFSM_CONTROL), vec![0x1f]);
    assert_eq!(m.wrote(r::CONTROL), vec![1]);
    assert_eq!(m.wrote(r::SOFT_RESET), vec![1, 0]);
    let at = |o: u32| m.writes.iter().position(|w| w.0 == o).unwrap();
    assert!(at(r::PGFSM_CONTROL) < at(r::CONTROL) && at(r::CONTROL) < at(r::SOFT_RESET));
    assert_eq!(m.get(r::ZSC_DSP_CTRL), 0);
    assert_eq!((m.get(r::EXTERNAL_INTR_ENB), m.get(r::EXTERNAL_INTR_CNTL), m.get(r::PME_EN)), (1, r::INTR_ERROR, 1));
    // No SoundWire wake asked for: the wake interrupts stay off.
    assert_eq!(m.get(r::EXTERNAL_INTR_CNTL1), 0);
}

#[test]
fn acp63_asks_for_one_tile_and_already_on_asks_for_none() {
    let mut acp = Model::new(0x63, 3);
    acp.mmio.regs.insert(r::PGFSM_STATUS, 2); // powered off
    assert!(acp.init().unwrap().soundwire);
    assert_eq!(acp.mmio.wrote(r::PGFSM_CONTROL), vec![1]);
    let mut on = Model::new(0x70, 0);
    on.mmio.regs.insert(r::PGFSM_STATUS, 0);
    assert_eq!(on.init().unwrap(), Pins { config: 0, pdm: false, soundwire: false });
    assert!(on.mmio.wrote(r::PGFSM_CONTROL).is_empty());
}

#[test]
fn soundwire_wake_is_armed_when_firmware_enabled_it() {
    let mut acp = Model::new(0x70, 2);
    acp.mmio.regs.insert(r::SW1_WAKE_EN, 1);
    let pins = acp.init().unwrap();
    assert!(pins.soundwire && !pins.pdm);
    assert_eq!(acp.mmio.get(r::EXTERNAL_INTR_CNTL1), r::INTR1_SDW_HOST_WAKE_70);
}

#[test]
fn pin_configurations_per_generation() {
    use Generation::*;
    let both = |g, c| { let p = Pins::decode(g, c); (p.pdm, p.soundwire) };
    assert_eq!(both(Acp70, 20), (true, false));
    assert_eq!(both(Acp63, 20), (false, false));
    assert_eq!(both(Acp70, 16), (false, true));
    assert_eq!(both(Acp70, 19), (true, true));
    assert_eq!(both(Acp63, 13), (true, true));
    assert_eq!(both(Acp70, 9), (false, false));
}

#[test]
fn a_dead_or_stuck_block_fails_instead_of_hanging() {
    let mut dead = Model::new(0x70, 5);
    dead.mmio.dead = true;
    assert_eq!(dead.init(), Err(Error::Absent));
    let mut stuck = Model::new(0x70, 5);
    stuck.mmio.stuck_reset = true;
    stuck.mmio.regs.insert(r::PGFSM_STATUS, 0); // already powered
    assert_eq!(stuck.init(), Err(Error::Timeout(r::SOFT_RESET)));
    // 2000 polls 5 µs apart: 10 ms, then it gives up.
    assert_eq!(stuck.mmio.slept_us, 10_000);
}

#[test]
fn pdm_capture_maps_the_ring_and_records() {
    let mut acp = Model::new(0x70, 5);
    acp.init().unwrap();
    let pages = [0x1_2345_0000u64, 0x8000_1000, 0x8000_5000, 0x2_0000_0000];
    let ring = pdm::Ring { pages: &pages, period_bytes: 4096 };
    let mut cap = pdm::Capture::new(&mut acp, &ring).unwrap();
    {
        let m = &acp.mmio;
        assert_eq!(m.get(r::ATU_BASE_ADDR_GRP_1), 0x0380_0000 | 1 << 31);
        assert_eq!(m.get(r::ATU_PAGE_SIZE_GRP_1), 2);
        // Page table: low word, then high word with the valid bit.
        assert_eq!((m.get(r::SCRATCH_REG_0), m.get(r::SCRATCH_REG_0 + 4)), (0x2345_0000, 1 | 1 << 31));
        assert_eq!((m.get(r::SCRATCH_REG_0 + 24), m.get(r::SCRATCH_REG_0 + 28)), (0, 2 | 1 << 31));
        assert_eq!(m.get(r::WOV_RX_RINGBUFADDR), r::PDM_MEM_WINDOW);
        assert_eq!(m.get(r::WOV_RX_RINGBUFSIZE), 16384);
        assert_eq!(m.get(r::WOV_RX_INTR_WATERMARK_SIZE), 4096);
        assert_eq!(m.get(r::ATU_CTRL), 1);
    }
    acp.mmio.counter = 1000; // left over from an earlier capture
    acp.mmio.rate = 3000;
    cap.start(&mut acp, 3).unwrap();
    {
        let m = &acp.mmio;
        assert_eq!((m.get(r::WOV_PDM_NO_OF_CHANNELS), m.get(r::WOV_PDM_DECIMATION_FACTOR)), (0, 2));
        assert_eq!(m.get(r::WOV_CLK_CTRL), 7);
        assert_eq!(m.get(r::WOV_MISC_CTRL) & r::WOV_GAIN_MASK, 3 << 3);
        assert_eq!(m.get(r::WOV_PDM_ENABLE), 1);
        assert_ne!(m.get(r::EXTERNAL_INTR_CNTL) & r::INTR_PDM_DMA, 0);
        assert_ne!(m.get(r::EXTERNAL_INTR_CNTL) & r::INTR_ERROR, 0, "the error interrupt stays on");
    }
    assert!(cap.is_running() && pdm::Capture::running(&mut acp));
    // Positions count from the start and wrap around the 16 KiB ring.
    let mut last = 0;
    for _ in 0..8 {
        let rec = cap.recorded(&mut acp);
        assert!(rec > last);
        last = rec;
    }
    assert!(cap.position(&mut acp) < 16384);
    cap.stop(&mut acp).unwrap();
    let m = &acp.mmio;
    assert_eq!(m.get(r::WOV_PDM_DMA_ENABLE), 0);
    assert_eq!(m.get(r::WOV_PDM_ENABLE), 0);
    assert_eq!(m.get(r::WOV_PDM_FIFO_FLUSH), 1);
    assert_eq!(m.get(r::EXTERNAL_INTR_CNTL) & r::INTR_PDM_DMA, 0);
    assert!(!cap.is_running());
}

#[test]
fn bad_rings_are_refused() {
    let mut acp = Model::new(0x70, 5);
    acp.init().unwrap();
    let odd = [0x1000u64, 0x2010];
    assert!(matches!(pdm::Capture::new(&mut acp, &pdm::Ring { pages: &odd, period_bytes: 4096 }), Err(Error::Ring)));
    let ok = [0x1000u64, 0x2000, 0x3000];
    assert!(matches!(pdm::Capture::new(&mut acp, &pdm::Ring { pages: &ok, period_bytes: 8192 }), Err(Error::Ring)));
    assert!(matches!(pdm::Capture::new(&mut acp, &pdm::Ring { pages: &[], period_bytes: 4096 }), Err(Error::Ring)));
    let many = vec![0x1000u64; 129];
    assert!(matches!(pdm::Capture::new(&mut acp, &pdm::Ring { pages: &many, period_bytes: 4096 }), Err(Error::Ring)));
}

#[test]
fn interrupts_are_taken_and_cleared() {
    let mut acp = Model::new(0x70, 5);
    acp.init().unwrap();
    acp.mmio.regs.insert(r::EXTERNAL_INTR_STAT, r::INTR_PDM_DMA | r::INTR_ERROR);
    acp.mmio.regs.insert(r::ERROR_STATUS, 7);
    let (stat, stat1) = acp.take_interrupts();
    assert_eq!((stat, stat1), (r::INTR_PDM_DMA | r::INTR_ERROR, 0));
    assert_eq!(acp.mmio.get(r::EXTERNAL_INTR_STAT), 0);
    assert_eq!(acp.mmio.get(r::ERROR_STATUS), 0);
    acp.deinit().unwrap();
    assert_eq!((acp.mmio.get(r::EXTERNAL_INTR_ENB), acp.mmio.get(r::ZSC_DSP_CTRL)), (0, 1));
}

#[test]
fn samples_become_sixteen_bit() {
    let f = [0x00, 0x00, 0x34, 0x12, 0x00, 0x00, 0x00, 0x80];
    assert_eq!(pdm::to_s16(f), [0x1234, i16::MIN]);
}
