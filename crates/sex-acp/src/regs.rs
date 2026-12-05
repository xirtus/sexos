// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! ACP register offsets (bytes from BAR0) and bits. The same layout serves ACP 6.3,
//! 7.0 and 7.1 for everything here; where 7.x differs it says so.

// ── Address translation (AXI to AXI ATU) ──────────────────────────────
/// Page size of translation group 1 (the PDM ring): [`PAGE_SIZE_4K`].
pub const ATU_PAGE_SIZE_GRP_1: u32 = 0x0c00;
/// Where group 1's page table sits in ACP SRAM, with [`ATU_GROUP_ENABLE`].
pub const ATU_BASE_ADDR_GRP_1: u32 = 0x0c04;
/// Write 1 after loading page tables: the ATU drops what it cached.
pub const ATU_CTRL: u32 = 0x0c40;
pub const ATU_GROUP_ENABLE: u32 = 1 << 31;
pub const PAGE_SIZE_4K: u32 = 2;
/// The page table area's address as the ATU sees ACP SRAM (the scratch registers).
pub const SRAM_PTE_BASE: u32 = 0x0380_0000;
/// A page table entry's high word has this bit set when the entry is valid.
pub const PTE_VALID: u32 = 1 << 31;

// ── Block control ─────────────────────────────────────────────────────
pub const SOFT_RESET: u32 = 0x1000;
/// Reset acknowledged (bit 0 and bit 16).
pub const SOFT_RESET_DONE: u32 = 0x0001_0001;
pub const CONTROL: u32 = 0x1004;
/// The audio DSP's clock gating; 0 while the host drives the ACP itself.
pub const ZSC_DSP_CTRL: u32 = 0x1014;
pub const PGFSM_CONTROL: u32 = 0x1024;
/// Zero once every power tile is on.
pub const PGFSM_STATUS: u32 = 0x1028;
/// ACP 6.3: one tile; ACP 7.x: five tiles.
pub const PGFSM_POWER_ON_63: u32 = 0x01;
pub const PGFSM_POWER_ON_70: u32 = 0x1f;
pub const PGFSM_STATUS_MASK_63: u32 = 0x03;
pub const PGFSM_STATUS_MASK_70: u32 = 0xff;
pub const PME_EN: u32 = 0x1400;
/// Which pins carry PDM microphones, SoundWire or I2S (firmware sets it).
pub const PIN_CONFIG: u32 = 0x1440;
pub const SW0_WAKE_EN: u32 = 0x1458;
pub const SW1_WAKE_EN: u32 = 0x1460;
pub const SW0_I2S_ERROR_REASON: u32 = 0x18b4;

// ── Interrupts to the host ────────────────────────────────────────────
pub const EXTERNAL_INTR_ENB: u32 = 0x1a00;
pub const EXTERNAL_INTR_CNTL: u32 = 0x1a04;
pub const EXTERNAL_INTR_CNTL1: u32 = 0x1a08;
/// Write a set bit back to clear it; writing zeros does nothing.
pub const EXTERNAL_INTR_STAT: u32 = 0x1a0c;
pub const EXTERNAL_INTR_STAT1: u32 = 0x1a10;
pub const ERROR_STATUS: u32 = 0x1a4c;
pub const SW1_I2S_ERROR_REASON: u32 = 0x1a50;
/// The PDM ring passed a watermark (a period was recorded).
pub const INTR_PDM_DMA: u32 = 1 << 16;
pub const INTR_SDW0: u32 = 1 << 21;
pub const INTR_ERROR: u32 = 1 << 29;
/// In `EXTERNAL_INTR_STAT1`: SoundWire manager 1.
pub const INTR1_SDW1: u32 = 1 << 2;
/// In `EXTERNAL_INTR_CNTL1` (ACP 7.x): SoundWire host wake, both managers.
pub const INTR1_SDW_HOST_WAKE_70: u32 = 0x00c0_0000;

// ── PDM microphones (the WOV block) ───────────────────────────────────
pub const WOV_PDM_ENABLE: u32 = 0x2c04;
/// Bit 0: run the DMA; bit 1 reads back "DMA running" and, written alone, stops it.
pub const WOV_PDM_DMA_ENABLE: u32 = 0x2c08;
pub const WOV_RX_RINGBUFADDR: u32 = 0x2c0c;
pub const WOV_RX_RINGBUFSIZE: u32 = 0x2c10;
pub const WOV_RX_LINKPOSITIONCNTR: u32 = 0x2c14;
/// Bytes recorded since the DMA was first set up, high then low word.
pub const WOV_RX_LINEARPOSITIONCNTR_HIGH: u32 = 0x2c18;
pub const WOV_RX_LINEARPOSITIONCNTR_LOW: u32 = 0x2c1c;
/// Bytes between period interrupts.
pub const WOV_RX_INTR_WATERMARK_SIZE: u32 = 0x2c20;
pub const WOV_PDM_FIFO_FLUSH: u32 = 0x2c24;
/// 0 = two channels.
pub const WOV_PDM_NO_OF_CHANNELS: u32 = 0x2c28;
pub const WOV_PDM_DECIMATION_FACTOR: u32 = 0x2c2c;
pub const WOV_MISC_CTRL: u32 = 0x2c5c;
pub const WOV_CLK_CTRL: u32 = 0x2c60;
pub const WOV_ERROR_STATUS: u32 = 0x2c68;
pub const PDM_DMA_RUN: u32 = 1 << 0;
pub const PDM_DMA_RUNNING: u32 = 1 << 1;
/// `WOV_MISC_CTRL` bits 4:3: microphone gain step 0..=3.
pub const WOV_GAIN_SHIFT: u32 = 3;
pub const WOV_GAIN_MASK: u32 = 0b11 << WOV_GAIN_SHIFT;
/// `WOV_CLK_CTRL`: the PDM clock rate selector for 48 kHz capture.
pub const PDM_CLK_48K: u32 = 7;
pub const PDM_DECIMATION_48K: u32 = 2;

/// Where the PDM ring appears to the ACP (translated by ATU group 1).
pub const PDM_MEM_WINDOW: u32 = 0x0400_0000;

// ── ACP SRAM through the host BAR ─────────────────────────────────────
/// The first scratch register: ACP SRAM as the host sees it. Page tables live here.
pub const SCRATCH_REG_0: u32 = 0x1_0000;
/// The PDM ring's page table, from the start of the scratch area.
pub const PDM_PTE_OFFSET: u32 = 0;
/// Pages the PDM page table may hold (its slot ends where SoundWire's begins).
pub const PDM_PTE_PAGES: u32 = 0x400 / 8;

/// Bytes of BAR0 a driver must see: through the PDM page table and the SoundWire
/// managers' page tables after it (`SCRATCH_REG_0` + 4 KiB).
pub const VIEW_BYTES: u32 = SCRATCH_REG_0 + 0x1000;
