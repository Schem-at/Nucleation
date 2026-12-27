//! Slimestone end to end: every `slime.*` operation, the skill's recipes and the Studio panel,
//! all through the MCP server.

mod common;

#[cfg(feature = "render")]
use common::TempDir;
use common::{request, tool};
use nucleation_mcp::{protocol::ExposureMode, McpServer, ServerConfig};
use serde_json::{json, Value};

const FACINGS: [(&str, &str, [i64; 3]); 6] = [
    ("east", "west", [1, 0, 0]),
    ("west", "east", [-1, 0, 0]),
    ("south", "north", [0, 0, 1]),
    ("north", "south", [0, 0, -1]),
    ("up", "down", [0, 1, 0]),
    ("down", "up", [0, -1, 0]),
];

/// `<O >S S S` over `S S <S >O`, the engine the other tests break and repair.
const ENGINE: [&str; 2] = ["<O >S S S", "S S <S >O"];

async fn server() -> McpServer {
    let s = McpServer::new(ServerConfig::default());
    tool(&s, "workspace", json!({"action":"create","id":"w","kind":"schematic"})).await.unwrap();
    s
}

async fn run(s: &McpServer, op: &str, args: Value) -> Result<Value, String> {
    tool(s, "run", json!({"workspace":"w","op":op,"args":args})).await
}

async fn ok(s: &McpServer, op: &str, args: Value) -> Value {
    run(s, op, args.clone()).await.unwrap_or_else(|e| panic!("{op} {args}: {e}"))
}

async fn js(s: &McpServer, code: &str) -> Value {
    let out = tool(s, "exec", json!({"workspace":"w","code":code})).await.unwrap_or_else(|e| panic!("{e}"));
    out["return"].clone()
}

async fn clear(s: &McpServer) {
    ok(s, "slime.from_layers", json!({"layers":["."],"clear":true})).await;
}

fn shifted(p: &Value, dir: [i64; 3], by: i64) -> Value {
    json!((0..3).map(|i| p[i].as_i64().unwrap() + dir[i] * by).collect::<Vec<_>>())
}

fn at(pos: [i32; 3]) -> Value {
    json!({"trigger":{"kind":"update","pos":pos}})
}

#[tokio::test]
async fn author_preview_fly_jam_diagnose_fix_and_fly_again() {
    let s = server().await;
    let made = ok(&s, "slime.from_layers", json!({"layers":[ENGINE],"require_movable":true})).await;
    assert_eq!((&made["placed"], &made["blocked"]), (&json!(8), &json!(0)));

    let loads = ok(&s, "slime.push_preview", json!({})).await;
    assert_eq!((&loads["total"], &loads["max_load"]), (&json!(2), &json!(4)));
    for p in loads["pistons"].as_array().unwrap() {
        for stroke in ["push", "pull"] {
            assert_eq!((&p[stroke]["load"], &p[stroke]["headroom"]), (&json!(4), &json!(8)), "{p}");
        }
    }

    // One block every 10 gt, as measured on the vanilla engine in mc-tick's corpus.
    let clean = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!((&clean["verdict"], &clean["clean"]), (&json!("flying"), &json!(true)), "{clean}");
    assert_eq!((&clean["period"], &clean["per_cycle"]), (&json!(10), &json!([1, 0, 0])));
    assert_eq!((&clean["velocity"], &clean["direction"]), (&json!(2.0), &json!("east")));
    assert_eq!((&clean["displacement"], &clean["left_behind"]), (&json!([20, 0, 0]), &json!([])));
    assert_eq!(clean["jams"], json!([]));

    // Obsidian five cells ahead of the front observer.
    ok(&s, "slime.from_layers", json!({"layers":["#"],"origin":[8,0,1]})).await;
    let jammed = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!((&jammed["verdict"], &jammed["displacement"]), (&json!("stalled"), &json!([4, 0, 0])));
    let jam = &jammed["jams"][0];
    assert_eq!((&jam["pos"], &jam["blocker_pos"]), (&json!([5, 0, 0]), &json!([8, 0, 1])), "{jam}");

    let why = ok(&s, "slime.diagnose", at([-1, 0, 0])).await;
    assert_eq!((&why["healthy"], &why["cause"]), (&json!(false), &json!("immovable_anchor")), "{why}");
    assert_eq!((&why["tick"], &why["failure"]), (&jam["tick"], jam));
    assert!(why["explain"].as_str().unwrap().contains("obsidian at [8, 0, 1]"), "{why}");

    // Clear the cell the diagnosis names.
    let cell = why["failure"]["blocker_pos"].clone();
    ok(&s, "slime.from_layers", json!({"layers":["."],"origin":cell})).await;
    let fixed = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!(fixed, clean);
    assert_eq!(ok(&s, "slime.diagnose", at([-1, 0, 0])).await["healthy"], true);
}

/// `sim.step` used to index past its behaviour table once a moving machine updated a block the
/// simulation was not loaded with, such as the stone that launches it. The default load, which
/// fires every observer, got there within a few ticks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_machine_survives_blocks_it_was_not_loaded_with() {
    let mut flights = Vec::new();
    for (facing, ..) in FACINGS {
        flights.push(tokio::spawn(async move {
            for module in ["one_way_engine", "two_way_engine", "dual_lane_engine"] {
                for before in [0, 1, 20] {
                    let s = server().await;
                    let m = ok(&s, "slime.place_module", json!({"module":module,"facing":facing})).await;
                    ok(&s, "sim.load", json!({"settle_ticks":0})).await;
                    ok(&s, "sim.step", json!({"ticks":before})).await;
                    for t in [&m["trigger"], &m["then"][0]].into_iter().filter(|t| !t.is_null()) {
                        ok(&s, "sim.poke", json!({"pos":t["pos"],"action":"set_block","state":"stone"})).await;
                    }
                    ok(&s, "sim.step", json!({"ticks":300})).await;
                }
            }
        }));
    }
    for f in flights {
        f.await.unwrap();
    }
}

/// Flying machines leave the box they were built in, and the world grows with them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_cruiser_flies_over_64_blocks_out_of_its_build_box() {
    let mut flights = Vec::new();
    for (facing, _, dir) in FACINGS {
        for state in ["stone", "minecraft:obsidian", "piston[facing=up]"] {
            flights.push(tokio::spawn(async move {
                let (s, label) = (server().await, format!("{facing} {state}"));
                let m = ok(&s, "slime.place_module", json!({"module":"dual_lane_engine","facing":facing,"origin":[-17,60,33]})).await;
                ok(&s, "sim.load", json!({"settle_ticks":0,"settle":"quiet"})).await;
                for t in [&m["trigger"], &m["then"][0]] {
                    ok(&s, "sim.poke", json!({"pos":t["pos"],"action":"set_block","state":state})).await;
                }
                for _ in 0..7 {
                    ok(&s, "sim.step", json!({"ticks":100})).await;
                }
                // Every block of it arrived, 70 blocks on.
                let beyond = |corner: &Value, by: i64| shifted(&shifted(corner, dir, 70), [1; 3], by);
                let there = json!({"live":true,"min":beyond(&m["min"], -1),"max":beyond(&m["max"], 1)});
                let seen = ok(&s, "slime.inspect", there).await;
                assert!(seen["blocks"].as_u64() >= m["placed"].as_u64(), "{label}: {seen}");
                let all = ok(&s, "slime.inspect", json!({"live":true})).await;
                assert_eq!(all["blocks"].as_u64(), Some(seen["blocks"].as_u64().unwrap() + 2), "{label}: {all}");
            }));
        }
    }
    for f in flights {
        f.await.unwrap();
    }
}

#[tokio::test]
async fn a_block_new_to_the_live_simulation_behaves_like_one_it_was_loaded_with() {
    let s = server().await;
    ok(&s, "schematic.set_blocks", json!({"blocks":[{"pos":[0,0,0],"state":"stone"}]})).await;
    ok(&s, "sim.load", json!({})).await;
    let set = |pos: [i32; 3], state: &str| json!({"pos":pos,"action":"set_block","state":state});
    ok(&s, "sim.poke", set([1, 0, 0], "sticky_piston[facing=east]")).await;
    ok(&s, "sim.poke", set([2, 0, 0], "slime_block")).await;
    ok(&s, "sim.poke", set([1, 1, 0], "redstone_block")).await;
    ok(&s, "sim.step", json!({"ticks":10})).await;
    let read = |x: i32| json!({"pos":[x,0,0]});
    assert!(ok(&s, "sim.read", read(1)).await["state"].as_str().unwrap().contains("extended=true"));
    assert!(ok(&s, "sim.read", read(3)).await["state"].as_str().unwrap().contains("slime_block"));
    for bad in ["no_such_block", "piston[facing=sideways]", ""] {
        assert!(run(&s, "sim.poke", set([0, 5, 0], bad)).await.is_err(), "{bad}");
    }
    ok(&s, "sim.step", json!({"ticks":10})).await;
    assert!(run(&s, "sim.load", json!({"settle":"sideways"})).await.unwrap_err().contains("quiet"));
}

#[tokio::test]
async fn diagnose_names_every_kind_of_failure() {
    let s = server().await;
    let causes = [
        // A nine-block mast on the front half.
        (json!([[ENGINE[0], ENGINE[1]], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"]]), "push_limit", json!(2)),
        // The front observer is missing, so nothing powers the second piston.
        (json!([["<O >S S S", "S S <S ."]]), "observer_order", json!(3)),
        // Honey does not conduct, and here the pulse has to pass through it.
        (json!([["<O H <S .", ". >S H >O"]]), "not_triggered", Value::Null),
    ];
    for (layers, cause, tick) in causes {
        ok(&s, "slime.from_layers", json!({"layers":layers,"clear":true})).await;
        let d = ok(&s, "slime.diagnose", at([-1, 0, 0])).await;
        assert_eq!((&d["cause"], &d["tick"], &d["healthy"]), (&json!(cause), &tick, &json!(false)), "{d}");
        assert!(!d["fixes"].as_array().unwrap().is_empty() && d["explain"].is_string());
    }

    // Two lanes with a mast each: one structure of 17 in slime, two of 8 with honey beside it.
    let lanes = |b: &str| {
        let engine = json!(["S S <S >O", "<O >S S S", format!("<O >S {b} {b}"), format!("{b} {b} <S >O")]);
        let mast = json!([". . . .", ". . S .", format!(". . {b} .")]);
        json!({"layers":[engine, mast, mast, mast, mast],"clear":true})
    };
    let both = json!({"trigger":{"pos":[-1,0,1]},"then":[{"pos":[-1,0,2]}]});
    ok(&s, "slime.from_layers", lanes("S")).await;
    let d = ok(&s, "slime.diagnose", both.clone()).await;
    assert_eq!((&d["cause"], &d["failure"]["load"]), (&json!("cross_adhesion"), &json!(17)), "{d}");
    assert!(d["fixes"][0].as_str().unwrap().contains("honey_block"), "{d}");
    let blocked = ok(&s, "slime.push_preview", json!({"pos":[1,0,1]})).await;
    assert_eq!(blocked["pistons"][0]["push"]["blocker"]["cause"], "cross_adhesion");
    // The optimizer finds the same way out and leaves the build alone.
    let built = ok(&s, "slime.inspect", json!({})).await;
    let better = ok(&s, "slime.optimize_adhesion", both.clone()).await;
    assert_eq!((&better["before"]["max_load"], &better["after"]["max_load"]), (&json!(17), &json!(8)), "{better}");
    assert_eq!((&better["before"]["verdict"], &better["after"]["verdict"]), (&json!("stalled"), &json!("flying")));
    assert_eq!(ok(&s, "slime.inspect", json!({})).await, built);
    ok(&s, "slime.from_layers", json!({"ir":better["ir"]})).await;
    assert_eq!(ok(&s, "slime.push_preview", json!({})).await["max_load"], 8);
    assert_eq!(ok(&s, "slime.test_flight", both.clone()).await["clean"], true);
    // So does alternating the lanes by hand, and then there is nothing left to gain.
    ok(&s, "slime.from_layers", lanes("H")).await;
    assert_eq!(ok(&s, "slime.test_flight", both.clone()).await["verdict"], "flying");
    let done = ok(&s, "slime.optimize_adhesion", both).await;
    assert_eq!((&done["changes"], &done["ir"]), (&json!([]), &Value::Null), "{done}");
}

/// Rows of slime lanes that stick together, up to a cruiser of eight.
#[tokio::test]
async fn the_optimizer_alternates_any_number_of_lanes() {
    let s = server().await;
    for (lanes, mast) in [(2, 0), (3, 8), (5, 4), (8, 2)] {
        clear(&s).await;
        let mut triggers = Vec::new();
        for z in 0..lanes {
            let m = json!({"module":"two_way_engine","origin":[0,0,z],"force":true});
            triggers.push(ok(&s, "slime.place_module", m).await["trigger"].clone());
        }
        if mast > 0 {
            ok(&s, "schematic.fill", json!({"min":[3,2,0],"max":[3,1 + mast,lanes - 1],"state":"slime_block"})).await;
        }
        let args = json!({"trigger":triggers[0],"then":triggers[1..]});
        let label = format!("{lanes} lanes");
        if lanes > 3 {
            // The middle lane is stuck on both sides.
            let p = ok(&s, "slime.push_preview", json!({"pos":[1,1,lanes / 2]})).await;
            assert_eq!(p["pistons"][0]["push"]["blocker"]["cause"], "cross_adhesion", "{label}: {p}");
        }
        let better = ok(&s, "slime.optimize_adhesion", args.clone()).await;
        assert_eq!(better["after"]["max_load"], 4 + mast, "{label}: {better}");
        ok(&s, "slime.from_layers", json!({"ir":better["ir"]})).await;
        let f = ok(&s, "slime.test_flight", args).await;
        assert_eq!((&f["clean"], &f["displacement"]), (&json!(true), &json!([20, 0, 0])), "{label}: {f}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_module_flies_in_every_facing_with_slime_and_honey() {
    const MODULES: [&str; 7] = [
        "one_way_engine", "two_way_engine", "dual_lane_engine", "elevator", "docking_station", "observer_starter", "payload_extension",
    ];
    let mut jobs = Vec::new();
    for sticky in ["slime", "honey"] {
        for (facing, back, dir) in FACINGS {
            jobs.push(tokio::spawn(async move {
                let s = server().await;
                for module in MODULES {
                    let args = json!({"module":module,"facing":facing,"sticky":sticky,"origin":[3,60,-4],"distance":6});
                    let label = format!("{module} {facing} {sticky}");
                    clear(&s).await;
                    let m = ok(&s, "slime.place_module", args).await;
                    assert_eq!(m["blocked"], 0, "{label}: {m}");
                    let then = m["then"].as_array().cloned().unwrap_or_default();
                    let f = ok(&s, "slime.test_flight", json!({"ticks":120,"trigger":m["trigger"],"then":then})).await;
                    let reverse = m["reverse"].as_array();
                    if module == "docking_station" {
                        // It stops at the far dock with everything on board, and comes back.
                        assert_eq!((&f["verdict"], &f["left_behind"]), (&json!("stalled"), &json!([])), "{label}: {f}");
                        assert_eq!(f["displacement"], shifted(&json!([0, 0, 0]), dir, 6), "{label}");
                        let mut recall = reverse.unwrap()[0].clone();
                        recall["tick"] = json!(90);
                        let round = ok(&s, "slime.test_flight", json!({"ticks":220,"trigger":m["trigger"],"then":[recall]})).await;
                        assert_eq!((&round["verdict"], &round["displacement"]), (&json!("returning"), &json!([0, 0, 0])), "{label}: {round}");
                        continue;
                    }
                    assert_eq!((&f["clean"], &f["direction"]), (&json!(true), &json!(facing)), "{label}: {f}");
                    assert_eq!(f["period"], 10, "{label}");
                    let Some(reverse) = reverse else { continue };
                    let f = ok(&s, "slime.test_flight", json!({"ticks":120,"trigger":reverse[0],"then":reverse[1..]})).await;
                    assert_eq!((&f["clean"], &f["direction"]), (&json!(true), &json!(back)), "{label} back: {f}");
                }
            }));
        }
    }
    for j in jobs {
        j.await.unwrap();
    }
}

#[tokio::test]
async fn placement_refuses_overlap_and_overload() {
    let s = server().await;
    ok(&s, "slime.place_module", json!({"module":"two_way_engine"})).await;
    let before = ok(&s, "slime.inspect", json!({})).await;
    let e = run(&s, "slime.place_module", json!({"module":"two_way_engine","origin":[2,0,0]})).await.unwrap_err();
    assert!(e.contains("overwrite"), "{e}");

    // The front half would stick to this mast and weigh 14.
    ok(&s, "schematic.fill", json!({"min":[22,2,0],"max":[23,6,0],"state":"slime_block"})).await;
    let heavy = json!({"module":"two_way_engine","origin":[20,0,0]});
    let e = run(&s, "slime.place_module", heavy.clone()).await.unwrap_err();
    assert!(e.contains("over the limit of 12") && e.contains("nothing was placed"), "{e}");
    let after = ok(&s, "slime.inspect", json!({"min":[-5,0,-5],"max":[30,1,5]})).await;
    assert_eq!(after["layers"], before["layers"]);
    let mut forced = heavy;
    forced["force"] = json!(true);
    assert!(ok(&s, "slime.place_module", forced).await["blocked"].as_u64() > Some(0));
}

#[tokio::test]
async fn drawings_round_trip_in_every_view() {
    let s = server().await;
    clear(&s).await;
    ok(&s, "slime.place_module", json!({"module":"dual_lane_engine","facing":"up","origin":[-7,-3,5]})).await;
    ok(&s, "slime.place_module", json!({"module":"docking_station","origin":[1,2,4]})).await;
    ok(&s, "schematic.set_blocks", json!({"blocks":[
        {"pos":[-3,0,4],"state":"minecraft:note_block[instrument=harp,note=7,powered=false]"},
        {"pos":[-3,1,4],"state":"minecraft:lever[face=floor,facing=east,powered=true]"},
    ]})).await;
    let region = json!({"min":[-20,-20,-20],"max":[20,20,20],"limit":500});
    let blocks = ok(&s, "schematic.query_box", region.clone()).await["blocks"].clone();
    for view in ["top", "front", "side"] {
        let d = ok(&s, "slime.inspect", json!({"view":view})).await;
        assert_eq!(d["blocks"], 28);
        let layers = json!({"origin":d["origin"],"view":view,"layers":d["layers"],"legend":d["legend"]});
        for args in [layers, json!({"ir":d["text"]})] {
            clear(&s).await;
            ok(&s, "slime.from_layers", args).await;
            assert_eq!(ok(&s, "schematic.query_box", region.clone()).await["blocks"], blocks, "{view}: {d}");
        }
    }
    // Rows may also be one string and may end early, and `_` leaves a cell alone.
    let r = ok(&s, "slime.from_layers", json!({"layers":["S _ H\n. G"],"origin":[50,0,0]})).await;
    assert_eq!((&r["placed"], &r["kept"], &r["air"]), (&json!(3), &json!(1), &json!(1)));
}

#[tokio::test]
async fn a_bad_drawing_changes_nothing() {
    let s = server().await;
    ok(&s, "slime.from_layers", json!({"layers":[ENGINE]})).await;
    let before = ok(&s, "slime.inspect", json!({})).await;
    for (args, needle) in [
        (json!({"layers":[["S S","S Q"]]}), "layer 0 row 1 column 1: unknown token \"Q\""),
        (json!({"layers":["S"],"legend":{"S":"stone"}}), "cannot be a token of your own"),
        (json!({"ir":"slime/1 top @0,0,0 1x1x1\ny=0\nQ"}), "Q"),
        (json!({"ir":"slime/9 top @0,0,0 1x1x1\ny=0\nS"}), "Nothing was placed"),
        (json!({"ir":"slime/1 top @0,0,0 1x1x1\ny=0\nS","origin":[1,1,1]}), "pass it alone"),
        (json!({"layers":["a"],"legend":{"a":"minecraft:no_such_block"}}), "unknown block"),
        (json!({"layers":["a"],"legend":{"a":"slime_block[colour=red]"}}), "no property"),
        (json!({"layers":["a"],"legend":{"a":"piston[facing=sideways]"}}), "must be one of"),
        (json!({"layers":["S >S #"],"origin":[0,5,0],"clear":true,"require_movable":true}), "obsidian"),
        (json!({"layers":[]}), "no cells"),
        (json!({"layers":["S"],"view":"w"}), "view"),
        (json!({"layers":["S"],"axis":"y"}), "`axis` is now `view`"),
        (json!({"layers":["S S"],"origin":[i32::MAX,0,0]}), "within +"),
    ] {
        let e = run(&s, "slime.from_layers", args.clone()).await.unwrap_err();
        assert!(e.contains(needle), "{args}: {e}");
        assert_eq!(ok(&s, "slime.inspect", json!({})).await, before, "{args}");
    }
    for (op, args, needle) in [
        ("slime.push_preview", json!({"pos":[0,0,0]}), "no piston at"),
        ("slime.push_preview", json!({"live":true}), "sim.load"),
        ("slime.place_module", json!({"module":"rocket"}), "two_way_engine"),
        ("slime.test_flight", json!({"trigger":{"kind":"use","pos":[0,3,0]}}), "nothing to use"),
        ("slime.test_flight", json!({"trigger":{"pos":[0,0,0]}}), "choose an air cell"),
        ("slime.test_flight", json!({"trigger":{"pos":[1000000,0,0]}}), "blocks from the machine"),
        ("slime.test_flight", json!({"ticks":0}), "1..5000"),
        ("slime.test_flight", json!({"min":[0,0,0]}), "both"),
        ("slime.render_flight", json!({}), "path"),
    ] {
        let e = run(&s, op, args.clone()).await.unwrap_err();
        assert!(e.contains(needle), "{op} {args}: {e}");
    }
}

#[tokio::test]
async fn analysis_leaves_the_workspace_and_its_simulation_alone() {
    let s = server().await;
    ok(&s, "slime.from_layers", json!({"layers":[ENGINE]})).await;
    ok(&s, "sim.load", json!({"settle_ticks":0})).await;
    ok(&s, "sim.step", json!({"ticks":2})).await;
    let live = ok(&s, "slime.inspect", json!({"live":true})).await;
    let built = ok(&s, "slime.inspect", json!({})).await;
    assert_ne!(live["layers"], built["layers"], "pasting fires both observers");
    // Without a trigger it finds one by itself.
    let f = ok(&s, "slime.test_flight", json!({})).await;
    assert_eq!((&f["verdict"], &f["triggers_tried"]), (&json!("flying"), &json!(1)), "{f}");
    ok(&s, "slime.diagnose", json!({})).await;
    ok(&s, "slime.push_preview", json!({"live":true})).await;
    assert_eq!(ok(&s, "slime.inspect", json!({"live":true})).await, live);
    assert_eq!(ok(&s, "slime.inspect", json!({})).await, built);
    assert_eq!(ok(&s, "sim.step", json!({"ticks":1})).await["tick"], 3);
}

#[tokio::test]
async fn split_and_oscillating_machines_are_told_apart() {
    let s = server().await;
    // Slime on top of plain cargo holds the cargo, but nothing holds the slime.
    ok(&s, "slime.from_layers", json!({"layers":[ENGINE, [". . . C"], [". . . S"]]})).await;
    let f = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!((&f["verdict"], &f["displacement"]), (&json!("split_or_sheared"), &json!([20, 0, 0])), "{f}");
    let left = json!([{"start":[3,2,0],"end":[3,2,0],"block":"minecraft:slime_block"}]);
    assert_eq!(f["left_behind"], left);
    let d = ok(&s, "slime.diagnose", at([-1, 0, 0])).await;
    assert_eq!((&d["cause"], &d["tick"], &d["left_behind"]), (&json!("not_attached"), &json!(2), &left), "{d}");
    // One lane tears a block out of the other when only it is triggered.
    let lanes = json!([["<O S <S .", ". >S S >O", ". >S H >O", "<O H <S ."]]);
    ok(&s, "slime.from_layers", json!({"layers":lanes,"clear":true})).await;
    let f = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!((&f["verdict"], &f["left_behind"].as_array().unwrap().len()), (&json!("split_or_sheared"), &5), "{f}");
    assert_eq!(ok(&s, "slime.diagnose", at([-1, 0, 0])).await["cause"], "not_attached");
    // A redstone clock moves the block out and back forever.
    ok(&s, "slime.from_layers", json!({"clear":true,"layers":[[">O <O >S S ."]]})).await;
    let clock = ok(&s, "slime.test_flight", json!({"settle":"placement","trigger":{"kind":"none"}})).await;
    assert_eq!((&clock["verdict"], &clock["displacement"]), (&json!("oscillating"), &json!([0, 0, 0])), "{clock}");
}

#[cfg(feature = "render")]
#[tokio::test]
async fn a_flight_can_be_filmed() {
    let (s, tmp) = (server().await, TempDir::new("slimestone"));
    let m = ok(&s, "slime.place_module", json!({"module":"one_way_engine"})).await;
    let before = ok(&s, "slime.inspect", json!({})).await;
    let film = |name: &str, more: Value| {
        let mut args = json!({"path":tmp.file(name),"ticks":12,"trigger":m["trigger"],"width":97,"height":64,"fps":10});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        args
    };
    let camera = json!([{"tick":0,"yaw":10,"pitch":20},{"tick":12,"yaw":90,"zoom":1.5,"pan":[0,1,0]}]);
    let mut films = Vec::new();
    for (name, more) in [("still.gif", json!({"follow":false})), ("orbit.gif", json!({"camera":camera}))] {
        let f = ok(&s, "slime.render_flight", film(name, more)).await;
        assert_eq!((&f["ticks"], &f["width"], &f["format"]), (&json!(12), &json!(96), &json!("gif")), "{f}");
        let bytes = std::fs::read(tmp.file(name)).unwrap();
        assert!(bytes.starts_with(b"GIF89a") && f["bytes"] == bytes.len());
        // The film shows the flight that was measured.
        let flown = ok(&s, "slime.test_flight", json!({"ticks":12,"trigger":m["trigger"]})).await;
        assert_eq!((&f["displacement"], &f["summary"]), (&flown["displacement"], &flown["summary"]));
        films.push(bytes);
    }
    assert_ne!(films[0], films[1]);
    assert_eq!(ok(&s, "slime.inspect", json!({})).await, before);
    for (name, more, needle) in [
        ("a.txt", json!({}), ".gif"),
        ("a.gif", json!({"ticks":2001}), "1..2000"),
        ("a.gif", json!({"camera":[{"tick":5},{"tick":5}]}), "go up"),
        ("a.gif", json!({"camera":[{"tick":13}]}), "within the 12 ticks"),
        ("a.gif", json!({"camera":[{"yaw":3}]}), "needs a `tick`"),
        ("a.gif", json!({"pitch":100}), "pitch"),
        ("a.gif", json!({"trigger":{"kind":"use","pos":[0,30,0]}}), "nothing to use"),
    ] {
        let e = run(&s, "slime.render_flight", film(name, more.clone())).await.unwrap_err();
        assert!(e.contains(needle), "{more}: {e}");
    }
    assert!(!std::path::Path::new(&tmp.file("a.gif")).exists());
}

#[tokio::test]
async fn the_toolset_and_skill_are_discoverable() {
    let s = McpServer::new(ServerConfig { exposure: ExposureMode::Flat, ..Default::default() });
    let tools = request(&s, "tools/list", json!({})).await.result.unwrap();
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for op in ["inspect", "from_layers", "push_preview", "optimize_adhesion", "solve_docks", "place_module", "test_flight", "diagnose", "render_flight"] {
        assert!(names.iter().any(|n| n.contains("slime") && n.ends_with(op)), "{op}: {names:?}");
    }
    let s = server().await;
    let found = tool(&s, "catalog", json!({"action":"search","query":"flying machine push limit"})).await.unwrap().to_string();
    assert!(found.contains("slime.push_preview"), "{found}");

    let skill = request(&s, "skills/get", json!({"name":"slimestone"})).await.result.unwrap();
    let files = skill["files"].as_array().unwrap();
    let mut recipes = 0;
    for f in files {
        let read = request(&s, "resources/read", json!({"uri":f["uri"]})).await.result.unwrap();
        let text = read["contents"][0]["text"].as_str().unwrap();
        if f["path"] == "SKILL.md" {
            // Every file is linked from the entry page.
            for g in files.iter().filter(|g| g["path"] != "SKILL.md") {
                assert!(text.contains(g["uri"].as_str().unwrap()), "{}", g["uri"]);
            }
        }
        if !f["path"].as_str().unwrap().starts_with("recipes/") {
            continue;
        }
        recipes += 1;
        clear(&s).await;
        let out = js(&s, text).await;
        match f["path"].as_str().unwrap() {
            "recipes/first-flight.js" => {
                assert!(out["there"].as_str().unwrap().starts_with("flying east"), "{out}");
                assert!(out["back"].as_str().unwrap().starts_with("flying west"), "{out}");
            }
            "recipes/shuttle.js" => {
                assert_eq!((&out["arrived"], &out["returned"]), (&json!([12, 0, 0]), &json!([0, 0, 0])), "{out}");
                assert_eq!((&out["left_behind"], &out["verdict"]), (&json!(0), &json!("returning")), "{out}");
            }
            "recipes/repair.js" => {
                let causes: Vec<&Value> = out["found"].as_array().unwrap().iter().map(|d| &d["cause"]).collect();
                assert_eq!(causes, [&json!("immovable_anchor"), &json!("push_limit"), &json!("cross_adhesion"), &Value::Null], "{out}");
                assert_eq!(out["load"][1], 12, "{out}");
            }
            other => panic!("no check for {other}"),
        }
    }
    assert_eq!(recipes, 3);
}

async fn press(s: &McpServer, action: &str, values: Value) -> Value {
    ok(s, "ui.simulate", json!({"id":"flyer","action":action,"values":values})).await["outputs"].clone()
}

/// `(position, load, blocked)` per piston, from the panel's text and from the operation. The
/// load is left out where something is in the way: there the panel counts the whole structure
/// and the engine only what it met before it stopped.
async fn both_inspectors(s: &McpServer, values: Value) -> (Vec<String>, Vec<String>) {
    let shown = press(s, "inspect", values).await;
    let mut panel: Vec<String> = shown["limit"]
        .as_str()
        .unwrap()
        .split("; ")
        .map(|row| {
            let (head, tail) = row.split_once(": ").unwrap();
            let (load, state) = tail.split_once("/12 ").unwrap();
            let load = if state.starts_with("blocked by") { "-" } else { load };
            format!("{} {load} {}", head.rsplit(' ').next().unwrap(), state != "clear")
        })
        .collect();
    let exact = ok(s, "slime.push_preview", json!({"live":true})).await;
    let mut op: Vec<String> = exact["pistons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let pos: Vec<String> = p["pos"].as_array().unwrap().iter().map(Value::to_string).collect();
            let push = &p["push"];
            let stopped = !push["blocker"].is_null() && push["blocker"]["reason"] != "PushLimitExceeded";
            let load = if stopped { "-".to_string() } else { push["load"].to_string() };
            format!("{} {load} {}", pos.join(","), push["possible"] == false)
        })
        .collect();
    panel.sort();
    op.sort();
    (panel, op)
}

async fn build(s: &McpServer, values: Value) {
    ok(s, "ui.build", json!({"id":"flyer","action":"rebuild","values":values})).await;
}

#[tokio::test]
async fn the_studio_panel_flies_steps_swaps_and_returns() {
    let s = server().await;
    let built = js(&s, include_str!("../examples/panels/flying-machine.js")).await;
    assert_eq!(built["outputs"]["glue"], "slime", "{built}");

    let v = || json!({"run":40});
    let docked = press(&s, "inspect", v()).await;
    assert_eq!((&docked["status"], &docked["x"]), (&json!("docked at the west station"), &json!(0)), "{docked}");
    let up = press(&s, "launch", v()).await;
    assert_eq!((&up["status"], &up["x"], &up["clear"]), (&json!("in flight"), &json!(4), &json!(true)), "{up}");
    press(&s, "step1", v()).await;
    press(&s, "step2", v()).await;
    press(&s, "step2", v()).await;
    press(&s, "cycle", v()).await;
    // Swapping the glue in flight does not stop these engines.
    let swapped = press(&s, "swap", v()).await;
    assert_eq!(swapped["glue"], "honey", "{swapped}");
    let x = swapped["x"].as_i64().unwrap();
    assert_eq!(press(&s, "cycle", v()).await["x"], x + 1);
    // Reverse waits for the far station, then flies all the way home.
    let home = press(&s, "reverse", json!({"run":160})).await;
    assert_eq!((&home["status"], &home["x"]), (&json!("docked at the west station"), &json!(0)), "{home}");
    let reset = press(&s, "reset", v()).await;
    assert_eq!((&reset["glue"], &reset["x"]), (&json!("slime"), &json!(0)), "{reset}");
    assert_eq!(press(&s, "launch", v()).await["x"], 4);
}

#[tokio::test]
async fn the_studio_panel_cruises_five_lanes_past_64_blocks() {
    let s = server().await;
    js(&s, include_str!("../examples/panels/flying-machine.js")).await;
    let v = json!({"lanes":5,"cargo":4,"open":true,"run":700});
    build(&s, v.clone()).await;
    let far = press(&s, "launch", v.clone()).await;
    assert_eq!((&far["status"], &far["x"], &far["load"]), (&json!("in flight"), &json!(70), &json!(8)), "{far}");
    assert_eq!(press(&s, "cycle", v.clone()).await["x"], 71);
    let live = ok(&s, "slime.inspect", json!({"live":true,"min":[60,0,-5],"max":[90,20,9]})).await;
    assert_eq!(live["blocks"], 5 * (8 + 4), "{live}");
    // The longest track with stations at both ends, there and back.
    let v = json!({"lanes":2,"cargo":0,"open":false,"travel":96,"run":1000});
    build(&s, v.clone()).await;
    let there = press(&s, "launch", v.clone()).await;
    assert_eq!((&there["status"], &there["x"]), (&json!("docked at the east station"), &json!(96)), "{there}");
    assert_eq!(press(&s, "reverse", v).await["x"], 0);
}

#[tokio::test]
async fn the_studio_panel_agrees_with_push_preview() {
    let s = server().await;
    js(&s, include_str!("../examples/panels/flying-machine.js")).await;
    for cargo in [0, 8, 9, 10] {
        for lanes in [1, 3] {
            let v = json!({"cargo":cargo,"lanes":lanes,"run":60});
            build(&s, v.clone()).await;
            let (panel, op) = both_inspectors(&s, v.clone()).await;
            assert_eq!(panel, op, "cargo {cargo}, {lanes} lanes");
            assert_eq!(panel.len(), 2 * lanes);
            let ran = press(&s, "launch", v).await;
            assert_eq!(ran["x"].as_i64() > Some(0), cargo <= 8, "cargo {cargo}: {ran}");
        }
    }
    build(&s, json!({"lanes":1,"cargo":2})).await;
    for block in ["obsidian", "stone", "honey_block", "slime_block", "white_glazed_terracotta", "torch", "hopper[enabled=true,facing=down]", "sand"] {
        for pos in [[4, 1, 0], [3, 1, -1], [2, 3, 0], [0, 2, 1]] {
            let set = |state: &str| json!({"blocks":[{"pos":pos,"state":state}]});
            ok(&s, "schematic.set_blocks", set(block)).await;
            let (panel, op) = both_inspectors(&s, json!({})).await;
            assert_eq!(panel, op, "{block} at {pos:?}");
            ok(&s, "schematic.set_blocks", set("air")).await;
        }
    }
}

/// Every value inside `args`, at any depth, replaced in turn by something wrong.
fn broken(args: &Value) -> Vec<Value> {
    fn paths(v: &Value, at: String, out: &mut Vec<String>) {
        match v {
            Value::Array(a) => a.iter().enumerate().take(2).for_each(|(i, x)| paths(x, format!("{at}/{i}"), out)),
            Value::Object(o) => o.iter().for_each(|(k, x)| paths(x, format!("{at}/{k}"), out)),
            _ => {}
        }
        out.push(at);
    }
    let mut at = Vec::new();
    paths(args, String::new(), &mut at);
    let bad = [
        Value::Null, json!(true), json!(-1), json!(0), json!(0.5), json!(i32::MAX), json!(i64::MIN), json!(u64::MAX),
        json!(""), json!("\0"), json!("é😀[a=b"), json!("[[[=,"), json!(">".repeat(5000)), json!([]), json!({}), json!([[]]),
        json!([i32::MAX, i32::MAX, i32::MAX]), json!([i32::MIN, 0, 0]), json!([29_999_999, 0, -29_999_999]),
    ];
    at.iter()
        .flat_map(|p| bad.iter().map(move |b| (p, b)))
        .map(|(p, b)| {
            let mut v = args.clone();
            *v.pointer_mut(p).unwrap() = b.clone();
            v
        })
        .collect()
}

/// Every broken form of the arguments, a few at a time.
async fn survives(op: &'static str, args: Value) {
    let mut jobs = Vec::new();
    let all = broken(&args);
    for part in all.chunks(all.len().div_ceil(4)) {
        let part = part.to_vec();
        jobs.push(tokio::spawn(async move {
            let s = server().await;
            for bad in part {
                ok(&s, "slime.from_layers", json!({"layers":[ENGINE],"clear":true})).await;
                let start = std::time::Instant::now();
                if let Err(e) = run(&s, op, bad.clone()).await {
                    assert!(!e.contains("internal error"), "{op} {bad}: {e}");
                }
                assert!(start.elapsed().as_secs() < 10, "{op} {bad} took {:?}", start.elapsed());
            }
        }));
    }
    for j in jobs {
        j.await.unwrap();
    }
}

fn flight_args(more: Value) -> Value {
    let point = json!([-1, 0, 0]);
    let mut args = json!({
        "ticks":30, "settle":"quiet", "min":[-9,-9,-9], "max":[9,9,9],
        "trigger":{"kind":"set","pos":point,"state":"stone","tick":1},
        "then":[{"kind":"pulse","pos":[-1,0,1],"tick":9,"ticks":2}]
    });
    args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    args
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn broken_drawing_arguments_are_errors_not_crashes() {
    survives("slime.from_layers", json!({"layers":[ENGINE,{"from":1,"to":2,"rows":["S _"]}],"origin":[0,0,0],"view":"top","legend":{"a":"stone"},"clear":true,"require_movable":true})).await;
    survives("slime.from_layers", json!({"ir":"slime/1 top @0,0,0 1x1x1\ny=0\nS","clear":true})).await;
    survives("slime.place_module", json!({"module":"docking_station","origin":[0,0,0],"facing":"east","sticky":"honey","distance":4,"overwrite":true,"force":false})).await;
    survives("slime.place_module", json!({"module":"payload_extension","count":2,"cargo":"stone","overwrite":true})).await;
    survives("slime.inspect", json!({"min":[-9,-9,-9],"max":[9,9,9],"view":"front","live":false})).await;
    survives("slime.push_preview", json!({"pos":[1,0,0],"min":[-9,-9,-9],"max":[9,9,9],"live":false})).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn broken_flight_arguments_are_errors_not_crashes() {
    survives("slime.test_flight", flight_args(json!({"trajectory":true}))).await;
    survives("slime.diagnose", flight_args(json!({"settle":"placement"}))).await;
    survives("slime.optimize_adhesion", flight_args(json!({}))).await;
    survives("slime.solve_docks", json!({"direction":"east","distance":5,"min":[-9,-9,-9],"max":[9,9,9]})).await;
}

#[cfg(feature = "render")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn broken_film_arguments_are_errors_not_crashes() {
    // A path below a file fails after every argument was read and the flight was flown, so
    // nothing has to be drawn.
    let tmp = TempDir::new("slimestone-film");
    let file = tmp.file("file");
    std::fs::write(&file, "").unwrap();
    survives("slime.render_flight", flight_args(json!({
        "path":format!("{file}/flight.gif"), "yaw":10, "pitch":20, "zoom":1, "follow":true, "width":64, "height":64,
        "fps":10, "speed":1, "overlay":false, "camera":[{"tick":0,"yaw":1,"pitch":2,"zoom":1,"pan":[0,0,0]},{"tick":5,"yaw":9}]
    }))).await;
}
