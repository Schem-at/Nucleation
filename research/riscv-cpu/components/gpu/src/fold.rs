use crate::{
    slice::{bits, Board},
    BuiltTile, Point, ROCK, TORCH,
};

pub fn mirrored(s: String, a: &str, b: &str) -> String {
    if s.starts_with("minecraft:redstone_wire") {
        return s;
    }
    if s.contains(a) {
        s.replace(a, b)
    } else if s.contains(b) {
        s.replace(b, a)
    } else {
        s
    }
}

// Start the return deck one block above the highest part of the ROM.
// Magnitude bits already start at Y=14, so the bend also aligns bit 0.
const RETURN_Y: i32 = 36;
const TURN: i32 = 96;

impl BuiltTile {
    // Start beside a lever or powered block and return a dust tap on
    // the same track. The 22-block magnitude riser has 11 inversions,
    // so the tap adds one. The 36- and 80-block risers preserve polarity.
    pub(crate) fn riser(&mut self, (x, y, z): Point, height: i32, d: i32) {
        let (outward, inward) = if d > 0 {
            ("west", "east")
        } else {
            ("east", "west")
        };
        self.rep((x + d, y, z), outward);
        for h in 0..=height {
            self.put(
                (x + 2 * d, y + h, z),
                if h % 2 == 0 {
                    ROCK
                } else if h % 4 == 1 {
                    TORCH
                } else {
                    "minecraft:redstone_torch[lit=false]"
                },
            );
        }
        let tap = (x + d, y + height, z);
        if height % 4 == 0 {
            self.rep(tap, inward);
        } else {
            self.inv(tap, outward);
        }
        self.wire((x, y + height, z));
    }
}

impl Board {
    // Carry the clock upstairs only for the combined math tile.
    pub fn fold_table(&mut self, i: usize, clk: Option<usize>) -> Board {
        let mut upper = Board::new();
        for lane in [i + 1, i + 2, i + 3, i + 4, i + 8].into_iter().chain(clk) {
            let x = 4 * lane as i32;
            let m = self.m(lane);
            assert_ne!(m, 0);
            let skip = m.trailing_zeros() as i32;
            for b in bits(m) {
                let bottom = 2 * b;
                let bit = b - skip;
                let rise = RETURN_Y - 2 * skip;
                let top = bottom + rise;
                let z = TURN + 2 * bit;
                self.along(lane, b, self.z(lane), z - 1);
                self.t.put((x, bottom, z), ROCK);
                self.t.riser((x, bottom, z), rise, 1);
                self.along(lane, top / 2, z, TURN - 1);
            }
            upper.resume(lane, m >> skip, 0);
        }
        for lane in [i + 1, i + 2] {
            upper.extend(lane, 1023);
        }
        upper
    }
    pub fn attach_return(&mut self, upper: Board) {
        let pos = |(x, y, z): Point| (x, y + RETURN_Y, TURN - 1 - z);
        for (p, state) in upper.t.blocks {
            self.t.put(pos(p), mirrored(state, "north", "south"));
        }
        for (key, pins) in upper.t.inputs {
            self.t
                .inputs
                .insert(key, pins.into_iter().map(pos).collect());
        }
        for (key, pins) in upper.t.outputs {
            self.t
                .outputs
                .insert(key, pins.into_iter().map(pos).collect());
        }
    }
}

// The upper half of each bend is offset by two blocks. Alternate
// directions and offsets so the turns stay inside the track envelope.
pub fn assemble(mut decks: Vec<(BuiltTile, i32)>) -> BuiltTile {
    let (mut base, mut origin) = decks.remove(0);
    for (index, (tile, length)) in decks.into_iter().enumerate() {
        let dir = if index % 2 == 0 { -1 } else { 1 };
        let rise = 20 * (index + 1) as i32;
        assert!(tile.inputs.is_empty() && tile.outputs.is_empty());
        for ((x, h, z), s) in tile.blocks {
            base.put(
                (x + 1 - dir, h + rise, origin + dir * z),
                if dir < 0 {
                    mirrored(s, "north", "south")
                } else {
                    s
                },
            );
        }
        origin += length * dir;
    }
    base
}
