// SPDX-License-Identifier: GPL-3.0-only
//! The xsh server against the xsh client core from xirtus/x9, in one process.
use crate::files::StdFiles;
use crate::xshd::{parse_authorized, XshConnection};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use sxp_wire::payload::{CreateReq, DirEntry, StageOpenReq, StageOpenResp};
use sxp_wire::{FrameView, FrameWriter, Opcode, Status};
use xsh::{ClientHandshake, Frame, Identity, Kind, Session};

fn rng(seed: u64) -> impl FnMut(&mut [u8]) { let mut n = seed | 1; move |b: &mut [u8]| for x in b { n ^= n << 13; n ^= n >> 7; n ^= n << 17; *x = n as u8; } }
fn identity(n: u8) -> Identity { Identity::from_seed(&[n; 64]) }
fn text(n: u8) -> String { identity(n).public().fingerprint_text() }

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sexgate-xsh-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("zima/backups")).unwrap();
    std::fs::create_dir_all(d.join("secret")).unwrap();
    std::fs::write(d.join("zima/backups/old.txt"), b"old").unwrap();
    std::fs::write(d.join("secret/diary"), b"private").unwrap();
    d
}

/// Key 1 has files and a shell, key 2 reads files, key 3 reads files and has a shell, key 4 is listed with nothing.
fn keys() -> String {
    format!(
        "# who may come in\n{} cap://sexfiles/zima/backups?ops=rwcd cap://sexshell the admin\n{} cap://sexfiles/zima/backups?ops=r a reader\n{} cap://sexfiles/zima/backups?ops=r cap://sexshell a reader with a shell\n{} nothing\nnot a key\n",
        text(1), text(2), text(3), text(4)
    )
}

struct Client { conn: XshConnection, session: Session, frames: Vec<Frame>, seq: u64 }

fn framed(m: &[u8]) -> Vec<u8> { let mut v = (m.len() as u32).to_be_bytes().to_vec(); v.extend_from_slice(m); v }
fn messages(mut bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while bytes.len() >= 4 {
        let n = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        out.push(bytes[4..4 + n].to_vec());
        bytes = &bytes[4 + n..];
    }
    out
}

/// The whole handshake as key `n`. `Err` holds the server's log when it said no.
fn connect(root: &Path, n: u8) -> Result<Client, Vec<String>> {
    let (keys, errors) = parse_authorized(&keys());
    assert_eq!((keys.len(), errors.len()), (4, 1), "{errors:?}");
    let files: Box<dyn crate::files::Files> = Box::new(StdFiles::new(root).unwrap());
    let mut conn = XshConnection::new(Arc::new(identity(9)), Arc::new(keys), Rc::new(RefCell::new(files)), Box::new(rng(5)), Rc::new(|| 1_000));
    let mut r = rng(77 + n as u64);
    let (mut hs, m1) = ClientHandshake::start(&mut r);
    conn.receive(&framed(&m1)).unwrap();
    let m2 = messages(&conn.output()).remove(0);
    let (m3, server) = hs.hello(&m2, &identity(n), Some(&identity(9).public().fingerprint()), &mut r).unwrap();
    assert_eq!(server.fingerprint_text(), text(9));
    let _ = conn.receive(&framed(&m3));
    let m4 = messages(&conn.output()).remove(0);
    match hs.finish(&m4) {
        Ok(session) => Ok(Client { conn, session, frames: Vec::new(), seq: 0 }),
        Err(_) => Err(conn.take_log()),
    }
}

impl Client {
    fn send(&mut self, frames: &[Frame]) {
        let record = self.session.seal(&Frame::encode_all(frames));
        let _ = self.conn.receive(&framed(&record));
        for m in messages(&self.conn.output()) {
            self.frames.extend(Frame::decode_all(&self.session.open(&m).unwrap().payload).unwrap());
        }
    }
    fn take(&mut self) -> Vec<Frame> { std::mem::take(&mut self.frames) }
    /// Everything shown on a stream so far (both lanes), and its exit status if it ended.
    fn shown(&mut self) -> (String, Option<i32>) {
        let (mut text, mut status) = (Vec::new(), None);
        for f in self.take() {
            match f { Frame::Data { bytes, .. } => text.extend(bytes), Frame::Exit { status: s, .. } => status = Some(s), _ => {} }
        }
        (String::from_utf8_lossy(&text).into_owned(), status)
    }
    fn open(&mut self, stream: u32, kind: Kind, arg: &str) -> Result<(), String> {
        self.send(&[Frame::Open { stream, kind, arg: arg.to_string(), cols: 100, rows: 30 }]);
        match self.frames.remove(0) { Frame::Accept { .. } => Ok(()), Frame::Refuse { reason, .. } => Err(reason), other => panic!("{other:?}") }
    }
    /// One X9 operation on stream 1.
    fn x9(&mut self, op: Opcode, fid: u32, body: &[u8]) -> (Status, Vec<u8>) {
        let mut buf = vec![0u8; body.len() + 128];
        self.seq += 1;
        let mut w = FrameWriter::new(&mut buf, 1, self.seq, 0, 0).unwrap();
        w.push_op(op, fid, Status::Ok, body).unwrap();
        let n = w.finish().unwrap();
        // In two pieces, as a network would deliver it.
        let whole = framed(&buf[..n]);
        let (a, b) = whole.split_at(whole.len() / 2);
        self.send(&[Frame::Data { stream: 1, lane: 0, bytes: a.to_vec() }]);
        self.send(&[Frame::Data { stream: 1, lane: 0, bytes: b.to_vec() }]);
        let mut bytes = Vec::new();
        for f in self.take() {
            match f { Frame::Data { lane: 0, bytes: b, .. } => bytes.extend(b), other => panic!("{other:?}") }
        }
        let response = messages(&bytes).remove(0);
        let view = FrameView::parse_and_validate(&response).unwrap();
        let o = view.ops().next().unwrap();
        (Status::from_u16(o.header.status), o.body[..o.header.body_len as usize].to_vec())
    }
    fn walk(&mut self, fid: u32, path: &str) -> Status {
        let mut body = fid.to_le_bytes().to_vec();
        body.extend_from_slice(path.as_bytes());
        self.x9(Opcode::Walk, 0, &body).0
    }
    fn names(&mut self, fid: u32) -> Vec<String> {
        let (status, body) = self.x9(Opcode::List, fid, &[]);
        assert_eq!(status, Status::Ok);
        let (mut names, mut at) = (Vec::new(), 4);
        while at < body.len() {
            let (e, n) = DirEntry::decode(&body[at..]).unwrap();
            names.push(e.name.to_string());
            at += n;
        }
        names
    }
    fn stage_open(&mut self, dir: u32, name: &str, data: &[u8]) -> (Status, u32) {
        let open = StageOpenReq { digest: *blake3::hash(data).as_bytes(), size: data.len() as u64, flags: 0, name };
        let mut body = vec![0u8; open.encoded_len()];
        open.encode(&mut body).unwrap();
        let (status, body) = self.x9(Opcode::StageOpen, dir, &body);
        (status, StageOpenResp::decode(&body).map_or(0, |r| r.stage_id))
    }
}

#[test]
fn only_listed_keys_get_in() {
    let root = tmp("keys");
    assert!(connect(&root, 1).is_ok());
    let log = connect(&root, 8).err().expect("a stranger is refused");
    assert!(log.iter().any(|l| l.contains("refused") && l.contains(&text(8))), "{log:?}");
    // Listed with no caps: a session, and nothing in it.
    let mut c = connect(&root, 4).unwrap();
    assert!(c.open(1, Kind::X9, "").unwrap_err().contains("no file caps"));
    assert!(c.open(3, Kind::Command, "ls").unwrap_err().contains("no shell cap"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn files_over_x9_streams_are_held_to_the_keys_caps() {
    let root = tmp("files");
    let mut c = connect(&root, 1).unwrap();
    c.open(1, Kind::X9, "").unwrap();
    assert_eq!(c.walk(1, "share/zima/backups"), Status::Ok);
    let data: Vec<u8> = (0..200_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 9) as u8).collect();
    let (status, stage) = c.stage_open(1, "up.bin", &data);
    assert_eq!(status, Status::Ok);
    for (i, part) in data.chunks(64 << 10).enumerate() {
        let mut body = ((i * (64 << 10)) as u64).to_le_bytes().to_vec();
        body.extend_from_slice(part);
        assert_eq!(c.x9(Opcode::StageChunk, stage, &body).0, Status::Ok);
    }
    assert!(!root.join("zima/backups/up.bin").exists(), "nothing shows before the commit");
    assert_eq!(c.x9(Opcode::CommitPath, stage, &[]).0, Status::Ok);
    assert!(std::fs::read(root.join("zima/backups/up.bin")).unwrap() == data);
    assert_eq!(std::fs::read_dir(root.join(".x9-stage")).unwrap().count(), 0, "nothing is left staged");
    assert_eq!(c.names(1), ["old.txt", "up.bin"]);
    assert_eq!(c.walk(2, "share/zima/backups/up.bin"), Status::Ok);
    let (status, bytes) = c.x9(Opcode::Read, 2, &[100, 0, 0, 0, 50, 0, 0, 0]);
    assert!(status == Status::Ok && bytes == data[100..150]);

    // Above the granted folder only the way down shows; beside it nothing does.
    assert_eq!(c.walk(3, "share"), Status::Ok);
    assert_eq!(c.names(3), ["zima"]);
    assert_eq!(c.walk(4, "share/secret"), Status::NotFound);
    assert_eq!(c.walk(4, "share/secret/diary"), Status::NotFound);
    assert_eq!(c.walk(4, "share/.x9-stage"), Status::NotFound);

    // The stream's rights cannot be swapped for a token the client made itself.
    let own = sxp_cap::CapToken::mint(sxp_cap::NodeId([7; 32]), sxp_cap::NodeId::ANY, sxp_cap::Rights::ALL, 0, 0, "/").unwrap().to_bytes();
    let mut buf = vec![0u8; 512];
    let mut w = FrameWriter::new(&mut buf, 1, 99, 0, 0).unwrap();
    w.push_op(Opcode::Attach, 0, Status::Ok, &own).unwrap();
    let n = w.finish().unwrap();
    c.send(&[Frame::Data { stream: 1, lane: 0, bytes: framed(&buf[..n]) }]);
    let (said, status) = c.shown();
    assert!(said.contains("file operations only") && status == Some(1), "{said}");

    // A key that may only read changes nothing.
    let mut r = connect(&root, 2).unwrap();
    r.open(1, Kind::X9, "").unwrap();
    assert_eq!(r.walk(1, "share/zima/backups"), Status::Ok);
    assert_eq!(r.names(1), ["old.txt", "up.bin"]);
    let make = CreateReq { kind: 1, name: "new" };
    let mut body = vec![0u8; make.encoded_len()];
    make.encode(&mut body).unwrap();
    assert_eq!(r.x9(Opcode::Create, 1, &body).0, Status::PermissionDenied);
    let gone = sxp_wire::payload::UnlinkReq { name: "old.txt" };
    let mut body = vec![0u8; gone.encoded_len()];
    gone.encode(&mut body).unwrap();
    assert_eq!(r.x9(Opcode::Unlink, 1, &body).0, Status::PermissionDenied);
    let (status, stage) = r.stage_open(1, "sneak.bin", b"sneak");
    if status == Status::Ok {
        let mut body = 0u64.to_le_bytes().to_vec();
        body.extend_from_slice(b"sneak");
        assert_eq!(r.x9(Opcode::StageChunk, stage, &body).0, Status::PermissionDenied);
    } else {
        assert_eq!(status, Status::PermissionDenied);
    }
    assert!(root.join("zima/backups/old.txt").exists() && !root.join("zima/backups/new").exists() && !root.join("zima/backups/sneak.bin").exists());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_shell_reaches_the_keys_folders_and_no_further() {
    let root = tmp("shell");
    let mut c = connect(&root, 1).unwrap();
    c.open(1, Kind::Command, "ls | get name").unwrap();
    let (said, status) = c.shown();
    assert!(said.contains("old.txt") && status == Some(0), "{said}");
    c.open(3, Kind::Command, "\"kept\" | save note.txt; open note.txt").unwrap();
    let (said, status) = c.shown();
    assert_eq!(status, Some(0), "{said}");
    assert_eq!(std::fs::read(root.join("zima/backups/note.txt")).unwrap(), b"kept");
    // Outside the key's folder: nothing to read, nothing to list, and no programs.
    for line in ["open /secret/diary", "ls /secret", "cd /secret", "\"x\" | save /secret/new", "rm /secret/diary", "^uname"] {
        c.open(5, Kind::Command, line).unwrap();
        let (said, status) = c.shown();
        assert!(status.is_some_and(|s| s != 0), "{line}: {said}");
        assert!(!said.contains("private"), "{line}: {said}");
    }
    assert_eq!(std::fs::read(root.join("secret/diary")).unwrap(), b"private");
    assert!(!root.join("secret/new").exists());

    // A reader's shell changes nothing.
    let mut r = connect(&root, 3).unwrap();
    for line in ["rm old.txt", "\"x\" | save old.txt -f", "mkdir sub", "mv old.txt new.txt"] {
        r.open(1, Kind::Command, line).unwrap();
        let (said, status) = r.shown();
        assert!(status.is_some_and(|s| s != 0) && said.contains("not allowed"), "{line}: {said}");
    }
    assert_eq!(std::fs::read(root.join("zima/backups/old.txt")).unwrap(), b"old");
    assert!(!root.join("zima/backups/sub").exists());

    // A terminal: a greeting, a prompt, echo, a line run on Enter, and out on `exit`.
    c.open(7, Kind::Terminal, "xterm").unwrap();
    let (said, _) = c.shown();
    assert!(said.contains("/zima/backups > "), "{said}");
    c.send(&[Frame::Data { stream: 7, lane: 0, bytes: b"ls | lengthX\x7f\r".to_vec() }]);
    let (said, status) = c.shown();
    assert!(said.starts_with("ls | lengthX\x08 \x08\r\n") && said.contains('2') && said.ends_with("/zima/backups > ") && status.is_none(), "{said:?}");
    c.send(&[Frame::Data { stream: 7, lane: 0, bytes: b"exit\r".to_vec() }]);
    assert_eq!(c.shown().1, Some(0));
    std::fs::remove_dir_all(&root).unwrap();
}

/// The real `xsh` client (from xirtus/x9) against this server over TCP. Runs when
/// `XSH_BIN` names the client; the QEMU gate does the same against a booted guest.
#[test]
fn the_real_xsh_client_round_trips_files_and_runs_the_shell() {
    use std::io::{Read, Write};
    let Some(bin) = std::env::var_os("XSH_BIN") else { return };
    let root = tmp("real");
    let home = root.join("home");
    let run = |args: &[&str]| std::process::Command::new(&bin).env("XSH_HOME", &home).args(args).current_dir(&root).stdin(std::process::Stdio::null()).output().unwrap();
    let key = String::from_utf8(run(&["keygen"]).stdout).unwrap().trim().to_string();
    let (keys, _) = parse_authorized(&format!("{key} cap://sexfiles/zima/backups?ops=rwcd cap://sexshell me\n"));
    let keys = Arc::new(keys);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let share = root.clone();
    std::thread::spawn(move || for sock in listener.incoming() {
        let mut sock = sock.unwrap();
        let files: Box<dyn crate::files::Files> = Box::new(StdFiles::new(&share).unwrap());
        let mut c = XshConnection::new(Arc::new(identity(9)), keys.clone(), Rc::new(RefCell::new(files)), Box::new(rng(5)), Rc::new(|| 1_000));
        let mut buf = vec![0u8; 65536];
        loop {
            let n = match sock.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => n };
            let over = c.receive(&buf[..n]).is_err();
            if sock.write_all(&c.output()).is_err() || over || c.closed() { break; }
        }
    });
    let data: Vec<u8> = (0..700_000u32).map(|i| (i.wrapping_mul(40_503) >> 7) as u8).collect();
    std::fs::write(root.join("film.bin"), &data).unwrap();
    let fp = text(9);
    let xsh = |args: &[&str]| {
        let out = run(&[&["-p", &port, "-k", &fp], args].concat());
        (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let (code, _, err) = xsh(&["put", "film.bin", "127.0.0.1:zima/backups/"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(std::fs::read(root.join("zima/backups/film.bin")).unwrap() == data);
    let (code, out, err) = xsh(&["ls", "127.0.0.1:zima/backups"]);
    assert!(code == Some(0) && out.contains("700000  film.bin") && out.contains("old.txt"), "{out}{err}");
    let (code, _, err) = xsh(&["get", "127.0.0.1:zima/backups/film.bin", "back.bin"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(std::fs::read(root.join("back.bin")).unwrap() == data);
    let (code, _, err) = xsh(&["mv", "127.0.0.1:zima/backups/film.bin", "zima/backups/moved.bin"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, _, err) = xsh(&["mkdir", "127.0.0.1:zima/backups/sub"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, _, err) = xsh(&["rm", "127.0.0.1:zima/backups/sub"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, out, err) = xsh(&["127.0.0.1", "ls | get name"]);
    assert!(code == Some(0) && out.contains("moved.bin") && !out.contains("sub"), "{out}{err}");
    let (code, _, err) = xsh(&["put", "film.bin", "127.0.0.1:secret/film.bin"]);
    assert!(code == Some(255) && (err.contains("not allowed") || err.contains("no such")), "{err}");
    assert!(!root.join("secret/film.bin").exists());
    let (code, out, err) = xsh(&["127.0.0.1", "open /secret/diary"]);
    assert!(code != Some(0) && !out.contains("private") && !err.contains("private"), "{out}{err}");
    std::fs::remove_dir_all(&root).unwrap();
}
