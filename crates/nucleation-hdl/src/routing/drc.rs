//! Physical redstone crosstalk DRC and 3D board floorplan accounting.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::{hardware::Point, Tile};

/// Category of physical redstone DRC / crosstalk violation detected by [`check_crosstalk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrosstalkKind {
    /// Two horizontally adjacent dust cells carry different net labels (or one is unlabeled).
    HorizontalDust,
    /// A dust cell couples diagonally upward (`dy = +1`) to dust on another net without an opaque ceiling cut.
    DiagonalDustUp,
    /// Two dust cells separated by `dy = +1` couple bidirectionally across an opaque floor without a ceiling cut.
    DiagonalDustDown,
    /// A dust cell has no net label in `tile.build.labels`.
    UnlabeledDust,
    /// A redstone wall torch sits directly underneath an opaque conductive block (unintended upward bleed).
    TorchUpwardBleed,
    /// A `minecraft:target` block is adjacent to dust belonging to two or more distinct nets.
    TargetCoupling,
}

/// One physical DRC / crosstalk issue reported by [`check_crosstalk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrosstalkIssue {
    /// Category of violation.
    pub kind: CrosstalkKind,
    /// Primary offending voxel coordinate.
    pub pos: Point,
    /// Secondary coupled voxel coordinate, if applicable.
    pub other: Option<Point>,
    /// Net label at `pos`, if present.
    pub net: Option<String>,
    /// Net label at `other`, if present.
    pub other_net: Option<String>,
    /// Human-readable description of the violation.
    pub message: String,
}

fn is_dust(state: &str) -> bool {
    state.starts_with("minecraft:redstone_wire")
}

fn is_target(state: &str) -> bool {
    state.starts_with("minecraft:target")
}

/// Whether a block state is an opaque redstone conductor in vanilla Minecraft.
pub fn is_solid_opaque(state: &str) -> bool {
    let base = state.split('[').next().unwrap_or(state);
    if base.ends_with("_concrete")
        || base.ends_with("_wool")
        || base.ends_with("_terracotta")
        || base.ends_with("_planks")
        || base.ends_with("_bricks")
        || base.ends_with("_log")
        || base.ends_with("_wood")
    {
        return true;
    }
    matches!(
        base,
        "minecraft:stone"
            | "minecraft:smooth_stone"
            | "minecraft:cobblestone"
            | "minecraft:deepslate"
            | "minecraft:andesite"
            | "minecraft:diorite"
            | "minecraft:granite"
            | "minecraft:iron_block"
            | "minecraft:gold_block"
            | "minecraft:diamond_block"
            | "minecraft:emerald_block"
            | "minecraft:quartz_block"
            | "minecraft:terracotta"
            | "minecraft:bricks"
            | "minecraft:target"
            | "minecraft:redstone_lamp"
            | "minecraft:note_block"
            | "minecraft:dropper"
            | "minecraft:dispenser"
    )
}

/// Run exhaustive 3D physical redstone crosstalk DRC on a [`Tile`].
///
/// Checks:
/// 1. Unlabeled dust cells.
/// 2. Horizontal (`dy = 0`) dust-to-dust adjacency across distinct net labels.
/// 3. Diagonal (`dy = ±1`) dust coupling respecting vanilla opaque-ceiling cut and
///    glass/glowstone upward-diode floor rules.
/// 4. Wall-torch upward bleed into opaque conductive blocks directly above the torch.
/// 5. Unintended `minecraft:target` coupling across multiple distinct dust nets.
pub fn check_crosstalk(tile: &Tile) -> Vec<CrosstalkIssue> {
    let cells = &tile.build.cells;
    let labels = &tile.build.labels;
    let mut issues = Vec::new();

    for (&p, state) in cells {
        let (x, y, z) = p;

        // 1. Wall-torch upward bleed into an opaque solid block directly above
        //    (exempting the intentional `wall_torch -> solid_block -> standing redstone_torch`
        //    vertical inverter tower used in Memory and ROM decoders).
        if state.starts_with("minecraft:redstone_wall_torch") {
            let above = (x, y + 1, z);
            if let Some(above_state) = cells.get(&above) {
                let intentional_tower = cells
                    .get(&(x, y + 2, z))
                    .is_some_and(|s| s.starts_with("minecraft:redstone_torch["));
                if is_solid_opaque(above_state) && !intentional_tower {
                    issues.push(CrosstalkIssue {
                        kind: CrosstalkKind::TorchUpwardBleed,
                        pos: p,
                        other: Some(above),
                        net: labels.get(&p).cloned(),
                        other_net: labels.get(&above).cloned(),
                        message: format!(
                            "torch upward bleed: opaque {above_state} directly above wall torch at {p:?}"
                        ),
                    });
                }
            }
            continue;
        }

        // 2. Unintended target-block coupling: a target block redirects all 4 horizontally
        //    adjacent dust cells and couples with dust directly on top of it.
        if is_target(state) {
            let mut touching: Vec<(Point, Option<&str>)> = Vec::new();
            for np in [
                (x + 1, y, z),
                (x - 1, y, z),
                (x, y, z + 1),
                (x, y, z - 1),
                (x, y + 1, z),
            ] {
                if cells.get(&np).is_some_and(|s| is_dust(s)) {
                    touching.push((np, labels.get(&np).map(String::as_str)));
                }
            }
            let distinct: BTreeSet<Option<&str>> = touching.iter().map(|&(_, l)| l).collect();
            if distinct.len() > 1 {
                let first = touching[0];
                let second = touching
                    .iter()
                    .copied()
                    .find(|&(_, l)| l != first.1)
                    .unwrap_or(first);
                let n1 = first.1.unwrap_or("<unlabeled>");
                let n2 = second.1.unwrap_or("<unlabeled>");
                issues.push(CrosstalkIssue {
                    kind: CrosstalkKind::TargetCoupling,
                    pos: p,
                    other: Some(second.0),
                    net: first.1.map(str::to_owned),
                    other_net: second.1.map(str::to_owned),
                    message: format!(
                        "target coupling at {p:?}: couples dust {:?}[{n1}] with {:?}[{n2}]",
                        first.0, second.0
                    ),
                });
            }
            continue;
        }

        if !is_dust(state) {
            continue;
        }

        let net = labels.get(&p).map(String::as_str);
        if net.is_none() {
            issues.push(CrosstalkIssue {
                kind: CrosstalkKind::UnlabeledDust,
                pos: p,
                other: None,
                net: None,
                other_net: None,
                message: format!("unlabeled dust at {p:?}"),
            });
        }

        // 3. Horizontal dust-to-dust (dy = 0): check +X and +Z so each unordered pair is checked once.
        for (dx, dz) in [(1, 0), (0, 1)] {
            let h = (x + dx, y, z + dz);
            if cells.get(&h).is_some_and(|s| is_dust(s)) {
                let other = labels.get(&h).map(String::as_str);
                if net != other || net.is_none() {
                    let n1 = net.unwrap_or("<unlabeled>");
                    let n2 = other.unwrap_or("<unlabeled>");
                    issues.push(CrosstalkIssue {
                        kind: CrosstalkKind::HorizontalDust,
                        pos: p,
                        other: Some(h),
                        net: net.map(str::to_owned),
                        other_net: other.map(str::to_owned),
                        message: format!(
                            "horizontal dust crosstalk: {p:?}[{n1}] <-> {h:?}[{n2}]"
                        ),
                    });
                }
            }
        }

        // 4. Diagonal dust coupling (dy = +1):
        //    In vanilla Minecraft (`mc-tick/src/wire.rs`):
        //    - Upper dust `u = (x+dx, y+1, z+dz)` reads lower dust `p = (x, y, z)` iff
        //      `(x, y+1, z)` is NOT an opaque conductor (no ceiling cut).
        //    - Lower dust `p = (x, y, z)` reads upper dust `u` iff `(x, y+1, z)` is NOT an
        //      opaque conductor AND `(x+dx, y, z+dz)` (floor under `u`) IS an opaque conductor
        //      (glass/glowstone blocks downward bleed).
        let ceiling_cut = cells
            .get(&(x, y + 1, z))
            .is_some_and(|above| is_solid_opaque(above));
        if !ceiling_cut {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let u = (x + dx, y + 1, z + dz);
                if cells.get(&u).is_some_and(|s| is_dust(s)) {
                    let other = labels.get(&u).map(String::as_str);
                    if net != other || net.is_none() {
                        let solid_floor_u = cells
                            .get(&(x + dx, y, z + dz))
                            .is_some_and(|fl| is_solid_opaque(fl));
                        let n1 = net.unwrap_or("<unlabeled>");
                        let n2 = other.unwrap_or("<unlabeled>");
                        let (kind, desc) = if solid_floor_u {
                            (
                                CrosstalkKind::DiagonalDustDown,
                                format!(
                                    "diagonal dust crosstalk (bidirectional over opaque floor): {p:?}[{n1}] <-> {u:?}[{n2}]"
                                ),
                            )
                        } else {
                            (
                                CrosstalkKind::DiagonalDustUp,
                                format!(
                                    "diagonal dust crosstalk (upward): {p:?}[{n1}] -> {u:?}[{n2}]"
                                ),
                            )
                        };
                        issues.push(CrosstalkIssue {
                            kind,
                            pos: p,
                            other: Some(u),
                            net: net.map(str::to_owned),
                            other_net: other.map(str::to_owned),
                            message: desc,
                        });
                    }
                }
            }
        }
    }

    issues
}

/// Bounding box and block count for one placed child tile or region on a board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedRegion {
    /// Instance or region name.
    pub name: String,
    /// Minimum `(x, y, z)` corner (inclusive).
    pub min: Point,
    /// Maximum `(x, y, z)` corner (inclusive).
    pub max: Point,
    /// Number of non-air blocks placed in this region.
    pub blocks: usize,
}

impl PlacedRegion {
    /// `(dx, dy, dz)` bounding dimensions of this region.
    pub fn dims(&self) -> (i32, i32, i32) {
        if self.blocks == 0 {
            return (0, 0, 0);
        }
        (
            self.max.0 - self.min.0 + 1,
            self.max.1 - self.min.1 + 1,
            self.max.2 - self.min.2 + 1,
        )
    }

    /// Bounding box volume in voxels.
    pub fn volume(&self) -> i64 {
        let (dx, dy, dz) = self.dims();
        i64::from(dx) * i64::from(dy) * i64::from(dz)
    }

    /// Percentage of the region's bounding volume occupied by authored blocks.
    pub fn fill_density_pct(&self) -> f64 {
        let vol = self.volume();
        if vol <= 0 {
            0.0
        } else {
            (self.blocks as f64) * 100.0 / (vol as f64)
        }
    }

    /// Whether this region's inclusive AABB overlaps `other`.
    pub fn overlaps(&self, other: &PlacedRegion) -> bool {
        self.blocks > 0
            && other.blocks > 0
            && self.min.0 <= other.max.0
            && self.max.0 >= other.min.0
            && self.min.1 <= other.max.1
            && self.max.1 >= other.min.1
            && self.min.2 <= other.max.2
            && self.max.2 >= other.min.2
    }
}

/// 3D board floorplan tracker for placed child tiles, bounding boxes, and fill density.
#[derive(Debug, Clone, Default)]
pub struct BoardPlanner {
    regions: Vec<PlacedRegion>,
}

impl BoardPlanner {
    /// Create an empty [`BoardPlanner`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an explicit placed region.
    pub fn record_region(
        &mut self,
        name: impl Into<String>,
        min: Point,
        max: Point,
        blocks: usize,
    ) {
        self.regions.push(PlacedRegion {
            name: name.into(),
            min,
            max,
            blocks,
        });
    }

    /// Record a child [`Tile`] placed at `offset`.
    pub fn record_tile(&mut self, name: impl Into<String>, child: &Tile, offset: Point) {
        let blocks = child.build.cells.len();
        if blocks == 0 {
            self.record_region(name, offset, offset, 0);
            return;
        }
        let ((x0, y0, z0), (x1, y1, z1)) = child.build.bounds();
        self.record_region(
            name,
            (x0 + offset.0, y0 + offset.1, z0 + offset.2),
            (x1 + offset.0, y1 + offset.1, z1 + offset.2),
            blocks,
        );
    }

    /// All recorded placed regions in placement order.
    pub fn regions(&self) -> &[PlacedRegion] {
        &self.regions
    }

    /// Return all pairs of recorded regions whose inclusive bounding boxes overlap.
    pub fn overlaps(&self) -> Vec<(&PlacedRegion, &PlacedRegion)> {
        let mut out = Vec::new();
        for i in 0..self.regions.len() {
            for j in (i + 1)..self.regions.len() {
                if self.regions[i].overlaps(&self.regions[j]) {
                    out.push((&self.regions[i], &self.regions[j]));
                }
            }
        }
        out
    }

    /// Total authored non-air blocks on the full board tile.
    pub fn total_blocks(&self, tile: &Tile) -> usize {
        tile.build.cells.len()
    }

    /// Inclusive `(min, max)` bounding box of the full board tile.
    pub fn bounds(&self, tile: &Tile) -> (Point, Point) {
        tile.build.bounds()
    }

    /// Bounding box volume of the full board tile in voxels.
    pub fn bounding_volume(&self, tile: &Tile) -> i64 {
        if tile.build.cells.is_empty() {
            return 0;
        }
        let ((x0, y0, z0), (x1, y1, z1)) = tile.build.bounds();
        i64::from(x1 - x0 + 1) * i64::from(y1 - y0 + 1) * i64::from(z1 - z0 + 1)
    }

    /// Overall fill density percentage (`100 * total_blocks / bounding_volume`).
    pub fn fill_density_pct(&self, tile: &Tile) -> f64 {
        let vol = self.bounding_volume(tile);
        if vol <= 0 {
            0.0
        } else {
            (tile.build.cells.len() as f64) * 100.0 / (vol as f64)
        }
    }

    /// Format a concise 3D floorplan report for the board tile and all placed regions.
    pub fn report(&self, tile: &Tile) -> String {
        let blocks = self.total_blocks(tile);
        let ((x0, y0, z0), (x1, y1, z1)) = self.bounds(tile);
        let (dx, dy, dz) = if blocks == 0 {
            (0, 0, 0)
        } else {
            (x1 - x0 + 1, y1 - y0 + 1, z1 - z0 + 1)
        };
        let vol = self.bounding_volume(tile);
        let fill = self.fill_density_pct(tile);
        let region_blocks: usize = self.regions.iter().map(|r| r.blocks).sum();
        let routing_blocks = blocks.saturating_sub(region_blocks);

        let mut out = String::new();
        let _ = writeln!(
            out,
            "BoardFloorplan: blocks={blocks} (regions={region_blocks}, routing={routing_blocks}), \
             bounds=({x0}..={x1}, {y0}..={y1}, {z0}..={z1}), dims={dx}x{dy}x{dz}, vol={vol}, fill={fill:.2}%"
        );
        for r in &self.regions {
            let (rx, ry, rz) = r.dims();
            let _ = writeln!(
                out,
                "  {:20} ({:4}..={:4}, {:4}..={:4}, {:4}..={:4}) {:3}x{:3}x{:3}  blocks={:6}  fill={:5.2}%",
                r.name,
                r.min.0,
                r.max.0,
                r.min.1,
                r.max.1,
                r.min.2,
                r.max.2,
                rx,
                ry,
                rz,
                r.blocks,
                r.fill_density_pct()
            );
        }
        let ov = self.overlaps();
        if !ov.is_empty() {
            let _ = writeln!(out, "  WARNING: {} bounding-box overlap(s):", ov.len());
            for (a, b) in ov {
                let _ = writeln!(out, "    {} <-> {}", a.name, b.name);
            }
        }
        out
    }
}
