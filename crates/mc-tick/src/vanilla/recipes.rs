//! Crafting, smelting and fuel lookups over `recipes.txt`.
//!
//! The table holds every crafting recipe made of a single kind of item. Not in
//! it: recipes mixing items, and ones that hand a container back (a honey
//! bottle leaves its glass bottle).

use std::collections::HashMap;
use std::sync::OnceLock;

/// What a smelting recipe makes, and which faster furnaces accept it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Smelt {
    pub result: &'static str,
    blast: bool,
    smoke: bool,
}

#[derive(Default)]
struct Recipes {
    /// By shape, then item. Rows are read from the top left, `1` for filled.
    craft: HashMap<(&'static str, &'static str), (&'static str, u8)>,
    smelt: HashMap<&'static str, Smelt>,
    fuel: HashMap<&'static str, i32>,
}

fn recipes() -> &'static Recipes {
    static TABLE: OnceLock<Recipes> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Recipes::default();
        for line in include_str!("recipes.txt").lines() {
            let words: Vec<&'static str> = line.split(' ').collect();
            match words[..] {
                ["craft", shape, item, result, count] => {
                    let count = count.parse().expect("a count");
                    table.craft.insert((shape, item), (result, count));
                }
                ["smelt", item, result, ref also @ ..] => {
                    let (blast, smoke) = (also.contains(&"blast"), also.contains(&"smoke"));
                    table.smelt.insert(item, Smelt { result, blast, smoke });
                }
                ["fuel", item, ticks] => {
                    table.fuel.insert(item, ticks.parse().expect("burn ticks"));
                }
                _ => {}
            }
        }
        table
    })
}

fn bare(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// The result of crafting `grid`, if a known recipe matches it.
pub(crate) fn craft(grid: &[Option<&str>; 9]) -> Option<(String, u8)> {
    let item = bare(grid.iter().flatten().next()?);
    if grid.iter().flatten().any(|other| bare(other) != item) {
        return None;
    }
    // Trim to the filled rows and columns: a small recipe fits anywhere.
    let filled = |row: usize, column: usize| grid[row * 3 + column].is_some();
    let rows: Vec<usize> = (0..3).filter(|&r| (0..3).any(|c| filled(r, c))).collect();
    let columns: Vec<usize> = (0..3).filter(|&c| (0..3).any(|r| filled(r, c))).collect();
    let shape: Vec<String> = (rows[0]..=*rows.last()?)
        .map(|r| {
            (columns[0]..=columns[columns.len() - 1])
                .map(|c| if filled(r, c) { '1' } else { '0' })
                .collect()
        })
        .collect();
    let named = |shape: &str| recipes().craft.get(&(shape, item)).copied();
    let count = grid.iter().flatten().count();
    let (result, count) = named(&shape.join("/")).or_else(|| named(&format!("x{count}")))?;
    Some((format!("minecraft:{result}"), count))
}

/// What `furnace` (a block name) makes of `item`, and in how many ticks.
pub(crate) fn smelt(furnace: &str, item: &str) -> Option<(&'static str, i32)> {
    let recipe = recipes().smelt.get(bare(item))?;
    match bare(furnace) {
        "blast_furnace" => recipe.blast.then_some((recipe.result, 100)),
        "smoker" => recipe.smoke.then_some((recipe.result, 100)),
        _ => Some((recipe.result, 200)),
    }
}

/// How long `item` burns in a plain furnace; the faster ones burn it twice as
/// fast.
pub(crate) fn fuel_ticks(item: &str) -> Option<i32> {
    recipes().fuel.get(bare(item)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(items: [(usize, &str); 2]) -> Option<(String, u8)> {
        let mut grid = [None; 9];
        for (slot, item) in items {
            grid[slot] = Some(item);
        }
        craft(&grid)
    }

    #[test]
    fn a_shape_fits_anywhere_in_the_grid_but_only_that_way_up() {
        let planks = "minecraft:oak_planks";
        let sticks = Some(("minecraft:stick".to_string(), 4));
        assert_eq!(made([(0, planks), (3, planks)]), sticks);
        assert_eq!(made([(5, planks), (8, planks)]), sticks);
        let plate = Some(("minecraft:oak_pressure_plate".to_string(), 1));
        assert_eq!(made([(4, planks), (5, planks)]), plate);
        assert_eq!(made([(0, planks), (4, planks)]), None);
        assert_eq!(made([(0, planks), (3, "minecraft:stone")]), None);
    }

    #[test]
    fn each_furnace_knows_its_own_recipes() {
        assert_eq!(smelt("minecraft:furnace", "minecraft:sand"), Some(("glass", 200)));
        assert_eq!(smelt("minecraft:blast_furnace", "minecraft:sand"), None);
        assert_eq!(
            smelt("minecraft:blast_furnace", "minecraft:raw_iron"),
            Some(("iron_ingot", 100))
        );
        assert_eq!(smelt("minecraft:smoker", "minecraft:beef"), Some(("cooked_beef", 100)));
        assert_eq!(fuel_ticks("minecraft:coal"), Some(1600));
        assert_eq!(fuel_ticks("minecraft:crimson_planks"), None);
    }
}
