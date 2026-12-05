// SPDX-License-Identifier: GPL-3.0-only
//! Bounded planning and lifetime policy for one PD53 resource-v2 context.
//! The future router must supply authenticated identities, a unique context
//! ID, an epoch-matched VAS, and actual RM/MMIO completion evidence.

use core::ops::Range;
use sex_gpu_nv::{
    compute_owned::{ComputePages, ExternalAddOne, ScratchPages},
    display_vram::GrVramReservation,
    gr_vm::{ExecutionResource, MappedExtent},
    pte::{Access, Aperture},
    Dma,
};
use sex_pdx::nvidia_gpu::{
    resource_v2::{self as r, Action, Error, Placement, Wire},
    submit_v2 as s,
};

/// These are slices of caller-owned leases. Construction does not authorize
/// the staging grant or qualify the DMA domain or host VRAM epoch.
pub(super) struct Arenas<'a> {
    local: &'a GrVramReservation,
    gart: &'a Dma<'a>,
    staging: &'a Dma<'a>,
}

impl<'a> Arenas<'a> {
    pub(super) fn new(
        local_lease: &'a GrVramReservation,
        gart: &'a Dma<'a>,
        staging: &'a Dma<'a>,
    ) -> Result<Self, Error> {
        let local = local_lease.extent();
        checked_extent(local.addr, local.size, 1 << 37)?;
        let gart_range = checked_extent(gart.bus, gart.len() as u64, 1 << 47)?;
        let staging_range = checked_extent(staging.bus, staging.len() as u64, 1 << 47)?;
        if local.size > r::MAX_TOTAL
            || gart.len() as u64 > r::MAX_TOTAL
            || staging.len() as u64 != r::STAGING_BYTES
            || overlaps(&gart_range, &staging_range)
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            local: local_lease,
            gart,
            staging,
        })
    }

    fn base_and_size(&self, placement: Placement) -> (u64, u64) {
        match placement {
            Placement::Local => {
                let extent = self.local.extent();
                (extent.addr, extent.size)
            }
            Placement::Gart => (self.gart.bus, self.gart.len() as u64),
        }
    }

    pub(super) fn execution_resource(
        &self,
        binding: Binding,
        access: Access,
    ) -> Result<ExecutionResource<'_>, sex_gpu_nv::Error> {
        let offset = binding.backing.offset;
        let bytes = offset..offset + binding.backing.bytes;
        let (base, capacity) = self.base_and_size(binding.backing.placement);
        if bytes.end > capacity || base + offset != binding.backing.physical.start {
            return Err(sex_gpu_nv::Error::Gsp("resource binding outside its arena"));
        }
        match binding.backing.placement {
            Placement::Local => ExecutionResource::vram(self.local, bytes, binding.va, access),
            Placement::Gart => ExecutionResource::coherent(self.gart, bytes, binding.va, access),
        }
    }
}

fn checked_extent(start: u64, bytes: u64, limit: u64) -> Result<Range<u64>, Error> {
    if start == 0
        || start % r::PAGE != 0
        || bytes == 0
        || bytes % r::PAGE != 0
        || start.checked_add(bytes).is_none_or(|end| end > limit)
    {
        return Err(Error::Invalid);
    }
    Ok(start..start + bytes)
}

fn overlaps(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Region {
    start: u64,
    bytes: u64,
}

impl Region {
    pub(super) fn bytes(self) -> Range<u64> {
        self.start..self.start + self.bytes
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Backing {
    pub(super) placement: Placement,
    offset: u64,
    bytes: u64,
    pub(super) physical: Region,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Binding {
    pub(super) handle: u64,
    pub(super) va: u64,
    pub(super) backing: Backing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HardwareOp {
    Allocate {
        handle: u64,
        backing: Backing,
    },
    Free {
        handle: u64,
        backing: Backing,
    },
    Bind(Binding),
    Unbind(Binding),
    Upload {
        object: Region,
        staging: Region,
        placement: Placement,
    },
    Download {
        object: Region,
        staging: Region,
        placement: Placement,
    },
    Close,
}

#[derive(Clone, Copy)]
struct Object {
    handle: u64,
    backing: Backing,
    va: Option<u64>,
}

impl Object {
    fn binding(self) -> Option<Binding> {
        Some(Binding {
            handle: self.handle,
            va: self.va?,
            backing: self.backing,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ExecutionTicket {
    token: u64,
    sequence: u64,
}

pub(super) struct Execution<'a> {
    pub(super) ticket: ExecutionTicket,
    bindings: [Option<Binding>; r::SLOTS],
    arenas: &'a Arenas<'a>,
}

impl Execution<'_> {
    pub(super) fn bindings(&self) -> impl Iterator<Item = Binding> + '_ {
        self.bindings.iter().flatten().copied()
    }

    pub(super) fn resources(
        &self,
        access: Access,
    ) -> impl Iterator<Item = Result<ExecutionResource<'_>, sex_gpu_nv::Error>> + '_ {
        self.bindings
            .iter()
            .flatten()
            .map(move |&binding| self.arenas.execution_resource(binding, access))
    }
}

pub(super) struct PrimaryPage<'a> {
    token: u64,
    binding: Binding,
    pub(super) shader: ExternalAddOne<'a>,
}

pub(super) struct BoundLaunch<'a> {
    pub(super) execution: Execution<'a>,
    pub(super) binding: Binding,
    pub(super) submission: s::Submission,
    pub(super) shader: &'a ExternalAddOne<'a>,
}

impl BoundLaunch<'_> {
    /// The exact committed LOCAL subrange. A backend must use this lease,
    /// rather than a separate fixture allocation, for the external page.
    pub(super) fn local_lease(&self) -> (&GrVramReservation, Range<u64>) {
        let backing = self.binding.backing;
        (
            self.execution.arenas.local,
            backing.offset..backing.offset + backing.bytes,
        )
    }
}

pub(super) enum ExecutionOutcome {
    /// No work was published, or retirement was independently proved.
    Retired,
    Uncertain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Ready,
    Pending(ExecutionTicket),
    Closed,
    Lost,
}

pub(super) struct Engine<'a> {
    owner: (u32, u32),
    epoch: u32,
    context: r::Context,
    arenas: Arenas<'a>,
    objects: [Option<Object>; r::SLOTS],
    state: State,
    execution_sequence: u64,
    uncertain: Option<HardwareOp>,
}

impl<'a> Engine<'a> {
    /// Reserve one protocol context from already-owned backing. The caller
    /// must provision a private VAS and staging grant before replying OPEN.
    /// Supply every other span in the VAS and keep slot 15 reserved whenever
    /// those spans change. Keep all backing through verified retirement or reset.
    pub(super) fn open(
        owner: (u32, u32),
        epoch: u32,
        unique_id: u16,
        wire: Wire,
        native_spans: &[MappedExtent],
        arenas: Arenas<'a>,
    ) -> Result<Self, Error> {
        let context = r::Context::open(owner, epoch, unique_id, wire)?;
        validate_native_spans(&arenas, native_spans)?;
        Ok(Self {
            owner,
            epoch,
            context,
            arenas,
            objects: [None; r::SLOTS],
            state: State::Ready,
            execution_sequence: 0,
            uncertain: None,
        })
    }

    pub(super) fn token(&self) -> u64 {
        self.context.token()
    }

    pub(super) fn protocol(&self) -> &r::Context {
        &self.context
    }

    pub(super) fn submit_staging(&self) -> Region {
        Region {
            start: self.arenas.staging.bus,
            bytes: s::MAX_RECORD_BYTES as u64,
        }
    }

    pub(super) fn stage_primary(
        &self,
        handle: u64,
        pages: &mut ComputePages<'_>,
        scratch: &ScratchPages<'_>,
        classes: &[u32],
        input: u32,
        fence: u32,
    ) -> Result<PrimaryPage<'a>, Error> {
        if self.state != State::Ready {
            return Err(Error::Busy);
        }
        let binding = self.primary_binding(handle)?;
        let offset = binding.backing.offset;
        let shader = pages
            .stage_external_add_one_gr_vram(
                classes,
                input,
                fence,
                scratch,
                self.arenas.local,
                offset..offset + r::PAGE,
            )
            .map_err(|_| Error::Invalid)?;
        Ok(PrimaryPage {
            token: self.token(),
            binding,
            shader,
        })
    }

    pub(super) fn check_primary(&self, primary: &PrimaryPage<'_>) -> Result<(), Error> {
        if primary.token != self.token()
            || self.primary_binding(primary.binding.handle)? != primary.binding
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    fn primary_binding(&self, handle: u64) -> Result<Binding, Error> {
        let metadata = self
            .context
            .bound_resource(self.owner, self.epoch, self.token(), handle)?;
        if metadata.va != r::VA_START
            || metadata.bytes != r::PAGE
            || metadata.placement != Placement::Local
        {
            return Err(Error::Unsupported);
        }
        let binding = self
            .objects
            .iter()
            .flatten()
            .find(|obj| obj.handle == handle)
            .and_then(|object| object.binding())
            .ok_or(Error::Lost)?;
        if binding.va != metadata.va
            || binding.backing.bytes != metadata.bytes
            || binding.backing.placement != metadata.placement
        {
            return Err(Error::Lost);
        }
        Ok(binding)
    }

    pub(super) fn submit_bound(
        &mut self,
        queue: &mut s::Queue,
        owner: (u32, u32),
        epoch: u32,
        wire: s::Wire,
        staging: &[u8; s::MAX_RECORD_BYTES],
        primary: &PrimaryPage<'_>,
        native_spans: &[MappedExtent],
        publish: impl FnOnce(&BoundLaunch<'_>) -> Result<(), Error>,
    ) -> Result<(u64, Option<ExecutionTicket>), Error> {
        self.authenticate(owner, epoch)?;
        self.check_primary(primary)?;
        let mut started = None;
        let token = self.token();
        let point = queue.submit(&self.context, owner, epoch, wire, staging, |submission| {
            if self.state != State::Ready {
                return Err(Error::Busy);
            }
            let execution = execution_candidate(
                &self.arenas,
                &self.objects,
                token,
                self.execution_sequence,
                native_spans,
            )?;
            let binding = primary.binding;
            if submission.binding.handle != binding.handle
                || submission.binding.va != binding.va
                || submission.binding.bytes != binding.backing.bytes
                || submission.binding.placement != binding.backing.placement
                || !execution.bindings().any(|current| current == binding)
            {
                return Err(Error::Stale);
            }
            let ticket = execution.ticket;
            self.execution_sequence = ticket.sequence;
            self.state = State::Pending(ticket);
            let result = publish(&BoundLaunch {
                execution,
                binding,
                submission,
                shader: &primary.shader,
            });
            match result {
                Ok(()) => started = Some(ticket),
                Err(Error::Lost) => self.state = State::Lost,
                Err(_) => self.state = State::Ready,
            }
            result
        });
        if point == Err(Error::Lost) {
            self.state = State::Lost;
        }
        point.map(|point| (point, started))
    }

    pub(super) fn allocation_count(&self) -> usize {
        self.objects.iter().flatten().count()
    }

    pub(super) fn owner_epoch(&self) -> ((u32, u32), u32) {
        (self.owner, self.epoch)
    }

    pub(super) fn validate_open(&self, wire: Wire) -> Result<(), Error> {
        let id = ((self.token() >> 20) & 0xfff) as u16;
        r::Context::open(self.owner, self.epoch, id, wire).map(|_| ())
    }

    /// Retain every arena and object while withdrawing protocol authority.
    pub(super) fn quarantine(&mut self) {
        self.state = State::Lost;
    }

    fn authenticate(&mut self, owner: (u32, u32), epoch: u32) -> Result<(), Error> {
        if owner != self.owner {
            return Err(Error::Denied);
        }
        if epoch != self.epoch {
            self.state = State::Lost;
        }
        match self.state {
            State::Ready | State::Pending(_) => Ok(()),
            State::Closed | State::Lost => Err(Error::Lost),
        }
    }

    /// Validate a wire request and execute its hardware plan synchronously.
    /// The backend must return success only after proof of the requested
    /// effect, including GPU visibility or invalidation where applicable.
    /// An ordinary error guarantees no effect. Lost retains the previous
    /// objects and the attempted operation in the poisoned epoch.
    pub(super) fn transact(
        &mut self,
        owner: (u32, u32),
        epoch: u32,
        wire: Wire,
        execute: impl FnOnce(HardwareOp, &Arenas<'_>) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        self.authenticate(owner, epoch)?;
        if self.state != State::Ready {
            return Err(Error::Busy);
        }
        let mut next = self.objects;
        let reply = self.context.transact(owner, epoch, wire, |action| {
            let op = plan(&self.arenas, &mut next, action)?;
            match execute(op, &self.arenas) {
                Ok(()) => {
                    self.objects = next;
                    if op == HardwareOp::Close {
                        self.state = State::Closed;
                    }
                    Ok(())
                }
                Err(Error::Lost) => {
                    self.uncertain = Some(op);
                    self.state = State::Lost;
                    Err(Error::Lost)
                }
                Err(error) => Err(error),
            }
        });
        if reply == Err(Error::Lost) {
            self.state = State::Lost;
        }
        reply
    }

    /// Reserve a GPU execution interval. Check the actual non-resource spans,
    /// including runtime placements, against the entire reserved VA window.
    /// Holds every resource operation until completion evidence is supplied.
    pub(super) fn begin_execution(
        &mut self,
        owner: (u32, u32),
        epoch: u32,
        native_spans: &[MappedExtent],
    ) -> Result<Execution<'_>, Error> {
        self.authenticate(owner, epoch)?;
        if self.state != State::Ready {
            return Err(Error::Busy);
        }
        let execution = execution_candidate(
            &self.arenas,
            &self.objects,
            self.token(),
            self.execution_sequence,
            native_spans,
        )?;
        self.execution_sequence = execution.ticket.sequence;
        self.state = State::Pending(execution.ticket);
        Ok(execution)
    }

    /// # Safety
    /// Retired requires proof from the same GPU epoch and execution identity
    /// that no channel or GPU engine can still access these resources. A
    /// timeout, uncertain publication or incomplete teardown requires Uncertain.
    pub(super) unsafe fn finish_execution(
        &mut self,
        ticket: ExecutionTicket,
        outcome: ExecutionOutcome,
    ) -> Result<(), Error> {
        match self.state {
            State::Pending(expected) if ticket == expected => {
                self.state = match outcome {
                    ExecutionOutcome::Retired => State::Ready,
                    ExecutionOutcome::Uncertain => State::Lost,
                };
                if self.state == State::Lost {
                    Err(Error::Lost)
                } else {
                    Ok(())
                }
            }
            State::Lost | State::Closed => Err(Error::Lost),
            _ => Err(Error::Stale),
        }
    }
}

fn execution_candidate<'a>(
    arenas: &'a Arenas<'a>,
    objects: &[Option<Object>; r::SLOTS],
    token: u64,
    previous_sequence: u64,
    native_spans: &[MappedExtent],
) -> Result<Execution<'a>, Error> {
    validate_native_spans(arenas, native_spans)?;
    let bindings = objects.map(|entry| entry.and_then(Object::binding));
    if bindings.iter().all(Option::is_none) {
        return Err(Error::Invalid);
    }
    let sequence = previous_sequence.checked_add(1).ok_or(Error::Busy)?;
    Ok(Execution {
        ticket: ExecutionTicket { token, sequence },
        bindings,
        arenas,
    })
}

fn validate_native_spans(arenas: &Arenas<'_>, native_spans: &[MappedExtent]) -> Result<(), Error> {
    let (local_start, local_bytes) = arenas.base_and_size(Placement::Local);
    let (gart_start, gart_bytes) = arenas.base_and_size(Placement::Gart);
    let local = local_start..local_start + local_bytes;
    let gart = gart_start..gart_start + gart_bytes;
    let staging = arenas.staging.bus..arenas.staging.bus + r::STAGING_BYTES;
    if native_spans.is_empty()
        || native_spans.iter().any(|span| {
            let aliases = match span.aperture {
                Aperture::LocalVideo => overlaps(&span.backing, &local),
                Aperture::CoherentSystem => {
                    overlaps(&span.backing, &gart) || overlaps(&span.backing, &staging)
                }
            };
            aliases
                || span
                    .backing
                    .end
                    .checked_sub(span.backing.start)
                    .is_none_or(|bytes| !r::clears_resource_window(span.gpu_va, bytes))
        })
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

fn plan(
    arenas: &Arenas<'_>,
    objects: &mut [Option<Object>; r::SLOTS],
    action: Action,
) -> Result<HardwareOp, Error> {
    let handle = match action {
        Action::Allocate { handle, .. }
        | Action::Free { handle }
        | Action::Bind { handle, .. }
        | Action::Unbind { handle, .. }
        | Action::Upload { handle, .. }
        | Action::Download { handle, .. } => handle,
        Action::Close => return Ok(HardwareOp::Close),
    };
    let index = (handle & 7) as usize;
    let slot = objects.get(index).ok_or(Error::Lost)?;
    if let Action::Allocate {
        placement, bytes, ..
    } = action
    {
        if slot.is_some() {
            return Err(Error::Lost);
        }
        let (base, capacity) = arenas.base_and_size(placement);
        let last = capacity.checked_sub(bytes).ok_or(Error::Busy)?;
        let offset = (0..=last)
            .step_by(r::PAGE as usize)
            .find(|&start| {
                let proposed = start..start + bytes;
                objects.iter().flatten().all(|obj| {
                    let existing = obj.backing;
                    existing.placement != placement
                        || !overlaps(
                            &proposed,
                            &(existing.offset..existing.offset + existing.bytes),
                        )
                })
            })
            .ok_or(Error::Busy)?;
        let backing = Backing {
            placement,
            offset,
            bytes,
            physical: Region {
                start: base + offset,
                bytes,
            },
        };
        objects[index] = Some(Object {
            handle,
            backing,
            va: None,
        });
        return Ok(HardwareOp::Allocate { handle, backing });
    }

    let object = objects[index]
        .as_mut()
        .filter(|object| object.handle == handle)
        .ok_or(Error::Lost)?;
    let backing = object.backing;
    match action {
        Action::Free { .. } => {
            objects[index] = None;
            Ok(HardwareOp::Free { handle, backing })
        }
        Action::Bind { va, .. } => {
            object.va = Some(va);
            Ok(HardwareOp::Bind(Binding {
                handle,
                va,
                backing,
            }))
        }
        Action::Unbind { va, .. } => {
            object.va = None;
            Ok(HardwareOp::Unbind(Binding {
                handle,
                va,
                backing,
            }))
        }
        Action::Upload { transfer, .. } | Action::Download { transfer, .. } => {
            let bytes = u64::from(transfer.bytes);
            let object = Region {
                start: backing.physical.start + u64::from(transfer.object_offset),
                bytes,
            };
            let staging = Region {
                start: arenas.staging.bus + u64::from(transfer.staging_offset),
                bytes,
            };
            let placement = backing.placement;
            if matches!(action, Action::Upload { .. }) {
                Ok(HardwareOp::Upload {
                    object,
                    staging,
                    placement,
                })
            } else {
                Ok(HardwareOp::Download {
                    object,
                    staging,
                    placement,
                })
            }
        }
        _ => Err(Error::Lost),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use r::{Method, Transfer};
    use sex_gpu_nv::{
        boot::Report,
        display_vram::{DisplayVram, HostVramEpoch},
        head_state::HeadModes,
        layout::FbLayout,
        pte::Aperture,
        rm::{StaticInfo, STATIC_INFO_SIZE},
    };

    const OWNER: (u32, u32) = (8, 9);
    const EPOCH: u32 = 3;
    const PAGE: usize = r::PAGE as usize;

    pub(crate) fn fixture(test: impl FnOnce(Engine<'_>)) {
        fixture_with_tables(|engine, _| test(engine));
    }

    pub(crate) fn fixture_with_tables(test: impl FnOnce(Engine<'_>, &GrVramReservation)) {
        fixture_with_arenas(|arenas, tables| {
            let engine = Engine::open(
                OWNER,
                EPOCH,
                1,
                Wire::new(Method::Open, EPOCH.into(), 0),
                &[native_span(0x0060_0000, 8)],
                arenas,
            )
            .unwrap();
            test(engine, tables);
        });
    }

    pub(crate) fn fixture_with_arenas(test: impl FnOnce(Arenas<'_>, &GrVramReservation)) {
        let fb = 8u64 << 30;
        let base = 0x0208_0000u64;
        let mut bytes = [0; STATIC_INFO_SIZE];
        bytes[840..844].copy_from_slice(&1u32.to_le_bytes());
        bytes[848..856].copy_from_slice(&base.to_le_bytes());
        bytes[856..864].copy_from_slice(&(base + 0x7fffff).to_le_bytes());
        bytes[848 + 28] = 1;
        bytes[848 + 29] = 1;
        bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
        bytes[2088..2096].copy_from_slice(&(base + 0x700000).to_le_bytes());
        let info = StaticInfo::parse(&bytes).unwrap();
        let report = Report {
            chipset: 0x174,
            fb_size: fb,
            init_done: true,
            vga_workspace_raw: Some(0),
            layout: FbLayout::compute(fb, None, 1 << 20, 36 << 20).unwrap(),
            ..Report::default()
        };
        let heads = HeadModes {
            ip_version: 0x04010000,
            present: 15,
            sleep: 15,
            snooze: 0,
            awake: 0,
        };
        let mut allocator = DisplayVram::default();
        let mut epoch = unsafe {
            HostVramEpoch::establish(&mut allocator, &info, &report, Some(true), heads, &[])
        }
        .unwrap();
        let tables = epoch
            .reserve_gr_context(sex_gpu_nv::gr_vm::TABLE_PAGES as u64 * r::PAGE, r::PAGE)
            .unwrap();
        let local = epoch.reserve_gr_context(r::MAX_TOTAL, r::PAGE).unwrap();
        let mut gart_bytes = [0; r::MAX_TOTAL as usize];
        let mut staging_bytes = [0; PAGE];
        let gart = Dma::new(&mut gart_bytes, 0x1000_0000);
        let staging = Dma::new(&mut staging_bytes, 0x2000_0000);
        let arenas = Arenas::new(&local, &gart, &staging).unwrap();
        test(arenas, &tables);
    }

    fn run(engine: &mut Engine<'_>, method: Method, target: u64, value: u64) -> Result<u64, Error> {
        engine.transact(
            OWNER,
            EPOCH,
            Wire::new(method, target, value),
            |_, _| Ok(()),
        )
    }

    fn native_span(va: u64, pages: u64) -> MappedExtent {
        MappedExtent {
            gpu_va: va,
            backing: 0x4000_0000..0x4000_0000 + pages * r::PAGE,
            aperture: Aperture::CoherentSystem,
            access: Access::ReadOnly,
            privileged: false,
        }
    }

    #[test]
    fn allocates_exact_six_object_peak_with_disjoint_backing_and_slot_15_va() {
        fixture(|mut engine| {
            let token = engine.token();
            let mut va = r::VA_START;
            let mut previous: [Option<Backing>; r::SLOTS] = [None; r::SLOTS];
            for (i, kib) in [4, 32, 128, 4, 64, 16].into_iter().enumerate() {
                let method = if i < 4 {
                    Method::AllocLocal
                } else {
                    Method::AllocGart
                };
                let bytes = kib * 1024;
                let handle = engine
                    .transact(OWNER, EPOCH, Wire::new(method, token, bytes), |op, _| {
                        let HardwareOp::Allocate { backing, .. } = op else {
                            panic!("expected allocation")
                        };
                        assert_eq!(
                            backing.physical.bytes().end - backing.physical.bytes().start,
                            bytes
                        );
                        for old in previous.iter().flatten() {
                            assert!(
                                backing.placement != old.placement
                                    || !overlaps(&backing.physical.bytes(), &old.physical.bytes())
                            );
                        }
                        previous[i] = Some(backing);
                        Ok(())
                    })
                    .unwrap();
                engine
                    .transact(
                        OWNER,
                        EPOCH,
                        Wire::new(Method::Bind, handle, va),
                        |op, arenas| {
                            let HardwareOp::Bind(binding) = op else {
                                panic!("expected bind")
                            };
                            assert_eq!(binding.va, va);
                            assert!(arenas
                                .execution_resource(binding, Access::ReadWrite)
                                .is_ok());
                            Ok(())
                        },
                    )
                    .unwrap();
                va += bytes;
            }
            assert_eq!(va - r::VA_START, r::MAX_TOTAL);
            assert_eq!(
                run(&mut engine, Method::AllocLocal, token, r::PAGE),
                Err(Error::Busy)
            );
            assert_eq!(run(&mut engine, Method::Close, token, 0), Err(Error::Busy));
            let execution = engine
                .begin_execution(OWNER, EPOCH, &[native_span(0x0060_0000, 8)])
                .unwrap();
            assert_eq!(
                execution
                    .resources(Access::ReadOnly)
                    .filter(Result::is_ok)
                    .count(),
                r::SLOTS
            );
        });
    }

    #[test]
    fn pending_execution_blocks_mutations_and_stale_receipts_do_not_unlock() {
        fixture(|mut engine| {
            let token = engine.token();
            let handle = run(&mut engine, Method::AllocLocal, token, r::PAGE).unwrap();
            assert_eq!(run(&mut engine, Method::Bind, handle, r::VA_START), Ok(0));
            for span in [
                native_span(r::VA_START - r::PAGE, 2),
                native_span(r::VA_END - r::PAGE, 1),
            ] {
                assert_eq!(
                    engine.begin_execution(OWNER, EPOCH, &[span]).err(),
                    Some(Error::Invalid)
                );
            }
            let spans = [native_span(0x0180_0000, 1)];
            let ticket = engine.begin_execution(OWNER, EPOCH, &spans).unwrap().ticket;
            assert_eq!(
                run(&mut engine, Method::Unbind, handle, r::VA_START),
                Err(Error::Busy)
            );
            assert_eq!(
                unsafe { engine.finish_execution(ticket, ExecutionOutcome::Retired) },
                Ok(())
            );
            let next = engine.begin_execution(OWNER, EPOCH, &spans).unwrap().ticket;
            assert_eq!(
                unsafe { engine.finish_execution(ticket, ExecutionOutcome::Retired) },
                Err(Error::Stale)
            );
            assert_eq!(
                run(&mut engine, Method::Unbind, handle, r::VA_START),
                Err(Error::Busy)
            );
            assert_eq!(
                unsafe { engine.finish_execution(next, ExecutionOutcome::Uncertain) },
                Err(Error::Lost)
            );
            assert_eq!(
                run(&mut engine, Method::Unbind, handle, r::VA_START),
                Err(Error::Lost)
            );
            assert_eq!(engine.objects[0].unwrap().va, Some(r::VA_START));
        });
    }

    #[test]
    fn callback_failure_rolls_back_or_retains_ambiguous_plan() {
        fixture(|mut engine| {
            let token = engine.token();
            let wire = Wire::new(Method::AllocLocal, token, r::PAGE);
            assert_eq!(
                engine.transact((8, 10), EPOCH, wire, |_, _| panic!()),
                Err(Error::Denied)
            );
            assert_eq!(
                engine.transact(OWNER, EPOCH, wire, |_, _| Err(Error::Busy)),
                Err(Error::Busy)
            );
            assert!(engine.objects[0].is_none());
            let handle = run(&mut engine, Method::AllocLocal, token, r::PAGE).unwrap();
            let free = Wire::new(Method::Free, handle, 0);
            assert_eq!(
                engine.transact(OWNER, EPOCH, free, |_, _| Err(Error::Lost)),
                Err(Error::Lost)
            );
            assert_eq!(engine.objects[0].unwrap().handle, handle);
            assert!(
                matches!(engine.uncertain, Some(HardwareOp::Free { handle: held, .. }) if held == handle)
            );
            assert_eq!(
                engine.transact(OWNER, EPOCH, wire, |_, _| panic!()),
                Err(Error::Lost)
            );
        });
    }

    #[test]
    fn arena_limits_and_dma_aliases_are_checked_before_backend_admission() {
        fixture(|engine| {
            let local = engine.arenas.local;
            let mut gart = [0; 2 * PAGE];
            let mut staging = [0; PAGE];
            let gart = Dma::new(&mut gart, 0x1000_0000);
            let aliased = Dma::new(&mut staging, 0x1000_1000);
            assert!(matches!(
                Arenas::new(local, &gart, &aliased),
                Err(Error::Invalid)
            ));
            let staging = Dma::new(&mut staging, 0x1000_2000);
            let aliased_native = [native_span(r::VA_START, 1)];
            assert!(matches!(
                Engine::open(
                    OWNER,
                    EPOCH,
                    2,
                    Wire::new(Method::Open, EPOCH.into(), 0),
                    &aliased_native,
                    Arenas::new(local, &gart, &staging).unwrap(),
                ),
                Err(Error::Invalid)
            ));
            let arenas = Arenas::new(local, &gart, &staging).unwrap();
            let mut engine = Engine::open(
                OWNER,
                EPOCH,
                2,
                Wire::new(Method::Open, EPOCH.into(), 0),
                &[native_span(0x0060_0000, 8)],
                arenas,
            )
            .unwrap();
            let token = engine.token();
            let allocate = Wire::new(Method::AllocGart, token, 3 * r::PAGE);
            assert_eq!(
                engine.transact(OWNER, EPOCH, allocate, |_, _| panic!(
                    "backing not available"
                )),
                Err(Error::Busy)
            );
            let close = Wire::new(Method::Close, token, 0);
            assert_eq!(
                engine.transact(OWNER, EPOCH, close, |op, _| {
                    assert_eq!(op, HardwareOp::Close);
                    Ok(())
                }),
                Ok(0)
            );
            assert_eq!(
                engine.transact(OWNER, EPOCH, close, |_, _| panic!("closed context")),
                Err(Error::Lost)
            );
        });
    }

    #[test]
    fn native_backing_cannot_alias_local_gart_or_staging() {
        fixture(|mut engine| {
            let token = engine.token();
            let handle = run(&mut engine, Method::AllocLocal, token, r::PAGE).unwrap();
            assert_eq!(run(&mut engine, Method::Bind, handle, r::VA_START), Ok(0));
            let local = engine.arenas.local.extent();
            let gart = engine.arenas.gart.bus;
            let staging = engine.arenas.staging.bus;
            for (aperture, start) in [
                (Aperture::LocalVideo, local.addr + r::PAGE),
                (Aperture::CoherentSystem, gart + r::PAGE),
                (Aperture::CoherentSystem, staging),
            ] {
                let aliased = MappedExtent {
                    aperture,
                    backing: start..start + r::PAGE,
                    ..native_span(0x0060_0000, 1)
                };
                assert_eq!(
                    engine.begin_execution(OWNER, EPOCH, &[aliased]).err(),
                    Some(Error::Invalid)
                );
            }
            // The same address numbers in different apertures do not alias.
            let cross_aperture = MappedExtent {
                aperture: Aperture::CoherentSystem,
                backing: local.addr..local.addr + r::PAGE,
                ..native_span(0x0060_0000, 1)
            };
            assert!(engine
                .begin_execution(OWNER, EPOCH, &[cross_aperture])
                .is_ok());
        });
    }

    #[test]
    fn transfers_use_only_validated_subranges_and_reuse_requires_a_new_handle() {
        fixture(|mut engine| {
            let token = engine.token();
            let handle = run(&mut engine, Method::AllocGart, token, r::PAGE).unwrap();
            let transfer = Transfer {
                object_offset: 127,
                staging_offset: 63,
                bytes: 255,
            };
            for method in [Method::Upload, Method::Download] {
                engine
                    .transact(
                        OWNER,
                        EPOCH,
                        Wire::new(method, handle, transfer.word()),
                        |op, _| {
                            let (object, staging, placement) = match op {
                                HardwareOp::Upload {
                                    object,
                                    staging,
                                    placement,
                                } if method == Method::Upload => (object, staging, placement),
                                HardwareOp::Download {
                                    object,
                                    staging,
                                    placement,
                                } if method == Method::Download => (object, staging, placement),
                                _ => panic!("unexpected transfer"),
                            };
                            assert_eq!(placement, Placement::Gart);
                            assert_eq!(object.bytes(), 0x1000_007f..0x1000_017e);
                            assert_eq!(staging.bytes(), 0x2000_003f..0x2000_013e);
                            Ok(())
                        },
                    )
                    .unwrap();
            }
            let invalid = Transfer {
                object_offset: r::PAGE as u32,
                ..transfer
            };
            assert_eq!(
                engine.transact(
                    OWNER,
                    EPOCH,
                    Wire::new(Method::Upload, handle, invalid.word()),
                    |_, _| panic!()
                ),
                Err(Error::Invalid)
            );
            let backing = engine.objects[0].unwrap().backing;
            run(&mut engine, Method::Free, handle, 0).unwrap();
            let second = run(&mut engine, Method::AllocGart, token, r::PAGE).unwrap();
            assert_ne!(second, handle);
            assert_eq!(engine.objects[0].unwrap().backing, backing);
            assert_eq!(run(&mut engine, Method::Free, handle, 0), Err(Error::Stale));
            assert_eq!(
                engine.transact(
                    OWNER,
                    EPOCH + 1,
                    Wire::new(Method::Free, second, 0),
                    |_, _| panic!()
                ),
                Err(Error::Lost)
            );
            assert_eq!(run(&mut engine, Method::Free, second, 0), Err(Error::Lost));
        });
    }
}
