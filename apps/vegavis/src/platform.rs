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

/// A notification through Bell (on a PC: the log).
pub fn notify(summary: &str, body: &str) {
    #[cfg(target_os = "hermit")]
    { let _ = sex_std::sex_pdx::notify::post(summary.as_bytes(), body.as_bytes(), 1); }
    log(&format!("[vegavis.notify] {summary} | {body}"));
}

/// One line in the system log (the serial record on SexOS, stderr on a PC).
pub fn log(line: &str) {
    #[cfg(target_os = "hermit")]
    sex_std::sex_pdx::serial_record!("{}", line);
    #[cfg(not(target_os = "hermit"))]
    eprintln!("{line}");
}

/// The microphone while Vegavis listens, through Bell (which asks the person before
/// any program hears it). 48 kHz stereo frames gather in `frames`.
pub struct Mic {
    #[cfg(target_os = "hermit")]
    l: sex_std::sex_app::sound::Listener,
    pub frames: Vec<[i16; 2]>,
}

/// The longest question Vegavis records: two minutes.
pub const MAX_RECORDING: usize = 48_000 * 120;

impl Mic {
    #[cfg(target_os = "hermit")]
    pub fn open() -> Result<Mic, String> {
        let l = sex_std::sex_app::sound::Listener::open().ok_or_else(|| String::from("This window has no sound ring."))?;
        Ok(Mic { l, frames: Vec::new() })
    }
    /// On a PC, `VEGAVIS_MIC_WAV=FILE` plays a recording in as if it were heard.
    #[cfg(not(target_os = "hermit"))]
    pub fn open() -> Result<Mic, String> {
        let path = std::env::var("VEGAVIS_MIC_WAV").map_err(|_| String::from("The microphone needs SexOS."))?;
        let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
        let (frames, _) = vegavis_core::voice::read_wav(&bytes)?;
        Ok(Mic { frames })
    }
    /// Takes what was heard since last time; a note when Bell is still waiting for
    /// the person or there is no microphone.
    pub fn take(&mut self) -> Option<&'static str> {
        #[cfg(target_os = "hermit")]
        {
            use sex_std::sex_pdx::sound_ring as ring;
            self.l.keep();
            let mut buf = vec![[0i16; 2]; 4800];
            loop {
                let n = self.l.hear(&mut buf);
                if n == 0 || self.frames.len() >= MAX_RECORDING { break; }
                self.frames.extend_from_slice(&buf[..n]);
            }
            return match self.l.state() {
                ring::MIC_WAITING => Some("Allow Vegavis to use the microphone in Bell."),
                ring::MIC_NONE => Some("No microphone found."),
                ring::MIC_OFF => Some("The microphone is off."),
                _ => None,
            };
        }
        #[cfg(not(target_os = "hermit"))]
        None
    }
    /// Seconds recorded.
    pub fn seconds(&self) -> f32 { self.frames.len() as f32 / 48_000.0 }
}

/// An answer being read aloud: frames go into the program's sound ring as it has room.
pub struct Speaker {
    #[cfg(target_os = "hermit")]
    s: sex_std::sex_app::sound::Sound,
    queue: Vec<[i16; 2]>,
    at: usize,
}

impl Speaker {
    pub fn play(frames: Vec<[i16; 2]>, hz: u32) -> Option<Speaker> {
        #[cfg(target_os = "hermit")]
        {
            let mut s = sex_std::sex_app::sound::Sound::open()?;
            s.set_rate(hz);
            return Some(Speaker { s, queue: frames, at: 0 });
        }
        #[cfg(not(target_os = "hermit"))]
        { log(&format!("[vegavis.speak] {} frames at {hz} Hz (no speaker on a PC)", frames.len())); let _ = hz; Some(Speaker { queue: frames, at: 0 }) }
    }
    /// Feeds the ring; false once everything has played.
    pub fn feed(&mut self) -> bool {
        #[cfg(target_os = "hermit")]
        {
            if self.at < self.queue.len() {
                let n = self.s.write(&self.queue[self.at..]);
                self.at += n;
                self.s.kick();
            }
            return self.at < self.queue.len() || self.s.playing();
        }
        #[cfg(not(target_os = "hermit"))]
        { self.at = self.queue.len(); false }
    }
    pub fn stop(&mut self) {
        #[cfg(target_os = "hermit")]
        { self.s.skip(); self.s.close(); }
        self.at = self.queue.len();
    }
}

/// Model servers worth trying when none answers on this computer: Zebra's port on the
/// computer the Tether connects to (`/system/tether.host`, `HOST[:PORT]`, written by
/// Spindle's `tether`), which is the Mac that runs `zebra serve` while SexOS is tested.
/// This computer's memory in bytes, found by itself: what SexOS can lend programs
/// (SYS_STATS), or MemTotal on a PC.
pub fn memory_bytes() -> Option<u64> {
    #[cfg(target_os = "hermit")]
    { sex_std::sex_pdx::mesh_stats::memory().map(|m| m.limit_pages * 4096).filter(|b| *b > 0) }
    #[cfg(not(target_os = "hermit"))]
    {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = info.lines().find(|l| l.starts_with("MemTotal:"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
}

pub fn nearby_servers() -> Vec<String> {
    // @/system/tether.host (the @ names a system path, not one in this folder): the Tether's host, readable by every program (Spindle,
    // Whorl and Tether write it). /data/tether.conf is the older Spindle file.
    let found = ["@/system/tether.host", "/data/tether.conf"].iter().find_map(|f| std::fs::read_to_string(f).ok().and_then(|t| tether_server(&t)));
    log(&format!("[vegavis.tether] {}", found.as_deref().unwrap_or("no tether host")));
    found.into_iter().collect()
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

/// Whether a model on this computer runs on its processor. On SexOS it does until
/// Zebra drives the graphics card; a PC's Zebra may use its GPU.
pub fn models_on_cpu() -> bool {
    #[cfg(target_os = "hermit")]
    return true;
    // A PC test can say otherwise: VEGAVIS_CPU=1.
    #[cfg(not(target_os = "hermit"))]
    std::env::var_os("VEGAVIS_CPU").is_some()
}
