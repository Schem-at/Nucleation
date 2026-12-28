//! V5125 (26.4 snapshot) — default sound fields in `minecraft:consumable` and
//! `minecraft:equippable` item data components.
//!
//! Ports Mojang's 26.4 `net.minecraft.util.datafix.fixes.DefaultComponentSoundRemainderFix`
//! (registered at schema 5125 in `net.minecraft.util.datafix.DataFixers`):
//! - `minecraft:consumable`: inserts `sound: "minecraft:entity.generic.eat"` if absent.
//! - `minecraft:equippable`: inserts `equip_sound: "minecraft:item.armor.equip_generic"`
//!   and `shearing_sound: "minecraft:item.shears.snip"` if absent.
//!
//! Reverse (bucket A, lossless): strips those exact default fields when present.
//!
//! VERSION = 5125 (Mojang schema id).

use crate::nbt::NbtMap;

use super::super::registry::RegistryBuilder;
use super::super::types::MapExt;

const VERSION: i32 = 5125;

const DEFAULT_CONSUME_SOUND: &str = "minecraft:entity.generic.eat";
const DEFAULT_EQUIP_SOUND: &str = "minecraft:item.armor.equip_generic";
const DEFAULT_SHEARING_SOUND: &str = "minecraft:item.shears.snip";

fn set_if_absent(map: &mut NbtMap, key: &str, value: &str) {
    if !map.has_key(key) {
        map.set_string(key, value);
    }
}

fn remove_if_default(map: &mut NbtMap, key: &str, default_val: &str) {
    if map.get_string(key) == Some(default_val) {
        map.remove(key);
    }
}

fn forward(data: &mut NbtMap) {
    let Some(components) = data.get_map_mut("components") else {
        return;
    };
    if let Some(consumable) = components.get_map_mut("minecraft:consumable") {
        set_if_absent(consumable, "sound", DEFAULT_CONSUME_SOUND);
    }
    if let Some(equippable) = components.get_map_mut("minecraft:equippable") {
        set_if_absent(equippable, "equip_sound", DEFAULT_EQUIP_SOUND);
        set_if_absent(equippable, "shearing_sound", DEFAULT_SHEARING_SOUND);
    }
}

fn reverse(data: &mut NbtMap) {
    let Some(components) = data.get_map_mut("components") else {
        return;
    };
    if let Some(consumable) = components.get_map_mut("minecraft:consumable") {
        remove_if_default(consumable, "sound", DEFAULT_CONSUME_SOUND);
    }
    if let Some(equippable) = components.get_map_mut("minecraft:equippable") {
        remove_if_default(equippable, "equip_sound", DEFAULT_EQUIP_SOUND);
        remove_if_default(equippable, "shearing_sound", DEFAULT_SHEARING_SOUND);
    }
}

pub fn register(reg: &mut RegistryBuilder) {
    reg.item_stack.add_structure_converter(
        VERSION,
        0,
        Box::new(|data: &mut NbtMap, _from, _to| {
            forward(data);
        }),
    );
    reg.item_stack.add_reverse_converter(
        VERSION,
        0,
        Box::new(|data: &mut NbtMap, _from, _to| {
            reverse(data);
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataconverter::{convert_item_stack, convert_item_stack_reverse};

    #[test]
    fn default_component_sounds_populated_and_reversed() {
        let mut consumable = NbtMap::new();
        consumable.set_f32("consume_seconds", 1.6);
        let mut equippable = NbtMap::new();
        equippable.set_string("slot", "head");
        let mut components = NbtMap::new();
        components.set_map("minecraft:consumable", consumable);
        components.set_map("minecraft:equippable", equippable);
        let mut item = NbtMap::new();
        item.set_string("id", "minecraft:apple");
        item.set_i32("count", 1);
        item.set_map("components", components);

        convert_item_stack(&mut item, VERSION - 1, VERSION);
        let comps = item.get_map("components").unwrap();
        assert_eq!(
            comps.get_map("minecraft:consumable").unwrap().get_string("sound"),
            Some(DEFAULT_CONSUME_SOUND)
        );
        let eq = comps.get_map("minecraft:equippable").unwrap();
        assert_eq!(eq.get_string("equip_sound"), Some(DEFAULT_EQUIP_SOUND));
        assert_eq!(eq.get_string("shearing_sound"), Some(DEFAULT_SHEARING_SOUND));

        let report = convert_item_stack_reverse(&mut item, VERSION, VERSION - 1);
        assert!(report.is_empty());
        let comps = item.get_map("components").unwrap();
        assert!(comps.get_map("minecraft:consumable").unwrap().get_string("sound").is_none());
        let eq = comps.get_map("minecraft:equippable").unwrap();
        assert!(eq.get_string("equip_sound").is_none());
        assert!(eq.get_string("shearing_sound").is_none());
    }

    #[test]
    fn custom_component_sounds_are_preserved() {
        let mut consumable = NbtMap::new();
        consumable.set_string("sound", "minecraft:entity.generic.drink");
        let mut components = NbtMap::new();
        components.set_map("minecraft:consumable", consumable);
        let mut item = NbtMap::new();
        item.set_string("id", "minecraft:potion");
        item.set_i32("count", 1);
        item.set_map("components", components);

        convert_item_stack(&mut item, VERSION - 1, VERSION);
        assert_eq!(
            item.get_map("components")
                .unwrap()
                .get_map("minecraft:consumable")
                .unwrap()
                .get_string("sound"),
            Some("minecraft:entity.generic.drink")
        );
    }
}
