//! What the computer is made of: its parts, and which pins belong together.
//!
//! Nothing here has a place yet. Every pin position and direction is read from the tile it is on, so
//! a component may move its pins, turn a flat port into a stacked one or change its size.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::assembly::{after, Assembly};
use crate::bus::{latch as wire_latch, Bus, Path};
use crate::clock::sequencer;
use crate::contract::{
    add, diode_flow, neg, right_of, scale, BuiltTile, EAST, GLASS, HORIZONTAL, NORTH, P3, SOUTH,
    STONE, UP, WEST,
};
use crate::cpu::CpuConfig;
use crate::gpu_link::gpu_link;
use crate::logic::{operand_select, pc_select, pla, region_decoder, sr_latch, Literal, Sum};
use crate::lsu::{load_aligner, stack, store_aligner};
use crate::parts;
use crate::select::{inverter, latch, select, Control};
use crate::spine::End;

/// Level at which the read addresses go under the register file.
const WELL: i32 = -2;
/// For each bit how far from the rail it turns towards it, outwards positive, how far it goes before
/// it climbs, and how many blocks behind the pin it joins.
const WELLS: [(i32, i32, i32); 5] = [(-3, 0, 1), (-6, 0, 1), (3, 0, 1), (6, 0, 1), (8, 2, 3)];
const YES: bool = true;
const NO: bool = false;

/// A tile with what the assembly has to know about it.
pub struct Part {
    pub name: &'static str,
    pub tile: BuiltTile,
}

/// A pin of a part, `part.port` or `part.port.bit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinRef {
    pub part: String,
    pub port: String,
    pub bit: usize,
}

impl PinRef {
    pub fn new(name: &str) -> Self {
        let (part, port) = name
            .split_once('.')
            .unwrap_or_else(|| panic!("{name} is no pin"));
        let (port, bit) = match port.rsplit_once('.') {
            Some((p, b)) if b.parse::<usize>().is_ok() => (p, b.parse().unwrap_or(0)),
            _ => (port, 0),
        };
        Self {
            part: part.to_string(),
            port: port.to_string(),
            bit,
        }
    }
}

/// A bus from a port to others. The first takes all bits, since the rest branch off its wall. Sinks
/// that take only some bits name the first.
pub struct BusLine {
    pub from: &'static str,
    /// The bit at the first pin of the source.
    pub first: i32,
    pub to: Vec<(&'static str, i32)>,
}

pub struct Kit {
    pub parts: Vec<Part>,
    pub buses: Vec<BusLine>,
    pub wires: Vec<(String, String)>,
    /// Single bits of the ALU's result, and the pins that read them.
    pub taps: Vec<(i32, String)>,
    /// Delays that belong to no wire, by name.
    pub delays: BTreeMap<String, u32>,
}

impl Kit {
    pub fn part(&self, name: &str) -> usize {
        self.parts
            .iter()
            .position(|p| p.name == name)
            .unwrap_or_else(|| panic!("no part {name}"))
    }
}

/// The direction a signal takes through a pin of `tile`.
///
/// A repeater says so itself. A pin that is dust or an empty cell, where a lever stood, is entered
/// from its open side.
pub fn pin_flow(tile: &BuiltTile, pin: P3) -> P3 {
    if let Some(flow) = tile.blocks.get(&pin).and_then(|b| diode_flow(b)) {
        return flow;
    }
    let reads = |d: &P3| {
        let block = tile.blocks.get(&add(pin, *d));
        block.is_some_and(|b| match diode_flow(b) {
            Some(flow) => flow == *d,
            None => b.contains("redstone_wire"),
        })
    };
    let open = |d: &P3| tile.is_free(add(pin, neg(*d)));
    let all: Vec<P3> = HORIZONTAL
        .into_iter()
        .filter(|d| reads(d) && open(d))
        .collect();
    // Where dust runs on both sides of a corner, a repeater ahead decides.
    let ahead = |d: &P3| {
        tile.blocks
            .get(&add(pin, *d))
            .is_some_and(|b| b.contains("repeater"))
    };
    *all.iter()
        .find(|d| ahead(d))
        .or(all.first())
        .unwrap_or_else(|| panic!("{}: the pin {pin:?} is walled in", tile.name))
}

/// The cell in which a wire to the input pin `pin` ends: the pin itself if it is empty.
fn last_cell(tile: &BuiltTile, pin: P3, flow: P3) -> P3 {
    if tile.is_free(pin) {
        pin
    } else {
        add(pin, neg(flow))
    }
}

/// Where a bus from or to this port begins or ends. `first` is the bit at its first pin.
pub fn bus_end(tile: &BuiltTile, port: &str, first: i32) -> End {
    let (pins, input) = match (tile.inputs.get(port), tile.outputs.get(port)) {
        (Some(p), _) => (p, true),
        (_, Some(p)) => (p, false),
        _ => panic!("{} has no port {port}", tile.name),
    };
    let flow = pin_flow(tile, pins[0]);
    let at = if input {
        last_cell(tile, pins[0], flow)
    } else {
        after(pins[0], flow)
    };
    End {
        at: add(at, scale(UP, -2 * first)),
        flow,
        bits: first..first + pins.len() as i32,
    }
}

fn is_stacked(pins: &[P3]) -> bool {
    pins.len() < 2 || add(pins[1], neg(pins[0])) == (0, 2, 0)
}

/// Take a finished assembly around one component for a tile again. The ports keep the names of the
/// component's.
fn wrapped(asm: Assembly, name: &str, latency: u32) -> Result<BuiltTile, String> {
    let mut tile = asm.wrapped(latency)?;
    let prefix = format!("{name}.");
    for ports in [&mut tile.inputs, &mut tile.outputs] {
        *ports = std::mem::take(ports)
            .into_iter()
            .map(|(n, p)| (n.strip_prefix(&prefix).unwrap_or(&n).to_string(), p))
            .collect();
    }
    Ok(tile)
}

/// Give a flat port a stacked one in its place, folded onto the tile, and return the delay of
/// the fold. Signals climb in it either way, so the word enters below the tile and leaves above it.
/// A port that is stacked already stays as it is.
fn fold(tile: BuiltTile, port: &str) -> Result<(BuiltTile, u32), String> {
    let input = tile.inputs.contains_key(port);
    let pins = if input { &tile.inputs } else { &tile.outputs }[port].clone();
    if is_stacked(&pins) {
        return Ok((tile, 0));
    }
    let name = tile.name.clone();
    let flow = pin_flow(&tile, pins[0]);
    let step = add(pins[1], neg(pins[0]));
    let mirrored = step != scale(right_of(flow), 2);
    let mut asm = Assembly::new(&name);
    asm.place(&tile, (0, 0, 0), "it");
    let port_name = format!("it.{port}");
    let delay = if input {
        let last = last_cell(&tile, pins[0], flow);
        let draw = |at: P3| Bus::stacked(at, flow, pins.len()).unstack_up(mirrored);
        let start = add(last, neg(draw((0, 0, 0)).position(0)));
        let delay = asm.bus(&draw(start), "fold")?;
        asm.tile
            .inputs
            .insert(port_name, stack(start, 0..pins.len() as i32));
        delay
    } else {
        let start = after(pins[0], flow);
        let bus = if mirrored {
            Bus::flat_mirrored(start, flow, pins.len())
        } else {
            Bus::flat(start, flow, pins.len())
        };
        let bus = bus.stack().ahead(1);
        let delay = asm.bus(&bus, "fold")?;
        asm.tile
            .outputs
            .insert(port_name, stack(bus.position(0), 0..pins.len() as i32));
        delay
    };
    let latency = tile.latency_gt;
    Ok((wrapped(asm, "it", latency)?, delay))
}

/// The read address pins of the register file lie behind its write lines, which leave no way to them.
/// But the first slot of either address rail has no cells beside it, so there is a well on both of its
/// sides, open below. The address goes under the tile, climbs there and joins the rail behind the pin.
fn regfile() -> Result<(BuiltTile, u32), String> {
    let tile = parts::regfile();
    let mut asm = Assembly::new("regfile");
    asm.place(&tile, (0, 0, 0), "it");
    let mut slowest = 0;
    // The side with room for two columns lies outwards.
    for (port, inwards) in [("rs1_addr", SOUTH), ("rs2_addr", NORTH)] {
        let mut starts = Vec::new();
        for (&pin, (far, more, lane)) in tile.inputs[port].iter().zip(WELLS) {
            // `far` counts from the rail, and is negative on the inner side.
            let flow = scale(inwards, far.signum());
            let start = add((pin.0 - 3, WELL, pin.2), scale(inwards, -far));
            let climb = Path::new(start, EAST)
                .ahead(pin.0 + lane - start.0)
                .turn(flow)
                .ahead(more)
                .tower(pin.1 - WELL);
            let gap = far.abs() - more - 2;
            let climb = climb.ahead(gap);
            let label = format!("{port}{pin:?}");
            let delay = climb.min_delay().map_err(|e| format!("{label}: {e}"))?;
            asm.claim(label, |t| climb.build(t, delay))?;
            asm.contact(start);
            asm.contact(add(climb.pos(), flow));
            asm.contact(climb.pos());
            starts.push(start);
            slowest = slowest.max(delay);
        }
        asm.tile.inputs.insert(format!("it.{port}"), starts);
    }
    Ok((wrapped(asm, "it", tile.latency_gt)?, slowest))
}

/// The PC, always enabled, since it is clocked once per instruction, with pins that a wire can reach.
///
/// `pc_src` and `reset` feed the strips on several sides of their pins, so a repeater in the cell of
/// the pin would not do. `reset` shares a strip with the enable, which must not come back through the
/// pin: a solid block takes its place, powered through two torches from below.
fn pc_unit() -> Result<BuiltTile, String> {
    let mut tile = parts::pc_unit();
    let enable = tile.inputs.remove("pc_we").ok_or("no pc_we")?[0];
    tile.set(enable, "minecraft:redstone_block");

    let src = tile.inputs["pc_src"][0];
    tile.dust(src, GLASS);
    let west = add(src, WEST);
    tile.repeater(west, EAST, 1, STONE);
    tile.inputs.insert("pc_src".into(), vec![west]);

    let reset = tile.inputs["reset"][0];
    let below = |n: i32| add(reset, (0, -n, 0));
    tile.blocks.remove(&below(1));
    for (n, block) in [
        (0, STONE),
        (1, "minecraft:redstone_torch[lit=false]"),
        (2, STONE),
        (3, "minecraft:redstone_torch[lit=true]"),
        (4, STONE),
    ] {
        tile.set(below(n), block);
    }
    let start = add(below(4), WEST);
    tile.repeater(start, EAST, 1, STONE);
    tile.inputs.insert("reset".into(), vec![start]);
    let latency = tile.latency_gt;
    Ok(tile.finish(latency))
}

/// The levers and the lamp, on the outside of the machine.
fn panel() -> BuiltTile {
    let mut t = BuiltTile::new("panel");
    for (name, z) in [("run", 0), ("reset", 4)] {
        t.set((0, 0, z), STONE);
        t.set(
            (0, 1, z),
            "minecraft:lever[face=floor,facing=east,powered=false]",
        );
        t.repeater((1, 1, z), EAST, 1, STONE);
        t.outputs.insert(name.into(), vec![(1, 1, z)]);
    }
    t.set((0, 1, 8), "minecraft:redstone_lamp[lit=false]");
    t.set((0, 0, 8), STONE);
    t.repeater((1, 1, 8), WEST, 1, STONE);
    t.inputs.insert("halted".into(), vec![(1, 1, 8)]);
    t.finish(0)
}

fn fan(name: &'static str, input: &'static str) -> Sum {
    Sum::new(name, &[&[(input, YES)]])
}

fn all_of(name: &'static str, product: &[Literal]) -> Sum {
    Sum::new(name, &[product])
}

/// The parts and connections of a machine. The instruction memory has every bit set, which is what
/// the design rules are checked with.
pub fn kit(config: &CpuConfig) -> Result<Kit, String> {
    let gpu = config.include_gpu;
    let mut parts: Vec<Part> = Vec::new();
    let mut delays = BTreeMap::new();
    let mut add_part = |name: &'static str, tile: BuiltTile| parts.push(Part { name, tile });

    // The largest first.
    if gpu {
        add_part("gpu", parts::gpu());
    }
    let (dmem, gt) = fold(parts::dmem(config.dmem_words), "addr")?;
    let (dmem, more) = fold(dmem, "wdata")?;
    let (dmem, back) = fold(dmem, "rdata")?;
    delays.insert("dmem fold".to_string(), gt.max(more) + back);
    add_part("dmem", dmem);
    let (imem, gt) = fold(parts::imem(config.imem_words), "addr")?;
    let (imem, back) = fold(imem, "rdata")?;
    delays.insert("imem fold".to_string(), gt + back);
    add_part("imem", imem);
    add_part("alu", parts::alu());
    let (regfile, gt) = regfile()?;
    delays.insert("regfile risers".to_string(), gt);
    add_part("regfile", regfile);
    let (decoder, gt) = fold(parts::decoder(), "instr")?;
    delays.insert("decoder fold".to_string(), gt);
    add_part("decoder", decoder);
    let (imm, gt) = fold(parts::imm_gen(), "instr")?;
    let (imm, back) = fold(imm, "imm")?;
    delays.insert("imm_gen fold".to_string(), gt + back);
    add_part("imm_gen", imm);
    add_part("pc", pc_unit()?);
    add_part("load", load_aligner()?);
    add_part("store", store_aligner()?);
    add_part("seq", sequencer(&config.clock)?);

    use Control::{Kill, Open, Pass};
    let word = || -> Range<i32> { 0..32 };
    add_part(
        "opa",
        select("opa", word(), &[("rs1", Kill), ("pc", Pass)], None)?,
    );
    add_part(
        "opb",
        select("opb", word(), &[("rs2", Kill), ("imm", Pass)], None)?,
    );
    let results = [("y", Pass), ("mem", Pass), ("pc4", Pass), ("imm", Pass)];
    add_part("wb", select("wb", word(), &results, Some("en"))?);
    let sources = [("dmem", Pass), ("imem", Pass), ("gpu", Open)];
    let sources = &sources[..if gpu { 3 } else { 2 }];
    add_part("read", select("read", word(), sources, None)?);
    add_part(
        "fetch",
        select("fetch", 2..13, &[("pc", Kill), ("y", Pass)], None)?,
    );
    add_part("ir", latch("ir", word())?);

    // Copies and simple decodes of the decoder's outputs.
    let steer = [
        all_of("sel_wb_alu", &[("wb0", NO), ("wb1", NO)]),
        all_of("sel_wb_mem", &[("wb0", YES), ("wb1", NO)]),
        all_of("sel_wb_pc4", &[("wb0", NO), ("wb1", YES)]),
        all_of("sel_wb_imm", &[("wb0", YES), ("wb1", YES)]),
        fan("size0_load", "size0"),
        fan("size1_load", "size1"),
        fan("size0_store", "size0"),
        fan("size1_store", "size1"),
    ];
    add_part(
        "steer",
        pla("steer", &["wb0", "wb1", "size0", "size1"], &steer),
    );
    let (inputs, sums) = operand_select();
    add_part("operands", pla("operands", &inputs, &sums));
    let (inputs, sums) = region_decoder();
    let sums: Vec<Sum> = sums
        .into_iter()
        .filter(|s| gpu || !s.name.contains("mmio"))
        .collect();
    add_part("region", pla("region", &inputs, &sums));
    let (inputs, sums) = pc_select();
    add_part("pc_select", pla("pc_select", &inputs, &sums));
    let mut strobes = vec![
        fan("fetch_ir", "fetch"),
        fan("fetch_again", "fetch"),
        fan("exec_again", "exec"),
        fan("exec_taken", "exec"),
        fan("mem_latch", "mem"),
        fan("mem_dmem", "mem"),
        fan("wb_rf", "wb"),
        fan("wb_pc", "wb"),
        fan("rst_rf", "rst"),
        fan("rst_pc", "rst"),
        fan("data_pc", "data"),
        fan("data_y", "data"),
    ];
    if gpu {
        strobes.extend([fan("fetch_link", "fetch"), fan("mem_link", "mem")]);
    }
    let inputs = ["data", "rst", "wb", "mem", "exec", "fetch"];
    add_part("strobes", pla("strobes", &inputs, &strobes));
    // The two halves of a branch.
    add_part("again", sr_latch(false));
    add_part("taken", wire_latch(1).0);
    add_part("panel", panel());
    if gpu {
        let link = gpu_link(config.link)?;
        for (what, gt) in [
            ("link decodes", link.flip_gt),
            ("link enables", link.enable_gt),
            ("link inverts", link.data_gt),
            ("link raises stall", link.stall_gt),
            ("link raises clock", link.clock_gt),
            ("link waits for busy", link.busy_gt),
            ("link clock high", link.high_gt),
            ("link clock low", link.low_gt),
        ] {
            delays.insert(what.to_string(), gt);
        }
        add_part("link", link.tile);
        add_part("flip", inverter("flip", word(), 0..7)?);
    }
    for p in &parts {
        delays.insert(format!("{} latency", p.name), p.tile.latency_gt);
    }

    let whole = |sinks: &[&'static str]| sinks.iter().map(|&s| (s, 0)).collect::<Vec<_>>();
    let line = |from, to: &[&'static str]| BusLine {
        from,
        first: 0,
        to: whole(to),
    };
    let mut store = vec!["opb.rs2", "store.data"];
    if gpu {
        store.push("link.wdata");
    }
    let mut buses = vec![
        BusLine {
            from: "alu.y",
            first: 0,
            to: vec![
                ("wb.y", 0),
                ("dmem.addr", 2),
                ("fetch.y", 2),
                ("pc.next_pc", 0),
            ],
        },
        BusLine {
            from: "pc.pc",
            first: 0,
            to: vec![("opa.pc", 0), ("fetch.pc", 2)],
        },
        BusLine {
            from: "fetch.out",
            first: 2,
            to: vec![("imem.addr", 2)],
        },
        line("imem.rdata", &["ir.in", "read.imem"]),
        line("ir.out", &["decoder.instr", "imm_gen.instr"]),
        line("regfile.rs1_data", &["opa.rs1"]),
        line("regfile.rs2_data", &store),
        line("imm_gen.imm", &["opb.imm", "wb.imm"]),
        line("opa.out", &["alu.a"]),
        line("opb.out", &["alu.b"]),
        line("dmem.rdata", &["read.dmem"]),
        line("read.out", &["load.data"]),
        line("load.out", &["wb.mem"]),
        line("wb.out", &["regfile.rd_data"]),
        line("pc.pc_plus4", &["wb.pc4"]),
        line("store.out", &["dmem.wdata"]),
    ];
    if gpu {
        buses.extend([
            line("link.gpu_wdata", &["gpu.wdata"]),
            line("gpu.rdata", &["flip.in"]),
            line("flip.out", &["read.gpu"]),
        ]);
    }

    let mut wires: Vec<(String, String)> = Vec::new();
    let mut wire = |a: &str, b: &str| wires.push((a.to_string(), b.to_string()));
    for port in ["rs1_addr", "rs2_addr", "rd_addr"] {
        (0..5).for_each(|b| {
            wire(
                &format!("decoder.{port}.{b}"),
                &format!("regfile.{port}.{b}"),
            )
        });
    }
    (0..4).for_each(|b| wire(&format!("decoder.alu_op.{b}"), &format!("alu.op.{b}")));
    (0..3).for_each(|b| wire(&format!("decoder.br_op.{b}"), &format!("alu.br_op.{b}")));
    (0..4).for_each(|b| wire(&format!("store.mask.{b}"), &format!("dmem.we_mask.{b}")));
    for (a, b) in [
        ("decoder.rf_we", "regfile.rd_we"),
        ("decoder.wb_sel.0", "steer.wb0"),
        ("decoder.wb_sel.1", "steer.wb1"),
        ("decoder.alu_src_a", "operands.src_a"),
        ("decoder.alu_src_b", "operands.src_b"),
        ("decoder.is_branch", "operands.is_branch"),
        ("again.q", "operands.again"),
        ("strobes.fetch_again", "again.reset"),
        ("strobes.exec_again", "again.set"),
        ("alu.br_taken", "taken.in"),
        ("strobes.exec_taken", "taken.en"),
        ("decoder.mem_size.0", "steer.size0"),
        ("decoder.mem_size.1", "steer.size1"),
        ("decoder.mem_write", "region.mem_write"),
        ("steer.sel_wb_alu", "wb.y.on"),
        ("steer.sel_wb_mem", "wb.mem.on"),
        ("steer.sel_wb_pc4", "wb.pc4.on"),
        ("steer.sel_wb_imm", "wb.imm.on"),
        ("operands.pick_a_rs1", "opa.rs1.on"),
        ("operands.pick_a_pc", "opa.pc.on"),
        ("operands.pick_b_rs2", "opb.rs2.on"),
        ("operands.pick_b_imm", "opb.imm.on"),
        ("steer.size0_load", "load.size.0"),
        ("steer.size1_load", "load.size.1"),
        ("steer.size0_store", "store.size.0"),
        ("steer.size1_store", "store.size.1"),
        ("decoder.mem_unsigned", "load.unsigned"),
        ("region.sel_imem", "read.imem.on"),
        ("region.sel_dmem", "read.dmem.on"),
        ("region.dmem_we", "dmem.we"),
        ("decoder.is_jal", "pc_select.is_jal"),
        ("decoder.is_jalr", "pc_select.is_jalr"),
        ("operands.branch_south", "pc_select.is_branch"),
        ("taken.out", "pc_select.br_taken"),
        ("pc_select.pc_src", "pc.pc_src"),
        ("decoder.is_halt", "seq.halt_req"),
        ("seq.fetch", "strobes.fetch"),
        ("seq.exec", "strobes.exec"),
        ("seq.mem", "strobes.mem"),
        ("seq.wb", "strobes.wb"),
        ("seq.rst", "strobes.rst"),
        ("seq.data", "strobes.data"),
        ("strobes.fetch_ir", "ir.en"),
        ("strobes.mem_latch", "wb.en"),
        ("strobes.mem_dmem", "dmem.clk"),
        ("strobes.wb_rf", "regfile.clk"),
        ("strobes.wb_pc", "pc.clk"),
        ("strobes.rst_rf", "regfile.reset"),
        ("strobes.rst_pc", "pc.reset"),
        ("strobes.data_pc", "fetch.pc.on"),
        ("strobes.data_y", "fetch.y.on"),
        ("panel.run", "seq.run"),
        ("panel.reset", "seq.reset"),
        ("seq.halted", "panel.halted"),
    ] {
        wire(a, b);
    }
    let mut taps: Vec<(i32, String)> = Vec::new();
    for unit in ["load", "store"] {
        (0..2).for_each(|b| taps.push((b, format!("{unit}.a.{b}"))));
    }
    (28..32).for_each(|b| taps.push((b, format!("region.a{b}"))));
    if gpu {
        (0..5).for_each(|b| taps.push((2 + b, format!("link.a.{b}"))));
        (0..5).for_each(|b| taps.push((2 + b, format!("gpu.addr.{b}"))));
        for (a, b) in [
            ("region.sel_mmio", "link.re"),
            ("region.mmio_we", "link.we"),
            ("strobes.mem_link", "link.mem"),
            ("strobes.fetch_link", "link.fetch"),
            ("link.stall", "seq.stall"),
            ("link.flip_back.0", "flip.flip.pass"),
            ("link.flip_back.1", "flip.flip.kill"),
            ("link.gpu_we", "gpu.we"),
            ("link.gpu_re", "gpu.re"),
            ("link.gpu_clk", "gpu.clk"),
            ("gpu.drawing", "link.busy.0"),
            ("gpu.multiplying", "link.busy.1"),
        ] {
            wire(a, b);
        }
    }
    Ok(Kit {
        parts,
        buses,
        wires,
        taps,
        delays,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The directions that `DESIGN.md` of the components gives in words.
    #[test]
    fn pins_know_their_direction() {
        for (tile, port, flow) in [
            (parts::alu(), "a", SOUTH),
            (parts::alu(), "br_op", SOUTH),
            (parts::alu(), "y", SOUTH),
            (parts::dmem(64), "addr", SOUTH),
            (parts::dmem(64), "we_mask", SOUTH),
            (parts::dmem(64), "clk", SOUTH),
            (parts::dmem(64), "wdata", WEST),
            (parts::dmem(64), "rdata", WEST),
            (parts::imem(64), "addr", SOUTH),
            (parts::imem(64), "rdata", EAST),
            (parts::regfile(), "rd_data", SOUTH),
            (regfile().unwrap().0, "rs1_addr", EAST),
            (regfile().unwrap().0, "rs2_addr", EAST),
            (parts::regfile(), "clk", SOUTH),
            (parts::regfile(), "rd_we", WEST),
            (parts::pc_unit(), "next_pc", EAST),
            (parts::pc_unit(), "clk", WEST),
            (parts::pc_unit(), "pc_we", WEST),
            (parts::pc_unit(), "pc_plus4", SOUTH),
            (parts::decoder(), "instr", SOUTH),
            (parts::imm_gen(), "instr", SOUTH),
            (sr_latch(false), "q", NORTH),
        ] {
            let ports = tile.inputs.get(port).or(tile.outputs.get(port));
            for &pin in ports.unwrap() {
                assert_eq!(pin_flow(&tile, pin), flow, "{} {port}", tile.name);
            }
        }
    }
}
