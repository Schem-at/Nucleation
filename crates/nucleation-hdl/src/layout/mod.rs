//! Port-driven placement for combinational panels.
mod place;
mod solve;

use crate::{blif, logic::Compiler, Compiled, HdlError, Stats};
use std::collections::BTreeMap;

/// Primary BLIF pin names mapped to (column, row) on a west-facing panel.
/// Coordinates are ordinal. Larger columns are to the right when looking
/// east, larger rows are higher. Equal coordinates on an axis align.
/// The compiler chooses block spacing and infers the inter-row connections.
pub type PortLayout = BTreeMap<String, (i32, i32)>;

/// Compile a combinational design with ordered input and output pins.
///
/// An empty layout uses [`crate::compile_blif`]. Otherwise provide each pin
/// exactly once. Each input row has one output to the right, with an optional
/// extra output above the panel. The current fabric has three input tracks
/// per row (including an optional signal from below) and one upward wire.
/// Infeasible constraints return [`HdlError::Layout`] instead of moving pins.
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
    let (nodes, consts) = blif::fold(&parsed)?;
    let const_nets = consts.len();
    let plan = solve::solve(&parsed, &nodes, &consts, layout)?;

    // Keep the independent original BLIF reference graph. In particular, do
    // not verify physical placement against its own inferred row truth tables.
    let mut comp = Compiler::new(&parsed.inputs, &parsed.outputs, nodes, consts);
    let mut outputs = Vec::new();
    for pin in &parsed.outputs {
        outputs.push((pin.clone(), comp.value(pin, 1)?));
    }
    comp.levelise();
    let placed = place::emit(&plan, &comp)?;
    let levers = parsed
        .inputs
        .iter()
        .map(|n| (comp.rail_of(n), placed.inputs[n]))
        .collect();
    let stats = Stats {
        prims: plan
            .rows
            .iter()
            .map(|r| 1 + usize::from(r.onward.is_some()))
            .sum(),
        levels: plan.rows.len() as i32,
        peephole_removed: 0,
        const_nets,
        blocks: placed.build.cells.len(),
        bounds: placed.build.bounds(),
    };
    Ok(Compiled {
        name: name.to_owned(),
        build: placed.build,
        probes: placed.probes,
        levers,
        inputs: parsed.inputs,
        outputs,
        latches: vec![],
        clock: None,
        comp,
        stats,
    })
}
