//! Differential tests for the fetch/execute overlap. The instruction
//! checker covers architectural state. Also compare external transfers
//! so a wrong-path write of the previous value cannot go unnoticed.
use super::{
    check::{self, Report},
    cpu::{self, Bus, Config},
    isa::{assemble, Ins, Op},
};

fn compare(rom: &[Ins], bus: Bus, size: usize, multiplier: bool) -> Report {
    let cached = matches!(bus, Bus::Cached { .. } | Bus::Full { cache: true, .. });
    let run = |pipeline| {
        let cfg = Config {
            bus,
            size,
            multiplier,
            pipeline,
        };
        let c = cpu::build(rom, cfg);
        let mut accepted = Vec::new();
        let mut held = None;

        let r = check::run(&c, rom, cfg, |edge, s| {
            assert!(edge < 20_000, "program failed to make progress");
            if cached {
                let request = s.read("dc.bus_req").unwrap() != 0;
                if let Some(fetch) = held.take() {
                    assert!(request);
                    assert_eq!(s.read("fetch_pc").unwrap(), fetch);
                }
                if request && s.read("dc.ready").unwrap() != 0 {
                    let write = s.read("dc.bus_we").unwrap() != 0;
                    let data = if write { "dc.bus_wdata" } else { "dc.rdata" };
                    accepted.push((write, s.read("dc.bus_addr").unwrap(), s.read(data).unwrap()));
                } else if pipeline && request {
                    held = Some(s.read("fetch_pc").unwrap());
                }
            }
        });
        assert!(held.is_none());
        assert_eq!(r.edges + 1, r.instructions + r.stalls + r.bubbles);
        if cached {
            assert_eq!(accepted.len(), r.reads + r.writes + r.bypasses);
        }
        (r, accepted)
    };
    let (a, transactions) = run(false);
    let (b, piped) = run(true);
    assert_eq!(transactions, piped);
    assert_eq!(
        (a.instructions, a.stalls, a.loads, a.stores),
        (b.instructions, b.stalls, b.loads, b.stores)
    );
    assert_eq!(
        (a.reads, a.writes, a.read_hits),
        (b.reads, b.writes, b.read_hits)
    );
    assert_eq!(
        (a.bypasses, a.mul_reads, a.mul_writes),
        (b.bypasses, b.mul_reads, b.mul_writes)
    );
    assert_eq!(a.display_writes, b.display_writes);
    assert_eq!(a.transfers, b.transfers);
    assert_eq!(a.pages, b.pages);
    assert_eq!(a.pixels, b.pixels);
    assert_eq!(a.bubbles, 0);
    assert!((1..=b.instructions).contains(&b.bubbles));
    b
}

#[test]
fn dependent_loads_and_stores_only_pay_fill_and_ram_waits() {
    // 0 and 4 conflict. The final HALT is prefetched during the store.
    let rom = assemble(
        "LDI R0, 0xa5
        ST R0, 0
        LD R0, 0
        ADD R0, R0
        ST R0, 4
        LD R1, 0
        SUB R1, R0
        ST R1, 0xf0
        ST R1, 1
        HALT",
    )
    .unwrap();
    for wait in [0, 1, 3, 255] {
        let r = compare(&rom, Bus::Cached { wait }, 8, false);
        assert_eq!((r.writes, r.read_hits, r.reads), (3, 1, 1));
        assert_eq!((r.bubbles, r.stalls), (1, 4 * usize::from(wait)));
        assert_eq!(r.pixels[0], 0x5b);
    }
}

#[test]
fn flags_survive_stalls_and_redirects_preserve_link() {
    let rom = assemble(
        "LDI R0, 127
        LDI R1, 1
        ADD R0, R1
        JV neg
        HALT
        neg: MOV R2, R0
        ST R2, 4
        LD R3, 4
        JN shift
        ST R1, 0
        shift: SHL R3
        JC zero
        HALT
        zero: JZ inc
        HALT
        inc: ADD R3, R1
        JNC invoke
        HALT
        invoke: CALL double
        ST R3, 0xf0
        JMP done
        double: MOV R2, R15
        ADD R3, R3
        RET
        ST R1, 0xf0
        done: ST R2, 0xf1
        HALT",
    )
    .unwrap();
    let r = compare(&rom, Bus::Cached { wait: 5 }, 8, false);
    assert_eq!(&r.pixels[..2], &[2, 19]);
    assert_eq!(r.bubbles, 7); // fill, five forward misses and RET
}

#[test]
fn squashed_device_writes_never_reach_signed_multiplier_or_page_strobe() {
    let rom = assemble(
        "LDI R0, -3
        LDI R1, 7
        ST R0, 0xec
        CMP R1, R1
        JZ factor
        ST R1, 0xec
        factor: ST R1, 0xed
        LD R2, 0xee
        ST R2, 0xf0
        CALL high
        ST R1, 0xff
        HALT
        high: LD R3, 0xef
        ST R3, 0xf3
        RET
        ST R3, 0xff",
    )
    .unwrap();
    let r = compare(&rom, Bus::Cached { wait: 3 }, 32, true);
    assert_eq!((r.mul_writes, r.mul_reads, r.stalls), (2, 2, 0));
    assert_eq!(r.display_writes, [(0xf0, 0xeb), (0xf3, 0xff), (0xff, 7)]);
    assert_eq!(r.transfers, [(0, 0xff00_00d7), (3, 0xe000_0000)]);
    assert_eq!(r.pages.len(), 1);
}

#[test]
fn indirect_loop_crosses_last_ram_byte_into_multiplier() {
    let rom = assemble(
        "LDI R0, 0xe9
        LDI R1, 1
        LDI R2, 3
        LDI R4, 0xf0
        again: STR R0, R0
        LDR R3, R0
        STR R3, R4
        ADD R4, R1
        ADD R0, R1
        SUB R2, R1
        JNZ again
        STR R0, R0
        LDI R2, 3
        ADD R0, R1
        STR R2, R0
        ADD R0, R1
        LDR R0, R0
        STR R0, R4
        HALT",
    )
    .unwrap();
    for cache in [false, true] {
        let r = compare(&rom, Bus::Full { cache, wait: 5 }, 8, true);
        assert_eq!(&r.pixels[..4], &[0xe9, 0xea, 0xeb, 0xc4]);
        assert_eq!(r.stalls, if cache { 15 } else { 30 });
        assert_eq!(r.bubbles, 2); // fill and last backward branch
    }
}

#[test]
fn empty_fetches_halt_and_a_call_at_ff_links_to_zero() {
    for src in [
        "HALT\nST R0, 0",
        "LDI R0, 1",
        "LDI R15, 255\nRET\nST R15, 0xf0",
    ] {
        let r = compare(&assemble(src).unwrap(), Bus::Compact, 8, false);
        assert_eq!(r.stores, 0);
    }
    // The assembler rejects a jump past the program, but the CPU can
    // still receive such a ROM. Its unused addresses must decode HALT.
    let jump = [Ins {
        op: Op::Jmp,
        a: 0,
        b: 255,
    }];
    assert_eq!(compare(&jump, Bus::Compact, 8, false).instructions, 2);
    let src = format!(
        "JNZ start
        ST R1, 0xf0
        HALT
        sum: ADD R1, R2
        CMP R0, R0
        RET
        {}
        start: LDI R1, 40
        LDI R2, 2
        LDI R15, 127
        CALL sum",
        "HALT\n".repeat(246)
    );
    let rom = assemble(&src).unwrap();
    assert_eq!(rom.len(), 256);
    let r = compare(&rom, Bus::Compact, 8, false);
    assert_eq!(r.pixels[0], 42);
    assert_eq!(r.bubbles, 3);
}

#[test]
fn seeded_forward_programs_with_dependent_branches() {
    use Op::*;
    let ops = [
        Ldi, Mov, Add, Sub, Cmp, Shl, Shr, Sqr, And, Or, Xor, Not, Ld, St, Jz, Jnz, Jc, Jnc, Jn,
        Jv, Jmp,
    ];
    let addresses = [0, 4, 5, 0xeb, 0xec, 0xed, 0xee, 0xef, 0xf0, 0xf7];
    for mut seed in [1u32, 0xdecafbad, 0xa55a] {
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        let mut rom = Vec::new();
        for pc in 0..120 {
            let op = ops[next() % ops.len()];
            // Forward targets guarantee termination even with arbitrary flags.
            let b = match op {
                Jz | Jnz | Jc | Jnc | Jn | Jv | Jmp => pc + 1 + (next() % 6) as u8,
                Ldi => next() as u8,
                Ld | St => addresses[next() % addresses.len()],
                _ => (next() % 8) as u8,
            };
            rom.push(Ins {
                op,
                a: (next() % 8) as u8,
                b,
            });
        }
        rom.extend(
            [Ins {
                op: Halt,
                a: 0,
                b: 0,
            }; 6],
        );
        compare(&rom, Bus::Cached { wait: 3 }, 8, true);
    }
}
