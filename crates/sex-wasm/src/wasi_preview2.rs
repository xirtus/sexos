// SPDX-License-Identifier: GPL-3.0-only
//! WASI Preview 2 (`wasip2`) Capability Host Runtime (`#![no_std]` + `alloc`).
//!
//! Provides SexOS's capability-disciplined host implementation for the core
//! `wasip2` interfaces without ambient authority:
//! - `wasi:clocks/monotonic-clock` & `wasi:clocks/wall-clock`
//! - `wasi:random` (deterministic seeded PRNG or hardware entropy plug)
//! - `wasi:io/streams` (`InputStream` / `OutputStream` bounded non-blocking I/O)
//! - `wasi:io/poll` (`WasiPollable` & `poll_list` ready-index multiplex)
//! - `wasi:filesystem/preopens` (Collar-jailed preopen directories with strict
//!   `..` normalization and unconditional rejection of root escape, absolute
//!   paths, backslashes, or NUL bytes)
//! - `wasi:cli/environment` (explicitly allowlisted env vars, args, exit status)

use alloc::{
    collections::{BTreeMap, VecDeque},
    string::{String, ToString},
    vec::Vec,
};
use core::fmt;

/// Nanoseconds in one second.
pub const NANOS_PER_SEC: u64 = 1_000_000_000;

/// Default maximum byte count served by a single `wasi:random` request (64 KiB).
pub const DEFAULT_MAX_RANDOM_BYTES: usize = 64 * 1024;

/// Errors returned by WASI Preview 2 host operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WasiError {
    /// Stream reached EOF or has been closed.
    Closed,
    /// Operation cannot make progress right now without blocking.
    WouldBlock,
    /// Unknown, expired, or wrong-kind handle/descriptor.
    BadHandle,
    /// Path attempts to escape its Collar-jailed preopen root (absolute path,
    /// `..` past root, backslash separator, or NUL byte).
    PathEscape,
    /// Path is empty or otherwise malformed.
    InvalidPath,
    /// Operation is denied by capability grants (e.g., write on read-only preopen).
    AccessDenied,
    /// Target path or entry does not exist.
    NotFound,
    /// Target entry already exists.
    AlreadyExists,
    /// Requested buffer or payload exceeds configured host limits.
    TooLarge,
    /// Invalid argument (e.g. empty `poll_list` or invalid env var key).
    InvalidArgument,
}

impl fmt::Display for WasiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::Closed => "stream closed",
            Self::WouldBlock => "operation would block",
            Self::BadHandle => "invalid handle",
            Self::PathEscape => "path escapes Collar-jailed preopen",
            Self::InvalidPath => "invalid path",
            Self::AccessDenied => "access denied by capability grants",
            Self::NotFound => "entry not found",
            Self::AlreadyExists => "entry already exists",
            Self::TooLarge => "request exceeds configured bound",
            Self::InvalidArgument => "invalid argument",
        };
        f.write_str(msg)
    }
}

// ---------------------------------------------------------------------------
// wasi:clocks/monotonic-clock & wasi:clocks/wall-clock
// ---------------------------------------------------------------------------

/// `wasi:clocks/wall-clock.datetime` value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct WallDatetime {
    pub seconds: u64,
    pub nanoseconds: u32,
}

impl WallDatetime {
    /// Creates a normalized `WallDatetime`, carrying overflow from `nanoseconds` into `seconds`.
    pub const fn new(seconds: u64, nanoseconds: u32) -> Self {
        let extra_secs = (nanoseconds as u64) / NANOS_PER_SEC;
        let rem_ns = ((nanoseconds as u64) % NANOS_PER_SEC) as u32;
        Self {
            seconds: seconds.saturating_add(extra_secs),
            nanoseconds: rem_ns,
        }
    }

    /// Returns a new timestamp advanced by `delta_ns` nanoseconds.
    pub const fn checked_add_nanos(self, delta_ns: u64) -> Self {
        let total_ns = (self.nanoseconds as u64).saturating_add(delta_ns);
        let extra_secs = total_ns / NANOS_PER_SEC;
        let rem_ns = (total_ns % NANOS_PER_SEC) as u32;
        Self {
            seconds: self.seconds.saturating_add(extra_secs),
            nanoseconds: rem_ns,
        }
    }
}

/// Host clock backing `wasi:clocks/monotonic-clock` and `wasi:clocks/wall-clock`.
#[derive(Clone, Copy, Debug)]
pub struct WasiClock {
    monotonic_ns: u64,
    monotonic_resolution_ns: u64,
    wall_epoch: WallDatetime,
    wall_resolution: WallDatetime,
    hardware_monotonic_fn: Option<fn() -> u64>,
}

impl Default for WasiClock {
    fn default() -> Self {
        Self::new(0, WallDatetime::new(0, 0))
    }
}

impl WasiClock {
    /// Creates a deterministic host clock initialized at `monotonic_ns` and `wall_epoch`.
    pub const fn new(monotonic_ns: u64, wall_epoch: WallDatetime) -> Self {
        Self {
            monotonic_ns,
            monotonic_resolution_ns: 1_000, // 1 us default resolution
            wall_epoch,
            wall_resolution: WallDatetime::new(0, 1_000),
            hardware_monotonic_fn: None,
        }
    }

    /// Attaches a hardware monotonic nanosecond source.
    pub const fn with_hardware_monotonic(mut self, f: fn() -> u64) -> Self {
        self.hardware_monotonic_fn = Some(f);
        self
    }

    /// Sets the reported monotonic clock resolution in nanoseconds.
    pub const fn with_resolution_ns(mut self, resolution_ns: u64) -> Self {
        self.monotonic_resolution_ns = if resolution_ns == 0 { 1 } else { resolution_ns };
        self
    }

    /// Advances the deterministic monotonic clock (and wall clock) by `delta_ns`.
    pub fn advance_ns(&mut self, delta_ns: u64) {
        self.monotonic_ns = self.monotonic_ns.saturating_add(delta_ns);
    }

    /// `wasi:clocks/monotonic-clock.now`.
    pub fn monotonic_now(&self) -> u64 {
        match self.hardware_monotonic_fn {
            Some(f) => f(),
            None => self.monotonic_ns,
        }
    }

    /// `wasi:clocks/monotonic-clock.resolution`.
    pub const fn monotonic_resolution(&self) -> u64 {
        self.monotonic_resolution_ns
    }

    /// `wasi:clocks/wall-clock.now`.
    pub fn wall_now(&self) -> WallDatetime {
        self.wall_epoch.checked_add_nanos(self.monotonic_now())
    }

    /// `wasi:clocks/wall-clock.resolution`.
    pub const fn wall_resolution(&self) -> WallDatetime {
        self.wall_resolution
    }
}

// ---------------------------------------------------------------------------
// wasi:random
// ---------------------------------------------------------------------------

/// Entropy backend for `wasi:random`.
#[derive(Clone, Copy, Debug)]
pub enum EntropySource {
    /// Deterministic SplitMix64 generator (ideal for reproducible sandboxes and tests).
    Deterministic(u64),
    /// Host/hardware entropy plug (e.g. RDRAND/RNDR/CSPRNG callback).
    Hardware(fn(&mut [u8])),
}

/// Host capability backing `wasi:random/random` and `wasi:random/insecure-seed`.
#[derive(Clone, Copy, Debug)]
pub struct WasiRandom {
    source: EntropySource,
    max_bytes: usize,
}

impl WasiRandom {
    /// Creates a deterministic seeded `wasi:random` provider.
    pub const fn deterministic(seed: u64) -> Self {
        Self {
            source: EntropySource::Deterministic(seed),
            max_bytes: DEFAULT_MAX_RANDOM_BYTES,
        }
    }

    /// Creates a hardware-entropy-backed `wasi:random` provider.
    pub const fn hardware(plug: fn(&mut [u8])) -> Self {
        Self {
            source: EntropySource::Hardware(plug),
            max_bytes: DEFAULT_MAX_RANDOM_BYTES,
        }
    }

    /// Configures the maximum byte count permitted in a single `get_random_bytes` call.
    pub const fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Fills `out` from the configured entropy source.
    pub fn fill_bytes(&mut self, out: &mut [u8]) -> Result<(), WasiError> {
        if out.len() > self.max_bytes {
            return Err(WasiError::TooLarge);
        }
        match &mut self.source {
            EntropySource::Deterministic(state) => {
                for chunk in out.chunks_mut(8) {
                    let word = splitmix64_next(state);
                    chunk.copy_from_slice(&word.to_le_bytes()[..chunk.len()]);
                }
            }
            EntropySource::Hardware(plug) => {
                plug(out);
            }
        }
        Ok(())
    }

    /// `wasi:random/random.get-random-bytes`.
    pub fn get_random_bytes(&mut self, len: usize) -> Result<Vec<u8>, WasiError> {
        if len > self.max_bytes {
            return Err(WasiError::TooLarge);
        }
        let mut buf = alloc::vec![0u8; len];
        self.fill_bytes(&mut buf)?;
        Ok(buf)
    }

    /// `wasi:random/random.get-random-u64`.
    pub fn get_random_u64(&mut self) -> u64 {
        let mut buf = [0u8; 8];
        let _ = self.fill_bytes(&mut buf);
        u64::from_le_bytes(buf)
    }

    /// `wasi:random/insecure-seed.insecure-seed`.
    pub fn insecure_seed(&mut self) -> (u64, u64) {
        (self.get_random_u64(), self.get_random_u64())
    }
}

#[inline]
fn splitmix64_next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

// ---------------------------------------------------------------------------
// wasi:io/streams
// ---------------------------------------------------------------------------

/// Handle identifying a stream registered inside a [`WasiCtx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamId(pub u32);

/// Bounded non-blocking `wasi:io/streams.input-stream`.
#[derive(Clone, Debug)]
pub struct InputStream {
    buf: VecDeque<u8>,
    capacity: usize,
    closed: bool,
}

impl InputStream {
    /// Creates an empty bounded `InputStream` with `capacity` bytes.
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity.min(4096)),
            capacity,
            closed: false,
        }
    }

    /// Creates an `InputStream` preloaded with `data` (truncated to `capacity`).
    pub fn from_bytes(data: &[u8], capacity: usize) -> Self {
        let mut stream = Self::new(capacity);
        stream.push_host_bytes(data);
        stream
    }

    /// Host-side feed: pushes up to available capacity bytes into the stream.
    /// Returns the number of bytes actually accepted.
    pub fn push_host_bytes(&mut self, data: &[u8]) -> usize {
        if self.closed {
            return 0;
        }
        let room = self.capacity.saturating_sub(self.buf.len());
        let take = room.min(data.len());
        self.buf.extend(&data[..take]);
        take
    }

    /// Marks the stream as closed (EOF once buffered bytes are drained).
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Returns `true` if the stream has been closed.
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Number of buffered bytes immediately available for reading.
    pub fn available(&self) -> usize {
        self.buf.len()
    }

    /// Maximum buffer capacity in bytes.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns `true` when `read` will immediately return bytes or `Closed`.
    pub fn is_ready(&self) -> bool {
        !self.buf.is_empty() || self.closed
    }

    /// `wasi:io/streams.input-stream.read`: non-blocking bounded read.
    ///
    /// Returns up to `max_len` bytes, an empty `Vec` if no bytes are currently
    /// buffered on an open stream, or `Err(WasiError::Closed)` at EOF.
    pub fn read(&mut self, max_len: usize) -> Result<Vec<u8>, WasiError> {
        if self.buf.is_empty() {
            if self.closed {
                return Err(WasiError::Closed);
            }
            return Ok(Vec::new());
        }
        let take = max_len.min(self.buf.len());
        let out = self.buf.drain(..take).collect();
        Ok(out)
    }

    /// `wasi:io/streams.input-stream.skip`: non-blocking bounded skip.
    pub fn skip(&mut self, max_len: usize) -> Result<u64, WasiError> {
        if self.buf.is_empty() {
            if self.closed {
                return Err(WasiError::Closed);
            }
            return Ok(0);
        }
        let take = max_len.min(self.buf.len());
        self.buf.drain(..take);
        Ok(take as u64)
    }
}

/// Bounded non-blocking `wasi:io/streams.output-stream`.
#[derive(Clone, Debug)]
pub struct OutputStream {
    buf: VecDeque<u8>,
    capacity: usize,
    closed: bool,
}

impl OutputStream {
    /// Creates an empty bounded `OutputStream` with `capacity` bytes.
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity.min(4096)),
            capacity,
            closed: false,
        }
    }

    /// `wasi:io/streams.output-stream.check-write`: returns the number of bytes
    /// that may be written without blocking, or `Err(WasiError::Closed)`.
    pub fn check_write(&self) -> Result<usize, WasiError> {
        if self.closed {
            return Err(WasiError::Closed);
        }
        Ok(self.capacity.saturating_sub(self.buf.len()))
    }

    /// `wasi:io/streams.output-stream.write`: non-blocking bounded write.
    ///
    /// Enforces `data.len() <= capacity` (`TooLarge`) and `data.len() <= check_write()`
    /// (`WouldBlock`).
    pub fn write(&mut self, data: &[u8]) -> Result<usize, WasiError> {
        if self.closed {
            return Err(WasiError::Closed);
        }
        if data.len() > self.capacity {
            return Err(WasiError::TooLarge);
        }
        let room = self.capacity.saturating_sub(self.buf.len());
        if data.len() > room {
            return Err(WasiError::WouldBlock);
        }
        self.buf.extend(data.iter().copied());
        Ok(data.len())
    }

    /// `wasi:io/streams.output-stream.flush`.
    pub fn flush(&mut self) -> Result<(), WasiError> {
        if self.closed {
            return Err(WasiError::Closed);
        }
        Ok(())
    }

    /// Host-side drain: consumes up to `max_len` bytes written by the guest.
    pub fn drain_host_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let take = max_len.min(self.buf.len());
        self.buf.drain(..take).collect()
    }

    /// Number of bytes currently buffered waiting for the host to drain.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Maximum buffer capacity in bytes.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Marks the output stream as closed.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Returns `true` if the stream has been closed.
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Returns `true` when `check_write` would return `> 0` or `Closed`.
    pub fn is_ready(&self) -> bool {
        self.closed || self.buf.len() < self.capacity
    }
}

/// Unified stream resource stored in [`WasiCtx`].
#[derive(Clone, Debug)]
pub enum WasiStream {
    Input(InputStream),
    Output(OutputStream),
}

// ---------------------------------------------------------------------------
// wasi:io/poll
// ---------------------------------------------------------------------------

/// Handle identifying a pollable registered inside a [`WasiCtx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PollableId(pub u32);

/// `wasi:io/poll.pollable` readiness descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WasiPollable {
    /// Immediately ready.
    AlwaysReady,
    /// Ready once `WasiClock::monotonic_now() >= deadline_ns`.
    MonotonicDeadline { deadline_ns: u64 },
    /// Ready when the referenced [`InputStream`] has buffered bytes or is closed.
    InputStreamReady(StreamId),
    /// Ready when the referenced [`OutputStream`] has writable room or is closed.
    OutputStreamReady(StreamId),
}

// ---------------------------------------------------------------------------
// wasi:filesystem/preopens (Collar-jailed preopen directories)
// ---------------------------------------------------------------------------

/// Capability permissions attached to a [`WasiPreopen`] directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirPerms {
    pub read: bool,
    pub write: bool,
}

impl DirPerms {
    pub const READ_ONLY: Self = Self {
        read: true,
        write: false,
    };
    pub const READ_WRITE: Self = Self {
        read: true,
        write: true,
    };
}

/// Flags passed to [`WasiPreopen::open_at`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenFlags {
    pub read: bool,
    pub write: bool,
    pub create: bool,
    pub truncate: bool,
}

impl OpenFlags {
    pub const READ: Self = Self {
        read: true,
        write: false,
        create: false,
        truncate: false,
    };
    pub const WRITE_CREATE: Self = Self {
        read: false,
        write: true,
        create: true,
        truncate: true,
    };
    pub const READ_WRITE_CREATE: Self = Self {
        read: true,
        write: true,
        create: true,
        truncate: false,
    };
}

/// Result of a validated [`WasiPreopen::open_at`] call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenFile {
    /// Preopen descriptor ID that owns this file.
    pub preopen_id: u32,
    /// Normalized relative path strictly inside the preopen root.
    pub normalized_rel_path: String,
    /// Full host-side jailed path (`<host_root>/<normalized_rel_path>`).
    pub host_path: String,
    pub readable: bool,
    pub writable: bool,
}

/// Normalizes a relative path inside a Collar-jailed preopen directory.
///
/// Unconditionally rejects:
/// - empty paths (`WasiError::InvalidPath`)
/// - NUL bytes (`\0`) (`WasiError::PathEscape`)
/// - absolute paths starting with `/` (`WasiError::PathEscape`)
/// - backslash separators `\` (`WasiError::PathEscape`)
/// - any `..` traversal that would ascend above the preopen root (`WasiError::PathEscape`)
///
/// Collapses `.` segments and redundant `/` separators, and resolves interior
/// `..` segments (e.g. `"a/b/../c"` -> `"a/c"`).
pub fn normalize_jailed_path(rel: &str) -> Result<String, WasiError> {
    if rel.is_empty() {
        return Err(WasiError::InvalidPath);
    }
    let bytes = rel.as_bytes();
    if bytes.contains(&0) || bytes[0] == b'/' || bytes.contains(&b'\\') {
        return Err(WasiError::PathEscape);
    }

    let mut stack: Vec<&str> = Vec::new();
    for segment in rel.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return Err(WasiError::PathEscape);
                }
            }
            part => stack.push(part),
        }
    }

    Ok(stack.join("/"))
}

/// Collar-jailed preopen directory backing `wasi:filesystem/preopens`.
#[derive(Clone, Debug)]
pub struct WasiPreopen {
    id: u32,
    guest_path: String,
    host_root: String,
    perms: DirPerms,
    /// Self-contained in-memory virtual files stored under normalized relative paths.
    files: BTreeMap<String, Vec<u8>>,
}

impl WasiPreopen {
    /// Creates a new Collar-jailed preopen directory.
    pub fn new(
        id: u32,
        guest_path: impl Into<String>,
        host_root: impl Into<String>,
        perms: DirPerms,
    ) -> Self {
        let mut root = host_root.into();
        while root.len() > 1 && root.ends_with('/') {
            root.pop();
        }
        Self {
            id,
            guest_path: guest_path.into(),
            host_root: root,
            perms,
            files: BTreeMap::new(),
        }
    }

    pub const fn id(&self) -> u32 {
        self.id
    }

    pub fn guest_path(&self) -> &str {
        &self.guest_path
    }

    pub fn host_root(&self) -> &str {
        &self.host_root
    }

    pub const fn perms(&self) -> DirPerms {
        self.perms
    }

    /// Seeds a virtual file inside this preopen directory (validated against the jail).
    pub fn seed_file(&mut self, rel: &str, data: Vec<u8>) -> Result<String, WasiError> {
        let norm = normalize_jailed_path(rel)?;
        if norm.is_empty() {
            return Err(WasiError::InvalidPath);
        }
        self.files.insert(norm.clone(), data);
        Ok(norm)
    }

    /// Reads the contents of a jailed file by relative path (read permission required).
    pub fn read_file(&self, rel: &str) -> Result<&[u8], WasiError> {
        if !self.perms.read {
            return Err(WasiError::AccessDenied);
        }
        let norm = normalize_jailed_path(rel)?;
        if norm.is_empty() {
            return Err(WasiError::InvalidPath);
        }
        self.files
            .get(&norm)
            .map(Vec::as_slice)
            .ok_or(WasiError::NotFound)
    }

    /// Writes `data` to a jailed file by relative path (write permission required).
    pub fn write_file(&mut self, rel: &str, data: Vec<u8>) -> Result<(), WasiError> {
        if !self.perms.write {
            return Err(WasiError::AccessDenied);
        }
        let norm = normalize_jailed_path(rel)?;
        if norm.is_empty() {
            return Err(WasiError::InvalidPath);
        }
        self.files.insert(norm, data);
        Ok(())
    }

    /// Resolves `rel` into a jailed `(normalized_rel, full_host_path)` pair.
    pub fn resolve_path(&self, rel: &str) -> Result<(String, String), WasiError> {
        let norm = normalize_jailed_path(rel)?;
        let full = if norm.is_empty() {
            self.host_root.clone()
        } else if self.host_root.is_empty() || self.host_root == "/" {
            let mut s = String::with_capacity(norm.len() + 1);
            s.push('/');
            s.push_str(&norm);
            s
        } else {
            let mut s = String::with_capacity(self.host_root.len() + 1 + norm.len());
            s.push_str(&self.host_root);
            s.push('/');
            s.push_str(&norm);
            s
        };
        Ok((norm, full))
    }

    /// `wasi:filesystem/types.descriptor.open-at` with Collar jail enforcement.
    ///
    /// Normalizes `..` segments and unconditionally rejects root escapes,
    /// absolute paths, backslashes, or NUL bytes before checking permissions
    /// and file presence.
    pub fn open_at(&mut self, rel: &str, flags: OpenFlags) -> Result<OpenFile, WasiError> {
        let (norm, host_path) = self.resolve_path(rel)?;
        if norm.is_empty() {
            return Err(WasiError::InvalidPath);
        }
        if flags.read && !self.perms.read {
            return Err(WasiError::AccessDenied);
        }
        if (flags.write || flags.create || flags.truncate) && !self.perms.write {
            return Err(WasiError::AccessDenied);
        }

        if let Some(existing) = self.files.get_mut(&norm) {
            if flags.truncate {
                existing.clear();
            }
        } else if flags.create {
            self.files.insert(norm.clone(), Vec::new());
        } else {
            return Err(WasiError::NotFound);
        }

        Ok(OpenFile {
            preopen_id: self.id,
            normalized_rel_path: norm,
            host_path,
            readable: flags.read,
            writable: flags.write,
        })
    }
}

// ---------------------------------------------------------------------------
// WasiCtx: Unified WASI Preview 2 Capability Host Runtime
// ---------------------------------------------------------------------------

/// Capability-scoped WASI Preview 2 host runtime context.
///
/// Aggregates clocks, random entropy, bounded I/O streams, pollables,
/// Collar-jailed preopen directories, and an explicitly allowlisted CLI
/// environment.
#[derive(Clone, Debug)]
pub struct WasiCtx {
    pub clock: WasiClock,
    pub random: WasiRandom,
    streams: BTreeMap<StreamId, WasiStream>,
    next_stream_id: u32,
    pollables: BTreeMap<PollableId, WasiPollable>,
    next_pollable_id: u32,
    preopens: Vec<WasiPreopen>,
    env: BTreeMap<String, String>,
    args: Vec<String>,
    initial_cwd: Option<String>,
    exit_status: Option<Result<(), i32>>,
}

impl Default for WasiCtx {
    fn default() -> Self {
        Self::new(WasiClock::default(), WasiRandom::deterministic(0))
    }
}

impl WasiCtx {
    /// Creates an empty, least-privilege `WasiCtx` with no preopens, no env vars, and no args.
    pub fn new(clock: WasiClock, random: WasiRandom) -> Self {
        Self {
            clock,
            random,
            streams: BTreeMap::new(),
            next_stream_id: 1,
            pollables: BTreeMap::new(),
            next_pollable_id: 1,
            preopens: Vec::new(),
            env: BTreeMap::new(),
            args: Vec::new(),
            initial_cwd: None,
            exit_status: None,
        }
    }

    // -- Streams ------------------------------------------------------------

    /// Registers a [`WasiStream`] and returns its [`StreamId`].
    pub fn add_stream(&mut self, stream: WasiStream) -> StreamId {
        let id = StreamId(self.next_stream_id);
        self.next_stream_id = self.next_stream_id.wrapping_add(1).max(1);
        self.streams.insert(id, stream);
        id
    }

    /// Registers an [`InputStream`] and returns its [`StreamId`].
    pub fn add_input_stream(&mut self, stream: InputStream) -> StreamId {
        self.add_stream(WasiStream::Input(stream))
    }

    /// Registers an [`OutputStream`] and returns its [`StreamId`].
    pub fn add_output_stream(&mut self, stream: OutputStream) -> StreamId {
        self.add_stream(WasiStream::Output(stream))
    }

    /// Borrows a registered stream immutably.
    pub fn stream(&self, id: StreamId) -> Result<&WasiStream, WasiError> {
        self.streams.get(&id).ok_or(WasiError::BadHandle)
    }

    /// Borrows a registered stream mutably.
    pub fn stream_mut(&mut self, id: StreamId) -> Result<&mut WasiStream, WasiError> {
        self.streams.get_mut(&id).ok_or(WasiError::BadHandle)
    }

    /// Borrows an [`InputStream`] mutably, returning `BadHandle` if missing or wrong kind.
    pub fn input_stream_mut(&mut self, id: StreamId) -> Result<&mut InputStream, WasiError> {
        match self.streams.get_mut(&id) {
            Some(WasiStream::Input(s)) => Ok(s),
            _ => Err(WasiError::BadHandle),
        }
    }

    /// Borrows an [`OutputStream`] mutably, returning `BadHandle` if missing or wrong kind.
    pub fn output_stream_mut(&mut self, id: StreamId) -> Result<&mut OutputStream, WasiError> {
        match self.streams.get_mut(&id) {
            Some(WasiStream::Output(s)) => Ok(s),
            _ => Err(WasiError::BadHandle),
        }
    }

    /// Removes a stream from the runtime table.
    pub fn drop_stream(&mut self, id: StreamId) -> Result<WasiStream, WasiError> {
        self.streams.remove(&id).ok_or(WasiError::BadHandle)
    }

    // -- Pollables & wasi:io/poll -------------------------------------------

    /// Registers a [`WasiPollable`] and returns its [`PollableId`].
    pub fn add_pollable(&mut self, pollable: WasiPollable) -> PollableId {
        let id = PollableId(self.next_pollable_id);
        self.next_pollable_id = self.next_pollable_id.wrapping_add(1).max(1);
        self.pollables.insert(id, pollable);
        id
    }

    /// `wasi:clocks/monotonic-clock.subscribe-instant`.
    pub fn subscribe_instant(&mut self, when_ns: u64) -> PollableId {
        self.add_pollable(WasiPollable::MonotonicDeadline {
            deadline_ns: when_ns,
        })
    }

    /// `wasi:clocks/monotonic-clock.subscribe-duration`.
    pub fn subscribe_duration(&mut self, duration_ns: u64) -> PollableId {
        let deadline_ns = self.clock.monotonic_now().saturating_add(duration_ns);
        self.add_pollable(WasiPollable::MonotonicDeadline { deadline_ns })
    }

    /// `wasi:io/streams.input-stream.subscribe`.
    pub fn subscribe_input_stream(&mut self, stream: StreamId) -> Result<PollableId, WasiError> {
        match self.streams.get(&stream) {
            Some(WasiStream::Input(_)) => {
                Ok(self.add_pollable(WasiPollable::InputStreamReady(stream)))
            }
            _ => Err(WasiError::BadHandle),
        }
    }

    /// `wasi:io/streams.output-stream.subscribe`.
    pub fn subscribe_output_stream(&mut self, stream: StreamId) -> Result<PollableId, WasiError> {
        match self.streams.get(&stream) {
            Some(WasiStream::Output(_)) => {
                Ok(self.add_pollable(WasiPollable::OutputStreamReady(stream)))
            }
            _ => Err(WasiError::BadHandle),
        }
    }

    /// Removes a pollable from the runtime table.
    pub fn drop_pollable(&mut self, id: PollableId) -> Result<WasiPollable, WasiError> {
        self.pollables.remove(&id).ok_or(WasiError::BadHandle)
    }

    /// `wasi:io/poll.pollable.ready`.
    pub fn pollable_ready(&self, id: PollableId) -> Result<bool, WasiError> {
        let pollable = *self.pollables.get(&id).ok_or(WasiError::BadHandle)?;
        Ok(match pollable {
            WasiPollable::AlwaysReady => true,
            WasiPollable::MonotonicDeadline { deadline_ns } => {
                self.clock.monotonic_now() >= deadline_ns
            }
            WasiPollable::InputStreamReady(sid) => match self.streams.get(&sid) {
                Some(WasiStream::Input(s)) => s.is_ready(),
                _ => return Err(WasiError::BadHandle),
            },
            WasiPollable::OutputStreamReady(sid) => match self.streams.get(&sid) {
                Some(WasiStream::Output(s)) => s.is_ready(),
                _ => return Err(WasiError::BadHandle),
            },
        })
    }

    /// `wasi:io/poll.poll` (`poll_list`): returns the sorted list of indices
    /// into `pollables` whose underlying resource is currently ready.
    ///
    /// Rejects an empty slice with `WasiError::InvalidArgument` per the WASI Preview 2 spec.
    pub fn poll_list(&self, pollables: &[PollableId]) -> Result<Vec<u32>, WasiError> {
        if pollables.is_empty() {
            return Err(WasiError::InvalidArgument);
        }
        let mut ready = Vec::new();
        for (idx, &pid) in pollables.iter().enumerate() {
            if self.pollable_ready(pid)? {
                ready.push(idx as u32);
            }
        }
        Ok(ready)
    }

    // -- Preopens (wasi:filesystem/preopens) --------------------------------

    /// Mounts a Collar-jailed preopen directory and returns its descriptor index.
    pub fn add_preopen(
        &mut self,
        guest_path: impl Into<String>,
        host_root: impl Into<String>,
        perms: DirPerms,
    ) -> u32 {
        let id = self.preopens.len() as u32;
        self.preopens
            .push(WasiPreopen::new(id, guest_path, host_root, perms));
        id
    }

    /// `wasi:filesystem/preopens.get-directories`.
    pub fn preopens(&self) -> &[WasiPreopen] {
        &self.preopens
    }

    /// Looks up a preopen directory by descriptor index.
    pub fn preopen(&self, id: u32) -> Result<&WasiPreopen, WasiError> {
        self.preopens.get(id as usize).ok_or(WasiError::BadHandle)
    }

    /// Looks up a mutable preopen directory by descriptor index.
    pub fn preopen_mut(&mut self, id: u32) -> Result<&mut WasiPreopen, WasiError> {
        self.preopens
            .get_mut(id as usize)
            .ok_or(WasiError::BadHandle)
    }

    // -- CLI environment (wasi:cli/environment & wasi:cli/exit) -------------

    /// Explicitly allowlists a single environment variable for the guest.
    ///
    /// Rejects empty keys, keys containing `'='`, or keys/values containing NUL.
    pub fn allow_env(
        &mut self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<(), WasiError> {
        let key = key.into();
        let value = value.into();
        if key.is_empty()
            || key.contains('=')
            || key.as_bytes().contains(&0)
            || value.as_bytes().contains(&0)
        {
            return Err(WasiError::InvalidArgument);
        }
        self.env.insert(key, value);
        Ok(())
    }

    /// `wasi:cli/environment.get-environment`.
    pub fn get_environment(&self) -> Vec<(String, String)> {
        self.env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Looks up a single allowlisted environment variable.
    pub fn get_env(&self, key: &str) -> Option<&str> {
        self.env.get(key).map(String::as_str)
    }

    /// Sets the guest's CLI arguments (`argv`).
    pub fn set_arguments<I, S>(&mut self, args: I) -> Result<(), WasiError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut out = Vec::new();
        for a in args {
            let s = a.into();
            if s.as_bytes().contains(&0) {
                return Err(WasiError::InvalidArgument);
            }
            out.push(s);
        }
        self.args = out;
        Ok(())
    }

    /// `wasi:cli/environment.get-arguments`.
    pub fn get_arguments(&self) -> &[String] {
        &self.args
    }

    /// Sets `wasi:cli/environment.initial-cwd`.
    pub fn set_initial_cwd(&mut self, cwd: Option<String>) -> Result<(), WasiError> {
        if let Some(ref c) = cwd {
            if c.is_empty() || c.as_bytes().contains(&0) {
                return Err(WasiError::InvalidArgument);
            }
        }
        self.initial_cwd = cwd;
        Ok(())
    }

    /// `wasi:cli/environment.initial-cwd`.
    pub fn initial_cwd(&self) -> Option<&str> {
        self.initial_cwd.as_deref()
    }

    /// `wasi:cli/exit.exit`: records the guest's exit status (`Ok(())` = 0, `Err(code)` = failure).
    pub fn exit(&mut self, status: Result<(), i32>) {
        self.exit_status = Some(status);
    }

    /// Returns the recorded exit status, if `exit` was called.
    pub const fn exit_status(&self) -> Option<Result<(), i32>> {
        self.exit_status
    }

    /// Convenience helper returning the numeric exit code (`0` for `Ok(())`).
    pub const fn exit_code(&self) -> Option<i32> {
        match self.exit_status {
            Some(Ok(())) => Some(0),
            Some(Err(code)) => Some(code),
            None => None,
        }
    }

    /// Convenience helper returning the guest's program name (`argv[0]`), if set.
    pub fn program_name(&self) -> Option<String> {
        self.args.first().map(|s| s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn preopen_rejects_dotdot_escape_absolute_and_nul_bytes() {
        let mut dir = WasiPreopen::new(0, "/sandbox", "/guests/calc", DirPerms::READ_WRITE);
        dir.seed_file("notes/todo.txt", b"hello".to_vec()).unwrap();

        // Unconditional root-escape rejection.
        for bad in [
            "..",
            "../secret",
            "notes/../../etc/passwd",
            "a/b/c/../../../../root",
            "/etc/passwd",
            "//etc/shadow",
            "notes/todo.txt\0.jpg",
            "\0",
            "notes\\..\\secret",
            "a\\b",
        ] {
            assert_eq!(
                dir.open_at(bad, OpenFlags::READ),
                Err(WasiError::PathEscape),
                "expected PathEscape for {bad:?}"
            );
        }

        // Empty path and root-only path rejected as InvalidPath for open_at.
        assert_eq!(dir.open_at("", OpenFlags::READ), Err(WasiError::InvalidPath));
        assert_eq!(dir.open_at(".", OpenFlags::READ), Err(WasiError::InvalidPath));
        assert_eq!(
            dir.open_at("notes/..", OpenFlags::READ),
            Err(WasiError::InvalidPath)
        );

        // Valid interior `..` normalization stays jailed and opens the target file.
        let opened = dir
            .open_at("./notes/sub/../todo.txt", OpenFlags::READ)
            .unwrap();
        assert_eq!(opened.normalized_rel_path, "notes/todo.txt");
        assert_eq!(opened.host_path, "/guests/calc/notes/todo.txt");
        assert!(opened.readable);
        assert!(!opened.writable);

        // Read-only preopen refuses write/create/truncate even for valid paths.
        let mut ro = WasiPreopen::new(1, "/ro", "/guests/ro", DirPerms::READ_ONLY);
        ro.seed_file("data.bin", vec![1, 2, 3]).unwrap();
        assert_eq!(
            ro.open_at("data.bin", OpenFlags::WRITE_CREATE),
            Err(WasiError::AccessDenied)
        );
        assert_eq!(
            ro.write_file("data.bin", vec![9]),
            Err(WasiError::AccessDenied)
        );
        assert_eq!(ro.read_file("data.bin").unwrap(), &[1, 2, 3]);
    }

    #[test]
    fn poll_list_multiplexes_streams_and_clocks_accurately() {
        let mut ctx = WasiCtx::new(
            WasiClock::new(1_000, WallDatetime::new(1_700_000_000, 0)),
            WasiRandom::deterministic(42),
        );

        let in_id = ctx.add_input_stream(InputStream::new(16));
        let out_id = ctx.add_output_stream(OutputStream::new(4));

        // Fill output stream to capacity so it becomes not-ready.
        assert_eq!(ctx.output_stream_mut(out_id).unwrap().check_write(), Ok(4));
        assert_eq!(ctx.output_stream_mut(out_id).unwrap().write(b"abcd"), Ok(4));
        assert_eq!(
            ctx.output_stream_mut(out_id).unwrap().write(b"e"),
            Err(WasiError::WouldBlock)
        );

        let p_in = ctx.subscribe_input_stream(in_id).unwrap();
        let p_out = ctx.subscribe_output_stream(out_id).unwrap();
        let p_timer = ctx.subscribe_duration(500); // deadline = 1_500
        let p_always = ctx.add_pollable(WasiPollable::AlwaysReady);

        // Initially only `p_always` (index 3) is ready.
        assert_eq!(ctx.poll_list(&[p_in, p_out, p_timer, p_always]), Ok(vec![3]));

        // Feed input bytes -> index 0 becomes ready.
        assert_eq!(
            ctx.input_stream_mut(in_id)
                .unwrap()
                .push_host_bytes(b"hi"),
            2
        );
        assert_eq!(
            ctx.poll_list(&[p_in, p_out, p_timer, p_always]),
            Ok(vec![0, 3])
        );

        // Drain 2 bytes from output stream -> index 1 becomes ready.
        let drained = ctx.output_stream_mut(out_id).unwrap().drain_host_bytes(2);
        assert_eq!(drained, b"ab");
        assert_eq!(
            ctx.poll_list(&[p_in, p_out, p_timer, p_always]),
            Ok(vec![0, 1, 3])
        );

        // Advance monotonic clock past deadline -> index 2 becomes ready too.
        ctx.clock.advance_ns(500);
        assert_eq!(
            ctx.poll_list(&[p_in, p_out, p_timer, p_always]),
            Ok(vec![0, 1, 2, 3])
        );

        // Empty poll_list must be rejected; unknown pollable must be BadHandle.
        assert_eq!(ctx.poll_list(&[]), Err(WasiError::InvalidArgument));
        assert_eq!(
            ctx.poll_list(&[PollableId(999)]),
            Err(WasiError::BadHandle)
        );
    }

    #[test]
    fn streams_bounded_nonblocking_eof_and_skip() {
        let mut inp = InputStream::from_bytes(b"abcdef", 4);
        // Truncated to capacity 4 on preload.
        assert_eq!(inp.available(), 4);
        assert_eq!(inp.skip(1), Ok(1));
        assert_eq!(inp.read(2), Ok(b"bc".to_vec()));
        assert_eq!(inp.read(10), Ok(b"d".to_vec()));
        // Open and empty -> non-blocking empty vec.
        assert_eq!(inp.read(4), Ok(Vec::new()));
        assert!(!inp.is_ready());
        // Closed and empty -> ready with Closed EOF.
        inp.close();
        assert!(inp.is_ready());
        assert_eq!(inp.read(4), Err(WasiError::Closed));

        let mut out = OutputStream::new(4);
        assert_eq!(out.write(b"12345"), Err(WasiError::TooLarge));
        assert_eq!(out.write(b"12"), Ok(2));
        assert_eq!(out.flush(), Ok(()));
        out.close();
        assert_eq!(out.check_write(), Err(WasiError::Closed));
        assert_eq!(out.write(b"x"), Err(WasiError::Closed));
    }

    #[test]
    fn clocks_random_and_allowlisted_cli_environment() {
        // Wall clock nanosecond rollover.
        let mut clock = WasiClock::new(
            500_000_000,
            WallDatetime::new(10, 700_000_000),
        );
        assert_eq!(clock.wall_now(), WallDatetime::new(11, 200_000_000));
        clock.advance_ns(800_000_000);
        assert_eq!(clock.monotonic_now(), 1_300_000_000);
        assert_eq!(clock.wall_now(), WallDatetime::new(12, 0));

        // Deterministic random is reproducible; hardware plug overrides it.
        let mut r1 = WasiRandom::deterministic(0xDEAD_BEEF);
        let mut r2 = WasiRandom::deterministic(0xDEAD_BEEF);
        assert_eq!(r1.get_random_bytes(32).unwrap(), r2.get_random_bytes(32).unwrap());
        assert_eq!(r1.insecure_seed(), r2.insecure_seed());

        fn hw_plug(buf: &mut [u8]) {
            for (i, b) in buf.iter_mut().enumerate() {
                *b = (i as u8).wrapping_mul(3).wrapping_add(1);
            }
        }
        let mut hw = WasiRandom::hardware(hw_plug).with_max_bytes(8);
        assert_eq!(hw.get_random_bytes(4).unwrap(), vec![1, 4, 7, 10]);
        assert_eq!(hw.get_random_bytes(9), Err(WasiError::TooLarge));

        // CLI environment is strictly allowlist-only.
        let mut ctx = WasiCtx::default();
        assert!(ctx.get_environment().is_empty());
        ctx.allow_env("LANG", "en_US.UTF-8").unwrap();
        ctx.allow_env("TERM", "sexterm").unwrap();
        assert_eq!(ctx.get_env("LANG"), Some("en_US.UTF-8"));
        assert_eq!(ctx.get_env("HOME"), None);
        assert_eq!(ctx.allow_env("BAD=KEY", "v"), Err(WasiError::InvalidArgument));
        assert_eq!(ctx.allow_env("K", "bad\0val"), Err(WasiError::InvalidArgument));

        ctx.set_arguments(["guest-app", "--flag", "42"]).unwrap();
        assert_eq!(ctx.program_name().as_deref(), Some("guest-app"));
        assert_eq!(ctx.get_arguments().len(), 3);
        ctx.exit(Err(2));
        assert_eq!(ctx.exit_code(), Some(2));
    }
}
