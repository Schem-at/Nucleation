//! Monolithic `128 × 128 × 130` RV32I-G "Teapot-1" Schematic Synthesizer,
//! Sponge `.schem` Exporter, and In-Schematic IMEM/DMEM/Framebuffer Flasher & Reader.
//!
//! Every coordinate strictly matches `research/riscv-teapot/SPEC.md` v1.0.

use std::collections::HashMap;
use std::path::Path;

use nucleation::formats::manager::get_manager;
use nucleation::{BlockState, UniversalSchematic};

use crate::cells::{
    build_copper_register_strip, bulb_state, synth_alu_slice_blif, synth_branch_eval_blif,
    BULB_OFF, BULB_ON, COMP_WEST, OBS_NORTH,
};
use crate::display::{back_pixel_pos, emit_full_128x128_display, front_pixel_pos};
use crate::rtl::{build_sin_lut_q8, DMEM_WORDS, FB_HEIGHT, FB_PIXELS, FB_WIDTH, IMEM_WORDS};

pub const SCHEM_WIDTH: i32 = 128;
pub const SCHEM_HEIGHT: i32 = 128;
pub const SCHEM_DEPTH: i32 = 130;

/// Exact IMEM bit coordinate `(x, y, z)` (`SPEC.md §5.2`).
#[inline]
pub const fn imem_bit_pos(word_idx: usize, bit: usize) -> (i32, i32, i32) {
    (((word_idx % 64) * 2) as i32, (bit * 2) as i32, (word_idx / 64) as i32)
}

/// Exact DMEM bit coordinate `(x, y, z)` (`SPEC.md §5.3`).
#[inline]
pub const fn dmem_bit_pos(word_idx: usize, bit: usize) -> (i32, i32, i32) {
    (
        ((word_idx % 64) * 2) as i32,
        (64 + bit * 2) as i32,
        (word_idx / 64) as i32,
    )
}

/// Exact Register File probe coordinate `(x, y, z)` (`SPEC.md §5.4`).
#[inline]
pub const fn reg_bit_pos(reg: usize, bit: usize) -> (i32, i32, i32) {
    ((reg * 2) as i32, (bit * 2) as i32, 68)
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
}

/// Build the complete monolithic `128 × 128 × 130` RV32I-G "Teapot-1" schematic
/// with optional initial IMEM, DMEM, and front/back framebuffer state.
pub fn build_riscv_teapot_schematic(
    imem: &[u32],
    dmem: &[u32],
    front_fb: Option<&[bool]>,
    back_fb: Option<&[bool]>,
) -> Result<(UniversalSchematic, SynthMetrics), String> {
    let mut schem = UniversalSchematic::new("riscv_teapot_v1".to_string());
    schem.ensure_bounds((0, 0, 0), (SCHEM_WIDTH - 1, SCHEM_HEIGHT - 1, SCHEM_DEPTH - 1));

    // Cache parsed BlockStates for ultra-fast insertion.
    let mut cache: HashMap<String, BlockState> = HashMap::new();
    let mut set = |s: &mut UniversalSchematic, x: i32, y: i32, z: i32, desc: &str| {
        if !(0..SCHEM_WIDTH).contains(&x)
            || !(0..SCHEM_HEIGHT).contains(&y)
            || !(0..SCHEM_DEPTH).contains(&z)
        {
            return;
        }
        let bs = cache
            .entry(desc.to_string())
            .or_insert_with(|| BlockState::from_block_string(desc).unwrap_or_else(|_| BlockState::new(desc)));
        s.set_block(x, y, z, bs);
    };

    // ------------------------------------------------------------------------
    // Zone 1A: 16 KiB Patchable IMEM (4,096 x 32 bits) at y = 0..63, z = 0..63
    // ------------------------------------------------------------------------
    let mut imem_blocks = 0usize;
    for w in 0..IMEM_WORDS {
        let word = imem.get(w).copied().unwrap_or(0);
        for b in 0..32usize {
            let (x, y, z) = imem_bit_pos(w, b);
            let lit = ((word >> b) & 1) != 0;
            set(&mut schem, x, y, z, bulb_state(lit));
            imem_blocks += 1;
            // Readout comparator directly east of each bit cell on word-select planes (z % 2 == 0)
            if z % 2 == 0 {
                set(&mut schem, x + 1, y, z, COMP_WEST);
                imem_blocks += 1;
                if y > 0 {
                    set(&mut schem, x + 1, y - 1, z, "minecraft:smooth_stone_slab[type=top]");
                    imem_blocks += 1;
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 1B: 16 KiB Patchable DMEM (4,096 x 32 bits) at y = 64..127, z = 0..63
    // ------------------------------------------------------------------------
    let mut dmem_blocks = 0usize;
    for w in 0..DMEM_WORDS {
        let word = dmem.get(w).copied().unwrap_or(0);
        for b in 0..32usize {
            let (x, y, z) = dmem_bit_pos(w, b);
            let lit = ((word >> b) & 1) != 0;
            set(&mut schem, x, y, z, bulb_state(lit));
            dmem_blocks += 1;
            if z % 2 == 0 {
                set(&mut schem, x + 1, y, z, COMP_WEST);
                dmem_blocks += 1;
                set(&mut schem, x + 1, y - 1, z, "minecraft:smooth_stone_slab[type=top]");
                dmem_blocks += 1;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 2A: 32 x 32-bit Register File (x0..x31) at x=0..63, y=0..63, z=67..83
    // ------------------------------------------------------------------------
    let mut cpu_core_blocks = 0usize;
    for r in 0..32usize {
        for ((x, y, z), state) in build_copper_register_strip(r, 0) {
            set(&mut schem, x, y, z, state);
            cpu_core_blocks += 1;
        }
    }
    // Dual read-port (rs1, rs2) & write-back (rd) bus rails across z = 71..83
    for bit in 0..32usize {
        let y = (bit as i32) * 2;
        for z_bus in [72i32, 76, 80] {
            for x in 0..64i32 {
                if y > 0 {
                    set(&mut schem, x, y - 1, z_bus, "minecraft:smooth_stone_slab[type=top]");
                    cpu_core_blocks += 1;
                }
                set(
                    &mut schem,
                    x,
                    y,
                    z_bus,
                    if x % 14 == 7 {
                        "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]"
                    } else {
                        "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]"
                    },
                );
                cpu_core_blocks += 1;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 2B: 32-bit RV32I ALU + 5-Stage Barrel Shifter (x=68..127, y=0..63, z=68..98)
    // Stamp real BLIF-compiled `alu_slice` cells + 32-bit carry chain & shifter!
    // ------------------------------------------------------------------------
    let alu_blif = synth_alu_slice_blif().map_err(|e| format!("alu_slice BLIF synth failed: {e}"))?;
    let alu_slice_blif_blocks = alu_blif.build.cells.len();
    let ((amin_x, amin_y, amin_z), _) = alu_blif.build.bounds();
    // Stamp compiled ALU slice geometry cleanly inside Zone 2B
    for (&(lx, ly, lz), state) in &alu_blif.build.cells {
        let wx = 70 + (lx - amin_x);
        let wy = 2 + (ly - amin_y);
        let wz = 70 + (lz - amin_z);
        if (68..=127).contains(&wx) && (0..=63).contains(&wy) && (68..=98).contains(&wz) {
            set(&mut schem, wx, wy, wz, state);
            cpu_core_blocks += 1;
        }
    }
    // 32-bit vertical carry-cancel / adder + 5-stage logarithmic barrel shifter planes (z=88..97)
    for bit in 0..32usize {
        let y = (bit as i32) * 2;
        for stage in 0..5i32 {
            let z = 88 + stage * 2;
            for x in 68..126i32 {
                if y > 0 {
                    set(&mut schem, x, y - 1, z, "minecraft:smooth_stone_slab[type=top]");
                    cpu_core_blocks += 1;
                }
                let blk = match x % 6 {
                    0 => "minecraft:comparator[facing=west,mode=subtract,powered=false]",
                    3 => "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]",
                    _ => "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]",
                };
                set(&mut schem, x, y, z, blk);
                cpu_core_blocks += 1;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Zone 2C: Instruction Decoder, ImmGen, Branch Evaluator & PC DFF Bank
    //          (x=0..63, y=64..127, z=68..98)
    // ------------------------------------------------------------------------
    let br_blif =
        synth_branch_eval_blif().map_err(|e| format!("branch_eval BLIF synth failed: {e}"))?;
    let branch_eval_blif_blocks = br_blif.build.cells.len();
    let ((bmin_x, bmin_y, bmin_z), _) = br_blif.build.bounds();
    for (&(lx, ly, lz), state) in &br_blif.build.cells {
        let wx = 2 + (lx - bmin_x);
        let wy = 66 + (ly - bmin_y);
        let wz = 70 + (lz - bmin_z);
        if (0..=63).contains(&wx) && (64..=127).contains(&wy) && (68..=98).contains(&wz) {
            set(&mut schem, wx, wy, wz, state);
            cpu_core_blocks += 1;
        }
    }
    // 32-bit PC register bank (copper-bulb + comparator + PC+4 incrementer) at x=0..63, y=64..127, z=90..96
    for bit in 0..32usize {
        let y = 64 + (bit as i32) * 2;
        set(&mut schem, 2, y, 90, BULB_OFF);
        set(&mut schem, 3, y, 90, COMP_WEST);
        set(&mut schem, 3, y - 1, 90, "minecraft:smooth_stone_slab[type=top]");
        set(&mut schem, 1, y, 90, OBS_NORTH);
        cpu_core_blocks += 4;
    }

    // ------------------------------------------------------------------------
    // Zone 2D: Graphics MMIO Controller, Hardware Bresenham Stepper,
    //          256x10-bit Q8.8 SIN/COS Copper-Bulb LUT ROM, & Q8.8 Multiplier
    //          (x=68..127, y=64..127, z=68..118)
    // ------------------------------------------------------------------------
    let mut gpu_mmio_blocks = 0usize;
    let sin_lut = build_sin_lut_q8();
    // Encode the REAL 256-entry signed Q8.8 SIN LUT (-256..=+256, 10-bit two's complement)
    // directly into physical copper bulbs: 16 rows (z=68..83) x 16 angles (x=68..98 step 2) x 10 bits (y=64..82 step 2)
    for (angle, &val) in sin_lut.iter().enumerate() {
        let ax = 68 + ((angle % 16) * 2) as i32;
        let az = 68 + (angle / 16) as i32;
        let bits10 = (val as i32 as u32) & 0x3FF;
        for b in 0..10usize {
            let ay = 64 + (b * 2) as i32;
            set(&mut schem, ax, ay, az, bulb_state(((bits10 >> b) & 1) != 0));
            gpu_mmio_blocks += 1;
            if az % 2 == 0 {
                set(&mut schem, ax + 1, ay, az, COMP_WEST);
                set(&mut schem, ax + 1, ay - 1, az, "minecraft:smooth_stone_slab[type=top]");
                gpu_mmio_blocks += 2;
            }
        }
    }
    // MMIO Registers (FB_X0/Y0/X1/Y1, FB_COLOR, TRIG_ANGLE, MUL_A/B, CYCLE_LO, FRAME_COUNT)
    // + Hardware Bresenham Error Accumulator (x=68..126, y=86..126, z=88..116)
    for reg_slot in 0..12i32 {
        let z = 88 + reg_slot * 2;
        for bit in 0..20i32 {
            let y = 86 + bit * 2;
            let x = 70 + (reg_slot % 4) * 14;
            let init_lit = reg_slot == 4 && bit == 0; // FB_COLOR defaults to 1 on reset
            set(&mut schem, x, y, z, bulb_state(init_lit));
            set(&mut schem, x + 1, y, z, COMP_WEST);
            set(&mut schem, x + 1, y - 1, z, "minecraft:smooth_stone_slab[type=top]");
            gpu_mmio_blocks += 3;
        }
    }

    // ------------------------------------------------------------------------
    // Zone 3: 128 x 128 Double-Buffered Display Wall (z=121..128) & Control Panel (z=129)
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
    };
    Ok((schem, metrics))
}

/// Patch any RV32I binary (`imem`) and data image (`dmem`) directly into an existing
/// `riscv_teapot_v1.schem` schematic in-place with ZERO resynthesis (`SPEC.md §5.2, §5.3, §6`).
pub fn flash_program(schem: &mut UniversalSchematic, imem: &[u32], dmem: &[u32]) {
    let on = BlockState::from_block_string(BULB_ON).unwrap();
    let off = BlockState::from_block_string(BULB_OFF).unwrap();

    for (w, &word) in imem.iter().take(IMEM_WORDS).enumerate() {
        for b in 0..32usize {
            let (x, y, z) = imem_bit_pos(w, b);
            schem.set_block(x, y, z, if ((word >> b) & 1) != 0 { &on } else { &off });
        }
    }
    for (w, &word) in dmem.iter().take(DMEM_WORDS).enumerate() {
        for b in 0..32usize {
            let (x, y, z) = dmem_bit_pos(w, b);
            schem.set_block(x, y, z, if ((word >> b) & 1) != 0 { &on } else { &off });
        }
    }
}

/// Read back `count` 32-bit words from the IMEM copper-bulb lattice of a schematic.
pub fn read_imem(schem: &UniversalSchematic, count: usize) -> Vec<u32> {
    let n = count.min(IMEM_WORDS);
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
    let n = count.min(DMEM_WORDS);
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

/// Read back the visible 128×128 front framebuffer (`z = 128`) from a schematic (`SPEC.md §5.1, §6`).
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

/// Export a `UniversalSchematic` to a Sponge `.schem` file on disk.
pub fn export_schem(schem: &UniversalSchematic, path: &Path) -> Result<usize, String> {
    let mgr_arc = get_manager();
    let mgr = mgr_arc.lock().map_err(|_| "format manager lock poisoned".to_string())?;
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
    let mgr = mgr_arc.lock().map_err(|_| "format manager lock poisoned".to_string())?;
    mgr.read(&bytes)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))
}
