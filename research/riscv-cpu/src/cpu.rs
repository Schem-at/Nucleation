//! The computer: all component tiles, wired.
//!
//! ```text
//!   north   ┌─────────── imm ───────────────┐
//!           │      ┌──────────────┐ rs1 ────┼──► A ─┐
//!        WBR└─►───►│   regfile    │ rs2 ────┴──► B ─┤
//!           ▲      └──────────────┘    │            │
//!    ┌──────┤      decoder  imm_gen    │            ▼
//!    │ load align                      │        ┌───────┐
//!    ▲      ▲ y, pc+4    ┌──────┐   store align │  ALU  │
//!  ┌──────┐ │            │ DMEM │◄──────┘       │   │   │
//!  │ IMEM │ │            │  ▲   │   ▲ pc        │   ▼   │
//!  └──▲───┘ │            └──┼───┘   │           └───┬───┘
//!   south ◄─┴───────────────┴───────┼──── y ────────┤
//!     └─────────── pc ──────────────┴───── PC ◄─────┘
//! ```
//!
//! All 32-bit buses are walls ([`crate::wall`]) at two levels, 46 along z and 47 along x. Control
//! wires run below them. Every position follows from the pins and sizes of the tiles, so a
//! component may shrink without a change here.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use crate::assembly::{after, flipped, Assembly, Flip};
use crate::bus::{latch, Bus, Path};
use crate::clock::{sequencer, ClockConfig};
use crate::contract::{
    add, diode_flow, neg, scale, BuiltTile, DrcReport, EAST, NORTH, P3, SOUTH, STONE, UP, WEST,
};
use crate::graphics::graphics;
use crate::logic::{operand_select, pla, region_decoder, sr_latch, Literal, Sum};
use crate::lsu::{load_aligner, net, store_aligner};
use crate::mmio_bridge::mmio_bridge;
use crate::parts;
use crate::plan::{budgets, Budget};
use crate::route::Net;
use crate::wall::{Wall, Walls};

/// Level of bit 0 in walls along z and along x.
const Z: i32 = 46;
const X: i32 = Z + 1;
const YES: bool = true;
const NO: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuConfig {
    pub imem_words: usize,
    pub dmem_words: usize,
    pub include_gpu: bool,
    pub clock: ClockConfig,
}

impl Default for CpuConfig {
    fn default() -> Self {
        Self {
            imem_words: 64,
            dmem_words: 64,
            include_gpu: false,
            clock: ClockConfig::MACHINE,
        }
    }
}

/// Where to look at the running machine. Each list is ordered from bit 0.
#[derive(Clone, Debug, Default)]
pub struct Probes {
    pub pc: Vec<P3>,
    /// The storage repeaters of x0 to x31; x0 has none.
    pub registers: Vec<Vec<P3>>,
    pub halt_lamp: P3,
    pub run_lever: P3,
    pub reset_lever: P3,
    /// The copper bulbs of the display, row by row; empty without the GPU.
    pub pixels: Vec<P3>,
    /// Named signals for timing measurements.
    pub signals: BTreeMap<String, Vec<P3>>,
}

#[derive(Clone)]
pub struct BuiltCpu {
    pub tile: BuiltTile,
    pub config: CpuConfig,
    pub probes: Probes,
    pub report: DrcReport,
    /// Delay of every wall, bus and control wire.
    pub delays: BTreeMap<String, u32>,
    imem: Bank,
    dmem: Bank,
}

/// Where a memory tile was placed.
#[derive(Clone, Copy, Debug)]
struct Bank {
    ram: bool,
    words: usize,
    flip: Flip,
    shift: P3,
}

impl Bank {
    fn cell(&self, word: usize, bit: usize) -> P3 {
        assert!(word < self.words && bit < 32, "no word {word}");
        let p = astra_memory::flash_point(self.ram, word, bit);
        add(self.flip.point(p), self.shift)
    }

    /// The property that holds the bit.
    fn states(&self) -> (&'static str, &'static str) {
        if self.ram {
            ("powered=false", "powered=true")
        } else {
            ("lit=false", "lit=true")
        }
    }

    fn flash(&self, blocks: &mut BTreeMap<P3, String>, data: &[u32]) {
        assert!(data.len() <= self.words, "{} words do not fit", data.len());
        let (off, on) = self.states();
        for w in 0..self.words {
            let value = data.get(w).copied().unwrap_or(0);
            for b in 0..32 {
                let block = blocks.get_mut(&self.cell(w, b)).expect("a memory cell");
                let (from, to) = if value >> b & 1 == 1 {
                    (off, on)
                } else {
                    (on, off)
                };
                if block.contains(from) {
                    *block = block.replace(from, to);
                }
                assert!(block.contains(to), "{block} is not a memory cell");
            }
        }
    }
}

impl BuiltCpu {
    /// Set the copper bulbs of the instruction memory. Unused words become 0.
    pub fn flash_imem(&mut self, data: &[u32]) {
        self.imem.flash(&mut self.tile.blocks, data);
    }

    /// Set the locked repeaters of the data memory. Unused words become 0.
    pub fn flash_dmem(&mut self, data: &[u32]) {
        self.dmem.flash(&mut self.tile.blocks, data);
    }

    /// How much time every signal has and needs.
    pub fn budgets(&self) -> Vec<Budget> {
        budgets(&self.config.clock, &self.delays)
    }

    pub fn imem_cell(&self, word: usize, bit: usize) -> P3 {
        self.imem.cell(word, bit)
    }

    pub fn dmem_cell(&self, word: usize, bit: usize) -> P3 {
        self.dmem.cell(word, bit)
    }
}

/// What the machine needs to know about the graphics tile.
struct Placed {
    wdata: P3,
    pixels: Vec<P3>,
    link: (P3, P3),
    /// The box around the parts placed before.
    before: (P3, P3),
}

/// The pieces while they are being put together.
struct Work {
    asm: Assembly,
    walls: Walls,
    nets: Vec<(String, Net)>,
    delays: BTreeMap<String, u32>,
    /// Pins the control wires start from and end at, by name.
    from: HashMap<String, P3>,
    to: HashMap<String, (P3, P3)>,
}

impl Work {
    /// Place a tile with its reflected corner at `at`; returns its pins by port name.
    fn place(&mut self, tile: &BuiltTile, at: P3, name: &str) -> impl Fn(&str) -> Vec<P3> {
        self.asm.place(tile, at, name);
        self.delays
            .insert(format!("{name} latency"), tile.latency_gt);
        let ports: HashMap<String, Vec<P3>> = tile
            .inputs
            .iter()
            .chain(&tile.outputs)
            .map(|(n, p)| (n.clone(), p.iter().map(|&p| add(p, at)).collect()))
            .collect();
        let name = name.to_string();
        move |port| {
            ports
                .get(port)
                .unwrap_or_else(|| panic!("{name} has no {port}"))
                .clone()
        }
    }

    fn bus(&mut self, bus: Bus, name: &str) -> Result<(), String> {
        let delay = self.asm.bus(&bus, name)?;
        self.delays.insert(name.to_string(), delay);
        Ok(())
    }

    /// Logic whose inputs and outputs are control wires, named after them.
    fn logic(&mut self, name: &str, inputs: &[&'static str], sums: &[Sum], at: P3) {
        let tile = pla(name, inputs, sums);
        let pins = self.place(&tile, at, name);
        self.delays.insert(name.to_string(), tile.latency_gt);
        for &i in inputs {
            self.to.insert(format!("{name}.{i}"), (pins(i)[0], SOUTH));
        }
        for s in sums {
            self.from.insert(s.name.to_string(), pins(s.name)[0]);
        }
    }

    /// Read single bits off a wall, on its side `side`, at the cell `at` of the wall.
    fn tap(&mut self, name: &str, bit: i32, at: P3, side: P3) {
        let wall = Wall::branch(name, bit..bit + 1, add(at, side), side)
            .ahead(2)
            .finish();
        let pin = add(wall.pos(), scale(UP, 2 * bit));
        self.walls.add(wall);
        self.from.insert(name.to_string(), pin);
    }

    /// Place the GPU and its link so that its results run straight into the bridge. The link stays
    /// north of `south`, the GPU at least `clear` blocks away in the west.
    fn place_graphics(&mut self, raw: &[P3], south: i32, clear: i32) -> Result<Placed, String> {
        let before = self.asm.tile.bounds();
        let g = graphics(clear)?.flipped(Flip::XZ);
        let out = g.tile.outputs["raw"][0];
        let shift = (raw[0].0 - out.0, raw[0].1 - out.1, south - g.link.1 .2);
        let at = self.place(&g.tile, shift, "link");
        let pixels = (0..128).flat_map(|y| (0..128).map(move |x| (x, y)));
        let placed = Placed {
            wdata: at("wdata")[0],
            pixels: pixels.map(|(x, y)| add(g.pixel(x, y), shift)).collect(),
            link: (add(g.link.0, shift), add(g.link.1, shift)),
            before,
        };
        let back = Wall::new("link_raw", 0..32, after(at("raw")[0], SOUTH), SOUTH)
            .to(raw[0].2 - 1)
            .finish();
        self.walls.add(back);
        for name in ["a", "d", "we", "mem", "wb", "rst"] {
            let pins = at(name);
            for (b, &p) in pins.iter().enumerate() {
                let bit = if pins.len() == 1 {
                    String::new()
                } else {
                    b.to_string()
                };
                self.to.insert(format!("link.{name}{bit}"), (p, NORTH));
            }
        }
        self.from.insert("link.stall".into(), at("stall")[0]);
        Ok(placed)
    }

    /// The box around everything but the GPU: the router needs memory for each cell of it.
    fn bounds_without_gpu(&self, g: &Placed) -> (P3, P3) {
        let low = |a: P3, b: P3| (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
        let high = |a: P3, b: P3| (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
        let of = |x: Range<i32>| {
            let part = self
                .asm
                .tile
                .blocks
                .range((x.start, i32::MIN, i32::MIN)..(x.end, 0, 0));
            part.fold(g.link, |b, (&p, _)| (low(b.0, p), high(b.1, p)))
        };
        // Whatever was placed after the GPU lies east of the link's western end.
        let rest = of(g.link.0 .0..i32::MAX);
        (
            low(low(rest.0, g.link.0), g.before.0),
            high(high(rest.1, g.link.1), g.before.1),
        )
    }

    fn connect(&mut self, from: &str, to: &str) {
        let start = *self
            .from
            .get(from)
            .unwrap_or_else(|| panic!("nothing drives {from}"));
        let (pin, flow) = match self.to.get(to) {
            Some(&pin) => pin,
            None => {
                let pin = self
                    .asm
                    .tile
                    .inputs
                    .get(to)
                    .unwrap_or_else(|| panic!("no pin {to}"))[0];
                let flow = diode_flow(&self.asm.tile.blocks[&pin]).expect("a tower pin");
                (pin, flow)
            }
        };
        // The router ends one block before a pin; a pin without a block takes the repeater.
        let pin = if self.asm.tile.is_free(pin) {
            add(pin, flow)
        } else {
            pin
        };
        self.nets
            .push((format!("{from} to {to}"), net(start, pin, flow)));
    }
}

fn fan(name: &'static str, input: &'static str) -> Sum {
    Sum::new(name, &[&[(input, YES)]])
}

fn all_of(name: &'static str, product: &[Literal]) -> Sum {
    Sum::new(name, &[product])
}

/// Build the machine.
pub fn build_cpu(config: CpuConfig) -> Result<BuiltCpu, String> {
    let mut w = Work {
        asm: Assembly::new("riscv_cpu"),
        walls: Walls::default(),
        nets: Vec::new(),
        delays: BTreeMap::new(),
        from: HashMap::new(),
        to: HashMap::new(),
    };

    // --- The south: ALU result, PC, memory addresses --------------------------------------
    let alu_tile = parts::alu();
    let alu_depth = alu_tile.dims.2;
    let alu = w.place(&alu_tile, (0, Z - alu_tile.inputs["a"][0].1, 0), "alu");
    drop(alu_tile);
    let y_out = alu("y")[0];
    let row_y = alu_depth + 10;
    let memory_south = row_y - 34;

    let dmem_tile = flipped(parts::dmem(config.dmem_words), Flip::XZ);
    let imem_tile = flipped(parts::imem(config.imem_words), Flip::Z);
    let dmem_east = -32;
    let dmem_at = (
        dmem_east - dmem_tile.dims.0 + 1,
        X - dmem_tile.outputs["rdata"][0].1,
        memory_south - dmem_tile.dims.2 + 1,
    );
    let dmem = w.place(&dmem_tile, dmem_at, "dmem");
    // Lanes going north between the memories.
    let y_x = dmem_at.0 - 6;
    let pc4_x = y_x - 4;
    let imem_east = pc4_x - 8;
    let imem_at = (
        imem_east - imem_tile.dims.0 + 1,
        X - imem_tile.outputs["rdata"][0].1,
        memory_south - imem_tile.dims.2 + 1,
    );
    let imem = w.place(&imem_tile, imem_at, "imem");
    let bank = |ram: bool, words: usize, flip: Flip, tile: &BuiltTile, at: P3| {
        // The reflection moved the far corner to the origin.
        let far = add(tile.dims, (-1, -1, -1));
        let shift = (
            if flip.x { far.0 } else { 0 },
            0,
            if flip.z { far.2 } else { 0 },
        );
        Bank {
            ram,
            words,
            flip,
            shift: add(shift, at),
        }
    };
    let dmem_bank = bank(true, config.dmem_words, Flip::XZ, &dmem_tile, dmem_at);
    let imem_bank = bank(false, config.imem_words, Flip::Z, &imem_tile, imem_at);
    let memory_north = dmem_at.2.min(imem_at.2);
    drop((dmem_tile, imem_tile));

    // The PC is clocked once per instruction, so it is always enabled.
    let mut pc_tile = flipped(parts::pc_unit(), Flip::X);
    let enable = pc_tile.inputs.remove("pc_we").ok_or("no pc_we")?[0];
    pc_tile.set(enable, "minecraft:redstone_block");
    let pc_at = (-10, X - pc_tile.inputs["next_pc"][0].1, row_y + 14);
    let pc = w.place(&pc_tile, pc_at, "pc_unit");

    // y: south out of the ALU, west, north between the memories.
    let y = Wall::new("y", 0..32, after(y_out, SOUTH), SOUTH)
        .to(row_y)
        .bend(WEST, 1)
        .to(y_x)
        .bend(NORTH, -1);
    let to_pc = Wall::branch("y_to_pc", 1..32, (30, X, row_y + 1), SOUTH)
        .to(pc("next_pc")[0].2)
        .turn(WEST)
        .to(pc("next_pc")[0].0)
        .finish();
    w.walls.add(to_pc);
    // JALR clears bit 0 of its target.
    w.asm.tie_low(pc("next_pc")[0]);

    // The program counter: north along the ALU for the operand, west for the fetch.
    let row_pc = pc("pc")[0].2;
    let pc_x = -26;
    let pc_wall = Wall::new("pc", 0..32, after(pc("pc")[0], WEST), WEST)
        .to(pc_x)
        .bend(NORTH, -1);
    let row_pc4 = pc("pc_plus4")[0].2 + 6;
    let pc4 = Wall::new("pc4", 0..32, after(pc("pc_plus4")[0], SOUTH), SOUTH)
        .to(row_pc4)
        .turn(WEST)
        .to(pc4_x)
        .bend(NORTH, -1);

    // Word addresses: a wall of 11 bits becomes a flat bus at the pins.
    let address = 2..13;
    let flat_address = |w: &mut Work, wall_end: P3, pins: Vec<P3>, mirrored: bool, name: &str| {
        let start = add(after(wall_end, NORTH), scale(UP, 2 * address.start));
        let bus = Bus::stacked(start, NORTH, pins.len()).unstack(mirrored);
        let bus = bus.sink(start.1 - pins[0].1);
        let left = bus.position(0).2 - pins[0].2;
        if left < 1 {
            return Err(format!("{name}: no room before the pins, {left}"));
        }
        w.bus(bus.ahead(left), name)
    };
    let pins = dmem("addr");
    let dmem_address = Wall::branch(
        "y_to_dmem",
        address.clone(),
        (pins[0].0, X, row_y - 1),
        NORTH,
    )
    .ahead(2)
    .finish();
    flat_address(&mut w, dmem_address.pos(), pins, true, "dmem_addr")?;
    w.walls.add(dmem_address);

    let pins = imem("addr");
    let fetch = Wall::branch("pc_to_imem", address.clone(), (pc_x - 1, X, row_pc), WEST)
        .to(pins[0].0 + 36)
        .kill("data.pc", NORTH)
        .to(pins[0].0)
        .bend(NORTH, -1)
        .to(row_y - 2)
        .finish();
    let load = Wall::branch("y_to_imem", address.clone(), (y_x - 1, X, row_y), WEST)
        .to(pins[0].0 + 40)
        .pass("data.y", NORTH)
        .to(pins[0].0 + 4)
        .step(-1)
        .to(pins[0].0 + 1)
        .finish();
    flat_address(&mut w, fetch.pos(), pins, false, "imem_addr")?;
    w.walls.add(fetch);
    w.walls.add(load);

    // --- North of the memories: read multiplexer, load aligner, instruction latch ----------
    let load_tile = flipped(load_aligner()?, Flip::Z);
    let load_main = load_tile.inputs["data"][0];
    let row_dmem = memory_north - 10;
    let row_imem = row_dmem - 8;
    let ir_x = pc4_x - 4;
    let load_at = (
        ir_x - 8 - load_tile.dims.0,
        Z - load_main.1,
        row_imem - 14 - load_tile.dims.2,
    );
    let align = w.place(&load_tile, load_at, "load");
    let r_x = load_at.0 + load_main.0;

    let rdata = dmem("rdata")[0];
    let from_dmem = Wall::new("dmem_rdata", 0..32, after(rdata, WEST), WEST)
        .ahead(1)
        .turn(NORTH)
        .to(row_dmem)
        .turn(WEST)
        .to(ir_x - 10)
        .pass("sel_dmem", SOUTH)
        .to(r_x + 4)
        .step(-1)
        .to(r_x + 1)
        .finish();
    w.walls.add(from_dmem);
    let r = Wall::new("read", 0..32, (r_x, Z, row_dmem + 4), NORTH)
        .to(align("data")[0].2 + 1)
        .finish();
    w.walls.add(r);

    let rdata = imem("rdata")[0];
    let from_imem = Wall::branch("imem_rdata", 0..32, (ir_x - 1, Z, row_imem), WEST)
        .to(ir_x - 14)
        .pass("sel_imem", SOUTH)
        .to(r_x + 1)
        .finish();
    w.walls.add(from_imem);
    // The MMIO bridge lies further west, its ports at the south.
    let bridge_tile = flipped(mmio_bridge(config.include_gpu)?, Flip::XZ);
    let row_mmio = row_imem - 7;
    let wdata_x = load_at.0 - 10;
    let bridge_at = (
        wdata_x - 8 - bridge_tile.dims.0,
        Z - bridge_tile.inputs["wdata"][0].1,
        row_mmio - 8 - bridge_tile.dims.2,
    );
    let bridge = w.place(&bridge_tile, bridge_at, "bridge");
    drop(bridge_tile);
    // The GPU link follows north of the bridge, the GPU itself lies in the far west.
    let graphics = match config.include_gpu {
        true => {
            // The way to the GPU goes around the instruction memory.
            let clear = bridge("wdata")[0].0 - imem_at.0 + 8;
            Some(w.place_graphics(&bridge("raw"), bridge_at.2 - 12, clear)?)
        }
        false => None,
    };
    let from_bridge = Wall::new("mmio_rdata", 0..32, after(bridge("rdata")[0], SOUTH), SOUTH)
        .to(row_mmio)
        .turn(EAST)
        .to(r_x - 12)
        .pass("sel_mmio", SOUTH)
        .to(r_x - 1)
        .finish();
    w.walls.add(from_bridge);
    let row_ir = row_imem - 24;
    let decoder_tile = flipped(parts::decoder(), Flip::Z);
    let imm_tile = flipped(parts::imm_gen(), Flip::Z);
    let low = Z - 16;
    let decoder_x = y_x + 32;
    let imm_x = decoder_x + decoder_tile.dims.0 + 30;
    let instr = decoder_tile.inputs["instr"][0];
    let decoder_at = (decoder_x, low, row_ir - 2 - instr.2);
    let decoder = w.place(&decoder_tile, decoder_at, "decoder");
    let instr = imm_tile.inputs["instr"][0];
    let imm_at = (imm_x, low, row_ir - instr.2);
    let imm = w.place(&imm_tile, imm_at, "imm_gen");
    drop((decoder_tile, imm_tile));

    let ir = Wall::new("ir", 0..32, after(rdata, EAST), EAST)
        .to(ir_x)
        .bend(NORTH, -1)
        .to(row_imem - 6)
        .latch("fetch", WEST)
        .to(row_ir)
        .bend(EAST, 1)
        .to(imm_x - 26)
        .finish();
    let flat_instr = |w: &mut Work, end: P3, pins: Vec<P3>, name: &str| {
        let bus = Bus::stacked(after(end, EAST), EAST, 32).unstack(true);
        let bus = bus.sink(end.1 - pins[0].1);
        let left = pins[0].0 - 1 - bus.position(0).0;
        if left < 1 {
            return Err(format!("{name}: no room before the pins, {left}"));
        }
        w.bus(bus.ahead(left), name)
    };
    flat_instr(&mut w, ir.pos(), imm("instr"), "ir_to_imm")?;
    let to_decoder = Wall::branch(
        "ir_to_decoder",
        0..32,
        (decoder_x - 28, X, row_ir - 1),
        NORTH,
    )
    .ahead(1)
    .turn(EAST)
    .ahead(2)
    .finish();
    flat_instr(&mut w, to_decoder.pos(), decoder("instr"), "ir_to_dec")?;
    w.walls.add(to_decoder);
    w.walls.add(ir);

    // --- The far north: immediate, writeback, register file, operands -----------------------
    let pins = imm("imm");
    let stacked = Bus::flat(after(pins[0], NORTH), NORTH, 32)
        .lift(Z - pins[0].1)
        .stack()
        .ahead(2);
    let imm_start = after(stacked.position(0), NORTH);
    w.bus(stacked, "imm_stack")?;

    let rf_tile = parts::regfile();
    let (rf1, rf2) = (
        rf_tile.outputs["rs1_data"][0],
        rf_tile.outputs["rs2_data"][0],
    );
    let load_out = align("out")[0];
    let rf_z = (imm_start.2 - 8 - rf2.2).min(load_out.2 - 14 - rf_tile.inputs["rd_data"][0].2);
    let rf_x = y_x + 28;
    let rf_at = (rf_x, X - rf1.1, rf_z);
    let rf = w.place(&rf_tile, rf_at, "regfile");
    drop(rf_tile);
    let row_wb = rf("rd_data")[0].2;

    // Writeback: four sources join a wall that runs east into the register file.
    let wb = Wall::new("wb", 0..32, after(load_out, NORTH), NORTH)
        .ahead(6)
        .pass("wb_mem", WEST)
        .to(row_wb)
        .bend(EAST, 1)
        .to(rf_x - 10)
        .latch("mem_wbr", NORTH)
        .to(rf_x)
        .finish();
    let wbr = (rf_x - 8, X, row_wb);
    w.walls.add(wb);
    let south_join = |wall: Wall, name: &str, side: P3| {
        wall.to(row_wb + 14)
            .pass(name, side)
            .to(row_wb + 4)
            .step(1)
            .to(row_wb + 1)
            .finish()
    };
    w.walls.add(south_join(y, "wb_alu", EAST));
    w.walls.add(south_join(pc4, "wb_pc4", WEST));
    let row_imm = rf_z - 7;
    let imm_to_wb = Wall::new("imm", 0..32, imm_start, NORTH)
        .to(row_imm)
        .bend(WEST, 1)
        .to(rf_x - 6)
        .pass("wb_imm", NORTH)
        .to(rf_x - 16)
        .bend(SOUTH, -1)
        .to(row_wb - 4)
        .step(1)
        .to(row_wb - 1)
        .finish();
    w.walls.add(imm_to_wb);

    // Operands. A is rs1 or the PC, B is rs2 or the immediate.
    let (a_pin, b_pin) = (alu("a")[0], alu("b")[0]);
    let a_x = a_pin.0 - 10;
    let (row1, row2) = (rf("rs1_data")[0].2, rf("rs2_data")[0].2);
    let row_b = (row1 + row2) / 2;
    let gates_x = 20;
    let a = Wall::new("rs1", 0..32, after(rf("rs1_data")[0], EAST), EAST)
        .to(gates_x)
        .kill("a_rs1", NORTH)
        .to(a_x)
        .bend(SOUTH, -1)
        .to(a_pin.2 - 12)
        .turn(EAST)
        .to(a_pin.0)
        .turn(SOUTH)
        .to(a_pin.2)
        .finish();
    w.walls.add(a);
    let b = Wall::branch("imm_to_b", 0..32, (imm_start.0 + 1, Z, row_b), EAST)
        .ahead(2)
        .step(1)
        .to(gates_x)
        .pass("b_imm", NORTH)
        .to(b_pin.0)
        .bend(SOUTH, -1)
        .to(b_pin.2)
        .finish();
    w.walls.add(b);
    let rs2 = Wall::new("rs2", 0..32, after(rf("rs2_data")[0], EAST), EAST)
        .to(gates_x)
        .kill("b_rs2", SOUTH)
        .to(b_pin.0 - 4)
        .step(-1)
        .to(b_pin.0 - 1)
        .finish();
    w.walls.add(rs2);
    // The same for the bridge, around the north of the register file.
    let mut row_north = rf_z - 20;
    if let Some(g) = &graphics {
        // It passes the link on the way.
        let pin = g.wdata;
        row_north = row_north.min(pin.2 - 40);
        let store = Wall::branch("rs2_to_link", 0..32, (wdata_x - 1, Z, pin.2 + 4), WEST)
            .to(pin.0)
            .turn(NORTH)
            .to(pin.2 + 1)
            .finish();
        w.walls.add(store);
        for (k, (name, bit)) in [("d0", 0), ("d2", 2), ("d3", 3)].into_iter().enumerate() {
            w.tap(name, bit, (wdata_x, Z, pin.2 - 8 - 4 * k as i32), EAST);
        }
        for (b, name) in ["g0", "g1", "g2", "g3", "g4"].into_iter().enumerate() {
            w.tap(
                name,
                2 + b as i32,
                (y_x, Z, memory_north + 20 - 4 * b as i32),
                EAST,
            );
        }
    }
    let bridge_pin = bridge("wdata")[0];
    let to_bridge = Wall::branch("rs2_to_bridge", 0..32, (gates_x - 100, X, row2 - 1), NORTH)
        .ahead(2)
        .step(-1)
        .to(row_north - 1)
        .bend(WEST, 1)
        .to(wdata_x)
        .bend(SOUTH, -1)
        .to(bridge_pin.2 + 8)
        .open(1)
        .ahead(2)
        .turn(WEST)
        .to(bridge_pin.0)
        .turn(NORTH)
        .to(bridge_pin.2 + 1)
        .finish();
    w.walls.add(to_bridge);
    let row_a = memory_north - 14;
    w.walls.add(
        pc_wall
            .to(row_a)
            .bend(EAST, 1)
            .to(gates_x)
            .pass("a_pc", NORTH)
            .to(a_x - 4)
            .step(-1)
            .to(a_x - 1)
            .finish(),
    );

    // Store data: rs2 south past the immediate, through the aligner, down to the DMEM pins.
    let store_tile = store_aligner()?;
    let store_main = store_tile.inputs["data"][0];
    let store_x = -14;
    let wdata = dmem("wdata")[0];
    let fall = Z - (wdata.1 - 1);
    let store_at = (
        store_x - store_main.0,
        Z - store_main.1,
        wdata.2 - 3 * fall - 8 - store_tile.dims.2,
    );
    let store = w.place(&store_tile, store_at, "store");
    let store_data = Wall::branch(
        "rs2_to_store",
        0..32,
        (imm_start.0 - 20, X, row2 + 1),
        SOUTH,
    )
    .ahead(2)
    .step(-1)
    .to(row_a - 7)
    .turn(EAST)
    .to(store_x)
    .turn(SOUTH)
    .to(store("data")[0].2 - 1)
    .finish();
    w.walls.add(store_data);
    let stored = Wall::new("wdata", 0..32, after(store("out")[0], SOUTH), SOUTH)
        .ramp(-fall)
        .to(wdata.2)
        .bend(WEST, 1)
        .to(wdata.0)
        .finish();
    w.walls.add(stored);

    // --- Control ----------------------------------------------------------------------------
    for (name, bit, k) in [
        ("a0n", 0, 0),
        ("a1n", 1, 1),
        ("a28n", 28, 2),
        ("a29n", 29, 3),
    ] {
        w.tap(name, bit, (y_x, Z, memory_north + 64 - 4 * k), EAST);
    }
    for (name, bit, k) in [("a30n", 30, 4), ("a31n", 31, 5)] {
        w.tap(name, bit, (y_x, Z, memory_north + 64 - 4 * k), EAST);
    }
    for (k, (name, bit)) in [
        ("a0s", 0),
        ("a1s", 1),
        ("a28s", 28),
        ("a29s", 29),
        ("a30s", 30),
        ("a31s", 31),
    ]
    .into_iter()
    .enumerate()
    {
        w.tap(name, bit, (10 - 4 * k as i32, X, row_y), NORTH);
    }

    for (b, name) in ["m0", "m1", "m2", "m3", "m4"].into_iter().enumerate() {
        w.tap(
            name,
            2 + b as i32,
            (y_x, Z, memory_north + 40 - 4 * b as i32),
            EAST,
        );
    }
    w.tap("swap", 1, (wdata_x, Z, bridge_pin.2 + 9), EAST);

    let delays = std::mem::take(&mut w.walls).build(&mut w.asm)?;
    w.delays.extend(delays);
    for port in ["rs1_addr", "rs2_addr"] {
        for (b, pin) in rf(port).into_iter().enumerate() {
            let b = b as i32;
            // The pins lie inside a fold that is open only below.
            let level = rf_at.1 - 2;
            let start = (rf_x - 4, level, pin.2 - 2 * b);
            let riser = Path::new(start, EAST)
                .ahead(pin.0 - 2 - start.0)
                .tower(pin.1 - level)
                .turn(SOUTH)
                .ahead(2 * b)
                .turn(EAST)
                .ahead(1);
            let delay = riser.min_delay().map_err(|e| format!("{port}[{b}]: {e}"))?;
            w.asm
                .claim(format!("{port}[{b}]"), |t| riser.build(t, delay))?;
            w.asm.contact(start);
            w.asm.contact(pin);
            w.to.insert(format!("{port}{b}"), (start, EAST));
        }
    }

    // The sequencer lies under the decoder.
    let seq_tile = sequencer(&config.clock)?;
    let (lo, _) = seq_tile.bounds();
    // A slower clock has a longer delay line; it must end before the memories.
    let seq_z = (decoder_at.2 + 2).min(memory_north - 12 - seq_tile.dims.2);
    let seq_at = add((decoder_x + 10, 3, seq_z), neg(lo));
    let seq = w.place(&seq_tile, seq_at, "seq");
    for name in ["fetch", "exec", "mem", "wb", "rst", "data", "halted"] {
        w.from.insert(name.into(), seq(name)[0]);
    }
    w.to.insert("halt_req".into(), (seq("halt_req")[0], EAST));

    for name in [
        "rs1_addr",
        "rs2_addr",
        "rd_addr",
        "alu_op",
        "br_op",
        "mem_size",
        "wb_sel",
        "rf_we",
        "alu_src_a",
        "alu_src_b",
        "is_branch",
        "is_jal",
        "is_jalr",
        "mem_write",
        "mem_unsigned",
        "is_halt",
    ] {
        let pins = decoder(name);
        let single = pins.len() == 1;
        for (b, pin) in pins.into_iter().enumerate() {
            let name = if single {
                name.to_string()
            } else {
                format!("d.{name}{b}")
            };
            w.from.insert(name, pin);
        }
    }
    let mut pin = |name: &str, pins: Vec<P3>, flow: P3| {
        for (b, &p) in pins.iter().enumerate() {
            let name = if pins.len() == 1 {
                name.to_string()
            } else {
                format!("{name}{b}")
            };
            w.to.insert(name, (p, flow));
        }
    };
    pin("rd_addr", rf("rd_addr"), EAST);
    pin("rf.we", rf("rd_we"), EAST);
    pin("rf.reset", rf("reset"), EAST);
    pin("rf.clk", rf("clk"), EAST);
    pin("alu.op", alu("op"), SOUTH);
    pin("alu.br_op", alu("br_op"), SOUTH);
    pin("pc.src", pc("pc_src"), SOUTH);
    pin("pc.reset", pc("reset"), SOUTH);
    pin("pc.clk", pc("clk"), SOUTH);
    pin("dmem.we", dmem("we"), NORTH);
    pin("dmem.clk", dmem("clk"), NORTH);
    pin("dmem.mask", dmem("we_mask"), NORTH);
    pin("load.a", align("a"), NORTH);
    pin("load.size", align("size"), NORTH);
    pin("load.unsigned", align("unsigned"), NORTH);
    for name in ["we", "mem", "wb", "rst", "swap"] {
        pin(&format!("bridge.{name}"), bridge(name), NORTH);
    }
    pin("bridge.a", bridge("a"), NORTH);
    pin("store.a", store("a"), SOUTH);
    pin("store.size", store("size"), SOUTH);
    w.from.insert("br_taken".into(), alu("br_taken")[0]);
    for (b, p) in store("mask").into_iter().enumerate() {
        w.from.insert(format!("mask{b}"), p);
    }

    // Copies and simple decodes of the decoder's outputs.
    w.logic(
        "steer",
        &["wb0", "wb1", "size0", "size1", "write"],
        &[
            all_of("sel_wb_alu", &[("wb0", NO), ("wb1", NO)]),
            all_of("sel_wb_mem", &[("wb0", YES), ("wb1", NO)]),
            all_of("sel_wb_pc4", &[("wb0", NO), ("wb1", YES)]),
            all_of("sel_wb_imm", &[("wb0", YES), ("wb1", YES)]),
            fan("size0_load", "size0"),
            fan("size1_load", "size1"),
            fan("size0_store", "size0"),
            fan("size1_store", "size1"),
            fan("write_south", "write"),
            fan("write_north", "write"),
        ],
        (decoder_x + 40, 14, decoder_at.2 - 40),
    );
    let (inputs, sums) = operand_select();
    w.logic(
        "operands",
        &inputs,
        &sums,
        (decoder_x + 84, 14, decoder_at.2 - 40),
    );
    let (inputs, sums) = region_decoder();
    let mut north: Vec<Sum> = sums.into_iter().filter(|s| s.name != "dmem_we").collect();
    if graphics.is_some() {
        let same = north.iter().find(|s| s.name == "mmio_we").cloned();
        north.extend(same.map(|s| Sum {
            name: "link_we",
            ..s
        }));
    }
    w.logic("region", &inputs, &north, (r_x + 10, 8, memory_north - 4));
    let store_en = region_decoder().1.remove(3);
    w.logic(
        "store_en",
        &inputs,
        &[store_en],
        (dmem_east - 10, 24, memory_south + 14),
    );
    let (inputs, sums) = crate::logic::pc_select();
    w.logic("pc_select", &inputs, &sums, (pc_at.0 + 60, 24, row_y - 4));
    let mut strobes = vec![
        fan("fetch_ir", "fetch"),
        fan("fetch_again", "fetch"),
        fan("exec_again", "exec"),
        fan("exec_taken", "exec"),
        fan("mem_latch", "mem"),
        fan("mem_dmem", "mem"),
        fan("mem_bridge", "mem"),
        fan("wb_bridge", "wb"),
        fan("rst_bridge", "rst"),
        fan("wb_rf", "wb"),
        fan("wb_pc", "wb"),
        fan("rst_rf", "rst"),
        fan("rst_pc", "rst"),
        fan("data_pc", "data"),
        fan("data_y", "data"),
    ];
    if graphics.is_some() {
        strobes.extend([
            fan("mem_link", "mem"),
            fan("wb_link", "wb"),
            fan("rst_link", "rst"),
        ]);
    }
    w.logic(
        "strobes",
        &["data", "rst", "wb", "mem", "exec", "fetch"],
        &strobes,
        (decoder_x + 118, 8, decoder_at.2 + 124),
    );

    // The two halves of a branch.
    let again = w.place(
        &sr_latch(false),
        (decoder_x + 100, 14, decoder_at.2 - 60),
        "again",
    );
    w.to.insert("again.set".into(), (again("set")[0], WEST));
    w.to.insert("again.reset".into(), (again("reset")[0], EAST));
    w.from.insert("again".into(), again("q")[0]);
    let taken_tile = latch(1).0;
    let taken = w.place(&taken_tile, (pc_at.0 + 40, 25, row_y - 4), "taken");
    let flow = |p: P3| {
        taken_tile
            .blocks
            .get(&p)
            .and_then(|b| diode_flow(b))
            .unwrap_or(EAST)
    };
    w.to.insert("taken.in".into(), (taken("in")[0], EAST));
    let enable = (taken("en")[0], flow(taken_tile.inputs["en"][0]));
    w.to.insert("taken.en".into(), enable);
    w.from.insert("taken".into(), taken("out")[0]);

    let mut links: Vec<(String, String)> = Vec::new();
    let mut link = |a: &str, b: &str| links.push((a.into(), b.into()));
    for (port, n) in [("rs1_addr", 5), ("rs2_addr", 5), ("rd_addr", 5)] {
        (0..n).for_each(|b| link(&format!("d.{port}{b}"), &format!("{port}{b}")));
    }
    (0..4).for_each(|b| link(&format!("d.alu_op{b}"), &format!("alu.op{b}")));
    (0..3).for_each(|b| link(&format!("d.br_op{b}"), &format!("alu.br_op{b}")));
    for (a, b) in [
        ("rf_we", "rf.we"),
        ("d.wb_sel0", "steer.wb0"),
        ("d.wb_sel1", "steer.wb1"),
        ("alu_src_a", "operands.src_a"),
        ("alu_src_b", "operands.src_b"),
        ("is_branch", "operands.is_branch"),
        ("again", "operands.again"),
        ("fetch_again", "again.reset"),
        ("exec_again", "again.set"),
        ("br_taken", "taken.in"),
        ("exec_taken", "taken.en"),
        ("d.mem_size0", "steer.size0"),
        ("d.mem_size1", "steer.size1"),
        ("mem_write", "steer.write"),
        ("sel_wb_alu", "wb_alu"),
        ("sel_wb_mem", "wb_mem"),
        ("sel_wb_pc4", "wb_pc4"),
        ("sel_wb_imm", "wb_imm"),
        ("pick_a_rs1", "a_rs1"),
        ("pick_a_pc", "a_pc"),
        ("pick_b_rs2", "b_rs2"),
        ("pick_b_imm", "b_imm"),
        ("size0_load", "load.size0"),
        ("size1_load", "load.size1"),
        ("size0_store", "store.size0"),
        ("size1_store", "store.size1"),
        ("write_south", "store_en.mem_write"),
        ("mem_unsigned", "load.unsigned"),
        ("a0n", "load.a0"),
        ("a1n", "load.a1"),
        ("a28n", "region.a28"),
        ("a29n", "region.a29"),
        ("a30n", "region.a30"),
        ("a31n", "region.a31"),
        ("sel_imem", "sel_imem"),
        ("sel_dmem", "sel_dmem"),
        ("sel_mmio", "sel_mmio"),
        ("write_north", "region.mem_write"),
        ("mmio_we", "bridge.we"),
        ("m0", "bridge.a0"),
        ("m1", "bridge.a1"),
        ("m2", "bridge.a2"),
        ("m3", "bridge.a3"),
        ("m4", "bridge.a4"),
        ("swap", "bridge.swap"),
        ("mem_bridge", "bridge.mem"),
        ("wb_bridge", "bridge.wb"),
        ("rst_bridge", "bridge.rst"),
        ("a0s", "store.a0"),
        ("a1s", "store.a1"),
        ("a28s", "store_en.a28"),
        ("a29s", "store_en.a29"),
        ("a30s", "store_en.a30"),
        ("a31s", "store_en.a31"),
        ("dmem_we", "dmem.we"),
        ("mask0", "dmem.mask0"),
        ("mask1", "dmem.mask1"),
        ("mask2", "dmem.mask2"),
        ("mask3", "dmem.mask3"),
        ("is_jal", "pc_select.is_jal"),
        ("is_jalr", "pc_select.is_jalr"),
        ("branch_south", "pc_select.is_branch"),
        ("taken", "pc_select.br_taken"),
        ("pc_src", "pc.src"),
        ("is_halt", "halt_req"),
        ("fetch", "strobes.fetch"),
        ("exec", "strobes.exec"),
        ("fetch_ir", "fetch"),
        ("mem", "strobes.mem"),
        ("wb", "strobes.wb"),
        ("rst", "strobes.rst"),
        ("data", "strobes.data"),
        ("mem_latch", "mem_wbr"),
        ("mem_dmem", "dmem.clk"),
        ("wb_rf", "rf.clk"),
        ("wb_pc", "pc.clk"),
        ("rst_rf", "rf.reset"),
        ("rst_pc", "pc.reset"),
        ("data_pc", "data.pc"),
        ("data_y", "data.y"),
    ] {
        link(a, b);
    }
    if graphics.is_some() {
        for (a, b) in [
            ("g0", "link.a0"),
            ("g1", "link.a1"),
            ("g2", "link.a2"),
            ("g3", "link.a3"),
            ("g4", "link.a4"),
            ("d0", "link.d0"),
            ("d2", "link.d1"),
            ("d3", "link.d2"),
            ("link_we", "link.we"),
            ("mem_link", "link.mem"),
            ("wb_link", "link.wb"),
            ("rst_link", "link.rst"),
            ("link.stall", "stall"),
        ] {
            link(a, b);
        }
        w.to.insert("stall".into(), (seq("stall")[0], EAST));
    }
    links.iter().for_each(|(a, b)| w.connect(a, b));

    // The panel: two levers and a lamp at the sequencer.
    let run = add(seq("run")[0], WEST);
    let reset = add(seq("reset")[0], WEST);
    let lamp = add(seq("halted")[0], EAST);
    w.asm.claim("panel".into(), |t| {
        for p in [run, reset] {
            t.set(add(p, (0, -1, 0)), STONE);
            t.set(p, "minecraft:lever[face=floor,facing=east,powered=false]");
        }
        t.set(lamp, "minecraft:redstone_lamp[lit=false]");
    });
    [run, reset, lamp]
        .into_iter()
        .for_each(|p| w.asm.contact(p));

    let (lo, hi) = match &graphics {
        Some(g) => w.bounds_without_gpu(g),
        None => w.asm.tile.bounds(),
    };
    // Room to pass below and above everything.
    let region = (add(lo, (-4, -6, -4)), add(hi, (4, 8, 4)));
    let keep = [add(run, WEST), add(reset, WEST), add(lamp, EAST)];
    let names: Vec<String> = w.nets.iter().map(|n| n.0.clone()).collect();
    let gts = w.asm.connect(&w.nets, &keep, region)?;
    w.delays.extend(names.into_iter().zip(gts));
    for b in budgets(&config.clock, &w.delays) {
        if b.margin() < 0 {
            return Err(format!(
                "{}: {} gt, has {}: {:?}",
                b.path,
                b.needed(),
                b.has,
                b.needs
            ));
        }
    }

    let mut probes = Probes {
        pc: pc("pc"),
        registers: (0..32).map(|r| register_cells(r, rf_at)).collect(),
        halt_lamp: lamp,
        run_lever: run,
        reset_lever: reset,
        pixels: graphics
            .as_ref()
            .map(|g| g.pixels.clone())
            .unwrap_or_default(),
        signals: BTreeMap::new(),
    };
    let up = |p: P3| {
        (0..32)
            .map(|b| add(p, scale(UP, 2 * b)))
            .collect::<Vec<_>>()
    };
    for (name, pins) in [
        ("alu_a", up(a_pin)),
        ("alu_b", up(b_pin)),
        ("y", alu("y")),
        ("rs1", rf("rs1_data")),
        ("rs2", rf("rs2_data")),
        ("imem_rdata", imem("rdata")),
        ("dmem_rdata", dmem("rdata")),
        ("loaded", align("out")),
        ("wbr", up(wbr)),
        ("pc_plus4", pc("pc_plus4")),
        ("parked", seq("parked")),
        ("halted", seq("halted")),
        ("halt_req", seq("halt_req")),
        ("seq_run", seq("run")),
        ("seq_stall", seq("stall")),
        ("seq_reset", seq("reset")),
        ("rst", seq("rst")),
        ("is_halt", decoder("is_halt")),
        ("wb_sel", decoder("wb_sel")),
        ("rf_we", decoder("rf_we")),
        ("rd_addr", decoder("rd_addr")),
        ("rs1_addr", decoder("rs1_addr")),
        ("rs2_addr", decoder("rs2_addr")),
        ("alu_op", decoder("alu_op")),
        ("br_op", decoder("br_op")),
        ("br_taken", alu("br_taken")),
        ("is_branch", decoder("is_branch")),
        ("imm", imm("imm")),
        ("strobe_fetch", seq("fetch")),
        ("strobe_exec", seq("exec")),
        ("strobe_mem", seq("mem")),
        ("strobe_wb", seq("wb")),
    ] {
        probes.signals.insert(name.into(), pins);
    }
    w.asm.tile.inputs.clear();
    w.asm.tile.outputs.clear();
    for name in ["run", "reset", "stall"] {
        if name == "stall" && graphics.is_some() {
            continue;
        }
        w.asm.tile.inputs.insert(name.into(), seq(name));
    }
    let (tile, report) = w.asm.finish(config.clock.slots())?;
    Ok(BuiltCpu {
        tile,
        config,
        probes,
        report,
        delays: w.delays,
        imem: imem_bank,
        dmem: dmem_bank,
    })
}

/// The locked repeaters that hold register `r` for the first read port, from the layout in the
/// register file's `DESIGN.md`: rows of 16, seven blocks apart, x1 to x15 on the outer rail.
fn register_cells(r: usize, at: P3) -> Vec<P3> {
    if r == 0 {
        return Vec::new();
    }
    let z = if r < 16 { 3 } else { 17 };
    let x = 16 + 7 * (r as i32 % 16);
    (0..32).map(|b| add(at, (x, 17 + 2 * b, z))).collect()
}
