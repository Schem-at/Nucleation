//! Factor a combinational function across horizontal cuts in the requested
//! pin layout. Two assignments below a cut can share a wire value exactly
//! when *all* the outputs above it are identical functions of the inputs
//! still to come. Reduced ordered decision diagrams make that an ID test.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::PortLayout;
use crate::{
    blif::{Blif, Node},
    HdlError,
};

type Id = usize;
const FALSE: Id = 0;
const TRUE: Id = 1;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Branch {
    var: usize,
    child: [Id; 2],
}

struct Diagram {
    branches: Vec<Branch>,
    unique: HashMap<Branch, Id>,
    work: usize,
}

impl Diagram {
    fn new() -> Self {
        let terminal = Branch {
            var: usize::MAX,
            child: [FALSE, TRUE],
        };
        Self {
            branches: vec![terminal; 2],
            unique: HashMap::new(),
            work: 0,
        }
    }
    fn branch(&mut self, var: usize, child: [Id; 2]) -> Id {
        if child[0] == child[1] {
            return child[0];
        }
        let node = Branch { var, child };
        *self.unique.entry(node).or_insert_with(|| {
            self.branches.push(node);
            self.branches.len() - 1
        })
    }

    // Apply one arbitrary BLIF LUT, sharing subproblems within the LUT and
    // canonical nodes across the entire design. Do not expand a truth table
    // over the primary inputs, even for an unfavourable variable ordering.
    fn apply(
        &mut self,
        tt: &[bool],
        args: &[Id],
        memo: &mut HashMap<Vec<Id>, Id>,
    ) -> Result<Id, HdlError> {
        if let Some(&id) = memo.get(args) {
            return Ok(id);
        }
        let var = args
            .iter()
            .map(|&id| self.branches[id].var)
            .min()
            .unwrap_or(usize::MAX);
        if var == usize::MAX {
            let index = args.iter().enumerate().fold(0, |m, (i, &id)| m | (id << i));
            return Ok(usize::from(tt[index]));
        }
        // BDDs can grow exponentially for some functions. Bound temporary
        // work too, since reduction may discard most of the branches.
        self.work += 1;
        if self.work > 250_000 {
            return Err(HdlError::Layout(
                "decision diagram exceeded the panel planning budget".into(),
            ));
        }
        let mut child = [FALSE; 2];
        for (bit, slot) in child.iter_mut().enumerate() {
            let next: Vec<_> = args
                .iter()
                .map(|&id| {
                    let b = self.branches[id];
                    if b.var == var {
                        b.child[bit]
                    } else {
                        id
                    }
                })
                .collect();
            *slot = self.apply(tt, &next, memo)?;
        }
        let id = self.branch(var, child);
        memo.insert(args.to_vec(), id);
        Ok(id)
    }

    fn fix(&self, mut id: Id, start: usize, count: usize, bits: usize) -> Id {
        loop {
            let node = self.branches[id];
            if node.var >= start + count {
                return id;
            }
            id = node.child[(bits >> (node.var - start)) & 1];
        }
    }
}

#[derive(Debug)]
pub(super) struct Row {
    // Logical columns, in truth-table bit order. An incoming inter-row
    // wire, when present, is the most significant LUT input.
    pub pins: Vec<(usize, String)>,
    pub incoming: bool,
    pub output: String,
    pub table: Vec<bool>,
    pub onward: Option<Vec<bool>>,
}

pub(super) struct Plan {
    pub rows: Vec<Row>,
    pub tracks: usize,
    pub top: Option<String>,
}

pub(super) fn solve(
    parsed: &Blif,
    nodes: &[(String, Node)],
    constants: &HashMap<String, u8>,
    layout: &PortLayout,
) -> Result<Plan, HdlError> {
    let mut ports = BTreeSet::new();
    let mut used = BTreeSet::new();
    for name in parsed.inputs.iter().chain(&parsed.outputs) {
        let &pt = layout
            .get(name)
            .ok_or_else(|| HdlError::Layout(format!("missing pin {name}")))?;
        if !ports.insert(name) || !used.insert(pt) {
            return Err(HdlError::Layout(format!(
                "duplicate pin or occupied position for {name} at {pt:?}"
            )));
        }
    }
    if let Some(name) = layout.keys().find(|k| !ports.contains(k)) {
        return Err(HdlError::Layout(format!("unknown pin {name}")));
    }
    let mut inputs: BTreeMap<i32, Vec<String>> = BTreeMap::new();
    let mut columns = BTreeSet::new();
    for name in &parsed.inputs {
        let (x, y) = layout[name];
        inputs.entry(y).or_default().push(name.clone());
        columns.insert(x);
    }
    let mut outputs = BTreeMap::new();
    let col = layout[&parsed.outputs[0]].0;
    if columns.len() > 3 || columns.iter().any(|&x| x >= col) {
        return Err(HdlError::Layout(
            "expected up to three input columns left of the output column".into(),
        ));
    }
    for name in &parsed.outputs {
        let (x, y) = layout[name];
        if x != col || outputs.insert(y, name.clone()).is_some() {
            return Err(HdlError::Layout(
                "outputs must occupy a single column".into(),
            ));
        }
    }
    let mut pins = Vec::new();
    let mut vars = HashMap::new();
    let mut d = Diagram::new();
    for (&y, names) in &mut inputs {
        if !outputs.contains_key(&y) {
            return Err(HdlError::Layout(format!("no output on input row {y}")));
        }
        names.sort_by_key(|n| layout[n].0);
        for name in names.iter() {
            let id = d.branch(vars.len(), [FALSE, TRUE]);
            vars.insert(name.clone(), id);
        }
        pins.push(
            names
                .iter()
                .map(|n| {
                    let x = columns.iter().position(|&x| x == layout[n].0).unwrap();
                    (x, n.clone())
                })
                .collect::<Vec<_>>(),
        );
    }
    let top = if outputs.len() == pins.len() + 1 && outputs.keys().last() > inputs.keys().last() {
        outputs.last_key_value().map(|(_, s)| s.clone())
    } else if outputs.len() == pins.len() {
        None
    } else {
        return Err(HdlError::Layout(
            "only a single additional output above the input rows is supported".into(),
        ));
    };
    for (name, &c) in constants {
        vars.insert(name.clone(), c as Id);
    }
    for (name, (args, tt, _)) in nodes {
        let args: Vec<_> = args.iter().map(|n| vars[n]).collect();
        let id = d.apply(tt, &args, &mut HashMap::new())?;
        vars.insert(name.clone(), id);
    }
    let roots = outputs
        .values()
        .map(|n| {
            vars.get(n)
                .copied()
                .ok_or_else(|| HdlError::Parse(format!("no driver for {n}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut states = vec![roots];
    let mut start = 0;
    let mut rows = Vec::new();
    let mut tracks = columns.len();
    for ((&y, names), pins) in inputs.iter().zip(pins) {
        let incoming = states.len() == 2;
        if incoming {
            tracks = tracks.max(pins.last().unwrap().0 + 2);
            if tracks > 3 {
                return Err(HdlError::Layout(format!(
                    "row {y} has no free track for the incoming signal"
                )));
            }
        }
        let output = outputs[&y].clone();
        let mut table = Vec::new();
        let mut wire = Vec::new();
        let mut next = Vec::new();
        let last = rows.len() + 1 == inputs.len();
        for state in &states {
            for code in 0..1 << names.len() {
                let fix = |&id: &Id| d.fix(id, start, names.len(), code);
                let id = fix(&state[0]);
                if id > TRUE {
                    return Err(HdlError::Layout(format!(
                        "output {output} depends on inputs above row {y}"
                    )));
                }
                table.push(id == TRUE);
                let suffix: Vec<_> = state[1..].iter().map(fix).collect();
                if last {
                    if top.is_some() {
                        wire.push(suffix[0] == TRUE);
                    }
                    continue;
                }
                let index = if let Some(k) = next.iter().position(|s| s == &suffix) {
                    k
                } else {
                    if next.len() == 2 {
                        return Err(HdlError::Layout(format!(
                            "more than one independent wire must cross above row {y}"
                        )));
                    }
                    next.push(suffix);
                    next.len() - 1
                };
                wire.push(index == 1);
            }
        }
        let onward = (next.len() == 2 || (last && top.is_some())).then_some(wire);
        rows.push(Row {
            pins,
            incoming,
            output,
            table,
            onward,
        });
        start += names.len();
        states = next;
    }
    Ok(Plan { rows, tracks, top })
}
