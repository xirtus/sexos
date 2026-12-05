// SPDX-License-Identifier: GPL-3.0-only
//! Wink, the lock screen's phone sign-in helper (`sex_pdx::wink_lock`). The Shell runs it
//! hidden, with the network right, when the person picks "Sign In with Phone..." on the
//! lock card, and hands it the challenge Files made (`BEGIN`). It then:
//!
//! 1. makes a fresh `FIDO:/` offer and sends the Shell the URL (`CODE`), which Display
//!    draws as the Leeloo sheet's code; a new one every two minutes;
//! 2. waits for the phone's Bluetooth advert (Cufflinks hears it, Files keeps it);
//! 3. opens the tunnel the advert names, over TLS, as a WebSocket;
//! 4. runs the sign-in ([`flow::sign_in`]): Noise handshake, getAssertion over the
//!    challenge, the person approves on the phone, goodbye;
//! 5. hands the phone's answer to the Shell (`ANSWER`), which gives it to Files. Only
//!    Files' check opens the lock: this program cannot.
//!
//! Then it lets the phone close the tunnel and waits for the next `BEGIN` (Try Again) or
//! for the Shell to end it. It holds no files and keeps nothing.
//!
//! Serial record: `[wink.ready]`, `[wink.begin]`, `[wink.code] version=..`,
//! `[wink.heard] tunnel=..`, `[wink.tunnel] open=1 ms=..` / `fail=..`,
//! `[wink.noise] ok=1`, `[wink.answer] bytes=..`, `[wink.failed] why=..`,
//! `[wink.bye] ms=..`.
use sex_std as _;

mod flow;

#[cfg(target_os = "hermit")]
mod helper {
    use super::flow::{self, Fail, Tunnel};
    use leeloo_wink::hybrid::{self, Advert, QrOffer, Request, WEBSOCKET_PROTOCOL};
    use leeloo_wink::qr;
    use sex_fetch::ws;
    use sex_std::sex_app::{mailbox, settings};
    use sex_std::sex_pdx::{self as pdx, app_lifecycle as lifecycle, program_store as store, wink_lock as wl, PdxMessage};
    use std::io::{ErrorKind, Read, Write};
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
    use std::os::hermit::io::AsRawFd;
    use std::time::Duration;
    use wl::{phase, why};

    const SHELL: u32 = 3;
    const ORIGIN: &str = pdx::config::schema::account::ORIGIN;
    /// How often the advert is looked for while the code shows (ms).
    const LOOK_MS: u64 = 150;
    /// How long the phone gets to close the tunnel after our goodbye (ms).
    const GOODBYE_MS: u64 = 3_000;

    /// Fresh random bytes: RDRAND, mixed with the time stamp counter (as Tatami's Wink).
    fn random<const N: usize>() -> [u8; N] {
        let mut out = [0u8; N];
        for chunk in out.chunks_mut(8) {
            let mut v: u64 = 0;
            let mut ok: u8 = 0;
            for _ in 0..10 {
                unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok); }
                if ok != 0 { break; }
            }
            let t = unsafe { core::arch::x86_64::_rdtsc() };
            v ^= t.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
            chunk.copy_from_slice(&v.to_le_bytes()[..chunk.len()]);
        }
        out
    }

    fn now_s() -> u64 { pdx::civil_time_ms().map(|ms| ms / 1000).unwrap_or(0) }

    enum Said { Begin([u8; 32]), Quit }

    struct Shell { me: (u32, u32), begin: core::cell::RefCell<wl::Assembler<32>> }
    impl Shell {
        /// What the Shell said since the last look, without waiting. Messages for other
        /// tasks of this program go to the mailbox.
        fn listen(&self) -> Option<Said> {
            let ours = |m: &PdxMessage| m.caller_pd == SHELL;
            let mut last = None;
            let mut take = |m: PdxMessage| -> bool {
                if lifecycle::close_requested(m.type_id, m.caller_pd, [m.arg0, m.arg1, m.arg2], self.me.0, self.me.1) { last = Some(Said::Quit); return true; }
                if m.type_id == wl::OP_WINK && wl::decode(m.arg0).is_some_and(|(k, _, _)| k == wl::BEGIN) {
                    if let Some(h) = self.begin.borrow_mut().push(m.arg0, m.arg1, m.arg2) { last = Some(Said::Begin(h.try_into().unwrap())); }
                }
                false
            };
            while let Some(m) = mailbox::take(ours) { if take(m) { return last; } }
            while let Some(m) = pdx::pdx_try_listen_raw(0) {
                if !ours(&m) { mailbox::put(m); continue; }
                if take(m) { return last; }
            }
            if store::record_call(store::RECORD_STOP_REQUESTED, 0, 0).1 != 0 { return Some(Said::Quit); }
            last
        }

        fn tell(&self, arg0: u64, arg1: u64, arg2: u64) -> bool {
            for _ in 0..1000 {
                match pdx::pdx_call_checked(pdx::SLOT_SHELL, wl::OP_WINK, arg0, arg1, arg2) {
                    Ok(_) => return true,
                    Err(pdx::ERR_SERVICE_NOT_READY) => pdx::sys_yield(),
                    Err(_) => return false,
                }
            }
            false
        }
        fn state(&self, p: u8, w: u8, seconds: u64) { self.tell(wl::word(wl::STATE, p, w as u16), seconds, 0); }
        fn code(&self, url: &str) { for (a, b, c) in wl::parts(wl::CODE, url.as_bytes()) { self.tell(a, b, c); } }
        fn answer(&self, bytes: &[u8]) -> bool { wl::parts(wl::ANSWER, bytes).all(|(a, b, c)| self.tell(a, b, c)) }
    }

    /// A WebSocket over TLS, read in short slices so the Shell is heard in between.
    struct Socket<'a> { s: TcpStream, reader: ws::Reader, mask: [u8; 4], shell: &'a Shell, start: std::time::Instant }
    impl Tunnel for Socket<'_> {
        fn send(&mut self, m: &[u8]) -> Result<(), Fail> {
            self.s.write_all(&ws::frame(ws::BINARY, m, self.mask)).map_err(|_| Fail::Why(why::PHONE_LEFT))
        }
        fn recv(&mut self, wait_ms: u64) -> Result<Option<Vec<u8>>, Fail> {
            // A BEGIN now is ignored: the Shell sends one only while the code shows.
            if matches!(self.shell.listen(), Some(Said::Quit)) { return Err(Fail::Cancelled); }
            if let Some(m) = self.event()? { return Ok(Some(m)); }
            let _ = self.s.set_read_timeout(Some(Duration::from_millis(wait_ms.max(1))));
            let mut buf = [0u8; 4096];
            match self.s.read(&mut buf) {
                Ok(0) => Err(Fail::Why(why::PHONE_LEFT)),
                Ok(n) => { self.reader.push(&buf[..n]); self.event() }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => Ok(None),
                Err(_) => Err(Fail::Why(why::PHONE_LEFT)),
            }
        }
        fn now_ms(&self) -> u64 { self.start.elapsed().as_millis() as u64 }
    }
    impl Socket<'_> {
        fn event(&mut self) -> Result<Option<Vec<u8>>, Fail> {
            loop {
                match self.reader.next() {
                    Ok(Some(ws::Event::Binary(b))) => return Ok(Some(b)),
                    // The relay may check we are still there; answer as a browser would.
                    Ok(Some(ws::Event::Ping(p))) => { let _ = self.s.write_all(&ws::frame(ws::PONG, &p, self.mask)); }
                    Ok(Some(ws::Event::Close(code, _))) => {
                        pdx::serial_record!("[wink.tunnel] close={}", code);
                        return Err(Fail::Why(why::PHONE_LEFT));
                    }
                    Ok(Some(_)) => continue,
                    Ok(None) => return Ok(None),
                    Err(_) => return Err(Fail::Why(why::BROKEN)),
                }
            }
        }
        /// Lets the phone hang up first; closes after [`GOODBYE_MS`] if it has not.
        fn goodbye(mut self) {
            let t = std::time::Instant::now();
            let _ = self.s.set_read_timeout(Some(Duration::from_millis(250)));
            let mut buf = [0u8; 1024];
            while t.elapsed().as_millis() < GOODBYE_MS as u128 {
                match self.s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        self.reader.push(&buf[..n]);
                        if matches!(self.event(), Err(_)) { break; }
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                    Err(_) => break,
                }
            }
            let _ = self.s.write_all(&ws::frame(ws::CLOSE, &ws::close_payload(1000, ""), self.mask));
            pdx::serial_record!("[wink.bye] ms={}", t.elapsed().as_millis());
        }
    }

    /// The handshake request without its Origin line: as on the Mac, where the phone was
    /// proven, and as Chrome's own hybrid client sends it.
    fn without_origin(req: Vec<u8>) -> Vec<u8> {
        let mut out = Vec::with_capacity(req.len());
        for line in req.split_inclusive(|&b| b == b'\n') {
            if line.len() >= 7 && line[..7].eq_ignore_ascii_case(b"origin:") { continue; }
            out.extend_from_slice(line);
        }
        out
    }

    /// TCP to the relay, IPv4 addresses first (an IPv6 one with no route was the likely
    /// cause of slow tunnels in the Tatami runs), each given ten seconds.
    fn connect(host: &str, port: u16) -> Result<TcpStream, u8> {
        let mut addrs: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(|_| why::NETWORK)?.collect();
        addrs.sort_by_key(|a| a.is_ipv6());
        for a in addrs {
            if let Ok(s) = TcpStream::connect_timeout(&a, Duration::from_secs(10)) { return Ok(s); }
            pdx::serial_record!("[wink.tunnel] next_address v6={}", a.is_ipv6() as u8);
        }
        Err(why::NETWORK)
    }

    fn open<'a>(url: &str, mask: [u8; 4], shell: &'a Shell) -> Result<Socket<'a>, u8> {
        let target = ws::parse(url).ok_or(why::BROKEN)?;
        let start = std::time::Instant::now();
        let mut s = connect(&target.host, target.port)?;
        let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
        if target.secure && unsafe { sex_std::sys::sys_tls_start(s.as_raw_fd(), target.host.as_ptr(), target.host.len()) } != 0 {
            pdx::serial_record!("[wink.tunnel] fail=tls");
            return Err(why::NETWORK);
        }
        let (req, key) = ws::handshake(&target, &random::<16>(), ORIGIN, &[WEBSOCKET_PROTOCOL], None);
        s.write_all(&without_origin(req)).map_err(|_| why::NETWORK)?;
        let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
        let mut head = Vec::new();
        let mut buf = [0u8; 2048];
        let (h, at) = loop {
            if start.elapsed().as_secs() > 30 { return Err(why::NETWORK); }
            match s.read(&mut buf) {
                Ok(0) => { pdx::serial_record!("[wink.tunnel] fail=closed bytes={}", head.len()); return Err(why::NETWORK); }
                Ok(n) => head.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {
                    if matches!(shell.listen(), Some(Said::Quit)) { return Err(why::NONE); }
                    continue;
                }
                Err(_) => return Err(why::NETWORK),
            }
            match sex_fetch::parse_head(&head) {
                Ok(Some(found)) => break found,
                Ok(None) if head.len() < 16 * 1024 => continue,
                _ => return Err(why::BROKEN),
            }
        };
        if ws::check(&h, &key, &[WEBSOCKET_PROTOCOL]).is_err() {
            let status = head.get(9..12).and_then(|s| core::str::from_utf8(s).ok()).unwrap_or("-");
            pdx::serial_record!("[wink.tunnel] fail=refused status={}", status);
            return Err(why::NETWORK);
        }
        pdx::serial_record!("[wink.tunnel] open=1 ms={}", start.elapsed().as_millis());
        let mut reader = ws::Reader::default();
        reader.push(&head[at..]);
        Ok(Socket { s, reader, mask, shell, start })
    }

    fn fresh() -> Option<(QrOffer, String)> {
        for _ in 0..4 {
            if let Ok(offer) = QrOffer::new(&random::<32>(), random::<16>(), now_s(), Request::GetAssertion) {
                let url = offer.url();
                // Display draws it: make sure it is a code Display can draw.
                if url.len() <= wl::URL_MAX && qr::fido_code(&url).is_ok() { return Some((offer, url)); }
            }
        }
        None
    }

    enum End { Answer, Failed(u8), Again([u8; 32]), Quit }

    /// One sign-in: the code until the phone is heard, then the tunnel.
    fn run(shell: &Shell, hash: [u8; 32]) -> End {
        let Some((mut offer, url)) = fresh() else { return End::Failed(why::BROKEN) };
        let mut version = 1u32;
        shell.code(&url);
        pdx::serial_record!("[wink.code] version={} len={}", version, url.len());
        let left = |made: u64| hybrid::OFFER_LIFETIME.saturating_sub(now_s().saturating_sub(made));
        let mut made = now_s();
        let mut told = u64::MAX;
        let mut last_advert = 0u32;
        let advert: Advert = loop {
            match shell.listen() {
                Some(Said::Quit) => return End::Quit,
                Some(Said::Begin(h)) => return End::Again(h),
                None => {}
            }
            if offer.expired(now_s()) {
                // A fresh code; the old one is no good to anyone now.
                let Some((o, url)) = fresh() else { return End::Failed(why::BROKEN) };
                offer = o;
                made = now_s();
                version += 1;
                shell.code(&url);
                pdx::serial_record!("[wink.code] version={} len={}", version, url.len());
            }
            let secs = left(made);
            if secs != told { told = secs; shell.state(phase::CODE, why::NONE, secs); }
            if let Some((seq, bytes)) = settings::wink_advert(last_advert) {
                last_advert = seq;
                if let Ok(a) = offer.match_advert(&bytes, now_s()) { break a; }
            }
            let _ = pdx::sys_wait_self_ticks(LOOK_MS);
        };
        shell.state(phase::CONNECTING, why::NONE, 0);
        let url = offer.connect_url(&advert);
        pdx::serial_record!("[wink.heard] tunnel={}", ws::parse(&url).map(|u| u.host).unwrap_or_default());
        let mask = random::<4>();
        let mut socket = match open(&url, mask, shell) {
            Ok(s) => s,
            Err(why::NONE) => return End::Quit,
            Err(w) => return End::Failed(w),
        };
        let result = flow::sign_in(&offer, &advert, &mut socket, hash, random::<32>(), |p| shell.state(p, why::NONE, 0));
        let end = match result {
            Ok(answer) => {
                pdx::serial_record!("[wink.answer] bytes={}", answer.len());
                if shell.answer(&answer) { End::Answer } else { End::Failed(why::BROKEN) }
            }
            Err(Fail::Cancelled) => End::Quit,
            Err(Fail::Why(w)) => End::Failed(w),
        };
        socket.goodbye();
        end
    }

    pub fn serve() {
        let me = sex_std::identity();
        pdx::serial_record!("[wink.ready] target={} task={}", me.0, me.1);
        let shell = Shell { me, begin: core::cell::RefCell::new(wl::Assembler::new()) };
        let mut next: Option<[u8; 32]> = None;
        loop {
            let hash = match next.take() {
                Some(h) => h,
                None => match shell.listen() {
                    Some(Said::Quit) => return,
                    Some(Said::Begin(h)) => h,
                    None => { let _ = pdx::sys_wait_self_ticks(1_000); continue; }
                },
            };
            pdx::serial_record!("[wink.begin]");
            match run(&shell, hash) {
                End::Quit => return,
                End::Again(h) => next = Some(h),
                End::Answer => {}
                End::Failed(w) => {
                    pdx::serial_record!("[wink.failed] why={}", w);
                    shell.state(phase::FAILED, w, 0);
                }
            }
        }
    }
}

fn main() {
    #[cfg(target_os = "hermit")]
    helper::serve();
    #[cfg(not(target_os = "hermit"))]
    println!("wink runs on SexOS, started by the Shell for phone sign-in on the lock screen");
}
