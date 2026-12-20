#![cfg(feature = "gpu")]

use mc_tick::{
    intern_companions, register_all, Bounds, Pos, Simulation, StateId,
};
use mc_tick_jit::{Circuit, Clocked, Gpu, GpuClocked, WgslMode};

fn build_sim(cells: &[(Pos, &str)]) -> Simulation {
    let mut min = Pos::new(i32::MAX, i32::MAX, i32::MAX);
    let mut max = Pos::new(i32::MIN, i32::MIN, i32::MIN);
    for &(p, _) in cells {
        min.x = min.x.min(p.x);
        min.y = min.y.min(p.y);
        min.z = min.z.min(p.z);
        max.x = max.x.max(p.x);
        max.y = max.y.max(p.y);
        max.z = max.z.max(p.z);
    }
    let bounds = Bounds::new(
        Pos::new(min.x - 2, min.y - 2, min.z - 2),
        Pos::new(max.x + 2, max.y + 2, max.z + 2),
    );
    let mut sim = Simulation::new(bounds);
    let mut placed: Vec<(Pos, StateId)> = Vec::new();
    for &(p, desc) in cells {
        let id = sim.registry_mut().intern(desc).expect("intern");
        placed.push((p, id));
    }
    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
    }
    for (p, id) in placed {
        sim.place_block(p, id);
    }
    sim.run_until_quiescent(100);
    sim
}

#[test]
fn gpu_digital_bitsliced_matches_cpu_bit_for_bit() {
    // 4-bit NOR/NOT/OR network (pure digital {0, 15})
    let mut cells: Vec<(Pos, &str)> = Vec::new();
    for x in 0..=8 {
        for z in 0..=5 {
            cells.push((Pos::new(x, 0, z), "minecraft:smooth_stone"));
        }
    }
    let inputs = vec![
        Pos::new(0, 1, 0),
        Pos::new(2, 1, 0),
        Pos::new(4, 1, 0),
        Pos::new(6, 1, 0),
    ];
    for &p in &inputs {
        cells.push((p, "minecraft:lever[face=floor,facing=south,powered=false]"));
        cells.push((
            Pos::new(p.x, 1, 1),
            "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]",
        ));
    }
    // Pair 0: NOR(in0, in1) via dust bridge -> block -> wall torch -> lamp
    cells.push((Pos::new(0, 1, 2), "minecraft:redstone_wire"));
    cells.push((Pos::new(1, 1, 2), "minecraft:redstone_wire"));
    cells.push((Pos::new(2, 1, 2), "minecraft:redstone_wire"));
    cells.push((Pos::new(1, 1, 3), "minecraft:smooth_stone"));
    cells.push((
        Pos::new(1, 1, 4),
        "minecraft:redstone_wall_torch[facing=south,lit=true]",
    ));
    cells.push((Pos::new(1, 1, 5), "minecraft:redstone_lamp[lit=true]"));

    // Pair 1: OR(in2, in3) -> repeater -> lamp
    cells.push((Pos::new(4, 1, 2), "minecraft:redstone_wire"));
    cells.push((Pos::new(5, 1, 2), "minecraft:redstone_wire"));
    cells.push((Pos::new(6, 1, 2), "minecraft:redstone_wire"));
    cells.push((
        Pos::new(5, 1, 3),
        "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]",
    ));
    cells.push((Pos::new(5, 1, 4), "minecraft:redstone_lamp[lit=false]"));

    let probes = vec![Pos::new(1, 1, 5), Pos::new(5, 1, 4)];
    let sim = build_sim(&cells);
    let mut cpu = Circuit::compile(&sim, &inputs, &probes).expect("compile");
    let gpu = Gpu::compile(cpu.clone()).expect("gpu compile");
    assert_eq!(gpu.mode(), WgslMode::DigitalBitSliced128);

    // Exhaustive 16 assignments repeated across > 128 lanes (200 rows to test multi-lane + partial vec4!)
    let mut rows: Vec<Vec<bool>> = Vec::new();
    for i in 0..200usize {
        let m = i % 16;
        rows.push(vec![
            (m & 1) != 0,
            (m & 2) != 0,
            (m & 4) != 0,
            (m & 8) != 0,
        ]);
    }
    let refs: Vec<&[bool]> = rows.iter().map(Vec::as_slice).collect();
    let gpu_out = gpu.eval_batch(&refs).expect("gpu eval");

    for (r, row) in rows.iter().enumerate() {
        let mut cpu_out = vec![0u8; probes.len()];
        cpu.evaluate(row, &mut cpu_out).expect("cpu eval");
        assert_eq!(gpu_out[r], cpu_out, "mismatch at row {r} ({row:?})");
    }
}

#[test]
fn gpu_analog_signal_strengths_match_cpu_bit_for_bit() {
    // Analog circuit with dust attenuation + subtract comparator + compare comparator!
    let mut cells: Vec<(Pos, &str)> = Vec::new();
    for x in 0..=8 {
        for z in 0..=6 {
            cells.push((Pos::new(x, 0, z), "minecraft:smooth_stone"));
        }
    }
    // Main input lever at (2, 1, 0) -> wire (2,1,1) -> wire (2,1,2) (strength 13) -> comparator[subtract] at (2,1,3) -> dust (2,1,4)
    // Side input lever at (6, 1, 3) -> 3 wires (5,1,3), (4,1,3), (3,1,3) (strength 12) -> comparator side!
    cells.push((
        Pos::new(2, 1, 0),
        "minecraft:lever[face=floor,facing=south,powered=false]",
    ));
    cells.push((Pos::new(2, 1, 1), "minecraft:redstone_wire"));
    cells.push((Pos::new(2, 1, 2), "minecraft:redstone_wire"));
    cells.push((
        Pos::new(2, 1, 3),
        "minecraft:comparator[facing=north,mode=subtract,powered=false]",
    ));
    cells.push((Pos::new(2, 1, 4), "minecraft:redstone_wire"));
    cells.push((Pos::new(2, 1, 5), "minecraft:redstone_wire"));

    cells.push((
        Pos::new(6, 1, 3),
        "minecraft:lever[face=floor,facing=west,powered=false]",
    ));
    cells.push((Pos::new(5, 1, 3), "minecraft:redstone_wire"));
    cells.push((Pos::new(4, 1, 3), "minecraft:redstone_wire"));
    cells.push((Pos::new(3, 1, 3), "minecraft:redstone_wire"));

    let inputs = vec![Pos::new(2, 1, 0), Pos::new(6, 1, 3)];
    let probes = vec![Pos::new(2, 1, 2), Pos::new(2, 1, 4), Pos::new(2, 1, 5)];
    let sim = build_sim(&cells);
    let mut cpu = Circuit::compile(&sim, &inputs, &probes).expect("compile");
    assert!(!cpu.is_pure_digital(), "expected analog circuit");
    let gpu = Gpu::compile(cpu.clone()).expect("gpu compile");
    assert_eq!(gpu.mode(), WgslMode::AnalogSwar16x8);

    // Repeat across 40 rows (> 16 to test multi-lane + partial vec4 SWAR packing!)
    let mut rows = Vec::new();
    for i in 0..40usize {
        rows.push(vec![(i & 1) != 0, (i & 2) != 0]);
    }
    let refs: Vec<&[bool]> = rows.iter().map(Vec::as_slice).collect();
    let gpu_out = gpu.eval_batch(&refs).expect("gpu eval");

    for (r, row) in rows.iter().enumerate() {
        let mut cpu_out = vec![0u8; probes.len()];
        cpu.evaluate(row, &mut cpu_out).expect("cpu eval");
        assert_eq!(gpu_out[r], cpu_out, "analog mismatch at row {r} ({row:?})");
    }
    // Verify non-trivial analog strength (14 - 12 = 2, or attenuated 13 - 12 = 1) actually appeared!
    assert!(
        gpu_out.iter().flatten().any(|&v| v > 0 && v < 15),
        "expected intermediate analog strengths in {gpu_out:?}"
    );
}

#[test]
fn gpu_clocked_parallel_rollouts_match_cpu_clocked_bit_for_bit() {
    // Master-slave repeater-lock D-latch: captures `d` when clock goes high, holds when clock is low!
    // Data lane x=0: lever d (0,1,0) -> rep1 (0,1,1) -> locked rep2 (0,1,2) -> dust q (0,1,3)
    // Lock at (1,1,2) facing=east <- torch (2,1,2) on stone (2,1,1) <- clk lever at (2,1,0) via wire
    let mut cells: Vec<(Pos, &str)> = Vec::new();
    for x in 0..=3 {
        for z in 0..=4 {
            cells.push((Pos::new(x, 0, z), "minecraft:smooth_stone"));
        }
    }
    cells.push((
        Pos::new(0, 1, 0),
        "minecraft:lever[face=floor,facing=south,powered=false]",
    ));
    cells.push((
        Pos::new(0, 1, 1),
        "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]",
    ));
    cells.push((
        Pos::new(0, 1, 2),
        "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]",
    ));
    cells.push((Pos::new(0, 1, 3), "minecraft:redstone_wire"));

    cells.push((
        Pos::new(1, 1, 2),
        "minecraft:repeater[facing=east,delay=1,locked=false,powered=false]",
    ));
    cells.push((Pos::new(2, 1, 1), "minecraft:smooth_stone"));
    cells.push((
        Pos::new(2, 1, 2),
        "minecraft:redstone_wall_torch[facing=south,lit=true]",
    ));
    cells.push((
        Pos::new(3, 1, 1),
        "minecraft:lever[face=floor,facing=west,powered=false]",
    ));

    let data_pins = vec![Pos::new(0, 1, 0)];
    let clock = Pos::new(3, 1, 1);
    let probes = vec![Pos::new(0, 1, 3)];
    let sim = build_sim(&cells);

    let mut cpu = Clocked::compile(&sim, &data_pins, clock, &probes).expect("cpu clocked");
    let gpu = GpuClocked::compile(&sim, &data_pins, clock, &probes).expect("gpu clocked");

    // Run 150 distinct 8-cycle sequences in parallel on GPU (> 128 to test multi-lane vec4 bit-slicing!)
    let mut sequences: Vec<Vec<Vec<bool>>> = Vec::new();
    for s in 0..150usize {
        let mut seq = Vec::new();
        for t in 0..8usize {
            let bit = ((s >> (t % 6)) ^ t) & 1 != 0;
            seq.push(vec![bit]);
        }
        sequences.push(seq);
    }

    let gpu_res = gpu.run_parallel_cycles(&sequences).expect("gpu clocked run");
    for (s, seq) in sequences.iter().enumerate() {
        cpu.reset();
        for (t, row) in seq.iter().enumerate() {
            let mut out = vec![0u8; probes.len()];
            cpu.cycle(row, &mut out).expect("cpu cycle");
            assert_eq!(
                gpu_res[s][t], out,
                "clocked mismatch at seq={s} cycle={t}"
            );
        }
    }
}
