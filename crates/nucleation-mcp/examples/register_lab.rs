//! Emit a self-contained Studio JS Exec script using the native register layout.
//! cargo run -p nucleation-mcp --example register_lab > register-lab.js
use nucleation_hdl::{
    pla::{repeater, DUST, LEVER_OFF},
    routing::{BoardRouter, GLASS},
    PipelineReg,
};
use serde_json::json;
fn main() {
    print!("{}", script());
}

fn script() -> String {
    let mut router = BoardRouter::new();
    let mut stage = PipelineReg::new(16)
        .with_stall()
        .with_flush()
        .with_matched_clock()
        .build()
        .unwrap()
        .tile()
        .unwrap();
    let (x, y, z) = stage.inputs.remove("clk").unwrap()[0];
    stage.build.cells.insert((x, y, z), DUST.into());
    stage.build.labels.insert((x, y, z), "clk_in".into());
    for (dx, name, color) in [(0, "a", "light_blue"), (8, "b", "lime")] {
        let mut cell = stage.clone();
        for (&(_, y, z), state) in &mut cell.build.cells {
            if state == "minecraft:light_gray_concrete" {
                let shade = if z < 0 {
                    "purple"
                } else if y < -1 || z >= 1 {
                    "red"
                } else {
                    color
                };
                *state = format!("minecraft:{shade}_concrete");
            } else if state == GLASS && z >= 2 {
                *state = "minecraft:red_stained_glass".to_string();
            }
        }
        router.place(name, &cell, (dx, 0, 0)).unwrap();
        router
            .on_solid((x + dx, y, z + 1), &repeater("south"))
            .unwrap();
    }
    for dx in 0..=8 {
        let p = (x + dx, y, z + 2);
        router.on_solid(p, DUST).unwrap();
        router.tile.build.labels.insert(p, "clock".into());
    }
    let clock = (x + 4, y, z + 3);
    router.on_solid(clock, LEVER_OFF).unwrap();
    let mut tile = router.into_tile();
    for (&(_, _, cell_z), state) in &mut tile.build.cells {
        if cell_z > z && state == "minecraft:light_gray_concrete" {
            *state = "minecraft:red_concrete".into();
        }
    }
    tile.inputs.insert("clock".into(), vec![clock]);
    nucleation_hdl::verify::wires::resolve_wire_shapes(&mut tile.build).unwrap();
    let cells = tile
        .build
        .cells
        .iter()
        .map(|(p, state)| json!({"pos":p,"state":state,"label":tile.build.labels.get(p)}))
        .collect::<Vec<_>>();
    let spec = json!({"name":"pipeline","cells":cells,"inputs":tile.inputs,"outputs":tile.outputs});
    format!(
        "const tile = {spec};\n{}",
        include_str!("hdl/register-lab.js")
    )
}

#[test]
#[cfg(feature = "code-js")]
fn two_stages_capture_previous_word_and_detect_late_data() {
    use nucleation_mcp::{
        code_exec::run_js_exec,
        domains::build_registry,
        session::{SessionManager, WorkspaceKind},
    };
    let s = SessionManager::new();
    s.create("test", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    let reg = build_registry();
    let result = run_js_exec(&reg, &s, "test", &script(), true, 10000, None).unwrap();
    assert_eq!(result["return"]["clockSkew"], 0);
    s.with_ws("test", |w| {
        let cells = &w.hdl.as_ref().unwrap().router.tile.build.cells;
        for (&(x, y, z), block) in cells {
            if block.contains("glass") {
                assert!(cells[&(x, y + 1, z)].starts_with("minecraft:redstone_wire"));
                assert!(
                    [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dz)| {
                        cells
                            .get(&(x + dx, y, z + dz))
                            .is_some_and(|b| b.starts_with("minecraft:redstone_wire"))
                    }),
                    "no rising wire at {x},{y},{z}"
                );
                assert!(
                    matches!(z, -3 | -2 | 4 | 5),
                    "glass outside towers at {x},{y},{z}"
                );
            }
        }
        Ok(())
    })
    .unwrap();
    let clock = |word: u16, mode: &str, launch: u32| {
        reg.invoke(
            &s,
            "test",
            "ui.simulate",
            &json!({"id":"pair","action":"pulse",
        "values":{"hi":word>>8,"lo":word&255,"mode":mode,"launch":launch}}),
            false,
        )
        .unwrap()["outputs"]
            .clone()
    };
    let first = clock(0xa55a, "load", 0);
    assert_eq!(first["a"], 0xa55a);
    assert_eq!(first["b"], 0);
    let next = clock(0x5aa5, "load", 0);
    assert_eq!(next["a"], 0x5aa5);
    assert_eq!(next["b"], 0xa55a);
    assert_eq!(next["window"], "14 → 18 gt");
    assert_eq!(next["slack"], "4 gt");
    assert_eq!(next["setup"], "12 gt");
    let stall = clock(0xffff, "stall", 0);
    assert_eq!(stall["b"], 0xa55a);
    assert_eq!(stall["a"], 0x5aa5);
    let bubble = clock(0, "bubble", 0);
    assert_eq!(bubble["a"], 0);
    assert_eq!(bubble["b"], 0x5aa5);
    assert_eq!(clock(0, "clear", 0)["b"], 0);
    assert_eq!(clock(0xffff, "load", 20)["event"], "Capture missed");
}
