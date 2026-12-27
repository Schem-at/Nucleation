//! The eight MCP tools end to end, through `tools/call`: every action and kind the schemas list.
#![cfg(feature = "code-js")]
mod common;

use std::collections::BTreeSet;

use common::{request, schema_errors, tool, TempDir};
use nucleation_mcp::{ExposureMode, McpServer, ServerConfig};
use serde_json::{json, Value};

fn server() -> McpServer {
    McpServer::new(ServerConfig::default())
}

async fn create(server: &McpServer, id: &str, kind: &str) {
    tool(server, "workspace", json!({"action":"create","id":id,"kind":kind})).await.unwrap();
}

async fn fill(server: &McpServer, id: &str, x: i32, state: &str) -> Value {
    let args = json!({"min":[0,0,0],"max":[x,0,0],"state":state});
    tool(server, "run", json!({"workspace":id,"op":"schematic.fill","args":args})).await.unwrap()
}

async fn blocks(server: &McpServer, id: &str) -> u64 {
    let v = tool(server, "inspect", json!({"workspace":id,"kind":"summary"})).await.unwrap();
    v["blocks"].as_u64().unwrap_or_else(|| panic!("{v}"))
}

/// A lever beside a lamp, loaded in the simulator.
async fn lamp(server: &McpServer, id: &str) {
    create(server, id, "schematic").await;
    let blocks = json!([
        {"pos":[0,0,0],"state":"minecraft:stone"},
        {"pos":[0,1,0],"state":"minecraft:lever[face=floor,facing=east,powered=false]"},
        {"pos":[1,1,0],"state":"minecraft:redstone_lamp[lit=false]"}]);
    tool(server, "run", json!({"workspace":id,"op":"schematic.set_blocks","args":{"blocks":blocks}})).await.unwrap();
    tool(server, "sim", json!({"workspace":id,"action":"load"})).await.unwrap();
}

#[tokio::test]
async fn workspace_lifecycle() {
    let tmp = TempDir::new("workspace");
    let s = server();
    let ws = |args: Value| tool(&s, "workspace", args);
    create(&s, "a", "schematic").await;
    let again = ws(json!({"action":"create","id":"a"})).await.unwrap_err();
    assert!(again.contains("exists"), "{again}");
    assert!(ws(json!({"action":"undo","id":"a"})).await.is_err());

    fill(&s, "a", 2, "minecraft:stone").await;
    ws(json!({"action":"snapshot","id":"a","label":"three"})).await.unwrap();
    fill(&s, "a", 9, "minecraft:glass").await;
    assert_eq!(blocks(&s, "a").await, 10);
    ws(json!({"action":"undo","id":"a"})).await.unwrap();
    assert_eq!(blocks(&s, "a").await, 3);
    ws(json!({"action":"redo","id":"a"})).await.unwrap();
    assert_eq!(blocks(&s, "a").await, 10);
    ws(json!({"action":"restore","id":"a","label":"three"})).await.unwrap();
    assert_eq!(blocks(&s, "a").await, 3);
    ws(json!({"action":"undo","id":"a"})).await.unwrap();
    assert_eq!(blocks(&s, "a").await, 10);
    assert!(ws(json!({"action":"restore","id":"a","label":"nope"})).await.is_err());

    let dir = tmp.file("session");
    ws(json!({"action":"save_session","id":"a","path":dir})).await.unwrap();
    fill(&s, "a", 19, "minecraft:stone").await;
    // The schema says `overwrite` defaults to false, so unsaved work must not vanish.
    assert!(ws(json!({"action":"load_session","id":"a","path":dir})).await.is_err());
    assert_eq!(blocks(&s, "a").await, 20);
    ws(json!({"action":"load_session","id":"a","path":dir,"overwrite":true})).await.unwrap();
    assert_eq!(blocks(&s, "a").await, 10);
    ws(json!({"action":"load_session","id":"b","path":dir})).await.unwrap();
    assert_eq!(blocks(&s, "b").await, 10);

    let file = tmp.file("a.litematic");
    tool(&s, "export", json!({"workspace":"a","kind":"schematic","args":{"path":file}})).await.unwrap();
    ws(json!({"action":"open","id":"c","path":file})).await.unwrap();
    assert_eq!(blocks(&s, "c").await, 10);
    assert!(ws(json!({"action":"open","id":"c","path":file})).await.is_err());

    let note = ws(json!({"action":"post_note","id":"a","body":"ready","topic":"status","author":"me","meta":{"n":1}})).await.unwrap();
    assert_eq!((&note["author"], &note["meta"]["n"]), (&json!("me"), &json!(1)));
    let notes = ws(json!({"action":"list_notes","id":"a","topic":"status","limit":5})).await.unwrap();
    assert_eq!(notes["count"], 1);
    ws(json!({"action":"lineage","id":"a"})).await.unwrap();
    assert_eq!(ws(json!({"action":"list"})).await.unwrap()["workspaces"].as_array().unwrap().len(), 3);
    ws(json!({"action":"close","id":"a"})).await.unwrap();
    assert!(ws(json!({"action":"close","id":"a"})).await.is_err());
}

#[tokio::test]
async fn every_listed_action_and_kind_is_implemented() {
    let s = server();
    lamp(&s, "default").await;
    for def in s.list_tools() {
        let properties = &def.input_schema["properties"];
        for selector in ["action", "kind"] {
            // `workspace` has a `kind` too, but it is an option of `create`.
            if def.name == "workspace" && selector == "kind" {
                continue;
            }
            for choice in properties[selector]["enum"].as_array().into_iter().flatten() {
                let got = tool(&s, &def.name, json!({ selector: choice })).await;
                if let Err(e) = got {
                    // `close` comes before some of the others, which then have no workspace.
                    let known = !e.contains("unknown") || e.contains("unknown workspace \"default\"");
                    assert!(known && !e.contains("internal error"), "{} {choice}: {e}", def.name);
                }
            }
            if properties[selector]["enum"].is_array() {
                let bad = tool(&s, &def.name, json!({ selector: "no_such_thing" })).await.unwrap_err();
                assert!(bad.contains("no_such_thing"), "{bad}");
            }
        }
    }
}

#[tokio::test]
async fn simulation_through_the_sim_tool() {
    let s = server();
    lamp(&s, "w").await;
    let sim = |action: &str, args: Value| tool(&s, "sim", json!({"workspace":"w","action":action,"args":args}));
    let (lever, lamp) = (json!([0, 1, 0]), json!([1, 1, 0]));
    assert_eq!(sim("watch", json!({"name":"lamp","pins":[lamp]})).await.unwrap()["value"], 0);
    sim("poke", json!({"pos":lever})).await.unwrap();
    assert_eq!(sim("step", json!({"ticks":4})).await.unwrap()["advanced"], 4);
    assert_eq!(sim("read", json!({"pos":lamp})).await.unwrap()["bit"], true);
    sim("set_bus", json!({"pins":[lever],"value":0})).await.unwrap();
    assert_eq!(sim("step_until", json!({"watch":"lamp","equals":0,"max_ticks":20})).await.unwrap()["met"], true);
    assert_eq!(sim("read_bus", json!({"pins":[lamp, lever]})).await.unwrap()["bits"], json!([false, false]));
    assert_eq!(sim("machine_graph", json!({})).await.unwrap()["devices"][0]["pos"], lever);
    assert!(!sim("wave", json!({})).await.unwrap()["samples"].as_array().unwrap().is_empty());
    let state = tool(&s, "inspect", json!({"workspace":"w","kind":"sim_state"})).await.unwrap();
    assert_eq!(state["watches"]["lamp"]["value"], 0);
    // Reading a waveform does not clear it, whatever else is asked for.
    tool(&s, "inspect", json!({"workspace":"w","kind":"wave","clear":true})).await.ok();
    assert!(!sim("wave", json!({})).await.unwrap()["samples"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn batch_resolves_references_and_rolls_back() {
    let s = server();
    create(&s, "w", "schematic").await;
    let batch = |steps: Value, atomic: bool| tool(&s, "batch", json!({"workspace":"w","steps":steps,"atomic":atomic}));
    let note = |meta: Value| json!({"id":"n","op":"collab.post_note","args":{"body":"x","meta":meta}});
    let set = |pos: &str| json!({"op":"schematic.set_blocks","args":{"blocks":[{"pos":pos,"state":"minecraft:stone"}]}});

    let v = batch(json!([note(json!({"at":[[4,5,6]],"7":[7,7,7]})), set("$steps.n.meta.at.0"), set("$steps.n.meta.7")]), true).await.unwrap();
    assert_eq!(v["stepsExecuted"], 3);
    assert_eq!(blocks(&s, "w").await, 2);

    let bad = json!([{"op":"schematic.fill","args":{"min":[0,0,0],"max":[3,0,0],"state":"stone"}},{"op":"no.such","args":{}}]);
    assert!(batch(bad.clone(), true).await.unwrap_err().contains("rolled back"));
    assert_eq!(blocks(&s, "w").await, 2);
    assert!(batch(bad, false).await.is_err());
    assert_eq!(blocks(&s, "w").await, 6);
    for unresolved in ["$steps.missing.x", "$steps.n.meta.nope", "$prev.nope"] {
        let e = batch(json!([note(json!({})), set(unresolved)]), true).await.unwrap_err();
        assert!(e.contains("ref"), "{e}");
    }
    assert!(batch(json!([{"args":{}}]), true).await.is_err());
}

#[tokio::test]
async fn batch_references_cannot_grow_without_bound() {
    let s = server();
    create(&s, "w", "schematic").await;
    // Each step holds the previous one twice: 2^40 values if nothing stops it.
    let steps: Vec<Value> = (0..40)
        .map(|_| json!({"op":"collab.post_note","args":{"body":"x","meta":{"a":"$prev","b":"$prev"}}}))
        .collect();
    let e = tool(&s, "batch", json!({"workspace":"w","steps":steps})).await.unwrap_err();
    assert!(e.contains("too large"), "{e}");
}

#[tokio::test]
async fn exec_runs_scripts_and_undoes_failed_ones() {
    let s = server();
    create(&s, "w", "schematic").await;
    let exec = |args: Value| {
        let mut args = args;
        args["workspace"] = json!("w");
        tool(&s, "exec", args)
    };
    let fill = "nuc.schematic.fill({min:[0,0,0],max:[4,0,0],state:'stone'});";
    let v = exec(json!({"code":format!("{fill} console.log('hi', {{a:1}}); return {{n: 5}};")})).await.unwrap();
    assert_eq!((&v["return"]["n"], &v["opsCalled"], &v["logs"][0]), (&json!(5), &json!(1), &json!("hi {\"a\":1}")));
    assert_eq!(v["workspace"]["blocks"], 5);
    let clear = "nuc.schematic.fill({min:[0,0,0],max:[4,0,0],state:'air'});";
    assert!(exec(json!({"code":format!("{clear} throw new Error('stop');")})).await.unwrap_err().contains("stop"));
    // An operation's failure undoes the script even when the script catches it.
    assert!(exec(json!({"code":format!("{clear} try {{ nuc.call('no.such') }} catch (e) {{}}")})).await.is_err());
    assert_eq!(blocks(&s, "w").await, 5);
    for code in ["return {", "while(true){}", "const a=[]; while(true) a.push(new Array(1e5).fill(1));", "(function f(){f()})()", "return 1n;", "let a={}; a.a=a; return a;"] {
        assert!(exec(json!({"code":code,"timeout_ms":300})).await.is_err(), "{code}");
    }
    assert!(exec(json!({"code":"return 1","lang":"python"})).await.unwrap_err().contains("python"));
    assert_eq!(exec(json!({"code":"return 1"})).await.unwrap()["return"], 1);
}

#[tokio::test]
async fn long_calls_run_as_tasks() {
    let s = server();
    create(&s, "w", "schematic").await;
    let call = json!({"name":"exec","arguments":{"workspace":"w","async_task":true,
        "code":"nuc.schematic.fill({min:[0,0,0],max:[1,0,0],state:'stone'}); return 7;"}});
    let created = request(&s, "tools/call", call).await.result.unwrap();
    let id = created["task"]["taskId"].clone();
    let done = loop {
        let got = request(&s, "tasks/get", json!({"taskId":id})).await.result.unwrap();
        if got["status"] != "working" {
            break got;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!((&done["status"], &done["result"]["structuredContent"]["return"]), (&json!("completed"), &json!(7)));
    assert_eq!(blocks(&s, "w").await, 2);

    let call = json!({"name":"exec","arguments":{"workspace":"w","async_task":true,"timeout_ms":60000,
        "code":"nuc.schematic.fill({min:[0,0,0],max:[9,0,0],state:'stone'}); while(true){}"}});
    let created = request(&s, "tools/call", call).await.result.unwrap();
    let id = created["task"]["taskId"].clone();
    let cancelled = request(&s, "tasks/cancel", json!({"taskId":id})).await.result.unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    for _ in 0..200 {
        if tool(&s, "run", json!({"workspace":"w","op":"schematic.fill","args":{"min":[0,0,0],"max":[0,0,0],"state":"stone"}})).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(blocks(&s, "w").await, 2, "a cancelled script leaves no trace");
    assert!(request(&s, "tasks/get", json!({"taskId":"task_nope"})).await.error.is_some());
}

#[tokio::test]
async fn catalog_and_toolsets() {
    let s = server();
    let catalog = |args: Value| tool(&s, "catalog", args);
    let domains: BTreeSet<&str> = s.registry.all_ops().map(|o| o.domain).collect();
    let listed = catalog(json!({"action":"domains"})).await.unwrap();
    for d in &domains {
        assert!(listed.to_string().contains(&format!("\"{d}\"")), "{d}");
        let sdk = catalog(json!({"action":"sdk","domain":d})).await.unwrap();
        assert!(sdk["dts"].as_str().unwrap().contains(&format!("  {d}: {{")));
    }
    let found = catalog(json!({"action":"search","query":"fill","domain":"schematic","limit":3})).await.unwrap();
    assert_eq!(found["matches"][0]["name"], "schematic.fill");
    let described = catalog(json!({"action":"describe","ops":["schematic.fill","no.such"]})).await.unwrap();
    assert_eq!((&described["ops"][0]["name"], &described["missing"]), (&json!("schematic.fill"), &json!(["no.such"])));
    for bad in [
        json!({"action":"sdk","domain":"nope"}),
        json!({"action":"search","query":"fill","domain":"nope"}),
        json!({"action":"enable_toolset","domains":["nope"]}),
        json!({"action":"describe","ops":[5]}),
        json!({"action":"enable_toolset","domains":[5]}),
    ] {
        assert!(catalog(bad.clone()).await.is_err(), "{bad}");
    }

    let names = |s: &McpServer| s.list_tools().into_iter().map(|t| t.name).collect::<BTreeSet<_>>();
    assert_eq!(names(&s).len(), 8);
    let mut notes = s.subscribe_notifications();
    catalog(json!({"action":"enable_toolset","domains":["schematic"]})).await.unwrap();
    assert_eq!(notes.try_recv().unwrap().method, "notifications/tools/list_changed");
    assert!(names(&s).contains("schematic_fill"));
    create(&s, "w", "schematic").await;
    tool(&s, "schematic_fill", json!({"workspace":"w","min":[0,0,0],"max":[1,0,0],"state":"stone"})).await.unwrap();
    assert_eq!(blocks(&s, "w").await, 2);
    catalog(json!({"action":"disable_toolset","domains":["schematic"]})).await.unwrap();
    assert_eq!(names(&s).len(), 8);
}

#[tokio::test]
async fn hints_do_not_call_a_writing_tool_read_only() {
    let s = McpServer::new(ServerConfig { exposure: ExposureMode::Flat, ..Default::default() });
    let tools = s.list_tools();
    assert_eq!(tools.len(), 8 + s.registry.all_ops().count());
    let read_only = |name: &str| {
        let t = tools.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no {name}"));
        t.annotations.as_ref().unwrap()["readOnlyHint"] == true
    };
    for name in ["export", "export_schematic", "export_mesh", "export_render", "render_screenshot", "hdl_register_generator",
        "hdl_remove_generator", "collab_post_note", "sim_poke", "sim_step", "schematic_fill", "live_action", "ui_simulate", "slime_render_flight"] {
        assert!(!read_only(name), "{name} changes something");
    }
    for name in ["inspect", "schematic_palette", "sim_read", "hdl_drc", "catalog", "live_health"] {
        assert!(read_only(name), "{name} only reads");
    }
    for t in &tools {
        assert_eq!(t.input_schema["type"], "object", "{}", t.name);
    }
}

#[tokio::test]
async fn a_misplaced_argument_is_refused_not_ignored() {
    let s = server();
    create(&s, "default", "schematic").await;
    create(&s, "w", "schematic").await;
    let step = json!({"min":[0,0,0],"max":[1,0,0],"state":"stone"});
    // Falling back to the default workspace would edit the wrong one.
    assert!(tool(&s, "run", json!({"workspace":7,"op":"schematic.fill","args":step})).await.is_err());
    assert!(tool(&s, "run", json!({"workspace":"w","op":"schematic.fill","args":"{}"})).await.is_err());
    assert!(tool(&s, "workspace", json!({"action":"create","id":"w","overwrite":"yes"})).await.is_err());
    assert!(tool(&s, "batch", json!({"workspace":"w","steps":[],"atomic":"no"})).await.is_err());
    assert!(tool(&s, "inspect", json!({"workspace":"w","kind":"palette","limit":"9"})).await.is_err());
    assert_eq!(blocks(&s, "default").await, 0);
    let resp = request(&s, "tools/call", json!({"name":"workspace","arguments":[1]})).await;
    assert_eq!(resp.error.unwrap().code, -32602);
    assert!(tool(&s, "workspace", json!({"action":"create","id":"n","description":null})).await.is_ok());
}

#[tokio::test]
async fn inspect_arguments_are_all_in_its_schema() {
    let s = server();
    create(&s, "w", "hdl").await;
    let inspect = s.list_tools().into_iter().find(|t| t.name == "inspect").unwrap().input_schema;
    for args in [
        json!({"kind":"palette","top_n":3}),
        json!({"kind":"timing","top_n":3}),
        json!({"kind":"drc","limit":5,"include_internal":true}),
        json!({"kind":"slice","y":0,"limit":5}),
        json!({"kind":"box","min":[0,0,0],"max":[1,1,1],"limit":5}),
        json!({"kind":"chunks","live":false}),
        json!({"kind":"notes","topic":"t","limit":5}),
        json!({"kind":"history","agent_id":"a","limit":5}),
        json!({"kind":"stats"}),
        json!({"kind":"pins"}),
    ] {
        let mut args = args;
        args["workspace"] = json!("w");
        let mut errors = Vec::new();
        schema_errors(&inspect, &args, "inspect", &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        tool(&s, "inspect", args.clone()).await.unwrap_or_else(|e| panic!("{args}: {e}"));
    }
}

#[tokio::test]
async fn a_box_is_read_page_by_page() {
    let s = server();
    create(&s, "w", "schematic").await;
    fill(&s, "w", 9, "minecraft:stone").await;
    let (mut seen, mut cursor) = (BTreeSet::new(), Value::Null);
    for page in [4, 4, 2] {
        let args = json!({"workspace":"w","kind":"box","min":[0,0,0],"max":[20,0,0],"limit":4,"cursor":cursor});
        let v = tool(&s, "inspect", args).await.unwrap();
        assert_eq!(v["blocks"].as_array().unwrap().len(), page);
        seen.extend(v["blocks"].as_array().unwrap().iter().map(|b| b["pos"][0].as_i64().unwrap()));
        cursor = v["next_cursor"].clone();
    }
    assert_eq!((seen.len(), cursor), (10, Value::Null));
}

#[tokio::test]
async fn every_listed_resource_can_be_read() {
    let s = server();
    create(&s, "w", "hdl").await;
    let listed = request(&s, "resources/list", json!({})).await.result.unwrap();
    let uris: Vec<&str> = listed["resources"].as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap()).collect();
    assert!(uris.len() > 8);
    for uri in uris {
        let got = request(&s, "resources/read", json!({"uri":uri})).await;
        let got = got.result.unwrap_or_else(|| panic!("{uri}: {:?}", got.error));
        assert!(!got["contents"][0]["text"].as_str().unwrap().is_empty(), "{uri}");
    }
    for uri in ["nucleation://workspaces/w/chunks.json", "nucleation://sdk/sim.d.ts", "nucleation://catalog/hdl.json", "nucleation://blockpedia/lever"] {
        assert!(request(&s, "resources/read", json!({"uri":uri})).await.error.is_none(), "{uri}");
    }
    for uri in ["nucleation://sdk/nope.d.ts", "nucleation://catalog/nope.json", "nucleation://workspaces/nope/summary.json",
        "nucleation://workspaces/w/nope", "nucleation://workspaces/nope/notes.json", "nucleation://", "file:///etc/passwd", "skill://nope/SKILL.md",
        "skill://../../Cargo.toml", "nucleation://blockpedia/nope", ""] {
        let e = request(&s, "resources/read", json!({"uri":uri})).await.error;
        assert_eq!(e.unwrap_or_else(|| panic!("{uri:?} was served")).code, -32602, "{uri}");
    }
}
