//! 4-lane byte-addressed 256-byte RV32I Data RAM (`SB`/`SH`/`SW` and `LB`/`LBU`/`LH`/`LHU`/`LW`).
//!
//! Uses four `Memory::ram().word_width(8).depth(64).interleaved()` banks (one per byte lane),
//! a 10-row byte-enable/store-align ControlRom, and 7 `WordMux(8)` load/sign-extend muxes
//! plus one final `WordMux(32)` output enable gate so `rdata` wire-ORs cleanly onto writeback.
#![allow(dead_code)]

use crate::wire::{mirror, push_stair, Board, WiringResult, FLOOR, GLASS, SOLID, SUBTRACT};
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST},
    ControlRom, Memory, Tile, WordMux,
};

pub const LANE_PITCH: i32 = 38;

/// Coordinates of one stored bit inside `DataRam` (matching `Memory::ram().depth(64).interleaved()`).
/// Byte address `addr` (`0..256`) lives in lane `addr & 3`, word `addr >> 2`.
pub fn storage_bit(addr: usize, bit: usize) -> Point {
    let lane = (addr & 3) as i32;
    let word = (addr >> 2) as i32;
    let x = 2 * word;
    let y = 2 * bit as i32;
    let z = if word % 2 == 0 { 2 } else { -2 } + lane * LANE_PITCH;
    (x, y, z)
}

/// Byte-enable and store/load control ROM (6 inputs -> 9 outputs):
/// Inputs:
///   0: mem_we
///   1: size0 (`funct3[0]`)
///   2: size1 (`funct3[1]`)
///   3: addr0 (`ea[0]`)
///   4: addr1 (`ea[1]`)
///   5: load_u (`funct3[2]`)
/// Outputs:
///   0..4: we[0..3]
///   4: st_b1_is_b0 (`size == 00`)
///   5: st_b2_is_b0 (`size != 10`)
///   6: st_b3_is_h  (`size == 01`)
///   7: ld_is_byte  (`size == 00`)
///   8: ld_sign_en  (`!load_u`)
fn ram_ctrl_rom() -> WiringResult<Tile> {
    let mut rows = Vec::new();
    let mut emit = |when: &[(usize, bool)], out: &[usize]| {
        let mut p = vec![None; 6];
        let mut v = vec![false; 9];
        for &(i, b) in when {
            p[i] = Some(b);
        }
        for &o in out {
            v[o] = true;
        }
        rows.push((p, v));
    };
    // SW (size1=1): all 4 lanes write (bit 0 = we[3] .. bit 3 = we[0], eastmost = lane 0!)
    emit(&[(0, true), (2, true)], &[0, 1, 2, 3]);
    // SH (size1=0, size0=1): addr1=0 -> lanes 0,1 (bits 3,2); addr1=1 -> lanes 2,3 (bits 1,0)
    emit(&[(0, true), (2, false), (1, true), (4, false)], &[3, 2]);
    emit(&[(0, true), (2, false), (1, true), (4, true)], &[1, 0]);
    // SB (size1=0, size0=0): one lane selected by addr[1:0] (lane l -> bit 3 - l)
    emit(&[(0, true), (2, false), (1, false), (4, false), (3, false)], &[3]);
    emit(&[(0, true), (2, false), (1, false), (4, false), (3, true)], &[2]);
    emit(&[(0, true), (2, false), (1, false), (4, true), (3, false)], &[1]);
    emit(&[(0, true), (2, false), (1, false), (4, true), (3, true)], &[0]);
    // Store & load mux selects (4=st_b3_is_h, 5=st_b2_is_b0, 6=st_b1_is_b0 for planar routing)
    emit(&[(2, false), (1, false)], &[6, 7]); // byte: st_b1_is_b0, ld_is_byte
    emit(&[(2, false)], &[5]);                // !word: st_b2_is_b0
    emit(&[(2, false), (1, true)], &[4]);     // half: st_b3_is_h
    emit(&[(5, false)], &[8]);                // !load_u: ld_sign_en

    ControlRom::patterns(6, rows)?
        .folded(1, &[-1, -2, -3, -4, -5, -6], 0)?
        .tile()
}

/// Build a vertical 8-bit sign-extension fanout from 1 bit arriving at `(x - 1, 14, z - 1)` down to `y = 0, 2, ..., 14`
/// (all 8 bits equal to the single sign bit, output dust at `(x + 19, 2*b, z)`).
fn fanout_sign8(b: &mut Board, x: i32, z: i32) -> WiringResult {
    let x_out = x + 19;
    // Refresh incoming drop to full power 15 before starting the 14-step descent:
    b.on_solid((x, 14, z - 1), &repeater("west"))?;
    let mut cx = x + 1;
    let mut cy = 14;
    let mut run = 0;
    b.on_solid((cx, cy, z - 1), DUST)?;
    // Tap bit 7 (`y = 14`):
    b.on((cx, 14, z), DUST)?;
    b.path("sign7", &[(cx, 14, z), (x_out, 14, z)], true, false)?;
    for s in 0..14 {
        cx += 1;
        cy -= 1;
        b.on_solid((cx, cy, z - 1), DUST)?;
        if cy % 2 == 0 {
            b.on((cx, cy, z), DUST)?;
            b.path(
                &format!("sign{}", cy / 2),
                &[(cx, cy, z), (x_out, cy, z)],
                true,
                false,
            )?;
        }
        run += 1;
        if run == 8 && s + 1 < 14 {
            cx += 1;
            b.on_solid((cx, cy, z - 1), &repeater("west"))?;
            cx += 1;
            b.on_solid((cx, cy, z - 1), DUST)?;
            run = 0;
        }
    }
    Ok(())
}

/// Build the complete standalone 256-byte, 4-lane RV32I `DataRam` tile.
///
/// Exposed input ports: `clk[1]`, `addr[8]`, `wdata[32]`, `mem_we[1]`, `wb_load[1]`, `size[2]`, `unsigned[1]`.
/// Exposed output port: `rdata[32]` (at `y = 0, 2, ..., 62`, gated to `0` when `wb_load = 0`).
pub fn build_ram() -> WiringResult<Tile> {
    let bank_tile = Memory::ram().word_width(8).depth(64).interleaved().build()?.tile()?;
    let ctrl = ram_ctrl_rom()?;
    let mut b = Board::new();

    for lane in 0..4 {
        b.0.place(&format!("bank{lane}"), &bank_tile, (0, 0, lane as i32 * LANE_PITCH))?;
    }

    // Place Z-mirrored `rc` at `(-40, -24, -26)` so its body extends NORTH (`z = -26..-72`)
    // and both `rc.addr` (`y = -32`) and `rc.q` (`y = -24`) exit cleanly SOUTH into open air!
    b.0.place("rc", &mirror(ctrl, 1, -1), (-40, -24, -26))?;

    let p_mem_we = (-44, -32, -20);
    let p_size0 = (-48, -32, -20);
    let p_size1 = (-52, -32, -20);
    let p_addr0 = (-56, -32, -20);
    let p_addr1 = (-60, -32, -20);
    let p_uns = (-64, -32, -20);
    b.input("mem_we", p_mem_we)?;
    b.input("size", p_size0)?;
    b.input("size", p_size1)?;
    b.input("addr", p_addr0)?;
    b.input("addr", p_addr1)?;
    b.input("unsigned", p_uns)?;
    let mut p_waddr = Vec::with_capacity(6);
    for i in 0..6 {
        let p = (-72 - 4 * i as i32, -9, -35);
        b.input("addr", p)?;
        p_waddr.push(p);
    }
    let p_clk = (-14, -19, -21);
    b.input("clk", p_clk)?;

    for (i, src) in [p_mem_we, p_size0, p_size1, p_addr0, p_addr1, p_uns]
        .into_iter()
        .enumerate()
    {
        let dst = b.0.inputs["rc.addr"][i];
        b.path(&format!("rc_in{i}"), &[src, dst], true, true)?;
    }

    // Distribute `clk` along `X = -14, Y = -19`:
    b.path("ram_clk_spine", &[p_clk, (-14, -19, 3 + 3 * LANE_PITCH)], true, false)?;
    for lane in 0..4 {
        let z = 3 + lane as i32 * LANE_PITCH;
        let dst = b.0.inputs[&format!("bank{lane}.clk")][0];
        // Drive `bank.clk` as `DUST` so it feeds BOTH the east repeater AND the north pulse-former delay branch!
        b.path(
            &format!("ram_clk{lane}"),
            &[(-14, -19, z), (-11, -19, z), (-7, -15, z), (dst.0 - 1, dst.1, dst.2)],
            true,
            true,
        )?;
        b.replace(dst, DUST)?;
    }

    // Distribute `we[0..3]` (`rc.q[3 - lane]` so eastmost `-28` serves lane 0 and westmost `-40` serves lane 3 -> zero crossings!):
    for lane in 0..4 {
        let src = b.0.outputs["rc.q"][3 - lane];
        let z = 6 + lane as i32 * LANE_PITCH;
        let dst = b.0.inputs[&format!("bank{lane}.enable")][0];
        b.path(
            &format!("ram_we{lane}"),
            &[
                src,
                (src.0, -24, z),
                (-25, -24, z),
                (-16, -15, z),
                dst,
            ],
            true,
            true,
        )?;
    }

    // Distribute 6-bit word address `addr[2..8]` to both `read_addr0[0..6]` (`Y = -9`) and
    // `write_addr[0..6]` (`Y = -15`) of all 4 banks!
    // Spines run at `X = -72 - 4*i`:
    //   read spine at `Y = -9`, bridging at `Y = -6` (+3 up, +3 down) over other spines!
    //   write spine drops from `Y = -9` to `Y = -15` at `Z = -32`, runs at `Y = -15`, bridging at `Y = -12`!
    // Wait: `X = -72..-92` is well WEST of `rc` (`-40..-64`) AND `ram_clk` (`-14`)!
    for i in 0..6 {
        let sx = -72 - 4 * i as i32;
        let max_rz = 7 + 4 * i as i32 + 3 * LANE_PITCH;
        let max_wz = 10 + 4 * i as i32 + 3 * LANE_PITCH;
        // Read spine at `Y = -9` (straight south from input pin at `Z = -34`):
        b.path(&format!("ra_spine{i}"), &[p_waddr[i], (sx, -9, max_rz)], true, false)?;
        // Write spine branches west 2 blocks at `Z = -30`, drops `-9 -> -15` along `Z = -30..-22` at `X = sx - 2`,
        // then runs south along `X = sx - 2, Y = -15`!
        b.path(
            &format!("wa_spine{i}"),
            &[
                (sx, -9, -32),
                (sx - 2, -9, -32),
                (sx - 2, -9, -30),
                (sx - 2, -15, -24),
                (sx - 2, -15, max_wz),
            ],
            true,
            false,
        )?;
        for lane in 0..4 {
            let rz = 7 + 4 * i as i32 + lane as i32 * LANE_PITCH;
            let rdst = b.0.inputs[&format!("bank{lane}.read_addr0")][i];
            // Step EAST 2 blocks to `sx + 2` (halfway between spines `sx` and `sx + 4`, `dx = 2` from both!),
            // climb `+3` (`-9 -> -6`) going SOUTH along `X = sx + 2`, then sail EAST at `Y = -6` over all eastern spines!
            b.path(
                &format!("ra_{lane}_{i}"),
                &[
                    (sx, -9, rz - 4),
                    (sx + 2, -9, rz - 4),
                    (sx + 2, -6, rz - 1),
                    (sx + 2, -6, rz),
                    (-18, -6, rz),
                    (-15, -9, rz),
                    rdst,
                ],
                true,
                true,
            )?;

            let wz = 10 + 4 * i as i32 + lane as i32 * LANE_PITCH;
            let wdst = b.0.inputs[&format!("bank{lane}.write_addr")][i];
            // Step EAST 2 blocks to `sx` (halfway between write spines `sx - 2` and `sx + 2`, `6` blocks below `ra_spine`!),
            // climb `+3` (`-15 -> -12`) going SOUTH along `X = sx`, then sail EAST at `Y = -12`!
            b.path(
                &format!("wa_{lane}_{i}"),
                &[
                    (sx - 2, -15, wz - 4),
                    (sx, -15, wz - 4),
                    (sx, -12, wz - 1),
                    (sx, -12, wz),
                    (-11, -12, wz),
                    (-8, -15, wz),
                    wdst,
                ],
                true,
                true,
            )?;
        }
    }

    // =========================================================================
    // 6. Store Data Aligner (`X = -170 .. -6`, `Y = 0..62`)
    // =========================================================================
    // `wdata[0..32]` enters at `(-170, 2*bit, 0)` (vertical 2-block pitch).
    // Place 4 `WordMux(8)` store muxes right west of banks 1, 2, 3:
    //   - `st1`  at `(-18, 0, 46)`  : `sel = st_b1_is_b0` -> `0: wdata[15:8]`, `1: wdata[7:0]` -> `bank1.data`
    //   - `st2`  at `(-18, 0, 92)`  : `sel = st_b2_is_b0` -> `0: wdata[23:16]`, `1: wdata[7:0]` -> `bank2.data`
    //   - `st3a` at `(-32, 0, 134)` : `sel = st_b3_is_h`  -> `0: wdata[7:0]`, `1: wdata[15:8]`
    //   - `st3b` at `(-18, 0, 138)` : `sel = size1`       -> `0: st3a.y`, `1: wdata[31:24]` -> `bank3.data`
    let mux8 = WordMux::new(8).build()?.tile()?;
    b.0.place("st1", &mux8, (-18, 0, LANE_PITCH))?;
    b.0.place("st2", &mux8, (-18, 0, 2 * LANE_PITCH))?;
    b.0.place("st3a", &mux8, (-32, 0, 3 * LANE_PITCH - 6))?;
    b.0.place("st3b", &mux8, (-18, 0, 3 * LANE_PITCH))?;

    // Connect store mux outputs straight into `bank{1,2,3}.data` (`(-5, 2*b, 46*lane)`):
    for (mname, lane) in [("st1", 1), ("st2", 2), ("st3b", 3)] {
        for bit in 0..8 {
            let src = b.0.outputs[&format!("{mname}.y")][bit];
            let dst = b.0.inputs[&format!("bank{lane}.data")][bit];
            let y = 2 * bit as i32;
            let zb = lane * LANE_PITCH;
            b.path(
                &format!("st_out{lane}_{bit}"),
                &[src, (src.0 + 2, y, src.2), (src.0 + 2, y, zb), dst],
                true,
                true,
            )?;
        }
    }
    // Connect `st3a.y` (`(-26, 2*b, 136)`) to `st3b.a` (`(-19, 2*b, 138)`):
    for bit in 0..8 {
        let src = b.0.outputs["st3a.y"][bit];
        let dst = b.0.inputs["st3b.a"][bit];
        let y = 2 * bit as i32;
        b.path(
            &format!("st3ab_{bit}"),
            &[src, (src.0 + 2, y, src.2), (src.0 + 2, y, dst.2), dst],
            true,
            true,
        )?;
    }

    // Wire store mux selects from `rc.q[4, 5, 6]` and `size1`:
    //   `st1.sel`  at `(-19, -2, 44)`  <- `rc.q[4]` at `(-24, -24, -26)`
    //   `st2.sel`  at `(-19, -2, 90)`  <- `rc.q[5]` at `(-20, -24, -26)`
    //   `st3a.sel` at `(-33, -2, 132)` <- `rc.q[6]` at `(-16, -24, -26)`
    //   `st3b.sel` at `(-19, -2, 136)` <- `size1` (from `(-52, -32, -34)`)
    // Route these 4 control wires cleanly at `Y = -24` north-to-south at `X = -24, -20, -16` (clear of `we` at `-40..-28`!),
    // wait: climbing `-24 -> -2` takes 22 steps! Climb along `X = -65..-43` (west of `bank` & `st3a`, south of `Z = 165`? No,
    // climb along `Z` from `Z = -24` to `Z = -2` at `X = -24, -20, -16` — 22 steps in Z!!):
    //   At `Z = -24..-2`: `X = -24, -20, -16` climbs `-24 -> -2` (above `Y = -9` & `Y = -15`!), then runs south at `Y = -2`!
    //   Check if `Y = -2` collides with `bank` (`z = -6..30, x = -5..131`): NO, `X = -24..-16` is WEST of `-5`!
    //   Check if `Y = -2` collides with `st1` (`x = -19..-12, z = 43..53`) or `st2` (`z = 89..99`) or `st3a` (`x = -33..-26`):
    //   Put the 3 climbing tracks at `X = -42, -38, -34` (WEST of `st3a`!), and `size1` at `X = -46`!
    //   Wait: at `Z = -24..-2`, `X = -42..-34` is ABOVE `rc` (`Y = -24`, `rc.addr` at `Y = -32`, `rc.q` at `Y = -24`)!
    //   Let's check `rc` bounding Y: 1-layer folded ControlRom has `y = -9..0` relative to origin `(-40, -24, -26)`, i.e. `y = -33..-24`, `z = -26..-8`!
    //   So going NORTH first from `rc.q[4..7]` (at `Z = -26`) to `Z = -28`, turning west to `X = -42, -38, -34`, climbing UP `-24 -> -2` while going SOUTH from `Z = -28` to `Z = -6` (22 blocks! At `Z = -18`, `Y = -14`, well ABOVE `rc` which ends at `Y = -24`!!), then running south along `Y = -2` to `st1.sel`, `st2.sel`, `st3a.sel`!
    // Wire store mux selects from `rc.q[4, 5, 6]` (`X = -24, -20, -16`):
    // Climb immediately going SOUTH from `Z = -26` to `Z = -4` (`Y = -24 -> -2`, clear of `ram_we` at `Y = -24` & `ram_clk` at `X = -14`!),
    // then jog west at `Y = -2` to `X = -42, -38, -34` and south into `st1.sel`, `st2.sel`, `st3a.sel`!
    for (idx, (qi, x_lane, dst_key)) in [
        (4usize, -42i32, "st3a.sel"),
        (5, -38, "st2.sel"),
        (6, -34, "st1.sel"),
    ]
    .into_iter()
    .enumerate()
    {
        let src = b.0.outputs["rc.q"][qi];
        let dst = b.0.inputs[dst_key][0];
        let z_turn = 10 + 2 * idx as i32;
        let mut pts = vec![src, (src.0, -24, -23)];
        let top = push_stair(&mut pts, (src.0, -24, -23), 22, 0, 1);
        pts.push((top.0, -2, z_turn));
        pts.push((x_lane, -2, z_turn));
        pts.push((x_lane, -2, dst.2));
        pts.push(dst);
        b.path(&format!("st_ctl{idx}"), &pts, true, true)?;
    }
    // Wire `size1` (`(-52, -32, -20)`) to `st3b.sel` (`(-19, -2, 136)`):
    // Tap `ld_s1` at `(-52, -32, -16)`, drop `-3` under `ld_a0/a1/u` to `Y = -35`,
    // run WEST of all address spines (`X = -98`), climb `-35 -> -2` cleanly, then south to `Z = 148`:
    {
        let dst = b.0.inputs["st3b.sel"][0];
        let mut pts = vec![(-52, -32, -16), (-53, -32, -16), (-56, -35, -16), (-98, -35, -16)];
        push_stair(&mut pts, (-98, -35, -16), 33, 0, 1);
        pts.push((-98, -2, 124));
        pts.push((-22, -2, 124));
        pts.push((-22, -2, dst.2));
        pts.push(dst);
        b.path_with_span("st_ctl_s1", &pts, false, true, 8)?;
    }

    // External 32-bit `wdata[0..32]` levers at `(-104, 2*bit, 0)`:
    for bit in 0..32 {
        b.input("wdata", (-104, 2 * bit as i32, 0))?;
    }
    // Route `wdata` bytes 0..3 so each byte crosses all N-S trunks at its own altitude
    // (`Y = 0..14`, `16..30`, `32..46`, `48..62`) and descends from `X = -86` on its private Z lane:
    for bit in 0..8 {
        let y = 2 * bit as i32;
        // Byte 0 -> bank0.data + south trunk at X = -94
        let b0_dst = b.0.inputs["bank0.data"][bit];
        b.path(&format!("wd0_{bit}"), &[(-104, y, 0), b0_dst], true, true)?;
        b.path(&format!("wd0_s_{bit}"), &[(-94, y, 0), (-94, y, 3 * LANE_PITCH - 6)], true, false)?;
        let st1b = b.0.inputs["st1.b"][bit];
        b.path(&format!("wd0_st1_{bit}"), &[(-94, y, st1b.2), st1b], true, true)?;
        let st2b = b.0.inputs["st2.b"][bit];
        b.path(&format!("wd0_st2_{bit}"), &[(-94, y, st2b.2), st2b], true, true)?;
        let st3aa = b.0.inputs["st3a.a"][bit];
        b.path(&format!("wd0_st3a_{bit}"), &[(-94, y, st3aa.2), st3aa], true, true)?;

        // Byte 1 -> pass over X = -94 at Y = 16..30, tap south at X = -100, descend staggered from X = -86
        let y1 = y + 16;
        let z1 = LANE_PITCH - 2 * (bit as i32 % 2);
        let st1a = b.0.inputs["st1.a"][bit];
        let mut pts1 = vec![(-104, y1, 0), (-100, y1, 0), (-100, y1, LANE_PITCH), (-86, y1, LANE_PITCH)];
        if z1 != LANE_PITCH {
            pts1.push((-86, y1, z1));
            pts1.push((-84, y1, z1));
        }
        let s1_start = *pts1.last().unwrap();
        let s1_end = push_stair(&mut pts1, s1_start, -16, 1, 0);
        if z1 != LANE_PITCH {
            pts1.push((s1_end.0 + 2, y, z1));
            pts1.push((s1_end.0 + 2, y, LANE_PITCH));
        }
        pts1.push(st1a);
        b.path(&format!("wd1_{bit}"), &pts1, true, true)?;
        let st3ab = b.0.inputs["st3a.b"][bit];
        let z1s = st3ab.2 - 2 * (bit as i32 % 2);
        let mut pts1s = vec![(-92, y1, LANE_PITCH), (-92, y1, z1s), (-86, y1, z1s)];
        let s1s_end = push_stair(&mut pts1s, (-86, y1, z1s), -16, 1, 0);
        if z1s != st3ab.2 {
            pts1s.push((s1s_end.0 + 2, y, z1s));
            pts1s.push((s1s_end.0 + 2, y, st3ab.2));
        }
        pts1s.push(st3ab);
        b.path(&format!("wd1_st3a_{bit}"), &pts1s, true, true)?;

        // Byte 2 -> pass over X = -94/-100 at Y = 32..46, descend staggered -> st2.a
        let y2 = y + 32;
        let z2_base = 2 * LANE_PITCH;
        let z2 = z2_base - 2 * (bit as i32 % 2);
        let st2a = b.0.inputs["st2.a"][bit];
        let mut pts2 = vec![(-104, y2, 0), (-100, y2, 0), (-100, y2, z2), (-86, y2, z2)];
        let s2_end = push_stair(&mut pts2, (-86, y2, z2), -32, 1, 0);
        if z2 != z2_base {
            pts2.push((s2_end.0 + 2, y, z2));
            pts2.push((s2_end.0 + 2, y, z2_base));
        }
        pts2.push(st2a);
        b.path(&format!("wd2_{bit}"), &pts2, true, true)?;

        // Byte 3 -> pass over everything at Y = 48..62, descend staggered -> st3b.b
        let y3 = y + 48;
        let z3_base = 3 * LANE_PITCH + 4;
        let z3 = z3_base + 2 * (bit as i32 % 2);
        let st3bb = b.0.inputs["st3b.b"][bit];
        let mut pts3 = vec![(-104, y3, 0), (-100, y3, 0), (-100, y3, z3), (-86, y3, z3)];
        let s3_end = push_stair(&mut pts3, (-86, y3, z3), -48, 1, 0);
        if z3 != z3_base {
            pts3.push((s3_end.0 + 2, y, z3));
            pts3.push((s3_end.0 + 2, y, z3_base));
        }
        pts3.push(st3bb);
        b.path(&format!("wd3_{bit}"), &pts3, true, true)?;
    }

    // =========================================================================
    // 7. Load Data Aligner + Sign Extension (`X = 131 .. 336`, `Y = 0..62`)
    //    `lgate` sits on the SOUTH side (`Z = 108`) so `rdata` exits directly next to the core!
    // =========================================================================
    b.0.place("lb01", &mux8, (142, 0, 12))?;
    b.0.place("lb23", &mux8, (142, 0, 86))?;
    b.0.place("lhalf1", &mux8, (164, 20, 48))?;
    b.0.place("lbyte", &mux8, (194, 0, 12))?;
    b.0.place("lout1", &mux8, (266, 0, 40))?;
    b.0.place("lout2", &mux8, (266, 0, 78))?;
    b.0.place("lout3", &mux8, (266, 0, 114))?;

    let mux32 = WordMux::new(32).build()?.tile()?;
    b.0.place("lgate", &mux32, (342, 0, 108))?;
    let p_wb_load = (336, -2, 106);
    b.input("wb_load", p_wb_load)?;
    b.path("lgate_en", &[p_wb_load, b.0.inputs["lgate.sel"][0]], true, true)?;

    // Route `bank{0..3}.q0` to Stage 1 & Stage 4 (zero 2D crossings using `Y = 20..34` bridge):
    for bit in 0..8 {
        let y = 2 * bit as i32;
        let q0 = b.0.outputs["bank0.q0"][bit];
        let q1 = b.0.outputs["bank1.q0"][bit];
        let q2 = b.0.outputs["bank2.q0"][bit];
        let q3 = b.0.outputs["bank3.q0"][bit];

        // raw0 -> lb01.a (z=12)
        b.path(&format!("r0_{bit}"), &[q0, (135, y, 0), (135, y, 12), b.0.inputs["lb01.a"][bit]], true, true)?;

        // raw1 -> lb01.b (z=16) AND climb +20 staggered (Z=48/46) to lhalf1.a (z=48, y+20)
        b.path(&format!("r1b_{bit}"), &[q1, (139, y, 38), (139, y, 16), b.0.inputs["lb01.b"][bit]], true, true)?;
        let z1u = 48 - 2 * (bit as i32 % 2);
        let mut r1a = vec![(135, y, 38), (135, y, z1u), (137, y, z1u)];
        let r1_hi = push_stair(&mut r1a, (137, y, z1u), 20, 1, 0);
        if z1u != 48 {
            r1a.push((r1_hi.0 + 2, y + 20, z1u));
            r1a.push((r1_hi.0 + 2, y + 20, 48));
        }
        r1a.push(b.0.inputs["lhalf1.a"][bit]);
        b.path(&format!("r1a_{bit}"), &r1a, true, true)?;

        // raw2 -> lb23.a (z=86) AND hop +20 staggered (Z=76/74) over l23 (X=189), jog south to z=82/84, drop -20 staggered -> lout2.b (z=82)
        b.path(&format!("r2a_{bit}"), &[q2, (135, y, 76), (135, y, 86), b.0.inputs["lb23.a"][bit]], true, true)?;
        let z2u = 76 - 2 * (bit as i32 % 2);
        let z2d = 82 + 2 * (bit as i32 % 2);
        let mut r2b = vec![(135, y, 76), (164, y, 76)];
        if z2u != 76 {
            r2b.push((164, y, z2u));
            r2b.push((166, y, z2u));
        } else {
            r2b.push((166, y, 76));
        }
        let r2_hi = push_stair(&mut r2b, (166, y, z2u), 20, 1, 0);
        r2b.push((r2_hi.0 + 4, y + 20, z2u));
        r2b.push((r2_hi.0 + 4, y + 20, z2d));
        r2b.push((r2_hi.0 + 6, y + 20, z2d));
        let r2_lo = push_stair(&mut r2b, (r2_hi.0 + 6, y + 20, z2d), -20, 1, 0);
        if z2d != 82 {
            r2b.push((r2_lo.0 + 2, y, z2d));
            r2b.push((r2_lo.0 + 2, y, 82));
        }
        r2b.push(b.0.inputs["lout2.b"][bit]);
        b.path(&format!("r2b_{bit}"), &r2b, true, true)?;

        // raw3 -> lb23.b (z=90), bypass along z=114..118 to lout3.b, AND climb +20 staggered (Z=114/116) -> lhalf1.b (z=52)
        b.path(&format!("r3a_{bit}"), &[q3, (135, y, 114), (135, y, 90), b.0.inputs["lb23.b"][bit]], true, true)?;
        b.path(
            &format!("r3c_{bit}"),
            &[(135, y, 114), (135, y, 118), b.0.inputs["lout3.b"][bit]],
            true,
            true,
        )?;
        let z3u = 114 + 2 * (bit as i32 % 2);
        let mut r3b = vec![(135, y, z3u), (137, y, z3u)];
        let r3_hi = push_stair(&mut r3b, (137, y, z3u), 20, 1, 0);
        r3b.push((r3_hi.0 + 2, y + 20, z3u));
        r3b.push((r3_hi.0 + 2, y + 20, 52));
        r3b.push(b.0.inputs["lhalf1.b"][bit]);
        b.path(&format!("r3b_{bit}"), &r3b, true, true)?;

        // Stage 1 -> Stage 2: lb01.y -> lbyte.a, lb23.y -> lbyte.b (passes north at X=190 UNDER r2b & lh1!)
        let y01 = b.0.outputs["lb01.y"][bit];
        let y23 = b.0.outputs["lb23.y"][bit];
        b.path(&format!("l01_{bit}"), &[y01, (152, y, y01.2), (152, y, 12), b.0.inputs["lbyte.a"][bit]], true, true)?;
        b.path(&format!("l23_{bit}"), &[y23, (190, y, y23.2), (190, y, 16), b.0.inputs["lbyte.b"][bit]], true, true)?;

        // lhalf1.y (Y = 20..34) -> east over l23 (X=190), drop -20 staggered on Z = 40/38 -> lout1.a (z=40, Y = 0..14)
        let yh1 = b.0.outputs["lhalf1.y"][bit];
        let z1d = 40 - 2 * (bit as i32 % 2);
        let mut lh1 = vec![yh1, (172, y + 20, yh1.2), (172, y + 20, z1d), (193, y + 20, z1d)];
        let lh1_lo = push_stair(&mut lh1, (193, y + 20, z1d), -20, 1, 0);
        if z1d != 40 {
            lh1.push((lh1_lo.0 + 2, y, z1d));
            lh1.push((lh1_lo.0 + 2, y, 40));
        }
        lh1.push(b.0.inputs["lout1.a"][bit]);
        b.path(&format!("lh1_{bit}"), &lh1, true, true)?;
    }

    // Under-floor load control trunks (monotonic Z with X: -48 -> -18, -52 -> -16, -56 -> -14, -60 -> -12, -64 -> -10):

    {
        let mut pts = vec![p_size1, (-52, -32, -16), (222, -32, -16)];
        let top = push_stair(&mut pts, (222, -32, -16), 30, 1, 0);
        pts.push((top.0, -2, 112));
        b.path("ld_s1", &pts, true, false)?;
    }
    b.path("ld_s1_2", &[(258, -2, 76), b.0.inputs["lout2.sel"][0]], true, true)?;
    b.path("ld_s1_3", &[(258, -2, 112), b.0.inputs["lout3.sel"][0]], true, true)?;

    {
        let mut pts = vec![p_addr0, (-56, -32, -14), (104, -32, -14)];
        let top = push_stair(&mut pts, (104, -32, -14), 30, 1, 0);
        pts.push((top.0, -2, 84));
        b.path("ld_a0", &pts, true, false)?;
    }
    b.path("ld_a0_01", &[(140, -2, 10), b.0.inputs["lb01.sel"][0]], true, true)?;
    b.path("ld_a0_23", &[(140, -2, 84), b.0.inputs["lb23.sel"][0]], true, true)?;

    // `addr1` feeds `lhalf1.sel` (`(163, 18, 46)`) and `lbyte.sel` (`(193, -2, 10)`):
    {
        let mut pts = vec![p_addr1, (-60, -32, -12), (96, -32, -12)];
        let top = push_stair(&mut pts, (96, -32, -12), 50, 1, 0);
        pts.push((161, 18, -12));
        pts.push((161, 18, 46));
        pts.push(b.0.inputs["lhalf1.sel"][0]);
        let _ = top;
        b.path("ld_a1_h", &pts, true, true)?;
    }
    {
        let mut pts = vec![(161, 18, -12), (163, 18, -12)];
        push_stair(&mut pts, (163, 18, -12), -20, 1, 0);
        pts.push((190, -2, -12));
        pts.push((190, -2, 10));
        pts.push(b.0.inputs["lbyte.sel"][0]);
        b.path("ld_a1_b", &pts, true, true)?;
    }

    // `ld_is_byte` (`rc.q[7]` at `(-12, -24, -26)`) -> south to `Z = -24`, east at `Y = -24` to `X = 232`, climb to `Y = -2` at `X = 260`!
    {
        let mut pts = vec![b.0.outputs["rc.q"][7], (-12, -24, -24), (232, -24, -24)];
        let top = push_stair(&mut pts, (232, -24, -24), 22, 1, 0);
        pts.push((top.0, -2, 38));
        pts.push(b.0.inputs["lout1.sel"][0]);
        b.path("ld_isb", &pts, true, true)?;
    }

    {
        let mut pts = vec![p_uns, (-64, -32, -10), (164, -32, -10)];
        let top = push_stair(&mut pts, (164, -32, -10), 48, 1, 0);
        pts.push((225, 16, -10));
        pts.push((225, 16, 58));
        let _ = top;
        b.path("ld_u", &pts, true, false)?;
    }

    // Compute `sign_b = byte[7] & !unsigned` and `sign_hi = (size0 ? half_hi[7] : byte[7]) & !unsigned` at `Y = 18`:
    b.path(
        "sb_tap",
        &[
            (202, 14, 14),
            (212, 14, 14),
            (212, 14, 12),
            (212, 18, 8),
            (214, 18, 8),
            (214, 18, 20),
            (216, 18, 20),
            (216, 18, 58),
        ],
        true,
        false,
    )?;
    // Tap `half_hi[7]` from `(172, 34, 50)` (laid by `lh1_7`) -> south to `Z = 62`, drop `-16` to `Y = 18` -> `(216, 18, 62)`:
    {
        let mut pts = vec![(172, 34, 50), (172, 34, 62), (174, 34, 62)];
        push_stair(&mut pts, (174, 34, 62), -16, 1, 0);
        pts.push((216, 18, 62));
        b.path("sh_tap", &pts, true, false)?;
    }

    let mux1 = WordMux::new(1).build()?.tile()?;
    b.0.place("msign_sel", &mux1, (218, 18, 58))?;
    b.0.place("msign_b", &mux1, (228, 18, 42))?;
    b.0.place("msign_hi", &mux1, (228, 18, 60))?;

    // Wire `msign_sel`: `a` = `byte[7]`, `b` = `half_hi[7]`, `sel` = `size0` at `Y = 16`:
    b.path("ms_a", &[(216, 18, 58), b.0.inputs["msign_sel.a"][0]], false, true)?;
    b.path("ms_b", &[(216, 18, 62), b.0.inputs["msign_sel.b"][0]], false, true)?;
    {
        let mut pts = vec![p_size0, (-48, -32, -18), (152, -32, -18)];
        let top = push_stair(&mut pts, (152, -32, -18), 48, 1, 0);
        pts.push((217, 16, -18));
        pts.push((217, 16, 54));
        pts.push((215, 16, 54));
        pts.push((215, 16, 56));
        pts.push(b.0.inputs["msign_sel.sel"][0]);
        pts.dedup();
        let _ = top;
        b.path("ld_s0", &pts, true, true)?;
    }

    // Wire `msign_b.a` (`byte[7]` from `(216, 18, 42)`) and `msign_hi.a` (`msign_sel.y` `(224, 18, 60)`):
    b.path("msb_a", &[(216, 18, 42), b.0.inputs["msign_b.a"][0]], true, true)?;
    b.path("msh_a", &[b.0.outputs["msign_sel.y"][0], b.0.inputs["msign_hi.a"][0]], true, true)?;

    // Wire `unsigned` from `ld_u` (`X = 225, Y = 16`) straight east into `msign_hi.sel` and `msign_b.sel`:
    b.path("ms_u_hi", &[(225, 16, 58), b.0.inputs["msign_hi.sel"][0]], false, true)?;
    b.path("ms_u_b", &[(225, 16, 40), b.0.inputs["msign_b.sel"][0]], false, true)?;

    // Fan out `sign_b` (`msign_b.y` at `(234, 18, 44)`) and `sign_hi` (`msign_hi.y` at `(234, 18, 62)`):
    b.path(
        "sb_drop",
        &[
            b.0.outputs["msign_b.y"][0],
            (236, 18, 44),
            (236, 18, 43),
            (238, 18, 43),
            (242, 14, 43),
        ],
        true,
        false,
    )?;
    fanout_sign8(&mut b, 243, 44)?;
    for bit in 0..8 {
        let y = 2 * bit as i32;
        b.path(&format!("sb_out_{bit}"), &[(262, y, 44), b.0.inputs["lout1.b"][bit]], true, true)?;
    }

    b.path(
        "shi_trunk",
        &[b.0.outputs["msign_hi.y"][0], (236, 18, 62), (236, 18, 113)],
        true,
        false,
    )?;
    for (z_lane, dst_key) in [(78, "lout2.a"), (114, "lout3.a")] {
        b.path(
            &format!("shi_drop_{z_lane}"),
            &[(236, 18, z_lane - 1), (238, 18, z_lane - 1), (242, 14, z_lane - 1)],
            true,
            false,
        )?;
        fanout_sign8(&mut b, 243, z_lane)?;
        for bit in 0..8 {
            let y = 2 * bit as i32;
            b.path(
                &format!("shi_out_{z_lane}_{bit}"),
                &[(262, y, z_lane), b.0.inputs[dst_key][bit]],
                true,
                true,
            )?;
        }
    }

    // Stage 5: Rise the 4 aligned bytes into `lgate.b[0..32]` at `(341, 2*bit, 112)`:
    for bit in 0..8 {
        let y = 2 * bit as i32;
        // Byte 0 stays at `Y = 0..14`, sails east to `X = 338`, then south to `Z = 112`:
        b.path(
            &format!("lo0_{bit}"),
            &[
                b.0.outputs["lbyte.y"][bit],
                (202, y, 14),
                (202, y, 16),
                (338, y, 16),
                (338, y, 112),
                b.0.inputs["lgate.b"][bit],
            ],
            true,
            true,
        )?;

        let z_off = 2 * (bit as i32 % 2);

        let mut pts1 = vec![b.0.outputs["lout1.y"][bit], (274, y, 42)];
        if z_off != 0 {
            pts1.push((274, y, 42 + z_off));
        }
        pts1.push((276, y, 42 + z_off));
        let s1 = *pts1.last().unwrap();
        let top1 = push_stair(&mut pts1, s1, 16, 1, 0);
        let _ = top1;
        pts1.push((338, y + 16, 42 + z_off));
        pts1.push((338, y + 16, 112));
        pts1.push(b.0.inputs["lgate.b"][8 + bit]);
        b.path(&format!("lo1_{bit}"), &pts1, true, true)?;

        let mut pts2 = vec![b.0.outputs["lout2.y"][bit], (274, y, 80)];
        if z_off != 0 {
            pts2.push((274, y, 80 + z_off));
        }
        pts2.push((276, y, 80 + z_off));
        let s2 = *pts2.last().unwrap();
        let top2 = push_stair(&mut pts2, s2, 32, 1, 0);
        let _ = top2;
        pts2.push((338, y + 32, 80 + z_off));
        pts2.push((338, y + 32, 112));
        pts2.push(b.0.inputs["lgate.b"][16 + bit]);
        b.path(&format!("lo2_{bit}"), &pts2, true, true)?;

        let mut pts3 = vec![b.0.outputs["lout3.y"][bit], (274, y, 116)];
        if z_off != 0 {
            pts3.push((274, y, 116 + z_off));
        }
        pts3.push((276, y, 116 + z_off));
        let s3 = *pts3.last().unwrap();
        let top3 = push_stair(&mut pts3, s3, 48, 1, 0);
        let _ = top3;
        pts3.push((338, y + 48, 116 + z_off));
        pts3.push((338, y + 48, 112));
        pts3.push(b.0.inputs["lgate.b"][24 + bit]);
        b.path(&format!("lo3_{bit}"), &pts3, true, true)?;
    }

    // Expose `rdata[0..32]` from `lgate.y[0..32]`:
    let rdata = b.0.outputs["lgate.y"].clone();
    b.0.outputs.insert("rdata".into(), rdata);

    let _ = (mirror, FLOOR, GLASS, SOLID, SUBTRACT);
    Ok(b.0)
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use nucleation_hdl::verify::{simulate, Sim};

    fn drive(sim: &mut Sim, tile: &Tile, name: &str, value: u64) {
        for (bit, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != ((value >> bit) & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
    }

    fn read_any(sim: &Sim, tile: &Tile, name: &str) -> u32 {
        let mut v = 0u32;
        for (i, &(x, y, z)) in tile.outputs[name].iter().enumerate() {
            v |= u32::from(sim.power(x, y, z) > 0) << i;
        }
        v
    }

    fn read_bus(sim: &Sim, tile: &Tile, name: &str) -> u32 {
        let mut v = 0u32;
        for (i, &(x, y, z)) in tile.outputs[name].iter().enumerate() {
            let ss = sim.power(x, y, z);
            assert!(matches!(ss, 0 | 14 | 15), "{name}[{i}] ss={ss}");
            v |= u32::from(ss > 0) << i;
        }
        v
    }

    fn pulse_clk(sim: &mut Sim, tile: &Tile) {
        let (cx, cy, cz) = tile.inputs["clk"][0];
        sim.use_block(cx, cy, cz);
        sim.run_gt(60);
        sim.use_block(cx, cy, cz);
        assert!(sim.settle(300));
    }

    #[test]
    fn ram_4lane_byte_half_word_physical() {
        let tile = build_ram().unwrap();
        let mut sim = simulate(&tile.build, 1000).unwrap();
        sim.sim.discard_recording();

        // 1. SW 0x1234_5678 to address 0x00
        drive(&mut sim, &tile, "addr", 0x00);
        drive(&mut sim, &tile, "wdata", 0x1234_5678);
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "mem_we", 1);
        drive(&mut sim, &tile, "wb_load", 1);
        drive(&mut sim, &tile, "unsigned", 0);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));

        // Verify LW == 0x1234_5678
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x1234_5678, "LW");

        // Verify disabled wb_load -> 0
        drive(&mut sim, &tile, "wb_load", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0, "wb_load=0");
        drive(&mut sim, &tile, "wb_load", 1);

        // 2. SB 0x80 to address 0x01 (leaving bytes 0, 2, 3 intact!)
        drive(&mut sim, &tile, "addr", 0x01);
        drive(&mut sim, &tile, "wdata", 0x0000_0080);
        drive(&mut sim, &tile, "size", 0);
        drive(&mut sim, &tile, "mem_we", 1);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));

        // Verify LB (sign-extended -128 = 0xFFFF_FF80) and LBU (0x0000_0080)
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0xFFFF_FF80, "LB @1");
        drive(&mut sim, &tile, "unsigned", 1);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x0000_0080, "LBU @1");

        // 3. SH 0x8001 to address 0x02
        drive(&mut sim, &tile, "addr", 0x02);
        drive(&mut sim, &tile, "wdata", 0x0000_8001);
        drive(&mut sim, &tile, "size", 1);
        drive(&mut sim, &tile, "mem_we", 1);
        drive(&mut sim, &tile, "unsigned", 0);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));

        // Verify LH (0xFFFF_8001) and LHU (0x0000_8001)
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0xFFFF_8001, "LH @2");
        drive(&mut sim, &tile, "unsigned", 1);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x0000_8001, "LHU @2");

        // 4. Verify combined LW at 0x00 == 0x8001_8078!
        drive(&mut sim, &tile, "addr", 0x00);
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "unsigned", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0x8001_8078, "combined LW");

        // 5. Verify high word address 0xF0 (word 60, readout word 0!)
        drive(&mut sim, &tile, "addr", 0xF0);
        drive(&mut sim, &tile, "wdata", 0xCAFE_BABE);
        drive(&mut sim, &tile, "size", 2);
        drive(&mut sim, &tile, "mem_we", 1);
        assert!(sim.settle(300));
        pulse_clk(&mut sim, &tile);
        drive(&mut sim, &tile, "mem_we", 0);
        assert!(sim.settle(300));
        assert_eq!(read_bus(&sim, &tile, "rdata"), 0xCAFE_BABE, "LW @0xF0");
    }
}
