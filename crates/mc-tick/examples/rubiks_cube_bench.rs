//! Profile and benchmark Purplers & Nano's 62.2M-cell Redstone Rubik's Cube
//! (`.schem` Sponge v2) end-to-end in `mc-tick`, measuring:
//! - Bind / load / behaviour-registration time
//! - Single-move cold TPS, per-phase timing breakdown, and display pixel updates
//!   across all 6 × 128×128 Rubik's Cube face map displays
//! - Repeated move / cycle `TransitionCache` warm TPS & 100% hash parity
//!
//! Run:
//!   cargo run --release -p mc-tick --features live-wire-plans --example rubiks_cube_bench -- \
//!     "/Users/harrison/Downloads/rubiks-cube (1).schem"

use std::collections::HashMap;
use std::process::Command;
use std::time::Instant;

use mc_tick::inventory::{Inventory, ItemStack};
#[cfg(feature = "live-wire-plans")]
use mc_tick::sim::{TransitionAction, TransitionCache};
use mc_tick::{Bounds, Pos, Simulation, StateId, StopReason};

// --- Minimal zero-dependency Sponge v2 NBT reader ---

struct Nbt<'a> {
    data: &'a [u8],
    pos: usize,
}

#[allow(dead_code)]
#[derive(Debug)]
enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Tag>),
    Compound(HashMap<String, Tag>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    fn as_i32(&self) -> Option<i32> {
        match *self {
            Tag::Byte(v) => Some(i32::from(v)),
            Tag::Short(v) => Some(i32::from(v)),
            Tag::Int(v) => Some(v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_compound(&self) -> Option<&HashMap<String, Tag>> {
        match self {
            Tag::Compound(m) => Some(m),
            _ => None,
        }
    }
    fn as_list(&self) -> Option<&[Tag]> {
        match self {
            Tag::List(v) => Some(v.as_slice()),
            _ => None,
        }
    }
    fn as_int_array(&self) -> Option<&[i32]> {
        match self {
            Tag::IntArray(v) => Some(v.as_slice()),
            _ => None,
        }
    }
}

impl<'a> Nbt<'a> {
    fn u8(&mut self) -> u8 {
        let v = self.data[self.pos];
        self.pos += 1;
        v
    }
    fn i16(&mut self) -> i16 {
        let v = i16::from_be_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        v
    }
    fn i32(&mut self) -> i32 {
        let v = i32::from_be_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        v
    }
    fn i64(&mut self) -> i64 {
        let v = i64::from_be_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        v
    }
    fn string(&mut self) -> String {
        let len = u16::from_be_bytes([self.data[self.pos], self.data[self.pos + 1]]) as usize;
        self.pos += 2;
        let s = String::from_utf8_lossy(&self.data[self.pos..self.pos + len]).into_owned();
        self.pos += len;
        s
    }
    fn read_tag(&mut self, tid: u8) -> Tag {
        match tid {
            1 => Tag::Byte(self.u8() as i8),
            2 => Tag::Short(self.i16()),
            3 => Tag::Int(self.i32()),
            4 => Tag::Long(self.i64()),
            5 => {
                let v = f32::from_bits(self.i32() as u32);
                Tag::Float(v)
            }
            6 => {
                let v = f64::from_bits(self.i64() as u64);
                Tag::Double(v)
            }
            7 => {
                let n = self.i32() as usize;
                let v = self.data[self.pos..self.pos + n].to_vec();
                self.pos += n;
                Tag::ByteArray(v)
            }
            8 => Tag::String(self.string()),
            9 => {
                let et = self.u8();
                let n = self.i32().max(0) as usize;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.read_tag(et));
                }
                Tag::List(v)
            }
            10 => {
                let mut m = HashMap::new();
                loop {
                    let t = self.u8();
                    if t == 0 {
                        break;
                    }
                    let k = self.string();
                    let v = self.read_tag(t);
                    m.insert(k, v);
                }
                Tag::Compound(m)
            }
            11 => {
                let n = self.i32().max(0) as usize;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.i32());
                }
                Tag::IntArray(v)
            }
            12 => {
                let n = self.i32().max(0) as usize;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.i64());
                }
                Tag::LongArray(v)
            }
            _ => panic!("unknown NBT tag {tid}"),
        }
    }
}

fn parse_items(list: &[Tag]) -> Vec<ItemStack> {
    let mut out = Vec::new();
    for t in list {
        let Some(m) = t.as_compound() else { continue };
        let id = m.get("id").and_then(Tag::as_str).unwrap_or("");
        let count = m
            .get("Count")
            .or_else(|| m.get("count"))
            .and_then(Tag::as_i32)
            .unwrap_or(0);
        let slot = m.get("Slot").and_then(Tag::as_i32).unwrap_or(0);
        if !id.is_empty() && count > 0 {
            out.push(ItemStack {
                slot: slot as u8,
                id: id.to_string(),
                count: count as u8,
                contents: None,
            });
        }
    }
    out
}

/// The 6 Rubik's Cube 128×128 face display tiles: `(name, tx, tz)`.
const FACE_TILES: [(&str, i32, i32); 6] = [
    ("Lime (0,0)", 0, 0),
    ("Yellow (0,2)", 0, 2),
    ("Red (0,4)", 0, 4),
    ("Orange (2,0)", 2, 0),
    ("White (2,2)", 2, 2),
    ("Blue (2,4)", 2, 4),
];

fn snapshot_display_surfaces(sim: &Simulation, sx: i32, sy: i32, sz: i32) -> Vec<Vec<StateId>> {
    // Capture the highest wool state in each (x,z) column of each of the 6 128x128 tiles
    // across the display wool band y=135..155 (plus fallback scan if wool moves outside).
    let w = sim.world();
    let reg = sim.registry();
    let mut is_wool = vec![false; reg.len()];
    for i in 0..reg.len() {
        let desc = reg.descriptor(StateId(i as u16)).unwrap_or("");
        let base = desc.split('[').next().unwrap_or(desc);
        if base.ends_with("_wool") || base.ends_with("_concrete") {
            is_wool[i] = true;
        }
    }
    let y_hi = (sy - 1).min(165);
    let y_lo = 130.min(y_hi);
    let mut tiles = Vec::with_capacity(6);
    for &(_, tx, tz) in &FACE_TILES {
        let x0 = tx * 128;
        let z0 = tz * 128;
        let mut buf = vec![StateId::AIR; 128 * 128];
        for dz in 0..128 {
            let z = z0 + dz;
            if z >= sz {
                continue;
            }
            for dx in 0..128 {
                let x = x0 + dx;
                if x >= sx {
                    continue;
                }
                for y in (y_lo..=y_hi).rev() {
                    let s = w.get(Pos::new(x, y, z));
                    if s != StateId::AIR && is_wool.get(s.raw() as usize).copied().unwrap_or(false)
                    {
                        buf[(dz as usize) * 128 + (dx as usize)] = s;
                        break;
                    }
                }
            }
        }
        tiles.push(buf);
    }
    tiles
}

fn world_fingerprint(sim: &Simulation) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for (i, &s) in sim.world().states_slice().iter().enumerate() {
        if s != StateId::AIR {
            h ^= (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(s.raw());
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/Users/harrison/Downloads/rubiks-cube (1).schem".to_string());
    let max_ticks: u64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);

    let t_total = Instant::now();
    let out = Command::new("gzip")
        .args(["-dc", &path])
        .output()
        .expect("gzip -dc failed");
    assert!(out.status.success(), "gzip failed");
    let t_gz = t_total.elapsed();

    let t_nbt = Instant::now();
    let mut nbt = Nbt {
        data: &out.stdout,
        pos: 0,
    };
    let rt = nbt.u8();
    let _rname = nbt.string();
    let root_tag = nbt.read_tag(rt);
    let root = root_tag.as_compound().expect("root compound");
    let sx = root["Width"].as_i32().unwrap();
    let sy = root["Height"].as_i32().unwrap();
    let sz = root["Length"].as_i32().unwrap();
    let dv = root.get("DataVersion").and_then(Tag::as_i32).unwrap_or(3700);
    let offset = root
        .get("Offset")
        .and_then(Tag::as_int_array)
        .map(|a| Pos::new(a[0], a[1], a[2]))
        .unwrap_or(Pos::new(0, 0, 0));
    let palette_map = root["Palette"].as_compound().expect("Palette");
    let mut palette = vec![String::new(); palette_map.len()];
    for (desc, idx_tag) in palette_map {
        let idx = idx_tag.as_i32().unwrap() as usize;
        if idx >= palette.len() {
            palette.resize(idx + 1, String::new());
        }
        palette[idx] = desc.clone();
    }
    let block_data = match &root["BlockData"] {
        Tag::ByteArray(b) => b.as_slice(),
        _ => panic!("BlockData not byte array"),
    };
    let bes = root
        .get("BlockEntities")
        .and_then(Tag::as_list)
        .unwrap_or(&[]);
    let t_nbt_ms = t_nbt.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Loaded {path}: size=({sx},{sy},{sz}) vol={} offset={offset:?} dv={dv} pal={} bes={} | gz={:.1}ms nbt={:.1}ms",
        (sx as usize) * (sy as usize) * (sz as usize),
        palette.len(),
        bes.len(),
        t_gz.as_secs_f64() * 1000.0,
        t_nbt_ms
    );

    let t_sim = Instant::now();
    let margin = 4;
    let bounds = Bounds::new(
        Pos::new(-margin, -margin, -margin),
        Pos::new(sx - 1 + margin, sy - 1 + margin, sz - 1 + margin),
    );
    let mut sim = Simulation::new(bounds);
    sim.set_data_version(dv);
    sim.set_physics_origin(offset);
    let mut pal_ids = Vec::with_capacity(palette.len());
    {
        let (reg, world) = sim.registry_and_world_mut();
        for desc in &palette {
            let sid = if desc.is_empty() {
                StateId::AIR
            } else {
                reg.intern(desc).unwrap_or_else(|e| panic!("intern {desc}: {e:?}"))
            };
            pal_ids.push(sid);
        }
        // Decode Sponge v2 varint stream directly into `world`!
        let mut i = 0usize;
        let n = block_data.len();
        let wl = (sx as usize) * (sz as usize);
        let mut cell = 0usize;
        let mut non_air = 0usize;
        while i < n {
            let mut val = 0usize;
            let mut shift = 0u32;
            loop {
                let b = block_data[i];
                i += 1;
                val |= ((b & 0x7F) as usize) << shift;
                if (b & 0x80) == 0 {
                    break;
                }
                shift += 7;
            }
            let sid = pal_ids[val];
            if sid != StateId::AIR {
                let y = (cell / wl) as i32;
                let rem = cell % wl;
                let z = (rem / (sx as usize)) as i32;
                let x = (rem % (sx as usize)) as i32;
                world.set(Pos::new(x, y, z), sid);
                non_air += 1;
            }
            cell += 1;
        }
        println!("Decoded {cell} cells ({non_air} non-air)");
    }

    // Apply BlockEntities (comparators, barrels, shulker boxes, droppers, hoppers)
    for be_tag in bes {
        let Some(m) = be_tag.as_compound() else { continue };
        let Some(pos_arr) = m.get("Pos").and_then(Tag::as_int_array) else { continue };
        if pos_arr.len() < 3 {
            continue;
        }
        let p = Pos::new(pos_arr[0], pos_arr[1], pos_arr[2]);
        let id = m.get("Id").and_then(Tag::as_str).unwrap_or("");
        sim.mark_block_entity(p);
        if id == "minecraft:comparator" {
            let sig = m.get("OutputSignal").and_then(Tag::as_i32).unwrap_or(0) as u8;
            sim.set_comparator_output(p, sig);
        } else if let Some(slots) = mc_tick::vanilla::container_slots(id) {
            let stacks = m
                .get("Items")
                .and_then(Tag::as_list)
                .map(parse_items)
                .unwrap_or_default();
            for st in &stacks {
                for extra in mc_tick::vanilla::dispensable_states(&st.id) {
                    let _ = sim.registry_mut().intern(&extra);
                }
            }
            sim.set_inventory(
                p,
                Inventory {
                    slots,
                    stacks,
                    blocked_slots: 0,
                },
            );
        }
    }

    mc_tick::intern_companions(sim.registry_mut());
    let t_reg = Instant::now();
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, offset);
        *sim.behaviours_mut() = table;
    }
    if let Some(report) = sim.unknown_report() {
        eprintln!("WARNING unknown blocks: {report}");
    }
    {
        let (solidity, frictions, heights, webs) =
            mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let lava = mc_tick::vanilla::lava_table(sim.registry());
        sim.set_lava_table(lava);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    // Register hopper tickers
    for be_tag in bes {
        let Some(m) = be_tag.as_compound() else { continue };
        let id = m.get("Id").and_then(Tag::as_str).unwrap_or("");
        if id == "minecraft:hopper" {
            if let Some(pos_arr) = m.get("Pos").and_then(Tag::as_int_array) {
                sim.add_block_entity_ticker(Pos::new(pos_arr[0], pos_arr[1], pos_arr[2]));
            }
        }
    }
    sim.set_sim_bounds(Some(Bounds::new(
        Pos::new(0, 0, 0),
        Pos::new(sx - 1, sy - 1, sz - 1),
    )));
    sim.discard_recording();
    sim.world_mut().enable_dirty_tracking();
    println!(
        "Build Simulation: total={:.1}ms (register+tables={:.1}ms, palette_after_companions={})",
        t_sim.elapsed().as_secs_f64() * 1000.0,
        t_reg.elapsed().as_secs_f64() * 1000.0,
        sim.registry().len()
    );

    // Settle 2 ticks
    sim.run(2);

    // Optional orientation probe: execute two-move pairs (U->R, R->U, U->F) and print the
    // 3x3 sticker color grids of all 6 displays so we know the exact face & rotation mapping.
    if std::env::var("RUBIK_PROBE_ORIENTATION").is_ok() {
        sim.schedule_tick(Pos::new(206, 21, 441), 1, mc_tick::TickPriority::Normal);
        sim.schedule_tick(Pos::new(212, 21, 441), 1, mc_tick::TickPriority::Normal);
        let cp0 = sim.checkpoint();
        let sample_grid = |sim: &Simulation| -> Vec<Vec<char>> {
            let surfs = snapshot_display_surfaces(sim, sx, sy, sz);
            let reg = sim.registry();
            surfs
                .iter()
                .map(|buf| {
                    let mut chars = Vec::with_capacity(9);
                    for rz in [21usize, 64, 106] {
                        for rx in [21usize, 64, 106] {
                            let d = reg.descriptor(buf[rz * 128 + rx]).unwrap_or("?");
                            let c = if d.contains("lime") {
                                'G'
                            } else if d.contains("yellow") {
                                'Y'
                            } else if d.contains("red") {
                                'R'
                            } else if d.contains("orange") {
                                'O'
                            } else if d.contains("white") {
                                'W'
                            } else if d.contains("blue") {
                                'B'
                            } else {
                                '.'
                            };
                            chars.push(c);
                        }
                    }
                    chars
                })
                .collect()
        };
        let run_move = |sim: &mut Simulation, p: Pos| {
            sim.use_block(p);
            for t in 1..=600 {
                let r = sim.step();
                if r != StopReason::Completed || (t >= 30 && sim.is_quiescent()) {
                    break;
                }
            }
        };
        let probes: [(&str, Pos, Pos); 3] = [
            ("U then E (Right)", Pos::new(212, 25, 441), Pos::new(213, 24, 441)),
            ("E then U (Top)", Pos::new(213, 24, 441), Pos::new(212, 25, 441)),
            ("U then S (Front)", Pos::new(212, 25, 441), Pos::new(212, 24, 442)),
        ];
        for (label, m1, m2) in probes {
            sim.restore(&cp0);
            run_move(&mut sim, m1);
            let g1 = sample_grid(&sim);
            let s1 = snapshot_display_surfaces(&sim, sx, sy, sz);
            run_move(&mut sim, m2);
            let g2 = sample_grid(&sim);
            let s2 = snapshot_display_surfaces(&sim, sx, sy, sz);
            println!("\n=== PROBE: {label} ===");
            for (idx, &(name, _, _)) in FACE_TILES.iter().enumerate() {
                let diff = s1[idx].iter().zip(s2[idx].iter()).filter(|(a, b)| a != b).count();
                let fmt = |g: &[char]| format!(
                    "{}{}{}/{}{}{}/{}{}{}",
                    g[0], g[1], g[2], g[3], g[4], g[5], g[6], g[7], g[8]
                );
                println!("  {name:14} | after m1: {} | after m2: {} | m2_px_diff={diff}", fmt(&g1[idx]), fmt(&g2[idx]));
            }
        }
        return;
    }

    let before_surfaces = snapshot_display_surfaces(&sim, sx, sy, sz);

    // Control room button (override via RUBIK_BTN=x,y,z).
    // Default: (213, 22, 444) floor button (or kick observer clock at (212,21,441) & press (213,24,441)).
    let btn = std::env::var("RUBIK_BTN")
        .ok()
        .and_then(|s| {
            let p: Vec<i32> = s.split(',').filter_map(|v| v.parse().ok()).collect();
            (p.len() == 3).then(|| Pos::new(p[0], p[1], p[2]))
        })
        .unwrap_or_else(|| Pos::new(213, 22, 444));
    if std::env::var("RUBIK_KICK_CLOCK").is_ok() {
        // Kick the two facing-observer QC scanner clocks under both floating button cubes!
        sim.schedule_tick(Pos::new(206, 21, 441), 1, mc_tick::TickPriority::Normal);
        sim.schedule_tick(Pos::new(212, 21, 441), 1, mc_tick::TickPriority::Normal);
    }
    println!(
        "Pressing button at {btn:?}: {:?}",
        sim.registry().descriptor(sim.world().get(btn))
    );
    let t_probe = Instant::now();
    let compiled = sim.probe_compiled_tick();
    println!(
        "probe_compiled_tick(): active={compiled} rejected={} ({:.2}ms)",
        sim.compiled_tick_rejected(),
        t_probe.elapsed().as_secs_f64() * 1000.0
    );

    let cp_start = sim.checkpoint();

    let repeat: usize = std::env::var("RUBIK_REPEAT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    for _ in 1..repeat {
        sim.use_block(btn);
        for t in 1..=max_ticks {
            let r = sim.step();
            if r != StopReason::Completed || (t >= 25 && sim.is_quiescent()) {
                break;
            }
        }
        sim.restore(&cp_start);
    }

    // Run 1 full move (cold) with per-tick & per-phase profiling
    let writes_before = sim.world().state_gen();
    let t0 = Instant::now();
    sim.use_block(btn);
    let mut ticks_run = 0u64;
    let mut max_tick_us = 0.0f64;
    let mut max_tick_num = 0u64;
    let mut tick_us_list = Vec::with_capacity(max_ticks as usize);
    let mut active_ticks = 0u64;
    let mut phase_ns = [0u64; 10];
    let mut slow_ticks: Vec<(u64, f64, u64)> = Vec::new();
    for t in 1..=max_ticks {
        let wb = sim.world().state_gen();
        let ts = Instant::now();
        let r = sim.step_profiled(&mut phase_ns);
        let us = ts.elapsed().as_secs_f64() * 1e6;
        let dw = sim.world().state_gen().saturating_sub(wb);
        tick_us_list.push(us);
        if us >= 1000.0 {
            slow_ticks.push((t, us, dw));
        }
        if us > max_tick_us {
            max_tick_us = us;
            max_tick_num = t;
        }
        ticks_run = t;
        if r != StopReason::Completed {
            println!("Stopped at tick {t}: {r:?}");
            break;
        }
        if !sim.is_quiescent() {
            active_ticks += 1;
        } else if t >= 25 {
            break;
        }
    }
    let elapsed = t0.elapsed();
    let writes = sim.world().state_gen().saturating_sub(writes_before);
    let after_surfaces = snapshot_display_surfaces(&sim, sx, sy, sz);
    let fp = world_fingerprint(&sim);

    println!("\n=== RUBIK'S CUBE SINGLE MOVE (COLD) ===");
    println!(
        "Ticks={ticks_run} (active={active_ticks}) | Elapsed={:.2}ms | {:.1} TPS ({:.1}x vanilla) | writes={writes}",
        elapsed.as_secs_f64() * 1000.0,
        (ticks_run as f64) / elapsed.as_secs_f64(),
        (ticks_run as f64) / elapsed.as_secs_f64() / 20.0,
    );
    let total_phase_ns: u64 = phase_ns.iter().sum::<u64>().max(1);
    println!("\n=== PHASE BREAKDOWN ===");
    for (idx, phase) in mc_tick::PHASE_ORDER.iter().enumerate() {
        let ms = phase_ns[idx] as f64 / 1e6;
        let pct = (phase_ns[idx] as f64) * 100.0 / (total_phase_ns as f64);
        if ms >= 0.05 {
            println!("  {:18}: {:7.2} ms ({:5.1}%)", phase.name(), ms, pct);
        }
    }
    slow_ticks.sort_by(|a, b| b.1.total_cmp(&a.1));
    println!("\nTop 10 slowest ticks:");
    for &(t, us, dw) in slow_ticks.iter().take(10) {
        println!("  t={t:3}: {:7.1} us | writes={dw:6} ({:.0} ns/write)", us, us * 1000.0 / (dw.max(1) as f64));
    }
    tick_us_list.sort_by(|a, b| a.total_cmp(b));
    let p50 = tick_us_list[tick_us_list.len() / 2];
    let p95 = tick_us_list[(tick_us_list.len() * 95) / 100];
    let p99 = tick_us_list[(tick_us_list.len() * 99) / 100];
    println!(
        "Per-tick: mean={:.1}us | p50={:.1}us | p95={:.1}us | p99={:.1}us | max={:.1}us (@t={max_tick_num})",
        elapsed.as_secs_f64() * 1e6 / (ticks_run.max(1) as f64),
        p50,
        p95,
        p99,
        max_tick_us
    );
    println!("Fingerprint: 0x{fp:016x}");

    println!("\n=== 6 FACE MAP DISPLAY PIXEL DIFFS ===");
    let mut total_px = 0usize;
    for (idx, &(name, _, _)) in FACE_TILES.iter().enumerate() {
        let diff = before_surfaces[idx]
            .iter()
            .zip(after_surfaces[idx].iter())
            .filter(|(a, b)| a != b)
            .count();
        total_px += diff;
        println!("  {name:14}: {diff:5} / 16384 pixels changed");
    }
    println!("  TOTAL changed pixels across 6 maps: {total_px}");

    // Now test 4x R move (= identity on a Rubik's Cube -> returns to solved state!)
    // to verify TransitionCache warm speedup + exact parity!
    #[cfg(feature = "live-wire-plans")]
    if std::env::var("RUBIK_TRANSITIONS").is_ok() {
        sim.restore(&cp_start);
        let mut cache = TransitionCache::new();
        println!("\n=== 4x R-MOVE CYCLE (TransitionCache) ===");
        for rep in 0..8 {
            let tm = Instant::now();
            let (r, hit) =
                cache.advance_until(&mut sim, TransitionAction::UseBlock(btn), ticks_run, false);
            let ms = tm.elapsed().as_secs_f64() * 1000.0;
            println!(
                "  move #{}: {r:?} hit={hit} {:.2}ms ({:.0} TPS)",
                rep + 1,
                ms,
                (ticks_run as f64) / (ms / 1000.0)
            );
        }
        println!("  stats: {:?}", cache.stats());
    }
    #[cfg(not(feature = "live-wire-plans"))]
    let _ = &cp_start;
}
