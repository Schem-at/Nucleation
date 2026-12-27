//! The flagship elevator of `research/slimestone-cruiser`, whole: three floors,
//! a call button on each, and a car of slime and honey with a minecart aboard.
//!
//! `flagship_elevator.slime` beside this file is a copy of the published layout,
//! kept here so that the crate builds on its own. A test holds the two equal:
//! a changed design has to be ridden in the game again.

use super::generate::Draft;
use super::slime_ir::cells;

const LAYOUT: &str = include_str!("flagship_elevator.slime");
const SIZE: [i32; 3] = [17, 27, 24];
/// Added to the layout's coordinates to make them count from the plot's corner.
const CORNER: [i32; 3] = [10, 2, 13];
/// Blocks from one floor to the next.
const PITCH: i32 = 7;
/// Ticks from one call to the next: the longest trip, and time to settle.
const TRIP: u64 = 300;
/// Every trip there is between two floors, starting from the bottom.
const TOUR: [i32; 6] = [1, 2, 0, 2, 1, 0];

/// The whole car as it stands at the bottom floor.
const CAR: [([i32; 3], &str); 15] = [
    ([10, 4, 13], "honey_block"),
    ([10, 5, 13], "honey_block"),
    ([10, 5, 14], "honey_block"),
    ([11, 4, 13], "sticky_piston[extended=false,facing=down]"),
    ([11, 5, 13], "observer[facing=up,powered=false]"),
    ([11, 5, 14], "white_concrete"),
    ([9, 5, 14], "white_concrete"),
    ([9, 5, 13], "redstone_block"),
    ([11, 2, 13], "slime_block"),
    ([11, 3, 13], "slime_block"),
    ([11, 2, 14], "slime_block"),
    ([10, 3, 13], "sticky_piston[extended=false,facing=up]"),
    ([10, 2, 13], "observer[facing=down,powered=false]"),
    ([12, 2, 14], "orange_concrete"),
    ([12, 2, 13], "redstone_block"),
];

pub fn all() -> Vec<Draft> {
    let mut plot = Draft::new(
        "flagship_elevator_multi_floor",
        "pistons",
        "Flagship elevator, every trip",
        SIZE,
    )
    .doc(
        "The whole flagship elevator: a 15-block car of slime and honey, three floors seven \
         blocks apart, and a call button on each. It is called to floors 1, 2, 0, 2, 1 and 0, \
         which is every trip there is, and stops whole at each with its minecart on the deck.",
    )
    .tags(&[
        "piston",
        "observer",
        "flying-machine",
        "elevator",
        "slimestone",
        "slime",
        "honey",
        "minecart",
    ])
    .as_authored();
    for (at, word) in cells(LAYOUT) {
        let at = std::array::from_fn(|i| at[i] + CORNER[i]);
        plot = plot.row(at, &word);
    }
    plot = plot
        .entity(
            [10.5, 5.9375, 14.0],
            r#"{id:"minecraft:minecart",OnGround:1b,Motion:[0.0d,0.0d,0.0d]}"#,
        )
        .watch_fields(&["blocks", "signals", "carts"])
        .horizon(TRIP * TOUR.len() as u64 + 10);
    let mut from = 0;
    for (trip, to) in (0..).zip(TOUR) {
        let called = trip * TRIP + 2;
        let arrived = (trip + 1) * TRIP;
        plot = plot.click([5, to * PITCH + 7, 16], &[called]);
        for ([x, y, z], state) in CAR {
            plot = plot.is(arrived, [x, y + to * PITCH, z], state);
        }
        // Nothing of it is left where it came from, and the bulbs by the doors
        // tell where it is.
        plot = plot.is(arrived, [10, from * PITCH + 5, 14], "air");
        for floor in 0..3 {
            let bulb = format!("copper_bulb[lit={}]", floor == to);
            plot = plot.is(arrived, [7, floor * PITCH + 7, 15], &bulb);
        }
        plot = plot.check(&format!(
            r#"{{"tick":{arrived},"expect":"entities","entities":[{{"kind":"minecraft:minecart","region":[[10,{y},14],[10,{y},14]],"count":1}}]}}"#,
            y = to * PITCH + 5,
        ));
        from = to;
    }
    vec![plot]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_is_the_published_one() {
        let published = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../research/slimestone-cruiser/flagship_elevator.slime"
        );
        // A crate on its own has nothing to compare with.
        let Ok(published) = std::fs::read_to_string(published) else {
            return;
        };
        assert!(
            published == LAYOUT,
            "the elevator was redesigned: copy its .slime here, `generate`, and \
             `run_oracle.py --accept`"
        );
    }

    #[test]
    fn the_car_is_where_the_layout_draws_it() {
        let cells = cells(LAYOUT);
        for (at, state) in CAR {
            let at: [i32; 3] = std::array::from_fn(|i| at[i] - CORNER[i]);
            let mut found = cells.iter().filter(|(cell, _)| *cell == at);
            let (_, word) = found.next().unwrap_or_else(|| panic!("nothing at {at:?}"));
            assert!(found.next().is_none(), "{at:?} is drawn twice");
            let name = |s: &str| s.split('[').next().unwrap_or_default().to_string();
            assert_eq!(name(word), name(state), "at {at:?}");
        }
        // Three buttons to call it with.
        let buttons = cells
            .iter()
            .filter(|(_, word)| word.starts_with("stone_button"));
        assert_eq!(buttons.count(), 3);
    }
}
