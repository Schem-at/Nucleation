//! Wave-timing tracking and delay-budget accounting for 3D board-level redstone routes.

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Propagation timing and structural summary for a single routed net or vertical tower.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetTiming {
    /// Net name (matching dust labels on the tile).
    pub name: String,
    /// Number of repeaters placed along the net.
    pub repeaters: usize,
    /// Number of redstone torches placed along the net.
    pub torches: usize,
    /// Path or vertical traversal length in blocks.
    pub length: usize,
    /// Total propagation delay in game ticks (`2 gt` per delay-1 repeater or torch,
    /// plus any extra delay from `delay=2..=4` repeaters).
    pub delay_gt: u32,
}

impl NetTiming {
    /// Construct a new [`NetTiming`] record.
    pub fn new(
        name: impl Into<String>,
        repeaters: usize,
        torches: usize,
        length: usize,
        delay_gt: u32,
    ) -> Self {
        Self {
            name: name.into(),
            repeaters,
            torches,
            length,
            delay_gt,
        }
    }
}

/// Cumulative timing budget across all routed nets on a board.
#[derive(Debug, Clone, Default)]
pub struct TimingBudget {
    nets: BTreeMap<String, NetTiming>,
}

impl TimingBudget {
    /// Create an empty [`TimingBudget`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Record (or overwrite) the timing for a routed net.
    pub fn record(&mut self, timing: NetTiming) {
        self.nets.insert(timing.name.clone(), timing);
    }

    /// Record a timing entry and return any previous entry with the same name
    /// so transactional routing helpers can roll back on failure.
    pub(super) fn record_prev(&mut self, timing: NetTiming) -> Option<NetTiming> {
        self.nets.insert(timing.name.clone(), timing)
    }

    /// Restore a previously recorded timing entry (or remove it when `prev` is `None`).
    pub(super) fn restore(&mut self, name: &str, prev: Option<NetTiming>) {
        match prev {
            Some(t) => {
                self.nets.insert(name.to_owned(), t);
            }
            None => {
                self.nets.remove(name);
            }
        }
    }

    /// Add incremental delay and repeater count to an already-recorded net (for example
    /// after delay equalization). Returns `true` if the net existed and was updated.
    pub fn add_equalization(&mut self, name: &str, added_repeaters: usize, added_gt: u32) -> bool {
        if let Some(entry) = self.nets.get_mut(name) {
            entry.repeaters += added_repeaters;
            entry.delay_gt += added_gt;
            true
        } else {
            false
        }
    }

    /// Look up timing for a net by name.
    pub fn get(&self, name: &str) -> Option<&NetTiming> {
        self.nets.get(name)
    }

    /// All recorded nets in lexicographical order.
    pub fn nets(&self) -> &BTreeMap<String, NetTiming> {
        &self.nets
    }

    /// Number of recorded nets.
    pub fn len(&self) -> usize {
        self.nets.len()
    }

    /// Whether no nets have been recorded yet.
    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    /// Return up to `top_n` slowest nets ordered by descending `delay_gt`, then `repeaters`,
    /// then `length`, then `name`.
    pub fn critical_paths(&self, top_n: usize) -> Vec<&NetTiming> {
        let mut items: Vec<&NetTiming> = self.nets.values().collect();
        items.sort_by(|a, b| {
            b.delay_gt
                .cmp(&a.delay_gt)
                .then_with(|| b.repeaters.cmp(&a.repeaters))
                .then_with(|| b.length.cmp(&a.length))
                .then_with(|| a.name.cmp(&b.name))
        });
        items.truncate(top_n);
        items
    }

    /// Maximum propagation delay across all recorded nets (0 if empty).
    pub fn max_delay_gt(&self) -> u32 {
        self.nets.values().map(|n| n.delay_gt).max().unwrap_or(0)
    }

    /// Total repeaters across all recorded nets.
    pub fn total_repeaters(&self) -> usize {
        self.nets.values().map(|n| n.repeaters).sum()
    }

    /// Total torches across all recorded nets.
    pub fn total_torches(&self) -> usize {
        self.nets.values().map(|n| n.torches).sum()
    }

    /// Total wire length in blocks across all recorded nets.
    pub fn total_length(&self) -> usize {
        self.nets.values().map(|n| n.length).sum()
    }

    /// Format a human-readable timing-budget report including the top critical paths.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "TimingBudget: nets={}, repeaters={}, torches={}, length={} blk, max_delay={} gt",
            self.len(),
            self.total_repeaters(),
            self.total_torches(),
            self.total_length(),
            self.max_delay_gt()
        );
        let crit = self.critical_paths(10);
        if !crit.is_empty() {
            let _ = writeln!(out, "  Top critical paths:");
            for n in crit {
                let _ = writeln!(
                    out,
                    "    {:24} {:4} gt  (rep={:3}, torch={:2}, len={:4})",
                    n.name, n.delay_gt, n.repeaters, n.torches, n.length
                );
            }
        }
        out
    }
}
