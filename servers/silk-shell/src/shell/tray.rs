// SPDX-License-Identifier: GPL-3.0-only
//! Tray, volume, brightness, media keys and the sound panel.
use crate::*;

/// A volume key: Bell keeps the volume and answers with the new state, which Shell
/// need not wait for. `step` 0 toggles mute.
pub(crate) unsafe fn volume_key(step:i8) {
    use sex_pdx::sound_mixer as mixer;
    let (action,a)=if step==0{(mixer::MUTE_MASTER,2)}else{(mixer::STEP_MASTER,step as i64 as u64)};
    let (status,_)=pdx_call(SLOT_BELL,mixer::OP_MIXER,action,a,0);
    if status==0{MEDIA_ASKS.push(media_keys::Ask::Volume);}
    sex_pdx::serial_record!("[shell.volume] step={} status={:#x}",step,status);
}
/// A microphone mute or gain key: Bell updates the mic state and answers with the
/// master state word, shown in the panel OSD. `step` 0 toggles mic mute.
/// A brightness key: the GPU's own backlight (Intel eDP: ACPI only asks a graphics
/// driver), and ACPI for panels the firmware drives itself.
pub(crate) unsafe fn brightness_key(up:bool) {
    sex_pdx::serial_record!("[shell.key.brightness] up={}",up as u8);
    let _=pdx_call(SLOT_DISPLAY,sex_pdx::power::OP_DISPLAY_BACKLIGHT,up as u64,0,0);
    let _=laptop_command(if up{Command::BrightnessUp}else{Command::BrightnessDown});
}
pub(crate) unsafe fn mic_volume_key(step:i8) {
    use sex_pdx::sound_mixer as mixer;
    let (action,a)=if step==0{(mixer::MUTE_MIC,2)}else{(mixer::STEP_MIC,step as i64 as u64)};
    let (status,_)=pdx_call(SLOT_BELL,mixer::OP_MIXER,action,a,0);
    if status==0{MEDIA_ASKS.push(media_keys::Ask::MicVolume);}
    sex_pdx::serial_record!("[shell.mic.volume] step={} status={:#x}",step,status);
}
/// Key repeat and Caps Lock as Ctrl from settings (repeat rate is per second).
pub unsafe fn keyboard_settings(delay_ms:u64,rate:u64,caps_as_ctrl:bool){
    KEY_REPEAT.configure(delay_ms,if rate==0{0}else{1000/rate});
    CAPS_AS_CTRL=caps_as_ctrl;
    sex_pdx::serial_record!("[shell.keyboard.settings] delay_ms={} interval_ms={} caps_as_ctrl={}",KEY_REPEAT.delay(),KEY_REPEAT.interval(),caps_as_ctrl as u8);
}
/// Asks Bell whether a program's sound plays; false if the request did not go out.
pub unsafe fn media_streaming_ask()->bool{
    let (status,_)=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::STREAMING,0,0);
    status==0
}
/// The volume from settings to Bell; false if Bell did not take the request.
pub unsafe fn volume_restore(volume:u8)->bool{
    if net_time_owed()||wifi_popover_glue::answer_owed()||TRAY_WIFI_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) < 5_000){return false}
    let (status,_)=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::SET_MASTER,volume.min(100) as u64,0);
    status==0&&MEDIA_ASKS.push(media_keys::Ask::Restore)
}
/// Mixer answers Shell asked for: what each is for, in Bell's answering order.
pub(crate) static mut MEDIA_ASKS:media_keys::Asks=media_keys::Asks::new();
/// A player key: Bell names the program it is for (the focused one if it plays).
pub(crate) unsafe fn player_key(code:u8){
    let focused=focused_program_participant().map_or(0,|p|p.subject.pd as u64);
    let (status,_)=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::LAST_PLAYER,focused,0);
    if status==0{MEDIA_ASKS.push(media_keys::Ask::Player(code));}
    sex_pdx::serial_input_record!(("[shell.media.key] payload=redacted"); ("[shell.media.key] code={:#x} focused={} status={:#x}",code,focused,status));
}
// ── Panel tray ───────────────────────────────────────────────────────────
// Network, volume and battery icons in the bar; their click opens quick
// settings (volume slider, mute, network, battery, keyboard layout) and the
// clock opens a month calendar. Layouts are shared with Display through
// sex_pdx::tray (host-tested); Bell and sexnet answer asynchronously.
pub(crate) static mut TRAY: sex_pdx::tray::Status = sex_pdx::tray::Status::UNKNOWN;
static mut TRAY_REFRESHED: Option<u64> = None;
/// When Shell last asked sexnet, and whether a look is due. The kernel keeps
/// one undelivered reply per PD, so Bell and sexnet are asked one after the other.
pub(crate) static mut TRAY_WIFI_ASKED: Option<u64> = None;
static mut TRAY_WIFI_DUE: bool = false;
/// A refused ask is tried again from this tick on (the main loop's tray look).
static mut TRAY_WIFI_RETRY: u64 = 0;
/// Wi-Fi answers lost in a row; after three the next 30 s look asks again.
static mut TRAY_WIFI_LOST: u8 = 0;
/// How long the idle Shell may sleep while a tray answer is owed or a Wi-Fi look is
/// due, or while program tray items or cards are up: nothing else may wake it, a lost
/// answer is only noticed by `tray_tick`, and an ended program's item by its poll.
pub unsafe fn tray_wake() -> Option<u64> {
    let now = sex_pdx::get_ticks();
    if let Some(t) = TRAY_WIFI_ASKED { return Some((t + 5_000).saturating_sub(now).clamp(1, 1_000)); }
    if TRAY_WIFI_DUE { return Some(TRAY_WIFI_RETRY.saturating_sub(now).clamp(1, 1_000)); }
    [tray_items_glue::wake(), weather_glue::wake(), layout_plugin_glue::wake(), wifi_popover_glue::wake(), space_slide_glue::wake(), hot_corners_glue::wake()].into_iter().flatten().min()
}
/// A volume or mute click made while another answer was owed to Shell: sent once that
/// answer is in. The kernel keeps one unread reply per domain, so a second answer
/// arriving before Shell reads the first is lost (and the tray would show the old state).
pub(crate) static mut TRAY_OWED_VOLUME: Option<u8> = None;
pub(crate) static mut TRAY_OWED_MUTE: bool = false;
/// Whether an answer from Bell or sexnet may still be on its way to Shell.
unsafe fn tray_answer_owed() -> bool {
    MEDIA_ASKS.pending() || wifi_popover_glue::answer_owed() || TRAY_WIFI_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) < 5_000) || net_time_owed()
}
/// sexnet still owes the answer to network time on/off (`config_watch`).
pub static mut NET_TIME_ASKED: Option<u64> = None;
pub unsafe fn net_time_owed() -> bool { NET_TIME_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) < 5_000) }
/// The kernel keeps one unread answer for Shell: Bell's and sexnet's must not overlap.
pub unsafe fn answer_owed() -> bool { tray_answer_owed() }
/// sexnet's answer to network time on/off.
pub(crate) unsafe fn net_time_receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != 1 || NET_TIME_ASKED.is_none() || msg.caller_pd != TRAY_SEXNET_PD || msg.arg0 >> 56 == sex_pdx::wifi_status::TAG >> 56 { return false; }
    NET_TIME_ASKED = None;
    sex_pdx::serial_record!("[shell.network_time.answer] ok={}", (msg.arg0 == sex_pdx::network_time::OK) as u8);
    tray_send_owed();
    true
}
/// Sends a waiting volume or mute click once nothing else is owed.
pub(crate) unsafe fn tray_send_owed() {
    if tray_answer_owed() { return; }
    let (action, a, ask) = if let Some(v) = TRAY_OWED_VOLUME.take() { (sex_pdx::sound_mixer::SET_MASTER, v as u64, media_keys::Ask::Tray) }
        else if core::mem::take(&mut TRAY_OWED_MUTE) { (sex_pdx::sound_mixer::MUTE_MASTER, 2, media_keys::Ask::Tray) }
        else if let Some(mic_mute) = meta_hub_glue::take_owed_mic_mute() { (sex_pdx::sound_mixer::MUTE_MIC, mic_mute as u64, media_keys::Ask::MicVolume) }
        else { return };
    if pdx_call(SLOT_BELL, sex_pdx::sound_mixer::OP_MIXER, action, a, 0).0 == 0 { MEDIA_ASKS.push(ask); }
    sex_pdx::serial_record!("[shell.tray.owed.sent] action={} arg={}", action, a);
}
/// sexnet's PD, which answers Wi-Fi state.
pub(crate) const TRAY_SEXNET_PD: u32 = 13;
pub(crate) unsafe fn tray_publish() {
    use sex_pdx::tray;
    let label = keyboard_layout::active_label();
    let (status, _) = pdx_call(SLOT_DISPLAY, tray::OP_TRAY, TRAY.wire(), tray::label_wire(label.as_bytes()), TRAY_VIEW.wire());
    sex_pdx::serial_record!("[shell.tray] menu={} offset={} volume={} muted={} battery={} wifi={} layout={} status={:#x}", TRAY_VIEW.wire() & 0xFF, TRAY_VIEW.month_offset, TRAY.volume, TRAY.muted as u8, TRAY.battery.map_or(-1, |b| b as i32), TRAY.wifi, label, status);
}
/// Asks Bell and sexnet again and reads the battery; answers republish.
pub(crate) unsafe fn tray_refresh() {
    use sex_pdx::sound_mixer as mixer;
    TRAY_REFRESHED = Some(sex_pdx::get_ticks());
    if let Ok(p) = sex_pdx::power::sensors() { TRAY.battery = p.battery_percent; TRAY.charging = p.charging; TRAY.on_ac = p.on_ac; }
    TRAY_WIFI_DUE = true; TRAY_WIFI_LOST = 0;
    // Bell first; its answer asks sexnet (tray_volume).
    if !MEDIA_ASKS.pending() && pdx_call(SLOT_BELL, mixer::OP_MIXER, mixer::STATE, 0, 0).0 == 0 { MEDIA_ASKS.push(media_keys::Ask::Tray); }
    else { tray_ask_wifi(); }
    tray_publish();
}
unsafe fn tray_ask_wifi() {
    let now = sex_pdx::get_ticks();
    if !TRAY_WIFI_DUE || now < TRAY_WIFI_RETRY || MEDIA_ASKS.pending() || wifi_popover_glue::answer_owed() || net_time_owed() || TRAY_WIFI_ASKED.is_some_and(|t| now.saturating_sub(t) < 5_000) { return; }
    TRAY_WIFI_DUE = false;
    let status = pdx_call(sex_pdx::SLOT_NET, sex_pdx::wifi_status::OP, sex_pdx::wifi_status::STATE, 0, 0).0;
    TRAY_WIFI_ASKED = (status == 0).then_some(now);
    // Refused (sexnet not taking calls yet): still due, asked again shortly
    // rather than at the next 30 s look.
    if status != 0 { TRAY_WIFI_LOST = TRAY_WIFI_LOST.saturating_add(1); TRAY_WIFI_DUE = TRAY_WIFI_LOST < 3; TRAY_WIFI_RETRY = now + 500; sex_pdx::serial_record!("[shell.tray.wifi.retry] status={:#x} count={}", status, TRAY_WIFI_LOST); }
}
/// Every 30 s, and every 2 s while a tray menu shows.
pub(crate) unsafe fn tray_tick() {
    let lost = MEDIA_ASKS.expire(sex_pdx::get_ticks());
    if lost != 0 { sex_pdx::serial_record!("[shell.media.lost] asks={}", lost); }
    // Another answer filled Shell's one reply slot and sexnet's was dropped: ask again
    // now rather than at the next 30 s look.
    if TRAY_WIFI_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) >= 5_000) {
        TRAY_WIFI_ASKED = None; TRAY_WIFI_LOST = TRAY_WIFI_LOST.saturating_add(1); TRAY_WIFI_DUE = TRAY_WIFI_LOST < 3;
        sex_pdx::serial_record!("[shell.tray.wifi.lost] count={}", TRAY_WIFI_LOST);
        tray_ask_wifi();
    }
    // A look put off while Bell or network time owed Shell an answer, or refused.
    if TRAY_WIFI_DUE { tray_ask_wifi(); }
    // The first look waits for boot to settle (Bell, sexnet and the bar up).
    if TRAY_REFRESHED.is_none() && sex_pdx::get_ticks() < 8_000 { return; }
    tray_send_owed();
    let every = if TRAY_VIEW.menu == sex_pdx::tray::Menu::None { 30_000 } else { 2_000 };
    if TRAY_REFRESHED.map_or(true, |t| sex_pdx::get_ticks().saturating_sub(t) >= every) { tray_refresh(); }
}
unsafe fn tray_volume(word: u64) {
    use sex_pdx::sound_mixer as mixer;
    // A click still waiting to go to Bell keeps what it shows.
    if TRAY_OWED_VOLUME.is_none() { TRAY.volume = mixer::state_volume(word).min(100); }
    if !TRAY_OWED_MUTE { TRAY.muted = mixer::state_muted(word); }
    TRAY.sound = true;
    meta_hub_glue::sync_mixer_word(word);
    tray_publish();
    tray_send_owed();
    tray_ask_wifi();
}
pub(crate) unsafe fn tray_receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != 1 || TRAY_WIFI_ASKED.is_none() || msg.caller_pd != TRAY_SEXNET_PD || msg.arg0 >> 56 != sex_pdx::wifi_status::TAG >> 56 { return false; }
    TRAY_WIFI_ASKED = None; TRAY_WIFI_LOST = 0;
    TRAY.wifi = sex_pdx::wifi_status::State::of(msg.arg0).phase;
    tray_publish();
    tray_send_owed();
    true
}
/// Opens (or closes) a tray menu on its OS panel surface, closing the other one.
pub(crate) unsafe fn tray_toggle(menu: sex_pdx::tray::Menu) {
    use sex_pdx::tray::{self, Menu};
    silkbar_menus_glue::close("tray");
    let (w, bar, s) = (desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale() as usize);
    let rect = match menu {
        Menu::Quick => tray::Quick::new(w, bar, s).map(|q| q.panel),
        Menu::Calendar => tray::Calendar::new(w, bar, s).map(|c| c.panel),
        Menu::None => None,
    };
    let other_open = match menu { Menu::Quick => CLOCK_ACTIVE, _ => STATUS_ACTIVE };
    if other_open { tray_close(); }
    let Some((x, y, pw, ph)) = rect else { return };
    let (x, y, pw, ph) = (x as u32, y as u32, pw as u32, ph as u32);
    match menu {
        Menu::Quick => { toggle_os_panel(&mut STATUS_ACTIVE, PanelKind::Status, SURFACE_ID_STATUS, "status", x, y, pw, ph); }
        _ => { toggle_os_panel(&mut CLOCK_ACTIVE, PanelKind::Clock, SURFACE_ID_CLOCK, "clock", x, y, pw, ph); }
    }
    let open = if menu == Menu::Quick { STATUS_ACTIVE } else { CLOCK_ACTIVE };
    TRAY_VIEW = tray::View { menu: if open { menu } else { Menu::None }, month_offset: 0 };
    if open { tray_refresh(); } else { tray_publish(); }
}
pub(crate) unsafe fn tray_close() {
    if STATUS_ACTIVE { toggle_os_panel(&mut STATUS_ACTIVE, PanelKind::Status, SURFACE_ID_STATUS, "status", 0, 0, 0, 0); }
    if CLOCK_ACTIVE { toggle_os_panel(&mut CLOCK_ACTIVE, PanelKind::Clock, SURFACE_ID_CLOCK, "clock", 0, 0, 0, 0); }
    TRAY_VIEW = sex_pdx::tray::View::default();
    tray_publish();
}
/// A click below the bar while a tray menu shows.
pub(crate) unsafe fn tray_click(px: i32, py: i32) {
    use sex_pdx::tray::{self, CalendarHit, Menu, QuickHit};
    use sex_pdx::sound_mixer as mixer;
    let (w, bar, s) = (desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale() as usize);
    let (x, y) = (px.max(0) as usize, py.max(0) as usize);
    match TRAY_VIEW.menu {
        Menu::Quick => {
            let Some(q) = tray::Quick::new(w, bar, s) else { return tray_close() };
            let hit = q.hit(x, y);
            sex_pdx::serial_record!("[shell.tray.click] menu=quick hit={:?}", hit);
            let ask = match hit {
                QuickHit::Volume(v) => Some((mixer::SET_MASTER, v as u64)),
                QuickHit::Mute => Some((mixer::MUTE_MASTER, 2)),
                QuickHit::Layout => { let (label, _) = keyboard_layout::next(); sex_pdx::serial_record!("[shell.tray.layout] label={}", label); tray_publish(); None }
                QuickHit::Outside => { tray_close(); None }
                _ => None,
            };
            if let Some((action, a)) = ask {
                // Show the choice at once; Bell's answer confirms it.
                if action == mixer::SET_MASTER { TRAY.volume = a as u8; } else { TRAY.muted = !TRAY.muted; }
                // The latest volume wins; two mute clicks while waiting undo each other.
                if action == mixer::SET_MASTER { TRAY_OWED_VOLUME = Some(a as u8); } else { TRAY_OWED_MUTE = !TRAY_OWED_MUTE; }
                tray_send_owed();
                tray_publish();
            }
        }
        Menu::Calendar => {
            let Some(c) = tray::Calendar::new(w, bar, s) else { return tray_close() };
            let hit = c.hit(x, y);
            sex_pdx::serial_record!("[shell.tray.click] menu=calendar hit={:?}", hit);
            let offset = TRAY_VIEW.month_offset;
            TRAY_VIEW.month_offset = match hit {
                CalendarHit::Prev => offset.saturating_sub(1),
                CalendarHit::Next => offset.saturating_add(1),
                CalendarHit::Today => 0,
                CalendarHit::Outside => return tray_close(),
                CalendarHit::Inside => return,
            };
            tray_publish();
        }
        Menu::None => {}
    }
}
/// Escape closes an open tray menu.
pub(crate) unsafe fn tray_key(code: u8, value: u64) -> bool {
    if TRAY_VIEW.menu == sex_pdx::tray::Menu::None || code != 0x01 { return false; }
    if value == 1 { tray_close(); }
    true
}
/// Bell's answer to a volume key (shown in the panel) or a player key (delivered).
pub(crate) unsafe fn media_keys_receive(msg:&sex_pdx::PdxMessage)->bool{
    // The idle policy's question carries its own tag: never one of the asks in order.
    if msg.type_id==1&&msg.caller_pd==NOTIFY_BELL_PD&&sex_pdx::sound_mixer::is_streaming_reply(msg.arg0){lock::media_answer(msg.arg0&1!=0);return true}
    if msg.type_id!=1||msg.caller_pd!=NOTIFY_BELL_PD||!media_keys::is_mixer_answer(msg.arg0)||!MEDIA_ASKS.pending(){return false}
    let word=msg.arg0;
    match MEDIA_ASKS.pop(){
        // An answer from before a change still waiting is not what the person chose.
        Some(media_keys::Ask::Tray) if !media_keys::refused(word)=>tray_volume(word),
        Some(media_keys::Ask::Volume) if !media_keys::refused(word)=>{
            tray_volume(word);
            let mut text=[0u8;48];let n=media_keys::osd_text(word,&mut text);
            let shown=notify_panel(&text[..n]);
            if shown{NOTIFY_NOTICE_UNTIL=sex_pdx::get_ticks()+media_keys::OSD_TICKS;}
            sex_pdx::serial_record!("[shell.osd] text={} shown={}",core::str::from_utf8(&text[..n]).unwrap_or("?"),shown as u8);
            // Kept in settings, so the volume lasts across restarts.
            config_watch::changed_here(sex_config::id::VOLUME,sex_pdx::sound_mixer::state_volume(word) as i32);
        }
        Some(media_keys::Ask::MicVolume) if !media_keys::refused(word)=>{
            meta_hub_glue::sync_mixer_word(word);
            let mut text=[0u8;48];let n=media_keys::mic_osd_text(word,&mut text);
            let shown=notify_panel(&text[..n]);
            if shown{NOTIFY_NOTICE_UNTIL=sex_pdx::get_ticks()+media_keys::OSD_TICKS;}
            sex_pdx::serial_record!("[shell.osd] text={} shown={}",core::str::from_utf8(&text[..n]).unwrap_or("?"),shown as u8);
        }
        Some(media_keys::Ask::Player(code)) if !media_keys::refused(word)=>{
            let pd=media_keys::stream_pd(word);
            let to=APP_CUSTODY.iter().flatten().find(|e|e.target==pd&&!e.dead&&!e.retired).map(|e|e.surface).and_then(|sid|program_participant(sid));
            let sent=to.is_some_and(|d|APP_INPUT.push(app_input::Item{destination:d,input:app_input::Input::Key(sex_pdx::app_key::Key::new(code,false,false))}));
            if sent{app_input_poll();}
            sex_pdx::serial_record!("[shell.media.route] code={:#x} pd={} sent={}",code,pd,sent as u8);
        }
        Some(ask@(media_keys::Ask::Master|media_keys::Ask::Row(_)))=>{
            if matches!(ask, media_keys::Ask::Master) { meta_hub_glue::sync_mixer_word(word); }
            SOUND_PANEL.answer(ask,word);
            // The whole refresh is in: show it.
            if !MEDIA_ASKS.pending()&&SOUND_PANEL_NEXT.is_none()&&bell_frame_id().is_some(){bell_render_lane_text();}
        }
        Some(media_keys::Ask::Restore) if !media_keys::refused(word)=>{}
        ask=>sex_pdx::serial_record!("[shell.media.refused] ask={:?}",ask),
    }
    tray_send_owed();
    true
}

/// The next of the panel's asks (0 the master, then each row): Bell keeps one answer
/// waiting for Shell, so they go one at a time, from the main loop.
static mut SOUND_PANEL_NEXT:Option<u8>=None;
pub(crate) unsafe fn sound_panel_refresh(){SOUND_PANEL_NEXT=Some(0);sound_panel_poll();}
pub(crate) unsafe fn sound_panel_poll(){
    use sex_pdx::sound_mixer as mixer;
    let Some(n)=SOUND_PANEL_NEXT else{return};
    if MEDIA_ASKS.pending(){return}
    let (ask,action,a)=if n==0{(media_keys::Ask::Master,mixer::STATE,0)}else{(media_keys::Ask::Row(n-1),mixer::STREAM,(n-1) as u64)};
    if pdx_call(SLOT_BELL,mixer::OP_MIXER,action,a,0).0!=0{return}
    MEDIA_ASKS.push(ask);
    SOUND_PANEL_NEXT=if (n as usize)<media_keys::ROWS{Some(n+1)}else{None};
}
/// A key while the notifications window has the focus; true when the panel took it.
pub(crate) unsafe fn sound_panel_key(code:u8,value:u64)->bool{
    if value==0{return matches!(code,0x48|0x50|0x4B|0x4D|0x32);}
    let (handled,change)=SOUND_PANEL.key(code);
    if let Some((row,b))=change{
        let status=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::SET_STREAM,row as u64,b).0;
        if status==0{MEDIA_ASKS.push(media_keys::Ask::Row(row));}
        sex_pdx::serial_record!("[shell.sound.panel.set] row={} volume={} muted={} status={:#x}",row,b&0xFF,(b>>8)&1,status);
    }else if handled&&bell_frame_id().is_some(){bell_render_lane_text();}
    handled
}
