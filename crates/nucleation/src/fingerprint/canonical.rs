//! The exact fingerprint: a hash of the build's canonical byte string.
//!
//! Each element of the symmetry group gives one candidate: the tokenized cells
//! moved to the origin, sorted by position (then token) and serialized as a
//! count followed by `x, y, z, token length, token` per cell. The canonical
//! string is the smallest candidate.
//!
//! Candidates are never materialized. The build is stored once, as a grid of
//! small integers; walking that grid along transformed axes yields any
//! candidate already sorted, and comparing two walks usually ends after a few
//! cells.

use super::classifier::Token;
use super::symmetry::{RigidOp, Symmetry};
use super::{stable_nbt_token, token_with_nbt, Fingerprint, FingerprintSpec};
use crate::block_position::BlockPosition;
use crate::universal_schematic::state_cells::StateCells;
use crate::universal_schematic::UniversalSchematic;
use crate::utils::NbtMap;
use rustc_hash::FxHashMap;
use std::cmp::Ordering;

type Pos = (i32, i32, i32);

/// No cell in the grid, or no token for a cell class.
const NONE: u32 = u32::MAX;

pub(super) fn fingerprint(schem: &UniversalSchematic, spec: &FingerprintSpec) -> Fingerprint {
    let elements = spec.symmetry.elements();
    let cells = schem.state_cells();
    let usage = cells.usage();

    // A cell's class is its state, or a number past the states for a state
    // with a certain block-entity content.
    let nbt = if spec.block_entities {
        nbt_tokens(schem, spec.symmetry != Symmetry::None)
    } else {
        FxHashMap::default()
    };
    let mut nbt_classes: FxHashMap<(u32, &Token), u32> = FxHashMap::default();
    let mut class_of = |state: u32, pos: &Pos| match nbt.get(pos) {
        Some(token) => {
            let next = (cells.states.len() + nbt_classes.len()) as u32;
            *nbt_classes.entry((state, token)).or_insert(next)
        }
        None => state,
    };

    // The token of every used state under every element; None = ignored.
    let state_tokens: Vec<Vec<Option<Token>>> = elements
        .iter()
        .map(|g| {
            cells
                .states
                .iter()
                .zip(&usage)
                .map(|(state, usage)| {
                    usage.as_ref()?;
                    spec.blocks.tokenize(&g.apply_block(state))
                })
                .collect()
        })
        .collect();
    let kept_by_any: Vec<bool> = (0..cells.states.len())
        .map(|state| state_tokens.iter().any(|tokens| tokens[state].is_some()))
        .collect();

    // Store the build once, as a grid if it is not too scattered for one and
    // no two cells share a position.
    let bounds = merge_bounds(&usage, |state| kept_by_any[state]);
    let count: usize = usage
        .iter()
        .zip(&kept_by_any)
        .filter_map(|(usage, kept)| usage.as_ref().filter(|_| *kept))
        .map(|usage| usage.count)
        .sum();
    let mut grid = bounds.and_then(|(min, max)| Grid::new(min, max, count));
    if let Some(g) = &mut grid {
        if g.fill(&cells, &kept_by_any) {
            for pos in nbt.keys() {
                if let Some(slot) = g.slot(pos).filter(|&slot| g.cells[slot] != NONE) {
                    g.cells[slot] = class_of(g.cells[slot], pos);
                }
            }
        } else {
            grid = None;
        }
    }
    let mut list: Vec<(Pos, u32)> = Vec::new();
    if grid.is_none() {
        list.reserve_exact(count);
        cells.for_each(|pos, state| {
            if kept_by_any[state as usize] {
                list.push((pos, class_of(state, &pos)));
            }
        });
    }

    let mut nbt_classes: Vec<((u32, &Token), u32)> = nbt_classes.into_iter().collect();
    nbt_classes.sort_unstable_by_key(|&(_, class)| class);
    let tokens = Tokens::new(state_tokens.iter().map(|states| {
        let with_nbt = nbt_classes.iter().map(|&((state, nbt), _)| {
            let token = states[state as usize].as_ref()?;
            Some(token_with_nbt(token, nbt))
        });
        states.iter().cloned().chain(with_nbt).collect()
    }));

    let candidates = elements.iter().zip(&tokens.of_class).zip(&state_tokens);
    let candidates = candidates.filter_map(|((g, of_class), state_tokens)| {
        let kept = |state: usize| state_tokens[state].is_some();
        let count: usize = (0..usage.len())
            .filter(|&state| kept(state))
            .filter_map(|state| Some(usage[state].as_ref()?.count))
            .sum();
        // Nothing left: this element gives no candidate.
        let (min, max) = merge_bounds(&usage, kept)?;
        let (a, b) = (g.apply_pos(min), g.apply_pos(max));
        let origin = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
        Some((g, of_class.as_slice(), count as u32, origin))
    });
    match &grid {
        Some(grid) => tokens.hash_smallest(candidates.map(|(g, of_class, count, origin)| {
            (count, grid.walk(g, of_class, origin))
        })),
        None => tokens.hash_smallest(candidates.map(|(g, of_class, count, origin)| {
            let mut moved: Vec<([i32; 3], u32)> = list
                .iter()
                .filter(|(_, class)| of_class[*class as usize] != NONE)
                .map(|(pos, class)| {
                    let (x, y, z) = g.apply_pos(*pos);
                    (
                        [x - origin.0, y - origin.1, z - origin.2],
                        of_class[*class as usize],
                    )
                })
                .collect();
            moved.sort_unstable();
            (count, moved.into_iter())
        })),
    }
}

/// The content hash of every block entity that has content.
fn nbt_tokens(schem: &UniversalSchematic, ignore_directional: bool) -> FxHashMap<Pos, Token> {
    // Entities may share one payload: hash it once.
    let mut memo: FxHashMap<*const NbtMap, Option<Token>> = FxHashMap::default();
    let mut tokens = FxHashMap::default();
    for region in schem.regions_by_name() {
        for &(x, y, z) in region.block_entities.keys() {
            let Some(entity) = schem.get_block_entity(BlockPosition { x, y, z }) else {
                continue;
            };
            let token = memo
                .entry(std::sync::Arc::as_ptr(&entity.nbt))
                .or_insert_with(|| stable_nbt_token(&entity.nbt, ignore_directional));
            if let Some(token) = token {
                tokens.insert((x, y, z), token.clone());
            }
        }
    }
    tokens
}

/// How many cells use a state, and the box around them.
pub(super) struct Usage {
    pub count: usize,
    pub min: Pos,
    pub max: Pos,
}

impl StateCells<'_> {
    /// Per state; None for states no cell uses.
    pub(super) fn usage(&self) -> Vec<Option<Usage>> {
        let mut usage: Vec<Usage> = (0..self.states.len())
            .map(|_| Usage {
                count: 0,
                min: (i32::MAX, i32::MAX, i32::MAX),
                max: (i32::MIN, i32::MIN, i32::MIN),
            })
            .collect();
        self.for_each(|(x, y, z), state| {
            let u = &mut usage[state as usize];
            u.count += 1;
            u.min = (u.min.0.min(x), u.min.1.min(y), u.min.2.min(z));
            u.max = (u.max.0.max(x), u.max.1.max(y), u.max.2.max(z));
        });
        usage
            .into_iter()
            .map(|u| (u.count > 0).then_some(u))
            .collect()
    }
}

/// The box around all cells of the states `keep` accepts.
pub(super) fn merge_bounds(
    usage: &[Option<Usage>],
    keep: impl Fn(usize) -> bool,
) -> Option<(Pos, Pos)> {
    usage
        .iter()
        .enumerate()
        .filter(|(state, _)| keep(*state))
        .filter_map(|(_, usage)| usage.as_ref().map(|u| (u.min, u.max)))
        .reduce(|(a, b), (c, d)| {
            (
                (a.0.min(c.0), a.1.min(c.1), a.2.min(c.2)),
                (b.0.max(d.0), b.1.max(d.1), b.2.max(d.2)),
            )
        })
}

/// Cell classes over the build's bounding box, z fastest and x slowest.
struct Grid {
    min: Pos,
    dims: [usize; 3],
    cells: Vec<u32>,
}

impl Grid {
    /// An empty grid; None if `count` cells are too few to be worth it.
    fn new(min: Pos, max: Pos, count: usize) -> Option<Grid> {
        let extent = |lo: i32, hi: i32| (i64::from(hi) - i64::from(lo) + 1) as usize;
        let dims = [
            extent(min.0, max.0),
            extent(min.1, max.1),
            extent(min.2, max.2),
        ];
        let volume = dims.iter().try_fold(1usize, |v, &d| v.checked_mul(d))?;
        // 16 bytes per listed cell, twice while comparing, against 4 per slot.
        (volume <= (count * 8).max(1 << 16)).then(|| Grid {
            min,
            dims,
            cells: vec![NONE; volume],
        })
    }

    fn slot(&self, pos: &Pos) -> Option<usize> {
        // Below-minimum coordinates wrap to huge values and fail the bound.
        let x = pos.0.wrapping_sub(self.min.0) as u32 as usize;
        let y = pos.1.wrapping_sub(self.min.1) as u32 as usize;
        let z = pos.2.wrapping_sub(self.min.2) as u32 as usize;
        (x < self.dims[0] && y < self.dims[1] && z < self.dims[2])
            .then(|| (x * self.dims[1] + y) * self.dims[2] + z)
    }

    /// Enter the cells of the states marked in `keep`. False if two of them
    /// share a position.
    fn fill(&mut self, cells: &StateCells, keep: &[bool]) -> bool {
        let mut distinct = true;
        cells.for_each(|pos, state| {
            if keep[state as usize] {
                if let Some(slot) = self.slot(&pos) {
                    distinct &= self.cells[slot] == NONE;
                    self.cells[slot] = state;
                }
            }
        });
        distinct
    }

    /// The cells under `g`, sorted by position relative to `origin`.
    fn walk<'a>(&'a self, g: &RigidOp, of_class: &'a [u32], origin: Pos) -> Walk<'a> {
        let last = |axis: usize| self.dims[axis] as i32 - 1;
        let min = g.apply_pos(self.min);
        let max = g.apply_pos((
            self.min.0 + last(0),
            self.min.1 + last(1),
            self.min.2 + last(2),
        ));
        let strides = [
            (self.dims[1] * self.dims[2]) as isize,
            self.dims[2] as isize,
            1,
        ];
        let mut walk = Walk {
            grid: &self.cells,
            of_class,
            offset: [
                min.0.min(max.0) - origin.0,
                min.1.min(max.1) - origin.1,
                min.2.min(max.2) - origin.2,
            ],
            len: [0; 3],
            step: [0; 3],
            at: [0; 3],
            index: 0,
        };
        // `g` maps each source axis onto a target axis, maybe reversed.
        for (source, unit) in [(1, 0, 0), (0, 1, 0), (0, 0, 1)].into_iter().enumerate() {
            let (x, y, z) = g.apply_pos(unit);
            for (target, sign) in [x, y, z].into_iter().enumerate() {
                if sign != 0 {
                    walk.len[target] = self.dims[source];
                    walk.step[target] = strides[source] * sign as isize;
                }
                if sign < 0 {
                    walk.index += strides[source] * last(source) as isize;
                }
            }
        }
        walk
    }
}

#[derive(Clone)]
struct Walk<'a> {
    grid: &'a [u32],
    of_class: &'a [u32],
    offset: [i32; 3],
    len: [usize; 3],
    step: [isize; 3],
    at: [usize; 3],
    index: isize,
}

impl Iterator for Walk<'_> {
    type Item = ([i32; 3], u32);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while self.at[0] < self.len[0] {
            let at = self.at;
            let class = self.grid[self.index as usize];
            self.at[2] += 1;
            self.index += self.step[2];
            if self.at[2] == self.len[2] {
                self.at[2] = 0;
                self.at[1] += 1;
                self.index += self.step[1] - self.step[2] * self.len[2] as isize;
                if self.at[1] == self.len[1] {
                    self.at[1] = 0;
                    self.at[0] += 1;
                    self.index += self.step[0] - self.step[1] * self.len[1] as isize;
                }
            }
            if class != NONE {
                let token = self.of_class[class as usize];
                if token != NONE {
                    return Some((
                        [
                            at[0] as i32 + self.offset[0],
                            at[1] as i32 + self.offset[1],
                            at[2] as i32 + self.offset[2],
                        ],
                        token,
                    ));
                }
            }
        }
        None
    }
}

/// All distinct tokens, numbered in string order.
struct Tokens {
    /// Per group element, the token number of each cell class or [`NONE`].
    of_class: Vec<Vec<u32>>,
    /// Token number -> its serialized form.
    bytes: Vec<Vec<u8>>,
    /// Token number -> its place among the serialized forms.
    rank: Vec<u32>,
}

impl Tokens {
    fn new(tables: impl Iterator<Item = Vec<Option<Token>>>) -> Tokens {
        let tables: Vec<_> = tables.collect();
        let mut all: Vec<&Token> = tables.iter().flatten().flatten().collect();
        all.sort_unstable();
        all.dedup();
        let bytes: Vec<Vec<u8>> = all
            .iter()
            .map(|token| {
                let mut bytes = (token.len() as u32).to_le_bytes().to_vec();
                bytes.extend_from_slice(token.as_bytes());
                bytes
            })
            .collect();
        let mut by_bytes: Vec<u32> = (0..all.len() as u32).collect();
        by_bytes.sort_unstable_by_key(|&token| &bytes[token as usize]);
        let mut rank = vec![0; all.len()];
        for (place, token) in (0u32..).zip(by_bytes) {
            rank[token as usize] = place;
        }
        let numbers: FxHashMap<&Token, u32> = all.iter().copied().zip(0u32..).collect();
        let of_class = tables
            .iter()
            .map(|table| {
                table
                    .iter()
                    .map(|token| token.as_ref().map_or(NONE, |token| numbers[token]))
                    .collect()
            })
            .collect();
        Tokens {
            of_class,
            bytes,
            rank,
        }
    }

    /// Order two candidates of equal length as their serialized bytes compare.
    fn compare<I: Iterator<Item = ([i32; 3], u32)>>(&self, a: I, b: I) -> Ordering {
        // Coordinates are serialized little-endian and compared bytewise.
        let key = |p: [i32; 3], token: u32| {
            (
                p.map(|c| (c as u32).swap_bytes()),
                self.rank[token as usize],
            )
        };
        a.zip(b)
            .find(|(a, b)| a != b)
            .map_or(Ordering::Equal, |((p, s), (q, t))| {
                key(p, s).cmp(&key(q, t))
            })
    }

    fn hash_smallest<I: Iterator<Item = ([i32; 3], u32)> + Clone>(
        &self,
        candidates: impl Iterator<Item = (u32, I)>,
    ) -> Fingerprint {
        let smallest = candidates.reduce(|best, next| {
            let order = next
                .0
                .swap_bytes()
                .cmp(&best.0.swap_bytes())
                .then_with(|| self.compare(next.1.clone(), best.1.clone()));
            if order == Ordering::Less {
                next
            } else {
                best
            }
        });

        let mut hasher = blake3::Hasher::new();
        // A build without tokens hashes the empty string.
        if let Some((count, cells)) = smallest {
            const FLUSH: usize = 1 << 16;
            let mut buffer = Vec::with_capacity(FLUSH + 1024);
            buffer.extend_from_slice(&count.to_le_bytes());
            for ([x, y, z], token) in cells {
                let mut position = [0; 12];
                position[..4].copy_from_slice(&x.to_le_bytes());
                position[4..8].copy_from_slice(&y.to_le_bytes());
                position[8..].copy_from_slice(&z.to_le_bytes());
                buffer.extend_from_slice(&position);
                buffer.extend_from_slice(&self.bytes[token as usize]);
                if buffer.len() >= FLUSH {
                    hasher.update(&buffer);
                    buffer.clear();
                }
            }
            hasher.update(&buffer);
        }
        let mut out = [0; 16];
        out.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
        Fingerprint(u128::from_le_bytes(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_entity::BlockEntity;
    use crate::utils::NbtValue;
    use crate::BlockState;

    /// The definition, spelled out: serialize every candidate, hash the least.
    fn reference(schem: &UniversalSchematic, spec: &FingerprintSpec) -> Fingerprint {
        let mut best: Option<Vec<u8>> = None;
        for g in spec.symmetry.elements() {
            let mut cells: Vec<(Pos, Token)> = Vec::new();
            for (pos, block) in schem.iter_blocks() {
                let Some(mut token) = spec.blocks.tokenize(&g.apply_block(block)) else {
                    continue;
                };
                let nbt = schem
                    .get_block_entity(pos)
                    .filter(|_| spec.block_entities)
                    .and_then(|be| stable_nbt_token(&be.nbt, spec.symmetry != Symmetry::None));
                if let Some(nbt) = nbt {
                    token = token_with_nbt(&token, &nbt);
                }
                cells.push((g.apply_pos((pos.x, pos.y, pos.z)), token));
            }
            let Some(x) = cells.iter().map(|c| c.0 .0).min() else {
                continue;
            };
            let y = cells.iter().map(|c| c.0 .1).min().unwrap();
            let z = cells.iter().map(|c| c.0 .2).min().unwrap();
            for (p, _) in &mut cells {
                *p = (p.0 - x, p.1 - y, p.2 - z);
            }
            cells.sort();
            let mut bytes = (cells.len() as u32).to_le_bytes().to_vec();
            for ((x, y, z), token) in &cells {
                for v in [*x, *y, *z, token.len() as i32] {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
                bytes.extend_from_slice(token.as_bytes());
            }
            if best.as_ref().is_none_or(|best| bytes < *best) {
                best = Some(bytes);
            }
        }
        let hash = blake3::hash(&best.unwrap_or_default());
        let mut out = [0; 16];
        out.copy_from_slice(&hash.as_bytes()[..16]);
        Fingerprint(u128::from_le_bytes(out))
    }

    fn specs() -> Vec<FingerprintSpec> {
        use crate::fingerprint::classifier::{Classifier, Match, Rule};
        use crate::fingerprint::BlockPolicy;
        // Keeps a different set of cells under every rotation.
        let facing_north = BlockPolicy::Classify(Classifier {
            name: "north".into(),
            rules: vec![Rule {
                matcher: Match::Prop("facing".into(), "north".into()),
                class: "n".into(),
                keep_props: vec![],
            }],
        });
        let mut specs: Vec<_> = FingerprintSpec::PRESETS
            .iter()
            .map(|name| FingerprintSpec::from_preset(name).unwrap())
            .collect();
        for symmetry in [Symmetry::Yaw, Symmetry::OctahedralFull] {
            let exact = FingerprintSpec::custom(symmetry, BlockPolicy::Exact);
            specs.push(exact.with_block_entities(true));
            specs.push(FingerprintSpec::custom(symmetry, facing_north.clone()));
        }
        specs
    }

    #[test]
    fn matches_the_definition_on_random_builds() {
        let mut seed = 0x9E37_79B9_u32;
        let mut rng = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        let facing = |name: &str, dir: &str| {
            BlockState::new(name).with_property("facing".to_string(), dir.to_string())
        };
        let blocks = [
            BlockState::new("minecraft:stone"),
            BlockState::new("minecraft:glass"),
            BlockState::new("minecraft:air"),
            facing("minecraft:repeater", "north"),
            facing("minecraft:repeater", "east"),
            facing("minecraft:chest", "west"),
        ];
        let specs = specs();
        for case in 0..40 {
            let mut s = UniversalSchematic::new("t".into());
            // Shapes from symmetric (1 cell, full cubes) to long enough for
            // coordinates past 255, where little-endian and numeric order
            // differ. Several regions overlap, so no grid is used.
            let size = match case % 4 {
                0 => [1 + rng(2), 1 + rng(3), 1 + rng(2)],
                1 => [1 + rng(3), 1 + rng(3), 1 + rng(3)],
                2 => [1 + rng(5), 1 + rng(3), 1 + rng(5)],
                _ => [200 + rng(100), 1, 1 + rng(2)],
            };
            let kinds = 1 + rng(blocks.len() as u32);
            let regions = if case % 5 == 0 { 3 } else { 1 };
            for _ in 0..rng(40) + 1 {
                let (x, y, z) = (
                    rng(size[0]) as i32 - 3,
                    rng(size[1]) as i32 + 60,
                    rng(size[2]) as i32 - 1,
                );
                let block = &blocks[rng(kinds) as usize];
                match rng(regions) {
                    0 => s.set_block(x, y, z, block),
                    r => s.set_block_in_region(&format!("r{r}"), x, y, z, block),
                };
                if rng(4) == 0 {
                    let mut entity = BlockEntity::new("minecraft:chest".into(), (x, y, z));
                    let mut nbt = NbtMap::new();
                    nbt.insert("Items".into(), NbtValue::Int(rng(3) as i32));
                    nbt.insert("Rotation".into(), NbtValue::Int(rng(2) as i32));
                    entity.set_nbt(nbt);
                    s.set_block_entity(BlockPosition { x, y, z }, entity);
                }
            }
            for (i, spec) in specs.iter().enumerate() {
                assert_eq!(
                    fingerprint(&s, spec),
                    reference(&s, spec),
                    "case {case}, spec {i}"
                );
            }
        }
    }

    #[test]
    fn scattered_builds_match_the_definition() {
        let mut s = UniversalSchematic::new("t".into());
        s.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
        s.set_block(60, 40, 30, &BlockState::new("minecraft:stone"));
        s.set_block(60, 0, 3, &BlockState::new("minecraft:dirt"));
        for spec in &[FingerprintSpec::exact(), FingerprintSpec::structural()] {
            assert_eq!(fingerprint(&s, spec), reference(&s, spec));
        }
    }
}
