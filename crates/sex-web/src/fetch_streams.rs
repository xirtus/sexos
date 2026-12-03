// SPDX-License-Identifier: GPL-3.0-only
//! W3C Fetch API, AbortController/AbortSignal, and WHATWG Streams (`#![no_std]` + `alloc`).
//!
//! Provides:
//! - **W3C Fetch Core**: [`FetchRequest`], [`FetchResponse`], case-insensitive [`Headers`]
//!   with forbidden-header guards and CORS preflight evaluation, [`RedirectMode`], and [`CorsMode`].
//! - **Cancellation**: [`AbortController`] and [`AbortSignal`] with idempotent reason propagation,
//!   listener fanout, and [`AbortSignal::any`] composition.
//! - **WHATWG Streams**: [`StreamQueue`] bounded high-water-mark backpressure queue,
//!   [`ReadableStream`] (with [`ReadableStream::tee`] dual-branch fanout and
//!   [`ReadableStream::pipe_through`] chunk transforms), and [`WritableStream`].

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt;

/// Default maximum HTTP redirects followed when [`RedirectMode::Follow`] is active (Fetch spec: 20).
pub const DEFAULT_MAX_REDIRECTS: usize = 20;

/// Default high-water mark (in bytes) for [`StreamQueue`] / [`ReadableStream`] / [`WritableStream`].
pub const DEFAULT_HIGH_WATER_MARK: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// Header Validation & Guards
// ---------------------------------------------------------------------------

/// Guard controlling which header mutations are allowed on a [`Headers`] instance
/// (WHATWG Fetch §2.2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeaderGuard {
    /// No guard: any syntactically valid header may be mutated.
    #[default]
    None,
    /// Blocks forbidden request header names (e.g., `Host`, `Origin`, `Cookie`, `Sec-*`, `Proxy-*`).
    Request,
    /// Only allows CORS-safelisted request headers.
    RequestNoCors,
    /// Blocks forbidden response header names (`Set-Cookie`, `Set-Cookie2`).
    Response,
    /// Rejects all mutations.
    Immutable,
}

/// Errors produced when validating or mutating [`Headers`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadersError {
    InvalidName(String),
    InvalidValue(String),
    ForbiddenHeader(String),
    Immutable,
}

impl fmt::Display for HeadersError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HeadersError::InvalidName(n) => write!(f, "invalid header name: {n}"),
            HeadersError::InvalidValue(v) => write!(f, "invalid header value: {v}"),
            HeadersError::ForbiddenHeader(n) => write!(f, "forbidden header name: {n}"),
            HeadersError::Immutable => write!(f, "headers are immutable"),
        }
    }
}

/// Returns `true` if `name` is a valid HTTP header token (RFC 9110 §5.6.2).
pub fn is_valid_header_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    name.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    })
}

/// Returns `true` if `value` is a valid HTTP header value (no NUL, CR, or LF).
pub fn is_valid_header_value(value: &str) -> bool {
    !value.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n')
}

/// Returns `true` if `name` is a Fetch forbidden request-header name (case-insensitive).
pub fn is_forbidden_request_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("proxy-") || lower.starts_with("sec-") {
        return true;
    }
    matches!(
        lower.as_str(),
        "accept-charset"
            | "accept-encoding"
            | "access-control-request-headers"
            | "access-control-request-method"
            | "connection"
            | "content-length"
            | "cookie"
            | "cookie2"
            | "date"
            | "dnt"
            | "expect"
            | "host"
            | "keep-alive"
            | "origin"
            | "referer"
            | "set-cookie"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "via"
    )
}

/// Returns `true` if `name` is a Fetch forbidden response-header name (case-insensitive).
pub fn is_forbidden_response_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "set-cookie" | "set-cookie2")
}

/// Returns `true` if `method` is a CORS-safelisted method (`GET`, `HEAD`, `POST`).
pub fn is_cors_safelisted_method(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "POST"
    )
}

/// Returns `true` if `method` is a Fetch forbidden method (`CONNECT`, `TRACE`, `TRACK`).
pub fn is_forbidden_method(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "CONNECT" | "TRACE" | "TRACK"
    )
}

/// Returns `true` if `value` contains any CORS-unsafe request-header byte (Fetch §2.2.4).
fn contains_cors_unsafe_byte(value: &str) -> bool {
    value.bytes().any(|b| {
        (b < 0x20 && b != 0x09)
            || b == 0x7F
            || matches!(
                b,
                b'"' | b'(' | b')' | b':' | b'<' | b'>' | b'?' | b'@' | b'[' | b'\\' | b']' | b'{' | b'}'
            )
    })
}

/// Returns `true` if `(name, value)` is a CORS-safelisted request header (WHATWG Fetch §2.2.4).
pub fn is_cors_safelisted_request_header(name: &str, value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() > 128 {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "accept" => !contains_cors_unsafe_byte(trimmed),
        "accept-language" | "content-language" => trimmed.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b' ' | b'*' | b',' | b'-' | b'.' | b';' | b'=')
        }),
        "content-type" => {
            if contains_cors_unsafe_byte(trimmed) {
                return false;
            }
            let essence = trimmed
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            matches!(
                essence.as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        "range" => {
            if let Some(rest) = trimmed.strip_prefix("bytes=") {
                if let Some((start, end)) = rest.split_once('-') {
                    !start.is_empty()
                        && start.bytes().all(|b| b.is_ascii_digit())
                        && end.bytes().all(|b| b.is_ascii_digit())
                } else {
                    false
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Case-insensitive HTTP header map with Fetch [`HeaderGuard`] enforcement.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    entries: BTreeMap<String, Vec<String>>,
    guard: HeaderGuard,
}

impl Headers {
    /// Creates an empty [`Headers`] map with [`HeaderGuard::None`].
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            guard: HeaderGuard::None,
        }
    }

    /// Creates an empty [`Headers`] map with the given [`HeaderGuard`].
    pub fn with_guard(guard: HeaderGuard) -> Self {
        Self {
            entries: BTreeMap::new(),
            guard,
        }
    }

    /// Returns the active [`HeaderGuard`].
    #[inline]
    pub const fn guard(&self) -> HeaderGuard {
        self.guard
    }

    /// Updates the guard (e.g., freezing response headers to [`HeaderGuard::Immutable`]).
    #[inline]
    pub fn set_guard(&mut self, guard: HeaderGuard) {
        self.guard = guard;
    }

    fn check_mutation(&self, name: &str, value: Option<&str>) -> Result<String, HeadersError> {
        if self.guard == HeaderGuard::Immutable {
            return Err(HeadersError::Immutable);
        }
        if !is_valid_header_name(name) {
            return Err(HeadersError::InvalidName(String::from(name)));
        }
        if let Some(v) = value {
            if !is_valid_header_value(v) {
                return Err(HeadersError::InvalidValue(String::from(v)));
            }
        }
        let lower = name.to_ascii_lowercase();
        match self.guard {
            HeaderGuard::None => {}
            HeaderGuard::Request => {
                if is_forbidden_request_header(&lower) {
                    return Err(HeadersError::ForbiddenHeader(lower));
                }
            }
            HeaderGuard::RequestNoCors => {
                if is_forbidden_request_header(&lower) {
                    return Err(HeadersError::ForbiddenHeader(lower));
                }
                if let Some(v) = value {
                    if !is_cors_safelisted_request_header(&lower, v) {
                        return Err(HeadersError::ForbiddenHeader(lower));
                    }
                }
            }
            HeaderGuard::Response => {
                if is_forbidden_response_header(&lower) {
                    return Err(HeadersError::ForbiddenHeader(lower));
                }
            }
            HeaderGuard::Immutable => return Err(HeadersError::Immutable),
        }
        Ok(lower)
    }

    /// Replaces any existing values for `name` with `value`.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), HeadersError> {
        let key = self.check_mutation(name, Some(value))?;
        let trimmed = value.trim().to_string();
        self.entries.insert(key, alloc::vec![trimmed]);
        Ok(())
    }

    /// Appends `value` to the list of values for `name`.
    pub fn append(&mut self, name: &str, value: &str) -> Result<(), HeadersError> {
        let key = self.check_mutation(name, Some(value))?;
        let trimmed = value.trim().to_string();
        self.entries.entry(key).or_default().push(trimmed);
        Ok(())
    }

    /// Removes all values for `name`.
    pub fn delete(&mut self, name: &str) -> Result<bool, HeadersError> {
        let key = self.check_mutation(name, None)?;
        Ok(self.entries.remove(&key).is_some())
    }

    /// Returns the combined header value (joined with `", "`) for `name`, case-insensitively.
    pub fn get(&self, name: &str) -> Option<String> {
        let key = name.to_ascii_lowercase();
        self.entries.get(&key).map(|vals| vals.join(", "))
    }

    /// Returns all raw values for `name`, case-insensitively.
    pub fn get_all(&self, name: &str) -> Option<&[String]> {
        let key = name.to_ascii_lowercase();
        self.entries.get(&key).map(|v| v.as_slice())
    }

    /// Returns `true` if `name` is present (case-insensitive).
    pub fn has(&self, name: &str) -> bool {
        self.entries.contains_key(&name.to_ascii_lowercase())
    }

    /// Returns the number of distinct header names stored.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no headers are stored.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterates over `(lowercase_name, joined_value)` pairs in sorted key order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, String)> {
        self.entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.join(", ")))
    }

    /// Returns sorted lowercase names of all headers that are NOT CORS-safelisted.
    pub fn non_safelisted_header_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, values) in &self.entries {
            let joined = values.join(", ");
            if !is_cors_safelisted_request_header(name, &joined) {
                out.push(name.clone());
            }
        }
        out
    }

    /// Returns `true` if sending these headers with `method` requires a CORS preflight
    /// `OPTIONS` request on a cross-origin fetch.
    pub fn requires_cors_preflight(&self, method: &str) -> bool {
        if !is_cors_safelisted_method(method) {
            return true;
        }
        !self.non_safelisted_header_names().is_empty()
    }
}

// ---------------------------------------------------------------------------
// AbortController & AbortSignal
// ---------------------------------------------------------------------------

/// Handle identifying a registered abort listener on an [`AbortSignal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AbortListenerId(pub u64);

struct AbortState {
    aborted: bool,
    reason: Option<String>,
    next_id: u64,
    listeners: Vec<(AbortListenerId, Box<dyn FnMut(&str)>)>,
    children: Vec<AbortSignal>,
}

impl AbortState {
    fn new() -> Self {
        Self {
            aborted: false,
            reason: None,
            next_id: 1,
            listeners: Vec::new(),
            children: Vec::new(),
        }
    }
}

/// Read-only cancellation signal linked to an [`AbortController`].
#[derive(Clone)]
pub struct AbortSignal {
    state: Rc<RefCell<AbortState>>,
}

impl fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = self.state.borrow();
        f.debug_struct("AbortSignal")
            .field("aborted", &st.aborted)
            .field("reason", &st.reason)
            .field("listeners", &st.listeners.len())
            .finish()
    }
}

impl AbortSignal {
    /// Creates an [`AbortSignal`] that is already aborted with `reason`.
    pub fn already_aborted(reason: &str) -> Self {
        let mut st = AbortState::new();
        st.aborted = true;
        st.reason = Some(String::from(reason));
        Self {
            state: Rc::new(RefCell::new(st)),
        }
    }

    /// Creates a composite [`AbortSignal`] that aborts as soon as any input signal aborts,
    /// propagating the first aborted signal's reason (WHATWG `AbortSignal.any()`).
    pub fn any(signals: &[AbortSignal]) -> Self {
        for sig in signals {
            if let Some(reason) = sig.reason() {
                return Self::already_aborted(&reason);
            }
        }
        let composite = Self {
            state: Rc::new(RefCell::new(AbortState::new())),
        };
        for sig in signals {
            sig.state.borrow_mut().children.push(composite.clone());
        }
        composite
    }

    /// Returns `true` if this signal has been aborted.
    pub fn aborted(&self) -> bool {
        self.state.borrow().aborted
    }

    /// Returns the abort reason if aborted, or `None` otherwise.
    pub fn reason(&self) -> Option<String> {
        self.state.borrow().reason.clone()
    }

    /// Returns `Err(FetchApiError::Aborted(reason))` if aborted, otherwise `Ok(())`.
    pub fn throw_if_aborted(&self) -> Result<(), FetchApiError> {
        if let Some(reason) = self.reason() {
            Err(FetchApiError::Aborted(reason))
        } else {
            Ok(())
        }
    }

    /// Registers a listener invoked with the abort reason when the signal transitions to aborted.
    pub fn add_listener<F>(&self, callback: F) -> AbortListenerId
    where
        F: FnMut(&str) + 'static,
    {
        let mut st = self.state.borrow_mut();
        let id = AbortListenerId(st.next_id);
        st.next_id += 1;
        st.listeners.push((id, Box::new(callback)));
        id
    }

    /// Unregisters a previously registered listener. Returns `true` if it was present.
    pub fn remove_listener(&self, id: AbortListenerId) -> bool {
        let mut st = self.state.borrow_mut();
        if let Some(pos) = st.listeners.iter().position(|(lid, _)| *lid == id) {
            let _ = st.listeners.remove(pos);
            true
        } else {
            false
        }
    }

    /// Returns the number of currently registered listeners.
    pub fn listener_count(&self) -> usize {
        self.state.borrow().listeners.len()
    }

    fn trigger_abort(&self, reason: &str) {
        let (mut listeners, children) = {
            let mut st = self.state.borrow_mut();
            if st.aborted {
                return;
            }
            st.aborted = true;
            st.reason = Some(String::from(reason));
            let listeners = core::mem::take(&mut st.listeners);
            let children = core::mem::take(&mut st.children);
            (listeners, children)
        };
        for (_, mut cb) in listeners.drain(..) {
            cb(reason);
        }
        for child in children {
            child.trigger_abort(reason);
        }
    }
}

/// Controller that owns and triggers an [`AbortSignal`].
#[derive(Debug)]
pub struct AbortController {
    signal: AbortSignal,
}

impl Default for AbortController {
    fn default() -> Self {
        Self::new()
    }
}

impl AbortController {
    /// Creates a new un-aborted [`AbortController`].
    pub fn new() -> Self {
        Self {
            signal: AbortSignal {
                state: Rc::new(RefCell::new(AbortState::new())),
            },
        }
    }

    /// Returns a cloned handle to this controller's [`AbortSignal`].
    pub fn signal(&self) -> AbortSignal {
        self.signal.clone()
    }

    /// Returns `true` if this controller has already been aborted.
    pub fn is_aborted(&self) -> bool {
        self.signal.aborted()
    }

    /// Aborts the associated [`AbortSignal`], propagating `reason` (default `"AbortError"`)
    /// to all registered listeners and composite child signals. Subsequent calls are no-ops.
    pub fn abort(&self, reason: Option<&str>) {
        let effective = reason.unwrap_or("AbortError");
        self.signal.trigger_abort(effective);
    }
}

// ---------------------------------------------------------------------------
// WHATWG ReadableStream & WritableStream with Bounded Backpressure
// ---------------------------------------------------------------------------

/// Lifecycle state of a stream queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamState {
    Open,
    Closed,
    Errored(String),
}

/// Errors produced by [`StreamQueue`], [`ReadableStream`], and [`WritableStream`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamError {
    BackpressureFull {
        queued_bytes: usize,
        high_water_mark: usize,
    },
    Closed,
    Errored(String),
    Aborted(String),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StreamError::BackpressureFull {
                queued_bytes,
                high_water_mark,
            } => write!(
                f,
                "stream backpressure full ({queued_bytes}/{high_water_mark} bytes)"
            ),
            StreamError::Closed => write!(f, "stream is closed"),
            StreamError::Errored(msg) => write!(f, "stream errored: {msg}"),
            StreamError::Aborted(reason) => write!(f, "stream aborted: {reason}"),
        }
    }
}

/// Bounded high-water-mark byte queue providing WHATWG Streams backpressure semantics.
#[derive(Clone, Debug)]
pub struct StreamQueue {
    chunks: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    high_water_mark: usize,
    state: StreamState,
}

impl StreamQueue {
    /// Creates an open [`StreamQueue`] with the given byte `high_water_mark`.
    pub fn new(high_water_mark: usize) -> Self {
        Self {
            chunks: VecDeque::new(),
            queued_bytes: 0,
            high_water_mark,
            state: StreamState::Open,
        }
    }

    /// Returns the configured byte high-water mark.
    #[inline]
    pub const fn high_water_mark(&self) -> usize {
        self.high_water_mark
    }

    /// Returns the total bytes currently buffered in the queue.
    #[inline]
    pub const fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }

    /// Returns the number of buffered chunks.
    #[inline]
    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    /// Returns `true` if there are no buffered chunks.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Returns the current [`StreamState`].
    #[inline]
    pub fn state(&self) -> &StreamState {
        &self.state
    }

    /// Returns the WHATWG `desiredSize`:
    /// - `Some(high_water_mark - queued_bytes)` while `Open`
    /// - `Some(0)` when `Closed`
    /// - `None` when `Errored`
    pub fn desired_size(&self) -> Option<isize> {
        match self.state {
            StreamState::Open => Some(self.high_water_mark as isize - self.queued_bytes as isize),
            StreamState::Closed => Some(0),
            StreamState::Errored(_) => None,
        }
    }

    /// Returns `true` if the queue is at or above its high-water mark (or no longer open).
    pub fn is_backpressured(&self) -> bool {
        self.desired_size().map_or(true, |d| d <= 0)
    }

    /// Enqueues `chunk` if the queue is open and within its bounded `high_water_mark`.
    pub fn enqueue(&mut self, chunk: Vec<u8>) -> Result<(), StreamError> {
        match &self.state {
            StreamState::Open => {}
            StreamState::Closed => return Err(StreamError::Closed),
            StreamState::Errored(msg) => return Err(StreamError::Errored(msg.clone())),
        }
        let next_bytes = self.queued_bytes.saturating_add(chunk.len());
        if self.queued_bytes >= self.high_water_mark
            || (!chunk.is_empty() && next_bytes > self.high_water_mark)
        {
            return Err(StreamError::BackpressureFull {
                queued_bytes: self.queued_bytes,
                high_water_mark: self.high_water_mark,
            });
        }
        self.queued_bytes = next_bytes;
        self.chunks.push_back(chunk);
        Ok(())
    }

    /// Dequeues the next chunk.
    ///
    /// - Returns `Ok(Some(chunk))` if a chunk is buffered.
    /// - Returns `Ok(None)` if empty and `Open` or `Closed`.
    /// - Returns `Err(StreamError::Errored(..))` if empty and `Errored`.
    pub fn dequeue(&mut self) -> Result<Option<Vec<u8>>, StreamError> {
        if let Some(chunk) = self.chunks.pop_front() {
            self.queued_bytes = self.queued_bytes.saturating_sub(chunk.len());
            return Ok(Some(chunk));
        }
        match &self.state {
            StreamState::Open | StreamState::Closed => Ok(None),
            StreamState::Errored(msg) => Err(StreamError::Errored(msg.clone())),
        }
    }

    /// Transitions an `Open` queue to `Closed`. Buffered chunks remain readable.
    pub fn close(&mut self) {
        if matches!(self.state, StreamState::Open) {
            self.state = StreamState::Closed;
        }
    }

    /// Transitions the queue to `Errored(reason)` and discards buffered chunks.
    pub fn error(&mut self, reason: impl Into<String>) {
        if matches!(self.state, StreamState::Open) {
            self.chunks.clear();
            self.queued_bytes = 0;
            self.state = StreamState::Errored(reason.into());
        }
    }
}

#[derive(Debug)]
struct ReadableInner {
    queue: StreamQueue,
    branches: Vec<Rc<RefCell<ReadableInner>>>,
}

impl ReadableInner {
    fn new(high_water_mark: usize) -> Self {
        Self {
            queue: StreamQueue::new(high_water_mark),
            branches: Vec::new(),
        }
    }

    fn enqueue(&mut self, chunk: Vec<u8>) -> Result<(), StreamError> {
        if !self.branches.is_empty() {
            // Check capacity on all branches before mutating so fanout is atomic.
            for br in &self.branches {
                let b = br.borrow();
                match b.queue.state() {
                    StreamState::Open => {
                        let next = b.queue.queued_bytes().saturating_add(chunk.len());
                        if b.queue.queued_bytes() >= b.queue.high_water_mark()
                            || (!chunk.is_empty() && next > b.queue.high_water_mark())
                        {
                            return Err(StreamError::BackpressureFull {
                                queued_bytes: b.queue.queued_bytes(),
                                high_water_mark: b.queue.high_water_mark(),
                            });
                        }
                    }
                    StreamState::Closed => return Err(StreamError::Closed),
                    StreamState::Errored(msg) => return Err(StreamError::Errored(msg.clone())),
                }
            }
            for br in &self.branches {
                br.borrow_mut().enqueue(chunk.clone())?;
            }
            Ok(())
        } else {
            self.queue.enqueue(chunk)
        }
    }

    fn close(&mut self) {
        self.queue.close();
        for br in &self.branches {
            br.borrow_mut().close();
        }
    }

    fn error(&mut self, reason: &str) {
        self.queue.error(reason);
        for br in &self.branches {
            br.borrow_mut().error(reason);
        }
    }
}

/// Producer-side controller for pushing chunks into a [`ReadableStream`], including
/// across live [`ReadableStream::tee`] branches.
#[derive(Clone, Debug)]
pub struct ReadableStreamController {
    inner: Rc<RefCell<ReadableInner>>,
}

impl ReadableStreamController {
    /// Enqueues a chunk into the stream (or all tee'd branches), respecting backpressure.
    pub fn enqueue(&self, chunk: Vec<u8>) -> Result<(), StreamError> {
        self.inner.borrow_mut().enqueue(chunk)
    }

    /// Closes the stream (and any tee'd branches).
    pub fn close(&self) {
        self.inner.borrow_mut().close();
    }

    /// Errors the stream (and any tee'd branches) with `reason`.
    pub fn error(&self, reason: &str) {
        self.inner.borrow_mut().error(reason);
    }

    /// Returns the current `desiredSize` (minimum across branches if tee'd).
    pub fn desired_size(&self) -> Option<isize> {
        let inner = self.inner.borrow();
        if inner.branches.is_empty() {
            inner.queue.desired_size()
        } else {
            let mut min_desired: Option<isize> = None;
            for br in &inner.branches {
                let d = br.borrow().queue.desired_size()?;
                min_desired = Some(min_desired.map_or(d, |cur| cur.min(d)));
            }
            min_desired
        }
    }
}

/// WHATWG-style byte-chunk [`ReadableStream`] with bounded high-water-mark backpressure,
/// `tee()` dual-branch splitting, and `pipe_through` transforms.
#[derive(Debug)]
pub struct ReadableStream {
    inner: Rc<RefCell<ReadableInner>>,
}

impl ReadableStream {
    /// Creates an open [`ReadableStream`] with the specified byte `high_water_mark`.
    pub fn new(high_water_mark: usize) -> Self {
        Self {
            inner: Rc::new(RefCell::new(ReadableInner::new(high_water_mark))),
        }
    }

    /// Creates a [`ReadableStream`] paired with a [`ReadableStreamController`] for producer-driven
    /// feeding (including live fanout after [`Self::tee`]).
    pub fn with_controller(high_water_mark: usize) -> (Self, ReadableStreamController) {
        let inner = Rc::new(RefCell::new(ReadableInner::new(high_water_mark)));
        (
            Self {
                inner: Rc::clone(&inner),
            },
            ReadableStreamController { inner },
        )
    }

    /// Creates a closed [`ReadableStream`] pre-populated with `bytes` (if non-empty).
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let hwm = bytes.len().max(DEFAULT_HIGH_WATER_MARK);
        let mut s = Self::new(hwm);
        if !bytes.is_empty() {
            let _ = s.enqueue(bytes);
        }
        s.close();
        s
    }

    /// Enqueues a chunk directly into this stream.
    pub fn enqueue(&mut self, chunk: Vec<u8>) -> Result<(), StreamError> {
        self.inner.borrow_mut().enqueue(chunk)
    }

    /// Closes the stream.
    pub fn close(&mut self) {
        self.inner.borrow_mut().close();
    }

    /// Errors the stream with `reason`.
    pub fn error(&mut self, reason: &str) {
        self.inner.borrow_mut().error(reason);
    }

    /// Reads the next chunk from the stream.
    pub fn read(&mut self) -> Result<Option<Vec<u8>>, StreamError> {
        self.inner.borrow_mut().queue.dequeue()
    }

    /// Reads the next chunk, aborting immediately if `signal` is aborted.
    pub fn read_with_signal(
        &mut self,
        signal: &AbortSignal,
    ) -> Result<Option<Vec<u8>>, StreamError> {
        if let Some(reason) = signal.reason() {
            return Err(StreamError::Aborted(reason));
        }
        self.read()
    }

    /// Returns the remaining desired bytes before hitting the high-water mark.
    pub fn desired_size(&self) -> Option<isize> {
        self.inner.borrow().queue.desired_size()
    }

    /// Returns `true` if the stream is currently backpressured.
    pub fn is_backpressured(&self) -> bool {
        self.inner.borrow().queue.is_backpressured()
    }

    /// Returns the number of bytes currently queued.
    pub fn queued_bytes(&self) -> usize {
        self.inner.borrow().queue.queued_bytes()
    }

    /// Returns the configured high-water mark.
    pub fn high_water_mark(&self) -> usize {
        self.inner.borrow().queue.high_water_mark()
    }

    /// Returns `true` if the stream is closed and all buffered chunks have been drained.
    pub fn is_done(&self) -> bool {
        let inner = self.inner.borrow();
        matches!(inner.queue.state(), StreamState::Closed) && inner.queue.is_empty()
    }

    /// Splits this [`ReadableStream`] into two independent branches that each receive
    /// every buffered chunk as well as any future chunks pushed via its [`ReadableStreamController`].
    pub fn tee(self) -> (ReadableStream, ReadableStream) {
        let mut inner = self.inner.borrow_mut();
        let hwm = inner.queue.high_water_mark();
        let mut b1 = ReadableInner::new(hwm);
        let mut b2 = ReadableInner::new(hwm);

        // Clone already-buffered chunks into both branches.
        while let Ok(Some(chunk)) = inner.queue.dequeue() {
            let _ = b1.queue.enqueue(chunk.clone());
            let _ = b2.queue.enqueue(chunk);
        }

        // Propagate terminal state if already closed/errored.
        match inner.queue.state().clone() {
            StreamState::Open => {}
            StreamState::Closed => {
                b1.queue.close();
                b2.queue.close();
            }
            StreamState::Errored(msg) => {
                b1.queue.error(msg.clone());
                b2.queue.error(msg);
            }
        }

        let rc1 = Rc::new(RefCell::new(b1));
        let rc2 = Rc::new(RefCell::new(b2));
        inner.branches.push(Rc::clone(&rc1));
        inner.branches.push(Rc::clone(&rc2));

        (ReadableStream { inner: rc1 }, ReadableStream { inner: rc2 })
    }

    /// Transforms every chunk currently in `self` through `transform`, producing a new
    /// [`ReadableStream`] with `output_high_water_mark`.
    pub fn pipe_through<F>(
        mut self,
        output_high_water_mark: usize,
        mut transform: F,
    ) -> Result<ReadableStream, StreamError>
    where
        F: FnMut(&[u8]) -> Result<Vec<u8>, StreamError>,
    {
        let mut out = ReadableStream::new(output_high_water_mark);
        loop {
            match self.read() {
                Ok(Some(chunk)) => {
                    let transformed = transform(&chunk)?;
                    out.enqueue(transformed)?;
                }
                Ok(None) => break,
                Err(e) => {
                    if let StreamError::Errored(ref msg) = e {
                        out.error(msg);
                    }
                    return Err(e);
                }
            }
        }
        if matches!(self.inner.borrow().queue.state(), StreamState::Closed) {
            out.close();
        }
        Ok(out)
    }

    /// Pipes buffered chunks from `self` into `dest`, stopping if `signal` aborts or
    /// `dest` applies backpressure. Returns total bytes transferred.
    pub fn pipe_to(
        &mut self,
        dest: &mut WritableStream,
        signal: Option<&AbortSignal>,
    ) -> Result<usize, StreamError> {
        let mut total = 0usize;
        loop {
            if let Some(sig) = signal {
                if let Some(reason) = sig.reason() {
                    dest.abort(&reason);
                    return Err(StreamError::Aborted(reason));
                }
            }
            match self.read()? {
                Some(chunk) => {
                    let len = chunk.len();
                    dest.write(chunk)?;
                    total += len;
                }
                None => break,
            }
        }
        if matches!(self.inner.borrow().queue.state(), StreamState::Closed) {
            dest.close();
        }
        Ok(total)
    }

    /// Drains all currently buffered chunks into a contiguous `Vec<u8>`.
    pub fn collect_bytes(&mut self) -> Result<Vec<u8>, StreamError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.read()? {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

/// WHATWG-style [`WritableStream`] with bounded high-water-mark backpressure.
#[derive(Clone, Debug)]
pub struct WritableStream {
    queue: StreamQueue,
}

impl WritableStream {
    /// Creates an open [`WritableStream`] with the given byte `high_water_mark`.
    pub fn new(high_water_mark: usize) -> Self {
        Self {
            queue: StreamQueue::new(high_water_mark),
        }
    }

    /// Writes a chunk into the bounded queue, returning [`StreamError::BackpressureFull`]
    /// if the high-water mark would be exceeded.
    pub fn write(&mut self, chunk: Vec<u8>) -> Result<(), StreamError> {
        self.queue.enqueue(chunk)
    }

    /// Writes a chunk, checking `signal` first.
    pub fn write_with_signal(
        &mut self,
        chunk: Vec<u8>,
        signal: &AbortSignal,
    ) -> Result<(), StreamError> {
        if let Some(reason) = signal.reason() {
            self.abort(&reason);
            return Err(StreamError::Aborted(reason));
        }
        self.write(chunk)
    }

    /// Drains the next chunk from the sink side to relieve backpressure.
    pub fn drain_chunk(&mut self) -> Result<Option<Vec<u8>>, StreamError> {
        self.queue.dequeue()
    }

    /// Drains all buffered chunks into a single `Vec<u8>`.
    pub fn drain_all(&mut self) -> Result<Vec<u8>, StreamError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.queue.dequeue()? {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// Closes the writable stream.
    pub fn close(&mut self) {
        self.queue.close();
    }

    /// Aborts/errors the writable stream with `reason`.
    pub fn abort(&mut self, reason: &str) {
        self.queue.error(reason);
    }

    /// Returns the remaining desired bytes before backpressure triggers.
    pub fn desired_size(&self) -> Option<isize> {
        self.queue.desired_size()
    }

    /// Returns `true` if the stream is currently backpressured.
    pub fn is_backpressured(&self) -> bool {
        self.queue.is_backpressured()
    }

    /// Returns the total bytes currently queued.
    #[inline]
    pub const fn queued_bytes(&self) -> usize {
        self.queue.queued_bytes()
    }

    /// Returns the current [`StreamState`].
    #[inline]
    pub fn state(&self) -> &StreamState {
        self.queue.state()
    }
}

// ---------------------------------------------------------------------------
// W3C Fetch Request & Response
// ---------------------------------------------------------------------------

/// Redirect handling policy (WHATWG Fetch `RequestRedirect`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RedirectMode {
    #[default]
    Follow,
    Error,
    Manual,
}

/// CORS request mode (WHATWG Fetch `RequestMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CorsMode {
    #[default]
    Cors,
    NoCors,
    SameOrigin,
}

/// Credentials policy (WHATWG Fetch `RequestCredentials`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CredentialsMode {
    Omit,
    #[default]
    SameOrigin,
    Include,
}

/// Response type classification (WHATWG Fetch `ResponseType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResponseType {
    Basic,
    Cors,
    #[default]
    Default,
    Error,
    Opaque,
    OpaqueRedirect,
}

/// Outcome of evaluating a redirect status under a [`RedirectMode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedirectAction {
    /// Not a redirect response; return it directly.
    None,
    /// Follow the redirect to `location` with the possibly rewritten HTTP method (303 -> GET).
    Follow { location: String, method: String },
    /// Return an opaque-redirect response ([`RedirectMode::Manual`]).
    OpaqueRedirect,
}

/// Errors produced by [`FetchRequest`] and [`FetchResponse`] validation/execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchApiError {
    Aborted(String),
    CorsBlocked(String),
    SameOriginViolation {
        request_origin: String,
        target_origin: String,
    },
    RedirectDisallowed(String),
    TooManyRedirects {
        limit: usize,
    },
    InvalidMethod(String),
    ForbiddenMethod(String),
    BodyNotAllowedForMethod(String),
    Header(HeadersError),
    Stream(StreamError),
}

impl From<HeadersError> for FetchApiError {
    fn from(e: HeadersError) -> Self {
        FetchApiError::Header(e)
    }
}

impl From<StreamError> for FetchApiError {
    fn from(e: StreamError) -> Self {
        FetchApiError::Stream(e)
    }
}

impl fmt::Display for FetchApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchApiError::Aborted(r) => write!(f, "fetch aborted: {r}"),
            FetchApiError::CorsBlocked(r) => write!(f, "CORS blocked: {r}"),
            FetchApiError::SameOriginViolation {
                request_origin,
                target_origin,
            } => write!(
                f,
                "same-origin violation: {request_origin} cannot fetch {target_origin}"
            ),
            FetchApiError::RedirectDisallowed(loc) => write!(f, "redirect disallowed: {loc}"),
            FetchApiError::TooManyRedirects { limit } => {
                write!(f, "too many redirects (limit {limit})")
            }
            FetchApiError::InvalidMethod(m) => write!(f, "invalid HTTP method: {m}"),
            FetchApiError::ForbiddenMethod(m) => write!(f, "forbidden HTTP method: {m}"),
            FetchApiError::BodyNotAllowedForMethod(m) => {
                write!(f, "request body not allowed for method {m}")
            }
            FetchApiError::Header(e) => write!(f, "{e}"),
            FetchApiError::Stream(e) => write!(f, "{e}"),
        }
    }
}

/// Extracts a normalized `scheme://host[:port]` origin from an absolute URL.
pub fn parse_url_origin(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let scheme_end = trimmed.find("://")?;
    let scheme = trimmed[..scheme_end].to_ascii_lowercase();
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
    {
        return None;
    }
    let rest = &trimmed[scheme_end + 3..];
    let authority_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = rest[..authority_end].to_ascii_lowercase();
    if authority.is_empty() {
        return None;
    }
    // Strip default ports for http (80) and https (443) for canonical origin comparison.
    let canonical_auth = if scheme == "http" {
        authority.strip_suffix(":80").unwrap_or(&authority)
    } else if scheme == "https" {
        authority.strip_suffix(":443").unwrap_or(&authority)
    } else {
        &authority
    };
    let mut out = String::with_capacity(scheme.len() + 3 + canonical_auth.len());
    out.push_str(&scheme);
    out.push_str("://");
    out.push_str(canonical_auth);
    Some(out)
}

/// W3C Fetch API Request object.
#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Headers,
    pub body: Option<Vec<u8>>,
    pub mode: CorsMode,
    pub redirect: RedirectMode,
    pub credentials: CredentialsMode,
    pub origin: Option<String>,
    pub signal: Option<AbortSignal>,
}

impl FetchRequest {
    /// Creates a new [`FetchRequest`], validating the HTTP method and applying [`HeaderGuard::Request`].
    pub fn new(method: &str, url: impl Into<String>) -> Result<Self, FetchApiError> {
        if !is_valid_header_name(method) {
            return Err(FetchApiError::InvalidMethod(String::from(method)));
        }
        if is_forbidden_method(method) {
            return Err(FetchApiError::ForbiddenMethod(String::from(method)));
        }
        let upper = method.to_ascii_uppercase();
        let normalized = match upper.as_str() {
            "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT" => upper,
            _ => String::from(method),
        };
        Ok(Self {
            url: url.into(),
            method: normalized,
            headers: Headers::with_guard(HeaderGuard::Request),
            body: None,
            mode: CorsMode::Cors,
            redirect: RedirectMode::Follow,
            credentials: CredentialsMode::SameOrigin,
            origin: None,
            signal: None,
        })
    }

    /// Convenience constructor for a `GET` request.
    pub fn get(url: impl Into<String>) -> Self {
        Self::new("GET", url).expect("GET is a valid method")
    }

    /// Convenience constructor for a `POST` request with a byte body.
    pub fn post(url: impl Into<String>, body: Vec<u8>) -> Self {
        let mut req = Self::new("POST", url).expect("POST is a valid method");
        req.body = Some(body);
        req
    }

    /// Sets [`CorsMode`] and updates the header guard accordingly (`NoCors` -> `RequestNoCors`).
    pub fn with_mode(mut self, mode: CorsMode) -> Self {
        self.mode = mode;
        match mode {
            CorsMode::NoCors => self.headers.set_guard(HeaderGuard::RequestNoCors),
            CorsMode::Cors | CorsMode::SameOrigin => self.headers.set_guard(HeaderGuard::Request),
        }
        self
    }

    /// Sets [`RedirectMode`].
    pub fn with_redirect(mut self, redirect: RedirectMode) -> Self {
        self.redirect = redirect;
        self
    }

    /// Sets [`CredentialsMode`].
    pub fn with_credentials(mut self, credentials: CredentialsMode) -> Self {
        self.credentials = credentials;
        self
    }

    /// Sets the caller's origin (e.g., `"https://app.example"`).
    pub fn with_origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = Some(origin.into());
        self
    }

    /// Attaches an [`AbortSignal`] to this request.
    pub fn with_signal(mut self, signal: AbortSignal) -> Self {
        self.signal = Some(signal);
        self
    }

    /// Sets a request header, enforcing the active [`HeaderGuard`].
    pub fn with_header(mut self, name: &str, value: &str) -> Result<Self, FetchApiError> {
        self.headers.set(name, value)?;
        Ok(self)
    }

    /// Returns `true` if `self.origin` is set and differs from `self.url`'s origin.
    pub fn is_cross_origin(&self) -> bool {
        let Some(ref caller_origin) = self.origin else {
            return false;
        };
        let Some(caller_norm) = parse_url_origin(caller_origin) else {
            return true;
        };
        let Some(target_norm) = parse_url_origin(&self.url) else {
            return false;
        };
        caller_norm != target_norm
    }

    /// Returns `true` if this request requires a CORS preflight `OPTIONS` exchange.
    pub fn requires_preflight(&self) -> bool {
        self.mode == CorsMode::Cors
            && self.is_cross_origin()
            && self.headers.requires_cors_preflight(&self.method)
    }

    /// Builds the corresponding CORS preflight `OPTIONS` request if [`Self::requires_preflight`]
    /// is `true`.
    pub fn build_preflight_request(&self) -> Option<FetchRequest> {
        if !self.requires_preflight() {
            return None;
        }
        let mut headers = Headers::with_guard(HeaderGuard::None);
        if let Some(ref origin) = self.origin {
            let _ = headers.set("Origin", origin);
        }
        let _ = headers.set("Access-Control-Request-Method", &self.method);
        let non_safe = self.headers.non_safelisted_header_names();
        if !non_safe.is_empty() {
            let _ = headers.set("Access-Control-Request-Headers", &non_safe.join(", "));
        }
        Some(FetchRequest {
            url: self.url.clone(),
            method: String::from("OPTIONS"),
            headers,
            body: None,
            mode: CorsMode::Cors,
            redirect: RedirectMode::Error,
            credentials: CredentialsMode::Omit,
            origin: self.origin.clone(),
            signal: self.signal.clone(),
        })
    }

    /// Performs pre-flight validation before dispatching the request:
    /// - Checks attached [`AbortSignal`].
    /// - Rejects request body on `GET`/`HEAD`.
    /// - Enforces [`CorsMode::SameOrigin`] and [`CorsMode::NoCors`] method restrictions.
    pub fn validate_before_send(&self) -> Result<(), FetchApiError> {
        if let Some(ref sig) = self.signal {
            sig.throw_if_aborted()?;
        }
        if matches!(self.method.as_str(), "GET" | "HEAD") && self.body.is_some() {
            return Err(FetchApiError::BodyNotAllowedForMethod(self.method.clone()));
        }
        match self.mode {
            CorsMode::SameOrigin => {
                if self.is_cross_origin() {
                    return Err(FetchApiError::SameOriginViolation {
                        request_origin: self.origin.clone().unwrap_or_default(),
                        target_origin: parse_url_origin(&self.url).unwrap_or_default(),
                    });
                }
            }
            CorsMode::NoCors => {
                if !is_cors_safelisted_method(&self.method) {
                    return Err(FetchApiError::CorsBlocked(alloc::format!(
                        "method {} not allowed in no-cors mode",
                        self.method
                    )));
                }
            }
            CorsMode::Cors => {}
        }
        Ok(())
    }
}

/// W3C Fetch API Response object backed by a [`ReadableStream`] body.
#[derive(Debug)]
pub struct FetchResponse {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Headers,
    pub body: ReadableStream,
    pub response_type: ResponseType,
    pub redirected: bool,
}

impl FetchResponse {
    /// Creates a response with an inline byte body wrapped in a [`ReadableStream`].
    pub fn new(url: impl Into<String>, status: u16, headers: Headers, body: Vec<u8>) -> Self {
        Self {
            url: url.into(),
            status,
            status_text: default_status_text(status).to_string(),
            headers,
            body: ReadableStream::from_bytes(body),
            response_type: ResponseType::Default,
            redirected: false,
        }
    }

    /// Creates a response backed by an existing [`ReadableStream`].
    pub fn from_stream(
        url: impl Into<String>,
        status: u16,
        headers: Headers,
        body: ReadableStream,
    ) -> Self {
        Self {
            url: url.into(),
            status,
            status_text: default_status_text(status).to_string(),
            headers,
            body,
            response_type: ResponseType::Default,
            redirected: false,
        }
    }

    /// Creates an opaque filtered response (for `no-cors` cross-origin responses).
    pub fn opaque(url: impl Into<String>) -> Self {
        let mut headers = Headers::with_guard(HeaderGuard::Immutable);
        headers.set_guard(HeaderGuard::Immutable);
        Self {
            url: url.into(),
            status: 0,
            status_text: String::new(),
            headers,
            body: ReadableStream::from_bytes(Vec::new()),
            response_type: ResponseType::Opaque,
            redirected: false,
        }
    }

    /// Creates an opaque-redirect response (for [`RedirectMode::Manual`]).
    pub fn opaque_redirect(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            status: 0,
            status_text: String::new(),
            headers: Headers::with_guard(HeaderGuard::Immutable),
            body: ReadableStream::from_bytes(Vec::new()),
            response_type: ResponseType::OpaqueRedirect,
            redirected: false,
        }
    }

    /// Returns `true` if status is in `200..=299`.
    #[inline]
    pub const fn ok(&self) -> bool {
        self.status >= 200 && self.status <= 299
    }

    /// Returns `true` if status is a Fetch redirect status (`301`, `302`, `303`, `307`, `308`).
    #[inline]
    pub const fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }

    /// Returns the `Location` header value if present.
    pub fn redirect_location(&self) -> Option<String> {
        self.headers.get("location")
    }

    /// Evaluates CORS response headers (`Access-Control-Allow-Origin` and
    /// `Access-Control-Allow-Credentials`) for a cross-origin request from `request_origin`.
    pub fn validate_cors(
        &self,
        request_origin: &str,
        credentials: CredentialsMode,
    ) -> Result<(), FetchApiError> {
        let allow_origin = self.headers.get("access-control-allow-origin").ok_or_else(|| {
            FetchApiError::CorsBlocked(String::from("missing Access-Control-Allow-Origin"))
        })?;
        let trimmed = allow_origin.trim();
        let req_norm = parse_url_origin(request_origin).unwrap_or_else(|| request_origin.to_string());

        if credentials == CredentialsMode::Include {
            if trimmed == "*" {
                return Err(FetchApiError::CorsBlocked(String::from(
                    "wildcard Access-Control-Allow-Origin is disallowed with credentials=include",
                )));
            }
            let allow_creds = self
                .headers
                .get("access-control-allow-credentials")
                .map(|v| v.trim() == "true")
                .unwrap_or(false);
            if !allow_creds {
                return Err(FetchApiError::CorsBlocked(String::from(
                    "missing Access-Control-Allow-Credentials: true",
                )));
            }
            let allow_norm = parse_url_origin(trimmed).unwrap_or_else(|| trimmed.to_string());
            if allow_norm != req_norm {
                return Err(FetchApiError::CorsBlocked(alloc::format!(
                    "origin mismatch: allowed {trimmed}, requested {request_origin}"
                )));
            }
            Ok(())
        } else {
            if trimmed == "*" {
                return Ok(());
            }
            let allow_norm = parse_url_origin(trimmed).unwrap_or_else(|| trimmed.to_string());
            if allow_norm == req_norm {
                Ok(())
            } else {
                Err(FetchApiError::CorsBlocked(alloc::format!(
                    "origin mismatch: allowed {trimmed}, requested {request_origin}"
                )))
            }
        }
    }

    /// Evaluates how a redirect response should be handled under `mode`.
    pub fn evaluate_redirect(
        &self,
        request_method: &str,
        mode: RedirectMode,
        redirect_count: usize,
        max_redirects: usize,
    ) -> Result<RedirectAction, FetchApiError> {
        if !self.is_redirect() {
            return Ok(RedirectAction::None);
        }
        let Some(location) = self.redirect_location() else {
            return Ok(RedirectAction::None);
        };
        match mode {
            RedirectMode::Error => Err(FetchApiError::RedirectDisallowed(location)),
            RedirectMode::Manual => Ok(RedirectAction::OpaqueRedirect),
            RedirectMode::Follow => {
                if redirect_count >= max_redirects {
                    return Err(FetchApiError::TooManyRedirects {
                        limit: max_redirects,
                    });
                }
                let next_method = match self.status {
                    303 => String::from("GET"),
                    301 | 302 if request_method.eq_ignore_ascii_case("POST") => {
                        String::from("GET")
                    }
                    _ => String::from(request_method),
                };
                Ok(RedirectAction::Follow {
                    location,
                    method: next_method,
                })
            }
        }
    }

    /// Drains the response body stream into bytes.
    pub fn into_bytes(mut self) -> Result<Vec<u8>, StreamError> {
        self.body.collect_bytes()
    }

    /// Drains the response body stream and decodes it as UTF-8.
    pub fn into_text(self) -> Result<String, FetchApiError> {
        let bytes = self.into_bytes()?;
        String::from_utf8(bytes)
            .map_err(|_| FetchApiError::Stream(StreamError::Errored(String::from("invalid UTF-8"))))
    }
}

fn default_status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn headers_case_insensitive_and_forbidden_guards() {
        let mut req_headers = Headers::with_guard(HeaderGuard::Request);
        req_headers.set("Content-Type", "application/json").unwrap();
        req_headers.append("X-Custom", "a").unwrap();
        req_headers.append("x-custom", "b").unwrap();

        assert_eq!(
            req_headers.get("content-type").as_deref(),
            Some("application/json")
        );
        assert_eq!(req_headers.get("X-CUSTOM").as_deref(), Some("a, b"));
        assert!(req_headers.has("x-custom"));

        // Forbidden request headers must be rejected.
        assert_eq!(
            req_headers.set("Host", "evil.example"),
            Err(HeadersError::ForbiddenHeader(String::from("host")))
        );
        assert_eq!(
            req_headers.set("Cookie", "sid=123"),
            Err(HeadersError::ForbiddenHeader(String::from("cookie")))
        );
        assert_eq!(
            req_headers.set("Sec-Fetch-Mode", "cors"),
            Err(HeadersError::ForbiddenHeader(String::from("sec-fetch-mode")))
        );
        assert_eq!(
            req_headers.set("Proxy-Authorization", "Basic abc"),
            Err(HeadersError::ForbiddenHeader(String::from(
                "proxy-authorization"
            )))
        );

        // No-CORS guard rejects non-safelisted headers, allows safelisted ones.
        let mut nocors = Headers::with_guard(HeaderGuard::RequestNoCors);
        nocors.set("Accept-Language", "en-US, en;q=0.9").unwrap();
        nocors.set("Content-Type", "text/plain; charset=utf-8").unwrap();
        assert!(matches!(
            nocors.set("Content-Type", "application/json"),
            Err(HeadersError::ForbiddenHeader(_))
        ));
        assert!(matches!(
            nocors.set("Authorization", "Bearer tok"),
            Err(HeadersError::ForbiddenHeader(_))
        ));

        // Response guard blocks Set-Cookie.
        let mut resp_headers = Headers::with_guard(HeaderGuard::Response);
        assert!(matches!(
            resp_headers.set("Set-Cookie", "a=1"),
            Err(HeadersError::ForbiddenHeader(_))
        ));
        resp_headers.set("X-Trace", "42").unwrap();
        resp_headers.set_guard(HeaderGuard::Immutable);
        assert_eq!(
            resp_headers.set("X-Trace", "99"),
            Err(HeadersError::Immutable)
        );
    }

    #[test]
    fn cors_preflight_same_origin_and_redirect_modes() {
        // Simple cross-origin GET does not require preflight.
        let simple = FetchRequest::get("https://api.example/v1/data")
            .with_origin("https://app.example")
            .with_header("Accept", "application/json")
            .unwrap();
        assert!(simple.is_cross_origin());
        assert!(!simple.requires_preflight());
        assert!(simple.build_preflight_request().is_none());

        // Custom header triggers CORS preflight OPTIONS.
        let preflighted = FetchRequest::post("https://api.example/v1/items", b"{}".to_vec())
            .with_origin("https://app.example")
            .with_header("Content-Type", "application/json")
            .unwrap()
            .with_header("X-Api-Key", "secret")
            .unwrap();
        assert!(preflighted.requires_preflight());
        let opts = preflighted.build_preflight_request().unwrap();
        assert_eq!(opts.method, "OPTIONS");
        assert_eq!(
            opts.headers.get("access-control-request-method").as_deref(),
            Some("POST")
        );
        assert_eq!(
            opts.headers.get("access-control-request-headers").as_deref(),
            Some("content-type, x-api-key")
        );

        // SameOrigin mode blocks cross-origin requests.
        let same_origin = FetchRequest::get("https://other.example/secret")
            .with_origin("https://app.example")
            .with_mode(CorsMode::SameOrigin);
        assert!(matches!(
            same_origin.validate_before_send(),
            Err(FetchApiError::SameOriginViolation { .. })
        ));

        // CORS response validation with credentials=include rejects wildcard '*'.
        let mut h = Headers::new();
        h.set("Access-Control-Allow-Origin", "*").unwrap();
        h.set("Access-Control-Allow-Credentials", "true").unwrap();
        let resp = FetchResponse::new("https://api.example/v1", 200, h, b"ok".to_vec());
        assert!(resp
            .validate_cors("https://app.example", CredentialsMode::Omit)
            .is_ok());
        assert!(matches!(
            resp.validate_cors("https://app.example", CredentialsMode::Include),
            Err(FetchApiError::CorsBlocked(_))
        ));

        // Redirect modes: Follow, Error, Manual.
        let mut rh = Headers::new();
        rh.set("Location", "https://api.example/v2").unwrap();
        let redir = FetchResponse::new("https://api.example/v1", 303, rh, Vec::new());
        assert_eq!(
            redir
                .evaluate_redirect("POST", RedirectMode::Follow, 0, DEFAULT_MAX_REDIRECTS)
                .unwrap(),
            RedirectAction::Follow {
                location: String::from("https://api.example/v2"),
                method: String::from("GET"),
            }
        );
        assert!(matches!(
            redir.evaluate_redirect("POST", RedirectMode::Error, 0, DEFAULT_MAX_REDIRECTS),
            Err(FetchApiError::RedirectDisallowed(_))
        ));
        assert_eq!(
            redir
                .evaluate_redirect("POST", RedirectMode::Manual, 0, DEFAULT_MAX_REDIRECTS)
                .unwrap(),
            RedirectAction::OpaqueRedirect
        );
    }

    #[test]
    fn abort_controller_reason_propagation_and_listener_fanout() {
        let controller = AbortController::new();
        let signal = controller.signal();
        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

        let l1 = Rc::clone(&log);
        let id1 = signal.add_listener(move |reason| {
            l1.borrow_mut().push(alloc::format!("L1:{reason}"));
        });
        let l2 = Rc::clone(&log);
        let _id2 = signal.add_listener(move |reason| {
            l2.borrow_mut().push(alloc::format!("L2:{reason}"));
        });
        let l3 = Rc::clone(&log);
        let id3 = signal.add_listener(move |reason| {
            l3.borrow_mut().push(alloc::format!("L3:{reason}"));
        });
        assert!(signal.remove_listener(id3));
        assert_eq!(signal.listener_count(), 2);

        // Composite signal via AbortSignal::any.
        let other = AbortController::new();
        let combined = AbortSignal::any(&[signal.clone(), other.signal()]);
        let l_any = Rc::clone(&log);
        combined.add_listener(move |reason| {
            l_any.borrow_mut().push(alloc::format!("ANY:{reason}"));
        });

        let req = FetchRequest::get("https://example.com/slow").with_signal(signal.clone());
        assert!(req.validate_before_send().is_ok());

        controller.abort(Some("TimeoutError"));
        // Second abort is a no-op and preserves the first reason.
        controller.abort(Some("IgnoredSecondReason"));

        assert!(signal.aborted());
        assert_eq!(signal.reason().as_deref(), Some("TimeoutError"));
        assert!(combined.aborted());
        assert_eq!(combined.reason().as_deref(), Some("TimeoutError"));
        assert_eq!(
            *log.borrow(),
            vec![
                String::from("L1:TimeoutError"),
                String::from("L2:TimeoutError"),
                String::from("ANY:TimeoutError"),
            ]
        );
        assert_eq!(
            req.validate_before_send(),
            Err(FetchApiError::Aborted(String::from("TimeoutError")))
        );
        assert!(!signal.remove_listener(id1));
    }

    #[test]
    fn readable_and_writable_stream_backpressure_tee_and_pipe_through() {
        // Bounded high-water-mark backpressure queue.
        let mut q = StreamQueue::new(8);
        assert_eq!(q.desired_size(), Some(8));
        assert!(!q.is_backpressured());

        q.enqueue(b"abcd".to_vec()).unwrap();
        assert_eq!(q.desired_size(), Some(4));
        q.enqueue(b"efgh".to_vec()).unwrap();
        assert_eq!(q.desired_size(), Some(0));
        assert!(q.is_backpressured());

        // Pushing past high-water mark fails with BackpressureFull.
        assert_eq!(
            q.enqueue(b"i".to_vec()),
            Err(StreamError::BackpressureFull {
                queued_bytes: 8,
                high_water_mark: 8,
            })
        );

        // Draining relieves backpressure.
        assert_eq!(q.dequeue().unwrap(), Some(b"abcd".to_vec()));
        assert_eq!(q.desired_size(), Some(4));
        q.enqueue(b"ijkl".to_vec()).unwrap();
        assert_eq!(q.dequeue().unwrap(), Some(b"efgh".to_vec()));
        assert_eq!(q.dequeue().unwrap(), Some(b"ijkl".to_vec()));

        // ReadableStream::tee() splits both buffered and future controller chunks.
        let (stream, ctrl) = ReadableStream::with_controller(32);
        ctrl.enqueue(b"hello ".to_vec()).unwrap();
        let (mut b1, b2) = stream.tee();
        ctrl.enqueue(b"world".to_vec()).unwrap();
        ctrl.close();

        assert_eq!(b1.collect_bytes().unwrap(), b"hello world");
        assert!(b1.is_done());

        // pipe_through uppercase transform on branch 2, then pipe_to WritableStream.
        let mut upper = b2
            .pipe_through(32, |chunk| {
                Ok(chunk.iter().map(|b| b.to_ascii_uppercase()).collect())
            })
            .unwrap();
        let mut sink = WritableStream::new(32);
        let transferred = upper.pipe_to(&mut sink, None).unwrap();
        assert_eq!(transferred, 11);
        assert_eq!(sink.drain_all().unwrap(), b"HELLO WORLD");
        assert_eq!(sink.state(), &StreamState::Closed);

        // Aborted signal cancels pipe_to and aborts the destination WritableStream.
        let abort_ctrl = AbortController::new();
        abort_ctrl.abort(Some("UserCancelled"));
        let mut src = ReadableStream::from_bytes(b"payload".to_vec());
        let mut aborted_sink = WritableStream::new(32);
        assert_eq!(
            src.pipe_to(&mut aborted_sink, Some(&abort_ctrl.signal())),
            Err(StreamError::Aborted(String::from("UserCancelled")))
        );
        assert_eq!(
            aborted_sink.state(),
            &StreamState::Errored(String::from("UserCancelled"))
        );
    }
}
