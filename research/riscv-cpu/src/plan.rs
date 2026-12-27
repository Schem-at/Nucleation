//! The machine as numbers: what each component must provide, and whether one instruction fits the
//! clock. Redstone delays are exact, so [`budgets`] adds up those of the machine as it was routed.

use std::collections::BTreeMap;

use crate::clock::{ClockConfig, RELAUNCH_GT, STALL_SETUP_GT};
use crate::contract::{check_ports, BuiltTile, BusSpec, P3};
use crate::gpu_link::{gpu, LinkTiming};
use crate::lsu::LOAD_LEAD;
use crate::wall::{INVERTED_GT, TOWER_GT};

/// What Stage 2 relies on. Pin positions are read from the tile itself, so a component may move
/// its pins or shrink without breaking the machine.
#[derive(Clone, Copy, Debug)]
pub struct Component {
    pub name: &'static str,
    /// Largest delay from the inputs (or the clock edge) to the outputs, in game ticks.
    pub max_latency_gt: u32,
    /// The greatest size the assembly has been tried with.
    pub envelope: P3,
    pub inputs: &'static [(&'static str, usize)],
    pub outputs: &'static [(&'static str, usize)],
}

pub const COMPONENTS: [Component; 8] = [
    Component {
        name: "imem",
        max_latency_gt: 122,
        envelope: (194, 84, 166),
        inputs: &[("addr", 11)],
        outputs: &[("rdata", 32)],
    },
    Component {
        name: "dmem",
        max_latency_gt: 152,
        envelope: (202, 112, 311),
        inputs: &[
            ("addr", 11),
            ("wdata", 32),
            ("we", 1),
            ("we_mask", 4),
            ("clk", 1),
        ],
        outputs: &[("rdata", 32)],
    },
    Component {
        name: "decoder",
        max_latency_gt: 30,
        envelope: (66, 18, 52),
        inputs: &[("instr", 32)],
        outputs: &[
            ("rs1_addr", 5),
            ("rs2_addr", 5),
            ("rd_addr", 5),
            ("rf_we", 1),
            ("alu_op", 4),
            ("alu_src_a", 1),
            ("alu_src_b", 1),
            ("br_op", 3),
            ("is_branch", 1),
            ("is_jal", 1),
            ("is_jalr", 1),
            ("is_lui", 1),
            ("mem_read", 1),
            ("mem_write", 1),
            ("mem_size", 2),
            ("mem_unsigned", 1),
            ("wb_sel", 2),
            ("is_halt", 1),
        ],
    },
    Component {
        name: "imm_gen",
        max_latency_gt: 28,
        envelope: (64, 14, 44),
        inputs: &[("instr", 32)],
        outputs: &[("imm", 32)],
    },
    Component {
        name: "regfile",
        max_latency_gt: 34,
        envelope: (55, 78, 36),
        inputs: &[
            ("rs1_addr", 5),
            ("rs2_addr", 5),
            ("rd_addr", 5),
            ("rd_data", 32),
            ("rd_we", 1),
            ("reset", 1),
            ("clk", 1),
        ],
        outputs: &[("rs1_data", 32), ("rs2_data", 32)],
    },
    Component {
        name: "pc_unit",
        max_latency_gt: 34,
        envelope: (17, 66, 18),
        inputs: &[
            ("next_pc", 32),
            ("pc_src", 1),
            ("pc_we", 1),
            ("reset", 1),
            ("clk", 1),
        ],
        outputs: &[("pc", 32), ("pc_plus4", 32)],
    },
    Component {
        name: "alu",
        max_latency_gt: 72,
        envelope: (71, 70, 76),
        inputs: &[("a", 32), ("b", 32), ("op", 4), ("br_op", 3)],
        outputs: &[("y", 32), ("br_taken", 1), ("zero", 1)],
    },
    Component {
        name: "gpu",
        max_latency_gt: 376,
        envelope: (482, 250, 219),
        inputs: &[("addr", 5), ("wdata", 32), ("we", 1), ("re", 1), ("clk", 1)],
        outputs: &[("rdata", 32), ("drawing", 1), ("multiplying", 1)],
    },
];

pub fn component(name: &str) -> &'static Component {
    COMPONENTS
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no component {name}"))
}

/// Why a tile cannot take the place of `component`; empty if it can. The design-rule check is
/// separate, see [`crate::drc`].
pub fn accept(component: &Component, tile: &BuiltTile) -> Vec<String> {
    let specs: Vec<BusSpec> = (component.inputs.iter().map(|&(n, w)| BusSpec::input(n, w)))
        .chain(
            component
                .outputs
                .iter()
                .map(|&(n, w)| BusSpec::output(n, w)),
        )
        .collect();
    let mut problems = check_ports(tile, &specs);
    let known = |n: &String| specs.iter().any(|s| s.name == n);
    for name in tile.inputs.keys().filter(|n| !known(n)) {
        problems.push(format!(
            "input {name} is not in the contract and would float"
        ));
    }
    if tile.latency_gt > component.max_latency_gt {
        problems.push(format!(
            "{} gt, budget {}",
            tile.latency_gt, component.max_latency_gt
        ));
    }
    let (d, e) = (tile.dims, component.envelope);
    if d.0 > e.0 || d.1 > e.1 || d.2 > e.2 {
        problems.push(format!("{d:?} does not fit the reserved {e:?}"));
    }
    problems
}

/// A path that must be finished before a strobe.
#[derive(Clone, Debug)]
pub struct Budget {
    pub path: &'static str,
    pub needs: Vec<(String, u32)>,
    pub has: u32,
}

impl Budget {
    pub fn needed(&self) -> u32 {
        self.needs.iter().map(|n| n.1).sum()
    }

    pub fn margin(&self) -> i32 {
        self.has as i32 - self.needed() as i32
    }
}

/// Setup of the registers and the PC before their clock, and hold after it, from the register
/// file's `DESIGN.md`.
const REGISTER_SETUP: u32 = 12;
const REGISTER_HOLD: u32 = 42;
/// The same for the data memory: setup before the clock, and how long after the read delay the
/// address has to stay.
const MEMORY_SETUP: u32 = 8;
const MEMORY_HOLD: u32 = 4;
/// A repeater latch closes when its enable falls; the data must have passed it by then.
const LATCH_SETUP: u32 = 4;

type Way = Vec<(String, u32)>;

/// Delays by name, as `build_cpu` records them: buses as `FROM>TO`, wires as `FROM to TO`, taps of
/// the result as `tap TO`.
struct Delays<'a>(&'a BTreeMap<String, u32>);

impl Delays<'_> {
    fn get(&self, name: &str) -> u32 {
        *self
            .0
            .get(name)
            .unwrap_or_else(|| panic!("no delay {name}"))
    }

    /// One after the other.
    fn way(&self, names: &[&str]) -> Way {
        names
            .iter()
            .map(|&n| (n.to_string(), self.get(n)))
            .collect()
    }

    /// Through a bus and the part behind it, whose latency counts.
    fn through(&self, bus: &str) -> Way {
        let part = bus.split('>').nth(1).and_then(|to| to.split('.').next());
        let part = part.unwrap_or_else(|| panic!("{bus} is no bus"));
        self.way(&[bus, &format!("{part} latency")])
    }

    /// The slowest of the wires whose name starts so.
    fn slowest(&self, prefix: &str) -> Way {
        let all = self.0.iter().filter(|(n, _)| n.starts_with(prefix));
        let (name, &gt) = all
            .max_by_key(|(_, &gt)| gt)
            .unwrap_or_else(|| panic!("no {prefix}"));
        vec![(name.clone(), gt)]
    }

    /// From a bit of the ALU's result to the pin that reads it.
    fn tap(&self, to: &str) -> Way {
        let taps = self
            .0
            .keys()
            .filter(|n| n.starts_with(&format!("tap {to}")));
        let ways = taps
            .filter(|n| !n.ends_with(" wire"))
            .map(|n| self.way(&[n, &format!("{n} wire")]));
        longest(ways.collect())
    }

    /// From the sequencer through the strobe copies to a pin.
    fn strobe(&self, strobe: &str, copy: &str) -> Way {
        [
            self.way(&[
                &format!("seq.{strobe} to strobes.{strobe}"),
                "strobes latency",
            ]),
            self.slowest(&format!("strobes.{copy}")),
        ]
        .concat()
    }
}

fn sum(way: &Way) -> u32 {
    way.iter().map(|n| n.1).sum()
}

fn longest(ways: Vec<Way>) -> Way {
    ways.into_iter().max_by_key(sum).unwrap_or_default()
}

/// Every setup and hold path of the machine under `clock`.
pub fn budgets(clock: &ClockConfig, delays: &BTreeMap<String, u32>) -> Vec<Budget> {
    let d = Delays(delays);
    // Control pins of selectors and latches: up the tower to all bits.
    let tower = || vec![("tower".to_string(), INVERTED_GT)];
    let hold = |what: &str, gt: u32| vec![(what.to_string(), gt)];
    let latch = || hold("latch setup", LATCH_SETUP);

    // From FETCH to the inputs of the ALU, with rs1 and rs2 or the immediate.
    let instruction = [
        d.strobe("fetch", "fetch_ir"),
        tower(),
        d.way(&["ir latency"]),
    ]
    .concat();
    let decoded = [
        instruction.clone(),
        d.through("ir.out>decoder.instr"),
        d.way(&["decoder fold"]),
    ]
    .concat();
    let read = |port: &str, data: &str| {
        let address = d.slowest(&format!("decoder.{port}"));
        [
            decoded.clone(),
            address,
            d.way(&["regfile risers", "regfile latency", data]),
        ]
        .concat()
    };
    let immediate = [
        instruction.clone(),
        d.through("ir.out>imm_gen.instr"),
        d.way(&["imm_gen fold"]),
    ]
    .concat();
    let a = || d.way(&["opa latency", "opa.out>alu.a"]);
    let b = || d.way(&["opb latency", "opb.out>alu.b"]);
    let select = [
        longest(vec![
            [d.slowest("operands.pick_a"), tower(), a()].concat(),
            [d.slowest("operands.pick_b"), tower(), b()].concat(),
        ]),
        d.way(&["alu latency"]),
    ]
    .concat();
    let operands = longest(vec![
        [read("rs1_addr", "regfile.rs1_data>opa.rs1"), a()].concat(),
        [read("rs2_addr", "regfile.rs2_data>opb.rs2"), b()].concat(),
        [immediate.clone(), d.way(&["imm_gen.imm>opb.imm"]), b()].concat(),
        [
            decoded.clone(),
            longest(vec![
                d.slowest("decoder.alu_op"),
                d.slowest("decoder.br_op"),
            ]),
        ]
        .concat(),
    ]);
    let result = longest(vec![
        [operands, d.way(&["alu latency"])].concat(),
        [
            decoded.clone(),
            longest(vec![
                d.slowest("decoder.alu_src_"),
                d.slowest("decoder.is_branch to "),
            ]),
            d.way(&["operands latency"]),
            select.clone(),
        ]
        .concat(),
    ]);
    // A branch turns to PC + immediate at EXEC. The operands are there; only the choice is new. No
    // other instruction does that, and a branch neither loads nor stores.
    let target = [
        d.strobe("exec", "exec_again"),
        d.way(&[
            "again latency",
            "again.q to operands.again",
            "operands latency",
        ]),
        select,
        d.way(&["alu.y>pc.next_pc"]),
    ]
    .concat();
    let turned = [
        d.strobe("exec", "exec_taken"),
        hold("latch of the branch", 26),
        d.way(&["taken.out to pc_select.br_taken"]),
        d.way(&["pc_select latency", "pc_select.pc_src to pc.pc_src"]),
    ]
    .concat();

    // From the result to the load aligner, and through it to the latch.
    let region = [d.tap("region.a"), d.way(&["region latency"])].concat();
    let mut sources = vec![
        [
            d.through("alu.y>dmem.addr"),
            d.way(&["dmem fold"]),
            d.through("dmem.rdata>read.dmem"),
        ]
        .concat(),
        [
            d.through("alu.y>fetch.y"),
            d.through("fetch.out>imem.addr"),
            d.way(&["imem fold"]),
            d.through("imem.rdata>read.imem"),
        ]
        .concat(),
        [
            region.clone(),
            d.slowest("region.sel_"),
            tower(),
            d.way(&["read latency"]),
        ]
        .concat(),
    ];
    let aligned = || {
        [
            d.through("read.out>load.data"),
            d.through("load.out>wb.mem"),
            latch(),
        ]
        .concat()
    };
    let steer = [
        d.tap("load.a"),
        hold("load aligner setup", LOAD_LEAD),
        d.way(&["load latency"]),
        d.through("load.out>wb.mem"),
        latch(),
    ]
    .concat();
    let plain = longest(vec![
        [result.clone(), d.through("alu.y>wb.y")].concat(),
        [immediate, d.through("imm_gen.imm>wb.imm")].concat(),
        [
            decoded.clone(),
            d.slowest("decoder.wb_sel"),
            d.way(&["steer latency"]),
            d.slowest("steer.sel_wb"),
            tower(),
            d.way(&["wb latency"]),
        ]
        .concat(),
    ]);
    let loaded = longest(vec![
        [result.clone(), longest(sources.clone()), aligned()].concat(),
        [result.clone(), steer].concat(),
        [plain, latch()].concat(),
    ]);
    let store = longest(vec![
        [
            result.clone(),
            region.clone(),
            d.slowest("region.dmem_we to "),
        ]
        .concat(),
        [
            result.clone(),
            d.tap("store.a"),
            d.way(&["store latency"]),
            d.slowest("store.mask"),
        ]
        .concat(),
        [result.clone(), d.way(&["alu.y>dmem.addr", "dmem fold"])].concat(),
        [
            read("rs2_addr", "regfile.rs2_data>store.data"),
            d.way(&["store latency", "store.out>dmem.wdata", "dmem fold"]),
        ]
        .concat(),
    ]);

    let at = |strobe: &str, copy: &str| sum(&d.strobe(strobe, copy));
    let to_latch = clock.exec + clock.mem + at("mem", "mem_latch") + TOWER_GT;
    let to_pc = clock.mem + clock.wb + at("wb", "wb_pc");
    let fetched = [
        d.way(&["fetch latency"]),
        d.through("fetch.out>imem.addr"),
        d.way(&["imem fold"]),
        d.through("imem.rdata>ir.in"),
        latch(),
    ]
    .concat();
    let mut all = vec![
        Budget {
            path: "WB to FETCH: next instruction at the instruction latch",
            needs: [
                longest(vec![
                    [
                        d.strobe("wb", "wb_pc"),
                        d.way(&["pc latency", "pc.pc>fetch.pc"]),
                    ]
                    .concat(),
                    [d.strobe("data", "data_"), tower()].concat(),
                ]),
                fetched,
            ]
            .concat(),
            has: clock.tail + RELAUNCH_GT + clock.fetch + at("fetch", "fetch_ir") + TOWER_GT,
        },
        Budget {
            path: "FETCH to EXEC: halt_req at the sequencer",
            needs: [decoded.clone(), d.slowest("decoder.is_halt to ")].concat(),
            has: clock.exec,
        },
        Budget {
            path: "FETCH to EXEC: comparison at the branch latch",
            needs: [result.clone(), d.slowest("alu.br_taken to "), latch()].concat(),
            has: clock.exec + at("exec", "exec_taken"),
        },
        Budget {
            path: "FETCH to MEM: result or load data at the result latch",
            needs: loaded,
            has: to_latch,
        },
        Budget {
            path: "FETCH to MEM: address, data and write enables at the data memory",
            needs: [store, hold("memory setup", MEMORY_SETUP)].concat(),
            has: clock.exec + clock.mem + at("mem", "mem_dmem"),
        },
        Budget {
            path: "EXEC to WB: branch target at the PC",
            needs: [
                longest(vec![target, turned]),
                hold("register setup", REGISTER_SETUP),
            ]
            .concat(),
            has: to_pc,
        },
        Budget {
            path: "MEM to WB: result at the register file",
            needs: [
                d.strobe("mem", "mem_latch"),
                tower(),
                d.way(&["wb latency", "wb.out>regfile.rd_data"]),
                hold("register setup", REGISTER_SETUP),
            ]
            .concat(),
            has: clock.wb + at("wb", "wb_rf"),
        },
        Budget {
            path: "WB to FETCH: register hold before the next instruction",
            needs: [
                longest(vec![d.strobe("wb", "wb_rf"), d.strobe("wb", "wb_pc")]),
                hold("register hold", REGISTER_HOLD),
            ]
            .concat(),
            has: clock.tail + RELAUNCH_GT + clock.fetch,
        },
        Budget {
            path: "MEM to WB: store hold before the address can change",
            needs: [
                d.strobe("mem", "mem_dmem"),
                d.way(&["dmem latency"]),
                hold("memory hold", MEMORY_HOLD),
            ]
            .concat(),
            // A new address has to come out of the registers or the PC and through the ALU.
            has: clock.wb
                + (at("wb", "wb_rf") + d.get("regfile.rs1_data>opa.rs1"))
                    .min(at("wb", "wb_pc") + d.get("pc.pc>opa.pc")),
        },
    ];
    if delays.contains_key("gpu latency") {
        let index = [d.tap("link.a"), d.way(&["link decodes"])].concat();
        let enable = [region.clone(), d.slowest("region.mmio_we to ")].concat();
        let command = longest(vec![
            [
                read("rs2_addr", "regfile.rs2_data>link.wdata"),
                d.way(&["link inverts", "link.gpu_wdata>gpu.wdata"]),
            ]
            .concat(),
            [
                result.clone(),
                d.tap("link.a"),
                d.way(&["link inverts", "link.gpu_wdata>gpu.wdata"]),
            ]
            .concat(),
            [result.clone(), d.tap("gpu.addr")].concat(),
            [
                result.clone(),
                enable.clone(),
                d.way(&["link enables"]),
                d.slowest("link.gpu_we"),
            ]
            .concat(),
        ]);
        sources = vec![
            [
                d.tap("gpu.addr"),
                hold("gpu read", gpu::READ_GT),
                d.way(&["gpu.rdata>flip.in"]),
            ]
            .concat(),
            [
                region.clone(),
                d.slowest("region.sel_mmio to link"),
                d.way(&["link decodes"]),
                d.slowest("link.gpu_re"),
                hold("gpu enable", gpu::ENABLE_GT),
                d.way(&["gpu.rdata>flip.in"]),
            ]
            .concat(),
            [index, d.slowest("link.flip_back"), tower()].concat(),
        ];
        let clock_pin = sum(&d.slowest("link.gpu_clk"));
        all.extend([
            Budget {
                path: "FETCH to MEM: load data of the GPU at the result latch",
                needs: [
                    result.clone(),
                    longest(sources),
                    d.way(&["flip latency"]),
                    d.through("flip.out>read.gpu"),
                    aligned(),
                ]
                .concat(),
                has: to_latch,
            },
            Budget {
                path: "FETCH to MEM: write enable at the GPU link",
                needs: [result, enable, d.way(&["link enables"])].concat(),
                has: clock.exec + clock.mem + at("mem", "mem_link"),
            },
            Budget {
                path: "FETCH to the GPU's clock: address, data and write enable",
                needs: [command, hold("gpu setup", gpu::PHASE_GT)].concat(),
                has: clock.exec
                    + clock.mem
                    + at("mem", "mem_link")
                    + d.get("link raises clock")
                    + clock_pin,
            },
            Budget {
                path: "The GPU's clock to its engine: busy",
                needs: [
                    d.slowest("link.gpu_clk"),
                    hold("gpu busy", gpu::BUSY_GT),
                    longest(vec![
                        d.slowest("gpu.drawing to "),
                        d.slowest("gpu.multiplying to "),
                    ]),
                ]
                .concat(),
                has: d.get("link waits for busy"),
            },
            Budget {
                path: "The GPU's clock: length of its shorter phase",
                needs: hold("gpu phase", gpu::PHASE_GT),
                has: d.get("link clock high").min(d.get("link clock low")),
            },
            Budget {
                path: "MEM to launch: stall at the sequencer",
                needs: [
                    d.strobe("mem", "mem_link"),
                    d.way(&["link raises stall"]),
                    d.slowest("link.stall to "),
                    hold("stall setup", STALL_SETUP_GT),
                ]
                .concat(),
                has: clock.wb + clock.tail,
            },
        ]);
    }
    all
}

/// The shortest clock that would leave `spare` game ticks on every one of these paths, as far as the
/// sequencer allows. Its delay line changes with it, so the machine has to be wired again.
pub fn tightest(clock: &ClockConfig, budgets: &[Budget], spare: i32) -> ClockConfig {
    let even = |gt: i32| (gt + gt.rem_euclid(2)).max(0) as u32;
    let least = |paths: &[&str], now: u32, floor: u32| {
        let of = budgets
            .iter()
            .filter(|b| paths.iter().any(|p| b.path.starts_with(p)));
        let margin = of.map(Budget::margin).min().unwrap_or(0);
        even(now as i32 - margin + spare).max(floor)
    };
    let floor = ClockConfig::FASTEST;
    let fetch = least(&["WB to FETCH"], clock.fetch, floor.fetch);
    let exec = least(&["FETCH to EXEC"], clock.exec, floor.exec);
    let loaded = ["FETCH to MEM", "FETCH to the GPU's clock"];
    let mem = least(&loaded, clock.exec + clock.mem, 0).saturating_sub(exec);
    let wb = least(&["MEM to WB", "MEM to launch"], clock.wb, floor.wb);
    // A branch has both slots; the later one is the cheaper place for what is missing.
    let turned = least(&["EXEC to WB"], clock.mem + clock.wb, 0);
    ClockConfig {
        fetch,
        exec,
        mem: mem.max(turned.saturating_sub(wb)).max(floor.mem),
        wb,
        tail: clock.tail,
        pulse: clock.pulse,
    }
}

/// The same for the clock of the GPU, if there is one.
pub fn tightest_link(link: LinkTiming, budgets: &[Budget], spare: i32) -> LinkTiming {
    let busy = budgets.iter().find(|b| b.path.ends_with("busy"));
    busy.map_or(link, |b| link.tightest(b.margin(), spare))
}
