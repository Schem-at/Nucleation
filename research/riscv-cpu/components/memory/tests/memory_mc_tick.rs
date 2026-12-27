mod drc;
use astra_memory::*;
use mc_tick::{intern_companions, register_all, Bounds, Pos, Simulation as TickEngine};
use mc_tick_jit::{NativeTickGraph as JitSim, TickGraph};
fn p((x, y, z): Point) -> Pos {
    Pos::new(x, y, z)
}
fn world(t: &BuiltTile) -> TickEngine {
    eprintln!("{} {:?} {} blocks", t.name, t.dims, t.blocks.len());
    let mut s = TickEngine::new(Bounds::new(p((0, 0, 0)), p(t.dims)));
    let mut states = std::collections::HashMap::new();
    for (&k, v) in &t.blocks {
        let id = *states
            .entry(v)
            .or_insert_with(|| s.registry_mut().intern(v).unwrap());
        s.world_mut().set(p(k), id);
    }
    intern_companions(s.registry_mut());
    let mut table = std::mem::take(s.behaviours_mut());
    register_all(s.registry_mut(), &mut table);
    *s.behaviours_mut() = table;
    s.discard_recording();
    s.settle();
    s.run_until_quiescent(500);
    assert!(s.is_quiescent());
    s
}
fn probe(s: &TickEngine, k: Point) -> &str {
    s.registry().descriptor(s.world().get(p(k))).unwrap()
}
struct Bench<'a> {
    t: &'a BuiltTile,
    mc: TickEngine,
    jit: JitSim,
    drive: std::collections::BTreeMap<String, u32>,
}
impl<'a> Bench<'a> {
    fn new(t: &'a BuiltTile, lazy: bool) -> Self {
        drc::check(t, t.name.starts_with("imem"));
        let mc = world(t);
        eprintln!("settled");
        let tg = TickGraph::compile(&mc).unwrap();
        eprintln!("{} nodes", tg.node_count());
        let budget = if lazy {
            mc_tick_jit::NATIVE_JIT_NODE_THRESHOLD
        } else {
            usize::MAX
        };
        let nodes = tg.node_count();
        let jit = JitSim::compile(tg, budget).unwrap();
        assert_eq!(jit.node_count(), nodes);
        assert_eq!(jit.jit_node_count(), nodes.min(budget));
        eprintln!(
            "{} jit nodes, {} ms",
            jit.jit_node_count(),
            jit.compile_ms()
        );
        Self {
            t,
            mc,
            jit,
            drive: Default::default(),
        }
    }
    fn set(&mut self, name: &str, value: u32) {
        let diff = self.drive.insert(name.into(), value).unwrap_or(0) ^ value;
        for (i, &o) in self.t.inputs[name].iter().enumerate() {
            if diff >> i & 1 != 0 {
                self.mc.use_block(p(o));
                self.jit.use_block(p(o)).unwrap();
            }
        }
    }
    fn step(&mut self) {
        self.mc.step();
        self.jit.step();
    }
    fn sample(&self) -> u32 {
        let mut v = 0u32;
        for (i, &o) in self.t.outputs["rdata"].iter().enumerate() {
            let power = self.jit.read_pos(p(o)).unwrap();
            assert!(power == 0 || power == 15);
            assert_eq!(
                probe(&self.mc, o).contains("powered=true"),
                power == 15,
                "bit {i}, tick {}, {:?}",
                self.jit.tick_count(),
                self.drive
            );
            if power == 15 {
                v |= 1 << i;
            }
        }
        v
    }
    fn wait(&mut self, n: u32, before: u32, after: u32) {
        for i in 1..=n {
            self.step();
            let got = self.sample();
            let want = if i == n { after } else { before };
            assert_eq!(
                got, want,
                "tick {i}/{n}, inputs {:?}, expected {want:08x} got {got:08x}, final {after:08x}",
                self.drive
            );
        }
    }
    fn read(&mut self, a: usize, want: u32) {
        let old = self.sample();
        self.set("addr", a as u32);
        self.wait(self.t.latency_gt, old, want);
        self.wait(8, want, want);
    }
    // Exercise several address changes in flight. No dead ticks are
    // permitted between the delayed output words.
    fn burst(&mut self, data: &[u32]) {
        let old = self.sample();
        let cycle = 8usize;
        let latency = self.t.latency_gt as usize;
        let word = |k: usize| (k * 997 + 1) % data.len();
        for tick in 0..latency + cycle * 64 {
            if tick % cycle == 0 && tick / cycle < 64 {
                self.set("addr", word(tick / cycle) as u32);
            }
            self.step();
            let expected = if tick + 1 < latency {
                old
            } else {
                data[word(((tick + 1 - latency) / cycle).min(63))]
            };
            assert_eq!(self.sample(), expected, "burst tick {tick}");
        }
    }

    fn store(&mut self, data: &mut [u32], a: usize, v: u32, mask: u32) {
        self.read(a, data[a]);
        self.set("wdata", v);
        self.set("we_mask", mask);
        self.set("we", 1);
        let old = data[a];
        self.wait(8, old, old);
        self.set("clk", 1);
        for b in 0..4 {
            if mask >> b & 1 != 0 {
                let m = 0xff << (b * 8);
                data[a] = (data[a] & !m) | (v & m);
            }
        }
        self.wait(8, old, old);
        self.set("clk", 0);
        self.wait(self.t.latency_gt - 6, old, data[a]);
        self.wait(8, data[a], data[a]);
    }
}
#[test]
fn reflash_same_rom() {
    let mut t = build_imem(66);
    let mut data = image(66);
    data[0] = 0;
    data[1] = u32::MAX;
    for pass in 0..2 {
        flash_imem(&mut t.blocks, &data);
        let mut b = Bench::new(&t, false);
        b.burst(&data);
        for a in [0, 1, 63, 64, 65, 0, 64, 1] {
            b.read(a, data.get(a).copied().unwrap_or(0));
        }
        if pass == 0 {
            data.truncate(65);
            for v in &mut data {
                *v = !*v;
            }
        }
    }
}

#[test]
fn schematic_demos() {
    for (bytes, mut t, values) in [
        (
            include_bytes!("../imem_demo.schem").as_slice(),
            build_imem(8),
            [0x02a00093, 0x00102023, 0x00002103, 0x0000006f],
        ),
        (
            include_bytes!("../dmem_demo.schem").as_slice(),
            build_dmem(8),
            [0x12345678, 0x87654321, 0xaa55aa55, 0x80000001],
        ),
    ] {
        let s = nucleation::formats::schematic::from_schematic(bytes).unwrap();
        assert_eq!(s.get_tight_dimensions(), t.dims);
        t.blocks.clear();
        let (w, h, d) = t.dims;
        for x in 0..w {
            for y in 0..h {
                for z in 0..d {
                    if let Some(block) = s.get_block(x, y, z) {
                        if block.get_name() != "minecraft:air" {
                            t.blocks.insert((x, y, z), block.to_string());
                        }
                    }
                }
            }
        }
        let mut b = Bench::new(&t, false);
        for (a, v) in values.into_iter().enumerate() {
            b.read(a, v);
        }
        b.read(7, 0);
    }
}

fn image(n: usize) -> Vec<u32> {
    (0..n as u32)
        .map(|i| (i.wrapping_mul(0x532fc7bd) ^ 0xa5c39678).rotate_left(i % 32))
        .collect()
}
#[test]
fn compact_masks_and_write_inhibit() {
    for ram in [false, true] {
        let n = 8;
        let mut t = if ram { build_dmem(n) } else { build_imem(n) };
        let mut data = image(n);
        (if ram { flash_dmem } else { flash_imem })(&mut t.blocks, &data);
        let mut bench = Bench::new(&t, false);
        bench.burst(&data);
        for a in [0, 1, 2, 3, 7, 0, 5, 4, 6] {
            bench.read(a, data[a]);
        }
        if ram {
            bench.store(&mut data, 0, !0, 15);
            bench.store(&mut data, 1, 0x12345678, 15);
            bench.store(&mut data, 2, 0xeca86420, 12);
            bench.store(&mut data, 7, 0x33882211, 2);
            bench.store(&mut data, 1, 0, 0);
            for mask in 1..=15 {
                bench.store(&mut data, 4, 0x2010a543u32.wrapping_mul(mask), mask);
            }
            bench.set("we", 0);
            bench.set("wdata", !data[4]);
            bench.wait(8, data[4], data[4]);
            bench.set("clk", 1);
            bench.wait(8, data[4], data[4]);
            bench.set("clk", 0);
            bench.wait(t.latency_gt, data[4], data[4]);
            for (a, &v) in data.iter().enumerate() {
                bench.read(a, v);
            }
        }
    }
}
#[test]
fn partial_bank_boundaries() {
    let n = 130;
    let mut t = build_dmem(n);
    let mut data = image(n);
    flash_dmem(&mut t.blocks, &data);
    let mut bench = Bench::new(&t, false);
    bench.burst(&data);
    for a in [0, 1, 63, 64, 65, 129, 128, 0] {
        bench.read(a, data[a]);
    }
    bench.store(&mut data, 64, 0xdeadbeef, 15);
    bench.store(&mut data, 129, 0x132577aa, 3);
    bench.read(130, 0);
    bench.read(2047, 0);
    for a in [129, 128, 65, 64, 63, 0] {
        bench.read(a, data[a]);
    }
}
#[test]
fn full_banks_every_address() {
    for ram in [false, true] {
        let n = DEFAULT_WORDS;
        let mut t = if ram { build_dmem(n) } else { build_imem(n) };
        if !ram {
            let blank = t.blocks.len();
            flash_imem(&mut t.blocks, &vec![u32::MAX; n]);
            assert_eq!(t.blocks.len(), blank + 48 * n);
            drc::check(&t, false);
            eprintln!("ROM blank {blank} fully populated {}", t.blocks.len());
        }
        let mut data = image(n);
        let start = std::time::Instant::now();
        (if ram { flash_dmem } else { flash_imem })(&mut t.blocks, &data);
        eprintln!("reflash {:?}", start.elapsed());
        let mut bench = Bench::new(&t, true);
        bench.burst(&data);
        for a in [0, 1, 63, 64, 65, 129, 128, 1023, 1024, 2047, 0] {
            bench.read(a, data[a]);
        }
        if ram {
            bench.store(&mut data, 2047, 0x12345678, 15);
            bench.store(&mut data, 1024, 0xf7a1c6b3, 3);
            bench.store(&mut data, 0, 0xbeef2341, 8);
            bench.store(&mut data, 64, 0xdeadbeef, 15);
            // Cross all 64 row selects and all 32 columns before scanning
            // every address, including those which must remain unchanged.
            for r in 0..64 {
                let a = 512 * (r / 16) + 16 * ((r * 13) % 32) + r % 16;
                let next = !data[a];
                bench.store(&mut data, a, next, 15);
            }
        }
        for (a, &v) in data.iter().enumerate() {
            bench.read(a, v);
        }
    }
}

#[test]
fn teapot_fast_capacity() {
    let mut t = build_dmem(1502);
    let mut data = image(1502);
    flash_dmem(&mut t.blocks, &data);
    let mut bench = Bench::new(&t, true);
    bench.burst(&data);
    bench.store(&mut data, 1501, 0x7f80_0142, 15);
    bench.store(&mut data, 1500, 0xc0de_3355, 12);
    for a in [0, 1024, 1499, 1500, 1501, 1502, 1535, 2047] {
        bench.read(a, data.get(a).copied().unwrap_or_default());
    }
}

#[test]
fn teapot_live_images() {
    for (mut tile, hex) in [
        (
            build_imem(512),
            include_str!("../../../firmware/roms/teapot_live.imem.hex"),
        ),
        (
            build_dmem(256),
            include_str!("../../../firmware/roms/teapot_live.dmem.hex"),
        ),
    ] {
        let ram = tile.name.starts_with("dmem");
        let n = if ram { 256 } else { 512 };
        let mut data: Vec<_> = hex
            .lines()
            .map(|s| u32::from_str_radix(s, 16).unwrap())
            .collect();
        let flash = if ram { flash_dmem } else { flash_imem };
        flash(&mut tile.blocks, &vec![!0; n]);
        drc::check(&tile, false);
        flash(&mut tile.blocks, &data);
        data.resize(n, 0);
        let mut bench = Bench::new(&tile, true);
        bench.burst(&data);
        for (a, &v) in data.iter().enumerate() {
            bench.read(a, v);
        }
        for a in [n, 512, 1024, 2047] {
            bench.read(a, 0);
        }
        if ram {
            for (a, mask) in [(15, 1), (16, 3), (127, 4), (128, 12), (255, 15)] {
                let value = !data[a];
                bench.store(&mut data, a, value, mask);
            }
            for (a, &v) in data.iter().enumerate() {
                bench.read(a, v);
            }
        }
    }
}
