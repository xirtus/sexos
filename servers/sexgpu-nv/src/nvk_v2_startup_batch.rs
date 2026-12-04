// SPDX-License-Identifier: GPL-3.0-only
//! Private startup batching for an unpublished GR execution hierarchy.
//! Staged words are local bookkeeping. They are never PDX acknowledgements.

use super::{
    nvk_resource_v2::{Arenas, Engine, Execution, ExecutionOutcome, HardwareOp, PrimaryPage},
    nvk_resource_v2_inbox::{Adapter, Backend, BoundBackend, Scope},
    nvk_v2_r535::{Fixture, RootReceipt},
};
use sex_gpu_nv::{
    compute_owned::{ComputePages, ExternalAddOne, ScratchPages},
    display_vram::GrVramReservation,
    gr_channel_context::ChannelPlan,
    gr_vm::{MappedExtent, R535LocalImage},
    Dma,
};
use sex_pdx::nvidia_gpu::resource_v2::{self as r, Error, Method, Placement, Wire};

const RETAINED_KIB: [u64; 5] = [4, 32, 128, 4, 64];

/// The measured NVK startup shape. The first four BOs are LOCAL, the fifth
/// is GART, and a sixth GART push BO may use 4 through 16 KiB.
pub(super) struct StartupLayout {
    push_kib: Option<u64>,
}

impl StartupLayout {
    pub(super) fn new(push_kib: Option<u64>) -> Result<Self, Error> {
        if push_kib.is_some_and(|kib| !(4..=16).contains(&kib) || kib % 4 != 0) {
            return Err(Error::Invalid);
        }
        Ok(Self { push_kib })
    }

    fn count(&self) -> usize {
        RETAINED_KIB.len() + usize::from(self.push_kib.is_some())
    }

    fn entries(&self) -> impl Iterator<Item = (Placement, u64)> + '_ {
        RETAINED_KIB
            .into_iter()
            .chain(self.push_kib)
            .enumerate()
            .map(|(index, kib)| {
                let placement = if index < 4 {
                    Placement::Local
                } else {
                    Placement::Gart
                };
                (placement, kib * 1024)
            })
    }

    fn check_bindings(&self, execution: &Execution<'_>) -> Result<(), Error> {
        if execution.bindings().count() != self.count() {
            return Err(Error::Busy);
        }
        let mut va = r::VA_START;
        for (placement, bytes) in self.entries() {
            if !execution.bindings().any(|binding| {
                let physical = binding.backing.physical.bytes();
                binding.va == va
                    && physical.end - physical.start == bytes
                    && binding.backing.placement == placement
            }) {
                return Err(Error::Invalid);
            }
            va += bytes;
        }
        Ok(())
    }
}

pub(super) struct StagedWord(u64);

impl StagedWord {
    /// Token or handle for a later record within this private batch.
    pub(super) fn next_target(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Unopened,
    Collecting,
    Published(Scope),
    Activated,
    Lost,
}

pub(super) struct StartupBatch<'a> {
    engine: Option<Engine<'a>>,
    layout: StartupLayout,
    state: State,
}

impl<'a> StartupBatch<'a> {
    /// Accept a fresh, private engine whose context has never been published.
    pub(super) fn new(engine: Engine<'a>, layout: StartupLayout) -> Self {
        Self {
            engine: Some(engine),
            layout,
            state: State::Unopened,
        }
    }

    fn engine(&mut self) -> Result<&mut Engine<'a>, Error> {
        self.engine.as_mut().ok_or(Error::Lost)
    }

    fn lose(&mut self) {
        self.state = State::Lost;
        if let Some(engine) = self.engine.as_mut() {
            engine.quarantine();
        }
    }

    /// Plan a record without allocating physical memory, writing tables,
    /// granting staging access or completing a live v2 wire call.
    pub(super) fn stage(
        &mut self,
        owner: (u32, u32),
        epoch: u32,
        wire: Wire,
    ) -> Result<StagedWord, Error> {
        let (expected_owner, expected_epoch) = self.engine()?.owner_epoch();
        if owner != expected_owner {
            return Err(Error::Denied);
        }
        if epoch != expected_epoch {
            self.lose();
            return Err(Error::Lost);
        }
        match self.state {
            State::Unopened => {
                self.engine()?.validate_open(wire)?;
                let token = self.engine()?.token();
                self.state = State::Collecting;
                Ok(StagedWord(token))
            }
            State::Collecting => self
                .engine()?
                .transact(owner, epoch, wire, |op, _| match op {
                    HardwareOp::Allocate { .. }
                    | HardwareOp::Free { .. }
                    | HardwareOp::Bind(_)
                    | HardwareOp::Unbind(_) => Ok(()),
                    _ => Err(Error::Unsupported),
                })
                .map(StagedWord),
            State::Published(_) => Err(Error::Busy),
            State::Activated | State::Lost => Err(Error::Lost),
        }
    }

    /// Supply the actual native mappings and a publishing routine that stages
    /// one unpublished hierarchy. It returns only after exact root readback.
    ///
    /// # Safety
    /// Successful publication installed this exact execution snapshot and
    /// no channel was ever allowed to reference it during this operation.
    /// An ordinary error must guarantee no modification or publication of
    /// any hardware-owned state. An ambiguous result must return Lost.
    pub(super) unsafe fn publish(
        &mut self,
        native_spans: &[MappedExtent],
        publish: impl FnOnce(&Execution<'_>) -> Result<RootReceipt, Error>,
    ) -> Result<Scope, Error> {
        match self.state {
            State::Collecting => {}
            State::Lost | State::Activated => return Err(Error::Lost),
            _ => return Err(Error::Busy),
        }
        let engine = self.engine.as_mut().ok_or(Error::Lost)?;
        if engine.allocation_count() != self.layout.count() {
            return Err(Error::Busy);
        }
        let (owner, epoch) = engine.owner_epoch();
        let execution = engine.begin_execution(owner, epoch, native_spans)?;
        let ticket = execution.ticket;
        let result = self
            .layout
            .check_bindings(&execution)
            .and_then(|()| publish(&execution));
        let scope = match result {
            Ok(receipt) => match receipt
                .scope_for(ticket)
                .filter(|scope| scope.epoch() == epoch)
            {
                Some(scope) => scope,
                None => {
                    self.lose();
                    return Err(Error::Lost);
                }
            },
            Err(Error::Lost) => {
                self.lose();
                return Err(Error::Lost);
            }
            Err(error) => {
                // SAFETY: validation or an ordinary backend error made no publication.
                unsafe { engine.finish_execution(ticket, ExecutionOutcome::Retired) }?;
                return Err(error);
            }
        };
        // SAFETY: this attached root has never been accessible to a channel.
        unsafe { engine.finish_execution(ticket, ExecutionOutcome::Retired) }?;
        self.state = State::Published(scope);
        Ok(scope)
    }

    /// Provision staging against the verified VAS and transfer ownership to
    /// the live adapter. The first-launch layout is sealed until a later
    /// implementation provides a verified PTE update and invalidation path.
    pub(super) fn activate<B: Backend>(&mut self, backend: B) -> Result<Adapter<'a, B>, Error> {
        self.activate_with_queue(backend, None)
    }

    fn activate_bound<B: Backend>(
        &mut self,
        backend: B,
        primary: &PrimaryPage<'a>,
    ) -> Result<Adapter<'a, B>, Error> {
        let engine = self.engine()?;
        engine.check_primary(primary)?;
        let (owner, epoch) = engine.owner_epoch();
        let queue = sex_pdx::nvidia_gpu::submit_v2::Queue::new(engine.protocol(), owner, epoch)?;
        self.activate_with_queue(backend, Some(queue))
    }

    fn activate_with_queue<B: Backend>(
        &mut self,
        mut backend: B,
        queue: Option<sex_pdx::nvidia_gpu::submit_v2::Queue>,
    ) -> Result<Adapter<'a, B>, Error> {
        let scope = match self.state {
            State::Published(scope) => scope,
            State::Activated | State::Lost => return Err(Error::Lost),
            _ => return Err(Error::Busy),
        };
        if backend.observe_scope() != Ok(scope) {
            self.lose();
            return Err(Error::Lost);
        }
        let engine = self.engine()?;
        let token = engine.token();
        let (owner, _) = engine.owner_epoch();
        let result = backend.open(scope, owner, token);
        if result == Err(Error::Lost) || backend.observe_scope() != Ok(scope) {
            self.lose();
            return Err(Error::Lost);
        }
        result?;
        let engine = self.engine.take().ok_or(Error::Lost)?;
        self.state = State::Activated;
        // SAFETY: exact same-epoch root readback and staging grant succeeded.
        Ok(unsafe { Adapter::from_published_batch(engine, scope, backend, queue) })
    }
}

/// Produce the complete measured layout from already-owned same-epoch arenas.
/// Tokens stay private until exact root readback and staging grant activation.
pub(super) struct StartupProducer<'a> {
    batch: StartupBatch<'a>,
    token: u64,
    handles: [u64; r::SLOTS],
    count: usize,
    published_primary: Option<PrimaryPage<'a>>,
}

pub(super) struct ActivatedStartup<'a, B> {
    pub(super) adapter: Adapter<'a, B>,
    pub(super) token: u64,
    handles: [u64; r::SLOTS],
    count: usize,
}

impl<B> ActivatedStartup<'_, B> {
    pub(super) fn handles(&self) -> &[u64] {
        &self.handles[..self.count]
    }
}

impl<'a> StartupProducer<'a> {
    pub(super) fn new(
        owner: (u32, u32),
        epoch: u32,
        unique_id: u16,
        layout: StartupLayout,
        native_spans: &[MappedExtent],
        arenas: Arenas<'a>,
    ) -> Result<Self, Error> {
        let open = Wire::new(Method::Open, epoch.into(), 0);
        let mut batch = StartupBatch::new(
            Engine::open(owner, epoch, unique_id, open, native_spans, arenas)?,
            layout,
        );
        let mut sizes = [(Placement::Local, 0); r::SLOTS];
        let count = batch.layout.count();
        for (target, spec) in sizes.iter_mut().zip(batch.layout.entries()) {
            *target = spec;
        }
        let token = batch.stage(owner, epoch, open)?.next_target();
        let mut handles = [0; r::SLOTS];
        let mut va = r::VA_START;
        for ((placement, bytes), handle) in sizes[..count].iter().copied().zip(&mut handles) {
            let method = match placement {
                Placement::Local => Method::AllocLocal,
                Placement::Gart => Method::AllocGart,
            };
            *handle = batch
                .stage(owner, epoch, Wire::new(method, token, bytes))?
                .next_target();
            batch.stage(owner, epoch, Wire::new(Method::Bind, *handle, va))?;
            va += bytes;
        }
        Ok(Self {
            batch,
            token,
            handles,
            count,
            published_primary: None,
        })
    }

    pub(super) fn stage_primary(
        &mut self,
        pages: &mut ComputePages<'_>,
        scratch: &ScratchPages<'_>,
        classes: &[u32],
        input: u32,
        fence: u32,
    ) -> Result<PrimaryPage<'a>, Error> {
        if self.batch.state != State::Collecting {
            return Err(Error::Busy);
        }
        let handle = self.handles[0];
        self.batch
            .engine()?
            .stage_primary(handle, pages, scratch, classes, input, fence)
    }

    /// Build the shared root using the exact staged command ABI and all BOs.
    ///
    /// # Safety
    /// The callback must obey StartupBatch::publish's unpublished-root and
    /// failure-custody contract. It must initialize this exact shader page
    /// and verify the published image and attached root before returning.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn publish(
        &mut self,
        primary: PrimaryPage<'a>,
        command: &Dma<'_>,
        scratch: &ScratchPages<'_>,
        context: &ChannelPlan,
        tables: &GrVramReservation,
        bytes: &mut [u8],
        publish: impl FnOnce(
            super::nvk_resource_v2::ExecutionTicket,
            &ExternalAddOne<'_>,
            &R535LocalImage<'_>,
        ) -> Result<RootReceipt, Error>,
    ) -> Result<Scope, Error> {
        self.batch.engine()?.check_primary(&primary)?;
        let plan = primary.shader.plan();
        let native: [MappedExtent; 17] = core::array::from_fn(|index| match index {
            0..8 => plan.spans()[index].clone(),
            8..16 => context.spans[index - 8].clone(),
            _ => scratch.extent(),
        });
        let fixture = Fixture {
            plan,
            command,
            scratch,
            context,
        };
        let result = unsafe {
            self.batch.publish(&native, |execution| {
                fixture
                    .with_image(execution, tables, bytes, |ticket, image| {
                        Ok(publish(ticket, &primary.shader, image))
                    })
                    .map_err(|_| Error::Invalid)?
            })
        }?;
        self.published_primary = Some(primary);
        Ok(result)
    }

    pub(super) fn activate<B: BoundBackend>(
        &mut self,
        backend: B,
    ) -> Result<ActivatedStartup<'a, B>, Error> {
        let primary = self.published_primary.take().ok_or(Error::Busy)?;
        let result = self.batch.activate_bound(backend, &primary);
        match result {
            Ok(mut adapter) => {
                adapter.install_primary(primary);
                Ok(ActivatedStartup {
                    adapter,
                    token: self.token,
                    handles: self.handles,
                    count: self.count,
                })
            }
            Err(error) => {
                self.published_primary = Some(primary);
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::{
        nvk_resource_v2::{tests::fixture_with_tables, Arenas, ExecutionTicket},
        nvk_resource_v2_inbox::{Retirement, Route},
        nvk_v2_r535::Fixture,
    };
    use core::cell::Cell;
    use r::Method;
    use sex_gpu_nv::{
        compute_owned::{COMMAND_BYTES, SLM_TPC_STRIDE},
        display_vram::GrVramReservation,
        gr_channel_context::ChannelPlan,
        gr_context::PromoteEntry,
        gr_vm::TABLE_PAGES,
        native_compute::AddOneBuffer,
        pte::{Access, Aperture},
        Dma,
    };
    use sex_pdx::PdxMessage;
    use std::vec::Vec;

    struct Fake<'a> {
        scope: Scope,
        grants: &'a Cell<usize>,
        writes: &'a Cell<usize>,
        launched: &'a Cell<usize>,
        resources: usize,
    }

    // SAFETY: the host model performs no GPU operations.
    unsafe impl Backend for Fake<'_> {
        fn observe_scope(&mut self) -> Result<Scope, Error> {
            Ok(self.scope)
        }

        fn open(&mut self, scope: Scope, _: (u32, u32), token: u64) -> Result<(), Error> {
            assert_eq!(scope, self.scope);
            assert_eq!(token >> 32, u64::from(scope.epoch()));
            self.grants.set(self.grants.get() + 1);
            Ok(())
        }

        fn revoke_staging(&mut self, _: Scope, _: (u32, u32)) -> Result<(), Error> {
            Ok(())
        }

        fn apply(&mut self, scope: Scope, op: HardwareOp, _: &Arenas<'_>) -> Result<(), Error> {
            assert_eq!(scope, self.scope);
            assert!(matches!(
                op,
                HardwareOp::Upload { .. } | HardwareOp::Download { .. }
            ));
            self.writes.set(self.writes.get() + 1);
            Ok(())
        }

        fn launch(&mut self, scope: Scope, execution: &Execution<'_>) -> Result<(), Error> {
            assert_eq!(scope, self.scope);
            assert_eq!(execution.bindings().count(), self.resources);
            self.launched.set(self.launched.get() + 1);
            Ok(())
        }

        fn retire(&mut self, _: Scope, _: ExecutionTicket) -> Retirement {
            Retirement::Verified
        }
    }

    fn add_objects(
        batch: &mut StartupBatch<'_>,
        owner: (u32, u32),
        epoch: u32,
        token: u64,
        skip_last_bind: bool,
    ) -> Vec<(u64, u64)> {
        let mut va = r::VA_START;
        let mut targets = Vec::new();
        for (index, kib) in RETAINED_KIB
            .into_iter()
            .chain(batch.layout.push_kib)
            .enumerate()
        {
            let bytes = kib * 1024;
            let method = if index < 4 {
                Method::AllocLocal
            } else {
                Method::AllocGart
            };
            let handle = batch
                .stage(owner, epoch, Wire::new(method, token, bytes))
                .unwrap()
                .next_target();
            if !skip_last_bind || index + 1 < batch.layout.count() {
                batch
                    .stage(owner, epoch, Wire::new(Method::Bind, handle, va))
                    .unwrap();
            }
            targets.push((handle, va));
            va += bytes;
        }
        targets
    }

    fn context() -> ChannelPlan {
        let entry = PromoteEntry {
            gpu_physical: 0,
            gpu_virtual: 0,
            bytes: 0,
            physical_attr: 0,
            id: 0,
            initialize: false,
            nonmapped: false,
        };
        ChannelPlan {
            spans: core::array::from_fn(|i| {
                let offset = i as u64 * r::PAGE;
                MappedExtent {
                    gpu_va: 0x0200_0000 + offset,
                    backing: 0x0300_0000 + offset..0x0300_0000 + offset + r::PAGE,
                    aperture: Aperture::LocalVideo,
                    access: Access::ReadWrite,
                    privileged: true,
                }
            }),
            promotion: [entry; 8],
            end_va: 0x0200_8000,
        }
    }

    fn scope(epoch: u32, tables: &GrVramReservation) -> Scope {
        Scope::new(epoch, epoch, 11, 12, tables.extent().end() - r::PAGE).unwrap()
    }

    fn call(
        adapter: &mut Adapter<'_, Fake<'_>>,
        owner: (u32, u32),
        method: Method,
        target: u64,
        value: u64,
    ) -> u64 {
        let wire = Wire::new(method, target, value);
        let message = PdxMessage {
            type_id: wire.opcode,
            arg0: wire.args[0],
            arg1: wire.args[1],
            arg2: wire.args[2],
            caller_pd: owner.0,
            caller_task: owner.1,
        };
        let mut word = None;
        assert!(matches!(
            adapter.route(message, |_, value| {
                assert!(word.replace(value).is_none());
                true
            }),
            Route::Handled
        ));
        word.unwrap()
    }

    #[test]
    fn startup_batch_publishes_one_root_then_seals_five_or_six_bindings() {
        for push in [None, Some(16)] {
            fixture_with_tables(|engine, tables| {
                let (owner, epoch) = engine.owner_epoch();
                let scope = scope(epoch, tables);
                let grants = Cell::new(0);
                let writes = Cell::new(0);
                let launched = Cell::new(0);
                let fake = || Fake {
                    scope,
                    grants: &grants,
                    writes: &writes,
                    launched: &launched,
                    resources: RETAINED_KIB.len() + usize::from(push.is_some()),
                };
                let mut batch = StartupBatch::new(engine, StartupLayout::new(push).unwrap());
                assert!(matches!(batch.activate(fake()), Err(Error::Busy)));
                let open = Wire::new(Method::Open, epoch.into(), 0);
                assert!(matches!(
                    batch.stage((owner.0, owner.1 + 1), epoch, open),
                    Err(Error::Denied)
                ));
                let token = batch.stage(owner, epoch, open).unwrap().next_target();
                let targets = add_objects(&mut batch, owner, epoch, token, true);
                assert_eq!(grants.get(), 0);
                let (last, last_va) = *targets.last().unwrap();
                let context = context();
                assert_eq!(
                    // SAFETY: the mock never writes hardware.
                    unsafe { batch.publish(&context.spans, |_| panic!("unbound BO")) },
                    Err(Error::Busy)
                );
                let shifted = last_va + r::PAGE;
                batch
                    .stage(owner, epoch, Wire::new(Method::Bind, last, shifted))
                    .unwrap();
                // SAFETY: layout validation rejects the shifted BO before publication.
                assert_eq!(
                    unsafe { batch.publish(&context.spans, |_| panic!("wrong packed VA")) },
                    Err(Error::Invalid)
                );
                batch
                    .stage(owner, epoch, Wire::new(Method::Unbind, last, shifted))
                    .unwrap();
                batch
                    .stage(owner, epoch, Wire::new(Method::Bind, last, last_va))
                    .unwrap();

                #[repr(align(8))]
                struct Arena([u8; COMMAND_BYTES + SLM_TPC_STRIDE]);
                let mut bytes = Arena([0; COMMAND_BYTES + SLM_TPC_STRIDE]);
                let (buffer, _) =
                    AddOneBuffer::allocate(Dma::new(&mut bytes.0, 0x5100_0000), 1).unwrap();
                let issued = buffer.stage(&[0xc56f, 0xc7c0], 1).unwrap();
                let native = context
                    .spans
                    .iter()
                    .cloned()
                    .chain(issued.plan.spans().iter().cloned())
                    .chain(core::iter::once(issued.scratch.extent()))
                    .collect::<Vec<_>>();
                let fixture = Fixture {
                    plan: &issued.plan,
                    command: &issued.command,
                    scratch: &issued.scratch,
                    context: &context,
                };
                let mut cpu = std::vec![0; TABLE_PAGES * r::PAGE as usize];
                // SAFETY: the host model stages only the CPU comparison image.
                let published = unsafe {
                    batch.publish(&native, |execution| {
                        fixture
                            .with_image(execution, tables, &mut cpu, |ticket, image| {
                                assert_eq!(image.levels()[0].physical, scope.vas_identity().2);
                                let physical = image.local_extent().start;
                                image.verify_before_control(|address, page| {
                                    let offset = (address - physical) as usize;
                                    page.copy_from_slice(
                                        &image.bytes()[offset..offset + r::PAGE as usize],
                                    );
                                    Ok(())
                                })?;
                                Ok(RootReceipt::modeled(scope, ticket))
                            })
                            .map_err(|_| Error::Lost)
                    })
                }
                .unwrap();
                assert_eq!(published, scope);
                assert_eq!(grants.get(), 0);
                let unbind = Wire::new(Method::Unbind, last, last_va);
                assert!(matches!(
                    batch.stage(owner, epoch, unbind),
                    Err(Error::Busy)
                ));
                let mut adapter = batch.activate(fake()).unwrap();
                assert_eq!(grants.get(), 1);
                assert_eq!(
                    call(&mut adapter, owner, Method::Unbind, last, last_va),
                    Error::Busy as u64
                );
                assert_eq!(
                    call(&mut adapter, owner, Method::AllocGart, token, r::PAGE),
                    Error::Busy as u64
                );
                assert_eq!(writes.get(), 0);
                let ticket = adapter.launch(owner, token, &native).unwrap();
                assert_eq!(launched.get(), 1);
                assert_eq!(adapter.observe_retirement(ticket), Ok(true));
                assert_eq!(
                    call(&mut adapter, owner, Method::Unbind, last, last_va),
                    Error::Busy as u64
                );
                assert!(matches!(batch.activate(fake()), Err(Error::Lost)));
            });
        }
    }

    #[test]
    fn produced_startup_routes_one_exact_bound_launch_and_retries_its_reply() {
        use crate::nvk_resource_v2::{tests::fixture_with_arenas, BoundLaunch, Region};
        use crate::nvk_v2_r535::{RetireTarget, RetiredChannel};
        use sex_pdx::nvidia_gpu::submit_v2 as submit;

        struct BoundFake<'a> {
            scope: Scope,
            grant: &'a Cell<usize>,
            revokes: &'a Cell<usize>,
            staging: &'a Cell<[u8; submit::MAX_RECORD_BYTES]>,
            snapshots: &'a Cell<usize>,
            launched: &'a Cell<usize>,
            pending: &'a Cell<bool>,
            refuse: &'a Cell<bool>,
            launched_ticket: &'a Cell<Option<ExecutionTicket>>,
        }

        // SAFETY: the host fake has no hardware side effects.
        unsafe impl Backend for BoundFake<'_> {
            fn observe_scope(&mut self) -> Result<Scope, Error> {
                Ok(self.scope)
            }

            fn open(&mut self, scope: Scope, owner: (u32, u32), _: u64) -> Result<(), Error> {
                assert_eq!((scope, owner), (self.scope, (8, 9)));
                self.grant.set(self.grant.get() + 1);
                Ok(())
            }

            fn revoke_staging(&mut self, scope: Scope, owner: (u32, u32)) -> Result<(), Error> {
                assert_eq!((scope, owner), (self.scope, (8, 9)));
                self.revokes.set(self.revokes.get() + 1);
                Ok(())
            }

            fn apply(&mut self, _: Scope, _: HardwareOp, _: &Arenas<'_>) -> Result<(), Error> {
                panic!("this fixture does not issue resource mutations")
            }

            fn launch(&mut self, _: Scope, _: &Execution<'_>) -> Result<(), Error> {
                panic!("unbound launch path")
            }

            fn retire(&mut self, scope: Scope, _: ExecutionTicket) -> Retirement {
                assert_eq!(scope, self.scope);
                if self.pending.get() {
                    Retirement::Pending
                } else {
                    Retirement::Verified
                }
            }
        }

        // SAFETY: emulate exact authenticated snapshots and publication.
        unsafe impl BoundBackend for BoundFake<'_> {
            fn snapshot_submit(
                &mut self,
                scope: Scope,
                owner: (u32, u32),
                backing: Region,
            ) -> Result<[u8; submit::MAX_RECORD_BYTES], Error> {
                assert_eq!((scope, owner), (self.scope, (8, 9)));
                assert_eq!(backing.bytes(), 0x2000_0000..0x2000_00a8);
                self.snapshots.set(self.snapshots.get() + 1);
                Ok(self.staging.get())
            }

            fn launch_bound(
                &mut self,
                scope: Scope,
                launch: &BoundLaunch<'_>,
            ) -> Result<RetireTarget, Error> {
                assert_eq!(scope, self.scope);
                assert_eq!(launch.submission.point, submit::POINT);
                assert_eq!(launch.binding.va, r::VA_START);
                let (lease, span) = launch.local_lease();
                assert_eq!(span, 0..r::PAGE);
                assert_eq!(
                    launch.binding.backing.physical.bytes().start,
                    lease.extent().addr
                );
                assert_eq!(launch.execution.bindings().count(), r::SLOTS);
                if self.refuse.get() {
                    return Err(Error::Busy);
                }
                assert_eq!(launch.shader.plan().input_word(), 19);
                self.launched.set(self.launched.get() + 1);
                let ticket = launch.execution.ticket;
                self.launched_ticket.set(Some(ticket));
                Ok(RetireTarget::modeled(scope, ticket))
            }

            fn retire_bound(
                &mut self,
                target: &RetireTarget,
            ) -> Result<Option<RetiredChannel>, Error> {
                let ticket = self.launched_ticket.get().unwrap();
                assert!(target.matches(self.scope, ticket));
                Ok((!self.pending.get()).then(|| RetiredChannel::modeled(self.scope, ticket)))
            }
        }

        fn message(wire: submit::Wire, task: u32) -> PdxMessage {
            PdxMessage {
                type_id: wire.opcode,
                arg0: wire.args[0],
                arg1: wire.args[1],
                arg2: wire.args[2],
                caller_pd: 8,
                caller_task: task,
            }
        }

        fn call_bound(
            adapter: &mut Adapter<'_, BoundFake<'_>>,
            wire: submit::Wire,
            task: u32,
            native: &[MappedExtent],
        ) -> u64 {
            let mut reply = None;
            assert!(matches!(
                adapter.route_bound(message(wire, task), native, |pd, word| {
                    assert_eq!(pd, 8);
                    assert!(reply.replace(word).is_none());
                    true
                }),
                Route::Handled
            ));
            reply.unwrap()
        }

        fixture_with_arenas(|arenas, tables| {
            let owner = (8, 9);
            let epoch = 3;
            let scope = scope(epoch, tables);
            let context = context();
            let native = context.spans.clone();
            let mut producer = StartupProducer::new(
                owner,
                epoch,
                17,
                StartupLayout::new(Some(16)).unwrap(),
                &native,
                arenas,
            )
            .unwrap();
            #[repr(align(8))]
            struct Command([u8; COMMAND_BYTES]);
            let mut command_bytes = Command([0; COMMAND_BYTES]);
            let mut scratch_bytes = [0; SLM_TPC_STRIDE];
            let scratch =
                ScratchPages::new(Dma::new(&mut scratch_bytes, 0x5200_0000), 0x0080_0000, 1)
                    .unwrap();
            let mut pages =
                ComputePages::new(Dma::new(&mut command_bytes.0, 0x5100_0000), 0x0060_0000)
                    .unwrap();
            let primary = producer
                .stage_primary(&mut pages, &scratch, &[0xc56f, 0xc7c0], 19, 1)
                .unwrap();
            let command = pages.into_dma().unwrap();
            let mut cpu = std::vec![0; TABLE_PAGES * r::PAGE as usize];
            // SAFETY: the model stages CPU memory and derives a receipt for exactly this snapshot.
            unsafe {
                producer.publish(
                    primary,
                    &command,
                    &scratch,
                    &context,
                    tables,
                    &mut cpu,
                    |ticket, shader, image| {
                        assert_eq!(image.levels()[0].physical, scope.vas_identity().2);
                        assert_eq!(shader.plan().input_word(), 19);
                        let slot15 = 15 * r::PAGE as usize;
                        assert_ne!(&image.bytes()[slot15..slot15 + 8], &[0; 8]);
                        Ok(RootReceipt::modeled(scope, ticket))
                    },
                )
            }
            .unwrap();

            let grant = Cell::new(0);
            let revokes = Cell::new(0);
            let staging = Cell::new([0; submit::MAX_RECORD_BYTES]);
            let snapshots = Cell::new(0);
            let launched = Cell::new(0);
            let pending = Cell::new(true);
            let refuse = Cell::new(false);
            let launched_ticket = Cell::new(None);
            let mut active = producer
                .activate(BoundFake {
                    scope,
                    grant: &grant,
                    revokes: &revokes,
                    staging: &staging,
                    snapshots: &snapshots,
                    launched: &launched,
                    pending: &pending,
                    refuse: &refuse,
                    launched_ticket: &launched_ticket,
                })
                .unwrap();
            assert_eq!(grant.get(), 1);
            let token = active.token;
            let first = active.handles()[0];
            let wrong_object = active.handles()[3];
            for method in [Method::Upload, Method::Download] {
                let bad = r::Transfer {
                    object_offset: 0,
                    staging_offset: 0,
                    bytes: 1,
                };
                let wire = Wire::new(method, first, bad.word());
                let payload = PdxMessage {
                    type_id: wire.opcode,
                    arg0: wire.args[0],
                    arg1: wire.args[1],
                    arg2: wire.args[2],
                    caller_pd: owner.0,
                    caller_task: owner.1,
                };
                assert!(matches!(
                    active.adapter.route_bound(payload, &native, |_, word| {
                        assert_eq!(word, Error::Invalid as u64);
                        true
                    }),
                    Route::Handled
                ));
            }
            let submit_wire = submit::Wire::new(submit::Method::Submit, token, submit::POINT);
            let poll = submit::Wire::new(submit::Method::Poll, token, submit::POINT);
            let record = |object| {
                submit::Record::new(
                    token,
                    submit::POINT,
                    submit::Kernel::MesaSm86AddOne,
                    &[submit::Scatter {
                        object,
                        offset: 0,
                        bytes: r::PAGE as u32,
                        access: submit::Access::ReadWrite,
                    }],
                )
                .unwrap()
                .encode()
            };

            assert_eq!(
                call_bound(&mut active.adapter, poll, owner.1, &native),
                Error::Invalid as u64
            );
            assert_eq!(
                call_bound(&mut active.adapter, submit_wire, 99, &native),
                Error::Denied as u64
            );
            assert_eq!(snapshots.get(), 0);
            staging.set(record(wrong_object));
            assert_eq!(
                call_bound(&mut active.adapter, submit_wire, owner.1, &native),
                Error::Unsupported as u64
            );
            assert_eq!(launched.get(), 0);

            staging.set(record(first));
            refuse.set(true);
            assert_eq!(
                call_bound(&mut active.adapter, submit_wire, owner.1, &native),
                Error::Busy as u64
            );
            assert_eq!(
                call_bound(&mut active.adapter, poll, owner.1, &native),
                Error::Invalid as u64
            );
            refuse.set(false);
            assert!(matches!(
                active
                    .adapter
                    .route_bound(message(submit_wire, owner.1), &native, |_, _| false),
                Route::Handled
            ));
            let poll_message = message(poll, owner.1);
            assert!(
                matches!(active.adapter.route_bound(poll_message, &native, |_, _| false), Route::Deferred(m) if m == poll_message)
            );
            assert!(active.adapter.retry_reply(|pd, word| {
                assert_eq!((pd, word), (owner.0, submit::POINT));
                true
            }));
            assert_eq!(call_bound(&mut active.adapter, poll, owner.1, &native), 0);
            assert_eq!(
                call_bound(&mut active.adapter, submit_wire, owner.1, &native),
                submit::POINT
            );
            assert_eq!(launched.get(), 1);
            let close = Wire::new(Method::Close, token, 0);
            let close = PdxMessage {
                type_id: close.opcode,
                arg0: close.args[0],
                arg1: close.args[1],
                arg2: close.args[2],
                caller_pd: owner.0,
                caller_task: owner.1,
            };
            assert!(matches!(
                active.adapter.route_bound(close, &native, |_, word| {
                    assert_eq!(word, Error::Busy as u64);
                    true
                }),
                Route::Handled
            ));
            assert_eq!(revokes.get(), 0);
            assert_eq!(active.adapter.advance_bound_retirement(), Ok(false));
            pending.set(false);
            assert_eq!(active.adapter.advance_bound_retirement(), Ok(true));
            assert_eq!(
                call_bound(&mut active.adapter, poll, owner.1, &native),
                submit::POINT
            );
            assert_eq!(
                call_bound(&mut active.adapter, submit_wire, owner.1, &native),
                submit::POINT
            );
            assert_eq!(launched.get(), 1);
            assert!(matches!(
                active.adapter.route_bound(close, &native, |_, word| {
                    assert_eq!(word, 0);
                    true
                }),
                Route::Handled
            ));
            assert_eq!(revokes.get(), 1);
            assert_eq!(
                call_bound(&mut active.adapter, poll, owner.1, &native),
                Error::Lost as u64
            );
        });
    }

    #[test]
    fn mismatched_root_epoch_never_activates_or_reopens_the_batch() {
        fixture_with_tables(|engine, tables| {
            let (owner, epoch) = engine.owner_epoch();
            let mut batch = StartupBatch::new(engine, StartupLayout::new(None).unwrap());
            let token = batch
                .stage(owner, epoch, Wire::new(Method::Open, epoch.into(), 0))
                .unwrap()
                .next_target();
            add_objects(&mut batch, owner, epoch, token, false);
            let wrong_scope = scope(epoch + 1, tables);
            // SAFETY: this host model injects an incoherent receipt without writing hardware.
            assert_eq!(
                unsafe {
                    batch.publish(&context().spans, |execution| {
                        Ok(RootReceipt::modeled(wrong_scope, execution.ticket))
                    })
                },
                Err(Error::Lost)
            );
            assert!(matches!(
                batch.stage(owner, epoch, Wire::new(Method::AllocGart, token, r::PAGE)),
                Err(Error::Lost)
            ));
            assert_eq!(
                unsafe { batch.publish(&context().spans, |_| panic!("lost root")) },
                Err(Error::Lost)
            );
        });
    }
}
