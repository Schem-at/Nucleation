//! Physical, zero-crosstalk, minimum-glass support tiles for the IEEE-754 `binary32` FPU:
//!
//! - [`RomBank32`]: Compact 2Y-pitched folded 32-bit ROM bank (up to 256 words per bank,
//!   dual-sided 64-word sub-banks at 4-block X pitch, built-in 2-bit bank select or `en` gating,
//!   Wire-OR safe `q[32]` on the East face).
//! - [`MicroDecoder`]: 32-bit micro-instruction decoder (`insn[32], done, reset` -> all unit
//!   enables, ALU/shifter/bitwise controls, `imm10[10]`, `rs1/rs2/rd[4]`, `br_cond[2]`, `inp_sel[2]`,
//!   `is_br`, `is_jal`, `is_jr`, `is_halt`, and `rf_we` with `r0` write suppression).
//! - [`CcaPost32`]: Post-processor for `CarryCancelAdder::alu(33)` providing `en_cca_wb` output
//!   gating, `SLTU` bit-32 borrow writeback, `LDC` 8-bit address tap, 32-bit zero-detect, and
//!   4-way branch condition evaluation (`EQ`, `NE`, `LTU`, `GEU`).
//! - [`InpMux32`]: External FPU input port multiplexer (`a[32], b[32], op[3], sel[2], en` -> `y[32]`).
//! - [`PcCtrl10`]: 10-bit carry-lookahead PC incrementer (`pc + 1`), gated `JAL` writeback,
//!   3-way next-PC mux (`pc+1`, `imm10`, `rs1[9:0]`), and `pc_stall`/`y_stall`/`done_next` logic.
//! - [`ClockResetHub`]: Top-level external `clk`/`reset` lever hub for declarative fanout via
//!   [`nucleation_hdl::AutoBoardPlanner`].

use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST, TORCH},
    routing::{BoardRouter, Dir},
    HdlError, Tile,
};

const SOLID: &str = "minecraft:light_gray_concrete";
const GLASS: &str = "minecraft:glass";
const ACCENT: &str = "minecraft:orange_concrete";
const SUBTRACT_WEST: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";
const SUBTRACT_NORTH: &str = "minecraft:comparator[facing=north,mode=subtract,powered=false]";
const SUBTRACT_SOUTH: &str = "minecraft:comparator[facing=south,mode=subtract,powered=false]";
const WALL_TORCH_EAST: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";
const WALL_TORCH_SOUTH: &str = "minecraft:redstone_wall_torch[facing=south,lit=true]";
const WALL_TORCH_NORTH: &str = "minecraft:redstone_wall_torch[facing=north,lit=true]";

const CTL_SEG_BITS: usize = 5;

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

// ============================================================================
// Shared Low-Level DRC-Clean Tile Builder
// ============================================================================

struct TileBuilder {
    tile: Tile,
    floor: &'static str,
}

impl TileBuilder {
    fn new(floor: &'static str) -> Self {
        Self {
            tile: Tile::default(),
            floor,
        }
    }

    fn put(&mut self, p: Point, state: &str) -> Result<(), HdlError> {
        if let Some(old) = self.tile.build.cells.insert(p, state.to_owned()) {
            return Err(err(format!(
                "FPU tile collision at {p:?}: {old} vs {state}"
            )));
        }
        Ok(())
    }

    fn put_if_empty(&mut self, p: Point, state: &str) {
        self.tile
            .build
            .cells
            .entry(p)
            .or_insert_with(|| state.to_owned());
    }

    fn on_solid(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), self.floor)?;
        self.put((x, y, z), state)
    }

    fn on_glass(&mut self, (x, y, z): Point, state: &str) -> Result<(), HdlError> {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), state)
    }

    fn dust_solid(&mut self, p: Point, net: &str) -> Result<(), HdlError> {
        self.on_solid(p, DUST)?;
        self.tile.build.labels.insert(p, net.to_owned());
        Ok(())
    }

    fn dust_glass(&mut self, p: Point, net: &str) -> Result<(), HdlError> {
        self.on_glass(p, DUST)?;
        self.tile.build.labels.insert(p, net.to_owned());
        Ok(())
    }

    /// Place an input solid block at `block_pos` with a wall lever on `face` (`west`/`north`/`south`).
    fn pin(&mut self, name: &str, block_pos: Point, face: &str) -> Result<Point, HdlError> {
        self.put(block_pos, self.floor)?;
        let lp = match face {
            "west" => (block_pos.0 - 1, block_pos.1, block_pos.2),
            "south" => (block_pos.0, block_pos.1, block_pos.2 + 1),
            "north" => (block_pos.0, block_pos.1, block_pos.2 - 1),
            "east" => (block_pos.0 + 1, block_pos.1, block_pos.2),
            _ => unreachable!("unsupported lever face {face}"),
        };
        self.put(
            lp,
            &format!("minecraft:lever[face=wall,facing={face},powered=false]"),
        )?;
        self.tile.inputs.entry(name.to_owned()).or_default().push(lp);
        Ok(lp)
    }

    fn output(&mut self, name: &str, p: Point) {
        self.tile.outputs.entry(name.to_owned()).or_default().push(p);
    }

    /// Flat east/west wire at fixed `(y, z)` from `x0` to `x1` inclusive, inserting repeaters
    /// every 14 dust cells.
    fn flat_x(
        &mut self,
        x0: i32,
        x1: i32,
        y: i32,
        z: i32,
        net: &str,
    ) -> Result<(), HdlError> {
        let step = if x1 >= x0 { 1 } else { -1 };
        let rep_from = if step > 0 { "west" } else { "east" };
        let mut x = x0;
        let mut run = 0usize;
        let mut seg = 0usize;
        loop {
            if run == 12 && x != x1 {
                self.on_solid((x, y, z), &repeater(rep_from))?;
                run = 0;
                seg += 1;
            } else {
                let lbl = if seg == 0 {
                    net.to_owned()
                } else {
                    format!("{net}_x{seg}")
                };
                self.dust_solid((x, y, z), &lbl)?;
                run += 1;
            }
            if x == x1 {
                break;
            }
            x += step;
        }
        Ok(())
    }

    /// Flat north/south wire at fixed `(x, y)` from `z0` to `z1` inclusive, inserting repeaters
    /// every 14 dust cells.
    fn flat_z(
        &mut self,
        x: i32,
        y: i32,
        z0: i32,
        z1: i32,
        net: &str,
    ) -> Result<(), HdlError> {
        let step = if z1 >= z0 { 1 } else { -1 };
        let rep_from = if step > 0 { "north" } else { "south" };
        let mut z = z0;
        let mut run = 0usize;
        let mut seg = 0usize;
        loop {
            if run == 12 && z != z1 {
                self.on_solid((x, y, z), &repeater(rep_from))?;
                run = 0;
                seg += 1;
            } else {
                let lbl = if seg == 0 {
                    net.to_owned()
                } else {
                    format!("{net}_z{seg}")
                };
                self.dust_solid((x, y, z), &lbl)?;
                run += 1;
            }
            if z == z1 {
                break;
            }
            z += step;
        }
        Ok(())
    }

    /// 5-bit-per-repeater vertical control riser (`y = 0, 2, ..., 2*(width-1)`), identical to
    /// `CarryCancelAdder::emit_fast_riser`. Driven at `at(0, -2, 0)` (expected `SS = 15`).
    /// Taps sit at `at(0, 2 * i, 0)` for all `i in 0..width`.
    fn emit_fast_riser(
        &mut self,
        prefix: &str,
        width: usize,
        at: impl Fn(i32, i32, i32) -> Point,
        dirs: [&str; 2],
    ) -> Result<(), HdlError> {
        let seg0_net = format!("{prefix}_s0");
        self.dust_glass(at(0, -2, 0), &seg0_net)?;
        self.dust_glass(at(1, -1, 0), &seg0_net)?;

        for i in 0..width {
            let y = 2 * i as i32;
            let seg = i / CTL_SEG_BITS;
            let ret = seg % 2 == 1;
            let src_u = if ret { 4 } else { 0 };
            let seg_net = format!("{prefix}_s{seg}");

            if i > 0 {
                self.dust_glass(at(src_u, y - 1, 1), &seg_net)?;
            }

            let is_transfer = i + 1 < width && i % CTL_SEG_BITS == CTL_SEG_BITS - 1;
            if !ret {
                self.dust_glass(at(0, y, 0), &seg_net)?;
                if is_transfer {
                    let next_net = format!("{prefix}_s{}", seg + 1);
                    self.dust_solid(at(1, y, 0), &seg_net)?;
                    self.dust_solid(at(2, y, 0), &seg_net)?;
                    self.on_solid(at(3, y, 0), &repeater(dirs[0]))?;
                    self.dust_glass(at(4, y, 0), &next_net)?;
                }
            } else {
                self.dust_glass(at(4, y, 0), &seg_net)?;
                if is_transfer {
                    let next_net = format!("{prefix}_s{}", seg + 1);
                    self.dust_solid(at(3, y, 0), &seg_net)?;
                    self.dust_solid(at(2, y, 0), &seg_net)?;
                    self.on_solid(at(1, y, 0), &repeater(dirs[1]))?;
                    self.dust_glass(at(0, y, 0), &next_net)?;
                } else {
                    for u in (0..4).rev() {
                        self.dust_solid(at(u, y, 0), &seg_net)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Flat Sum-of-Products (SOP) decoder plane running on solid concrete (0 glass except
    /// 1-block mismatch glass steps).
    ///
    /// - Input rails run SOUTH along `+Z` at `x_in(i) = x0 + 4 * i`, `y = y_base`,
    ///   for `z = z0 - 1 ..= z_last + 2`. Caller feeds each input at `(x0 + 4 * i, y_base, z0 - 2)`.
    /// - Row `r` sits at `z_r = z0 + row_pitch * r` (`row_pitch >= 4`, use `5` if followed by an OR matrix).
    /// - Row `r` collector bar runs East at `y = y_base + 4`, `z = z_r`, `x = x_start..=x_end`,
    ///   producing active-low `!match[r]` (0 iff all specified input conditions match).
    /// - When `invert_rows` is true, appends a wall-torch inverter at `(x_end + 1, y_base + 4, z_r)` ->
    ///   active-high `match[r]` dust at `(x_end + 3, y_base + 4, z_r)`!
    ///   Returns `(out_x, y_base + 4)` where row `r` output dust lives at `(out_x, y_base + 4, z0 + row_pitch * r)`.
    #[allow(clippy::too_many_arguments)]
    fn emit_sop_rows(
        &mut self,
        prefix: &str,
        num_inputs: usize,
        rows: &[Vec<Option<bool>>],
        x0: i32,
        y_base: i32,
        z0: i32,
        row_pitch: i32,
        invert_rows: bool,
    ) -> Result<(i32, i32), HdlError> {
        let z_last = z0 + row_pitch * (rows.len().saturating_sub(1) as i32);
        let z_rail_end = z_last + 1;

        // 1. Vertical (+Z) input rails at `x = x0 + 4 * i`, `y = y_base`.
        //    Taps read at `z = z_r` (for expect 1) or `z = z_r + 1` (for expect 0).
        //    Place repeaters strictly on `z = z_r - 1` (never a tap!) whenever distance >= 10.
        for i in 0..num_inputs {
            let x = x0 + 4 * i as i32;
            let mut seg = 0usize;
            let mut dist = 0usize;
            for z in (z0 - 1)..=z_rail_end {
                let is_gap = z >= z0 && (z - z0).rem_euclid(row_pitch) == row_pitch - 1;
                if is_gap && dist >= 9 && z < z_rail_end - 1 {
                    self.on_solid((x, y_base, z), &repeater("north"))?;
                    dist = 0;
                    seg += 1;
                } else {
                    self.dust_solid((x, y_base, z), &format!("{prefix}_in{i}_s{seg}"))?;
                    dist += 1;
                }
            }
        }

        // 2. Per-row mismatch torches + eastbound collector bar at `y_coll = y_base + 4`.
        let x_coll_start = x0 + 2;
        let x_coll_end = x0 + 4 * (num_inputs as i32 - 1) + 3;
        let y_coll = y_base + 4;

        for (r, cond) in rows.iter().enumerate() {
            let z_r = z0 + row_pitch * r as i32;
            for (i, &expect_opt) in cond.iter().enumerate() {
                let Some(expect) = expect_opt else {
                    continue;
                };
                let x = x0 + 4 * i as i32;
                if expect {
                    // Expect 1 -> glass step at `(x + 1, y_base, z_r)` powers `(x + 2, y_base + 1, z_r)` ->
                    // turns OFF torch `(x + 2, y_base + 2, z_r)` when input == 1.
                    // Wait: dust at `(x + 1, y_base + 1, z_r)` on GLASS reads rail `(x, y_base, z_r)`!
                    // Label it with the rail's exact net label at `(x, y_base, z_r)` so 0 crosstalk!
                    let rail_lbl = self
                        .tile
                        .build
                        .labels
                        .get(&(x, y_base, z_r))
                        .cloned()
                        .unwrap_or_else(|| format!("{prefix}_in{i}_s0"));
                    self.dust_glass((x + 1, y_base + 1, z_r), &rail_lbl)?;
                    self.put((x + 2, y_base + 1, z_r), ACCENT)?;
                    self.put((x + 2, y_base + 2, z_r), TORCH)?;
                } else {
                    // Expect 0 -> dust spur `(x + 1, y_base, z_r + 1)` powers `(x + 2, y_base, z_r + 1)` ->
                    // turns OFF wall torch `(x + 2, y_base, z_r)` -> turns ON standing torch `(x + 2, y_base + 2, z_r)` when input == 1!
                    let rail_lbl = self
                        .tile
                        .build
                        .labels
                        .get(&(x, y_base, z_r + 1))
                        .cloned()
                        .unwrap_or_else(|| format!("{prefix}_in{i}_s0"));
                    self.dust_solid((x + 1, y_base, z_r + 1), &rail_lbl)?;
                    self.put((x + 2, y_base, z_r + 1), ACCENT)?;
                    self.put((x + 2, y_base, z_r), WALL_TORCH_NORTH)?;
                    self.put((x + 2, y_base + 1, z_r), ACCENT)?;
                    self.put((x + 2, y_base + 2, z_r), TORCH)?;
                }
            }

            // Collector bar at `y_coll = y_base + 4`, `z = z_r`, `x = x_coll_start..=x_coll_end`.
            // Place repeaters only on `x % 4 == 0` (never directly over a torch at `x0 + 4*i + 2`!).
            let mut seg = 0usize;
            let mut dist = 0usize;
            for x in x_coll_start..=x_coll_end {
                let over_torch = (x - x0).rem_euclid(4) == 2;
                if !over_torch && dist >= 12 && x < x_coll_end - 1 {
                    self.on_solid((x, y_coll, z_r), &repeater("west"))?;
                    dist = 0;
                    seg += 1;
                } else {
                    self.dust_solid((x, y_coll, z_r), &format!("{prefix}_r{r}_c{seg}"))?;
                    dist += 1;
                }
            }

            if invert_rows {
                // Solid block at `x_coll_end + 1`, wall torch facing east at `x_coll_end + 2`,
                // active-high dust at `x_coll_end + 3`.
                self.put((x_coll_end + 1, y_coll, z_r), ACCENT)?;
                self.put((x_coll_end + 2, y_coll, z_r), WALL_TORCH_EAST)?;
                self.dust_solid((x_coll_end + 3, y_coll, z_r), &format!("{prefix}_m{r}"))?;
            }
        }

        let out_x = if invert_rows {
            x_coll_end + 3
        } else {
            x_coll_end
        };
        Ok((out_x, y_coll))
    }

    /// Flat OR-plane east of an `emit_sop_rows(..., row_pitch = 5, invert_rows = true)` block.
    ///
    /// - Extends each row `r` East from `(row_in_x, y_row, z0 + 5*r)` across all output columns.
    /// - Each output column `c` runs South at `x_c = x_or0 + 3 * c`, `y_out = y_row - 2`,
    ///   collecting every row `r` where `cols[c]` contains `r`.
    /// - Returns `(y_out, col_xs, z_exit)` where output `c` dust exits South/East at
    ///   `(col_xs[c], y_out, z_exit)`.
    #[allow(clippy::too_many_arguments)]
    fn emit_or_columns(
        &mut self,
        prefix: &str,
        num_rows: usize,
        cols: &[&[usize]],
        row_in_x: i32,
        y_row: i32,
        z0: i32,
        row_pitch: i32,
    ) -> Result<(i32, Vec<i32>, i32), HdlError> {
        assert!(row_pitch >= 5, "OR matrix requires row_pitch >= 5");
        let x_or0 = row_in_x + 2;
        let x_last = x_or0 + 3 * (cols.len().saturating_sub(1) as i32) + 2;
        let y_out = y_row - 2;
        let z_last_row = z0 + row_pitch * (num_rows.saturating_sub(1) as i32);
        let z_exit = z_last_row + 5;

        // 1. Run each active row `r` East across `row_in_x + 1 ..= x_last` at `y = y_row`.
        //    Place repeaters only on `(x - x_or0) % 3 == 0` (taps sit at `x_c + 1`, never `x_c`!).
        for r in 0..num_rows {
            let z_r = z0 + row_pitch * r as i32;
            let mut seg = 0usize;
            let mut dist = 1usize; // `row_in_x` is already 1 dust cell
            for x in (row_in_x + 1)..=x_last {
                let is_tap_x = x >= x_or0 && (x - x_or0).rem_euclid(3) == 1;
                if !is_tap_x && dist >= 12 && x < x_last - 1 {
                    self.on_solid((x, y_row, z_r), &repeater("west"))?;
                    dist = 0;
                    seg += 1;
                } else {
                    let lbl = if seg == 0 {
                        format!("{prefix}_m{r}")
                    } else {
                        format!("{prefix}_m{r}_s{seg}")
                    };
                    self.dust_solid((x, y_row, z_r), &lbl)?;
                    dist += 1;
                }
            }
        }

        // 2. Run each output column `c` South at `x_c = x_or0 + 3 * c`, `y = y_out`, `z = z0 ..= z_exit`.
        //    Place repeaters strictly on `(z - z0) % row_pitch == 0` (taps land at `z_r + 3`!).
        let mut col_xs = Vec::with_capacity(cols.len());
        for (c, &row_list) in cols.iter().enumerate() {
            let x_c = x_or0 + 3 * c as i32;
            col_xs.push(x_c);
            let mut seg = 0usize;
            let mut dist = 0usize;
            for z in z0..=z_exit {
                let is_rep_slot = z > z0
                    && z < z_exit - 1
                    && (z - z0).rem_euclid(row_pitch) == 0;
                if is_rep_slot && dist >= 10 {
                    self.on_solid((x_c, y_out, z), &repeater("north"))?;
                    dist = 0;
                    seg += 1;
                } else {
                    self.dust_solid((x_c, y_out, z), &format!("{prefix}_or{c}_s{seg}"))?;
                    dist += 1;
                }
            }
            // Drop taps from matching rows `r` into column `c`:
            // `(x_c + 1, y_row, z_r + 1)` repeater("north") -> `(x_c + 1, y_row, z_r + 2)` dust ->
            // `(x_c + 1, y_row - 1, z_r + 3)` dust -> diagonally west down to `(x_c, y_out, z_r + 3)`!
            for &r in row_list {
                let z_r = z0 + row_pitch * r as i32;
                let col_lbl = self
                    .tile
                    .build
                    .labels
                    .get(&(x_c, y_out, z_r + 3))
                    .cloned()
                    .unwrap_or_else(|| format!("{prefix}_or{c}_s0"));
                self.on_solid((x_c + 1, y_row, z_r + 1), &repeater("north"))?;
                self.dust_solid((x_c + 1, y_row, z_r + 2), &col_lbl)?;
                self.dust_solid((x_c + 1, y_row - 1, z_r + 3), &col_lbl)?;
            }
        }

        Ok((y_out, col_xs, z_exit))
    }
}

// ============================================================================
// 1. ClockResetHub: External Top-Level Clock & Reset Lever Hub
// ============================================================================

/// Turn the parallel RAM taps east, keeping one clear lane between
/// words. Only the three low bits of the opcode need to leave the bank.
pub fn build_mmio_args() -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new("minecraft:cyan_concrete");
    b.tile = nucleation_hdl::hardware::Memory::ram()
        .depth(3)
        .word_width(32)
        .parallel_outputs()
        .build()?
        .tile()?;
    for (name, lane, width) in [("q0", 18, 32), ("q1", 14, 32), ("q2", 8, 3)] {
        let taps = b.tile.outputs.remove(name).unwrap();
        for (x, y, z) in taps.into_iter().take(width) {
            let net = format!("{name}_{y}");
            b.on_solid((x, y, z + 1), &repeater("north"))?;
            b.flat_z(x, y, z + 2, lane, &net)?;
            b.on_solid((x + 1, y, lane), &repeater("west"))?;
            b.flat_x(x + 2, 18, y, lane, &net)?;
            b.output(name, (18, y, lane));
        }
    }
    Ok(b.tile)
}

/// Abut the staging registers to the input mux instead of routing
/// another 67 wires through the shared execution channels.
pub fn build_mmio_input() -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new("minecraft:cyan_concrete");
    b.tile = build_inp_mux32()?;
    let bank = BoardRouter::mirror(build_mmio_args()?, 1, -1);
    b.tile.place("args", &bank, (-20, 0, 18))?;
    for (port, word) in [("a", "args.q0"), ("b", "args.q1"), ("op", "args.q2")] {
        let levers = b.tile.inputs.remove(port).unwrap();
        let taps = b.tile.outputs.remove(word).unwrap();
        assert_eq!(levers.len(), taps.len());
        for (pin, (x, y, z)) in levers.into_iter().zip(taps) {
            assert_eq!(pin, (x + 1, y, z));
            b.tile.build.cells.remove(&pin);
            b.on_solid(pin, &repeater("west"))?;
        }
    }
    Ok(b.tile)
}

/// Keep the 32 result bits local. Only DONE crosses the board to this
/// read port. Remove the unused upper status inputs so they stay zero.
pub fn build_mmio_result() -> Result<Tile, HdlError> {
    use nucleation_hdl::hardware::{PipelineReg, WordMux};
    let mut b = TileBuilder::new("minecraft:light_blue_concrete");
    b.tile = PipelineReg::new(32).with_stall().build()?.tile()?;
    let mux = WordMux::new(32).build()?.tile()?;
    b.tile.place("read", &BoardRouter::mirror(mux, 1, -1), (10, 0, 0))?;
    for (x, y, z) in b.tile.inputs.remove("read.a").unwrap() {
        b.tile.build.cells.remove(&(x, y, z));
        b.flat_x(4, x - 1, y, z, &format!("q_{}", y / 2))?;
        b.on_solid((x, y, z), &repeater("west"))?;
    }
    let status = b.tile.inputs.get_mut("read.b").unwrap();
    for p in status.drain(1..) {
        b.tile.build.cells.remove(&p);
    }
    Ok(b.tile)
}

/// Tiny external control hub exposing top-level `clk` and `reset` input levers and buffered
/// `clk_out` / `reset_out` outputs so [`nucleation_hdl::AutoBoardPlanner`] can route the entire
/// clock and reset fanout trees declaratively.
pub fn build_clock_reset_hub() -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new(SOLID);
    b.pin("clk", (1, 0, 0), "west")?;
    b.on_solid((2, 0, 0), &repeater("west"))?;
    b.dust_solid((3, 0, 0), "clk_out")?;
    b.output("clk_out", (3, 0, 0));

    b.pin("reset", (1, 0, 4), "west")?;
    b.on_solid((2, 0, 4), &repeater("west"))?;
    b.dust_solid((3, 0, 4), "reset_out")?;
    b.output("reset_out", (3, 0, 4));

    Ok(b.tile)
}

// ============================================================================
// 2. InpMux32: External Input Port Multiplexer (a[32], b[32], op[3])
// ============================================================================

/// 2Y-pitched gated 3-way external FPU input multiplexer (`0=a[32], 1=b[32], 2=op[3], 3=0`).
///
/// - Inputs: `a[32]` (`z=0`), `b[32]` (`z=4`), `op[3]` (`z=8`), `sel[2]` (`y=-6`), `en[1]` (`y=-6`).
/// - Output: `y[32]` (`z=2`, Wire-OR safe: `en=0` or `sel=3` outputs `0`).
pub fn build_inp_mux32() -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new("minecraft:lime_concrete");
    let rows = vec![
        vec![Some(true), Some(false), Some(false)],
        vec![Some(true), Some(true), Some(false)],
        vec![Some(true), Some(false), Some(true)],
    ];

    b.pin("en", (0, -6, -9), "west")?;
    b.on_solid((1, -6, -9), &repeater("west"))?;
    b.flat_x(2, 4, -6, -9, "inp_en_in")?;
    b.on_solid((4, -6, -8), &repeater("north"))?;

    b.pin("sel", (0, -6, -12), "west")?;
    b.on_solid((1, -6, -12), &repeater("west"))?;
    b.flat_x(2, 8, -6, -12, "inp_s0_in")?;
    b.on_solid((8, -6, -11), &repeater("north"))?;
    b.flat_z(8, -6, -10, -9, "inp_s0_z")?;
    b.on_solid((8, -6, -8), &repeater("north"))?;

    b.pin("sel", (0, -6, -15), "west")?;
    b.on_solid((1, -6, -15), &repeater("west"))?;
    b.flat_x(2, 12, -6, -15, "inp_s1_in")?;
    b.on_solid((12, -6, -14), &repeater("north"))?;
    b.flat_z(12, -6, -13, -9, "inp_s1_z")?;
    b.on_solid((12, -6, -8), &repeater("north"))?;

    let (sop_x, y_coll) = b.emit_sop_rows("inpsop", 3, &rows, 4, -6, -6, 7, false)?;
    assert_eq!(y_coll, -2);
    // Rows at `z = -6` (`!en_a`), `z = +1` (`!en_b`), `z = +8` (`!en_op`).
    // Risers at `x = 20..24`:
    //   `!en_a`:  `z = -2..-3` (feeds `a` comparator at `(20, y, 0)` from north `(20, y, -1)`)
    //   `!en_b`:  `z = +6..+7` (feeds `b` comparator at `(20, y, 4)` from south `(20, y, 5)`)
    //   `!en_op`: `z = +12..+13` (feeds `op` comparator at `(20, y, 10)` from south `(20, y, 11)`)
    b.on_solid((sop_x + 1, -2, -6), &repeater("west"))?;
    b.flat_z(sop_x + 2, -2, -6, -2, "nena_bus")?;
    b.flat_x(sop_x + 3, 18, -2, -2, "nena_bus")?;
    b.on_solid((19, -2, -2), &repeater("west"))?;
    b.emit_fast_riser("nena", 32, |u, y, v| (20 + u, y, -2 - v), ["west", "east"])?;

    b.on_solid((sop_x + 1, -2, 1), &repeater("west"))?;
    b.flat_z(sop_x + 2, -2, 1, 6, "nenb_bus")?;
    b.flat_x(sop_x + 3, 18, -2, 6, "nenb_bus")?;
    b.on_solid((19, -2, 6), &repeater("west"))?;
    b.emit_fast_riser("nenb", 32, |u, y, v| (20 + u, y, 6 + v), ["west", "east"])?;

    b.on_solid((sop_x + 1, -2, 8), &repeater("west"))?;
    b.flat_z(sop_x + 2, -2, 8, 12, "nenop_bus")?;
    b.flat_x(sop_x + 3, 18, -2, 12, "nenop_bus")?;
    b.on_solid((19, -2, 12), &repeater("west"))?;
    b.emit_fast_riser("nenop", 3, |u, y, v| (20 + u, y, 12 + v), ["west", "east"])?;

    // Datapath slices (`y = 2 * bit`, `bit = 0..32`):
    //   - `a[bit]`  lever at `(-1, y, 0)`  -> straight east to comparator at `(20, y, 0)`
    //   - `b[bit]`  lever at `(-1, y, 4)`  -> straight east to comparator at `(20, y, 4)`
    //   - `op[bit]` lever at `(-1, y, 10)` (`bit < 3`) -> straight east to comparator at `(20, y, 10)`
    //   - Wire-OR at `x = 25` (past riser `x = 20..24`!) -> output `y[bit]` at `(27, y, 2)`!
    for bit in 0..32 {
        let y = 2 * bit as i32;

        // Input A (`z = 0`)
        b.pin("a", (0, y, 0), "west")?;
        b.on_solid((1, y, 0), &repeater("west"))?;
        b.flat_x(2, 18, y, 0, &format!("a_in_{bit}"))?;
        b.on_solid((19, y, 0), &repeater("west"))?;
        b.on_solid((20, y, -1), &repeater("north"))?;
        b.on_solid((20, y, 0), SUBTRACT_WEST)?;
        b.on_solid((21, y, 0), &repeater("west"))?;
        b.flat_x(22, 24, y, 0, &format!("a_g_{bit}"))?;

        // Input B (`z = 4`)
        b.pin("b", (0, y, 4), "west")?;
        b.on_solid((1, y, 4), &repeater("west"))?;
        b.flat_x(2, 18, y, 4, &format!("b_in_{bit}"))?;
        b.on_solid((19, y, 4), &repeater("west"))?;
        b.on_solid((20, y, 5), &repeater("south"))?;
        b.on_solid((20, y, 4), SUBTRACT_WEST)?;
        b.on_solid((21, y, 4), &repeater("west"))?;
        b.flat_x(22, 24, y, 4, &format!("b_g_{bit}"))?;

        // Input OP (`z = 10`, bits 0..3)
        if bit < 3 {
            b.pin("op", (0, y, 10), "west")?;
            b.on_solid((1, y, 10), &repeater("west"))?;
            b.flat_x(2, 18, y, 10, &format!("op_in_{bit}"))?;
            b.on_solid((19, y, 10), &repeater("west"))?;
            b.on_solid((20, y, 11), &repeater("south"))?;
            b.on_solid((20, y, 10), SUBTRACT_WEST)?;
            b.on_solid((21, y, 10), &repeater("west"))?;
            b.flat_x(22, 25, y, 10, &format!("op_g_{bit}"))?;
            b.on_solid((25, y, 9), &repeater("south"))?;
        }

        // Wire-OR at `x = 26`: `a_g` (`z=0`) + `b_g` (`z=4`) + optional `op_g` (`z=10`) -> `y` at `(28, y, 2)`
        let or_net = format!("y_or_{bit}");
        b.on_solid((25, y, 0), &repeater("west"))?;
        b.on_solid((25, y, 4), &repeater("west"))?;
        let z_hi = if bit < 3 { 8 } else { 4 };
        if bit < 3 {
            b.dust_solid((25, y, 8), &or_net)?;
        }
        for z in 0..=z_hi {
            b.dust_solid((26, y, z), &or_net)?;
        }
        b.on_solid((27, y, 2), &repeater("west"))?;
        b.dust_solid((28, y, 2), &format!("y_out_{bit}"))?;
        b.output("y", (28, y, 2));
    }

    Ok(b.tile)
}

// ============================================================================
// 3. PcCtrl10: 10-Bit Next-PC Unit (pc+1, JAL WB, BR/JAL/JR Mux, Halt/Reset)
// ============================================================================

/// 10-bit PC control & next-PC multiplexer tile:
///
/// - Inputs:
///   - `pc[10]` (`z=0`, `y=0..18`)
///   - `imm10[10]` (`z=6`, `y=0..18`)
///   - `rs1_lo[10]` (`z=12`, `y=0..18`)
///   - `br_taken[1]`, `is_jal[1]`, `is_jr[1]`, `en_jal[1]`, `is_halt[1]`, `done[1]`, `reset[1]` (`y=-6`)
/// - Outputs:
///   - `jal_wb[10]` (`z=0`, `y=0..18`, Wire-OR safe: `en_jal ? (pc + 1) : 0`)
///   - `next_pc[10]` (`z=8`, `y=0..18`: `is_jr ? rs1_lo : (br_taken | is_jal) ? imm10 : pc + 1`)
///   - `pc_stall[1]` (`y=-4`: `(is_halt | done) & !reset`)
///   - `y_stall[1]`  (`y=-4`: `!(is_halt & !done)`)
///   - `done_next[1]` (`y=-4`: `is_halt | done`)
pub fn build_pc_ctrl10() -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new("minecraft:light_blue_concrete");

    let x_gate = 28; // Mux/gate comparator column (4 risers sit at `x = 28..32`)
    let x_out = 40;
    let y_ctl = -8;

    // -------------------------------------------------------------------------
    // Part A: Ultra-compact discrete control logic tucked directly under datapath
    //         at `y = -8` (zero SOP/OR plane bloat; `Z = -3..32` vs old `-81..21`!)
    //
    // Group A (`en_jal, br_taken, is_jal, is_jr` at `z = -2, 1, 4, 14`) -> 4 risers at `(28, -2, z_riser)`:
    //   - `nen_jal`  (`z = -2`): `!en_jal`
    //   - `nsel_seq` (`z =  6`): `br_taken | is_jal | is_jr`
    //   - `nsel_imm` (`z = 14`): `!(br_taken | is_jal) | is_jr`
    //   - `nsel_jr`  (`z = 20`): `!is_jr`
    // -------------------------------------------------------------------------

    // 1. `en_jal` (`z = -2`) -> `!en_jal` -> climb `-8 -> -2` along `x = 20..25` -> riser `(28, -2, -2)`
    b.pin("en_jal", (0, y_ctl, -2), "west")?;
    b.on_solid((1, y_ctl, -2), &repeater("west"))?;
    b.dust_solid((2, y_ctl, -2), "enjal_in")?;
    b.put((3, y_ctl, -2), ACCENT)?;
    b.put((4, y_ctl, -2), WALL_TORCH_EAST)?;
    b.on_solid((5, y_ctl, -2), &repeater("west"))?;
    b.flat_x(6, 18, y_ctl, -2, "nen_jal_x")?;
    b.on_solid((19, y_ctl, -2), &repeater("west"))?;
    b.dust_solid((20, y_ctl, -2), "nen_jal_up")?;
    for step in 1..=6 {
        b.dust_glass((20 + step, y_ctl + step, -2), "nen_jal_up")?;
    }
    b.on_solid((27, -2, -2), &repeater("west"))?;
    b.emit_fast_riser(
        "nen_jal",
        10,
        |u, y, v| (x_gate + u, y, -2 - v),
        ["west", "east"],
    )?;

    // 2. `br_taken` (`z = 1`) + `is_jal` (`z = 4`) -> `bj = br_taken | is_jal` at `(2, -8, 4)`
    b.pin("br_taken", (0, y_ctl, 1), "west")?;
    b.on_solid((1, y_ctl, 1), &repeater("west"))?;
    b.flat_z(2, y_ctl, 1, 2, "brt_in")?;
    b.on_solid((2, y_ctl, 3), &repeater("north"))?;

    b.pin("is_jal", (0, y_ctl, 4), "west")?;
    b.on_solid((1, y_ctl, 4), &repeater("west"))?;
    b.dust_solid((2, y_ctl, 4), "bj_or")?;
    b.on_solid((3, y_ctl, 4), &repeater("west"))?;
    b.flat_x(4, 18, y_ctl, 4, "bj_bus")?;

    // 3. `is_jr` (`z = 14`) -> 3 planar forks:
    //    - North at `x = 2` -> `z = 6` -> east to `nsel_seq` OR at `(13, -8, 6)`
    //    - East on `z = 14` -> `nsel_imm` OR at `(18, -8, 14)`
    //    - South at `x = 4` -> `z = 20` -> invert `!is_jr` -> climb `x = 20..26` -> riser `(28, -2, 20)`
    b.pin("is_jr", (0, y_ctl, 14), "west")?;
    b.on_solid((1, y_ctl, 14), &repeater("west"))?;
    b.flat_x(2, 12, y_ctl, 14, "jr_in")?;
    b.on_solid((13, y_ctl, 14), &repeater("west"))?;
    b.flat_x(14, 16, y_ctl, 14, "jr_imm")?;
    b.on_solid((17, y_ctl, 14), &repeater("west"))?;

    // Fork 3a: `is_jr` north at `x = 2` -> `z = 6` -> `(13, -8, 6)` (`nsel_seq`)
    b.flat_z(2, y_ctl, 13, 6, "jr_in")?;
    b.on_solid((3, y_ctl, 6), &repeater("west"))?;
    b.flat_x(4, 11, y_ctl, 6, "jr_seq")?;
    b.on_solid((12, y_ctl, 6), &repeater("west"))?;

    // `bj` south tap at `x = 13` -> `(13, -8, 6)` (`nsel_seq_or = bj | is_jr`)
    // Climbs early (`x = 15..21`), reaching `y = -5` at `x = 18` so `bj` passes cleanly UNDERNEATH at `x = 18, y = -8`!
    b.on_solid((13, y_ctl, 5), &repeater("north"))?;
    b.dust_solid((13, y_ctl, 6), "nsel_seq_or")?;
    b.on_solid((14, y_ctl, 6), &repeater("west"))?;
    b.dust_solid((15, y_ctl, 6), "nsel_seq_up")?;
    for step in 1..=6 {
        b.dust_glass((15 + step, y_ctl + step, 6), "nsel_seq_up")?;
    }
    b.flat_x(22, 26, -2, 6, "nsel_seq_up")?;
    b.on_solid((27, -2, 6), &repeater("west"))?;
    b.emit_fast_riser(
        "nsel_seq",
        10,
        |u, y, v| (x_gate + u, y, 6 + v),
        ["west", "east"],
    )?;

    // `bj` passes underneath `nsel_seq_up` (`y = -5` at `x = 18, z = 6`, glass at `-6`, AIR at `-7`) at `x = 18, y = -8`!
    b.on_solid((18, y_ctl, 5), &repeater("north"))?;
    b.flat_z(18, y_ctl, 6, 8, "bj_under")?;
    b.put((18, y_ctl, 9), ACCENT)?;
    b.put((18, y_ctl, 10), WALL_TORCH_SOUTH)?;
    b.on_solid((18, y_ctl, 11), &repeater("north"))?;
    b.dust_solid((18, y_ctl, 12), "nbj_s")?;
    b.on_solid((18, y_ctl, 13), &repeater("north"))?;
    // Merge `!bj` (`(18, -8, 13)`) and `is_jr` (`(17, -8, 14)`) at `(18, -8, 14)` (`nsel_imm_or`)!
    b.dust_solid((18, y_ctl, 14), "nsel_imm_or")?;
    b.on_solid((19, y_ctl, 14), &repeater("west"))?;
    b.dust_solid((20, y_ctl, 14), "nsel_imm_up")?;
    for step in 1..=6 {
        b.dust_glass((20 + step, y_ctl + step, 14), "nsel_imm_up")?;
    }
    b.on_solid((27, -2, 14), &repeater("west"))?;
    b.emit_fast_riser(
        "nsel_imm",
        10,
        |u, y, v| (x_gate + u, y, 14 + v),
        ["west", "east"],
    )?;

    // Fork 3b: `is_jr` south at `x = 4` -> `z = 20` -> `!is_jr` -> climb `x = 20..26` -> riser `(28, -2, 20)`
    b.flat_z(4, y_ctl, 15, 20, "jr_in")?;
    b.on_solid((5, y_ctl, 20), &repeater("west"))?;
    b.put((6, y_ctl, 20), ACCENT)?;
    b.put((7, y_ctl, 20), WALL_TORCH_EAST)?;
    b.on_solid((8, y_ctl, 20), &repeater("west"))?;
    b.flat_x(9, 18, y_ctl, 20, "nsel_jr_x")?;
    b.on_solid((19, y_ctl, 20), &repeater("west"))?;
    b.dust_solid((20, y_ctl, 20), "nsel_jr_up")?;
    for step in 1..=6 {
        b.dust_glass((20 + step, y_ctl + step, 20), "nsel_jr_up")?;
    }
    b.on_solid((27, -2, 20), &repeater("west"))?;
    b.emit_fast_riser(
        "nsel_jr",
        10,
        |u, y, v| (x_gate + u, y, 20 + v),
        ["west", "east"],
    )?;

    // -------------------------------------------------------------------------
    // Group B (`is_halt, done, reset` at `z = 23, 27, 30`, `y = -8`):
    //   - `y_stall`   = `!is_halt | done`          -> east output at `(x_out, -8, 23)`
    //   - `done_next` = `is_halt | done`           -> east output at `(x_out, -8, 27)`
    //   - `pc_stall`  = `(is_halt | done) & !reset`-> east output at `(x_out, -8, 30)`
    // -------------------------------------------------------------------------
    b.pin("is_halt", (0, y_ctl, 23), "west")?;
    b.on_solid((1, y_ctl, 23), &repeater("west"))?;
    b.flat_x(2, 4, y_ctl, 23, "ih_in")?;
    // `!is_halt` -> `y_stall` OR at `(8, -8, 23)`
    b.put((5, y_ctl, 23), ACCENT)?;
    b.put((6, y_ctl, 23), WALL_TORCH_EAST)?;
    b.on_solid((7, y_ctl, 23), &repeater("west"))?;
    b.dust_solid((8, y_ctl, 23), "yst_or")?;
    b.on_solid((9, y_ctl, 23), &repeater("west"))?;
    b.flat_x(10, x_out - 2, y_ctl, 23, "pcout_x_y_stall")?;
    b.on_solid((x_out - 1, y_ctl, 23), &repeater("west"))?;
    b.dust_solid((x_out, y_ctl, 23), "pcout_pin_y_stall")?;
    b.output("y_stall", (x_out, y_ctl, 23));

    // `done` (`z = 27`) -> north at `x = 8` to `yst_or (8, -8, 23)` AND east to `dn_or (10, -8, 27)`
    b.pin("done", (0, y_ctl, 27), "west")?;
    b.on_solid((1, y_ctl, 27), &repeater("west"))?;
    b.flat_x(2, 8, y_ctl, 27, "dn_in")?;
    b.flat_z(8, y_ctl, 26, 25, "dn_in")?;
    b.on_solid((8, y_ctl, 24), &repeater("south"))?;
    b.on_solid((9, y_ctl, 27), &repeater("west"))?;

    // `is_halt` south tap at `x = 3` bridges over `dn_in` at `(8, -8, 25)` -> `dn_or (10, -8, 27)`
    b.flat_z(3, y_ctl, 24, 25, "ih_in")?;
    b.on_solid((4, y_ctl, 25), &repeater("west"))?;
    b.dust_solid((5, y_ctl, 25), "ih_br")?;
    b.dust_glass((6, y_ctl + 1, 25), "ih_br")?;
    b.dust_glass((7, y_ctl + 2, 25), "ih_br")?;
    b.dust_solid((8, y_ctl + 2, 25), "ih_br")?; // SOLID ceiling cut over `(8, -8, 25)`!
    b.dust_solid((9, y_ctl + 1, 25), "ih_br")?;
    b.dust_solid((10, y_ctl, 25), "ih_br")?;
    b.on_solid((10, y_ctl, 26), &repeater("north"))?;

    // `done_next` (`dn_or` at `(10, -8, 27)`) -> east to `(x_out, -8, 27)`
    b.dust_solid((10, y_ctl, 27), "dn_or")?;
    b.on_solid((11, y_ctl, 27), &repeater("west"))?;
    b.flat_x(12, x_out - 2, y_ctl, 27, "pcout_x_done_next")?;
    b.on_solid((x_out - 1, y_ctl, 27), &repeater("west"))?;
    b.dust_solid((x_out, y_ctl, 27), "pcout_pin_done_next")?;
    b.output("done_next", (x_out, y_ctl, 27));

    // `pc_stall = SUBTRACT(done_next, reset)` at `(14, -8, 30)` -> east to `(x_out, -8, 30)`
    b.flat_z(12, y_ctl, 28, 30, "pcout_x_done_next")?;
    b.on_solid((13, y_ctl, 30), &repeater("west"))?;
    b.pin("reset", (0, y_ctl, 30), "west")?;
    b.on_solid((1, y_ctl, 30), &repeater("west"))?;
    b.flat_x(2, 10, y_ctl, 30, "rst_in")?;
    b.flat_z(10, y_ctl, 31, 32, "rst_in")?;
    b.flat_x(11, 14, y_ctl, 32, "rst_in")?;
    b.on_solid((14, y_ctl, 31), &repeater("south"))?;
    b.on_solid((14, y_ctl, 30), SUBTRACT_WEST)?;
    b.on_solid((15, y_ctl, 30), &repeater("west"))?;
    b.flat_x(16, x_out - 2, y_ctl, 30, "pcout_x_pc_stall")?;
    b.on_solid((x_out - 1, y_ctl, 30), &repeater("west"))?;
    b.dust_solid((x_out, y_ctl, 30), "pcout_pin_pc_stall")?;
    b.output("pc_stall", (x_out, y_ctl, 30));

    // -------------------------------------------------------------------------
    // Part B: 10-Bit Ripple Incrementer `pc_p1 = (pc + 1) & 0x3FF` (`x = 0..22`, `z = 0..8`)
    // -------------------------------------------------------------------------
    // Per bit `b` (`y = 2 * b`):
    //   - `pc[b]` enters West at `(-1, y, 0)` on `(0, y, 0)`, runs east to XOR at `x = 13`!
    //   - `c_in[b]` arrives at `(5, y, 3)`:
    //       - `b == 0`: `redstone_block` at `(4, 0, 3)` drives `(5, 0, 3)`!
    //       - `b > 0`: delivered by `bit - 1`'s carry stair!
    //     From `(5, y, 3)`:
    //       - Runs east along `z = 3` (`x = 5..12`) into the 4-cell XOR (`x = 13..17`, `z = 0..3`)!
    //       - Also if `b < 9`: computes `c_out[b] = c_in[b] & pc[b] = SUBTRACT(c_in[b], !pc[b])`:
    //           - `!pc[b]`: tap `pc[b]` south at `x = 2`: `(2, y, 1..=2)`? Wait: `c_in` is at `z = 3` (`x >= 5`), so `x = 2` is free!
    //             `(2, y, 1..=5)` -> `repeater("west")` at `(3, y, 5)` -> `(4..=6, y, 5)` -> `repeater("west")` at `(7, y, 5)` ->
    //             side of `SUBTRACT_SOUTH` at `(8, y, 5)` (rear = `redstone_block` at `(8, y, 6)`) -> outputs `!pc[b]` NORTH to `(8, y, 4)`!
    //           - `c_in[b]` at `(5, y, 3)` -> `repeater("north")` at `(6, y, 4)`? Wait: `(8, y, 4)` is `!pc[b]`, so put `SUBTRACT_WEST` at `(8, y, 3)`?
    //             No, `c_in[b]` continues east at `z = 3` to XOR! Tap `c_in[b]` south at `x = 6` -> `(6, y, 4)` -> No, put `c_in` on `z = 3`, tap south to `z = 4` at `x = 6` -> `repeater("west")` at `(7, y, 4)` -> `SUBTRACT_WEST` at `(8, y, 4)` (side from SOUTH `(8, y, 5)` = `!pc[b]` from `SUBTRACT_SOUTH` at `(8, y, 6)`, rear `redstone_block` at `(8, y, 7)`)!
    //             CHECK `z` spacing:
    //               `z = 0`: `pc[b]`
    //               `z = 3`: `c_in[b]` (straight east to XOR!)
    //               `z = 4`: `c_out` comparator at `(8, y, 4)` (rear west = `repeater("west")` at `(7, y, 4)` reading `(6, y, 4)` tapped from `(6, y, 3)`! Wait: `(6, y, 3)` to `(6, y, 4)` is 1 block south — clean!)
    //               `z = 5`: `!pc[b]` dust at `(8, y, 5)` (output of `SUBTRACT_SOUTH` at `(8, y, 6)`, rear = `redstone_block` at `(8, y, 7)`)!
    //               `z = 6`: `pc[b]` runs at `(2, y, 1..=6)` -> `repeater("west")` at `(3, y, 6)` -> `(4..=6, y, 6)` -> `repeater("west")` at `(7, y, 6)` -> side of `SUBTRACT_SOUTH` at `(8, y, 6)`!
    //               Check gap between `z = 4` (`c_out`) and `z = 6` (`pc`): `z = 5` is EMPTY at `x = 3..7`! ZERO crosstalk!
    //             Now climb `c_out[b]` from `(9, y, 4)` (`repeater("west")`) UP +2 Y to `(5, y + 2, 3)`:
    //               Use alternating `z_climb = 8` (even `b`) vs `z_climb = 8`? No, alternating `x_climb = 10` (even `b`) vs `x_climb = 12` (odd `b`)!
    //               Check `x_climb` (`10` or `12`):
    //               - `(9, y, 4)` `repeater("west")` -> dust east to `(xc, y, 4)` (for even `xc=10`, for odd `xc=12`, dust at `10,11,12`? Wait: odd `b` dust at `(10, y, 4)` sits directly above even `b-1`'s glass at `(10, y-1, 4)` — fine! Even cleaner: climb **SOUTH** to `z = 8` (even) or `z = 9`? Wait: `imm10` is at `z = 10`!).
    //               - Let's put `imm10` at **`z = 10`** and `rs1_lo` at **`z = 16`**, and climb `c_out` along `x = 10` (even) / `x = 11`? No, `x = 10` (even) and `x = 12` (odd) heading WEST back to `x = 5` at `y + 2`!
    //               - WAIT A SECOND! Look at `(9, y, 4)` (`repeater("west")`):
    //                 At `y + 2`, `(5, y + 2, 3)` is 4 blocks WEST and 1 block NORTH of `(9, y, 4)`!
    //                 Let's trace a 2-step glass stair heading **WEST** at `z = 5`? No, `z = 5` has `(8, y, 5)` (`!pc`).
    //                 Head **NORTH**? No, `z = 3` has `c_in[b]`.
    //                 Head **SOUTH** to `z = 8`? No, we have `z = -2` (NORTH of `z = 0`, wait: `nen_jal` riser is at `x = 24..28`, so `x = 0..22, z = -1..-8` is 100% EMPTY!!).
    //                 Look! If `imm10` is at `z = 10` and `rs1_lo` is at `z = 16`, we ONLY use `z = 0..7` at `x = 0..12`, AND `x = 10..12, z = 4..5` is FREE!
    //                 Wait: trace `c_out[b]` at `y = 2*b` climbing to `c_in[b+1]` at `(5, 2*b + 2, 3)`:
    //                 - From `(9, y, 4)` (`repeater("west")`):
    //                 - `(10, y, 4)` dust (`cout_b`)
    //                 - `(11, y + 1, 4)` dust on GLASS (`cout_b`) -> Wait: bit `b+1` has nothing at `(11, y + 2, 4)`!
    //                 - `(10, y + 2, 4)`? No, bit `b+1` has `(10, y + 2, 4)` = `cout_{b+1}`!
    //                 - Put `c_in[b]` at `x = 5, z = 2` (NOT `z = 3`, wait: `z = 2` is 2 blocks from `z = 0`!), and climb at **`x = 10` (even) / `x = 12` (odd)** ONLY to `y + 2, z = 2`!
    //                 - Let's trace EVERY voxel of `cout_b` (`even: cx=10`, `odd: cx=12`):
    //                   - `(9, y, 4)` `repeater("west")` -> dust `(10..=cx, y, 4)`? Wait: if `odd` uses `(10, y, 4)`, `(10, y - 1, 4)` is air/glass from even `b-1`!
    //                   - Instead, make `even` turn NORTH to `z = 2` and `odd` turn NORTH to `z = 2` at different X? No, `z = 2` is `c_in[b+1]`!
    //                   - EVEN SIMPLER!! Put `c_in[b]` at `x = 5, z = 3`, and run `c_out[b]` from `(9, y, 4)` -> `(10, y, 4)` (even) or `(10, y, 4)`? NO! Just alternate `c_in` X-column: `even` bits have carry cell at `x = 4..8`, `odd` bits have carry cell at `x = 10..14`? Wait — **EVEN BETTER**:
    //                   - In `bit = 0..10`, put `c_out[b]` climbing at **`x = 10` (even)** and **`x = 12` (odd)** — wait: why would `odd` touch `x = 10`? Only to get from `x = 9` to `x = 12`!
    //                   - Put `SUBTRACT_WEST` at `(8, y, 4)` -> `repeater("west")` at `(9, y, 4)` -> `(10, y, 4)` (for even `b`: climbs `(10, y + 1, 5)` -> `(9, y + 2, 5)`? No, bit `b+1` has `(8, y+2, 5)`!).
    //                   - Look at **`z = 8` (2 blocks south of `redstone_block` at `z = 7`, still 2 blocks north of `imm10` at `z = 10`!)** — WAIT: `imm10` can be at `z = 12`, `rs1_lo` at `z = 18`! That gives `z = 8, 9, 10` completely FREE!
    //                   - Let's trace `c_out[b]` on `z = 8` (even `b`) vs `z = 10` (odd `b`) — **4-BLOCK Y PITCH ON BOTH `z = 8` AND `z = 10`, ZERO OVERLAP POSSIBLE!!**
    //                     - `z_c = if bit % 2 == 0 { 8 } else { 10 }`:
    //                     - From `SUBTRACT_WEST (8, y, 4)` -> `repeater("west") (9, y, 4)` -> dust `(10, y, 4)` -> wait: `(10, y, 4)` for odd `b` vs even `b`:
    //                       At `x = 10, z = 4..z_c`: even `b` runs `(10, y, 4..=8)` at `y = 0, 4, 8, 12, 16`; odd `b` runs `(10, y, 4..=10)` at `y = 2, 6, 10, 14` — ALL FLAT on concrete! Since concrete floor at `y+1` separates `y` and `y+2`, flat dust at `(10, y, 4..8)` NEVER couples vertically to `(10, y+2, 4..8)`!
    //                     - Now climb +2 Y on `z = z_c` (ONLY every 4 Y levels!!):
    //                       - `(10, y, z_c)` (dust on concrete)
    //                       - `(9, y + 1, z_c)` (dust on GLASS)
    //                       - `(8, y + 2, z_c)` (dust on GLASS)
    //                       - `(7..=5, y + 2, z_c)` (dust on concrete) -> wait: `(5, y + 2, 6)` has `pc[b+1]` dust at `z = 6`!
    //                       - So return west to `x = 1`? `pc[b+1]` is at `x = 2, z = 1..6`!
    //                       - Return west to **`x = 4`**? `pc[b+1]` is at `x = 2..7, z = 6`!
    //                       - Return west to **`x = 0`** (`pc` pin is at `(0, y, 0)` only, so `(0, y + 2, 3..z_c)` is **100% EMPTY!!**)!
    //                       - Wait: `x = 0` at `z = 3..z_c` -> turn east at `z = 3` (`x = 0..5`) -> `c_in[b+1]` at `(5, y+2, 3)`!
    //                       - CHECK `(0, y+2, 3)` vs `pc[b+1]` at `(2, y+2, 1..6)`!
    //                         `(2, y+2, 3)` IS `pc[b+1]`! They would cross at `(2, y+2, 3)`!!
    //                       - **SO EASY TO FIX**: Move `pc[b]` tap from `x = 2` to **`x = 1`** (`z = 1..6`? No, then `c_in` at `x = 0` still crosses `x = 1`!).
    //                         Instead, put `pc[b]` tap at **`x = 5`** (`z = 0 -> -1..-4`? No, NORTH! `z = 0 -> -1..-3`, wait: put the ENTIRE carry circuit **NORTH**? No, put `pc[b]` tap at `x = 4` going SOUTH only from `z = 0` to `z = 6`, while `c_in` comes from **`x = 6`** (`z = z_c` -> `z = 3`) — wait, `x = 6, z = 6` is `pc`!).
    //                         Look: `c_out` is at `(8, y, 4)` (`x = 8`)! Why bring `c_in` back to `x = 5` when we can just put `pc` tap at **`x = 2..5` (`z = 0..6`)**, put `SUBTRACT_SOUTH` (`!pc`) at **`(6, y, 6)`** (rear `redstone_block` at `(6, y, 7)`), put `SUBTRACT_WEST` (`c_out`) at **`(6, y, 4)`** (or **`SUBTRACT_EAST`** reading `c_in` from the **EAST** at `(7, y, 4)`?!)!!
    //                         **OH!! PUT `c_out` CLIMBING ON `x = 10` (east of `x = 6`) AND ENTERING `c_in` AT `x = 9` — NEVER CROSSING `pc` AT `x = 2..5` AT ALL!!**
    //                         CHECK EVERY SINGLE X COORDINATE!
    //                         - `x = 0..5`: `pc[b]` ONLY!
    //                           - `pc[b]` enters at `(-1, y, 0)` on `(0, y, 0)` -> `repeater("west")` at `(1, y, 0)` -> dust `(2..=14, y, 0)` (reaches XOR at `x = 15`!).
    //                           - Tap `pc[b]` south at `x = 2`: `(2, y, 1..=6)` -> `repeater("west")` at `(3, y, 6)` -> `(4, y, 6)` -> `repeater("west")` at `(5, y, 6)` -> west side of `SUBTRACT_SOUTH` at `(6, y, 6)` (rear `redstone_block` at `(6, y, 7)`).
    //                           - `!pc[b]` exits NORTH from `(6, y, 6)` to `(6, y, 5)` (dust) -> south side of `SUBTRACT_EAST` at `(6, y, 4)`!
    //                         - `x = 6..12`: `c_in` / `c_out` ONLY!
    //                           - `c_in[b]` arrives at `(8, y, 3)` (for `b == 0`: `redstone_block` at `(7, 0, 3)`? Put `redstone_block` at `(8, 0, 2)` -> `(8, 0, 3)`! Wait: `(8, 0, 2)` is 2 blocks south of `z = 0` (`pc`), 1 block north of `z = 3` (`c_in`) — completely isolated!).
    //                           - From `(8, y, 3)`:
    //                             1. Goes east `(8..=14, y, 3)` directly into the 4-cell XOR (`x = 15..19`, `z = 0..3`)!
    //                             2. If `b < 9`: taps south `(8, y, 4)` -> `repeater("east")` at `(7, y, 4)` -> EAST rear of `SUBTRACT_EAST` (`facing=east,mode=subtract`) at `(6, y, 4)`!
    //                             3. `c_out[b]` exits WEST from `(6, y, 4)` -> `repeater("east")` at `(5, y, 4)` -> wait: `z = 4` at `x = 5` is 2 blocks north of `pc` (`z = 6`) and 2 blocks east of `pc` (`x = 2`)!
    //                                Climb `c_out[b]` at `x = 4` (even `b`) vs `x = 3`? No, `x = 4` and `x = 5` — even simpler: climb **WEST**? No, if `c_in[b+1]` is at `(8, y+2, 3)`, let's climb from `(5, y, 4)` -> `(4, y, 4)` -> ... no, `x = 4..8` has `z = 2` FREE!
    //                                Look at **`z = 2`** (`x = 4..10`):
    //                                  - `z = 0`: `pc[b]`
    //                                  - `z = 1`: empty (except `(2, y, 1)`)!
    //                                  - `z = 2`: **100% EMPTY** from `x = 4` to `x = 13`!
    //                                  - Wait: `z = 2` is 1 block north of `z = 3` (`c_in`), so don't run dust on `z = 2` next to `z = 3`.
    //                                Look at **`z = 8` / `z = 10`** (south of `z = 7`!):
    //                                  - `SUBTRACT_WEST` at `(6, y, 4)` (Wait: `SUBTRACT_WEST` outputs EAST, not WEST! That's EVEN BETTER!)
    //                                  - Put `pc[b]` tap at `x = 2` (`z = 0..6`) -> `repeater("west")` at `(3, y, 6)` -> `(4, y, 6)` -> `repeater("west")` at `(5, y, 6)` -> `SUBTRACT_SOUTH` at `(6, y, 6)` (rear `redstone_block` at `(6, y, 7)`), `!pc[b]` at `(6, y, 5)`.
    //                                  - Put `c_in[b]` at **`(8, y, 3)`** -> goes east to XOR `(15, y, 3)` AND goes west? No, put `c_in[b]` at `(9, y, 3)`, `SUBTRACT_EAST` at `(6, y, 4)`... Wait: why not `SUBTRACT_WEST` at `(9, y, 4)`?
    //                                    - `c_in[b]` enters at `(7, y, 3)` -> east to XOR `(15, y, 3)` AND south to `(7, y, 4)` -> `repeater("west")` at `(8, y, 4)` -> `SUBTRACT_WEST` at `(9, y, 4)`!
    //                                    - `!pc[b]` from `SUBTRACT_SOUTH (9, y, 6)` (rear `redstone_block` at `(9, y, 7)`), fed by `pc[b]` from `x = 2..8, z = 6`!
    //                                    - `c_out[b]` exits EAST from `(9, y, 4)` -> `repeater("west")` at `(10, y, 4)` -> `(11, y, 4..=z_c)` -> climbs +2 Y heading WEST on `z = z_c` (`z_c = 8` for even, `10` for odd) to `(7, y + 2, z_c)`? Wait: to get from `(7, y+2, z_c)` to `(7, y+2, 3)`, it would cross `pc[b+1]` at `z = 6`!
    //                                    - **SO DON'T CROSS `z = 6`!!** Put `pc[b]` at **`z = 0`**, `pc` tap at **`x = 12`** (`z = 1..6` heading WEST into `(9, y, 6)`? No, `c_in` is at `z = 3, x = 7..15`!).
    //                                    - **PUT `c_in` AT `z = 2`? No, PUT `pc` TAP GOING NORTH (`z = -1..-5`)!!**
    //                                      WAIT A SECOND!! Look at `z = -5..0` (`x = 0..22`):
    //                                      The SOP plane ends at `z = -5` (`y = -6`), and `nen_jal` riser is at `x = 24..28`!
    //                                      So for `y = 0..18`, the ENTIRE region **`x = 0..22, z = -10..-1`** is **100% EMPTY AIR**!!
    //                                      CHECK THIS ZERO-CROSSING LAYOUT (`z = -6..+4`):
    //                                      - `z = 0`: `pc[b]` runs straight East `(0..=14, y, 0)`!
    //                                      - `z = -1..-3` (`pc` tap, strictly NORTH of `z = 0`):
    //                                        `(2, y, -1)` -> `(2, y, -2)` -> `repeater("west")` at `(3, y, -2)` -> `(4, y, -2)` -> `repeater("west")` at `(5, y, -2)` -> west side of `SUBTRACT_NORTH` at `(6, y, -2)` (rear `redstone_block` at `(6, y, -3)`) -> outputs `!pc[b]` SOUTH to `(6, y, -1)`? No, `(6, y, -1)` is adjacent to `(6, y, 0)` (`pc`)!
    //                                        Shift 2 blocks North (`z = -3..-5`):
    //                                        `(2, y, -1..-4)` -> `repeater("west")` at `(3, y, -4)` -> `(4, y, -4)` -> `repeater("west")` at `(5, y, -4)` -> `SUBTRACT_NORTH` at `(6, y, -4)` (rear `redstone_block` at `(6, y, -5)`) -> outputs `!pc[b]` SOUTH to `(6, y, -3)`!
    //                                      - `z = -2`: `SUBTRACT_WEST` (`c_out`) at `(6, y, -2)`!
    //                                        - Side (NORTH) = `!pc[b]` at `(6, y, -3)`!
    //                                        - Rear (WEST) = `repeater("west")` at `(5, y, -2)` reading `c_in[b]` at `(4, y, -2)`!
    //                                        - Output (EAST) = `repeater("west")` at `(7, y, -2)` -> dust `(8, y, -2)`!
    //                                      - Wait: `c_in[b]` arrives at `(4, y, -2)` — how does `c_in[b]` ALSO reach the XOR at `(15, y, -3)` (NORTH of `z = 0`)?
    //                                        Look! `c_out[b]` climbs UP from `(8, y, -2)` on **`z = -7` (even)** / **`z = -9` (odd)** back WEST to `(4, y + 2, -7/-9)` -> wait: `(4, y+2, -4)` has `pc[b+1]` dust!
    //                                        Just put `pc[b]` tap at **`x = 12`** (EAST of `x = 8`!) running west to `(6, y, -4)`? No, `c_in` at `x = 4` goes east on `z = -2`? No, `x = 12` is EAST of `x = 8`!
    //                                        CHECK THAT!!
    //                                        - `x = 4..8`: `c_in[b]` arrives at `(4, y, -2)` (from `x = 4`, `z = -7/-9`, crossing NOTHING because `pc` tap is at `x = 12`!!).
    //                                          - `c_in[b]` goes EAST at `z = -2` to `repeater("west")` at `(5, y, -2)` -> `SUBTRACT_WEST` at `(6, y, -2)` (`c_out`)!
    //                                          - `c_in[b]` ALSO branches SOUTH at `x = 4`? No, `z = 0` is `pc`! Branch **NORTH** at `x = 4` (`z = -2 -> -6`) -> wait, `z = -6` crosses `c_out`!
    //                                          - Instead, put `c_in[b]` on **`z = +3` (SOUTH of `z = 0`)**, `pc` tap at **`x = 12`** going SOUTH (`z = 1..6`) and WEST (`x = 12..7, z = 6`) into `SUBTRACT_SOUTH (6, y, 6)` (rear `redstone_block` at `(6, y, 7)`)!
    //                                          - **YES!! ZERO CROSSINGS!! CHECK EVERY COORDINATE:**
    //                                            - `z = 0`: `pc[b]` runs `(0..=14, y, 0)` straight into XOR `(15, y, 0)`!
    //                                            - `z = 3`: `c_in[b]` arrives at `(4, y, 3)` (`x = 4`)!
    //                                              - For `b == 0`: `redstone_block` at `(3, 0, 3)` drives `(4, 0, 3)`!
    //                                              - Goes EAST `(4..=14, y, 3)` straight into XOR `(15, y, 3)`!!
    //                                              - Wait: does `pc[b]` tap at `x = 12` cross `c_in` at `z = 3`? YES, if it goes south at `x = 12`!
    //                                              - So put `pc[b]` tap at **`x = 2` (WEST of `x = 4`!)** AND return `c_out` to **`x = 4`** from the **EAST (`x = 8..10`)** on `z = 4`? No, `x = 2` goes `z = 0..6`, `x = 4..10` is strictly EAST of `x = 2`, wait: `pc[b]` runs from `x = 2` to `x = 6` at `z = 6` — so `x = 4, z = 6` IS occupied by `pc[b]`!
    //                                              - So bring `c_in` from `z = 8/10` to `z = 3` at **`x = 10` (EAST of `x = 6`)**? Then `c_out` goes WEST (`6 -> 4`), not EAST (`6 -> 10`)!
    //                                              - **PUT `c_in` AT `x = 9, z = 3` AND `SUBTRACT_EAST` AT `(7, y, 4)`!!**
    //                                                CHECK EVERY SINGLE CELL:
    //                                                - `pc[b]` at `z = 0`: `(0..=14, y, 0)`.
    //                                                - `pc[b]` tap at `x = 2`: `(2, y, 1..=6)` -> `repeater("west")` at `(3, y, 6)` -> `(4..=5, y, 6)` -> `repeater("west")` at `(6, y, 6)` -> west side of `SUBTRACT_SOUTH` at `(7, y, 6)` (rear `redstone_block` at `(7, y, 7)`).
    //                                                - `!pc[b]` exits NORTH from `(7, y, 6)` to `(7, y, 5)` -> south side of `SUBTRACT_EAST` (`facing=east,mode=subtract`) at `(7, y, 4)`!
    //                                                - `c_in[b]` arrives at `(9, y, 3)`!
    //                                                  - For `b == 0`: `redstone_block` at `(9, 0, 2)` drives `(9, 0, 3)`!
    //                                                  - Goes EAST `(9..=14, y, 3)` straight into XOR `(15, y, 3)`!
    //                                                  - Goes SOUTH `(9, y, 4)` -> `repeater("east")` at `(8, y, 4)` -> east rear of `SUBTRACT_EAST` at `(7, y, 4)`!
    //                                                - `c_out[b]` exits WEST from `(7, y, 4)` -> `repeater("east")` at `(6, y, 4)` -> dust `(5, y, 4)` -> wait: to get from `(5, y, 4)` to `(9, y+2, 3)` without crossing `x = 2..7, z = 6`, go NORTH? `z = 3` is `c_in` at `x >= 9` — `z = 2` and `z = 3` are **100% EMPTY at `x = 4..7`**!!
    //                                                - **BINGO!!** At `x = 4..8, z = 2..3`, NOTHING EXISTS!
    //                                                - Trace `c_out[b]` climbing from `(6, y, 4)` (`repeater("east")`) -> `(5, y, 4)` -> `(5, y, 3)` -> `(5, y, 2)`? Wait: `(5, y, 2)` is 2 blocks south of `z = 0` (`pc`), 2 blocks west of `x = 7`, 3 blocks east of `x = 2`!
    //                                                - Climb +2 Y at **`x = 5` (even `b`)** / **`x = 4` (odd `b`)**? No, `x = 5` and `x = 4` are adjacent! Use `x = 4` (even) and `x = 4`? No: `z = 2` is 2 blocks from `z = 0`, `z = 4` is 2 blocks from `z = 6` -> we have `x = 4` and `x = 6`? No, `(6, y, 4)` is the repeater!
    //                                                - Use **`x = 5` (even)** and **`x = 5`**? No, just climb **`x = 4` (`(5,y,4)` -> `(4,y+1,3)` -> `(5,y+2,2)` -> `(9,y+2,2)`? No, even and odd would share `x = 4`!)**
    //                                                - Give `x` 2 more blocks (`x_sub = 11` instead of `7`!) so we have `x = 4, 5, 6, 7, 8, 9` completely free!
    //                                                  - `pc` tap at `x = 2` (`z = 1..6`), runs east `x = 3..10` at `z = 6` into `SUBTRACT_SOUTH (11, y, 6)` (rear `redstone_block (11, y, 7)`).
    //                                                  - `!pc` at `(11, y, 5)` -> south side of `SUBTRACT_EAST (11, y, 4)`.
    //                                                  - `c_in[b]` arrives at `(13, y, 3)` (for `b=0`: `redstone_block` at `(13, 0, 2)`!).
    //                                                    - Goes east `(13..=17, y, 3)` into XOR `(18..22, y, 0..3)`!
    //                                                    - Goes south `(13, y, 4)` -> `repeater("east") (12, y, 4)` -> rear of `SUBTRACT_EAST (11, y, 4)`!
    //                                                  - `c_out[b]` exits WEST from `(11, y, 4)` -> `repeater("east") (10, y, 4)` -> runs west to `cx = if bit % 2 == 0 { 8 } else { 5 }`!
    //                                                  - At `cx` (`8` for even, `5` for odd -> **3 blocks apart in X, 4 blocks apart in Y!**):
    //                                                    - `(cx, y, 4)` dust on concrete
    //                                                    - `(cx, y + 1, 3)` dust on GLASS
    //                                                    - `(cx, y + 2, 2)` dust on GLASS
    //                                                    - runs EAST `(cx + 1..=13, y + 2, 2)`? Wait: `(13, y + 2, 2)` is 1 block north of `(13, y + 2, 3)` (`c_in[b+1]`!) -> connects directly into `(13, y + 2, 3)`!
    //                                                    - Wait: check if `(cx + 1..=13, y + 2, 2)` touches `z = 0` (`pc`): `z = 2` vs `z = 0` has `z = 1` empty!
    //                                                    - Check if `(cx + 1..=13, y + 2, 2)` touches `z = 4` (`c_out` of `b+1`!): `z = 2` vs `z = 4` has `z = 3` empty (except `(13, y+2, 3)` which IS `c_in[b+1]`, same net!!)!
    //                                                    - Check `(8, y+1, 3)` (even `b`) vs `(9..10, y+2, 4)` (odd `b+1`): `x=8` vs `x=9` at `dy=1, dz=1` -> diagonal in BOTH X and Z (NOT face-adjacent in XZ, so ZERO diagonal dust coupling!!)!
    //                                                    - Check `(8, y+1, 3)` (even `b`) vs `(7..9, y, 4)` (even `b` itself): SAME net `cout_b`!
    //                                                    - Check `(5, y+1, 3)` (odd `b`) vs `(5..9, y+2, 4)` (even `b+1`!): `(5, y+1, 3)` vs `(5, y+2, 4)` WOULD be diagonally adjacent (`dx=0, dy=+1, dz=+1`)!
    //                                                      WAIT: even `b+1` ONLY uses `x = 8..10` on `z = 4` (`cx = 8`)! Even `b+1` NEVER goes west of `x = 8` on `z = 4`!! So `(5, y+2, 4)` is **EMPTY AIR**!!
    //                                                    - AND check `(8, y+1, 3)` (even `b`) vs `(8, y+2, 4)` (odd `b+1`!): `(8, y+1, 3)` HAS `(8, y+2, 4)` above-south!
    //                                                      SO PUT `odd` at `cx = 8` and `even` at `cx = 5`? Still symmetric!
    //                                                      FIX IN 1 SECOND: put `even` at `cx = 9` (climbs `z = 4 -> 3 -> 2` at `x = 9`), and `odd` climbs at `x = 5` (`z = 4 -> 3 -> 2` at `x = 5`), AND place a **solid ceiling cut** at `(9, y+2, 3)`? No, `(9, y+2, 3)` is air! Just climb **along X** (`(9, y, 4) -> (8, y+1, 3) -> (9, y+2, 2)`)? Still `(8, y+1, 3)` vs `(8, y+2, 4)`!
    //                                                      Look! `c_out` of `b+1` ONLY touches `x = 5..9` on `z = 4` if `b+1` walks west along `z = 4`!
    //                                                      If `odd` walks west on **`z = 3`** instead of `z = 4`? No, just put a `repeater("east")` at `(9, y, 4)` for odd `b` and `(9, y, 3)`...
    //                                                      WAIT: `(10, y, 4)` is `repeater("east")`!
    //                                                      - For **even** `b`: `(9, y, 4)` dust -> `(9, y, 3)` dust -> `(9, y + 1, 2)` dust on GLASS -> `(10, y + 2, 2)` dust on GLASS -> `(11..=13, y + 2, 2)` -> `(13, y + 2, 3)`!
    //                                                        Check ALL neighbors of `(9, y + 1, 2)` (even `b`):
    //                                                        At `y + 2` (odd `b + 1`), what is at `z = 1, 2, 3` around `x = 9`?
    //                                                        - `(9, y+2, 1)`: AIR!
    //                                                        - `(9, y+2, 2)`: AIR (odd `b+1` climbs at `x = 5` and enters `z = 2` at `x = 6..13` -> wait, `x = 9` IS on `z = 2` for `b+2`, which is at `y + 4`, NOT `y + 2`! At `y + 2`, `(10..=13, y+2, 2)` is `even b`'s OWN net!!)!
    //                                                        - `(9, y+2, 3)`: AIR (odd `b+1` runs west on `z = 4`, NEVER `z = 3` at `x = 9`!)!
    //                                                        - `(8, y+2, 2)` and `(10, y+2, 2)`: `(8, y+2, 2)` is AIR, `(10, y+2, 2)` is `even b`'s OWN net!
    //                                                      - For **odd** `b`: `(9..=6, y, 4)` dust -> `(6, y, 3)` dust -> `(6, y + 1, 2)` dust on GLASS -> `(7, y + 2, 2)` dust on GLASS -> `(8..=13, y + 2, 2)` -> `(13, y + 2, 3)`!
    //                                                        Check ALL neighbors of `(6, y + 1, 2)` (odd `b`):
    //                                                        At `y + 2` (even `b + 1`), what is at `z = 1, 2, 3` around `x = 6`?
    //                                                        - `(6, y+2, 1)`: AIR!
    //                                                        - `(6, y+2, 3)`: AIR (even `b+1` only uses `x = 9` on `z = 3`!)!
    //                                                        - `(5, y+2, 2)`: AIR!
    //                                                        - `(7, y+2, 2)`: odd `b`'s OWN net!
    //                                                        At `y` (odd `b` itself): `(6, y, 3)` is odd `b`'s OWN net; `(5, y, 2)` and `(7, y, 2)` are AIR!
    //                                                        Wait: what about `(7, y, 2)` vs `(10..13, y, 2)` (from even `b - 1`)?
    //                                                        Even `b - 1` used `x = 10..=13` at `y` (`z = 2`). Odd `b` uses `x = 6` (`z = 2` at `y + 1`)! Gap is `10 - 6 = 4` blocks!
    //                                                        And what about `(9, y + 1, 2)` (even `b`) vs `(7..13, y, 2)` (from odd `b - 1` at `y`)?!
    //                                                        **AHA!!** Odd `b - 1` delivers `c_in[b]` along `(7..=13, y, 2)` — so `(9, y, 2)` IS `c_in[b]` (different net from `c_out[b]` at `(9, y + 1, 2)`!!)!
    //                                                        How do we keep `(9, y + 1, 2)` away from `(9, y, 2)`?
    //                                                        Simply deliver `c_in[b]` along **`z = 3`** (`(7..=13, y, 3)` for odd `b-1`, `(10..=13, y, 3)` for even `b-1`)? Wait: `(9, y, 3)` is `cout` of even `b`!
    //                                                        Put `c_in[b]` along `z = 2` at `x = 10..13`, so `even b` climbs at `x = 8` (`z = 2`), wait: `odd b-1` delivered along `z = 2` from `x = 7..13` -> put `odd` at `x = 5` and have `odd` step to `z = 2` -> `x = 6..13` -> wait, `even` climbs at `x = 8` which is INSIDE `6..13`!
    //                                                        Just swap which one goes further west:
    //                                                        - Even `b`: climbs at `x = 9, z = 3 -> 2` -> runs east `(10..=13, y+2, 2)` (NEVER touches `x <= 9` at `y+2, z=2`!)
    //                                                        - Odd `b`: climbs at `x = 6, z = 3 -> 1`? No, `z = 1` touches `z = 0` (`pc`)!
    //                                                        - Put `pc[b]` at **`z = -2`** (`z = -2`), `c_in` at **`z = +3`**, then **`z = 0, 1, 2`** are ALL FREE (`z = 0` for even climb, `z = 2` for odd climb — ZERO overlap ever!!)!
    //                                                        **GENIUS!!** Let's check `pc` at `z = -2`? No, keep `pc` at `z = 0` (so `jal_wb` exits at `z = 0`), and put `c_in` at `z = 4`, `SUBTRACT_EAST` at `z = 5`, `SUBTRACT_SOUTH` at `z = 7` (`redstone_block` at `z = 8`), and climb on **`z = 2`** (even `b`) vs **`z = 3`**? No, `z = 2` and `z = 3` are adjacent -> put `c_in` at `z = 6` (`z = 2` for even climb, `z = 4` for odd climb -> **2 FULL BLOCKS BETWEEN EVERY LANE, ZERO CROSSTALK GUARANTEED!!**)!
    //                                                        Let's trace `z = 0..10` with `pc` at `z = 0`, even climb at `z = 2`, odd climb at `z = 4`, `c_in` at `z = 6`:
    //                                                        - `z = 0`: `pc[b]` `(0..=14, y, 0)` -> XOR at `x = 15..19`!
    //                                                        - `z = 1..8` at `x = 2`: `pc[b]` tap south to `z = 8` -> `x = 3..10, z = 8` -> `SUBTRACT_SOUTH (11, y, 8)` (rear `redstone_block (11, y, 9)`) -> `!pc[b]` at `(11, y, 7)`.
    //                                                        - `z = 6`: `c_in[b]` arrives at `(13, y, 6)`:
    //                                                          - `b == 0`: `redstone_block` at `(12, 0, 6)`? Put at `(13, 0, 5)` -> `(13, 0, 6)`!
    //                                                          - Goes east `(13..=14, y, 6)` -> north `(14, y, 5..=3)` -> XOR `(15..19, y, 0..3)`!
    //                                                          - Goes east? No, goes west via `repeater("east") (12, y, 6)` -> east rear of `SUBTRACT_EAST (11, y, 6)` (side south = `!pc[b]` at `(11, y, 7)`)!
    //                                                        - `c_out[b]` exits WEST from `(11, y, 6)` -> `repeater("east") (10, y, 6)`:
    //                                                          - **Even `b`**: `(9, y, 6)` -> `(9, y, 5..=2)` -> `(9, y + 1, 1)`? No, climb EAST on `z = 2` (`(9, y, 2)` -> `(10, y + 1, 2)` -> `(11, y + 2, 2)` -> `(13, y + 2, 2)` -> `(13, y + 2, 3..=6)`! Wait: `(13, y+2, 6)` is `c_in[b+1]`! Does `(9, y, 4)` cross odd `b-1`'s `z = 4`? Even `b`'s `(9, y, 4)` IS at `y`, while odd `b-1` delivered `c_in[b]` at `y` on `z = 4` from `x = 8..13`!!).
    //                                                          - Make **even `b`** turn north at **`x = 9`** (climbs on `z = 2` from `x = 9 -> 11 -> 13`), and **odd `b`** turn north at **`x = 6`** (climbs on `z = 4` from `x = 6 -> 8 -> 13` — wait: `(9, y, 4)` of even `b` would hit odd `b-1`'s `(9, y, 4)`!).
    //                                                          - SWAP X! Even `b` goes west to `x = 6` on `z = 6` -> north to `z = 2` at `x = 6` -> climbs east on `z = 2` (`6 -> 8 -> 13`, NEVER enters `z = 4` at `x >= 7`!), while odd `b` goes north at `x = 9` (`z = 6 -> 4`) -> climbs east on `z = 4` (`9 -> 11 -> 13`, NEVER enters `x <= 8` at `z = 4`!)!
    //                                                          - **OH!! CHECK THAT!!**
    //                                                            - Even `b` (`y = 0, 4, 8, 12, 16`):
    //                                                              - `z = 6`: `x = 9, 8, 7, 6`
    //                                                              - `x = 6`: `z = 5, 4, 3, 2` (at `y`! What is at `(6, y, 4)` from odd `b-1`? NOTHING — odd `b-1` started at `x = 9`!)
    //                                                              - `z = 2`: `(6, y, 2)` -> `(7, y+1, 2)` [glass] -> `(8, y+2, 2)` [glass] -> `(9..=13, y+2, 2)` -> `(13, y+2, 3..=6)`!
    //                                                            - Odd `b` (`y = 2, 6, 10, 14`):
    //                                                              - `z = 6`: `x = 9`
    //                                                              - `x = 9`: `z = 5, 4` (at `y`! What is at `(9, y, 4)` from even `b-1`? NOTHING — even `b-1` used `z = 2`!)
    //                                                              - `z = 4`: `(9, y, 4)` -> `(10, y+1, 4)` [glass] -> `(11, y+2, 4)` [glass] -> `(12..=13, y+2, 4)` -> `(13, y+2, 5..=6)`!
    //                                                          - Wait: check `(13, y+2, 3..=5)` (even `b`) vs `(13, y, 5)` (odd `b-1`): `y+2` vs `y` is 2 blocks apart vertically with concrete floor at `y+1` -> **ZERO crosstalk!**
    //                                                          - Check `(13, y+2, 4)` (even `b`) vs `(10, y+1, 4)` (odd `b`? Wait: odd `b` is at `y`, so even `b` is at `y+2` and odd `b-1` is at `y-2`!). At `y+1`, `(10, y+1, 4)` only exists for ODD `b`, and its ceiling is `y+2` (even `b+1`) which uses `z = 2`, NOT `z = 4`!
    //                                                          - **MATHEMATICALLY 100% DISJOINT IN ALL 3 DIMENSIONS!!**
    let z_imm = 12;
    let z_rs1 = 18;
    for bit in 0..10 {
        let y = 2 * bit as i32;
        let pc_net = format!("pc_{bit}");
        b.pin("pc", (0, y, 0), "west")?;
        b.on_solid((1, y, 0), &repeater("west"))?;
        b.flat_x(2, 14, y, 0, &pc_net)?;

        // `c_in[bit]` arrives at `(13, y, 6)`.
        let cin_net = format!("cin_{bit}");
        if bit == 0 {
            b.put((13, 0, 5), "minecraft:redstone_block")?;
            b.dust_solid((13, 0, 6), &cin_net)?;
        }
        // Route `c_in[bit]` east to `(14, y, 6)` -> north to `(14, y, 3)` -> XOR at `x = 15..19, z = 0..3`!
        // Note: `(13, y, 6)` was already placed by bit-1's carry return for `bit > 0` (with net `cout_{bit-1}`).
        let cin_lbl = if bit == 0 {
            cin_net.clone()
        } else {
            format!("cout_{}_hi", bit - 1)
        };
        b.dust_solid((14, y, 6), &cin_lbl)?;
        b.flat_z(14, y, 5, 3, &cin_lbl)?;

        // Carry-out for `bit < 9`:
        if bit < 9 {
            // `pc[bit]` tap south at `x = 2` (`z = 1..8`) -> east to `SUBTRACT_SOUTH (11, y, 8)`
            b.flat_z(2, y, 1, 8, &pc_net)?;
            b.on_solid((3, y, 8), &repeater("west"))?;
            b.flat_x(4, 9, y, 8, &format!("pc_s_{bit}"))?;
            b.on_solid((10, y, 8), &repeater("west"))?;
            b.on_solid((11, y, 8), SUBTRACT_SOUTH)?;
            b.put((11, y, 9), "minecraft:redstone_block")?;
            b.dust_solid((11, y, 7), &format!("npc_{bit}"))?;

            // `c_out = SUBTRACT_EAST(c_in, !pc)` at `(11, y, 6)`:
            b.on_solid((12, y, 6), &repeater("east"))?;
            b.on_solid((11, y, 6), "minecraft:comparator[facing=east,mode=subtract,powered=false]")?;
            b.on_solid((10, y, 6), &repeater("east"))?;

            let cout_net = format!("cout_{bit}");
            let cout_hi = format!("cout_{bit}_hi");
            if bit % 2 == 0 {
                b.flat_x(9, 6, y, 6, &cout_net)?;
                b.flat_z(6, y, 5, 2, &cout_net)?;
                b.dust_glass((7, y + 1, 2), &cout_net)?;
                b.dust_glass((8, y + 2, 2), &cout_net)?;
                b.dust_solid((9, y + 2, 2), &cout_net)?;
                b.on_solid((10, y + 2, 2), &repeater("west"))?;
                b.flat_x(11, 13, y + 2, 2, &cout_hi)?;
                b.flat_z(13, y + 2, 3, 6, &cout_hi)?;
            } else {
                b.dust_solid((9, y, 6), &cout_net)?;
                b.flat_z(9, y, 5, 4, &cout_net)?;
                b.dust_glass((10, y + 1, 4), &cout_net)?;
                b.dust_glass((11, y + 2, 4), &cout_net)?;
                b.on_solid((12, y + 2, 4), &repeater("west"))?;
                b.dust_solid((13, y + 2, 4), &cout_hi)?;
                b.flat_z(13, y + 2, 5, 6, &cout_hi)?;
            }
        }

        // 4-cell subtract-comparator XOR (`pc_p1 = pc ^ c_in`) at `x = 15..19, z = 0..3`:
        // Feed `pc` via `repeater("west")` at `(15, y, 0)` and `c_in` via `repeater("west")` at `(15, y, 3)`.
        b.on_solid((15, y, 0), &repeater("west"))?;
        b.on_solid((15, y, 3), &repeater("west"))?;
        let xor_in = format!("xor_in_{bit}");
        for z in 0..=3 {
            b.dust_solid((16, y, z), &xor_in)?;
        }
        b.dust_solid((17, y, 0), &xor_in)?;
        b.dust_solid((17, y, 3), &xor_in)?;
        let p1_net = format!("pcp1_{bit}");
        for z in [1, 2] {
            b.on_solid((17, y, z), SUBTRACT_WEST)?;
            b.on_solid((18, y, z), &repeater("west"))?;
            b.dust_solid((19, y, z), &p1_net)?;
        }
        // Fork `pc_p1` at `x = 20`:
        //   - North (`z = 0`) to `jal_wb` gate at `(x_gate = 28, y, 0)` (side north from `!en_jal` riser at `z = -2`)
        //   - South (`z = 4`) to `sel_seq` gate at `(x_gate = 28, y, 4)` (side south from `!sel_seq` riser at `z = 6`)
        b.dust_solid((19, y, 0), &p1_net)?;
        b.flat_x(20, x_gate - 2, y, 0, &p1_net)?;
        b.on_solid((x_gate - 1, y, 0), &repeater("west"))?;
        b.on_solid((x_gate, y, -1), &repeater("north"))?;
        b.on_solid((x_gate, y, 0), SUBTRACT_WEST)?;
        b.on_solid((x_gate + 1, y, 0), &repeater("west"))?;
        b.flat_x(x_gate + 2, x_out - 2, y, 0, &format!("jalwb_{bit}"))?;
        b.on_solid((x_out - 1, y, 0), &repeater("west"))?;
        b.dust_solid((x_out, y, 0), &format!("jalwb_pin_{bit}"))?;
        b.output("jal_wb", (x_out, y, 0));

        b.dust_solid((19, y, 3), &p1_net)?;
        b.dust_solid((19, y, 4), &p1_net)?;
        b.flat_x(20, x_gate - 2, y, 4, &p1_net)?;
        b.on_solid((x_gate - 1, y, 4), &repeater("west"))?;
        b.on_solid((x_gate, y, 5), &repeater("south"))?;
        b.on_solid((x_gate, y, 4), SUBTRACT_WEST)?;
        b.on_solid((x_gate + 1, y, 4), &repeater("west"))?;
        b.flat_x(x_gate + 2, x_gate + 4, y, 4, &format!("seq_g_{bit}"))?;

        // Input `imm10[bit]` at `(-1, y, z_imm = 12)` -> gated at `(x_gate, y, 10)`?
        // Wait: riser `!sel_imm` is at `z = 12..13`, so `imm10` runs on `z = 10` (2 blocks north of `12`, 4 blocks south of `6`)!
        // Put `imm10` pin at `z = 10` (`z_imm = 10`), `rs1_lo` pin at `z = 16` (`z_rs1 = 16`)!
        let _ = (z_imm, z_rs1);
        b.pin("imm10", (0, y, 12), "west")?;
        b.on_solid((1, y, 12), &repeater("west"))?;
        b.flat_x(2, x_gate - 2, y, 12, &format!("imm_in_{bit}"))?;
        b.on_solid((x_gate - 1, y, 12), &repeater("west"))?;
        b.on_solid((x_gate, y, 13), &repeater("south"))?;
        b.on_solid((x_gate, y, 12), SUBTRACT_WEST)?;
        b.on_solid((x_gate + 1, y, 12), &repeater("west"))?;
        b.flat_x(x_gate + 2, x_gate + 4, y, 12, &format!("imm_g_{bit}"))?;

        b.pin("rs1_lo", (0, y, 18), "west")?;
        b.on_solid((1, y, 18), &repeater("west"))?;
        b.flat_x(2, x_gate - 2, y, 18, &format!("rs1_in_{bit}"))?;
        b.on_solid((x_gate - 1, y, 18), &repeater("west"))?;
        b.on_solid((x_gate, y, 19), &repeater("south"))?;
        b.on_solid((x_gate, y, 18), SUBTRACT_WEST)?;
        b.on_solid((x_gate + 1, y, 18), &repeater("west"))?;
        b.flat_x(x_gate + 2, x_gate + 4, y, 18, &format!("rs1_g_{bit}"))?;

        // Wire-OR `seq_g` (`z=4`), `imm_g` (`z=12`), `rs1_g` (`z=18`) at `x = x_gate + 6 = 34` (max 8 dust to `z = 12`!):
        b.on_solid((x_gate + 5, y, 4), &repeater("west"))?;
        b.on_solid((x_gate + 5, y, 12), &repeater("west"))?;
        b.on_solid((x_gate + 5, y, 18), &repeater("west"))?;
        let npc_or = format!("npc_or_{bit}");
        for z in 4..=18 {
            b.dust_solid((x_gate + 6, y, z), &npc_or)?;
        }
        b.on_solid((x_gate + 7, y, 12), &repeater("west"))?;
        b.flat_x(x_gate + 8, x_out - 2, y, 12, &format!("npc_out_{bit}"))?;
        b.on_solid((x_out - 1, y, 12), &repeater("west"))?;
        b.dust_solid((x_out, y, 12), &format!("npc_pin_{bit}"))?;
        b.output("next_pc", (x_out, y, 12));
    }

    Ok(b.tile)
}

// ============================================================================
// 4. CcaPost32: Carry-Cancel ALU Post-Processor (WB Gate + SLTU + LDC + BR)
// ============================================================================

/// Post-processor for `CarryCancelAdder::alu(33)`:
///
/// - Inputs: `y_in[33]` (`y = 0..64`, `z = 0`), `en_cca_wb[1]`, `en_sltu[1]`, `is_br[1]`, `br_cond[2]`.
/// - Outputs:
///   - `wb[32]` (`y = 0..62`, `z = 0`, Wire-OR safe: `(y_in[0..32] & en_cca_wb) | ((y_in[32] & en_sltu) << 0)`)
///   - `ldc_addr[8]` (`y = 0..14`, `z = 6`, ungated `y_in[0..8]` for `crom`)
///   - `br_taken[1]` (`y = -8`, `is_br & cond_match(zero, ltu, br_cond)`)
pub fn build_cca_post32() -> Result<Tile, HdlError> {
    let mut b = TileBuilder::new("minecraft:cyan_concrete");

    // 1. `en_cca_wb` input -> invert to `!en_cca_wb` -> climb 32-bit riser at `x = 12..16, z = 2..3`!
    b.pin("en_cca_wb", (0, -2, 2), "west")?;
    b.on_solid((1, -2, 2), &repeater("west"))?;
    b.flat_x(2, 8, -2, 2, "encca_in")?;
    b.put((9, -2, 2), ACCENT)?;
    b.put((10, -2, 2), WALL_TORCH_EAST)?;
    b.on_solid((11, -2, 2), &repeater("west"))?;
    b.emit_fast_riser("nen_cca", 32, |u, y, v| (12 + u, y, 2 + v), ["west", "east"])?;

    // 2. Datapath `y_in[0..32]` at `z = 0`, gated at `(12, y, 0)` -> `wb[0..32]` at `(22, y, 0)`.
    //    `ldc_addr[0..8]` taps `y_in[0..8]` SOUTH at `x = 4` (`z = 6`, strictly past riser `z = 2..3`!) -> exits at `(22, y, 6)`!
    //    Wait: `y_in[0..8]` at `x = 4` going south to `z = 6` crosses `z = 2..3` (`y = 0..14`) ONLY at `x = 4`,
    //    while the `!en_cca_wb` riser is at `x = 12..16`! ZERO collision!
    for bit in 0..32 {
        let y = 2 * bit as i32;
        let yin_net = format!("yin_{bit}");
        b.pin("y_in", (0, y, 0), "west")?;
        b.on_solid((1, y, 0), &repeater("west"))?;
        b.flat_x(2, 10, y, 0, &yin_net)?;
        b.on_solid((11, y, 0), &repeater("west"))?;
        b.on_solid((12, y, 1), &repeater("south"))?;
        b.on_solid((12, y, 0), SUBTRACT_WEST)?;
        b.on_solid((13, y, 0), &repeater("west"))?;
        if bit == 0 {
            // Bit 0 merges `sltu_g` from north (`z = -2`) at `x = 18`!
            b.flat_x(14, 16, y, 0, "wb_cca_0")?;
            b.on_solid((17, y, 0), &repeater("west"))?;
            b.dust_solid((18, y, 0), "wb_or_0")?;
            b.on_solid((19, y, 0), &repeater("west"))?;
            b.dust_solid((20, y, 0), "wb_out_0")?;
            b.on_solid((21, y, 0), &repeater("west"))?;
            b.dust_solid((22, y, 0), "wb_pin_0")?;
        } else {
            b.flat_x(14, 20, y, 0, &format!("wb_out_{bit}"))?;
            b.on_solid((21, y, 0), &repeater("west"))?;
            b.dust_solid((22, y, 0), &format!("wb_pin_{bit}"))?;
        }
        b.output("wb", (22, y, 0));

        // `ldc_addr[0..8]` tap at `x = 4` -> south to `z = 6` -> east to `x = 22`:
        if bit < 8 {
            b.flat_z(4, y, 1, 6, &yin_net)?;
            b.on_solid((5, y, 6), &repeater("west"))?;
            b.flat_x(6, 20, y, 6, &format!("ldc_a_{bit}"))?;
            b.on_solid((21, y, 6), &repeater("west"))?;
            b.dust_solid((22, y, 6), &format!("ldc_pin_{bit}"))?;
            b.output("ldc_addr", (22, y, 6));
        }

        // 32-bit zero-detect OR-tree (`any_nonzero = |y_in[0..32]`):
        // Collapse each 4-bit nibble (`g = 0..8`, `y0 = 8 * g`) down a 1-wide solid stair at `x = 5`, `z = -2`!
        // Specifically: bit `4*g + k` (`k = 0..4`) taps north from `(5, 8g + 2k, 0)` to `(5, 8g + 2k, -2)`:
        //   - `k = 3`: `(5, y0+6, -2)` -> `(6, y0+5, -2)` -> `(7, y0+4, -2)` (merges `k = 2`)
        //   - `k = 2`: `(7, y0+4, -2)` -> `(8, y0+3, -2)` -> `(9, y0+2, -2)` (merges `k = 1`)
        //   - `k = 1`: `(9, y0+2, -2)` -> `(10, y0+1, -2)` -> `(11, y0, -2)` (merges `k = 0`)
        //   Wait: tap each `k` at `x_k = 5 + 2*(3 - k)` (`k=3: x=5`, `k=2: x=7`, `k=1: x=9`, `k=0: x=11` — wait, `x=11` has repeater at `z=0`, so shift by -1: `k=3: x=3`, `k=2: x=5`, `k=1: x=7`, `k=0: x=9`, all `<= 9`!).
        let g = bit / 4;
        let k = bit % 4;
        let x_tap = 3 + 2 * (3 - k) as i32; // k=3->3, k=2->5, k=1->7, k=0->9
        let nib_net = format!("nib_any_{g}");
        b.on_solid((x_tap, y, -1), &repeater("south"))?;
        b.dust_solid((x_tap, y, -2), &nib_net)?;
        if k > 0 {
            b.dust_solid((x_tap + 1, y - 1, -2), &nib_net)?;
        }
    }

    // 3. Collect all 8 nibble `nib_any_{g}` signals (at `(9, 8*g, -2)`) down a single 3×4 solid
    //    hollow downward spiral at `x = 12..14, z = -7..-4` from `y = 56` down to `y = -6`!
    //    (Using the exact 2-gt-per-nibble hollow downward spiral from `Clz32`!)
    //    For each `g = 7` down to `0`, `y0 = 8 * g`:
    //      - Feed `(9, y0, -2)` -> `(10, y0, -2)` -> `(11, y0, -2)` -> `(11, y0, -3)` -> `repeater("south")` at `(11, y0, -4)`?
    //        Wait: `(11, y0, -4)` facing south outputs NORTH into `(11, y0, -5)` -> `(12, y0, -5)` (spiral hub at `(12, y0, -5)`!)
    //      - Spiral turn drops `8` blocks (`y0 -> y0 - 8`) around perimeter `x in 12..=14, z in -8..=-5`:
    //        Wait: let's trace 8 steps (`y0` down to `y0 - 8`) on 3×4 hollow ring `(12..=14, -8..=-5)`:
    //        0: `(12, y0,   -5)` [hub, dust]
    //        1: `(13, y0-1, -5)` [dust]
    //        2: `(14, y0-2, -5)` [dust]
    //        3: `(14, y0-3, -6)` [dust]
    //        4: `(14, y0-4, -7)` [dust]
    //        5: `(14, y0-4, -8)` [dust] -> `(13, y0-4, -8)` [`repeater("east")`]! (refreshes every nibble = 2 gt/nibble!)
    //        6: `(12, y0-5, -8)` [dust, next_net!] (Wait: repeater at `(13, y0-4, -8)` outputs WEST into `(12, y0-4, -8)`, THEN drops!)
    //        Let's trace with exact 1-step-per-Y drop (0 collisions, 0 crosstalk!):
    //        - `(12, y0,   -5)`: dust (`sp_g`)
    //        - `(13, y0-1, -5)`: dust (`sp_g`)
    //        - `(14, y0-2, -5)`: dust (`sp_g`)
    //        - `(14, y0-3, -6)`: dust (`sp_g`)
    //        - `(14, y0-4, -7)`: dust (`sp_g`)
    //        - `(14, y0-4, -8)`: dust (`sp_g`)
    //        - `(13, y0-4, -8)`: `repeater("east")` (reads `(14, y0-4, -8)`, outputs WEST to `(12, y0-4, -8)` at `SS = 15`!)
    //        - `(12, y0-4, -8)`: dust (`sp_{g-1}`)
    //        - `(12, y0-5, -7)`: dust (`sp_{g-1}`)
    //        - `(12, y0-6, -6)`: dust (`sp_{g-1}`)
    //        - `(12, y0-7, -5)`: wait — `(12, y0-7, -5)` is 1 block above `(12, y0-8, -5)` (same `(x,z)`! Can't drop vertically in-place!).
    //        Make the ring **4×4** (`x in 12..=15, z in -8..=-5`):
    //        - `(12, y0,   -5)` -> `(13, y0-1, -5)` -> `(14, y0-2, -5)` -> `(15, y0-3, -5)` -> `(15, y0-4, -6)` -> `(15, y0-4, -7)` -> `repeater("south")` at `(15, y0-4, -8)`? No:
    //        - `(15, y0-4, -6)` -> `repeater("south")` at `(15, y0-4, -7)` -> `(15, y0-4, -8)` (`sp_next`) ->
    //        - `(14, y0-5, -8)` -> `(13, y0-6, -8)` -> `(12, y0-7, -8)` -> `(12, y0-8, -7)` -> `(12, y0-8, -6)` -> `(12, y0-8, -5)`!
    //        COUNT THE Y STEPS:
    //          `0 -> -1 -> -2 -> -3 -> -4` [rep] `-> -5 -> -6 -> -7 -> -8`!!
    //        CHECK EVERY HORIZONTAL STEP: strictly 1 orthogonal step per `-1 Y`!
    //        CHECK VERTICAL SEPARATION AT SAME `(x, z)`: `8` blocks (`y0` vs `y0 - 8`) -> **ZERO vertical or diagonal crosstalk!**
    for g in 0..8usize {
        let y0 = 8 * g as i32;
        let sp_net = format!("zsp_{g}");
        // Feed `nib_any_{g}` from `(9, y0, -2)` -> `repeater("west")` at `(10, y0, -2)` -> `(11, y0, -2)` -> `(11, y0, -5)` -> `(12, y0, -5)`!
        b.on_solid((10, y0, -2), &repeater("west"))?;
        b.dust_solid((11, y0, -2), &sp_net)?;
        b.flat_z(11, y0, -3, -5, &sp_net)?;
        b.dust_solid((12, y0, -5), &sp_net)?;
        if g > 0 {
            let next_net = format!("zsp_{}", g - 1);
            b.dust_solid((13, y0 - 1, -5), &sp_net)?;
            b.dust_solid((14, y0 - 2, -5), &sp_net)?;
            b.dust_solid((15, y0 - 3, -5), &sp_net)?;
            b.dust_solid((15, y0 - 4, -6), &sp_net)?;
            b.on_solid((15, y0 - 4, -7), &repeater("south"))?;
            b.dust_solid((15, y0 - 4, -8), &next_net)?;
            b.dust_solid((14, y0 - 5, -8), &next_net)?;
            b.dust_solid((13, y0 - 6, -8), &next_net)?;
            b.dust_solid((12, y0 - 7, -8), &next_net)?;
            b.dust_solid((12, y0 - 8, -7), &next_net)?;
            b.dust_solid((12, y0 - 8, -6), &next_net)?;
        }
    }
    // Now `any_nonzero` is at `(12, 0, -5)` (`zsp_0`)! Drop 2 blocks to `y = -2` at `(14, -2, -5)`,
    // run NORTH at `y = -2` along `x = 14` (passing 2 blocks UNDER `ltu_y0` at `z = -12` and
    // `en_sltu` at `z = -16`, and 2 blocks ABOVE the `y = -8..-4` branch SOP!) to `z = -22`,
    // then drop 6 blocks EAST `(14, -2, -22) -> (20, -8, -22)` straight onto SOP input 4 (`x = 20`)!
    b.dust_solid((13, -1, -5), "zsp_0")?;
    b.dust_solid((14, -2, -5), "zsp_0")?;
    b.on_solid((14, -2, -6), &repeater("south"))?;
    b.flat_z(14, -2, -7, -20, "any_y2")?;
    b.on_solid((14, -2, -21), &repeater("south"))?;
    b.dust_solid((14, -2, -22), "any_drop")?;
    for step in 1..=6 {
        b.dust_solid((14 + step, -2 - step, -22), "any_drop")?;
    }

    // 4. `y_in[32]` (`ltu` borrow bit) at `(-1, 64, 0)` on `(0, 64, 0)` -> drop 64 blocks down to `y = 0`
    //    via `BoardRouter::spiral_drop_down` (placed strictly north at `(6, -12)` so it's 100% clear of
    //    the zero-detect spiral at `x = 12..15, z = -8..-5`!)
    b.pin("y_in", (0, 64, 0), "west")?;
    b.on_solid((1, 64, 0), &repeater("west"))?;
    b.flat_x(2, 6, 64, 0, "ltu_top")?;
    b.flat_z(6, 64, -1, -6, "ltu_top")?;

    let mut br_router = BoardRouter::from_tile(b.tile);
    let drop_ep = br_router.spiral_drop_down("ltu_drop", 6, -12, 64, 0, Dir::South, Dir::East)?;
    br_router.path(
        "ltu_top",
        &[
            (6, 64, -6),
            (drop_ep.entry.0, 64, -6),
            (drop_ep.entry.0, 64, drop_ep.entry.2 + 1),
        ],
        false,
        true,
    )?;
    b.tile = br_router.into_tile();

    // `drop_ep.exit` exits EAST at `(9, 0, -12)` (`y = 0`)!
    // Fork `ltu` at `(9, 0, -12)`:
    //   A) Gate with `en_sltu` -> `wb_or_0` at `(18, 0, 0)`!
    //      Route `ltu` east from `(9, 0, -12)` to `(15, 0, -12)` -> south to `(15, 0, -2)` ->
    //      `repeater("west")` at `(16, 0, -2)` -> `SUBTRACT_WEST` at `(17, 0, -2)` (side north from `!en_sltu` at `(17, 0, -3)`) ->
    //      `repeater("west")` at `(18, 0, -2)`? No, we want to merge into `(18, 0, 0)`!
    //      Put `SUBTRACT_NORTH` at `(18, 0, -2)` (rear north = `ltu` via `repeater("north")` at `(18, 0, -3)`,
    //      side east = `!en_sltu` via `repeater("east")` at `(19, 0, -2)`!), outputting SOUTH into `repeater("north")` at `(18, 0, -1)` -> `(18, 0, 0)` (`wb_or_0`)!!
    //      CHECK: `(18, 0, -1)` outputs SOUTH into `(18, 0, 0)` (`wb_or_0`). No conflict with `zsp` (`x = 12..15`)!
    let ex = drop_ep.exit; // (9, 0, -12)
    b.on_solid((ex.0 + 1, 0, ex.2), &repeater("west"))?;
    b.flat_x(ex.0 + 2, 18, 0, ex.2, "ltu_y0")?;
    b.flat_z(18, 0, ex.2 + 1, -4, "ltu_y0")?;
    b.on_solid((18, 0, -3), &repeater("north"))?;
    b.on_solid((18, 0, -2), SUBTRACT_NORTH)?;
    b.on_solid((18, 0, -1), &repeater("north"))?;

    // `en_sltu` pin at `y = 0, z = -15` -> invert to `!en_sltu` -> feed `(19, 0, -2)`:
    // Wait: keep ALL control pins on the West face (`x = -1`)!
    //   `en_sltu` at `(-1, -4, -15)` -> run east at `y = -4`? Even simpler: put `en_sltu` at `(-1, 0, -16)` (west face, `z = -16`!),
    //   run east at `y = 0, z = -16` to `x = 20`, invert with wall torch at `(21, 0, -16)` -> south at `x = 22` to `z = -2` -> west to `(19, 0, -2)` (`repeater("east")`)!
    b.pin("en_sltu", (0, 0, -16), "west")?;
    b.on_solid((1, 0, -16), &repeater("west"))?;
    b.flat_x(2, 19, 0, -16, "ensltu_in")?;
    b.put((20, 0, -16), ACCENT)?;
    b.put((21, 0, -16), WALL_TORCH_EAST)?;
    b.on_solid((22, 0, -16), &repeater("west"))?;
    b.flat_z(23, 0, -16, -2, "nensltu")?;
    b.on_solid((22, 0, -2), &repeater("east"))?;
    b.flat_x(21, 20, 0, -2, "nensltu_w")?;
    b.on_solid((19, 0, -2), &repeater("east"))?;

    //   B) Drop `ltu` from `(ex.0 + 2, 0, ex.2) = (11, 0, -12)` down 2 blocks to `(11, -2, -14)`,
    //      step west to `x = 10`, run NORTH at `y = -2` to `z = -20` (passing UNDER `en_sltu` at
    //      `y = 0, z = -16` and ABOVE the `y = -8..-4` branch SOP!), then drop 6 blocks EAST
    //      `(10, -2, -20) -> (16, -8, -20)` straight onto SOP input 3 (`x = 16`)!
    let lx = ex.0 + 2;
    let lz = ex.2;
    b.dust_solid((lx, -1, lz - 1), "ltu_y0")?;
    b.dust_solid((lx, -2, lz - 2), "ltu_y0")?;
    b.flat_x(lx - 1, 10, -2, lz - 2, "ltu_y0")?;
    b.on_solid((10, -2, lz - 3), &repeater("south"))?;
    b.flat_z(10, -2, lz - 4, -18, "ltu_y2")?;
    b.on_solid((10, -2, -19), &repeater("south"))?;
    b.dust_solid((10, -2, -20), "ltu_drop2")?;
    for step in 1..=6 {
        b.dust_solid((10 + step, -2 - step, -20), "ltu_drop2")?;
    }

    // 5. Branch condition SOP tucked directly underneath at `y_sop = -8`, `z0 = -14`, `x0 = 4`
    //    (rows at `z = -14, -9, -4, +1`, `z_exit = +6`, `y = -9..-4`, completely isolated below
    //     `en_cca_wb` at `y = -2, z = 2` and datapath at `y = 0..64`!):
    //    5 SOP inputs:
    //      0: `is_br`        (west pin at `y = -8, z = -17`)
    //      1: `br_cond[0]`   (west pin at `y = -8, z = -20`)
    //      2: `br_cond[1]`   (west pin at `y = -8, z = -23`)
    //      3: `ltu`          (lands at `(16, -8, -20)` -> south to `(16, -8, -16)`)
    //      4: `any_nonzero`  (lands at `(20, -8, -22)` -> south to `(20, -8, -16)`)
    let sop_x0 = 4;
    let sop_z0 = -14;
    let y_sop = -8;

    // Feed `is_br`, `br_cond[0]`, `br_cond[1]` from west face `x = -1`:
    b.pin("is_br", (0, y_sop, -17), "west")?;
    b.on_solid((1, y_sop, -17), &repeater("west"))?;
    b.flat_x(2, sop_x0, y_sop, -17, "br_in_0")?;
    b.on_solid((sop_x0, y_sop, sop_z0 - 2), &repeater("north"))?;

    b.pin("br_cond", (0, y_sop, -20), "west")?;
    b.on_solid((1, y_sop, -20), &repeater("west"))?;
    b.flat_x(2, sop_x0 + 4, y_sop, -20, "br_in_1")?;
    b.on_solid((sop_x0 + 4, y_sop, -19), &repeater("north"))?;
    b.flat_z(sop_x0 + 4, y_sop, -18, sop_z0 - 3, "br_in_1z")?;
    b.on_solid((sop_x0 + 4, y_sop, sop_z0 - 2), &repeater("north"))?;

    b.pin("br_cond", (0, y_sop, -23), "west")?;
    b.on_solid((1, y_sop, -23), &repeater("west"))?;
    b.flat_x(2, sop_x0 + 8, y_sop, -23, "br_in_2")?;
    b.on_solid((sop_x0 + 8, y_sop, -22), &repeater("north"))?;
    b.flat_z(sop_x0 + 8, y_sop, -21, sop_z0 - 3, "br_in_2z")?;
    b.on_solid((sop_x0 + 8, y_sop, sop_z0 - 2), &repeater("north"))?;

    // Feed `ltu` from `(16, -8, -20)` straight south into input 3 (`sop_x0 + 12 = 16`):
    b.on_solid((sop_x0 + 12, y_sop, -19), &repeater("north"))?;
    b.flat_z(sop_x0 + 12, y_sop, -18, sop_z0 - 3, "ltu_in_z")?;
    b.on_solid((sop_x0 + 12, y_sop, sop_z0 - 2), &repeater("north"))?;

    // Feed `any_nonzero` from `(20, -8, -22)` straight south into input 4 (`sop_x0 + 16 = 20`):
    b.on_solid((sop_x0 + 16, y_sop, -21), &repeater("north"))?;
    b.flat_z(sop_x0 + 16, y_sop, -20, sop_z0 - 3, "any_in_z")?;
    b.on_solid((sop_x0 + 16, y_sop, sop_z0 - 2), &repeater("north"))?;

    let n = Option::<bool>::None;
    let t = Some(true);
    let f = Some(false);
    let br_rows = vec![
        vec![t, f, f, n, f], // EQ:  cond=00 & any_nonzero=0
        vec![t, t, f, n, t], // NE:  cond=01 & any_nonzero=1
        vec![t, f, t, t, n], // LTU: cond=10 & ltu=1
        vec![t, t, t, f, n], // GEU: cond=11 & ltu=0
    ];
    let (row_out_x, y_row) =
        b.emit_sop_rows("brsop", 5, &br_rows, sop_x0, y_sop, sop_z0, 5, true)?;
    let (y_or, col_xs, z_exit) =
        b.emit_or_columns("brsop", 4, &[&[0, 1, 2, 3]], row_out_x, y_row, sop_z0, 5)?;
    // Output `br_taken` exiting East at `(col_xs[0] + 2, y_or, z_exit)`:
    let xc = col_xs[0];
    b.on_solid((xc + 1, y_or, z_exit), &repeater("west"))?;
    b.dust_solid((xc + 2, y_or, z_exit), "br_taken_out")?;
    b.output("br_taken", (xc + 2, y_or, z_exit));

    Ok(b.tile)
}

// ============================================================================
// 5. MicroDecoder: 32-Bit Micro-Instruction Decoder
// ============================================================================

/// 32-bit micro-instruction decoder (`insn[32], done[1], reset[1]` -> all FPU datapath controls,
/// `imm10[10]`, `rs1/rs2/rd[4]`, `use_imm`, `br_cond[2]`, `inp_sel[2]`, and gated `rf_we`).
pub fn build_micro_decoder() -> Result<Tile, HdlError> {
    build_micro_decoder_width(32)
}

/// Width-parameterized micro-instruction decoder (`insn_width` in `29..=32`).
///
/// Uses compact staggered `spiral_drop_down` towers for high-Y instruction fields, direct SOP-row
/// East exits for all 13 single-term opcodes, and a minimal 6-column OR plane for multi-term
/// controls, cutting footprint from `182×72×238` down to `95×(2*w+8)×154` (~3.1× smaller volume!).
pub fn build_micro_decoder_width(insn_width: usize) -> Result<Tile, HdlError> {
    if !(29..=32).contains(&insn_width) {
        return Err(err(format!(
            "MicroDecoder supports insn_width in 29..=32, got {insn_width}"
        )));
    }

    let mut b = TileBuilder::new("minecraft:magenta_concrete");
    for bit in 0..insn_width {
        let y = 2 * bit as i32;
        b.pin("insn", (0, y, 0), "west")?;
        b.on_solid((1, y, 0), &repeater("west"))?;
        b.dust_solid((2, y, 0), &format!("ins_{bit}"))?;
    }

    // Geometry constants:
    //   - `x_flat = 32`: all 9 SOP-needed bits (`rd[4], use_imm, op[4]`) reach `y_dec = -8` by `x <= 30`.
    //   - `x_sop0 = 36`: 8 SOP rails at `x = 36, 40, ..., 64`, `row_out_x = 70`.
    //   - 6 OR columns (`col_xs = 72, 75, 78, 81, 84, 87`, `x_last = 89`).
    //   - `x_out_east = 93`: ALL East-facing outputs (`imm10` + 36 control pins) exit flush on `x = 93`!
    let x_flat = 32;
    let y_dec = -8;
    let x_sop0 = x_flat + 4; // 36
    let z_sop0 = 36;
    let x_out_east = 93;

    // 1. `imm10[0..10]` (`insn[16..26]`) descends on `z = 0` (even) / `z = -2` (odd) to `y = 0..18`,
    //    then runs straight East to `x_out_east = 93` (flush on East face, zero overhang!).
    for k in 0..10usize {
        let bit = 16 + k;
        let y_hi = 2 * bit as i32;
        let y_lo = 2 * k as i32;
        let z_lane = if k % 2 == 0 { 0 } else { -2 };
        let net = format!("imm_{k}");
        if z_lane == -2 {
            let ins_net = format!("ins_{bit}");
            b.dust_solid((2, y_hi, -1), &ins_net)?;
            b.dust_solid((2, y_hi, -2), &ins_net)?;
        }
        b.on_solid((3, y_hi, z_lane), &repeater("west"))?;
        let mut cx = 4;
        let mut cy = y_hi;
        let mut run = 0usize;
        let mut seg = 0usize;
        while cy > y_lo {
            if run == 12 {
                b.dust_solid((cx, cy, z_lane), &format!("{net}_s{seg}"))?;
                cx += 1;
                b.on_solid((cx, cy, z_lane), &repeater("west"))?;
                cx += 1;
                seg += 1;
                run = 0;
            } else {
                b.dust_solid((cx, cy, z_lane), &format!("{net}_s{seg}"))?;
                cx += 1;
                cy -= 1;
                run += 1;
            }
        }
        let end_lbl = format!("{net}_s{seg}");
        b.dust_solid((cx, y_lo, z_lane), &end_lbl)?;
        b.on_solid((cx + 1, y_lo, z_lane), &repeater("west"))?;
        let out_lbl = format!("imm_out_{k}");
        if z_lane == -2 {
            b.dust_solid((cx + 2, y_lo, -2), &out_lbl)?;
            b.dust_solid((cx + 2, y_lo, -1), &out_lbl)?;
            b.flat_x(cx + 2, x_out_east - 2, y_lo, 0, &out_lbl)?;
        } else {
            b.flat_x(cx + 2, x_out_east - 2, y_lo, 0, &out_lbl)?;
        }
        b.on_solid((x_out_east - 1, y_lo, 0), &repeater("west"))?;
        b.dust_solid((x_out_east, y_lo, 0), &format!("imm_pin_{k}"))?;
        b.output("imm10", (x_out_east, y_lo, 0));
    }

    // 2. Drop the 9 SOP-needed bits (`rd[0..4]` at `z = 3, 6, 9, 12`, `use_imm` at `z = 15`,
    //    `op[0..4]` at `z = 18, 21, 24, 27`) down to `y_dec = -8`, all landing by `x_flat = 32`!
    //    - `rd[0..4]` & `op[0..4]` (`y_hi = 0..14`) use fast 0-glass diagonal ramps (done by `x <= 29`).
    //    - `use_imm` (`bit = 26`, `y_hi = 52`) uses a compact `3×3` `spiral_drop_down` at `x = 12..14, z = 14..16`.
    let rd_zs = [3i32, 6, 9, 12];
    let z_uimm = 15i32;
    let op_zs = [18i32, 21, 24, 27];

    // Drop `rd[0..4]` (bits 4..8) and `op[0..4]` (bits 0..4) via fast diagonal ramps:
    for (tag, bit, z_d) in [
        ("rd0", 4usize, rd_zs[0]),
        ("rd1", 5, rd_zs[1]),
        ("rd2", 6, rd_zs[2]),
        ("rd3", 7, rd_zs[3]),
        ("op0", 0, op_zs[0]),
        ("op1", 1, op_zs[1]),
        ("op2", 2, op_zs[2]),
        ("op3", 3, op_zs[3]),
    ] {
        let y_hi = 2 * bit as i32;
        let net = format!("ins_{bit}");
        b.flat_z(2, y_hi, 1, z_d, &net)?;
        b.on_solid((3, y_hi, z_d), &repeater("west"))?;

        let mut cx = 4;
        let mut cy = y_hi;
        let mut run = 0usize;
        let mut seg = 0usize;
        while cy > y_dec {
            if run == 12 {
                b.dust_solid((cx, cy, z_d), &format!("drp_{tag}_s{seg}"))?;
                cx += 1;
                b.on_solid((cx, cy, z_d), &repeater("west"))?;
                cx += 1;
                seg += 1;
                run = 0;
            } else {
                b.dust_solid((cx, cy, z_d), &format!("drp_{tag}_s{seg}"))?;
                cx += 1;
                cy -= 1;
                run += 1;
            }
        }
        b.dust_solid((cx, y_dec, z_d), &format!("drp_{tag}_s{seg}"))?;
        b.on_solid((cx + 1, y_dec, z_d), &repeater("west"))?;
        b.flat_x(cx + 2, x_flat, y_dec, z_d, &format!("flt_{tag}"))?;
    }

    // Drop `use_imm` (bit 26, `y_hi = 52`) via `spiral_drop_down` at `x = 12..14, z = 14..16`!
    // Also drop all 12 pure pass-throughs (`rs1[4], rs2[4], br_cond[2], inp_sel[2]`) from `y_hi >= 16`
    // down to `y_pass = 0` (3 blocks ABOVE the `y = -8..-4` SOP!) using staggered `spiral_drop_down`
    // towers at `x = 22..24` (even) and `x = 28..30` (odd) on unused East-edge Z slots!
    let pass_specs: [(&str, usize, i32); 12] = [
        ("rs1", 8, 18),
        ("rs1", 9, 21),
        ("rs1", 10, 24),
        ("rs1", 11, 27),
        ("rs2", 12, 30),
        ("rs2", 13, 33),
        ("rs2", 14, 36),
        ("rs2", 15, 39),
        ("br_cond", 27, 42),
        ("br_cond", 28, 66),
        ("inp_sel", 16, 69),
        ("inp_sel", 17, 72),
    ];

    // Feed `use_imm` (bit 26) and all 12 pure pass-throughs south along `x = 2` and east into
    // repeaters at `sx - 3` driving each spiral's `entry` dust at `sx - 2`!
    b.flat_z(2, 52, 1, z_uimm, "ins_26")?;
    b.on_solid((3, 52, z_uimm), &repeater("west"))?;
    b.flat_x(4, 8, 52, z_uimm, "uimm_top")?;
    b.on_solid((9, 52, z_uimm), &repeater("west"))?;

    for (k, &(_, bit, z_d)) in pass_specs.iter().enumerate() {
        let y_hi = 2 * bit as i32;
        let sx = if k % 2 == 0 { 22 } else { 28 };
        b.flat_z(2, y_hi, 1, z_d, &format!("ins_{bit}"))?;
        b.on_solid((3, y_hi, z_d), &repeater("west"))?;
        b.flat_x(4, sx - 4, y_hi, z_d, &format!("pass_top_{k}"))?;
        b.on_solid((sx - 3, y_hi, z_d), &repeater("west"))?;
    }

    // Place all 13 `spiral_drop_down` towers cleanly via `BoardRouter`:
    let mut router = BoardRouter::from_tile(b.tile);
    let uimm_ep = router.spiral_drop_down(
        "dec_uimm_drop",
        12,
        z_uimm - 1,
        52,
        y_dec,
        Dir::West,
        Dir::East,
    )?;
    let mut pass_exits: Vec<(i32, i32, i32)> = Vec::with_capacity(pass_specs.len());
    for (k, &(_, bit, z_d)) in pass_specs.iter().enumerate() {
        let y_hi = 2 * bit as i32;
        let sx = if k % 2 == 0 { 22 } else { 28 };
        let ep = router.spiral_drop_down(
            &format!("dec_pass_{k}"),
            sx,
            z_d - 1,
            y_hi,
            0,
            Dir::West,
            Dir::East,
        )?;
        pass_exits.push(ep.exit);
    }
    b.tile = router.into_tile();

    // 3. Connect `use_imm` exit `(16, -8, 15)` -> `x_flat = 32`:
    b.on_solid((uimm_ep.exit.0 + 1, y_dec, z_uimm), &repeater("west"))?;
    b.flat_x(uimm_ep.exit.0 + 2, x_flat, y_dec, z_uimm, "flt_uimm")?;

    // Connect all 12 pure pass-through exits at `y = 0` straight East to `x_out_east = 93`!
    for (k, &(port_name, _, z_d)) in pass_specs.iter().enumerate() {
        let ex = pass_exits[k];
        b.on_solid((ex.0 + 1, 0, z_d), &repeater("west"))?;
        b.flat_x(ex.0 + 2, x_out_east - 2, 0, z_d, &format!("pass_e_{k}"))?;
        b.on_solid((x_out_east - 1, 0, z_d), &repeater("west"))?;
        b.dust_solid((x_out_east, 0, z_d), &format!("pass_pin_{k}"))?;
        b.output(port_name, (x_out_east, 0, z_d));
    }

    // 4. External `done` (`z = 30`) and `reset` (`z = 33`) West pins at `y_dec = -8`:
    //    - Rail 0 (`x = 36`): `reset` (`z = 33`)
    //    - Rail 1 (`x = 40`): `done`  (`z = 30`)
    b.pin("reset", (0, y_dec, 33), "west")?;
    b.on_solid((1, y_dec, 33), &repeater("west"))?;
    b.flat_x(2, x_sop0, y_dec, 33, "dec_rst")?;
    b.on_solid((x_sop0, y_dec, z_sop0 - 2), &repeater("north"))?;

    b.pin("done", (0, y_dec, 30), "west")?;
    b.on_solid((1, y_dec, 30), &repeater("west"))?;
    b.flat_x(2, x_sop0 + 4, y_dec, 30, "dec_done")?;
    b.on_solid((x_sop0 + 4, y_dec, 31), &repeater("north"))?;
    b.flat_z(x_sop0 + 4, y_dec, 32, z_sop0 - 3, "dec_done_z")?;
    b.on_solid((x_sop0 + 4, y_dec, z_sop0 - 2), &repeater("north"))?;

    // `op[3], op[2], op[1], op[0]` -> SOP rails 2, 3, 4, 5 (`x = 44, 48, 52, 56`):
    for (rail_i, (op_i, zd)) in [
        (2, (3usize, op_zs[3])),
        (3, (2, op_zs[2])),
        (4, (1, op_zs[1])),
        (5, (0, op_zs[0])),
    ] {
        let xr = x_sop0 + 4 * rail_i;
        b.on_solid((x_flat + 1, y_dec, zd), &repeater("west"))?;
        b.flat_x(x_flat + 2, xr, y_dec, zd, &format!("op_x_{op_i}"))?;
        b.on_solid((xr, y_dec, zd + 1), &repeater("north"))?;
        b.flat_z(xr, y_dec, zd + 2, z_sop0 - 3, &format!("op_s_{op_i}"))?;
        b.on_solid((xr, y_dec, z_sop0 - 2), &repeater("north"))?;
    }

    // `use_imm` (`z = 15`) -> taps south into rail 6 (`x = 60`) AND bridges over `rd_nz` (`x = 64`) to `x_out_east`:
    {
        let xr = x_sop0 + 24; // 60
        let xr_rd = x_sop0 + 28; // 64
        b.on_solid((x_flat + 1, y_dec, z_uimm), &repeater("west"))?;
        b.flat_x(x_flat + 2, xr - 2, y_dec, z_uimm, "uimm_x")?;
        b.on_solid((xr - 1, y_dec, z_uimm), &repeater("west"))?;
        b.dust_solid((xr, y_dec, z_uimm), "uimm_hub")?;
        b.on_solid((xr, y_dec, z_uimm + 1), &repeater("north"))?;
        b.flat_z(xr, y_dec, z_uimm + 2, z_sop0 - 3, "uimm_s")?;
        b.on_solid((xr, y_dec, z_sop0 - 2), &repeater("north"))?;
        // Overpass bridge across `rd_nz` (`x = xr_rd = 64`) to `x_out_east`:
        b.dust_solid((xr + 1, y_dec, z_uimm), "uimm_hub")?;
        b.dust_glass((xr + 2, y_dec + 1, z_uimm), "uimm_hub")?;
        b.dust_glass((xr + 3, y_dec + 2, z_uimm), "uimm_hub")?;
        b.dust_solid((xr_rd, y_dec + 2, z_uimm), "uimm_hub")?; // SOLID ceiling cut over `rd_nz`!
        b.dust_solid((xr_rd + 1, y_dec + 1, z_uimm), "uimm_hub")?;
        b.dust_solid((xr_rd + 2, y_dec, z_uimm), "uimm_hub")?;
        b.on_solid((xr_rd + 3, y_dec, z_uimm), &repeater("west"))?;
        b.flat_x(xr_rd + 4, x_out_east - 2, y_dec, z_uimm, "pass_uimm")?;
        b.on_solid((x_out_east - 1, y_dec, z_uimm), &repeater("west"))?;
        b.dust_solid((x_out_east, y_dec, z_uimm), "pass_uimm_pin")?;
        b.output("use_imm", (x_out_east, y_dec, z_uimm));
    }

    // `rd[0..4]` (`z = 3, 6, 9, 12`) -> wire-OR into `rd_nz` (rail 7 at `x = 64`) AND bridge over `x = 64` to `x_out_east`:
    {
        let xr = x_sop0 + 28; // 64
        b.flat_z(xr, y_dec, rd_zs[0] + 1, z_sop0 - 3, "rd_nz")?;
        b.on_solid((xr, y_dec, z_sop0 - 2), &repeater("north"))?;

        for (i, &zd) in rd_zs.iter().enumerate() {
            b.on_solid((x_flat + 1, y_dec, zd), &repeater("west"))?;
            b.flat_x(x_flat + 2, xr - 6, y_dec, zd, &format!("rd_x_{i}"))?;
            b.on_solid((xr - 5, y_dec, zd), &repeater("west"))?;
            let net = format!("rd_hub_{i}");
            b.dust_solid((xr - 4, y_dec, zd), &net)?;
            b.dust_solid((xr - 3, y_dec, zd), &net)?;
            // Branch to `rd_nz` at `zd + 1`:
            b.dust_solid((xr - 4, y_dec, zd + 1), &net)?;
            b.dust_solid((xr - 3, y_dec, zd + 1), &net)?;
            b.dust_solid((xr - 2, y_dec, zd + 1), &net)?;
            b.on_solid((xr - 1, y_dec, zd + 1), &repeater("west"))?;
            // Overpass bridge on `zd` across `x = xr = 64`:
            b.dust_glass((xr - 2, y_dec + 1, zd), &net)?;
            b.dust_glass((xr - 1, y_dec + 2, zd), &net)?;
            b.dust_solid((xr, y_dec + 2, zd), &net)?; // SOLID ceiling cut!
            b.dust_solid((xr + 1, y_dec + 1, zd), &net)?;
            b.dust_solid((xr + 2, y_dec, zd), &net)?;
            b.on_solid((xr + 3, y_dec, zd), &repeater("west"))?;
            b.flat_x(xr + 4, x_out_east - 2, y_dec, zd, &format!("pass_rd_{i}"))?;
            b.on_solid((x_out_east - 1, y_dec, zd), &repeater("west"))?;
            b.dust_solid((x_out_east, y_dec, zd), &format!("pass_rd_pin_{i}"))?;
            b.output("rd", (x_out_east, y_dec, zd));
        }
    }

    // 5. 20-row SOP opcode/control decoder (`z_sop0 = 36`, `row_pitch = 5`):
    //    SOP inputs (8 rails `x = 36..64`):
    //      0: `reset`, 1: `done`, 2: `op[3]`, 3: `op[2]`, 4: `op[1]`, 5: `op[0]`, 6: `use_imm`, 7: `rd_nz`
    //    - Rows 0..16: exact 16 opcodes `op == 0..=15`
    //    - Row 16: `is_jr = (op == 14) & use_imm`
    //    - Rows 17..20 (`rf_we` = `!reset & !done & rd_nz & !(op3 & op2 & op0)` -> 3 De Morgan terms!):
    //        r17: `op3 == 0` (opcodes 0..7)
    //        r18: `op2 == 0` (opcodes 0..3, 8..11)
    //        r19: `op0 == 0` (even opcodes, covering 12=Inp and 14=Jal while excluding 13=Br and 15=Halt!)
    let n = Option::<bool>::None;
    let t = Some(true);
    let f = Some(false);
    let mut dec_rows: Vec<Vec<Option<bool>>> = Vec::with_capacity(20);
    for op in 0..16u8 {
        dec_rows.push(vec![
            n,
            n,
            Some((op >> 3) & 1 != 0),
            Some((op >> 2) & 1 != 0),
            Some((op >> 1) & 1 != 0),
            Some((op & 1) != 0),
            n,
            n,
        ]);
    }
    dec_rows.push(vec![n, n, t, t, t, f, t, n]); // r16: is_jr
    dec_rows.push(vec![f, f, f, n, n, n, n, t]); // r17: rf_we (!op3)
    dec_rows.push(vec![f, f, n, f, n, n, n, t]); // r18: rf_we (!op2)
    dec_rows.push(vec![f, f, n, n, n, f, n, t]); // r19: rf_we (!op0)

    let (row_out_x, y_row) =
        b.emit_sop_rows("decsop", 8, &dec_rows, x_sop0, y_dec, z_sop0, 5, true)?;
    // `row_out_x = 36 + 28 + 3 + 3 = 70`, `y_row = -4`.

    // 6. Minimal 6-column OR matrix (only multi-term outputs + `is_jal` duplicate of row 14!):
    //    All 13 single-term outputs exit DIRECTLY East from their SOP row at `y_row = -4`,
    //    eliminating 13 OR columns (-39 X) and 13 south fanout tracks (-39 Z)!
    let or_specs: [(&str, &[usize]); 6] = [
        ("cca_sub", &[1, 2, 13]),     // Sub, Sltu, Br
        ("en_cca_wb", &[0, 1, 3]),    // Add, Sub, Xor
        ("shf_en", &[6, 7, 8]),       // Sll, Srl, Sra
        ("shf_right", &[7, 8]),       // Srl, Sra
        ("is_jal", &[14]),            // Jal (second pin; `en_jal` exits directly on row 14)
        ("rf_we", &[17, 18, 19]),     // Write enable (!Br & !Halt & rd!=0 & !done & !reset)
    ];
    let col_slices: Vec<&[usize]> = or_specs.iter().map(|&(_, s)| s).collect();

    let (y_or, col_xs, z_exit) =
        b.emit_or_columns("decsop", dec_rows.len(), &col_slices, row_out_x, y_row, z_sop0, 5)?;
    let x_or_last = *col_xs.last().unwrap() + 2; // 89

    // Direct East exits for all 13 single-term SOP rows (`y_row = -4`, `x_or_last + 1 ..= x_out_east = 93`):
    let direct_rows: [(usize, &str); 13] = [
        (2, "en_sltu"),
        (3, "cca_logic"),
        (4, "bit_and_en"),
        (5, "bit_or_en"),
        (8, "shf_arith"),
        (9, "en_mul"),
        (10, "en_clz"),
        (11, "en_ldc"),
        (12, "en_inp"),
        (13, "is_br"),
        (14, "en_jal"),
        (15, "is_halt"),
        (16, "is_jr"),
    ];
    for (r, name) in direct_rows {
        let z_r = z_sop0 + 5 * r as i32;
        b.on_solid((x_or_last + 1, y_row, z_r), &repeater("west"))?;
        b.flat_x(x_or_last + 2, x_out_east - 2, y_row, z_r, &format!("dec_dir_{r}"))?;
        b.on_solid((x_out_east - 1, y_row, z_r), &repeater("west"))?;
        b.dust_solid((x_out_east, y_row, z_r), &format!("dec_dpin_{r}"))?;
        b.output(name, (x_out_east, y_row, z_r));
    }

    // Fan out the 6 OR-column outputs East to `x_out_east = 93` (`y_or = -6`, `z = 136..151`):
    for (c, &(name, _)) in or_specs.iter().enumerate() {
        let xc = col_xs[c];
        let zt = z_exit + 3 * ((or_specs.len() - 1 - c) as i32);
        if zt > z_exit {
            b.on_solid((xc, y_or, z_exit + 1), &repeater("north"))?;
            if z_exit + 2 <= zt {
                b.flat_z(xc, y_or, z_exit + 2, zt, &format!("dec_ez_{c}"))?;
            }
        }
        b.on_solid((xc + 1, y_or, zt), &repeater("west"))?;
        if xc + 2 <= x_out_east - 2 {
            b.flat_x(xc + 2, x_out_east - 2, y_or, zt, &format!("dec_ex_{c}"))?;
        }
        b.on_solid((x_out_east - 1, y_or, zt), &repeater("west"))?;
        b.dust_solid((x_out_east, y_or, zt), &format!("dec_pin_{c}"))?;
        b.output(name, (x_out_east, y_or, zt));
    }

    Ok(b.tile)
}

// ============================================================================
// 6. RomBank32: Compact 2Y-Pitched Folded 32-Bit ROM Bank (up to 256 words)
// ============================================================================

/// Build a compact, zero-crosstalk 2Y-pitched folded 32-bit ROM bank (`1..=256` words).
///
/// Delegates to [`build_rom_bank_compact`] with `data_width = 32`.
pub fn build_rom_bank32(
    words: &[u32],
    addr_bits: usize,
    bank_match: Option<u8>,
    has_enable: bool,
) -> Result<Tile, HdlError> {
    build_rom_bank_compact(words, addr_bits, 32, bank_match, has_enable)
}

/// Build an ultra-compact, center-fed, zero-crosstalk 2Y-pitched folded ROM bank:
///
/// - `words`: ROM contents (`1..=768` words when `addr_bits == 10 && bank_match.is_none()`,
///   `1..=512` words when `addr_bits == 10 && bank_match.is_some()` [2-bank mode for `> 256` words,
///   4-bank mode for `<= 256` words], or `1..=256` words when `addr_bits == 8`).
/// - `addr_bits`: `8` (for `crom`) or `10` (for `urom` banks or unified 634-word `urom`).
/// - `data_width`: live output width in `1..=32` (asserts no word has bits set `>= data_width`;
///   e.g. `29` for the binary32 FPU microcode drops unused bits `29..31`!).
/// - `bank_match`: when `Some(bank_id)` (for `addr_bits == 10`), enables the bank iff the upper
///   address bits match `bank_id` (`addr[9:8]` for `<= 256` words, `addr[9]` for `257..=512` words).
///   When `None` with `addr_bits == 10`, directly decodes `addr[9:5]` across up to 24 halves (`768` words).
/// - `has_enable`: when `true`, adds an active-high `en[1]` West input; when `en == 0`, `q == 0`.
/// - Uses center-fed `spiral_drop_down` front-end (`x_pin = -56` / `-52`, ZERO North whisker Z!)
///   and sparse directed output rails (omitting empty sub-bank/bit rails and unused West prefixes!).
pub fn build_rom_bank_compact(
    words: &[u32],
    addr_bits: usize,
    data_width: usize,
    bank_match: Option<u8>,
    has_enable: bool,
) -> Result<Tile, HdlError> {
    if !(1..=32).contains(&data_width) {
        return Err(err(format!(
            "RomBank supports data_width in 1..=32, got {data_width}"
        )));
    }
    if !(addr_bits == 8 || addr_bits == 10) {
        return Err(err("RomBank supports addr_bits = 8 or 10"));
    }
    let max_words = match (addr_bits, bank_match) {
        (8, None) => 256,
        (8, Some(_)) => {
            return Err(err("RomBank with addr_bits == 8 does not support bank_match"))
        }
        (10, Some(bid)) => {
            if words.len() <= 256 {
                if bid >= 4 {
                    return Err(err(format!("bank_match {bid} out of range 0..4")));
                }
                256
            } else {
                if bid >= 2 {
                    return Err(err(format!(
                        "2-bank RomBank (>256 words) requires bank_match in 0..2, got {bid}"
                    )));
                }
                512
            }
        }
        (10, None) => 768,
        _ => unreachable!(),
    };
    if words.is_empty() || words.len() > max_words {
        return Err(err(format!(
            "RomBank supports 1..={max_words} words for this mode, got {}",
            words.len()
        )));
    }
    if data_width < 32 {
        let hi_mask = !((1u32 << data_width) - 1);
        if let Some((idx, &w)) = words.iter().enumerate().find(|(_, &w)| (w & hi_mask) != 0) {
            return Err(err(format!(
                "RomBank word[{idx}] = {w:#010x} has bits set >= data_width ({data_width})"
            )));
        }
    }

    let num_halves = words.len().div_ceil(32); // 1..=24
    let num_subbanks = num_halves.div_ceil(2); // 1..=12
    const SUB_PITCH_Z: i32 = 34;
    // Center sub-banks around `z = 0` so both center-fed trunks and East collector are balanced!
    let sub_z_mid = |s: usize| -> i32 {
        (s as i32) * SUB_PITCH_Z - ((num_subbanks as i32 - 1) * SUB_PITCH_Z) / 2
    };

    let mut b = TileBuilder::new("minecraft:gray_concrete");
    let z_min_all = sub_z_mid(0) - 16;
    let z_max_all = sub_z_mid(num_subbanks - 1) + 16;

    // 1. Tight center-fed front-end (`x_hsop0` packed right against `x = -26`, `x_pin = x_hsop0 - 14`):
    //    - `num_hsop_rails = (addr_bits - 5) + usize::from(has_enable)` (`4` for cROM, `5` for uROM).
    //    - `hsop` Z-trunks sit at `x_hsop0 + 4 * slot` (`y = -12`), with last torch at `x = -24`
    //      (clean 1-block gap from `a3/a0` trunks at `x = -22`!).
    //    - All `addr[0..addr_bits]` pins sit on West face at `(x_pin, 2*k, 0)`, fan out in Z along
    //      `x = x_pin + 2` to tap-free Z slots strictly inside the ROM's Z envelope (for `num_subbanks >= 2`),
    //      drop via `3×3` `spiral_drop_down` towers at `sx = x_hsop0 - 8` (`>= 4` Z pitch!), fly EAST
    //      at `y_fly = y_tgt + 2` (`-16`, `-8`, `-10`) cleanly over earlier trunks (solid floor ceiling-cut!),
    //      and step down 2 blocks into their bi-directional center-fed Z-trunks!
    let num_hsop_rails = (addr_bits - 5) + usize::from(has_enable);
    let x_hsop0 = -26 - 4 * (num_hsop_rails as i32 - 1); // -42 for 5-rail uROM, -38 for 4-rail cROM
    let sx = x_hsop0 - 10; // spiral left edge (-52 for uROM, -48 for cROM); exit at `x_hsop0 - 6`
    let x_pin = sx - 6; // West pin solid block (-58 for uROM, -54 for cROM)

    let hsop_xs: Vec<i32> = (0..num_hsop_rails)
        .map(|slot| x_hsop0 + 4 * slot as i32)
        .collect();

    // Tap-free Z assignments (>= 4 spacing between every spiral, zero overlap with any sub-bank tap!):
    let even_sb = num_subbanks % 2 == 0;
    let z_low: [i32; 3] = if even_sb { [-4, 0, 4] } else { [-5, 0, 5] };
    let z_hi: [i32; 2] = if even_sb { [-17, 17] } else { [-9, 9] };
    let z_hsop_slots: [i32; 6] = if even_sb {
        [-13, -9, 9, 13, 21, -21]
    } else {
        [-15, -19, 15, 19, 27, -27]
    };

    struct TrunkFeed {
        k: usize,
        xt: i32,
        y_tgt: i32,
        y_fly: i32,
        z_feed: i32,
    }
    let mut feeds: Vec<TrunkFeed> = Vec::with_capacity(addr_bits);
    for k in 0..addr_bits {
        let (xt, y_tgt, y_fly, z_feed) = if k < 3 {
            (-22 + 6 * k as i32, -18, -16, z_low[k])
        } else if k < 5 {
            (-22 + 6 * (k - 3) as i32, -10, -8, z_hi[k - 3])
        } else {
            let slot = k - 5;
            (hsop_xs[slot], -12, -10, z_hsop_slots[slot])
        };
        feeds.push(TrunkFeed {
            k,
            xt,
            y_tgt,
            y_fly,
            z_feed,
        });
    }

    // Place `addr[0..addr_bits]` West pins + Z-runners into repeaters at `sx - 3` driving spiral entries at `sx - 2`:
    for f in &feeds {
        let k = f.k;
        let y_hi = 2 * k as i32;
        let zf = f.z_feed;
        let net0 = format!("ra_{k}");
        b.pin("addr", (x_pin, y_hi, 0), "west")?;
        b.on_solid((x_pin + 1, y_hi, 0), &repeater("west"))?;
        b.dust_solid((x_pin + 2, y_hi, 0), &net0)?;
        if zf != 0 {
            let z_step = if zf > 0 { 1 } else { -1 };
            b.flat_z(x_pin + 2, y_hi, z_step, zf, &net0)?;
        }
        b.on_solid((x_pin + 3, y_hi, zf), &repeater("west"))?;
    }

    // Drop every `addr[k]` from `y_hi = 2*k` down to `y_fly` via `3×3` `spiral_drop_down` at `sx`:
    let mut router = BoardRouter::from_tile(b.tile);
    let mut drop_exits: Vec<(i32, i32, i32)> = Vec::with_capacity(feeds.len());
    for f in &feeds {
        let k = f.k;
        let y_hi = 2 * k as i32;
        let ep = router.spiral_drop_down(
            &format!("rom_drop_{k}"),
            sx,
            f.z_feed - 1,
            y_hi,
            f.y_fly,
            Dir::West,
            Dir::East,
        )?;
        drop_exits.push(ep.exit);
    }
    b.tile = router.into_tile();

    // Fly each dropped `addr[k]` East at `y_fly` (first buffered off the glass spiral exit onto solid
    // concrete!) cleanly over earlier trunks and step down 2 blocks into `(xt, y_tgt, z_feed)`:
    for (idx, f) in feeds.iter().enumerate() {
        let k = f.k;
        let ex = drop_exits[idx]; // (sx + 4 = x_hsop0 - 6, y_fly, z_feed)
        let zf = f.z_feed;
        b.on_solid((ex.0 + 1, f.y_fly, zf), &repeater("west"))?;
        let fly_net = format!("raf_{k}");
        b.flat_x(ex.0 + 2, f.xt - 4, f.y_fly, zf, &fly_net)?;
        let tail_lbl = b
            .tile
            .build
            .labels
            .get(&(f.xt - 4, f.y_fly, zf))
            .cloned()
            .unwrap_or(fly_net);
        b.dust_solid((f.xt - 3, f.y_fly - 1, zf), &tail_lbl)?;
        b.dust_solid((f.xt - 2, f.y_tgt, zf), &tail_lbl)?;
        b.on_solid((f.xt - 1, f.y_tgt, zf), &repeater("west"))?;
    }

    // Optional `en` pin enters directly at `y = -10` on its own tap-free `z_en` (zero spiral, zero North whisker!):
    let en_feed: Option<(i32, i32)> = if has_enable {
        let slot = addr_bits - 5;
        let xt = hsop_xs[slot];
        let z_en = z_hsop_slots[slot];
        b.pin("en", (x_pin, -10, z_en), "west")?;
        b.on_solid((x_pin + 1, -10, z_en), &repeater("west"))?;
        b.flat_x(x_pin + 2, xt - 4, -10, z_en, "rom_en_x")?;
        let tail_lbl = b
            .tile
            .build
            .labels
            .get(&(xt - 4, -10, z_en))
            .cloned()
            .unwrap_or_else(|| "rom_en_x".to_owned());
        b.dust_solid((xt - 3, -11, z_en), &tail_lbl)?;
        b.dust_solid((xt - 2, -12, z_en), &tail_lbl)?;
        b.on_solid((xt - 1, -12, z_en), &repeater("west"))?;
        Some((xt, z_en))
    } else {
        None
    };

    // 2. Build center-fed bi-directional Z-trunks spanning `z_min_all - 1 ..= z_max_all + 1`
    //    (each driven at `z_feed` and propagating BOTH North and South for 2× lower trunk delay!):
    let mut forbidden_z_low: Vec<i32> = Vec::new();
    let mut forbidden_z_hi: Vec<i32> = Vec::new();
    let mut forbidden_z_hsop: Vec<i32> = Vec::new();
    for s in 0..num_subbanks {
        let zm = sub_z_mid(s);
        for sign in [1, -1] {
            forbidden_z_low.extend([zm + sign * 3, zm + sign * 7, zm + sign * 11]);
            forbidden_z_hi.extend([zm + sign * 3, zm + sign * 7]);
            forbidden_z_hsop.extend([zm + sign * 11, zm + sign * 11 + 1]);
        }
    }

    let emit_z_trunk_center = |b: &mut TileBuilder,
                               x: i32,
                               y: i32,
                               z_feed: i32,
                               forbidden: &[i32],
                               prefix: &str|
     -> Result<(), HdlError> {
        let z_lo = (z_min_all - 1).min(z_feed);
        let z_hi = (z_max_all + 1).max(z_feed);
        let hub_lbl = format!("{prefix}_hub");
        b.dust_solid((x, y, z_feed), &hub_lbl)?;

        // Propagate SOUTH (`z_feed + 1 ..= z_hi`):
        let mut seg_s = 0usize;
        let mut dist = 1usize;
        for z in (z_feed + 1)..=z_hi {
            if !forbidden.contains(&z) && dist >= 10 && z < z_hi {
                b.on_solid((x, y, z), &repeater("north"))?;
                dist = 0;
                seg_s += 1;
            } else {
                let lbl = if seg_s == 0 {
                    hub_lbl.clone()
                } else {
                    format!("{prefix}_s{seg_s}")
                };
                b.dust_solid((x, y, z), &lbl)?;
                dist += 1;
            }
        }

        // Propagate NORTH (`z_feed - 1` down to `z_lo`):
        let mut seg_n = 0usize;
        let mut dist = 1usize;
        for z in (z_lo..z_feed).rev() {
            if !forbidden.contains(&z) && dist >= 10 && z > z_lo {
                b.on_solid((x, y, z), &repeater("south"))?;
                dist = 0;
                seg_n += 1;
            } else {
                let lbl = if seg_n == 0 {
                    hub_lbl.clone()
                } else {
                    format!("{prefix}_n{seg_n}")
                };
                b.dust_solid((x, y, z), &lbl)?;
                dist += 1;
            }
        }
        Ok(())
    };

    for i in 0..3 {
        emit_z_trunk_center(
            &mut b,
            -22 + 6 * i as i32,
            -18,
            z_low[i],
            &forbidden_z_low,
            &format!("ta{i}"),
        )?;
    }
    for i in 0..2 {
        emit_z_trunk_center(
            &mut b,
            -22 + 6 * i as i32,
            -10,
            z_hi[i],
            &forbidden_z_hi,
            &format!("ta{}", 3 + i),
        )?;
    }
    for slot in 0..(addr_bits - 5) {
        emit_z_trunk_center(
            &mut b,
            hsop_xs[slot],
            -12,
            z_hsop_slots[slot],
            &forbidden_z_hsop,
            &format!("thsop{slot}"),
        )?;
    }
    if let Some((xt, z_en)) = en_feed {
        let slot = addr_bits - 5;
        emit_z_trunk_center(
            &mut b,
            xt,
            -12,
            z_en,
            &forbidden_z_hsop,
            &format!("thsop{slot}"),
        )?;
    }

    // 3. Build each active 32-word half `h = 0..num_halves` (`s = h / 2`, `sign = +1` if even else `-1`)!
    let x_half_end = 128; // words at `x = 0, 4, ..., 124`, rail ends at `128`
    let x_rail_start = -2;
    let x_hsop_coll_start = x_hsop0 + 2;

    for h in 0..num_halves {
        let s = h / 2;
        let sign = if h % 2 == 0 { 1 } else { -1 };
        let zm = sub_z_mid(s);
        let z_r0 = zm + sign * 3;
        let z_r1 = zm + sign * 7;
        let z_r2 = zm + sign * 11;

        // 3a. Tap `a0, a1, a2` from `y = -18` up to `y = -16` -> `(x_rail_start, -16, z_r0/z_r1/z_r2)`:
        for (i, zr) in [(0, z_r0), (1, z_r1), (2, z_r2)] {
            let xt = -22 + 6 * i;
            let hop_net = format!("h{h}_lo{i}");
            b.on_solid((xt + 1, -18, zr), &repeater("west"))?;
            b.dust_solid((xt + 2, -18, zr), &hop_net)?;
            b.dust_glass((xt + 3, -17, zr), &hop_net)?;
            b.dust_glass((xt + 4, -16, zr), &hop_net)?;
            b.flat_x(xt + 5, x_rail_start - 1, -16, zr, &hop_net)?;
            b.on_solid((x_rail_start, -16, zr), &repeater("west"))?;
        }

        // 3b. Tap `a3, a4` from `y = -10` up to `y = -8` -> `(x_rail_start, -8, z_r0/z_r1)`:
        for (i, zr) in [(0, z_r0), (1, z_r1)] {
            let xt = -22 + 6 * i;
            let hop_net = format!("h{h}_hi{i}");
            b.on_solid((xt + 1, -10, zr), &repeater("west"))?;
            b.dust_solid((xt + 2, -10, zr), &hop_net)?;
            b.dust_glass((xt + 3, -9, zr), &hop_net)?;
            b.dust_glass((xt + 4, -8, zr), &hop_net)?;
            b.flat_x(xt + 5, x_rail_start - 1, -8, zr, &hop_net)?;
            b.on_solid((x_rail_start, -8, zr), &repeater("west"))?;
        }

        // 3c. Compute `!half_en[h]` directly on `z = z_r2` (`y_hsop = -12`, collector at `y = -8`)!
        //     Expectations for half `h`:
        //       - `addr_bits == 8`: `a5..a7 == h[0..3]`
        //       - `addr_bits == 10, bank_match = Some(bid)`:
        //           - `words.len() <= 256`: `a5..a7 == h[0..3]`, `a8..a9 == bid[0..2]`
        //           - `257..=512`:          `a5..a8 == h[0..4]`, `a9 == bid[0]`
        //       - `addr_bits == 10, bank_match = None`: `a5..a9 == h[0..5]` (unified up to 768 words!)
        //       - optional `has_enable`: last slot `en == 1`
        let mut expects: Vec<bool> = Vec::with_capacity(num_hsop_rails);
        if addr_bits == 8 {
            expects.extend([(h & 1) != 0, ((h >> 1) & 1) != 0, ((h >> 2) & 1) != 0]);
        } else if let Some(bid) = bank_match {
            if words.len() <= 256 {
                expects.extend([
                    (h & 1) != 0,
                    ((h >> 1) & 1) != 0,
                    ((h >> 2) & 1) != 0,
                    (bid & 1) != 0,
                    ((bid >> 1) & 1) != 0,
                ]);
            } else {
                expects.extend([
                    (h & 1) != 0,
                    ((h >> 1) & 1) != 0,
                    ((h >> 2) & 1) != 0,
                    ((h >> 3) & 1) != 0,
                    (bid & 1) != 0,
                ]);
            }
        } else {
            expects.extend([
                (h & 1) != 0,
                ((h >> 1) & 1) != 0,
                ((h >> 2) & 1) != 0,
                ((h >> 3) & 1) != 0,
                ((h >> 4) & 1) != 0,
            ]);
        }
        if has_enable {
            expects.push(true);
        }

        for (slot, &exp) in expects.iter().enumerate() {
            let xt = hsop_xs[slot];
            if exp {
                let lbl = b
                    .tile
                    .build
                    .labels
                    .get(&(xt, -12, z_r2))
                    .cloned()
                    .unwrap_or_else(|| format!("thsop{slot}_hub"));
                b.dust_glass((xt + 1, -11, z_r2), &lbl)?;
                b.put((xt + 2, -11, z_r2), ACCENT)?;
                b.put((xt + 2, -10, z_r2), TORCH)?;
            } else {
                let lbl = b
                    .tile
                    .build
                    .labels
                    .get(&(xt, -12, z_r2 + 1))
                    .cloned()
                    .unwrap_or_else(|| format!("thsop{slot}_hub"));
                b.dust_solid((xt + 1, -12, z_r2 + 1), &lbl)?;
                b.put((xt + 2, -12, z_r2 + 1), ACCENT)?;
                b.put((xt + 2, -12, z_r2), WALL_TORCH_NORTH)?;
                b.put((xt + 2, -11, z_r2), ACCENT)?;
                b.put((xt + 2, -10, z_r2), TORCH)?;
            }
        }
        // Collector bar at `y = -8, z = z_r2`, running from `x_hsop_coll_start` straight over `a3/a4` trunks
        // (solid floor at `y = -9` cleanly ceiling-cuts `y = -10`!) into `(x_rail_start, -8, z_r2)`!
        let mut seg = 0usize;
        let mut dist = 0usize;
        for x in x_hsop_coll_start..x_rail_start {
            let over_torch =
                x <= *hsop_xs.last().unwrap() + 2 && (x - x_hsop0).rem_euclid(4) == 2;
            if !over_torch && dist >= 12 && x < x_rail_start - 1 {
                b.on_solid((x, -8, z_r2), &repeater("west"))?;
                dist = 0;
                seg += 1;
            } else {
                b.dust_solid((x, -8, z_r2), &format!("h{h}_en_c{seg}"))?;
                dist += 1;
            }
        }
        b.on_solid((x_rail_start, -8, z_r2), &repeater("west"))?;

        // 3d. Emit the 6 horizontal decoder rails across `x = -1..=x_rail_end` (`3` at `y = -16`, `3` at `y = -8`)!
        let word_count = (words.len() - h * 32).min(32);
        let x_rail_end = 4 * (word_count as i32 - 1) + 2;
        for (layer_y, rail_idx, zr) in [
            (-16, 0, z_r0),
            (-16, 1, z_r1),
            (-16, 2, z_r2),
            (-8, 3, z_r0),
            (-8, 4, z_r1),
            (-8, 5, z_r2),
        ] {
            let mut seg = 0usize;
            for x in -1..=x_rail_end {
                if x > 0 && x % 12 == 0 && x < x_rail_end {
                    b.on_solid((x, layer_y, zr), &repeater("west"))?;
                    seg += 1;
                } else {
                    b.dust_solid((x, layer_y, zr), &format!("h{h}_r{rail_idx}_s{seg}"))?;
                }
            }
        }

        // 3e. Per-word decoder taps + vertical `not_sel` riser + ROM bit comparators!
        for w in 0..word_count {
            let wi = h * 32 + w;
            let word = words[wi];
            if word == 0 {
                continue;
            }
            let x_w = 4 * w as i32; // comparator X
            let x_r = x_w + 2; // vertical riser & decoder column X

            let rail_specs = [
                (-16, z_r0, (w & 1) != 0),
                (-16, z_r1, ((w >> 1) & 1) != 0),
                (-16, z_r2, ((w >> 2) & 1) != 0),
                (-8, z_r0, ((w >> 3) & 1) != 0),
                (-8, z_r1, ((w >> 4) & 1) != 0),
                (-8, z_r2, false), // `!half_en` expects 0!
            ];
            for (layer_y, zr, exp) in rail_specs {
                if exp {
                    let lbl = b
                        .tile
                        .build
                        .labels
                        .get(&(x_r, layer_y, zr))
                        .cloned()
                        .unwrap();
                    b.dust_glass((x_r, layer_y + 1, zr - sign), &lbl)?;
                    b.put((x_r, layer_y + 1, zr - 2 * sign), ACCENT)?;
                    b.put((x_r, layer_y + 2, zr - 2 * sign), TORCH)?;
                } else {
                    let lbl = b
                        .tile
                        .build
                        .labels
                        .get(&(x_r - 1, layer_y, zr))
                        .cloned()
                        .unwrap();
                    b.dust_solid((x_r - 1, layer_y, zr - sign), &lbl)?;
                    b.put((x_r - 1, layer_y, zr - 2 * sign), ACCENT)?;
                    b.put((x_r, layer_y, zr - 2 * sign), WALL_TORCH_EAST)?;
                    b.put((x_r, layer_y + 1, zr - 2 * sign), ACCENT)?;
                    b.put((x_r, layer_y + 2, zr - 2 * sign), TORCH)?;
                }
            }

            let lo_net = format!("w{wi}_lo");
            for d in 1..=11 {
                b.dust_solid((x_r, -12, zm + sign * d), &lo_net)?;
            }
            let rep_out = if sign > 0 { "north" } else { "south" };
            let rep_in = if sign > 0 { "south" } else { "north" };
            b.on_solid((x_r, -12, zm + sign * 12), &repeater(rep_out))?;
            let up_net = format!("w{wi}_up");
            b.dust_solid((x_r, -12, zm + sign * 13), &up_net)?;
            for step in 1..=8 {
                let sy = -12 + step;
                let sz = if step % 2 == 1 {
                    zm + sign * 14
                } else {
                    zm + sign * 13
                };
                b.dust_glass((x_r, sy, sz), &up_net)?;
            }
            b.on_solid((x_r, -4, zm + sign * 12), &repeater(rep_in))?;
            let hi_net = format!("w{wi}_hi");
            for d in 1..=11 {
                b.dust_solid((x_r, -4, zm + sign * d), &hi_net)?;
            }

            let max_bit = 31 - word.leading_zeros() as usize;
            b.dust_glass((x_r - 1, -3, zm + sign * 2), &hi_net)?;
            b.dust_glass((x_r, -2, zm + sign * 2), &hi_net)?;
            b.on_solid((x_r, -2, zm + sign * 3), &repeater(rep_out))?;
            let mut seg_id = 0usize;
            let mut cur_net = format!("w{wi}_s{seg_id}");
            b.dust_solid((x_r, -2, zm + sign * 4), &cur_net)?;
            b.dust_glass((x_r, -1, zm + sign * 5), &cur_net)?;
            b.dust_glass((x_r, 0, zm + sign * 4), &cur_net)?;
            b.dust_solid((x_r, 0, zm + sign * 3), &cur_net)?;
            b.dust_solid((x_r, 0, zm + sign * 2), &cur_net)?;

            for bit in 0..=max_bit {
                let y = 2 * bit as i32;
                if bit > 0 {
                    if bit % 5 == 0 {
                        b.on_solid((x_r, y - 2, zm + sign * 3), &repeater(rep_out))?;
                        seg_id += 1;
                        cur_net = format!("w{wi}_s{seg_id}");
                        b.dust_solid((x_r, y - 2, zm + sign * 4), &cur_net)?;
                        b.dust_glass((x_r, y - 1, zm + sign * 5), &cur_net)?;
                        b.dust_glass((x_r, y, zm + sign * 4), &cur_net)?;
                        b.dust_solid((x_r, y, zm + sign * 3), &cur_net)?;
                        b.dust_solid((x_r, y, zm + sign * 2), &cur_net)?;
                    } else if bit % 5 == 1 || bit % 5 == 4 {
                        b.dust_glass((x_r + 1, y - 1, zm + sign * 2), &cur_net)?;
                        b.dust_glass((x_r, y, zm + sign * 2), &cur_net)?;
                    } else {
                        b.dust_glass((x_r, y - 1, zm + sign * 3), &cur_net)?;
                        b.dust_glass((x_r, y, zm + sign * 2), &cur_net)?;
                    }
                }

                if (word >> bit) & 1 != 0 {
                    let cmp = if sign > 0 {
                        SUBTRACT_SOUTH
                    } else {
                        SUBTRACT_NORTH
                    };
                    b.put((x_w, y, zm + sign * 3), "minecraft:redstone_block")?;
                    b.on_solid((x_w, y, zm + sign * 2), cmp)?;
                    b.on_solid((x_w + 1, y, zm + sign * 2), &repeater("east"))?;
                    b.on_solid((x_w, y, zm + sign), &repeater(rep_in))?;
                }
            }
        }
    }

    // 4. Sparse directed Eastbound output rails at `z = sub_z_mid(s)` and trimmed Z-merge at `x_merge = 130`
    //    -> `q[0..data_width]` at `(132, 2*bit, 0)`!
    let x_merge = x_half_end + 2; // 130
    let x_q_out = x_merge + 2; // 132

    for bit in 0..data_width {
        let y = 2 * bit as i32;
        let mut active_sb_zs: Vec<i32> = Vec::new();

        for s in 0..num_subbanks {
            // Find minimum word slot `w in 0..32` across both halves of sub-bank `s` where `bit` is 1:
            let mut w_min: Option<usize> = None;
            for h in [2 * s, 2 * s + 1] {
                if h >= num_halves {
                    continue;
                }
                let word_count = (words.len() - h * 32).min(32);
                for w in 0..word_count {
                    if (words[h * 32 + w] >> bit) & 1 != 0 {
                        w_min = Some(match w_min {
                            Some(cur) => cur.min(w),
                            None => w,
                        });
                        break;
                    }
                }
            }
            let Some(wm) = w_min else {
                // Sub-bank `s` never drives `bit`: omit horizontal rail AND final repeater!
                continue;
            };
            let zm = sub_z_mid(s);
            active_sb_zs.push(zm);
            let x_start = 4 * wm as i32;
            let mut seg = 0usize;
            for x in x_start..=x_half_end {
                // Keep exact repeater phase (`x = 13, 27, 41, 55, 69, 83, 97, 111, 125`, NEVER on `4*w`!)
                if x >= 13 && (x - 13) % 14 == 0 && x < x_half_end {
                    b.on_solid((x, y, zm), &repeater("west"))?;
                    seg += 1;
                } else {
                    b.dust_solid((x, y, zm), &format!("sb{s}_b{bit}_s{seg}"))?;
                }
            }
            b.on_solid((x_half_end + 1, y, zm), &repeater("west"))?;
        }

        // Merge only active sub-banks into `z = 0` at `x = x_merge`:
        let z_lo_act = active_sb_zs.iter().copied().min().unwrap_or(0);
        let z_hi_act = active_sb_zs.iter().copied().max().unwrap_or(0);

        if z_lo_act < 0 {
            let mut seg_n = 0usize;
            let mut dist = 0usize;
            for z in z_lo_act..-1 {
                if !active_sb_zs.contains(&z) && dist >= 10 {
                    b.on_solid((x_merge, y, z), &repeater("north"))?;
                    dist = 0;
                    seg_n += 1;
                } else {
                    b.dust_solid((x_merge, y, z), &format!("qm_b{bit}_n{seg_n}"))?;
                    dist += 1;
                }
            }
            b.on_solid((x_merge, y, -1), &repeater("north"))?;
        }
        if z_hi_act > 0 {
            let mut seg_s = 0usize;
            let mut dist = 0usize;
            for z in (2..=z_hi_act).rev() {
                if !active_sb_zs.contains(&z) && dist >= 10 {
                    b.on_solid((x_merge, y, z), &repeater("south"))?;
                    dist = 0;
                    seg_s += 1;
                } else {
                    b.dust_solid((x_merge, y, z), &format!("qm_b{bit}_s{seg_s}"))?;
                    dist += 1;
                }
            }
            b.on_solid((x_merge, y, 1), &repeater("south"))?;
        }
        b.dust_solid((x_merge, y, 0), &format!("q_m_{bit}"))?;
        b.on_solid((x_merge + 1, y, 0), &repeater("west"))?;
        b.dust_solid((x_q_out, y, 0), &format!("q_out_{bit}"))?;
        b.output("q", (x_q_out, y, 0));
    }

    b.put_if_empty((x_q_out, -1, 0), "minecraft:gray_concrete");

    Ok(b.tile)
}

// ============================================================================
// Unit Tests (DRC + Physical `mc-tick` Verification of ALL 6 Glue Tiles!)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use nucleation_hdl::routing::check_crosstalk;

    fn assert_zero_drc(name: &str, tile: &Tile) {
        let issues = check_crosstalk(tile);
        for iss in issues.iter().take(15) {
            eprintln!("  [{name}] DRC: {}", iss.message);
        }
        assert!(
            issues.is_empty(),
            "{name} had {} crosstalk DRC violations",
            issues.len()
        );
    }

    fn fmt_tile_stats(name: &str, tile: &Tile) -> String {
        let (lo, hi) = tile.build.bounds();
        let dx = (hi.0 - lo.0 + 1) as i64;
        let dy = (hi.1 - lo.1 + 1) as i64;
        let dz = (hi.2 - lo.2 + 1) as i64;
        let vol = dx * dy * dz;
        let blocks = tile.build.cells.len();
        let fill = (blocks as f64) * 100.0 / (vol as f64);
        format!("{name}: {dx}x{dy}x{dz} (vol={vol}, blocks={blocks}, fill={fill:.2}%)")
    }

    #[test]
    fn all_fpu_glue_tiles_zero_drc() {
        let hub = build_clock_reset_hub().unwrap();
        assert_zero_drc("ClockResetHub", &hub);

        let inp = build_inp_mux32().unwrap();
        assert_zero_drc("InpMux32", &inp);

        let pc = build_pc_ctrl10().unwrap();
        assert_zero_drc("PcCtrl10", &pc);

        let post = build_cca_post32().unwrap();
        assert_zero_drc("CcaPost32", &post);

        let dec = build_micro_decoder().unwrap();
        assert_zero_drc("MicroDecoder(32)", &dec);
        let dec29 = build_micro_decoder_width(29).unwrap();
        assert_zero_drc("MicroDecoder(29)", &dec29);

        let rom = crate::microcode::build_fpu_rom();
        let u0 = build_rom_bank32(&rom.urom[0..256], 10, Some(0), false).unwrap();
        assert_zero_drc("RomBank32(urom0)", &u0);
        let u1 = build_rom_bank32(&rom.urom[256..512], 10, Some(1), false).unwrap();
        assert_zero_drc("RomBank32(urom1)", &u1);
        let u2 = build_rom_bank32(&rom.urom[512..], 10, Some(2), false).unwrap();
        assert_zero_drc("RomBank32(urom2)", &u2);
        let cr = build_rom_bank32(&rom.crom, 8, None, true).unwrap();
        assert_zero_drc("RomBank32(crom)", &cr);

        let u0_29 = build_rom_bank_compact(&rom.urom[0..256], 10, 29, Some(0), false).unwrap();
        assert_zero_drc("RomBank29(urom0)", &u0_29);
        let u1_29 = build_rom_bank_compact(&rom.urom[256..512], 10, 29, Some(1), false).unwrap();
        assert_zero_drc("RomBank29(urom1)", &u1_29);
        let u2_29 = build_rom_bank_compact(&rom.urom[512..], 10, 29, Some(2), false).unwrap();
        assert_zero_drc("RomBank29(urom2)", &u2_29);
        let u_all_29 = build_rom_bank_compact(&rom.urom, 10, 29, None, false).unwrap();
        assert_zero_drc("RomBank29(urom_all_634)", &u_all_29);
        let u_2b0 = build_rom_bank_compact(&rom.urom[0..512], 10, 29, Some(0), false).unwrap();
        assert_zero_drc("RomBank29(urom_2b0_512)", &u_2b0);
        let u_2b1 = build_rom_bank_compact(&rom.urom[512..], 10, 29, Some(2), false).unwrap();
        assert_zero_drc("RomBank29(urom_2b1_122)", &u_2b1);
        // Also verify odd sub-bank count (`num_subbanks = 1` and `3`):
        let u_odd1 = build_rom_bank_compact(&rom.urom[0..50], 10, 29, Some(0), false).unwrap();
        assert_zero_drc("RomBank29(odd1)", &u_odd1);
        let u_odd3 = build_rom_bank_compact(&rom.urom[0..170], 10, 29, Some(0), false).unwrap();
        assert_zero_drc("RomBank29(odd3)", &u_odd3);

        for line in [
            fmt_tile_stats("pc_ctrl", &pc),
            fmt_tile_stats("cca_post", &post),
            fmt_tile_stats("dec(32)", &dec),
            fmt_tile_stats("dec(29)", &dec29),
            fmt_tile_stats("urom0(32)", &u0),
            fmt_tile_stats("urom1(32)", &u1),
            fmt_tile_stats("urom2(32)", &u2),
            fmt_tile_stats("urom0(29)", &u0_29),
            fmt_tile_stats("urom1(29)", &u1_29),
            fmt_tile_stats("urom2(29)", &u2_29),
            fmt_tile_stats("urom_all(29)", &u_all_29),
            fmt_tile_stats("urom_2b0(29)", &u_2b0),
            fmt_tile_stats("crom(32)", &cr),
        ] {
            println!("  {line}");
        }
    }

    #[cfg(feature = "mc-tick")]
    mod physical {
        use super::*;
        use crate::isa::{BrCond, Instr, Opcode};
        use nucleation_hdl::verify::{simulate, Sim};

        fn drive(sim: &mut Sim, tile: &Tile, name: &str, val: u64) {
            for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
                let want = ((val >> bit) & 1) != 0;
                if sim.powered(x, y, z).unwrap() != want {
                    sim.use_block(x, y, z);
                }
            }
        }

        fn read(sim: &Sim, tile: &Tile, name: &str) -> u64 {
            let mut out = 0u64;
            for (i, &(x, y, z)) in tile.outputs[name].iter().enumerate() {
                let ss = sim.power(x, y, z);
                assert!(
                    matches!(ss, 0 | 14 | 15),
                    "port {name}[{i}] at ({x},{y},{z}) non-digital ss={ss}"
                );
                out |= u64::from(ss > 0) << i;
            }
            out
        }

        #[test]
        fn inp_mux32_physical() {
            let tile = build_inp_mux32().unwrap();
            let mut sim = simulate(&tile.build, 400).unwrap();
            sim.sim.discard_recording();
            let a = 0xDEAD_BEEFu64;
            let b = 0x3F80_0001u64;
            let op = 6u64;
            drive(&mut sim, &tile, "a", a);
            drive(&mut sim, &tile, "b", b);
            drive(&mut sim, &tile, "op", op);

            for en in [0u64, 1] {
                drive(&mut sim, &tile, "en", en);
                for sel in 0..4u64 {
                    drive(&mut sim, &tile, "sel", sel);
                    assert!(sim.settle(300));
                    let want = if en == 0 {
                        0
                    } else {
                        match sel {
                            0 => a,
                            1 => b,
                            2 => op,
                            _ => 0,
                        }
                    };
                    assert_eq!(read(&sim, &tile, "y"), want, "en={en} sel={sel}");
                }
            }
        }

        #[test]
        fn pc_ctrl10_physical() {
            let tile = build_pc_ctrl10().unwrap();
            let mut sim = simulate(&tile.build, 400).unwrap();
            sim.sim.discard_recording();
            for &(pc, imm, rs1) in &[(0u64, 0x155, 0x2AA), (0x3FF, 42, 7), (255, 512, 633), (127, 1, 1023)] {
                drive(&mut sim, &tile, "pc", pc);
                drive(&mut sim, &tile, "imm10", imm);
                drive(&mut sim, &tile, "rs1_lo", rs1);
                for (br, jal, jr, en_jal, halt, done, rst) in [
                    (0, 0, 0, 0, 0, 0, 0),
                    (1, 0, 0, 0, 0, 0, 0),
                    (0, 1, 0, 1, 0, 0, 0),
                    (0, 1, 1, 1, 0, 0, 0),
                    (0, 0, 0, 0, 1, 0, 0),
                    (0, 0, 0, 0, 0, 1, 0),
                    (0, 0, 0, 0, 1, 1, 1),
                ] {
                    drive(&mut sim, &tile, "br_taken", br);
                    drive(&mut sim, &tile, "is_jal", jal);
                    drive(&mut sim, &tile, "is_jr", jr);
                    drive(&mut sim, &tile, "en_jal", en_jal);
                    drive(&mut sim, &tile, "is_halt", halt);
                    drive(&mut sim, &tile, "done", done);
                    drive(&mut sim, &tile, "reset", rst);
                    assert!(sim.settle(300));

                    let p1 = (pc + 1) & 0x3FF;
                    let want_jal = if en_jal != 0 { p1 } else { 0 };
                    let want_npc = if jr != 0 {
                        rs1
                    } else if br != 0 || jal != 0 {
                        imm
                    } else {
                        p1
                    };
                    let want_pc_stall = u64::from((halt != 0 || done != 0) && rst == 0);
                    let want_y_stall = u64::from(!(halt != 0 && done == 0));
                    let want_done_next = u64::from(halt != 0 || done != 0);

                    assert_eq!(read(&sim, &tile, "jal_wb"), want_jal, "pc={pc} en_jal={en_jal}");
                    assert_eq!(read(&sim, &tile, "next_pc"), want_npc, "pc={pc} br={br} jal={jal} jr={jr}");
                    assert_eq!(read(&sim, &tile, "pc_stall"), want_pc_stall);
                    assert_eq!(read(&sim, &tile, "y_stall"), want_y_stall);
                    assert_eq!(read(&sim, &tile, "done_next"), want_done_next);
                }
            }
        }

        #[test]
        fn cca_post32_physical() {
            let tile = build_cca_post32().unwrap();
            let mut sim = simulate(&tile.build, 400).unwrap();
            sim.sim.discard_recording();

            for &(y33, en_cca, en_sltu, is_br) in &[
                (0u64, 0, 0, 1),
                (0x1_0000_0000u64, 0, 1, 1),
                (0x0_A55A_3C3Cu64, 1, 0, 1),
                (0x1_8000_0000u64, 1, 0, 1),
                (0x0_0000_0001u64, 0, 0, 1),
                (0x1_FFFF_FFFFu64, 0, 1, 0),
            ] {
                drive(&mut sim, &tile, "y_in", y33);
                drive(&mut sim, &tile, "en_cca_wb", en_cca);
                drive(&mut sim, &tile, "en_sltu", en_sltu);
                drive(&mut sim, &tile, "is_br", is_br);
                for cond in 0..4u64 {
                    drive(&mut sim, &tile, "br_cond", cond);
                    assert!(sim.settle(300));
                    let lo32 = y33 & 0xFFFF_FFFF;
                    let b32 = (y33 >> 32) & 1;
                    let want_wb = (if en_cca != 0 { lo32 } else { 0 })
                        | (if en_sltu != 0 { b32 } else { 0 });
                    let zero = lo32 == 0;
                    let ltu = b32 != 0;
                    let cond_ok = match cond {
                        0 => zero,
                        1 => !zero,
                        2 => ltu,
                        _ => !ltu,
                    };
                    let want_br = u64::from(is_br != 0 && cond_ok);
                    assert_eq!(read(&sim, &tile, "wb"), want_wb, "y33={y33:#x} en_cca={en_cca} en_sltu={en_sltu}");
                    assert_eq!(read(&sim, &tile, "ldc_addr"), lo32 & 0xFF);
                    assert_eq!(read(&sim, &tile, "br_taken"), want_br, "y33={y33:#x} is_br={is_br} cond={cond}");
                }
            }
        }

        #[test]
        fn micro_decoder_physical() {
            let tile = build_micro_decoder().unwrap();
            let mut sim = simulate(&tile.build, 400).unwrap();
            sim.sim.discard_recording();

            for op_n in 0..16u8 {
                let op = Opcode::from_u8(op_n);
                for &(rd, use_imm, done, rst) in &[
                    (0u8, false, 0u64, 0u64),
                    (5, false, 0, 0),
                    (15, true, 0, 0),
                    (3, false, 1, 0),
                    (3, false, 0, 1),
                ] {
                    let ins = Instr {
                        opcode: op,
                        rd,
                        rs1: (op_n.wrapping_mul(3) + 1) & 15,
                        rs2: (op_n.wrapping_mul(5) + 2) & 15,
                        imm10: ((op_n as u16) * 61 + 17) & 0x3FF,
                        use_imm,
                        br_cond: BrCond::from_u8(op_n & 3),
                    };
                    drive(&mut sim, &tile, "insn", u64::from(ins.encode()));
                    drive(&mut sim, &tile, "done", done);
                    drive(&mut sim, &tile, "reset", rst);
                    assert!(sim.settle(300));

                    assert_eq!(read(&sim, &tile, "imm10"), u64::from(ins.imm10));
                    assert_eq!(read(&sim, &tile, "rs1"), u64::from(ins.rs1));
                    assert_eq!(read(&sim, &tile, "rs2"), u64::from(ins.rs2));
                    assert_eq!(read(&sim, &tile, "rd"), u64::from(ins.rd));
                    assert_eq!(read(&sim, &tile, "use_imm"), u64::from(ins.use_imm));
                    assert_eq!(read(&sim, &tile, "br_cond"), u64::from(ins.br_cond as u8));
                    assert_eq!(read(&sim, &tile, "inp_sel"), u64::from(ins.imm10 & 3));
                    assert_eq!(
                        read(&sim, &tile, "cca_sub"),
                        u64::from(matches!(op, Opcode::Sub | Opcode::Sltu | Opcode::Br))
                    );
                    assert_eq!(read(&sim, &tile, "cca_logic"), u64::from(op == Opcode::Xor));
                    assert_eq!(
                        read(&sim, &tile, "en_cca_wb"),
                        u64::from(matches!(op, Opcode::Add | Opcode::Sub | Opcode::Xor))
                    );
                    assert_eq!(read(&sim, &tile, "en_sltu"), u64::from(op == Opcode::Sltu));
                    assert_eq!(read(&sim, &tile, "bit_and_en"), u64::from(op == Opcode::And));
                    assert_eq!(read(&sim, &tile, "bit_or_en"), u64::from(op == Opcode::Or));
                    assert_eq!(
                        read(&sim, &tile, "shf_en"),
                        u64::from(matches!(op, Opcode::Sll | Opcode::Srl | Opcode::Sra))
                    );
                    assert_eq!(
                        read(&sim, &tile, "shf_right"),
                        u64::from(matches!(op, Opcode::Srl | Opcode::Sra))
                    );
                    assert_eq!(read(&sim, &tile, "shf_arith"), u64::from(op == Opcode::Sra));
                    assert_eq!(read(&sim, &tile, "en_mul"), u64::from(op == Opcode::Mul));
                    assert_eq!(read(&sim, &tile, "en_clz"), u64::from(op == Opcode::Clz));
                    assert_eq!(read(&sim, &tile, "en_ldc"), u64::from(op == Opcode::Ldc));
                    assert_eq!(read(&sim, &tile, "en_inp"), u64::from(op == Opcode::Inp));
                    assert_eq!(read(&sim, &tile, "en_jal"), u64::from(op == Opcode::Jal));
                    assert_eq!(read(&sim, &tile, "is_br"), u64::from(op == Opcode::Br));
                    assert_eq!(read(&sim, &tile, "is_jal"), u64::from(op == Opcode::Jal));
                    assert_eq!(
                        read(&sim, &tile, "is_jr"),
                        u64::from(op == Opcode::Jal && use_imm)
                    );
                    assert_eq!(read(&sim, &tile, "is_halt"), u64::from(op == Opcode::Halt));
                    let want_we = u64::from(
                        !matches!(op, Opcode::Br | Opcode::Halt)
                            && rd != 0
                            && done == 0
                            && rst == 0,
                    );
                    assert_eq!(
                        read(&sim, &tile, "rf_we"),
                        want_we,
                        "op={op:?} rd={rd} done={done} rst={rst}"
                    );
                }
            }
        }

        #[test]
        fn rom_bank32_physical() {
            let rom = crate::microcode::build_fpu_rom();
            // Test cROM (104 words, 8-bit addr + en)
            let crom_tile = build_rom_bank32(&rom.crom, 8, None, true).unwrap();
            let mut sim = simulate(&crom_tile.build, 500).unwrap();
            sim.sim.discard_recording();
            drive(&mut sim, &crom_tile, "en", 0);
            drive(&mut sim, &crom_tile, "addr", 5);
            assert!(sim.settle(400));
            assert_eq!(read(&sim, &crom_tile, "q"), 0, "disabled cROM must read 0");

            drive(&mut sim, &crom_tile, "en", 1);
            for addr in [0usize, 1, 5, 31, 32, 63, 64, 95, 103, 104, 255] {
                drive(&mut sim, &crom_tile, "addr", addr as u64);
                assert!(sim.settle(400));
                let want = rom.crom.get(addr).copied().unwrap_or(0);
                assert_eq!(
                    read(&sim, &crom_tile, "q"),
                    u64::from(want),
                    "cROM[{addr}] mismatch"
                );
            }

            // Test uROM bank 1 (words 256..512, 10-bit addr with bank_match=Some(1))
            let u1_tile = build_rom_bank32(&rom.urom[256..512], 10, Some(1), false).unwrap();
            let mut sim1 = simulate(&u1_tile.build, 500).unwrap();
            sim1.sim.discard_recording();
            for pc in [0usize, 255, 256, 257, 287, 288, 384, 511, 512, 633] {
                drive(&mut sim1, &u1_tile, "addr", pc as u64);
                assert!(sim1.settle(400));
                let want = if (256..512).contains(&pc) {
                    rom.urom[pc]
                } else {
                    0
                };
                assert_eq!(
                    read(&sim1, &u1_tile, "q"),
                    u64::from(want),
                    "uROM1[{pc}] mismatch"
                );
            }
        }

        #[test]
        fn micro_decoder_width29_physical() {
            let tile = build_micro_decoder_width(29).unwrap();
            assert_eq!(tile.inputs["insn"].len(), 29);
            let mut sim = simulate(&tile.build, 400).unwrap();
            sim.sim.discard_recording();

            for op_n in 0..16u8 {
                let op = Opcode::from_u8(op_n);
                let ins = Instr {
                    opcode: op,
                    rd: (op_n.wrapping_mul(7) + 1) & 15,
                    rs1: (op_n.wrapping_mul(3) + 2) & 15,
                    rs2: (op_n.wrapping_mul(5) + 3) & 15,
                    imm10: ((op_n as u16) * 61 + 19) & 0x3FF,
                    use_imm: (op_n & 1) != 0,
                    br_cond: BrCond::from_u8(op_n & 3),
                };
                let enc = ins.encode();
                assert_eq!(enc >> 29, 0, "FPU ISA fits in 29 bits");
                drive(&mut sim, &tile, "insn", u64::from(enc));
                drive(&mut sim, &tile, "done", 0);
                drive(&mut sim, &tile, "reset", 0);
                assert!(sim.settle(300));
                assert_eq!(read(&sim, &tile, "imm10"), u64::from(ins.imm10));
                assert_eq!(read(&sim, &tile, "rs1"), u64::from(ins.rs1));
                assert_eq!(read(&sim, &tile, "rs2"), u64::from(ins.rs2));
                assert_eq!(read(&sim, &tile, "rd"), u64::from(ins.rd));
                assert_eq!(read(&sim, &tile, "use_imm"), u64::from(ins.use_imm));
                assert_eq!(read(&sim, &tile, "br_cond"), u64::from(ins.br_cond as u8));
                assert_eq!(read(&sim, &tile, "inp_sel"), u64::from(ins.imm10 & 3));
                assert_eq!(
                    read(&sim, &tile, "rf_we"),
                    u64::from(!matches!(op, Opcode::Br | Opcode::Halt) && ins.rd != 0)
                );
            }
        }

        #[test]
        fn rom_compact_exhaustive_physical() {
            let rom = crate::microcode::build_fpu_rom();

            // 1. Exhaustive unified 634-word 29-bit uROM across ALL 1,024 PCs (0..1024):
            let u_all = build_rom_bank_compact(&rom.urom, 10, 29, None, false).unwrap();
            assert_eq!(u_all.outputs["q"].len(), 29);
            let mut sim_all = simulate(&u_all.build, 600).unwrap();
            sim_all.sim.discard_recording();
            for pc in 0..1024usize {
                drive(&mut sim_all, &u_all, "addr", pc as u64);
                assert!(sim_all.settle(500), "unified uROM failed to settle at pc={pc}");
                let want = rom.urom.get(pc).copied().unwrap_or(0);
                assert_eq!(
                    read(&sim_all, &u_all, "q"),
                    u64::from(want),
                    "unified uROM[{pc}] mismatch"
                );
            }

            // 2. Exhaustive 3-bank 29-bit sparse uROM banks across ALL 1,024 PCs each (3,072 checks):
            let slices: [(&[u32], u8, std::ops::Range<usize>); 3] = [
                (&rom.urom[0..256], 0, 0..256),
                (&rom.urom[256..512], 1, 256..512),
                (&rom.urom[512..], 2, 512..rom.urom.len()),
            ];
            for (words, bid, range) in slices {
                let bank = build_rom_bank_compact(words, 10, 29, Some(bid), false).unwrap();
                let mut sim = simulate(&bank.build, 500).unwrap();
                sim.sim.discard_recording();
                for pc in 0..1024usize {
                    drive(&mut sim, &bank, "addr", pc as u64);
                    assert!(sim.settle(400), "urom{bid} failed to settle at pc={pc}");
                    let want = if range.contains(&pc) { rom.urom[pc] } else { 0 };
                    assert_eq!(
                        read(&sim, &bank, "q"),
                        u64::from(want),
                        "urom{bid}(29b)[{pc}] mismatch"
                    );
                }
            }

            // 3. Exhaustive 2-bank 512-word bank0 across ALL 1,024 PCs:
            let u_2b0 = build_rom_bank_compact(&rom.urom[0..512], 10, 29, Some(0), false).unwrap();
            let mut sim_2b0 = simulate(&u_2b0.build, 600).unwrap();
            sim_2b0.sim.discard_recording();
            for pc in 0..1024usize {
                drive(&mut sim_2b0, &u_2b0, "addr", pc as u64);
                assert!(sim_2b0.settle(500), "urom_2b0 failed to settle at pc={pc}");
                let want = if pc < 512 { rom.urom[pc] } else { 0 };
                assert_eq!(
                    read(&sim_2b0, &u_2b0, "q"),
                    u64::from(want),
                    "urom_2b0[{pc}] mismatch"
                );
            }

            // 4. Exhaustive cROM across ALL 256 addresses × en ∈ {0, 1} (512 checks):
            let crom = build_rom_bank32(&rom.crom, 8, None, true).unwrap();
            let mut sim_cr = simulate(&crom.build, 500).unwrap();
            sim_cr.sim.discard_recording();
            for en in [0u64, 1] {
                drive(&mut sim_cr, &crom, "en", en);
                for addr in 0..256usize {
                    drive(&mut sim_cr, &crom, "addr", addr as u64);
                    assert!(
                        sim_cr.settle(400),
                        "cROM failed to settle at en={en} addr={addr}"
                    );
                    let want = if en == 1 {
                        rom.crom.get(addr).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    assert_eq!(
                        read(&sim_cr, &crom, "q"),
                        u64::from(want),
                        "cROM en={en} addr={addr} mismatch"
                    );
                }
            }

            // 5. Odd sub-bank count physical sanity (`num_subbanks = 1`, 50 words):
            let odd1 = build_rom_bank_compact(&rom.urom[0..50], 10, 29, Some(0), false).unwrap();
            let mut sim_o1 = simulate(&odd1.build, 500).unwrap();
            sim_o1.sim.discard_recording();
            for pc in [0usize, 1, 31, 32, 49, 50, 64, 256, 512, 1023] {
                drive(&mut sim_o1, &odd1, "addr", pc as u64);
                assert!(sim_o1.settle(400));
                let want = if pc < 50 { rom.urom[pc] } else { 0 };
                assert_eq!(read(&sim_o1, &odd1, "q"), u64::from(want), "odd1[{pc}]");
            }
        }
    }
}
