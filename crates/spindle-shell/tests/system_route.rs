// SPDX-License-Identifier: GPL-3.0-only
use spindle_shell::system::{route, Route};

const WHORL: &[&[u8]] = &[b"tether", b"wifi", b"ls", b"power", b"update"];

fn go(line: &str, qlue_has: bool) -> Route<'_> {
    let words: Vec<&[u8]> = line.as_bytes().split(|b| *b == b' ').filter(|w| !w.is_empty()).collect();
    route(words[0], &words[1..], line.as_bytes(), qlue_has, WHORL)
}

#[test]
fn tether_is_always_whorls_script_never_the_app() {
    // Even if Qlue, a program or an empty Whorl table claimed the word.
    for qlue_has in [false, true] {
        assert_eq!(go("tether 192.168.1.177", qlue_has), Route::Whorl(b"tether 192.168.1.177"));
        assert_eq!(go("tether", qlue_has), Route::Whorl(b"tether"));
        assert_eq!(route(b"tether", &[], b"tether", qlue_has, &[]), Route::Whorl(b"tether"));
    }
    // The Tether app has its own name.
    assert_eq!(go("tether-gui", false), Route::Program(b"tether"));
    assert_eq!(go("tether-gui --scan", true), Route::Program(b"tether"));
}

#[test]
fn system_words_go_to_whorl_and_qlue_keeps_its_own() {
    assert_eq!(go("wifi on", false), Route::Whorl(b"wifi on"));
    assert_eq!(go("update", true), Route::Whorl(b"update"), "update first on the line is the system update");
    assert_eq!(go("ls", true), Route::Qlue, "Qlue's own ls");
    assert_eq!(go("frobnicate", false), Route::Qlue);
    assert_eq!(go("whorl  ls -a", true), Route::Whorl(b"ls -a"));
    assert_eq!(go("whorl", true), Route::Qlue);
    assert_eq!(go("fetch", true), Route::Qlue);
    assert_eq!(go("fetch https://example.org/a", true), Route::Whorl(b"fetch https://example.org/a"));
}
