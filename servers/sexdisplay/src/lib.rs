#![no_std]
extern crate alloc;

pub mod a11y_filter;
pub mod capture;
pub mod color_temp;
pub mod cursor_plane;
pub mod damage_regions;
pub mod decor_lut;
pub mod frame_pace;
pub mod frame_pipeline;
pub mod glass_compositor_pass;
pub mod hdr_gamut;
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