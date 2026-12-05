// SPDX-License-Identifier: GPL-3.0-only
//! Ordinary async Rust on SexOS: tokio's multi-threaded runtime, its timers and wakers,
//! TCP and UDP through mio, and hyper's HTTP/1.1 client and server, all unchanged from
//! what they are elsewhere (tokio and socket2 carry small `SexOS:` cfg patches in
//! vendor/; mio is crates.io's own, which knows std's Hermit target).
//!
//! `run +net stdnet-async HOST ECHO_PORT LISTEN_PORT HTTP_PORT [REQUESTS]`:
//! talks to TCP and UDP echo services and an HTTP server on HOST, then serves HTTP on
//! LISTEN_PORT until REQUESTS requests (default 3) were answered. Lines the program
//! gate reads: `[stdnet-async.listening] port=`, `[stdnet-async.served] n= us=` and the
//! score `[stdnet-async.ok|fail] passed=N/M`.
//!
//! `run +net stdnet-async bench HOST ECHO_PORT CONNECTIONS ROUNDS`: the benchmark: that
//! many connections at once, each doing ROUNDS 64-byte echoes; prints round trips per
//! second and the p50/p99 round trip in microseconds (`[stdnet-async.bench]`).
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response};
use sex_std as _;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

fn record(line: &str) { sex_std::record(line); }

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio runtime");
    if args.get(1).map(String::as_str) == Some("bench") {
        rt.block_on(bench(&args[2..]));
    } else {
        rt.block_on(smoke(&args[1..]));
    }
}

async fn smoke(args: &[String]) {
    let host = args.first().cloned().unwrap_or_else(|| "10.0.2.2".into());
    let echo: u16 = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(7);
    let listen: u16 = args.get(2).and_then(|p| p.parse().ok()).unwrap_or(8081);
    let http: u16 = args.get(3).and_then(|p| p.parse().ok()).unwrap_or(80);
    let requests: usize = args.get(4).and_then(|p| p.parse().ok()).unwrap_or(3);
    let mut passed = 0;
    let mut total = 0;
    let mut check = |name: &str, ok: bool| {
        total += 1;
        if ok { passed += 1; }
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
    };

    // Timers: a sleep is about as long as asked.
    let t = Instant::now();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let slept = t.elapsed();
    println!("slept 50 ms: {slept:?}");
    check("tokio::time::sleep", slept >= Duration::from_millis(45) && slept < Duration::from_millis(1000));

    // A waker from another thread (eventfd + the bell): a blocking thread answers a
    // oneshot while the runtime's workers sleep in poll.
    let (tx, rx) = tokio::sync::oneshot::channel();
    let t = Instant::now();
    tokio::task::spawn_blocking(move || { std::thread::sleep(Duration::from_millis(20)); let _ = tx.send(7u32); });
    let got = tokio::time::timeout(Duration::from_secs(5), rx).await;
    let woke = t.elapsed();
    println!("woken from another thread after {woke:?}");
    check("waker across threads", matches!(got, Ok(Ok(7))) && woke < Duration::from_millis(500));

    // Tasks spread over the workers, joined.
    let count = Arc::new(AtomicUsize::new(0));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..64 { let c = count.clone(); set.spawn(async move { tokio::task::yield_now().await; c.fetch_add(1, Ordering::Relaxed); }); }
    while set.join_next().await.is_some() {}
    check("64 tasks joined", count.load(Ordering::Relaxed) == 64);

    // TCP: 64 KiB out and back through the echo service.
    let target = format!("{host}:{echo}");
    let big: Vec<u8> = (0..64 * 1024).map(|i| (i * 7 % 251) as u8).collect();
    let tcp = async {
        let mut s = TcpStream::connect(&target).await?;
        s.set_nodelay(true)?;
        let (mut r, mut w) = s.split();
        let send = async { w.write_all(&big).await };
        let mut back = vec![0u8; big.len()];
        let recv = async { r.read_exact(&mut back).await };
        let (a, b) = tokio::join!(send, recv);
        a?; b?;
        Ok::<_, std::io::Error>(back)
    };
    match tokio::time::timeout(Duration::from_secs(60), tcp).await {
        Ok(Ok(back)) => check("TCP echo 64 KiB", back == big),
        e => { println!("TCP echo: {e:?}"); check("TCP echo 64 KiB", false) }
    }

    // Sixteen connections at once.
    let mut set = tokio::task::JoinSet::new();
    for k in 0..16u8 {
        let target = target.clone();
        set.spawn(async move {
            let mut s = TcpStream::connect(&target).await?;
            let msg = vec![k; 4096];
            s.write_all(&msg).await?;
            let mut back = vec![0u8; msg.len()];
            s.read_exact(&mut back).await?;
            Ok::<bool, std::io::Error>(back == msg)
        });
    }
    let mut good = 0;
    let all = tokio::time::timeout(Duration::from_secs(60), async { while let Some(r) = set.join_next().await { if matches!(r, Ok(Ok(true))) { good += 1; } } }).await;
    println!("concurrent connections echoed: {good}/16");
    check("16 connections at once", all.is_ok() && good == 16);

    // A read that times out on an idle connection.
    let idle = async {
        let mut s = TcpStream::connect(&target).await?;
        let mut b = [0u8; 1];
        let t = Instant::now();
        let r = tokio::time::timeout(Duration::from_millis(200), s.read(&mut b)).await;
        Ok::<_, std::io::Error>((r.is_err(), t.elapsed()))
    };
    match tokio::time::timeout(Duration::from_secs(30), idle).await {
        Ok(Ok((timed_out, took))) => { println!("idle read gave up after {took:?}"); check("read timeout", timed_out && took >= Duration::from_millis(190)) }
        e => { println!("idle read: {e:?}"); check("read timeout", false) }
    }

    // UDP: one datagram out and back.
    let udp = async {
        let u = UdpSocket::bind("0.0.0.0:0").await?;
        u.send_to(b"datagram", &target).await?;
        let mut b = [0u8; 64];
        let (n, _) = u.recv_from(&mut b).await?;
        Ok::<_, std::io::Error>(b[..n].to_vec())
    };
    match tokio::time::timeout(Duration::from_secs(10), udp).await {
        Ok(Ok(b)) => check("UDP echo", b == b"datagram"),
        e => { println!("UDP: {e:?}"); check("UDP echo", false) }
    }

    // hyper's client against the host's HTTP server.
    let client = async {
        let s = TcpStream::connect(format!("{host}:{http}")).await.map_err(|e| e.to_string())?;
        let (mut send, conn) = hyper::client::conn::http1::handshake(Io(s)).await.map_err(|e| e.to_string())?;
        tokio::spawn(conn);
        let req = Request::get("/hello").header("host", host.as_str()).body(Full::new(Bytes::new())).map_err(|e| e.to_string())?;
        let res = send.send_request(req).await.map_err(|e| e.to_string())?;
        let status = res.status();
        let body = res.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
        Ok::<_, String>((status, body))
    };
    match tokio::time::timeout(Duration::from_secs(60), client).await {
        Ok(Ok((status, body))) => { println!("hyper client: {status} {:?}", String::from_utf8_lossy(&body)); check("hyper client GET", status == 200 && body.as_ref() == b"hello from the host") }
        e => { println!("hyper client: {e:?}"); check("hyper client GET", false) }
    }

    // hyper's server: the gate connects through a forwarded port.
    let served = Arc::new(AtomicUsize::new(0));
    match TcpListener::bind(("0.0.0.0", listen)).await {
        Ok(l) => {
            record(&format!("[stdnet-async.listening] port={listen}"));
            let all = tokio::time::timeout(Duration::from_secs(300), async {
                let mut conns = tokio::task::JoinSet::new();
                while served.load(Ordering::Acquire) < requests {
                    let accepted = tokio::select! {
                        a = l.accept() => a,
                        _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
                    };
                    let Ok((s, _)) = accepted else { continue };
                    let served = served.clone();
                    conns.spawn(async move {
                        let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                            let served = served.clone();
                            async move {
                                let t = Instant::now();
                                let body = match req.uri().path() { "/ping" => "pong".to_string(), p => format!("SexOS async {p}") };
                                let n = served.fetch_add(1, Ordering::AcqRel) + 1;
                                record(&format!("[stdnet-async.served] n={n} us={}", t.elapsed().as_micros()));
                                Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(body))))
                            }
                        });
                        let _ = hyper::server::conn::http1::Builder::new().serve_connection(Io(s), svc).await;
                    });
                }
                // Let the last answers leave before the score.
                let _ = tokio::time::timeout(Duration::from_secs(5), async { while conns.join_next().await.is_some() {} }).await;
            }).await;
            check("hyper server answered", all.is_ok() && served.load(Ordering::Acquire) >= requests);
        }
        Err(e) => { println!("bind {listen}: {e}"); check("hyper server answered", false) }
    }

    record(&format!("[stdnet-async.{}] passed={passed}/{total}", if passed == total { "ok" } else { "fail" }));
}

/// The benchmark: `connections` connections at once, each `rounds` 64-byte echoes.
async fn bench(args: &[String]) {
    let host = args.first().cloned().unwrap_or_else(|| "10.0.2.2".into());
    let echo: u16 = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(7);
    let connections: usize = args.get(2).and_then(|p| p.parse().ok()).unwrap_or(16);
    let rounds: usize = args.get(3).and_then(|p| p.parse().ok()).unwrap_or(200);
    let target = format!("{host}:{echo}");
    let began = Instant::now();
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..connections {
        let target = target.clone();
        set.spawn(async move {
            let mut times = Vec::with_capacity(rounds);
            let Ok(mut s) = TcpStream::connect(&target).await else { return times };
            let _ = s.set_nodelay(true);
            let msg = [0x5au8; 64];
            let mut back = [0u8; 64];
            for _ in 0..rounds {
                let t = Instant::now();
                if s.write_all(&msg).await.is_err() || s.read_exact(&mut back).await.is_err() { break; }
                times.push(t.elapsed().as_micros() as u64);
            }
            times
        });
    }
    let mut all = Vec::new();
    while let Some(Ok(t)) = set.join_next().await { all.extend(t); }
    let secs = began.elapsed().as_secs_f64();
    all.sort_unstable();
    let at = |q: f64| all.get(((all.len() as f64 * q) as usize).min(all.len().saturating_sub(1))).copied().unwrap_or(0);
    let line = format!("[stdnet-async.bench] connections={connections} rounds={} per_second={:.0} p50_us={} p99_us={} seconds={secs:.2}", all.len(), all.len() as f64 / secs, at(0.5), at(0.99));
    println!("{line}");
    record(&line);
}

/// tokio's streams as hyper's (what hyper-util's `TokioIo` does, without the crate).
struct Io(TcpStream);
impl hyper::rt::Read for Io {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, mut buf: hyper::rt::ReadBufCursor<'_>) -> Poll<std::io::Result<()>> {
        let n = unsafe {
            let mut rb = ReadBuf::uninit(buf.as_mut());
            match Pin::new(&mut self.0).poll_read(cx, &mut rb) {
                Poll::Ready(Ok(())) => rb.filled().len(),
                other => return other,
            }
        };
        unsafe { buf.advance(n) };
        Poll::Ready(Ok(()))
    }
}
impl hyper::rt::Write for Io {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> { Pin::new(&mut self.0).poll_write(cx, buf) }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.0).poll_flush(cx) }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.0).poll_shutdown(cx) }
}
