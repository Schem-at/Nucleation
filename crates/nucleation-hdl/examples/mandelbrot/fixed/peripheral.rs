//! A byte-wide MMIO function attached at the first odd RAM read tap.
//! A store writes the ordinary locked repeaters. The existing row select
//! presents the operand on reads, and presents zero when unselected.
//! This zero-preserving function therefore needs no second output enable.
use super::{
    memory::{storage, turn},
    wire::*,
};
use nucleation_hdl::{pla::DUST, Lookup};

pub const ADDRESS: u8 = 0xc1;
// Leave a clear lane at the east side of the lookup for the RAM gate.
pub(super) const CENTER: i32 = -52;

impl Board {
    pub fn peripheral(&mut self) -> WiringResult {
        let lookup = Lookup::new(|x| {
            let v = i32::from(x as i8);
            ((v * v + 8) >> 4).min(127) as u8
        })
        .build()?
        .tile()?;
        // Face south, between the fetch ROM and the register file. The
        // memory tile uses the inverse turn. Two mirrors undo its sign.
        let lookup = mirror(lookup, -1, -1);
        let map = |(x, y, z): (i32, i32, i32)| (CENTER + z, y, -51 - x);
        for (p, state) in lookup.build.cells {
            self.put(map(p), &turn(&state))?;
        }
        for (name, pins) in lookup.inputs {
            self.0.inputs.insert(
                format!("square.{name}"),
                pins.into_iter().map(map).collect(),
            );
        }
        for (name, pins) in lookup.outputs {
            self.0.outputs.insert(
                format!("square.{name}"),
                pins.into_iter().map(map).collect(),
            );
        }
        let (x, _, z) = storage(ADDRESS, 0);
        let pin = x - 4;
        for bit in 0..8 {
            self.on((pin, bit * 2, z), DUST)?;
        }
        let (a, _, b) = self.0.inputs["square.data"][0];
        self.bus(
            "mmio",
            &[(pin, z), (pin, b - 4), (a, b - 4), (a, b)],
            true,
            true,
        )?;
        let (a, _, b) = self.0.outputs["square.q"][0];
        self.bus("mmio-q", &[(a, b), (a, 24)], true, false)
    }
}
