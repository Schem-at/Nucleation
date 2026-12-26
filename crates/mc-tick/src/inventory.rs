//! Container inventories — the state a comparator reads and a hopper moves.
//!
//! Vanilla keeps these in block entities. The engine keeps them beside the
//! world (like comparator output memory), keyed by position, because block
//! *states* cannot express "27 slots holding 40 redstone".
//!
//! # The analog signal, from bytecode
//!
//! `AbstractContainerMenu.getRedstoneSignalFromContainer`:
//!
//! ```text
//! fullness = Σ over occupied slots (count / maxStackSize) / containerSize
//! signal   = Mth.lerpDiscrete(fullness, 0, 15)
//!          = floor(fullness * 14) + (fullness > 0 ? 1 : 0)
//! ```
//!
//! So any item at all produces at least 1, and only a completely full
//! container reaches 15.
//!
//! # Known simplification
//!
//! `maxStackSize` is per-item data the engine does not carry; everything is
//! treated as stacking to 64. Conformance structures must therefore use
//! 64-stackable items (redstone, stone, ...). When a 16- or 1-stack item
//! matters, the fix is a real max-stack table, not a guess.

/// One occupied slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStack {
    /// Which slot it sits in.
    pub slot: u8,
    /// The item's identifier, e.g. `minecraft:redstone`.
    pub id: String,
    /// How many.
    pub count: u8,
    /// Container contents carried *by the item* — a shulker box in a
    /// dispenser keeps its slots (vanilla's `minecraft:container` component).
    /// `None` for ordinary items.
    pub contents: Option<Vec<ItemStack>>,
}

/// A container's contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    /// Total slot count — a barrel has 27, a hopper 5.
    pub slots: u32,
    /// The occupied slots.
    pub stacks: Vec<ItemStack>,
    /// Slots that reject insertion.
    ///
    /// Vanilla's crafter stores this as its `disabled_slots` int array. A
    /// disabled empty slot is deliberately distinct from an occupied one: it
    /// contributes one to the crafter's comparator signal, but there is no item
    /// for a hopper underneath to extract.
    ///
    /// A lectern or chiseled bookshelf has no such slots and keeps its
    /// comparator signal here instead; see [`Inventory::kept_signal`].
    pub blocked_slots: u16,
}

/// Slots of a chiseled bookshelf; no other container has six.
pub(crate) const SHELF_SLOTS: u32 = 6;

/// Vanilla default `maxStackSize` for items that do not stack to 64.
///
/// Redstone ROMs, signal-strength barrels, and furnace/hopper timers rely on
/// 16-stack items (`snowball`, `egg`, `ender_pearl`, signs, banners, buckets)
/// and 1-stack items (`wooden_shovel`, tools, armor, shulker boxes, minecarts,
/// potions, books, cake) producing higher comparator fullness per item.
pub fn max_stack_size(id: &str) -> u8 {
    let bare = id.strip_prefix("minecraft:").unwrap_or(id);
    match bare {
        // 16-stackable items
        "snowball" | "egg" | "blue_egg" | "brown_egg" | "ender_pearl" | "bucket"
        | "honey_bottle" | "armor_stand" | "written_book" => 16,
        s if s.ends_with("_sign")
            || s.ends_with("_hanging_sign")
            || s.ends_with("_banner") =>
        {
            16
        }
        // 1-stackable items
        "wooden_shovel" | "stone_shovel" | "iron_shovel" | "golden_shovel" | "diamond_shovel"
        | "netherite_shovel" | "wooden_pickaxe" | "stone_pickaxe" | "iron_pickaxe"
        | "golden_pickaxe" | "diamond_pickaxe" | "netherite_pickaxe" | "wooden_axe"
        | "stone_axe" | "iron_axe" | "golden_axe" | "diamond_axe" | "netherite_axe"
        | "wooden_sword" | "stone_sword" | "iron_sword" | "golden_sword" | "diamond_sword"
        | "netherite_sword" | "wooden_hoe" | "stone_hoe" | "iron_hoe" | "golden_hoe"
        | "diamond_hoe" | "netherite_hoe" | "bow" | "crossbow" | "fishing_rod" | "shears"
        | "flint_and_steel" | "shield" | "trident" | "elytra" | "totem_of_undying" | "mace"
        | "brush" | "spyglass" | "goat_horn" | "carrot_on_a_stick"
        | "warped_fungus_on_a_stick" | "water_bucket" | "lava_bucket" | "milk_bucket"
        | "powder_snow_bucket" | "axolotl_bucket" | "cod_bucket" | "pufferfish_bucket"
        | "salmon_bucket" | "tadpole_bucket" | "tropical_fish_bucket" | "minecart"
        | "chest_minecart" | "furnace_minecart" | "hopper_minecart" | "tnt_minecart"
        | "command_block_minecart" | "saddle" | "writable_book" | "enchanted_book"
        | "knowledge_book" | "potion" | "splash_potion" | "lingering_potion"
        | "mushroom_stew" | "rabbit_stew" | "beetroot_soup" | "suspicious_stew" | "cake"
        | "shulker_box" | "bundle" | "wolf_armor" => 1,
        s if s.ends_with("_shulker_box")
            || s.ends_with("_bundle")
            || s.ends_with("_bed")
            || s.ends_with("_boat")
            || s.ends_with("_raft")
            || s.ends_with("_chest_boat")
            || s.ends_with("_chest_raft")
            || s.ends_with("_helmet")
            || s.ends_with("_chestplate")
            || s.ends_with("_leggings")
            || s.ends_with("_boots")
            || s.ends_with("_horse_armor")
            || s.starts_with("music_disc_") =>
        {
            1
        }
        _ => 64,
    }
}

impl Inventory {
    /// An empty container with `slots` slots.
    pub fn empty(slots: u32) -> Self {
        Self {
            slots,
            stacks: Vec::new(),
            blocked_slots: 0,
        }
    }

    /// Whether nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.stacks.iter().all(|stack| stack.count == 0)
    }

    /// The comparator signal this container produces, 0-15, using its own
    /// stored slot count. Prefer [`analog_signal_in`](Self::analog_signal_in)
    /// with the block's authoritative count where one is known: an inventory
    /// materialised by a runtime insertion (a hopper pushing into a container
    /// the save left empty) carries `slots: 0`, and trusting that read every
    /// such container as permanently empty.
    pub fn analog_signal(&self) -> u8 {
        self.analog_signal_in(self.slots)
    }

    /// The comparator signal at an authoritative container size.
    pub fn analog_signal_in(&self, slots: u32) -> u8 {
        analog_from(self.fullness_sum(), slots)
    }

    /// The sum of per-stack fullness fractions — the numerator of
    /// `AbstractContainerMenu.getRedstoneSignalFromContainer`, before dividing
    /// by the container size. Summable across a double chest's halves.
    pub fn fullness_sum(&self) -> f32 {
        self.stacks
            .iter()
            .map(|stack| f32::from(stack.count) / f32::from(max_stack_size(&stack.id)))
            .sum()
    }

    /// Whether external insertion is forbidden for `slot`.
    pub fn slot_blocked(&self, slot: u8) -> bool {
        slot < 16 && self.slots != SHELF_SLOTS && self.blocked_slots & (1 << slot) != 0
    }

    /// The signal of a block that remembers more than its slots: how far a
    /// lectern's book is open, or which slot of a chiseled bookshelf was
    /// touched last (1 to 6, 0 for none).
    pub fn kept_signal(&self) -> u8 {
        self.blocked_slots.min(15) as u8
    }

    /// `CrafterBlockEntity.getRedstoneSignal`: one strength for each occupied
    /// or disabled slot, over the crafter's fixed nine slots.
    pub fn crafter_signal(&self) -> u8 {
        (0u8..9)
            .filter(|slot| {
                self.slot_blocked(*slot)
                    || self
                        .stacks
                        .iter()
                        .any(|stack| stack.slot == *slot && stack.count > 0)
            })
            .count() as u8
    }
}

/// The comparator signal for a total fullness over `slots` slots — the
/// stepping half of `getRedstoneSignalFromContainer`, shared by single
/// containers and combined double-chest reads.
pub fn analog_from(fullness_sum: f32, slots: u32) -> u8 {
    if slots == 0 {
        return 0;
    }
    let fullness = fullness_sum / slots as f32;
    let stepped = (fullness * 14.0).floor() as u8;
    stepped + u8::from(fullness > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn barrel(stacks: Vec<(u8, u8)>) -> Inventory {
        Inventory {
            slots: 27,
            stacks: stacks
                .into_iter()
                .map(|(slot, count)| ItemStack {
                    slot,
                    id: "minecraft:redstone".to_string(),
                    contents: None,
                    count,
                })
                .collect(),
            blocked_slots: 0,
        }
    }

    #[test]
    fn an_empty_container_reads_zero() {
        assert_eq!(barrel(vec![]).analog_signal(), 0);
    }

    #[test]
    fn a_single_item_already_reads_one() {
        // The `fullness > 0` term: any content at all lifts the floor to 1.
        assert_eq!(barrel(vec![(0, 1)]).analog_signal(), 1);
    }

    #[test]
    fn a_full_container_reads_fifteen() {
        let full: Vec<(u8, u8)> = (0..27).map(|slot| (slot, 64)).collect();
        assert_eq!(barrel(full).analog_signal(), 15);
    }

    #[test]
    fn the_formula_steps_where_vanillas_does() {
        // Three full stacks in a barrel: fullness 3/27, * 14 = 1.55 -> 1, +1 = 2.
        assert_eq!(barrel(vec![(0, 64), (1, 64), (2, 64)]).analog_signal(), 2);
        // Fourteen full stacks: 14/27 * 14 = 7.26 -> 7, +1 = 8.
        let fourteen: Vec<(u8, u8)> = (0..14).map(|slot| (slot, 64)).collect();
        assert_eq!(barrel(fourteen).analog_signal(), 8);
    }

    #[test]
    fn a_crafter_counts_disabled_and_occupied_slots_once_each() {
        let mut crafter = Inventory::empty(9);
        crafter.blocked_slots = 1;
        assert_eq!(crafter.crafter_signal(), 1);

        crafter.stacks.push(ItemStack {
            slot: 1,
            id: "minecraft:stone".to_string(),
            count: 1,
            contents: None,
        });
        assert_eq!(crafter.crafter_signal(), 2);

        // Invalid save data cannot make the same slot contribute twice.
        crafter.stacks.push(ItemStack {
            slot: 0,
            id: "minecraft:stone".to_string(),
            count: 1,
            contents: None,
        });
        assert_eq!(crafter.crafter_signal(), 2);
    }
}

/// Container contents by position — the map the simulation owns.
pub type InventoryMap =
    std::collections::HashMap<crate::pos::Pos, Inventory, crate::pos::PosBuildHasher>;
