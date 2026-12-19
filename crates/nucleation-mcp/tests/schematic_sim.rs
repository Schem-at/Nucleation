//! A barrel's inventory is part of the circuit. Check through the public
//! Studio operations at nonzero coordinates, including a reload.
use nucleation::UniversalSchematic;
use nucleation_mcp::{
    domains::build_registry,
    session::{SessionManager, Workspace},
};
use serde_json::json;

#[test]
fn sim_load_preserves_analog_references_and_probe_offsets() {
    let mut schematic = UniversalSchematic::new("analog".into());
    for (z, strength) in [(7, 1), (10, 2)] {
        for x in -6..=-4 {
            schematic
                .set_block_from_string(x, 2, z, "minecraft:blue_concrete")
                .unwrap();
        }
        schematic
            .set_block_from_string(
                -6,
                3,
                z,
                &format!("minecraft:barrel[facing=up,open=false]{{signal={strength}}}"),
            )
            .unwrap();
        schematic
            .set_block_from_string(
                -5,
                3,
                z,
                "minecraft:comparator[facing=west,mode=compare,powered=false]",
            )
            .unwrap();
        schematic
            .set_block_from_string(
                -4,
                3,
                z,
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
            )
            .unwrap();
    }
    let s = SessionManager::new();
    s.insert(Workspace::from_schematic("refs", schematic), false)
        .unwrap();
    let r = build_registry();
    for _ in 0..2 {
        r.invoke(&s, "refs", "sim.load", &json!({}), false).unwrap();
        for (z, want) in [(7, 1), (10, 2)] {
            let probe = r
                .invoke(&s, "refs", "sim.read", &json!({"pos":[-4,3,z]}), false)
                .unwrap();
            assert_eq!(probe["power"], want, "{probe}");
        }
    }
}

#[test]
fn generated_board_sequences_validate_before_driving_and_stop_on_samples() {
    let mut schematic = UniversalSchematic::new("clock".into());
    schematic
        .set_block_from_string(-5, 2, 7, "minecraft:stone")
        .unwrap();
    schematic
        .set_block_from_string(
            -5,
            3,
            7,
            "minecraft:lever[face=floor,facing=north,powered=false]",
        )
        .unwrap();
    let s = SessionManager::new();
    s.insert(Workspace::from_schematic("clock", schematic), false)
        .unwrap();
    let r = build_registry();
    let invoke = |name, args| r.invoke(&s, "clock", name, &args, false);
    invoke("sim.load", json!({"generated_board":true})).unwrap();
    let pin = [[-5, 3, 7]];
    let drive = json!({"pins":pin, "value":1, "ticks":2, "sample":pin, "stop_if":1});
    for bad in [
        json!({"pins":[[-5,2,7]],"value":1,"ticks":1}),
        json!({"pins":pin,"value":2,"ticks":1}),
        json!({"ticks":9999}),
    ] {
        assert!(invoke("sim.sequence", json!({"steps":[drive,bad]})).is_err());
        assert_eq!(
            invoke("sim.read_bus", json!({"pins":pin})).unwrap()["value"],
            0
        );
    }
    let res = invoke(
        "sim.sequence",
        json!({"steps":[drive,{"pins":pin,"value":0,"ticks":1}]}),
    )
    .unwrap();
    assert_eq!(res["completed"], 1);
    assert_eq!(res["passed"], true);
    assert_eq!(res["samples"][0]["value"], 1);
    let fail = invoke(
        "sim.sequence",
        json!({"steps":[{"ticks":1,"sample":pin,"expect":0},{"ticks":5}]}),
    )
    .unwrap();
    assert_eq!(fail["completed"], 1);
    assert_eq!(fail["passed"], false);
    assert_eq!(fail["failure"]["actual"], 1);
}

#[test]
fn physical_pulse_reports_per_lane_intervals_and_rejects_bad_probes() {
    let mut board = UniversalSchematic::new("pulse".into());
    board
        .set_block_from_string(0, 0, 0, "minecraft:stone")
        .unwrap();
    board
        .set_block_from_string(
            0,
            1,
            0,
            "minecraft:lever[face=floor,facing=north,powered=false]",
        )
        .unwrap();
    let s = SessionManager::new();
    s.insert(Workspace::from_schematic("pulse", board), false)
        .unwrap();
    let r = build_registry();
    let call = |name, args| r.invoke(&s, "pulse", name, &args, false);
    call("sim.load", json!({"generated_board":true})).unwrap();
    let pin = [[0, 1, 0]];
    let mut args = json!({"drives":[{"pins":pin,"value":1}],"probes":[{"name":"input","pins":pin,"rise":0,"value":1}],"width":6,"horizon":9,"vcd":true});
    let v = call("sim.pulse", args.clone()).unwrap();
    assert_eq!(v["passed"], true);
    assert_eq!(v["probes"][0]["lanes"][0]["pulses"], json!([[0, 6]]));
    assert!(v["probes"][0]["vcd"].as_str().unwrap().contains("#6\n0p0"));
    args["probes"][0]["rise"] = json!(2);
    let v = call("sim.pulse", args.clone()).unwrap();
    assert_eq!(v["passed"], false);
    assert_eq!(v["probes"][0]["shifted"], 1);
    args["probes"][0]["pins"] = json!([[0, 0, 0]]);
    assert!(call("sim.pulse", args).is_err());
    assert_eq!(
        call("sim.read_bus", json!({"pins":pin})).unwrap()["value"],
        0
    );
}

#[test]
fn pulse_tracks_mul32_input_and_output_on_the_same_launch() {
    use nucleation_hdl::FoldedMul32;
    let tile = FoldedMul32::new().synchronized().unwrap().tile().unwrap();
    let mut board = UniversalSchematic::new("wave".into());
    for (&(x, y, z), state) in &tile.build.cells {
        board.set_block_from_string(x, y, z, state).unwrap();
    }
    let sessions = SessionManager::new();
    sessions
        .insert(Workspace::from_schematic("wave", board), false)
        .unwrap();
    let reg = build_registry();
    let call = |name, args| reg.invoke(&sessions, "wave", name, &args, false).unwrap();
    call(
        "sim.load",
        json!({"generated_board":true,"settle_ticks":500}),
    );
    let result = call(
        "sim.pulse",
        json!({
            "drives":[{"pins":tile.inputs["a"],"value":3},{"pins":tile.inputs["b"],"value":7},{"pins":tile.inputs["en"],"value":1}],
            "probes":[{"name":"launch","pins":tile.inputs["a"],"rise":0,"value":3},{"name":"product","pins":tile.outputs["y"],"rise":150,"value":21}],
            "width":6,"horizon":180,"warmup":180
        }),
    );
    assert_eq!(result["passed"], true, "{result}");
    assert_eq!(result["probes"][1]["window"], json!([150, 150]));
    assert_eq!(
        result["probes"][1]["lanes"][4]["pulses"],
        json!([[150, 156]])
    );
}
