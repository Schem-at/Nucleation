//! Resolve placement items using the registered state, before combining totals.

use super::{get_block, get_item, placement_rules, BlockFacts};
use crate::BlockState;

/// An actual item cost for one cell, with state properties applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlacementItem {
    pub item: &'static str,
    pub count: u32,
    pub stack_size: u32,
}

/// A representative block for an item, including items such as redstone
/// dust whose block has a different name. Pure inventory items have none.
pub fn block_for_item(item: &str) -> Option<&'static BlockFacts> {
    get_block(get_item(item)?.block_id?)
}

/// Resolve the items needed for one placed block. Derived parts, upper
/// halves and unknown IDs yield no items. Use `placement_rules` to tell
/// unknown IDs apart from registered blocks with zero cost.
pub fn placement_items(state: &BlockState) -> Vec<PlacementItem> {
    placement_rules(state.get_name())
        .unwrap_or_default()
        .iter()
        .filter_map(|rule| {
            let count = rule
                .item_count
                .resolve(|key| state.get_property(key).map(|v| v.as_str()));
            (count > 0).then_some(PlacementItem {
                item: rule.item,
                count,
                stack_size: rule.stack_size,
            })
        })
        .collect()
}
