//! Declarative physical IEEE-754 `binary32` FPU board synthesis through [`AutoBoardPlanner`].
//!
//! Assembles the complete 19-macro, 71-bus microcoded FPU datapath and control plane
//! without a single manual macro coordinate — letting [`AutoBoardPlanner`] place all
//! macros, evaluate candidate 3D floorplans, pack Left-Edge routing channels, insert
//! automatic 3D bus crossings and N-way Wire-OR writeback spines, route all 3D
//! single/multi-bit control nets, and enforce 0 crosstalk DRC violations.

use crate::{
    decode::{
        build_cca_post32, build_clock_reset_hub, build_inp_mux32, build_micro_decoder_width,
        build_pc_ctrl10, build_rom_bank_compact,
    },
    microcode::{build_fpu_rom, FpuRom},
};
use nucleation_hdl::{
    hardware::{
        BarrelShifter, Bitwise, CarryCancelAdder, Clz32, Memory, Mul32, PipelineReg, Point,
        WordMux,
    },
    AutoBoardPlanner, BusNetSpec, BusRouteMode, HdlError, MacroSpec, PlanObjective, PlannedBoard,
};

/// Default verified physical clock period in game ticks (1 redstone tick = 2 gt).
///
/// Covers worst-case combinational path across the 938k-block `AutoBoardPlanner` v3
/// `Compact2DCavityGrid` layout (all 36/36 IEEE-754 vectors verified cycle-by-cycle at 0 ULP
/// across 4,966 cycles, checking `pc`, `done`, `y`, and both RF read copies on every edge):
/// `clk_pc -> pc_reg -> urom -> dec -> rf -> cca -> cca_post.br_taken -> pc_ctrl -> next_pc_fb -> pc_reg.d`
/// and `pc_reg -> urom -> dec -> rf -> mul/shifter/crom -> Wire-OR -> rf.data`.
pub const DEFAULT_PERIOD_GT: usize = 700;

/// Build the complete physical IEEE-754 `binary32` FPU board through [`AutoBoardPlanner`].
pub fn build_fpu_board(objective: PlanObjective) -> Result<(PlannedBoard, FpuRom), HdlError> {
    let rom = build_fpu_rom();
    let board = build_fpu_board_with_rom(&rom, objective)?;
    Ok((board, rom))
}

/// Build the complete physical IEEE-754 `binary32` FPU board for a supplied [`FpuRom`].
pub fn build_fpu_board_with_rom(
    rom: &FpuRom,
    objective: PlanObjective,
) -> Result<PlannedBoard, HdlError> {
    // Live instruction bit-width: all 634 FPU microinstructions use bits 0..29 (bits 29..31 = 0).
    let urom_bits = if rom.urom.iter().all(|&w| (w >> 29) == 0) {
        29
    } else {
        32
    };

    // Split the 634-word microcode ROM across three compact center-fed 29-bit banks (`pc[9:8] == 0, 1, 2`).
    let u0_end = rom.urom.len().min(256);
    let u1_end = rom.urom.len().min(512);
    let urom0_words = &rom.urom[..u0_end];
    let urom1_words = if u0_end < u1_end {
        &rom.urom[u0_end..u1_end]
    } else {
        &[]
    };
    let urom2_words = if u1_end < rom.urom.len() {
        &rom.urom[u1_end..]
    } else {
        &[]
    };

    let ctl_hub = build_clock_reset_hub()?;
    let pc_reg = PipelineReg::new(10).with_stall().with_flush().build()?.tile()?;
    let done_reg = PipelineReg::new(1).with_flush().build()?.tile()?;

    let urom0 = build_rom_bank_compact(urom0_words, 10, urom_bits, Some(0), false)?;
    let urom1 = build_rom_bank_compact(urom1_words, 10, urom_bits, Some(1), false)?;
    let urom2 = build_rom_bank_compact(urom2_words, 10, urom_bits, Some(2), false)?;

    let dec = build_micro_decoder_width(urom_bits)?;

    let rf = Memory::register_file()
        .word_width(32)
        .depth(16)
        .read_ports(2)
        .build()?
        .tile()?;

    let rhs_mux = WordMux::new(32).build()?.tile()?;

    let cca = CarryCancelAdder::alu(33).build()?.tile()?;
    let bitwise = Bitwise::new(32).build()?.tile()?;
    let shifter = BarrelShifter::new(32).build()?.tile()?;
    let mul = Mul32::new().build()?.tile()?;
    let clz = Clz32::gated().build()?.tile()?;
    let inp = build_inp_mux32()?;

    let cca_post = build_cca_post32()?;

    let crom = build_rom_bank_compact(&rom.crom, 8, 32, None, true)?;
    let pc_ctrl = build_pc_ctrl10()?;
    let y_reg = PipelineReg::new(32).with_stall().build()?.tile()?;

    let mut planner = AutoBoardPlanner::new(objective);

    // ---- 19 Hardware Macros (grouped by pipeline/dataflow stage; 0 manual coordinates) ----
    // Stage 0: Clock/reset hub + Architectural state (PC, Done)
    planner
        .add_macro(MacroSpec::new("ctl_hub", ctl_hub).group(0))
        .add_macro(MacroSpec::new("pc_reg", pc_reg).group(0))
        .add_macro(MacroSpec::new("done_reg", done_reg).group(0))
        // Stage 1: 3-bank compact center-fed 29-bit Microcode ROM (634 words)
        .add_macro(MacroSpec::new("urom0", urom0).group(1))
        .add_macro(MacroSpec::new("urom1", urom1).group(1))
        .add_macro(MacroSpec::new("urom2", urom2).group(1))
        // Stage 2: Micro-instruction Decoder
        .add_macro(MacroSpec::new("dec", dec).group(2))
        // Stage 3: Dual-read 16x32 Register File (r0 hardwired 0 via decoder rf_we gating)
        .add_macro(MacroSpec::new("rf", rf).group(3))
        // Stage 4: RHS Immediate / rs2 Mux
        .add_macro(MacroSpec::new("rhs_mux", rhs_mux).group(4))
        // Stage 5: Parallel Execution Units
        .add_macro(MacroSpec::new("cca", cca).group(5))
        .add_macro(MacroSpec::new("bitwise", bitwise).group(5))
        .add_macro(MacroSpec::new("shifter", shifter).group(5))
        .add_macro(MacroSpec::new("mul", mul).group(5))
        .add_macro(MacroSpec::new("clz", clz).group(5))
        .add_macro(MacroSpec::new("inp", inp).group(5))
        // Stage 6: CCA Post-Processor (WB gate, SLTU, BR condition evaluator, LDC addr tap)
        .add_macro(MacroSpec::new("cca_post", cca_post).group(6))
        // Stage 7: Constant ROM (104 words), Next-PC Controller, Output Latch
        .add_macro(MacroSpec::new("crom", crom).group(7))
        .add_macro(MacroSpec::new("pc_ctrl", pc_ctrl).group(7))
        .add_macro(MacroSpec::new("y_reg", y_reg).group(7));

    // ---- 31 Multi-bit Datapath Buses (Channel / Wire-OR / AutoCross) ----
    planner
        // PC fanout -> 3 uROM banks + PC controller
        .add_bus(BusNetSpec::new("pc_u0", "pc_reg", "q", "urom0", "addr").weight(3))
        .add_bus(BusNetSpec::new("pc_u1", "pc_reg", "q", "urom1", "addr").weight(3))
        .add_bus(BusNetSpec::new("pc_u2", "pc_reg", "q", "urom2", "addr").weight(3))
        .add_bus(BusNetSpec::new("pc_ctl", "pc_reg", "q", "pc_ctrl", "pc").weight(2))
        // 3-bank uROM Wire-OR -> Decoder
        .add_bus(
            BusNetSpec::new("u0_dec", "urom0", "q", "dec", "insn")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        .add_bus(
            BusNetSpec::new("u1_dec", "urom1", "q", "dec", "insn")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        .add_bus(
            BusNetSpec::new("u2_dec", "urom2", "q", "dec", "insn")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        // Decoder imm10 -> rhs_mux.b[0..10] + pc_ctrl.imm10
        .add_bus(
            BusNetSpec::new("imm_rhs", "dec", "imm10", "rhs_mux", "b")
                .slice(0, 0, 10)
                .weight(2),
        )
        .add_bus(BusNetSpec::new("imm_pc", "dec", "imm10", "pc_ctrl", "imm10").weight(1))
        // RF port 1 (rs2) -> rhs_mux.a
        .add_bus(BusNetSpec::new("rs2_rhs", "rf", "q1", "rhs_mux", "a").weight(4))
        // RF port 0 (rs1) fanout -> all execution units + y_reg + jr
        .add_bus(
            BusNetSpec::new("rs1_cca", "rf", "q0", "cca", "a")
                .slice(0, 0, 32)
                .weight(4),
        )
        .add_bus(BusNetSpec::new("rs1_bit", "rf", "q0", "bitwise", "a").weight(3))
        .add_bus(BusNetSpec::new("rs1_shf", "rf", "q0", "shifter", "a").weight(3))
        .add_bus(BusNetSpec::new("rs1_mul", "rf", "q0", "mul", "a").weight(3))
        .add_bus(BusNetSpec::new("rs1_clz", "rf", "q0", "clz", "a").weight(2))
        .add_bus(BusNetSpec::new("rs1_y", "rf", "q0", "y_reg", "d").weight(1))
        .add_bus(
            BusNetSpec::new("rs1_jr", "rf", "q0", "pc_ctrl", "rs1_lo")
                .slice(0, 0, 10)
                .weight(1),
        )
        // RHS mux fanout -> CCA, Bitwise, Mul32 (+ VerticalControl shamt below)
        .add_bus(
            BusNetSpec::new("rhs_cca", "rhs_mux", "y", "cca", "b")
                .slice(0, 0, 32)
                .weight(4),
        )
        .add_bus(BusNetSpec::new("rhs_bit", "rhs_mux", "y", "bitwise", "b").weight(3))
        .add_bus(BusNetSpec::new("rhs_mul", "rhs_mux", "y", "mul", "b").weight(3))
        // CCA -> CCA post-processor -> Constant ROM
        .add_bus(BusNetSpec::new("cca_post_in", "cca", "y", "cca_post", "y_in").weight(4))
        .add_bus(BusNetSpec::new("ldc_addr", "cca_post", "ldc_addr", "crom", "addr").weight(3))
        // Next-PC feedback loop (`AutoCross`)
        .add_bus(
            BusNetSpec::new("next_pc_fb", "pc_ctrl", "next_pc", "pc_reg", "d")
                .mode(BusRouteMode::AutoCross)
                .weight(2),
        )
        // 8-way Writeback Wire-OR Spine -> rf.data
        .add_bus(
            BusNetSpec::new("wb_cca", "cca_post", "wb", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(4),
        )
        .add_bus(
            BusNetSpec::new("wb_bit", "bitwise", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_shf", "shifter", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_mul", "mul", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_clz", "clz", "clz", "rf", "data")
                .slice(0, 0, 6)
                .mode(BusRouteMode::WireOr)
                .weight(2),
        )
        .add_bus(
            BusNetSpec::new("wb_crom", "crom", "q", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(3),
        )
        .add_bus(
            BusNetSpec::new("wb_inp", "inp", "y", "rf", "data")
                .mode(BusRouteMode::WireOr)
                .weight(2),
        )
        .add_bus(
            BusNetSpec::new("wb_jal", "pc_ctrl", "jal_wb", "rf", "data")
                .slice(0, 0, 10)
                .mode(BusRouteMode::WireOr)
                .weight(2),
        );

    // ---- 40 Control / Clock / Reset Buses (`VerticalControl`, 1-bit & multi-bit) ----
    let vctl = |name: &str, fi: &str, fp: &str, ti: &str, tp: &str| {
        BusNetSpec::new(name, fi, fp, ti, tp).mode(BusRouteMode::VerticalControl)
    };
    planner
        // Shifter shift amount (5-bit VerticalControl tapping rhs_mux.y[0..5]!)
        .add_bus(vctl("rhs_shamt", "rhs_mux", "y", "shifter", "shamt").slice(0, 0, 5))
        // Register File addresses & write enable
        .add_bus(vctl("dec_rs1", "dec", "rs1", "rf", "read_addr0"))
        .add_bus(vctl("dec_rs2", "dec", "rs2", "rf", "read_addr1"))
        .add_bus(vctl("dec_rd", "dec", "rd", "rf", "write_addr"))
        .add_bus(vctl("dec_rf_we", "dec", "rf_we", "rf", "enable"))
        // RHS mux select
        .add_bus(vctl("dec_use_imm", "dec", "use_imm", "rhs_mux", "sel"))
        // CCA controls
        .add_bus(vctl("dec_cca_sub", "dec", "cca_sub", "cca", "sub"))
        .add_bus(vctl("dec_cca_logic", "dec", "cca_logic", "cca", "logic"))
        // CCA post-processor controls + branch-taken feedback
        .add_bus(vctl("dec_en_cca_wb", "dec", "en_cca_wb", "cca_post", "en_cca_wb"))
        .add_bus(vctl("dec_en_sltu", "dec", "en_sltu", "cca_post", "en_sltu"))
        .add_bus(vctl("dec_is_br", "dec", "is_br", "cca_post", "is_br"))
        .add_bus(vctl("dec_br_cond", "dec", "br_cond", "cca_post", "br_cond"))
        .add_bus(vctl("cca_br_taken", "cca_post", "br_taken", "pc_ctrl", "br_taken"))
        // Bitwise, Shifter, Mul32, Clz32, cROM, InpMux controls
        .add_bus(vctl("dec_bit_and", "dec", "bit_and_en", "bitwise", "and_en"))
        .add_bus(vctl("dec_bit_or", "dec", "bit_or_en", "bitwise", "or_en"))
        .add_bus(vctl("dec_shf_en", "dec", "shf_en", "shifter", "enable"))
        .add_bus(vctl("dec_shf_right", "dec", "shf_right", "shifter", "right"))
        .add_bus(vctl("dec_shf_arith", "dec", "shf_arith", "shifter", "arith"))
        .add_bus(vctl("dec_en_mul", "dec", "en_mul", "mul", "en"))
        .add_bus(vctl("dec_en_clz", "dec", "en_clz", "clz", "en"))
        .add_bus(vctl("dec_en_ldc", "dec", "en_ldc", "crom", "en"))
        .add_bus(vctl("dec_en_inp", "dec", "en_inp", "inp", "en"))
        .add_bus(vctl("dec_inp_sel", "dec", "inp_sel", "inp", "sel"))
        // PC controller & done/stall state
        .add_bus(vctl("dec_is_jal", "dec", "is_jal", "pc_ctrl", "is_jal"))
        .add_bus(vctl("dec_is_jr", "dec", "is_jr", "pc_ctrl", "is_jr"))
        .add_bus(vctl("dec_en_jal", "dec", "en_jal", "pc_ctrl", "en_jal"))
        .add_bus(vctl("dec_is_halt", "dec", "is_halt", "pc_ctrl", "is_halt"))
        .add_bus(vctl("done_to_dec", "done_reg", "q", "dec", "done"))
        .add_bus(vctl("done_to_pc", "done_reg", "q", "pc_ctrl", "done"))
        .add_bus(vctl("done_next", "pc_ctrl", "done_next", "done_reg", "d"))
        .add_bus(vctl("pc_stall", "pc_ctrl", "pc_stall", "pc_reg", "stall"))
        .add_bus(vctl("y_stall", "pc_ctrl", "y_stall", "y_reg", "stall"))
        // Global clock distribution tree (1-to-4 VerticalControl fanout)
        .add_bus(vctl("clk_pc", "ctl_hub", "clk_out", "pc_reg", "clk"))
        .add_bus(vctl("clk_done", "ctl_hub", "clk_out", "done_reg", "clk"))
        .add_bus(vctl("clk_rf", "ctl_hub", "clk_out", "rf", "clk"))
        .add_bus(vctl("clk_y", "ctl_hub", "clk_out", "y_reg", "clk"))
        // Global reset distribution tree (1-to-4 VerticalControl fanout)
        .add_bus(vctl("rst_pc", "ctl_hub", "reset_out", "pc_reg", "flush"))
        .add_bus(vctl("rst_done", "ctl_hub", "reset_out", "done_reg", "flush"))
        .add_bus(vctl("rst_dec", "ctl_hub", "reset_out", "dec", "reset"))
        .add_bus(vctl("rst_pc_ctrl", "ctl_hub", "reset_out", "pc_ctrl", "reset"));

    planner.solve()
}

/// World coordinate of storage bit `(reg, bit)` inside the placed `rf` register file
/// (port-0 latch repeater at local `(7 * reg, 2 * bit, +2)`).
#[allow(dead_code)]
pub fn rf_storage_bit(board: &PlannedBoard, reg: usize, bit: usize) -> Point {
    let o = board.placements["rf"];
    (o.0 + 7 * reg as i32, o.1 + 2 * bit as i32, o.2 + 2)
}

/// World coordinate of storage bit `(reg, bit)` in the second read copy of `rf`
/// (port-1 latch repeater at local `(7 * reg, 2 * bit, -2)`).
#[allow(dead_code)]
pub fn rf_storage_bit_copy1(board: &PlannedBoard, reg: usize, bit: usize) -> Point {
    let o = board.placements["rf"];
    (o.0 + 7 * reg as i32, o.1 + 2 * bit as i32, o.2 - 2)
}

/// Export a synthesized [`PlannedBoard`] to a valid Sponge Schematic v2 (`.schem`) file
/// using pure-Rust streaming RFC 1952 gzip + fixed-Huffman RLE DEFLATE + big-endian NBT
/// (zero external dependencies, < 4 MB memory even for 500M+ voxel bounding volumes).
pub fn export_schem(board: &PlannedBoard, path: &str) -> Result<u64, String> {
    use std::collections::{BTreeMap, HashMap};
    use std::io::Write;

    let cells = &board.tile.build.cells;
    let (lo, hi) = board.tile.build.bounds();
    let dx = (hi.0 - lo.0 + 1) as usize;
    let dy = (hi.1 - lo.1 + 1) as usize;
    let dz = (hi.2 - lo.2 + 1) as usize;
    if dx > i16::MAX as usize || dy > i16::MAX as usize || dz > i16::MAX as usize {
        return Err(format!("schematic dimensions {dx}x{dy}x{dz} exceed Sponge v2 i16 limit"));
    }

    // Build deterministic palette (`0 = minecraft:air`).
    let mut palette_map: BTreeMap<String, u32> = BTreeMap::new();
    palette_map.insert("minecraft:air".to_owned(), 0);
    let mut palette_vec: Vec<String> = vec!["minecraft:air".to_owned()];
    for state in cells.values() {
        if !palette_map.contains_key(state) {
            let id = palette_vec.len() as u32;
            palette_map.insert(state.clone(), id);
            palette_vec.push(state.clone());
        }
    }

    // Group non-air cells by `(y - lo.1, z - lo.2)` -> sorted `Vec<(x - lo.0, palette_id)>`
    // so streaming `(y, z, x)` emits long zero-air runs in O(non_air + dy*dz) time!
    let mut rows: HashMap<(usize, usize), Vec<(usize, u32)>> = HashMap::new();
    let mut extra_varint_bytes = 0usize;
    for (&(x, y, z), state) in cells {
        let id = palette_map[state];
        if id == 0 {
            continue;
        }
        if id >= 128 {
            let mut v = id;
            let mut n = 0usize;
            while v >= 0x80 {
                v >>= 7;
                n += 1;
            }
            extra_varint_bytes += n;
        }
        rows.entry(((y - lo.1) as usize, (z - lo.2) as usize))
            .or_default()
            .push(((x - lo.0) as usize, id));
    }
    for row in rows.values_mut() {
        row.sort_unstable_by_key(|&(x, _)| x);
    }

    let total_voxels = dx * dy * dz;
    let block_data_len = total_voxels + extra_varint_bytes;
    let block_data_len_i32 = i32::try_from(block_data_len)
        .map_err(|_| format!("BlockData size {block_data_len} exceeds NBT i32 limit"))?;

    // Pure-Rust streaming RFC 1952 Gzip + RFC 1951 fixed-Huffman RLE DEFLATE writer.
    struct GzipRleWriter<W: Write> {
        out: W,
        bit_buf: u64,
        bit_cnt: u32,
        crc: u32,
        isize: u32,
        run_byte: Option<u8>,
        run_len: usize,
        crc_table: [u32; 256],
    }

    impl<W: Write> GzipRleWriter<W> {
        fn new(mut out: W) -> Result<Self, String> {
            // RFC 1952 Gzip header (10 bytes)
            out.write_all(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff])
                .map_err(|e| e.to_string())?;
            let mut crc_table = [0u32; 256];
            for (i, slot) in crc_table.iter_mut().enumerate() {
                let mut c = i as u32;
                for _ in 0..8 {
                    c = if (c & 1) != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
                *slot = c;
            }
            let mut w = Self {
                out,
                bit_buf: 0,
                bit_cnt: 0,
                crc: 0xFFFF_FFFF,
                isize: 0,
                run_byte: None,
                run_len: 0,
                crc_table,
            };
            // DEFLATE block header: BFINAL=1 (1 bit), BTYPE=01 fixed Huffman (2 bits)
            w.put_bits(0b011, 3)?;
            Ok(w)
        }

        #[inline]
        fn put_bits(&mut self, bits: u32, n: u32) -> Result<(), String> {
            self.bit_buf |= u64::from(bits) << self.bit_cnt;
            self.bit_cnt += n;
            while self.bit_cnt >= 8 {
                let b = (self.bit_buf & 0xFF) as u8;
                self.out.write_all(&[b]).map_err(|e| e.to_string())?;
                self.bit_buf >>= 8;
                self.bit_cnt -= 8;
            }
            Ok(())
        }

        #[inline]
        fn put_huff(&mut self, code_msb: u32, len: u32) -> Result<(), String> {
            let rev = code_msb.reverse_bits() >> (32 - len);
            self.put_bits(rev, len)
        }

        #[inline]
        fn emit_lit(&mut self, b: u8) -> Result<(), String> {
            let sym = u32::from(b);
            if sym <= 143 {
                self.put_huff(0x30 + sym, 8)
            } else {
                self.put_huff(0x190 + (sym - 144), 9)
            }
        }

        fn emit_len_dist1(&mut self, len: usize) -> Result<(), String> {
            // RFC 1951 length code table (3..=258) + distance 1 (code 0, 5 bits `00000`).
            const BASE: [(usize, u32, u32); 29] = [
                (3, 257, 0), (4, 258, 0), (5, 259, 0), (6, 260, 0),
                (7, 261, 0), (8, 262, 0), (9, 263, 0), (10, 264, 0),
                (11, 265, 1), (13, 266, 1), (15, 267, 1), (17, 268, 1),
                (19, 269, 2), (23, 270, 2), (27, 271, 2), (31, 272, 2),
                (35, 273, 3), (43, 274, 3), (51, 275, 3), (59, 276, 3),
                (67, 277, 4), (83, 278, 4), (99, 279, 4), (115, 280, 4),
                (131, 281, 5), (163, 282, 5), (195, 283, 5), (227, 284, 5),
                (258, 285, 0),
            ];
            let mut idx = 0;
            while idx + 1 < BASE.len() && BASE[idx + 1].0 <= len {
                idx += 1;
            }
            let (base, sym, extra_bits) = BASE[idx];
            if sym <= 279 {
                self.put_huff(sym - 256, 7)?;
            } else {
                self.put_huff(0xC0 + (sym - 280), 8)?;
            }
            if extra_bits > 0 {
                self.put_bits((len - base) as u32, extra_bits)?;
            }
            // Distance 1 -> code 0 (5 zero bits, 0 extra bits)
            self.put_bits(0, 5)
        }

        fn flush_run(&mut self) -> Result<(), String> {
            let Some(b) = self.run_byte.take() else {
                return Ok(());
            };
            let mut rem = self.run_len;
            self.run_len = 0;
            if rem == 0 {
                return Ok(());
            }
            self.emit_lit(b)?;
            rem -= 1;
            while rem >= 3 {
                let chunk = rem.min(258);
                self.emit_len_dist1(chunk)?;
                rem -= chunk;
            }
            while rem > 0 {
                self.emit_lit(b)?;
                rem -= 1;
            }
            Ok(())
        }

        #[inline]
        fn update_crc_byte(&mut self, b: u8) {
            let idx = ((self.crc ^ u32::from(b)) & 0xFF) as usize;
            self.crc = self.crc_table[idx] ^ (self.crc >> 8);
            self.isize = self.isize.wrapping_add(1);
        }

        fn write_bytes(&mut self, data: &[u8]) -> Result<(), String> {
            for &b in data {
                self.update_crc_byte(b);
                if self.run_byte == Some(b) {
                    self.run_len += 1;
                } else {
                    self.flush_run()?;
                    self.run_byte = Some(b);
                    self.run_len = 1;
                }
            }
            Ok(())
        }

        fn write_zeros(&mut self, count: usize) -> Result<(), String> {
            if count == 0 {
                return Ok(());
            }
            for _ in 0..count {
                self.update_crc_byte(0);
            }
            if self.run_byte == Some(0) {
                self.run_len += count;
            } else {
                self.flush_run()?;
                self.run_byte = Some(0);
                self.run_len = count;
            }
            Ok(())
        }

        fn finish(mut self) -> Result<(), String> {
            self.flush_run()?;
            // End-of-block symbol 256 (7 zero bits)
            self.put_huff(0, 7)?;
            if self.bit_cnt > 0 {
                let b = (self.bit_buf & 0xFF) as u8;
                self.out.write_all(&[b]).map_err(|e| e.to_string())?;
            }
            let crc = !self.crc;
            self.out
                .write_all(&crc.to_le_bytes())
                .map_err(|e| e.to_string())?;
            self.out
                .write_all(&self.isize.to_le_bytes())
                .map_err(|e| e.to_string())?;
            self.out.flush().map_err(|e| e.to_string())
        }
    }

    // Build NBT header into a small buffer first.
    let mut hdr = Vec::with_capacity(4096);
    let nbt_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    // Root TAG_Compound("Schematic")
    hdr.push(10);
    nbt_str(&mut hdr, "Schematic");
    // TAG_Int("Version") = 2
    hdr.push(3);
    nbt_str(&mut hdr, "Version");
    hdr.extend_from_slice(&2i32.to_be_bytes());
    // TAG_Int("DataVersion") = 3953 (MC 1.21)
    hdr.push(3);
    nbt_str(&mut hdr, "DataVersion");
    hdr.extend_from_slice(&3953i32.to_be_bytes());
    // Width, Height, Length (TAG_Short)
    for (name, val) in [("Width", dx as i16), ("Height", dy as i16), ("Length", dz as i16)] {
        hdr.push(2);
        nbt_str(&mut hdr, name);
        hdr.extend_from_slice(&val.to_be_bytes());
    }
    // Offset (TAG_Int_Array)
    hdr.push(11);
    nbt_str(&mut hdr, "Offset");
    hdr.extend_from_slice(&3i32.to_be_bytes());
    hdr.extend_from_slice(&lo.0.to_be_bytes());
    hdr.extend_from_slice(&lo.1.to_be_bytes());
    hdr.extend_from_slice(&lo.2.to_be_bytes());
    // PaletteMax (TAG_Int)
    hdr.push(3);
    nbt_str(&mut hdr, "PaletteMax");
    hdr.extend_from_slice(&(palette_vec.len() as i32).to_be_bytes());
    // Palette (TAG_Compound)
    hdr.push(10);
    nbt_str(&mut hdr, "Palette");
    for (id, state) in palette_vec.iter().enumerate() {
        hdr.push(3);
        nbt_str(&mut hdr, state);
        hdr.extend_from_slice(&(id as i32).to_be_bytes());
    }
    hdr.push(0); // End Palette
    // BlockData header (TAG_Byte_Array)
    hdr.push(7);
    nbt_str(&mut hdr, "BlockData");
    hdr.extend_from_slice(&block_data_len_i32.to_be_bytes());

    let file = std::fs::File::create(path).map_err(|e| format!("create {path}: {e}"))?;
    let mut gz = GzipRleWriter::new(std::io::BufWriter::new(file))?;
    gz.write_bytes(&hdr)?;

    // Stream BlockData in Sponge v2 `(y * length + z) * width + x` order!
    let mut vbuf = [0u8; 5];
    for y in 0..dy {
        for z in 0..dz {
            if let Some(row) = rows.get(&(y, z)) {
                let mut cur_x = 0usize;
                for &(x, id) in row {
                    if x > cur_x {
                        gz.write_zeros(x - cur_x)?;
                    }
                    let mut v = id;
                    let mut n = 0usize;
                    loop {
                        let mut byte = (v & 0x7F) as u8;
                        v >>= 7;
                        if v != 0 {
                            byte |= 0x80;
                        }
                        vbuf[n] = byte;
                        n += 1;
                        if v == 0 {
                            break;
                        }
                    }
                    gz.write_bytes(&vbuf[..n])?;
                    cur_x = x + 1;
                }
                if cur_x < dx {
                    gz.write_zeros(dx - cur_x)?;
                }
            } else {
                gz.write_zeros(dx)?;
            }
        }
    }

    // End root compound
    gz.write_bytes(&[0u8])?;
    gz.finish()?;

    let meta = std::fs::metadata(path).map_err(|e| format!("stat {path}: {e}"))?;
    Ok(meta.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fpu_board_autoplan_zero_drc() {
        let (board, _rom) = build_fpu_board(PlanObjective::Speed).expect("AutoBoardPlanner failed");
        println!("{}", board.report.summary());
        assert_eq!(
            board.drc_issues.len(),
            0,
            "expected 0 DRC violations, got {}:\n{:#?}",
            board.drc_issues.len(),
            &board.drc_issues[..board.drc_issues.len().min(10)]
        );
    }
}
