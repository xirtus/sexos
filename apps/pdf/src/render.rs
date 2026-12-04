// SPDX-License-Identifier: GPL-3.0-only
//! Fast, allocation-conscious PDF page rendering with persistent glyph/font/outline
//! caching (`hayro::RenderCache`), reusable rasterizer buffers (`RenderContext`,
//! `Pixmap`, `vello_cpu::Resources`), and an LRU page cache that recycles pixel buffers.
use hayro::hayro_interpret::{InterpreterSettings, TransformExt};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{render_into, RenderCache, RenderSettings};

/// Maximum number of full-page bitmaps kept in the LRU cache.
const MAX_CACHED_PAGES: usize = 6;

/// A rendered page: `0x00RRGGBB` pixels, dimensions, page index, scale, and non-white ink count.
pub struct RenderedPage {
    pub pixels: Vec<u32>,
    pub w: usize,
    pub h: usize,
    pub page: usize,
    pub scale: f32,
    pub ink: usize,
}

impl RenderedPage {
    fn matches(&self, page: usize, scale: f32) -> bool {
        self.page == page && (self.scale - scale).abs() < 1e-4
    }
}

/// Reusable rasterizer state and LRU page cache (`'static`, outlives document reloads).
pub struct RenderPool {
    ctx: Option<RenderContext>,
    resources: Resources,
    pixmap: Option<Pixmap>,
    lru: Vec<RenderedPage>,
    interpreter_settings: InterpreterSettings,
    render_settings: RenderSettings,
}

impl Default for RenderPool {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderPool {
    pub fn new() -> Self {
        Self {
            ctx: None,
            resources: Resources::default(),
            pixmap: None,
            lru: Vec::with_capacity(MAX_CACHED_PAGES),
            interpreter_settings: InterpreterSettings::default(),
            render_settings: RenderSettings::default(),
        }
    }

    /// Drops cached page bitmaps (e.g. after the document is edited/reloaded), keeping
    /// the rasterizer scratch buffers warm.
    pub fn invalidate_pages(&mut self) {
        self.lru.clear();
    }

    /// Number of currently cached rendered pages.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn cached_count(&self) -> usize {
        self.lru.len()
    }

    /// Returns a cached page if `(page, scale)` is already rendered, moving it to MRU.
    pub fn get_cached(&mut self, page: usize, scale: f32) -> Option<&RenderedPage> {
        let pos = self.lru.iter().position(|r| r.matches(page, scale))?;
        if pos + 1 != self.lru.len() {
            let item = self.lru.remove(pos);
            self.lru.push(item);
        }
        self.lru.last()
    }

    /// Renders `page_index` at `scale` using the shared `cache`, storing the result in the
    /// LRU cache (recycling an evicted `Vec<u32>` buffer when full). Returns `(rendered, was_hit)`.
    pub fn render_cached<'a>(
        &mut self,
        pdf: &'a Pdf,
        cache: &RenderCache<'a>,
        page_index: usize,
        scale: f32,
    ) -> Option<(&RenderedPage, bool)> {
        if let Some(pos) = self.lru.iter().position(|r| r.matches(page_index, scale)) {
            if pos + 1 != self.lru.len() {
                let item = self.lru.remove(pos);
                self.lru.push(item);
            }
            return self.lru.last().map(|r| (r, true));
        }
        // Recycle the oldest page's pixel buffer if the LRU is full.
        let mut pixels = if self.lru.len() >= MAX_CACHED_PAGES {
            self.lru.remove(0).pixels
        } else {
            Vec::new()
        };
        let (w, h, ink) = self.render_into_vec(pdf, cache, page_index, scale, &mut pixels)?;
        self.lru.push(RenderedPage { pixels, w, h, page: page_index, scale, ink });
        self.lru.last().map(|r| (r, false))
    }

    /// Renders `page_index` at `scale` into a caller-supplied `Vec<u32>` (reusing its capacity),
    /// returning `(width, height, non_white_ink_pixels)`.
    pub fn render_into_vec<'a>(
        &mut self,
        pdf: &'a Pdf,
        cache: &RenderCache<'a>,
        page_index: usize,
        scale: f32,
        out: &mut Vec<u32>,
    ) -> Option<(usize, usize, usize)> {
        let pages = pdf.pages();
        let page = pages.get(page_index)?;
        let (pw, ph) = page.render_dimensions();
        let w_u16 = ((pw * scale) as u16).max(1);
        let h_u16 = ((ph * scale) as u16).max(1);

        // Reuse RenderContext when dimensions match; otherwise allocate at the new size.
        let ctx = match self.ctx.as_mut() {
            Some(c) if c.width() == w_u16 && c.height() == h_u16 => {
                c.reset();
                c
            }
            _ => {
                self.ctx = Some(RenderContext::new(w_u16, h_u16));
                self.ctx.as_mut().unwrap()
            }
        };

        let transform = Affine::scale_non_uniform(scale as f64, scale as f64)
            * page.initial_transform(true).to_kurbo();
        render_into(
            page,
            cache,
            &self.interpreter_settings,
            &self.render_settings,
            ctx,
            transform,
        );
        ctx.flush();

        // Reuse Pixmap when dimensions match.
        let pixmap = match self.pixmap.as_mut() {
            Some(p) if p.width() == w_u16 && p.height() == h_u16 => p,
            _ => {
                self.pixmap = Some(Pixmap::new(w_u16, h_u16));
                self.pixmap.as_mut().unwrap()
            }
        };

        ctx.render_with(
            &mut *pixmap,
            &mut self.resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(WHITE),
                ..Default::default()
            },
        );

        let (w, h) = (w_u16 as usize, h_u16 as usize);
        let count = w * h;
        out.clear();
        out.reserve(count);
        let rgba = pixmap.data_as_u8_slice();
        let mut ink = 0usize;
        // Convert RGBA8 -> 0x00RRGGBB and count non-white pixels in a single tight pass.
        for px in rgba.chunks_exact(4) {
            let rgb = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
            if rgb != 0x00ff_ffff {
                ink += 1;
            }
            out.push(rgb);
        }
        Some((w, h, ink))
    }

    /// Renders a thumbnail into a fresh `Vec<u32>` using the shared `RenderCache` and
    /// reusable `Resources`, without disturbing the main page's LRU slots.
    pub fn render_thumb<'a>(
        &mut self,
        pdf: &'a Pdf,
        cache: &RenderCache<'a>,
        page_index: usize,
        scale: f32,
    ) -> Option<(Vec<u32>, usize, usize)> {
        let mut pixels = Vec::new();
        let (w, h, _) = self.render_into_vec(pdf, cache, page_index, scale, &mut pixels)?;
        Some((pixels, w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const FIND10: &[u8] = include_bytes!("../../../tests/fixtures/pdf/find10.pdf");

    #[test]
    fn renders_and_caches_pages_with_buffer_reuse() {
        let pdf = Pdf::new(FIND10.to_vec()).expect("parses");
        let cache = RenderCache::new();
        let mut pool = RenderPool::new();

        // First render is a cache miss.
        let (w0, h0, ink0, hit0) = {
            let (r, hit) = pool.render_cached(&pdf, &cache, 0, 1.0).unwrap();
            (r.w, r.h, r.ink, hit)
        };
        assert!(!hit0);
        assert!(w0 > 500 && h0 > 700 && ink0 > 500, "{w0}x{h0} ink={ink0}");
        assert_eq!(pool.cached_count(), 1);

        // Second render of the same page+scale is an instant cache hit.
        let (_, hit1) = pool.render_cached(&pdf, &cache, 0, 1.0).unwrap();
        assert!(hit1);

        // Fill past MAX_CACHED_PAGES to exercise LRU eviction and buffer recycling.
        for p in 1..10 {
            let (r, hit) = pool.render_cached(&pdf, &cache, p, 1.0).unwrap();
            assert!(!hit);
            assert!(r.ink > 500, "page {p} ink={}", r.ink);
        }
        assert_eq!(pool.cached_count(), MAX_CACHED_PAGES);
        // Most recent pages are still cached; page 0 was evicted.
        assert!(pool.get_cached(9, 1.0).is_some());
        assert!(pool.get_cached(0, 1.0).is_none());

        pool.invalidate_pages();
        assert_eq!(pool.cached_count(), 0);
    }

    #[test]
    fn renders_1080p_page_quickly_with_warm_cache() {
        let pdf = Pdf::new(FIND10.to_vec()).expect("parses");
        let cache = RenderCache::new();
        let mut pool = RenderPool::new();
        // 1920px wide on a 612pt Letter page => scale ~ 3.137 (1920x2484, >1080p).
        // Fit-page inside 1920x1080 => scale ~ 1.3636 (834x1080).
        // Test 1080p-width (~1920px wide) render with warm font/glyph cache.
        let scale = 1920.0 / 612.0;
        let mut buf = Vec::new();
        // Warm up font & glyph caches on page 0.
        let (w, h, ink) = pool.render_into_vec(&pdf, &cache, 0, scale, &mut buf).unwrap();
        assert!(w >= 1919 && h >= 1080 && ink > 1000, "{w}x{h} ink={ink}");

        // Time rendering a fresh page (page 1) at 1920px width reusing RenderCache + buffers.
        let started = Instant::now();
        let (w1, h1, ink1) = pool.render_into_vec(&pdf, &cache, 1, scale, &mut buf).unwrap();
        let elapsed = started.elapsed();
        assert_eq!((w1, h1), (w, h));
        assert!(ink1 > 1000);
        // Under release mode this must be well under 50 ms; under debug mode allow generous headroom.
        #[cfg(not(debug_assertions))]
        assert!(elapsed.as_millis() < 50, "1080p render took {} ms (budget < 50 ms)", elapsed.as_millis());
        #[cfg(debug_assertions)]
        assert!(elapsed.as_millis() < 2000, "debug 1080p render took {} ms", elapsed.as_millis());
    }
}
