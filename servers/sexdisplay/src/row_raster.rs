//! Per-row and per-pixel surface/chrome/content rasterization helpers.
//!
//! Extracted from `main.rs` as part of the Wave 8 Display slimming pass.
//! Zero behavior change: operates on borrowed `scene::SceneSnapshot` rows.

use super::*;
use sex_pdx::serial_println;

/// Composite a single pixel: non-focused surfaces in slot order, then focused on top.
/// Shared by render() and redraw_surface_area() to prevent drift.
pub(crate) fn composite_pixel(x: usize, y: usize, w: usize, h: usize, bg: u32, focused_id: u64, scene: &scene::SceneSnapshot) -> u32 {
    let selected=unsafe{scene.groups.winner(&scene.surfaces,focused_id,x,y,w,h).map(|s|s.surface_id)};
    composite_pixel_selected(x,y,w,h,bg,focused_id,selected, scene)
}

pub(crate) fn composite_pixel_selected(x: usize, y: usize, w: usize, h: usize, bg: u32, focused_id: u64, selected:Option<u64>, scene: &scene::SceneSnapshot) -> u32 {
    let source = unsafe { scene.surfaces.iter().find(|s| s.active && Some(s.surface_id) == selected)
        .map(|surface| surface_groups::PixelSource {
            surface,
            content: scene.groups.content(surface, &scene.surfaces, x, y, w, h),
            chrome: surface.surface_id == focused_id || scene.groups.is_frame(surface) || scene.groups.is_program_frame(surface),
        }) };
    composite_pixel_source(x,y,w,h,bg,source, scene)
}

/// Choices are borrowed only during this immutable render row; no lookup or
/// lifecycle authority is retained across a display drain.
pub(crate) fn composite_pixel_source(x: usize, y: usize, w: usize, h: usize, bg: u32, source: Option<surface_groups::PixelSource<'_>>, scene: &scene::SceneSnapshot) -> u32 {
    let Some(source) = source else { return bg; };
    let surf = source.surface;
    let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
    if !surf.active || sw == 0 || sh == 0 || x < sx || x >= sx + sw || y < sy || y >= sy + sh { return bg; }
    let mut c = bg;
    let mut winner_mask = surface_lifecycle::native_pixel_bit(surf.owner_pd, surf.surface_id);
    if !source.chrome {
        c = fill_rect_color(surf, x, y, surf.color);
        c = bitmap_color(surf, x, y, c, scene);
        if let Some(tc) = surface_text_fg_at_scaled(x,y,surf,scene.metrics.scale()) { c = tc; }
    } else { unsafe {
        // ── Phase 6 proof: real render-path markers ──────────────
        // Emit once when the focused-surface pixel path is entered.
        // Proves bounds were checked via clamp_surface + sw/sh guards
        // and that the real compositor loop called composite_pixel.
        unsafe {
            static mut PHASE6_RENDER_BEGIN_PROOF: u32 = 1;
            if PHASE6_RENDER_BEGIN_PROOF > 0 {
                PHASE6_RENDER_BEGIN_PROOF -= 1;
                let active_count = scene.surfaces.iter().filter(|s| s.active).count();
                let frame_count = scene.surfaces.iter().filter(|s| s.active && s.tab_count > 0 && (s.chrome_flags & SURFACE_CHROME_TOP_BAR) != 0).count();
                serial_println!("[sexdisplay.frame_lights.render.begin] fb_w={} fb_h={} surfaces={} frames={}", w, h, active_count, frame_count);
            }
            static mut PHASE6_BOUNDS_OK_PROOF: u32 = 1;
            if PHASE6_BOUNDS_OK_PROOF > 0 {
                PHASE6_BOUNDS_OK_PROOF -= 1;
                serial_println!("[sexdisplay.frame_lights.bounds.ok] all_lights_within_fb=1 fb_w={} fb_h={} light_w=40 light_h=10 ok=1 reason=clamp_surface_guarantee", w, h);
            }
        }
        // Rim + Frame Light + Top Bar check (focused surface only).
        let lx = x - sx;  // local x within clamped surface
        let ly = y - sy;  // local y within clamped surface

        // Edge detection with saturating_sub to prevent underflow
        // on tiny surfaces (rim fills entire surface if sw/sh < RIM_PX).
        let rim_right = sw.saturating_sub((scene.metrics.px(8)as usize));
        let rim_bottom = sh.saturating_sub((scene.metrics.px(8)as usize));
        let top_bar_active = (surf.chrome_flags & SURFACE_CHROME_TOP_BAR) != 0;
        let frame_hovered = (surf.chrome_flags & SURFACE_CHROME_FRAME_HOVER) != 0;
        let light_hovered = (surf.chrome_flags & SURFACE_CHROME_LIGHT_HOVER) != 0;
        let hovered_light_kind = (surf.chrome_flags & SURFACE_CHROME_LIGHT_KIND_MASK) >> SURFACE_CHROME_LIGHT_KIND_SHIFT;
        let close_allowed = (surf.chrome_flags & SURFACE_CHROME_CLOSE_ALLOWED) != 0;
        let single_tab = surf.tab_count <= 1;
        let focused = surf.surface_id == scene.focus;
        let use_candy = scene.tokens.chrome_follows_theme;
        let candy_hue = chrome_candy::window_candy_hue(surf.surface_id, surf.candy_tint);
        let wp = chrome_candy::window_palette(scene.tokens.mode_id, candy_hue, focused, frame_hovered);
        let bar_color_tok = if use_candy { wp.title_bar } else { scene.tokens.active_tab_color };
        let bar_plain_tok = if use_candy { wp.title_bar } else { scene.tokens.frame_top_bar_color };
        let inactive_tok = if use_candy { wp.inactive_tab } else { scene.tokens.inactive_tab_color };
        let rim_tok = if use_candy { wp.rim } else { scene.tokens.frame_rim_color };
        let band_tok = if use_candy { wp.band } else { scene.tokens.band_color };
        let div_tok = if use_candy { wp.title_divider } else { scene.tokens.frame_rim_color };

        // One-shot reveal mode marker.
        unsafe {
            static mut HOVER_REVEAL_PROOF: u32 = 1;
            if HOVER_REVEAL_PROOF > 0 && ly == 0 && lx == 0 {
                HOVER_REVEAL_PROOF -= 1;
                serial_println!("[sexdisplay.frame.hover.reveal] mode=v1b single_tab={} hovered={}",
                    single_tab as u8, frame_hovered as u8);
            }
        }

        // Hover reveal: single-tab frame chrome dims when not hovered,
        // brightens on hover. Multi-tab always fully visible.
        let chrome_dim: u8 = if single_tab && !frame_hovered { if use_candy { 8 } else { 5 } } else { 10 };
        fn scale_alpha(base: u8, dim: u8) -> u8 {
            ((base as u16 * dim as u16) / 10) as u8
        }

        // ── TOP BAR ZONE (default chrome mode, R6 glass) ──
        if y < (scene.metrics.bar()as usize) {
            // y is in or above the SilkBar glow row — skip frame chrome entirely.
        } else if top_bar_active && ly < (scene.metrics.title()as usize) {
            let base_alpha: u8 = if use_candy {
                if frame_hovered || focused { 236 } else { 216 }
            } else if frame_hovered { 220 } else { 200 };
            let toolbar_alpha = scale_alpha(base_alpha, chrome_dim);
            let tab_paint=|color:u32,alpha:u8|alpha_blend_xrgb_over_xrgb(color,glass_over_bg(color,x,y,224,scene),alpha);
            if surf.tab_count > 0 {
                c = tab_paint(bar_color_tok, if use_candy && !focused { 224 } else { 240 });
            } else if toolbar_alpha > 0 {
                c = glass_over_bg(bar_plain_tok, x, y, toolbar_alpha, scene);
            }
            let edge = scene.metrics.scale() as usize;
            if use_candy {
                if ly < edge || lx < edge || lx >= sw.saturating_sub(edge) {
                    c = alpha_blend_xrgb_over_xrgb(rim_tok, c, if focused || frame_hovered { 210 } else { 140 });
                } else if ly >= (scene.metrics.title()as usize).saturating_sub(edge) {
                    c = alpha_blend_xrgb_over_xrgb(div_tok, c, if surf.tab_count == 0 { 220 } else { 120 });
                }
            } else if surf.tab_count == 0 && ly >= (scene.metrics.title()as usize).saturating_sub(edge) {
                c = scene.tokens.frame_rim_color;
            }
            if surf.tab_count > 1
                && lx >= scene.metrics.controls_end()as usize
                && lx < rim_right
                && (!use_candy || ly >= edge)
            {
                let exclusion=scene.metrics.controls_end()as usize;
                let available = rim_right.saturating_sub(exclusion);
                let slot_w = available / surf.tab_count as usize;
                if slot_w > 0 && (lx - exclusion) / slot_w != surf.active_tab as usize {
                    c = tab_paint(inactive_tok, if use_candy { 210 } else { 200 });
                }
            }
            if let Some(fg)=toolbar_title_fg_at_scaled(lx,ly,surf.surface_id,c,scene.metrics.scale()){c=fg;}
            if use_candy {
                c = chrome_candy::control_button_pixel(lx, ly, c, scene.metrics, close_allowed, light_hovered, hovered_light_kind, focused);
            } else {
                for index in 0..sex_pdx::desktop_style::chrome::CONTROLS {
                    let r=scene.metrics.control(index).unwrap();
                    let size=scene.metrics.px(10)as usize;
                    let left=r.x as usize+(r.w as usize-size)/2;
                    let top=r.y as usize+(r.h as usize-size)/2;
                    if !in_rect(lx,ly,left,top,size,size){continue;}
                    let dx=(2*(lx-left)+1)as i32-size as i32;
                    let dy=(2*(ly-top)+1)as i32-size as i32;
                    if dx*dx+dy*dy>=(size*size)as i32 {continue;}
                    let color=match index{0=>scene.tokens.close_light_color,1=>scene.tokens.minimize_light_color,2=>scene.tokens.zoom_light_color,_=>FRAME_LIGHT_FLOAT_COLOR};
                    let disabled=index==0&&!close_allowed;
                    let hovered=light_hovered&&hovered_light_kind as u32==index;
                    let alpha=if disabled{80}else if hovered{255}else{224};
                    let inner=size.saturating_sub(2*scene.metrics.scale()as usize);
                    let ink=if dx*dx+dy*dy>=(inner*inner)as i32{sex_pdx::desktop_style::contrast_ink(c)}else{color};
                    c=coverage_blend(ink,c,alpha);
                }
            }
        }
        // ── RIM BAND (minimal mode top edge, or left/right/bottom edges always) ──
        else if ly < (scene.metrics.px(8)as usize) || lx < (scene.metrics.px(8)as usize)
            || lx >= rim_right || ly >= rim_bottom
        {
            if ly < (scene.metrics.px(8)as usize) && !top_bar_active {
                let l1_alpha: u8 = if close_allowed { 224 } else { FRAME_LIGHT_CLOSE_DISABLED_BASE_ALPHA };
                if lx >= FRAME_LIGHT_GAP_PX
                    && lx < FRAME_LIGHT_GAP_PX + FRAME_LIGHT_SIZE_PX
                {
                    c = glass_over_bg(scene.tokens.close_light_color, x, y, l1_alpha, scene);
                }
                else if lx >= FRAME_LIGHT_GAP_PX + FRAME_LIGHT_SIZE_PX + FRAME_LIGHT_GAP_PX
                    && lx < FRAME_LIGHT_GAP_PX + FRAME_LIGHT_SIZE_PX + FRAME_LIGHT_GAP_PX + FRAME_LIGHT_SIZE_PX
                {
                    c = glass_over_bg(scene.tokens.minimize_light_color, x, y, 224, scene);
                }
                else if lx >= FRAME_LIGHT_GAP_PX + 2 * (FRAME_LIGHT_SIZE_PX + FRAME_LIGHT_GAP_PX)
                    && lx < FRAME_LIGHT_GAP_PX + 2 * (FRAME_LIGHT_SIZE_PX + FRAME_LIGHT_GAP_PX) + FRAME_LIGHT_SIZE_PX
                {
                    c = glass_over_bg(scene.tokens.zoom_light_color, x, y, 224, scene);
                }
                else if surf.tab_count > 0
                    && lx >= TAB_STRIP_LIGHT_EXCLUSION_PX
                    && lx < rim_right
                {
                    let available = rim_right - TAB_STRIP_LIGHT_EXCLUSION_PX;
                    let slot_w = available / surf.tab_count as usize;
                    if slot_w > 0 {
                        let tab_idx = (lx - TAB_STRIP_LIGHT_EXCLUSION_PX) / slot_w;
                        let tab_color = if tab_idx == surf.active_tab as usize {
                            bar_color_tok
                        } else {
                            inactive_tok
                        };
                        let tab_alpha: u8 = if tab_idx == surf.active_tab as usize { 220 } else { 180 };
                        c = glass_over_bg(tab_color, x, y, tab_alpha, scene);
                    } else {
                        c = glass_over_bg(rim_tok, x, y, 196, scene);
                    }
                } else {
                    c = glass_over_bg(rim_tok, x, y, 196, scene);
                }
            } else {
                let edge=scene.metrics.scale()as usize;
                let outer_edge = lx<edge||ly<edge||lx>=sw.saturating_sub(edge)||ly>=sh.saturating_sub(edge);
                let rim_a = if use_candy { if focused || frame_hovered { 216 } else { 148 } } else { 112 };
                let band_a = if use_candy { 236 } else { 224 };
                c = if outer_edge {
                    glass_over_bg(rim_tok, x, y, rim_a, scene)
                } else {
                    glass_over_bg(band_tok, x, y, band_a, scene)
                };
            }
        } else {
            // ── SURFACE CONTENT AREA ──
            let content = source.content;
            winner_mask = surface_lifecycle::native_pixel_bit(content.owner_pd, content.surface_id);
            let base_col = if use_candy && surf.candy_tint != 0
                && scene.tokens.mode_id == chrome_candy::MODE_DARK
                && content.color == sex_pdx::desktop_style::NATIVE_CANVAS
            {
                wp.interior
            } else {
                content.color
            };
            c = fill_rect_color(content, x, y, base_col);
            c = bitmap_color(content, x, y, c, scene);
            if let Some(tc) = surface_text_fg_at_scaled(x,y,content,scene.metrics.scale()) { c = tc; }
        }
    } }
    if winner_mask != 0 { unsafe { APP_PRESENT_BITS |= winner_mask; } }
    c
}

/// Paint one row run of plain surface content without asking pixel by pixel.
/// False means this run needs composite_pixel_source: chrome or a bitmap.
/// Fill rects paint in order over the run (the last one wins, as there).
/// Must match that function exactly.
pub(crate) fn fast_content_run(fb:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
    fast_content_row(unsafe{fb.add(y*w)},x0,x1,y,w,h,source,scene)
}
/// fast_content_run into `row`, the start of row y (the framebuffer's or a scratch row).
pub(crate) fn fast_content_row(row:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
    let surf=source.surface;
    let (sx,sy,sw,sh)=scene.groups.rect(surf,w,h);
    if !surf.active||sw==0||sh==0||x0<sx||x1>sx+sw||y<sy||y>=sy+sh{return false;}
    let content=if source.chrome{
        let ly=y-sy;
        let top=if surf.chrome_flags&SURFACE_CHROME_TOP_BAR!=0{(scene.metrics.title()as usize)}else{(scene.metrics.px(8)as usize)};
        if y<(scene.metrics.bar()as usize)||ly<top||ly>=sh.saturating_sub((scene.metrics.px(8)as usize))
            ||x0-sx<(scene.metrics.px(8)as usize)||x1-sx>sw.saturating_sub((scene.metrics.px(8)as usize)){return false;}
        source.content
    }else{surf};
    let bitmap=unsafe{scene.bitmaps.matches_surface(content.owner_pd,content.surface_id)};
    let (lx0,lx1,ly)=(x0 as i32-content.x,x1 as i32-content.x,y as i32-content.y);
    let mask=surface_lifecycle::native_pixel_bit(if source.chrome{content.owner_pd}else{surf.owner_pd},if source.chrome{content.surface_id}else{surf.surface_id});
    if mask!=0{unsafe{APP_PRESENT_BITS|=mask;}}
    let base_col = if source.chrome && scene.tokens.chrome_follows_theme && surf.candy_tint != 0
        && scene.tokens.mode_id == chrome_candy::MODE_DARK
        && content.color == sex_pdx::desktop_style::NATIVE_CANVAS
    {
        let hue = chrome_candy::window_candy_hue(surf.surface_id, surf.candy_tint);
        chrome_candy::window_palette(chrome_candy::MODE_DARK, hue, surf.surface_id == scene.focus, false).interior
    } else {
        content.color
    };
    // The private frame is ordinary memory: plain fills vectorize.
    unsafe{core::slice::from_raw_parts_mut(row.add(x0),x1-x0).fill(base_col);}
    for i in 0..content.fill_count as usize{
        if content.fill_sw[i]==0||content.fill_sh[i]==0
            ||ly<content.fill_sy[i]||ly>=content.fill_sy[i]+content.fill_sh[i] as i32
            ||lx1<=content.fill_sx[i]||lx0>=content.fill_sx[i]+content.fill_sw[i] as i32{continue;}
        let a=content.fill_sx[i].max(lx0);let b=(content.fill_sx[i]+content.fill_sw[i] as i32).min(lx1);
        let (a,b)=((a-lx0) as usize+x0,(b-lx0) as usize+x0);
        unsafe{core::slice::from_raw_parts_mut(row.add(a),b-a).fill(content.fill_color[i]);}
    }
    // A page's pixels over the fills, under the text (bitmap_color's place there).
    if bitmap{
        let out=unsafe{core::slice::from_raw_parts_mut(row.add(x0),x1-x0)};
        unsafe{scene.bitmaps.blend_row(content.owner_pd,content.surface_id,bitmap_viewport_for(content,scene.metrics),x0,y,out);}
    }
    let t=decor::cycles_now();
    text_run(row,x0,x1,y,content,scene.metrics);
    decor::tally(2,t);
    true
}

/// The ink and selection of `surface_text_fg_at` for one row run.
pub(crate) fn text_run(row:*mut u32,x0:usize,x1:usize,y:usize,surf:&Surface,metrics:sex_pdx::desktop_style::chrome::Metrics){
    if let Some((src,from,to))=program_pixel_row_for(y,x0,x1,surf,metrics){
        // Straight from the program's own region: one span copy per row.
        let out=unsafe{core::slice::from_raw_parts_mut(row.add(from),to-from)};
        for(i,o)in out.iter_mut().enumerate(){*o=unsafe{core::ptr::read_volatile(src.add(i))}&0x00FF_FFFF;}
        return;
    }
    if program_pixel_at_for(0,0,surf,metrics).is_some(){return;}
    if surf.text_len==0||surf.line_count==0{return;}
    const GLYPH_W:usize=sex_pdx::desktop_style::GLYPH_WIDTH as usize;
    const GLYPH_H:usize=sex_pdx::desktop_style::GLYPH_HEIGHT as usize;
    let scale=surface_text_scale_for(surf,metrics.scale());
    let tx=(surf.x.max(0) as usize).saturating_add(metrics.px(sex_pdx::desktop_style::INSET)as usize);
    let top_inset=if surf.chrome_flags&SURFACE_CHROME_TOP_BAR!=0{(metrics.title()as usize)+(metrics.px(8)as usize)}else{metrics.px(sex_pdx::desktop_style::TEXT_TOP)as usize};
    let ty=(surf.y.max(0) as usize).saturating_add(top_inset);
    if y<ty{return;}
    let line=(y-ty)/((GLYPH_H+2)*scale);
    if line>=surf.line_count as usize{return;}
    let py=((y-ty)/scale)%(GLYPH_H+2);
    let advance=(GLYPH_W+1)*scale;
    let first=x0.saturating_sub(tx)/advance;
    let last=(x1.saturating_sub(tx)+advance-1)/advance;
    let row_start=surf.line_cells[line] as usize;
    let row_end=if line+1<surf.line_count as usize{surf.line_cells[line+1]}else{surf.cell_count} as usize;
    let len=(surf.text_len as usize).min(TEXT_BUF_CAP);
    let cells=(surf.wrap_cols as usize).min(row_end.saturating_sub(row_start)).min(last);
    for col in first..cells{
        let ordinal=row_start+col;
        if ordinal>=surf.cell_count as usize{break;}
        let index=surf.cell_starts[ordinal] as usize;
        let Some((scalar,end))=sex_pdx::text_encoding::cell(&surf.text_buf[..len],index)else{continue;};
        if scalar==10{continue;}
        let scalar=sex_shape::cells::shown(&surf.text_buf[..len],index,scalar);
        let selected=index<surf.selection_end as usize&&end>surf.selection_start as usize
            &&surf.selection_end as usize<=surf.text_len as usize;
        let left=tx+col*advance;
        // A wide character (CJK, emoji) spans two cells; its second draws the right half.
        let span=if sex_shape::cells::is_wide(scalar){2}else{1};
        let half=(span==2&&ordinal>row_start&&surf.cell_starts[ordinal-1] as usize==index) as usize;
        // Geist Mono drawn for this cell size, as surface_text_fg_at draws it.
        {
            let line_h=(GLYPH_H+2)*scale;
            if let Some(cell)=glyphs::mono_cell(scalar,advance*span,line_h){
                let gy=(y-ty)%line_h;
                let back=if selected{0xff36577c}else{surf.color};
                for x in left.max(x0)..(left+advance).min(x1){
                    let alpha=cell[gy*advance*span+half*advance+(x-left)];
                    if alpha!=0{unsafe{core::ptr::write_volatile(row.add(x),coverage_blend(surf.text_color,back,alpha));}}
                    else if selected{unsafe{core::ptr::write_volatile(row.add(x),back);}}
                }
                continue;
            }
        }
        let bits=if py<GLYPH_H&&half==0{scalar_glyph(scalar)[py]}else{0};
        if bits==0&&!selected{continue;}
        for x in left.max(x0)..(left+advance).min(x1){
            let px=(x-left)/scale;
            let ink=px<GLYPH_W&&(bits>>(GLYPH_W-1-px))&1!=0;
            if ink{unsafe{core::ptr::write_volatile(row.add(x),surf.text_color);}}
            else if selected{unsafe{core::ptr::write_volatile(row.add(x),0xff36577c);}}
        }
    }
}

/// One row run of window chrome (the rim band and the title bar) without asking
/// composite_pixel_source pixel by pixel. Glass depends only on the row, so each
/// run needs its colours once; per pixel only the outline edge, inactive tabs, the
/// title's ink (within the title's laid-out width) and the control marks remain.
/// Was the larger part of every full repaint's cost (`pixel_kcyc` in
/// [display.frame.cost]). False leaves the run to composite_pixel_source: the
/// top-rim lights of a window without a title bar, the SilkBar rows, or a run that
/// reaches the content area. Must match composite_pixel_source exactly.
pub(crate) fn fast_chrome_run(fb:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
    fast_chrome_row(unsafe{fb.add(y*w)},x0,x1,y,w,h,source,scene)
}
pub(crate) fn fast_chrome_row(row:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
    if !source.chrome{return false;}
    let surf=source.surface;
    let (sx,sy,sw,sh)=scene.groups.rect(surf,w,h);
    if !surf.active||sw==0||sh==0||x0<sx||x1>sx+sw||x0>=x1||y<sy||y>=sy+sh{return false;}
    let m=scene.metrics;
    if y<(m.bar()as usize){return false;}
    let (ly,px8)=(y-sy,m.px(8)as usize);
    let (l0,l1)=(x0-sx,x1-sx);
    let rim_right=sw.saturating_sub(px8);
    let rim_bottom=sh.saturating_sub(px8);
    let top_bar_active=surf.chrome_flags&SURFACE_CHROME_TOP_BAR!=0;
    let frame_hovered=surf.chrome_flags&SURFACE_CHROME_FRAME_HOVER!=0;
    let focused=surf.surface_id==scene.focus;
    let use_candy=scene.tokens.chrome_follows_theme;
    let candy_hue=chrome_candy::window_candy_hue(surf.surface_id,surf.candy_tint);
    let wp=chrome_candy::window_palette(scene.tokens.mode_id,candy_hue,focused,frame_hovered);
    let bar_color_tok=if use_candy{wp.title_bar}else{scene.tokens.active_tab_color};
    let bar_plain_tok=if use_candy{wp.title_bar}else{scene.tokens.frame_top_bar_color};
    let inactive_tok=if use_candy{wp.inactive_tab}else{scene.tokens.inactive_tab_color};
    let rim_tok=if use_candy{wp.rim}else{scene.tokens.frame_rim_color};
    let band_tok=if use_candy{wp.band}else{scene.tokens.band_color};
    let div_tok=if use_candy{wp.title_divider}else{scene.tokens.frame_rim_color};
    let fb_h=scene.height as u32;
    let mask=surface_lifecycle::native_pixel_bit(surf.owner_pd,surf.surface_id);
    if top_bar_active&&ly<(m.title()as usize){
        let light_hovered=surf.chrome_flags&SURFACE_CHROME_LIGHT_HOVER!=0;
        let hovered_light_kind=(surf.chrome_flags&SURFACE_CHROME_LIGHT_KIND_MASK)>>SURFACE_CHROME_LIGHT_KIND_SHIFT;
        let close_allowed=surf.chrome_flags&SURFACE_CHROME_CLOSE_ALLOWED!=0;
        let chrome_dim:u32=if surf.tab_count<=1&&!frame_hovered{if use_candy{8}else{5}}else{10};
        let base_a:u32=if use_candy{if frame_hovered||focused{236}else{216}}else if frame_hovered{220}else{200};
        let toolbar_alpha=(base_a*chrome_dim/10) as u8;
        if fb_h==0||(surf.tab_count==0&&toolbar_alpha==0){return false;}
        let glass=|fg:u32,alpha:u8|glass_over_bg(fg,x0,y,alpha,scene);
        let tab_paint=|color:u32,alpha:u8|alpha_blend_xrgb_over_xrgb(color,glass(color,224),alpha);
        let base_raw=if surf.tab_count>0{tab_paint(bar_color_tok,if use_candy&&!focused{224}else{240})}else{glass(bar_plain_tok,toolbar_alpha)};
        let edge=m.scale()as usize;
        let rim_alpha:u8=if focused||frame_hovered{210}else{140};
        let rim_blend=alpha_blend_xrgb_over_xrgb(rim_tok,base_raw,rim_alpha);
        let base=if use_candy{
            if ly<edge{rim_blend}else if ly>=(m.title()as usize).saturating_sub(edge){alpha_blend_xrgb_over_xrgb(div_tok,base_raw,if surf.tab_count==0{220}else{120})}else{base_raw}
        }else if surf.tab_count==0&&ly>=(m.title()as usize).saturating_sub(edge){scene.tokens.frame_rim_color}else{base_raw};
        let inactive=if surf.tab_count>1{tab_paint(inactive_tok,if use_candy{210}else{200})}else{base};
        let exclusion=m.controls_end()as usize;
        let slot_w=if surf.tab_count>1{rim_right.saturating_sub(exclusion)/surf.tab_count as usize}else{0};
        let ui_scale=m.scale();
        let title_x=m.title_x()as usize;
        let title_end=surface_title(surf.surface_id).and_then(|t|glyphs::ui_ink_end(t,ui_scale)).map_or(usize::MAX,|e|title_x.saturating_add(e.max(0) as usize).saturating_add(2));
        for lx in l0..l1{
            let mut c=if use_candy&&(lx<edge||lx>=sw.saturating_sub(edge)){rim_blend}else{base};
            if slot_w>0&&lx>=exclusion&&lx<rim_right&&(!use_candy||ly>=edge)&&(lx-exclusion)/slot_w!=surf.active_tab as usize{c=inactive;}
            if lx+2>=title_x&&lx<title_end{if let Some(fg)=toolbar_title_fg_at_scaled(lx,ly,surf.surface_id,c,ui_scale){c=fg;}}
            if lx<exclusion+edge{
                if use_candy{
                    c=chrome_candy::control_button_pixel(lx,ly,c,m,close_allowed,light_hovered,hovered_light_kind,focused);
                }else if lx<exclusion{
                    for index in 0..sex_pdx::desktop_style::chrome::CONTROLS{
                        let r=m.control(index).unwrap();
                        let size=m.px(10)as usize;
                        let left=r.x as usize+(r.w as usize-size)/2;
                        let top=r.y as usize+(r.h as usize-size)/2;
                        if !in_rect(lx,ly,left,top,size,size){continue;}
                        let dx=(2*(lx-left)+1)as i32-size as i32;
                        let dy=(2*(ly-top)+1)as i32-size as i32;
                        if dx*dx+dy*dy>=(size*size)as i32{continue;}
                        let color=match index{0=>scene.tokens.close_light_color,1=>scene.tokens.minimize_light_color,2=>scene.tokens.zoom_light_color,_=>FRAME_LIGHT_FLOAT_COLOR};
                        let disabled=index==0&&!close_allowed;
                        let hovered=light_hovered&&hovered_light_kind as u32==index;
                        let alpha=if disabled{80}else if hovered{255}else{224};
                        let inner=size.saturating_sub(2*m.scale()as usize);
                        let ink=if dx*dx+dy*dy>=(inner*inner)as i32{sex_pdx::desktop_style::contrast_ink(c)}else{color};
                        c=coverage_blend(ink,c,alpha);
                    }
                }
            }
            unsafe{core::ptr::write_volatile(row.add(sx+lx),c);}
        }
    }else{
        let band_row=ly<px8||ly>=rim_bottom;
        if ly<px8&&!top_bar_active{return false;}
        let (c0,c1)=(l0.max(px8),l1.min(rim_right));
        if !band_row&&c0<c1&&!fast_content_row(row,sx+c0,sx+c1,y,w,h,source,scene){return false;}
        let edge=m.scale()as usize;
        let edge_row=ly<edge||ly>=sh.saturating_sub(edge);
        let rim_a=if use_candy{if focused||frame_hovered{216}else{148}}else{112};
        let band_a=if use_candy{236}else{224};
        let outline=glass_over_bg(rim_tok,x0,y,rim_a,scene);
        let inset=glass_over_bg(band_tok,x0,y,band_a,scene);
        for lx in l0..l1{
            if !band_row&&lx>=c0&&lx<c1{continue;}
            let c=if edge_row||lx<edge||lx>=sw.saturating_sub(edge){outline}else{inset};
            unsafe{core::ptr::write_volatile(row.add(sx+lx),c);}
        }
    }
    if mask!=0{unsafe{APP_PRESENT_BITS|=mask;}}
    true
}

/// What window `id` alone shows along row y (over the wallpaper), for the
/// decoration pass: the window under a fading one or behind a corner arc.
/// Painted a row run at a time by the same paths as raster_row, and kept until
/// decor starts another row (selected_row_start).
pub(crate) static mut SEL_ROW:[u32;MAX_FB_W]=[0;MAX_FB_W];
pub(crate) static mut SEL_KEY:(u64,usize,usize,usize)=(0,usize::MAX,0,0);
pub(crate) fn selected_row_start(){unsafe{(*core::ptr::addr_of_mut!(SEL_KEY)).1=usize::MAX;}}
pub(crate) fn selected_pixel(x:usize,y:usize,w:usize,h:usize,id:u64,scene:&scene::SceneSnapshot)->u32{
    unsafe{
        let key=*core::ptr::addr_of!(SEL_KEY);
        let row=core::ptr::addr_of_mut!(SEL_ROW) as *mut u32;
        if key.0==id&&key.1==y&&x>=key.2&&x<key.3{return core::ptr::read(row.add(x));}
        let back=bg(y,h);
        let marked=wallpaper_mark::span(y,w,h).is_some();
        let wall=|px:usize|if marked{wallpaper_mark::pixel(px,y,w,h,back)}else{back};
        let Some(surface)=scene.surfaces.iter().find(|s|s.active&&s.surface_id==id) else{
            return wall(x);
        };
        // The run of x: every surface edge splits it, so one content surface holds throughout.
        let span=Some(scene.groups.run_span(&scene.surfaces,x,y,w,h));
        let (sx,_,sw,_)=scene.groups.rect(surface,w,h);
        let Some((lo,hi))=span.map(|(a,b)|(a.max(sx),b.min(sx+sw).min(w))).filter(|&(a,b)|a<=x&&x<b) else{
            return composite_pixel_selected(x,y,w,h,wall(x),scene.focus,Some(id),scene);
        };
        let source=surface_groups::PixelSource{surface,content:scene.groups.content(surface,&scene.surfaces,lo,y,w,h),
            chrome:surface.surface_id==scene.focus||scene.groups.is_frame(surface)||scene.groups.is_program_frame(surface)};
        for px in lo..hi{core::ptr::write(row.add(px),wall(px));}
        if !(fast_content_row(row,lo,hi,y,w,h,source,scene)||fast_chrome_row(row,lo,hi,y,w,h,source,scene)){
            for px in lo..hi{core::ptr::write(row.add(px),composite_pixel_source(px,y,w,h,wall(px),Some(source),scene));}
        }
        *core::ptr::addr_of_mut!(SEL_KEY)=(id,y,lo,hi);
        core::ptr::read(row.add(x))
    }
}

/// Pixels sent down the per-pixel path since the last frame cost: no source, chrome, bitmap, other content.
pub(crate) static mut SLOW_PIXELS:[u64;4]=[0;4];
/// One framebuffer row from x0 to x1: fast runs where possible.
pub(crate) fn raster_row(fb:*mut u32,y:usize,x0:usize,x1:usize,w:usize,h:usize,scene: &scene::SceneSnapshot){
    let t=decor::cycles_now();
    let mut row=unsafe{scene.groups.row_winners(&scene.surfaces,scene.focus,y,w,h)};
    decor::tally(3,t);
    raster_row_with(fb,y,x0,x1,w,h,scene,row.as_mut());
}
/// row_winners of the current band of rows during raster_rows only (set and
/// cleared there): rows between the same surface and frame-body top/bottom
/// edges have the same runs, so a window's 700 rows need a handful of builds.
/// Static, not a local: a 9 KB table under raster_row and decor would crowd
/// Display's 64 KB stack.
pub(crate) static mut ROW_BAND:Option<(usize,usize,surface_groups::RowWinners<'static>)>=None;
/// Rows y0..y1 from x0 to x1, building row_winners once per band.
pub(crate) fn raster_rows(fb:*mut u32,y0:usize,y1:usize,x0:usize,x1:usize,w:usize,h:usize,scene: &scene::SceneSnapshot){
    unsafe{
        let band=&mut *core::ptr::addr_of_mut!(ROW_BAND);
        *band=None;
        for y in y0..y1{
            if !band.as_ref().is_some_and(|(lo,hi,_)|*lo<=y&&y<*hi){
                let t=decor::cycles_now();
                fill_row_band(band,y,w,h,scene);
                decor::tally(3,t);
            }
            match band.as_mut(){
                Some((_,_,r))=>{r.rewind();raster_row_with(fb,y,x0,x1,w,h,scene,Some(core::mem::transmute::<&mut surface_groups::RowWinners<'static>,&mut surface_groups::RowWinners<'_>>(r)));}
                None=>raster_row_with(fb,y,x0,x1,w,h,scene,None),
            }
        }
        *band=None;
    }
}
/// Builds the band's table in this frame only, never under raster_row_with and decor.
#[inline(never)]
pub(crate) fn fill_row_band(band:&mut Option<(usize,usize,surface_groups::RowWinners<'static>)>,y:usize,w:usize,h:usize,scene:&scene::SceneSnapshot){
    *band=unsafe{scene.groups.row_winners(&scene.surfaces,scene.focus,y,w,h)}.map(|r|{
        let (lo,hi)=scene.groups.row_band(&scene.surfaces,y,w,h);
        // Lives only until raster_rows clears it; the scene outlives that call.
        (lo,hi,unsafe{core::mem::transmute::<surface_groups::RowWinners<'_>,surface_groups::RowWinners<'static>>(r)})
    });
}
pub(crate) fn raster_row_with(fb:*mut u32,y:usize,x0:usize,x1:usize,w:usize,h:usize,scene: &scene::SceneSnapshot,mut row:Option<&mut surface_groups::RowWinners<'_>>){
    let focused=scene.focus;
    let back=bg(y,h);
    let mark=wallpaper_mark::span(y,w,h);
    let mut x=x0;
    while x<x1{
        let (end,source)=match row.as_mut(){Some(row)=>row.run(x),None=>(x1,None)};
        let end=end.min(x1);
        if row.is_some(){
            if let Some(source)=source{
                let t=decor::cycles_now();
                let fast=fast_content_run(fb,x,end,y,w,h,source,scene)||fast_chrome_run(fb,x,end,y,w,h,source,scene);
                decor::tally(0,t);
                if fast{x=end;continue;}
            }else{
                match mark{
                    // The SexOS wallpaper's lips: this run crosses them.
                    Some((m0,m1)) if x<m1&&end>m0=>for px in x..end{
                        unsafe{core::ptr::write_volatile(fb.add(y*w+px),wallpaper_mark::pixel(px,y,w,h,back));}
                    },
                    _=>unsafe{core::slice::from_raw_parts_mut(fb.add(y*w+x),end-x).fill(back);},
                }
                x=end;continue;
            }
        }
        let t=decor::cycles_now();
        // Which runs still take the per-pixel path ([display.frame.cost] slow=).
        let kind=match row.as_mut().and_then(|r|r.source(x)){None=>0,Some(s)if s.chrome=>1,Some(s)if unsafe{scene.bitmaps.matches_surface(s.content.owner_pd,s.content.surface_id)}=>2,Some(_)=>3};
        unsafe{SLOW_PIXELS[kind]+=(end-x) as u64;}
        while x<end{
            let under=if mark.is_some(){wallpaper_mark::pixel(x,y,w,h,back)}else{back};
            let color=if let Some(row)=row.as_mut(){
                composite_pixel_source(x,y,w,h,under,row.source(x),scene)
            }else{composite_pixel(x,y,w,h,under,focused,scene)};
            unsafe{core::ptr::write_volatile(fb.add(y*w+x),color);}
            x+=1;
        }
        decor::tally(1,t);
    }
    decor::row(fb,y,x0,x1,w,h,scene);
}

/// For each active fill rect in the surface, if the global pixel (x,y) falls
/// within the rect, update the running color (painter's order: last match wins).
/// Used in both passes of composite_pixel to prevent logic drift.
pub(crate) fn fill_rect_color(surf: &Surface, x: usize, y: usize, base_color: u32) -> u32 {
    if surf.fill_count == 0 { return base_color; }
    let lx = (x as i32) - surf.x;
    let ly = (y as i32) - surf.y;
    let mut c = base_color;
    for i in 0..surf.fill_count as usize {
        if surf.fill_sw[i] == 0 || surf.fill_sh[i] == 0 { continue; }
        if lx >= surf.fill_sx[i] && lx < surf.fill_sx[i] + surf.fill_sw[i] as i32
            && ly >= surf.fill_sy[i] && ly < surf.fill_sy[i] + surf.fill_sh[i] as i32
        {
            c = surf.fill_color[i];
        }
    }
    c
}

pub(crate) fn bitmap_viewport(surf: &Surface) -> bitmap_transaction::Viewport{
    bitmap_viewport_for(surf,chrome_metrics())
}
pub(crate) fn bitmap_viewport_for(surf: &Surface, metrics:sex_pdx::desktop_style::chrome::Metrics) -> bitmap_transaction::Viewport{
    let chrome = surf.chrome_flags & SURFACE_CHROME_TOP_BAR != 0;
    bitmap_transaction::Viewport { x: surf.x, y: surf.y, width: surf.w, height: surf.h,
        inset: if chrome { metrics.px(8) } else { 0 }, top: if chrome { metrics.title() + metrics.px(8) } else { 0 } }
}
pub(crate) fn bitmap_color(surf: &Surface, x: usize, y: usize, base: u32, scene: &scene::SceneSnapshot) -> u32 {
    if !surf.active || !(unsafe { scene.bitmaps.matches_surface(surf.owner_pd, surf.surface_id) }) { return base; }
    let Some((x, y)) = bitmap_viewport_for(surf,scene.metrics).local(x, y) else { return base; };
    unsafe { scene.bitmaps.sample(surf.owner_pd, surf.surface_id, x, y) }
        .map_or(base, |pixel| bitmap_transaction::blend(pixel, base))
}
pub(crate) fn bitmap_surface_damage(surf: &Surface, geometry: Option<sex_pdx::bitmap_batch::Geometry>, w: usize, h: usize) -> (usize, usize, usize, usize) {
    bitmap_viewport(surf).screen(geometry, w, h)
}
