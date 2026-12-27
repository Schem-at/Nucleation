//! Slimestone end to end: every `slime.*` operation, the skill's recipes and the Studio panel,
//! all through the MCP server.

mod common;

use common::{request, tool, TempDir};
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
    assert_eq!(loads["total"], 2);
    for p in loads["pistons"].as_array().unwrap() {
        for stroke in ["push", "pull"] {
            assert_eq!((&p[stroke]["load"], &p[stroke]["headroom"]), (&json!(4), &json!(8)), "{p}");
        }
    }

    // One block every 10 gt, as measured on the vanilla engine in mc-tick's corpus.
    let clean = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!(clean["verdict"], "flying", "{clean}");
    assert_eq!((&clean["period_gt"], &clean["blocks_per_cycle"]), (&json!(10), &json!(1)));
    assert_eq!((&clean["blocks_per_sec"], &clean["direction"]), (&json!(2.0), &json!("east")));
    assert_eq!((&clean["displacement"], &clean["moving_blocks"]), (&json!([20, 0, 0]), &json!(8)));
    assert_eq!((&clean["sheared_blocks"], &clean["jammed_pistons"]), (&json!([]), &json!([])));

    // Obsidian five cells ahead of the front observer.
    ok(&s, "slime.from_layers", json!({"layers":["#"],"origin":[8,0,1]})).await;
    let jammed = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!((&jammed["verdict"], &jammed["displacement"]), (&json!("stalled"), &json!([4, 0, 0])));
    let jam = &jammed["jammed_pistons"][0];
    assert_eq!((&jam["pos"], &jam["blocker"]["pos"]), (&json!([5, 0, 0]), &json!([8, 0, 1])), "{jam}");

    let why = ok(&s, "slime.diagnose", at([-1, 0, 0])).await;
    assert_eq!((&why["healthy"], &why["cause"]), (&json!(false), &json!("immovable_anchor")));
    assert_eq!(why["tick"], jam["tick"]);
    assert_eq!(why["failure"]["blocker"]["pos"], json!([8, 0, 1]));
    assert_eq!(why["failure"]["blocker"]["path"][3], json!([8, 0, 1]), "{why}");
    assert!(why["explain"].as_str().unwrap().contains("obsidian at [8, 0, 1]"), "{why}");

    // Clear the cell the diagnosis names.
    let cell = why["failure"]["blocker"]["pos"].clone();
    ok(&s, "slime.from_layers", json!({"layers":["."],"origin":cell})).await;
    let fixed = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!(fixed, clean);
    assert_eq!(ok(&s, "slime.diagnose", at([-1, 0, 0])).await["healthy"], true);
}

#[tokio::test]
async fn diagnose_names_every_kind_of_failure() {
    let s = server().await;
    let causes = [
        // A nine-block mast on the front half.
        (json!([[ENGINE[0], ENGINE[1]], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"], [". . . S"]]), "push_limit", json!(2)),
        // The front observer is missing, so nothing powers the second piston.
        (json!([["<O >S S S", "S S <S ."]]), "observer_order", json!(4)),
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
    ok(&s, "slime.from_layers", lanes("H")).await;
    assert_eq!(ok(&s, "slime.test_flight", both).await["verdict"], "flying");
}

#[tokio::test]
async fn every_module_flies_in_every_facing_with_slime_and_honey() {
    let s = server().await;
    for sticky in ["slime", "honey"] {
        for (facing, back, _) in FACINGS {
            for module in ["one_way_engine", "two_way_engine", "dual_lane_engine", "vertical_elevator"] {
                let args = json!({"module":module,"facing":facing,"sticky":sticky,"origin":[3,60,-4]});
                let label = format!("{module} {facing} {sticky}");
                clear(&s).await;
                if module == "vertical_elevator" && !matches!(facing, "up" | "down") {
                    assert!(run(&s, "slime.place_module", args).await.unwrap_err().contains("up or down"));
                    continue;
                }
                let m = ok(&s, "slime.place_module", args).await;
                assert_eq!(m["blocked"], 0, "{label}");
                let then = if m["then"].is_null() { json!([]) } else { m["then"].clone() };
                let f = ok(&s, "slime.test_flight", json!({"ticks":120,"trigger":m["trigger"],"then":then})).await;
                assert_eq!((&f["verdict"], &f["direction"]), (&json!("flying"), &json!(facing)), "{label}: {f}");
                assert_eq!((&f["period_gt"], &f["moving_blocks"]), (&json!(10), &m["placed"]), "{label}");
                let Some(reverse) = m["reverse"].as_array() else {
                    assert_eq!(module, "one_way_engine");
                    continue;
                };
                let f = ok(&s, "slime.test_flight", json!({"ticks":120,"trigger":reverse[0],"then":reverse[1..]})).await;
                assert_eq!((&f["verdict"], &f["direction"]), (&json!("flying"), &json!(back)), "{label} back: {f}");
                assert_eq!(f["moving_blocks"], m["placed"], "{label} back");
            }
        }
    }
}

#[tokio::test]
async fn stations_stop_and_return_an_engine_in_every_facing() {
    let s = server().await;
    for (facing, back, dir) in FACINGS {
        clear(&s).await;
        let e = ok(&s, "slime.place_module", json!({"module":"two_way_engine","facing":facing,"origin":[0,60,0]})).await;
        let far = ok(&s, "slime.place_module", json!({"module":"return_station","facing":facing,"origin":shifted(&e["nose"], dir, 5)})).await;
        let start = ok(&s, "slime.place_module", json!({"module":"observer_starter","facing":facing,"origin":e["tail"]})).await;
        let there = ok(&s, "slime.test_flight", json!({"ticks":90,"trigger":start["trigger"]})).await;
        assert_eq!(there["displacement"], shifted(&json!([0, 0, 0]), dir, 5), "{facing}: {there}");
        assert_eq!((&there["verdict"], &there["moving_blocks"]), (&json!("stalled"), &json!(8)), "{facing}");

        // A station at each end makes a shuttle that rests where it began.
        let home = ok(&s, "slime.place_module", json!({"module":"return_station","facing":back,"origin":e["tail"],"overwrite":true})).await;
        let mut recall = far["trigger"].clone();
        recall["tick"] = json!(80);
        let round = ok(&s, "slime.test_flight", json!({"ticks":160,"trigger":home["trigger"],"then":[recall]})).await;
        assert_eq!((&round["displacement"], &round["sheared_blocks"]), (&json!([0, 0, 0]), &json!([])), "{facing}: {round}");
        assert!(round["last_move_tick"].as_u64() > Some(100), "{facing} never came back: {round}");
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
    ok(&s, "schematic.fill", json!({"min":[22,1,0],"max":[23,5,0],"state":"slime_block"})).await;
    let heavy = json!({"module":"two_way_engine","origin":[20,0,0]});
    let e = run(&s, "slime.place_module", heavy.clone()).await.unwrap_err();
    assert!(e.contains("over the limit of 12") && e.contains("nothing was placed"), "{e}");
    let after = ok(&s, "slime.inspect", json!({"min":[-5,0,-5],"max":[30,0,5]})).await;
    assert_eq!(after["layers"], before["layers"]);
    let mut forced = heavy;
    forced["force"] = json!(true);
    assert!(ok(&s, "slime.place_module", forced).await["blocked"].as_u64() > Some(0));
}

#[tokio::test]
async fn drawings_round_trip_on_every_axis() {
    let s = server().await;
    clear(&s).await;
    ok(&s, "slime.place_module", json!({"module":"dual_lane_engine","facing":"up","origin":[-7,-3,5]})).await;
    ok(&s, "slime.place_module", json!({"module":"return_station","origin":[-1,2,4]})).await;
    ok(&s, "schematic.set_blocks", json!({"blocks":[{"pos":[-3,0,4],"state":"minecraft:note_block[instrument=harp,note=7,powered=false]"}]})).await;
    let region = json!({"min":[-20,-20,-20],"max":[20,20,20],"limit":500});
    let blocks = ok(&s, "schematic.query_box", region.clone()).await["blocks"].clone();
    for axis in ["x", "y", "z"] {
        let d = ok(&s, "slime.inspect", json!({"axis":axis})).await;
        assert_eq!(d["blocks"], 20);
        clear(&s).await;
        let args = json!({"origin":d["origin"],"axis":axis,"layers":d["layers"],"legend":d["legend"]});
        ok(&s, "slime.from_layers", args).await;
        assert_eq!(ok(&s, "schematic.query_box", region.clone()).await["blocks"], blocks, "axis {axis}: {d}");
    }
    // Rows may also be one string, and `_` leaves a cell alone.
    let r = ok(&s, "slime.from_layers", json!({"layers":["S _ H\n. G ."],"origin":[50,0,0]})).await;
    assert_eq!((&r["placed"], &r["kept"], &r["air"]), (&json!(3), &json!(1), &json!(2)));
}

#[tokio::test]
async fn a_bad_drawing_changes_nothing() {
    let s = server().await;
    ok(&s, "slime.from_layers", json!({"layers":[ENGINE]})).await;
    let before = ok(&s, "slime.inspect", json!({})).await;
    for (args, needle) in [
        (json!({"layers":[["S S","S Q"]]}), "layer 0 row 1 column 1: unknown token \"Q\""),
        (json!({"layers":[["S S","S"]]}), "layer 0 row 1: 1 cells, but row 0 has 2"),
        (json!({"layers":["a"],"legend":{"a":"minecraft:no_such_block"}}), "unknown block"),
        (json!({"layers":["a"],"legend":{"a":"slime_block[colour=red]"}}), "no property"),
        (json!({"layers":["a"],"legend":{"a":"piston[facing=sideways]"}}), "must be one of"),
        (json!({"layers":["S >S #"],"origin":[0,5,0],"clear":true,"require_movable":true}), "obsidian"),
        (json!({"layers":[]}), "no cells"),
        (json!({"layers":["S"],"axis":"w"}), "axis"),
        (json!({"layers":["S S"],"origin":[i32::MAX,0,0]}), "within"),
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
    assert_eq!((&f["verdict"], &f["displacement"], &f["moving_blocks"]), (&json!("split"), &json!([20, 0, 0]), &json!(9)), "{f}");
    let left = json!([{"built_at":[3,2,0],"ended_at":[3,2,0],"state":"slime_block"}]);
    assert_eq!(f["sheared_blocks"], left);
    let d = ok(&s, "slime.diagnose", at([-1, 0, 0])).await;
    assert_eq!((&d["cause"], &d["tick"], &d["sheared_blocks"]), (&json!("not_attached"), &json!(2), &left), "{d}");
    // One lane tears a block out of the other when only it is triggered.
    let lanes = json!([["<O S <S .", ". >S S >O", ". >S H >O", "<O H <S ."]]);
    ok(&s, "slime.from_layers", json!({"layers":lanes,"clear":true})).await;
    let f = ok(&s, "slime.test_flight", at([-1, 0, 0])).await;
    assert_eq!((&f["verdict"], &f["sheared_blocks"].as_array().unwrap().len()), (&json!("split"), &5), "{f}");
    assert_eq!(ok(&s, "slime.diagnose", at([-1, 0, 0])).await["cause"], "not_attached");
    // A redstone clock moves the block out and back forever.
    ok(&s, "slime.from_layers", json!({"clear":true,"layers":[["O1 O2 >S S ."]],
        "legend":{"O1":"observer[facing=east,powered=false]","O2":"observer[facing=west,powered=false]"}})).await;
    let clock = ok(&s, "slime.test_flight", json!({"settle":"placement","trigger":{"kind":"none"}})).await;
    assert_eq!((&clock["verdict"], &clock["displacement"]), (&json!("oscillating"), &json!([0, 0, 0])), "{clock}");
}

#[cfg(feature = "render")]
#[tokio::test]
async fn a_flight_can_be_recorded() {
    let (s, tmp) = (server().await, TempDir::new("slimestone"));
    ok(&s, "slime.place_module", json!({"module":"one_way_engine"})).await;
    let path = tmp.file("flight.gif");
    let f = ok(&s, "slime.test_flight", json!({"ticks":12,"render_gif":path,"width":96,"height":64})).await;
    assert_eq!((&f["gif"]["ticks"], &f["gif"]["width"]), (&json!(12), &json!(96)), "{f}");
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"GIF89a") && f["gif"]["bytes"] == bytes.len());
    let e = run(&s, "slime.test_flight", json!({"ticks":4,"render_gif":tmp.file("flight.txt")})).await.unwrap_err();
    assert!(e.contains(".gif"), "{e}");
}

#[tokio::test]
async fn the_toolset_and_skill_are_discoverable() {
    let s = McpServer::new(ServerConfig { exposure: ExposureMode::Flat, ..Default::default() });
    let tools = request(&s, "tools/list", json!({})).await.result.unwrap();
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for op in ["inspect", "from_layers", "push_preview", "place_module", "test_flight", "diagnose"] {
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
                assert_eq!((&out["arrived"], &out["returned"]), (&json!([12, 0, 0]), &json!([0, 0, 0])));
            }
            "recipes/repair.js" => {
                let causes: Vec<&Value> = out.as_array().unwrap().iter().map(|d| &d["cause"]).collect();
                assert_eq!(causes, [&json!("immovable_anchor"), &json!("push_limit"), &Value::Null]);
            }
            other => panic!("no check for {other}"),
        }
    }
    assert_eq!(recipes, 3);
}

async fn press(s: &McpServer, action: &str, values: Value) -> Value {
    ok(s, "ui.simulate", json!({"id":"flyer","action":action,"values":values})).await["outputs"].clone()
}

/// `(position, load, blocked)` per piston, from the panel's text and from the operation.
async fn both_inspectors(s: &McpServer, values: Value) -> (Vec<String>, Vec<String>) {
    let shown = press(s, "inspect", values).await;
    let mut panel: Vec<String> = shown["limit"]
        .as_str()
        .unwrap()
        .split("; ")
        .map(|row| {
            let (head, tail) = row.split_once(": ").unwrap();
            let (load, state) = tail.split_once("/12 ").unwrap();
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
            format!("{} {} {}", pos.join(","), p["push"]["load"], p["push"]["can_move"] == false)
        })
        .collect();
    panel.sort();
    op.sort();
    (panel, op)
}

#[tokio::test]
async fn the_studio_panel_flies_steps_swaps_and_inspects() {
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
    // Swapping the glue in flight does not stop this engine.
    let swapped = press(&s, "swap", v()).await;
    assert_eq!(swapped["glue"], "honey", "{swapped}");
    let x = swapped["x"].as_i64().unwrap();
    assert_eq!(press(&s, "cycle", v()).await["x"], x + 1);
    // Reverse waits for the far station, then flies all the way home.
    let home = press(&s, "reverse", json!({"run":140})).await;
    assert_eq!((&home["status"], &home["x"]), (&json!("docked at the west station"), &json!(0)), "{home}");
    let reset = press(&s, "reset", v()).await;
    assert_eq!((&reset["glue"], &reset["x"]), (&json!("slime"), &json!(0)), "{reset}");
    assert_eq!(press(&s, "launch", v()).await["x"], 4);

    // The panel's own push search agrees with the engine, also with things in the way.
    for cargo in [0, 8, 9, 10] {
        ok(&s, "ui.build", json!({"id":"flyer","action":"rebuild","values":{"cargo":cargo}})).await;
        let (panel, op) = both_inspectors(&s, json!({"cargo":cargo})).await;
        assert_eq!(panel, op, "cargo {cargo}");
        let ran = press(&s, "launch", json!({"cargo":cargo,"run":60})).await;
        assert_eq!(ran["x"].as_i64() > Some(0), cargo <= 8, "cargo {cargo}: {ran}");
    }
    ok(&s, "ui.build", json!({"id":"flyer","action":"rebuild","values":{"cargo":2}})).await;
    for block in ["obsidian", "stone", "honey_block", "slime_block", "white_glazed_terracotta", "torch", "hopper[enabled=true,facing=down]", "sand"] {
        for pos in [[4, 1, 0], [3, 1, -1], [2, 2, 0], [0, 2, 1]] {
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

#[tokio::test]
async fn broken_arguments_are_errors_not_crashes() {
    let s = server().await;
    let point = json!([-1, 0, 0]);
    let calls = [
        ("slime.from_layers", json!({"layers":[ENGINE],"origin":[0,0,0],"axis":"y","legend":{"a":"stone"},"clear":true,"require_movable":true})),
        ("slime.place_module", json!({"module":"two_way_engine","origin":[0,0,0],"facing":"east","sticky":"honey","overwrite":true,"force":false})),
        ("slime.inspect", json!({"min":[-9,-9,-9],"max":[9,9,9],"axis":"z","live":false})),
        ("slime.push_preview", json!({"pos":[1,0,0],"live":false})),
        ("slime.test_flight", json!({"ticks":30,"trigger":{"kind":"set","pos":point,"state":"stone","tick":1},"then":[{"kind":"pulse","pos":point,"tick":9,"ticks":2}],"settle":"in_world"})),
        ("slime.diagnose", json!({"ticks":30,"trigger":{"kind":"update","pos":point,"tick":1,"ticks":1},"settle":"placement"})),
    ];
    for (op, args) in calls {
        for bad in broken(&args) {
            ok(&s, "slime.from_layers", json!({"layers":[ENGINE],"clear":true})).await;
            let start = std::time::Instant::now();
            if let Err(e) = run(&s, op, bad.clone()).await {
                assert!(!e.contains("internal error"), "{op} {bad}: {e}");
            }
            assert!(start.elapsed().as_secs() < 10, "{op} {bad} took {:?}", start.elapsed());
        }
    }
}
