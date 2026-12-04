// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/damage_regions.rs"]
mod damage_regions;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/cursor_plane.rs"]
mod cursor_plane;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/vrr_pacer.rs"]
mod vrr_pacer;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/hdr_gamut.rs"]
mod hdr_gamut;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/subpixel_text.rs"]
mod subpixel_text;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/liquid_glass.rs"]
mod liquid_glass;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/wallpaper_accent.rs"]
mod wallpaper_accent;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/glass_compositor_pass.rs"]
mod glass_compositor_pass;

#[allow(dead_code, unexpected_cfgs)]
#[path = "../../servers/sexdisplay/src/live_compositor.rs"]
mod live_compositor;

use cursor_plane::{blend_argb_over, CursorPlane, CursorScale};
use damage_regions::{DamageRect, DamageRegion};
use hdr_gamut::{
    apply_matrix_q14, apply_p3_to_srgb_span, gamut_clip_preserve_saturation, hlg_inv_oetf_q16,
    linear_to_srgb_u8, p3_linear_to_srgb_linear, p3_srgb8_to_srgb8, pq_eotf_nits_q8,
    srgb8_to_p3_srgb8, srgb_linear_to_p3_linear, srgb_to_linear_q16, tone_map_code_to_srgb8,
    tone_map_nits_q8_to_linear_q16, HdrTransfer, ToneMapConfig, ToneMapLut10, ToneMapLut12,
    DISPLAY_P3_TO_SRGB_Q14, Q16_ONE, SRGB_TO_DISPLAY_P3_Q14,
};
use live_compositor::{
    pack_rgb10, unpack_rgb10, ColorOutputMode, CompositorLayer, LayerColorSpace, LayerContent,
    LiveCompositor,
};
use subpixel_text::{
    blend_channel_gamma_aware, blend_pixel_subpixel, blend_subpixel_scanline,
    blend_subpixel_scanline_u32, filter_subpixel_row, fir_5tap_sample, fir_5tap_x16, Rgba32,
    SubpixelOrder,
};
use vrr_pacer::{interval_us_to_hz_x100, VrrConfig, VrrPacer};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_i16(&mut self) -> i16 {
        i16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_rect_screen(&mut self) -> DamageRect {
        if self.next_bool() {
            let x = (self.next_i16() as i32).clamp(-2048, 2048);
            let y = (self.next_i16() as i32).clamp(-2048, 2048);
            let w = (self.next_u16() as u32) % 2048;
            let h = (self.next_u16() as u32) % 2048;
            DamageRect::new(x, y, w, h)
        } else {
            let x0 = (self.next_i16() as i32).clamp(-2048, 2048);
            let y0 = (self.next_i16() as i32).clamp(-2048, 2048);
            let x1 = (self.next_i16() as i32).clamp(-2048, 2048);
            let y1 = (self.next_i16() as i32).clamp(-2048, 2048);
            DamageRect::from_bounds(x0, y0, x1, y1)
        }
    }
}

fn fuzz_damage_regions(cur: &mut ByteCursor<'_>) {
    let mut reg16: DamageRegion<16> = DamageRegion::new();
    let mut reg4: DamageRegion<4> = DamageRegion::new();

    let screen_w = (cur.next_u16() as u32) % 2048;
    let screen_h = (cur.next_u16() as u32) % 2048;
    let ops = 1 + (cur.next_u8() as usize % 36);

    for _ in 0..ops {
        match cur.next_u8() % 8 {
            0 | 1 | 2 => {
                let r = cur.next_rect_screen();
                let r2 = cur.next_rect_screen();
                let _ = (
                    r.is_empty(),
                    r.width(),
                    r.height(),
                    r.area(),
                    r.contains(r2),
                    r.intersects(r2),
                    r.intersection(r2),
                    r.bounding_union(r2),
                    r.can_exact_merge(r2),
                    r.merge_waste_area(r2),
                    r.subtract(r2),
                );
                reg16.add(r);
                reg4.add(r);
            }
            3 => {
                let occ = cur.next_rect_screen();
                reg16.subtract_occluder(occ);
                reg4.subtract_occluder(occ);
            }
            4 => {
                let occs = [cur.next_rect_screen(), cur.next_rect_screen()];
                reg16.subtract_occluders(&occs);
                reg4.subtract_occluders(&occs);
            }
            5 => {
                reg16.union_with(&reg4);
            }
            6 => {
                if cur.next_bool() {
                    reg16.clip_to_screen(screen_w, screen_h);
                    reg4.clip_to_screen(screen_w, screen_h);
                } else {
                    let clip = cur.next_rect_screen();
                    reg16.clip_to_rect(clip);
                    reg4.clip_to_rect(clip);
                }
            }
            _ => {
                let px = (cur.next_i16() as i32).clamp(-2048, 2048);
                let py = (cur.next_i16() as i32).clamp(-2048, 2048);
                let probe = cur.next_rect_screen();
                let _ = (
                    reg16.covers_point(px, py),
                    reg16.covers_rect(probe),
                    reg16.bounds(),
                    reg16.total_area(),
                    reg16.coalesce_merges(),
                    reg4.len(),
                );
            }
        }
        assert!(reg16.len() <= reg16.capacity());
        assert!(reg4.len() <= reg4.capacity());
    }

    let stats = reg16.bandwidth_stats(screen_w, screen_h);
    assert!(stats.dirty_bps <= 10_000);
    assert!(stats.saved_bps <= 10_000);
    assert!(stats.saved_percent <= 100);
    let _ = (
        reg16.bandwidth_saved_percent(screen_w, screen_h),
        reg16.bandwidth_saved_bps(screen_w, screen_h),
    );
    reg16.clear();
    assert!(reg16.is_empty());
}

fn fuzz_cursor_plane(cur: &mut ByteCursor<'_>) {
    let mut plane = Box::new(CursorPlane::new());
    let fb_w = 1 + ((cur.next_u8() as u32) % 48);
    let fb_h = 1 + ((cur.next_u8() as u32) % 48);
    let fb_stride = (fb_w as usize) + ((cur.next_u8() as usize) % 8);
    let mut fb = vec![0xFF20_3040u32; fb_stride * (fb_h as usize)];

    // Blend helper sanity with arbitrary ARGB pixels.
    let _ = blend_argb_over(cur.next_u32(), cur.next_u32());

    // Load initial sprite (may also exercise invalid dimensions/short slice).
    let sw = cur.next_u8() % 72;
    let sh = cur.next_u8() % 72;
    let hx = cur.next_u8();
    let hy = cur.next_u8();
    let sprite_len = ((sw as usize).min(24) * (sh as usize).min(24)).min(576);
    let mut sprite = Vec::with_capacity(sprite_len);
    for _ in 0..sprite_len {
        sprite.push(cur.next_u32());
    }
    let _ = plane.set_sprite(sw, sh, hx, hy, &sprite);

    // Ensure a valid sprite is loaded for subsequent clipping & save-under ops.
    if plane.sprite_size() == (0, 0) {
        let valid_w = 1 + (cur.next_u8() % 16);
        let valid_h = 1 + (cur.next_u8() % 16);
        let fallback = vec![cur.next_u32(); (valid_w as usize) * (valid_h as usize)];
        let _ = plane.set_sprite(valid_w, valid_h, hx, hy, &fallback);
    }

    let original_fb = fb.clone();
    let mut now_us = cur.next_u32() as u64;
    let ops = 1 + (cur.next_u8() as usize % 24);

    for _ in 0..ops {
        now_us = now_us.saturating_add((cur.next_u16() as u64) % 4096);
        match cur.next_u8() % 7 {
            0 => {
                plane.set_visible(cur.next_bool());
            }
            1 => {
                plane.set_scale(CursorScale::from_u8(cur.next_u8() % 4));
            }
            2 => {
                plane.set_coalesce_interval_us((cur.next_u16() as u64) % 5000);
            }
            3 => {
                let x = (cur.next_i16() as i32).clamp(-128, 128);
                let y = (cur.next_i16() as i32).clamp(-128, 128);
                plane.submit_pointer_move(x, y, now_us);
                let _ = plane.clipped_bounds_at(x, y, fb_w, fb_h);
            }
            4 => {
                let dx = (cur.next_i16() as i32).clamp(-64, 64);
                let dy = (cur.next_i16() as i32).clamp(-64, 64);
                plane.submit_pointer_delta(dx, dy, fb_w, fb_h, now_us);
            }
            5 => {
                let _ = plane.try_commit_decoupled(&mut fb, fb_w, fb_h, fb_stride, now_us);
            }
            _ => {
                let pair = plane.commit_immediate(&mut fb, fb_w, fb_h, fb_stride, now_us);
                let _ = (pair.is_empty(), pair.count());
            }
        }
    }

    // Restoring save-under must always recover the exact original framebuffer pixels.
    let _ = plane.restore_under(&mut fb, fb_w, fb_h, fb_stride);
    assert_eq!(fb, original_fb);
    let _ = (
        plane.scale(),
        plane.is_visible(),
        plane.hotspot(),
        plane.committed_pos(),
        plane.pending_pos(),
        plane.has_pending_update(),
        plane.has_save_under(),
        plane.saved_rect(),
        plane.events_received(),
        plane.events_coalesced(),
        plane.commits(),
        plane.coalesce_interval_us(),
    );
}

fn fuzz_vrr_hdr_subpixel(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. VRR Pacer
    let cfg = match cur.next_u8() % 3 {
        0 => VrrConfig::oled_48_240(),
        1 => VrrConfig::freesync_48_144(),
        _ => VrrConfig::new(
            cur.next_u16() as u32,
            cur.next_u16() as u32,
            cur.next_u32(),
            cur.next_u16() as u32,
            cur.next_bool(),
            cur.next_u8(),
        ),
    };
    let mut pacer = VrrPacer::new(cfg);
    let frames = 1 + (cur.next_u8() as usize % 20);
    for _ in 0..frames {
        let render_us = cur.next_u32();
        let dec = pacer.record_frame(render_us);
        assert!(dec.panel_interval_us >= cfg.min_interval_us());
        assert!(dec.panel_interval_us <= cfg.max_interval_us());
        let _ = interval_us_to_hz_x100(dec.panel_interval_us);
    }
    let _ = (pacer.frames_paced(), pacer.lfc_frames(), pacer.slew_clamps());
    pacer.reset();

    // 2. HDR10 PQ / HLG & Display-P3 <-> sRGB Gamut
    let transfer = if cur.next_bool() {
        HdrTransfer::Pq
    } else {
        HdrTransfer::Hlg
    };
    let tm_cfg = ToneMapConfig::new(cur.next_u16(), cur.next_u16(), transfer);
    let code = cur.next_u16();
    let depth = if cur.next_bool() { 12 } else { 10 };
    let nits_q8 = pq_eotf_nits_q8(code, depth);
    let _ = hlg_inv_oetf_q16(code, depth);
    let lin = tone_map_nits_q8_to_linear_q16(nits_q8, tm_cfg);
    assert!(lin <= Q16_ONE);
    let _ = linear_to_srgb_u8(lin);
    let _ = tone_map_code_to_srgb8(code, depth, tm_cfg);

    let lut10 = ToneMapLut10::new(tm_cfg);
    let _ = lut10.map_rgb(cur.next_u16(), cur.next_u16(), cur.next_u16());
    if cur.next_u8() % 8 == 0 {
        let lut12 = ToneMapLut12::new(tm_cfg);
        let _ = lut12.map_rgb(cur.next_u16(), cur.next_u16(), cur.next_u16());
    }

    let r8 = cur.next_u8();
    let g8 = cur.next_u8();
    let b8 = cur.next_u8();
    let lr = srgb_to_linear_q16(r8);
    let lg = srgb_to_linear_q16(g8);
    let lb = srgb_to_linear_q16(b8);
    let (mr, mg, mb) = apply_matrix_q14(&DISPLAY_P3_TO_SRGB_Q14, lr, lg, lb);
    let (cr, cg, cb) = gamut_clip_preserve_saturation(mr, mg, mb);
    assert!(cr <= Q16_ONE && cg <= Q16_ONE && cb <= Q16_ONE);
    let _ = apply_matrix_q14(&SRGB_TO_DISPLAY_P3_Q14, cr, cg, cb);
    let _ = p3_linear_to_srgb_linear(lr, lg, lb);
    let _ = srgb_linear_to_p3_linear(lr, lg, lb);
    let _ = p3_srgb8_to_srgb8(r8, g8, b8);
    let _ = srgb8_to_p3_srgb8(r8, g8, b8);

    let mut span = [cur.next_u32(), cur.next_u32(), cur.next_u32(), cur.next_u32()];
    apply_p3_to_srgb_span(&mut span);

    // 3. LCD Subpixel Text Blender
    let cov_len = raw.len().min(96);
    let cov = &raw[..cov_len];
    let mut filtered = vec![0u8; cov_len];
    filter_subpixel_row(cov, &mut filtered);
    if !cov.is_empty() {
        let idx = (cur.next_u8() as usize) % cov.len();
        let _ = fir_5tap_x16(cov, idx as isize);
        let _ = fir_5tap_sample(cov, idx);
    }
    let order = if cur.next_bool() {
        SubpixelOrder::Rgb
    } else {
        SubpixelOrder::Bgr
    };
    let fg = Rgba32::from_rgba(cur.next_u8(), cur.next_u8(), cur.next_u8(), cur.next_u8());
    let bg = Rgba32::from_rgba(cur.next_u8(), cur.next_u8(), cur.next_u8(), cur.next_u8());
    let _ = blend_channel_gamma_aware(bg.r(), fg.r(), cur.next_u8());
    let _ = blend_pixel_subpixel(bg, fg, [cur.next_u8(), cur.next_u8(), cur.next_u8()], order);
    let mut scan_rgba = vec![bg; (cov_len / 3).max(1)];
    let _ = blend_subpixel_scanline(&mut scan_rgba, cov, fg, order);
    let mut scan_u32 = vec![bg.as_u32(); (cov_len / 3).max(1)];
    let _ = blend_subpixel_scanline_u32(&mut scan_u32, cov, fg, order);
}

fn fuzz_live_compositor(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let w = 8 + ((cur.next_u8() as u32) % 40);
    let h = 8 + ((cur.next_u8() as u32) % 40);
    let fb_stride = (w as usize) + ((cur.next_u8() as usize) % 4);
    let mut fb = vec![0xFF10_2030u32; fb_stride * (h as usize)];

    let vrr_cfg = VrrConfig::new(
        24 + ((cur.next_u8() as u32) % 40),
        60 + ((cur.next_u8() as u32) % 180),
        1 + ((cur.next_u16() as u32) % 65536),
        (cur.next_u16() as u32) % 4000,
        cur.next_bool(),
        1 + (cur.next_u8() % 4),
    );
    let mut comp = LiveCompositor::new(w, h, vrr_cfg);

    // Configure cursor sprite.
    let cw = 1 + (cur.next_u8() % 8);
    let ch = 1 + (cur.next_u8() % 8);
    let cursor_sprite = vec![cur.next_u32(); (cw as usize) * (ch as usize)];
    let _ = comp
        .cursor_plane_mut()
        .set_sprite(cw, ch, cur.next_u8() % cw, cur.next_u8() % ch, &cursor_sprite);
    comp.cursor_plane_mut()
        .set_scale(CursorScale::from_u8(cur.next_u8() % 3));
    comp.cursor_plane_mut().set_visible(cur.next_bool());

    // Prepare backing pixel & subpixel buffers for layers.
    let pix_w = 1 + ((cur.next_u8() as u32) % 16);
    let pix_h = 1 + ((cur.next_u8() as u32) % 16);
    let pix_buf: Vec<u32> = (0..(pix_w as usize) * (pix_h as usize))
        .map(|i| {
            let b = raw[i % raw.len()];
            pack_rgb10((b as u16) << 2, ((b ^ 0x55) as u16) << 2, ((b ^ 0xAA) as u16) << 2)
        })
        .collect();
    let _ = unpack_rgb10(pix_buf[0]);

    let txt_w = 1 + ((cur.next_u8() as u32) % 16);
    let txt_h = 1 + ((cur.next_u8() as u32) % 8);
    let txt_stride = (txt_w as usize) * 3;
    let txt_cov: Vec<u8> = (0..txt_stride * (txt_h as usize))
        .map(|i| raw[i % raw.len()])
        .collect();

    let mut now_us = cur.next_u32() as u64;
    let frames = 1 + (cur.next_u8() as usize % 6);

    for f in 0..frames {
        now_us = now_us.saturating_add(1000 + ((cur.next_u16() as u64) % 20_000));

        // Optionally switch color output mode / subpixel order between frames.
        let mode = match cur.next_u8() % 4 {
            0 => ColorOutputMode::SdrSrgb,
            1 => ColorOutputMode::DisplayP3ToSrgb,
            2 => ColorOutputMode::Hdr10PqToSrgb,
            _ => ColorOutputMode::HlgToSrgb,
        };
        comp.set_color_output_mode(mode, cur.next_u16());
        comp.set_subpixel_order(if cur.next_bool() {
            SubpixelOrder::Rgb
        } else {
            SubpixelOrder::Bgr
        });

        comp.begin_frame(now_us);

        // Drive idle / cursor-only / partial-damage cycles.
        let cycle = cur.next_u8() % 4;
        if cycle == 1 || cycle == 3 {
            let cx = (cur.next_i16() as i32).clamp(-16, (w as i32) + 16);
            let cy = (cur.next_i16() as i32).clamp(-16, (h as i32) + 16);
            comp.move_cursor(cx, cy, now_us);
        }
        if cycle == 2 || cycle == 3 {
            let dmg_count = 1 + (cur.next_u8() as usize % 4);
            for _ in 0..dmg_count {
                let dx = (cur.next_i16() as i32).clamp(-16, (w as i32) + 16);
                let dy = (cur.next_i16() as i32).clamp(-16, (h as i32) + 16);
                let dw = (cur.next_u8() as u32) % (w + 8);
                let dh = (cur.next_u8() as u32) % (h + 8);
                comp.submit_window_damage_xywh(dx, dy, dw, dh);
            }
            if cur.next_bool() {
                let ox = (cur.next_i16() as i32).clamp(-8, w as i32);
                let oy = (cur.next_i16() as i32).clamp(-8, h as i32);
                comp.submit_opaque_occluder(DamageRect::new(
                    ox,
                    oy,
                    (cur.next_u8() as u32) % (w + 1),
                    (cur.next_u8() as u32) % (h + 1),
                ));
            }
        }

        let cs0 = match cur.next_u8() % 3 {
            0 => LayerColorSpace::Srgb8,
            1 => LayerColorSpace::DisplayP3,
            _ => LayerColorSpace::Hdr10Rgb10,
        };
        let cs1 = match cur.next_u8() % 3 {
            0 => LayerColorSpace::Srgb8,
            1 => LayerColorSpace::DisplayP3,
            _ => LayerColorSpace::Hdr10Rgb10,
        };

        let layers = [
            CompositorLayer {
                id: 1,
                bounds: DamageRect::new(0, 0, w, h),
                opaque: cur.next_bool(),
                color_space: cs0,
                content: LayerContent::Solid(cur.next_u32()),
            },
            CompositorLayer {
                id: 2,
                bounds: DamageRect::new(
                    (cur.next_u8() as i32) % (w as i32),
                    (cur.next_u8() as i32) % (h as i32),
                    pix_w,
                    pix_h,
                ),
                opaque: cur.next_bool(),
                color_space: cs1,
                content: LayerContent::Pixels {
                    data: &pix_buf,
                    width: pix_w,
                    height: pix_h,
                    stride: pix_w as usize,
                },
            },
            CompositorLayer {
                id: 3,
                bounds: DamageRect::new(
                    (cur.next_u8() as i32) % (w as i32),
                    (cur.next_u8() as i32) % (h as i32),
                    txt_w,
                    txt_h,
                ),
                opaque: false,
                color_space: LayerColorSpace::Srgb8,
                content: LayerContent::SubpixelText {
                    fg: Rgba32::from_rgba(
                        cur.next_u8(),
                        cur.next_u8(),
                        cur.next_u8(),
                        cur.next_u8(),
                    ),
                    coverage_3x: &txt_cov,
                    width: txt_w,
                    height: txt_h,
                    stride_3x: txt_stride,
                },
            },
        ];

        let stats = comp.composite_frame(&mut fb, fb_stride, &layers);
        assert!(stats.bandwidth_saved_bps <= 10_000);
        assert!(stats.pixels_skipped_pct <= 100);
        assert_eq!(stats.frame_index, (f as u64) + 1);

        let (vrr_dec, post_stats) = comp.present_vrr(cur.next_u32() % 100_000);
        assert_eq!(post_stats.vrr_interval_us, vrr_dec.panel_interval_us);
    }

    let _ = (
        comp.screen_width(),
        comp.screen_height(),
        comp.damage_region().len(),
        comp.vrr_pacer().frames_paced(),
        comp.hdr_tone_mapper().is_enabled(),
        comp.p3_converter().is_enabled(),
        comp.subpixel_blender().order(),
        comp.last_stats().frame_index,
    );
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 5 {
        0 => fuzz_damage_regions(&mut cur),
        1 => fuzz_cursor_plane(&mut cur),
        2 => fuzz_vrr_hdr_subpixel(data, &mut cur),
        3 => fuzz_live_compositor(data, &mut cur),
        _ => {
            fuzz_damage_regions(&mut cur);
            fuzz_cursor_plane(&mut cur);
            fuzz_vrr_hdr_subpixel(data, &mut cur);
            fuzz_live_compositor(data, &mut cur);
        }
    }
});
