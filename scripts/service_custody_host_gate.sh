#!/usr/bin/env bash
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexos-service-custody.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
cd "$ROOT_DIR"
python3 - "$TEST_DIR" <<'PY'
from pathlib import Path
import sys
s=Path('servers/sexfiles/src/backends/mod.rs').read_text()
Path(sys.argv[1],'backend_trait.rs').write_text(s[:s.index('pub mod ramfs;')])
lib=Path('crates/sex-pdx/src/lib.rs').read_text()
line=next(line for line in lib.splitlines() if line.startswith('pub const DISKFS_V2_MAX_READ:'))
Path(sys.argv[1],'diskfs_constant.rs').write_text(line+'\n')
PY
rustc --edition=2021 --test tests/service_custody.rs -o "$TEST_DIR/custody"
"$TEST_DIR/custody"
APP_RESOURCE_TEST_DIR="$TEST_DIR" rustc --edition=2021 --test tests/ramfs_retirement.rs -o "$TEST_DIR/ramfs"
"$TEST_DIR/ramfs"
python3 - "$TEST_DIR/history.rs" <<'PY'
from pathlib import Path
import sys
s=Path('apps/spindle/src/main.rs').read_text()
Path(sys.argv[1]).write_text(s[s.index('const MAX_HISTORY:'):s.index('fn history_nav(')])
assert 'msg.type_id==1 && msg.caller_pd==11' in s
assert 'spindle_storage_sync' not in s and 'spindle_storage_settle' not in s
assert 'STORAGE_PROBE.step(' in s and 'STORAGE_PROBE.close()' in s
assert 'HISTORY_IO.step_at(hist,sex_pdx::get_ticks(),' in s and 'HISTORY_IO.receive(msg.arg0,hist)' in s
assert 'if !control{unsafe{HISTORY_IO.mark_dirty();}}' in s
assert 'b"save"|b"load"|b"history-status"|b"history-cancel"|b"history-retry"' in s
tr=Path('servers/sexfiles/src/trampoline.rs').read_text()
assert tr.index('history.retire(notice.target_pd)')<tr.index('vfs::retire_app_subject(notice.target_pd)')
assert 'history.poll(pdx_reply)' in tr and 'crate::spindle_history::live(caller)' in tr
PY
APP_RESOURCE_TEST_DIR="$TEST_DIR" rustc --edition=2021 --test tests/spindle_history.rs -o "$TEST_DIR/history"
"$TEST_DIR/history"
rustc --edition=2021 --test tests/history_journal.rs -o "$TEST_DIR/journal"
"$TEST_DIR/journal"
rustc --edition=2021 --test tests/history_recovery.rs -o "$TEST_DIR/recovery"
"$TEST_DIR/recovery"
rustc --edition=2021 --test tests/spindle_viewport.rs -o "$TEST_DIR/viewport"
"$TEST_DIR/viewport"
python3 - "$TEST_DIR/editor.rs" <<'PYEDITOR'
from pathlib import Path
import re,sys
s=Path('apps/spindle/src/main.rs').read_text()
parts=[s[s.index('#[derive(Clone, Copy, PartialEq)]\nenum ViMode'):s.index('// ── Prompt redraw')]]
for name in ['handle_key','handle_key_insert','handle_key_normal','scancode_to_ascii','shifted']:
    parts.append(re.findall(r'^fn '+name+r'\b.*?^}',s,re.M|re.S)[0])
Path(sys.argv[1]).write_text('\n'.join(parts))
PYEDITOR
SPINDLE_EDITOR_SOURCE="$TEST_DIR/editor.rs" rustc --edition=2021 --test tests/spindle_editor.rs -o "$TEST_DIR/editor"
"$TEST_DIR/editor"
python3 - "$TEST_DIR/scroll.rs" <<'PYSCROLL'
from pathlib import Path
import re,sys
s=Path('apps/spindle/src/main.rs').read_text()
parts=[re.findall(r'^const '+name+r':[^\n]+;',s,re.M)[0]for name in ['MAX_SCROLLBACK','MAX_LINE_BYTES']]
parts.append(s[s.index('struct Scrollback {'):s.index('// ── BSS storage')])
Path(sys.argv[1]).write_text('\n'.join(parts))
PYSCROLL
SPINDLE_SCROLL_SOURCE="$TEST_DIR/scroll.rs" rustc --edition=2021 --test tests/spindle_scrollback.rs -o "$TEST_DIR/scroll"
"$TEST_DIR/scroll"
rustc --edition=2021 --test tests/spindle_status.rs -o "$TEST_DIR/status"
"$TEST_DIR/status"
python3 scripts/check_shell_spindle_status.py
python3 - "$TEST_DIR/probe_parse.rs" <<'PYPARSE'
import re,sys
from pathlib import Path
s=Path('apps/spindle/src/main.rs').read_text()
f=re.findall(r'^fn parse_probe_job\b.*?^}',s,re.M|re.S);assert len(f)==1
Path(sys.argv[1]).write_text(f[0])
PYPARSE
SPINDLE_PROBE_PARSE_SOURCE="$TEST_DIR/probe_parse.rs" rustc --edition=2021 --test tests/spindle_probe.rs -o "$TEST_DIR/probes"
"$TEST_DIR/probes"
python3 - "$TEST_DIR/document_caller.rs" <<'PYCALLER'
from pathlib import Path
import re,sys
s=Path('servers/sexfiles/src/trampoline.rs').read_text()
f=re.findall(r'^fn document_caller_live\b.*?^}',s,re.M|re.S);assert len(f)==1
assert 'let live=document_caller_live(caller);' in s
Path(sys.argv[1]).write_text(f[0])
PYCALLER
DOCUMENT_CALLER_SOURCE="$TEST_DIR/document_caller.rs" rustc --edition=2021 --test tests/document_caller.rs -o "$TEST_DIR/document-caller"
"$TEST_DIR/document-caller"
python3 - "$TEST_DIR/browser-storage-dispatch.rs" <<'PYBROWSERSTORAGE'
from pathlib import Path
import sys
s=Path('servers/sexfiles/src/vfs.rs').read_text()
a=s.index('pub fn legacy_dispatch(')
b=s.index('\npub fn handle_vfs_message(',a)
Path(sys.argv[1]).write_text(s[a:b])
PYBROWSERSTORAGE
APP_RESOURCE_TEST_DIR="$TEST_DIR" BROWSER_STORAGE_DISPATCH_SOURCE="$TEST_DIR/browser-storage-dispatch.rs" rustc --edition=2021 --test tests/browser_storage_dispatch.rs -o "$TEST_DIR/browser-storage-dispatch"
"$TEST_DIR/browser-storage-dispatch"
rustc --edition=2021 --test tests/quil_document.rs -o "$TEST_DIR/documents"
rustc --edition=2021 --test tests/browser_import_service.rs -o "$TEST_DIR/browser-import"
"$TEST_DIR/browser-import"
"$TEST_DIR/documents"
rustc --edition=2021 --test tests/document_snapshot.rs -o "$TEST_DIR/document-snapshot"
"$TEST_DIR/document-snapshot"
rustc --edition=2021 --test tests/document_journal.rs -o "$TEST_DIR/document-journal"
"$TEST_DIR/document-journal"
python3 - "$TEST_DIR/document_load_backend.rs" <<'PYLOAD'
from pathlib import Path
import sys
s=Path('servers/sexfiles/src/vfs.rs').read_text();parts=[]
a=s.index('static DOCUMENT_WRITE_LOCK:');b=s.index('/// Reserved runs remain private',a);parts.append(s[a:b])
for name in ['document_cancel','document_cancel_load']:
 a=s.index('fn '+name+'(');i=s.index('{',a)+1;depth=1
 while depth:depth+=(s[i]=='{')-(s[i]=='}');i+=1
 parts.append(s[a:i])
a=s.index('impl crate::document::Backend for DocumentBackend');b=s.index('\n}\n\nstruct DocumentIo',a)+2;parts.append(s[a:b])
# Existing mutation routes must consult the same custody guard before effects.
for name,arg in [('handle_diskfs_write','diskfs_selected_for(caller_pd)'),('handle_diskfs_truncate','diskfs_selected_for(caller_pd)'),('handle_diskfs_delete','path_id'),('handle_diskfs_rename','path_id')]:
 a=s.index('fn '+name+'(');body=s[s.index('{',a)+1:];assert body.lstrip().startswith('if document_locked('+arg+')'),name
Path(sys.argv[1]).write_text('\n'.join(parts))
PYLOAD
DOCUMENT_LOAD_BACKEND_SOURCE="$TEST_DIR/document_load_backend.rs" rustc --edition=2021 --test tests/document_load_backend.rs -o "$TEST_DIR/document-load-backend"
"$TEST_DIR/document-load-backend" --test-threads=1
rustc --edition=2021 --test tests/display_text_transaction.rs -o "$TEST_DIR/text-transaction"
"$TEST_DIR/text-transaction"
rustc --edition=2021 --test tests/quil_view.rs -o "$TEST_DIR/quil-view"
"$TEST_DIR/quil-view"
python3 - "$TEST_DIR/workspace-refresh.rs" <<'PYWORKSPACE'
from pathlib import Path
import re,sys
import sys;sys.path.insert(0,'scripts');import shell_source
s=shell_source.flat('.')
parts=[]
for name in ['workspace_refresh_receive','workspace_refresh_poll']:
 f=re.findall(r'^unsafe fn '+name+r'\b.*?^}',s,re.M|re.S);assert len(f)==1
 parts.append(f[0])
Path(sys.argv[1]).write_text('\n'.join(parts))
assert 'unsafe { workspace_refresh_poll(); shell_lifecycle_poll();' in s
assert 'WORKSPACE_REFRESH_PENDING.iter().any(|p|*p)' in s
assert 'if workspace_refresh_receive(&msg) { continue; }' in s
q=Path('servers/quil/src/main.rs').read_text()
saved=q.index('if event.outcome == document_exchange::Outcome::Saved {');assert q.index('DOCUMENT_WORKSPACE.changed();',saved)<q.index('} else if',saved)
assert 'DOCUMENT_WORKSPACE.close();DOCUMENT_IO.close();' in q
assert 'DOCUMENT_WORKSPACE.pending()' in q and 'DOCUMENT_WORKSPACE.poll(' in q
PYWORKSPACE
WORKSPACE_REFRESH_SOURCE="$TEST_DIR/workspace-refresh.rs" rustc --edition=2021 --test tests/workspace_refresh.rs -o "$TEST_DIR/workspace-refresh"
"$TEST_DIR/workspace-refresh"
rustc --edition=2021 --test tests/boot_display.rs -o "$TEST_DIR/boot-display"
rustc --edition=2021 --test tests/display_boot_scale.rs -o "$TEST_DIR/display-boot-scale"
"$TEST_DIR/display-boot-scale"
"$TEST_DIR/boot-display"
python3 - "$TEST_DIR/absolute.rs" <<'PYABS'
import re,sys
from pathlib import Path
s=Path('servers/sexinput/src/main.rs').read_text()
f=re.findall(r'^fn normalize_pointer_report_v1\b.*?^}',s,re.M|re.S);assert len(f)==1
Path(sys.argv[1]).write_text(f[0])
PYABS
ABS_POINTER_PRODUCTION="$TEST_DIR/absolute.rs" rustc --edition=2021 --test tests/absolute_pointer.rs -o "$TEST_DIR/absolute"
"$TEST_DIR/absolute"
bash "$ROOT_DIR/scripts/usb_wheel_host_gate.sh"
bash "$ROOT_DIR/scripts/browser_wheel_host_gate.sh"
bash "$ROOT_DIR/scripts/browser_reader_visibility_host_gate.sh"
python3 - <<'PYPOLICY'
from pathlib import Path
import sys;sys.path.insert(0,'scripts');import shell_source
s=shell_source.flat('.')
p=shell_source.function('collar_check_operation','.')
assert p.index('if explicit_denial')<p.index('document_policy::allows(')
assert 'grant.state != CollarGrantState::Active' in p
f=shell_source.function('open_linen_object_in_quil','.')
assert f.index('obj.disk_path!=0&&obj.disk_path<3')<f.index('collar_check_operation(')
PYPOLICY
rustc --edition=2021 --test tests/document_policy.rs -o "$TEST_DIR/document-policy"
"$TEST_DIR/document-policy"
python3 - "$TEST_DIR/sector_write.rs" <<'PYSECTOR'
import re,sys
from pathlib import Path
s=Path('servers/sexfiles/src/backends/diskfs.rs').read_text()
f=re.findall(r'^    pub fn diskfs_(?:write|read)_object_entry\b.*?^    }',s,re.M|re.S);assert len(f)==2
Path(sys.argv[1]).write_text('impl DiskFs {\n'+'\n'.join(f)+'\n}')
PYSECTOR
DISKFS_SECTOR_WRITE_SOURCE="$TEST_DIR/sector_write.rs" rustc --edition=2021 --test tests/diskfs_sector_write.rs -o "$TEST_DIR/sector-write"
"$TEST_DIR/sector-write"
python3 - "$TEST_DIR/document_extent.rs" <<'PYEXTENT'
from pathlib import Path
import re,sys
s=Path('servers/sexfiles/src/vfs.rs').read_text();parts=[]
for name in ['document_piece_len','document_read']:
 a=s.index('fn '+name+'(');i=s.index('{',a)+1;depth=1
 while depth:depth+=(s[i]=='{')-(s[i]=='}');i+=1
 parts.append(s[a:i])
a=s.index('impl crate::document_journal::Io for DocumentIo');b=s.index('\n}',a)+2
parts.append(s[a:b]);Path(sys.argv[1]).write_text('\n'.join(parts))
PYEXTENT
DISKFS_SECTOR_WRITE_SOURCE="$TEST_DIR/sector_write.rs" DOCUMENT_EXTENT_SOURCE="$TEST_DIR/document_extent.rs" rustc --edition=2021 --test tests/document_extent_io.rs -o "$TEST_DIR/document-extent"
"$TEST_DIR/document-extent" --test-threads=1
rustc --edition=2021 --test tests/sexfiles_deferred.rs -o "$TEST_DIR/deferred"
"$TEST_DIR/deferred"
python3 - "$TEST_DIR" <<'PYSTAMP'
from pathlib import Path
import subprocess,sys
root=Path.cwd();out=Path(sys.argv[1]);source=(root/'servers/sexfiles/src/defer_queue.rs').read_text()
for name in ['servers/sexfiles/src/backends/diskfs.rs','servers/sexfiles/src/volumes.rs']:
 text=(root/name).read_text()
 assert 'defer_stash(msg.type_id, msg.caller_pd, msg.caller_task, msg.arg0, msg.arg1, msg.arg2)' in text,name
pdx=(root/'servers/sexfiles/src/pdx.rs').read_text()
assert 'DEFERRED.push_stamped(' in pdx and 'DEFERRED.pop_stamped()' in pdx
assert 'message: (type_id, caller_pd, a0, a1, a2), caller_task' in pdx
tramp=(root/'servers/sexfiles/src/trampoline.rs').read_text()
assert 'message: (m.type_id, m.caller_pd, m.arg0, m.arg1, m.arg2), caller_task: m.caller_task' in tramp
assert 'caller_task: stamped.caller_task' in tramp
anchor='        let m = stamped.message;';assert source.count(anchor)==1
mutant=out/'deferred_drop_stamp.rs';mutant.write_text(source.replace(anchor,'        let stamped = Stamped { caller_task: 0, ..stamped };\n'+anchor))
fixture=(root/'tests/sexfiles_deferred.rs').read_text().replace('../',str(root)+'/').replace(str(root)+'/servers/sexfiles/src/defer_queue.rs',str(mutant))
runner=out/'deferred_drop_stamp_test.rs';runner.write_text(fixture)
compiled=subprocess.run(['rustc','--edition=2021','--test',str(runner),'-o',str(out/'deferred-drop-stamp')],capture_output=True,text=True)
assert compiled.returncode==0,'control must compile: '+compiled.stderr
result=subprocess.run([str(out/'deferred-drop-stamp')],capture_output=True,text=True)
assert result.returncode!=0,'dropped task stamp unexpectedly passed'
print('[files.deferred] rejected=drop-caller-task')
PYSTAMP
python3 - <<'PYKEYS'
from pathlib import Path
import sys;sys.path.insert(0,'scripts');import shell_source
s=shell_source.flat('.')
for number,name in [(100,'APP'),(101,'STATIC'),(102,'TEST3'),(103,'TEST4')]:
    assert f'static mut SURFACE_{number}_ALIVE: bool = false;' in s
    assert f'(SURFACE_ID_{name}, LifecycleState::Allocated),' in s
assert s.count('desktop_shortcut(scancode,value)')==2
for start,end in [('unsafe fn handle_hid_event(', '// ── Spindle text key passthrough'),('// ── Event-class dispatch','// ── Spindle focused-surface')]:
    part=s[s.index(start):s.index(end,s.index(start))]
    assert 'desktop_shortcut(scancode,value)' in part
PYKEYS
rustc --edition=2021 --test tests/desktop_keys.rs -o "$TEST_DIR/desktop-keys"
rustc --edition=2021 -A dead_code --test tests/wm_layouts.rs -o "$TEST_DIR/wm-layouts"
"$TEST_DIR/wm-layouts"
rustc --edition=2021 -A dead_code --test tests/launcher_search.rs -o "$TEST_DIR/launcher-search"
"$TEST_DIR/launcher-search"
rustc --edition=2021 -A dead_code --test tests/notify.rs -o "$TEST_DIR/notify"
"$TEST_DIR/notify"
rustc --edition=2021 -A dead_code --test tests/desktop_look.rs -o "$TEST_DIR/desktop-look"
"$TEST_DIR/desktop-look"
# Desktop theme (S6a): Settings' theme and accent mapped to the bar, chrome, menus and cards.
rustc --edition=2021 --crate-type=rlib --crate-name silkbar_model crates/silkbar-model/src/lib.rs -o "$TEST_DIR/libdesktop_theme_silkbar_model.rlib"
rustc --edition=2021 -A dead_code -A unused_attributes --extern silkbar_model="$TEST_DIR/libdesktop_theme_silkbar_model.rlib" --test tests/desktop_theme.rs -o "$TEST_DIR/desktop-theme"
"$TEST_DIR/desktop-theme"
# Frosted glass behind popups (S6b): blur, tint and the contrast band, over the S6a colours.
rustc --edition=2021 -A dead_code -A unused_attributes --extern silkbar_model="$TEST_DIR/libdesktop_theme_silkbar_model.rlib" --test tests/glass_panels.rs -o "$TEST_DIR/glass-panels"
"$TEST_DIR/glass-panels"
rustc --edition=2021 -A dead_code --test tests/brand.rs -o "$TEST_DIR/brand"
"$TEST_DIR/brand"
rustc --edition=2021 -A dead_code --test tests/access_view.rs -o "$TEST_DIR/access-view"
"$TEST_DIR/access-view" --test-threads=1
rustc --edition=2021 -A dead_code --test tests/access_keys.rs -o "$TEST_DIR/access-keys"
"$TEST_DIR/access-keys"
# Window decorations (S1): title bar buttons, double click and the window menu,
# built against a sex_pdx of only the modules they use.
printf '#![no_std]\n#[path = "%s/crates/sex-pdx/src/app_catalog.rs"] pub mod app_catalog;\n#[path = "%s/crates/sex-pdx/src/desktop_style.rs"] pub mod desktop_style;\n#[path = "%s/crates/sex-pdx/src/window_menu.rs"] pub mod window_menu;\n' "$ROOT_DIR" "$ROOT_DIR" "$ROOT_DIR" > "$TEST_DIR/decorations_pdx.rs"
rustc --edition=2021 -A dead_code --crate-type=rlib --crate-name sex_pdx "$TEST_DIR/decorations_pdx.rs" -o "$TEST_DIR/libdecorations_pdx.rlib"
rustc --edition=2021 -A dead_code --extern sex_pdx="$TEST_DIR/libdecorations_pdx.rlib" --test tests/decorations.rs -o "$TEST_DIR/decorations"
"$TEST_DIR/decorations"
# Program tray items and notification actions (S2), built against a sex_pdx
# of only the wire and layouts they use.
printf '#![no_std]\n#[path = "%s/crates/sex-pdx/src/program_tray.rs"] pub mod program_tray;\n' "$ROOT_DIR" > "$TEST_DIR/tray_items_pdx.rs"
rustc --edition=2021 -A dead_code --crate-type=rlib --crate-name sex_pdx "$TEST_DIR/tray_items_pdx.rs" -o "$TEST_DIR/libtray_items_pdx.rlib"
rustc --edition=2021 -A dead_code --extern sex_pdx="$TEST_DIR/libtray_items_pdx.rlib" --test tests/tray_items.rs -o "$TEST_DIR/tray-items"
"$TEST_DIR/tray-items"
# Tabbed window groups, the dwindle split tree and per-workspace layout memory (S3).
rustc --edition=2021 -A dead_code --test tests/window_groups.rs -o "$TEST_DIR/window-groups"
"$TEST_DIR/window-groups"
# Desktop scripting, the `silk` command (S4): built against a sex_pdx of only its wire.
printf '#![no_std]\n#[path = "%s/crates/sex-pdx/src/silk_ctl.rs"] pub mod silk_ctl;\n' "$ROOT_DIR" > "$TEST_DIR/silk_ctl_pdx.rs"
rustc --edition=2021 -A dead_code --crate-type=rlib --crate-name sex_pdx "$TEST_DIR/silk_ctl_pdx.rs" -o "$TEST_DIR/libsilk_ctl_pdx.rlib"
rustc --edition=2021 -A dead_code --extern sex_pdx="$TEST_DIR/libsilk_ctl_pdx.rlib" --test tests/silk_ctl.rs -o "$TEST_DIR/silk-ctl"
# Tether's hands: the Shell -> Input wire, Input's steps and the `silk key/type/click` words.
printf '#![no_std]\n#[path = "%s/crates/sex-pdx/src/silk_ctl.rs"] pub mod silk_ctl;\n#[path = "%s/crates/sex-pdx/src/remote_input.rs"] pub mod remote_input;\n#[path = "%s/crates/sex-pdx/src/silk_input.rs"] pub mod silk_input;\n' "$ROOT_DIR" "$ROOT_DIR" "$ROOT_DIR" > "$TEST_DIR/remote_input_pdx.rs"
rustc --edition=2021 -A dead_code --crate-type=rlib --crate-name sex_pdx "$TEST_DIR/remote_input_pdx.rs" -o "$TEST_DIR/libremote_input_pdx.rlib"
rustc --edition=2021 -A dead_code --extern sex_pdx="$TEST_DIR/libremote_input_pdx.rlib" --test tests/remote_input.rs -o "$TEST_DIR/remote-input"
"$TEST_DIR/remote-input"
"$TEST_DIR/silk-ctl"
# Wasm layout plugins (S4 follow-up): the wire and the Shell's bookkeeping and checks.
rustc --edition=2021 -A dead_code --test tests/layout_plugin.rs -o "$TEST_DIR/layout-plugin"
"$TEST_DIR/layout-plugin"
# Hot corners (S5).
rustc --edition=2021 -A dead_code --test tests/hot_corners.rs -o "$TEST_DIR/hot-corners"
# Overview strip wire: the hide message must hide (EMPTY.wire() shows an empty strip).
rustc --edition=2021 -A dead_code --crate-name space_slide --test crates/sex-pdx/src/space_slide.rs -o "$TEST_DIR/space-slide"
"$TEST_DIR/space-slide"
"$TEST_DIR/hot-corners"
# Desktop widgets' words and layout (S5b).
rustc --edition=2021 -A dead_code --test tests/desktop_widgets.rs -o "$TEST_DIR/desktop-widgets"
"$TEST_DIR/desktop-widgets"
# Whisper, the screen reader: built against a sex_pdx of only the wires it uses.
printf '#![no_std]\n#[path = "%s/crates/sex-pdx/src/speech_voice.rs"] pub mod speech_voice;\n#[path = "%s/crates/sex-pdx/src/a11y.rs"] pub mod a11y;\n' "$ROOT_DIR" "$ROOT_DIR" > "$TEST_DIR/reader_pdx.rs"
rustc --edition=2021 --crate-type=rlib --crate-name sex_pdx "$TEST_DIR/reader_pdx.rs" -o "$TEST_DIR/libreader_pdx.rlib"
rustc --edition=2021 -A dead_code --extern sex_pdx="$TEST_DIR/libreader_pdx.rlib" --test tests/screen_reader.rs -o "$TEST_DIR/screen-reader"
"$TEST_DIR/screen-reader"
rustc --edition=2021 -A dead_code --test tests/window_switcher.rs -o "$TEST_DIR/window-switcher"
"$TEST_DIR/window-switcher"
rustc --edition=2021 -A dead_code --test tests/screenshot.rs -o "$TEST_DIR/screenshot"
"$TEST_DIR/screenshot"
rustc --edition=2021 -A dead_code --test tests/tray.rs -o "$TEST_DIR/tray"
"$TEST_DIR/tray"
bash scripts/display_tray_redraw_host_gate.sh
rustc --edition=2021 -A dead_code --test tests/window_motion.rs -o "$TEST_DIR/window-motion"
rustc --edition=2021 -A dead_code --test tests/launch.rs -o "$TEST_DIR/launch"
rustc --edition=2021 -A dead_code --test tests/session_restore.rs -o "$TEST_DIR/session-restore"
rustc --edition=2021 -A dead_code --test tests/dnd.rs -o "$TEST_DIR/dnd"
"$TEST_DIR/dnd"
"$TEST_DIR/session-restore"
"$TEST_DIR/launch"
"$TEST_DIR/window-motion"
"$TEST_DIR/desktop-look"
"$TEST_DIR/desktop-keys"
python3 - "$TEST_DIR/cursor.rs" "$TEST_DIR/cursor_status.rs" <<'PYCURSOR'
from pathlib import Path
import re,sys
import sys;sys.path.insert(0,'scripts');import shell_source
s=shell_source.flat('.')
parts=[]
for name in ['flush_pending_cursor_send','send_cursor_checked']:
    f=re.findall(r'^unsafe fn '+name+r'\b.*?^}',s,re.M|re.S);assert len(f)==1;parts.append(f[0])
Path(sys.argv[1]).write_text('\n'.join(parts))
pdx=Path('crates/sex-pdx/src/lib.rs').read_text()
Path(sys.argv[2]).write_text(next(line for line in pdx.splitlines()if line.startswith('pub const ERR_SERVICE_NOT_READY:'))+'\n')
quil=Path('servers/quil/src/main.rs').read_text()
viewport=quil[quil.index('if msg.type_id==sex_pdx::document_view::OP{'):quil.index('if msg.type_id==sex_pdx::document_view::ACTION{')]
assert viewport.index('Notice::decode(')<viewport.index('DOCUMENT_DISPLAY.rebind();')<viewport.index('draw_text_lines(')
restore=s[s.index('unsafe fn restore_minimized_frame('):s.index('unsafe fn native_child_geometry(')]
assert restore.index('DOCUMENT_VIEWS[index].refresh();')<restore.index('set_frame_minimized(frame_id, false);')
pending=s[s.index('if shell_ready_publisher.is_pending()'):s.index('pdx_listen_raw(0)',s.index('if shell_ready_publisher.is_pending()'))]
for required in ['CURSOR_SEND_PENDING','WORKSPACE_REFRESH_PENDING.iter().any(|p|*p)','linen_text_can_progress()','APP_INPUT.pending()','CLIPBOARD_INTAKE.pending()','CLIPBOARD.pending()']:
 assert required in pending,required
PYCURSOR
CURSOR_DELIVERY_SOURCE="$TEST_DIR/cursor.rs" CURSOR_STATUS_SOURCE="$TEST_DIR/cursor_status.rs" rustc --edition=2021 --test tests/desktop_cursor_delivery.rs -o "$TEST_DIR/cursor"
"$TEST_DIR/cursor"
bash scripts/clipboard_host_gate.sh
bash scripts/quil_clipboard_host_gate.sh
bash scripts/ipc_sender_host_gate.sh
bash scripts/reply_sender_host_gate.sh
bash scripts/sexnet_service_host_gate.sh
PYTHONDONTWRITEBYTECODE=1 python3 scripts/check_shell_lifecycle_capacity.py
echo '[service.custody.host.gate] PASS scope=production_custody_ramfs_history_passive_network_with_mock_transport_authority_and_host_locks'
