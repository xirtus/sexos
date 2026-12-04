// SPDX-License-Identifier: GPL-3.0-only
//! SIMD-accelerated pixel kernels for SexDisplay.
//!
//! Provides runtime-dispatched x86_64 SSE2 (baseline) and AVX2 fast paths,
//! AArch64 NEON fast paths (for arm64 host testing & verification), and exact
//! scalar fallbacks for:
//! - Solid span / rect fill (`u32` x4 / x8 stores)
//! - Opaque surface blit / copy (and XRGB-masked copy)
//! - Premultiplied ARGB8888 `src_over` alpha blending (4px SSE2 / 8px AVX2)
//! - Straight-alpha ARGB8888 over opaque XRGB blending (matches `bitmap_transaction::blend`)
//! - Uniform-alpha XRGB tint mixing (matches `glass::mix`)
//! - Fast changed-span scanning for frame publication diffs
//!
//! All public functions take ordinary integer/slice/pointer arguments so they
//! are ABI-safe on `x86_64-sex.json` (which defaults to soft-float).

use core::sync::atomic::{AtomicU8, Ordering};

/// Detected SIMD tier at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SimdLevel {
    Scalar = 1,
    Sse2 = 2,
    Avx2 = 3,
    Neon = 4,
}

static SIMD_LEVEL: AtomicU8 = AtomicU8::new(0);

/// Detect and cache the highest usable SIMD tier on the current CPU/OS.
#[inline]
pub fn simd_level() -> SimdLevel {
    let cached = SIMD_LEVEL.load(Ordering::Relaxed);
    if cached != 0 {
        return match cached {
            2 => SimdLevel::Sse2,
            3 => SimdLevel::Avx2,
            4 => SimdLevel::Neon,
            _ => SimdLevel::Scalar,
        };
    }
    let detected = detect_simd_level();
    SIMD_LEVEL.store(detected as u8, Ordering::Relaxed);
    detected
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
fn detect_simd_level() -> SimdLevel {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let l1 = __cpuid(1);
    // EDX bit 26 = SSE2 (architectural on x86_64, checked explicitly).
    if l1.edx & (1 << 26) == 0 {
        return SimdLevel::Scalar;
    }
    // Check OSXSAVE (ECX bit 27) + AVX (ECX bit 28) + XCR0[2:1] (XMM+YMM) + AVX2 (leaf 7 EBX bit 5).
    if l1.ecx & (1 << 27) != 0 && l1.ecx & (1 << 28) != 0 {
        let (lo, _hi): (u32, u32);
        unsafe {
            core::arch::asm!(
                "xgetbv",
                in("ecx") 0u32,
                out("eax") lo,
                out("edx") _hi,
                options(nomem, nostack)
            );
        }
        if (lo & 0b110) == 0b110 {
            let max_leaf = __cpuid(0).eax;
            if max_leaf >= 7 && (__cpuid_count(7, 0).ebx & (1 << 5)) != 0 {
                return SimdLevel::Avx2;
            }
        }
    }
    SimdLevel::Sse2
}

#[cfg(target_arch = "aarch64")]
fn detect_simd_level() -> SimdLevel {
    SimdLevel::Neon
}

#[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
fn detect_simd_level() -> SimdLevel {
    SimdLevel::Scalar
}

// The x86 vector paths need SSE2 in the build target. SexOS's image target is
// soft-float (`-sse,-sse2`): there every entry point takes the scalar path, and
// the kernel is not asked to keep vector state for this task.

// ── Exact /255 integer helper ────────────────────────────────────────────────

/// Exact rounded division by 255 for `x in 0..=65025`:
/// `((x + 128) + ((x + 128) >> 8)) >> 8 == (x + 127) / 255`.
#[inline(always)]
const fn div255_round(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

// ── Scalar reference implementations ─────────────────────────────────────────

/// Scalar solid span fill.
#[inline]
pub fn fill_span_scalar(dst: &mut [u32], color: u32) {
    dst.fill(color);
}

/// Scalar opaque span blit.
#[inline]
pub fn blit_span_scalar(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    dst[..n].copy_from_slice(&src[..n]);
}

/// Scalar opaque span blit masking off the top byte (`& 0x00FF_FFFF`).
#[inline]
pub fn blit_span_xrgb_scalar(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    for i in 0..n {
        dst[i] = src[i] & 0x00FF_FFFF;
    }
}

/// Scalar premultiplied ARGB8888 `src_over` single pixel (`src + dst * (1 - src_a)`).
/// Supports additive pixels (`src_a == 0` with non-zero RGB) identically to SIMD.
#[inline(always)]
pub fn src_over_premul_pixel(src: u32, dst: u32) -> u32 {
    let a = src >> 24;
    if a == 255 {
        return src;
    }
    let inv = 255 - a;
    let b = ((src & 0xFF) + div255_round((dst & 0xFF) * inv)).min(255);
    let g = (((src >> 8) & 0xFF) + div255_round(((dst >> 8) & 0xFF) * inv)).min(255);
    let r = (((src >> 16) & 0xFF) + div255_round(((dst >> 16) & 0xFF) * inv)).min(255);
    let oa = (a + div255_round((dst >> 24) * inv)).min(255);
    (oa << 24) | (r << 16) | (g << 8) | b
}

/// Scalar premultiplied ARGB8888 `src_over` span: `dst[i] = src[i] over dst[i]`.
pub fn src_over_premul_span_scalar(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    for i in 0..n {
        dst[i] = src_over_premul_pixel(src[i], dst[i]);
    }
}

/// Scalar straight-alpha ARGB8888 over opaque XRGB (bit-exact with `bitmap_transaction::blend`).
#[inline(always)]
pub fn blend_straight_over_xrgb_pixel(rgba: u32, base: u32) -> u32 {
    let alpha = rgba >> 24;
    if alpha == 0 {
        return base;
    }
    if alpha == 255 {
        return rgba;
    }
    let inv = 255 - alpha;
    let b = div255_round((rgba & 0xFF) * alpha + (base & 0xFF) * inv);
    let g = div255_round(((rgba >> 8) & 0xFF) * alpha + ((base >> 8) & 0xFF) * inv);
    let r = div255_round(((rgba >> 16) & 0xFF) * alpha + ((base >> 16) & 0xFF) * inv);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// Scalar straight-alpha ARGB8888 over opaque XRGB span.
pub fn blend_straight_over_xrgb_span_scalar(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    for i in 0..n {
        dst[i] = blend_straight_over_xrgb_pixel(src[i], dst[i]);
    }
}

/// Scalar uniform-alpha XRGB tint mix (bit-exact with `glass::mix`).
pub fn mix_uniform_span_scalar(dst: &mut [u32], src: &[u32], tint: u32, alpha: u8) {
    let n = dst.len().min(src.len());
    let t = alpha as u32;
    let u = 255 - t;
    let tr = ((tint >> 16) & 0xFF) * t;
    let tg = ((tint >> 8) & 0xFF) * t;
    let tb = (tint & 0xFF) * t;
    for i in 0..n {
        let a = src[i];
        let r = div255_round(((a >> 16) & 0xFF) * u + tr);
        let g = div255_round(((a >> 8) & 0xFF) * u + tg);
        let b = div255_round((a & 0xFF) * u + tb);
        dst[i] = (r << 16) | (g << 8) | b;
    }
}

/// Scalar first..end differing span between two equal-length pixel rows.
pub fn find_changed_span_scalar(a: &[u32], b: &[u32]) -> Option<(usize, usize)> {
    let n = a.len().min(b.len());
    let first = (0..n).find(|&x| a[x] != b[x])?;
    let last = (first..n).rev().find(|&x| a[x] != b[x]).unwrap_or(first);
    Some((first, last + 1))
}

// ── x86_64 SSE2 implementations ──────────────────────────────────────────────
// Note: `x86_64-sex.json` sets `+soft-float`, which causes LLVM to scalarize
// `core::arch::x86_64::_mm_*` intrinsics into GPR ops. Using `core::arch::asm!`
// inside `#[target_feature(enable = "sse2")]` / `#[target_feature(enable = "avx2")]`
// (matching `apps/avxtest/src/main.rs`) guarantees real hardware 128-bit SSE2
// and 256-bit AVX2 instructions are emitted in the final ELF binary.

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
unsafe fn fill_span_sse2(dst: &mut [u32], color: u32) {
    let mut ptr = dst.as_mut_ptr();
    let mut rem = dst.len();
    if rem >= 4 {
        core::arch::asm!(
            "movd xmm0, {c:e}",
            "pshufd xmm0, xmm0, 0",
            "2:",
            "cmp {n}, 16",
            "jb 3f",
            "movdqu [{p}], xmm0",
            "movdqu [{p} + 16], xmm0",
            "movdqu [{p} + 32], xmm0",
            "movdqu [{p} + 48], xmm0",
            "add {p}, 64",
            "sub {n}, 16",
            "jmp 2b",
            "3:",
            "cmp {n}, 4",
            "jb 4f",
            "movdqu [{p}], xmm0",
            "add {p}, 16",
            "sub {n}, 4",
            "jmp 3b",
            "4:",
            p = inout(reg) ptr,
            n = inout(reg) rem,
            c = in(reg) color,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
        );
    }
    while rem > 0 {
        *ptr = color;
        ptr = ptr.add(1);
        rem -= 1;
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
unsafe fn blit_span_sse2(dst: &mut [u32], src: &[u32]) {
    let mut rem = dst.len().min(src.len());
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 4 {
        core::arch::asm!(
            "2:",
            "cmp {n}, 16",
            "jb 3f",
            "movdqu xmm0, [{s}]",
            "movdqu xmm1, [{s} + 16]",
            "movdqu xmm2, [{s} + 32]",
            "movdqu xmm3, [{s} + 48]",
            "movdqu [{d}], xmm0",
            "movdqu [{d} + 16], xmm1",
            "movdqu [{d} + 32], xmm2",
            "movdqu [{d} + 48], xmm3",
            "add {s}, 64",
            "add {d}, 64",
            "sub {n}, 16",
            "jmp 2b",
            "3:",
            "cmp {n}, 4",
            "jb 4f",
            "movdqu xmm0, [{s}]",
            "movdqu [{d}], xmm0",
            "add {s}, 16",
            "add {d}, 16",
            "sub {n}, 4",
            "jmp 3b",
            "4:",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
        );
    }
    while rem > 0 {
        *dptr = *sptr;
        dptr = dptr.add(1);
        sptr = sptr.add(1);
        rem -= 1;
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
unsafe fn blit_span_xrgb_sse2(dst: &mut [u32], src: &[u32]) {
    let mut rem = dst.len().min(src.len());
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 4 {
        let mask = 0x00FF_FFFFu32;
        core::arch::asm!(
            "movd xmm1, {m:e}",
            "pshufd xmm1, xmm1, 0",
            "2:",
            "cmp {n}, 4",
            "jb 3f",
            "movdqu xmm0, [{s}]",
            "pand xmm0, xmm1",
            "movdqu [{d}], xmm0",
            "add {s}, 16",
            "add {d}, 16",
            "sub {n}, 4",
            "jmp 2b",
            "3:",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            m = in(reg) mask,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
        );
    }
    while rem > 0 {
        *dptr = *sptr & 0x00FF_FFFF;
        dptr = dptr.add(1);
        sptr = sptr.add(1);
        rem -= 1;
    }
}

/// SSE2 premultiplied ARGB8888 `src_over`: 4 pixels per iteration via
/// `punpcklbw`/`punpckhbw`, `pshuflw`/`pshufhw`, `pmullw`, `paddw`, `psrlw`, `packuswb`.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
unsafe fn src_over_premul_span_sse2(dst: &mut [u32], src: &[u32]) {
    let mut rem = dst.len().min(src.len());
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 4 {
        let c255: u32 = 0x00FF_00FF;
        let c128: u32 = 0x0080_0080;
        core::arch::asm!(
            "pxor xmm7, xmm7",
            "movd xmm6, {v255:e}",
            "pshufd xmm6, xmm6, 0",
            "movd xmm5, {v128:e}",
            "pshufd xmm5, xmm5, 0",
            "2:",
            "cmp {n}, 4",
            "jb 3f",
            "movdqu xmm0, [{s}]",
            "movdqu xmm1, [{d}]",
            // Low 2 pixels
            "movdqa xmm2, xmm0",
            "punpcklbw xmm2, xmm7",
            "movdqa xmm3, xmm1",
            "punpcklbw xmm3, xmm7",
            "pshuflw xmm4, xmm2, 0xFF",
            "pshufhw xmm4, xmm4, 0xFF",
            "movdqa xmm8, xmm6",
            "psubw xmm8, xmm4",
            "pmullw xmm3, xmm8",
            "paddw xmm3, xmm5",
            "movdqa xmm4, xmm3",
            "psrlw xmm4, 8",
            "paddw xmm3, xmm4",
            "psrlw xmm3, 8",
            "paddw xmm2, xmm3",
            // High 2 pixels
            "punpckhbw xmm0, xmm7",
            "punpckhbw xmm1, xmm7",
            "pshuflw xmm4, xmm0, 0xFF",
            "pshufhw xmm4, xmm4, 0xFF",
            "movdqa xmm8, xmm6",
            "psubw xmm8, xmm4",
            "pmullw xmm1, xmm8",
            "paddw xmm1, xmm5",
            "movdqa xmm4, xmm1",
            "psrlw xmm4, 8",
            "paddw xmm1, xmm4",
            "psrlw xmm1, 8",
            "paddw xmm0, xmm1",
            // Pack with unsigned saturation
            "packuswb xmm2, xmm0",
            "movdqu [{d}], xmm2",
            "add {s}, 16",
            "add {d}, 16",
            "sub {n}, 4",
            "jmp 2b",
            "3:",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            v255 = in(reg) c255,
            v128 = in(reg) c128,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
        );
    }
    while rem > 0 {
        *dptr = src_over_premul_pixel(*sptr, *dptr);
        dptr = dptr.add(1);
        sptr = sptr.add(1);
        rem -= 1;
    }
}

/// SSE2 straight-alpha ARGB8888 over opaque XRGB: 4 pixels per iteration,
/// bit-exact with `bitmap_transaction::blend` (including X-byte preservation when alpha == 0).
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
unsafe fn blend_straight_over_xrgb_span_sse2(dst: &mut [u32], src: &[u32]) {
    let mut rem = dst.len().min(src.len());
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 4 {
        let c255: u32 = 0x00FF_00FF;
        let c128: u32 = 0x0080_0080;
        let amask: u32 = 0xFF00_0000;
        core::arch::asm!(
            "pxor xmm7, xmm7",
            "movd xmm6, {v255:e}",
            "pshufd xmm6, xmm6, 0",
            "movd xmm5, {v128:e}",
            "pshufd xmm5, xmm5, 0",
            "movd xmm9, {am:e}",
            "pshufd xmm9, xmm9, 0",
            "2:",
            "cmp {n}, 4",
            "jb 4f",
            "movdqu xmm0, [{s}]",
            "movdqu xmm1, [{d}]",
            "movdqa xmm10, xmm0",
            "pand xmm10, xmm9",
            "pcmpeqd xmm10, xmm7",
            "pmovmskb {tmp:e}, xmm10",
            "cmp {tmp:e}, 0xFFFF",
            "je 3f",
            // Low 2 pixels
            "movdqa xmm2, xmm0",
            "punpcklbw xmm2, xmm7",
            "movdqa xmm3, xmm1",
            "punpcklbw xmm3, xmm7",
            "pshuflw xmm4, xmm2, 0xFF",
            "pshufhw xmm4, xmm4, 0xFF",
            "movdqa xmm8, xmm6",
            "psubw xmm8, xmm4",
            "pmullw xmm2, xmm4",
            "pmullw xmm3, xmm8",
            "paddw xmm2, xmm3",
            "paddw xmm2, xmm5",
            "movdqa xmm4, xmm2",
            "psrlw xmm4, 8",
            "paddw xmm2, xmm4",
            "psrlw xmm2, 8",
            // High 2 pixels
            "punpckhbw xmm0, xmm7",
            "movdqa xmm3, xmm1",
            "punpckhbw xmm3, xmm7",
            "pshuflw xmm4, xmm0, 0xFF",
            "pshufhw xmm4, xmm4, 0xFF",
            "movdqa xmm8, xmm6",
            "psubw xmm8, xmm4",
            "pmullw xmm0, xmm4",
            "pmullw xmm3, xmm8",
            "paddw xmm0, xmm3",
            "paddw xmm0, xmm5",
            "movdqa xmm4, xmm0",
            "psrlw xmm4, 8",
            "paddw xmm0, xmm4",
            "psrlw xmm0, 8",
            // Pack and preserve dst where alpha == 0
            "packuswb xmm2, xmm0",
            "por xmm2, xmm9",
            "pand xmm1, xmm10",
            "pandn xmm10, xmm2",
            "por xmm10, xmm1",
            "movdqu [{d}], xmm10",
            "3:",
            "add {s}, 16",
            "add {d}, 16",
            "sub {n}, 4",
            "jmp 2b",
            "4:",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            v255 = in(reg) c255,
            v128 = in(reg) c128,
            am = in(reg) amask,
            tmp = out(reg) _,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
        );
    }
    while rem > 0 {
        *dptr = blend_straight_over_xrgb_pixel(*sptr, *dptr);
        dptr = dptr.add(1);
        sptr = sptr.add(1);
        rem -= 1;
    }
}

/// SSE2 uniform-alpha XRGB mix (4 pixels/iter), bit-exact with `glass::mix`.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
unsafe fn mix_uniform_span_sse2(dst: &mut [u32], src: &[u32], tint: u32, alpha: u8) {
    let mut rem = dst.len().min(src.len());
    let dptr = dst.as_mut_ptr();
    let sptr = src.as_ptr();
    if rem >= 4 {
        let u = (255 - alpha as u32) & 0xFFFF;
        let vu: u32 = u | (u << 16);
        let c128: u32 = 0x0080_0080;
        let rgb_mask: u32 = 0x00FF_FFFF;
        let t = alpha as u16;
        let tint_lanes: [u16; 8] = [
            (tint & 0xFF) as u16 * t,
            ((tint >> 8) & 0xFF) as u16 * t,
            ((tint >> 16) & 0xFF) as u16 * t,
            0,
            (tint & 0xFF) as u16 * t,
            ((tint >> 8) & 0xFF) as u16 * t,
            ((tint >> 16) & 0xFF) as u16 * t,
            0,
        ];
        core::arch::asm!(
            "pxor xmm7, xmm7",
            "movd xmm6, {vu:e}",
            "pshufd xmm6, xmm6, 0",
            "movd xmm5, {v128:e}",
            "pshufd xmm5, xmm5, 0",
            "movdqu xmm4, [{tp}]",
            "movd xmm3, {rm:e}",
            "pshufd xmm3, xmm3, 0",
            "2:",
            "cmp {n}, 4",
            "jb 3f",
            "movdqu xmm0, [{s}]",
            "movdqa xmm1, xmm0",
            "punpcklbw xmm1, xmm7",
            "punpckhbw xmm0, xmm7",
            "pmullw xmm1, xmm6",
            "paddw xmm1, xmm4",
            "paddw xmm1, xmm5",
            "movdqa xmm2, xmm1",
            "psrlw xmm2, 8",
            "paddw xmm1, xmm2",
            "psrlw xmm1, 8",
            "pmullw xmm0, xmm6",
            "paddw xmm0, xmm4",
            "paddw xmm0, xmm5",
            "movdqa xmm2, xmm0",
            "psrlw xmm2, 8",
            "paddw xmm0, xmm2",
            "psrlw xmm0, 8",
            "packuswb xmm1, xmm0",
            "pand xmm1, xmm3",
            "movdqu [{d}], xmm1",
            "add {s}, 16",
            "add {d}, 16",
            "sub {n}, 4",
            "jmp 2b",
            "3:",
            d = inout(reg) dptr => _,
            s = inout(reg) sptr => _,
            n = inout(reg) rem,
            vu = in(reg) vu,
            v128 = in(reg) c128,
            tp = in(reg) tint_lanes.as_ptr(),
            rm = in(reg) rgb_mask,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
        );
    }
    if rem > 0 {
        let off = dst.len().min(src.len()) - rem;
        mix_uniform_span_scalar(&mut dst[off..off + rem], &src[off..off + rem], tint, alpha);
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "sse2")]
unsafe fn find_changed_span_sse2(a: &[u32], b: &[u32]) -> Option<(usize, usize)> {
    let n = a.len().min(b.len());
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    let mut first = 0usize;
    while first + 4 <= n {
        let mask: u32;
        core::arch::asm!(
            "movdqu xmm0, [{a}]",
            "movdqu xmm1, [{b}]",
            "pcmpeqd xmm0, xmm1",
            "pmovmskb {m:e}, xmm0",
            a = in(reg) pa.add(first),
            b = in(reg) pb.add(first),
            m = out(reg) mask,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            options(readonly, nostack),
        );
        if mask != 0xFFFF {
            break;
        }
        first += 4;
    }
    while first < n && *pa.add(first) == *pb.add(first) {
        first += 1;
    }
    if first >= n {
        return None;
    }
    let mut end = n;
    while end >= first + 4 {
        let mask: u32;
        core::arch::asm!(
            "movdqu xmm0, [{a}]",
            "movdqu xmm1, [{b}]",
            "pcmpeqd xmm0, xmm1",
            "pmovmskb {m:e}, xmm0",
            a = in(reg) pa.add(end - 4),
            b = in(reg) pb.add(end - 4),
            m = out(reg) mask,
            // Every vector register the kernel may touch is clobbered.
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _, out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            options(readonly, nostack),
        );
        if mask != 0xFFFF {
            break;
        }
        end -= 4;
    }
    while end > first && *pa.add(end - 1) == *pb.add(end - 1) {
        end -= 1;
    }
    Some((first, end))
}

// ── x86_64 AVX2 implementations ──────────────────────────────────────────────

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
unsafe fn fill_span_avx2(dst: &mut [u32], color: u32) {
    let mut ptr = dst.as_mut_ptr();
    let mut rem = dst.len();
    if rem >= 8 {
        core::arch::asm!(
            "vmovd xmm0, {c:e}",
            "vpbroadcastd ymm0, xmm0",
            "2:",
            "cmp {n}, 32",
            "jb 3f",
            "vmovdqu [{p}], ymm0",
            "vmovdqu [{p} + 32], ymm0",
            "vmovdqu [{p} + 64], ymm0",
            "vmovdqu [{p} + 96], ymm0",
            "add {p}, 128",
            "sub {n}, 32",
            "jmp 2b",
            "3:",
            "cmp {n}, 8",
            "jb 4f",
            "vmovdqu [{p}], ymm0",
            "add {p}, 32",
            "sub {n}, 8",
            "jmp 3b",
            "4:",
            "vzeroupper",
            p = inout(reg) ptr,
            n = inout(reg) rem,
            c = in(reg) color,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
        );
    }
    while rem > 0 {
        *ptr = color;
        ptr = ptr.add(1);
        rem -= 1;
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
unsafe fn blit_span_avx2(dst: &mut [u32], src: &[u32]) {
    let mut rem = dst.len().min(src.len());
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 8 {
        core::arch::asm!(
            "2:",
            "cmp {n}, 32",
            "jb 3f",
            "vmovdqu ymm0, [{s}]",
            "vmovdqu ymm1, [{s} + 32]",
            "vmovdqu ymm2, [{s} + 64]",
            "vmovdqu ymm3, [{s} + 96]",
            "vmovdqu [{d}], ymm0",
            "vmovdqu [{d} + 32], ymm1",
            "vmovdqu [{d} + 64], ymm2",
            "vmovdqu [{d} + 96], ymm3",
            "add {s}, 128",
            "add {d}, 128",
            "sub {n}, 32",
            "jmp 2b",
            "3:",
            "cmp {n}, 8",
            "jb 4f",
            "vmovdqu ymm0, [{s}]",
            "vmovdqu [{d}], ymm0",
            "add {s}, 32",
            "add {d}, 32",
            "sub {n}, 8",
            "jmp 3b",
            "4:",
            "vzeroupper",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
        );
    }
    while rem > 0 {
        *dptr = *sptr;
        dptr = dptr.add(1);
        sptr = sptr.add(1);
        rem -= 1;
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
unsafe fn blit_span_xrgb_avx2(dst: &mut [u32], src: &[u32]) {
    let mut rem = dst.len().min(src.len());
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 8 {
        let mask = 0x00FF_FFFFu32;
        core::arch::asm!(
            "vmovd xmm1, {m:e}",
            "vpbroadcastd ymm1, xmm1",
            "2:",
            "cmp {n}, 8",
            "jb 3f",
            "vmovdqu ymm0, [{s}]",
            "vpand ymm0, ymm0, ymm1",
            "vmovdqu [{d}], ymm0",
            "add {s}, 32",
            "add {d}, 32",
            "sub {n}, 8",
            "jmp 2b",
            "3:",
            "vzeroupper",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            m = in(reg) mask,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
        );
    }
    while rem > 0 {
        *dptr = *sptr & 0x00FF_FFFF;
        dptr = dptr.add(1);
        sptr = sptr.add(1);
        rem -= 1;
    }
}

/// AVX2 premultiplied ARGB8888 `src_over`: 8 pixels per iteration.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
#[allow(unused_assignments, unused_mut)]
unsafe fn src_over_premul_span_avx2(dst: &mut [u32], src: &[u32]) {
    let len = dst.len().min(src.len());
    let mut rem = len;
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 8 {
        let c255: u32 = 0x00FF_00FF;
        let c128: u32 = 0x0080_0080;
        core::arch::asm!(
            "vpxor ymm7, ymm7, ymm7",
            "vmovd xmm6, {v255:e}",
            "vpbroadcastd ymm6, xmm6",
            "vmovd xmm5, {v128:e}",
            "vpbroadcastd ymm5, xmm5",
            "2:",
            "cmp {n}, 8",
            "jb 3f",
            "vmovdqu ymm0, [{s}]",
            "vmovdqu ymm1, [{d}]",
            // Low half of each 128-bit lane
            "vpunpcklbw ymm2, ymm0, ymm7",
            "vpunpcklbw ymm3, ymm1, ymm7",
            "vpshuflw ymm4, ymm2, 0xFF",
            "vpshufhw ymm4, ymm4, 0xFF",
            "vpsubw ymm8, ymm6, ymm4",
            "vpmullw ymm3, ymm3, ymm8",
            "vpaddw ymm3, ymm3, ymm5",
            "vpsrlw ymm4, ymm3, 8",
            "vpaddw ymm3, ymm3, ymm4",
            "vpsrlw ymm3, ymm3, 8",
            "vpaddw ymm2, ymm2, ymm3",
            // High half of each 128-bit lane
            "vpunpckhbw ymm0, ymm0, ymm7",
            "vpunpckhbw ymm1, ymm1, ymm7",
            "vpshuflw ymm4, ymm0, 0xFF",
            "vpshufhw ymm4, ymm4, 0xFF",
            "vpsubw ymm8, ymm6, ymm4",
            "vpmullw ymm1, ymm1, ymm8",
            "vpaddw ymm1, ymm1, ymm5",
            "vpsrlw ymm4, ymm1, 8",
            "vpaddw ymm1, ymm1, ymm4",
            "vpsrlw ymm1, ymm1, 8",
            "vpaddw ymm0, ymm0, ymm1",
            // Pack with unsigned saturation (in-lane, matches unpack)
            "vpackuswb ymm2, ymm2, ymm0",
            "vmovdqu [{d}], ymm2",
            "add {s}, 32",
            "add {d}, 32",
            "sub {n}, 8",
            "jmp 2b",
            "3:",
            "vzeroupper",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            v255 = in(reg) c255,
            v128 = in(reg) c128,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
        );
    }
    if rem > 0 {
        let off = len - rem;
        src_over_premul_span_sse2(&mut dst[off..len], &src[off..len]);
    }
}

/// AVX2 straight-alpha ARGB8888 over opaque XRGB: 8 pixels per iteration.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
#[allow(unused_assignments, unused_mut)]
unsafe fn blend_straight_over_xrgb_span_avx2(dst: &mut [u32], src: &[u32]) {
    let len = dst.len().min(src.len());
    let mut rem = len;
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 8 {
        let c255: u32 = 0x00FF_00FF;
        let c128: u32 = 0x0080_0080;
        let amask: u32 = 0xFF00_0000;
        core::arch::asm!(
            "vpxor ymm7, ymm7, ymm7",
            "vmovd xmm6, {v255:e}",
            "vpbroadcastd ymm6, xmm6",
            "vmovd xmm5, {v128:e}",
            "vpbroadcastd ymm5, xmm5",
            "vmovd xmm9, {am:e}",
            "vpbroadcastd ymm9, xmm9",
            "2:",
            "cmp {n}, 8",
            "jb 4f",
            "vmovdqu ymm0, [{s}]",
            "vmovdqu ymm1, [{d}]",
            "vpand ymm10, ymm0, ymm9",
            "vpcmpeqd ymm10, ymm10, ymm7",
            "vpmovmskb {tmp:e}, ymm10",
            "cmp {tmp:e}, -1",
            "je 3f",
            "vpunpcklbw ymm2, ymm0, ymm7",
            "vpunpcklbw ymm3, ymm1, ymm7",
            "vpshuflw ymm4, ymm2, 0xFF",
            "vpshufhw ymm4, ymm4, 0xFF",
            "vpsubw ymm8, ymm6, ymm4",
            "vpmullw ymm2, ymm2, ymm4",
            "vpmullw ymm3, ymm3, ymm8",
            "vpaddw ymm2, ymm2, ymm3",
            "vpaddw ymm2, ymm2, ymm5",
            "vpsrlw ymm4, ymm2, 8",
            "vpaddw ymm2, ymm2, ymm4",
            "vpsrlw ymm2, ymm2, 8",
            "vpunpckhbw ymm0, ymm0, ymm7",
            "vpunpckhbw ymm3, ymm1, ymm7",
            "vpshuflw ymm4, ymm0, 0xFF",
            "vpshufhw ymm4, ymm4, 0xFF",
            "vpsubw ymm8, ymm6, ymm4",
            "vpmullw ymm0, ymm0, ymm4",
            "vpmullw ymm3, ymm3, ymm8",
            "vpaddw ymm0, ymm0, ymm3",
            "vpaddw ymm0, ymm0, ymm5",
            "vpsrlw ymm4, ymm0, 8",
            "vpaddw ymm0, ymm0, ymm4",
            "vpsrlw ymm0, ymm0, 8",
            "vpackuswb ymm2, ymm2, ymm0",
            "vpor ymm2, ymm2, ymm9",
            "vpand ymm1, ymm1, ymm10",
            "vpandn ymm10, ymm10, ymm2",
            "vpor ymm10, ymm10, ymm1",
            "vmovdqu [{d}], ymm10",
            "3:",
            "add {s}, 32",
            "add {d}, 32",
            "sub {n}, 8",
            "jmp 2b",
            "4:",
            "vzeroupper",
            d = inout(reg) dptr,
            s = inout(reg) sptr,
            n = inout(reg) rem,
            v255 = in(reg) c255,
            v128 = in(reg) c128,
            am = in(reg) amask,
            tmp = out(reg) _,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
        );
    }
    if rem > 0 {
        let off = len - rem;
        blend_straight_over_xrgb_span_sse2(&mut dst[off..len], &src[off..len]);
    }
}

/// AVX2 uniform-alpha XRGB mix (8 pixels/iter).
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
#[allow(unused_assignments, unused_mut)]
unsafe fn mix_uniform_span_avx2(dst: &mut [u32], src: &[u32], tint: u32, alpha: u8) {
    let len = dst.len().min(src.len());
    let mut rem = len;
    let mut dptr = dst.as_mut_ptr();
    let mut sptr = src.as_ptr();
    if rem >= 8 {
        let u = (255 - alpha as u32) & 0xFFFF;
        let vu: u32 = u | (u << 16);
        let c128: u32 = 0x0080_0080;
        let rgb_mask: u32 = 0x00FF_FFFF;
        let t = alpha as u16;
        let tb = (tint & 0xFF) as u16 * t;
        let tg = ((tint >> 8) & 0xFF) as u16 * t;
        let tr = ((tint >> 16) & 0xFF) as u16 * t;
        let tint_lanes: [u16; 16] = [tb, tg, tr, 0, tb, tg, tr, 0, tb, tg, tr, 0, tb, tg, tr, 0];
        core::arch::asm!(
            "vpxor ymm7, ymm7, ymm7",
            "vmovd xmm6, {vu:e}",
            "vpbroadcastd ymm6, xmm6",
            "vmovd xmm5, {v128:e}",
            "vpbroadcastd ymm5, xmm5",
            "vmovdqu ymm4, [{tp}]",
            "vmovd xmm3, {rm:e}",
            "vpbroadcastd ymm3, xmm3",
            "2:",
            "cmp {n}, 8",
            "jb 3f",
            "vmovdqu ymm0, [{s}]",
            "vpunpcklbw ymm1, ymm0, ymm7",
            "vpunpckhbw ymm0, ymm0, ymm7",
            "vpmullw ymm1, ymm1, ymm6",
            "vpaddw ymm1, ymm1, ymm4",
            "vpaddw ymm1, ymm1, ymm5",
            "vpsrlw ymm2, ymm1, 8",
            "vpaddw ymm1, ymm1, ymm2",
            "vpsrlw ymm1, ymm1, 8",
            "vpmullw ymm0, ymm0, ymm6",
            "vpaddw ymm0, ymm0, ymm4",
            "vpaddw ymm0, ymm0, ymm5",
            "vpsrlw ymm2, ymm0, 8",
            "vpaddw ymm0, ymm0, ymm2",
            "vpsrlw ymm0, ymm0, 8",
            "vpackuswb ymm1, ymm1, ymm0",
            "vpand ymm1, ymm1, ymm3",
            "vmovdqu [{d}], ymm1",
            "add {s}, 32",
            "add {d}, 32",
            "sub {n}, 8",
            "jmp 2b",
            "3:",
            "vzeroupper",
            d = inout(reg) dptr => _,
            s = inout(reg) sptr => _,
            n = inout(reg) rem,
            vu = in(reg) vu,
            v128 = in(reg) c128,
            tp = in(reg) tint_lanes.as_ptr(),
            rm = in(reg) rgb_mask,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
        );
    }
    if rem > 0 {
        let off = len - rem;
        mix_uniform_span_sse2(&mut dst[off..len], &src[off..len], tint, alpha);
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
unsafe fn find_changed_span_avx2(a: &[u32], b: &[u32]) -> Option<(usize, usize)> {
    let n = a.len().min(b.len());
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    let mut first = 0usize;
    while first + 8 <= n {
        let mask: u32;
        core::arch::asm!(
            "vmovdqu ymm0, [{a}]",
            "vmovdqu ymm1, [{b}]",
            "vpcmpeqd ymm0, ymm0, ymm1",
            "vpmovmskb {m:e}, ymm0",
            "vzeroupper",
            a = in(reg) pa.add(first),
            b = in(reg) pb.add(first),
            m = out(reg) mask,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
            options(readonly, nostack),
        );
        if mask != 0xFFFF_FFFF {
            break;
        }
        first += 8;
    }
    while first < n && *pa.add(first) == *pb.add(first) {
        first += 1;
    }
    if first >= n {
        return None;
    }
    let mut end = n;
    while end >= first + 8 {
        let mask: u32;
        core::arch::asm!(
            "vmovdqu ymm0, [{a}]",
            "vmovdqu ymm1, [{b}]",
            "vpcmpeqd ymm0, ymm0, ymm1",
            "vpmovmskb {m:e}, ymm0",
            "vzeroupper",
            a = in(reg) pa.add(end - 8),
            b = in(reg) pb.add(end - 8),
            m = out(reg) mask,
            // Every vector register the kernel may touch is clobbered (ymm covers vzeroupper).
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm8") _, out("ymm9") _, out("ymm10") _, out("ymm11") _, out("ymm12") _, out("ymm13") _, out("ymm14") _, out("ymm15") _,
            options(readonly, nostack),
        );
        if mask != 0xFFFF_FFFF {
            break;
        }
        end -= 8;
    }
    while end > first && *pa.add(end - 1) == *pb.add(end - 1) {
        end -= 1;
    }
    Some((first, end))
}

// ── AArch64 NEON implementations (baseline on arm64 hosts) ───────────────────

#[cfg(target_arch = "aarch64")]
unsafe fn fill_span_neon(dst: &mut [u32], color: u32) {
    use core::arch::aarch64::*;
    let len = dst.len();
    let ptr = dst.as_mut_ptr();
    let v = vdupq_n_u32(color);
    let mut i = 0usize;
    while i + 16 <= len {
        vst1q_u32(ptr.add(i), v);
        vst1q_u32(ptr.add(i + 4), v);
        vst1q_u32(ptr.add(i + 8), v);
        vst1q_u32(ptr.add(i + 12), v);
        i += 16;
    }
    while i + 4 <= len {
        vst1q_u32(ptr.add(i), v);
        i += 4;
    }
    while i < len {
        *ptr.add(i) = color;
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn blit_span_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::*;
    let len = dst.len().min(src.len());
    let dptr = dst.as_mut_ptr();
    let sptr = src.as_ptr();
    let mut i = 0usize;
    while i + 16 <= len {
        let v0 = vld1q_u32(sptr.add(i));
        let v1 = vld1q_u32(sptr.add(i + 4));
        let v2 = vld1q_u32(sptr.add(i + 8));
        let v3 = vld1q_u32(sptr.add(i + 12));
        vst1q_u32(dptr.add(i), v0);
        vst1q_u32(dptr.add(i + 4), v1);
        vst1q_u32(dptr.add(i + 8), v2);
        vst1q_u32(dptr.add(i + 12), v3);
        i += 16;
    }
    while i + 4 <= len {
        vst1q_u32(dptr.add(i), vld1q_u32(sptr.add(i)));
        i += 4;
    }
    while i < len {
        *dptr.add(i) = *sptr.add(i);
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn blit_span_xrgb_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::*;
    let len = dst.len().min(src.len());
    let dptr = dst.as_mut_ptr();
    let sptr = src.as_ptr();
    let mask = vdupq_n_u32(0x00FF_FFFF);
    let mut i = 0usize;
    while i + 4 <= len {
        vst1q_u32(dptr.add(i), vandq_u32(vld1q_u32(sptr.add(i)), mask));
        i += 4;
    }
    while i < len {
        *dptr.add(i) = *sptr.add(i) & 0x00FF_FFFF;
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn src_over_premul_span_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::*;
    let len = dst.len().min(src.len());
    let dptr = dst.as_mut_ptr();
    let sptr = src.as_ptr();
    let v255 = vdup_n_u8(255);
    let v128 = vdupq_n_u16(128);
    let mut i = 0usize;
    while i + 8 <= len {
        // Deinterleave 8 BGRA pixels into B, G, R, A planes (u8x8 each).
        let s = vld4_u8(sptr.add(i) as *const u8);
        let d = vld4_u8(dptr.add(i) as *const u8);
        let inv = vsub_u8(v255, s.3);

        let blend_ch = |sc: uint8x8_t, dc: uint8x8_t| -> uint8x8_t {
            let p = vmull_u8(dc, inv);
            let t = vaddq_u16(p, v128);
            let scaled = vshrq_n_u16(vaddq_u16(t, vshrq_n_u16(t, 8)), 8);
            vqadd_u8(sc, vmovn_u16(scaled))
        };

        let out = uint8x8x4_t(
            blend_ch(s.0, d.0),
            blend_ch(s.1, d.1),
            blend_ch(s.2, d.2),
            blend_ch(s.3, d.3),
        );
        vst4_u8(dptr.add(i) as *mut u8, out);
        i += 8;
    }
    while i < len {
        *dptr.add(i) = src_over_premul_pixel(*sptr.add(i), *dptr.add(i));
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn blend_straight_over_xrgb_span_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::*;
    let len = dst.len().min(src.len());
    let dptr = dst.as_mut_ptr();
    let sptr = src.as_ptr();
    let v255 = vdup_n_u8(255);
    let vzero = vdup_n_u8(0);
    let v128 = vdupq_n_u16(128);
    let mut i = 0usize;
    while i + 8 <= len {
        let s = vld4_u8(sptr.add(i) as *const u8);
        let d = vld4_u8(dptr.add(i) as *const u8);
        let is_zero = vceq_u8(s.3, vzero);
        let inv = vsub_u8(v255, s.3);

        let blend_ch = |sc: uint8x8_t, dc: uint8x8_t| -> uint8x8_t {
            let sum = vmlal_u8(vmull_u8(sc, s.3), dc, inv);
            let t = vaddq_u16(sum, v128);
            let res = vmovn_u16(vshrq_n_u16(vaddq_u16(t, vshrq_n_u16(t, 8)), 8));
            vbsl_u8(is_zero, dc, res)
        };

        let out = uint8x8x4_t(
            blend_ch(s.0, d.0),
            blend_ch(s.1, d.1),
            blend_ch(s.2, d.2),
            vbsl_u8(is_zero, d.3, v255),
        );
        vst4_u8(dptr.add(i) as *mut u8, out);
        i += 8;
    }
    while i < len {
        *dptr.add(i) = blend_straight_over_xrgb_pixel(*sptr.add(i), *dptr.add(i));
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn mix_uniform_span_neon(dst: &mut [u32], src: &[u32], tint: u32, alpha: u8) {
    use core::arch::aarch64::*;
    let len = dst.len().min(src.len());
    let dptr = dst.as_mut_ptr();
    let sptr = src.as_ptr();
    let u = vdup_n_u8(255 - alpha);
    let v128 = vdupq_n_u16(128);
    let vzero = vdup_n_u8(0);
    let tb = vdupq_n_u16((tint & 0xFF) as u16 * alpha as u16);
    let tg = vdupq_n_u16(((tint >> 8) & 0xFF) as u16 * alpha as u16);
    let tr = vdupq_n_u16(((tint >> 16) & 0xFF) as u16 * alpha as u16);
    let mut i = 0usize;
    while i + 8 <= len {
        let s = vld4_u8(sptr.add(i) as *const u8);
        let mix_ch = |sc: uint8x8_t, tc: uint16x8_t| -> uint8x8_t {
            let sum = vaddq_u16(vmull_u8(sc, u), tc);
            let t = vaddq_u16(sum, v128);
            vmovn_u16(vshrq_n_u16(vaddq_u16(t, vshrq_n_u16(t, 8)), 8))
        };
        let out = uint8x8x4_t(
            mix_ch(s.0, tb),
            mix_ch(s.1, tg),
            mix_ch(s.2, tr),
            vzero,
        );
        vst4_u8(dptr.add(i) as *mut u8, out);
        i += 8;
    }
    if i < len {
        mix_uniform_span_scalar(&mut dst[i..len], &src[i..len], tint, alpha);
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn find_changed_span_neon(a: &[u32], b: &[u32]) -> Option<(usize, usize)> {
    use core::arch::aarch64::*;
    let n = a.len().min(b.len());
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    let mut first = 0usize;
    while first + 4 <= n {
        let eq = vceqq_u32(vld1q_u32(pa.add(first)), vld1q_u32(pb.add(first)));
        if vminvq_u32(eq) == 0 {
            break;
        }
        first += 4;
    }
    while first < n && *pa.add(first) == *pb.add(first) {
        first += 1;
    }
    if first >= n {
        return None;
    }
    let mut end = n;
    while end >= first + 4 {
        let eq = vceqq_u32(vld1q_u32(pa.add(end - 4)), vld1q_u32(pb.add(end - 4)));
        if vminvq_u32(eq) == 0 {
            break;
        }
        end -= 4;
    }
    while end > first && *pa.add(end - 1) == *pb.add(end - 1) {
        end -= 1;
    }
    Some((first, end))
}

// ── Public runtime-dispatched entrypoints ────────────────────────────────────

/// Fill `dst` with solid `color` using the fastest available SIMD tier.
#[inline]
pub fn fill_span(dst: &mut [u32], color: u32) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    match simd_level() {
        SimdLevel::Avx2 => unsafe { fill_span_avx2(dst, color) },
        SimdLevel::Sse2 => unsafe { fill_span_sse2(dst, color) },
        _ => fill_span_scalar(dst, color),
    }
    #[cfg(target_arch = "aarch64")]
    unsafe { fill_span_neon(dst, color) }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
    fill_span_scalar(dst, color)
}

/// Fill a rectangle in a linear framebuffer with bounds clamping.
///
/// # Safety
/// `fb` must be valid for writes up to `total` `u32` pixels.
#[inline]
pub unsafe fn fill_rect(
    fb: *mut u32,
    pitch: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    fb_w: usize,
    fb_h: usize,
    total: usize,
    color: u32,
) {
    let x1 = x.saturating_add(w).min(fb_w);
    let y1 = y.saturating_add(h).min(fb_h);
    if x >= x1 || y >= y1 {
        return;
    }
    let span_w = x1 - x;
    for row in y..y1 {
        let base = row * pitch + x;
        if base + span_w <= total {
            let slice = core::slice::from_raw_parts_mut(fb.add(base), span_w);
            fill_span(slice, color);
        } else if base < total {
            let slice = core::slice::from_raw_parts_mut(fb.add(base), total - base);
            fill_span(slice, color);
        }
    }
}

/// Opaque copy `src` into `dst` using the fastest available SIMD tier.
#[inline]
pub fn blit_span(dst: &mut [u32], src: &[u32]) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    match simd_level() {
        SimdLevel::Avx2 => unsafe { blit_span_avx2(dst, src) },
        SimdLevel::Sse2 => unsafe { blit_span_sse2(dst, src) },
        _ => blit_span_scalar(dst, src),
    }
    #[cfg(target_arch = "aarch64")]
    unsafe { blit_span_neon(dst, src) }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
    blit_span_scalar(dst, src)
}

/// Opaque copy `src` into `dst`, masking each pixel to `0x00FF_FFFF` (XRGB).
#[inline]
pub fn blit_span_xrgb(dst: &mut [u32], src: &[u32]) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    match simd_level() {
        SimdLevel::Avx2 => unsafe { blit_span_xrgb_avx2(dst, src) },
        SimdLevel::Sse2 => unsafe { blit_span_xrgb_sse2(dst, src) },
        _ => blit_span_xrgb_scalar(dst, src),
    }
    #[cfg(target_arch = "aarch64")]
    unsafe { blit_span_xrgb_neon(dst, src) }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
    blit_span_xrgb_scalar(dst, src)
}

/// Copy a `w x h` rectangle from `src` (stride `src_pitch`) into `dst` (stride `dst_pitch`).
///
/// # Safety
/// `src` and `dst` must not overlap and must be valid for `h` rows of `w` pixels at their pitches.
#[inline]
pub unsafe fn blit_rect(
    dst: *mut u32,
    dst_pitch: usize,
    src: *const u32,
    src_pitch: usize,
    w: usize,
    h: usize,
) {
    if w == 0 || h == 0 {
        return;
    }
    for row in 0..h {
        let d = core::slice::from_raw_parts_mut(dst.add(row * dst_pitch), w);
        let s = core::slice::from_raw_parts(src.add(row * src_pitch), w);
        blit_span(d, s);
    }
}

/// Premultiplied ARGB8888 `src_over` blend: `dst[i] = src[i] over dst[i]`.
#[inline]
pub fn src_over_premul_span(dst: &mut [u32], src: &[u32]) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    match simd_level() {
        SimdLevel::Avx2 => unsafe { src_over_premul_span_avx2(dst, src) },
        SimdLevel::Sse2 => unsafe { src_over_premul_span_sse2(dst, src) },
        _ => src_over_premul_span_scalar(dst, src),
    }
    #[cfg(target_arch = "aarch64")]
    unsafe { src_over_premul_span_neon(dst, src) }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
    src_over_premul_span_scalar(dst, src)
}

/// Straight-alpha ARGB8888 over opaque XRGB: `dst[i] = blend(src[i], dst[i])`.
#[inline]
pub fn blend_straight_over_xrgb_span(dst: &mut [u32], src: &[u32]) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    match simd_level() {
        SimdLevel::Avx2 => unsafe { blend_straight_over_xrgb_span_avx2(dst, src) },
        SimdLevel::Sse2 => unsafe { blend_straight_over_xrgb_span_sse2(dst, src) },
        _ => blend_straight_over_xrgb_span_scalar(dst, src),
    }
    #[cfg(target_arch = "aarch64")]
    unsafe { blend_straight_over_xrgb_span_neon(dst, src) }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
    blend_straight_over_xrgb_span_scalar(dst, src)
}

/// Uniform-alpha XRGB tint mix: `dst[i] = mix(src[i], tint, alpha)`.
#[inline]
pub fn mix_uniform_span(dst: &mut [u32], src: &[u32], tint: u32, alpha: u8) {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    match simd_level() {
        SimdLevel::Avx2 => unsafe { mix_uniform_span_avx2(dst, src, tint, alpha) },
        SimdLevel::Sse2 => unsafe { mix_uniform_span_sse2(dst, src, tint, alpha) },
        _ => mix_uniform_span_scalar(dst, src, tint, alpha),
    }
    #[cfg(target_arch = "aarch64")]
    unsafe { mix_uniform_span_neon(dst, src, tint, alpha) }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
    mix_uniform_span_scalar(dst, src, tint, alpha)
}

/// Scan two pixel rows and return `Some((first, end))` of the differing span, or `None` if equal.
#[inline]
pub fn find_changed_span(a: &[u32], b: &[u32]) -> Option<(usize, usize)> {
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    match simd_level() {
        SimdLevel::Avx2 => unsafe { find_changed_span_avx2(a, b) },
        SimdLevel::Sse2 => unsafe { find_changed_span_sse2(a, b) },
        _ => find_changed_span_scalar(a, b),
    }
    #[cfg(target_arch = "aarch64")]
    unsafe { find_changed_span_neon(a, b) }
    #[cfg(not(any(all(target_arch = "x86_64", target_feature = "sse2"), target_arch = "aarch64")))]
    find_changed_span_scalar(a, b)
}

/// Statistics returned by a SIMD row-diff scanout flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowDiffStats {
    pub rows_scanned: usize,
    pub rows_written: usize,
    pub pixels_total: usize,
    pub pixels_written: usize,
    pub touched_first: usize,
    pub touched_end: usize,
}

impl RowDiffStats {
    /// Percentage of pixels skipped in basis points (`0..=10_000`, e.g. `9500` = `95.00%`).
    #[inline]
    pub const fn skip_bps(&self) -> u32 {
        if self.pixels_total == 0 {
            return 10_000;
        }
        let skipped = self.pixels_total.saturating_sub(self.pixels_written);
        ((skipped as u64 * 10_000) / self.pixels_total as u64) as u32
    }
}

/// Flushes only the SIMD-detected changed spans of `curr` (compared against
/// optional previous-frame shadow buffer `prev`) into `dst` (at `dst_pitch`
/// pixels per row) using volatile MMIO/VRAM stores, skipping unchanged rows
/// and unchanged leading/trailing pixel spans.
pub unsafe fn flush_diff_rows_volatile(
    dst: *mut u32,
    dst_pitch: usize,
    curr: &[u32],
    prev: Option<&[u32]>,
    w: usize,
    row_first: usize,
    row_end: usize,
) -> RowDiffStats {
    let mut rows_written = 0usize;
    let mut pixels_written = 0usize;
    let mut touched_first = usize::MAX;
    let mut touched_end = 0usize;
    let rows_scanned = row_end.saturating_sub(row_first);
    let pixels_total = rows_scanned.saturating_mul(w);

    for y in row_first..row_end {
        let off = y * w;
        if off + w > curr.len() {
            break;
        }
        let row = &curr[off..off + w];
        let (first, end) = match prev {
            Some(old) if off + w <= old.len() => {
                let Some(span) = find_changed_span(row, &old[off..off + w]) else {
                    continue;
                };
                span
            }
            _ => (0, w),
        };
        if end > first {
            let out = dst.add(y * dst_pitch);
            for (index, &pixel) in row[first..end].iter().enumerate() {
                core::ptr::write_volatile(out.add(first + index), pixel);
            }
            rows_written += 1;
            pixels_written += end - first;
            touched_first = touched_first.min(y);
            touched_end = y + 1;
        }
    }

    RowDiffStats {
        rows_scanned,
        rows_written,
        pixels_total,
        pixels_written,
        touched_first,
        touched_end,
    }
}

// ── Host unit tests ────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    fn lcg(seed: &mut u64) -> u32 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*seed >> 32) as u32
    }

    #[test]
    fn div255_round_is_bit_exact_for_all_8bit_products() {
        for a in 0u32..=255 {
            for b in 0u32..=255 {
                let x = a * b;
                assert_eq!(div255_round(x), (x + 127) / 255, "mismatch at {a}*{b}={x}");
            }
        }
    }

    #[test]
    fn fill_and_blit_match_scalar_across_tail_lengths() {
        for len in [0, 1, 2, 3, 4, 7, 8, 15, 16, 31, 32, 33, 127, 259, 1920] {
            let mut a = vec![0u32; len];
            let mut b = vec![0u32; len];
            fill_span_scalar(&mut a, 0xDEAD_BEEF);
            fill_span(&mut b, 0xDEAD_BEEF);
            assert_eq!(a, b, "fill_span mismatch at len={len}");

            let mut seed = 0x1234_5678_9ABC_DEF0u64 ^ len as u64;
            let src: Vec<u32> = (0..len).map(|_| lcg(&mut seed)).collect();
            blit_span_scalar(&mut a, &src);
            blit_span(&mut b, &src);
            assert_eq!(a, b, "blit_span mismatch at len={len}");

            blit_span_xrgb_scalar(&mut a, &src);
            blit_span_xrgb(&mut b, &src);
            assert_eq!(a, b, "blit_span_xrgb mismatch at len={len}");
        }
    }

    #[test]
    fn src_over_premul_is_bit_exact_with_scalar() {
        let mut seed = 0xCAFE_BABE_1337_0001u64;
        for len in [0, 1, 3, 4, 7, 8, 15, 16, 33, 517] {
            let mut dst_scalar: Vec<u32> = (0..len).map(|_| lcg(&mut seed)).collect();
            let mut dst_simd = dst_scalar.clone();
            let mut src: Vec<u32> = (0..len)
                .map(|idx| {
                    let raw = lcg(&mut seed);
                    let a = match idx % 7 {
                        0 => 0,
                        1 => 255,
                        _ => raw >> 24,
                    };
                    // Premultiply RGB by alpha so inputs are valid premultiplied ARGB.
                    let r = (((raw >> 16) & 0xFF) * a + 127) / 255;
                    let g = (((raw >> 8) & 0xFF) * a + 127) / 255;
                    let b = ((raw & 0xFF) * a + 127) / 255;
                    (a << 24) | (r << 16) | (g << 8) | b
                })
                .collect();
            // Also include an over-bright (non-premultiplied) pixel to test saturation clamping.
            if !src.is_empty() {
                src[0] = 0x80FF_FFFF;
            }
            src_over_premul_span_scalar(&mut dst_scalar, &src);
            src_over_premul_span(&mut dst_simd, &src);
            assert_eq!(dst_scalar, dst_simd, "src_over_premul mismatch at len={len}");
        }
    }

    #[test]
    fn blend_straight_over_xrgb_is_bit_exact_with_scalar() {
        let mut seed = 0xFEED_FACE_0000_0042u64;
        for len in [0, 1, 3, 4, 7, 8, 15, 16, 65, 513] {
            let mut dst_scalar: Vec<u32> = (0..len).map(|_| lcg(&mut seed)).collect();
            let mut dst_simd = dst_scalar.clone();
            let src: Vec<u32> = (0..len)
                .map(|idx| {
                    let raw = lcg(&mut seed);
                    match idx % 5 {
                        0 => raw & 0x00FF_FFFF,           // alpha = 0 (preserve dst X byte!)
                        1 => 0xFF00_0000 | (raw & 0xFFFFFF), // alpha = 255
                        _ => raw,
                    }
                })
                .collect();
            blend_straight_over_xrgb_span_scalar(&mut dst_scalar, &src);
            blend_straight_over_xrgb_span(&mut dst_simd, &src);
            assert_eq!(dst_scalar, dst_simd, "blend_straight_over_xrgb mismatch at len={len}");
        }
    }

    #[test]
    fn mix_uniform_is_bit_exact_with_scalar() {
        let mut seed = 0x0102_0304_0506_0708u64;
        for alpha in [0u8, 1, 127, 128, 200, 254, 255] {
            let src: Vec<u32> = (0..259).map(|_| lcg(&mut seed) & 0x00FF_FFFF).collect();
            let mut dst_scalar = vec![0u32; src.len()];
            let mut dst_simd = vec![0u32; src.len()];
            let tint = 0x001E_2430;
            mix_uniform_span_scalar(&mut dst_scalar, &src, tint, alpha);
            mix_uniform_span(&mut dst_simd, &src, tint, alpha);
            assert_eq!(dst_scalar, dst_simd, "mix_uniform mismatch at alpha={alpha}");
        }
    }

    #[test]
    fn find_changed_span_matches_scalar() {
        let a = vec![0x1122_3344u32; 1280];
        let mut b = a.clone();
        assert_eq!(find_changed_span(&a, &b), None);
        for &(lo, hi) in &[(0, 0), (1, 1), (3, 17), (500, 500), (1279, 1279), (7, 1273)] {
            b.copy_from_slice(&a);
            b[lo] ^= 1;
            b[hi] ^= 2;
            assert_eq!(find_changed_span(&a, &b), find_changed_span_scalar(&a, &b));
        }
    }

    #[test]
    fn flush_diff_rows_matches_full_copy_and_reports_skip_ratio() {
        const W: usize = 1920;
        const H: usize = 1080;
        const PIXELS: usize = W * H;

        let mut seed = 0xCAFE_BABE_9876_5432u64;
        let prev: Vec<u32> = (0..PIXELS).map(|_| lcg(&mut seed)).collect();
        let mut fb = prev.clone();

        // 1. Identical frame: 100.00% skipped, 0 rows written.
        let st_idle = unsafe {
            flush_diff_rows_volatile(fb.as_mut_ptr(), W, &prev, Some(&prev), W, 0, H)
        };
        assert_eq!(st_idle.rows_written, 0);
        assert_eq!(st_idle.pixels_written, 0);
        assert_eq!(st_idle.skip_bps(), 10_000);

        // 2. Caret / cursor blink (16x24 rect): >99.98% skipped.
        let mut curr_caret = prev.clone();
        for y in 400..424 {
            for x in 900..916 {
                curr_caret[y * W + x] ^= 0x00FF_FFFF;
            }
        }
        fb.copy_from_slice(&prev);
        let st_caret = unsafe {
            flush_diff_rows_volatile(fb.as_mut_ptr(), W, &curr_caret, Some(&prev), W, 0, H)
        };
        assert_eq!(fb, curr_caret);
        assert_eq!(st_caret.rows_written, 24);
        assert_eq!(st_caret.pixels_written, 24 * 16);
        assert!(st_caret.skip_bps() >= 9998);

        // 3. Status bar clock / tray update (1920x28): ~97.41% skipped.
        let mut curr_bar = prev.clone();
        for y in 0..28 {
            for x in 1600..1900 {
                curr_bar[y * W + x] ^= 0x0011_2233;
            }
        }
        fb.copy_from_slice(&prev);
        let st_bar = unsafe {
            flush_diff_rows_volatile(fb.as_mut_ptr(), W, &curr_bar, Some(&prev), W, 0, H)
        };
        assert_eq!(fb, curr_bar);
        assert_eq!(st_bar.rows_written, 28);
        assert_eq!(st_bar.pixels_written, 28 * 300);
        assert!(st_bar.skip_bps() >= 9950);

        // 4. Floating window update (400x300): ~94.21% skipped.
        let mut curr_win = prev.clone();
        for y in 200..500 {
            for x in 300..700 {
                curr_win[y * W + x] ^= 0x0055_AA33;
            }
        }
        fb.copy_from_slice(&prev);
        let st_win = unsafe {
            flush_diff_rows_volatile(fb.as_mut_ptr(), W, &curr_win, Some(&prev), W, 0, H)
        };
        assert_eq!(fb, curr_win);
        assert_eq!(st_win.rows_written, 300);
        assert_eq!(st_win.pixels_written, 300 * 400);
        assert!(st_win.skip_bps() >= 9420);

        // SIMD and scalar row-diff scans agree on every row.
        for y in 0..H {
            assert_eq!(
                find_changed_span(&curr_win[y * W..(y + 1) * W], &prev[y * W..(y + 1) * W]),
                find_changed_span_scalar(&curr_win[y * W..(y + 1) * W], &prev[y * W..(y + 1) * W]),
            );
        }
    }
}
