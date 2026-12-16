//! Integration tests covering:
//! 1. `--state-dir` persistence round-trip (workspaces, dynamic JS generators, HDL pins/instances,
//!    schematics, named checkpoints, cross-workspace dependencies, and coordination notes).
//! 2. HTTP workbench endpoints:
//!    - `GET /api/workspaces/{id}/export?format=schem|litematic`
//!    - `POST /api/workspaces/import?name=...&format=...&resolution=...` (schematic + OBJ mesh)
//!    - `GET /api/workspaces/{id}/drc` (clean HDL, crosstalk HDL, and non-HDL schematic)
//!    - `GET /api/workspaces/{id}/screenshot` + `render.screenshot` op registration

use nucleation_mcp::protocol::JsonRpcRequest;
use nucleation_mcp::server::{CallContext, McpServer, ServerConfig};
use serde_json::{json, Value};

#[cfg(feature = "http")]
use nucleation_mcp::session::WorkspaceEvent;

const BUFFER_BUS_GEN_JS: &str = r#"
const width = params.width || 4;
const cells = [];
const a = [];
const y = [];
for (let i = 0; i < width; i++) {
  const py = 2 * i + 1;
  cells.push(cell(0, py - 1, 0, "minecraft:glass"));
  cells.push(cell(0, py, 0, "minecraft:lever[face=floor,facing=east,powered=false]"));
  cells.push(cell(1, py - 1, 0, "minecraft:glass"));
  cells.push(cell(1, py, 0, "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]"));
  cells.push(cell(2, py - 1, 0, "minecraft:glass"));
  cells.push(cell(2, py, 0, "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]"));
  a.push([0, py, 0]);
  y.push([2, py, 0]);
}
return { cells, inputs: { a }, outputs: { y } };
"#;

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
async fn state_dir_persistence_round_trip_restores_workspaces_checkpoints_and_notes() {
    let state_dir = std::env::temp_dir().join(format!(
        "nucleation_mcp_state_rt_{}_{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));

    let alu_v1_blocks: u64;
    let alu_v2_blocks: u64;
    let vox_blocks: u64;
    let top_blocks: u64;
    let first_note_id: u64;

    {
        let server = McpServer::new(ServerConfig {
            state_dir: Some(state_dir.clone()),
            ..ServerConfig::default()
        });

        // 0. Register a dynamic JS generator (must persist across restart!)
        call_as(
            &server,
            "agent-a",
            0,
            "run",
            json!({
                "op": "hdl.register_generator",
                "args": {
                    "name": "buffer_bus",
                    "description": "N-bit 2Y-pitch repeater buffer bus",
                    "params_schema": { "type": "object", "properties": { "width": { "type": "integer", "default": 4 } } },
                    "code": BUFFER_BUS_GEN_JS
                }
            }),
        )
        .await;

        // 1. HDL workspace with exported ports, two checkpoints, and a coordination note
        call_as(
            &server,
            "agent-a",
            1,
            "workspace",
            json!({
                "action": "create",
                "id": "mod_buf",
                "kind": "hdl",
                "description": "4-bit buffer persisted test"
            }),
        )
        .await;

        call_as(
            &server,
            "agent-a",
            2,
            "run",
            json!({
                "workspace": "mod_buf",
                "op": "hdl.generate",
                "args": { "generator": "buffer_bus", "name": "core", "params": { "width": 4 }, "origin": [0, 0, 0] }
            }),
        )
        .await;
        call_as(
            &server,
            "agent-a",
            3,
            "run",
            json!({
                "workspace": "mod_buf",
                "op": "hdl.export_port",
                "args": { "name": "a", "direction": "in", "from_instance": "core", "from_port": "a" }
            }),
        )
        .await;
        call_as(
            &server,
            "agent-a",
            4,
            "run",
            json!({
                "workspace": "mod_buf",
                "op": "hdl.export_port",
                "args": { "name": "y", "direction": "out", "from_instance": "core", "from_port": "y" }
            }),
        )
        .await;

        let sum_v1 = call_as(
            &server,
            "agent-a",
            5,
            "inspect",
            json!({ "workspace": "mod_buf", "kind": "summary" }),
        )
        .await;
        alu_v1_blocks = sum_v1["blocks"].as_u64().unwrap();
        assert!(alu_v1_blocks > 20);

        call_as(
            &server,
            "agent-a",
            6,
            "workspace",
            json!({ "action": "snapshot", "id": "mod_buf", "label": "v1" }),
        )
        .await;

        // Mutate after v1 so v2 has extra blocks
        call_as(
            &server,
            "agent-a",
            7,
            "run",
            json!({
                "workspace": "mod_buf",
                "op": "hdl.put_block",
                "args": { "pos": [-5, 0, -5], "state": "minecraft:gold_block" }
            }),
        )
        .await;
        let sum_v2 = call_as(
            &server,
            "agent-a",
            8,
            "inspect",
            json!({ "workspace": "mod_buf", "kind": "summary" }),
        )
        .await;
        alu_v2_blocks = sum_v2["blocks"].as_u64().unwrap();
        assert_eq!(alu_v2_blocks, alu_v1_blocks + 1);

        call_as(
            &server,
            "agent-a",
            9,
            "workspace",
            json!({ "action": "snapshot", "id": "mod_buf", "label": "v2" }),
        )
        .await;

        let note = call_as(
            &server,
            "agent-a",
            10,
            "workspace",
            json!({
                "action": "post_note",
                "id": "mod_buf",
                "topic": "ready",
                "status": "verified",
                "snapshot": "v1",
                "body": "4-bit buffer ready for integration"
            }),
        )
        .await;
        first_note_id = note["id"].as_u64().unwrap();

        // 2. Schematic workspace with negative coordinates + checkpoint
        call_as(
            &server,
            "agent-b",
            11,
            "workspace",
            json!({
                "action": "create",
                "id": "vox_pad",
                "kind": "schematic",
                "description": "Voxel platform"
            }),
        )
        .await;
        call_as(
            &server,
            "agent-b",
            12,
            "run",
            json!({
                "workspace": "vox_pad",
                "op": "schematic.fill",
                "args": { "min": [-2, 0, -2], "max": [1, 1, 1], "state": "minecraft:stone_bricks" }
            }),
        )
        .await;
        call_as(
            &server,
            "agent-b",
            13,
            "workspace",
            json!({ "action": "snapshot", "id": "vox_pad", "label": "init" }),
        )
        .await;
        let vox_sum = call_as(
            &server,
            "agent-b",
            14,
            "inspect",
            json!({ "workspace": "vox_pad", "kind": "summary" }),
        )
        .await;
        vox_blocks = vox_sum["blocks"].as_u64().unwrap();
        assert_eq!(vox_blocks, 32);

        // 3. Downstream workspace with cross-workspace dependency on mod_buf@v1
        call_as(
            &server,
            "agent-c",
            15,
            "workspace",
            json!({ "action": "create", "id": "top_board", "kind": "hdl" }),
        )
        .await;
        call_as(
            &server,
            "agent-c",
            16,
            "run",
            json!({
                "workspace": "top_board",
                "op": "hdl.place_workspace",
                "args": {
                    "name": "u_buf",
                    "source_workspace": "mod_buf",
                    "snapshot": "v1",
                    "origin": [10, 0, 0]
                }
            }),
        )
        .await;
        let top_sum = call_as(
            &server,
            "agent-c",
            17,
            "inspect",
            json!({ "workspace": "top_board", "kind": "summary" }),
        )
        .await;
        top_blocks = top_sum["blocks"].as_u64().unwrap();
        assert_eq!(top_blocks, alu_v1_blocks);

        // 4. Create & close an ephemeral workspace to ensure close persists
        call_as(
            &server,
            "agent-c",
            18,
            "workspace",
            json!({ "action": "create", "id": "ephemeral", "kind": "schematic" }),
        )
        .await;
        call_as(
            &server,
            "agent-c",
            19,
            "workspace",
            json!({ "action": "close", "id": "ephemeral" }),
        )
        .await;

        assert!(state_dir.join("session.json").is_file());
    }

    // Boot a brand-new McpServer from the same state_dir and verify full restoration
    let restored = McpServer::new(ServerConfig {
        state_dir: Some(state_dir.clone()),
        ..ServerConfig::default()
    });

    let ws_list = call_as(&restored, "verifier", 1, "workspace", json!({ "action": "list" })).await;
    let ids: Vec<&str> = ws_list["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["mod_buf", "top_board", "vox_pad"]);

    // Verify registered dynamic generator survived `--state-dir` reload and executes cleanly!
    let gens = call_as(&restored, "verifier", 100, "run", json!({ "op": "hdl.list_generators", "args": {} })).await;
    assert_eq!(gens["count"], 1);
    assert_eq!(gens["generators"][0]["name"], "buffer_bus");
    let gen_after_restart = call_as(
        &restored,
        "verifier",
        101,
        "run",
        json!({
            "workspace": "top_board",
            "op": "hdl.generate",
            "args": { "generator": "buffer_bus", "name": "post_restart_buf", "params": { "width": 2 }, "origin": [30, 0, 0] }
        }),
    )
    .await;
    assert_eq!(gen_after_restart["blocks"], 12);

    // Verify mod_buf blocks, pins, checkpoints, and checkpoint restore
    let alu_sum = call_as(
        &restored,
        "verifier",
        2,
        "inspect",
        json!({ "workspace": "mod_buf", "kind": "summary" }),
    )
    .await;
    assert_eq!(alu_sum["blocks"].as_u64().unwrap(), alu_v2_blocks);
    assert_eq!(alu_sum["description"], "4-bit buffer persisted test");
    let ckpts: Vec<&str> = alu_sum["checkpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(ckpts.contains(&"v1") && ckpts.contains(&"v2"));

    let alu_pins = call_as(
        &restored,
        "verifier",
        3,
        "inspect",
        json!({ "workspace": "mod_buf", "kind": "pins" }),
    )
    .await;
    assert_eq!(alu_pins["inputs"]["a"].as_array().unwrap().len(), 4);
    assert_eq!(alu_pins["outputs"]["y"].as_array().unwrap().len(), 4);

    // Restore v1 checkpoint on the restarted server and confirm exact block count rollback
    let restored_v1 = call_as(
        &restored,
        "verifier",
        4,
        "workspace",
        json!({ "action": "restore", "id": "mod_buf", "label": "v1" }),
    )
    .await;
    assert_eq!(restored_v1["blocks"].as_u64().unwrap(), alu_v1_blocks);

    // Verify schematic workspace exact blocks & coordinates
    let vox_sum = call_as(
        &restored,
        "verifier",
        5,
        "inspect",
        json!({ "workspace": "vox_pad", "kind": "summary" }),
    )
    .await;
    assert_eq!(vox_sum["blocks"].as_u64().unwrap(), vox_blocks);
    assert_eq!(vox_sum["bounds"]["min"], json!([-2, 0, -2]));
    assert_eq!(vox_sum["bounds"]["max"], json!([1, 1, 1]));

    // Verify top_board blocks (including post_restart_buf) and cross-workspace dependency lineage
    let top_sum = call_as(
        &restored,
        "verifier",
        6,
        "inspect",
        json!({ "workspace": "top_board", "kind": "summary" }),
    )
    .await;
    assert_eq!(top_sum["blocks"].as_u64().unwrap(), top_blocks + 12);
    let lin = call_as(
        &restored,
        "verifier",
        7,
        "inspect",
        json!({ "workspace": "top_board", "kind": "lineage" }),
    )
    .await;
    assert_eq!(lin["dependsOn"][0]["sourceWorkspace"], "mod_buf");
    assert_eq!(lin["dependsOn"][0]["sourceSnapshot"], "v1");

    // Verify coordination notes survived and ID counter stays monotonic
    let notes = call_as(
        &restored,
        "verifier",
        8,
        "workspace",
        json!({ "action": "list_notes", "topic": "ready" }),
    )
    .await;
    assert_eq!(notes["count"], 1);
    assert_eq!(notes["notes"][0]["body"], "4-bit buffer ready for integration");
    let next_note = call_as(
        &restored,
        "verifier",
        9,
        "workspace",
        json!({ "action": "post_note", "id": "mod_buf", "body": "post-restart note" }),
    )
    .await;
    assert!(next_note["id"].as_u64().unwrap() > first_note_id);

    let _ = std::fs::remove_dir_all(&state_dir);
}

#[cfg(feature = "http")]
mod http_tests {
    use super::*;
    use std::collections::BTreeMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    struct RawHttpResp {
        status: u16,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    }

    async fn http_request(
        addr: std::net::SocketAddr,
        method: &str,
        target: &str,
        body: Option<&[u8]>,
    ) -> RawHttpResp {
        let mut stream = TcpStream::connect(addr).await.expect("connect http");
        let payload = body.unwrap_or(&[]);
        let req = format!(
            "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        if !payload.is_empty() {
            stream.write_all(payload).await.unwrap();
        }
        stream.flush().await.unwrap();

        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let split = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("valid HTTP response");
        let head = String::from_utf8_lossy(&buf[..split]);
        let mut lines = head.lines();
        let status_line = lines.next().expect("status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("u16 status");
        let mut headers = BTreeMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        RawHttpResp {
            status,
            headers,
            body: buf[split + 4..].to_vec(),
        }
    }

    async fn spawn_test_http(server: McpServer) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = nucleation_mcp::transport::http::serve_listener(
                server,
                listener,
                nucleation_mcp::transport::http::HttpOptions::default(),
            )
            .await;
        });
        addr
    }

    #[tokio::test]
    async fn http_export_import_round_trip_preserves_exact_blocks_and_voxelizes_obj() {
        let server = McpServer::new(ServerConfig::default());
        call_as(
            &server,
            "builder",
            0,
            "run",
            json!({
                "op": "hdl.register_generator",
                "args": { "name": "buffer_bus", "code": BUFFER_BUS_GEN_JS }
            }),
        )
        .await;
        call_as(
            &server,
            "builder",
            1,
            "workspace",
            json!({ "action": "create", "id": "buf_src", "kind": "hdl" }),
        )
        .await;
        call_as(
            &server,
            "builder",
            2,
            "run",
            json!({
                "workspace": "buf_src",
                "op": "hdl.generate",
                "args": { "generator": "buffer_bus", "name": "core", "params": { "width": 4 }, "origin": [0, 0, 0] }
            }),
        )
        .await;
        let expected_blocks = server
            .sessions
            .with_ws("buf_src", |w| Ok(w.block_count()))
            .unwrap();
        assert!(expected_blocks > 20);

        let addr = spawn_test_http(server.clone()).await;

        // 1. Export as .schem (Sponge)
        let exp_schem =
            http_request(addr, "GET", "/api/workspaces/buf_src/export?format=schem", None).await;
        assert_eq!(exp_schem.status, 200);
        assert_eq!(
            exp_schem.headers.get("content-type").map(String::as_str),
            Some("application/octet-stream")
        );
        assert_eq!(
            exp_schem
                .headers
                .get("content-disposition")
                .map(String::as_str),
            Some("attachment; filename=\"buf_src.schem\"")
        );
        assert!(!exp_schem.body.is_empty());

        // 2. Export as .litematic
        let exp_lit = http_request(
            addr,
            "GET",
            "/api/workspaces/buf_src/export?format=litematic",
            None,
        )
        .await;
        assert_eq!(exp_lit.status, 200);
        assert_eq!(
            exp_lit.headers.get("content-disposition").map(String::as_str),
            Some("attachment; filename=\"buf_src.litematic\"")
        );
        assert!(!exp_lit.body.is_empty());

        // 3. Import exported .schem bytes into a new workspace & verify SSE events + exact block count
        let mut events_rx = server.sessions.subscribe();
        let imp = http_request(
            addr,
            "POST",
            "/api/workspaces/import?name=reimported&format=schem",
            Some(&exp_schem.body),
        )
        .await;
        assert_eq!(
            imp.status,
            200,
            "import failed: {}",
            String::from_utf8_lossy(&imp.body)
        );
        let imp_json: Value = serde_json::from_slice(&imp.body).unwrap();
        assert_eq!(imp_json["id"], "reimported");
        assert_eq!(imp_json["kind"], "schematic");
        assert_eq!(imp_json["blocks"].as_u64().unwrap() as usize, expected_blocks);
        assert!(imp_json["bounds"].is_object());

        let mut saw_created = false;
        let mut saw_delta = false;
        while let Ok(ev) = events_rx.try_recv() {
            match ev {
                WorkspaceEvent::WorkspaceCreated { id, .. } if id == "reimported" => {
                    saw_created = true;
                }
                WorkspaceEvent::BlocksDelta {
                    id, changed_blocks, ..
                } if id == "reimported" => {
                    assert_eq!(changed_blocks, expected_blocks);
                    saw_delta = true;
                }
                _ => {}
            }
        }
        assert!(saw_created, "expected WorkspaceCreated event on import");
        assert!(saw_delta, "expected BlocksDelta event on import");

        // 4. Re-importing with same name auto-suffixes cleanly
        let imp2 = http_request(
            addr,
            "POST",
            "/api/workspaces/import?name=reimported&format=schem",
            Some(&exp_schem.body),
        )
        .await;
        assert_eq!(imp2.status, 200);
        let imp2_json: Value = serde_json::from_slice(&imp2.body).unwrap();
        assert_eq!(imp2_json["id"], "reimported_2");
        assert_eq!(imp2_json["blocks"].as_u64().unwrap() as usize, expected_blocks);

        // 5. Importing a 3D .obj mesh voxelizes into a new schematic workspace
        let cube_obj = "\
v 0 0 0
v 1 0 0
v 1 1 0
v 0 1 0
v 0 0 1
v 1 0 1
v 1 1 1
v 0 1 1
f 1 2 3 4
f 5 8 7 6
f 1 5 6 2
f 2 6 7 3
f 3 7 8 4
f 4 8 5 1
";
        let imp_obj = http_request(
            addr,
            "POST",
            "/api/workspaces/import?name=unit_cube&format=obj&resolution=6",
            Some(cube_obj.as_bytes()),
        )
        .await;
        assert_eq!(
            imp_obj.status,
            200,
            "OBJ import failed: {}",
            String::from_utf8_lossy(&imp_obj.body)
        );
        let obj_json: Value = serde_json::from_slice(&imp_obj.body).unwrap();
        assert_eq!(obj_json["id"], "unit_cube");
        assert_eq!(obj_json["kind"], "schematic");
        assert!(obj_json["blocks"].as_u64().unwrap() > 0);
        assert!(obj_json["bounds"].is_object());
    }

    #[tokio::test]
    async fn http_drc_endpoint_payload_structure_and_screenshot_op() {
        let server = McpServer::new(ServerConfig::default());

        // 1. Clean HDL workspace
        call_as(
            &server,
            "drc-test",
            0,
            "run",
            json!({
                "op": "hdl.register_generator",
                "args": { "name": "buffer_bus", "code": BUFFER_BUS_GEN_JS }
            }),
        )
        .await;
        call_as(
            &server,
            "drc-test",
            1,
            "workspace",
            json!({ "action": "create", "id": "clean_buf", "kind": "hdl" }),
        )
        .await;
        call_as(
            &server,
            "drc-test",
            2,
            "run",
            json!({
                "workspace": "clean_buf",
                "op": "hdl.generate",
                "args": { "generator": "buffer_bus", "name": "core", "params": { "width": 4 }, "origin": [0, 0, 0] }
            }),
        )
        .await;
        call_as(
            &server,
            "drc-test",
            3,
            "run",
            json!({
                "workspace": "clean_buf",
                "op": "hdl.export_port",
                "args": { "name": "a", "direction": "in", "from_instance": "core", "from_port": "a" }
            }),
        )
        .await;
        call_as(
            &server,
            "drc-test",
            4,
            "run",
            json!({
                "workspace": "clean_buf",
                "op": "hdl.export_port",
                "args": { "name": "y", "direction": "out", "from_instance": "core", "from_port": "y" }
            }),
        )
        .await;

        // 2. Dirty HDL workspace with adjacent differently-labeled redstone dust (crosstalk!)
        call_as(
            &server,
            "drc-test",
            5,
            "workspace",
            json!({ "action": "create", "id": "dirty_wire", "kind": "hdl" }),
        )
        .await;
        call_as(
            &server,
            "drc-test",
            6,
            "run",
            json!({
                "workspace": "dirty_wire",
                "op": "hdl.put_block",
                "args": { "pos": [0, 1, 0], "state": "minecraft:redstone_wire", "with_glass_floor": true, "label": "net_a" }
            }),
        )
        .await;
        call_as(
            &server,
            "drc-test",
            7,
            "run",
            json!({
                "workspace": "dirty_wire",
                "op": "hdl.put_block",
                "args": { "pos": [1, 1, 0], "state": "minecraft:redstone_wire", "with_glass_floor": true, "label": "net_b" }
            }),
        )
        .await;

        // 3. Non-HDL schematic workspace
        call_as(
            &server,
            "drc-test",
            8,
            "workspace",
            json!({ "action": "create", "id": "plain_schem", "kind": "schematic" }),
        )
        .await;
        call_as(
            &server,
            "drc-test",
            9,
            "run",
            json!({
                "workspace": "plain_schem",
                "op": "schematic.fill",
                "args": { "min": [0, 0, 0], "max": [1, 1, 1], "state": "minecraft:stone" }
            }),
        )
        .await;

        let addr = spawn_test_http(server.clone()).await;

        // Clean HDL DRC payload
        let clean_resp = http_request(addr, "GET", "/api/workspaces/clean_buf/drc", None).await;
        assert_eq!(clean_resp.status, 200);
        let clean: Value = serde_json::from_slice(&clean_resp.body).unwrap();
        assert_eq!(clean["workspace"], "clean_buf");
        assert_eq!(clean["clean"], true);
        assert_eq!(clean["issueCount"], 0);
        assert_eq!(clean["issues"].as_array().unwrap().len(), 0);
        assert_eq!(clean["pins"]["inputs"]["a"].as_array().unwrap().len(), 4);
        assert_eq!(clean["pins"]["outputs"]["y"].as_array().unwrap().len(), 4);

        // Dirty HDL DRC payload
        let dirty_resp = http_request(addr, "GET", "/api/workspaces/dirty_wire/drc", None).await;
        assert_eq!(dirty_resp.status, 200);
        let dirty: Value = serde_json::from_slice(&dirty_resp.body).unwrap();
        assert_eq!(dirty["workspace"], "dirty_wire");
        assert_eq!(dirty["clean"], false);
        assert!(dirty["issueCount"].as_u64().unwrap() >= 1);
        let issues = dirty["issues"].as_array().unwrap();
        assert!(!issues.is_empty());
        for iss in issues {
            let pos = iss["pos"].as_array().expect("issue pos array");
            assert_eq!(pos.len(), 3);
            assert!(pos.iter().all(Value::is_i64));
            assert!(!iss["kind"].as_str().unwrap_or("").is_empty());
            assert!(!iss["detail"].as_str().unwrap_or("").is_empty());
        }

        // Non-HDL schematic DRC payload
        let schem_resp = http_request(addr, "GET", "/api/workspaces/plain_schem/drc", None).await;
        assert_eq!(schem_resp.status, 200);
        let schem_drc: Value = serde_json::from_slice(&schem_resp.body).unwrap();
        assert_eq!(schem_drc["workspace"], "plain_schem");
        assert_eq!(schem_drc["clean"], true);
        assert_eq!(schem_drc["issueCount"], 0);
        assert_eq!(schem_drc["issues"], json!([]));
        assert_eq!(schem_drc["pins"], json!({ "inputs": {}, "outputs": {} }));

        // Unknown workspace returns 404
        let missing_resp = http_request(addr, "GET", "/api/workspaces/no_such_ws/drc", None).await;
        assert_eq!(missing_resp.status, 404);

        // Verify `render.screenshot` op is registered in the catalog
        let op = server
            .registry
            .get("render.screenshot")
            .expect("render.screenshot op registered");
        assert!(op.summary.contains("/api/workspaces/{id}/screenshot"));

        // Verify `/screenshot` endpoint returns 404 for unknown workspace
        let missing_ss =
            http_request(addr, "GET", "/api/workspaces/no_such_ws/screenshot", None).await;
        assert_eq!(missing_ss.status, 404);

        // When compiled without `render`, `/screenshot` returns helpful 501 JSON
        #[cfg(not(feature = "render"))]
        {
            let ss = http_request(
                addr,
                "GET",
                "/api/workspaces/plain_schem/screenshot?width=160&height=120&live=0",
                None,
            )
            .await;
            assert_eq!(ss.status, 501);
            let body: Value = serde_json::from_slice(&ss.body).unwrap();
            assert!(body["error"].as_str().unwrap().contains("render"));
        }

        // When compiled with `render`, `/screenshot` returns HTTP 200 image/png (when GPU available)
        #[cfg(feature = "render")]
        {
            let ss = http_request(
                addr,
                "GET",
                "/api/workspaces/plain_schem/screenshot?width=160&height=120&live=0",
                None,
            )
            .await;
            if ss.status == 200 {
                assert_eq!(
                    ss.headers.get("content-type").map(String::as_str),
                    Some("image/png")
                );
                assert!(ss.body.starts_with(b"\x89PNG\r\n\x1a\n"));
            }
        }
    }
}
