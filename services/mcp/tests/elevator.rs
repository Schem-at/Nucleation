//! The flagship elevator's Studio panel: it draws the build from research, answers its call
//! buttons, reads its bulbs, weighs its pistons and films a ride.
#![cfg(feature = "code-js")]

mod common;

use common::{tool, TempDir};
use nucleation_mcp::{McpServer, ServerConfig};
use serde_json::{json, Value};

const PANEL: &str = include_str!("../examples/panels/flagship-elevator.js");
const LAYOUT: &str = include_str!("../../../research/slimestone-cruiser/flagship_elevator.slime");
const SCHEM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../research/slimestone-cruiser/flagship_elevator.schem");

/// A server whose render folder is `tmp/exports/renders`, with the panel in workspace `w`.
async fn server(tmp: &TempDir) -> McpServer {
    let s = McpServer::new(ServerConfig { state_dir: Some(tmp.0.join("state")), ..Default::default() });
    tool(&s, "workspace", json!({"action":"create","id":"w","kind":"schematic"})).await.unwrap();
    let made = script(&s, PANEL).await;
    assert_eq!(made["id"], "elevator", "{made}");
    s
}

async fn script(s: &McpServer, code: &str) -> Value {
    let args = json!({"workspace":"w","code":code,"timeout_ms":60_000});
    tool(s, "exec", args).await.unwrap_or_else(|e| panic!("{e}"))["return"].clone()
}

async fn ok(s: &McpServer, op: &str, args: Value) -> Value {
    let call = json!({"workspace":"w","op":op,"args":args});
    tool(s, "run", call).await.unwrap_or_else(|e| panic!("{op} {args}: {e}"))
}

async fn press(s: &McpServer, action: &str, values: Value) -> Value {
    ok(s, "ui.simulate", json!({"id":"elevator","action":action,"values":values})).await["outputs"].clone()
}

#[tokio::test]
async fn the_panel_draws_the_build_from_research() {
    let drawing = PANEL.split("const layout = `\n").nth(1).unwrap().split("`;").next().unwrap();
    assert!(drawing == LAYOUT, "copy flagship_elevator.slime into flagship-elevator.js");
    // The schematic people download is the same build, moved to the origin.
    let tmp = TempDir::new("elevator-build");
    let s = server(&tmp).await;
    let drawn = ok(&s, "slime.inspect", json!({"view":"front"})).await;
    ok(&s, "schematic.load", json!({"path":SCHEM})).await;
    let loaded = ok(&s, "slime.inspect", json!({"view":"front"})).await;
    for key in ["blocks", "size", "legend"] {
        assert_eq!(drawn[key], loaded[key], "{key}");
    }
    let rows = |v: &Value| v["layers"].as_array().unwrap().iter().map(|l| l["rows"].clone()).collect::<Vec<_>>();
    assert_eq!(rows(&drawn), rows(&loaded));
}

#[tokio::test]
async fn every_call_button_brings_the_car_and_lights_its_bulb() {
    let tmp = TempDir::new("elevator-calls");
    let s = server(&tmp).await;
    let start = press(&s, "audit", json!({})).await;
    assert_eq!((&start["floor"], &start["doors"], &start["calls"]), (&json!(0), &json!(1), &json!(0)), "{start}");
    // Every trip between two floors, and home again.
    for n in [1, 2, 0, 2, 1, 0] {
        let r = press(&s, &format!("call{n}"), json!({})).await;
        assert_eq!((&r["floor"], &r["doors"], &r["height"]), (&json!(n), &json!(1 << n), &json!(n * 7)), "{r}");
        assert_eq!((&r["calls"], &r["resting"], &r["moving"]), (&json!(0), &json!(true), &json!(0)), "{r}");
        assert!(r["status"].as_str().unwrap().ends_with(&format!("waiting at floor {n}")), "{r}");
    }
    // Half way: no floor, and the call is still held.
    let r = press(&s, "call2", json!({"run":120})).await;
    assert_eq!((&r["floor"], &r["calls"], &r["resting"]), (&json!("-"), &json!(0b100), &json!(false)), "{r}");
    assert!((1..14).contains(&r["height"].as_i64().unwrap()), "{r}");
    let later = press(&s, "step10", json!({})).await;
    assert_eq!(later["height"].as_i64(), r["height"].as_i64().map(|y| y + 1), "{later}");
    press(&s, "step1", json!({})).await;
    assert_eq!(press(&s, "wait", json!({})).await["floor"], 2);
    let reset = press(&s, "reset", json!({})).await;
    assert_eq!((&reset["floor"], &reset["doors"]), (&json!(0), &json!(1)), "{reset}");
}

/// The panel can only read blocks, so it works out islands and pushes by itself. It must agree
/// with the operations, at a stop and between floors.
#[tokio::test]
async fn the_inspectors_agree_with_the_operations() {
    let tmp = TempDir::new("elevator-audit");
    let s = server(&tmp).await;
    let mut free = 0;
    for ticks in [0, 70, 100, 300] {
        press(&s, "reset", json!({})).await;
        if ticks > 0 {
            press(&s, "call1", json!({"run":ticks})).await;
        }
        // Between strokes, when every block has landed.
        let mut shown = press(&s, "islands", json!({})).await;
        for _ in 0..12 {
            if shown["moving"] == 0 && !shown["audit"].as_str().unwrap().contains("extended") {
                break;
            }
            press(&s, "step1", json!({})).await;
            shown = press(&s, "islands", json!({})).await;
        }
        let label = format!("after {ticks}: {shown}");
        assert_eq!((&shown["moving"], &shown["islands"]), (&json!(0), &json!(2)), "{label}");
        assert_eq!((&shown["load"], &shown["clear"]), (&json!(8), &json!(true)), "{label}");

        let exact = ok(&s, "slime.inspect", json!({"live":true})).await;
        let plain = |i: &Value| i.as_str().unwrap().split_once(' ').unwrap().1.replace(['[', ']'], "").replace(", ", ",");
        let mut op: Vec<String> = exact["islands"].as_array().unwrap().iter().map(plain).collect();
        let mut panel: Vec<String> = shown["adhesion"].as_str().unwrap().split("; ").map(String::from).collect();
        op.sort();
        panel.sort();
        assert_eq!(panel, op, "{label}");

        let rows: Vec<&str> = shown["audit"].as_str().unwrap().split("; ").collect();
        assert_eq!(rows.len(), 2, "{label}");
        let mut loads = Vec::new();
        for row in rows {
            let (at, said) = row.split_once(" at ").unwrap().1.split_once(": ").unwrap();
            let pos: Vec<i64> = at.split(',').map(|n| n.parse().unwrap()).collect();
            let exact = ok(&s, "slime.push_preview", json!({"live":true,"pos":pos})).await;
            let push = &exact["pistons"][0]["push"];
            let (load, why) = said.split_once("/12 ").unwrap();
            loads.push(load.parse::<u64>().unwrap());
            assert_eq!(why == "free", push["possible"] == true, "{row} {exact}");
            if why == "free" {
                assert_eq!(push["load"], loads[loads.len() - 1], "{row} {exact}");
                free += 1;
            }
        }
        loads.sort();
        assert_eq!(loads, [7, 8], "{label}");
    }
    assert!(free > 0, "no piston was ever free to move, so no load was compared");
}

#[tokio::test]
async fn without_the_build_the_panel_says_what_to_do() {
    let tmp = TempDir::new("elevator-gone");
    let s = server(&tmp).await;
    ok(&s, "schematic.fill", json!({"min":[-6,0,3],"max":[-4,20,3],"state":"air"})).await;
    let args = json!({"workspace":"w","op":"ui.simulate","args":{"id":"elevator","action":"call1"}});
    let e = tool(&s, "run", args).await.unwrap_err();
    assert!(e.contains("run flagship-elevator.js again"), "{e}");
}

/// One click, one film: the button draws it, says where it is, and leaves the live car alone.
#[cfg(feature = "render")]
#[tokio::test]
async fn one_click_films_a_ride() {
    let tmp = TempDir::new("elevator-film");
    let s = server(&tmp).await;
    press(&s, "call2", json!({"run":120})).await;
    let before = press(&s, "audit", json!({})).await;
    let args = json!({"id":"elevator","action":"film","values":{"film":"ride.gif"}});
    let r = ok(&s, "ui.simulate", args).await;
    let path = tmp.0.join("exports/renders/ride.gif");
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"GIF89a"));
    assert_eq!((&r["film"]["path"], &r["film"]["bytes"]), (&json!(path), &json!(bytes.len())), "{r}");
    assert_eq!((&r["outputs"]["film"], &r["film"]["displacement"]), (&json!(path), &json!([0, 7, 0])), "{r}");
    let after = press(&s, "audit", json!({})).await;
    assert_eq!(after, before);
    // Only the film: no draft is left beside it.
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}
