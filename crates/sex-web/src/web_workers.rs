// SPDX-License-Identifier: GPL-3.0-only
//! Web Workers, SharedWorker, MessageChannel/MessagePort, and BroadcastChannel
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) for Kaleidoscope.
//!
//! Provides:
//! - **Transferable `ArrayBuffer` & Structured Message Envelope** ([`TransferableBuffer`],
//!   [`MessagePayload`], [`WorkerMessage`]): zero-copy ownership transfer via transfer lists
//!   that detaches the sender's buffer (`detached = true`) so subsequent reads or transfers
//!   fail with [`WorkerError::DetachedBuffer`].
//! - **Dedicated Workers & Pool** ([`WebWorker`], [`WorkerPool`]): same-origin script URL
//!   enforcement (cross-origin scripts fail with [`WorkerError::SecurityError`]), isolated
//!   worker IDs and mailboxes, `post_message`/`recv_message`, `terminate()` lifecycle, and
//!   configurable per-origin concurrency limits ([`MAX_WORKERS_PER_ORIGIN`]).
//! - **SharedWorker Registry** ([`SharedWorkerRegistry`]): deduplicates instances by
//!   `(origin, canonical_script_url, name)`, hands out entangled [`MessagePort`]s per
//!   browsing context, reference-counts active ports, and tears down cleanly when the last
//!   port closes.
//! - **MessageChannel & MessagePort** ([`MessageChannel`], [`MessagePort`]): entangled port
//!   pairs `(port1, port2)`, `start()`, `post_message()`, `recv()`, `close()`, and zero-copy
//!   port transferability across workers.
//! - **BroadcastChannel Hub** ([`BroadcastHub`]): strictly origin-scoped and
//!   channel-name-scoped fan-out delivery that never echoes to the sender's own handle and
//!   never leaks across origins.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::pku_tab_sandbox::SiteOrigin;

/// Default maximum concurrent dedicated workers permitted per origin.
pub const MAX_WORKERS_PER_ORIGIN: usize = 16;

static NEXT_PORT_ID: AtomicU64 = AtomicU64::new(1);

fn alloc_port_id() -> PortId {
    PortId(NEXT_PORT_ID.fetch_add(1, Ordering::Relaxed))
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors returned by Web Workers, MessageChannel, SharedWorker, and BroadcastChannel APIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerError {
    /// Attempted to read, mutate, or transfer an already-detached [`TransferableBuffer`].
    DetachedBuffer,
    /// Cross-origin worker script URL rejected by the same-origin policy.
    SecurityError {
        owner_origin: String,
        script_origin: String,
    },
    /// Malformed or unsupported worker script URL.
    InvalidUrl(String),
    /// Dedicated worker has been terminated and rejects further operations.
    Terminated,
    /// Worker ID was not found in the pool or registry.
    WorkerNotFound(u64),
    /// Origin reached its configured concurrent dedicated worker limit.
    WorkerLimitExceeded {
        origin: String,
        limit: usize,
    },
    /// [`MessagePort`] is closed or disentangled from its peer.
    PortClosed,
    /// Referenced [`PortId`] was not found on the shared worker.
    PortNotFound(u64),
    /// [`BroadcastChannelId`] handle is closed or unknown.
    ChannelClosed,
}

impl fmt::Display for WorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkerError::DetachedBuffer => write!(f, "ArrayBuffer is detached"),
            WorkerError::SecurityError {
                owner_origin,
                script_origin,
            } => write!(
                f,
                "SecurityError: cross-origin worker script '{script_origin}' blocked for origin '{owner_origin}'"
            ),
            WorkerError::InvalidUrl(u) => write!(f, "invalid worker script URL: {u}"),
            WorkerError::Terminated => write!(f, "worker has been terminated"),
            WorkerError::WorkerNotFound(id) => write!(f, "worker {id} not found"),
            WorkerError::WorkerLimitExceeded { origin, limit } => {
                write!(f, "origin '{origin}' exceeded max concurrent workers ({limit})")
            }
            WorkerError::PortClosed => write!(f, "MessagePort is closed or disentangled"),
            WorkerError::PortNotFound(id) => write!(f, "MessagePort {id} not found"),
            WorkerError::ChannelClosed => write!(f, "BroadcastChannel handle is closed"),
        }
    }
}

// ---------------------------------------------------------------------------
// Same-Origin Script URL Resolution
// ---------------------------------------------------------------------------

/// Resolves `script_url` against `owner_origin`, enforcing the same-origin policy.
///
/// Relative paths starting with `/` inherit `owner_origin`. Absolute URLs with a
/// `scheme://authority` must match `owner_origin` (scheme, host, and effective port)
/// or else [`WorkerError::SecurityError`] is returned.
///
/// Returns the canonicalized URL string (`scheme://host:port/path[?query]`) with any
/// `#fragment` stripped.
pub fn resolve_same_origin_script_url(
    owner_origin: &SiteOrigin,
    script_url: &str,
) -> Result<String, WorkerError> {
    let trimmed = script_url.trim();
    if trimmed.is_empty() {
        return Err(WorkerError::InvalidUrl(String::from(script_url)));
    }
    let no_frag = match trimmed.find('#') {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if no_frag.is_empty() {
        return Err(WorkerError::InvalidUrl(String::from(script_url)));
    }

    if no_frag.starts_with('/') && !no_frag.starts_with("//") {
        return Ok(format!("{}{}", owner_origin.canonical(), no_frag));
    }

    if let Some(sep) = no_frag.find("://") {
        let script_origin = SiteOrigin::parse(no_frag)
            .map_err(|_| WorkerError::InvalidUrl(String::from(script_url)))?;
        if script_origin != *owner_origin {
            return Err(WorkerError::SecurityError {
                owner_origin: owner_origin.canonical(),
                script_origin: script_origin.canonical(),
            });
        }
        let rest = &no_frag[sep + 3..];
        let path_part = match rest.find(|c| c == '/' || c == '?') {
            Some(idx) => {
                let tail = &rest[idx..];
                if tail.starts_with('/') {
                    String::from(tail)
                } else {
                    format!("/{tail}")
                }
            }
            None => String::from("/"),
        };
        Ok(format!("{}{}", script_origin.canonical(), path_part))
    } else {
        Err(WorkerError::InvalidUrl(String::from(script_url)))
    }
}

// ---------------------------------------------------------------------------
// Transferable ArrayBuffer & Structured Message Envelope
// ---------------------------------------------------------------------------

/// An `ArrayBuffer`-like byte buffer supporting zero-copy ownership transfer.
///
/// Once transferred via [`TransferableBuffer::transfer`] (or passed in a
/// [`WorkerMessage`] transfer list), `detached` becomes `true` and the underlying
/// heap allocation is moved without copying to the new owner. Subsequent reads,
/// mutations, or transfers on the detached sender handle return
/// `Err(WorkerError::DetachedBuffer)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferableBuffer {
    data: Vec<u8>,
    detached: bool,
}

impl TransferableBuffer {
    /// Creates an attached `TransferableBuffer` owning `data`.
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            detached: false,
        }
    }

    /// Creates a zero-filled attached `TransferableBuffer` of `byte_length` bytes.
    pub fn with_byte_length(byte_length: usize) -> Self {
        Self {
            data: vec![0u8; byte_length],
            detached: false,
        }
    }

    /// Returns `true` if this buffer has been detached by a transfer.
    #[inline]
    pub fn is_detached(&self) -> bool {
        self.detached
    }

    /// Returns the byte length (`0` if detached, matching ECMA-262 `ArrayBuffer.prototype.byteLength`).
    #[inline]
    pub fn byte_length(&self) -> usize {
        if self.detached {
            0
        } else {
            self.data.len()
        }
    }

    /// Borrows the underlying bytes, failing with [`WorkerError::DetachedBuffer`] if detached.
    pub fn as_bytes(&self) -> Result<&[u8], WorkerError> {
        if self.detached {
            Err(WorkerError::DetachedBuffer)
        } else {
            Ok(&self.data)
        }
    }

    /// Mutably borrows the underlying bytes, failing with [`WorkerError::DetachedBuffer`] if detached.
    pub fn as_bytes_mut(&mut self) -> Result<&mut [u8], WorkerError> {
        if self.detached {
            Err(WorkerError::DetachedBuffer)
        } else {
            Ok(&mut self.data)
        }
    }

    /// Consumes the buffer and returns its inner `Vec<u8>`, or [`WorkerError::DetachedBuffer`].
    pub fn into_bytes(self) -> Result<Vec<u8>, WorkerError> {
        if self.detached {
            Err(WorkerError::DetachedBuffer)
        } else {
            Ok(self.data)
        }
    }

    /// Performs a zero-copy ownership transfer of the buffer's backing storage.
    ///
    /// Marks `self` as `detached = true` and returns a new attached [`TransferableBuffer`]
    /// owning the original heap allocation (no byte copy occurs).
    pub fn transfer(&mut self) -> Result<Self, WorkerError> {
        if self.detached {
            return Err(WorkerError::DetachedBuffer);
        }
        let moved = core::mem::take(&mut self.data);
        self.detached = true;
        Ok(Self {
            data: moved,
            detached: false,
        })
    }
}

/// Structured-cloneable payload carried inside [`WorkerMessage`] and [`BroadcastMessage`].
#[derive(Clone, Debug, PartialEq)]
pub enum MessagePayload {
    Null,
    Undefined,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Array(Vec<MessagePayload>),
    Object(BTreeMap<String, MessagePayload>),
}

impl MessagePayload {
    /// Convenience constructor for [`MessagePayload::Text`].
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }
}

/// Structured message envelope exchanged across dedicated workers, shared workers,
/// and entangled [`MessagePort`]s.
#[derive(Debug)]
pub struct WorkerMessage {
    /// Structured-cloned message payload.
    pub payload: MessagePayload,
    /// Optional origin of the sender.
    pub origin: Option<SiteOrigin>,
    /// Zero-copy transferred [`TransferableBuffer`]s attached to this message.
    pub transferred_buffers: Vec<TransferableBuffer>,
    /// Transferred [`MessagePort`]s attached to this message.
    pub transferred_ports: Vec<MessagePort>,
}

impl WorkerMessage {
    /// Creates a new message with no transfers and no explicit origin.
    pub fn new(payload: MessagePayload) -> Self {
        Self {
            payload,
            origin: None,
            transferred_buffers: Vec::new(),
            transferred_ports: Vec::new(),
        }
    }

    /// Creates a new message tagged with the sender's `origin`.
    pub fn with_origin(payload: MessagePayload, origin: SiteOrigin) -> Self {
        Self {
            payload,
            origin: Some(origin),
            transferred_buffers: Vec::new(),
            transferred_ports: Vec::new(),
        }
    }

    /// Builds a message and transfers all buffers in `transfer_buffers` (zero-copy)
    /// and all ports in `transfer_ports`.
    ///
    /// Validation is atomic: if any buffer in `transfer_buffers` is already detached or
    /// any port in `transfer_ports` is closed, no buffer is detached and the error is returned.
    pub fn with_transfers(
        payload: MessagePayload,
        transfer_buffers: &mut [&mut TransferableBuffer],
        transfer_ports: Vec<MessagePort>,
    ) -> Result<Self, WorkerError> {
        for buf in transfer_buffers.iter() {
            if buf.is_detached() {
                return Err(WorkerError::DetachedBuffer);
            }
        }
        for port in &transfer_ports {
            if port.is_closed() {
                return Err(WorkerError::PortClosed);
            }
        }

        let mut transferred_buffers = Vec::with_capacity(transfer_buffers.len());
        for buf in transfer_buffers.iter_mut() {
            transferred_buffers.push(buf.transfer()?);
        }

        let mut prepared_ports = Vec::with_capacity(transfer_ports.len());
        for mut port in transfer_ports {
            port.prepare_for_transfer()?;
            prepared_ports.push(port);
        }

        Ok(Self {
            payload,
            origin: None,
            transferred_buffers,
            transferred_ports: prepared_ports,
        })
    }

    /// Transfers a single [`TransferableBuffer`] into this message (zero-copy).
    pub fn transfer_buffer(&mut self, buf: &mut TransferableBuffer) -> Result<&mut Self, WorkerError> {
        let moved = buf.transfer()?;
        self.transferred_buffers.push(moved);
        Ok(self)
    }

    /// Transfers a [`MessagePort`] into this message.
    pub fn transfer_port(&mut self, mut port: MessagePort) -> Result<&mut Self, WorkerError> {
        port.prepare_for_transfer()?;
        self.transferred_ports.push(port);
        Ok(self)
    }
}

// ---------------------------------------------------------------------------
// MessageChannel & MessagePort
// ---------------------------------------------------------------------------

/// Unique identifier for a [`MessagePort`] endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PortSide {
    Port1,
    Port2,
}

struct PortEndpoint {
    id: PortId,
    started: bool,
    closed: bool,
    inbox: VecDeque<WorkerMessage>,
}

struct PortPairState {
    port1: PortEndpoint,
    port2: PortEndpoint,
}

impl PortPairState {
    fn endpoint(&self, side: PortSide) -> &PortEndpoint {
        match side {
            PortSide::Port1 => &self.port1,
            PortSide::Port2 => &self.port2,
        }
    }

    fn endpoint_mut(&mut self, side: PortSide) -> &mut PortEndpoint {
        match side {
            PortSide::Port1 => &mut self.port1,
            PortSide::Port2 => &mut self.port2,
        }
    }

    fn peer(&self, side: PortSide) -> &PortEndpoint {
        match side {
            PortSide::Port1 => &self.port2,
            PortSide::Port2 => &self.port1,
        }
    }

    fn peer_mut(&mut self, side: PortSide) -> &mut PortEndpoint {
        match side {
            PortSide::Port1 => &mut self.port2,
            PortSide::Port2 => &mut self.port1,
        }
    }
}

/// One end of an entangled [`MessageChannel`] pair.
///
/// `MessagePort` is move-only (not `Clone`) so transferring it inside a
/// [`WorkerMessage`] preserves single-owner semantics across workers. Dropping a
/// `MessagePort` automatically closes its side of the channel.
pub struct MessagePort {
    id: PortId,
    side: PortSide,
    state: Rc<RefCell<PortPairState>>,
}

impl fmt::Debug for MessagePort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = self.state.borrow();
        let ep = st.endpoint(self.side);
        let peer = st.peer(self.side);
        f.debug_struct("MessagePort")
            .field("id", &self.id)
            .field("started", &ep.started)
            .field("closed", &ep.closed)
            .field("peer_closed", &peer.closed)
            .field("pending", &ep.inbox.len())
            .finish()
    }
}

impl Drop for MessagePort {
    fn drop(&mut self) {
        self.close();
    }
}

impl MessagePort {
    /// Returns this port's unique [`PortId`].
    #[inline]
    pub fn id(&self) -> PortId {
        self.id
    }

    /// Returns the entangled peer's [`PortId`].
    pub fn peer_id(&self) -> PortId {
        self.state.borrow().peer(self.side).id
    }

    /// Enables message delivery on this port's inbox queue (HTML `MessagePort.start()`).
    pub fn start(&mut self) {
        let mut st = self.state.borrow_mut();
        let ep = st.endpoint_mut(self.side);
        if !ep.closed {
            ep.started = true;
        }
    }

    /// Returns `true` if `start()` has been called on this port.
    pub fn is_started(&self) -> bool {
        self.state.borrow().endpoint(self.side).started
    }

    /// Returns `true` if this port has been closed.
    pub fn is_closed(&self) -> bool {
        self.state.borrow().endpoint(self.side).closed
    }

    /// Returns `true` if the entangled peer port has been closed.
    pub fn is_peer_closed(&self) -> bool {
        self.state.borrow().peer(self.side).closed
    }

    /// Returns `true` if both ends of the channel are still open and entangled.
    pub fn is_entangled(&self) -> bool {
        let st = self.state.borrow();
        !st.endpoint(self.side).closed && !st.peer(self.side).closed
    }

    /// Number of messages currently buffered in this port's inbox.
    pub fn pending_count(&self) -> usize {
        self.state.borrow().endpoint(self.side).inbox.len()
    }

    /// Sends `msg` to the entangled peer port.
    ///
    /// Fails with [`WorkerError::PortClosed`] if this port or its peer is closed.
    pub fn post_message(&self, msg: WorkerMessage) -> Result<(), WorkerError> {
        let mut st = self.state.borrow_mut();
        if st.endpoint(self.side).closed || st.peer(self.side).closed {
            return Err(WorkerError::PortClosed);
        }
        st.peer_mut(self.side).inbox.push_back(msg);
        Ok(())
    }

    /// Convenience helper to construct and send a message with transferable buffers/ports.
    pub fn post_message_with_transfers(
        &self,
        payload: MessagePayload,
        transfer_buffers: &mut [&mut TransferableBuffer],
        transfer_ports: Vec<MessagePort>,
    ) -> Result<(), WorkerError> {
        {
            let st = self.state.borrow();
            if st.endpoint(self.side).closed || st.peer(self.side).closed {
                return Err(WorkerError::PortClosed);
            }
        }
        let msg = WorkerMessage::with_transfers(payload, transfer_buffers, transfer_ports)?;
        self.post_message(msg)
    }

    /// Receives the next queued message if this port has been `start()`ed.
    ///
    /// - Returns `Err(WorkerError::PortClosed)` if this port is closed.
    /// - Returns `Ok(None)` if `start()` has not yet been called or the inbox is empty.
    /// - Messages already queued before the peer closed remain readable until drained.
    pub fn recv(&self) -> Result<Option<WorkerMessage>, WorkerError> {
        let mut st = self.state.borrow_mut();
        let ep = st.endpoint_mut(self.side);
        if ep.closed {
            return Err(WorkerError::PortClosed);
        }
        if !ep.started {
            return Ok(None);
        }
        Ok(ep.inbox.pop_front())
    }

    /// Closes and disentangles this port, clearing its pending inbox.
    pub fn close(&mut self) {
        let mut st = self.state.borrow_mut();
        let ep = st.endpoint_mut(self.side);
        ep.closed = true;
        ep.started = false;
        ep.inbox.clear();
    }

    /// Prepares this port to be transferred in a [`WorkerMessage`].
    ///
    /// Per HTML Living Standard §9.3.3, a transferred port's queue starts disabled
    /// until the receiving context invokes `start()`.
    fn prepare_for_transfer(&mut self) -> Result<(), WorkerError> {
        let mut st = self.state.borrow_mut();
        let ep = st.endpoint_mut(self.side);
        if ep.closed {
            return Err(WorkerError::PortClosed);
        }
        ep.started = false;
        Ok(())
    }
}

/// An entangled pair of [`MessagePort`]s (`port1` <-> `port2`).
#[derive(Debug)]
pub struct MessageChannel {
    pub port1: MessagePort,
    pub port2: MessagePort,
}

impl MessageChannel {
    /// Creates a new entangled [`MessageChannel`] pair.
    pub fn new() -> Self {
        let id1 = alloc_port_id();
        let id2 = alloc_port_id();
        let state = Rc::new(RefCell::new(PortPairState {
            port1: PortEndpoint {
                id: id1,
                started: false,
                closed: false,
                inbox: VecDeque::new(),
            },
            port2: PortEndpoint {
                id: id2,
                started: false,
                closed: false,
                inbox: VecDeque::new(),
            },
        }));
        Self {
            port1: MessagePort {
                id: id1,
                side: PortSide::Port1,
                state: Rc::clone(&state),
            },
            port2: MessagePort {
                id: id2,
                side: PortSide::Port2,
                state,
            },
        }
    }

    /// Destructures the channel into `(port1, port2)`.
    pub fn into_ports(self) -> (MessagePort, MessagePort) {
        (self.port1, self.port2)
    }
}

impl Default for MessageChannel {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Dedicated WebWorker & WorkerPool
// ---------------------------------------------------------------------------

/// Unique identifier for a dedicated [`WebWorker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkerId(pub u64);

/// Execution lifecycle state of a dedicated [`WebWorker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerState {
    Running,
    Terminated,
}

/// A dedicated Web Worker with an isolated mailbox pair and same-origin enforcement.
#[derive(Debug)]
pub struct WebWorker {
    id: WorkerId,
    origin: SiteOrigin,
    script_url: String,
    name: String,
    state: WorkerState,
    to_worker: VecDeque<WorkerMessage>,
    to_host: VecDeque<WorkerMessage>,
}

impl WebWorker {
    /// Creates a new dedicated `WebWorker`, enforcing that `script_url` is same-origin
    /// with `owner_origin`.
    pub fn new(
        id: WorkerId,
        owner_origin: &SiteOrigin,
        script_url: &str,
        name: &str,
    ) -> Result<Self, WorkerError> {
        let canonical_url = resolve_same_origin_script_url(owner_origin, script_url)?;
        Ok(Self {
            id,
            origin: owner_origin.clone(),
            script_url: canonical_url,
            name: String::from(name),
            state: WorkerState::Running,
            to_worker: VecDeque::new(),
            to_host: VecDeque::new(),
        })
    }

    #[inline]
    pub fn id(&self) -> WorkerId {
        self.id
    }

    #[inline]
    pub fn origin(&self) -> &SiteOrigin {
        &self.origin
    }

    #[inline]
    pub fn script_url(&self) -> &str {
        &self.script_url
    }

    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[inline]
    pub fn state(&self) -> WorkerState {
        self.state
    }

    #[inline]
    pub fn is_terminated(&self) -> bool {
        self.state == WorkerState::Terminated
    }

    /// Number of unread messages queued from host to worker.
    #[inline]
    pub fn pending_to_worker(&self) -> usize {
        self.to_worker.len()
    }

    /// Number of unread messages queued from worker to host.
    #[inline]
    pub fn pending_to_host(&self) -> usize {
        self.to_host.len()
    }

    /// Host -> Worker: posts `msg` to this worker's inbox.
    ///
    /// Rejects with [`WorkerError::Terminated`] if the worker has been terminated.
    pub fn post_message(&mut self, mut msg: WorkerMessage) -> Result<(), WorkerError> {
        if self.state == WorkerState::Terminated {
            return Err(WorkerError::Terminated);
        }
        if msg.origin.is_none() {
            msg.origin = Some(self.origin.clone());
        }
        self.to_worker.push_back(msg);
        Ok(())
    }

    /// Host -> Worker convenience helper supporting zero-copy buffer & port transfers.
    pub fn post_message_with_transfers(
        &mut self,
        payload: MessagePayload,
        transfer_buffers: &mut [&mut TransferableBuffer],
        transfer_ports: Vec<MessagePort>,
    ) -> Result<(), WorkerError> {
        if self.state == WorkerState::Terminated {
            return Err(WorkerError::Terminated);
        }
        let msg = WorkerMessage::with_transfers(payload, transfer_buffers, transfer_ports)?;
        self.post_message(msg)
    }

    /// Host <- Worker: receives the next message posted by the worker to the host.
    pub fn recv_message(&mut self) -> Result<Option<WorkerMessage>, WorkerError> {
        if self.state == WorkerState::Terminated {
            return Err(WorkerError::Terminated);
        }
        Ok(self.to_host.pop_front())
    }

    /// Worker-side: receives the next message posted by the host to this worker.
    pub fn worker_recv_message(&mut self) -> Result<Option<WorkerMessage>, WorkerError> {
        if self.state == WorkerState::Terminated {
            return Err(WorkerError::Terminated);
        }
        Ok(self.to_worker.pop_front())
    }

    /// Worker-side: posts a message from this worker back to its host.
    pub fn worker_post_message(&mut self, mut msg: WorkerMessage) -> Result<(), WorkerError> {
        if self.state == WorkerState::Terminated {
            return Err(WorkerError::Terminated);
        }
        if msg.origin.is_none() {
            msg.origin = Some(self.origin.clone());
        }
        self.to_host.push_back(msg);
        Ok(())
    }

    /// Terminates the worker immediately, flushing both mailboxes and rejecting all future
    /// sends and receives.
    pub fn terminate(&mut self) {
        self.state = WorkerState::Terminated;
        self.to_worker.clear();
        self.to_host.clear();
    }
}

/// Manages dedicated [`WebWorker`] instances across origins with per-origin concurrency caps.
#[derive(Debug)]
pub struct WorkerPool {
    max_workers_per_origin: usize,
    next_id: u64,
    workers: BTreeMap<WorkerId, WebWorker>,
}

impl WorkerPool {
    /// Creates a `WorkerPool` using the default [`MAX_WORKERS_PER_ORIGIN`] cap.
    pub fn new() -> Self {
        Self::with_max_workers_per_origin(MAX_WORKERS_PER_ORIGIN)
    }

    /// Creates a `WorkerPool` with a custom per-origin concurrent worker limit.
    pub fn with_max_workers_per_origin(max_workers_per_origin: usize) -> Self {
        Self {
            max_workers_per_origin,
            next_id: 1,
            workers: BTreeMap::new(),
        }
    }

    /// Configured maximum concurrent running workers per origin.
    #[inline]
    pub fn max_workers_per_origin(&self) -> usize {
        self.max_workers_per_origin
    }

    /// Spawns a new dedicated worker for `owner_origin` running `script_url`.
    ///
    /// Enforces same-origin policy and the per-origin active worker limit.
    pub fn spawn(
        &mut self,
        owner_origin: &SiteOrigin,
        script_url: &str,
        name: &str,
    ) -> Result<WorkerId, WorkerError> {
        // Validate same-origin before checking or consuming quota.
        let _ = resolve_same_origin_script_url(owner_origin, script_url)?;

        let active_for_origin = self.active_count_for_origin(owner_origin);
        if active_for_origin >= self.max_workers_per_origin {
            return Err(WorkerError::WorkerLimitExceeded {
                origin: owner_origin.canonical(),
                limit: self.max_workers_per_origin,
            });
        }

        let id = WorkerId(self.next_id);
        self.next_id += 1;
        let worker = WebWorker::new(id, owner_origin, script_url, name)?;
        self.workers.insert(id, worker);
        Ok(id)
    }

    pub fn get(&self, id: WorkerId) -> Option<&WebWorker> {
        self.workers.get(&id)
    }

    pub fn get_mut(&mut self, id: WorkerId) -> Option<&mut WebWorker> {
        self.workers.get_mut(&id)
    }

    pub fn post_message(&mut self, id: WorkerId, msg: WorkerMessage) -> Result<(), WorkerError> {
        self.workers
            .get_mut(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?
            .post_message(msg)
    }

    pub fn recv_message(&mut self, id: WorkerId) -> Result<Option<WorkerMessage>, WorkerError> {
        self.workers
            .get_mut(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?
            .recv_message()
    }

    pub fn worker_recv_message(
        &mut self,
        id: WorkerId,
    ) -> Result<Option<WorkerMessage>, WorkerError> {
        self.workers
            .get_mut(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?
            .worker_recv_message()
    }

    pub fn worker_post_message(
        &mut self,
        id: WorkerId,
        msg: WorkerMessage,
    ) -> Result<(), WorkerError> {
        self.workers
            .get_mut(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?
            .worker_post_message(msg)
    }

    /// Terminates worker `id`, flushing its mailboxes and freeing its origin concurrency slot.
    pub fn terminate(&mut self, id: WorkerId) -> Result<(), WorkerError> {
        let worker = self
            .workers
            .get_mut(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?;
        worker.terminate();
        Ok(())
    }

    /// Terminates all currently running workers belonging to `origin`.
    pub fn terminate_origin(&mut self, origin: &SiteOrigin) -> usize {
        let mut terminated = 0;
        for worker in self.workers.values_mut() {
            if worker.origin() == origin && !worker.is_terminated() {
                worker.terminate();
                terminated += 1;
            }
        }
        terminated
    }

    /// Counts currently running (non-terminated) workers for `origin`.
    pub fn active_count_for_origin(&self, origin: &SiteOrigin) -> usize {
        self.workers
            .values()
            .filter(|w| w.origin() == origin && !w.is_terminated())
            .count()
    }

    /// Counts all currently running (non-terminated) workers across all origins.
    pub fn total_active_count(&self) -> usize {
        self.workers.values().filter(|w| !w.is_terminated()).count()
    }

    /// Removes terminated worker records from the pool and returns how many were reaped.
    pub fn reap_terminated(&mut self) -> usize {
        let before = self.workers.len();
        self.workers.retain(|_, w| !w.is_terminated());
        before - self.workers.len()
    }
}

impl Default for WorkerPool {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// SharedWorker Registry
// ---------------------------------------------------------------------------

/// Unique identifier for a deduplicated `SharedWorker` instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SharedWorkerId(pub u64);

/// Deduplication key for a `SharedWorker`: `(origin, canonical_script_url, name)`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SharedWorkerKey {
    pub origin: SiteOrigin,
    pub script_url: String,
    pub name: String,
}

#[derive(Debug)]
struct SharedWorkerInstance {
    key: SharedWorkerKey,
    worker_ports: Vec<MessagePort>,
}

impl SharedWorkerInstance {
    fn prune_closed_ports(&mut self) -> usize {
        let before = self.worker_ports.len();
        self.worker_ports.retain(|p| p.is_entangled());
        before - self.worker_ports.len()
    }
}

/// Registry managing `SharedWorker` instances deduplicated by `(origin, script_url, name)`.
///
/// Each connecting browsing context receives a connected [`MessagePort`] entangled with a
/// worker-side port inside the shared instance. Active ports are reference-counted; when the
/// last client port closes (or is dropped), the shared worker instance is torn down cleanly.
#[derive(Debug, Default)]
pub struct SharedWorkerRegistry {
    next_id: u64,
    by_key: BTreeMap<SharedWorkerKey, SharedWorkerId>,
    instances: BTreeMap<SharedWorkerId, SharedWorkerInstance>,
}

impl SharedWorkerRegistry {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            by_key: BTreeMap::new(),
            instances: BTreeMap::new(),
        }
    }

    /// Connects a browsing context of `owner_origin` to the `SharedWorker` identified by
    /// `(owner_origin, canonical_script_url, name)`.
    ///
    /// - Enforces same-origin script URL policy ([`WorkerError::SecurityError`] on mismatch).
    /// - Reuses an existing live `SharedWorker` if one matches the key; otherwise spawns one.
    /// - Returns `(shared_worker_id, client_port)`. The caller should call
    ///   `client_port.start()` before receiving replies.
    pub fn connect(
        &mut self,
        owner_origin: &SiteOrigin,
        script_url: &str,
        name: &str,
    ) -> Result<(SharedWorkerId, MessagePort), WorkerError> {
        let canonical_url = resolve_same_origin_script_url(owner_origin, script_url)?;
        self.gc();

        let key = SharedWorkerKey {
            origin: owner_origin.clone(),
            script_url: canonical_url,
            name: String::from(name),
        };

        let channel = MessageChannel::new();
        let (client_port, mut worker_port) = channel.into_ports();
        worker_port.start();

        let id = if let Some(&existing_id) = self.by_key.get(&key) {
            if let Some(inst) = self.instances.get_mut(&existing_id) {
                inst.worker_ports.push(worker_port);
                existing_id
            } else {
                self.by_key.remove(&key);
                self.spawn_instance(key, worker_port)
            }
        } else {
            self.spawn_instance(key, worker_port)
        };

        Ok((id, client_port))
    }

    fn spawn_instance(&mut self, key: SharedWorkerKey, initial_port: MessagePort) -> SharedWorkerId {
        let id = SharedWorkerId(self.next_id);
        self.next_id += 1;
        self.by_key.insert(key.clone(), id);
        self.instances.insert(
            id,
            SharedWorkerInstance {
                key,
                worker_ports: vec![initial_port],
            },
        );
        id
    }

    /// Prunes closed client ports across all shared workers and tears down any shared worker
    /// whose last port has closed. Returns the number of torn-down shared workers.
    pub fn gc(&mut self) -> usize {
        let mut dead_ids = Vec::new();
        for (&id, inst) in self.instances.iter_mut() {
            inst.prune_closed_ports();
            if inst.worker_ports.is_empty() {
                dead_ids.push(id);
            }
        }
        let torn_down = dead_ids.len();
        for id in dead_ids {
            if let Some(inst) = self.instances.remove(&id) {
                self.by_key.remove(&inst.key);
            }
        }
        torn_down
    }

    /// Returns the number of active connected ports for `id` (0 if torn down or unknown).
    pub fn active_port_count(&mut self, id: SharedWorkerId) -> usize {
        self.gc();
        self.instances
            .get(&id)
            .map(|inst| inst.worker_ports.len())
            .unwrap_or(0)
    }

    /// Returns `true` if `id` is still alive with at least one connected port.
    pub fn is_alive(&mut self, id: SharedWorkerId) -> bool {
        self.active_port_count(id) > 0
    }

    /// Returns the number of live `SharedWorker` instances in the registry.
    pub fn active_worker_count(&mut self) -> usize {
        self.gc();
        self.instances.len()
    }

    /// Worker-side fan-in: polls all connected ports of `id` and returns the next incoming
    /// message along with the worker-side [`PortId`] that received it (so the worker can
    /// reply to that specific tab via [`Self::reply_to_port`]).
    pub fn recv_any(
        &mut self,
        id: SharedWorkerId,
    ) -> Result<Option<(PortId, WorkerMessage)>, WorkerError> {
        let inst = self
            .instances
            .get_mut(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?;
        for port in &inst.worker_ports {
            if let Ok(Some(msg)) = port.recv() {
                return Ok(Some((port.id(), msg)));
            }
        }
        self.gc();
        if !self.instances.contains_key(&id) {
            return Err(WorkerError::WorkerNotFound(id.0));
        }
        Ok(None)
    }

    /// Worker-side unicast reply to a specific connected tab identified by `worker_port_id`.
    pub fn reply_to_port(
        &mut self,
        id: SharedWorkerId,
        worker_port_id: PortId,
        msg: WorkerMessage,
    ) -> Result<(), WorkerError> {
        self.gc();
        let inst = self
            .instances
            .get(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?;
        let port = inst
            .worker_ports
            .iter()
            .find(|p| p.id() == worker_port_id)
            .ok_or(WorkerError::PortNotFound(worker_port_id.0))?;
        port.post_message(msg)
    }

    /// Worker-side broadcast of a structured payload to all currently connected tabs.
    /// Returns the number of tabs that received the message.
    pub fn broadcast_to_ports(
        &mut self,
        id: SharedWorkerId,
        payload: MessagePayload,
    ) -> Result<usize, WorkerError> {
        self.gc();
        let inst = self
            .instances
            .get(&id)
            .ok_or(WorkerError::WorkerNotFound(id.0))?;
        let origin = inst.key.origin.clone();
        let mut delivered = 0;
        for port in &inst.worker_ports {
            let msg = WorkerMessage::with_origin(payload.clone(), origin.clone());
            if port.post_message(msg).is_ok() {
                delivered += 1;
            }
        }
        Ok(delivered)
    }

    /// Returns the deduplication key for a live shared worker, if present.
    pub fn key_of(&self, id: SharedWorkerId) -> Option<&SharedWorkerKey> {
        self.instances.get(&id).map(|inst| &inst.key)
    }
}

// ---------------------------------------------------------------------------
// BroadcastChannel Hub
// ---------------------------------------------------------------------------

/// Unique handle identifier for a `BroadcastChannel` subscriber.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BroadcastChannelId(pub u64);

/// Message delivered via [`BroadcastHub`].
#[derive(Clone, Debug, PartialEq)]
pub struct BroadcastMessage {
    pub origin: SiteOrigin,
    pub channel_name: String,
    pub sender_id: BroadcastChannelId,
    pub payload: MessagePayload,
}

#[derive(Debug)]
struct BroadcastSubscriber {
    origin: SiteOrigin,
    channel_name: String,
    closed: bool,
    inbox: VecDeque<BroadcastMessage>,
}

/// Origin-scoped and channel-name-scoped `BroadcastChannel` fan-out hub.
///
/// Guarantees:
/// 1. Messages are delivered to all *other* open subscribers matching both `origin` and
///    `channel_name`.
/// 2. A sender **never** receives its own broadcast message.
/// 3. Messages **never** leak across different [`SiteOrigin`]s, even with identical channel names.
#[derive(Debug, Default)]
pub struct BroadcastHub {
    next_id: u64,
    subscribers: BTreeMap<BroadcastChannelId, BroadcastSubscriber>,
}

impl BroadcastHub {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            subscribers: BTreeMap::new(),
        }
    }

    /// Opens a new `BroadcastChannel` handle bound to `(origin, channel_name)`.
    pub fn open(&mut self, origin: &SiteOrigin, channel_name: &str) -> BroadcastChannelId {
        let id = BroadcastChannelId(self.next_id);
        self.next_id += 1;
        self.subscribers.insert(
            id,
            BroadcastSubscriber {
                origin: origin.clone(),
                channel_name: String::from(channel_name),
                closed: false,
                inbox: VecDeque::new(),
            },
        );
        id
    }

    /// Broadcasts `payload` from `sender_id` to all other open handles on the same
    /// `(origin, channel_name)`. Returns the number of recipients that received the message.
    pub fn post_message(
        &mut self,
        sender_id: BroadcastChannelId,
        payload: MessagePayload,
    ) -> Result<usize, WorkerError> {
        let (origin, channel_name) = {
            let sender = self
                .subscribers
                .get(&sender_id)
                .ok_or(WorkerError::ChannelClosed)?;
            if sender.closed {
                return Err(WorkerError::ChannelClosed);
            }
            (sender.origin.clone(), sender.channel_name.clone())
        };

        let mut delivered = 0;
        for (&sub_id, sub) in self.subscribers.iter_mut() {
            if sub_id == sender_id || sub.closed {
                continue;
            }
            if sub.origin == origin && sub.channel_name == channel_name {
                sub.inbox.push_back(BroadcastMessage {
                    origin: origin.clone(),
                    channel_name: channel_name.clone(),
                    sender_id,
                    payload: payload.clone(),
                });
                delivered += 1;
            }
        }
        Ok(delivered)
    }

    /// Pops the next queued broadcast message for `id`.
    pub fn recv(&mut self, id: BroadcastChannelId) -> Result<Option<BroadcastMessage>, WorkerError> {
        let sub = self
            .subscribers
            .get_mut(&id)
            .ok_or(WorkerError::ChannelClosed)?;
        if sub.closed {
            return Err(WorkerError::ChannelClosed);
        }
        Ok(sub.inbox.pop_front())
    }

    /// Closes handle `id`, clearing its inbox and excluding it from future deliveries.
    pub fn close(&mut self, id: BroadcastChannelId) -> Result<(), WorkerError> {
        let sub = self
            .subscribers
            .get_mut(&id)
            .ok_or(WorkerError::ChannelClosed)?;
        sub.closed = true;
        sub.inbox.clear();
        Ok(())
    }

    /// Returns the number of open subscribers for `(origin, channel_name)`.
    pub fn subscriber_count(&self, origin: &SiteOrigin, channel_name: &str) -> usize {
        self.subscribers
            .values()
            .filter(|s| !s.closed && &s.origin == origin && s.channel_name == channel_name)
            .count()
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(url: &str) -> SiteOrigin {
        SiteOrigin::parse(url).expect("valid test origin")
    }

    #[test]
    fn dedicated_worker_bidirectional_messaging() {
        let mut pool = WorkerPool::new();
        let app = origin("https://app.example.com");

        let wid = pool
            .spawn(&app, "/workers/compute.js", "compute-1")
            .expect("same-origin relative worker should spawn");

        pool.post_message(wid, WorkerMessage::new(MessagePayload::text("ping")))
            .expect("host post_message");

        let rx_worker = pool
            .worker_recv_message(wid)
            .expect("worker recv")
            .expect("message present");
        assert_eq!(rx_worker.payload, MessagePayload::text("ping"));
        assert_eq!(rx_worker.origin, Some(app.clone()));

        pool.worker_post_message(wid, WorkerMessage::new(MessagePayload::Int(42)))
            .expect("worker post_message");

        let rx_host = pool
            .recv_message(wid)
            .expect("host recv")
            .expect("reply present");
        assert_eq!(rx_host.payload, MessagePayload::Int(42));
        assert!(pool.recv_message(wid).expect("empty recv").is_none());
    }

    #[test]
    fn transferable_arraybuffer_zero_copy_and_sender_detachment() {
        let mut buf = TransferableBuffer::new(vec![10, 20, 30, 40]);
        let original_ptr = buf.as_bytes().expect("attached").as_ptr();
        assert!(!buf.is_detached());
        assert_eq!(buf.byte_length(), 4);

        let mut pool = WorkerPool::new();
        let app = origin("https://app.example.com");
        let wid = pool
            .spawn(&app, "https://app.example.com/w.js", "xfer")
            .expect("spawn");

        let msg = WorkerMessage::with_transfers(
            MessagePayload::text("pixels"),
            &mut [&mut buf],
            Vec::new(),
        )
        .expect("transfer succeeds");

        // Sender's buffer is now detached; reads, writes, and re-transfers must fail.
        assert!(buf.is_detached());
        assert_eq!(buf.byte_length(), 0);
        assert_eq!(buf.as_bytes(), Err(WorkerError::DetachedBuffer));
        assert_eq!(buf.as_bytes_mut(), Err(WorkerError::DetachedBuffer));
        assert_eq!(buf.transfer(), Err(WorkerError::DetachedBuffer));

        pool.post_message(wid, msg).expect("post");
        let received = pool
            .worker_recv_message(wid)
            .expect("recv")
            .expect("message");
        assert_eq!(received.transferred_buffers.len(), 1);

        let rx_buf = &received.transferred_buffers[0];
        assert!(!rx_buf.is_detached());
        assert_eq!(rx_buf.as_bytes().expect("rx attached"), &[10, 20, 30, 40]);
        // Zero-copy guarantee: backing heap pointer is identical.
        assert_eq!(rx_buf.as_bytes().unwrap().as_ptr(), original_ptr);
    }

    #[test]
    fn transfer_list_validation_is_atomic_on_detached_buffer() {
        let mut live = TransferableBuffer::new(vec![1, 2, 3]);
        let mut already_detached = TransferableBuffer::new(vec![4, 5]);
        let _ = already_detached.transfer().expect("first transfer");

        let res = WorkerMessage::with_transfers(
            MessagePayload::Null,
            &mut [&mut live, &mut already_detached],
            Vec::new(),
        );
        assert_eq!(res.unwrap_err(), WorkerError::DetachedBuffer);
        // `live` must remain attached because the transfer list failed atomically.
        assert!(!live.is_detached());
        assert_eq!(live.as_bytes().expect("still attached"), &[1, 2, 3]);
    }

    #[test]
    fn cross_origin_worker_script_rejected_with_security_error() {
        let mut pool = WorkerPool::new();
        let app = origin("https://app.example.com");

        // Different host
        let err_host = pool
            .spawn(&app, "https://evil.example.com/worker.js", "evil")
            .unwrap_err();
        assert!(matches!(err_host, WorkerError::SecurityError { .. }));

        // Different scheme
        let err_scheme = pool
            .spawn(&app, "http://app.example.com/worker.js", "downgrade")
            .unwrap_err();
        assert!(matches!(err_scheme, WorkerError::SecurityError { .. }));

        // Different port
        let err_port = pool
            .spawn(&app, "https://app.example.com:8443/worker.js", "port")
            .unwrap_err();
        assert!(matches!(err_port, WorkerError::SecurityError { .. }));

        assert_eq!(pool.total_active_count(), 0);
    }

    #[test]
    fn worker_pool_enforces_per_origin_concurrency_limit() {
        let mut pool = WorkerPool::with_max_workers_per_origin(2);
        let origin_a = origin("https://a.example.com");
        let origin_b = origin("https://b.example.com");

        let w1 = pool.spawn(&origin_a, "/w1.js", "w1").expect("w1");
        let _w2 = pool.spawn(&origin_a, "/w2.js", "w2").expect("w2");

        let err = pool.spawn(&origin_a, "/w3.js", "w3").unwrap_err();
        assert!(matches!(
            err,
            WorkerError::WorkerLimitExceeded { limit: 2, .. }
        ));

        // Different origin has its own independent quota.
        let _wb = pool.spawn(&origin_b, "/wb.js", "wb").expect("wb");
        assert_eq!(pool.active_count_for_origin(&origin_a), 2);
        assert_eq!(pool.active_count_for_origin(&origin_b), 1);

        // Terminating a worker frees its slot.
        pool.terminate(w1).expect("terminate w1");
        let _w3 = pool.spawn(&origin_a, "/w3.js", "w3").expect("w3 after terminate");
        assert_eq!(pool.active_count_for_origin(&origin_a), 2);
    }

    #[test]
    fn worker_terminate_flushes_mailboxes_and_rejects_future_sends() {
        let mut pool = WorkerPool::new();
        let app = origin("https://app.example.com");
        let wid = pool.spawn(&app, "/worker.js", "ephemeral").expect("spawn");

        pool.post_message(wid, WorkerMessage::new(MessagePayload::text("queued-1")))
            .expect("post");
        pool.worker_post_message(wid, WorkerMessage::new(MessagePayload::text("queued-2")))
            .expect("worker post");
        assert_eq!(pool.get(wid).unwrap().pending_to_worker(), 1);
        assert_eq!(pool.get(wid).unwrap().pending_to_host(), 1);

        pool.terminate(wid).expect("terminate");
        assert!(pool.get(wid).unwrap().is_terminated());
        assert_eq!(pool.get(wid).unwrap().pending_to_worker(), 0);
        assert_eq!(pool.get(wid).unwrap().pending_to_host(), 0);

        assert_eq!(
            pool.post_message(wid, WorkerMessage::new(MessagePayload::Null)),
            Err(WorkerError::Terminated)
        );
        assert_eq!(
            pool.worker_post_message(wid, WorkerMessage::new(MessagePayload::Null)),
            Err(WorkerError::Terminated)
        );
        assert_eq!(pool.recv_message(wid).unwrap_err(), WorkerError::Terminated);
        assert_eq!(
            pool.worker_recv_message(wid).unwrap_err(),
            WorkerError::Terminated
        );

        assert_eq!(pool.reap_terminated(), 1);
        assert!(pool.get(wid).is_none());
    }

    #[test]
    fn message_channel_entanglement_start_and_close_semantics() {
        let mut ch = MessageChannel::new();
        assert!(ch.port1.is_entangled());
        assert!(ch.port2.is_entangled());
        assert_eq!(ch.port1.peer_id(), ch.port2.id());
        assert_eq!(ch.port2.peer_id(), ch.port1.id());

        // Messages posted before `start()` are buffered, not lost.
        ch.port1
            .post_message(WorkerMessage::new(MessagePayload::text("early")))
            .expect("post before start");
        assert_eq!(ch.port2.pending_count(), 1);
        assert!(ch.port2.recv().expect("recv before start").is_none());

        ch.port2.start();
        let rx = ch.port2.recv().expect("recv after start").expect("msg");
        assert_eq!(rx.payload, MessagePayload::text("early"));

        // Enqueue one more message, then close port1.
        ch.port1
            .post_message(WorkerMessage::new(MessagePayload::text("last-words")))
            .expect("post");
        ch.port1.close();

        assert!(ch.port1.is_closed());
        assert!(!ch.port1.is_entangled());
        assert!(!ch.port2.is_entangled());
        assert!(ch.port2.is_peer_closed());

        // Sending on either side fails once disentangled.
        assert_eq!(
            ch.port1.post_message(WorkerMessage::new(MessagePayload::Null)),
            Err(WorkerError::PortClosed)
        );
        assert_eq!(
            ch.port2.post_message(WorkerMessage::new(MessagePayload::Null)),
            Err(WorkerError::PortClosed)
        );

        // Already-queued message on port2 is still drainable until port2 closes.
        let last = ch.port2.recv().expect("drain").expect("last-words");
        assert_eq!(last.payload, MessagePayload::text("last-words"));

        ch.port2.close();
        assert_eq!(ch.port2.recv().unwrap_err(), WorkerError::PortClosed);
    }

    #[test]
    fn message_port_transferable_across_dedicated_workers() {
        let mut pool = WorkerPool::new();
        let app = origin("https://app.example.com");
        let w_a = pool.spawn(&app, "/a.js", "a").expect("spawn a");
        let w_b = pool.spawn(&app, "/b.js", "b").expect("spawn b");

        let (port_a, port_b) = MessageChannel::new().into_ports();

        // Transfer port_a to worker A and port_b to worker B.
        let mut msg_a = WorkerMessage::new(MessagePayload::text("init-a"));
        msg_a.transfer_port(port_a).expect("transfer port_a");
        pool.post_message(w_a, msg_a).expect("post a");

        let mut msg_b = WorkerMessage::new(MessagePayload::text("init-b"));
        msg_b.transfer_port(port_b).expect("transfer port_b");
        pool.post_message(w_b, msg_b).expect("post b");

        let mut rx_a = pool.worker_recv_message(w_a).unwrap().unwrap();
        let mut rx_b = pool.worker_recv_message(w_b).unwrap().unwrap();
        let mut port_in_a = rx_a.transferred_ports.pop().expect("port_a");
        let mut port_in_b = rx_b.transferred_ports.pop().expect("port_b");

        port_in_a.start();
        port_in_b.start();

        // Workers A and B now communicate directly over the transferred MessageChannel.
        port_in_a
            .post_message(WorkerMessage::new(MessagePayload::text("direct-a-to-b")))
            .expect("direct send");
        let direct = port_in_b.recv().expect("direct recv").expect("msg");
        assert_eq!(direct.payload, MessagePayload::text("direct-a-to-b"));
    }

    #[test]
    fn shared_worker_deduplication_multi_tab_fan_in_and_refcount_teardown() {
        let mut reg = SharedWorkerRegistry::new();
        let app = origin("https://app.example.com");

        // Tab 1 connects using relative URL; Tab 2 connects using equivalent absolute URL.
        let (sw1, mut tab1_port) = reg
            .connect(&app, "/shared.js", "sync")
            .expect("tab1 connect");
        let (sw2, mut tab2_port) = reg
            .connect(&app, "https://app.example.com/shared.js", "sync")
            .expect("tab2 connect");
        assert_eq!(sw1, sw2, "same (origin, script_url, name) must deduplicate");
        assert_eq!(reg.active_worker_count(), 1);
        assert_eq!(reg.active_port_count(sw1), 2);

        // Different name spawns a distinct SharedWorker.
        let (sw_other, mut tab3_port) = reg
            .connect(&app, "/shared.js", "analytics")
            .expect("tab3 connect");
        assert_ne!(sw1, sw_other);
        assert_eq!(reg.active_worker_count(), 2);

        // Cross-origin SharedWorker script is rejected.
        let err = reg
            .connect(&app, "https://other.example.com/shared.js", "sync")
            .unwrap_err();
        assert!(matches!(err, WorkerError::SecurityError { .. }));

        // Multi-tab fan-in and unicast reply.
        tab1_port.start();
        tab2_port.start();
        tab1_port
            .post_message(WorkerMessage::new(MessagePayload::text("from-tab-1")))
            .expect("tab1 send");
        tab2_port
            .post_message(WorkerMessage::new(MessagePayload::text("from-tab-2")))
            .expect("tab2 send");

        let (p1, m1) = reg.recv_any(sw1).expect("recv1").expect("m1");
        let (p2, m2) = reg.recv_any(sw1).expect("recv2").expect("m2");
        assert_eq!(m1.payload, MessagePayload::text("from-tab-1"));
        assert_eq!(m2.payload, MessagePayload::text("from-tab-2"));
        assert_ne!(p1, p2);

        reg.reply_to_port(sw1, p1, WorkerMessage::new(MessagePayload::text("ack-1")))
            .expect("reply tab1");
        assert_eq!(
            tab1_port.recv().unwrap().unwrap().payload,
            MessagePayload::text("ack-1")
        );
        assert!(tab2_port.recv().unwrap().is_none());

        // Broadcast reaches both connected tabs.
        assert_eq!(
            reg.broadcast_to_ports(sw1, MessagePayload::text("state-update"))
                .expect("broadcast"),
            2
        );
        assert_eq!(
            tab1_port.recv().unwrap().unwrap().payload,
            MessagePayload::text("state-update")
        );
        assert_eq!(
            tab2_port.recv().unwrap().unwrap().payload,
            MessagePayload::text("state-update")
        );

        // Reference-counted teardown: closing tab1 leaves sw1 alive; closing tab2 tears it down.
        tab1_port.close();
        assert_eq!(reg.active_port_count(sw1), 1);
        assert!(reg.is_alive(sw1));

        tab2_port.close();
        assert_eq!(reg.active_port_count(sw1), 0);
        assert!(!reg.is_alive(sw1));

        // Dropping tab3_port also triggers clean teardown via Drop -> close().
        tab3_port.start();
        drop(tab3_port);
        assert_eq!(reg.active_worker_count(), 0);
    }

    #[test]
    fn broadcast_channel_same_origin_fanout_and_no_self_echo() {
        let mut hub = BroadcastHub::new();
        let app = origin("https://app.example.com");

        let ch1 = hub.open(&app, "auth-state");
        let ch2 = hub.open(&app, "auth-state");
        let ch3 = hub.open(&app, "auth-state");
        let ch_other_name = hub.open(&app, "notifications");

        assert_eq!(hub.subscriber_count(&app, "auth-state"), 3);

        let delivered = hub
            .post_message(ch1, MessagePayload::text("logged-out"))
            .expect("broadcast");
        assert_eq!(delivered, 2);

        // Sender NEVER receives its own message.
        assert_eq!(hub.recv(ch1).expect("ch1 recv"), None);

        // Other handles on same origin + channel name receive it.
        let m2 = hub.recv(ch2).expect("ch2 recv").expect("msg");
        let m3 = hub.recv(ch3).expect("ch3 recv").expect("msg");
        assert_eq!(m2.payload, MessagePayload::text("logged-out"));
        assert_eq!(m2.sender_id, ch1);
        assert_eq!(m3.payload, MessagePayload::text("logged-out"));

        // Different channel name on same origin does NOT receive it.
        assert_eq!(hub.recv(ch_other_name).expect("other name"), None);

        // Closed handle is excluded from future broadcasts and rejects operations.
        hub.close(ch2).expect("close ch2");
        assert_eq!(hub.subscriber_count(&app, "auth-state"), 2);
        assert_eq!(hub.recv(ch2), Err(WorkerError::ChannelClosed));
        assert_eq!(
            hub.post_message(ch2, MessagePayload::Null),
            Err(WorkerError::ChannelClosed)
        );
        assert_eq!(
            hub.post_message(ch1, MessagePayload::text("second"))
                .expect("second broadcast"),
            1
        );
    }

    #[test]
    fn broadcast_channel_strict_cross_origin_isolation() {
        let mut hub = BroadcastHub::new();
        let origin_a = origin("https://bank.example.com");
        let origin_b = origin("https://attacker.example.com");
        let origin_http = origin("http://bank.example.com");

        let a1 = hub.open(&origin_a, "session");
        let a2 = hub.open(&origin_a, "session");
        let b1 = hub.open(&origin_b, "session");
        let h1 = hub.open(&origin_http, "session");

        let delivered = hub
            .post_message(a1, MessagePayload::text("secret-token"))
            .expect("broadcast");
        assert_eq!(delivered, 1);

        assert_eq!(
            hub.recv(a2).expect("a2").expect("msg").payload,
            MessagePayload::text("secret-token")
        );
        // Cross-origin and scheme-mismatched handles must NEVER receive the message.
        assert_eq!(hub.recv(b1).expect("b1"), None);
        assert_eq!(hub.recv(h1).expect("h1"), None);
    }

    #[test]
    fn shared_worker_respawns_cleanly_after_last_port_teardown_and_terminate_origin() {
        let mut reg = SharedWorkerRegistry::new();
        let app = origin("https://app.example.com");

        let (sw_first, mut port_first) = reg
            .connect(&app, "/bg.js", "bg")
            .expect("first connect");
        assert!(reg.is_alive(sw_first));
        port_first.close();
        assert!(!reg.is_alive(sw_first));
        assert_eq!(reg.active_worker_count(), 0);

        // Reconnecting with the same key after teardown spawns a fresh SharedWorkerId.
        let (sw_second, _port_second) = reg
            .connect(&app, "/bg.js", "bg")
            .expect("second connect");
        assert_ne!(sw_first, sw_second);
        assert_eq!(reg.active_worker_count(), 1);

        // WorkerPool::terminate_origin only terminates workers for the targeted origin.
        let mut pool = WorkerPool::new();
        let other = origin("https://other.example.com");
        let a1 = pool.spawn(&app, "/a1.js", "a1").unwrap();
        let a2 = pool.spawn(&app, "/a2.js", "a2").unwrap();
        let b1 = pool.spawn(&other, "/b1.js", "b1").unwrap();

        assert_eq!(pool.terminate_origin(&app), 2);
        assert!(pool.get(a1).unwrap().is_terminated());
        assert!(pool.get(a2).unwrap().is_terminated());
        assert!(!pool.get(b1).unwrap().is_terminated());
        assert_eq!(pool.active_count_for_origin(&app), 0);
        assert_eq!(pool.active_count_for_origin(&other), 1);
    }
}
