// SPDX-License-Identifier: GPL-3.0-only

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    DefaultNative,
    Native,
    Bridge,
}

pub fn parse(args: &str) -> (Backend, &str) {
    let args = args.trim();
    match args.split_once(' ') {
        Some(("--native", tail)) => (Backend::Native, tail.trim()),
        Some(("--bridge", tail)) => (Backend::Bridge, tail.trim()),
        _ if args == "--native" => (Backend::Native, ""),
        _ if args == "--bridge" => (Backend::Bridge, ""),
        _ => (Backend::DefaultNative, args),
    }
}
