// SPDX-License-Identifier: GPL-3.0-only
//! Files' handle table (`servers/sexfiles/src/handle_table.rs`), built on its own.
extern crate alloc;
#[path = "../../../servers/sexfiles/src/handle_table.rs"]
mod handle_table;
use handle_table::{Table, MAX};

#[test]
fn a_closed_number_names_nothing_even_when_its_slot_is_reused() {
    let mut t = Table::new(0);
    let a = t.insert("a").unwrap();
    let b = t.insert("b").unwrap();
    assert!(a != 0 && b != 0 && a != b && a >> 24 == 0);
    assert_eq!(t.get(a), Some(&"a"));
    assert_eq!(t.remove(a), Some("a"));
    assert_eq!(t.get(a), None);
    assert_eq!(t.remove(a), None);
    let c = t.insert("c").unwrap();
    // Same slot, another number.
    assert_eq!(c & MAX as u32, a & MAX as u32);
    assert_ne!(c, a);
    assert_eq!((t.get(a), t.get(c), t.get(b)), (None, Some(&"c"), Some(&"b")));
    assert_eq!(t.open(), 2);
    for bad in [0, 1 << 24 | c, MAX as u32, c + 1, u32::MAX] { assert_eq!(t.get(bad), None, "{bad:#x}"); }
}

#[test]
fn a_run_holds_at_most_max_and_a_later_table_starts_elsewhere() {
    let mut t = Table::new(5);
    let all: Vec<u32> = (0..MAX).map(|i| t.insert(i).unwrap()).collect();
    assert_eq!(t.insert(0), None);
    assert_eq!(t.remove(all[7]), Some(7));
    assert!(t.insert(9999).is_some());
    assert_eq!(t.insert(0), None);
    // Files restarted: the new table gives the old numbers to nothing.
    let mut later = Table::new(900);
    let n = later.insert(1usize).unwrap();
    assert!(!all.contains(&n));
    assert_eq!(later.get(all[0]), None);
}

#[test]
fn revoking_closes_what_is_named_and_keeps_the_rest() {
    let mut t = Table::new(0);
    let usb = t.insert("/media/USB/a").unwrap();
    let own = t.insert("/data/x").unwrap();
    assert_eq!(t.revoke(|p| p.starts_with("/media/USB")), 1);
    assert_eq!((t.get(usb), t.get(own), t.open()), (None, Some(&"/data/x"), 1));
    let again = t.insert("/media/USB/a").unwrap();
    assert_ne!(again, usb);
    assert_eq!(t.clear(), 2);
    assert_eq!((t.get(own), t.get(again), t.open()), (None, None, 0));
}
