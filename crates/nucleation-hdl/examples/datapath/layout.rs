//! Relative pin order and repeated signal groups for the planner.
use nucleation_hdl::{LaneLayout, PortLayout};

pub fn lanes(width: usize) -> LaneLayout {
    let word = |name: &str| (0..width).map(|i| format!("{name}[{i}]")).collect();
    // The planner derives each region from connections across the three
    // interface words. No internal signal or physical location is listed.
    LaneLayout::infer(word("out"), ["read_a", "read_b", "wb"].map(word).into())
}

pub fn panel(width: usize, switches: bool) -> PortLayout {
    let mut layout = PortLayout::from([
        ("clk".into(), (1, (width / 2) as i32)),
        ("emit".into(), (2, 0)),
        ("halted".into(), (2, 1)),
    ]);
    for i in 0..width {
        layout.insert(format!("out[{i}]"), (3, i as i32));
    }
    for i in 0..3 {
        layout.insert(format!("pc{i}"), (1, i));
    }
    if switches {
        for i in 0..64 {
            layout.insert(format!("sw{i}"), (-8 + i / 8, i % 8));
        }
    }
    layout
}
