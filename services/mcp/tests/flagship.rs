//! The flagship cruiser end to end: an agent rescues one cast in slime alone, and the
//! Studio panel builds, flies, inspects and films it.

mod common;

use std::collections::BTreeMap;

use common::tool;
#[cfg(feature = "render")]
use common::TempDir;
use nucleation_mcp::{McpServer, ServerConfig};
use serde_json::{json, Value};

const PANEL: &str = include_str!("../examples/panels/flagship-cruiser.js");
const LAYOUT: &str = include_str!("../../../research/slimestone-cruiser/flagship_cruiser.slime");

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
    let args = json!({"workspace":"w","code":code,"timeout_ms":60_000});
    let out = tool(s, "exec", args).await.unwrap_or_else(|e| panic!("{e}"));
    out["return"].clone()
}

/// The ship with all its glue slime: the north lane, layer by layer from outboard, then its mirror
/// image. Rows go from the masthead to the keel.
fn slime_hull() -> Value {
    let lane = |out: &str| {
        [
            vec![". . . . . . . . . W .".to_string(), ". . . . . . . . . . .".into()],
            vec![
                ". W . . . S . . . . .".into(),
                format!("B S g B . {out}O . B g S B"),
                ". . . . . . . . . B .".into(),
            ],
            vec![
                ". . . . . b . . . . .".into(),
                ". b . . W S V . . . .".into(),
                "W S . . S S S <S >O . .".into(),
                "B S S S <S l >S S S S b".into(),
                ". . . . . . . . . . .".into(),
            ],
        ]
    };
    let mut layers = lane("n").to_vec();
    layers.extend(lane("s").into_iter().rev());
    json!({
        "view": "front",
        "origin": [-4, -1, -2],
        "layers": layers,
        "legend": {
            "W": "white_concrete", "B": "blue_concrete", "V": "light_blue_stained_glass",
            "g": "blue_glazed_terracotta[facing=east]", "l": "redstone_lamp",
            "b": "copper_bulb[lit=true]"
        }
    })
}

/// What an agent does with a cruiser cast in slime alone: colour it, find its docks, fly it there
/// and back, and film it. Every coordinate it needs comes out of the call before.
#[tokio::test]
async fn an_agent_rescues_a_jammed_all_slime_cruiser() {
    let s = server().await;
    let made = ok(&s, "slime.from_layers", slime_hull()).await;
    assert_eq!(made["placed"], 72, "{made}");

    // The lanes are welded together: three islands instead of six, and nothing sets them off.
    let stuck = ok(&s, "slime.inspect", json!({})).await;
    assert_eq!(stuck["islands"].as_array().unwrap().len(), 3, "{stuck}");
    let loads = ok(&s, "slime.push_preview", json!({})).await;
    assert_eq!((&loads["total"], &loads["blocked"]), (&json!(6), &json!(6)), "{loads}");
    let flight = ok(&s, "slime.test_flight", json!({})).await;
    assert_eq!(flight["verdict"], "stalled", "{flight}");
    let docks = json!({"direction":"east","distance":12});
    let e = run(&s, "slime.solve_docks", docks.clone()).await.unwrap_err();
    assert!(e.contains("nothing sets the machine off"), "{e}");

    // Two colours, six segments of twelve.
    let plan = ok(&s, "slime.optimize_adhesion", json!({})).await;
    assert!(plan["before"]["max_load"].as_u64() > Some(12), "{plan}");
    assert_eq!((&plan["after"]["max_load"], &plan["after"]["over_limit"]), (&json!(12), &json!(0)), "{plan}");
    assert!(plan["changes"].as_array().unwrap().iter().all(|c| c["to"] == "honey_block"), "{plan}");
    ok(&s, "slime.from_layers", json!({"ir":plan["ir"]})).await;
    let hull = ok(&s, "slime.inspect", json!({})).await;
    let islands: Vec<&str> = hull["islands"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let of = |kind: &str| islands.iter().filter(|i| i.contains(kind)).count();
    assert_eq!((hull["blocks"].as_u64(), of(" slime "), of(" honey ")), (Some(72), 3, 3), "{hull}");

    // The docks, from the ship alone. Looking for them changed nothing.
    let plan = ok(&s, "slime.solve_docks", docks).await;
    assert_eq!((&plan["distance"], &plan["max_load"]), (&json!(12), &json!(12)), "{plan}");
    assert_eq!(ok(&s, "slime.inspect", json!({})).await, hull);
    let placed = ok(&s, "schematic.set_blocks", json!({"blocks":plan["blocks"]})).await;
    assert_eq!(placed["updated"].as_u64(), Some(plan["blocks"].as_array().unwrap().len() as u64));

    // Out: it stops against the far dock with everything on board. Then there and back.
    let out = ok(&s, "slime.test_flight", plan["out"].clone()).await;
    assert_eq!((&out["displacement"], &out["left_behind"]), (&json!([12, 0, 0]), &json!([])), "{out}");
    assert_eq!(out["settled"], true, "{out}");
    let trip = ok(&s, "slime.test_flight", plan["round_trip"].clone()).await;
    assert_eq!((&trip["verdict"], &trip["left_behind"]), (&json!("returning"), &json!([])), "{trip}");
    let duty = trip["pistons"].as_array().unwrap();
    assert!(duty.len() == 6 && duty.iter().all(|p| p["max_push"] == 12 && p["headroom"] == 0), "{trip}");
    // A docked ship tries its next stroke and is refused. Nowhere else is any stroke refused.
    let gone = |j: &Value| j["pos"][0].as_i64().unwrap() - j["piston"][0].as_i64().unwrap();
    assert!(trip["jams"].as_array().unwrap().iter().all(|j| [0, 12].contains(&gone(j))), "{trip}");

    #[cfg(feature = "render")]
    {
        let tmp = TempDir::new("flagship");
        let mut args = plan["out"].clone();
        let more = json!({"path":tmp.file("flight.gif"),"ticks":30,"width":96,"height":64,"fps":10});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let f = ok(&s, "slime.render_flight", args).await;
        let bytes = std::fs::read(tmp.file("flight.gif")).unwrap();
        assert!(bytes.starts_with(b"GIF89a") && f["bytes"] == bytes.len(), "{f}");
        assert!(f["frames"].as_u64() > Some(10) && f["displacement"][0].as_i64() > Some(0), "{f}");
    }
}

/// The same work as one script. It is the recipe agents read, so what they read is what runs.
#[tokio::test]
async fn the_rescue_in_the_reference_works_as_printed() {
    let text = include_str!("../skills/slimestone/REFERENCE.md");
    let recipe = text.split("## Rescue a jammed hull").nth(1).unwrap();
    let code = recipe.split("```js\n").nth(1).unwrap().split("```").next().unwrap();
    let s = server().await;
    ok(&s, "slime.from_layers", slime_hull()).await;
    let out = js(&s, code).await;
    assert_eq!((&out["load"], &out["verdict"], &out["lost"]), (&json!([49, 12]), &json!("returning"), &json!(0)), "{out}");
}

#[tokio::test]
async fn docks_are_only_found_where_they_can_stand_and_work() {
    let s = server().await;
    let one_way = ok(&s, "slime.place_module", json!({"module":"one_way_engine"})).await;
    let e = run(&s, "slime.solve_docks", json!({"distance":5})).await.unwrap_err();
    assert!(e.contains("back"), "{e}");
    ok(&s, "slime.place_module", json!({"module":"two_way_engine","origin":[0,0,20]})).await;
    // Only the engine in the box is docked, but the whole world is checked for what is in the way.
    let boxed = |distance: i64| json!({"distance":distance,"min":[0,0,20],"max":[3,1,20]});
    let plan = ok(&s, "slime.solve_docks", boxed(5)).await;
    assert_eq!(plan["blocks"].as_array().unwrap().len(), 2, "{plan}");
    // Solved again with its own docks in place, the answer is the same.
    ok(&s, "schematic.set_blocks", json!({"blocks":plan["blocks"]})).await;
    assert_eq!(ok(&s, "slime.solve_docks", boxed(5)).await, plan);
    let far = plan["away"]["stops"][0].clone();
    ok(&s, "schematic.set_blocks", json!({"blocks":[{"pos":far,"state":"stone"}]})).await;
    let e = run(&s, "slime.solve_docks", boxed(5)).await.unwrap_err();
    assert!(e.contains("taken: stone at"), "{e}");
    // A trip too long to be one test flight is proven all the same.
    let long = ok(&s, "slime.solve_docks", boxed(250)).await;
    assert!(long["round_trip"].is_null() && long["out"]["ticks"].as_u64() > Some(2500), "{long}");
    for (args, needle) in [
        (json!({"distance":0}), "1..256"),
        (json!({"distance":-3}), "1..256"),
        (json!({"distance":257}), "1..256"),
        (json!({"direction":"sideways"}), "sideways"),
        (json!({"min":[50,0,0],"max":[51,1,1]}), "no blocks here"),
    ] {
        let e = run(&s, "slime.solve_docks", args.clone()).await.unwrap_err();
        assert!(e.contains(needle), "{args}: {e}");
    }
    assert_eq!(one_way["blocked"], 0);
}

async fn press(s: &McpServer, action: &str, values: Value) -> Value {
    ok(s, "ui.simulate", json!({"id":"flagship","action":action,"values":values})).await["outputs"].clone()
}

async fn build(s: &McpServer, values: Value) -> Value {
    ok(s, "ui.build", json!({"id":"flagship","action":"rebuild","values":values})).await
}

/// Every block of the workspace. Dust takes its shape from a first signal, so only that it is
/// there counts.
async fn blocks(s: &McpServer) -> BTreeMap<String, String> {
    let all = json!({"min":[-20,-10,-10],"max":[130,10,12],"limit":10_000});
    let found = ok(s, "schematic.query_box", all).await;
    let list = found["blocks"].as_array().unwrap();
    assert_eq!(found["total_in_box"].as_u64(), Some(list.len() as u64));
    list.iter()
        .map(|b| {
            let state = b["state"].as_str().unwrap();
            let state = if state.contains("redstone_wire") { "dust" } else { state };
            (b["pos"].to_string(), state.to_string())
        })
        .collect()
}

#[tokio::test]
async fn the_panel_builds_the_ship_and_docks_from_research() {
    let s = server().await;
    let built = js(&s, PANEL).await;
    assert_eq!(built["outputs"]["ship"], 72, "{built}");
    let panel = blocks(&s).await;
    let s = server().await;
    ok(&s, "slime.from_layers", json!({"ir":LAYOUT})).await;
    let research = blocks(&s).await;
    assert_eq!(panel.len(), research.len());
    for (at, state) in &research {
        assert_eq!(panel.get(at), Some(state), "{at}");
    }
}

#[tokio::test]
async fn the_panel_launches_one_way_shuttles_and_parks() {
    let s = server().await;
    js(&s, PANEL).await;
    let v = |run: u64| json!({"distance":48,"run":run});
    let home = press(&s, "audit", v(1)).await;
    assert_eq!((&home["x"], &home["load"], &home["clear"]), (&json!(0), &json!(12), &json!(true)), "{home}");
    assert_eq!((&home["islands"], &home["moving"]), (&json!(6), &json!(0)), "{home}");

    // Under way, a block every ten ticks.
    let up = press(&s, "launch", v(100)).await;
    assert_eq!(up["status"], "under way", "{up}");
    let x = up["x"].as_i64().unwrap();
    assert!(x > 0, "{up}");
    assert_eq!(press(&s, "step10", v(1)).await["x"], x + 1);
    for _ in 0..10 {
        press(&s, "step1", v(1)).await;
    }
    assert_eq!(press(&s, "islands", v(1)).await["x"], x + 2);
    assert!(press(&s, "launch", v(1)).await["status"].as_str().unwrap().contains("already"));

    // It stays at the far dock, because the launch turned on the lever there.
    let there = press(&s, "step10", v(1)).await;
    assert_eq!(there["status"], "under way");
    ok(&s, "sim.step", json!({"ticks":800})).await;
    let there = press(&s, "audit", v(1)).await;
    assert_eq!((&there["x"], &there["islands"], &there["load"]), (&json!(48), &json!(6), &json!(12)), "{there}");
    // And one way back.
    let back = press(&s, "launch", v(800)).await;
    assert_eq!((&back["status"], &back["x"]), (&json!("docked at the home pier"), &json!(0)), "{back}");

    // The loop turns round by itself until it is told to stay.
    press(&s, "shuttle", v(1000)).await;
    let mut seen = Vec::new();
    for _ in 0..12 {
        ok(&s, "sim.step", json!({"ticks":100})).await;
        seen.push(press(&s, "step1", v(1)).await["x"].as_i64().unwrap());
    }
    let turns = seen.windows(3).filter(|w| (w[1] - w[0]).signum() * (w[2] - w[1]).signum() < 0).count();
    assert!(turns >= 1, "{seen:?}");
    ok(&s, "sim.step", json!({"ticks":1})).await;
    press(&s, "park", v(1200)).await;
    let parked = press(&s, "step10", v(1)).await;
    assert!(parked["status"].as_str().unwrap().starts_with("docked"), "{parked}");
    assert_eq!(press(&s, "step10", v(1)).await["x"], parked["x"]);
    let reset = press(&s, "reset", v(1)).await;
    assert_eq!((&reset["x"], &reset["status"]), (&json!(0), &json!("back at the home pier")), "{reset}");
}

/// The panel can only read blocks, so it works out islands and pushes by itself. It must agree
/// with the operations, at the dock and on the way, and see what is wrong with a hull of slime.
#[tokio::test]
async fn the_panel_inspectors_agree_with_the_operations() {
    let s = server().await;
    js(&s, PANEL).await;
    for (cast, before) in [("both", 0), ("both", 73), ("both", 100), ("slime", 0)] {
        let v = json!({"distance":16,"cast":cast,"run":before.max(1)});
        build(&s, v.clone()).await;
        if before > 0 {
            press(&s, "launch", v.clone()).await;
        }
        // Between strokes, when every block has landed.
        let mut shown = press(&s, "islands", v.clone()).await;
        for _ in 0..12 {
            if shown["moving"] == 0 && !shown["audit"].as_str().unwrap().contains("extended") {
                break;
            }
            press(&s, "step1", v.clone()).await;
            shown = press(&s, "islands", v.clone()).await;
        }
        let label = format!("{cast} after {before}: {shown}");
        assert_eq!(shown["moving"], 0, "{label}");

        let exact = ok(&s, "slime.inspect", json!({"live":true})).await;
        let mut op: Vec<String> = exact["islands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap().split_once(' ').unwrap().1.replace(['[', ']'], "").replace(", ", ","))
            .collect();
        let mut panel: Vec<String> = shown["adhesion"].as_str().unwrap().split("; ").map(String::from).collect();
        op.sort();
        panel.sort();
        assert_eq!(panel, op, "{label}");
        assert_eq!(shown["islands"], if cast == "both" { 6 } else { 3 }, "{label}");

        let exact = ok(&s, "slime.push_preview", json!({"live":true})).await;
        let rows: Vec<&str> = shown["audit"].as_str().unwrap().split("; ").collect();
        assert_eq!(rows.len(), exact["pistons"].as_array().unwrap().len(), "{label}");
        for p in exact["pistons"].as_array().unwrap() {
            let at = p["pos"].to_string().replace(['[', ']'], "");
            let row = rows.iter().find(|r| r.contains(&format!(" at {at}: "))).unwrap_or_else(|| panic!("{at}: {label}"));
            let push = &p["push"];
            let (load, why) = row.split_once(": ").unwrap().1.split_once("/12 ").unwrap();
            let load: u64 = load.parse().unwrap();
            assert_eq!(why == "free", push["possible"] == true, "{row} {push}");
            if why == "free" {
                assert_eq!(push["load"], load, "{row} {push}");
            } else if why.starts_with("waits") {
                assert!(load <= 12 && push["load"].as_u64() > Some(12), "{row} {push}");
            }
        }
        assert_eq!(shown["clear"], cast == "both", "{label}");
    }
    // A hull of slime goes nowhere.
    let v = json!({"distance":16,"cast":"slime","run":280});
    let jammed = press(&s, "launch", v.clone()).await;
    assert_ne!(jammed["x"], 16, "{jammed}");
    assert!(press(&s, "audit", v).await["status"].as_str().unwrap().starts_with("jammed"));
}

#[tokio::test]
async fn the_panel_works_at_every_distance() {
    let s = server().await;
    js(&s, PANEL).await;
    for distance in [16, 24, 96] {
        let v = json!({"distance":distance,"run":distance * 10 + 150});
        build(&s, v.clone()).await;
        for (status, x) in [("docked at the far pier", distance), ("docked at the home pier", 0)] {
            let r = press(&s, "launch", v.clone()).await;
            assert_eq!((&r["status"], &r["x"]), (&json!(status), &json!(x)), "{distance}: {r}");
        }
    }
}

/// One click on the panel films the launch. So does the script, when it is given a file name.
#[cfg(feature = "render")]
#[tokio::test]
async fn one_click_films_the_launch() {
    let tmp = TempDir::new("flagship-film");
    let s = McpServer::new(ServerConfig { state_dir: Some(tmp.0.join("state")), ..Default::default() });
    tool(&s, "workspace", json!({"action":"create","id":"w","kind":"schematic"})).await.unwrap();
    let renders = tmp.0.join("exports/renders");
    js(&s, PANEL).await;
    let v = json!({"distance":16,"film":"button.gif","film_ticks":70});
    build(&s, v.clone()).await;
    let r = ok(&s, "ui.simulate", json!({"id":"flagship","action":"film","values":v})).await;
    let path = renders.join("button.gif");
    assert_eq!((&r["outputs"]["film"], &r["film"]["path"], &r["film"]["ticks"]), (&json!(path), &json!(path), &json!(70)), "{r}");
    assert!(r["outputs"]["status"].as_str().unwrap().starts_with("filmed"), "{r}");
    assert!(r["film"]["displacement"][0].as_i64() > Some(0), "{r}");
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(b"GIF89a") && r["film"]["bytes"] == bytes.len(), "{r}");

    let script = PANEL
        .replace("const film = null", "const film = \"exec.gif\"")
        .replace("max: 300, default: 160", "max: 300, default: 20");
    assert_eq!(js(&s, &script).await["film"]["ticks"], 20);
    assert!(std::fs::read(renders.join("exec.gif")).unwrap().starts_with(b"GIF89a"));
}
