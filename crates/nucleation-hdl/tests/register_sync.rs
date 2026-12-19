//! Test physical capture windows one game tick at a time.
#![cfg(feature = "mc-tick")]
use nucleation_hdl::{routing::check_crosstalk, verify::simulate, PipelineReg};

#[test]
fn matched_windows() {
    for width in 1..=64 {
        let t = PipelineReg::new(width)
            .with_matched_clock()
            .with_stall()
            .with_flush()
            .build()
            .unwrap()
            .tile()
            .unwrap();
        let issues = check_crosstalk(&t);
        assert!(issues.is_empty(), "{width} {:?}", issues.first());
        let mut sim = simulate(&t.build, 200).unwrap();
        let (x, y, z) = t.inputs["clk"][0];
        for edge in [true, false] {
            for &(a, b, c) in &t.inputs["d"] {
                sim.use_block(a, b, c);
            }
            sim.run_gt(12);
            sim.use_block(x, y, z);
            let mut opened = Vec::new();
            let mut capture = Vec::new();
            for tick in 1..=50 {
                sim.run_gt(1);
                let q: Vec<_> = (0..width)
                    .filter(|i| sim.on(3, 2 * (*i as i32), 0) == edge)
                    .collect();
                let u: Vec<_> = (0..width)
                    .filter(|i| sim.block(2, 2 * (*i as i32), 0).contains("locked=false"))
                    .collect();
                assert!(
                    u.is_empty() || u.len() == width,
                    "width={width}, t={tick} partial unlock {u:?}"
                );
                assert!(
                    q.is_empty() || q.len() == width,
                    "width={width}, t={tick} partial Q {q:?}"
                );
                if !u.is_empty() {
                    opened.push(tick);
                }
                if !q.is_empty() {
                    capture.push(tick);
                }
            }
            assert_eq!(opened.len(), 4);
            assert_eq!(opened, (opened[0]..opened[0] + 4).collect::<Vec<_>>());
            assert_eq!(capture, (opened[0] + 2..=50).collect::<Vec<_>>());
            sim.use_block(x, y, z);
            sim.run_gt(20);
        }
    }
}

#[test]
fn matched_stall_precedes_flush_and_data_holds() {
    for width in [8, 16, 32, 64] {
        let t = PipelineReg::new(width)
            .with_matched_clock()
            .with_flush()
            .with_stall()
            .build()
            .unwrap()
            .tile()
            .unwrap();
        let mut sim = simulate(&t.build, 200).unwrap();
        for (data, stall, flush, expected) in [
            (true, false, false, true),
            (false, true, true, true),
            (true, false, true, false),
            (true, false, false, true),
        ] {
            for (key, v) in [("d", data), ("stall", stall), ("flush", flush)] {
                for &(x, y, z) in &t.inputs[key] {
                    if sim.powered(x, y, z) != Some(v) {
                        sim.use_block(x, y, z);
                    }
                }
            }
            sim.run_gt(48);
            let (x, y, z) = t.inputs["clk"][0];
            sim.use_block(x, y, z);
            sim.run_gt(12);
            sim.use_block(x, y, z);
            sim.run_gt(36);
            for &(x, y, z) in &t.outputs["q"] {
                assert_eq!(
                    sim.on(x, y, z),
                    expected,
                    "width {width} stall {stall} flush {flush}"
                );
            }
        }
    }
}
