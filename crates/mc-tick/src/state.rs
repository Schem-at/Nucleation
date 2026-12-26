//! Block states, interned to small integers.
//!
//! # Why interning
//!
//! A schematic's natural block representation is a name plus a property map —
//! readable, and hopeless in a tick loop, where every neighbour read would chase
//! a pointer and every comparison would walk a string. Here a block is a
//! [`StateId`]: two bytes, `Copy`, comparable in one instruction. Conversion
//! happens once at load.
//!
//! # Why the registry is populated from outside
//!
//! The registry deliberately knows nothing about Minecraft's block list.
//! Callers supply their own states. The vanilla adapter resolves Blockpedia
//! properties separately when registering behaviours.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

/// Fast zero-dependency Fx-style 64-bit word hasher for block state descriptors.
#[derive(Default)]
struct StrHasher(u64);

impl Hasher for StrHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let w = u64::from_ne_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            h = (h.rotate_left(5) ^ w).wrapping_mul(K);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= u64::from(b) << (i * 8);
            }
            h = (h.rotate_left(5) ^ tail).wrapping_mul(K);
        }
        self.0 = h;
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct StrBuildHasher;

impl BuildHasher for StrBuildHasher {
    type Hasher = StrHasher;

    #[inline]
    fn build_hasher(&self) -> StrHasher {
        StrHasher(0)
    }
}

/// The identifier before a descriptor's optional state properties.
pub(crate) fn block_name(descriptor: &str) -> &str {
    descriptor.split_once('[').map_or(descriptor, |(name, _)| name)
}

/// Read a blockstate property out of a descriptor's `[k=v,...]` tail.
pub(crate) fn prop<'a>(descriptor: &'a str, key: &str) -> Option<&'a str> {
    let tail = descriptor.split_once('[')?.1.trim_end_matches(']');
    tail.split(',').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k.trim() == key).then(|| v.trim())
    })
}

/// An interned block state.
///
/// Two bytes, so a bounded region is a dense `Vec<StateId>`. [`StateId::AIR`] is
/// guaranteed to be zero, which makes a zeroed buffer a valid empty world.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateId(pub u16);

impl StateId {
    /// Air, and the value a freshly allocated world is filled with.
    ///
    /// Fixed at zero so `vec![StateId::AIR; n]` is a memset and every registry
    /// agrees on what an empty block is without consulting a table.
    pub const AIR: StateId = StateId(0);

    /// The raw index.
    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// Errors from interning.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StateError {
    /// More distinct states than a `u16` can address.
    ///
    /// Vanilla has on the order of 30k block states, so a real world will not
    /// reach this. Hitting it means something is generating states in a loop.
    #[error("more than {} distinct block states", u16::MAX as u32 + 1)]
    TooManyStates,
}

/// Maps block state descriptors to [`StateId`]s and back.
///
/// A descriptor is whatever string the caller uses to identify a state, e.g.
/// `minecraft:repeater[delay=2,facing=north,powered=false]`. This crate treats
/// it as opaque: it never parses it, and equal strings mean the same state.
#[derive(Debug, Clone)]
pub struct StateRegistry {
    descriptors: Vec<Arc<str>>,
    lookup: HashMap<Arc<str>, StateId, StrBuildHasher>,
    /// Which *block* each state belongs to — the descriptor with its
    /// properties stripped, interned separately.
    ///
    /// Vanilla distinguishes `BlockState` from `Block` constantly, and one
    /// place it matters is `doBlockEvent`, which refuses an event whose
    /// position no longer holds the **Block** it was queued for (the state may
    /// differ freely: a piston that became `extended=true` still passes).
    block_of: Vec<u16>,
    block_lookup: HashMap<Arc<str>, u16, StrBuildHasher>,
    /// Precomputed per-StateId wetness (`water`, `bubble_column`, or `waterlogged=true`)
    /// so falling blocks never parse strings on hot ticks.
    wet: Vec<bool>,
    any_wet: bool,
    /// `BlockStateBase.canBeReplaced()`, per state.
    replaceable: Vec<bool>,
}

/// What a falling or placed block takes the place of.
fn descriptor_is_replaceable(descriptor: &str) -> bool {
    matches!(
        block_name(descriptor).strip_prefix("minecraft:").unwrap_or_default(),
        "air" | "cave_air" | "void_air" | "structure_void" | "light"
            | "water" | "lava" | "bubble_column" | "fire" | "soul_fire" | "snow"
            | "short_grass" | "tall_grass" | "fern" | "large_fern" | "bush" | "dead_bush"
            | "short_dry_grass" | "tall_dry_grass" | "seagrass" | "tall_seagrass"
            | "vine" | "glow_lichen" | "resin_clump" | "leaf_litter" | "hanging_roots"
            | "nether_sprouts" | "warped_roots" | "crimson_roots"
    )
}

#[inline]
fn descriptor_is_wet(descriptor: &str) -> bool {
    matches!(block_name(descriptor), "minecraft:water" | "minecraft:bubble_column")
        || prop(descriptor, "waterlogged") == Some("true")
}

impl StateRegistry {
    /// A registry containing only air.
    pub fn new() -> Self {
        let air: Arc<str> = Arc::from("minecraft:air");
        let mut lookup = HashMap::with_hasher(StrBuildHasher);
        lookup.insert(Arc::clone(&air), StateId::AIR);
        let mut block_lookup = HashMap::with_hasher(StrBuildHasher);
        block_lookup.insert(Arc::clone(&air), 0u16);
        Self {
            descriptors: vec![air],
            lookup,
            block_of: vec![0],
            block_lookup,
            wet: vec![false],
            any_wet: false,
            replaceable: vec![true],
        }
    }

    /// Reserve space for `additional` states to avoid repeated map rehashes.
    pub(crate) fn reserve_states(&mut self, additional: usize) {
        self.descriptors.reserve(additional);
        self.lookup.reserve(additional);
        self.block_of.reserve(additional);
        self.wet.reserve(additional);
        self.replaceable.reserve(additional);
    }

    /// Intern (or look up) a block name without properties, returning its block ID.
    pub(crate) fn intern_block_name(&mut self, name: &str) -> Result<u16, StateError> {
        if let Some(&block) = self.block_lookup.get(name) {
            return Ok(block);
        }
        let block =
            u16::try_from(self.block_lookup.len()).map_err(|_| StateError::TooManyStates)?;
        self.block_lookup.insert(Arc::from(name), block);
        Ok(block)
    }

    /// Intern a pre-allocated descriptor whose block ID is already known.
    #[inline]
    pub(crate) fn intern_arc_with_block(
        &mut self,
        descriptor: Arc<str>,
        block: u16,
    ) -> Result<StateId, StateError> {
        if let Some(&id) = self.lookup.get(descriptor.as_ref()) {
            return Ok(id);
        }
        let next = u16::try_from(self.descriptors.len()).map_err(|_| StateError::TooManyStates)?;
        let id = StateId(next);
        let is_wet = descriptor_is_wet(descriptor.as_ref());
        self.replaceable.push(descriptor_is_replaceable(descriptor.as_ref()));
        self.descriptors.push(Arc::clone(&descriptor));
        self.lookup.insert(descriptor, id);
        self.block_of.push(block);
        self.wet.push(is_wet);
        if is_wet {
            self.any_wet = true;
        }
        Ok(id)
    }

    /// Borrow all interned descriptors in StateId order without cloning `Arc`s.
    #[inline]
    pub(crate) fn descriptors_slice(&self) -> &[Arc<str>] {
        &self.descriptors
    }

    /// The id for `descriptor`, interning it if new.
    pub fn intern(&mut self, descriptor: &str) -> Result<StateId, StateError> {
        if let Some(&id) = self.lookup.get(descriptor) {
            return Ok(id);
        }
        let next = u16::try_from(self.descriptors.len()).map_err(|_| StateError::TooManyStates)?;
        let id = StateId(next);
        let owned: Arc<str> = Arc::from(descriptor);
        self.descriptors.push(Arc::clone(&owned));
        self.lookup.insert(owned, id);
        let name = descriptor.split('[').next().unwrap_or(descriptor);
        let block = match self.block_lookup.get(name) {
            Some(block) => *block,
            None => {
                let block = u16::try_from(self.block_lookup.len())
                    .map_err(|_| StateError::TooManyStates)?;
                self.block_lookup.insert(Arc::from(name), block);
                block
            }
        };
        self.block_of.push(block);
        let is_wet = descriptor_is_wet(descriptor);
        self.replaceable.push(descriptor_is_replaceable(descriptor));
        self.wet.push(is_wet);
        if is_wet {
            self.any_wet = true;
        }
        Ok(id)
    }

    /// Whether any interned state is water, bubble column, or `waterlogged=true`.
    #[inline(always)]
    pub(crate) fn has_any_wet(&self) -> bool {
        self.any_wet
    }

    /// Whether another block can take this one's place.
    #[inline]
    pub(crate) fn is_replaceable(&self, state: StateId) -> bool {
        self.replaceable.get(state.raw() as usize).copied().unwrap_or(false)
    }

    /// O(1) precomputed wetness check for falling blocks.
    #[inline(always)]
    pub(crate) fn is_wet(&self, state: StateId) -> bool {
        self.wet.get(state.raw() as usize).copied().unwrap_or(false)
    }

    /// The block `state` belongs to, ignoring its properties.
    #[inline]
    pub fn block_of(&self, state: StateId) -> u16 {
        self.block_of
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(0)
    }

    /// The block `state` belongs to, or `None` if `state` is not interned.
    #[inline]
    pub(crate) fn block_of_opt(&self, state: StateId) -> Option<u16> {
        self.block_of.get(state.raw() as usize).copied()
    }

    /// Whether two states are the same **block** — `BlockState.is(Block)`.
    #[inline]
    pub fn same_block(&self, a: StateId, b: StateId) -> bool {
        self.block_of(a) == self.block_of(b)
    }

    /// The id for `descriptor` if already interned.
    #[inline]
    pub fn get(&self, descriptor: &str) -> Option<StateId> {
        self.lookup.get(descriptor).copied()
    }

    /// The descriptor an id refers to.
    #[inline]
    pub fn descriptor(&self, id: StateId) -> Option<&str> {
        self.descriptors.get(id.0 as usize).map(AsRef::as_ref)
    }

    /// Cheap ref-counted handle to the descriptor an id refers to.
    #[inline]
    pub(crate) fn descriptor_arc(&self, id: StateId) -> Option<Arc<str>> {
        self.descriptors.get(id.0 as usize).map(Arc::clone)
    }

    /// How many distinct states are interned, air included.
    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    /// Whether the registry holds nothing but air.
    pub fn is_empty(&self) -> bool {
        self.descriptors.len() <= 1
    }
}

impl Default for StateRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn air_is_zero_in_a_fresh_registry() {
        // A zeroed buffer has to be a valid empty world; that only holds if air
        // is genuinely id 0.
        let registry = StateRegistry::new();
        assert_eq!(StateId::AIR.raw(), 0);
        assert_eq!(registry.descriptor(StateId::AIR), Some("minecraft:air"));
    }

    #[test]
    fn interning_is_stable_and_reversible() {
        let mut registry = StateRegistry::new();
        let wire = registry.intern("minecraft:redstone_wire[power=0]").unwrap();
        let again = registry.intern("minecraft:redstone_wire[power=0]").unwrap();
        assert_eq!(wire, again, "same descriptor must intern to the same id");
        assert_eq!(
            registry.descriptor(wire),
            Some("minecraft:redstone_wire[power=0]")
        );
        assert_eq!(registry.len(), 2);
    }

    #[test]
    fn states_differing_only_in_properties_are_distinct() {
        // Powered and unpowered are different blocks to the tick loop; collapsing
        // them would silently break every gate.
        let mut registry = StateRegistry::new();
        let off = registry.intern("minecraft:redstone_wire[power=0]").unwrap();
        let on = registry
            .intern("minecraft:redstone_wire[power=15]")
            .unwrap();
        assert_ne!(off, on);
    }

    #[test]
    fn unknown_descriptors_and_ids_return_none() {
        let registry = StateRegistry::new();
        assert_eq!(registry.get("minecraft:stone"), None);
        assert_eq!(registry.descriptor(StateId(999)), None);
    }

    #[test]
    fn a_fresh_registry_reports_empty() {
        let mut registry = StateRegistry::new();
        assert!(registry.is_empty());
        registry.intern("minecraft:stone").unwrap();
        assert!(!registry.is_empty());
    }
}

/// A set of block states, indexed rather than searched.
///
/// The rules table classifies states a dozen ways — conductor, full cube,
/// comparator, slime, immovable — and the redstone hot path asks those
/// questions per neighbour, per block, per tick. Held as `Vec<StateId>` and
/// answered with `contains`, each question was a linear scan of every state
/// wearing that label; a wire-and-comparator build made construction alone
/// take 88 ms where a larger piston build took 2.7 ms.
///
/// `StateId` is a dense `u16`, so a bitset answers the same question by
/// indexing. `push` and `contains` keep the shapes `Vec` had, which is what
/// makes the swap a type change rather than a rewrite.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StateSet {
    bits: Vec<u64>,
}

impl StateSet {
    /// Add `state` to the set.
    pub fn insert(&mut self, state: StateId) {
        let index = state.0 as usize;
        let word = index / 64;
        if word >= self.bits.len() {
            self.bits.resize(word + 1, 0);
        }
        self.bits[word] |= 1u64 << (index % 64);
    }

    /// Alias for [`StateSet::insert`], so `Vec::push` call sites still read.
    pub fn push(&mut self, state: StateId) {
        self.insert(state);
    }

    /// Whether `state` is in the set.
    #[inline]
    pub fn contains(&self, state: &StateId) -> bool {
        let index = state.0 as usize;
        self.bits
            .get(index / 64)
            .is_some_and(|w| (w >> (index % 64)) & 1 == 1)
    }

    /// Whether nothing is in the set.
    pub fn is_empty(&self) -> bool {
        self.bits.iter().all(|w| *w == 0)
    }
}

impl FromIterator<StateId> for StateSet {
    fn from_iter<I: IntoIterator<Item = StateId>>(iter: I) -> Self {
        let mut set = Self::default();
        for state in iter {
            set.insert(state);
        }
        set
    }
}

/// Sparse-preserving immutable-rule lookup indexed by a bounded registry ID.
#[derive(Debug, Clone)]
pub(crate) struct StateTable<T> {
    values: Vec<Option<T>>,
}

impl<T> Default for StateTable<T> {
    fn default() -> Self { Self { values: Vec::new() } }
}

impl<T> StateTable<T> {
    pub(crate) fn insert(&mut self, id: StateId, value: T) -> Option<T> {
        let index = id.0 as usize;
        if index >= self.values.len() {
            self.values.resize_with(index + 1, || None);
        }
        self.values[index].replace(value)
    }
    #[inline]
    pub(crate) fn get(&self, id: &StateId) -> Option<&T> {
        self.values.get(id.0 as usize).and_then(Option::as_ref)
    }
    #[inline]
    pub(crate) fn contains_key(&self, id: &StateId) -> bool {
        self.get(id).is_some()
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;
    #[test]
    fn sparse_zero_overwrite_and_clone() {
        let mut table = StateTable::default();
        assert_eq!(table.get(&StateId(8)), None);
        assert_eq!(table.insert(StateId(u16::MAX), 0), None);
        assert_eq!(table.get(&StateId(u16::MAX)), Some(&0));
        assert_eq!(table.get(&StateId(8)), None);
        assert_eq!(table.insert(StateId(8), 12), None);
        let copy = table.clone();
        assert_eq!(table.insert(StateId(8), 0), Some(12));
        assert_eq!(copy.get(&StateId(8)), Some(&12));
        assert_eq!(table.get(&StateId(8)), Some(&0));
        struct NoDefault;
        let _: StateTable<NoDefault> = StateTable::default();
        let mut flags = StateTable::default();
        flags.insert(StateId(2), false);
        assert_eq!(flags.get(&StateId(2)), Some(&false));
        assert_eq!(flags.get(&StateId(1)), None);
    }
}
