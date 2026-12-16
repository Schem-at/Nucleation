//! Fixed physical v8 3-stage pipelined RV32IM Carry-Cancel processor + `MmioBarrelDisplay64`
//! board assembly, ROM patching, zero-crosstalk DRC verification, and v7 vs v8 metrics.
#![allow(dead_code)]

use crate::{
    control::{self, PROGRAM_ORIGIN},
    datapath,
    isa::ROM_WORDS,
    wire::{err, Board, WiringResult},
};
use nucleation_hdl::{ControlRom, Tile};

#[allow(unused_imports)]
pub use control::{
    CLK_LEVER, EX_CTRL_EX, EX_PC_EX, EX_PC_P4_EX, EX_RD_EX, EX_RS1_EX, EX_RS2_EX, EX_STOP_EX,
    EX_VALID_EX, EX_WIDTH, HALT_LAMP, RF_CTRL_RF, RF_PC_IF, RF_PC_P4_RF, RF_PC_RF, RF_RD_RF,
    RF_RS1_RF, RF_RS2_RF, RF_VALID_RF, RF_WIDTH, WB_RD, WB_WE, WB_WIDTH,
};
#[allow(unused_imports)]
pub use datapath::{ram_storage_bit, reg_storage_bit, DISP_ORIGIN};

/// Baseline v7 clock period in game ticks (for direct v8 vs v7 Mandelbrot comparison).
pub const V7_PERIOD: u64 = 380;
/// Baseline v7 total blocks (for direct v8 vs v7 footprint comparison).
pub const V7_BLOCKS: usize = 1_351_246;
/// Baseline v7 Mandelbrot 64×64 (`mandelbrot64_ra.bin`) cycle count.
pub const MANDELBROT_CYCLES: u64 = 2_108;

/// Default on-board oscillator period in game ticks (multiple of 4) for the v8
/// 3-stage pipelined (`IF+ID | RF | EX+MEM+WB`) RV32IM Carry-Cancel processor.
pub const PERIOD: u64 = 368;

/// Assemble the fixed, program-independent v8 RV32IM Carry-Cancel processor board,
/// returning the [`Board`] with full [`TimingBudget`] and [`BoardPlanner`] metadata.
pub fn build_with_report(period: Option<u64>) -> WiringResult<Board> {
    let mut b = Board::new();
    let dp = datapath::build_datapath(&mut b)?;
    control::build_control(&mut b, &dp, period)?;
    Ok(b)
}

/// Assemble the fixed, program-independent v8 RV32IM Carry-Cancel processor board.
pub fn build(period: Option<u64>) -> WiringResult<Tile> {
    Ok(build_with_report(period)?.0)
}

/// Patch ONLY the 256×32 instruction ROM cells of an already-assembled board.
pub fn install(chip: &mut Tile, program: &[u32]) -> WiringResult<usize> {
    if program.len() > ROM_WORDS {
        return Err(err(format!(
            "program has {} words, maximum is {ROM_WORDS}",
            program.len()
        )));
    }
    let mut words = [0u64; ROM_WORDS];
    for (i, &w) in program.iter().enumerate() {
        words[i] = u64::from(w);
    }
    let (ox, oy, oz) = PROGRAM_ORIGIN;
    let mut changed = 0;
    for ((x, y, z), state) in ControlRom::image_patch(8, 32, &words, 16)? {
        let p = (ox + x, oy + y, oz + z);
        let cell = chip
            .build
            .cells
            .get_mut(&p)
            .ok_or_else(|| err(format!("missing program ROM cell at {p:?}")))?;
        if cell != state {
            *cell = state.to_owned();
            changed += 1;
        }
    }
    Ok(changed)
}

/// Run the board-wide physical redstone crosstalk DRC check on an assembled v8 board,
/// returning any unexpected horizontal or diagonal crosstalk net pairs.
pub fn find_unexpected_crosstalk(chip: &Tile) -> Vec<String> {
    use nucleation_hdl::pla::DUST;
    use std::collections::BTreeSet;
    let cells = &chip.build.cells;
    let labels = &chip.build.labels;
    let is_opaque = |b: Option<&String>| -> bool {
        match b.map(String::as_str) {
            None => false,
            Some(s) => {
                !s.starts_with("minecraft:glass")
                    && !s.starts_with("minecraft:redstone_wire")
                    && !s.starts_with("minecraft:repeater")
                    && !s.starts_with("minecraft:comparator")
                    && !s.starts_with("minecraft:redstone_torch")
                    && !s.starts_with("minecraft:redstone_wall_torch")
                    && !s.starts_with("minecraft:lever")
                    && !s.contains("slab")
            }
        }
    };
    let mut issues: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (&(x, y, z), lbl_a) in labels {
        if cells.get(&(x, y, z)).map(String::as_str) != Some(DUST) {
            continue;
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let q = (x + dx, y, z + dz);
            if cells.get(&q).map(String::as_str) == Some(DUST) {
                let lbl_b = labels.get(&q).map(String::as_str).unwrap_or("<tile>");
                if lbl_a != lbl_b {
                    let (a, b) = if lbl_a.as_str() < lbl_b {
                        (lbl_a.as_str(), lbl_b)
                    } else {
                        (lbl_b, lbl_a.as_str())
                    };
                    issues.insert((
                        "HORIZ".into(),
                        format!("{a} @ {x},{y},{z}"),
                        format!("{b} @ {},{},{}", q.0, q.1, q.2),
                    ));
                }
            }
        }
        if !is_opaque(cells.get(&(x, y + 1, z))) {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let q = (x + dx, y + 1, z + dz);
                if cells.get(&q).map(String::as_str) == Some(DUST) {
                    let lbl_b = labels.get(&q).map(String::as_str).unwrap_or("<tile>");
                    if lbl_a != lbl_b {
                        issues.insert((
                            "DIAG_UP".into(),
                            format!("{lbl_a} @ {x},{y},{z}"),
                            format!("{lbl_b} @ {},{},{}", q.0, q.1, q.2),
                        ));
                    }
                }
            }
        }
    }
    let mut pairs: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (kind, a, b) in &issues {
        let na = a.split(" @ ").next().unwrap();
        let nb = b.split(" @ ").next().unwrap();
        pairs.insert((kind.clone(), na.to_string(), nb.to_string()));
    }
    // Intentional direct dust taps (tile-internal pins & oscillator halt inhibit):
    let allowed = [
        ("DIAG_UP", "halt_inhibit", "<tile>"),
        ("HORIZ", "<tile>", "clk_file"),
        ("HORIZ", "<tile>", "ram.sign3"),
        ("HORIZ", "ram.ld_s1", "ram.st_ctl_s1"),
        ("HORIZ", "ram.ld_u", "ram.ms_u_b"),
        ("HORIZ", "ram.ld_u", "ram.ms_u_hi"),
    ];
    pairs.retain(|(k, a, b)| {
        !allowed.contains(&(k.as_str(), a.as_str(), b.as_str()))
            && !(k == "HORIZ"
                && a == "<tile>"
                && (b.starts_with("disp.wdata_")
                    || b.starts_with("disp.col_addr_")
                    || b.starts_with("disp.ctrl_")
                    || b.starts_with("inline_imm.")
                    || b.starts_with("fwd_")
                    || b.starts_with("eq_")
                    || b.ends_with(".clk_in")))
    });
    pairs
        .into_iter()
        .map(|(kind, na, nb)| {
            let sample = issues
                .iter()
                .find(|(k, a, b)| {
                    k == &kind
                        && a.starts_with(&format!("{na} @"))
                        && b.starts_with(&format!("{nb} @"))
                })
                .unwrap();
            format!("[{kind:7}] {}  -->  {}", sample.1, sample.2)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_rv32im_v8_board() {
        let mut b = build_with_report(Some(PERIOD)).expect("RV32IM v8 board failed to build");
        let (lo, hi) = b.0.build.bounds();
        let dx = hi.0 - lo.0 + 1;
        let dy = hi.1 - lo.1 + 1;
        let dz = hi.2 - lo.2 + 1;
        let blocks = b.0.build.cells.len();
        let reps = b
            .0
            .build
            .cells
            .values()
            .filter(|v| v.starts_with("minecraft:repeater"))
            .count();
        let v7_mandel_gt = MANDELBROT_CYCLES * V7_PERIOD;
        let v8_mandel_gt = MANDELBROT_CYCLES * PERIOD;
        println!(
            "RV32IM v8 CPU built: {blocks} blocks ({reps} repeaters) | bounds {lo:?}..{hi:?} ({dx}x{dy}x{dz})"
        );
        println!(
            "v8 vs v7: blocks={blocks} vs {V7_BLOCKS} ({:+} blk) | period={PERIOD} gt vs {V7_PERIOD} gt | Mandelbrot 64x64={v8_mandel_gt} gt vs {v7_mandel_gt} gt ({:.2}% faster)",
            blocks as i64 - V7_BLOCKS as i64,
            100.0 * (v7_mandel_gt as f64 - v8_mandel_gt as f64) / (v7_mandel_gt as f64),
        );
        println!("{}", b.1.summary());
        let rom = crate::isa::assemble(crate::programs::PROGRAMS[0].1).unwrap();
        let patched = install(&mut b.0, &rom).unwrap();
        println!("Patched selftest ({} words): {patched} ROM cells changed", rom.len());
        assert!(patched > 0);
    }

    #[test]
    fn check_routing_crosstalk() {
        let chip = build(Some(PERIOD)).expect("RV32IM v8 board failed to build");
        let unexpected = find_unexpected_crosstalk(&chip);
        println!("Unexpected crosstalk net pairs: {}", unexpected.len());
        for line in &unexpected {
            println!("  {line}");
        }
        assert!(
            unexpected.is_empty(),
            "found {} crosstalk net pairs",
            unexpected.len()
        );
    }
}
