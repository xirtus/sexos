// SPDX-License-Identifier: GPL-3.0-only
//! Brootlite P2P Swarm Piece Scheduler & Tit-for-Tat Peer Unchoker.
//!
//! Pure `#![no_std]` + `alloc` module: compiles into Brootlite (`x86_64-sex-app.json`)
//! and is directly host-testable via `rustc --test --edition 2021 apps/brootlite/src/swarm_sched.rs`.
//!
//! Features:
//! - Sequential-first + rarest-first hybrid piece scheduler:
//!   1. Playback head buffer window `[playhead .. playhead + head_window]` (strictly sequential)
//!   2. Moov-atom tail pieces `[total_pieces - tail_window .. total_pieces]` for instant MP4/MKV seek
//!   3. Rarest-first across the remaining swarm pieces for swarm health
//!   4. Endgame duplicate-request mode with cancel-on-arrive notifications
//! - Tit-for-tat peer unchoke & optimistic-unchoke scheduler:
//!   - Integer EWMA download/upload rate tracking
//!   - Snub detection after configurable inactivity timeout
//!   - Periodic regular unchoke ranking + rotating optimistic unchoke slot

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Default number of sequential pieces prioritized ahead of the playhead.
pub const DEFAULT_HEAD_WINDOW: usize = 8;

/// Default number of tail pieces prioritized for MP4 `moov` atom / MKV Cues seek metadata.
pub const DEFAULT_TAIL_WINDOW: usize = 2;

/// Default remaining uncompleted piece count at or below which Endgame mode activates.
pub const DEFAULT_ENDGAME_THRESHOLD: usize = 4;

/// Default EWMA smoothing factor in permille (`300` = 0.30 weight on new sample).
pub const DEFAULT_EWMA_ALPHA_PERMILLE: u64 = 300;

/// Default inactivity window (ms) before an interested peer is marked snubbed (60 seconds).
pub const DEFAULT_SNUB_TIMEOUT_MS: u64 = 60_000;

/// Default regular unchoke slots (BitTorrent BEP-3 standard = 4).
pub const DEFAULT_REGULAR_UNCHOKE_SLOTS: usize = 4;

/// Default regular rechoke interval in milliseconds (10 seconds).
pub const DEFAULT_RECHOKE_INTERVAL_MS: u64 = 10_000;

/// Default optimistic unchoke rotation interval in milliseconds (30 seconds).
pub const DEFAULT_OPTIMISTIC_INTERVAL_MS: u64 = 30_000;

/// Priority tier assigned to a scheduled piece request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PiecePriority {
    /// Inside `[playhead .. playhead + head_window]` — strictly sequential.
    PlayheadWindow,
    /// Inside `[total_pieces - tail_window .. total_pieces]` — moov/cues seek metadata.
    MoovTail,
    /// Outside critical windows — chosen by lowest peer availability.
    RarestFirst,
    /// Duplicate request issued during Endgame mode.
    EndgameDuplicate,
}

/// A piece assignment returned by [`SwarmPieceScheduler::next_piece_for_peer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PieceAssignment {
    pub piece: usize,
    pub priority: PiecePriority,
}

/// Cancel notification emitted when a piece arrives while duplicate requests are in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancelRequest {
    pub peer_id: u32,
    pub piece: usize,
}

/// Configuration for [`SwarmPieceScheduler`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PieceSchedulerConfig {
    pub head_window: usize,
    pub tail_window: usize,
    pub endgame_threshold: usize,
}

impl Default for PieceSchedulerConfig {
    fn default() -> Self {
        Self {
            head_window: DEFAULT_HEAD_WINDOW,
            tail_window: DEFAULT_TAIL_WINDOW,
            endgame_threshold: DEFAULT_ENDGAME_THRESHOLD,
        }
    }
}

#[derive(Clone, Debug)]
struct PeerPieceMap {
    peer_id: u32,
    /// Bitset stored as `u64` words; bit `p` is set if this peer has piece `p`.
    bits: Vec<u64>,
}

impl PeerPieceMap {
    fn new(peer_id: u32, total_pieces: usize) -> Self {
        let words = (total_pieces + 63) / 64;
        Self {
            peer_id,
            bits: vec![0u64; words],
        }
    }

    #[inline]
    fn has(&self, piece: usize) -> bool {
        let word = piece / 64;
        let bit = piece % 64;
        word < self.bits.len() && ((self.bits[word] >> bit) & 1) != 0
    }

    #[inline]
    fn set(&mut self, piece: usize) -> bool {
        let word = piece / 64;
        let bit = piece % 64;
        if word >= self.bits.len() {
            return false;
        }
        let mask = 1u64 << bit;
        let was_set = (self.bits[word] & mask) != 0;
        self.bits[word] |= mask;
        !was_set
    }
}

/// Hybrid sequential-first + moov-tail + rarest-first + endgame P2P piece scheduler.
pub struct SwarmPieceScheduler {
    total_pieces: usize,
    config: PieceSchedulerConfig,
    playhead: usize,
    completed: Vec<bool>,
    completed_count: usize,
    /// Number of connected peers known to have each piece.
    availability: Vec<u32>,
    /// Peer IDs with currently active in-flight requests for each piece.
    in_flight: Vec<Vec<u32>>,
    /// Per-peer bitfields.
    peers: Vec<PeerPieceMap>,
}

impl SwarmPieceScheduler {
    /// Creates a new scheduler for a swarm with `total_pieces` pieces.
    pub fn new(total_pieces: usize, config: PieceSchedulerConfig) -> Self {
        Self {
            total_pieces,
            config,
            playhead: 0,
            completed: vec![false; total_pieces],
            completed_count: 0,
            availability: vec![0u32; total_pieces],
            in_flight: vec![Vec::new(); total_pieces],
            peers: Vec::new(),
        }
    }

    /// Total number of pieces in the torrent/swarm.
    pub fn total_pieces(&self) -> usize {
        self.total_pieces
    }

    /// Number of completed pieces.
    pub fn completed_count(&self) -> usize {
        self.completed_count
    }

    /// Number of remaining uncompleted pieces.
    pub fn remaining_count(&self) -> usize {
        self.total_pieces.saturating_sub(self.completed_count)
    }

    /// Completion progress in permille (`0..=1000`).
    pub fn completion_permille(&self) -> u16 {
        if self.total_pieces == 0 {
            return 1000;
        }
        let p = ((self.completed_count as u128) * 1000) / (self.total_pieces as u128);
        if p >= 1000 { 1000 } else { p as u16 }
    }

    /// Current playback head piece index.
    pub fn playhead(&self) -> usize {
        self.playhead
    }

    /// Moves the playback head (e.g., on user seek or playback advancement).
    pub fn set_playhead(&mut self, piece: usize) {
        if self.total_pieces == 0 {
            self.playhead = 0;
        } else {
            self.playhead = piece.min(self.total_pieces - 1);
        }
    }

    /// Number of contiguous completed pieces starting from the current playhead.
    pub fn contiguous_buffer_from_playhead(&self) -> usize {
        let mut n = 0usize;
        for idx in self.playhead..self.total_pieces {
            if self.completed[idx] {
                n += 1;
            } else {
                break;
            }
        }
        n
    }

    /// Registers or replaces a peer's full bitfield (`have_pieces` slice of piece indices).
    pub fn set_peer_pieces(&mut self, peer_id: u32, have_pieces: &[usize]) {
        self.remove_peer(peer_id);
        let mut map = PeerPieceMap::new(peer_id, self.total_pieces);
        for &p in have_pieces {
            if p < self.total_pieces && map.set(p) {
                self.availability[p] = self.availability[p].saturating_add(1);
            }
        }
        self.peers.push(map);
    }

    /// Marks that a peer has all pieces (seeder).
    pub fn set_peer_seeder(&mut self, peer_id: u32) {
        self.remove_peer(peer_id);
        let mut map = PeerPieceMap::new(peer_id, self.total_pieces);
        for p in 0..self.total_pieces {
            if map.set(p) {
                self.availability[p] = self.availability[p].saturating_add(1);
            }
        }
        self.peers.push(map);
    }

    /// Records a single `HAVE` message from `peer_id` for `piece`.
    pub fn record_peer_have(&mut self, peer_id: u32, piece: usize) {
        if piece >= self.total_pieces {
            return;
        }
        if let Some(map) = self.peers.iter_mut().find(|p| p.peer_id == peer_id) {
            if map.set(piece) {
                self.availability[piece] = self.availability[piece].saturating_add(1);
            }
        } else {
            let mut map = PeerPieceMap::new(peer_id, self.total_pieces);
            if map.set(piece) {
                self.availability[piece] = self.availability[piece].saturating_add(1);
            }
            self.peers.push(map);
        }
    }

    /// Removes a disconnected peer, updating piece availability and cancelling its in-flight requests.
    pub fn remove_peer(&mut self, peer_id: u32) {
        if let Some(pos) = self.peers.iter().position(|p| p.peer_id == peer_id) {
            let removed = self.peers.swap_remove(pos);
            for p in 0..self.total_pieces {
                if removed.has(p) {
                    self.availability[p] = self.availability[p].saturating_sub(1);
                }
            }
        }
        self.cancel_peer_requests(peer_id);
    }

    /// Cancels all in-flight piece requests assigned to `peer_id` (e.g., when choked).
    pub fn cancel_peer_requests(&mut self, peer_id: u32) {
        for reqs in &mut self.in_flight {
            reqs.retain(|&id| id != peer_id);
        }
    }

    /// Returns peer availability count for `piece`.
    pub fn piece_availability(&self, piece: usize) -> u32 {
        self.availability.get(piece).copied().unwrap_or(0)
    }

    /// Returns true if Endgame mode is active:
    /// either remaining uncompleted pieces `<= endgame_threshold`, or every uncompleted
    /// piece already has at least one in-flight request.
    pub fn in_endgame(&self) -> bool {
        let rem = self.remaining_count();
        if rem == 0 {
            return false;
        }
        if rem <= self.config.endgame_threshold {
            return true;
        }
        for p in 0..self.total_pieces {
            if !self.completed[p] && self.in_flight[p].is_empty() {
                return false;
            }
        }
        true
    }

    /// Selects and reserves the next piece for `peer_id` to download.
    ///
    /// Priority order:
    /// 1. Unrequested pieces in `[playhead .. playhead + head_window]` (sequential)
    /// 2. Unrequested pieces in `[total_pieces - tail_window .. total_pieces]` (moov tail)
    /// 3. Unrequested remaining pieces ordered rarest-first (lowest availability, then lowest index)
    /// 4. In Endgame mode, duplicate requests for in-flight pieces not yet requested from `peer_id`
    ///    (preferring playhead -> moov tail -> fewest duplicate requests -> lowest index).
    pub fn next_piece_for_peer(&mut self, peer_id: u32) -> Option<PieceAssignment> {
        let peer_pos = self.peers.iter().position(|p| p.peer_id == peer_id)?;

        // 1. Playback head buffer window (strictly sequential, unrequested).
        let head_end = self
            .playhead
            .saturating_add(self.config.head_window)
            .min(self.total_pieces);
        for p in self.playhead..head_end {
            if !self.completed[p] && self.in_flight[p].is_empty() && self.peers[peer_pos].has(p) {
                self.in_flight[p].push(peer_id);
                return Some(PieceAssignment {
                    piece: p,
                    priority: PiecePriority::PlayheadWindow,
                });
            }
        }

        // 2. Moov-atom tail pieces (sequential within tail, unrequested).
        let tail_start = self.total_pieces.saturating_sub(self.config.tail_window);
        for p in tail_start..self.total_pieces {
            if !self.completed[p] && self.in_flight[p].is_empty() && self.peers[peer_pos].has(p) {
                self.in_flight[p].push(peer_id);
                return Some(PieceAssignment {
                    piece: p,
                    priority: PiecePriority::MoovTail,
                });
            }
        }

        // 3. Rarest-first for all other unrequested pieces.
        let mut best_rarest: Option<(usize, u32)> = None;
        for p in 0..self.total_pieces {
            if !self.completed[p] && self.in_flight[p].is_empty() && self.peers[peer_pos].has(p) {
                let avail = self.availability[p];
                let better = match best_rarest {
                    None => true,
                    Some((best_p, best_avail)) => avail < best_avail || (avail == best_avail && p < best_p),
                };
                if better {
                    best_rarest = Some((p, avail));
                }
            }
        }
        if let Some((p, _)) = best_rarest {
            self.in_flight[p].push(peer_id);
            return Some(PieceAssignment {
                piece: p,
                priority: PiecePriority::RarestFirst,
            });
        }

        // 4. Endgame duplicate-request mode.
        if self.in_endgame() {
            let mut best_dup: Option<(usize, u8, usize)> = None;
            for p in 0..self.total_pieces {
                if self.completed[p]
                    || !self.peers[peer_pos].has(p)
                    || self.in_flight[p].contains(&peer_id)
                {
                    continue;
                }
                let tier: u8 = if p >= self.playhead && p < head_end {
                    0
                } else if p >= tail_start {
                    1
                } else {
                    2
                };
                let dup_count = self.in_flight[p].len();
                let better = match best_dup {
                    None => true,
                    Some((best_p, best_tier, best_dups)) => {
                        (dup_count, tier, p) < (best_dups, best_tier, best_p)
                    }
                };
                if better {
                    best_dup = Some((p, tier, dup_count));
                }
            }
            if let Some((p, _, _)) = best_dup {
                self.in_flight[p].push(peer_id);
                return Some(PieceAssignment {
                    piece: p,
                    priority: PiecePriority::EndgameDuplicate,
                });
            }
        }

        None
    }

    /// Marks `piece` as completed (verified hash) upon arrival from `from_peer`.
    ///
    /// Returns `CancelRequest` entries for every *other* peer that had an in-flight
    /// request for `piece` (cancel-on-arrive).
    pub fn mark_piece_complete(&mut self, piece: usize, from_peer: u32) -> Vec<CancelRequest> {
        if piece >= self.total_pieces {
            return Vec::new();
        }
        if !self.completed[piece] {
            self.completed[piece] = true;
            self.completed_count += 1;
        }
        let mut cancels = Vec::new();
        for other in self.in_flight[piece].drain(..) {
            if other != from_peer {
                cancels.push(CancelRequest {
                    peer_id: other,
                    piece,
                });
            }
        }
        cancels
    }

    /// Returns the list of peers currently holding an in-flight request for `piece`.
    pub fn in_flight_peers(&self, piece: usize) -> &[u32] {
        self.in_flight
            .get(piece)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }
}

/// Configuration for [`TitForTatScheduler`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitForTatConfig {
    pub regular_unchoke_slots: usize,
    pub rechoke_interval_ms: u64,
    pub optimistic_interval_ms: u64,
    pub snub_timeout_ms: u64,
    /// EWMA alpha in permille (`1..=1000`). Higher values react faster to recent samples.
    pub ewma_alpha_permille: u64,
}

impl Default for TitForTatConfig {
    fn default() -> Self {
        Self {
            regular_unchoke_slots: DEFAULT_REGULAR_UNCHOKE_SLOTS,
            rechoke_interval_ms: DEFAULT_RECHOKE_INTERVAL_MS,
            optimistic_interval_ms: DEFAULT_OPTIMISTIC_INTERVAL_MS,
            snub_timeout_ms: DEFAULT_SNUB_TIMEOUT_MS,
            ewma_alpha_permille: DEFAULT_EWMA_ALPHA_PERMILLE,
        }
    }
}

/// Per-peer transfer and choke state tracked by [`TitForTatScheduler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerTransferState {
    pub peer_id: u32,
    pub interested_in_us: bool,
    pub am_interested: bool,
    pub choked_by_us: bool,
    pub choking_us: bool,
    pub snubbed: bool,
    pub dl_rate_bps: u64,
    pub ul_rate_bps: u64,
    pub last_download_ms: u64,
    pub last_upload_ms: u64,
}

/// Output of a tit-for-tat rechoke round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RechokeDecision {
    pub unchoke: Vec<u32>,
    pub choke: Vec<u32>,
    pub optimistic_peer: Option<u32>,
}

/// Tit-for-tat peer unchoke / optimistic-unchoke scheduler with EWMA rate tracking and snub detection.
pub struct TitForTatScheduler {
    config: TitForTatConfig,
    is_seeding: bool,
    peers: Vec<PeerTransferState>,
    last_rechoke_ms: Option<u64>,
    last_optimistic_ms: Option<u64>,
    optimistic_peer: Option<u32>,
    optimistic_cursor: usize,
}

impl TitForTatScheduler {
    /// Creates a new tit-for-tat scheduler.
    pub fn new(config: TitForTatConfig) -> Self {
        Self {
            config,
            is_seeding: false,
            peers: Vec::new(),
            last_rechoke_ms: None,
            last_optimistic_ms: None,
            optimistic_peer: None,
            optimistic_cursor: 0,
        }
    }

    /// Switches between leeching mode (rank by download rate) and seeding mode (rank by upload rate).
    pub fn set_seeding(&mut self, seeding: bool) {
        self.is_seeding = seeding;
    }

    /// Adds a newly connected peer (starts choked by us and choking us).
    pub fn add_peer(&mut self, peer_id: u32, now_ms: u64) {
        if self.peers.iter().any(|p| p.peer_id == peer_id) {
            return;
        }
        self.peers.push(PeerTransferState {
            peer_id,
            interested_in_us: false,
            am_interested: false,
            choked_by_us: true,
            choking_us: true,
            snubbed: false,
            dl_rate_bps: 0,
            ul_rate_bps: 0,
            last_download_ms: now_ms,
            last_upload_ms: now_ms,
        });
    }

    /// Removes a disconnected peer.
    pub fn remove_peer(&mut self, peer_id: u32) {
        self.peers.retain(|p| p.peer_id != peer_id);
        if self.optimistic_peer == Some(peer_id) {
            self.optimistic_peer = None;
        }
    }

    /// Updates a peer's interest and choke flags.
    pub fn set_peer_flags(
        &mut self,
        peer_id: u32,
        interested_in_us: bool,
        am_interested: bool,
        choking_us: bool,
    ) {
        if let Some(p) = self.peers.iter_mut().find(|p| p.peer_id == peer_id) {
            p.interested_in_us = interested_in_us;
            p.am_interested = am_interested;
            p.choking_us = choking_us;
        }
    }

    /// Records a measured download rate sample (`sample_bps`) for `peer_id` using EWMA.
    ///
    /// A positive sample clears any snub flag and refreshes `last_download_ms`.
    pub fn record_download_sample(&mut self, peer_id: u32, sample_bps: u64, now_ms: u64) {
        let alpha = self.config.ewma_alpha_permille.clamp(1, 1000);
        if let Some(p) = self.peers.iter_mut().find(|p| p.peer_id == peer_id) {
            p.dl_rate_bps = ewma_u64(p.dl_rate_bps, sample_bps, alpha);
            if sample_bps > 0 {
                p.last_download_ms = now_ms;
                p.snubbed = false;
            }
        }
    }

    /// Records a measured upload rate sample (`sample_bps`) for `peer_id` using EWMA.
    pub fn record_upload_sample(&mut self, peer_id: u32, sample_bps: u64, now_ms: u64) {
        let alpha = self.config.ewma_alpha_permille.clamp(1, 1000);
        if let Some(p) = self.peers.iter_mut().find(|p| p.peer_id == peer_id) {
            p.ul_rate_bps = ewma_u64(p.ul_rate_bps, sample_bps, alpha);
            if sample_bps > 0 {
                p.last_upload_ms = now_ms;
            }
        }
    }

    /// Returns a snapshot of a peer's transfer state.
    pub fn peer_state(&self, peer_id: u32) -> Option<&PeerTransferState> {
        self.peers.iter().find(|p| p.peer_id == peer_id)
    }

    /// Evaluates snub status for all peers at `now_ms`.
    ///
    /// A peer is marked snubbed if we are interested in it, it is not choking us, and it has
    /// sent no data for at least `snub_timeout_ms`. Returns the list of currently snubbed peer IDs.
    pub fn detect_snubs(&mut self, now_ms: u64) -> Vec<u32> {
        let mut snubbed_ids = Vec::new();
        for p in &mut self.peers {
            if p.am_interested
                && !p.choking_us
                && now_ms.saturating_sub(p.last_download_ms) >= self.config.snub_timeout_ms
            {
                p.snubbed = true;
            }
            if p.snubbed {
                snubbed_ids.push(p.peer_id);
            }
        }
        snubbed_ids.sort_unstable();
        snubbed_ids
    }

    /// Runs a rechoke evaluation if `rechoke_interval_ms` has elapsed (or on the first call).
    ///
    /// Rotates the optimistic unchoke slot every `optimistic_interval_ms` (or if the current
    /// optimistic peer left / became uninterested / got promoted to a regular slot).
    pub fn tick_rechoke(&mut self, now_ms: u64) -> Option<RechokeDecision> {
        if let Some(last) = self.last_rechoke_ms {
            if now_ms.saturating_sub(last) < self.config.rechoke_interval_ms {
                return None;
            }
        }
        self.last_rechoke_ms = Some(now_ms);
        self.detect_snubs(now_ms);

        // 1. Collect eligible interested peers for regular unchoke slots.
        let mut candidates: Vec<(u32, u64, u64)> = self
            .peers
            .iter()
            .filter(|p| p.interested_in_us && (self.is_seeding || !p.snubbed))
            .map(|p| {
                let primary = if self.is_seeding {
                    p.ul_rate_bps
                } else {
                    p.dl_rate_bps
                };
                let secondary = if self.is_seeding {
                    p.dl_rate_bps
                } else {
                    p.ul_rate_bps
                };
                (p.peer_id, primary, secondary)
            })
            .collect();

        // Sort descending by primary rate, then secondary rate, then ascending by peer_id.
        candidates.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });

        let mut target_unchoked: Vec<u32> = candidates
            .iter()
            .take(self.config.regular_unchoke_slots)
            .map(|c| c.0)
            .collect();

        // 2. Optimistic unchoke slot rotation.
        let opt_due = match self.last_optimistic_ms {
            None => true,
            Some(last_opt) => now_ms.saturating_sub(last_opt) >= self.config.optimistic_interval_ms,
        };
        let current_opt_valid = self.optimistic_peer.map_or(false, |opt_id| {
            !target_unchoked.contains(&opt_id)
                && self
                    .peers
                    .iter()
                    .any(|p| p.peer_id == opt_id && p.interested_in_us)
        });

        if opt_due || !current_opt_valid {
            let mut opt_pool: Vec<u32> = self
                .peers
                .iter()
                .filter(|p| p.interested_in_us && !target_unchoked.contains(&p.peer_id))
                .map(|p| p.peer_id)
                .collect();
            opt_pool.sort_unstable();

            if opt_pool.is_empty() {
                self.optimistic_peer = None;
            } else {
                let idx = self.optimistic_cursor % opt_pool.len();
                let chosen = opt_pool[idx];
                self.optimistic_cursor = self.optimistic_cursor.wrapping_add(1);
                self.optimistic_peer = Some(chosen);
                self.last_optimistic_ms = Some(now_ms);
            }
        }

        if let Some(opt_id) = self.optimistic_peer {
            if !target_unchoked.contains(&opt_id) {
                target_unchoked.push(opt_id);
            }
        }

        // 3. Diff against current choke state.
        let mut unchoke = Vec::new();
        let mut choke = Vec::new();
        for p in &mut self.peers {
            let should_unchoke = target_unchoked.contains(&p.peer_id);
            if should_unchoke && p.choked_by_us {
                p.choked_by_us = false;
                unchoke.push(p.peer_id);
            } else if !should_unchoke && !p.choked_by_us {
                p.choked_by_us = true;
                choke.push(p.peer_id);
            }
        }
        unchoke.sort_unstable();
        choke.sort_unstable();

        Some(RechokeDecision {
            unchoke,
            choke,
            optimistic_peer: self.optimistic_peer,
        })
    }
}

/// Pure integer EWMA: `round((alpha * sample + (1000 - alpha) * prev) / 1000)`.
/// When `prev == 0`, initializes directly to `sample` so cold-start peers don't ramp slowly.
#[inline]
pub fn ewma_u64(prev: u64, sample: u64, alpha_permille: u64) -> u64 {
    if prev == 0 {
        return sample;
    }
    let a = alpha_permille.clamp(1, 1000) as u128;
    let num = a * (sample as u128) + (1000 - a) * (prev as u128) + 500;
    (num / 1000) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_head_then_moov_tail_then_rarest_first() {
        let cfg = PieceSchedulerConfig {
            head_window: 3,
            tail_window: 2,
            endgame_threshold: 2,
        };
        let mut sched = SwarmPieceScheduler::new(10, cfg);
        // Peer 1 has everything (seeder).
        sched.set_peer_seeder(1);
        // Peer 2 has pieces 0..=9 except piece 5 (making piece 5 the rarest non-window piece).
        sched.set_peer_pieces(2, &[0, 1, 2, 3, 4, 6, 7, 8, 9]);
        // Peer 3 has pieces 0..=9 except pieces 4 and 5 (availability: piece 5 = 1, piece 4 = 2, others = 3).
        sched.set_peer_pieces(3, &[0, 1, 2, 3, 6, 7, 8, 9]);

        // First 3 assignments must be playhead window [0, 1, 2] sequentially.
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 0,
                priority: PiecePriority::PlayheadWindow
            })
        );
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 1,
                priority: PiecePriority::PlayheadWindow
            })
        );
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 2,
                priority: PiecePriority::PlayheadWindow
            })
        );

        // Next 2 assignments must be moov-atom tail pieces [8, 9].
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 8,
                priority: PiecePriority::MoovTail
            })
        );
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 9,
                priority: PiecePriority::MoovTail
            })
        );

        // Next must be rarest-first: piece 5 (avail 1), then piece 4 (avail 2), then piece 3 (avail 3, lowest idx).
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 5,
                priority: PiecePriority::RarestFirst
            })
        );
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 4,
                priority: PiecePriority::RarestFirst
            })
        );
        assert_eq!(
            sched.next_piece_for_peer(1),
            Some(PieceAssignment {
                piece: 3,
                priority: PiecePriority::RarestFirst
            })
        );
    }

    #[test]
    fn seek_reprioritizes_new_playhead_window() {
        let cfg = PieceSchedulerConfig {
            head_window: 2,
            tail_window: 1,
            endgame_threshold: 1,
        };
        let mut sched = SwarmPieceScheduler::new(12, cfg);
        sched.set_peer_seeder(10);

        // User seeks to piece 6.
        sched.set_playhead(6);
        assert_eq!(
            sched.next_piece_for_peer(10),
            Some(PieceAssignment {
                piece: 6,
                priority: PiecePriority::PlayheadWindow
            })
        );
        assert_eq!(
            sched.next_piece_for_peer(10),
            Some(PieceAssignment {
                piece: 7,
                priority: PiecePriority::PlayheadWindow
            })
        );
        assert_eq!(
            sched.next_piece_for_peer(10),
            Some(PieceAssignment {
                piece: 11,
                priority: PiecePriority::MoovTail
            })
        );

        // Complete 6 and 7 -> contiguous buffer from playhead is 2.
        sched.mark_piece_complete(6, 10);
        sched.mark_piece_complete(7, 10);
        assert_eq!(sched.contiguous_buffer_from_playhead(), 2);
    }

    #[test]
    fn endgame_duplicate_requests_and_cancel_on_arrive() {
        let cfg = PieceSchedulerConfig {
            head_window: 2,
            tail_window: 1,
            endgame_threshold: 2,
        };
        let mut sched = SwarmPieceScheduler::new(4, cfg);
        sched.set_peer_seeder(1);
        sched.set_peer_seeder(2);
        sched.set_peer_seeder(3);

        // Complete pieces 0 and 1 -> 2 remaining (<= endgame_threshold).
        sched.mark_piece_complete(0, 1);
        sched.mark_piece_complete(1, 1);
        assert!(sched.in_endgame());

        // Peer 1 takes piece 3 (moov tail) and piece 2 (rarest/remaining).
        let a1 = sched.next_piece_for_peer(1).unwrap();
        let a2 = sched.next_piece_for_peer(1).unwrap();
        assert_eq!(a1.piece, 3);
        assert_eq!(a2.piece, 2);

        // Peer 2 and Peer 3 get EndgameDuplicate requests for the in-flight pieces.
        let dup2 = sched.next_piece_for_peer(2).unwrap();
        assert_eq!(dup2.priority, PiecePriority::EndgameDuplicate);
        assert_eq!(dup2.piece, 3); // tail tier beats non-tail

        let dup3 = sched.next_piece_for_peer(3).unwrap();
        assert_eq!(dup3.priority, PiecePriority::EndgameDuplicate);
        assert_eq!(dup3.piece, 2); // fewest duplicates (1 vs 2)

        // Peer 2 delivers piece 3 first -> must emit cancel for Peer 1 (and not Peer 2).
        let cancels = sched.mark_piece_complete(3, 2);
        assert_eq!(
            cancels,
            alloc::vec![CancelRequest {
                peer_id: 1,
                piece: 3
            }]
        );
        assert!(sched.in_flight_peers(3).is_empty());
    }

    #[test]
    fn tit_for_tat_unchoke_ewma_snub_and_optimistic_rotation() {
        let cfg = TitForTatConfig {
            regular_unchoke_slots: 2,
            rechoke_interval_ms: 10_000,
            optimistic_interval_ms: 30_000,
            snub_timeout_ms: 20_000,
            ewma_alpha_permille: 500,
        };
        let mut tft = TitForTatScheduler::new(cfg);

        for id in 1..=5 {
            tft.add_peer(id, 0);
            tft.set_peer_flags(id, true, true, false);
        }

        // Record EWMA download rates at t=1000.
        tft.record_download_sample(1, 100_000, 1_000);
        tft.record_download_sample(2, 500_000, 1_000);
        tft.record_download_sample(3, 300_000, 1_000);
        tft.record_download_sample(4, 50_000, 1_000);
        tft.record_download_sample(5, 10_000, 1_000);

        // EWMA check on peer 2: 500_000 -> sample 300_000 with alpha 0.5 => 400_000.
        tft.record_download_sample(2, 300_000, 2_000);
        assert_eq!(tft.peer_state(2).unwrap().dl_rate_bps, 400_000);

        // First rechoke at t=10_000: regular slots go to peers 2 (400k) and 3 (300k);
        // optimistic slot picks from remaining [1, 4, 5] -> peer 1.
        let d1 = tft.tick_rechoke(10_000).expect("initial rechoke");
        assert_eq!(d1.optimistic_peer, Some(1));
        assert_eq!(d1.unchoke, alloc::vec![1, 2, 3]);
        assert!(d1.choke.is_empty());

        // Calling before interval returns None.
        assert!(tft.tick_rechoke(15_000).is_none());

        // Peer 2 stops sending data -> snubbed at t=25_000 (last download was t=2_000, 23s >= 20s).
        // Refresh peers 3, 4, 5 so they are not snubbed.
        tft.record_download_sample(3, 300_000, 25_000);
        tft.record_download_sample(4, 200_000, 25_000);
        tft.record_download_sample(5, 10_000, 25_000);
        tft.record_download_sample(1, 100_000, 25_000);

        let d2 = tft.tick_rechoke(25_000).expect("second rechoke");
        assert!(tft.peer_state(2).unwrap().snubbed);
        // Peer 2 is snubbed so regular slots are now 3 (300k) and 4 (125k EWMA);
        // optimistic stays 1 (not yet 30s since t=10_000).
        assert_eq!(d2.unchoke, alloc::vec![4]);
        assert_eq!(d2.choke, alloc::vec![2]);

        // At t=40_000, optimistic slot rotates (30s elapsed since t=10_000).
        tft.record_download_sample(3, 300_000, 40_000);
        tft.record_download_sample(4, 200_000, 40_000);
        tft.record_download_sample(1, 100_000, 40_000);
        tft.record_download_sample(5, 10_000, 40_000);
        let d3 = tft.tick_rechoke(40_000).expect("optimistic rotation");
        assert_ne!(d3.optimistic_peer, Some(1));
    }

    #[test]
    fn peer_disconnect_updates_availability_and_cancels_inflight() {
        let mut sched = SwarmPieceScheduler::new(4, PieceSchedulerConfig::default());
        sched.set_peer_pieces(1, &[0, 1]);
        sched.set_peer_pieces(2, &[1, 2]);
        assert_eq!(sched.piece_availability(1), 2);

        let a = sched.next_piece_for_peer(1).unwrap();
        assert_eq!(a.piece, 0);
        assert_eq!(sched.in_flight_peers(0), &[1]);

        sched.remove_peer(1);
        assert_eq!(sched.piece_availability(0), 0);
        assert_eq!(sched.piece_availability(1), 1);
        assert!(sched.in_flight_peers(0).is_empty());
    }
}
