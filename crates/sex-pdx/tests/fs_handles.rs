// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The handle form of file requests (`sex_pdx::fs::OPEN`, `AT`).
use sex_pdx::fs::*;

#[test]
fn relative_paths_are_plain_names_going_down() {
    let mut b = [0u8; 64];
    let mut clean = |p: &[u8]| relative(p, &mut b).map(|n| b[..n].to_vec());
    assert_eq!(clean(b""), Some(b"".to_vec()));
    assert_eq!(clean(b"."), Some(b"".to_vec()));
    assert_eq!(clean(b"/a//b/./c/"), Some(b"a/b/c".to_vec()));
    assert_eq!(clean(b"@/data/x"), Some(b"@/data/x".to_vec()));
    for refused in [&b".."[..], b"a/..", b"a/../b", b"../a", b"a\0b", b"/.."] { assert_eq!(clean(refused), None); }
    assert_eq!(clean(&[b'x'; 64]).map(|v| v.len()), Some(64));
    assert_eq!(clean(&[b'x'; 65]), None);
    assert_eq!(clean(b"..."), Some(b"...".to_vec()));
}

#[test]
fn handle_requests_do_not_collide_with_path_requests() {
    let kinds = [STAT, LIST, MKDIR, CREATE, REMOVE, RENAME, READ, WRITE, TRUNCATE, SYNC, STATFS, PREPARE, ARGS, INSTALL, MOUNT,
        UNMOUNT, PICK, PICKED, PICKS, ANSWER, PING, UPDATE, READ_IO_STATS, OFFER, RUNS, MOVE_IF_ID, ORGANIZE_STATE, ORGANIZE_LOG,
        sex_pdx::console_relay::KIND, sex_pdx::package::KIND, sex_pdx::facts::KIND, sex_pdx::home_lock::CHANGE];
    assert!(kinds.iter().all(|k| *k != OPEN && *k != CLOSE && k & AT == 0));
    assert!((sex_pdx::disks::DISKS..=sex_pdx::disks::DISK_ANSWER).all(|k| k != OPEN && k != CLOSE));
    // A handle fits a reply's value, and the request word still decodes with AT set.
    assert!(HANDLES_MAX < 1 << 10);
    let r = Request { seq: 7, kind: READ | AT, path_len: 4, offset: 9, length: 3 };
    let a = r.args();
    assert_eq!(Request::decode(a[0], a[1], a[2]), Some(r));
    assert_eq!(split_handle(&[1, 2, 0, 0, b'x']), Some((0x201, &b"x"[..])));
    assert_eq!(split_handle(&[1, 2, 0]), None);
    assert_eq!(open::RIGHTS & open::FLAGS, 0);
    assert!(![LOCKED_STATUS, STARTING, STALE, PENDING].contains(&BAD_HANDLE));
}
const LOCKED_STATUS: u8 = sex_pdx::home_lock::LOCKED;
