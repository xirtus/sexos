// SPDX-License-Identifier: GPL-3.0-only
//! R535 table and exclusive-channel retirement helpers for the v2 backend.
//! The table builder is for an unpublished hierarchy. The live readback
//! helper verifies an already-installed image and never rewrites it.

use alloc::vec::Vec;
use sex_gpu_nv::{
    compute_owned::{PreparedPlan, ScratchPages},
    display_vram::GrVramReservation,
    gr_channel_context::ChannelPlan,
    gr_vm::{ExecutionMappings, R535LocalImage},
    pte::Access,
    rm::{self, FreeReply},
    Dma, Error,
};
use sex_pdx::nvidia_gpu::resource_v2;

use super::{
    nvk_resource_v2::{Execution, ExecutionTicket},
    nvk_resource_v2_inbox::Scope,
};

pub(super) struct Fixture<'a> {
    pub(super) plan: &'a PreparedPlan,
    pub(super) command: &'a Dma<'a>,
    pub(super) scratch: &'a ScratchPages<'a>,
    pub(super) context: &'a ChannelPlan,
}

impl Fixture<'_> {
    /// Stage all bound resource leases together with the real fixture and GR
    /// context. The callback cannot keep the image after its leases end.
    pub(super) fn with_image<T>(
        &self,
        execution: &Execution<'_>,
        tables: &GrVramReservation,
        bytes: &mut [u8],
        use_image: impl FnOnce(ExecutionTicket, &R535LocalImage<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut resources = Vec::new();
        resources
            .try_reserve_exact(resource_v2::SLOTS)
            .map_err(|_| Error::Gsp("NVK execution mapping storage unavailable"))?;
        for resource in execution.resources(Access::ReadWrite) {
            resources.push(resource?);
        }
        let mappings = ExecutionMappings::build(
            self.plan,
            self.command,
            self.scratch,
            self.context,
            &resources,
        )?;
        let image = mappings.stage(bytes, tables)?;
        use_image(execution.ticket, &image)
    }
}

/// Full table readback tied to one retained RM VAS root and execution ticket.
pub(super) struct RootReceipt {
    scope: Scope,
    ticket: ExecutionTicket,
}

pub(super) struct RetireTarget {
    root: RootReceipt,
    channel: u32,
    object: u32,
    chid: u16,
}

impl RetireTarget {
    pub(super) fn matches(&self, scope: Scope, ticket: ExecutionTicket) -> bool {
        self.root.scope == scope && self.root.ticket == ticket
    }

    #[cfg(test)]
    pub(super) fn modeled(scope: Scope, ticket: ExecutionTicket) -> Self {
        Self {
            root: RootReceipt::modeled(scope, ticket),
            channel: 22,
            object: 33,
            chid: 0,
        }
    }
}

impl RootReceipt {
    pub(super) fn scope_for(&self, ticket: ExecutionTicket) -> Option<Scope> {
        (self.ticket == ticket).then_some(self.scope)
    }

    #[cfg(test)]
    pub(super) fn modeled(scope: Scope, ticket: ExecutionTicket) -> Self {
        Self { scope, ticket }
    }

    /// # Safety
    /// The channel was admitted against this exact root and is the only
    /// channel authorized to access the execution's mappings.
    pub(super) unsafe fn channel(
        self,
        object: rm::ComputeObjectReceipt,
        chid: u16,
    ) -> Result<RetireTarget, Error> {
        let (client, vas, _) = self.scope.vas_identity();
        if object.client() != client
            || object.channel() != (0xf1f0_0000 | u32::from(chid))
            || [0, client, vas, object.channel()].contains(&object.object())
        {
            return Err(Error::Gsp(
                "NVK retirement channel disagrees with the VAS proof",
            ));
        }
        Ok(RetireTarget {
            root: self,
            channel: object.channel(),
            object: object.object(),
            chid,
        })
    }
}

const STOP_CHANNEL: u32 = 0xa06f_0112;

fn stop_request(client: u32, channel: u32) -> [u8; rm::CONTROL_HDR + 1] {
    let mut request = [0; rm::CONTROL_HDR + 1];
    rm::control_request(&mut request, client, channel, STOP_CHANNEL, &[0]);
    request
}

fn check_stop_reply(request: &[u8; rm::CONTROL_HDR + 1], reply: &[u8]) -> Result<(), Error> {
    if reply.len() != request.len() || reply[..12] != request[..12] || reply[16..] != request[16..]
    {
        return Err(Error::Gsp("uncorrelated NVK GR STOP_CHANNEL reply"));
    }
    let status = u32::from_le_bytes(reply[12..16].try_into().unwrap());
    if status != 0 {
        return Err(Error::Rm {
            what: STOP_CHANNEL,
            status,
        });
    }
    Ok(())
}

fn require_free(client: u32, expected: u32, reply: FreeReply) -> Result<(), Error> {
    if reply
        != (FreeReply::Object {
            client,
            object: expected,
        })
    {
        return Err(Error::Gsp("uncorrelated NVK GR FREE reply"));
    }
    Ok(())
}

fn empty_chram(raw: u32) -> Result<bool, Error> {
    // NV_PCCSR_CHANNEL FAULTED_PBDMA, FAULTED_ENG and ACQUIRE_FAIL.
    const FAULT: u32 = (1 << 4) | (1 << 5) | (1 << 12);
    if raw & FAULT != 0 {
        return Err(Error::Gsp("NVK GR channel fault during retirement"));
    }
    Ok(raw == 0)
}

/// Positive channel retirement, leaving the shared VAS and backing live.
/// Unbind still requires a separate verified page-table update.
pub(super) struct RetiredChannel {
    scope: Scope,
    ticket: ExecutionTicket,
}

impl RetiredChannel {
    #[cfg(test)]
    pub(super) fn modeled(scope: Scope, ticket: ExecutionTicket) -> Self {
        Self { scope, ticket }
    }

    pub(super) fn matches(&self, scope: Scope, ticket: ExecutionTicket) -> bool {
        self.scope == scope && self.ticket == ticket
    }
}

#[cfg(target_os = "none")]
pub(super) mod hardware {
    use super::*;
    use crate::{
        vtd_guard::{check_events, GuardClock, QUIET_MS},
        Bar0,
    };
    use sex_gpu_nv::{
        chip::Chip,
        fifo::{gr_channel_fence_quiet, GrRoute},
        pramin,
        r535_vas::R535Vas,
        rm::Session,
    };
    use sex_pdx::nvidia_gpu as n;

    fn live_epoch_scope(client: u32, vas: u32, root: u64) -> Result<Scope, Error> {
        let service = sex_pdx::crash_log::self_epoch()
            .ok()
            .and_then(|epoch| u32::try_from(epoch).ok());
        let device = n::current_epoch(n::SLOT)
            .ok()
            .and_then(|epoch| u32::try_from(epoch).ok());
        let Some((service, device)) = service.zip(device) else {
            return Err(Error::Gsp("NVK execution epoch is unavailable"));
        };
        Scope::new(service, device, client, vas, root)
            .map_err(|_| Error::Gsp("invalid NVK execution scope"))
    }

    pub(crate) fn observe_scope(vas: &R535Vas<'_>) -> Result<Scope, Error> {
        let Some(((client, handle), root)) = vas.attached_identity().zip(vas.attached_root())
        else {
            return Err(Error::Gsp("NVK execution VAS is not attached"));
        };
        live_epoch_scope(client, handle, root)
    }

    fn check_scope(vas: &R535Vas<'_>, expected: Scope) -> Result<(), Error> {
        if observe_scope(vas)? != expected {
            return Err(Error::Gsp("NVK execution scope changed"));
        }
        Ok(())
    }

    /// Stage and physically verify one detached hierarchy before RM handoff.
    ///
    /// # Safety
    /// Every table page is owned exclusively by this epoch and no device
    /// context can walk the hierarchy. Hold the PRAMIN selector exclusively.
    /// A partial write quarantines the hierarchy until device reset.
    pub(crate) unsafe fn stage_unpublished(
        expected: Scope,
        image: &R535LocalImage<'_>,
        session: &mut Session<'_, '_>,
        io: &mut Bar0,
        clock: &mut GuardClock,
    ) -> Result<(), Error> {
        let (client, vas, root) = expected.vas_identity();
        if root != image.levels()[0].physical || live_epoch_scope(client, vas, root)? != expected {
            return Err(Error::Gsp(
                "NVK unpublished image differs from its reserved scope",
            ));
        }
        let local = image.local_extent();
        for (index, bytes) in image
            .bytes()
            .chunks_exact(sex_gpu_nv::copy_vm::PAGE_BYTES)
            .enumerate()
        {
            check_events(session, io, clock)?;
            if live_epoch_scope(client, vas, root)? != expected {
                return Err(Error::Gsp("NVK execution scope changed while staging"));
            }
            let address = local.start + (index * sex_gpu_nv::copy_vm::PAGE_BYTES) as u64;
            // SAFETY: the caller owns the unpublished hierarchy and selector.
            unsafe { pramin::stage_page(io, local.clone(), address, bytes.try_into().unwrap()) }?;
        }
        image.verify_before_control(|address, page| {
            // SAFETY: the staging preconditions remain in force.
            unsafe { pramin::read_page(io, local.clone(), address, page) }
        })?;
        check_events(session, io, clock)?;
        if live_epoch_scope(client, vas, root)? != expected {
            return Err(Error::Gsp("NVK execution scope changed after staging"));
        }
        Ok(())
    }

    /// # Safety
    /// The directories and resource backing must stay pinned. The caller has
    /// synchronized all writers and owns the PRAMIN selector throughout.
    /// Associate this proof only with the image staged for this exact ticket.
    pub(crate) unsafe fn verify_shared_root(
        expected: Scope,
        ticket: ExecutionTicket,
        vas: &R535Vas<'_>,
        image: &R535LocalImage<'_>,
        session: &mut Session<'_, '_>,
        io: &mut Bar0,
        clock: &mut GuardClock,
    ) -> Result<RootReceipt, Error> {
        check_scope(vas, expected)?;
        if expected.vas_identity().2 != image.levels()[0].physical
            || vas.reserved_interval() != image.reserved_interval()
        {
            return Err(Error::Gsp("NVK execution image targets a different VAS"));
        }
        check_events(session, io, clock)?;
        let local = image.local_extent();
        image.capture_after_control(|address, page| {
            // SAFETY: the caller holds the private hierarchy and selector.
            unsafe { pramin::read_page(io, local.clone(), address, page) }
        })?;
        check_events(session, io, clock)?;
        check_scope(vas, expected)?;
        Ok(RootReceipt {
            scope: expected,
            ticket,
        })
    }

    /// Stop and close the exclusive compute channel. An error at any point
    /// retains the execution as uncertain. Only the channel is retired.
    ///
    /// # Safety
    /// The target came from the exact published work. It is the only channel
    /// able to reference these mappings. The completion callback verifies
    /// that work's exact output/guard and queue indices and performs no
    /// mutations. Prevent resubmission, unrelated MMIO and competing PRAMIN
    /// access. Keep all channels, VAS, tables and backing pinned on failure.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn retire_exclusive_channel(
        target: &RetireTarget,
        vas: &R535Vas<'_>,
        session: &mut Session<'_, '_>,
        io: &mut Bar0,
        clock: &mut GuardClock,
        chip: Chip,
        route: &GrRoute,
        mut completion: impl FnMut(&mut Bar0) -> Result<(), Error>,
    ) -> Result<RetiredChannel, Error> {
        let scope = target.root.scope;
        let (client, _, _) = scope.vas_identity();
        check_scope(vas, scope)?;
        check_events(session, io, clock)?;
        if !gr_channel_fence_quiet(route.ga104_channel_state(io, chip, target.chid)?)? {
            return Err(Error::Gsp("NVK GR work has not reached quiet completion"));
        }
        completion(io)?;
        check_events(session, io, clock)?;
        let request = stop_request(client, target.channel);
        check_stop_reply(
            &request,
            session.call(io, clock, rm::FN_GSP_RM_CONTROL, &request)?,
        )?;

        wait_empty_chram(vas, scope, session, io, clock, chip, route, target.chid)?;
        completion(io)?;
        check_events(session, io, clock)?;
        check_scope(vas, scope)?;
        require_free(
            client,
            target.object,
            session.free_receipt(io, clock, client, target.object)?,
        )?;
        check_events(session, io, clock)?;
        require_free(
            client,
            target.channel,
            session.free_receipt(io, clock, client, target.channel)?,
        )?;
        wait_empty_chram(vas, scope, session, io, clock, chip, route, target.chid)?;
        completion(io)?;
        check_events(session, io, clock)?;
        check_scope(vas, scope)?;
        Ok(RetiredChannel {
            scope,
            ticket: target.root.ticket,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn wait_empty_chram(
        vas: &R535Vas<'_>,
        scope: Scope,
        session: &mut Session<'_, '_>,
        io: &mut Bar0,
        clock: &mut GuardClock,
        chip: Chip,
        route: &GrRoute,
        chid: u16,
    ) -> Result<(), Error> {
        const TIMEOUT_MS: u64 = 1_000;
        let started = sex_pdx::get_ticks();
        let mut quiet_since = None;
        loop {
            check_scope(vas, scope)?;
            check_events(session, io, clock)?;
            let now = sex_pdx::get_ticks();
            if now.wrapping_sub(started) >= TIMEOUT_MS {
                return Err(Error::Gsp("NVK halted GR channel did not become quiet"));
            }
            if empty_chram(route.ga104_channel_state(io, chip, chid)?)? {
                let since = *quiet_since.get_or_insert(now);
                if now.wrapping_sub(since) >= QUIET_MS {
                    return Ok(());
                }
            } else {
                quiet_since = None;
            }
            // The v2 dispatcher owns the inbox. Do not drain it here.
            clock.wait()?;
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::nvk_resource_v2::tests::fixture_with_tables;
    use crate::nvk_resource_v2::HardwareOp;
    use resource_v2::{Method, Placement, Wire};
    use sex_gpu_nv::{
        compute_owned::{COMMAND_BYTES, SLM_TPC_STRIDE},
        gr_context::PromoteEntry,
        gr_vm::{MappedExtent, TABLE_PAGES},
        native_compute::AddOneBuffer,
        pte::{self, Aperture},
    };

    const PAGE: usize = resource_v2::PAGE as usize;
    const CHUNK: u64 = 1 << 21;

    fn modeled_context() -> ChannelPlan {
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
                let offset = (i * PAGE) as u64;
                MappedExtent {
                    gpu_va: 0x0200_0000 + offset,
                    backing: 0x0300_0000 + offset..0x0300_0000 + offset + PAGE as u64,
                    aperture: Aperture::LocalVideo,
                    access: Access::ReadWrite,
                    privileged: true,
                }
            }),
            promotion: [entry; 8],
            end_va: 0x0200_8000,
        }
    }

    #[test]
    fn builds_six_objects_under_the_native_root_and_checks_every_slot_15_leaf() {
        fixture_with_tables(|mut engine, tables| {
            let (owner, epoch) = engine.owner_epoch();
            let token = engine.token();
            let mut va = resource_v2::VA_START;
            let mut expected = [0u64; PAGE / 8];
            for (index, kib) in [4, 32, 128, 4, 64, 16].into_iter().enumerate() {
                let method = if index < 4 {
                    Method::AllocLocal
                } else {
                    Method::AllocGart
                };
                let bytes = kib * 1024;
                let handle = engine
                    .transact(owner, epoch, Wire::new(method, token, bytes), |op, _| {
                        let HardwareOp::Allocate { backing, .. } = op else {
                            panic!("expected allocation")
                        };
                        let physical = backing.physical.bytes();
                        let aperture = match backing.placement {
                            Placement::Local => Aperture::LocalVideo,
                            Placement::Gart => Aperture::CoherentSystem,
                        };
                        let first = ((va - resource_v2::VA_START) / PAGE as u64) as usize;
                        for (page, addr) in physical.clone().step_by(PAGE).enumerate() {
                            expected[first + page] =
                                pte::copy_leaf(aperture, physical.clone(), addr, Access::ReadWrite)
                                    .unwrap();
                        }
                        Ok(())
                    })
                    .unwrap();
                engine
                    .transact(owner, epoch, Wire::new(Method::Bind, handle, va), |_, _| {
                        Ok(())
                    })
                    .unwrap();
                va += bytes;
            }

            #[repr(align(8))]
            struct Arena([u8; COMMAND_BYTES + SLM_TPC_STRIDE]);
            let mut command = Arena([0; COMMAND_BYTES + SLM_TPC_STRIDE]);
            let (buffer, _) =
                AddOneBuffer::allocate(Dma::new(&mut command.0, 0x5100_0000), 1).unwrap();
            let issued = buffer.stage(&[0xc56f, 0xc7c0], 1).unwrap();
            let context = modeled_context();
            let native = context
                .spans
                .iter()
                .cloned()
                .chain(issued.plan.spans().iter().cloned())
                .chain(core::iter::once(issued.scratch.extent()))
                .collect::<Vec<_>>();
            let execution = engine.begin_execution(owner, epoch, &native).unwrap();
            let fixture = Fixture {
                plan: &issued.plan,
                command: &issued.command,
                scratch: &issued.scratch,
                context: &context,
            };
            let mut comparison = std::vec![0; PAGE * TABLE_PAGES];
            fixture
                .with_image(&execution, tables, &mut comparison, |ticket, image| {
                    assert_eq!(ticket, execution.ticket);
                    let slot = (resource_v2::VA_START / CHUNK) as usize;
                    assert_eq!(slot, 15);
                    for (index, word) in image.bytes()[slot * PAGE..(slot + 1) * PAGE]
                        .chunks_exact(8)
                        .enumerate()
                    {
                        assert_eq!(word, expected[index].to_le_bytes());
                    }
                    assert_eq!(expected.iter().filter(|word| **word != 0).count(), 62);

                    let base = image.local_extent().start;
                    let mut observed = image.bytes().to_vec();
                    let read = |address: u64, page: &mut [u8; PAGE]| {
                        let start = (address - base) as usize;
                        page.copy_from_slice(&observed[start..start + PAGE]);
                        Ok(())
                    };
                    image.verify_before_control(read)?;
                    image.capture_after_control(read)?;
                    observed[slot * PAGE + (62 - 1) * 8] ^= 1;
                    assert!(image
                        .capture_after_control(|address, page| {
                            let start = (address - base) as usize;
                            page.copy_from_slice(&observed[start..start + PAGE]);
                            Ok(())
                        })
                        .is_err());
                    Ok(())
                })
                .unwrap();
        });
    }

    #[test]
    fn retirement_matches_the_exact_epoch_root_and_execution_ticket() {
        use crate::nvk_resource_v2::ExecutionOutcome;
        fixture_with_tables(|mut engine, tables| {
            let (owner, epoch) = engine.owner_epoch();
            let token = engine.token();
            let handle = engine
                .transact(
                    owner,
                    epoch,
                    Wire::new(Method::AllocLocal, token, resource_v2::PAGE),
                    |_, _| Ok(()),
                )
                .unwrap();
            engine
                .transact(
                    owner,
                    epoch,
                    Wire::new(Method::Bind, handle, resource_v2::VA_START),
                    |_, _| Ok(()),
                )
                .unwrap();
            let context = modeled_context();
            let first = engine
                .begin_execution(owner, epoch, &context.spans)
                .unwrap()
                .ticket;
            let root = tables.extent().end() - resource_v2::PAGE;
            let scope = Scope::new(epoch, epoch, 11, 12, root).unwrap();
            let receipt = RetiredChannel {
                scope,
                ticket: first,
            };
            assert!(receipt.matches(scope, first));
            assert!(!receipt.matches(
                Scope::new(epoch + 1, epoch + 1, 11, 12, root).unwrap(),
                first
            ));
            assert!(!receipt.matches(
                Scope::new(epoch, epoch, 11, 12, root + resource_v2::PAGE).unwrap(),
                first
            ));
            // SAFETY: this host model did not publish to hardware.
            unsafe { engine.finish_execution(first, ExecutionOutcome::Retired) }.unwrap();
            let second = engine
                .begin_execution(owner, epoch, &context.spans)
                .unwrap()
                .ticket;
            assert!(!receipt.matches(scope, second));
        });
    }

    #[test]
    fn stop_and_free_require_exact_nonambiguous_receipts() {
        assert_eq!(empty_chram(0), Ok(true));
        assert_eq!(empty_chram(1 << 8), Ok(false));
        for state in [1 << 4, 1 << 5, 1 << 12, u32::MAX] {
            assert!(empty_chram(state).is_err());
        }
        let request = stop_request(11, 22);
        assert!(check_stop_reply(&request, &request).is_ok());
        assert!(check_stop_reply(&request, &request[..20]).is_err());
        for index in [0, 4, 8, 12, 16, 20] {
            let mut reply = request;
            reply[index] ^= 1;
            assert!(check_stop_reply(&request, &reply).is_err());
        }
        assert!(require_free(
            11,
            22,
            FreeReply::Object {
                client: 11,
                object: 22
            }
        )
        .is_ok());
        assert!(require_free(
            11,
            22,
            FreeReply::Object {
                client: 12,
                object: 22
            }
        )
        .is_err());
        assert!(require_free(
            11,
            22,
            FreeReply::Object {
                client: 11,
                object: 23
            }
        )
        .is_err());
        assert!(require_free(11, 22, FreeReply::HeaderOnly).is_err());
    }
}
