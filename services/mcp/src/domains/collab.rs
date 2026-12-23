//! `collab.*` domain — cross-workspace / multi-agent coordination board, module discovery,
//! and dependency lineage tracking.
//!
//! Enables workflows where Agent A designs an ALU workspace, Agent B designs a Register
//! workspace, they post readiness contracts & pin tables onto the shared board, and Agent C
//! discovers both, instantiates them via `hdl.place_workspace`, and routes a closed dataloop.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::registry::{OpRegistry, OpSpec};

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "collab",
        "Cross-workspace multi-agent coordination: post/read project notes & contracts, list live workspaces & ports, and inspect composition lineage/staleness.",
    );

    reg.register(OpSpec {
        name: "collab.post_note",
        domain: "collab",
        summary: "Post a structured inter-project / inter-agent note (e.g. module ready, pin contract, snapshot handoff) to the shared coordination board.",
        tags: &["collab", "note", "message", "handoff", "multi-agent", "contract"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["body"],
            "properties": {
                "target_workspace": { "type": "string", "description": "Workspace this note pertains to (defaults to current workspace; use '*' for global)" },
                "author": { "type": "string", "default": "agent" },
                "topic": { "type": "string", "default": "status", "description": "e.g. 'ready', 'contract', 'change', 'request'" },
                "status": { "type": "string", "description": "Optional badge e.g. 'verified', 'draft', 'blocked'" },
                "snapshot": { "type": "string", "description": "Optional pinned checkpoint label to reference" },
                "body": { "type": "string" },
                "meta": { "type": "object", "description": "Optional structured metadata (e.g. port summary, DRC status)" }
            }
        }),
        ts_sig: "(args: { body: string; target_workspace?: string; author?: string; topic?: string; status?: string; snapshot?: string; meta?: any }): ProjectNote",
        handler: Arc::new(|sessions, ws_id, args| {
            let target = args
                .get("target_workspace")
                .and_then(Value::as_str)
                .unwrap_or(ws_id)
                .to_string();
            let author = args
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("agent")
                .to_string();
            let topic = args
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("status")
                .to_string();
            let status = args.get("status").and_then(Value::as_str).map(ToOwned::to_owned);
            let snapshot = args.get("snapshot").and_then(Value::as_str).map(ToOwned::to_owned);
            let body = args
                .get("body")
                .and_then(Value::as_str)
                .ok_or("collab.post_note requires string `body`")?
                .to_string();
            let meta = args.get("meta").cloned().unwrap_or(Value::Null);
            let note = sessions.post_note(target, author, topic, status, snapshot, body, meta);
            serde_json::to_value(&note).map_err(|e| e.to_string())
        }),
    });

    reg.register(OpSpec {
        name: "collab.list_notes",
        domain: "collab",
        summary: "Read recent inter-agent coordination notes (filtered by optional `target_workspace` and `topic`).",
        tags: &["collab", "notes", "messages", "discover", "multi-agent"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "target_workspace": { "type": "string", "description": "Filter by workspace id, or omit / '*' for all notes" },
                "topic": { "type": "string" },
                "limit": { "type": "integer", "default": 50 }
            }
        }),
        ts_sig: "(args?: { target_workspace?: string; topic?: string; limit?: number }): { count: number; notes: ProjectNote[] }",
        handler: Arc::new(|sessions, _ws_id, args| {
            let target = args.get("target_workspace").and_then(Value::as_str);
            let topic = args.get("topic").and_then(Value::as_str);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            Ok(sessions.list_notes(target, topic, limit))
        }),
    });

    reg.register(OpSpec {
        name: "collab.lineage",
        domain: "collab",
        summary: "Inspect upstream module dependencies (`dependsOn`, with staleness check) and downstream consumers (`usedBy`) for this workspace.",
        tags: &["collab", "lineage", "dependencies", "stale", "compose"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "target_workspace": { "type": "string" }
            }
        }),
        ts_sig: "(args?: { target_workspace?: string }): { workspace: string; revision: number; dependsOn: any[]; usedBy: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let target = args
                .get("target_workspace")
                .and_then(Value::as_str)
                .unwrap_or(ws_id);
            sessions.lineage_json(target)
        }),
    });

    reg.register(OpSpec {
        name: "collab.workspaces",
        domain: "collab",
        summary: "List all active in-memory workspaces on the server (including checkpoints, block counts, and owners) for cross-project discovery.",
        tags: &["collab", "workspaces", "list", "discover", "multi-agent"],
        mutates: false,
        long_running: false,
        args_schema: json!({ "type": "object", "properties": {} }),
        ts_sig: "(args?: {}): { count: number; workspaces: any[] }",
        handler: Arc::new(|sessions, _ws_id, _args| {
            let list = sessions.list();
            Ok(json!({ "count": list.len(), "workspaces": list }))
        }),
    });
}
