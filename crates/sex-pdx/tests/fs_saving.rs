// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Saving names for whole-file replace (`sex_pdx::fs::saving`).
use sex_pdx::fs::{saving::*, PATH_BYTES};

#[test]
fn saving_names() {
    let mut b = [0u8; PATH_BYTES];
    let n = name(b"@/home/a/notes.txt", &mut b).unwrap();
    assert_eq!(&b[..n], b"@/home/a/.notes.txt.saving");
    let n = name(b"doc", &mut b).unwrap();
    assert_eq!(&b[..n], b".doc.saving");
    assert!(name(b"dir/", &mut b).is_none());
    assert!(name(b"dir/..", &mut b).is_none());
    assert!(name(b"dir/.doc.saving", &mut b).is_none());
    // Too long a leaf, or too long for RENAME's two paths.
    assert!(name(&[b'x'; 250], &mut b).is_none());
    let mut long = vec![b'a'; 600];
    long[300] = b'/';
    assert!(name(&long, &mut b).is_none());
    assert!(is_saving_of(b"@/x/.f.saving", b"@/x/f"));
    assert!(!is_saving_of(b"@/x/.g.saving", b"@/x/f") && !is_saving_of(b"@/x/f", b"@/x/f"));
}
