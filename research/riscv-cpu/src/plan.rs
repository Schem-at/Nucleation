//! The machine as numbers: what each component must provide, where it stands, and whether one
//! instruction fits the clock. `ARCHITECTURE.md` explains it; the tests keep it consistent.

use crate::clock::{ClockConfig, RELAUNCH_GT};
use crate::contract::{check_ports, BuiltTile, BusSpec, P3};

/// What Stage 2 relies on. Pin positions are read from the tile itself, so a component may move
/// its pins or shrink without breaking the machine.
#[derive(Clone, Copy, Debug)]
pub struct Component {
    pub name: &'static str,
    /// Largest delay from the inputs (or the clock edge) to the outputs, in game ticks.
    pub max_latency_gt: u32,
    /// Room reserved in the floorplan.
    pub envelope: P3,
    /// Where the lowest corner of the envelope stands.
    pub origin: P3,
    pub inputs: &'static [(&'static str, usize)],
    pub outputs: &'static [(&'static str, usize)],
}

pub const COMPONENTS: [Component; 8] = [
    Component {
        name: "imem",
        max_latency_gt: 224,
        envelope: (701, 109, 575),
        origin: (0, 0, 0),
        inputs: &[("addr", 11)],
        outputs: &[("rdata", 32)],
    },
    Component {
        name: "dmem",
        max_latency_gt: 224,
        envelope: (715, 109, 575),
        origin: (0, 120, 0),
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
        origin: (-760, 0, -940),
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
        origin: (-600, 0, -940),
        inputs: &[("instr", 32)],
        outputs: &[("imm", 32)],
    },
    Component {
        name: "regfile",
        max_latency_gt: 90,
        envelope: (379, 80, 60),
        origin: (-480, 0, -760),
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
        max_latency_gt: 52,
        envelope: (36, 66, 29),
        origin: (-70, 0, -300),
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
        max_latency_gt: 256,
        envelope: (148, 97, 524),
        origin: (30, 0, -600),
        inputs: &[("a", 32), ("b", 32), ("op", 4), ("br_op", 3)],
        outputs: &[("y", 32), ("br_taken", 1), ("zero", 1)],
    },
    Component {
        name: "gpu",
        max_latency_gt: 1270,
        envelope: (676, 272, 3373),
        origin: (762, 0, 26),
        inputs: &[("addr", 7), ("wdata", 32), ("we", 1), ("re", 1), ("clk", 1)],
        outputs: &[("rdata", 32), ("busy", 1)],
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

/// Glue between the components, by the position of its main port.
const IR: P3 = (-790, 0, -900);
const WB_MUX: P3 = (-560, 0, -720);
const OPERANDS: P3 = (-60, 0, -720);
const SEQUENCER: P3 = (-300, 0, -500);
const MMIO_BRIDGE: P3 = (200, 0, -300);

/// All strobes are padded to arrive this long after they leave the sequencer.
pub const STROBE_TREE_GT: u32 = 160;
/// Between a flat and a stacked 32-bit bus, one direction. `bus::twist` measures 100 for both.
const TURN: u32 = 50;
/// Allowance for byte steering and sign extension, which are not built yet.
pub const LSU_GT: u32 = 60;
/// A latch must see its data this long before it closes; the strobe is 8 gt wide.
const LATCH_SETUP: u32 = 8;
const LATCH_OPEN: u32 = 22;
/// Holds may rely on the ALU taking at least this long.
const FASTEST_ALU_GT: u32 = 100;

/// Delay of a bus from `a` to `b` along the axes: a repeater every 15 blocks, plus a quarter
/// for detours.
pub fn way(a: P3, b: P3) -> u32 {
    let d = (a.0 - b.0).unsigned_abs() + (a.1 - b.1).unsigned_abs() + (a.2 - b.2).unsigned_abs();
    (d * 5 / 4).div_ceil(15) * 2
}

/// A path that must be finished before a strobe.
#[derive(Clone, Debug)]
pub struct Budget {
    pub path: &'static str,
    pub needs: Vec<(&'static str, u32)>,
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

/// Every setup and hold path of the machine under `clock`.
pub fn budgets(clock: &ClockConfig) -> Vec<Budget> {
    let at = |name: &str, x: i32, y: i32, z: i32| {
        let o = component(name).origin;
        (o.0 + x, o.1 + y, o.2 + z)
    };
    let imem_addr = at("imem", 0, 0, 0);
    let imem_data = at("imem", 700, 46, 574);
    let dmem_addr = at("dmem", 14, 0, 0);
    let dmem_data = at("dmem", 714, 46, 574);
    let decoder_out = at("decoder", 60, 0, 135);
    let halt_out = at("decoder", 119, 0, 135);
    let rf_in = at("regfile", 0, 0, 12);
    let rf_out = at("regfile", 378, 0, 21);
    let pc_in = at("pc_unit", 0, 0, 8);
    let pc_out = at("pc_unit", 35, 0, 8);
    let alu_in = at("alu", 60, 0, 0);
    let alu_out = at("alu", 36, 0, 523);
    let to_operands = [
        ("instruction latch opens", LATCH_OPEN),
        ("to the decoder", way(IR, at("decoder", 0, 0, 0))),
        ("decoder", 44),
        ("to the register file", way(decoder_out, rf_in)),
        ("flat to stacked", TURN),
        ("register read", 88),
        ("to the operand multiplexers", way(rf_out, OPERANDS)),
        ("stacked to flat", TURN),
        ("operand multiplexer", 4),
        ("flat to stacked", TURN),
        ("to the ALU", way(OPERANDS, alu_in)),
        ("ALU", 256),
    ];
    let with = |tail: &[(&'static str, u32)]| [&to_operands[..], tail].concat();
    let wb_to_fetch = clock.tail + RELAUNCH_GT + clock.fetch;
    vec![
        Budget {
            path: "WB to FETCH: next instruction at the instruction latch",
            needs: vec![
                ("PC after its clock", 24),
                ("to the address multiplexer", way(pc_out, imem_addr)),
                ("stacked to flat", TURN),
                ("address multiplexer", 20),
                ("IMEM read", 224),
                ("to the instruction latch", way(imem_data, IR)),
                ("stacked to flat", TURN),
                ("latch setup", LATCH_SETUP),
            ],
            has: wb_to_fetch,
        },
        Budget {
            path: "FETCH to EXEC: halt_req at the sequencer",
            needs: vec![
                ("strobe tree", STROBE_TREE_GT),
                ("instruction latch opens", LATCH_OPEN),
                ("to the decoder", way(IR, at("decoder", 0, 0, 0))),
                ("decoder", 44),
                ("to the sequencer", way(halt_out, SEQUENCER)),
            ],
            has: clock.exec,
        },
        Budget {
            path: "FETCH to MEM: load data at the result latch",
            needs: with(&[
                ("to the address pins", way(alu_out, dmem_addr)),
                ("stacked to flat", TURN),
                ("address multiplexer", 4),
                ("memory read", 224),
                ("to the read multiplexer", way(dmem_data, WB_MUX)),
                ("stacked to flat", TURN),
                ("read multiplexer", 6),
                ("load alignment", LSU_GT),
                ("writeback multiplexer", 6),
                ("latch setup", LATCH_SETUP),
            ]),
            has: clock.exec + clock.mem,
        },
        Budget {
            path: "FETCH to WB: branch target at the PC",
            needs: with(&[
                ("pc_select", 12),
                ("to the PC", way(alu_out, pc_in)),
                ("PC setup", 32),
            ]),
            has: clock.exec + clock.mem + clock.wb,
        },
        Budget {
            path: "MEM to WB: result at the register file",
            needs: vec![
                ("result latch opens", LATCH_OPEN),
                ("flat to stacked", TURN),
                ("to the register file", way(WB_MUX, rf_in)),
                ("register setup", 32),
            ],
            has: clock.wb,
        },
        Budget {
            path: "MEM to launch: STALL at the sequencer",
            needs: vec![
                ("strobe tree", STROBE_TREE_GT),
                ("bridge", 40),
                ("to the sequencer", way(MMIO_BRIDGE, SEQUENCER)),
            ],
            has: clock.wb + clock.tail,
        },
        Budget {
            path: "WB to launch: register hold before anything can change",
            needs: vec![("register hold", 90)],
            has: clock.tail,
        },
        Budget {
            path: "MEM to the first address change: store hold",
            needs: vec![("DMEM write to readback", 228)],
            // Any new address has to come through the PC or the registers and the ALU.
            has: clock.wb + 24 + FASTEST_ALU_GT,
        },
    ]
}
