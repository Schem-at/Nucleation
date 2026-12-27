use astra_decoder::{build_imm_gen, build_rv32i_decoder, BuiltTile, Point};
use mc_tick::{embed::SimulationBuilder, Bounds, Pos, Simulation as TickEngine};
use mc_tick_jit::{NativeTickGraph as JitSim, TickGraph};

fn pos((x, y, z): Point) -> Pos {
    Pos::new(x, y, z)
}
fn lever((x, y, z): Point) -> Pos {
    Pos::new(x, y, z - 1)
}

fn load(tile: &BuiltTile) -> (TickEngine, JitSim) {
    let (x, y, z) = tile.dims;
    let mut builder = SimulationBuilder::new(Bounds::new(
        Pos::new(-3, -2, -2),
        Pos::new(x + 2, y + 2, z + 2),
    ));
    for (&p, s) in &tile.blocks {
        builder.set_block(pos(p), s);
    }
    for &p in &tile.inputs["instr"] {
        let l = lever(p);
        builder.set_block(Pos::new(l.x, l.y - 1, l.z), "minecraft:stone");
        builder.set_block(l, "minecraft:lever[face=floor,facing=east,powered=false]");
    }
    let mut sim = builder.build().unwrap();
    sim.settle();
    sim.run_until_quiescent(100);
    assert!(sim.is_quiescent());
    sim.discard_recording();
    let graph = TickGraph::compile(&sim).unwrap();
    let jit = JitSim::compile(graph, usize::MAX).unwrap();
    assert_eq!(jit.jit_node_count(), jit.node_count());
    assert!(jit.code_bytes() > 0);
    (sim, jit)
}

fn vectors() -> Vec<u32> {
    // Keep both polarities and rd=0 on every applicable instruction. Shift
    // counts are unsigned and the high seven bits encode the operation.
    let mut words = vec![0, 0x0000_0073, 0x0010_0073, 0x0ff0_000f, 0x8ff0_000f];
    for rd in [0, 1, 31] {
        for data in [0x5555_5000, 0xaaaa_a000, 0x8000_0000, 0x7fff_f000] {
            for op in [0x37, 0x17, 0x6f] {
                words.push(data | rd << 7 | op);
            }
        }
        let r = rd << 7 | 17 << 15;
        for v in [0, 1, 0x7ff, 0x800, 0xfff, 0xa55, 0x55a] {
            let i = r | v << 20;
            words.push(i | 0x67);
            for f in [0, 1, 2, 4, 5] {
                words.push(i | f << 12 | 3);
            }
            for f in [0, 2, 3, 4, 6, 7] {
                words.push(i | f << 12 | 0x13);
            }
            let split = (v & 0xfe0) << 20 | (v & 31) << 7 | 11 << 20 | 19 << 15;
            for f in [0, 1, 2] {
                words.push(split | f << 12 | 0x23);
            }
            for f in [0, 1, 4, 5, 6, 7] {
                words.push(split | f << 12 | 0x63);
            }
        }
        for f in 0..8 {
            words.push(r | 21 << 20 | f << 12 | 0x33);
        }
        for f in [0, 5] {
            words.push(r | 0x4150_0033 | f << 12);
        }
        for shift in [0, 1, 16, 31] {
            for op in [0x1013, 0x5013, 0x4000_5013] {
                words.push(r | shift << 20 | op);
            }
        }
    }
    // Sweep every primary opcode, reserved fields, single-bit perturbations
    // of ECALL, walking ones/zeros and isolated bits of each immediate format.
    for op in 0..128 {
        words.push(0x0053_0f80 | op);
    }
    for op in [3, 0x13, 0x23, 0x33, 0x63, 0x67] {
        for f in 0..8 {
            words.push(0xfe00_0080 | f << 12 | op);
        }
    }
    for b in 0..32 {
        words.extend([1 << b, !(1 << b), 0x73 ^ (1 << b)]);
        if b >= 7 {
            for op in [0x13, 0x23, 0x63, 0x37, 0x6f] {
                words.push(1 << b | op);
                words.push((0xffff_ff80 ^ (1 << b)) | op);
            }
        }
    }
    // Exercise the shared funct7 checks with every possible high field,
    // including non-shift OP-IMM words where the same bits are data.
    for high in 0..128 {
        for low in [0x0033, 0x5033, 0x1013, 0x5013, 0x4013] {
            words.push(high << 25 | 0x01fa_8f80 | low);
        }
    }
    // Flip all the data bits as each possible opcode is selected. This
    // exposes a stray format select even if its source was zero above.
    for op in 0..128 {
        words.extend([op, 0xffff_ff80 | op]);
    }
    words
}

fn immediate(w: u32) -> u32 {
    let sext = |v: u32, n: u32| ((v << (32 - n)) as i32 >> (32 - n)) as u32;
    match w & 127 {
        3 | 0x13 | 0x67 => sext(w >> 20, 12),
        0x23 => sext((w >> 20 & 0xfe0) | (w >> 7 & 31), 12),
        0x63 => sext(
            (w >> 19 & 0x1000) | (w << 4 & 0x800) | (w >> 20 & 0x7e0) | (w >> 7 & 30),
            13,
        ),
        0x17 | 0x37 => w & 0xffff_f000,
        0x6f => sext(
            (w >> 11 & 0x100000) | (w & 0xff000) | (w >> 9 & 0x800) | (w >> 20 & 0x7fe),
            21,
        ),
        _ => 0,
    }
}

type Values = std::collections::BTreeMap<&'static str, u32>;
fn controls(w: u32) -> Values {
    let op = w & 127;
    let f = w >> 12 & 7;
    let hi = w >> 25;
    let rd = w >> 7 & 31;
    let reg = op == 0x33 && (hi == 0 || hi == 32 && matches!(f, 0 | 5));
    let imm = op == 0x13 && (!matches!(f, 1 | 5) || hi == 0 || f == 5 && hi == 32);
    let load = op == 3 && matches!(f, 0..=2 | 4 | 5);
    let store = op == 0x23 && f <= 2;
    let branch = op == 0x63 && !matches!(f, 2 | 3);
    let jal = op == 0x6f;
    let jalr = op == 0x67 && f == 0;
    let lui = op == 0x37;
    let pc = op == 0x17 || jal || branch;
    let write = reg || imm || load || jal || jalr || lui || op == 0x17;
    let alu = if reg || imm {
        match (f, hi) {
            (0, 32) if reg => 1,
            (5, 32) => 7,
            _ => [0, 2, 3, 4, 5, 6, 8, 9][f as usize],
        }
    } else {
        0
    };
    Values::from([
        ("rs1_addr", w >> 15 & 31),
        ("rs2_addr", w >> 20 & 31),
        ("rd_addr", rd),
        ("br_op", f),
        ("alu_op", alu),
        ("alu_src_a", pc as u32),
        ("alu_src_b", ((write && !reg) || branch || store) as u32),
        ("is_lui", lui as u32),
        ("is_jal", jal as u32),
        ("is_jalr", jalr as u32),
        ("is_branch", branch as u32),
        ("mem_read", load as u32),
        ("mem_write", store as u32),
        ("mem_size", if load || store { f & 3 } else { 0 }),
        ("mem_unsigned", (load && f >= 4) as u32),
        ("rf_we", (write && rd != 0) as u32),
        (
            "wb_sel",
            if lui {
                3
            } else if jal || jalr {
                2
            } else {
                load as u32
            },
        ),
        ("is_halt", matches!(w, 0x73 | 0x100073) as u32),
    ])
}

fn verify(tile: BuiltTile, golden: fn(u32) -> Values) {
    let (mut sim, mut jit) = load(&tile);
    let mut old = 0;
    let mut previous = golden(old);
    assert_eq!(tile.outputs.len(), previous.len());
    let mut seen = Values::new();
    let cases = vectors();
    eprintln!(
        "{}: {} words, {} gt, {} compiled nodes",
        tile.name,
        cases.len(),
        tile.latency_gt,
        jit.node_count()
    );
    // Also exercise vanilla neighbour notifications on the first transitions,
    // before letting mc-tick promote stable geometry to its tick engine.
    sim.set_compiled_tick_suppressed(true);
    for (index, w) in cases.into_iter().enumerate() {
        if index == 10 {
            sim.set_compiled_tick_suppressed(false);
        }
        let expected = golden(w);
        for (&bus, &v) in &expected {
            *seen.entry(bus).or_default() |= v;
        }
        for (bit, &p) in tile.inputs["instr"].iter().enumerate() {
            if (w ^ old) & (1 << bit) != 0 {
                sim.use_block(lever(p));
                jit.use_block(lever(p)).unwrap();
            }
        }
        for tick in 1..=tile.latency_gt {
            sim.step();
            jit.step();
            let truth = if tick == tile.latency_gt {
                &expected
            } else {
                &previous
            };
            for (bus, pins) in &tile.outputs {
                let value = truth[bus.as_str()];
                for (b, &p) in pins.iter().enumerate() {
                    let block = sim.behaviours().get(sim.world().get(pos(p))).unwrap();
                    let power = 15 * ((value >> b) & 1) as u8;
                    let actual = block.redstone_power(sim.world(), pos(p), mc_tick::Dir::South);
                    let native = jit.read_pos(pos(p)).unwrap();
                    assert_eq!(
                        (actual, native),
                        (power, power),
                        "{old:08x}->{w:08x} gt {tick} {bus}[{b}] {p:?}"
                    );
                }
            }
        }
        assert!(
            sim.is_quiescent() && jit.is_quiescent(),
            "pending after {w:08x}"
        );
        previous = expected;
        old = w;
    }
    for (bus, pins) in &tile.outputs {
        assert_eq!(
            seen[bus.as_str()],
            u32::MAX >> (32 - pins.len()),
            "coverage {bus}"
        );
    }
}

#[test]
fn control_pla() {
    verify(build_rv32i_decoder(), controls);
}

#[test]
fn immediate_mux() {
    verify(build_imm_gen(), |w| Values::from([("imm", immediate(w))]));
}
