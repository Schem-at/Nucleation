//! Turn each live BLIF driver into an independently placeable gate.
//! A wire alias changes the name of a connection, never its position.
use super::{
    factor::{factor, Op},
    offset, placement, put,
    route::{Net, Space},
    scale, Point,
};
use crate::{
    blif::Node,
    logic::{qm, Compiler, MAX_TERMS},
    pla::{repeater, Pla, Stage, DUST},
    Build, HdlError,
};
use std::collections::{BTreeMap, HashMap, HashSet};
const LAMP: &str = "minecraft:redstone_lamp[lit=false]";
const LEVER: &str = "minecraft:lever[face=wall,facing=west,powered=false]";

pub(super) struct Cell {
    vid: String,
    ins: Vec<String>,
    b: Build,
    // Lattice coordinates relative to the gate's input face.
    pub(super) pitch: i32,
    strength: u8,
    pub(super) output: Point,
    // Inclusive span between the outermost ports in lattice steps.
    pub(super) span: Point,
}
enum Driver {
    Net(String),
    Constant(u8),
}

pub(super) struct Graph {
    cells: Vec<Cell>,
    pub prims: usize,
    pub depth: i32,
    pub aliases: usize,
    edges: Vec<(usize, usize)>,
    outputs: Vec<Driver>,
}
#[derive(Default)]
pub(super) struct Placement {
    pub build: Build,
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
            pitch: 1,
            strength: 11,
            output: (0, 0, 0),
            span: (1, 0, 1),
        });
    }
    // Turn the inversion torches inward. A straight dust lead can
    // drive their supports directly. Positive literals on the shared
    // bus still need a diode to prevent backfeeding their inputs.
    if ins.len() == 2 && invert {
        for (mask, z, tap, facing) in [(1, 0, 1, "south"), (2, 3, 2, "north")] {
            if index & mask != 0 {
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
                row(&mut b, 0, z, DUST)?;
            }
            row(&mut b, 0, tap, DUST)?;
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
            pitch: 1,
            strength: 15,
            output: (1, 0, 0),
            span: (2, 0, 1),
        });
    }
    let last = 3 * (ins.len() as i32 - 1);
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
        pitch: 1,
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
            pitch: 1,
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
        pitch: 1,
        strength: 15,
        output: (2, 0, 0),
        span: (3, 0, 1),
    })
}

fn cell(vid: String, ins: Vec<String>, tt: &[bool]) -> Result<Cell, HdlError> {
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
        pitch: 2,
        strength: 15,
        output: (x_end / 3, 2, out_z / 3),
        span: (x_end / 3 + 1, 2, out_z / 3),
    })
}

pub(super) fn netlist(
    comp: &Compiler,
    nodes: &[(String, Node)],
    consts: &HashMap<String, u8>,
    pins: &[Point],
) -> Result<Graph, HdlError> {
    let mut live: HashSet<&str> = comp.pos.iter().map(String::as_str).collect();
    for (name, (args, _, _)) in nodes.iter().rev() {
        if live.contains(name.as_str()) {
            live.extend(args.iter().map(String::as_str));
        }
    }
    let mut graph = Graph {
        cells: vec![],
        prims: 0,
        edges: vec![],
        outputs: vec![],
        depth: 0,
        aliases: 0,
    };
    let mut drivers = HashMap::new();
    for (i, n) in comp.pis.iter().enumerate() {
        drivers.insert(n, (i, comp.vid(n, 1), 0));
    }
    for (n, (args, tt, _)) in nodes {
        if !live.contains(n.as_str()) {
            continue;
        }
        if tt == &[false, true] {
            drivers.insert(n, drivers[&args[0]].clone());
            graph.aliases += 1;
            continue;
        }
        graph.prims += 1;
        let depth = args.iter().map(|a| drivers[a].2 + 1).max().unwrap_or(0);
        let vid = comp.vid(n, 1);
        let mut sources: Vec<_> = args
            .iter()
            .map(|a| (drivers[a].0, drivers[a].1.clone()))
            .collect();
        // Internal operations stay local to this LUT. Keep the final
        // driver name so outputs and downstream probes retain their IDs.
        let id = if let Some(ops) = factor(tt) {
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
        drivers.insert(n, (id, vid, depth));
        graph.depth = graph.depth.max(depth);
    }
    for (j, n) in comp.pos.iter().enumerate() {
        if let Some(c) = consts.get(n) {
            graph.outputs.push(Driver::Constant(*c));
        } else {
            let (id, driver, _) = &drivers[n];
            graph.edges.push((*id, comp.pis.len() + j));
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
        self.cells.push(cell(vid, ins, tt)?);
        Ok(id)
    }
    pub fn build(&self, comp: &Compiler, pins: &[Point]) -> Result<Placement, HdlError> {
        let mut last = None;
        // Try tight packing first. At wider separations reserve an
        // additional escape segment at every terminal before routing.
        for (pad, clearance) in [(0, 0), (0, 1), (1, 1), (2, 2), (3, 2), (4, 2), (6, 2)] {
            match self.try_build(comp, pins, pad, clearance) {
                Ok(build) => return Ok(build),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap())
    }
    fn try_build(
        &self,
        comp: &Compiler,
        pins: &[Point],
        pad: i32,
        clearance: i32,
    ) -> Result<Placement, HdlError> {
        let sizes = self
            .cells
            .iter()
            .map(|c| {
                (
                    c.span.0 + 1 + pad,
                    c.span.1 + 2 + pad,
                    c.span.2.max(c.span.0.min(2)) + 1 + pad,
                )
            })
            .collect::<Vec<_>>();
        let mut pos = placement::place(pins, &sizes, &self.edges);
        for p in &mut pos {
            p.0 += clearance;
        }
        let frames = super::orient::orient(&self.cells, &pos, pins, &self.edges, pad < 2);
        let mut placement = Placement::default();
        let b = &mut placement.build;
        let mut space = Space::default();
        let mut nets = BTreeMap::<String, Net>::new();
        for (i, &p) in pins.iter().enumerate() {
            let (_, y, z) = scale(p);
            space.port(p, (-1, 0, 0));
            if i < comp.pis.len() {
                let n = &comp.pis[i];
                let vid = comp.vid(n, 1);
                let rail = comp.rail_of(n);
                let color = [
                    "minecraft:cyan_concrete",
                    "minecraft:pink_concrete",
                    "minecraft:yellow_concrete",
                ][(p.2 / 2) as usize % 3];
                put(b, (0, y, z), LEVER)?;
                put(b, (1, y, z), color)?;
                put(b, (2, y - 1, z), color)?;
                put(b, (2, y, z), &repeater("west"))?;
                nets.entry(vid.clone()).or_default().source = Some((p, 15));
                placement.probes.insert(vid, scale(p));
                placement.probes.insert(rail.clone(), scale(p));
                placement.levers.push((rail, (0, y, z)));
            } else {
                let j = i - comp.pis.len();
                put(b, (0, y, z), LAMP)?;
                match &self.outputs[j] {
                    Driver::Net(net) => {
                        put(b, (1, y, z), "minecraft:lime_concrete")?;
                        put(b, (2, y - 1, z), "minecraft:lime_concrete")?;
                        put(b, (2, y, z), &repeater("east"))?;
                        nets.entry(net.clone()).or_default().sinks.push(p);
                        placement.probes.insert(comp.vid(&comp.pos[j], 1), scale(p));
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
        for ((c, lo), f) in self.cells.iter().zip(pos).zip(frames) {
            let base = f.origin;
            let anchor = offset(scale(base), (0, -1, 0));
            let out = f.at(c.output);
            // Seal both gate faces. Otherwise a stair can connect to an
            // internal wire even when both of its endpoints are outside.
            let span = f.along(c.span);
            space.reserve(lo, offset(lo, (span.0.abs(), span.1, span.2.abs())));
            for (i, n) in c.ins.iter().enumerate() {
                let p = f.at(c.input(i));
                nets.entry(n.clone()).or_default().sinks.push(p);
                space.port(p, f.forward);
                if pad >= 2 {
                    space.escape(p, -1);
                }
            }
            space.port(out, f.along((-1, 0, 0)));
            // A side exit here would run parallel to the internal bus.
            if c.span.2 > 0 && c.output.2 == 0 {
                space.port(out, f.side);
            }
            if pad >= 2 {
                space.escape(out, 1);
            }
            nets.entry(c.vid.clone()).or_default().source = Some((out, c.strength));
            placement.probes.entry(c.vid.clone()).or_insert(scale(out));
            for (&p, state) in &c.b.cells {
                put(b, offset(anchor, f.along(p)), &f.state(state))?;
            }
            for (&p, wire) in &c.b.labels {
                b.labels
                    .insert(offset(anchor, f.along(p)), format!("{}:{wire}", c.vid));
            }
        }
        let mut jobs: Vec<_> = nets.into_iter().collect();
        jobs.sort_by_key(|(_, n)| std::cmp::Reverse(n.sinks.len()));
        for (label, net) in jobs {
            space.route(b, &label, &net)?;
        }
        Ok(placement)
    }
}
