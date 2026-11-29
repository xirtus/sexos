// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_pdx::screen_state::{name, name_messages, set_name, NAME_MAX};

#[test]
fn a_name_travels_in_two_messages() {
    let text = "Andreas Xirtus, Keyholder ✓".as_bytes();
    assert_eq!(name_messages(text).count(), 2);
    for (a, b, c) in name_messages(text) { set_name(a, b, c).unwrap(); }
    let mut out = [0u8; NAME_MAX];
    let n = name(&mut out);
    assert_eq!(&out[..n], text);
    assert_eq!(name_messages(b"Bo").count(), 1);
    assert_eq!(set_name(2, 0, 0), None);
    assert_eq!(set_name(33 << 8, 0, 0), None);
}
