//! Scheduled block ticks and block events — the ordering contract.
//!
//! Two queues with genuinely different semantics, which is why they are separate
//! types rather than one generic queue:
//!
//! - **Scheduled ticks** ([`TickQueue`]) fire in a *later* phase-3 of a *future*
//!   tick, ordered by `(target_tick, priority, insertion)`.
//! - **Block events** ([`EventQueue`]) fire in phase 7 of the *current* tick, in
//!   insertion order, and may enqueue further events that run in the same phase.
//!
//! Conflating the two is the single easiest way to produce a simulation that
//! looks plausible and gets every piston door wrong.

use crate::pos::{Pos, PosBuildHasher};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Compact L1-resident spatial bitset of `Pos` using 8x8x8 subchunks (`[u64; 8]`
/// = 64 bytes = 1 cache line each) with a 256-slot direct-mapped packed-key cache.
/// Eliminates per-position hash-table churn and cross-chunk ping-pong in `TickQueue`.
#[derive(Debug, Clone)]
struct PendingPosSet {
    chunks: Vec<[u64; 8]>,
    chunk_map: HashMap<u64, u32, PosBuildHasher>,
    cache_keys: [u64; 256],
    cache_idx: [u32; 256],
    len: usize,
}

const EMPTY_CHUNK_KEY: u64 = u64::MAX;

impl Default for PendingPosSet {
    fn default() -> Self {
        Self {
            chunks: Vec::new(),
            chunk_map: HashMap::with_hasher(PosBuildHasher),
            cache_keys: [EMPTY_CHUNK_KEY; 256],
            cache_idx: [u32::MAX; 256],
            len: 0,
        }
    }
}

impl PendingPosSet {
    #[inline(always)]
    fn split(pos: Pos) -> (u64, usize, usize, usize) {
        let kx = (pos.x >> 3) as u32;
        let ky = (pos.y >> 3) as u32;
        let kz = (pos.z >> 3) as u32;
        // Pack 21-bit signed subchunk coords (covers +-8M blocks per axis) into
        // one u64; top bit is always 0 so EMPTY_CHUNK_KEY (u64::MAX) never collides.
        let key = (u64::from(kx & 0x1F_FFFF) << 42)
            | (u64::from(ky & 0x1F_FFFF) << 21)
            | u64::from(kz & 0x1F_FFFF);
        let slot = ((kx ^ ky.wrapping_mul(11) ^ kz.wrapping_mul(29)) & 255) as usize;
        let word = (pos.y & 7) as usize;
        let bit_idx = (((pos.z & 7) << 3) | (pos.x & 7)) as usize;
        (key, slot, word, bit_idx)
    }

    #[inline(always)]
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline(always)]
    fn len(&self) -> usize {
        self.len
    }

    /// Insert `pos` and return its packed direct bit-handle `(chunk_idx << 9) | (word << 6) | bit_idx`
    /// if newly inserted, or `None` if already present.
    #[inline]
    fn insert_handle(&mut self, pos: Pos) -> Option<u64> {
        let (key, cslot, word, bit_idx) = Self::split(pos);
        let bit = 1u64 << bit_idx;
        let idx = if self.cache_keys[cslot] == key {
            self.cache_idx[cslot] as usize
        } else {
            let idx = match self.chunk_map.get(&key) {
                Some(&i) => i,
                None => {
                    let i = self.chunks.len() as u32;
                    self.chunks.push([0u64; 8]);
                    self.chunk_map.insert(key, i);
                    i
                }
            };
            self.cache_keys[cslot] = key;
            self.cache_idx[cslot] = idx;
            idx as usize
        };
        let slot = &mut self.chunks[idx][word];
        if *slot & bit != 0 {
            return None;
        }
        *slot |= bit;
        self.len += 1;
        Some(((idx as u64) << 9) | ((word as u64) << 6) | (bit_idx as u64))
    }

    #[inline]
    fn remove_handles(&mut self, handles: &[u64]) {
        for &h in handles {
            let idx = (h >> 9) as usize;
            let word = ((h >> 6) & 7) as usize;
            let bit = 1u64 << (h & 63);
            let slot = &mut self.chunks[idx][word];
            if *slot & bit != 0 {
                *slot &= !bit;
                self.len -= 1;
            }
        }
    }

    #[inline]
    fn contains(&self, pos: Pos) -> bool {
        if self.len == 0 {
            return false;
        }
        let (key, cslot, word, bit_idx) = Self::split(pos);
        let bit = 1u64 << bit_idx;
        let idx = if self.cache_keys[cslot] == key {
            self.cache_idx[cslot] as usize
        } else if let Some(&i) = self.chunk_map.get(&key) {
            i as usize
        } else {
            return false;
        };
        self.chunks[idx][word] & bit != 0
    }

    #[inline]
    fn remove(&mut self, pos: Pos) -> bool {
        if self.len == 0 {
            return false;
        }
        let (key, cslot, word, bit_idx) = Self::split(pos);
        let bit = 1u64 << bit_idx;
        let idx = if self.cache_keys[cslot] == key {
            self.cache_idx[cslot] as usize
        } else if let Some(&i) = self.chunk_map.get(&key) {
            self.cache_keys[cslot] = key;
            self.cache_idx[cslot] = i;
            i as usize
        } else {
            return false;
        };
        let slot = &mut self.chunks[idx][word];
        if *slot & bit == 0 {
            return false;
        }
        *slot &= !bit;
        self.len -= 1;
        true
    }

    #[inline]
    fn clear(&mut self) {
        if self.len == 0 {
            return;
        }
        self.chunks.fill([0u64; 8]);
        self.len = 0;
        if self.chunks.len() > 256 {
            self.chunks.clear();
            self.chunk_map.clear();
            self.cache_keys = [EMPTY_CHUNK_KEY; 256];
            self.cache_idx = [u32::MAX; 256];
        }
    }
}

/// Ordering class for a scheduled tick.
///
/// Lower runs earlier. The values match the game's, including the negatives, so
/// that a trace carrying a raw priority is directly comparable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(i8)]
pub enum TickPriority {
    /// -3
    ExtremelyHigh = -3,
    /// -2
    VeryHigh = -2,
    /// -1
    High = -1,
    /// 0, the default.
    #[default]
    Normal = 0,
    /// 1
    Low = 1,
    /// 2
    VeryLow = 2,
    /// 3
    ExtremelyLow = 3,
}

/// A block tick scheduled to fire on a future tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledTick {
    /// Where it fires.
    pub pos: Pos,
    /// The tick number it fires on.
    pub target: u64,
    /// Ordering class within that tick.
    pub priority: TickPriority,
    /// Monotonic insertion counter, breaking ties within a `(target, priority)`.
    ///
    /// Without this, two ticks scheduled for the same moment at the same
    /// priority would run in whatever order the container produced, and the
    /// simulation would stop being reproducible.
    pub sequence: u64,
}

const RING_SLOTS: usize = 64;
const RING_MASK_BITS: u64 = (RING_SLOTS as u64) - 1;
const RUNNING_SET_THRESHOLD: usize = 8;

/// Scheduled block ticks, keyed by the tick they fire on.
///
/// Uses a 64-slot ring of reusable buckets (covering 99.9%+ of redstone delays
/// with O(1) zero-allocation push/drain) backed by a `BTreeMap` for long delays
/// or slot collisions, plus fast-hashed dedup/running membership sets.
pub struct TickQueue {
    ring: Box<[(u64, Vec<ScheduledTick>); RING_SLOTS]>,
    /// Direct `PendingPosSet` bit handles parallel to `ring[slot].1` so
    /// `drain_due_into` clears membership bits in O(1) without hash lookups.
    ring_handles: Box<[Vec<u64>; RING_SLOTS]>,
    ring_mask: u64,
    /// Bit `slot` is set when any entry in `ring[slot]` has `priority != Normal`
    /// (allowing `drain_due_into` to skip sorting uniform-priority single-slot drains).
    ring_needs_sort: u64,
    overflow: BTreeMap<u64, Vec<ScheduledTick>>,
    next_sequence: u64,
    /// Collected for this tick and not yet run — vanilla's `toRunThisTickSet`.
    running: Vec<Pos>,
    /// O(1) mirror of `running` when `running.len() > RUNNING_SET_THRESHOLD`.
    running_set: PendingPosSet,
    /// O(1) membership index mirroring all positions currently queued.
    pending_set: PendingPosSet,
}

impl Default for TickQueue {
    fn default() -> Self {
        Self {
            ring: Box::new(std::array::from_fn(|_| (0u64, Vec::new()))),
            ring_handles: Box::new(std::array::from_fn(|_| Vec::new())),
            ring_mask: 0,
            ring_needs_sort: 0,
            overflow: BTreeMap::new(),
            next_sequence: 0,
            running: Vec::new(),
            running_set: PendingPosSet::default(),
            pending_set: PendingPosSet::default(),
        }
    }
}

impl Clone for TickQueue {
    fn clone(&self) -> Self {
        let mut ring: Box<[(u64, Vec<ScheduledTick>); RING_SLOTS]> =
            Box::new(std::array::from_fn(|_| (0u64, Vec::new())));
        let mut ring_handles: Box<[Vec<u64>; RING_SLOTS]> =
            Box::new(std::array::from_fn(|_| Vec::new()));
        let mut mask = self.ring_mask;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            ring[i] = self.ring[i].clone();
            ring_handles[i] = self.ring_handles[i].clone();
        }
        Self {
            ring,
            ring_handles,
            ring_mask: self.ring_mask,
            ring_needs_sort: self.ring_needs_sort,
            overflow: self.overflow.clone(),
            next_sequence: self.next_sequence,
            running: self.running.clone(),
            running_set: self.running_set.clone(),
            pending_set: self.pending_set.clone(),
        }
    }
}

impl TickQueue {
    fn canonical_buckets(&self) -> BTreeMap<u64, Vec<ScheduledTick>> {
        let mut map = self.overflow.clone();
        let mut mask = self.ring_mask;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let (t, ref list) = self.ring[i];
            if !list.is_empty() {
                map.entry(t).or_default().extend_from_slice(list);
            }
        }
        map
    }
}

impl std::fmt::Debug for TickQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TickQueue")
            .field("buckets", &self.canonical_buckets())
            .field("next_sequence", &self.next_sequence)
            .field("running", &self.running)
            .finish()
    }
}

impl PartialEq for TickQueue {
    fn eq(&self, other: &Self) -> bool {
        if self.next_sequence != other.next_sequence
            || self.pending_set.len() != other.pending_set.len()
            || self.running != other.running
            || self.running_set.len() != other.running_set.len()
        {
            return false;
        }
        if self.pending_set.is_empty() {
            return true;
        }
        if self.ring_mask == other.ring_mask && self.overflow.is_empty() && other.overflow.is_empty()
        {
            let mut mask = self.ring_mask;
            while mask != 0 {
                let i = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                if self.ring[i] != other.ring[i] {
                    return false;
                }
            }
            return true;
        }
        self.canonical_buckets() == other.canonical_buckets()
    }
}

impl Eq for TickQueue {}

impl TickQueue {
    pub(crate) fn sequence(&self) -> u64 {
        self.next_sequence
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn set_sequence(&mut self, seq: u64) {
        if seq > self.next_sequence {
            self.next_sequence = seq;
        }
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn is_running_empty(&self) -> bool {
        self.running.is_empty() && self.running_set.is_empty()
    }

    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn snapshot_relative(
        &self,
        base_tick: u64,
        base_seq: u64,
    ) -> Vec<(Pos, i64, TickPriority, i64)> {
        if self.pending_set.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(Pos, i64, TickPriority, i64)> = self
            .canonical_buckets()
            .into_values()
            .flatten()
            .map(|e| {
                (
                    e.pos,
                    (e.target as i128 - base_tick as i128) as i64,
                    e.priority,
                    (e.sequence as i128 - base_seq as i128) as i64,
                )
            })
            .collect();
        // Preserve exact insertion (`sequence`) order within each tick bucket
        // so `ring[slot].1` matches `TickQueue::eq` byte-for-byte.
        out.sort_unstable_by_key(|&(_, dt, _, ds)| (dt, ds));
        out
    }

    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn install_relative(
        &mut self,
        rel: &[(Pos, i64, TickPriority, i64)],
        base_tick: u64,
        base_seq: u64,
    ) -> Option<()> {
        if rel.is_empty() {
            if !self.pending_set.is_empty() || !self.running.is_empty() || !self.running_set.is_empty() {
                self.clear_pending();
            }
            self.next_sequence = base_seq;
            return Some(());
        }
        self.clear_pending();
        self.next_sequence = base_seq;
        for &(pos, dt, priority, ds) in rel {
            let target = u64::try_from(base_tick as i128 + dt as i128).ok()?;
            let sequence = u64::try_from(base_seq as i128 + ds as i128).ok()?;
            let Some(handle) = self.pending_set.insert_handle(pos) else {
                continue;
            };
            let entry = ScheduledTick {
                pos,
                target,
                priority,
                sequence,
            };
            let slot = (target & RING_MASK_BITS) as usize;
            let bit = 1u64 << slot;
            if self.ring_mask & bit == 0 {
                self.ring[slot].0 = target;
                self.ring[slot].1.push(entry);
                self.ring_handles[slot].clear();
                self.ring_handles[slot].push(handle);
                self.ring_mask |= bit;
                if priority != TickPriority::Normal {
                    self.ring_needs_sort |= bit;
                }
            } else if self.ring[slot].0 == target {
                if self.ring_handles[slot].len() == self.ring[slot].1.len() {
                    self.ring_handles[slot].push(handle);
                }
                self.ring[slot].1.push(entry);
                if priority != TickPriority::Normal {
                    self.ring_needs_sort |= bit;
                }
            } else {
                self.overflow.entry(target).or_default().push(entry);
            }
        }
        Some(())
    }

    #[cfg(feature = "live-wire-plans")]
    #[allow(dead_code)]
    pub(crate) fn matches_offset(&self, now: &Self, time: u64, sequence: u64) -> bool {
        if self.pending_set.len() != now.pending_set.len()
            || self.running != now.running
            || self.running_set.len() != now.running_set.len()
        {
            return false;
        }
        if self.pending_set.is_empty() {
            return true;
        }
        let a_map = self.canonical_buckets();
        let b_map = now.canonical_buckets();
        a_map.len() == b_map.len()
            && a_map.iter().zip(&b_map).all(|((a, xs), (b, ys))| {
                a.checked_add(time) == Some(*b)
                    && xs.len() == ys.len()
                    && xs.iter().zip(ys).all(|(x, y)| {
                        x.sequence.checked_add(sequence) == Some(y.sequence)
                            && x.pos == y.pos
                            && x.priority == y.priority
                    })
            })
    }

    /// Translate a private copy of a schedule. Order and pending membership
    /// stay unchanged. On overflow the caller discards the copy.
    #[cfg(feature = "live-wire-plans")]
    #[allow(dead_code)]
    pub(crate) fn translate(&mut self, time: u64, sequence: u64) -> Option<()> {
        self.next_sequence = self.next_sequence.checked_add(sequence)?;
        if self.pending_set.is_empty() {
            return Some(());
        }
        let old = self.canonical_buckets();
        let mut mask = self.ring_mask;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            self.ring[i].1.clear();
            self.ring_handles[i].clear();
        }
        self.ring_mask = 0;
        self.ring_needs_sort = 0;
        self.overflow.clear();
        for (tick, mut bucket) in old {
            let target = tick.checked_add(time)?;
            let mut non_normal = false;
            for event in &mut bucket {
                event.target = target;
                event.sequence = event.sequence.checked_add(sequence)?;
                if event.priority != TickPriority::Normal {
                    non_normal = true;
                }
            }
            let slot = (target & RING_MASK_BITS) as usize;
            if self.ring[slot].1.is_empty() {
                self.ring[slot] = (target, bucket);
                self.ring_mask |= 1u64 << slot;
                if non_normal {
                    self.ring_needs_sort |= 1u64 << slot;
                }
            } else {
                self.overflow.insert(target, bucket);
            }
        }
        Some(())
    }

    /// An empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Schedule a tick at `pos` to fire `delay` ticks after `now`.
    #[inline]
    pub fn schedule(&mut self, pos: Pos, now: u64, delay: u64, priority: TickPriority) {
        let Some(handle) = self.pending_set.insert_handle(pos) else {
            return;
        };
        let target = now.saturating_add(delay);
        let entry = ScheduledTick {
            pos,
            target,
            priority,
            sequence: self.next_sequence,
        };
        self.next_sequence += 1;
        let slot = (target & RING_MASK_BITS) as usize;
        let bit = 1u64 << slot;
        if self.ring_mask & bit == 0 {
            self.ring[slot].0 = target;
            self.ring[slot].1.push(entry);
            self.ring_handles[slot].clear();
            self.ring_handles[slot].push(handle);
            self.ring_mask |= bit;
            if priority != TickPriority::Normal {
                self.ring_needs_sort |= bit;
            }
        } else if self.ring[slot].0 == target {
            if self.ring_handles[slot].len() == self.ring[slot].1.len() {
                self.ring_handles[slot].push(handle);
            }
            self.ring[slot].1.push(entry);
            if priority != TickPriority::Normal {
                self.ring_needs_sort |= bit;
            }
        } else {
            self.overflow.entry(target).or_default().push(entry);
        }
    }

    /// Number what is queued next from `sequence`, which may lie behind what is
    /// queued already. Returns where the count stood.
    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn number_from(&mut self, sequence: u64) -> u64 {
        std::mem::replace(&mut self.next_sequence, sequence)
    }

    /// Go back to the count [`number_from`](Self::number_from) left.
    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn number_on(&mut self, sequence: u64) {
        self.next_sequence = self.next_sequence.max(sequence);
        self.ring_needs_sort = self.ring_mask;
    }

    /// Take in a tick that was queued elsewhere, keeping its place in line.
    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn adopt(&mut self, entry: ScheduledTick) {
        let next = self.next_sequence;
        self.next_sequence = entry.sequence;
        self.schedule(entry.pos, entry.target, 0, entry.priority);
        self.next_sequence = next.max(self.next_sequence);
        // It may be older than what is there, which a list in order never is.
        self.ring_needs_sort |= 1u64 << (entry.target & RING_MASK_BITS);
    }

    /// Whether `pos` holds an uncollected tick — `LevelChunkTicks`' own
    /// deduplication, which [`Self::schedule`] applies for the caller.
    #[inline]
    pub fn is_pending(&self, pos: Pos) -> bool {
        self.pending_set.contains(pos)
    }

    /// Whether `pos` is already queued in `pending_set` or currently collected
    /// to run this tick.
    #[inline]
    pub fn is_pending_or_running(&self, pos: Pos) -> bool {
        self.is_pending(pos) || self.will_tick_this_tick(pos)
    }

    /// `LevelTicks.willTickThisTick`: collected for this tick and not yet run.
    #[inline]
    pub fn will_tick_this_tick(&self, pos: Pos) -> bool {
        if !self.running_set.is_empty() {
            self.running_set.contains(pos)
        } else {
            !self.running.is_empty() && self.running.contains(&pos)
        }
    }

    /// Take everything due, keeping it visible to
    /// [`Self::will_tick_this_tick`] until its turn comes.
    pub fn collect_due(&mut self, tick: u64) -> Vec<ScheduledTick> {
        let mut due = Vec::new();
        self.collect_due_into(tick, &mut due);
        due
    }

    /// Reuse caller buffer to drain and register ticks due on or before `tick`.
    pub(crate) fn collect_due_into(&mut self, tick: u64, out: &mut Vec<ScheduledTick>) {
        out.clear();
        self.drain_due_into(tick, out);
        self.running.clear();
        self.running_set.clear();
        if !out.is_empty() {
            if out.len() > RUNNING_SET_THRESHOLD {
                for entry in out.iter() {
                    let _ = self.running_set.insert_handle(entry.pos);
                }
            } else {
                self.running.extend(out.iter().map(|entry| entry.pos));
            }
        }
    }

    /// One collected tick is about to run, so it stops counting as pending.
    ///
    /// `LevelTicks.runCollectedTicks` drops a tick from `toRunThisTickSet`
    /// *before* running it. A component whose own tick changes its inputs can
    /// therefore queue itself again, which is what keeps a comparator
    /// subtracting its own output going.
    #[inline]
    pub fn starting(&mut self, pos: Pos) {
        if !self.running_set.is_empty() {
            self.running_set.remove(pos);
        } else if let Some(index) = self.running.iter().position(|entry| *entry == pos) {
            self.running.swap_remove(index);
        }
    }

    /// Remove and return everything due on or before `tick`, in firing order.
    pub fn drain_due(&mut self, tick: u64) -> Vec<ScheduledTick> {
        let mut out = Vec::new();
        self.drain_due_into(tick, &mut out);
        out
    }

    pub(crate) fn drain_due_into(&mut self, tick: u64, out: &mut Vec<ScheduledTick>) {
        if self.pending_set.is_empty() {
            return;
        }
        // Fast path: check active ring bits and skip sorting whenever a single
        // uniform-priority ring slot drains (100% of fluid ticks & most block ticks).
        let mut mask = self.ring_mask;
        let mut buckets_drained = 0u32;
        let mut needs_sort = false;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            let bit = 1u64 << slot;
            mask &= mask - 1;
            if self.ring[slot].0 <= tick {
                self.ring_mask &= !bit;
                if self.ring_needs_sort & bit != 0 {
                    needs_sort = true;
                    self.ring_needs_sort &= !bit;
                }
                buckets_drained += 1;
                let list = &mut self.ring[slot].1;
                let handles = &mut self.ring_handles[slot];
                if self.ring_mask != 0 || !self.overflow.is_empty() {
                    if handles.len() == list.len() {
                        self.pending_set.remove_handles(handles);
                    } else {
                        for entry in list.iter() {
                            self.pending_set.remove(entry.pos);
                        }
                    }
                }
                handles.clear();
                if out.is_empty() {
                    std::mem::swap(out, list);
                } else {
                    out.append(list);
                }
            }
        }
        while self
            .overflow
            .first_key_value()
            .is_some_and(|(&key, _)| key <= tick)
        {
            if let Some((_, mut entries)) = self.overflow.pop_first() {
                buckets_drained += 1;
                needs_sort = true;
                if self.ring_mask != 0 || !self.overflow.is_empty() {
                    for entry in &entries {
                        self.pending_set.remove(entry.pos);
                    }
                }
                out.append(&mut entries);
            }
        }
        if self.ring_mask == 0 && self.overflow.is_empty() {
            self.pending_set.clear();
        }
        if out.len() > 1 && (buckets_drained > 1 || needs_sort) {
            out.sort_unstable_by_key(|entry| (entry.target, entry.priority, entry.sequence));
        }
    }

    /// Whether anything is scheduled.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pending_set.is_empty()
    }

    /// Whether at least one pending tick is due on or before `tick`.
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn has_due(&self, tick: u64) -> bool {
        if self.pending_set.is_empty() {
            return false;
        }
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if self.ring[slot].0 <= tick {
                return true;
            }
        }
        self.overflow
            .first_key_value()
            .is_some_and(|(&k, _)| k <= tick)
    }

    /// Remove and return all pending ticks matching `pred`, preserving order.
    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn extract_matching(
        &mut self,
        pred: impl FnMut(Pos) -> bool,
    ) -> Vec<ScheduledTick> {
        self.extract_matching_since(0, pred)
    }

    /// [`extract_matching`](Self::extract_matching), leaving alone everything
    /// queued before [`sequence`](Self::sequence) reached `since`.
    pub(crate) fn extract_matching_since(
        &mut self,
        since: u64,
        mut pred: impl FnMut(Pos) -> bool,
    ) -> Vec<ScheduledTick> {
        let mut hit = |e: &ScheduledTick| e.sequence >= since && pred(e.pos);
        let mut extracted = Vec::new();
        if self.pending_set.is_empty() {
            return extracted;
        }
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let list = &mut self.ring[slot].1;
            let handles = &mut self.ring_handles[slot];
            let has_handles = handles.len() == list.len();
            let mut kept = 0;
            for i in 0..list.len() {
                let entry = list[i];
                if hit(&entry) {
                    self.pending_set.remove(entry.pos);
                    extracted.push(entry);
                    continue;
                }
                if kept != i {
                    list[kept] = entry;
                    if has_handles {
                        handles[kept] = handles[i];
                    }
                }
                kept += 1;
            }
            list.truncate(kept);
            if has_handles {
                handles.truncate(kept);
            }
            if list.is_empty() {
                handles.clear();
                self.ring_mask &= !(1u64 << slot);
            }
        }
        if !self.overflow.is_empty() {
            let pending_set = &mut self.pending_set;
            self.overflow.retain(|_, list| {
                list.retain(|entry| {
                    let hit = hit(entry);
                    if hit {
                        pending_set.remove(entry.pos);
                        extracted.push(*entry);
                    }
                    !hit
                });
                !list.is_empty()
            });
        }
        if extracted.len() > 1 {
            extracted.sort_unstable_by_key(|e| (e.target, e.priority, e.sequence));
        }
        extracted
    }

    /// Total scheduled entries.
    #[inline]
    pub fn len(&self) -> usize {
        self.pending_set.len()
    }

    /// Every pending tick as `(tick it fires on, position)`, ascending.
    pub fn pending(&self) -> Vec<(u64, Pos)> {
        self.canonical_buckets()
            .iter()
            .flat_map(|(at, list)| list.iter().map(move |t| (*at, t.pos)))
            .collect()
    }

    /// Snapshot all currently queued ticks preserving target, priority, and sequence.
    #[cfg(feature = "live-wire-plans")]
    pub(crate) fn snapshot_scheduled(&self) -> Vec<ScheduledTick> {
        let mut out: Vec<ScheduledTick> = self
            .canonical_buckets()
            .into_values()
            .flatten()
            .collect();
        out.sort_unstable_by_key(|e| (e.target, e.priority, e.sequence));
        out
    }

    /// Clear all pending ticks (used after transferring ownership to `CompiledTickEngine`).
    #[cfg(feature = "live-wire-plans")]
    #[allow(dead_code)]
    pub(crate) fn clear_pending(&mut self) {
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            self.ring[slot].1.clear();
            self.ring_handles[slot].clear();
        }
        self.ring_mask = 0;
        self.ring_needs_sort = 0;
        self.overflow.clear();
        self.pending_set.clear();
        self.running.clear();
        self.running_set.clear();
    }

    /// The earliest tick anything is scheduled for.
    pub fn next_due(&self) -> Option<u64> {
        if self.pending_set.is_empty() {
            return None;
        }
        let mut best: Option<u64> = self.overflow.first_key_value().map(|(&k, _)| k);
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let t = self.ring[slot].0;
            best = Some(best.map_or(t, |b| b.min(t)));
        }
        best
    }
}

/// A block event — the mechanism pistons move by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockEvent {
    /// Where it fires.
    pub pos: Pos,
    /// Event type, block-defined (for a piston: extend or retract).
    pub id: u8,
    /// Event parameter, block-defined (for a piston: the facing).
    pub param: u8,
    /// A state of the block this was queued for.
    ///
    /// `doBlockEvent` refuses the event when the position no longer holds
    /// that **block** — properties may change freely. Part of the identity for
    /// the queue's set semantics, exactly as `BlockEventData`'s record
    /// equality includes it.
    pub block: crate::state::StateId,
}

const EVENT_SET_SPILL: usize = 16;

/// Block events for the current tick, in insertion order.
///
/// Drained during [`Phase::BlockEvents`]. A handler may push further events,
/// which run in the same phase — the game chains them, and piston contraptions
/// depend on that chaining.
///
/// [`Phase::BlockEvents`]: crate::phase::Phase::BlockEvents
#[derive(Debug, Clone)]
pub struct EventQueue {
    events: Vec<BlockEvent>,
    bloom: [u64; 8],
    seen: HashSet<BlockEvent, PosBuildHasher>,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self {
            events: Vec::new(),
            bloom: [0; 8],
            seen: HashSet::with_hasher(PosBuildHasher),
        }
    }
}

impl PartialEq for EventQueue {
    fn eq(&self, other: &Self) -> bool {
        self.events == other.events
    }
}

impl Eq for EventQueue {}

impl EventQueue {
    /// An empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    #[inline(always)]
    fn bloom_slot(pos: Pos) -> (usize, u64) {
        let h = (pos.x as u32)
            .wrapping_mul(0x9E37_79B1)
            ^ (pos.y as u32).wrapping_mul(0x85EB_CA77)
            ^ (pos.z as u32).wrapping_mul(0xC2B2_AE3D);
        let mixed = h ^ (h >> 16);
        (((mixed >> 6) & 7) as usize, 1u64 << (mixed & 63))
    }

    /// Whether an identical event is already queued (O(1) via 512-bit bloom
    /// filter and hash-set spill for large bursts).
    #[inline]
    pub fn contains(&self, event: &BlockEvent) -> bool {
        let (word, bit) = Self::bloom_slot(event.pos);
        if self.bloom[word] & bit == 0 {
            return false;
        }
        if !self.seen.is_empty() {
            self.seen.contains(event)
        } else {
            self.events.contains(event)
        }
    }

    /// Append an event, unless an identical one is already queued.
    ///
    /// `ServerLevel` holds pending block events in an `ObjectLinkedOpenHashSet` —
    /// insertion-ordered, but a *set*: queueing the same `(pos, block, id, param)`
    /// twice is a no-op. That dedup is load-bearing. Placing a structure gives a
    /// piston several neighbour updates in a row, each of which queues the same
    /// extend event; without the set semantics the piston would extend and then
    /// receive the stale duplicates in its extended state, which vanilla reads as
    /// a retract request.
    #[inline]
    pub fn push(&mut self, event: BlockEvent) {
        let (word, bit) = Self::bloom_slot(event.pos);
        if self.bloom[word] & bit != 0 {
            if !self.seen.is_empty() {
                if !self.seen.insert(event) {
                    return;
                }
                self.events.push(event);
                return;
            }
            if self.events.contains(&event) {
                return;
            }
        }
        self.bloom[word] |= bit;
        self.events.push(event);
        if !self.seen.is_empty() {
            self.seen.insert(event);
        } else if self.events.len() >= EVENT_SET_SPILL {
            self.seen.reserve(EVENT_SET_SPILL * 2);
            for &e in &self.events {
                self.seen.insert(e);
            }
        }
    }

    /// The queued events without draining them.
    pub fn peek(&self) -> &[BlockEvent] {
        &self.events
    }

    /// Take everything currently queued, leaving the queue empty.
    ///
    /// Callers loop on this: handling a batch may enqueue the next batch, and
    /// the phase is over only when a drain comes back empty.
    pub fn take(&mut self) -> Vec<BlockEvent> {
        self.bloom = [0; 8];
        if !self.seen.is_empty() {
            self.seen.clear();
        }
        std::mem::take(&mut self.events)
    }

    /// Swap the queued events into `out`, reusing both buffers' allocations.
    #[inline]
    pub(crate) fn drain_into(&mut self, out: &mut Vec<BlockEvent>) {
        self.bloom = [0; 8];
        if !self.seen.is_empty() {
            self.seen.clear();
        }
        out.clear();
        std::mem::swap(&mut self.events, out);
    }

    /// Whether anything is queued.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// How many events are queued.
    pub fn len(&self) -> usize {
        self.events.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(x: i32) -> Pos {
        Pos::new(x, 0, 0)
    }

    #[test]
    fn ticks_fire_in_target_then_priority_then_insertion_order() {
        let mut queue = TickQueue::new();
        // Same target tick, deliberately scheduled worst-first.
        queue.schedule(pos(1), 0, 1, TickPriority::Low);
        queue.schedule(pos(2), 0, 1, TickPriority::ExtremelyHigh);
        queue.schedule(pos(3), 0, 1, TickPriority::Normal);
        queue.schedule(pos(4), 0, 1, TickPriority::ExtremelyHigh);
        // A later target must not jump the queue.
        queue.schedule(pos(5), 0, 2, TickPriority::ExtremelyHigh);

        let fired: Vec<i32> = queue.drain_due(1).iter().map(|t| t.pos.x).collect();
        // 2 and 4 share the highest priority, so insertion order separates them.
        assert_eq!(fired, vec![2, 4, 3, 1]);
        assert_eq!(queue.next_due(), Some(2));
    }

    #[test]
    fn priority_ordering_matches_the_games_numeric_values() {
        assert!(TickPriority::ExtremelyHigh < TickPriority::Normal);
        assert!(TickPriority::Normal < TickPriority::ExtremelyLow);
        assert_eq!(TickPriority::Normal as i8, 0);
        assert_eq!(TickPriority::ExtremelyHigh as i8, -3);
    }

    #[test]
    fn overdue_ticks_are_not_stranded() {
        // An entry scheduled for a tick we have already passed must still fire,
        // or part of a contraption silently freezes.
        let mut queue = TickQueue::new();
        queue.schedule(pos(1), 0, 1, TickPriority::Normal);
        let fired = queue.drain_due(50);
        assert_eq!(fired.len(), 1);
        assert!(queue.is_empty());
    }

    #[test]
    fn pending_lookup_sees_future_ticks_only() {
        let mut queue = TickQueue::new();
        queue.schedule(pos(1), 10, 5, TickPriority::Normal);
        assert!(queue.is_pending(pos(1)));
        assert!(!queue.is_pending(pos(2)));
        queue.drain_due(15);
        assert!(!queue.is_pending(pos(1)));
    }

    /// One pending tick per position, as `LevelChunkTicks.ticksPerPosition`
    /// enforces — a second booking is dropped, not queued behind the first.
    #[test]
    fn a_position_holds_one_pending_tick() {
        let mut queue = TickQueue::new();
        queue.schedule(pos(1), 10, 5, TickPriority::Normal);
        queue.schedule(pos(1), 10, 1, TickPriority::Normal);
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pending(), vec![(15, pos(1))]);
    }

    /// Collecting frees the position again: `poll` drops the entry from the
    /// dedupe set before the tick body runs, so a block can book its next tick
    /// from inside its own. Leaves depend on this — a log set down beside one
    /// during its own tick has to be re-checked on the next.
    #[test]
    fn collecting_frees_the_position_but_still_ticks_this_tick() {
        let mut queue = TickQueue::new();
        queue.schedule(pos(1), 10, 1, TickPriority::Normal);
        let due = queue.collect_due(11);
        assert_eq!(due.len(), 1);
        assert!(queue.will_tick_this_tick(pos(1)));
        assert!(!queue.is_pending(pos(1)));

        queue.schedule(pos(1), 11, 1, TickPriority::Normal);
        assert_eq!(queue.pending(), vec![(12, pos(1))]);

        queue.starting(pos(1));
        assert!(!queue.will_tick_this_tick(pos(1)));
    }

    #[test]
    fn zero_delay_scheduling_targets_the_current_tick() {
        let mut queue = TickQueue::new();
        queue.schedule(pos(1), 7, 0, TickPriority::Normal);
        assert_eq!(queue.next_due(), Some(7));
    }

    #[test]
    fn events_drain_in_insertion_order_and_support_chaining() {
        let mut queue = EventQueue::new();
        queue.push(BlockEvent {
            pos: pos(1),
            id: 0,
            param: 0,
            block: crate::state::StateId::AIR,
        });
        queue.push(BlockEvent {
            pos: pos(2),
            id: 1,
            param: 0,
            block: crate::state::StateId::AIR,
        });

        let batch = queue.take();
        assert_eq!(
            batch.iter().map(|e| e.pos.x).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert!(queue.is_empty(), "take must leave the queue empty");

        // Handling a batch may enqueue the next one; that is the chaining the
        // block-events phase loops on.
        queue.push(BlockEvent {
            pos: pos(3),
            id: 0,
            param: 0,
            block: crate::state::StateId::AIR,
        });
        assert_eq!(queue.take().len(), 1);
        assert!(
            queue.take().is_empty(),
            "chain terminates on an empty drain"
        );
    }

    #[test]
    fn duplicate_events_collapse_like_vanillas_set() {
        // ServerLevel's block-event container is an ObjectLinkedOpenHashSet:
        // insertion-ordered but deduplicating. A piston notified from several
        // sides queues its extend event once, not once per side.
        let mut queue = EventQueue::new();
        queue.push(BlockEvent {
            pos: pos(1),
            id: 0,
            param: 2,
            block: crate::state::StateId::AIR,
        });
        queue.push(BlockEvent {
            pos: pos(1),
            id: 0,
            param: 2,
            block: crate::state::StateId::AIR,
        });
        queue.push(BlockEvent {
            pos: pos(1),
            id: 1,
            param: 2,
            block: crate::state::StateId::AIR,
        });
        assert_eq!(
            queue.len(),
            2,
            "identical events collapse, distinct ones do not"
        );

        // Dedup is against the *currently queued* batch only — once drained, the
        // same event may be queued again, which chained piston cycles rely on.
        queue.take();
        queue.push(BlockEvent {
            pos: pos(1),
            id: 0,
            param: 2,
            block: crate::state::StateId::AIR,
        });
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn extracting_takes_only_newer_matches_and_keeps_the_rest_in_order() {
        let mut queue = TickQueue::new();
        // Delay 1 lands in the ring, delay 500 in the overflow map.
        for x in 0..20 {
            queue.schedule(pos(x), 0, if x % 2 == 0 { 1 } else { 500 }, TickPriority::Normal);
        }
        let since = queue.sequence();
        for x in 20..40 {
            queue.schedule(pos(x), 0, if x % 2 == 0 { 1 } else { 500 }, TickPriority::Normal);
        }
        let xs = |ticks: &[ScheduledTick]| ticks.iter().map(|t| t.pos.x).collect::<Vec<_>>();
        let gone = queue.extract_matching_since(since, |p| p.x % 4 < 2);
        assert_eq!(xs(&gone), [20, 24, 28, 32, 36, 21, 25, 29, 33, 37]);
        assert_eq!(queue.len(), 30);
        // A cell whose tick was taken can be queued again; one still queued cannot.
        queue.schedule(pos(20), 0, 1, TickPriority::Normal);
        queue.schedule(pos(22), 0, 1, TickPriority::Normal);
        assert_eq!(
            xs(&queue.drain_due(1)),
            [0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 22, 26, 30, 34, 38, 20]
        );
        assert_eq!(
            xs(&queue.drain_due(500)),
            [1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 23, 27, 31, 35, 39]
        );
    }

    #[test]
    fn sequence_numbers_keep_identical_schedules_reproducible() {
        let mut a = TickQueue::new();
        let mut b = TickQueue::new();
        for queue in [&mut a, &mut b] {
            for x in 0..8 {
                queue.schedule(pos(x), 0, 1, TickPriority::Normal);
            }
        }
        assert_eq!(a.drain_due(1), b.drain_due(1));
    }
}
