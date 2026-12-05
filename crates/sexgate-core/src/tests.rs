use super::*;
use crate::files::StdFiles;
use sex_ssh::keys::Ed25519;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn rng(seed: u64) -> Box<dyn FnMut(&mut [u8])> { let mut n = seed | 1; Box::new(move |b: &mut [u8]| for x in b { n ^= n << 13; n ^= n >> 7; n ^= n << 17; *x = n as u8; }) }
fn host_key() -> Ed25519 { Ed25519::from_seed([0x42; 32]) }
fn rw_key() -> Ed25519 { Ed25519::from_seed([1; 32]) }
fn ro_key() -> Ed25519 { Ed25519::from_seed([2; 32]) }
fn none_key() -> Ed25519 { Ed25519::from_seed([3; 32]) }

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sexgate-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn config(classic: bool) -> Config {
    let text = format!(
        "caps=\"cap://sexfiles/zima/backups?ops=rwcd\" {} rw\ncaps=\"cap://sexfiles/zima/backups?ops=r\" {} ro\n{} nocaps\n",
        rw_key().authorized_line(), ro_key().authorized_line(), none_key().authorized_line()
    );
    let (authorized, errors) = authorized::parse(&text);
    assert!(errors.is_empty());
    Config { host_key: host_key(), authorized, allow_classic_kex: classic, banner: None }
}

fn openssh_kex() -> Option<&'static str> {
    let out = Command::new("ssh").args(["-Q", "kex"]).output().ok()?;
    Some(if String::from_utf8_lossy(&out.stdout).lines().any(|l| l == "mlkem768x25519-sha256") { "mlkem768x25519-sha256" } else { "curve25519-sha256" })
}

/// Serves one TCP connection with files under `root`.
fn serve(root: &Path, classic: bool) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let root = root.to_path_buf();
    let h = std::thread::spawn(move || {
        let (mut sock, _) = l.accept().unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut c = Connection::new(config(classic), Box::new(StdFiles::new(&root).unwrap()), rng(7), Box::new(|| 1_000));
        let mut buf = vec![0u8; 65536];
        loop {
            let o = c.output();
            if !o.is_empty() && sock.write_all(&o).is_err() { break; }
            if c.closed() { break; }
            let n = match sock.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => n };
            if c.receive(&buf[..n]).is_err() { let o = c.output(); let _ = sock.write_all(&o); break; }
        }
        c.take_log()
    });
    (port, h)
}

fn client_files(dir: &Path, port: u16, key: &Ed25519) -> (PathBuf, PathBuf) {
    std::fs::write(dir.join("known_hosts"), format!("[127.0.0.1]:{port} {}\n", host_key().authorized_line())).unwrap();
    let k = dir.join("id");
    std::fs::write(&k, key.to_openssh(7)).unwrap();
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o600)).unwrap(); }
    (dir.join("known_hosts"), k)
}

/// Runs `sftp -b` with `batch`; returns (success, stdout+stderr).
fn sftp(dir: &Path, port: u16, key: &Ed25519, kex: &str, batch: &str) -> (bool, String) {
    let (kh, k) = client_files(dir, port, key);
    std::fs::write(dir.join("batch"), batch).unwrap();
    let out = Command::new("sftp")
        .args(["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes"])
        .arg("-o").arg(format!("UserKnownHostsFile={}", kh.display()))
        .arg("-o").arg(format!("KexAlgorithms={kex}"))
        .arg("-i").arg(&k).arg("-P").arg(port.to_string()).arg("-b").arg(dir.join("batch"))
        .arg("andreas@127.0.0.1")
        .current_dir(dir).stdin(Stdio::null()).output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn openssh_sftp_uploads_downloads_and_is_held_to_caps() {
    let Some(kex) = openssh_kex() else { eprintln!("ssh not installed: skipped"); return };
    if Command::new("sftp").arg("-h").output().is_err() { eprintln!("sftp not installed: skipped"); return; }
    let classic = kex != "mlkem768x25519-sha256";
    let (root, client) = (tmp("root"), tmp("client"));
    std::fs::create_dir_all(root.join("zima/backups")).unwrap();
    std::fs::create_dir_all(root.join("etc")).unwrap();
    std::fs::write(root.join("etc/secret"), b"no").unwrap();
    std::fs::write(root.join("zima/backups/old.txt"), b"old contents\n").unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    std::fs::write(client.join("big.bin"), &big).unwrap();

    // Read-write key: the full round trip.
    let (port, server) = serve(&root, classic);
    let (ok, out) = sftp(&client, port, &rw_key(), kex, "pwd\nmkdir photos\nput big.bin photos/big.bin\nls -l photos\nrename old.txt new.txt\nget new.txt got.txt\nget photos/big.bin back.bin\nrm new.txt\n");
    let log = server.join().unwrap();
    assert!(ok, "sftp failed:\n{out}\nserver log: {log:?}");
    assert!(out.contains("/zima/backups"), "home is the granted folder:\n{out}");
    assert_eq!(std::fs::read(root.join("zima/backups/photos/big.bin")).unwrap(), big);
    assert_eq!(std::fs::read(client.join("back.bin")).unwrap(), big);
    assert_eq!(std::fs::read(client.join("got.txt")).unwrap(), b"old contents\n");
    assert!(!root.join("zima/backups/new.txt").exists());
    assert!(std::fs::read_dir(root.join("zima/backups/photos")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".sexgate-part")), "no part files left");

    // Outside the grant: nothing (sftp -b stops at the first failure).
    let (port, server) = serve(&root, classic);
    let (ok, out) = sftp(&client, port, &rw_key(), kex, "get /etc/secret s\n");
    server.join().unwrap();
    assert!(!ok && !client.join("s").exists(), "{out}");
    let (port, server) = serve(&root, classic);
    let (ok, out) = sftp(&client, port, &rw_key(), kex, "get ../../etc/secret s\n");
    server.join().unwrap();
    assert!(!ok && !client.join("s").exists(), "{out}");

    // Read-only key: can read, cannot write or delete.
    let (port, server) = serve(&root, classic);
    let (ok, out) = sftp(&client, port, &ro_key(), kex, "get photos/big.bin ro.bin\n");
    server.join().unwrap();
    assert!(ok, "{out}");
    let (port, server) = serve(&root, classic);
    let (ok, _) = sftp(&client, port, &ro_key(), kex, "put big.bin evil.bin\n");
    server.join().unwrap();
    assert!(!ok && !root.join("zima/backups/evil.bin").exists());
    let (port, server) = serve(&root, classic);
    let (ok, _) = sftp(&client, port, &ro_key(), kex, "rm photos/big.bin\n");
    server.join().unwrap();
    assert!(!ok && root.join("zima/backups/photos/big.bin").exists());

    // A key without caps logs in but gets no SFTP at all.
    let (port, server) = serve(&root, classic);
    let (ok, _) = sftp(&client, port, &none_key(), kex, "ls\n");
    server.join().unwrap();
    assert!(!ok);

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&client);
}

#[test]
fn ssh_commands_are_refused_politely() {
    let Some(kex) = openssh_kex() else { return };
    let (root, client) = (tmp("root2"), tmp("client2"));
    let (port, server) = serve(&root, kex != "mlkem768x25519-sha256");
    let (kh, k) = client_files(&client, port, &rw_key());
    let out = Command::new("ssh")
        .args(["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes"])
        .arg("-o").arg(format!("UserKnownHostsFile={}", kh.display()))
        .arg("-o").arg(format!("KexAlgorithms={kex}"))
        .arg("-i").arg(&k).arg("-p").arg(port.to_string()).arg("andreas@127.0.0.1").arg("cat /etc/passwd")
        .stdin(Stdio::null()).output().unwrap();
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("xsh"));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&client);
}
