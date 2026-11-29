// SPDX-License-Identifier: GPL-3.0-only
//! What differs between SexOS and a host build: Loom's Save and Open dialogs, opening
//! programs, and the clock. Files in Vegavis's own folder are plain `std::fs` on both.
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

/// "Sunday 29 November 2026, 09:41 UTC".
pub fn time_text(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let (y, m, d) = civil(days);
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
    let s = secs % 86_400;
    format!("{} {} {} {}, {:02}:{:02} UTC", DAYS[(days.rem_euclid(7)) as usize], d, MONTHS[(m - 1) as usize], y, s / 3600, s / 60 % 60)
}

/// Days since 1970 to (year, month, day), Howard Hinnant's algorithm.
pub fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// "Today", "Yesterday", "3 days ago", or a date, for the sidebar.
pub fn ago(then: u64, now: u64) -> String {
    if then == 0 { return String::new(); }
    let days = (now / 86_400) as i64 - (then / 86_400) as i64;
    match days {
        i64::MIN..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => format!("{days} days ago"),
        _ => { let (y, m, d) = civil((then / 86_400) as i64); format!("{d:02}.{m:02}.{y}") }
    }
}

/// One line in the system log (the serial record on SexOS, stderr on a PC).
/// A notification through Bell (on a PC: the log).
pub fn notify(summary: &str, body: &str) {
    #[cfg(target_os = "hermit")]
    { let _ = sex_std::sex_pdx::notify::post(summary.as_bytes(), body.as_bytes(), 1); }
    log(&format!("[vegavis.notify] {summary} | {body}"));
}

pub fn log(line: &str) {
    #[cfg(target_os = "hermit")]
    sex_std::sex_pdx::serial_record!("{}", line);
    #[cfg(not(target_os = "hermit"))]
    eprintln!("{line}");
}

/// Model servers worth trying when none answers on this computer: Zebra's port on the
/// computer the Tether connects to (`/data/tether.conf`, `HOST[:PORT]`, written by
/// Spindle's `tether`), which is the Mac that runs `zebra serve` while SexOS is tested.
pub fn nearby_servers() -> Vec<String> {
    std::fs::read_to_string("/data/tether.conf").ok().and_then(|t| tether_server(&t)).into_iter().collect()
}

fn tether_server(conf: &str) -> Option<String> {
    let line = conf.lines().map(str::trim).find(|l| !l.is_empty())?;
    let host = match line.rsplit_once(':') { Some((h, p)) if p.parse::<u16>().is_ok() => h, _ => line };
    let ok = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    ok.then(|| format!("http://{host}:8080/v1"))
}

#[cfg(target_os = "hermit")]
mod sexos {
    use sex_std::sex_app::files::{pick, Pick};
    use sex_std::sex_pdx::fs::PATH_BYTES;

    fn ask(mode: Pick, suggestion: &str) -> Option<String> {
        let mut out = [0u8; PATH_BYTES];
        let window = sex_std::window();
        let p = pick(window, mode, suggestion.as_bytes(), &mut out).ok()?;
        Some(String::from_utf8_lossy(p).into_owned())
    }
    /// Loom's Save As dialog; the answer is a path this run may write (`@/...`).
    pub fn pick_save(suggestion: &str) -> Option<String> { ask(Pick::Save, suggestion) }
    /// Loom's Open dialog.
    pub fn pick_open() -> Option<String> { ask(Pick::Open, "") }
    /// Loom's folder chooser, for a chat's project folder.
    pub fn pick_folder() -> Option<String> { ask(Pick::Folder, "") }
    pub fn open_program(name: &str, argument: &str) -> Result<(), String> {
        static COOKIE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0x7E6A_0000);
        let cookie = COOKIE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        sex_std::sex_app::launch::run(name.as_bytes(), argument.as_bytes(), false, cookie).map_err(|e| format!("{e:?}"))
    }
}

#[cfg(not(target_os = "hermit"))]
mod host {
    // Host builds draw screenshots and run tests; dialogs answer "cancelled".
    pub fn pick_save(_suggestion: &str) -> Option<String> { None }
    pub fn pick_open() -> Option<String> { None }
    pub fn pick_folder() -> Option<String> { None }
    pub fn open_program(name: &str, _argument: &str) -> Result<(), String> { Err(format!("{name} is a SexOS program.")) }
}

#[cfg(target_os = "hermit")]
pub use sexos::*;
#[cfg(not(target_os = "hermit"))]
pub use host::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tether_conf_names_the_server() {
        assert_eq!(tether_server("192.168.1.177:7177\n").as_deref(), Some("http://192.168.1.177:8080/v1"));
        assert_eq!(tether_server("  mac.local\n").as_deref(), Some("http://mac.local:8080/v1"));
        assert_eq!(tether_server("").as_deref(), None);
        assert_eq!(tether_server("bad host/x:1").as_deref(), None);
    }
    #[test]
    fn clock() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(time_text(1_795_945_995), "Sunday 29 November 2026, 09:53 UTC");
        assert_eq!(ago(1_795_945_995, 1_795_945_995 + 86_400), "Yesterday");
        assert_eq!(ago(1_700_000_000, 1_795_945_995), "14.11.2023");
    }
}
