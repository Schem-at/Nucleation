//! Core `McpServer` JSON-RPC 2.0 dispatcher implementing MCP 2026-07-28:
//! - `tools/list`, `tools/call` (compact 8-tool surface + `enable_toolset` `listChanged`, OR flat `mcpfs` surface)
//! - `skills/list`, `skills/get` (`io.modelcontextprotocol/skills`, SEP-2640)
//! - `tasks/get`, `tasks/update`, `tasks/cancel` (`io.modelcontextprotocol/tasks`, 2026 GA)
//! - `resources/list`, `resources/templates/list`, `resources/read`, `resources/directory/read`

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::code_exec;
use crate::domains::{self, blockpedia};
use crate::protocol::{
    initialize_result, ExposureMode, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    ToolCallResult, ToolDef, ERR_INTERNAL, ERR_INVALID_PARAMS, ERR_METHOD_NOT_FOUND,
};
use crate::registry::OpRegistry;
use crate::session::{SessionManager, Workspace, WorkspaceEvent, WorkspaceKind};
use crate::skills;
use crate::tasks::TaskManager;

/// Per-request caller identity passed from transports (HTTP headers or stdio default)
/// so multi-agent toolcall history & workspace ownership are accurately attributed.
#[derive(Clone, Debug)]
pub struct CallContext {
    pub agent_id: String,
    pub session_id: Option<String>,
}

impl Default for CallContext {
    fn default() -> Self {
        Self {
            agent_id: "default".to_string(),
            session_id: None,
        }
    }
}

/// Configuration for [`McpServer`].
#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub exposure: ExposureMode,
    pub initial_toolsets: Vec<String>,
    /// Optional directory where workspace state, checkpoints, dependencies, and notes
    /// are automatically persisted (`<state_dir>/session.json`) and restored on startup.
    pub state_dir: Option<PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            exposure: ExposureMode::Compact,
            initial_toolsets: Vec::new(),
            state_dir: None,
        }
    }
}

/// Read a required list of strings, refusing anything else in it.
fn string_list(args: &Value, key: &str) -> Result<Vec<String>, String> {
    args.get(key)
        .and_then(Value::as_array)
        .and_then(|items| items.iter().map(|v| v.as_str().map(ToOwned::to_owned)).collect())
        .ok_or_else(|| format!("`{key}` must be an array of strings"))
}

/// Shared Nucleation MCP server core (transport-agnostic: drives stdio, Streamable HTTP, and tests).
#[derive(Clone)]
pub struct McpServer {
    pub sessions: SessionManager,
    pub registry: OpRegistry,
    pub tasks: TaskManager,
    exposure: ExposureMode,
    enabled_toolsets: Arc<Mutex<BTreeSet<String>>>,
    notifications: broadcast::Sender<JsonRpcNotification>,
}

impl McpServer {
    pub fn new(config: ServerConfig) -> Self {
        let mut enabled = BTreeSet::new();
        for d in config.initial_toolsets {
            enabled.insert(d);
        }
        let (ntx, _) = broadcast::channel(128);
        Self {
            sessions: SessionManager::new_with_state_dir(config.state_dir),
            registry: domains::build_registry(),
            tasks: TaskManager::new(),
            exposure: config.exposure,
            enabled_toolsets: Arc::new(Mutex::new(enabled)),
            notifications: ntx,
        }
    }

    /// Subscribe to server-initiated MCP JSON-RPC notifications (e.g. `notifications/tools/list_changed`).
    pub fn subscribe_notifications(&self) -> broadcast::Receiver<JsonRpcNotification> {
        self.notifications.subscribe()
    }

    fn notify_tools_changed(&self) {
        let _ = self
            .notifications
            .send(JsonRpcNotification::new("notifications/tools/list_changed", None));
    }

    /// Handle one JSON-RPC 2.0 request/notification with default caller context.
    pub async fn handle_request(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        self.handle_request_with_context(req, CallContext::default())
            .await
    }

    /// Handle one JSON-RPC 2.0 request/notification with explicit agent/session attribution.
    pub async fn handle_request_with_context(
        &self,
        req: JsonRpcRequest,
        ctx: CallContext,
    ) -> Option<JsonRpcResponse> {
        // Notifications (`notifications/initialized`, `notifications/cancelled`) carry no id
        // and get no response.
        let id = req.id.clone()?;
        let params = req.params.as_ref();

        let res: Result<Value, (i32, String)> = match req.method.as_str() {
            "initialize" => {
                let client_ver = params
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(Value::as_str);
                Ok(initialize_result(client_ver, self.exposure))
            }
            "ping" => Ok(json!({})),

            // ---- Tools ----
            "tools/list" => Ok(json!({ "tools": self.list_tools() })),
            "tools/call" => self.handle_tools_call(params, ctx).await,

            // ---- Skills over MCP (SEP-2640) ----
            "skills/list" => Ok(skills::handle_skills_list()),
            "skills/get" => skills::handle_skills_get(params).map_err(|e| (ERR_INVALID_PARAMS, e)),

            // ---- MCP Tasks (2026 GA) ----
            "tasks/get" => match params.and_then(|p| p.get("taskId")).and_then(Value::as_str) {
                Some(tid) => self.tasks.get(tid).map_err(|e| (ERR_INVALID_PARAMS, e)),
                None => Err((ERR_INVALID_PARAMS, "tasks/get requires `taskId`".into())),
            },
            "tasks/update" => match params.and_then(|p| p.get("taskId")).and_then(Value::as_str) {
                Some(tid) => self
                    .tasks
                    .update(tid, params.and_then(|p| p.get("inputResponses")))
                    .map_err(|e| (ERR_INVALID_PARAMS, e)),
                None => Err((ERR_INVALID_PARAMS, "tasks/update requires `taskId`".into())),
            },
            "tasks/cancel" => match params.and_then(|p| p.get("taskId")).and_then(Value::as_str) {
                Some(tid) => self.tasks.cancel(tid).map_err(|e| (ERR_INVALID_PARAMS, e)),
                None => Err((ERR_INVALID_PARAMS, "tasks/cancel requires `taskId`".into())),
            },

            // ---- Resources (`skill://` + `nucleation://`) ----
            "resources/list" => Ok(self.list_resources()),
            "resources/templates/list" => Ok(self.list_resource_templates()),
            "resources/read" => self.read_resource(params),
            "resources/directory/read" => self.read_directory(params),

            other => Err((ERR_METHOD_NOT_FOUND, format!("unknown method: {other}"))),
        };

        Some(match res {
            Ok(v) => JsonRpcResponse::ok(id, v),
            Err((code, msg)) => JsonRpcResponse::err(id, code, msg, None),
        })
    }

    fn core_tools(&self) -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "workspace".into(),
                description: "Manage named in-memory Nucleation workspaces & cross-project coordination: create, open, list, close, undo, redo, snapshot, restore, save_session, load_session, post_note, list_notes, lineage.".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["create", "open", "list", "close", "undo", "redo", "snapshot", "restore", "save_session", "load_session", "post_note", "list_notes", "lineage"]
                        },
                        "id": { "type": "string", "default": "default" },
                        "kind": { "type": "string", "enum": ["hdl", "schematic"], "default": "hdl" },
                        "overwrite": { "type": "boolean", "default": false },
                        "owner_agent": { "type": "string", "description": "Optional agent identifier owning this workspace" },
                        "description": { "type": "string", "description": "Optional human/agent description of the project" },
                        "label": { "type": "string", "description": "Checkpoint label for snapshot/restore" },
                        "path": { "type": "string", "description": "File path for open, or directory path for save_session/load_session" },
                        "topic": { "type": "string", "description": "Note topic for post_note/list_notes (e.g. 'ready', 'contract')" },
                        "status": { "type": "string", "description": "Optional note status badge (e.g. 'verified')" },
                        "snapshot": { "type": "string", "description": "Optional snapshot reference for post_note" },
                        "author": { "type": "string", "description": "Note author for post_note" },
                        "body": { "type": "string", "description": "Note content for post_note" },
                        "meta": { "type": "object", "description": "Optional structured metadata for post_note" },
                        "limit": { "type": "integer", "default": 50 }
                    }
                }),
                annotations: Some(json!({ "openWorldHint": false })),
            },
            ToolDef {
                name: "catalog".into(),
                description: "Discover all registered Nucleation operations on demand: domains, search, describe, sdk (.d.ts for `exec`), enable_toolset, disable_toolset.".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["domains", "search", "describe", "sdk", "enable_toolset", "disable_toolset"]
                        },
                        "query": { "type": "string" },
                        "domain": { "type": "string" },
                        "ops": { "type": "array", "items": { "type": "string" } },
                        "domains": { "type": "array", "items": { "type": "string" } },
                        "limit": { "type": "integer", "default": 20 }
                    }
                }),
                annotations: Some(json!({ "readOnlyHint": true, "openWorldHint": false })),
            },
            ToolDef {
                name: "exec".into(),
                description: "Code Execution with MCP: run sandboxed JavaScript against Nucleation's live in-process `nuc` SDK (`nuc.hdl.*`, `nuc.sim.*`, `nuc.schematic.*`, `nuc.export.*`) with atomic rollback on error. Read `nucleation://sdk/nuc.d.ts` or call `catalog(action='sdk')` for signatures.".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["code"],
                    "properties": {
                        "workspace": { "type": "string", "default": "default" },
                        "lang": { "type": "string", "enum": ["js"], "default": "js" },
                        "code": { "type": "string", "description": "JS body with live `nuc` object; use `return ...` to return a compact JSON summary" },
                        "atomic": { "type": "boolean", "default": true },
                        "timeout_ms": { "type": "integer", "default": 15000 },
                        "async_task": { "type": "boolean", "default": false, "description": "Run in background as an MCP Task (`io.modelcontextprotocol/tasks`)" }
                    }
                }),
                annotations: Some(json!({ "openWorldHint": false })),
            },
            ToolDef {
                name: "run".into(),
                description: "Invoke any single registered Nucleation operation by name (`op: 'domain.name'`, `args: {...}`).".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["op"],
                    "properties": {
                        "workspace": { "type": "string", "default": "default" },
                        "op": { "type": "string" },
                        "args": { "type": "object", "default": {} },
                        "async_task": { "type": "boolean", "default": false }
                    }
                }),
                annotations: Some(json!({ "openWorldHint": false })),
            },
            ToolDef {
                name: "batch".into(),
                description: "Execute an ordered sequence of Nucleation ops atomically (auto-rollback on error) with `$prev` and `$steps.<id>.<path>` value references.".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["steps"],
                    "properties": {
                        "workspace": { "type": "string", "default": "default" },
                        "atomic": { "type": "boolean", "default": true },
                        "async_task": { "type": "boolean", "default": false },
                        "steps": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["op"],
                                "properties": {
                                    "id": { "type": "string" },
                                    "op": { "type": "string" },
                                    "args": { "type": "object" }
                                }
                            }
                        }
                    }
                }),
                annotations: Some(json!({ "openWorldHint": false })),
            },
            ToolDef {
                name: "inspect".into(),
                description: "Read-only paginated inspection of a workspace or server: summary, pins, drc, timing, palette, slice, box, sim_state, wave, machine_graph, chunks, lineage, notes, history, stats.".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["kind"],
                    "properties": {
                        "workspace": { "type": "string", "default": "default" },
                        "kind": {
                            "type": "string",
                            "enum": ["summary", "pins", "drc", "timing", "palette", "slice", "box", "sim_state", "wave", "machine_graph", "chunks", "lineage", "notes", "history", "stats"]
                        },
                        "y": { "type": "integer", "description": "Layer for kind='slice'" },
                        "top_n": { "type": "integer", "description": "Entries for kind='palette' and kind='timing'" },
                        "include_internal": { "type": "boolean", "default": false, "description": "Also report crosstalk inside placed tiles, for kind='drc'" },
                        "min": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                        "max": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                        "agent_id": { "type": "string", "description": "Optional agent filter for kind='history'" },
                        "topic": { "type": "string", "description": "Optional topic filter for kind='notes'" },
                        "live": { "type": "boolean", "default": false, "description": "Use live mc-tick sim cells for kind='chunks'" },
                        "limit": { "type": "integer", "description": "Most entries to return; the default depends on `kind`" },
                        "cursor": { "type": "string", "description": "`next_cursor` of the previous page, for kind='box'" }
                    }
                }),
                annotations: Some(json!({ "readOnlyHint": true, "openWorldHint": false })),
            },
            ToolDef {
                name: "sim".into(),
                description: "Fast-path live mc-tick simulation shortcut: load, step, step_until, poke, set_bus, read, read_bus, watch, wave, trace_net.".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "workspace": { "type": "string", "default": "default" },
                        "action": {
                            "type": "string",
                            "enum": ["load", "step", "step_until", "poke", "set_bus", "read", "read_bus", "watch", "wave", "trace_net", "machine_graph"]
                        },
                        "args": { "type": "object", "default": {} },
                        "async_task": { "type": "boolean", "default": false }
                    }
                }),
                annotations: Some(json!({ "openWorldHint": false })),
            },
            ToolDef {
                name: "export".into(),
                description: "Export workspace (or live mc-tick state) to .litematic/.schem/.snbt, .glb/.usdz mesh, or GPU .png render (with optional Kitty Graphics Protocol or inline_png).".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["kind"],
                    "properties": {
                        "workspace": { "type": "string", "default": "default" },
                        "kind": { "type": "string", "enum": ["schematic", "png", "mesh"] },
                        "args": { "type": "object", "default": {} },
                        "async_task": { "type": "boolean", "default": false }
                    }
                }),
                annotations: Some(json!({ "readOnlyHint": false, "openWorldHint": false })),
            },
        ]
    }

    pub fn list_tools(&self) -> Vec<ToolDef> {
        let mut tools = self.core_tools();
        match self.exposure {
            ExposureMode::Flat => {
                tools.extend(self.registry.to_flat_tools(None));
            }
            ExposureMode::Compact => {
                let enabled = self.enabled_toolsets.lock().clone();
                if !enabled.is_empty() {
                    tools.extend(self.registry.to_flat_tools(Some(&enabled)));
                }
            }
        }
        tools
    }

    async fn handle_tools_call(
        &self,
        params: Option<&Value>,
        mut ctx: CallContext,
    ) -> Result<Value, (i32, String)> {
        let p = params.ok_or_else(|| (ERR_INVALID_PARAMS, "tools/call requires params".into()))?;
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| (ERR_INVALID_PARAMS, "tools/call missing `name`".into()))?;
        let args = match p.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(args @ Value::Object(_)) => args.clone(),
            Some(_) => return Err((ERR_INVALID_PARAMS, "`arguments` must be an object".into())),
        };
        let core = self.core_tools().into_iter().find(|t| t.name == name);
        if core.is_none() && self.registry.resolve_flat_name(name).is_none() {
            return Err((ERR_INVALID_PARAMS, format!("unknown tool {name:?}")));
        }
        // Operations check their own arguments. The workspace is ours to check: a wrong type
        // would otherwise select the default one.
        let schema = core.map_or_else(
            || json!({ "properties": { "workspace": { "type": "string" } } }),
            |t| t.input_schema,
        );
        if let Err(e) = domains::check_arg_types(&schema, &args) {
            let refused = ToolCallResult::err(format!("{name}: {e}"), None);
            return serde_json::to_value(refused).map_err(|e| (ERR_INTERNAL, e.to_string()));
        }

        // Allow per-call agent attribution via `_meta.agentId` or `arguments.agent_id`
        // (especially useful over stdio or multi-agent multiplexed clients).
        if let Some(a) = p
            .get("_meta")
            .and_then(|m| m.get("agentId"))
            .and_then(Value::as_str)
            .or_else(|| args.get("agent_id").and_then(Value::as_str))
        {
            if !a.is_empty() {
                ctx.agent_id = a.to_string();
            }
        }

        // Check whether client opted into MCP Tasks (2026 GA extension OR `async_task: true`)
        let wants_task = args
            .get("async_task")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || p.get("task").is_some()
            || p.get("_meta")
                .and_then(|m| m.get(crate::protocol::EXT_TASKS))
                .is_some();

        let ws_id = args
            .get("workspace")
            .and_then(Value::as_str)
            .or_else(|| if name == "workspace" { args.get("id").and_then(Value::as_str) } else { None })
            .unwrap_or("default")
            .to_string();

        // Dispatch async MCP Task if requested for heavy operations:
        let is_task_eligible = matches!(name, "exec" | "batch" | "export")
            || (name == "sim"
                && matches!(
                    args.get("action").and_then(Value::as_str),
                    Some("step" | "step_until" | "load")
                ))
            || (name == "run"
                && args
                    .get("op")
                    .and_then(Value::as_str)
                    .and_then(|o| self.registry.get(o))
                    .is_some_and(|spec| spec.long_running))
            || self
                .registry
                .resolve_flat_name(name)
                .is_some_and(|spec| spec.long_running);

        if wants_task && is_task_eligible {
            let server = self.clone();
            let tool_name = name.to_string();
            let tool_args = args.clone();
            let task_ctx = ctx.clone();
            let created = self.tasks.spawn_blocking(format!("{tool_name}({ws_id})"), move |cancel| {
                Ok(server.dispatch_tool_sync(&tool_name, &tool_args, Some(cancel), &task_ctx))
            });
            return Ok(created);
        }

        let server = self.clone();
        let tool_name = name.to_string();
        let res = tokio::task::spawn_blocking(move || {
            server.dispatch_tool_sync(&tool_name, &args, None, &ctx)
        })
        .await
        .map_err(|e| (ERR_INTERNAL, format!("worker join error: {e}")))?;

        serde_json::to_value(res).map_err(|e| (ERR_INTERNAL, e.to_string()))
    }

    fn dispatch_tool_sync(
        &self,
        name: &str,
        args: &Value,
        cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
        ctx: &CallContext,
    ) -> ToolCallResult {
        let started = Instant::now();
        let ws = args
            .get("workspace")
            .and_then(Value::as_str)
            .or_else(|| if name == "workspace" { args.get("id").and_then(Value::as_str) } else { None })
            .unwrap_or("default");

        // Calls that only read across workspaces are not attributed to one.
        let arg = |key: &str| args.get(key).and_then(Value::as_str);
        let untracked = match name {
            "catalog" => true,
            "workspace" => matches!(arg("action"), Some("list" | "list_notes")),
            "inspect" => matches!(arg("kind"), Some("history" | "stats")),
            _ => false,
        };
        let tracked_ws = (!untracked).then(|| ws.to_string());

        let op_label: Option<String> = match name {
            "workspace" => args.get("action").and_then(Value::as_str).map(|a| format!("workspace.{a}")),
            "catalog" => args.get("action").and_then(Value::as_str).map(|a| format!("catalog.{a}")),
            "run" => args.get("op").and_then(Value::as_str).map(ToOwned::to_owned),
            "inspect" => args.get("kind").and_then(Value::as_str).map(|k| format!("inspect.{k}")),
            "sim" => args.get("action").and_then(Value::as_str).map(|a| format!("sim.{a}")),
            "export" => args.get("kind").and_then(Value::as_str).map(|k| format!("export.{k}")),
            _ => self
                .registry
                .resolve_flat_name(name)
                .map(|s| s.name.to_string()),
        };

        let rev_before = tracked_ws
            .as_deref()
            .and_then(|wid| self.sessions.with_ws(wid, |w| Ok(w.revision)).ok());

        let outcome: Result<(String, Value), String> = match name {
            "workspace" => self.tool_workspace(args, ctx),
            "catalog" => self.tool_catalog(args),
            "exec" => {
                let code = match args.get("code").and_then(Value::as_str) {
                    Some(c) => c,
                    None => return ToolCallResult::err("exec requires string `code`", None),
                };
                if let Some(lang) = args.get("lang").and_then(Value::as_str).filter(|l| *l != "js") {
                    return ToolCallResult::err(format!("exec runs \"js\", not {lang:?}"), None);
                }
                let atomic = args.get("atomic").and_then(Value::as_bool).unwrap_or(true);
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(15_000);
                code_exec::run_js_exec(
                    &self.registry,
                    &self.sessions,
                    ws,
                    code,
                    atomic,
                    timeout_ms,
                    cancel,
                )
                .map(|v| {
                    let ops = v.get("opsCalled").and_then(Value::as_u64).unwrap_or(0);
                    (format!("exec ok ({ops} ops called on workspace {ws:?})"), v)
                })
            }
            "run" => {
                let op = match args.get("op").and_then(Value::as_str) {
                    Some(o) => o,
                    None => return ToolCallResult::err("run requires string `op`", None),
                };
                let op_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
                self.registry
                    .invoke(&self.sessions, ws, op, &op_args, true)
                    .map(|v| (format!("{op} ok on {ws:?}"), v))
            }
            "batch" => {
                let steps = match args.get("steps").and_then(Value::as_array) {
                    Some(s) => s,
                    None => return ToolCallResult::err("batch requires `steps` array", None),
                };
                let atomic = args.get("atomic").and_then(Value::as_bool).unwrap_or(true);
                self.registry
                    .execute_batch(&self.sessions, ws, steps, atomic)
                    .map(|v| (format!("batch ok ({} steps on {ws:?})", steps.len()), v))
            }
            "inspect" => self.tool_inspect(ws, args),
            "sim" => {
                let action = match args.get("action").and_then(Value::as_str) {
                    Some(a) => a,
                    None => return ToolCallResult::err("sim requires `action`", None),
                };
                let op = format!("sim.{action}");
                let op_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
                self.registry
                    .invoke(&self.sessions, ws, &op, &op_args, false)
                    .map(|v| (format!("{op} ok on {ws:?}"), v))
            }
            "export" => {
                let kind = match args.get("kind").and_then(Value::as_str) {
                    Some(k) => k,
                    None => return ToolCallResult::err("export requires `kind` (schematic|png|mesh)", None),
                };
                let op = match kind {
                    "schematic" => "export.schematic",
                    "png" | "render" => "export.render",
                    "mesh" | "glb" | "usdz" => "export.mesh",
                    other => return ToolCallResult::err(format!("unknown export kind {other:?}"), None),
                };
                let mut op_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
                // The kind names the format; without this, "usdz" wrote a GLB.
                if let (true, Some(fields)) = (matches!(kind, "glb" | "usdz"), op_args.as_object_mut()) {
                    fields.entry("format").or_insert_with(|| json!(kind));
                }
                self.registry
                    .invoke(&self.sessions, ws, op, &op_args, false)
                    .map(|v| (format!("{op} ok on {ws:?}"), v))
            }
            other => {
                if let Some(spec) = self.registry.resolve_flat_name(other) {
                    let op_name = spec.name;
                    // Flat tools carry the workspace selector alongside the op's
                    // own arguments. Keep it out of strict panel definitions.
                    let mut panel_args;
                    let args = if spec.domain == "ui" {
                        panel_args = args.clone();
                        if let Some(fields) = panel_args.as_object_mut() {
                            fields.remove("workspace");
                        }
                        &panel_args
                    } else {
                        args
                    };
                    self.registry
                        .invoke(&self.sessions, ws, op_name, args, true)
                        .map(|v| (format!("{op_name} ok on {ws:?}"), v))
                } else {
                    Err(format!("unknown tool {other:?}"))
                }
            }
        };

        let (rev_after, blocks_after, dirty_chunks_count) = tracked_ws
            .as_deref()
            .and_then(|wid| {
                self.sessions
                    .with_ws(wid, |w| {
                        let dirty = if rev_before != Some(w.revision) {
                            w.last_dirty
                        } else {
                            0
                        };
                        Ok((w.revision, w.block_count(), dirty))
                    })
                    .ok()
            })
            .map(|(r, b, d)| (Some(r), Some(b), d))
            .unwrap_or((None, None, 0));

        let duration_ms = started.elapsed().as_millis() as u64;
        let (ok, err_str) = match &outcome {
            Ok(_) => (true, None),
            Err(e) => (false, Some(e.clone())),
        };
        self.sessions.record_tool_call(
            ctx.agent_id.clone(),
            ctx.session_id.clone(),
            tracked_ws,
            name.to_string(),
            op_label,
            duration_ms,
            ok,
            err_str,
            rev_before,
            rev_after,
            blocks_after,
            dirty_chunks_count,
        );

        if ok && name != "workspace" && rev_after != rev_before {
            self.sessions.persist_if_configured();
        }

        match outcome {
            Ok((summary, mut val)) => {
                // Promote optional `__inline_png_b64` from `export.render` into native MCP Image content!
                if let Some(b64) = val
                    .as_object_mut()
                    .and_then(|o| o.remove("__inline_png_b64"))
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                {
                    ToolCallResult::ok_with_image(summary, val, b64)
                } else {
                    ToolCallResult::ok(summary, val)
                }
            }
            Err(e) => ToolCallResult::err(e, None),
        }
    }

    fn tool_workspace(&self, args: &Value, ctx: &CallContext) -> Result<(String, Value), String> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or("workspace requires `action`")?;
        let id = args.get("id").and_then(Value::as_str).unwrap_or("default");
        match action {
            "create" => {
                let kind = args
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(WorkspaceKind::parse)
                    .transpose()?
                    .unwrap_or(WorkspaceKind::Hdl);
                let overwrite = args.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
                let owner = args
                    .get("owner_agent")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| Some(ctx.agent_id.clone()));
                let desc = args
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let v = self.sessions.create(id, kind, overwrite, owner, desc)?;
                Ok((format!("created workspace {id:?} ({kind:?})"), v))
            }
            "open" => {
                let path = args.get("path").and_then(Value::as_str).ok_or("open requires `path`")?;
                let overwrite = args.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
                let bytes = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
                let schem = {
                    let mgr = nucleation::formats::manager::get_manager();
                    let guard = mgr.lock().map_err(|e| e.to_string())?;
                    guard.read(&bytes).map_err(|e| format!("decode {path}: {e:?}"))?
                };
                let ws = Workspace::from_schematic(id, schem);
                let v = self.sessions.insert(ws, overwrite)?;
                Ok((format!("opened {path} into workspace {id:?}"), v))
            }
            "list" => {
                let list = self.sessions.list();
                Ok((
                    format!("{} active workspace(s)", list.len()),
                    json!({ "workspaces": list }),
                ))
            }
            "close" => {
                let v = self.sessions.close(id)?;
                Ok((format!("closed workspace {id:?}"), v))
            }
            "undo" => {
                let v = self.sessions.with_ws_mut(id, |ws| {
                    let snap = ws.undo.pop().ok_or("undo stack is empty")?;
                    let cur = ws.capture_snapshot();
                    ws.redo.push(cur);
                    let next = ws.revision + 1;
                    ws.restore_snapshot(snap);
                    ws.revision = next;
                    Ok(ws.summary_json())
                })?;
                self.sessions.emit(WorkspaceEvent::SnapshotRestored {
                    id: id.into(),
                    rev: v["revision"].as_u64().unwrap_or_default(),
                    label: "undo".into(),
                });
                self.sessions.persist_if_configured();
                Ok((format!("undid last edit on {id:?}"), v))
            }
            "redo" => {
                let v = self.sessions.with_ws_mut(id, |ws| {
                    let snap = ws.redo.pop().ok_or("redo stack is empty")?;
                    let cur = ws.capture_snapshot();
                    ws.undo.push(cur);
                    let next = ws.revision + 1;
                    ws.restore_snapshot(snap);
                    ws.revision = next;
                    Ok(ws.summary_json())
                })?;
                self.sessions.emit(WorkspaceEvent::SnapshotRestored {
                    id: id.into(),
                    rev: v["revision"].as_u64().unwrap_or_default(),
                    label: "redo".into(),
                });
                self.sessions.persist_if_configured();
                Ok((format!("redid edit on {id:?}"), v))
            }
            "snapshot" => {
                let label = args
                    .get("label")
                    .and_then(Value::as_str)
                    .ok_or("snapshot requires `label`")?;
                let v = self.sessions.with_ws_mut(id, |ws| {
                    let snap = ws.capture_snapshot();
                    ws.checkpoints.insert(label.to_string(), snap);
                    Ok(json!({ "workspace": id, "snapshot": label, "revision": ws.revision }))
                })?;
                self.sessions.persist_if_configured();
                Ok((format!("saved snapshot {label:?} on {id:?}"), v))
            }
            "restore" => {
                let label = args
                    .get("label")
                    .and_then(Value::as_str)
                    .ok_or("restore requires `label`")?;
                let (v, rev) = self.sessions.with_ws_mut(id, |ws| {
                    let snap = ws
                        .checkpoints
                        .get(label)
                        .ok_or_else(|| format!("unknown snapshot {label:?}"))?
                        .clone_snap();
                    ws.push_undo();
                    let next = ws.revision + 1;
                    ws.restore_snapshot(snap);
                    ws.revision = next;
                    Ok((ws.summary_json(), ws.revision))
                })?;
                self.sessions.emit(WorkspaceEvent::SnapshotRestored {
                    id: id.to_string(),
                    rev,
                    label: label.to_string(),
                });
                self.sessions.persist_if_configured();
                Ok((format!("restored snapshot {label:?} on {id:?}"), v))
            }
            "save_session" => {
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty())
                    .ok_or("save_session requires directory `path`")?;
                let v = self.sessions.with_ws(id, |ws| ws.save_session(Path::new(path)))?;
                Ok((format!("saved session {id:?} -> {path}"), v))
            }
            "load_session" => {
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty())
                    .ok_or("load_session requires directory `path`")?;
                let overwrite = args.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
                let id_override = args.get("id").and_then(Value::as_str).map(ToOwned::to_owned);
                let ws = Workspace::load_session(id_override, Path::new(path))?;
                let loaded_id = ws.id.clone();
                let v = self.sessions.insert(ws, overwrite)?;
                Ok((format!("loaded session {loaded_id:?} from {path}"), v))
            }
            "post_note" => {
                let body = args
                    .get("body")
                    .and_then(Value::as_str)
                    .ok_or("post_note requires string `body`")?
                    .to_string();
                let author = args
                    .get("author")
                    .and_then(Value::as_str)
                    .unwrap_or(&ctx.agent_id)
                    .to_string();
                let topic = args
                    .get("topic")
                    .and_then(Value::as_str)
                    .unwrap_or("status")
                    .to_string();
                let status = args.get("status").and_then(Value::as_str).map(ToOwned::to_owned);
                let snapshot = args.get("snapshot").and_then(Value::as_str).map(ToOwned::to_owned);
                let meta = args.get("meta").cloned().unwrap_or(Value::Null);
                let note = self
                    .sessions
                    .post_note(id.to_string(), author, topic, status, snapshot, body, meta);
                let v = serde_json::to_value(&note).map_err(|e| e.to_string())?;
                Ok((format!("posted note #{} on {id:?}", note.id), v))
            }
            "list_notes" => {
                let ws_filter = args.get("id").and_then(Value::as_str);
                let topic = args.get("topic").and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                let v = self.sessions.list_notes(ws_filter, topic, limit);
                Ok(("workspace coordination notes".into(), v))
            }
            "lineage" => {
                let v = self.sessions.lineage_json(id)?;
                Ok((format!("lineage for workspace {id:?}"), v))
            }
            other => Err(format!("unknown workspace action {other:?}")),
        }
    }

    fn check_domains<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
        for name in names {
            if !self.registry.has_domain(name) {
                return Err(format!(
                    "unknown domain {name:?}; `catalog({{ action: \"domains\" }})` lists them"
                ));
            }
        }
        Ok(())
    }

    fn tool_catalog(&self, args: &Value) -> Result<(String, Value), String> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or("catalog requires `action`")?;
        match action {
            "domains" => {
                let v = self.registry.domains();
                Ok(("Nucleation MCP catalog domains".into(), v))
            }
            "search" => {
                let query = args.get("query").and_then(Value::as_str).unwrap_or("");
                let dom = args.get("domain").and_then(Value::as_str);
                self.check_domains(dom)?;
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let v = self.registry.search(query, dom, limit);
                Ok((format!("catalog search for {query:?}"), v))
            }
            "describe" => {
                let ops = string_list(args, "ops")?;
                let v = self.registry.describe(&ops);
                Ok((format!("described {} op(s)", ops.len()), v))
            }
            "sdk" => {
                let dom = args.get("domain").and_then(Value::as_str);
                self.check_domains(dom)?;
                let dts = self.registry.generate_dts(dom);
                Ok((
                    dts.clone(),
                    json!({ "domain": dom.unwrap_or("all"), "dts": dts }),
                ))
            }
            "enable_toolset" => {
                let doms = string_list(args, "domains")?;
                self.check_domains(doms.iter().map(String::as_str))?;
                {
                    let mut g = self.enabled_toolsets.lock();
                    for d in &doms {
                        g.insert(d.clone());
                    }
                }
                self.notify_tools_changed();
                let all_enabled: Vec<String> =
                    self.enabled_toolsets.lock().iter().cloned().collect();
                Ok((
                    format!("enabled toolsets {:?} (sent notifications/tools/list_changed)", doms),
                    json!({ "enabled_toolsets": all_enabled }),
                ))
            }
            "disable_toolset" => {
                let doms = string_list(args, "domains")?;
                self.check_domains(doms.iter().map(String::as_str))?;
                {
                    let mut g = self.enabled_toolsets.lock();
                    for d in &doms {
                        g.remove(d);
                    }
                }
                self.notify_tools_changed();
                let all_enabled: Vec<String> =
                    self.enabled_toolsets.lock().iter().cloned().collect();
                Ok((
                    format!("disabled toolsets {:?}", doms),
                    json!({ "enabled_toolsets": all_enabled }),
                ))
            }
            other => Err(format!("unknown catalog action {other:?}")),
        }
    }

    fn tool_inspect(&self, ws: &str, args: &Value) -> Result<(String, Value), String> {
        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .ok_or("inspect requires `kind`")?;
        let val = match kind {
            "summary" => self.sessions.with_ws(ws, |w| Ok(w.summary_json()))?,
            "pins" => self.sessions.with_ws(ws, |w| Ok(w.pins_json()))?,
            "drc" => self.registry.invoke(&self.sessions, ws, "hdl.drc", args, false)?,
            "timing" => self.registry.invoke(&self.sessions, ws, "hdl.timing", args, false)?,
            "palette" => self.registry.invoke(&self.sessions, ws, "schematic.palette", args, false)?,
            "slice" => self.registry.invoke(&self.sessions, ws, "schematic.slice", args, false)?,
            "box" => self.registry.invoke(&self.sessions, ws, "schematic.query_box", args, false)?,
            "wave" => {
                // `clear` is for `sim`: inspecting never changes anything.
                let args = json!({ "limit": args.get("limit") });
                self.registry.invoke(&self.sessions, ws, "sim.wave", &args, false)?
            }
            "machine_graph" => self.registry.invoke(&self.sessions, ws, "sim.machine_graph", args, false)?,
            "sim_state" => self.sessions.with_ws(ws, |w| {
                let s = w
                    .sim
                    .as_ref()
                    .ok_or("simulation not loaded; call `sim({ action: \"load\" })`")?;
                Ok(json!({
                    "tick": s.tick,
                    "dirty": w.sim_dirty,
                    "quiescent": s.sim.is_quiescent(),
                    "watches": s.sample_watches()
                }))
            })?,
            "chunks" => {
                let live = args.get("live").and_then(Value::as_bool).unwrap_or(false);
                self.sessions.with_ws(ws, |w| Ok(w.chunks_index_json(live)))?
            }
            "lineage" => self.sessions.lineage_json(ws)?,
            "notes" => {
                let ws_filter = args.get("workspace").and_then(Value::as_str);
                let topic = args.get("topic").and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                self.sessions.list_notes(ws_filter, topic, limit)
            }
            "history" => {
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
                let ws_filter = args.get("workspace").and_then(Value::as_str);
                let agent_filter = args.get("agent_id").and_then(Value::as_str);
                self.sessions.history_json(limit, ws_filter, agent_filter)
            }
            "stats" => self.sessions.stats_json(),
            other => return Err(format!("unknown inspect kind {other:?}")),
        };
        Ok((format!("inspect({kind}) on {ws:?}"), val))
    }

    fn list_resources(&self) -> Value {
        let mut resources = skills::skill_resources();
        resources.push(json!({
            "uri": "nucleation://catalog/domains.json",
            "name": "catalog/domains.json",
            "description": "Index of all Nucleation MCP domains and operation counts",
            "mimeType": "application/json"
        }));
        resources.push(json!({
            "uri": "nucleation://sdk/nuc.d.ts",
            "name": "sdk/nuc.d.ts",
            "description": "TypeScript declarations for all `nuc.*` Code Mode APIs",
            "mimeType": "text/plain"
        }));
        resources.push(json!({
            "uri": "nucleation://workspaces",
            "name": "workspaces",
            "description": "Live list of active in-memory Nucleation workspaces",
            "mimeType": "application/json"
        }));
        resources.push(json!({
            "uri": "nucleation://server/stats.json",
            "name": "server/stats.json",
            "description": "Live multi-agent server metrics, active agents, and in-memory schematic stats",
            "mimeType": "application/json"
        }));
        resources.push(json!({
            "uri": "nucleation://server/history.json",
            "name": "server/history.json",
            "description": "Recent MCP toolcall history across all workspaces and agents",
            "mimeType": "application/json"
        }));
        resources.push(json!({
            "uri": "nucleation://server/notes.json",
            "name": "server/notes.json",
            "description": "Cross-project coordination note board",
            "mimeType": "application/json"
        }));
        for ws in self.sessions.list() {
            if let Some(id) = ws.get("id").and_then(Value::as_str) {
                resources.push(json!({
                    "uri": format!("nucleation://workspaces/{id}/summary.json"),
                    "name": format!("workspaces/{id}/summary.json"),
                    "description": format!("Live summary of workspace {id}"),
                    "mimeType": "application/json"
                }));
                resources.push(json!({
                    "uri": format!("nucleation://workspaces/{id}/pins.json"),
                    "name": format!("workspaces/{id}/pins.json"),
                    "description": format!("Named input/output pins of workspace {id}"),
                    "mimeType": "application/json"
                }));
            }
        }
        json!({ "resources": resources })
    }

    fn list_resource_templates(&self) -> Value {
        json!({
            "resourceTemplates": [
                {
                    "uriTemplate": "skill://{skill_name}/SKILL.md",
                    "name": "Nucleation Skill Playbook",
                    "description": "Read a Nucleation Agent Skill playbook",
                    "mimeType": "text/markdown"
                },
                {
                    "uriTemplate": "nucleation://catalog/{domain}.json",
                    "name": "Domain Catalog JSON",
                    "description": "Full operation schemas for one Nucleation domain",
                    "mimeType": "application/json"
                },
                {
                    "uriTemplate": "nucleation://sdk/{domain}.d.ts",
                    "name": "Domain TypeScript SDK",
                    "description": "TypeScript signatures for `nuc.<domain>.*` in Code Mode",
                    "mimeType": "text/plain"
                },
                {
                    "uriTemplate": "nucleation://workspaces/{id}/{view}",
                    "name": "Workspace Live View",
                    "description": "Read summary.json, pins.json, drc.json, timing.json, or sim/state.json",
                    "mimeType": "application/json"
                },
                {
                    "uriTemplate": "nucleation://blockpedia/{block}",
                    "name": "Blockpedia Lookup",
                    "description": "Offline Minecraft blockstate properties & redstone physics",
                    "mimeType": "application/json"
                }
            ]
        })
    }

    fn read_resource(&self, params: Option<&Value>) -> Result<Value, (i32, String)> {
        let uri = params
            .and_then(|p| p.get("uri"))
            .and_then(Value::as_str)
            .ok_or_else(|| (ERR_INVALID_PARAMS, "resources/read requires `uri`".into()))?;

        if uri.starts_with("skill://") {
            return skills::read_skill_uri(uri)
                .ok_or_else(|| (ERR_INVALID_PARAMS, format!("unknown skill resource {uri:?}")));
        }

        let Some(rest) = uri.strip_prefix("nucleation://") else {
            return Err((ERR_INVALID_PARAMS, format!("unsupported URI scheme: {uri}")));
        };

        let (mime, text) = if rest == "catalog/domains.json" {
            (
                "application/json",
                serde_json::to_string_pretty(&self.registry.domains()).unwrap(),
            )
        } else if let Some(dom) = rest
            .strip_prefix("catalog/")
            .and_then(|s| s.strip_suffix(".json"))
        {
            let v = self
                .registry
                .domain_catalog(dom)
                .ok_or_else(|| (ERR_INVALID_PARAMS, format!("unknown domain {dom:?}")))?;
            ("application/json", serde_json::to_string_pretty(&v).unwrap())
        } else if rest == "sdk/nuc.d.ts" {
            ("text/plain", self.registry.generate_dts(None))
        } else if let Some(dom) = rest
            .strip_prefix("sdk/")
            .and_then(|s| s.strip_suffix(".d.ts"))
        {
            self.check_domains([dom]).map_err(|e| (ERR_INVALID_PARAMS, e))?;
            ("text/plain", self.registry.generate_dts(Some(dom)))
        } else if rest == "workspaces" {
            (
                "application/json",
                serde_json::to_string_pretty(&json!({ "workspaces": self.sessions.list() }))
                    .unwrap(),
            )
        } else if rest == "server/stats.json" {
            (
                "application/json",
                serde_json::to_string_pretty(&self.sessions.stats_json()).unwrap(),
            )
        } else if rest == "server/history.json" {
            (
                "application/json",
                serde_json::to_string_pretty(&self.sessions.history_json(100, None, None)).unwrap(),
            )
        } else if rest == "server/notes.json" {
            (
                "application/json",
                serde_json::to_string_pretty(&self.sessions.list_notes(None, None, 100)).unwrap(),
            )
        } else if let Some(ws_rest) = rest.strip_prefix("workspaces/") {
            let (id, view) = ws_rest
                .split_once('/')
                .ok_or_else(|| (ERR_INVALID_PARAMS, format!("invalid workspace URI {uri}")))?;
            let val = match view {
                "summary.json" => self
                    .sessions
                    .with_ws(id, |w| Ok(w.summary_json()))
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                "pins.json" => self
                    .sessions
                    .with_ws(id, |w| Ok(w.pins_json()))
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                "chunks.json" => self
                    .sessions
                    .with_ws(id, |w| Ok(w.chunks_index_json(false)))
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                "lineage.json" => self
                    .sessions
                    .lineage_json(id)
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                "notes.json" => self
                    .sessions
                    .with_ws(id, |_| Ok(()))
                    .map(|()| self.sessions.list_notes(Some(id), None, 100))
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                "drc.json" => self
                    .registry
                    .invoke(&self.sessions, id, "hdl.drc", &json!({}), false)
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                "timing.json" => self
                    .registry
                    .invoke(&self.sessions, id, "hdl.timing", &json!({}), false)
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                "sim/state.json" => self
                    .tool_inspect(id, &json!({ "kind": "sim_state" }))
                    .map(|(_, v)| v)
                    .map_err(|e| (ERR_INVALID_PARAMS, e))?,
                other => {
                    return Err((
                        ERR_INVALID_PARAMS,
                        format!("unknown workspace resource view {other:?}"),
                    ))
                }
            };
            (
                "application/json",
                serde_json::to_string_pretty(&val).unwrap(),
            )
        } else if let Some(blk) = rest.strip_prefix("blockpedia/") {
            let v = blockpedia::lookup_block_json(blk).map_err(|e| (ERR_INVALID_PARAMS, e))?;
            ("application/json", serde_json::to_string_pretty(&v).unwrap())
        } else {
            return Err((ERR_INVALID_PARAMS, format!("unknown resource {uri:?}")));
        };

        Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": mime,
                "text": text
            }]
        }))
    }

    fn read_directory(&self, params: Option<&Value>) -> Result<Value, (i32, String)> {
        let uri = params
            .and_then(|p| p.get("uri"))
            .and_then(Value::as_str)
            .ok_or_else(|| (ERR_INVALID_PARAMS, "resources/directory/read requires `uri`".into()))?;
        skills::read_skill_directory(uri)
            .ok_or_else(|| (ERR_INVALID_PARAMS, format!("unknown skill directory {uri:?}")))
    }
}
