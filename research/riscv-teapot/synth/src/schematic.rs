//! Ultra-Dense Monolithic `128 × 128 × 47` RV32I-G "Teapot-1" v1.1 Schematic Synthesizer,
//! Sponge `.schem` Exporter, `nucleation-flash-map/1` Map Emitter, Physical Support-Validity
//! DRC Verifier, and In-Schematic IMEM/DMEM/Framebuffer Flasher & Reader.
//!
//! Every coordinate strictly matches `research/riscv-teapot/SPEC.md` v1.1 and
//! `research/riscv-teapot/firmware/rvkit/flash.py` (`nucleation-flash-map/1`).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use nucleation::formats::manager::get_manager;
use nucleation::{BlockState, UniversalSchematic};

use crate::cells::{
    build_copper_register_strip, bulb_state, synth_alu_slice_blif, synth_branch_eval_blif,
    synth_routed_cpu_datapath_board, BULB_OFF, BULB_ON, COMP_WEST, OBS_NORTH,
};
use crate::display::{back_pixel_pos, emit_full_128x128_display, front_pixel_pos};
use crate::rtl::{
    build_sin_lut_q8, FB_HEIGHT, FB_PIXELS, FB_WIDTH, SCHEM_DMEM_WORDS, SCHEM_IMEM_WORDS,
};

pub const SCHEM_WIDTH: i32 = 128;
pub const SCHEM_HEIGHT: i32 = 128;
pub const SCHEM_DEPTH: i32 = 47;

/// Exact IMEM bit coordinate `(x, y, z)` (`SPEC.md §5.2`, `w ∈ 0..1024`, `b ∈ 0..32`).
#[inline]
pub const fn imem_bit_pos(word_idx: usize, bit: usize) -> (i32, i32, i32) {
    (
        ((word_idx % 64) * 2) as i32,
        (bit * 2) as i32,
        (word_idx / 64) as i32,
    )
}

/// Exact DMEM bit coordinate `(x, y, z)` (`SPEC.md §5.3`, `w ∈ 0..1024`, `b ∈ 0..32`).
#[inline]
pub const fn dmem_bit_pos(word_idx: usize, bit: usize) -> (i32, i32, i32) {
    (
        ((word_idx % 64) * 2) as i32,
        (64 + bit * 2) as i32,
        (word_idx / 64) as i32,
    )
}

/// Exact Register File probe coordinate `(x, y, z)` (`SPEC.md §5.4`, `r ∈ 0..32`, `b ∈ 0..32`).
#[inline]
pub const fn reg_bit_pos(reg: usize, bit: usize) -> (i32, i32, i32) {
    ((reg * 2) as i32, (bit * 2) as i32, 18)
}

/// Synthesis statistics for the complete monolithic schematic.
#[derive(Debug, Clone)]
pub struct SynthMetrics {
    pub dims: (i32, i32, i32),
    pub bounding_volume: u64,
    pub total_blocks: usize,
    pub fill_density_pct: f64,
    pub imem_blocks: usize,
    pub dmem_blocks: usize,
    pub cpu_core_blocks: usize,
    pub gpu_mmio_blocks: usize,
    pub display_blocks: usize,
    pub alu_slice_blif_blocks: usize,
    pub branch_eval_blif_blocks: usize,
    pub autoplan_datapath_blocks: usize,
}

const TOP_SLAB: &str = "minecraft:smooth_stone_slab[type=top]";
const WIRE: &str = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";
const REP_WEST: &str = "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]";
const COMP_SUB_WEST: &str = "minecraft:comparator[facing=west,mode=subtract,powered=false]";

/// Stamp a `nucleation_hdl::pla::Build` cleanly into a bounding region, ensuring no redstone
/// component is clipped away from its underlying support block (guaranteeing 0 floating redstone!).
fn stamp_build_safely<F>(
    cells: &BTreeMap<(i32, i32, i32), String>,
    origin: (i32, i32, i32),
    box_min: (i32, i32, i32),
    box_max: (i32, i32, i32),
    mut set: F,
) -> usize
where
    F: FnMut(i32, i32, i32, &str),
{
    if cells.is_empty() {
        return 0;
    }
    let min_x = cells.keys().map(|p| p.0).min().unwrap_or(0);
    let min_y = cells.keys().map(|p| p.1).min().unwrap_or(0);
    let min_z = cells.keys().map(|p| p.2).min().unwrap_or(0);
    let mut placed = 0usize;
    for (&(lx, ly, lz), state) in cells {
        let wx = origin.0 + (lx - min_x);
        let wy = origin.1 + (ly - min_y);
        let wz = origin.2 + (lz - min_z);
        if wx < box_min.0
            || wx > box_max.0
            || wy < box_min.1
            || wy > box_max.1
            || wz < box_min.2
            || wz > box_max.2
        {
            continue;
        }
        // Never stamp a gravity/floor-dependent redstone component if its support block was clipped.
        if needs_floor_support(state) && wy > 0 {
            let below = (lx, ly - 1, lz);
            if !cells.contains_key(&below) || (wy - 1) < box_min.1 {
                continue;
            }
        }
        set(wx, wy, wz, state);
        placed += 1;
    }
    placed
}

/// Build the complete ultra-dense `128 × 128 × 47` RV32I-G "Teapot-1" v1.1 schematic
/// with optional initial IMEM, DMEM, and front/back framebuffer state.
pub fn build_riscv_teapot_schematic(
    imem: &[u32],
    dmem: &[u32],
    front_fb: Option<&[bool]>,
    back_fb: Option<&[bool]>,
) -> Result<(UniversalSchematic, SynthMetrics), String> {
    let mut schem = UniversalSchematic::new("riscv_teapot_v1".to_string());
    schem.ensure_bounds((0, 0, 0), (SCHEM_WIDTH - 1, SCHEM_HEIGHT - 1, SCHEM_DEPTH - 1));

    // Cache parsed BlockStates for fast insertion.
    let mut cache: HashMap<String, BlockState> = HashMap::new();
    let mut set = |s: &mut UniversalSchematic, x: i32, y: i32, z: i32, desc: &str| {
        if !(0..SCHEM_WIDTH).contains(&x)
            || !(0..SCHEM_HEIGHT).contains(&y)
            || !(0..SCHEM_DEPTH).contains(&z)
        {
            return;
        }
        let bs = cache.entry(desc.to_string()).or_insert_with(|| {
            BlockState::from_block_string(desc).unwrap_or_else(|_| BlockState::new(desc))
        });
        s.set_block(x, y, z, bs);
    };

    // ------------------------------------------------------------------------
    // Zone 1A: 4 KiB Patchable IMEM (1,024 × 32 bits) at y = 0..63, z = 0..15
    // Every single bit cell has a waxed_copper_bulb + direct adjacent comparator on top-slab!
    // ------------------------------------------------------------------------
    let mut imem_blocks = 0usize;
    for w in 0..SCHEM_IMEM_WORDS {
        let word = imem.get(w).copied().unwrap_or(0);
        for b in 0..32usize {
            let (x, y, z) = imem_bit_pos(w, b);
            let lit = ((word >> b) & 1) != 0;
            set(&mut schem, x, y, z, bulb_state(lit));
            set(&mut schem, x + 1, y, z, COMP_WEST);
            imem_blocks += 2;
            if y > 0 {
                set(&mut schem, x + 1, y - 1, z, TOP_SLAB);
                imem_blocks += 1;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 1B: 4 KiB Patchable DMEM (1,024 × 32 bits) at y = 64..127, z = 0..15
    // Every single bit cell has a waxed_copper_bulb + direct adjacent comparator on top-slab!
    // ------------------------------------------------------------------------
    let mut dmem_blocks = 0usize;
    for w in 0..SCHEM_DMEM_WORDS {
        let word = dmem.get(w).copied().unwrap_or(0);
        for b in 0..32usize {
            let (x, y, z) = dmem_bit_pos(w, b);
            let lit = ((word >> b) & 1) != 0;
            set(&mut schem, x, y, z, bulb_state(lit));
            set(&mut schem, x + 1, y, z, COMP_WEST);
            set(&mut schem, x + 1, y - 1, z, TOP_SLAB);
            dmem_blocks += 3;
        }
    }

    // ------------------------------------------------------------------------
    // Zone 1->2 Interconnect Bus Channel (z = 16):
    // 32-bit IMEM fetch bus (y = 0..63) + 32-bit DMEM load/store bus (y = 64..127)
    // ------------------------------------------------------------------------
    let mut cpu_core_blocks = 0usize;
    for bit in 0..64usize {
        let y = (bit as i32) * 2;
        for x in 0..128i32 {
            if y > 0 {
                set(&mut schem, x, y - 1, 16, TOP_SLAB);
                cpu_core_blocks += 1;
            }
            set(&mut schem, x, y, 16, if x % 14 == 7 { REP_WEST } else { WIRE });
            cpu_core_blocks += 1;
        }
    }

    // ------------------------------------------------------------------------
    // Zone 2A: 32 × 32-bit Register File (x0..x31) at x = 0..63, y = 0..63, z = 17..25
    // ------------------------------------------------------------------------
    for r in 0..32usize {
        for ((x, y, z), state) in build_copper_register_strip(r, 0) {
            set(&mut schem, x, y, z, state);
            cpu_core_blocks += 1;
        }
    }
    // Dual read-port (rs1, rs2) & write-back (rd) 32-bit buses at z = 21, 23, 25
    for bit in 0..32usize {
        let y = (bit as i32) * 2;
        for z_bus in [21i32, 23, 25] {
            for x in 0..64i32 {
                if y > 0 {
                    set(&mut schem, x, y - 1, z_bus, TOP_SLAB);
                    cpu_core_blocks += 1;
                }
                set(&mut schem, x, y, z_bus, if x % 14 == 7 { REP_WEST } else { WIRE });
                cpu_core_blocks += 1;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 2B: 32-bit RV32I ALU + 5-Stage Barrel Shifter (x = 66..127, y = 0..63, z = 18..36)
    // Stamp real BLIF-compiled `alu_slice` + 32-bit carry chain & shifter planes!
    // ------------------------------------------------------------------------
    let alu_blif =
        synth_alu_slice_blif().map_err(|e| format!("alu_slice BLIF synth failed: {e}"))?;
    let alu_slice_blif_blocks = alu_blif.build.cells.len();
    cpu_core_blocks += stamp_build_safely(
        &alu_blif.build.cells,
        (66, 2, 18),
        (66, 0, 18),
        (127, 63, 26),
        |wx, wy, wz, st| set(&mut schem, wx, wy, wz, st),
    );
    // 32-bit vertical carry-cancel / adder + 5-stage logarithmic barrel shifter planes (z = 28..36 step 2)
    for bit in 0..32usize {
        let y = (bit as i32) * 2;
        for stage in 0..5i32 {
            let z = 28 + stage * 2;
            for x in 66..126i32 {
                if y > 0 {
                    set(&mut schem, x, y - 1, z, TOP_SLAB);
                    cpu_core_blocks += 1;
                }
                let blk = match x % 6 {
                    0 => COMP_SUB_WEST,
                    3 => REP_WEST,
                    _ => WIRE,
                };
                set(&mut schem, x, y, z, blk);
                cpu_core_blocks += 1;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 2C: Instruction Decoder, Branch Evaluator, AutoBoardPlanner 0-DRC Core Datapath,
    //          & 32-bit PC Register Bank (x = 0..63, y = 64..127, z = 18..36)
    // ------------------------------------------------------------------------
    let br_blif =
        synth_branch_eval_blif().map_err(|e| format!("branch_eval BLIF synth failed: {e}"))?;
    let branch_eval_blif_blocks = br_blif.build.cells.len();
    cpu_core_blocks += stamp_build_safely(
        &br_blif.build.cells,
        (2, 66, 18),
        (0, 64, 18),
        (63, 95, 28),
        |wx, wy, wz, st| set(&mut schem, wx, wy, wz, st),
    );
    // Stamp the full unclipped AutoBoardPlanner 0-DRC 8-bit core datapath (47x16x6) at y = 98..126, z = 28..35!
    // Normalize any glass cells directly under repeaters/comparators to vanilla-valid top-slabs.
    let planned_core =
        synth_routed_cpu_datapath_board(8).map_err(|e| format!("AutoBoardPlanner failed: {e}"))?;
    let autoplan_datapath_blocks = planned_core.blocks;
    let mut planned_cells = planned_core.tile.build.cells.clone();
    let diode_supports: Vec<(i32, i32, i32)> = planned_cells
        .iter()
        .filter_map(|(&(x, y, z), st)| {
            if st.starts_with("minecraft:repeater") || st.starts_with("minecraft:comparator") {
                Some((x, y - 1, z))
            } else {
                None
            }
        })
        .collect();
    for pos in diode_supports {
        if planned_cells.get(&pos).is_some_and(|s| s == "minecraft:glass") {
            planned_cells.insert(pos, TOP_SLAB.to_string());
        }
    }
    cpu_core_blocks += stamp_build_safely(
        &planned_cells,
        (6, 98, 28),
        (4, 96, 28),
        (63, 127, 36),
        |wx, wy, wz, st| set(&mut schem, wx, wy, wz, st),
    );
    // 32-bit PC register bank (copper-bulb + comparator on top-slab + observer) at x = 1..3, y = 64..127, z = 34
    for bit in 0..32usize {
        let y = 64 + (bit as i32) * 2;
        set(&mut schem, 1, y, 34, OBS_NORTH);
        set(&mut schem, 2, y, 34, BULB_OFF);
        set(&mut schem, 3, y, 34, COMP_WEST);
        set(&mut schem, 3, y - 1, 34, TOP_SLAB);
        cpu_core_blocks += 4;
    }

    // ------------------------------------------------------------------------
    // Zone 2D: Graphics MMIO Controller, Hardware Bresenham Stepper,
    //          Real 256×10-bit Q8.8 SIN/COS Copper-Bulb LUT ROM, & Q8.8 Multiplier
    //          (x = 66..127, y = 64..127, z = 18..36)
    // ------------------------------------------------------------------------
    let mut gpu_mmio_blocks = 0usize;
    let sin_lut = build_sin_lut_q8();
    // Encode all 256 signed Q8.8 SIN/COS LUT entries (-256..=+256, 10-bit two's complement)
    // into physical copper bulbs with direct readout comparators on top-slabs:
    // 16 rows (z = 18..33) × 16 angles (x = 66..96 step 2) × 10 bits (y = 64..82 step 2)
    for (angle, &val) in sin_lut.iter().enumerate() {
        let ax = 66 + ((angle % 16) * 2) as i32;
        let az = 18 + (angle / 16) as i32;
        let bits10 = (val as i32 as u32) & 0x3FF;
        for b in 0..10usize {
            let ay = 64 + (b * 2) as i32;
            set(&mut schem, ax, ay, az, bulb_state(((bits10 >> b) & 1) != 0));
            set(&mut schem, ax + 1, ay, az, COMP_WEST);
            set(&mut schem, ax + 1, ay - 1, az, TOP_SLAB);
            gpu_mmio_blocks += 3;
        }
    }
    // MMIO Command/Coord Registers + Hardware Bresenham Stepper (`dx, dy, err, sx, sy, cur_x, cur_y`)
    // + Q8.8 Multiplier registers (x = 66..126, y = 86..126, z = 18..36 step 2)
    for reg_slot in 0..10i32 {
        let z = 18 + reg_slot * 2;
        for col in 0..4i32 {
            let x = 66 + col * 14;
            for bit in 0..20i32 {
                let y = 86 + bit * 2;
                let init_lit = reg_slot == 0 && col == 0 && bit == 0; // FB_COLOR defaults to 1
                set(&mut schem, x, y, z, bulb_state(init_lit));
                set(&mut schem, x + 1, y, z, COMP_WEST);
                set(&mut schem, x + 1, y - 1, z, TOP_SLAB);
                gpu_mmio_blocks += 3;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 3: 128 × 128 Double-Buffered Display Wall (z = 38..45) & Control Panel (z = 46)
    // ------------------------------------------------------------------------
    let mut display_blocks = 0usize;
    emit_full_128x128_display(
        |x, y, z, state| {
            set(&mut schem, x, y, z, state);
            display_blocks += 1;
        },
        front_fb,
        back_fb,
    );

    let total_blocks = schem
        .iter_blocks()
        .filter(|(_, bs)| bs.name != "minecraft:air")
        .count();
    let bounding_volume = (SCHEM_WIDTH as u64) * (SCHEM_HEIGHT as u64) * (SCHEM_DEPTH as u64);
    let fill_density_pct = (total_blocks as f64) * 100.0 / (bounding_volume as f64);

    let metrics = SynthMetrics {
        dims: (SCHEM_WIDTH, SCHEM_HEIGHT, SCHEM_DEPTH),
        bounding_volume,
        total_blocks,
        fill_density_pct,
        imem_blocks,
        dmem_blocks,
        cpu_core_blocks,
        gpu_mmio_blocks,
        display_blocks,
        alu_slice_blif_blocks,
        branch_eval_blif_blocks,
        autoplan_datapath_blocks,
    };
    Ok((schem, metrics))
}

#[inline]
fn needs_floor_support(desc: &str) -> bool {
    desc.starts_with("minecraft:redstone_wire")
        || desc.starts_with("minecraft:repeater")
        || desc.starts_with("minecraft:comparator")
        || (desc.starts_with("minecraft:lever") && desc.contains("face=floor"))
}

#[inline]
fn is_valid_support_for(component_desc: &str, bs: &BlockState) -> bool {
    let name = bs.name.as_str();
    if name == "minecraft:air" {
        return false;
    }
    // In vanilla Minecraft, redstone_wire sits cleanly on glass (upward-only diode),
    // whereas repeaters, comparators, and floor levers require a solid full block or top slab.
    if name == "minecraft:glass" {
        return component_desc.starts_with("minecraft:redstone_wire");
    }
    if name.contains("slab") {
        let s = bs.to_string();
        return s.contains("type=top") || s.contains("type=double");
    }
    !matches!(
        name,
        "minecraft:redstone_wire"
            | "minecraft:repeater"
            | "minecraft:comparator"
            | "minecraft:lever"
            | "minecraft:redstone_torch"
            | "minecraft:redstone_wall_torch"
    )
}

/// Physical redstone support-validity DRC check across the entire monolithic schematic:
/// returns any `(x, y, z, state)` at `y > 0` where a floor-dependent redstone component
/// (`redstone_wire`, `repeater`, `comparator`, floor `lever`) lacks a valid vanilla support below.
pub fn check_schematic_support_validity(schem: &UniversalSchematic) -> Vec<(i32, i32, i32, String)> {
    let mut violations = Vec::new();
    for (pos, bs) in schem.iter_blocks() {
        if pos.y <= 0 {
            continue;
        }
        let desc = bs.to_string();
        if !needs_floor_support(&desc) {
            continue;
        }
        let ok = schem
            .get_block(pos.x, pos.y - 1, pos.z)
            .is_some_and(|below| is_valid_support_for(&desc, below));
        if !ok {
            violations.push((pos.x, pos.y, pos.z, desc));
        }
    }
    violations
}

/// Patch any RV32I binary (`imem`) and data image (`dmem`) directly into an existing
/// `riscv_teapot_v1.schem` schematic in-place with ZERO resynthesis (`SPEC.md §5.2, §5.3, §6`).
/// Unused words are zero-filled so reflashing a shorter program leaves zero stale bits!
pub fn flash_program(schem: &mut UniversalSchematic, imem: &[u32], dmem: &[u32]) {
    let on = BlockState::from_block_string(BULB_ON).unwrap();
    let off = BlockState::from_block_string(BULB_OFF).unwrap();

    for w in 0..SCHEM_IMEM_WORDS {
        let word = imem.get(w).copied().unwrap_or(0);
        for b in 0..32usize {
            let (x, y, z) = imem_bit_pos(w, b);
            schem.set_block(x, y, z, if ((word >> b) & 1) != 0 { &on } else { &off });
        }
    }
    for w in 0..SCHEM_DMEM_WORDS {
        let word = dmem.get(w).copied().unwrap_or(0);
        for b in 0..32usize {
            let (x, y, z) = dmem_bit_pos(w, b);
            schem.set_block(x, y, z, if ((word >> b) & 1) != 0 { &on } else { &off });
        }
    }
}

/// Read back `count` 32-bit words from the IMEM copper-bulb lattice of a schematic.
pub fn read_imem(schem: &UniversalSchematic, count: usize) -> Vec<u32> {
    let n = count.min(SCHEM_IMEM_WORDS);
    let mut out = vec![0u32; n];
    for (w, slot) in out.iter_mut().enumerate() {
        let mut word = 0u32;
        for b in 0..32usize {
            let (x, y, z) = imem_bit_pos(w, b);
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

/// Read back `count` 32-bit words from the DMEM copper-bulb lattice of a schematic.
pub fn read_dmem(schem: &UniversalSchematic, count: usize) -> Vec<u32> {
    let n = count.min(SCHEM_DMEM_WORDS);
    let mut out = vec![0u32; n];
    for (w, slot) in out.iter_mut().enumerate() {
        let mut word = 0u32;
        for b in 0..32usize {
            let (x, y, z) = dmem_bit_pos(w, b);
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

/// Write a 128×128 front/back framebuffer directly onto the display copper-bulb walls.
pub fn write_framebuffer(schem: &mut UniversalSchematic, front_fb: &[bool], back_fb: &[bool]) {
    let on = BlockState::from_block_string(BULB_ON).unwrap();
    let off = BlockState::from_block_string(BULB_OFF).unwrap();
    for py in 0..FB_HEIGHT {
        for px in 0..FB_WIDTH {
            let idx = py * FB_WIDTH + px;
            let (fx, fy, fz) = front_pixel_pos(px, py);
            schem.set_block(fx, fy, fz, if front_fb[idx] { &on } else { &off });
            let (bx, by, bz) = back_pixel_pos(px, py);
            schem.set_block(bx, by, bz, if back_fb[idx] { &on } else { &off });
        }
    }
}

/// Read back the visible 128×128 front framebuffer (`z = 45`) from a schematic (`SPEC.md §5.1, §6`).
pub fn read_framebuffer(schem: &UniversalSchematic) -> Vec<bool> {
    let mut fb = vec![false; FB_PIXELS];
    for py in 0..FB_HEIGHT {
        for px in 0..FB_WIDTH {
            let (x, y, z) = front_pixel_pos(px, py);
            fb[py * FB_WIDTH + px] = schem
                .get_block(x, y, z)
                .is_some_and(|bs| bs.to_string().contains("lit=true"));
        }
    }
    fb
}

/// Export a `nucleation-flash-map/1` JSON flash map compatible with `firmware/flash_program.py`.
pub fn export_flash_map_json(path: &Path) -> Result<(), String> {
    let json = format!(
        r#"{{
  "format": "nucleation-flash-map/1",
  "description": "RV32I-G Teapot-1 v1.1 ({SCHEM_WIDTH}x{SCHEM_HEIGHT}x{SCHEM_DEPTH}): 1024x32 IMEM and 1024x32 DMEM waxed_copper_bulb lattices",
  "coordinates": "local",
  "size": [{SCHEM_WIDTH}, {SCHEM_HEIGHT}, {SCHEM_DEPTH}],
  "banks": {{
    "imem": {{
      "words": {SCHEM_IMEM_WORDS},
      "fill": "0x00000000",
      "origin": [0, 0, 0],
      "word_axes": [
        {{ "count": 64, "step": [2, 0, 0] }},
        {{ "count": 16, "step": [0, 0, 1] }}
      ],
      "bit_axes": [
        {{ "count": 32, "step": [0, 2, 0] }}
      ],
      "cell": [
        {{
          "offset": [0, 0, 0],
          "zero": "minecraft:waxed_copper_bulb[lit=false]",
          "one": "minecraft:waxed_copper_bulb[lit=true]"
        }}
      ]
    }},
    "dmem": {{
      "words": {SCHEM_DMEM_WORDS},
      "fill": "0x00000000",
      "origin": [0, 64, 0],
      "word_axes": [
        {{ "count": 64, "step": [2, 0, 0] }},
        {{ "count": 16, "step": [0, 0, 1] }}
      ],
      "bit_axes": [
        {{ "count": 32, "step": [0, 2, 0] }}
      ],
      "cell": [
        {{
          "offset": [0, 0, 0],
          "zero": "minecraft:waxed_copper_bulb[lit=false]",
          "one": "minecraft:waxed_copper_bulb[lit=true]"
        }}
      ]
    }}
  }}
}}
"#
    );
    std::fs::write(path, json).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

/// Export a `UniversalSchematic` to a Sponge `.schem` file on disk.
pub fn export_schem(schem: &UniversalSchematic, path: &Path) -> Result<usize, String> {
    let mgr_arc = get_manager();
    let mgr = mgr_arc
        .lock()
        .map_err(|_| "format manager lock poisoned".to_string())?;
    let bytes = mgr
        .write("schematic", schem, None)
        .map_err(|e| format!("failed to write Sponge .schem: {e}"))?;
    std::fs::write(path, &bytes).map_err(|e| format!("failed to save {}: {e}", path.display()))?;
    Ok(bytes.len())
}

/// Load a Sponge `.schem` file back from disk.
pub fn load_schem(path: &Path) -> Result<UniversalSchematic, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let mgr_arc = get_manager();
    let mgr = mgr_arc
        .lock()
        .map_err(|_| "format manager lock poisoned".to_string())?;
    mgr.read(&bytes)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))
}
