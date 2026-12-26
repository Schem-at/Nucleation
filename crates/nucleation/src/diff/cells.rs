//! Tokenized cells of a build, as interned integers.
//!
//! A diff tries up to eight rotations and, for large featureless builds,
//! hundreds of offsets per rotation. Block states and tokens are resolved once
//! per *distinct* state here, so each of those trials only touches positions
//! and `u32`s.

use crate::block_position::BlockPosition;
use crate::diff::IVec3;
use crate::fingerprint::classifier::Token;
use crate::fingerprint::symmetry::{RigidOp, Symmetry};
use crate::fingerprint::FingerprintSpec;
use crate::universal_schematic::state_cells::PositionIndex;
use crate::universal_schematic::UniversalSchematic;
use crate::BlockState;
use rustc_hash::{FxHashMap, FxHashSet};

/// Token interner shared by both sides of a diff, so equal ids mean equal
/// tokens.
#[derive(Default)]
pub(crate) struct Tokens {
    ids: FxHashMap<Token, u32>,
    names: Vec<Token>,
}

impl Tokens {
    fn intern(&mut self, token: Token) -> u32 {
        let next = self.names.len() as u32;
        *self.ids.entry(token).or_insert_with_key(|token| {
            self.names.push(token.clone());
            next
        })
    }

    pub fn name(&self, id: u32) -> &Token {
        &self.names[id as usize]
    }
}

/// The non-air cells of a schematic before any rotation. Cells sharing a
/// block state and block-entity payload share a *kind*.
pub(crate) struct Source<'a> {
    positions: Vec<IVec3>,
    kinds: Vec<u32>,
    kind_states: Vec<(&'a BlockState, Option<Token>)>,
}

impl<'a> Source<'a> {
    pub fn new(schem: &'a UniversalSchematic, spec: &FingerprintSpec) -> Self {
        const NO_KIND: u32 = u32::MAX;
        let cells = schem.state_cells();
        // Air is absence, not a block: never tokenize it as a present cell in
        // the diff path. Done here (rather than per-policy) so it is
        // preset-independent and consistent across all bindings.
        let mut kind_states: Vec<(&BlockState, Option<Token>)> = Vec::new();
        let plain_kind: Vec<u32> = cells
            .states
            .iter()
            .map(|state| {
                if crate::fingerprint::is_air(state.get_name()) {
                    return NO_KIND;
                }
                kind_states.push((state, None));
                (kind_states.len() - 1) as u32
            })
            .collect();

        // Only content-exact specs fold block-entity NBT into the token; the fuzzy
        // presets deliberately ignore block identity. Rotation-tolerant specs also
        // drop facing/rotation NBT keys, which the group element does not rotate.
        let fold_nbt = spec.block_entities
            && std::iter::once(&schem.default_region)
                .chain(schem.other_regions.values())
                .any(|region| !region.block_entities.is_empty());
        let ignore_directional = spec.symmetry != Symmetry::None;
        // Serializations are memoized by NBT identity, so entities sharing one
        // payload are hashed once, not once per cell.
        let mut nbt_memo: FxHashMap<*const crate::utils::NbtMap, Option<Token>> =
            FxHashMap::default();
        let mut nbt_kind: FxHashMap<(u32, Token), u32> = FxHashMap::default();

        let (mut positions, mut kinds) = (Vec::new(), Vec::new());
        // Regions may overlap; as in `get_block`, the first one holding a cell wins.
        let mut taken = cells.may_overlap().then(FxHashSet::default);
        cells.for_each(|p, state| {
            let mut kind = plain_kind[state as usize];
            if kind == NO_KIND || taken.as_mut().is_some_and(|taken| !taken.insert(p)) {
                return;
            }
            if fold_nbt {
                // Cells differing only in tile-entity NBT (sign text, chest
                // contents) must not compare equal: give them their own kind.
                if let Some(entity) = schem.get_block_entity(BlockPosition::from_tuple(p)) {
                    let token = nbt_memo
                        .entry(std::sync::Arc::as_ptr(&entity.nbt))
                        .or_insert_with(|| {
                            crate::fingerprint::stable_nbt_token(&entity.nbt, ignore_directional)
                        });
                    if let Some(token) = token {
                        kind = *nbt_kind.entry((kind, token.clone())).or_insert_with(|| {
                            kind_states.push((cells.states[state as usize], Some(token.clone())));
                            (kind_states.len() - 1) as u32
                        });
                    }
                }
            }
            positions.push(p);
            kinds.push(kind);
        });
        Self {
            positions,
            kinds,
            kind_states,
        }
    }

    /// Tokenize the build under `g`; cells the spec ignores are dropped.
    pub fn rotated(&self, g: &RigidOp, spec: &FingerprintSpec, tokens: &mut Tokens) -> CellSet {
        let blocks: Vec<BlockState> = self
            .kind_states
            .iter()
            .map(|(state, _)| g.apply_block(state))
            .collect();
        let kind_tokens: Vec<Option<u32>> = blocks
            .iter()
            .zip(&self.kind_states)
            .map(|(block, (_, nbt))| {
                let token = spec.blocks.tokenize(block)?;
                Some(tokens.intern(match nbt {
                    Some(nbt) => crate::fingerprint::token_with_nbt(&token, nbt),
                    None => token,
                }))
            })
            .collect();
        let mut set = CellSet {
            positions: Vec::with_capacity(self.positions.len()),
            kinds: Vec::with_capacity(self.positions.len()),
            tokens: Vec::with_capacity(self.positions.len()),
            blocks,
            token_limit: tokens.names.len(),
        };
        for (&p, &kind) in self.positions.iter().zip(&self.kinds) {
            if let Some(token) = kind_tokens[kind as usize] {
                set.positions.push(g.apply_pos(p));
                set.kinds.push(kind);
                set.tokens.push(token);
            }
        }
        set
    }
}

/// Cells of one build in the B frame: distinct positions, their token ids, and
/// the (rotated) block state behind each.
pub(crate) struct CellSet {
    positions: Vec<IVec3>,
    kinds: Vec<u32>,
    tokens: Vec<u32>,
    blocks: Vec<BlockState>,
    token_limit: usize,
}

impl CellSet {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn positions(&self) -> &[IVec3] {
        &self.positions
    }

    pub fn tokens(&self) -> &[u32] {
        &self.tokens
    }

    /// Exclusive upper bound on [`Self::tokens`].
    pub fn token_limit(&self) -> usize {
        self.token_limit
    }

    pub fn block(&self, cell: u32) -> &BlockState {
        &self.blocks[self.kinds[cell as usize] as usize]
    }
}

/// B's cells with a position lookup.
pub(crate) struct Indexed {
    pub cells: CellSet,
    index: PositionIndex,
}

/// Raw cell diff (before palette-swap collapsing), as cell numbers.
#[derive(Default)]
pub(crate) struct RawDiff {
    /// B cells with no A counterpart.
    pub added: Vec<u32>,
    /// A cells with no B counterpart.
    pub removed: Vec<u32>,
    /// `(A cell, B cell)` at one position with different tokens.
    pub changed: Vec<(u32, u32)>,
    pub matched: usize,
}

impl RawDiff {
    /// Number of unaligned/edited cells (lower = better fit).
    pub fn score(&self) -> usize {
        self.added.len() + self.removed.len() + self.changed.len()
    }
}

#[inline]
fn shifted(p: IVec3, t: IVec3) -> IVec3 {
    (
        p.0.wrapping_add(t.0),
        p.1.wrapping_add(t.1),
        p.2.wrapping_add(t.2),
    )
}

impl Indexed {
    pub fn new(cells: CellSet) -> Self {
        let index = PositionIndex::new(&cells.positions);
        Self { cells, index }
    }

    /// Compare A-cells (shifted by `t`) against these B-cells.
    pub fn compare(&self, a: &CellSet, t: IVec3) -> RawDiff {
        let mut raw = RawDiff::default();
        let mut found = vec![false; self.cells.len()];
        for (n, (&p, &token)) in (0u32..).zip(a.positions.iter().zip(&a.tokens)) {
            match self.index.get(shifted(p, t)) {
                Some(m) => {
                    found[m as usize] = true;
                    if self.cells.tokens[m as usize] == token {
                        raw.matched += 1;
                    } else {
                        raw.changed.push((n, m));
                    }
                }
                None => raw.removed.push(n),
            }
        }
        raw.added = (0u32..)
            .zip(found)
            .filter_map(|(m, found)| (!found).then_some(m))
            .collect();
        raw
    }

    /// `compare(a, t).score()` if it is below `limit`, else None. Allocates
    /// nothing and stops as soon as the limit is out of reach.
    pub fn score_below(&self, a: &CellSet, t: IVec3, limit: usize) -> Option<usize> {
        const BLOCK: usize = 1024;
        // score = removed + changed + added, where added = |B| - matched - changed.
        let (mut matched, mut removed) = (0usize, 0usize);
        let mut left = a.len();
        for (positions, tokens) in a.positions.chunks(BLOCK).zip(a.tokens.chunks(BLOCK)) {
            for (&p, &token) in positions.iter().zip(tokens) {
                match self.index.get(shifted(p, t)) {
                    Some(m) => matched += (self.cells.tokens[m as usize] == token) as usize,
                    None => removed += 1,
                }
            }
            left -= positions.len();
            // Best case from here on: every remaining cell matches.
            if self.cells.len() + removed >= limit + matched + left {
                return None;
            }
        }
        let score = self.cells.len() + removed - matched;
        (score < limit).then_some(score)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::testgen::{edited, filled_box};

    #[test]
    fn score_below_agrees_with_compare() {
        let spec = FingerprintSpec::exact();
        let a = filled_box((0, 0, 0), (19, 9, 14), "minecraft:stone");
        let (b, _) = edited(&a, 40);
        let mut tokens = Tokens::default();
        let g = RigidOp::identity();
        let a = Source::new(&a, &spec).rotated(&g, &spec, &mut tokens);
        let b = Indexed::new(Source::new(&b, &spec).rotated(&g, &spec, &mut tokens));
        for t in [(0, 0, 0), (1, 0, 0), (0, -3, 2), (50, 0, 0)] {
            let score = b.compare(&a, t).score();
            assert_eq!(b.score_below(&a, t, usize::MAX / 2), Some(score));
            assert_eq!(b.score_below(&a, t, score + 1), Some(score));
            assert_eq!(b.score_below(&a, t, score), None);
        }
    }

    #[test]
    fn overlapping_regions_resolve_like_get_block() {
        let mut s = filled_box((0, 0, 0), (1, 0, 0), "minecraft:stone");
        s.set_block_in_region_str("over", 1, 0, 0, "minecraft:dirt");
        s.set_block_in_region_str("over", 2, 0, 0, "minecraft:dirt");
        let source = Source::new(&s, &FingerprintSpec::exact());
        assert_eq!(source.positions.len(), 3, "one cell per position");
        for (&(x, y, z), &kind) in source.positions.iter().zip(&source.kinds) {
            assert_eq!(s.get_block(x, y, z), Some(source.kind_states[kind as usize].0));
        }
    }
}
