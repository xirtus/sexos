// SPDX-License-Identifier: MIT
//! Proposed resource-bound PD53 submit protocol. See ../NVK_SUBMIT_V2.md.

use super::resource_v2::{BoundResource, Context, Error, Placement, PAGE, VA_START};

pub const OP: u64 = 0x4e56_5302;
pub const VERSION: u64 = 2;
pub const POINT: u64 = 1;
pub const MAX_SCATTER: usize = 6;
const HEADER_BYTES: usize = 24;
const ENTRY_BYTES: usize = 24;
pub const MAX_RECORD_BYTES: usize = HEADER_BYTES + MAX_SCATTER * ENTRY_BYTES;
/// Submit owns this prefix of the one-page staging grant for the context's
/// lifetime. Resource Upload/Download must use only the remainder.
pub const TRANSFER_STAGING_OFFSET: u16 = MAX_RECORD_BYTES as u16;
pub const TRANSFER_CHUNK_BYTES: usize = PAGE as usize - MAX_RECORD_BYTES;

pub fn transfer_clear_of_record(staging_offset: u16, bytes: u16) -> bool {
    bytes != 0
        && staging_offset >= TRANSFER_STAGING_OFFSET
        && u32::from(staging_offset) + u32::from(bytes) <= PAGE as u32
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Method {
    Submit = 1,
    Poll = 2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Wire {
    pub opcode: u64,
    pub args: [u64; 3],
}

impl Wire {
    pub fn new(method: Method, token: u64, point: u64) -> Self {
        Self {
            opcode: OP,
            args: [(VERSION << 32) | method as u64, token, point],
        }
    }

    fn check(self, method: Method) -> Result<(u64, u64), Error> {
        if self.opcode != OP || self.args[0] != ((VERSION << 32) | method as u64) {
            return Err(Error::Unsupported);
        }
        if self.args[2] != POINT {
            return Err(Error::Invalid);
        }
        Ok((self.args[1], self.args[2]))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum Kernel {
    MesaSm86AddOne = 1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Access {
    Read = 1,
    Write = 2,
    ReadWrite = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scatter {
    pub object: u64,
    pub offset: u32,
    pub bytes: u32,
    pub access: Access,
}

const EMPTY: Scatter = Scatter {
    object: 0,
    offset: 0,
    bytes: 0,
    access: Access::Read,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record {
    token: u64,
    point: u64,
    kernel: Kernel,
    entries: [Scatter; MAX_SCATTER],
    count: usize,
}

impl Record {
    pub fn new(token: u64, point: u64, kernel: Kernel, entries: &[Scatter]) -> Result<Self, Error> {
        if point != POINT || entries.is_empty() || entries.len() > MAX_SCATTER {
            return Err(Error::Invalid);
        }
        for (i, entry) in entries.iter().enumerate() {
            let end = entry
                .offset
                .checked_add(entry.bytes)
                .ok_or(Error::Invalid)?;
            if entry.object == 0
                || entry.bytes == 0
                || entries[..i].iter().any(|prior| {
                    entry.object == prior.object
                        && entry.offset < prior.offset + prior.bytes
                        && prior.offset < end
                })
            {
                return Err(Error::Invalid);
            }
        }
        let mut record = Self {
            token,
            point,
            kernel,
            entries: [EMPTY; MAX_SCATTER],
            count: entries.len(),
        };
        record.entries[..entries.len()].copy_from_slice(entries);
        Ok(record)
    }

    pub fn encode(&self) -> [u8; MAX_RECORD_BYTES] {
        let mut out = [0; MAX_RECORD_BYTES];
        out[..8].copy_from_slice(&self.token.to_le_bytes());
        out[8..16].copy_from_slice(&self.point.to_le_bytes());
        out[16..18].copy_from_slice(&(self.kernel as u16).to_le_bytes());
        out[18..20].copy_from_slice(&(self.count as u16).to_le_bytes());
        let len = HEADER_BYTES + self.count * ENTRY_BYTES;
        for (entry, bytes) in self.entries[..self.count]
            .iter()
            .zip(out[HEADER_BYTES..len].chunks_exact_mut(ENTRY_BYTES))
        {
            bytes[..8].copy_from_slice(&entry.object.to_le_bytes());
            bytes[8..12].copy_from_slice(&entry.offset.to_le_bytes());
            bytes[12..16].copy_from_slice(&entry.bytes.to_le_bytes());
            bytes[16] = entry.access as u8;
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != MAX_RECORD_BYTES {
            return Err(Error::Invalid);
        }
        let count = usize::from(u16::from_le_bytes(bytes[18..20].try_into().unwrap()));
        if !(1..=MAX_SCATTER).contains(&count) || bytes[20..24] != [0; 4] {
            return Err(Error::Invalid);
        }
        let end = HEADER_BYTES + count * ENTRY_BYTES;
        if bytes[end..].iter().any(|&byte| byte != 0) {
            return Err(Error::Invalid);
        }
        let kernel = match u16::from_le_bytes(bytes[16..18].try_into().unwrap()) {
            1 => Kernel::MesaSm86AddOne,
            _ => return Err(Error::Unsupported),
        };
        let mut entries = [EMPTY; MAX_SCATTER];
        for (entry, bytes) in entries[..count]
            .iter_mut()
            .zip(bytes[HEADER_BYTES..end].chunks_exact(ENTRY_BYTES))
        {
            if bytes[17..24] != [0; 7] {
                return Err(Error::Invalid);
            }
            *entry = Scatter {
                object: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                offset: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
                bytes: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
                access: match bytes[16] {
                    1 => Access::Read,
                    2 => Access::Write,
                    3 => Access::ReadWrite,
                    _ => return Err(Error::Invalid),
                },
            };
        }
        Self::new(
            u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            kernel,
            &entries[..count],
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Submission {
    pub token: u64,
    pub point: u64,
    pub binding: BoundResource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Ready,
    Pending,
    Complete,
    Lost,
}

/// One-shot state for the original activated context. An accepted record
/// remains accepted after completion: a new record needs a new context.
/// Serialization, the
/// client staging grant, and actual GPU ownership all belong to PD53.
pub struct Queue {
    token: u64,
    owner: (u32, u32),
    epoch: u32,
    phase: Phase,
    accepted: Option<Record>,
}

impl Queue {
    pub fn new(resources: &Context, owner: (u32, u32), epoch: u32) -> Result<Self, Error> {
        let token = resources.token();
        resources.authenticate(owner, epoch, token)?;
        Ok(Self {
            token,
            owner,
            epoch,
            phase: Phase::Ready,
            accepted: None,
        })
    }

    /// `publish` may return a definitive refusal only before any work or
    /// uncertain mutation. Use Lost when publication cannot be established.
    /// Success retains all referenced GPU backing through verified retirement.
    pub fn submit(
        &mut self,
        resources: &Context,
        owner: (u32, u32),
        epoch: u32,
        wire: Wire,
        staging_snapshot: &[u8],
        publish: impl FnOnce(Submission) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        let (token, point) = self.authenticate(resources, owner, epoch, wire, Method::Submit)?;
        let record = Record::decode(staging_snapshot)?;
        if (record.token, record.point) != (token, point) {
            return Err(Error::Stale);
        }
        if let Some(previous) = self.accepted {
            // A duplicate acknowledgement carries the same point. It
            // bypasses publication even after the original work completes.
            return if previous == record {
                Ok(point)
            } else {
                Err(Error::Busy)
            };
        }
        let entry = record.entries[0];
        if record.count != 1
            || entry.offset != 0
            || u64::from(entry.bytes) != PAGE
            || entry.access != Access::ReadWrite
        {
            return Err(Error::Unsupported);
        }
        let binding = resources.bound_resource(owner, epoch, token, entry.object)?;
        if binding.va != VA_START || binding.bytes != PAGE || binding.placement != Placement::Local
        {
            return Err(Error::Unsupported);
        }
        match publish(Submission {
            token,
            point,
            binding,
        }) {
            Ok(()) => {
                self.accepted = Some(record);
                self.phase = Phase::Pending;
                Ok(point)
            }
            Err(error) => {
                if error == Error::Lost {
                    self.phase = Phase::Lost;
                }
                Err(error)
            }
        }
    }

    pub fn poll(
        &mut self,
        resources: &Context,
        owner: (u32, u32),
        epoch: u32,
        wire: Wire,
    ) -> Result<u64, Error> {
        let (_, point) = self.authenticate(resources, owner, epoch, wire, Method::Poll)?;
        match self.phase {
            Phase::Pending => Ok(0),
            Phase::Complete => Ok(point),
            _ => Err(Error::Invalid),
        }
    }

    /// Feed the outcome from the owner's verified execution receipt. A late
    /// or duplicate outcome cannot change an already terminal point.
    pub fn complete(
        &mut self,
        owner: (u32, u32),
        epoch: u32,
        token: u64,
        point: u64,
        verified: bool,
    ) -> Result<(), Error> {
        if point != POINT {
            return Err(Error::Stale);
        }
        self.check_identity(owner, epoch, token)?;
        if self.phase != Phase::Pending {
            return Err(Error::Busy);
        }
        self.phase = if verified {
            Phase::Complete
        } else {
            Phase::Lost
        };
        Ok(())
    }

    fn authenticate(
        &mut self,
        resources: &Context,
        owner: (u32, u32),
        epoch: u32,
        wire: Wire,
        method: Method,
    ) -> Result<(u64, u64), Error> {
        let (token, point) = wire.check(method)?;
        self.check_identity(owner, epoch, token)?;
        let result = resources.authenticate(owner, epoch, token);
        if result == Err(Error::Lost) {
            self.phase = Phase::Lost;
        }
        result?;
        if self.phase == Phase::Lost {
            return Err(Error::Lost);
        }
        Ok((token, point))
    }

    fn check_identity(&mut self, owner: (u32, u32), epoch: u32, token: u64) -> Result<(), Error> {
        if owner != self.owner {
            return Err(Error::Denied);
        }
        if token != self.token {
            return Err(Error::Stale);
        }
        if epoch != self.epoch {
            self.phase = Phase::Lost;
        }
        if self.phase == Phase::Lost {
            return Err(Error::Lost);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::resource_v2::{Method as ResourceMethod, Wire as ResourceWire};
    use super::*;

    const OWNER: (u32, u32) = (7, 42);
    const EPOCH: u32 = 3;

    fn fixture() -> (Context, Queue, u64) {
        let mut context = Context::open(
            OWNER,
            EPOCH,
            5,
            ResourceWire::new(ResourceMethod::Open, EPOCH.into(), 0),
        )
        .unwrap();
        let token = context.token();
        let object = context
            .transact(
                OWNER,
                EPOCH,
                ResourceWire::new(ResourceMethod::AllocLocal, token, PAGE),
                |_| Ok(()),
            )
            .unwrap();
        context
            .transact(
                OWNER,
                EPOCH,
                ResourceWire::new(ResourceMethod::Bind, object, VA_START),
                |_| Ok(()),
            )
            .unwrap();
        let queue = Queue::new(&context, OWNER, EPOCH).unwrap();
        (context, queue, object)
    }

    fn entry(object: u64) -> Scatter {
        Scatter {
            object,
            offset: 0,
            bytes: PAGE as u32,
            access: Access::ReadWrite,
        }
    }

    fn record(context: &Context, object: u64) -> [u8; MAX_RECORD_BYTES] {
        Record::new(
            context.token(),
            POINT,
            Kernel::MesaSm86AddOne,
            &[entry(object)],
        )
        .unwrap()
        .encode()
    }

    #[test]
    fn records_are_canonical_and_bounded() {
        let (context, _, object) = fixture();
        let token = context.token();
        let bytes = record(&context, object);
        assert_eq!(&bytes[..8], &token.to_le_bytes());
        assert_eq!(
            &bytes[HEADER_BYTES..HEADER_BYTES + 8],
            &object.to_le_bytes()
        );
        assert_eq!(Record::decode(&bytes).unwrap().encode(), bytes);
        assert_eq!(
            Record::decode(&bytes[..bytes.len() - 1]),
            Err(Error::Invalid)
        );

        let scatter = entry(object);
        let disjoint = Scatter {
            offset: PAGE as u32,
            ..scatter
        };
        let overlapping = Scatter {
            offset: PAGE as u32 - 1,
            ..scatter
        };
        let overflow = Scatter {
            offset: u32::MAX,
            ..scatter
        };
        assert!(Record::new(token, POINT, Kernel::MesaSm86AddOne, &[scatter, disjoint]).is_ok());
        for entries in [
            &[scatter, overlapping][..],
            &[overflow],
            &[scatter; MAX_SCATTER + 1],
            &[],
        ] {
            assert_eq!(
                Record::new(token, POINT, Kernel::MesaSm86AddOne, entries),
                Err(Error::Invalid)
            );
        }

        for index in [20, HEADER_BYTES + 17, MAX_RECORD_BYTES - 1] {
            let mut tampered = bytes;
            tampered[index] = 1;
            assert_eq!(Record::decode(&tampered), Err(Error::Invalid));
        }
    }

    #[test]
    fn authenticates_owner_epoch_context_object_and_point() {
        let (context, mut queue, object) = fixture();
        let wire = Wire::new(Method::Submit, context.token(), POINT);
        let bytes = record(&context, object);
        let never = |_| panic!("must not publish");
        assert_eq!(
            queue.submit(&context, (OWNER.0, OWNER.1 + 1), EPOCH, wire, &bytes, never),
            Err(Error::Denied)
        );
        assert_eq!(
            queue.submit(
                &context,
                OWNER,
                EPOCH,
                Wire::new(Method::Submit, context.token() + (1 << 20), POINT),
                &bytes,
                never
            ),
            Err(Error::Stale)
        );
        assert_eq!(
            queue.submit(
                &context,
                OWNER,
                EPOCH,
                Wire::new(Method::Submit, context.token(), POINT + 1),
                &bytes,
                never
            ),
            Err(Error::Invalid)
        );
        let bad_object = record(&context, object + 8);
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bad_object, never),
            Err(Error::Stale)
        );
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH + 1, wire, &bytes, never),
            Err(Error::Lost)
        );
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bytes, never),
            Err(Error::Lost)
        );
    }

    #[test]
    fn duplicate_acknowledgement_does_not_publish_or_advance_point() {
        let (context, mut queue, object) = fixture();
        let token = context.token();
        let wire = Wire::new(Method::Submit, token, POINT);
        let poll = Wire::new(Method::Poll, token, POINT);
        let bytes = record(&context, object);
        assert_eq!(
            queue.poll(&context, OWNER, EPOCH, poll),
            Err(Error::Invalid)
        );
        let mut published = 0;
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bytes, |submission| {
                assert_eq!(
                    submission,
                    Submission {
                        token,
                        point: POINT,
                        binding: BoundResource {
                            handle: object,
                            bytes: PAGE,
                            va: VA_START,
                            placement: Placement::Local,
                        }
                    }
                );
                published += 1;
                Ok(())
            }),
            Ok(POINT)
        );
        assert_eq!(published, 1);
        let never = |_| panic!("duplicate must not publish");
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bytes, never),
            Ok(POINT)
        );
        let mut changed = bytes;
        changed[HEADER_BYTES + 16] = Access::Read as u8;
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &changed, never),
            Err(Error::Busy)
        );
        assert_eq!(queue.poll(&context, OWNER, EPOCH, poll), Ok(0));
        assert_eq!(
            queue.complete(OWNER, EPOCH, token, POINT + 1, true),
            Err(Error::Stale)
        );
        assert_eq!(queue.complete(OWNER, EPOCH, token, POINT, true), Ok(()));
        assert_eq!(queue.poll(&context, OWNER, EPOCH, poll), Ok(POINT));
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bytes, never),
            Ok(POINT)
        );
        assert_eq!(
            queue.complete(OWNER, EPOCH, token, POINT, false),
            Err(Error::Busy)
        );
        assert_eq!(queue.poll(&context, OWNER, EPOCH, poll), Ok(POINT));
    }

    #[test]
    fn staging_transfers_cannot_touch_submit_record() {
        assert_eq!(MAX_RECORD_BYTES, 168);
        assert_eq!(TRANSFER_CHUNK_BYTES, 3928);
        assert!(!transfer_clear_of_record(0, 1));
        assert!(!transfer_clear_of_record(167, 1));
        assert!(!transfer_clear_of_record(168, 0));
        assert!(transfer_clear_of_record(168, 3928));
        assert!(transfer_clear_of_record(4095, 1));
        assert!(!transfer_clear_of_record(168, 3929));
        assert!(!transfer_clear_of_record(4095, 2));
        assert!(!transfer_clear_of_record(u16::MAX, u16::MAX));
    }

    #[test]
    fn timeout_or_uncertain_publication_permanently_loses_point() {
        let (context, mut queue, object) = fixture();
        let token = context.token();
        let wire = Wire::new(Method::Submit, token, POINT);
        let poll = Wire::new(Method::Poll, token, POINT);
        let bytes = record(&context, object);
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bytes, |_| Err(Error::Busy)),
            Err(Error::Busy)
        );
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bytes, |_| Err(Error::Lost)),
            Err(Error::Lost)
        );
        assert_eq!(queue.poll(&context, OWNER, EPOCH, poll), Err(Error::Lost));
        assert_eq!(
            queue.submit(&context, OWNER, EPOCH, wire, &bytes, |_| panic!()),
            Err(Error::Lost)
        );

        let mut queue = Queue::new(&context, OWNER, EPOCH).unwrap();
        queue
            .submit(&context, OWNER, EPOCH, wire, &bytes, |_| Ok(()))
            .unwrap();
        queue.complete(OWNER, EPOCH, token, POINT, false).unwrap();
        assert_eq!(
            queue.complete(OWNER, EPOCH, token, POINT, true),
            Err(Error::Lost)
        );
        assert_eq!(queue.poll(&context, OWNER, EPOCH, poll), Err(Error::Lost));
    }
}
