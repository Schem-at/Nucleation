//! What sticks to what, read off the build without running it.
//!
//! An [`Island`] is one connected blob of slime or honey and everything it
//! carries. Slime never sticks to honey, so the two kinds are always separate
//! islands even where they touch; each such contact is listed as a
//! [`Boundary`], as is each contact with glazed terracotta.
//!
//! Islands joined by a piston form a [`Cluster`]: the part riding one island
//! pushes the part made of another. A flying machine is normally one cluster of
//! two islands.
//!
//! Loads on a [`PistonLink`] come from [`super::push_preview`] and are exact.
//! An island's own size is only a guide, since a stroke may also shove blocks
//! standing in the island's path.

use std::collections::{BTreeMap, BTreeSet};

use mc_tick::piston::Sticky;
use mc_tick::{ALL_DIRS, MAX_PUSH_DEPTH};
use serde::{Deserialize, Serialize};

use super::blocks::{cell, pos, step, BlockMap, Cell, Grid};
use super::push_preview::{preview_all, walk_push, PistonPreview};
use super::SlimestoneError;

/// Which sticky block an island is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandKind {
    /// Slime blocks.
    Slime,
    /// Honey blocks.
    Honey,
}

/// How close a load is to the twelve-block limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// Eight or fewer.
    Safe,
    /// Nine to twelve: works, with little room for payload.
    Tight,
    /// More than twelve. A piston cannot move it.
    Over,
}

impl RiskLevel {
    /// The level for a load of `blocks`.
    pub fn of(blocks: usize) -> Self {
        match blocks {
            0..=8 => Self::Safe,
            9..=MAX_PUSH_DEPTH => Self::Tight,
            _ => Self::Over,
        }
    }
}

/// One blob of slime or honey and what it carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Island {
    /// Index in [`AdhesionReport::islands`].
    pub id: usize,
    /// Slime or honey.
    pub kind: IslandKind,
    /// The sticky blocks.
    pub core: Vec<Cell>,
    /// Movable blocks stuck to the core. A block may ride two islands.
    pub passengers: Vec<Cell>,
    /// Core and passengers together.
    pub size: usize,
    /// `size` against the push limit.
    pub risk: RiskLevel,
}

/// Why two touching blocks do not stick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryKind {
    /// Slime against honey.
    SlimeHoney,
    /// A sticky block against glazed terracotta.
    GlazedTerracotta,
}

/// One face where a sticky block touches something it does not hold.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Boundary {
    /// Why they part.
    pub kind: BoundaryKind,
    /// The sticky side; the slime when both sides are sticky.
    pub sticky: Cell,
    /// The other side.
    pub other: Cell,
}

/// A block no piston can move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    /// Where it stands.
    pub pos: Cell,
    /// Its block state.
    pub block: String,
    /// Islands touching it. They slide past; nothing sticks to an anchor.
    pub touches: Vec<usize>,
}

/// A block stuck to more than one island. When the islands part, whichever
/// moves first takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contested {
    /// Where it stands.
    pub pos: Cell,
    /// The islands holding it.
    pub islands: Vec<usize>,
}

/// How one piston joins islands together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PistonLink {
    /// The base.
    pub pos: Cell,
    /// Islands the base is stuck to.
    pub rides: Vec<usize>,
    /// Islands its strokes move.
    pub drives: Vec<usize>,
    /// Both strokes, exactly.
    pub strokes: PistonPreview,
    /// The larger of the two loads against the push limit.
    pub risk: RiskLevel,
}

/// Islands and pistons that work on one another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cluster {
    /// Islands in it.
    pub islands: Vec<usize>,
    /// Pistons in it.
    pub pistons: Vec<PistonLink>,
    /// Every block that belongs to it.
    pub blocks: Vec<Cell>,
    /// The heaviest stroke of any of its pistons.
    pub max_load: usize,
    /// `max_load` against the push limit.
    pub risk: RiskLevel,
}

/// The static structure of a build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdhesionReport {
    /// Slime and honey blobs, in position order.
    pub islands: Vec<Island>,
    /// Faces that touch without sticking.
    pub boundaries: Vec<Boundary>,
    /// Immovable blocks.
    pub anchors: Vec<Anchor>,
    /// Blocks held by more than one island.
    pub contested: Vec<Contested>,
    /// Groups joined by pistons.
    pub clusters: Vec<Cluster>,
    /// Movable blocks in no cluster.
    pub loose: Vec<Cell>,
}

impl AdhesionReport {
    /// Partition a build.
    pub fn of(blocks: &BlockMap) -> Result<Self, SlimestoneError> {
        let grid = Grid::new(blocks)?;
        let islands = islands(blocks, &grid);
        let mut holders: BTreeMap<Cell, Vec<usize>> = BTreeMap::new();
        for island in &islands {
            for at in island.core.iter().chain(&island.passengers) {
                holders.entry(*at).or_default().push(island.id);
            }
        }

        let mut boundaries = Vec::new();
        let mut anchors = Vec::new();
        for (at, block) in blocks.iter() {
            let here = grid.traits_at(pos(at));
            let around = ALL_DIRS.map(|dir| step(at, dir));
            if let Some(kind) = here.sticky {
                for other in around {
                    let there = grid.traits_at(pos(other));
                    if kind == Sticky::Slime && there.sticky == Some(Sticky::Honey) {
                        let kind = BoundaryKind::SlimeHoney;
                        boundaries.push(Boundary { kind, sticky: at, other });
                    } else if there.push_only {
                        let kind = BoundaryKind::GlazedTerracotta;
                        boundaries.push(Boundary { kind, sticky: at, other });
                    }
                }
            }
            if !here.movable {
                let touches: BTreeSet<usize> = around
                    .iter()
                    .filter(|n| grid.traits_at(pos(**n)).sticky.is_some())
                    .flat_map(|n| holders.get(n).into_iter().flatten().copied())
                    .collect();
                anchors.push(Anchor {
                    pos: at,
                    block: block.to_string(),
                    touches: touches.into_iter().collect(),
                });
            }
        }
        boundaries.sort_unstable();

        let clusters = clusters(blocks, &grid, &islands, &holders)?;
        let clustered: BTreeSet<Cell> =
            clusters.iter().flat_map(|c| c.blocks.iter().copied()).collect();
        let loose = blocks
            .iter()
            .map(|(at, _)| at)
            .filter(|at| grid.traits_at(pos(*at)).movable && !clustered.contains(at))
            .collect();
        let contested = holders
            .iter()
            .filter(|(_, ids)| ids.len() > 1)
            .map(|(at, ids)| Contested { pos: *at, islands: ids.clone() })
            .collect();
        Ok(Self { islands, boundaries, anchors, contested, clusters, loose })
    }

    /// The heaviest stroke anywhere in the build against the push limit.
    pub fn risk(&self) -> RiskLevel {
        self.clusters.iter().map(|c| c.risk).max().unwrap_or(RiskLevel::Safe)
    }
}

fn islands(blocks: &BlockMap, grid: &Grid) -> Vec<Island> {
    let mut seen = BTreeSet::new();
    let mut out: Vec<Island> = Vec::new();
    for (at, _) in blocks.iter() {
        let Some(sticky) = grid.traits_at(pos(at)).sticky else { continue };
        if !seen.insert(at) {
            continue;
        }
        let mut core = BTreeSet::new();
        let mut passengers = BTreeSet::new();
        let mut open = vec![at];
        while let Some(at) = open.pop() {
            core.insert(at);
            for next in ALL_DIRS.map(|dir| step(at, dir)) {
                let there = grid.traits_at(pos(next));
                if there.sticky == Some(sticky) {
                    if seen.insert(next) {
                        open.push(next);
                    }
                } else if there.sticky.is_none()
                    && there.movable
                    && !there.breaks
                    && !there.push_only
                {
                    passengers.insert(next);
                }
            }
        }
        let size = core.len() + passengers.len();
        out.push(Island {
            id: out.len(),
            kind: match sticky {
                Sticky::Slime => IslandKind::Slime,
                Sticky::Honey => IslandKind::Honey,
            },
            core: core.into_iter().collect(),
            passengers: passengers.into_iter().collect(),
            size,
            risk: RiskLevel::of(size),
        });
    }
    out
}

fn clusters(
    blocks: &BlockMap,
    grid: &Grid,
    islands: &[Island],
    holders: &BTreeMap<Cell, Vec<usize>>,
) -> Result<Vec<Cluster>, SlimestoneError> {
    let held = |cells: &BTreeSet<Cell>| -> Vec<usize> {
        let ids: BTreeSet<usize> =
            cells.iter().filter_map(|at| holders.get(at)).flatten().copied().collect();
        ids.into_iter().collect()
    };
    // Union-find over islands first, pistons after them.
    let mut links = Vec::new();
    for ((at, dir, _), strokes) in blocks.pistons().zip(preview_all(blocks)?) {
        // A refused stroke moves nothing, but what it tried to move still says
        // which parts were meant to work together.
        let mut moved: BTreeSet<Cell> = if strokes.extended {
            BTreeSet::new()
        } else {
            walk_push(grid, pos(at), dir, blocks.len()).moved.into_iter().map(cell).collect()
        };
        if let Some(pull) = &strokes.pull {
            // Read where they will be once pushed; step back to where they are,
            // unless the push never reached them.
            for target in &pull.pushed {
                let before = step(*target, dir.opposite());
                moved.insert(if moved.contains(&before) { before } else { *target });
            }
        }
        let load = [&strokes.push, &strokes.pull]
            .into_iter()
            .flatten()
            .map(|s| s.load)
            .max()
            .unwrap_or(0);
        let link = PistonLink {
            pos: at,
            rides: holders.get(&at).cloned().unwrap_or_default(),
            drives: held(&moved),
            strokes,
            risk: RiskLevel::of(load),
        };
        links.push((link, moved, load));
    }

    let mut parent: Vec<usize> = (0..islands.len() + links.len()).collect();
    fn root(parent: &mut [usize], mut node: usize) -> usize {
        while parent[node] != node {
            parent[node] = parent[parent[node]];
            node = parent[node];
        }
        node
    }
    for (index, (link, _, _)) in links.iter().enumerate() {
        for island in link.rides.iter().chain(&link.drives) {
            let (a, b) = (root(&mut parent, *island), root(&mut parent, islands.len() + index));
            parent[a.max(b)] = a.min(b);
        }
    }

    let mut out: BTreeMap<usize, (Cluster, BTreeSet<Cell>)> = BTreeMap::new();
    let empty = || Cluster {
        islands: Vec::new(),
        pistons: Vec::new(),
        blocks: Vec::new(),
        max_load: 0,
        risk: RiskLevel::Safe,
    };
    for island in islands {
        let entry = out
            .entry(root(&mut parent, island.id))
            .or_insert_with(|| (empty(), BTreeSet::new()));
        entry.0.islands.push(island.id);
        entry.1.extend(island.core.iter().chain(&island.passengers));
    }
    for (index, (link, moved, load)) in links.into_iter().enumerate() {
        let entry = out
            .entry(root(&mut parent, islands.len() + index))
            .or_insert_with(|| (empty(), BTreeSet::new()));
        entry.1.insert(link.pos);
        entry.1.extend(moved);
        entry.0.max_load = entry.0.max_load.max(load);
        entry.0.pistons.push(link);
    }
    Ok(out
        .into_values()
        .map(|(mut cluster, cells)| {
            cluster.blocks = cells.into_iter().filter(|at| blocks.get(*at).is_some()).collect();
            cluster.risk = RiskLevel::of(cluster.max_load);
            cluster
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::ir::SlimeIr;
    use super::*;

    fn report(text: &str) -> AdhesionReport {
        AdhesionReport::of(&SlimeIr::parse(text).unwrap().to_blocks().unwrap()).unwrap()
    }

    #[test]
    fn a_two_way_engine_is_one_cluster_of_two_islands() {
        let r = report("<O S <S .\n. >S S >O");
        assert_eq!(r.islands.len(), 2);
        assert!(r.islands.iter().all(|i| i.kind == IslandKind::Slime && i.core.len() == 1));
        assert_eq!(r.clusters.len(), 1);
        let cluster = &r.clusters[0];
        assert_eq!((cluster.islands.len(), cluster.pistons.len()), (2, 2));
        assert_eq!(cluster.blocks.len(), 6);
        for link in &cluster.pistons {
            assert!(!link.drives.is_empty() && !link.rides.is_empty());
        }
        assert!(r.loose.is_empty() && r.anchors.is_empty());
        assert_eq!(r.risk(), RiskLevel::Safe);
    }

    #[test]
    fn honey_and_glazed_terracotta_are_boundaries_not_bridges() {
        let r = report("S H\nG C");
        assert_eq!(r.islands.len(), 2);
        assert_eq!(
            r.boundaries,
            [
                Boundary {
                    kind: BoundaryKind::SlimeHoney,
                    sticky: [0, 0, 0],
                    other: [1, 0, 0]
                },
                Boundary {
                    kind: BoundaryKind::GlazedTerracotta,
                    sticky: [0, 0, 0],
                    other: [0, 0, 1]
                },
            ]
        );
        assert!(r.islands[0].passengers.is_empty());
        assert_eq!(r.islands[1].passengers, [[1, 0, 1]]);
    }

    #[test]
    fn a_block_between_two_islands_is_contested() {
        let r = report("S C H");
        assert_eq!(r.contested, [Contested { pos: [1, 0, 0], islands: vec![0, 1] }]);
    }

    #[test]
    fn obsidian_is_an_anchor_and_names_what_slides_past_it() {
        let r = report("S #\n. C");
        assert_eq!(r.anchors.len(), 1);
        assert_eq!((r.anchors[0].pos, r.anchors[0].touches.clone()), ([1, 0, 0], vec![0]));
        assert_eq!(r.loose, [[1, 0, 1]]);
        assert_eq!(r.islands[0].size, 1);
    }

    #[test]
    fn an_overloaded_piston_is_flagged_with_its_real_load() {
        let r = report(">P S S S S S S S S S S S S S");
        let cluster = &r.clusters[0];
        assert_eq!((cluster.max_load, cluster.risk), (13, RiskLevel::Over));
        assert_eq!(cluster.pistons[0].drives, [0]);
        assert_eq!(cluster.blocks.len(), 14);
        assert_eq!(r.islands[0].risk, RiskLevel::Over);
    }

    #[test]
    fn risk_levels_change_at_eight_and_twelve() {
        let levels = [0, 8, 9, 12, 13].map(RiskLevel::of);
        assert_eq!(
            levels,
            [
                RiskLevel::Safe,
                RiskLevel::Safe,
                RiskLevel::Tight,
                RiskLevel::Tight,
                RiskLevel::Over
            ]
        );
    }
}
