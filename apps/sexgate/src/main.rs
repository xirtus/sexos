// SPDX-License-Identifier: GPL-3.0-only
//! `sexgate`: remote access to this machine for outside SSH clients.
//! `run +net sexgate [--port N] [--xsh-port N] [--dir FOLDER] [--share FOLDER] [--classic-kex]`
//!
//! Listens on TCP 22 (or `--port`) for SSH, and on TCP 9022 (or `--xsh-port`) for xsh
//! when `xsh_authorized` lists a key. Its files live in `--dir` (default
//! `/system/sexgate`): `host_ed25519` (made on first run; the line to add to clients'
//! `known_hosts` is printed) and `authorized_keys` (OpenSSH format; each key gets only
//! the `caps="cap://sexfiles/<folder>?ops=rwcd"` it lists). Without an
//! `authorized_keys` nobody can log in.
//!
//! Like every program, sexgate sees its own folder as `/`. The folders in caps are
//! inside `--share` (default `/`, sexgate's own folder). To serve one of the person's
//! folders, grant it to the run: `run +net sexgate --share @/home/photos`. `--dir`
//! takes a granted folder the same way.
//!
//! xsh (X9's shell protocol; the `xsh` client is in github.com/xirtus/x9) has its own
//! files in `--dir`: `xsh_identity` (made on first run; its fingerprint is printed, for
//! `xsh -k`) and `xsh_authorized`, one line per client:
//! `xsh-sha384:<fingerprint> cap://sexfiles/<folder>?ops=rwcd [cap://sexshell] [note]`.
//! File caps give `xsh ls/get/put/...` in that folder; `cap://sexshell` adds a shell
//! (Spindle's, over those folders only).
//!
//! SSH key exchange is post-quantum (mlkem768x25519-sha256, OpenSSH 9.9+); `--classic-kex`
//! also lets older clients in with curve25519-sha256.
use sex_ssh::{authorized, keys::Ed25519, server::Config};
use sexgate_core::{files::{Files, Platform, StdFiles}, xsh::Identity, xshd::{parse_authorized, XshConnection, XshKey}, Connection};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sex_std as _;

fn log(s: &str) { println!("{s}"); sex_std::record(&format!("[sexgate] {s}")); }

/// RDRAND hashed with a running pool; refuses to run without a hardware generator.
fn random() -> Box<dyn FnMut(&mut [u8]) + Send> {
    if core::arch::x86_64::__cpuid(1).ecx & (1 << 30) == 0 { log("no hardware random number generator: refusing to run"); std::process::exit(1); }
    let mut pool = [0u8; 32];
    rdrand(&mut pool);
    let mut n = 0u64;
    Box::new(move |out: &mut [u8]| for chunk in out.chunks_mut(32) {
        let mut fresh = [0u8; 32];
        rdrand(&mut fresh);
        n += 1;
        let block: [u8; 32] = Sha256::new().chain_update(pool).chain_update(fresh).chain_update(n.to_le_bytes()).finalize().into();
        chunk.copy_from_slice(&block[..chunk.len()]);
        pool = Sha256::digest(block).into();
    })
}
fn rdrand(out: &mut [u8]) {
    for chunk in out.chunks_mut(8) {
        let mut v = 0u64;
        // SAFETY: RDRAND exists (checked in `random`); retried as Intel advises.
        for _ in 0..10 { if unsafe { core::arch::x86_64::_rdrand64_step(&mut v) } == 1 { break; } }
        chunk.copy_from_slice(&v.to_le_bytes()[..chunk.len()]);
    }
}

fn host_key(dir: &Path, rng: &mut dyn FnMut(&mut [u8])) -> Ed25519 {
    let file = dir.join("host_ed25519");
    if let Ok(text) = std::fs::read_to_string(&file) {
        match Ed25519::from_openssh(&text) { Ok(k) => return k, Err(e) => { log(&format!("can't use {}: {e:?}", file.display())); std::process::exit(1) } }
    }
    let (mut seed, mut check) = ([0u8; 32], [0u8; 4]);
    rng(&mut seed);
    rng(&mut check);
    let mut k = Ed25519::from_seed(seed);
    k.comment = "sexgate".into();
    let _ = std::fs::create_dir_all(dir);
    if std::fs::write(&file, k.to_openssh(u32::from_le_bytes(check))).is_err() { log("can't save the host key"); std::process::exit(1); }
    log("made a new host key");
    k
}

/// SexOS's file calls where `std::fs` on this target lacks them. There are no symlinks.
fn platform() -> Platform {
    use sex_std::fs::FileExt;
    Platform {
        // The spelling only: whether the path exists is found out by the call that uses it.
        canonicalize: |p| sex_std::fs::canonical(p.as_os_str().as_encoded_bytes()),
        rename: |a, b| sex_std::fs::rename(a, b),
        place_new: |part, target| {
            if std::fs::metadata(target).is_ok() { return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)); }
            sex_std::fs::rename(part, target)
        },
        read_dir: |p| sex_std::fs::read_dir(p),
        sync: |f| f.fsync(),
        symlinks: false,
    }
}

fn serve(mut sock: TcpStream, config: Config, share: String, rng: Box<dyn FnMut(&mut [u8])>) {
    let peer = sock.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let _ = sock.set_read_timeout(Some(Duration::from_secs(600)));
    let files = match StdFiles::on(Path::new(&share), platform()) { Ok(f) => f, Err(e) => { log(&format!("files: {e}")); return } };
    let clock = || SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut c = Connection::new(config, Box::new(files), rng, Box::new(clock));
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let out = c.output();
        if !out.is_empty() && sock.write_all(&out).is_err() { break; }
        for line in c.take_log() { log(&format!("{peer}: {line}")); }
        if c.closed() { break; }
        let n = match sock.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => n };
        if c.receive(&buf[..n]).is_err() { let out = c.output(); let _ = sock.write_all(&out); break; }
    }
    for line in c.take_log() { log(&format!("{peer}: {line}")); }
}

const XSH_STACK: usize = 8 << 20;

/// The xsh identity: 64 random bytes as hex, the format the `xsh` tools use.
fn xsh_identity(dir: &Path, fresh: [u8; 64]) -> Identity {
    let file = dir.join("xsh_identity");
    let unhex = |t: &str| -> Option<[u8; 64]> {
        let t = t.trim().as_bytes();
        if t.len() != 128 { return None; }
        let mut seed = [0u8; 64];
        for (i, pair) in t.chunks(2).enumerate() { seed[i] = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?; }
        Some(seed)
    };
    if let Ok(text) = std::fs::read_to_string(&file) {
        match unhex(&text) { Some(seed) => return Identity::from_seed(&seed), None => { log(&format!("can't use {}: not an xsh identity", file.display())); std::process::exit(1) } }
    }
    let seed = fresh;
    let text: String = seed.iter().map(|b| format!("{b:02x}")).collect();
    let _ = std::fs::create_dir_all(dir);
    if std::fs::write(&file, format!("{text}\n")).is_err() { log("can't save the xsh identity"); std::process::exit(1); }
    log("made a new xsh identity");
    Identity::from_seed(&seed)
}

fn serve_xsh(mut sock: TcpStream, identity: Arc<Identity>, keys: Arc<Vec<XshKey>>, share: String, rng: Box<dyn FnMut(&mut [u8])>) {
    let peer = sock.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let _ = sock.set_read_timeout(Some(Duration::from_secs(900)));
    let files: Box<dyn Files> = match StdFiles::on(Path::new(&share), platform()) { Ok(f) => Box::new(f), Err(e) => { log(&format!("files: {e}")); return } };
    let clock = || SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut c = XshConnection::new(identity, keys, Rc::new(RefCell::new(files)), rng, Rc::new(clock));
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = match sock.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => n };
        let over = c.receive(&buf[..n]).is_err();
        let out = c.output();
        if !out.is_empty() && sock.write_all(&out).is_err() { break; }
        for line in c.take_log() { log(&format!("xsh {peer}: {line}")); }
        if over || c.closed() { break; }
    }
    for line in c.take_log() { log(&format!("xsh {peer}: {line}")); }
}

/// A generator for one connection, seeded fresh from the daemon's.
fn own_rng(seed: [u8; 32]) -> Box<dyn FnMut(&mut [u8])> {
    let mut own = random();
    let mut mix: [u8; 32] = Sha256::digest(seed).into();
    Box::new(move |out: &mut [u8]| { own(out); for (i, b) in out.iter_mut().enumerate() { *b ^= mix[i % 32]; } mix = Sha256::digest(mix).into(); })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut port, mut dir, mut share, mut classic) = (22u16, "/system/sexgate".to_string(), "/".to_string(), false);
    let mut xsh_port = 9022u16;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => port = it.next().and_then(|p| p.parse().ok()).unwrap_or(22),
            "--xsh-port" => xsh_port = it.next().and_then(|p| p.parse().ok()).unwrap_or(9022),
            "--dir" => dir = it.next().unwrap_or(dir),
            "--share" => share = it.next().unwrap_or(share),
            "--classic-kex" => classic = true,
            _ => { println!("usage: sexgate [--port N] [--xsh-port N] [--dir FOLDER] [--share FOLDER] [--classic-kex]"); std::process::exit(2) }
        }
    }
    let dir = Path::new(&dir);
    let mut rng = random();
    let key = host_key(dir, &mut *rng);
    log(&format!("host key for clients' known_hosts: {}", key.authorized_line()));
    let text = std::fs::read_to_string(dir.join("authorized_keys")).unwrap_or_default();
    let (keys, errors) = authorized::parse(&text);
    for e in errors { log(&format!("authorized_keys line {}: {} (line ignored)", e.line, e.reason)); }
    if keys.is_empty() { log(&format!("no usable keys in {}: nobody can log in", dir.join("authorized_keys").display())); }
    let listener = match TcpListener::bind(("0.0.0.0", port)) { Ok(l) => l, Err(e) => { log(&format!("can't listen on port {port}: {e}")); std::process::exit(1) } };
    if let Err(e) = StdFiles::on(Path::new(&share), platform()) { log(&format!("can't serve the folder {share}: {e}")); std::process::exit(1); }
    // xsh, on its own port, when someone is listed for it.
    let (xsh_keys, errors) = parse_authorized(&std::fs::read_to_string(dir.join("xsh_authorized")).unwrap_or_default());
    for (line, why) in errors { log(&format!("xsh_authorized line {line}: {why} (line ignored)")); }
    if !xsh_keys.is_empty() {
        let mut fresh = [0u8; 64];
        rng(&mut fresh);
        let (dir, share) = (dir.to_path_buf(), share.clone());
        // Its own threads, with room on the stack: ML-DSA-87 and ML-KEM-1024 work on large arrays.
        let started = std::thread::Builder::new().stack_size(XSH_STACK).spawn(move || {
            let identity = Arc::new(xsh_identity(&dir, fresh));
            log(&format!("xsh server fingerprint: {}", identity.public().fingerprint_text()));
            let listener = match TcpListener::bind(("0.0.0.0", xsh_port)) { Ok(l) => l, Err(e) => { log(&format!("can't listen for xsh on port {xsh_port}: {e}")); return } };
            log(&format!("xsh listening on port {xsh_port}, {} keys", xsh_keys.len()));
            let keys = Arc::new(xsh_keys);
            let mut seeds = random();
            for sock in listener.incoming() {
                let Ok(sock) = sock else { continue };
                let mut seed = [0u8; 32];
                seeds(&mut seed);
                let (identity, keys, share) = (identity.clone(), keys.clone(), share.clone());
                let _ = std::thread::Builder::new().stack_size(XSH_STACK).spawn(move || serve_xsh(sock, identity, keys, share, own_rng(seed)));
            }
        });
        if started.is_err() { log("can't start the xsh listener"); }
    }
    log(&format!("listening on port {port}, {} keys{}", keys.len(), if classic { ", classic key exchange allowed" } else { "" }));
    for sock in listener.incoming() {
        let Ok(sock) = sock else { continue };
        let config = Config { host_key: key.clone(), authorized: keys.clone(), allow_classic_kex: classic, banner: None };
        // Each connection draws from its own generator, seeded fresh.
        let mut seed = [0u8; 32];
        rng(&mut seed);
        let share = share.clone();
        std::thread::spawn(move || serve(sock, config, share, own_rng(seed)));
    }
}
