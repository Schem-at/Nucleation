//! Compare the generated circuit with an instruction interpreter and an
//! independent transaction model. The only driving input is the clock.
use super::{
    cpu::{Bus, Config, MUL, SCREEN},
    isa::{Ins, Machine, Op},
};
use nucleation_hdl::components::{Bit, Component, Simulator};
#[derive(Debug, Default)]
pub struct Report {
    pub edges: usize,
    pub instructions: usize,
    pub stalls: usize,
    pub bubbles: usize,
    pub loads: usize,
    pub stores: usize,
    pub read_hits: usize,
    pub writes: usize,
    pub reads: usize,
    pub bypasses: usize,
    pub mul_writes: usize,
    pub mul_reads: usize,
    pub transfers: Vec<(u8, u64)>,
    pub display_writes: Vec<(u8, u8)>,
    pub pixels: [u8; 8],
    pub pages: Vec<[u8; 16]>,
}

struct Signals {
    regs: Vec<(usize, [Bit; 8])>,
    flags: [Bit; 4],
    pc: [Bit; 8],
    display: Vec<[Bit; 8]>,
    halt: Bit,
    multiplier: Option<[[Bit; 8]; 4]>,
}

fn signals<const N: usize>(c: &Component, name: &str) -> [Bit; N] {
    std::array::from_fn(|i| c.signal(&format!("{name}[{i}]")).unwrap())
}
fn sample(s: &mut Simulator<'_>, word: [Bit; 8]) -> u8 {
    word.into_iter()
        .rev()
        .fold(0, |v, bit| 2 * v + u8::from(s.bit(bit).unwrap()))
}

impl Signals {
    fn new(c: &Component, multiplier: bool) -> Self {
        let regs = (0..16)
            .filter(|i| c.signal(&format!("r{i}[0]")).is_some())
            .map(|i| (i, signals(c, &format!("r{i}"))))
            .collect();
        Self {
            regs,
            pc: signals(c, "pc"),
            flags: ["z", "c", "n", "v"].map(|name| c.signal(name).unwrap()),
            display: (SCREEN..=255)
                .take_while(|i| c.signal(&format!("m{i}[0]")).is_some())
                .map(|i| signals(c, &format!("m{i}")))
                .collect(),
            halt: c.signal("halt").unwrap(),
            multiplier: multiplier.then(|| {
                let bits: [Bit; 16] = signals(c, "mul.product");
                [
                    signals(c, "mul.a"),
                    signals(c, "mul.b"),
                    bits[..8].try_into().unwrap(),
                    bits[8..].try_into().unwrap(),
                ]
            }),
        }
    }
    fn check(&self, s: &mut Simulator<'_>, m: &Machine, t: usize, halt: Option<bool>) {
        if let Some(halt) = halt {
            assert_eq!(sample(s, self.pc), m.pc, "PC at edge {t}");
            assert_eq!(s.bit(self.halt).unwrap(), halt, "HALT at edge {t}");
        } else {
            assert_eq!(
                s.read("fetch_pc").unwrap(),
                u64::from(m.pc),
                "refetch at edge {t}"
            );
            assert!(!s.bit(self.halt).unwrap());
        }
        for &(i, bits) in &self.regs {
            assert_eq!(sample(s, bits), m.regs[i], "R{i} at edge {t}");
        }
        assert_eq!(
            self.flags.map(|bit| s.bit(bit).unwrap()),
            [m.z, m.c, m.n, m.v],
            "ZCNV at edge {t}"
        );
        if let Some(ports) = &self.multiplier {
            for (j, &port) in ports.iter().enumerate() {
                assert_eq!(
                    sample(s, port),
                    m.mem[MUL as usize + j],
                    "multiplier byte {j} at edge {t}"
                );
            }
        }
        for (j, &bits) in self.display.iter().enumerate() {
            assert_eq!(
                sample(s, bits),
                m.mem[SCREEN as usize + j],
                "display {j} at edge {t}"
            );
        }
    }
}

pub fn run(
    c: &Component,
    rom: &[Ins],
    config: impl Into<Config>,
    mut observe: impl FnMut(usize, &mut Simulator<'_>),
) -> Report {
    let config = config.into();
    let bus = config.bus.for_rom(rom);
    let mut s = c.simulator().unwrap();
    let mut m = if config.multiplier {
        Machine::with_multiplier()
    } else {
        Machine::default()
    };
    let pins = Signals::new(c, config.multiplier);
    let mut report = Report::default();
    let panel_en = c.signal("panel.enable");
    let mut tags = [None; 4];
    let (cache, wait, full) = match bus {
        Bus::Compact => (false, 0, false),
        Bus::Cached { wait } => (true, wait, false),
        Bus::Full { cache, wait } => (cache, wait, true),
    };
    let valid = c.signal("exec_valid");
    assert_eq!(valid.is_some(), config.pipeline);
    let mut bubble = config.pipeline;
    loop {
        if bubble {
            assert!(
                !s.bit(valid.unwrap()).unwrap(),
                "expected bubble at edge {}",
                report.edges
            );
            pins.check(&mut s, &m, report.edges, None);
            if cache {
                assert_eq!(s.read("dc.bus_req").unwrap(), 0);
            }
            if let Some(en) = panel_en {
                assert!(!s.bit(en).unwrap());
            }
            observe(report.edges, &mut s);
            s.tick();
            report.bubbles += 1;
            report.edges += 1;
        }
        assert!(
            report.instructions < 10_000_000,
            "instruction limit exceeded at PC {}",
            m.pc
        );
        let ins = rom.get(m.pc as usize).copied().unwrap_or(Ins {
            op: Op::Halt,
            a: 0,
            b: 0,
        });
        let addr = if matches!(ins.op, Op::Ldr | Op::Str) {
            m.regs[ins.b as usize]
        } else {
            ins.b
        };
        let store = matches!(ins.op, Op::St | Op::Str);
        let request = store || matches!(ins.op, Op::Ld | Op::Ldr);
        let bypass = request && addr >= config.ram_size();
        let slot = &mut tags[addr as usize % tags.len()];
        let hit = cache && request && !bypass && *slot == Some(addr);
        let external = request && (store || !hit);
        let delay = if external && !bypass { wait } else { 0 };
        for part in 0..=delay {
            if let Some(valid) = valid {
                assert!(
                    s.bit(valid).unwrap(),
                    "unexpected bubble at edge {}",
                    report.edges
                );
            }
            pins.check(&mut s, &m, report.edges, Some(ins.op == Op::Halt));
            if cache && request {
                for (name, expected) in [
                    ("dc.hit", hit),
                    ("dc.miss", !hit && !bypass),
                    ("dc.bypass", bypass),
                    ("dc.bus_req", external),
                    ("dc.bus_we", store),
                    ("dc.ready", part == delay),
                ] {
                    assert_eq!(
                        s.read(name).unwrap(),
                        u64::from(expected),
                        "{name} at edge {}",
                        report.edges
                    );
                }
                assert_eq!(s.read("dc.bus_addr").unwrap(), u64::from(addr));
                if store {
                    let data = s.read("dc.bus_wdata").unwrap() as u8;
                    assert_eq!(data, m.regs[ins.a as usize]);
                    if addr >= SCREEN && panel_en.is_some() {
                        report
                            .display_writes
                            .push((s.read("dc.bus_addr").unwrap() as u8, data));
                    }
                }
                if !store && part == delay {
                    assert_eq!(s.read("dc.rdata").unwrap(), u64::from(m.mem[addr as usize]));
                }
            }
            if let Some(en) = panel_en {
                if s.bit(en).unwrap() {
                    report.transfers.push((
                        s.read("panel.write_addr").unwrap() as u8,
                        s.read("panel.data").unwrap(),
                    ));
                }
            }
            observe(report.edges, &mut s);
            if ins.op != Op::Halt {
                s.tick();
                report.edges += 1;
            }
        }
        let old_pc = m.pc;
        m.step(rom);
        bubble = config.pipeline
            && match ins.op {
                Op::Ret => true,
                Op::Jz | Op::Jnz | Op::Jc | Op::Jnc | Op::Jn | Op::Jv => {
                    let taken = match ins.op {
                        Op::Jz => m.z,
                        Op::Jnz => !m.z,
                        Op::Jc => m.c,
                        Op::Jnc => !m.c,
                        Op::Jn => m.n,
                        Op::Jv => m.v,
                        _ => unreachable!(),
                    };
                    taken != (ins.b < old_pc)
                }
                _ => false,
            };
        report.instructions += 1;
        if m.halted {
            break;
        }
        if request {
            report.stalls += delay as usize;
            if store {
                report.stores += 1
            } else {
                report.loads += 1
            }
            if bypass {
                report.bypasses += 1;
                if addr < SCREEN {
                    if store {
                        report.mul_writes += 1;
                    } else {
                        report.mul_reads += 1;
                    }
                }
                if panel_en.is_some() && store && addr == 255 {
                    assert_eq!(pins.display.len(), 16);
                    report
                        .pages
                        .push(std::array::from_fn(|i| sample(&mut s, pins.display[i])));
                }
            } else {
                *slot = Some(addr);
                if store {
                    report.writes += 1
                } else if hit {
                    report.read_hits += 1
                } else {
                    report.reads += 1
                }
            }
        }
    }
    for (i, &expected) in m.mem.iter().enumerate() {
        if config.multiplier && (MUL + 2..SCREEN).contains(&(i as u8)) {
            // Read-only wires were checked at every edge.
            continue;
        }
        let name = if full && i < config.ram_size() as usize {
            format!("ram.word{i}")
        } else {
            format!("m{i}")
        };
        if full && i < config.ram_size() as usize || c.signal(&format!("{name}[0]")).is_some() {
            assert_eq!(s.read(&name).unwrap(), u64::from(expected), "{name}");
        } else {
            assert_eq!(expected, 0);
        }
    }
    if panel_en.is_some() {
        for i in 0..config.size {
            let expected = report
                .transfers
                .iter()
                .rev()
                .find(|(addr, _)| *addr as usize == i)
                .map_or(0, |(_, v)| *v);
            assert_eq!(s.read(&format!("panel.q{i}")).unwrap(), expected);
        }
    }
    report.pixels = s.read("pixel").unwrap().reverse_bits().to_be_bytes();
    assert_eq!(report.pixels, m.mem[240..248]);
    report
}
