//! Placement materials for the visible region stack.

use super::{block_for_item, placement_items, BlockFacts};
use crate::{BoundingBox, Region, UniversalSchematic};
use std::collections::HashMap;

/// One placement item, summed across all states and visible regions.
#[derive(Debug, Clone, Copy)]
pub struct MaterialCount {
    /// Namespaced vanilla item ID.
    pub item: &'static str,
    /// Total items required to place the blocks.
    pub count: u64,
    /// Maximum items in one stack.
    pub stack_size: u32,
    /// Occupied stacks, including a partially filled stack.
    pub stacks: u64,
    /// Representative block for this item, if available (e.g. redstone wire for dust).
    pub facts: Option<&'static BlockFacts>,
}

/// Count placement items in the build as read by [`UniversalSchematic::get_block`].
/// Inventory contents and entities are outside the placement list. Results are
/// ordered by descending item count, then ascending item ID.
///
/// Each region's palette is interpreted separately. Only occupied palette
/// entries are resolved, so repeated states incur one placement lookup per
/// region. The space between distant regions is never materialized or scanned.
pub fn materials(schematic: &UniversalSchematic) -> Vec<MaterialCount> {
    let mut totals = HashMap::new();
    let mut claimed = Vec::<BoundingBox>::new();

    // Default first, then named regions in lexical order. Internal air in a
    // higher layer masks lower blocks too. Allocation padding does not.
    for name in schematic.get_region_names() {
        let Some(region) = schematic.get_region(&name) else {
            continue;
        };
        let Some(bounds) = region.get_tight_bounds() else {
            continue;
        };
        let mut masks: Vec<_> = claimed
            .iter()
            .filter_map(|b| b.intersection(&bounds))
            .collect();
        if masks.contains(&bounds) {
            continue;
        }
        masks.sort_unstable_by_key(|b| b.min.0);
        let counts = visible_counts(region, &bounds, &masks);
        claimed.push(bounds);

        for (state, cells) in region.palette.iter().zip(counts) {
            if cells == 0 {
                continue;
            }
            for part in placement_items(state) {
                let row = totals.entry(part.item).or_insert_with(|| MaterialCount {
                    item: part.item,
                    count: 0,
                    stack_size: part.stack_size,
                    stacks: 0,
                    facts: block_for_item(part.item),
                });
                row.count += cells * u64::from(part.count);
            }
        }
    }

    let mut rows: Vec<_> = totals.into_values().collect();
    for row in &mut rows {
        row.stacks = row.count.div_ceil(u64::from(row.stack_size));
    }
    rows.sort_unstable_by(|a, b| b.count.cmp(&a.count).then_with(|| a.item.cmp(b.item)));
    rows
}

/// Count only the portions of each x-row left uncovered by higher layers.
/// Masks are clipped to the tight bounds and sorted by their first x, so a
/// single advancing cursor handles overlapping masks without double counting.
fn visible_counts(region: &Region, bounds: &BoundingBox, masks: &[BoundingBox]) -> Vec<u64> {
    let mut counts = vec![0u64; region.palette_len()];
    if masks.is_empty() && bounds.max.0 != i32::MAX {
        // Stay within tight bounds even if the region was preallocated.
        // At i32::MAX the open-ended x iterator in content_cells would
        // advance beyond the coordinate range. Use the row slices below.
        for (_, index) in region.content_cells() {
            counts[index as usize] += 1;
        }
        return counts;
    }

    for (x, y, z, cells) in region.bounded_rows() {
        if y < bounds.min.1 || y > bounds.max.1 || z < bounds.min.2 || z > bounds.max.2 {
            continue;
        }
        // Half-open offsets into this segment, including at signed endpoints.
        let offset = |i: i64| (i - i64::from(x)).clamp(0, cells.len() as i64) as usize;
        let mut cursor = offset(i64::from(bounds.min.0));
        let end = offset(i64::from(bounds.max.0) + 1);
        for b in masks {
            if cursor == end {
                break;
            }
            if y < b.min.1 || y > b.max.1 || z < b.min.2 || z > b.max.2 {
                continue;
            }
            let start = offset(i64::from(b.min.0));
            if start > cursor {
                for &index in &cells[cursor..start] {
                    counts[index as usize] += 1;
                }
            }
            cursor = cursor.max(offset(i64::from(b.max.0) + 1));
        }
        for &index in &cells[cursor..end] {
            counts[index as usize] += 1;
        }
    }
    counts
}
