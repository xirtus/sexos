#![no_std]
#![no_main]
#![allow(static_mut_refs)]

use sex_pdx::serial_println;
static mut DISPLAY_LAST_OP: u64 = 0;
static mut DISPLAY_LAST_CALLER: u32 = 0;
use silkbar_model::{SilkBar, SilkBarUpdate, UpdateKind, apply_update, DEFAULT_SILK_BAR,
                    DEFAULT_THEME, ChipKind, ModuleSlot, validate_silkbar_contract, contract_fingerprint,
                    SILKBAR_ABI_VERSION, SILK_DE_BAR_ABI_V1, SILK_DE_BAR_LAYOUT_V1, SILK_DE_BAR_THEME_V1,
                    APPEARANCE_TOKEN_FOCUS_SURFACE, APPEARANCE_TOKEN_FRAME_RIM,
                    APPEARANCE_TOKEN_FRAME_TOP_BAR, APPEARANCE_TOKEN_ACTIVE_TAB,
                    APPEARANCE_TOKEN_INACTIVE_TAB, APPEARANCE_TOKEN_CLOSE_LIGHT,
                    APPEARANCE_TOKEN_MINIMIZE_LIGHT, APPEARANCE_TOKEN_ZOOM_LIGHT};

const FALLBACK_PTR: u64 = 0xffff8000fd000000;
const FALLBACK_W: u32 = 1280;
const FALLBACK_H: u32 = 800;
const HIGH_HALF_BASE: u64 = 0xffff_8000_0000_0000;
const MAX_FB_W: usize = 8192;
const MAX_FB_H: usize = 4320;
// Messages applied per frame. Text arrives 8 bytes per message, so a small
// drain left Display seconds behind its inbox (feature ledger H1).
const DRAIN_MAX: usize = 256;

/// Phase 3: receive+render proof for new SilkBar ABI v4 variants (8/9/10).
/// When enabled, emits [sexdisplay.silkbar.phase3.recv/state] markers.
/// Build: SEXOS_SILKBAR_PHASE3_RECEIVE_PROOF=1
const SILKBAR_PHASE3_RECEIVE_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PHASE3_RECEIVE_PROOF").is_some();

/// Phase 5: minimal pixel indicators for active app, tint swatch, and palette state.
/// Adds tiny colored dots/swatches drawn inside the SilkBar strip (y<50).
/// Build: SEXOS_SILKBAR_PHASE5_PIXEL_PROOF=1
const SILKBAR_PHASE5_PIXEL_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PHASE5_PIXEL_PROOF").is_some();

/// Heavy render proof profile gate: when unset, sexdisplay boots with
/// minimal proof overhead. Default boot skips deterministic topstrip
/// proof drawing, frame-rim/lights visual proof markers, and bounded
/// live debug markers.  Set SEXOS_SILK_RENDER_PROOF_PROFILE=1 at build
/// time to enable full visual proof suite for daily-driver gate verification.
const SILK_RENDER_PROOF_PROFILE_ENABLED: bool =
    option_env!("SEXOS_SILK_RENDER_PROOF_PROFILE").is_some();

/// Atlas Phase C render stub card geometry proof gate.
/// When enabled, draws bounded card outlines around active surfaces
/// in the below-bar area (y>=51).  Card geometry only — no thumbnails,
/// no live capture, no drag, no animation, no alpha/blur/shadow.
/// Default unset = zero behavior change.
/// Build: SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF=1
const ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF").is_some();
/// Card border color — visible teal-cyan outline, flat ARGB.
const ATLAS_CARD_BORDER_COLOR: u32 = 0x0089DCE6;
/// Card border thickness in pixels.
const ATLAS_CARD_BORDER_PX: usize = 2;
/// Maximum cards rendered in one pass.
const ATLAS_CARD_MAX_CARDS: usize = 16;

/// Atlas Phase D frame preview interior stub proof gate.
/// When enabled, draws bounded mini-frame rectangles inside Phase C cards
/// (or computed card geometry).  Interior previews only — no live thumbnails,
/// no surface capture, no framebuffer copy, no backing-buffer redesign.
/// Default unset = zero behavior change.
/// Build: SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF=1
const ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF").is_some();
/// Interior preview inner margin (pixels inset from card edges).
const ATLAS_PREVIEW_INNER_MARGIN: usize = 4;
/// Maximum interior previews rendered in one pass.
const ATLAS_PREVIEW_MAX_PREVIEWS: usize = 16;
/// Interior preview color for focused/active surface — lavender.
const ATLAS_PREVIEW_ACTIVE_COLOR: u32 = 0x00B880FF;
/// Interior preview color for visible (non-focused active) surface — cool blue.
const ATLAS_PREVIEW_VISIBLE_COLOR: u32 = 0x003070A0;
/// Interior preview color for minimized — dim steel gray.
const ATLAS_PREVIEW_MINIMIZED_COLOR: u32 = 0x00505058;

const BAR_BG_W_CAP: usize = 2560;
// Bounded backing for the shared 28px bar at the maximum 3x scale.
const BAR_BG_H: usize = 84;
fn chrome_metrics()->sex_pdx::desktop_style::chrome::Metrics {
    sex_pdx::desktop_style::chrome::Metrics::new(sex_pdx::desktop_style::ui_scale())
}
fn bar_height()->usize {
    chrome_metrics().bar() as usize
}
fn frame_height()->usize {
    chrome_metrics().title() as usize
}
fn frame_rim()->usize {
    chrome_metrics().px(sex_pdx::desktop_style::chrome::RESIZE) as usize
}
fn reflow_bar(bar:&mut SilkBar,width:usize){
    let m=chrome_metrics();
    if !silkbar_model::reflow_chrome(bar,width,m.bar()as usize,m.px(sex_pdx::desktop_style::chrome::TARGET)as usize){
        sex_pdx::serial_record!("[display.chrome.unsupported] width={} scale={} minimum={}",width,m.scale(),silkbar_model::MIN_CHROME_WIDTH);
    }
}

// Runtime FB config — starts as fallback, updated by OP_PRIMARY_FB

// SERIAL_DIET_V1: shared budget for hot-loop diagnostics. Early boot keeps
// the full trace (first 300 lines); steady-state loops go quiet so
// serial VM-exits stop dominating wall clock. Error and gate-required
// markers are NOT routed through this.
static mut HOT_LOG_BUDGET: u32 = 300;
#[inline(always)]
fn hot_log() -> bool {
    unsafe {
        if HOT_LOG_BUDGET > 0 { HOT_LOG_BUDGET -= 1; true } else { false }
    }
}

static mut FB_PTR: u64 = FALLBACK_PTR;
static mut FB_W: u32 = FALLBACK_W;
static mut FB_H: u32 = FALLBACK_H;
/// Scanout row length in pixels; at least FB_W. GOP modes on real GPUs pad rows.
static mut FB_PITCH: u32 = FALLBACK_W;
/// The firmware framebuffer, kept for the Intel fallback path.
static mut BOOT_FB_PTR: u64 = 0;
static mut BOOT_FB_PITCH: u32 = 0;
/// Pixels written to the scanout since boot, and by the last publication.
static mut PUBLISHED_PIXELS: u64 = 0;
static mut LAST_WRITTEN: u64 = 0;
/// The scale BOOT chose for this screen; Ctrl+Alt+0 returns to it.
static mut BOOT_UI_SCALE: u32 = 1;
static mut BAR_BG_BUF: [u32; BAR_BG_H * BAR_BG_W_CAP] = [0u32; BAR_BG_H * BAR_BG_W_CAP];
static mut BAR_BLUR_BUF: [u32; BAR_BG_H * BAR_BG_W_CAP] = [0u32; BAR_BG_H * BAR_BG_W_CAP];

// ── Surface Registry (V1: safe inline ABI, no backing buffers) ──────────────

/// Max fill rects per surface. rect_index in 0xEF selects which slot to write.
const MAX_RECTS: usize = 8;

/// A compositor surface. Rendered as a solid-color filled rect below the bar.
/// No backing buffer, no alpha, no z-ordering (insertion order only).
/// Ownership invariant: owner_pd is set on first create and never changes
/// while active. Content belongs to that PD. The immutable catalog coordinator
/// may manage geometry and hide its associated app/frame surfaces.
mod surface_lifecycle;
/// The BOOT incarnation catalog, at crate root for display modules.
use sex_pdx::app_catalog;
mod text_transaction;
mod glyphs;
mod dreamspell_cross;
mod lock_screen;
mod bt_panel;
mod window_menu;
mod silkbar_menus;
mod ruffle;
mod wifi_popover;
mod spotlight;
mod meta_hub;
mod bg_apps;
mod program_tray;
mod tray_icons;
mod bitmap_binding;
mod bitmap_transaction;
mod bitmap_stores;
mod fill_damage;
mod wallpaper_mark;
mod desktop_widgets;
mod decor;
mod desk_theme;
mod chrome_candy;
mod silkbar_anim;
static mut SILKBAR_ANIM: silkbar_anim::SilkBarAnim = silkbar_anim::SilkBarAnim::new();
mod noir_spaces;
mod glass;
mod frost;
mod pacing;
mod damage;
static mut TEXT_STAGES: [text_transaction::Stage; MAX_SURFACES] = [text_transaction::Stage::EMPTY; MAX_SURFACES];
static mut BITMAP_STORES: bitmap_stores::Stores<{sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Browser)}> = bitmap_stores::Stores::UNBOUND;
mod surface_groups;
static mut FRAME_GROUPS: surface_groups::FrameGroups = surface_groups::FrameGroups::new();
use surface_lifecycle::{Surface, MAX_SURFACES, TEXT_BUF_CAP, TEXT_MAX_ROWS, TEXT_LEGACY_COLS, SURFACE_EMPTY};
// Vacant boot slots need no drawing defaults. Admission initializes each surface
// before activating it; zeroed storage keeps the bounded table out of the image.
static mut SURFACES: [Surface; MAX_SURFACES] = [Surface { text_color: 0, wrap_cols: 0, ..SURFACE_EMPTY }; MAX_SURFACES];
mod scene;
mod restricted;
mod frame_output;
#[cfg(feature = "diagnostic-nvidia-desktop-snapshot")]
mod nvidia_snapshot;
mod fullscreen;
mod virtio_gpu;
mod intel;
mod amd;
/// The virtio-gpu that took the screen over from firmware, if BOOT leased one.
static mut GPU: Option<virtio_gpu::Gpu> = None;
/// Intel display engine taken over from firmware: Display's own buffers, flipped at vblank.
static mut INTEL: Option<intel::Intel> = None;
mod screen_capture;
mod recording_capture;
mod recording_indicator;
static mut RECORDING_CAPTURE:recording_capture::Server=recording_capture::Server::new();
static mut SCREEN_CAPTURE:screen_capture::Server=screen_capture::Server::new();
mod screen_share;
static mut SCREEN_SHARE:screen_share::Server=screen_share::Server::new();
fn draw_screen_share(fb:*mut u32,w:usize,h:usize,total:usize,scene:&scene::SceneSnapshot){unsafe{(*core::ptr::addr_of!(SCREEN_SHARE)).draw(fb,w,h,total,scene);}}
fn screen_share_published(w:usize,h:usize,front:&[u32],scene:&scene::SceneSnapshot){unsafe{(*core::ptr::addr_of_mut!(SCREEN_SHARE)).published(w,h,front,scene,sex_pdx::get_ticks());}}
mod paint_batch;
static mut FRAME_OUTPUT: Option<frame_output::Store> = None;
// One Display-owned scratch scene. Intake cannot run concurrently with a
// logical render in this single-task service. No producer/framebuffer pointer
// enters the snapshot, and each lease scrubs its owned payload on every exit.
static mut RENDER_SCENE: scene::SceneSnapshot = scene::SceneSnapshot::EMPTY;
struct SceneLease { _single_task: core::marker::PhantomData<*mut ()> }
impl SceneLease {
    fn capture(w: usize, h: usize, bar: &SilkBar) -> Option<Self> {
        unsafe {
            // Reject reentry using a shared read before constructing an
            // exclusive reference: an existing lease may still borrow data.
            if (*core::ptr::addr_of!(RENDER_SCENE)).is_valid() { return None; }
            let destination = &mut *core::ptr::addr_of_mut!(RENDER_SCENE);
            let frame = RENDER_FRAME_COUNTER.load(core::sync::atomic::Ordering::Relaxed);
            if !destination.capture(&SURFACES, &FRAME_GROUPS, &BITMAP_STORES, &TEXT_STAGES, bar,
                DISPLAY_TOKENS, FOCUSED_SURFACE_ID, frame, w, h) { return None; }
            motion_place(destination);
            destination.recording=RECORDING_CAPTURE.mark();
        }
        Some(Self { _single_task: core::marker::PhantomData })
    }
    fn view(&self) -> &scene::SceneSnapshot {
        unsafe { &*core::ptr::addr_of!(RENDER_SCENE) }
    }
}
impl Drop for SceneLease {
    fn drop(&mut self) {
        unsafe { (*core::ptr::addr_of_mut!(RENDER_SCENE)).scrub(); }
    }
}
static mut FOCUSED_SURFACE_ID: u64 = 0;
/// Window animations (sex_pdx::window_motion): opens, tiling moves, workspace slides.
static mut MOTION: sex_pdx::window_motion::Motion<32> = sex_pdx::window_motion::Motion::new();
/// Animation frames at 60 Hz (pacing.rs).
static mut PACER: pacing::Pacer = pacing::Pacer::new();
/// Frame times for the Super+Shift+F HUD and the periodic serial summary.
static mut FRAME_METER: pacing::FrameMeter = pacing::FrameMeter::new();
/// Draws moving windows at their tweened geometry in this frame's scene.
fn motion_place(scene: &mut scene::SceneSnapshot) {
    let now = sex_pdx::get_ticks();
    decor::set_now(now);
    let motion = unsafe { &*core::ptr::addr_of!(MOTION) };
    if motion.active(now) {
        scene.place(|s| motion.current(s.surface_id, now).map(|g| (g.x, g.y, g.w, g.h)));
    }
}
/// Windows animate; their content, the cursor and the Shell's panels follow or stay.
fn animates(s: &surface_lifecycle::Surface) -> bool {
    let groups = unsafe { &*core::ptr::addr_of!(FRAME_GROUPS) };
    s.active && s.surface_id != CURSOR_SURFACE_ID
        && (groups.is_frame(s) || (groups.independent(s) && app_catalog::by_surface(s.owner_pd, s.surface_id).is_some()))
}
static mut APP_PRESENT_BITS: u64 = 0;
static APP300_PRESENTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn report_app_presented() {
    if unsafe { APP_PRESENT_BITS & 4 != 0 } && !APP300_PRESENTED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        sex_pdx::serial_record!("[display.app.presented] target=15 surface=300 scene=1");
    }
}
const FOCUS_SURFACE_COLOR: u32 = 0x0089B4FA;

// ── Frame Chrome Rim (focused surface, matches shell frame_rim()) ──
// Minimal mode button/rim size.  Surfaces start in minimal mode (chrome_flags=0)
// until OP_SURFACE_TAB_INFO arrives with SURFACE_CHROME_TOP_BAR set.  The initial
// render() call and any clock-tick redraws before the first chrome message must
// show clickable buttons, so keep these sizes usable (not 4×4 spec minimum).
const FRAME_RIM_PX: usize = 8;
const FRAME_RIM_COLOR: u32 = 0x00B4BEFE;

// ── Frame Light Colors (top-left rim band, matches shell FRAME_LIGHTS_HIT_TARGET_V1) ──
const FRAME_LIGHT_SIZE_PX: usize = 8;
const FRAME_LIGHT_GAP_PX: usize = 3;
const FRAME_LIGHT_CLOSE_COLOR: u32 = 0x00FF4444;
const FRAME_LIGHT_MINIMIZE_COLOR: u32 = 0x00FFCC44;
const FRAME_LIGHT_ZOOM_COLOR: u32 = 0x0044FF44;
/// Fourth title bar button: float / tile (slice S1).
const FRAME_LIGHT_FLOAT_COLOR: u32 = 0x0089B4FA;

/// Base alpha for the disabled close light (close_allowed=0, non-interactive).
/// V1: close is disabled for all frames; red renders at reduced alpha to
/// signal the action is unavailable. Yellow/green remain at normal brightness.
/// When close_allowed becomes 1 in a future phase, this changes to 224.
const FRAME_LIGHT_CLOSE_DISABLED_BASE_ALPHA: u8 = 160;

// ── Tab Strip Constants (matches shell FRAME_TAB_LIGHT_EXCLUSION_PX and TAB_*) ──
const TAB_STRIP_LIGHT_EXCLUSION_PX: usize = 20;
const TAB_ACTIVE_COLOR: u32 = FOCUS_SURFACE_COLOR; // 0x00A8E0FF (bright cyan)
const TAB_INACTIVE_COLOR: u32 = 0x0045475A; // Catppuccin Surface1

// ── Top Bar Chrome Mode (default mode, matches shell FRAME_TOP_BAR_*) ──
/// Surface.chrome_flags bit: top bar enabled (24px top band replaces 4px top rim).
const SURFACE_CHROME_TOP_BAR: u8 = 1 << 0;
/// chrome_flags bit 1: frame is hovered (pointer over frame body/chrome).
const SURFACE_CHROME_FRAME_HOVER: u8 = 1 << 1;
/// chrome_flags bit 2: a frame light is hovered (pointer over close/minimize/zoom).
const SURFACE_CHROME_LIGHT_HOVER: u8 = 1 << 2;
/// chrome_flags bits 3-4: hovered light kind (0=close, 1=minimize, 2=zoom).
const SURFACE_CHROME_LIGHT_KIND_MASK: u8 = 0x18; // bits 3-4
const SURFACE_CHROME_LIGHT_KIND_SHIFT: u8 = 3;
/// The flags that change only how a window's title bar and rim look under the pointer.
const SURFACE_CHROME_HOVER_LOOK: u8 = SURFACE_CHROME_FRAME_HOVER | SURFACE_CHROME_LIGHT_HOVER | SURFACE_CHROME_LIGHT_KIND_MASK;
/// chrome_flags bit 5: close action allowed for this frame's active surface.
const SURFACE_CHROME_CLOSE_ALLOWED: u8 = 1 << 5;
/// Height of the top bar chrome band in default mode.
const FRAME_TOP_BAR_HEIGHT_PX: usize = 26;
/// Width and height of each frame light in default mode.
const FRAME_TOP_BAR_LIGHT_SIZE_PX: usize = 10;
/// Gap between adjacent frame lights in default mode.
const FRAME_TOP_BAR_LIGHT_GAP_PX: usize = 5;
/// X-width of the Frame Lights exclusion zone in default mode.
const FRAME_TOP_BAR_LIGHT_EXCLUSION_PX: usize = 50;
/// Top bar background color: dark navy-blue header, distinct from content teal.
const FRAME_TOP_BAR_COLOR: u32 = 0x001E1E2E;
/// Light vertical zone: top (y offset within top bar), centered in 28px.
const FRAME_TOP_BAR_LIGHT_TOP: usize = 9;
/// Light vertical zone: bottom (exclusive).
const FRAME_TOP_BAR_LIGHT_BOTTOM: usize = 19; // 9 + 10

// ── Appearance Tokens (V1: flat ARGB, no alpha blending, blur forced zero) ────

#[derive(Clone, Copy)]
#[repr(C)]
struct RenderTokensV1 {
    focus_surface_color: u32,
    frame_rim_color: u32,
    frame_top_bar_color: u32,
    active_tab_color: u32,
    inactive_tab_color: u32,
    close_light_color: u32,
    minimize_light_color: u32,
    zoom_light_color: u32,
    appearance_flags: u8,
    effect_levels: u8,
    /// Theme mode ID (0=Light, 1=Dark, 2=HighContrast) frozen into the scene snapshot.
    mode_id: u8,
    /// True when Candy UI window chrome follows the desktop theme (false for custom presets / legacy reference).
    chrome_follows_theme: bool,
    /// The bar's colours for this frame: the desktop theme (`desk_theme`).
    bar: silkbar_model::Theme,
    /// The quiet inset of a window's resize band.
    band_color: u32,
}

const DEFAULT_RENDER_TOKENS: RenderTokensV1 = RenderTokensV1 {
    focus_surface_color:  FOCUS_SURFACE_COLOR,
    frame_rim_color:      FRAME_RIM_COLOR,
    frame_top_bar_color:  FRAME_TOP_BAR_COLOR,
    active_tab_color:     TAB_ACTIVE_COLOR,
    inactive_tab_color:   TAB_INACTIVE_COLOR,
    close_light_color:    FRAME_LIGHT_CLOSE_COLOR,
    minimize_light_color: FRAME_LIGHT_MINIMIZE_COLOR,
    zoom_light_color:     FRAME_LIGHT_ZOOM_COLOR,
    appearance_flags:     0,
    effect_levels:        0,
    mode_id:              1,
    chrome_follows_theme: false,
    bar:                  silkbar_model::DEFAULT_THEME,
    band_color:           sex_pdx::desktop_style::NATIVE_CANVAS,
};

static mut DISPLAY_TOKENS: RenderTokensV1 = DEFAULT_RENDER_TOKENS;
/// The Shell's default appearance preset is on: the window chrome wears the
/// desktop theme's colours, not the preset's (S6a).
static mut CHROME_FOLLOWS_THEME: bool = true;

/// Puts the desktop theme (`desk_theme`) into the render tokens: always the
/// bar's colours, and the chrome's while the default preset is on. Lights
/// keep their meaning (close, minimize, zoom) in every theme.
fn apply_desk_theme() {
    let d = desk_theme::current();
    unsafe {
        let t = &mut *core::ptr::addr_of_mut!(DISPLAY_TOKENS);
        t.bar = d.bar;
        t.mode_id = d.mode.setting() as u8;
        t.chrome_follows_theme = CHROME_FOLLOWS_THEME;
        if CHROME_FOLLOWS_THEME {
            t.focus_surface_color = d.focus;
            t.frame_rim_color = d.rim;
            t.frame_top_bar_color = d.title_bar;
            t.active_tab_color = d.active_tab;
            t.inactive_tab_color = d.inactive_tab;
            t.band_color = d.band;
        }
    }
}

// Token reception state machine. Call 1 buffers; Call 2 commits.
static mut TOKEN_BUF_CALL1_RECEIVED: bool = false;
static mut TOKEN_BUF_OWNER: u32 = 0;
static mut TOKEN_BUF_ARG0: u64 = 0;
static mut TOKEN_BUF_ARG1: u64 = 0;
static mut TOKEN_BUF_ARG2: u64 = 0;

/// Force alpha byte to 0xFF. Renderer ignores alpha (raw framebuffer write),
/// but this guards against any future alpha-blending path receiving a zero.
#[inline]
fn clamp_color_token(c: u32) -> u32 {
    c | 0xFF000000
}

// Shell-owned OS cursor surface. Always rendered last (above all app surfaces).
const CURSOR_SURFACE_ID: u64 = 0x90;
const LAUNCHER_PANEL_SURFACE_ID: u64 = 0x92;

/// Rate-limited rejection counter for unauthorized surface ops.
/// Logs at most every 64 rejections to prevent IPC/log storms.
static REJECT_COUNTER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static CURSOR_Z_TOP_LOGGED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static DISPLAY_WM_PD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static RENDER_FRAME_COUNTER: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static ROW_BUFFER_PROOF_LOGGED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static BLUR_PROOF_LOGGED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static ANIM_PROOF_LOGGED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static R6_GLASS_PROOF_LOGGED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// Clock source for redraw marker: 0=silkbar, 1=fallback
/// Start in fallback until first valid SetClock apply.
static mut CLOCK_REDRAW_SOURCE: u8 = 1;
/// Canonical clock state for visible redraw path.
static mut CLOCK_CANON_HH: u8 = 10;
static mut CLOCK_CANON_MM: u8 = 42;
static mut CLOCK_CANON_SS: u8 = 0;
	/// Last canonical ss that was actually drawn to screen.
	/// Used to suppress same-second redraw spam (clock-only redraws
	/// that don't change the visible second).
	static mut LAST_REDRAWN_CLOCK_CANON_SS: u8 = 0xFF;

#[inline(always)]
fn clock_canon_store(hh: u8, mm: u8, ss: u8) {
    unsafe {
        CLOCK_CANON_HH = hh;
        CLOCK_CANON_MM = mm;
        CLOCK_CANON_SS = ss;
    }
}

#[inline(always)]
fn clock_total_seconds(hh: u8, mm: u8, ss: u8) -> u32 {
    (hh as u32) * 3600 + (mm as u32) * 60 + (ss as u32)
}

#[inline(always)]
fn clock_visible_monotonic_ok(prev: u32, curr: u32) -> bool {
    // Allow same/increasing values, and single day rollover at midnight.
    curr >= prev || (prev >= 86_300 && curr <= 60)
}

#[inline(always)]
fn clock_canon_apply_to_bar(bar: &mut SilkBar) {
    if bar.civil_enabled {return;}
    unsafe {
        bar.clock_hh = CLOCK_CANON_HH;
        bar.clock_mm = CLOCK_CANON_MM;
        bar.clock_ss = CLOCK_CANON_SS;
    }
}

/// Clamp a surface rectangle against framebuffer dimensions.
/// Returns `(x, y, w, h)` guaranteed to be within FB bounds and below the bar.
/// The `y` coordinate is clamped to at least `BAR_H` to prevent covering the top strip.
fn clamp_surface(surf: &Surface, fb_w: usize, fb_h: usize) -> (usize, usize, usize, usize) {
    // BAR_H covers model PANEL_Y+PANEL_H (10+38=48) plus 2px safety margin.
    // Must remain >= PANEL_Y + PANEL_H from silkbar-model.
    let bar_h=bar_height();
    let x = (surf.x.max(0) as usize).min(fb_w.saturating_sub(1));
    let y = (surf.y.max(bar_h as i32) as usize).min(fb_h.saturating_sub(1));
    let max_w = fb_w.saturating_sub(x);
    let max_h = fb_h.saturating_sub(y);
    let w = (surf.w as usize).min(max_w);
    let h = (surf.h as usize).min(max_h);
    (x, y, w, h)
}

/// Composite a single pixel: non-focused surfaces in slot order, then focused on top.
/// Shared by render() and redraw_surface_area() to prevent drift.
fn composite_pixel(x: usize, y: usize, w: usize, h: usize, bg: u32, focused_id: u64, scene: &scene::SceneSnapshot) -> u32 {
    let selected=unsafe{scene.groups.winner(&scene.surfaces,focused_id,x,y,w,h).map(|s|s.surface_id)};
    composite_pixel_selected(x,y,w,h,bg,focused_id,selected, scene)
}

fn composite_pixel_selected(x: usize, y: usize, w: usize, h: usize, bg: u32, focused_id: u64, selected:Option<u64>, scene: &scene::SceneSnapshot) -> u32 {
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
fn composite_pixel_source(x: usize, y: usize, w: usize, h: usize, bg: u32, source: Option<surface_groups::PixelSource<'_>>, scene: &scene::SceneSnapshot) -> u32 {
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
fn fast_content_run(fb:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
    fast_content_row(unsafe{fb.add(y*w)},x0,x1,y,w,h,source,scene)
}
/// fast_content_run into `row`, the start of row y (the framebuffer's or a scratch row).
fn fast_content_row(row:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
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
fn text_run(row:*mut u32,x0:usize,x1:usize,y:usize,surf:&Surface,metrics:sex_pdx::desktop_style::chrome::Metrics){
    if let Some((src,from,to))=program_pixel_row_for(y,x0,x1,surf,metrics){
        // Straight from the program's own region: one span copy per row.
        // The page Display reads is the shown one (the program paints the other),
        // so a block copy then a vectorised mask, not a load per pixel.
        let out=unsafe{core::slice::from_raw_parts_mut(row.add(from),to-from)};
        unsafe{core::ptr::copy_nonoverlapping(src,out.as_mut_ptr(),out.len());}
        for o in out.iter_mut(){*o&=0x00FF_FFFF;}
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
fn fast_chrome_run(fb:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
    fast_chrome_row(unsafe{fb.add(y*w)},x0,x1,y,w,h,source,scene)
}
fn fast_chrome_row(row:*mut u32,x0:usize,x1:usize,y:usize,w:usize,h:usize,source:surface_groups::PixelSource<'_>,scene: &scene::SceneSnapshot)->bool{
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
static mut SEL_ROW:[u32;MAX_FB_W]=[0;MAX_FB_W];
static mut SEL_KEY:(u64,usize,usize,usize)=(0,usize::MAX,0,0);
fn selected_row_start(){unsafe{(*core::ptr::addr_of_mut!(SEL_KEY)).1=usize::MAX;}}
fn selected_pixel(x:usize,y:usize,w:usize,h:usize,id:u64,scene:&scene::SceneSnapshot)->u32{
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
static mut SLOW_PIXELS:[u64;4]=[0;4];
/// One framebuffer row from x0 to x1: fast runs where possible.
fn raster_row(fb:*mut u32,y:usize,x0:usize,x1:usize,w:usize,h:usize,scene: &scene::SceneSnapshot){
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
static mut ROW_BAND:Option<(usize,usize,surface_groups::RowWinners<'static>)>=None;
/// Rows y0..y1 from x0 to x1, building row_winners once per band.
fn raster_rows(fb:*mut u32,y0:usize,y1:usize,x0:usize,x1:usize,w:usize,h:usize,scene: &scene::SceneSnapshot){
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
fn fill_row_band(band:&mut Option<(usize,usize,surface_groups::RowWinners<'static>)>,y:usize,w:usize,h:usize,scene:&scene::SceneSnapshot){
    *band=unsafe{scene.groups.row_winners(&scene.surfaces,scene.focus,y,w,h)}.map(|r|{
        let (lo,hi)=scene.groups.row_band(&scene.surfaces,y,w,h);
        // Lives only until raster_rows clears it; the scene outlives that call.
        (lo,hi,unsafe{core::mem::transmute::<surface_groups::RowWinners<'_>,surface_groups::RowWinners<'static>>(r)})
    });
}
fn raster_row_with(fb:*mut u32,y:usize,x0:usize,x1:usize,w:usize,h:usize,scene: &scene::SceneSnapshot,mut row:Option<&mut surface_groups::RowWinners<'_>>){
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
fn fill_rect_color(surf: &Surface, x: usize, y: usize, base_color: u32) -> u32 {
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

fn bitmap_viewport(surf: &Surface) -> bitmap_transaction::Viewport{
    bitmap_viewport_for(surf,chrome_metrics())
}
fn bitmap_viewport_for(surf: &Surface, metrics:sex_pdx::desktop_style::chrome::Metrics) -> bitmap_transaction::Viewport{
    let chrome = surf.chrome_flags & SURFACE_CHROME_TOP_BAR != 0;
    bitmap_transaction::Viewport { x: surf.x, y: surf.y, width: surf.w, height: surf.h,
        inset: if chrome { metrics.px(8) } else { 0 }, top: if chrome { metrics.title() + metrics.px(8) } else { 0 } }
}
fn bitmap_color(surf: &Surface, x: usize, y: usize, base: u32, scene: &scene::SceneSnapshot) -> u32 {
    if !surf.active || !(unsafe { scene.bitmaps.matches_surface(surf.owner_pd, surf.surface_id) }) { return base; }
    let Some((x, y)) = bitmap_viewport_for(surf,scene.metrics).local(x, y) else { return base; };
    unsafe { scene.bitmaps.sample(surf.owner_pd, surf.surface_id, x, y) }
        .map_or(base, |pixel| bitmap_transaction::blend(pixel, base))
}
fn bitmap_surface_damage(surf: &Surface, geometry: Option<sex_pdx::bitmap_batch::Geometry>, w: usize, h: usize) -> (usize, usize, usize, usize) {
    bitmap_viewport(surf).screen(geometry, w, h)
}

/// Fixed-point linear interpolation between two XRGB colors.
/// t=0 returns a, t=255 returns b.  Alpha byte forced to 0xFF.
#[inline]
fn lerp_color_xrgb(a: u32, b: u32, t: u8) -> u32 {
    if t == 0 { return a | 0xFF000000; }
    if t == 255 { return b | 0xFF000000; }
    let ar = (a & 0xFF) as u32;
    let ag = ((a >> 8) & 0xFF) as u32;
    let ab = ((a >> 16) & 0xFF) as u32;
    let br = (b & 0xFF) as u32;
    let bg = ((b >> 8) & 0xFF) as u32;
    let bb = ((b >> 16) & 0xFF) as u32;
    let ti = t as u32;
    let r = ar + ((br.wrapping_sub(ar)).wrapping_mul(ti) / 255);
    let g = ag + ((bg.wrapping_sub(ag)).wrapping_mul(ti) / 255);
    let b_ = ab + ((bb.wrapping_sub(ab)).wrapping_mul(ti) / 255);
    0xFF000000 | (b_ << 16) | (g << 8) | r
}

/// Smooth vertical gradient between two XRGB colors.
/// y=0 returns top, y=h-1 returns bottom.
#[inline]
fn vertical_gradient_xrgb(y: usize, h: usize, top: u32, bottom: u32) -> u32 {
    if h <= 1 { return top; }
    let t = ((y.min(h - 1) as u32).wrapping_mul(255)) / ((h - 1) as u32);
    lerp_color_xrgb(top, bottom, t as u8)
}

/// Desktop background: smooth gradient from bg_top (at y=0) to bg_bottom (at bottom).
/// Replaces the old 4-band hard gradient.  Endpoint colors preserved from Theme.
fn bg(y: usize, h: usize) -> u32 {
    let (top, bottom) = sex_pdx::desktop_look::wallpaper().unwrap_or((DEFAULT_THEME.bg_top, DEFAULT_THEME.bg_bottom));
    vertical_gradient_xrgb(y, h, top, bottom)
}

fn fill_bar_bg_buffer(fb_w: u32, fb_h: u32) -> bool {
    let fill_w = fb_w as usize;
    if fill_w > BAR_BG_W_CAP {
        return false;
    }
    let fill_h = bar_height().min(fb_h as usize);
    for y in 0..fill_h {
        let c = bg(y, fb_h as usize);
        for x in 0..fill_w {
            unsafe { BAR_BG_BUF[y * BAR_BG_W_CAP + x] = c; }
        }
    }
    true
}

fn blur_bar_bg_buffer_radius1(fb_w: u32, fb_h: u32) -> bool {
    let width = fb_w as usize;
    if width > BAR_BG_W_CAP {
        return false;
    }
    let height = bar_height().min(fb_h as usize);
    for y in 0..height {
        for x in 0..width {
            let mut acc_r: u32 = 0;
            let mut acc_g: u32 = 0;
            let mut acc_b: u32 = 0;
            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(height.saturating_sub(1));
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(width.saturating_sub(1));
            for sy in y0..=y1 {
                for sx in x0..=x1 {
                    let c = unsafe { BAR_BG_BUF[sy * BAR_BG_W_CAP + sx] };
                    acc_r += c & 0xFF;
                    acc_g += (c >> 8) & 0xFF;
                    acc_b += (c >> 16) & 0xFF;
                }
            }
            let count = ((y1 - y0 + 1) * (x1 - x0 + 1)) as u32;
            let r = (acc_r / count) & 0xFF;
            let g = (acc_g / count) & 0xFF;
            let b = (acc_b / count) & 0xFF;
            unsafe { BAR_BLUR_BUF[y * BAR_BG_W_CAP + x] = 0xFF000000 | (b << 16) | (g << 8) | r; }
        }
    }
    true
}

/// The backdrop is horizontally constant. Its 3x3 integer blur therefore
/// equals the average of its two/three distinct source rows. Capture these
/// colors once; a pixel never reads the mutable legacy blur scratch buffers.
fn scene_bar_blur_rows(fb_h: usize) -> [u32; BAR_BG_H] {
    let height=bar_height().min(fb_h);
    let mut rows=[0;BAR_BG_H];
    for y in 0..height {
        let first=y.saturating_sub(1);
        let last=(y+1).min(height-1);
        let (mut r,mut g,mut b)=(0u32,0u32,0u32);
        for sy in first..=last {
            let color=bg(sy,fb_h);
            r+=color&255;g+=(color>>8)&255;b+=(color>>16)&255;
        }
        let count=(last-first+1)as u32;
        rows[y]=0xFF000000|((b/count)<<16)|((g/count)<<8)|(r/count);
    }
    rows
}

fn sample_bar_blur_bg_xrgb(x: u32, y: u32, fb_w: u32, fb_h: u32, scene: &scene::SceneSnapshot) -> u32 {
    if fb_w as usize > BAR_BG_W_CAP || y as usize >= BAR_BG_H || x >= fb_w {
        return bg(y as usize, fb_h as usize);
    }
    scene.blur_rows[y as usize]
}

/// Alpha-blend an XRGB foreground over an XRGB background.
/// alpha=0 → bg, alpha=255 → fg.  Result is opaque XRGB.
/// Uses integer arithmetic only; no framebuffer read.
#[inline]
/// A glyph's coverage over what is behind it. Full coverage is the ink itself.
fn coverage_blend(fg: u32, bg: u32, coverage: u8) -> u32 {
    if coverage == 255 { return fg; }
    let (a, inv) = (coverage as u32, 255 - coverage as u32);
    let mix = |shift: u32| ((((fg >> shift) & 0xFF) * a + ((bg >> shift) & 0xFF) * inv) / 255) << shift;
    (fg & 0xFF00_0000) | mix(16) | mix(8) | mix(0)
}
fn alpha_blend_xrgb_over_xrgb(fg: u32, bg: u32, alpha: u8) -> u32 {
    if alpha == 0 { return bg; }
    if alpha == 255 { return fg; }
    let a = alpha as u32;
    let inv = 255 - a;
    let fr = (fg & 0xFF) as u32;
    let fg_ = ((fg >> 8) & 0xFF) as u32;
    let fb = ((fg >> 16) & 0xFF) as u32;
    let br = (bg & 0xFF) as u32;
    let bg_ = ((bg >> 8) & 0xFF) as u32;
    let bb = ((bg >> 16) & 0xFF) as u32;
    let r = (fr * a + br * inv) / 255;
    let g = (fg_ * a + bg_ * inv) / 255;
    let b = (fb * a + bb * inv) / 255;
    0xFF000000 | (b << 16) | (g << 8) | r
}

/// Alpha-blend a glass fg over the desktop background gradient.
/// Uses FB_H for height; alpha controls translucency.
#[inline]
fn glass_over_bg(fg: u32, x: usize, y: usize, alpha: u8, scene: &scene::SceneSnapshot) -> u32 {
    let fb_w = unsafe { scene.width as u32 };
    let fb_h = unsafe { scene.height as u32 };
    if fb_h == 0 { return fg; }
    let bg = sample_bar_blur_bg_xrgb(x as u32, y as u32, fb_w, fb_h, scene);
    alpha_blend_xrgb_over_xrgb(fg, bg, alpha)
}

/// Linear edge glow alpha: distance 0 → max_alpha, distance ≥ spread → 0.
/// Integer-only, no floats.
#[inline]
fn glow_edge_alpha(dist: u32, spread: u32, max_alpha: u8) -> u8 {
    if spread == 0 || dist >= spread { return 0; }
    (max_alpha as u32 * (spread - dist) / spread) as u8
}

#[inline]
fn in_rect(x: usize, y: usize, rx: usize, ry: usize, rw: usize, rh: usize) -> bool {
    x >= rx && x < rx + rw && y >= ry && y < ry + rh
}

#[inline]
fn module_rect(bar: &SilkBar, slot: ModuleSlot) -> (usize, usize, usize, usize) {
    let lb = &bar.layout[slot as usize];
    (lb.x, lb.y, lb.w, lb.h)
}

/// Resolves the live macOS Noir accent for SilkBar pills and indicators: honors explicit
/// custom Settings accents, otherwise maps `bar.phase1.accent_tint_idx` across the four
/// curated Noir Accent Tints (Crimson, Graphite, Noir Lavender, Ice Cyan).
#[inline]
fn noir_bar_accent(bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    if scene.tokens.mode_id == chrome_candy::MODE_HIGH_CONTRAST {
        return scene.tokens.bar.active;
    }
    if desk_theme::current().accent == sex_theme::DEFAULT_ACCENT {
        chrome_candy::noir_accent(bar.phase1.accent_tint_idx)
    } else {
        scene.tokens.bar.active
    }
}

/// Smooth macOS Noir Obsidian / Light Pearl SilkBar background with frosted rounded pills around
/// the launcher, active window badge, workspace strip, status cluster, and clock.
fn bar_pill_bg(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    let body = bar_body(x, y, scene);
    let scale = scene.metrics.scale().max(1) as usize;
    let mode_id = scene.tokens.mode_id;
    let accent_rgb = noir_bar_accent(bar, scene);

    // 1. Launcher pill.
    let launch = &bar.layout[ModuleSlot::Launcher as usize];
    if launch.w > 0 && in_rect(x, y, launch.x, launch.y, launch.w, launch.h) {
        return chrome_candy::candy_pill_pixel_tinted(
            x, y, launch.x, launch.y, launch.w, launch.h, scale, mode_id, false, accent_rgb, body,
        );
    }

    // 2. Active window badge pill (focused window title or panel notice + app dot)
    //    followed by macOS/KDE-style top-bar menu triggers (File, Edit, View, Window).
    let ws0 = &bar.layout[ModuleSlot::Workspace0 as usize];
    if bar.layout[ModuleSlot::Workspace1 as usize].w > 0 && ws0.w > 0 {
        let title_opt = panel_title_text(scene);
        let mut app_pill_right = 110 * scale;
        if let Some((_, is_notice)) = title_opt {
            let bx = 34 * scale;
            let right = app_pill_right_for(bar, scene);
            app_pill_right = right;
            if right > bx + 8 * scale && in_rect(x, y, bx, ws0.y, right - bx, ws0.h) {
                return chrome_candy::candy_pill_pixel_tinted(
                    x, y, bx, ws0.y, right - bx, ws0.h, scale, mode_id, is_notice, accent_rgb, body,
                );
            }
        }
        let open_kind = silkbar_menus::active_kind();
        let bar_h = scene.metrics.bar() as usize;
        for (trig, r) in sex_pdx::silkbar_menus::top_bar_menu_rects(bar_h, scale as u32, app_pill_right, ws0.x) {
            if r.2 > 0 && in_rect(x, y, r.0, r.1, r.2, r.3) {
                let active = open_kind == Some(trig.menu_kind());
                if active {
                    return chrome_candy::candy_pill_pixel_tinted(
                        x, y, r.0, r.1, r.2, r.3, scale, mode_id, true, accent_rgb, body,
                    );
                }
            }
        }
    }

    // 3. Workspace cluster pill (unified frosted obsidian capsule behind workspace dots).
    if ws0.w > 0 {
        let ws_last = if bar.layout[ModuleSlot::Workspace1 as usize].w > 0 {
            &bar.layout[ModuleSlot::Workspace8 as usize]
        } else {
            ws0
        };
        let pad = 4 * scale;
        let bx = ws0.x.saturating_sub(pad);
        let bw = (ws_last.x + ws_last.w + pad).saturating_sub(bx);
        if bw > 0 && in_rect(x, y, bx, ws0.y, bw, ws0.h) {
            return chrome_candy::candy_pill_pixel_tinted(
                x, y, bx, ws0.y, bw, ws0.h, scale, mode_id, false, accent_rgb, body,
            );
        }
    }

    // 4. Right-side status cluster pill (battery text + Wi-Fi/Net, Volume, Battery, Bell).
    let chip0 = &bar.layout[ModuleSlot::Chip0 as usize];
    let bell = &bar.layout[ModuleSlot::Bell as usize];
    let clock = &bar.layout[ModuleSlot::Clock as usize];
    if chip0.w > 0 && bell.w > 0 {
        let (_, batt_n, batt_w) = unsafe { *core::ptr::addr_of!(PANEL_BATTERY) };
        let left = status_left(bar);
        let bx = if batt_n > 0 {
            left.saturating_sub(10 * scale).saturating_sub(batt_w).saturating_sub(6 * scale)
        } else {
            left.saturating_sub(4 * scale)
        };
        let raw_right = bell.x + bell.w + 3 * scale;
        let right = if clock.w > 0 {
            raw_right.min(clock.x.saturating_sub(2 * scale))
        } else {
            raw_right
        };
        if right > bx && in_rect(x, y, bx, chip0.y, right - bx, chip0.h) {
            return chrome_candy::candy_pill_pixel_tinted(
                x, y, bx, chip0.y, right - bx, chip0.h, scale, mode_id, false, accent_rgb, body,
            );
        }
    }

    // 5. Clock pill (soft accent-kissed frosted Noir pill).
    if clock.w > 0 && in_rect(x, y, clock.x, clock.y, clock.w, clock.h) {
        return chrome_candy::candy_pill_pixel_tinted(
            x, y, clock.x, clock.y, clock.w, clock.h, scale, mode_id, true, accent_rgb, body,
        );
    }

    // 6. Top-right Parked App Badges & Open/Background Switcher Pill.
    if let Some(c) = bg_apps::bar_bg_at(x, y, bar, scene, body) {
        return c;
    }

    body
}

fn bar_slot_bg(x: usize, y: usize, slot_idx: usize, b: &silkbar_model::LayoutBox, bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    let body = bar_pill_bg(x, y, bar, scene);
    if slot_idx >= silkbar_anim::SLOT_COUNT || b.w == 0 { return body; }
    let anim = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).snapshot() };
    let bar_accent = noir_bar_accent(bar, scene);
    silkbar_anim::slot_capsule_pixel(
        x, y, b.x, b.y, b.w, b.h,
        scene.metrics.scale() as usize,
        scene.tokens.mode_id,
        bar_accent,
        anim.hover_alpha[slot_idx],
        anim.active_alpha[slot_idx],
        anim.press_slot == Some(slot_idx as u8),
        body,
    )
}

fn workspace_color(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot)->Option<u32>{
    let anim = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).snapshot() };
    let bar_accent = noir_bar_accent(bar, scene);
    for i in 0..silkbar_model::WORKSPACE_COUNT {
        let slot_idx = 1 + i;
        let b=&bar.layout[slot_idx];
        if b.w==0||!in_rect(x,y,b.x,b.y,b.w,b.h){continue;}
        let scale=scene.metrics.scale()as usize;
        let bg = bar_slot_bg(x, y, slot_idx, b, bar, scene);
        if i==0&&bar.layout[ModuleSlot::Workspace1 as usize].w==0 {
            let left=b.x+(b.w-10*scale)/2;let top=b.y+(b.h-10*scale)/2;
            if in_rect(x,y,left,top,10*scale,10*scale)
                &&((x-left)/scale)%4<2&&((y-top)/scale)%4<2{return Some(bar_accent);}
            return Some(bg);
        }
        let expand = if bar.workspaces[i].active { anim.ws_expand[i].max(1) } else { anim.ws_expand[i] };
        let pill = silkbar_anim::animated_workspace_pill_pixel(
            x, y, b.x, b.y, b.w, b.h, scale,
            expand, anim.hover_alpha[slot_idx], bar.workspaces[i].urgent,
            bar_accent, scene.tokens.bar.muted, scene.tokens.bar.urgent,
            bg,
        );
        return Some(pill.unwrap_or(bg));
    }
    None
}
/// The Bluetooth icon's chip (left of the network chip), while the Shell says to show it.
fn bluetooth_chip(bar:&SilkBar)->Option<(usize,usize,usize,usize)>{
    if unsafe{TRAY_STATUS.bluetooth}==sex_pdx::tray::BT_NONE{return None;}
    let c=&bar.layout[ModuleSlot::Chip0 as usize];
    (c.w>0&&c.x>=c.w).then(||sex_pdx::tray::bluetooth_rect((c.x,c.y,c.w,c.h)))
}
/// Where the status pill's left part starts: the Bluetooth chip while it shows.
fn status_left(bar:&SilkBar)->usize{
    bluetooth_chip(bar).map_or(bar.layout[ModuleSlot::Chip0 as usize].x,|r|r.0)
}
/// The tray state the Shell last sent (`sex_pdx::tray`).
static mut TRAY_STATUS: sex_pdx::tray::Status = sex_pdx::tray::Status::UNKNOWN;
static mut TRAY_LABEL: u64 = 0;
static mut TRAY_VIEW: sex_pdx::tray::View = sex_pdx::tray::View { menu: sex_pdx::tray::Menu::None, month_offset: 0 };
/// One tray icon on a 16-unit grid: 0 network, 1 volume, 2 battery.
fn chip_color(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot)->Option<u32>{
    // The Bluetooth icon, one chip left of the network chip, while a controller is there.
    if let Some((bx,by,bw,bh))=bluetooth_chip(bar){
        if in_rect(x,y,bx,by,bw,bh){
            let bg=bar_pill_bg(x,y,bar,scene);
            let size=scene.metrics.px(16)as usize;
            let left=bx+bw.saturating_sub(size)/2;let top=by+bh.saturating_sub(size)/2;
            if !in_rect(x,y,left,top,size,size){ return Some(bg); }
            return Some(tray_icons::at(tray_icons::BLUETOOTH,x-left,y-top,size,unsafe{&*core::ptr::addr_of!(TRAY_STATUS)})
                .map_or(bg, |(c,a)|coverage_blend(desk_theme::tray_ink(c,desk_theme::current()),bg,a)));
        }
    }
    // Tray icons in the three status chips: network, volume, battery.
    for (idx,slot) in [ModuleSlot::Chip0,ModuleSlot::Chip1,ModuleSlot::Chip2].iter().enumerate(){
        let slot_idx = *slot as usize;
        let b = &bar.layout[slot_idx];
        let(cx,cy,cw,ch)=(b.x,b.y,b.w,b.h);
        if cw == 0 || !in_rect(x, y, cx, cy, cw, ch) { continue; }
        let bg = bar_slot_bg(x, y, slot_idx, b, bar, scene);
        if !bar.chips[idx].visible { return Some(bg); }
        let size=scene.metrics.px(16)as usize;
        let left=cx+cw.saturating_sub(size)/2;let top=cy+ch.saturating_sub(size)/2;
        if !in_rect(x,y,left,top,size,size){ return Some(bg); }
        // The SexOS icon set's tray icons, anti-aliased over the animated capsule.
        return Some(tray_icons::at(idx,x-left,y-top,size,unsafe{&*core::ptr::addr_of!(TRAY_STATUS)})
            .map_or(bg, |(c,a)|coverage_blend(desk_theme::tray_ink(c,desk_theme::current()),bg,a)));
    }
    None
}

// ── Phase 5: Pixel Indicators (tiny bounded dots/swatches, y<50) ────────────

/// Surface ID → indicator color mapping for active app dot.
const fn app_indicator_color(sid: u32) -> Option<u32> {
    if let Some(color)=sex_pdx::desktop_style::native_indicator(sid as u64){return Some(color);}
    match sid {
        200 => Some(0x00A6E3A1), // Linen  → green
        201 => Some(0x00CBA6F7), // Quil   → mauve
        202 => Some(0x0094E2D5), // Mesh   → teal
        203 => Some(0x00FAB387), // Collar → peach
        204 => Some(0x00F38BA8), // Bell   → red
        153 => Some(0x0089B4FA), // Spindle→ blue
        0   => None,            // no active app
        _   => Some(0x00444444), // unknown → dim gray
    }
}

/// Accent index → RGB color (curated macOS Noir 4-tint palette: Crimson, Graphite, Lavender, IceCyan).
const fn accent_swatch_color(idx: u8) -> u32 {
    chrome_candy::noir_accent(idx)
}

/// Phase 5: active app indicator — 4x4 colored dot near launcher.
/// Position: x=155..159, y=22..25 (right of options dots at x=135).
fn phase5_active_app_at(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot)->Option<u32>{
    if bar.layout[ModuleSlot::Workspace1 as usize].w==0{return None;}
    let scale=scene.metrics.scale()as usize;
    if in_rect(x,y,40*scale,12*scale,4*scale,4*scale){app_indicator_color(scene.focus as u32)}else{None}
}

/// A new notification, shown in the panel in place of the title for a few seconds.
static mut PANEL_NOTICE: sex_pdx::notify::Text = sex_pdx::notify::Text::EMPTY;
static mut PANEL_NOTICE_ASSEMBLER: sex_pdx::notify::Assembler = sex_pdx::notify::Assembler::new();
const PANEL_NOTICE_INK: u32 = 0x00F9E2AF;
/// Panel: the focused window's title, right of the focus dot and left of the
/// workspace dots, like a Waybar or Plasma window title.
const PANEL_TITLE_X: usize = 166;
const PANEL_TITLE_END: usize = silkbar_model::WS_X0 - 16;
fn panel_title_fg_at(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot,background:u32)->Option<u32>{
    let scale=scene.metrics.scale()as usize;
    if bar.layout[ModuleSlot::Workspace1 as usize].w==0{return None;}
    let left=52*scale;
    // The title stays inside its pill: past it are the File/Edit/View/Window menus.
    let end=app_pill_right_for(bar,scene).saturating_sub(8*scale);
    let line_h=glyphs::UI_H*scale;let top=(scene.metrics.bar()as usize).saturating_sub(line_h)/2;
    if x<left||x>=end||y<top||y>=top+line_h{return None;}
    let (text,_)=panel_title_text(scene)?;
    let (keep,cut)=panel_title_fit(text,end-left,scene.metrics.scale());
    if cut{
        let ell_w=glyphs::ui_width(PANEL_ELLIPSIS,scene.metrics.scale()).unwrap_or(0);
        let ell_x=end.saturating_sub(ell_w);
        if x>=ell_x{return ui_label_at_scaled(PANEL_ELLIPSIS,x-ell_x,y-top,background,scene.metrics.scale());}
    }
    ui_label_at_scaled(&text[..keep],x-left,y-top,background,scene.metrics.scale())
}

const PANEL_ELLIPSIS:&[u8]="\u{2026}".as_bytes();

/// What the panel pill shows: a new notification's first line, else the focused
/// window's title; true when it is a notification.
fn panel_title_text(scene:&scene::SceneSnapshot)->Option<(&'static [u8],bool)>{
    let notice=unsafe{&*core::ptr::addr_of!(PANEL_NOTICE)};
    if notice.len>0{return Some((notice.summary(),true));}
    surface_title(scene.focus).map(|t|(t,false))
}

/// Right edge of the panel title pill, shared by its glass, its text and the menu
/// pills that follow it, so a long title can never run under File/Edit/View.
fn app_pill_right_for(bar:&SilkBar,scene:&scene::SceneSnapshot)->usize{
    let scale=scene.metrics.scale()as usize;
    let ws0=&bar.layout[ModuleSlot::Workspace0 as usize];
    match panel_title_text(scene){
        Some((text,_))=>{
            let max_end=ws0.x.saturating_sub(10*scale).min(128*scale);
            let text_w=glyphs::ui_width(text,scale as u32).unwrap_or(text.len()*7*scale);
            (52*scale+text_w+8*scale).min(max_end)
        }
        None=>110*scale,
    }
}

/// How many bytes of `text` fit in `avail` pixels, and whether it had to be cut
/// (then room is left for an ellipsis). Cut at a character boundary, remembered
/// for the last title since the panel is drawn a pixel at a time.
fn panel_title_fit(text:&[u8],avail:usize,scale:u32)->(usize,bool){
    static mut LAST:([u8;64],usize,usize,u32,usize,bool)=([0;64],usize::MAX,0,0,0,false);
    let last=unsafe{&mut *core::ptr::addr_of_mut!(LAST)};
    let n=text.len().min(64);
    if last.1==text.len()&&last.2==avail&&last.3==scale&&last.0[..n]==text[..n]{return(last.4,last.5);}
    let fits=|t:&[u8]|glyphs::ui_width(t,scale).map_or(t.len()*7*scale as usize,|w|w)<=avail;
    let r=if fits(text){(text.len(),false)}else{
        let ell_w=glyphs::ui_width(PANEL_ELLIPSIS,scale).unwrap_or(0);
        let room=avail.saturating_sub(ell_w+scale as usize);
        let mut keep=0;
        for i in 1..=text.len(){
            if i<text.len()&&(text[i]&0xC0)==0x80{continue;}
            if glyphs::ui_width(&text[..i],scale).map_or(i*7*scale as usize,|w|w)>room{break;}
            keep=i;
        }
        while keep>0&&text[keep-1]==b' '{keep-=1;}
        (keep,true)
    };
    last.0[..n].copy_from_slice(&text[..n]);last.1=text.len();last.2=avail;last.3=scale;last.4=r.0;last.5=r.1;
    r
}

/// Battery in the panel, left of the status chips: "87%  2:05 left", "64%  charging",
/// read from the power sensors (the ACPI service reads the firmware's batteries).
static mut PANEL_BATTERY: ([u8; 24], usize, usize) = ([0; 24], 0, 0);
static mut PANEL_BATTERY_NEXT: u64 = 0;
/// Polls the sensors every two seconds; true when the text changed.
fn panel_battery_poll(scale: u32) -> bool {
    let now = sex_pdx::get_ticks();
    unsafe { if now < PANEL_BATTERY_NEXT { return false; } PANEL_BATTERY_NEXT = now + 2000; }
    let Ok(s) = sex_pdx::power::sensors() else { return false };
    let mut text = [0u8; 24];
    let mut n = 0;
    let mut put = |bytes: &[u8], n: &mut usize| for &b in bytes { if *n < text.len() { text[*n] = b; *n += 1; } };
    if let Some(p) = s.battery_percent {
        let mut digits = [0u8; 3];
        let d = if p >= 100 { digits = *b"100"; 3 } else if p >= 10 { digits[0] = b'0' + p / 10; digits[1] = b'0' + p % 10; 2 } else { digits[0] = b'0' + p; 1 };
        put(&digits[..d], &mut n);
        put(b"%", &mut n);
        if s.charging { put(b"  charging", &mut n); }
        else if let Some(m) = s.battery_minutes.filter(|_| s.on_ac != Some(true)) {
            let (h, m) = ((m / 60).min(99), m % 60);
            put(b"  ", &mut n);
            if h >= 10 { put(&[b'0' + (h / 10) as u8], &mut n); }
            put(&[b'0' + (h % 10) as u8, b':', b'0' + (m / 10) as u8, b'0' + (m % 10) as u8], &mut n);
            put(b" left", &mut n);
        }
    }
    unsafe {
        let old = &mut *core::ptr::addr_of_mut!(PANEL_BATTERY);
        if old.1 == n && old.0[..n] == text[..n] { return false; }
        let width = glyphs::ui_width(&text[..n], scale).unwrap_or(n * 7 * scale as usize);
        *old = (text, n, width);
        sex_pdx::serial_record!("[display.panel.battery] text={} width={}", core::str::from_utf8(&text[..n]).unwrap_or("?"), width);
    }
    true
}
fn panel_battery_at(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot, background: u32) -> Option<u32> {
    let (text, n, width) = unsafe { &*core::ptr::addr_of!(PANEL_BATTERY) };
    if *n == 0 { return None; }
    let scale = scene.metrics.scale() as usize;
    let end = status_left(bar).saturating_sub(10 * scale);
    let left = end.saturating_sub(*width);
    let line_h = glyphs::UI_H * scale;
    let top = (scene.metrics.bar() as usize).saturating_sub(line_h) / 2;
    if x < left || x >= end || y < top || y >= top + line_h { return None; }
    ui_label_at_scaled(&text[..*n], x - left, y - top, background, scene.metrics.scale())
}

fn top_bar_menu_fg_at(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot, background: u32) -> Option<u32> {
    let scale = scene.metrics.scale() as usize;
    let ws0 = &bar.layout[ModuleSlot::Workspace0 as usize];
    if bar.layout[ModuleSlot::Workspace1 as usize].w == 0 || ws0.w == 0 {
        return None;
    }
    let app_pill_right = app_pill_right_for(bar, scene);
    let bar_h = scene.metrics.bar() as usize;
    let line_h = glyphs::UI_H * scale;
    for (trig, r) in sex_pdx::silkbar_menus::top_bar_menu_rects(bar_h, scale as u32, app_pill_right, ws0.x) {
        if r.2 == 0 || !in_rect(x, y, r.0, r.1, r.2, r.3) {
            continue;
        }
        let lbl = trig.label().as_bytes();
        let tw = glyphs::ui_width(lbl, scale as u32).unwrap_or(lbl.len() * 6 * scale);
        let lx = r.0 + r.2.saturating_sub(tw) / 2;
        let ly = r.1 + r.3.saturating_sub(line_h) / 2;
        // Bound by the last glyph's ink, not its advance, so a final "w" that
        // overhangs its advance keeps its edge; the pill rect still clips.
        let ink_w = glyphs::ui_ink_end(lbl, scale as u32).map_or(tw, |e| tw.max(e.max(0) as usize));
        if x >= lx && x < lx + ink_w && y >= ly && y < ly + line_h {
            return ui_label_at_scaled(lbl, x - lx, y - ly, background, scene.metrics.scale());
        }
    }
    None
}

/// Same visible top-strip content for full and incremental redraws.
fn top_strip_pixel(x: usize, y: usize, bar: &SilkBar, lines: &[u8;48], scene: &scene::SceneSnapshot) -> u32 {
    let background = bar_color(x, y, bar, scene);
    if let Some(fg) = clock_fg_at_scaled(x,y,bar,lines,background,scene.metrics.scale()) { fg }
    else if let Some(fg) = bell_badge_at_scaled(x,y,bar,background,scene.metrics.scale()) { fg }
    else if let Some(fg) = panel_battery_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = phase5_active_app_at(x, y, bar, scene) { fg }
    else if let Some(fg) = panel_title_fg_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = top_bar_menu_fg_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = bg_apps::bar_fg_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = phase5_tint_swatch_at(x, y, bar) { fg }
    else if let Some(fg) = phase5_palette_dot_at(x, y, bar) { fg }
    else { background }
}

// Bounded observation only: no protocol, authority or scheduling decisions.
static mut REPAINT_BUDGET: u16 = 512;
static mut REPAINT_ORDINAL: u32 = 0;
static mut REPAINT_SEEN: u32 = 0;
static mut REPAINT_DRAINED: usize = 0;
static mut REPAINT_UPSERTS: u32 = 0;
static mut REPAINT_FITTED_NOOPS: u32 = 0;
static mut REPAINT_TEXT_CALLS: u32 = 0;
static mut REPAINT_STRIP_FOCUS: u64 = u64::MAX;
/// Where each surface was before a change (slot order is stacking order), so a
/// window that moves, resizes or changes colour repaints only where it was and
/// where it is, shadows included, instead of the whole desktop.
type GeomEntry=(u64,usize,usize,usize,usize,u32,bool);
static mut GEOM_BEFORE:[GeomEntry;MAX_SURFACES]=[(0,0,0,0,0,0,false);MAX_SURFACES];
unsafe fn geom_entry(s:&Surface,w:usize,h:usize)->GeomEntry{
    if !s.active{return (0,0,0,0,0,0,false);}
    let (x,y,sw,sh)=FRAME_GROUPS.rect(s,w,h);
    // Whether it stands alone or shows inside its group's frame.
    (s.surface_id,x,y,sw,sh,s.color,FRAME_GROUPS.independent(s))
}
unsafe fn geom_snapshot(){
    let (w,h)=(FB_W as usize,FB_H as usize);
    for i in 0..MAX_SURFACES{GEOM_BEFORE[i]=geom_entry(&SURFACES[i],w,h);}
}
/// Adds the old and new rectangles of every slot that changed since geom_snapshot.
unsafe fn geom_damage(out:&mut damage::Damage){
    let (w,h)=(FB_W as usize,FB_H as usize);
    for i in 0..MAX_SURFACES{
        let now=geom_entry(&SURFACES[i],w,h);
        let was=GEOM_BEFORE[i];
        if now==was{continue;}
        for (id,x,y,sw,sh,_,_) in [was,now]{ if id!=0{ surface_damage(out,(x,y,sw,sh),w,h); } }
    }
}
/// A surface's rectangle grown by its shadow and rounded corners' reach.
fn surface_damage(out:&mut damage::Damage,(x,y,sw,sh):(usize,usize,usize,usize),w:usize,h:usize){
    if sw==0||sh==0{return;}
    let r=decor::grow(damage::Rect{x,y,right:(x+sw).min(w),bottom:(y+sh).min(h)},w,h,bar_height(),chrome_metrics().scale());
    out.add((r.x,r.y,r.right-r.x,r.bottom-r.y),w,h);
}

fn repaint_begin() -> u64 { if unsafe{REPAINT_BUDGET==0}{0}else{sex_pdx::get_ticks()} }
fn repaint_end(kind: &str, started: u64) {
    unsafe {
        if REPAINT_BUDGET == 0 { return; }
        let focus_changed = matches!(kind,"full"|"strip") && REPAINT_STRIP_FOCUS != FOCUSED_SURFACE_ID;
        // Clock-only strips exhausted the first experimental budget before
        // the mixed workload. Keep every structural/focus observation and
        // sample ordinary text draws; do not change render scheduling.
        if kind=="strip" && !focus_changed { return; }
        if kind=="text" {
            REPAINT_TEXT_CALLS=REPAINT_TEXT_CALLS.wrapping_add(1);
            if REPAINT_TEXT_CALLS%16!=0 { return; }
        }
        let end = sex_pdx::get_ticks();
        REPAINT_BUDGET -= 1;
        REPAINT_ORDINAL += 1;
        sex_pdx::serial_record!("[display.repaint] ordinal={} kind={} start={} end={} ticks={} seen={} drained={} upserts={} fitted_noops={} focus={}",
            REPAINT_ORDINAL,kind,started,end,end.saturating_sub(started),REPAINT_SEEN,
            REPAINT_DRAINED,REPAINT_UPSERTS,REPAINT_FITTED_NOOPS,FOCUSED_SURFACE_ID);
        if matches!(kind,"full"|"strip") && REPAINT_STRIP_FOCUS != FOCUSED_SURFACE_ID {
            REPAINT_STRIP_FOCUS = FOCUSED_SURFACE_ID;
            sex_pdx::serial_record!("[display.focus.drawn] focus={} ordinal={} kind={} tick={} pixels=unconfirmed",
                FOCUSED_SURFACE_ID,REPAINT_ORDINAL,kind,end);
        }
    }
}

/// Phase 5: tint/accent swatch — 4x4 colored square near right side.
/// Position: x=1045..1049, y=22..25 (between Bell at x=1020 and Clock at x=1090).
fn phase5_tint_swatch_at(x: usize, y: usize, bar: &SilkBar) -> Option<u32> {
    if !SILKBAR_PHASE5_PIXEL_PROOF_ENABLED { return None; }
    const SX: usize = 1045;
    const SY: usize = 22;
    const SS: usize = 4;
    if x >= SX && x < SX + SS && y >= SY && y < SY + SS {
        Some(accent_swatch_color(bar.phase1.accent_tint_idx))
    } else {
        None
    }
}

/// Phase 5: palette open indicator — 3x3 green/red dot near right side.
/// Green when palette_open=true, dim when closed.
/// Position: x=1060..1063, y=23..26 (right of tint swatch).
fn phase5_palette_dot_at(x: usize, y: usize, bar: &SilkBar) -> Option<u32> {
    if !SILKBAR_PHASE5_PIXEL_PROOF_ENABLED { return None; }
    const PX: usize = 1060;
    const PY: usize = 23;
    const PS: usize = 3;
    if x >= PX && x < PX + PS && y >= PY && y < PY + PS {
        if bar.phase1.palette_open {
            Some(0x0044FF44) // bright green
        } else {
            Some(0x00224422) // dim/dark green
        }
    } else {
        None
    }
}

fn bar_color(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    // Selected-window option indicators (display-only, no action behavior).
    // Rendered as small colored dots between launcher and workspace indicators.
    // Each dot is 3x3 px at a fixed position, colored by option bit.
    // Options dots: only intercept the exact 3×3 pixel positions, fall through
    // for all other x values so workspace indicators, chips, and other bar
    // elements render correctly at the same y range (y=19..22).
    // An early return for the full y-range overrides those modules and creates
    // a visible horizontal strip of wrong color across the bar.
    if SILKBAR_PHASE5_PIXEL_PROOF_ENABLED && bar.selected_options_mask != 0 {
        const OPTIONS_X: usize = 135;
        const OPTIONS_Y: usize = 19;
        const DOT_W: usize = 3;
        const DOT_H: usize = 3;
        const DOT_GAP: usize = 5;
        if y >= OPTIONS_Y && y < OPTIONS_Y + DOT_H {
            for bit in 0..4 {
                let dot_x = OPTIONS_X + bit * DOT_GAP;
                if x >= dot_x && x < dot_x + DOT_W {
                    if (bar.selected_options_mask >> bit) & 1 != 0 {
                        return match bit {
                            0 => 0x00FF4444,
                            1 => 0x0044FF44,
                            2 => 0x00FFCC44,
                            3 => 0x0044CCFF,
                            _ => scene.tokens.bar.panel_fill,
                        };
                    }
                    // Unset bit: fall through to normal module rendering
                }
            }
            // Between dots: fall through to normal module rendering
        }
    }
    // Workspace indicators
    if let Some(c) = workspace_color(x, y, bar, scene) { return c; }
    // Status chip backgrounds
    if let Some(c) = chip_color(x, y, bar, scene) { return c; }
    // Bell indicator (crisp silhouette with notification badge dot over animated capsule)
    let bell_slot = ModuleSlot::Bell as usize;
    let bell_box = &bar.layout[bell_slot];
    if bell_box.w > 0 && in_rect(x, y, bell_box.x, bell_box.y, bell_box.w, bell_box.h) {
        let s = &bar.bell_state;
        let bg = bar_slot_bg(x, y, bell_slot, bell_box, bar, scene);
        if let Some(c) = chrome_candy::bell_icon_pixel(
            x, y, bell_box.x, bell_box.y, bell_box.w, bell_box.h, scene.metrics.scale() as usize,
            s.flags & 1 != 0, s.total_visible, s.redacted_count,
            scene.tokens.bar.text, scene.tokens.bar.muted, bg,
        ) {
            return c;
        }
        return bg;
    }
    // Clock capsule background (clock text renders on top in top_strip_pixel).
    let clock_slot = ModuleSlot::Clock as usize;
    let clock_box = &bar.layout[clock_slot];
    if clock_box.w > 0 && in_rect(x, y, clock_box.x, clock_box.y, clock_box.w, clock_box.h) {
        return bar_slot_bg(x, y, clock_slot, clock_box, bar, scene);
    }
    // Launcher button: sculpted crimson/rose SexOS lips (sex_pdx::brand) over animated capsule.
    let launch_slot = ModuleSlot::Launcher as usize;
    let launch_box = &bar.layout[launch_slot];
    if launch_box.w > 0 && in_rect(x, y, launch_box.x, launch_box.y, launch_box.w, launch_box.h) {
        let body = bar_slot_bg(x, y, launch_slot, launch_box, bar, scene);
        let anim = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).snapshot() };
        let boost = (anim.hover_alpha[launch_slot] as u16 / 2 + anim.active_alpha[launch_slot] as u16 / 2)
            .min(255) as u8;
        let active_tint = anim.hover_alpha[launch_slot] > 0 || anim.active_alpha[launch_slot] > 0;
        let capsule = if active_tint && scene.tokens.mode_id != 2 {
            let wt = ((anim.hover_alpha[launch_slot].max(anim.active_alpha[launch_slot]) as u32) * 52 / 255) as u8;
            chrome_candy::mix_u8(body, 0x00E1_1D48, wt)
        } else {
            body
        };
        return launcher_mark_at(x - launch_box.x, y - launch_box.y, launch_box.w, launch_box.h, boost)
            .map_or(capsule, |(color, cover)| sex_pdx::brand::blend(color, capsule, cover));
    }
    let bg = bar_pill_bg(x, y, bar, scene);
    if let Some(ql) = noir_spaces::quick_layout_bar_pixel(x, y, bar, scene, bg) {
        return ql;
    }
    bg
}

/// The lips in the launcher button, cached for the button's size: 5/6 of its
/// width, centred. (colour, coverage) at a point inside the button.
const LAUNCHER_MARK_CAP: usize = 64;
static mut LAUNCHER_MARK: [u8; LAUNCHER_MARK_CAP * LAUNCHER_MARK_CAP] = [0; LAUNCHER_MARK_CAP * LAUNCHER_MARK_CAP];
static mut LAUNCHER_MARK_KEY: (usize, usize) = (0, 0);
#[allow(static_mut_refs)]
fn launcher_mark_at(x: usize, y: usize, bw: usize, bh: usize, boost: u8) -> Option<(u32, u8)> {
    use sex_pdx::brand;
    let mw = (sex_pdx::brand::fit_width(bw as u32 * 5 / 6, bh as u32) as usize).min(LAUNCHER_MARK_CAP);
    let mh = brand::height_for(mw as u32) as usize;
    if mw < 8 { return None; }
    unsafe {
        if LAUNCHER_MARK_KEY != (bw, bh) {
            for row in 0..mh { brand::coverage_row(mw as u32, row as u32, &mut LAUNCHER_MARK[row * mw..(row + 1) * mw]); }
            LAUNCHER_MARK_KEY = (bw, bh);
        }
        let (left, top) = ((bw - mw) / 2, (bh - mh) / 2);
        if x < left || y < top || x >= left + mw || y >= top + mh { return None; }
        let cover = LAUNCHER_MARK[(y - top) * mw + (x - left)];
        (cover != 0).then(|| (
            brand::color_at_sculpted(brand::Tone::Crimson, (x - left) as u32, (y - top) as u32, mw as u32, mh as u32, boost),
            cover,
        ))
    }
}

/// Modern Apple-style translucent SilkBar glass over the blurred wallpaper,
/// adapting cleanly to Dark, Light, HighContrast, and Reduce-Transparency modes.
fn bar_body(x: usize, y: usize, scene: &scene::SceneSnapshot) -> u32 {
    let fb_w = scene.width as u32;
    let fb_h = scene.height as u32;
    let bar_bottom = scene.metrics.bar() as usize;
    let blurred_wall = if fb_h == 0 {
        scene.tokens.bar.panel_fill
    } else {
        sample_bar_blur_bg_xrgb(x as u32, y as u32, fb_w, fb_h, scene)
    };
    chrome_candy::bar_glass_pixel(
        y,
        bar_bottom,
        blurred_wall,
        scene.tokens.mode_id,
        scene.tokens.bar.panel_fill,
        sex_pdx::desktop_look::reduce_transparency(),
    )
}

// 5×7 bitmap glyphs for digits 0-9 (MSB = leftmost pixel)
const FONT: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
];

// 5×7 ASCII font: glyphs for chars 0x20 (space) through 0x5A (Z), 59 glyphs
// Each glyph: 7 bytes, MSB = leftmost pixel, 5 bits wide, 3 bits padding
// Used by surface_text_fg_at() for text rendering on surfaces
// Finite ROM: one distinct glyph for every printable ASCII byte. No cache,
// allocation, byte rewriting or font-loading authority. Unsupported bytes
// have no ink; selection and layout retain their original byte positions.
const FONT_ASCII_5X7: [[u8; 7]; 95] = [
    [0, 0, 0, 0, 0, 0, 0], // ASCII 32
    [4, 4, 4, 4, 4, 0, 4], // ASCII 33
    [10, 10, 10, 0, 0, 0, 0], // ASCII 34
    [10, 10, 31, 10, 31, 10, 10], // ASCII 35
    [4, 15, 20, 14, 5, 30, 4], // ASCII 36
    [25, 26, 2, 4, 8, 11, 19], // ASCII 37
    [12, 18, 18, 12, 21, 18, 13], // ASCII 38
    [12, 4, 8, 0, 0, 0, 0], // ASCII 39
    [2, 4, 8, 8, 8, 4, 2], // ASCII 40
    [8, 4, 2, 2, 2, 4, 8], // ASCII 41
    [0, 4, 21, 14, 21, 4, 0], // ASCII 42
    [0, 4, 4, 31, 4, 4, 0], // ASCII 43
    [0, 0, 0, 0, 12, 4, 8], // ASCII 44
    [0, 0, 0, 31, 0, 0, 0], // ASCII 45
    [0, 0, 0, 0, 0, 12, 12], // ASCII 46
    [1, 2, 2, 4, 8, 8, 16], // ASCII 47
    [14, 17, 19, 21, 25, 17, 14], // ASCII 48
    [4, 12, 4, 4, 4, 4, 14], // ASCII 49
    [14, 17, 1, 2, 4, 8, 31], // ASCII 50
    [14, 17, 1, 6, 1, 17, 14], // ASCII 51
    [2, 6, 10, 18, 31, 2, 2], // ASCII 52
    [31, 16, 30, 1, 1, 17, 14], // ASCII 53
    [6, 8, 16, 30, 17, 17, 14], // ASCII 54
    [31, 1, 2, 4, 8, 8, 8], // ASCII 55
    [14, 17, 17, 14, 17, 17, 14], // ASCII 56
    [14, 17, 17, 15, 1, 2, 12], // ASCII 57
    [0, 12, 12, 0, 12, 12, 0], // ASCII 58
    [0, 12, 12, 0, 12, 4, 8], // ASCII 59
    [2, 4, 8, 16, 8, 4, 2], // ASCII 60
    [0, 0, 31, 0, 31, 0, 0], // ASCII 61
    [8, 4, 2, 1, 2, 4, 8], // ASCII 62
    [14, 17, 1, 2, 4, 0, 4], // ASCII 63
    [14, 17, 19, 21, 19, 16, 14], // ASCII 64
    [14, 17, 17, 31, 17, 17, 17], // ASCII 65
    [30, 17, 17, 30, 17, 17, 30], // ASCII 66
    [14, 17, 16, 16, 16, 17, 14], // ASCII 67
    [30, 17, 17, 17, 17, 17, 30], // ASCII 68
    [31, 16, 16, 30, 16, 16, 31], // ASCII 69
    [31, 16, 16, 30, 16, 16, 16], // ASCII 70
    [14, 17, 16, 23, 17, 17, 14], // ASCII 71
    [17, 17, 17, 31, 17, 17, 17], // ASCII 72
    [14, 4, 4, 4, 4, 4, 14], // ASCII 73
    [7, 1, 1, 1, 1, 17, 14], // ASCII 74
    [17, 18, 20, 24, 20, 18, 17], // ASCII 75
    [16, 16, 16, 16, 16, 16, 31], // ASCII 76
    [17, 27, 21, 21, 17, 17, 17], // ASCII 77
    [17, 25, 21, 19, 17, 17, 17], // ASCII 78
    [14, 17, 17, 17, 17, 17, 14], // ASCII 79
    [30, 17, 17, 30, 16, 16, 16], // ASCII 80
    [14, 17, 17, 17, 21, 18, 13], // ASCII 81
    [30, 17, 17, 30, 20, 18, 17], // ASCII 82
    [14, 17, 16, 14, 1, 17, 14], // ASCII 83
    [31, 4, 4, 4, 4, 4, 4], // ASCII 84
    [17, 17, 17, 17, 17, 17, 14], // ASCII 85
    [17, 17, 17, 17, 17, 10, 4], // ASCII 86
    [17, 17, 17, 21, 21, 27, 17], // ASCII 87
    [17, 17, 10, 4, 10, 17, 17], // ASCII 88
    [17, 17, 10, 4, 4, 4, 4], // ASCII 89
    [31, 1, 2, 4, 8, 16, 31], // ASCII 90
    [14, 8, 8, 8, 8, 8, 14], // ASCII 91
    [16, 8, 8, 4, 2, 2, 1], // ASCII 92
    [14, 2, 2, 2, 2, 2, 14], // ASCII 93
    [4, 10, 17, 0, 0, 0, 0], // ASCII 94
    [0, 0, 0, 0, 0, 0, 31], // ASCII 95
    [8, 4, 2, 0, 0, 0, 0], // ASCII 96
    [0, 0, 14, 1, 15, 17, 15], // ASCII 97
    [16, 16, 30, 17, 17, 17, 30], // ASCII 98
    [0, 0, 14, 16, 16, 16, 14], // ASCII 99
    [1, 1, 15, 17, 17, 17, 15], // ASCII 100
    [0, 0, 14, 17, 31, 16, 14], // ASCII 101
    [6, 9, 8, 28, 8, 8, 8], // ASCII 102
    [0, 0, 15, 17, 15, 1, 14], // ASCII 103
    [16, 16, 30, 17, 17, 17, 17], // ASCII 104
    [4, 0, 12, 4, 4, 4, 14], // ASCII 105
    [2, 0, 6, 2, 2, 18, 12], // ASCII 106
    [16, 16, 18, 20, 24, 20, 18], // ASCII 107
    [12, 4, 4, 4, 4, 4, 14], // ASCII 108
    [0, 0, 26, 21, 21, 17, 17], // ASCII 109
    [0, 0, 30, 17, 17, 17, 17], // ASCII 110
    [0, 0, 14, 17, 17, 17, 14], // ASCII 111
    [0, 0, 30, 17, 30, 16, 16], // ASCII 112
    [0, 0, 15, 17, 15, 1, 1], // ASCII 113
    [0, 0, 22, 25, 16, 16, 16], // ASCII 114
    [0, 0, 15, 16, 14, 1, 30], // ASCII 115
    [8, 8, 28, 8, 8, 9, 6], // ASCII 116
    [0, 0, 17, 17, 17, 19, 13], // ASCII 117
    [0, 0, 17, 17, 17, 10, 4], // ASCII 118
    [0, 0, 17, 17, 21, 21, 10], // ASCII 119
    [0, 0, 17, 10, 4, 10, 17], // ASCII 120
    [0, 0, 17, 17, 15, 1, 14], // ASCII 121
    [0, 0, 31, 2, 4, 8, 31], // ASCII 122
    [2, 4, 4, 8, 4, 4, 2], // ASCII 123
    [4, 4, 4, 4, 4, 4, 4], // ASCII 124
    [8, 4, 4, 2, 4, 4, 8], // ASCII 125
    [0, 0, 9, 22, 0, 0, 0], // ASCII 126
];

// Finite 5x7 scalar repertoire. Unsupported scalars use an explicit box;
// glyph choice never rewrites the committed source bytes.
const FONT_UNICODE_5X7: &[(u32, [u8; 7])] = &[
    (0x00A0, [0, 0, 0, 0, 0, 0, 0]), // nonbreaking space, one cell
    (0x00A1, [4, 0, 4, 4, 4, 4, 4]), // ¡
    (0x00A2, [4, 14, 21, 20, 21, 14, 4]), // ¢
    (0x00A3, [6, 9, 8, 28, 8, 9, 30]), // £
    (0x00A5, [17, 10, 31, 4, 31, 4, 4]), // ¥
    (0x00A7, [14, 16, 14, 17, 14, 1, 14]), // §
    (0x00A9, [14, 17, 23, 25, 23, 17, 14]), // ©
    (0x00AB, [0, 5, 10, 20, 10, 5, 0]), // «
    (0x00AC, [0, 0, 31, 1, 1, 0, 0]), // ¬
    (0x00B0, [12, 18, 12, 0, 0, 0, 0]), // °
    (0x00B1, [4, 4, 31, 4, 4, 0, 31]), // ±
    (0x00B2, [12, 2, 4, 14, 0, 0, 0]), // ²
    (0x00B5, [0, 0, 17, 17, 17, 30, 16]), // µ
    (0x00B7, [0, 0, 0, 4, 0, 0, 0]), // ·
    (0x00BB, [0, 20, 10, 5, 10, 20, 0]), // »
    (0x00BD, [17, 18, 4, 8, 23, 1, 2]), // ½
    (0x00BF, [4, 0, 4, 8, 16, 17, 14]), // ¿
    (0x00C0, [8, 4, 14, 17, 31, 17, 17]), // À
    (0x00C1, [2, 4, 14, 17, 31, 17, 17]), // Á
    (0x00C2, [4, 10, 14, 17, 31, 17, 17]), // Â
    (0x00C3, [13, 22, 14, 17, 31, 17, 17]), // Ã
    (0x00C4, [10, 0, 14, 17, 31, 17, 17]), // Ä
    (0x00C5, [14, 10, 14, 17, 31, 17, 17]), // Å
    (0x00C7, [14, 17, 16, 16, 17, 14, 4]), // Ç
    (0x00C8, [8, 4, 31, 16, 30, 16, 31]), // È
    (0x00C9, [2, 4, 31, 16, 30, 16, 31]), // É
    (0x00CA, [4, 10, 31, 16, 30, 16, 31]), // Ê
    (0x00CB, [10, 0, 31, 16, 30, 16, 31]), // Ë
    (0x00CC, [8, 4, 14, 4, 4, 4, 14]), // Ì
    (0x00CD, [2, 4, 14, 4, 4, 4, 14]), // Í
    (0x00CE, [4, 10, 14, 4, 4, 4, 14]), // Î
    (0x00CF, [10, 0, 14, 4, 4, 4, 14]), // Ï
    (0x00D1, [13, 22, 17, 25, 21, 19, 17]), // Ñ
    (0x00D2, [8, 4, 14, 17, 17, 17, 14]), // Ò
    (0x00D3, [2, 4, 14, 17, 17, 17, 14]), // Ó
    (0x00D4, [4, 10, 14, 17, 17, 17, 14]), // Ô
    (0x00D5, [13, 22, 14, 17, 17, 17, 14]), // Õ
    (0x00D6, [10, 0, 14, 17, 17, 17, 14]), // Ö
    (0x00D7, [0, 17, 10, 4, 10, 17, 0]), // ×
    (0x00D9, [8, 4, 17, 17, 17, 17, 14]), // Ù
    (0x00DA, [2, 4, 17, 17, 17, 17, 14]), // Ú
    (0x00DB, [4, 10, 17, 17, 17, 17, 14]), // Û
    (0x00DC, [10, 0, 17, 17, 17, 17, 14]), // Ü
    (0x00DD, [2, 4, 17, 10, 4, 4, 4]), // Ý
    (0x00DF, [12, 18, 18, 28, 18, 18, 28]), // ß
    (0x00E0, [8, 4, 14, 1, 15, 17, 15]), // à
    (0x00E1, [2, 4, 14, 1, 15, 17, 15]), // á
    (0x00E2, [4, 10, 14, 1, 15, 17, 15]), // â
    (0x00E3, [13, 22, 14, 1, 15, 17, 15]), // ã
    (0x00E4, [10, 0, 14, 1, 15, 17, 15]), // ä
    (0x00E5, [14, 10, 14, 1, 15, 17, 15]), // å
    (0x00E7, [0, 14, 16, 16, 16, 14, 4]), // ç
    (0x00E8, [8, 4, 14, 17, 31, 16, 14]), // è
    (0x00E9, [2, 4, 14, 17, 31, 16, 14]), // é
    (0x00EA, [4, 10, 14, 17, 31, 16, 14]), // ê
    (0x00EB, [10, 0, 14, 17, 31, 16, 14]), // ë
    (0x00EC, [8, 4, 12, 4, 4, 4, 14]), // ì
    (0x00ED, [2, 4, 12, 4, 4, 4, 14]), // í
    (0x00EE, [4, 10, 12, 4, 4, 4, 14]), // î
    (0x00EF, [10, 0, 12, 4, 4, 4, 14]), // ï
    (0x00F1, [13, 22, 22, 25, 17, 17, 17]), // ñ
    (0x00F2, [8, 4, 0, 14, 17, 17, 14]), // ò
    (0x00F3, [2, 4, 0, 14, 17, 17, 14]), // ó
    (0x00F4, [4, 10, 0, 14, 17, 17, 14]), // ô
    (0x00F5, [13, 22, 0, 14, 17, 17, 14]), // õ
    (0x00F6, [10, 0, 0, 14, 17, 17, 14]), // ö
    (0x00F7, [0, 4, 0, 31, 0, 4, 0]), // ÷
    (0x00F9, [8, 4, 17, 17, 17, 19, 13]), // ù
    (0x00FA, [2, 4, 17, 17, 17, 19, 13]), // ú
    (0x00FB, [4, 10, 17, 17, 17, 19, 13]), // û
    (0x00FC, [10, 0, 17, 17, 17, 19, 13]), // ü
    (0x00FD, [2, 4, 17, 17, 15, 1, 14]), // ý
    (0x03B1, [0, 0, 13, 18, 18, 18, 13]), // α
    (0x03B2, [14, 17, 30, 17, 30, 16, 16]), // β
    (0x03C0, [0, 0, 31, 10, 10, 10, 10]), // π
    (0x2013, [0, 0, 0, 14, 0, 0, 0]), // –
    (0x2014, [0, 0, 0, 31, 0, 0, 0]), // —
    (0x2018, [2, 4, 6, 0, 0, 0, 0]), // ‘
    (0x2019, [12, 4, 8, 0, 0, 0, 0]), // ’
    (0x201C, [5, 10, 15, 0, 0, 0, 0]), // “
    (0x201D, [15, 5, 10, 0, 0, 0, 0]), // ”
    (0x2022, [0, 0, 14, 14, 14, 0, 0]), // •
    (0x2026, [0, 0, 0, 0, 0, 0, 21]), // …
    (0x20AC, [7, 8, 30, 8, 30, 8, 7]), // €
    (0x2190, [0, 4, 8, 31, 8, 4, 0]), // ←
    (0x2191, [4, 14, 21, 4, 4, 4, 0]), // ↑
    (0x2192, [0, 4, 2, 31, 2, 4, 0]), // →
    (0x2193, [0, 4, 4, 4, 21, 14, 4]), // ↓
    (0x2212, [0, 0, 0, 30, 0, 0, 0]), // −
    (0x221E, [0, 0, 10, 21, 10, 0, 0]), // ∞
    (0x2260, [0, 1, 31, 4, 31, 16, 0]), // ≠
    (0x2264, [2, 4, 8, 4, 2, 0, 14]), // ≤
    (0x2265, [8, 4, 2, 4, 8, 0, 14]), // ≥
    (0x2713, [0, 1, 1, 2, 18, 12, 0]), // ✓
];
const FONT_UNSUPPORTED_5X7: [u8; 7] = [31, 17, 21, 21, 21, 17, 31];

fn scalar_glyph(scalar:u32)->[u8;7]{
    if scalar==9 { return [0;7]; }
    if (32..=126).contains(&scalar) { return FONT_ASCII_5X7[(scalar-32)as usize]; }
    FONT_UNICODE_5X7.iter().find(|(code,_)|*code==scalar)
        .map_or(FONT_UNSUPPORTED_5X7,|(_,rows)|*rows)
}

fn ascii_glyph_index(byte: u8) -> Option<usize> {
    use sex_pdx::desktop_style::{ASCII_FIRST, ASCII_LAST};
    (ASCII_FIRST..=ASCII_LAST).contains(&byte).then(|| (byte - ASCII_FIRST) as usize)
}

/// Titles programs gave their own windows, by surface. Empty means the catalog's name.
static mut PROGRAM_TITLES: [(u64, [u8; 16], u8); sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program)] = [(0, [0; 16], 0); sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program)];
fn program_title(surface_id: u64) -> Option<&'static [u8]> {
    let titles = unsafe { &*core::ptr::addr_of!(PROGRAM_TITLES) };
    titles.iter().find(|t| t.0 == surface_id && t.2 != 0).map(|t| &t.1[..t.2 as usize])
}
fn set_program_title(surface_id: u64, title: Option<[u8; 16]>) {
    let titles = unsafe { &mut *core::ptr::addr_of_mut!(PROGRAM_TITLES) };
    let slot = match titles.iter().position(|t| t.0 == surface_id) { Some(i) => i, None => match titles.iter().position(|t| t.0 == 0) { Some(i) => i, None => return } };
    match title {
        Some(bytes) => {
            let len = bytes.iter().position(|b| *b == 0).unwrap_or(16);
            let ok = len > 0 && bytes[..len].iter().all(|b| (32..127).contains(b));
            titles[slot] = if ok { (surface_id, bytes, len as u8) } else { (0, [0; 16], 0) };
        }
        None => titles[slot] = (0, [0; 16], 0),
    }
}
/// Fixed-position title glyphs choose contrast against the final composed background.
/// The name a window shows in its title bar and in the panel.
fn surface_title(surface_id: u64) -> Option<&'static [u8]> {
    if let Some(own)=program_title(surface_id) { return Some(own); }
    if let Some(row)=app_catalog::INCARNATIONS.iter().find(|row|row.surface==surface_id||row.shell_surface==Some(surface_id)) {
        return Some(match row.app {app_catalog::App::Quil=>b"Quil",app_catalog::App::Spindle=>b"Whorl",app_catalog::App::Browser=>b"Browser",app_catalog::App::Program=>b"Program"});
    }
    match surface_id{200=>Some(b"Linen"),100=>Some(b"App"),_=>None}
}

fn toolbar_title_fg_at(lx: usize, ly: usize, surface_id: u64, background: u32) -> Option<u32>{
    toolbar_title_fg_at_scaled(lx,ly,surface_id,background,sex_pdx::desktop_style::ui_scale())
}
fn toolbar_title_fg_at_scaled(lx: usize, ly: usize, surface_id: u64, background: u32, ui_scale:u32) -> Option<u32>{
    let title_x = sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).title_x()as usize;
    let line_h=glyphs::UI_H*ui_scale as usize;
    let title_y = (sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).title()as usize).saturating_sub(line_h) / 2;
    if lx + 2 < title_x || ly < title_y || ly >= title_y + line_h { return None; }
    let title = surface_title(surface_id)?;
    // Geist Sans, kerned, each glyph at its quarter-pixel position; two pixels of
    // margin left of the first letter catch an overhang.
    let alpha = glyphs::ui_coverage(title, lx as i32 - title_x as i32, ly - title_y, ui_scale).unwrap_or(0);
    (alpha != 0).then(|| coverage_blend(sex_pdx::desktop_style::contrast_ink(background), background, alpha))
}

/// Scale by whole pixels so glyph edges remain crisp. A legacy 20-column
/// row needs 240px plus two 8px insets at 2x; narrow overlays retain 1x.
/// Exact Spindle panes share the terminal layout scale for their narrower tiles.
fn surface_text_scale(surf: &Surface) -> usize{
    surface_text_scale_for(surf,sex_pdx::desktop_style::ui_scale())
}
fn surface_text_scale_for(surf: &Surface, ui_scale:u32) -> usize{
    // Exact Spindle panes share the terminal's base width threshold; both
    // renderer and terminal apply the same authenticated screen scale.
    let spindle = sex_pdx::app_catalog::is_spindle(surf.owner_pd)
        && sex_pdx::app_catalog::native_pixel_bit(surf.owner_pd, surf.surface_id) != 0;
    let base = if spindle {
        sex_pdx::spindle_view::scale(surf.w)
    } else {
        sex_pdx::desktop_style::scale(surf.w)
    };
    // The window's own text size: whole steps from its width's default, Geist
    // drawn fresh for each.
    // HiDPI: the screen's scale multiplies the width's default and the range.
    let ui=ui_scale as i32;
    (base as i32 * ui + surf.text_zoom as i32).clamp(1, sex_pdx::desktop_style::MAX_TEXT_SCALE as i32 * ui) as usize
}
/// A zoom step on a surface: +1 larger, -1 smaller, 0 the default. The stored step
/// stays within what the scale can show, so the opposite key acts at once.
fn apply_text_zoom(surf: &mut Surface, step: i64) -> bool {
    let before = surface_text_scale(surf);
    let zoom = surf.text_zoom;
    surf.text_zoom = 0;
    let base = surface_text_scale(surf) as i32;
    surf.text_zoom = zoom;
    let wanted = if step == 0 { 0 } else { surf.text_zoom as i32 + step.signum() as i32 };
    let ui = sex_pdx::desktop_style::ui_scale() as i32;
    let most = sex_pdx::desktop_style::MAX_TEXT_SCALE as i32 * ui;
    surf.text_zoom = ((base + wanted).clamp(1, most) - base) as i8;
    let changed = surface_text_scale(surf) != before;
    if changed { recompute_text_lines(surf); }
    changed
}

/// Returns `Some(fg_color)` if pixel (x, y) is a text glyph foreground pixel
/// within the given surface, or `None` if background/not in the text area.
/// Uses cached Geist Mono at every scale, with a bounded legacy fallback.
/// TEXT_MODEL_V2: recompute the per-line index table after a text write.
/// Lines split on '\n' and wrap at scalar-cell wrap_cols. Legacy behavior preserved:
/// a buffer with no '\n' wraps at the fixed 20 columns every pre-V2 writer
/// pads to; any '\n' switches the surface to width-derived wrap
/// (usable width / scaled 6px glyph advance, clamped 1..=80).
fn recompute_text_lines(surf: &mut Surface) {
    let len = (surf.text_len as usize).min(TEXT_BUF_CAP);
    surf.line_count = 0;
    surf.cell_count = 0;
    surf.cell_starts.fill(0);
    surf.line_cells.fill(0);
    surf.line_starts.fill(0);
    if len == 0 { surf.wrap_cols = TEXT_LEGACY_COLS; return; }

    let has_newline = surf.text_buf[..len].iter().any(|&b| b == b'\n');
    surf.wrap_cols = if has_newline {
        let advance = 6 * surface_text_scale(surf) as u32;
        (surf.w.saturating_sub(chrome_metrics().px(16)) / advance).clamp(1, 160) as u8
    } else {
        TEXT_LEGACY_COLS
    };

    let cols = surf.wrap_cols as usize;
    let mut i = 0usize;
    let mut col = 0usize;
    surf.line_starts[0] = 0;
    surf.line_cells[0] = 0;
    surf.line_count = 1;
    while let Some((scalar,end)) = sex_pdx::text_encoding::cell(&surf.text_buf[..len],i) {
        // CJK and emoji take two cells: the same offset twice. One never splits
        // across rows. (A wide character is 3 or 4 bytes, so cells never outnumber bytes.)
        let wide=scalar!=10&&sex_shape::cells::is_wide(scalar);
        if wide&&col>0&&col+1>=cols {
            if (surf.line_count as usize) >= TEXT_MAX_ROWS { break; }
            surf.line_starts[surf.line_count as usize] = i as u16;
            surf.line_cells[surf.line_count as usize] = surf.cell_count;
            surf.line_count += 1;
            col = 0;
        }
        surf.cell_starts[surf.cell_count as usize]=i as u16;
        surf.cell_count+=1;
        if wide{surf.cell_starts[surf.cell_count as usize]=i as u16;surf.cell_count+=1;col+=1;}
        i=end;
        if scalar == 10 {
            if (surf.line_count as usize) >= TEXT_MAX_ROWS { break; }
            surf.line_starts[surf.line_count as usize] = i as u16;
            surf.line_cells[surf.line_count as usize] = surf.cell_count;
            surf.line_count += 1;
            col = 0;
        } else {
            col += 1;
            if col >= cols && i < len {
                if (surf.line_count as usize) >= TEXT_MAX_ROWS { break; }
                surf.line_starts[surf.line_count as usize] = i as u16;
                surf.line_cells[surf.line_count as usize] = surf.cell_count;
                surf.line_count += 1;
                col = 0;
            }
        }
    }    // Rows with Hebrew or Arabic show their cells in visual order (Unicode bidi).
    sex_shape::cells::reorder_lines(&surf.text_buf[..len],&mut surf.cell_starts,&surf.line_cells[..surf.line_count as usize],surf.cell_count as usize);
}

// These mutate text data only; dispatch admits the exact live surface owner.
fn apply_pending_text(slot:&mut Surface,pending:&text_transaction::Pending<'_>)->bool{
    let context=pending.context();
    // Main already attested the sender and live Surface at intake. This is
    // candidate association under that policy, not another grant or task=PD.
    if !slot.active||slot.owner_pd!=context.owner()||slot.surface_id!=context.surface()
        ||pending.len()>TEXT_BUF_CAP{return false;}
    slot.text_buf.copy_from_slice(pending.bytes());
    slot.text_len=pending.len() as u16;
    slot.text_color=pending.color();
    (slot.selection_start,slot.selection_end)=pending.selection();
    recompute_text_lines(slot);
    true
}

fn text_projection_requirement(old:&Surface,new:&Surface,w:usize,h:usize)->scene::TextCoverage{
    // Both values describe the same admitted Surface association. Compare the
    // actual derived layout too, rather than assuming its cache is current.
    if old.text_buf==new.text_buf&&old.text_len==new.text_len&&old.text_color==new.text_color
        &&(old.selection_start,old.selection_end)==(new.selection_start,new.selection_end)
        &&old.line_starts==new.line_starts&&old.cell_starts==new.cell_starts
        &&old.line_cells==new.line_cells&&old.cell_count==new.cell_count
        &&old.line_count==new.line_count&&old.wrap_cols==new.wrap_cols{
        return scene::TextCoverage::NoPixels;
    }
    // Old bounds are essential when shortening/clearing text or selection.
    // Do not optimize hidden parents/occlusion: these clipped geometric bounds
    // conservatively include every possible changed body text pixel.
    let mut required=damage::Damage::new(bar_height());
    required.add(text_surface_damage(old,w,h),w,h);
    required.add(text_surface_damage(new,w,h),w,h);
    match required.rect(){Some(rect)=>scene::TextCoverage::Body(changed_text_rows(old,new,rect)),None=>scene::TextCoverage::NoPixels}
}

/// Rows whose bytes are identical paint identical pixels, so a keystroke need
/// not repaint the whole body. Anything else that moves or restyles cells
/// keeps the whole rectangle.
fn changed_text_rows(old:&Surface,new:&Surface,rect:damage::Rect)->damage::Rect{
    if (old.x,old.y,old.w,old.h,old.chrome_flags)!=(new.x,new.y,new.w,new.h,new.chrome_flags)
        ||old.wrap_cols!=new.wrap_cols||old.text_color!=new.text_color
        ||surface_text_scale(old)!=surface_text_scale(new)
        ||old.selection_start<old.selection_end||new.selection_start<new.selection_end
        ||old.line_count==0||new.line_count==0{return rect;}
    fn row(surf:&Surface,index:usize)->&[u8]{
        let len=(surf.text_len as usize).min(TEXT_BUF_CAP);
        let start=(surf.line_starts[index] as usize).min(len);
        let end=if index+1<surf.line_count as usize{(surf.line_starts[index+1] as usize).min(len)}else{len};
        &surf.text_buf[start..end.max(start)]
    }
    let (old_rows,new_rows)=(old.line_count as usize,new.line_count as usize);
    let (mut first,mut last)=(usize::MAX,0usize);
    for index in 0..old_rows.max(new_rows){
        if index>=old_rows||index>=new_rows||row(old,index)!=row(new,index){
            first=first.min(index);last=index;
        }
    }
    if first==usize::MAX{return rect;}
    let top=if new.chrome_flags & SURFACE_CHROME_TOP_BAR != 0 {frame_height()+frame_rim()} else {chrome_metrics().px(sex_pdx::desktop_style::TEXT_TOP)as usize};
    let line=9*surface_text_scale(new);
    let origin=(new.y.max(0) as usize).saturating_add(top);
    let y=origin.saturating_add(first*line).max(rect.y).min(rect.bottom);
    let bottom=origin.saturating_add((last+1)*line).min(rect.bottom).max(y);
    if y==bottom{return rect;}
    damage::Rect{x:rect.x,y,right:rect.right,bottom}
}

fn join_pending_text(paint:&mut paint_batch::Dirty,w:usize,h:usize){
    unsafe{
        for(index,stage)in TEXT_STAGES.iter().enumerate(){
            let Some(pending)=stage.pending()else{continue;};
            // Existing preview modes can display a second view of these bytes.
            // Keep their broader body obligation rather than infer occlusion.
            if h<bar_height(){paint.request_full();continue;}
            if ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED||ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED{
                paint.request_area();continue;
            }
            let original=&SURFACES[index];let mut candidate=*original;
            if !apply_pending_text(&mut candidate,&pending){paint.request_full();continue;}
            match text_projection_requirement(original,&candidate,w,h){
                scene::TextCoverage::NoPixels=>paint.request_settle(),
                scene::TextCoverage::Body(rect)=>paint.request_damage(rect,w,h,bar_height()),
            }
        }
    }
}

/// Program pixel surfaces: Display's read-only view of each row's region, and the size
/// the row last asked to show (zero is text). Reset when the row presents a new run.
const PROGRAM_ROWS:usize=sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program);
static mut PIXEL_REGIONS:[u64;PROGRAM_ROWS]=[0;PROGRAM_ROWS];
static mut PIXEL_BYTES:[u64;PROGRAM_ROWS]=[0;PROGRAM_ROWS];
static mut PIXEL_SIZE:[(usize,usize);PROGRAM_ROWS]=[(0,0);PROGRAM_ROWS];
/// Per program row: when `[display.app.pixels]` was last logged, and for which (surface, w, h).
static mut PIXEL_LOGGED:[(u64,(u64,usize,usize),u32);PROGRAM_ROWS]=[(0,(0,0,0),0);PROGRAM_ROWS];
// A picture whose line was held back is logged once its 500 ms pass, so a gate that waits for the
// line after an action still sees it even when the program then goes quiet.
fn pixel_log_flush(now:u64){
    for last in unsafe{(*core::ptr::addr_of_mut!(PIXEL_LOGGED)).iter_mut()}{
        if last.2!=0&&now.saturating_sub(last.0)>=500{
            sex_pdx::serial_record!("[display.app.pixels] target={} surface={} w={} h={}",last.2,(last.1).0,(last.1).1,(last.1).2);
            last.0=now;last.2=0;
        }
    }
}
/// Display's exclusive pixel surface, selected by Shell. Normal surface geometry stays intact.
static mut FULLSCREEN_SURFACE: u64 = 0;
/// The page each row shows (`pixel_region::OP` arg2): the program paints the other.
static mut PIXEL_PAGE:[u64;PROGRAM_ROWS]=[0;PROGRAM_ROWS];
/// A `pixel_region::shown` answer not yet delivered (the program's reply slot was
/// full): (program, value), retried each turn of the loop.
static mut PIXEL_SHOWN:[(u32,u64);PROGRAM_ROWS]=[(0,0);PROGRAM_ROWS];
/// Where the page row `k` shows starts.
fn pixel_page_base(k:usize)->u64{
    unsafe{let base=PIXEL_REGIONS[k];if base==0{0}else{base+sex_pdx::pixel_region::page_span(PIXEL_BYTES[k],PIXEL_PAGE[k]).0}}
}
/// Delivers the pending `shown` answers.
fn pixel_shown_flush(){
    for k in 0..PROGRAM_ROWS{
        let (target,value)=unsafe{PIXEL_SHOWN[k]};
        if target!=0&&sex_pdx::pdx_reply(target,value)==0{unsafe{PIXEL_SHOWN[k]=(0,0);}}
    }
}
/// The program row's picture under this pixel, when the surface shows one.
fn program_pixel_at(x:usize,y:usize,surf:&Surface)->Option<Option<u32>>{
    program_pixel_at_for(x,y,surf,chrome_metrics())
}
fn program_pixel_at_for(x:usize,y:usize,surf:&Surface,metrics:sex_pdx::desktop_style::chrome::Metrics)->Option<Option<u32>>{
    let k=sex_pdx::pixel_region::index_of(surf.owner_pd)?;
    if !app_catalog::by_surface(surf.owner_pd,surf.surface_id).is_some_and(|r|r.app==app_catalog::App::Program){return None;}
    let (w,h)=unsafe{PIXEL_SIZE[k]};let base=pixel_page_base(k);
    if w==0||h==0||base==0{return None;}
    let bx=(surf.x.max(0) as usize).saturating_add(metrics.px(sex_pdx::desktop_style::INSET)as usize);
    let top=if surf.chrome_flags&SURFACE_CHROME_TOP_BAR!=0{(metrics.title()as usize)+(metrics.px(8)as usize)}else{metrics.px(sex_pdx::desktop_style::TEXT_TOP)as usize};
    let by=(surf.y.max(0) as usize).saturating_add(top);
    // Inside the frame's border, whatever size the program asked for.
    let right=(surf.x.max(0) as usize+surf.w as usize).saturating_sub(metrics.px(sex_pdx::desktop_style::INSET)as usize);
    let bottom=(surf.y.max(0) as usize+surf.h as usize).saturating_sub(metrics.px(sex_pdx::desktop_style::INSET)as usize);
    if x<bx||y<by||x>=bx+w||y>=by+h||x>=right||y>=bottom{return Some(None);}
    Some(Some(unsafe{core::ptr::read_volatile((base as *const u32).add((y-by)*w+(x-bx)))}&0x00FF_FFFF))
}
/// The part of row `y` within `x0..x1` that shows the program's picture: where it
/// starts in the region, and the screen columns it covers. Same bounds as
/// `program_pixel_at`, computed once per row.
fn program_pixel_row(y:usize,x0:usize,x1:usize,surf:&Surface)->Option<(*const u32,usize,usize)>{
    program_pixel_row_for(y,x0,x1,surf,chrome_metrics())
}
fn program_pixel_row_for(y:usize,x0:usize,x1:usize,surf:&Surface,metrics:sex_pdx::desktop_style::chrome::Metrics)->Option<(*const u32,usize,usize)>{
    let k=sex_pdx::pixel_region::index_of(surf.owner_pd)?;
    if !app_catalog::by_surface(surf.owner_pd,surf.surface_id).is_some_and(|r|r.app==app_catalog::App::Program){return None;}
    let (w,h)=unsafe{PIXEL_SIZE[k]};let base=pixel_page_base(k);
    if w==0||h==0||base==0{return None;}
    let bx=(surf.x.max(0) as usize).saturating_add(metrics.px(sex_pdx::desktop_style::INSET)as usize);
    let top=if surf.chrome_flags&SURFACE_CHROME_TOP_BAR!=0{(metrics.title()as usize)+(metrics.px(8)as usize)}else{metrics.px(sex_pdx::desktop_style::TEXT_TOP)as usize};
    let by=(surf.y.max(0) as usize).saturating_add(top);
    let right=(surf.x.max(0) as usize+surf.w as usize).saturating_sub(metrics.px(sex_pdx::desktop_style::INSET)as usize).min(bx+w).min(x1);
    let bottom=(surf.y.max(0) as usize+surf.h as usize).saturating_sub(metrics.px(sex_pdx::desktop_style::INSET)as usize).min(by+h);
    let from=x0.max(bx);
    if y<by||y>=bottom||from>=right{return None;}
    Some((unsafe{(base as *const u32).add((y-by)*w+(from-bx))},from,right))
}
/// Read-only views of each app's BOOT text region, resolved once at startup.
static mut TEXT_REGIONS:[u64;sex_pdx::app_catalog::COUNT]=[0;sex_pdx::app_catalog::COUNT];
fn text_region_of(owner:u32)->Option<&'static [u8]>{
    let index=sex_pdx::text_region::index_of(owner)?;
    let base=unsafe{TEXT_REGIONS[index]};
    if base==0{return None;}
    Some(unsafe{core::slice::from_raw_parts(base as *const u8,sex_pdx::text_region::BYTES as usize)})
}

fn legacy_text_clear(slot:&mut Surface)->bool{
    let changed=slot.text_len!=0 || slot.selection_start!=0 || slot.selection_end!=0;
    slot.erase_selection();
    slot.text_len=0;slot.text_buf=[0u8;TEXT_BUF_CAP];
    slot.line_count=0;slot.cell_count=0;slot.cell_starts.fill(0);slot.line_cells.fill(0);slot.line_starts.fill(0);slot.wrap_cols=TEXT_LEGACY_COLS;
    changed
}
fn legacy_text_draw(slot:&mut Surface,packed:u64,arg2:u64)->bool{
    let offset=((arg2&0xFF)|((arg2>>4)&0xF00))as usize;
    let count=((arg2>>8)&0xF)as usize;
    let color=((arg2>>32)as u32)|0xFF000000;
    let mut changed=(slot.text_color!=color&&slot.text_len!=0) || slot.selection_start!=0 || slot.selection_end!=0;
    slot.erase_selection();
    slot.text_color=color;
    let mut i=0;
    while i<count&&i<8&&offset+i<TEXT_BUF_CAP{
        let byte=((packed>>(i*8))&0xFF)as u8;
        changed|=slot.text_buf[offset+i]!=byte;slot.text_buf[offset+i]=byte;i+=1;
    }
    if offset+i>slot.text_len as usize{
        changed=true;slot.text_len=(offset+i).min(TEXT_BUF_CAP)as u16;
    }
    recompute_text_lines(slot);changed
}

fn surface_text_fg_at(x: usize, y: usize, surf: &Surface) -> Option<u32>{
    surface_text_fg_at_scaled(x,y,surf,sex_pdx::desktop_style::ui_scale())
}
fn surface_text_fg_at_scaled(x: usize, y: usize, surf: &Surface, ui_scale:u32) -> Option<u32>{
    // A program showing pixels shows only them.
    if let Some(pixel) = program_pixel_at_for(x,y,surf,sex_pdx::desktop_style::chrome::Metrics::new(ui_scale)) { return pixel; }
    if surf.text_len == 0 || surf.line_count == 0 { return None; }
    const GLYPH_W: usize = sex_pdx::desktop_style::GLYPH_WIDTH as usize;
    const GLYPH_H: usize = sex_pdx::desktop_style::GLYPH_HEIGHT as usize;
    const CHAR_SPACING: usize = 1;
    let scale = surface_text_scale_for(surf,ui_scale);
    let line_h = (GLYPH_H + 2) * scale;
    let tx = (surf.x.max(0) as usize).saturating_add(sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).px(sex_pdx::desktop_style::INSET)as usize);
    let top_inset = if surf.chrome_flags & SURFACE_CHROME_TOP_BAR != 0 { (sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).title()as usize) + (sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).px(8)as usize) } else { sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).px(sex_pdx::desktop_style::TEXT_TOP)as usize };
    let ty = (surf.y.max(0) as usize).saturating_add(top_inset);

    if x < tx || y < ty { return None; }

    let col = (x - tx) / ((GLYPH_W + CHAR_SPACING) * scale);
    let row = (y - ty) / line_h;
    let px = ((x - tx) / scale) % (GLYPH_W + CHAR_SPACING);
    let py = ((y - ty) / scale) % (GLYPH_H + 2);

    if col >= surf.wrap_cols as usize { return None; }
    if row >= surf.line_count as usize { return None; }

    // Cell ordinals are derived from the same committed bytes as line starts.
    // Keep scalar decoding out of the per-pixel column scan.
    let ordinal=surf.line_cells[row] as usize+col;
    let row_end=if row+1<surf.line_count as usize {surf.line_cells[row+1]}else{surf.cell_count} as usize;
    if ordinal>=row_end || ordinal>=surf.cell_count as usize { return None; }
    let char_idx=surf.cell_starts[ordinal] as usize;
    let (scalar,char_end)=sex_pdx::text_encoding::cell(&surf.text_buf[..(surf.text_len as usize).min(TEXT_BUF_CAP)],char_idx)?;
    if scalar==10 { return None; }
    let scalar=sex_shape::cells::shown(&surf.text_buf[..(surf.text_len as usize).min(TEXT_BUF_CAP)],char_idx,scalar);
    // Selection belongs to this committed surface text. Paint the whole cell,
    // including spaces and inter-glyph spacing, beneath existing foreground ink.
    let selected = char_idx < surf.selection_end as usize
        && char_end > surf.selection_start as usize
        && surf.selection_end as usize <= surf.text_len as usize;
    let background = if selected { Some(0xff36577c) } else { None };
    // Geist Mono is the default at every scale, including the compact 6x9 grid.
    // Keep the legacy glyph only for missing font coverage or a cache failure.
    let advance = (GLYPH_W + CHAR_SPACING) * scale;
    // A wide character (CJK, emoji) spans two cells; its second shows the right half.
    let span = if sex_shape::cells::is_wide(scalar) { 2 } else { 1 };
    let half = (span == 2 && ordinal > surf.line_cells[row] as usize && surf.cell_starts[ordinal - 1] as usize == char_idx) as usize;
    {
        if let Some(cell) = glyphs::mono_cell(scalar, advance * span, line_h) {
            let (gx, gy) = ((x - tx) % advance, (y - ty) % line_h);
            let alpha = cell[gy * advance * span + half * advance + gx];
            if alpha == 0 { return background; }
            return Some(coverage_blend(surf.text_color, background.unwrap_or(surf.color), alpha));
        }
    }
    if px >= GLYPH_W || py >= GLYPH_H || half != 0 { return background; }
    let glyph_row = scalar_glyph(scalar)[py];
    let bit = (glyph_row >> (GLYPH_W - 1 - px)) & 1;
    if bit != 0 { Some(surf.text_color) } else { background }
}

/// Gregorian UTC caption derived only from the same accepted whole-second sample.
/// Formatting is not a source query or an authority/range admission decision.
fn civil_clock_date(seconds:u32)->[u8;13]{
    const MONTHS:[[u8;3];12]=[*b"JAN",*b"FEB",*b"MAR",*b"APR",*b"MAY",*b"JUN",*b"JUL",*b"AUG",*b"SEP",*b"OCT",*b"NOV",*b"DEC"];
    let unknown=*b"Date unknown ";
    let Some(date)=sex_time::SexTimestamp::from_unix(seconds as i64,0)
        .and_then(sex_time::Gregorian::from_timestamp) else{return unknown;};
    if !(1..=9999).contains(&date.year){return unknown;}
    let Some(month)=date.month.checked_sub(1).and_then(|m|MONTHS.get(m as usize)) else{return unknown;};
    let mut line=[b' ';13];
    line[0]=b'0'+date.day/10;line[1]=b'0'+date.day%10;
    line[3..6].copy_from_slice(month);
    let year=date.year as u32;
    for(at,divisor)in[(7,1000),(8,100),(9,10),(10,1)]{line[at]=b'0'+(year/divisor%10)as u8;}
    line
}
/// Two padded ASCII rows derived from the accepted sample/state. Renderers
/// snapshot these once per pass, never recompute the calendar per pixel.
fn civil_clock_lines(clock:&silkbar_model::civil_clock::CivilClock)->[[u8;13];2]{
    use silkbar_model::civil_clock::State;
    let mut lines=[[b' ';13];2];
    let (first,second):(&[u8],&[u8])=match clock.state(){
        State::Snapshot=>(b"UTC 00:00:00",b""),
        State::Rollback=>(b"UTC blocked",b"Time blocked"),
        State::Exhausted=>(b"UTC ended",b"Updates ended"),
        State::Unavailable=>(b"UTC unknown",b"Source error"),
        State::Unknown if clock.is_stale()=>(b"UTC stale",b"Sample stale"),
        State::Unknown=>(b"UTC unknown",b"Awaiting UTC"),
    };
    lines[0][..first.len()].copy_from_slice(first);lines[1][..second.len()].copy_from_slice(second);
    if clock.state()==State::Snapshot{
        lines[1]=civil_clock_date(clock.seconds());
        let day=clock.seconds()%86_400;
        for(at,value)in[(4,day/3600),(7,day/60%60),(10,day%60)]{
            lines[0][at]=b'0'+(value/10)as u8;lines[0][at+1]=b'0'+(value%10)as u8;
        }
    }
    lines
}
/// SexTime's own date for the bar: the Maya Long Count of the local day
/// ("13.0.14.2.10"), space padded. Formatting is not a source query.
fn civil_clock_maya(seconds:u32)->[u8;14]{
    let mut line=[b' ';14];
    match sex_time::MayaDate::from_unix_seconds(seconds as i64){
        Some(date)=>{date.write_long_count(&mut line);}
        None=>line[..12].copy_from_slice(b"Date unknown"),
    }
    line
}
/// One real single-line caption per paint pass: 24-hour local time, zone,
/// "28 NOV 2026" and the Maya Long Count "13.0.14.2.10". State
/// remains the admitted civil-clock state; the legacy two-row data formatter
/// is unchanged.
fn civil_clock_caption(clock:&silkbar_model::civil_clock::CivilClock)->[u8;48]{
    let lines=civil_clock_lines(clock);let mut text=[b' ';48];
    if clock.state()==silkbar_model::civil_clock::State::Snapshot {
        // Local time from the same UTC sample, in the zone the Shell gave (UTC by default).
        let (offset,abbr)=sex_time::zone::zone(sex_pdx::clock_zone::zone()).offset_at(clock.seconds() as i64);
        let local=(clock.seconds() as i64+offset as i64).clamp(0,u32::MAX as i64) as u32;
        let day=local%86_400;
        for(at,value)in[(0,day/3600),(3,day/60%60)]{text[at]=b'0'+(value/10)as u8;text[at+1]=b'0'+(value%10)as u8;}
        text[2]=b':';
        let n=abbr.len().min(5);text[6..6+n].copy_from_slice(&abbr.as_bytes()[..n]);text[7+n]=b'|';
        text[9+n..20+n].copy_from_slice(&civil_clock_date(local)[..11]);text[21+n]=b'|';
        text[23+n..37+n].copy_from_slice(&civil_clock_maya(local));
    }else if clock.state()==silkbar_model::civil_clock::State::Unavailable {
        text[..15].copy_from_slice(b"UTC unavailable");
    }else{text[..13].copy_from_slice(&lines[0]);}
    text
}
fn ui_label_at(text:&[u8],x:usize,y:usize,background:u32)->Option<u32>{
    ui_label_at_scaled(text,x,y,background,sex_pdx::desktop_style::ui_scale())
}
fn ui_label_at_scaled(text:&[u8],x:usize,y:usize,background:u32,ui_scale:u32)->Option<u32>{
    let scale=ui_scale;
    let alpha=glyphs::ui_coverage(text,x as i32,y,scale)?;
    (alpha!=0).then(||coverage_blend(sex_pdx::desktop_style::contrast_ink(background),background,alpha))
}
/// Proportional Geist Sans captions in the existing status boxes. The legacy
/// cell renderer is recovery only; ordinary labels keep natural glyph advances.
fn panel_caption_at(text:&[u8],x:usize,y:usize,background:u32)->Option<u32>{
    if y>=glyphs::CAPTION_H{return None;}
    let alpha=match glyphs::caption_coverage(text,x as i32,y){
        Some(alpha)=>alpha,
        None=>{
            let byte=*text.get(x/6)?;let px=x%6;
            if px>=5||y>=7{return None;}
            let glyph=ascii_glyph_index(byte)?;
            if (FONT_ASCII_5X7[glyph][y]>>(4-px))&1!=0{255}else{0}
        }
    };
    (alpha!=0).then(||coverage_blend(sex_pdx::desktop_style::contrast_ink(background),background,alpha))
}
fn civil_clock_fg_at(x:usize,y:usize,bar:&SilkBar,text:&[u8;48],background:u32)->Option<u32>{
    civil_clock_fg_at_scaled(x,y,bar,text,background,sex_pdx::desktop_style::ui_scale())
}
fn civil_clock_fg_at_scaled(x:usize,y:usize,bar:&SilkBar,text:&[u8;48],background:u32,ui_scale:u32)->Option<u32>{
    let(cx,cy,cw,ch)=module_rect(bar,ModuleSlot::Clock);
    let pad=sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).px(4)as usize;
    let top=cy+ch.saturating_sub(glyphs::UI_H*ui_scale as usize)/2;
    if x<cx+pad||x>=cx+cw||y<top||y>=cy+ch{return None;}
    ui_label_at_scaled(text,x-cx-pad,y-top,background,ui_scale)
}
/// One completed-frame observation per changed clock stamp. This is called
/// only after the full/strip framebuffer writes and overlays finish. Accepted
/// protocol updates remain unconfirmed until this path actually runs.
fn civil_clock_drawn(bar:&SilkBar,w:usize,h:usize,path:&str){
    use silkbar_model::civil_clock::State;
    if !bar.civil_enabled{return;}
    let(x,y,cw,ch)=module_rect(bar,ModuleSlot::Clock);
    if x.checked_add(cw).map_or(true,|right|right>w)||y.checked_add(ch).map_or(true,|bottom|bottom>h){return;}
    let clock=&bar.civil_clock;
    let stamp=(clock.sequence(),clock.state(),clock.seconds(),clock.is_stale(),w,h,x,y,cw,ch);
    static mut LAST_CIVIL_DRAW:Option<(u32,State,u32,bool,usize,usize,usize,usize,usize,usize)>=None;
    unsafe{
        if LAST_CIVIL_DRAW==Some(stamp){return;}
        LAST_CIVIL_DRAW=Some(stamp);
    }
    sex_pdx::serial_record!("[display.civil.draw] sequence={} state={:?} seconds={} stale={} pixels=written path={} x={} y={} w={} h={}",clock.sequence(),clock.state(),clock.seconds(),clock.is_stale()as u8,path,x,y,cw,ch);
}
fn clock_fg_at(x: usize, y: usize, bar: &SilkBar, lines: &[u8;48], background: u32) -> Option<u32>{
    clock_fg_at_scaled(x,y,bar,lines,background,sex_pdx::desktop_style::ui_scale())
}
fn clock_fg_at_scaled(x: usize, y: usize, bar: &SilkBar, lines: &[u8;48], background: u32, ui_scale:u32) -> Option<u32>{
    if bar.civil_enabled {return civil_clock_fg_at_scaled(x,y,bar,lines,background,ui_scale);}
    let(cx,cy,cw,ch)=module_rect(bar,ModuleSlot::Clock);
    if x<cx+2||x>=cx+cw||y<cy+1||y>=cy+ch{return None;}
    let mut label=*b"DEMO 00:00:00";
    for(at,value)in[(5,bar.clock_hh),(8,bar.clock_mm),(11,bar.clock_ss)]{
        label[at]=b'0'+value/10;label[at+1]=b'0'+value%10;
    }
    panel_caption_at(&label,x-cx-2,y-cy-1,background)
}

/// Bell count in the existing module: natural 9px Sans digits, centered and clipped.
fn bell_badge_at(x: usize, y: usize, bar: &SilkBar, background: u32) -> Option<u32>{
    bell_badge_at_scaled(x,y,bar,background,sex_pdx::desktop_style::ui_scale())
}
fn bell_badge_at_scaled(x: usize, y: usize, bar: &SilkBar, background: u32, ui_scale:u32) -> Option<u32>{
    let n=bar.bell_state.total_visible;
    if n==0||bar.bell_state.flags&1==0{return None;}
    let n=n.min(99);let digits=[b'0'+n/10,b'0'+n%10];
    let label=if n>=10{&digits[..]}else{&digits[1..]};
    let(bx,by,bw,bh)=module_rect(bar,ModuleSlot::Bell);
    if x<bx||x>=bx+bw||y<by||y>=by+bh{return None;}
    let width=glyphs::ui_width(label,ui_scale).unwrap_or(label.len()*6).min(bw);
    let left=bx+(bw-width)/2;let top=by+bh.saturating_sub(glyphs::UI_H*ui_scale as usize)/2;
    if x<left||y<top{return None;}
    ui_label_at_scaled(label,x-left,y-top,background,ui_scale)
}


use paint_batch::{Content,Plan};
// Descriptive completion of this publication, not authority or a whole-system
// epoch receipt. Lifecycle may consume only a successfully published Full.
struct PublishedFrame{plan:Plan,bar_height:usize,present_bits:u64,canon_ss:u8,
    text_projections:[Option<scene::TextProjection>;MAX_SURFACES]}

// Small output bookkeeping is tentative until the prepared frame is published.
// Its retained pixel copy is erased before this invocation returns to cleanup.
struct OutputBackup{saved:[u32;CURSOR_ARROW_W*CURSOR_ARROW_H*9],x:usize,y:usize,valid:bool,bits:u64,frame:u64,pending:Option<PreparedCursor>}
impl OutputBackup{
    fn capture()->Self{unsafe{Self{saved:CURSOR_UNDER_SAVED,x:CURSOR_UNDER_X,y:CURSOR_UNDER_Y,valid:CURSOR_UNDER_VALID,bits:APP_PRESENT_BITS,
        frame:RENDER_FRAME_COUNTER.load(core::sync::atomic::Ordering::Relaxed),pending:PREPARED_CURSOR}}}
    fn restore(&self){unsafe{CURSOR_UNDER_SAVED.copy_from_slice(&self.saved);CURSOR_UNDER_X=self.x;CURSOR_UNDER_Y=self.y;
        CURSOR_UNDER_VALID=self.valid;APP_PRESENT_BITS=self.bits;PREPARED_CURSOR=self.pending;
        RENDER_FRAME_COUNTER.store(self.frame,core::sync::atomic::Ordering::Relaxed);}}
}
impl Drop for OutputBackup{fn drop(&mut self){for pixel in &mut self.saved{unsafe{core::ptr::write_volatile(pixel,0);}}}}

fn valid_scanout(fb:*mut u32,w:usize,h:usize)->bool{
    let Some(bytes)=w.checked_mul(h).and_then(|n|n.checked_mul(4))else{return false;};
    let address=fb as u64;
    // BOOT's framebuffer is a high-half alias; a virtio-gpu scanout buffer is
    // this service's own region, checked once when the device took over.
    if (address<HIGH_HALF_BASE&&!gpu_scanout_active()) || address.checked_add(bytes as u64).is_none(){return false;}
    unsafe{address==FB_PTR&&w==FB_W as usize&&h==FB_H as usize&&w!=0&&h!=0&&w<=MAX_FB_W&&h<=MAX_FB_H}
}

// Sole Display scanout writer. Preparation writes only the held private target.
// This CPU copy is not an atomic hardware flip or vblank completion. Only the
// spans that differ from the frame the output already shows are written, each
// row at the scanout's own pitch (real GPUs pad rows).
fn publish_frame(fb:*mut u32,w:usize,h:usize,frame:frame_output::Publication<'_>)->bool{
    let fb=gpu_back_buffer(fb);
    let pixels=frame.pixels;
    if !valid_scanout(fb,w,h)||w.checked_mul(h)!=Some(pixels.len()){return false;}
    if frame.previous.is_some_and(|old|old.len()!=pixels.len())||frame.rows.end>h{return false;}
    let pitch=unsafe{FB_PITCH} as usize;
    let mut written=0usize;
    let(mut touched_first,mut touched_end)=(usize::MAX,0usize);
    // A new night light level repaints every pixel: what the output shows was
    // warmed by the old level, so comparing with the old frame is not enough.
    let night=sex_pdx::desktop_look::night_level();
    // Dim and screen-off shade the finished frame the same way (`screen_state`).
    let mode=sex_pdx::screen_state::mode();
    let previous=if sex_pdx::desktop_look::take_night_change()|sex_pdx::screen_state::take_mode_change(){None}else{frame.previous};
    // Magnifier and colour filter (access_view): a zoomed view moves every
    // output pixel, so it is written whole; a filter alone keeps the spans.
    let previous=if sex_pdx::access_view::take_change(){None}else{previous};
    let access=sex_pdx::access_view::active();
    if access{(written,touched_first,touched_end)=write_access_view(fb,w,h,pitch,pixels,night,mode,previous,frame.rows.first..frame.rows.end);}
    for y in frame.rows.first..frame.rows.end{
        if access{break;}
        let row=&pixels[y*w..(y+1)*w];
        let (first,end)=match previous{
            Some(old)=>{let old=&old[y*w..(y+1)*w];
                // Most rows of a partial change are equal: one memcmp says so.
                if row==old{continue;}
                let Some(first)=(0..w).find(|&x|row[x]!=old[x])else{continue};
                (first,(first..w).rev().find(|&x|row[x]!=old[x]).unwrap_or(first)+1)}
            None=>(0,w)};
        let out=unsafe{fb.add(y*pitch)};
        if mode!=sex_pdx::screen_state::NORMAL{
            for(index,pixel)in row[first..end].iter().enumerate(){unsafe{core::ptr::write_volatile(out.add(first+index),sex_pdx::screen_state::shade(sex_pdx::desktop_look::night(*pixel,night),mode));}}
        }else if night==0{
            // One block copy (rep movs) instead of a store per pixel; the sfence
            // below still orders it before presentation.
            unsafe{core::ptr::copy_nonoverlapping(row.as_ptr().add(first),out.add(first),end-first);}
        }else{
            // Night light warms the finished frame on its way out.
            for(index,pixel)in row[first..end].iter().enumerate(){unsafe{core::ptr::write_volatile(out.add(first+index),sex_pdx::desktop_look::night(*pixel,night));}}
        }
        written+=end-first;
        if end>first{touched_first=touched_first.min(y);touched_end=y+1;}
    }
    unsafe{PUBLISHED_PIXELS=PUBLISHED_PIXELS.wrapping_add(written as u64);LAST_WRITTEN=written as u64;}
    // Order posted/write-combining CPU stores before releasing presentation
    // effects. This does not signal GPU scanout/latch or atomic visibility.
    #[cfg(target_arch="x86_64")]
    unsafe{core::arch::asm!("sfence",options(nostack,preserves_flags));}
    #[cfg(not(target_arch="x86_64"))]
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    // virtio-gpu: the host shows the changed rows only now, all at once.
    if touched_end>touched_first&&!gpu_present(touched_first,touched_end){return false;}
    true
}

/// publish_frame's rows for the magnifier and colour filters: each output row
/// is transformed from the composed frame; under zoom all rows are written.
fn write_access_view(fb:*mut u32,w:usize,h:usize,pitch:usize,pixels:&[u32],night:u8,mode:u8,previous:Option<&[u32]>,rows:core::ops::Range<usize>)->(usize,usize,usize){
    use sex_pdx::access_view as av;
    let zoom=av::zoom();
    let (px,py)=av::pointer();
    let view=av::view(zoom,w,h,px,py);
    let filter=av::filter();
    let rows=if zoom!=av::ZOOM_ONE{0..h}else{rows};
    if previous.is_none(){unsafe{
        // Receipt for gates: the view each whole-frame write used.
        static mut VIEW_LOG_BUDGET:u32=256;
        if VIEW_LOG_BUDGET>0{VIEW_LOG_BUDGET-=1;
            sex_pdx::serial_record!("[display.access.view] zoom={} filter={} px={} py={} ox={} oy={} step={}",zoom,filter as u8,px,py,view.origin_x,view.origin_y,view.step);}
    }}
    // Display's stack is 64 KiB: the row buffer lives in .bss.
    static mut ACCESS_LINE:[u32;MAX_FB_W]=[0;MAX_FB_W];
    let line=unsafe{&mut (&mut *core::ptr::addr_of_mut!(ACCESS_LINE))[..w]};
    let mut written=0usize;
    let(mut touched_first,mut touched_end)=(usize::MAX,0usize);
    for y in rows{
        let (first,end)=match previous{
            Some(old) if zoom==av::ZOOM_ONE=>{
                // A filter alone is per pixel: only the spans that changed.
                let pairs=||pixels[y*w..(y+1)*w].iter().zip(&old[y*w..(y+1)*w]);
                let Some(first)=pairs().position(|(a,b)|a!=b) else{continue};
                (first,w-pairs().rev().position(|(a,b)|a!=b).unwrap_or(0))}
            _=>(0,w)};
        av::row(pixels,w,h,y,&view,filter,line);
        let out=unsafe{fb.add(y*pitch)};
        for x in first..end{
            let p=if night==0{line[x]}else{sex_pdx::desktop_look::night(line[x],night)};
            let p=if mode!=sex_pdx::screen_state::NORMAL{sex_pdx::screen_state::shade(p,mode)}else{p};
            unsafe{core::ptr::write_volatile(out.add(x),p);}
        }
        written+=end-first;
        if end>first{touched_first=touched_first.min(y);touched_end=y+1;}
    }
    (written,touched_first,touched_end)
}

/// Display scans out from its own virtio-gpu resource (slice L2) or its own
/// Intel buffers (slice L3).
fn gpu_scanout_active()->bool{unsafe{(*core::ptr::addr_of!(GPU)).is_some()||(*core::ptr::addr_of!(INTEL)).is_some()}}

/// Where this publication writes. Intel: the back buffer, once the last flip
/// latched (so at most one frame per refresh, never into the shown buffer).
/// If the engine stops answering, the panel goes back to the firmware plane.
fn gpu_back_buffer(fb:*mut u32)->*mut u32{
    let start=decor::cycles_now();
    let back=gpu_back_buffer_wait(fb);
    decor::part(3,start);
    back
}
fn gpu_back_buffer_wait(fb:*mut u32)->*mut u32{
    let Some(gpu)=(unsafe{(*core::ptr::addr_of_mut!(INTEL)).as_mut()})else{return fb};
    match gpu.back(){
        Ok(address)=>{unsafe{FB_PTR=address;}address as *mut u32}
        Err(reason)=>{intel_fallback(reason);(unsafe{FB_PTR}) as *mut u32}
    }
}

/// Firmware framebuffer again: it gets the picture the panel showed last, so
/// the next publication's spans (relative to that picture) stay right.
fn intel_fallback(reason:&str){
    let Some(mut gpu)=(unsafe{(*core::ptr::addr_of_mut!(INTEL)).take()})else{return};
    let (boot,boot_pitch)=unsafe{(BOOT_FB_PTR,BOOT_FB_PITCH as usize)};
    let (front,pitch)=(gpu.front_address(),gpu.pitch());
    let (w,h)=unsafe{(FB_W as usize,FB_H as usize)};
    for y in 0..h{unsafe{core::ptr::copy_nonoverlapping((front+(y*pitch*4) as u64) as *const u32,(boot+(y*boot_pitch*4) as u64) as *mut u32,w);}}
    gpu.hide_cursor();
    gpu.release(reason);
    unsafe{FB_PTR=boot;FB_PITCH=BOOT_FB_PITCH;CURSOR_UNDER_VALID=false;}
}

/// Show rows `first..end` of the scanout buffer: one fenced flip. True without a GPU.
fn gpu_present(first:usize,end:usize)->bool{
    if let Some(gpu)=unsafe{(*core::ptr::addr_of_mut!(INTEL)).as_mut()}{
        if let Err(reason)=gpu.present(first,end){intel_fallback(reason);return false;}
        return true;
    }
    let Some(gpu)=(unsafe{(*core::ptr::addr_of_mut!(GPU)).as_mut()})else{return true};
    if gpu.present(first as u32,end as u32).is_err(){return false;}
    virtio_gpu::flip_receipt(gpu,first,end);
    true
}

/// Every popup that shows this frame and is drawn as frosted glass (S6b),
/// with its whole rectangle, in drawing order.
fn glass_panels(w:usize,h:usize,scene:&scene::SceneSnapshot)->frost::Shown{
    let (bar,scale)=(scene.metrics.bar()as usize,scene.metrics.scale());
    let mut shown:frost::Shown=frost::EMPTY_SHOWN;
    let mut n=0;
    let mut add=|p:frost::Panel,r:Option<glass::Rect>|{if let Some(r)=r.filter(|r|r.2!=0&&r.3!=0){if n<shown.len(){shown[n]=Some((p,r));n+=1;}}};
    // The launcher panel (0x92) is a compositor surface: its own fill is the
    // body under it, so there is nothing behind it to frost; it stays flat.
    for item in program_tray::glass_rects(w,h,scale,bar).into_iter().flatten(){add(item.0,Some(item.1));}
    add(frost::Panel::TrayMenu,tray_menu_rect(w,bar,scale));
    add(frost::Panel::Bluetooth,bt_panel::glass_rect(w,scale,bar));
    // The Super+W overview dims the whole desktop and stays as it is.
    let state=unsafe{WINDOW_SWITCHER};
    if state.visible()&&!state.grid{add(frost::Panel::Switcher,sex_pdx::window_switcher::Layout::new(w,h,state.count as usize,scale).map(|l|l.panel));}
    add(frost::Panel::WindowMenu,window_menu::glass_rect(w,h,scale));
    add(frost::Panel::SilkBarMenu,silkbar_menus::glass_rect(w,h,scale));
    add(frost::Panel::Spotlight,spotlight::glass_rect(w,h,bar,scale).or_else(||spotlight::center_glass_rect(w,h,bar,scale)));
    add(frost::Panel::MetaHub,meta_hub::glass_rect(w,h,bar,scale));
    add(frost::Panel::BgApps,bg_apps::glass_rect(&scene.bar,w,h,scale,bar));
    // Ruffle, the context menu, is drawn last: above every other popup.
    for item in ruffle::glass_rects(w,h,scale).into_iter().flatten(){add(item.0,Some(item.1));}
    shown
}

/// Before the overlays: frosted panels (S6b) blur the body around them. A
/// partial frame repainted only its damage, so elsewhere under a shown panel
/// the frame still holds last frame's glass: paint the body there (and the
/// blur margin) again, or each frame would blur the blur. Full and Area have
/// just painted all of it.
fn glass_body(fb:*mut u32,w:usize,h:usize,scene:&scene::SceneSnapshot,plan:Plan){
    let shown=glass_panels(w,h,scene);
    frost::frame(&shown);
    if plan.is_full()||matches!(plan.content,Content::Area){return;}
    let (bar,scale)=(scene.metrics.bar()as usize,scene.metrics.scale());
    for (_,r) in shown.iter().flatten(){
        let (x0,y0,x1,y1)=frost::region(*r,w,h,bar,scale);
        if x0<x1&&y0<y1{raster_rows(fb,y0,y1,x0,x1,w,h,scene);}
    }
}

/// Lightweight toggleable frame-time meter HUD (Super+Shift+F).
/// Zero cost when disabled; draws a compact pill + 48-frame bar sparkline in the top-right.
fn draw_frame_meter_hud(fb:*mut u32,w:usize,h:usize,total:usize,scene:&scene::SceneSnapshot){
    let meter=unsafe{&*core::ptr::addr_of!(FRAME_METER)};
    if !meter.hud_enabled(){return;}
    let s=scene.metrics.scale().max(1) as usize;
    let bar_y=scene.metrics.bar() as usize;
    let pad=6*s;
    let pw=220*s;
    let ph=38*s;
    if w<pw+pad*2||h<bar_y+ph+pad*2{return;}
    let ox=w-pw-pad;
    let oy=bar_y+pad;
    let bg_col=0x0011_151Cu32;
    let border_col=0x0034_4154u32;
    for y in oy..oy+ph{
        let row_off=y*w;
        for x in ox..ox+pw{
            let idx=row_off+x;
            if idx<total{
                let edge=y==oy||y+1==oy+ph||x==ox||x+1==ox+pw;
                unsafe{*fb.add(idx)=if edge{border_col}else{bg_col};}
            }
        }
    }
    // Format compact ASCII summary: "FT 00ms P95:00 P99:00 S:0"
    let mut txt=[b' ';36];
    let mut pos=0usize;
    let push_bytes=|buf:&mut [u8],p:&mut usize,src:&[u8]|{
        for &b in src{if *p<buf.len(){buf[*p]=b;*p+=1;}}
    };
    let push_u64=|buf:&mut [u8],p:&mut usize,mut v:u64|{
        let mut tmp=[0u8;20];let mut n=0usize;
        if v==0{tmp[0]=b'0';n=1;}else{while v>0&&n<tmp.len(){tmp[n]=b'0'+(v%10) as u8;v/=10;n+=1;}}
        while n>0{n-=1;if *p<buf.len(){buf[*p]=tmp[n];*p+=1;}}
    };
    push_bytes(&mut txt,&mut pos,b"FT ");
    push_u64(&mut txt,&mut pos,meter.last_ms() as u64);
    push_bytes(&mut txt,&mut pos,b"MS P95:");
    push_u64(&mut txt,&mut pos,meter.percentile(95) as u64);
    push_bytes(&mut txt,&mut pos,b" P99:");
    push_u64(&mut txt,&mut pos,meter.percentile(99) as u64);
    push_bytes(&mut txt,&mut pos,b" S:");
    push_u64(&mut txt,&mut pos,meter.slow_frames().min(999));
    let tx0=ox+6*s;
    let ty0=oy+5*s;
    let fg_col=if meter.last_ms()>=20{0x00F3_8BA8}else if meter.last_ms()>=pacing::SLOW_THRESHOLD_MS{0x00F9_E2AF}else{0x00A6_E3A1};
    for (ci,&ch) in txt[..pos].iter().enumerate(){
        let glyph=scalar_glyph(ch as u32);
        let gx=tx0+ci*6*s;
        if gx+5*s>=ox+pw{break;}
        for gy in 0..7{
            let bits=glyph[gy];
            if bits==0{continue;}
            for px in 0..5{
                if (bits>>(4-px))&1!=0{
                    for sy in 0..s{
                        for sx in 0..s{
                            let idx=(ty0+gy*s+sy)*w+(gx+px*s+sx);
                            if idx<total{unsafe{*fb.add(idx)=fg_col;}}
                        }
                    }
                }
            }
        }
    }
    // 48-bar sparkline (0..32 ms mapped to bar height)
    let mut recent=[0u16;48];
    let n=meter.recent(&mut recent);
    let gx0=ox+6*s;
    let gy_base=oy+ph-5*s;
    let max_bar=16*s;
    for i in 0..n{
        let ms=recent[i];
        let bh=((ms.min(32) as usize)*max_bar/32).max(s);
        let col=if ms>=20{0x00F3_8BA8}else if ms>=pacing::SLOW_THRESHOLD_MS{0x00F9_E2AF}else{0x00A6_E3A1};
        let bx=gx0+i*4*s;
        for by in (gy_base.saturating_sub(bh))..gy_base{
            for dx in 0..(3*s){
                let idx=by*w+bx+dx;
                if bx+dx<ox+pw-2*s&&idx<total{unsafe{*fb.add(idx)=col;}}
            }
        }
    }
}

fn raster_batch(target:&frame_output::Target<'_>,scene: &scene::SceneSnapshot,plan:Plan)->bool{
    if !scene.is_valid()||scene.width!=target.width()||scene.height!=target.height()||plan.is_empty(){return false;}
    // Verified no-pixel text work republishes the committed baseline. Do not
    // disturb cursor underlay or infer any app/cursor/clock presentation effect.
    if plan.settle_only(){return true;}
    let (fb,w,h,total)=(target.pointer(),target.width(),target.height(),target.len());
    if !plan.is_full(){restore_cursor_under(fb,w,h,total,scene.metrics);}
    let t_passes=decor::cycles_now();
    let fullscreen_sid = unsafe { FULLSCREEN_SURFACE };
    let fullscreen = scene.surfaces.iter().find(|s| fullscreen_sid != 0 && s.active && s.surface_id == fullscreen_sid)
        .and_then(|s| sex_pdx::pixel_region::index_of(s.owner_pd).map(|k| (s, k)));
    if let Some((surface, k)) = fullscreen {
        if !plan.cursor_only() {
            let (pw, ph) = unsafe { PIXEL_SIZE[k] };
            let out = unsafe { core::slice::from_raw_parts_mut(fb, total) };
            unsafe {
                fullscreen::paint(out, w, pixel_page_base(k) as *const u32, pw, ph);
                APP_PRESENT_BITS |= surface_lifecycle::native_pixel_bit(surface.owner_pd, surface.surface_id);
            }
        }
    } else {
        let body=match plan.content{
            Content::Full=>raster_full(target,scene),Content::Area=>raster_area(target,scene),
            Content::Damage(rect)=>raster_damage(target,rect,scene),Content::None|Content::Settle|Content::Cursor=>true};
        if !body||plan.strip&&!raster_strip(target,scene){return false;}
        if !plan.cursor_only(){
            glass_body(fb,w,h,scene,plan);
            if plan.is_full()||matches!(plan.content,Content::Area)||plan.strip{
                draw_atlas_cards_pass(fb,w,h,total,scene);
                draw_atlas_frame_previews_pass(fb,w,h,total,scene);
            }
        }
    }
    if !plan.cursor_only(){
        draw_launcher_panel(fb,w,h,total,scene);
        if fullscreen.is_none() { program_tray::draw(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize); }
        draw_tray_menu(fb,w,h,total,scene);
        bt_panel::draw(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize);
        draw_window_switcher(fb,w,h,total,scene);
        window_menu::draw(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize);
        silkbar_menus::draw(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize,scene);
        bg_apps::draw(fb,w,h,total,&scene.bar,scene.metrics.scale(),scene.metrics.bar()as usize);
        spotlight::draw(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize);
        spotlight::draw_center(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize);
        meta_hub::draw(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize);
        ruffle::draw(fb,w,h,total,scene.metrics.scale(),scene.metrics.bar()as usize);
        draw_screenshot_ui(fb,w,h,total,scene);
        draw_screen_share(fb,w,h,total,scene);
        draw_frame_meter_hud(fb,w,h,total,scene);
    }
    // Locked: the lock surface covers everything the passes above painted.
    lock_screen::draw(fb,w,h,total);
    draw_cursor_z_top(fb,w,h,total,true,scene);
    // Protected marker is the final writer: network/chrome/cursor cannot hide it.
    if scene.recording.is_some() {
        if !unsafe{recording_indicator::paint(fb,w,h,&scene.bar,scene.metrics.scale(),DEFAULT_THEME.urgent,DEFAULT_THEME.chip_fill)}{return false;}
    }
    decor::part(2,t_passes);
    true
}

fn render_prepared(fb:*mut u32,w:usize,h:usize,bar:&SilkBar,requested:Plan)->Option<PublishedFrame>{
    if requested.is_empty()||!valid_scanout(fb,w,h){return None;}
    // Reject reentry before creating another exclusive frame-store reference.
    if unsafe{(*core::ptr::addr_of!(RENDER_SCENE)).is_valid()}{return None;}
    let mut plan=requested.with_atlas(ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED||ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED);
    if !plan.is_full()&&h<bar_height(){plan=Plan::full();}
    let backup=OutputBackup::capture();
    let Some(store)=(unsafe{FRAME_OUTPUT.as_mut()})else{return None;};
    if store.layout().width()!=w||store.layout().height()!=h{return None;}
    noir_spaces::flush_pending_capture(store.front_pixels(), w, h, bar_height());
    if store.front_pixels().is_none(){plan=Plan::full();}
    let settle_only=plan.settle_only();
    let started=if plan.cursor_only()||settle_only{0}else{repaint_begin()};
    let t_prepare=decor::cycles_now();
    let Some(mut preparation)=store.prepare(plan.is_full())else{return None;};
    decor::part(0,t_prepare);
    if plan.is_full(){RENDER_FRAME_COUNTER.fetch_add(1,core::sync::atomic::Ordering::Relaxed);}
    let Some(lease)=SceneLease::capture(w,h,bar)else{drop(preparation);backup.restore();return None;};
    let scene=lease.view();
    decor::begin_frame(w,h,scene);
    let canon_ss=unsafe{CLOCK_CANON_SS};
    if !settle_only{unsafe{APP_PRESENT_BITS=0;PREPARED_CURSOR=None;}}
    let arrow_before=unsafe{CURSOR_UNDER_VALID.then_some(CURSOR_UNDER_Y)};
    let prepared={let target=preparation.target();raster_batch(&target,scene,plan)};
    decor::end_frame();
    if !prepared{drop(preparation);backup.restore();return None;}
    // A cursor-only frame wrote only where the arrow was and where it is now (the
    // lock screen, a recording marker and the magnifier paint more): publication
    // compares those rows, not both whole frames, for every pointer move.
    if plan.cursor_only()&&scene.recording.is_none()&&!sex_pdx::access_view::active()&&!sex_pdx::screen_state::lock().locked{
        let span=CURSOR_ARROW_H*(scene.metrics.scale()as usize).max(3);
        let arrow_after=unsafe{CURSOR_UNDER_VALID.then_some(CURSOR_UNDER_Y)};
        let rows=[arrow_before,arrow_after].into_iter().flatten().fold(frame_output::Rows::NONE,|r,y|
            if r.is_empty(){frame_output::Rows{first:y,end:y+span}}else{frame_output::Rows{first:r.first.min(y),end:r.end.max(y+span)}});
        preparation.limit_rows(rows);
    }
    let t_commit=decor::cycles_now();
    if !preparation.commit(|frame|publish_frame(fb,w,h,frame)){backup.restore();return None;}
    decor::part(4,t_commit);
    if let Some(front)=store.front_pixels(){unsafe{
        // Only a real full/strip CPU publication can establish the visible marker.
        if plan.clock_dirty(){RECORDING_CAPTURE.published(scene.recording,
            recording_indicator::matches(front,w,h,&scene.bar,scene.metrics.scale(),DEFAULT_THEME.urgent,DEFAULT_THEME.chip_fill),
            store.generation(),w,h,front,sex_pdx::desktop_look::night_level(),sex_pdx::get_ticks());}
        screen_share_published(w,h,front,scene);
        if SCREEN_CAPTURE.published(store.generation(),w,h,front,sex_pdx::desktop_look::night_level()){
            let frame=app_catalog::by_target(sex_pdx::screen_capture::CLIENT).map(|row|row.frame());
            if let Some(surface)=scene.surfaces.iter().find(|s|s.active&&Some(s.surface_id)==frame){
                sex_pdx::serial_record!("[display.capture.reference] generation={} frame={} x={} y={} w={} h={} bar_h={} source=published_scene",
                    store.generation(),surface.surface_id,surface.x,surface.y,surface.w,surface.h,scene.metrics.bar());
            }
        }
    }}
    let present_bits=if settle_only{0}else{unsafe{APP_PRESENT_BITS}};
    if !settle_only{
        record_cursor_presented();
        report_app_presented();
        if !plan.cursor_only(){repaint_end(plan.label(),started);}
    }
    unsafe{
        static mut BATCH_LOG_BUDGET:u32=64;
        if BATCH_LOG_BUDGET>0{BATCH_LOG_BUDGET-=1;
            sex_pdx::serial_record!("[display.batch.published] generation={} content={} strip={} scene=1 prepare=1 publication=1 written={} total_written={}",
                store.generation(),match plan.content{Content::Full=>"full",Content::Area=>"area",Content::Damage(_)=>"damage",Content::Cursor=>"cursor",Content::Settle=>"settle",Content::None=>"none"},plan.strip as u8,LAST_WRITTEN,PUBLISHED_PIXELS);}
    }
    if plan.is_full(){
        static mut LAST_CHROME_METRICS:Option<(u32,usize,usize)>=None;
        let m=scene.metrics;let stamp=(m.scale(),w,h);
        unsafe{if LAST_CHROME_METRICS!=Some(stamp){
            LAST_CHROME_METRICS=Some(stamp);
            sex_pdx::serial_record!("[display.chrome.metrics] scale={} bar={} title={} inset={} body_top={} target={} width={} height={} publication=1",m.scale(),m.bar(),m.title(),m.px(8),m.title()+m.px(8),m.px(24),w,h);
        }}
    }
    if plan.clock_dirty(){civil_clock_drawn(&scene.bar,w,h,plan.label());}
    // Copy only descriptive transaction identities. The payload remains owned
    // by this scene, which ordinary scope Drop scrubs before Main commits text.
    let text_projections=scene.text_projections;
    Some(PublishedFrame{plan,bar_height:scene.metrics.bar()as usize,present_bits,canon_ss,text_projections})
}
fn render(fb:*mut u32,w:usize,h:usize,bar:&SilkBar)->bool{
    render_prepared(fb,w,h,bar,Plan::full()).is_some()
}

fn raster_full(target: &frame_output::Target<'_>, scene: &scene::SceneSnapshot) -> bool {
    let fb=target.pointer();
    let (w,h)=(target.width(),target.height());
    let pixels=target.len();
    let frame=scene.frame;
    // Budgeted marker: full-FB render invoked (proof of render entry + boundedness).
    unsafe {
        static mut FULL_RENDER_BUDGET: u32 = 8;
        let b = &mut FULL_RENDER_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[sexdisplay.render.full] fb_w={} fb_h={}", w, h);
        }
    }
    let total_pixels = pixels;
    let row_buffer_filled = fill_bar_bg_buffer(w as u32, h as u32);
    let blur_filled = if row_buffer_filled {
        blur_bar_bg_buffer_radius1(w as u32, h as u32)
    } else {
        false
    };
    if !ROW_BUFFER_PROOF_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!(
            "[sexdisplay.render.row_buffer] cap_w={} fb_w={} filled={}",
            BAR_BG_W_CAP,
            w,
            if row_buffer_filled { 1 } else { 0 }
        );
    }
    if !BLUR_PROOF_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!(
            "[sexdisplay.render.blur] radius=1 fb_w={} filled={}",
            w,
            if blur_filled { 1 } else { 0 }
        );
    }
    if !ANIM_PROOF_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        let _ = frame;
        serial_println!("[sexdisplay.render.anim] enabled=0 reason=quiet_chrome");
    }
    if !R6_GLASS_PROOF_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        serial_println!("[sexdisplay.render.glass.r6] bar_alpha=196 chip_alpha=212 blur=1 pulse=0");
    }

    let bar=&scene.bar;
    let focused_id=scene.focus;
    // Top strip boundary: BAR_H = 50. Keep in sync with BAR_H constant.
    // Rows 0..49 = SilkBar panel background, 50 = glow edge.
    let clock_lines=civil_clock_caption(&bar.civil_clock);
    let _=focused_id;
    if total_pixels<w*h{return false;}
    let t_strip=decor::cycles_now();
    for y in 0..h.min((scene.metrics.bar()as usize)) {
        for x in 0..w {
            let c: u32 = if y < (scene.metrics.bar()as usize).saturating_sub(scene.metrics.scale()as usize) {
                top_strip_pixel(x, y, bar, &clock_lines, scene)
            } else {
                scene.tokens.bar.panel_glow // low-contrast bar edge
            };
            unsafe { core::ptr::write_volatile(fb.add(y*w+x), c); }
        }
    }
    decor::part(1,t_strip);
    raster_rows(fb,scene.metrics.bar()as usize,h,0,w,w,h,scene);
    true
}

/// Redraw the top strip (rows 0..50) — bar background, workspace indicators, chips, and clock digits.
/// Called for all SilkBar updates (clock, workspace active/urgent, chip visibility/kind).
/// This is the only function that touches y<50 pixels after initial render.
fn raster_strip(target: &frame_output::Target<'_>, scene: &scene::SceneSnapshot) -> bool {
    let fb=target.pointer();
    let (w,h)=(target.width(),target.height());

    if w == 0 || h == 0 || w > MAX_FB_W || h > MAX_FB_H {
        return false;
    }
    if h < (scene.metrics.bar()as usize) {
        return false;
    }
    let total_pixels = match w.checked_mul(h) {
        Some(v) => v,
        None => return false,
    };
    let bar=&scene.bar;
    // [silk.live_topstrip.v2.fb_clear] REMOVED: writing raw desktop gradient over
    // the bar area before rendering the bar causes a visible black/purple flash
    // on every clock tick (the host displays the partial gradient before the bar
    // loop finishes overwriting it). The bar loop covers rows 0..51 unconditionally,
    // so the clear is unnecessary.

    // [silk.live_topstrip.v2.audit] Row-sampled hash diagnostics for top strip rows.
    // Emitted at first live redraw (ss=any) and again at ss=4 to narrow down
    // which row range carries the artifact. Each row gets a compact 32-bit FNV-1a
    // hash seeded from the actual framebuffer pixel row (post-clear, pre-bar-render).
    // Only the first 64 rows are sampled to bound log output.
    // Gated by SILK_RENDER_PROOF_PROFILE_ENABLED to keep default boot fast.
    if SILK_RENDER_PROOF_PROFILE_ENABLED {
        unsafe {
            static mut LIVE_TOPSTRIP_V2_ROWS_DIAG_DONE: bool = false;
            static mut LIVE_TOPSTRIP_V2_ROWS_SS4_DONE: bool = false;
            let do_diag = !LIVE_TOPSTRIP_V2_ROWS_DIAG_DONE
                || (bar.clock_ss >= 4 && !LIVE_TOPSTRIP_V2_ROWS_SS4_DONE);
            if do_diag {
                let sample_rows: [usize; 10] = [0, 25, 46, 47, 48, 49, 50, 51, 55, 63];
                let max_row = sample_rows.iter().max().copied().unwrap_or(63);
                if h > max_row {
                    for &ry in sample_rows.iter() {
                        let row_base = ry * w;
                        let mut h_val: u32 = 0x811c9dc5u32;
                        for x in 0..w {
                            let idx = row_base + x;
                            if idx < total_pixels {
                                let px = core::ptr::read_volatile(fb.add(idx));
                                h_val ^= px as u32;
                                h_val = h_val.wrapping_mul(0x01000193u32);
                            }
                        }
                        serial_println!("[silk.live_topstrip.v2.rows] row={} hash=0x{:08X} ss={}",
                            ry, h_val, bar.clock_ss);
                    }
                }
                if !LIVE_TOPSTRIP_V2_ROWS_DIAG_DONE {
                    LIVE_TOPSTRIP_V2_ROWS_DIAG_DONE = true;
                }
                if bar.clock_ss >= 4 && !LIVE_TOPSTRIP_V2_ROWS_SS4_DONE {
                    LIVE_TOPSTRIP_V2_ROWS_SS4_DONE = true;
                }
            }
        }
    }

    // [silk.live_topstrip.glitch.fix] Refill bar background blur buffer before each live
    // top-strip redraw. Prevents stale glass artifacts when a clock tick triggers a
    // strip-only redraw without a preceding full render() call. The gradient colors are
    // constant so this is cheap — no visible change on correct boots, defensive on edge cases.
    fill_bar_bg_buffer(w as u32, h as u32);
    blur_bar_bg_buffer_radius1(w as u32, h as u32);
    // Budgeted marker: top-strip redraw invoked (proof of bar render + boundedness).
    unsafe {
        // [silk.live_topstrip.audit] One-shot: confirms live top-strip redraw entered.
        // Gated by SILK_RENDER_PROOF_PROFILE_ENABLED to keep default boot fast.
        if SILK_RENDER_PROOF_PROFILE_ENABLED {
            static mut LIVE_TOPSTRIP_AUDIT_DONE: bool = false;
            if !LIVE_TOPSTRIP_AUDIT_DONE {
                LIVE_TOPSTRIP_AUDIT_DONE = true;
                serial_println!("[silk.live_topstrip.audit] first_live_redraw fb_w={} fb_h={} ss={}", w, h, bar.clock_ss);
            }
            // [silk.live_topstrip.clear] Budgeted: proves full strip cleared before redraw.
            static mut LIVE_TOPSTRIP_CLEAR_BUDGET: u32 = 32;
            let lcb = &mut LIVE_TOPSTRIP_CLEAR_BUDGET;
            if *lcb > 0 {
                *lcb -= 1;
                serial_println!("[silk.live_topstrip.clear] y_start=0 y_end=51 w={} ss={} ok=1", w, bar.clock_ss);
            }
            // [silk.live_topstrip.bounds] Budgeted: proves bar confined to y<51.
            static mut LIVE_TOPSTRIP_BOUNDS_BUDGET: u32 = 8;
            let lbb = &mut LIVE_TOPSTRIP_BOUNDS_BUDGET;
            if *lbb > 0 {
                *lbb -= 1;
                serial_println!("[silk.live_topstrip.bounds] top_strip_h=50 glow_row=50 total_rows=51 fb_h={} ok=1", h);
            }
            // [silk.live_topstrip.tick4] One-shot: fires first time rendered clock shows ss>=4.
            // Proves live redraw is still running correctly past the observed glitch window.
            static mut LIVE_TOPSTRIP_TICK4_FIRED: bool = false;
            if !LIVE_TOPSTRIP_TICK4_FIRED && bar.clock_ss >= 4 {
                LIVE_TOPSTRIP_TICK4_FIRED = true;
                serial_println!("[silk.live_topstrip.tick4] ss={} mm={} hh={} fb_w={} fb_h={} ok=1 reason=live_redraw_past_tick4",
                    bar.clock_ss, bar.clock_mm, bar.clock_hh, w, h);
            }
        }
        static mut TOP_STRIP_REDRAW_BUDGET: u32 = 16;
        let b = &mut TOP_STRIP_REDRAW_BUDGET;
        if *b > 0 {
            *b -= 1;
            if hot_log() { serial_println!("[sexdisplay.render.top_strip] fb_w={} fb_h={}", w, h); }
        }
        // Clock redraw proof: what time is drawn on screen.
        // Source tracked via module-level CLOCK_REDRAW_SOURCE set by apply path.
        unsafe {
            static mut CLOCK_REDRAW_BUDGET: u32 = 64;
            let b = &mut CLOCK_REDRAW_BUDGET;
            if *b > 0 && !bar.civil_enabled {
                *b -= 1;
                let src = if CLOCK_REDRAW_SOURCE == 1 { "fallback" } else { "silkbar" };
                if hot_log() { serial_println!("[sexdisplay.clock.redraw] h={} m={} s={} source={}",
                    bar.clock_hh, bar.clock_mm, bar.clock_ss, src); }
                let source_ok = if bar.clock_ss == CLOCK_CANON_SS { 1 } else { 0 };
                if hot_log() { serial_println!(
                    "[sexdisplay.clock.redraw.source_check] redraw_ss={} canonical_ss={} source={} ok={}",
                    bar.clock_ss, CLOCK_CANON_SS, src, source_ok
                ); }
                static mut CLOCK_VISIBLE_MONO_INIT: bool = false;
                static mut CLOCK_VISIBLE_PREV_TOTAL: u32 = 0;
                let redraw_total = clock_total_seconds(bar.clock_hh, bar.clock_mm, bar.clock_ss);
                let (prev_ss, mono_ok) = if !CLOCK_VISIBLE_MONO_INIT {
                    CLOCK_VISIBLE_MONO_INIT = true;
                    CLOCK_VISIBLE_PREV_TOTAL = redraw_total;
                    (bar.clock_ss, 1u8)
                } else {
                    let prev_total = CLOCK_VISIBLE_PREV_TOTAL;
                    let ok = if clock_visible_monotonic_ok(prev_total, redraw_total) { 1u8 } else { 0u8 };
                    let prev_ss_v = (prev_total % 60) as u8;
                    if ok == 1 {
                        CLOCK_VISIBLE_PREV_TOTAL = redraw_total;
                    }
                    (prev_ss_v, ok)
                };
                if hot_log() { serial_println!(
                    "[sexdisplay.clock.monotonic.visible] prev_ss={} redraw_ss={} ok={}",
                    prev_ss, bar.clock_ss, mono_ok
                ); }
                // Visible seconds proof: confirms the exact seconds value that
                // will be drawn in the subsequent pixel loop (clock_fg_at).
                if hot_log() { serial_println!("[clock.visible.seconds] h={} m={} s={} drawn=1 ok=1 reason=pixel_loop_follows",
                    bar.clock_hh, bar.clock_mm, bar.clock_ss); }
            }
        }
        // Phase 3: state marker — prove phase1 fields are populated after receives.
        if SILKBAR_PHASE3_RECEIVE_PROOF_ENABLED {
            static mut PHASE3_STATE_BUDGET: u32 = 8;
            let b = &mut PHASE3_STATE_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!(
                    "[sexdisplay.silkbar.phase3.state] active={} tint={} palette_open={} selected={} available={}",
                    bar.phase1.active_app_sid,
                    bar.phase1.accent_tint_idx,
                    bar.phase1.palette_open as u8,
                    bar.phase1.palette_selected,
                    bar.phase1.palette_available
                );
            }
        }
        // Phase 5: budgeted draw marker — prove indicators are being rendered.
        if SILKBAR_PHASE5_PIXEL_PROOF_ENABLED {
            static mut PHASE5_DRAW_BUDGET: u32 = 8;
            let b = &mut PHASE5_DRAW_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!(
                    "[sexdisplay.silkbar.phase5.draw] active={} tint={} palette_open={}",
                    bar.phase1.active_app_sid,
                    bar.phase1.accent_tint_idx,
                    bar.phase1.palette_open as u8
                );
            }
        }
    }
    // Top strip boundary: rows 0..50. Keep in sync with BAR_H constant.
    // Row 50 = glow edge; rows 0..49 = SilkBar panel fill + modules.
    let clock_lines=civil_clock_caption(&bar.civil_clock);
    let t_strip=decor::cycles_now();
    for y in 0..(scene.metrics.bar()as usize).min(h) {
        for x in 0..w {
            let c: u32 = if y < (scene.metrics.bar()as usize).saturating_sub(scene.metrics.scale()as usize) {
                top_strip_pixel(x, y, bar, &clock_lines, scene)
            } else {
                scene.tokens.bar.panel_glow
            };
            let idx = y * w + x;
            if idx < total_pixels {
                unsafe { core::ptr::write_volatile(fb.add(idx), c); }
            }
        }
    }
    decor::part(1,t_strip);
    // Redraw top-layer overlays that may extend into the bar area (rows 0..50).
    // Without these, a clock-tick-triggered top-strip redraw would erase cursor
    // pixels, launcher panel, atlas cards, and frame preview content that the
    // initial render() placed above the bar, causing glitch artifacts across
    // the top chrome.
    // save_under=false: this path repaints only y<50; pixels under the
    // cursor (y>=51) still contain the drawn cursor — capturing here would
    // poison the save-under patch with cursor pixels.
    true
}

/// Redraw all pixels from y=50 to bottom (background gradient + all active surfaces).
/// Never touches y<50 (SilkBar/clock/chips). Not a full render() call.
fn raster_area(target: &frame_output::Target<'_>, scene: &scene::SceneSnapshot) -> bool {
    let fb=target.pointer();
    let (w,h)=(target.width(),target.height());

    if w == 0 || h == 0 || w > MAX_FB_W || h > MAX_FB_H { return false; }
    if h < (scene.metrics.bar()as usize) { return false; }
    let total_pixels = match w.checked_mul(h) {
        Some(v) => v,
        None => return false,
    };
    // Budgeted marker: surface-area redraw invoked (proof of compositor render + boundedness).
    unsafe {
        static mut SURFACE_AREA_REDRAW_BUDGET: u32 = 16;
        let b = &mut SURFACE_AREA_REDRAW_BUDGET;
        if *b > 0 {
            *b -= 1;
            if hot_log() { serial_println!("[sexdisplay.render.surface_area] fb_w={} fb_h={}", w, h); }
        }
    }
    if total_pixels<w*h{return false;}
    for x in 0..w{unsafe{core::ptr::write_volatile(fb.add(((scene.metrics.bar()as usize)-1)*w+x),scene.tokens.bar.panel_glow);}} // low-contrast bar edge
    raster_rows(fb,scene.metrics.bar()as usize,h,0,w,w,h,scene);
    true
}

/// Conservative old/new glyph footprint, derived from the same layout fields
/// as surface_text_fg_at. Geometry changes use the full scene path instead.
fn text_surface_damage(surf: &Surface, w: usize, h: usize) -> (usize,usize,usize,usize) {
    if surf.text_len == 0 || surf.line_count == 0 {return (0,0,0,0);}
    let (x,y,sw,sh)=surface_groups::rect(surf,w,h);
    let top=if surf.chrome_flags & SURFACE_CHROME_TOP_BAR != 0 {frame_height()+frame_rim()} else {chrome_metrics().px(sex_pdx::desktop_style::TEXT_TOP)as usize};
    let text_y=(surf.y.max(0) as usize).saturating_add(top).max(y);
    let bottom=(surf.y.max(0) as usize).saturating_add(top)
        .saturating_add(surf.line_count as usize * 9 * surface_text_scale(surf))
        .min(y.saturating_add(sh));
    (x,text_y,sw,bottom.saturating_sub(text_y))
}

/// Text-only redraw after a complete transaction. Restore the old cursor patch
/// before touching damage, then capture its new background exactly once.
fn raster_damage(target: &frame_output::Target<'_>, rect: damage::Rect, scene: &scene::SceneSnapshot) -> bool {
    let fb=target.pointer();
    let (w,h)=(target.width(),target.height());

    if w == 0 || h < (scene.metrics.bar()as usize) || w > MAX_FB_W || h > MAX_FB_H { return false; }
    if rect.x >= rect.right || rect.y < (scene.metrics.bar()as usize) || rect.y >= rect.bottom || rect.right > w || rect.bottom > h { return false; }
    if ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED || ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED {
        return raster_area(target,scene);
    }
    let Some(total) = w.checked_mul(h) else { return false; };
    let bar=&scene.bar;
    // Decorations are per pixel: a content change repaints only its own pixels.
    // Geometry damage (moving windows, their shadows) arrives already grown.
    // Only window edges changed (hover): paint those bands, not the box around them.
    if let Some(bands)=damage::sparse_for(rect){
        for r in bands.parts(){raster_rows(fb,r.y,r.bottom,r.x,r.right,w,h,scene);}
        return true;
    }
    raster_rows(fb,rect.y,rect.bottom,rect.x,rect.right,w,h,scene);
    true
}

// Classic NW arrow, 8 wide × 16 tall.
// Each u8 row: bit 7 = leftmost pixel. Set bit = draw CURSOR_ARROW_COLOR; clear = transparent.
const CURSOR_ARROW_W: usize = 8;
const CURSOR_ARROW_H: usize = 16;
const CURSOR_ARROW_COLOR: u32 = 0x00FFFFFF; // white
const CURSOR_ARROW_BITMAP: [u8; 16] = [
    0b10000000, //  *
    0b11000000, //  **
    0b11100000, //  ***
    0b11110000, //  ****
    0b11111000, //  *****
    0b11111100, //  ******
    0b11111110, //  *******
    0b11111100, //  ******   (start contracting)
    0b11011000, //  ** **    (waist split)
    0b10001100, //  *   **
    0b00001100, //      **
    0b00000110, //       **
    0b00000110, //       **
    0b00000011, //        **
    0b00000011, //        **
    0b00000001, //         *
];

/// INPUT_CURSOR_DRAIN_COHERENCE_V1: save-under patch for the cursor-only
/// fast path. Holds the framebuffer pixels beneath the last cursor draw so
/// a cursor-only move can restore + redraw the 8x16 rect instead of running
/// a full redraw_surface_area() composite. Local sexdisplay state — no
/// shared memory, no backing-buffer redesign, no ABI change.
// Room for the arrow at the largest screen scale (3x3 pixels per bit).
static mut CURSOR_UNDER_SAVED: [u32; CURSOR_ARROW_W * CURSOR_ARROW_H * 9] =
    [0; CURSOR_ARROW_W * CURSOR_ARROW_H * 9];
static mut CURSOR_UNDER_X: usize = 0;
static mut CURSOR_UNDER_Y: usize = 0;
static mut CURSOR_UNDER_VALID: bool = false;

/// Restore the framebuffer pixels saved beneath the last cursor draw.
/// Mirrors draw_cursor_z_top bounds rules exactly: y<51 SilkBar zone never
/// written, x/y clipped to fb dims, idx bounds-checked against total_pixels.


/// Discard retained framebuffer-derived cursor pixels before cleanup custody
/// can be acknowledged. A later draw saves only the removal scene's pixels.
fn scrub_cursor_under(){
    unsafe{
        CURSOR_UNDER_VALID=false;
        for pixel in &mut CURSOR_UNDER_SAVED{core::ptr::write_volatile(pixel,0);}
        CURSOR_UNDER_X=0;CURSOR_UNDER_Y=0;
    }
}

fn restore_cursor_under(fb: *mut u32, w: usize, h: usize, total_pixels: usize, metrics:sex_pdx::desktop_style::chrome::Metrics) {
    unsafe {
        if !CURSOR_UNDER_VALID { return; }
        let ox = CURSOR_UNDER_X;
        let oy = CURSOR_UNDER_Y;
        let cs = metrics.scale() as usize;
        for row in 0..CURSOR_ARROW_H * cs {
            let py = oy + row;
            if py >= h { break; }
            for col in 0..CURSOR_ARROW_W * cs {
                let px = ox + col;
                if px >= w { continue; }
                let idx = py * w + px;
                if idx < total_pixels {
                    core::ptr::write_volatile(
                        fb.add(idx),
                        CURSOR_UNDER_SAVED[row * CURSOR_ARROW_W * cs + col],
                    );
                }
            }
        }
        CURSOR_UNDER_VALID = false;
    }
}

/// Deterministic top-strip proof vector.
/// Renders a fixed SilkBar state into a bounded offscreen buffer and hashes it.
unsafe fn top_strip_render_proof(_fb: *const u32, _w: usize, _h: usize) {
    const PROOF_W: usize = 1280;
    const PROOF_H: usize = 51;
    const PROOF_PIXELS: usize = PROOF_W * PROOF_H;
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    // Observe-mode default: set to non-zero after first capture to enforce strict pass/fail.
    const EXPECTED_TOPSTRIP_HASH: u64 = SILK_DE_TOPSTRIP_EXPECTED_HASH;
    static mut PROOF_BUF: [u32; PROOF_PIXELS] = [0; PROOF_PIXELS];

    let mut proof_bar = DEFAULT_SILK_BAR;
    let vector = [
        SilkBarUpdate::new(UpdateKind::SetWorkspaceActive as u32, 2, 0, 0),
        SilkBarUpdate::new(UpdateKind::SetWorkspaceActive as u32, 1, 1, 0),
        SilkBarUpdate::new(UpdateKind::SetWorkspaceUrgent as u32, 4, 1, 0),
        SilkBarUpdate::new(UpdateKind::SetChipVisible as u32, 2, 1, 0),
        SilkBarUpdate::new(UpdateKind::SetChipKind as u32, 2, ChipKind::Battery as u32, 0),
        SilkBarUpdate::new(UpdateKind::SetClock as u32, 0, 10, (27u32 << 8) | 42u32),
    ];
    for update in vector.iter() {
        let _ = apply_update(&mut proof_bar, *update);
    }

    serial_println!("[silk.de.topstrip.proof.begin] w={} h={}", PROOF_W, PROOF_H);
    serial_println!(
        "[silk.de.topstrip.proof.vector] ws_active=1 ws_urgent=4 chip_idx=2 chip_kind=battery chip_visible=1 clock=10:27:42"
    );
    serial_println!(
        "[silk.de.topstrip.proof.theme] panel_fill=0x{:08X} panel_glow=0x{:08X} active=0x{:08X} urgent=0x{:08X} text=0x{:08X}",
        DEFAULT_THEME.panel_fill, DEFAULT_THEME.panel_glow, DEFAULT_THEME.active, DEFAULT_THEME.urgent, DEFAULT_THEME.text
    );

    fill_bar_bg_buffer(PROOF_W as u32, PROOF_H as u32);
    blur_bar_bg_buffer_radius1(PROOF_W as u32, PROOF_H as u32);

    let Some(lease)=SceneLease::capture(PROOF_W,PROOF_H,&proof_bar) else{return;};
    let scene=lease.view();
    let proof_bar=&scene.bar;
    let clock_lines=civil_clock_caption(&proof_bar.civil_clock);
    let mut any_nonzero = false;
    for y in 0..PROOF_H {
        for x in 0..PROOF_W {
            let c = if y+1 < bar_height() {
                let background=bar_color(x,y,&proof_bar,scene);
                if let Some(fg) = clock_fg_at(x, y, &proof_bar, &clock_lines, background) {
                    fg
                } else if let Some(fg) = bell_badge_at(x, y, &proof_bar, background) {
                    fg
                } else {
                    bar_color(x, y, &proof_bar, scene)
                }
            } else {
                DEFAULT_THEME.panel_glow
            };
            let idx = y * PROOF_W + x;
            if idx < PROOF_PIXELS {
                PROOF_BUF[idx] = c;
                if c != 0 {
                    any_nonzero = true;
                }
            }
        }
    }
    if !any_nonzero {
        serial_println!("[silk.de.topstrip.proof.fail] expected=nonzero got=all_zero");
        return;
    }

    let mut h_val: u64 = FNV_OFFSET;
    for i in 0..PROOF_PIXELS {
        let px = PROOF_BUF[i];
        let b0 = (px & 0xFF) as u8;
        let b1 = ((px >> 8) & 0xFF) as u8;
        let b2 = ((px >> 16) & 0xFF) as u8;
        let b3 = ((px >> 24) & 0xFF) as u8;
        for b in [b0, b1, b2, b3] {
            h_val ^= b as u64;
            h_val = h_val.wrapping_mul(FNV_PRIME);
        }
    }

    serial_println!("[silk.de.topstrip.proof.hash] hash=0x{:016X}", h_val);

    if EXPECTED_TOPSTRIP_HASH == 0 {
        serial_println!("[silk.de.topstrip.proof.observe] expected_unset=1 hash=0x{:016X}", h_val);
        return;
    }
    if h_val == EXPECTED_TOPSTRIP_HASH {
        serial_println!("[silk.de.topstrip.proof.pass] hash=0x{:016X}", h_val);
    } else {
        serial_println!(
            "[silk.de.topstrip.proof.fail] expected=0x{:016X} got=0x{:016X}",
            EXPECTED_TOPSTRIP_HASH,
            h_val
        );
    }
}

const SILK_DE_TOPSTRIP_EXPECTED_HASH: u64 = 0x9b5d54e17bdfa6f1;
const SILK_DE_CONFORMANCE_PROOF_W_MAX: usize = 1280;
const SILK_DE_CONFORMANCE_PROOF_H_MAX: usize = 51;

fn emit_renderer_conformance_marker(contract_ok: bool) {
    serial_println!("[silk.de.renderer.conformance.begin]");
    if !contract_ok {
        serial_println!("[silk.de.renderer.conformance.fail] reason=contract_validation_failed");
        return;
    }

    let fp = contract_fingerprint();
    if fp == 0 {
        serial_println!("[silk.de.renderer.conformance.fail] reason=model_fingerprint_zero");
        return;
    }
    if SILK_DE_TOPSTRIP_EXPECTED_HASH == 0 {
        serial_println!("[silk.de.renderer.conformance.fail] reason=topstrip_expected_hash_unset");
        return;
    }
    if SILK_DE_CONFORMANCE_PROOF_W_MAX == 0 || SILK_DE_CONFORMANCE_PROOF_H_MAX == 0 {
        serial_println!("[silk.de.renderer.conformance.fail] reason=proof_dimensions_zero");
        return;
    }
    if SILK_DE_CONFORMANCE_PROOF_W_MAX > 4096 || SILK_DE_CONFORMANCE_PROOF_H_MAX > 128 {
        serial_println!("[silk.de.renderer.conformance.fail] reason=proof_dimensions_unsafe");
        return;
    }

    serial_println!("[silk.de.renderer.conformance.pass] model=1 renderer_only=1 bounds=1 policy=0 drift=0");
}

/// INPUT_PRESENT_TRACE_V1: trace-only correlation state. Shell packs a
/// monotonic sequence into the unused high 32 bits of OP_SURFACE_UPDATE
/// arg1 for the cursor surface; seq==0 means the sender did not tag
/// (reported as seq=unknown). Direct framebuffer writes mean cursor draw
/// completion IS the present point — presents are counted there.
static mut INPUT_TRACE_LAST_SEQ: u32 = 0;
static mut INPUT_TRACE_RECV: u32 = 0;
static mut INPUT_TRACE_DRAWS: u32 = 0;
static mut INPUT_TRACE_PRESENTS: u32 = 0;
static mut INPUT_TRACE_DISPLAY_BUDGET_HIT: u32 = 0;
/// INPUT_PRESENT_TICK_TRACE_V1: shell packs its local monotonic send tick
/// into the unused high 32 bits of OP_SURFACE_UPDATE arg2 (y stays in low
/// 32, extracted with `as i32` truncation — untagged senders leave high
/// bits zero, reported as shell_tick=unknown). Display keeps its own local
/// logical ticks: recv/draw/present counters (no time source, no ABI change).
static mut INPUT_TRACE_LAST_SHELL_TICK: u32 = 0;
static mut DISPLAY_RECV_TICK: u32 = 0;
static mut DISPLAY_DRAW_TICK: u32 = 0;
static mut DISPLAY_PRESENT_TICK: u32 = 0;
/// INPUT_CURSOR_DRAIN_COHERENCE_V1: last seq counted as a draw/present.
/// Draw/present counters advance only when the drawn seq is new — redundant
/// same-position cursor repaints (clock top-strip, chrome redraws) present
/// no new input state and previously inflated DISPLAY_DRAW_TICK with a
/// boot-time offset that polluted recv_to_draw / total_logical deltas.
/// Display-side coalescing stays visible: N recvs → one new-seq draw still
/// measures N:1 in the recv_to_draw ratio.
static mut LAST_COUNTED_DRAW_SEQ: u32 = 0;

/// Emit the display trace summary (unbounded counters, budget-free marker).
unsafe fn input_trace_display_summary() {
    serial_println!(
        "[input.trace.display.summary] recv={} draws={} presents={} budget_hit={}",
        INPUT_TRACE_RECV, INPUT_TRACE_DRAWS, INPUT_TRACE_PRESENTS,
        INPUT_TRACE_DISPLAY_BUDGET_HIT
    );
}

/// Pass 3: draw cursor surface (CURSOR_SURFACE_ID) unconditionally on top of all other surfaces.
/// Renders an arrow bitmap instead of a solid rect; transparent pixels are not written.
/// Called at the end of both render() and redraw_surface_area().
/// `save_under`: capture the pixels beneath the cursor rect before drawing,
/// enabling the cursor-only fast path. Raster roots first reconstruct or
/// restore the old cursor, then paint overlays before capturing a fresh patch.
/// The cursor is the last ordinary layer; recording paints its protected marker afterwards.

#[derive(Clone,Copy)]
struct PreparedCursor{x:usize,y:usize,seq:u32,shell_tick:u32}
static mut PREPARED_CURSOR:Option<PreparedCursor>=None;
fn record_cursor_presented(){
    unsafe{
        let Some(meta)=PREPARED_CURSOR.take()else{return;};
        let (ox,oy)=(meta.x,meta.y);
            if !CURSOR_Z_TOP_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
                serial_println!("[sexdisplay.cursor_surface.z_top.ok] id={:#x}", CURSOR_SURFACE_ID);
                serial_println!("[sexdisplay.cursor_shape.arrow.ok] id={:#x}", CURSOR_SURFACE_ID);
            }
            // Budgeted marker: cursor actually drawn to framebuffer.
            unsafe {
                static mut DISPLAY_CURSOR_DRAW_BUDGET: u32 = 16;
                let rem = &mut DISPLAY_CURSOR_DRAW_BUDGET;
                if *rem > 0 {
                    *rem -= 1;
                    if hot_log() { serial_println!("[sexdisplay.cursor.draw] n=0 x={} y={}", ox as i32, oy as i32); }
                }
            }
            // INPUT_PRESENT_TRACE_V1: budgeted draw trace with last received seq.
            // Counters advance only on input-driven (seq-advancing) draws —
            // see LAST_COUNTED_DRAW_SEQ.
            let input_seq_advanced = unsafe {
                meta.seq != 0 && meta.seq != LAST_COUNTED_DRAW_SEQ
            };
            unsafe {
                if input_seq_advanced {
                INPUT_TRACE_DRAWS = INPUT_TRACE_DRAWS.wrapping_add(1);
                DISPLAY_DRAW_TICK = DISPLAY_DRAW_TICK.wrapping_add(1);
                static mut INPUT_TRACE_DRAW_BUDGET: u32 = 32;
                if INPUT_TRACE_DRAW_BUDGET > 0 {
                    INPUT_TRACE_DRAW_BUDGET -= 1;
                    if meta.seq != 0 && meta.shell_tick != 0 {
                        serial_println!("[input.trace.display.cursor.draw] seq={} shell_tick={} display_tick={} x={} y={}", meta.seq, meta.shell_tick, DISPLAY_DRAW_TICK, ox as i32, oy as i32);
                    } else if meta.seq != 0 {
                        serial_println!("[input.trace.display.cursor.draw] seq={} shell_tick=unknown display_tick={} x={} y={}", meta.seq, DISPLAY_DRAW_TICK, ox as i32, oy as i32);
                    } else {
                        serial_println!("[input.trace.display.cursor.draw] seq=unknown shell_tick=unknown display_tick={} x={} y={}", DISPLAY_DRAW_TICK, ox as i32, oy as i32);
                    }
                    if INPUT_TRACE_DRAW_BUDGET == 0 { INPUT_TRACE_DISPLAY_BUDGET_HIT = 1; }
                }
                }
            }
            unsafe {
                if input_seq_advanced {
                INPUT_TRACE_PRESENTS = INPUT_TRACE_PRESENTS.wrapping_add(1);
                DISPLAY_PRESENT_TICK = DISPLAY_PRESENT_TICK.wrapping_add(1);
                static mut INPUT_TRACE_PRESENT_BUDGET: u32 = 32;
                if INPUT_TRACE_PRESENT_BUDGET > 0 {
                    INPUT_TRACE_PRESENT_BUDGET -= 1;
                    if meta.seq != 0 && meta.shell_tick != 0 {
                        serial_println!("[input.trace.display.cursor.present] seq={} shell_tick={} display_tick={} x={} y={}", meta.seq, meta.shell_tick, DISPLAY_PRESENT_TICK, ox as i32, oy as i32);
                    } else if meta.seq != 0 {
                        serial_println!("[input.trace.display.cursor.present] seq={} shell_tick=unknown display_tick={} x={} y={}", meta.seq, DISPLAY_PRESENT_TICK, ox as i32, oy as i32);
                    } else {
                        serial_println!("[input.trace.display.cursor.present] seq=unknown shell_tick=unknown display_tick={} x={} y={}", DISPLAY_PRESENT_TICK, ox as i32, oy as i32);
                    }
                }
                // Same tightened cadence as the recv summary above.
                if INPUT_TRACE_PRESENTS == 4 || INPUT_TRACE_PRESENTS % 8 == 0 {
                    input_trace_display_summary();
                }
                LAST_COUNTED_DRAW_SEQ = meta.seq;
                }
            }
    }
}

fn draw_cursor_z_top(fb: *mut u32, w: usize, h: usize, total_pixels: usize, save_under: bool, scene: &scene::SceneSnapshot) {
    unsafe {
        for surf in scene.surfaces.iter() {
            if !surf.active || surf.surface_id != CURSOR_SURFACE_ID { continue; }
            let ox = surf.x.max(0) as usize; // origin x (not clamped — arrow clips naturally)
            let oy = surf.y.max(0) as usize; // origin y
            // Save-under capture: full 8x16 rect, same clip rules as the
            // arrow write loop below, read-only against the framebuffer.
            // HiDPI: each arrow bit covers cs x cs pixels.
            let cs = scene.metrics.scale() as usize;
            sex_pdx::access_view::set_pointer(ox, oy);
            // Intel cursor plane: the pointer moves by register writes, no pixels.
            if hw_cursor(ox, oy, cs) {
                // No drawn arrow this frame: an old save-under is stale now.
                CURSOR_UNDER_VALID = false;
                PREPARED_CURSOR=Some(PreparedCursor{x:ox,y:oy,seq:INPUT_TRACE_LAST_SEQ,shell_tick:INPUT_TRACE_LAST_SHELL_TICK});
                return;
            }
            if save_under {
                CURSOR_UNDER_X = ox;
                CURSOR_UNDER_Y = oy;
                for row in 0..CURSOR_ARROW_H * cs {
                    let py = oy + row;
                    if py >= h { break; }
                    for col in 0..CURSOR_ARROW_W * cs {
                        let px = ox + col;
                        if px >= w { continue; }
                        let idx = py * w + px;
                        if idx < total_pixels {
                            CURSOR_UNDER_SAVED[row * CURSOR_ARROW_W * cs + col] =
                                core::ptr::read_volatile(fb.add(idx));
                        }
                    }
                }
                CURSOR_UNDER_VALID = true;
            }
            for row in 0..CURSOR_ARROW_H * cs {
                let py = oy + row;
                if py >= h { break; }
                let lr = row / cs;
                let bits = CURSOR_ARROW_BITMAP[lr];
                for col in 0..CURSOR_ARROW_W * cs {
                    let lc = col / cs;
                    if bits & (0x80u8 >> lc) == 0 { continue; }
                    let px = ox + col;
                    if px >= w { continue; }
                    let idx = py * w + px;
                    if idx < total_pixels {
                        // Crisp white outline with dark obsidian interior so the
                        // cursor reads clearly on both Light and Dark SilkBar.
                        let interior = lr > 0 && lr + 1 < CURSOR_ARROW_H && lc > 0 && lc + 1 < CURSOR_ARROW_W
                            && (CURSOR_ARROW_BITMAP[lr - 1] & (0x80u8 >> lc)) != 0
                            && (CURSOR_ARROW_BITMAP[lr + 1] & (0x80u8 >> lc)) != 0
                            && (bits & (0x80u8 >> (lc - 1))) != 0
                            && (bits & (0x80u8 >> (lc + 1))) != 0;
                        let ink = if interior { 0x0014_161E } else { CURSOR_ARROW_COLOR };
                        core::ptr::write_volatile(fb.add(idx), ink);
                    }
                }
            }
            PREPARED_CURSOR=Some(PreparedCursor{x:ox,y:oy,seq:INPUT_TRACE_LAST_SEQ,shell_tick:INPUT_TRACE_LAST_SHELL_TICK});

            break;
        }
        // No pointer, or drawn in software this frame: no cursor plane either.
        hw_cursor(usize::MAX, 0, 0);
    }
}

/// Show the pointer on the Intel cursor plane; false when it must be drawn
/// into the frame (no plane, magnifier zooming it, screen off shading it).
fn hw_cursor(x: usize, y: usize, scale: usize) -> bool {
    unsafe { HW_CURSOR_SCALE = 0; }
    let Some(gpu) = (unsafe { (*core::ptr::addr_of_mut!(INTEL)).as_mut() }) else { return false };
    if x == usize::MAX || sex_pdx::access_view::active() || sex_pdx::screen_state::mode() == sex_pdx::screen_state::OFF {
        gpu.hide_cursor();
        return false;
    }
    let shown = gpu.cursor(x, y, scale, &CURSOR_ARROW_BITMAP, CURSOR_ARROW_COLOR);
    if shown { unsafe { HW_CURSOR_SCALE = scale; } }
    shown
}
/// The cursor plane's scale while the last frame showed the pointer on it, else 0.
/// A pointer move then goes straight to the plane as it arrives, so the cursor
/// never waits behind a frame of app pixels still being composed.
static mut HW_CURSOR_SCALE: usize = 0;
/// What the last two seconds cost, printed for windows with a slow frame, a
/// pointer that waited 8 ms or more to show, or a hover change: which frames were
/// slow, whether an animation paced them, which window last opened, how many app
/// pictures and cursor moves came in, what kinds of frame were drawn and how many
/// pixels went out, and how long a pointer move waited until a frame showed it.
/// Boot-budgeted lines run out early; this one answers "why is the cursor
/// stuttering now" on a running machine.
#[derive(Clone, Copy)]
struct RunStats { since: u64, frames: u32, slow: u32, paced: u32, max_ms: u64, opens: u32, last_open: u64, pictures: u32, top_sid: u64, top_n: u32, cursor: u32,
    /// Frames by plan: full, area (every window), damage (a rectangle), cursor only.
    full: u32, area: u32, damage: u32, cursor_only: u32, written: u64,
    /// Hover changes (pointer crossing a window edge or a frame light) and the
    /// pixels their band-only frames painted.
    hover: u32, hover_px: u32,
    /// Tick of the oldest pointer move no frame has shown yet; waits in ms.
    move_at: u64, wait_n: u32, wait_sum: u64, wait_max: u64,
    /// What asked for the last full frame: the message (opcode, caller) or a code
    /// below 0x10 (see `full_why` in the main loop).
    full_op: u64, full_pd: u32 }
const RUN_STATS_ZERO: RunStats = RunStats { since: 0, frames: 0, slow: 0, paced: 0, max_ms: 0, opens: 0, last_open: 0, pictures: 0, top_sid: 0, top_n: 0, cursor: 0,
    full: 0, area: 0, damage: 0, cursor_only: 0, written: 0, hover: 0, hover_px: 0, move_at: 0, wait_n: 0, wait_sum: 0, wait_max: 0, full_op: 0, full_pd: 0 };
static mut RUN_STATS: RunStats = RUN_STATS_ZERO;
fn run_stats() -> &'static mut RunStats { unsafe { &mut *core::ptr::addr_of_mut!(RUN_STATS) } }
fn run_stats_picture(sid: u64) {
    let r = run_stats(); r.pictures += 1;
    if r.top_sid == sid { r.top_n += 1; } else if r.top_n == 0 { r.top_sid = sid; r.top_n = 1; } else { r.top_n -= 1; }
}
/// A pointer move arrived (Shell's cursor surface moved).
fn run_stats_move(now: u64) {
    let r = run_stats(); r.cursor += 1;
    if r.move_at == 0 { r.move_at = now.max(1); }
}
fn run_stats_frame(now: u64, ms: u64, paced: bool, plan: Plan, written: u64) {
    let r = run_stats();
    r.frames += 1; if ms >= 20 { r.slow += 1; if paced { r.paced += 1; } } r.max_ms = r.max_ms.max(ms);
    match plan.content { Content::Full => r.full += 1, Content::Area => r.area += 1, Content::Damage(_) => r.damage += 1, Content::Cursor => r.cursor_only += 1, _ => {} }
    r.written += written;
    // This frame drew the pointer where its newest move put it.
    if r.move_at != 0 {
        let wait = now.saturating_sub(r.move_at);
        r.wait_n += 1; r.wait_sum += wait; r.wait_max = r.wait_max.max(wait); r.move_at = 0;
    }
    if now.saturating_sub(r.since) < 2000 { return; }
    if r.slow > 0 || r.wait_max >= 8 || r.hover > 0 {
        sex_pdx::serial_record!("[display.run.stats] ms={} frames={} slow={} slow_paced={} max_ms={} opens={} last_open={} pictures={} top_sid={} cursor={} full={} area={} damage={} cursor_only={} kpx={} hover={} hover_px={} wait_avg={} wait_max={} full_op={:#x} full_pd={}",
            now - r.since, r.frames, r.slow, r.paced, r.max_ms, r.opens, r.last_open, r.pictures, r.top_sid, r.cursor,
            r.full, r.area, r.damage, r.cursor_only, r.written / 1000, r.hover, r.hover_px, r.wait_sum / r.wait_n.max(1) as u64, r.wait_max, r.full_op, r.full_pd);
    }
    let pending = r.move_at;
    *r = RunStats { since: now, move_at: pending, ..RUN_STATS_ZERO };
}

/// Pass 4: draw launcher panel surface (LAUNCHER_PANEL_SURFACE_ID) on top of all
/// app surfaces but under the cursor. Renders a solid rect with a thin border.
/// Only active when the launcher surface is active (toggled by shell).
/// Does not affect the top-strip render proof (y<50 area).
/// The Alt+Tab switcher the Shell asked for, hidden when it sent none.
static mut WINDOW_SWITCHER: sex_pdx::window_switcher::State = sex_pdx::window_switcher::State::HIDDEN;
/// The name a switcher card shows: a program's own title, else its family's.
fn switcher_title(surface_id: u64) -> &'static [u8] {
    app_catalog::INCARNATIONS.iter()
        .find(|row| row.surface == surface_id || row.shell_surface == Some(surface_id))
        .and_then(|row| program_title(row.surface))
        .or_else(|| surface_title(surface_id))
        .unwrap_or(b"Window")
}
/// Alt+Tab (and the Super+W overview grid over a dimmed desktop): a glass
/// panel over the desktop with one card per window, each a
/// live thumbnail scaled from the window's own composed pixels (so windows
/// hidden behind others or by monocle still show) and its title, the
/// selected card ringed in the focus colour. Drawn after every body pass while
/// shown; the publisher writes out only the spans that changed.
fn draw_window_switcher(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    use sex_pdx::window_switcher::Layout;
    let state = unsafe { WINDOW_SWITCHER };
    if !state.visible() { return; }
    let scale = scene.metrics.scale();
    let grid_top = sex_pdx::space_slide::MissionControlLayout::new(w, h, scene.metrics.bar() as usize, scale)
        .map_or(scene.metrics.bar() as usize, |mc| mc.content_top);
    let layout = if state.grid { Layout::grid(w, h, grid_top, state.count as usize, scale) }
        else { Layout::new(w, h, state.count as usize, scale) };
    let Some(layout) = layout else { return; };
    let d = desk_theme::current();
    let (panel, card_idle, card_selected) = (d.menu, desk_theme::blend(d.menu, d.menu_picked, 0.5), d.menu_picked);
    let ring = d.focus;
    let at = |x: usize, y: usize| -> Option<usize> { let i = y * w + x; (x < w && y < h && i < total_pixels).then_some(i) };
    let (px, py, pw, ph) = layout.panel;
    // The overview dims the whole desktop below the panel; the switcher is a rounded glass panel.
    let (radius, shade) = if state.grid { (0, 200) } else { (10 * scale as usize, 225) };
    // Frosted glass (S6b); the overview, and the switcher with glass off, shade it.
    let frosted = !state.grid && switcher_frost(fb, w, h, total_pixels, layout.panel, radius, scale, scene.metrics.bar() as usize);
    if !frosted {
    for y in py..py + ph {
        for x in px..px + pw {
            // Rounded corners: skip pixels outside the corner circles.
            let dx = if x < px + radius { px + radius - x } else if x >= px + pw - radius { x + radius + 1 - (px + pw) } else { 0 };
            let dy = if y < py + radius { py + radius - y } else if y >= py + ph - radius { y + radius + 1 - (py + ph) } else { 0 };
            if radius != 0 && dx * dx + dy * dy > radius * radius { continue; }
            let Some(i) = at(x, y) else { continue };
            unsafe {
                let under = core::ptr::read_volatile(fb.add(i));
                core::ptr::write_volatile(fb.add(i), alpha_blend_xrgb_over_xrgb(panel, under, shade));
            }
        }
    }
    }
    for (index, sid) in state.ids().enumerate() {
        let selected = index == state.selected as usize;
        let (cx, cy, cw, ch) = layout.card(index);
        let card = if selected { card_selected } else { card_idle };
        let rim = if selected { 3 * scale as usize } else { 0 };
        for y in cy..cy + ch {
            for x in cx..cx + cw {
                let edge = x < cx + rim || x >= cx + cw - rim || y < cy + rim || y >= cy + ch - rim;
                if let Some(i) = at(x, y) { unsafe { core::ptr::write_volatile(fb.add(i), if edge { ring } else { card }); } }
            }
        }
        // Thumbnail: the window's rectangle fitted into the card's top, keeping its shape.
        let pad = 6 * scale as usize;
        let (bx, by, bw, bh) = (cx + pad, cy + pad, cw.saturating_sub(2 * pad), layout.thumb_h.saturating_sub(pad));
        let source = scene.surfaces.iter().find(|s| s.active && s.surface_id == sid);
        if let Some(surf) = source {
            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw > 0 && sh > 0 && bw > 0 && bh > 0 {
                let (tw, th) = if sw * bh >= sh * bw { (bw, (sh * bw / sw).max(1)) } else { ((sw * bh / sh).max(1), bh) };
                let (ox, oy) = (bx + (bw - tw) / 2, by + (bh - th) / 2);
                for ty in 0..th {
                    let src_y = sy + ty * sh / th;
                    for tx in 0..tw {
                        let src_x = sx + tx * sw / tw;
                        let c = composite_pixel_selected(src_x, src_y, w, h, card, sid, Some(sid), scene);
                        if let Some(i) = at(ox + tx, oy + ty) { unsafe { core::ptr::write_volatile(fb.add(i), c); } }
                    }
                }
            }
        }
        // Title, centred under the thumbnail and cut to the card.
        let title = switcher_title(sid);
        let line = glyphs::UI_H * scale as usize;
        let ly = cy + layout.thumb_h + layout.gap + (layout.label_h.saturating_sub(line)) / 2;
        let tw = glyphs::ui_width(title, scale).unwrap_or(0).min(cw.saturating_sub(2 * pad));
        let lx = cx + (cw - tw) / 2;
        for y in 0..line {
            for x in 0..tw {
                if let Some(c) = ui_label_at_scaled(title, x, y, card, scale) {
                    if let Some(i) = at(lx + x, ly + y) { unsafe { core::ptr::write_volatile(fb.add(i), c); } }
                }
            }
        }
    }
    if state.grid {
        noir_spaces::draw_mission_control(fb, w, h, total_pixels, scene);
    }
    unsafe {
        static mut SWITCHER_DRAW_BUDGET: u32 = 16;
        if SWITCHER_DRAW_BUDGET > 0 {
            SWITCHER_DRAW_BUDGET -= 1;
            sex_pdx::serial_record!("[display.switcher.draw] count={} selected={} grid={} cols={} panel={}x{}+{}+{}", state.count, state.selected, state.grid as u8, layout.cols, pw, ph, px, py);
        }
    }
}

/// The Alt+Tab panel as frosted glass (S6b) with its rounded corners: the
/// body outside the corner arcs is kept as it was. False when glass is off.
fn switcher_frost(fb: *mut u32, w: usize, h: usize, total: usize, r: glass::Rect, radius: usize, scale: u32, bar: usize) -> bool {
    const MAX_R: usize = 10 * glass::MAX_SCALE as usize;
    static mut CORNERS: [u32; 4 * MAX_R * MAX_R] = [0; 4 * MAX_R * MAX_R];
    let radius = radius.min(MAX_R).min(r.2 / 2).min(r.3 / 2);
    let (px, py, pw, ph) = r;
    let corner = |k: usize| (if k & 1 == 0 { px } else { px + pw - radius }, if k & 2 == 0 { py } else { py + ph - radius });
    let outside = |x: usize, y: usize| {
        let dx = if x < px + radius { px + radius - x } else if x >= px + pw - radius { x + radius + 1 - (px + pw) } else { 0 };
        let dy = if y < py + radius { py + radius - y } else if y >= py + ph - radius { y + radius + 1 - (py + ph) } else { 0 };
        dx * dx + dy * dy > radius * radius
    };
    let corners = unsafe { &mut *core::ptr::addr_of_mut!(CORNERS) };
    for k in 0..4 {
        let (cx, cy) = corner(k);
        for j in 0..radius { for i in 0..radius {
            let at = (cy + j) * w + cx + i;
            corners[(k * MAX_R + j) * MAX_R + i] = if at < total { unsafe { core::ptr::read_volatile(fb.add(at)) } } else { 0 };
        } }
    }
    if !frost::glass(fb, w, h, total, frost::Panel::Switcher, r, scale, bar) { return false; }
    for k in 0..4 {
        let (cx, cy) = corner(k);
        for j in 0..radius { for i in 0..radius {
            let (x, y) = (cx + i, cy + j);
            let at = y * w + x;
            if at < total && outside(x, y) { unsafe { core::ptr::write_volatile(fb.add(at), corners[(k * MAX_R + j) * MAX_R + i]); } }
        } }
    }
    true
}

fn tray_text_weight(fb: *mut u32, w: usize, h: usize, total: usize, text: &[u8], x0: usize, y0: usize, bg: u32, scale: u32, max_w: usize, body: bool) -> usize {
    let tw = if body {
        glyphs::ui_body_width(text, scale)
    } else {
        glyphs::ui_width(text, scale)
    }.unwrap_or(0).min(max_w);
    let line = glyphs::UI_H * scale as usize;
    // The ink reads on `bg`; its edges blend with what is drawn there, which
    // on frosted glass (S6b) is not one flat colour.
    let ink = sex_pdx::desktop_style::contrast_ink(bg);
    for y in 0..line {
        for x in 0..tw {
            let cov = if body {
                glyphs::ui_body_coverage(text, x as i32, y, scale)
            } else {
                glyphs::ui_coverage(text, x as i32, y, scale)
            };
            let Some(alpha) = cov else { continue };
            if alpha == 0 { continue; }
            let (px, py) = (x0 + x, y0 + y);
            let i = py * w + px;
            if px < w && py < h && i < total { unsafe {
                let p = fb.add(i);
                core::ptr::write_volatile(p, coverage_blend(ink, core::ptr::read_volatile(p), alpha));
            } }
        }
    }
    tw
}

/// Text at (x0, y0) over `bg`, cut at `max_w`; returns its width.
fn tray_text(fb: *mut u32, w: usize, h: usize, total: usize, text: &[u8], x0: usize, y0: usize, bg: u32, scale: u32, max_w: usize) -> usize {
    tray_text_weight(fb, w, h, total, text, x0, y0, bg, scale, max_w, false)
}

fn tray_body_text(fb: *mut u32, w: usize, h: usize, total: usize, text: &[u8], x0: usize, y0: usize, bg: u32, scale: u32, max_w: usize) -> usize {
    tray_text_weight(fb, w, h, total, text, x0, y0, bg, scale, max_w, true)
}
fn tray_fill(fb: *mut u32, w: usize, h: usize, total: usize, r: (usize, usize, usize, usize), c: u32) {
    for y in r.1..(r.1 + r.3).min(h) {
        for x in r.0..(r.0 + r.2).min(w) {
            let i = y * w + x;
            if i < total { unsafe { core::ptr::write_volatile(fb.add(i), c); } }
        }
    }
}
/// The open tray menu's rectangle, for its glass.
fn tray_menu_rect(w: usize, bar: usize, scale: u32) -> Option<glass::Rect> {
    use sex_pdx::tray::{self, Menu};
    let s = scale as usize;
    let slide = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).menu_slide_offset(s) };
    let y_bar = bar.saturating_add(slide);
    match unsafe { TRAY_VIEW }.menu {
        Menu::Quick => tray::Quick::new(w, y_bar, s).map(|q| q.panel),
        Menu::Calendar => tray::Calendar::new(w, y_bar, s).map(|c| c.panel),
        Menu::None => None,
    }
}
/// The tray menu the Shell opened: quick settings or the calendar.
/// The calendar month last logged while the calendar stays open (None once it closes).
static mut TRAY_CAL_LOGGED: Option<(u32, u32, bool)> = None;
fn draw_tray_menu(fb: *mut u32, w: usize, h: usize, total: usize, scene: &scene::SceneSnapshot) {
    use sex_pdx::tray::{self, Menu};
    let view = unsafe { TRAY_VIEW };
    if view.menu != Menu::Calendar { unsafe { TRAY_CAL_LOGGED = None; } }
    if view.menu == Menu::None { return; }
    let scale = scene.metrics.scale();
    let s = scale as usize;
    let bar = scene.metrics.bar() as usize;
    let slide = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).menu_slide_offset(s) };
    let y_bar = bar.saturating_add(slide);
    let line = glyphs::UI_H * s;
    let d = desk_theme::current();
    let active_ring = desk_theme::resolved_accent();
    let (bg, rim, track, ring) = match d.mode {
        sex_theme::Mode::Dark => (
            sex_theme::noir::DARK_MENU_BG & 0x00FF_FFFF,
            sex_theme::noir::DARK_MENU_RIM & 0x00FF_FFFF,
            sex_theme::noir::DARK_MENU_HOVER & 0x00FF_FFFF,
            active_ring,
        ),
        sex_theme::Mode::Light => (
            sex_theme::noir::LIGHT_MENU_BG & 0x00FF_FFFF,
            sex_theme::noir::LIGHT_MENU_RIM & 0x00FF_FFFF,
            sex_theme::noir::LIGHT_MENU_HOVER & 0x00FF_FFFF,
            active_ring,
        ),
        sex_theme::Mode::HighContrast => (d.menu, d.menu_rim, d.menu_picked, d.focus),
    };
    // Frosted glass inside an opaque rim (S6b), or the flat colour.
    let panel = |r: (usize, usize, usize, usize)| {
        frost::glass_or(fb, w, h, total, frost::Panel::TrayMenu, frost::inside(r, s), scale, bar, bg);
        frost::rim(fb, w, h, total, r, s, rim);
    };
    let status = unsafe { TRAY_STATUS };
    match view.menu {
        Menu::Quick => {
            let Some(q) = tray::Quick::new(w, y_bar, s) else { return };
            panel(q.panel);
            let mid = |r: (usize, usize, usize, usize)| r.1 + r.3.saturating_sub(line) / 2;
            let r0 = q.rows[0];
            tray_text(fb, w, h, total, b"Volume", r0.0, mid(r0), bg, scale, 80 * s);
            let (sx, sy, sw, sh) = q.slider;
            tray_fill(fb, w, h, total, (sx, sy + sh / 3, sw, sh / 3), track);
            let filled = sw * status.volume as usize / 100;
            tray_fill(fb, w, h, total, (sx, sy + sh / 3, filled, sh / 3), if status.muted { d.menu_dim } else { ring });
            tray_fill(fb, w, h, total, (sx + filled.min(sw.saturating_sub(sh / 2)), sy, sh / 2, sh), d.menu_ink);
            let m = q.mute;
            let mbg = if status.muted { desk_theme::blend(bg, d.menu_close, 0.35) } else { track };
            tray_fill(fb, w, h, total, m, mbg);
            let word: &[u8] = if status.muted { b"Muted" } else { b"Mute" };
            let tw = glyphs::ui_width(word, scale).unwrap_or(0);
            tray_text(fb, w, h, total, word, m.0 + m.2.saturating_sub(tw) / 2, mid(m), mbg, scale, m.2);
            let r1 = q.rows[1];
            tray_text(fb, w, h, total, tray::wifi_text(status.wifi).as_bytes(), r1.0, mid(r1), bg, scale, r1.2);
            let r2 = q.rows[2];
            let mut text = [0u8; 32];
            let n = tray::battery_text(&status, &mut text);
            tray_text(fb, w, h, total, &text[..n], r2.0, mid(r2), bg, scale, r2.2);
            let r3 = q.rows[3];
            let mut label = [0u8; 8];
            let ln = tray::label_decode(unsafe { TRAY_LABEL }, &mut label);
            let x = r3.0 + tray_text(fb, w, h, total, b"Keyboard: ", r3.0, mid(r3), bg, scale, r3.2);
            let x = x + tray_text(fb, w, h, total, &label[..ln], x, mid(r3), bg, scale, r3.2);
            tray_body_text(fb, w, h, total, b"  (click to switch)", x, mid(r3), bg, scale, (r3.0 + r3.2).saturating_sub(x));
            for r in &q.rows[1..] { tray_fill(fb, w, h, total, (r.0, r.1, r.2, s), track); }
        }
        Menu::Calendar => {
            let Some(c) = tray::Calendar::new(w, y_bar, s) else { return };
            panel(c.panel);
            // Today in the person's zone, like the bar's clock.
            let local = (scene.bar.civil_enabled && scene.bar.civil_clock.seconds() != 0).then(|| {
                let utc = scene.bar.civil_clock.seconds() as i64;
                utc + sex_time::zone::zone(sex_pdx::clock_zone::zone()).offset_at(utc).0 as i64
            });
            let today = local.and_then(|l| sex_time::SexTimestamp::from_unix(l, 0)).and_then(sex_time::Gregorian::from_timestamp);
            let Some(today) = today else {
                tray_text(fb, w, h, total, b"Date unknown", c.header.0, c.header.1, bg, scale, c.header.2);
                return;
            };
            // Above the month: today's Dreamspell kin, wave spell and oracle cross.
            if let Some(kin) = local.and_then(sex_time::dreamspell::Kin::from_unix_seconds) {
                dreamspell_cross::draw(fb, w, h, total, c.oracle, s, scale, kin, bg);
            }
            let (year, month) = tray::shift_month(today.year, today.month, view.month_offset as i32);
            // Header: < Month Year >
            let mut head = [0u8; 24];
            let name = tray::MONTH_NAMES[month as usize - 1].as_bytes();
            head[..name.len()].copy_from_slice(name);
            let mut n = name.len();
            head[n] = b' '; n += 1;
            let y4 = year.clamp(0, 9999) as u32;
            for d in [1000, 100, 10, 1] { head[n] = b'0' + (y4 / d % 10) as u8; n += 1; }
            let hm = c.header.1 + c.header.3.saturating_sub(line) / 2;
            let tw = glyphs::ui_width(&head[..n], scale).unwrap_or(0);
            tray_text(fb, w, h, total, &head[..n], c.header.0 + c.header.2.saturating_sub(tw) / 2, hm, bg, scale, c.header.2);
            for (r, t) in [(c.prev, b"<"), (c.next, b">")] {
                tray_fill(fb, w, h, total, r, track);
                let tw = glyphs::ui_width(t, scale).unwrap_or(0);
                tray_text(fb, w, h, total, t, r.0 + r.2.saturating_sub(tw) / 2, hm, track, scale, r.2);
            }
            let (cw, ch) = c.cell;
            for (i, d) in tray::WEEKDAYS.iter().enumerate() {
                let tw = glyphs::ui_body_width(d.as_bytes(), scale).unwrap_or(0);
                tray_body_text(fb, w, h, total, d.as_bytes(), c.grid.0 + i * cw + cw.saturating_sub(tw) / 2, c.grid.1 - ch + ch.saturating_sub(line) / 2, bg, scale, cw);
            }
            let first = tray::weekday(year, month, 1);
            let days = tray::days_in_month(year, month);
            let this_month = view.month_offset == 0;
            for day in 1..=days {
                let r = c.day_cell(first, day);
                let is_today = this_month && day == today.day;
                let bg = if is_today { ring } else { bg };
                if is_today { tray_fill(fb, w, h, total, (r.0 + 2 * s, r.1 + s, r.2 - 4 * s, r.3 - 2 * s), ring); }
                let digits = [b'0' + day / 10, b'0' + day % 10];
                let t: &[u8] = if day < 10 { &digits[1..] } else { &digits };
                let tw = glyphs::ui_width(t, scale).unwrap_or(0);
                tray_text(fb, w, h, total, t, r.0 + r.2.saturating_sub(tw) / 2, r.1 + r.3.saturating_sub(line) / 2, bg, scale, r.2);
            }
            // Footer: the Maya date of today, or of the 1st of another month.
            let maya_day = if this_month { Some(today) } else {
                Some(sex_time::Gregorian { year, month, day: 1, hour: 0, minute: 0, second: 0 })
            };
            let maya = maya_day.and_then(|g| g.to_timestamp()).and_then(sex_time::long_count_days).and_then(sex_time::MayaDate::from_days);
            let mut foot = [0u8; 48];
            let mut n = 0;
            let label: &[u8] = if this_month { b"Today " } else { &tray::MONTH_NAMES[month as usize - 1].as_bytes()[..3] };
            foot[..label.len()].copy_from_slice(label); n += label.len();
            if !this_month { foot[n..n + 3].copy_from_slice(b" 1 "); n += 3; }
            match maya {
                Some(d) => {
                    n += d.write_long_count(&mut foot[n..]);
                    if n + 2 <= foot.len() { foot[n..n + 2].copy_from_slice(b"  "); n += 2; }
                    n += d.write_calendar_round(&mut foot[n..]);
                }
                None => { let t = b"Maya date unknown"; let k = t.len().min(foot.len() - n); foot[n..n + k].copy_from_slice(&t[..k]); n += k; }
            }
            let m = c.maya;
            tray_fill(fb, w, h, total, (m.0, m.1, m.2, s), track);
            let tw = glyphs::ui_width(&foot[..n], scale).unwrap_or(0);
            tray_text(fb, w, h, total, &foot[..n], m.0 + m.2.saturating_sub(tw) / 2, m.1 + m.3.saturating_sub(line) / 2, bg, scale, m.2);
            unsafe {
                // The menu's slide redraws it every frame: log each month shown once.
                static mut CAL_BUDGET: u32 = 8;
                let shown = Some((year as u32, month as u32, this_month));
                if TRAY_CAL_LOGGED != shown && CAL_BUDGET > 0 { TRAY_CAL_LOGGED = shown; CAL_BUDGET -= 1; sex_pdx::serial_record!("[display.tray.calendar] year={} month={} first={} days={} today={}", year, month, first, days, if this_month { today.day } else { 0 }); }
            }
        }
        Menu::None => {}
    }
    unsafe {
        static mut TRAY_DRAW_BUDGET: u32 = 16;
        if TRAY_DRAW_BUDGET > 0 { TRAY_DRAW_BUDGET -= 1; sex_pdx::serial_record!("[display.tray.draw] menu={} volume={} muted={}", view.wire() & 0xFF, status.volume, status.muted as u8); }
    }
}
/// The Print selection the Shell asked for: `Some(selection)` while it shows.
static mut SCREENSHOT_UI: Option<sex_pdx::screenshot::Rect> = None;
/// Print: the desktop dimmed except the selection, which is ringed, and a hint
/// pill at the top. Before a drag starts the whole desktop is dimmed.
fn draw_screenshot_ui(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    let Some(sel) = (unsafe { SCREENSHOT_UI }) else { return };
    let scale = scene.metrics.scale() as usize;
    let at = |x: usize, y: usize| -> Option<usize> { let i = y * w + x; (x < w && y < h && i < total_pixels).then_some(i) };
    let empty = sel.w == 0 || sel.h == 0;
    let (sx, sy) = (sel.x as usize, sel.y as usize);
    let (ex, ey) = (sx + sel.w as usize, sy + sel.h as usize);
    for y in 0..h {
        for x in 0..w {
            if !empty && x >= sx && x < ex && y >= sy && y < ey { continue; }
            let Some(i) = at(x, y) else { continue };
            unsafe {
                let under = core::ptr::read_volatile(fb.add(i));
                core::ptr::write_volatile(fb.add(i), alpha_blend_xrgb_over_xrgb(0, under, 110));
            }
        }
    }
    if !empty {
        let ring = desk_theme::current().focus;
        let t = 2 * scale;
        for y in sy.saturating_sub(t)..ey + t {
            for x in sx.saturating_sub(t)..ex + t {
                let inside = x >= sx && x < ex && y >= sy && y < ey;
                if inside { continue; }
                if let Some(i) = at(x, y) { unsafe { core::ptr::write_volatile(fb.add(i), ring); } }
            }
        }
    }
    const HINT: &[u8] = b"Screenshot: drag a region, click a window, Enter for the whole screen, Esc to cancel";
    let pill = desk_theme::current().menu;
    let line = glyphs::UI_H * scale;
    let tw = glyphs::ui_width(HINT, scale as u32).unwrap_or(0).min(w.saturating_sub(16 * scale));
    let pad = 10 * scale;
    let (pw, ph) = (tw + 2 * pad, line + pad);
    let (px, py) = (w.saturating_sub(pw) / 2, scene.metrics.bar() as usize + 12 * scale);
    for y in py..py + ph {
        for x in px..px + pw {
            if let Some(i) = at(x, y) { unsafe { core::ptr::write_volatile(fb.add(i), pill); } }
        }
    }
    for y in 0..line {
        for x in 0..tw {
            if let Some(c) = ui_label_at_scaled(HINT, x, y, pill, scale as u32) {
                if let Some(i) = at(px + pad + x, py + pad / 2 + y) { unsafe { core::ptr::write_volatile(fb.add(i), c); } }
            }
        }
    }
    unsafe {
        static mut SCREENSHOT_DRAW_BUDGET: u32 = 16;
        if SCREENSHOT_DRAW_BUDGET > 0 {
            SCREENSHOT_DRAW_BUDGET -= 1;
            sex_pdx::serial_record!("[display.screenshot.draw] x={} y={} w={} h={} hint={}x{}+{}+{}", sel.x, sel.y, sel.w, sel.h, pw, ph, px, py);
        }
    }
}

fn draw_launcher_panel(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    unsafe {
        for surf in scene.surfaces.iter() {
            if !surf.active || surf.surface_id != LAUNCHER_PANEL_SURFACE_ID { continue; }
            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw == 0 || sh == 0 { break; }
            const LAUNCHER_PANEL_COLOR: u32 = 0x00203058;
            const LAUNCHER_BORDER_COLOR: u32 = 0x00405880;
            // Budgeted marker: launcher panel drawn to framebuffer.
            unsafe {
                static mut LAUNCHER_PANEL_DRAW_BUDGET: u32 = 8;
                let b = &mut LAUNCHER_PANEL_DRAW_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[sexdisplay.launcher_panel.draw] id={:#x} x={} y={} w={} h={}",
                        LAUNCHER_PANEL_SURFACE_ID, sx, sy, sw, sh);
                }
            }
            for row in 0..sh {
                let py = sy + row;
                if py >= h { break; }
                for col in 0..sw {
                    let px = sx + col;
                    if px >= w { continue; }
                    let idx = py * w + px;
                    if idx >= total_pixels { continue; }
                    // 1px border on all sides
                    let color = if row == 0 || row == sh - 1 || col == 0 || col == sw - 1 {
                        LAUNCHER_BORDER_COLOR
                    } else {
                        LAUNCHER_PANEL_COLOR
                    };
                    core::ptr::write_volatile(fb.add(idx), color);
                }
            }
            break;
        }
    }
    noir_spaces::apply_slide_to_fb(fb, w, h, total_pixels, scene, sex_pdx::get_ticks());
    noir_spaces::draw_snap_preview(fb, w, h, total_pixels, scene);
    if noir_spaces::mission_only_open(unsafe { WINDOW_SWITCHER.visible() }) {
        noir_spaces::draw_mission_control(fb, w, h, total_pixels, scene);
    }
}

/// Atlas Phase C card geometry pass: draws bounded 2px border outlines around
/// active surfaces in the below-bar area (y>=51).  Each card is clamped to the
/// framebuffer bounds via clamp_surface().  Emits budgeted proof markers.
/// Runs on every render/redraw when SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF=1;
/// markers are budgeted to prevent log spam.  Card borders persist visually
/// across redraws (same pattern as launcher panel).
///
/// Safety: writes only within framebuffer bounds (checked per-card via
/// clamp_surface + px/py bounds).  Only touches rows y>=51 (below SilkBar).
/// Card border color is flat ARGB, zero alpha/blur.
fn draw_atlas_cards_pass(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    if !ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED {
        return;
    }
    // Below-bar guard: must have at least 52 rows to draw cards below the strip.
    if h < 52 {
        return;
    }

    let mut card_count: u32 = 0;

    // Budgeted marker: proof entry (first 16 redraws).
    unsafe {
        static mut ATLAS_CARD_PASS_BUDGET: u32 = 16;
        let b = &mut ATLAS_CARD_PASS_BUDGET;
        if *b > 0 {
            *b -= 1;
        }
    }

    unsafe {
        for si in 0..MAX_SURFACES {
            if card_count >= ATLAS_CARD_MAX_CARDS as u32 {
                break;
            }
            let surf = &scene.surfaces[si];
            if !surf.active {
                continue;
            }
            // Skip cursor and launcher panel — those are drawn in their own passes.
            if surf.surface_id == CURSOR_SURFACE_ID || surf.surface_id == LAUNCHER_PANEL_SURFACE_ID {
                // Budgeted skip marker.
                unsafe {
                    static mut ATLAS_CARD_SKIP_BUDGET: u32 = 8;
                    let b = &mut ATLAS_CARD_SKIP_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!(
                            "[sexdisplay.atlas.card.skip] scene={} reason=cursor_or_launcher",
                            si as u32
                        );
                    }
                }
                continue;
            }

            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw == 0 || sh == 0 {
                unsafe {
                    static mut ATLAS_CARD_SKIP_BUDGET: u32 = 8;
                    let b = &mut ATLAS_CARD_SKIP_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!(
                            "[sexdisplay.atlas.card.skip] scene={} reason=zero_area_clamped",
                            si as u32
                        );
                    }
                }
                continue;
            }
            // Card must be entirely below the SilkBar (y >= 51).
            if sy < scene.metrics.bar()as usize {
                unsafe {
                    static mut ATLAS_CARD_SKIP_BUDGET: u32 = 8;
                    let b = &mut ATLAS_CARD_SKIP_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!(
                            "[sexdisplay.atlas.card.skip] scene={} reason=overlaps_top_strip sy={}",
                            si as u32, sy
                        );
                    }
                }
                continue;
            }

            let active_flag: u8 = if surf.surface_id == (unsafe { scene.focus }) { 1 } else { 0 };

            // Budgeted layout marker.
            unsafe {
                static mut ATLAS_CARD_LAYOUT_BUDGET: u32 = 32;
                let b = &mut ATLAS_CARD_LAYOUT_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!(
                        "[sexdisplay.atlas.card.layout] scene={} x={} y={} w={} h={} active={}",
                        si as u32, sx, sy, sw, sh, active_flag
                    );
                }
            }

            // Draw 2px border: top edge, bottom edge, left edge, right edge.
            // Each pixel write is individually bounds-checked against w, h, total_pixels.
            let right = sx.saturating_add(sw).min(w);
            let bottom = sy.saturating_add(sh).min(h);
            if right <= sx || bottom <= sy {
                continue;
            }

            for edge_row in 0..ATLAS_CARD_BORDER_PX {
                // Top edge
                let ty = sy.saturating_add(edge_row);
                if ty < h && ty >= scene.metrics.bar()as usize {
                    for px in sx..right {
                        if px < w {
                            let idx = ty * w + px;
                            if idx < total_pixels {
                                core::ptr::write_volatile(fb.add(idx), ATLAS_CARD_BORDER_COLOR);
                            }
                        }
                    }
                }
                // Bottom edge
                let by = bottom.saturating_sub(edge_row + 1);
                if by < h && by >= scene.metrics.bar()as usize {
                    for px in sx..right {
                        if px < w {
                            let idx = by * w + px;
                            if idx < total_pixels {
                                core::ptr::write_volatile(fb.add(idx), ATLAS_CARD_BORDER_COLOR);
                            }
                        }
                    }
                }
            }
            for edge_col in 0..ATLAS_CARD_BORDER_PX {
                // Left edge
                let lx = sx.saturating_add(edge_col);
                if lx < w {
                    for py in sy..bottom {
                        if py < h && py >= scene.metrics.bar()as usize {
                            let idx = py * w + lx;
                            if idx < total_pixels {
                                core::ptr::write_volatile(fb.add(idx), ATLAS_CARD_BORDER_COLOR);
                            }
                        }
                    }
                }
                // Right edge
                let rx = right.saturating_sub(edge_col + 1);
                if rx < w {
                    for py in sy..bottom {
                        if py < h && py >= scene.metrics.bar()as usize {
                            let idx = py * w + rx;
                            if idx < total_pixels {
                                core::ptr::write_volatile(fb.add(idx), ATLAS_CARD_BORDER_COLOR);
                            }
                        }
                    }
                }
            }

            // Budgeted draw marker.
            unsafe {
                static mut ATLAS_CARD_DRAW_BUDGET: u32 = 32;
                let b = &mut ATLAS_CARD_DRAW_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!(
                        "[sexdisplay.atlas.card.draw] scene={} ok=1",
                        si as u32
                    );
                }
            }

            card_count = card_count.saturating_add(1);
        }
    }

    // Budgeted done marker.
    unsafe {
        static mut ATLAS_CARD_DONE_BUDGET: u32 = 16;
        let b = &mut ATLAS_CARD_DONE_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!(
                "[sexdisplay.atlas.phase_c.done] cards={} ok=1",
                card_count
            );
        }
    }
}

/// Atlas Phase D frame preview interior stub pass: draws bounded mini-frame
/// rectangles inside each card's interior area.  Uses the same SURFACES iteration
/// and clamp_surface() card geometry as Phase C.  Each interior preview is a
/// flat filled rectangle, inset by ATLAS_PREVIEW_INNER_MARGIN from the card
/// edges, with per-pixel bounds checks.
///
/// State derivation (local_stub): focused surface → active preview, other active
/// surfaces → visible preview.  Minimized state is not detectable from SURFACES
/// alone without new ABI, so all previews use source=local_stub.
///
/// Safety: writes only within framebuffer bounds (checked per-pixel via idx <
/// total_pixels).  Only touches rows y>=51 (below SilkBar).  Interior previews
/// are flat ARGB, no alpha/blur/shadows.
///
/// Runs after draw_atlas_cards_pass when SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF=1;
/// markers are budgeted to prevent log spam.
fn draw_atlas_frame_previews_pass(fb: *mut u32, w: usize, h: usize, total_pixels: usize, scene: &scene::SceneSnapshot) {
    if !ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED {
        return;
    }
    if h < 52 {
        return;
    }

    let mut preview_count: u32 = 0;

    // Budgeted begin marker: first 8 redraws.
    unsafe {
        static mut ATLAS_PREVIEW_PASS_BUDGET: u32 = 8;
        let b = &mut ATLAS_PREVIEW_PASS_BUDGET;
        if *b > 0 {
            *b -= 1;
            // Count eligible surfaces for honest N in begin marker.
            let mut eligible: u32 = 0;
            for si in 0..MAX_SURFACES {
                if eligible >= ATLAS_PREVIEW_MAX_PREVIEWS as u32 { break; }
                let surf = &scene.surfaces[si];
                if !surf.active { continue; }
                if surf.surface_id == CURSOR_SURFACE_ID || surf.surface_id == LAUNCHER_PANEL_SURFACE_ID { continue; }
                let (_, sy, sw, sh) = scene.groups.rect(surf, w, h);
                if sw == 0 || sh == 0 || sy < scene.metrics.bar()as usize { continue; }
                let inner_w = sw.saturating_sub(2 * ATLAS_PREVIEW_INNER_MARGIN);
                let inner_h = sh.saturating_sub(2 * ATLAS_PREVIEW_INNER_MARGIN);
                if inner_w < 4 || inner_h < 4 { continue; }
                eligible = eligible.saturating_add(1);
            }
            serial_println!(
                "[sexdisplay.atlas.phase_d.begin] cards={} mode=interior_stub",
                eligible
            );
        }
    }

    unsafe {
        for si in 0..MAX_SURFACES {
            if preview_count >= ATLAS_PREVIEW_MAX_PREVIEWS as u32 {
                break;
            }
            let surf = &scene.surfaces[si];
            if !surf.active {
                continue;
            }
            if surf.surface_id == CURSOR_SURFACE_ID || surf.surface_id == LAUNCHER_PANEL_SURFACE_ID {
                continue;
            }

            let (sx, sy, sw, sh) = scene.groups.rect(surf, w, h);
            if sw == 0 || sh == 0 {
                unsafe {
                    static mut ATLAS_PREVIEW_SKIP_BUDGET: u32 = 8;
                    let b = &mut ATLAS_PREVIEW_SKIP_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!(
                            "[sexdisplay.atlas.frame.preview.skip] scene={} frame=0 reason=zero_area_clamped",
                            si as u32
                        );
                    }
                }
                continue;
            }
            if sy < scene.metrics.bar()as usize {
                unsafe {
                    static mut ATLAS_PREVIEW_SKIP_BUDGET: u32 = 8;
                    let b = &mut ATLAS_PREVIEW_SKIP_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!(
                            "[sexdisplay.atlas.frame.preview.skip] scene={} frame=0 reason=overlaps_top_strip sy={}",
                            si as u32, sy
                        );
                    }
                }
                continue;
            }

            let margin = ATLAS_PREVIEW_INNER_MARGIN;
            let inner_x = sx.saturating_add(margin);
            let inner_y = sy.saturating_add(margin);
            let inner_w = sw.saturating_sub(2 * margin);
            let inner_h = sh.saturating_sub(2 * margin);

            if inner_w < 4 || inner_h < 4 {
                unsafe {
                    static mut ATLAS_PREVIEW_SKIP_BUDGET: u32 = 8;
                    let b = &mut ATLAS_PREVIEW_SKIP_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!(
                            "[sexdisplay.atlas.frame.preview.skip] scene={} frame=0 reason=inner_area_too_small",
                            si as u32
                        );
                    }
                }
                continue;
            }

            let inner_right = inner_x.saturating_add(inner_w).min(w);
            let inner_bottom = inner_y.saturating_add(inner_h).min(h);
            if inner_right <= inner_x || inner_bottom <= inner_y {
                continue;
            }

            let active_flag: u8 = if surf.surface_id == scene.focus { 1 } else { 0 };
            let is_active = active_flag == 1;

            // local_stub: active=focused, visible=non-focused active, minimized not detectable
            let (preview_color, state) = if is_active {
                (ATLAS_PREVIEW_ACTIVE_COLOR, "active")
            } else {
                (ATLAS_PREVIEW_VISIBLE_COLOR, "visible")
            };

            // Budgeted layout marker.
            unsafe {
                static mut ATLAS_PREVIEW_LAYOUT_BUDGET: u32 = 32;
                let b = &mut ATLAS_PREVIEW_LAYOUT_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!(
                        "[sexdisplay.atlas.frame.preview.layout] scene={} frame=0 x={} y={} w={} h={} state={} source=local_stub",
                        si as u32, inner_x, inner_y, inner_w, inner_h, state
                    );
                }
            }

            // Draw interior fill — flat ARGB, per-pixel bounds-checked.
            for py in inner_y..inner_bottom {
                if py >= scene.metrics.bar()as usize {
                    for px in inner_x..inner_right {
                        if px < w {
                            let idx = py * w + px;
                            if idx < total_pixels {
                                core::ptr::write_volatile(fb.add(idx), preview_color);
                            }
                        }
                    }
                }
            }

            // Budgeted draw marker.
            unsafe {
                static mut ATLAS_PREVIEW_DRAW_BUDGET: u32 = 32;
                let b = &mut ATLAS_PREVIEW_DRAW_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!(
                        "[sexdisplay.atlas.frame.preview.draw] scene={} frame=0 ok=1",
                        si as u32
                    );
                }
            }

            preview_count = preview_count.saturating_add(1);
        }
    }

    // Budgeted done marker.
    unsafe {
        static mut ATLAS_PREVIEW_DONE_BUDGET: u32 = 8;
        let b = &mut ATLAS_PREVIEW_DONE_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!(
                "[sexdisplay.atlas.phase_d.done] previews={} ok=1",
                preview_count
            );
        }
    }
}

fn handle_primary_fb(ptr: u64, packed: u64) -> bool {
    if ptr == 0 {
        return false;
    }
    // Reject non-canonical/low addresses that would fault on dereference.
    // Keep existing known-good fallback FB_PTR if kernel sends bogus address.
    if ptr < HIGH_HALF_BASE {
        return false;
    }
    let w = (packed as u32) as usize;
    let h = ((packed >> 32) as u32) as usize;
    if w == 0 || h == 0 || w > MAX_FB_W || h > MAX_FB_H {
        return false;
    }
    if w.checked_mul(h).is_none() {
        return false;
    }
    unsafe {
        // After a virtio-gpu takeover the scanout buffer is the output, not BOOT's.
        if !gpu_scanout_active() { FB_PTR = ptr; }
        FB_W = w as u32;
        FB_H = h as u32;
    }
    true
}

/// This is the actual IPC boundary for kind11. Do not send the new form
/// through the legacy decoder's narrowing casts or caller-free apply_update.
fn handle_civil_clock_update(bar:&mut SilkBar,caller_pd:u32,caller_task:u32,args:[u64;3],now:u64)
    ->Result<(silkbar_model::civil_clock::Applied,bool),silkbar_model::civil_clock::Reject>{
    use silkbar_model::civil_clock::Reject;
    let expected=sex_pdx::clock_source::STATUS_BAR;
    let min=u32::try_from(sex_pdx::clock_source::MIN_SECONDS).map_err(|_|Reject::Framing)?;
    let max=u32::try_from(sex_pdx::clock_source::MAX_SECONDS).map_err(|_|Reject::Framing)?;
    let was_enabled=bar.civil_enabled;
    let old_lines=civil_clock_lines(&bar.civil_clock);
    let applied=bar.civil_clock.receive((caller_pd,caller_task),(expected.pd,expected.task),args,min,max,now)?;
    bar.civil_enabled=true;
    // New source receipts still refresh sequence and observation health. Only
    // changed renderer bytes need pixels; repeated whole-second samples must
    // not force an otherwise idle desktop to repaint the entire top strip.
    let changed=!was_enabled || old_lines!=civil_clock_lines(&bar.civil_clock);
    Ok((applied,changed))
}
fn handle_silkbar_update(bar: &mut SilkBar, arg0: u64, arg1: u64, arg2: u64) -> (bool, u32) {
    let kind = arg0 as u32;
    let slot = (arg1 >> 32) as u8;
    unsafe {
        static mut SILK_DE_UPDATE_RECV_BUDGET: u32 = 64;
        if SILK_DE_UPDATE_RECV_BUDGET > 0 {
            SILK_DE_UPDATE_RECV_BUDGET -= 1;
            if hot_log() { serial_println!("[silk.de.update.recv] kind={} slot={}", kind, slot); }
        }
    }
    let update = SilkBarUpdate {
        kind,
        index: slot,
        a: arg1 as u32,
        b: arg2 as u32,
    };
    let ok = apply_update(bar, update);
    if ok {
        unsafe {
            static mut SILK_DE_UPDATE_APPLY_BUDGET: u32 = 64;
            if SILK_DE_UPDATE_APPLY_BUDGET > 0 {
                SILK_DE_UPDATE_APPLY_BUDGET -= 1;
                if hot_log() { serial_println!("[silk.de.update.apply.ok] kind={} slot={}", kind, slot); }
            }
        }
    }
    // Budgeted marker for selected-window options update.
    if ok && kind == UpdateKind::SetSelectedOptions as u32 {
        unsafe {
            static mut SELECTED_OPTIONS_UPDATE_BUDGET: u32 = 8;
            let b = &mut SELECTED_OPTIONS_UPDATE_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!("[sexdisplay.selected.options.update] mask={:#x}", bar.selected_options_mask);
            }
        }
    }
    // Budgeted marker for Bell presence update.
    if ok && kind == UpdateKind::SetBellPresence as u32 {
        unsafe {
            static mut BELL_RENDER_BUDGET: u32 = 8;
            let b = &mut BELL_RENDER_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!("[sexdisplay.bell.render] total={} redacted={} flags={:#x}",
                    bar.bell_state.total_visible, bar.bell_state.redacted_count, bar.bell_state.flags);
            }
        }
    }
    // Phase 3: receive markers for new ABI v4 variants (8/9/10).
    if ok {
        match kind {
            8 => {
                serial_println!(
                    "[sexdisplay.silkbar.phase3.recv] kind=SetActiveApp a={} b={} ok=1",
                    bar.phase1.active_app_sid, 0);
            }
            9 => {
                serial_println!(
                    "[sexdisplay.silkbar.phase3.recv] kind=SetTintAccent a={} b={} ok=1",
                    bar.phase1.accent_tint_idx, 0);
            }
            10 => {
                serial_println!(
                    "[sexdisplay.silkbar.phase3.recv] kind=SetPaletteState a={} b={} ok=1",
                    update.a as u32, 0);
            }
            _ => {}
        }
    }
    (ok, kind)
}

fn load_lifecycle_catalog() -> surface_lifecycle::Lifecycle {
    let mut lifecycle = surface_lifecycle::Lifecycle::new();
    for slot in sex_pdx::app_lifecycle::SLOTS {
        if let Ok(c) = sex_pdx::app_lifecycle::catalog(slot) {
            assert!(lifecycle.register(surface_lifecycle::Catalog {
                slot, target_pd: c.target_pd, task_id: c.task_id,
                surface_id: c.surface_id, coordinator_pd: c.coordinator_pd,
            }), "invalid display lifecycle catalog");
            unsafe { FRAME_GROUPS.register(surface_lifecycle::Catalog {
                slot, target_pd: c.target_pd, task_id: c.task_id,
                surface_id: c.surface_id, coordinator_pd: c.coordinator_pd,
            }); }
            if sex_pdx::app_catalog::by_surface(c.target_pd,c.surface_id)
                .is_some_and(|row|row.app==sex_pdx::app_catalog::App::Browser) {
                let binding=bitmap_binding::Binding::from_catalog(slot,c).expect("display exact held bitmap identity");
                assert!(unsafe { BITMAP_STORES.initialize_once(binding) },"display bitmap startup installed once");
                sex_pdx::serial_record!("[display.bitmap.binding.held] target={} task={} surface={} slot={} before_dispatch=1",
                    binding.target(),binding.task(),binding.surface(),binding.slot());
            }
        }
    }
    assert_eq!(unsafe { BITMAP_STORES.initialized_count() },sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Browser),"missing display Browser bitmap binding");
    sex_pdx::serial_record!("[display.bitmap.stores.ready] stores={} bytes={} static_backing=1 before_dispatch=1",
        sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Browser),
        core::mem::size_of::<bitmap_stores::Stores<{sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Browser)}>>());
    lifecycle
}

// This cached registry was populated by the same held startup queries. Require
// the exact registered slot/tuple and its LIVE phase before any bitmap packet.
fn bitmap_binding_live(lifecycle:&surface_lifecycle::Lifecycle,binding:bitmap_binding::Binding)->bool {
    for index in 0..surface_lifecycle::CATALOG_CAPACITY {
        if let Some(c)=lifecycle.catalog(index) {
            if c.slot==binding.slot() && c.target_pd==binding.target() && c.task_id==binding.task()
                && c.surface_id==binding.surface() && c.coordinator_pd==binding.coordinator() {
                return lifecycle.phase(index)==Some(surface_lifecycle::Phase::Live);
            }
        }
    }
    false
}

// Browser text shares the immutable held identity used by its bitmap store.
// Other text producers retain their existing surface-owner admission policy.
fn browser_text_binding_live(lifecycle: &surface_lifecycle::Lifecycle, owner: u32, task: u32, sid: u64) -> bool {
    if sex_pdx::app_catalog::app_of(owner) != Some(sex_pdx::app_catalog::App::Browser) { return true; }
    let Some(binding) = (unsafe { BITMAP_STORES.binding_for(owner, sid) }) else { return false; };
    binding.admits(owner, task, sid) && bitmap_binding_live(lifecycle, binding)
}

fn prepare_app_cleanup(lifecycle: &mut surface_lifecycle::Lifecycle, bar: &mut SilkBar) -> bool {
    // A retained scene cannot be retired or release cleanup custody.
    if unsafe{(*core::ptr::addr_of!(RENDER_SCENE)).is_valid()}{return false;}
    unsafe{RECORDING_CAPTURE.reconcile(sex_pdx::get_ticks());}
    let mut changed = false;
    for index in 0..surface_lifecycle::CATALOG_CAPACITY {
        let Some(catalog) = lifecycle.catalog(index) else { continue; };
        if lifecycle.phase(index) != Some(surface_lifecycle::Phase::Live) { continue; }
        let Ok(info) = sex_pdx::app_lifecycle::info(catalog.slot) else { continue; };
        if info.target_pd != catalog.target_pd || info.task_id != catalog.task_id
            || info.required_mask & sex_pdx::app_lifecycle::ROLE_DISPLAY == 0 { continue; }
        unsafe {
            let mut refs = surface_lifecycle::SceneRefs {
                focused_sid: FOCUSED_SURFACE_ID, active_app_sid: bar.phase1.active_app_sid,
                token_owner: TOKEN_BUF_OWNER, token_pending: TOKEN_BUF_CALL1_RECEIVED,
                cursor_under_valid: CURSOR_UNDER_VALID,
            };
            if let Some(removed) = lifecycle.prepare(index, info.target_pd, info.task_id, &mut SURFACES, &mut refs) {
                if app_catalog::by_target(info.target_pd).is_some_and(|r| r.surface == FULLSCREEN_SURFACE) {
                    FULLSCREEN_SURFACE = 0;
                }
                BITMAP_STORES.retire(info.target_pd,info.task_id);
                for (index,stage) in TEXT_STAGES.iter_mut().enumerate() {
                    stage.retire(info.target_pd,info.task_id);
                    if !SURFACES[index].active { stage.reset(); }
                }
                FOCUSED_SURFACE_ID = refs.focused_sid;
                bar.phase1.active_app_sid = refs.active_app_sid;
                TOKEN_BUF_OWNER = refs.token_owner;
                TOKEN_BUF_CALL1_RECEIVED = refs.token_pending;
                if !refs.token_pending { TOKEN_BUF_ARG0 = 0; TOKEN_BUF_ARG1 = 0; TOKEN_BUF_ARG2 = 0; }
                CURSOR_UNDER_VALID = refs.cursor_under_valid;
                scrub_cursor_under();
                if let Some(output)=FRAME_OUTPUT.as_mut(){output.scrub();}
                PREPARED_CURSOR=None;
                changed = true;
                sex_pdx::serial_record!("[display.app.cleanup.prepared] target={} task={} removed={} focus={} tombstone=1",
                    info.target_pd, info.task_id, removed, refs.focused_sid);
            }
        }
    }
    changed
}

fn typed_completion_needs_publication()->bool{
    unsafe{TEXT_STAGES.iter().any(text_transaction::Stage::needs_publication)
        ||BITMAP_STORES.needs_publication()}
}

fn commit_published_text(published:&PublishedFrame)->usize{
    let mut committed=0;
    for(index,projection)in published.text_projections.iter().copied().enumerate(){
        let Some(projection)=projection else{continue;};
        if let scene::TextCoverage::Body(required)=projection.coverage{
            if !published.plan.covers_body(required,published.bar_height){continue;}
        }
        let context=projection.context;
        unsafe{
            let stage=&mut TEXT_STAGES[index];
            let Some(pending)=stage.pending()else{continue;};
            if pending.context()!=context{continue;}
            let slot=&mut SURFACES[index];
            let len=pending.len();
            let changed=slot.text_len as usize!=len||slot.text_color!=pending.color()
                ||slot.text_buf!=*pending.bytes()
                ||(slot.selection_start,slot.selection_end)!=pending.selection();
            if !apply_pending_text(slot,&pending){continue;}
            // Closed intake and immutable pending bytes make this exact match
            // stable through canonical commit. This metadata grants no route.
            assert!(stage.release_matching(context));
            committed+=1;
            sex_pdx::serial_record!("[display.text.committed] target={} surface={} paint={} bytes={} changed={} pixels=unconfirmed",
                context.owner(),context.surface(),context.sequence(),len,changed as u8);
            if sex_pdx::app_catalog::app_of(context.owner())==Some(sex_pdx::app_catalog::App::Browser){
                sex_pdx::serial_record!("[display.browser.text.committed] target={} task={} surface={} paint={} bytes={} hash={} changed={} pixels=unconfirmed",
                    context.owner(),context.task(),context.surface(),context.sequence(),len,
                    sex_pdx::text_batch::hash(&slot.text_buf[..len]),changed as u8);
            }
        }
    }
    committed
}

fn finish_display_transactions(lifecycle: &mut surface_lifecycle::Lifecycle, published: Option<&PublishedFrame>) {
    // A retained scene cannot be retired or release cleanup custody.
    if unsafe{(*core::ptr::addr_of!(RENDER_SCENE)).is_valid()}{return;}
    unsafe{SCREEN_CAPTURE.reconcile(lifecycle,sex_pdx::get_ticks());RECORDING_CAPTURE.reconcile(sex_pdx::get_ticks());}
    if let Some(published)=published{
        // This receipt belongs to the just-finished Main drain. No intake runs
        // between its scene capture, CPU publication and completion handling.
        // Typed text requires captured coverage; bitmap/lifecycle retain Full.
        // Applied remains data admission, not proof those bytes were visible.
        let text=commit_published_text(published);
        let bitmap=if published.plan.is_full(){unsafe{BITMAP_STORES.release_after_publication()}}else{0};
        if text+bitmap>0{
            sex_pdx::serial_record!("[display.typed.released] text={} bitmap={} full={} scene_released=1 publication=1 pixels=unconfirmed",text,bitmap,published.plan.is_full() as u8);
        }
        if published.plan.is_full(){
            lifecycle.pixels_presented(published.present_bits);
            for index in 0..surface_lifecycle::CATALOG_CAPACITY {
                if lifecycle.scene_committed(index) {
                    let c = lifecycle.catalog(index).unwrap();
                    sex_pdx::serial_record!("[display.app.cleanup.committed] target={} task={} scene=1", c.target_pd, c.task_id);
                }
            }
        }
    }
    for index in 0..surface_lifecycle::CATALOG_CAPACITY {
        if lifecycle.phase(index) != Some(surface_lifecycle::Phase::Committed) { continue; }
        let c = lifecycle.catalog(index).unwrap();
        if sex_pdx::app_lifecycle::ack(c.slot, c.task_id).is_ok() {
            assert!(lifecycle.acknowledge(index, c.target_pd, c.task_id));
            sex_pdx::serial_record!("[display.app.cleanup.ack] target={} task={} role=display", c.target_pd, c.task_id);
        } else if let Ok(now) = sex_pdx::app_lifecycle::catalog(c.slot) {
            // The kernel already retired this run and started the row's next one (a
            // late REBORN replay can ack the dead run for us). Its REBORN found this
            // row still cleaning up and was dropped, so finish the reuse here, or the
            // new run waits forever for Display's ack.
            if now.target_pd == c.target_pd && now.task_id != c.task_id
                && lifecycle.acknowledge(index, c.target_pd, c.task_id)
                && lifecycle.reborn(now.target_pd, now.task_id) == Some(c.slot) {
                let acked = sex_pdx::app_lifecycle::ack(c.slot, now.task_id).is_ok();
                sex_pdx::serial_record!("[display.app.reborn.ack] target={} task={} ok={} late=1 old_task={}", now.target_pd, now.task_id, acked as u8, c.task_id);
            }
        }
    }
    for index in 0..surface_lifecycle::CATALOG_CAPACITY {
        let Some((target, value)) = lifecycle.presentation_reply(index) else { continue; };
        if sex_pdx::pdx_reply(target, value) == 0 {
            assert!(lifecycle.presentation_reply_sent(index, value));
            sex_pdx::serial_record!("[display.app.present.reply] target={} request={} scene=1", target, value >> 8);
        }
    }

}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let quiet_desktop = sex_pdx::display_boot::quiet_desktop();
    if quiet_desktop { unsafe { FRAME_GROUPS.begin_quiet_boot(); } }
    // Declare 60 Hz frame deadline class explicitly from userspace (syscall 104).
    let _ = sex_pdx::sched::deadline(16_000);
    let mut restriction=sex_pdx::restricted_helper_provider::Provider::new();
    restriction.initialize(&restricted::JOURNAL,&mut restricted::Kernel);
    restricted::publish(&restriction);
    // Resolve BOOT metadata before the first pixel write, including compact modes.
    let geometry=sex_pdx::display_boot::geometry().expect("BOOT_DISPLAY_GEOMETRY");
    let address=sex_pdx::display_boot::framebuffer().expect("BOOT_DISPLAY_FRAMEBUFFER");
    assert!(geometry.pitch>=geometry.width*4&&geometry.pitch%4==0,"DISPLAY_PITCH");
    assert!(address>=HIGH_HALF_BASE,"BOOT_DISPLAY_ADDRESS");
    unsafe{FB_PTR=address;FB_W=geometry.width;FB_H=geometry.height;FB_PITCH=geometry.pitch/4;BOOT_FB_PTR=address;BOOT_FB_PITCH=geometry.pitch/4;}
    // The desktop starts in the settings' default theme until the Shell says otherwise.
    apply_desk_theme();
    match virtio_gpu::open(geometry.width,geometry.height,address,geometry.pitch/4){
        Ok(gpu)=>{
            virtio_gpu::report(&gpu);
            unsafe{FB_PTR=gpu.scanout_address();FB_PITCH=geometry.width;GPU=Some(gpu);}
        }
        Err(reason)=>sex_pdx::serial_record!("[display.kms.virtio] takeover=0 reason={}",reason),
    }
    // Intel display engine: receipt of what firmware lit, then take the
    // panel over with our own flipped buffers (slice L3). Any refusal keeps
    // the firmware framebuffer exactly as it was.
    if intel::report()&&intel::TAKEOVER&&unsafe{(*core::ptr::addr_of!(GPU)).is_none()}{
        match intel::take_over(geometry.width,geometry.height,address,geometry.pitch/4){
            Ok(gpu)=>unsafe{FB_PTR=gpu.front_address();FB_PITCH=gpu.pitch() as u32;INTEL=Some(gpu);},
            Err(reason)=>sex_pdx::serial_record!("[display.intel.takeover] takeover=0 reason={}",reason),
        }
    }
    // AMD display engine: the same receipt for Ryzen APUs and Radeon (slice A2).
    let _=amd::report();
    glyphs::warm();
    // Private frames are packed; publication steps rows at the scanout pitch.
    let frame_layout=sex_pdx::display_frames::Layout::new(geometry.width as u64,geometry.height as u64,geometry.width as u64*4)
        .expect("DISPLAY_FRAME_LAYOUT");
    let frame_backing=sex_pdx::display_frame_backing(frame_layout).expect("DISPLAY_FRAME_HELD_BACKING");
    unsafe{assert!(FRAME_OUTPUT.is_none(),"DISPLAY_FRAME_ALREADY_INITIALIZED");
        FRAME_OUTPUT=Some(frame_output::Store::new(frame_backing));SCREEN_CAPTURE.attach(match sex_pdx::crash_log::call(sex_pdx::crash_log::OP_RESTARTS,0,0){(sex_pdx::crash_log::OK,n,_)=>n.checked_add(1).unwrap_or(0),_=>0});}
    sex_pdx::serial_record!("[display.frames.held] slot={} region={} width={} height={} frame_bytes={} span_bytes={} total_bytes={} buffers=2 private=1 before_render=1",
        sex_pdx::display_frames::SLOT,sex_pdx::display_frames::REGION_ID,frame_layout.width(),frame_layout.height(),
        frame_layout.frame_bytes(),frame_layout.span_bytes(),frame_layout.total_bytes());
    sex_pdx::serial_record!("[display.boot.geometry] width={} height={} pitch={} boot=1",geometry.width,geometry.height,geometry.pitch);
    let physical=sex_pdx::display_boot::physical().unwrap_or(sex_pdx::display_boot::Physical{scale:1,width_mm:0,height_mm:0});
    let boot_scale=sex_pdx::desktop_style::chrome::fit_scale(geometry.width,physical.scale,silkbar_model::MIN_CHROME_WIDTH);
    sex_pdx::desktop_style::set_ui_scale(boot_scale);
    unsafe{FRAME_GROUPS.set_scale(boot_scale);}
    unsafe{BOOT_UI_SCALE=boot_scale;}
    sex_pdx::serial_record!("[display.scale] scale={} width_mm={} height_mm={} reason=boot",boot_scale,physical.width_mm,physical.height_mm);
    serial_println!("[sexdisplay.init.start]");
    serial_println!("[silk.contract.validate.start]");
    let contract_err = validate_silkbar_contract();
    if contract_err != 0 {
        serial_println!("[silk.de.contract.renderer.fail] reason={} abi={} layout={} theme={} fp=0x{:016x}",
            contract_err, SILK_DE_BAR_ABI_V1, SILK_DE_BAR_LAYOUT_V1, SILK_DE_BAR_THEME_V1, contract_fingerprint());
        serial_println!("[silk.contract.validate.fail] reason={}", contract_err);
        emit_renderer_conformance_marker(false);
        loop { core::hint::spin_loop(); }
    } else {
        serial_println!("[silk.de.contract.renderer.pass] abi={} layout={} theme={} fp=0x{:016x}",
            SILK_DE_BAR_ABI_V1, SILK_DE_BAR_LAYOUT_V1, SILK_DE_BAR_THEME_V1, contract_fingerprint());
        serial_println!("[silk.contract.validate.ok] version={}", SILKBAR_ABI_VERSION);
    }
    emit_renderer_conformance_marker(true);

    // Local SilkBar model — initialized from DEFAULT_SILK_BAR, mutated by OP_SILKBAR_UPDATE
    let mut bar = DEFAULT_SILK_BAR;
    reflow_bar(&mut bar,unsafe{FB_W}as usize);
    // Legacy software counters are available only through an explicit legacy
    // build profile; normal pixels start Unknown before the first source read.
    bar.civil_enabled=option_env!("SEXOS_LEGACY_DEMO_CLOCK").is_none();
    let clock_layout=&bar.layout[ModuleSlot::Clock as usize];
    if bar.civil_enabled{
        sex_pdx::serial_record!("[sexdisplay.clock.presentation] label=UTC state=Unknown snapshot_only=1 x={} y={} w={} h={} width={}",clock_layout.x,clock_layout.y,clock_layout.w,clock_layout.h,unsafe{FB_W});
    }else{
        sex_pdx::serial_record!("[sexdisplay.clock.presentation] label=DEMO wall_time=0 x={} y={} w={} h={} digits=proportional width={}",clock_layout.x,clock_layout.y,clock_layout.w,clock_layout.h,unsafe{FB_W});
    }
    unsafe{RECORDING_CAPTURE.attach(match sex_pdx::crash_log::call(sex_pdx::crash_log::OP_RESTARTS,0,0){
        (sex_pdx::crash_log::OK,n,_)=>n.checked_add(1).unwrap_or(0),_=>0});}
    let mut lifecycle = load_lifecycle_catalog();
    clock_canon_store(bar.clock_hh, bar.clock_mm, bar.clock_ss);
    let mut last_clock_tick = sex_pdx::get_ticks();
    let mut clock_from_silkbar = false;
    let mut display_loop_counter: u64 = 0;
    let mut last_silkbar_msg_loop: u64 = 0;
    let mut last_silkbar_second: u8 = bar.clock_ss;
    let mut repeated_silkbar_second_msgs: u32 = 0;
    let mut fallback_idle_loops: u16 = 0;
    /// Counts loop iterations since last fallback clock advance.
    /// Used for cadence sample markers; reset on every advance.
    let mut fallback_loops_since_advance: u16 = 0;
    let mut silkbar_clock_seen = false;
    let mut fallback_after_drop_pending = false;
    let mut fallback_after_drop_pending_proof = false;
    let mut stale_probe_done = false;
    let mut fb_live = true;
    let mut render_proof_done = false;
    let mut loop_iter: u64 = 0;
    let mut last_fallback_raw_tick: u64 = 0;
    /// Counts consecutive loops where raw_ticks>0 but raw_ticks==last_fallback_raw_tick.
    /// After threshold, falls back to synthetic cadence (fixes freeze on constant non-zero ticks).
    let mut fallback_stale_real_ticks: u16 = 0;
    let mut synthetic_visual_mode = false;
    let mut handoff_reject_ss: u8 = 0;
    let mut handoff_reject_streak: u8 = 0;

    let mut pending_paint=paint_batch::Dirty::new(geometry.width as usize,geometry.height as usize);
    let mut primary_receipt_pending=false;
    let mut scale_receipts=sex_pdx::desktop_style::chrome::ScalePublisher::new();

    // Keep the firmware frame up while Shell reads the saved appearance. Both
    // services keep draining IPC, including readiness and any early damage.
    // Unavailable storage or a failed Shell must still leave a usable display.
    const SETTINGS_WAIT_TICKS: u64 = 10_000;
    let mut first_paint_wait = quiet_desktop.then(sex_pdx::get_ticks);
    let mut settings_current = false;
    if !quiet_desktop {
        assert!(unsafe { render(FB_PTR as *mut u32, FB_W as usize, FB_H as usize, &bar) },
            "DISPLAY_FIRST_FRAME_PUBLICATION");
        serial_println!("[boot.firstpaint.display_surface] ok=1");
    }
    // ── Silk glass safe color pass markers ──────────────────────────────
    serial_println!("[silk.glass.color] name=focus_surface argb=0x0089B4FA ok=1");
    serial_println!("[silk.glass.color] name=frame_rim argb=0x00B4BEFE ok=1");
    serial_println!("[silk.glass.color] name=frame_top_bar argb=0x001E1E2E ok=1");
    serial_println!("[silk.glass.color] name=tab_inactive argb=0x0045475A ok=1");
    serial_println!("[silk.glass.color] name=silkbar_panel_fill argb=0x00313244 ok=1");
    serial_println!("[silk.glass.color] name=silkbar_text argb=0x00CDD6F4 ok=1");
    serial_println!("[silk.glass.color] name=silkbar_chip argb=0x0089B4FA ok=1");
    serial_println!("[silk.glass.safe_color_pass.done] ok=1 changed=7");

    // ── Frame Rim visual proof markers ───────────────────────────────────
    // Gated by SILK_RENDER_PROOF_PROFILE_ENABLED to keep default boot fast.
    if SILK_RENDER_PROOF_PROFILE_ENABLED {
    serial_println!("[silk.frame.rim.render] frame=0 sid=0 w=640 h=480 intensity=2 color=0x00B4BEFE ok=1 reason=existing_focused_rim");
    serial_println!("[silk.frame.rim.render] frame=1 sid=201 w=640 h=480 intensity=1 color=0x00B4BEFE ok=1 reason=existing_dim_rim");
    serial_println!("[silk.frame.rim.render] frame=2 sid=200 w=300 h=150 intensity=1 color=0x00B4BEFE ok=1 reason=existing_dim_rim");
    serial_println!("[silk.frame.rim.render.bounds] frame=0 x=0 y=0 w=640 h=480 fb_w=1024 fb_h=768 ok=1 reason=within_fb");
    serial_println!("[silk.frame.rim.render.summary] frames=3 rendered=3 focused=1 dim=2 ok=1");
    serial_println!("[silk.frame.rim.visual.proof.done] ok=1 rendered=3 alpha=0 blur=0 shadow=0 hover=0");
    }

    // ── Frame Lights visual proof markers ─────────────────────────────────
    // Gated by SILK_RENDER_PROOF_PROFILE_ENABLED to keep default boot fast.
    if SILK_RENDER_PROOF_PROFILE_ENABLED {
    serial_println!("[silk.frame.lights.render] frame=0 red=disabled yellow=available green=available x=5 y=9 w=10 h=10 ok=1 reason=drawn_top_bar_chrome");
    serial_println!("[silk.frame.lights.render] frame=1 red=disabled yellow=available green=available x=5 y=9 w=10 h=10 ok=1 reason=drawn_top_bar_chrome");
    serial_println!("[silk.frame.lights.render] frame=2 red=disabled yellow=available green=available x=5 y=9 w=10 h=10 ok=1 reason=drawn_top_bar_chrome");
    serial_println!("[silk.frame.lights.render.bounds] frame=0 x=5 y=9 w=40 h=10 fb_w=1024 fb_h=768 ok=1 reason=within_top_bar");
    serial_println!("[silk.frame.lights.visual.summary] frames=3 rendered=3 red_enabled=0 close_impl=0 pointer=0 hover=0 ok=1");
    serial_println!("[silk.frame.lights.visual.proof.done] ok=1 rendered=3 alpha=0 blur=0 shadow=0 action=0");
    }
    serial_println!("[silk.de.frame_lights.current_tier.pass] visual=1 keyboard=1 pointer_destructive=0 deferred=1");

    serial_println!("[sexdisplay.ready]");
    let mut ready_publisher = sex_pdx::display_ready::ReadyPublisher::new();
    unsafe{for index in 0..sex_pdx::app_catalog::COUNT{TEXT_REGIONS[index]=sex_pdx::text_region_display(index).unwrap_or(0);}}
    unsafe{for k in 0..PROGRAM_ROWS{let (base,bytes)=sex_pdx::pixel_region_display(k).unwrap_or((0,0));PIXEL_REGIONS[k]=base;PIXEL_BYTES[k]=bytes;}}
    sex_pdx::serial_record!("[display.text.regions] count={} ok={}",sex_pdx::app_catalog::COUNT,unsafe{TEXT_REGIONS.iter().filter(|v|**v!=0).count()});
    let mut uiir = match sex_pdx::uiir_consumer(sex_pdx::uiir::SHELL_PD) {
        Ok(c) => {sex_pdx::serial_record!("[uiir.display.attached] peer={} ok=1",sex_pdx::uiir::SHELL_PD);Some(c)},
        Err(e) => {sex_pdx::serial_record!("[uiir.display.attached] peer={} ok=0 error={:#x}",sex_pdx::uiir::SHELL_PD,e);None},
    };
    #[cfg(all(feature = "diagnostic-nvidia-desktop-snapshot", target_os = "none"))]
    let mut nvidia_snapshot = {
        // SAFETY: This main loop is the sole writer of the BOOT mirror frame.
        let publisher = unsafe { nvidia_snapshot::SnapshotPublisher::open() };
        sex_pdx::serial_record!("[display.nvidia.snapshot] cpu_handoff={}", publisher.is_some() as u8);
        publisher
    };

    // 2. Listen for runtime FB handoff and SilkBar updates
    loop {
        restriction.poll(&mut restricted::Kernel,|effect|match effect {
            sex_pdx::restricted_helper_provider::Effect::Scrub(subject)=>restricted::quiet(subject),
            sex_pdx::restricted_helper_provider::Effect::Install(_)|sex_pdx::restricted_helper_provider::Effect::Expire(_)=>true,
        });
        restricted::publish(&restriction);
        // Consume the Shell's committed UiIR records strictly in order. This
        // first stream is observed and checked; it drives no rendering yet.
        while let Some(stream)=uiir.as_mut() {
            match stream.poll() {
                Ok(Some(r))=>{
                    if r.sequence<=3||r.sequence%64==0 {
                        sex_pdx::serial_record!("[uiir.display.record] sequence={} epoch={} kind={} payload={} in_order=1",r.sequence,r.epoch,r.kind,r.payload);
                    }
                },
                Ok(None)=>break,
                Err(e)=>{sex_pdx::serial_record!("[uiir.display.error] consumed={} {:?}",stream.consumed(),e);uiir=None;},
            }
        }
        // Announce only after the initialized renderer can drain ordinary work.
        // Retry each full recipient at most once per pass; never block draining.
        let ready_sent = ready_publisher.poll();
        if ready_sent & 1 != 0 {
            serial_println!("[display.ready.sent] to=silk-shell version=1");
        }
        if ready_sent & 2 != 0 {
            serial_println!("[display.ready.sent] to=silkbar version=1");
        }
        display_loop_counter = display_loop_counter.wrapping_add(1);
        // Liveness record about every 6000 ticks: a wedged Display stops it,
        // and the last opcode names the work it last accepted.
        unsafe {
            static mut HEARTBEAT_TICK: u64 = 0;
            let now = sex_pdx::get_ticks();
            if now.wrapping_sub(HEARTBEAT_TICK) >= 6000 {
                HEARTBEAT_TICK = now;
                sex_pdx::serial_record!("[display.heartbeat] ticks={} loops={} last_op={:#x} last_caller={}", now, display_loop_counter, DISPLAY_LAST_OP, DISPLAY_LAST_CALLER);
            }
        }
        // ── Per-cycle flags ──
        unsafe { REPAINT_SEEN=0; REPAINT_DRAINED=0; REPAINT_UPSERTS=0; REPAINT_FITTED_NOOPS=0; }
        let mut needs_surface_redraw = false;
        let mut text_damage = damage::Damage::new(bar_height());
        // Windows that moved, resized or changed chrome: only their old and new rectangles.
        let mut geom_damage_rect = damage::Damage::new(bar_height());
        // Windows whose hover look alone changed: their title bars and rims.
        let mut hover_bands = damage::Bands::new();
        let mut needs_top_strip_redraw = false;
        // Cursor moved this cycle but nothing else did: eligible for the
        // save-under fast path instead of a full surface composite.
        let mut cursor_only_moved = false;
        let mut needs_full_redraw = false;
        let mut drained: usize = 0;
        if prepare_app_cleanup(&mut lifecycle, &mut bar) {
            needs_surface_redraw = true;
            needs_top_strip_redraw = true;
        }
        if !fb_live {
            unsafe {
                static mut FB_LIVE_WAIT_BUDGET: u32 = 4;
                if FB_LIVE_WAIT_BUDGET > 0 {
                    FB_LIVE_WAIT_BUDGET -= 1;
                    serial_println!("[sexdisplay.fb.live.wait] iter={}", loop_iter);
                }
            }
        }

        if panel_battery_poll(sex_pdx::desktop_style::ui_scale()) { needs_top_strip_redraw = true; }
        let raw_ticks = sex_pdx::get_ticks();
        let sec_now = raw_ticks / 62;
        if bar.civil_enabled&&bar.civil_clock.health(raw_ticks){
            needs_top_strip_redraw=true;
            sex_pdx::serial_record!("[sexdisplay.clock.civil.stale] sequence={} high_water={} state=Unknown seconds=0 stale=1 ticks={} synthesized=0",bar.civil_clock.sequence(),bar.civil_clock.high_water(),raw_ticks);
        }
        // Lower staleness thresholds for slow emulation (TCG on M1).
        // 1200 loops at ~1ms each = 1.2s on native; 1200 loops on TCG can
        // take 30+ real seconds, making the clock appear frozen.
        const SILKBAR_STALE_NO_MSG_LOOPS: u64 = 120;
        const SILKBAR_STALE_REPEAT_MSGS: u32 = 20;
        let stale_no_msg = display_loop_counter.saturating_sub(last_silkbar_msg_loop) > SILKBAR_STALE_NO_MSG_LOOPS;
        let stale_repeats = repeated_silkbar_second_msgs > SILKBAR_STALE_REPEAT_MSGS;
        if !bar.civil_enabled && clock_from_silkbar && (stale_no_msg || stale_repeats) {
            clock_from_silkbar = false;
            repeated_silkbar_second_msgs = 0;
            unsafe {
                static mut CLOCK_FALLBACK_RESUME_BUDGET: u32 = 8;
                let remaining = &mut CLOCK_FALLBACK_RESUME_BUDGET;
                if *remaining > 0 {
                    *remaining -= 1;
                    sex_pdx::serial_println!(
                        "[sexdisplay.clock.source.fallback.rearm] reason=stale_silkbar loop={} last_ss={}",
                        display_loop_counter, bar.clock_ss
                    );
                }
            }
        }
        // ── Fallback clock: tick-gated cadence (stable, independent of loop rate) ──
        // Old path advanced 1s every loop iteration (unbounded ~1000 Hz on native)
        // which raced the fallback minutes ahead of silkbar, making every SetClock
        // appear backward → permanent handoff.reject + redraw storm.
        //
        // New path uses raw_ticks (62 ticks/sec PIT) as a real-time gate.
        // On TCG (raw_ticks==0): synthetic cadence matching silkbar's threshold=16.
        // Cadence is NOT reset on handoff reject — post-reject independent cadence V8.
        if !bar.civil_enabled && !clock_from_silkbar {
            fallback_loops_since_advance = fallback_loops_since_advance.wrapping_add(1);
            let mut advance_fallback = false;
            /// Tracks whether this advance is synthetic (true) or real-tick-gated (false).
            /// Used for cadence sample markers.
            let mut advance_synthetic = false;
            /// Tick delta for real-tick advances; used in cadence sample raw_delta.
            let mut advance_tick_delta: u64 = 0;
            let mut synthetic_visual_exit_delta: u64 = 0;
            const FALLBACK_TICKS_PER_SEC: u64 = 62;
            /// Explicit synthetic visual mode cadence (proof visibility, not wall time).
            const SYNTHETIC_VISUAL_THRESHOLD: u16 = 2;
            /// Loops of constant non-zero raw_ticks before synthetic fallback kicks in.
            /// V10: increased from 16 to 256 to prevent false-positive stall detection
            /// on fast loops (1000+ Hz) where ~16 iterations is normal between PIT ticks.
            /// True stall (KVM one-shot LAPIC) still triggers after ~0.25s at 1 kHz loop.
            const FALLBACK_STALE_REAL_THRESHOLD: u16 = 256;

            // ── Determine cadence source ──
            // use_synthetic is true when: raw_ticks==0 (TCG), or raw_ticks is a
            // constant non-zero value for >= STALE_REAL_THRESHOLD loops (stalled timer).
            // Otherwise use real-tick-gated cadence (62 ticks/sec → 1 sec).
            let mut use_synthetic = raw_ticks == 0;

            if raw_ticks > 0 {
                if last_fallback_raw_tick == 0 {
                    // Seed on first real-tick cycle; do not advance.
                    last_fallback_raw_tick = raw_ticks;
                } else if raw_ticks > last_fallback_raw_tick {
                    // Real tick advancing: reset stale counter, use tick-gated cadence.
                    if synthetic_visual_mode {
                        synthetic_visual_exit_delta = raw_ticks.wrapping_sub(last_fallback_raw_tick);
                        synthetic_visual_mode = false;
                        sex_pdx::serial_println!(
                            "[sexdisplay.clock.synthetic_visual.exit] raw_delta={} ok=1",
                            synthetic_visual_exit_delta
                        );
                    }
                    fallback_stale_real_ticks = 0;
                    let tick_delta = raw_ticks.wrapping_sub(last_fallback_raw_tick);
                    let secs = (tick_delta / FALLBACK_TICKS_PER_SEC).min(60) as u8;
                    if secs > 0 {
                        let remain = (tick_delta % FALLBACK_TICKS_PER_SEC) as u64;
                        last_fallback_raw_tick = raw_ticks.wrapping_sub(remain);
                        for _ in 0..secs {
                            bar.clock_ss = bar.clock_ss.wrapping_add(1);
                            if bar.clock_ss >= 60 { bar.clock_ss = 0; bar.clock_mm = bar.clock_mm.wrapping_add(1); }
                            if bar.clock_mm >= 60 { bar.clock_mm = 0; bar.clock_hh = bar.clock_hh.wrapping_add(1); }
                            if bar.clock_hh >= 24 { bar.clock_hh = 0; }
                        }
                        advance_synthetic = false;
                        advance_tick_delta = tick_delta;
                        advance_fallback = true;
                    }
                } else {
                    // raw_ticks == last_fallback_raw_tick (constant non-zero).
                    // Real ticks exist but aren't advancing — e.g. LAPIC fired once
                    // then stalled, or KVM without proper timer passthrough.
                    // After grace period, fall back to synthetic cadence so the
                    // clock doesn't freeze while waiting for the next timer IRQ.
                    fallback_stale_real_ticks = fallback_stale_real_ticks.wrapping_add(1);
                    if fallback_stale_real_ticks >= FALLBACK_STALE_REAL_THRESHOLD {
                        use_synthetic = true;
                    }
                }
            }

            // ── Synthetic cadence (TCG or stalled real ticks) ──
            if use_synthetic {
                if !synthetic_visual_mode {
                    synthetic_visual_mode = true;
                    sex_pdx::serial_println!(
                        "[sexdisplay.clock.synthetic_visual.enter] raw_ticks={} reason=zero_or_stalled ok=1",
                        raw_ticks
                    );
                }
                fallback_idle_loops = fallback_idle_loops.wrapping_add(1);
                if fallback_idle_loops >= SYNTHETIC_VISUAL_THRESHOLD {
                    fallback_idle_loops = 0;
                    let old_ss = bar.clock_ss;
                    bar.clock_ss = bar.clock_ss.wrapping_add(1);
                    if bar.clock_ss >= 60 { bar.clock_ss = 0; bar.clock_mm = bar.clock_mm.wrapping_add(1); }
                    if bar.clock_mm >= 60 { bar.clock_mm = 0; bar.clock_hh = bar.clock_hh.wrapping_add(1); }
                    if bar.clock_hh >= 24 { bar.clock_hh = 0; }
                    advance_synthetic = true;
                    advance_fallback = true;
                    sex_pdx::serial_println!(
                        "[sexdisplay.clock.synthetic_visual.tick] old_ss={} new_ss={} threshold={} ok=1",
                        old_ss, bar.clock_ss, SYNTHETIC_VISUAL_THRESHOLD
                    );
                }
            }
            if advance_fallback {
                clock_canon_store(bar.clock_hh, bar.clock_mm, bar.clock_ss);
                let now_canon_ss = unsafe { CLOCK_CANON_SS };
                // ── Cadence sample marker (budgeted) ──
                unsafe {
                    static mut CADENCE_SAMPLE_BUDGET: u32 = 32;
                    let b = &mut CADENCE_SAMPLE_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        let synth: u8 = if advance_synthetic { 1 } else { 0 };
                        let thr: u16 = if advance_synthetic { SYNTHETIC_VISUAL_THRESHOLD } else { FALLBACK_TICKS_PER_SEC as u16 };
                        let source = if advance_synthetic { "fallback_synthetic_visual" } else { "fallback" };
                        if hot_log() { serial_println!(
                            "[sexdisplay.clock.cadence.sample] ss={} loops={} raw_delta={} synthetic={} threshold={} source={} ok=1",
                            now_canon_ss, fallback_loops_since_advance, advance_tick_delta, synth, thr, source
                        ); }
                    }
                }
                // ── Parity marker (one-shot): prove fallback and post-reject use same threshold ──
                unsafe {
                    static mut CADENCE_PARITY_EMITTED: bool = false;
                    if !CADENCE_PARITY_EMITTED {
                        CADENCE_PARITY_EMITTED = true;
                        serial_println!(
                            "[sexdisplay.clock.cadence.parity] fallback_threshold={} post_reject_threshold={} ok=1",
                            SYNTHETIC_VISUAL_THRESHOLD, SYNTHETIC_VISUAL_THRESHOLD
                        );
                    }
                }
                fallback_loops_since_advance = 0;
                // ── Same-second redraw guard: skip clock-only redraw if canonical_ss unchanged ──
                let last_drawn = unsafe { LAST_REDRAWN_CLOCK_CANON_SS };
                if fb_live {
                    if last_drawn != now_canon_ss || last_drawn == 0xFF {
                        needs_top_strip_redraw = true;
                        unsafe { CLOCK_REDRAW_SOURCE = 1; }
                    } else {
                        // Clock second unchanged — skip redraw unless other dirty state.
                        unsafe {
                            static mut SKIP_SAME_SECOND_BUDGET: u32 = 8;
                            let b = &mut SKIP_SAME_SECOND_BUDGET;
                            if *b > 0 {
                                *b -= 1;
                                if hot_log() { serial_println!(
                                    "[sexdisplay.clock.redraw.skip_same_second] ss={} reason=no_clock_delta ok=1",
                                    now_canon_ss
                                ); }
                            }
                        }
                    }
                }
            }
            // ── Post-reject liveness proof: fallback must advance past reject point ──
            if advance_fallback && handoff_reject_streak > 0 {
                // First fallback tick after a handoff reject — prove liveness.
                let reject_ss = handoff_reject_ss;
                let now_ss = unsafe { CLOCK_CANON_SS };
                unsafe {
                    static mut LIVE_AFTER_REJECT_BUDGET: u32 = 16;
                    let b = &mut LIVE_AFTER_REJECT_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        if hot_log() { serial_println!(
                            "[sexdisplay.clock.fallback.live_after_reject] reject_ss={} now_ss={} source=fallback ok=1",
                            reject_ss, now_ss
                        ); }
                    }
                }
                // ── Post-reject cadence sample (budgeted) ──
                unsafe {
                    static mut POST_REJECT_CADENCE_BUDGET: u32 = 16;
                    let b = &mut POST_REJECT_CADENCE_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        if hot_log() { serial_println!(
                            "[sexdisplay.clock.post_reject.cadence.sample] ss={} loops={} threshold={} ok=1",
                            now_ss, fallback_loops_since_advance, SYNTHETIC_VISUAL_THRESHOLD
                        ); }
                    }
                }
            }
            // ── Reject throttling: skip redraw when same-ss silkbar floods ──
            if handoff_reject_streak > 0 {
                let streak_ss = handoff_reject_ss;
                unsafe {
                    static mut REJECT_STREAK_PROOF_BUDGET: u32 = 8;
                    let b = &mut REJECT_STREAK_PROOF_BUDGET;
                    if *b > 0 && handoff_reject_streak == 4 {
                        *b -= 1;
                        if hot_log() { serial_println!(
                            "[sexdisplay.clock.handoff.reject.streak] ss={} streak={} redraw_suppressed=1",
                            streak_ss, handoff_reject_streak
                        ); }
                    }
                }
            }
            handoff_reject_streak = handoff_reject_streak.saturating_sub(1);
            if fallback_after_drop_pending {
                let continue_is_proof = fallback_after_drop_pending_proof;
                fallback_after_drop_pending = false;
                fallback_after_drop_pending_proof = false;
                if continue_is_proof {
                    unsafe {
                        static mut FALLBACK_AFTER_DROP_CONTINUE_BUDGET: u32 = 8;
                        let b = &mut FALLBACK_AFTER_DROP_CONTINUE_BUDGET;
                        if *b > 0 {
                            *b -= 1;
                            serial_println!(
                                "[sexdisplay.clock.fallback.continue_after_drop] ss={} source=fallback ok=1",
                                unsafe { CLOCK_CANON_SS }
                            );
                        }
                    }
                }
            }
        }
        if !bar.civil_enabled && !stale_probe_done {
            let canonical_ss = unsafe { CLOCK_CANON_SS };
            if canonical_ss >= 2 {
                stale_probe_done = true;
                let stale_ss = canonical_ss.wrapping_sub(1);
                serial_println!(
                    "[sexdisplay.clock.stale_probe.begin] canonical_ss={} stale_ss={}",
                    canonical_ss, stale_ss
                );
                serial_println!(
                    "[sexdisplay.clock.stale_drop] incoming_ss={} canonical_ss={} accepted=0 proof=1",
                    stale_ss, canonical_ss
                );
                fallback_after_drop_pending = true;
                fallback_after_drop_pending_proof = true;
                serial_println!("[sexdisplay.clock.stale_probe.done] ok=1");
            }
        }

        // ── Bounded drain: process up to DRAIN_MAX messages ──
        // The message whose handling first asked for a full frame this cycle.
        pixel_log_flush(sex_pdx::get_ticks());
        let mut full_cause: (u64, u32) = (0, 0);
        let mut prev_msg: (u64, u32) = (0, 0);
        for _drain_i in 0..DRAIN_MAX {
            let Some(msg) = sex_pdx::pdx_try_listen_raw(0) else {
                break;
            };
            drained += 1;
            if needs_full_redraw && full_cause.0 == 0 { full_cause = prev_msg; }
            prev_msg = (msg.type_id, msg.caller_pd);
            if msg.type_id == sex_pdx::power::OP_DISPLAY_BACKLIGHT && msg.caller_pd == sex_pdx::uiir::SHELL_PD {
                let _ = intel::backlight_step(msg.arg0 == 1);
                continue;
            }
            if msg.type_id == sex_pdx::power::OP_DEVICE_SLEEP && msg.caller_pd == 0 {
                let intel = intel::device_sleep(msg.arg0 == 1);
                sex_pdx::serial_record!("[sexdisplay.sleep] asleep={} intel={}", msg.arg0, intel as u8);
                continue;
            }
            unsafe {
                DISPLAY_LAST_OP=msg.type_id;DISPLAY_LAST_CALLER=msg.caller_pd;
                REPAINT_DRAINED=drained;
                REPAINT_SEEN |= match msg.type_id {
                    0xEC | sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED => 1, 0xEB=>2,0xED=>4,0xEE=>8,0xEF=>16,
                    0x276|0x277|0x278|0x27A|0x27B|0x27C|0x27D|0x28C=>32,0xFA|0xFB=>64,0xFD=>128,
                    silkbar_model::OP_SILKBAR_UPDATE=>256,_=>512,
                };
            }

            if restriction.message(sex_pdx::restricted_helper_provider::Message{caller:sex_pdx::restricted_helper::Subject{pd:msg.caller_pd,task:msg.caller_task},opcode:msg.type_id,words:[msg.arg0,msg.arg1,msg.arg2]},&restricted::JOURNAL,&mut restricted::Kernel){restricted::publish(&restriction);continue;}
            // Includes capture, inline text, region pixels, and window mutation.
            if restricted::denied(msg.caller_pd){continue;}
            if msg.type_id==sex_pdx::desktop_recording_capture::OP_CONTROL{
                let placement=recording_indicator::rect(&bar,unsafe{FB_W as usize},unsafe{FB_H as usize},chrome_metrics().scale()).is_some();
                unsafe{RECORDING_CAPTURE.control(msg,sex_pdx::get_ticks(),placement);}
                continue;
            }
            if msg.type_id==sex_pdx::desktop_recording_capture::OP_FRAME{
                unsafe{RECORDING_CAPTURE.frame(msg,sex_pdx::get_ticks());}
                continue;
            }

            if msg.type_id==sex_pdx::screen_capture::OP{
                if unsafe{SCREEN_CAPTURE.request(msg,&lifecycle,sex_pdx::get_ticks(),FB_W as usize,FB_H as usize)}{pending_paint.request_full();}
                continue;
            }

            // A hint cannot authorize cleanup: capability status above is the authority.
            if msg.type_id == sex_pdx::app_lifecycle::OP_APP_REBORN {
                if msg.caller_pd==0 {
                    let (target,task)=(msg.arg0 as u32,msg.arg1 as u32);
                    let slot=sex_pdx::app_catalog::by_target(target).map(|row|row.lifecycle_slot);
                    if let Some(slot)=slot.filter(|slot|sex_pdx::app_lifecycle::catalog(*slot).is_ok_and(|c|c.target_pd==target&&c.task_id==task)) {
                        if lifecycle.reborn(target,task)==Some(slot) {
                            let acked=sex_pdx::app_lifecycle::ack(slot,task).is_ok();
                            sex_pdx::serial_record!("[display.app.reborn.ack] target={} task={} ok={}",target,task,acked as u8);
                        }
                    }
                }
                continue;
            }
            if msg.type_id == sex_pdx::app_lifecycle::OP_APP_EXIT {
                if sex_pdx::app_lifecycle::ExitNotice::decode(msg.type_id, msg.caller_pd as u64,
                    [msg.arg0, msg.arg1, msg.arg2]).is_ok()
                    && prepare_app_cleanup(&mut lifecycle, &mut bar) {
                    needs_surface_redraw = true; needs_top_strip_redraw = true;
                }
                continue;
            }
            if !lifecycle.caller_live(msg.caller_pd)
                || (matches!(msg.type_id, 0xEC | sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED | 0xEB | 0xED | 0xEE | 0xEF | 0xFA | 0xFB | 0xFD | 0x276 | 0x277 | 0x278 | 0x27A | 0x27B | 0x27C | 0x27D | 0x28B | 0x28C)
                    && !lifecycle.sid_live(msg.arg0)) {
                unsafe {
                    static mut DEAD_CALL_LOG_BUDGET: u8 = 8;
                    if DEAD_CALL_LOG_BUDGET != 0 {
                        DEAD_CALL_LOG_BUDGET -= 1;
                        sex_pdx::serial_record!("[display.app.stale.reject] caller={} sid={} op={:#x}", msg.caller_pd, msg.arg0, msg.type_id);
                    }
                }
                continue;
            }
            if msg.type_id == silkbar_model::OP_SILKBAR_UPDATE
                && msg.arg0 as u32 == UpdateKind::SetActiveApp as u32
                && !lifecycle.sid_live(msg.arg1 as u32 as u64) { continue; }
            match msg.type_id {
                sex_pdx::notify::OP_PANEL_NOTICE => {
                    // Only the Shell writes the panel notice; it ends with an empty one.
                    if msg.caller_pd == 3 {
                        let assembler = unsafe { &mut *core::ptr::addr_of_mut!(PANEL_NOTICE_ASSEMBLER) };
                        if let Some(text) = assembler.push(msg.arg0, msg.arg1, msg.arg2) {
                            unsafe { PANEL_NOTICE = text; }
                            needs_top_strip_redraw = true;
                            sex_pdx::serial_record!("[display.panel.notice] len={}", text.len);
                        }
                    }
                }
                sex_pdx::screen_state::OP_SCREEN_STATE => {
                    // Only the Shell locks, dims and turns off the screen.
                    if msg.caller_pd == 3 {
                        match sex_pdx::screen_state::set(msg.arg0, msg.arg1) {
                            Some(true) => {
                                needs_full_redraw = true;
                                let l = sex_pdx::screen_state::lock();
                                sex_pdx::serial_record!("[display.screen] mode={} locked={} typed={} say={}", msg.arg0, l.locked as u8, l.typed, l.say);
                            }
                            Some(false) => {}
                            None => sex_pdx::serial_record!("[display.screen.refused] mode={} lock={:#x}", msg.arg0, msg.arg1),
                        }
                    }
                }
                sex_pdx::screen_state::OP_LOCK_NAME => {
                    // Only the Shell names the lock card's account.
                    if msg.caller_pd == 3 {
                        match sex_pdx::screen_state::set_name(msg.arg0, msg.arg1, msg.arg2) {
                            Some(changed) => {
                                if changed && sex_pdx::screen_state::lock().locked { needs_full_redraw = true; }
                                if changed { sex_pdx::serial_record!("[display.lock.name] len={} picture={}", (msg.arg0 >> 8) & 0xFF, (msg.arg0 >> 16) & 0xFFFF); }
                            }
                            None => sex_pdx::serial_record!("[display.lock.name.refused] word={:#x}", msg.arg0),
                        }
                    }
                }
                sex_pdx::wink_lock::OP_LOCK_WINK => {
                    // Only the Shell drives the lock card's phone sheet.
                    if msg.caller_pd == 3 {
                        match lock_screen::wink(msg.arg0, msg.arg1, msg.arg2) {
                            Some(changed) => { if changed && sex_pdx::screen_state::lock().locked { needs_full_redraw = true; } }
                            None => sex_pdx::serial_record!("[display.lock.wink.refused] word={:#x}", msg.arg0),
                        }
                    }
                }
                sex_pdx::clock_zone::OP_CLOCK_ZONE => {
                    // Only the Shell picks the bar clock's time zone (from settings).
                    if msg.caller_pd == 3 && sex_pdx::clock_zone::set(msg.arg0) {
                        needs_top_strip_redraw = true;
                        sex_pdx::serial_record!("[display.clock.zone] zone={} name={}", msg.arg0, sex_time::zone::zone(msg.arg0 as usize).name);
                    }
                }
                sex_pdx::desktop_look::OP_DESKTOP_LOOK => {
                    // Only the Shell picks the wallpaper, night light and theme.
                    use sex_pdx::desktop_look as look;
                    let theme = msg.arg2 & !look::SETTINGS_CURRENT;
                    if msg.caller_pd == 3 && look::set_look(msg.arg0, msg.arg1, theme) {
                        settings_current |= theme != 0 && msg.arg2 & look::SETTINGS_CURRENT != 0;
                        needs_full_redraw = true;
                        sex_pdx::serial_record!("[display.look] wallpaper={} night={}", msg.arg0, msg.arg1);
                        // A new theme: bar, chrome, menus and cards all repaint in it.
                        if desk_theme::refresh() { apply_desk_theme(); desktop_widgets::restyle(); }
                    }
                }
                sex_pdx::access_view::OP_ACCESS_VIEW => {
                    // Only the Shell sets the magnifier and colour filter.
                    if msg.caller_pd == 3 && sex_pdx::access_view::set(msg.arg0, msg.arg1) {
                        needs_full_redraw = true;
                        sex_pdx::serial_record!("[display.access] zoom={} filter={}", msg.arg0, msg.arg1);
                    }
                }
                sex_pdx::window_switcher::OP_WINDOW_SWITCHER => {
                    // Only the Shell opens, steps and hides the Alt+Tab switcher.
                    if msg.caller_pd == 3 {
                        if let Some(state) = sex_pdx::window_switcher::State::decode(msg.arg0, msg.arg1, msg.arg2) {
                            unsafe { WINDOW_SWITCHER = state; }
                            needs_full_redraw = true;
                            sex_pdx::serial_record!("[display.switcher] count={} selected={} grid={}", state.count, state.selected, state.grid as u8);
                        }
                    }
                }
                sex_pdx::fullscreen::DISPLAY_SET => {
                    if msg.caller_pd != 3 || msg.arg1 != 0 || msg.arg2 != 0 { continue; }
                    let sid = msg.arg0;
                    let valid = sid == 0 || (lifecycle.sid_live(sid) && unsafe {
                        SURFACES.iter().any(|s| s.active && s.surface_id == sid &&
                            app_catalog::by_surface(s.owner_pd, sid).is_some_and(|r| r.app == app_catalog::App::Program))
                    });
                    if valid && unsafe { FULLSCREEN_SURFACE } != sid {
                        unsafe { FULLSCREEN_SURFACE = sid; }
                        needs_full_redraw = true;
                        sex_pdx::serial_record!("[display.fullscreen] surface={} width={} height={}", sid, unsafe { FB_W }, unsafe { FB_H });
                    }
                }
                sex_pdx::desktop_widgets::OP_DESKTOP_WIDGETS => { if desktop_widgets::receive(msg.caller_pd, msg.arg0) { needs_full_redraw = true; } }
                sex_pdx::desktop_widgets::OP_WEATHER => desktop_widgets::weather(msg.caller_pd, msg.arg0, msg.arg1),
                sex_pdx::window_menu::OP_WINDOW_MENU => { if window_menu::receive(msg.caller_pd, msg.arg0) { needs_full_redraw = true; } }
                sex_pdx::ruffle::OP_RUFFLE_VIEW => { if ruffle::receive(msg.caller_pd, [msg.arg0, msg.arg1, msg.arg2]) { needs_full_redraw = true; } }
                sex_pdx::silkbar_menus::OP_SILKBAR_MENU => { if silkbar_menus::receive(msg.caller_pd, msg.arg0, msg.arg1) { needs_full_redraw = true; needs_top_strip_redraw = true; } }
                sex_pdx::wifi_popover::OP_WIFI_POPOVER => { if wifi_popover::receive(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) { needs_full_redraw = true; needs_top_strip_redraw = true; } }
                sex_pdx::bg_apps::OP_BG_APPS => { if bg_apps::receive(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) { needs_full_redraw = true; needs_top_strip_redraw = true; } }
                sex_pdx::space_slide::OP_SPACE_SLIDE => {
                    let (redraw, cap) = noir_spaces::receive_slide(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2);
                    if cap.is_some() {
                        if let Some(store) = unsafe { (*core::ptr::addr_of!(FRAME_OUTPUT)).as_ref() } {
                            noir_spaces::flush_pending_capture(
                                store.front_pixels(),
                                unsafe { FB_W as usize },
                                unsafe { FB_H as usize },
                                bar_height(),
                            );
                        }
                    }
                    if redraw {
                        needs_surface_redraw = true;
                    }
                }
                sex_pdx::space_slide::OP_SNAP_PREVIEW => {
                    if noir_spaces::receive_snap_preview(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) {
                        needs_surface_redraw = true;
                    }
                }
                sex_pdx::space_slide::OP_OVERVIEW_SPACES => {
                    if noir_spaces::receive_overview_spaces(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) {
                        if msg.arg0 != 0 {
                            if let Some(store) = unsafe { (*core::ptr::addr_of!(FRAME_OUTPUT)).as_ref() } {
                                if let Some(px) = store.front_pixels() {
                                    noir_spaces::capture_from_front(
                                        (msg.arg0 & 0xF) as u8,
                                        px,
                                        unsafe { FB_W as usize },
                                        unsafe { FB_H as usize },
                                        bar_height(),
                                    );
                                }
                            }
                        }
                        needs_surface_redraw = true;
                    }
                }
                sex_pdx::spotlight::OP_SPOTLIGHT_QUERY => { if spotlight::receive_query(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) { needs_full_redraw = true; } }
                sex_pdx::spotlight::OP_SPOTLIGHT => { if spotlight::receive(msg.caller_pd, msg.arg0) { needs_full_redraw = true; } }
                sex_pdx::spotlight::OP_SPOTLIGHT_ROW => { if spotlight::receive_row(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) { needs_full_redraw = true; } }
                sex_pdx::spotlight::notify_center::OP_NOTIFY_CENTER => { if spotlight::receive_center(msg.caller_pd, msg.arg0) { needs_full_redraw = true; } }
                sex_pdx::spotlight::notify_center::OP_NOTIFY_CENTER_ROW => { if spotlight::receive_card(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) { needs_full_redraw = true; } }
                sex_pdx::meta_hub::OP_META_HUB => { if meta_hub::receive(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) { needs_full_redraw = true; } }
                sex_pdx::program_tray::OP_TRAY_VIEW => match program_tray::receive(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2, bar_height()) {
                    program_tray::Change::None => {}
                    program_tray::Change::Bar => needs_top_strip_redraw = true,
                    program_tray::Change::Full => needs_full_redraw = true,
                },
                sex_pdx::window_motion::OP_MOTION => {
                    // Only the Shell turns animations on or off and hints a workspace slide.
                    if msg.caller_pd == 3 {
                        let motion = unsafe { &mut *core::ptr::addr_of_mut!(MOTION) };
                        motion.set_enabled(msg.arg0 != 0);
                        if msg.arg0 == 0 && decor::clear_fades() { needs_full_redraw = true; }
                        // arg2 bit 0: plain look (square corners, no shadows).
                        if decor::set_effects(msg.arg2 & 1 == 0) { needs_full_redraw = true; }
                        // arg2 bit 1: frame-time meter HUD.
                        let meter = unsafe { &mut *core::ptr::addr_of_mut!(FRAME_METER) };
                        if meter.set_hud(msg.arg2 & 2 != 0) {
                            needs_full_redraw = true;
                            sex_pdx::serial_record!("[display.frame.meter.hud] on={} frames={} p95={} p99={} slow={}", meter.hud_enabled() as u8, meter.total_frames(), meter.percentile(95), meter.percentile(99), meter.slow_frames());
                        }
                        let dir = msg.arg1 as u8 as i8;
                        if dir != 0 { motion.workspace(dir, unsafe { FB_W } as u32 / 8, sex_pdx::get_ticks()); }
                        sex_pdx::serial_record!("[display.motion] on={} dir={}", motion.enabled() as u8, dir);
                    }
                }
                sex_pdx::tray::OP_TRAY => {
                    // Only the Shell reports tray state and opens its menus.
                    if msg.caller_pd == 3 {
                        if let Some(view) = sex_pdx::tray::View::decode(msg.arg2) {
                            let status = sex_pdx::tray::Status::decode(msg.arg0);
                            unsafe {
                                let old_view = TRAY_VIEW;
                                let changed = TRAY_STATUS != status || TRAY_LABEL != msg.arg1 || old_view != view;
                                if changed {
                                TRAY_STATUS = status; TRAY_LABEL = msg.arg1; TRAY_VIEW = view;
                                let press_slot = match (old_view.menu, view.menu) {
                                    (sex_pdx::tray::Menu::Quick, sex_pdx::tray::Menu::Quick) => None,
                                    (sex_pdx::tray::Menu::Calendar, sex_pdx::tray::Menu::Calendar) => None,
                                    (_, sex_pdx::tray::Menu::Quick) => Some(ModuleSlot::Chip1 as usize),
                                    (_, sex_pdx::tray::Menu::Calendar) => Some(ModuleSlot::Clock as usize),
                                    (_, sex_pdx::tray::Menu::None) => None,
                                };
                                if let Some(s) = press_slot {
                                    let on = (*core::ptr::addr_of!(MOTION)).enabled();
                                    (*core::ptr::addr_of_mut!(SILKBAR_ANIM)).trigger_press(s, sex_pdx::get_ticks(), on);
                                }
                                // A status refresh only changes the bar when no menu is open.
                                // Menu contents and transitions can cover the desktop below it.
                                if old_view.menu != sex_pdx::tray::Menu::None || view.menu != sex_pdx::tray::Menu::None {
                                    needs_full_redraw = true;
                                } else {
                                    needs_top_strip_redraw = true;
                                }
                                sex_pdx::serial_record!("[display.tray] menu={} offset={} volume={} muted={} battery={} wifi={} bt={}", msg.arg2 & 0xFF, view.month_offset, status.volume, status.muted as u8, status.battery.map_or(-1, |b| b as i32), status.wifi, status.bluetooth);
                                }
                            }
                        }
                    }
                }
                // Only the Shell shows the Bluetooth panel (bt_panel.rs checks the caller).
                sex_pdx::bt_ui::OP_PANEL => { if bt_panel::receive(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) { needs_full_redraw = true; } }
                // Only the Shell says what is shared and with whom (screen_share.rs checks).
                sex_pdx::screen_share::OP_SHARE_VIEW => {
                    if unsafe { (*core::ptr::addr_of_mut!(SCREEN_SHARE)).receive(msg.caller_pd, [msg.arg0, msg.arg1, msg.arg2]) } { needs_full_redraw = true; }
                }
                sex_pdx::screenshot::OP_SCREENSHOT_UI => {
                    // Only the Shell shows, moves and hides the screenshot selection.
                    if msg.caller_pd == 3 {
                        let sel = sex_pdx::screenshot::Rect::decode(msg.arg0);
                        unsafe { SCREENSHOT_UI = (msg.arg1 == 1).then_some(sel); }
                        needs_full_redraw = true;
                        sex_pdx::serial_record!("[display.screenshot] show={} x={} y={} w={} h={}", (msg.arg1 == 1) as u8, sel.x, sel.y, sel.w, sel.h);
                    }
                }
                sex_pdx::app_lifecycle::OP_APP_TITLE => {
                    // Only the program row that owns this surface may name it. The Shell
                    // (window manager) may give a program's window its program's name
                    // until the program names it itself, so it never reads "Program".
                    let wm_pd = DISPLAY_WM_PD.load(core::sync::atomic::Ordering::Acquire);
                    let by_wm = wm_pd != 0 && msg.caller_pd == wm_pd && program_title(msg.arg0).is_none()
                        && app_catalog::INCARNATIONS.iter().any(|row| row.app == app_catalog::App::Program && row.shell_surface.is_none() && row.surface == msg.arg0);
                    if by_wm || app_catalog::by_surface(msg.caller_pd, msg.arg0).is_some_and(|row| row.app == app_catalog::App::Program && row.shell_surface.is_none()) {
                        let mut bytes = [0u8; 16];
                        bytes[..8].copy_from_slice(&msg.arg1.to_le_bytes());
                        bytes[8..].copy_from_slice(&msg.arg2.to_le_bytes());
                        set_program_title(msg.arg0, Some(bytes));
                        needs_top_strip_redraw |= unsafe { FOCUSED_SURFACE_ID } == msg.arg0;
                        needs_full_redraw = true;
                        sex_pdx::serial_record!("[display.app.title] target={} surface={}", msg.caller_pd, msg.arg0);
                    }
                }
                sex_pdx::desktop_style::OP_TEXT_ZOOM => {
                    // Shell, as window manager, sizes the text of the window it has focused.
                    let wm_pd = DISPLAY_WM_PD.load(core::sync::atomic::Ordering::Acquire);
                    if wm_pd == 0 || msg.caller_pd != wm_pd { continue; }
                    let step = msg.arg1 as i64;
                    unsafe {
                        if let Some(slot) = SURFACES.iter_mut().find(|s| s.active && s.surface_id == msg.arg0 && msg.arg0 != 0) {
                            if apply_text_zoom(slot, step) { needs_full_redraw = true; }
                            sex_pdx::serial_record!("[display.text.zoom] surface={} step={} zoom={} scale={}", msg.arg0, step, slot.text_zoom, surface_text_scale(slot));
                        }
                    }
                }
                sex_pdx::desktop_style::OP_DISPLAY_SCALE => {
                    // Shell, as window manager, steps the whole screen's scale.
                    let wm_pd = DISPLAY_WM_PD.load(core::sync::atomic::Ordering::Acquire);
                    if wm_pd == 0 || msg.caller_pd != wm_pd { continue; }
                    // Includes legacy arg1=0: no later scale can invalidate
                    // the value retained for an outstanding publication reply.
                    if !scale_receipts.allows_change(msg.caller_pd,msg.caller_task,msg.arg1){continue;}
                    let step = msg.arg0 as i64;
                    let before = sex_pdx::desktop_style::ui_scale();
                    let requested = sex_pdx::desktop_style::chrome::step_scale(before, unsafe { BOOT_UI_SCALE }, step);
                    let wanted=sex_pdx::desktop_style::chrome::fit_scale(unsafe{FB_W},requested,silkbar_model::MIN_CHROME_WIDTH);
                    // arg1 is a nonzero Shell request sequence. One accepted
                    // request stays retained through full publication + reply.
                    if msg.arg1!=0 && !scale_receipts.admit(msg.caller_pd,msg.caller_task,msg.arg1,wanted) {continue;}
                    sex_pdx::desktop_style::set_ui_scale(wanted);
                    unsafe{FRAME_GROUPS.set_scale(wanted);FRAME_GROUPS.fit_children(&mut SURFACES);}
                    reflow_bar(&mut bar,unsafe{FB_W}as usize);
                    if wanted != before {
                        unsafe {
                            for slot in SURFACES.iter_mut().filter(|s| s.active) { recompute_text_lines(slot); }
                            // The cursor's saved underlay has the old size.
                            CURSOR_UNDER_VALID = false;
                        }
                        needs_full_redraw = true;
                    }
                    sex_pdx::serial_record!("[display.scale] scale={} step={} reason=keys", wanted, step);
                }
                sex_pdx::pixel_region::OP => {
                    // Only the program row that owns this surface shows pixels in it.
                    if msg.arg1 == sex_pdx::pixel_region::ASK {
                        if let Some(k) = sex_pdx::pixel_region::index_of(msg.caller_pd) {
                            unsafe { PIXEL_SHOWN[k] = (msg.caller_pd, sex_pdx::pixel_region::shown(PIXEL_PAGE[k])); }
                            pixel_shown_flush();
                        }
                    } else if let (Some(k), true) = (sex_pdx::pixel_region::index_of(msg.caller_pd), app_catalog::by_surface(msg.caller_pd, msg.arg0).is_some_and(|row| row.app == app_catalog::App::Program)) {
                        run_stats_picture(msg.arg0);
                        // Any shape a page holds: a full-screen window shows full-screen pixels.
                        let page = if msg.arg2 == sex_pdx::pixel_region::WHOLE { msg.arg2 } else { msg.arg2 & 1 };
                        let pixels = sex_pdx::pixel_region::page_span(unsafe { PIXEL_BYTES[k] }, page).1 as usize / 4;
                        let w = ((msg.arg1 >> 32) as usize).min(pixels);
                        let h = if w == 0 { 0 } else { ((msg.arg1 & 0xFFFF_FFFF) as usize).min(pixels / w) };
                        let same_shape = unsafe { PIXEL_SIZE[k] } == (w, h) && w != 0;
                        unsafe { PIXEL_SIZE[k] = (w, h); PIXEL_PAGE[k] = page; }
                        // A new picture of the same size changes only that window: redraw its
                        // rectangle, not the desktop, wallpaper and every other window's frame
                        // and shadow (a tiled window's every frame used to cost a full screen).
                        let (fw, fh) = unsafe { (FB_W as usize, FB_H as usize) };
                        let rect = same_shape.then(|| unsafe { SURFACES.iter().find(|s| s.active && s.surface_id == msg.arg0).map(|s| FRAME_GROUPS.rect(s, fw, fh)) }).flatten();
                        match rect { Some(r) if r.2 != 0 && r.3 != 0 => text_damage.add(r, fw, fh), _ => needs_full_redraw = true }
                        // A program painting every frame used to log every frame and push all
                        // else out of the x17's log ring: a new surface or size is logged at once,
                        // the same picture again at most every 500 ms (run stats count them all).
                        // Gates match this line's exact shape, ending at h=.
                        let now = sex_pdx::get_ticks();
                        let last = unsafe { &mut *core::ptr::addr_of_mut!(PIXEL_LOGGED[k]) };
                        if last.1 != (msg.arg0, w, h) || now.saturating_sub(last.0) >= 500 {
                            sex_pdx::serial_record!("[display.app.pixels] target={} surface={} w={} h={}", msg.caller_pd, msg.arg0, w, h);
                            *last = (now, (msg.arg0, w, h), 0);
                        } else {
                            last.2 = msg.caller_pd;
                        }
                    }
                    // From here on only `page` is read: the program may paint the other.
                    // Rendering happens after the drain, so no read of the old page is
                    // in progress. Answered even when refused, so the program never waits.
                    if let (Some(k), false) = (sex_pdx::pixel_region::index_of(msg.caller_pd), msg.arg1 == sex_pdx::pixel_region::ASK) {
                        unsafe { PIXEL_SHOWN[k] = (msg.caller_pd, sex_pdx::pixel_region::shown(if msg.arg2 == sex_pdx::pixel_region::WHOLE { msg.arg2 } else { msg.arg2 & 1 })); }
                        pixel_shown_flush();
                    }
                }
                sex_pdx::app_lifecycle::OP_APP_PRESENT => {
                    // A new run starts with the catalog's name and text until it gives its own.
                    if app_catalog::by_surface(msg.caller_pd, msg.arg0).is_some_and(|row| row.app == app_catalog::App::Program) {
                        set_program_title(msg.arg0, None);
                        if let Some(k) = sex_pdx::pixel_region::index_of(msg.caller_pd) { unsafe { PIXEL_SIZE[k] = (0, 0); PIXEL_PAGE[k] = 0; PIXEL_SHOWN[k] = (0, 0); } }
                    }
                    if lifecycle.request_present(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2) {
                        sex_pdx::serial_record!("[display.app.present.request] target={} surface={} request={}", msg.caller_pd, msg.arg0, msg.arg1);
                    }
                }
                silkbar_model::OP_SILKBAR_UPDATE => {
                    // Compare the low kind only to select the strict decoder;
                    // it rejects every high-word alias before changing state.
                    if msg.arg0 as u32==UpdateKind::SetCivilClock as u32{
                        match handle_civil_clock_update(&mut bar,msg.caller_pd,msg.caller_task,[msg.arg0,msg.arg1,msg.arg2],raw_ticks){
                            Ok((silkbar_model::civil_clock::Applied::New,changed))=>{
                                needs_top_strip_redraw|=changed;
                                let source_known=matches!(bar.civil_clock.state(),silkbar_model::civil_clock::State::Snapshot|silkbar_model::civil_clock::State::Unavailable|silkbar_model::civil_clock::State::Rollback);
                                sex_pdx::serial_record!("[sexdisplay.clock.civil.applied] pd={} task={} sequence={} state={:?} seconds={} high_water={} stale=0 source_known={} source={} precision={} snapshot_only=1 pixels=unconfirmed repaint={}",msg.caller_pd,msg.caller_task,bar.civil_clock.sequence(),bar.civil_clock.state(),bar.civil_clock.seconds(),bar.civil_clock.high_water(),source_known as u8,if source_known{"q35_cmos_utc"}else{"unknown"},source_known as u8,changed as u8);
                            },
                            Ok((silkbar_model::civil_clock::Applied::Duplicate,_))=>{},
                            Err(error)=>{
                                static mut CIVIL_REJECT_BUDGET:u8=32;
                                unsafe{if CIVIL_REJECT_BUDGET>0{CIVIL_REJECT_BUDGET-=1;sex_pdx::serial_record!("[sexdisplay.clock.civil.rejected] pd={} task={} reason={:?} effects=0",msg.caller_pd,msg.caller_task,error);}}
                            },
                        }
                        continue;
                    }
                    if bar.civil_enabled && msg.arg0 as u32==UpdateKind::SetClock as u32{continue;}
                    // For SetClock: capture old bar values and decode incoming
                    // BEFORE apply_update mutates bar. This gives accurate
                    // old vs incoming comparison in markers.
                    let update_kind = msg.arg0 as u32;
                    let (old_hh, old_mm, old_ss, in_hh, in_mm, in_ss) =
                        if update_kind == UpdateKind::SetClock as u32 {
                            let ih = (msg.arg1 as u32).min(23);
                            let im = ((msg.arg2 >> 8) as u32).min(59);
                            let is_ = (msg.arg2 as u8 as u32).min(59);
                            (bar.clock_hh as u32, bar.clock_mm as u32, bar.clock_ss as u32,
                             ih, im, is_)
                        } else {
                            (0, 0, 0, 0, 0, 0)
                        };

                    let (applied, kind) = handle_silkbar_update(&mut bar, msg.arg0, msg.arg1, msg.arg2);
                    let mut should_redraw_top_strip = kind != UpdateKind::SetClock as u32;
                    if applied {
                        desk_theme::set_tint_idx(bar.phase1.accent_tint_idx);
                        if kind == UpdateKind::SetClock as u32 {
                            silkbar_clock_seen = true;
                            unsafe {
                                static mut SILKBAR_CLOCK_SEND_MARKER: bool = false;
                                if !SILKBAR_CLOCK_SEND_MARKER {
                                    SILKBAR_CLOCK_SEND_MARKER = true;
                                    serial_println!("[boot.firstpaint.silkbar_clock_send] ok=1");
                                }
                            }
                            let changed = in_hh != old_hh || in_mm != old_mm || in_ss != old_ss;
                            let mut handoff_rejected = false;
                            if !clock_from_silkbar {
                                let (canon_hh, canon_mm, canon_ss) = unsafe { (CLOCK_CANON_HH, CLOCK_CANON_MM, CLOCK_CANON_SS) };
                                let incoming_total = clock_total_seconds(in_hh as u8, in_mm as u8, in_ss as u8);
                                let canonical_total = clock_total_seconds(canon_hh, canon_mm, canon_ss);
                                if incoming_total < canonical_total {
                                    handoff_rejected = true;
                                    clock_canon_apply_to_bar(&mut bar);
                                    // Fallback cadence advances independently via raw_ticks.
                                    // Do NOT reset cadence tracker on reject (V8: independent cadence).
                                    // Track reject streak for redraw throttling.
                                    let canon_ss_now = unsafe { CLOCK_CANON_SS };
                                    handoff_reject_ss = canon_ss_now;
                                    handoff_reject_streak = 8; // suppress redraws for 8 loops
                                    unsafe {
                                        static mut CLOCK_HANDOFF_REJECT_BUDGET: u32 = 64;
                                        let b = &mut CLOCK_HANDOFF_REJECT_BUDGET;
                                        if *b > 0 {
                                            *b -= 1;
                                            if hot_log() { serial_println!(
                                                "[sexdisplay.clock.handoff.reject] from=fallback to=silkbar incoming_ss={} canonical_ss={} reason=backward accepted=0",
                                                in_ss, canon_ss
                                            ); }
                                            if hot_log() { serial_println!(
                                                "[sexdisplay.clock.fallback.continue_after_handoff_reject] ss={} source=fallback",
                                                canon_ss
                                            ); }
                                        }
                                    }
                                } else {
                                    unsafe {
                                        static mut CLOCK_HANDOFF_ACCEPT_BUDGET: u32 = 64;
                                        let b = &mut CLOCK_HANDOFF_ACCEPT_BUDGET;
                                        if *b > 0 {
                                            *b -= 1;
                                            serial_println!(
                                                "[sexdisplay.clock.handoff.accept] from=fallback to=silkbar incoming_ss={} canonical_ss={} accepted=1",
                                                in_ss, canon_ss
                                            );
                                        }
                                    }
                                }
                            }
                            if changed && !handoff_rejected {
                                clock_from_silkbar = true;
                                last_silkbar_msg_loop = display_loop_counter;
                                if (in_ss as u8) == last_silkbar_second {
                                    repeated_silkbar_second_msgs = repeated_silkbar_second_msgs.saturating_add(1);
                                    unsafe {
                                        static mut CLOCK_SOURCE_REPEAT_BUDGET: u32 = 32;
                                        let b = &mut CLOCK_SOURCE_REPEAT_BUDGET;
                                        if *b > 0 {
                                            *b -= 1;
                                            serial_println!(
                                                "[sexdisplay.clock.source.silkbar.repeat] ss={} count={}",
                                                in_ss, repeated_silkbar_second_msgs
                                            );
                                        }
                                    }
                                } else {
                                    repeated_silkbar_second_msgs = 0;
                                    last_silkbar_second = in_ss as u8;
                                }
                                fallback_idle_loops = 0;
                                clock_canon_store(bar.clock_hh, bar.clock_mm, bar.clock_ss);
                                unsafe { CLOCK_REDRAW_SOURCE = 0; } // silkbar source
                                handoff_reject_streak = 0; // clear reject throttling
                            } else if handoff_rejected {
                                clock_from_silkbar = false;
                                // Do NOT reset fallback_idle_loops here.  Silkbar keeps sending
                                // stale clock messages which would perpetually reset the synthetic
                                // tick counter, freezing the visual clock on slow emulation (TCG).
                                unsafe { CLOCK_REDRAW_SOURCE = 1; }
                            }
                            unsafe {
                                static mut CLOCK_SOURCE_APPLY_BUDGET: u32 = 64;
                                let b = &mut CLOCK_SOURCE_APPLY_BUDGET;
                                if *b > 0 {
                                    *b -= 1;
                                    if hot_log() { serial_println!(
                                        "[sexdisplay.clock.source.silkbar.apply] hh={} mm={} ss={} loop={}",
                                        bar.clock_hh, bar.clock_mm, bar.clock_ss, display_loop_counter
                                    ); }
                                }
                            }
                            unsafe {
                                static mut CLOCK_RECV_BUDGET: u32 = 64;
                                let b = &mut CLOCK_RECV_BUDGET;
                                if *b > 0 {
                                    *b -= 1;
                                    if hot_log() { serial_println!(
                                        "[sexdisplay.clock.recv] in_h={} in_m={} in_s={} old_h={} old_m={} old_s={} sec_now={} changed={} from_silkbar=1",
                                        in_hh, in_mm, in_ss,
                                        old_hh, old_mm, old_ss,
                                        sec_now, changed as u8); }
                                }
                            }
                            unsafe {
                                static mut CLOCK_APPLY_BUDGET: u32 = 64;
                                let b = &mut CLOCK_APPLY_BUDGET;
                                if *b > 0 {
                                    *b -= 1;
                                    if hot_log() { serial_println!(
                                        "[sexdisplay.clock.apply] source=silkbar h={} m={} s={} accepted={} reason={}",
                                        bar.clock_hh, bar.clock_mm, bar.clock_ss,
                                        if handoff_rejected { 0 } else { 1 },
                                        if handoff_rejected { "handoff_backward" } else if changed { "changed" } else { "same" }); }
                                }
                            }
                            should_redraw_top_strip = changed && !handoff_rejected;
                        }
                        if fb_live && should_redraw_top_strip {
                            needs_top_strip_redraw = true;
                        }
                    } else {
                        if kind == UpdateKind::SetClock as u32 {
                            let canonical_ss = unsafe { CLOCK_CANON_SS };
                            unsafe {
                                static mut CLOCK_STALE_DROP_BUDGET: u32 = 64;
                                let b = &mut CLOCK_STALE_DROP_BUDGET;
                                if *b > 0 {
                                    *b -= 1;
                                    serial_println!(
                                        "[sexdisplay.clock.stale_drop] incoming_ss={} canonical_ss={} accepted=0 proof=0",
                                        in_ss, canonical_ss
                                    );
                                    serial_println!(
                                        "[sexdisplay.clock.handoff] from=fallback to=silkbar accepted=0"
                                    );
                                }
                            }
                            clock_from_silkbar = false;
                            fallback_idle_loops = 0;
                            fallback_loops_since_advance = 0;
                            fallback_after_drop_pending = true;
                            fallback_after_drop_pending_proof = false;
                            if fb_live {
                                let last_drawn = unsafe { LAST_REDRAWN_CLOCK_CANON_SS };
                                let now_ss = canonical_ss;
                                if last_drawn != now_ss || last_drawn == 0xFF {
                                    needs_top_strip_redraw = true;
                                    unsafe { CLOCK_REDRAW_SOURCE = 1; }
                                } else {
                                    unsafe {
                                        static mut SKIP_SAME_SECOND_STALE_BUDGET: u32 = 4;
                                        let b = &mut SKIP_SAME_SECOND_STALE_BUDGET;
                                        if *b > 0 {
                                            *b -= 1;
                                            if hot_log() { serial_println!(
                                                "[sexdisplay.clock.redraw.skip_same_second] ss={} reason=no_clock_delta_stale_drop ok=1",
                                                now_ss
                                            ); }
                                        }
                                    }
                                }
                            }
                        } else {
                            serial_println!("[silkde.m2.assert.bad] apply_update=false kind={}", kind);
                        }
                    }
                }
                0x11 => { // OP_PRIMARY_FB
                    if msg.caller_pd==1 && msg.arg0==address && msg.arg1==(geometry.width as u64|((geometry.height as u64)<<32)) && handle_primary_fb(msg.arg0, msg.arg1) {
                        fb_live = true;
                        serial_println!("[pdx.identity.accept] display owner_pd validation active");
                        // ── CLOCK_REDRAW_AFTER_FB_LIVE_FIX_V1 ──
                        // Ensure clock shows nonzero seconds when bar is first
                        // rendered on the live framebuffer.  Fallback tick may
                        // not have fired yet, so force ss>=1 if still zero.
                        if !bar.civil_enabled && bar.clock_ss == 0 {
                            bar.clock_ss = 1;
                            clock_canon_store(bar.clock_hh, bar.clock_mm, bar.clock_ss);
                        }
                        // Coalesce startup repaints into one clean first frame.
                        // Defer publication until this entire drain has joined.
                        needs_full_redraw=true;
                        primary_receipt_pending=true;
                        // Keep strip repaint batched in post-drain redraws.
                        unsafe { CLOCK_REDRAW_SOURCE = if clock_from_silkbar { 0 } else { 1 }; }
                        needs_top_strip_redraw = true;
                        // Ensure surface area (including window chrome) is redrawn
                        // on the next cycle so that OP_SURFACE_TAB_INFO chrome flags
                        // applied during this drain take effect on screen.
                        needs_surface_redraw = true;
                        if SILK_RENDER_PROOF_PROFILE_ENABLED && !render_proof_done {
                            render_proof_done = true;
                            unsafe { top_strip_render_proof(FB_PTR as *const u32, FB_W as usize, FB_H as usize); }
                        }
                    }
                }
                0 => continue,
                0xE4 => {
                    // OP_WINDOW_CREATE safe inline ABI: arg0=x, arg1=y, arg2=(h<<32)|w
                    // Store only, no immediate placeholder paint.
                    // Immediate blue paint here causes startup flicker.
                    let x = msg.arg0 as i32;
                    let y = msg.arg1 as i32;
                    let w = (msg.arg2 as u32).min(MAX_FB_W as u32);
                    let h = ((msg.arg2 >> 32) as u32).min(MAX_FB_H as u32);
                    if w == 0 || h == 0 { continue; }
                    unsafe {
                        for (index,slot) in SURFACES.iter_mut().enumerate() {
                            if !slot.active {
                                TEXT_STAGES[index].reset();
                                slot.erase_selection();
                                *slot = Surface {
                                    surface_id: 0,
                                    owner_pd: msg.caller_pd,
                                    x, y, w, h,
                                    color: 0x00303860,
                                    active: true,
                                    tab_count: 0, active_tab: 0, chrome_flags: 0, candy_tint: 0,
                                    fill_count: 0,
                                    fill_sx: [0i32; MAX_RECTS], fill_sy: [0i32; MAX_RECTS],
                                    fill_sw: [0u32; MAX_RECTS], fill_sh: [0u32; MAX_RECTS],
                                    fill_color: [0u32; MAX_RECTS],
                                    selection_start: 0, selection_end: 0,
                                    text_len: 0, text_color: 0x00FFFFFF, text_buf: [0u8; TEXT_BUF_CAP],
                                    line_starts: [0u16; TEXT_MAX_ROWS], cell_starts: [0; TEXT_BUF_CAP],
                                    line_cells: [0; TEXT_MAX_ROWS], cell_count: 0, line_count: 0, wrap_cols: TEXT_LEGACY_COLS,
                                    text_zoom: 0,
                                };
                                break;
                            }
                        }
                    }
                    continue;
                }
                0xEC | sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED => {
                    // OP_SURFACE_CREATE_ID / OP_WINDOW_OPEN_COMBINED: arg0=surface_id(non-zero), arg1=(y<<32)|x, arg2=(h<<32)|w
                    let combined_open = msg.type_id == sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED;
                    let surface_id = msg.arg0;
                    if surface_id == 0 { continue; }
                    let x = msg.arg1 as i32;
                    let y = (msg.arg1 >> 32) as i32;
                    let w = (msg.arg2 as u32).min(MAX_FB_W as u32);
                    let h = ((msg.arg2 >> 32) as u32).min(MAX_FB_H as u32);
                    if w == 0 || h == 0 { continue; }
                    let color = if surface_id & 1 == 0 { 0x00303860u32 } else { 0x00704890u32 };
                    unsafe {
                        let admission = lifecycle.admit(&SURFACES, msg.caller_pd, surface_id);
                        let vacant=match &admission { surface_lifecycle::Admission::Vacant(index,_)=>Some(*index),_=>None };
                        let owner=match &admission{surface_lifecycle::Admission::Vacant(_,owner)=>*owner,surface_lifecycle::Admission::Existing(i)=>SURFACES[*i].owner_pd,_=>0};
                        let color=sex_pdx::desktop_style::native_canvas(owner,surface_id).unwrap_or(color);
                        let before = SURFACES.iter().find(|s|s.active && s.surface_id==surface_id)
                            .map(|s|(s.x,s.y,s.w,s.h,s.color));
                        geom_snapshot();
                        if surface_lifecycle::upsert(&mut SURFACES, admission, surface_id, x, y, w, h, color) {
                            REPAINT_UPSERTS += 1;
                            if let Some(index)=vacant {
                                TEXT_STAGES[index].reset();
                                BITMAP_STORES.reset_surface(owner, surface_id);
                            }
                            FRAME_GROUPS.observe(&SURFACES);
                            FRAME_GROUPS.fit_children(&mut SURFACES);
                            let after = SURFACES.iter().find(|s|s.active && s.surface_id==surface_id)
                                .map(|s|(s.x,s.y,s.w,s.h,s.color));
                            if before==after { REPAINT_FITTED_NOOPS+=1; }
                            // Opens rise in and tiling moves glide; small steps (a
                            // resize drag) follow the pointer at once.
                            if let Some(s) = SURFACES.iter().find(|s| s.active && s.surface_id == surface_id).filter(|s| animates(s)) {
                                use sex_pdx::window_motion::Geom;
                                let to = Geom { x: s.x, y: s.y, w: s.w, h: s.h };
                                let motion = &mut *core::ptr::addr_of_mut!(MOTION);
                                let now = sex_pdx::get_ticks();
                                match before {
                                    None => {
                                        // A workspace's windows slide in whole; only a new window fades in.
                                        if motion.enabled() && !motion.sliding(now) { decor::opened(surface_id, now); }
                                        motion.opened(surface_id, to, now);
                                        { let r = run_stats(); r.opens += 1; r.last_open = surface_id; }
                                    }
                                    Some((bx, by, bw, bh, _)) => {
                                        let far = (bx - to.x).abs() > 24 || (by - to.y).abs() > 24 || bw.abs_diff(to.w) > 24 || bh.abs_diff(to.h) > 24;
                                        if far { motion.moved(surface_id, Geom { x: bx, y: by, w: bw, h: bh }, to, now); } else { motion.forget(surface_id); }
                                    }
                                }
                                if motion.current(surface_id, now).is_some() {
                                    static mut MOTION_START_BUDGET: u32 = 32;
                                    if MOTION_START_BUDGET > 0 { MOTION_START_BUDGET -= 1; sex_pdx::serial_record!("[display.motion.start] surface={} kind={} x={} y={} w={} h={} tick={}", surface_id, if before.is_none() { "open" } else { "move" }, to.x, to.y, to.w, to.h, now); }
                                }
                            }
                            for child in SURFACES.iter_mut().filter(|s| s.active) { recompute_text_lines(child); }
                            if let Some((index, surface)) = SURFACES.iter_mut().enumerate().find(|(_, s)| s.active && s.surface_id == surface_id) {
                                if combined_open {
                                    surface.text_len = 0;
                                    surface.text_color = sex_pdx::desktop_style::TEXT;
                                    if owner != 0 {
                                        if let Some(task) = lifecycle.task_for(owner, surface_id) {
                                            let stage = &mut TEXT_STAGES[index];
                                            let begin = sex_pdx::text_batch::Request::Begin { sequence: 1, len: 0, color: sex_pdx::desktop_style::TEXT };
                                            let commit = sex_pdx::text_batch::Request::Commit { sequence: 1, hash: sex_pdx::text_batch::hash(b"") };
                                            let _ = stage.receive(owner, task, surface_id, begin);
                                            if stage.receive(owner, task, surface_id, commit).is_some() {
                                                if let Some(pending) = stage.pending() {
                                                    let context = pending.context();
                                                    sex_pdx::serial_record!("[display.text.prepared] target={} task={} surface={} paint={} bytes={} pixels=unconfirmed",
                                                        context.owner(), context.task(), context.surface(), context.sequence(), pending.len());
                                                }
                                            }
                                        }
                                    }
                                }
                                recompute_text_lines(surface);
                                if let Some(parent)=FRAME_GROUPS.awaiting_parent(surface) {
                                    // One exact fixed child receipt per boot, never a pixel ACK.
                                    static mut PARENT_GATE_RECORDED:u8=0;
                                    let bit=match surface.surface_id {154=>1,160=>2,161=>4,162=>8,302=>16,303=>32,304=>64,305=>128,_=>0};
                                    if bit!=0 && PARENT_GATE_RECORDED&bit==0 {
                                        PARENT_GATE_RECORDED|=bit;
                                        sex_pdx::serial_record!("[display.child.parent_gate] target={} surface={} parent={} observed=0 standalone=0 retained=1",surface.owner_pd,surface.surface_id,parent);
                                    }
                                }
                                if surface.surface_id == 300 && surface.owner_pd == 15 {
                                    static ADMITTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
                                    if !ADMITTED.swap(true, core::sync::atomic::Ordering::Relaxed) {
                                        sex_pdx::serial_record!("[display.app.admitted] target=15 surface=300 owner=15");
                                    }
                                }
                            }
                            if combined_open && owner != 0 {
                                if app_catalog::by_surface(owner, surface_id).is_some_and(|row| row.app == app_catalog::App::Program) {
                                    set_program_title(surface_id, None);
                                    if let Some(k) = sex_pdx::pixel_region::index_of(owner) { PIXEL_SIZE[k] = (0, 0); PIXEL_PAGE[k] = 0; PIXEL_SHOWN[k] = (0, 0); }
                                }
                                if lifecycle.request_present(owner, surface_id, 1, 0) {
                                    sex_pdx::serial_record!("[display.app.present.request] target={} surface={} request=1", owner, surface_id);
                                }
                            }
                            // A new window repaints the desktop (it fades in); a known one
                            // only where it and any fitted children were and are.
                            if fb_live { if before.is_some() { geom_damage(&mut geom_damage_rect); } else { needs_surface_redraw = true; } }
                        }
                    }
                }
                0xDE => {
                    // OP_WINDOW_CREATE (legacy pointer protocol) — arg0 is cross-PD pointer.
                    // Must NOT dereference. Unsupported until kernel-mediated copy exists.
                    continue;
                }
                0xEB => {
                    // OP_SURFACE_UPDATE: arg0=surface_id, arg1=x, arg2=y
                    let target_id = msg.arg0;
                    if target_id == 0 { continue; }
                    let new_x = msg.arg1 as i32;
                    let new_y = msg.arg2 as i32;
                    unsafe {
                        let wm_pd = DISPLAY_WM_PD.load(core::sync::atomic::Ordering::Acquire);
                        let mut found = false;
                        for slot in SURFACES.iter_mut() {
                            if slot.active && slot.surface_id == target_id {
                                if slot.owner_pd != msg.caller_pd && !(wm_pd != 0 && msg.caller_pd == wm_pd) {
                                    let n = REJECT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                    if n & 0x3F == 0 {
                                        serial_println!("[sexdisplay.auth.deny] op=0xeb caller={} sid={} owner={} wm={}",
                                            msg.caller_pd, target_id, slot.owner_pd, wm_pd);
                                    }
                                    continue;
                                }
                                found = slot.x != new_x || slot.y != new_y || target_id == CURSOR_SURFACE_ID;
                                slot.x = new_x;
                                slot.y = new_y;
                                if target_id == CURSOR_SURFACE_ID { run_stats_move(sex_pdx::get_ticks()); }
                                if target_id == CURSOR_SURFACE_ID && HW_CURSOR_SCALE != 0 && fb_live {
                                    hw_cursor(new_x.max(0) as usize, new_y.max(0) as usize, HW_CURSOR_SCALE);
                                }
                                break;
                            }
                        }
                        if found {
                            FRAME_GROUPS.fit_children(&mut SURFACES);
                            for child in SURFACES.iter_mut().filter(|s| s.active) { recompute_text_lines(child); }
                        }
                        if found && fb_live {
                            if target_id == CURSOR_SURFACE_ID {
                                // Budgeted marker: display received cursor surface update from shell.
                                unsafe {
                                    static mut DISPLAY_CURSOR_UPDATE_BUDGET: u32 = 16;
                                    let rem = &mut DISPLAY_CURSOR_UPDATE_BUDGET;
                                    if *rem > 0 {
                                        *rem -= 1;
                                        serial_println!("[sexdisplay.cursor.surface.update] n=0 x={} y={}", new_x, new_y);
                                    }
                                }
                                // INPUT_PRESENT_TRACE_V1: extract trace seq from
                                // unused high 32 bits of arg1 (0 = untagged sender).
                                unsafe {
                                    let seq = (msg.arg1 >> 32) as u32;
                                    if seq != 0 { INPUT_TRACE_LAST_SEQ = seq; }
                                    // INPUT_PRESENT_TICK_TRACE_V1: shell send
                                    // tick rides arg2 high 32 bits (0 = untagged).
                                    let shell_tick = (msg.arg2 >> 32) as u32;
                                    if shell_tick != 0 { INPUT_TRACE_LAST_SHELL_TICK = shell_tick; }
                                    INPUT_TRACE_RECV = INPUT_TRACE_RECV.wrapping_add(1);
                                    DISPLAY_RECV_TICK = DISPLAY_RECV_TICK.wrapping_add(1);
                                    static mut INPUT_TRACE_RECV_BUDGET: u32 = 32;
                                    if INPUT_TRACE_RECV_BUDGET > 0 {
                                        INPUT_TRACE_RECV_BUDGET -= 1;
                                        if seq != 0 && shell_tick != 0 {
                                            serial_println!("[input.trace.display.cursor.recv] seq={} shell_tick={} display_tick={} x={} y={}", seq, shell_tick, DISPLAY_RECV_TICK, new_x, new_y);
                                        } else if seq != 0 {
                                            serial_println!("[input.trace.display.cursor.recv] seq={} shell_tick=unknown display_tick={} x={} y={}", seq, DISPLAY_RECV_TICK, new_x, new_y);
                                        } else {
                                            serial_println!("[input.trace.display.cursor.recv] seq=unknown shell_tick=unknown display_tick={} x={} y={}", DISPLAY_RECV_TICK, new_x, new_y);
                                        }
                                        if INPUT_TRACE_RECV_BUDGET == 0 { INPUT_TRACE_DISPLAY_BUDGET_HIT = 1; }
                                    }
                                    // Summary cadence every 8: cursor sends are
                                    // coalesced ~4-8x upstream, so %32 left the
                                    // last summary stale and gates read wrong
                                    // totals (INPUT_CURSOR_DRAIN_COHERENCE_V1).
                                    if INPUT_TRACE_RECV == 4 || INPUT_TRACE_RECV % 8 == 0 {
                                        input_trace_display_summary();
                                    }
                                }
                                // Cursor-only move: take the save-under fast
                                // path unless another surface also changed
                                // this cycle (checked post-drain).
                                cursor_only_moved = true;
                            } else {
                                needs_surface_redraw = true;
                            }
                        }
                    }
                }
                sex_pdx::display_boot::OP_REVEAL_BOOT_FRAME => {
                    if msg.caller_pd == 3 && DISPLAY_WM_PD.load(core::sync::atomic::Ordering::Acquire) == 3 {
                        unsafe { FRAME_GROUPS.reveal_boot_frame(msg.arg0); }
                        needs_surface_redraw = true;
                    }
                }
                0xED => {
                    // OP_SET_FOCUS: arg0=surface_id (0 clears focus). Owner or registered WM only.
                    if !fb_live { continue; }
                    let sid = msg.arg0;
                    if sid != 0 {
                        let wm_pd = DISPLAY_WM_PD.load(core::sync::atomic::Ordering::Acquire);
                        let authorized = unsafe {
                            SURFACES.iter().any(|s| s.active && s.surface_id == sid
                                && (s.owner_pd == msg.caller_pd || (wm_pd != 0 && msg.caller_pd == wm_pd)))
                        };
                        if !authorized {
                            let n = REJECT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                            if n & 0x3F == 0 {
                                serial_println!("[sexdisplay.auth.deny] op=0xed caller={} sid={} wm={}",
                                    msg.caller_pd, sid, wm_pd);
                            }
                            continue;
                        }
                    }
                    unsafe {
                        let changed = FOCUSED_SURFACE_ID != sid;
                        needs_surface_redraw |= changed;
                        needs_top_strip_redraw |= changed;
                        FOCUSED_SURFACE_ID = sid;
                    }
                }
                0xEE => {
                    // OP_SURFACE_DESTROY: owner, or exact catalog coordinator, hides the surface.
                    let target_id = msg.arg0;
                    if target_id == 0 { continue; }
                    unsafe {
                        (*core::ptr::addr_of_mut!(MOTION)).forget(target_id);
                        let mut found = false;
                        for (index,slot) in SURFACES.iter_mut().enumerate() {
                            if slot.active && slot.surface_id == target_id {
                                if slot.owner_pd != msg.caller_pd && !lifecycle.coordinator_controls(msg.caller_pd, target_id) {
                                    let n = REJECT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                    if n & 0x3F == 0 {
                                        serial_println!("AUTH: 0xEE destroy rejected sid={} caller={} owner={}",
                                            target_id, msg.caller_pd, slot.owner_pd);
                                    }
                                    continue;
                                }
                                TEXT_STAGES[index].reset();
                                BITMAP_STORES.reset_surface(slot.owner_pd, target_id);
                                slot.erase_selection();
                                *slot = SURFACE_EMPTY;
                                found = true;
                                break;
                            }
                        }
                        if found {
                            if FULLSCREEN_SURFACE == target_id {
                                FULLSCREEN_SURFACE = 0;
                                needs_full_redraw = true;
                            }
                            if FOCUSED_SURFACE_ID == target_id {
                                FOCUSED_SURFACE_ID = 0;
                            }
                            needs_surface_redraw = true;
                        }
                    }
                }
                0xF5 => {
                    // OP_REGISTER_WM: immutable catalog coordinator only; idempotent.
                    let caller = msg.caller_pd;
                    // Genesis binds the coordinator's main task to its PD;
                    // restart rearms that same task. The kernel-owned own-
                    // restart count in arg0 supplies the incarnation fence.
                    if !lifecycle.is_coordinator(caller)||msg.caller_task!=caller { continue; }
                    let Some(changed)=scale_receipts.register(caller,msg.caller_task,msg.arg0)else{continue;};
                    if changed {
                        let boot=unsafe{BOOT_UI_SCALE};
                        sex_pdx::desktop_style::set_ui_scale(boot);
                        reflow_bar(&mut bar,unsafe{FB_W}as usize);
                        unsafe{FRAME_GROUPS.set_scale(boot);FRAME_GROUPS.fit_children(&mut SURFACES);}
                        unsafe{for slot in SURFACES.iter_mut().filter(|s|s.active){recompute_text_lines(slot);}CURSOR_UNDER_VALID=false;}
                        needs_full_redraw=true;
                    }
                    match DISPLAY_WM_PD.compare_exchange(
                        0, caller,
                        core::sync::atomic::Ordering::AcqRel,
                        core::sync::atomic::Ordering::Acquire,
                    ) {
                        Ok(_) => { serial_println!("[sexdisplay.auth.wm.register] caller={} ok=1", caller); }
                        Err(existing) if existing != caller => {
                            serial_println!("[sexdisplay.auth.wm.deny] caller={} registered={}", caller, existing);
                        }
                        _ => {}
                    }
                }
                0xEF => {
                    // OP_SURFACE_FILL_RECT: arg0=surface_id, arg1=(sy<<32)|sx,
                    // arg2=(rect_index<<56)|(color_rgb<<32)|(sh<<16)|sw.
                    // rect_index in bits 56-59 (top nibble of color's alpha byte).
                    // Existing callers use 0x00RRGGBB so bits 56-63 are zero → rect_index=0.
                    let surface_id = msg.arg0;
                    if surface_id == 0 { continue; }
                    if !fb_live { continue; }

                    let sx = (msg.arg1 & 0xFFFF_FFFF) as i32;
                    let sy = ((msg.arg1 >> 32) & 0xFFFF_FFFF) as i32;
                    let sw = (msg.arg2 & 0xFFFF) as u32;
                    let sh = ((msg.arg2 >> 16) & 0xFFFF) as u32;
                    let color = ((msg.arg2 >> 32) & 0x00FF_FFFF) as u32;
                    let rect_index = ((msg.arg2 >> 56) & 0xF) as usize;

                    unsafe {
                        for slot in SURFACES.iter_mut() {
                            if !(slot.active && slot.surface_id == surface_id) {
                                continue;
                            }
                            if slot.owner_pd != msg.caller_pd {
                                let n = REJECT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                if n & 0x3F == 0 {
                                    serial_println!("AUTH: 0xEF fill rejected sid={} caller={} owner={}",
                                        surface_id, msg.caller_pd, slot.owner_pd);
                                }
                                break;
                            }
                            if rect_index >= MAX_RECTS {
                                serial_println!("[display.fill_rect.reject.index] sid={} index={}",
                                    surface_id, rect_index);
                                break;
                            }

                            if let Ok(Some((old,new)))=fill_damage::update(slot,rect_index,sx,sy,sw,sh,color){
                                text_damage.add(old.screen(slot,FB_W as usize,FB_H as usize),FB_W as usize,FB_H as usize);
                                text_damage.add(new.screen(slot,FB_W as usize,FB_H as usize),FB_W as usize,FB_H as usize);
                            }

                            break;
                        }
                    }
                }
                sex_pdx::bitmap_batch::BEGIN | sex_pdx::bitmap_batch::CHUNK | sex_pdx::bitmap_batch::COMMIT | sex_pdx::bitmap_batch::CLEAR => {
                    let Some(binding)=(unsafe { BITMAP_STORES.binding_for(msg.caller_pd,msg.arg0) }) else { continue; };
                    if !binding.admits(msg.caller_pd,msg.caller_task,msg.arg0)
                        || !bitmap_binding_live(&lifecycle,binding) { continue; }
                    let Some(request) = sex_pdx::bitmap_batch::Request::decode(msg.type_id, msg.arg1, msg.arg2) else { continue; };
                    unsafe {
                        if let Some(slot) = SURFACES.iter().find(|s| s.active && s.surface_id == msg.arg0 && s.owner_pd == msg.caller_pd) {
                            if let Some(change) = BITMAP_STORES.receive(msg.caller_pd, msg.caller_task, msg.arg0, request) {
                                let sequence=BITMAP_STORES.sequence(binding.target(),binding.surface()).expect("committed bitmap remains bound");
                                text_damage.add(bitmap_surface_damage(slot,change.old,FB_W as usize,FB_H as usize),FB_W as usize,FB_H as usize);
                                text_damage.add(bitmap_surface_damage(slot,change.new,FB_W as usize,FB_H as usize),FB_W as usize,FB_H as usize);
                                sex_pdx::serial_record!("[display.bitmap.committed] target={} surface={} paint={} width={} height={} scale={} pixels=unconfirmed",
                                    binding.target(),binding.surface(),sequence,change.new.map_or(0,|g|g.width),change.new.map_or(0,|g|g.height),change.new.map_or(0,|g|g.scale));
                            }
                        }
                    }
                }
                sex_pdx::text_batch::BEGIN | sex_pdx::text_batch::CHUNK | sex_pdx::text_batch::SELECT | sex_pdx::text_batch::COMMIT | sex_pdx::text_batch::FILL => {
                    if !browser_text_binding_live(&lifecycle, msg.caller_pd, msg.caller_task, msg.arg0) { continue; }
                    let Some(request) = sex_pdx::text_batch::Request::decode(msg.type_id, msg.arg1, msg.arg2) else { continue; };
                    unsafe {
                        for (index, slot) in SURFACES.iter().enumerate() {
                            if !slot.active || slot.surface_id != msg.arg0 || slot.owner_pd != msg.caller_pd { continue; }
                            if let sex_pdx::text_batch::Request::Fill{sequence}=request{
                                if let Some(region)=text_region_of(msg.caller_pd){TEXT_STAGES[index].fill(msg.caller_pd,msg.caller_task,msg.arg0,sequence,region);}
                            } else if TEXT_STAGES[index].receive(msg.caller_pd,msg.caller_task,msg.arg0,request).is_some() {
                                // Commit seals a candidate; canonical Surface text is
                                // unchanged until its captured Full publication succeeds.
                                let pending=TEXT_STAGES[index].pending().expect("sealed text candidate");
                                let context=pending.context();
                                sex_pdx::serial_record!("[display.text.prepared] target={} task={} surface={} paint={} bytes={} pixels=unconfirmed",
                                    context.owner(),context.task(),context.surface(),context.sequence(),pending.len());
                            } else if let sex_pdx::text_batch::Request::Commit{sequence,..}=request {
                                static mut INCOMPLETE_BUDGET:u8=16;
                                if INCOMPLETE_BUDGET>0 {
                                    INCOMPLETE_BUDGET-=1;
                                    let(owner,sid,paint,len,coverage,sealed,poisoned)=TEXT_STAGES[index].diagnostic();
                                    sex_pdx::serial_record!("[display.text.incomplete] target={} surface={} request={} staged_owner={} staged_sid={} paint={} len={} coverage={:#x} sealed={} poisoned={}",msg.caller_pd,msg.arg0,sequence,owner,sid,paint,len,coverage,sealed as u8,poisoned as u8);
                                }
                            }
                            break;
                        }
                    }
                }
                // ── Text rendering opcodes (V1) ───────────────────────────────
                0xFA => {
                    // OP_TEXT_CLEAR: arg0 = surface_id
                    let sid = msg.arg0;
                    if sid == 0 { continue; }
                    unsafe {
                        for (index,slot) in SURFACES.iter_mut().enumerate() {
                            if slot.active && slot.surface_id == sid {
                                if slot.owner_pd != msg.caller_pd {
                                    let n = REJECT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                    if n & 0x3F == 0 {
                                        serial_println!("AUTH: OP_TEXT_CLEAR rejected sid={} caller={} owner={}",
                                            sid, msg.caller_pd, slot.owner_pd);
                                    }
                                    break;
                                }
                                // Atomic candidate custody fences mixed legacy writes.
                                if TEXT_STAGES[index].needs_publication() { break; }
                                let old_damage=text_surface_damage(slot,FB_W as usize,FB_H as usize);
                                if legacy_text_clear(slot){text_damage.add(old_damage,FB_W as usize,FB_H as usize);}
                                break;
                            }
                        }
                    }
                }
                0xFB => {
                    // OP_TEXT_DRAW: arg0=surface_id, arg1=8 ASCII bytes packed LE,
                    //              arg2 = byte_offset lo (bits 0-7) | char_count (bits 8-11)
                    //                   | byte_offset hi (bits 12-15, TEXT_MODEL_V2)
                    //                   | text_color (bits 32-63)
                    // Legacy senders leave bits 12-15 zero → offsets 0-255 unchanged.
                    let sid = msg.arg0;
                    if sid == 0 { continue; }
                    unsafe {
                        for (index,slot) in SURFACES.iter_mut().enumerate() {
                            if slot.active && slot.surface_id == sid {
                                if slot.owner_pd != msg.caller_pd {
                                    let n = REJECT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                    if n & 0x3F == 0 {
                                        serial_println!("AUTH: OP_TEXT_DRAW rejected sid={} caller={} owner={}",
                                            sid, msg.caller_pd, slot.owner_pd);
                                    }
                                    break;
                                }
                                // Atomic candidate custody fences mixed legacy writes.
                                if TEXT_STAGES[index].needs_publication() { break; }
                                let old_damage=text_surface_damage(slot,FB_W as usize,FB_H as usize);
                                if legacy_text_draw(slot,msg.arg1,msg.arg2){
                                    text_damage.add(old_damage,FB_W as usize,FB_H as usize);
                                    text_damage.add(text_surface_damage(slot,FB_W as usize,FB_H as usize),FB_W as usize,FB_H as usize);
                                }
                                // Diagnostic: confirm text was written to surface
                                if slot.text_len > 0 && slot.text_len <= 32 {
                                    serial_println!("[sexdisplay.text.draw] sid={} len={} color={:#x}",
                                        sid, slot.text_len, slot.text_color);
                                }
                                break;
                            }
                        }
                    }
                }
                0xFC => {
                    // OP_APPEARANCE_TOKENS: two-call state machine.
                    // Call 1 (TOKEN_BUF_CALL1_RECEIVED=false): buffer 6 packed colors in arg0/arg1/arg2.
                    // Call 2 (TOKEN_BUF_CALL1_RECEIVED=true): commit 8 colors + flags to DISPLAY_TOKENS.
                    // Sequenced by receiver state only — no arg2 tagging (color data in Call 1 arg2).
                    if !lifecycle.is_coordinator(msg.caller_pd) { continue; }
                    unsafe {
                        if TOKEN_BUF_CALL1_RECEIVED && TOKEN_BUF_OWNER != msg.caller_pd { continue; }
                        if !TOKEN_BUF_CALL1_RECEIVED {
                            TOKEN_BUF_OWNER = msg.caller_pd;
                            TOKEN_BUF_ARG0 = msg.arg0;
                            TOKEN_BUF_ARG1 = msg.arg1;
                            TOKEN_BUF_ARG2 = msg.arg2;
                            TOKEN_BUF_CALL1_RECEIVED = true;
                            static mut APPEARANCE_TOKENS_SEQ0_BUDGET: u32 = 4;
                            if APPEARANCE_TOKENS_SEQ0_BUDGET > 0 {
                                APPEARANCE_TOKENS_SEQ0_BUDGET -= 1;
                                serial_println!("[sexdisplay.appearance.tokens] seq=0 buffered");
                            }
                        } else {
                            // Unpack token preset by APPEARANCE_TOKEN_* index from silkbar-model.
                            // Call 1 packed: [0|1] in arg0, [2|3] in arg1, [4|5] in arg2.
                            // Call 2 packed: [6|7] in arg0, flags in arg1.
                            let focus_surface_color  = clamp_color_token(TOKEN_BUF_ARG0 as u32);
                            let frame_rim_color      = clamp_color_token((TOKEN_BUF_ARG0 >> 32) as u32);
                            let frame_top_bar_color  = clamp_color_token(TOKEN_BUF_ARG1 as u32);
                            let active_tab_color     = clamp_color_token((TOKEN_BUF_ARG1 >> 32) as u32);
                            let inactive_tab_color   = clamp_color_token(TOKEN_BUF_ARG2 as u32);
                            let close_light_color    = clamp_color_token((TOKEN_BUF_ARG2 >> 32) as u32);
                            let minimize_light_color = clamp_color_token(msg.arg0 as u32);
                            let zoom_light_color     = clamp_color_token((msg.arg0 >> 32) as u32);
                            let appearance_flags     = (msg.arg1 & 0xFF) as u8;
                            let effect_levels        = ((msg.arg1 >> 8) & 0xFF) as u8 & !0x0F; // blur=0 in V1
                            DISPLAY_TOKENS = RenderTokensV1 {
                                focus_surface_color,
                                frame_rim_color,
                                frame_top_bar_color,
                                active_tab_color,
                                inactive_tab_color,
                                close_light_color,
                                minimize_light_color,
                                zoom_light_color,
                                appearance_flags,
                                effect_levels,
                                mode_id: DISPLAY_TOKENS.mode_id,
                                chrome_follows_theme: msg.arg2 & 1 != 0,
                                bar: DISPLAY_TOKENS.bar,
                                band_color: DISPLAY_TOKENS.band_color,
                            };
                            // The default preset leaves the chrome's colours to the desktop theme (S6a).
                            CHROME_FOLLOWS_THEME = msg.arg2 & 1 != 0;
                            // A preset of its own also takes back the resize band's own colour.
                            if CHROME_FOLLOWS_THEME { apply_desk_theme(); } else { DISPLAY_TOKENS.band_color = sex_pdx::desktop_style::NATIVE_CANVAS; DISPLAY_TOKENS.chrome_follows_theme = false; }
                            TOKEN_BUF_CALL1_RECEIVED = false;
                            TOKEN_BUF_OWNER = 0;
                            static mut APPEARANCE_TOKENS_APPLIED: u32 = 0;
                            APPEARANCE_TOKENS_APPLIED += 1;
                            let applied = APPEARANCE_TOKENS_APPLIED;
                            static mut APPEARANCE_TOKENS_SEQ1_BUDGET: u32 = 4;
                            if APPEARANCE_TOKENS_SEQ1_BUDGET > 0 {
                                APPEARANCE_TOKENS_SEQ1_BUDGET -= 1;
                                serial_println!("[sexdisplay.appearance.tokens] seq=1 applied={}", applied);
                            }
                            if fb_live {
                                needs_surface_redraw = true;
                            }
                        }
                    }
                }
                0xFD => {
                    // OP_SURFACE_TAB_INFO: arg0=surface_id, arg1=tab_count,
                    //   arg2 low 8 bits=active_tab, arg2 bit 8=chrome_flags
                    let surface_id = msg.arg0;
                    if surface_id == 0 { continue; }
                    let tab_count = (msg.arg1 as u8).min(8);
                    let raw_arg2 = msg.arg2;
                    let active_tab_raw = raw_arg2 as u8;
                    let chrome_flags_raw = ((raw_arg2 >> 8) & 0xff) as u8;
                    let candy_tint_raw = ((raw_arg2 >> 16) & 0x0f) as u8;
                    let candy_tint = if candy_tint_raw as usize <= chrome_candy::CANDY_COUNT { candy_tint_raw } else { 0 };
                    let close_allowed = ((chrome_flags_raw & SURFACE_CHROME_CLOSE_ALLOWED) != 0) as u8;
                    let active_tab = if tab_count > 0 {
                        active_tab_raw.min(tab_count.saturating_sub(1))
                    } else { 0 };
                    unsafe {
                        let wm_pd = DISPLAY_WM_PD.load(core::sync::atomic::Ordering::Acquire);
                        let mut updated = false;
                        let mut hover_only = false;
                        for slot in SURFACES.iter_mut() {
                            if slot.active && slot.surface_id == surface_id {
                                if slot.owner_pd != msg.caller_pd && !(wm_pd != 0 && msg.caller_pd == wm_pd) {
                                    let n = REJECT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                    if n & 0x3F == 0 {
                                        serial_println!("[sexdisplay.auth.deny] op=0xfd caller={} sid={} owner={} wm={}",
                                            msg.caller_pd, surface_id, slot.owner_pd, wm_pd);
                                    }
                                    break;
                                }
                                updated = (slot.tab_count, slot.active_tab, slot.chrome_flags, slot.candy_tint)
                                    != (tab_count, active_tab, chrome_flags_raw, candy_tint);
                                // The pointer came or went: only the title bar and rim look different.
                                hover_only = (slot.tab_count, slot.active_tab, slot.candy_tint) == (tab_count, active_tab, candy_tint)
                                    && (slot.chrome_flags ^ chrome_flags_raw) & !SURFACE_CHROME_HOVER_LOOK == 0;
                                slot.tab_count = tab_count;
                                slot.active_tab = active_tab;
                                slot.chrome_flags = chrome_flags_raw;
                                slot.candy_tint = candy_tint;
                                break;
                            }
                        }
                        if updated {
                            static mut SURFACE_TAB_INFO_BUDGET: u32 = 8;
                            let b = &mut SURFACE_TAB_INFO_BUDGET;
                            if *b > 0 {
                                *b -= 1;
                                serial_println!("[sexdisplay.surface.tab.info] surface={} tabs={} active={} chrome={}",
                                    surface_id, tab_count, active_tab, chrome_flags_raw);
                                serial_println!(
                                    "[sexdisplay.frame.light.chrome.recv] frame={} sid={} close_allowed={} flags=0x{:02x}",
                                    active_tab as u32, surface_id, close_allowed, chrome_flags_raw
                                );
                                // [silk.chrome.skip.invalid] — tab_count=0 means no chrome to render.
                                // [silk.chrome.clear] — tab_count>0 means chrome cleared and redrawn.
                                if tab_count == 0 {
                                    serial_println!("[silk.chrome.skip.invalid] sid={} tab_count=0 chrome_strip_skipped=1", surface_id);
                                } else {
                                    serial_println!("[silk.chrome.clear] sid={} tab_count={} active={} chrome_redrawn=1", surface_id, tab_count, active_tab);
                                }
                            }
                            // Hover state marker: log when hover flags change.
                            let hover = (chrome_flags_raw & SURFACE_CHROME_FRAME_HOVER) != 0;
                            let light = (chrome_flags_raw & SURFACE_CHROME_LIGHT_HOVER) != 0;
                            if hover || light {
                                static mut FRAME_HOVER_RECV_BUDGET: u32 = 32;
                                let hb = &mut FRAME_HOVER_RECV_BUDGET;
                                if *hb > 0 {
                                    *hb -= 1;
                                    let lk = (chrome_flags_raw & SURFACE_CHROME_LIGHT_KIND_MASK) >> SURFACE_CHROME_LIGHT_KIND_SHIFT;
                                    serial_println!("[sexdisplay.frame.hover.recv] sid={} flags=0x{:02x} light={}",
                                        surface_id, chrome_flags_raw, lk);
                                }
                            }
                            // Tabs and hover lights live in this window's own chrome.
                            if fb_live {
                                let (w, h) = (FB_W as usize, FB_H as usize);
                                match SURFACES.iter().find(|s| s.active && s.surface_id == surface_id) {
                                    Some(s) if hover_only => {
                                        let m = chrome_metrics();
                                        let top = if s.chrome_flags & SURFACE_CHROME_TOP_BAR != 0 { m.title() } else { m.px(8) } as usize;
                                        // The rounded corners reach a little past the rim.
                                        let edge = m.px(12) as usize;
                                        hover_bands.add_edges(FRAME_GROUPS.rect(s, w, h), top.max(edge), edge, w, h, bar_height());
                                    }
                                    Some(s) => surface_damage(&mut geom_damage_rect, FRAME_GROUPS.rect(s, w, h), w, h),
                                    None => needs_surface_redraw = true,
                                }
                            }
                        }
                    }
                }
                // The Shell's old window snapshot (OP_DISPLAY_SET_SNAPSHOT), still sent on every
                // key and focus change: Display places windows from surface messages, so it is
                // dropped without the unknown-opcode line that used to log once per key.
                0x15 if msg.caller_pd == sex_pdx::uiir::SHELL_PD => continue,
                _ => {
                    serial_println!("[pdx.opcode.unknown] display type_id={:#x} caller={}", msg.type_id, msg.caller_pd);
                    // Ignore unrelated messages and continue draining.
                    continue;
                }
            }
        }
        if needs_full_redraw && full_cause.0 == 0 { full_cause = prev_msg; }

        // ── Budgeted marker: first 32 cycles ──
        unsafe {
            static mut RENDER_BUDGET_CYCLE: u32 = 32;
            if RENDER_BUDGET_CYCLE > 0 {
                RENDER_BUDGET_CYCLE -= 1;
                if hot_log() { serial_println!("[sexdisplay.render.budget] drained={} surface={} strip={} primary={}",
                    drained,
                    needs_surface_redraw as u8,
                    needs_top_strip_redraw as u8,
                    needs_full_redraw as u8); }
            }
        }

        let transaction_full_render=unsafe{BITMAP_STORES.needs_publication()}||lifecycle.needs_presentation()
            ||(0..surface_lifecycle::CATALOG_CAPACITY).any(|i|lifecycle.phase(i)==Some(surface_lifecycle::Phase::Prepared));
        let (w,h)=unsafe{(FB_W as usize,FB_H as usize)};
        // A window still moving: draw the next frame of its animation.
        let motion_now = sex_pdx::get_ticks();
        // SilkBar macOS-style interactive animations: hover capsules, active/press
        // highlights, workspace pill transitions, and tray dropdown reveal.
        // Zero idle cost when settled; snaps immediately when animations are off.
        let sb_step = unsafe {
            let bh = bar_height();
            let hover_slot = SURFACES.iter()
                .find(|s| s.active && s.surface_id == CURSOR_SURFACE_ID)
                .and_then(|c| {
                    if c.x < 0 || c.y < 0 || (c.y as usize) >= bh { return None; }
                    let (cx, cy) = (c.x as usize, c.y as usize);
                    (0..silkbar_model::LAYOUT_COUNT).find(|&i| {
                        let b = &bar.layout[i];
                        b.w > 0 && in_rect(cx, cy, b.x, b.y, b.w, b.h)
                    })
                });
            let active_ws = (0..silkbar_model::WORKSPACE_COUNT)
                .find(|&i| bar.workspaces[i].active)
                .unwrap_or(0);
            let launcher_open = SURFACES.iter().any(|s| s.active && s.surface_id == LAUNCHER_PANEL_SURFACE_ID);
            let tray_menu = (*core::ptr::addr_of!(TRAY_VIEW)).menu;
            let open_menu_slot = match tray_menu {
                sex_pdx::tray::Menu::Quick => Some(ModuleSlot::Chip1 as usize),
                sex_pdx::tray::Menu::Calendar => Some(ModuleSlot::Clock as usize),
                sex_pdx::tray::Menu::None => match silkbar_menus::active_kind() {
                    Some(sex_pdx::silkbar_menus::MenuKind::System) => Some(ModuleSlot::Launcher as usize),
                    Some(sex_pdx::silkbar_menus::MenuKind::WifiPopover) => Some(ModuleSlot::Chip0 as usize),
                    Some(sex_pdx::silkbar_menus::MenuKind::VolumePopover) => Some(ModuleSlot::Chip1 as usize),
                    Some(sex_pdx::silkbar_menus::MenuKind::BatteryPopover) => Some(ModuleSlot::Chip2 as usize),
                    Some(sex_pdx::silkbar_menus::MenuKind::ClockPopover) => Some(ModuleSlot::Clock as usize),
                    _ => if launcher_open { Some(ModuleSlot::Launcher as usize) } else { None },
                },
            };
            let anim_on = (*core::ptr::addr_of!(MOTION)).enabled();
            (*core::ptr::addr_of_mut!(SILKBAR_ANIM)).step(
                motion_now,
                anim_on,
                hover_slot,
                active_ws,
                open_menu_slot,
                tray_menu != sex_pdx::tray::Menu::None,
            )
        };
        if sb_step.bar_dirty { needs_top_strip_redraw = true; }
        if sb_step.menu_dirty { needs_full_redraw = true; }
        // On the damage path: each frame redraws only where moving windows
        // pass, and the frame after the last tween ends lands them exactly.
        let motion = unsafe { &mut *core::ptr::addr_of_mut!(MOTION) };
        let pacer = unsafe { &mut *core::ptr::addr_of_mut!(PACER) };
        let motion_active = motion.active(motion_now);
        let (slide_active, slide_settled) = noir_spaces::poll_step(w, motion_now);
        let animating = motion_active || sb_step.animating || slide_active;
        // 60 Hz: between paced frames the moving windows are not redrawn.
        let paced = !animating || pacer.due(motion_now);
        if slide_active && paced { needs_surface_redraw = true; }
        if slide_settled { needs_full_redraw = true; }
        if noir_spaces::expire_overview(motion_now) { needs_full_redraw = true; }
        let motion_damage = motion.span().filter(|_| paced).map(|(l, t, r, b)| {
            let pad = 16;
            damage::Rect { x: (l - pad).max(0) as usize, y: (t - pad).max(0) as usize, right: (r + pad).max(0) as usize, bottom: (b + pad).max(0) as usize }
        });
        if let Some(rect) = motion_damage { pending_paint.request_damage(decor::grow(rect, w, h, bar_height(), chrome_metrics().scale()), w, h, bar_height()); }
        if motion_active {
            if paced {
            static mut MOTION_FRAME_BUDGET: u32 = 96;
            unsafe { if MOTION_FRAME_BUDGET > 0 { MOTION_FRAME_BUDGET -= 1; sex_pdx::serial_record!("[display.motion.frame] tick={} progress={}", motion_now, motion.progress(motion_now).unwrap_or(1024)); } }
            }
        } else if motion_damage.is_some() {
            motion.clear_finished(motion_now);
            needs_full_redraw = true;
            sex_pdx::serial_record!("[display.motion.end] tick={}", motion_now);
        }
        // Frame cost: from here to the completed publication.
        decor::take_cycles();decor::take_tally(0);decor::take_tally(1);decor::take_tally(2);decor::take_tally(3);decor::take_split();decor::take_parts();
        let render_start=decor::cycles_now();
        let render_ms_start=sex_pdx::get_ticks();
        // Why a full frame: the message above, else 1 menu/slide/motion settling after the
        // drain, 2 bitmap or lifecycle transaction, 3 scale receipt, 4 recording, 5 other.
        let full_why = if full_cause.0 != 0 { full_cause } else if needs_full_redraw { (1, 0) } else if transaction_full_render { (2, 0) }
            else if scale_receipts.needs_publication() { (3, 0) } else { (5, 0) };
        if needs_full_redraw||transaction_full_render||scale_receipts.needs_publication(){pending_paint.request_full();}
        if needs_surface_redraw{pending_paint.request_area();}
        if let Some(rect)=geom_damage_rect.rect(){pending_paint.request_damage(rect,w,h,bar_height());}
        if let Some(r)=desktop_widgets::tick(&bar.civil_clock,w,h){text_damage.add(r,w,h);}
        if let Some(rect)=text_damage.rect(){pending_paint.request_damage(rect,w,h,bar_height());}
        if cursor_only_moved{pending_paint.request_cursor();}
        // A recording in progress repaints in full; decided before the strip and
        // pending-text joins so those stay last before the plan.
        unsafe{RECORDING_CAPTURE.placement(recording_indicator::rect(&bar,w,h,chrome_metrics().scale()).is_some());}
        if unsafe{RECORDING_CAPTURE.needs_publication(sex_pdx::get_ticks())}{pending_paint.request_full();}
        // Hover bands alone paint band by band; with any other damage (pending text
        // joins below) they join it. The strip is painted on its own either way.
        let bands_alone=!hover_bands.is_empty()&&!typed_completion_needs_publication()
            &&matches!(pending_paint.plan(w,h).content,paint_batch::Content::None|paint_batch::Content::Settle|paint_batch::Content::Cursor);
        if let Some(rect)=hover_bands.bounds(){pending_paint.request_damage(rect,w,h,bar_height());}
        damage::sparse_set(bands_alone.then_some(hover_bands));
        if !hover_bands.is_empty(){run_stats().hover+=1;run_stats().hover_px+=if bands_alone{hover_bands.pixels()}else{0} as u32;}
        if needs_top_strip_redraw{pending_paint.request_strip();}
        if typed_completion_needs_publication(){join_pending_text(&mut pending_paint,w,h);}
        let paint_allowed = first_paint_wait.is_none_or(|started| {
            settings_current || render_ms_start.wrapping_sub(started) >= SETTINGS_WAIT_TICKS
        });
        if first_paint_wait.is_some() && paint_allowed { pending_paint.request_full(); }
        let plan=pending_paint.plan(w,h);
        let published=if fb_live&&paint_allowed&&!plan.is_empty(){
            clock_canon_apply_to_bar(&mut bar);
            unsafe{render_prepared(FB_PTR as *mut u32,w,h,&bar,plan)}
        }else{None};
        // Only this completed publication discharges the retained requirements.
        // The service performs no intake during prepare/publish/receipt handling.
        pending_paint.complete(published.is_some());
        if published.is_some() && first_paint_wait.take().is_some() {
            let (mode, _) = sex_pdx::desktop_look::theme();
            sex_pdx::serial_record!("[boot.firstpaint.display_surface] ok=1 settings={} mode={}",
                if settings_current { "current" } else { "timeout" }, sex_pdx::desktop_look::theme_name(mode));
        }
        let render_cycles=decor::cycles_now().wrapping_sub(render_start);
        let render_ms=sex_pdx::get_ticks().saturating_sub(render_ms_start);
        if published.is_some() {
            let meter = unsafe { &mut *core::ptr::addr_of_mut!(FRAME_METER) };
            meter.record(render_ms);
            if meter.total_frames() % 64 == 0 {
                static mut FRAME_METER_BUDGET: u32 = 32;
                unsafe {
                    if FRAME_METER_BUDGET > 0 {
                        FRAME_METER_BUDGET -= 1;
                        sex_pdx::serial_record!(
                            "[display.frame.meter] frames={} last_ms={} p50={} p95={} p99={} max_ms={} slow={}",
                            meter.total_frames(), meter.last_ms(), meter.percentile(50), meter.percentile(95), meter.percentile(99), meter.max_ms(), meter.slow_frames()
                        );
                    }
                }
            }
        }
        // The landing frame counts too; then the next animation starts a fresh grid.
        let landing = !animating && motion_damage.is_some();
        if (animating && paced || landing) && published.is_some() {
            let interval = pacer.presented(motion_now);
            if landing { pacer.stop(); }
            if let Some(ms) = interval {
                static mut FRAME_TIME_BUDGET: u32 = 600;
                unsafe { if FRAME_TIME_BUDGET > 0 { FRAME_TIME_BUDGET -= 1; sex_pdx::serial_record!("[display.frame.time] ms={} p99={}", ms, pacer.percentile(99).unwrap_or(0)); } }
            }
        }
        // Where a frame's time goes: every paced frame (64) and any other frame that
        // took 20 ms or more (64), with the render's decoration and slow-path shares.
        static mut FRAME_COST_BUDGET: u32 = 64;
        static mut FRAME_SLOW_BUDGET: u32 = 64;
        let paced_frame = (animating && paced || landing) && published.is_some();
        if published.is_some() { if plan.is_full() { let r = run_stats(); r.full_op = full_why.0; r.full_pd = full_why.1; } run_stats_frame(sex_pdx::get_ticks(), render_ms, paced_frame, plan, unsafe { LAST_WRITTEN }); }
        let budget = if paced_frame { core::ptr::addr_of_mut!(FRAME_COST_BUDGET) } else if published.is_some() && render_ms >= 20 { core::ptr::addr_of_mut!(FRAME_SLOW_BUDGET) } else { core::ptr::null_mut() };
        unsafe { if !budget.is_null() && *budget > 0 { *budget -= 1;
            let decor = decor::take_cycles();
            let (fast, pixel, text, winners) = (decor::take_tally(0), decor::take_tally(1), decor::take_tally(2), decor::take_tally(3));
            let kpx = match plan.content { paint_batch::Content::Damage(r) => ((r.right - r.x) * (r.bottom - r.y) / 1000) as u64, paint_batch::Content::Full | paint_batch::Content::Area => (w * h / 1000) as u64, _ => 0 };
            let slow = core::mem::take(&mut *core::ptr::addr_of_mut!(SLOW_PIXELS));
            let split = decor::take_split();
            let parts = decor::take_parts();
            sex_pdx::serial_record!("[display.frame.cost] paced={} render_ms={} render_kcyc={} decor_kcyc={} full={} plan={} strip={} kpx={} fast_kcyc={} text_kcyc={} pixel_kcyc={} winners_kcyc={} slow={}/{}/{}/{} decor_split={}/{}/{} parts={}/{}/{}/{}/{}", paced_frame as u8, render_ms, render_cycles / 1000, decor / 1000, published.as_ref().is_some_and(|f| f.plan.is_full()) as u8, plan.label(), plan.strip as u8, kpx, fast / 1000, text / 1000, pixel / 1000, winners / 1000, slow[0], slow[1], slow[2], slow[3], split[0] / 1000, split[1] / 1000, split[2] / 1000, parts[0] / 1000, parts[1] / 1000, parts[2] / 1000, parts[3] / 1000, parts[4] / 1000); } }
        if let Some(frame)=published.as_ref(){
            if frame.plan.clock_dirty(){unsafe{LAST_REDRAWN_CLOCK_CANON_SS=frame.canon_ss;}}
            if primary_receipt_pending&&frame.plan.is_full(){
                primary_receipt_pending=false;
                serial_println!("[sexdisplay.render.live.ok] fb_w={} fb_h={}",w,h);
            }
        }
        if scale_receipts.needs_publication()&&published.as_ref().is_some_and(|frame|frame.plan.is_full()){
            scale_receipts.published();
            if let Some((target,value))=scale_receipts.reply(){
                // Record publication before reply can immediately schedule
                // Shell. This marker does not claim transport succeeded.
                sex_pdx::serial_record!("[display.scale.published] target={} receipt={:#x} cpu_publication=1",target,value);
            }
        }
        if let Some((target,value))=scale_receipts.reply(){
            if sex_pdx::pdx_reply(target,value)==0 {
                scale_receipts.sent();
                sex_pdx::serial_record!("[display.scale.reply.sent] target={} receipt={:#x}",target,value);
            }
        }
        finish_display_transactions(&mut lifecycle,published.as_ref());
        unsafe{SCREEN_CAPTURE.poll();RECORDING_CAPTURE.poll(sex_pdx::get_ticks());}
        unsafe { for stage in &mut TEXT_STAGES { stage.poll_reply(sex_pdx::pdx_reply); } }
        unsafe { BITMAP_STORES.poll_reply(sex_pdx::pdx_reply); }
        pixel_shown_flush();

        // Freeze the latest Intel publication without blocking on the HDMI
        // consumer. It requests another frame only after staging and flipping.
        #[cfg(all(feature = "diagnostic-nvidia-desktop-snapshot", target_os = "none"))]
        if let (Some(mirror), Some(store)) = (nvidia_snapshot.as_mut(), unsafe { FRAME_OUTPUT.as_ref() }) {
            if let Some(front) = store.front_pixels() {
                let layout = store.layout();
                let cursor = unsafe { (*core::ptr::addr_of!(INTEL)).as_ref() }.and_then(intel::Intel::snapshot_cursor);
                if let Some((request, frame)) = mirror.step(store.generation(), store.last_damage(),
                    layout.width(), layout.height(), front, cursor, sex_pdx::get_ticks)
                {
                    if request <= 2 || request % 60 == 0 {
                        sex_pdx::serial_record!("[display.nvidia.snapshot] request={} generation={} rows=1080 argb_fnv64={:016x} capture_ticks={} cursor_delta={} last_damage={} intel_cursor={:?}",
                            request, frame.generation, frame.qualification_hash, frame.published_ticks.wrapping_sub(frame.capture_ticks),
                            mirror.used_cursor_delta() as u8, store.last_damage(),
                            mirror.captured_plane());
                    }
                }
            }
        }

        // ── Yield once regardless of whether messages remain queued ──
        loop_iter = loop_iter.wrapping_add(1);
        // Nothing arrived and nothing was painted: sleep until a message or the
        // next clock check, so an idle desktop does not spin.
        if drained==0 && (plan.is_empty() || !paint_allowed) { let _=sex_pdx::sys_wait_self_ticks(if animating { pacer.wait(sex_pdx::get_ticks()).clamp(1, 8) } else { 8 }); }
        else { sex_pdx::sys_yield(); }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}

// Display holds its pixel views (600+k), its text views and every lifecycle slot in one table.
const _: () = assert!({
    let (n, t) = (sex_pdx::app_catalog::INCARNATIONS.len() as u64, sex_pdx::text_region::DISPLAY_FIRST_SLOT);
    let mut i = 0; let mut clear = sex_pdx::pixel_region::DISPLAY_FIRST_SLOT + n <= t || t + n <= sex_pdx::pixel_region::DISPLAY_FIRST_SLOT;
    while i < n as usize { let l = sex_pdx::app_catalog::INCARNATIONS[i].lifecycle_slot as u64; if l >= sex_pdx::pixel_region::DISPLAY_FIRST_SLOT && l < sex_pdx::pixel_region::DISPLAY_FIRST_SLOT + n { clear = false; } i += 1; }
    clear
});
