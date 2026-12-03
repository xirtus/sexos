// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Push buffers: the method stream the GPU's host engine reads through a channel's
//! GPFIFO, and the 8-byte GPFIFO entries that point at it.
//!
//! Formats and method offsets are NVIDIA's `clc56f.h` (AMPERE_CHANNEL_GPFIFO_A),
//! `clc7c0.h` (AMPERE_COMPUTE_B) and `clc361.h` (VOLTA_USERMODE_A), MIT, committed in
//! `nvidia-classes/`; `tests/classes.rs` checks the constants here against them.

/// RM classes for compute on GA10x.
pub const AMPERE_CHANNEL_GPFIFO_A: u32 = 0xc56f;
pub const AMPERE_COMPUTE_B: u32 = 0xc7c0;
pub const AMPERE_DMA_COPY_B: u32 = 0xc7b5;
pub const VOLTA_USERMODE_A: u32 = 0xc361;

/// The subchannel Satin binds the compute class to (NVK uses the same).
pub const SUBC_COMPUTE: u32 = 1;
pub const SUBC_COPY: u32 = 4;

pub mod method {
    pub const SET_OBJECT: u32 = 0x0000;
    pub const SET_REPORT_SEMAPHORE_A: u32 = 0x1b00;
    pub const SET_REPORT_SEMAPHORE_B: u32 = 0x1b04;
    pub const SET_REPORT_SEMAPHORE_C: u32 = 0x1b08;
    pub const SET_REPORT_SEMAPHORE_D: u32 = 0x1b0c;
    pub const LINE_LENGTH_IN: u32 = 0x0180;
    pub const LINE_COUNT: u32 = 0x0184;
    pub const OFFSET_OUT_UPPER: u32 = 0x0188;
    pub const OFFSET_OUT: u32 = 0x018c;
    pub const LAUNCH_DMA: u32 = 0x01b0;
    pub const LOAD_INLINE_DATA: u32 = 0x01b4;
    pub const INVALIDATE_SKED_CACHES: u32 = 0x0298;
    pub const SET_SHADER_SHARED_MEMORY_WINDOW_A: u32 = 0x02a0;
    pub const SET_SHADER_SHARED_MEMORY_WINDOW_B: u32 = 0x02a4;
    pub const SEND_PCAS_A: u32 = 0x02b4;
    pub const SEND_SIGNALING_PCAS2_B: u32 = 0x02c0;
    pub const SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A: u32 = 0x02e4;
    pub const SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_B: u32 = 0x02e8;
    pub const SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_C: u32 = 0x02ec;
    pub const SET_SHADER_LOCAL_MEMORY_A: u32 = 0x0790;
    pub const SET_SHADER_LOCAL_MEMORY_B: u32 = 0x0794;
    pub const SET_SHADER_LOCAL_MEMORY_WINDOW_A: u32 = 0x07b0;
    pub const SET_SHADER_LOCAL_MEMORY_WINDOW_B: u32 = 0x07b4;
    pub const INVALIDATE_SHADER_CACHES_NO_WFI: u32 = 0x1698;
}

/// `SEND_SIGNALING_PCAS2_B.PCAS_ACTION = INVALIDATE_COPY_SCHEDULE`.
pub const PCAS_ACTION_INVALIDATE_COPY_SCHEDULE: u32 = 3;
/// `VOLTA_USERMODE_A.NOTIFY_CHANNEL_PENDING`: the doorbell, written with the channel's work-submit token.
pub const USERMODE_NOTIFY_CHANNEL_PENDING: u32 = 0x90;

pub const REPORT_SEMAPHORE_D_ONE_WORD: u32 = 1 << 28;
/// `INVALIDATE_SHADER_CACHES_NO_WFI`: INSTRUCTION (0), GLOBAL_DATA (4), CONSTANT (12).
pub const INVALIDATE_NO_WFI_ALL: u32 = 0x1011;
/// `LAUNCH_DMA`: DST_MEMORY_LAYOUT = PITCH (0:0), SEMAPHORE_STRUCT_SIZE = ONE_WORD (12:12).
pub const LAUNCH_DMA_PITCH_ONE_WORD: u32 = 0x1 | (1 << 12);

/// `NVC56F_DMA_SEC_OP_*`.
const SEC_OP_INC_METHOD: u32 = 1;
const SEC_OP_NON_INC_METHOD: u32 = 3;
const SEC_OP_IMMD_DATA_METHOD: u32 = 4;
const SEC_OP_ONE_INC: u32 = 5;

/// The header word: `SEC_OP[31:29] COUNT[28:16] SUBCHANNEL[15:13] ADDRESS[11:0] (method >> 2)`.
pub fn header(sec_op: u32, subc: u32, method: u32, count: u32) -> u32 {
    debug_assert!(method % 4 == 0 && method >> 2 <= 0xfff && count <= 0x1fff && subc < 8);
    (sec_op << 29) | (count << 16) | (subc << 13) | (method >> 2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Full,
    TooManyArgs,
    FieldOutOfRange(&'static str),
}

/// A push buffer being written into caller memory (no allocation).
pub struct Push<'a> {
    buf: &'a mut [u32],
    len: usize,
}

impl<'a> Push<'a> {
    pub fn new(buf: &'a mut [u32]) -> Push<'a> {
        Push { buf, len: 0 }
    }
    pub fn words(&self) -> &[u32] {
        &self.buf[..self.len]
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn put(&mut self, w: u32) -> Result<(), Error> {
        let slot = self.buf.get_mut(self.len).ok_or(Error::Full)?;
        *slot = w;
        self.len += 1;
        Ok(())
    }
    /// Methods `method, method+4, ...` each take one argument.
    pub fn inc(&mut self, subc: u32, method: u32, args: &[u32]) -> Result<(), Error> {
        if args.len() > 0x1fff {
            return Err(Error::TooManyArgs);
        }
        self.put(header(SEC_OP_INC_METHOD, subc, method, args.len() as u32))?;
        args.iter().try_for_each(|a| self.put(*a))
    }
    /// Every argument goes to the same method (streams, such as inline data).
    pub fn non_inc(&mut self, subc: u32, method: u32, args: &[u32]) -> Result<(), Error> {
        if args.len() > 0x1fff {
            return Err(Error::TooManyArgs);
        }
        self.put(header(SEC_OP_NON_INC_METHOD, subc, method, args.len() as u32))?;
        args.iter().try_for_each(|a| self.put(*a))
    }
    /// The first argument to `method`, the rest to `method + 4`.
    pub fn one_inc(&mut self, subc: u32, method: u32, args: &[u32]) -> Result<(), Error> {
        self.put(header(SEC_OP_ONE_INC, subc, method, args.len() as u32))?;
        args.iter().try_for_each(|a| self.put(*a))
    }
    /// A 13-bit value carried in the header itself.
    pub fn immd(&mut self, subc: u32, method: u32, value: u32) -> Result<(), Error> {
        debug_assert!(value <= 0x1fff);
        self.put(header(SEC_OP_IMMD_DATA_METHOD, subc, method, value))
    }
}

/// One GPFIFO entry: a push buffer segment at GPU address `addr`, `words` long.
/// `ENTRY0.GET[31:2]` = address bits 31:2, `ENTRY1.GET_HI[7:0]` = bits 39:32,
/// `ENTRY1.LENGTH[30:10]` = length in words.
pub fn gp_entry(addr: u64, words: u32) -> u64 {
    try_gp_entry(addr, words).expect("unrepresentable GPFIFO push segment")
}

/// Validate the entire push-buffer fetch before building a normal (non-opcode) entry.
pub fn try_gp_entry(addr: u64, words: u32) -> Option<u64> {
    if words == 0 || words >= 1 << 21 || addr % 4 != 0
        || addr > (1u64 << 40) - u64::from(words) * 4 {
        return None;
    }
    let e0 = addr as u32;
    let e1 = (addr >> 32) as u32 | (words << 10);
    Some((e1 as u64) << 32 | e0 as u64)
}

/// Per-channel compute state, sent once after the channel is made: bind the class and
/// place the shared- and local-memory windows and the local-memory (scratch) buffer.
pub struct ComputeSetup {
    pub local_memory: u64,
    pub local_memory_bytes: u64,
    /// Bytes of scratch per thread per SM (`SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_*`).
    pub local_per_sm: u64,
    pub max_sm_count: u32,
}

/// The shared- and local-memory windows: where in a shader's generic address space
/// `__shared__` and local memory appear. NVK's values for Volta and later.
pub const SHARED_WINDOW: u64 = 0xfe00_0000;
pub const LOCAL_WINDOW: u64 = 0xff00_0000;

pub fn compute_setup(p: &mut Push, s: &ComputeSetup) -> Result<(), Error> {
    // clc7c0.h: ADDRESS_UPPER is 17 bits, SIZE_UPPER is 8 bits,
    // and MAX_SM_COUNT is 9 bits.
    if s.local_memory >= 1 << 49 {
        return Err(Error::FieldOutOfRange("SHADER_LOCAL_MEMORY_ADDRESS"));
    }
    if s.local_per_sm >= 1 << 40 {
        return Err(Error::FieldOutOfRange("SHADER_LOCAL_MEMORY_NON_THROTTLED_SIZE"));
    }
    if s.max_sm_count >= 1 << 9 {
        return Err(Error::FieldOutOfRange("MAX_SM_COUNT"));
    }
    p.inc(SUBC_COMPUTE, method::SET_OBJECT, &[AMPERE_COMPUTE_B])?;
    p.inc(SUBC_COMPUTE, method::SET_SHADER_SHARED_MEMORY_WINDOW_A, &[(SHARED_WINDOW >> 32) as u32, SHARED_WINDOW as u32])?;
    p.inc(SUBC_COMPUTE, method::SET_SHADER_LOCAL_MEMORY_WINDOW_A, &[(LOCAL_WINDOW >> 32) as u32, LOCAL_WINDOW as u32])?;
    p.inc(SUBC_COMPUTE, method::SET_SHADER_LOCAL_MEMORY_A, &[(s.local_memory >> 32) as u32, s.local_memory as u32])?;
    p.inc(
        SUBC_COMPUTE,
        method::SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A,
        &[(s.local_per_sm >> 32) as u32, s.local_per_sm as u32, s.max_sm_count],
    )?;
    let _ = s.local_memory_bytes;
    Ok(())
}

/// Launch the grid whose QMD is at `qmd` (256-byte aligned).
pub fn dispatch(p: &mut Push, qmd: u64) -> Result<(), Error> {
    // clc7c0.h: SEND_PCAS_A.QMD_ADDRESS_SHIFTED8 is a 32-bit field.
    if qmd % 256 != 0 || qmd >= 1 << 40 {
        return Err(Error::FieldOutOfRange("QMD_ADDRESS_SHIFTED8"));
    }
    p.inc(SUBC_COMPUTE, method::INVALIDATE_SHADER_CACHES_NO_WFI, &[INVALIDATE_NO_WFI_ALL])?;
    p.inc(SUBC_COMPUTE, method::SEND_PCAS_A, &[(qmd >> 8) as u32])?;
    p.inc(SUBC_COMPUTE, method::SEND_SIGNALING_PCAS2_B, &[PCAS_ACTION_INVALIDATE_COPY_SCHEDULE])
}

/// Copy `words` into GPU memory at `dst` through the compute class's inline-to-memory
/// engine (small uploads: root tables, QMDs, shader code).
pub fn upload_inline(p: &mut Push, dst: u64, words: &[u32]) -> Result<(), Error> {
    let bytes = (words.len() * 4) as u32;
    p.inc(SUBC_COMPUTE, method::LINE_LENGTH_IN, &[bytes, 1, (dst >> 32) as u32, dst as u32])?;
    p.inc(SUBC_COMPUTE, method::LAUNCH_DMA, &[LAUNCH_DMA_PITCH_ONE_WORD])?;
    p.non_inc(SUBC_COMPUTE, method::LOAD_INLINE_DATA, words)
}

/// After all prior work: write `payload` to `addr` (a fence the CPU or another queue waits on).
pub fn release_semaphore(p: &mut Push, addr: u64, payload: u32) -> Result<(), Error> {
    // SET_REPORT_SEMAPHORE_D: OPERATION = RELEASE (1:0 = 0), FLUSH_DISABLE = FALSE,
    // STRUCTURE_SIZE = ONE_WORD (28:28 = 1), AWAKEN_ENABLE = FALSE.
    let d = REPORT_SEMAPHORE_D_ONE_WORD;
    p.inc(SUBC_COMPUTE, method::SET_REPORT_SEMAPHORE_A, &[(addr >> 32) as u32, addr as u32, payload, d])
}

const CE_VA_LIMIT: u64 = 1 << 49;
const CE_FLUSH_ENABLE: u32 = 1 << 2;
const CE_RELEASE_ONE_WORD: u32 = 1 << 3;
const CE_INTERRUPT_NON_BLOCKING: u32 = 2 << 5;
const CE_DISABLE_PLC: u32 = 1 << 26;
// R535 UVM uvm_hal_volta_ce_memcopy applies the class PLC mode to each launch.
// uvm_hal_ampere_ce_plc_mode_c7b5 sets LAUNCH_DMA.DISABLE_PLC (bit 26).
const CE_COPY_WITH_FLUSH: u32 = 2 | CE_FLUSH_ENABLE | (1 << 7) | (1 << 8) | CE_DISABLE_PLC;

/// Encode the terminal AMPERE_DMA_COPY_B tracking semaphore used by NVIDIA R535 UVM.
/// Append it after the copy methods on the same bound copy subchannel. The caller
/// supplies a separate, aligned coherent GPU VA initialized to a different value
/// and keeps the mapping live until teardown is verified.
pub fn copy_terminal_sys_fence(fence: u64, payload: u32) -> Option<[u32; 6]> {
    copy_terminal_sys_fence_irq(fence, payload, false)
}

/// Opt-in source probe for C7B5's NON_BLOCKING interrupt type. The caller
/// must keep the PCI vector masked until the shared VFN dispatcher is ready.
/// The ordinary one-word fence and its verification remain mandatory.
pub fn copy_terminal_sys_fence_irq(
    fence: u64, payload: u32, nonblocking_irq: bool,
) -> Option<[u32; 6]> {
    if fence > CE_VA_LIMIT - 4 || fence % 4 != 0 {
        return None;
    }

    // R535 535.113.01 uvm_volta_ce.c releases a one-word semaphore with
    // DATA_TRANSFER_TYPE=NONE and FLUSH_TYPE=SYS (both zero). Its C7B5
    // plc_mode implementation in uvm_ampere_ce.c adds DISABLE_PLC.
    Some([
        header(SEC_OP_INC_METHOD, SUBC_COPY, 0x0240, 3),
        (fence >> 32) as u32,
        fence as u32,
        payload,
        header(SEC_OP_INC_METHOD, SUBC_COPY, 0x0300, 1),
        CE_FLUSH_ENABLE | CE_RELEASE_ONE_WORD | CE_DISABLE_PLC
            | if nonblocking_irq { CE_INTERRUPT_NON_BLOCKING } else { 0 },
    ])
}

fn copy_ranges_overlap(a: u64, a_len: u64, b: u64, b_len: u64) -> bool {
    a < b + b_len && b < a + a_len
}

/// Encode one linear AMPERE_DMA_COPY_B transfer on an already-bound copy subchannel.
/// All addresses are GPU virtual addresses in the channel's VM. The caller owns the
/// mappings and keeps them live until the one-word completion semaphore is observed.
/// Method offsets and bit fields follow NVIDIA's clc7b5.h.
pub fn copy_linear(src: u64, dst: u64, bytes: u32, fence: u64, payload: u32) -> Option<[u32; 13]> {
    let bytes64 = u64::from(bytes);
    if bytes == 0 || src > CE_VA_LIMIT - bytes64 || dst > CE_VA_LIMIT - bytes64
        || fence > CE_VA_LIMIT - 4 || fence % 4 != 0 {
        return None;
    }
    // Do not alias the transfer or overwrite its own completion semaphore.
    if copy_ranges_overlap(src, bytes64, dst, bytes64) || copy_ranges_overlap(src, bytes64, fence, 4)
        || copy_ranges_overlap(dst, bytes64, fence, 4) {
        return None;
    }
    let inc = |method, count| header(SEC_OP_INC_METHOD, SUBC_COPY, method, count);
    // Non-pipelined, flush enabled, one-word semaphore release, pitch layouts,
    // virtual source and destination, single line, no remap.
    Some([
        inc(0x0240, 3), (fence >> 32) as u32, fence as u32, payload,
        inc(0x0400, 4), (src >> 32) as u32, src as u32, (dst >> 32) as u32, dst as u32,
        inc(0x0418, 1), bytes,
        inc(0x0300, 1), CE_COPY_WITH_FLUSH | CE_RELEASE_ONE_WORD,
    ])
}

/// Submit the two legs in one GPFIFO entry. Only the second (bounce to
/// destination) releases the completion fence. Both launches are non-pipelined.
/// The caller must pin all three mappings and place the bounce in local VRAM.
pub fn copy_roundtrip(src: u64, bounce: u64, dst: u64, bytes: u32, fence: u64, payload: u32) -> Option<[u32; 22]> {
    let mut outbound = copy_linear(src, bounce, bytes, fence, payload)?;
    let inbound = copy_linear(bounce, dst, bytes, fence, payload)?;
    if copy_ranges_overlap(src, u64::from(bytes), dst, u64::from(bytes)) {
        return None;
    }
    // The first four words program the fence. Omit them on the outbound leg
    // and clear the release field of its final LAUNCH_DMA argument.
    outbound[12] = CE_COPY_WITH_FLUSH;
    let mut packet = [0; 22];
    packet[..9].copy_from_slice(&outbound[4..]);
    packet[9..].copy_from_slice(&inbound);
    Some(packet)
}
