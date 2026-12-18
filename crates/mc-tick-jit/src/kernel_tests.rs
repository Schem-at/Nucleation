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
