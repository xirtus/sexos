// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Bounded ownership of mappings for single-packet Ampere CE transfers.

use crate::{
    push,
    ring::{Channel, Error as RingError, Ring},
};
use core::{
    mem::ManuallyDrop,
    sync::atomic::{AtomicU64, Ordering},
};

/// Exclusive owned pins for the source, destination, 13-dword push buffer and
/// independent completion word. A concrete provider must also retain the VM and
/// channel-wide backing on which these pins depend.
///
/// # Safety
/// All four ranges must be mapped in the submission channel, correctly sized and
/// physically disjoint. No other writer may touch the fence or push buffer.
/// read_fence observes coherent device writes with acquire ordering. write_packet
/// stages the complete packet before the channel's publication barrier.
pub unsafe trait CopyMappings: 'static {
    fn source(&self) -> u64;
    fn destination(&self) -> u64;
    fn fence_address(&self) -> u64;
    fn push_address(&self) -> u64;
    fn read_fence(&self) -> u32;
    fn write_packet(&mut self, words: [u32; 13]);
}

/// Channel backend tied to its current VM/lease generation.
///
/// # Safety
/// Return true only when these mappings belong to this live channel generation,
/// both transfer ranges cover `bytes`, and the fence/push slices are exclusive
/// even relative to other active submissions. Backing must remain pinned if leaked.
pub unsafe trait CopyChannel<M: CopyMappings>: Channel + 'static {
    fn owns(&self, mappings: &M, bytes: u32) -> bool;
}

/// # Safety
/// The extra mapping is local VRAM and physically disjoint from every
/// other mapping. This submission owns space for the entire 22-dword packet.
pub unsafe trait RoundtripMappings: CopyMappings {
    fn bounce(&self) -> u64;
    fn write_roundtrip(&mut self, words: [u32; 22]);
}

/// # Safety
/// Return true only when all five mappings belong to this channel generation
/// and the VRAM bounce, source, and destination each cover `bytes`.
pub unsafe trait RoundtripChannel<M: RoundtripMappings>: CopyChannel<M> {
    fn owns_roundtrip(&self, mappings: &M, bytes: u32) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

pub enum Submit<M> {
    /// No publication took place. Ownership is immediately returned.
    Rejected(M),
    Pending(Ticket),
    /// USERD was published; the GPU may have fetched the entry.
    Uncertain(Ticket),
}

struct Active<M> {
    ticket: Ticket,
    expected: u32,
    mappings: ManuallyDrop<M>,
}

/// One tracker per bound channel. Dropping a tracker with outstanding work leaks
/// its pins and channel owner deliberately: no Rust destructor may unmap live DMA.
pub struct Tracker<C: CopyChannel<M>, M: CopyMappings, const N: usize> {
    channel: ManuallyDrop<C>,
    ring: Ring,
    active: [Option<Active<M>>; N],
    uncertain: bool,
}

impl<C: CopyChannel<M>, M: CopyMappings, const N: usize> Tracker<C, M, N> {
    /// # Safety
    /// The ring and token must belong to this allocated channel, already bound to
    /// AMPERE_DMA_COPY_B on SUBC_COPY. This tracker must be its only submitter.
    pub unsafe fn new(channel: C, ring: Ring) -> Self {
        Self {
            channel: ManuallyDrop::new(channel),
            ring,
            active: core::array::from_fn(|_| None),
            uncertain: false,
        }
    }

    pub fn submit(&mut self, mappings: M, bytes: u32) -> Submit<M> {
        self.submit_packet(
            mappings,
            |channel, pins| channel.owns(pins, bytes),
            |pins, payload| push::copy_linear(pins.source(), pins.destination(), bytes, pins.fence_address(), payload),
            M::write_packet,
        )
    }

    pub fn submit_roundtrip(&mut self, mappings: M, bytes: u32) -> Submit<M>
    where
        C: RoundtripChannel<M>,
        M: RoundtripMappings,
    {
        self.submit_packet(
            mappings,
            |channel, pins| channel.owns_roundtrip(pins, bytes),
            |pins, payload| push::copy_roundtrip(pins.source(), pins.bounce(), pins.destination(), bytes, pins.fence_address(), payload),
            M::write_roundtrip,
        )
    }

    fn submit_packet<const WORDS: usize>(
        &mut self,
        mut mappings: M,
        owns: impl FnOnce(&C, &M) -> bool,
        encode: impl FnOnce(&M, u32) -> Option<[u32; WORDS]>,
        write: impl FnOnce(&mut M, [u32; WORDS]),
    ) -> Submit<M> {
        let Some(slot) = self.active.iter_mut().find(|slot| slot.is_none()) else {
            return Submit::Rejected(mappings);
        };
        if self.uncertain || !owns(&self.channel, &mappings) {
            return Submit::Rejected(mappings);
        }
        let pb = mappings.push_address();
        let payload = mappings.read_fence().wrapping_add(1);
        let Some(packet) = encode(&mappings, payload) else {
            return Submit::Rejected(mappings);
        };
        let words = packet.len() as u32;
        if push::try_gp_entry(pb, words).is_none() {
            return Submit::Rejected(mappings);
        }
        let Ok(id) =
            NEXT_TICKET.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        else {
            return Submit::Rejected(mappings);
        };
        let ticket = Ticket(id);
        write(&mut mappings, packet);
        *slot = Some(Active {
            ticket,
            expected: payload,
            mappings: ManuallyDrop::new(mappings),
        });
        self.uncertain = true;
        match self.ring.submit_push(&mut *self.channel, pb, words) {
            Ok(_) => {
                self.uncertain = false;
                Submit::Pending(ticket)
            }
            Err(RingError::NotificationUncertain) => Submit::Uncertain(ticket),
            Err(RingError::Full | RingError::BadSize | RingError::InvalidSegment | RingError::ReadFailed) => {
                self.uncertain = false;
                Submit::Rejected(ManuallyDrop::into_inner(slot.take().unwrap().mappings))
            }
        }
    }

    /// Return the pins only for this live ticket and exactly its fresh fence.
    pub fn completed(&mut self, ticket: Ticket) -> Option<M> {
        let slot = self
            .active
            .iter_mut()
            .find(|s| s.as_ref().is_some_and(|a| a.ticket == ticket))?;
        let active = slot.as_ref()?;
        if active.mappings.read_fence() != active.expected {
            return None;
        }
        Some(ManuallyDrop::into_inner(slot.take()?.mappings))
    }

    /// Release remaining pins and return the channel owner for teardown.
    ///
    /// # Safety
    /// The owner must have independently verified this channel has stopped or the
    /// device has reset and drained its DMA. A timeout or GPGet advance is insufficient.
    pub unsafe fn after_quiescence(mut self) -> C {
        for active in self.active.iter_mut().filter_map(Option::take) {
            drop(ManuallyDrop::into_inner(active.mappings));
        }
        // The channel owner is stored in ManuallyDrop and is extracted exactly once.
        unsafe { ManuallyDrop::take(&mut self.channel) }
    }
}
