//! Match address decoders, feedback and read trees by their truth tables.
use super::{Hardware, Memory};
use crate::{blif, layout::selector_ports, HdlError};
use std::collections::{BTreeMap, HashMap, HashSet};

/// One synchronous memory matched inside a structural BLIF model.
///
/// The binding lists use original BLIF signal names, in little-endian order.
/// Output bindings refer to the drivers of read data, before any output
/// aliases. The first word's latch declaration order determines bit order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferredMemory {
    /// Number of bits read or written together.
    pub word_width: usize,
    /// Number of writable words, excluding padding.
    pub depth: usize,
    /// Bindings for `clk`, `enable`, `data`, `write_addr` and `read_addr{i}`.
    pub inputs: BTreeMap<String, Vec<String>>,
    /// Bindings for `q{i}`, with ports in order of first read tree in the file.
    pub outputs: BTreeMap<String, Vec<String>>,
    /// Original latch outputs indexed by address, then bit.
    pub state: Vec<Vec<String>>,
}

impl InferredMemory {
    /// Start a new configuration using the inferred dimensions and port
    /// counts. Bind a procedural data path with [`Memory::build_with`].
    pub fn builder(&self) -> Memory {
        Memory::ram()
            .depth(self.depth)
            .word_width(self.word_width)
            .read_ports(self.outputs.len())
    }

    /// Generate an equivalent local device. The caller can use the input
    /// and output bindings to reconnect the surrounding combinational logic.
    pub fn build(&self) -> Result<Hardware, HdlError> {
        self.builder().build()
    }
}

impl Memory {
    /// Find zero-initialized synchronous memories with one enabled writer
    /// and combinational binary read trees. Supports both a single minterm
    /// per write address and the shared decoder prefixes emitted by
    /// [`Memory::build`]. Constant-zero padding is permitted at the high end.
    ///
    /// This is a conservative structural match. A standalone flip-flop,
    /// ROM, tapped intermediate node, or unsupported structure yields no
    /// match. A malformed model returns an error. This does not rewrite
    /// other parts of the model or place any wires.
    ///
    /// ```
    /// use nucleation_hdl::{Memory,HdlError};
    /// let text = Memory::register_file().build()?.blif()?;
    /// let banks = Memory::infer(&text)?;
    /// assert_eq!((banks[0].depth, banks[0].word_width), (4, 8));
    /// assert_eq!(banks[0].inputs["write_addr"], ["write_addr[0]", "write_addr[1]"]);
    /// let tile = banks[0].build()?.tile()?;
    /// assert_eq!(tile.outputs["q1"].len(), 8);
    /// # Ok::<(), HdlError>(())
    /// ```
    pub fn infer(text: &str) -> Result<Vec<InferredMemory>, HdlError> {
        let model = blif::parse_blif(text)?;
        let graph = Graph::new(&model)?;
        let mut banks = BTreeMap::<_, Vec<Tree>>::new();
        for (name, _) in &model.nodes {
            if !graph.muxes.contains_key(name.as_str()) || graph.nested.contains(name.as_str()) {
                continue;
            }
            let mut tree = Tree::default();
            if graph.visit(name, 0, &mut tree).is_none()
                || tree.bits.len() < 2
                || tree.address.len() != tree.bits.len().next_power_of_two().ilog2() as usize
            {
                continue;
            }
            tree.address.reverse();
            tree.root = name;
            let rows = tree.bits.iter().map(|b| b.select).collect::<Vec<_>>();
            banks
                .entry((tree.bits[0].clock, rows))
                .or_default()
                .push(tree);
        }
        Ok(banks
            .into_iter()
            .filter_map(|((clock, rows), trees)| graph.bank(clock, &rows, trees))
            .collect())
    }
}

#[derive(Clone, Copy)]
struct Mux<'a> {
    low: &'a str,
    select: &'a str,
    high: &'a str,
}

#[derive(Clone, Copy)]
struct Bit<'a> {
    clock: &'a str,
    select: &'a str,
    data: &'a str,
    q: &'a str,
    index: usize,
}

#[derive(Default)]
struct Tree<'a> {
    address: Vec<&'a str>,
    bits: Vec<Bit<'a>>,
    padding: bool,
    root: &'a str,
}

#[derive(Default)]
struct Graph<'a> {
    muxes: HashMap<&'a str, Mux<'a>>,
    nested: HashSet<&'a str>,
    terms: HashMap<&'a str, Vec<(&'a str, bool)>>,
    zero: HashSet<&'a str>,
    storage: HashMap<&'a str, Bit<'a>>,
    widths: HashMap<(&'a str, &'a str), usize>,
    loads: HashMap<&'a str, usize>,
}

impl<'a> Graph<'a> {
    fn new(model: &'a blif::Blif) -> Result<Self, HdlError> {
        // Validate combinational dependencies before traversing the raw
        // nodes. Folding would erase the explicit padding of short rows.
        blif::fold(model)?;
        let mut g = Self::default();
        let mut drivers = HashSet::new();
        for net in model
            .inputs
            .iter()
            .chain(model.latches.iter().map(|l| &l.output))
            .chain(model.nodes.iter().map(|(n, _)| n))
        {
            if !drivers.insert(net) {
                return Err(HdlError::Parse(format!("duplicate driver {net}")));
            }
        }
        for net in model
            .outputs
            .iter()
            .chain(model.latches.iter().map(|l| &l.input))
            .chain(model.latches.iter().filter_map(|l| l.control.as_ref()))
            .chain(model.nodes.iter().flat_map(|(_, n)| &n.inputs))
        {
            if !drivers.contains(net) {
                return Err(HdlError::Parse(format!("undriven net {net}")));
            }
            *g.loads.entry(net).or_default() += 1;
        }
        for (name, raw) in &model.nodes {
            let args = &raw.inputs;
            // A minterm over two occurrences of the same driver may
            // be unsatisfiable. Never treat them as independent inputs.
            if args.iter().enumerate().any(|(i, a)| args[..i].contains(a)) {
                continue;
            }
            let (table, _) = blif::tt_of(args.len(), &raw.rows)?;
            if let Some([low, sel, high]) = selector_ports(&table) {
                let mux = Mux {
                    low: &args[low],
                    select: &args[sel],
                    high: &args[high],
                };
                g.muxes.insert(name, mux);
            } else if !table.iter().any(|&b| b) {
                g.zero.insert(name);
            } else if table.iter().filter(|&&b| b).count() == 1 {
                let row = table.iter().position(|&b| b).unwrap();
                g.terms.insert(
                    name,
                    args.iter()
                        .enumerate()
                        .map(|(i, a)| (a.as_str(), row >> i & 1 != 0))
                        .collect(),
                );
            }
        }
        // Don't report the two halves of one tree as separate banks.
        for m in g.muxes.values() {
            if g.muxes.get(m.low).is_some_and(|a| {
                g.muxes.get(m.high).is_some_and(|b| a.select == b.select) || g.zero.contains(m.high)
            }) {
                g.nested.extend([m.low, m.high]);
            }
        }
        for (index, l) in model.latches.iter().enumerate() {
            let (Some(clock), Some(m)) = (l.control.as_deref(), g.muxes.get(l.input.as_str()))
            else {
                continue;
            };
            if m.low != l.output {
                continue;
            }
            *g.widths.entry((clock, m.select)).or_default() += 1;
            if l.init != 0
                || g.loads[l.input.as_str()] != 1
                || !model.inputs.iter().any(|name| name == clock)
            {
                continue;
            }
            let bit = Bit {
                clock,
                select: m.select,
                data: m.high,
                q: &l.output,
                index,
            };
            g.storage.insert(&l.output, bit);
        }
        Ok(g)
    }

    // Traverse low before high. Once a zero subtree starts, no real
    // address may follow it. Every live leaf has the same depth.
    fn visit(&self, name: &'a str, level: usize, t: &mut Tree<'a>) -> Option<()> {
        if let Some(&bit) = self.storage.get(name) {
            if t.padding
                || level != t.address.len()
                || t.bits
                    .first()
                    .is_some_and(|b| b.clock != bit.clock || b.data != bit.data)
            {
                return None;
            }
            t.bits.push(bit);
        } else if self.zero.contains(name) {
            if t.bits.is_empty() {
                return None;
            }
            t.padding = true;
        } else {
            let m = self.muxes.get(name)?;
            if level > 0 && self.loads.get(name) != Some(&1) {
                return None;
            }
            if level == t.address.len() {
                if !t.bits.is_empty()
                    || t.address.contains(&m.select)
                    || level >= usize::BITS as usize - 1
                {
                    return None;
                }
                t.address.push(m.select);
            } else if t.address[level] != m.select {
                return None;
            }
            self.visit(m.low, level + 1, t)?;
            self.visit(m.high, level + 1, t)?;
        }
        Some(())
    }

    // At level k a literal must be positive exactly on the rows whose
    // address contains bit k. After removing all address literals the
    // only remaining condition must be the same positive enable.
    fn decoder(&self, rows: &[&'a str], bits: usize) -> Option<(Vec<&'a str>, &'a str)> {
        let mut terms = rows
            .iter()
            .map(|&r| self.terms.get(r).cloned())
            .collect::<Option<Vec<_>>>()?;
        let mut addr = Vec::new();
        for k in 0..bits {
            let &(net, _) = terms[0].iter().find(|&&(n, _)| {
                terms
                    .iter()
                    .enumerate()
                    .all(|(j, term)| term.contains(&(n, j >> k & 1 != 0)))
            })?;
            if addr.contains(&net) {
                return None;
            }
            addr.push(net);
            for term in &mut terms {
                term.retain(|&(n, _)| n != net);
                if k + 1 < bits {
                    if let [(prefix, true)] = term.as_slice() {
                        *term = self.terms.get(prefix)?.clone();
                    }
                }
            }
        }
        let [(enable, true)] = terms[0].as_slice() else {
            return None;
        };
        if addr.contains(enable) || terms.iter().any(|row| row != &terms[0]) {
            return None;
        }
        Some((addr, *enable))
    }

    fn bank(
        &self,
        clock: &'a str,
        rows: &[&'a str],
        trees: Vec<Tree<'a>>,
    ) -> Option<InferredMemory> {
        let width = self.widths[&(clock, rows[0])];
        if rows
            .iter()
            .any(|&row| self.widths.get(&(clock, row)) != Some(&width))
        {
            return None;
        }
        let (write_addr, enable) = self.decoder(rows, trees[0].address.len())?;
        // Preserve read-port order while aligning every output bit with
        // the corresponding write-data lane, even for permuted declarations.
        let mut ports: Vec<Vec<Tree>> = Vec::new();
        for tree in trees {
            if let Some(port) = ports.iter_mut().find(|p| p[0].address == tree.address) {
                port.push(tree);
            } else {
                ports.push(vec![tree]);
            }
        }
        for port in &mut ports {
            if port.len() != width {
                return None;
            }
            port.sort_by_key(|t| t.bits[0].index);
        }
        let mut inputs = BTreeMap::from([
            ("clk".into(), vec![clock.to_string()]),
            ("enable".into(), vec![enable.to_string()]),
            ("write_addr".into(), names(write_addr)),
            (
                "data".into(),
                names(ports[0].iter().map(|t| t.bits[0].data)),
            ),
        ]);
        let mut state = Vec::new();
        for j in 0..rows.len() {
            let mut seen = HashSet::new();
            for t in &ports[0] {
                let q = t.bits[j].q;
                if !seen.insert(q) || self.loads.get(q) != Some(&(ports.len() + 1)) {
                    return None;
                }
            }
            state.push(names(ports[0].iter().map(|t| t.bits[j].q)));
        }
        let mut outputs = BTreeMap::new();
        for (i, port) in ports.iter().enumerate() {
            for (bit, t) in port.iter().enumerate() {
                if t.bits
                    .iter()
                    .enumerate()
                    .any(|(row, b)| b.q != state[row][bit])
                {
                    return None;
                }
            }
            inputs.insert(
                format!("read_addr{i}"),
                names(port[0].address.iter().copied()),
            );
            outputs.insert(format!("q{i}"), names(port.iter().map(|t| t.root)));
        }
        Some(InferredMemory {
            word_width: width,
            depth: rows.len(),
            inputs,
            outputs,
            state,
        })
    }
}

fn names<'a>(nets: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    nets.into_iter().map(str::to_owned).collect()
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../examples/datapath/isa.rs"]
mod datapath;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_the_generated_datapath_without_a_name_convention() {
        for width in [8, 16] {
            let renamed = datapath::blif(width, None)
                .replace("we", "choose")
                .replace("read_", "port")
                .replace("wb", "value")
                .replace("r0[", "first[");
            let banks = Memory::infer(&renamed).unwrap();
            assert_eq!(banks.len(), 1);
            let b = &banks[0];
            assert_eq!((b.word_width, b.depth), (width, 4));
            assert_eq!(b.inputs["clk"], ["clk"]);
            assert_eq!(b.inputs["enable"], ["write"]);
            assert_eq!(b.inputs["write_addr"], ["ir3", "ir4"]);
            assert_eq!(b.inputs["read_addr0"], ["ir3", "ir4"]);
            assert_eq!(b.inputs["read_addr1"], ["ir0", "ir1"]);
            for i in 0..width {
                assert_eq!(b.inputs["data"][i], format!("value[{i}]"));
                assert_eq!(b.outputs["q0"][i], format!("porta[{i}]"));
                assert_eq!(b.outputs["q1"][i], format!("portb[{i}]"));
                assert_eq!(b.state[0][i], format!("first[{i}]"));
            }
        }
    }
    #[test]
    fn recognizes_factored_write_decoders_and_padding() {
        for depth in [2, 3, 4, 5, 9, 16, 256] {
            let text = Memory::register_file()
                .depth(depth)
                .build()
                .unwrap()
                .blif()
                .unwrap();
            let banks = Memory::infer(&text).unwrap();
            assert_eq!(banks.len(), 1, "depth={depth}");
            let b = &banks[0];
            assert_eq!((b.word_width, b.depth), (8, depth));
            assert_eq!(b.outputs.len(), 2);
            assert_eq!(b.inputs["data"][5], "data[5]");
            assert_eq!(b.state[depth - 1][4], format!("word{}[4]", depth - 1));
            if depth == 2 {
                assert_eq!(b.inputs["write_addr"], ["write_addr"]);
            } else {
                for (i, net) in b.inputs["write_addr"].iter().enumerate() {
                    assert_eq!(net, &format!("write_addr[{i}]"));
                }
            }
        }
    }

    #[test]
    fn read_and_write_muxes_use_their_truth_tables() {
        let text = ".inputs clk wr wa d ra
.outputs q
.names wr wa we1
11 1
.names wa wr we0
01 1
.names high d we1 next1
1-0 1
-11 1
.names d we0 low next0
-01 1
11- 1
.names high low ra q
0-1 0
-00 0
.latch next1 high re clk 0
.latch next0 low re clk 0
";
        let banks = Memory::infer(text).unwrap();
        assert_eq!(banks.len(), 1);
        let bank = &banks[0];
        assert_eq!(bank.inputs["write_addr"], ["wa"]);
        assert_eq!(bank.inputs["read_addr0"], ["ra"]);
        assert_eq!(bank.outputs["q0"], ["q"]);
        assert_eq!(bank.state[0], ["low"]);
        assert_eq!(bank.state[1], ["high"]);
        for broken in [
            text.replace("re clk", "fe clk"),
            text.replace("re clk", "re unknown"),
            text.replace("next1 high re", "missing high re"),
            text.replace("next1 high re", "next1 low re"),
            text.replace(
                "wr wa we1",
                "wr wa wa wa wa wa wa wa wa wa wa wa wa wa wa wa wa wa we1",
            ),
        ] {
            assert!(Memory::infer(&broken).is_err());
        }
    }

    #[test]
    fn rejects_incomplete_or_unsafe_replacements() {
        let text = datapath::blif(8, None);
        for mutated in [
            text.replacen("re clk 0", "re clk 1", 1),
            text.replacen("re clk 0", "0", 1),
            text.replace("ir4 ir3 we3\n111", "ir4 ir3 ir3 we3\n1110"),
            text.replace("ir3 r0[0] r1[0]", "ir3 r0[0] r2[0]"),
            text.replace("we2 r2[1] wb[1]", "we2 r2[1] wb[0]"),
            text.replace("ir4 ir3 we3\n111", "ir4 ir3 we3\n110"),
            text.replace(".end", ".names ra0[2] tap\n1 1\n.end"),
            text.replace(".end", ".names r1[2] tap\n1 1\n.end"),
        ] {
            assert_ne!(mutated, text);
            assert!(Memory::infer(&mutated).unwrap().is_empty());
        }
    }
}
