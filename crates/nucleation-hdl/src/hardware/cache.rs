//! A one-word direct-mapped cache for a single outstanding transaction.
use crate::{
    components::{Bit, Component},
    HdlError,
};

/// Direct-mapped, write-through cache with allocation on stores and read
/// misses. All lines start invalid. Addresses count words, with the low
/// bits selecting a line. The caller supplies the backing memory.
///
/// ```
/// use nucleation_hdl::{Cache, HdlError};
/// let cache = Cache::new()
///     .address_width(8)
///     .word_width(8)
///     .lines(4)
///     .bypass_from(0xf0)
///     .build()?;
/// assert_eq!(cache.blif()?.matches(".latch ").count(), 60);
/// # Ok::<(), HdlError>(())
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Cache {
    address: usize,
    width: usize,
    lines: usize,
    bypass: Option<u64>,
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

impl Cache {
    /// Four byte-wide lines and eight address bits. All words are cacheable.
    pub fn new() -> Self {
        Self {
            address: 8,
            width: 8,
            lines: 4,
            bypass: None,
        }
    }

    /// Number of bits in a word address, from one through 64.
    pub fn address_width(mut self, bits: usize) -> Self {
        self.address = bits;
        self
    }

    /// Number of data bits per word.
    pub fn word_width(mut self, bits: usize) -> Self {
        self.width = bits;
        self
    }

    /// Power-of-two line count, at most the number of addressable words.
    pub fn lines(mut self, lines: usize) -> Self {
        self.lines = lines;
        self
    }

    /// Bypass all addresses at or above this word, including both reads
    /// and writes. Bypassed accesses leave existing cache lines untouched.
    pub fn bypass_from(mut self, address: u64) -> Self {
        self.bypass = Some(address);
        self
    }

    /// Build a clocked component. The requester holds `req`, `we`, `addr`
    /// and `wdata` stable through the rising edge of `clk` with `ready` high.
    /// Sample `rdata` at that edge for reads. A read hit needs no bus cycle.
    ///
    /// The backing device sees `bus_req`, `bus_we`, `bus_addr` and `bus_wdata`.
    /// A transfer completes on a rising edge with both `bus_req` and
    /// `mem_ready` high. Supply `mem_rdata` for reads on that edge.
    /// All input and output buses are least significant bit first.
    ///
    /// During a request exactly one of `hit`, `miss`, `bypass` describes
    /// the current lookup, including stores. Count these on accepted edges.
    /// The cache has no snooping. All cacheable writes must go through it.
    pub fn build(self) -> Result<Component, HdlError> {
        if !(1..=64).contains(&self.address) || self.width == 0 || !self.lines.is_power_of_two() {
            return Err(HdlError::Parse("cache requires 1..=64 address bits, nonzero word width and a power-of-two line count".into()));
        }
        let index = self.lines.trailing_zeros() as usize;
        if index > self.address
            || self
                .bypass
                .is_some_and(|base| self.address < 64 && base >> self.address != 0)
        {
            return Err(HdlError::Parse(
                "cache index or bypass address exceeds address width".into(),
            ));
        }
        let tag = self.address - index;
        if self
            .width
            .checked_add(tag + 1)
            .and_then(|n| n.checked_mul(self.lines))
            .is_none_or(|n| n > 1 << 20)
        {
            return Err(HdlError::Unsupported(
                "cache exceeds 2^20 state bits".into(),
            ));
        }
        let mut c = Component::new("cache")?;
        let clk = c.input("clk", 1)?[0];
        let req = c.input("req", 1)?[0];
        let we = c.input("we", 1)?[0];
        let addr = c.input("addr", self.address)?;
        let data = c.input("wdata", self.width)?;
        let ack = c.input("mem_ready", 1)?[0];
        let response = c.input("mem_rdata", self.width)?;
        let (sel, upper) = addr.split_at(index);

        // Select tag, valid and data in parallel. Comparing the selected
        // tag once keeps the comparator count independent of the depth.
        let mut rows = Vec::with_capacity(self.lines);
        for j in 0..self.lines {
            rows.push(c.state(&format!("line{j}"), clk, &vec![false; 1 + tag + self.width])?);
        }
        let mut selected = rows.clone();
        for (level, &choice) in sel.iter().enumerate() {
            let mut next = Vec::with_capacity(selected.len() / 2);
            for (j, pair) in selected.as_chunks::<2>().0.iter().enumerate() {
                let mut word = Vec::with_capacity(pair[0].len());
                for (i, (&lo, &hi)) in pair[0].iter().zip(&pair[1]).enumerate() {
                    word.push(mux(
                        &mut c,
                        &format!("pick{level}_{j}_{i}"),
                        choice,
                        lo,
                        hi,
                    )?);
                }
                next.push(word);
            }
            selected = next;
        }
        let word = &selected[0];
        let mut matches = vec![word[0]];
        for (i, &a) in upper.iter().enumerate() {
            matches.push(c.lut(&format!("equal{i}"), [a, word[1 + i]], |[x, y]| x == y)?);
        }
        let mut level = 0;
        while matches.len() > 1 {
            let mut next = Vec::new();
            for (j, group) in matches.chunks(3).enumerate() {
                let name = format!("match{level}_{j}");
                next.push(match *group {
                    [a, b, c0] => c.lut(&name, [a, b, c0], |[x, y, z]| x && y && z)?,
                    [a, b] => c.lut(&name, [a, b], |[x, y]| x && y)?,
                    [a] => a,
                    _ => unreachable!(),
                });
            }
            level += 1;
            matches = next;
        }
        let device = threshold(&mut c, &addr, self.bypass)?;
        let bypass = c.lut("io_request", [req, device], |[r, io]| r && io)?;
        let lookup = c.lut("lookup", [req, device], |[r, io]| r && !io)?;
        let hit = c.lut("found", [lookup, matches[0]], |[r, eq]| r && eq)?;
        let miss = c.lut("absent", [lookup, matches[0]], |[r, eq]| r && !eq)?;
        let store = c.lut("store", [req, we], |[r, w]| r && w)?;
        let local = c.lut("local_read", [hit, we], |[h, w]| h && !w)?;
        let bus = c.lut("external", [req, local], |[r, h]| r && !h)?;
        let ready = c.lut("accepted", [local, bus, ack], |[h, b, a]| h || b && a)?;
        let mut result = Vec::with_capacity(self.width);
        for i in 0..self.width {
            result.push(mux(
                &mut c,
                &format!("read{i}"),
                local,
                response[i],
                word[1 + tag + i],
            )?);
        }
        c.output("ready", &[ready])?;
        c.output("rdata", &result)?;
        c.output("hit", &[hit])?;
        c.output("miss", &[miss])?;
        c.output("bypass", &[bypass])?;
        c.output("bus_req", &[bus])?;
        c.output("bus_we", &[store])?;
        c.output("bus_addr", &addr)?;
        c.output("bus_wdata", &data)?;

        // An acknowledged store writes the request word, an acknowledged
        // miss the response. No metadata changes while a transfer stalls.
        let fill = c.lut("fill", [bus, ack, device], |[b, a, io]| b && a && !io)?;
        let mut enables = vec![fill];
        for (level, &bit) in sel.iter().enumerate().rev() {
            let mut next = Vec::with_capacity(2 * enables.len());
            for (j, parent) in enables.into_iter().enumerate() {
                for side in 0..2 {
                    next.push(c.lut(
                        &format!("enable{level}_{j}_{side}"),
                        [parent, bit],
                        |[active, v]| active && v == (side == 1),
                    )?);
                }
            }
            enables = next;
        }
        let mut incoming = upper.to_vec();
        for i in 0..self.width {
            incoming.push(mux(
                &mut c,
                &format!("fill_data{i}"),
                we,
                response[i],
                data[i],
            )?);
        }
        for (j, (state, en)) in rows.iter().zip(enables).enumerate() {
            let valid = c.lut(&format!("valid{j}"), [state[0], en], |[old, write]| {
                old || write
            })?;
            let mut next = vec![valid];
            for (i, &new) in incoming.iter().enumerate() {
                next.push(mux(&mut c, &format!("next{j}_{i}"), en, state[i + 1], new)?);
            }
            c.next(state, &next)?;
        }
        Ok(c)
    }
}

fn mux(c: &mut Component, name: &str, select: Bit, lo: Bit, hi: Bit) -> Result<Bit, HdlError> {
    c.lut(name, [select, lo, hi], |[s, l, h]| if s { h } else { l })
}

// Inclusive unsigned comparison. The constant's trailing zeros cannot
// affect the answer. More significant unequal bits override the suffix.
fn threshold(c: &mut Component, addr: &[Bit], base: Option<u64>) -> Result<Bit, HdlError> {
    let Some(base) = base else {
        return c.lut("no_io", [], |[]| false);
    };
    if base == 0 {
        return c.lut("all_io", [], |[]| true);
    }
    let start = base.trailing_zeros() as usize;
    let mut ge = addr[start];
    for (i, &a) in addr.iter().enumerate().skip(start + 1) {
        let one = base >> i & 1 != 0;
        ge = c.lut(&format!("range{i}"), [a, ge], |[v, lower]| {
            if one {
                v && lower
            } else {
                v || lower
            }
        })?;
    }
    Ok(ge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_and_address_boundaries() -> Result<(), HdlError> {
        for bad in [
            Cache::new().lines(3),
            Cache::new().address_width(0),
            Cache::new().word_width(0),
            Cache::new().lines(512),
            Cache::new().bypass_from(256),
            Cache::new().word_width(usize::MAX),
        ] {
            assert!(bad.build().is_err());
        }
        for base in [
            None,
            Some(0),
            Some(1),
            Some(7),
            Some(0xcb),
            Some(0xf0),
            Some(255),
        ] {
            let config = Cache::new();
            let c = base.map_or(config, |n| config.bypass_from(n)).build()?;
            let mut sim = c.simulator()?;
            sim.drive("req", 1)?;
            for addr in 0..=255 {
                sim.drive("addr", addr)?;
                assert_eq!(
                    sim.read("bypass")?,
                    u64::from(base.is_some_and(|b| addr >= b))
                );
            }
        }
        let c = Cache::new()
            .address_width(64)
            .bypass_from(u64::MAX)
            .build()?;
        let mut sim = c.simulator()?;
        sim.drive("req", 1)?;
        sim.drive("addr", u64::MAX - 1)?;
        assert_eq!(sim.read("bypass")?, 0);
        sim.drive("addr", u64::MAX)?;
        assert_eq!(sim.read("bypass")?, 1);
        Ok(())
    }

    #[test]
    fn requests_with_wait_states_match_a_word_store() -> Result<(), HdlError> {
        // Include a single line, tagless storage and non-byte data.
        for (bits, width, lines, base) in [(4, 1, 1, 15), (4, 5, 16, 11), (8, 8, 4, 0xf0)] {
            let c = Cache::new()
                .address_width(bits)
                .word_width(width)
                .lines(lines)
                .bypass_from(base)
                .build()?;
            let mut s = c.simulator()?;
            let mut slots = vec![None; lines];
            let mask = (1 << width) - 1;
            let mut ram: Vec<u64> = (0..1 << bits).map(|a| (a * 19 + 7) & mask).collect();
            let mut seed = 7021u64;
            let mut random = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                seed >> 32
            };
            for i in 0..512 {
                // Revisit hot addresses and force a conflict at the same
                // index. Device reads can return a new value on each access.
                let addr = match i % 8 {
                    0 | 1 | 3 | 5 => 0,
                    2 | 4 => lines as u64 % base,
                    6 => base,
                    _ => random() % (1 << bits),
                };
                let io = addr >= base;
                let index = addr as usize % lines;
                let write = random() & 3 == 1;
                let hit = !io && slots[index] == Some(addr);
                let bus = write || !hit;
                let value = random() & mask;
                if io {
                    ram[addr as usize] = random() & mask;
                }
                s.drive("req", 1)?;
                s.drive("we", u64::from(write))?;
                s.drive("addr", addr)?;
                s.drive("wdata", value)?;
                let wait = if bus { random() % 4 } else { 0 };
                for n in 0..=wait {
                    let ack = if bus { n == wait } else { random() & 1 == 1 };
                    s.drive("mem_ready", u64::from(ack))?;
                    s.drive(
                        "mem_rdata",
                        if bus && ack && !write {
                            ram[addr as usize]
                        } else {
                            random() & mask
                        },
                    )?;
                    for (name, expected) in [
                        ("hit", hit),
                        ("miss", !hit && !io),
                        ("bypass", io),
                        ("ready", n == wait),
                        ("bus_req", bus),
                        ("bus_we", write),
                    ] {
                        assert_eq!(s.read(name)?, u64::from(expected), "step {i} {name}");
                    }
                    assert_eq!(s.read("bus_addr")?, addr);
                    assert_eq!(s.read("bus_wdata")?, value);
                    if n == wait && !write {
                        assert_eq!(s.read("rdata")?, ram[addr as usize]);
                    }
                    s.tick();
                }
                if write {
                    ram[addr as usize] = value;
                }
                if !io {
                    slots[index] = Some(addr);
                }
                s.drive("req", 0)?;
                s.drive("mem_ready", 1)?;
                for pin in ["hit", "miss", "bypass", "ready", "bus_req", "bus_we"] {
                    assert_eq!(s.read(pin)?, 0);
                }
                s.tick();
            }
        }
        Ok(())
    }

    #[cfg(feature = "mc-tick")]
    #[test]
    fn routed_cache_observes_the_handshake_before_each_edge() -> Result<(), HdlError> {
        use crate::{verify::simulate, PortLayout, Value};
        // One column for controls, one per word bus.
        let cache = Cache::new().bypass_from(0xf0).build()?;
        let mut pins = PortLayout::new();
        for (i, (name, width)) in cache.input_ports().chain(cache.output_ports()).enumerate() {
            if width == 1 {
                pins.insert(name.into(), (0, i as i32));
            } else {
                for j in 0..width {
                    pins.insert(format!("{name}[{j}]"), (i as i32 + 1, j as i32));
                }
            }
        }
        let c = cache.compile(&pins)?;
        assert_eq!(c.latches.len(), 60);
        let mut sim = simulate(&c.build, 4000).unwrap();
        sim.sim.discard_recording();
        let mut model = cache.simulator()?;
        let clk = c.clock.as_ref().unwrap().lever;
        let levers: Vec<_> = c
            .inputs
            .iter()
            .map(|name| {
                let key = format!("{}.lv", c.comp.vid(name, 1));
                (name, c.levers.iter().find(|(n, _)| *n == key).unwrap().1)
            })
            .collect();
        // Cold refill, hit, write-through stall and update, conflicting
        // allocation, device bypass sharing the same index, and eviction.
        for (we, addr, data, ack, response) in [
            (0, 4, 0, 0, 0),
            (0, 4, 0, 1, 9),
            (0, 4, 0, 0, 0),
            (1, 4, 5, 0, 0),
            (1, 4, 5, 1, 0),
            (0, 4, 0, 0, 0),
            (1, 8, 33, 1, 0),
            (0, 8, 0, 0, 0),
            (0, 240, 0, 1, 17),
            (1, 240, 45, 1, 0),
            (0, 8, 0, 0, 0),
            (0, 4, 0, 1, 5),
        ] {
            for (name, v) in [
                ("req", 1),
                ("we", we),
                ("addr", addr),
                ("wdata", data),
                ("mem_ready", ack),
                ("mem_rdata", response),
            ] {
                model.drive(name, v)?;
            }
            for &(name, (x, y, z)) in &levers {
                if sim.powered(x, y, z).unwrap() != (model.read(name)? != 0) {
                    sim.use_block(x, y, z);
                }
            }
            assert!(sim.settle(2000));
            // A successful fill changes miss to hit, so checking only
            // after the edge would miss a broken request to the bus.
            for (po, v) in &c.outputs {
                let bit = match v {
                    Value::Const(v) => u64::from(*v),
                    Value::Vid(id) => {
                        let (x, y, z) = c.probes[id];
                        u64::from(sim.on(x, y, z))
                    }
                };
                assert_eq!(bit, model.read(po)?, "{po} at {addr}");
            }
            model.tick();
            for _ in 0..2 {
                sim.use_block(clk.0, clk.1, clk.2);
                assert!(sim.settle(2000));
            }
        }
        Ok(())
    }
}
