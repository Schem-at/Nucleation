//! Fixed physical 32-bit RV32I processor board assembly and ROM patching.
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
    B_CTRL, B_PC_EX, B_PC_EX_P4, B_PC_IF, B_RD, B_RS1, B_RS2, B_STOP, B_VALID, CLK_LEVER,
    HALT_LAMP, ISSUE_WIDTH,
};
#[allow(unused_imports)]
pub use datapath::{ram_storage_bit, reg_storage_bit, DISP_ORIGIN};

/// Default on-board oscillator period in game ticks (multiple of 4).
/// Verified on the v6 3D-stacked RV32IM board (`BoardRouter` 15-block spacing, 3D-stacked `Mul32`,
/// wave-equalized clock tree) across all built-in benchmarks and live 64×64 Mandelbrot.
pub const PERIOD: u64 = 420;

/// Assemble the fixed, program-independent 32-bit RV32I processor board,
/// returning the [`Board`] with full [`TimingBudget`] and [`BoardPlanner`] metadata.
pub fn build_with_report(period: Option<u64>) -> WiringResult<Board> {
    let mut b = Board::new();
    let dp = datapath::build_datapath(&mut b)?;
    control::build_control(&mut b, &dp, period)?;
    Ok(b)
}

/// Assemble the fixed, program-independent 32-bit RV32I processor board.
/// Pass `Some(period)` for the free-running on-board oscillator (halting automatically on `ECALL`/`EBREAK`),
/// or `None` to expose the external `clk` lever at `CLK_LEVER`.
pub fn build(period: Option<u64>) -> WiringResult<Tile> {
    Ok(build_with_report(period)?.0)
}

/// Patch ONLY the 256×32 instruction ROM cells of an already-assembled board.
/// Returns the number of modified ROM cells.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_rv32i_board() {
        let mut b = build_with_report(Some(PERIOD)).expect("RV32I board failed to build");
        let (lo, hi) = b.0.build.bounds();
        let dx = hi.0 - lo.0 + 1;
        let dy = hi.1 - lo.1 + 1;
        let dz = hi.2 - lo.2 + 1;
        println!(
            "RV32I CPU built: {} blocks | bounds {lo:?}..{hi:?} ({dx}x{dy}x{dz})",
            b.0.build.cells.len()
        );
        println!("{}", b.1.summary());
        let rom = crate::isa::assemble(crate::programs::PROGRAMS[0].1).unwrap();
        let patched = install(&mut b.0, &rom).unwrap();
        println!("Patched selftest ({} words): {patched} ROM cells changed", rom.len());
        assert!(patched > 0);
    }

    #[test]
    fn check_routing_crosstalk() {
        use nucleation_hdl::pla::DUST;
        use std::collections::BTreeSet;
        let chip = build(Some(PERIOD)).expect("RV32I board failed to build");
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
            // Horizontal dust-to-dust (different labels OR unlabeled `<tile>` dust):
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
            // Diagonal upward dust-to-dust (from (x,y,z) up to (x+dx, y+1, z+dz)) when (x, y+1, z) is not opaque:
            if !is_opaque(cells.get(&(x, y + 1, z))) {
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let q = (x + dx, y + 1, z + dz);
                    if cells.get(&q).map(String::as_str) == Some(DUST) {
                        let lbl_b = labels.get(&q).map(String::as_str).unwrap_or("<tile>");
                        if lbl_a != lbl_b {
                            issues.insert(("DIAG_UP".into(), format!("{lbl_a} @ {x},{y},{z}"), format!("{lbl_b} @ {},{},{}", q.0, q.1, q.2)));
                        }
                    }
                }
            }
        }
        // Group by net pair so output is concise:
        let mut pairs: BTreeSet<(String, String, String)> = BTreeSet::new();
        for (kind, a, b) in &issues {
            let na = a.split(" @ ").next().unwrap();
            let nb = b.split(" @ ").next().unwrap();
            pairs.insert((kind.clone(), na.to_string(), nb.to_string()));
        }
        // Exclude the intentional direct dust taps:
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
                    && (b.starts_with("disp.wdata_") || b == "disp.ctrl_clk" || b == "disp.ctrl_we_lo"))
        });
        println!("Unexpected crosstalk net pairs: {}", pairs.len());
        for (kind, na, nb) in &pairs {
            let sample = issues.iter().find(|(k, a, b)| k == kind && a.starts_with(&format!("{na} @")) && b.starts_with(&format!("{nb} @"))).unwrap();
            println!("  [{kind:7}] {}  -->  {}", sample.1, sample.2);
        }
        assert!(pairs.is_empty(), "found {} crosstalk net pairs", pairs.len());
    }
}
