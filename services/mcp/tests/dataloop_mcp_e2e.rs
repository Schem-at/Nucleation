//! End-to-end verification for `nucleation-mcp` (100% data-driven HDL):
//! Speaks raw MCP 2026-07-28 JSON-RPC 2.0 requests to `McpServer` to:
//! 1. Verify handshake, Skills over MCP (`SEP-2640`), Tasks (`2026 GA`), Resources, and Compact/Flat modes
//! 2. Register pure-JS dynamic hardware generators (`repeater_latch` & `xor_unit`), test generator CRUD,
//!    and verify `hdl.place_tile` with inline cells (`rotate_y`) and generic `.schem` files on disk
//! 3. Build a complete 8-bit Repeater-Latch + 8-bit XOR closed feedback dataloop using ONLY MCP tool calls
//! 4. Confirm atomic rollback on collisions, `0` crosstalk DRC, and `TimingBudget`
//! 5. Simulate the dataloop live in `mc-tick` across 4 clock pulses (`0x55 -> 0x66 -> 0x69 -> 0x00` bit-exact!)
//! 6. Save/reload disk session checkpoints, diff workspaces, and export `.litematic`, `.glb`, and `.png` (+ Kitty APC).

use nucleation_mcp::{
    protocol::{ExposureMode, JsonRpcRequest, EXT_SKILLS, EXT_TASKS, PROTOCOL_VERSION},
    McpServer, ServerConfig,
};
use serde_json::{json, Value};

const REPEATER_LATCH_GEN_JS: &str = r#"
const width = params.width || 8;
if (width < 1 || width > 8) throw new Error("width must be 1..=8");
const cells = [];
const d = [];
const q = [];
const put = (x, y, z, st) => cells.push(cell(x, y, z, st));
const onGlass = (x, y, z, st) => { put(x, y - 1, z, "minecraft:glass"); put(x, y, z, st); };

for (let i = 0; i < width; i++) {
  const y = 2 * i + 1;
  onGlass(0, y, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
  onGlass(1, y, 0, "minecraft:repeater[facing=west,delay=4,locked=false,powered=false]");
  onGlass(2, y, 0, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]");
  onGlass(3, y, 0, "minecraft:repeater[facing=west,delay=4,locked=false,powered=false]");
  onGlass(4, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
  onGlass(5, y, 0, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]");
  // Side lock repeater pointing north into storage repeater (4, y, 0)
  onGlass(4, y, 1, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
  d.push([0, y, 0]);
  q.push([5, y, 0]);
}

// Enable inverter (en=0 => lock=1 LOCKED; en=1 => lock=0 TRANSPARENT)
onGlass(0, 1, 2, "minecraft:lever[face=floor,facing=east,powered=false]");
onGlass(1, 1, 2, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
put(2, 1, 2, "minecraft:orange_concrete");
put(3, 1, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");

// 2x1 alternating glowstone/glass upward ladder driving all bit lock repeaters
for (let i = 0; i < width; i++) {
  const y = 2 * i + 1;
  put(4, y - 1, 2, i === 0 ? "minecraft:glass" : "minecraft:glowstone");
  put(4, y, 2, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]");
  if (i + 1 < width) {
    put(4, y, 3, "minecraft:glowstone");
    put(4, y + 1, 3, "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]");
  }
}

return { cells, inputs: { d, en: [[0, 1, 2]] }, outputs: { q } };
"#;

const XOR_UNIT_GEN_JS: &str = r#"
function generate(params) {
  const width = params.width || 8;
  const cells = [];
  const a = [];
  const b = [];
  const yPins = [];
  const put = (x, y, z, st) => cells.push(cell(x, y, z, st));
  const onGlass = (x, y, z, st) => { put(x, y - 1, z, "minecraft:glass"); put(x, y, z, st); };
  const DUST = "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";

  for (let i = 0; i < width; i++) {
    const y = 2 * i + 1;
    // A rail (z = 0)
    onGlass(0, y, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
    onGlass(1, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    for (let x = 2; x <= 6; x++) onGlass(x, y, 0, DUST);
    onGlass(7, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    onGlass(8, y, 0, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
    onGlass(9, y, 0, DUST);

    // B rail (z = 6)
    onGlass(0, y, 6, "minecraft:lever[face=floor,facing=east,powered=false]");
    onGlass(1, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    for (let x = 2; x <= 6; x++) onGlass(x, y, 6, DUST);
    onGlass(7, y, 6, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    onGlass(8, y, 6, "minecraft:comparator[facing=west,mode=subtract,powered=false]");
    onGlass(9, y, 6, DUST);

    // Planar De Morgan AND subcircuit (z = 1..5): A & B = ~(~A | ~B)
    onGlass(2, y, 1, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");
    put(2, y, 2, "minecraft:orange_concrete");
    put(3, y, 2, "minecraft:redstone_wall_torch[facing=east,lit=true]");
    onGlass(4, y, 2, DUST);

    onGlass(2, y, 5, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
    put(2, y, 4, "minecraft:orange_concrete");
    put(3, y, 4, "minecraft:redstone_wall_torch[facing=east,lit=true]");
    onGlass(4, y, 4, DUST);

    onGlass(4, y, 3, DUST);
    onGlass(5, y, 3, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    put(6, y, 3, "minecraft:orange_concrete");
    put(7, y, 3, "minecraft:redstone_wall_torch[facing=east,lit=true]");
    onGlass(8, y, 3, DUST);
    onGlass(8, y, 2, DUST);
    onGlass(8, y, 1, "minecraft:repeater[facing=south,delay=1,locked=false,powered=false]");
    onGlass(8, y, 4, DUST);
    onGlass(8, y, 5, "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]");

    // Wire-OR both subtract outputs along x = 10 -> isolated output at (12, y, 0)
    for (let z = 0; z <= 6; z++) onGlass(10, y, z, DUST);
    onGlass(11, y, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]");
    onGlass(12, y, 0, DUST);

    a.push([0, y, 0]);
    b.push([0, y, 6]);
    yPins.push([12, y, 0]);
  }
  return { cells, inputs: { a, b }, outputs: { y: yPins } };
}
"#;

async fn rpc(server: &McpServer, id: u64, method: &str, params: Option<Value>) -> Value {
    let resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: method.into(),
            params,
        })
        .await
        .expect("expected JSON-RPC response");
    if let Some(err) = resp.error {
        panic!("JSON-RPC error on {method}: {} ({})", err.message, err.code);
    }
    resp.result.expect("missing result")
}

async fn call_tool(server: &McpServer, id: u64, name: &str, arguments: Value) -> Value {
    let res = rpc(
        server,
        id,
        "tools/call",
        Some(json!({ "name": name, "arguments": arguments })),
    )
    .await;
    if res.get("isError").and_then(Value::as_bool) == Some(true) {
        panic!("tool `{name}` returned error: {res}");
    }
    res.get("structuredContent")
        .cloned()
        .expect("tool should return structuredContent")
}

#[tokio::test]
async fn mcp_protocol_skills_discovery_and_flat_exposure() {
    let server = McpServer::new(ServerConfig::default());
    let mut nrx = server.subscribe_notifications();

    // 1. Initialize handshake
    let init = rpc(
        &server,
        1,
        "initialize",
        Some(json!({ "protocolVersion": PROTOCOL_VERSION })),
    )
    .await;
    assert_eq!(init["protocolVersion"], PROTOCOL_VERSION);
    assert!(init["capabilities"]["extensions"].get(EXT_SKILLS).is_some());
    assert!(init["capabilities"]["extensions"].get(EXT_TASKS).is_some());

    // 2. Compact mode exposes exactly 8 core tools
    let tools = rpc(&server, 2, "tools/list", None).await;
    let tool_arr = tools["tools"].as_array().unwrap();
    assert_eq!(tool_arr.len(), 8);

    // 3. Skills over MCP (SEP-2640)
    let skills = rpc(&server, 3, "skills/list", None).await;
    let names: Vec<&str> =
        skills["skills"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["redstone-hdl", "mc-tick-debug", "voxel-studio", "code-mode", "slimestone"]);
    let hdl_skill = rpc(&server, 4, "skills/get", Some(json!({ "name": "redstone-hdl" }))).await;
    let files = hdl_skill["files"].as_array().unwrap();
    for path in ["SKILL.md", "REFERENCE.md", "examples/branch-and-timing.js"] {
        assert!(files.iter().any(|f| f["path"] == path), "missing {path}");
    }
    let skill_md = rpc(
        &server,
        5,
        "resources/read",
        Some(json!({ "uri": "skill://code-mode/SKILL.md" })),
    )
    .await;
    assert!(skill_md["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("QuickJS"));
    let dir = rpc(
        &server,
        6,
        "resources/directory/read",
        Some(json!({ "uri": "skill://code-mode/" })),
    )
    .await;
    assert_eq!(dir["entries"].as_array().unwrap().len(), 2);

    // 4. Progressive SDK + dynamic toolset promotion (`notifications/tools/list_changed`)
    let sdk = rpc(
        &server,
        7,
        "resources/read",
        Some(json!({ "uri": "nucleation://sdk/hdl.d.ts" })),
    )
    .await;
    let dts = sdk["contents"][0]["text"].as_str().unwrap();
    assert!(dts.contains("place_tile"));
    assert!(dts.contains("register_generator"));
    assert!(dts.contains("generate"));
    for op in ["plan_layout", "apply_layout", "plan_bus", "vertical_bus"] {
        assert!(dts.contains(op), "missing {op}");
    }
    assert!(!dts.contains("place_alu"), "hardcoded place_alu must be removed");
    assert!(!dts.contains("place_pipe_reg"), "hardcoded place_pipe_reg must be removed");

    let _ = call_tool(
        &server,
        8,
        "catalog",
        json!({ "action": "enable_toolset", "domains": ["hdl"] }),
    )
    .await;
    let note = nrx.try_recv().expect("expected list_changed notification");
    assert_eq!(note.method, "notifications/tools/list_changed");
    let expanded = rpc(&server, 9, "tools/list", None).await;
    assert!(expanded["tools"].as_array().unwrap().len() >= 20);

    // 5. Blockpedia resource lookup
    let rep = rpc(
        &server,
        10,
        "resources/read",
        Some(json!({ "uri": "nucleation://blockpedia/repeater" })),
    )
    .await;
    assert!(rep["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("minecraft:repeater"));

    // 6. Flat mode (`openai/mcpfs`) exposes every op directly upfront
    let flat_srv = McpServer::new(ServerConfig {
        exposure: ExposureMode::Flat,
        initial_toolsets: Vec::new(),
        state_dir: None,
    });
    let flat_tools = rpc(&flat_srv, 1, "tools/list", None).await;
    assert!(flat_tools["tools"].as_array().unwrap().len() > 30);
}

#[tokio::test]
async fn milestone1_build_drc_simulate_and_export_8bit_dataloop_via_mcp_only() {
    let server = McpServer::new(ServerConfig::default());

    // 1. Register dynamic generators + test CRUD ops
    let reg_latch = call_tool(
        &server,
        1,
        "run",
        json!({
            "op": "hdl.register_generator",
            "args": {
                "name": "repeater_latch",
                "description": "N-bit 2Y-pitch repeater-lock latch",
                "params_schema": { "type": "object", "properties": { "width": { "type": "integer", "default": 8 } } },
                "code": REPEATER_LATCH_GEN_JS
            }
        }),
    )
    .await;
    assert_eq!(reg_latch["name"], "repeater_latch");

    let reg_xor = call_tool(
        &server,
        2,
        "run",
        json!({
            "op": "hdl.register_generator",
            "args": {
                "name": "xor_unit",
                "description": "N-bit 2Y-pitch comparator-subtract XOR",
                "params_schema": { "type": "object", "properties": { "width": { "type": "integer", "default": 8 } } },
                "code": XOR_UNIT_GEN_JS
            }
        }),
    )
    .await;
    assert_eq!(reg_xor["name"], "xor_unit");

    let _ = call_tool(
        &server,
        3,
        "run",
        json!({
            "op": "hdl.register_generator",
            "args": {
                "name": "temp_buf",
                "code": "return { cells: [cell(0,0,0,'minecraft:glass'), cell(0,1,0,'minecraft:redstone_wire')] };"
            }
        }),
    )
    .await;
    let listed = call_tool(&server, 4, "run", json!({ "op": "hdl.list_generators", "args": {} })).await;
    assert_eq!(listed["count"], 3);
    let fetched = call_tool(
        &server,
        5,
        "run",
        json!({ "op": "hdl.get_generator", "args": { "name": "xor_unit" } }),
    )
    .await;
    assert!(fetched["code"].as_str().unwrap().contains("function generate"));
    let removed = call_tool(
        &server,
        6,
        "run",
        json!({ "op": "hdl.remove_generator", "args": { "name": "temp_buf" } }),
    )
    .await;
    assert_eq!(removed["removed"], "temp_buf");

    // 2. Create an HDL workspace via MCP
    let ws = call_tool(
        &server,
        7,
        "workspace",
        json!({ "action": "create", "id": "dataloop", "kind": "hdl" }),
    )
    .await;
    assert_eq!(ws["id"], "dataloop");

    // 3. Build the 8-bit RepeaterLatch + 8-bit XOR closed feedback dataloop via `exec` (Code Mode)
    let build_js = r#"
        const reg = nuc.hdl.generate({ generator: "repeater_latch", name: "acc", params: { width: 8 }, origin: [0, 0, 0] });
        const xor = nuc.hdl.generate({ generator: "xor_unit", name: "alu", params: { width: 8 }, origin: [10, 0, 0] });

        // Forward 8-bit bus: acc.q -> alu.a (direct stacked 2Y pitch)
        const fwd = nuc.hdl.route_bus({
            prefix: "q_to_a",
            from: reg.outputs.q,
            to: xor.inputs.a,
            x_stub_out: 2,
        });

        // Feedback 8-bit bus: alu.y -> acc.d (wrap cleanly around north along Z = -4!)
        const fb = nuc.hdl.route_bus({
            prefix: "y_to_d",
            from: xor.outputs.y,
            to: reg.inputs.d,
            z_lane: -4,
            x_stub_out: 2,
            x_stub_in: -3,
        });

        return {
            reg_en: reg.inputs.en[0],
            alu_b: xor.inputs.b,
            acc_q: reg.outputs.q,
            alu_y: xor.outputs.y,
            fwd,
            fb,
        };
    "#;
    let built = call_tool(
        &server,
        8,
        "exec",
        json!({ "workspace": "dataloop", "code": build_js, "atomic": true }),
    )
    .await;
    assert_eq!(built["ok"], true);
    let pins = &built["return"];
    println!(
        "Built 8-bit data-driven dataloop via MCP exec: {} blocks",
        built["workspace"]["blocks"]
    );

    // 4. Prove atomic rollback on deliberate collision inside `exec`
    let bad = rpc(
        &server,
        9,
        "tools/call",
        Some(json!({
            "name": "exec",
            "arguments": {
                "workspace": "dataloop",
                "atomic": true,
                "code": "nuc.hdl.generate({ generator: 'xor_unit', name: 'collide', params: { width: 8 }, origin: [10, 0, 0] });"
            }
        })),
    )
    .await;
    assert_eq!(bad["isError"], true);
    assert!(bad["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("rolled back"));

    // 5. Verify 0 crosstalk DRC & TimingBudget via `inspect`
    let drc = call_tool(
        &server,
        10,
        "inspect",
        json!({ "workspace": "dataloop", "kind": "drc" }),
    )
    .await;
    assert_eq!(
        drc["clean"], true,
        "expected 0 crosstalk on dataloop, got: {drc}"
    );
    let timing = call_tool(
        &server,
        11,
        "inspect",
        json!({ "workspace": "dataloop", "kind": "timing" }),
    )
    .await;
    println!(
        "Dataloop DRC clean (0 crosstalk) | TimingBudget: {} nets, max_delay={} gt",
        timing["nets"], timing["max_delay_gt"]
    );
    assert!(timing["nets"].as_u64().unwrap() >= 16);

    // 6. Load into live mc-tick simulation & watch `acc` and `alu_y`
    let loaded = call_tool(
        &server,
        12,
        "sim",
        json!({ "workspace": "dataloop", "action": "load", "args": { "settle_ticks": 120 } }),
    )
    .await;
    assert_eq!(loaded["loaded"], true);
    let _ = call_tool(
        &server,
        13,
        "sim",
        json!({ "workspace": "dataloop", "action": "watch", "args": { "name": "acc", "pins": pins["acc_q"] } }),
    )
    .await;
    let _ = call_tool(
        &server,
        14,
        "sim",
        json!({ "workspace": "dataloop", "action": "watch", "args": { "name": "alu_y", "pins": pins["alu_y"] } }),
    )
    .await;

    // 7. Drive alu.b = 0x55 and verify combinational XOR output before first latch pulse
    let _ = call_tool(
        &server,
        15,
        "sim",
        json!({
            "workspace": "dataloop",
            "action": "set_bus",
            "args": { "pins": pins["alu_b"], "value": 0x55, "settle_ticks": 80 }
        }),
    )
    .await;

    let init_state = call_tool(
        &server,
        16,
        "inspect",
        json!({ "workspace": "dataloop", "kind": "sim_state" }),
    )
    .await;
    assert_eq!(init_state["watches"]["acc"]["value"], 0x00);
    assert_eq!(init_state["watches"]["alu_y"]["value"], 0x55);

    // Run 4-cycle XOR accumulation asynchronously via MCP Tasks (`io.modelcontextprotocol/tasks`):
    // 0x00 ^ 0x55 -> 0x55; ^ 0x33 -> 0x66; ^ 0x0F -> 0x69; ^ 0x69 -> 0x00
    let sim_loop_js = r#"
        const pins = nuc.hdl.pins();
        const en = pins.inputs["acc.en"][0];
        const b = pins.inputs["alu.b"];
        const q = pins.outputs["acc.q"];
        const y = pins.outputs["alu.y"];
        const masks = [0x55, 0x33, 0x0F, 0x69];
        const seq = [];
        for (let i = 0; i < masks.length; i++) {
            nuc.sim.set_bus({ pins: b, value: masks[i], settle_ticks: 80 });
            nuc.sim.poke({ pos: en, action: "use" });
            nuc.sim.step({ ticks: 8 });
            nuc.sim.poke({ pos: en, action: "use" });
            nuc.sim.step({ ticks: 80 });
            seq.push({
                cycle: i + 1,
                mask: masks[i],
                acc: nuc.sim.read_bus({ pins: q }).value,
                alu_y: nuc.sim.read_bus({ pins: y }).value,
            });
        }
        // Leave acc latched at 0x69 (bit 0 = 1) for trace_net verification
        nuc.sim.set_bus({ pins: b, value: 0x69, settle_ticks: 80 });
        nuc.sim.poke({ pos: en, action: "use" });
        nuc.sim.step({ ticks: 8 });
        nuc.sim.poke({ pos: en, action: "use" });
        nuc.sim.step({ ticks: 80 });
        return seq;
    "#;
    let created_task = rpc(
        &server,
        17,
        "tools/call",
        Some(json!({
            "name": "exec",
            "arguments": {
                "workspace": "dataloop",
                "atomic": false,
                "async_task": true,
                "code": sim_loop_js
            }
        })),
    )
    .await;
    assert_eq!(created_task["resultType"], "task");
    let task_id = created_task["task"]["taskId"].as_str().unwrap().to_string();

    let mut final_task = Value::Null;
    for poll in 0..200 {
        let st = rpc(&server, 100 + poll, "tasks/get", Some(json!({ "taskId": task_id }))).await;
        if st["status"] == "completed" {
            final_task = st;
            break;
        }
        assert_ne!(st["status"], "failed", "task failed: {st}");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(final_task["status"], "completed");
    let seq = final_task["result"]["structuredContent"]["return"]
        .as_array()
        .expect("expected sequence array");
    println!("Live mc-tick 8-bit XOR dataloop sequence: {seq:?}");
    assert_eq!(seq[0]["acc"], 0x55);
    assert_eq!(seq[1]["acc"], 0x66);
    assert_eq!(seq[2]["acc"], 0x69);
    assert_eq!(seq[3]["acc"], 0x00);

    // 8. Verify `sim.trace_net` on live wire (acc=0x69 -> bit 0 = 1 -> q_to_a_0 is ON!)
    let trace = call_tool(
        &server,
        20,
        "sim",
        json!({ "workspace": "dataloop", "action": "trace_net", "args": { "label": "q_to_a_0" } }),
    )
    .await;
    assert!(trace["on"].as_u64().unwrap() > 0);
    assert_eq!(trace["off"], 0);

    // 9. Save disk session checkpoint -> reload into `dataloop_copy` -> verify identical diff!
    let tmp = std::env::temp_dir().join(format!("nucleation_mcp_e2e_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let sess_dir = tmp.join("session");
    let _ = call_tool(
        &server,
        21,
        "workspace",
        json!({ "action": "save_session", "id": "dataloop", "path": sess_dir.display().to_string() }),
    )
    .await;
    let _ = call_tool(
        &server,
        22,
        "workspace",
        json!({ "action": "load_session", "id": "dataloop_copy", "path": sess_dir.display().to_string() }),
    )
    .await;
    let diff = call_tool(
        &server,
        23,
        "run",
        json!({
            "workspace": "dataloop",
            "op": "schematic.diff",
            "args": { "other_workspace": "dataloop_copy" }
        }),
    )
    .await;
    assert_eq!(diff["identical"], true);

    // 10. Export live post-sim schematic (.litematic + .schem) + 3D mesh (.glb) + PNG (+ Kitty)
    let litematic = tmp.join("dataloop_live.litematic");
    let exp_s = call_tool(
        &server,
        24,
        "export",
        json!({
            "workspace": "dataloop",
            "kind": "schematic",
            "args": { "path": litematic.display().to_string(), "live_sim": true }
        }),
    )
    .await;
    assert!(exp_s["bytes"].as_u64().unwrap() > 100);
    assert!(litematic.exists());

    let glb = tmp.join("dataloop.glb");
    let exp_m = call_tool(
        &server,
        25,
        "export",
        json!({
            "workspace": "dataloop",
            "kind": "mesh",
            "args": { "path": glb.display().to_string(), "live_sim": true }
        }),
    )
    .await;
    assert!(exp_m["bytes"].as_u64().unwrap() > 100);
    assert!(glb.exists());

    let png = tmp.join("dataloop_live.png");
    let exp_p = call_tool(
        &server,
        26,
        "export",
        json!({
            "workspace": "dataloop",
            "kind": "png",
            "args": {
                "path": png.display().to_string(),
                "width": 640,
                "height": 400,
                "live_sim": true,
                "kitty": true
            }
        }),
    )
    .await;
    assert!(exp_p["bytes"].as_u64().unwrap() > 500);
    assert!(png.exists());
    assert!(exp_p["kitty_escape"]
        .as_str()
        .unwrap()
        .starts_with("\x1b_Ga=T,f=100,t=d,q=2,m="));

    // 11. Test `hdl.place_tile` with BOTH inline `cells` (`rotate_y: 90`) AND a generic `.schem` file on disk!
    let _ = call_tool(
        &server,
        27,
        "workspace",
        json!({ "action": "create", "id": "tile_src", "kind": "schematic" }),
    )
    .await;
    let _ = call_tool(
        &server,
        28,
        "run",
        json!({
            "workspace": "tile_src",
            "op": "schematic.set_blocks",
            "args": {
                "blocks": [
                    { "pos": [10, 5, 10], "state": "minecraft:glass" },
                    { "pos": [10, 6, 10], "state": "minecraft:lever[face=floor,facing=east,powered=false]" },
                    { "pos": [11, 5, 10], "state": "minecraft:glass" },
                    { "pos": [11, 6, 10], "state": "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]" },
                    { "pos": [12, 5, 10], "state": "minecraft:glass" },
                    { "pos": [12, 6, 10], "state": "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]" }
                ]
            }
        }),
    )
    .await;
    let mini_schem = tmp.join("mini_buf.schem");
    let _ = call_tool(
        &server,
        29,
        "export",
        json!({
            "workspace": "tile_src",
            "kind": "schematic",
            "args": { "path": mini_schem.display().to_string() }
        }),
    )
    .await;
    assert!(mini_schem.exists());

    let _ = call_tool(
        &server,
        30,
        "workspace",
        json!({ "action": "create", "id": "tile_board", "kind": "hdl" }),
    )
    .await;
    // Place inline cells with rotate_y: 90
    let placed_inline = call_tool(
        &server,
        31,
        "run",
        json!({
            "workspace": "tile_board",
            "op": "hdl.place_tile",
            "args": {
                "name": "inline_buf",
                "origin": [0, 0, 0],
                "rotate_y": 90,
                "cells": [
                    { "pos": [0, 0, 0], "state": "minecraft:glass" },
                    { "pos": [0, 1, 0], "state": "minecraft:lever[face=floor,facing=east,powered=false]" },
                    { "pos": [1, 0, 0], "state": "minecraft:glass" },
                    { "pos": [1, 1, 0], "state": "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]" },
                    { "pos": [2, 0, 0], "state": "minecraft:glass" },
                    { "pos": [2, 1, 0], "state": "minecraft:redstone_wire" }
                ],
                "inputs": { "a": [[0, 1, 0]] },
                "outputs": { "y": [[2, 1, 0]] }
            }
        }),
    )
    .await;
    assert_eq!(placed_inline["blocks"], 6);
    // Rotated 90 deg CW: (2, 1, 0) -> (0, 1, 2)
    assert_eq!(placed_inline["outputs"]["y"][0], json!([0, 1, 2]));

    // Place generic `.schem` file from disk with normalize_origin=true
    let placed_file = call_tool(
        &server,
        32,
        "run",
        json!({
            "workspace": "tile_board",
            "op": "hdl.place_tile",
            "args": {
                "name": "disk_buf",
                "path": mini_schem.display().to_string(),
                "normalize_origin": true,
                "origin": [10, 0, 0],
                "inputs": { "a": [[0, 1, 0]] },
                "outputs": { "y": [[2, 1, 0]] }
            }
        }),
    )
    .await;
    assert_eq!(placed_file["blocks"], 6);
    assert_eq!(placed_file["inputs"]["a"][0], json!([10, 1, 0]));
    assert_eq!(placed_file["outputs"]["y"][0], json!([12, 1, 0]));

    let tile_drc = call_tool(
        &server,
        33,
        "inspect",
        json!({ "workspace": "tile_board", "kind": "drc" }),
    )
    .await;
    assert_eq!(tile_drc["clean"], true, "expected 0 crosstalk on tile_board: {tile_drc}");

    // 12. Pure-JSON atomic `batch` with `hdl.generate` + `$steps.<id>.<path>` interpolation!
    let _ = call_tool(
        &server,
        34,
        "workspace",
        json!({ "action": "create", "id": "batch_demo", "kind": "hdl" }),
    )
    .await;
    let batch_res = call_tool(
        &server,
        35,
        "batch",
        json!({
            "workspace": "batch_demo",
            "atomic": true,
            "steps": [
                { "id": "r", "op": "hdl.generate", "args": { "generator": "repeater_latch", "name": "r", "params": { "width": 4 }, "origin": [0, 0, 0] } },
                { "id": "x", "op": "hdl.generate", "args": { "generator": "xor_unit", "name": "x", "params": { "width": 4 }, "origin": [10, 0, 0] } },
                { "id": "w", "op": "hdl.route_bus", "args": { "prefix": "rq", "from": "$steps.r.outputs.q", "to": "$steps.x.inputs.a" } },
                { "id": "d", "op": "hdl.drc", "args": {} }
            ]
        }),
    )
    .await;
    assert_eq!(batch_res["stepsExecuted"], 4);
    assert_eq!(batch_res["steps"][3]["result"]["clean"], true);

    let _ = std::fs::remove_dir_all(&tmp);
}
