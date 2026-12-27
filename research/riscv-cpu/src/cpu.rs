//! The computer: all parts of the [`Kit`] put down in one block and wired.
//!
//! Nothing here knows a coordinate. [`crate::floor`] packs the parts in three dimensions,
//! [`crate::spine`] leads the 32-bit buses between them, [`crate::route`] the single wires. The
//! places found for the usual machines are kept in `floorplans.txt`; for any other machine, and when a
//! component has changed, they are searched for again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::assembly::{flipped, Assembly, Flip};
use crate::clock::ClockConfig;
use crate::contract::{add, neg, scale, BuiltTile, DrcReport, P3, UP};
use crate::floor::{Item, Link, Pin, Place, Plan, Puzzle, Rule};
use crate::gpu_link::LinkTiming;
use crate::graphics::SIZE;
use crate::kit::{bus_end, kit, pin_flow, Kit, PinRef};
use crate::lsu::net;
use crate::parts;
use crate::plan::{budgets, tightest, tightest_link, Budget};
use crate::route::Net;
use crate::spine::{self, BusNet, End};
use crate::wall::Wall;

/// Free blocks around the tiles that wires may use.
const MARGIN: i32 = 8;
/// A quarter turn that takes the wall of the GPU from the east to the north.
const GPU_TURN: Flip = Flip::of(6);
/// The least that should be left on every path. The delays are exact, so it need not be much.
pub const SPARE: i32 = 4;
/// Seeds that are placed at the same time, and machines that are wired, which takes a gigabyte each.
const PLACERS: usize = 8;
const WORKERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuConfig {
    pub imem_words: usize,
    pub dmem_words: usize,
    pub include_gpu: bool,
    pub clock: ClockConfig,
    /// The clock the GPU gets, if there is one.
    pub link: LinkTiming,
}

impl Default for CpuConfig {
    fn default() -> Self {
        Self::of(64, 64, false)
    }
}

impl CpuConfig {
    /// With the clock that is stored for this machine, or else a slow one.
    pub fn of(imem_words: usize, dmem_words: usize, include_gpu: bool) -> Self {
        let slow = Self::slow(imem_words, dmem_words, include_gpu);
        let (clock, link) = stored_clocks(&slow).unwrap_or((slow.clock, slow.link));
        Self {
            clock,
            link,
            ..slow
        }
    }

    /// With a clock that leaves the wires room, for the search for places.
    pub fn slow(imem_words: usize, dmem_words: usize, include_gpu: bool) -> Self {
        Self {
            imem_words,
            dmem_words,
            include_gpu,
            clock: if include_gpu {
                ClockConfig::WITH_GPU
            } else {
                ClockConfig::CORE
            },
            link: LinkTiming::SLOW,
        }
    }

    /// The computer with its GPU.
    pub fn with_gpu(imem_words: usize, dmem_words: usize) -> Self {
        Self::of(imem_words, dmem_words, true)
    }
}

/// Where to look at the running machine. Each list is ordered from bit 0.
#[derive(Clone, Debug, Default)]
pub struct Probes {
    pub pc: Vec<P3>,
    /// The storage repeaters of x0 to x31; x0 has none.
    pub registers: Vec<Vec<P3>>,
    pub halt_lamp: P3,
    pub run_lever: P3,
    pub reset_lever: P3,
    /// The copper bulbs of the display, row by row; empty without the GPU.
    pub pixels: Vec<P3>,
    /// Named signals for timing measurements.
    pub signals: BTreeMap<String, Vec<P3>>,
}

#[derive(Clone)]
pub struct BuiltCpu {
    pub tile: BuiltTile,
    pub config: CpuConfig,
    pub probes: Probes,
    pub report: DrcReport,
    /// Delay of every wall, bus and control wire.
    pub delays: BTreeMap<String, u32>,
    /// The box around each part.
    pub placed: BTreeMap<String, (P3, P3)>,
    /// Where the parts stand and how they are turned, in the order of the [`Kit`].
    pub places: Vec<Place>,
    /// Blocks in and around the memory cells that were set by hand since the machine was at rest.
    pub(crate) flashed: BTreeSet<P3>,
    imem: Bank,
    dmem: Bank,
}

/// How much of a box is filled. Air does not count as a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Density {
    pub blocks: u64,
    pub volume: u64,
}

impl Density {
    pub fn percent(&self) -> f64 {
        100.0 * self.blocks as f64 / self.volume as f64
    }
}

/// Where a memory tile was placed.
#[derive(Clone, Debug)]
struct Bank {
    words: usize,
    flip: Flip,
    shift: P3,
    /// For the instruction memory, the blocks of every one, see [`parts::imem_ones`].
    ones: Option<Vec<Vec<(P3, String)>>>,
}

impl Bank {
    /// `spot` is where the tile stands.
    fn new(words: usize, ones: Option<Vec<Vec<(P3, String)>>>, spot: &Spot) -> Self {
        let place = |(p, block): (P3, String)| (spot.world(p), spot.flip.block(&block));
        let ones = ones.map(|bits| {
            bits.into_iter()
                .map(|bit| bit.into_iter().map(place).collect())
                .collect()
        });
        Self {
            words,
            flip: spot.flip,
            shift: spot.shift,
            ones,
        }
    }

    fn cell(&self, word: usize, bit: usize) -> P3 {
        assert!(word < self.words && bit < 32, "no word {word}");
        let p = astra_memory::flash_point(self.ones.is_none(), word, bit);
        add(self.flip.point(p), self.shift)
    }

    /// Returns the cells that are different now.
    fn flash(&self, tile: &mut BuiltTile, data: &[u32]) -> Vec<P3> {
        let mut cells = Vec::new();
        assert!(data.len() <= self.words, "{} words do not fit", data.len());
        let bit = |i: usize| data.get(i / 32).copied().unwrap_or(0) >> (i % 32) & 1 == 1;
        let Some(ones) = &self.ones else {
            for i in 0..32 * self.words {
                let cell = self.cell(i / 32, i % 32);
                let block = tile.blocks.get_mut(&cell).expect("a memory cell");
                let state = |on| format!("powered={on}");
                if !block.contains(&state(bit(i))) {
                    *block = block.replace(&state(!bit(i)), &state(bit(i)));
                    cells.push(cell);
                }
                assert!(block.contains(&state(bit(i))), "{block} is no memory cell");
            }
            return cells;
        };
        let mut changed: Option<(P3, P3)> = None;
        for (i, blocks) in ones.iter().enumerate() {
            if bit(i) == tile.blocks.contains_key(&blocks[0].0) {
                continue;
            }
            for (p, block) in blocks {
                cells.push(*p);
                match bit(i) {
                    true => tile.blocks.insert(*p, block.clone()),
                    false => tile.blocks.remove(p),
                };
                let (lo, hi) = changed.unwrap_or((*p, *p));
                changed = Some((
                    (lo.0.min(p.0), lo.1.min(p.1), lo.2.min(p.2)),
                    (hi.0.max(p.0), hi.1.max(p.1), hi.2.max(p.2)),
                ));
            }
        }
        // The read line beside a tap reaches out to a repeater, but not to a torch or to air.
        if let Some((lo, hi)) = changed {
            tile.reshape((add(lo, (-1, -1, -1)), add(hi, (1, 1, 1))));
        }
        cells
    }
}

impl BuiltCpu {
    /// Set or remove the taps of the instruction memory. Unused words become 0.
    pub fn flash_imem(&mut self, data: &[u32]) {
        let changed = self.imem.flash(&mut self.tile, data);
        self.touch(changed);
    }

    /// Set the locked repeaters of the data memory. Unused words become 0.
    pub fn flash_dmem(&mut self, data: &[u32]) {
        let changed = self.dmem.flash(&mut self.tile, data);
        self.touch(changed);
    }

    /// Whatever reads a changed cell is at most two blocks away.
    fn touch(&mut self, changed: Vec<P3>) {
        for p in changed {
            for x in -2..=2_i32 {
                for y in -2..=2_i32 {
                    let left = 2 - x.abs() - y.abs();
                    for z in -left..=left {
                        self.flashed.insert(add(p, (x, y, z)));
                    }
                }
            }
        }
    }

    /// How much time every signal has and needs.
    pub fn budgets(&self) -> Vec<Budget> {
        budgets(&self.config.clock, &self.delays)
    }

    /// Blocks per volume of the whole machine.
    pub fn density(&self) -> Density {
        let (x, y, z) = self.tile.dims;
        Density {
            blocks: self.tile.blocks.len() as u64,
            volume: x as u64 * y as u64 * z as u64,
        }
    }

    /// The same inside a box, whatever part the blocks belong to.
    pub fn density_in(&self, (lo, hi): (P3, P3)) -> Density {
        let across = (lo.0, i32::MIN, i32::MIN)..=(hi.0, i32::MAX, i32::MAX);
        let inside = |p: &P3| (lo.1..=hi.1).contains(&p.1) && (lo.2..=hi.2).contains(&p.2);
        let blocks = self.tile.blocks.range(across).filter(|b| inside(b.0));
        let side = |a: i32, b: i32| (b - a + 1) as u64;
        Density {
            blocks: blocks.count() as u64,
            volume: side(lo.0, hi.0) * side(lo.1, hi.1) * side(lo.2, hi.2),
        }
    }

    pub fn imem_cell(&self, word: usize, bit: usize) -> P3 {
        self.imem.cell(word, bit)
    }

    pub fn dmem_cell(&self, word: usize, bit: usize) -> P3 {
        self.dmem.cell(word, bit)
    }
}

/// Where a part stands.
#[derive(Clone, Copy, Debug)]
struct Spot {
    flip: Flip,
    shift: P3,
}

impl Spot {
    fn world(&self, p: P3) -> P3 {
        add(self.flip.point(p), self.shift)
    }
}

/// The places of `floorplans.txt`: a line `machine: IMEM DMEM core|gpu FINGERPRINT`, then one with
/// orientation and position for each part.
const PLANS: &str = include_str!("floorplans.txt");

fn title(config: &CpuConfig) -> String {
    let kind = if config.include_gpu { "gpu" } else { "core" };
    format!("{} {} {kind}", config.imem_words, config.dmem_words)
}

/// Changes when any part changes its size or moves a pin.
fn fingerprint(kit: &Kit) -> String {
    let mut h = 0xCBF2_9CE4_8422_2325_u64;
    let mut mix = |v: i32| h = (h ^ v as u32 as u64).wrapping_mul(0x100_0000_01B3);
    for part in &kit.parts {
        let (lo, hi) = part.tile.bounds();
        let pins = part.tile.inputs.values().chain(part.tile.outputs.values());
        for p in pins.flatten().chain([&lo, &hi]) {
            [p.0, p.1, p.2].into_iter().for_each(&mut mix);
        }
    }
    format!("{h:016x}")
}

fn known_places(kit: &Kit, config: &CpuConfig) -> Option<Vec<Place>> {
    stored_places(kit, config, true)
}

/// The lines behind the title of this machine, `exactly` for these parts or for any.
fn stored<'a>(config: &CpuConfig, exactly: Option<&str>) -> impl Iterator<Item = &'a str> {
    let wanted = format!("machine: {} {}", title(config), exactly.unwrap_or(""));
    PLANS
        .lines()
        .skip_while(move |l| !l.starts_with(&wanted))
        .skip(1)
}

fn stored_clocks(config: &CpuConfig) -> Option<(ClockConfig, LinkTiming)> {
    let line = stored(config, None).next()?.strip_prefix("clock ")?;
    let gt: Vec<u32> = line
        .split_whitespace()
        .map(|f| f.parse().ok())
        .collect::<Option<_>>()?;
    let [fetch, exec, mem, wb, tail, pulse, high, low] = gt[..] else {
        return None;
    };
    let clock = ClockConfig {
        fetch,
        exec,
        mem,
        wb,
        tail,
        pulse,
    };
    Some((clock, LinkTiming { high, low }))
}

fn stored_places(kit: &Kit, config: &CpuConfig, exactly: bool) -> Option<Vec<Place>> {
    let print = fingerprint(kit);
    let mut lines = stored(config, exactly.then_some(&print)).skip(1);
    kit.parts
        .iter()
        .map(|part| {
            let mut fields = lines.next()?.split_whitespace();
            if fields.next()? != part.name {
                return None;
            }
            let n: Vec<i32> = fields.map(|f| f.parse().ok()).collect::<Option<_>>()?;
            let [code, x, y, z] = n[..] else { return None };
            Some(Place {
                flip: Flip::of(code as u8),
                at: (x, y, z),
            })
        })
        .collect()
}

/// `plans`, the text of `floorplans.txt`, with the clock and the places of this machine in it.
pub fn plans_with(plans: &str, cpu: &BuiltCpu) -> Result<String, String> {
    let kit = kit(&cpu.config)?;
    let mut out = String::new();
    let own = format!("machine: {} ", title(&cpu.config));
    let mut skip = false;
    for line in plans.lines() {
        if line.starts_with("machine: ") {
            skip = line.starts_with(&own);
        }
        if !skip {
            out += line;
            out.push('\n');
        }
    }
    out += &format!("{own}{}\n", fingerprint(&kit));
    let (c, link) = (&cpu.config.clock, &cpu.config.link);
    let gt = [
        c.fetch, c.exec, c.mem, c.wb, c.tail, c.pulse, link.high, link.low,
    ];
    out += &format!("clock {}\n", gt.map(|gt| gt.to_string()).join(" "));
    for (part, place) in kit.parts.iter().zip(&cpu.places) {
        let (x, y, z) = place.at;
        out += &format!("{} {} {x} {y} {z}\n", part.name, place.flip.code());
    }
    Ok(out)
}

/// The kit as the placer needs it.
fn puzzle(kit: &Kit) -> (Vec<Item<'_>>, Vec<Link>) {
    let mut items: Vec<Item> = kit
        .parts
        .iter()
        .map(|part| Item {
            name: part.name,
            tile: &part.tile,
            pins: Vec::new(),
            rule: match part.name {
                // Turned, not reflected, so that its wall looks north and column 0 is on the left.
                "gpu" => Rule::Front(GPU_TURN.code()),
                "panel" => Rule::Outside,
                _ => Rule::Free,
            },
        })
        .collect();
    let mut pin = |name: &str, whole: bool| {
        let r = PinRef::new(name);
        let i = kit.part(&r.part);
        let tile = &kit.parts[i].tile;
        let input = tile.inputs.contains_key(&r.port);
        let pins = if input { &tile.inputs } else { &tile.outputs };
        let port = pins.get(&r.port).unwrap_or_else(|| panic!("no pin {name}"));
        let at = port[r.bit];
        let flow = pin_flow(tile, at);
        items[i].pins.push(Pin {
            at,
            away: if input { neg(flow) } else { flow },
            height: if whole { port.len() as i32 } else { 1 },
        });
        (i, items[i].pins.len() - 1)
    };
    let mut links = Vec::new();
    for bus in &kit.buses {
        let mut ends = vec![pin(bus.from, true)];
        ends.extend(bus.to.iter().map(|(to, _)| pin(to, true)));
        links.push(Link { ends, bus: true });
    }
    for (from, to) in &kit.wires {
        let ends = vec![pin(from, false), pin(to, false)];
        links.push(Link { ends, bus: false });
    }
    for (bit, to) in &kit.taps {
        let ends = vec![pin(&format!("alu.y.{bit}"), false), pin(to, false)];
        links.push(Link { ends, bus: false });
    }
    (items, links)
}

/// How hard to look for places.
#[derive(Clone, Copy, Debug)]
pub struct Effort {
    pub first_seed: u64,
    pub seeds: u64,
    pub steps: usize,
    /// Free space around the tiles in cells of the placer.
    pub clearance: i32,
    /// Wire every plan and take the best machine, not the first.
    pub thorough: bool,
}

/// Search for places from several seeds and return the smallest machine that can be wired and keeps
/// its clock. What came of each seed goes to `report`.
///
/// Finding places is quick, wiring them is not. So all places come first, and then they are wired
/// from the smallest box upwards until one of them works.
pub fn search(
    config: CpuConfig,
    effort: Effort,
    report: &(dyn Fn(String) + Sync),
) -> Result<BuiltCpu, String> {
    let kit = kit(&config)?;
    let (items, links) = puzzle(&kit);
    let puzzle = Puzzle::new(&items, &links, effort.clearance);
    let seeds: Vec<u64> = (effort.first_seed..effort.first_seed + effort.seeds).collect();
    let plans = Mutex::new(Vec::new());
    in_parallel(PLACERS, &seeds, |&seed| {
        match puzzle.solve(seed, effort.steps) {
            Some(plan) => plans.lock().expect("a list").push((seed, plan)),
            None => report(format!("seed {seed}: tiles collide")),
        }
        true
    });
    let mut plans: Vec<(u64, Plan)> = plans.into_inner().expect("a list");
    let sizes = plans
        .iter()
        .map(|(seed, p)| format!("{seed}: {:.2}", p.volume as f64 / 1e6));
    report(format!(
        "millions of blocks by seed: {}",
        sizes.collect::<Vec<_>>().join(", ")
    ));
    plans.sort_by_key(|(seed, plan)| (plan.volume, *seed));
    let best: Mutex<Option<((u64, u64), BuiltCpu)>> = Mutex::new(None);
    let problems = Mutex::new(Vec::new());
    in_parallel(WORKERS, &plans, |(seed, plan)| {
        match assemble_blocks(&kit, config, &plan.places) {
            Ok(cpu) => {
                let clock = tightest(&config.clock, &cpu.budgets(), SPARE);
                let volume = cpu.density().volume;
                // A machine half the size and one twice as fast are worth the same.
                let worth = (volume * u64::from(clock.period()), *seed);
                report(format!(
                    "seed {seed}: built, {:?}, {:.2} million, would do with {} gt: {clock:?}",
                    cpu.tile.dims,
                    volume as f64 / 1e6,
                    clock.period()
                ));
                let mut best = best.lock().expect("a machine");
                if best.as_ref().is_none_or(|b| worth < b.0) {
                    *best = Some((worth, cpu));
                }
            }
            Err(e) => {
                let e: String = e.chars().take(4_000).collect();
                let e = format!("seed {seed}: {:.1} million: {e}", plan.volume as f64 / 1e6);
                report(e.clone());
                problems.lock().expect("a list").push(e);
            }
        }
        effort.thorough || best.lock().expect("a machine").is_none()
    });
    let best = best.into_inner().expect("a machine");
    let problems = problems.into_inner().expect("a list");
    let (_, mut cpu) = best.ok_or_else(|| problems.join("\n"))?;
    at_rest(&kit, &mut cpu)?;
    Ok(cpu)
}

/// Hand out the items in order to a few threads for as long as `work` says to go on.
fn in_parallel<T: Sync>(threads: usize, items: &[T], work: impl Fn(&T) -> bool + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if !work(item) {
                        next.store(items.len(), Ordering::Relaxed);
                    }
                }
            });
        }
    });
}

/// Build the machine.
pub fn build_cpu(config: CpuConfig) -> Result<BuiltCpu, String> {
    let kit = kit(&config)?;
    if let Some(places) = known_places(&kit, &config) {
        return assemble(&kit, config, &places);
    }
    drop(kit);
    let effort = Effort {
        first_seed: 1,
        seeds: 8,
        steps: 400_000,
        clearance: 2,
        thorough: false,
    };
    search(config, effort, &|_| ())
}

/// Put all parts at their places and wire them.
pub fn assemble(kit: &Kit, config: CpuConfig, places: &[Place]) -> Result<BuiltCpu, String> {
    let mut cpu = assemble_blocks(kit, config, places)?;
    at_rest(kit, &mut cpu)?;
    Ok(cpu)
}

/// Wire the machine at its stored places again, with the fastest clock that its wires allow.
///
/// The delay line of the sequencer changes with the clock and some wires with it, so if a clock turns out
/// too fast after all, the next one leaves a little more.
pub fn refit(imem: usize, dmem: usize, gpu: bool) -> Result<BuiltCpu, String> {
    let slow = CpuConfig::slow(imem, dmem, gpu);
    let first = kit(&slow)?;
    let places = stored_places(&first, &slow, false).ok_or("no places are stored")?;
    let paths = assemble_blocks(&first, slow, &places)?.budgets();
    let mut problems = Vec::new();
    for spare in [SPARE, SPARE + 6, SPARE + 14, SPARE + 30] {
        let config = CpuConfig {
            clock: tightest(&slow.clock, &paths, spare),
            link: tightest_link(slow.link, &paths, spare),
            ..slow
        };
        let kit = kit(&config)?;
        let built = assemble_blocks(&kit, config, &places).and_then(|cpu| {
            let least = cpu.budgets().iter().map(Budget::margin).min();
            if least < Some(SPARE) {
                return Err(format!("only {least:?} gt to spare"));
            }
            Ok(cpu)
        });
        match built {
            Ok(mut cpu) => {
                at_rest(&kit, &mut cpu)?;
                return Ok(cpu);
            }
            Err(e) => problems.push(format!("{:?}: {e}", config.clock)),
        }
    }
    Err(problems.join("\n"))
}

/// Give the GPU, which has no reset, the state it has at rest.
fn at_rest(kit: &Kit, cpu: &mut BuiltCpu) -> Result<(), String> {
    if cpu.config.include_gpu {
        crate::machine::settle(cpu, cpu.places[kit.part("gpu")].flip)?;
        cpu.flashed.clear();
    }
    Ok(())
}

/// The machine as it is wired, with the blocks in the state they were drawn in.
fn assemble_blocks(kit: &Kit, config: CpuConfig, places: &[Place]) -> Result<BuiltCpu, String> {
    let mut asm = Assembly::new("riscv_cpu");
    let mut placed = BTreeMap::new();
    let mut spots = Vec::new();
    let mut tiles: Vec<BuiltTile> = Vec::new();
    let mut delays = kit.delays.clone();
    for (part, place) in kit.parts.iter().zip(places) {
        spots.push(Spot {
            flip: place.flip,
            shift: add(place.at, place.flip.shift(part.tile.bounds())),
        });
        let mut tile = flipped(part.tile.clone(), place.flip);
        asm.place(&tile, place.at, part.name);
        let (lo, hi) = tile.bounds();
        placed.insert(
            part.name.to_string(),
            (add(lo, place.at), add(hi, place.at)),
        );
        // Kept for its pins.
        let near: Vec<P3> = tile
            .inputs
            .values()
            .chain(tile.outputs.values())
            .flatten()
            .copied()
            .collect();
        let old = std::mem::take(&mut tile.blocks);
        for p in near {
            for d in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)] {
                let q = add(p, d);
                if let Some(b) = old.get(&q) {
                    tile.blocks.insert(q, b.clone());
                }
            }
        }
        tiles.push(tile);
    }
    asm.check_overlaps()?;
    let (lo, hi) = asm.tile.bounds();
    // The wall of the GPU is the front of the machine. No wire passes before it.
    let front = if config.include_gpu { 0 } else { MARGIN };
    let (lo, hi) = (
        add(lo, (-MARGIN, -MARGIN, -front)),
        add(hi, (MARGIN, MARGIN, MARGIN)),
    );

    // --- Buses ------------------------------------------------------------------------------
    let end = |name: &str, first: i32| -> End {
        let r = PinRef::new(name);
        let i = kit.part(&r.part);
        let mut end = bus_end(&tiles[i], &r.port, first);
        end.at = add(end.at, places[i].at);
        end
    };
    let mut nets = Vec::new();
    for bus in &kit.buses {
        let mut to: Vec<(String, End)> = bus
            .to
            .iter()
            .map(|&(name, first)| (name.to_string(), end(name, first)))
            .collect();
        for (name, end) in &mut to {
            if name == "pc.next_pc" {
                // JALR clears bit 0 of its target.
                end.bits.start = 1;
            }
        }
        nets.push(BusNet {
            name: bus.from.to_string(),
            from: end(bus.from, bus.first),
            to,
        });
    }
    let pc = kit.part("pc");
    asm.tie_low(add(tiles[pc].inputs["next_pc"][0], places[pc].at));
    let pin = |name: &str| -> (P3, P3) {
        let r = PinRef::new(name);
        let i = kit.part(&r.part);
        let tile = &tiles[i];
        let port = tile.inputs.get(&r.port).or(tile.outputs.get(&r.port));
        let at = port.unwrap_or_else(|| panic!("no pin {name}"))[r.bit];
        (add(at, places[i].at), pin_flow(tile, at))
    };
    let mut single: Vec<(P3, P3)> = Vec::new();
    for (from, to) in &kit.wires {
        single.push(pin(from));
        let (at, flow) = pin(to);
        single.push((at, neg(flow)));
    }
    for (_, to) in &kit.taps {
        let (at, flow) = pin(to);
        single.push((at, neg(flow)));
    }
    let spine = spine::route(&asm.tile, &nets, &single, (lo, hi))?;
    let mut walls = spine.walls();
    let mut wires: Vec<(String, Net)> = Vec::new();
    let mut into = |name: String, from: P3, to: &str, asm: &Assembly| {
        let (at, flow) = pin(to);
        // The router ends one block before a pin; a pin without a block takes the repeater.
        let at = if asm.tile.is_free(at) {
            add(at, flow)
        } else {
            at
        };
        wires.push((name, net(from, at, flow)));
    };
    let mut tapped: Vec<P3> = Vec::new();
    for (bit, to) in &kit.taps {
        let name = format!("tap {to}");
        let taken = |p: P3| {
            !asm.tile.is_free(p)
                || spine.covers(p)
                || single
                    .iter()
                    .any(|&(q, d)| (0..5).any(|n| add(q, scale(d, n)) == p))
                || tapped
                    .iter()
                    .any(|t| (t.0, t.2) == (p.0, p.2) && (t.1 - p.1).abs() <= 3)
        };
        // Not every place leaves the bus room for its repeaters.
        let mut refused: Vec<P3> = Vec::new();
        let at = loop {
            let no = |p: P3| refused.contains(&p) || taken(p);
            let (at, side) = spine
                .tap("alu.y", *bit, pin(to).0, &no)
                .ok_or(format!("{name}: no free place at the bus"))?;
            let base = add(at, scale(UP, -2 * bit));
            let mut more = walls.clone();
            more.add(Wall::branch(&name, *bit..*bit + 1, base, side));
            if more.clone().resolve().is_ok() {
                walls = more;
                tapped.extend((0..5).map(|n| add(at, scale(side, n))));
                break at;
            }
            refused.push(at);
        };
        into(format!("{name} wire"), at, to, &asm);
    }
    let built = walls.build(&mut asm)?;
    delays.extend(spine.delays(&built));
    for (_, to) in &kit.taps {
        let name = format!("tap {to}");
        delays.insert(name.clone(), spine.delay_to(&built, &name));
    }

    // --- Single wires -----------------------------------------------------------------------
    for (from, to) in &kit.wires {
        into(format!("{from} to {to}"), pin(from).0, to, &asm);
    }
    let panel = kit.part("panel");
    let lever = |z: i32| spots[panel].world((0, 1, z));
    let (run, reset, lamp) = (lever(0), lever(4), lever(8));
    let outside = spots[panel].flip.point((-1, 0, 0));
    let keep = [run, reset, lamp].map(|p| add(p, outside));
    let gts = asm.connect(&wires, &keep, (lo, hi))?;
    delays.extend(wires.into_iter().map(|w| w.0).zip(gts));

    let late: Vec<String> = budgets(&config.clock, &delays)
        .iter()
        .filter(|b| b.margin() < 0)
        .map(|b| {
            format!(
                "{}: {} gt, has {}: {:?}",
                b.path,
                b.needed(),
                b.has,
                b.needs
            )
        })
        .collect();
    if !late.is_empty() {
        return Err(late.join("\n"));
    }

    // --- What can be seen of it ---------------------------------------------------------------
    let of = |part: &str, port: &str| -> Vec<P3> {
        let i = kit.part(part);
        let ports = &kit.parts[i].tile;
        let pins = ports.inputs.get(port).or(ports.outputs.get(port));
        let pins = pins.unwrap_or_else(|| panic!("{part} has no {port}"));
        pins.iter().map(|&p| spots[i].world(p)).collect()
    };
    let mut probes = Probes {
        pc: of("pc", "pc"),
        registers: (0..32)
            .map(|r| {
                let spot = spots[kit.part("regfile")];
                register_cells(r)
                    .into_iter()
                    .map(|p| spot.world(p))
                    .collect()
            })
            .collect(),
        halt_lamp: lamp,
        run_lever: run,
        reset_lever: reset,
        pixels: Vec::new(),
        signals: BTreeMap::new(),
    };
    for (name, part, port) in [
        ("alu_a", "alu", "a"),
        ("alu_b", "alu", "b"),
        ("y", "alu", "y"),
        ("rs1", "regfile", "rs1_data"),
        ("rs2", "regfile", "rs2_data"),
        ("imem_rdata", "imem", "rdata"),
        ("dmem_rdata", "dmem", "rdata"),
        ("loaded", "load", "out"),
        ("wbr", "wb", "out"),
        ("pc_plus4", "pc", "pc_plus4"),
        ("parked", "seq", "parked"),
        ("halted", "seq", "halted"),
        ("halt_req", "seq", "halt_req"),
        ("seq_run", "seq", "run"),
        ("seq_stall", "seq", "stall"),
        ("seq_reset", "seq", "reset"),
        ("rst", "seq", "rst"),
        ("is_halt", "decoder", "is_halt"),
        ("wb_sel", "decoder", "wb_sel"),
        ("rf_we", "decoder", "rf_we"),
        ("rd_addr", "decoder", "rd_addr"),
        ("rs1_addr", "decoder", "rs1_addr"),
        ("rs2_addr", "decoder", "rs2_addr"),
        ("alu_op", "decoder", "alu_op"),
        ("br_op", "decoder", "br_op"),
        ("br_taken", "alu", "br_taken"),
        ("is_branch", "decoder", "is_branch"),
        ("imm", "imm_gen", "imm"),
        ("strobe_fetch", "seq", "fetch"),
        ("strobe_exec", "seq", "exec"),
        ("strobe_mem", "seq", "mem"),
        ("strobe_wb", "seq", "wb"),
    ] {
        probes.signals.insert(name.into(), of(part, port));
    }
    if config.include_gpu {
        for (name, port) in [
            ("gpu_addr", "addr"),
            ("gpu_wdata", "wdata"),
            ("gpu_we", "we"),
            ("gpu_re", "re"),
            ("gpu_clk", "clk"),
            ("gpu_rdata", "rdata"),
            ("drawing", "drawing"),
            ("multiplying", "multiplying"),
        ] {
            probes.signals.insert(name.into(), of("gpu", port));
        }
        // Row by row from the top left. The GPU counts rows from the bottom.
        let spot = spots[kit.part("gpu")];
        let bulb = |i: i32| astra_gpu::gpu_bulb(i % SIZE, SIZE - 1 - i / SIZE);
        probes.pixels = (0..SIZE * SIZE).map(|i| spot.world(bulb(i))).collect();
    }
    asm.tile.inputs.clear();
    asm.tile.outputs.clear();
    if !config.include_gpu {
        asm.tile.inputs.insert("stall".into(), of("seq", "stall"));
    }
    let (tile, report) = asm.finish(config.clock.slots())?;
    let ones = parts::imem_ones(&kit.parts[kit.part("imem")].tile, config.imem_words);
    let mut cpu = BuiltCpu {
        tile,
        config,
        probes,
        report,
        delays,
        placed,
        places: places.to_vec(),
        flashed: BTreeSet::new(),
        imem: Bank::new(config.imem_words, Some(ones), &spots[kit.part("imem")]),
        dmem: Bank::new(config.dmem_words, None, &spots[kit.part("dmem")]),
    };
    // It was checked with every bit set.
    cpu.flash_imem(&[]);
    Ok(cpu)
}

/// The locked repeaters that hold register `r` for the first read port, from the layout in the
/// register file's `DESIGN.md`: rows of 16, three blocks apart, x1 to x15 on the outer rail.
fn register_cells(r: usize) -> Vec<P3> {
    if r == 0 {
        return Vec::new();
    }
    let z = if r < 16 { 5 } else { 17 };
    let x = 3 + 3 * (r as i32 % 16);
    (0..32).map(|b| (x, 15 + 2 * b, z)).collect()
}
