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
use std::collections::{BTreeMap, HashSet};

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
    ring_mask: u64,
    overflow: BTreeMap<u64, Vec<ScheduledTick>>,
    next_sequence: u64,
    /// Collected for this tick and not yet run — vanilla's `toRunThisTickSet`.
    running: Vec<Pos>,
    /// O(1) mirror of `running` when `running.len() > RUNNING_SET_THRESHOLD`.
    running_set: HashSet<Pos, PosBuildHasher>,
    /// O(1) membership index mirroring all positions currently queued.
    pending_set: HashSet<Pos, PosBuildHasher>,
}

impl Default for TickQueue {
    fn default() -> Self {
        Self {
            ring: Box::new(std::array::from_fn(|_| (0u64, Vec::new()))),
            ring_mask: 0,
            overflow: BTreeMap::new(),
            next_sequence: 0,
            running: Vec::new(),
            running_set: HashSet::with_hasher(PosBuildHasher),
            pending_set: HashSet::with_hasher(PosBuildHasher),
        }
    }
}

impl Clone for TickQueue {
    fn clone(&self) -> Self {
        let mut ring: Box<[(u64, Vec<ScheduledTick>); RING_SLOTS]> =
            Box::new(std::array::from_fn(|_| (0u64, Vec::new())));
        let mut mask = self.ring_mask;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            ring[i] = self.ring[i].clone();
        }
        Self {
            ring,
            ring_mask: self.ring_mask,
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
            || self.running_set != other.running_set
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
    #[cfg(feature = "live-wire-plans")]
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
    pub(crate) fn matches_offset(&self, now: &Self, time: u64, sequence: u64) -> bool {
        if self.pending_set.len() != now.pending_set.len()
            || self.running != now.running
            || self.running_set != now.running_set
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
        }
        self.ring_mask = 0;
        self.overflow.clear();
        for (tick, mut bucket) in old {
            let target = tick.checked_add(time)?;
            for event in &mut bucket {
                event.target = target;
                event.sequence = event.sequence.checked_add(sequence)?;
            }
            let slot = (target & RING_MASK_BITS) as usize;
            if self.ring[slot].1.is_empty() {
                self.ring[slot] = (target, bucket);
                self.ring_mask |= 1u64 << slot;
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
        if !self.pending_set.insert(pos) {
            return;
        }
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
            self.ring_mask |= bit;
        } else if self.ring[slot].0 == target {
            self.ring[slot].1.push(entry);
        } else {
            self.overflow.entry(target).or_default().push(entry);
        }
    }

    /// Whether `pos` holds an uncollected tick — `LevelChunkTicks`' own
    /// deduplication, which [`Self::schedule`] applies for the caller.
    #[inline]
    pub fn is_pending(&self, pos: Pos) -> bool {
        !self.pending_set.is_empty() && self.pending_set.contains(&pos)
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
            self.running_set.contains(&pos)
        } else {
            !self.running.is_empty() && self.running.iter().any(|entry| *entry == pos)
        }
    }

    /// Take everything due, keeping it visible to
    /// [`Self::will_tick_this_tick`] until it has actually run.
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
                self.running_set.reserve(out.len());
                for entry in out.iter() {
                    self.running_set.insert(entry.pos);
                }
            } else {
                self.running.extend(out.iter().map(|entry| entry.pos));
            }
        }
    }

    /// One collected tick has now run, so it stops counting as pending.
    #[inline]
    pub fn finished(&mut self, pos: Pos) {
        if !self.running_set.is_empty() {
            self.running_set.remove(&pos);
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

    fn drain_due_into(&mut self, tick: u64, out: &mut Vec<ScheduledTick>) {
        if self.pending_set.is_empty() {
            return;
        }
        // Fast path: check the exact slot for `tick` first, and scan any other
        // active ring bits only when other slots exist.
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if self.ring[slot].0 <= tick {
                self.ring_mask &= !(1u64 << slot);
                let list = &mut self.ring[slot].1;
                for entry in list.iter() {
                    self.pending_set.remove(&entry.pos);
                }
                out.extend(list.drain(..));
            }
        }
        while self
            .overflow
            .first_key_value()
            .is_some_and(|(&key, _)| key <= tick)
        {
            if let Some((_, entries)) = self.overflow.pop_first() {
                for entry in &entries {
                    self.pending_set.remove(&entry.pos);
                }
                out.extend(entries);
            }
        }
        if out.len() > 1 {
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
        mut pred: impl FnMut(Pos) -> bool,
    ) -> Vec<ScheduledTick> {
        let mut extracted = Vec::new();
        if self.pending_set.is_empty() {
            return extracted;
        }
        let mut mask = self.ring_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let list = &mut self.ring[slot].1;
            let mut i = 0;
            while i < list.len() {
                if pred(list[i].pos) {
                    let entry = list.remove(i);
                    self.pending_set.remove(&entry.pos);
                    extracted.push(entry);
                } else {
                    i += 1;
                }
            }
            if list.is_empty() {
                self.ring_mask &= !(1u64 << slot);
            }
        }
        if !self.overflow.is_empty() {
            let mut empty_keys = Vec::new();
            for (&k, list) in &mut self.overflow {
                let mut i = 0;
                while i < list.len() {
                    if pred(list[i].pos) {
                        let entry = list.remove(i);
                        self.pending_set.remove(&entry.pos);
                        extracted.push(entry);
                    } else {
                        i += 1;
                    }
                }
                if list.is_empty() {
                    empty_keys.push(k);
                }
            }
            for k in empty_keys {
                self.overflow.remove(&k);
            }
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
        }
        self.ring_mask = 0;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Block events for the current tick, in insertion order.
///
/// Drained during [`Phase::BlockEvents`]. A handler may push further events,
/// which run in the same phase — the game chains them, and piston contraptions
/// depend on that chaining.
///
/// [`Phase::BlockEvents`]: crate::phase::Phase::BlockEvents
#[derive(Debug, Clone, Default)]
pub struct EventQueue {
    events: Vec<BlockEvent>,
    bloom: u64,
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
    fn bloom_bit(pos: Pos) -> u64 {
        let h = (pos.x as u32)
            .wrapping_mul(0x9E37_79B1)
            ^ (pos.y as u32).wrapping_mul(0x85EB_CA77)
            ^ (pos.z as u32).wrapping_mul(0xC2B2_AE3D);
        1u64 << ((h ^ (h >> 16)) & 63)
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
        let bit = Self::bloom_bit(event.pos);
        if self.bloom & bit != 0 && self.events.contains(&event) {
            return;
        }
        self.bloom |= bit;
        self.events.push(event);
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
        self.bloom = 0;
        std::mem::take(&mut self.events)
    }

    /// Swap the queued events into `out`, reusing both buffers' allocations.
    #[inline]
    pub(crate) fn drain_into(&mut self, out: &mut Vec<BlockEvent>) {
        self.bloom = 0;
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

        queue.finished(pos(1));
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
