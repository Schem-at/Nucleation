//! End-to-end Milestone 1 verification for `nucleation-mcp`:
//! Speaks raw MCP 2026-07-28 JSON-RPC 2.0 requests to `McpServer` to:
//! 1. Verify handshake, Skills over MCP (`SEP-2640`), Tasks (`2026 GA`), Resources, and Compact/Flat modes
//! 2. Build a complete 8-bit Register + 8-bit ALU closed accumulator dataloop using ONLY MCP tool calls
//! 3. Confirm atomic rollback on collisions, `0` crosstalk DRC, and `TimingBudget`
//! 4. Simulate the dataloop live in `mc-tick` over 4 clock cycles (`3 -> 6 -> 9 -> 12` bit-exact!)
//! 5. Save/reload disk session checkpoints, diff workspaces, and export `.litematic`, `.glb`, and `.png` (+ Kitty APC).

use nucleation_mcp::{
    protocol::{ExposureMode, JsonRpcRequest, EXT_SKILLS, EXT_TASKS, PROTOCOL_VERSION},
    McpServer, ServerConfig,
};
use serde_json::{json, Value};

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
    assert_eq!(skills["skills"].as_array().unwrap().len(), 4);
    let hdl_skill = rpc(&server, 4, "skills/get", Some(json!({ "name": "redstone-hdl" }))).await;
    assert_eq!(hdl_skill["files"].as_array().unwrap().len(), 2);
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
    assert!(sdk["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("place_alu"));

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
    assert!(expanded["tools"].as_array().unwrap().len() > 20);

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
    assert!(flat_tools["tools"].as_array().unwrap().len() > 35);
}

#[tokio::test]
async fn milestone1_build_drc_simulate_and_export_8bit_dataloop_via_mcp_only() {
    let server = McpServer::new(ServerConfig::default());

    // 1. Create an HDL workspace via MCP
    let ws = call_tool(
        &server,
        1,
        "workspace",
        json!({ "action": "create", "id": "dataloop", "kind": "hdl" }),
    )
    .await;
    assert_eq!(ws["id"], "dataloop");

    // 2. Build the 8-bit PipelineReg + 8-bit ALU closed accumulator dataloop via `exec` (Code Mode)
    let build_js = r#"
        const reg = nuc.hdl.place_pipe_reg({ name: "acc", width: 8, origin: [0, 0, 0] });
        const alu = nuc.hdl.place_alu({ name: "add", width: 8, origin: [16, 0, 0] });

        // Forward 8-bit bus: acc.q -> add.a (direct stacked 2Y pitch)
        const fwd = nuc.hdl.route_bus({
            prefix: "q_to_a",
            from: reg.outputs.q,
            to: alu.inputs.a,
            x_stub_out: 2,
        });

        // Feedback 8-bit bus: add.y -> acc.d (wrap cleanly around north along Z = -8!)
        const fb = nuc.hdl.route_bus({
            prefix: "y_to_d",
            from: alu.outputs.y,
            to: reg.inputs.d,
            z_lane: -8,
            x_stub_out: 2,
            x_stub_in: -4,
        });

        return {
            reg_clk: reg.inputs.clk[0],
            alu_b: alu.inputs.b,
            acc_q: reg.outputs.q,
            alu_y: alu.outputs.y,
            fwd,
            fb,
        };
    "#;
    let built = call_tool(
        &server,
        2,
        "exec",
        json!({ "workspace": "dataloop", "code": build_js, "atomic": true }),
    )
    .await;
    assert_eq!(built["ok"], true);
    let pins = &built["return"];
    println!(
        "Built 8-bit dataloop via MCP exec: {} blocks",
        built["workspace"]["blocks"]
    );

    // 3. Prove atomic rollback on deliberate collision inside `exec`
    let bad = rpc(
        &server,
        3,
        "tools/call",
        Some(json!({
            "name": "exec",
            "arguments": {
                "workspace": "dataloop",
                "atomic": true,
                "code": "nuc.hdl.place_alu({ name: 'collide', width: 8, origin: [16, 0, 0] });"
            }
        })),
    )
    .await;
    assert_eq!(bad["isError"], true);
    assert!(bad["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("rolled back"));

    // 4. Verify 0 crosstalk DRC & TimingBudget via `inspect`
    let drc = call_tool(
        &server,
        4,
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
        5,
        "inspect",
        json!({ "workspace": "dataloop", "kind": "timing" }),
    )
    .await;
    println!(
        "Dataloop DRC clean (0 crosstalk) | TimingBudget: {} nets, max_delay={} gt",
        timing["nets"], timing["max_delay_gt"]
    );
    assert!(timing["nets"].as_u64().unwrap() >= 16);

    // 5. Load into live mc-tick simulation & watch `acc` and `alu_y`
    let loaded = call_tool(
        &server,
        6,
        "sim",
        json!({ "workspace": "dataloop", "action": "load", "args": { "settle_ticks": 200 } }),
    )
    .await;
    assert_eq!(loaded["loaded"], true);
    let _ = call_tool(
        &server,
        7,
        "sim",
        json!({ "workspace": "dataloop", "action": "watch", "args": { "name": "acc", "pins": pins["acc_q"] } }),
    )
    .await;
    let _ = call_tool(
        &server,
        8,
        "sim",
        json!({ "workspace": "dataloop", "action": "watch", "args": { "name": "alu_y", "pins": pins["alu_y"] } }),
    )
    .await;

    // 6. Drive ALU.B = 3 and verify live accumulation 3 -> 6 -> 9 -> 12 across 4 clock edges!
    //    Run the 4-cycle verification loop asynchronously via MCP Tasks (`io.modelcontextprotocol/tasks`)!
    let _ = call_tool(
        &server,
        9,
        "sim",
        json!({
            "workspace": "dataloop",
            "action": "set_bus",
            "args": { "pins": pins["alu_b"], "value": 3, "settle_ticks": 120 }
        }),
    )
    .await;

    // Initial combinational output before first clock edge: acc = 0, alu_y = 0 + 3 = 3!
    let init_state = call_tool(
        &server,
        10,
        "inspect",
        json!({ "workspace": "dataloop", "kind": "sim_state" }),
    )
    .await;
    assert_eq!(init_state["watches"]["acc"]["value"], 0);
    assert_eq!(init_state["watches"]["alu_y"]["value"], 3);

    let sim_loop_js = r#"
        const pins = nuc.hdl.pins();
        const clk = pins.inputs["acc.clk"][0];
        const q = pins.outputs["acc.q"];
        const y = pins.outputs["add.y"];
        const seq = [];
        for (let cycle = 1; cycle <= 4; cycle++) {
            nuc.sim.poke({ pos: clk, action: "use" });
            nuc.sim.step({ ticks: 20 });
            nuc.sim.poke({ pos: clk, action: "use" });
            nuc.sim.step({ ticks: 120 });
            seq.push({
                cycle,
                acc: nuc.sim.read_bus({ pins: q }).value,
                alu_y: nuc.sim.read_bus({ pins: y }).value,
            });
        }
        return seq;
    "#;
    let created_task = rpc(
        &server,
        11,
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

    // Poll `tasks/get` (2026 GA unified retrieval) until completed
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
    println!("Live mc-tick 8-bit dataloop sequence (B=+3): {seq:?}");
    assert_eq!(seq[0]["acc"], 3);
    assert_eq!(seq[1]["acc"], 6);
    assert_eq!(seq[2]["acc"], 9);
    assert_eq!(seq[3]["acc"], 12);
    assert_eq!(seq[3]["alu_y"], 15);

    // 7. Verify `sim.trace_net` works on a live wire (acc=12 -> bit 2 = 1 -> q_to_a_2 is ON!)
    let trace = call_tool(
        &server,
        20,
        "sim",
        json!({ "workspace": "dataloop", "action": "trace_net", "args": { "label": "q_to_a_2" } }),
    )
    .await;
    assert!(trace["on"].as_u64().unwrap() > 0);
    assert_eq!(trace["off"], 0);

    // 8. Save disk session checkpoint -> reload into `dataloop_copy` -> verify identical diff!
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

    // 9. Export live post-sim schematic (.litematic) + 3D mesh (.glb)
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

    // Render live post-sim glowing PNG + verify Kitty Graphics Protocol framing!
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

    // 10. Also test pure-JSON atomic `batch` with `$steps.<id>.<path>` interpolation!
    let _ = call_tool(
        &server,
        27,
        "workspace",
        json!({ "action": "create", "id": "batch_demo", "kind": "hdl" }),
    )
    .await;
    let batch_res = call_tool(
        &server,
        28,
        "batch",
        json!({
            "workspace": "batch_demo",
            "atomic": true,
            "steps": [
                { "id": "r", "op": "hdl.place_pipe_reg", "args": { "name": "r", "width": 4, "origin": [0, 0, 0] } },
                { "id": "a", "op": "hdl.place_alu", "args": { "name": "a", "width": 4, "origin": [14, 0, 0] } },
                { "id": "w", "op": "hdl.route_bus", "args": { "prefix": "rq", "from": "$steps.r.outputs.q", "to": "$steps.a.inputs.a" } },
                { "id": "d", "op": "hdl.drc", "args": {} }
            ]
        }),
    )
    .await;
    assert_eq!(batch_res["stepsExecuted"], 4);
    assert_eq!(batch_res["steps"][3]["result"]["clean"], true);

    let _ = std::fs::remove_dir_all(&tmp);
}
