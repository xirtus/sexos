// SPDX-License-Identifier: GPL-3.0-only
//! Private startup batching for an unpublished GR execution hierarchy.
//! Staged words are local bookkeeping. They are never PDX acknowledgements.

use super::{
    nvk_resource_v2::{Engine, Execution, ExecutionOutcome, HardwareOp},
    nvk_resource_v2_inbox::{Adapter, Backend, Scope},
    nvk_v2_r535::RootReceipt,
};
use sex_gpu_nv::gr_vm::MappedExtent;
use sex_pdx::nvidia_gpu::resource_v2::{self as r, Error, Placement, Wire};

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

    fn check_bindings(&self, execution: &Execution<'_>) -> Result<(), Error> {
        if execution.bindings().count() != self.count() {
            return Err(Error::Busy);
        }
        let mut va = r::VA_START;
        for (index, kib) in RETAINED_KIB.into_iter().chain(self.push_kib).enumerate() {
            let bytes = kib * 1024;
            let placement = if index < 4 {
                Placement::Local
            } else {
                Placement::Gart
            };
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
    pub(super) fn activate<B: Backend>(&mut self, mut backend: B) -> Result<Adapter<'a, B>, Error> {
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
        Ok(unsafe { Adapter::from_published_batch(engine, scope, backend) })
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
