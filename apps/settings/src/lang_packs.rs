// SPDX-License-Identifier: GPL-3.0-only
//! Grafting and pruning Language packs for Settings › Languages.
//!
//! Graft: download the pack from its pinned address, refuse it unless it is the pinned
//! size and SHA-256, unpack only the files a pack may hold, and write them into
//! `/Machine/LanguagePacks/<locale>/` with `pack.toml` last, so a reader never sees half a
//! pack. Prune: remove that folder. Files lets only this program (the system's Settings)
//! change that folder; every program may read it.

use alloc::format;
use alloc::string::String;
use sex_app::Window;
use sex_langpacks::{unpack, Pack, Source, SPELLED_DIR};

use crate::candy_gui::languages::LanguagesState;

fn folder(locale: &str) -> String { format!("{SPELLED_DIR}/{locale}") }

/// Reads which packs are grafted: a folder named by a catalog locale holding `pack.toml`.
pub fn refresh(window: &mut Window, state: &mut LanguagesState) {
    state.grafted = [false; crate::candy_gui::languages::MAX_LANGUAGES];
    state.loaded = true;
    let Ok(entries) = sex_app::files::list(window, SPELLED_DIR.as_bytes()) else { return };
    for e in entries.iter().filter(|e| e.dir) {
        let Ok(name) = core::str::from_utf8(&e.name) else { continue };
        if !sex_langpacks::is_pack_folder(name) { continue }
        let toml = format!("{}/pack.toml", folder(name));
        if sex_app::files::stat(window, toml.as_bytes()).is_err() { continue }
        if let Some(n) = sex_langpacks::languages().position(|l| l.locale == name) {
            if let Some(slot) = state.grafted.get_mut(n) { *slot = true; }
        }
    }
    sex_pdx::serial_record!("[settings.languages.refresh] grafted={} suggested={}", state.grafted_count(), state.suggested.unwrap_or("-"));
}

/// Downloads, checks and writes one pack.
pub fn graft(window: &mut Window, pack: &Pack) -> Result<(), String> {
    let mut url = [0u8; 160];
    let n = pack.url(&mut url).ok_or_else(|| String::from("The pack's address is too long."))?;
    let url = core::str::from_utf8(&url[..n]).unwrap_or("");
    sex_pdx::serial_record!("[settings.languages.download] locale={} bytes={}", pack.locale, pack.bytes);
    let (status, body) = crate::http_get_bounded(window, url, None, sex_langpacks::MAX_DOWNLOAD)
        .map_err(|e| download_failed(pack, e))?;
    if status != 200 {
        return Err(format!("The download server answered {status} for {}.", pack.english));
    }
    unpack::verify(pack, &body).map_err(|e| String::from(e.message()))?;
    let members = unpack::members(body).map_err(|e| String::from(e.message()))?;
    let dir = folder(pack.locale);
    let _ = sex_app::files::mkdir(window, b"@/Machine");
    let _ = sex_app::files::mkdir(window, SPELLED_DIR.as_bytes());
    // A pack grafted before (an older release): it goes first, so no old file stays.
    remove_tree(window, &dir);
    sex_app::files::mkdir(window, dir.as_bytes()).map_err(|e| format!("Could not make {dir}: {}.", shown(e)))?;
    let mut wrote = 0usize;
    for m in &members {
        if let Some((sub, _)) = m.name.rsplit_once('/') {
            let _ = sex_app::files::mkdir(window, format!("{dir}/{sub}").as_bytes());
        }
        let path = format!("{dir}/{}", m.name);
        if let Err(e) = sex_app::files::write(window, path.as_bytes(), &m.data) {
            remove_tree(window, &dir);
            return Err(format!("Could not save {}: {}.", m.name, shown(e)));
        }
        wrote += m.data.len();
    }
    let _ = sex_app::files::sync(window);
    sex_pdx::serial_record!("[settings.languages.grafted] locale={} files={} bytes={}", pack.locale, members.len(), wrote);
    Ok(())
}

/// The pane's line for a download that never reached the server.
fn download_failed(pack: &Pack, why: &str) -> String {
    if why.contains("+net") {
        // Only a Settings run started without the network gets here (every Shell path
        // and Spindle's `settings` give it); say how to get one that has it.
        return format!(
            "Could not download {}: this Settings window has no network. Close it and open Settings from the menu bar.",
            pack.english
        );
    }
    format!("Could not download {}: {why}.", pack.english)
}

/// Removes one grafted pack.
pub fn prune(window: &mut Window, pack: &Pack) -> Result<(), String> {
    let dir = folder(pack.locale);
    remove_tree(window, &dir);
    let _ = sex_app::files::sync(window);
    if sex_app::files::stat(window, dir.as_bytes()).is_ok() {
        return Err(format!("Could not prune {} completely.", pack.english));
    }
    sex_pdx::serial_record!("[settings.languages.pruned] locale={}", pack.locale);
    Ok(())
}

/// A pack folder and what is in it (two levels: the pack, then `LICENCES`).
fn remove_tree(window: &mut Window, dir: &str) {
    if let Ok(entries) = sex_app::files::list(window, dir.as_bytes()) {
        for e in entries {
            let Ok(name) = core::str::from_utf8(&e.name) else { continue };
            let path = format!("{dir}/{name}");
            if e.dir {
                remove_tree(window, &path);
            } else {
                let _ = sex_app::files::remove(window, path.as_bytes());
            }
        }
    }
    let _ = sex_app::files::remove(window, dir.as_bytes());
}

fn shown(e: sex_app::files::Error) -> &'static str {
    core::str::from_utf8(sex_pdx::fs::message(e)).unwrap_or("error")
}

/// The Languages page's checkbox on the `n`th language: graft when it is not grafted,
/// prune when it is. Says what happened on the page's status line.
/// Grafts or prunes language `n`. The status-bar line for the outcome, or None when
/// nothing was tried; the pane's own line already says what happened.
pub fn toggle(window: &mut Window, state: &mut LanguagesState, n: usize) -> Option<&'static str> {
    let Some(lang) = sex_langpacks::language(n) else { return None };
    let Source::Pack(pack) = lang.source else { return None };
    let grafted = state.grafted.get(n).copied().unwrap_or(false);
    let result = if grafted { prune(window, pack) } else { graft(window, pack) };
    state.busy = None;
    refresh(window, state);
    match result {
        Ok(()) if grafted => {
            state.set_status(format!("{} pruned.", lang.english).as_bytes(), false);
            Some("Language pack pruned.")
        }
        Ok(()) => {
            state.set_status(
                format!("{} grafted. Apps check it from the next document you open.", lang.english).as_bytes(),
                false,
            );
            Some("Language pack grafted.")
        }
        Err(e) => {
            sex_pdx::serial_record!("[settings.languages.failed] locale={} why={}", pack.locale, e.as_str());
            state.set_status(e.as_bytes(), true);
            Some(if grafted { "Language pack was not pruned." } else { "Language pack was not grafted." })
        }
    }
}
