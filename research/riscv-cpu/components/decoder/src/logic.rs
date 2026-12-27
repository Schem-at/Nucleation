//! Each product is a masked equality. Identical masks and values share a
//! physical row, including the high sign-fill terms of the immediate mux.
use std::collections::BTreeMap;

pub type Pla = BTreeMap<(&'static str, u32), Vec<Product>>;
pub const NONZERO_RD: u32 = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Product {
    pub mask: u64,
    pub value: u64,
}

impl Product {
    fn op(op: u64) -> Self {
        Self {
            mask: 127,
            value: op,
        }
    }

    fn field(self, mask: u64, value: u64) -> Self {
        assert_eq!(self.mask & mask, 0);
        assert_eq!(value & !mask, 0);
        Self {
            mask: self.mask | mask,
            value: self.value | value,
        }
    }

    fn bit(self, b: u32) -> Self {
        self.field(1 << b, 1 << b)
    }
    fn f3(self, f: u64) -> Self {
        self.field(7 << 12, f << 12)
    }
    fn f7(self, f: u64) -> Self {
        self.field(127 << 25, f << 25)
    }
}

fn raw(bit: u32) -> Product {
    Product { mask: 0, value: 0 }.bit(bit)
}

pub fn decoder() -> Pla {
    let mut pla = Pla::new();
    let mut emit = |name, bit, term| pla.entry((name, bit)).or_default().push(term);
    for (name, start, width) in [
        ("rs1_addr", 15, 5),
        ("rs2_addr", 20, 5),
        ("rd_addr", 7, 5),
        ("br_op", 12, 3),
    ] {
        for i in 0..width {
            emit(name, i, raw(start + i));
        }
    }

    let lui = Product::op(0x37);
    let auipc = Product::op(0x17);
    let jal = Product::op(0x6f);
    let jalr = Product::op(0x67).f3(0);
    let branch = Product::op(0x63);
    let load = Product::op(3);
    let store = Product::op(0x23);
    let reg = Product::op(0x33);
    let imm = Product::op(0x13);
    emit("is_lui", 0, lui);
    emit("is_jal", 0, jal);
    emit("is_jalr", 0, jalr);
    emit("is_halt", 0, Product::op(0x73).field(0xffef_ff80, 0));
    for p in [auipc, jal] {
        emit("alu_src_a", 0, p);
    }
    for p in [lui, auipc, jal, jalr] {
        emit("alu_src_b", 0, p);
    }
    for p in [jal, jalr, lui] {
        emit("wb_sel", 1, p);
    }
    emit("wb_sel", 0, lui);

    // Branch funct3 = 00x or 1xx.
    for p in [branch.field(6 << 12, 0), branch.bit(14)] {
        for name in ["is_branch", "alu_src_a", "alu_src_b"] {
            emit(name, 0, p);
        }
    }

    // Both U-type instructions write, as do loads with funct3 x0x or 010.
    let upper = Product {
        mask: 0x5f,
        value: 0x17,
    };
    let mut writes = vec![upper, jal, jalr, load.field(2 << 12, 0), load.f3(2)];
    for (op, signal) in [(load, "mem_read"), (store, "mem_write")] {
        let mut valid = vec![op.field(6 << 12, 0), op.f3(2)];
        if op == load {
            valid.push(load.field(6 << 12, 4 << 12));
            for &p in &valid {
                emit("wb_sel", 0, p);
            }
            emit("mem_unsigned", 0, valid[2]);
            emit("mem_size", 0, load.field(3 << 12, 1 << 12));
        } else {
            emit("mem_size", 0, store.f3(1));
        }
        for p in valid {
            emit(signal, 0, p);
            emit("alu_src_b", 0, p);
        }
        emit("mem_size", 1, op.f3(2));
    }

    // Valid OP and OP-IMM covers. Only shifts constrain imm[11:5].
    let either = Product {
        mask: 0x5f,
        value: 0x13,
    };
    writes.extend([reg.f7(0), reg.f7(32).f3(0), either.f7(32).f3(5)]);
    for p in [
        imm.field(1 << 12, 0),
        imm.bit(13),
        imm.field(3 << 12, 1 << 12).f7(0),
    ] {
        writes.push(p);
        emit("alu_src_b", 0, p);
    }
    emit("alu_src_b", 0, imm.f3(5).f7(32));
    for p in writes {
        emit("rf_we", 0, p.bit(NONZERO_RD));
    }

    // (funct3, ALU code) for both ordinary register and immediate forms.
    let mut alu = |p, code: u32| {
        for bit in 0..4 {
            if code & (1 << bit) != 0 {
                emit("alu_op", bit, p);
            }
        }
    };
    for (f, code) in [(2, 3), (3, 4), (4, 5), (6, 8), (7, 9)] {
        alu(reg.f3(f).f7(0), code);
        alu(imm.f3(f), code);
    }
    alu(reg.f3(0).f7(32), 1);
    alu(either.f3(1).f7(0), 2);
    alu(either.f3(5).f7(0), 6);
    alu(either.f3(5).f7(32), 7);
    pla
}

pub fn immediate() -> Pla {
    let mut pla = Pla::new();
    // LOAD and OP-IMM differ only at bit 4, LUI and AUIPC at bit 5.
    let i = Product {
        mask: 0x6f,
        value: 3,
    };
    let u = Product {
        mask: 0x5f,
        value: 0x17,
    };
    let s = Product::op(0x23);
    let b = Product::op(0x63);
    let j = Product::op(0x6f);
    let sb = Product {
        mask: 0x3f,
        value: 0x23,
    };
    let jumps = Product {
        mask: 0x77,
        value: 0x67,
    };
    for n in 0..32 {
        let row = pla.entry(("imm", n)).or_default();
        let mut mux = |select: Product, source| row.push(select.bit(source));
        let high = (20 + n).min(31);
        mux(i, high);
        if n == 0 || (11..20).contains(&n) {
            mux(Product::op(0x67), high);
            if n > 0 {
                mux(j, if n == 11 { 20 } else { n });
            }
        } else {
            mux(jumps, high);
        }
        match n {
            0 => mux(s, 7),
            1..=4 => mux(sb, 7 + n),
            11 => {
                mux(s, 31);
                mux(b, 7);
            }
            _ => mux(sb, high),
        }
        if n >= 12 {
            mux(u, n);
        }
    }
    pla
}
