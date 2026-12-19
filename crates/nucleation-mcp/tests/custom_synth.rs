//! Integration tests for custom-hardware-first synthesis in MCP (`hdl.plan_synth`, `hdl.apply_synth`):
//! - Default `custom_first` policy refuses default register synthesis when no `"register"` tool exists.
//! - Registering a dynamic JS generator named `"register"` automatically satisfies `.latch` banks.
//! - Workspaces can be bound as custom `.subckt` providers under strict `custom_only` policy.

use nucleation_mcp::{
    domains::build_registry,
    session::{SessionManager, WorkspaceKind},
};
use serde_json::json;

const REG2_BLIF: &str = "\
.model reg2
.inputs clk d[0] d[1]
.outputs q[0] q[1]
.latch d[0] q[0] re clk 0
.latch d[1] q[1] re clk 0
.end
";

#[test]
fn mcp_blocks_default_registers_until_custom_js_generator_is_registered() {
    let sessions = SessionManager::new();
    sessions
        .create("board", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    let reg = build_registry();

    // 1. Without a custom "register" provider, plan_synth reports blocked and apply_synth errors.
    let plan = reg
        .invoke(
            &sessions,
            "board",
            "hdl.plan_synth",
            &json!({ "blif": REG2_BLIF, "name": "reg2" }),
            false,
        )
        .unwrap();
    assert_eq!(plan["allowed"], false, "{plan}");
    assert!(
        plan["blocked_reasons"][0]
            .as_str()
            .unwrap()
            .contains("default HDL register synthesis is disabled"),
        "{plan}"
    );
    assert!(reg
        .invoke(
            &sessions,
            "board",
            "hdl.apply_synth",
            &json!({ "blif": REG2_BLIF, "name": "reg2" }),
            true,
        )
        .is_err());

    // 2. Register a dynamic JS generator named "register" — auto-discovered by hdl.plan_synth / apply_synth!
    let reg_js = r#"
function generate(params) {
    const w = params.width || 1;
    const cells = [];
    const d = [];
    const q = [];
    for (let i = 0; i < w; i++) {
        const y = i * 2;
        cells.push({ pos: [0, y, 0], state: "minecraft:lever[face=wall,facing=west,powered=false]" });
        cells.push({ pos: [1, y, 0], state: "minecraft:light_gray_concrete" });
        cells.push({ pos: [2, y - 1, 0], state: "minecraft:glass" });
        cells.push({ pos: [2, y, 0], state: "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]" });
        cells.push({ pos: [3, y - 1, 0], state: "minecraft:glass" });
        cells.push({ pos: [3, y, 0], state: "minecraft:redstone_wire", label: "q[" + i + "]" });
        d.push([0, y, 0]);
        q.push([3, y, 0]);
    }
    cells.push({ pos: [0, -3, 0], state: "minecraft:light_gray_concrete" });
    cells.push({ pos: [0, -2, 0], state: "minecraft:lever[face=floor,facing=north,powered=false]" });
    return {
        cells,
        inputs: { d, clk: [[0, -2, 0]] },
        outputs: { q }
    };
}
"#;
    reg.invoke(
        &sessions,
        "board",
        "hdl.register_generator",
        &json!({
            "name": "register",
            "description": "Custom N-bit register tile",
            "code": reg_js
        }),
        true,
    )
    .unwrap();

    // 3. Now custom_only succeeds with zero default HDL synthesis and installs into the workspace.
    let applied = reg
        .invoke(
            &sessions,
            "board",
            "hdl.apply_synth",
            &json!({
                "blif": REG2_BLIF,
                "name": "reg2",
                "policy": "custom_only"
            }),
            true,
        )
        .unwrap();
    assert_eq!(applied["allowed"], true, "{applied}");
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["uses_default_synthesis"], false, "{applied}");
    assert_eq!(applied["drc_clean"], true, "{applied}");
    assert_eq!(applied["custom_instances"][0]["kind"], "register");
    assert_eq!(applied["custom_instances"][0]["width"], 2);
}

#[test]
fn mcp_workspace_provider_satisfies_subckt_under_custom_only() {
    let sessions = SessionManager::new();
    sessions
        .create("my_buf", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    sessions
        .create("top", WorkspaceKind::Hdl, false, None, None)
        .unwrap();
    let reg = build_registry();

    // Author a reusable 2-bit tile inside workspace "my_buf".
    reg.invoke(
        &sessions,
        "my_buf",
        "hdl.place_tile",
        &json!({
            "name": "body",
            "origin": [0, 0, 0],
            "cells": [
                { "pos": [0, 0, 0], "state": "minecraft:lever[face=wall,facing=west,powered=false]" },
                { "pos": [1, 0, 0], "state": "minecraft:light_gray_concrete" },
                { "pos": [2, -1, 0], "state": "minecraft:glass" },
                { "pos": [2, 0, 0], "state": "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]" },
                { "pos": [3, -1, 0], "state": "minecraft:glass" },
                { "pos": [3, 0, 0], "state": "minecraft:redstone_wire", "label": "y[0]" },
                { "pos": [0, 2, 0], "state": "minecraft:lever[face=wall,facing=west,powered=false]" },
                { "pos": [1, 2, 0], "state": "minecraft:light_gray_concrete" },
                { "pos": [2, 1, 0], "state": "minecraft:glass" },
                { "pos": [2, 2, 0], "state": "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]" },
                { "pos": [3, 1, 0], "state": "minecraft:glass" },
                { "pos": [3, 2, 0], "state": "minecraft:redstone_wire", "label": "y[1]" }
            ],
            "inputs": { "a": [[0, 0, 0], [0, 2, 0]] },
            "outputs": { "y": [[3, 0, 0], [3, 2, 0]] }
        }),
        true,
    )
    .unwrap();
    reg.invoke(
        &sessions,
        "my_buf",
        "hdl.export_port",
        &json!({ "name": "a", "direction": "input", "pins": [[0, 0, 0], [0, 2, 0]] }),
        true,
    )
    .unwrap();
    reg.invoke(
        &sessions,
        "my_buf",
        "hdl.export_port",
        &json!({ "name": "y", "direction": "output", "pins": [[3, 0, 0], [3, 2, 0]] }),
        true,
    )
    .unwrap();

    // Synthesize a 2-stage .subckt pipeline referencing workspace "my_buf" as provider "buf2".
    let blif = "\
.model chain2
.inputs x[0] x[1]
.outputs out[0] out[1]
.subckt buf2 a[0]=x[0] a[1]=x[1] y[0]=m[0] y[1]=m[1]
.subckt buf2 a[0]=m[0] a[1]=m[1] y[0]=out[0] y[1]=out[1]
.end
";
    let applied = reg
        .invoke(
            &sessions,
            "top",
            "hdl.apply_synth",
            &json!({
                "blif": blif,
                "name": "chain2",
                "policy": "custom_only",
                "providers": {
                    "buf2": { "workspace": "my_buf" }
                }
            }),
            true,
        )
        .unwrap();
    assert_eq!(applied["allowed"], true, "{applied}");
    assert_eq!(applied["uses_default_synthesis"], false, "{applied}");
    assert_eq!(applied["drc_clean"], true, "{applied}");
    assert_eq!(applied["custom_instances"].as_array().unwrap().len(), 2);
}
