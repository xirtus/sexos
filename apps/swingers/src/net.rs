// SPDX-License-Identifier: GPL-3.0-only
//! The event loop: sockets for peers (TCP, non-blocking), connects and tracker requests
//! on short-lived threads that report back over channels, and the disk. Everything the
//! engine asks for (`SessionAction`) is carried out here, in order.
use crate::disk::{Disk, ReadDone};
use crate::say;
use sha2::{Digest, Sha256};
use sex_torrent::dht::{Config as DhtConfig, Dht, Event as DhtEvent, LookupId, Out as DhtOut};
use sex_torrent::metainfo::Metainfo;
use sex_torrent::mse::{req2_hash, Cipher, Handshake, Policy, Progress};
use sex_torrent::session::{Action, Session, SessionAction, SessionConfig, Torrent, TorrentKey, TorrentParams, TorrentState};
use sex_torrent::tracker::{announce_request, parse_announce, parse_url, AnnounceParams, Event as AnnounceEvent, UdpEvent, UdpRequest, UdpTracker};
use sex_torrent::{Ip, Millis, PeerAddr, PeerId};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

pub fn to_peer(a: SocketAddr) -> PeerAddr {
    let ip = match a.ip() { IpAddr::V4(v) => Ip::V4(v.octets()), IpAddr::V6(v) => Ip::V6(v.octets()) };
    PeerAddr { ip, port: a.port() }
}
fn to_socket(a: PeerAddr) -> SocketAddr {
    match a.ip { Ip::V4(v) => SocketAddr::from((v, a.port)), Ip::V6(v) => SocketAddr::from((v, a.port)) }
}

/// A peer connection. `torrent` is unknown for an incoming one until its handshake names it.
struct Conn { stream: TcpStream, addr: PeerAddr, torrent: Option<TorrentKey>, first: Vec<u8>, out: VecDeque<u8>, mse: Option<Handshake>, cipher: Option<Cipher> }

/// What a helper thread found.
enum Done {
    Connected { peer: u32, torrent: TorrentKey, addr: PeerAddr, stream: Option<TcpStream> },
    Announced { torrent: TorrentKey, url: String, peers: Vec<PeerAddr>, interval: u64, error: Option<String> },
}

struct DiskScan { file: usize, next: u32, last: u32 }

pub(crate) struct Job { scan: Option<DiskScan>, pub next_dht: Millis, pub private: bool, pub trackers: Vec<String>, pub disk: Option<Disk>, pub next_announce: Millis, pub announced_done: bool, pub finished_at: Option<Millis>, pub name: String, pub id: u64, pub added: i64, pub dir: PathBuf, pub paused: bool, pub magnet: String }

pub struct Client {
    pub(crate) session: Session,
    pub(crate) jobs: HashMap<TorrentKey, Job>,
    pub(crate) rpc: Option<crate::remote::Rpc>,
    pub(crate) stream_http: Option<crate::stream_http::HttpStreamServer>,
    pub(crate) next_id: u64,
    dht: Option<Dht>,
    dht_sock: Option<UdpSocket>,
    dht_boot: Option<Receiver<Vec<PeerAddr>>>,
    lookups: HashMap<LookupId, TorrentKey>,
    last_dht_tick: Millis,
    conns: HashMap<u32, Conn>,
    listener: Option<TcpListener>,
    port: u16,
    pub(crate) dir: PathBuf,
    peer_id: PeerId,
    anonymous: bool,
    next_peer: u32,
    pub(crate) started: Instant,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    pub(crate) queue: VecDeque<SessionAction>,
    key: u32,
}

const MAX_CONNECTING: usize = 64;

impl Client {
    pub fn new(port: u16, dir: PathBuf, peer_id: PeerId, anonymous: bool) -> Client {
        let listener = if anonymous { None } else {
            TcpListener::bind(("0.0.0.0", port)).ok().inspect(|l| { let _ = l.set_nonblocking(true); })
        };
        if listener.is_none() && !anonymous { say(&format!("[swingers.note] cannot listen on port {port}; outgoing connections only")); }
        let (done_tx, done_rx) = channel();
        let mut k = [0u8; 4];
        crate::random(&mut k);
        Client { session: Session::new(SessionConfig::default()), jobs: HashMap::new(), rpc: None, stream_http: None, next_id: 1, dht: None, dht_sock: None, dht_boot: None, lookups: HashMap::new(), last_dht_tick: 0, conns: HashMap::new(), listener, port, dir, peer_id, anonymous,
            next_peer: 1, started: Instant::now(), done_tx, done_rx, queue: VecDeque::new(), key: u32::from_le_bytes(k) }
    }

    /// Serves Transmission's RPC and the web UI on `port` (daemon mode).
    pub fn listen_rpc(&mut self, port: u16, user: &str, password: &str) -> Result<(), String> {
        self.rpc = Some(crate::remote::Rpc::new(port, user, password, &self.dir.display().to_string(), self.port)?);
        Ok(())
    }

    /// Appends additional tracker URLs to an existing torrent job.
    pub fn add_trackers(&mut self, key: &TorrentKey, extra: Vec<String>) {
        if let Some(j) = self.jobs.get_mut(key) {
            for tr in extra {
                if !tr.is_empty() && !j.trackers.contains(&tr) {
                    j.trackers.push(tr);
                }
            }
        }
    }

    /// Serves the torrent's chosen (or largest) video file over HTTP `GET /stream` on `127.0.0.1:port`.
    pub fn listen_stream(&mut self, port: u16, target: TorrentKey, preferred_file_idx: Option<usize>) -> Result<(), String> {
        self.stream_http = Some(crate::stream_http::HttpStreamServer::new(port, target, preferred_file_idx)?);
        Ok(())
    }

    /// Joins the Mainline DHT (BEP 5) on the UDP side of the listen port, through these
    /// nodes and the well-known routers. Not in anonymous mode: the DHT tells strangers
    /// which torrents we have.
    pub fn enable_dht(&mut self, nodes: Vec<PeerAddr>, routers: bool) {
        if self.anonymous { return; }
        let Ok(sock) = UdpSocket::bind(("0.0.0.0", self.port)) else { say(&format!("[swingers.note] DHT: cannot use UDP port {}", self.port)); return };
        let _ = sock.set_nonblocking(true);
        let mut seed = [0u8; 32];
        crate::random(&mut seed);
        let now = self.now();
        let mut dht = Dht::new(DhtConfig { v6: false, ..DhtConfig::default() }, seed, now);
        dht.bootstrap(&nodes, now);
        say(&format!("[swingers.dht] port={} nodes={} routers={routers}", self.port, nodes.len()));
        if routers {
            // Names are resolved on a thread so a slow or missing resolver never stalls the loop.
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let mut boot = Vec::new();
                for (h, p) in [("router.bittorrent.com", 6881), ("dht.transmissionbt.com", 6881), ("router.utorrent.com", 6881), ("dht.libtorrent.org", 25401)] {
                    boot.extend(crate::resolve(h, p).into_iter().filter(|a| matches!(a.ip, Ip::V4(_))));
                }
                let _ = tx.send(boot);
            });
            self.dht_boot = Some(rx);
        }
        self.dht = Some(dht);
        self.dht_sock = Some(sock);
        self.dht_out(now);
    }

    /// Carries out what the DHT asked for.
    fn dht_handle(&mut self, outs: Vec<DhtOut>, now: Millis) {
        for o in outs {
            match o {
                DhtOut::Send { to, bytes } => { if let Some(s) = &self.dht_sock { let _ = s.send_to(&bytes, to_socket(to)); } }
                DhtOut::Event(DhtEvent::Peers { lookup, peers }) => {
                    let Some(key) = self.lookups.get(&lookup).copied() else { continue };
                    if std::env::var_os("SWINGERS_DEBUG").is_some() { say(&format!("[swingers.debug] dht peers {:?}", peers)); }
                    let a = self.session.with(&key, now, |t, now| t.add_peers(&peers, now));
                    self.queue.extend(a);
                }
                DhtOut::Event(DhtEvent::LookupDone { lookup, peers_found, announced, .. }) => {
                    let Some(key) = self.lookups.remove(&lookup) else { continue };
                    let nodes = self.dht.as_ref().map(|d| d.table(false).len()).unwrap_or(0);
                    say(&format!("[swingers.dht] {} peers={peers_found} announced={announced} nodes={nodes}", sex_torrent::to_hex(&key)));
                    // Again soon while we know few nodes or found nobody, else every 15 minutes.
                    let again = if peers_found == 0 || nodes < 8 { 20_000 } else { 900_000 };
                    if let Some(j) = self.jobs.get_mut(&key) { j.next_dht = now + again; }
                }
                DhtOut::Event(DhtEvent::ExternalAddress { .. }) => {}
            }
        }
    }

    fn dht_out(&mut self, now: Millis) {
        let outs = self.dht.as_mut().map(|d| d.poll()).unwrap_or_default();
        self.dht_handle(outs, now);
    }

    /// Reads DHT datagrams, runs its timers and starts lookups that are due.
    fn dht_pump(&mut self, now: Millis) -> bool {
        if self.dht.is_none() { return false; }
        let mut any = false;
        let mut buf = [0u8; 2048];
        loop {
            let got = match &self.dht_sock { Some(s) => s.recv_from(&mut buf), None => break };
            let Ok((n, from)) = got else { break };
            any = true;
            let outs = self.dht.as_mut().expect("dht").on_packet(to_peer(from), &buf[..n], now);
            self.dht_handle(outs, now);
        }
        if now >= self.last_dht_tick + 1000 {
            self.last_dht_tick = now;
            if let Some(Ok(boot)) = self.dht_boot.as_ref().map(|r| r.try_recv()) {
                self.dht_boot = None;
                if !boot.is_empty() { self.dht.as_mut().expect("dht").bootstrap(&boot, now); say(&format!("[swingers.dht] routers={}", boot.len())); }
            }
            let outs = self.dht.as_mut().expect("dht").on_tick(now);
            self.dht_handle(outs, now);
            let announce = if self.listener.is_some() { Some(self.port) } else { None };
            let due: Vec<TorrentKey> = self.jobs.iter().filter(|(k, j)| !j.paused && !j.private && now >= j.next_dht && !self.lookups.values().any(|l| l == *k)).map(|(k, _)| *k).collect();
            for k in due {
                if let Some(j) = self.jobs.get_mut(&k) { j.next_dht = now + 60_000; }
                let lid = self.dht.as_mut().expect("dht").get_peers(k, announce, now);
                self.lookups.insert(lid, k);
            }
        }
        self.dht_out(now);
        any
    }

    pub(crate) fn now(&self) -> Millis { self.started.elapsed().as_millis() as Millis }

    /// Adds a torrent from a magnet link, info-hash or .torrent. Returns its RPC id, key
    /// and whether it was already here.
    pub fn add_source(&mut self, source: &str, bytes: Option<Vec<u8>>, extra_peers: Vec<PeerAddr>, dir: Option<PathBuf>) -> Result<(u64, TorrentKey, bool), String> {
        let mut prep = crate::prepare(source, bytes, self.peer_id, self.port, self.anonymous)?;
        let private = prep.meta.as_ref().is_some_and(|m| m.private);
        // A private torrent (BEP 27) stays off the DHT; others tell peers our DHT port.
        if self.dht.is_some() && !private { prep.params.config.dht_port = Some(self.port); }
        let key = prep.params.info_hashes.wire();
        if let Some(j) = self.jobs.get(&key) { return Ok((j.id, key, true)); }
        let magnet = prep.meta.as_ref().map(|m| sex_torrent::magnet::Magnet::from_metainfo(m).to_uri()).unwrap_or_else(|| format!("magnet:?xt=urn:btih:{}", sex_torrent::to_hex(&key)));
        say(&format!("[swingers.added] {} {}", sex_torrent::to_hex(&key), prep.name));
        let mut peers = prep.peers;
        peers.extend(extra_peers);
        self.add(prep.params, prep.name, prep.trackers, peers, dir.unwrap_or_else(|| self.dir.clone()), magnet);
        if let Some(j) = self.jobs.get_mut(&key) { j.private = private; }
        Ok((self.jobs[&key].id, key, false))
    }

    fn add(&mut self, params: TorrentParams, name: String, trackers: Vec<String>, peers: Vec<PeerAddr>, dir: PathBuf, magnet: String) {
        let now = self.now();
        let key = params.info_hashes.wire();
        let disk = params.layout.clone().map(|l| Disk::new(&dir, l, &sex_torrent::to_hex(&key)));
        let t = Torrent::new(params, now);
        let id = self.next_id; self.next_id += 1;
        let added = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        self.jobs.insert(key, Job { scan: None, next_dht: now + 1500, private: false, trackers, disk, next_announce: 0, announced_done: false, finished_at: None, name, id, added, dir, paused: false, magnet });
        if let Some(a) = self.session.add(t, now) { self.queue.extend(a); }
        let more = self.session.with(&key, now, |t, now| t.add_peers(&peers, now));
        self.queue.extend(more);
    }

    /// Runs until every torrent is done and has seeded `seed_secs`.
    /// `seed_secs: None` runs until stopped (daemon mode).
    pub fn run(&mut self, seed_secs: Option<u64>) {
        let mut last_tick = 0;
        let mut last_report = 0;
        loop {
            let now = self.now();
            self.drain();
            let mut busy = self.accept(now);
            busy |= self.pump(now);
            while let Ok(d) = self.done_rx.try_recv() { self.done(d); busy = true; }
            busy |= crate::remote::pump(self);
            // PieceDone marks the hash verified before its queued write runs.
            // Publish the readable span only after those writes have completed.
            if self.stream_http.is_some() { self.drain(); }
            busy |= crate::stream_http::pump(self);
            busy |= self.check_stream_disk(now);
            busy |= self.dht_pump(now);
            if now >= last_tick + 50 { last_tick = now; let a = self.session.on_tick(now); self.queue.extend(a); self.announce(now); }
            if now >= last_report + 2000 { last_report = now; self.report(now); }
            self.drain();
            if self.check_finished(now, seed_secs.unwrap_or(0)) && seed_secs.is_some() { break; }
            if !busy { std::thread::sleep(Duration::from_millis(2)); }
        }
        let now = self.now();
        let keys: Vec<TorrentKey> = self.jobs.keys().copied().collect();
        for k in keys { self.stop_announce(&k, now); }
    }

    fn report(&mut self, now: Millis) {
        for (k, _) in self.jobs.iter() {
            if let Some(t) = self.session.get(k) {
                let s = t.stats(now);
                say(&format!("[swingers.progress] {} {}.{}% down={}B/s up={}B/s peers={} state={:?}", sex_torrent::to_hex(k), s.progress_ppm / 10_000, (s.progress_ppm / 1000) % 10, s.download_rate, s.upload_rate, t.num_peers(), s.state));
            }
        }
    }

    fn check_finished(&mut self, now: Millis, seed_secs: u64) -> bool {
        let mut all = !self.jobs.is_empty();
        let keys: Vec<TorrentKey> = self.jobs.keys().copied().collect();
        for k in keys {
            let finished = self.session.get(&k).is_some_and(|t| t.is_finished() && t.state() != TorrentState::Checking);
            let job = self.jobs.get_mut(&k).expect("job");
            if finished && job.finished_at.is_none() {
                job.finished_at = Some(now);
                let a = self.session.with(&k, now, |t, now| t.flush_cache(now));
                self.queue.extend(a);
                self.drain();
                let daemon = self.rpc.is_some() || self.stream_http.is_some();
                let job = self.jobs.get_mut(&k).expect("job");
                if let Some(d) = job.disk.as_mut() {
                    d.close();
                    // The gates check every file; a daemon's files can be huge, so it skips this.
                    for (i, f) in d.layout().files.clone().iter().enumerate() {
                        if f.pad || daemon { continue; }
                        let path = d.path_of(i).expect("file");
                        let sum = std::fs::read(&path).map(|b| sex_torrent::to_hex(&Sha256::digest(&b))).unwrap_or_else(|e| format!("unreadable:{e}"));
                        say(&format!("[swingers.file] {} {}", path.display(), sum));
                    }
                }
                say(&format!("[swingers.done] {} {}", sex_torrent::to_hex(&k), job.name));
                job.next_announce = 0; // tell trackers we completed
            }
            let job = &self.jobs[&k];
            all &= job.finished_at.is_some_and(|t| now >= t + seed_secs * 1000);
        }
        all
    }

    /// Carries out queued engine actions.
    fn drain(&mut self) {
        while let Some(SessionAction { torrent, action }) = self.queue.pop_front() {
            let now = self.now();
            match action {
                Action::Send { peer, mut bytes } => if let Some(c) = self.conns.get_mut(&peer) { if let Some(k) = c.cipher.as_mut() { k.encrypt(&mut bytes); } c.out.extend(bytes); },
                Action::Close { peer, reason } => { if let Some(c) = self.conns.remove(&peer) { if std::env::var_os("SWINGERS_DEBUG").is_some() { say(&format!("[swingers.debug] close {:?} {:?}", c.addr, reason)); } } }
                Action::Connect { addr } => {
                    if self.conns.len() >= MAX_CONNECTING * 4 { let a = self.session.with(&torrent, now, |t, now| t.connect_failed(addr, now)); self.queue.extend(a); continue; }
                    let peer = self.next_peer; self.next_peer += 1;
                    let tx = self.done_tx.clone();
                    if std::thread::Builder::new().spawn(move || {
                        let stream = TcpStream::connect_timeout(&to_socket(addr), Duration::from_secs(8)).ok();
                        let _ = tx.send(Done::Connected { peer, torrent, addr, stream });
                    }).is_err() {
                        let a = self.session.with(&torrent, now, |t, now| t.connect_failed(addr, now));
                        self.queue.extend(a);
                    }
                }
                Action::Disk(op) => {
                    let Some(job) = self.jobs.get_mut(&torrent) else { continue };
                    let Some(disk) = job.disk.as_mut() else { continue };
                    match disk.run(op) {
                        Ok(Some(ReadDone { id, at, data: Ok(d) })) => { let a = self.session.with(&torrent, now, |t, now| t.on_disk_read(id, at, &d, now)); self.queue.extend(a); }
                        Ok(Some(ReadDone { id, data: Err(()), .. })) => { let a = self.session.with(&torrent, now, |t, now| t.on_disk_error(id, now)); self.queue.extend(a); }
                        Ok(None) => {}
                        Err(e) => { say(&format!("[swingers.failed] disk: {e}")); let a = self.session.with(&torrent, now, |t, now| t.on_write_error(now)); self.queue.extend(a); }
                    }
                }
                Action::Hash { piece, data } => { let _ = (piece, data); }
                Action::MetadataReceived(info) => self.metadata(torrent, &info, now),
                Action::DhtNode(addr) => { if let Some(d) = self.dht.as_mut() { d.add_node(addr, now); } }
                Action::PieceDone(_) => {
                    if self.stream_http.as_ref().is_some_and(|s| s.target == torrent) {
                        let a = self.session.with(&torrent, now, |t, now| t.flush_cache(now));
                        self.queue.extend(a);
                    }
                }
                Action::Finished | Action::PieceFailed(_) => {}
                Action::StateChanged(s) => say(&format!("[swingers.state] {} {:?}", sex_torrent::to_hex(&torrent), s)),
            }
        }
    }

    fn metadata(&mut self, torrent: TorrentKey, info: &[u8], now: Millis) {
        match Metainfo::from_info_bytes(info) {
            Ok(m) => match m.layout() {
                Ok(l) => {
                    let mut have = None;
                    if let Some(job) = self.jobs.get_mut(&torrent) {
                        job.name = m.name.clone();
                        job.private = m.private;
                        let mut disk = Disk::new(&job.dir, l.clone(), &sex_torrent::to_hex(&torrent));
                        let file = self.stream_http.as_ref().filter(|s| s.target == torrent)
                            .and_then(|s| s.selected_file(&l)).map(|s| s.0);
                        if let Some(file) = file {
                            let bytes = disk.path_of(file).and_then(|p| p.metadata().ok()).map_or(0, |s| s.len());
                            if let Some((first, last)) = l.file_pieces(file).filter(|_| bytes > 0 && l.piece_length <= 16 * 1024 * 1024) {
                                let existing_end = l.files[file].offset + bytes.min(l.files[file].length);
                                let last = last.min(((existing_end - 1) / l.piece_length as u64) as u32);
                                let mut bits = sex_torrent::peer::Bitfield::new(l.num_pieces());
                                let count = (512 * 1024 / l.piece_length).clamp(1, 32);
                                let head_end = first.saturating_add(count).min(last);
                                for piece in (first..head_end).chain(core::iter::once(last)) {
                                    if disk.existing_piece(file, piece).is_some_and(|data| m.verify_piece(piece, &data) == Some(true)) { bits.set(piece); }
                                }
                                say(&format!("[swingers.reuse] startup_pieces={}", bits.count()));
                                if head_end < last { job.scan = Some(DiskScan { file, next: head_end, last }); }
                                have = Some(bits);
                            }
                        }
                        job.disk = Some(disk);
                    }
                    say(&format!("[swingers.metadata] {} {} files={}", sex_torrent::to_hex(&torrent), m.name, m.files.iter().filter(|f| !f.attr.pad).count()));
                    let v = m.verifier();
                    let a = self.session.with(&torrent, now, move |t, now| t.set_metadata_with_have(l, Some(v), have, now).unwrap_or_default());
                    self.queue.extend(a);
                }
                Err(e) => say(&format!("[swingers.failed] metadata layout: {e:?}")),
            },
            Err(e) => say(&format!("[swingers.failed] metadata: {e:?}")),
        }
    }

    /// Check one bounded batch between HTTP and peer service turns.
    fn check_stream_disk(&mut self, now: Millis) -> bool {
        let Some(key) = self.stream_http.as_ref().map(|s| s.target) else { return false };
        let Some(job) = self.jobs.get_mut(&key) else { return false };
        let (Some(mut scan), Some(disk)) = (job.scan.take(), job.disk.as_mut()) else { return false };
        let batch = (256 * 1024 / disk.layout().piece_length).clamp(1, 16);
        let stop = scan.next.saturating_add(batch).min(scan.last);
        for piece in scan.next..stop {
            if self.session.get(&key).and_then(|t| t.have()).is_some_and(|h| h.get(piece)) { continue; }
            if let Some(data) = disk.existing_piece(scan.file, piece) {
                let actions = self.session.with(&key, now, |t, now| t.check_existing_piece(piece, &data, now));
                self.queue.extend(actions);
            }
        }
        scan.next = stop;
        if stop < scan.last { job.scan = Some(scan); }
        true
    }

    fn done(&mut self, d: Done) {
        let now = self.now();
        match d {
            Done::Connected { peer, torrent, addr, stream: Some(s) } => {
                let _ = s.set_nonblocking(true);
                let _ = s.set_nodelay(true);
                self.conns.insert(peer, Conn { stream: s, addr, torrent: Some(torrent), first: Vec::new(), out: VecDeque::new(), mse: None, cipher: None });
                let a = self.session.connected(&torrent, peer, addr, now);
                self.queue.extend(a);
            }
            Done::Connected { torrent, addr, stream: None, .. } => { let a = self.session.with(&torrent, now, |t, now| t.connect_failed(addr, now)); self.queue.extend(a); }
            Done::Announced { torrent, url, peers, interval, error } => {
                if let Some(e) = error { say(&format!("[swingers.tracker] {url} failed: {e}")); }
                else { say(&format!("[swingers.tracker] {url} peers={}", peers.len())); }
                if let Some(job) = self.jobs.get_mut(&torrent) { job.next_announce = now + interval.clamp(60, 3600) * 1000; }
                let a = self.session.with(&torrent, now, |t, now| t.add_peers(&peers, now));
                self.queue.extend(a);
            }
        }
    }

    fn accept(&mut self, _now: Millis) -> bool {
        let Some(l) = self.listener.as_ref() else { return false };
        let mut any = false;
        while let Ok((s, a)) = l.accept() {
            any = true;
            if self.conns.len() >= 500 { continue; }
            let _ = s.set_nonblocking(true);
            let peer = self.next_peer; self.next_peer += 1;
            let mse = Some(Handshake::responder(Policy::PreferEncryption, &mut |b: &mut [u8]| crate::random(b)));
            self.conns.insert(peer, Conn { stream: s, addr: to_peer(a), torrent: None, first: Vec::new(), out: VecDeque::new(), mse, cipher: None });
        }
        any
    }

    /// Moves bytes between sockets and the engine. Returns whether anything moved.
    fn pump(&mut self, now: Millis) -> bool {
        let mut any = false;
        let mut closed = Vec::new();
        let mut actions = Vec::new();
        let peers: Vec<u32> = self.conns.keys().copied().collect();
        let mut buf = vec![0u8; 64 * 1024];
        let req2: HashMap<[u8; 20], [u8; 20]> = self.jobs.keys().map(|k| (req2_hash(k), *k)).collect();
        for peer in peers {
            let c = self.conns.get_mut(&peer).expect("conn");
            // Write what is queued.
            while !c.out.is_empty() {
                let (a, _) = c.out.as_slices();
                match c.stream.write(a) {
                    Ok(0) => { closed.push(peer); break; }
                    Ok(n) => { c.out.drain(..n); any = true; }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => { closed.push(peer); break; }
                }
            }
            // Read what arrived (bounded per round so one peer cannot starve the rest).
            for _ in 0..8 {
                if c.out.len() > 4 << 20 { break; }
                match c.stream.read(&mut buf) {
                    Ok(0) => { closed.push(peer); break; }
                    Ok(n) => {
                        any = true;
                        // Protocol encryption (or a plain handshake) on incoming connections.
                        let mut data = buf[..n].to_vec();
                        if let Some(h) = c.mse.as_mut() {
                            match h.feed(&data, &mut |r: &[u8; 20]| req2.get(r).copied()) {
                                Ok(Progress::NeedMore) => { c.out.extend(h.take_output()); continue; }
                                Ok(Progress::Done(est)) => { c.out.extend(h.take_output()); c.mse = None; c.cipher = Some(est.cipher); data = est.payload; }
                                Err(e) => { if std::env::var_os("SWINGERS_DEBUG").is_some() { say(&format!("[swingers.debug] mse {:?} {e:?}", c.addr)); } closed.push(peer); break; }
                            }
                        } else if let Some(k) = c.cipher.as_mut() { k.decrypt(&mut data); }
                        if data.is_empty() { continue; }
                        match c.torrent {
                            Some(_) => actions.extend(self.session.on_peer_bytes(peer, &data, now)),
                            None => {
                                c.first.extend_from_slice(&data);
                                match self.session.route(&c.first) {
                                    Ok(Some(k)) => { c.torrent = Some(k); let first = std::mem::take(&mut c.first); actions.extend(self.session.accept(&k, peer, c.addr, &first, now)); }
                                    Ok(None) if c.first.len() < 68 => {}
                                    _ => { closed.push(peer); }
                                }
                            }
                        }
                        if closed.last() == Some(&peer) { break; }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => { closed.push(peer); break; }
                }
            }
        }
        self.queue.extend(actions);
        for p in closed {
            if let Some(c) = self.conns.remove(&p) {
                if c.torrent.is_some() { let a = self.session.peer_closed(p, now); self.queue.extend(a); }
            }
        }
        any
    }

    fn announce_params(&self, key: &TorrentKey, event: AnnounceEvent, now: Millis) -> AnnounceParams {
        let mut p = AnnounceParams::new(*key, self.peer_id.0, self.port, self.key);
        if let Some(t) = self.session.get(key) { let s = t.stats(now); p.uploaded = s.uploaded; p.downloaded = s.downloaded; p.left = s.left; }
        p.event = event;
        p.anonymous = self.anonymous;
        p
    }

    fn announce(&mut self, now: Millis) {
        let keys: Vec<TorrentKey> = self.jobs.keys().copied().collect();
        for k in keys {
            let job = &self.jobs[&k];
            if job.trackers.is_empty() || now < job.next_announce { continue; }
            let event = if job.finished_at.is_some() && !job.announced_done { AnnounceEvent::Completed } else if job.next_announce == 0 && job.finished_at.is_none() { AnnounceEvent::Started } else { AnnounceEvent::None };
            let params = self.announce_params(&k, event, now);
            let job = self.jobs.get_mut(&k).expect("job");
            if event == AnnounceEvent::Completed { job.announced_done = true; }
            job.next_announce = now + 120_000; // until the answer sets the tracker's interval
            for url in job.trackers.clone() {
                let tx = self.done_tx.clone();
                let p = params.clone();
                if std::thread::Builder::new().spawn(move || {
                    let (peers, interval, error) = match tracker_announce(&url, &p) { Ok((a, i)) => (a, i, None), Err(e) => (Vec::new(), 300, Some(e)) };
                    let _ = tx.send(Done::Announced { torrent: k, url, peers, interval, error });
                }).is_err() {
                    job.next_announce = now + 5000;
                    break;
                }
            }
        }
    }

    fn stop_announce(&mut self, key: &TorrentKey, now: Millis) {
        let p = self.announce_params(key, AnnounceEvent::Stopped, now);
        // Tell every tracker at once and wait at most a few seconds: a dead UDP tracker
        // would otherwise hold the exit through its retries.
        let (tx, rx) = channel();
        let urls = self.jobs[key].trackers.clone();
        for url in urls.iter().cloned() { let (tx, p) = (tx.clone(), p.clone()); std::thread::spawn(move || { let _ = tracker_announce(&url, &p); let _ = tx.send(()); }); }
        let until = Instant::now() + Duration::from_secs(3);
        for _ in &urls { if rx.recv_timeout(until.saturating_duration_since(Instant::now())).is_err() { break; } }
    }
}

/// One announce to an `http://` or `udp://` tracker (`https://` comes with TLS).
fn tracker_announce(url: &str, p: &AnnounceParams) -> Result<(Vec<PeerAddr>, u64), String> {
    if url.starts_with("udp://") { udp_announce(url, p) } else { http_announce(url, p) }
}

/// A BEP 15 announce: the engine's `UdpTracker` does connect, retries and timeouts; this
/// thread owns the socket and the clock.
fn udp_announce(url: &str, p: &AnnounceParams) -> Result<(Vec<PeerAddr>, u64), String> {
    let u = parse_url(url).ok_or("bad tracker URL")?;
    let addr = to_socket(crate::resolve(&u.host, u.port).into_iter().next().ok_or("no address")?);
    let sock = UdpSocket::bind(if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }).map_err(|e| e.to_string())?;
    sock.connect(addr).map_err(|e| e.to_string())?;
    let mut t = UdpTracker::new(&u, addr.is_ipv6()).with_max_retries(3);
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as Millis;
    let mut rng = |b: &mut [u8]| crate::random(b);
    sock.send(&t.request(UdpRequest::Announce(p.clone()), now(), &mut rng)).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 2048];
    loop {
        let wait = t.next_deadline().map(|d| d.saturating_sub(now()).max(1)).unwrap_or(1000);
        let _ = sock.set_read_timeout(Some(Duration::from_millis(wait)));
        let ev = match sock.recv(&mut buf) {
            Ok(n) => t.on_packet(&buf[..n], now(), &mut rng),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => t.on_tick(now(), &mut rng),
            Err(e) => return Err(e.to_string()),
        };
        match ev {
            Some(UdpEvent::Send(b)) => { let _ = sock.send(&b); }
            Some(UdpEvent::Announced(r)) => return Ok((r.peers, r.interval.unwrap_or(1800) as u64)),
            Some(UdpEvent::Failed(e)) => return Err(format!("{e:?}")),
            Some(UdpEvent::Scraped(_)) | None => {}
        }
    }
}

/// One HTTP announce.
fn http_announce(url: &str, p: &AnnounceParams) -> Result<(Vec<PeerAddr>, u64), String> {
    let target = announce_request(url, p).map_err(|e| format!("{e:?}"))?;
    #[cfg(not(target_os = "hermit"))]
    if target.tls { return Err("HTTPS tracker needs the SexOS TLS service".into()); }
    let addr = crate::resolve(&target.host, target.port).into_iter().next().ok_or("no address")?;
    let mut s = TcpStream::connect_timeout(&to_socket(addr), Duration::from_secs(10)).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    #[cfg(target_os = "hermit")]
    if target.tls {
        use std::os::hermit::io::AsRawFd;
        let status = unsafe { sex_std::sys::sys_tls_start(s.as_raw_fd(), target.host.as_ptr(), target.host.len()) };
        if status != 0 { return Err(format!("tracker TLS failed ({status})")); }
    }
    let ua = if p.anonymous { String::new() } else { "User-Agent: Swingers/0.1\r\n".into() };
    write!(s, "GET {} HTTP/1.0\r\nHost: {}\r\n{ua}Connection: close\r\n\r\n", target.path_and_query, target.host_header).map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    s.take(4 << 20).read_to_end(&mut body).map_err(|e| e.to_string())?;
    let split = body.windows(4).position(|w| w == b"\r\n\r\n").ok_or("no HTTP header")?;
    let r = parse_announce(&body[split + 4..]).map_err(|e| format!("{e:?}"))?;
    Ok((r.peers, r.interval.unwrap_or(1800) as u64))
}
