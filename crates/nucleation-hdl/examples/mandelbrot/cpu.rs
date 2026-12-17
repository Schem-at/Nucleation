//! A two-address byte processor with fixed instruction ROM. The ROM is
//! decoded at elaboration to share address minterms across control bits.
//! The runtime PC still selects every instruction, including all branches.
use super::{
    isa::{
        Ins,
        Op::{self, *},
    },
    logic::{Byte, Logic},
};
use nucleation_hdl::{
    components::{Bit, Component},
    LaneLayout,
};
use std::collections::{BTreeMap, BTreeSet};

pub const SCREEN: u8 = 0xf0;
pub const MUL: u8 = 0xec;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub bus: Bus,
    pub size: usize,
    pub multiplier: bool,
    pub pipeline: bool,
}

impl Config {
    pub fn ram_size(self) -> u8 {
        if self.multiplier {
            MUL
        } else {
            SCREEN
        }
    }
}

impl From<Bus> for Config {
    fn from(bus: Bus) -> Self {
        Self {
            bus,
            size: 8,
            multiplier: false,
            pipeline: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Bus {
    // Direct addresses in the ROM give an exact set of observable words.
    Compact,
    Cached { wait: u8 },
    Full { cache: bool, wait: u8 },
}

impl Bus {
    // Indirect accesses can observe every byte. Keep the complete RAM
    // even in an otherwise specialized build.
    pub fn for_rom(self, rom: &[Ins]) -> Self {
        if !rom.iter().any(|i| matches!(i.op, Ldr | Str)) {
            return self;
        }
        match self {
            Self::Compact => Self::Full {
                cache: false,
                wait: 0,
            },
            Self::Cached { wait } => Self::Full { cache: true, wait },
            full => full,
        }
    }
}

// A pipelined ROM produces a horizontal control word. Each distinct
// predicate crosses the stage boundary once, even when used in several
// places (e.g. writeback, the cache and the data bus).
struct Decode<'a> {
    rom: &'a [Ins],
    lines: Vec<Bit>,
    stage: Option<BTreeMap<Bit, Bit>>,
}
impl Decode<'_> {
    fn field(&mut self, l: &mut Logic, f: impl Fn(usize, &Ins) -> bool) -> Bit {
        let terms: Vec<_> = self
            .rom
            .iter()
            .zip(&self.lines)
            .enumerate()
            .filter_map(|(i, (op, &v))| f(i, op).then_some(v))
            .collect();
        let input = l.or(&terms);
        let Some(stage) = &mut self.stage else {
            return input;
        };
        if input == l.lo {
            return input;
        }
        let id = stage.len();
        *stage
            .entry(input)
            .or_insert_with(|| l.state::<1>(&format!("issue{id}"))[0])
    }
    fn when(&mut self, l: &mut Logic, f: impl Fn(&Ins) -> bool) -> Bit {
        self.field(l, |_, x| f(x))
    }
    fn byte(&mut self, l: &mut Logic, f: impl Fn(&Ins) -> u8) -> Byte {
        std::array::from_fn(|i| self.when(l, |x| (f(x) >> i) & 1 != 0))
    }
}
fn reads_b(op: Op) -> bool {
    matches!(op, Mov | Add | Sub | Cmp | And | Or | Xor | Ldr | Str)
}
fn flags(op: Op) -> bool {
    matches!(op, Add | Sub | Cmp | Shl | Shr | Sqr | And | Or | Xor | Not)
}
fn writes(op: Op) -> bool {
    (flags(op) && op != Cmp) || matches!(op, Mov | Ldi | Ld | Ldr)
}
fn reads_a(op: Op) -> bool {
    flags(op) || matches!(op, St | Str)
}
fn jumps(op: Op) -> bool {
    matches!(op, Jmp | Jz | Jnz | Jc | Jnc | Jn | Jv | Call)
}

pub fn build(rom: &[Ins], config: impl Into<Config>) -> Component {
    processor(rom, config.into(), false).0
}

// Use the same instruction path, substituting a physical 2R1W tile for
// the synthesized storage and its read multiplexers.
#[cfg(feature = "mc-tick")]
pub fn with_register_ports(rom: &[Ins], config: Config) -> (Component, Option<LaneLayout>) {
    processor(rom, config, true)
}

fn processor(rom: &[Ins], mut config: Config, external: bool) -> (Component, Option<LaneLayout>) {
    assert!(!rom.is_empty() && rom.len() <= 256);
    assert!(matches!(config.size, 8 | 32 | 64));
    let bus = config.bus.for_rom(rom);
    config.bus = bus;
    let mut l = Logic::new();
    let pc: Byte = l.state("pc");
    let fetch = if config.pipeline {
        l.state("fetch_pc")
    } else {
        pc
    };
    let lines = (0..rom.len()).map(|i| l.eq(&fetch, i)).collect();
    let mut d = Decode {
        rom,
        lines,
        stage: config.pipeline.then(BTreeMap::new),
    };
    let z = l.state::<1>("z")[0];
    let c = l.state::<1>("c")[0];
    let n = l.state::<1>("n")[0];
    let v = l.state::<1>("v")[0];
    let mut regs = [[l.lo; 8]; 16];
    let (a, b, link) = if external {
        let a: Byte = l.c.input("q0", 8).unwrap().try_into().unwrap();
        let b: Byte = l.c.input("q1", 8).unwrap().try_into().unwrap();
        let ra = d.byte(&mut l, |x| if reads_a(x.op) { x.a } else { 0 });
        let rb = d.byte(&mut l, |x| match x.op {
            Ret => 15,
            op if reads_b(op) => x.b,
            _ => 0,
        });
        l.c.output("read_addr0", &ra[..4]).unwrap();
        l.c.output("read_addr1", &rb[..4]).unwrap();
        (a, b, b)
    } else {
        let mut a_bus = Vec::new();
        let mut b_bus = Vec::new();
        for (j, reg) in regs.iter_mut().enumerate() {
            if !matches!(bus, Bus::Full { .. })
                && !rom
                    .iter()
                    .any(|x| writes(x.op) && x.a == j as u8 || x.op == Call && j == 15)
            {
                continue;
            }
            *reg = l.state(&format!("r{j}"));
            let ra = d.when(&mut l, |x| reads_a(x.op) && x.a == j as u8);
            let rb = d.when(&mut l, |x| reads_b(x.op) && x.b == j as u8);
            a_bus.push((ra, *reg));
            b_bus.push((rb, *reg));
        }
        let a = l.bus(&a_bus);
        let b = l.bus(&b_bus);
        (a, b, regs[15])
    };
    let (load, stall, pixels) = memory(&mut l, &mut d, a, b, config);
    let sub = d.when(&mut l, |x| matches!(x.op, Sub | Cmp));
    let adder = l.add(a, b, sub);
    let (sum, carry, overflow) = (adder.sum, adder.carries[7], adder.overflow);
    let arith = d.when(&mut l, |x| matches!(x.op, Add | Sub | Cmp));
    let mut sources = vec![(arith, sum)];
    let mut carry_bits = vec![l.and(arith, carry)];
    for op in [And, Or, Xor, Not, Shl, Shr, Sqr] {
        let en = d.when(&mut l, |x| x.op == op);
        if en == l.lo {
            continue;
        }
        let data = match op {
            Sqr => l.square(a),
            Shl => {
                carry_bits.push(l.and(en, a[7]));
                [l.lo, a[0], a[1], a[2], a[3], a[4], a[5], a[6]]
            }
            Shr => {
                carry_bits.push(l.and(en, a[0]));
                [a[1], a[2], a[3], a[4], a[5], a[6], a[7], l.lo]
            }
            _ => std::array::from_fn(|i| match op {
                And => l.and(a[i], b[i]),
                Or => l.or(&[a[i], b[i]]),
                Xor => l.xor(a[i], b[i]),
                Not => l.not(a[i]),
                _ => unreachable!(),
            }),
        };
        sources.push((en, data));
    }
    let alu = l.bus(&sources);
    let nz = l.or(&alu);
    let next_flags = [l.not(nz), l.or(&carry_bits), alu[7], l.and(arith, overflow)];
    let update = d.when(&mut l, |x| flags(x.op));
    for (q, value) in [z, c, n, v].into_iter().zip(next_flags) {
        let next = l.select(update, q, value);
        l.c.next(&[q], &[next]).unwrap();
    }
    let inc = l.inc(pc);
    let imm = d.byte(&mut l, |x| if x.op == Ldi { x.b } else { 0 });
    let mov = d.when(&mut l, |x| x.op == Mov);
    let ld = d.when(&mut l, |x| matches!(x.op, Ld | Ldr));
    let call = d.when(&mut l, |x| x.op == Call);
    let wb = l.bus(&[
        (update, alu),
        (mov, b),
        (ld, load),
        (call, inc),
        (l.hi, imm),
    ]);
    let advance = l.not(stall);
    if external {
        let wa = d.byte(&mut l, |x| if x.op == Call { 15 } else { x.a });
        let writer = d.when(&mut l, |x| writes(x.op) || x.op == Call);
        let en = l.and(writer, advance);
        l.c.output("write_addr", &wa[..4]).unwrap();
        l.c.output("enable", &[en]).unwrap();
        l.c.output("data", &wb).unwrap();
    } else {
        for (j, &q) in regs.iter().enumerate() {
            if q[0] == l.lo {
                continue;
            }
            let enable = d.when(&mut l, |x| {
                writes(x.op) && x.a == j as u8 || j == 15 && x.op == Call
            });
            let en = l.and(enable, advance);
            let next = l.mux(en, q, wb);
            l.c.next(&q, &next).unwrap();
        }
    }
    let nz = l.not(z);
    let nc = l.not(c);
    let conditions = [(Jz, z), (Jnz, nz), (Jc, c), (Jnc, nc), (Jn, n), (Jv, v)];
    let halt = if config.pipeline {
        pipeline(&mut l, d, fetch, pc, link, conditions, stall)
    } else {
        let mut take = vec![d.when(&mut l, |x| matches!(x.op, Jmp | Call))];
        for (op, flag) in conditions {
            let op = d.when(&mut l, |x| x.op == op);
            take.push(l.and(op, flag));
        }
        let taken = l.or(&take);
        let target = d.byte(&mut l, |x| if jumps(x.op) { x.b } else { 0 });
        let branch = l.mux(taken, inc, target);
        let ret = d.when(&mut l, |x| x.op == Ret);
        let jump = l.mux(ret, branch, link);
        // Fill unused addresses of the 256-word instruction store with HALT.
        let live = d.when(&mut l, |x| x.op != Halt);
        let halt = l.not(live);
        let hold = l.or(&[halt, stall]);
        let next = l.mux(hold, jump, pc);
        l.c.next(&pc, &next).unwrap();
        halt
    };
    l.c.output("pixel", &pixels).unwrap();
    l.c.output("halt", &[halt]).unwrap();
    let lanes = if external {
        // Retain actual signal identities across lowering. A program
        // without arithmetic can instead group RAM, device and hit paths.
        if arith != l.lo {
            lanes(&l.c, wb, Some([adder.second, adder.carries, sum]))
        } else {
            lanes(&l.c, load, None)
        }
    } else {
        None
    };
    (l.c, lanes)
}

// The writeback tree combines three masked source words, then merges
// immediate and link values. The cache read mux selects the local word
// or a response which in turn selects between RAM and devices.
fn lanes(c: &Component, result: Byte, arithmetic: Option<[Byte; 3]>) -> Option<LaneLayout> {
    let name = |b| c.net_name(b).ok().map(str::to_owned);
    let word = |bits: Byte| bits.into_iter().map(name).collect::<Option<Vec<_>>>();
    let mut buses = vec![Vec::new(); 3];
    let mut first = Vec::new();
    for bit in result {
        let node = c.gate_inputs(bit)?;
        let (merge, sources) = if arithmetic.is_some() {
            let &[merge, _] = node else { return None };
            let &[alu, mov, load] = c.gate_inputs(merge)? else {
                return None;
            };
            (merge, [alu, mov, load])
        } else {
            let &[_, merge, hit] = node else { return None };
            let &[_, ram, device] = c.gate_inputs(merge)? else {
                return None;
            };
            (merge, [ram, device, hit])
        };
        first.push(name(merge)?);
        for (bus, source) in buses.iter_mut().zip(sources) {
            bus.push(name(source)?);
        }
    }
    let mut sources = buses.clone();
    if let Some(words) = arithmetic {
        for bits in words {
            sources.push(word(bits)?);
        }
    }
    Some(LaneLayout {
        anchors: (0..8).map(|i| format!("q0[{i}]")).collect(),
        regions: [vec![first, word(result)?], sources],
        buses,
    })
}

// Predict direct transfers and backward branches while fetching. Returns
// resolve in execute because R15 may be written by the previous instruction.
// The first stage never reads operands, so a dependent instruction always
// sees the previous write on the following edge, even for loads and flags.
fn pipeline(
    l: &mut Logic,
    mut d: Decode<'_>,
    fetch: Byte,
    pc: Byte,
    link: Byte,
    conditions: [(Op, Bit); 6],
    stall: Bit,
) -> Bit {
    let valid = l.state::<1>("exec_valid")[0];
    let live = d.when(l, |x| x.op != Halt);
    let stopped = l.not(live);
    let halt = l.and(valid, stopped);
    let hold = l.or(&[halt, stall]);

    // The predicted address is a ROM output on the fetch side of the
    // register. The alternative is part of the registered control word.
    let prediction = std::array::from_fn(|bit| {
        let terms: Vec<_> = d
            .rom
            .iter()
            .zip(&d.lines)
            .enumerate()
            .filter_map(|(i, (x, &line))| {
                let predict_taken =
                    matches!(x.op, Jmp | Call) || (jumps(x.op) && usize::from(x.b) < i);
                let target = if predict_taken {
                    x.b
                } else {
                    (i as u8).wrapping_add(1)
                };
                (target >> bit & 1 != 0).then_some(line)
            })
            .collect();
        l.or(&terms)
    });
    let ret = d.when(l, |x| x.op == Ret);
    let mut misses = vec![ret];
    for (op, condition) in conditions {
        let forward = d.field(l, |i, x| x.op == op && usize::from(x.b) >= i);
        let backward = d.field(l, |i, x| x.op == op && usize::from(x.b) < i);
        misses.push(l.and(forward, condition));
        let not_taken = l.not(condition);
        misses.push(l.and(backward, not_taken));
    }
    let flush = l.or(&misses);
    let alternative = std::array::from_fn(|bit| {
        d.field(l, |i, x| {
            if !jumps(x.op) || matches!(x.op, Jmp | Call) {
                return false;
            }
            let target = if usize::from(x.b) < i {
                (i as u8).wrapping_add(1)
            } else {
                x.b
            };
            target >> bit & 1 != 0
        })
    });
    let redirect = l.mux(ret, alternative, link);
    let predicted_or_corrected = l.mux(flush, prediction, redirect);
    let next_fetch = l.mux(hold, predicted_or_corrected, fetch);
    l.c.next(&fetch, &next_fetch).unwrap();
    let next_pc = l.mux(hold, fetch, pc);
    l.c.next(&pc, &next_pc).unwrap();
    // On a misprediction zero all side-effect enables. The discarded
    // fetch can neither halt the processor nor write the cache or a device.
    let accept = l.not(flush);
    let next_valid = l.select(hold, accept, valid);
    l.c.next(&[valid], &[next_valid]).unwrap();
    for (input, q) in d.stage.unwrap() {
        let issued = l.and(accept, input);
        let next = l.select(hold, issued, q);
        l.c.next(&[q], &[next]).unwrap();
    }
    halt
}

fn memory(
    l: &mut Logic,
    d: &mut Decode<'_>,
    data: Byte,
    pointer: Byte,
    config: Config,
) -> (Byte, Bit, Vec<Bit>) {
    let bus = config.bus;
    let ram_size = config.ram_size();
    let mut words: BTreeSet<_> = d
        .rom
        .iter()
        .filter(|x| matches!(x.op, St | Ld))
        .map(|x| x.b)
        .collect();
    words.extend(SCREEN..SCREEN + 8);
    if config.size > 8 || matches!(bus, Bus::Full { .. }) {
        words.extend(SCREEN..=255);
    }
    if config.multiplier {
        words.extend(MUL..SCREEN);
    }
    let mut operands = Vec::new();
    let mut panel = Vec::new();
    let mut pixels = Vec::new();
    let mut loads = Vec::new();
    let indirect_read = d.when(l, |x| x.op == Ldr);
    let indirect_write = d.when(l, |x| x.op == Str);
    let indirect = l.or(&[indirect_read, indirect_write]);
    for addr in words {
        if addr < ram_size && !matches!(bus, Bus::Compact) {
            continue;
        }

        let selected = if indirect == l.lo {
            l.lo
        } else {
            l.eq(&pointer, addr as usize)
        };
        // The two product bytes are live, read-only wires. The
        // operand and display ports each have a normal write latch.
        let product_port = config.multiplier && (MUL + 2..SCREEN).contains(&addr);
        let q = if product_port {
            [l.lo; 8]
        } else {
            l.state(&format!("m{addr}"))
        };
        let direct = d.when(l, |x| x.op == St && x.b == addr);
        let indexed = l.and(indirect_write, selected);
        let en = l.or(&[direct, indexed]);
        if !product_port {
            let next = l.mux(en, q, data);
            l.c.next(&q, &next).unwrap();
        }
        let direct = d.when(l, |x| x.op == Ld && x.b == addr);
        let indexed = l.and(indirect_read, selected);
        let read = l.or(&[direct, indexed]);
        if addr >= ram_size && addr < SCREEN {
            operands.push((read, q));
        } else {
            loads.push((read, q));
        }
        if addr >= SCREEN {
            panel.push((en, q));
        }
        if (SCREEN..SCREEN + 8).contains(&addr) {
            pixels.extend(q.into_iter().rev())
        }
    }
    if config.multiplier {
        let unit = nucleation_hdl::Multiplier::new()
            .word_width(8)
            .signed(true)
            .build()
            .unwrap();
        let pins =
            l.c.instance("mul", &unit, [("a", &operands[0].1), ("b", &operands[1].1)])
                .unwrap();
        let product = pins.output("product").unwrap();
        operands[2].1 = product[..8].try_into().unwrap();
        operands[3].1 = product[8..].try_into().unwrap();
        loads.extend(operands);
    }
    if config.size > 8 {
        super::screen::attach(l, &panel, data, config.size)
    }
    let io = l.bus(&loads);
    match bus {
        Bus::Compact => (io, l.lo, pixels),
        Bus::Full { .. } => {
            let (q, stall) = system_bus(l, d, data, io, Some((indirect, pointer)), config);
            (q, stall, pixels)
        }
        Bus::Cached { .. } => {
            let (q, stall) = system_bus(l, d, data, io, None, config);
            (q, stall, pixels)
        }
    }
}

// Write-through and address forwarding let the backing store and its read
// mux elaborate before the cache. Stores always require an accepted bus
// transaction. Reads are side-effect free, including speculated RAM data.
fn system_bus(
    l: &mut Logic,
    d: &mut Decode<'_>,
    data: Byte,
    io: Byte,
    indexed: Option<(Bit, Byte)>,
    config: Config,
) -> (Byte, Bit) {
    use nucleation_hdl::{Cache, Memory};
    let (cache, wait) = match config.bus {
        Bus::Compact => unreachable!(),
        Bus::Cached { wait } => (true, wait),
        Bus::Full { cache, wait } => (cache, wait),
    };
    let ram_size = config.ram_size();
    let req = d.when(l, |x| matches!(x.op, Ld | St | Ldr | Str));
    let store = d.when(l, |x| matches!(x.op, St | Str));
    let addr = d.byte(l, |x| if matches!(x.op, Ld | St) { x.b } else { 0 });
    let addr = if let Some((en, pointer)) = indexed {
        l.mux(en, addr, pointer)
    } else {
        addr
    };
    let device = l.eq(&addr[4..], 15);
    let device = if config.multiplier {
        let unit = l.eq(&addr[2..], (MUL >> 2) as usize);
        l.or(&[device, unit])
    } else {
        device
    };
    let count: Vec<Bit> = if wait == 0 {
        vec![]
    } else {
        l.c.state(
            "wait_count",
            l.clk,
            &vec![false; (u8::BITS - wait.leading_zeros()) as usize],
        )
        .unwrap()
    };
    let elapsed = l.eq(&count, wait as usize);
    let ready = l.or(&[device, elapsed]);
    let ram = l.not(device);
    let write = l.and(store, ram);
    let enable = l.and(write, ready);
    let ram_q: Byte = if indexed.is_some() {
        let memory = Memory::ram().depth(ram_size as usize).build().unwrap();
        let ports =
            l.c.instance(
                "ram",
                &memory,
                [
                    ("clk", &[l.clk][..]),
                    ("read_addr0", &addr),
                    ("write_addr", &addr),
                    ("data", &data),
                    ("enable", &[enable]),
                ],
            )
            .unwrap();
        ports.output("q0").unwrap().try_into().unwrap()
    } else {
        let addresses: BTreeSet<_> = d
            .rom
            .iter()
            .filter(|op| matches!(op.op, Ld | St) && op.b < ram_size)
            .map(|op| op.b)
            .collect();
        let mut reads = Vec::new();
        for address in addresses {
            let q = l.state(&format!("m{address}"));
            let selected = l.eq(&addr, address as usize);
            let en = l.and(selected, enable);
            let next = l.mux(en, q, data);
            l.c.next(&q, &next).unwrap();
            reads.push((selected, q));
        }
        l.bus(&reads)
    };
    let response = l.mux(device, ram_q, io);
    let (rdata, ack, bus_req) = if cache {
        let cache = Cache::new()
            .bypass_from(u64::from(ram_size))
            .build()
            .unwrap();
        let pins =
            l.c.instance(
                "dc",
                &cache,
                [
                    ("clk", &[l.clk][..]),
                    ("req", &[req]),
                    ("we", &[store]),
                    ("addr", &addr),
                    ("wdata", &data),
                    ("mem_ready", &[ready]),
                    ("mem_rdata", &response),
                ],
            )
            .unwrap();
        // The cache forwards unmodified word addresses and store data.
        assert_eq!(pins.output("bus_addr").unwrap(), addr);
        assert_eq!(pins.output("bus_wdata").unwrap(), data);
        (
            pins.output("rdata").unwrap().try_into().unwrap(),
            pins.output("ready").unwrap()[0],
            pins.output("bus_req").unwrap()[0],
        )
    } else {
        (response, ready, req)
    };
    let busy = l.not(ready);
    let waiting = l.and(bus_req, busy);
    if !count.is_empty() {
        let mut carry = l.hi;
        let next: Vec<_> = count
            .iter()
            .map(|&q| {
                let d = l.xor(q, carry);
                carry = l.and(q, carry);
                l.and(waiting, d)
            })
            .collect();
        l.c.next(&count, &next).unwrap();
    }
    let pending = l.not(ack);
    let stall = l.and(req, pending);
    (rdata, stall)
}
