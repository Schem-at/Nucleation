//! The machine as numbers: what each component must provide, and whether one instruction fits the
//! clock. Redstone delays are exact, so [`budgets`] adds up those of the machine as it was routed.

use std::collections::BTreeMap;

use crate::clock::{ClockConfig, RELAUNCH_GT, STALL_SETUP_GT};
use crate::contract::{check_ports, BuiltTile, BusSpec, P3};
use crate::gpu_link::gpu;
use crate::wall::TOWER_GT;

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
        envelope: (196, 88, 184),
        inputs: &[("addr", 11)],
        outputs: &[("rdata", 32)],
    },
    Component {
        name: "dmem",
        max_latency_gt: 158,
        envelope: (243, 125, 317),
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
        max_latency_gt: 44,
        envelope: (120, 8, 136),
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
        max_latency_gt: 44,
        envelope: (102, 8, 152),
        inputs: &[("instr", 32)],
        outputs: &[("imm", 32)],
    },
    Component {
        name: "regfile",
        max_latency_gt: 40,
        envelope: (127, 80, 41),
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
        max_latency_gt: 44,
        envelope: (36, 66, 28),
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
        max_latency_gt: 114,
        envelope: (148, 97, 182),
        inputs: &[("a", 32), ("b", 32), ("op", 4), ("br_op", 3)],
        outputs: &[("y", 32), ("br_taken", 1), ("zero", 1)],
    },
    Component {
        name: "gpu",
        max_latency_gt: 376,
        envelope: (348, 267, 253),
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
const REGISTER_HOLD: u32 = 48;
/// The same for the data memory: setup before the clock, and how long after the read delay the
/// address has to stay.
const MEMORY_SETUP: u32 = 8;
const MEMORY_HOLD: u32 = 4;
/// A repeater latch closes when its enable falls; the data must have passed it by then.
const LATCH_SETUP: u32 = 4;

/// Delays by name, as `build_cpu` records them.
struct Delays<'a>(&'a BTreeMap<String, u32>);

type Way = Vec<(String, u32)>;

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

    /// The slowest of the wires whose name starts so.
    fn slowest(&self, prefix: &str) -> Way {
        let all = self.0.iter().filter(|(n, _)| n.starts_with(prefix));
        let (name, &gt) = all
            .max_by_key(|(_, &gt)| gt)
            .unwrap_or_else(|| panic!("no {prefix}"));
        vec![(name.clone(), gt)]
    }

    /// From the sequencer through the strobe copies to a pin.
    fn strobe(&self, strobe: &str, copy: &str) -> Way {
        [
            self.way(&[&format!("{strobe} to strobes.{strobe}"), "strobes"]),
            self.slowest(&format!("{copy} to ")),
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
///
/// A wall counts with its full length even if a path leaves it half-way.
pub fn budgets(clock: &ClockConfig, delays: &BTreeMap<String, u32>) -> Vec<Budget> {
    let d = Delays(delays);
    let tower = || vec![("tower".to_string(), TOWER_GT)];
    let hold = |what: &str, gt: u32| vec![(what.to_string(), gt)];
    let latch = || hold("latch setup", LATCH_SETUP);

    // From FETCH to the inputs of the ALU, with rs1 and rs2 or the immediate.
    let instruction = [d.strobe("fetch", "fetch_ir"), tower(), d.way(&["ir"])].concat();
    let decoded = [
        instruction.clone(),
        d.way(&["ir_to_decoder", "ir_to_dec", "decoder latency"]),
    ]
    .concat();
    let read = |port: &str, wall: &str| {
        let address = d.slowest(&format!("d.{port}"));
        [decoded.clone(), address, d.way(&["regfile latency", wall])].concat()
    };
    let immediate = [
        instruction.clone(),
        d.way(&["ir_to_imm", "imm_gen latency", "imm_stack", "imm_to_b"]),
    ]
    .concat();
    let select = [
        d.slowest("pick_"),
        tower(),
        longest(
            ["rs1", "rs2", "imm_to_b", "pc"]
                .map(|w| d.way(&[w]))
                .to_vec(),
        ),
    ]
    .concat();
    let chosen = [
        decoded.clone(),
        longest(vec![d.slowest("alu_src_"), d.slowest("is_branch to ")]),
        d.way(&["operands"]),
        select.clone(),
    ]
    .concat();
    let operands = longest(vec![
        read("rs1_addr", "rs1"),
        read("rs2_addr", "rs2"),
        immediate,
        chosen,
    ]);
    let opcode = longest(vec![d.slowest("d.alu_op"), d.slowest("d.br_op")]);
    let operation = [decoded.clone(), opcode].concat();
    let result = [longest(vec![operands, operation]), d.way(&["alu latency"])].concat();
    // A branch turns to PC + immediate at EXEC. The operands are there; only the choice is new. No
    // other instruction does that, and a branch neither loads nor stores.
    let target = [
        d.strobe("exec", "exec_again"),
        d.way(&["again latency", "again to operands.again", "operands"]),
        select,
        d.way(&["alu latency"]),
    ]
    .concat();

    // From the result to the wall in front of the load aligner.
    let address = |names: &[&str]| [d.way(&["y"]), d.way(names)].concat();
    let sources = vec![
        address(&["y_to_dmem", "dmem_addr", "dmem latency", "dmem_rdata"]),
        address(&["y_to_imem", "imem_addr", "imem latency", "ir", "imem_rdata"]),
        [
            d.way(&["y", "a31n"]),
            d.slowest("a31n to "),
            d.way(&["region"]),
            d.slowest("sel_"),
            tower(),
            d.way(&["dmem_rdata"]),
        ]
        .concat(),
    ];
    let loaded = [
        longest(sources),
        d.way(&["read", "load latency", "wb"]),
        latch(),
    ]
    .concat();
    let enables = [
        d.way(&["y", "a31s"]),
        d.slowest("a31s to "),
        longest(vec![
            [d.way(&["store_en"]), d.slowest("dmem_we to ")].concat(),
            [d.way(&["store latency"]), d.slowest("mask")].concat(),
        ]),
    ]
    .concat();
    let store = longest(vec![
        [result.clone(), enables].concat(),
        [result.clone(), address(&["y_to_dmem", "dmem_addr"])].concat(),
        [
            read("rs2_addr", "rs2"),
            d.way(&["rs2_to_store", "store latency", "wdata"]),
        ]
        .concat(),
    ]);

    let at = |strobe: &str, copy: &str| sum(&d.strobe(strobe, copy));
    let mut all = vec![
        Budget {
            path: "WB to FETCH: next instruction at the instruction latch",
            needs: [
                longest(vec![
                    [d.strobe("wb", "wb_pc"), d.way(&["pc_unit latency", "pc"])].concat(),
                    [d.strobe("data", "data_pc"), tower()].concat(),
                ]),
                d.way(&["pc_to_imem", "imem_addr", "imem latency", "ir"]),
                latch(),
            ]
            .concat(),
            has: clock.tail + RELAUNCH_GT + clock.fetch + at("fetch", "fetch_ir") + TOWER_GT,
        },
        Budget {
            path: "FETCH to EXEC: halt_req at the sequencer",
            needs: [decoded.clone(), d.slowest("is_halt to ")].concat(),
            has: clock.exec,
        },
        Budget {
            path: "FETCH to EXEC: comparison at the branch latch",
            needs: [result.clone(), d.slowest("br_taken to "), latch()].concat(),
            has: clock.exec + at("exec", "exec_taken"),
        },
        Budget {
            path: "FETCH to MEM: load data at the result latch",
            needs: [result.clone(), loaded].concat(),
            has: clock.exec + clock.mem + at("mem", "mem_latch") + TOWER_GT,
        },
        Budget {
            path: "FETCH to MEM: address, data and write enables at the data memory",
            needs: [store, hold("memory setup", MEMORY_SETUP)].concat(),
            has: clock.exec + clock.mem + at("mem", "mem_dmem"),
        },
        Budget {
            path: "EXEC to WB: branch target at the PC",
            needs: [
                target,
                d.way(&["y", "y_to_pc"]),
                hold("register setup", REGISTER_SETUP),
            ]
            .concat(),
            has: clock.mem + clock.wb + at("wb", "wb_pc"),
        },
        Budget {
            path: "MEM to WB: result at the register file",
            needs: [
                d.strobe("mem", "mem_latch"),
                tower(),
                d.way(&["wb"]),
                hold("register setup", REGISTER_SETUP),
            ]
            .concat(),
            has: clock.wb + at("wb", "wb_rf"),
        },
        Budget {
            path: "WB to FETCH: register hold before the next instruction",
            needs: [
                d.strobe("wb", "wb_rf"),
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
                + at("wb", "wb_rf").min(at("wb", "wb_pc"))
                + d.get("rs1").min(d.get("pc")),
        },
    ];
    if delays.contains_key("gpu latency") {
        let region = [
            d.way(&["y", "a31n"]),
            d.slowest("a31n to "),
            d.way(&["region"]),
        ]
        .concat();
        let index = [d.way(&["y"]), d.slowest("index"), d.way(&["link decodes"])];
        let index = index.concat();
        let enable = [region.clone(), d.slowest("mmio_we to ")].concat();
        let command = longest(vec![
            [
                read("rs2_addr", "rs2"),
                d.way(&["rs2_to_link", "link inverts", "gpu_wdata"]),
            ]
            .concat(),
            [
                result.clone(),
                d.way(&["y"]),
                d.slowest("index"),
                d.way(&["link inverts", "gpu_wdata"]),
            ]
            .concat(),
            [result.clone(), index.clone(), d.slowest("gpu_addr")].concat(),
            [
                result.clone(),
                enable.clone(),
                d.way(&["link enables"]),
                d.slowest("gpu_we"),
            ]
            .concat(),
        ]);
        let reading = longest(vec![
            [index, d.slowest("gpu_addr"), hold("gpu read", gpu::READ_GT)].concat(),
            [
                region,
                d.slowest("sel_mmio to link"),
                d.way(&["link decodes"]),
                d.slowest("gpu_re"),
                hold("gpu enable", gpu::ENABLE_GT),
            ]
            .concat(),
        ]);
        let clock_pin = sum(&d.slowest("gpu_clk"));
        all.extend([
            Budget {
                path: "FETCH to MEM: load data of the GPU at the result latch",
                needs: [
                    result.clone(),
                    reading,
                    d.way(&["gpu_rdata", "flip_back", "read", "load latency", "wb"]),
                    latch(),
                ]
                .concat(),
                has: clock.exec + clock.mem + at("mem", "mem_latch") + TOWER_GT,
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
                    d.slowest("gpu_clk"),
                    hold("gpu busy", gpu::BUSY_GT),
                    longest(vec![d.way(&["busy0 down"]), d.way(&["busy1 down"])]),
                    longest(vec![d.slowest("busy0 to "), d.slowest("busy1 to ")]),
                ]
                .concat(),
                has: d.get("link waits for busy"),
            },
            Budget {
                path: "MEM to launch: stall at the sequencer",
                needs: [
                    d.strobe("mem", "mem_link"),
                    d.way(&["link raises stall"]),
                    d.slowest("stall0 to "),
                    hold("stall setup", STALL_SETUP_GT),
                ]
                .concat(),
                has: clock.wb + clock.tail,
            },
        ]);
    }
    all
}
