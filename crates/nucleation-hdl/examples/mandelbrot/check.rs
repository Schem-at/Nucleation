//! Compare the generated circuit with an instruction interpreter and an
//! independent transaction model. The only driving input is the clock.
use super::{
    cpu::{Bus, SCREEN},
    isa::{Ins, Machine, Op},
};
use nucleation_hdl::components::{Bit, Component, Simulator};
#[derive(Debug, Default)]
pub struct Report {
    pub edges: usize,
    pub instructions: usize,
    pub stalls: usize,
    pub loads: usize,
    pub stores: usize,
    pub read_hits: usize,
    pub writes: usize,
    pub reads: usize,
    pub bypasses: usize,
    pub transfers: Vec<(u8, u32)>,
    pub pixels: [u8; 8],
    pub pages: Vec<[u8; 16]>,
}

struct Signals {
    regs: Vec<(usize, [Bit; 8])>,
    flags: [Bit; 4],
    pc: [Bit; 8],
    display: Vec<[Bit; 8]>,
    halt: Bit,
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
    fn new(c: &Component) -> Self {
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
        }
    }
    fn check(&self, s: &mut Simulator<'_>, m: &Machine, t: usize, halt: bool) {
        assert_eq!(sample(s, self.pc), m.pc, "PC at edge {t}");
        assert_eq!(s.bit(self.halt).unwrap(), halt, "HALT at edge {t}");
        for &(i, bits) in &self.regs {
            assert_eq!(sample(s, bits), m.regs[i], "R{i} at edge {t}");
        }
        assert_eq!(
            self.flags.map(|bit| s.bit(bit).unwrap()),
            [m.z, m.c, m.n, m.v],
            "ZCNV at edge {t}"
        );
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
    bus: Bus,
    mut observe: impl FnMut(usize, &mut Simulator<'_>),
) -> Report {
    let bus = bus.for_rom(rom);
    let mut s = c.simulator().unwrap();
    let mut m = Machine::default();
    let pins = Signals::new(c);
    let mut report = Report::default();
    let panel_en = c.signal("panel.enable");
    let mut tags = [None; 4];
    let (cache, wait, full) = match bus {
        Bus::Compact => (false, 0, false),
        Bus::Cached { wait } => (true, wait, false),
        Bus::Full { cache, wait } => (cache, wait, true),
    };
    loop {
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
        let bypass = request && addr >= SCREEN;
        let slot = &mut tags[addr as usize % tags.len()];
        let hit = cache && request && !bypass && *slot == Some(addr);
        let external = request && (store || !hit);
        let delay = if external && !bypass { wait } else { 0 };
        for part in 0..=delay {
            pins.check(&mut s, &m, report.edges, ins.op == Op::Halt);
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
                    assert_eq!(
                        s.read("dc.bus_wdata").unwrap(),
                        u64::from(m.regs[ins.a as usize])
                    );
                }
                if !store && part == delay {
                    assert_eq!(s.read("dc.rdata").unwrap(), u64::from(m.mem[addr as usize]));
                }
            }
            if let Some(en) = panel_en {
                if s.bit(en).unwrap() {
                    report.transfers.push((
                        s.read("panel.write_addr").unwrap() as u8,
                        s.read("panel.data").unwrap() as u32,
                    ));
                }
            }
            observe(report.edges, &mut s);
            if ins.op != Op::Halt {
                s.tick();
                report.edges += 1;
            }
        }
        m.step(rom);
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
        let name = if full && i < SCREEN as usize {
            format!("ram.word{i}")
        } else {
            format!("m{i}")
        };
        if full && i < SCREEN as usize || c.signal(&format!("{name}[0]")).is_some() {
            assert_eq!(s.read(&name).unwrap(), u64::from(expected), "{name}");
        } else {
            assert_eq!(expected, 0);
        }
    }
    if panel_en.is_some() {
        for i in 0..32 {
            let expected = report
                .transfers
                .iter()
                .rev()
                .find(|(addr, _)| *addr == i)
                .map_or(0, |(_, v)| *v);
            assert_eq!(s.read(&format!("panel.q{i}")).unwrap(), u64::from(expected));
        }
    }
    report.pixels = s.read("pixel").unwrap().reverse_bits().to_be_bytes();
    assert_eq!(report.pixels, m.mem[240..248]);
    report
}
