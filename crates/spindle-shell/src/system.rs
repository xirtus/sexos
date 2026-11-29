// SPDX-License-Identifier: GPL-3.0-only
//! Where a typed line goes when its first word is a system command: Whorl (the recovery
//! console, which runs it with its rights), a program of its own under another name, or
//! Qlue itself. Pure, so the guarantee is tested on the host: `tether` is always Whorl's
//! text tether, never the Tether app (that one is `tether-gui`).

/// Lines whose first word is one of these always go to Whorl, even where Qlue or a
/// program has the same word (Qlue's `update` only ever sets a column inside a pipeline,
/// and `/bin/tether` is the Tether app, started as `tether-gui`).
pub const WHORL_FIRST: &[&[u8]] = &[b"tether", b"update", b"install", b"pkg", b"graft"];

/// Programs started under a name of their own because their file's name is a Whorl
/// command: (typed name, program in /bin).
pub const APP_NAMES: &[(&[u8], &[u8])] = &[(b"tether-gui", b"tether")];

#[derive(Debug, PartialEq, Eq)]
pub enum Route<'a> {
    /// Hand this line to Whorl.
    Whorl(&'a [u8]),
    /// Start this program (`/bin/NAME`) with the typed arguments.
    Program(&'static [u8]),
    /// Qlue runs it.
    Qlue,
}

/// Where the line `line` (first word `cmd`, then `args`) goes. `qlue_has`: Qlue or the
/// terminal has a word `cmd`; `whorl_commands`: Whorl's command table.
pub fn route<'a>(cmd: &[u8], args: &[&[u8]], line: &'a [u8], qlue_has: bool, whorl_commands: &[&[u8]]) -> Route<'a> {
    if let Some((_, program)) = APP_NAMES.iter().find(|(name, _)| *name == cmd) { return Route::Program(program); }
    if cmd == b"whorl" {
        if args.is_empty() { return Route::Qlue; }
        let rest = &line[line.len().min(cmd.len())..];
        let at = rest.iter().position(|b| *b != b' ').unwrap_or(rest.len());
        return Route::Whorl(&rest[at..]);
    }
    // Bare `fetch` is Qlue's greeting; `fetch URL` is Whorl's download.
    if cmd == b"fetch" { return if args.is_empty() { Route::Qlue } else { Route::Whorl(line) }; }
    if WHORL_FIRST.contains(&cmd) { return Route::Whorl(line); }
    if !qlue_has && whorl_commands.contains(&cmd) { return Route::Whorl(line); }
    Route::Qlue
}
