//! Dual-rail logic preparation: Quine-McCluskey off-set covers, peephole
//! double-inversion collapse, levelization with buffer insertion, slice
//! packing into PLA stage dicts.
//!
//! Based on the `qm` function and `Compiler` class in
//! `redstone-eda/hdl/hdl2redstone.py` — the Python is sim-verified
//! (seg7 16/16, cmp4 256/256, popcnt4 16/16) and is the spec.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};

use crate::blif::Node;
use crate::pla::Stage;
use crate::HdlError;

/// A lone node can use all four product columns of the slice.
pub const MAX_TERMS: usize = 4;

/// Low `2^i` bits of every `2^(i+1)`-bit block; the last entry closes a word.
const LOW: [u64; 6] = [
    0x5555_5555_5555_5555,
    0x3333_3333_3333_3333,
    0x0f0f_0f0f_0f0f_0f0f,
    0x00ff_00ff_00ff_00ff,
    0x0000_ffff_0000_ffff,
    0x0000_0000_ffff_ffff,
];

/// Points whose neighbour across the variable at `pos` is also in `set`, as a
/// table over the remaining variables.
fn merge(set: &[u64], pos: usize) -> Vec<u64> {
    if pos >= 6 {
        let half = 1 << (pos - 6);
        return set
            .chunks(2 * half)
            .flat_map(|c| c[..half].iter().zip(&c[half..]).map(|(a, b)| a & b))
            .collect();
    }
    let squeeze = |w: u64| {
        let both = w & (w >> (1 << pos)) & LOW[pos];
        (pos..5).fold(both, |x, j| (x | x >> (1 << j)) & LOW[j + 1])
    };
    set.chunks(2)
        .map(|c| squeeze(c[0]) | c.get(1).map_or(0, |w| squeeze(*w) << 32))
        .collect()
}

/// Mark in `seen` every point of `set` that has its neighbour across `pos`.
fn mark_pairs(set: &[u64], pos: usize, seen: &mut [u64]) {
    if pos >= 6 {
        let half = 1 << (pos - 6);
        for (c, s) in set.chunks(2 * half).zip(seen.chunks_mut(2 * half)) {
            for i in 0..half {
                let both = c[i] & c[i + half];
                s[i] |= both;
                s[i + half] |= both;
            }
        }
        return;
    }
    for (w, s) in set.iter().zip(seen) {
        let both = w & (w >> (1 << pos)) & LOW[pos];
        *s |= both | both << (1 << pos);
    }
}

/// Every prime implicant `(value, free-variable mask)` of the on-set.
///
/// One bit table per mask, over the variables the mask leaves fixed. A mask
/// extends its parent by a variable above all of the parent's, which visits
/// each one once and keeps at most `k` tables alive. An explicit cube set
/// reaches `3^k` entries, 43 million for the widest `.names`.
fn primes(on: Vec<u64>, k: usize) -> Vec<(usize, usize)> {
    fn walk(set: &[u64], mask: usize, from: usize, k: usize, out: &mut Vec<(usize, usize)>) {
        let fixed: Vec<usize> = (0..k).filter(|b| mask >> b & 1 == 0).collect();
        let mut seen = vec![0; set.len()];
        for pos in 0..fixed.len() {
            mark_pairs(set, pos, &mut seen);
        }
        for (i, (w, s)) in set.iter().zip(&seen).enumerate() {
            let mut left = w & !s;
            while left != 0 {
                let at = 64 * i + left.trailing_zeros() as usize;
                left &= left - 1;
                let v = fixed
                    .iter()
                    .enumerate()
                    .fold(0, |v, (j, b)| v | (at >> j & 1) << b);
                out.push((v, mask));
            }
        }
        for b in from..k {
            // `mask` only holds variables below `b`.
            let next = merge(set, b - mask.count_ones() as usize);
            if next.iter().any(|w| *w != 0) {
                walk(&next, mask | 1 << b, b + 1, k, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&on, 0, 0, k, &mut out);
    out
}

/// Minimal-ish SOP cover of `minterms` over `k` variables.
///
/// Returns `[[(bit, polarity), ...], ...]`; deterministic.
pub fn qm(minterms: &[usize], k: usize) -> Vec<Vec<(usize, u8)>> {
    let mut remaining = vec![0u64; (1usize << k).div_ceil(64)];
    for &m in minterms {
        remaining[m / 64] |= 1 << (m % 64);
    }
    let mut left: usize = remaining.iter().map(|w| w.count_ones() as usize).sum();

    /// Visit the minterms of a cube.
    fn each(v: usize, mask: usize, mut f: impl FnMut(usize)) {
        let mut sub = mask;
        loop {
            f(v | sub);
            if sub == 0 {
                return;
            }
            sub = (sub - 1) & mask;
        }
    }

    // Greedy: always the prime with the largest key, whose first part is how
    // many minterms it still adds. That part only ever falls, so a stale heap
    // entry is an upper bound and one that recounts unchanged is the maximum.
    // The key embeds v and mask, so no two primes tie.
    let mut heap: BinaryHeap<_> = primes(remaining.clone(), k)
        .into_iter()
        .map(|(v, mask)| {
            let ones = mask.count_ones();
            (1usize << ones, ones, Reverse(v), Reverse(mask))
        })
        .collect();
    let mut chosen: Vec<(usize, usize)> = Vec::new();
    while left > 0 {
        let (bound, ones, Reverse(v), Reverse(mask)) =
            heap.pop().expect("primes always cover every minterm");
        let mut count = 0;
        each(v, mask, |m| {
            count += (remaining[m / 64] >> (m % 64) & 1) as usize
        });
        if count < bound {
            heap.push((count, ones, Reverse(v), Reverse(mask)));
            continue;
        }
        each(v, mask, |m| remaining[m / 64] &= !(1 << (m % 64)));
        left -= count;
        chosen.push((v, mask));
    }
    chosen
        .iter()
        .map(|&(v, mask)| {
            (0..k)
                .filter(|b| mask & (1 << b) == 0)
                .map(|b| (b, ((v >> b) & 1) as u8))
                .collect()
        })
        .collect()
}

/// A dual-rail value: a compile-time constant or a named prim-graph node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// The net folds to this bit.
    Const(u8),
    /// The prim-graph node (vid) that computes the net at this polarity.
    Vid(String),
}

/// BLIF -> prim graph: dual-rail on demand, buffer levelization, slice packing.
pub struct Compiler {
    /// Primary inputs, in `.inputs` order (this is the lever order).
    pub pis: Vec<String>,
    /// Primary outputs, in `.outputs` order.
    pub pos: Vec<String>,
    nodes: HashMap<String, Node>,
    consts: HashMap<String, u8>,
    base: HashMap<String, String>,
    /// vid -> OR of AND terms (each term a sorted list of vids).
    pub val_terms: BTreeMap<String, Vec<Vec<String>>>,
    /// vid -> level (0 = input-stage rails).
    pub level: HashMap<String, i32>,
    memo: HashMap<(String, u8), Value>,
    pi_slice: HashMap<String, i32>,
    // Combinational PI rails enter at their first consumer. Both
    // polarities share one physical lever and must enter together.
    input_band: Vec<i32>,
    alias: HashMap<String, String>,
    /// PIs driven externally (a DFF's Q wrap corridor) instead of by a lever.
    external: HashSet<String>,
}

fn sanitize(net: &str) -> String {
    let b: String = net
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let b = b.trim_matches('_');
    let mut b = if b.is_empty() {
        "n".to_string()
    } else {
        b.to_string()
    };
    if b.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        b = format!("n{b}");
    }
    b
}

impl Compiler {
    /// Build a compiler over folded nodes and constants.
    ///
    /// `nodes` must be in deterministic (topo) order — name uniquification
    /// hands out `_2` suffixes in encounter order.
    pub fn new(
        inputs: &[String],
        outputs: &[String],
        nodes: Vec<(String, Node)>,
        consts: HashMap<String, u8>,
    ) -> Self {
        let mut ordered: Vec<&String> = Vec::new();
        ordered.extend(inputs.iter());
        ordered.extend(nodes.iter().map(|(n, _)| n));
        let mut const_names: Vec<&String> = consts.keys().collect();
        const_names.sort();
        ordered.extend(const_names);

        let mut used: HashSet<String> = HashSet::new();
        let mut base: HashMap<String, String> = HashMap::new();
        for net in ordered {
            let b = sanitize(net);
            let mut c = b.clone();
            let mut i = 2;
            while used.contains(&c) {
                c = format!("{b}_{i}");
                i += 1;
            }
            used.insert(c.clone());
            base.insert(net.clone(), c);
        }

        let mut level = HashMap::new();
        let mut pi_slice = HashMap::new();
        let node_map: HashMap<String, Node> = nodes.into_iter().collect();
        let mut comp = Compiler {
            pis: inputs.to_vec(),
            pos: outputs.to_vec(),
            nodes: node_map,
            consts,
            base,
            val_terms: BTreeMap::new(),
            level: HashMap::new(),
            memo: HashMap::new(),
            pi_slice: HashMap::new(),
            input_band: Vec::new(),
            alias: HashMap::new(),
            external: HashSet::new(),
        };
        for (i, net) in comp.pis.clone().iter().enumerate() {
            for pol in [0u8, 1u8] {
                let vid = comp.vid(net, pol);
                level.insert(vid.clone(), 0);
                pi_slice.insert(vid, i as i32);
            }
        }
        comp.level = level;
        comp.pi_slice = pi_slice;
        comp
    }

    /// Mark PIs as externally driven: their stage-0 rails get no lever, the
    /// geometry compiler wires them from a DFF bank's Q corridors instead.
    pub fn mark_external(&mut self, nets: &[String]) {
        self.external.extend(nets.iter().cloned());
    }

    /// The prim-graph name of `net` at polarity `pol` (`.n` = complement rail).
    pub fn vid(&self, net: &str, pol: u8) -> String {
        let b = &self.base[net];
        if pol == 1 {
            b.clone()
        } else {
            format!("{b}.n")
        }
    }

    /// Construct (on demand) the dual-rail value of `net` at polarity `pol`.
    pub fn value(&mut self, net: &str, pol: u8) -> Result<Value, HdlError> {
        // The cone below can be as deep as the netlist is long. A node's name
        // is known before its terms are, so a worklist replaces recursion.
        let mut todo = Vec::new();
        let root = self.reference(net, pol, &mut todo)?;
        while let Some((net, pol)) = todo.pop() {
            self.expand(&net, pol, &mut todo)?;
        }
        Ok(root)
    }

    /// The value of `net` by name, queueing a node met for the first time.
    fn reference(
        &mut self,
        net: &str,
        pol: u8,
        todo: &mut Vec<(String, u8)>,
    ) -> Result<Value, HdlError> {
        let key = (net.to_string(), pol);
        if let Some(v) = self.memo.get(&key) {
            return Ok(v.clone());
        }
        if let Some(&c) = self.consts.get(net) {
            let r = Value::Const(if pol == 1 { c } else { 1 - c });
            self.memo.insert(key, r.clone());
            return Ok(r);
        }
        if !self.pis.iter().any(|p| p == net) {
            if !self.nodes.contains_key(net) {
                return Err(HdlError::Parse(format!("no driver for net {net}")));
            }
            todo.push(key.clone());
        }
        let r = Value::Vid(self.vid(net, pol));
        self.memo.insert(key, r.clone());
        Ok(r)
    }

    /// Build the OR of ANDs that computes `net` at polarity `pol`.
    fn expand(&mut self, net: &str, pol: u8, todo: &mut Vec<(String, u8)>) -> Result<(), HdlError> {
        let (ins, tt, k) = self.nodes[net].clone();
        let want: Vec<usize> = (0..1usize << k)
            .filter(|&m| u8::from(tt[m]) == pol)
            .collect();
        let cover = qm(&want, k);
        let vid = self.vid(net, pol);
        let mut terms: Vec<Vec<String>> = Vec::new();
        for term in cover {
            let mut lits: Vec<String> = Vec::new();
            for (b, p) in term {
                match self.reference(&ins[b], p, todo)? {
                    Value::Vid(u) => lits.push(u),
                    Value::Const(_) => {
                        return Err(HdlError::Parse(format!(
                            "constant literal survived folding in {net}"
                        )))
                    }
                }
            }
            lits.sort();
            lits.dedup();
            terms.push(lits);
        }
        self.emit(&vid, terms, 0);
        Ok(())
    }

    fn emit(&mut self, vid: &str, terms: Vec<Vec<String>>, depth: usize) {
        if terms.len() <= MAX_TERMS {
            self.val_terms.insert(vid.to_string(), terms);
            return;
        }
        let mut parts: Vec<String> = Vec::new();
        for (ci, chunk) in terms.chunks(MAX_TERMS).enumerate() {
            let pv = format!("{vid}.d{depth}p{ci}");
            self.val_terms.insert(pv.clone(), chunk.to_vec());
            parts.push(pv);
        }
        self.emit(vid, parts.into_iter().map(|p| vec![p]).collect(), depth + 1);
    }

    /// Alias away pure buffer nodes: `v = OR-of-AND over a single literal` is
    /// just that literal. This is where double inversions die — dual-rail
    /// construction turns a BLIF NOT into a buffer of the complement rail, so
    /// NOT(NOT(x)) chains arrive here as buffer chains and collapse to
    /// nothing. Must run BEFORE `levelise`: the buffers levelise inserts are
    /// structural, not redundant. Returns how many nodes were removed.
    pub fn peephole(&mut self) -> usize {
        self.alias.clear();
        for (v, terms) in &self.val_terms {
            if terms.len() == 1 && terms[0].len() == 1 {
                self.alias.insert(v.clone(), terms[0][0].clone());
            }
        }
        // Point every link of a chain straight at its survivor, or a long
        // chain is walked again for each of its readers.
        let dead: Vec<String> = self.alias.keys().cloned().collect();
        for v in &dead {
            let end = self.resolve(v);
            let mut v = v.clone();
            while let Some(next) = self.alias.insert(v, end.clone()).filter(|n| *n != end) {
                v = next;
            }
        }
        for v in &dead {
            self.val_terms.remove(v);
        }
        let keys: Vec<String> = self.val_terms.keys().cloned().collect();
        for v in keys {
            let terms: Vec<Vec<String>> = self.val_terms[&v]
                .iter()
                .map(|t| {
                    let mut s: Vec<String> = t.iter().map(|u| self.resolve(u)).collect();
                    s.sort();
                    s.dedup();
                    s
                })
                .collect();
            self.val_terms.insert(v, terms);
        }
        dead.len()
    }

    /// Follow buffer aliases to the surviving vid.
    pub fn resolve(&self, v: &str) -> String {
        let mut v = v.to_string();
        while let Some(n) = self.alias.get(&v) {
            v = n.clone();
        }
        v
    }

    /// Assign each prim its logic depth. Combinational inputs enter in
    /// their first consumer band. Buffer later uses so inter-stage wires
    /// still cross just one boundary at a time.
    pub fn levelise(&mut self) {
        // Revisit a node once everything it reads has a level.
        let mut todo: Vec<&String> = self.val_terms.keys().rev().collect();
        while let Some(v) = todo.last().copied() {
            if self.level.contains_key(v) {
                todo.pop();
                continue;
            }
            let reads = || self.val_terms[v].iter().flatten();
            let before = todo.len();
            todo.extend(reads().filter(|u| !self.level.contains_key(*u)));
            if todo.len() == before {
                let m = reads()
                    .map(|u| self.level[u])
                    .max()
                    .expect("a prim node always has at least one literal");
                self.level.insert(v.clone(), 1 + m);
                todo.pop();
            }
        }
        // Combinational levers can drive their first consumer directly.
        // A sequential bank wraps Q back to the front row, so retain its
        // input stage and the original level alignment there.
        if self.external.is_empty() && !self.val_terms.is_empty() {
            let mut first = vec![i32::MAX; self.pis.len()];
            for (v, terms) in &self.val_terms {
                for u in terms.iter().flatten() {
                    if let Some(&sl) = self.pi_slice.get(u) {
                        let depth = &mut first[sl as usize];
                        *depth = (*depth).min(self.level[v]);
                    }
                }
            }
            // Keep unused or pass-through inputs addressable too.
            self.input_band = first
                .into_iter()
                .map(|l| if l == i32::MAX { 1 } else { l })
                .collect();
        }
        // A direct input in band L acts like the output of L-1. Keep the
        // logical level of each PI at zero for evaluation and contracts.
        let source_level = |u: &str, level: &HashMap<String, i32>| {
            self.pi_slice
                .get(u)
                .and_then(|&i| self.input_band.get(i as usize))
                .map_or_else(|| level[u], |l| l - 1)
        };
        // vid -> highest level a buffer is needed at
        let mut need: BTreeMap<String, i32> = BTreeMap::new();
        for (v, terms) in &self.val_terms {
            for t in terms {
                for u in t {
                    if source_level(u, &self.level) < self.level[v] - 1 {
                        let e = need.entry(u.clone()).or_insert(0);
                        *e = (*e).max(self.level[v] - 1);
                    }
                }
            }
        }
        for (u, top) in need {
            let mut prev = u.clone();
            for l in source_level(&u, &self.level) + 1..=top {
                let b = format!("{u}.b{l}");
                self.val_terms.insert(b.clone(), vec![vec![prev]]);
                self.level.insert(b.clone(), l);
                prev = b;
            }
        }
        let keys: Vec<String> = self.val_terms.keys().cloned().collect();
        for v in keys {
            let lvv = self.level[&v];
            let terms: Vec<Vec<String>> = self.val_terms[&v]
                .iter()
                .map(|t| {
                    t.iter()
                        .map(|u| {
                            if source_level(u, &self.level) == lvv - 1 {
                                u.clone()
                            } else {
                                format!("{u}.b{}", lvv - 1)
                            }
                        })
                        .collect()
                })
                .collect();
            self.val_terms.insert(v, terms);
        }
    }

    pub(crate) fn has_local_inputs(&self) -> bool {
        !self.input_band.is_empty()
    }

    /// Pack levelized prims into PLA stages: nodes go 2/slice (gi0 <= 2 terms
    /// and gi1 1 term) where possible; rails only conduct west->east, so a
    /// node's slice is forced >= the slice of every producer it taps.
    pub fn stages(&self) -> Vec<Stage> {
        // Direct inputs have no fixed X coordinate until their consumers
        // have been placed. They impose no lower bound on a node's slice.
        let local_inputs = self.has_local_inputs();
        let mut slice_of: HashMap<&str, i32> = self
            .pi_slice
            .iter()
            .map(|(s, &sl)| (s.as_str(), if local_inputs { 0 } else { sl }))
            .collect();
        let mut by_level: BTreeMap<i32, Vec<&str>> = BTreeMap::new();
        for v in self.val_terms.keys() {
            by_level.entry(self.level[v]).or_default().push(v);
        }

        // When input locations are free, keep signals feeding later
        // stages west of terminal outputs with the same earliest slice.
        // Otherwise a wide output can separate related rails by one more
        // slice at each level of a carry chain.
        let mut used: HashSet<&str> = HashSet::new();
        if local_inputs {
            used.extend(
                self.val_terms
                    .values()
                    .flatten()
                    .flatten()
                    .map(String::as_str),
            );
        }
        let mut stages = Vec::new();
        if !local_inputs {
            stages.push(self.input_stage());
        }
        let max_l = by_level.keys().max().copied().unwrap_or(0);
        for l in 1..=max_l {
            // Index the single-column partners separately so each
            // pairing no longer scans and compacts the remaining level.
            let mut todo = Vec::new();
            let mut singles = BTreeSet::new();
            for v in by_level.remove(&l).unwrap_or_default() {
                let terms = &self.val_terms[v];
                let earliest = terms
                    .iter()
                    .flatten()
                    .map(|u| slice_of[u.as_str()])
                    .max()
                    .unwrap_or(0);
                todo.push((earliest, !used.contains(v), Reverse(terms.len()), v));
                if terms.len() == 1 {
                    singles.insert((earliest, v));
                }
            }
            todo.sort_unstable();
            let mut nodes = Vec::new();
            let mut cur = 0;
            for (earliest, _, Reverse(width), a) in todo {
                if width == 1 && !singles.remove(&(earliest, a)) {
                    continue; // already placed as a partner
                }
                let sl = earliest.max(cur);
                let mut group = vec![(a.to_owned(), self.val_terms[a].clone())];
                slice_of.insert(a, sl);
                if width <= 2 {
                    // Prefer the latest eligible producer, then the largest
                    // name. The next slice's first possible key is exclusive.
                    if let Some(&(req, b)) = singles.range(..(sl + 1, "")).next_back() {
                        singles.remove(&(req, b));
                        group.push((b.to_owned(), self.val_terms[b].clone()));
                        slice_of.insert(b, sl);
                    }
                }
                nodes.push((sl, group));
                cur = sl + 1;
            }
            stages.push(Stage {
                name: format!("lv{l}"),
                nodes,
                local: false,
                inverters: Vec::new(),
                levers: Vec::new(),
                stride: None,
                ext: Vec::new(),
                seq: Vec::new(),
            });
        }
        if local_inputs {
            self.place_inputs(&mut stages);
        }
        stages
    }

    // The first tap is the furthest east we can place the driver on a
    // west-to-east rail. Place both polarities at the earlier of their taps.
    fn place_inputs(&self, stages: &mut [Stage]) {
        let mut first = vec![i32::MAX; self.pis.len()];
        for st in stages.iter() {
            for (sl, group) in &st.nodes {
                for (_, terms) in group {
                    for sig in terms.iter().flatten() {
                        if let Some(&idx) = self.pi_slice.get(sig) {
                            let x = &mut first[idx as usize];
                            *x = (*x).min(*sl);
                        }
                    }
                }
            }
        }
        for ((net, &band), x) in self.pis.iter().zip(&self.input_band).zip(first) {
            let p = self.vid(net, 1);
            let st = &mut stages[(band - 1) as usize];
            let sl = if x == i32::MAX { 0 } else { x };
            st.levers.push((sl, p.clone(), 0));
            st.inverters.push((sl, p, self.vid(net, 0)));
        }
    }

    /// The highest level any prim sits at (0 when only stage-0 rails exist).
    pub fn max_level(&self) -> i32 {
        self.val_terms
            .keys()
            .map(|v| self.level[v])
            .max()
            .unwrap_or(0)
    }

    /// Extend `vid` with buffer nodes up to `top` level and return the vid
    /// that carries it there. Reuses the exact `levelise` buffer naming, so
    /// chains merge with buffers levelise already made. Must run AFTER
    /// `levelise` and BEFORE `stages`.
    pub fn raise_to_level(&mut self, vid: &str, top: i32) -> String {
        let mut prev = vid.to_string();
        for l in self.level[vid] + 1..=top {
            let b = format!("{vid}.b{l}");
            if !self.val_terms.contains_key(&b) {
                self.val_terms.insert(b.clone(), vec![vec![prev.clone()]]);
                self.level.insert(b.clone(), l);
            }
            prev = b;
        }
        prev
    }

    /// Stage 0: one slice per PI, lever-driven rail, inverter torch making the
    /// complement rail, and the two rail-buffer PLA nodes `p` / `p.n`.
    pub fn input_stage(&self) -> Stage {
        let mut nodes = Vec::new();
        let mut invs = Vec::new();
        let mut levers = Vec::new();
        let mut ext = Vec::new();
        for (i, net) in self.pis.iter().enumerate() {
            let p = self.vid(net, 1);
            let n = self.vid(net, 0);
            let rail = format!("{p}.lv");
            let railn = format!("{p}.lvn");
            nodes.push((
                i as i32,
                vec![
                    (p, vec![vec![rail.clone()]]),
                    (n, vec![vec![railn.clone()]]),
                ],
            ));
            invs.push((i as i32, rail.clone(), railn));
            if self.external.contains(net) {
                ext.push((i as i32, rail, 0usize));
            } else {
                levers.push((i as i32, rail, 0usize));
            }
        }
        Stage {
            name: "in".to_string(),
            nodes,
            local: true,
            inverters: invs,
            levers,
            stride: None,
            ext,
            seq: Vec::new(),
        }
    }

    /// The stage-0 rail signal (`<vid>.lv`) of a PI net.
    pub fn rail_of(&self, net: &str) -> String {
        format!("{}.lv", self.vid(net, 1))
    }

    /// The stage-0 slice of a PI net.
    pub fn slice_of_pi(&self, net: &str) -> i32 {
        self.pis
            .iter()
            .position(|p| p == net)
            .map(|i| i as i32)
            .expect("a PI net")
    }

    /// Reference model: evaluate the prim graph for one input assignment.
    pub fn eval(&self, bits: &[u8]) -> HashMap<String, u8> {
        let mut val: HashMap<String, u8> = HashMap::new();
        for (i, net) in self.pis.iter().enumerate() {
            let p = self.vid(net, 1);
            val.insert(format!("{p}.n"), 1 - bits[i]);
            val.insert(format!("{p}.lv"), bits[i]);
            val.insert(format!("{p}.lvn"), 1 - bits[i]);
            val.insert(p, bits[i]);
        }
        let mut keys: Vec<&String> = self.val_terms.keys().collect();
        keys.sort_by_key(|v| (self.level[*v], (*v).clone()));
        for v in keys {
            let r = self.val_terms[v]
                .iter()
                .any(|t| t.iter().all(|u| val[u] == 1));
            val.insert(v.clone(), u8::from(r));
        }
        val
    }
}
