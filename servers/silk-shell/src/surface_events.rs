// SPDX-License-Identifier: GPL-3.0-only
//! Program pointer/keyboard/clipboard/DnD/wheel routing, desktop look/theme, memory pressure poll, and notifications.

#[allow(unused_imports)]
use crate::*;

pub(crate) static mut DESKTOP_KEYS:desktop_keys::Keys=desktop_keys::Keys::new();
/// Hover selects the exact live Browser incarnation once. Its held catalog
/// route remains in APP_INPUT while admission is contended; focus never does.
pub(crate) unsafe fn browser_wheel_destination()->Option<sex_pdx::clipboard::Participant>{
    if COMMAND_PALETTE_OPEN || ATLAS_MODE_ENABLED || LAUNCHER_ACTIVE || CLOCK_ACTIVE || STATUS_ACTIVE || BELL_ACTIVE || SCENE_SETTINGS_ACTIVE
        || !matches!(INTERACTION,InteractionState::Idle) || POINTER_BUTTONS!=0 {return None;}
    if POINTER_X<0 || POINTER_Y<0 || POINTER_X>=desktop_width() || POINTER_Y>=desktop_height(){return None}
    let sid=match hit_test_at(POINTER_X,POINTER_Y){HitTarget::Surface(sid)=>sid,_=>return None};
    let fid=frame_for_surface(sid)?;
    if !frame_accepts_input(fid){return None}
    let(x,y,w,h)=get_surface_bounds(sid)?;
    let px=POINTER_X as i64;let py=POINTER_Y as i64;
    let body=chrome_metrics().body(w,h);
    if px<x as i64+body.x as i64 || py<y as i64+body.y as i64 || px>=x as i64+body.x as i64+body.w as i64 || py>=y as i64+body.y as i64+body.h as i64{return None}
    let e=APP_CUSTODY.iter().flatten().find(|e|e.surface==sid&&!e.dead&&!e.retired&&!e.close_pending)?;
    let c=sex_pdx::app_lifecycle::catalog(e.slot).ok()?;
    let p=app_input_participant(e,c)?;
    browser_input_participant(p).then_some(p)
}
// ── Mouse input for program windows ─────────────────────────────────────────
// A program gets moves, presses, releases and wheel steps over its pixel area, in
// pixels from that area's top-left. A press inside captures the pointer until every
// button is up, so drags that leave the window still end in it.
pub(crate) static mut POINTER_CAPTURE: u64 = 0;
pub(crate) static mut POINTER_HOVER: u64 = 0;
pub(crate) fn is_pointer_move(word:u64)->bool{
    matches!(sex_pdx::app_pointer::Pointer::decode(word,0,sex_pdx::app_pointer::CLASS),Some(sex_pdx::app_pointer::Pointer{kind:sex_pdx::app_pointer::Kind::Move,..}))
}
/// The program window under the pointer (or holding its capture), with the pointer
/// relative to its pixel area, and whether the pointer is inside that area.
pub(crate) unsafe fn program_pointer_target()->Option<(u64,sex_pdx::clipboard::Participant,i16,i16,bool)>{
    if OVERVIEW.is_open() || SCREENSHOT.is_open() || COMMAND_PALETTE_OPEN || ATLAS_MODE_ENABLED || LAUNCHER_ACTIVE || CLOCK_ACTIVE || STATUS_ACTIVE || BELL_ACTIVE || SCENE_SETTINGS_ACTIVE {return None}
    let sid=if POINTER_CAPTURE!=0 {POINTER_CAPTURE} else {
        if matches!(INTERACTION,InteractionState::Dragging{..}){return None}
        match hit_test_at(POINTER_X,POINTER_Y){HitTarget::Surface(sid)=>sid,_=>return None}
    };
    let p=program_participant(sid)?;
    let fid=frame_for_surface(sid)?;
    if !frame_accepts_input(fid){return None}
    let(x,y,w,h)=get_surface_bounds(sid)?;
    let body=chrome_metrics().body(w,h);let(aw,ah)=(body.w,body.h);
    let lx=POINTER_X-(x+body.x as i32);
    let ly=POINTER_Y-(y+body.y as i32);
    let inside=lx>=0&&ly>=0&&lx<aw as i32&&ly<ah as i32;
    Some((sid,p,lx.clamp(i16::MIN as i32,i16::MAX as i32) as i16,ly.clamp(i16::MIN as i32,i16::MAX as i32) as i16,inside))
}
pub(crate) unsafe fn program_pointer_send(p:sex_pdx::clipboard::Participant,x:i16,y:i16,kind:sex_pdx::app_pointer::Kind)->bool{
    let word=sex_pdx::app_pointer::Pointer{x,y,buttons:POINTER_BUTTONS&7,kind,mods:APP_MODIFIERS.pointer()}.wire();
    let accepted=APP_INPUT.push_move(app_input::Item{destination:p,input:app_input::Input::Pointer(word)},is_pointer_move);
    app_input_poll();
    accepted
}
pub(crate) unsafe fn program_pointer_leave(){
    if POINTER_HOVER==0 {return}
    let sid=core::mem::replace(&mut POINTER_HOVER,0);
    if let Some(p)=program_participant(sid){program_pointer_send(p,-1,-1,sex_pdx::app_pointer::Kind::Leave);}
}
/// After the pointer moved.
pub(crate) unsafe fn program_pointer_motion(){
    if SCREENSHOT.motion(POINTER_X,POINTER_Y) {screenshot_ui(true);}
    match program_pointer_target(){
        Some((sid,p,x,y,inside)) if inside || POINTER_CAPTURE==sid => {
            if POINTER_HOVER!=sid {program_pointer_leave();POINTER_HOVER=sid;}
            program_pointer_send(p,x,y,sex_pdx::app_pointer::Kind::Move);
        }
        _ => program_pointer_leave(),
    }
}
// ── Drag and drop between programs (`sex_pdx::dnd`) ─────────────────────────
// A drag belongs to the run holding the pointer; it ends when every button is up.
pub(crate) struct DndDrag{pub(crate) source:sex_pdx::clipboard::Participant, pub(crate) sid:u64, pub(crate) ticket:u64, pub(crate) payload:sex_pdx::dnd::Payload}
pub(crate) static mut DND_DRAG:Option<DndDrag>=None;

// ── The clipboard for ordinary programs (sex_pdx::program_clipboard) ─────
/// The program the person last pressed a key or clicked in, and when.
/// The extra keys each program run asked for (`app_key::OP_KEYS`), by pd and task.
pub(crate) static mut PROGRAM_KEYS:[Option<(sex_pdx::clipboard::Subject,u64)>;sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program)]=[None;sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program)];
/// The key edge being handled came from the numpad (sexinput sets arg0 bit 8).
pub(crate) static mut KEY_KEYPAD:bool=false;
/// Keys held down in a program: the physical code, the key word its press delivered
/// (the release repeats it) and where it went. A modifier is noted with no press.
pub(crate) static mut PROGRAM_HELD:[Option<(u8,sex_pdx::app_key::Key,sex_pdx::clipboard::Participant)>;8]=[None;8];
pub(crate) unsafe fn program_held_note(code:u8,key:sex_pdx::app_key::Key,to:sex_pdx::clipboard::Participant){
    let slot=PROGRAM_HELD.iter().position(|e|e.is_some_and(|(c,_,_)|c==code)).or_else(||PROGRAM_HELD.iter().position(|e|e.is_none()));
    if let Some(i)=slot{PROGRAM_HELD[i]=Some((code,key,to));}
}
/// Focus moves to `sid`: a program that loses it gets the releases of the keys still
/// held in it, so nothing stays down there.
pub(crate) unsafe fn program_held_release(sid:u64){
    for e in PROGRAM_HELD.iter_mut(){
        let Some((_,key,to))=*e else{continue};
        if to.surface==sid{continue}
        *e=None;
        APP_INPUT.push(app_input::Item{destination:to,input:app_input::Input::KeyUp(key)});
    }
}
pub(crate) unsafe fn program_keys(subject:sex_pdx::clipboard::Subject)->u64{
    PROGRAM_KEYS.iter().flatten().find(|(s,_)|*s==subject).map_or(0,|(_,f)|*f)
}
/// A program asks for desktop keys or numpad marks; only a running program can.
pub(crate) unsafe fn shell_keys_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::app_key::{OP_KEYS,DESKTOP_KEYS,KEYPAD};
    if msg.type_id!=OP_KEYS{return false}
    let subject=sex_pdx::clipboard::Subject{pd:msg.caller_pd,task:msg.caller_task};
    let program=APP_CUSTODY.iter().flatten().any(|e|e.target==subject.pd&&e.task==subject.task&&!e.dead&&!e.retired
        &&app_catalog::by_surface(e.target,e.surface).is_some_and(|r|r.app==app_catalog::App::Program));
    let flags=msg.arg0&(DESKTOP_KEYS|KEYPAD);
    if !program||msg.arg0!=flags||msg.arg1!=0||msg.arg2!=0{
        sex_pdx::serial_record!("[shell.keys.denied] caller={} task={}",subject.pd,subject.task);return true
    }
    // Replace this run's entry, else a free one, else one of a program that ended.
    let live=|s:&sex_pdx::clipboard::Subject|APP_CUSTODY.iter().flatten().any(|e|e.target==s.pd&&e.task==s.task&&!e.dead&&!e.retired);
    let slot=PROGRAM_KEYS.iter().position(|e|e.is_some_and(|(s,_)|s==subject))
        .or_else(||PROGRAM_KEYS.iter().position(|e|e.is_none()))
        .or_else(||PROGRAM_KEYS.iter().position(|e|e.is_some_and(|(s,_)|!live(&s))));
    if let Some(i)=slot{PROGRAM_KEYS[i]=Some((subject,flags));}
    sex_pdx::serial_record!("[shell.keys.wanted] pd={} task={} flags={} ok={}",subject.pd,subject.task,flags,slot.is_some() as u8);
    true
}
pub(crate) static mut CLIP_TOUCH:Option<(sex_pdx::clipboard::Subject,u64)>=None;
/// A copy being put together, and whose.
pub(crate) static mut CLIP_FROM:Option<sex_pdx::clipboard::Subject>=None;
pub(crate) static mut CLIP_TEXT:sex_pdx::program_clipboard::Text=sex_pdx::program_clipboard::Text::new();
pub(crate) unsafe fn clip_touched(subject:sex_pdx::clipboard::Subject){CLIP_TOUCH=Some((subject,sex_pdx::get_ticks()));}

pub(crate) unsafe fn shell_clip_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::program_clipboard::{self as pc,Message};
    if msg.type_id!=pc::OP_CLIP{return false}
    let Some(p)=focused_program_participant().filter(|p|p.subject.pd==msg.caller_pd&&p.subject.task==msg.caller_task)else{
        sex_pdx::serial_record!("[shell.clip.denied] caller={} task={} reason=not_focused",msg.caller_pd,msg.caller_task);return true
    };
    let touched=CLIP_TOUCH.is_some_and(|(s,t)|s==p.subject&&sex_pdx::get_ticks().saturating_sub(t)<=pc::TOUCH_TICKS);
    let done=|status:u8|{let _=clip_send(p.route,Message::Done{status});};
    match Message::decode([msg.arg0,msg.arg1,msg.arg2]){
        Some(Message::Copy{len})=>{
            if !touched{sex_pdx::serial_record!("[shell.clip.denied] caller={} reason=not_used",p.subject.pd);done(pc::DENIED);return true}
            CLIP_FROM=Some(p.subject);CLIP_TEXT.begin(len);
        }
        Some(Message::Data{offset,count,bytes})=>{
            if CLIP_FROM==Some(p.subject)&&!CLIP_TEXT.take(offset,count,&bytes){CLIP_FROM=None;CLIP_TEXT.erase();done(pc::INVALID);}
        }
        Some(Message::End{hash})=>{
            if CLIP_FROM.take()!=Some(p.subject){done(pc::INVALID);return true}
            let result=match CLIP_TEXT.finish(hash){Some(text)=>CLIPBOARD.publish_program(p.subject,text),None=>Err(sex_pdx::clipboard::Status::Invalid)};
            CLIP_TEXT.erase();
            sex_pdx::serial_record!("[shell.clip.copied] pd={} task={} len={} ok={}",p.subject.pd,p.subject.task,result.map_or(0,|r|r.len),result.is_ok() as u8);
            done(match result{Ok(_)=>pc::OK,Err(sex_pdx::clipboard::Status::Busy)=>pc::BUSY,Err(_)=>pc::INVALID});
        }
        Some(Message::Paste)=>{
            if !touched{sex_pdx::serial_record!("[shell.clip.denied] caller={} reason=not_used",p.subject.pd);done(pc::DENIED);return true}
            // The owner of what is on the clipboard must still be running.
            if !clipboard_source_ready(){done(pc::BUSY);return true}
            let Some(text)=CLIPBOARD.current_text()else{done(pc::EMPTY);return true};
            let mut ok=clip_send(p.route,Message::Begin{len:text.len()});
            for piece in pc::pieces(text){ok=ok&&clip_send(p.route,piece);}
            ok=ok&&clip_send(p.route,Message::End{hash:pc::hash(text)});
            sex_pdx::serial_record!("[shell.clip.pasted] pd={} task={} len={} ok={}",p.subject.pd,p.subject.task,text.len(),ok as u8);
        }
        _=>{}
    }
    true
}
/// A program's `OP_DRAG`.
pub(crate) unsafe fn shell_dnd_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::dnd::{self as d,Message};
    if msg.type_id!=d::OP_DRAG{return false}
    let held=POINTER_CAPTURE;
    let Some(source)=program_participant(held).filter(|p|p.subject.pd==msg.caller_pd&&p.subject.task==msg.caller_task&&POINTER_BUTTONS&1!=0)else{
        sex_pdx::serial_record!("[shell.dnd.denied] caller={} task={} reason=not_holding_pointer",msg.caller_pd,msg.caller_task);return true
    };
    match Message::decode([msg.arg0,msg.arg1,msg.arg2]){
        Some(Message::Begin{kind,len,extra})=>{
            DND_DRAG=Some(DndDrag{source,sid:held,ticket:if kind==d::FILE{extra}else{0},payload:d::Payload::new(kind,len,0)});
            sex_pdx::serial_record!("[shell.dnd.begin] source={} kind={} len={}",source.subject.pd,kind,len);
        }
        Some(Message::Data{offset,count,bytes})=>{
            if let Some(drag)=DND_DRAG.as_mut().filter(|g|g.source==source){if !drag.payload.take(offset,count,&bytes){DND_DRAG=None;}}
        }
        Some(Message::Cancel)=>{if DND_DRAG.as_ref().is_some_and(|g|g.source==source){DND_DRAG=None;}}
        _=>{}
    }
    true
}
/// The buttons all came up: the drag lands on the program window under the pointer.
pub(crate) unsafe fn dnd_release(){
    use sex_pdx::dnd::{self as d,Message};
    let Some(drag)=DND_DRAG.take()else{return};
    let mut taken=0u32;
    let target=match hit_test_at(POINTER_X,POINTER_Y){HitTarget::Surface(sid) if sid!=drag.sid=>program_participant(sid).map(|p|(sid,p)),_=>None};
    if let (Some((sid,p)),true)=(target,drag.payload.valid()){
        if let (Some(fid),Some((x,y,w,h)))=(frame_for_surface(sid),get_surface_bounds(sid)){
            let body=chrome_metrics().body(w,h);
            let lx=(POINTER_X-(x+body.x as i32)).clamp(0,body.w as i32-1) as i16;
            let ly=(POINTER_Y-(y+body.y as i32)).clamp(0,body.h as i32-1) as i16;
            let bytes=drag.payload.as_bytes();
            // A file goes to Files first, so the target may open it once it hears of it.
            if frame_accepts_input(fid){
                if drag.payload.kind==d::FILE{
                    let rows=(drag.source.subject.pd as u64)<<32|p.subject.pd as u64;
                    let _=pdx_call(sex_pdx::program_store::SHELL_ROUTE_SLOT,d::OP_GIVE,drag.ticket,rows,d::hash(bytes));
                }
                let mut ok=dnd_send(p.route,d::OP_DROP,Message::Begin{kind:drag.payload.kind,len:bytes.len(),extra:d::at(lx,ly)});
                for piece in d::pieces(bytes){ok=ok&&dnd_send(p.route,d::OP_DROP,piece);}
                ok=ok&&dnd_send(p.route,d::OP_DROP,Message::End);
                if ok{taken=p.subject.pd;}
            }
        }
    }
    sex_pdx::serial_record!("[shell.dnd.drop] source={} target={} kind={} len={}",drag.source.subject.pd,taken,drag.payload.kind,drag.payload.as_bytes().len());
    dnd_send(drag.source.route,d::OP_DROP,Message::Done{target:taken});
}
/// After a button changed; POINTER_BUTTONS already holds the new state.
pub(crate) unsafe fn program_pointer_button(button:u8,pressed:bool){
    if !pressed&&POINTER_BUTTONS&7==0{dnd_release();}
    if button==0 || button>3 {return}
    let b=match button{1=>0,2=>2,_=>1};
    let Some((sid,p,x,y,inside))=program_pointer_target() else {if POINTER_BUTTONS&7==0{POINTER_CAPTURE=0;} return};
    if pressed && !inside && POINTER_CAPTURE!=sid {return}
    if pressed {POINTER_CAPTURE=sid;POINTER_HOVER=sid;}
    if !pressed && POINTER_CAPTURE!=sid {return}
    let kind=if pressed{sex_pdx::app_pointer::Kind::Down{button:b}}else{sex_pdx::app_pointer::Kind::Up{button:b}};
    program_pointer_send(p,x,y,kind);
    if POINTER_BUTTONS&7==0 {POINTER_CAPTURE=0;}
}
/// Wheel steps over a program window that is not the built-in Browser (or SilkBar Space pills).
pub(crate) unsafe fn program_pointer_wheel(steps:i8)->bool{
    if crate::meta_hub_glue::wheel(steps) { return true; }
    if space_slide_glue::wheel_steps(steps) { return true; }
    match program_pointer_target(){
        Some((_,p,x,y,true)) => program_pointer_send(p,x,y,sex_pdx::app_pointer::Kind::Wheel{steps}),
        _ => false,
    }
}
pub(crate) unsafe fn browser_wheel_input(word:u64,reserved:u64){
    let Some(scroll)=sex_pdx::app_scroll::Scroll::decode(word,reserved,EV_WHEEL)else{
        sex_pdx::serial_record!("[shell.browser.wheel.rejected] reason=malformed effects=0");return;
    };
    let Some(destination)=browser_wheel_destination()else{
        if program_pointer_wheel(scroll.vertical()){return}
        sex_pdx::serial_record!("[shell.browser.wheel.rejected] reason=target wheel={} x={} y={} effects=0",scroll.vertical(),POINTER_X,POINTER_Y);return;
    };
    let accepted=APP_INPUT.push_scroll(app_input::Item{destination,input:app_input::Input::Scroll(scroll)});
    sex_pdx::serial_record!("[shell.browser.wheel.queued] pd={} task={} route={} wheel={} x={} y={} accepted={} capacity=32",destination.subject.pd,destination.subject.task,destination.route,scroll.vertical(),POINTER_X,POINTER_Y,accepted as u8);
    app_input_poll();
}
// ── App Surface Request Handler (APP_SURFACE_LAUNCH_CONTRACT_V1) ────────────
// Contract: a userland app-like PD requests one surface via IPC to silk-shell.
// Silk-shell validates, creates ShellFrame+ShellTab, registers lifecycle,
// and upserts on sexdisplay via 0xEC. App never writes framebuffer.
// Focus ownership remains shell-only.

/// Handle an app surface creation request from a userland PD (or synthetic proof).
/// Returns true if accepted and surface was created, false if rejected.
/// Rejection reasons:
///   - manifest unpack failure (bad version, reserved bits, unknown caps)
///   - zero surface_id
///   - zero title_id
///   - surface_id already registered
///   - surface_id < 200 (OS reserved range)
///   - unknown/denied capability bits
///   - no free frame slot
///
/// The caller_pd is kernel-authoritative (from PDX message). The manifest's
/// capability bits are validated: any unknown bit is rejected, and display
/// framebuffer ownership / shell policy ownership are NOT representable as
/// capability bits (they are denied-by-default).
pub(crate) unsafe fn handle_app_surface_req(surface_id: u64, title_id: u64, arg2: u64, caller_pd: u32) -> bool {
    handle_app_surface_req_inner(surface_id, title_id, arg2, caller_pd, false)
}

// ── K11: Command Palette Stub ────────────────────────────────────────────
// Shell-owned action router. No text input, no fuzzy search, no app manifests.

/// Frame ID reserved for the Command Palette's ShellFrame.
pub(crate) const COMMAND_PALETTE_FRAME_ID: u32 = 7;
/// Boot geometry for Command Palette when first opened.
pub(crate) const COMMAND_PALETTE_BOOT_X: i32 = 400;
pub(crate) const COMMAND_PALETTE_BOOT_Y: i32 = 200;
pub(crate) const COMMAND_PALETTE_BOOT_W: u32 = 480;
pub(crate) const COMMAND_PALETTE_BOOT_H: u32 = 280;

/// Header bar height for command palette, in pixels.
pub(crate) const PALETTE_LIST_HEADER_H: u32 = 28;
/// Height of each command row in the palette, in pixels.
pub(crate) const PALETTE_LIST_ROW_H: u32 = 24;
/// Vertical gap between row fill rects, in pixels.
pub(crate) const PALETTE_LIST_ROW_GAP: u32 = 2;
/// Width of the left accent bar per command row, in pixels.
pub(crate) const PALETTE_ACCENT_BAR_W: u32 = 5;
/// Background color for the command palette list area (behind all rows).
pub(crate) const PALETTE_LIST_BG_COLOR: u32 = 0x00101820; // dark slate

// ── Wallpaper and night light: the Shell chooses, Display paints. ──
pub(crate) static mut DESKTOP_LOOK: (u8, u8) = (0, 0);
/// Steps the wallpaper and the night light level, each wrapping around.
pub(crate) unsafe fn desktop_look_step(wallpaper: u8, night: u8) -> bool {
    use sex_pdx::desktop_look as look;
    let (w, n) = DESKTOP_LOOK;
    let next = ((w + wallpaper) % look::WALLPAPERS.len() as u8, (n + night) % look::NIGHT_LEVELS);
    let ok = desktop_look_apply(next.0, next.1);
    if ok { use sex_pdx::config::schema::id; config_watch::changed_here(id::WALLPAPER, next.0 as i32); config_watch::changed_here(id::NIGHT_LIGHT, next.1 as i32); }
    ok
}
/// Shows a wallpaper and night light level (from a key or from settings).
pub(crate) unsafe fn desktop_look_apply(wallpaper: u8, night: u8) -> bool {
    use sex_pdx::desktop_look as look;
    let next = (wallpaper % look::WALLPAPERS.len() as u8, night % look::NIGHT_LEVELS);
    let theme = theme_glue::word();
    let ok = pdx_call(SLOT_DISPLAY, look::OP_DESKTOP_LOOK, next.0 as u64, next.1 as u64, theme).0 == 0;
    if ok { DESKTOP_LOOK = next; meta_hub_glue::mark_dirty(); }
    theme_glue::sent(theme, ok);
    sex_pdx::serial_record!("[shell.look] wallpaper={} name={} night={} ok={}", next.0, look::WALLPAPERS[next.0 as usize].0, next.1, ok as u8);
    ok
}
pub(crate) const FRAME_TINT_SHIFT: u32 = 24;
pub(crate) const FRAME_TINT_MASK: u32 = 0x0F << FRAME_TINT_SHIFT;
/// Returns the per-window candy swatch for `frame_id` (0 = Auto, 1..=8 = swatch).
pub unsafe fn frame_candy_tint(frame_id: u32) -> u8 {
    let flags = wm_frame_flags(frame_id).unwrap_or(0);
    let t = ((flags & FRAME_TINT_MASK) >> FRAME_TINT_SHIFT) as u8;
    if t as usize <= sex_pdx::window_menu::SWATCH_COUNT { t } else { 0 }
}
/// Sets `frame_id`'s candy swatch (0 = Auto, 1..=8 = swatch) and immediately repaints its chrome.
pub unsafe fn set_frame_candy_tint(frame_id: u32, swatch: u8) -> bool {
    let swatch = if swatch as usize <= sex_pdx::window_menu::SWATCH_COUNT { swatch } else { 0 };
    let mut found = false;
    for slot in FRAMES.iter_mut() {
        if let Some(f) = slot {
            if f.frame_id == frame_id {
                f.flags = (f.flags & !FRAME_TINT_MASK) | ((swatch as u32) << FRAME_TINT_SHIFT);
                found = true;
                break;
            }
        }
    }
    if !found { return false; }
    send_frame_tab_info(frame_id);
    sex_pdx::serial_record!("[shell.frame.tint] frame={} swatch={}", frame_id, swatch);
    true
}
/// Cycles the focused window's candy swatch (0 -> 1 -> ... -> 8 -> 0).
pub(crate) unsafe fn cycle_focused_window_tint() -> bool {
    let Some(fid) = selected_frame_id() else { return false };
    let cur = frame_candy_tint(fid);
    let next = (cur + 1) % (sex_pdx::window_menu::SWATCH_COUNT as u8 + 1);
    set_frame_candy_tint(fid, next)
}
/// Quickly toggles between Light (0) and Dark (1) desktop modes and pushes the look to Display.
pub(crate) unsafe fn toggle_theme_mode() -> bool {
    use sex_pdx::config::schema::id;
    let cur = config_watch::value(id::THEME);
    let next = if cur == 1 { 0 } else { 1 };
    config_watch::changed_here(id::THEME, next);
    let (w, n) = DESKTOP_LOOK;
    desktop_look_apply(w, n)
}
/// A notice from the Shell itself ("System"), kept in history like Bell's.
pub(crate) unsafe fn shell_notice(text: &[u8], urgency: u8) {
    let mut t = sex_pdx::notify::Text::EMPTY;
    let n = text.len().min(sex_pdx::notify::TEXT_MAX);
    t.bytes[..n].copy_from_slice(&text[..n]);
    t.len = n as u8; t.urgency = urgency;
    NOTIFY_RING[NOTIFY_TOTAL % NOTIFY_HISTORY] = t;
    NOTIFY_TOTAL += 1;
    notify_center_glue::history_changed();
    let mut line = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut k = 0;
    for &b in b"System: ".iter().chain(t.summary()) { if k < line.len() { line[k] = b; k += 1; } }
    notify_panel(&line[..k]);
    NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    if bell_frame_id().is_some() { bell_render_lane_text(); }
}
// ── Out of memory: when the machine stays critically short, end the program run
// holding the most memory and say so. Services and the built-in apps are never ended;
// programs see the pressure level on every memory call and should trim first. ───────
pub(crate) static mut MEMORY_CRITICAL_SINCE: u64 = 0;
pub(crate) static mut MEMORY_LAST_END: u64 = 0;
pub(crate) static mut MEMORY_LAST_LOOK: u64 = 0;
/// How long critical pressure must last before a program is ended, and the least time
/// between two ends, so programs get the chance to trim and freed pages to show.
pub(crate) const MEMORY_GRACE_TICKS: u64 = 5_000;
pub(crate) unsafe fn shell_memory_poll() {
    let now = sex_pdx::get_ticks();
    if now.saturating_sub(MEMORY_LAST_LOOK) < 250 { return; }
    MEMORY_LAST_LOOK = now;
    if sex_pdx::program_memory::pressure() != sex_pdx::program_memory::PRESSURE_CRITICAL {
        MEMORY_CRITICAL_SINCE = 0; return;
    }
    if MEMORY_CRITICAL_SINCE == 0 {
        MEMORY_CRITICAL_SINCE = now;
        sex_pdx::serial_record!("[shell.oom.critical] tick={}", now);
        return;
    }
    if now.saturating_sub(MEMORY_CRITICAL_SINCE) < MEMORY_GRACE_TICKS || now.saturating_sub(MEMORY_LAST_END) < MEMORY_GRACE_TICKS { return; }
    let mut pick: Option<(usize, u64)> = None;
    for (i, e) in APP_CUSTODY.iter().enumerate() {
        let Some(e) = e else { continue };
        if e.dead || e.forced || !app_catalog::by_surface(e.target, e.surface).is_some_and(|r| r.app == app_catalog::App::Program) { continue; }
        let pages = sex_pdx::system_stats::domain(e.target).map_or(0, |d| if d.pages == sex_pdx::system_stats::UNKNOWN { 0 } else { d.pages });
        if pick.map_or(true, |(_, p)| pages > p) { pick = Some((i, pages)); }
    }
    let Some((i, pages)) = pick else { return };
    let Some(e) = APP_CUSTODY[i].as_mut() else { return };
    e.forced = true;
    MEMORY_LAST_END = now;
    let ok = force_end_and_wake(e);
    let name = sex_pdx::system_stats::name(e.target);
    let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(16)];
    let name = if name.is_empty() { &b"A program"[..] } else { name };
    let mut text = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut k = 0;
    for &b in name.iter().chain(b" was closed: memory ran out\nIt held the most memory (".iter()) { if k < text.len() { text[k] = b; k += 1; } }
    let mut digits = [0u8; 20]; let mut d = digits.len(); let mut mib = pages * 4 / 1024;
    loop { d -= 1; digits[d] = b'0' + (mib % 10) as u8; mib /= 10; if mib == 0 { break; } }
    for &b in digits[d..].iter().chain(b" MiB).".iter()) { if k < text.len() { text[k] = b; k += 1; } }
    shell_notice(&text[..k], 2);
    sex_pdx::serial_record!("[shell.oom.end] target={} task={} pages={} ok={}", e.target, e.task, pages, ok as u8);
}
pub(crate) unsafe fn notification_receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != sex_pdx::notify::OP_NOTIFICATION { return false; }
    if msg.caller_pd != NOTIFY_BELL_PD {
        sex_pdx::serial_record!("[shell.notify.reject] caller_pd={} reason=not_bell", msg.caller_pd);
        return true;
    }
    let assembler = &mut *core::ptr::addr_of_mut!(NOTIFY_ASSEMBLER);
    let Some(text) = assembler.push(msg.arg0, msg.arg1, msg.arg2) else { return true };
    if program_notify::hidden(text.sender) { sex_pdx::serial_record!("[shell.notify.hidden] id={} sender={}", text.id, text.sender); return true; }
    NOTIFY_RING[NOTIFY_TOTAL % NOTIFY_HISTORY] = text;
    NOTIFY_TOTAL += 1;
    notify_center_glue::history_changed();
    // Buttons and a reply field its program gave for it (slice S2).
    tray_items_glue::notification(&text);
    // Panel line: "Sender: summary".
    let name = notify_sender_name(text.sender);
    let mut line = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut n = 0;
    for &b in name.as_bytes().iter().chain(b": ").chain(text.summary()) {
        if n < line.len() { line[n] = b; n += 1; }
    }
    if meta_hub_glue::dnd_suppress_banner(text.urgency) {
        sex_pdx::serial_record!("[shell.notify.dnd] id={} suppressed=1 urgency={}", text.id, text.urgency);
    } else {
        notify_panel(&line[..n]);
        NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    }
    sex_pdx::serial_record!("[shell.notify.show] id={} sender={} app={} urgency={} summary={} body_len={} history={}",
        text.id, text.sender, name, text.urgency, core::str::from_utf8(text.summary()).unwrap_or("?"),
        text.body().len(), NOTIFY_TOTAL.min(NOTIFY_HISTORY));
    if bell_frame_id().is_some() { bell_render_lane_text(); }
    true
}
/// Ends the panel notice when its time is up.
pub(crate) unsafe fn notification_poll() {
    if NOTIFY_NOTICE_UNTIL == 0 || sex_pdx::get_ticks() < NOTIFY_NOTICE_UNTIL { return; }
    // Keep the deadline until Display takes the clear, so a busy Display
    // never leaves a stale notice in the panel.
    if !notify_panel(&[]) { return; }
    NOTIFY_NOTICE_UNTIL = 0;
    sex_pdx::serial_record!("[shell.notify.hide] history={}", NOTIFY_TOTAL.min(NOTIFY_HISTORY));
}
/// The history as text for the Bell window, newest first, within `out`.
pub(crate) unsafe fn notify_history_text(out: &mut [u8]) -> usize {
    let mut n = 0;
    let cap = out.len();
    let mut put = |bytes: &[u8], n: &mut usize| for &b in bytes { if *n < cap { out[*n] = b; *n += 1; } };
    let total = NOTIFY_TOTAL;
    let mut count = [0u8; 3];
    let digits = { let mut v = total.min(NOTIFY_HISTORY); let mut i = 3; loop { i -= 1; count[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 || i == 0 { break i; } } };
    put(b"NOTIFICATIONS ", &mut n);
    put(&count[digits..], &mut n);
    put(b"\n", &mut n);
    // Whole entries only; what does not fit is counted in a "+N older" line.
    const OLDER_LINE: usize = 12;
    let mut older = 0usize;
    for t in notify_history() {
        let name = notify_sender_name(t.sender).as_bytes();
        let body = t.body();
        let need = name.len() + 2 + t.summary().len() + 1 + if body.is_empty() { 0 } else { body.len() + 3 };
        if older > 0 || n + need + OLDER_LINE > cap { older += 1; continue; }
        put(name, &mut n);
        put(b": ", &mut n);
        put(t.summary(), &mut n);
        put(b"\n", &mut n);
        if !body.is_empty() { put(b"  ", &mut n); put(body, &mut n); put(b"\n", &mut n); }
    }
    if older > 0 {
        let mut d = [0u8; 3];
        let at = { let mut v = older; let mut i = 3; loop { i -= 1; d[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 || i == 0 { break i; } } };
        put(b"+", &mut n);
        put(&d[at..], &mut n);
        put(b" older\n", &mut n);
    }
    n
}

pub(crate) unsafe fn bell_render_lane_text() {
    const ROW_W: usize = 20;
    let mut buf = [b' '; ROW_W * 3];
    let total = bell_ring_count();

    buf[0..11].copy_from_slice(b"BELL EVENTS");
    buf[12] = b'0' + ((total / 10) % 10) as u8;
    buf[13] = b'0' + (total % 10) as u8;

    // Latest event (newest write) — object/buffer ids, 2 digits each.
    if total > 0 {
        let idx = ((BELL_RING_WRITE_INDEX - 1) as usize) % BELL_RING_CAP;
        if let Some(ev) = BELL_EVENTS[idx] {
            let base = ROW_W;
            buf[base..base + 8].copy_from_slice(b"LAST OBJ");
            buf[base + 9] = b'0' + ((ev.object_id / 10) % 10) as u8;
            buf[base + 10] = b'0' + (ev.object_id % 10) as u8;
            buf[base + 12..base + 15].copy_from_slice(b"BUF");
            // buffer ids are QUIL_DYNAMIC_BUFFER_ID_BASE + obj — show low 2 digits.
            buf[base + 16] = b'0' + ((ev.buffer_id / 10) % 10) as u8;
            buf[base + 17] = b'0' + (ev.buffer_id % 10) as u8;
            let base2 = 2 * ROW_W;
            buf[base2..base2 + 4].copy_from_slice(b"ROW ");
            buf[base2 + 4] = b'0' + (BELL_SELECTED_ROW % 10);
        }
    } else {
        buf[ROW_W..ROW_W + 8].copy_from_slice(b"NO LINKS");
    }

    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SURFACE_ID_BELL_PLACEHOLDER, 0, 0);
    let mut history = [0u8; 512];
    let history_len = if NOTIFY_TOTAL > 0 { notify_history_text(&mut history) } else { 0 };
    let text: &[u8] = if history_len > 0 { &history[..history_len] } else { &buf };
    // The sound panel above the notifications.
    let mut all = [0u8; 1024];
    let panel = SOUND_PANEL.text(&mut all);
    let n = (panel + text.len()).min(all.len());
    all[panel..n].copy_from_slice(&text[..n - panel]);
    sex_pdx::serial_record!("[shell.sound.panel] {}", core::str::from_utf8(&all[..panel]).unwrap_or("?").replace('\n', " | "));
    let (_drawn, ok) = shell_draw_text(SURFACE_ID_BELL_PLACEHOLDER, &all[..n], 0x00E8FFFF);
    if history_len > 0 { sex_pdx::serial_record!("[shell.notify.history] count={} bytes={}", NOTIFY_TOTAL.min(NOTIFY_HISTORY), history_len); }
    static mut BELL_LANE_TEXT_BUDGET: u32 = 8;
    if BELL_LANE_TEXT_BUDGET > 0 {
        BELL_LANE_TEXT_BUDGET -= 1;
        serial_println!("[bell.lane.render.ok] total={} ok={}", total, ok as u8);
    }
}
