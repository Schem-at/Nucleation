//! Vertical via templates.
//!
//! New vertical primitives (droppers, observers, glass towers, ...) are
//! registered templates rather than router forks. The default registry is
//! seeded with the verified 1x1 torch ladder (`probe_vert.py`); callers that
//! want 0-tick upward climbs can also register [`ViaTemplate::glass_tower`]
//! (or use [`ViaRegistry::with_glass_tower`]).

/// Mechanism implemented by a [`ViaTemplate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViaKind {
    /// 1x1 alternating solid block + standing redstone torch column.
    /// Non-inverting when `torches` is even; cap exits at fresh strength 15.
    TorchLadder,
    /// 2x1 alternating glass upward staircase: 0 redstone ticks delay,
    /// non-inverting, uphill-only diode (decays 1 signal strength per block).
    GlassTower {
        /// Vertical rise in blocks (>= 2).
        rise: i32,
    },
}

/// A registered vertical via.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaTemplate {
    /// Template name.
    pub name: String,
    /// Vertical transport mechanism.
    pub kind: ViaKind,
    /// Torch count (for `TorchLadder`; 0 for `GlassTower`).
    pub torches: u32,
    /// Horizontal reach: the exit lands this many cells ahead of the
    /// current path cell along `(dx, dz)`.
    pub reach: i32,
    /// Search cost of taking this via.
    pub cost: u32,
    /// Whether the signal is inverted end to end (odd torch count).
    pub inverting: bool,
    /// Entry contract: torch ladder base needs STRAIGHT dead-end dust
    /// pointing in. The climb lays its own entry cell one step ahead.
    pub needs_dead_end_entry: bool,
    /// Signal strength at the exit (15 for torch ladder cap; 0 means
    /// non-refreshing dust decay of `rise()`).
    pub output_strength: u8,
}

impl ViaTemplate {
    /// Total rise in y from the path cell to the exit dust.
    pub fn rise(&self) -> i32 {
        match self.kind {
            ViaKind::TorchLadder => 2 * self.torches as i32 + 1,
            ViaKind::GlassTower { rise } => rise,
        }
    }

    /// Height of the column (base block through cap) that must be free
    /// before emission: `y ..= y + column_top()`.
    pub fn column_top(&self) -> i32 {
        match self.kind {
            ViaKind::TorchLadder => 2 * self.torches as i32,
            ViaKind::GlassTower { rise } => rise,
        }
    }

    /// Whether this template is a 0-tick glass upward staircase.
    pub fn is_glass_tower(&self) -> bool {
        matches!(self.kind, ViaKind::GlassTower { .. })
    }

    /// The verified 1x1 torch ladder: 2 torches, +5 rise, cost 9,
    /// non-inverting, fresh-15 cap.
    pub fn torch_ladder() -> Self {
        ViaTemplate {
            name: "torch_ladder".to_string(),
            kind: ViaKind::TorchLadder,
            torches: 2,
            reach: 2,
            cost: 9,
            inverting: false,
            needs_dead_end_entry: true,
            output_strength: 15,
        }
    }

    /// Vanilla 2x1 alternating glass upward staircase: 0 redstone ticks delay,
    /// non-inverting, uphill-only diode (decays 1 strength per step).
    ///
    /// Odd `rise` (e.g., 3 or 5) exits on the forward column (`reach = 1`) so
    /// the route can continue straight ahead without colliding with its own
    /// tower column; even `rise` (e.g., 4) lands directly above the entry cell
    /// (`reach = 0`).
    pub fn glass_tower(rise: i32) -> Self {
        let clamped = rise.clamp(2, 6);
        let reach = if clamped % 2 == 0 { 0 } else { 1 };
        ViaTemplate {
            name: format!("glass_tower_{clamped}"),
            kind: ViaKind::GlassTower { rise: clamped },
            torches: 0,
            reach,
            cost: (clamped + reach) as u32,
            inverting: false,
            needs_dead_end_entry: false,
            output_strength: 0,
        }
    }
}

/// The via registry consulted by the fabric's move generator.
#[derive(Clone, Debug)]
pub struct ViaRegistry {
    templates: Vec<ViaTemplate>,
}

impl Default for ViaRegistry {
    fn default() -> Self {
        ViaRegistry {
            templates: vec![ViaTemplate::torch_ladder()],
        }
    }
}

impl ViaRegistry {
    /// An empty registry (no vertical moves).
    pub fn empty() -> Self {
        ViaRegistry {
            templates: Vec::new(),
        }
    }

    /// Registry with both the 0-tick 2x1 glass upward tower (+5 Y, preferred
    /// when a 2x1 footprint is available) and the 1x1 torch ladder (+5 Y,
    /// fresh-15 cap, fits 1x1 chimneys).
    pub fn with_glass_tower() -> Self {
        ViaRegistry {
            templates: vec![ViaTemplate::glass_tower(5), ViaTemplate::torch_ladder()],
        }
    }

    /// Register a template, returning its id.
    pub fn register(&mut self, t: ViaTemplate) -> usize {
        self.templates.push(t);
        self.templates.len() - 1
    }

    /// All templates, id-ordered.
    pub fn templates(&self) -> &[ViaTemplate] {
        &self.templates
    }

    /// Template by id.
    pub fn get(&self, id: usize) -> &ViaTemplate {
        &self.templates[id]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn torch_ladder_matches_probe_vert() {
        // probe_vert.py: 2 torches climb +4 of column, exit dust at
        // y0 + 2*torches + 1; even torch count is non-inverting; cap exits
        // fresh 15.
        let t = ViaTemplate::torch_ladder();
        assert_eq!(t.rise(), 5);
        assert_eq!(t.column_top(), 4);
        assert!(!t.inverting);
        assert_eq!(t.output_strength, 15);
        assert!(t.needs_dead_end_entry);
        let reg = ViaRegistry::default();
        assert_eq!(reg.templates().len(), 1);
        assert_eq!(reg.get(0).name, "torch_ladder");
    }

    #[test]
    fn glass_tower_template_geometry() {
        let t4 = ViaTemplate::glass_tower(4);
        assert_eq!(t4.rise(), 4);
        assert_eq!(t4.reach, 0);
        assert!(t4.is_glass_tower());
        assert!(!t4.inverting);
        let t3 = ViaTemplate::glass_tower(3);
        assert_eq!(t3.rise(), 3);
        assert_eq!(t3.reach, 1);
        let reg = ViaRegistry::with_glass_tower();
        assert_eq!(reg.templates().len(), 2);
    }
}
