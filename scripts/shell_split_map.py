# SPDX-License-Identifier: GPL-3.0-only
"""Where each part of the old servers/silk-shell/src/main.rs lives now.

MODULES   module name -> its one-line description (also the file order in shell/mod.rs)
REGIONS   a function that starts an area; functions below it follow until the next one
RULES     name patterns that win over the area (the boot-time proofs)
PINNED    single names with a fixed home
"""
ROOT = 'main'
MODULES = {
    'types': 'Types more than one Shell area uses.',
    'consts': 'Constants more than one Shell area uses.',
    'state': 'State more than one Shell area reads or writes.',
    'app_io': 'Clipboard, key and resize delivery to apps and programs.',
    'app_lifecycle': 'App catalog, close, retire and memory-pressure handling.',
    'app_surfaces': 'App surface requests: admit an app window into the desktop.',
    'display_client': 'Display delivery: desktop state, text, document views and scale.',
    'surfaces': 'Surface lifecycle, bounds, tombstones and scene visibility.',
    'scenes': 'Workspaces (scenes): switch, flags and labels.',
    'atlas': 'Atlas, the scene overview: snapshot, navigation, drag and render.',
    'overview': 'Window switcher and overview grid.',
    'tiling': 'Desktop metrics, window geometry and tiling of the active scene.',
    'wm_glue': 'Window-manager actions and desktop shortcuts.',
    'frames': 'Frames: minimise, zoom, park, close and frame lights.',
    'frame_tabs': 'Frame tabs, top bar and hover.',
    'focus': 'Focus changes and interaction state transitions.',
    'drag_resize': 'Window drag, snap and resize.',
    'hit_test': 'Hit testing of surfaces and frame chrome.',
    'click': 'Pointer clicks: desktop, panels and SilkBar.',
    'pointer': 'Cursor, relative and absolute pointer input, program pointer and drag-and-drop.',
    'input': 'Keyboard and HID event handling.',
    'tray': 'Tray, volume, brightness, media keys and the sound panel.',
    'capture': 'Screen sharing and screenshots.',
    'notifications': 'Notifications and Shell notices.',
    'bell': 'Bell event ring and the Bell panel.',
    'palette': 'Command palette: list, search, selection and execution.',
    'launcher_glue': 'Launcher status and focus for apps the palette starts.',
    'programs': 'Program rows: launch, bind, end and rebirth.',
    'power': 'Power menu, laptop state, sleep and lid.',
    'builtin_windows': 'Frames of the built-in apps: open, focus and toggle.',
    'linen_panel': 'Linen object table and list.',
    'quil_panel': 'Quil buffer table and list.',
    'collar': 'Collar grants, checks and audit.',
    'mesh': 'Mesh fact ring and graph.',
    'yarn': 'Yarn session, Spindle command line and Spiderweb search.',
    'appearance': 'Scene appearance: presets, tints, look and stored settings.',
    'a11y_tree': 'Accessibility nodes and keyboard actions.',
    'layout_snapshot': 'Layout snapshot: capture, validate and restore.',
    'proofs_desktop': 'Boot-time proofs: windows, frames, keyboard and input.',
    'proofs_atlas': 'Boot-time proofs: Atlas and scenes.',
    'proofs_palette': 'Boot-time proofs: palette, launcher, registry and SilkBar.',
    'proofs_panels': 'Boot-time proofs: Bell, Linen, Quil, Collar and Mesh.',
    'proofs_browser': 'Boot-time proofs: browser and network stubs.',
}
FIRST_REGION = 'app_io'
REGIONS = [
    ('clipboard_live', 'app_io'),
    ('shell_catalog_init', 'app_lifecycle'),
    ('is_spindle_text_key', 'input'),
    ('input_negative_begin_once', 'proofs_desktop'),
    ('send_silkbar_phase2_update', 'proofs_palette'),
    ('bell_send_app_event', 'bell'),
    ('shell_draw_text', 'display_client'),
    ('sink_scancode_to_char', 'proofs_desktop'),
    ('linen_object_table_init', 'linen_panel'),
    ('spindle_history_status_receive', 'launcher_glue'),
    ('document_view_poll', 'display_client'),
    ('quil_buffer_table_init', 'quil_panel'),
    ('collar_check_operation', 'collar'),
    ('mesh_record_fact', 'mesh'),
    ('bell_record_event', 'bell'),
    ('native_lifecycle_surface_count', 'surfaces'),
    ('get_preset_name', 'appearance'),
    ('shell_view_mode', 'atlas'),
    ('desktop_width', 'tiling'),
    ('scancode_to_action', 'input'),
    ('layout_left', 'tiling'),
    ('access_copy_label', 'a11y_tree'),
    ('input_trace_shell_summary', 'pointer'),
    ('wm_restore_scene_focus', 'wm_glue'),
    ('switcher_publish', 'overview'),
    ('share_send', 'capture'),
    ('switcher_step', 'overview'),
    ('clipboard_history_step', 'app_io'),
    ('volume_key', 'tray'),
    ('handle_hid_event', 'input'),
    ('clamp_surface_size', 'surfaces'),
    ('atlas_default_label', 'scenes'),
    ('atlas_capture_snapshot', 'atlas'),
    ('motion_hint', 'scenes'),
    ('next_frame_in_scene', 'frames'),
    ('handle_app_surface_req', 'app_surfaces'),
    ('ensure_linen_frame', 'builtin_windows'),
    ('command_words', 'palette'),
    ('ensure_spindle_frame', 'builtin_windows'),
    ('yarn_append_output', 'yarn'),
    ('ensure_bell_frame', 'builtin_windows'),
    ('bell_row_color', 'bell'),
    ('notify_sender_name', 'notifications'),
    ('desktop_look_step', 'appearance'),
    ('shell_notice', 'notifications'),
    ('shell_memory_poll', 'app_lifecycle'),
    ('notification_receive', 'notifications'),
    ('bell_render_lane_text', 'bell'),
    ('ensure_command_palette_frame', 'palette'),
    ('native_launcher_status', 'launcher_glue'),
    ('recorder_idle_poll', 'programs'),
    ('quil_activation_info', 'launcher_glue'),
    ('power_launcher_status', 'power'),
    ('palette_execute_from_key', 'palette'),
    ('atlas_same_scene_drop_noop', 'atlas'),
    ('reparent_frame_to_scene', 'atlas'),
    ('atlas_pointer_drag_begin_at', 'atlas'),
    ('palette_batch_emit_app_focus', 'proofs_palette'),
    ('frame_for_surface', 'frames'),
    ('abs_screen_to_raw', 'proofs_desktop'),
    ('frame_tab_count', 'frame_tabs'),
    ('try_set_focus', 'focus'),
    ('move_surface_by', 'drag_resize'),
    ('hit_test_surface_chrome', 'hit_test'),
    ('click_hit_test_and_focus', 'click'),
    ('snap_compute_checksum', 'layout_snapshot'),
]
RULES = [
    (r'maybe_run_atlas_.*', 'proofs_atlas'),
    (r'maybe_run_(scene_keyboard_switch|scene_lifecycle_markers)_proof', 'proofs_atlas'),
    (r'maybe_run_(browser|webstub|sexnet|http|qemu_e1000|pci_net|e1000)_.*', 'proofs_browser'),
    (r'maybe_run_(command_palette|palette|app_launcher|app_registry|silkbar)_.*', 'proofs_palette'),
    (r'maybe_run_(bell|linen|quil|collar|mesh|app_lifecycle|project_scene)_.*', 'proofs_panels'),
    (r'maybe_run_.*', 'proofs_desktop'),
]
PINNED = {
    '_start': ROOT, 'panic': ROOT, 'startup_messages_pending': ROOT, 'pop_startup_message': ROOT,
}
MOD_DOC = '''//! The Shell's own code, by area.
//!
//! Everything here was one file (main.rs) until 2026-11-30. `main.rs` keeps the
//! entry point and the event loop; each area has a module below. A module sees
//! the whole Shell through `use crate::*;`, and what it offers the others is
//! `pub(crate)`. New code goes in the module of its area and stays private
//! unless another file calls it. State, constants and types that only one
//! module uses live in that module; `state.rs`, `consts.rs` and `types.rs` hold
//! what several share.
'''
ROOT_HOOK = '''// The Shell's own code, by area (was this file; see shell/mod.rs).
mod shell;
use shell::*;
'''
