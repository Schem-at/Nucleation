//! Opt-in per-region tick history ring buffer for interactive time-travel scrubbing.
//!
//! Uses periodic [`mc_tick::Checkpoint`] keyframes (every [`KEYFRAME_INTERVAL`] ticks
//! plus initial frame 0) paired with recorded external inputs (`UseBlock`, `SetBlock`,
//! `SyncContainer`, `SetRngSeed`) stamped with their frame sequence offset.
//!
//! Scrubbing to any recorded frame restores the nearest earlier keyframe and replays
//! `0..31` ticks deterministically in `< 1 ms`, preserving 100% of hidden internal state
//! (pending scheduled ticks, mid-flight moving pistons, hopper cooldowns, entity
//! velocities, and RNG state).

use std::collections::{BTreeMap, VecDeque};

use mc_tick::inventory::Inventory;
use mc_tick::{Checkpoint, Pos, Simulation, StateId};

/// Default ring-buffer capacity in recorded frames (ticks).
pub const DEFAULT_HISTORY_CAPACITY: usize = 512;
/// Maximum allowed ring-buffer capacity in recorded frames (ticks).
pub const MAX_HISTORY_CAPACITY: usize = 4096;
/// Keyframe checkpoint spacing in recorded frames.
pub const KEYFRAME_INTERVAL: u64 = 32;

/// External mutation recorded between frame `seq` and frame `seq + 1`.
#[derive(Debug, Clone)]
pub enum HistoryInput {
    UseBlock(Pos),
    SetBlock { pos: Pos, state: StateId },
    SyncContainer { pos: Pos, inventory: Inventory },
    SetRngSeed(i64),
}

impl HistoryInput {
    fn apply(&self, sim: &mut Simulation) {
        match self {
            Self::UseBlock(pos) => {
                sim.use_block(*pos);
            }
            Self::SetBlock { pos, state } => {
                sim.place_block(*pos, *state);
                if let Some(desc) = sim.registry().descriptor(*state) {
                    let block_name = desc.split('[').next().unwrap_or(desc);
                    if let Some(slots) = mc_tick::vanilla::container_slots(block_name) {
                        if !sim.inventories().contains_key(pos) {
                            sim.set_inventory(*pos, Inventory::empty(slots));
                        }
                    }
                }
            }
            Self::SyncContainer { pos, inventory } => {
                sim.set_inventory(*pos, inventory.clone());
                sim.notify_comparator_output_changed(*pos);
            }
            Self::SetRngSeed(seed) => {
                sim.set_rng_seed(*seed);
            }
        }
    }
}

/// Keyframe + input-log ring buffer enabling deterministic backward/forward tick scrubbing.
pub struct TickHistory {
    recording: bool,
    capacity: usize,
    /// Monotonic sequence number of `frame_ticks[0]`.
    first_seq: u64,
    /// Sequence number of the currently active frame (`first_seq <= cursor_seq <= last_seq`).
    cursor_seq: u64,
    /// Simulation tick (`sim.tick_count()`) recorded at each frame in `first_seq..=last_seq`.
    frame_ticks: VecDeque<u64>,
    /// Periodic full-state checkpoints placed at multiples of [`KEYFRAME_INTERVAL`].
    keyframes: BTreeMap<u64, Checkpoint>,
    /// External inputs stamped with the frame `seq` they occurred after (before `seq -> seq + 1`).
    inputs: VecDeque<(u64, HistoryInput)>,
}

impl Default for TickHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl TickHistory {
    /// Create a disabled, zero-overhead tick history buffer.
    pub fn new() -> Self {
        Self {
            recording: false,
            capacity: DEFAULT_HISTORY_CAPACITY,
            first_seq: 0,
            cursor_seq: 0,
            frame_ticks: VecDeque::new(),
            keyframes: BTreeMap::new(),
            inputs: VecDeque::new(),
        }
    }

    #[inline]
    pub fn is_recording(&self) -> bool {
        self.recording
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.frame_ticks.is_empty()
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    fn last_seq(&self) -> u64 {
        debug_assert!(!self.frame_ticks.is_empty());
        self.first_seq + (self.frame_ticks.len() as u64) - 1
    }

    /// Clear all recorded frames, keyframes, and inputs (keeps current `recording` flag).
    pub fn clear(&mut self) {
        self.first_seq = 0;
        self.cursor_seq = 0;
        self.frame_ticks.clear();
        self.keyframes.clear();
        self.inputs.clear();
    }

    /// Reset history and capture the current simulation state as frame 0.
    pub fn seed(&mut self, sim: &Simulation) {
        self.clear();
        self.frame_ticks.push_back(sim.tick_count());
        self.keyframes.insert(0, sim.checkpoint());
    }

    /// Ensure at least initial frame 0 is captured before recording an input or tick.
    pub fn ensure_seeded(&mut self, sim: &Simulation) {
        if self.frame_ticks.is_empty() {
            self.seed(sim);
        }
    }

    /// Enable or disable tick history recording and update ring-buffer capacity.
    ///
    /// - Passing `capacity == 0` uses [`DEFAULT_HISTORY_CAPACITY`] (`512`).
    /// - Transitioning `false -> true` starts a fresh recording seeded at current state.
    /// - Transitioning `true -> false` pauses recording while keeping frames scrubbable.
    pub fn set_recording(&mut self, enabled: bool, capacity: usize, sim: &Simulation) {
        let cap = if capacity == 0 {
            DEFAULT_HISTORY_CAPACITY
        } else {
            capacity.clamp(1, MAX_HISTORY_CAPACITY)
        };
        self.capacity = cap;
        if enabled {
            if !self.recording {
                self.recording = true;
                self.seed(sim);
            } else {
                self.ensure_seeded(sim);
                self.enforce_capacity();
            }
        } else {
            self.recording = false;
        }
    }

    /// Discard any future frames, keyframes, and inputs strictly after `cursor_seq`
    /// (undo/redo branch truncation when stepping or mutating after scrubbing backward).
    pub fn truncate_after_cursor(&mut self) {
        if self.frame_ticks.is_empty() {
            return;
        }
        let last = self.last_seq();
        if self.cursor_seq < last {
            let keep_len = (self.cursor_seq - self.first_seq + 1) as usize;
            self.frame_ticks.truncate(keep_len);
            let _ = self.keyframes.split_off(&(self.cursor_seq + 1));
            while self.inputs.back().is_some_and(|(s, _)| *s >= self.cursor_seq) {
                self.inputs.pop_back();
            }
        }
    }

    /// Record an external input applied at the current frame (before stepping to the next frame).
    pub fn record_input(&mut self, sim: &Simulation, input: HistoryInput) {
        if !self.recording {
            return;
        }
        self.ensure_seeded(sim);
        self.truncate_after_cursor();
        self.inputs.push_back((self.cursor_seq, input));
    }

    /// Prepare history before advancing the simulation by one or more ticks.
    pub fn prepare_for_step(&mut self, sim: &Simulation) {
        if !self.recording {
            return;
        }
        self.ensure_seeded(sim);
        self.truncate_after_cursor();
    }

    /// Record the post-tick state after `sim.step()` has advanced by 1 tick.
    pub fn record_tick(&mut self, sim: &Simulation) {
        if !self.recording {
            return;
        }
        if self.frame_ticks.is_empty() {
            self.seed(sim);
            return;
        }
        let next_seq = self.last_seq() + 1;
        self.frame_ticks.push_back(sim.tick_count());
        self.cursor_seq = next_seq;
        if next_seq.is_multiple_of(KEYFRAME_INTERVAL) {
            self.keyframes.insert(next_seq, sim.checkpoint());
        }
        self.enforce_capacity();
    }

    fn enforce_capacity(&mut self) {
        let mut evicted = false;
        while self.frame_ticks.len() > self.capacity {
            self.frame_ticks.pop_front();
            self.first_seq += 1;
            evicted = true;
        }
        if evicted {
            if self.cursor_seq < self.first_seq {
                self.cursor_seq = self.first_seq;
            }
            let anchor = (self.first_seq / KEYFRAME_INTERVAL) * KEYFRAME_INTERVAL;
            self.keyframes = self.keyframes.split_off(&anchor);
            while self.inputs.front().is_some_and(|(s, _)| *s < anchor) {
                self.inputs.pop_front();
            }
        }
    }

    /// Return `[recording?1:0, frame_count, cursor_idx, first_sim_tick, last_sim_tick]`.
    pub fn info(&self) -> [i64; 5] {
        let rec = i64::from(self.recording);
        if self.frame_ticks.is_empty() {
            return [rec, 0, -1, -1, -1];
        }
        let frame_count = self.frame_ticks.len() as i64;
        let cursor_idx = (self.cursor_seq - self.first_seq) as i64;
        let first_tick = self.frame_ticks.front().copied().unwrap_or(0) as i64;
        let last_tick = self.frame_ticks.back().copied().unwrap_or(0) as i64;
        [rec, frame_count, cursor_idx, first_tick, last_tick]
    }

    /// Restore the exact simulation state at `target` (relative delta from cursor if
    /// `relative == true`, or 0-based absolute frame index if `relative == false`).
    ///
    /// Relative offsets are clamped cleanly to `0..frame_count`; out-of-range absolute
    /// indices return an `Err`. Returns the restored `sim.tick_count() as i64`.
    pub fn scrub(
        &mut self,
        sim: &mut Simulation,
        target: i64,
        relative: bool,
    ) -> Result<i64, String> {
        if self.frame_ticks.is_empty() {
            return Err("no recorded frames yet; enable with /nuc record on".into());
        }
        let count = self.frame_ticks.len() as i64;
        let cur_idx = (self.cursor_seq - self.first_seq) as i64;
        let target_idx: usize = if relative {
            cur_idx.saturating_add(target).clamp(0, count - 1) as usize
        } else {
            if target < 0 || target >= count {
                return Err(format!(
                    "frame index {target} out of range 0..{}",
                    count - 1
                ));
            }
            target as usize
        };

        let target_seq = self.first_seq + target_idx as u64;
        let (&kf_seq, cp) = self
            .keyframes
            .range(..=target_seq)
            .next_back()
            .ok_or_else(|| "missing keyframe checkpoint for target frame".to_string())?;

        sim.restore(cp);
        sim.discard_recording();

        let mut input_idx = self.inputs.partition_point(|(s, _)| *s < kf_seq);
        for seq in kf_seq..target_seq {
            while let Some((at_seq, inp)) = self.inputs.get(input_idx) {
                if *at_seq != seq {
                    break;
                }
                inp.apply(sim);
                input_idx += 1;
            }
            sim.step();
        }

        self.cursor_seq = target_seq;
        Ok(sim.tick_count() as i64)
    }
}
