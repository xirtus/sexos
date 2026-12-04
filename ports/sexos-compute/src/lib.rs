// SPDX-License-Identifier: MIT
//! Bounded native SexOS compute client for one pinned SM86 diagnostic launch.
#![no_std]

use resource::{Method, Transfer, Wire};
pub use resource::{Placement, MAX_OBJECT, MAX_TOTAL, PAGE, SLOTS, VA_END, VA_START};
// The pure codec is architecture-neutral. The full PDX crate uses x86-64
// syscall assembly, so other hosts compile the same codec source directly.
#[cfg(not(target_arch = "x86_64"))]
#[path = "../../../crates/sex-pdx/src/nvk_resource_v2.rs"]
pub mod resource;
#[cfg(not(target_arch = "x86_64"))]
use resource as resource_v2;
#[cfg(not(target_arch = "x86_64"))]
#[path = "../../../crates/sex-pdx/src/nvk_submit_v2.rs"]
pub mod submit;
#[cfg(target_arch = "x86_64")]
pub use sex_pdx::nvidia_gpu::resource_v2 as resource;
#[cfg(target_arch = "x86_64")]
pub use sex_pdx::nvidia_gpu::submit_v2 as submit;

/// Qualified service inventory. The adapter supplies this only after
/// authenticating the device and the required resource-bound operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Inventory {
    pub chipset: u16,
    pub epoch: u32,
    pub resource_v2: bool,
    pub bound_add_one: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Unsupported,
    Busy,
    Stale,
    Denied,
    Lost,
    /// Local polling budget expired. The point is still live.
    Timeout,
    /// Unexpected reply. The context is poisoned.
    Protocol,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendError {
    /// Definitive refusal. The backend guarantees no side effects.
    Rejected(Error),
    /// The request or reply may have been consumed. Never replay.
    Uncertain,
}

/// The borrowed bytes are exchanged through the context's authorized
/// staging page. Upload/Download begin after the reserved Submit record.
pub enum Exchange<'a> {
    None,
    Upload(&'a [u8]),
    Download(&'a mut [u8]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointState {
    Pending,
    Complete,
}

/// Transport and authorized staging adapter for one owner task.
///
/// Each call completes or reports uncertainty before another can start.
/// Correlate replies to PD53, the owner, and the request. Copy the exact
/// submit record into the beginning of the context's authorized staging
/// grant before enqueuing the wire call. Hold that range until its reply.
/// A Submit reply acknowledges publication, never execution completion;
/// only Poll can report a verified completion point.
pub trait Backend {
    fn inventory(&mut self) -> Result<Inventory, BackendError>;
    fn resource(&mut self, wire: Wire, bytes: Exchange<'_>) -> Result<u64, BackendError>;
    fn submit(
        &mut self,
        request: submit::Wire,
        record: &[u8; submit::MAX_RECORD_BYTES],
    ) -> Result<u64, BackendError>;
    fn poll(&mut self, request: submit::Wire) -> Result<u64, BackendError>;
}

const CONTEXT_LOW_MASK: u64 = (1 << 20) - 1;
const EXCHANGE_BYTES: usize = submit::TRANSFER_CHUNK_BYTES;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Device {
    epoch: u32,
}

impl Device {
    pub fn discover(backend: &mut impl Backend) -> Result<Self, Error> {
        let inventory = backend.inventory().map_err(backend_error)?;
        match inventory {
            Inventory {
                chipset: 0x174,
                epoch,
                resource_v2: true,
                bound_add_one: true,
            } if (1..=0x7fff_ffff).contains(&epoch) => Ok(Self { epoch }),
            _ => Err(Error::Unsupported),
        }
    }

    pub fn open<'a, B: Backend>(&self, backend: &'a mut B) -> Result<Context<'a, B>, Error> {
        if Self::discover(backend)? != *self {
            return Err(Error::Stale);
        }
        let token = backend
            .resource(
                Wire::new(Method::Open, u64::from(self.epoch), 0),
                Exchange::None,
            )
            .map_err(backend_error)
            .and_then(resource_reply)?;
        if token >> 32 != u64::from(self.epoch)
            || token & CONTEXT_LOW_MASK != 0
            || (token >> 20) & 0xfff == 0
        {
            return Err(Error::Protocol);
        }
        Ok(Context {
            backend,
            device: *self,
            token,
            objects: [None; SLOTS],
            generation: 0,
            phase: Phase::Ready,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Buffer(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fence {
    context: u64,
    point: u64,
}

impl Fence {
    pub fn point(self) -> u64 {
        self.point
    }
}

#[derive(Clone, Copy)]
struct Object {
    buffer: Buffer,
    bytes: u64,
    va: Option<u64>,
    placement: Placement,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Ready,
    Pending,
    Complete,
    Lost,
    Closed,
}

/// Serial client state for one task-owned resource context and one launch.
/// Drop never sends automatic cleanup requests or releases uncertain state.
pub struct Context<'a, B> {
    backend: &'a mut B,
    device: Device,
    token: u64,
    objects: [Option<Object>; SLOTS],
    generation: u64,
    phase: Phase,
}

impl<B: Backend> Context<'_, B> {
    pub fn allocate(&mut self, bytes: u64, placement: Placement) -> Result<Buffer, Error> {
        self.mutable()?;
        if bytes == 0 || bytes > MAX_OBJECT || bytes % PAGE != 0 {
            return Err(Error::Invalid);
        }
        let used = self
            .objects
            .iter()
            .flatten()
            .map(|object| object.bytes)
            .sum::<u64>();
        if used + bytes > MAX_TOTAL || self.objects.iter().all(Option::is_some) {
            return Err(Error::Busy);
        }
        let method = match placement {
            Placement::Local => Method::AllocLocal,
            Placement::Gart => Method::AllocGart,
        };
        let handle = self.call(method, self.token, bytes, Exchange::None)?;
        let slot = (handle & 7) as usize;
        let generation = (handle & CONTEXT_LOW_MASK) >> 3;
        if handle & !CONTEXT_LOW_MASK != self.token
            || generation <= self.generation
            || slot >= SLOTS
            || self.objects[slot].is_some()
        {
            return self.poison(Error::Protocol);
        }
        self.generation = generation;
        let buffer = Buffer(handle);
        self.objects[slot] = Some(Object {
            buffer,
            bytes,
            va: None,
            placement,
        });
        Ok(buffer)
    }

    pub fn bind(&mut self, buffer: Buffer, va: u64) -> Result<(), Error> {
        self.mutable()?;
        let object = self.object(buffer)?;
        let end = va.checked_add(object.bytes).ok_or(Error::Invalid)?;
        if va < VA_START || end > VA_END || va % PAGE != 0 {
            return Err(Error::Invalid);
        }
        if object.va.is_some()
            || self.objects.iter().flatten().any(|other| {
                other
                    .va
                    .is_some_and(|start| va < start + other.bytes && start < end)
            })
        {
            return Err(Error::Busy);
        }
        self.mutate(Method::Bind, buffer.0, va, Exchange::None)?;
        self.objects[buffer_slot(buffer)] = Some(Object {
            va: Some(va),
            ..object
        });
        Ok(())
    }

    pub fn unbind(&mut self, buffer: Buffer) -> Result<(), Error> {
        self.mutable()?;
        let object = self.object(buffer)?;
        let va = object.va.ok_or(Error::Invalid)?;
        self.mutate(Method::Unbind, buffer.0, va, Exchange::None)?;
        self.objects[buffer_slot(buffer)] = Some(Object { va: None, ..object });
        Ok(())
    }

    pub fn free(&mut self, buffer: Buffer) -> Result<(), Error> {
        self.mutable()?;
        if self.object(buffer)?.va.is_some() {
            return Err(Error::Busy);
        }
        self.mutate(Method::Free, buffer.0, 0, Exchange::None)?;
        self.objects[buffer_slot(buffer)] = None;
        Ok(())
    }

    /// Transfer one acknowledged staging chunk at a time. On error any
    /// earlier completed chunks remain written.
    pub fn copy_h2d(&mut self, buffer: Buffer, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.check_copy(buffer, offset, bytes.len())?;
        for (index, chunk) in bytes.chunks(EXCHANGE_BYTES).enumerate() {
            let offset = offset + (index * EXCHANGE_BYTES) as u64;
            self.mutate(
                Method::Upload,
                buffer.0,
                transfer_word(offset, chunk.len()),
                Exchange::Upload(chunk),
            )?;
        }
        Ok(())
    }

    /// Copy completed chunks into the destination. An unsuccessful chunk
    /// leaves that part of the destination unchanged.
    pub fn copy_d2h(&mut self, buffer: Buffer, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        self.check_copy(buffer, offset, bytes.len())?;
        let mut exchange = [0; EXCHANGE_BYTES];
        for (index, chunk) in bytes.chunks_mut(EXCHANGE_BYTES).enumerate() {
            let offset = offset + (index * EXCHANGE_BYTES) as u64;
            let staging = &mut exchange[..chunk.len()];
            self.mutate(
                Method::Download,
                buffer.0,
                transfer_word(offset, chunk.len()),
                Exchange::Download(staging),
            )?;
            chunk.copy_from_slice(staging);
        }
        Ok(())
    }

    pub fn launch_add_one(&mut self, buffer: Buffer) -> Result<Fence, Error> {
        self.mutable()?;
        if self.phase != Phase::Ready {
            return Err(Error::Busy);
        }
        let object = self.object(buffer)?;
        if object.va != Some(VA_START)
            || object.bytes != PAGE
            || object.placement != Placement::Local
        {
            return Err(Error::Invalid);
        }
        self.check_epoch()?;
        let record = submit::Record::new(
            self.token,
            submit::POINT,
            submit::Kernel::MesaSm86AddOne,
            &[submit::Scatter {
                object: buffer.0,
                offset: 0,
                bytes: PAGE as u32,
                access: submit::Access::ReadWrite,
            }],
        )
        .map_err(|_| Error::Invalid)?;
        let staging = record.encode();
        let result = self
            .backend
            .submit(
                submit::Wire::new(submit::Method::Submit, self.token, submit::POINT),
                &staging,
            )
            .map_err(backend_error)
            .and_then(resource_reply);
        let point = self.record(result)?;
        if point != submit::POINT {
            return self.poison(Error::Protocol);
        }
        // The acknowledgement is only publication. Keep buffers pinned and
        // deny mutations until Poll reports verified completion.
        self.phase = Phase::Pending;
        Ok(Fence {
            context: self.token,
            point,
        })
    }

    pub fn poll(&mut self, fence: Fence) -> Result<PointState, Error> {
        if fence.context != self.token || fence.point != submit::POINT {
            return Err(Error::Stale);
        }
        match self.phase {
            Phase::Pending | Phase::Complete => self.check_epoch()?,
            Phase::Lost => return Err(Error::Lost),
            Phase::Closed => return Err(Error::Stale),
            Phase::Ready => return Err(Error::Invalid),
        }
        if self.phase == Phase::Complete {
            return Ok(PointState::Complete);
        }
        let result = self
            .backend
            .poll(submit::Wire::new(
                submit::Method::Poll,
                fence.context,
                fence.point,
            ))
            .map_err(backend_error)
            .and_then(resource_reply);
        match self.record(result)? {
            0 => Ok(PointState::Pending),
            point if point == fence.point => {
                self.phase = Phase::Complete;
                Ok(PointState::Complete)
            }
            _ => self.poison(Error::Protocol),
        }
    }

    /// Perform up to `poll_limit` status calls. Timeout keeps the queue
    /// and all allocations live, so the same point can be polled again.
    pub fn synchronize(&mut self, fence: Fence, poll_limit: u32) -> Result<(), Error> {
        for _ in 0..poll_limit {
            if self.poll(fence)? == PointState::Complete {
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }

    pub fn close(&mut self) -> Result<(), Error> {
        self.mutable()?;
        if self.objects.iter().any(Option::is_some) {
            return Err(Error::Busy);
        }
        self.mutate(Method::Close, self.token, 0, Exchange::None)?;
        self.phase = Phase::Closed;
        Ok(())
    }

    fn object(&self, buffer: Buffer) -> Result<Object, Error> {
        self.objects
            .get(buffer_slot(buffer))
            .copied()
            .flatten()
            .filter(|object| object.buffer == buffer)
            .ok_or(Error::Stale)
    }

    fn mutable(&self) -> Result<(), Error> {
        match self.phase {
            Phase::Ready | Phase::Complete => Ok(()),
            Phase::Pending => Err(Error::Busy),
            Phase::Lost => Err(Error::Lost),
            Phase::Closed => Err(Error::Stale),
        }
    }

    fn check_copy(&self, buffer: Buffer, offset: u64, bytes: usize) -> Result<(), Error> {
        self.mutable()?;
        let object = self.object(buffer)?;
        if offset
            .checked_add(bytes as u64)
            .is_none_or(|end| end > object.bytes)
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    fn check_epoch(&mut self) -> Result<(), Error> {
        match Device::discover(self.backend) {
            Ok(device) if device == self.device => Ok(()),
            Ok(_) | Err(Error::Unsupported | Error::Stale | Error::Lost | Error::Protocol) => {
                self.poison(Error::Lost)
            }
            Err(error) => Err(error),
        }
    }

    fn call(
        &mut self,
        method: Method,
        target: u64,
        value: u64,
        exchange: Exchange<'_>,
    ) -> Result<u64, Error> {
        self.check_epoch()?;
        let result = self
            .backend
            .resource(Wire::new(method, target, value), exchange)
            .map_err(backend_error)
            .and_then(resource_reply);
        self.record(result)
    }

    fn mutate(
        &mut self,
        method: Method,
        target: u64,
        value: u64,
        exchange: Exchange<'_>,
    ) -> Result<(), Error> {
        if self.call(method, target, value, exchange)? != 0 {
            return self.poison(Error::Protocol);
        }
        Ok(())
    }

    fn record<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        match result {
            Err(error @ (Error::Lost | Error::Protocol | Error::Stale)) => self.poison(error),
            other => other,
        }
    }

    fn poison<T>(&mut self, error: Error) -> Result<T, Error> {
        self.phase = Phase::Lost;
        Err(error)
    }
}

fn buffer_slot(buffer: Buffer) -> usize {
    (buffer.0 & 7) as usize
}

fn transfer_word(offset: u64, bytes: usize) -> u64 {
    Transfer {
        object_offset: offset as u32,
        staging_offset: submit::TRANSFER_STAGING_OFFSET,
        bytes: bytes as u16,
    }
    .word()
}

fn backend_error(error: BackendError) -> Error {
    match error {
        BackendError::Uncertain => Error::Lost,
        BackendError::Rejected(error) => error,
    }
}

fn resource_reply(word: u64) -> Result<u64, Error> {
    match word {
        x if x == resource::Error::Invalid as u64 => Err(Error::Invalid),
        x if x == resource::Error::Unsupported as u64 => Err(Error::Unsupported),
        x if x == resource::Error::Busy as u64 => Err(Error::Busy),
        x if x == resource::Error::Lost as u64 => Err(Error::Lost),
        x if x == resource::Error::Stale as u64 => Err(Error::Stale),
        x if x == resource::Error::Denied as u64 => Err(Error::Denied),
        x if x >> 63 != 0 => Err(Error::Protocol),
        value => Ok(value),
    }
}
