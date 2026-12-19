use super::*;

#[test]
fn kernel_boundaries_and_partial_vectors() {
    // Exercise each arithmetic operation on every pair of strengths. Each
    // result feeds a later chunk, including operands reused across boundaries.
    let mut builder = Builder {
        inputs: 2,
        ..Default::default()
    };
    let mut outputs = vec![];
    let mut expected = vec![];
    for a in 0..16usize {
        for b in 0..16usize {
            let x = builder.emit(Sub(16, 15 - a));
            let y = builder.emit(Sub(17, 15 - b));
            for op in [Max(x, y), Sub(x, y), Compare(x, y), Bool(x), Not(x)] {
                outputs.push(builder.emit(op));
            }
        }
    }
    let mut rows = vec![];
    for row in 0..35 {
        let left = row % 2 == 0;
        let right = row % 3 == 0;
        rows.extend([left, right]);
        for x in 0..16u8 {
            for y in 0..16u8 {
                let a = if left { x } else { 0 };
                let b = if right { y } else { 0 };
                expected.extend([
                    a.max(b),
                    a.saturating_sub(b),
                    if a >= b { a } else { 0 },
                    15 * u8::from(a > 0),
                    15 * u8::from(a == 0),
                ]);
            }
        }
    }
    let mut data: Vec<u8> = (0..16).collect();
    data.resize(18 + builder.ops.len(), 0);
    let plan = Circuit {
        inputs: 2,
        outputs,
        data,
        ops: builder.ops,
    };
    assert!(plan.operations() > 512);
    for mut machine in [
        Native::compile(plan.clone()).unwrap(),
        Native::compile_simd(plan).unwrap(),
    ] {
        let mut out = vec![0; expected.len()];
        for count in [35, 1, 15, 16, 17, 32] {
            let size = count * 1280;
            machine
                .evaluate_many(count, &rows[..2 * count], &mut out[..size])
                .unwrap();
            assert_eq!(out[..size], expected[..size]);
            out.fill(0);
        }
    }
}

#[test]
fn pure_digital_bitsliced_128_and_slot_compaction() {
    // Build a >1200-op pure-digital circuit crossing multiple chunk boundaries
    // with attenuated wire taps (`Sub(digital, loss)`) folded by `Bool`/`Not` + DCE.
    let inputs = 6usize;
    let mut builder = Builder {
        inputs,
        ..Default::default()
    };
    let mut ring: Vec<Id> = (0..inputs).map(|i| 16 + i).collect();
    for step in 0..1250usize {
        let a = ring[step % ring.len()];
        let b = ring[(step + 1) % ring.len()];
        let loss = (step % 14) + 1;
        let att_a = builder.emit(Sub(a, loss));
        let next = match step % 4 {
            0 => {
                let m = builder.emit(Max(att_a, b));
                builder.emit(Bool(m))
            }
            1 => {
                let m = builder.emit(Max(att_a, b));
                builder.emit(Not(m))
            }
            2 => builder.emit(Sub(a, b)),
            _ => builder.emit(Compare(a, b)),
        };
        ring.push(next);
    }
    let outputs = vec![
        0,
        15,
        16,
        ring[ring.len() - 1],
        ring[ring.len() - 2],
        ring[ring.len() - 3],
        ring[ring.len() - 4],
    ];
    let mut data: Vec<u8> = (0..16).collect();
    data.resize(16 + inputs + builder.ops.len(), 0);
    let mut plan = Circuit {
        inputs,
        outputs,
        data,
        ops: builder.ops,
    };
    plan.compact_dce();
    assert!(plan.is_pure_digital(), "folded circuit must be pure digital");

    let max_rows = 260usize;
    let mut rows = Vec::with_capacity(max_rows * inputs);
    let mut expected = Vec::with_capacity(max_rows * plan.outputs.len());
    let mut one_out = vec![0u8; plan.outputs.len()];
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..max_rows {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let row: Vec<bool> = (0..inputs).map(|b| (seed >> b) & 1 != 0).collect();
        plan.evaluate(&row, &mut one_out).unwrap();
        rows.extend_from_slice(&row);
        expected.extend_from_slice(&one_out);
    }

    for mut machine in [
        Native::compile(plan.clone()).unwrap(),
        Native::compile_simd(plan).unwrap(),
    ] {
        let mut out = vec![0u8; expected.len()];
        for count in [1, 63, 64, 65, 127, 128, 129, 260] {
            let size = count * one_out.len();
            machine
                .evaluate_many(count, &rows[..count * inputs], &mut out[..size])
                .unwrap();
            assert_eq!(out[..size], expected[..size], "mismatch at count={count}");
            out.fill(0);
        }
    }
}
