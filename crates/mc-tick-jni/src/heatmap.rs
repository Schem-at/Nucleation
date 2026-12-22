//! Opt-in 3D activity heatmap & signal wavefront tracker for live regions.
//!
//! Disabled by default (`enabled == false`) so regions using standard border
//! styles incur zero CPU or memory overhead. When enabled (for `STYLE_WAVEFRONT`
//! or `STYLE_HEATMAP`), maintains a sparse map of interior cell toggle activity
//! with O(1) lazy exponential decay and exports capped, sorted voxel buffers
//! over JNI for pooled 3D shader overlays.

use std::collections::HashMap;

use mc_tick::pos::PosBuildHasher;
use mc_tick::Pos;

/// Mode 0: signal wavefront (most recently toggled cells within the last 16 sim ticks).
pub const MODE_WAVEFRONT: u8 = 0;
/// Mode 1: thermal heatmap (hottest cells ranked by decayed EWMA toggle rate).
pub const MODE_HEATMAP: u8 = 1;

/// Wavefront visibility window in simulation ticks (`age` in `0..16`).
pub const WAVEFRONT_WINDOW_TICKS: u64 = 16;

/// Per-sim-tick exponential decay factor for EWMA heatmap rate (half-life ~69 ticks).
const DECAY_PER_TICK: f32 = 0.99;
/// Minimum decayed heat required to remain visible in heatmap exports.
const MIN_HEAT_THRESHOLD: f32 = 0.02;
/// Threshold below which aged-out entries are pruned from the sparse map.
const PRUNE_HEAT_THRESHOLD: f32 = 0.005;
/// Hard safety cap on tracked cells so long-running mega-regions stay bounded in RAM.
const MAX_TRACKED_CELLS: usize = 65_536;

/// Per-cell toggle telemetry stored sparsely for interior blocks that changed.
#[derive(Debug, Clone, Copy, Default)]
pub struct CellActivity {
    /// Decayed EWMA toggle activity at `last_change_tick`.
    pub heat: f32,
    /// Simulation tick when this cell last changed block state.
    pub last_change_tick: u64,
    /// Cumulative number of observed state transitions since tracking was enabled.
    pub total_toggles: u64,
}

/// Sparse opt-in tracker for 3D signal wavefront and thermal activity heatmaps.
#[derive(Debug, Default)]
pub struct ActivityTracker {
    enabled: bool,
    cells: HashMap<Pos, CellActivity, PosBuildHasher>,
}

impl ActivityTracker {
    /// Create a disabled tracker with zero allocated capacity.
    pub fn new() -> Self {
        Self {
            enabled: false,
            cells: HashMap::with_hasher(PosBuildHasher),
        }
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Enable or disable tracking. Disabling clears all state and frees memory.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if !enabled {
            self.cells.clear();
            self.cells.shrink_to_fit();
        }
    }

    /// Reset all tracked activity (e.g. on checkpoint rewind).
    pub fn clear(&mut self) {
        self.cells.clear();
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Compute the exponential decay multiplier for `dt` elapsed simulation ticks.
    #[inline]
    pub fn decay_factor(dt: u64) -> f32 {
        if dt == 0 {
            1.0
        } else if dt >= 2000 {
            0.0
        } else {
            DECAY_PER_TICK.powi(dt as i32)
        }
    }

    /// Record a block-state transition at interior coordinate `pos` on simulation `tick`.
    /// No-op when tracking is disabled.
    #[inline]
    pub fn record_change(&mut self, pos: Pos, tick: u64) {
        if !self.enabled {
            return;
        }
        if self.cells.len() >= MAX_TRACKED_CELLS && !self.cells.contains_key(&pos) {
            self.prune(tick);
        }
        let entry = self.cells.entry(pos).or_insert(CellActivity {
            heat: 0.0,
            last_change_tick: tick,
            total_toggles: 0,
        });
        let dt = tick.saturating_sub(entry.last_change_tick);
        if dt > 0 {
            entry.heat *= Self::decay_factor(dt);
            entry.last_change_tick = tick;
        }
        entry.heat += 1.0;
        entry.total_toggles = entry.total_toggles.saturating_add(1);
    }

    /// Export up to `max_voxels` active interior cells as packed
    /// `[lx, ly, lz, intensity_0_to_255, ...]`.
    ///
    /// - `mode == MODE_WAVEFRONT (0)`: most recently toggled cells within the last
    ///   16 simulation ticks (`255` = flipped on `current_tick`, decaying smoothly
    ///   to `0` after 16 ticks).
    /// - `mode == MODE_HEATMAP (1)`: hottest cells sorted by decayed EWMA toggle
    ///   rate, normalized so the hottest active cell reaches `255`.
    pub fn export_activity_voxels(
        &mut self,
        mode: u8,
        max_voxels: usize,
        current_tick: u64,
    ) -> Vec<i32> {
        if !self.enabled || max_voxels == 0 || self.cells.is_empty() {
            return Vec::new();
        }

        if mode == MODE_WAVEFRONT {
            let mut candidates: Vec<(Pos, i32, u64)> = Vec::new();
            let mut stale_count = 0usize;
            for (&pos, cell) in &self.cells {
                let age = current_tick.saturating_sub(cell.last_change_tick);
                if age < WAVEFRONT_WINDOW_TICKS {
                    let intensity =
                        (((WAVEFRONT_WINDOW_TICKS - age) * 255) / WAVEFRONT_WINDOW_TICKS) as i32;
                    if intensity > 0 {
                        candidates.push((pos, intensity.clamp(1, 255), cell.total_toggles));
                    }
                } else if cell.heat * Self::decay_factor(age) < PRUNE_HEAT_THRESHOLD {
                    stale_count += 1;
                }
            }
            if stale_count > 512 && stale_count * 2 >= self.cells.len() {
                self.prune(current_tick);
            }
            candidates.sort_unstable_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.0.y.cmp(&b.0.y))
                    .then_with(|| a.0.z.cmp(&b.0.z))
                    .then_with(|| a.0.x.cmp(&b.0.x))
            });
            candidates.truncate(max_voxels);

            let mut out = Vec::with_capacity(candidates.len() * 4);
            for (pos, intensity, _) in candidates {
                out.push(pos.x);
                out.push(pos.y);
                out.push(pos.z);
                out.push(intensity);
            }
            return out;
        }

        // MODE_HEATMAP (default for non-0 modes).
        let mut candidates: Vec<(Pos, f32, u64)> = Vec::new();
        let mut max_heat = 0.0_f32;
        let mut stale_count = 0usize;
        for (&pos, cell) in &self.cells {
            let dt = current_tick.saturating_sub(cell.last_change_tick);
            let decayed = cell.heat * Self::decay_factor(dt);
            if decayed >= MIN_HEAT_THRESHOLD {
                if decayed > max_heat {
                    max_heat = decayed;
                }
                candidates.push((pos, decayed, cell.total_toggles));
            } else if dt >= WAVEFRONT_WINDOW_TICKS && decayed < PRUNE_HEAT_THRESHOLD {
                stale_count += 1;
            }
        }
        if stale_count > 512 && stale_count * 2 >= self.cells.len() {
            self.prune(current_tick);
        }
        if max_heat <= 0.0 || candidates.is_empty() {
            return Vec::new();
        }

        candidates.sort_unstable_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.y.cmp(&b.0.y))
                .then_with(|| a.0.z.cmp(&b.0.z))
                .then_with(|| a.0.x.cmp(&b.0.x))
        });
        candidates.truncate(max_voxels);

        // Normalize so active hotspots (heat >= 1.0) hit 255 while idle cooling
        // cells (< 1.0) fade smoothly toward 0 instead of snapping off abruptly.
        let denom = max_heat.max(1.0);
        let mut out = Vec::with_capacity(candidates.len() * 4);
        for (pos, decayed, _) in candidates {
            let level = ((decayed / denom) * 255.0).round().clamp(1.0, 255.0) as i32;
            out.push(pos.x);
            out.push(pos.y);
            out.push(pos.z);
            out.push(level);
        }
        out
    }

    fn prune(&mut self, current_tick: u64) {
        self.cells.retain(|_, cell| {
            let dt = current_tick.saturating_sub(cell.last_change_tick);
            dt < WAVEFRONT_WINDOW_TICKS || cell.heat * Self::decay_factor(dt) >= PRUNE_HEAT_THRESHOLD
        });
        // If still above cap after removing cold entries, keep the hottest half.
        if self.cells.len() >= MAX_TRACKED_CELLS {
            let mut ranked: Vec<(Pos, f32)> = self
                .cells
                .iter()
                .map(|(&pos, cell)| {
                    let dt = current_tick.saturating_sub(cell.last_change_tick);
                    (pos, cell.heat * Self::decay_factor(dt))
                })
                .collect();
            ranked.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
            ranked.truncate(MAX_TRACKED_CELLS / 2);
            let keep: HashMap<Pos, CellActivity, PosBuildHasher> = ranked
                .into_iter()
                .filter_map(|(p, _)| self.cells.remove(&p).map(|c| (p, c)))
                .collect();
            self.cells = keep;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_tracker_records_nothing() {
        let mut tracker = ActivityTracker::new();
        assert!(!tracker.is_enabled());
        tracker.record_change(Pos::new(1, 2, 3), 10);
        assert!(tracker.is_empty());
        assert!(tracker.export_activity_voxels(MODE_WAVEFRONT, 64, 10).is_empty());
        assert!(tracker.export_activity_voxels(MODE_HEATMAP, 64, 10).is_empty());
    }

    #[test]
    fn wavefront_orders_most_recent_first_and_decays_out_after_16_ticks() {
        let mut tracker = ActivityTracker::new();
        tracker.set_enabled(true);
        tracker.record_change(Pos::new(0, 0, 0), 10); // age 16 -> excluded at tick 26
        tracker.record_change(Pos::new(1, 0, 0), 11); // age 15 -> trailing edge
        tracker.record_change(Pos::new(2, 0, 0), 20); // age 6  -> mid wake
        tracker.record_change(Pos::new(3, 0, 0), 26); // age 0  -> leading edge (255)

        let packed = tracker.export_activity_voxels(MODE_WAVEFRONT, 64, 26);
        let voxels = packed.as_chunks::<4>().0;
        assert_eq!(voxels.len(), 3, "age >= 16 cell must drop out of wavefront");
        assert_eq!(voxels[0], [3, 0, 0, 255]);
        assert_eq!(voxels[1][0..3], [2, 0, 0]);
        assert_eq!(voxels[2][0..3], [1, 0, 0]);
        assert!(voxels[0][3] > voxels[1][3] && voxels[1][3] > voxels[2][3]);
        assert!(voxels[2][3] > 0);
    }

    #[test]
    fn heatmap_ranks_hotspots_and_normalizes_hottest_to_255() {
        let mut tracker = ActivityTracker::new();
        tracker.set_enabled(true);
        let cold = Pos::new(0, 0, 0);
        let warm = Pos::new(1, 0, 0);
        let hot = Pos::new(2, 0, 0);

        tracker.record_change(cold, 10);
        for t in (10..=40).step_by(6) {
            tracker.record_change(warm, t);
        }
        for t in (10..=40).step_by(2) {
            tracker.record_change(hot, t);
        }

        let packed = tracker.export_activity_voxels(MODE_HEATMAP, 2, 40);
        let voxels = packed.as_chunks::<4>().0;
        assert_eq!(voxels.len(), 2, "must cap output to max_voxels");
        assert_eq!(voxels[0], [2, 0, 0, 255], "hottest cell must rank first at 255");
        assert_eq!(voxels[1][0..3], [1, 0, 0], "second hottest cell must rank second");
        assert!(voxels[1][3] < 255 && voxels[1][3] > 0);
    }

    #[test]
    fn disabling_tracker_clears_state() {
        let mut tracker = ActivityTracker::new();
        tracker.set_enabled(true);
        tracker.record_change(Pos::new(4, 5, 6), 1);
        assert_eq!(tracker.len(), 1);
        tracker.set_enabled(false);
        assert!(tracker.is_empty());
        tracker.set_enabled(true);
        assert!(tracker.export_activity_voxels(MODE_HEATMAP, 64, 1).is_empty());
    }
}
