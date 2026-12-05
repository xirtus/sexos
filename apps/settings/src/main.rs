// SPDX-License-Identifier: GPL-3.0-only
//! Settings: one place for every setting SexOS keeps (`sex-config`).
//!
//! Pages are the schema's sections; typing searches every setting by name. Left and
//! Right change the chosen value and Files saves it at once; the Shell and other
//! parts of the system pick the change up from Files. Files lets this program, run
//! from `/data/settings`, change settings; any other program may only read them.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

mod about;
mod candy_gui;
mod facts;
mod l10n;
mod grants;
mod lang_packs;
mod model;
mod setup;
mod updates;
mod wink;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use candy_gui::{Glyphs, GuiState, SidebarView, UiAction, UpdatesField, SIDEBAR_ITEMS};
use model::{Change, Model};
use sex_app::settings;
use sex_app::{Event, Nav, Window};
use sex_config::{id, Config, KEYS};
use sex_pdx::app_pointer::Kind as PointerKind;
use sex_pdx::package as pkg;

const _: () = assert!(grants::GRANTS[0].0 == pkg::NETWORK && grants::GRANTS[1].0 == pkg::MICROPHONE && grants::MACHINE == pkg::MACHINE);

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[settings.fatal] {}", info);
    sex_pdx::task_finish(1);
}

const TAB: u8 = 0x0F;
const ESC: u8 = 0x01;
const ENTER: u8 = 0x1C;
const BACKSPACE: u8 = 0x0E;
const KEY_A: u8 = 0x1E;
const KEY_P: u8 = 0x19;
const KEY_V: u8 = 0x2F;
const PAGE_UP: u8 = 0x49;
const PAGE_DOWN: u8 = 0x51;

/// Every value as Files holds it now (defaults for any it cannot answer).
fn load() -> (Config, u64) {
    let mut values = Config::new();
    let generation = settings::generation().unwrap_or(0);
    let mut failed = 0;
    for k in KEYS.iter() {
        match settings::get(k.id) { Ok(v) => { let _ = values.set(k.id, v); } Err(_) => failed += 1 }
    }
    sex_pdx::serial_record!("[settings.load] generation={} failed={} night={}", generation, failed, values.value(sex_config::id::NIGHT_LIGHT));
    (values, generation)
}

/// The Privacy page's program rows, from Files. Files lets this program, and no other,
/// list grants and change the person's answers (`sex_pdx::package`).
fn load_grants(window: &mut Window, m: &mut Model, gui: &mut GuiState, rows: &mut [grants::Row; grants::ROWS_MAX]) -> usize {
    let (status, report) = sex_app::files::package(window, pkg::GRANTS, b"", 0);
    let n = if status == sex_pdx::fs::OK { grants::parse(&report, rows) } else { 0 };
    let defaults = [m.values.value(sex_config::id::FIRST_RUN_NETWORK), m.values.value(sex_config::id::FIRST_RUN_MICROPHONE)];
    let mut text = [0u8; model::EXTRA_MAX];
    let k = grants::render(&rows[..n], defaults, &mut text);
    m.set_extra(&text[..k], n);
    gui.set_grants(&rows[..n]);
    sex_pdx::serial_record!("[settings.grants] status={} rows={}", status, n);
    n
}

/// Left (take away) or Right (give) on a program row: the person's answer, to Files.
fn change_grant(window: &mut Window, m: &mut Model, row: &grants::Row, allow: bool) {
    let (status, _) = sex_app::files::package(window, pkg::CONSENT, row.program(), grants::consent(row, allow));
    let program = core::str::from_utf8(row.program()).unwrap_or("?");
    sex_pdx::serial_record!("[settings.grant] program={} grant={} allow={} status={}", program, row.word(), allow as u8, status);
    m.say(if status != sex_pdx::fs::OK { "Files did not take the change." } else if allow { "Allowed from its next run." } else { "Taken away from its next run." });
}

fn collect_kernel_facts() -> about::Facts {
    use sex_pdx::{mesh_stats as ms, system_stats as ss};
    let overview = ss::overview();
    let memory = ms::memory();
    let kernel = ss::kernel();
    let mut domains = 0;
    let mut at = 0;
    while let Some(pd) = ss::next(at) { if pd <= at || domains >= 4096 { break; } domains += 1; at = pd; }
    about::Facts {
        cores: overview.map(|o| o.cores),
        program_limit: memory.map(|x| x.limit_pages),
        program_lent: memory.map(|x| x.lent_pages),
        free_frames: kernel.map(|k| k.free_frames),
        kernel_heap: kernel.map(|k| k.heap_used),
        domains,
        uptime_s: sex_pdx::get_ticks() / 1000,
    }
}

/// The Updates, Storage or About page's lines: Files' facts (`sex_pdx::facts`, answered
/// to this program alone), and on About the kernel's numbers first. True while Files is
/// still hashing the boot image, a step per request: ask again soon.
fn load_info(window: &mut Window, m: &mut Model, gui: &mut GuiState, page: &str) -> bool {
    use sex_pdx::facts as f;
    let (topic, render): (u64, fn(&[u8], &mut [u8]) -> usize) = match page {
        "updates" => (f::UPDATES, facts::updates),
        "storage" => (f::STORAGE, facts::storage),
        _ => (f::ABOUT, facts::about),
    };
    let mut data = [0u8; 2048];
    let got = sex_app::files::facts(window, topic, &mut data);
    let data = match got { Ok(n) => &data[..n], Err(_) => &[][..] };
    if topic == f::UPDATES {
        gui.updates.local_version = updates::parse_local_version(data);
        if !gui.updates.config_loaded {
            load_dotfiles_config(window, gui);
        }
    }
    let mut text = [0u8; model::INFO_MAX];
    let mut n = if topic == f::ABOUT {
        let k = collect_kernel_facts();
        gui.about.update_about(k, data);
        if gui.about.fs_health_len == 0 {
            let mut sbuf = [0u8; 1024];
            if let Ok(sn) = sex_app::files::facts(window, f::STORAGE, &mut sbuf) {
                gui.about.update_storage(&sbuf[..sn]);
            }
        }
        about_lines(&k, &mut text)
    } else {
        0
    };
    if topic == f::UPDATES {
        gui.about.update_about(gui.about.kernel, data);
    } else if topic == f::STORAGE {
        gui.about.update_storage(data);
    }
    n += render(data, &mut text[n..]);
    m.set_info(&text[..n]);
    let word = |k| facts::field(data, k).and_then(|v| core::str::from_utf8(v).ok()).unwrap_or("-");
    sex_pdx::serial_record!("[settings.facts] page={} status={} slot={} version={} filesystem={} health={} image={}", page, got.err().unwrap_or(0), word("slot"), word("version"), word("filesystem"), word("health"), word("image"));
    facts::hashing(data)
}

/// Bounded HTTP/HTTPS GET following up to `updates::MAX_REDIRECTS` redirects via `sex_app::net::request`.
fn http_get_bounded(
    window: &mut Window,
    initial_url: &str,
    bearer: Option<&str>,
    max_bytes: usize,
) -> Result<(u16, Vec<u8>), &'static str> {
    let mut url = initial_url.to_string();
    let auth_header: Option<String> = bearer
        .filter(|t| !t.is_empty())
        .map(|t| format!("Bearer {}", t));

    for hop in 0..=updates::MAX_REDIRECTS {
        let send_auth = auth_header.is_some()
            && (hop == 0 || url.starts_with("https://raw.githubusercontent.com/"));
        let hdr_with_auth: [(&str, &str); 2];
        let hdr_plain: [(&str, &str); 1] = [("Accept", "*/*")];
        let headers: &[(&str, &str)] = if send_auth {
            let auth = auth_header.as_deref().unwrap_or("");
            hdr_with_auth = [("Accept", "*/*"), ("Authorization", auth)];
            &hdr_with_auth
        } else {
            &hdr_plain
        };
        let req = sex_fetch::Request {
            method: "GET",
            url: &url,
            headers,
            body: &[],
            trusted_origin: false,
            referrer: None,
        };
        let resp = match sex_app::net::request(window, &req, None, max_bytes) {
            Ok(r) => r,
            Err(sex_app::net::Error::TooLarge) => return Err("response exceeds size limit"),
            Err(sex_app::net::Error::NotAllowed) => return Err("network permission denied (+net)"),
            Err(sex_app::net::Error::Offline) => return Err("offline (no network)"),
            Err(sex_app::net::Error::Address) => return Err("invalid URL or host"),
            Err(_) => return Err("network request failed"),
        };
        if resp.head.is_redirect() {
            let loc = resp.head.get("location").unwrap_or("");
            match sex_fetch::join(&url, loc) {
                Some(next) => {
                    url = next;
                    continue;
                }
                None => return Err("invalid redirect URL"),
            }
        }
        return Ok((resp.head.status, resp.body));
    }
    Err("too many redirects")
}

/// Loads Tatami's local dotfiles config from `/data/tatami/dotfiles.conf` (confined `dotfiles.conf` first).
fn load_dotfiles_config(window: &mut Window, gui: &mut GuiState) {
    let mut buf = [0u8; 512];
    for path in updates::DOTFILES_CONF_PATHS {
        if let Ok(n) = sex_app::files::read(window, path.as_bytes(), &mut buf) {
            gui.updates.config = updates::DotfilesConfig::parse(&buf[..n]);
            gui.updates.config_loaded = true;
            sex_pdx::serial_record!(
                "[settings.dotfiles.load] path={} repo={} branch={} has_token={} auto_sync={}",
                path,
                gui.updates.config.repo_str(),
                gui.updates.config.branch_str(),
                (gui.updates.config.token_len > 0) as u8,
                gui.updates.config.auto_sync as u8
            );
            return;
        }
    }
    gui.updates.config_loaded = true;
}

/// Saves Tatami's local dotfiles config to confined `dotfiles.conf` (`/data/tatami/dotfiles.conf`).
fn save_dotfiles_config(window: &mut Window, gui: &mut GuiState, m: &mut Model) -> bool {
    let mut buf = [0u8; 512];
    let n = gui.updates.config.serialize(&mut buf);
    for (idx, path) in updates::DOTFILES_CONF_PATHS.iter().enumerate() {
        if idx == 2 {
            let _ = sex_app::files::mkdir(window, b"/data");
            let _ = sex_app::files::mkdir(window, b"/data/tatami");
        }
        if sex_app::files::write(window, path.as_bytes(), &buf[..n]).is_ok() {
            let _ = sex_app::files::sync(window);
            gui.updates.set_dotfiles_status(b"Saved config to /data/tatami/dotfiles.conf");
            sex_pdx::serial_record!(
                "[settings.dotfiles.save] path={} repo={} branch={} has_token={} auto_sync={}",
                path,
                gui.updates.config.repo_str(),
                gui.updates.config.branch_str(),
                (gui.updates.config.token_len > 0) as u8,
                gui.updates.config.auto_sync as u8
            );
            m.say("Dotfiles configuration saved.");
            return true;
        }
    }
    gui.updates.set_dotfiles_status(b"Could not save dotfiles.conf (disk read-only?)");
    m.say("Could not save dotfiles.conf.");
    false
}

/// Fetches `sexos-update.txt` from the configured release feed URL and compares against local version.
fn check_system_update(window: &mut Window, gui: &mut GuiState, m: &mut Model) {
    let _ = load_info(window, m, gui, "updates");
    let mut url_buf = [0u8; 256];
    let Some(url_len) = updates::build_update_index_url(gui.updates.config.feed_url_str(), &mut url_buf) else {
        gui.updates.update_result = updates::UpdateCheckResult::Error;
        gui.updates.set_system_status(b"Invalid release feed URL (must start with https:// or http://).");
        m.say("Invalid release feed URL.");
        return;
    };
    let url = core::str::from_utf8(&url_buf[..url_len]).unwrap_or("");
    gui.updates.set_system_status(b"Checking for SexOS updates...");
    m.say("Checking for SexOS updates...");
    show(window, m, gui);

    match http_get_bounded(window, url, None, updates::UPDATE_INDEX_MAX_BYTES) {
        Ok((200, body)) => {
            if let Some(index) = updates::parse_update_index(&body) {
                let local = gui.updates.local_version.unwrap_or(0);
                let result = updates::compare_update(local, index);
                gui.updates.update_result = result;
                gui.updates.system_checked = true;
                let mut banner = [0u8; 96];
                let blen = updates::format_update_banner(result, &mut banner);
                gui.updates.set_system_status(&banner[..blen]);
                sex_pdx::serial_record!(
                    "[settings.updates.check] local={} remote={} bytes={}",
                    local,
                    index.version,
                    index.bytes
                );
                m.say(core::str::from_utf8(&banner[..blen]).unwrap_or("Update check complete."));
            } else {
                gui.updates.update_result = updates::UpdateCheckResult::Error;
                gui.updates.set_system_status(b"Update check failed: invalid sexos-update.txt format.");
                m.say("Invalid sexos-update.txt response.");
            }
        }
        Ok((status, _)) => {
            gui.updates.update_result = updates::UpdateCheckResult::Error;
            let msg = format!("Update check failed: HTTP {}", status);
            gui.updates.set_system_status(msg.as_bytes());
            sex_pdx::serial_record!("[settings.updates.check] http_status={}", status);
            m.say("Update check failed.");
        }
        Err(why) => {
            gui.updates.update_result = updates::UpdateCheckResult::Error;
            let msg = format!("Update check failed: {}", why);
            gui.updates.set_system_status(msg.as_bytes());
            sex_pdx::serial_record!("[settings.updates.check] error={}", why);
            m.say("Update check failed.");
        }
    }
}

/// Launches Spindle (with network) to run the signed A/B system update, or guides the user cleanly.
fn install_system_update(gui: &mut GuiState, m: &mut Model) {
    let custom_feed = gui.updates.config.feed_url_len > 0
        && gui.updates.config.feed_url_str() != updates::DEFAULT_FEED_URL;
    match sex_app::launch::run(b"spindle", b"", true, 1) {
        Ok(()) => {
            if custom_feed {
                let msg = format!("Spindle launched - run: update {}", gui.updates.config.feed_url_str());
                gui.updates.set_system_status(msg.as_bytes());
            } else {
                gui.updates.set_system_status(b"Spindle launched! Run 'update' to graft the new SexOS release.");
            }
            sex_pdx::serial_record!("[settings.updates.install] launched=spindle");
            m.say("Spindle launched for SexOS update.");
        }
        Err(_) => {
            if custom_feed {
                let msg = format!("Open Spindle (Super+Enter) & run: update {}", gui.updates.config.feed_url_str());
                gui.updates.set_system_status(msg.as_bytes());
            } else {
                gui.updates.set_system_status(b"Open Spindle (Super+Enter) and run: update");
            }
            sex_pdx::serial_record!("[settings.updates.install] launched=guide");
            m.say("Open Spindle (Super+Enter) and run 'update'.");
        }
    }
}

/// Syncs known dotfiles from `https://raw.githubusercontent.com/<owner>/<repo>/<branch>/<path>`.
fn sync_dotfiles_now(window: &mut Window, gui: &mut GuiState, m: &mut Model) {
    if !gui.updates.config.has_valid_repo() {
        gui.updates.set_dotfiles_status(b"Enter a valid GitHub repo (owner/repo) first.");
        m.say("Enter a valid owner/repo first.");
        return;
    }

    let repo = gui.updates.config.repo_str().to_string();
    let branch = gui.updates.config.branch_str().to_string();
    let token = gui.updates.config.token_str().to_string();
    let bearer = if token.is_empty() { None } else { Some(token.as_str()) };

    gui.updates.set_dotfiles_status(b"Syncing dotfiles from GitHub...");
    m.say("Syncing dotfiles...");
    show(window, m, gui);

    let mut synced = 0usize;
    let mut missing = 0usize;
    let mut write_errors = 0usize;

    for target in updates::DOTFILES_TARGETS {
        let mut url_buf = [0u8; 256];
        let Some(url_len) = updates::build_raw_github_url(&repo, &branch, target.remote_path, &mut url_buf) else {
            continue;
        };
        let url = core::str::from_utf8(&url_buf[..url_len]).unwrap_or("");
        match http_get_bounded(window, url, bearer, updates::DOTFILE_MAX_BYTES) {
            Ok((200, body)) => {
                let mut wrote = false;
                for (idx, path) in target.local_paths.iter().enumerate() {
                    if idx == 1 {
                        let _ = sex_app::files::mkdir(window, b"/data");
                        if let Some(dir) = target.mkdir_dir {
                            let _ = sex_app::files::mkdir(window, dir.as_bytes());
                        }
                    }
                    if sex_app::files::write(window, path.as_bytes(), &body).is_ok() {
                        let _ = sex_app::files::sync(window);
                        wrote = true;
                        break;
                    }
                }
                if wrote {
                    synced += 1;
                } else {
                    write_errors += 1;
                }
            }
            Ok((404, _)) => {
                missing += 1;
            }
            Ok((status @ (401 | 403), _)) => {
                let msg = format!("Auth failed (HTTP {}) - check GitHub token.", status);
                gui.updates.set_dotfiles_status(msg.as_bytes());
                gui.updates.dotfiles_synced = false;
                sex_pdx::serial_record!("[settings.dotfiles.sync] repo={} auth_error={}", repo, status);
                m.say("Dotfiles auth failed (check token).");
                return;
            }
            Ok((status, _)) => {
                let msg = format!("Dotfiles sync failed: HTTP {}", status);
                gui.updates.set_dotfiles_status(msg.as_bytes());
                gui.updates.dotfiles_synced = false;
                sex_pdx::serial_record!("[settings.dotfiles.sync] repo={} http_status={}", repo, status);
                m.say("Dotfiles sync failed.");
                return;
            }
            Err(why) => {
                let msg = format!("Dotfiles sync failed: {}", why);
                gui.updates.set_dotfiles_status(msg.as_bytes());
                gui.updates.dotfiles_synced = false;
                sex_pdx::serial_record!("[settings.dotfiles.sync] repo={} error={}", repo, why);
                m.say("Dotfiles sync failed.");
                return;
            }
        }
    }

    if write_errors > 0 && synced == 0 {
        gui.updates.dotfiles_synced = false;
        gui.updates.set_dotfiles_status(b"Fetched dotfiles but could not write to /data.");
        m.say("Could not write synced dotfiles to /data.");
    } else {
        let mut msg_buf = [0u8; 96];
        let mlen = updates::format_synced_status(synced, &repo, &mut msg_buf);
        gui.updates.dotfiles_synced = synced > 0;
        gui.updates.set_dotfiles_status(&msg_buf[..mlen]);
        m.say(core::str::from_utf8(&msg_buf[..mlen]).unwrap_or("Dotfiles synced."));
    }
    sex_pdx::serial_record!(
        "[settings.dotfiles.sync] repo={} synced={} missing={} write_errors={}",
        repo,
        synced,
        missing,
        write_errors
    );
}

/// The About page's lines from the kernel's numbers (syscall 87); returns their length.
fn about_lines(k: &about::Facts, text: &mut [u8]) -> usize {
    sex_pdx::serial_record!("[settings.about] cores={} domains={} limit_pages={}", k.cores.unwrap_or(0), k.domains, k.program_limit.unwrap_or(0));
    about::render(k, env!("CARGO_PKG_VERSION"), text)
}

/// Queries `sexfiles` for the raw GPT partition table (`INSTALL_LIST | INSTALL_LIST_RAW`).
fn refresh_install_parts(window: &mut Window, gui: &mut GuiState, m: &mut Model) {
    let mut raw = [0u8; 2048];
    let flags = sex_pdx::fs::INSTALL_LIST | sex_pdx::fs::INSTALL_LIST_RAW;
    match sex_app::files::install(window, b"", 0, flags, &mut raw) {
        Ok(n) => {
            gui.install.parse_raw(&raw[..n]);
            sex_pdx::serial_record!("[settings.install.list] parts={} total_sectors={}", gui.install.part_count, gui.install.total_sectors);
            m.say("Disk partition table refreshed.");
        }
        Err(e) => {
            gui.install.loaded = true;
            gui.install.set_report(b"Unable to read disk partitions from Files.");
            sex_pdx::serial_record!("[settings.install.list] error={}", e);
            m.say("Could not read disk partition table.");
        }
    }
}

/// Dispatches a dry-run (`go = false`) or atomic (`go = true`) install request to `sexfiles`.
fn run_install_action(window: &mut Window, gui: &mut GuiState, m: &mut Model, go: bool) {
    let Some(row) = gui.install.selected_row().copied() else {
        m.say("Select a replaceable partition or Free Space first.");
        return;
    };
    let (offset, mut flags) = if row.kind == candy_gui::DiskPartKind::FreeSpace {
        (0u64, 0u64)
    } else {
        (row.part_num as u64, sex_pdx::fs::INSTALL_REPLACE)
    };
    if go {
        flags |= sex_pdx::fs::INSTALL_GO;
        m.say("Grafting SexOS... Do not power off.");
        show(window, m, gui);
    }
    let mut out = [0u8; 2048];
    match sex_app::files::install(window, b"", offset, flags, &mut out) {
        Ok(n) => {
            gui.install.set_report(&out[..n]);
            gui.install.plan_ready = !go;
            sex_pdx::serial_record!("[settings.install.run] go={} part={} bytes={}", go as u8, offset, n);
            m.say(if go { "Graft completed. Reboot to start SexOS." } else { "Dry-run plan ready. Nothing written yet." });
        }
        Err(e) => {
            gui.install.set_report(b"Graft request was refused by Files.");
            sex_pdx::serial_record!("[settings.install.run] go={} part={} error={}", go as u8, offset, e);
            m.say("Graft request failed.");
        }
    }
}

/// Bounded-timeout `sexnet` Wi-Fi status RPC (`sex_pdx::wifi_status`).
fn wifi_rpc(action: u64, a: u64, b: u64) -> Option<u64> {
    use sex_pdx::wifi_status as ws;
    sex_pdx::pdx_call_checked(sex_pdx::SLOT_NET, ws::OP, action, a, b).ok()?;
    let began = sex_pdx::get_ticks();
    while sex_pdx::get_ticks().saturating_sub(began) < 350 {
        if let Some(msg) = sex_pdx::pdx_try_listen_raw(0) {
            if msg.type_id == 1 && msg.caller_pd == 13 && ws::is_reply(msg.arg0) {
                return Some(msg.arg0);
            }
        } else {
            sex_pdx::sys_yield();
        }
    }
    None
}

/// Loads `/data/wifi.conf` (shared with Spindle) into `gui.wifi`.
fn load_wifi_conf(window: &mut Window, gui: &mut GuiState) {
    let mut buf = [0u8; candy_gui::WIFI_CONF_MAX];
    match sex_app::files::read(window, candy_gui::WIFI_CONF_PATH, &mut buf) {
        Ok(n) => {
            gui.wifi.parse_wifi_conf(&buf[..n]);
            sex_pdx::serial_record!("[settings.wifi.load] known={} bytes={}", gui.wifi.known_count, n);
        }
        Err(_) => {
            gui.wifi.known_count = 0;
            gui.wifi.loaded = true;
        }
    }
}

/// Persists `gui.wifi.known` to `/data/wifi.conf` in the multi-network format shared with Spindle.
fn save_wifi_conf(window: &mut Window, gui: &GuiState, m: &mut Model) -> bool {
    let _ = sex_app::files::mkdir(window, b"/data");
    let mut buf = [0u8; candy_gui::WIFI_CONF_MAX];
    let n = gui.wifi.serialize_wifi_conf(&mut buf);
    match sex_app::files::write(window, candy_gui::WIFI_CONF_PATH, &buf[..n]) {
        Ok(()) => {
            sex_pdx::serial_record!("[settings.wifi.save] known={} bytes={}", gui.wifi.known_count, n);
            true
        }
        Err(_) => {
            m.say("Could not write /data/wifi.conf.");
            false
        }
    }
}

/// Queries live Wi-Fi chip status and visible scanned networks from `sexnet`.
fn refresh_wifi_live(gui: &mut GuiState) {
    use sex_pdx::wifi_status as ws;
    let Some(word) = wifi_rpc(ws::STATE, 0, 0) else {
        gui.wifi.connected = false;
        gui.wifi.set_status(b"Wi-Fi service unavailable");
        return;
    };
    let s = ws::State::of(word);
    gui.wifi.connected = matches!(s.phase, ws::ASSOCIATED | ws::CONNECTED);
    match s.phase {
        ws::NONE => gui.wifi.set_status(b"No Intel Wi-Fi hardware detected"),
        ws::STARTING => gui.wifi.set_status(b"Starting Wi-Fi firmware..."),
        ws::SCANNING => gui.wifi.set_status(b"Scanning nearby networks..."),
        ws::READY => gui.wifi.set_status(b"Ready (disconnected)"),
        ws::JOINING | ws::JOINED | ws::ASSOCIATING | ws::HANDSHAKE => gui.wifi.set_status(b"Connecting..."),
        ws::ASSOCIATED => gui.wifi.set_status(b"Connected (Open)"),
        ws::CONNECTED => gui.wifi.set_status(b"Connected (WPA2/WPA3)"),
        _ => gui.wifi.set_status(b"Last join failed - click Scan Wi-Fi"),
    }

    // Fetch up to MAX_WIFI_SCAN visible networks when available.
    gui.wifi.scan_count = 0;
    let limit = (s.networks as usize).min(candy_gui::MAX_WIFI_SCAN);
    for idx in 0..limit {
        let Some(info_word) = wifi_rpc(ws::NETWORK, idx as u64, ws::PART_INFO) else { break };
        if info_word == ws::MISSING || info_word == ws::REFUSED { break; }
        let info = ws::Info::of(info_word);
        let ssid_len = (info.ssid_len as usize).min(32);
        let mut ssid_buf = [0u8; 35];
        let parts = (ssid_len + 6) / 7;
        for p in 0..parts {
            if let Some(w) = wifi_rpc(ws::NETWORK, idx as u64, ws::PART_SSID + p as u64) {
                ws::word_bytes(w, &mut ssid_buf[p * 7..]);
            }
        }
        let mut entry = candy_gui::WifiScanEntry::EMPTY;
        entry.scan_idx = idx as u16;
        entry.ssid[..ssid_len].copy_from_slice(&ssid_buf[..ssid_len]);
        entry.ssid_len = ssid_len;
        entry.rssi = info.rssi;
        entry.channel = info.channel;
        entry.security = info.security;
        gui.wifi.scanned[gui.wifi.scan_count] = entry;
        gui.wifi.scan_count += 1;
    }

    if gui.wifi.connected && gui.wifi.active_ssid_len == 0 && gui.wifi.known_count > 0 {
        let first = gui.wifi.known[0];
        gui.wifi.set_active_ssid(first.ssid_bytes());
    }
    if gui.wifi.active_ssid_len > 0 {
        let cur = gui.wifi.active_ssid;
        let clen = gui.wifi.active_ssid_len;
        for i in 0..gui.wifi.scan_count {
            if gui.wifi.scanned[i].ssid_bytes() == &cur[..clen] {
                gui.wifi.signal_rssi = gui.wifi.scanned[i].rssi;
                break;
            }
        }
    }
}

/// Attempts to join `ssid` using `sexnet` if it appears in the current scan list.
fn wifi_join_ssid(gui: &mut GuiState, ssid: &[u8], pass: &[u8], m: &mut Model) {
    use sex_pdx::wifi_status as ws;
    let found = (0..gui.wifi.scan_count)
        .find(|&i| gui.wifi.scanned[i].ssid_bytes() == ssid)
        .map(|i| gui.wifi.scanned[i].scan_idx as u64);
    let Some(scan_idx) = found else {
        m.say("Saved to /data/wifi.conf (auto-connects when in range).");
        return;
    };
    if pass.len() >= ws::PASSWORD_MIN {
        let parts = (pass.len() + 6) / 7;
        for p in 0..parts {
            let from = p * 7;
            let word = ws::bytes_word(&pass[from..pass.len().max(from)]);
            let _ = wifi_rpc(ws::PASSWORD, (p as u64) | ((pass.len() as u64) << 8), word);
        }
    }
    let _ = wifi_rpc(ws::JOIN, scan_idx, 0);
    gui.wifi.set_active_ssid(ssid);
    gui.wifi.set_status(b"Connecting...");
    m.say("Saved to /data/wifi.conf and joining Wi-Fi...");
}

fn submit_wifi_join(window: &mut Window, gui: &mut GuiState, m: &mut Model) {
    use sex_pdx::wifi_status as ws;
    let ssid_len = gui.wifi.form_ssid_len;
    let pass_len = gui.wifi.form_pass_len;
    if ssid_len == 0 || ssid_len > 32 {
        m.say("Enter an SSID (1-32 characters) first.");
        return;
    }
    if pass_len > 0 && !(ws::PASSWORD_MIN..=ws::PASSWORD_MAX).contains(&pass_len) {
        m.say("Wi-Fi passphrase must be 8-63 characters (or empty for open).");
        return;
    }
    let ssid = gui.wifi.form_ssid;
    let pass = gui.wifi.form_pass;
    gui.wifi.upsert_known(&ssid[..ssid_len], &pass[..pass_len]);
    let _ = save_wifi_conf(window, gui, m);
    wifi_join_ssid(gui, &ssid[..ssid_len], &pass[..pass_len], m);
    gui.wifi.form_pass = [0; 63];
    gui.wifi.form_pass_len = 0;
    gui.wifi.focus = candy_gui::WifiFieldFocus::None;
}

static mut GUI: GuiState = GuiState::new();
static mut GLYPHS: Glyphs = Glyphs::new();

fn show(window: &mut Window, m: &Model, gui: &mut GuiState) {
    let (w, h) = window.size();
    let px = window.pixels();
    let w = w.clamp(64, 4096);
    let h = h.clamp(64, px.len() / w);
    let g = unsafe { &mut *core::ptr::addr_of_mut!(GLYPHS) };
    candy_gui::render_gui(&mut px[..w * h], w, h, g, gui, m);
    window.show_pixels(w, h);
}

fn show_setup(window: &mut Window, gui: &mut GuiState, s: &setup::Setup, status: &[u8]) {
    let (w, h) = window.size();
    let px = window.pixels();
    let w = w.clamp(64, 4096);
    let h = h.clamp(64, px.len() / w);
    let g = unsafe { &mut *core::ptr::addr_of_mut!(GLYPHS) };
    candy_gui::render_setup_gui(&mut px[..w * h], w, h, g, gui, s, status);
    window.show_pixels(w, h);
}

fn persist_setting(m: &mut Model, key_id: u16, value: i32, generation: &mut u64) -> bool {
    let result = settings::set(key_id, value);
    sex_pdx::serial_record!("[settings.set] key={} value={} status={}", key_id, value, result.err().unwrap_or(0));
    let ok = match result {
        Ok(()) => {
            let _ = m.values.set(key_id, value);
            m.say("Saved.");
            true
        }
        Err(e) if e == sex_pdx::config::NOT_SAVED => {
            let _ = m.values.set(key_id, value);
            m.say("Applied live (disk read-only).");
            true
        }
        Err(e) => {
            m.say(settings::message(e));
            false
        }
    };
    *generation = settings::generation().unwrap_or(*generation);
    ok
}

/// Reads the account from Files (`sex_config::account`) for the Users & Accounts page
/// and the sidebar card.
/// Where Leeloo Passport keeps sealed backups: `<id hex>` under it, sent and fetched
/// with the access token derived from the recovery phrase.
const PASSPORT_TROUSSEAU: &str = "https://passport.xirtus.com/v1/trousseau/";

fn hex_of(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes { s.push(b"0123456789abcdef"[(b >> 4) as usize] as char); s.push(b"0123456789abcdef"[(b & 15) as usize] as char); }
    s
}

/// (URL, bearer token) of the Passport entry for an access block (id, token).
fn passport_entry(access: &[u8; sex_config::trousseau::ACCESS_BYTES]) -> (String, String) {
    (format!("{}{}", PASSPORT_TROUSSEAU, hex_of(&access[..8])), hex_of(&access[8..]))
}

/// One request to Passport; the status, or why there is none.
fn passport_call(window: &mut Window, method: &str, url: &str, token: &str, body: &[u8], max: usize) -> Result<(u16, Vec<u8>), &'static str> {
    let auth = format!("Bearer {}", token);
    let headers: [(&str, &str); 3] = [("Accept", "application/octet-stream"), ("Authorization", &auth), ("Content-Type", "application/octet-stream")];
    let req = sex_fetch::Request { method, url, headers: &headers, body, trusted_origin: false, referrer: None };
    match sex_app::net::request(window, &req, None, max) {
        Ok(r) => Ok((r.head.status, r.body)),
        Err(sex_app::net::Error::NotAllowed) => Err("no network permission"),
        Err(sex_app::net::Error::Offline) => Err("offline"),
        Err(_) => Err("not reachable"),
    }
}

fn load_backup(gui: &mut GuiState) {
    gui.account.backup = settings::backup::state().ok();
    let b = gui.account.backup;
    sex_pdx::serial_record!("[settings.backup] loaded={} key={} confirmed={} sealed={}", b.is_some() as u8, b.is_some_and(|b| b.key) as u8, b.is_some_and(|b| b.confirmed) as u8, b.map_or(0, |b| b.sealed));
}

fn backup_note(gui: &mut GuiState, note: &'static [u8], bad: bool) { gui.account.backup_note = note; gui.account.backup_note_bad = bad; }

/// Set Up Backup: makes the key and shows its phrase to write down. Nothing is sealed
/// until the owner asks.
fn backup_start(gui: &mut GuiState) {
    let made = settings::backup::make_key();
    sex_pdx::serial_record!("[settings.backup] make_key status={}", match made { Ok(()) => 0, Err(e) => e });
    if made.is_err() { backup_note(gui, b"The backup key could not be made.", true); return; }
    gui.account.phrase = settings::backup::phrase().ok();
    backup_note(gui, b"Write the 24 words down, in order, then press I Wrote It Down.", false);
    load_backup(gui);
}

/// Back Up Now: Files seals the setup into Tatami's own folder; Tatami sends the
/// sealed bundle to Passport under the key's id.
fn backup_now(window: &mut Window, gui: &mut GuiState) {
    let size = match settings::backup::seal() {
        Ok(n) => n,
        Err(e) => { sex_pdx::serial_record!("[settings.backup] seal status={}", e); backup_note(gui, b"The backup could not be made.", true); return; }
    };
    load_backup(gui);
    let mut bundle = alloc::vec![0u8; sex_config::trousseau::BUNDLE_MAX];
    let n = match sex_app::files::read(window, sex_config::trousseau::BUNDLE_OWN, &mut bundle) { Ok(n) => n, Err(_) => 0 };
    let access = settings::backup::access();
    let sent = match access {
        Ok(a) if n > 0 => {
            let (url, token) = passport_entry(&a);
            passport_call(window, "PUT", &url, &token, &bundle[..n], 4096)
        }
        _ => Err("not sealed"),
    };
    for b in bundle.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
    match sent {
        Ok((200..=204, _)) => {
            sex_pdx::serial_record!("[settings.backup] sealed={} passport=ok", size);
            backup_note(gui, b"Backed up to Leeloo Passport.", false);
        }
        Ok((status, _)) => {
            sex_pdx::serial_record!("[settings.backup] sealed={} passport_status={}", size, status);
            backup_note(gui, b"Saved on this computer (trousseau.ltr). Leeloo Passport did not take it yet.", true);
        }
        Err(why) => {
            sex_pdx::serial_record!("[settings.backup] sealed={} passport={}", size, why);
            backup_note(gui, b"Saved on this computer (trousseau.ltr). Leeloo Passport is not reachable.", true);
        }
    }
}

/// Restore: the typed phrase finds the backup on Passport (or a trousseau.ltr copied
/// into Tatami's folder), and Files writes its files back.
fn restore_run(window: &mut Window, gui: &mut GuiState) {
    let (words, known, total) = candy_gui::restore_words(gui.account.restore_bytes());
    if known != 24 || total != 24 { backup_note(gui, b"Type all 24 words of the recovery phrase.", true); return; }
    let put = settings::backup::put_phrase(&words);
    let access = put.and_then(|()| settings::backup::phrase_access());
    let access = match access {
        Ok(a) => a,
        Err(sex_config::trousseau::WRONG_PHRASE) => { backup_note(gui, b"That phrase is not right: check each word and their order.", true); return; }
        Err(e) => { sex_pdx::serial_record!("[settings.restore] access status={}", e); backup_note(gui, b"The restore could not start.", true); return; }
    };
    let (url, token) = passport_entry(&access);
    match passport_call(window, "GET", &url, &token, &[], sex_config::trousseau::BUNDLE_MAX) {
        Ok((200, body)) if !body.is_empty() => {
            let _ = sex_app::files::write(window, sex_config::trousseau::BUNDLE_OWN, &body);
            let _ = sex_app::files::sync(window);
            sex_pdx::serial_record!("[settings.restore] passport=ok bytes={}", body.len());
        }
        Ok((status, _)) => sex_pdx::serial_record!("[settings.restore] passport_status={} local=try", status),
        Err(why) => sex_pdx::serial_record!("[settings.restore] passport={} local=try", why),
    }
    let r = settings::backup::restore();
    sex_pdx::serial_record!("[settings.restore] status={} files={}", match r { Ok(_) => 0, Err(e) => e }, r.unwrap_or(0));
    gui.account.forget_phrases();
    backup_note(gui, match r {
        Ok(_) => b"Restored. Reboot to finish: Wi-Fi, tether, settings and your account come back.",
        Err(sex_config::trousseau::NONE) => b"No backup found for that phrase on Leeloo Passport or this computer.",
        Err(sex_config::trousseau::WRONG_KEY) => b"The backup here belongs to another phrase.",
        Err(sex_config::trousseau::WRONG_PHRASE) => b"That phrase is not right: check each word and their order.",
        Err(_) => b"The backup could not be restored.",
    }, r.is_err());
    load_backup(gui);
}

/// The Keychain card: entries (never values) and the three latest uses.
fn load_keychain(gui: &mut GuiState) {
    let k = &mut gui.keychain;
    match sex_app::keychain::list_all() {
        Ok(all) => {
            k.available = true;
            k.count = all.len().min(candy_gui::KEY_ROWS);
            k.more = all.len() - k.count;
            for (row, e) in k.rows.iter_mut().zip(all.iter()) {
                row.name.set(e.item.name.as_bytes());
                row.kind.set(e.item.kind.as_bytes());
                row.sites.set(e.item.hosts.join(", ").as_bytes());
                row.apps.set(e.programs.join(", ").as_bytes());
                row.last_used = e.last_used;
            }
        }
        Err(e) => { k.available = false; k.count = 0; k.more = 0; sex_pdx::serial_record!("[settings.keychain] list=fail status={}", e); }
    }
    k.uses_n = 0;
    if let Ok(log) = sex_app::keychain::uses() {
        for (when, program, name) in log.iter().rev().take(3) {
            let mut t = [0u8; 24];
            let n = candy_gui::civil_text(*when, &mut t);
            let mut line = alloc::vec::Vec::with_capacity(96);
            line.extend_from_slice(&t[..n]);
            line.extend_from_slice(b"   ");
            line.extend_from_slice(program.as_bytes());
            line.extend_from_slice(" used ".as_bytes());
            line.extend_from_slice(name.as_bytes());
            k.uses[k.uses_n].set(&line);
            k.uses_n += 1;
        }
    }
    sex_pdx::serial_record!("[settings.keychain] available={} entries={} uses={}", k.available as u8, k.count + k.more, k.uses_n);
}

/// Adds the form's entry; the typed key is wiped whatever happens.
fn keychain_add(gui: &mut GuiState) {
    let k = &mut gui.keychain;
    fn text(b: &[u8]) -> &str { core::str::from_utf8(b).unwrap_or("") }
    let (kind, _) = candy_gui::KEY_KINDS[k.kind % candy_gui::KEY_KINDS.len()];
    let r = sex_app::keychain::add(text(k.name.bytes()), kind, text(k.sites.bytes()), text(k.apps.bytes()), "", text(k.value.bytes()));
    k.value.wipe();
    match r {
        Ok(()) => { k.clear_form(); k.note = b"Added. Only the apps and sites listed can use it."; k.note_bad = false; }
        Err(sex_app::keychain::k::FULL) => { k.note = b"The keychain is full: prune a key first."; k.note_bad = true; }
        Err(sex_app::keychain::k::INVALID) => { k.note = b"Check the name, the sites and the key: one of them can't be used."; k.note_bad = true; }
        Err(_) => { k.note = b"The key could not be added."; k.note_bad = true; }
    }
    load_keychain(gui);
}

/// `tatami keychain NAME<TAB>SITES<TAB>APPS`: another app (Valentine adding a mail
/// account) opens the Keychain form filled in, with the key field focused. The person
/// types the key here, in Settings; the app that asked never sees it.
fn keychain_from_args(window: &mut Window, m: &mut Model, gui: &mut GuiState) {
    let mut buf = [0u8; sex_pdx::fs::ARGS_MAX];
    let args = sex_app::files::args(window, &mut buf);
    let Some(rest) = args.strip_prefix(b"keychain\t") else { return };
    let mut f = rest.split(|c| *c == b'\t');
    let (name, sites, apps) = (f.next().unwrap_or(b""), f.next().unwrap_or(b""), f.next().unwrap_or(b""));
    if !leeloo_keychain::valid_name(name) { return; }
    gui.view = SidebarView::Accounts;
    sync_page_for_view(m, gui.view);
    load_keychain(gui);
    let k = &mut gui.keychain;
    k.name.set(name);
    k.sites.set(sites);
    k.apps.set(apps);
    k.value.wipe();
    k.kind = candy_gui::KEY_KINDS.iter().position(|(w, _)| *w == "password").unwrap_or(0);
    k.focus = Some(candy_gui::KeyField::Value);
    k.note = b"Type the password, then Add. Only the apps listed may use it, and only with those servers.";
    k.note_bad = false;
    sex_pdx::serial_record!("[settings.keychain] prefill name_len={}", name.len());
}

fn keychain_prune(gui: &mut GuiState, row: usize) {
    if row >= gui.keychain.count { return; }
    let name = gui.keychain.rows[row].name;
    let r = sex_app::keychain::prune(core::str::from_utf8(name.bytes()).unwrap_or(""));
    gui.keychain.note = if r.is_ok() { b"Pruned. Apps can no longer use it." } else { b"The key could not be pruned." };
    gui.keychain.note_bad = r.is_err();
    load_keychain(gui);
}

fn load_account(gui: &mut GuiState) {
    load_backup(gui);
    load_keychain(gui);
    let a = &mut gui.account;
    a.password_set = settings::password_set().unwrap_or(false);
    match settings::account(&mut a.name) {
        Ok(Some((len, info))) => {
            a.exists = true;
            a.name_len = len;
            a.picture = info.picture;
            a.phone = info.phone;
            a.two_step = info.two_step;
            a.loaded = true;
        }
        Ok(None) => { a.exists = false; a.name_len = 0; a.loaded = true; }
        Err(e) => { a.loaded = false; sex_pdx::serial_record!("[settings.account] load=fail status={}", e); }
    }
    sex_pdx::serial_record!("[settings.account] loaded={} exists={} name_len={} picture={} password={}", a.loaded as u8, a.exists as u8, a.name_len, a.picture.code(), a.password_set as u8);
}

/// Saves the typed name: the first one makes this computer's account.
fn save_account_name(m: &mut Model, gui: &mut GuiState) {
    let mut name = [0u8; sex_config::account::NAME_MAX];
    let trimmed = {
        let e = gui.account.edit_bytes();
        let start = e.iter().position(|c| *c != b' ').unwrap_or(e.len());
        let end = e.iter().rposition(|c| *c != b' ').map_or(start, |i| i + 1);
        let n = end - start;
        name[..n].copy_from_slice(&e[start..end]);
        n
    };
    gui.account.editing = false;
    if trimmed == 0 { m.say("Type a name first."); return; }
    let r = settings::set_account_name(&name[..trimmed]);
    sex_pdx::serial_record!("[settings.account] name_len={} status={}", trimmed, match r { Ok(()) => 0, Err(e) => e });
    m.say(match r { Ok(()) => "Name saved. The lock screen shows it next time it locks.", Err(_) => "The name could not be saved." });
    load_account(gui);
}

/// The "Add your phone" session while its sheet is open.
static mut WINK: Option<wink::Session> = None;

fn wink_open(gui: &mut GuiState, m: &mut Model) {
    if !gui.account.exists { load_account(gui); }
    if !gui.account.exists { m.say("Add your name first, then add your phone."); return; }
    let name = core::str::from_utf8(&gui.account.name[..gui.account.name_len]).unwrap_or("Me");
    let Some(session) = wink::Session::add_phone(wink::random::<16>(), name) else { m.say("The code could not be made."); return; };
    gui.wink = Some(candy_gui::WinkSheet { code: session.code().clone(), shown: session.shown(), left: session.seconds_left() });
    unsafe { *core::ptr::addr_of_mut!(WINK) = Some(session); }
}

fn wink_close(window: &mut Window, gui: &mut GuiState) {
    if let Some(mut s) = unsafe { (*core::ptr::addr_of_mut!(WINK)).take() } { s.cancel(window); }
    let added = gui.wink.take().is_some_and(|w| matches!(w.shown, wink::Shown::Added(_)));
    if added { load_account(gui); }
}

/// One Wink step; true when the sheet changed.
fn wink_poll(window: &mut Window, gui: &mut GuiState) -> bool {
    let Some(s) = (unsafe { (*core::ptr::addr_of_mut!(WINK)).as_mut() }) else { return false };
    let changed = s.poll(window);
    let Some(sheet) = gui.wink.as_mut() else { return false };
    let left = s.seconds_left();
    let tick = left != sheet.left;
    if changed { sheet.code = s.code().clone(); sheet.shown = s.shown(); }
    sheet.left = left;
    if let wink::Shown::Added(_) = sheet.shown { gui.account.phone = true; }
    changed || tick
}

fn save_account_picture(m: &mut Model, gui: &mut GuiState, picture: sex_config::account::Picture) {
    // A name saved a moment ago may not have been read back yet: ask Files again first.
    if !gui.account.exists { load_account(gui); }
    if !gui.account.exists { m.say("Add your name first, then pick a picture."); sex_pdx::serial_record!("[settings.account] picture={} status=no-account", picture.code()); return; }
    let r = settings::set_account_picture(picture);
    sex_pdx::serial_record!("[settings.account] picture={} status={}", picture.code(), match r { Ok(()) => 0, Err(e) => e });
    if r.is_ok() { gui.account.picture = picture; m.say("Picture saved."); } else { m.say("The picture could not be saved."); }
}

fn sync_page_for_view(m: &mut Model, v: SidebarView) {
    let (pages, n) = model::pages();
    match v {
        SidebarView::SystemPage(idx) if idx < n => {
            m.page = idx;
            m.row = 0;
        }
        _ => {
            if let Some(item) = SIDEBAR_ITEMS.iter().find(|it| it.view == v) {
                if let Some(pidx) = pages[..n].iter().position(|&p| p == item.schema_section) {
                    m.page = pidx;
                    m.row = 0;
                }
            }
        }
    }
}

/// "Add Phone..." on the setup's account step: the typed name becomes the account (a
/// phone's passkey is made for it), then the Wink sheet opens. The status line says what
/// is missing instead.
fn setup_add_phone(gui: &mut GuiState, s: &mut setup::Setup) -> &'static [u8] {
    if s.name_len == 0 { s.focus(setup::Field::Name); return b"Type your name first, then add your phone."; }
    let r = settings::set_account_name(s.name());
    sex_pdx::serial_record!("[settings.setup] add_phone name_len={} status={}", s.name_len, match r { Ok(()) => 0, Err(e) => e });
    if r.is_err() { return b"Your name could not be saved, so no phone can be added yet."; }
    load_account(gui);
    let name = core::str::from_utf8(&gui.account.name[..gui.account.name_len]).unwrap_or("Me");
    let Some(session) = wink::Session::add_phone(wink::random::<16>(), name) else { return b"The code could not be made." };
    gui.wink = Some(candy_gui::WinkSheet { code: session.code().clone(), shown: session.shown(), left: session.seconds_left() });
    unsafe { *core::ptr::addr_of_mut!(WINK) = Some(session); }
    b""
}

/// Saves what a setup step answered; false if Files did not take it.
fn setup_out(out: setup::Out) -> bool {
    match out {
        setup::Out::Nothing | setup::Out::Stay => true,
        setup::Out::Values(values) => values.iter().filter(|(k, _)| *k != 0).all(|(k, v)| settings::set(*k, *v).is_ok()),
        setup::Out::Account { name, name_len, mut password, password_len } => {
            // The name goes to the same account Users & Accounts edits (`sex_config::account`).
            let named = name_len == 0 || {
                let r = settings::set_account_name(&name[..name_len]);
                sex_pdx::serial_record!("[settings.setup] account name_len={} status={}", name_len, match r { Ok(()) => 0, Err(e) => e });
                r.is_ok()
            };
            let locked = password_len == 0 || settings::password(sex_config::secret::SET, &password[..password_len]) == Ok(sex_config::secret::OK);
            for b in password.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
            named && locked
        }
    }
}

/// The setup assistant: runs until its last step, "Set Up Later", or until the
/// window closes. Every choice is a click (or the keys: Up/Down, Tab, Enter, Esc).
fn first_start(window: &mut Window) {
    let gui = unsafe { &mut *core::ptr::addr_of_mut!(GUI) };
    // A grafted system carries the language picked before the graft: setup speaks it.
    let mut s = setup::Setup::suggesting(sex_app::settings::get(sex_config::id::LANGUAGE).unwrap_or(0));
    load_account(gui);
    if gui.account.exists { s.set_name(gui.account.name()); }
    let mut status: &[u8] = b"";
    sex_pdx::serial_record!("[settings.setup] step=start");
    let mut dirty = true;
    let mut hover_due: Option<u64> = None;
    loop {
        // Draw once the queued events are taken (a burst of moves is one frame);
        // a hover change waits for the pointer to rest.
        let event = if dirty {
            match window.poll() {
                Some(e) => e,
                None => {
                    show_setup(window, gui, &s, status);
                    dirty = false;
                    hover_due = None;
                    if s.step == setup::Step::Done { return; }
                    continue;
                }
            }
        } else if gui.wink.is_some() {
            // The phone sheet: one Wink step per turn, and the sheet redrawn as it moves.
            if wink_poll(window, gui) { dirty = true; }
            match window.next_within(wink::POLL_MS) { Some(e) => e, None => continue }
        } else if let Some(due) = hover_due {
            let now = sex_pdx::get_ticks();
            if now >= due { dirty = true; continue; }
            match window.next_within(due - now) { Some(e) => e, None => continue }
        } else {
            window.next()
        };
        if matches!(event, Event::Key(_) | Event::Resize { .. }) { dirty = true; }
        let step = s.step;
        let out = match event {
            Event::Close => window_close(),
            Event::Pointer(p) => {
                let hit = gui.hit_at(p.x as i32, p.y as i32);
                match p.kind {
                    // Redraw only when the hovered button changes (not per motion).
                    PointerKind::Move => { if gui.hovered != hit { gui.hovered = hit; hover_due = Some(sex_pdx::get_ticks() + HOVER_SETTLE_MS); } else if hover_due.is_some() { hover_due = Some(sex_pdx::get_ticks() + HOVER_SETTLE_MS); } continue; }
                    PointerKind::Up { button: 0 } => { if gui.pressed.take().is_some() { dirty = true; } continue; }
                    PointerKind::Down { button: 0 } => {
                        dirty = true;
                        gui.pressed = hit;
                        status = b"";
                        match hit {
                            Some(UiAction::SetupPick(i)) => { s.pick(i); continue; }
                            Some(UiAction::SetupBack) => { s.back(); continue; }
                            Some(UiAction::SetupNext) => s.next(),
                            Some(UiAction::SetupSkip) => s.later(),
                            Some(UiAction::SetupFocus(f)) => { s.focus(match f { 0 => setup::Field::Name, 1 => setup::Field::Password, _ => setup::Field::Confirm }); continue; }
                            Some(UiAction::SetupGoto(i)) => { s.goto(i); continue; }
                            Some(UiAction::WinkAddPhone) => { status = setup_add_phone(gui, &mut s); continue; }
                            Some(UiAction::WinkClose) => { wink_close(window, gui); continue; }
                            _ => continue,
                        }
                    }
                    _ => continue,
                }
            }
            // The Wink sheet is open: Esc closes it, other keys wait.
            Event::Key(key) if gui.wink.is_some() => { if key.code == ESC { wink_close(window, gui); } continue; }
            Event::Key(key) => {
                status = b"";
                match (sex_app::nav(key), key.code) {
                    (Some(Nav::Up), _) => { s.up_down(false); continue; }
                    (Some(Nav::Down), _) => { s.up_down(true); continue; }
                    (_, ESC) => { s.back(); continue; }
                    (_, BACKSPACE) => { s.backspace(); continue; }
                    (_, ENTER) => s.enter(),
                    (_, TAB) => { s.tab(); continue; }
                    _ => { if let Some(c) = sex_app::typed(key) { s.typed(c) } continue; }
                }
            }
            _ => continue,
        };
        if matches!(out, setup::Out::Stay) { continue; }
        let mut ok = setup_out(out);
        if s.step == setup::Step::Done && step == setup::Step::Idle {
            ok &= settings::set(setup::FINISHED.0, setup::FINISHED.1).is_ok();
        }
        sex_pdx::serial_record!("[settings.setup] step={:?} ok={}", step, ok as u8);
        if !ok { status = b"That could not be saved; it can be changed later in Settings."; }
    }
}
/// How long the pointer rests before a hover highlight is drawn.
const HOVER_SETTLE_MS: u64 = 60;
fn window_close() -> ! { sex_pdx::task_finish(0) }

#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn _start() -> ! {
    let mut window = Window::open();
    window.title(b"Tatami");
    if settings::get(sex_config::id::SETUP_DONE).is_ok_and(|done| done == 0) { first_start(&mut window); }
    let (values, mut generation) = load();
    let mut m = Model::new(values);
    let gui = unsafe { &mut *core::ptr::addr_of_mut!(GUI) };
    gui.about.kernel = collect_kernel_facts();
    // Without a name yet, the sidebar's account card says "Add your name" (highlighted).
    load_account(gui);
    let mut rows = [grants::Row::EMPTY; grants::ROWS_MAX];
    let mut hashing = false;
    keychain_from_args(&mut window, &mut m, gui);
    sex_pdx::serial_record!("[settings.open] generation={}", generation);
    show(&mut window, &m, gui);
    // Pointer motion only marks the window stale; it is drawn once the queued
    // events are taken, so a burst of moves costs one frame, not one per move.
    let mut stale = false;
    // A hover change is drawn once the pointer rests (HOVER_SETTLE_MS without a
    // move), so sweeping across the sidebar costs no frames at all.
    let mut hover_due: Option<u64> = None;
    loop {
        // Adding a phone: one step of the Wink session on every pass, so a moving
        // pointer (a steady stream of events) never stalls the tunnel.
        let winking = unsafe { (*core::ptr::addr_of!(WINK)).as_ref().is_some_and(|w| w.running()) };
        if winking && wink_poll(&mut window, gui) { stale = true; }
        let next = if stale {
            match window.poll() {
                Some(e) => Some(e),
                None => { stale = false; hover_due = None; show(&mut window, &m, gui); continue; }
            }
        } else if let Some(due) = hover_due {
            let now = sex_pdx::get_ticks();
            if now >= due {
                hover_due = None;
                show(&mut window, &m, gui);
                continue;
            }
            match window.next_within(due - now) { Some(e) => Some(e), None => continue }
        } else {
            window.next_within(if winking { wink::POLL_MS } else if hashing { 100 } else { 1000 })
        };
        let Some(event) = next else {
            if winking { continue; }
            // About is open and Files has more of the boot image to hash.
            if let Some(info) = m.info_page().filter(|_| hashing) {
                hashing = load_info(&mut window, &mut m, gui, info);
                show(&mut window, &m, gui);
                continue;
            }
            // Someone else changed a setting (a Shell key, say): show it.
            if settings::generation().is_ok_and(|g| g != generation) {
                let (values, g) = load();
                m.values = values;
                generation = g;
                show(&mut window, &m, gui);
            }
            continue;
        };
        match event {
            Event::Close => window.close(),
            Event::Resize { .. } => {
                show(&mut window, &m, gui);
                continue;
            }
            Event::Pointer(p) => {
                let hit = gui.hit_at(p.x as i32, p.y as i32);
                match p.kind {
                    PointerKind::Wheel { steps } => {
                        if gui.menu.is_some() {
                            gui.menu_scroll = (gui.menu_scroll as i32 - steps as i32).max(0) as usize;
                        } else {
                            gui.scroll_by(-steps as i32 * 28);
                        }
                        stale = true;
                        continue;
                    }
                    PointerKind::Move => {
                        if let Some(t) = gui.drag {
                            let v = candy_gui::panes::slider_value(&t, p.x as i32);
                            if v != gui.drag_value {
                                gui.drag_value = v;
                                stale = true;
                            }
                            continue;
                        }
                        if gui.hovered != hit {
                            gui.hovered = hit;
                            hover_due = Some(sex_pdx::get_ticks() + HOVER_SETTLE_MS);
                        } else if hover_due.is_some() {
                            hover_due = Some(sex_pdx::get_ticks() + HOVER_SETTLE_MS);
                        }
                        continue;
                    }
                    PointerKind::Up { button: 0 } => {
                        // A slider is saved once, where it was let go.
                        if let Some(t) = gui.drag.take() {
                            if gui.drag_value != m.values.value(t.key) {
                                persist_setting(&mut m, t.key, gui.drag_value, &mut generation);
                            }
                            gui.pressed = None;
                            gui.hovered = hit;
                            show(&mut window, &m, gui);
                            continue;
                        }
                        if gui.pressed.is_some() || gui.hovered != hit {
                            gui.pressed = None;
                            gui.hovered = hit;
                            show(&mut window, &m, gui);
                        }
                        continue;
                    }
                    PointerKind::Down { button: 0 } => {
                        // An open menu takes the press: a choice, or closing it.
                        if gui.menu.is_some() {
                            let inside = gui.in_menu(p.x as i32, p.y as i32);
                            gui.menu = None;
                            if let (true, Some(UiAction::SetSettingValue(kid, val))) = (inside, hit) {
                                persist_setting(&mut m, kid, val, &mut generation);
                            }
                            gui.hovered = None;
                            show(&mut window, &m, gui);
                            continue;
                        }
                        gui.hovered = hit;
                        gui.pressed = hit;
                        let Some(act) = hit else {
                            let was_editing = core::mem::replace(&mut gui.account.editing, false)
                                | core::mem::replace(&mut gui.account.restore_editing, false)
                                | gui.keychain.focus.take().is_some();
                            if was_editing | gui.updates.focused_field.take().is_some() | (gui.search_focused || gui.search_selected) {
                                gui.search_focused = false;
                                gui.search_selected = false;
                                show(&mut window, &m, gui);
                            }
                            continue;
                        };
                        if !matches!(act, UiAction::FocusUpdatesField(_)) {
                            gui.updates.focused_field = None;
                        }
                        if !matches!(act, UiAction::FocusAccountName | UiAction::SaveAccountName) {
                            gui.account.editing = false;
                        }
                        if !matches!(act, UiAction::RestoreFocus | UiAction::RestoreRun) {
                            gui.account.restore_editing = false;
                        }
                        if !matches!(act, UiAction::KeychainFocus(_) | UiAction::KeychainKind | UiAction::KeychainAdd) {
                            gui.keychain.focus = None;
                        }
                        if !matches!(act, UiAction::FocusSearch | UiAction::ClearSearch) {
                            gui.search_focused = false;
                            gui.search_selected = false;
                        }
                        let old_page = m.page;
                        match act {
                            UiAction::SelectView(v) => {
                                m.clear_search();
                                gui.view = v;
                                gui.wifi.focus = candy_gui::WifiFieldFocus::None;
                                gui.scroll_y = 0;
                                sync_page_for_view(&mut m, v);
                                if v == SidebarView::Install && !gui.install.loaded {
                                    refresh_install_parts(&mut window, gui, &mut m);
                                } else if v == SidebarView::Languages {
                                    // The region's own spelling is marked "Suggested", never grafted by itself.
                                    let zone = m.values.value(sex_config::id::ZONE);
                                    gui.languages.suggested = sex_config::ZONES.get(zone.max(0) as usize).and_then(|z| sex_langpacks::suggested_for_zone(z));
                                    lang_packs::refresh(&mut window, &mut gui.languages);
                                } else if v == SidebarView::Wifi {
                                    if !gui.wifi.loaded {
                                        load_wifi_conf(&mut window, gui);
                                    }
                                    refresh_wifi_live(gui);
                                }
                            }
                            UiAction::FocusSearch => {
                                if gui.search_focused && m.query_len > 0 {
                                    gui.search_selected = !gui.search_selected;
                                } else {
                                    gui.search_focused = true;
                                    gui.search_selected = false;
                                }
                            }
                            UiAction::ClearSearch => {
                                m.clear_search();
                                gui.search_focused = true;
                                gui.search_selected = false;
                            }
                            UiAction::SetTheme(val) => {
                                gui.save_undo(&m.values);
                                gui.active_profile = None;
                                persist_setting(&mut m, id::THEME, val, &mut generation);
                            }
                            UiAction::SetAccent(rgb) => {
                                gui.save_undo(&m.values);
                                gui.active_profile = None;
                                persist_setting(&mut m, id::ACCENT, rgb, &mut generation);
                            }
                            UiAction::ToggleFrostedGlass => {
                                gui.save_undo(&m.values);
                                gui.active_profile = None;
                                let next = if m.values.value(id::REDUCE_TRANSPARENCY) == 0 { 1 } else { 0 };
                                persist_setting(&mut m, id::REDUCE_TRANSPARENCY, next, &mut generation);
                            }
                            UiAction::ToggleAnimations => {
                                gui.save_undo(&m.values);
                                gui.active_profile = None;
                                let next = if m.values.value(id::ANIMATIONS) == 0 { 1 } else { 0 };
                                persist_setting(&mut m, id::ANIMATIONS, next, &mut generation);
                            }
                            UiAction::ToggleBoolSetting(kid) => {
                                gui.save_undo(&m.values);
                                gui.active_profile = None;
                                let next = if m.values.value(kid) == 0 { 1 } else { 0 };
                                if persist_setting(&mut m, kid, next, &mut generation) && m.on_privacy() {
                                    load_grants(&mut window, &mut m, gui, &mut rows);
                                }
                            }
                            UiAction::SetSettingValue(kid, val) => {
                                gui.save_undo(&m.values);
                                gui.active_profile = None;
                                if persist_setting(&mut m, kid, val, &mut generation) && m.on_privacy() {
                                    load_grants(&mut window, &mut m, gui, &mut rows);
                                }
                            }
                            UiAction::StepSetting(kid, forward) => {
                                gui.save_undo(&m.values);
                                gui.active_profile = None;
                                if let Some(k) = sex_config::key(kid) {
                                    let next = model::step_value(k, m.values.value(kid), forward, false);
                                    if persist_setting(&mut m, kid, next, &mut generation) && m.on_privacy() {
                                        load_grants(&mut window, &mut m, gui, &mut rows);
                                    }
                                }
                            }
                            UiAction::ToggleSetBit(kid, bit) => {
                                let cur = m.values.value(kid);
                                let next = cur ^ (1i32 << (bit as u32));
                                persist_setting(&mut m, kid, next, &mut generation);
                            }
                            UiAction::Slider(kid) => {
                                if let Some(t) = gui.track(kid) {
                                    gui.drag = Some(t);
                                    gui.drag_value = candy_gui::panes::slider_value(&t, p.x as i32);
                                }
                            }
                            UiAction::OpenMenu(kid) => {
                                gui.open_menu(kid, m.values.value(kid));
                            }
                            UiAction::CloseMenu | UiAction::SetupPick(_) | UiAction::SetupNext | UiAction::SetupBack | UiAction::SetupSkip | UiAction::SetupFocus(_) | UiAction::SetupGoto(_) => {}
                            UiAction::ResumeSetup => {
                                first_start(&mut window);
                                load_account(gui);
                                let (values, g2) = load();
                                m.values = values;
                                generation = g2;
                                gui.clear_for_window();
                            }
                            UiAction::ApplyProfile(idx) => {
                                let pairs = gui.apply_profile(idx, &m.values);
                                for (k, v) in pairs {
                                    persist_setting(&mut m, k, v, &mut generation);
                                }
                                m.say("Noir profile applied live.");
                            }
                            UiAction::Undo => {
                                if let Some(pairs) = gui.take_undo() {
                                    for (k, v) in pairs {
                                        persist_setting(&mut m, k, v, &mut generation);
                                    }
                                    m.say("Reverted previous change.");
                                }
                            }
                            UiAction::ResetDefaults => {
                                let pairs = gui.reset_defaults(&m.values);
                                for (k, v) in pairs {
                                    persist_setting(&mut m, k, v, &mut generation);
                                }
                                m.say("Reset to SexOS Noir Rose defaults.");
                            }
                            UiAction::SelectRow(idx) => {
                                m.row = idx;
                            }
                            UiAction::StepRow(idx, forward) => {
                                m.row = idx;
                                if let Change::Set(k, v) = m.step(forward, false) {
                                    persist_setting(&mut m, k, v, &mut generation);
                                    if m.on_privacy() { load_grants(&mut window, &mut m, gui, &mut rows); }
                                }
                            }
                            UiAction::SetGrant(idx, allow) => {
                                if idx < gui.grant_count {
                                    let row = rows[idx];
                                    change_grant(&mut window, &mut m, &row, allow);
                                    load_grants(&mut window, &mut m, gui, &mut rows);
                                }
                            }
                            UiAction::StartPassword => {
                                m.start_password();
                            }
                            UiAction::FocusAccountName => {
                                if !gui.account.editing { gui.account.start_edit(); }
                            }
                            UiAction::SaveAccountName => save_account_name(&mut m, gui),
                            UiAction::WinkAddPhone => wink_open(gui, &mut m),
                            UiAction::WinkClose => wink_close(&mut window, gui),
                            UiAction::SetAvatarColour(c) => {
                                let p = sex_config::account::Picture { colour: c, lips: gui.account.picture.lips };
                                save_account_picture(&mut m, gui, p);
                            }
                            UiAction::SetAvatarLips(lips) => {
                                let p = sex_config::account::Picture { colour: gui.account.picture.colour, lips };
                                save_account_picture(&mut m, gui, p);
                            }
                            UiAction::BackupStart => backup_start(gui),
                            UiAction::BackupNow => backup_now(&mut window, gui),
                            UiAction::BackupShowPhrase => {
                                gui.account.phrase = settings::backup::phrase().ok();
                                if gui.account.phrase.is_none() { backup_note(gui, b"The phrase could not be read.", true); }
                            }
                            UiAction::BackupHidePhrase => {
                                if let Some(p) = gui.account.phrase.as_mut() { for w in p.iter_mut() { unsafe { core::ptr::write_volatile(w, 0) }; } }
                                gui.account.phrase = None;
                            }
                            UiAction::BackupConfirm => {
                                let ok = settings::backup::confirm().is_ok();
                                if let Some(p) = gui.account.phrase.as_mut() { for w in p.iter_mut() { unsafe { core::ptr::write_volatile(w, 0) }; } }
                                gui.account.phrase = None;
                                backup_note(gui, if ok { b"Phrase noted. Press Back Up Now to save your setup to Leeloo Passport." } else { b"Could not save that." }, !ok);
                                load_backup(gui);
                            }
                            UiAction::RestoreFocus => gui.account.restore_editing = true,
                            UiAction::RestoreRun => restore_run(&mut window, gui),
                            UiAction::KeychainFocus(field) => gui.keychain.focus = Some(field),
                            UiAction::KeychainKind => gui.keychain.kind = (gui.keychain.kind + 1) % candy_gui::KEY_KINDS.len(),
                            UiAction::KeychainAdd => keychain_add(gui),
                            UiAction::KeychainPrune(row) => keychain_prune(gui, row),
                            UiAction::OpenInputMethod(n) => {
                                if let Some(lang) = sex_langpacks::language(n as usize) {
                                    m.clear_search();
                                    gui.view = SidebarView::Keyboard;
                                    gui.scroll_y = 0;
                                    sync_page_for_view(&mut m, SidebarView::Keyboard);
                                    let note = candy_gui::languages::input_method_note(&lang);
                                    sex_pdx::serial_record!("[settings.languages.input-method] locale={}", lang.locale);
                                    m.say(&note);
                                }
                            }
                            UiAction::ToggleLanguage(n) => {
                                if gui.languages.busy.is_none() {
                                    if let Some(lang) = sex_langpacks::language(n as usize) {
                                        let grafting = !gui.languages.grafted.get(n as usize).copied().unwrap_or(false);
                                        gui.languages.busy = Some(n);
                                        let what = if grafting { "Grafting" } else { "Pruning" };
                                        gui.languages.set_status(format!("{what} {}\u{2026}", lang.english).as_bytes(), false);
                                        show(&mut window, &m, gui);
                                        if let Some(said) = lang_packs::toggle(&mut window, &mut gui.languages, n as usize) {
                                            m.say(said);
                                        } else {
                                            gui.languages.busy = None;
                                        }
                                    }
                                }
                            }
                            UiAction::CancelPassword => {
                                m.password_key(27);
                            }
                            UiAction::SelectInstallPart(idx) => {
                                if gui.install.select_part(idx) {
                                    m.say("Graft target selected.");
                                } else {
                                    m.say("That partition is protected and cannot be replaced.");
                                }
                            }
                            UiAction::InstallRefresh => {
                                refresh_install_parts(&mut window, gui, &mut m);
                            }
                            UiAction::InstallPlan => {
                                run_install_action(&mut window, gui, &mut m, false);
                            }
                            UiAction::InstallExecute => {
                                run_install_action(&mut window, gui, &mut m, true);
                            }
                            UiAction::FocusUpdatesField(field) => {
                                gui.updates.focused_field = Some(field);
                                m.say(match field {
                                    UpdatesField::FeedUrl => "Editing release feed URL (Enter to check, Esc to finish).",
                                    UpdatesField::DotfilesRepo => "Editing dotfiles repo (owner/repo). Enter saves.",
                                    UpdatesField::DotfilesBranch => "Editing dotfiles branch (default: main). Enter saves.",
                                    UpdatesField::DotfilesToken => "Editing GitHub token (masked). Enter saves.",
                                });
                            }
                            UiAction::CheckSystemUpdate => {
                                check_system_update(&mut window, gui, &mut m);
                            }
                            UiAction::InstallSystemUpdate => {
                                install_system_update(gui, &mut m);
                            }
                            UiAction::RefreshUpdates => {
                                let _ = load_info(&mut window, &mut m, gui, "updates");
                                gui.updates.set_system_status(b"A/B slot status refreshed from Files.");
                                m.say("Update status refreshed.");
                            }
                            UiAction::SaveDotfilesConfig => {
                                save_dotfiles_config(&mut window, gui, &mut m);
                            }
                            UiAction::SyncDotfiles => {
                                sync_dotfiles_now(&mut window, gui, &mut m);
                            }
                            UiAction::ToggleDotfilesAutoSync => {
                                gui.updates.config.auto_sync = !gui.updates.config.auto_sync;
                                sex_pdx::serial_record!("[settings.dotfiles.autosync] enabled={}", gui.updates.config.auto_sync as u8);
                                m.say(if gui.updates.config.auto_sync {
                                    "Dotfiles auto-sync enabled (click Save Config to persist)."
                                } else {
                                    "Dotfiles auto-sync disabled (click Save Config to persist)."
                                });
                            }
                            UiAction::WifiScan => {
                                let _ = wifi_rpc(sex_pdx::wifi_status::SCAN, 0, 0);
                                refresh_wifi_live(gui);
                                m.say("Wi-Fi scan requested.");
                            }
                            UiAction::WifiRefresh => {
                                load_wifi_conf(&mut window, gui);
                                refresh_wifi_live(gui);
                                m.say("Wi-Fi status and /data/wifi.conf refreshed.");
                            }
                            UiAction::WifiConnectKnown(idx) => {
                                if idx < gui.wifi.known_count {
                                    let entry = gui.wifi.known[idx];
                                    gui.wifi.upsert_known(entry.ssid_bytes(), entry.pass_bytes());
                                    let _ = save_wifi_conf(&mut window, gui, &mut m);
                                    wifi_join_ssid(gui, entry.ssid_bytes(), entry.pass_bytes(), &mut m);
                                }
                            }
                            UiAction::WifiForgetKnown(idx) => {
                                if gui.wifi.forget_known(idx) && save_wifi_conf(&mut window, gui, &mut m) {
                                    m.say("Removed network from /data/wifi.conf.");
                                }
                            }
                            UiAction::WifiSelectScan(idx) => {
                                if gui.wifi.select_scanned(idx) {
                                    m.say("Selected network - enter passphrase if needed, then click Save & Join.");
                                }
                            }
                            UiAction::WifiFocusSsid => {
                                gui.wifi.focus = candy_gui::WifiFieldFocus::Ssid;
                                m.say("Type Wi-Fi SSID (Tab for passphrase, Enter to join).");
                            }
                            UiAction::WifiFocusPass => {
                                gui.wifi.focus = candy_gui::WifiFieldFocus::Password;
                                m.say("Type Wi-Fi passphrase (Enter to Save & Join).");
                            }
                            UiAction::WifiJoinSubmit => {
                                submit_wifi_join(&mut window, gui, &mut m);
                            }
                        }
                        if m.page != old_page && m.on_privacy() { load_grants(&mut window, &mut m, gui, &mut rows); }
                        if m.page != old_page { hashing = m.info_page().is_some_and(|info| load_info(&mut window, &mut m, gui, info)); }
                        show(&mut window, &m, gui);
                        continue;
                    }
                    _ => continue,
                }
            }
            Event::Key(key) => {
                sex_pdx::serial_record!("[settings.key] code={} page={} row={}", key.code, m.page, m.row);
                if gui.view == SidebarView::Wifi && gui.wifi.focus != candy_gui::WifiFieldFocus::None {
                    match key.code {
                        ESC => gui.wifi.focus = candy_gui::WifiFieldFocus::None,
                        TAB => {
                            gui.wifi.focus = match gui.wifi.focus {
                                candy_gui::WifiFieldFocus::Ssid => candy_gui::WifiFieldFocus::Password,
                                _ => candy_gui::WifiFieldFocus::Ssid,
                            };
                        }
                        BACKSPACE => { gui.wifi.backspace(); }
                        ENTER => {
                            if gui.wifi.focus == candy_gui::WifiFieldFocus::Ssid && gui.wifi.form_pass_len == 0 {
                                gui.wifi.focus = candy_gui::WifiFieldFocus::Password;
                            } else {
                                submit_wifi_join(&mut window, gui, &mut m);
                            }
                        }
                        _ => {
                            if let Some(c) = sex_app::typed(key) {
                                gui.wifi.type_char(c);
                            }
                        }
                    }
                    show(&mut window, &m, gui);
                    continue;
                }
                // Typing in the Keychain card's form.
                if let Some(field) = gui.keychain.focus {
                    match key.code {
                        ESC => gui.keychain.focus = None,
                        TAB => gui.keychain.focus = Some(field.next()),
                        BACKSPACE => gui.keychain.backspace(),
                        // API keys are usually pasted: the first line of the clipboard.
                        KEY_V if key.control => if let Ok(clip) = sex_app::clipboard::paste(&mut window) {
                            for b in clip.bytes().take_while(|b| *b != b'\n' && *b != b'\r') { gui.keychain.type_char(b); }
                        },
                        ENTER => { if gui.keychain.ready() { keychain_add(gui); } else { gui.keychain.focus = Some(field.next()); } }
                        _ => if let Some(c) = sex_app::typed(key) { gui.keychain.type_char(c); },
                    }
                    show(&mut window, &m, gui);
                    continue;
                }
                // Typing the recovery phrase to restore.
                if gui.account.restore_editing {
                    match key.code {
                        ESC => gui.account.restore_editing = false,
                        BACKSPACE => gui.account.restore_backspace(),
                        ENTER => { if candy_gui::restore_words(gui.account.restore_bytes()).1 == 24 { restore_run(&mut window, gui); } }
                        _ => if let Some(c) = sex_app::typed(key) { gui.account.restore_char(c); },
                    }
                    show(&mut window, &m, gui);
                    continue;
                }
                // Typing the account name.
                if gui.account.editing {
                    match key.code {
                        ESC => { gui.account.editing = false; m.say("Name not changed."); }
                        BACKSPACE => gui.account.backspace(),
                        ENTER => save_account_name(&mut m, gui),
                        _ => if let Some(c) = sex_app::typed(key) { gui.account.type_char(c); },
                    }
                    show(&mut window, &m, gui);
                    continue;
                }
                // When an editable Updates / Dotfiles text input is focused, route typing directly to it.
                if let Some(field) = gui.updates.focused_field {
                    match key.code {
                        ESC => {
                            gui.updates.focused_field = None;
                            m.say("Stopped editing field.");
                        }
                        TAB => {
                            gui.updates.next_field();
                        }
                        BACKSPACE => {
                            gui.updates.backspace();
                        }
                        ENTER => {
                            gui.updates.focused_field = None;
                            if field == UpdatesField::FeedUrl {
                                check_system_update(&mut window, gui, &mut m);
                            } else {
                                save_dotfiles_config(&mut window, gui, &mut m);
                            }
                        }
                        _ => {
                            if let Some(c) = sex_app::typed(key) {
                                gui.updates.type_char(c);
                            }
                        }
                    }
                    show(&mut window, &m, gui);
                    continue;
                }
                // Ctrl+P: the Shell keeps F-keys and Tab for itself, so Settings uses keys a
                // program receives.
                let page = m.page;
                let program_row = m.extra_row().filter(|_| !m.entering());
                let change = if let (Some(i), Some(nav)) = (program_row, sex_app::nav(key).filter(|n| matches!(n, Nav::Left | Nav::Right)).or((key.code == ENTER).then_some(Nav::Right))) {
                    let row = rows[i];
                    change_grant(&mut window, &mut m, &row, matches!(nav, Nav::Right));
                    load_grants(&mut window, &mut m, gui, &mut rows);
                    Change::None
                } else if m.entering() {
                    let c = match key.code { ENTER => 13, ESC => 27, BACKSPACE => 8, _ => sex_app::typed(key).unwrap_or(0) };
                    m.password_key(c)
                } else if key.control && key.code == KEY_P {
                    m.start_password();
                    Change::None
                } else if key.control && key.code == KEY_A {
                    if m.query_len > 0 {
                        gui.search_focused = true;
                        gui.search_selected = true;
                    }
                    Change::None
                } else if key.control && key.code == KEY_V {
                    if let Ok(clip) = sex_app::clipboard::paste(&mut window) {
                        if gui.search_selected {
                            m.clear_search();
                            gui.search_selected = false;
                        }
                        gui.search_focused = true;
                        for b in clip.bytes() {
                            if b == b'\n' || b == b'\r' { break; }
                            m.type_char(b);
                        }
                        m.say("Pasted.");
                    }
                    Change::None
                } else { match (sex_app::nav(key), key.code) {
                    (Some(Nav::Up), _) => { m.move_row(false); Change::None }
                    (Some(Nav::Down), _) => { m.move_row(true); Change::None }
                    (Some(Nav::Left), _) => m.step(false, key.shift),
                    (Some(Nav::Right), _) | (_, ENTER) => m.step(true, key.shift),
                    (_, TAB) | (_, PAGE_DOWN) => { m.next_page(!(key.shift && key.code == TAB)); Change::None }
                    (_, PAGE_UP) => { m.next_page(false); Change::None }
                    (_, ESC) => { m.clear_search(); gui.search_focused = false; gui.search_selected = false; Change::None }
                    (_, BACKSPACE) => {
                        if gui.search_selected {
                            m.clear_search();
                            gui.search_selected = false;
                        } else {
                            m.backspace();
                        }
                        Change::None
                    }
                    _ => {
                        if let Some(c) = sex_app::typed(key) {
                            if gui.search_selected {
                                m.clear_search();
                                gui.search_selected = false;
                            }
                            m.type_char(c);
                        }
                        Change::None
                    }
                } };
                if m.page != page {
                    let (pages, _) = model::pages();
                    gui.view = SidebarView::from_section(pages[m.page], m.page);
                    gui.scroll_y = 0;
                }
                if m.page != page && m.on_privacy() { load_grants(&mut window, &mut m, gui, &mut rows); }
                if m.page != page { hashing = m.info_page().is_some_and(|info| load_info(&mut window, &mut m, gui, info)); }
                if let Change::Password(mut typed, n) = change {
                    let result = settings::password(sex_config::secret::SET, &typed[..n]);
                    for b in typed.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
                    sex_pdx::serial_record!("[settings.password] status={}", match result { Ok(s) => s, Err(e) => e });
                    m.say(match result { Ok(sex_config::secret::OK) => "Lock password set.", Ok(_) | Err(_) => "The password could not be saved." });
                    gui.account.password_set = settings::password_set().unwrap_or(gui.account.password_set);
                }
                if let Change::Set(key_id, value) = change {
                    if persist_setting(&mut m, key_id, value, &mut generation) && m.on_privacy() {
                        load_grants(&mut window, &mut m, gui, &mut rows);
                    }
                }
                show(&mut window, &m, gui);
            }
            _ => continue,
        }
    }
}
