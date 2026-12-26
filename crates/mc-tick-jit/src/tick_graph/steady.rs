//! Skipping the repeats of a circuit that has settled into a loop.
//!
//! What a [`TickGraph`] does next depends only on its state relative to the current tick. Once
//! that state is the same at two ticks, everything in between repeats for good, so a long run can
//! jump ahead by whole periods. The comparison is exact and covers everything the engine reads;
//! nothing is hashed or guessed.
//!
//! Ticks are compared a multiple of the wheel's 32 slots apart, so pending entries stay in the
//! slot they are in. A loop of any length `p` shows up after at most `32 * p` ticks.

use super::{DelayChainState, TickGraph, TorchLog, KIND_LAMP, NUM_WHEEL_BUCKETS, WHEEL_SIZE};

/// Shorter runs just run: finding a loop takes a few hundred ticks.
pub(super) const MIN_RUN: u64 = 256;
const TURN: u64 = WHEEL_SIZE as u64;
const FIRST_LOOK: u64 = 2 * TURN;

#[derive(Default)]
struct Snapshot {
    tick: u64,
    total_updates: u64,
    len: Vec<u32>,
    pending: Vec<u32>,
    scheduled: Vec<u64>,
    state: Vec<u8>,
    or_count: Vec<u8>,
    last_src: (u8, u8),
    chains: Vec<DelayChainState>,
    lamp_due: Vec<u8>,
    torch_log: Vec<TorchLog>,
}

/// Watches one long run for a loop.
pub(super) struct Watch {
    then: Snapshot,
    /// When to compare next.
    pub(super) next: u64,
    /// When to give up on `then` and look from a later tick; twice as far each time, so a long
    /// lead-in or a long loop is still found within a constant factor of its length.
    renew: u64,
    span: u64,
}

impl Watch {
    pub(super) fn new(now: u64) -> Self {
        Self {
            then: Snapshot::default(),
            next: now + FIRST_LOOK,
            renew: now + FIRST_LOOK,
            span: FIRST_LOOK,
        }
    }

    /// Compare `graph`, standing at `self.next`, and on a match jump towards `target`.
    pub(super) fn look(&mut self, graph: &mut TickGraph, target: u64) {
        let now = graph.tick;
        if !self.then.state.is_empty() && graph.repeats(&self.then) {
            graph.skip_repeats(&self.then, target);
            // Less than one period is left.
            self.next = u64::MAX;
            return;
        }
        if now >= self.renew {
            graph.snapshot(&mut self.then);
            self.span *= 2;
            self.renew = now + self.span;
        }
        self.next = now + TURN;
    }
}

/// Transitions waiting in a delay chain, oldest first, as `(due tick mod 2^15, new value)`.
fn waiting(chain: &DelayChainState) -> impl ExactSizeIterator<Item = (u16, u16)> + '_ {
    (0..chain.tail.wrapping_sub(chain.head)).map(|k| {
        let item = chain.ring[(chain.head.wrapping_add(k) & 15) as usize];
        (item >> 1, item & 1)
    })
}

impl TickGraph {
    fn bucket(&self, bucket: usize) -> &[u32] {
        let base = bucket << self.wheel.bucket_cap_shift;
        &self.wheel.data[base..][..self.wheel.len[bucket] as usize]
    }

    fn snapshot(&self, into: &mut Snapshot) {
        into.tick = self.tick;
        into.total_updates = self.total_updates;
        into.len.clear();
        into.len.extend_from_slice(&self.wheel.len);
        into.pending.clear();
        for bucket in 0..NUM_WHEEL_BUCKETS {
            into.pending.extend_from_slice(self.bucket(bucket));
        }
        into.scheduled.clone_from(&self.scheduled);
        into.state.clone_from(&self.state);
        into.or_count.clone_from(&self.or_count);
        into.last_src = (self.last_src_old, self.last_src_new);
        into.chains.clone_from(&self.chains);
        into.lamp_due.clone_from(&self.lamp_due);
        into.torch_log.clone_from(&self.torch_log);
    }

    /// Whether this is the state `then` was taken in, only later.
    fn repeats(&self, then: &Snapshot) -> bool {
        let later = self.tick - then.tick;
        debug_assert!(later > 0 && later.is_multiple_of(TURN));
        // Cheapest and most likely to differ first.
        self.wheel.len[..] == then.len[..]
            && self.same_pending(&then.pending)
            && self.scheduled == then.scheduled
            && self.state == then.state
            && self.or_count == then.or_count
            && (self.last_src_old, self.last_src_new) == then.last_src
            && self.chains.iter().zip(&then.chains).all(|(a, b)| {
                a.last_in == b.last_in
                    && waiting(a).len() == waiting(b).len()
                    && waiting(a).zip(waiting(b)).all(|(a, b)| {
                        a.1 == b.1 && a.0.wrapping_sub(b.0) & 0x7FFF == later as u16 & 0x7FFF
                    })
            })
            && self
                .scheduled_lamps()
                .all(|id| self.lamp_due[id] == then.lamp_due[id].wrapping_add(later as u8))
            && self.torch_log.iter().zip(&then.torch_log).all(|(a, b)| {
                a.offs_at(self.tick) == b.offs_at(then.tick)
                    && a.restart_in(self.tick) == b.restart_in(then.tick)
            })
        // `burnout_until` only says when the torch log is worth reading.
    }

    fn same_pending(&self, then: &[u32]) -> bool {
        let mut rest = then;
        (0..NUM_WHEEL_BUCKETS).all(|bucket| {
            let now = self.bucket(bucket);
            let (was, after) = rest.split_at(now.len());
            rest = after;
            now == was
        })
    }

    /// Lamps with a turn-off check pending; `lamp_due` means nothing for any other node.
    fn scheduled_lamps(&self) -> impl Iterator<Item = usize> + '_ {
        self.scheduled
            .iter()
            .enumerate()
            .flat_map(move |(word, &bits)| {
                std::iter::successors(Some(bits), |b| Some(b & b.wrapping_sub(1)))
                    .take_while(|&b| b != 0)
                    .map(move |b| (word << 6) + b.trailing_zeros() as usize)
                    .filter(|&id| self.topo.hot_nodes[id].meta & 7 == KIND_LAMP)
            })
    }

    /// Jump as many whole periods, `self.tick - then.tick` each, as fit before `target`.
    fn skip_repeats(&mut self, then: &Snapshot, target: u64) {
        let period = self.tick - then.tick;
        let times = (target - self.tick) / period;
        let jump = times * period;
        if jump == 0 {
            return;
        }
        let lamps: Vec<usize> = self.scheduled_lamps().collect();
        for id in lamps {
            self.lamp_due[id] = self.lamp_due[id].wrapping_add(jump as u8);
        }
        for chain in &mut self.chains {
            for k in 0..chain.tail.wrapping_sub(chain.head) {
                let item = &mut chain.ring[(chain.head.wrapping_add(k) & 15) as usize];
                // Bit 0 is the value; the due tick above it wraps at 2^15.
                *item = item.wrapping_add((jump as u16) << 1);
            }
        }
        for log in &mut self.torch_log {
            if log.offs_at(self.tick) != 0 || log.restart_in(self.tick).is_some() {
                log.last += jump;
            }
        }
        if self.burnout_until >= self.tick {
            self.burnout_until += jump;
        }
        self.tick += jump;
        self.total_updates += times * (self.total_updates - then.total_updates);
        self.repeated_ticks += jump;
    }
}
