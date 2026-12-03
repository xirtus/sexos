//! Serves the open-internet flows: TCP flows (outbound, or listening for a peer) and
//! UDP sockets, over IPv4 or IPv6, each held by one caller under the caller's own
//! number for it. A client's bytes pass through its own BOOT region, and
//! each call is served in one turn.
use crate::jobs::Identity;
use sex_net::{dns_secure, Address, Answers, Engine, OpenBuffers, OpenState};
use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE};
use sex_pdx::web as w;
use sex_tls::open::{ClientCache, Session, Stage};
use sex_tls::Failure;

extern crate alloc;
use alloc::vec::Vec;

#[path = "loopback.rs"]
pub mod loopback;
#[path = "tcp_autotune.rs"]
pub mod tcp_autotune;
#[path = "portal.rs"]
pub mod portal;
#[allow(dead_code)]
#[path = "lan_drop.rs"]
pub mod lan_drop;
#[allow(dead_code)]
#[path = "vpn_policy.rs"]
pub mod vpn_policy;
#[allow(dead_code)]
#[path = "x9_mux.rs"]
pub mod x9_mux;
#[allow(dead_code)]
#[path = "wireguard_fast.rs"]
pub mod wireguard_fast;
#[allow(dead_code)]
#[path = "doh_doq.rs"]
pub mod doh_doq;
#[allow(dead_code)]
#[path = "qos_shaper.rs"]
pub mod qos_shaper;
#[allow(dead_code)]
#[path = "net_pipeline.rs"]
pub mod net_pipeline;

// Room for a name's A and AAAA questions and both their answers at once.
static mut DNS_RX: [u8; 2048] = [0; 2048];
static mut DNS_TX: [u8; 1024] = [0; 1024];
static mut DNS_RX_META: [sex_net::DnsMetadata; 4] = [sex_net::DnsMetadata::EMPTY; 4];
static mut DNS_TX_META: [sex_net::DnsMetadata; 4] = [sex_net::DnsMetadata::EMPTY; 4];
static mut L1_DNS_CACHE: crate::dns_cache::DnsCache = crate::dns_cache::DnsCache::new();
static mut LOOPBACK: loopback::LoopbackTable = loopback::LoopbackTable::new();

#[inline]
fn l1_dns_cache() -> &'static mut crate::dns_cache::DnsCache {
    unsafe { &mut *core::ptr::addr_of_mut!(L1_DNS_CACHE) }
}

#[inline]
fn loopback_table() -> &'static mut loopback::LoopbackTable {
    unsafe { &mut *core::ptr::addr_of_mut!(LOOPBACK) }
}
const _: () = assert!(sex_net::PROGRAM_PORT_MAX == w::PROGRAM_PORT_MAX);

/// Flows are made when a caller asks and none is free, and kept for the next caller.
/// This many is a ceiling against one runaway program, not a working limit: about
/// 100 KiB each, made only as needed.
const MAX_FLOWS: usize = 4096;
/// The same ceiling for UDP sockets (about 32 KiB each).
const MAX_SOCKETS: usize = 4096;
/// Program runs Shell has bound to the network, by row: the run's task.
const PROGRAM_ROWS: usize = sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program);
/// A question to the resolver is one at a time; another caller waits this long at most.
const RESOLVE_HOLD_TICKS: u64 = 5_000;
/// Internal identity owning a flow used for DoT/DoH secure DNS resolution.
const SECURE_DNS_OWNER: Identity = Identity { pd: u32::MAX, task: 0xD15 };

#[derive(Clone, Copy, PartialEq, Eq)]
enum SecurePhase { Connecting, Handshake, Exchange, Done }

struct SecureResolve {
    who: Identity,
    host: [u8; 253],
    host_len: usize,
    flow: usize,
    phase: SecurePhase,
    lookup: dns_secure::Lookup,
    req: Vec<u8>,
    req_sent: usize,
    result: Option<Result<Answers, ()>>,
}

/// One flow of the service: who holds it (and under which of their own numbers) and,
/// when encrypted, its TLS session and the wire bytes still to send. `listening` is the
/// port a listening flow listens on.
struct Slot {
    owner: Option<(Identity, u8)>,
    listening: u16,
    loopback: Option<loopback::LoopbackHandle>,
    remote: Option<loopback::PoolKey>,
    pooled: bool,
    tls: Option<Session>,
    told: bool,
    out: [u8; 1400],
    out_at: usize,
    out_len: usize,
    autotune: tcp_autotune::TcpAutotune,
    telemetry: tcp_autotune::FlowTelemetry,
}
impl Slot {
    /// A slot for a new flow. Its TLS session, when it has one, sizes its own queues.
    fn new() -> Option<Slot> {
        Some(Slot {
            owner: None,
            listening: 0,
            loopback: None,
            remote: None,
            pooled: false,
            tls: None,
            told: false,
            out: [0; 1400],
            out_at: 0,
            out_len: 0,
            autotune: tcp_autotune::TcpAutotune::new(),
            telemetry: tcp_autotune::FlowTelemetry::new(),
        })
    }
    /// Moves encrypted bytes between flow `i` and its session.
    fn pump(&mut self, i: usize, engine: &mut Engine<'static>) {
        let Some(tls) = self.tls.as_mut() else { return };
        for _ in 0..4 {
            let mut chunk = [0u8; 1400];
            let room = tls.wire_room().min(chunk.len());
            let mut drained = false;
            if let Some(lb) = self.loopback {
                let table = loopback_table();
                if room > 0 {
                    match table.recv(lb, &mut chunk[..room]) {
                        Ok(0) | Err(_) => drained = true,
                        Ok(n) => tls.offer_wire(&chunk[..n]),
                    }
                }
                if drained && matches!(table.state(lb), loopback::LoopbackState::PeerClosed | loopback::LoopbackState::Closed) {
                    tls.peer_closed();
                }
                tls.poll();
                if self.out_at == self.out_len { self.out_len = tls.take_wire(&mut self.out); self.out_at = 0; }
                if self.out_at < self.out_len {
                    if let Ok(n) = table.send(lb, &self.out[self.out_at..self.out_len]) { self.out_at += n; }
                }
            } else {
                if room > 0 {
                    match engine.open_receive(i, &mut chunk[..room]) { Ok(0) | Err(_) => drained = true, Ok(n) => tls.offer_wire(&chunk[..n]) }
                }
                // Closed only once the flow holds nothing more for the session.
                if drained && matches!(engine.open_state(i), OpenState::PeerClosed | OpenState::Closed) { tls.peer_closed(); }
                tls.poll();
                if self.out_at == self.out_len { self.out_len = tls.take_wire(&mut self.out); self.out_at = 0; }
                if self.out_at < self.out_len {
                    if let Ok(n) = engine.open_send(i, &self.out[self.out_at..self.out_len]) { self.out_at += n; }
                }
            }
        }
        // What the site agreed to, once per session: the version, suite and key exchange.
        if !self.told && tls.stage() == Stage::Ready {
            self.told = true;
            let alpn = tls.alpn().and_then(|p| core::str::from_utf8(p).ok()).unwrap_or("none");
            let resumed = tls.resumed() as u8;
            if let Some((version, suite, group)) = tls.agreed() {
                sex_pdx::serial_record!("[net.tls.agreed] flow={} version={:?} suite={:?} group={:?} resumed={} alpn={}", i, version, suite, group, resumed, alpn);
            }
        }
    }
    fn free(&mut self, i: usize, engine: Option<&mut Engine<'static>>) {
        if self.listening != 0 {
            loopback_table().unlisten(self.listening, i);
        }
        if let Some(lb) = self.loopback.take() {
            loopback_table().close(lb);
        }
        self.owner = None;
        self.listening = 0;
        self.remote = None;
        self.pooled = false;
        self.tls = None;
        self.out_at = 0; self.out_len = 0;
        self.autotune.reset();
        self.telemetry.reset();
        if let Some(e) = engine { e.open_close(i); }
    }
}
pub struct Service {
    bound: [u32; PROGRAM_ROWS],
    slots: Vec<Slot>,
    sockets: Vec<Option<(Identity, u8)>>,
    /// Program UDP sends and receipts logged so far (diagnostics).
    udp_logged: u32,
    udp_got: u32,
    resolving: Option<(Identity, u64)>,
    secure_resolve: Option<SecureResolve>,
    secure_dns_seq: u16,
    tls_cache: Option<ClientCache>,
    keepalive: loopback::KeepAlivePool,
    attached: bool,
    announced: bool,
    announced6: bool,
    tls_used: bool,
    pub time: crate::clock_sync::Sync,
}
fn dns_mode_code(mode: dns_secure::Mode) -> u32 {
    if mode == dns_secure::Mode::Plain { return w::DNS_MODE_PLAIN; }
    if mode == dns_secure::PRESETS[0].1 { return w::DNS_MODE_DOT_CLOUDFLARE; }
    if mode == dns_secure::PRESETS[0].2 { return w::DNS_MODE_DOH_CLOUDFLARE; }
    if mode == dns_secure::PRESETS[1].1 { return w::DNS_MODE_DOT_QUAD9; }
    if mode == dns_secure::PRESETS[1].2 { return w::DNS_MODE_DOH_QUAD9; }
    if mode == dns_secure::PRESETS[2].1 { return w::DNS_MODE_DOT_GOOGLE; }
    if mode == dns_secure::PRESETS[2].2 { return w::DNS_MODE_DOH_GOOGLE; }
    w::DNS_MODE_PLAIN
}
fn dns_mode_from_code(code: u32) -> Option<dns_secure::Mode> {
    match code {
        w::DNS_MODE_PLAIN => Some(dns_secure::Mode::Plain),
        w::DNS_MODE_DOT_CLOUDFLARE => Some(dns_secure::PRESETS[0].1),
        w::DNS_MODE_DOH_CLOUDFLARE => Some(dns_secure::PRESETS[0].2),
        w::DNS_MODE_DOT_QUAD9 => Some(dns_secure::PRESETS[1].1),
        w::DNS_MODE_DOH_QUAD9 => Some(dns_secure::PRESETS[1].2),
        w::DNS_MODE_DOT_GOOGLE => Some(dns_secure::PRESETS[2].1),
        w::DNS_MODE_DOH_GOOGLE => Some(dns_secure::PRESETS[2].2),
        _ => None,
    }
}
fn address(family: u8, bytes: &[u8]) -> Option<Address> {
    match family {
        w::FAMILY_V4 => Some(Address::V4(bytes.try_into().ok()?)),
        w::FAMILY_V6 => Some(Address::V6(bytes.try_into().ok()?)),
        _ => None,
    }
}
fn put(out: &mut [u8], a: Address) {
    match a { Address::V4(a) => w::put_address(out, w::FAMILY_V4, &a), Address::V6(a) => w::put_address(out, w::FAMILY_V6, &a) }
}
fn hex6(a: &[u8; 16]) -> [u16; 8] { core::array::from_fn(|i| u16::from_be_bytes([a[2 * i], a[2 * i + 1]])) }
fn program_index(target: u32) -> Option<usize> {
    sex_pdx::app_catalog::INCARNATIONS.iter().filter(|i| i.app == sex_pdx::app_catalog::App::Program).position(|i| i.target == target)
}
impl Service {
    pub const fn new() -> Self {
        Self {
            bound: [0; PROGRAM_ROWS],
            slots: Vec::new(),
            udp_logged: 0,
            udp_got: 0,
            sockets: Vec::new(),
            resolving: None,
            secure_resolve: None,
            secure_dns_seq: 1,
            tls_cache: None,
            keepalive: loopback::KeepAlivePool::new(),
            attached: false,
            announced: false,
            announced6: false,
            tls_used: false,
            time: crate::clock_sync::Sync::new(),
        }
    }
    fn tls_cache(&mut self) -> &ClientCache {
        self.tls_cache.get_or_insert_with(ClientCache::new)
    }
    /// The IP stack under the service was replaced (Wi-Fi came up or went down):
    /// flows, sockets and the lease note belonged to the old one. Run-Shell bindings stay.
    pub fn reset(&mut self) { self.reset_link() }
    /// A free flow for a new connection or listener (not `except`): one the stack is done
    /// with first, so a connection still finishing is left to finish; then a new one.
    fn free_slot(&mut self, engine: &mut Engine<'static>, except: Option<usize>) -> Option<usize> {
        let free = |i: usize, s: &Slot| s.owner.is_none() && !s.pooled && Some(i) != except;
        self.slots.iter().enumerate().position(|(i, s)| free(i, s) && engine.open_idle(i))
            .or_else(|| self.grow(engine))
            .or_else(|| self.slots.iter().enumerate().position(|(i, s)| free(i, s)))
            .or_else(|| {
                let idx = self.slots.iter().enumerate().position(|(i, s)| s.pooled && Some(i) != except)?;
                self.keepalive.remove_flow(idx);
                self.slots[idx].free(idx, Some(engine));
                Some(idx)
            })
    }
    /// One more UDP socket.
    fn grow_sockets(&mut self, engine: &mut Engine<'static>) -> Option<usize> {
        if self.sockets.len() >= MAX_SOCKETS { return None; }
        self.sockets.try_reserve(1).ok()?;
        let i = engine.open_add_udp().ok()?;
        debug_assert_eq!(i, self.sockets.len());
        self.sockets.push(None);
        Some(i)
    }
    /// One more flow, when every flow made so far is held.
    fn grow(&mut self, engine: &mut Engine<'static>) -> Option<usize> {
        if self.slots.len() >= MAX_FLOWS { return None; }
        self.slots.try_reserve(1).ok()?;
        let slot = Slot::new()?;
        let i = engine.open_add_flow().ok()?;
        // The engine's flows and these slots are made together, one for one.
        debug_assert_eq!(i, self.slots.len());
        self.slots.push(slot);
        sex_pdx::serial_record!("[net.open.flows] made={}", self.slots.len());
        Some(i)
    }
    /// The link went away and its stack with it (a USB adapter pulled out): every flow and
    /// socket is gone. Programs keep their right to the network for the next link.
    pub fn reset_link(&mut self) {
        let bound = self.bound;
        let mut time = core::mem::replace(&mut self.time, crate::clock_sync::Sync::new());
        let tls_cache = self.tls_cache.take();
        time.reset();
        l1_dns_cache().clear();
        loopback_table().clear();
        *self = Self::new();
        self.bound = bound;
        self.time = time;
        self.tls_cache = tls_cache;
    }
    pub fn busy(&self) -> bool { self.slots.iter().any(|s| s.tls.is_some()) || self.secure_resolve.is_some() }

    #[inline]
    fn memory_pressure(&self) -> tcp_autotune::MemoryPressure {
        let active = self.slots.iter().filter(|s| s.owner.is_some() || s.pooled).count();
        if active >= MAX_FLOWS * 3 / 4 {
            tcp_autotune::MemoryPressure::High
        } else if active >= MAX_FLOWS / 2 {
            tcp_autotune::MemoryPressure::Moderate
        } else {
            tcp_autotune::MemoryPressure::None
        }
    }

    /// Returns per-flow telemetry (RTT µs, TX/RX bytes, instantaneous Mbps,
    /// autotuned receive window) for Monitor / Tatami observability.
    #[allow(dead_code)]
    pub fn flow_telemetry(&self, slot: usize) -> Option<tcp_autotune::FlowTelemetrySnapshot> {
        let s = self.slots.get(slot)?;
        if s.owner.is_none() && !s.pooled {
            return None;
        }
        Some(s.telemetry.snapshot(&s.autotune))
    }

    /// Returns aggregate network flow telemetry across all active flows.
    #[allow(dead_code)]
    pub fn aggregate_telemetry(&self) -> tcp_autotune::NetTelemetrySummary {
        let mut summary = tcp_autotune::NetTelemetrySummary::default();
        let mut rtt_sum: u64 = 0;
        for s in &self.slots {
            if s.owner.is_none() && !s.pooled {
                continue;
            }
            let snap = s.telemetry.snapshot(&s.autotune);
            summary.active_flows = summary.active_flows.saturating_add(1);
            summary.total_tx_bytes = summary.total_tx_bytes.saturating_add(snap.tx_bytes);
            summary.total_rx_bytes = summary.total_rx_bytes.saturating_add(snap.rx_bytes);
            summary.total_rx_mbps_x100 = summary.total_rx_mbps_x100.saturating_add(snap.rx_mbps_x100);
            summary.total_tx_mbps_x100 = summary.total_tx_mbps_x100.saturating_add(snap.tx_mbps_x100);
            rtt_sum = rtt_sum.saturating_add(snap.rtt_us as u64);
            if snap.rcv_win > summary.max_rcv_win {
                summary.max_rcv_win = snap.rcv_win;
            }
        }
        if summary.active_flows > 0 {
            summary.avg_rtt_us = (rtt_sum / summary.active_flows as u64) as u32;
        }
        summary
    }
    fn pump_secure_resolve(&mut self, engine: &mut Engine<'static>) {
        let Some(mut sr) = self.secure_resolve.take() else { return };
        let flow = sr.flow;
        match sr.phase {
            SecurePhase::Connecting => match engine.open_state(flow) {
                OpenState::Open => {
                    let server_name = sr.lookup.mode().server_name().unwrap_or("");
                    let alpn: &[&[u8]] = match sr.lookup.mode() {
                        dns_secure::Mode::Https { .. } => &[b"http/1.1"],
                        _ => &[b"dot"],
                    };
                    let started = Self::seed_and_time().and_then(|(mut seed, seconds)| {
                        let cache = self.tls_cache();
                        Session::start_with_cache(server_name, &mut seed, seconds, alpn, cache).ok()
                    });
                    if let Some(session) = started {
                        let slot = &mut self.slots[flow];
                        slot.tls = Some(session);
                        slot.told = false;
                        self.tls_used = true;
                        sr.phase = SecurePhase::Handshake;
                    } else {
                        self.slots[flow].free(flow, Some(engine));
                        sr.result = Some(Err(()));
                        sr.phase = SecurePhase::Done;
                    }
                }
                OpenState::Opening => {}
                OpenState::PeerClosed | OpenState::Closed => {
                    self.slots[flow].free(flow, Some(engine));
                    sr.result = Some(Err(()));
                    sr.phase = SecurePhase::Done;
                }
            },
            SecurePhase::Handshake => {
                let stage = self.slots[flow].tls.as_ref().map(|t| t.stage());
                match stage {
                    Some(Stage::Ready) => { sr.phase = SecurePhase::Exchange; }
                    Some(Stage::Handshake) => {}
                    _ => {
                        self.slots[flow].free(flow, Some(engine));
                        sr.result = Some(Err(()));
                        sr.phase = SecurePhase::Done;
                    }
                }
            }
            SecurePhase::Exchange => {
                if let Some(tls) = self.slots[flow].tls.as_mut() {
                    if sr.req_sent < sr.req.len() {
                        let n = tls.send(&sr.req[sr.req_sent..]);
                        sr.req_sent += n;
                        if sr.req_sent == sr.req.len() { tls.finish_request(); }
                    }
                    let mut buf = [0u8; 1024];
                    let n = tls.receive(&mut buf);
                    if n > 0 {
                        match sr.lookup.receive(&buf[..n]) {
                            Ok(Some(answers)) => {
                                let _ = engine.open_cache_store_secure(&sr.host[..sr.host_len], &sr.lookup, answers);
                                l1_dns_cache().insert(
                                    &sr.host[..sr.host_len],
                                    sr.lookup.six(),
                                    crate::dns_cache::CachedAnswers { v4: answers.v4, v6: answers.v6 },
                                    crate::dns_cache::DEFAULT_POSITIVE_TTL_SECS,
                                    sex_pdx::get_ticks(),
                                );
                                self.slots[flow].free(flow, Some(engine));
                                sr.result = Some(Ok(answers));
                                sr.phase = SecurePhase::Done;
                            }
                            Ok(None) => {}
                            Err(_) => {
                                let _ = engine.open_cache_store(&sr.host[..sr.host_len], sr.lookup.six(), Answers { v4: None, v6: None }, sex_net::CACHE_NEGATIVE_TTL);
                                l1_dns_cache().insert(
                                    &sr.host[..sr.host_len],
                                    sr.lookup.six(),
                                    crate::dns_cache::CachedAnswers::NEGATIVE,
                                    crate::dns_cache::DEFAULT_NEGATIVE_TTL_SECS,
                                    sex_pdx::get_ticks(),
                                );
                                self.slots[flow].free(flow, Some(engine));
                                sr.result = Some(Err(()));
                                sr.phase = SecurePhase::Done;
                            }
                        }
                    } else if tls.drained() {
                        self.slots[flow].free(flow, Some(engine));
                        sr.result = Some(Err(()));
                        sr.phase = SecurePhase::Done;
                    }
                } else {
                    self.slots[flow].free(flow, Some(engine));
                    sr.result = Some(Err(()));
                    sr.phase = SecurePhase::Done;
                }
            }
            SecurePhase::Done => {}
        }
        self.secure_resolve = Some(sr);
    }
    /// Moves encrypted bytes between the flows and their sessions, each turn of the service.
    pub fn pump(&mut self, engine: &mut Engine<'static>) {
        let now = sex_pdx::get_ticks();
        let now_us = now.saturating_mul(1000);
        let pressure = self.memory_pressure();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            slot.pump(i, engine);
            if slot.owner.is_some() && slot.listening == 0 {
                if slot.loopback.is_none() && engine.open_state(i) == OpenState::Open {
                    slot.telemetry.mark_connected(now_us, &mut slot.autotune);
                }
                slot.telemetry.tick(now_us, &mut slot.autotune, pressure);
            }
            if slot.pooled {
                let dead = engine.open_state(i) != OpenState::Open
                    || slot.tls.as_ref().is_some_and(|t| t.drained() || t.stage() != Stage::Ready);
                if dead {
                    self.keepalive.remove_flow(i);
                    slot.free(i, Some(engine));
                }
            }
        }
        let mut expired = [0usize; 8];
        let n = self.keepalive.evict_expired(now, &mut expired);
        for &idx in &expired[..n] {
            if let Some(slot) = self.slots.get_mut(idx) {
                slot.free(idx, Some(engine));
            }
        }
        self.pump_secure_resolve(engine);
        if self.attached {
            let sockets = &mut self.sockets;
            let mut take = |e: &mut Engine<'static>| -> Option<usize> {
                let k = match sockets.iter().position(|s| s.is_none()) { Some(k) => k, None => {
                    if sockets.len() >= MAX_SOCKETS || sockets.try_reserve(1).is_err() { return None; }
                    let k = e.open_add_udp().ok()?; sockets.push(None); k
                } };
                sockets[k] = Some((crate::clock_sync::SELF, 0));
                Some(k)
            };
            let mut give = |e: &mut Engine<'static>, k: usize| { e.open_udp_close(k); };
            self.time.turn(engine, sex_pdx::get_ticks(), &mut self.resolving, &mut take, &mut give);
            // The socket given back is free again.
            if matches!(self.time.idle(), true) { for s in self.sockets.iter_mut() { if s.is_some_and(|(o, _)| o == crate::clock_sync::SELF) { *s = None; } } }
        }
    }
    fn seed_and_time() -> Option<([u8; 32], u32)> {
        let plan = sex_pdx::browser_sources::PLANS[0];
        let mut seed = [0u8; 32];
        for chunk in seed.chunks_exact_mut(8) {
            let mut word = None;
            for _ in 0..64 { if let Ok(w) = sex_pdx::entropy_word(plan.entropy_slot()) { word = Some(w.value); break; } }
            chunk.copy_from_slice(&word?.to_le_bytes());
        }
        let seconds = sex_pdx::clock_snapshot(plan.clock_slot()).ok()?.seconds;
        Some((seed, u32::try_from(seconds).ok()?))
    }
    /// Shell's word that this run of a program row may use the network.
    pub fn bind(&mut self, target: u32, task: u32) {
        if let Some(k) = program_index(target) { self.bound[k] = task; sex_pdx::serial_record!("[net.program.bound] target={} task={}", target, task); }
    }
    /// Narrow every retained flow for an authenticated reserved row, including
    /// stale task owners, before its complete shared region is cleared.
    pub fn quarantine(&mut self,target:u32,mut engine:Option<&mut Engine<'static>>){
        if let Some(index)=program_index(target){self.bound[index]=0;}
        for (i,slot)in self.slots.iter_mut().enumerate(){if slot.owner.is_some_and(|(owner,_)|owner.pd==target){slot.free(i,engine.as_deref_mut());}}
        for (i,socket)in self.sockets.iter_mut().enumerate(){if socket.is_some_and(|(owner,_)|owner.pd==target){*socket=None;if let Some(e)=engine.as_deref_mut(){e.open_udp_close(i);}}}
        if self.resolving.is_some_and(|(owner,_)|owner.pd==target){self.resolving=None;}
        if self.secure_resolve.as_ref().is_some_and(|sr|sr.who.pd==target){
            if let Some(sr)=self.secure_resolve.take(){self.slots[sr.flow].free(sr.flow,engine.as_deref_mut());}
        }
    }
    /// A program that ended holds nothing here.
    pub fn retire(&mut self, who: Identity, mut engine: Option<&mut Engine<'static>>) {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if slot.owner.is_some_and(|(o, _)| o == who) { slot.free(i, engine.as_deref_mut()); }
        }
        for (i, socket) in self.sockets.iter_mut().enumerate() {
            if socket.is_some_and(|(o, _)| o == who) { *socket = None; if let Some(e) = engine.as_deref_mut() { e.open_udp_close(i); } }
        }
        if self.resolving.is_some_and(|(o, _)| o == who) { self.resolving = None; }
        if self.secure_resolve.as_ref().is_some_and(|sr| sr.who == who) {
            if let Some(sr) = self.secure_resolve.take() { self.slots[sr.flow].free(sr.flow, engine.as_deref_mut()); }
        }
    }
    pub fn handle(&mut self, who: Identity, a: u64, value: u64, engine: Option<&mut Engine<'static>>) -> u64 {
        let seq = (a & 0xFF_FFFF) as u32;
        let kind = (a >> 32) as u8;
        let number = w::flow_of(a);
        let Some(engine) = engine else { return w::reply(seq, w::OFFLINE, 0) };
        let spindles = sex_pdx::app_catalog::SPINDLE_TARGETS;
        let program = program_index(who.pd);
        // A program reaches the network only in a run Shell bound, because the person asked.
        if program.is_some_and(|k| self.bound[k] != who.task || who.task == 0) { return w::reply(seq, w::DENIED, 0); }
        let index = spindles.iter().position(|t| *t == who.pd)
            .or_else(|| sex_pdx::browser_sources::PLANS.iter().position(|p| p.target() == who.pd).map(|i| spindles.len() + i))
            .or_else(|| program.map(|k| w::PROGRAM_INDEX_BASE + k));
        let Some(index) = index else { return w::reply(seq, w::DENIED, 0) };
        let Ok(view) = sex_pdx::memory_region_view(w::PROVIDER_SLOT_BASE + index as u64, 0, w::REGION_BYTES as u64, QUERY_VIEW | READ | WRITE) else { return w::reply(seq, w::FAILED, 0) };
        let region = unsafe { core::slice::from_raw_parts_mut(view.virtual_address as *mut u8, w::REGION_BYTES) };
        if number >= w::CLIENT_FLOWS { return w::reply(seq, w::INVALID, 0); }
        if !self.attached {
            let b = unsafe { OpenBuffers {
                dns_rx_meta: &mut *core::ptr::addr_of_mut!(DNS_RX_META), dns_rx: &mut *core::ptr::addr_of_mut!(DNS_RX),
                dns_tx_meta: &mut *core::ptr::addr_of_mut!(DNS_TX_META), dns_tx: &mut *core::ptr::addr_of_mut!(DNS_TX) } };
            if engine.open_attach(b).is_err() { return w::reply(seq, w::FAILED, 0); }
            self.attached = true;
        }
        // The caller's flow by its own number. CONNECT and LISTEN take a free one when it
        // has none. UDP sockets are numbered by the caller in the same way, apart.
        let mine = self.slots.iter().position(|s| s.owner == Some((who, number)));
        let socket = self.sockets.iter().position(|s| *s == Some((who, number)));
        match kind {
            w::UDP_BIND => {
                let Some(k) = socket.or_else(|| self.sockets.iter().position(|s| s.is_none())).or_else(|| self.grow_sockets(engine)) else { return w::reply(seq, w::BUSY, 0) };
                if value > u16::MAX as u64 { return w::reply(seq, w::INVALID, 0); }
                return match engine.open_udp_bind(k, value as u16) {
                    Ok(port) => { self.sockets[k] = Some((who, number)); w::reply(seq, w::OK, port as u32) }
                    Err(e) => { self.sockets[k] = None; engine.open_udp_close(k); w::reply(seq, if e == sex_net::Error::Busy { w::IN_USE } else { w::FAILED }, 0) }
                };
            }
            w::UDP_SEND => {
                let Some(k) = socket else { return w::reply(seq, w::FAILED, 0) };
                let len = value as usize;
                if len > w::REGION_BYTES - w::ENDPOINT_BYTES { return w::reply(seq, w::INVALID, 0); }
                let Some((family, bytes, port)) = w::endpoint_of(&region[..w::ENDPOINT_BYTES]) else { return w::reply(seq, w::INVALID, 0) };
                let Some(to) = address(family, bytes) else { return w::reply(seq, w::INVALID, 0) };
                let payload = &region[w::ENDPOINT_BYTES..w::ENDPOINT_BYTES + len];
                let sent = engine.open_udp_send(k, to, port, payload);
                self.udp_logged = self.udp_logged.saturating_add(1);
                if self.udp_logged <= 24 || self.udp_logged.is_power_of_two() {
                    let l = engine.loopback_counts();
                    sex_pdx::serial_record!("[sexnet.udp.send] n={} socket={} to={:?}:{} bytes={} result={:?} local={:?} looped_arp={} looped_v4={} rx_full={} out={}", self.udp_logged, k, to, port, len, sent, engine.open_lease().map(|l| l.address), l[0], l[1], l[2], l[3]);
                }
                return match sent {
                    Ok(true) => w::reply(seq, w::OK, len as u32), Ok(false) => w::reply(seq, w::WAIT, 0),
                    Err(sex_net::Error::Length) => w::reply(seq, w::INVALID, 0), Err(_) => w::reply(seq, w::FAILED, 0),
                };
            }
            w::UDP_RECEIVE => {
                let Some(k) = socket else { return w::reply(seq, w::FAILED, 0) };
                let room = (value as usize).min(w::REGION_BYTES - w::ENDPOINT_BYTES);
                let (head, body) = region.split_at_mut(w::ENDPOINT_BYTES);
                let got = engine.open_udp_receive(k, &mut body[..room]);
                if !matches!(got, Ok(None)) {
                    self.udp_got = self.udp_got.saturating_add(1);
                    if self.udp_got <= 24 || self.udp_got.is_power_of_two() { sex_pdx::serial_record!("[sexnet.udp.receive] n={} socket={} result={:?}", self.udp_got, k, got.map(|g| g.map(|(a, p, n)| (a, p, n)))); }
                }
                return match got {
                    Ok(Some((from, port, n))) => { put(head, from); head[17..19].copy_from_slice(&port.to_be_bytes()); w::reply(seq, w::OK, n as u32) }
                    Ok(None) => w::reply(seq, w::WAIT, 0),
                    Err(_) => w::reply(seq, w::FAILED, 0),
                };
            }
            w::CLOSE => if let Some(k) = socket {
                self.sockets[k] = None; engine.open_udp_close(k);
                if mine.is_none() { return w::reply(seq, w::OK, 0); }
            },
            _ => {}
        }
        let flow = match kind {
            w::CONNECT | w::CONNECT_TO | w::LISTEN => match mine.or_else(|| self.free_slot(engine, None)) {
                Some(i) => { self.slots[i].owner = Some((who, number)); self.slots[i].listening = 0; Some(i) }
                None => return w::reply(seq, w::BUSY, 0),
            },
            w::UP | w::RESOLVE | w::RESOLVE_ALL | w::ADDRESSES | w::DNS_MODE | w::DNS_STATS => None,
            // A flow that is not the caller's is closed, as far as the caller can tell.
            w::STATE if mine.is_none() => return w::reply(seq, w::OK, w::STATE_CLOSED),
            w::CLOSE if mine.is_none() => return w::reply(seq, w::OK, 0),
            _ => match mine { Some(i) => Some(i), None => return w::reply(seq, w::FAILED, 0) },
        };
        let i = flow.unwrap_or(0);
        let now = sex_pdx::get_ticks();
        match kind {
            w::UP => {
                if let Some(l) = engine.open_lease().filter(|_| !self.announced) {
                    self.announced = true;
                    let (g, d) = (l.gateway.unwrap_or([0; 4]), l.dns.unwrap_or([0; 4]));
                    sex_pdx::serial_record!("[net.dhcp.lease] address={}.{}.{}.{}/{} gateway={}.{}.{}.{} dns={}.{}.{}.{}", l.address[0], l.address[1], l.address[2], l.address[3], l.prefix, g[0], g[1], g[2], g[3], d[0], d[1], d[2], d[3]);
                }
                if let Some(a) = engine.open_global6().filter(|_| !self.announced6) {
                    self.announced6 = true;
                    let (a, r) = (hex6(&a), hex6(&engine.open_router6().unwrap_or([0; 16])));
                    // Every group, in hex; programs show the short form.
                    sex_pdx::serial_record!("[net.ipv6.slaac] address={:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x} router={:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}", a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7]);
                }
                // Either family is enough: a DHCP lease, or a global IPv6 address.
                if engine.open_ready() { w::reply(seq, w::OK, 0) } else { w::reply(seq, w::WAIT, 0) }
            }
            w::ADDRESSES => {
                let mut n = 0;
                for (a, prefix) in engine.open_addresses() {
                    if (n + 1) * (w::ADDRESS_BYTES + 1) > w::REGION_BYTES { break; }
                    let at = n * (w::ADDRESS_BYTES + 1);
                    put(&mut region[at..], a); region[at + w::ADDRESS_BYTES] = prefix; n += 1;
                }
                w::reply(seq, w::OK, n as u32)
            }
            w::DNS_MODE => {
                let req_code = value as u32;
                if req_code == w::DNS_MODE_QUERY {
                    return w::reply(seq, w::OK, dns_mode_code(engine.open_dns_mode()));
                }
                let Some(mode) = dns_mode_from_code(req_code) else { return w::reply(seq, w::INVALID, 0) };
                engine.set_open_dns_mode(mode);
                sex_pdx::serial_record!("[net.dns.mode] code={} port={}", req_code, mode.port());
                w::reply(seq, w::OK, req_code)
            }
            w::DNS_STATS => {
                let stats = engine.open_cache_stats();
                let l1 = l1_dns_cache().stats();
                let hits = stats.hits.saturating_add(l1.hits);
                let misses = stats.misses;
                let entries = stats.entries.max(l1.entries);
                region[0..8].copy_from_slice(&hits.to_le_bytes());
                region[8..16].copy_from_slice(&misses.to_le_bytes());
                region[16..24].copy_from_slice(&(entries as u64).to_le_bytes());
                w::reply(seq, w::OK, entries as u32)
            }
            w::RESOLVE | w::RESOLVE_ALL => {
                let mode = engine.open_dns_mode();
                // value 0 asks for the next answer to the question already sent.
                if value != 0 {
                    let len = value as usize;
                    if len > 253 { return w::reply(seq, w::INVALID, 0); }
                    let mut name = [0u8; 253];
                    name[..len].copy_from_slice(&region[..len]);
                    // Test builds only: a name that makes the service fall over, to show it comes back.
                    if option_env!("SEXOS_NET_CRASH_PROBE").is_some() && &name[..len] == b"crash.invalid" { sex_pdx::serial_record!("[sexnet.crash.probe]"); unsafe { core::ptr::write_volatile(8 as *mut u8, 1) }; }
                    // Answer L1 TTL cache hits immediately without contending for the single-flight resolver.
                    let six = kind == w::RESOLVE_ALL && engine.open_global6().is_some();
                    if let Some(found) = l1_dns_cache().lookup(&name[..len], six, now) {
                        if kind == w::RESOLVE_ALL {
                            let mut n = 0;
                            for a in [found.v6.map(Address::V6), found.v4.map(Address::V4)].into_iter().flatten() { put(&mut region[n * w::ADDRESS_BYTES..], a); n += 1; }
                            return if n > 0 { w::reply(seq, w::OK, n as u32) } else { w::reply(seq, w::NO_NAME, 0) };
                        }
                        return match found.v4 {
                            Some(a) => { region[..4].copy_from_slice(&a); w::reply(seq, w::OK, 0) }
                            None => w::reply(seq, w::NO_NAME, 0),
                        };
                    }
                    if let Ok(Some(found)) = engine.open_cache_lookup(&name[..len], six) {
                        l1_dns_cache().insert(
                            &name[..len],
                            six,
                            crate::dns_cache::CachedAnswers { v4: found.v4, v6: found.v6 },
                            if found.v4.is_none() && found.v6.is_none() {
                                crate::dns_cache::DEFAULT_NEGATIVE_TTL_SECS
                            } else {
                                crate::dns_cache::DEFAULT_POSITIVE_TTL_SECS
                            },
                            now,
                        );
                        if kind == w::RESOLVE_ALL {
                            let mut n = 0;
                            for a in [found.v6.map(Address::V6), found.v4.map(Address::V4)].into_iter().flatten() { put(&mut region[n * w::ADDRESS_BYTES..], a); n += 1; }
                            return if n > 0 { w::reply(seq, w::OK, n as u32) } else { w::reply(seq, w::NO_NAME, 0) };
                        }
                        return match found.v4 {
                            Some(a) => { region[..4].copy_from_slice(&a); w::reply(seq, w::OK, 0) }
                            None => w::reply(seq, w::NO_NAME, 0),
                        };
                    }
                    // One network question at a time: another caller waits until it is answered.
                    // sexnet's own question for the time server steps aside for a program's.
                    if self.resolving.is_some_and(|(o, at)| o != who && o != crate::clock_sync::SELF && now.saturating_sub(at) < RESOLVE_HOLD_TICKS) { return w::reply(seq, w::BUSY, 0); }
                    if let Some(old) = self.secure_resolve.take() {
                        self.slots[old.flow].free(old.flow, Some(engine));
                    }
                    self.resolving = Some((who, now));
                    if mode != dns_secure::Mode::Plain {
                        let Some(addr) = mode.address() else { self.resolving = None; return w::reply(seq, w::FAILED, 0); };
                        let Some(flow) = self.free_slot(engine, None) else { self.resolving = None; return w::reply(seq, w::BUSY, 0); };
                        self.secure_dns_seq = self.secure_dns_seq.wrapping_add(2) | 1;
                        let Ok(lookup) = dns_secure::Lookup::new(mode, &name[..len], six, self.secure_dns_seq) else {
                            self.resolving = None;
                            return w::reply(seq, w::NO_NAME, 0);
                        };
                        if engine.open_connect(flow, Address::V4(addr), mode.port()).is_err() {
                            self.resolving = None;
                            return w::reply(seq, w::NO_NAME, 0);
                        }
                        self.slots[flow].owner = Some((SECURE_DNS_OWNER, 0));
                        self.slots[flow].listening = 0;
                        let req = lookup.request();
                        self.secure_resolve = Some(SecureResolve {
                            who, host: name, host_len: len, flow, phase: SecurePhase::Connecting,
                            lookup, req, req_sent: 0, result: None,
                        });
                        return w::reply(seq, w::WAIT, 0);
                    }
                    let asked = if kind == w::RESOLVE { engine.open_resolve(&name[..len]) } else { engine.open_resolve_all(&name[..len]) };
                    return match asked { Ok(()) => w::reply(seq, w::WAIT, 0), Err(_) => { self.resolving = None; w::reply(seq, w::NO_NAME, 0) } };
                }
                if self.resolving.map(|(o, _)| o) != Some(who) { return w::reply(seq, w::NO_NAME, 0); }
                if let Some(sr) = self.secure_resolve.as_ref().filter(|sr| sr.who == who) {
                    if sr.phase != SecurePhase::Done {
                        return w::reply(seq, w::WAIT, 0);
                    }
                    let sr = self.secure_resolve.take().unwrap();
                    self.resolving = None;
                    return match sr.result {
                        Some(Ok(found)) => {
                            if kind == w::RESOLVE_ALL {
                                let mut n = 0;
                                for a in [found.v6.map(Address::V6), found.v4.map(Address::V4)].into_iter().flatten() { put(&mut region[n * w::ADDRESS_BYTES..], a); n += 1; }
                                if n > 0 { w::reply(seq, w::OK, n as u32) } else { w::reply(seq, w::NO_NAME, 0) }
                            } else {
                                match found.v4 {
                                    Some(a) => { region[..4].copy_from_slice(&a); w::reply(seq, w::OK, 0) }
                                    None => w::reply(seq, w::NO_NAME, 0),
                                }
                            }
                        }
                        _ => w::reply(seq, w::NO_NAME, 0),
                    };
                }
                if kind == w::RESOLVE_ALL {
                    return match engine.open_resolved_all() {
                        Ok(Some(found)) => {
                            self.resolving = None;
                            // IPv6 first: it was asked only when the machine can use it.
                            let mut n = 0;
                            for a in [found.v6.map(Address::V6), found.v4.map(Address::V4)].into_iter().flatten() { put(&mut region[n * w::ADDRESS_BYTES..], a); n += 1; }
                            w::reply(seq, w::OK, n as u32)
                        }
                        Ok(None) => w::reply(seq, w::WAIT, 0),
                        Err(_) => { self.resolving = None; w::reply(seq, w::NO_NAME, 0) }
                    };
                }
                match engine.open_resolved() {
                    Ok(Some(address)) => { self.resolving = None; region[..4].copy_from_slice(&address); w::reply(seq, w::OK, 0) }
                    Ok(None) => w::reply(seq, w::WAIT, 0),
                    Err(_) => { self.resolving = None; w::reply(seq, w::NO_NAME, 0) }
                }
            }
            w::TLS_START => {
                let offer_h2 = (value & w::TLS_ALPN_H2_FLAG) != 0;
                let len = (value & 0xFFFF) as usize;
                if len == 0 || len > 253 { return w::reply(seq, w::INVALID, 0); }
                let mut name = [0u8; 253];
                name[..len].copy_from_slice(&region[..len]);
                let Ok(host) = core::str::from_utf8(&name[..len]) else { return w::reply(seq, w::INVALID, 0) };
                // HTTP/1.1 keep-alive pool fast-path: reuse a warm Stage::Ready TLS connection
                // for the same (addr, port, SNI) without a fresh TLS handshake.
                let tls_key = self.slots[i].remote.map(|k| k.with_tls(&name[..len]));
                if !offer_h2 {
                    if let Some(key) = tls_key {
                        while let Some(pooled_i) = self.keepalive.acquire(&key, now) {
                            let alive = engine.open_state(pooled_i) == OpenState::Open
                                && self.slots[pooled_i]
                                    .tls
                                    .as_ref()
                                    .is_some_and(|t| t.stage() == Stage::Ready && !t.drained());
                            if alive {
                                self.slots[pooled_i].owner = Some((who, number));
                                self.slots[pooled_i].pooled = false;
                                self.slots[i].free(i, Some(engine));
                                return w::reply(seq, w::OK, 0);
                            }
                            self.slots[pooled_i].free(pooled_i, Some(engine));
                        }
                    }
                }
                let Some((mut seed, seconds)) = Self::seed_and_time() else { return w::reply(seq, w::FAILED, 0) };
                let alpn: &[&[u8]] = if offer_h2 { &[b"h2", b"http/1.1"] } else { &[b"http/1.1"] };
                let started = {
                    let cache = self.tls_cache();
                    Session::start_with_cache(host, &mut seed, seconds, alpn, cache)
                };
                let slot = &mut self.slots[i];
                slot.tls = None;
                slot.out_at = 0; slot.out_len = 0;
                if let Some(key) = tls_key { slot.remote = Some(key); }
                match started {
                    Ok(session) => { slot.tls = Some(session); slot.told = false; self.tls_used = true; w::reply(seq, w::OK, 0) }
                    Err(_) => w::reply(seq, w::FAILED, 0),
                }
            }
            w::TLS_ALPN => {
                let Some(tls) = self.slots[i].tls.as_ref() else { return w::reply(seq, w::FAILED, 0) };
                let proto = match tls.alpn() {
                    Some(b"h2") => w::ALPN_H2,
                    Some(b"http/1.1") => w::ALPN_HTTP11,
                    _ => w::ALPN_NONE,
                };
                let resumed = if tls.resumed() { w::TLS_RESUMED_BIT } else { 0 };
                w::reply(seq, w::OK, proto | resumed)
            }
            w::TLS_STAGE => {
                let Some(tls) = self.slots[i].tls.as_ref() else { return w::reply(seq, w::FAILED, 0) };
                let value = match tls.stage() {
                    Stage::Handshake => w::TLS_HANDSHAKE,
                    Stage::Ready | Stage::Finished => w::TLS_READY,
                    Stage::Failed(Some(Failure::Certificate)) => w::TLS_FAILED_CERTIFICATE,
                    Stage::Failed(Some(Failure::Signature)) => w::TLS_FAILED_SIGNATURE,
                    Stage::Failed(_) => w::TLS_FAILED_OTHER,
                };
                w::reply(seq, w::OK, value)
            }
            w::FINISH_REQUEST => {
                if let Some(tls) = self.slots[i].tls.as_mut() { tls.finish_request(); }
                w::reply(seq, w::OK, 0)
            }
            w::CONNECT | w::CONNECT_TO => {
                let to = if kind == w::CONNECT { Some(Address::V4(((value >> 16) as u32).to_be_bytes())) }
                    else { w::address_of(&region[..w::ADDRESS_BYTES]).and_then(|(f, b)| address(f, b)) };
                let port = if kind == w::CONNECT { value as u16 } else { u16::try_from(value).unwrap_or(0) };
                let slot = &mut self.slots[i];
                slot.tls = None;
                slot.remote = None;
                slot.pooled = false;
                if let Some(lb) = slot.loopback.take() { loopback_table().close(lb); }
                slot.out_at = 0; slot.out_len = 0;
                slot.autotune.reset();
                slot.telemetry.reset();
                let now_us = now.saturating_mul(1000);
                let Some(to) = to.filter(|_| port != 0) else { slot.free(i, Some(engine)); return w::reply(seq, w::INVALID, 0) };
                // Zero-NIC loopback fast-path for 127.0.0.0/8 and ::1 streams.
                let is_lb = match to {
                    Address::V4(ip) => loopback::is_loopback_v4(ip),
                    Address::V6(ip) => loopback::is_loopback_v6(ip),
                };
                if is_lb && loopback_table().has_listener(port) {
                    if let Some(handle) = loopback_table().connect(port, matches!(to, Address::V6(_))) {
                        slot.loopback = Some(handle);
                        slot.autotune.record_rtt_us(tcp_autotune::MIN_RTT_US);
                        return w::reply(seq, w::OK, 0);
                    }
                }
                match engine.open_connect(i, to, port) { Ok(()) => {
                    slot.telemetry.mark_connect_start(now_us);
                    slot.remote = Some(match to {
                        Address::V4(ip) => loopback::PoolKey::v4(ip, port, false, 0),
                        Address::V6(ip) => loopback::PoolKey::v6(ip, port, false, 0),
                    });
                    // Spindle's flows (the tether) may idle for minutes between commands.
                    if index < spindles.len() { engine.open_keep_alive(i, true); }
                    w::reply(seq, w::OK, 0)
                } Err(_) => { slot.free(i, Some(engine)); w::reply(seq, w::FAILED, 0) } }
            }
            w::LISTEN => {
                let slot = &mut self.slots[i];
                slot.tls = None;
                slot.remote = None;
                slot.pooled = false;
                if let Some(lb) = slot.loopback.take() { loopback_table().close(lb); }
                slot.out_at = 0; slot.out_len = 0;
                let port = u16::try_from(value).unwrap_or(0);
                match engine.open_listen(i, port) {
                    Ok(()) => {
                        slot.listening = port;
                        let _ = loopback_table().listen(port, i);
                        w::reply(seq, w::OK, 0)
                    }
                    Err(e) => { slot.free(i, Some(engine)); w::reply(seq, if e == sex_net::Error::Busy { w::IN_USE } else { w::FAILED }, 0) }
                }
            }
            w::ACCEPT => {
                let port = self.slots[i].listening;
                let Ok(new) = u8::try_from(value) else { return w::reply(seq, w::INVALID, 0) };
                if port == 0 || new >= w::CLIENT_FLOWS || self.slots.iter().any(|s| s.owner == Some((who, new))) { return w::reply(seq, w::INVALID, 0); }
                // Check zero-NIC loopback accept queue first.
                if loopback_table().has_pending(port, i) {
                    let Some(j) = self.free_slot(engine, Some(i)) else { return w::reply(seq, w::BUSY, 0) };
                    if let Some((handle, ipv6, peer_port)) = loopback_table().accept(port, i) {
                        let s = &mut self.slots[j];
                        s.owner = Some((who, new));
                        s.listening = 0;
                        s.loopback = Some(handle);
                        s.remote = None;
                        s.pooled = false;
                        s.tls = None;
                        s.out_at = 0; s.out_len = 0;
                        let peer_addr = if ipv6 {
                            let mut a = [0u8; 16];
                            a[15] = 1;
                            Address::V6(a)
                        } else {
                            Address::V4([127, 0, 0, 1])
                        };
                        put(region, peer_addr);
                        region[17..19].copy_from_slice(&peer_port.to_be_bytes());
                        return w::reply(seq, w::OK, 0);
                    }
                }
                if !engine.open_connected(i) { return w::reply(seq, w::WAIT, 0); }
                // The connection keeps its flow under the new number; another flow takes
                // over listening under the old one.
                let Some(j) = self.free_slot(engine, Some(i)) else { return w::reply(seq, w::BUSY, 0) };
                if engine.open_listen(j, port).is_err() { return w::reply(seq, w::FAILED, 0); }
                self.slots[j].owner = Some((who, number)); self.slots[j].listening = port;
                self.slots[i].owner = Some((who, new)); self.slots[i].listening = 0;
                loopback_table().transfer_listener(port, i, j);
                if let Some((a, p)) = engine.open_peer(i) { put(region, a); region[17..19].copy_from_slice(&p.to_be_bytes()); }
                // A server may think for minutes before it answers (Zebra writing a reply),
                // and its client sends nothing meanwhile: keep-alives keep the 30 s
                // silence timeout for peers that are really gone.
                engine.open_keep_alive(i, true);
                w::reply(seq, w::OK, 0)
            }
            w::SHUTDOWN => {
                if let Some(lb) = self.slots[i].loopback { loopback_table().shutdown(lb); }
                else { engine.open_shutdown(i); }
                w::reply(seq, w::OK, 0)
            }
            w::STATE if self.slots[i].tls.is_some() => {
                let drained = self.slots[i].tls.as_ref().is_some_and(|t| t.drained());
                w::reply(seq, w::OK, if drained { w::STATE_PEER_CLOSED } else { w::STATE_OPEN })
            }
            w::STATE if self.slots[i].loopback.is_some() => {
                let state = match loopback_table().state(self.slots[i].loopback.unwrap()) {
                    loopback::LoopbackState::Open => w::STATE_OPEN,
                    loopback::LoopbackState::PeerClosed => w::STATE_PEER_CLOSED,
                    loopback::LoopbackState::Closed => w::STATE_CLOSED,
                };
                w::reply(seq, w::OK, state)
            }
            w::STATE => {
                let open_state = engine.open_state(i);
                if open_state == OpenState::Open {
                    let slot = &mut self.slots[i];
                    slot.telemetry.mark_connected(now.saturating_mul(1000), &mut slot.autotune);
                }
                let state = match open_state {
                    OpenState::Opening => w::STATE_OPENING, OpenState::Open => w::STATE_OPEN,
                    OpenState::PeerClosed => w::STATE_PEER_CLOSED, OpenState::Closed => w::STATE_CLOSED,
                };
                w::reply(seq, w::OK, state)
            }
            w::SEND => {
                let len = (value as usize).min(w::REGION_BYTES);
                let now_us = now.saturating_mul(1000);
                if self.slots[i].tls.is_none() {
                    if let Some(lb) = self.slots[i].loopback {
                        return match loopback_table().send(lb, &region[..len]) {
                            Ok(n) => {
                                self.slots[i].telemetry.record_tx(n, now_us);
                                w::reply(seq, w::OK, n as u32)
                            }
                            Err(_) => w::reply(seq, w::FAILED, 0),
                        };
                    }
                }
                let mut own = [0u8; 1024];
                let take = len.min(own.len());
                own[..take].copy_from_slice(&region[..take]);
                if let Some(tls) = self.slots[i].tls.as_mut() {
                    // A session whose task has ended takes nothing more (a kept connection
                    // the site closed): fail, so the caller starts over on a new one.
                    if !matches!(tls.stage(), Stage::Handshake | Stage::Ready) { return w::reply(seq, w::FAILED, 0); }
                    let n = tls.send(&own[..take]);
                    self.slots[i].telemetry.record_tx(n, now_us);
                    return w::reply(seq, w::OK, n as u32);
                }
                match engine.open_send(i, &own[..take]) {
                    Ok(n) => {
                        self.slots[i].telemetry.record_tx(n, now_us);
                        w::reply(seq, w::OK, n as u32)
                    }
                    Err(_) => w::reply(seq, w::FAILED, 0),
                }
            }
            w::RECEIVE => {
                let len = (value as usize).min(w::REGION_BYTES);
                let now_us = now.saturating_mul(1000);
                let pressure = self.memory_pressure();
                if self.slots[i].tls.is_some() {
                    let n = self.slots[i].tls.as_mut().unwrap().receive(&mut region[..len]);
                    let slot = &mut self.slots[i];
                    slot.telemetry.record_rx(n, now_us, &mut slot.autotune, pressure);
                    return w::reply(seq, w::OK, n as u32);
                }
                if let Some(lb) = self.slots[i].loopback {
                    return match loopback_table().recv(lb, &mut region[..len]) {
                        Ok(n) => {
                            let slot = &mut self.slots[i];
                            slot.telemetry.record_rx(n, now_us, &mut slot.autotune, pressure);
                            w::reply(seq, w::OK, n as u32)
                        }
                        Err(_) => w::reply(seq, w::FAILED, 0),
                    };
                }
                match engine.open_receive(i, &mut region[..len]) {
                    Ok(n) => {
                        let slot = &mut self.slots[i];
                        slot.telemetry.record_rx(n, now_us, &mut slot.autotune, pressure);
                        w::reply(seq, w::OK, n as u32)
                    }
                    Err(_) => w::reply(seq, w::FAILED, 0),
                }
            }
            w::CLOSE => {
                let park_key = if self.slots[i].loopback.is_none()
                    && self.slots[i].listening == 0
                    && engine.open_state(i) == OpenState::Open
                    && self.slots[i].tls.as_ref().is_some_and(|t| t.stage() == Stage::Ready && !t.drained())
                {
                    self.slots[i].remote.filter(|k| k.tls)
                } else {
                    None
                };
                if let Some(key) = park_key {
                    self.slots[i].owner = None;
                    self.slots[i].pooled = true;
                    if let Some(evicted) = self.keepalive.park(i, key, now) {
                        self.slots[evicted].free(evicted, Some(engine));
                    }
                    return w::reply(seq, w::OK, 0);
                }
                self.slots[i].free(i, Some(engine));
                w::reply(seq, w::OK, 0)
            }
            _ => w::reply(seq, w::INVALID, 0),
        }
    }
}
