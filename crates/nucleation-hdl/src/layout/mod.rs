//! Place the reachable BLIF graph behind fixed pins, then route it in 3D.
mod factor;
mod orient;
mod place;
mod placement;
mod route;

use crate::{blif, logic::Compiler, Build, Compiled, HdlError, Stats};
use std::collections::{BTreeMap, BTreeSet};

/// Primary BLIF pins mapped to (column, row) as seen facing east.
/// Coordinates are ordinal. Larger columns are to the right, larger rows
/// are higher. Only primary pins are constrained.
pub type PortLayout = BTreeMap<String, (i32, i32)>;
type Point = (i32, i32, i32);
fn offset(p: Point, q: Point) -> Point {
    (p.0 + q.0, p.1 + q.1, p.2 + q.2)
}
fn scale(p: Point) -> Point {
    (3 * p.0, 3 * p.1, 3 * p.2)
}
fn put(b: &mut Build, p: Point, s: &str) -> Result<(), HdlError> {
    if let Some(prev) = b.cells.insert(p, s.to_owned()) {
        return Err(HdlError::Layout(format!(
            "collision at {p:?} between {prev} and {s}"
        )));
    }
    Ok(())
}

fn pins(parsed: &blif::Blif, layout: &PortLayout) -> Result<Vec<Point>, HdlError> {
    let mut ports = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut cols = BTreeSet::new();
    let mut rows = BTreeSet::new();
    let mut positions = Vec::new();
    for n in parsed.inputs.iter().chain(&parsed.outputs) {
        let &(x, y) = layout
            .get(n)
            .ok_or_else(|| HdlError::Layout(format!("missing pin {n}")))?;
        if !ports.insert(n) || !used.insert((x, y)) {
            return Err(HdlError::Layout(format!(
                "duplicate pin or occupied position for {n} at ({x},{y})"
            )));
        }
        cols.insert(x);
        rows.insert(y);
        positions.push((x, y));
    }
    if let Some(n) = layout.keys().find(|k| !ports.contains(k)) {
        return Err(HdlError::Layout(format!("unknown pin {n}")));
    }
    Ok(positions
        .into_iter()
        .map(|(x, y)| {
            let i = cols.iter().position(|&a| a == x).unwrap() as i32;
            let j = rows.iter().position(|&a| a == y).unwrap() as i32;
            (1, 3 * j, 2 * i)
        })
        .collect())
}

/// Compile a combinational BLIF with a constrained I/O panel. An empty map
/// uses [`crate::compile_blif`]. Otherwise give every primary pin a unique
/// (column, row). Logic clusters are free to move in all three axes.
/// Signal dependencies come from the BLIF, including long-range fanout.
/// Use Yosys `synth -lut 3` for small lookup tables.
///
/// ```
/// use nucleation_hdl::{compile_blif_with_layout, PortLayout};
/// let layout = PortLayout::from([
///     ("x".into(), (0, 0)), ("s".into(), (1, 0)),
///     ("y".into(), (0, 1)), ("t".into(), (1, 1)),
/// ]);
/// let text=".inputs x y\n.outputs s t\n.names x s\n1 1\n.names x y t\n01 1\n10 1\n";
/// let design = compile_blif_with_layout(text, "panel", &layout)?;
/// assert!(design.levers[0].1.1 < design.levers[1].1.1);
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
pub fn compile_blif_with_layout(
    text: &str,
    name: &str,
    layout: &PortLayout,
) -> Result<Compiled, HdlError> {
    if layout.is_empty() {
        return crate::compile_blif(text, name);
    }
    let parsed = blif::parse_blif(text)?;
    if !parsed.latches.is_empty() || parsed.inputs.is_empty() || parsed.outputs.is_empty() {
        return Err(HdlError::Layout(
            "a pin panel needs combinational inputs and outputs".into(),
        ));
    }
    if parsed.nodes.iter().any(|(n, _)| parsed.inputs.contains(n)) {
        return Err(HdlError::Parse(
            "a primary input is also driven by logic".into(),
        ));
    }
    let pins = pins(&parsed, layout)?;
    let (nodes, consts) = blif::fold(&parsed)?;
    let const_nets = consts.len();
    let mut comp = Compiler::new(
        &parsed.inputs,
        &parsed.outputs,
        nodes.clone(),
        consts.clone(),
    );
    let mut outputs = Vec::new();
    for pin in &parsed.outputs {
        outputs.push((pin.clone(), comp.value(pin, 1)?));
    }
    comp.levelise();
    let graph = place::netlist(&comp, &nodes, &consts, &pins)?;
    let placed = graph.build(&comp, &pins)?;
    let stats = Stats {
        prims: graph.prims,
        levels: graph.depth,
        peephole_removed: graph.aliases,
        const_nets,
        blocks: placed.build.cells.len(),
        bounds: placed.build.bounds(),
    };
    Ok(Compiled {
        name: name.to_owned(),
        build: placed.build,
        probes: placed.probes,
        levers: placed.levers,
        inputs: parsed.inputs,
        outputs,
        latches: vec![],
        clock: None,
        comp,
        stats,
    })
}
