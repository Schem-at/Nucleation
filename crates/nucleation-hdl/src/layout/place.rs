//! Turn each live BLIF driver into an independently placeable gate.
//! A wire alias changes the name of a connection, never its position.
use super::{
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
    output: Point,
    extent: Point,
}
enum Driver {
    Net(String),
    Constant(u8),
}

pub(super) struct Graph {
    pub cells: Vec<Cell>,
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
    let last = 6 * (ins.len() as i32 - 1);
    for i in 0..ins.len() {
        let z = i as i32 * 6;
        row(&mut b, -2, z, &repeater("west"))?;
        if index & (1 << i) != 0 {
            put(&mut b, (-1, 1, z), "minecraft:red_concrete")?;
            put(&mut b, (0, 1, z), WALL)?;
        } else {
            row(&mut b, -1, z, DUST)?;
            row(&mut b, 0, z, DUST)?;
        }
    }
    for z in 0..=last {
        row(&mut b, 1, z, DUST)?;
    }
    let mid = last / 2;
    if invert {
        row(&mut b, 2, mid, DUST)?;
        put(&mut b, (3, 1, mid), "minecraft:red_concrete")?;
        put(&mut b, (4, 1, mid), WALL)?;
        row(&mut b, 5, mid, &repeater("west"))?;
    } else {
        row(&mut b, 2, mid, &repeater("west"))?;
    }
    let end = if invert { 2 } else { 1 };
    Ok(Cell {
        vid,
        ins,
        b,
        output: (end, 0, mid / 3),
        extent: (end - 1, 0, last / 3),
    })
}

// Two mirror-image subtractors compare a shared dust line with its
// adjacent tap. Exactly one active input gives a difference of two on
// the opposite side. Equal inputs give zero on both sides.
fn parity(vid: String, ins: Vec<String>, invert: bool) -> Result<Cell, HdlError> {
    let mut b = Build::default();
    for z in 0..=6 {
        row(&mut b, -1, z, DUST)?;
    }
    for z in [0, 6] {
        row(&mut b, -2, z, &repeater("west"))?;
        row(&mut b, 0, z, DUST)?;
    }
    for z in [1, 5] {
        row(
            &mut b,
            0,
            z,
            "minecraft:comparator[facing=west,mode=subtract,powered=false]",
        )?;
        row(&mut b, 1, z, &repeater("west"))?;
    }
    for z in 1..=5 {
        row(&mut b, 2, z, DUST)?;
    }
    row(&mut b, 3, 3, DUST)?;
    if invert {
        put(&mut b, (4, 1, 3), "minecraft:red_concrete")?;
        put(&mut b, (5, 1, 3), WALL)?;
    } else {
        row(&mut b, 4, 3, DUST)?;
        row(&mut b, 5, 3, &repeater("west"))?;
    }
    Ok(Cell {
        vid,
        ins,
        b,
        output: (2, 0, 1),
        extent: (1, 0, 2),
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
        output: (x_end / 3, 2, out_z / 3),
        extent: (x_end / 3 - 1, 2, out_z / 3),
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
        let id = pins.len() + graph.cells.len();
        let mut depth = 0;
        let mut ins = Vec::new();
        for a in args {
            let (j, s, l) = &drivers[a];
            graph.edges.push((*j, id));
            depth = depth.max(*l + 1);
            ins.push(s.clone());
        }
        let vid = comp.vid(n, 1);
        drivers.insert(n, (id, vid.clone(), depth));
        graph.depth = graph.depth.max(depth);
        graph.cells.push(cell(vid, ins, tt)?);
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
    pub fn build(&self, comp: &Compiler, pins: &[Point]) -> Result<Placement, HdlError> {
        let mut last = None;
        // Try tight packing first. At wider separations reserve an
        // additional escape segment at every terminal before routing.
        for pad in [0, 1, 2, 3, 4, 6] {
            match self.try_build(comp, pins, pad) {
                Ok(build) => return Ok(build),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap())
    }
    fn try_build(&self, comp: &Compiler, pins: &[Point], pad: i32) -> Result<Placement, HdlError> {
        let sizes = self
            .cells
            .iter()
            .map(|c| {
                (
                    c.output.0 + 3 + pad,
                    c.extent.1 + 2 + pad,
                    c.extent.2 + 2 + pad,
                )
            })
            .collect::<Vec<_>>();
        let pos = placement::place(pins, &sizes, &self.edges);
        let mut placement = Placement::default();
        let b = &mut placement.build;
        let mut space = Space::default();
        let mut nets = BTreeMap::<String, Net>::new();
        for (i, &p) in pins.iter().enumerate() {
            let (_, y, z) = scale(p);
            space.port(p, -1);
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
                nets.entry(vid.clone()).or_default().source = Some(p);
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
        for (c, lo) in self.cells.iter().zip(pos) {
            let base = offset(lo, (1, 0, 0));
            let anchor = offset(scale(base), (0, -1, 0));
            let out = offset(base, c.output);
            // Seal both gate faces. Otherwise a stair can connect to an
            // internal wire even when both of its endpoints are outside.
            space.reserve(lo, offset(base, offset(c.extent, (1, 0, 0))));
            for (i, n) in c.ins.iter().enumerate() {
                let p = offset(base, (-1, 0, 2 * i as i32));
                nets.entry(n.clone()).or_default().sinks.push(p);
                space.port(p, 1);
                if pad >= 2 {
                    space.escape(p, -1);
                }
            }
            space.port(out, -1);
            if pad >= 2 {
                space.escape(out, 1);
            }
            nets.entry(c.vid.clone()).or_default().source = Some(out);
            placement.probes.entry(c.vid.clone()).or_insert(scale(out));
            for (&p, state) in &c.b.cells {
                put(b, offset(anchor, p), state)?;
            }
            for (&p, wire) in &c.b.labels {
                b.labels
                    .insert(offset(anchor, p), format!("{}:{wire}", c.vid));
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
