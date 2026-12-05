use super::*;
use crate::authorized;
use crate::{Auth, Client, Event, Run};
use std::{boxed::Box, format, io::{Read, Write}, net::TcpListener, process::{Command, Stdio}, string::ToString, time::Duration, vec};

fn rng(seed: u64) -> Box<dyn FnMut(&mut [u8])> { let mut n = seed | 1; Box::new(move |b: &mut [u8]| for x in b { n ^= n << 13; n ^= n >> 7; n ^= n << 17; *x = n as u8; }) }
fn user_key() -> Ed25519 { Ed25519::from_seed([0x51; 32]) }
fn config(classic: bool) -> Config {
    let line = format!("caps=\"cap://sexfiles/zima/backups?ops=rw\" {} test", user_key().authorized_line());
    let (authorized, errors) = authorized::parse(&line);
    assert!(errors.is_empty());
    Config { host_key: Ed25519::from_seed([0x42; 32]), authorized, allow_classic_kex: classic, banner: None }
}

/// What a test server does with a session: `echo` answers exec with the command,
/// `cat` returns stdin until EOF.
fn serve_events(s: &mut Server, seen: &mut Vec<ServerEvent>) {
    while let Some(e) = s.event() {
        match &e {
            ServerEvent::Exec { channel, command } if command == b"cat" => { let _ = channel; }
            ServerEvent::Exec { channel, command } => { let msg = format!("sexgate ran: {}\n", String::from_utf8_lossy(command)); s.send(*channel, msg.as_bytes()); s.exit(*channel, 0); }
            ServerEvent::Shell { channel } => s.send(*channel, b"welcome to Qlue\r\n"),
            ServerEvent::Data { channel, bytes } => { let b = bytes.clone(); s.send(*channel, &b); }
            ServerEvent::Eof { channel } => { s.exit(*channel, 0); }
            _ => {}
        }
        seen.push(e);
    }
}

/// Runs a client and a server against each other in memory.
fn pump(c: &mut Client, s: &mut Server, input: &[u8]) -> (Vec<u8>, Option<u32>, Vec<ServerEvent>, Result<(), Error>) {
    let (mut out, mut status, mut seen) = (Vec::new(), None, Vec::new());
    let mut sent = false;
    for _ in 0..10_000 {
        let to_s = c.output();
        if !to_s.is_empty() { if let Err(e) = s.receive(&to_s) { return (out, status, seen, Err(e)); } }
        serve_events(s, &mut seen);
        // `exit` waits for held output: retry until it goes.
        for ch in 0..4 { if s.pending(ch) > 0 { s.send(ch, b""); } }
        let to_c = s.output();
        if !to_c.is_empty() { if let Err(e) = c.receive(&to_c) { return (out, status, seen, Err(e)); } }
        while let Some(e) = c.event() {
            match e {
                Event::HostKey { .. } => c.accept_host_key().unwrap(),
                Event::SessionOpen if !input.is_empty() && !sent => { sent = true; c.send(input); c.eof(); }
                Event::Data { bytes, .. } => out.extend(bytes),
                Event::ExitStatus(x) => status = Some(x),
                _ => {}
            }
        }
        if c.closed() || (to_s.is_empty() && to_c.is_empty() && c.output().is_empty()) && sent == !input.is_empty() && status.is_some() { break; }
    }
    (out, status, seen, Ok(()))
}

#[test]
fn our_client_logs_in_with_post_quantum_kex_and_runs_a_command() {
    let mut s = Server::new(config(false), rng(1));
    let mut c = Client::new("andreas", vec![Auth::Ed25519(user_key())], Some(Run::Exec("uptime".into())), rng(2));
    let (out, status, seen, r) = pump(&mut c, &mut s, b"");
    r.unwrap();
    assert_eq!(out, b"sexgate ran: uptime\n");
    assert_eq!(status, Some(0));
    assert!(seen.contains(&ServerEvent::Authenticated { user: "andreas".into(), key: 0 }));
    assert_eq!(s.authorized_key().unwrap().caps, ["cap://sexfiles/zima/backups?ops=rw"]);
    assert_eq!(s.client_version(), crate::VERSION);
}

#[test]
fn large_input_flows_through_both_windows() {
    let mut s = Server::new(config(false), rng(3));
    let mut c = Client::new("a", vec![Auth::Ed25519(user_key())], Some(Run::Exec("cat".into())), rng(4));
    let input: Vec<u8> = (0..5u32 << 20).map(|i| (i * 7 + i / 251) as u8).collect();
    let (out, status, _, r) = pump(&mut c, &mut s, &input);
    r.unwrap();
    assert_eq!(out.len(), input.len());
    assert!(out == input);
    assert_eq!(status, Some(0));
}

#[test]
fn unknown_keys_are_refused() {
    let mut s = Server::new(config(false), rng(5));
    let stranger = Ed25519::from_seed([9; 32]);
    let mut c = Client::new("a", vec![Auth::Ed25519(stranger), Auth::Password("hunter2".into())], Some(Run::Exec("id".into())), rng(6));
    let (_, _, seen, r) = pump(&mut c, &mut s, b"");
    assert_eq!(r, Err(Error::AuthFailed));
    assert!(!seen.iter().any(|e| matches!(e, ServerEvent::Authenticated { .. })));
}

/// A client offering only classic curve25519 gets a clear goodbye unless the
/// server allows it.
#[test]
fn classic_only_clients_need_the_opt_in() {
    let kexinit = |kex: &str| {
        let mut w = Writer::new();
        w.byte(20).raw(&[0; 16]).string(kex.as_bytes()).string(b"ssh-ed25519").string(b"aes256-gcm@openssh.com").string(b"aes256-gcm@openssh.com")
            .string(b"hmac-sha2-256").string(b"hmac-sha2-256").string(b"none").string(b"none").string(b"").string(b"").byte(0).u32(0);
        let p = w.finish();
        let mut pad = 8 - (5 + p.len()) % 8;
        if pad < 4 { pad += 8; }
        let mut pkt = ((1 + p.len() + pad) as u32).to_be_bytes().to_vec();
        pkt.push(pad as u8);
        pkt.extend_from_slice(&p);
        pkt.extend(vec![0u8; pad]);
        pkt
    };
    for (classic, ok) in [(false, false), (true, true)] {
        let mut s = Server::new(config(classic), rng(7));
        let mut bytes = b"SSH-2.0-OldClient\r\n".to_vec();
        bytes.extend(kexinit("curve25519-sha256,kex-strict-c-v00@openssh.com"));
        assert_eq!(s.receive(&bytes).is_ok(), ok);
        assert_eq!(s.closed(), !ok);
    }
}

#[test]
fn garbage_is_refused_without_panicking() {
    for junk in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0xffu8; 400][..], b"SSH-2.0-x\r\n\x00\x00\x00\x00", b"SSH-2.0-x\r\n\xff\xff\xff\xff\x00"] {
        let mut s = Server::new(config(false), rng(8));
        let _ = s.receive(junk);
    }
    let mut r = rng(9);
    for round in 0..200 {
        let mut s = Server::new(config(true), rng(round));
        let mut b = vec![0u8; 64 + round as usize * 7];
        r(&mut b);
        let mut bytes = b"SSH-2.0-fuzz\r\n".to_vec();
        bytes.extend(b);
        let _ = s.receive(&bytes);
    }
}

// ---- Real OpenSSH client (skipped when `ssh` is not installed) ----

fn openssh_kex() -> Option<&'static str> {
    let out = Command::new("ssh").args(["-Q", "kex"]).output().ok()?;
    let list = String::from_utf8_lossy(&out.stdout);
    Some(if list.lines().any(|l| l == "mlkem768x25519-sha256") { "mlkem768x25519-sha256" } else { "curve25519-sha256" })
}

/// Serves one TCP connection with the test behaviour above.
fn serve_tcp(listener: TcpListener, classic: bool) -> std::thread::JoinHandle<Vec<ServerEvent>> {
    std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut s = Server::new(config(classic), rng(11));
        let mut seen = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            let o = s.output();
            if !o.is_empty() && sock.write_all(&o).is_err() { break; }
            if s.closed() { break; }
            let n = match sock.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => n };
            if s.receive(&buf[..n]).is_err() { let o = s.output(); let _ = sock.write_all(&o); break; }
            serve_events(&mut s, &mut seen);
        }
        seen
    })
}

fn ssh_cmd(dir: &std::path::Path, port: u16, kex: &str) -> Command {
    let host = Ed25519::from_seed([0x42; 32]);
    std::fs::write(dir.join("known_hosts"), format!("[127.0.0.1]:{port} {}\n", host.authorized_line())).unwrap();
    let key = dir.join("id_ed25519");
    std::fs::write(&key, user_key().to_openssh(0x1234_5678)).unwrap();
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap(); }
    let mut c = Command::new("ssh");
    c.args(["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes", "-o", "ConnectTimeout=10"])
        .arg("-o").arg(format!("UserKnownHostsFile={}", dir.join("known_hosts").display()))
        .arg("-o").arg(format!("KexAlgorithms={kex}"))
        .arg("-i").arg(&key).arg("-p").arg(port.to_string()).arg("andreas@127.0.0.1");
    c
}

#[test]
fn openssh_client_runs_a_command_and_streams_stdin() {
    let Some(kex) = openssh_kex() else { std::eprintln!("ssh not installed: skipped"); return };
    let classic = kex != "mlkem768x25519-sha256";
    let dir = std::env::temp_dir().join(format!("sexgate-ssh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let server = serve_tcp(l, classic);
    let out = ssh_cmd(&dir, port, kex).arg("echo hello").stderr(Stdio::piped()).output().unwrap();
    let seen = server.join().unwrap();
    assert!(out.status.success(), "ssh failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "sexgate ran: echo hello\n");
    assert!(seen.contains(&ServerEvent::Authenticated { user: "andreas".into(), key: 0 }));

    // stdin to `cat` and back, with agent forwarding asked for (and refused).
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let server = serve_tcp(l, classic);
    let mut child = ssh_cmd(&dir, port, kex).arg("-A").arg("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let data: Vec<u8> = (0..300_000u32).map(|i| b'a' + (i % 26) as u8).collect();
    let mut stdin = child.stdin.take().unwrap();
    let d2 = data.clone();
    let writer = std::thread::spawn(move || { stdin.write_all(&d2).unwrap(); });
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    server.join().unwrap();
    assert!(out.status.success(), "ssh cat failed: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout == data, "cat returned {} of {} bytes", out.stdout.len(), data.len());
    let _ = std::fs::remove_dir_all(&dir);
}
