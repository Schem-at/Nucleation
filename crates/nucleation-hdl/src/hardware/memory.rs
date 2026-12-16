//! Register, register-file, RAM and fixed-ROM builders.
use super::{array, feedback::Feedback, Hardware};
use crate::{
    components::{Bit, Component},
    HdlError,
};

/// Parameterized word storage with asynchronous reads. The register, file,
/// RAM and ROM constructors supply defaults for the same implementation.
/// Addresses are unsigned and buses are little endian. Missing addresses
/// read as zero and ignore writes.
///
/// The structural implementation supports multiple writers with priority.
/// Direct physical generation supports 1–64 bits per word, 1–256 words,
/// one writer (none for ROM), and either one or two independent reads
/// or [`Self::parallel_outputs`]. The read and write addresses are separate.
///
/// The physical writer uses a finite capture pulse on the rising edge.
/// In the Rust simulator, set data, address and enable at least
/// `4 + 2 * ceil(address_bits / 2)` game ticks beforehand and hold them for
/// `22 + 2 * ceil(max(0, width - 8) / 6)` game ticks afterwards. Allow at least
/// 12 game ticks per clock phase and meet both margins on every write.
/// The [folded layout](Self::folded) needs extra time on the data bus.
/// Read delay depends on geometry. Wait for stable inputs before sampling
/// a computed result. These measurements do not guarantee Java timing.
///
/// ```
/// use nucleation_hdl::{Memory, HdlError};
/// let ram = Memory::ram()
///     .word_width(8)
///     .depth(256)
///     .read_ports(1)
///     .write_ports(1)
///     .build()?;
/// assert_eq!(ram.blif()?.matches(".latch ").count(), 2048);
/// # Ok::<(), HdlError>(())
/// ```
#[derive(Debug, Clone)]
pub struct Memory {
    width: usize,
    depth: usize,
    reads: Option<usize>,
    writes: usize,
    rom: Option<Vec<u64>>,
    packing: Packing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Packing {
    Standard,
    EastData,
    Compact,
    Folded,
    Interleaved,
}

impl Memory {
    /// One byte-wide register, initially zero, with a write enable.
    pub fn register() -> Self {
        Self {
            depth: 1,
            ..Self::ram()
        }
    }

    /// Four writable bytes with two independent read addresses.
    pub fn register_file() -> Self {
        Self {
            depth: 4,
            reads: Some(2),
            ..Self::ram()
        }
    }

    /// 256 writable bytes, one read port and one write port by default.
    pub fn ram() -> Self {
        Self {
            width: 8,
            depth: 256,
            reads: Some(1),
            writes: 1,
            rom: None,
            packing: Packing::Standard,
        }
    }

    /// A clockless read-only table with the given words in address order.
    /// The initial depth is the number of words supplied.
    pub fn rom(words: impl AsRef<[u64]>) -> Self {
        let words = words.as_ref();
        Self {
            depth: words.len(),
            writes: 0,
            rom: Some(words.to_vec()),
            ..Self::ram()
        }
    }

    /// Number of data bits per word. ROM entries must fit this width.
    pub fn word_width(mut self, width: usize) -> Self {
        self.width = width;
        self
    }
    /// Addressable words. Increasing the depth of a ROM pads it with zeros.
    pub fn depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }
    /// Number of independent combinational read ports.
    pub fn read_ports(mut self, ports: usize) -> Self {
        self.reads = Some(ports);
        self
    }
    /// Expose every word continuously on its own bus, `q0` through
    /// `q{depth-1}`. This removes the read addresses and their decoders.
    /// Useful for a column-addressed display or a bank of control words.
    /// Calling [`Self::read_ports`] switches back to addressed reads.
    pub fn parallel_outputs(mut self) -> Self {
        self.reads = None;
        self
    }

    /// Number of synchronous writers. Higher port indices win a conflict.
    /// ROMs require zero writers.
    pub fn write_ports(mut self, ports: usize) -> Self {
        self.writes = ports;
        self
    }

    /// Pack writable words on a three-block pitch. The
    /// physical read rail moves two blocks farther from the data rail.
    /// The circuit and named contacts keep the same logical interface.
    ///
    /// Supports 1–8 bits per word, 1–256 words, one or two independent
    /// addressed reads and one writer. Use the write margins on [Memory].
    /// Word `w`, bit `b` lives at `(3*w, 2*b, 2)`, mirrored at Z = −2
    /// for a second reader. Read outputs are at X = `3*(depth-1)+1`,
    /// Y = `2*b`, Z = +8 for `q0` and −8 for `q1`.
    ///
    /// ```
    /// use nucleation_hdl::{Memory, HdlError};
    /// let bank = Memory::ram().word_width(8).depth(32).compact().build()?;
    /// let tile = bank.tile()?;
    /// assert_eq!(tile.outputs["q0"][0], (94, 0, 8));
    /// let file = Memory::register_file().depth(16).compact().build()?;
    /// assert_eq!(file.tile()?.outputs["q1"][0], (46, 0, -8));
    /// # Ok::<(), HdlError>(())
    /// ```
    pub fn compact(mut self) -> Self {
        self.packing = Packing::Compact;
        self
    }

    /// Place the write data and both read outputs on the same face.
    /// This keeps the dimensions, storage, control contacts and limits of
    /// [Self::compact]. The data contact for bit `b` is at
    /// `(3*(depth-1)+1, 2*b, 0)`. A westbound repeater at that position
    /// can drive the last word directly.
    ///
    /// Data now travels west while the write pulse travels east. At the
    /// data levers add `2 * floor((depth-1)/5)` game ticks to the
    /// [Memory] setup time and `2 * ceil((depth-1)/4)` to hold. A
    /// 16-word file should allow 14 ticks of data setup and 30 ticks of data
    /// hold. The address and enable still use 8 ticks of setup and 22
    /// of hold. The connector in [Self::build_with] requires west-side
    /// data, so use [Self::build] to generate a folded tile.
    ///
    /// ```
    /// use nucleation_hdl::{Memory, HdlError};
    /// let file = Memory::register_file().depth(16).folded().build()?.tile()?;
    /// assert_eq!(file.inputs["data"][0], (46, 0, 0));
    /// assert_eq!(file.outputs["q1"][0], (46, 0, -8));
    /// # Ok::<(), HdlError>(())
    /// ```
    pub fn folded(mut self) -> Self {
        self.packing = Packing::Folded;
        self
    }

    /// Place the write data bus on the east face alongside the read outputs
    /// while keeping standard word pitch (`4` for 1–8 bits, `7` for 9–64 bits).
    ///
    /// Supports 1–64 bits per word, 1–256 words, one writer, and one or two
    /// addressed read ports (or parallel outputs). Bit `b` enters at
    /// `(pitch * (depth - 1) + 1, 2 * b, 0)` and travels west against the
    /// eastbound write pulse, eliminating long wraparound writeback buses in
    /// wide datapaths. Allow extra data setup and hold margin for the
    /// counter-propagating trip across `depth` words.
    ///
    /// ```
    /// use nucleation_hdl::{Memory, HdlError};
    /// let file = Memory::register_file().word_width(32).depth(32).east_data().build()?.tile()?;
    /// assert_eq!(file.inputs["data"][0], (218, 0, 0));
    /// assert_eq!(file.outputs["q0"][0], (218, 0, 6));
    /// # Ok::<(), HdlError>(())
    /// ```
    pub fn east_data(mut self) -> Self {
        self.packing = Packing::EastData;
        self
    }

    /// Alternate words on opposite sides of the write bus to fit a word
    /// every two blocks. The read buses meet at the east end of the tile.
    /// For word `w` and bit `b`, storage is at `(2*w, 2*b, z)`, with
    /// `z = 2` for even words and `z = -2` for odd words. The read rails
    /// at Z = ±6 join at X = `2*(depth-1)+5`, Z = 0. Compared to
    /// [Self::compact], this trades extra width and read delay on odd
    /// addresses for shorter banks. All input contacts stay put.
    ///
    /// Supports 1–8 bits per word, 1–256 words, one addressed read port
    /// and one writer. The same setup and hold requirements apply.
    ///
    /// ```
    /// use nucleation_hdl::{Memory, HdlError};
    /// let bank = Memory::ram().depth(32).interleaved().build()?;
    /// assert_eq!(bank.tile()?.outputs["q0"][0], (67, 0, 0));
    /// # Ok::<(), HdlError>(())
    /// ```
    pub fn interleaved(mut self) -> Self {
        self.packing = Packing::Interleaved;
        self
    }

    /// Build a composable component. Read port i uses `read_addr{i}` and
    /// `q{i}`. A single writer uses `write_addr`, `data`, `enable` and
    /// `clk`. Multiple writers append the port index to each name except
    /// the common clock. Depth one omits all address buses.
    pub fn build(self) -> Result<Hardware, HdlError> {
        self.assemble(None)
    }

    /// Feed a combinational component from the read ports and write its
    /// result back on an enabled edge. `operands[i]` names the child input
    /// for `q{i}`. Other child inputs and all child outputs are exposed with
    /// an `op_` prefix. Structural composition supports arbitrary widths.
    /// The direct layout needs aligned word columns on the child's west
    /// and east faces and a single writer.
    ///
    /// ```
    /// use nucleation_hdl::{Memory, Alu, HdlError};
    /// let unit=Memory::register_file().build_with(Alu::new().build()?, &["a","b"], "y")?;
    /// let circuit=unit.tile()?;
    /// assert_eq!(circuit.outputs["op_y"].len(),8);
    /// # Ok::<(),HdlError>(())
    /// ```
    pub fn build_with(
        self,
        logic: Hardware,
        operands: &[&str],
        result: &str,
    ) -> Result<Hardware, HdlError> {
        if self.writes != 1 || self.reads != Some(operands.len()) || logic.is_sequential() {
            return Err(HdlError::Parse(
                "feedback requires one writer, one operand per read port and combinational logic"
                    .into(),
            ));
        }
        if operands.iter().enumerate().any(|(r, &name)| {
            operands[..r].contains(&name) || !logic.input_ports().any(|p| p == (name, self.width))
        }) || !logic.output_ports().any(|p| p == (result, self.width))
        {
            return Err(HdlError::Parse(
                "feedback port names or widths do not match".into(),
            ));
        }
        self.assemble(Some(Feedback {
            logic,
            operands: operands.iter().map(|n| n.to_string()).collect(),
            result: result.into(),
        }))
    }
    fn assemble(self, feedback: Option<Feedback>) -> Result<Hardware, HdlError> {
        let Self {
            width,
            depth,
            reads,
            writes,
            rom,
            packing,
        } = self;
        if width == 0 || depth == 0 || reads == Some(0) || (writes == 0) != rom.is_some() {
            return Err(HdlError::Parse("memory requires nonzero dimensions and reads, writable memory requires writers, ROM forbids them".into()));
        }
        let packed_reads =
            reads == Some(1) || (packing != Packing::Interleaved && reads == Some(2));
        if packing == Packing::EastData && (width > 64 || depth > 256 || writes != 1 || reads.is_some_and(|r| r > 2)) {
            return Err(HdlError::Unsupported(
                "east-data memory needs 1..=64 bits, 1..=256 words, one writer and at most two read ports".into(),
            ));
        }
        if matches!(packing, Packing::Compact | Packing::Folded | Packing::Interleaved)
            && (width > 8 || depth > 256 || writes != 1 || !packed_reads)
        {
            return Err(HdlError::Unsupported(
                "packed memory needs 1..=8 bits, 1..=256 words, one writer and one addressed read port (compact and folded also support two)"
                    .into(),
            ));
        }
        if let Some(rows) = &rom {
            if rows.len() > depth || (width < 64 && rows.iter().any(|n| n >> width != 0)) {
                return Err(HdlError::Parse(
                    "ROM image exceeds declared dimensions".into(),
                ));
            }
        }
        // This backend expands one gate per stored bit per port. Reject
        // impossible allocations before deriving or padding any buses.
        let count = reads
            .unwrap_or(1)
            .checked_add(writes)
            .and_then(|n| n.checked_mul(width))
            .and_then(|n| n.checked_mul(depth));
        if count.is_none_or(|n| n > 1 << 20) {
            return Err(HdlError::Unsupported(
                "memory exceeds 2^20 bit-port products".into(),
            ));
        }
        let image = rom.map(|words| {
            (0..depth)
                .map(|j| {
                    let word = words.get(j).copied().unwrap_or(0);
                    (0..width)
                        .map(|i| i < 64 && (word >> i) & 1 != 0)
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        });
        let mut c = Component::new(if image.is_some() { "rom" } else { "memory" })?;
        let address = (usize::BITS - (depth - 1).leading_zeros()) as usize;
        let addr = |c: &mut Component, name: &str| {
            if depth == 1 {
                Ok(Vec::new())
            } else {
                c.input(name, address)
            }
        };
        let parallel = reads.is_none();
        let reads = reads.unwrap_or(0);
        let read = (0..reads)
            .map(|r| addr(&mut c, &format!("read_addr{r}")))
            .collect::<Result<Vec<_>, _>>()?;
        let zero = c.lut("zero", [], |[]| false)?;
        let mut words = Vec::with_capacity(depth);
        let mut writers = Vec::new();
        if let Some(rows) = &image {
            let one = c.lut("one", [], |[]| true)?;
            for row in rows {
                words.push(
                    row.iter()
                        .map(|&b| if b { one } else { zero })
                        .collect::<Vec<_>>(),
                );
            }
        } else {
            let clock = c.input("clk", 1)?[0];

            for w in 0..writes {
                let suffix = if writes == 1 {
                    String::new()
                } else {
                    w.to_string()
                };
                let a = addr(&mut c, &format!("write_addr{suffix}"))?;
                let d = if feedback.is_none() {
                    c.input(&format!("data{suffix}"), width)?
                } else {
                    vec![]
                };
                let enable = c.input(&format!("enable{suffix}"), 1)?[0];
                let selects = decode(&mut c, &a, enable, depth, w)?;
                writers.push((selects, d));
            }
            let init = vec![false; width];
            for j in 0..depth {
                let row = c.state(&format!("word{j}"), clock, &init)?;
                words.push(row);
            }
        }
        if parallel {
            for (j, row) in words.iter().enumerate() {
                c.output(&format!("q{j}"), row)?;
            }
        }
        let mut outputs = Vec::new();
        for (r, a) in read.iter().enumerate() {
            let mut out = Vec::with_capacity(width);
            for i in 0..width {
                let mut level: Vec<_> = words.iter().map(|row| row[i]).collect();
                for (k, &sel) in a.iter().enumerate() {
                    // An absent right subtree reads as zero. This also
                    // covers unused addresses when depth isn't a power of two.
                    level = level
                        .chunks(2)
                        .enumerate()
                        .map(|(j, pair)| {
                            let hi = pair.get(1).copied().unwrap_or(zero);
                            if pair[0] == hi {
                                Ok(hi)
                            } else {
                                mux(&mut c, &format!("r{r}_{i}_{k}_{j}"), sel, pair[0], hi)
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                }
                out.push(level[0]);
            }
            c.output(&format!("q{r}"), &out)?;
            outputs.push(out);
        }
        if let Some(f) = &feedback {
            let mut bindings = Vec::new();
            for (name, size) in f.logic.input_ports() {
                let bits = match f.operands.iter().position(|operand| operand == name) {
                    Some(r) => outputs[r].clone(),
                    None => c.input(&format!("op_{name}"), size)?,
                };
                bindings.push((name, bits));
            }
            let child = c.instance("op", &f.logic, bindings)?;
            for (name, _) in f.logic.output_ports() {
                c.output(&format!("op_{name}"), child.output(name)?)?;
            }
            writers[0].1 = child.output(&f.result)?.to_vec();
        }
        if !writers.is_empty() {
            for (j, row) in words.iter().enumerate() {
                let mut next = row.clone();
                for (w, (sel, data)) in writers.iter().enumerate() {
                    for i in 0..width {
                        next[i] = mux(&mut c, &format!("d{w}_{j}_{i}"), sel[j], next[i], data[i])?;
                    }
                }
                c.next(row, &next)?;
            }
        }
        Hardware::new(c, move || {
            if writes > 1 {
                return Err(HdlError::Unsupported(
                    "multiple writers require structural compilation".into(),
                ));
            }
            if matches!(packing, Packing::Folded | Packing::EastData) && feedback.is_some() {
                return Err(HdlError::Unsupported(
                    "the feedback connector needs a west-side data input, use standard or compact() instead".into(),
                ));
            }
            let tile = array::generate(width, depth, reads, image.as_deref(), packing)?;
            match &feedback {
                Some(f) => f.connect(tile),
                None => Ok(tile),
            }
        })
    }
}

fn mux(c: &mut Component, name: &str, s: Bit, lo: Bit, hi: Bit) -> Result<Bit, HdlError> {
    c.lut(name, [s, lo, hi], |[s, l, h]| if s { h } else { l })
}

// Extend the shared high-address prefixes one bit at a time. The final
// select for a row fans out to every data bit and incorporates enable.
fn decode(
    c: &mut Component,
    addr: &[Bit],
    enable: Bit,
    depth: usize,
    port: usize,
) -> Result<Vec<Bit>, HdlError> {
    let mut level = vec![enable];
    for (k, &sel) in addr.iter().enumerate().rev() {
        level = (0..=((depth - 1) >> k))
            .map(|j| {
                c.lut(
                    &format!("select{port}_{k}_{j}"),
                    [level[j / 2], sel],
                    |[e, b]| e && b == (j & 1 != 0),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
    }
    Ok(level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_layout_limits_and_interface() {
        for memory in [
            Memory::ram().word_width(9),
            Memory::ram().depth(257),
            Memory::rom([1, 2]),
            Memory::ram().write_ports(2),
            Memory::register_file().read_ports(3),
            Memory::ram().parallel_outputs(),
        ] {
            assert!(memory.clone().interleaved().build().is_err());
            assert!(memory.clone().folded().build().is_err());
            assert!(memory.compact().build().is_err());
        }
        assert!(Memory::register_file().interleaved().build().is_err());
        let ram = Memory::ram().depth(32);
        let base = ram.clone().build().unwrap();
        let alternating = ram.clone().interleaved().build().unwrap();
        let packed = ram.compact().build().unwrap();
        assert_eq!(base.blif().unwrap(), packed.blif().unwrap());
        assert_eq!(base.tile().unwrap().outputs["q0"][0], (125, 0, 6));
        let compact = packed.tile().unwrap();
        assert_eq!(compact.outputs["q0"][0], (94, 0, 8));
        assert_eq!(base.blif().unwrap(), alternating.blif().unwrap());
        let tile = alternating.tile().unwrap();
        assert_eq!(tile.inputs, compact.inputs);
        assert_eq!(
            tile.outputs["q0"],
            (0..8).map(|i| (67, 2 * i, 0)).collect::<Vec<_>>()
        );
        let (lo, hi) = tile.build.bounds();
        assert_eq!((lo, hi), ((-5, -16, -6), (67, 14, 26)));
        assert!(tile.build.cells.len() < compact.build.cells.len());
    }

    #[test]
    fn compact_file_keeps_input_contacts_and_logical_ports() {
        let file = Memory::register_file().depth(16);
        let base = file.clone().build().unwrap();
        let compact = file.compact().build().unwrap();
        assert_eq!(base.blif().unwrap(), compact.blif().unwrap());
        let base = base.tile().unwrap();
        let compact = compact.tile().unwrap();
        assert_eq!(base.inputs, compact.inputs);
        for (port, z) in [("q0", 8), ("q1", -8)] {
            assert_eq!(
                compact.outputs[port],
                (0..8).map(|b| (46, 2 * b, z)).collect::<Vec<_>>()
            );
        }
        assert!(compact.build.cells.len() < base.build.cells.len());
        assert_eq!(compact.build.bounds(), ((-5, -16, -19), (47, 14, 22)));
    }

    #[test]
    fn folded_file_moves_only_the_data_bus() {
        let file = Memory::register_file().depth(16);
        let compact = file.clone().compact().build().unwrap();
        let folded = file.folded().build().unwrap();
        assert_eq!(folded.blif().unwrap(), compact.blif().unwrap());
        let mut compact = compact.tile().unwrap();
        let mut folded = folded.tile().unwrap();
        assert_eq!(folded.build.bounds(), compact.build.bounds());
        assert!(folded.build.cells.len() < compact.build.cells.len());
        assert_eq!(folded.outputs, compact.outputs);
        assert_eq!(
            folded.inputs.remove("data").unwrap(),
            (0..8).map(|bit| (46, 2 * bit, 0)).collect::<Vec<_>>()
        );
        compact.inputs.remove("data");
        assert_eq!(folded.inputs, compact.inputs);
        for tile in [&mut compact, &mut folded] {
            tile.build.cells.retain(|&(_, y, z), _| z != 0 || y < -1);
        }
        assert_eq!(folded.build.cells, compact.build.cells);
    }

    #[cfg(feature = "mc-tick")]
    fn check_packed(memory: Memory, width: usize, depth: usize) {
        use crate::verify::{simulate, Sim};
        let folded = memory.packing == Packing::Folded;
        let tile = memory
            .word_width(width)
            .depth(depth)
            .build()
            .unwrap()
            .tile()
            .unwrap();
        let mut sim = simulate(&tile.build, 2000).unwrap();
        sim.sim.discard_recording();
        let set = |sim: &mut Sim, name: &str, bits: usize| {
            if let Some(pins) = tile.inputs.get(name) {
                for (i, &(x, y, z)) in pins.iter().enumerate() {
                    if sim.powered(x, y, z).unwrap() != (bits >> i & 1 == 1) {
                        sim.use_block(x, y, z);
                    }
                }
            } else {
                assert_eq!(bits, 0);
            }
        };
        let address = depth.next_power_of_two().ilog2() as u64;
        let span = if folded { (depth - 1) as u64 } else { 0 };
        let setup = 4 + 2 * address.div_ceil(2) + 2 * (span / 5);
        let hold = 22 + 2 * span.div_ceil(4);
        let mask = (1usize << width) - 1;
        let byte = |a: usize| ((a * 113) ^ 0x35) & mask;
        set(&mut sim, "enable", 1);
        // Exercise the documented setup and hold with twelve ticks high.
        // Change the data as soon as the hold time expires.
        for a in 0..depth.next_power_of_two() {
            set(&mut sim, "data", byte(a));
            set(&mut sim, "write_addr", a);
            sim.run_gt(setup);
            set(&mut sim, "clk", 1);
            sim.run_gt(12);
            set(&mut sim, "clk", 0);
            sim.run_gt(hold - 12);
        }
        set(&mut sim, "enable", 0);
        set(&mut sim, "data", mask);
        set(&mut sim, "write_addr", 0);
        assert!(sim.settle(2000));
        for a in (0..depth.next_power_of_two()).rev() {
            set(&mut sim, "read_addr0", a);
            assert!(sim.settle(2000));
            let got = tile.outputs["q0"]
                .iter()
                .enumerate()
                .fold(0, |bits, (i, &(x, y, z))| {
                    bits | ((sim.on(x, y, z) as usize) << i)
                });
            assert_eq!(
                got,
                if a < depth { byte(a) } else { 0 },
                "{depth} words of {width} bits, address {a}"
            );
        }
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn compact_writes_and_adjacent_reads() {
        for (width, depth) in [
            (1, 2),
            (2, 3),
            (3, 5),
            (4, 8),
            (5, 11),
            (6, 13),
            (7, 16),
            (8, 1),
            (8, 7),  // The final corner would normally be a rail repeater.
            (8, 14), // The final inverted address tap faces away from the input.
            (8, 32),
        ] {
            check_packed(Memory::ram().compact(), width, depth);
            check_packed(Memory::ram().folded(), width, depth);
            check_packed(Memory::ram().interleaved(), width, depth);
        }
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    #[ignore = "write and read every address on the largest compact array in release mode"]
    fn compact_all_addresses() {
        check_packed(Memory::ram().compact(), 8, 256);
        check_packed(Memory::ram().folded(), 8, 256);
        check_packed(Memory::ram().interleaved(), 8, 256);
    }
}
