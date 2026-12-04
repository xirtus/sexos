#![no_std]
extern crate alloc;

pub mod a11y_filter;
pub mod capture;
pub mod color_temp;
pub mod cursor_plane;
pub mod damage;
pub mod damage_regions;
pub mod decor_lut;
pub mod frame_pace;
pub mod frame_pipeline;
pub mod glass;
pub mod glass_compositor_pass;
pub mod hdr_gamut;
pub mod hotswap_state;
pub mod liquid_glass;
pub mod live_compositor;
pub mod monitors;
pub mod scene_graph;
pub mod simd_blit;
pub mod spring;
pub mod subpixel_text;
pub mod vrr_pacer;
pub mod wallpaper_accent;
pub mod wallpaper_cache;
pub mod webgpu_surface_bridge;

use sex_pdx::Rect;

pub struct Compositor {
    pub surface: Rect,
}

impl Compositor {
    pub fn new() -> Self {
        Self {
            surface: Rect { x: 0, y: 0, width: 1280, height: 720 },
        }
    }
}

#[cfg(test)]
mod damage_tests {
    use crate::damage::{Bands, Rect};

    #[test]
    fn duplicate_and_subsumed_rects_do_not_consume_slots() {
        let mut b = Bands::new();
        b.add_edges((100, 100, 200, 100), 28, 8, 1280, 800, 28);
        let px_once = b.pixels();
        b.add_edges((100, 100, 200, 100), 28, 8, 1280, 800, 28);
        assert_eq!(b.parts().len(), 4);
        assert_eq!(b.pixels(), px_once);
        b.add((120, 104, 50, 10), 1280, 800, 28);
        assert_eq!(b.parts().len(), 4);
    }

    #[test]
    fn collinear_adjacent_rects_coalesce_with_zero_waste() {
        let mut b = Bands::new();
        b.add((100, 100, 80, 20), 1280, 800, 28);
        b.add((180, 100, 60, 20), 1280, 800, 28);
        assert_eq!(b.parts().len(), 1);
        assert_eq!(b.parts()[0], Rect { x: 100, y: 100, right: 240, bottom: 120 });
        assert_eq!(b.pixels(), 140 * 20);
    }
}