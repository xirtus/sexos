// SPDX-License-Identifier: GPL-3.0-only
//! Deterministic Silk Shell boot orchestration sequence.

#[allow(unused_imports)]
use crate::*;

pub(crate) fn run_boot_sequence() -> (sex_pdx::shell_ready::ReadyPublisher, Option<sex_pdx::uiir::Producer>) {
    let geometry=sex_pdx::display_boot::geometry().expect("BOOT_SHELL_DISPLAY_GEOMETRY");
    DESKTOP_WIDTH.store(geometry.width,core::sync::atomic::Ordering::Release);DESKTOP_HEIGHT.store(geometry.height,core::sync::atomic::Ordering::Release);
    let physical=sex_pdx::display_boot::physical().expect("BOOT_SHELL_DISPLAY_SCALE");
    sex_pdx::desktop_style::set_ui_scale(sex_pdx::desktop_style::chrome::fit_scale(desktop_width()as u32,physical.scale,silkbar_model::MIN_CHROME_WIDTH));
    unsafe{DISPLAY_SCALE=sex_pdx::desktop_style::chrome::ScaleClient::for_incarnation(sex_pdx::crash_log::restarts());}

    serial_println!("[silkshell.init.start]");
    // Wait before any helper or OP_REGISTER_WM can send ordinary display work.
    unsafe { (*core::ptr::addr_of_mut!(STARTUP_INBOX)).wait_for_display() }
        .expect("shell display-ready inbox full");
    serial_println!("[display.ready.accepted] client=silk-shell caller=1 version=1");
    sex_rt::heap_init();
    restricted_pool::initialize();
    sex_pdx::serial_record!("[input.payload.mode] component=shell mode={}",sex_pdx::input_diagnostics::mode());
    // Started again after a crash: notices to apps carry sequence numbers the apps
    // check, so number them after every earlier run's.
    let restarts = sex_pdx::crash_log::restarts() as u64;
    if restarts > 0 {
        unsafe {
            for view in SPINDLE_VIEWS.iter_mut() { view.continue_after(restarts << 40); }
            for view in DOCUMENT_VIEWS.iter_mut() { view.continue_after(restarts << 40); }
            // Quil keeps the last toolbar action number it accepted, too.
            DOCUMENT_POINTER_SEQUENCE = DOCUMENT_POINTER_SEQUENCE.max(restarts << 40);
        }
    }
    serial_println!("[silk-shell] Authority Starting...");

    unsafe {
        WINDOWS = Vec::with_capacity(16);
        
        // Create background window (id=1)
        WINDOWS.push(WindowState {
            desc: WindowDescriptor {
                window_id: 1,
                buffer_handle: 0, // Placeholder
                x: 0, y: 0, width: 1280, height: 720,
                z_index: 0, focus_state: 0,
            }
        });
        // Keep window-id 2 present from boot so all existing WINDOWS[1]-based
        // surface-100 policy paths remain valid under pointer/keyboard input.
        WINDOWS.push(WindowState {
            desc: WindowDescriptor {
                window_id: 2,
                buffer_handle: 0,
                x: 100, y: 100, width: 800, height: 500,
                z_index: 1, focus_state: 1,
            }
        });
        FOCUS_ID = 2;

        // Initialize frame chrome model: one frame, two tabs wrapping surfaces 100 and 101.
        // normal_* initialized to boot geometry of surface 100 for zoom restore.
        let boot_x: i32 = 100;
        let boot_y: i32 = 100;
        let boot_w: u32 = 800;
        let boot_h: u32 = 500;
        FRAMES[0] = Some(ShellFrame {
            frame_id: 1,
            active_tab: 0,
            tab_count: 2,
            tabs: [
                Some(ShellTab { surface_id: SURFACE_ID_APP, title_id: 0, flags: 0 }),
                Some(ShellTab { surface_id: SURFACE_ID_STATIC, title_id: 0, flags: 0 }),
                None, None, None, None, None, None,
            ],
            scene_id: 0,
            flags: FRAME_FLAG_TOP_BAR, // top bar ON by default
            normal_x: boot_x,
            normal_y: boot_y,
            normal_w: boot_w,
            normal_h: boot_h,
        });
        serial_println!("[shell.frame.model.init] frames=1 tabs=1");
        serial_println!("[frame.core.attach] frame=1 scene=0 tabs=2");
        serial_println!("[tab.core.attach] frame=1 tab=0 surface={}", SURFACE_ID_APP);
        serial_println!("[tab.core.attach] frame=1 tab=1 surface={}", SURFACE_ID_STATIC);

        // Ensure boot-visible Quil/Linen surfaces have frame ownership mappings.
        // Without this, focused surface 201 can exist without frame_for_surface() resolving.
        if let Some(fid) = ensure_quil_frame() {
            serial_println!("[shell.frame.surface.map] frame={} sid={} kind=boot_attach active=1", fid, SURFACE_ID_QUIL);
        }
        if let Some(fid) = ensure_linen_frame() {
            serial_println!("[shell.frame.surface.map] frame={} sid={} kind=boot_attach active=1", fid, SURFACE_ID_LINEN);
        }

        // A3: Initialize lifecycle metadata for all known surfaces.
        lifecycle_init_all();
        shell_catalog_init();
        // AP9: Emit surface input lifetime proof begin after lifecycle init.
        surface_input_lifetime_begin_once();
        serial_println!("[silk-shell.spindle.route.ready] slot={} surface={}", SLOT_SPINDLE, SURFACE_ID_SPINDLE);

        // B1: Initialize scene metadata array from FRAMES state.
        scene_init_all();

        // J1: Initialize Linen object table with seed objects.
        linen_object_table_init();

        // J3: Initialize Quil buffer table with seed buffers.
        quil_buffer_table_init();

        // K2C: Synchronize Linen linked_surface_id for seed pre-links.
        linen_quil_seed_coherence_init();

        // C2: Initialize Collar auto-grants for seed objects.
        collar_init_grants();

        // Initial snapshot after frames are set up.
        snap_capture_layout();

        // Validate app surface registry at boot.
        app_surface_registry_validate();

        sys_set_state(SVC_STATE_LISTENING);
    }
    serial_println!("[silk-shell] AUTHORITATIVE WM LISTENING (PDX SLOT 6)");

    // Register as window manager with sexdisplay (first-caller-wins; kernel-verified identity).
    sex_pdx::display_ready::send_startup_display(OP_REGISTER_WM, sex_pdx::crash_log::restarts(), 0, 0)
        .expect("shell startup display registration failed");

    // Stage 2B: advertise workspace 0 active to SilkBar
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, 0, 0, 0);
    // Stage 2C: focus advertisement (shell) with initial selected-window options mask.
    let boot_options_mask = unsafe { selected_window_options_mask() };
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_FOCUS_STATE, 1, boot_options_mask as u64, 0);
    serial_println!("[silk-shell] Boot workspace advertisement sent to SilkBar");

    // Frame Lights model: prove constants and mapping exist.
    unsafe {
        static mut FRAME_LIGHT_MODEL_BUDGET: u32 = 1;
        if FRAME_LIGHT_MODEL_BUDGET > 0 {
            FRAME_LIGHT_MODEL_BUDGET -= 1;
            serial_println!("[shell.frame.light.model] close={} minimize={} zoom={} mask={:#x}",
                FRAME_LIGHT_CLOSE, FRAME_LIGHT_MINIMIZE, FRAME_LIGHT_ZOOM,
                frame_light_to_option_mask(FRAME_LIGHT_ZOOM));
        }
    }

    // Frame Tab Strip model: prove constants and helpers exist.
    unsafe {
        static mut FRAME_TAB_MODEL_BUDGET: u32 = 1;
        if FRAME_TAB_MODEL_BUDGET > 0 {
            FRAME_TAB_MODEL_BUDGET -= 1;
            let tab_count = {
                let mut c = 0u32;
                for f in FRAMES.iter() {
                    if let Some(frame) = f {
                        c = frame.tab_count as u32;
                        break;
                    }
                }
                c
            };
            let has_tab = frame_tab_at(1, 140, 101).is_some(); // sx=100 + exclusion=20, tab 0 at x=140
            serial_println!("[shell.frame.tab.model] tabs={} has_tab={} strip_px={}",
                tab_count, has_tab, FRAME_TAB_STRIP_PX);
        }
    }

    // Frame Top Bar model: prove flag, constants, and helper exist.
    unsafe {
        static mut FRAME_TOPBAR_MODEL_BUDGET: u32 = 1;
        if FRAME_TOPBAR_MODEL_BUDGET > 0 {
            FRAME_TOPBAR_MODEL_BUDGET -= 1;
            let enabled = frame_has_top_bar(1) as u32;
            serial_println!("[shell.frame.topbar.model] frame=1 enabled={} height={}",
                enabled, frame_height());
        }
    }

    // Stage: cursor surface — created first so it occupies SURFACES slot 0,
    // winning composite Pass 1 over all other non-focused surfaces.
    serial_println!("[shell.cursor_surface.create.start] id={:#x}", SURFACE_ID_CURSOR);
    let cursor_arg1 = ((desktop_height() / 2) as u64) << 32 | (desktop_width() / 2) as u64;
    let cursor_arg2 = (18u64 << 32) | 12u64;
    let cursor_send = sex_pdx::display_ready::send_startup_display(0xEC, SURFACE_ID_CURSOR, cursor_arg1, cursor_arg2);
    match cursor_send {
        Ok(_) => {
            CAP_READY_DISPLAY.store(true, Ordering::Relaxed);
            if !EDGE_SEND_EMITTED_DISPLAY.swap(true, Ordering::Relaxed) {
                serial_println!("[bootgraph.edge.send from=silk-shell to=sexdisplay slot=5 op=SURFACE_UPDATE first=1]");
            }
            serial_println!("[shell.cursor_surface.create.ok]");
        }
        Err(e) => panic!("shell startup cursor enqueue failed: {:#x}", e),
    }

    // Legacy demo surfaces (100..103) are intentionally not created at boot in
    // the two-surface startup path to avoid transient fullscreen overlays.
    serial_println!("[silk-shell.boot.legacy_surfaces.skip] ids=100,101,102,103");

    // ── UI Readiness: deterministic boot content layout (below SilkBar) ──
    let content_x: i32 = 0;
    let content_y: i32 = desktop_bar_height().max(0);
    let content_w: u32 = (desktop_width().max(0)) as u32;
    let content_h: u32 = (desktop_height() - content_y).max(0) as u32;
    if content_w == 0 || content_h == 0 {
        serial_println!(
            "[silk-shell.boot.layout.reject] reason=invalid_content_rect x={} y={} w={} h={}",
            content_x,
            content_y,
            content_w,
            content_h
        );
    } else {
        serial_println!(
            "[silk-shell.boot.layout.content] x={} y={} w={} h={}",
            content_x,
            content_y,
            content_w,
            content_h
        );
    }

    // Dynamic non-overlapping tiled demo layout for boot:
    // Quil = left/main tile, Linen = right/secondary tile.
    let gutter: u32 = 16;
    let min_w = chrome_metrics().px(P.min_width) as u32;
    let min_h = chrome_metrics().px(P.min_height) as u32;
    let tile_h: u32 = content_h.max(min_h);
    let main_w_target = content_w.saturating_mul(72) / 100;
    let side_w_target = content_w.saturating_sub(main_w_target).saturating_sub(gutter);
    let side_w: u32 = side_w_target.max(min_w).min(content_w.saturating_sub(min_w).saturating_sub(gutter));
    let main_w: u32 = content_w.saturating_sub(side_w).saturating_sub(gutter).max(min_w);
    let boot_quil_x = content_x;
    let boot_quil_y = content_y;
    let boot_quil_w = main_w;
    let boot_quil_h = tile_h;
    let boot_linen_x = content_x + boot_quil_w as i32 + gutter as i32;
    let boot_linen_y = content_y;
    let linen_w: u32 = side_w;
    let linen_h: u32 = tile_h;

    unsafe {
        SURFACE_201_X = boot_quil_x;
        SURFACE_201_Y = boot_quil_y;
        SURFACE_201_W = boot_quil_w;
        SURFACE_201_H = boot_quil_h;
        SURFACE_200_X = boot_linen_x;
        SURFACE_200_Y = boot_linen_y;
        SURFACE_200_W = linen_w;
        SURFACE_200_H = linen_h;
    }

    pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_QUIL,
        (boot_quil_y as u64) << 32 | boot_quil_x as u64,
        (boot_quil_h as u64) << 32 | boot_quil_w as u64);
    serial_println!("[silk-shell] Boot 0xEC surface 201 (Quil) created");
    serial_println!("[silk-shell.boot.surface.create] sid={} owner=quil", SURFACE_ID_QUIL);
    // Send startup chrome metadata immediately, including close_allowed bit.
    {
        let close_allowed = unsafe { is_closeable_surface(SURFACE_ID_QUIL) };
        let chrome_flags: u64 = 1u64 | (1u64 << 1) | ((close_allowed as u64) << 5);
        let arg2 = 0u64 | (chrome_flags << 8);
        pdx_call(SLOT_DISPLAY, OP_SURFACE_TAB_INFO, SURFACE_ID_QUIL, 1, arg2);
        serial_println!(
            "[shell.frame.light.startup.seed] frame={} sid={} close_allowed={} sent=1",
            QUIL_FRAME_ID, SURFACE_ID_QUIL, close_allowed as u8
        );
    }
    serial_println!("[shell.surface.chrome.info.send] surface={} owner=quil top_bar=1 chrome_visible=1", SURFACE_ID_QUIL);

    pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_LINEN,
        (boot_linen_y as u64) << 32 | boot_linen_x as u64,
        (linen_h as u64) << 32 | linen_w as u64);
    serial_println!("[silk-shell] Boot 0xEC surface 200 (Linen) created");
    serial_println!("[silk-shell.boot.surface.create] sid={} owner=linen", SURFACE_ID_LINEN);
    // Send startup chrome metadata immediately, including close_allowed bit.
    {
        let close_allowed = unsafe { is_closeable_surface(SURFACE_ID_LINEN) };
        let chrome_flags: u64 = 1u64 | (1u64 << 1) | ((close_allowed as u64) << 5);
        let arg2 = 0u64 | (chrome_flags << 8);
        pdx_call(SLOT_DISPLAY, OP_SURFACE_TAB_INFO, SURFACE_ID_LINEN, 1, arg2);
        serial_println!(
            "[shell.frame.light.startup.seed] frame={} sid={} close_allowed={} sent=1",
            LINEN_FRAME_ID, SURFACE_ID_LINEN, close_allowed as u8
        );
    }
    serial_println!("[shell.surface.chrome.info.send] surface={} owner=linen top_bar=1 chrome_visible=1", SURFACE_ID_LINEN);
    // Deferred: linen_paint_surface() moved to after main loop starts
    // to prevent linen_sync_reply() from dropping OP_HID_EVENT messages.
    serial_println!("[silk-shell.linen.paint.defer] reason=avoid_input_drop");
    serial_println!("[silk-shell.ui.ready] surfaces=2");
    serial_println!("[boot.firstpaint.shell_ready] ok=1");
    serial_println!("[silk-shell.boot.layout.tiled] mode=2pane main_sid={} side_sid={} gutter={}",
        SURFACE_ID_QUIL, SURFACE_ID_LINEN, gutter);

    // Deterministic boot-readiness proof for Linen/Quil visibility ordering.
    unsafe {
        static mut UI_BOOT_PROOF_BUDGET: u32 = 1;
        if UI_BOOT_PROOF_BUDGET > 0 {
            UI_BOOT_PROOF_BUDGET -= 1;

            // bounds checks
            if boot_quil_w > 0 && boot_quil_h > 0 {
                serial_println!("[silk-shell.boot.surface.bounds] sid={} x={} y={} w={} h={}",
                    SURFACE_ID_QUIL, boot_quil_x, boot_quil_y, boot_quil_w, boot_quil_h);
            } else {
                serial_println!("[silk-shell.boot.reject] sid={} reason=zero_bounds", SURFACE_ID_QUIL);
            }
            if linen_w > 0 && linen_h > 0 {
                serial_println!("[silk-shell.boot.surface.bounds] sid={} x={} y={} w={} h={}",
                    SURFACE_ID_LINEN, boot_linen_x, boot_linen_y, linen_w, linen_h);
            } else {
                serial_println!("[silk-shell.boot.reject] sid={} reason=zero_bounds", SURFACE_ID_LINEN);
            }

            // composition truth: sexdisplay composites non-focused first, then focused on top.
            serial_println!("[silk-shell.compose.order] focused_top=1 focus={}", SURFACE_ID_QUIL);

            // visibility/liveness checks
            let q_visible = surface_is_alive(SURFACE_ID_QUIL) && !is_tombstoned(SURFACE_ID_QUIL);
            let l_visible = surface_is_alive(SURFACE_ID_LINEN) && !is_tombstoned(SURFACE_ID_LINEN);
            serial_println!("[silk-shell.boot.surface.visible] sid={} visible={}", SURFACE_ID_QUIL, if q_visible { 1 } else { 0 });
            serial_println!("[silk-shell.boot.surface.visible] sid={} visible={}", SURFACE_ID_LINEN, if l_visible { 1 } else { 0 });

            // Visible boot stack truth: focused Quil is top, Linen remains visible (non-overlap).
            if q_visible && l_visible {
                serial_println!("[silk-shell.boot.zorder] visible_count=2 first={} second={}", SURFACE_ID_QUIL, SURFACE_ID_LINEN);
            } else {
                serial_println!("[silk-shell.boot.zorder.reject] reason=boot_pair_not_visible q={} l={}",
                    if q_visible { 1 } else { 0 }, if l_visible { 1 } else { 0 });
            }
        }
    }

    // Initialize focus on surface 201 (syncs sexdisplay z-order + color)
    pdx_call(SLOT_DISPLAY, 0xED, SURFACE_ID_QUIL, 0, 0);
    serial_println!("[silk-shell] Boot focus set to surface 201 (Quil)");
    if surface_is_alive(SURFACE_ID_QUIL) && !unsafe { is_tombstoned(SURFACE_ID_QUIL) } {
        serial_println!("[silk-shell.boot.focus] sid={} valid=1", SURFACE_ID_QUIL);
    } else {
        serial_println!("[silk-shell.boot.reject] sid={} reason=focus_invalid", SURFACE_ID_QUIL);
    }
    // A3: Sync initial FocusRef from boot focus.
    unsafe { sync_focus_ref(); }
    serial_println!("[silk-shell.boot.ui.ready] surfaces=2 focus={}", SURFACE_ID_QUIL);


    // Send initial tab metadata for frame 1 (surface 100: 1 tab, active tab 0)
    unsafe { send_frame_tab_info(1); }
    serial_println!("[silk-shell] Boot tab info sent to sexdisplay");

    // Push default scene render tokens to sexdisplay (establishes DISPLAY_TOKENS baseline)
    unsafe { send_scene_render_tokens(); }
    serial_println!("[silk-shell] Boot scene render tokens sent to sexdisplay");

    // Fire GET to sexstore for persisted scene appearance settings.
    // Reply arrives asynchronously in main loop via type_id == 0x1.
    unsafe { boot_load_scene_settings(); }
    serial_println!("[silk-shell.ready]");
    serial_println!("[silkshell.ready]");
    let mut shell_ready_publisher = sex_pdx::shell_ready::ReadyPublisher::new();
    // First UiIR stream: committed focus transitions, one epoch per turn.
    let mut uiir = match sex_pdx::uiir_producer(sex_pdx::uiir::DISPLAY_PD) {
        Ok(p) => {sex_pdx::serial_record!("[uiir.shell.attached] peer={} ok=1",sex_pdx::uiir::DISPLAY_PD);Some(p)},
        Err(e) => {sex_pdx::serial_record!("[uiir.shell.attached] peer={} ok=0 error={:#x}",sex_pdx::uiir::DISPLAY_PD,e);None},
    };
    // Started again after a crash: the apps that were running still are. Give each
    // its window back, as if it had just registered, and let it draw again.
    if sex_pdx::crash_log::restarts() > 0 { unsafe { adopt_running_apps(); } }
    // Windows, workspaces and layouts as the last run left them.
    unsafe { session::keep_and_restore(sex_pdx::crash_log::restarts() > 0); }
    (shell_ready_publisher, uiir)
}
