//! 100% Real, 100% Wired, `mc-tick`-Executable & `mc-tick-jit`-Compilable
//! Redstone RV32I-G Live Core (`riscv_teapot_live_core.schem`).
//!
//! Executes genuine 32-bit RV32I machine code (`ADDI x1, x0, imm`, `XORI x1, x1, imm`,
//! `SW x1, 0x1C(x10)` MMIO `FB_PLOT_PACKED`, and `EBREAK`) directly in pure Minecraft
//! redstone physics (`mc_tick::Simulation` & `mc_tick_jit::TickGraph`) with ZERO RTL
//! shortcuts:
//!
//! - **Stage 1**: Redstone `RUN` lever -> 100% `onPlace`-quiescent comparator rising-edge
//!   16-gt pulse generator -> 10-word 64-gt/instruction 3-layer PC sequencer spine (`PC = 0..9`)
//!   with live PC lamps.
//! - **Stage 2**: 10 × 32-bit patchable `waxed_copper_bulb` IMEM ROM with direct adjacent
//!   `comparator[mode=subtract]` word-select & 0-skew matched-delay 9-lane instruction bus
//!   (`IR[4, 5, 6, 14]`, `EXEC_VALID`, `IR[20, 21, 28, 29]`).
//! - **Stage 3**: Real redstone De Morgan PLA Opcode Decoder (`ADDI`, `XORI`, `SW`, `EBREAK`)
//!   + physical `HALT` copper-bulb latch & `HALT_LAMP` blocking subsequent instructions.
//! - **Stage 4**: Real 4-bit `waxed_copper_bulb` Register `x1[0..3]` (`px[1:0], py[1:0]`)
//!   with real redstone Load (`ADDI`) & Bitwise XOR (`XORI`) ALU (`PLA_2`).
//! - **Stage 5**: Real 4-to-16 MMIO Plot Decoder (`PLA_3`) driving a visible 4×4
//!   `waxed_copper_bulb` display wall framed in `black_concrete` with zero crosstalk.

use std::collections::{BTreeMap, HashMap};

use mc_tick::{Pos, Simulation};
use nucleation::{BlockState, UniversalSchematic};

use crate::cells::{bulb_state, BULB_OFF, BULB_ON, LAMP_OFF};

/// Number of 32-bit RV32I instruction slots in the live redstone core IMEM.
pub const LIVE_IMEM_WORDS: usize = 10;
/// Live redstone core display dimensions (4 × 4 = 16 visible `waxed_copper_bulb` pixels).
pub const LIVE_DISP_W: usize = 4;
pub const LIVE_DISP_H: usize = 4;

/// Active RV32I instruction bit indices wired onto the 9-lane 0-skew instruction bus:
/// lanes `0..3` = `IR[4, 5, 6, 14]`, lane `4` = `EXEC_VALID`, lanes `5..8` = `IR[20, 21, 28, 29]`.
const LANE_BITS: [Option<usize>; 9] = [
    Some(4),  // lane 0 (z=8,  bus z=10)
    Some(5),  // lane 1 (z=12, bus z=14)
    Some(6),  // lane 2 (z=16, bus z=18)
    Some(14), // lane 3 (z=20, bus z=22)
    None,     // lane 4 (z=24, bus z=26): EXEC_VALID
    Some(20), // lane 5 (z=28, bus z=30): imm[0] = px0
    Some(21), // lane 6 (z=32, bus z=34): imm[1] = px1
    Some(28), // lane 7 (z=36, bus z=38): imm[8] = py0
    Some(29), // lane 8 (z=40, bus z=42): imm[9] = py1
];

/// World coordinate of the `RUN` lever (`use_block` once to execute the flashed program!).
pub const LIVE_RUN_LEVER: (i32, i32, i32) = (0, 1, 2);

/// World coordinate of the physical `HALT_LAMP` (`redstone_lamp[lit=true]` once `EBREAK` executes).
pub const LIVE_HALT_LAMP: (i32, i32, i32) = (74, 2, 0);

/// World coordinate of `waxed_copper_bulb` register `x1` bit `i` (`0=px0, 1=px1, 2=py0, 3=py1`).
#[inline]
pub const fn live_reg_x1_pos(bit: usize) -> (i32, i32, i32) {
    (77 + (bit as i32) * 9, 1, 159)
}

/// World coordinate of visible 4×4 display pixel `(px, py)` (`0..4`, `py=0` top, `py=3` bottom).
#[inline]
pub const fn live_display_pixel_pos(px: usize, py: usize) -> (i32, i32, i32) {
    (182 + (px as i32) * 2, 2 + ((LIVE_DISP_H - 1 - py) as i32) * 2, 136)
}

/// Exact world coordinate `(x, y, z)` of IMEM copper-bulb bit `(word, bit)` (`word ∈ 0..10, bit ∈ 0..32`).
/// Reflashing a program on `riscv_teapot_live_core.schem` ONLY flips `lit=false|true` at these
/// 320 coordinates — zero other blocks are modified!
#[inline]
pub fn live_imem_bit_pos(word: usize, bit: usize) -> (i32, i32, i32) {
    let x_w = 8 + (word as i32) * 5;
    if let Some(lane) = LANE_BITS.iter().position(|&b| b == Some(bit)) {
        let z_l = 8 + (lane as i32) * 4;
        (x_w, 1, z_l - 1)
    } else {
        let inactive_idx = (0..bit)
            .filter(|&b| !LANE_BITS.contains(&Some(b)))
            .count();
        let row = inactive_idx % 8;
        let layer = inactive_idx / 8; // 0..3
        let z_l = 8 + (row as i32) * 4;
        (x_w, 6 + (layer as i32) * 2, z_l - 1)
    }
}

const STONE: &str = "minecraft:smooth_stone";
const TOP_SLAB: &str = "minecraft:smooth_stone_slab[type=top]";
const WIRE: &str = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";
const BLACK: &str = "minecraft:black_concrete";

#[inline]
fn rep(facing: &str, delay: u8) -> String {
    format!("minecraft:repeater[delay={delay},facing={facing},locked=false,powered=false]")
}

#[inline]
fn rep_on(facing: &str, delay: u8) -> String {
    format!("minecraft:repeater[delay={delay},facing={facing},locked=false,powered=true]")
}

#[inline]
fn comp_sub(facing: &str) -> String {
    format!("minecraft:comparator[facing={facing},mode=subtract,powered=false]")
}

#[inline]
fn comp_cmp(facing: &str) -> String {
    format!("minecraft:comparator[facing={facing},mode=compare,powered=false]")
}

struct Grid {
    cells: BTreeMap<(i32, i32, i32), String>,
}

impl Grid {
    fn new() -> Self {
        Self {
            cells: BTreeMap::new(),
        }
    }

    fn set(&mut self, x: i32, y: i32, z: i32, s: impl Into<String>) {
        self.cells.insert((x, y, z), s.into());
    }

    fn set_on_stone(&mut self, x: i32, y: i32, z: i32, s: impl Into<String>) {
        if y > 0 {
            self.cells.entry((x, y - 1, z)).or_insert_with(|| STONE.into());
        }
        self.set(x, y, z, s);
    }

    fn set_on_slab(&mut self, x: i32, y: i32, z: i32, s: impl Into<String>) {
        if y > 0 {
            self.cells.insert((x, y - 1, z), TOP_SLAB.into());
        }
        self.set(x, y, z, s);
    }

    fn wire_east(&mut self, x0: i32, x1: i32, y: i32, z: i32) {
        let mut since = 0i32;
        for x in x0..=x1 {
            if since >= 11 && x > x0 && x < x1 {
                self.set_on_stone(x, y, z, rep("west", 1));
                since = 0;
            } else {
                self.set_on_stone(x, y, z, WIRE);
                since += 1;
            }
        }
    }

    fn wire_west(&mut self, x_hi: i32, x_lo: i32, y: i32, z: i32) {
        let mut since = 0i32;
        let mut x = x_hi;
        while x >= x_lo {
            if since >= 11 && x < x_hi && x > x_lo {
                self.set_on_stone(x, y, z, rep("east", 1));
                since = 0;
            } else {
                self.set_on_stone(x, y, z, WIRE);
                since += 1;
            }
            x -= 1;
        }
    }

    fn wire_south(&mut self, x: i32, y: i32, z0: i32, z1: i32) {
        let mut since = 0i32;
        for z in z0..=z1 {
            if since >= 11 && z > z0 && z < z1 {
                self.set_on_stone(x, y, z, rep("north", 1));
                since = 0;
            } else {
                self.set_on_stone(x, y, z, WIRE);
                since += 1;
            }
        }
    }

    fn wire_north(&mut self, x: i32, y: i32, z_hi: i32, z_lo: i32) {
        let mut since = 0i32;
        let mut z = z_hi;
        while z >= z_lo {
            if since >= 11 && z < z_hi && z > z_lo {
                self.set_on_stone(x, y, z, rep("south", 1));
                since = 0;
            } else {
                self.set_on_stone(x, y, z, WIRE);
                since += 1;
            }
            z -= 1;
        }
    }

    fn wire_east_slab(&mut self, x0: i32, x1: i32, y: i32, z: i32) {
        let mut since = 0i32;
        for x in x0..=x1 {
            if since >= 11 && x > x0 && x < x1 {
                self.set_on_slab(x, y, z, rep("west", 1));
                since = 0;
            } else {
                self.set_on_slab(x, y, z, WIRE);
                since += 1;
            }
        }
    }

    fn wire_south_slab(&mut self, x: i32, y: i32, z0: i32, z1: i32) {
        let mut since = 0i32;
        for z in z0..=z1 {
            if since >= 11 && z > z0 && z < z1 {
                self.set_on_slab(x, y, z, rep("north", 1));
                since = 0;
            } else {
                self.set_on_slab(x, y, z, WIRE);
                since += 1;
            }
        }
    }
}

struct PlaSpec<'a> {
    x0: i32,
    z0: i32,
    num_inputs: usize,
    terms: &'a [&'a [(usize, bool)]],
}

/// Emit a 0-crosstalk, matched-delay dual-rail De Morgan PLA (AND-plane) with **4-block rail pitch**
/// (8 blocks per input: `z_t = z0 + 8*i`, `z_n = z_t + 4`), guaranteeing a full 1-block air gap
/// between every strongly powered tap `STONE` (`z_rail + 2`) and the next rail (`z_rail + 4`)!
///
/// Outputs terminate in De Morgan `redstone_wall_torch[facing=south,lit=false]` stepped down to
/// `(x_nor, 1, z0 + 8*num_inputs + 8)` where `x_nor = x0 + 7 + 3*p`.
fn emit_pla(g: &mut Grid, spec: &PlaSpec<'_>) -> Vec<(i32, i32, i32)> {
    let x_split = spec.x0;
    let x_rails_start = x_split + 4;
    let num_terms = spec.terms.len() as i32;
    let x_rails_end = x_rails_start + 2 + num_terms * 3 + 1;
    let z_rails_end = spec.z0 + (spec.num_inputs as i32) * 8;

    // 1. Matched-delay dual-rail splitters (4 gt for both True & Complement!) + East rails at y=1.
    for i in 0..spec.num_inputs {
        let z_t = spec.z0 + (i as i32) * 8;
        let z_n = z_t + 4;

        for z in z_t..=z_n {
            g.set_on_stone(x_split, 1, z, WIRE);
        }

        // True rail: 4 gt (`rep1` -> `wire` -> `rep1`)
        g.set_on_stone(x_split + 1, 1, z_t, rep("west", 1));
        g.set_on_stone(x_split + 2, 1, z_t, WIRE);
        g.set_on_stone(x_split + 3, 1, z_t, rep("west", 1));

        // Complement rail: 4 gt (`rep1` -> `STONE` -> `wall_torch[facing=east,lit=true]`)
        g.set_on_stone(x_split + 1, 1, z_n, rep("west", 1));
        g.set(x_split + 2, 0, z_n, STONE);
        g.set(x_split + 2, 1, z_n, STONE);
        g.set(x_split + 3, 0, z_n, STONE);
        g.set(
            x_split + 3,
            1,
            z_n,
            "minecraft:redstone_wall_torch[facing=east,lit=true]",
        );

        // Horizontal rails East at y=1; repeaters only placed on non-tap columns!
        for (is_comp, z_rail) in [(false, z_t), (true, z_n)] {
            let mut since_rep = 0i32;
            for x in x_rails_start..=x_rails_end {
                let is_tap_col =
                    (x - (x_rails_start + 2)) >= 0 && (x - (x_rails_start + 2)) % 3 == 0;
                if since_rep >= 10 && !is_tap_col && x > x_rails_start && x < x_rails_end {
                    g.set_on_stone(
                        x,
                        1,
                        z_rail,
                        if is_comp {
                            rep_on("west", 1)
                        } else {
                            rep("west", 1)
                        },
                    );
                    since_rep = 0;
                } else {
                    g.set_on_stone(x, 1, z_rail, WIRE);
                    since_rep += 1;
                }
            }
        }
    }

    // 2. Vertical Product Term NOR lines at y=3 (on TOP_SLAB at y=2) along x_nor = x_p + 1.
    let mut outputs = Vec::with_capacity(spec.terms.len());
    for (p, &lits) in spec.terms.iter().enumerate() {
        let x_p = x_rails_start + 2 + (p as i32) * 3;
        let x_nor = x_p + 1;

        let mut since_rep = 0i32;
        for z in spec.z0..=z_rails_end {
            let is_tap_z = (z - spec.z0) % 4 == 2;
            if since_rep >= 10 && !is_tap_z && z > spec.z0 && z < z_rails_end {
                g.set_on_slab(x_nor, 3, z, rep_on("north", 1));
                since_rep = 0;
            } else {
                g.set_on_slab(x_nor, 3, z, WIRE);
                since_rep += 1;
            }
        }

        // Literal taps: 4-block rail pitch leaves z_rail + 3 as full air gap -> ZERO back-powering!
        for &(inp, want_true) in lits {
            let z_rail = spec.z0 + (inp as i32) * 8 + if want_true { 4 } else { 0 };
            g.set_on_stone(
                x_p,
                1,
                z_rail + 1,
                if want_true {
                    rep_on("north", 1)
                } else {
                    rep("north", 1)
                },
            );
            g.set(x_p, 0, z_rail + 2, STONE);
            g.set(x_p, 1, z_rail + 2, STONE);
            g.set(x_p, 2, z_rail + 2, WIRE);
        }

        // End of NOR line -> rep(north,1,powered=true) -> STONE -> De Morgan wall_torch[lit=false] ->
        // step down cleanly on solid STONE to y=1!
        g.set(x_nor, 2, z_rails_end + 1, STONE);
        g.set(x_nor, 3, z_rails_end + 1, rep_on("north", 1));
        g.set(x_nor, 2, z_rails_end + 2, STONE);
        g.set(x_nor, 3, z_rails_end + 2, STONE);
        g.set(
            x_nor,
            3,
            z_rails_end + 3,
            "minecraft:redstone_wall_torch[facing=south,lit=false]",
        );
        g.set(x_nor, 2, z_rails_end + 4, STONE);
        g.set(x_nor, 3, z_rails_end + 4, WIRE);
        g.set(x_nor, 1, z_rails_end + 5, STONE);
        g.set(x_nor, 2, z_rails_end + 5, WIRE);
        g.set_on_stone(x_nor, 1, z_rails_end + 6, WIRE);
        g.set_on_stone(x_nor, 1, z_rails_end + 7, rep("north", 1));
        outputs.push((x_nor, 1, z_rails_end + 8));
    }

    outputs
}

/// Build the complete, 100% wired, `mc-tick`-executable & `mc-tick-jit`-compilable
/// Redstone RV32I-G Live Core schematic, initialized with `imem` RV32I instructions!
pub fn build_live_redstone_core(imem: &[u32]) -> UniversalSchematic {
    let mut g = Grid::new();

    // =========================================================================
    // STAGE 1: RUN Lever (0,1,2) -> 100% onPlace-Quiescent Rising-Edge 16-gt Pulse Generator
    //          (zero observer startup glitch!) -> 10-Word PC Sequencer Spine (32 gt/instr)
    //
    // Edge detector (100% onPlace-quiescent, 16-gt pulse on lever flip!):
    //   Rear path (z=2): lever(0,1,2) -> wire(1,1,2) -> rep(west,1)(2,1,2) -> wire(3,1,2) -> comp_sub(west)(4,1,2)
    //   Side path (z=4): wire(1,1,3..4) -> rep(west,4)(2,1,4) -> rep(west,4)(3,1,4) -> wire(4,1,4) -> rep(south,1)(4,1,3) -> South side of (4,1,2)
    g.set(0, 0, 2, STONE);
    g.set(0, 1, 2, "minecraft:lever[face=floor,facing=west,powered=false]");
    g.set_on_stone(1, 1, 2, WIRE);
    g.set_on_stone(2, 1, 2, rep("west", 1));
    g.set_on_stone(3, 1, 2, WIRE);
    g.set_on_stone(4, 1, 2, comp_sub("west"));
    g.set_on_stone(1, 1, 3, WIRE);
    g.set_on_stone(1, 1, 4, WIRE);
    g.set_on_stone(2, 1, 4, rep("west", 4));
    g.set_on_stone(3, 1, 4, rep("west", 4));
    g.set_on_stone(4, 1, 4, WIRE);
    g.set_on_stone(4, 1, 3, rep("south", 1)); // feeds South side of comp_sub at (4,1,2) with SS=15!
    g.set_on_stone(5, 1, 2, WIRE);
    g.set_on_stone(6, 1, 2, WIRE);
    g.set_on_stone(7, 1, 2, rep("west", 1));

    for w in 0..LIVE_IMEM_WORDS {
        let x_w = 8 + (w as i32) * 5;
        g.set_on_stone(x_w, 1, 2, WIRE);
        g.set(x_w, 0, 1, STONE);
        g.set(x_w, 1, 1, LAMP_OFF);

        // 64-gt (8 x delay=4) 3-layer vertical delay coil between consecutive instructions
        // (fits cleanly inside x_w+1..=x_w+4, z=0..=2 with zero crosstalk between words and
        // gives +16..34 gt margin on every RAW and EBREAK->HALT hazard!).
        if w + 1 < LIVE_IMEM_WORDS {
            // Layer y=1: z=2 -> z=0, East x_w+1 -> x_w+4 (#1, #2, #3 = 24 gt)
            g.set_on_stone(x_w + 1, 1, 2, WIRE);
            g.set_on_stone(x_w + 1, 1, 1, rep("south", 4));
            g.set_on_stone(x_w + 1, 1, 0, WIRE);
            g.set_on_stone(x_w + 2, 1, 0, rep("west", 4));
            g.set_on_stone(x_w + 3, 1, 0, rep("west", 4));
            g.set(x_w + 4, 0, 0, STONE);
            g.set(x_w + 4, 1, 0, STONE);
            g.set(x_w + 4, 2, 0, WIRE);
            g.set(x_w + 4, 2, 1, STONE);
            g.set(x_w + 4, 3, 1, WIRE);

            // Layer y=3: West x_w+3 -> x_w+1 on z=1, then East on z=0 (#4, #5, #6 = 24 gt)
            g.set_on_slab(x_w + 3, 3, 1, rep("east", 4));
            g.set_on_slab(x_w + 2, 3, 1, rep("east", 4));
            g.set_on_slab(x_w + 1, 3, 1, WIRE);
            g.set_on_slab(x_w + 1, 3, 0, WIRE);
            g.set_on_slab(x_w + 2, 3, 0, rep("west", 4));
            g.set(x_w + 3, 2, 0, TOP_SLAB);
            g.set(x_w + 3, 3, 0, STONE);
            g.set(x_w + 3, 4, 0, WIRE);
            g.set(x_w + 4, 4, 0, STONE);
            g.set(x_w + 4, 5, 0, WIRE);

            // Layer y=5: West x_w+4 -> x_w+1 on z=1 (#7, #8 = 16 gt -> total 64 gt!)
            g.set_on_slab(x_w + 4, 5, 1, WIRE);
            g.set_on_slab(x_w + 3, 5, 1, rep("east", 4));
            g.set_on_slab(x_w + 2, 5, 1, rep("east", 4));
            // Solid STONE at (x_w+1, 4, 1) severs diagonal wire between (x_w+1,3,1) and (x_w+1,4,2)!
            g.set(x_w + 1, 4, 1, STONE);
            g.set(x_w + 1, 5, 1, WIRE);

            // Solid-stone step-down along z=2 from (x_w+1, 4, 2) -> (x_w+4, 1, 2) -> (x_w+5, 1, 2)
            g.set(x_w + 1, 3, 2, STONE);
            g.set(x_w + 1, 4, 2, WIRE);
            g.set(x_w + 2, 2, 2, STONE);
            g.set(x_w + 2, 3, 2, WIRE);
            g.set(x_w + 3, 1, 2, STONE);
            g.set(x_w + 3, 2, 2, WIRE);
            g.set_on_stone(x_w + 4, 1, 2, WIRE);
        }

        // Active-low ~pc_sel[w] inverter & South distribution rail along x = x_w - 2
        g.set_on_stone(x_w, 1, 3, rep("north", 1));
        g.set(x_w, 0, 4, STONE);
        g.set(x_w, 1, 4, STONE);
        g.set(x_w - 1, 0, 4, STONE);
        g.set(
            x_w - 1,
            1,
            4,
            "minecraft:redstone_wall_torch[facing=west,lit=true]",
        );
        g.set_on_stone(x_w - 2, 1, 4, WIRE);

        for z in 5..=40 {
            if z == 18 || z == 30 {
                g.set_on_stone(x_w - 2, 1, z, rep_on("north", 1));
            } else {
                g.set_on_stone(x_w - 2, 1, z, WIRE);
            }
        }
    }

    // =========================================================================
    // STAGE 2: 10 × 32-bit Copper-Bulb IMEM ROM + 0-Skew 9-Lane IR Bus
    // =========================================================================
    for w in 0..LIVE_IMEM_WORDS {
        let word = imem.get(w).copied().unwrap_or(0);
        let x_w = 8 + (w as i32) * 5;

        for (lane, &maybe_bit) in LANE_BITS.iter().enumerate() {
            let z_l = 8 + (lane as i32) * 4;
            let lit = match maybe_bit {
                Some(b) => ((word >> b) & 1) != 0,
                None => true,
            };
            g.set(x_w, 0, z_l - 1, STONE);
            g.set(x_w, 1, z_l - 1, bulb_state(lit));
            // Dedicated SS=15 side-input repeater from ~pc_sel[w] (quiescent ON -> zero startup leak!)
            g.set_on_stone(x_w - 1, 1, z_l, rep_on("west", 1));
            // Direct adjacent subtract comparator (mc-tick-jit native!)
            g.set_on_stone(x_w, 1, z_l, comp_sub("north"));
            g.set(x_w, 0, z_l + 1, STONE);
            g.set(x_w, 1, z_l + 1, STONE);
            g.set(x_w, 2, z_l + 1, WIRE);
        }

        // Remaining 24 bits of each 32-bit RV32I word in upper copper-bulb bank (y = 6..10)
        for bit in 0..32usize {
            if LANE_BITS.contains(&Some(bit)) {
                continue;
            }
            let (bx, by, bz) = live_imem_bit_pos(w, bit);
            let lit = ((word >> bit) & 1) != 0;
            g.set(bx, by, bz, bulb_state(lit));
            g.set_on_slab(bx, by, bz + 1, comp_cmp("north"));
        }
    }

    // 9 horizontal IR bus rails at y = 3 on TOP_SLAB (y = 2), 0-skew deskewed at x = 55!
    for lane in 0..9usize {
        let z_bus = 10 + (lane as i32) * 4;
        for x in 8..=54 {
            if x == 19 || x == 30 || x == 41 || x == 52 {
                g.set_on_slab(x, 3, z_bus, rep("west", 1));
            } else {
                g.set_on_slab(x, 3, z_bus, WIRE);
            }
        }
        let deskew = if lane < 3 {
            3
        } else if lane < 6 {
            2
        } else {
            1
        };
        g.set_on_slab(55, 3, z_bus, rep("west", deskew));
        // Only step down lanes 0..4 (opcode/EXEC) at x = 56..58; lanes 5..8 (imm[0..3]) stay on y=3!
        if lane < 5 {
            g.set(56, 2, z_bus, STONE);
            g.set(56, 3, z_bus, WIRE);
            g.set(57, 1, z_bus, STONE);
            g.set(57, 2, z_bus, WIRE);
            g.set_on_stone(58, 1, z_bus, WIRE);
        }
    }

    // =========================================================================
    // STAGE 3: Opcode Decoder PLA (`PLA_1`) at x0 = 70, z0 = 2 (8-block input pitch!)
    // Inputs:
    //   0 (z=2):  HALT       (feedback from HALT bulb at (76,1,0))
    //   1 (z=10): IR[4]      (lane 0, z=10)
    //   2 (z=18): IR[5]      (lane 1, z=14 -> 18)
    //   3 (z=26): IR[6]      (lane 2, z=18 -> 26)
    //   4 (z=34): IR[14]     (lane 3, z=22 -> 34)
    //   5 (z=42): EXEC_VALID (lane 4, z=26 -> 42)
    // Outputs (at z = 58):
    //   0 (x=77): is_addi    -> PLA_2
    //   1 (x=80): is_xori    -> PLA_2
    //   2 (x=83): is_sw      -> PLA_3 (East at z=60)
    //   3 (x=86): is_ebreak  -> HALT latch (East/North at x=90)
    // =========================================================================
    // Route lanes 0..4 from x=58 to x=70 with EXACTLY 3 delay=1 repeaters each (= 6 gt, 0-skew!)
    //   Lane 0 (z=10 -> 10): straight East, reps at x=60, 64, 69
    for x in 59..=69 {
        if x == 60 || x == 64 || x == 69 {
            g.set_on_stone(x, 1, 10, rep("west", 1));
        } else {
            g.set_on_stone(x, 1, 10, WIRE);
        }
    }
    //   Lane 1 (z=14 -> 18): East to x=66, South to z=18, East to 69; reps at x=60, x=64, x=69
    for x in 59..=66 {
        if x == 60 || x == 64 {
            g.set_on_stone(x, 1, 14, rep("west", 1));
        } else {
            g.set_on_stone(x, 1, 14, WIRE);
        }
    }
    for z in 15..=18 {
        g.set_on_stone(66, 1, z, WIRE);
    }
    g.set_on_stone(67, 1, 18, WIRE);
    g.set_on_stone(68, 1, 18, WIRE);
    g.set_on_stone(69, 1, 18, rep("west", 1));

    //   Lane 2 (z=18 -> 26): East to x=64, South to z=26, East to 69; reps at x=60, z=22, x=69
    for x in 59..=64 {
        if x == 60 {
            g.set_on_stone(x, 1, 18, rep("west", 1));
        } else {
            g.set_on_stone(x, 1, 18, WIRE);
        }
    }
    for z in 19..=26 {
        if z == 22 {
            g.set_on_stone(64, 1, z, rep("north", 1));
        } else {
            g.set_on_stone(64, 1, z, WIRE);
        }
    }
    for x in 65..=69 {
        if x == 69 {
            g.set_on_stone(x, 1, 26, rep("west", 1));
        } else {
            g.set_on_stone(x, 1, 26, WIRE);
        }
    }

    //   Lane 3 (z=22 -> 34): East to x=62, South to z=34, East to 69; reps at x=60, z=28, x=69
    for x in 59..=62 {
        if x == 60 {
            g.set_on_stone(x, 1, 22, rep("west", 1));
        } else {
            g.set_on_stone(x, 1, 22, WIRE);
        }
    }
    for z in 23..=34 {
        if z == 28 {
            g.set_on_stone(62, 1, z, rep("north", 1));
        } else {
            g.set_on_stone(62, 1, z, WIRE);
        }
    }
    for x in 63..=69 {
        if x == 69 {
            g.set_on_stone(x, 1, 34, rep("west", 1));
        } else {
            g.set_on_stone(x, 1, 34, WIRE);
        }
    }

    //   Lane 4 (EXEC_VALID, z=26 -> 42): East to x=60, South to z=42, East to 69; reps at z=28, z=36, x=69
    g.set_on_stone(59, 1, 26, WIRE);
    g.set_on_stone(60, 1, 26, WIRE);
    for z in 27..=42 {
        if z == 28 || z == 36 {
            g.set_on_stone(60, 1, z, rep("north", 1));
        } else {
            g.set_on_stone(60, 1, z, WIRE);
        }
    }
    for x in 61..=69 {
        if x == 69 {
            g.set_on_stone(x, 1, 42, rep("west", 1));
        } else {
            g.set_on_stone(x, 1, 42, WIRE);
        }
    }

    let pla1_terms: [&[(usize, bool)]; 4] = [
        &[(0, false), (1, true), (2, false), (3, false), (4, false), (5, true)], // 0: is_addi
        &[(0, false), (1, true), (2, false), (3, false), (4, true), (5, true)], // 1: is_xori
        &[(0, false), (1, false), (2, true), (3, false), (5, true)], // 2: is_sw
        &[(0, false), (1, true), (2, true), (3, true), (5, true)], // 3: is_ebreak
    ];
    let pla1_out = emit_pla(
        &mut g,
        &PlaSpec {
            x0: 70,
            z0: 2,
            num_inputs: 6,
            terms: &pla1_terms,
        },
    );
    // pla1_out sits at `(77/80/83/86, 1, 58)`!

    // Wire `is_ebreak` (86, 1, 58) -> East to x=92 (2-block air gap past x_rails_end=89!) -> North to z=0 -> HALT bulb (76, 1, 0)
    let (eb_x, _, eb_z) = pla1_out[3];
    g.wire_east(eb_x, 92, 1, eb_z);
    g.set_on_stone(92, 1, eb_z - 1, rep("south", 1)); // refresh SS=15 after corner!
    g.wire_north(92, 1, eb_z - 2, 0);
    g.set_on_stone(91, 1, 0, rep("east", 1)); // refresh SS=15 after North->West corner!
    g.wire_west(90, 78, 1, 0);
    g.set_on_stone(77, 1, 0, rep("east", 1));
    g.set(76, 0, 0, STONE);
    g.set(76, 1, 0, BULB_OFF); // HALT copper-bulb latch!
    g.set_on_stone(75, 1, 0, comp_cmp("east"));
    g.set(74, 0, 0, STONE);
    g.set(74, 1, 0, STONE);
    g.set(74, 2, 0, LAMP_OFF); // LIVE_HALT_LAMP!
    g.wire_west(73, 69, 1, 0);
    g.set_on_stone(69, 1, 1, WIRE);
    g.set_on_stone(69, 1, 2, WIRE);

    // =========================================================================
    // STAGE 4: 4-Bit `waxed_copper_bulb` Register `x1[0..3]` + Load/XOR ALU (`PLA_2`)
    // Placed at x0 = 70, z0 = 68 (10 inputs at 8-block pitch: z = 68, 76, ..., 140):
    //   0 (z=68):  is_xori (inner planar route from pla1_out[1] at (80,1,58)!)
    //   1 (z=76):  is_addi (outer planar route from pla1_out[0] at (77,1,58)!)
    //   2..5 (z=84, 92, 100, 108): imm[0..3] (from lanes 5..8 at y=3, delay-matched!)
    //   6..9 (z=116, 124, 132, 140): q[0..3] (feedback from x1[0..3] bulbs at z=159!)
    // =========================================================================
    // Planar 0-crossing routes (exact 3 delay=1 reps = 6 gt each, max wire span <= 11 blocks!):
    //   - `is_addi` (x=77, West-most): South z=58..62 -> rep(east,1) at x=76 -> West x=75..66 -> rep(north,1) at z=63 -> South z=64..76 -> rep(west,1) at x=69
    let (ad_x, _, ad_z) = pla1_out[0]; // (77, 1, 58)
    g.wire_south(ad_x, 1, ad_z, 62);
    g.set_on_stone(76, 1, 62, rep("east", 1));
    g.wire_west(75, 66, 1, 62);
    g.set_on_stone(66, 1, 63, rep("north", 1));
    g.wire_south(66, 1, 64, 76);
    g.set_on_stone(67, 1, 76, WIRE);
    g.set_on_stone(68, 1, 76, WIRE);
    g.set_on_stone(69, 1, 76, rep("west", 1));

    //   - `is_xori` (x=80, East-most): South z=58..64 -> rep(east,1) at x=79 -> West x=78..68 -> rep(north,1) at z=65 -> South z=66..68 -> rep(west,1) at x=69
    let (xo_x, _, xo_z) = pla1_out[1]; // (80, 1, 58)
    g.wire_south(xo_x, 1, xo_z, 64);
    g.set_on_stone(79, 1, 64, rep("east", 1));
    g.wire_west(78, 68, 1, 64);
    g.set_on_stone(68, 1, 65, rep("north", 1));
    g.wire_south(68, 1, 66, 68);
    g.set_on_stone(69, 1, 68, rep("west", 1));

    // Route `imm[0..3]` (lanes 5..8, z_bus = 30, 34, 38, 42 on y = 3 at x = 55) East on y=3
    // to x_col = 64, 62, 60, 58, South to z=54, step down to y=1 at z=55..57, then South to z_dst!
    // Every segment <= 11 blocks so SS never attenuates to 0!
    // Total matched delay from x=55 to PLA_2 input (x=70) (including +2 gt for extra rep on is_addi/is_xori):
    //   k=0: 28 gt (14 rt), k=1: 30 gt (15 rt), k=2: 30 gt (15 rt), k=3: 32 gt (16 rt)
    for k in 0..4usize {
        let z_bus = 30 + (k as i32) * 4;
        let x_col = 64 - (k as i32) * 2; // 64, 62, 60, 58
        let z_dst = 84 + (k as i32) * 8; // 84, 92, 100, 108

        // Run East on y=3 (TOP_SLAB) from x=56 to x_col with 1 rep(1) at x=57 (+2 gt, refreshes SS=15!)
        for x in 56..=x_col {
            if x == 57 {
                g.set_on_slab(x, 3, z_bus, rep("west", 1));
            } else {
                g.set_on_slab(x, 3, z_bus, WIRE);
            }
        }
        // Turn South on y=3 (TOP_SLAB) from z_bus+1 to z=54 (+4 gt total; k=0,1 split at z=37/39 & z=46 so max span <= 11!)
        for z in (z_bus + 1)..=54 {
            let d = if (k == 0 && (z == 37 || z == 46)) || (k == 1 && (z == 39 || z == 46)) {
                Some(1)
            } else if k >= 2 && z == 46 {
                Some(2)
            } else {
                None
            };
            if let Some(delay) = d {
                g.set_on_slab(x_col, 3, z, rep("north", delay));
            } else {
                g.set_on_slab(x_col, 3, z, WIRE);
            }
        }
        // Step down cleanly y=3 -> y=2 -> y=1 at z = 55..57 (total so far = 6 gt = 3 rt)
        g.set(x_col, 2, 55, STONE);
        g.set(x_col, 3, 55, WIRE);
        g.set(x_col, 1, 56, STONE);
        g.set(x_col, 2, 56, WIRE);
        g.set_on_stone(x_col, 1, 57, WIRE);

        // Remaining delay along z=58..=z_dst and x=x_col+1..=69 (+1 rt vs before to match extra is_addi/is_xori rep!):
        //   k=0: need 11 rt -> z=59(4), z=69(3), z=79(2), x=66(1), x=69(1) = 11 rt (total 14 rt = 28 gt!)
        //   k=1: need 12 rt -> z=59(4), z=69(3), z=79(2), z=88(2), x=69(1) = 12 rt (total 15 rt = 30 gt!)
        //   k=2: need 12 rt -> z=59(4), z=69(3), z=79(2), z=89(1), z=98(1), x=69(1) = 12 rt (total 15 rt = 30 gt!)
        //   k=3: need 13 rt -> z=59(4), z=69(3), z=79(2), z=89(1), z=98(1), z=106(1), x=69(1) = 13 rt (total 16 rt = 32 gt!)
        for z in 58..=z_dst {
            let d = match (k, z) {
                (_, 59) => Some(4),
                (_, 69) => Some(3),
                (_, 79) => Some(2),
                (1, 88) => Some(2),
                (2 | 3, 89) => Some(1),
                (2 | 3, 98) => Some(1),
                (3, 106) => Some(1),
                _ => None,
            };
            if let Some(delay) = d {
                g.set_on_stone(x_col, 1, z, rep("north", delay));
            } else {
                g.set_on_stone(x_col, 1, z, WIRE);
            }
        }
        for x in (x_col + 1)..=69 {
            let d = if (k == 0 && (x == 66 || x == 69)) || (k >= 1 && x == 69) {
                Some(1)
            } else {
                None
            };
            if let Some(delay) = d {
                g.set_on_stone(x, 1, z_dst, rep("west", delay));
            } else {
                g.set_on_stone(x, 1, z_dst, WIRE);
            }
        }
    }

    // Note input 0 = is_xori, input 1 = is_addi, inputs 2..5 = imm[0..3],
    // inputs 6..9 = q[3], q[2], q[1], q[0] (reversed so West feedback rings are 100% planar!).
    let pla2_terms: [&[(usize, bool)]; 12] = [
        // bit 0 (px0 -> q[0] at input 9)
        &[(0, true), (2, true)],
        &[(1, true), (2, true), (9, false)],
        &[(1, true), (2, false), (9, true)],
        // bit 1 (px1 -> q[1] at input 8)
        &[(0, true), (3, true)],
        &[(1, true), (3, true), (8, false)],
        &[(1, true), (3, false), (8, true)],
        // bit 2 (py0 -> q[2] at input 7)
        &[(0, true), (4, true)],
        &[(1, true), (4, true), (7, false)],
        &[(1, true), (4, false), (7, true)],
        // bit 3 (py1 -> q[3] at input 6)
        &[(0, true), (5, true)],
        &[(1, true), (5, true), (6, false)],
        &[(1, true), (5, false), (6, true)],
    ];
    let pla2_out = emit_pla(
        &mut g,
        &PlaSpec {
            x0: 70,
            z0: 68,
            num_inputs: 10,
            terms: &pla2_terms,
        },
    );
    // pla2_out sits at `(77 + p*3, 1, 156)`.
    // x1[0..3] copper bulbs sit at `(77 + 9*i, 1, 159)` = `live_reg_x1_pos(i)`!
    for i in 0..4usize {
        let (rx, _, rz) = live_reg_x1_pos(i); // (77 + 9*i, 1, 159)
        let x0_t = pla2_out[3 * i].0;
        let x2_t = pla2_out[3 * i + 2].0;
        for t in 0..3 {
            let (tx, _, tz) = pla2_out[3 * i + t];
            g.set_on_stone(tx, 1, tz, WIRE);
        }
        for x in x0_t..=x2_t {
            g.set_on_stone(x, 1, 157, WIRE);
        }
        g.set_on_stone(rx, 1, rz - 1, rep("north", 1));
        g.set(rx, 0, rz, STONE);
        g.set(rx, 1, rz, BULB_OFF);
        // Direct adjacent comparator (mc-tick-jit native!) -> STONE at (rx, 1, 161)
        g.set_on_stone(rx, 1, rz + 1, comp_cmp("north"));
        g.set(rx, 0, rz + 2, STONE);
        g.set(rx, 1, rz + 2, STONE);

        // (a) West Feedback on y = 1 (nested concentric rings -> 100% planar, 0 crossings!):
        //     i=0 (innermost z=162, x=56) -> South-most PLA_2 input z=140 (input 9 = q[0])
        //     i=3 (outermost z=168, x=50) -> North-most PLA_2 input z=116 (input 6 = q[3])
        let z_fb = 162 + (i as i32) * 2;
        let x_fb = 56 - (i as i32) * 2;
        let z_p2_in = 140 - (i as i32) * 8;
        g.wire_south(rx, 1, 162, z_fb);
        g.set_on_stone(rx - 1, 1, z_fb, rep("east", 1));
        g.wire_west(rx - 2, x_fb, 1, z_fb);
        g.set_on_stone(x_fb, 1, z_fb - 1, rep("south", 1));
        g.wire_north(x_fb, 1, z_fb - 2, z_p2_in);
        g.set_on_stone(x_fb + 1, 1, z_p2_in, rep("west", 1));
        g.wire_east(x_fb + 2, 68, 1, z_p2_in);
        g.set_on_stone(69, 1, z_p2_in, rep("west", 1));

        // (b) East Forward on y = 3 (TOP_SLAB, refresh SS=15 at every corner!):
        let z_fw = 168 - (i as i32) * 2;
        let x_turn = 124 - (i as i32) * 2;
        let z_p3_rev = 100 - (i as i32) * 8; // i=0 -> 100, i=1 -> 92, i=2 -> 84, i=3 -> 76

        g.set(rx, 2, 161, WIRE);
        g.wire_south_slab(rx, 3, 162, z_fw);
        g.set_on_slab(rx + 1, 3, z_fw, rep("west", 1));
        g.wire_east_slab(rx + 2, x_turn, 3, z_fw);
        g.set(x_turn, 2, z_fw - 1, STONE);
        g.set(x_turn, 3, z_fw - 1, WIRE);
        g.set(x_turn, 1, z_fw - 2, STONE);
        g.set(x_turn, 2, z_fw - 2, WIRE);
        g.set_on_stone(x_turn, 1, z_fw - 3, WIRE);
        g.set_on_stone(x_turn, 1, z_fw - 4, rep("south", 1));
        g.wire_north(x_turn, 1, z_fw - 5, z_p3_rev);
        if x_turn < 124 {
            g.set_on_stone(x_turn + 1, 1, z_p3_rev, rep("west", 1));
            if x_turn + 2 <= 124 {
                g.wire_east(x_turn + 2, 124, 1, z_p3_rev);
            }
        }
        g.set_on_stone(125, 1, z_p3_rev, rep("west", 1));
    }

    // =========================================================================
    // STAGE 5: 4-to-16 MMIO Plot Decoder (`PLA_3`) at x0 = 126, z0 = 68 +
    //          Visible 4×4 `waxed_copper_bulb` Display Wall at z = 136!
    // Inputs to PLA_3 (8-block pitch: z = 68, 76, 84, 92, 100):
    //   0 (z=68):  is_sw (PLOT_STROBE from pla1_out[2] at (83, 1, 58))
    //   1 (z=76):  q[3]  (py1)
    //   2 (z=84):  q[2]  (py0)
    //   3 (z=92):  q[1]  (px1)
    //   4 (z=100): q[0]  (px0)
    // =========================================================================
    let (sw_x, _, sw_z) = pla1_out[2]; // (83, 1, 58)
    g.wire_south(sw_x, 1, sw_z, 60);
    g.wire_east(sw_x, 124, 1, 60);
    g.wire_south(124, 1, 60, 68);
    g.set_on_stone(125, 1, 68, rep("west", 1));

    let mut pla3_owned: Vec<Vec<(usize, bool)>> = Vec::with_capacity(16);
    for py in 0..LIVE_DISP_H {
        for px in 0..LIVE_DISP_W {
            pla3_owned.push(vec![
                (0, true),                 // is_sw == 1
                (1, ((py >> 1) & 1) != 0), // q[3] == py1
                (2, (py & 1) != 0),        // q[2] == py0
                (3, ((px >> 1) & 1) != 0), // q[1] == px1
                (4, (px & 1) != 0),        // q[0] == px0
            ]);
        }
    }
    let pla3_refs: Vec<&[(usize, bool)]> = pla3_owned.iter().map(Vec::as_slice).collect();
    let pla3_out = emit_pla(
        &mut g,
        &PlaSpec {
            x0: 126,
            z0: 68,
            num_inputs: 5,
            terms: &pla3_refs,
        },
    );
    // pla3_out sits at `(133 + p * 3, 1, 116)`.

    // Visible 4×4 waxed_copper_bulb display wall framed in black_concrete at x = 181..189, z = 136!
    // Placed strictly East of all PLA_3 outputs (`x = 133..178`) so all 16 wires route 100% planar!
    for y in 1..=9 {
        for x in 181..=189 {
            g.set(x, y, 136, BLACK);
        }
    }
    for py in 0..LIVE_DISP_H {
        let y_row = 2 + ((LIVE_DISP_H - 1 - py) as i32) * 2; // 8, 6, 4, 2
        for px in 0..LIVE_DISP_W {
            let p = py * LIVE_DISP_W + px;
            let (ox, _, oz) = pla3_out[p]; // (133 + p*3, 1, 116)
            let (dx, dy, dz) = live_display_pixel_pos(px, py); // (182 + 2*px, y_row, 136)
            debug_assert_eq!(dy, y_row);

            // Solid-block stairs from y = 1 up to y_row (`z = 116..=123`)
            g.set_on_stone(ox, 1, oz, WIRE);
            for step in 1..=(y_row - 1) {
                let sz = oz + step;
                let sy = 1 + step;
                g.set(ox, sy - 1, sz, STONE);
                g.set(ox, sy, sz, WIRE);
            }
            let z_top = oz + (y_row - 1);
            // Reverse Z stagger (`px=3 -> 126`, `px=2 -> 128`, `px=1 -> 130`, `px=0 -> 132`):
            // outer `px=0` stays strictly South of `px=1..3` and strictly West of `184..188` -> 0 crossings!
            let z_turn = 132 - (px as i32) * 2;
            g.set_on_slab(ox, y_row, z_top + 1, rep("north", 1));
            if z_top + 2 <= z_turn {
                g.wire_south_slab(ox, y_row, z_top + 2, z_turn);
            }
            g.set_on_slab(ox + 1, y_row, z_turn, rep("west", 1));
            g.wire_east_slab(ox + 2, dx, y_row, z_turn);
            g.set_on_slab(dx, y_row, z_turn + 1, rep("north", 1));
            if z_turn + 2 <= dz - 2 {
                g.wire_south_slab(dx, y_row, z_turn + 2, dz - 2);
            }
            g.set_on_slab(dx, y_row, dz - 1, rep("north", 1));
            g.set(dx, y_row, dz, BULB_OFF);
        }
    }

    // Materialize into UniversalSchematic (0-origin)
    let max_x = g.cells.keys().map(|p| p.0).max().unwrap_or(0);
    let max_y = g.cells.keys().map(|p| p.1).max().unwrap_or(0);
    let max_z = g.cells.keys().map(|p| p.2).max().unwrap_or(0);
    let mut schem = UniversalSchematic::new("riscv_teapot_live_core".to_string());
    schem.ensure_bounds((0, 0, 0), (max_x, max_y, max_z));

    let mut cache: HashMap<String, BlockState> = HashMap::new();
    for (&(x, y, z), desc) in &g.cells {
        let bs = cache.entry(desc.clone()).or_insert_with(|| {
            BlockState::from_block_string(desc).unwrap_or_else(|_| BlockState::new(desc))
        });
        schem.set_block(x, y, z, bs);
    }
    schem
}

/// Reflash ONLY the 320 `waxed_copper_bulb` IMEM bits of an existing `riscv_teapot_live_core.schem`
/// in-place (zero other blocks modified!).
pub fn flash_live_core_imem(schem: &mut UniversalSchematic, imem: &[u32]) {
    let on = BlockState::from_block_string(BULB_ON).unwrap();
    let off = BlockState::from_block_string(BULB_OFF).unwrap();
    for w in 0..LIVE_IMEM_WORDS {
        let word = imem.get(w).copied().unwrap_or(0);
        for b in 0..32usize {
            let (x, y, z) = live_imem_bit_pos(w, b);
            schem.set_block(x, y, z, if ((word >> b) & 1) != 0 { &on } else { &off });
        }
    }
}

/// Read back all `LIVE_IMEM_WORDS` 32-bit RV32I instructions stored in the live core's copper bulbs.
pub fn read_live_core_imem(schem: &UniversalSchematic) -> Vec<u32> {
    let mut out = vec![0u32; LIVE_IMEM_WORDS];
    for (w, slot) in out.iter_mut().enumerate() {
        let mut word = 0u32;
        for b in 0..32usize {
            let (x, y, z) = live_imem_bit_pos(w, b);
            if schem
                .get_block(x, y, z)
                .is_some_and(|bs| bs.to_string().contains("lit=true"))
            {
                word |= 1u32 << b;
            }
        }
        *slot = word;
    }
    out
}

/// Load a `UniversalSchematic` directly into a real `mc-tick::Simulation` with full vanilla
/// placement ordering, `onPlace`, and initial settle (zero RTL shortcut!).
pub fn load_schematic_into_mc_tick(
    schem: &UniversalSchematic,
    settle_ticks: u64,
) -> Result<Simulation, String> {
    let mut palette: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut blocks: Vec<(Pos, usize)> = Vec::new();
    let mut max_x = 0i32;
    let mut max_y = 0i32;
    let mut max_z = 0i32;

    for (pos, bs) in schem.iter_blocks() {
        if bs.name == "minecraft:air" {
            continue;
        }
        max_x = max_x.max(pos.x);
        max_y = max_y.max(pos.y);
        max_z = max_z.max(pos.z);
        let desc = bs.to_string();
        let entry = *index.entry(desc.clone()).or_insert_with(|| {
            palette.push(desc);
            palette.len() - 1
        });
        blocks.push((Pos::new(pos.x, pos.y, pos.z), entry));
    }

    let structure = mc_tick::Structure {
        experimental_minecarts: false,
        experimental_redstone: false,
        creaking_hearts: Vec::new(),
        size: (max_x + 1, max_y + 1, max_z + 1),
        data_version: None,
        palette,
        blocks,
        inventories: Vec::new(),
        inventory_blocked_slots: Vec::new(),
        comparator_outputs: Vec::new(),
        block_entities: Vec::new(),
        commands: Vec::new(),
        entities: Vec::new(),
        item_entities: Vec::new(),
    };

    let mut sim = Simulation::new(structure.bounds(4));
    {
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, Pos::new(0, 0, 0));
    }
    for descriptor in nucleation_hdl::verify::extra_states() {
        sim.registry_mut()
            .intern(&descriptor)
            .map_err(|e| format!("interning {descriptor}: {e:?}"))?;
    }
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, Pos::new(0, 0, 0));
        *sim.behaviours_mut() = table;
    }
    if let Some(report) = sim.unknown_report() {
        return Err(format!("blocks without mc-tick behaviour: {report}"));
    }
    {
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    let order = structure.placement_order(
        mc_tick::vanilla::is_collision_full_cube,
        mc_tick::vanilla::has_dynamic_shape,
    );
    sim.place_on_place(&order);
    sim.settle_with_order(&order);
    sim.record();
    sim.run_until_quiescent(settle_ticks);
    Ok(sim)
}

/// Read the 4×4 visible `waxed_copper_bulb` display pixels directly from a running `mc-tick` world!
pub fn read_live_display_from_mc_tick(sim: &Simulation) -> [[bool; LIVE_DISP_W]; LIVE_DISP_H] {
    let mut grid = [[false; LIVE_DISP_W]; LIVE_DISP_H];
    for (py, row) in grid.iter_mut().enumerate() {
        for (px, cell) in row.iter_mut().enumerate() {
            let (x, y, z) = live_display_pixel_pos(px, py);
            let id = sim.world().get(Pos::new(x, y, z));
            *cell = sim
                .registry()
                .descriptor(id)
                .is_some_and(|d| d.contains("lit=true"));
        }
    }
    grid
}

/// Read the live `HALT_LAMP` state directly from a running `mc-tick` world.
pub fn read_live_halt_lamp(sim: &Simulation) -> bool {
    let (x, y, z) = LIVE_HALT_LAMP;
    let id = sim.world().get(Pos::new(x, y, z));
    sim.registry()
        .descriptor(id)
        .is_some_and(|d| d.contains("lit=true"))
}

/// Read the live 4-bit register `x1[0..3]` directly from the physical `waxed_copper_bulb`s in `mc-tick`.
pub fn read_live_reg_x1(sim: &Simulation) -> u8 {
    let mut val = 0u8;
    for b in 0..4usize {
        let (x, y, z) = live_reg_x1_pos(b);
        let id = sim.world().get(Pos::new(x, y, z));
        if sim
            .registry()
            .descriptor(id)
            .is_some_and(|d| d.contains("lit=true"))
        {
            val |= 1u8 << b;
        }
    }
    val
}
