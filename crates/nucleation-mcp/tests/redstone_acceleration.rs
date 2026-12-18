//! Exercise the same registry used by the standalone server and CLI transport.
#![cfg(feature = "redstone-jit")]

use nucleation_mcp::{
    domains::build_registry,
    session::{SessionManager, WorkspaceKind},
};
use serde_json::{json, Value};

#[test]
fn fast_paths_are_isolated_from_live_ticks() {
    let sessions = SessionManager::new_with_state_dir(None);
    sessions
        .create("w", WorkspaceKind::Schematic, false, None, None)
        .unwrap();
    let registry = build_registry();
    let call =
        |name: &str, args: Value| (registry.get(name).unwrap().handler)(&sessions, "w", &args);
    assert!(registry.get("sim.compile_clocked").is_some());
    assert!(registry.get("sim.run_clocked").is_some());
    call(
        "schematic.set_blocks",
        json!({"blocks":[
            {"pos":[-4,0,8],"state":"minecraft:stone"},
            {"pos":[-4,1,8],"state":"minecraft:lever[face=floor,facing=east,powered=false]"},
            {"pos":[-3,1,8],"state":"minecraft:redstone_lamp[lit=false]"}
        ]}),
    )
    .unwrap();
    call("sim.load", json!({})).unwrap();
    let plans = call("sim.wire_plans", json!({})).unwrap();
    assert_eq!(plans["enabled"], true);
    let input = json!([-4, 1, 8]);
    let lamp = json!([-3, 1, 8]);
    let probe = json!({"pos":lamp});
    let before = call("sim.read", probe.clone()).unwrap();
    let compiled = call(
        "sim.compile_settled",
        json!({"inputs":[input],"probes":[lamp]}),
    )
    .unwrap();
    let args = json!({"handle":compiled["handle"],"rows":["0","1"]});
    assert_eq!(
        call("sim.eval_settled", args.clone()).unwrap()["strengths"],
        json!(["0", "f"])
    );
    let mut cycles = json!({"pos":input,"probes":[lamp],"intervals":[10,10],"cycles":6});
    let fast = call("sim.test_cycles", cycles.clone()).unwrap();
    cycles["reuse"] = json!(false);
    let normal = call("sim.test_cycles", cycles).unwrap();
    assert_eq!(fast["samples"], normal["samples"]);
    assert_ne!(fast["samples"][0], fast["samples"][1]);
    assert!(fast["hits"].as_u64().unwrap() > 0);
    assert_eq!(before, call("sim.read", probe).unwrap());
    assert_eq!(plans, call("sim.wire_plans", json!({})).unwrap());
    call("sim.poke", json!({"pos":input})).unwrap();
    assert!(call("sim.eval_settled", args)
        .unwrap_err()
        .contains("stale handle"));
}
