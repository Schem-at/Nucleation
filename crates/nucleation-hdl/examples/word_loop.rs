//! Extract storage from the programmable CPU's BLIF, connect a procedural
//! ALU, and drive the resulting loop at a fixed period. The testbench
//! supplies addresses and operation controls. It never drives a data bit.
//!
//! Run with `cargo run -p nucleation-hdl --release --features mc-tick
//! --example word_loop -- 8 96`. Try 16 104 for the wider version.
#[allow(dead_code)]
#[path = "datapath/isa.rs"]
mod isa;

use nucleation_hdl::{
    verify::{simulate, Sim},
    Alu, Memory, Tile,
};

fn set(tile: &Tile, sim: &mut Sim, name: &str, value: usize) {
    for (i, &(x, y, z)) in tile.inputs[name].iter().enumerate() {
        if sim.powered(x, y, z).unwrap() != (value >> i & 1 != 0) {
            sim.use_block(x, y, z);
        }
    }
}

fn word(tile: &Tile, sim: &Sim, name: &str) -> usize {
    tile.outputs[name]
        .iter()
        .rev()
        .fold(0, |v, &(x, y, z)| 2 * v + usize::from(sim.on(x, y, z)))
}

fn run(width: usize, period: u64) -> Result<(), String> {
    let high = 28;
    if !(8..=16).contains(&width) || period <= high {
        return Err("expected a width from 8 through 16 and a period above 28 game ticks".into());
    }
    let banks = Memory::infer(&isa::blif(width, None)).map_err(|e| e.to_string())?;
    let [bank] = banks.as_slice() else {
        return Err("expected a single register file".into());
    };
    let alu = Alu::new()
        .word_width(bank.word_width)
        .build()
        .map_err(|e| e.to_string())?;
    let unit = bank
        .builder()
        .build_with(alu, &["a", "b"], "y")
        .map_err(|e| e.to_string())?;
    let tile = unit.tile().map_err(|e| e.to_string())?;
    let mut sim = simulate(&tile.build, 10_000)?;
    sim.sim.discard_recording();
    let ((x, y, z), (u, v, w)) = tile.build.bounds();
    println!(
        "{} × {} register file and ALU, {} blocks in {} × {} × {}",
        bank.depth,
        width,
        tile.build.cells.len(),
        u - x + 1,
        v - y + 1,
        w - z + 1
    );
    let mask = (1 << width) - 1;
    let mut regs = [0usize; 4];
    let mut seed = 124840291u64;
    // Each operation is (left, right, destination, control mask). Create
    // all ones from zero with XNOR. Subtracting it from zero gives one.
    // Two doublings and an increment give five. Accumulate four times.
    let program = [
        (0, 0, 3, 3),
        (0, 3, 1, 1),
        (1, 1, 2, 0),
        (2, 2, 2, 0),
        (2, 1, 2, 0),
        (0, 2, 3, 0),
        (3, 2, 3, 0),
        (3, 2, 3, 0),
        (3, 2, 3, 0),
        (3, 0, 3, 0),
    ];
    let stress = (0..164).map(|_| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let lane = |n: u32| ((seed >> n) & 3) as usize;
        (lane(9), lane(16), lane(23), ((seed >> 35) & 7) as usize)
    });
    set(&tile, &mut sim, "enable", 1);
    for (i, (a, b, d, op)) in program.into_iter().chain(stress).enumerate() {
        for (name, value) in [
            ("read_addr0", a),
            ("read_addr1", b),
            ("write_addr", d),
            ("op_sub", op & 1),
            ("op_logic", op >> 1 & 1),
            ("op_copy", op >> 2 & 1),
        ] {
            set(&tile, &mut sim, name, value);
        }
        sim.run_gt(period - high);
        let left = if op & 4 != 0 { 0 } else { regs[a] };
        let right = if op & 1 != 0 {
            !regs[b] & mask
        } else {
            regs[b]
        };
        let result = if op & 2 != 0 {
            left ^ right
        } else {
            (left + right + (op & 1)) & mask
        };
        let observed = ["q0", "q1", "op_y"].map(|name| word(&tile, &sim, name));
        let expected = [regs[a], regs[b], result];
        if observed != expected {
            return Err(format!("cycle {i} expected {expected:?}, got {observed:?}"));
        }
        if (5..9).contains(&i) {
            println!("accumulator {}", observed[2]);
        }
        set(&tile, &mut sim, "clk", 1);
        sim.run_gt(high);
        set(&tile, &mut sim, "clk", 0);
        regs[d] = result;
    }
    // Include registers which no later transaction happened to read.
    set(&tile, &mut sim, "enable", 0);
    for (i, &value) in regs.iter().enumerate() {
        for port in ["read_addr0", "read_addr1"] {
            set(&tile, &mut sim, port, i);
        }
        if !sim.settle(1000) || ["q0", "q1"].iter().any(|n| word(&tile, &sim, n) != value) {
            return Err(format!("final word {i} should hold {value}"));
        }
    }
    println!("174 transactions at {period} game ticks per cycle passed");
    Ok(())
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let width = args
        .next()
        .unwrap_or_else(|| "8".into())
        .parse()
        .map_err(|_| "invalid width")?;
    let period = args
        .next()
        .unwrap_or_else(|| "104".into())
        .parse()
        .map_err(|_| "invalid period")?;
    run(width, period)
}

#[test]
fn both_bus_widths_at_fixed_periods() {
    run(8, 88).unwrap();
    run(16, 94).unwrap();
}
