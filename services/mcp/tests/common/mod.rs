//! One session that calls every registered operation with valid arguments.
//!
//! `every_operation.rs` runs it as is and checks the results; `hostile_input.rs` runs it again
//! with broken arguments before each call. A new operation has to be added here, or the first
//! of those fails.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use nucleation_mcp::{
    protocol::{JsonRpcRequest, JsonRpcResponse},
    McpServer,
};
use serde_json::{json, Value};

/// Where a call's file arguments live. Removed when the test ends.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nucleation-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn file(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub async fn request(server: &McpServer, method: &str, params: Value) -> JsonRpcResponse {
    server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(1)),
            method: method.into(),
            params: Some(params),
        })
        .await
        .expect("a request with an id gets a response")
}

/// `tools/call`, returning the structured content or the tool's error text.
pub async fn tool(server: &McpServer, name: &str, arguments: Value) -> Result<Value, String> {
    let resp = request(server, "tools/call", json!({ "name": name, "arguments": arguments })).await;
    if let Some(e) = resp.error {
        return Err(format!("JSON-RPC error {}: {}", e.code, e.message));
    }
    let result = resp.result.unwrap();
    if result["isError"] == true {
        return Err(result["content"][0]["text"].as_str().unwrap_or_default().to_string());
    }
    Ok(result["structuredContent"].clone())
}

/// One valid call: workspace, operation, arguments, and what must hold of the result.
pub struct Call {
    pub workspace: &'static str,
    pub op: &'static str,
    pub args: Value,
    pub check: fn(&Value) -> bool,
}

pub const WORKSPACES: [(&str, &str); 10] = [
    ("land", "schematic"),
    ("other", "schematic"),
    ("lamp", "schematic"),
    ("flyer", "schematic"),
    ("board", "hdl"),
    ("bus", "hdl"),
    ("source", "hdl"),
    ("sink", "hdl"),
    ("layout", "hdl"),
    ("reg", "hdl"),
];

const LEVER: &str = "minecraft:lever[face=floor,facing=east,powered=false]";
const WALL_LEVER: &str = "minecraft:lever[face=wall,facing=west,powered=false]";
const REPEATER: &str = "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]";

/// Lever -> concrete -> repeater -> dust, `bits` high, two blocks apart.
fn buffer_cells(bits: i32) -> Vec<Value> {
    let mut cells = Vec::new();
    for bit in 0..bits {
        let y = bit * 2;
        for (pos, state) in [
            ([0, y, 0], WALL_LEVER),
            ([1, y, 0], "minecraft:light_gray_concrete"),
            ([2, y - 1, 0], "minecraft:glass"),
            ([2, y, 0], REPEATER),
            ([3, y - 1, 0], "minecraft:glass"),
            ([3, y, 0], "minecraft:redstone_wire"),
        ] {
            cells.push(json!({ "pos": pos, "state": state }));
        }
    }
    cells
}

/// The story, in order: later calls rely on what earlier ones built.
pub fn story(tmp: &Path) -> Vec<Call> {
    let mut calls = Vec::new();
    let mut add = |workspace, op, args, check| calls.push(Call { workspace, op, args, check });
    let file = |name: &str| tmp.join(name).display().to_string();
    std::fs::write(
        tmp.join("tetra.obj"),
        "v 0 0 0\nv 4 0 0\nv 0 4 0\nv 0 0 4\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n",
    )
    .unwrap();

    // Building.
    add("land", "schematic.fill", json!({"min":[0,0,0],"max":[15,0,15],"state":"minecraft:grass_block[snowy=false]"}), |v| v["filled"] == 256);
    add("land", "schematic.set_blocks", json!({"blocks":[{"pos":[0,1,0],"state":"minecraft:stone"},{"pos":[5,1,5],"state":"minecraft:oak_log[axis=y]"}]}), |v| v["updated"] == 2);
    add("land", "schematic.query_box", json!({"min":[0,0,0],"max":[15,4,15],"limit":10}), |v| v["total_in_box"] == 258 && v["blocks"].as_array().unwrap().len() == 10);
    add("land", "schematic.slice", json!({"y":1,"limit":5}), |v| v["total_on_layer"] == 2);
    add("land", "schematic.palette", json!({"top_n":2}), |v| v["total_blocks"] == 258);
    add("land", "terrain.sample", json!({"x":5,"z":5}), |v| v["height"] == 1);
    add("land", "terrain.heightmap", json!({"min":[0,0,0],"max":[1,8,1],"step":1}), |v| v["heights"] == json!([[1, 0], [0, 0]]));
    add("land", "spatial.clearance", json!({"min":[0,1,0],"max":[3,3,3],"limit":4}), |v| v["count"] == 1);
    add("land", "terrain.conform", json!({"min":[8,0,8],"max":[9,6,9],"target_y":3,"block":"minecraft:dirt"}), |v| v["placed"] == 12);
    add("land", "terrain.carve_spline", json!({"points":[[8,2,8],[9,2,9]],"radius":0.6}), |v| v.is_object());
    add("land", "building.extrude_path", json!({"points":[[0,10,0],[6,12,0],[12,10,0]],"radius":1.5,"block":"minecraft:stone"}), |v| v.is_object());
    add("land", "building.scatter", json!({"min":[0,0,0],"max":[15,6,15],"density":0.5,"seed":7,"block":"minecraft:poppy"}), |v| v.is_object());
    add("land", "building.facade", json!({"min":[20,0,0],"max":[32,10,0],"block":"minecraft:bricks","window":"minecraft:glass","bay":4,"floor_height":5}), |v| v.is_object());
    add("land", "building.shape", json!({"shape":"sphere","center":[40,8,8],"radius":4,"block":"minecraft:stone","hollow":1}), |v| v["blocks"].as_u64() > Some(0));
    add("land", "building.transform", json!({"op":"translate","offset":[1,0,0]}), |v| v["blocks"].as_u64() > Some(0));
    add("land", "blockpedia.lookup", json!({"block":"minecraft:lever"}), |v| v["id"] == "minecraft:lever");
    add("land", "export.schematic", json!({"path":file("land.litematic")}), |v| v["bytes"].as_u64() > Some(0));
    add("other", "schematic.load", json!({"path":file("land.litematic")}), |v| v["blocks"].as_u64() > Some(0));
    add("other", "schematic.diff", json!({"other_workspace":"land","sample_limit":3}), |v| v["identical"] == true);
    add("other", "schematic.paste_workspace", json!({"source_workspace":"land","offset":[0,40,0],"skip_air":true}), |v| v["pasted"].as_u64() > Some(0));
    add("other", "sdf.generate", json!({"expr":"length(p) - 4","bounds":{"min":[-5,-5,-5],"max":[5,5,5]},"mode":"apply","material":"minecraft:stone"}), |v| v["blocks"].as_u64() > Some(0));
    add("other", "voxelize.mesh", json!({"path":file("tetra.obj"),"size":8,"block":"minecraft:stone","offset":[80,0,0],"replace_world":false}), |v| v["triangles"] == 4);

    // Scene layers and coordination.
    add("other", "scene.group", json!({"name":"line","offset":[0,90,0]}), |v| v.is_object());
    add("other", "scene.object", json!({"name":"car","parent":"line","blocks":[{"pos":[0,0,0],"state":"minecraft:glass"}],"pivot":[0.5,0.5,0.5]}), |v| v.is_object());
    add("other", "scene.update", json!({"name":"car","offset":[2,0,0],"visible":true}), |v| v.is_object());
    add("other", "scene.camera", json!({"name":"cam","position":[10,100,10],"target":[0,90,0],"fov":60}), |v| v.is_object());
    add("other", "scene.extract", json!({"name":"ball","min":[70,0,-10],"max":[90,10,10]}), |v| v.is_object());
    add("other", "scene.list", json!({}), |v| v["objects"].as_array().unwrap().len() == 3 && v["cameras"]["cam"]["fov"] == 60.0);
    add("other", "scene.remove", json!({"name":"cam"}), |v| v.is_object());
    add("other", "scene.flatten", json!({}), |v| v["objects"] == json!([]));
    add("land", "collab.reserve", json!({"name":"rail","agent":"rail","min":[100,0,0],"max":[101,1,1]}), |v| v.is_object());
    add("land", "collab.post_note", json!({"body":"ready","topic":"status","author":"tester","meta":{"a":1}}), |v| v["body"] == "ready");
    add("land", "collab.list_notes", json!({"topic":"status","limit":5}), |v| v["count"] == 1);
    add("land", "collab.workspaces", json!({}), |v| v["count"] == 10);
    add("other", "collab.lineage", json!({}), |v| v["dependsOn"].as_array().unwrap().len() == 1);
    add("land", "collab.merge", json!({"source_workspace":"other","expected_revision":999_999,"dry_run":true}), |_| true);

    // A lamp on a lever, live.
    add("lamp", "schematic.set_blocks", json!({"blocks":[
        {"pos":[-4,0,8],"state":"minecraft:stone"},
        {"pos":[-4,1,8],"state":LEVER},
        {"pos":[-3,1,8],"state":"minecraft:redstone_lamp[lit=false]"}]}), |v| v["updated"] == 3);
    let (lever, lamp) = (json!([-4, 1, 8]), json!([-3, 1, 8]));
    add("lamp", "sim.load", json!({"settle_ticks":4}), |v| v["loaded"] == true);
    add("lamp", "sim.watch", json!({"name":"lamp","pins":[lamp]}), |v| v["value"] == 0);
    add("lamp", "sim.poke", json!({"pos":lever,"action":"use"}), |v| v["state"].as_str().unwrap().contains("powered=true"));
    add("lamp", "sim.step", json!({"ticks":4,"fast":false}), |v| v["advanced"] == 4 && v["watches"]["lamp"]["value"] == 1);
    add("lamp", "sim.step_until", json!({"watch":"lamp","equals":1,"max_ticks":10}), |v| v["met"] == true);
    add("lamp", "sim.read", json!({"pos":lamp}), |v| v["bit"] == true);
    add("lamp", "sim.read_bus", json!({"pins":[lamp]}), |v| v["value"] == 1);
    add("lamp", "sim.set_bus", json!({"pins":[lever],"value":0,"settle_ticks":8}), |v| v["toggled"] == 1);
    add("lamp", "sim.wave", json!({"limit":50}), |v| !v["samples"].as_array().unwrap().is_empty());
    add("lamp", "sim.machine_graph", json!({}), |v| v["devices"][0]["pos"] == json!([-4, 1, 8]));
    add("lamp", "sim.wire_plans", json!({"enabled":true}), |v| v["enabled"] == true);
    add("lamp", "sim.sequence", json!({"steps":[{"pins":[lever],"value":1,"ticks":4,"sample":[lamp],"expect":1},{"pins":[lever],"value":0,"ticks":8}]}), |v| v["passed"] == true);
    add("lamp", "sim.pulse", json!({"drives":[{"pins":[lever],"value":1}],"probes":[{"name":"input","pins":[lever],"rise":0,"value":1}],"width":6,"horizon":9,"vcd":true}), |v| v["passed"] == true);
    add("lamp", "sim.test_cycles", json!({"pos":lever,"probes":[lamp],"intervals":[10,10],"cycles":3}), |v| v["samples"].as_array().unwrap().len() == 6);
    add("lamp", "sim.step_until", json!({"quiescent":true,"max_ticks":100}), |v| v["met"] == true);
    add("lamp", "sim.compile_settled", json!({"inputs":[lever],"probes":[lamp]}), |v| v["inputs"] == 1);
    add("lamp", "sim.eval_settled", json!({"handle":"$handle","rows":["0","1"]}), |v| v["strengths"] == json!(["0", "f"]));
    add("lamp", "sim.fast_analyze", json!({"actions":[lever],"sample_ticks":20}), |v| v["stats"].is_object());
    add("lamp", "sim.fast_optimize", json!({"actions":[lever],"warmup_ticks":20}), |v| v["optimized"].is_boolean());

    // Panels.
    let panel = json!({"id":"tower","title":"Tower",
        "controls":[{"kind":"range","id":"n","label":"Height","min":1,"max":10,"default":4}],
        "presets":[{"label":"Small","values":{"n":1}}],
        "actions":[
            {"id":"draw","mode":"build","label":"Draw","code":"nuc.schematic.fill({min:[0,20,0],max:[0,19+params.n,0],state:'glass'});return {n:params.n};"},
            {"id":"flip","mode":"simulation","label":"Flip","code":"nuc.sim.poke({pos:[-4,1,8]});return {n:1};"}],
        "outputs":[{"kind":"value","label":"N","id":"n"}]});
    add("lamp", "ui.define", panel, |v| v["version"].is_string());
    add("lamp", "ui.get", json!({"id":"tower"}), |v| v["title"] == "Tower");
    add("lamp", "ui.list", json!({}), |v| v["panels"].as_array().unwrap().len() == 1);
    add("lamp", "ui.build", json!({"id":"tower","action":"draw","values":{"n":3}}), |v| v["blocks"] == 3);
    add("lamp", "ui.simulate", json!({"id":"tower","action":"flip"}), |v| v["outputs"]["n"] == 1);
    add("lamp", "ui.remove", json!({"id":"tower"}), |v| v.is_object());

    // A flying machine: drawn, weighed, flown and docked.
    let launch = json!({"kind":"update","pos":[-1,1,0]});
    add("flyer", "slime.from_layers", json!({"view":"front","layers":[["<O >S S S","S S <S >O"]],"origin":[0,0,0],"require_movable":true}), |v| v["placed"] == 8);
    add("flyer", "slime.inspect", json!({"view":"front"}), |v| v["blocks"] == 8);
    add("flyer", "slime.push_preview", json!({"pos":[1,1,0]}), |v| v["max_load"] == 4);
    add("flyer", "slime.optimize_adhesion", json!({"trigger":launch,"ticks":60}), |v| v["after"]["verdict"] == "flying");
    add("flyer", "slime.test_flight", json!({"trigger":launch,"ticks":60}), |v| v["displacement"] == json!([6, 0, 0]));
    add("flyer", "slime.diagnose", json!({"trigger":launch,"ticks":60}), |v| v["healthy"] == true);
    add("flyer", "slime.solve_docks", json!({"direction":"east","distance":6,"min":[0,0,0],"max":[3,1,0]}), |v| v["blocks"].as_array().unwrap().len() == 2);
    add("flyer", "slime.place_module", json!({"module":"docking_station","origin":[0,0,10],"distance":6}), |v| v["blocked"] == 0);

    // HDL: wires, tiles and generators.
    add("board", "hdl.add_input", json!({"name":"a","pos":[0,1,0]}), |v| v["name"] == "a");
    add("board", "hdl.route_path", json!({"label":"w","points":[[0,1,0],[24,1,0]],"first":true,"last":true}), |v| v.is_object());
    add("board", "hdl.or_into", json!({"label":"o","points":[[10,1,8],[10,1,2]],"target":[10,1,0]}), |v| v.is_object());
    add("board", "hdl.equalize_delay", json!({"start":[1,1,0],"dx":1,"dz":0,"extra_gt":2}), |v| v["added_gt"].is_u64());
    add("board", "hdl.put_block", json!({"pos":[0,20,0],"state":"minecraft:stone","label":"mark"}), |v| v["ok"] == true);
    add("board", "hdl.glow_riser_up", json!({"label":"up","x":0,"z":40,"y_lo":1,"y_hi":9,"entry_from":"west","exit_to":"east"}), |v| v["delay_gt"].is_u64());
    add("board", "hdl.glass_tower_up", json!({"label":"tower","x":20,"z":40,"y_lo":1,"y_hi":9,"entry_from":"west","exit_to":"east"}), |v| v["delay_gt"].is_u64());
    add("board", "hdl.spiral_drop_down", json!({"label":"down","x":40,"z":40,"y_lo":1,"y_hi":9,"entry_from":"west","exit_to":"east"}), |v| v["delay_gt"].is_u64());
    add("board", "hdl.vertical_bus", json!({"prefix":"v","lanes":[[60,40,1,9],[60,48,1,9]],"entry_from":"west","exit_to":"east"}), |v| v["entries"].as_array().unwrap().len() == 2);
    add("board", "hdl.place_tile", json!({"name":"buf","origin":[0,1,80],"cells":buffer_cells(2),"inputs":{"a":[[0,0,0],[0,2,0]]},"outputs":{"y":[[3,0,0],[3,2,0]]},"rotate_y":90}), |v| v.is_object());
    add("board", "hdl.export_port", json!({"name":"y","direction":"out","from_instance":"buf","from_port":"y"}), |v| v["width"] == 2);
    add("board", "hdl.pins", json!({}), |v| v["outputs"]["y"].as_array().unwrap().len() == 2);
    add("board", "hdl.drc", json!({"limit":10}), |v| v["clean"].is_boolean());
    add("board", "hdl.timing", json!({"top_n":3}), |v| v["nets"].as_u64() > Some(0));
    add("board", "sim.load", json!({"generated_board":true}), |v| v["loaded"] == true);
    add("board", "sim.trace_net", json!({"label":"w"}), |v| v["total"].as_u64() > Some(0));
    add("board", "hdl.register_generator", json!({"name":"dot","description":"one block","params_schema":{},"code":"return {cells:[cell(0,0,0,'minecraft:stone')]};"}), |v| v["name"] == "dot");
    add("board", "hdl.list_generators", json!({}), |v| v["count"] == 1);
    add("board", "hdl.get_generator", json!({"name":"dot"}), |v| v["code"].is_string());
    add("board", "hdl.generate", json!({"generator":"dot","name":"d0","origin":[0,60,0],"params":{"k":1}}), |v| v["generator"] == "dot");
    add("board", "hdl.remove_generator", json!({"name":"dot"}), |v| v["removed"] == "dot");

    // HDL: buses, macros and synthesis.
    add("bus", "hdl.plan_bus", json!({"prefix":"b","from":[[0,1,0],[0,3,0]],"to":[[20,1,0],[20,3,0]]}), |v| v["bits"] == 2);
    add("bus", "hdl.route_bus", json!({"prefix":"b","from":[[0,1,0],[0,3,0]],"to":[[20,1,0],[20,3,0]]}), |v| v["bits"] == 2);
    add("source", "hdl.place_tile", json!({"name":"t","cells":buffer_cells(2),"inputs":{"a":[[0,0,0],[0,2,0]]},"outputs":{"y":[[3,0,0],[3,2,0]]}}), |v| v.is_object());
    add("source", "hdl.export_port", json!({"name":"y","direction":"out","pins":[[3,0,0],[3,2,0]]}), |v| v["width"] == 2);
    add("source", "hdl.export_port", json!({"name":"a","direction":"in","pins":[[0,0,0],[0,2,0]]}), |v| v["width"] == 2);
    add("source", "hdl.audit_repeaters", json!({"test_levers":[[4,5,0]],"keep":[[3,0,0]]}), |v| v["tested_vectors"].is_u64());
    add("sink", "hdl.place_workspace", json!({"name":"child","source_workspace":"source","include_instance_ports":true}), |v| v["source_workspace"] == "source");
    add("sink", "hdl.sync_workspace", json!({"instance":"child"}), |v| v["synced_to_rev"].is_u64());
    add("sink", "hdl.export_port", json!({"name":"d","direction":"in","pins":[[0,0,0],[0,2,0]]}), |v| v["width"] == 2);
    let plan = json!({"macros":[{"name":"logic","workspace":"source"},{"name":"reg","workspace":"sink","group":1}],"buses":[{"name":"wb","from":"logic.y","to":"reg.d"}]});
    add("layout", "hdl.plan_layout", plan.clone(), |v| v["attempted"] == 4);
    add("layout", "hdl.apply_layout", plan, |v| v["placements"].as_object().unwrap().len() == 2);
    let blif = ".model and2\n.inputs a b\n.outputs y\n.names a b y\n11 1\n.end\n";
    add("reg", "hdl.plan_synth", json!({"blif":blif,"name":"and2","policy":"allow_default"}), |v| v["allowed"] == true);
    add("reg", "hdl.apply_synth", json!({"blif":blif,"name":"and2","policy":"allow_default"}), |v| v["applied"] == true);
    // One locked repeater. The clock lever is off, so the torch holds the lock.
    let mut latch = Vec::new();
    for (pos, state) in [
        ([0, 1, 2], WALL_LEVER),
        ([1, 1, 2], "minecraft:light_gray_concrete"),
        ([2, 1, 2], "minecraft:redstone_wall_torch[facing=east,lit=true]"),
        ([3, 1, 2], "minecraft:redstone_wire"),
        ([3, 1, 1], "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]"),
        ([0, 1, 0], LEVER),
        ([1, 1, 0], REPEATER),
        ([2, 1, 0], "minecraft:redstone_wire"),
        ([3, 1, 0], REPEATER),
        ([4, 1, 0], "minecraft:redstone_wire"),
    ] {
        latch.push(json!({ "pos": [pos[0], 0, pos[2]], "state": "minecraft:light_gray_concrete" }));
        latch.push(json!({ "pos": pos, "state": state }));
    }
    add("bus", "hdl.place_tile", json!({"name":"latch","origin":[0,0,200],"cells":latch}), |v| v.is_object());
    add("bus", "hdl.measure_register", json!({"clock":[0,1,202],"data":[[0,1,200]],"storage":[[3,1,200]],"q":[[4,1,200]],"period_gt":32,"high_gt":12,"hold_gt":20}), |v| v["pass"] == true);
    add("bus", "sim.load", json!({"generated_board":true}), |v| v["loaded"] == true);
    add("bus", "sim.compile_clocked", json!({"inputs":[[0,1,200]],"clock":[0,1,202],"probes":[[4,1,200]]}), |v| v["storage_elements"] == 1);
    add("bus", "sim.run_clocked", json!({"handle":"$handle","rows":["1","0"],"reset":true}), |v| v["strengths"].as_array().unwrap().len() == 2);

    // A server that is not there: the live operations must say so, quickly.
    for (op, extra) in [
        ("live.health", json!({})),
        ("live.regions", json!({})),
        ("live.probes", json!({"region":"r"})),
        ("live.vcd", json!({"region":"r"})),
        ("live.action", json!({"region":"r","action":"step","ticks":1})),
    ] {
        let mut args = extra;
        args["url"] = json!("http://127.0.0.1:9");
        add("land", op, args, |_| true);
    }
    calls
}

/// Operations that need a resource pack or a GPU, which a test machine may not have.
pub const NEEDS_PACK: [&str; 4] = ["export.mesh", "export.render", "render.screenshot", "slime.render_flight"];

/// What a JSON Schema says is wrong with `v`: enough of the language for our own schemas, plus
/// one stricter rule, that an object with named properties has no others.
pub fn schema_errors(schema: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
    for key in ["anyOf", "oneOf"] {
        if let Some(options) = schema[key].as_array() {
            let ok = options.iter().any(|option| {
                let mut errors = Vec::new();
                schema_errors(option, v, at, &mut errors);
                errors.is_empty()
            });
            if !ok {
                out.push(format!("{at}: {v} matches none of {key}"));
            }
        }
    }
    let is = |t: &str| match t {
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        "null" => v.is_null(),
        other => panic!("{at}: unknown schema type {other:?}"),
    };
    let typed = match &schema["type"] {
        Value::String(t) => is(t),
        Value::Array(ts) => ts.iter().any(|t| is(t.as_str().unwrap())),
        _ => true,
    };
    if !typed {
        out.push(format!("{at}: {v} is not {}", schema["type"]));
        return;
    }
    if schema["enum"].as_array().is_some_and(|options| !options.contains(v)) {
        out.push(format!("{at}: {v} is not one of {}", schema["enum"]));
    }
    if let Some(n) = v.as_f64() {
        if schema["minimum"].as_f64().is_some_and(|lo| n < lo) || schema["maximum"].as_f64().is_some_and(|hi| n > hi) {
            out.push(format!("{at}: {v} is out of range"));
        }
    }
    if let Some(items) = v.as_array() {
        let n = items.len() as u64;
        if schema["minItems"].as_u64().is_some_and(|lo| n < lo) || schema["maxItems"].as_u64().is_some_and(|hi| n > hi) {
            out.push(format!("{at}: {n} items is out of range"));
        }
        for (i, item) in items.iter().enumerate() {
            schema_errors(&schema["items"], item, &format!("{at}[{i}]"), out);
        }
    }
    if let Some(fields) = v.as_object() {
        for key in schema["required"].as_array().into_iter().flatten() {
            if !fields.contains_key(key.as_str().unwrap()) {
                out.push(format!("{at}: missing {key}"));
            }
        }
        for (key, value) in fields {
            let here = format!("{at}.{key}");
            if let Some(property) = schema["properties"].get(key) {
                schema_errors(property, value, &here, out);
            } else if schema["additionalProperties"].is_object() {
                schema_errors(&schema["additionalProperties"], value, &here, out);
            } else if schema["properties"].is_object() || schema["additionalProperties"] == false {
                out.push(format!("{here} is not in the schema"));
            }
        }
    }
}
