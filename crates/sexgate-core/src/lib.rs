// SPDX-License-Identifier: GPL-3.0-only
//! sexgate: SexOS's remote access daemon, without I/O.
//!
//! One [`Connection`] per TCP client on port 22: the SSH server from `sex-ssh`
//! (post-quantum key exchange, ed25519 keys only) plus the session side. A key may do
//! exactly what the `cap://` tokens in its `authorized_keys` line say ([`caps`]): with
//! `cap://sexfiles/<folder>?ops=...` it gets SFTP to that folder ([`sftp`]); without
//! caps it gets nothing. There is no root, no user account to fall back on, no shell
//! that can reach the rest of the system.
//!
//! Shells and commands over SSH are refused: interactive work goes through xsh, X9's
//! CNSA 2.0 shell protocol, which sexgate serves on its own port ([`xshd`]): files as
//! X9 operations ([`x9files`]) and Spindle's shell ([`shell`]), under the same caps.
//! Outside clients use `sftp`, `scp` (OpenSSH 9+, which runs over SFTP) and SFTP GUI
//! clients.
pub mod caps;
pub mod files;
pub mod sftp;
pub mod shell;
pub mod x9files;
pub mod xshd;

use caps::CapSet;
use files::Files;
use sex_ssh::server::{Config, Server, ServerEvent};
use sftp::Sftp;
use std::collections::BTreeMap;

pub use sex_ssh::authorized;
/// The xsh protocol core (identities, fingerprints), for the program that reads the key files.
pub use xsh;

enum Channel { Waiting, Sftp(Sftp) }

pub struct Connection {
    server: Server,
    caps: Option<CapSet>,
    channels: BTreeMap<u32, Channel>,
    files: Box<dyn Files>,
    clock: Box<dyn Fn() -> u64>,
    log: Vec<String>,
    /// Channels to end once their held output has gone (channel -> exit status).
    exiting: BTreeMap<u32, u32>,
}

const NO_SHELL: &[u8] = b"sexgate: no shell or commands over SSH on SexOS. Use sftp/scp here, or xsh between SexOS machines.\r\n";

impl Connection {
    /// `clock` gives unix seconds (cap expiry); `rng` fills buffers with random bytes.
    pub fn new(config: Config, files: Box<dyn Files>, rng: Box<dyn FnMut(&mut [u8])>, clock: Box<dyn Fn() -> u64>) -> Self {
        Self { server: Server::new(config, rng), caps: None, channels: BTreeMap::new(), files, clock, log: Vec::new(), exiting: BTreeMap::new() }
    }
    pub fn output(&mut self) -> Vec<u8> { self.server.output() }
    pub fn closed(&self) -> bool { self.server.closed() }
    /// Lines for the daemon's log (who logged in, what was refused).
    pub fn take_log(&mut self) -> Vec<String> { std::mem::take(&mut self.log) }
    pub fn close(&mut self) { self.server.close(); }

    /// Takes bytes from the client. `Err` ends the connection (output may hold a goodbye).
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), ()> {
        let r = self.server.receive(bytes);
        self.pump();
        r.map_err(|_| ())
    }

    fn pump(&mut self) {
        while let Some(e) = self.server.event() {
            match e {
                ServerEvent::Authenticated { user, key } => {
                    let k = &self.server.authorized_key().expect("authenticated").clone();
                    let caps = CapSet::parse(&k.caps).unwrap_or_else(|why| { self.log.push(format!("key {key} ({}) has unusable caps, granting none: {why}", k.comment)); CapSet::default() });
                    self.log.push(format!("{user} logged in with key {key} ({}), {} file caps", k.comment, caps.files.len()));
                    self.caps = Some(caps);
                }
                ServerEvent::ChannelOpen { channel } => { self.channels.insert(channel, Channel::Waiting); }
                ServerEvent::Subsystem { channel, name } if name == "sftp" && self.caps.as_ref().is_some_and(|c| !c.files.is_empty()) => {
                    self.channels.insert(channel, Channel::Sftp(Sftp::new()));
                }
                ServerEvent::Subsystem { channel, .. } | ServerEvent::Exec { channel, .. } | ServerEvent::Shell { channel } => {
                    self.log.push("refused a shell, command or unknown subsystem".into());
                    self.server.send_stderr(channel, NO_SHELL);
                    self.exiting.insert(channel, 1);
                }
                ServerEvent::Data { channel, bytes } => {
                    let now = (self.clock)();
                    let Some(Channel::Sftp(s)) = self.channels.get_mut(&channel) else { continue };
                    let caps = self.caps.as_ref().expect("sftp only after login");
                    let ok = s.receive(&bytes, &mut *self.files, caps, now).is_ok();
                    let out = s.output();
                    self.server.send(channel, &out);
                    if !ok { self.log.push("broken sftp stream".into()); self.exiting.insert(channel, 1); }
                }
                ServerEvent::Eof { channel } => { self.exiting.entry(channel).or_insert(0); }
                ServerEvent::ChannelClosed { channel } => {
                    self.exiting.remove(&channel);
                    if let Some(Channel::Sftp(mut s)) = self.channels.remove(&channel) { s.close(&mut *self.files); }
                }
                _ => {}
            }
        }
        // `exit` waits for held output; try again each time bytes arrive.
        self.exiting.retain(|&ch, &mut code| !self.server.exit(ch, code));
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod xsh_tests;
