// SPDX-License-Identifier: GPL-3.0-only
//! One authenticated PD53 resource-v2 route. The outer dispatcher still owns
//! the inbox and schedules retries for reply debt and staging revocation.
//!
//! There is no PDX staging implementation yet. BOOT region views only
//! resolve existing aliases. The legacy CPU lend/map syscalls (50/51)
//! are disabled and have no matching revoke operation.

use super::{
    nvk_resource_v2::{
        Arenas, BoundLaunch, Engine, Execution, ExecutionOutcome, ExecutionTicket, HardwareOp,
        PrimaryPage, Region,
    },
    nvk_v2_r535::{RetireTarget, RetiredChannel},
};
use sex_gpu_nv::gr_vm::MappedExtent;
use sex_pdx::{
    nvidia_gpu::{
        resource_v2::{self as r, Error, Wire},
        submit_v2 as s,
    },
    PdxMessage,
};

/// The backend supplies the identity from its retained GR VAS and the
/// currently admitted device/service epochs. None of it comes from the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Scope {
    epoch: u32,
    client: u32,
    vas: u32,
    root: u64,
}

impl Scope {
    pub(super) fn new(
        service_epoch: u32,
        device_epoch: u32,
        client: u32,
        vas: u32,
        root: u64,
    ) -> Result<Self, Error> {
        if service_epoch == 0
            || service_epoch > 0x7fff_ffff
            || service_epoch != device_epoch
            || client == 0
            || vas == 0
            || root == 0
            || root % r::PAGE != 0
            || root >= 1 << 47
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            epoch: service_epoch,
            client,
            vas,
            root,
        })
    }

    pub(super) fn epoch(self) -> u32 {
        self.epoch
    }

    pub(super) fn vas_identity(self) -> (u32, u32, u64) {
        (self.client, self.vas, self.root)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Retirement {
    Pending,
    Verified,
    Uncertain,
}

/// Holds the hardware operation path for the one shared VAS. Implementations
/// cannot open a separate resource VAS or substitute backing from another arena.
///
/// # Safety
/// Check the real lease/epochs and the exact retained VAS, including its root.
/// Resource success certifies the requested effect and visibility. Launch
/// success certifies publication through the supplied GR VAS and resources.
/// Ordinary errors certify no effect; ambiguous outcomes must report Lost.
/// Verified retirement certifies all GPU references to this ticket are gone,
/// including queued work and channel references. Keep the backing pinned on
/// Lost, including across adapter destruction, until verified reset.
pub(super) unsafe trait Backend {
    /// A read-only observation from the retained live lease, or a fault.
    fn observe_scope(&mut self) -> Result<Scope, Error>;
    /// Provision the caller's staging grant while keeping the GR VAS live.
    fn open(&mut self, scope: Scope, owner: (u32, u32), token: u64) -> Result<(), Error>;
    /// Revoke only the original caller's CPU staging grant. It may be
    /// called after scope loss or task exit. Keep the DMA backing and PTEs.
    fn revoke_staging(&mut self, scope: Scope, owner: (u32, u32)) -> Result<(), Error>;
    /// Apply an operation synchronously. Close revokes the resource context
    /// and staging grant. The shared VAS must remain live for postflight.
    fn apply(&mut self, scope: Scope, op: HardwareOp, arenas: &Arenas<'_>) -> Result<(), Error>;
    fn launch(&mut self, scope: Scope, execution: &Execution<'_>) -> Result<(), Error>;
    fn retire(&mut self, scope: Scope, ticket: ExecutionTicket) -> Retirement;
}

/// # Safety
/// Read only the authenticated CPU staging grant, taking one owned
/// snapshot while the caller's submit record is stable. The Region passed
/// to snapshot_submit identifies GPU backing. It is not a CPU pointer. Publish only the selected
/// LOCAL binding in this same VAS. A failed publication with uncertain
/// side effects must return Lost.
pub(super) unsafe trait BoundBackend: Backend {
    fn snapshot_submit(
        &mut self,
        scope: Scope,
        owner: (u32, u32),
        backing: Region,
    ) -> Result<[u8; s::MAX_RECORD_BYTES], Error>;

    fn launch_bound(
        &mut self,
        scope: Scope,
        launch: &BoundLaunch<'_>,
    ) -> Result<RetireTarget, Error>;

    /// None means work is still pending. Success must certify the retirement
    /// of this exact channel/root/ticket, with all backing still retained.
    fn retire_bound(&mut self, target: &RetireTarget) -> Result<Option<RetiredChannel>, Error>;
}

pub(super) enum Route {
    Other(PdxMessage),
    Deferred(PdxMessage),
    Handled,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Unopened,
    Open,
    Closed,
    Lost,
}

pub(super) struct Adapter<'a, B> {
    engine: Engine<'a>,
    backend: B,
    scope: Scope,
    layout_frozen: bool,
    state: State,
    owed: Option<(u32, u64, u8)>,
    staging_live: bool,
    execution: Option<ExecutionTicket>,
    submit_queue: Option<s::Queue>,
    bound_primary: Option<PrimaryPage<'a>>,
    bound_retire_target: Option<RetireTarget>,
}

impl<'a, B: Backend> Adapter<'a, B> {
    pub(super) fn new(engine: Engine<'a>, scope: Scope, backend: B) -> Result<Self, Error> {
        if engine.owner_epoch().1 != scope.epoch {
            return Err(Error::Stale);
        }
        let mut adapter = Self {
            engine,
            backend,
            scope,
            layout_frozen: false,
            state: State::Unopened,
            owed: None,
            staging_live: false,
            execution: None,
            submit_queue: None,
            bound_primary: None,
            bound_retire_target: None,
        };
        adapter.check_scope()?;
        Ok(adapter)
    }

    /// # Safety
    /// The backend provisioned the staging grant against this verified
    /// same-epoch VAS and the engine's bindings exactly match its live PTEs.
    pub(super) unsafe fn from_published_batch(
        engine: Engine<'a>,
        scope: Scope,
        backend: B,
        submit_queue: Option<s::Queue>,
    ) -> Self {
        Self {
            engine,
            backend,
            scope,
            layout_frozen: true,
            state: State::Open,
            owed: None,
            staging_live: true,
            execution: None,
            submit_queue,
            bound_primary: None,
            bound_retire_target: None,
        }
    }

    fn check_scope(&mut self) -> Result<(), Error> {
        if self.backend.observe_scope() == Ok(self.scope) {
            Ok(())
        } else {
            self.lose();
            Err(Error::Lost)
        }
    }

    fn lose(&mut self) {
        self.state = State::Lost;
        self.engine.quarantine();
    }

    fn revoke_owner_grant(&mut self) -> Result<(), Error> {
        if self.staging_live {
            self.backend
                .revoke_staging(self.scope, self.engine.owner_epoch().0)?;
            self.staging_live = false;
        }
        Ok(())
    }

    /// Tell the single inbox owner to schedule another timed service tick.
    /// Losing a context stops protocol admission, but does not discharge a
    /// failed revocation. All backing stays pinned while cleanup is pending.
    pub(super) fn cleanup_pending(&self) -> bool {
        self.owed.is_some() || self.revoke_pending()
    }

    fn revoke_pending(&self) -> bool {
        self.state == State::Lost && self.staging_live
    }

    /// Retry one CPU grant revocation without receiving PDX or touching VRAM,
    /// GPU mappings or RM. An error leaves the obligation pending. The inbox
    /// owner must yield and service unrelated traffic between attempts.
    pub(super) fn retry_staging_revoke(&mut self) -> Result<(), Error> {
        if self.revoke_pending() {
            self.revoke_owner_grant()?;
        }
        Ok(())
    }

    /// # Safety
    /// This is a trusted lifecycle notification, not a PDX request. The
    /// caller must deliver it before the original task identity can be reused.
    pub(super) unsafe fn owner_exited(&mut self, owner: (u32, u32)) -> Result<(), Error> {
        if owner != self.engine.owner_epoch().0 {
            return Err(Error::Denied);
        }
        self.owed = None;
        self.lose();
        self.retry_staging_revoke()
    }

    /// True when no v2 reply obligation remains. On false, the inbox owner
    /// schedules another bounded retry even if no new request arrives.
    pub(super) fn retry_reply(&mut self, send: impl FnOnce(u32, u64) -> bool) -> bool {
        if let Some((pd, word, attempts_left)) = self.owed {
            if send(pd, word) {
                self.owed = None;
            } else if attempts_left > 1 {
                self.owed = Some((pd, word, attempts_left - 1));
            } else {
                self.owed = None;
                self.lose();
            }
        }
        self.owed.is_none()
    }

    fn route_owner(
        &mut self,
        message: PdxMessage,
        mut send: impl FnMut(u32, u64) -> bool,
        handler: impl FnOnce(&mut Self, PdxMessage) -> Result<u64, Error>,
    ) -> Route {
        let owner = (message.caller_pd, message.caller_task);
        if owner != self.engine.owner_epoch().0 {
            if !self.owed.is_some_and(|(pd, _, _)| pd == message.caller_pd) {
                let _ = send(message.caller_pd, Error::Denied as u64);
            }
            return Route::Handled;
        }
        if !self.retry_reply(&mut send) {
            return Route::Deferred(message);
        }
        let word = handler(self, message).unwrap_or_else(|error| error as u64);
        self.owed = Some((message.caller_pd, word, 16));
        self.retry_reply(&mut send);
        Route::Handled
    }

    /// The resource route must not defer unrelated PD53 traffic.
    pub(super) fn route(
        &mut self,
        message: PdxMessage,
        send: impl FnMut(u32, u64) -> bool,
    ) -> Route {
        if message.type_id != r::OP {
            return Route::Other(message);
        }
        self.route_owner(message, send, |adapter, message| {
            let owner = (message.caller_pd, message.caller_task);
            let wire = Wire {
                opcode: message.type_id,
                args: [message.arg0, message.arg1, message.arg2],
            };
            adapter.request(owner, wire)
        })
    }

    fn request(&mut self, owner: (u32, u32), wire: Wire) -> Result<u64, Error> {
        if owner != self.engine.owner_epoch().0 {
            return Err(Error::Denied);
        }
        if matches!(self.state, State::Lost | State::Closed) {
            return Err(Error::Lost);
        }
        self.check_scope()?;
        if self.layout_frozen && wire == Wire::new(r::Method::Close, self.engine.token(), 0) {
            if self.execution.is_some() {
                return Err(Error::Busy);
            }
            match self.revoke_owner_grant() {
                Ok(()) => {
                    self.engine.quarantine();
                    self.state = State::Closed;
                }
                Err(Error::Lost) => {
                    self.lose();
                    return Err(Error::Lost);
                }
                Err(error) => return Err(error),
            }
            self.check_scope()?;
            return Ok(0);
        }
        let reserved_staging = self
            .submit_queue
            .as_ref()
            .map(|_| self.engine.submit_staging().bytes());
        let result = match self.state {
            State::Unopened => {
                self.engine.validate_open(wire)?;
                let token = self.engine.token();
                let result = self.backend.open(self.scope, owner, token);
                self.staging_live = matches!(result, Ok(()) | Err(Error::Lost));
                result.map(|()| {
                    self.state = State::Open;
                    token
                })
            }
            State::Open => {
                let mut close = false;
                let result = self
                    .engine
                    .transact(owner, self.scope.epoch, wire, |op, arenas| {
                        if self.layout_frozen
                            && !matches!(
                                op,
                                HardwareOp::Upload { .. } | HardwareOp::Download { .. }
                            )
                        {
                            return Err(Error::Busy);
                        }
                        if let HardwareOp::Upload { staging, .. }
                        | HardwareOp::Download { staging, .. } = op
                        {
                            if let Some(reserved) = &reserved_staging {
                                let bytes = staging.bytes();
                                let offset = bytes
                                    .start
                                    .checked_sub(reserved.start)
                                    .and_then(|offset| u16::try_from(offset).ok());
                                let len = u16::try_from(bytes.end - bytes.start).ok();
                                if !offset.zip(len).is_some_and(|(offset, len)| {
                                    s::transfer_clear_of_record(offset, len)
                                }) {
                                    return Err(Error::Invalid);
                                }
                            }
                        }
                        self.backend.apply(self.scope, op, arenas)?;
                        close = op == HardwareOp::Close;
                        Ok(())
                    });
                if close {
                    self.staging_live = false;
                    self.state = State::Closed;
                }
                result
            }
            State::Lost | State::Closed => unreachable!("request already rejected"),
        };
        if result == Err(Error::Lost) {
            self.lose();
        }
        self.check_scope()?;
        result
    }

    /// The outer router must pass the authenticated sender and context token
    /// from its validated submit request. The backend owns the selected work.
    /// All resource bindings stay frozen until observe_retirement succeeds.
    pub(super) fn launch(
        &mut self,
        owner: (u32, u32),
        token: u64,
        native_spans: &[MappedExtent],
    ) -> Result<ExecutionTicket, Error> {
        if self.submit_queue.is_some() {
            return Err(Error::Busy);
        }
        if owner != self.engine.owner_epoch().0 {
            return Err(Error::Denied);
        }
        if token != self.engine.token() {
            return Err(Error::Stale);
        }
        match self.state {
            State::Lost | State::Closed => return Err(Error::Lost),
            State::Unopened => return Err(Error::Busy),
            State::Open => {}
        }
        if self.owed.is_some() || self.execution.is_some() {
            return Err(Error::Busy);
        }
        self.check_scope()?;
        let execution = self
            .engine
            .begin_execution(owner, self.scope.epoch, native_spans)?;
        let ticket = execution.ticket;
        let result = self.backend.launch(self.scope, &execution);
        self.execution = Some(ticket);
        self.check_scope()?;
        match result {
            Ok(()) => Ok(ticket),
            Err(Error::Lost) => {
                self.lose();
                Err(Error::Lost)
            }
            Err(error) => {
                // SAFETY: Backend promises an ordinary error made no publication.
                if unsafe {
                    self.engine
                        .finish_execution(ticket, ExecutionOutcome::Retired)
                }
                .is_err()
                {
                    self.lose();
                    return Err(Error::Lost);
                }
                self.execution = None;
                Err(error)
            }
        }
    }

    pub(super) fn observe_retirement(&mut self, ticket: ExecutionTicket) -> Result<bool, Error> {
        if self.submit_queue.is_some() {
            return Err(Error::Busy);
        }
        self.poll_execution_retirement(ticket)
    }

    fn poll_execution_retirement(&mut self, ticket: ExecutionTicket) -> Result<bool, Error> {
        if self.state == State::Lost {
            return Err(Error::Lost);
        }
        if self.execution != Some(ticket) {
            return Err(Error::Stale);
        }
        self.check_scope()?;
        let observation = self.backend.retire(self.scope, ticket);
        self.check_scope()?;
        match observation {
            Retirement::Pending => Ok(false),
            Retirement::Uncertain => {
                self.lose();
                Err(Error::Lost)
            }
            Retirement::Verified => {
                // SAFETY: Backend certifies retirement for this ticket in this VAS.
                if unsafe {
                    self.engine
                        .finish_execution(ticket, ExecutionOutcome::Retired)
                }
                .is_err()
                {
                    self.lose();
                    return Err(Error::Lost);
                }
                self.execution = None;
                Ok(true)
            }
        }
    }
}

impl<'a, B: BoundBackend> Adapter<'a, B> {
    /// Install the page validated before the grant was opened.
    pub(super) fn install_primary(&mut self, primary: PrimaryPage<'a>) {
        self.bound_primary = Some(primary);
    }

    /// Share the one reply obligation with the resource route. Poll remains
    /// observational. The service advances verified retirement separately.
    pub(super) fn route_bound(
        &mut self,
        message: PdxMessage,
        native_spans: &[MappedExtent],
        send: impl FnMut(u32, u64) -> bool,
    ) -> Route {
        if message.type_id != s::OP {
            return self.route(message, send);
        }
        self.route_owner(message, send, |adapter, message| {
            adapter.bound_request(message, native_spans)
        })
    }

    fn bound_request(
        &mut self,
        message: PdxMessage,
        native_spans: &[MappedExtent],
    ) -> Result<u64, Error> {
        let owner = (message.caller_pd, message.caller_task);
        let (expected_owner, epoch) = self.engine.owner_epoch();
        if owner != expected_owner {
            return Err(Error::Denied);
        }
        if self.state != State::Open {
            return Err(Error::Lost);
        }
        let token = self.engine.token();
        let expected_submit = s::Wire::new(s::Method::Submit, token, s::POINT);
        let expected_poll = s::Wire::new(s::Method::Poll, token, s::POINT);
        if ![expected_submit.args[0], expected_poll.args[0]].contains(&message.arg0) {
            return Err(Error::Unsupported);
        }
        if message.arg1 != token {
            return Err(Error::Stale);
        }
        if message.arg2 != s::POINT {
            return Err(Error::Invalid);
        }
        self.check_scope()?;
        if message.arg0 == expected_poll.args[0] {
            return self.submit_queue.as_mut().ok_or(Error::Unsupported)?.poll(
                self.engine.protocol(),
                owner,
                epoch,
                expected_poll,
            );
        }
        if self.submit_queue.is_none() {
            return Err(Error::Unsupported);
        }

        let staging =
            match self
                .backend
                .snapshot_submit(self.scope, owner, self.engine.submit_staging())
            {
                Ok(staging) => staging,
                Err(Error::Lost) => {
                    self.lose();
                    return Err(Error::Lost);
                }
                Err(error) => return Err(error),
            };
        self.check_scope()?;
        let queue = self.submit_queue.as_mut().ok_or(Error::Unsupported)?;
        let primary = self.bound_primary.as_ref().ok_or(Error::Lost)?;
        let mut retire_target = None;
        let result = self.engine.submit_bound(
            queue,
            owner,
            epoch,
            expected_submit,
            &staging,
            primary,
            native_spans,
            |launch| {
                let target = self.backend.launch_bound(self.scope, launch)?;
                if !target.matches(self.scope, launch.execution.ticket) {
                    return Err(Error::Lost);
                }
                retire_target = Some(target);
                Ok(())
            },
        );
        if let Ok((_, Some(ticket))) = result {
            self.execution = Some(ticket);
            self.bound_retire_target = retire_target;
        } else if result == Err(Error::Lost) {
            self.lose();
        }
        self.check_scope()?;
        result.map(|(point, _)| point)
    }

    /// Called by the single inbox owner, outside the read-only Poll path.
    pub(super) fn advance_bound_retirement(&mut self) -> Result<bool, Error> {
        if self.state == State::Lost {
            return Err(Error::Lost);
        }
        if self.submit_queue.is_none() {
            return Err(Error::Unsupported);
        }
        let ticket = self.execution.ok_or(Error::Stale)?;
        self.check_scope()?;
        let receipt = match self.bound_retire_target.as_ref() {
            Some(target) if target.matches(self.scope, ticket) => self.backend.retire_bound(target),
            _ => Err(Error::Lost),
        };
        self.check_scope()?;
        match receipt {
            Ok(None) => return Ok(false),
            Ok(Some(ref receipt)) if receipt.matches(self.scope, ticket) => {}
            _ => {
                self.lose();
                return Err(Error::Lost);
            }
        }
        // SAFETY: the only typed receipt certifies this exact channel and ticket.
        if unsafe {
            self.engine
                .finish_execution(ticket, ExecutionOutcome::Retired)
        }
        .is_err()
        {
            self.lose();
            return Err(Error::Lost);
        }
        let (owner, epoch) = self.engine.owner_epoch();
        let token = self.engine.token();
        if self
            .submit_queue
            .as_mut()
            .ok_or(Error::Unsupported)?
            .complete(owner, epoch, token, s::POINT, true)
            .is_err()
        {
            self.lose();
            return Err(Error::Lost);
        }
        self.execution = None;
        self.bound_retire_target = None;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvk_resource_v2::tests::fixture;
    use r::Method;
    use sex_gpu_nv::pte::{Access, Aperture};

    const OWNER: (u32, u32) = (8, 9);

    struct Fake {
        scope: Scope,
        opens: usize,
        revokes: usize,
        revoke_failures: usize,
        applies: usize,
        launches: usize,
        retirement: Retirement,
        change_root_on_apply: bool,
    }

    // SAFETY: these tests model observations and perform no hardware access.
    unsafe impl Backend for Fake {
        fn observe_scope(&mut self) -> Result<Scope, Error> {
            Ok(self.scope)
        }

        fn open(&mut self, scope: Scope, owner: (u32, u32), token: u64) -> Result<(), Error> {
            assert_eq!(scope, self.scope);
            assert_eq!(owner, OWNER);
            assert_eq!(token >> 32, u64::from(scope.epoch));
            self.opens += 1;
            Ok(())
        }

        fn revoke_staging(&mut self, _: Scope, owner: (u32, u32)) -> Result<(), Error> {
            assert_eq!(owner, OWNER);
            self.revokes += 1;
            if self.revoke_failures != 0 {
                self.revoke_failures -= 1;
                return Err(Error::Busy);
            }
            Ok(())
        }

        fn apply(&mut self, scope: Scope, _: HardwareOp, _: &Arenas<'_>) -> Result<(), Error> {
            assert_eq!(scope, self.scope);
            self.applies += 1;
            if self.change_root_on_apply {
                self.scope.root += r::PAGE;
            }
            Ok(())
        }

        fn launch(&mut self, scope: Scope, execution: &Execution<'_>) -> Result<(), Error> {
            assert_eq!(scope, self.scope);
            assert_eq!(
                execution
                    .resources(Access::ReadWrite)
                    .filter(Result::is_ok)
                    .count(),
                1
            );
            self.launches += 1;
            Ok(())
        }

        fn retire(&mut self, scope: Scope, _: ExecutionTicket) -> Retirement {
            assert_eq!(scope, self.scope);
            self.retirement
        }
    }

    fn adapter(engine: Engine<'_>) -> Adapter<'_, Fake> {
        let epoch = engine.owner_epoch().1;
        let scope = Scope::new(epoch, epoch, 11, 12, 0x0080_0000).unwrap();
        assert_eq!(scope.vas_identity(), (11, 12, 0x0080_0000));
        Adapter::new(
            engine,
            scope,
            Fake {
                scope,
                opens: 0,
                revokes: 0,
                revoke_failures: 0,
                applies: 0,
                launches: 0,
                retirement: Retirement::Pending,
                change_root_on_apply: false,
            },
        )
        .unwrap()
    }

    fn message(method: Method, target: u64, value: u64) -> PdxMessage {
        let wire = Wire::new(method, target, value);
        PdxMessage {
            type_id: wire.opcode,
            arg0: wire.args[0],
            arg1: wire.args[1],
            arg2: wire.args[2],
            caller_pd: OWNER.0,
            caller_task: OWNER.1,
        }
    }

    fn call(a: &mut Adapter<'_, Fake>, m: PdxMessage) -> u64 {
        let mut word = None;
        assert!(matches!(
            a.route(m, |pd, value| {
                assert_eq!(pd, m.caller_pd);
                assert!(word.replace(value).is_none());
                true
            }),
            Route::Handled
        ));
        word.unwrap()
    }

    fn open(a: &mut Adapter<'_, Fake>) -> u64 {
        call(a, message(Method::Open, a.scope.epoch.into(), 0))
    }

    fn native_span() -> MappedExtent {
        MappedExtent {
            gpu_va: 0x0060_0000,
            backing: 0x7100_0000..0x7100_1000,
            aperture: Aperture::CoherentSystem,
            access: Access::ReadOnly,
            privileged: false,
        }
    }

    #[test]
    fn authenticated_route_retries_original_reply_without_replaying_hardware() {
        fixture(|engine| {
            let mut a = adapter(engine);
            let open_message = message(Method::Open, a.scope.epoch.into(), 0);
            let impostor = PdxMessage {
                caller_task: 10,
                ..open_message
            };
            assert_eq!(call(&mut a, impostor), Error::Denied as u64);
            assert_eq!(a.backend.opens, 0);
            assert!(matches!(
                a.route(open_message, |_, _| false),
                Route::Handled
            ));
            let token = a.engine.token();
            let allocate = message(Method::AllocGart, token, r::PAGE);
            assert!(matches!(a.route(allocate, |_, _| false), Route::Deferred(m) if m == allocate));
            let other = PdxMessage {
                type_id: 42,
                ..allocate
            };
            assert!(
                matches!(a.route(other, |_, _| panic!("other route")), Route::Other(m) if m == other)
            );
            assert_eq!(a.backend.applies, 0);
            assert_eq!(a.backend.opens, 1);

            assert!(a.retry_reply(|pd, word| {
                assert_eq!((pd, word), (OWNER.0, token));
                true
            }));
            assert!(a.retry_reply(|_, _| panic!("reply already sent")));
            assert!(
                matches!(a.route(other, |_, _| panic!("non-v2 route")), Route::Other(m) if m == other)
            );
            let handle = call(&mut a, allocate);
            assert_ne!(handle, token);
            assert_eq!(a.backend.applies, 1);
            assert_eq!(call(&mut a, open_message), Error::Invalid as u64);
        });
    }

    #[test]
    fn foreign_denial_and_owed_reply_do_not_block_other_routes() {
        fixture(|engine| {
            let mut a = adapter(engine);
            let open_message = message(Method::Open, a.scope.epoch.into(), 0);
            let foreign = PdxMessage {
                caller_pd: OWNER.0 + 1,
                ..open_message
            };
            assert!(matches!(
                a.route(foreign, |_, word| {
                    assert_eq!(word, Error::Denied as u64);
                    false
                }),
                Route::Handled
            ));
            assert!(a.retry_reply(|_, _| panic!("foreign request never owns an owed reply")));
            assert!(matches!(
                a.route(open_message, |_, _| false),
                Route::Handled
            ));
            let other = PdxMessage {
                type_id: 42,
                ..open_message
            };
            assert!(
                matches!(a.route(other, |_, _| panic!("other route")), Route::Other(m) if m == other)
            );
            for _ in 0..14 {
                assert!(!a.retry_reply(|_, _| false));
            }
            assert!(a.retry_reply(|_, _| false));
            assert!(a.cleanup_pending());
            assert_eq!(a.backend.revokes, 0);
            a.backend.revoke_failures = 1;
            assert_eq!(a.retry_staging_revoke(), Err(Error::Busy));
            assert!(a.cleanup_pending());
            assert!(
                matches!(a.route(other, |_, _| panic!("other route")), Route::Other(m) if m == other)
            );
            assert_eq!(call(&mut a, open_message), Error::Lost as u64);
            assert!(a.cleanup_pending());
            assert_eq!(a.retry_staging_revoke(), Ok(()));
            assert!(!a.cleanup_pending());
            assert_eq!(a.retry_staging_revoke(), Ok(()));
            assert_eq!(a.backend.revokes, 2);
            assert_eq!(call(&mut a, open_message), Error::Lost as u64);
        });
    }

    #[test]
    fn owner_exit_revokes_staging_and_blocks_reuse() {
        fixture(|engine| {
            let mut a = adapter(engine);
            let token = open(&mut a);
            a.backend.revoke_failures = 1;
            // SAFETY: this model supplies the original owner's lifecycle event.
            assert_eq!(unsafe { a.owner_exited(OWNER) }, Err(Error::Busy));
            assert!(a.cleanup_pending());
            assert_eq!(a.retry_staging_revoke(), Ok(()));
            assert_eq!(a.backend.revokes, 2);
            assert!(!a.cleanup_pending());
            assert_eq!(
                call(&mut a, message(Method::AllocLocal, token, r::PAGE)),
                Error::Lost as u64
            );
        });
    }

    #[test]
    fn shared_vas_keeps_leases_frozen_until_exact_ticket_retires() {
        fixture(|engine| {
            let mut a = adapter(engine);
            let token = open(&mut a);
            let handle = call(&mut a, message(Method::AllocLocal, token, r::PAGE));
            assert_eq!(call(&mut a, message(Method::Bind, handle, r::VA_START)), 0);
            assert_eq!(
                a.launch((OWNER.0, 100), token, &[native_span()]),
                Err(Error::Denied)
            );
            assert_eq!(
                a.launch(OWNER, token + 1, &[native_span()]),
                Err(Error::Stale)
            );
            let first = a.launch(OWNER, token, &[native_span()]).unwrap();
            assert_eq!(a.observe_retirement(first), Ok(false));
            assert_eq!(
                call(&mut a, message(Method::Unbind, handle, r::VA_START)),
                Error::Busy as u64
            );
            assert_eq!(a.backend.applies, 2);
            a.backend.retirement = Retirement::Verified;
            assert_eq!(a.observe_retirement(first), Ok(true));
            let second = a.launch(OWNER, token, &[native_span()]).unwrap();
            assert_eq!(a.observe_retirement(first), Err(Error::Stale));
            assert_eq!(a.observe_retirement(second), Ok(true));
            assert_eq!(
                call(&mut a, message(Method::Unbind, handle, r::VA_START)),
                0
            );
            assert_eq!(call(&mut a, message(Method::Free, handle, 0)), 0);
            assert_eq!(call(&mut a, message(Method::Close, token, 0)), 0);
            assert_eq!(
                call(&mut a, message(Method::AllocLocal, token, r::PAGE)),
                Error::Lost as u64
            );
            assert_eq!(a.backend.launches, 2);
        });
    }

    #[test]
    fn changed_root_or_ambiguous_retirement_closes_mutation_admission() {
        fixture(|engine| {
            let mut a = adapter(engine);
            let token = open(&mut a);
            a.backend.change_root_on_apply = true;
            assert_eq!(
                call(&mut a, message(Method::AllocLocal, token, r::PAGE)),
                Error::Lost as u64
            );
            assert_eq!(
                call(&mut a, message(Method::AllocLocal, token, r::PAGE)),
                Error::Lost as u64
            );
            assert_eq!(a.backend.applies, 1);
        });
        fixture(|engine| {
            let mut a = adapter(engine);
            let token = open(&mut a);
            let handle = call(&mut a, message(Method::AllocLocal, token, r::PAGE));
            assert_eq!(call(&mut a, message(Method::Bind, handle, r::VA_START)), 0);
            let ticket = a.launch(OWNER, token, &[native_span()]).unwrap();
            a.backend.retirement = Retirement::Uncertain;
            assert_eq!(a.observe_retirement(ticket), Err(Error::Lost));
            a.backend.retirement = Retirement::Verified;
            assert_eq!(a.observe_retirement(ticket), Err(Error::Lost));
            assert_eq!(
                call(&mut a, message(Method::Free, handle, 0)),
                Error::Lost as u64
            );
        });
    }
}
