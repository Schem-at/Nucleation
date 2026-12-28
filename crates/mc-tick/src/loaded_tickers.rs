//! Block entity order after 1.21 loads a saved chunk. Ticking in placement
//! order can put a pulling hopper before the one feeding its intermediate cart.
use super::{Pos, Simulation};
use std::collections::{BTreeMap, HashMap};

fn insert(table: &mut [Option<Pos>], p: Pos, hash: u32) {
    // fastutil HashCommon.mix(int), then linear probing.
    let h = hash.wrapping_mul(0x9e37_79b9);
    let mut slot = ((h ^ (h >> 16)) as usize) & (table.len() - 1);
    while table[slot].is_some() {
        slot = (slot + 1) & (table.len() - 1);
    }
    table[slot] = Some(p);
}

fn ticker_order(
    tickers: &mut [Pos],
    block_entities: &[Pos],
    origin: Pos,
    retrogen_pending_map: bool,
) {
    let absolute = |p: Pos| {
        Pos::new(
            p.x.wrapping_add(origin.x),
            p.y.wrapping_add(origin.y),
            p.z.wrapping_add(origin.z),
        )
    };
    let hash = |p| {
        let Pos { x, y, z } = absolute(p);
        y.wrapping_add(z.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(x) as u32
    };
    let mut chunks = BTreeMap::<_, Vec<_>>::new();
    for &p in block_entities {
        let Pos { x, z, .. } = absolute(p);
        chunks.entry((x >> 4, z >> 4)).or_default().push(p);
    }
    let mut order = HashMap::new();
    for positions in chunks.values_mut() {
        // ChunkAccess.getBlockEntitiesPos saves a Java HashSet. For same-bucket
        // ties, a crop can only supply the order in its own block list.
        let mask = (positions.len() * 4)
            .div_ceil(3)
            .next_power_of_two()
            .max(16)
            - 1;
        positions.sort_by_key(|&p| {
            let h = hash(p);
            (h ^ (h >> 16)) as usize & mask
        });
        if retrogen_pending_map {
            // MC 26.4+ (`MoveNoiseBiomesFix`, v5116): upgrading a pre-26.4 chunk
            // routes it through `ProtoChunk` -> `pendingBlockEntities` (`HashMap`),
            // and `LevelChunk.postProcessGeneration` promotes tickers in that
            // `HashMap` bucket order.
            for &p in positions.iter() {
                order.insert(p, order.len());
            }
            continue;
        }
        // ChunkAccess.blockEntities is an Object2ObjectOpenHashMap. When
        // growing it reinserts entries from the end of the old table.
        let mut table = vec![None; 32];
        for (i, &p) in positions.iter().enumerate() {
            insert(&mut table, p, hash(p));
            if i == table.len() * 3 / 4 {
                let mut larger = vec![None; table.len() * 2];
                for p in table.into_iter().rev().flatten() {
                    insert(&mut larger, p, hash(p));
                }
                table = larger;
            }
        }
        // LevelChunk.registerAllBlockEntitiesAfterLevelLoad iterates values().
        for p in table.into_iter().rev().flatten() {
            order.insert(p, order.len());
        }
    }
    tickers.sort_by_key(|p| order.get(p).copied().unwrap_or(usize::MAX));
}

impl Simulation {
    /// Restore the saved-chunk ticker order for a measured in-world load.
    /// The order across chunks uses increasing chunk
    /// coordinates because a schematic does not retain chunk load timings.
    pub fn order_loaded_tickers(&mut self, structure: &crate::structure::Structure, origin: Pos) {
        if matches!(structure.data_version, Some(3953..)) && self.tickers.len() > 1 {
            let retrogen_pending_map = matches!(structure.data_version, Some(..5116))
                && matches!(self.data_version, Some(5116..));
            ticker_order(
                &mut self.tickers,
                &structure.block_entities,
                origin,
                retrogen_pending_map,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickers_use_world_hashes_and_all_block_entities_including_non_tickers() {
        let a = Pos::new(1, 12, 17);
        let b = Pos::new(1, 10, 16);
        let mut positions = vec![a, b];
        let mut tickers = [a, b];
        let origin = Pos::new(-230, 99, -101);
        ticker_order(&mut tickers, &positions, origin, false);
        assert_eq!(tickers, [b, a]); // small chunk, mixed buckets 16 and 8
        positions.extend((0..50).map(|y| Pos::new(1, y, 10)));
        ticker_order(&mut tickers, &positions, origin, false);
        assert_eq!(tickers, [a, b]); // 128 slots, buckets 104 and 80
    }
}
