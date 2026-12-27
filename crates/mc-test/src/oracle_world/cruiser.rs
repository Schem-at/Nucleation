//! The flagship cruiser of `research/slimestone-cruiser`, whole: 72 blocks of
//! interleaved slime and honey, the obsidian docks that stop it, and the
//! circuits that send it home.
//!
//! `flagship_cruiser.slime` beside this file is a copy of the published layout,
//! kept here so that the crate builds on its own. A test holds the two equal:
//! a changed design has to be flown in the game again.
//!
//! The file saves three dusts of its launch circuits as dots, which the game
//! straightens at the first signal and mc-tick never does. The plot has them
//! straight from the start, and `dust_saved_as_dot` tests that difference alone.

use super::generate::Draft;

const LAYOUT: &str = include_str!("flagship_cruiser.slime");
const SIZE: [i32; 3] = [70, 12, 16];
/// Added to the layout's coordinates to make them count from the plot's corner.
const CORNER: [i32; 3] = [10, 5, 7];
/// How far apart the docks are.
const RANGE: i32 = 48;
/// The lever that holds the ship at home while it is on.
const LEVER: [i32; 3] = [5, 8, 5];

/// The dusts the file has as dots, and their shape once a signal has been by.
const STRAIGHTENED: [([i32; 3], &str); 3] = [
    (
        [12, 2, 6],
        "dust[east=none,north=side,south=side,west=none]",
    ),
    (
        [12, 2, 13],
        "dust[east=none,north=side,south=none,west=side]",
    ),
    (
        [58, 2, 6],
        "dust[east=none,north=side,south=side,west=none]",
    ),
];

/// The ship's six pistons and two blocks of each segment's hull, as they lie at
/// the home dock: what a person would look at to see that it is all there.
const LANDMARKS: [([i32; 3], &str); 18] = [
    ([10, 5, 7], "sticky_piston[extended=false,facing=west]"),
    ([12, 5, 7], "sticky_piston[extended=false,facing=east]"),
    ([13, 6, 7], "sticky_piston[extended=false,facing=west]"),
    ([10, 5, 8], "sticky_piston[extended=false,facing=west]"),
    ([12, 5, 8], "sticky_piston[extended=false,facing=east]"),
    ([13, 6, 8], "sticky_piston[extended=false,facing=west]"),
    ([6, 5, 6], "blue_concrete"),
    ([7, 5, 7], "honey_block"),
    ([11, 6, 6], "slime_block"),
    ([11, 7, 7], "slime_block"),
    ([15, 5, 7], "honey_block"),
    ([16, 5, 7], "copper_bulb[lit=true]"),
    ([6, 5, 9], "blue_concrete"),
    ([7, 5, 8], "slime_block"),
    ([11, 6, 9], "honey_block"),
    ([11, 7, 8], "honey_block"),
    ([15, 5, 8], "slime_block"),
    ([16, 5, 8], "copper_bulb[lit=true]"),
];

/// The cruiser, and the one thing about its file that needed a plot of its own.
pub fn all() -> Vec<Draft> {
    let mut plot = Draft::new(
        "flagship_cruiser_round_trip",
        "pistons",
        "Flagship cruiser, there and back",
        SIZE,
    )
    .doc(
        "The whole flagship cruiser: 72 blocks in two lanes of slime and honey, every stroke at \
         the push limit of twelve. Let go of the lever and it flies 48 blocks, is stopped by an \
         obsidian dock, turns round by itself two seconds later and comes home with its cart.",
    )
    .tags(&[
        "piston",
        "observer",
        "flying-machine",
        "slimestone",
        "slime",
        "honey",
        "interleaved",
        "push-limit",
        "minecart",
    ])
    .as_authored();
    for (at, word) in cells(LAYOUT) {
        let at = std::array::from_fn(|i| at[i] + CORNER[i]);
        plot = plot.row(at, &word);
    }
    for (at, dust) in STRAIGHTENED {
        plot = plot.row(at, dust);
    }
    plot = plot
        .entity(
            [9.0, 5.9375, 7.5],
            r#"{id:"minecraft:minecart",OnGround:1b,Motion:[0.0d,0.0d,0.0d]}"#,
        )
        .click(LEVER, &[2, 200])
        .watch_fields(&["blocks", "signals", "carts"])
        .horizon(1100);
    for (at, state) in LANDMARKS {
        plot = plot
            .is(542, [at[0] + RANGE, at[1], at[2]], state)
            .is(1094, at, state);
    }
    // Neither dock is left holding a piece of it.
    for x in [6, 11, 16] {
        plot = plot
            .is(300, [x, 5, 7], "air")
            .is(300, [x + RANGE, 5, 7], "air")
            .is(794, [x + RANGE, 5, 7], "air");
    }
    let dot = Draft::new(
        "dust_saved_as_dot",
        "dust",
        "Dust saved as a dot",
        [7, 2, 3],
    )
    .doc(
        "A line of dust whose last piece was saved as an unconnected dot, as a schematic may \
             hold it. The lamp lights either way, and the first power to reach the dust before the \
             dot turns the dot into a line for good.",
    )
    .tags(&["shape", "schematic"])
    .as_authored()
    .row(
        [0, 1, 1],
        "lever dust[east=side,north=none,south=none,west=side]*2 \
             dust[east=none,north=none,south=none,west=none] lamp",
    )
    .click([0, 1, 1], &[2, 12])
    .is(6, [4, 1, 1], "redstone_lamp[lit=true]")
    .is(6, [3, 1, 1], "redstone_wire[east=side,power=13,west=side]")
    .is(20, [3, 1, 1], "redstone_wire[east=side,power=0,west=side]")
    .horizon(20);
    vec![dot, plot]
}

/// The cells of a slime IR text in its front view, as `Draft` words. This reads
/// the one layout above; `mc_lab::slimestone::ir` documents and parses the format.
fn cells(text: &str) -> Vec<([i32; 3], String)> {
    let mut lines = text.lines();
    let header = lines.next().expect("a header");
    let mut words = header.split([' ', '@', 'x', ',']).filter(|w| !w.is_empty());
    assert_eq!(
        (words.next(), words.next()),
        (Some("slime/1"), Some("front"))
    );
    let numbers: Vec<i32> = words.map(|w| w.parse().expect("a number")).collect();
    let [left, bottom, _, _, height, _] = numbers[..] else {
        panic!("{header:?} is not a corner and a size");
    };
    let mut legend = std::collections::BTreeMap::new();
    let (mut y, mut z) = (0, 0);
    let mut out = Vec::new();
    for line in lines {
        if let Some((token, state)) = line.split_once(" = ") {
            legend.insert(token, state);
        } else if let Some(layer) = line.strip_prefix("z=") {
            z = layer.parse().expect("one layer at a time");
            y = bottom + height;
        } else {
            y -= 1;
            let row = line.split_whitespace().zip(left..);
            out.extend(row.filter(|(token, _)| *token != ".").map(|(token, x)| {
                let word = legend.get(token).map(|state| state.to_string());
                ([x, y, z], word.unwrap_or_else(|| shorthand(token)))
            }));
        }
    }
    out
}

/// A token the format spells without a legend. The arrow is the block's facing.
fn shorthand(token: &str) -> String {
    let block = match token {
        "S" => "slime_block",
        "H" => "honey_block",
        "L" => "redstone_lamp[lit=false]",
        "#" => "obsidian",
        _ => {
            let (arrow, kind) = token.split_at(1);
            let facing = match arrow {
                "<" => "west",
                ">" => "east",
                "^" => "up",
                "v" => "down",
                "n" => "north",
                "s" => "south",
                _ => panic!("{token:?} faces nowhere"),
            };
            let kind = match kind {
                "S" => "sticky_piston",
                "O" => "observer",
                _ => panic!("the layout has no use for {token:?}"),
            };
            return format!("{kind}[facing={facing}]");
        }
    };
    block.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_is_the_published_one() {
        let published = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../research/slimestone-cruiser/flagship_cruiser.slime"
        );
        // A crate on its own has nothing to compare with.
        let Ok(published) = std::fs::read_to_string(published) else {
            return;
        };
        assert!(
            published == LAYOUT,
            "the cruiser was redesigned: copy its .slime here, `generate`, and \
             `run_oracle.py --accept`"
        );
    }

    #[test]
    fn the_layout_reads_as_drawn() {
        let cells = cells(LAYOUT);
        let at = |want: [i32; 3]| {
            let mut found = cells.iter().filter(|(at, _)| *at == want);
            let word = found.next().map(|(_, word)| word.as_str());
            assert!(found.next().is_none(), "{want:?} is drawn twice");
            word
        };
        assert_eq!(at([0, 0, 0]), Some("sticky_piston[facing=west]"));
        assert_eq!(at([1, 0, 1]), Some("redstone_lamp[lit=false]"));
        assert_eq!(at([1, 1, 2]), Some("honey_block"));
        assert_eq!(at([-5, 0, 0]), Some("obsidian"));
        assert_eq!(at([RANGE + 7, 0, 1]), Some("obsidian"));
        let ship = |at: &[i32; 3]| {
            (-4..=6).contains(&at[0]) && (-1..=3).contains(&at[1]) && (-2..=3).contains(&at[2])
        };
        let ship = cells.iter().filter(|(at, word)| {
            let docked = ["obsidian", "quartz", "observer[facing=down]"];
            ship(at) && !docked.iter().any(|w| word.contains(w))
        });
        // The home dock's two sensors shine right over the stern.
        assert_eq!(ship.count(), 72 + 2);
    }
}
