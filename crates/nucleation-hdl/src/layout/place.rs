//! Turn each live BLIF driver into an independently placeable gate.
//! A wire alias changes the name of a connection, never its position.
mod carry;
mod paired;
use super::{
    factor::{factor, Op},
    lanes::Trial,
    offset, placement, put,
    register::{self, CLOCK},
    route::{Net, Space},
    Candidate, Grid, Objective, PlanOptions, PlanReport, Point, TimingArc,
};
use crate::{
    blif::Node,
    logic::{qm, Compiler, MAX_TERMS},
    pla::{repeater, Pla, Stage, DUST},
    Build, HdlError,
};
use paired::{paired_selectors, selector4};
use std::collections::{BTreeMap, HashMap, HashSet};
const LAMP: &str = "minecraft:redstone_lamp[lit=false]";
const LEVER: &str = "minecraft:lever[face=wall,facing=west,powered=false]";

pub(super) struct Cell {
    pub(super) vid: String,
    pub(super) ins: Vec<String>,
    pub(super) b: Build,
    // Lattice coordinates relative to the gate's input face.
    pub(super) pitch: i32,
    // Intermediate selector probes in physical order from bottom to top.
    pub(super) halves: Option<[String; 2]>,
    pub(super) strength: u8,
    pub(super) gate_gt: u32,
    pub(super) output: Point,
    // Inclusive span between the outermost ports in lattice steps.
    pub(super) span: Point,
}
enum Driver {
    Net(String),
    Constant(u8),
}

#[derive(Default)]
pub(super) struct Search {
    pub report: PlanReport,
    pub best: Option<(Graph, Placement)>,
    pub last_error: Option<HdlError>,
}

pub(super) struct Graph {
    pub(super) rear: bool,
    pub(super) fixed: bool,
    pub grid: Grid,
    pub carries: carry::Carries,
    pub(super) cells: Vec<Cell>,
    pub(super) ranges: BTreeMap<String, std::ops::Range<usize>>,
    pub prims: usize,
    pub depth: i32,
    pub aliases: usize,
    pub(super) edges: Vec<(usize, usize)>,
    outputs: Vec<Driver>,
    pub(super) registers: Vec<Option<u8>>,
    // Register index to the original mux's D signal ID.
    pub(super) enabled: BTreeMap<usize, String>,
}
#[derive(Default)]
pub(super) struct Placement {
    pub build: Build,
    pub clock: Option<Point>,
    pub clock_delay_gt: u32,
    arcs: Vec<TimingArc>,
    critical_path: Vec<usize>,
    sites: Vec<super::CellSite>,
    runs: Vec<super::BusRun>,
    pub levers: Vec<(String, Point)>,
    pub probes: BTreeMap<String, Point>,
}

const WALL: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";
fn row(b: &mut Build, x: i32, z: i32, state: &str) -> Result<(), HdlError> {
    put(b, (x, 0, z), "minecraft:gray_concrete")?;
    put(b, (x, 1, z), state)
}

// For a single minterm, OR the mismatches and invert at the output.
// A single maxterm needs the same literals without that last inversion.
fn clause(vid: String, ins: Vec<String>, index: usize, invert: bool) -> Result<Cell, HdlError> {
    let mut b = Build::default();
    // An isolated OR only needs the common dust strip behind the
    // diodes. The far input reaches the first output dust at power 11.
    if ins.len() == 2 && !invert && index == 0 {
        for z in [0, 3] {
            row(&mut b, -2, z, &repeater("west"))?;
        }
        for z in 0..=3 {
            row(&mut b, -1, z, DUST)?;
        }
        return Ok(Cell {
            vid,
            ins,
            b,
            halves: None,
            pitch: 1,
            gate_gt: 2,
            strength: 11,
            output: (0, 0, 0),
            span: (1, 0, 1),
        });
    }
    // Turn the inversion torches inward. A straight dust lead can
    // drive their supports directly. Positive literals on the shared
    // bus still need a diode to prevent backfeeding their inputs.
    let last = 3 * (ins.len() as i32 - 1);
    if invert && ins.len() >= 2 {
        for i in 0..ins.len() {
            let z = 3 * i as i32;
            if index & (1 << i) != 0 {
                let (tap, facing) = if i == 0 {
                    (1, "south")
                } else {
                    (z - 1, "north")
                };
                row(&mut b, -2, z, DUST)?;
                put(&mut b, (-1, 1, z), "minecraft:red_concrete")?;
                put(
                    &mut b,
                    (-1, 1, tap),
                    &format!("minecraft:redstone_wall_torch[facing={facing},lit=true]"),
                )?;
            } else {
                row(&mut b, -2, z, &repeater("west"))?;
                row(&mut b, -1, z, DUST)?;
                if z == 0 || z == last {
                    row(&mut b, 0, z, DUST)?;
                }
            }
        }
        for z in 1..last {
            row(&mut b, 0, z, DUST)?;
        }
        row(&mut b, 1, 1, DUST)?;
        put(&mut b, (2, 1, 1), "minecraft:red_concrete")?;
        put(
            &mut b,
            (2, 1, 0),
            "minecraft:redstone_wall_torch[facing=north,lit=true]",
        )?;
        return Ok(Cell {
            vid,
            ins,
            b,
            halves: None,
            pitch: 1,
            gate_gt: 4,
            strength: 15,
            output: (1, 0, 0),
            span: (2, 0, last / 3),
        });
    }
    for i in 0..ins.len() {
        let z = i as i32 * 3;
        row(&mut b, -2, z, &repeater("west"))?;
        if index & (1 << i) != 0 {
            put(&mut b, (-1, 1, z), "minecraft:red_concrete")?;
            put(&mut b, (0, 1, z), WALL)?;
        } else {
            row(&mut b, -1, z, DUST)?;
            row(&mut b, 0, z, DUST)?;
        }
    }
    // End the bus at the first input. The last two pieces of dust
    // run straight into the support of the output torch.
    for z in i32::from(invert)..=last {
        row(&mut b, 1, z, DUST)?;
    }
    if invert {
        put(&mut b, (1, 1, 0), "minecraft:red_concrete")?;
        if index & 1 != 0 {
            // A torch strongly powers the block immediately above it.
            put(&mut b, (0, 2, 0), "minecraft:gray_concrete")?;
            put(&mut b, (1, 2, 0), DUST)?;
        }
        put(&mut b, (2, 1, 0), WALL)?;
    } else {
        row(&mut b, 2, 0, &repeater("west"))?;
    }
    Ok(Cell {
        vid,
        ins,
        b,
        halves: None,
        pitch: 1,
        gate_gt: 6,
        strength: 15,
        output: (1, 0, 0),
        span: (2, i32::from(invert && index & 1 != 0), last / 3),
    })
}

// Two mirror-image subtractors compare a shared dust line with its
// adjacent tap. Exactly one active input gives a difference of two on
// the opposite side. Equal inputs give zero on both sides.
fn parity(vid: String, ins: Vec<String>, invert: bool) -> Result<Cell, HdlError> {
    let mut b = Build::default();
    for z in 0..=3 {
        row(&mut b, -1, z, DUST)?;
    }
    for z in [0, 3] {
        row(&mut b, -2, z, &repeater("west"))?;
        row(&mut b, 0, z, DUST)?;
    }
    for z in [1, 2] {
        row(
            &mut b,
            0,
            z,
            "minecraft:comparator[facing=west,mode=subtract,powered=false]",
        )?;
        row(&mut b, 1, z, &repeater("west"))?;
    }
    for z in 0..=2 {
        row(&mut b, 2, z, DUST)?;
    }
    if !invert {
        return Ok(Cell {
            vid,
            ins,
            b,
            halves: None,
            pitch: 1,
            gate_gt: 6,
            strength: 12,
            output: (1, 0, 0),
            span: (2, 0, 1),
        });
    }
    row(&mut b, 3, 0, DUST)?;
    put(&mut b, (4, 1, 0), "minecraft:red_concrete")?;
    put(&mut b, (5, 1, 0), WALL)?;
    Ok(Cell {
        vid,
        ins,
        b,
        halves: None,
        pitch: 1,
        gate_gt: 8,
        strength: 15,
        output: (2, 0, 0),
        span: (3, 0, 1),
    })
}

// Identify a 2:1 selector by its two cofactors. Input order and polarity of
// the select line are arbitrary. Return the ports in low, select, high order.
pub(crate) fn selector_ports(tt: &[bool]) -> Option<[usize; 3]> {
    if tt.len() != 8 {
        return None;
    }
    for sel in 0..3 {
        let a = (sel + 1) % 3;
        let b = (sel + 2) % 3;
        for (lo, hi) in [(a, b), (b, a)] {
            if tt.iter().enumerate().all(|(i, &v)| {
                let input = if i & (1 << sel) == 0 { lo } else { hi };
                v == (i & (1 << input) != 0)
            }) {
                return Some([lo, sel, hi]);
            }
        }
    }
    None
}

// A single input block feeds a repeater and an inverter in parallel.
// Each suppresses one restored data lane. Turn the two subtractors
// inwards so they drive a short common strip through separate solids.
fn selector_inputs() -> Result<Build, HdlError> {
    let mut b = Build::default();
    row(&mut b, -2, 3, DUST)?;
    put(&mut b, (-1, 1, 3), "minecraft:red_concrete")?;
    row(&mut b, -1, 2, &repeater("south"))?;
    put(
        &mut b,
        (-1, 1, 4),
        "minecraft:redstone_wall_torch[facing=south,lit=true]",
    )?;
    for (z, step, facing) in [(0, 1, "north"), (6, -1, "south")] {
        row(&mut b, -2, z, DUST)?;
        row(&mut b, -1, z, &repeater("west"))?;
        put(&mut b, (0, 1, z), "minecraft:red_concrete")?;
        row(&mut b, -1, z + step, DUST)?;
        row(
            &mut b,
            0,
            z + step,
            &format!("minecraft:comparator[facing={facing},mode=subtract,powered=false]"),
        )?;
    }
    Ok(b)
}

pub(super) fn selector_body() -> Result<Build, HdlError> {
    let mut b = selector_inputs()?;
    for z in [2, 4] {
        put(&mut b, (0, 1, z), "minecraft:red_concrete")?;
    }
    for z in 2..=4 {
        row(&mut b, 1, z, DUST)?;
    }
    row(&mut b, 2, 3, DUST)?;
    Ok(b)
}

fn selector(vid: String, ins: Vec<String>) -> Result<Cell, HdlError> {
    Ok(Cell {
        vid,
        ins,
        b: selector_body()?,
        halves: None,
        pitch: 1,
        gate_gt: 4,
        strength: 12,
        output: (1, 0, 1),
        span: (2, 0, 2),
    })
}

fn cell(vid: String, ins: Vec<String>, tt: &[bool], grid: Grid) -> Result<Cell, HdlError> {
    let ones: Vec<_> = tt
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| v.then_some(i))
        .collect();
    if ins.len() <= 3 {
        if ones.len() + 1 == tt.len() {
            return clause(vid, ins, tt.iter().position(|&v| !v).unwrap(), false);
        }
        if ones.len() == 1 {
            return clause(vid, ins, ones[0], true);
        }
        if tt == [false, true, true, false] || tt == [true, false, false, true] {
            return parity(vid, ins, tt[0]);
        }
    }
    let cover = qm(&ones, ins.len());
    if cover.len() > MAX_TERMS {
        return Err(HdlError::Layout(format!(
            "{vid} needs {} product columns, resynthesize with -lut 3",
            cover.len()
        )));
    }
    let vars: Vec<_> = (0..ins.len()).map(|i| format!("i{i}")).collect();
    let terms = cover
        .into_iter()
        .map(|t| {
            t.into_iter()
                .map(|(i, pol)| {
                    if pol == 1 {
                        vars[i].clone()
                    } else {
                        format!("{}.n", vars[i])
                    }
                })
                .collect()
        })
        .collect();
    let stage = Stage {
        name: vid.clone(),
        local: true,
        nodes: vec![(0, vec![(vid.clone(), terms)])],
        inverters: vars
            .iter()
            .map(|n| (0, n.clone(), format!("{n}.n")))
            .collect(),
        ext: vars.iter().map(|n| (0, n.clone(), 0)).collect(),
        levers: vec![],
        stride: None,
        seq: vec![],
    };
    let mut p = Pla::new(vec![stage])?;
    let g = p.stages[0].geom.get_mut(&vid).unwrap();
    g.lane = 6 * ins.len() as i32 + 3;
    g.gate = g.lane - 1;
    let end = 9 + 2 * (g.terms.len() as i32 - 1);
    let out_z = g.lane;
    p.build()?;
    // The lattice has a dust site every three blocks. Each input is
    // isolated by a diode, as is the gate's single fanout tree.
    for i in 0..ins.len() {
        let z = i as i32 * 6;
        for x in -2..0 {
            put(&mut p.b, (x, 0, z), "minecraft:gray_concrete")?;
            let rep = repeater("west");
            put(&mut p.b, (x, 1, z), if x == -2 { &rep } else { DUST })?;
        }
    }
    let x_end = (end + 4) / 3 * 3;
    for x in end + 1..x_end {
        put(&mut p.b, (x, 6, out_z), "minecraft:lime_concrete")?;
        let rep = repeater("west");
        put(
            &mut p.b,
            (x, 7, out_z),
            if x == x_end - 1 { &rep } else { DUST },
        )?;
    }
    Ok(Cell {
        vid,
        ins,
        b: p.b,
        halves: None,
        pitch: 2,
        gate_gt: 16,
        strength: 15,
        // PLA output contacts are always six physical blocks above the inputs.
        output: (x_end / 3, 6 / grid.rise(), out_z / 3),
        span: (x_end / 3 + 1, 6 / grid.rise(), out_z / 3),
    })
}

// A hold mux is local only when the latch is its sole consumer.
// Keep externally selected D nets, including explicit lane cuts, separate.
pub(super) struct Enable<'a> {
    write: &'a String,
    select: &'a String,
    active_low: bool,
}

pub(super) fn enables<'a>(
    nodes: &'a [(String, Node)],
    regs: &'a [crate::blif::Latch],
    outputs: &[String],
    lanes: Option<&super::LaneLayout>,
) -> HashMap<&'a str, Enable<'a>> {
    if regs.is_empty() {
        return HashMap::new();
    }
    let mut reserved: HashSet<_> = outputs
        .iter()
        .chain(nodes.iter().flat_map(|(_, node)| &node.0))
        .collect();
    if let Some(lanes) = lanes {
        reserved.extend(lanes.buses.iter().flatten());
        reserved.extend(lanes.regions.iter().flatten().flatten());
    }
    let mut drivers = HashMap::new();
    for l in regs {
        if drivers.insert(&l.input, &l.output).is_some() {
            reserved.insert(&l.input);
        }
    }
    let mut result = HashMap::new();
    for (name, (args, tt, _)) in nodes {
        let Some(&q) = drivers.get(name) else {
            continue;
        };
        // A required Q bus must reach every consumer through its
        // trunk. Feeding back inside the cell would bypass that route.
        if reserved.contains(name)
            || lanes.is_some_and(|l| l.buses.iter().flatten().any(|s| s == q))
        {
            continue;
        }
        let Some(order) = selector_ports(tt) else {
            continue;
        };
        let [low, select, high] = order.map(|i| &args[i]);
        let (write, active_low) = if low == q {
            (high, false)
        } else if high == q {
            (low, true)
        } else {
            continue;
        };
        result.insert(
            name.as_str(),
            Enable {
                write,
                select,
                active_low,
            },
        );
    }
    result
}

pub(super) struct Mapping<'a> {
    pub grid: Grid,
    pub lanes: Option<&'a super::LaneLayout>,
    pub enabled: &'a HashMap<&'a str, Enable<'a>>,
}

pub(super) fn netlist(
    comp: &Compiler,
    nodes: &[(String, Node)],
    consts: &HashMap<String, u8>,
    pins: &[Point],
    regs: &[crate::blif::Latch],
    mapping: Mapping<'_>,
) -> Result<Graph, HdlError> {
    let Mapping {
        grid,
        lanes,
        enabled,
    } = mapping;
    let mut live: HashSet<&str> = comp.pos.iter().map(String::as_str).collect();
    live.extend(regs.iter().map(|l| l.input.as_str()));
    for (name, (args, _, _)) in nodes.iter().rev() {
        if live.contains(name.as_str()) {
            live.extend(args.iter().map(String::as_str));
        }
    }
    let fused = lanes
        .filter(|_| grid == Grid::Compact)
        .map(|map| {
            paired_selectors(
                nodes,
                &comp.pis[..comp.pis.len() - regs.len()],
                &comp.pos,
                regs,
                map,
            )
        })
        .unwrap_or_default();
    let consumed = fused
        .values()
        .flat_map(|p| p.halves.map(String::as_str))
        .collect::<HashSet<_>>();
    let mut graph = Graph {
        enabled: BTreeMap::new(),
        rear: false,
        fixed: false,
        carries: carry::Carries::default(),
        grid,
        cells: vec![],
        ranges: BTreeMap::new(),
        prims: regs.len(),
        registers: vec![],
        edges: vec![],
        outputs: vec![],
        depth: 0,
        aliases: 0,
    };
    let mut drivers = HashMap::new();
    let inputs = comp.pis.len() - regs.len();
    for (i, n) in comp.pis.iter().enumerate() {
        let id = if i < inputs {
            i
        } else {
            let reg = &regs[i - inputs];
            graph.ranges.insert(n.clone(), i - inputs..i - inputs + 1);
            let vid = comp.vid(n, 1);
            graph
                .cells
                .push(if let Some(en) = enabled.get(reg.input.as_str()) {
                    graph.enabled.insert(i - inputs, comp.vid(&reg.input, 1));
                    register::enabled(vid, reg.init_bit(), en.active_low)?
                } else {
                    register::register(vid, reg.init_bit())?
                });
            pins.len() + i - inputs
        };
        drivers.insert(n, (id, comp.vid(n, 1), 0));
    }
    for (n, (args, tt, _)) in nodes {
        if !live.contains(n.as_str())
            || consumed.contains(n.as_str())
            || enabled.contains_key(n.as_str())
        {
            continue;
        }
        if tt == &[false, true] {
            drivers.insert(n, drivers[&args[0]].clone());
            graph.aliases += 1;
            continue;
        }
        let begin = graph.cells.len();
        graph.prims += 1;
        if let Some(pair) = fused.get(n.as_str()) {
            let order = pair.ports;
            let depth = (drivers[order[1]].2 + 2).max(drivers[order[6]].2 + 1);
            let id = pins.len() + graph.cells.len();
            let vid = comp.vid(n, 1);
            let ins = order.map(|a| {
                graph.edges.push((drivers[a].0, id));
                drivers[a].1.clone()
            });
            graph.cells.push(selector4(
                vid.clone(),
                ins.into(),
                pair.halves.map(|name| comp.vid(name, 1)),
            )?);
            graph.ranges.insert(n.clone(), begin..graph.cells.len());
            drivers.insert(n, (id, vid, depth));
            graph.depth = graph.depth.max(depth);
            continue;
        }
        let depth = args.iter().map(|a| drivers[a].2 + 1).max().unwrap_or(0);
        let vid = comp.vid(n, 1);
        let mut sources: Vec<_> = args
            .iter()
            .map(|a| (drivers[a].0, drivers[a].1.clone()))
            .collect();
        // Internal operations stay local to this LUT. Keep the final
        // driver name so outputs and downstream probes retain their IDs.
        let ports = carry::ports(tt).filter(|_| grid == Grid::Compact);
        let id = if let Some([a, b, g]) = ports {
            // Prefer the previous stage as C. For a seed, use the
            // earlier of the two interchangeable inputs.
            let parent = |i: usize| {
                sources[i]
                    .0
                    .checked_sub(pins.len())
                    .filter(|&v| graph.carries.contains(v))
            };
            let (cin, prop) = if parent(a).is_some()
                || (parent(b).is_none() && drivers[&args[a]].2 < drivers[&args[b]].2)
            {
                (a, b)
            } else {
                (b, a)
            };
            let prev = parent(cin);
            let id = pins.len() + graph.cells.len();
            let ins = [cin, g, prop].map(|i| {
                graph.edges.push((sources[i].0, id));
                sources[i].1.clone()
            });
            graph.carries.insert(graph.cells.len(), prev);
            graph.cells.push(carry::cell(vid.clone(), ins.into()));
            id
        } else if let Some(order) = selector_ports(tt) {
            let id = pins.len() + graph.cells.len();
            let ins = order.map(|i| {
                graph.edges.push((sources[i].0, id));
                sources[i].1.clone()
            });
            graph.cells.push(selector(vid.clone(), ins.into())?);
            id
        } else if let Some(ops) = factor(tt) {
            for (i, &Op(a, b, t)) in ops.iter().enumerate() {
                let name = if i + 1 == ops.len() {
                    vid.clone()
                } else {
                    format!("{vid}:t{i}")
                };
                let id = graph.push(pins.len(), name.clone(), [&sources[a], &sources[b]], &t)?;
                sources.push((id, name));
            }
            sources.last().unwrap().0
        } else {
            graph.push(pins.len(), vid.clone(), &sources, tt)?
        };
        graph.ranges.insert(n.clone(), begin..graph.cells.len());
        drivers.insert(n, (id, vid, depth));
        graph.depth = graph.depth.max(depth);
    }
    // Q is a source for placement and timing. D is a separate sink,
    // so a feedback edge never recurses through the logical evaluator.
    for (k, l) in regs.iter().enumerate() {
        let id = pins.len() + k;
        if let Some(en) = enabled.get(l.input.as_str()) {
            graph.registers.push(None);
            graph.edges.push((pins.len() - 1, id));
            graph.cells[k].ins.push(CLOCK.into());
            for n in [en.write, en.select] {
                let (src, driver, depth) = &drivers[n];
                graph.depth = graph.depth.max(depth + 1);
                graph.edges.push((*src, id));
                graph.cells[k].ins.push(driver.clone());
            }
            continue;
        }
        let tie = consts.get(&l.input).copied();
        let (src, d) = if tie.is_some() {
            (id, String::new())
        } else {
            let (src, d, _) = &drivers[&l.input];
            (*src, d.clone())
        };
        graph.registers.push(tie);
        graph.edges.extend([(src, id), (pins.len() - 1, id)]);
        graph.cells[k].ins = vec![d, CLOCK.into()];
    }
    for (j, n) in comp.pos.iter().enumerate() {
        if let Some(c) = consts.get(n) {
            graph.outputs.push(Driver::Constant(*c));
        } else {
            let (id, driver, _) = &drivers[n];
            graph.edges.push((*id, inputs + j));
            graph.outputs.push(Driver::Net(driver.clone()));
        }
    }
    Ok(graph)
}

impl Graph {
    fn push<'a>(
        &mut self,
        pins: usize,
        vid: String,
        sources: impl IntoIterator<Item = &'a (usize, String)>,
        tt: &[bool],
    ) -> Result<usize, HdlError> {
        let id = pins + self.cells.len();
        let mut ins = Vec::new();
        for (src, name) in sources {
            self.edges.push((*src, id));
            ins.push(name.clone());
        }
        self.cells.push(cell(vid, ins, tt, self.grid)?);
        Ok(id)
    }
    pub fn build(
        self,
        comp: &Compiler,
        pins: &[Point],
        options: &PlanOptions,
        lanes: Option<&super::lanes::Map>,
        search: &mut Search,
    ) {
        let report = &mut search.report;
        let mut best = None;
        // Widen one dimension at a time before paying for more space
        // on every axis. Larger spacings also guarantee escape stubs.
        let portfolio = [
            ((0, 0, 0), 0),
            ((0, 0, 0), 1),
            ((0, 0, 1), 1),
            ((1, 0, 1), 1),
            ((1, 1, 0), 1),
            ((1, 1, 1), 1),
            ((2, 1, 1), 1),
            ((1, 1, 2), 1),
            ((1, 2, 1), 1),
            ((2, 2, 2), 2),
            ((3, 3, 3), 2),
            ((4, 4, 4), 2),
            ((6, 6, 6), 2),
        ];
        let regular;
        let compact;
        let portfolio: &[Trial] = match (lanes, self.grid) {
            (Some(map), Grid::Compact) => {
                compact = map.compact(self.carries.has_stacks(), self.rear);
                &compact
            }
            // The socket uses the same six-block pitch for every word.
            // Reserve the panel fanout independently of the gap between
            // the repeated lanes and the control cluster behind them.
            (Some(_), Grid::Stacked) if self.fixed => &[
                ((2, 2, 2), 3),
                ((3, 2, 2), 3),
                ((2, 2, 2), 4),
                ((2, 2, 3), 3),
                ((3, 2, 3), 3),
                ((4, 2, 3), 4),
            ]
            .map(Trial::socket),
            (Some(_), _) => {
                regular = super::lanes::PORTFOLIO.map(Trial::regular);
                &regular
            }
            // Enough room for fixed escape stubs on every terminal.
            // Vary panel clearance first, then widen one horizontal axis.
            // A fixed memory interface needs more clearance at the
            // front. Start with one extra refinement pass, then trade
            // local packing for earlier clock branches on wider grids.
            (None, Grid::Stacked) if self.fixed => &[
                ((2, 2, 2), 4),
                ((2, 2, 2), 3),
                ((2, 2, 3), 3),
                ((3, 2, 3), 4),
                ((3, 2, 2), 3),
                ((2, 2, 3), 4),
            ]
            .map(Trial::regular),
            (None, Grid::Stacked) => &[
                ((2, 2, 2), 3),
                ((2, 2, 2), 2),
                ((3, 2, 2), 3),
                ((2, 2, 3), 3),
            ]
            .map(Trial::regular),
            (None, _) => &portfolio.map(Trial::regular),
        };
        for &trial in portfolio {
            let Trial {
                spacing, clearance, ..
            } = trial;
            if lanes.is_none()
                && spacing.0 >= 2
                && spacing.1 >= 2
                && spacing.2 >= 2
                && best.is_some()
            {
                break;
            }
            report.attempts += 1;
            let mut placed = match self.try_build(comp, pins, trial, lanes) {
                Ok(p) => p,
                Err(e) => {
                    search.last_error = Some(e);
                    continue;
                }
            };
            let ((x, y, z), (u, v, w)) = placed.build.bounds();
            let volume = [(u, x), (v, y), (w, z)]
                .into_iter()
                .map(|(hi, lo)| (i64::from(hi) - i64::from(lo) + 1) as u64)
                .product();
            let candidate = Candidate {
                spacing: trial.minimum_spacing(),
                clearance,
                blocks: placed.build.cells.len(),
                volume,
                delay_gt: placed
                    .critical_path
                    .last()
                    .map_or(0, |&a| placed.arcs[a].arrival_gt),
                clock_gt: placed.clock_delay_gt,
                row_pitch: self.grid.row_steps() * self.grid.rise(),
            };
            let over = options.max_volume.is_some_and(|v| v < volume)
                || options.max_delay_gt.is_some_and(|d| d < candidate.delay_gt);
            let key = candidate.key(options.objective);
            let idx = report.candidates.len();
            report.candidates.push(candidate);
            if over {
                continue;
            }
            if (search.best.is_none() && best.is_none())
                || key < report.candidates[report.selected].key(options.objective)
            {
                report.selected = idx;
                report.arcs = std::mem::take(&mut placed.arcs);
                report.critical_path = std::mem::take(&mut placed.critical_path);
                report.sites = std::mem::take(&mut placed.sites);
                report.runs = std::mem::take(&mut placed.runs);
                report.enabled_registers = self
                    .enabled
                    .keys()
                    .map(|&k| self.cells[k].vid.clone())
                    .collect();
                best = Some(placed);
            }
            if options.objective == Objective::FirstFit {
                break;
            }
        }
        if let Some(placed) = best {
            search.best = Some((self, placed));
        }
    }
    fn try_build(
        &self,
        comp: &Compiler,
        pins: &[Point],
        trial: Trial,
        lanes: Option<&super::lanes::Map>,
    ) -> Result<Placement, HdlError> {
        let (x, y, z) = trial.spacing;
        let clearance = trial.clearance;
        let pad = x.min(y).min(z);
        let sizes = self
            .cells
            .iter()
            .map(|c| {
                (
                    c.span.0 + 1 + x,
                    c.span.1 + 2 + y,
                    c.span.2.max(c.span.0.min(2)) + 1 + z,
                )
            })
            .collect::<Vec<_>>();
        let mut placement = Placement::default();
        let timed = (lanes.is_none() || self.fixed) && self.grid == Grid::Stacked;
        let pos = if let Some(map) = lanes {
            map.place(self, pins, &sizes, trial, &mut placement.runs)
        } else {
            let mut pos = if timed {
                placement::timed(
                    pins,
                    &sizes,
                    &self.edges,
                    self.registers.len(),
                    pins.len() - 1,
                    if self.fixed && trial.spacing == (2, 2, 2) {
                        4
                    } else {
                        3
                    },
                )
            } else {
                placement::place(pins, &sizes, &self.edges)
            };
            for p in &mut pos {
                p.0 += clearance;
            }
            pos
        };
        // Only the data pins move. The clock and lamps stay on the
        // original face, with the same row and column ordering.
        let inputs = comp.pis.len() - self.registers.len();
        let mut rear_pins;
        let mut space = Space::new(self.grid);
        space.early_clock = self.fixed && (lanes.is_some() || trial.spacing.2 == 3);
        let pins = if self.rear {
            let end = pos
                .iter()
                .zip(&self.cells)
                .map(|(p, c)| p.0 + c.span.0)
                .chain(
                    placement
                        .runs
                        .iter()
                        .map(|run| self.grid.lattice(run.start).0),
                )
                .max()
                .unwrap_or(1);
            let rear = end + if pad >= 2 { 2 } else { 1 };
            space.rear = Some(rear);
            rear_pins = pins.to_vec();
            for pin in &mut rear_pins[..inputs] {
                pin.0 = rear;
            }
            &rear_pins[..]
        } else {
            pins
        };
        let mut frames = super::orient::orient(&self.cells, &pos, pins, &self.edges, pad < 2);
        if let Some(map) = lanes {
            map.align(self, &pos, &mut frames);
        }
        let b = &mut placement.build;
        let mut clock_taps = Vec::new();
        let mut nets = BTreeMap::<String, Net>::new();
        for (i, &p) in pins.iter().enumerate() {
            let (x, y, z) = self.grid.at(p);
            let step = if self.rear && i < inputs { 1 } else { -1 };
            space.port(p, (step, 0, 0));
            if timed {
                debug_assert!(pad >= 2 && clearance >= 2);
                space.escape(p, 1);
            }
            if i >= inputs + self.outputs.len() {
                put(b, (0, y, z), LEVER)?;
                put(b, (1, y, z), "minecraft:orange_concrete")?;
                put(b, (2, y - 1, z), "minecraft:orange_concrete")?;
                put(b, (2, y, z), &repeater("west"))?;
                nets.entry(CLOCK.into()).or_default().source = Some((p, 15));
                placement.clock = Some((0, y, z));
            } else if i < inputs {
                let n = &comp.pis[i];
                let vid = comp.vid(n, 1);
                let rail = comp.rail_of(n);
                let color = [
                    "minecraft:cyan_concrete",
                    "minecraft:pink_concrete",
                    "minecraft:yellow_concrete",
                ][(p.2 / 2) as usize % 3];
                let lever = (x + 3 * step, y, z);
                let face = if self.rear { "east" } else { "west" };
                put(b, lever, &LEVER.replace("west", face))?;
                put(b, (x + 2 * step, y, z), color)?;
                put(b, (x + step, y - 1, z), color)?;
                put(b, (x + step, y, z), &repeater(face))?;
                nets.entry(vid.clone()).or_default().source = Some((p, 15));
                placement.probes.insert(vid, self.grid.at(p));
                placement.probes.insert(rail.clone(), self.grid.at(p));
                placement.levers.push((rail, lever));
            } else {
                let j = i - inputs;
                put(b, (0, y, z), LAMP)?;
                match &self.outputs[j] {
                    Driver::Net(net) => {
                        put(b, (1, y, z), "minecraft:lime_concrete")?;
                        put(b, (2, y - 1, z), "minecraft:lime_concrete")?;
                        put(b, (2, y, z), &repeater("east"))?;
                        space.weak_sink(p);
                        nets.entry(net.clone()).or_default().sinks.push(p);
                        placement
                            .probes
                            .insert(comp.vid(&comp.pos[j], 1), self.grid.at(p));
                    }
                    Driver::Constant(v) => put(
                        b,
                        (1, y, z),
                        if *v == 1 {
                            "minecraft:redstone_block"
                        } else {
                            "minecraft:stone"
                        },
                    )?,
                }
            }
        }
        for (k, ((c, lo), f)) in self
            .cells
            .iter()
            .zip(pos)
            .zip(frames.iter().copied())
            .enumerate()
        {
            let base = f.origin;
            let anchor = offset(self.grid.at(base), (0, -1, 0));
            let out = f.at(c.output);
            // Seal both gate faces. Otherwise a stair can connect to an
            // internal wire even when both of its endpoints are outside.
            let span = f.along(c.span);
            let hi = offset(lo, (span.0.abs(), span.1, span.2.abs()));
            space.reserve(lo, hi);
            self.carries.reserve(k, &frames, &mut space)?;
            let group = lanes.and_then(|map| map.groups[k]);
            placement.sites.push(super::CellSite {
                signal: c.vid.clone(),
                min: offset(self.grid.at(lo), (0, -1, 0)),
                // Include the rising wires assigned to the lower tap.
                max: offset(
                    self.grid.at(hi),
                    (0, if self.carries.feeds_next(k) { 3 } else { 0 }, 0),
                ),
                group,
            });
            for (i, n) in c.ins.iter().enumerate() {
                if i == 0 && self.carries.below(k).is_some() {
                    continue;
                }
                let p = f.at(c.input(i));
                if i == 0 && k < self.registers.len() {
                    let rail = comp.rail_of(&comp.pis[inputs + k]);
                    placement.probes.insert(rail, self.grid.at(out));
                    placement
                        .probes
                        .insert(format!("dff{k}.q"), self.grid.at(out));
                    let (d, clock) = if let Some(signal) = self.enabled.get(&k) {
                        let d = offset(anchor, f.along(register::ENABLED_D));
                        placement.probes.insert(signal.clone(), d);
                        b.labels.insert(d, signal.clone());
                        (d, 0)
                    } else {
                        (offset(self.grid.at(p), (1, 0, 0)), 1)
                    };
                    placement.probes.insert(format!("dff{k}.d"), d);
                    let clock_pin = f.at(c.input(clock));
                    space.weak_sink(clock_pin);
                    clock_taps.push((clock_pin, f));
                    placement.probes.insert(
                        format!("dff{k}.clk"),
                        offset(self.grid.at(clock_pin), f.along((7, 0, 0))),
                    );
                    if let Some(value) = self.registers[k] {
                        put(
                            b,
                            self.grid.at(p),
                            if value == 0 {
                                "minecraft:stone"
                            } else {
                                "minecraft:redstone_block"
                            },
                        )?;
                        continue;
                    }
                }
                nets.entry(n.clone()).or_default().sinks.push(p);
                if c.halves.is_none()
                    && c.b
                        .cells
                        .get(&(-2, 1, 3 * c.pitch * i as i32))
                        .is_some_and(|s| s == &repeater("west"))
                {
                    space.weak_sink(p);
                }
                if c.halves.is_some() && i == 6 {
                    space.port(p, f.along((-1, 0, 0)));
                    space.port(p, f.along((0, 0, -1)));
                } else {
                    space.port(p, f.forward);
                }
                if pad >= 2 {
                    space.escape(p, -1);
                }
            }
            if let Some(halves) = &c.halves {
                for (i, name) in halves.iter().enumerate() {
                    let contact = offset(anchor, f.along((0, 1 + 2 * i as i32, 3)));
                    placement.probes.insert(name.clone(), contact);
                    b.labels.insert(contact, name.clone());
                }
            }
            space.port(out, f.along((-1, 0, 0)));
            if self.enabled.contains_key(&k) {
                // The feedback lead and clock inverter flank this Q port.
                space.port(out, f.side);
                space.port(out, f.along((0, 0, -1)));
            }
            if c.halves.is_some() {
                // Keep the output ramp free of side exits.
                space.port(out, f.side);
                space.port(out, f.along((0, 0, -1)));
                // A conducting support above the middle of the
                // descent would prevent the upper input reaching Q.
                space.port(f.at((1, 2, 1)), f.along((0, 0, -1)));
            }
            // A side exit here would run parallel to the internal bus.
            if (c.span.2 > 0 && c.output.2 == 0) || self.carries.contains(k) {
                space.port(out, f.side);
            }
            if pad >= 2 {
                space.escape(out, 1);
            }
            nets.entry(c.vid.clone()).or_default().source = Some((out, c.strength));
            placement
                .probes
                .entry(c.vid.clone())
                .or_insert(self.grid.at(out));
            for (&p, state) in &c.b.cells {
                put(b, offset(anchor, f.along(p)), &f.state(state))?;
            }
            for (&p, wire) in &c.b.labels {
                b.labels
                    .insert(offset(anchor, f.along(p)), format!("{}:{wire}", c.vid));
            }
        }
        if let Some(map) = lanes {
            map.reserve(&mut space, &mut placement.runs)?;
        }
        let mut jobs: Vec<_> = nets.into_iter().collect();
        jobs.sort_by_key(|(_, n)| std::cmp::Reverse(n.sinks.len()));
        if timed {
            space.timed_clock = jobs.iter().position(|(n, _)| n == CLOCK).map(|i| i as u32);
        }
        let mut branch = space.route_all(b, &jobs)?;
        super::lanes::mark_runs(b, &placement.runs)?;
        if !clock_taps.is_empty() {
            placement.clock_delay_gt = register::balance(self.grid, b, &branch, &clock_taps)?;
        }
        for d in branch.values_mut() {
            *d *= 2;
        }
        self.time(comp, pins, &frames, &branch, &mut placement);
        Ok(placement)
    }
}

impl Graph {
    // Arrival at a wire's source includes the driving cell. Cut at all
    // registers and walk combinational cells in topological order.
    fn time(
        &self,
        comp: &Compiler,
        pins: &[Point],
        frames: &[super::orient::Frame],
        branch: &HashMap<Point, u32>,
        placed: &mut Placement,
    ) {
        let registers = self.registers.len();
        let inputs = comp.pis.len() - registers;
        let mut arrivals = HashMap::new();
        for name in &comp.pis[..inputs] {
            arrivals.insert(comp.vid(name, 1), (2, None));
        }
        for reg in &self.cells[..registers] {
            arrivals.insert(reg.vid.clone(), (reg.gate_gt, None));
        }
        let mut parents = Vec::new();
        let mut longest = None;
        let mut connect =
            |source: &str,
             sink: String,
             p: Point,
             gate_gt: u32,
             arrivals: &HashMap<String, (u32, Option<usize>)>| {
                let (at, parent) = arrivals[source];
                let wire_gt = branch[&p];
                let arrival_gt = at + wire_gt + gate_gt;
                let index = parents.len();
                parents.push(parent);
                placed.arcs.push(TimingArc {
                    source: source.to_owned(),
                    sink,
                    position: self.grid.at(p),
                    wire_gt,
                    gate_gt,
                    arrival_gt,
                });
                (arrival_gt, Some(index))
            };
        for (k, cell) in self.cells.iter().enumerate().skip(registers) {
            let mut best = (0, None);
            // Every tap sees the seed and all set/cancel inputs up to
            // its own level. Intermediate comparators evaluate in parallel.
            let mut src = k;
            loop {
                let c = &self.cells[src];
                let below = self.carries.below(src);
                for (i, net) in c.ins.iter().enumerate().skip(usize::from(below.is_some())) {
                    let arc = connect(
                        net,
                        cell.vid.clone(),
                        frames[src].at(c.input(i)),
                        if cell.halves.is_some() && i != 6 {
                            6
                        } else {
                            cell.gate_gt
                        },
                        &arrivals,
                    );
                    best = best.max(arc);
                }
                let Some(prev) = below else { break };
                src = prev;
            }
            arrivals.insert(cell.vid.clone(), best);
        }
        for (k, tie) in self.registers.iter().enumerate() {
            if tie.is_none() {
                let reg = &self.cells[k];
                if self.enabled.contains_key(&k) {
                    // Q recirculates locally through the same selector as
                    // the external data input. Each path ends at master D.
                    for (source, port) in [
                        (&reg.vid, reg.output),
                        (&reg.ins[1], reg.input(1)),
                        (&reg.ins[2], reg.input(2)),
                    ] {
                        let end = connect(
                            source,
                            format!("dff{k}.d"),
                            frames[k].at(port),
                            register::SELECT_GT,
                            &arrivals,
                        );
                        longest = longest.max(Some(end));
                    }
                    continue;
                }
                let end = connect(
                    &reg.ins[0],
                    format!("dff{k}.d"),
                    frames[k].at(reg.input(0)),
                    0,
                    &arrivals,
                );
                longest = longest.max(Some(end));
            }
        }
        for (j, driver) in self.outputs.iter().enumerate() {
            if let Driver::Net(source) = driver {
                let end = connect(
                    source,
                    format!("out:{}", comp.pos[j]),
                    pins[inputs + j],
                    0,
                    &arrivals,
                );
                longest = longest.max(Some(end));
            }
        }
        let mut at = longest.and_then(|(_, i)| i);
        while let Some(i) = at {
            placed.critical_path.push(i);
            at = parents[i];
        }
        placed.critical_path.reverse();
    }
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use crate::verify::simulate;

    fn check_stack(
        cell: &Cell,
        pitch: i32,
        expected: impl Fn(usize) -> bool,
        delay: impl Fn(i32) -> u32,
    ) {
        let out_z = 3 * cell.output.2;
        for level in [2, 15] {
            // The weakest legal sink has power 2. Each extra dust costs one.
            let left = -3 - (15 - level);
            let mut build = Build::default();
            for y in [0, pitch, pitch * 2] {
                for (&p, state) in &cell.b.cells {
                    put(&mut build, offset(p, (0, y, 0)), state).unwrap();
                }
                for z in [0, 3, 6] {
                    put(&mut build, (left - 2, y + 1, z), LEVER).unwrap();
                    put(
                        &mut build,
                        (left - 1, y + 1, z),
                        "minecraft:orange_concrete",
                    )
                    .unwrap();
                    for x in left..=-3 {
                        put(&mut build, (x, y, z), "minecraft:orange_concrete").unwrap();
                        put(&mut build, (x, y + 1, z), DUST).unwrap();
                    }
                }
                put(&mut build, (3, y, out_z), "minecraft:lime_concrete").unwrap();
                put(&mut build, (3, y + 1, out_z), DUST).unwrap();
            }
            for orientation in 0..8 {
                let frame = cell.frame((0, 0, 0), orientation);
                let mut rotated = Build::default();
                for (&p, state) in &build.cells {
                    put(&mut rotated, frame.along(p), &frame.state(state)).unwrap();
                }
                let mut sim = simulate(&rotated, 1000).unwrap();
                sim.sim.discard_recording();
                let mut last = 0usize;
                for i in 1usize..=512 {
                    let n = i % 512;
                    let bits = n ^ (n >> 1);
                    let bit = (last ^ bits).trailing_zeros() as i32;
                    let (x, y, z) = frame.along((left - 2, pitch * (bit / 3) + 1, 3 * (bit % 3)));
                    sim.use_block(x, y, z);
                    for tick in 1..=8 {
                        sim.run_gt(1);
                        let sample = if tick < delay(bit % 3) { last } else { bits };
                        for row in 0..3 {
                            let (x, y, z) = frame.along((3, row * pitch + 1, out_z));
                            let enabled = expected((sample >> (3 * row)) & 7);
                            let power = if enabled { i32::from(cell.strength) } else { 0 };
                            assert_eq!(sim.power(x,y,z),power,"level {level} orientation {orientation} row {row} tick {tick} inputs {bits:09b}");
                        }
                    }
                    last = bits;
                }
            }
        }
    }

    #[test]
    fn stacked_minterms_settle_in_four_ticks() {
        for mask in 0..8 {
            let cell = clause(
                "f".into(),
                ["a", "b", "c"].map(String::from).into(),
                mask,
                true,
            )
            .unwrap();
            assert_eq!(cell.span, (2, 0, 2));
            assert_eq!(cell.gate_gt, 4);
            check_stack(&cell, 3, |n| n == mask, |_| 4);
        }
    }

    #[test]
    fn selector_switches_and_passes_data_in_four_ticks() {
        let cell = selector("mux".into(), ["a", "sel", "b"].map(String::from).into()).unwrap();
        assert_eq!(cell.gate_gt, 4);
        for pitch in [2, 4] {
            check_stack(
                &cell,
                pitch,
                |n| if n & 2 == 0 { n & 1 != 0 } else { n & 4 != 0 },
                |_| 4,
            );
        }
    }
}
