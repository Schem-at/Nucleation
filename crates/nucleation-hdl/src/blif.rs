//! BLIF subset parser + constant folding.
//!
//! Port of `redstone-eda/hdl/hdl2redstone.py` (`parse_blif`, `tt_of`, `fold`)
//! — that file is the verified spec; every rule here mirrors it line for line.
//!
//! `.names` covers become truth tables; constants are propagated and
//! duplicate/constant inputs restricted away. `.latch` (rising-edge only) is
//! parsed into [`Latch`] records — a latch output counts as a driven net for
//! folding, exactly like a primary input. `.subckt` / `.gate` / `.mlatch`
//! are rejected with a clear error. So is anything that would leave the
//! netlist ambiguous: a second driver, a repeated port, a second `.model`, or
//! a cover row that belongs to no `.names`.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::HdlError;

/// One `.names` node as read from the file: input nets and cover rows.
#[derive(Debug, Clone)]
pub struct RawNode {
    /// Input net names, in file order (`tok[1..-1]`).
    pub inputs: Vec<String>,
    /// Cover rows `(pattern, output-bit)`. A 0-input node's row is `("", bit)`.
    pub rows: Vec<(String, String)>,
}

/// One `.latch` line: `\.latch <input> <output> [<type> <control>] [<init>]`.
///
/// Only rising-edge (`re`) latches are supported — that is what yosys
/// `synth; write_blif` emits for `always @(posedge clk)` registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latch {
    /// The D net (next state), computed by the combinational fabric.
    pub input: String,
    /// The Q net (current state); behaves like a primary input to the fabric.
    pub output: String,
    /// Clock net, when the 4/5-token form named one.
    pub control: Option<String>,
    /// Raw init digit: 0, 1, 2 (don't care) or 3 (unknown).
    pub init: u8,
}

impl Latch {
    /// The initial Q this latch is baked at: declared 0/1; don't-care and
    /// unknown (2/3) bake at 0 — init-by-construction needs SOME state.
    pub fn init_bit(&self) -> u8 {
        u8::from(self.init == 1)
    }
}

/// One `.subckt` instantiation: `.subckt <model> <formal>=<actual> ...`.
///
/// Used by custom-hardware-first lowering ([`crate::synth::BoardSynthesizer`]) so
/// reusable physical hardware tools are instantiated directly instead of being
/// flattened into gate-level BLIF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subckt {
    /// Model / hardware tool kind name (e.g. `"register"`, `"mux"`, `"adder"`).
    pub model: String,
    /// Ordered `(formal_port, actual_net)` port bindings.
    pub connections: Vec<(String, String)>,
}

/// A parsed BLIF model: primary inputs/outputs plus `.names`, `.latch`, and
/// optional `.subckt` records in file order.
#[derive(Debug, Clone)]
pub struct Blif {
    /// `.inputs`, in file order.
    pub inputs: Vec<String>,
    /// `.outputs`, in file order.
    pub outputs: Vec<String>,
    /// `.names` nodes keyed by output net, preserving file order.
    pub nodes: Vec<(String, RawNode)>,
    /// `.latch` records, in file order.
    pub latches: Vec<Latch>,
    /// `.subckt` records, in file order (populated by [`parse_blif_hierarchical`]).
    pub subckts: Vec<Subckt>,
}

impl Blif {
    fn node_index(&self) -> HashMap<&str, usize> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(i, (n, _))| (n.as_str(), i))
            .collect()
    }
}

/// Parse a flat BLIF text into inputs, outputs, `.names` nodes and `.latch`es.
/// Rejects `.subckt`, `.gate`, and `.mlatch`; use [`parse_blif_hierarchical`]
/// when `.subckt` custom hardware instances are present.
///
/// Comment stripping (`#`), line continuations (`\`), and the "any other dot
/// directive ends the current cover" rule match the Python parser exactly.
/// Unlike the Python parser, a file must describe one flat model in which
/// every net has a single driver. An `.exdc` network is skipped: it lists
/// don't-care input patterns and drives nothing.
pub fn parse_blif(text: &str) -> Result<Blif, HdlError> {
    parse_blif_inner(text, false)
}

/// Parse a BLIF text allowing `.subckt <model> <formal>=<actual> ...` records
/// alongside `.names` and `.latch` for custom-hardware-first lowering.
pub fn parse_blif_hierarchical(text: &str) -> Result<Blif, HdlError> {
    parse_blif_inner(text, true)
}

fn parse_blif_inner(text: &str, allow_subckt: bool) -> Result<Blif, HdlError> {
    let mut lines: Vec<String> = Vec::new();
    let mut pend = String::new();
    for raw in text.lines() {
        let raw = raw.split('#').next().unwrap_or("").trim_end();
        if let Some(stripped) = raw.strip_suffix('\\') {
            pend.push_str(stripped);
            pend.push(' ');
            continue;
        }
        let line = format!("{pend}{raw}").trim().to_string();
        pend.clear();
        if !line.is_empty() {
            lines.push(line);
        }
    }
    // The file may end inside a continuation.
    if !pend.trim().is_empty() {
        lines.push(pend.trim().to_string());
    }

    let mut inputs: Vec<String> = Vec::new();
    let mut outputs: Vec<String> = Vec::new();
    let mut nodes: Vec<(String, RawNode)> = Vec::new();
    let mut latches: Vec<Latch> = Vec::new();
    let mut subckts: Vec<Subckt> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut cur: Option<usize> = None;
    let mut started = false;
    let mut dont_care = false;
    for line in &lines {
        let tok: Vec<&str> = line.split_whitespace().collect();
        if dont_care {
            if !matches!(tok[0], ".model" | ".end") {
                continue;
            }
            dont_care = false;
        }
        if tok[0] == ".model" && started {
            return Err(HdlError::Unsupported(format!(
                "more than one .model (at {line:?}); flatten the hierarchy first"
            )));
        }
        started |= matches!(
            tok[0],
            ".model" | ".inputs" | ".outputs" | ".names" | ".latch" | ".subckt"
        );
        match tok[0] {
            ".model" | ".end" => cur = None,
            ".exdc" => {
                dont_care = true;
                cur = None;
            }
            ".inputs" => {
                inputs.extend(tok[1..].iter().map(|s| s.to_string()));
                cur = None;
            }
            ".outputs" => {
                outputs.extend(tok[1..].iter().map(|s| s.to_string()));
                cur = None;
            }
            ".names" => {
                if tok.len() < 2 {
                    return Err(HdlError::Parse(".names requires an output".into()));
                }
                let out = tok[tok.len() - 1].to_string();
                let node = RawNode {
                    inputs: tok[1..tok.len() - 1]
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                    rows: Vec::new(),
                };
                if index.insert(out.clone(), nodes.len()).is_some() {
                    return Err(HdlError::Parse(format!("two .names lines drive {out}")));
                }
                cur = Some(nodes.len());
                nodes.push((out, node));
            }
            ".latch" => {
                latches.push(parse_latch(&tok)?);
                cur = None;
            }
            ".subckt" if allow_subckt => {
                subckts.push(parse_subckt(&tok)?);
                cur = None;
            }
            ".subckt" | ".gate" | ".mlatch" => {
                return Err(HdlError::Unsupported(format!(
                    "flat .names/.latch only: found {}",
                    tok[0]
                )));
            }
            t if t.starts_with('.') => cur = None, // .default_input_arrival etc
            _ => {
                let row = match (cur, tok.as_slice()) {
                    // 0-input node: row is just the out bit
                    (Some(i), [out]) => (i, String::new(), out.to_string()),
                    (Some(i), [pat, out]) => (i, pat.to_string(), out.to_string()),
                    (Some(i), _) => {
                        return Err(HdlError::Parse(format!(
                            "bad cover row {line:?} for {}",
                            nodes[i].0
                        )))
                    }
                    (None, _) => {
                        return Err(HdlError::Parse(format!("{line:?} is outside any .names")))
                    }
                };
                nodes[row.0].1.rows.push((row.1, row.2));
            }
        }
    }
    let blif = Blif {
        inputs,
        outputs,
        nodes,
        latches,
        subckts,
    };
    check_names(&blif, &index)?;
    Ok(blif)
}

/// Ports are unique, and no net is driven twice. Two `.names` for one net are
/// already refused while reading them.
fn check_names(blif: &Blif, index: &HashMap<String, usize>) -> Result<(), HdlError> {
    for (kind, names) in [("input", &blif.inputs), ("output", &blif.outputs)] {
        let mut seen = HashSet::new();
        if let Some(n) = names.iter().find(|n| !seen.insert(*n)) {
            return Err(HdlError::Parse(format!("repeated primary {kind} {n}")));
        }
    }
    let inputs: HashSet<&String> = blif.inputs.iter().collect();
    if let Some(n) = blif.inputs.iter().find(|n| index.contains_key(*n)) {
        return Err(HdlError::Parse(format!(
            "primary input {n} is also driven by .names"
        )));
    }
    let mut states = HashSet::new();
    for l in &blif.latches {
        let q = &l.output;
        let other = if index.contains_key(q) {
            format!("net {q} driven by both .names and .latch")
        } else if inputs.contains(q) {
            format!("primary input {q} is also driven by .latch")
        } else if !states.insert(q) {
            format!("two .latch lines drive {q}")
        } else {
            continue;
        };
        return Err(HdlError::Parse(other));
    }
    Ok(())
}

fn parse_subckt(tok: &[&str]) -> Result<Subckt, HdlError> {
    if tok.len() < 3 {
        return Err(HdlError::Parse(
            ".subckt requires a model name and at least one formal=actual binding".into(),
        ));
    }
    let model = tok[1].to_string();
    let mut connections = Vec::with_capacity(tok.len() - 2);
    for &binding in &tok[2..] {
        let Some((formal, actual)) = binding.split_once('=') else {
            return Err(HdlError::Parse(format!(
                "bad .subckt binding {binding:?}: expected formal=actual"
            )));
        };
        if formal.is_empty() || actual.is_empty() {
            return Err(HdlError::Parse(format!(
                "bad .subckt binding {binding:?}: empty port or net name"
            )));
        }
        connections.push((formal.to_string(), actual.to_string()));
    }
    Ok(Subckt { model, connections })
}

/// Parse one `.latch` token line (rising-edge only).
fn parse_latch(tok: &[&str]) -> Result<Latch, HdlError> {
    let parse_init = |s: &str| -> Result<u8, HdlError> {
        match s {
            "0" => Ok(0),
            "1" => Ok(1),
            "2" => Ok(2),
            "3" => Ok(3),
            other => Err(HdlError::Parse(format!("bad .latch init value {other}"))),
        }
    };
    let (input, output, ttype, control, init) = match tok.len() {
        3 => (tok[1], tok[2], None, None, 3),
        4 => (tok[1], tok[2], None, None, parse_init(tok[3])?),
        5 => (tok[1], tok[2], Some(tok[3]), Some(tok[4]), 3),
        6 => (
            tok[1],
            tok[2],
            Some(tok[3]),
            Some(tok[4]),
            parse_init(tok[5])?,
        ),
        n => {
            return Err(HdlError::Parse(format!(
                ".latch expects 2-5 arguments, got {}",
                n - 1
            )))
        }
    };
    if let Some(t) = ttype {
        if t != "re" {
            return Err(HdlError::Unsupported(format!(
                "only rising-edge (re) latches are supported, got {t}"
            )));
        }
    }
    Ok(Latch {
        input: input.to_string(),
        output: output.to_string(),
        control: control.map(str::to_string),
        init,
    })
}

/// Truth table over `2**k` input assignments; entry `m` is the value when bit
/// `i` of `m` is the value of `ins[i]`.
pub fn tt_of(ins_len: usize, rows: &[(String, String)]) -> Result<(Vec<bool>, usize), HdlError> {
    let k = ins_len;
    if k > 16 {
        return Err(HdlError::Unsupported(format!(
            ".names with {k} inputs (max 16)"
        )));
    }
    if rows.iter().any(|(pattern, result)| {
        pattern.len() != k
            || !pattern.bytes().all(|b| matches!(b, b'0' | b'1' | b'-'))
            || !matches!(result.as_str(), "0" | "1")
    }) {
        return Err(HdlError::Parse(format!(
            "invalid .names row for {k} inputs"
        )));
    }
    let size = 1usize << k;
    if rows.is_empty() {
        return Ok((vec![false; size], k));
    }
    let mut outs: Vec<&str> = rows.iter().map(|(_p, o)| o.as_str()).collect();
    outs.sort_unstable();
    outs.dedup();
    if outs.len() != 1 {
        return Err(HdlError::Parse("mixed-polarity .names cover".into()));
    }
    let onset = outs == ["1"];
    // Each distinct cube marks its own minterms, so a long cover costs what
    // it covers instead of a scan of every row for every assignment.
    let cubes: BTreeSet<(usize, usize)> = rows
        .iter()
        .map(|(pat, _)| {
            pat.bytes().enumerate().fold((0, 0), |(v, free), (i, c)| {
                (
                    v | usize::from(c == b'1') << i,
                    free | usize::from(c == b'-') << i,
                )
            })
        })
        .collect();
    let mut tt = vec![false; size];
    for (v, free) in cubes {
        let mut sub = free;
        loop {
            tt[v | sub] = true;
            if sub == 0 {
                break;
            }
            sub = (sub - 1) & free;
        }
    }
    if !onset {
        for v in tt.iter_mut() {
            *v = !*v;
        }
    }
    Ok((tt, k))
}

/// A folded logic node: unique non-constant inputs, truth table, arity.
pub type Node = (Vec<String>, Vec<bool>, usize);

/// Topo-order nodes, collapse duplicate inputs, propagate constants.
///
/// Returns surviving nodes (in topo order) and the constant nets.
pub fn fold(blif: &Blif) -> Result<(Vec<(String, Node)>, HashMap<String, u8>), HdlError> {
    let index = blif.node_index();
    // Topo order over raw nodes, in file order, with cycle detection.
    let mut order: Vec<usize> = Vec::new();
    let mut seen: Vec<u8> = vec![0; blif.nodes.len()];
    // Depth first with its own stack of (node, next input): a chain can be as
    // long as the file.
    let mut path: Vec<(usize, usize)> = Vec::new();
    for root in 0..blif.nodes.len() {
        if seen[root] == 0 {
            seen[root] = 1;
            path.push((root, 0));
        }
        while let Some((i, next)) = path.last_mut() {
            let Some(s) = blif.nodes[*i].1.inputs.get(*next) else {
                seen[*i] = 2;
                order.push(*i);
                path.pop();
                continue;
            };
            *next += 1;
            let Some(&j) = index.get(s.as_str()) else {
                continue;
            };
            if seen[j] == 1 {
                return Err(HdlError::Parse(format!(
                    "combinational loop through {}",
                    blif.nodes[j].0
                )));
            }
            if seen[j] == 0 {
                seen[j] = 1;
                path.push((j, 0));
            }
        }
    }

    // Latch outputs are state: the combinational fabric reads them exactly
    // like primary inputs.
    let pis: HashSet<&str> = blif
        .inputs
        .iter()
        .map(|s| s.as_str())
        .chain(blif.latches.iter().map(|l| l.output.as_str()))
        .collect();
    let mut consts: HashMap<String, u8> = HashMap::new();
    let mut nodes: Vec<(String, Node)> = Vec::new();
    for &i in &order {
        let (name, raw) = &blif.nodes[i];
        for s in &raw.inputs {
            if !pis.contains(s.as_str()) && !index.contains_key(s.as_str()) {
                return Err(HdlError::Unsupported(format!(
                    "undriven net {s} feeding {name}"
                )));
            }
        }
        let (mut tt, mut k) = tt_of(raw.inputs.len(), &raw.rows)?;
        let mut ins: Vec<String> = raw.inputs.clone();

        // collapse duplicate inputs
        let mut uniq: Vec<String> = Vec::new();
        for s in &ins {
            if !uniq.contains(s) {
                uniq.push(s.clone());
            }
        }
        if uniq.len() < ins.len() {
            let pos: Vec<usize> = ins
                .iter()
                .map(|s| uniq.iter().position(|u| u == s).unwrap())
                .collect();
            let mut ntt = vec![false; 1 << uniq.len()];
            for (m, slot) in ntt.iter_mut().enumerate() {
                let mut full = 0usize;
                for (i, p) in pos.iter().enumerate().take(k) {
                    full |= ((m >> p) & 1) << i;
                }
                *slot = tt[full];
            }
            ins = uniq;
            k = ins.len();
            tt = ntt;
        }

        // restrict away constant inputs
        let free: Vec<usize> = (0..ins.len())
            .filter(|&i| !consts.contains_key(&ins[i]))
            .collect();
        if free.len() < k {
            let mut base = 0usize;
            for (i, s) in ins.iter().enumerate().take(k) {
                if let Some(&c) = consts.get(s) {
                    base += (c as usize) << i;
                }
            }
            let mut ntt = vec![false; 1 << free.len()];
            for (m, slot) in ntt.iter_mut().enumerate() {
                let mut full = base;
                for (j, f) in free.iter().enumerate() {
                    full += ((m >> j) & 1) << f;
                }
                *slot = tt[full];
            }
            ins = free.iter().map(|&i| ins[i].clone()).collect();
            k = free.len();
            tt = ntt;
        }

        if k == 0 {
            consts.insert(name.clone(), u8::from(tt[0]));
        } else if tt.iter().all(|&b| !b) {
            consts.insert(name.clone(), 0);
        } else if tt.iter().all(|&b| b) {
            consts.insert(name.clone(), 1);
        } else {
            nodes.push((name.clone(), (ins, tt, k)));
        }
    }
    Ok((nodes, consts))
}

#[cfg(test)]
mod malformed_covers {
    use super::*;
    #[test]
    fn reject_missing_output_and_bad_width_before_evaluation() {
        assert!(parse_blif(".names\n").is_err());
        for pattern in ["", "?", "00", &"-".repeat(128)] {
            assert!(tt_of(1, &[(pattern.into(), "1".into())]).is_err());
        }
        assert!(tt_of(1, &[("1".into(), "2".into())]).is_err());
        assert_eq!(tt_of(0, &[("".into(), "1".into())]).unwrap().0, [true]);
    }
}
