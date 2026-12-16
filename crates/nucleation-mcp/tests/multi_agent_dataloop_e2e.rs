//! Multi-Agent Cross-Workspace Composition & Progressive Delta E2E Test:
//!
//! Proves three distinct agents working on the SAME `McpServer` in parallel:
//! 1. `agent-alu` builds workspace `"mod_alu"` (8-bit ALU), exports explicit module ports
//!    via `hdl.export_port`, passes DRC, snapshots `"v1"`, and posts a readiness note.
//! 2. `agent-reg` builds workspace `"mod_reg"` (8-bit PipelineReg), passes DRC, snapshots
//!    `"v1"`, and posts a readiness note (auto-inheriting single-instance ports).
//! 3. `agent-integrator` reads the shared note board, creates `"composed_dataloop"`,
//!    instantiates BOTH modules via `hdl.place_workspace`, wires the closed dataloop,
//!    verifies `0` crosstalk DRC, and runs live `mc-tick` accumulation `3 -> 6 -> 9 -> 12`.
//! 4. Verifies progressive renderer `BlocksDelta` events (16×16×16 `dirty_chunks` + inline
//!    `set_blocks` for `SchematicViewer.applySimulationDiff`), chunk index/fetch APIs,
//!    upstream staleness detection via `lineage`, and multi-agent `history` & `stats`.

use nucleation_mcp::protocol::JsonRpcRequest;
use nucleation_mcp::server::{CallContext, McpServer, ServerConfig};
use nucleation_mcp::session::WorkspaceEvent;
use serde_json::{json, Value};

async fn call_as(
    server: &McpServer,
    agent: &str,
    id: i64,
    tool: &str,
    arguments: Value,
) -> Value {
    let req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(id)),
        method: "tools/call".into(),
        params: Some(json!({ "name": tool, "arguments": arguments })),
    };
    let ctx = CallContext {
        agent_id: agent.to_string(),
        session_id: Some(format!("sess_{agent}")),
    };
    let resp = server
        .handle_request_with_context(req, ctx)
        .await
        .expect("response expected");
    assert!(
        resp.error.is_none(),
        "[{agent}] RPC error on {tool}: {:?}",
        resp.error
    );
    let result = resp.result.unwrap();
    assert!(
        !result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "[{agent}] tool {tool} returned error: {result}"
    );
    result["structuredContent"].clone()
}

#[tokio::test]
async fn three_agent_alu_reg_composition_dataloop_and_progressive_deltas() {
    let server = McpServer::new(ServerConfig::default());
    let mut events_rx = server.sessions.subscribe();

    // ---- 1. Agent-ALU builds & publishes `"mod_alu"` ----
    call_as(
        &server,
        "agent-alu",
        1,
        "workspace",
        json!({
            "action": "create",
            "id": "mod_alu",
            "kind": "hdl",
            "description": "8-bit ripple-carry ALU module"
        }),
    )
    .await;

    let alu_res = call_as(
        &server,
        "agent-alu",
        2,
        "exec",
        json!({
            "workspace": "mod_alu",
            "code": r#"
                const alu = nuc.hdl.place_alu({ name: "core", width: 8, origin: [0, 0, 0] });
                nuc.hdl.export_port({ name: "a", direction: "in", from_instance: "core", from_port: "a" });
                nuc.hdl.export_port({ name: "b", direction: "in", from_instance: "core", from_port: "b" });
                nuc.hdl.export_port({ name: "y", direction: "out", from_instance: "core", from_port: "y" });
                const drc = nuc.hdl.drc({});
                if (!drc.clean) throw new Error("ALU DRC failed");
                return { blocks: alu.blocks, drcClean: drc.clean };
            "#
        }),
    )
    .await;
    assert_eq!(alu_res["return"]["drcClean"], true);

    call_as(
        &server,
        "agent-alu",
        3,
        "workspace",
        json!({ "action": "snapshot", "id": "mod_alu", "label": "v1" }),
    )
    .await;

    call_as(
        &server,
        "agent-alu",
        4,
        "workspace",
        json!({
            "action": "post_note",
            "id": "mod_alu",
            "topic": "ready",
            "status": "verified",
            "snapshot": "v1",
            "body": "8-bit ALU DRC-clean; ports exported: a[8], b[8], y[8]"
        }),
    )
    .await;

    // ---- 2. Agent-REG builds & publishes `"mod_reg"` ----
    call_as(
        &server,
        "agent-reg",
        10,
        "workspace",
        json!({
            "action": "create",
            "id": "mod_reg",
            "kind": "hdl",
            "description": "8-bit rising-edge accumulator register"
        }),
    )
    .await;

    let reg_res = call_as(
        &server,
        "agent-reg",
        11,
        "exec",
        json!({
            "workspace": "mod_reg",
            "code": r#"
                const reg = nuc.hdl.place_pipe_reg({ name: "dff", width: 8, origin: [0, 0, 0] });
                const drc = nuc.hdl.drc({});
                if (!drc.clean) throw new Error("REG DRC failed");
                return { blocks: reg.blocks, drcClean: drc.clean };
            "#
        }),
    )
    .await;
    assert_eq!(reg_res["return"]["drcClean"], true);

    call_as(
        &server,
        "agent-reg",
        12,
        "workspace",
        json!({ "action": "snapshot", "id": "mod_reg", "label": "v1" }),
    )
    .await;

    call_as(
        &server,
        "agent-reg",
        13,
        "workspace",
        json!({
            "action": "post_note",
            "id": "mod_reg",
            "topic": "ready",
            "status": "verified",
            "snapshot": "v1",
            "body": "8-bit PipelineReg DRC-clean; auto-ports: d[8], q[8], clk[1]"
        }),
    )
    .await;

    // ---- 3. Agent-Integrator discovers both modules via notes & composes dataloop ----
    call_as(
        &server,
        "agent-integrator",
        20,
        "workspace",
        json!({
            "action": "create",
            "id": "composed_dataloop",
            "kind": "hdl",
            "description": "Closed 8-bit accumulator composed from mod_reg@v1 + mod_alu@v1"
        }),
    )
    .await;

    let composed = call_as(
        &server,
        "agent-integrator",
        21,
        "exec",
        json!({
            "workspace": "composed_dataloop",
            "code": r#"
                const ready = nuc.collab.list_notes({ topic: "ready" });
                if (ready.count < 2) throw new Error("expected 2 ready module notes");
                const aluNote = ready.notes.find(n => n.workspace === "mod_alu");
                const regNote = ready.notes.find(n => n.workspace === "mod_reg");
                if (!aluNote || !regNote) throw new Error("missing alu or reg readiness note");

                // Instantiate BOTH other workspaces by pinned snapshot!
                const reg = nuc.hdl.place_workspace({
                    name: "acc_reg",
                    source_workspace: regNote.workspace,
                    snapshot: regNote.snapshot,
                    origin: [0, 0, 0]
                });
                const alu = nuc.hdl.place_workspace({
                    name: "main_alu",
                    source_workspace: aluNote.workspace,
                    snapshot: aluNote.snapshot,
                    origin: [16, 0, 0]
                });

                // Wire closed dataloop: reg.q -> alu.a, alu.y -> reg.d
                nuc.hdl.route_bus({ prefix: "q_to_a", from: reg.outputs.q, to: alu.inputs.a, x_stub_out: 2 });
                nuc.hdl.route_bus({ prefix: "y_to_d", from: alu.outputs.y, to: reg.inputs.d, z_lane: -8, x_stub_out: 2, x_stub_in: -4 });

                const drc = nuc.hdl.drc({});
                if (!drc.clean) throw new Error("Composed dataloop DRC failed: " + JSON.stringify(drc.issues));

                nuc.sim.load({ settle_ticks: 200 });
                nuc.sim.watch({ name: "acc", pins: reg.outputs.q });
                nuc.sim.set_bus({ pins: alu.inputs.b, value: 3, settle_ticks: 60 });

                const clkPin = reg.inputs.clk[0];
                const samples = [];
                for (let cycle = 0; cycle < 4; cycle++) {
                    nuc.sim.poke({ pos: clkPin, action: "use" });
                    nuc.sim.step({ ticks: 30 });
                    nuc.sim.poke({ pos: clkPin, action: "use" });
                    nuc.sim.step({ ticks: 80 });
                    samples.push(nuc.sim.read_bus({ pins: reg.outputs.q }).value);
                }
                return { drcClean: drc.clean, samples, readyNotes: ready.count };
            "#
        }),
    )
    .await;

    let samples: Vec<u64> = composed["return"]["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect();
    assert_eq!(
        samples,
        vec![3, 6, 9, 12],
        "composed 3-agent dataloop must accumulate 3->6->9->12!"
    );

    // ---- 4. Verify Progressive Chunk Deltas & Chunk Index/Fetch ----
    let mut saw_edit_delta = false;
    let mut saw_sim_delta = false;
    let mut saw_note_event = false;
    let mut saw_tool_call_event = false;
    while let Ok(ev) = events_rx.try_recv() {
        match ev {
            WorkspaceEvent::BlocksDelta {
                source,
                dirty_chunks,
                set_blocks,
                truncated,
                ..
            } => {
                assert!(!dirty_chunks.is_empty(), "BlocksDelta must name dirty 16^3 chunks");
                if !truncated {
                    assert!(
                        set_blocks.as_ref().is_some_and(|v| !v.is_empty()),
                        "non-truncated BlocksDelta must include inline set_blocks for SchematicViewer"
                    );
                }
                if source == "edit" {
                    saw_edit_delta = true;
                } else if source == "sim" {
                    saw_sim_delta = true;
                }
            }
            WorkspaceEvent::NotePosted { .. } => saw_note_event = true,
            WorkspaceEvent::ToolCallCompleted { .. } => saw_tool_call_event = true,
            _ => {}
        }
    }
    assert!(saw_edit_delta, "expected edit BlocksDelta events");
    assert!(saw_sim_delta, "expected live mc-tick sim BlocksDelta events");
    assert!(saw_note_event, "expected NotePosted events");
    assert!(saw_tool_call_event, "expected ToolCallCompleted events");

    let chunks_idx = call_as(
        &server,
        "agent-integrator",
        22,
        "inspect",
        json!({ "workspace": "composed_dataloop", "kind": "chunks", "live": true }),
    )
    .await;
    let chunk_count = chunks_idx["chunkCount"].as_u64().unwrap();
    assert!(chunk_count >= 2, "composed dataloop should span multiple 16^3 chunks");
    let first_chunk = chunks_idx["chunks"][0]["chunk"].as_array().unwrap();
    let chunk_blocks = server
        .sessions
        .with_ws("composed_dataloop", |w| {
            Ok(w.chunk_blocks_json(
                first_chunk[0].as_i64().unwrap() as i32,
                first_chunk[1].as_i64().unwrap() as i32,
                first_chunk[2].as_i64().unwrap() as i32,
                true,
            ))
        })
        .unwrap();
    assert!(chunk_blocks["count"].as_u64().unwrap() > 0);

    // ---- 5. Verify Lineage & Upstream Staleness Detection ----
    let lin_fresh = call_as(
        &server,
        "agent-integrator",
        23,
        "inspect",
        json!({ "workspace": "composed_dataloop", "kind": "lineage" }),
    )
    .await;
    assert_eq!(lin_fresh["dependsOn"].as_array().unwrap().len(), 2);
    assert!(lin_fresh["dependsOn"]
        .as_array()
        .unwrap()
        .iter()
        .all(|d| d["stale"] == false));

    // Agent-ALU pushes an update to `mod_alu` -> `composed_dataloop` must see `mod_alu` as stale!
    call_as(
        &server,
        "agent-alu",
        24,
        "run",
        json!({
            "workspace": "mod_alu",
            "op": "schematic.set_blocks",
            "args": { "blocks": [{ "pos": [0, 30, 0], "state": "minecraft:gold_block" }] }
        }),
    )
    .await;

    let lin_stale = call_as(
        &server,
        "agent-integrator",
        25,
        "inspect",
        json!({ "workspace": "composed_dataloop", "kind": "lineage" }),
    )
    .await;
    let alu_dep = lin_stale["dependsOn"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["sourceWorkspace"] == "mod_alu")
        .unwrap();
    let reg_dep = lin_stale["dependsOn"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["sourceWorkspace"] == "mod_reg")
        .unwrap();
    assert_eq!(alu_dep["stale"], true, "mod_alu should be marked stale after upstream edit");
    assert_eq!(reg_dep["stale"], false, "mod_reg should remain fresh");

    // One-click sync pulls latest `mod_alu` into `main_alu` and clears staleness!
    let synced = call_as(
        &server,
        "agent-integrator",
        26,
        "run",
        json!({
            "workspace": "composed_dataloop",
            "op": "hdl.sync_workspace",
            "args": { "instance": "main_alu" }
        }),
    )
    .await;
    assert!(
        synced["synced_to_rev"].as_u64().unwrap() > synced["synced_from_rev"].as_u64().unwrap(),
        "expected synced_to_rev > synced_from_rev: {synced}"
    );
    let lin_synced = call_as(
        &server,
        "agent-integrator",
        27,
        "inspect",
        json!({ "workspace": "composed_dataloop", "kind": "lineage" }),
    )
    .await;
    assert!(
        lin_synced["dependsOn"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["stale"] == false),
        "all dependencies should be fresh after hdl.sync_workspace"
    );

    // ---- 6. Verify Multi-Agent Toolcall History & Server Stats ----
    let stats = call_as(
        &server,
        "observer-ui",
        30,
        "inspect",
        json!({ "kind": "stats" }),
    )
    .await;
    assert_eq!(stats["workspacesCount"], 3);
    assert!(stats["totalBlocksInMemory"].as_u64().unwrap() > 1000);
    let agent_ids: Vec<&str> = stats["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["agentId"].as_str())
        .collect();
    assert!(agent_ids.contains(&"agent-alu"));
    assert!(agent_ids.contains(&"agent-reg"));
    assert!(agent_ids.contains(&"agent-integrator"));

    let hist_alu = call_as(
        &server,
        "observer-ui",
        31,
        "inspect",
        json!({ "kind": "history", "agent_id": "agent-alu", "limit": 20 }),
    )
    .await;
    assert!(hist_alu["returned"].as_u64().unwrap() >= 5);
    assert!(hist_alu["history"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["agent_id"] == "agent-alu" && r["ok"] == true));
}

#[tokio::test]
async fn sdf_and_building_domains_work_end_to_end() {
    let server = McpServer::new(ServerConfig::default());

    call_as(
        &server,
        "world-gen",
        1,
        "workspace",
        json!({ "action": "create", "id": "sdf_test", "kind": "schematic" }),
    )
    .await;

    let sdf_res = call_as(
        &server,
        "world-gen",
        2,
        "run",
        json!({
            "workspace": "sdf_test",
            "op": "sdf.generate",
            "args": {
                "bounds": { "min": [-12, -8, -12], "max": [12, 8, 12] },
                "expr": "sqrt(x*x + y*y + z*z) - 8",
                "layers": [
                    { "block": "minecraft:grass_block", "depth": 1 },
                    { "block": "minecraft:stone" }
                ]
            }
        }),
    )
    .await;
    assert!(sdf_res["blocks"].as_u64().unwrap() > 1500);

    let shape_res = call_as(
        &server,
        "world-gen",
        3,
        "run",
        json!({
            "workspace": "sdf_test",
            "op": "building.shape",
            "args": {
                "shape": "torus",
                "center": [0, 12, 0],
                "major_radius": 7.0,
                "minor_radius": 2.0,
                "brush": {
                    "kind": "gradient",
                    "from": [-7, 10, 0],
                    "to": [7, 14, 0],
                    "from_rgb": [230, 80, 30],
                    "to_rgb": [255, 220, 90]
                }
            }
        }),
    )
    .await;
    assert!(shape_res["blocks"].as_u64().unwrap() > sdf_res["blocks"].as_u64().unwrap());

    let rot_res = call_as(
        &server,
        "world-gen",
        4,
        "run",
        json!({
            "workspace": "sdf_test",
            "op": "building.transform",
            "args": { "op": "rotate_y", "degrees": 90 }
        }),
    )
    .await;
    assert_eq!(rot_res["blocks"], shape_res["blocks"]);
}
